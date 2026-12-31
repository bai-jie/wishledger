//! 被关起来的进程，先关掉启动它的程序留给它的、打开着的文件。

use std::{fs, io, os::fd::RawFd};

/// 0、1、2 以外的全部关掉。要在开线程以前调用，而且没有别的代码拿着它们。
pub(crate) fn close() -> Result<(), String> {
    let done = match cfg!(target_os = "android") {
        // 安卓 13、14 的手机里有内核 5.9 以前的，没有 close_range；安卓也可能不许 app 用它，一用就被结束，所以不试
        true => Err(io::Error::from_raw_os_error(libc::ENOSYS)),
        // SAFETY: 没有指针参数
        false => match unsafe { libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        },
    };
    done.or_else(|e| match e.raw_os_error() {
        Some(libc::ENOSYS) => each(|fd| {
            // 直接用系统调用：安卓的 `close` 会先看是谁打开的，不是自己的就结束进程。报错的也已经关了
            // SAFETY: 没有指针参数；没有别的代码拿着这些 fd
            unsafe { libc::syscall(libc::SYS_close, fd) };
        }),
        _ => Err(e),
    })
    .map_err(|e| format!("关闭文件：{e}"))
}

/// 照 `/proc` 里列的一个个来。
fn each(mut f: impl FnMut(RawFd)) -> io::Result<()> {
    let mut open: Vec<RawFd> = vec![];
    for e in fs::read_dir("/proc/self/fd")? {
        let name = e?.file_name();
        let fd = name.to_str().and_then(|n| n.parse().ok());
        open.push(fd.ok_or(io::Error::other("认不出 /proc 里列的"))?);
    }
    // 读目录用的那一个也列在里面，这时已经关了
    open.into_iter().filter(|fd| *fd > 2).for_each(&mut f);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn finds_every_open_file_but_the_first_three() {
        let files: Vec<_> = (0..20).map(|_| fs::File::open("/").unwrap()).collect();
        let mut found = vec![];
        each(|fd| found.push(fd)).unwrap();
        assert!(files.iter().all(|f| found.contains(&f.as_raw_fd())));
        assert!(found.iter().all(|fd| *fd > 2));
    }
}
