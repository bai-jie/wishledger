//! 中转在核心这一侧：听着的 socket 怎么交过去、名单怎么换、崩了以后怎样；再看它关起来以后还能做什么。

use std::{
    fs,
    net::{Ipv4Addr, TcpStream},
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};

use crate::link::{
    certificate::CertificateSeed,
    network::NetworkKey,
    relay::{Pass, RelayProcess, Setup, listen},
};

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 装成中转的脚本：记下核心说的每一句。说了 `die` 就崩掉。
fn relay(dir: &Path, allow: Vec<NetworkKey>) -> (RelayProcess, u16) {
    let program = dir.join("relay");
    let key = "07".repeat(32);
    let text = format!(
        r#"#!/bin/sh
here=${{0%/*}}
read -r start
echo "$start" >> "$here/log"
echo '"confined"' >&0
while read -r line; do
  echo "$line" >> "$here/log"
  case $line in
    *listen*) echo '"ready"' >&0; echo '{{"now":{{"connected":["{key}"],"bytes":100}}}}' >&0 ;;
    *die*) exit 5 ;;
  esac
done
"#
    );
    fs::write(&program, text).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let sockets = listen(0).unwrap();
    let port = sockets[0].local_addr().unwrap().port();
    let seed = CertificateSeed([7; 32]);
    let mut setup = Setup::new(program.into(), seed, sockets);
    setup.keep.waits = [20, 20].map(Duration::from_millis).into();
    setup.allow = allow;
    (RelayProcess::start(setup).unwrap(), port)
}

#[test]
fn the_port_and_the_list_survive_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let log = || fs::read_to_string(dir.path().join("log")).unwrap_or_default();
    let (one, two) = (NetworkKey([1; 32]), NetworkKey([2; 32]));
    let (r, port) = relay(dir.path(), vec![one]);
    r.ready().unwrap();
    until("说了连着几台", || r.traffic().bytes == 100);
    assert_eq!(r.traffic().connected, [NetworkKey([7; 32])]);
    let first = log();
    // 关好了以后才把 socket 给它
    assert!(first.lines().nth(1).unwrap().contains("listen"), "{first}");
    assert!(first.contains(&one.to_string()));

    r.allow(vec![two]);
    until("换了名单", || log().contains(r#"{"allow":["0202"#));
    let word = Pass::word("die");
    assert!(!word.contains("die"), "中转看不到配对的口令本身");
    let pid = r.pid();
    r.pass(Some(Pass {
        word: "die".into(),
        seconds: 60,
    }));
    until("重新启动", || r.pid().is_some_and(|p| Some(p) != pid));
    // 用的是新名单，端口一直没有放开过；转了多少接着算
    until("又准备好了", || r.traffic().bytes == 200);
    let again = log();
    let start = again
        .lines()
        .filter(|l| l.contains("start"))
        .nth(1)
        .unwrap();
    assert!(start.contains(&two.to_string()) && !start.contains(&one.to_string()));
    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    assert!(listen(port).is_err(), "别的程序占不了");
    drop(r);
    until("端口放开了", || listen(port).is_ok());
}

/// 关起来以后只能从给它的那个 socket 接人，不能开新的，也就连不到别处去。
#[test]
#[cfg(target_os = "linux")]
fn the_relay_cannot_reach_out() {
    use crate::link::confine::{For, confine};
    use std::{
        io::Write,
        net::TcpListener,
        os::fd::OwnedFd,
        process::{Command, Stdio},
    };

    const MARK: &str = "WISHLEDGER_TEST_CONFINE_RELAY";
    const NAME: &str = "link::tests::relay::the_relay_cannot_reach_out";
    let run = |what: &str, socket: Stdio| {
        let o = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--test-threads=1"])
            .env(MARK, what)
            .stdin(socket)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(77), "{what}：{said}");
    };
    let mut wrong: Vec<String> = vec![];
    let refused =
        |r: i64, e: i32| r == -1 && std::io::Error::last_os_error().raw_os_error() == Some(e);
    let address = |port: u16| libc::sockaddr_in {
        sin_family: libc::AF_INET as _,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from(Ipv4Addr::LOCALHOST).to_be(),
        },
        sin_zero: [0; 8],
    };
    let size = size_of::<libc::sockaddr_in>() as u32;
    match std::env::var(MARK).as_deref() {
        Err(_) => {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let _waiting = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            run("relay", Stdio::from(OwnedFd::from(l)));
            run("network", Stdio::null());
            return;
        }
        Ok("relay") => {
            confine(For::Relay).unwrap();
            // SAFETY: 都是普通的系统调用，指针指向常量或这里的变量
            unsafe {
                if libc::accept4(0, std::ptr::null_mut(), std::ptr::null_mut(), 0) < 0 {
                    wrong.push("接不了人".into());
                }
                let (stream, packet) = (libc::SOCK_STREAM, libc::SOCK_DGRAM);
                for (family, kind) in [
                    (libc::AF_INET, stream),
                    (libc::AF_INET, packet),
                    (libc::AF_INET6, stream),
                    (libc::AF_UNIX, stream),
                    (libc::AF_NETLINK, packet),
                ] {
                    if !refused(libc::socket(family, kind, 0).into(), libc::EPERM) {
                        wrong.push(format!("开了 socket {family} {kind}"));
                    }
                }
                let to = address(9);
                if !refused(
                    libc::connect(0, (&raw const to).cast(), size).into(),
                    libc::EPERM,
                ) {
                    wrong.push("能连出去".into());
                }
                let file = c"/proc/self/status".as_ptr();
                if !refused(libc::open(file, libc::O_RDONLY).into(), libc::EPERM) {
                    wrong.push("能打开文件".into());
                }
                if !refused(libc::fork().into(), libc::EPERM) {
                    wrong.push("能开进程".into());
                }
            }
        }
        // 网络进程只能往中转的端口开 TCP；老的内核没有这个本事，就不查
        Ok(_) => {
            // SAFETY: 只问版本，没有指针
            let new = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0, 0, 1) } >= 4;
            confine(For::Network(&[1])).unwrap();
            for (port, want) in [(1, libc::ECONNREFUSED), (2, libc::EACCES)] {
                let to = address(port);
                // SAFETY: 指针指向这里的变量
                let r = unsafe {
                    let s = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
                    libc::connect(s, (&raw const to).cast(), size)
                };
                if (new || port == 1) && !refused(r.into(), want) {
                    let e = std::io::Error::last_os_error();
                    wrong.push(format!("连端口 {port}：{r}，{e}"));
                }
            }
        }
    }
    let _ = std::io::stderr().write_all(wrong.join("\n").as_bytes());
    // SAFETY: 立即退出
    unsafe { libc::_exit(if wrong.is_empty() { 77 } else { 1 }) }
}
