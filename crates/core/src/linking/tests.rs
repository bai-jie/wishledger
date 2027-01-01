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
    keyring::{Trouble, tests::Fake},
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

mod giving;
mod together;
mod waiting;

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
        self.with(dir, name, |_| {})
    }
    fn with(&self, dir: &str, name: &str, change: impl FnOnce(&mut SystemOptions)) -> One {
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
        change(&mut options);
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
    pair::knock(stream, &me, code.device, &knock, &mut false)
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

/// 电脑已经记下来的是谁、手机还没有听到回话就断了：手机自己用同一个码接着来。别的设备这时也用不了它。
#[test]
fn an_answer_lost_on_the_way_does_not_need_a_new_code() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let text = desk.code();
    net.wires.slow(Duration::from_millis(300));
    let answer = phone.join(&text);
    let first = desk.guest();
    assert!(matches!(phone.now(), PairingNow::Joining {}));
    net.wires.cut();
    net.wires.slow(Duration::ZERO);
    let other = knock(&net, &Code::read(&text).unwrap(), 9).err();
    assert_eq!(other, Some(Failed::No(No::Used)));
    let now = until("又回来", || {
        let g = desk.guest();
        (g.here && g.number != first.number).then_some(g)
    });
    assert_eq!(now.key, first.key);
    assert!(now.others, "看得到有别的设备来过");
    desk.accept(&now, "手机", DeviceRights::Operate);
    assert_eq!(answer.recv_timeout(SOON).unwrap().unwrap().devices.len(), 1);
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

/// 停下以后，数据库的临时文件可能正在合并、删掉；复制到一半少了一个，就从头再来，免得两边对不上。
fn copy(from: &One, net: &Net, to: &str) {
    let to = net.dir(to).join("data");
    let all = || -> std::io::Result<()> {
        std::fs::create_dir(&to)?;
        std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o700))?;
        for f in std::fs::read_dir(&from.options.data_dir)? {
            let f = f?;
            if f.file_type()?.is_file() {
                std::fs::copy(f.path(), to.join(f.file_name()))?;
            }
        }
        Ok(())
    };
    for _ in 0..100 {
        match all() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::remove_dir_all(&to).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
            r => return r.unwrap(),
        }
    }
    panic!("数据目录里一直有文件在消失");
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

// ---------- 帮忙连接 ----------

use super::helping::Offer;
use crate::{
    command::{Problem, ProblemKind},
    devices::NewDevice,
    helper::Helper,
    link::network::{CertificateSum, Helping, Relay},
};

fn offer(address: &str, port: u16, certificate: u8) -> Offer {
    Offer {
        address: address.into(),
        port,
        certificate: CertificateSum([certificate; 32]),
        near: vec![],
    }
}

impl One {
    /// 不经过配对，直接认得一台；它的网络公钥全是 `n`。
    fn knows(&self, name: &str, mine: bool, n: u8) -> DeviceKey {
        let key = Identity::generate().unwrap().1.key();
        let new = NewDevice {
            key,
            name: name.into(),
            said: name.into(),
            kind: DeviceKind::Computer,
            mine,
            rights: DeviceRights::None,
        };
        self.core().add_device(new).unwrap();
        let at = Address {
            key: NetworkKey([n; 32]),
            ips: vec![],
            relay: None,
        };
        self.core().note_link(&key, Some(&at), None).unwrap();
        key
    }
    /// 现在打开网络的话，用哪几台中转。
    pub(crate) fn relays(&self) -> Vec<Helping> {
        let helper = Helper::at("/bin/false");
        let mut setup = Setup::new(helper, NetworkSeed([9; 32]));
        self.core().set_up_helping(&mut setup).unwrap();
        setup.relays
    }
    fn helping(&self) -> HelpingNow {
        match self.run(Command::HelpingNow {}) {
            Response::Helping(h) => *h,
            r => panic!("{r:?}"),
        }
    }
    fn problems(&self) -> Vec<Problem> {
        match self.run(Command::Problems {}) {
            Response::Problems(p) => p,
            r => panic!("{r:?}"),
        }
    }
    /// 要不要重新打开网络，看过就当作打开过了。
    /// 像知道了新的帮忙设备那样，换一个网络，等到换好。
    pub(crate) fn changes_network(&self) {
        let opened = self.ports.lock().unwrap().len();
        self.core().linking.helping.reopen(true);
        self.core().settle_links();
        until("换了网络", || {
            is(self.ports.lock().unwrap().len() > opened)
        });
    }
    fn reopens(&self) -> bool {
        let helping = &self.core().linking.helping;
        let was = helping.changes();
        helping.reopened(helping.changed_at());
        was
    }
}

/// 刚断过网的那台一时只说得出回环，不能盖掉找得到它的那个。
#[test]
fn a_device_that_only_knows_loopback_is_still_looked_for_where_it_was() {
    let net = Net::new();
    let one = net.one("书房");
    let it = one.knows("笔记本", true, 3);
    let says = |ips: &[&str]| {
        let hello = one.core().hello_to(&it).unwrap().unwrap();
        let mut hello: serde_json::Value = serde_json::from_slice(&hello).unwrap();
        hello["at"] = serde_json::json!({ "key": NetworkKey([3; 32]), "ips": ips, "relay": null });
        one.core().heard(&it, hello.to_string().as_bytes());
        let known = one.core().store.tx(super::known_links).unwrap();
        let ips = known[&it.to_string()].0.ips.iter();
        ips.map(ToString::to_string).collect::<Vec<_>>()
    };
    // 同一台机器上的两个，只有回环
    assert_eq!(says(&["127.0.0.1:1"]), ["127.0.0.1:1"]);
    assert_eq!(says(&["192.168.1.2:1"]), ["192.168.1.2:1"]);
    for no in [&["127.0.0.1:2", "[::1]:2"][..], &[]] {
        assert_eq!(says(no), ["192.168.1.2:1"]);
    }
    assert_eq!(says(&["127.0.0.1:3", "192.168.1.3:3"]).len(), 2);
}

#[test]
fn a_helper_that_moves_is_found_again_and_a_removed_one_is_not_used() {
    let net = Net::new();
    let one = net.one("笔记本");
    let vps = one.knows("机房", true, 3);
    let core = one.core();
    let says = |o| core.note_offer(&vps, o).unwrap();
    assert!(one.relays().is_empty());

    says(Some(offer("8.8.4.4", 7443, 1)));
    assert!(one.reopens());
    let r = one.relays();
    assert_eq!((r.len(), r[0].host), (1, Some(NetworkKey([3; 32]))));
    assert_eq!(r[0].relay.at, "8.8.4.4:7443".parse().unwrap());
    assert!(r[0].pass.is_none());
    assert_eq!(one.helping().helpers, ["机房"]);
    // 又说了一遍一样的，不为它断开
    says(Some(offer("8.8.4.4", 7443, 1)));
    assert!(!one.reopens());

    // 地址、端口、证书变了，都换成新的
    for (o, at) in [
        (offer("8.8.8.8", 7443, 1), "8.8.8.8:7443"),
        (offer("8.8.8.8", 8443, 1), "8.8.8.8:8443"),
        (offer("8.8.8.8", 8443, 2), "8.8.8.8:8443"),
    ] {
        says(Some(o.clone()));
        assert!(one.reopens());
        let r = one.relays();
        let new = Relay {
            at: at.parse().unwrap(),
            certificate: o.certificate,
        };
        assert_eq!((r.len(), &r[0].relay), (1, &new));
    }
    // 只换了局域网地址的，不断开；不是局域网里的不收
    let mut o = offer("8.8.8.8", 8443, 2);
    let ips =
        |s: &str| -> Vec<std::net::IpAddr> { s.split(' ').map(|a| a.parse().unwrap()).collect() };
    o.near = ips("192.168.1.5 8.8.4.4 127.0.0.1");
    says(Some(o.clone()));
    assert!(!one.reopens());
    assert_eq!(one.relays()[0].near, ips("192.168.1.5"));
    // 不能借它让这一台去连局域网里别的服务
    o.port = 80;
    says(Some(o));
    assert!(one.reopens() && one.relays()[0].near.is_empty());
    // 地址写得不对的当作没有说
    says(Some(offer("https://x/", 7443, 1)));
    assert!(one.relays().is_empty());

    says(Some(offer("8.8.4.4", 7443, 1)));
    assert_eq!(one.relays().len(), 1);
    one.run(Command::RemoveDevice { device: vps });
    assert!(one.relays().is_empty());
    assert!(one.helping().helpers.is_empty());
    let rows = "SELECT count(*) FROM device_helps";
    let left: i64 = (one.core().store)
        .tx(|tx| tx.query_row(rows, [], |r| r.get(0)))
        .unwrap();
    assert_eq!(left, 0);
}

/// 知道了新的帮忙设备，要换一个网络进程：两边正说着的都说完，连着的还是连着，没有一问落空、做两遍。
#[test]
fn a_new_helper_does_not_break_what_is_being_said() {
    let net = Net::new();
    let (a, b) = (net.one("笔记本"), net.one("台式机"));
    let [a_key, b_key] = pair_up(&a, &b, DeviceRights::Approve);
    let (to_b, to_a) = (|| a.asks(b_key), || b.asks(a_key));
    until("连上", || {
        (to_b() == Ok(200) && to_a() == Ok(200)).then_some(())
    });
    let (links, line) = (a.sys().links().unwrap(), a.sys().link_to(&b_key).unwrap());
    let opened = a.ports.lock().unwrap().len();
    let over = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        let asking = s.spawn(|| {
            let mut n = 0;
            while !over.load(std::sync::atomic::Ordering::SeqCst) {
                assert_eq!((to_b(), to_a()), (Ok(200), Ok(200)), "第 {n} 遍");
                n += 1;
            }
            n
        });
        for times in 1..=5 {
            a.core().linking.helping.reopen(true);
            a.core().settle_links();
            until("换了网络", || {
                is(a.ports.lock().unwrap().len() == opened + times)
            });
        }
        std::thread::sleep(Duration::from_millis(300));
        over.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(asking.join().unwrap() > 0);
    });
    // 拿着的还是那一份，不用重新去拿
    assert!(Arc::ptr_eq(&links, &a.sys().links().unwrap()) && line.now().up);
    // 关掉总开关照旧马上断
    a.core().linking.helping.reopen(true);
    a.run(Command::SetLinking { on: false });
    until("关了", || is(!a.open()));
}

/// 帮忙的看得到谁和谁连，所以别人的不用。
#[test]
fn only_my_own_devices_help() {
    let net = Net::new();
    let one = net.one("笔记本");
    let theirs = one.knows("小王的", false, 4);
    let o = offer("8.8.4.4", 7443, 1);
    one.core().note_offer(&theirs, Some(o.clone())).unwrap();
    assert!(!one.reopens() && one.relays().is_empty());
    // 不认得的更不用
    let stranger = Identity::generate().unwrap().1.key();
    one.core().note_offer(&stranger, Some(o)).unwrap();
    assert!(!one.reopens() && one.relays().is_empty());
}

/// 扫码的一台刚配好就重新打开网络，它那句“收到了”常常丢掉。显示配对码的这一台不能因此一直不打开新的网络：
/// 不知道帮忙的那台在哪，就问不到自己的公网地址，一直只能中转。
#[test]
fn a_lost_last_word_does_not_hold_back_a_new_helper() {
    let net = Net::new();
    let one = net.one("书房");
    let code = Code::read(&one.code()).unwrap();
    let (mut s, _) = knock(&net, &code, 6).unwrap();
    let helper = one.knows("机房", true, 3);
    let core = one.core();
    core.note_offer(&helper, Some(offer("8.8.4.4", 7443, 1)))
        .unwrap();
    let opened = || one.ports.lock().unwrap().len();
    let g = one.guest();
    one.accept(&g, "手机", DeviceRights::None);
    pair::answer(&mut s, Instant::now() + SOON).unwrap();
    // 它还连着，不打断
    assert!(core.linking.state().pairing.is_busy());
    assert_eq!(opened(), 1);
    drop(s);
    until("重新打开", || {
        one.sys().tick().unwrap();
        is(opened() == 2)
    });
    // 它没有听到的话，还能再来问
    assert!(!one.is_idle());
}

/// 只放行了 TCP 时，新来的靠配对码里的口令经中转进来。
#[test]
fn a_code_lends_the_relay_until_pairing_is_over() {
    let net = Net::new();
    let one = net.one("笔记本");
    let code = |ip: &str| Code {
        device: Identity::generate().unwrap().1.key(),
        at: Address {
            key: NetworkKey([3; 32]),
            ips: vec![],
            relay: Some(Relay {
                at: ip.parse().unwrap(),
                certificate: CertificateSum([1; 32]),
            }),
        },
        password: Password([5; 16]),
    };
    let word = Password([5; 16]).relay_word();
    assert!(!word.contains("05050505"), "中转看得到口令");
    // 配对码是别人给的，不能让这一台去连内网里的
    one.core().borrow_relay(&code("192.168.1.1:7443")).unwrap();
    assert!(one.relays().is_empty());

    let public = code("8.8.4.4:7443");
    one.core().borrow_relay(&public).unwrap();
    let r = one.relays();
    assert_eq!((r.len(), r[0].pass.as_ref()), (1, Some(&word)));
    // 没有配上：不再用
    one.core().return_relay(false);
    assert!(one.relays().is_empty());

    // 配上了：等它说自己帮忙，中间不断
    one.core().borrow_relay(&public).unwrap();
    let vps = one.knows("机房", true, 3);
    one.core().return_relay(true);
    assert_eq!(one.relays().len(), 1);
    one.core()
        .note_offer(&vps, Some(offer("8.8.4.4", 7443, 1)))
        .unwrap();
    let r = one.relays();
    assert_eq!((r.len(), r[0].pass.as_ref()), (1, None));

    // 已经在用的那台介绍的第三台，不用口令，也不断开
    one.reopens();
    let mut third = public;
    third.at.key = NetworkKey([8; 32]);
    one.core().borrow_relay(&third).unwrap();
    assert!(one.relays()[0].pass.is_none());
}

#[test]
fn trouble_with_helping_needs_attention() {
    let net = Net::new();
    let one = net.one("机房");
    let port = relay_port();
    let on = |address: &str, port| Command::HelpOthers {
        address: address.into(),
        port,
    };
    assert!(one.fails(on("10.0.0.5", port)).contains("公网"));
    assert!(one.fails(on("8.8.4.4", 80)).contains("1024"));
    assert!(one.fails(on("http://x", port)).contains("域名"));
    assert_eq!(one.helping().at, None);

    one.run(on("8.8.4.4", port));
    // 还没有认得别的设备，也开着网络等它们来
    assert!(one.open() && one.problems().is_empty());
    one.run(Command::SetLinking { on: false });
    let p = one.problems();
    assert_eq!((p[0].kind, &p[0].app), (ProblemKind::Stuck, &None));
    assert!(p[0].text.contains("关着"), "{}", p[0].text);
    one.run(Command::SetLinking { on: true });
    assert!(one.problems().is_empty());

    one.run(Command::StopHelping {});
    assert_eq!(one.helping().at, None);
    until("关掉网络", || is(!one.open()));
}

/// 说了没有改动，就真的没有改。
#[test]
fn helping_stays_off_when_the_own_key_cannot_be_kept() {
    let ring = Arc::<Fake>::default();
    *ring.trouble.lock().unwrap() = Some(Trouble::Failed("没有回应".into()));
    let net = Net::new();
    let one = net.with("机房", "机房", |o| {
        (o.keyring, o.keyring_first) = (ring.clone(), true);
    });
    let on = Command::HelpOthers {
        address: "8.8.4.4".into(),
        port: relay_port(),
    };
    let said = one.fails(on.clone());
    assert!(said.contains("没有改动"), "{said}");
    assert_eq!(one.helping().at, None);

    // 打开以后才取不到的：说的是真正的原因
    let core = one.core();
    let at = json!({ "address": "8.8.4.4", "port": relay_port() });
    core.set_config(HELPING, Some(at)).unwrap();
    core.settle_links();
    let now = until("说为什么", || {
        Some(one.helping()).filter(|h| h.trouble.is_some())
    });
    assert!(now.serving && !now.running);
    assert!(now.trouble.unwrap().contains("没有回应"));
    one.run(Command::StopHelping {});

    *ring.trouble.lock().unwrap() = Some(Trouble::Missing("没有钥匙串".into()));
    one.run(on);
    assert!(one.open() && one.helping().at.is_some());
}

fn relay_port() -> u16 {
    let free = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
    free.local_addr().unwrap().port()
}
