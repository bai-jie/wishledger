//! 用脚本装成网络进程，看它崩了、说胡话时怎么办；再看关起来以后还能做什么。

use std::{
    ffi::{c_int, c_long},
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::link::{
    confine::{For, confine},
    control::NetworkSeed,
    network::{CertificateSum, Helping, Network, Relay},
    process::{Process, Setup},
};

/// 装成网络进程的脚本：每次启动记下核心说的第一句，再照 `script` 做。没有 PATH，只能用 shell 自带的命令。
fn setup(dir: &Path, script: &str) -> Setup {
    let program = dir.join("network");
    let key = "07".repeat(32);
    let text = format!(
        r#"#!/bin/sh
here=${{0%/*}}
ready() {{ echo '{{"address":{{"address":{{"key":"{key}","ips":["10.0.0.9:4444"],"relay":null}},"port":4444}}}}' >&0; }}
read -r start
echo "$start" >> "$here/log"
{script}
"#
    );
    fs::write(&program, text).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let mut s = Setup::new(program.into(), NetworkSeed::random().unwrap());
    s.keep.waits = [20, 100, 300].map(Duration::from_millis).into();
    s
}

/// 每次启动时核心说的第一句。
fn starts(dir: &Path) -> Vec<String> {
    let log = fs::read_to_string(dir.join("log")).unwrap_or_default();
    log.lines().map(Into::into).collect()
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn restarts_less_and_less_often_and_then_stops() {
    let dir = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let p = Process::start(setup(dir.path(), "exit 3"));
    // 等到不再试了为止，说得出原因
    let e = p.address().unwrap_err();
    assert!(e.contains("网络进程停了") && e.contains('3'), "{e}");
    assert!(t.elapsed() >= Duration::from_millis(420));
    assert_eq!(starts(dir.path()).len(), 4);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(starts(dir.path()).len(), 4);
    // 换了网络，从头再试
    p.moved();
    until("又试一轮", || starts(dir.path()).len() == 8);
}

#[test]
fn comes_back_on_the_same_port() {
    let dir = tempfile::tempdir().unwrap();
    // 第一次准备好以后，有人要它连就崩掉；第二次好好的
    let script = r#"ready
read -r _
[ -e "$here/again" ] || { : > "$here/again"; kill -9 $$; }"#;
    let p = Process::start(setup(dir.path(), script));
    let at = p.address().unwrap();
    assert_eq!(at.ips, ["10.0.0.9:4444".parse().unwrap()]);
    let first = p.pid().unwrap();
    // 正在连的马上就知道，不用等到时限
    let t = Instant::now();
    let e = p.connect(&at, Duration::from_secs(60)).unwrap_err();
    assert!(e.contains("停了"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(20));
    until("重新启动", || p.pid().is_some_and(|x| x != first));
    assert_eq!(p.address().unwrap(), at);
    let said = starts(dir.path());
    assert!(said[0].contains(r#""port":0"#), "{said:?}");
    assert!(said[1].contains(r#""port":4444"#), "{said:?}");
}

/// 还没有连上中转的那一刻也写着它：不然这时显示的配对码只能在局域网里用。临时借用的不写。
#[test]
fn the_address_names_the_relay_before_it_is_connected() {
    let relay = |n: u8| Relay {
        at: ([44, 0, 113, n], 7443).into(),
        certificate: CertificateSum([n; 32]),
    };
    let borrowed = Helping {
        pass: Some("口令".into()),
        ..relay(1).into()
    };
    for (relays, want) in [
        (vec![], None),
        (vec![borrowed.clone()], None),
        (vec![borrowed, relay(2).into()], Some(relay(2))),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = setup(dir.path(), "ready; read -r _");
        s.relays = relays;
        assert_eq!(Process::start(s).address().unwrap().relay, want);
    }
}

/// 它说的都不可信：看不懂、说个没完、一直不说，都是杀掉重来。
#[test]
fn what_it_says_is_not_trusted() {
    for (script, want) in [
        ("echo hello >&0; read -r _", "看不懂"),
        ("while :; do printf '%4096d' 0 >&0; done", "看不懂"),
        ("ready; echo '{' >&0; read -r _", "看不懂"),
        (
            r#"echo '{"open":{"id":7}}' >&0; read -r _"#,
            "一直没有准备好",
        ),
        (r#"echo '{"broken":"没有网卡"}' >&0; read -r _"#, "没有网卡"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = setup(dir.path(), script);
        (s.keep.waits, s.keep.ready) = (vec![], Duration::from_secs(2));
        let p = Process::start(s);
        until(script, || p.address().is_err_and(|e| e.contains(want)));
        assert_eq!(starts(dir.path()).len(), 1);
    }
    let mut s = Setup::new("/nonexistent".into(), NetworkSeed::random().unwrap());
    s.keep.waits.clear();
    let e = Process::start(s).address().unwrap_err();
    assert!(e.contains("启动不了"), "{e}");
}

/// 它说有数不清的人连来，也只接下有限的几条。
#[test]
fn a_flood_of_strangers_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let from = "07".repeat(32);
    let script = format!(
        r#"ready
i=0
while [ $i -lt 200 ]; do i=$((i + 1)); echo '{{"incoming":{{"incoming":'$i',"from":"{from}"}}}}' >&0; done
: > "$here/said"
while read -r _; do :; done"#
    );
    let p = std::sync::Arc::new(Process::start(setup(dir.path(), &script)));
    let taken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (network, count) = (p.clone(), taken.clone());
    std::thread::spawn(move || {
        while network.accept().is_ok() {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let taken = || taken.load(std::sync::atomic::Ordering::SeqCst);
    until("说完", || dir.path().join("said").exists());
    // 上层取走以前，一条要算两次：取得慢时不到 32 条就开始拒绝，但不会少于一半
    until("接下几条", || taken() >= 16);
    // 之后也不会再接
    std::thread::sleep(Duration::from_millis(300));
    assert!(taken() <= 32, "{}", taken());
    assert_eq!(starts(dir.path()).len(), 1);
}

/// 不用了就停掉它，它不肯停也一样。
#[test]
fn dropping_it_ends_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let p = Process::start(setup(dir.path(), "ready; while :; do read -r _; done"));
    p.address().unwrap();
    let there = format!("/proc/{}", p.pid().unwrap());
    assert!(Path::new(&there).exists());
    drop(p);
    until("网络进程停了", || !Path::new(&there).exists());
    assert_eq!(starts(dir.path()).len(), 1);
}

/// 关起来以后只能联网、用已经给它的 fd；要中转时多一样 TCP。
#[test]
fn confined_to_the_network() {
    const MARK: &str = "WISHLEDGER_TEST_CONFINE";
    let Ok(given) = std::env::var(MARK) else {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("socket");
        let _listening = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        for relayed in ["no", "yes"] {
            let o = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "link::tests::process::confined_to_the_network",
                    "--test-threads=1",
                ])
                .env(MARK, format!("{relayed} {}", socket.display()))
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&o.stderr);
            assert_eq!(o.status.code(), Some(77), "{relayed}：{said}");
        }
        return;
    };
    let (relayed, listening) = given.split_once(' ').unwrap();
    let relayed = relayed == "yes";
    let open = fs::File::open("/proc/self/status").unwrap();
    let ports: &[u16] = if relayed { &[7443] } else { &[] };
    confine(For::Network(ports)).unwrap();

    let mut wrong = vec![];
    // SAFETY: 没有指针参数。要在开别的之前看，号码会重复用
    if unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&open), libc::F_GETFD) } != -1 {
        wrong.push("原来开着的文件还在".into());
    }
    // SAFETY: 都是普通的系统调用，指针指向常量或这里的变量；最后立即退出
    unsafe {
        let mut denied = |what: &str, r: c_long| {
            let e = std::io::Error::last_os_error();
            if r != -1 || e.raw_os_error() != Some(libc::EPERM) {
                wrong.push(format!("{what} 没有被拒绝：{r}，{e}"));
            }
        };
        let mut two = [0; 2];
        let (file, null) = (c"/proc/self/status".as_ptr(), std::ptr::null::<u8>());
        let argv = [c"/bin/sh".as_ptr(), std::ptr::null()];
        denied("open", libc::open(file, libc::O_RDONLY).into());
        denied(
            "openat2",
            libc::syscall(libc::SYS_openat2, libc::AT_FDCWD, file, null, 0),
        );
        denied("stat", libc::access(file, 0).into());
        denied("unlink", libc::unlink(c"/nonexistent".as_ptr()).into());
        denied("exec", libc::execv(argv[0], argv.as_ptr()).into());
        denied("fork", libc::fork().into());
        denied("kill", libc::kill(libc::getppid(), 0).into());
        for (what, call) in [
            ("ptrace", libc::SYS_ptrace),
            ("process_vm_readv", libc::SYS_process_vm_readv),
            ("pidfd_open", libc::SYS_pidfd_open),
            ("io_uring", libc::SYS_io_uring_setup),
            ("memfd", libc::SYS_memfd_create),
            ("bpf", libc::SYS_bpf),
            ("unshare", libc::SYS_unshare),
            ("setns", libc::SYS_setns),
            ("mount", libc::SYS_mount),
            ("keyctl", libc::SYS_keyctl),
        ] {
            denied(what, libc::syscall(call, 0, 0, 0, 0, 0, 0));
        }
        // 别的程序的 Unix socket：连不上，也没有办法从自己的一对再连过去
        let sockets: [(&str, c_int, c_int, c_int); 6] = [
            ("unix", libc::AF_UNIX, libc::SOCK_STREAM, 0),
            ("unix 数据报", libc::AF_UNIX, libc::SOCK_DGRAM, 0),
            ("原始的 IP", libc::AF_INET, libc::SOCK_RAW, 1),
            ("L2TP", libc::AF_INET, libc::SOCK_DGRAM, 115),
            ("网卡上的", libc::AF_PACKET, libc::SOCK_RAW, 0),
            ("内核事件", libc::AF_NETLINK, libc::SOCK_RAW, 15),
        ];
        for (what, family, kind, protocol) in sockets {
            denied(what, libc::socket(family, kind, protocol).into());
        }
        let pair =
            |kind, two: &mut [c_int; 2]| libc::socketpair(libc::AF_UNIX, kind, 0, two.as_mut_ptr());
        denied("一对数据报", pair(libc::SOCK_DGRAM, &mut two).into());
        denied("setown", libc::fcntl(0, libc::F_SETOWN, 1).into());
        denied("ioctl", libc::ioctl(0, libc::TCGETS, &mut two).into());
        denied("dumpable", libc::prctl(libc::PR_SET_DUMPABLE, 1).into());
        let exec = libc::PROT_READ | libc::PROT_EXEC;
        let anonymous = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let map = |size, how| libc::mmap(std::ptr::null_mut(), size, how, anonymous, -1, 0);
        denied("可执行的内存", map(4096, exec) as isize as c_long);
        let tcp = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        match relayed {
            false => denied("tcp", tcp.into()),
            true if tcp < 0 => wrong.push("要中转，却开不了 TCP".into()),
            // 能连出去，不能等别人连进来
            true => denied("listen", libc::listen(tcp, 1).into()),
        }

        let most = map(2 << 30, libc::PROT_READ | libc::PROT_WRITE);
        if most != libc::MAP_FAILED {
            wrong.push("内存没有上限".into());
        }
        // 该能用的
        if pair(libc::SOCK_STREAM | libc::SOCK_CLOEXEC, &mut two) != 0 {
            wrong.push("不能开一对 socket".into());
        }
        // 从自己的一对连到别的程序的：已经连着，改不了
        let mut there: libc::sockaddr_un = std::mem::zeroed();
        there.sun_family = libc::AF_UNIX as _;
        for (to, from) in there.sun_path.iter_mut().zip(listening.as_bytes()) {
            *to = *from as _;
        }
        let size = size_of_val(&there) as u32;
        if libc::connect(two[0], (&raw const there).cast(), size) == 0 {
            wrong.push("连到了别的程序".into());
        }
        if libc::socket(libc::AF_NETLINK, libc::SOCK_RAW, libc::NETLINK_ROUTE) < 0 {
            wrong.push("问不了网卡".into());
        }
        if libc::socket(libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_UDP) < 0 {
            wrong.push("写明 UDP 的不行".into());
        }
    }
    for local in ["127.0.0.1:0", "[::1]:0"] {
        let echo = || {
            let s = std::net::UdpSocket::bind(local)?;
            s.send_to(b"x", s.local_addr()?)?;
            s.recv(&mut [0])
        };
        // 有的机器上没有 IPv6
        let missing = |e: &std::io::Error| e.raw_os_error() != Some(libc::EPERM);
        match echo() {
            Ok(1) => {}
            Err(e) if local.starts_with('[') && missing(&e) => {}
            r => wrong.push(format!("UDP {local}：{r:?}")),
        }
    }
    if std::thread::Builder::new()
        .spawn(|| 7)
        .map(|t| t.join().ok())
        .ok()
        != Some(Some(7))
    {
        wrong.push("开不了线程".into());
    }
    // 直接写，不经过测试框架收着的输出
    let _ = std::io::stderr().write_all(wrong.join("\n").as_bytes());
    // SAFETY: 立即退出
    unsafe { libc::_exit(if wrong.is_empty() { 77 } else { 1 }) }
}
