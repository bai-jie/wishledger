//! 真的网络进程（iroh），两头都在本机。假网络上的在 crates/core/src/link/tests.rs，
//! 隔着两个家用路由器的在 tests/link/。

use std::{
    io::{ErrorKind, Read, Write},
    net::{Shutdown, UdpSocket},
    os::unix::net::UnixStream,
    process::Command,
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use wishledger_core::link::{
    ask::{Answer, Answers, LARGEST, Peer},
    control::NetworkSeed,
    listen::listen,
    network::{Address, Incoming, Network, NetworkKey, Route},
    process::{Process, Setup},
    secure::{self, DeviceKey, Identity, Reading, Secure, Writing},
};

const SOON: Duration = Duration::from_secs(30);

/// 一台设备。
struct Side {
    network: Arc<Process>,
    me: Arc<Identity>,
}

impl Side {
    fn new() -> Self {
        let program = env!("CARGO_BIN_EXE_wishledger");
        let mut setup = Setup::new(program.into(), NetworkSeed::random().unwrap());
        let free = UdpSocket::bind("0.0.0.0:0").unwrap();
        setup.port = free.local_addr().unwrap().port();
        drop(free);
        Self {
            network: Arc::new(Process::start(setup)),
            me: Arc::new(Identity::generate().unwrap().1),
        }
    }
    /// 只给本机的地址：有的机器上没有别的网卡。
    fn at(&self) -> Address {
        let mut at = self.network.address().unwrap();
        let port = at.ips.first().expect("没有地址").port();
        at.ips = vec![([127, 0, 0, 1], port).into()];
        at
    }
    fn pid(&self) -> u32 {
        self.network.pid().unwrap()
    }
    fn kill(&self) -> u32 {
        let pid = self.pid();
        let killed = Command::new("kill").args(["-9", &pid.to_string()]).status();
        assert!(killed.unwrap().success());
        pid
    }
    /// 谁来问都原样送回。
    fn echo(&self) {
        let (network, me) = (self.network.clone(), self.me.clone());
        let answers: Arc<dyn Answers> = Arc::new(Echo);
        std::thread::spawn(move || listen(&*network, &me, &answers, &Arc::default()));
    }
    fn peer(&self, network: Arc<dyn Network>, to: &Side) -> Peer {
        Peer::new(
            network,
            self.me.clone(),
            Arc::default(),
            to.me.key(),
            to.at(),
        )
    }
}

struct Echo;

impl Answers for Echo {
    fn knows(&self, _: &DeviceKey) -> bool {
        true
    }
    fn accepts(&self, _: &DeviceKey, _: &str) -> usize {
        LARGEST
    }
    fn answer(&self, _: &DeviceKey, _: &str, body: Vec<u8>) -> Answer {
        Answer::bytes(body)
    }
}

/// `a` 连到 `b`，两边都核对好。
fn stream(a: &Side, b: &Side) -> (Secure, Secure) {
    let (network, me) = (b.network.clone(), b.me.clone());
    let far = std::thread::spawn(move || {
        let i = network.accept().unwrap();
        secure::accept(i.stream, &me, SOON).unwrap()
    });
    let s = a.network.connect(&b.at(), SOON).unwrap();
    let near = secure::connect(s, &a.me, b.me.key(), SOON).unwrap();
    (near, far.join().unwrap())
}

const MB: usize = 1 << 20;

/// 发这么多，然后说完了。
fn send(mut to: Writing, megabytes: usize) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let part: Vec<u8> = (0..MB).map(|i| (i % 251) as u8).collect();
        for _ in 0..megabytes {
            to.write_all(&part).unwrap();
        }
        to.finish().unwrap();
    })
}

/// 读到对方说完为止，每一兆歇一会儿；内容、次序都要对。返回多少兆。
fn receive(mut from: Reading, pause: Duration) -> JoinHandle<usize> {
    std::thread::spawn(move || {
        let (mut all, mut part) = (0, vec![0; MB]);
        loop {
            match from.read(&mut part[..1]).unwrap() {
                0 => return all,
                _ => from.read_exact(&mut part[1..]).unwrap(),
            }
            assert!((part.iter().enumerate()).all(|(i, b)| *b == (i % 251) as u8));
            all += 1;
            std::thread::sleep(pause);
        }
    })
}

/// 记下核心和网络进程之间经过的每个字节。
struct Tap {
    network: Arc<Process>,
    seen: Arc<Mutex<Vec<u8>>>,
}

impl Tap {
    fn through(&self, far: UnixStream) -> UnixStream {
        let (ours, near) = UnixStream::pair().unwrap();
        let ways = [
            (near.try_clone().unwrap(), far.try_clone().unwrap()),
            (far, near),
        ];
        for (mut from, mut to) in ways {
            let seen = self.seen.clone();
            std::thread::spawn(move || {
                let mut buf = [0; 16 << 10];
                while let Ok(n @ 1..) = from.read(&mut buf) {
                    seen.lock().unwrap().extend(&buf[..n]);
                    if to.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                let _ = to.shutdown(Shutdown::Write);
            });
        }
        ours
    }
}

impl Network for Tap {
    fn address(&self) -> Result<Address, String> {
        self.network.address()
    }
    fn connect(&self, to: &Address, within: Duration) -> Result<UnixStream, String> {
        Ok(self.through(self.network.connect(to, within)?))
    }
    fn accept(&self) -> Result<Incoming, String> {
        self.network.accept()
    }
    fn moved(&self) {}
    fn route(&self, to: &NetworkKey) -> Option<Route> {
        self.network.route(to)
    }
    fn stop(&self) {
        self.network.stop();
    }
    fn port(&self) -> Option<u16> {
        self.network.port()
    }
    fn trouble(&self) -> Option<String> {
        self.network.trouble()
    }
}

#[test]
fn asks_and_answers_directly_and_the_network_reads_nothing() {
    let (a, b) = (Side::new(), Side::new());
    b.echo();
    let seen = Arc::default();
    let tap = Arc::new(Tap {
        network: a.network.clone(),
        seen,
    });
    let peer = a.peer(tap.clone(), &b);
    let mark = b"wishledger-plain-text-marker".repeat(4);
    for _ in 0..3 {
        assert_eq!(peer.ask("/echo", &mark).unwrap().body, mark);
    }
    let big = vec![9; 5 * MB];
    assert_eq!(peer.ask("/echo", &big).unwrap().body, big);
    let route = a.network.route(&b.at().key).unwrap();
    // 可能又找到了别的网卡上的地址，端口一定是它的
    assert_eq!(route.direct.unwrap().port(), b.at().ips[0].port());
    assert!(route.round_trip < Duration::from_secs(1), "{route:?}");

    let count = || {
        let seen = tap.seen.lock().unwrap();
        seen.windows(mark.len()).filter(|w| *w == mark).count()
    };
    assert!(tap.seen.lock().unwrap().len() > 10 * MB);
    assert_eq!(count(), 0);
    // 对照：不加密就找得到
    let mut bare = tap.connect(&b.at(), SOON).unwrap();
    bare.write_all(&mark).unwrap();
    let t = Instant::now();
    while count() == 0 && t.elapsed() < SOON {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(count(), 1);
}

/// 连上、收发过以后，网络进程仍然关着：没有文件，只有 socket；什么特权都没有。
#[cfg(target_os = "linux")]
#[test]
fn the_network_process_is_confined() {
    let (a, b) = (Side::new(), Side::new());
    b.echo();
    a.peer(a.network.clone(), &b).ask("/echo", b"x").unwrap();
    for side in [&a, &b] {
        let proc = format!("/proc/{}", side.pid());
        let status = std::fs::read_to_string(format!("{proc}/status")).unwrap();
        let line = |name: &str| {
            let found = status.lines().find_map(|l| l.strip_prefix(name));
            found.unwrap().trim_start_matches(':').trim().to_string()
        };
        assert_eq!(line("Seccomp"), "2");
        assert_eq!(line("NoNewPrivs"), "1");
        for caps in ["CapEff", "CapPrm", "CapInh", "CapAmb"] {
            assert_eq!(line(caps), "0000000000000000", "{caps}");
        }
        for fd in std::fs::read_dir(format!("{proc}/fd")).unwrap() {
            let fd = fd.unwrap();
            let is = std::fs::read_link(fd.path()).unwrap();
            let is = is.to_str().unwrap();
            // 1、2 是 /dev/null
            let null = is == "/dev/null" && ["1", "2"].map(Into::into).contains(&fd.file_name());
            let fine = ["socket:", "anon_inode:[event"];
            assert!(null || fine.iter().any(|x| is.starts_with(x)), "{is}");
        }
    }
}

/// 两边同时各发 50 MB，一边慢慢读，写的那边先说完；另一条流上的一问一答仍然很快。
#[test]
fn big_streams_both_ways_leave_small_ones_quick() {
    let (a, b) = (Side::new(), Side::new());
    let (near, far) = stream(&b, &a);
    b.echo();
    let peer = a.peer(a.network.clone(), &b);
    let sending = [send(near.writing, 50), send(far.writing, 50)];
    let receiving = [
        receive(near.reading, Duration::from_millis(100)),
        receive(far.reading, Duration::ZERO),
    ];
    let mut times = vec![];
    while !receiving.iter().all(|r| r.is_finished()) {
        let t = Instant::now();
        assert_eq!(peer.ask("/echo", b"quick").unwrap().body, b"quick");
        times.push(t.elapsed());
    }
    for s in sending {
        s.join().unwrap();
    }
    assert_eq!(receiving.map(|r| r.join().unwrap()), [50, 50]);
    times.sort();
    let middle = times[times.len() / 2];
    assert!(
        times.len() > 20 && middle < Duration::from_millis(300),
        "{} 次，中位数 {middle:?}，最慢 {:?}",
        times.len(),
        times.last().unwrap()
    );
}

/// 一边先说完、不听了、没说完就断，那一头都分得出来，也不会一直等。
#[test]
fn each_direction_ends_on_its_own() {
    let (a, b) = (Side::new(), Side::new());
    // 先说完，还能听完
    let (near, mut far) = stream(&a, &b);
    near.writing.finish().unwrap();
    assert_eq!(far.reading.read(&mut [0; 9]).unwrap(), 0);
    let sending = send(far.writing, 3);
    assert_eq!(receive(near.reading, Duration::ZERO).join().unwrap(), 3);
    sending.join().unwrap();

    // 没说完就丢掉
    let (mut near, mut far) = stream(&a, &b);
    near.writing.write_all(b"half").unwrap();
    drop(near);
    let mut all = vec![];
    let e = far.reading.read_to_end(&mut all).unwrap_err();
    assert_eq!(
        (e.kind(), &all[..]),
        (ErrorKind::UnexpectedEof, &b"half"[..])
    );

    // 不听了：那边写不出去，马上知道；它说的还听得到
    let (near, far) = stream(&a, &b);
    drop(far.reading);
    let mut writing = near.writing;
    writing.until(Some(Instant::now() + SOON));
    match writing.write_all(&vec![0; 30 * MB]) {
        Err(e) => assert_ne!(e.kind(), ErrorKind::TimedOut, "{e}"),
        // Mac 不告诉写的一头，写的都丢掉
        Ok(()) if cfg!(target_vendor = "apple") => {}
        Ok(()) => panic!("对方不收了，却都写完了"),
    }
    let sending = send(far.writing, 2);
    assert_eq!(receive(near.reading, Duration::ZERO).join().unwrap(), 2);
    sending.join().unwrap();
}

#[test]
fn comes_back_after_a_crash() {
    let (a, b) = (Side::new(), Side::new());
    b.echo();
    let ask = |peer: &Peer| peer.ask("/echo", b"x").map(|r| r.body);
    let first = a.peer(a.network.clone(), &b);
    assert_eq!(ask(&first).unwrap(), b"x");

    // 对方的崩了：它换一个进程，地址不变
    let (at, old) = (b.at(), b.kill());
    let t = Instant::now();
    while b.network.pid().is_none_or(|p| p == old) {
        assert!(t.elapsed() < SOON);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(b.at(), at);
    // 这边以为还连着，但没有问过的不会出错，也不用等上十几秒
    let t = Instant::now();
    assert_eq!(ask(&a.peer(a.network.clone(), &b)).unwrap(), b"x");
    assert!(t.elapsed() < Duration::from_secs(12), "{:?}", t.elapsed());

    // 自己的崩了：核心照常，过一会儿又能问
    a.kill();
    let t = Instant::now();
    while ask(&first).is_err() {
        assert!(t.elapsed() < SOON);
        std::thread::sleep(Duration::from_millis(50));
    }
}
