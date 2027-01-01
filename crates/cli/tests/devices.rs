//! 两个真的常驻进程，经过真的网络进程（iroh）：配对，操作，移除。口令过期、断开这些在
//! `crates/core/src/linking/tests.rs` 里用假的网络试。

use std::{
    io::Write,
    path::PathBuf,
    process::{Child, Command as Program, Stdio},
    time::{Duration, Instant},
};

use wishledger_core::{
    Command, Response,
    devices::DeviceRights,
    linking::{DeviceNow, DevicesInfo, Guest, LinkState, PairingNow, TakeSecret},
    secrets::SecretValue,
    server,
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

fn program() -> Program {
    Program::new(env!("CARGO_BIN_EXE_wishledger"))
}

impl Daemon {
    fn start(home: PathBuf) -> Self {
        std::fs::create_dir_all(&home).unwrap();
        let data = home.join("data");
        let child = program()
            .args(["--data-dir".as_ref(), data.as_os_str()])
            .args(["--home".as_ref(), home.as_os_str()])
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let d = Self { child, data, home };
        let socket = server::socket_path(&d.data);
        until("开好", || server::connect(&socket).ok());
        d
    }
    fn send(&self, c: &Command) -> Result<Response, String> {
        let r = server::send(&self.data, &self.home, c).unwrap();
        r.map_err(|e| e.message)
    }
    fn info(&self) -> DevicesInfo {
        match self.send(&Command::Devices {}).unwrap() {
            Response::Devices(d) => *d,
            r => panic!("{r:?}"),
        }
    }
    fn pairing(&self, c: &Command) -> PairingNow {
        match self.send(c).unwrap() {
            Response::Pairing(p) => *p,
            r => panic!("{r:?}"),
        }
    }
    fn name(&self, name: &str) {
        let name = name.into();
        self.send(&Command::NameThisDevice { name }).unwrap();
    }
    /// 命令行。
    fn cli(&self, args: &[&str]) -> (bool, String) {
        let out = program()
            .args(["--data-dir".as_ref(), self.data.as_os_str()])
            .args(["--home".as_ref(), self.home.as_os_str()])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8(text).unwrap())
    }
    fn is_up(&self) -> bool {
        let state = self.info().devices[0].state.clone();
        matches!(state, Some(LinkState::Up { .. }))
    }
}

#[test]
fn two_real_daemons_pair_and_part() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let desk = Daemon::start(root.join("desk"));
    let laptop = Daemon::start(root.join("laptop"));
    desk.name("书房电脑");
    laptop.name("笔记本");
    // 不在终端里不能确认配对
    let (ok, said) = desk.cli(&["devices", "pair"]);
    assert!(!ok && said.contains("终端"), "{said}");

    let PairingNow::Showing { code, .. } = desk.pairing(&Command::StartPairing {}) else {
        panic!()
    };
    let guest: Guest = std::thread::scope(|s| {
        let joining = s.spawn(|| laptop.cli(&["devices", "join", &code]));
        let guest = until("人来", || match desk.pairing(&Command::Pairing {}) {
            PairingNow::Asking { guest, .. } => Some(guest),
            _ => None,
        });
        assert_eq!((&*guest.said, guest.here), ("笔记本", true));
        let number = until("核对数字", || {
            match laptop.pairing(&Command::Pairing {}) {
                PairingNow::Waiting { number, .. } => Some(number),
                _ => None,
            }
        });
        assert_eq!(number, guest.number);
        let accept = Command::AcceptPairing {
            device: guest.key,
            name: guest.name.clone(),
            mine: true,
            rights: DeviceRights::Operate,
        };
        desk.send(&accept).unwrap();
        let (ok, said) = joining.join().unwrap();
        assert!(ok && said.contains("书房电脑"), "{said}");
        guest
    });
    assert_eq!(laptop.info().devices[0].gives, Some(DeviceRights::Operate));
    until("在线", || laptop.is_up().then_some(()));

    // 重新启动以后不用再配对，自己连上
    drop(laptop);
    let laptop = Daemon::start(root.join("laptop"));
    until("又在线", || laptop.is_up().then_some(()));
    until("又在线", || desk.is_up().then_some(()));

    // 换成手机的外壳开着它，界面一直不在看：打开“保持运行”才连着
    drop(laptop);
    until("发现断了", || (!desk.is_up()).then_some(()));
    let mut phone = program()
        .arg("--data-dir")
        .arg(root.join("laptop/data"))
        .arg("--home")
        .arg(root.join("laptop"))
        .arg("__android")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = phone.stdin.take().unwrap();
    let mut keep = |on: bool| {
        let now = format!(
            r#"{{"now": {{"files": true, "looking": false, "visible": false, "keep": {on}, "reachable": true, "pops": true}}}}"#
        );
        writeln!(input, "{now}").unwrap();
    };
    keep(true);
    until("在后台也在线", || desk.is_up().then_some(()));
    keep(false);
    until("离开就断开", || (!desk.is_up()).then_some(()));
    drop(input);
    assert!(phone.wait().unwrap().success());
    let laptop = Daemon::start(root.join("laptop"));
    until("又在线", || desk.is_up().then_some(()));

    // 给它一条密钥：只能在终端里点；那边同意了才有，哪里都看不到值
    let value = "sk-FAKE-cli-0123456789";
    let c = Command::SetSecret {
        id: None,
        title: "试验".into(),
        send_to: "api.example.com".into(),
        value: Some(SecretValue(value.into())),
        address: false,
    };
    let Response::Secret(secret) = desk.send(&c).unwrap() else {
        panic!()
    };
    let give = ["devices", "give", "笔记本", "--secret", &secret.id];
    for (one, args) in [(&desk, &give[..]), (&laptop, &["devices", "take"])] {
        let (ok, said) = one.cli(args);
        assert!(!ok && said.contains("终端"), "{said}");
    }
    desk.send(&Command::GiveSecrets {
        device: guest.key,
        secrets: vec![secret.id.clone()],
        services: vec![],
        configs: vec![],
        exposed: false,
    })
    .unwrap();
    let Response::Giving(g) = laptop.send(&Command::Giving {}).unwrap() else {
        panic!()
    };
    laptop
        .send(&Command::TakeSecrets {
            device: g.offered[0].device,
            checksum: g.offered[0].checksum.clone(),
            secrets: vec![TakeSecret {
                item: 0,
                replace: None,
                title: "试验".into(),
            }],
            services: vec![],
            configs: vec![],
            default: None,
        })
        .unwrap();
    let (ok, said) = laptop.cli(&["secrets"]);
    assert!(
        ok && said.contains("试验") && !said.contains(value),
        "{said}"
    );
    until("记下存好了", || {
        let (ok, said) = desk.cli(&["devices", "given"]);
        assert!(ok && !said.contains(value), "{said}");
        said.contains("说存好了").then_some(())
    });

    // 移除：马上断开，那边看到不认得了
    let (ok, said) = desk.cli(&["devices", "remove", "笔记本"]);
    assert!(ok, "{said}");
    // 手里还有的写着去哪里换，换过了才不写
    let (_, said) = desk.cli(&["devices", "given"]);
    assert!(said.contains("到 api.example.com 换掉它"), "{said}");
    let (ok, said) = desk.cli(&["devices", "changed", "笔记本", &secret.id]);
    assert!(ok && said.contains("没有给过"), "{said}");
    assert!(desk.info().devices.is_empty());
    until("发现断了", || (!laptop.is_up()).then_some(()));
    // 用过的码不能再用
    let again = Command::JoinDevice {
        code: SecretValue(code),
        mine: true,
    };
    assert!(laptop.send(&again).is_err());
    assert!(desk.info().devices.is_empty(), "{guest:?}");
}

/// 帮忙连接：真的开起来中转，关掉以后端口放开。
#[test]
fn relay_from_the_command_line() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let vps = Daemon::start(root.join("vps"));
    let listen = || std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let port = |t: &std::net::TcpListener| t.local_addr().unwrap().port().to_string();
    let (free, busy) = (port(&listen()), listen());
    let busy_port = port(&busy);

    let (ok, said) = vps.cli(&["relay", "status"]);
    assert!(ok && said.contains("没有打开"), "{said}");
    let (ok, said) = vps.cli(&["relay", "on", "--address", "10.0.0.5"]);
    assert!(!ok && said.contains("不是公网地址"), "{said}");
    let on = ["relay", "on", "--address", "8.8.4.4", "--port"];
    let (ok, said) = vps.cli(&[&on[..], &[&*busy_port]].concat());
    assert!(!ok && said.contains("占用"), "{said}");

    let (ok, said) = vps.cli(&[&on[..], &[&*free]].concat());
    assert!(ok && said.contains("还没有从外面试过"), "{said}");
    assert!(said.contains("没有设备连着"), "{said}");
    let here = ("127.0.0.1", free.parse::<u16>().unwrap());
    std::net::TcpStream::connect(here).unwrap();
    let (ok, said) = vps.cli(&["relay", "status"]);
    assert!(
        ok && said.contains(&free) && said.contains("今天 0 字节"),
        "{said}"
    );

    let (ok, said) = vps.cli(&["relay", "off"]);
    assert!(ok && said.contains("没有打开"), "{said}");
    until("放开端口", || {
        std::net::TcpStream::connect(here).is_err().then_some(())
    });
}

/// 和同一台都当面配对过的两台，经它介绍，各同意一次就连得上；在它那里移除一台，另一台也不再认得。
#[test]
fn three_real_daemons_introduce_each_other() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let [desk, phone, laptop] = ["书房电脑", "手机", "笔记本"].map(|name| {
        let d = Daemon::start(root.join(name));
        d.name(name);
        d
    });
    for other in [&phone, &laptop] {
        let PairingNow::Showing { code, .. } = desk.pairing(&Command::StartPairing {}) else {
            panic!()
        };
        std::thread::scope(|s| {
            let joining = s.spawn(|| other.cli(&["devices", "join", &code]));
            let guest = until("人来", || match desk.pairing(&Command::Pairing {}) {
                PairingNow::Asking { guest, .. } => Some(guest),
                _ => None,
            });
            let accept = Command::AcceptPairing {
                device: guest.key,
                name: guest.name,
                mine: true,
                rights: DeviceRights::Operate,
            };
            desk.send(&accept).unwrap();
            assert!(joining.join().unwrap().0);
        });
    }
    let heard = |d: &Daemon| until("介绍来的", || d.info().introduced.into_iter().next());
    let (x, y) = (heard(&phone), heard(&laptop));
    assert_eq!((&*x.said, &*y.said), ("笔记本", "手机"));
    assert_eq!(x.number, y.number);
    let (ok, said) = phone.cli(&["devices"]);
    assert!(
        ok && said.contains("等你同意") && said.contains("笔记本"),
        "{said}"
    );
    // 不在终端里不能同意
    let (ok, said) = phone.cli(&["devices", "accept"]);
    assert!(!ok && said.contains("终端"), "{said}");
    for (d, x) in [(&phone, x), (&laptop, y)] {
        let accept = Command::AcceptIntroduced {
            device: x.key,
            name: x.name,
        };
        d.send(&accept).unwrap();
    }
    let up = |d: &Daemon| {
        let all = d.info().devices;
        all.len() == 2
            && all
                .iter()
                .all(|d| matches!(d.state, Some(LinkState::Up { .. })))
    };
    until("都连上", || (up(&phone) && up(&laptop)).then_some(()));

    // 在一台上移除，另一台也断开它
    let (ok, said) = desk.cli(&["devices", "remove", "笔记本"]);
    assert!(ok, "{said}");
    until("手机也移除", || {
        (phone.info().devices.len() == 1).then_some(())
    });
    let (_, said) = phone.cli(&["devices"]);
    assert!(said.contains("“书房电脑”说移除了“笔记本”"), "{said}");
    until("笔记本连不上手机", || {
        let all = laptop.info().devices;
        let refused = |d: &DeviceNow| matches!(d.state, Some(LinkState::Refused { .. }));
        all.iter().all(refused).then_some(())
    });
}
