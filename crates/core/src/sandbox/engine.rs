//! 子进程里运行应用的代码：QuickJS 编译成了 WASM（源码在 crates/engine），由 wasmtime 运行。
//!
//! 应用就算利用 QuickJS 的漏洞，也只能改 WASM 自己的内存、调用这里给它的函数：收、发一行文字。
//! 各个平台都一样；外面还有子进程和系统的限制（见 child.rs）。

use std::sync::{Arc, Mutex};

use serde_json::json;
use wasmtime::{
    Caller, Engine, Extern, ExternType, Instance, Linker, Memory, Module, Result, Store,
    StoreLimits, StoreLimitsBuilder, Trap, Val, bail,
};

use super::{Job, MAX_LOG, MAX_LOG_LINE, Work, child::Channel};
use crate::capability::for_apps;

include!("engine_config.rs");

/// 引擎本身。网页里的画布也用它。
pub(crate) static WASM: &[u8] = include_bytes!("engine.wasm");
/// build.rs 编译出来的机器码。
static CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/engine.cwasm"));

/// 屏蔽时钟和随机数，并把能力包装成函数。能力列表来自唯一的定义。
pub(crate) fn prelude() -> String {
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
  class InputError extends Error {
    constructor(message) { super(message); this.name = "InputError"; }
  }
  define(globalThis, "InputError", InputError);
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

struct State {
    limits: StoreLimits,
    channel: Arc<Mutex<Channel>>,
    /// 引擎还没取走的一行
    received: String,
}

/// 准备好、还没有运行的引擎。
pub struct Loaded {
    store: Store<State>,
    instance: Instance,
}

/// 要在放弃系统权限之前做：之后不能再产生可执行内存，预留的地址空间也会超过上限。
/// `memory` 是整个 WASM 内存的上限。
pub fn load(memory: usize, channel: Arc<Mutex<Channel>>) -> Result<Loaded> {
    let config = engine_config();
    // 不为捕捉崩溃另开线程
    #[cfg(target_os = "macos")]
    let config = {
        let mut config = config;
        config.macos_use_mach_ports(false);
        config
    };
    let engine = Engine::new(&config)?;
    // SAFETY: 是 build.rs 编译出来的
    let module = unsafe { Module::deserialize(&engine, CODE)? };
    let state = State {
        limits: StoreLimitsBuilder::new().memory_size(memory).build(),
        channel,
        received: String::new(),
    };
    let mut store = Store::new(&engine, state);
    store.limiter(|s| &mut s.limits);
    let instance = linker(&engine, &module)?.instantiate(&mut store, &module)?;
    Ok(Loaded { store, instance })
}

impl Loaded {
    /// 运行应用的代码。结果由引擎自己发出去；引擎崩溃时返回原因。
    pub(super) fn run(mut self, job: Job) -> std::result::Result<(), String> {
        let Work::Run {
            code,
            export,
            args,
            canvas,
        } = job.work
        else {
            return Err("不是要运行应用".into());
        };
        let prelude = match canvas {
            true => crate::ui::canvas::prelude_to_check(),
            false => prelude(),
        };
        self.store.data_mut().received = json!({
            "memory": job.memory,
            "message_bytes": job.message_bytes,
            "max_log": MAX_LOG,
            "max_log_line": MAX_LOG_LINE,
            "prelude": prelude,
            "code": code,
            "export": export,
            "args": args,
        })
        .to_string();
        // 引擎是一份库：先让它自己准备好
        if let Ok(f) = self
            .instance
            .get_typed_func::<(), ()>(&mut self.store, "_initialize")
        {
            f.call(&mut self.store, ()).map_err(|e| e.to_string())?;
        }
        self.instance
            .get_typed_func::<(), ()>(&mut self.store, "run")
            .and_then(|f| f.call(&mut self.store, ()))
            .map_err(|e| match e.downcast_ref::<Trap>() {
                Some(Trap::StackOverflow) => "嵌套太深，已中止".into(),
                _ => format!("引擎崩溃，多半是超过内存上限：{e}"),
            })
    }
}

fn memory(caller: &mut Caller<'_, State>) -> Result<Memory> {
    match caller.get_export("memory") {
        Some(Extern::Memory(m)) => Ok(m),
        _ => bail!("引擎没有导出内存"),
    }
}

/// 引擎能调用的全部函数。
fn linker(engine: &Engine, module: &Module) -> Result<Linker<State>> {
    let mut l: Linker<State> = Linker::new(engine);
    l.func_wrap(
        "host",
        "send",
        |mut caller: Caller<'_, State>, at: u32, length: u32| -> Result<()> {
            let (data, state) = memory(&mut caller)?.data_and_store_mut(&mut caller);
            let Some(text) = data
                .get(at as usize..)
                .and_then(|d| d.get(..length as usize))
            else {
                bail!("引擎给的地址越界");
            };
            state.channel.lock().unwrap().write(text);
            Ok(())
        },
    )?;
    l.func_wrap("host", "receive", |mut caller: Caller<'_, State>| -> u32 {
        let state = caller.data_mut();
        // 第一行是 `Job`，已经放好了
        if state.received.is_empty() {
            state.received = state.channel.lock().unwrap().read();
        }
        state.received.len() as u32
    })?;
    l.func_wrap(
        "host",
        "take",
        |mut caller: Caller<'_, State>, at: u32| -> Result<()> {
            let text = std::mem::take(&mut caller.data_mut().received);
            memory(&mut caller)?.write(&mut caller, at as usize, text.as_bytes())?;
            Ok(())
        },
    )?;
    wasi(&mut l, module)?;
    Ok(l)
}

/// Rust 和 C 的标准库会用到的 WASI 函数。都不接触系统：没有环境变量和文件，时间停在 0，
/// 随机数全是 0（应用拿不到时钟和随机数，见 prelude）。
fn wasi(l: &mut Linker<State>, module: &Module) -> Result<()> {
    const WASI: &str = "wasi_snapshot_preview1";
    /// “没有这个文件”
    const BADF: i32 = 8;
    l.func_wrap(
        WASI,
        "environ_sizes_get",
        |mut caller: Caller<'_, State>, count: u32, size: u32| -> Result<i32> {
            let m = memory(&mut caller)?;
            m.write(&mut caller, count as usize, &[0; 4])?;
            m.write(&mut caller, size as usize, &[0; 4])?;
            Ok(0)
        },
    )?;
    l.func_wrap(WASI, "environ_get", |_: u32, _: u32| 0)?;
    l.func_wrap(
        WASI,
        "clock_time_get",
        |mut caller: Caller<'_, State>, _: u32, _: u64, at: u32| -> Result<i32> {
            memory(&mut caller)?.write(&mut caller, at as usize, &[0; 8])?;
            Ok(0)
        },
    )?;
    l.func_wrap(
        WASI,
        "random_get",
        |mut caller: Caller<'_, State>, at: u32, length: u32| -> Result<i32> {
            let data = memory(&mut caller)?.data_mut(&mut caller);
            match data
                .get_mut(at as usize..)
                .and_then(|d| d.get_mut(..length as usize))
            {
                Some(d) => d.fill(0),
                None => bail!("引擎给的地址越界"),
            }
            Ok(0)
        },
    )?;
    l.func_wrap(WASI, "proc_exit", |_: u32| -> Result<()> {
        bail!("引擎自己退出")
    })?;
    // 剩下的都是文件操作
    for i in module.imports() {
        if let ExternType::Func(t) = i.ty()
            && i.module() == WASI
            && i.name().starts_with("fd_")
        {
            l.func_new(WASI, i.name(), t, |_, _, out| {
                out[0] = Val::I32(BADF);
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    /// 引擎能用的外部函数只有这些；多出来的要先想清楚。
    #[test]
    fn the_engine_can_only_exchange_lines() {
        let engine = Engine::new(&engine_config()).unwrap();
        // SAFETY: 是 build.rs 编译出来的
        let module = unsafe { Module::deserialize(&engine, CODE).unwrap() };
        let mut names: Vec<_> = module
            .imports()
            .filter(|i| i.module() == "host")
            .map(|i| i.name().to_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["receive", "send", "take"]);
    }

    /// crates/engine 改过之后要运行那里的 build.sh。
    #[test]
    fn the_engine_is_up_to_date() {
        let mut h = Sha256::new();
        for f in ["Cargo.toml", "Cargo.lock", "build.sh", "src/lib.rs"] {
            let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/");
            h.update(std::fs::read(format!("{dir}{f}")).unwrap());
        }
        let now: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(now, include_str!("engine.sources").trim());
    }
}
