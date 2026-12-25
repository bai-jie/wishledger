//! 帮手进程：建好 namespace、挂载、seccomp，再执行程序。
//!
//! 进程：H（帮手，等 P 结束）→ P（沙箱里的 1 号进程，监视内存和连接）→ C（程序）。
//! P 退出时内核会结束沙箱里的所有进程，H 的 waitpid 在那之后才返回。
//! 这里全程单线程，所以 fork 之后仍可以正常分配内存。

use std::{
    ffi::CString,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, symlink},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::Spec;

type Result<T> = std::result::Result<T, String>;

/// 旧的根目录在搭建期间的位置。
const OLD: &str = "/old";
const NEW: &str = "/new";

fn check(what: &str, r: libc::c_long) -> Result<libc::c_long> {
    if r < 0 {
        Err(format!("{what}：{}", io::Error::last_os_error()))
    } else {
        Ok(r)
    }
}

fn io<T>(what: impl std::fmt::Display, r: io::Result<T>) -> Result<T> {
    r.map_err(|e| format!("{what}：{e}"))
}

fn cstr(p: impl AsRef<Path>) -> Result<CString> {
    CString::new(p.as_ref().as_os_str().as_bytes()).map_err(|_| "路径里有空字符".into())
}

fn mount(from: &Path, to: &Path, kind: &str, flags: libc::c_ulong, data: &str) -> Result<()> {
    let (f, t, k, d) = (cstr(from)?, cstr(to)?, cstr(kind)?, cstr(data)?);
    // SAFETY: 参数都是有效的 C 字符串
    let r = unsafe { libc::mount(f.as_ptr(), t.as_ptr(), k.as_ptr(), flags, d.as_ptr().cast()) };
    check(&format!("挂载 {}", to.display()), r.into()).map(|_| ())
}

fn tmpfs(to: &Path, options: &str) -> Result<()> {
    io(to.display(), fs::create_dir_all(to))?;
    let flags = libc::MS_NOSUID | libc::MS_NODEV;
    mount(Path::new("tmpfs"), to, "tmpfs", flags, options)
}

/// 连同下面的挂载一起设成只读、不认 setuid 和设备文件。
fn lock_mount(path: &Path, read_only: bool, devices: bool) -> Result<()> {
    let mut attr = libc::MOUNT_ATTR_NOSUID;
    if read_only {
        attr |= libc::MOUNT_ATTR_RDONLY;
    }
    if !devices {
        attr |= libc::MOUNT_ATTR_NODEV;
    }
    #[repr(C)]
    struct MountAttr {
        set: u64,
        clear: u64,
        propagation: u64,
        userns_fd: u64,
    }
    let a = MountAttr {
        set: attr,
        clear: 0,
        propagation: 0,
        userns_fd: 0,
    };
    let p = cstr(path)?;
    // SAFETY: 结构和内核的 struct mount_attr 一致，大小随参数传入
    let r = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            libc::AT_FDCWD,
            p.as_ptr(),
            libc::AT_RECURSIVE,
            &a as *const MountAttr,
            size_of::<MountAttr>(),
        )
    };
    check(&format!("设为只读 {}", path.display()), r).map(|_| ())
}

fn under(root: &str, p: &Path) -> PathBuf {
    Path::new(root).join(p.strip_prefix("/").unwrap_or(p))
}

/// 绑定一个文件或目录。`from` 是旧根目录里的绝对路径。
fn bind(from: &Path, to: &Path, read_only: bool, devices: bool) -> Result<()> {
    let from = under(OLD, from);
    let what = from.display().to_string();
    let meta = io(&what, fs::metadata(&from))?;
    if meta.is_dir() {
        io(to.display(), fs::create_dir_all(to))?;
    } else {
        if let Some(p) = to.parent() {
            io(p.display(), fs::create_dir_all(p))?;
        }
        if !to.exists() {
            io(to.display(), fs::write(to, ""))?;
        }
    }
    let flags = libc::MS_BIND | libc::MS_REC;
    mount(&from, to, "none", flags, "")?;
    lock_mount(to, read_only, devices)
}

/// 符号链接的目标可能是绝对路径，在 `/old` 下会解析错，所以先换成实际路径。
fn resolve_all(spec: &mut Spec) -> Result<()> {
    spec.binds.retain_mut(|b| match fs::canonicalize(&b.from) {
        Ok(p) => {
            b.from = p;
            true
        }
        Err(_) => !b.optional,
    });
    Ok(())
}

fn build_root(spec: &Spec) -> Result<()> {
    let slave = libc::MS_REC | libc::MS_PRIVATE;
    mount(Path::new("none"), Path::new("/"), "none", slave, "")?;
    tmpfs(Path::new("/tmp"), "mode=0755,size=16m")?;
    for d in ["/tmp/old", "/tmp/new", "/tmp/stage", "/tmp/lower"] {
        io(d, fs::create_dir(d))?;
    }
    pivot("/tmp", "/tmp/old")?;

    let new = Path::new(NEW);
    tmpfs(new, "mode=0755,size=16m")?;
    let at = |p: &str| under(NEW, Path::new(p));
    for (link, to) in [
        ("bin", "usr/bin"),
        ("sbin", "usr/sbin"),
        ("lib", "usr/lib"),
        ("lib64", "usr/lib64"),
    ] {
        let old = Path::new(OLD).join(link);
        match fs::symlink_metadata(&old) {
            Ok(m) if m.is_symlink() => io(link, symlink(to, at(link)))?,
            Ok(_) => bind(&Path::new("/").join(link), &at(link), true, false)?,
            Err(_) => {}
        }
    }
    let half = spec.limits.memory / 2;
    let temp = |mode: &str| format!("mode={mode},size={half}");
    tmpfs(&at("tmp"), &temp("1777"))?;
    tmpfs(&under(NEW, &spec.home), &temp("0700"))?;

    io("etc", fs::create_dir_all(at("etc")))?;
    // SAFETY: 没有参数，不会失败
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let home = spec.home.display();
    for (name, text) in [
        (
            "passwd",
            format!(
                "root:x:0:0:root:/nonexistent:/usr/sbin/nologin\nuser:x:{uid}:{gid}:user:{home}:/bin/sh\n"
            ),
        ),
        ("group", format!("root:x:0:\nuser:x:{gid}:\n")),
        ("hosts", "127.0.0.1 localhost\n::1 localhost\n".into()),
        (
            "nsswitch.conf",
            "passwd: files\ngroup: files\nhosts: files\n".into(),
        ),
    ] {
        io(name, fs::write(at("etc").join(name), text))?;
    }

    io("dev", fs::create_dir_all(at("dev")))?;
    for d in ["null", "zero", "full", "random", "urandom"] {
        let p = Path::new("/dev").join(d);
        bind(&p, &under(NEW, &p), false, true)?;
    }
    tmpfs(&at("dev/shm"), "mode=1777,size=64m")?;
    for (link, to) in [
        ("dev/fd", "/proc/self/fd"),
        ("dev/stdin", "/proc/self/fd/0"),
        ("dev/stdout", "/proc/self/fd/1"),
        ("dev/stderr", "/proc/self/fd/2"),
    ] {
        io(link, symlink(to, at(link)))?;
    }

    io("proc", fs::create_dir_all(at("proc")))?;
    let safe = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    mount(Path::new("proc"), &at("proc"), "proc", safe, "")?;

    for b in &spec.binds {
        let to = under(NEW, &b.to);
        bind(&b.from, &to, true, false)?;
        if let Some(id) = b.id {
            // 挂上之后再看，中间换不掉
            let m = io(to.display(), fs::metadata(&to))?;
            if (m.dev(), m.ino()) != id {
                return Err(format!("{} 在启动之后被换掉了", b.from.display()));
            }
        }
    }

    if let Some(w) = &spec.workdir {
        // 用固定的短路径，路径里的特殊字符就不会混进挂载参数
        let rec = libc::MS_BIND | libc::MS_REC;
        mount(&under(OLD, &w.path), Path::new("/lower"), "none", rec, "")?;
        lock_mount(Path::new("/lower"), true, false)?;
        mount(
            &under(OLD, &w.staging),
            Path::new("/stage"),
            "none",
            rec,
            "",
        )?;
        let to = under(NEW, &w.path);
        io(to.display(), fs::create_dir_all(&to))?;
        mount(
            Path::new("overlay"),
            &to,
            "overlay",
            libc::MS_NOSUID | libc::MS_NODEV,
            "lowerdir=/lower,upperdir=/stage/upper,workdir=/stage/work,userxattr",
        )?;
        for h in &w.hidden {
            let to = under(NEW, h);
            match fs::symlink_metadata(&to) {
                Ok(m) if m.is_dir() => {
                    tmpfs(&to, "mode=0555,size=4k")?;
                    lock_mount(&to, true, false)?;
                }
                Ok(_) => bind(Path::new("/dev/null"), &to, true, true)?,
                Err(_) => {}
            }
        }
    }

    // 根目录本身只读；/tmp、个人文件夹、工作目录是各自的挂载，不受影响
    let flags =
        libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV;
    mount(Path::new("none"), new, "none", flags, "")?;
    io("切换根目录", std::env::set_current_dir(new))?;
    pivot(".", ".")?;
    // SAFETY: 常量字符串
    check("卸载旧的根目录", unsafe {
        libc::umount2(c".".as_ptr(), libc::MNT_DETACH).into()
    })?;
    io("切换根目录", std::env::set_current_dir("/"))
}

fn pivot(new: &str, old: &str) -> Result<()> {
    let (n, o) = (cstr(new)?, cstr(old)?);
    // SAFETY: 参数都是有效的 C 字符串
    check("切换根目录", unsafe {
        libc::syscall(libc::SYS_pivot_root, n.as_ptr(), o.as_ptr())
    })?;
    if new != "." {
        io("切换根目录", std::env::set_current_dir("/"))?;
    }
    Ok(())
}

fn loopback_up() -> Result<()> {
    // SAFETY: ifreq 全零有效；名字以 0 结尾
    unsafe {
        let s = check(
            "网络",
            libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0).into(),
        )?;
        let s = OwnedFd::from_raw_fd(s as RawFd);
        let mut r: libc::ifreq = std::mem::zeroed();
        r.ifr_name[0] = b'l' as libc::c_char;
        r.ifr_name[1] = b'o' as libc::c_char;
        r.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
        check(
            "网络",
            libc::ioctl(s.as_raw_fd(), libc::SIOCSIFFLAGS as _, &r).into(),
        )?;
    }
    Ok(())
}

/// 进入新的 namespace，用户号不变。
fn enter() -> Result<()> {
    // SAFETY: 没有指针参数
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let flags = libc::CLONE_NEWUSER
        | libc::CLONE_NEWNS
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWCGROUP;
    // SAFETY: 没有指针参数
    check(
        "新建 namespace（系统可能禁止普通用户使用）",
        unsafe { libc::unshare(flags).into() },
    )?;
    io("setgroups", fs::write("/proc/self/setgroups", "deny"))?;
    io(
        "uid_map",
        fs::write("/proc/self/uid_map", format!("{uid} {uid} 1")),
    )?;
    io(
        "gid_map",
        fs::write("/proc/self/gid_map", format!("{gid} {gid} 1")),
    )?;
    loopback_up()
}

fn drop_privileges() -> Result<()> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    // SAFETY: 结构和内核的 capset 接口（第 3 版）一致
    unsafe {
        for cap in 0..64 {
            // 超出内核已知范围的返回 EINVAL，忽略
            libc::prctl(libc::PR_CAPBSET_DROP, cap, 0, 0, 0);
        }
        check(
            "ambient",
            libc::prctl(
                libc::PR_CAP_AMBIENT,
                libc::PR_CAP_AMBIENT_CLEAR_ALL,
                0,
                0,
                0,
            )
            .into(),
        )?;
        let h = Header {
            version: 0x2008_0522,
            pid: 0,
        };
        let none = [0u32; 6];
        check(
            "放弃特权",
            libc::syscall(libc::SYS_capset, &h as *const Header, none.as_ptr()),
        )?;
        check(
            "no_new_privs",
            libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into(),
        )?;
    }
    Ok(())
}

fn rlimit(what: libc::__rlimit_resource_t, n: u64) -> Result<()> {
    let l = libc::rlimit {
        rlim_cur: n,
        rlim_max: n,
    };
    // SAFETY: 指向有效的 rlimit
    check("设置上限", unsafe { libc::setrlimit(what, &l).into() }).map(|_| ())
}

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

/// 禁止的系统调用：会扩大内核攻击面，或能再建 namespace、改挂载、碰别的进程的。
const DENIED: &[libc::c_long] = &[
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fspick,
    libc::SYS_mount_setattr,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    libc::SYS_kcmp,
    libc::SYS_userfaultfd,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_kexec_load,
    libc::SYS_kexec_file_load,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_reboot,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_acct,
    libc::SYS_quotactl,
    libc::SYS_syslog,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
];

/// 不存在（ENOSYS）：调用者会改用旧接口。clone3 的参数在内存里，过滤器看不到。
const MISSING: &[libc::c_long] = &[
    libc::SYS_clone3,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // 不映射就看不到它占的内存
    libc::SYS_memfd_create,
    libc::SYS_memfd_secret,
];

/// 能用的 socket 种类。其他的（如 vsock）可能不受网络 namespace 隔离。
const FAMILIES: &[libc::c_int] = &[
    libc::AF_UNIX,
    libc::AF_INET,
    libc::AF_INET6,
    libc::AF_NETLINK,
];

const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
const EQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
const GE: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
const SET: u16 = (libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K) as u16;
const RET: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
/// struct seccomp_data 里第 n 个参数的位置（小端的低 32 位）。
const fn arg(n: u32) -> u32 {
    16 + 8 * n
}

fn op(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

fn errno(e: i32) -> u32 {
    libc::SECCOMP_RET_ERRNO | e as u32
}

/// 过滤器的开头：架构不对就结束进程，然后读入系统调用号。
fn filter_head() -> Vec<libc::sock_filter> {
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
fn install(mut f: Vec<libc::sock_filter>) -> Result<()> {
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

fn seccomp() -> Result<()> {
    let mut f = filter_head();
    for (list, e) in [(DENIED, libc::EPERM), (MISSING, libc::ENOSYS)] {
        for n in list {
            f.push(op(EQ, *n as u32, 0, 1));
            f.push(op(RET, errno(e), 0, 0));
        }
    }
    let namespaces = libc::CLONE_NEWUSER
        | libc::CLONE_NEWNS
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWCGROUP;
    f.extend([
        op(EQ, libc::SYS_clone as u32, 0, 4),
        op(LOAD, arg(0), 0, 0),
        op(SET, namespaces as u32, 0, 1),
        op(RET, errno(libc::EPERM), 0, 0),
        op(RET, libc::SECCOMP_RET_ALLOW, 0, 0),
    ]);
    let n = FAMILIES.len() as u8;
    f.push(op(EQ, libc::SYS_socket as u32, 0, n + 3));
    f.push(op(LOAD, arg(0), 0, 0));
    for (i, a) in FAMILIES.iter().enumerate() {
        f.push(op(EQ, *a as u32, n - i as u8, 0));
    }
    f.push(op(RET, errno(libc::EAFNOSUPPORT), 0, 0));
    f.push(op(RET, libc::SECCOMP_RET_ALLOW, 0, 0));
    f.push(op(RET, libc::SECCOMP_RET_ALLOW, 0, 0));
    install(f)
}

fn fork() -> Result<libc::pid_t> {
    // SAFETY: 本进程只有一个线程
    check("fork", unsafe { libc::fork().into() }).map(|p| p as libc::pid_t)
}

fn exit(code: i32) -> ! {
    // SAFETY: 立即退出，不运行父进程留下的清理代码
    unsafe { libc::_exit(code) }
}

fn say(status: &UnixStream, line: &str) {
    let line = line.replace('\n', " ");
    let _ = (&mut &*status).write_all(format!("{line}\n").as_bytes());
}

/// C：设好最后的限制，执行程序。
fn exec(spec: &Spec, input: &OwnedFd) -> Result<()> {
    // SAFETY: 只对自己的 fd 和进程操作；argv 和 envp 以空指针结尾，在 exec 之前有效
    unsafe {
        check("setsid", libc::setsid().into())?;
        check("stdin", libc::dup2(input.as_raw_fd(), 0).into())?;
        for s in 1..=64 {
            libc::signal(s, libc::SIG_DFL);
        }
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
        libc::umask(0o022);
    }
    io(spec.cwd.display(), std::env::set_current_dir(&spec.cwd))?;
    rlimit(libc::RLIMIT_CORE, 0)?;
    rlimit(libc::RLIMIT_FSIZE, spec.limits.file_size)?;
    rlimit(libc::RLIMIT_NOFILE, 4096)?;
    // 在自己的 user namespace 里计数，不受外面的进程影响
    rlimit(libc::RLIMIT_NPROC, spec.limits.processes)?;
    seccomp()?;
    let c = |s: &str| CString::new(s).map_err(|_| "参数里有空字符".to_string());
    let argv: Vec<CString> = spec.argv.iter().map(|a| c(a)).collect::<Result<_>>()?;
    let env: Vec<CString> = spec
        .env
        .iter()
        .map(|(k, v)| c(&format!("{k}={v}")))
        .collect::<Result<_>>()?;
    let list = |v: &[CString]| -> Vec<*const libc::c_char> {
        v.iter()
            .map(|s| s.as_ptr())
            .chain([std::ptr::null()])
            .collect()
    };
    let (a, e) = (list(&argv), list(&env));
    // SAFETY: 见上
    unsafe {
        // 0、1、2 以外的全部在 exec 时关闭
        check(
            "关闭文件",
            libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ),
        )?;
        libc::execve(a[0], a.as_ptr(), e.as_ptr());
    }
    Err(format!(
        "执行 {}：{}",
        spec.argv[0],
        io::Error::last_os_error()
    ))
}

/// 程序的标准输入，放在一个匿名文件里。
fn input(text: &str) -> Result<OwnedFd> {
    // SAFETY: 名字是常量；返回的 fd 归我们
    let fd = unsafe {
        let fd = check(
            "stdin",
            libc::memfd_create(c"stdin".as_ptr(), libc::MFD_CLOEXEC).into(),
        )?;
        OwnedFd::from_raw_fd(fd as RawFd)
    };
    let mut f = fs::File::from(io("stdin", fd.try_clone())?);
    io("stdin", f.write_all(text.as_bytes()))?;
    // 重新打开成只读的，位置也回到开头
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    io("stdin", fs::File::open(path)).map(OwnedFd::from)
}

/// 沙箱里全部进程的内存（字节），不算自己。`exact`：共享的部分按比例分摊，较慢。
fn memory(exact: bool) -> u64 {
    let mut total = 0;
    for e in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|p| *p != 1)
        else {
            continue;
        };
        let read = |file: &str| fs::read_to_string(format!("/proc/{pid}/{file}")).ok();
        let shared = exact.then(|| read("smaps_rollup")).flatten();
        let keys: &[&str] = if shared.is_some() {
            &["Pss_Anon:", "Pss_Shmem:", "SwapPss:"]
        } else {
            &["RssAnon:", "RssShmem:", "VmSwap:"]
        };
        // 程序能让 smaps_rollup 读不了（PR_SET_DUMPABLE），这时按不分摊的算
        let Some(text) = shared.or_else(|| read("status")) else {
            continue;
        };
        for line in text.lines() {
            if let Some(v) = keys.iter().find_map(|k| line.strip_prefix(k)) {
                let kb: u64 = v
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                total += kb * 1024;
            }
        }
    }
    total
}

/// SysV 共享内存（字节）：没有进程挂接时，上面看不到它。
fn detached_shm() -> u64 {
    let text = fs::read_to_string("/proc/sysvipc/shm").unwrap_or_default();
    let mut lines = text.lines();
    let names: Vec<&str> = lines.next().unwrap_or("").split_whitespace().collect();
    let at = |n: &str| names.iter().position(|x| *x == n);
    let (Some(attached), Some(rss), Some(swap)) = (at("nattch"), at("rss"), at("swap")) else {
        return 0;
    };
    lines
        .map(|l| {
            let v: Vec<u64> = l
                .split_whitespace()
                .map(|n| n.parse().unwrap_or(0))
                .collect();
            let get = |i: usize| v.get(i).copied().unwrap_or(0);
            if get(attached) == 0 {
                get(rss) + get(swap)
            } else {
                0
            }
        })
        .sum()
}

/// 整机可用内存少于这个数就中止：上面的算法总有算不到的（如内核里的缓冲区）。
const HOST_RESERVE: u64 = 256 << 20;

fn host_low() -> bool {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let get = |k: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(k))?;
        line.split_whitespace().next()?.parse::<u64>().ok()
    };
    match (get("MemAvailable:"), get("MemTotal:")) {
        (Some(free), Some(all)) => free * 1024 < HOST_RESERVE.min(all * 1024 / 20),
        _ => false,
    }
}

fn temp_files(home: &Path) -> u64 {
    [Path::new("/tmp"), Path::new("/dev/shm"), home]
        .iter()
        .filter_map(|p| rustix::fs::statvfs(*p).ok())
        .map(|s| (s.f_blocks - s.f_bfree) * s.f_frsize)
        .sum()
}

/// 等 `fd` 可读或断开，最多 `ms` 毫秒。
fn readable(fd: &UnixStream, ms: i32) -> bool {
    let mut p = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: 指向一个有效的 pollfd
    unsafe { libc::poll(&mut p, 1, ms) > 0 }
}

/// 把 127.0.0.1 上的连接逐个转到 unix socket。专用进程，和程序一样没有特权。
fn forward(listener: TcpListener, socket: &Path) -> ! {
    for c in listener.incoming().flatten() {
        let Ok(up) = UnixStream::connect(socket) else {
            continue;
        };
        let pair = (c.try_clone(), up.try_clone());
        let (Ok(mut c2), Ok(mut up2)) = pair else {
            continue;
        };
        let (mut c, mut up) = (c, up);
        std::thread::spawn(move || {
            let _ = io::copy(&mut c, &mut up);
            let _ = up.shutdown(std::net::Shutdown::Write);
        });
        std::thread::spawn(move || {
            let _ = io::copy(&mut up2, &mut c2);
            let _ = c2.shutdown(std::net::Shutdown::Write);
        });
    }
    exit(0)
}

/// P：沙箱里的 1 号进程。
fn init(spec: &Spec, status: &UnixStream) -> Result<()> {
    build_root(spec)?;
    let input = input(&spec.stdin)?;
    let listener = spec
        .forward
        .as_ref()
        .map(|f| {
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, f.port));
            io("转发端口", l).map(|l| (l, f))
        })
        .transpose()?;
    drop_privileges()?;
    // 让程序不能读写或跟踪这个进程
    // SAFETY: 没有指针参数
    check("dumpable", unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0).into()
    })?;
    let mut helper = 0;
    if let Some((l, f)) = listener {
        helper = fork()?;
        if helper == 0 {
            if seccomp().is_err() {
                exit(1);
            }
            forward(l, &f.socket);
        }
    }
    // 执行失败的原因经这个管道传回；成功时随 exec 关闭
    let (mut failed, mut tell) = io("管道", io::pipe())?;
    let child = fork()?;
    if child == 0 {
        drop(failed);
        if let Err(e) = exec(spec, &input) {
            let _ = tell.write_all(e.as_bytes());
        }
        exit(127);
    }
    drop(tell);
    let mut why = String::new();
    let _ = failed.read_to_string(&mut why);
    if !why.is_empty() {
        return Err(why);
    }
    say(status, "ready");
    let mut last = Instant::now();
    loop {
        // 对方关闭连接（超时、取消、退出）：结束，内核会清掉其余进程
        if readable(status, 20) {
            return Ok(());
        }
        loop {
            let mut s = 0;
            // SAFETY: 指向有效的整数
            let pid = unsafe { libc::waitpid(-1, &mut s, libc::WNOHANG) };
            if pid <= 0 {
                break;
            }
            if pid == child {
                if libc::WIFSIGNALED(s) {
                    say(status, &format!("signal {}", libc::WTERMSIG(s)));
                } else {
                    say(status, &format!("exit {}", libc::WEXITSTATUS(s)));
                }
                return Ok(());
            }
            if pid == helper {
                say(status, "stopped 网络转发意外退出");
                return Ok(());
            }
        }
        if last.elapsed() > Duration::from_millis(100) {
            last = Instant::now();
            let limit = spec.limits.memory;
            let files = temp_files(&spec.home) + detached_shm();
            if files + memory(false) > limit && files + memory(true) > limit {
                say(status, &format!("stopped 内存超过 {} MB", limit >> 20));
                return Ok(());
            }
            if host_low() {
                say(status, "stopped 整机内存快用完了");
                return Ok(());
            }
        }
    }
}

fn helper(spec: &mut Spec, status: &UnixStream) -> Result<()> {
    resolve_all(spec)?;
    enter()?;
    let (mut go, tell) = io("管道", io::pipe())?;
    let p = fork()?;
    if p == 0 {
        // SAFETY: 没有指针参数
        unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
        drop(tell);
        // 等父进程知道了我们的进程号再开始；它中途没了就不开始
        if go.read(&mut [0]).ok() != Some(1) {
            exit(1);
        }
        if let Err(e) = init(spec, status) {
            say(status, &format!("error {e}"));
        }
        exit(0);
    }
    say(status, &format!("pid {p}"));
    let _ = (&tell).write_all(&[1]);
    let mut s = 0;
    // SAFETY: 指向有效的整数
    while unsafe { libc::waitpid(p, &mut s, 0) } < 0
        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
    {}
    Ok(())
}

pub fn main() -> ! {
    // 标准输入是和父进程通信的 socket；换到别的号码，不留给程序
    // SAFETY: fd 0 是父进程给的；复制出的 fd 归我们
    let status = unsafe {
        let fd = libc::fcntl(0, libc::F_DUPFD_CLOEXEC, 10);
        if fd < 0 {
            exit(1);
        }
        libc::close(0);
        // 0 号不能空着，否则会被别的文件占用
        libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
        UnixStream::from_raw_fd(fd)
    };
    let mut line = String::new();
    let spec = BufReader::new(&status)
        .read_line(&mut line)
        .ok()
        .and_then(|_| serde_json::from_str::<Spec>(&line).ok());
    match spec {
        Some(mut spec) => {
            if let Err(e) = helper(&mut spec, &status) {
                say(&status, &format!("error {e}"));
            }
        }
        None => say(&status, "error 收到的参数看不懂"),
    }
    exit(0)
}
