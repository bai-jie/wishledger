//! seccomp 过滤器：两种沙箱共用的写法，和应用沙箱用的那一份。Linux 和 Android 都有。

use std::io;

#[cfg(target_os = "linux")]
use libc as bpf;
/// libc 的 Android 部分没有这些。是内核固定的接口，值和 Linux 上一样。
#[cfg(target_os = "android")]
mod bpf {
    pub const BPF_LD: u32 = 0x00;
    pub const BPF_ALU: u32 = 0x04;
    pub const BPF_JMP: u32 = 0x05;
    pub const BPF_RET: u32 = 0x06;
    pub const BPF_W: u32 = 0x00;
    pub const BPF_ABS: u32 = 0x20;
    pub const BPF_JEQ: u32 = 0x10;
    pub const BPF_JGE: u32 = 0x30;
    pub const BPF_JSET: u32 = 0x40;
    pub const BPF_AND: u32 = 0x50;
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
const AND: u16 = (bpf::BPF_ALU | bpf::BPF_AND | bpf::BPF_K) as u16;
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

/// 新建 namespace 的。
pub(super) const NAMESPACES: u32 = (libc::CLONE_NEWUSER
    | libc::CLONE_NEWNS
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWCGROUP) as u32;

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

/// 网络进程（link/）比中转多的：自己开 socket，一次收发好几个 UDP 包。
const NETWORK: &[libc::c_long] = &[
    libc::SYS_bind,
    libc::SYS_connect,
    libc::SYS_sendmmsg,
    libc::SYS_recvmmsg,
];

/// 网络进程和中转另外能用的：收发、等待、管理自己的线程。
const SERVE: &[libc::c_long] = &[
    libc::SYS_readv,
    libc::SYS_writev,
    libc::SYS_close,
    libc::SYS_getsockname,
    libc::SYS_getpeername,
    libc::SYS_getsockopt,
    libc::SYS_setsockopt,
    libc::SYS_sendto,
    libc::SYS_recvfrom,
    libc::SYS_sendmsg,
    libc::SYS_recvmsg,
    libc::SYS_shutdown,
    libc::SYS_epoll_create1,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_epoll_wait,
    libc::SYS_ppoll,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    libc::SYS_eventfd2,
    libc::SYS_nanosleep,
    libc::SYS_clock_nanosleep,
    libc::SYS_sched_getaffinity,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_set_robust_list,
    #[cfg(target_os = "linux")]
    libc::SYS_rseq,
];

const ALLOW: libc::sock_filter = libc::sock_filter {
    code: RET,
    jt: 0,
    jf: 0,
    k: libc::SECCOMP_RET_ALLOW,
};

/// 调用号是 `n` 时照 `then` 办，它的每条路都要给出结果。
fn when(f: &mut Vec<libc::sock_filter>, n: libc::c_long, then: &[libc::sock_filter]) {
    f.push(op(EQ, n as u32, 0, then.len() as u8));
    f.extend_from_slice(then);
}

/// 第 `n` 个参数是这几个之一才行。
fn one_of(n: u32, values: &[libc::c_int]) -> Vec<libc::sock_filter> {
    let mut f = vec![op(LOAD, arg(n), 0, 0)];
    for (i, v) in values.iter().enumerate() {
        f.push(op(EQ, *v as u32, (values.len() - i) as u8, 0));
    }
    f.extend([op(RET, errno(libc::EPERM), 0, 0), ALLOW]);
    f
}

/// 只计算、收发已打开的 fd，再加上 `more`。内存不能变成可执行的。
fn pure(more: &[libc::c_long]) -> Vec<libc::sock_filter> {
    let mut f = filter_head();
    for n in PURE.iter().chain(more) {
        when(&mut f, *n, &[ALLOW]);
    }
    for n in [libc::SYS_mmap, libc::SYS_mprotect] {
        let then = [
            op(LOAD, arg(2), 0, 0),
            op(SET, libc::PROT_EXEC as u32, 0, 1),
            op(RET, errno(libc::EPERM), 0, 0),
            ALLOW,
        ];
        when(&mut f, n, &then);
    }
    f
}

/// 其余的都不行；装上。
fn only(mut f: Vec<libc::sock_filter>) -> Result<()> {
    // SAFETY: 没有指针参数
    check("no_new_privs", unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into()
    })?;
    f.push(op(RET, errno(libc::EPERM), 0, 0));
    install(f)
}

/// 本进程从此只能计算和收发已打开的 fd：不能打开文件、联网、启动程序、产生新的可执行内存。
pub(crate) fn seccomp_pure_compute() -> Result<()> {
    only(pure(&[]))
}

/// 收发已经有的 socket、开自己的线程，再加上 `more`。不能开新的 socket。
fn serve(more: &[libc::c_long]) -> Vec<libc::sock_filter> {
    let mut f = pure(&[SERVE, more].concat());
    // 开自己的线程可以，开进程不行。clone3 的参数在内存里，过滤器看不到，说没有它，系统库就改用 clone
    when(
        &mut f,
        libc::SYS_clone3,
        &[op(RET, errno(libc::ENOSYS), 0, 0)],
    );
    let then = [
        op(LOAD, arg(0), 0, 0),
        op(SET, NAMESPACES, 2, 0),
        op(SET, libc::CLONE_THREAD as u32, 0, 1),
        ALLOW,
        op(RET, errno(libc::EPERM), 0, 0),
    ];
    when(&mut f, libc::SYS_clone, &then);
    when(&mut f, libc::SYS_prctl, &one_of(0, &[libc::PR_SET_NAME]));
    // 设成不阻塞；网卡开没开、一次能发多大（安卓的 getifaddrs 用）
    let ask = [
        libc::FIONBIO as libc::c_int, // 两个系统里的类型不同
        libc::SIOCGIFFLAGS as libc::c_int,
        libc::SIOCGIFMTU as libc::c_int,
    ];
    when(&mut f, libc::SYS_ioctl, &one_of(1, &ask));
    // 不给 F_SETOWN、F_SETSIG：能让内核替它给别的进程发信号
    let plain = [
        libc::F_GETFD,
        libc::F_SETFD,
        libc::F_GETFL,
        libc::F_SETFL,
        libc::F_DUPFD_CLOEXEC,
    ];
    when(&mut f, libc::SYS_fcntl, &one_of(1, &plain));
    // 两头都在自己手里，tokio 要用。数据报的那种不行：它能再连到别的程序的 Unix socket
    let then = [
        op(LOAD, arg(1), 0, 0),
        op(AND, 0xf, 0, 0),
        op(EQ, libc::SOCK_STREAM as u32, 1, 0),
        op(RET, errno(libc::EPERM), 0, 0),
        ALLOW,
    ];
    when(&mut f, libc::SYS_socketpair, &then);
    f
}

fn network(tcp: bool) -> Vec<libc::sock_filter> {
    let mut f = serve(NETWORK);
    // UDP；要中转时加上 TCP；还有问网卡、地址、路由用的那种 netlink。别的协议不行，内核会为它们加载少有人用的模块
    let stream = if tcp {
        libc::SOCK_STREAM
    } else {
        libc::SOCK_DGRAM
    };
    let then = [
        op(LOAD, arg(0), 0, 0),
        op(EQ, libc::AF_NETLINK as u32, 0, 2),
        op(LOAD, arg(2), 0, 0),
        op(EQ, libc::NETLINK_ROUTE as u32, 11, 10),
        op(EQ, libc::AF_INET as u32, 1, 0),
        op(EQ, libc::AF_INET6 as u32, 0, 8),
        op(LOAD, arg(1), 0, 0),
        op(AND, 0xf, 0, 0), // 其余的位是 SOCK_NONBLOCK、SOCK_CLOEXEC
        op(EQ, libc::SOCK_DGRAM as u32, 1, 0),
        op(EQ, stream as u32, 0, 4),
        op(LOAD, arg(2), 0, 0),
        op(EQ, 0, 3, 0),
        op(EQ, libc::IPPROTO_UDP as u32, 2, 0),
        op(EQ, libc::IPPROTO_TCP as u32, 1, 0),
        op(RET, errno(libc::EPERM), 0, 0),
        ALLOW,
    ];
    when(&mut f, libc::SYS_socket, &then);
    f
}

/// 本进程从此只能联网、收发已打开的 fd：不能打开文件、启动程序、碰别的进程，也不能连别的程序的
/// Unix socket。`tcp`：能不能开 TCP，不用中转时不需要。
pub(crate) fn seccomp_network(tcp: bool) -> Result<()> {
    only(network(tcp))
}

/// 本进程从此只能从已经在听的 socket 接人、收发已打开的 fd：不能开新的 socket，也就不能连到别处去。
#[cfg(not(target_os = "android"))]
pub(crate) fn seccomp_relay() -> Result<()> {
    only(serve(&[libc::SYS_accept4]))
}
