//! 两台、三台真的核心，中间是假的网络（link/fake.rs）。真的网络进程在 crates/cli/tests/devices.rs 里试。

use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use super::*;
use crate::{
    Command, Response, System, SystemOptions,
    link::{
        code::Code,
        fake::Wires,
        network::NetworkKey,
        pair::{self, Card, Failed, Knock, Password},
        secure::Secure,
    },
    secrets::{SecretPlace, SecretValue},
    server::answer_devices,
};

const SOON: Duration = Duration::from_secs(30);

pub(crate) fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let limit = Instant::now() + SOON;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < limit, "一直没有{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn is(b: bool) -> Option<()> {
    b.then_some(())
}

/// 同一个网络里的几台。
pub(crate) struct Net {
    root: tempfile::TempDir,
    pub(crate) wires: Arc<Wires>,
}

/// 一台：开着的系统，和重新打开它要的。
pub(crate) struct One {
    system: Option<Arc<System>>,
    options: SystemOptions,
    /// 开网络时给的端口
    ports: Arc<Mutex<Vec<u16>>>,
}

impl Net {
    pub(crate) fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            wires: Arc::default(),
        }
    }
    fn dir(&self, name: &str) -> PathBuf {
        let dir = self.root.path().canonicalize().unwrap().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    pub(crate) fn one(&self, name: &str) -> One {
        self.at(name, name)
    }
    /// 在文件夹 `dir` 里，机器叫 `name`。
    fn at(&self, dir: &str, name: &str) -> One {
        let home = self.dir(dir);
        let mut options = SystemOptions::new(home.join("data"), &home);
        let ports = Arc::<Mutex<Vec<u16>>>::default();
        let (wires, given) = (self.wires.clone(), ports.clone());
        options.updates = None;
        // 端口转发的测试里要运行应用
        options.helper = Some(crate::helper::Helper::current().unwrap());
        options.check_types = false;
        options.machine = Some(format!("机器 {name}"));
        options.device_name = Some(name.into());
        options.device_kind = Some(DeviceKind::Computer);
        options.network = Some(Arc::new(move |seed, port| {
            given.lock().unwrap().push(port);
            let port = if port == 0 { 4000 } else { port };
            Ok(wires.join_as(NetworkKey(seed.0), port))
        }));
        let mut one = One {
            system: None,
            options,
            ports,
        };
        one.start();
        one
    }
}

impl One {
    fn start(&mut self) {
        // 刚停的那个可能还有线程没有放开数据目录
        let s = until("放开数据目录", || {
            System::open(self.options.clone()).ok()
        });
        let s = Arc::new(s);
        answer_devices(&s);
        self.system = Some(s);
    }
    fn stop(&mut self) {
        self.system.take().unwrap().shut_down();
    }
    pub(crate) fn sys(&self) -> &Arc<System> {
        self.system.as_ref().unwrap()
    }
    pub(crate) fn core(&self) -> &Core {
        self.sys().core()
    }
    pub(crate) fn run(&self, c: Command) -> Response {
        self.sys().execute(c).unwrap()
    }
    pub(crate) fn fails(&self, c: Command) -> String {
        self.sys().execute(c).unwrap_err().message
    }
    fn info(&self) -> DevicesInfo {
        match self.run(Command::Devices {}) {
            Response::Devices(d) => *d,
            r => panic!("{r:?}"),
        }
    }
    fn now(&self) -> PairingNow {
        match self.run(Command::Pairing {}) {
            Response::Pairing(p) => *p,
            r => panic!("{r:?}"),
        }
    }
    /// 显示一个配对码。
    fn code(&self) -> String {
        match self.run(Command::StartPairing {}) {
            Response::Pairing(p) => match *p {
                PairingNow::Showing { code, seconds, .. } => {
                    assert!((290..=300).contains(&seconds));
                    code
                }
                p => panic!("{p:?}"),
            },
            r => panic!("{r:?}"),
        }
    }
    fn guest(&self) -> Guest {
        until("人来", || match self.now() {
            PairingNow::Asking { guest, .. } => Some(guest),
            _ => None,
        })
    }
    fn why(&self) -> Option<String> {
        match self.now() {
            PairingNow::Idle { why } => why,
            p => panic!("{p:?}"),
        }
    }
    fn is_idle(&self) -> bool {
        !self.core().linking.state().pairing.is_on()
    }
    /// 贴上那一台的码，在另一个线程里等答复。
    fn join(&self, code: &str) -> mpsc::Receiver<Result<DevicesInfo, String>> {
        let ((done, answer), system) = (mpsc::channel(), self.sys().clone());
        let c = join(code);
        std::thread::spawn(move || {
            let r = system.execute(c).map_err(|e| e.message).map(|r| match r {
                Response::Devices(d) => *d,
                r => panic!("{r:?}"),
            });
            let _ = done.send(r);
        });
        answer
    }
    fn accept(&self, g: &Guest, name: &str, rights: DeviceRights) {
        self.run(accept(g, name, rights));
    }
    pub(crate) fn key(&self) -> DeviceKey {
        self.core().linking.state().on.as_ref().unwrap().me.key()
    }
    fn open(&self) -> bool {
        self.sys().links().is_some()
    }
    /// 以这一台的身份问那一台。
    fn asks(&self, it: DeviceKey) -> Result<u16, String> {
        let line = self.sys().link_to(&it)?;
        let q = br#"{"command":"home"}"#;
        let r = line
            .reach("/api/command", q)
            .unwrap_or_else(|| line.ask("/api/command", q));
        r.map(|a| a.status).map_err(|e| e.why())
    }
}

impl Drop for One {
    fn drop(&mut self) {
        if let Some(s) = self.system.take() {
            s.shut_down();
        }
    }
}

fn join(code: &str) -> Command {
    Command::JoinDevice {
        code: SecretValue(code.into()),
        mine: true,
    }
}

fn accept(g: &Guest, name: &str, rights: DeviceRights) -> Command {
    Command::AcceptPairing {
        device: g.key,
        name: name.into(),
        mine: true,
        rights,
    }
}

/// `b` 扫 `a` 的码，配好。返回两边的公钥。
pub(crate) fn pair_up(a: &One, b: &One, rights: DeviceRights) -> [DeviceKey; 2] {
    let answer = b.join(&a.code());
    let g = a.guest();
    a.accept(&g, &g.name, rights);
    answer.recv_timeout(SOON).unwrap().unwrap();
    until("说完", || is(a.is_idle()));
    [a.key(), b.key()]
}

/// 不经过系统，直接拿着口令去敲门。
fn knock(net: &Net, code: &Code, n: u8) -> Result<(Secure, Card), Failed> {
    let me = Identity::generate().unwrap().1;
    let network = net.wires.join(n);
    let stream = network.connect(&code.at, SOON).map_err(Failed::Lost)?;
    let knock = Knock {
        password: code.password,
        who: Card {
            name: format!("第 {n} 台"),
            kind: DeviceKind::Phone,
        },
        at: network.address().unwrap(),
    };
    pair::knock(stream, &me, code.device, &knock)
}

#[test]
fn two_devices_pair_and_find_each_other_again() {
    let net = Net::new();
    let (mut desk, mut phone) = (net.one("书房"), net.one("手机"));
    // 用不着就不开网络
    std::thread::sleep(Duration::from_millis(50));
    assert!(!desk.open() && !phone.open());
    let code = desk.code();
    let answer = phone.join(&code);
    let g = desk.guest();
    assert_eq!(
        (&*g.name, &*g.said, g.here, g.others),
        ("手机", "手机", true, false)
    );
    assert_eq!(g.known, None);
    // 两边看到同样的数字
    let number = until("找到那台", || match phone.now() {
        PairingNow::Waiting { name, number, .. } if name == "书房" => Some(number),
        _ => None,
    });
    assert_eq!((number.len(), &number), (4, &g.number));
    // 没有同意以前什么也没有记
    assert!(desk.info().devices.is_empty() && phone.info().devices.is_empty());
    desk.accept(&g, "我的手机", DeviceRights::Operate);
    let phone_has = answer.recv_timeout(SOON).unwrap().unwrap().devices;
    let it = &phone_has[0];
    assert_eq!(
        (&*it.device.name, it.gives),
        ("书房", Some(DeviceRights::Operate))
    );
    // 扫码的一台没有顺便把自己交出去
    assert_eq!(it.device.rights, DeviceRights::None);
    let me = &desk.info().devices[0];
    assert_eq!(
        (&*me.device.name, me.device.rights),
        ("我的手机", DeviceRights::Operate)
    );
    until("说完", || is(desk.is_idle()));
    assert_eq!(desk.why(), None);
    // 手机能操作电脑，反过来不行
    let (d, p) = (desk.key(), phone.key());
    let home = |one: &One, it| {
        until("连上", || one.asks(it).ok());
        let line = one.sys().link_to(&it).unwrap();
        let a = line.ask("/api/command", br#"{"command":"home"}"#).unwrap();
        String::from_utf8(a.body).unwrap()
    };
    let said = home(&phone, d);
    assert!(!said.contains("not_granted"), "{said}");
    let said = home(&desk, p);
    assert!(said.contains("not_granted"), "{said}");

    // 都重新打开：不用再配对，还用原来的端口、原来的钥匙
    until("记下端口", || {
        desk.sys().tick().unwrap();
        is(desk.core().config::<u16>(PORT).unwrap() == Some(4000))
    });
    desk.stop();
    phone.stop();
    desk.start();
    phone.start();
    until("自己连上", || is(phone.open() && desk.open()));
    assert_eq!((desk.key(), phone.key()), (d, p));
    assert_eq!(*desk.ports.lock().unwrap(), [0, 4000]);
    until("又在线", || {
        phone.core().linking.state().greeted.clear();
        let state = phone.info().devices[0].state.clone();
        is(matches!(state, Some(LinkState::Up { .. })))
    });
}

#[test]
fn a_code_works_once_and_for_one_device() {
    let net = Net::new();
    let desk = net.one("书房");
    let text = desk.code();
    let code = Code::read(&text).unwrap();
    // 不对的口令
    let wrong = Code {
        password: Password([0; 16]),
        ..code.clone()
    };
    let no = |r: Result<(Secure, Card), Failed>| r.err();
    assert_eq!(no(knock(&net, &wrong, 5)), Some(Failed::No(No::Wrong)));
    // 第一台占住；再来的不行，用户看得到有别的来过
    let (mut first, card) = knock(&net, &code, 6).unwrap();
    assert_eq!(card.name, "书房");
    assert!(!desk.guest().others);
    assert_eq!(no(knock(&net, &code, 7)), Some(Failed::No(No::Used)));
    let g = desk.guest();
    assert!(g.others);
    assert_eq!((&*g.name, &g.number), ("第 6 台", &first.number()));
    // 用户不同意：在等的那台知道，码也没有用了
    let system = desk.sys().clone();
    let told = std::thread::spawn(move || pair::answer(&mut first, Instant::now() + SOON));
    drop(system.execute(Command::StopPairing {}).unwrap());
    let told = told.join().unwrap();
    // 没有别的设备，网络马上也关了：说不说得出“不同意”看谁快
    assert!(
        matches!(told, Err(Failed::No(No::Declined) | Failed::Lost(_))),
        "{told:?}"
    );
    let gone = no(knock(&net, &code, 6));
    assert!(
        matches!(gone, Some(Failed::Lost(_) | Failed::Refused(_))),
        "{gone:?}"
    );
    until("关掉网络", || is(!desk.open()));
    // 同意的只能是正在等的那台
    let e = desk.sys().execute(accept(&g, "甲", DeviceRights::Approve));
    assert_eq!(e.unwrap_err().code, CommandErrorCode::Stale);
    assert!(desk.info().devices.is_empty());
}

#[test]
fn a_code_dies_after_five_wrong_tries_and_after_five_minutes() {
    let net = Net::new();
    let desk = net.one("书房");
    let code = Code::read(&desk.code()).unwrap();
    let wrong = Code {
        password: Password([0; 16]),
        ..code.clone()
    };
    for n in 0..5 {
        let r = knock(&net, &wrong, 10 + n).err();
        assert_eq!(r, Some(Failed::No(No::Wrong)));
    }
    assert!(knock(&net, &code, 20).is_err());
    assert!(desk.why().unwrap().contains("作废"));

    // 过了时间
    let code = Code::read(&desk.code()).unwrap();
    desk.core().linking.state().pairing.hurry();
    assert!(knock(&net, &code, 21).is_err());
    assert!(desk.why().unwrap().contains("过期"));

    // 有人在等，用户一直没有答复
    let code = Code::read(&desk.code()).unwrap();
    let (mut s, _) = knock(&net, &code, 22).unwrap();
    desk.guest();
    desk.core().linking.state().pairing.hurry();
    let r = pair::answer(&mut s, Instant::now() + SOON);
    assert_eq!(r, Err(Failed::No(No::Over)));
    assert!(desk.why().unwrap().contains("没有答复"));

    // 换一个新的，旧的就不行了
    let old = Code::read(&desk.code()).unwrap();
    let new = Code::read(&desk.code()).unwrap();
    assert_eq!(knock(&net, &old, 23).err(), Some(Failed::No(No::Wrong)));
    assert!(knock(&net, &new, 24).is_ok());
}

/// 等着的时候断了：还是那一台，会自己再来，不用重新扫。
#[test]
fn a_broken_stream_does_not_break_the_pairing() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let answer = phone.join(&desk.code());
    let first = desk.guest();
    net.wires.cut();
    let now = until("发现断了，又回来", || {
        let g = desk.guest();
        (g.here && g.number != first.number && !g.others).then_some(g)
    });
    assert_eq!(now.key, first.key);
    // 断着的时候同意也行：回来时直接告诉它
    net.wires.cut();
    desk.accept(&now, "手机", DeviceRights::Operate);
    assert_eq!(answer.recv_timeout(SOON).unwrap().unwrap().devices.len(), 1);
    until("说完", || is(desk.is_idle()));
    until("连上", || phone.asks(desk.key()).ok());
}

#[test]
fn either_side_can_stop() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let answer = phone.join(&desk.code());
    desk.guest();
    phone.run(Command::StopPairing {});
    assert!(answer.recv_timeout(SOON).unwrap().is_err());
    until("发现它走了", || is(!desk.guest().here));
    desk.run(Command::StopPairing {});

    let answer = phone.join(&desk.code());
    desk.guest();
    desk.run(Command::StopPairing {});
    assert!(answer.recv_timeout(SOON).unwrap().is_err());
    for one in [&desk, &phone] {
        assert!(one.info().devices.is_empty());
        until("关掉网络", || is(!one.open()));
    }
}

#[test]
fn wrong_codes_are_explained_and_the_password_stays_out_of_the_ledger() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let code = desk.code();
    assert!(desk.fails(join(&code)).contains("自己的配对码"));
    assert!(
        phone
            .fails(join("https://example.com"))
            .contains("不是配对码")
    );
    assert!(phone.fails(join(&code[..60])).contains("不完整"));
    let code = desk.code();
    desk.run(Command::StopPairing {});
    until("关掉网络", || is(!desk.open()));
    let why = phone.fails(join(&code));
    assert!(why.contains("同一个 Wi-Fi"), "{why}");
    let secret = &code["WISHLEDGER:PAIR:".len()..];
    let sql = "SELECT count(*) FROM records WHERE instr(body, ?1) > 0";
    let found: i64 = (phone.core().store)
        .tx(|tx| tx.query_row(sql, [&secret[80..120]], |r| r.get(0)))
        .unwrap();
    assert_eq!(found, 0);
}

/// 它改了名字：看得到它现在报的，用户确认过的不变。
#[test]
fn a_new_name_is_heard_but_the_confirmed_one_stays() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let [_, p] = pair_up(&desk, &phone, DeviceRights::Operate);
    phone.run(Command::NameThisDevice {
        name: "  新名字 ".into(),
    });
    assert_eq!(phone.info().name, "新名字");
    let no = phone.fails(Command::NameThisDevice { name: " ".into() });
    assert!(no.contains("名字"));
    until("听到新名字", || {
        phone.core().linking.state().greeted.clear();
        phone.info();
        is(desk.info().devices[0].device.said == "新名字")
    });
    assert_eq!(desk.info().devices[0].device.name, "手机");
    // 权限变了，那边也会知道
    desk.run(Command::SetDeviceRights {
        device: p,
        rights: DeviceRights::Approve,
    });
    until("听到权限", || {
        phone.core().linking.state().greeted.clear();
        is(phone.info().devices[0].gives == Some(DeviceRights::Approve))
    });
}

#[test]
fn removing_cuts_at_once_and_pairing_again_works() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let [d, p] = pair_up(&desk, &phone, DeviceRights::Approve);
    until("连上", || phone.asks(d).ok());
    assert!(desk.sys().streams().open() > 0);
    // 从别的设备不能移除、不能配对
    for c in [
        Command::RemoveDevice { device: p },
        Command::StartPairing {},
    ] {
        let e = desk.sys().execute_from(&p, c).unwrap_err();
        assert_eq!(e.code, CommandErrorCode::NotGranted);
    }
    desk.run(Command::RemoveDevice { device: p });
    until("断开", || is(desk.sys().streams().open() == 0));
    // 那一台知道是不认得它了，不只是连不上
    until("知道被移除了", || {
        let state = phone.info().devices.remove(0).state;
        is(matches!(state, Some(LinkState::Refused { .. })))
    });
    // 没有别的设备了，过一会儿网络也关掉
    let ago = Instant::now().checked_sub(super::FAREWELL).unwrap();
    desk.core().linking.state().removed = Some(ago);
    desk.core().linking.changed.notify_all();
    until("关掉网络", || is(!desk.open()));
    let rows = "SELECT count(*) FROM device_links";
    let n: i64 = (desk.core().store)
        .tx(|tx| tx.query_row(rows, [], |r| r.get(0)))
        .unwrap();
    assert_eq!(n, 0);
    // 手机上还记着它，名字和权限都改过：重新配对后不变
    phone.run(Command::RenameDevice {
        device: d,
        name: "旧电脑".into(),
    });
    phone.run(Command::SetDeviceRights {
        device: d,
        rights: DeviceRights::Operate,
    });
    pair_up(&desk, &phone, DeviceRights::None);
    let it = &phone.info().devices[0];
    let has = (&*it.device.name, it.device.rights);
    assert_eq!(has, ("旧电脑", DeviceRights::Operate));
    assert_eq!(it.gives, Some(DeviceRights::None));
}

/// 已经认得的再配一次：看得到是哪一台；给得比原来少也配得完。
#[test]
fn a_known_device_can_pair_again_with_less() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    pair_up(&desk, &phone, DeviceRights::Approve);
    let answer = phone.join(&desk.code());
    let g = desk.guest();
    assert_eq!(g.known.as_ref().unwrap().rights, DeviceRights::Approve);
    desk.accept(&g, "手机", DeviceRights::Operate);
    let has = answer.recv_timeout(SOON).unwrap().unwrap();
    assert_eq!(has.devices[0].gives, Some(DeviceRights::Operate));
}

#[test]
fn the_switch_turns_everything_off() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let [d, _] = pair_up(&desk, &phone, DeviceRights::Operate);
    until("连上", || phone.asks(d).ok());
    desk.run(Command::SetLinking { on: false });
    until("关掉网络", || is(!desk.open()));
    until("断开", || phone.asks(d).err());
    assert!(!desk.info().on && desk.info().devices[0].state.is_none());
    assert!(desk.fails(Command::StartPairing {}).contains("先在"));
    desk.run(Command::SetLinking { on: true });
    until("又连上", || phone.asks(d).ok());
    // 手机切到后台也一样，回来再连
    phone.sys().links_asleep(true);
    until("后台时关掉", || is(!phone.open()));
    phone.sys().links_asleep(false);
    until("回来再开", || is(phone.open()));
}

fn copy(from: &One, net: &Net, to: &str) {
    let to = net.dir(to).join("data");
    std::fs::create_dir(&to).unwrap();
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o700)).unwrap();
    for f in std::fs::read_dir(&from.options.data_dir).unwrap() {
        let f = f.unwrap();
        if f.file_type().unwrap().is_file() {
            std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
        }
    }
}

/// 数据目录复制到了另一台机器：先不连，等用户说。
#[test]
fn a_copied_data_directory_does_not_pass_for_the_same_device() {
    let net = Net::new();
    let (mut desk, phone) = (net.one("书房"), net.one("手机"));
    let [d, _] = pair_up(&desk, &phone, DeviceRights::Operate);
    desk.stop();
    copy(&desk, &net, "搬走的");
    copy(&desk, &net, "另一台");

    let moved = net.at("搬走的", "新电脑");
    let copied = |one: &One| is(one.info().identity == IdentityNow::Copied);
    until("看出是复制的", || copied(&moved));
    assert!(!moved.open());
    assert!(moved.fails(Command::StartPairing {}).contains("复制来的"));
    // 搬过来的：接着用原来的
    moved.run(Command::SetIdentity { new: false });
    until("连上", || is(moved.open()));
    assert_eq!((moved.key(), moved.info().identity), (d, IdentityNow::Fine));
    until("手机还认得", || phone.asks(d).ok());
    let no = moved.fails(Command::SetIdentity { new: true });
    assert!(no.contains("没有要决定"), "{no}");
    drop(moved);

    // 两台都用的：换一份新的，都要重新配对
    let other = net.at("另一台", "新电脑");
    until("看出是复制的", || copied(&other));
    other.run(Command::SetIdentity { new: true });
    assert!(other.info().devices.is_empty());
    other.code();
    assert_ne!(other.key(), d);
}

/// 自己的私钥在密钥库里，但不是一条密钥。
#[test]
fn the_own_key_is_not_a_secret_one_can_use() {
    let net = Net::new();
    let (mut desk, phone) = (net.one("书房"), net.one("手机"));
    let [d, _] = pair_up(&desk, &phone, DeviceRights::Operate);
    let file = desk.options.data_dir.join("secrets.json");
    let kept = || std::fs::read_to_string(&file).unwrap();
    assert!(kept().contains("@device"));
    assert!(desk.core().list_secrets().unwrap().is_empty());
    for site in ["", "example.com"] {
        assert!(desk.core().credential("@device", site).is_err());
    }
    // 用户起不出这个名字；换一种存法、重新打开都还在
    assert!(crate::secrets::check_id("@device").is_err());
    desk.core().move_secrets(SecretPlace::File, false).unwrap();
    desk.stop();
    desk.start();
    until("连上", || is(desk.open()));
    assert_eq!(desk.key(), d);
    // 不见了：不悄悄换，等用户说
    desk.stop();
    std::fs::write(&file, "{}").unwrap();
    desk.start();
    let lost = || is(desk.info().identity == IdentityNow::Lost);
    until("发现不见了", lost);
    assert!(!desk.open());
    let no = desk.fails(Command::SetIdentity { new: false });
    assert!(no.contains("只能换新的"), "{no}");
    desk.run(Command::SetIdentity { new: true });
    assert_eq!(desk.info().devices.len(), 0);
    pair_up(&desk, &phone, DeviceRights::Operate);
    assert_ne!(desk.key(), d);
}
