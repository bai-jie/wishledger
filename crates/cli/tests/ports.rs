//! 端口转发：两个真的常驻进程，经过真的网络进程（iroh）和命令行。许不许连、收回这些更细的在
//! `crates/core/src/ports/tests.rs` 里用假的网络试；模拟断网的在 `tests/link/ports.sh`。

use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command as Program, Stdio},
    time::{Duration, Instant},
};

use wishledger_core::{
    Command, Response, devices::DeviceRights, linking::PairingNow, secrets::SecretValue, server,
};

const SOON: Duration = Duration::from_secs(60);

struct Daemon {
    child: Child,
    data: PathBuf,
    home: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + SOON;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < limit, "一直没有{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn program(data: &Path, home: &Path) -> Program {
    let mut p = Program::new(env!("CARGO_BIN_EXE_wishledger"));
    p.args(["--data-dir".as_ref(), data.as_os_str()])
        .args(["--home".as_ref(), home.as_os_str()])
        .stdin(Stdio::null());
    p
}

impl Daemon {
    fn start(home: PathBuf, name: &str) -> Self {
        fs::create_dir_all(&home).unwrap();
        let data = home.join("data");
        let mut serve = program(&data, &home);
        let child = serve.arg("serve").stdout(Stdio::null()).spawn().unwrap();
        let d = Self { child, data, home };
        until("开好", || {
            server::connect(&server::socket_path(&d.data)).ok()
        });
        d.send(Command::NameThisDevice { name: name.into() });
        d
    }
    fn send(&self, c: Command) -> Response {
        server::send(&self.data, &self.home, &c).unwrap().unwrap()
    }
    fn pairing(&self, c: Command) -> PairingNow {
        match self.send(c) {
            Response::Pairing(p) => *p,
            r => panic!("{r:?}"),
        }
    }
    fn cli(&self, args: &[&str]) -> (bool, String) {
        let out = program(&self.data, &self.home).args(args).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    }
    fn does(&self, args: &[&str]) -> String {
        let (ok, said) = self.cli(args);
        assert!(ok, "{args:?}：{said}");
        said
    }
}

/// `b` 认得 `a`，能操作它。
fn pair(a: &Daemon, b: &Daemon) {
    let PairingNow::Showing { code, .. } = a.pairing(Command::StartPairing {}) else {
        panic!()
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            b.send(Command::JoinDevice {
                code: SecretValue(code),
                mine: true,
            })
        });
        let guest = until("人来", || match a.pairing(Command::Pairing {}) {
            PairingNow::Asking { guest, .. } => Some(guest),
            _ => None,
        });
        a.send(Command::AcceptPairing {
            device: guest.key,
            name: guest.name,
            mine: true,
            rights: DeviceRights::Operate,
        });
    });
}

fn echo() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            std::thread::spawn(move || {
                let mut s = s.unwrap();
                let _ = std::io::copy(&mut s.try_clone().unwrap(), &mut s);
            });
        }
    });
    port
}

/// 命令行说的要填的地址。
fn address(said: &str) -> String {
    let at = said.split("填 ").nth(1).expect(said);
    at.split('；').next().unwrap().into()
}

fn one_round(at: &str) -> bool {
    let mut got = [0; 5];
    let Ok(mut s) = TcpStream::connect(at) else {
        return false;
    };
    // Mac 上，那边已经关了的设不了；那样读也不会等
    let _ = s.set_read_timeout(Some(SOON));
    s.write_all(b"hello").is_ok() && s.read_exact(&mut got).is_ok() && &got == b"hello"
}

#[test]
fn a_port_goes_through_two_real_daemons() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let desk = Daemon::start(root.join("desk"), "书房电脑");
    let laptop = Daemon::start(root.join("laptop"), "笔记本");
    pair(&desk, &laptop);
    let said = laptop.does(&["ports"]);
    assert!(said.contains("“书房电脑”给你用的\n没有"), "{said}");

    let port = echo().to_string();
    let add = ["ports", "add", "回声", &port, "--for", "笔记本"];
    let said = desk.does(&add);
    assert!(
        said.contains(&format!("这台电脑 的端口 {port}，给 笔记本 用")),
        "{said}"
    );
    let at = address(&laptop.does(&["ports", "open", "书房电脑", "回声"]));
    assert!(one_round(&at));

    // 几十条同时，一共几十 MB，各自只说完一边
    std::thread::scope(|scope| {
        for n in 0..40_u8 {
            let at = &at;
            scope.spawn(move || {
                let mut s = TcpStream::connect(at).unwrap();
                s.set_read_timeout(Some(SOON)).unwrap();
                let sent: Vec<u8> = (0..1_000_000_u32).map(|i| (i as u8) ^ n).collect();
                let (mut w, data) = (s.try_clone().unwrap(), sent.clone());
                let writing = std::thread::spawn(move || {
                    w.write_all(&data).unwrap();
                    w.shutdown(Shutdown::Write).unwrap();
                });
                let mut got = vec![];
                s.read_to_end(&mut got).unwrap();
                writing.join().unwrap();
                assert!(got == sent, "第 {n} 条：{} 字节", got.len());
            });
        }
    });

    // 收回：正开着的马上断，再连也连不上，说得出原因
    let mut s = TcpStream::connect(&at).unwrap();
    s.set_read_timeout(Some(SOON)).unwrap();
    s.write_all(b"x").unwrap();
    s.read_exact(&mut [0]).unwrap();
    desk.does(&["ports", "revoke", "回声", "笔记本"]);
    let since = Instant::now();
    assert!(!matches!(s.read(&mut [0]), Ok(1..)));
    assert!(
        since.elapsed() < Duration::from_secs(2),
        "{:?}",
        since.elapsed()
    );
    assert!(!one_round(&at));
    let Response::Ports(now) = laptop.send(Command::Ports {}) else {
        panic!()
    };
    // 还打开着，看得到为什么用不了；关掉以后就没有了
    let why = |p: &wishledger_core::ports::RemotePort| p.open.as_ref()?.trouble.clone();
    let why = why(&now.devices[0].ports[0]).unwrap();
    assert!(why.contains("收回"), "{why}");
    let said = laptop.does(&["ports", "close", "书房电脑", "回声"]);
    assert!(said.contains("“书房电脑”给你用的\n没有"), "{said}");
    let (ok, said) = desk.cli(&[
        "ports",
        "add",
        "元数据",
        "80",
        "--host",
        "169.254.169.254",
        "--for",
        "笔记本",
    ]);
    assert!(!ok && said.contains("局域网"), "{said}");
}

/// 真的服务，登录进去、传 100 MB：用 sshd，普通用户、只给这个测试用的钥匙。没有装的就跳过；
/// Mac 自带的那个不一定能由普通用户启动，不试。
#[cfg(target_os = "linux")]
#[test]
fn a_real_service_works_through_a_port() {
    use std::os::unix::fs::PermissionsExt;

    // sshd 要用绝对路径启动
    let find = |p: &str| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path).chain(["/usr/sbin".into()]);
        dirs.map(|d| d.join(p)).find(|p| p.is_file())
    };
    let (Some(sshd), Some(_), Some(_)) = (find("sshd"), find("ssh"), find("ssh-keygen")) else {
        eprintln!("跳过：没有 sshd、ssh");
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let file = |name: &str| root.join(name).display().to_string();
    for key in ["host", "user"] {
        let made = Program::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f", &file(key)])
            .status();
        assert!(made.unwrap().success());
    }
    fs::copy(file("user.pub"), file("keys")).unwrap();
    fs::set_permissions(file("keys"), fs::Permissions::from_mode(0o600)).unwrap();
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port().to_string();
    drop(free);
    let config = format!(
        "ListenAddress 127.0.0.1:{port}\nHostKey {}\nAuthorizedKeysFile {}\nPidFile none\n\
         StrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n",
        file("host"),
        file("keys")
    );
    fs::write(file("config"), config).unwrap();
    let mut server = Program::new(sshd)
        .args(["-D", "-e", "-f", &file("config")])
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until("服务开好", || {
        TcpStream::connect(format!("127.0.0.1:{port}")).ok()
    });
    let desk = Daemon::start(root.join("desk"), "书房电脑");
    let laptop = Daemon::start(root.join("laptop"), "笔记本");
    pair(&desk, &laptop);
    desk.does(&["ports", "add", "家里的服务", &port, "--for", "笔记本"]);
    let at = address(&laptop.does(&["ports", "open", "书房电脑", "家里的服务"]));
    let (_, local) = at.split_once(':').unwrap();
    let ssh = |command: &str| {
        Program::new("ssh")
            .args([
                "-F",
                "none",
                "-p",
                local,
                "-i",
                &file("user"),
                "-o",
                "BatchMode=yes",
            ])
            .args([
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "UserKnownHostsFile=/dev/null",
            ])
            .args([
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "LogLevel=ERROR",
                "127.0.0.1",
                command,
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let hello = ssh("echo hello");
    let big = ssh("head -c 100000000 /dev/zero");
    let _ = server.kill();
    let _ = server.wait();
    assert_eq!(
        hello.stdout,
        b"hello\n",
        "{}",
        String::from_utf8_lossy(&hello.stderr)
    );
    assert_eq!(big.stdout.len(), 100_000_000);
}
