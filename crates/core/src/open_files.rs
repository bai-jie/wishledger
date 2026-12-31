//! 同时能打开多少个文件（连接也算）。Mac 上从访达打开的程序通常只有 256，Linux 上通常是 1024；
//! 转发端口时一条连接要占几个，用完了，账本和文件操作也会跟着出错。
//!
//! 只提高软上限。沙箱里的、网络进程、中转都另外设自己的，用户自己的程序用回启动时的。

use std::{os::unix::process::CommandExt, process::Command, sync::OnceLock};

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// 要够用，又不超过 Mac 的 `OPEN_MAX`（10240），不然设不上。
const ENOUGH: u64 = 4096;

/// 提高以前的软上限、硬上限。没有提高就没有。
static ORIGINAL: OnceLock<(Option<u64>, Option<u64>)> = OnceLock::new();

/// 该提高到多少；已经够了、没法再高就没有。没有上限的是 `None`。
fn better(soft: Option<u64>, hard: Option<u64>) -> Option<u64> {
    let to = hard.map_or(ENOUGH, |h| h.min(ENOUGH));
    (soft? < to).then_some(to)
}

/// `main` 里、分出沙箱里的那些角色以后调用。提高不了就保持原样。
pub fn raise() {
    let l = getrlimit(Resource::Nofile);
    let (soft, hard) = (l.current, l.maximum);
    let Some(to) = better(soft, hard) else { return };
    let l = Rlimit {
        current: Some(to),
        maximum: hard,
    };
    if setrlimit(Resource::Nofile, l).is_ok() {
        let _ = ORIGINAL.set((soft, hard));
    }
}

/// 用户自己的程序用启动时的上限，核心转储的也是。
pub fn as_user(c: &mut Command) -> &mut Command {
    crate::core_dump::as_user(c);
    if let Some((current, maximum)) = ORIGINAL.get().copied() {
        let set = move || Ok(setrlimit(Resource::Nofile, Rlimit { current, maximum })?);
        // SAFETY: fork 之后只调用 setrlimit，它可以在信号处理函数里用
        unsafe { c.pre_exec(set) };
    }
    c
}

#[test]
fn only_what_is_too_low_is_raised() {
    assert_eq!(better(Some(256), None), Some(4096));
    assert_eq!(better(Some(1024), Some(1 << 20)), Some(4096));
    assert_eq!(better(Some(256), Some(1000)), Some(1000));
    assert_eq!(better(Some(1000), Some(1000)), None);
    assert_eq!(better(Some(8192), Some(1 << 20)), None);
    assert_eq!(better(None, None), None);
}
