//! 帮手进程里的一半：先放弃一切系统权限，再运行应用的代码（engine.rs）、去掉类型、检查类型、解图片或解析信件。
//! 唯一的对外通道是 0 号 fd 上的 socket。

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::fd::FromRawFd,
    sync::{Arc, Mutex},
};

use serde_json::json;

use super::{Job, MAX_REPLY_LINE, Stopped, StoppedBy, Work, engine};
use crate::{text::clip, typescript::strip_types};

/// 和系统通信的 socket。两个方向都是一行一个 JSON。
pub struct Channel {
    from: BufReader<File>,
    to: File,
}

impl Channel {
    /// 读不到（对方退出了）就结束自己。
    pub fn read(&mut self) -> String {
        let mut line = String::new();
        match (&mut self.from).take(MAX_REPLY_LINE).read_line(&mut line) {
            Ok(n) if n > 0 && line.ends_with('\n') => line,
            _ => exit(),
        }
    }
    pub fn write(&mut self, line: &[u8]) {
        let r = self
            .to
            .write_all(line)
            .and_then(|_| self.to.write_all(b"\n"));
        if r.is_err() {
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
    let plain = plain_pointers();
    // SAFETY: 0 号 fd 是父进程给的 socket。两个 File 是同一个 fd（多开的会被 lock_down 关掉），
    // 都不会被丢弃：这个进程只用 _exit 结束
    let channel = unsafe {
        Channel {
            from: BufReader::new(File::from_raw_fd(0)),
            to: File::from_raw_fd(0),
        }
    };
    let channel = Arc::new(Mutex::new(channel));
    // 语法分析和引擎都是递归的，需要大一些的栈（用到才占内存）
    let work = move || {
        let line = channel.lock().unwrap().read();
        let out = match serde_json::from_str::<Job>(&line) {
            Err(e) => Err(system(format!("沙箱收到的内容看不懂：{e}"))),
            Ok(job) => {
                drop(line);
                plain.and_then(|()| perform(job, &channel))
            }
        };
        if let Err(e) = out {
            let e = Stopped::new(e.by, clip(&e.reason, 4000));
            let failed = json!({"stopped": e}).to_string();
            channel.lock().unwrap().write(failed.as_bytes());
        }
        exit();
    };
    let _ = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(work)
        .map(|t| t.join());
    exit()
}

/// 安卓在 arm64 上给堆指针的最高字节打标记，类型检查的库（tsrs）却把地址压进低 48 位，遇到就 panic。
/// 只在这个进程里关掉；已经分配的照常能释放。见 docs/design/android.md。
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
fn plain_pointers() -> Result<(), Stopped> {
    // bionic 的 malloc.h，libc 包里没有
    unsafe extern "C" {
        fn mallopt(what: libc::c_int, value: libc::c_int) -> libc::c_int;
    }
    const SET_HEAP_TAGGING_LEVEL: libc::c_int = -204;
    const NONE: libc::c_int = 0;
    // SAFETY: 没有指针参数
    if unsafe { mallopt(SET_HEAP_TAGGING_LEVEL, NONE) } == 1 {
        return Ok(());
    }
    Err(system("沙箱建不起来：系统不让关掉内存指针的标记".into()))
}
#[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
fn plain_pointers() -> Result<(), Stopped> {
    Ok(())
}

fn system(reason: String) -> Stopped {
    Stopped::new(StoppedBy::System, reason)
}

/// 做完并发出结果。
fn perform(job: Job, channel: &Arc<Mutex<Channel>>) -> Result<(), Stopped> {
    let failed = |e| system(format!("沙箱建不起来：{e}"));
    let theirs = |e| Stopped::new(StoppedBy::App, e);
    let limit = job.message_bytes;
    let text = match &job.work {
        Work::Run { .. } => {
            let engine = engine::load(job.memory + EXTRA_MEMORY, channel.clone())
                .map_err(|e| failed(e.to_string()))?;
            lock_down(&job).map_err(failed)?;
            return (engine.run(job)).map_err(|e| Stopped::new(StoppedBy::Limit, e));
        }
        Work::StripTypes { name, source } => {
            lock_down(&job).map_err(failed)?;
            json!(strip_types(name, source).map_err(theirs)?).to_string()
        }
        Work::CheckTypes(c) => {
            lock_down(&job).map_err(failed)?;
            crate::checker::run(c).map_err(theirs)?
        }
        Work::ShrinkPicture(p) => {
            lock_down(&job).map_err(failed)?;
            crate::picture::run(p).map_err(theirs)?
        }
        Work::ReadLetter(l) => {
            lock_down(&job).map_err(failed)?;
            crate::mail::run(l).map_err(theirs)?
        }
        Work::ReadCodes(c) => {
            lock_down(&job).map_err(failed)?;
            crate::picture::run_codes(c).map_err(theirs)?
        }
    };
    if text.len() > limit {
        return Err(theirs(format!("返回值超过 {} KB", limit / 1024)));
    }
    // 已经是 JSON 文字，不再解析一遍
    let done = format!("{{\"done\":{text}}}");
    channel.lock().unwrap().write(done.as_bytes());
    Ok(())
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

/// 除了 `Job` 里给的，收发的文字、引擎本身最多再用多少内存。
const EXTRA_MEMORY: usize = 160 << 20;

/// 之后只能收发 0 号 fd、用有限的内存和 CPU。做不到就不执行。
#[cfg(any(target_os = "linux", target_os = "android"))]
fn lock_down(s: &Job) -> Result<(), String> {
    // 系统退出时跟着结束，不留下来占 CPU
    // SAFETY: 没有指针参数
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
    crate::os_sandbox::inherited::close()?;
    let used: u64 = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|t| t.split(' ').next()?.parse().ok())
        .ok_or("读不到内存用量")?;
    // 已经占的主要是程序本身的映射
    // SAFETY: 没有指针参数
    let used = used * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    rlimit(libc::RLIMIT_AS, used + (s.memory + EXTRA_MEMORY) as u64)?;
    rlimit(libc::RLIMIT_CPU, s.cpu_seconds)?;
    crate::core_dump::forbid()?;
    rlimit(libc::RLIMIT_FSIZE, 0)?;
    crate::os_sandbox::seccomp::seccomp_pure_compute()
}

/// 没有和 seccomp 对应的办法，只尽力限制。应用的代码主要靠 WASM 隔离（engine.rs）。
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn lock_down(s: &Job) -> Result<(), String> {
    rlimit(libc::RLIMIT_CPU as _, s.cpu_seconds)?;
    let _ = rlimit(libc::RLIMIT_AS as _, 4 << 30);
    let _ = crate::core_dump::forbid();
    let _ = rlimit(libc::RLIMIT_FSIZE as _, 0);
    let _ = rlimit(libc::RLIMIT_NOFILE as _, 3);
    let _ = rlimit(libc::RLIMIT_NPROC as _, 0);
    Ok(())
}
