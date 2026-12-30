//! 网络进程把自己关起来：之后只能联网、用已经给它的 fd。它要听陌生人说话，用的库也常有漏洞，
//! 所以被攻破时也不能让它碰到文件、别的进程和设备私钥。

/// 除了已经占的，最多再用多少内存：陌生人让它一直占内存时，是它自己崩掉重来，不拖累整台机器。
#[cfg(any(target_os = "linux", target_os = "android"))]
const MEMORY: u64 = 1 << 30;

/// 做不到就不能往下。`relayed`：要不要能开 TCP，只有中转用得到。
///
/// 要在开线程以前调用。0 号 fd 留着，其余的都关掉。
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn confine(relayed: bool) -> Result<(), String> {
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
    crate::os_sandbox::seccomp::seccomp_network(relayed)
}

/// 没有和 seccomp 对应的办法，只尽力限制：Mac 上它仍然能打开文件。见 docs/status.md。
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn confine(_: bool) -> Result<(), String> {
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
