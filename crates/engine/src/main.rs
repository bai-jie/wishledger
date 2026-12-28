//! WASM 里的一半：在 QuickJS 里跑应用的代码。
//!
//! 能调用的外部函数只有下面三个，由 `core` 的 `sandbox/engine.rs` 提供。没有文件、网络、时钟、
//! 随机数、模块加载。收到的第一行是 `Job`，之后每发一个请求等一行回复，最后发 `done` 或 `failed`
//! （格式见 `core` 的 `sandbox/mod.rs`）。

use std::cell::Cell;

use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Function, Module, Object, Runtime, Value as JsValue,
    context::intrinsic, function::Args, promise::MaybePromise,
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

fn main() {
    let job: Job = serde_json::from_str(&read()).expect("外面发来的 Job 格式正确");
    let limit = job.message_bytes;
    write(&match run(job) {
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

/// 调用应用导出的函数，返回它的返回值（JSON 文字）。时间到了由父进程杀掉，这里不管。
fn run(job: Job) -> Result<String, Failed> {
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(job.memory);
    rt.set_max_stack_size(1 << 20);
    let ctx = Context::custom::<Intrinsics>(&rt).map_err(|e| e.to_string())?;
    ctx.with(|ctx| {
        let r = call(&ctx, job);
        r.catch(&ctx).map_err(|e| failure(&ctx, &e)).inspect(|_| {
            // 让没有 await 的部分也跑完
            while ctx.drain_jobs().is_err() {}
        })
    })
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

fn call<'js>(ctx: &Ctx<'js>, job: Job) -> rquickjs::Result<String> {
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
    let logged = Cell::new(0);
    globals.set(
        "__log",
        Function::new(ctx.clone(), move |line: String| {
            if logged.get() < job.max_log {
                let line = clip(&line, job.max_log_line);
                logged.set(logged.get() + line.len() + 1);
                write(&json!({"log": line}).to_string());
            }
        })?,
    )?;
    ctx.eval::<(), _>(job.prelude)?;
    let (module, done) = Module::declare(ctx.clone(), "actor", job.code)?.eval()?;
    done.finish::<()>()?;
    let f = module.get::<_, JsValue>(&*job.export).ok();
    let f = f.and_then(|f| f.as_function().cloned()).ok_or_else(|| {
        let what = match job.export.as_str() {
            "default" => "actor 要用 export default 导出一个函数".into(),
            name => format!("main.ts 要用 export 导出函数 {name}"),
        };
        rquickjs::Exception::throw_message(ctx, &what)
    })?;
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
