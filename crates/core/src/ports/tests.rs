//! 两台真的核心，中间是假的网络。真的网络进程、真的服务在 crates/cli/tests/ports.rs 里试。

use std::{
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

use super::{
    list::PortSpec,
    own, place,
    wire::{Answer, Why},
    *,
};
use crate::{
    Command, Response,
    devices::{DeviceKey, DeviceRights},
    link::{
        ask::Unanswered,
        purpose::{Purpose, Refusal, read_head},
        secure::Secure,
    },
    linking::tests::{Net, pair_up, until},
};

pub(super) use crate::linking::tests::One;

// ---------- 能连到哪里 ----------

#[test]
fn only_this_computer_and_the_local_network() {
    let ok = |a: &str| place::allowed(a.parse::<IpAddr>().unwrap());
    for a in [
        "127.0.0.1",
        "127.8.9.1",
        "10.0.0.1",
        "10.255.1.2",
        "172.16.0.1",
        "172.31.255.1",
        "192.168.0.1",
        "192.168.255.7",
        "169.254.1.1",
        "::1",
        "fd12:3456::1",
        "fc00::1",
        "fe80::1",
        "::ffff:192.168.1.2",
    ] {
        assert!(ok(a), "{a}");
    }
    for a in [
        // 公网，和刚好在私有网段外面的
        "8.8.8.8",
        "1.1.1.1",
        "172.15.0.1",
        "172.32.0.1",
        "192.167.1.1",
        "192.169.1.1",
        "11.0.0.1",
        "9.255.255.255",
        "128.0.0.1",
        "126.255.255.255",
        "2001:4860:4860::8888",
        // 云主机的元数据，各种写法
        "169.254.169.254",
        "169.254.170.2",
        "169.254.170.23",
        "169.254.169.253",
        "::ffff:169.254.169.254",
        "fd00:ec2::254",
        "fd00:ec2::23",
        "fd20:ce::254",
        "100.100.100.200",
        "168.63.129.16",
        "192.0.0.192",
        // 哪里都不是，或不止一台
        "0.0.0.0",
        "::",
        "0.1.2.3",
        "255.255.255.255",
        "224.0.0.1",
        "ff02::1",
        "100.64.0.1",
        // 里面藏着 IPv4 的 IPv6
        "::ffff:8.8.8.8",
        "64:ff9b::a9fe:a9fe",
        "64:ff9b::7f00:1",
        "::7f00:1",
        "2002:7f00:1::",
        "fec0::1",
        "198.18.0.1",
    ] {
        assert!(!ok(a), "{a}");
    }
}

#[test]
fn a_name_must_lead_only_to_allowed_places() {
    let at = |all: &[&str]| {
        all.iter()
            .map(|a| a.parse().unwrap())
            .collect::<Vec<SocketAddr>>()
    };
    let check = |all: &[&str]| place::check(at(all));
    assert_eq!(check(&["192.168.1.2:22"]), Ok(at(&["192.168.1.2:22"])));
    // 照核对过的样子连，不是照原来写的
    assert_eq!(check(&["[::ffff:10.0.0.2]:22"]), Ok(at(&["10.0.0.2:22"])));
    assert_eq!(check(&[]), Err(Why::NotFound));
    // 有一个不行就都不行，不管在前在后
    for bad in ["8.8.8.8:22", "169.254.169.254:22", "[fd00:ec2::254]:22"] {
        assert_eq!(check(&["192.168.1.2:22", bad]), Err(Why::NotAllowed));
        assert_eq!(check(&[bad, "192.168.1.2:22"]), Err(Why::NotAllowed));
    }
}

#[test]
fn not_our_own_ports() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    assert!(place::connect(None, port).is_ok());
    let mark = own::Mark::new(port);
    for host in [
        None,
        Some("127.0.0.1"),
        Some("127.0.0.9"),
        Some("::1"),
        Some("localhost"),
    ] {
        assert_eq!(
            place::connect(host, port).err(),
            Some(Why::NotAllowed),
            "{host:?}"
        );
    }
    let e = place::read_host("", port).unwrap_err();
    assert!(e.contains("自己在用"), "{e}");
    // 别的机器上碰巧一样的端口不算
    let far: SocketAddr = format!("192.168.254.253:{port}").parse().unwrap();
    assert!(place::check(vec![far]).is_ok());
    // 记了两次的，两个都停了才算没有
    let again = own::Mark::new(port);
    drop(mark);
    assert_eq!(place::connect(None, port).err(), Some(Why::NotAllowed));
    drop(again);
    assert!(place::connect(None, port).is_ok());
    drop(l);
    assert_eq!(place::connect(None, port).err(), Some(Why::Nobody));

    // 用 `listen` 听的，听着就是，放开了就不是；同一个数字以后给别的程序用，不会误拒
    let ours = own::listen(IpAddr::from([127, 0, 0, 1]), 0).unwrap();
    let port = ours.local_addr().unwrap().port();
    assert_eq!(place::connect(None, port).err(), Some(Why::NotAllowed));
    drop(ours);
    let _other = TcpListener::bind(("127.0.0.1", port)).unwrap();
    assert!(place::connect(None, port).is_ok());
}

#[test]
fn what_the_user_may_fill_in() {
    let read = |h| place::read_host(h, 22);
    for here in ["", "  ", "localhost", "LocalHost"] {
        assert_eq!(read(here), Ok(None));
    }
    for (host, kept) in [
        (" 192.168.1.20 ", "192.168.1.20"),
        ("nas.local", "nas.local"),
        ("DESKTOP-1", "DESKTOP-1"),
        ("[fd12::5]", "fd12::5"),
        ("fe80::1%eth0", "fe80::1%eth0"),
    ] {
        assert_eq!(read(host), Ok(Some(kept.into())));
    }
    for bad in [
        "http://192.168.1.2",
        "192.168.1.2:22",
        "a b",
        "a/b",
        "名字",
        "a\nb",
        "8.8.8.8",
        "169.254.169.254",
        "0.0.0.0",
        "2001:db8::1",
        "::ffff:169.254.169.254",
        "a%b",
        &"a".repeat(300),
    ] {
        assert!(read(bad).is_err(), "{bad}");
    }
    assert!(place::read_host("", 0).is_err());
}

// ---------- 两台之间 ----------

/// 说什么答什么；对方说完了，再加一句“完”才说完。
pub(super) fn echo() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            std::thread::spawn(move || {
                let mut s = s.unwrap();
                let _ = std::io::copy(&mut s.try_clone().unwrap(), &mut s);
                let _ = s.write_all("完".as_bytes());
            });
        }
    });
    port
}

pub(super) fn spec(name: &str, port: u16, devices: &[DeviceKey]) -> PortSpec {
    PortSpec {
        name: name.into(),
        host: None,
        port,
        devices: devices.into(),
    }
}

pub(super) fn info(one: &One, c: Command) -> PortsInfo {
    match one.run(c) {
        Response::Ports(p) => *p,
        r => panic!("{r:?}"),
    }
}

/// 加一条，返回编号。
pub(super) fn add(one: &One, s: PortSpec) -> String {
    let name = s.name.clone();
    let all = info(one, Command::AddPort { port: s }).entries;
    all.into_iter().find(|e| e.spec.name == name).unwrap().id
}

/// 在 `one` 上打开，返回地址。
pub(super) fn open(one: &One, device: DeviceKey, id: &str) -> String {
    let c = Command::OpenPort {
        device,
        id: id.into(),
    };
    opened(&info(one, c), id).unwrap().address
}

fn opened(i: &PortsInfo, id: &str) -> Option<OpenPort> {
    let all = i.devices.iter().flat_map(|d| &d.ports);
    all.clone()
        .find(|p| p.id == id)
        .and_then(|p| p.open.clone())
}

fn trouble(one: &One, id: &str) -> String {
    until("说原因", || {
        opened(&info(one, Command::Ports {}), id)?.trouble
    })
}

pub(super) fn dial(at: &str) -> TcpStream {
    let s = TcpStream::connect(at).unwrap();
    // Mac 上，那边已经关了的设不了；那样读也不会等
    let _ = s.set_read_timeout(Some(Duration::from_secs(20)));
    s
}

pub(super) fn says(s: &mut TcpStream, text: &[u8]) -> bool {
    let mut got = vec![0; text.len()];
    s.write_all(text).is_ok() && s.read_exact(&mut got).is_ok() && got == text
}

/// 断了：读到结尾或出错，不是等到超时。
pub(super) fn ended(s: &mut TcpStream) -> Duration {
    let since = Instant::now();
    match s.read(&mut [0; 16]) {
        Ok(0) => {}
        Err(e) if ![ErrorKind::WouldBlock, ErrorKind::TimedOut].contains(&e.kind()) => {}
        r => panic!("没有断开：{r:?}"),
    }
    since.elapsed()
}

/// 不经过 A 的核心，直接以它的身份开一条转发的流。
fn raw(one: &One, to: DeviceKey, id: &str) -> Result<(Secure, Answer), Unanswered> {
    let line = one.sys().link_to(&to).unwrap();
    let mut s = line.start(Purpose::Forward { port: id.into() })?;
    // 一个字也没有说就断了，也是没有连上
    let a = read_head(&mut s.reading).unwrap_or(Answer::No(Why::Other));
    Ok((s, a))
}

pub(super) struct Two {
    net: Net,
    pub desk: One,
    pub phone: One,
    pub d: DeviceKey,
    pub p: DeviceKey,
}

/// 手机能操作电脑，单子还是空的。
pub(super) fn two() -> Two {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let [d, p] = pair_up(&desk, &phone, DeviceRights::Operate);
    Two {
        net,
        desk,
        phone,
        d,
        p,
    }
}

#[test]
fn nothing_is_open_until_it_is_given_to_that_device() {
    let t = two();
    let tablet = t.net.one("平板");
    pair_up(&t.desk, &tablet, DeviceRights::Approve);
    let start = info(&t.phone, Command::Ports {});
    assert!(start.entries.is_empty() && start.devices[0].ports.is_empty());

    // 只给了平板的：手机看不到，知道编号也连不上，和没有这一条说的一样
    let port = echo();
    let k = tablet.key();
    let id = add(&t.desk, spec("家里的网页服务", port, &[k]));
    for no in [id.as_str(), "0000000000000000", ""] {
        let (_, a) = raw(&t.phone, t.d, no).unwrap();
        assert_eq!(a, Answer::No(Why::NotGiven));
        let c = Command::OpenPort {
            device: t.d,
            id: no.into(),
        };
        assert!(t.phone.fails(c).contains("没有给你用"));
    }
    let (_, a) = raw(&tablet, t.d, &id).unwrap();
    assert_eq!(a, Answer::Connected);
    // 反过来也没有
    let (_, a) = raw(&t.desk, t.p, &id).unwrap();
    assert_eq!(a, Answer::No(Why::NotGiven));

    // 说得出来的只有这些，不说局域网里的地址
    let c = Command::ChangePort {
        id: id.clone(),
        port: PortSpec {
            host: Some("192.168.77.5".into()),
            ..spec("另一台", 8080, &[k])
        },
    };
    t.desk.run(c);
    let given = t.desk.core().ports_given(&k).unwrap();
    let given = String::from_utf8(given).unwrap();
    assert!(
        given.contains("另一台") && !given.contains("192.168"),
        "{given}"
    );

    // 移除以后，连这个用途也不接
    t.desk.run(Command::RemoveDevice { device: k });
    until("不认得", || match raw(&tablet, t.d, &id) {
        Err(Unanswered::Refused(Refusal::Stranger)) => Some(()),
        _ => None,
    });
    // 重新配对，以前给的不会自己回来
    pair_up(&t.desk, &tablet, DeviceRights::Approve);
    let (_, a) = raw(&tablet, t.d, &id).unwrap();
    assert_eq!(a, Answer::No(Why::NotGiven));
}

#[test]
fn bytes_go_both_ways_and_each_side_can_finish() {
    let t = two();
    let id = add(&t.desk, spec("回声", echo(), &[t.p]));
    let at = open(&t.phone, t.d, &id);
    assert!(at.starts_with("127.0.0.1:"));
    // 再打开一次还是那一个
    assert_eq!(open(&t.phone, t.d, &id), at);
    let mut s = dial(&at);
    assert!(says(&mut s, b"hello"));
    let now = info(&t.phone, Command::Ports {});
    let o = opened(&now, &id).unwrap();
    assert_eq!((o.connections, o.sent, o.trouble), (1, 5, None));
    assert_eq!(info(&t.desk, Command::Ports {}).entries[0].connections, 1);
    // 只说完一边：那边看到结尾以后说的，还收得到
    s.shutdown(Shutdown::Write).unwrap();
    let mut rest = String::new();
    s.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "完");

    // 大的，同时几十条
    std::thread::scope(|scope| {
        for n in 0..50_u8 {
            let at = &at;
            scope.spawn(move || {
                let mut s = dial(at);
                let sent: Vec<u8> = (0..500_000_u32).map(|i| (i as u8) ^ n).collect();
                let mut w = s.try_clone().unwrap();
                let data = &sent;
                std::thread::scope(|x| {
                    x.spawn(move || {
                        w.write_all(data).unwrap();
                        w.shutdown(Shutdown::Write).unwrap();
                    });
                    let mut got = vec![];
                    s.read_to_end(&mut got).unwrap();
                    assert!(got.strip_suffix("完".as_bytes()) == Some(data));
                });
            });
        }
    });
    until("都让出来", || {
        let n = info(&t.desk, Command::Ports {}).entries[0].connections;
        (n == 0 && opened(&info(&t.phone, Command::Ports {}), &id)?.connections == 0).then_some(())
    });
}

/// 这台电脑在局域网里的地址；只有回环的机器上没有。
fn lan() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.168.254.253:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && place::allowed(ip)).then(|| ip.to_string())
}

/// 帮忙连接的中转也是自己的：开着时，早就写在单子上的也连不到，不管写的是哪个地址。
/// 真的中转进程在 `tests/link/ports.sh` 里试。
#[test]
fn our_own_relay_cannot_be_reached() {
    let t = two();
    let port = {
        let free = TcpListener::bind(("0.0.0.0", 0)).unwrap();
        free.local_addr().unwrap().port()
    };
    let mut hosts = vec![None, Some("127.0.0.1".into()), Some("::1".into())];
    if let Some(ip) = lan() {
        hosts.push(Some(ip));
    }
    let ids = hosts.iter().enumerate().map(|(n, host)| PortSpec {
        host: host.clone(),
        ..spec(&format!("第 {n} 条"), port, &[t.p])
    });
    let ids: Vec<_> = ids.map(|s| add(&t.desk, s)).collect();
    // 打开、停下中转时网络会重新打开，那一会儿找不到它
    let answer = |id: &str| {
        until("连上那台设备", || {
            let (_, a) = raw(&t.phone, t.d, id).ok()?;
            Some(a).filter(|a| *a != Answer::No(Why::Other))
        })
    };
    let all = |want: Answer| {
        for (id, host) in ids.iter().zip(&hosts) {
            assert_eq!(answer(id), want, "{host:?}");
        }
    };
    all(Answer::No(Why::Nobody));

    let on = || {
        // 刚停的那个可能还没有放开端口
        until("打开中转", || {
            let c = Command::HelpOthers {
                address: "8.8.4.4".into(),
                port,
            };
            t.desk.sys().execute(c).ok()
        });
        // 网络是假的，中转要另外开
        t.desk.relays();
        TcpStream::connect(("127.0.0.1", port)).unwrap();
    };
    on();
    all(Answer::No(Why::NotAllowed));
    let c = Command::AddPort {
        port: spec("再加一条", port, &[t.p]),
    };
    assert!(t.desk.fails(c).contains("自己在用"));
    // 停下再开同一个端口：旧的晚一点才停完，也不能把新的放出来
    t.desk.run(Command::StopHelping {});
    on();
    all(Answer::No(Why::NotAllowed));

    // 停了，别的程序用同一个端口，又连得到
    t.desk.run(Command::StopHelping {});
    let _other = until("放开端口", || TcpListener::bind(("0.0.0.0", port)).ok());
    until("不再算自己的", || {
        (answer(&ids[0]) == Answer::Connected).then_some(())
    });
}

#[test]
fn what_is_taken_back_ends_at_once() {
    let t = two();
    let (port, other) = (echo(), echo());
    let id = add(&t.desk, spec("一", port, &[t.p]));
    let kept = add(&t.desk, spec("二", other, &[t.p]));
    let (at, at2) = (open(&t.phone, t.d, &id), open(&t.phone, t.d, &kept));
    let mut other_one = dial(&at2);
    assert!(says(&mut other_one, b"x"));
    let change = |port| Command::ChangePort {
        id: id.clone(),
        port,
    };
    let rights = |rights| Command::SetDeviceRights {
        device: t.p,
        rights,
    };
    let again = || change(spec("一", port, &[t.p]));
    for (take, back) in [
        (
            Command::RevokePort {
                id: id.clone(),
                device: t.p,
            },
            again(),
        ),
        (change(spec("一", port, &[])), again()),
        // 换了连到哪里
        (change(spec("一", other, &[t.p])), again()),
    ] {
        let mut s = dial(&at);
        assert!(says(&mut s, b"hello"));
        t.desk.run(take.clone());
        let took = ended(&mut s);
        assert!(took < Duration::from_secs(2), "{take:?} 用了 {took:?}");
        // 没有关系的不断
        assert!(says(&mut other_one, b"x"), "{take:?}");
        t.desk.run(back);
    }
    // 改名字不断
    let mut s = dial(&at);
    assert!(says(&mut s, b"hello"));
    t.desk.run(change(spec("新名字", port, &[t.p])));
    assert!(says(&mut s, b"hello"));

    // 说了什么都不给，能连到的端口也不给了；以后再给别的，它不会自己回来
    t.desk.run(rights(DeviceRights::None));
    ended(&mut s);
    ended(&mut other_one);
    t.desk.run(rights(DeviceRights::Operate));
    ended(&mut dial(&at));
    assert!(trouble(&t.phone, &id).contains("没有给你用"));

    // 整条删掉
    t.desk.run(again());
    let mut s = dial(&at);
    assert!(says(&mut s, b"hello"));
    t.desk.run(Command::RemovePort { id: id.clone() });
    ended(&mut s);

    // 移除设备
    let id = add(&t.desk, spec("三", port, &[t.p]));
    let mut s = dial(&open(&t.phone, t.d, &id));
    assert!(says(&mut s, b"hello"));
    t.desk.run(Command::RemoveDevice { device: t.p });
    assert!(ended(&mut s) < Duration::from_secs(2));
    assert!(t.desk.core().ports.serving.lock().unwrap().is_empty());
}

/// 收回和连上撞在一起时，不会漏掉一条还开着。
#[test]
fn taking_back_never_misses_one_that_is_just_connecting() {
    let t = two();
    let port = echo();
    let id = add(&t.desk, spec("一", port, &[t.p]));
    for n in 0..30 {
        std::thread::scope(|scope| {
            let all: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| raw(&t.phone, t.d, &id).unwrap()))
                .collect();
            std::thread::sleep(Duration::from_micros(n * 300));
            t.desk.run(Command::RevokePort {
                id: id.clone(),
                device: t.p,
            });
            for one in all {
                let (mut s, a) = one.join().unwrap();
                s.until(Some(Instant::now() + Duration::from_secs(5)));
                let open = a == Answer::Connected
                    && s.writing.write_all(b"x").is_ok()
                    && s.reading.read_exact(&mut [0]).is_ok();
                assert!(!open, "第 {n} 次");
            }
        });
        let c = Command::ChangePort {
            id: id.clone(),
            port: spec("一", port, &[t.p]),
        };
        t.desk.run(c);
    }
}

/// 知道了新的帮忙设备，要重新打开网络：开着的转发不拖住它，马上断，说得出原因；再连就好。
#[test]
fn a_forwarded_connection_does_not_hold_back_a_new_network() {
    let t = two();
    let id = add(&t.desk, spec("回声", echo(), &[t.p]));
    let at = open(&t.phone, t.d, &id);
    for here in [true, false] {
        let mut s = dial(&at);
        assert!(says(&mut s, b"x"));
        let since = Instant::now();
        match here {
            true => t.phone.changes_network(),
            false => t.desk.changes_network(),
        }
        // 算上正在问的要等的 10 秒，也远不到
        assert!(since.elapsed() < Duration::from_secs(8), "{here}");
        ended(&mut s);
        if here {
            assert!(trouble(&t.phone, &id).contains("重新打开了网络"));
        }
        until("又连得上", || says(&mut dial(&at), b"x").then_some(()));
        let now = info(&t.phone, Command::Ports {});
        assert_eq!(opened(&now, &id).unwrap().trouble, None);
    }
}

#[test]
fn it_says_why_it_could_not_connect() {
    let t = two();
    // 没有人听的端口
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = l.local_addr().unwrap().port();
    drop(l);
    let id = add(&t.desk, spec("没有人", nobody, &[t.p]));
    ended(&mut dial(&open(&t.phone, t.d, &id)));
    assert!(trouble(&t.phone, &id).contains("没有程序在听"));
    // 找不到的名字
    let named = PortSpec {
        host: Some("nobody.invalid".into()),
        ..spec("找不到", 22, &[t.p])
    };
    let id = add(&t.desk, named);
    ended(&mut dial(&open(&t.phone, t.d, &id)));
    assert!(trouble(&t.phone, &id).contains("找不到这个主机名"));
    // 那台不在线：打开着的来连马上断，也打不开新的
    let id = add(&t.desk, spec("回声", echo(), &[t.p]));
    let at = open(&t.phone, t.d, &id);
    let mut s = dial(&at);
    assert!(says(&mut s, b"x"));
    t.desk.run(Command::SetLinking { on: false });
    ended(&mut s);
    ended(&mut dial(&at));
    trouble(&t.phone, &id);
    let c = Command::ClosePort {
        device: t.d,
        id: id.clone(),
    };
    t.phone.run(c);
    t.phone.fails(Command::OpenPort { device: t.d, id });
}

#[test]
fn closing_frees_the_port_and_the_number_stays() {
    let t = two();
    let port = echo();
    let id = add(&t.desk, spec("回声", port, &[t.p]));
    let at = open(&t.phone, t.d, &id);
    if let Some(n) = port.checked_add(10_200) {
        let near = at.parse::<SocketAddr>().unwrap().port();
        assert!((port + 10_000..n).contains(&near), "{at}");
    }
    // 自己打开的端口，别的设备连不进来：不能经这一台再去第三台
    let number = at.parse::<SocketAddr>().unwrap().port();
    let c = Command::AddPort {
        port: spec("绕回来", number, &[t.d]),
    };
    assert!(t.phone.fails(c).contains("自己在用"));
    let mut s = dial(&at);
    assert!(says(&mut s, b"x"));
    let close = Command::ClosePort {
        device: t.d,
        id: id.clone(),
    };
    assert_eq!(opened(&info(&t.phone, close.clone()), &id), None);
    ended(&mut s);
    assert!(TcpStream::connect(&at).is_err());
    t.phone.run(close.clone());
    // 还用原来的数字
    assert_eq!(open(&t.phone, t.d, &id), at);
    // 被占了就换一个
    t.phone.run(close);
    let _taken = TcpListener::bind(&at).unwrap();
    let new = open(&t.phone, t.d, &id);
    assert_ne!(new, at);
    assert!(says(&mut dial(&new), b"x"));
    // 别的程序在同一个数字的别的地址上听，也算占了：不然连它的会连到我们这里
    let close = Command::ClosePort {
        device: t.d,
        id: id.clone(),
    };
    t.phone.run(close);
    let number = new.parse::<SocketAddr>().unwrap().port();
    let mut taken = new.clone();
    // 有的测试环境没有 IPv6
    if let Ok(_other) = TcpListener::bind((Ipv6Addr::LOCALHOST, number)) {
        taken = open(&t.phone, t.d, &id);
        assert_ne!(taken, new);
        assert!(says(&mut dial(&taken), b"x"));
    } else {
        assert_eq!(open(&t.phone, t.d, &id), new);
    }
    let new = taken;
    // 移除那台设备，打开着的也关掉
    t.phone.run(Command::RemoveDevice { device: t.d });
    assert!(TcpStream::connect(&new).is_err());
}

#[test]
fn a_long_list_and_bad_entries_are_refused() {
    let t = two();
    let bad = |s: PortSpec| t.desk.fails(Command::AddPort { port: s });
    assert!(bad(spec("", 22, &[])).contains("名字"));
    assert!(bad(spec("a\nb", 22, &[])).contains("换行"));
    assert!(bad(spec("x", 0, &[])).contains("端口"));
    assert!(bad(spec("x", 22, &[DeviceKey([9; 32])])).contains("不认得"));
    let public = PortSpec {
        host: Some("8.8.8.8".into()),
        ..spec("x", 22, &[])
    };
    assert!(bad(public).contains("局域网"));
    add(&t.desk, spec("Nas", 22, &[]));
    assert!(bad(spec("nas", 23, &[])).contains("已经有一条"));
    for n in 1..50 {
        add(&t.desk, spec(&format!("第 {n} 条"), 22, &[]));
    }
    assert!(bad(spec("多了", 22, &[])).contains("最多 50"));
}
