//! WASM 里的一半：在 QuickJS 里跑应用的代码。
//!
//! 两处用同一份：沙箱里 `run` 跑一次就结束（`core` 的 `sandbox/engine.rs`）；画布在网页的 Worker 里
//! `canvas_open` 之后一直开着，来一批事叫一次 `canvas_event`（`core` 的 `web/assets/canvas-worker.js`）。
//!
//! 能调用的外部函数只有下面三个，由外面提供。没有文件、网络、时钟、
//! 随机数、模块加载。收到的第一行是 `Job`，之后每发一个请求等一行回复，最后发 `done` 或 `failed`
//! （格式见 `core` 的 `sandbox/mod.rs`）。

use std::cell::{Cell, RefCell};

use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Function, Module, Object, Persistent, Runtime,
    Value as JsValue, context::intrinsic, function::Args, promise::MaybePromise,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[link(wasm_import_module = "host")]
unsafe extern "C" {
    /// 发一行，不带换行符。
    fn send(text: *const u8, length: usize);
    /// 等下一行，返回它的长度。
    fn receive() -> usize;
    /// 把刚收到的那行复制过来。
    fn take(text: *mut u8);
}

fn write(line: &str) {
    // SAFETY: 指向有效的文字
    unsafe { send(line.as_ptr(), line.len()) }
}

fn read() -> String {
    // SAFETY: 外面正好写入 `receive` 返回的长度
    let line = unsafe {
        let mut line = vec![0; receive()];
        take(line.as_mut_ptr());
        line
    };
    String::from_utf8(line).expect("外面发来的是文字")
}

#[derive(Deserialize)]
struct Job {
    /// QuickJS 能用的内存
    memory: usize,
    /// 请求的参数、返回值最多多少字节
    message_bytes: usize,
    /// 日志总量和每行的长度
    max_log: usize,
    max_log_line: usize,
    /// 先于应用的代码执行，用 `__request`、`__log` 定义应用能用的东西
    prelude: String,
    code: String,
    /// 调用哪个导出的函数，和交给它的参数；最后一个参数是 `context`，不让改
    export: String,
    args: Vec<Value>,
}

/// 没有做成的原因。
struct Failed {
    text: String,
    /// 应用抛出的是 `InputError`：用户填得不对
    input: bool,
}

impl From<String> for Failed {
    fn from(text: String) -> Self {
        Self { text, input: false }
    }
}

/// 跑一次：收 `Job`，发 `done` 或 `failed`。
#[unsafe(no_mangle)]
pub extern "C" fn run() {
    let job = job();
    let limit = job.message_bytes;
    answer(
        start(&job).and_then(|context| {
            let r = context.with(|ctx| {
                let r = call(&ctx, &job).catch(&ctx).map_err(|e| failure(&ctx, &e));
                settle(&ctx);
                r
            });
            r
        }),
        limit,
    );
}

/// 开着的画布：收一批事，发回要画的。
struct Open {
    context: Context,
    on: Persistent<Function<'static>>,
    limit: usize,
}

thread_local!(static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) });

/// 打开一块画布：收 `Job`，发 `done` 或 `failed`。
#[unsafe(no_mangle)]
pub extern "C" fn canvas_open() {
    let job = job();
    let opened = start(&job).and_then(|context| {
        let on = context.with(|ctx| {
            let r = prepare(&ctx, &job).map(|f| Persistent::save(&ctx, f));
            r.catch(&ctx).map_err(|e| failure(&ctx, &e))
        })?;
        let limit = job.message_bytes;
        OPEN.set(Some(Open { context, on, limit }));
        Ok("null".into())
    });
    answer(opened, job.message_bytes);
}

/// 收一批事（JSON 文字），发 `done` 或 `failed`。先叫过 `canvas_open`。
#[unsafe(no_mangle)]
pub extern "C" fn canvas_event() {
    let line = read();
    OPEN.with_borrow(|open| {
        let open = open.as_ref().expect("先叫 canvas_open");
        let out = open.context.with(|ctx| {
            let f = open.on.clone().restore(&ctx);
            let r = f.and_then(|f| f.call::<_, String>((line,)));
            let r = r.catch(&ctx).map_err(|e| failure(&ctx, &e));
            settle(&ctx);
            r
        });
        answer(out, open.limit);
    });
}

fn job() -> Job {
    serde_json::from_str(&read()).expect("外面发来的 Job 格式正确")
}

fn answer(r: Result<String, Failed>, limit: usize) {
    write(&match r {
        // 已经是 JSON 文字，不再解析一遍
        Ok(text) if text.len() <= limit => format!("{{\"done\":{text}}}"),
        Ok(_) => json!({"failed": too_big("返回值", limit)}).to_string(),
        Err(e) if e.input => json!({"input_error": clip(&e.text, 1000)}).to_string(),
        Err(e) => json!({"failed": clip(&e.text, 4000)}).to_string(),
    });
}

fn too_big(what: &str, limit: usize) -> String {
    format!("{what}超过 {} KB", limit / 1024)
}

/// 最多留 `max` 个字符。
fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.into(),
    }
}

type Intrinsics = (
    intrinsic::Date,
    intrinsic::Eval,
    intrinsic::RegExpCompiler,
    intrinsic::RegExp,
    intrinsic::Json,
    intrinsic::Proxy,
    intrinsic::MapSet,
    intrinsic::TypedArrays,
    intrinsic::Promise,
);

/// 时间到了由外面停掉，这里不管。
fn start(job: &Job) -> Result<Context, Failed> {
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(job.memory);
    rt.set_max_stack_size(1 << 20);
    Ok(Context::custom::<Intrinsics>(&rt).map_err(|e| e.to_string())?)
}

/// 让没有 await 的部分也跑完。
fn settle(ctx: &Ctx) {
    while ctx.drain_jobs().is_err() {}
}

fn failure<'js>(ctx: &Ctx<'js>, e: &CaughtError<'js>) -> Failed {
    // `InputError` 由 prelude 定义，应用改不了
    if let CaughtError::Exception(x) = e
        && let Ok(class) = ctx.globals().get::<_, JsValue>("InputError")
        && x.as_object().is_instance_of(class)
    {
        return Failed {
            text: x.message().unwrap_or_default(),
            input: true,
        };
    }
    describe(e).into()
}

fn describe(e: &CaughtError) -> String {
    match e {
        CaughtError::Exception(x) => {
            let msg = x.message().unwrap_or_default();
            if msg.contains("out of memory") {
                return "超过内存上限，已中止".into();
            }
            let stack = x.stack().unwrap_or_default();
            let stack = stack.trim_end();
            if stack.is_empty() {
                msg
            } else {
                format!("{msg}\n{stack}")
            }
        }
        CaughtError::Value(v) => match v.as_string().and_then(|s| s.to_string().ok()) {
            Some(s) => s,
            None if v.is_null() => "超过内存上限，已中止".into(),
            None => format!("抛出了 {}", v.type_name()),
        },
        CaughtError::Error(rquickjs::Error::WouldBlock) => {
            "actor 在等一个永远不会完成的 Promise".into()
        }
        CaughtError::Error(e) => e.to_string(),
    }
}

/// 执行应用的代码，取出导出的函数。
fn prepare<'js>(ctx: &Ctx<'js>, job: &Job) -> rquickjs::Result<Function<'js>> {
    let globals = ctx.globals();
    let limit = job.message_bytes;
    globals.set(
        "__request",
        Function::new(
            ctx.clone(),
            move |capability: String, args: String, reason: Option<String>| -> String {
                if capability.len() > 200 || args.len() > limit {
                    let message = too_big("请求", limit);
                    return json!({"error": {"code": "limit_exceeded", "message": message}})
                        .to_string();
                }
                let (capability, reason) =
                    (json!(capability), json!(reason.map(|r| clip(&r, 500))));
                write(&format!(
                    "{{\"request\":{{\"capability\":{capability},\"args\":{args},\"reason\":{reason}}}}}"
                ));
                read()
            },
        )?,
    )?;
    let (logged, max_log, max_log_line) = (Cell::new(0), job.max_log, job.max_log_line);
    globals.set(
        "__log",
        Function::new(ctx.clone(), move |line: String| {
            if logged.get() < max_log {
                let line = clip(&line, max_log_line);
                logged.set(logged.get() + line.len() + 1);
                write(&json!({"log": line}).to_string());
            }
        })?,
    )?;
    ctx.eval::<(), _>(job.prelude.as_str())?;
    let (module, done) = Module::declare(ctx.clone(), "actor", job.code.as_str())?.eval()?;
    done.finish::<()>()?;
    let f = module.get::<_, JsValue>(&*job.export).ok();
    // 导出的是一块画布时，由画布的 prelude 定义的函数接手
    if let Some(o) = f.as_ref().and_then(|f| f.as_object())
        && !o.is_function()
        && let Ok(canvas) = globals.get::<_, Function>("__canvas")
    {
        return canvas.call((o.clone(),));
    }
    f.and_then(|f| f.as_function().cloned()).ok_or_else(|| {
        let what = match job.export.as_str() {
            "default" => "actor 要用 export default 导出一个函数".into(),
            name => format!("main.ts 要用 export 导出函数 {name}"),
        };
        rquickjs::Exception::throw_message(ctx, &what)
    })
}

/// 调用应用导出的函数，返回它的返回值（JSON 文字）。
fn call<'js>(ctx: &Ctx<'js>, job: &Job) -> rquickjs::Result<String> {
    let f = prepare(ctx, job)?;
    let mut args = Args::new(ctx.clone(), job.args.len());
    for (i, a) in job.args.iter().enumerate() {
        let a = ctx.json_parse(a.to_string())?;
        if i + 1 == job.args.len()
            && let Some(o) = a.as_object()
        {
            freeze(ctx, o)?;
        }
        args.push_arg(a)?;
    }
    let out: MaybePromise = f.call_arg(args)?;
    let out: JsValue = out.finish()?;
    match ctx.json_stringify(out)? {
        Some(s) => s.to_string(),
        None => Ok("null".into()),
    }
}

fn freeze<'js>(ctx: &Ctx<'js>, o: &Object<'js>) -> rquickjs::Result<()> {
    let object: Object = ctx.globals().get("Object")?;
    let f: Function = object.get("freeze")?;
    f.call::<_, ()>((o.clone(),))
}
