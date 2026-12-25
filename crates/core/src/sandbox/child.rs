//! 帮手进程里的一半：先放弃一切系统权限，再在 QuickJS 里跑应用的代码。
//! 唯一的对外通道是 0 号 fd 上的 socket；没有文件、网络、时钟、随机数、模块加载。

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::fd::FromRawFd,
    sync::{Arc, Mutex},
};

use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Function, Module, Object, Runtime, Value as JsValue,
    context::intrinsic, promise::MaybePromise,
};
use serde_json::{Value, json};

use super::{Job, MAX_LOG, MAX_LOG_LINE, MAX_REPLY_LINE, Work};
use crate::{
    capability::for_apps,
    text::clip,
    types::{ErrorCode, Reply, RequestError},
    typescript::strip_types,
};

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

/// 屏蔽时钟和随机数，并把能力包装成函数。能力列表来自唯一的定义。
fn prelude() -> String {
    let names: Vec<_> = for_apps().map(|c| c.name).collect();
    PRELUDE.replace("/*NAMES*/[]", &serde_json::to_string(&names).unwrap())
}

const PRELUDE: &str = r#"(() => {
  const raw = globalThis.__request, rawLog = globalThis.__log;
  delete globalThis.__request; delete globalThis.__log;
  const parse = JSON.parse, stringify = JSON.stringify;
  class RequestError extends Error {
    constructor(e) { super(e.message); this.name = "RequestError"; this.code = e.code; }
  }
  const request = async (capability, args, options) => {
    const reply = parse(raw(String(capability), stringify(args ?? {}) ?? "null",
      options?.reason === undefined ? null : String(options.reason)));
    if ("error" in reply) throw new RequestError(reply.error);
    return reply.ok;
  };
  const define = (o, k, value) =>
    Object.defineProperty(o, k, { value, writable: false, configurable: false, enumerable: true });
  define(globalThis, "request", request);
  define(globalThis, "RequestError", RequestError);
  const spaces = {};
  for (const name of /*NAMES*/[]) {
    const call = (args, options) => request(name, args, options);
    const [space, op] = name.split(".");
    if (op === undefined) define(globalThis, space, call);
    else (spaces[space] ??= {})[op] = call;
  }
  for (const k in spaces) define(globalThis, k, Object.freeze(spaces[k]));
  const show = (v) => typeof v === "string" ? v : v instanceof Error ? String(v) : stringify(v) ?? String(v);
  const log = (...a) => rawLog(a.map(show).join(" "));
  define(globalThis, "console", Object.freeze({ log, info: log, warn: log, error: log, debug: log }));

  const RealDate = Date;
  const denied = () => { throw new Error("沙箱里没有时钟，请用 await time.now()"); };
  function SafeDate(...a) {
    if (!new.target || a.length === 0) denied();
    return Reflect.construct(RealDate, a, new.target);
  }
  SafeDate.prototype = RealDate.prototype;
  SafeDate.parse = RealDate.parse; SafeDate.UTC = RealDate.UTC; SafeDate.now = denied;
  Object.defineProperty(RealDate.prototype, "constructor", { value: SafeDate, writable: false, configurable: false });
  Object.defineProperty(globalThis, "Date", { value: SafeDate, writable: false, configurable: false });
  Object.defineProperty(Math, "random", { writable: false, configurable: false,
    value: () => { throw new Error("沙箱里没有随机数，请用 await random.bytes()"); } });
})();"#;

/// 和系统通信的 socket。两个方向都是一行一个 JSON。
struct Channel {
    from: BufReader<File>,
    to: File,
}

impl Channel {
    /// 读不到（对方退出了）就结束自己。
    fn read(&mut self) -> String {
        let mut line = String::new();
        match (&mut self.from).take(MAX_REPLY_LINE).read_line(&mut line) {
            Ok(n) if n > 0 && line.ends_with('\n') => line,
            _ => exit(),
        }
    }
    fn write(&mut self, mut line: String) {
        line.push('\n');
        if self.to.write_all(line.as_bytes()).is_err() {
            exit();
        }
    }
}

fn exit() -> ! {
    // SAFETY: 立即退出，不运行别的线程留下的清理代码
    unsafe { libc::_exit(0) }
}

pub fn main() -> ! {
    // 只用一个内存池：否则每个线程会先占一大片地址空间，而且长得慢
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: 还没有别的线程
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
    // SAFETY: 0 号 fd 是父进程给的 socket。两个 File 是同一个 fd（多开的会被 lock_down 关掉），
    // 都不会被丢弃：这个进程只用 _exit 结束
    let mut channel = unsafe {
        Channel {
            from: BufReader::new(File::from_raw_fd(0)),
            to: File::from_raw_fd(0),
        }
    };
    // 语法分析和 QuickJS 都是递归的，需要大一些的栈（用到才占内存）
    let work = move || {
        let line = channel.read();
        let out = match serde_json::from_str::<Job>(&line) {
            Err(e) => json!({"failed": format!("沙箱收到的内容看不懂：{e}")}),
            Ok(job) => {
                drop(line);
                if let Err(e) = lock_down(&job) {
                    channel.write(json!({"failed": format!("沙箱建不起来：{e}")}).to_string());
                    exit();
                }
                let channel = Arc::new(Mutex::new(channel));
                let limit = job.message_bytes;
                let out = match job.work {
                    Work::Run {
                        code,
                        message,
                        context,
                    } => {
                        let host = Host {
                            channel: channel.clone(),
                            limit,
                        };
                        run(job.memory, &code, [message, context], host)
                    }
                    Work::StripTypes { name, source } => {
                        strip_types(&name, &source).map(|code| json!(code).to_string())
                    }
                    Work::CheckTypes(c) => crate::checker::run(c, job.memory),
                };
                channel.lock().unwrap().write(match out {
                    // 已经是 JSON 文字，不再解析一遍
                    Ok(text) if text.len() <= limit => {
                        format!("{{\"done\":{text}}}")
                    }
                    Ok(_) => too_big("返回值", limit),
                    Err(e) => json!({"failed": clip(&e, 4000)}).to_string(),
                });
                exit();
            }
        };
        channel.write(out.to_string());
        exit();
    };
    let _ = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(work)
        .map(|t| t.join());
    exit()
}

fn too_big(what: &str, limit: usize) -> String {
    json!({"failed": format!("{what}超过 {} KB", limit / 1024)}).to_string()
}

fn rlimit(what: RlimitKind, n: u64) -> Result<(), String> {
    let l = libc::rlimit {
        rlim_cur: n as _,
        rlim_max: n as _,
    };
    // SAFETY: 指向有效的 rlimit
    if unsafe { libc::setrlimit(what, &l) } < 0 {
        return Err(format!("设置上限：{}", std::io::Error::last_os_error()));
    }
    Ok(())
}
#[cfg(all(target_os = "linux", target_env = "gnu"))]
type RlimitKind = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
type RlimitKind = libc::c_int;

/// QuickJS 以外（收发的文字、引擎本身）最多再用多少内存。
#[cfg(target_os = "linux")]
const EXTRA_MEMORY: u64 = 160 << 20;

/// 之后只能收发 0 号 fd、用有限的内存和 CPU。做不到就不执行。
#[cfg(target_os = "linux")]
fn lock_down(s: &Job) -> Result<(), String> {
    // SAFETY: 没有指针参数
    unsafe {
        // 系统退出时跟着结束，不留下来占 CPU
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0) < 0 {
            return Err(format!("关闭文件：{}", std::io::Error::last_os_error()));
        }
    }
    let used: u64 = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|t| t.split(' ').next()?.parse().ok())
        .ok_or("读不到内存用量")?;
    // 已经占的主要是程序本身的映射
    // SAFETY: 没有指针参数
    let used = used * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    rlimit(libc::RLIMIT_AS, used + s.memory as u64 + EXTRA_MEMORY)?;
    rlimit(libc::RLIMIT_CPU, s.cpu_seconds)?;
    rlimit(libc::RLIMIT_CORE, 0)?;
    rlimit(libc::RLIMIT_FSIZE, 0)?;
    crate::os_sandbox::linux::seccomp_pure_compute()
}

/// 没有和 seccomp 对应的办法，只尽力限制（未在 Mac 上验证）。
#[cfg(not(target_os = "linux"))]
fn lock_down(s: &Job) -> Result<(), String> {
    rlimit(libc::RLIMIT_CPU as _, s.cpu_seconds)?;
    let _ = rlimit(libc::RLIMIT_AS as _, 4 << 30);
    let _ = rlimit(libc::RLIMIT_CORE as _, 0);
    let _ = rlimit(libc::RLIMIT_FSIZE as _, 0);
    let _ = rlimit(libc::RLIMIT_NOFILE as _, 3);
    let _ = rlimit(libc::RLIMIT_NPROC as _, 0);
    Ok(())
}

/// 代码发请求和写日志的通道。
struct Host {
    channel: Arc<Mutex<Channel>>,
    /// 请求的参数最多多少字节
    limit: usize,
}

/// 调用默认导出的函数，返回它的返回值（JSON 文字）。时间到了由父进程杀掉，这里不管。
fn run(memory: usize, code: &str, args: [Value; 2], host: Host) -> Result<String, String> {
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(memory);
    rt.set_max_stack_size(1 << 20);
    let ctx = Context::custom::<Intrinsics>(&rt).map_err(|e| e.to_string())?;
    ctx.with(|ctx| {
        let r = call(&ctx, code, args, host);
        r.catch(&ctx).map_err(|e| describe(&e)).inspect(|_| {
            // 让没有 await 的部分也跑完
            while ctx.drain_jobs().is_err() {}
        })
    })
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

fn call<'js>(
    ctx: &Ctx<'js>,
    code: &str,
    [message, context]: [Value; 2],
    Host { channel, limit }: Host,
) -> rquickjs::Result<String> {
    let globals = ctx.globals();
    let c = channel.clone();
    globals.set(
        "__request",
        Function::new(
            ctx.clone(),
            move |capability: String, args: String, reason: Option<String>| -> String {
                if capability.len() > 200 || args.len() > limit {
                    let e = format!("请求超过 {} KB", limit / 1024);
                    let e = Reply::Error(RequestError::new(ErrorCode::LimitExceeded, e));
                    return serde_json::to_string(&e).expect("回复可序列化");
                }
                let (capability, reason) = (
                    json!(capability),
                    json!(reason.map(|r| clip(&r, 500))),
                );
                let mut c = c.lock().unwrap();
                c.write(format!(
                    "{{\"request\":{{\"capability\":{capability},\"args\":{args},\"reason\":{reason}}}}}"
                ));
                c.read()
            },
        )?,
    )?;
    let logged = Mutex::new(0);
    globals.set(
        "__log",
        Function::new(ctx.clone(), move |line: String| {
            let mut n = logged.lock().unwrap();
            if *n < MAX_LOG {
                let line = clip(&line, MAX_LOG_LINE);
                *n += line.len() + 1;
                channel
                    .lock()
                    .unwrap()
                    .write(json!({"log": line}).to_string());
            }
        })?,
    )?;
    ctx.eval::<(), _>(prelude())?;
    let (module, done) = Module::declare(ctx.clone(), "actor", code)?.eval()?;
    done.finish::<()>()?;
    let main: JsValue = module.get("default")?;
    let main = main.as_function().cloned().ok_or_else(|| {
        rquickjs::Exception::throw_message(ctx, "actor 要用 export default 导出一个函数")
    })?;
    let message = ctx.json_parse(message.to_string())?;
    let context = ctx.json_parse(context.to_string())?;
    if let Some(o) = context.as_object() {
        freeze(ctx, o)?;
    }
    let out: MaybePromise = main.call((message, context))?;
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
