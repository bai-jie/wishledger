//! 沙箱：每次运行开一个子进程，在里面跑应用的 actor。JS 引擎 QuickJS 编译成了 WASM（engine.rs）。
//!
//! 这里是可信的一侧：启动帮手进程（同一个可执行文件加隐藏子命令 `HELPER`），处理它发来的
//! 请求，超时、停用时直接杀掉。child.rs 是另一侧。两边用一对 socket 通信，一行一个 JSON：
//! 先发一行 `Job`，之后子进程每发一个请求等一行回复，最后发 `done` 或 `failed`。
//! 去掉 TypeScript 类型也在这样的子进程里做：畸形的源码能让分析程序崩溃。
//!
//! 子进程的任何内容都不可信：每行有长度、嵌套和个数上限，不合格就杀掉；是哪个应用、哪次运行
//! 由这一侧决定。找不到帮手程序就报错，不会退回在本进程里执行。

mod child;
mod engine;

use std::{
    io::{ErrorKind, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    process::{Child, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    bounds::{MAX_DEPTH, check_text, check_value},
    checker::CheckJob,
    helper::Helper,
    text::clip,
    types::{Reply, RequestError},
};

/// 隐藏子命令的名字。可执行文件的 main 要先检查它，再调用 `helper_main`。
pub const HELPER: &str = "__actor";

/// 帮手进程的入口，不会返回。
pub fn helper_main() -> ! {
    child::main()
}

/// 一次运行的日志总量和每行的长度。
pub const MAX_LOG: usize = 16 * 1024;
pub const MAX_LOG_LINE: usize = 4000;
/// 发给子进程的一行；网页正文转成 JSON 后可能变长几倍。
const MAX_REPLY_LINE: u64 = 32 << 20;
/// 一个源码文件的大小。
const MAX_SOURCE: usize = 256 * 1024;
/// 隔多久看一次该不该停下。
const POLL: Duration = Duration::from_millis(50);

/// 处理子进程发来的请求。
pub trait Host: Send + Sync {
    fn request(&self, capability: &str, args: Value, reason: Option<String>) -> Reply;
    fn log(&self, line: &str);
    /// 要马上停下的原因，如应用被停用。会频繁调用。
    fn cancelled(&self) -> Option<String> {
        None
    }
}

/// 一次运行的时间上限和中止标志。等待审批和模型的时间不算在内。
pub struct Budget {
    start: Instant,
    limit: Duration,
    waited_ms: AtomicU64,
    aborted: Mutex<Option<String>>,
}

impl Budget {
    pub fn new(limit: Duration) -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            limit,
            waited_ms: AtomicU64::new(0),
            aborted: Mutex::new(None),
        })
    }
    /// 把等待审批或模型的时间扣除。
    pub fn add_wait(&self, d: Duration) {
        self.waited_ms
            .fetch_add(d.as_millis() as u64, Ordering::Relaxed);
    }
    pub fn waited(&self) -> Duration {
        Duration::from_millis(self.waited_ms.load(Ordering::Relaxed))
    }
    /// 中止运行：之后 actor 不能再执行，也不能再发请求。
    pub fn abort(&self, reason: impl Into<String>) {
        self.aborted.lock().unwrap().get_or_insert(reason.into());
    }
    pub fn stopped(&self) -> Option<String> {
        if let Some(r) = self.aborted.lock().unwrap().clone() {
            return Some(r);
        }
        let used = self.start.elapsed().saturating_sub(self.waited());
        (used > self.limit).then(|| format!("运行超过 {} 秒，已中止", self.limit.as_secs_f32()))
    }
}

pub struct SandboxLimits {
    /// QuickJS 或编译器能用的内存
    pub memory: usize,
    /// 一个请求的参数或返回值
    pub message_bytes: usize,
}

/// 发给子进程的第一行。
#[derive(Serialize, Deserialize)]
struct Job {
    memory: usize,
    message_bytes: usize,
    cpu_seconds: u64,
    work: Work,
}

#[derive(Serialize, Deserialize)]
enum Work {
    Run {
        code: String,
        export: String,
        args: Vec<Value>,
    },
    StripTypes {
        name: String,
        source: String,
    },
    CheckTypes(CheckJob),
}

/// 子进程发来的一行。
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum FromChild {
    Request {
        capability: String,
        args: Value,
        reason: Option<String>,
    },
    Log(String),
    Done(Value),
    Failed(String),
    /// 应用抛出了 `InputError`
    InputError(String),
}

/// 没有做成的原因。
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    Error(String),
    /// 应用说用户填得不对，只有界面操作里算数
    Input(String),
}

impl Failure {
    pub fn text(self) -> String {
        match self {
            Failure::Error(e) | Failure::Input(e) => e,
        }
    }
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Error(e)
    }
}
impl From<&str> for Failure {
    fn from(e: &str) -> Self {
        Failure::Error(e.into())
    }
}

/// 应用导出的函数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Export {
    /// 处理事件和请求
    Default,
    /// 画界面
    View,
    /// 处理一次界面操作
    Act,
}

impl Export {
    fn name(self) -> &'static str {
        match self {
            Export::Default => "default",
            Export::View => "view",
            Export::Act => "act",
        }
    }
}

/// 离开时一定杀掉子进程。
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(helper: &Helper) -> Result<(Killed, UnixStream), String> {
    let fail = |e: std::io::Error| format!("沙箱启动失败：{e}");
    let (ours, theirs) = UnixStream::pair().map_err(fail)?;
    let mut c = helper.command().map_err(fail)?;
    c.arg(HELPER);
    // 单元测试里没有可执行文件，用测试程序自己当帮手（见 tests.rs 的 actor_helper）
    #[cfg(test)]
    c.args(["--exact", "tests::actor_helper", "--test-threads=1"]);
    let child = c
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // 终端里的 Ctrl-C 不直接打断它，由我们决定
        .process_group(0)
        .spawn()
        .map_err(|e| format!("沙箱启动失败：{}：{e}", helper.path().display()))?;
    let child = Killed(child);
    ours.set_read_timeout(Some(POLL)).map_err(fail)?;
    ours.set_write_timeout(Some(POLL)).map_err(fail)?;
    Ok((child, ours))
}

fn again(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// 运行一个 actor：调用一个导出的函数，返回它的返回值。`args` 的最后一个是 `Context`。
pub fn run(
    helper: Option<&Helper>,
    js: &str,
    export: Export,
    args: Vec<Value>,
    host: &dyn Host,
    budget: &Budget,
    limits: &SandboxLimits,
) -> Result<Value, Failure> {
    let work = Work::Run {
        code: js.into(),
        export: export.name().into(),
        args,
    };
    exchange(helper, work, host, budget, limits)
}

/// 要马上停下的原因；会频繁调用。
pub type Stop<'a> = &'a (dyn Fn() -> Option<String> + Sync);

/// 只做计算、不发请求的工作。
struct Nothing<'a>(Stop<'a>);
impl Host for Nothing<'_> {
    fn request(&self, _: &str, _: Value, _: Option<String>) -> Reply {
        Reply::Error(RequestError::failed("不能发请求"))
    }
    fn log(&self, _: &str) {}
    fn cancelled(&self) -> Option<String> {
        (self.0)()
    }
}

/// 类型检查，见 checker。
pub(crate) fn check_types(
    helper: Option<&Helper>,
    job: CheckJob,
    limits: &SandboxLimits,
    time: Duration,
    stop: Stop,
) -> Result<Value, String> {
    let work = Work::CheckTypes(job);
    exchange(helper, work, &Nothing(stop), &Budget::new(time), limits).map_err(Failure::text)
}

/// 去掉类型，得到可执行的 JS。
pub fn strip_types(
    helper: Option<&Helper>,
    name: &str,
    source: &str,
    limits: &SandboxLimits,
    stop: Stop,
) -> Result<String, String> {
    if source.len() > MAX_SOURCE {
        return Err(format!("{name}.ts 超过 {} KB", MAX_SOURCE / 1024));
    }
    let work = Work::StripTypes {
        name: name.into(),
        source: source.into(),
    };
    let budget = Budget::new(Duration::from_secs(20));
    match exchange(helper, work, &Nothing(stop), &budget, limits) {
        Ok(Value::String(code)) => Ok(code),
        Ok(_) => Err(format!("{name}.ts 处理失败")),
        Err(e) => Err(format!("{name}.ts：{}", e.text())),
    }
}

fn exchange(
    helper: Option<&Helper>,
    work: Work,
    host: &dyn Host,
    budget: &Budget,
    limits: &SandboxLimits,
) -> Result<Value, Failure> {
    let helper = helper.ok_or("找不到沙箱的帮手程序，不能运行应用")?;
    let stop = || budget.stopped().or_else(|| host.cancelled());
    let (mut child, socket) = spawn(helper)?;
    let mut socket = Lines {
        socket,
        buffer: vec![],
        searched: 0,
        // 请求里除了参数还有能力名和原因
        limit: limits.message_bytes + 64 * 1024,
        stop: &stop,
    };
    let job = Job {
        work,
        memory: limits.memory,
        message_bytes: limits.message_bytes,
        // 正常由我们按时杀掉；这是我们自己出问题时的保险
        cpu_seconds: budget.limit.as_secs() + 5,
    };
    let job = serde_json::to_string(&job).map_err(|e| e.to_string())?;
    let mut ended = socket.write(job).err();
    loop {
        let line = match ended.take() {
            Some(e) => Err(e),
            None => socket.read(),
        };
        let line = match line {
            Ok(l) => l,
            Err(End::Stopped(reason)) => return Err(reason.into()),
            Err(End::Closed) => return Err(stop().unwrap_or_else(|| died(&mut child.0)).into()),
        };
        let bad = |e: String| format!("沙箱发来的内容不合格，已中止：{e}");
        // 外面包了两层
        let too_big = |e: String| format!("应用给出的{e}，已中止");
        check_text(&line, MAX_DEPTH + 2).map_err(too_big)?;
        match serde_json::from_str(&line).map_err(|e| bad(e.to_string()))? {
            FromChild::Request {
                capability,
                args,
                reason,
            } => {
                drop(line);
                let reply = host.request(&capability, args, reason);
                if let Some(reason) = stop() {
                    return Err(reason.into());
                }
                let reply = serde_json::to_string(&reply).map_err(|e| e.to_string())?;
                if reply.len() as u64 >= MAX_REPLY_LINE {
                    return Err("回复太大，已中止".into());
                }
                ended = socket.write(reply).err();
            }
            FromChild::Log(l) => host.log(&l),
            FromChild::Done(v) => {
                check_value(&v).map_err(too_big)?;
                return stop().map_or(Ok(v), |e| Err(e.into()));
            }
            FromChild::Failed(e) => {
                return Err(stop().unwrap_or_else(|| clip(&e, 4000)).into());
            }
            FromChild::InputError(e) => {
                return Err(match stop() {
                    Some(reason) => Failure::Error(reason),
                    None => Failure::Input(clip(&e, 1000)),
                });
            }
        }
    }
}

/// 子进程自己结束了：多半是超过了内存上限。
fn died(child: &mut Child) -> String {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
            Ok(Some(s)) if s.signal().is_some() => {
                return format!(
                    "沙箱意外退出（信号 {}），多半是超过内存上限或嵌套太深",
                    s.signal().unwrap_or_default()
                );
            }
            _ => return "沙箱意外退出；帮手程序可能不对".into(),
        }
    }
}

enum End {
    Closed,
    Stopped(String),
}

/// 按行收发，一行的长度有上限；其间一直检查该不该停下。
struct Lines<'a> {
    socket: UnixStream,
    buffer: Vec<u8>,
    searched: usize,
    limit: usize,
    stop: &'a dyn Fn() -> Option<String>,
}

impl Lines<'_> {
    fn check(&self) -> Result<(), End> {
        (self.stop)().map_or(Ok(()), |r| Err(End::Stopped(r)))
    }

    fn write(&mut self, mut line: String) -> Result<(), End> {
        line.push('\n');
        let mut left = line.as_bytes();
        while !left.is_empty() {
            match self.socket.write(left) {
                Ok(n) => left = &left[n..],
                Err(e) if again(&e) => self.check()?,
                Err(_) => return Err(End::Closed),
            }
        }
        Ok(())
    }

    fn read(&mut self) -> Result<String, End> {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            if let Some(i) = self.buffer[self.searched..]
                .iter()
                .position(|b| *b == b'\n')
            {
                let rest = self.buffer.split_off(self.searched + i + 1);
                let line = std::mem::replace(&mut self.buffer, rest);
                self.searched = 0;
                return String::from_utf8(line)
                    .map_err(|_| End::Stopped("沙箱发来的内容不合格，已中止".into()));
            }
            self.searched = self.buffer.len();
            if self.buffer.len() > self.limit {
                let kb = self.limit / 1024;
                return Err(End::Stopped(format!("沙箱发来的内容超过 {kb} KB，已中止")));
            }
            self.check()?;
            match self.socket.read(&mut chunk) {
                Ok(0) => return Err(End::Closed),
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if again(&e) => {}
                Err(_) => return Err(End::Closed),
            }
        }
    }
}
