//! 崩溃时不留下核心转储：里面可能有密钥和用户的内容。

use std::{io, os::unix::process::CommandExt, process::Command, sync::OnceLock};

/// 开发时设成 1，就按系统的设置留转储。沙箱里仍然不留。
pub const KEEP: &str = "WISHLEDGER_CORE_DUMPS";

/// 启动时的上限，给用户自己的程序用。
static ORIGINAL: OnceLock<libc::rlimit> = OnceLock::new();

fn get() -> io::Result<libc::rlimit> {
    let mut l = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: 指向有效的 rlimit
    match unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut l) } {
        0 => Ok(l),
        _ => Err(io::Error::last_os_error()),
    }
}

fn set(l: libc::rlimit) -> io::Result<()> {
    // SAFETY: 指向有效的 rlimit
    match unsafe { libc::setrlimit(libc::RLIMIT_CORE, &l) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Linux 上不能用 0：系统把转储交给程序处理时（如 systemd-coredump），0 照样会启动它，
/// 把命令行、环境变量记进系统日志；内核只在正好是 1 时跳过。
/// 启动我们的环境可能已经把硬上限设成 0，那时调不高，就用 0。
fn off(l: &libc::rlimit) -> libc::rlim_t {
    if cfg!(any(target_os = "linux", target_os = "android")) && l.rlim_max > 0 {
        1
    } else {
        0
    }
}

/// 这个进程和它启动的程序都不留，也调不回来。沙箱里用。
pub(crate) fn forbid() -> Result<(), String> {
    get()
        .and_then(|l| {
            let n = off(&l);
            set(libc::rlimit {
                rlim_cur: n,
                rlim_max: n,
            })
        })
        .map_err(|e| format!("关闭核心转储：{e}"))
}

/// 这个进程不留。`main` 一开始就调用。只改软上限，硬上限留着，[`as_user`] 才调得回来。
pub fn turn_off() -> Result<(), String> {
    get()
        .and_then(|l| {
            set(libc::rlimit {
                rlim_cur: off(&l),
                ..l
            })?;
            let _ = ORIGINAL.set(l);
            Ok(())
        })
        .map_err(|e| format!("关闭核心转储：{e}"))
}

/// 用户自己的程序（浏览器、外部命令）用启动时的上限，和用户自己打开它一样。
pub fn as_user(c: &mut Command) -> &mut Command {
    if let Some(l) = ORIGINAL.get().copied() {
        // SAFETY: fork 之后只调用 setrlimit，它可以在信号处理函数里用
        unsafe { c.pre_exec(move || set(l)) };
    }
    c
}
