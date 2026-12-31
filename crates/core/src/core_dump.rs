//! 崩溃时不留下核心转储：里面可能有密钥和用户的内容。
//!
//! 安卓不看 `RLIMIT_CORE`：系统给每个程序装了崩溃处理（bionic 的 debuggerd），由它把寄存器和一段段内存存成
//! tombstone。`PR_SET_DUMPABLE` 也挡不住，它会自己先改回来。所以把那几个信号还原成默认的：直接结束，什么都不存。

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

/// 去掉安卓装的崩溃处理。要在开线程、装自己的信号处理（WASM 引擎会装）之前。
/// 执行别的程序后系统会重新装，所以每个程序都要自己调用。
#[cfg(target_os = "android")]
fn drop_handlers() -> io::Result<()> {
    // 见 bionic 的 debuggerd_register_handlers
    const CRASHES: [libc::c_int; 8] = [
        libc::SIGABRT,
        libc::SIGBUS,
        libc::SIGFPE,
        libc::SIGILL,
        libc::SIGSEGV,
        libc::SIGSTKFLT,
        libc::SIGSYS,
        libc::SIGTRAP,
    ];
    /// 系统要正在运行的程序存一份时用的（BIONIC_SIGNAL_DEBUGGER）。默认的处理是结束，所以不理它。
    const ASKED: libc::c_int = 35;
    let all = CRASHES.map(|s| (s, libc::SIG_DFL));
    for (s, f) in all.into_iter().chain([(ASKED, libc::SIG_IGN)]) {
        // SAFETY: 换成系统自带的处理，不涉及我们的函数
        if unsafe { libc::signal(s, f) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
#[cfg(not(target_os = "android"))]
fn drop_handlers() -> io::Result<()> {
    Ok(())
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
    drop_handlers()
        .and_then(|()| get())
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
/// 桌面版也直接用这个文件；核心和命令行里用 `open_files::as_user`，它还管能打开多少个文件。
pub fn as_user(c: &mut Command) -> &mut Command {
    if let Some(l) = ORIGINAL.get().copied() {
        // SAFETY: fork 之后只调用 setrlimit，它可以在信号处理函数里用
        unsafe { c.pre_exec(move || set(l)) };
    }
    c
}
