//! seccomp 过滤器：两种沙箱共用的写法，和应用沙箱用的那一份。Linux 和 Android 都有。

use std::io;

#[cfg(target_os = "linux")]
use libc as bpf;
/// libc 的 Android 部分没有这些。是内核固定的接口，值和 Linux 上一样。
#[cfg(target_os = "android")]
mod bpf {
    pub const BPF_LD: u32 = 0x00;
    pub const BPF_JMP: u32 = 0x05;
    pub const BPF_RET: u32 = 0x06;
    pub const BPF_W: u32 = 0x00;
    pub const BPF_ABS: u32 = 0x20;
    pub const BPF_JEQ: u32 = 0x10;
    pub const BPF_JGE: u32 = 0x30;
    pub const BPF_JSET: u32 = 0x40;
    pub const BPF_K: u32 = 0x00;
}

pub(super) type Result<T> = std::result::Result<T, String>;

pub(super) fn check(what: &str, r: libc::c_long) -> Result<libc::c_long> {
    if r < 0 {
        Err(format!("{what}：{}", io::Error::last_os_error()))
    } else {
        Ok(r)
    }
}

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

pub(super) const LOAD: u16 = (bpf::BPF_LD | bpf::BPF_W | bpf::BPF_ABS) as u16;
pub(super) const EQ: u16 = (bpf::BPF_JMP | bpf::BPF_JEQ | bpf::BPF_K) as u16;
const GE: u16 = (bpf::BPF_JMP | bpf::BPF_JGE | bpf::BPF_K) as u16;
pub(super) const SET: u16 = (bpf::BPF_JMP | bpf::BPF_JSET | bpf::BPF_K) as u16;
pub(super) const RET: u16 = (bpf::BPF_RET | bpf::BPF_K) as u16;
/// struct seccomp_data 里第 n 个参数的位置（小端的低 32 位）。
pub(super) const fn arg(n: u32) -> u32 {
    16 + 8 * n
}

pub(super) fn op(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

pub(super) fn errno(e: i32) -> u32 {
    libc::SECCOMP_RET_ERRNO | e as u32
}

/// 过滤器的开头：架构不对就结束进程，然后读入系统调用号。
pub(super) fn filter_head() -> Vec<libc::sock_filter> {
    let (nr, arch) = (0, 4); // struct seccomp_data 里的位置
    vec![
        op(LOAD, arch, 0, 0),
        op(EQ, ARCH, 1, 0),
        op(RET, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
        op(LOAD, nr, 0, 0),
        // x32 的调用号，绕得过按号码的判断
        op(GE, 0x4000_0000, 0, 1),
        op(RET, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
    ]
}

/// 装上过滤器，对进程里的全部线程生效。要先设好 no_new_privs。
pub(super) fn install(mut f: Vec<libc::sock_filter>) -> Result<()> {
    let p = libc::sock_fprog {
        len: f.len() as u16,
        filter: f.as_mut_ptr(),
    };
    // SAFETY: p 指向有效的过滤器，内核会复制并检查它
    let r = check("seccomp", unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_TSYNC,
            &p as *const libc::sock_fprog,
        )
    })?;
    // 正数是没能同步的线程号
    if r == 0 {
        Ok(())
    } else {
        Err("seccomp：有线程没有受到限制".into())
    }
}

/// 应用的 actor 能用的系统调用：收发已打开的 fd、管理自己的内存和线程。其余一律失败。
const PURE: &[libc::c_long] = &[
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_futex,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_rt_sigreturn,
    libc::SYS_rt_sigprocmask,
    // 崩溃时标准库要先还原信号的处理方式才能结束，不给它就会空转
    libc::SYS_rt_sigaction,
    libc::SYS_sigaltstack,
    libc::SYS_clock_gettime,
    libc::SYS_gettimeofday,
    libc::SYS_getrandom,
    libc::SYS_sched_yield,
    libc::SYS_restart_syscall,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

/// 本进程从此只能计算和收发已打开的 fd：不能打开文件、联网、启动程序、产生新的可执行内存。
pub(crate) fn seccomp_pure_compute() -> Result<()> {
    // SAFETY: 没有指针参数
    check("no_new_privs", unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into()
    })?;
    let mut f = filter_head();
    for n in PURE {
        f.push(op(EQ, *n as u32, 0, 1));
        f.push(op(RET, libc::SECCOMP_RET_ALLOW, 0, 0));
    }
    for n in [libc::SYS_mmap, libc::SYS_mprotect] {
        f.extend([
            op(EQ, n as u32, 0, 4),
            op(LOAD, arg(2), 0, 0),
            op(SET, libc::PROT_EXEC as u32, 0, 1),
            op(RET, errno(libc::EPERM), 0, 0),
            op(RET, libc::SECCOMP_RET_ALLOW, 0, 0),
        ]);
    }
    f.push(op(RET, errno(libc::EPERM), 0, 0));
    install(f)
}
