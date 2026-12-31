//! 网络进程和中转把自己关起来：之后只能联网、用已经给它的 fd。它们要听陌生人说话，用的库也常有漏洞，
//! 所以被攻破时也不能让它们碰到文件、别的进程和设备私钥。

/// 关起来以后还要做什么。
#[derive(Clone, Copy)]
pub enum For<'a> {
    /// 网络进程：收发 UDP；还能往这几个端口开 TCP（中转用），空的就不能开
    Network(&'a [u16]),
    /// 中转：只从核心给的 socket 接人，不能开新的
    #[cfg(not(target_os = "android"))]
    Relay,
}

/// 除了已经占的，最多再用多少内存：陌生人让它一直占内存时，是它自己崩掉重来，不拖累整台机器。
#[cfg(any(target_os = "linux", target_os = "android"))]
const MEMORY: u64 = 1 << 30;

/// 做不到就不能往下。
///
/// 要在开线程以前调用。0 号 fd 留着，其余的都关掉。
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn confine(what: For) -> Result<(), String> {
    use rustix::process::{Resource, Rlimit, Signal, setrlimit};

    let e = |e| format!("关不起来：{e}");
    // 核心退出时跟着结束
    rustix::process::set_parent_process_death_signal(Some(Signal::KILL)).map_err(e)?;
    // SAFETY: 没有指针参数；还没有别的代码拿着这些 fd
    if unsafe { libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0) } < 0 {
        return Err(format!("关闭文件：{}", std::io::Error::last_os_error()));
    }
    let pages: u64 = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|t| t.split(' ').next()?.parse().ok())
        .ok_or("读不到内存用量")?;
    let used = pages * rustix::param::page_size() as u64;
    for (what, most) in [
        (Resource::As, used + MEMORY),
        (Resource::Fsize, 0),
        (Resource::Nofile, 1024),
    ] {
        let most = Some(most);
        let l = Rlimit {
            current: most,
            maximum: most,
        };
        setrlimit(what, l).map_err(e)?;
    }
    crate::core_dump::forbid()?;
    // 用 root 运行时（如 VPS），不然能改网卡和路由
    #[cfg(target_os = "linux")]
    crate::os_sandbox::drop_privileges()?;
    match what {
        For::Network(ports) => {
            // 只有 6.7 起的内核能限制端口；安卓上有的系统一叫它就把进程结束掉，不试
            #[cfg(target_os = "linux")]
            if !ports.is_empty() {
                crate::os_sandbox::landlock::only_connect_to(ports)?;
            }
            crate::os_sandbox::seccomp::seccomp_network(!ports.is_empty())
        }
        #[cfg(not(target_os = "android"))]
        For::Relay => crate::os_sandbox::seccomp::seccomp_relay(),
    }
}

/// 没有和 seccomp 对应的办法，只尽力限制：Mac 上它仍然能打开文件。见 docs/status.md。
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn confine(_: For) -> Result<(), String> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    for what in [Resource::Fsize, Resource::Nproc] {
        let l = Rlimit {
            current: Some(0),
            maximum: Some(0),
        };
        let _ = setrlimit(what, l);
    }
    crate::core_dump::forbid()
}
