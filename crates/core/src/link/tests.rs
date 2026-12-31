//! 不用 iroh 的那些；真的网络进程在 crates/cli/tests/link.rs 里测。

/// 核心和网络进程之间说的话。
mod control;
mod links;
/// 网络进程崩了怎么办，关起来以后还能做什么。
#[cfg(any(target_os = "linux", target_os = "android"))]
mod process;
mod relay;
/// 换网络时，正说着的话怎么办。
mod reopen;

use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use rustls::{
    ClientConfig, ClientConnection, SignatureScheme, client::ResolvesClientCert,
    pki_types::ServerName, sign::CertifiedKey,
};

use super::{
    ask::{Answer, Answers, Peer, Unanswered},
    fake::{Fake, Wires},
    listen::listen,
    network::Network,
    purpose::{Purpose, Refusal, Reply, read_head, write_head},
    secure::{self, DeviceKey, Identity, Secure, Unsafe},
    streams::{Streams, Way},
};

const SOON: Duration = Duration::from_secs(30);

fn identity() -> Arc<Identity> {
    Arc::new(Identity::generate().unwrap().1)
}

/// 两头都核对好的一条流。
fn pair() -> (Secure, Secure) {
    let (a, b) = (identity(), identity());
    let (x, y) = UnixStream::pair().unwrap();
    let to = b.key();
    let far = std::thread::spawn(move || secure::accept(y, &b, SOON).unwrap());
    let near = secure::connect(x, &a, to, SOON).unwrap();
    let far = far.join().unwrap();
    assert_eq!(far.peer, a.key());
    (near, far)
}

/// 记下做了什么的一台：`/echo` 原样送回，`/slow` 等测试放开 `hold` 才答，`/cut` 做完就断网。
struct Desk {
    known: Mutex<Vec<DeviceKey>>,
    done: Mutex<Vec<(String, usize)>>,
    wires: Arc<Wires>,
    streams: Arc<Streams>,
    hold: Mutex<()>,
    /// 查到认得以后，马上又移除了
    leaving: AtomicBool,
}

impl Answers for Desk {
    fn knows(&self, who: &DeviceKey) -> bool {
        let known = self.known.lock().unwrap().contains(who);
        if self.leaving.load(Ordering::SeqCst) {
            self.streams.cut(who);
        }
        known
    }
    fn accepts(&self, _: &DeviceKey, path: &str) -> usize {
        match path {
            "/big" => 8 << 20,
            _ => 64 << 10,
        }
    }
    fn answer(&self, _: &DeviceKey, path: &str, body: Vec<u8>) -> Answer {
        self.done.lock().unwrap().push((path.into(), body.len()));
        match path {
            "/cut" => self.wires.cut(),
            "/slow" => drop(self.hold.lock()),
            _ => {}
        }
        Answer::bytes(body)
    }
}

struct Room {
    wires: Arc<Wires>,
    phone: Arc<Fake>,
    me: Arc<Identity>,
    desk: Arc<Desk>,
    far: Arc<Fake>,
    far_key: DeviceKey,
    /// 手机连过去的流
    mine: Arc<Streams>,
    peer: Arc<Peer>,
}

impl Room {
    /// 手机和电脑互相认得，电脑在听。
    fn new() -> Self {
        let wires = Arc::new(Wires::default());
        let (phone, far) = (wires.join(1), wires.join(2));
        let (me, it) = (identity(), identity());
        let desk = Arc::new(Desk {
            known: Mutex::new(vec![me.key()]),
            done: Mutex::default(),
            wires: wires.clone(),
            streams: Arc::default(),
            hold: Mutex::default(),
            leaving: AtomicBool::new(false),
        });
        let far_key = it.key();
        let (net, answers) = (far.clone(), desk.clone() as Arc<dyn Answers>);
        let streams = desk.streams.clone();
        std::thread::spawn(move || listen(&*net, &it, &answers, &streams));
        let (at, mine) = (far.address().unwrap(), Arc::<Streams>::default());
        let peer = Peer::new(phone.clone(), me.clone(), mine.clone(), far_key, at);
        Self {
            wires,
            phone,
            me,
            desk,
            far,
            far_key,
            mine,
            peer: Arc::new(peer),
        }
    }
    /// 问一句要很久的，等到那边开始做。
    fn slow(&self) -> JoinHandle<Result<Answer, Unanswered>> {
        let (peer, before) = (self.peer.clone(), self.done().len());
        let asked = std::thread::spawn(move || peer.ask("/slow", b""));
        until("开始做", || self.done().len() > before);
        asked
    }
    /// 拿这一台的身份去找另一台。
    fn peer_as(&self, me: Arc<Identity>, key: DeviceKey) -> Peer {
        let at = self.far.address().unwrap();
        Peer::new(self.phone.clone(), me, Arc::default(), key, at)
    }
    fn done(&self) -> Vec<(String, usize)> {
        self.desk.done.lock().unwrap().clone()
    }
    fn stream(&self) -> UnixStream {
        let at = self.far.address().unwrap();
        self.phone.connect(&at, SOON).unwrap()
    }
}

#[test]
fn asks_and_answers_on_streams_that_are_kept() {
    let r = Room::new();
    for text in ["你好", "", "再来"] {
        let a = r.peer.ask("/echo", text.as_bytes()).unwrap();
        assert_eq!((a.status, a.body), (200, text.as_bytes().to_vec()));
    }
    // 三次都在同一条流上：断掉以后换新的，不出错
    r.wires.cut();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(r.peer.ask("/echo", b"x").unwrap().body, b"x");
    assert_eq!(r.done().len(), 4);
}

/// 一下子问很多：对方同时核对的有限，多的排队，不会被它断开。
#[test]
fn many_at_once_all_get_through() {
    let r = Room::new();
    let held = r.desk.hold.lock().unwrap();
    let all: Vec<_> = (0..48)
        .map(|_| {
            let peer = r.peer.clone();
            std::thread::spawn(move || peer.ask("/slow", b"x"))
        })
        .collect();
    until("都开始做", || r.done().len() == 48);
    drop(held);
    for a in all {
        assert_eq!(a.join().unwrap().unwrap().body, b"x");
    }
}

/// 转发端口的和一问一答的一起来，也不会挤到被断开。
#[test]
fn forwarding_and_asking_take_turns_together() {
    let r = Room::new();
    let all: Vec<_> = (0..64)
        .map(|i| {
            let peer = r.peer.clone();
            std::thread::spawn(move || {
                if i % 2 == 0 {
                    return peer.ask("/echo", b"x").map(drop);
                }
                let port = "a".into();
                peer.start(Purpose::Forward { port }).map(drop)
            })
        })
        .collect();
    for a in all {
        a.join().unwrap().unwrap();
    }
}

#[test]
fn nothing_readable_passes_the_network() {
    let mark = b"wishledger-plain-text-marker".repeat(3);
    let count = |all: &[u8]| all.windows(mark.len()).filter(|w| *w == mark).count();
    let r = Room::new();
    assert_eq!(r.peer.ask("/echo", &mark).unwrap().body, mark);
    let secured = r.wires.seen();
    assert!(secured.len() > 2 * mark.len());
    assert_eq!(count(&secured), 0);
    // 设备公钥也看不到：不知道是哪台
    for key in [r.me.key(), r.far_key] {
        assert!(!secured.windows(32).any(|w| w == key.0));
    }
    // 对照：不加密就找得到
    let mut bare = r.stream();
    bare.write_all(&mark).unwrap();
    let started = Instant::now();
    while count(&r.wires.seen()) == 0 && started.elapsed() < SOON {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(count(&r.wires.seen()), 1);
}

#[test]
fn only_the_device_it_looks_for() {
    let r = Room::new();
    // 地址是电脑的，要找的却是另一台
    let other = identity().key();
    let wrong = r.peer_as(r.me.clone(), other);
    let e = wrong.ask("/echo", b"secret").unwrap_err();
    assert_eq!(e, Unanswered::NotDone("连到的不是要找的那台设备".into()));
    let s = secure::connect(r.stream(), &r.me, other, SOON);
    assert_eq!(s.err(), Some(Unsafe::WrongDevice));
    assert!(r.done().is_empty());
}

#[test]
fn a_stranger_is_told_no_and_nothing_is_done() {
    let r = Room::new();
    let peer = r.peer_as(identity(), r.far_key);
    let no = Unanswered::Refused(Refusal::Stranger);
    assert_eq!(peer.ask("/echo", b"x").unwrap_err(), no);
    // 大的还没有发完就回绝了，也看得到原因
    assert_eq!(peer.ask("/big", &vec![0; 4 << 20]).unwrap_err(), no);
    // 陌生人说什么用途都一样，不告诉它我们会什么
    for purpose in [serde_json::json!("ask"), serde_json::json!({"port": 1})] {
        let mut s = secure::connect(r.stream(), &identity(), r.far_key, SOON).unwrap();
        write_head(&mut s.writing, &serde_json::json!({"purpose": purpose})).unwrap();
        let reply: Reply = read_head(&mut s.reading).unwrap();
        assert_eq!(reply, Reply::Refused(Refusal::Stranger));
    }
    // 移除以后新开的流就不行了
    r.desk.known.lock().unwrap().clear();
    assert_eq!(r.peer.ask("/echo", b"x").unwrap_err(), no);
    assert!(r.done().is_empty());
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < SOON, "一直没有：{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 移除一台：正在等答复的马上断开，说不知道做了没有；留着没用的也断开。
#[test]
fn removing_a_device_cuts_its_streams() {
    let r = Room::new();
    let counts = || (r.desk.streams.open(), r.mine.open());
    r.peer.ask("/echo", b"x").unwrap();
    assert_eq!(counts(), (1, 1));
    // 断的是别的设备的，不碍事
    let hold = r.desk.hold.lock().unwrap();
    let waiting = r.slow();
    r.desk.streams.cut(&r.far_key);
    r.desk.streams.cut(&identity().key());
    drop(hold);
    assert_eq!(waiting.join().unwrap().unwrap().status, 200);
    // 收回权限：它连过来的断开，那边还没做完它就知道了；还认得，再问就重新连上
    let hold = r.desk.hold.lock().unwrap();
    let waiting = r.slow();
    r.desk.streams.cut_from(&r.me.key());
    let cut = Err(Unanswered::Unknown("连接断了".into()));
    assert_eq!(waiting.join().unwrap(), cut);
    drop(hold);
    r.peer.ask("/echo", b"x").unwrap();
    // 留着的也断开，两边单子上都划掉
    r.desk.known.lock().unwrap().clear();
    r.desk.streams.cut(&r.me.key());
    until("断开", || r.desk.streams.open() == 0);
    // 断开的消息可能还没传到：用留着的那条去问，只知道断了
    let e = match r.peer.ask("/echo", b"x").unwrap_err() {
        Unanswered::Unknown(_) => r.peer.ask("/echo", b"x").unwrap_err(),
        e => e,
    };
    assert_eq!(e, Unanswered::Refused(Refusal::Stranger));
    until("划掉", || counts() == (0, 0));
}

/// 这一台移除了它，自己连过去的也马上断开；只收回给它的权限时不碍事。
#[test]
fn removing_a_device_cuts_what_was_opened_to_it() {
    let r = Room::new();
    let hold = r.desk.hold.lock().unwrap();
    let waiting = r.slow();
    r.mine.cut_from(&r.far_key);
    drop(hold);
    assert_eq!(waiting.join().unwrap().unwrap().status, 200);
    let _hold = r.desk.hold.lock().unwrap();
    let waiting = r.slow();
    r.mine.cut(&r.far_key);
    let cut = Err(Unanswered::Unknown("连接断了".into()));
    assert_eq!(waiting.join().unwrap(), cut);
}

/// 刚查到认得，就被移除了：不会漏掉。
#[test]
fn removed_while_it_is_let_in() {
    let r = Room::new();
    r.desk.leaving.store(true, Ordering::SeqCst);
    r.peer.ask("/echo", b"x").unwrap_err();
    assert!(r.done().is_empty());
    until("划掉", || r.desk.streams.open() == 0);
}

/// 两半分给两个线程的，一起断；都丢掉了才划掉。
#[test]
fn both_halves_end_together() {
    let (near, mut far) = pair();
    let streams = Arc::<Streams>::default();
    streams.add(&far, Way::In);
    let Secure {
        mut reading,
        mut writing,
        peer,
    } = near;
    far.writing.write_all(b"x").unwrap();
    reading.read_exact(&mut [0]).unwrap();
    let reader = std::thread::spawn(move || reading.read(&mut [0]).unwrap_err().kind());
    let from = far.peer;
    let (mut far_in, mut far_out) = (far.reading, far.writing);
    let far_reader = std::thread::spawn(move || far_in.read(&mut [0]).unwrap_err().kind());
    std::thread::sleep(Duration::from_millis(30));
    streams.cut(&from);
    let end = std::io::ErrorKind::UnexpectedEof;
    assert_eq!(
        (reader.join().unwrap(), far_reader.join().unwrap()),
        (end, end)
    );
    assert!(far_out.write_all(b"x").is_err());
    // 那一头也写不出去了。Mac 上只有读的一半知道断了，写的一半不报错
    if cfg!(not(target_vendor = "apple")) {
        until("写不出去", || writing.write_all(&[0; 9000]).is_err());
    }
    assert_eq!(streams.open(), 1);
    drop(far_out);
    assert_eq!(streams.open(), 0);
    assert_ne!(peer, from);
}

/// 不出示公钥的一台。`raw`：说自己会用公钥，到时候又不给。
#[derive(Debug)]
struct Shy {
    raw: bool,
}

impl ResolvesClientCert for Shy {
    fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        None
    }
    fn only_raw_public_keys(&self) -> bool {
        self.raw
    }
    fn has_certs(&self) -> bool {
        false
    }
}

/// 有人这样连过来，接的一方怎么说。
fn turned_away(change: impl FnOnce(&mut ClientConfig)) -> String {
    let (me, it) = (identity(), identity());
    let (mut x, y) = UnixStream::pair().unwrap();
    let mut c = me.to(it.key()).unwrap();
    change(&mut c);
    let far = std::thread::spawn(move || secure::accept(y, &it, SOON).err());
    let name = ServerName::try_from("x.invalid").unwrap();
    let mut tls = ClientConnection::new(Arc::new(c), name).unwrap();
    x.set_read_timeout(Some(SOON)).unwrap();
    while tls.is_handshaking() && tls.complete_io(&mut x).is_ok() {}
    // 再读一次，那边回绝的话才到得了
    let _ = tls.complete_io(&mut x);
    far.join().unwrap().expect("接受了").to_string()
}

#[test]
fn proves_who_it_is_or_is_turned_away() {
    let shy = |raw| move |c: &mut ClientConfig| c.client_auth_cert_resolver = Arc::new(Shy { raw });
    assert_eq!(turned_away(shy(true)), "对方没有出示设备公钥");
    let e = turned_away(shy(false));
    assert!(e.contains("IncorrectCertificateTypeExtension"), "{e}");
    // 说的是另一种话
    let e = turned_away(|c| c.alpn_protocols = vec![b"wishledger/9".into()]);
    assert!(e.contains("安全连接建不起来"), "{e}");
}

/// 公钥谁都能知道，私钥不能：拿着认得的那台的公钥，两个方向都冒充不了。
#[test]
fn a_key_without_its_private_half_proves_nothing() {
    let (real, me) = (identity().key(), identity());
    for impostor_connects in [true, false] {
        let (x, y) = UnixStream::pair().unwrap();
        let (me, impostor, to) = (me.clone(), Identity::stolen(real), me.key());
        let far = std::thread::spawn(move || match impostor_connects {
            true => secure::connect(y, &impostor, to, SOON).err(),
            false => secure::accept(y, &impostor, SOON).err(),
        });
        let near = match impostor_connects {
            true => secure::accept(x, &me, SOON),
            false => secure::connect(x, &me, real, SOON),
        };
        let e = near.err().expect("接受了").to_string();
        assert!(e.contains("BadSignature"), "{impostor_connects}: {e}");
        far.join().unwrap();
    }
}

#[test]
fn tells_not_done_from_unknown() {
    let r = Room::new();
    // 发到一半就断：肯定没有做。Mac 上写的一头看不出对方不收了，只能说不知道
    r.wires.cut_after(Some(1 << 20));
    let e = r.peer.ask("/big", &vec![1; 8 << 20]).unwrap_err();
    let unsure = cfg!(target_vendor = "apple") && matches!(e, Unanswered::Unknown(_));
    assert!(matches!(e, Unanswered::NotDone(_)) || unsure, "{e:?}");
    // 小的在这一边看是发完了，其实断在路上：只能说不知道。Mac 上存不下这么多，这一边知道没有发完
    r.wires.cut_after(Some(40 << 10));
    let e = r.peer.ask("/echo", &vec![1; 60 << 10]).unwrap_err();
    let unsent = cfg!(target_vendor = "apple") && matches!(e, Unanswered::NotDone(_));
    assert!(matches!(e, Unanswered::Unknown(_)) || unsent, "{e:?}");
    assert!(r.done().is_empty());
    r.wires.cut_after(None);
    // 对方做了，答复回不来：不知道做了没有，而且只做了一次
    let e = r.peer.ask("/cut", b"once").unwrap_err();
    assert!(matches!(e, Unanswered::Unknown(_)), "{e:?}");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.done(), [("/cut".to_string(), 4)]);
    // 对方不在：没有做
    r.wires.leave(&r.far);
    let e = r.peer.ask("/echo", b"x").unwrap_err();
    assert!(matches!(e, Unanswered::NotDone(_)), "{e:?}");
}

#[test]
fn too_big_is_refused() {
    let r = Room::new();
    let a = r.peer.ask("/echo", &vec![0; 65 << 10]).unwrap();
    assert_eq!(a.status, 413);
    // 同一条流上接着问，照常
    assert_eq!(r.peer.ask("/echo", b"ok").unwrap().body, b"ok");
    let big = vec![3; 8 << 20];
    assert_eq!(r.peer.ask("/big", &big).unwrap().body, big);
    // 这一边就不让发的
    let e = r.peer.ask(&"x".repeat(2000), b"").unwrap_err();
    assert!(matches!(e, Unanswered::NotDone(_)));
    assert_eq!(r.done().len(), 2);
}

/// 认得的设备说胡话：只断开它自己，别的照常。
#[test]
fn garbage_ends_only_that_stream() {
    let r = Room::new();
    let open = || secure::connect(r.stream(), &r.me, r.far_key, SOON).unwrap();
    // 认不出的用途
    let mut s = open();
    write_head(
        &mut s.writing,
        &serde_json::json!({"purpose": {"port": 8080}}),
    )
    .unwrap();
    let reply: Reply = read_head(&mut s.reading).unwrap();
    assert_eq!(reply, Reply::Refused(Refusal::Purpose));
    // 说长度是 4 GB；说完不来；半截的 JSON；不是 UTF-8
    for bytes in [
        &[0xff; 200][..],
        &[0, 0, 0, 9, b'{'][..],
        &[0, 0, 0, 1, b'{'][..],
        &[0, 0, 0, 2, 0xff, 0xfe][..],
    ] {
        let mut s = open();
        s.writing.write_all(bytes).unwrap();
        s.writing.finish().unwrap();
        s.reading.until(Some(Instant::now() + SOON));
        let mut rest = vec![];
        let _ = s.reading.read_to_end(&mut rest);
    }
    // 用途说对了，问题是乱的
    let mut s = open();
    write_head(&mut s.writing, &serde_json::json!({"purpose": "ask"})).unwrap();
    assert_eq!(read_head::<Reply>(&mut s.reading).unwrap(), Reply::Go);
    s.writing.write_all(&[7; 5000]).unwrap();
    s.reading.until(Some(Instant::now() + SOON));
    assert!(s.reading.read(&mut [0]).is_err());
    // 根本不是 TLS
    let mut bare = r.stream();
    bare.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let mut rest = vec![];
    let _ = bare.read_to_end(&mut rest);
    assert!(r.done().is_empty());
    assert_eq!(r.peer.ask("/echo", b"ok").unwrap().body, b"ok");
    // 更新的版本才有的回绝原因
    assert_eq!(
        serde_json::from_str::<Reply>(r#"{"refused":"moon"}"#).unwrap(),
        Reply::Refused(Refusal::Other)
    );
}

/// 陌生人连上来不说话，占不满认得的设备的位子，一会儿也就断开。
#[test]
fn silent_strangers_run_out_of_time() {
    let r = Room::new();
    let silent: Vec<_> = (0..12).map(|_| r.stream()).collect();
    let t = Instant::now();
    assert_eq!(r.peer.ask("/echo", b"ok").unwrap().body, b"ok");
    assert!(t.elapsed() < Duration::from_secs(5));
    for mut s in silent {
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        assert_eq!(s.read(&mut [0]).unwrap_or(0), 0);
    }
}

/// 两边同时各发 50 MB，一边慢慢读；另一条流上的一问一答仍然很快。
#[test]
fn both_ways_at_once_and_small_ones_stay_quick() {
    const ALL: usize = 50 << 20;
    let r = Room::new();
    let (it, me) = (identity(), identity());
    let (x, y) = UnixStream::pair().unwrap();
    let to = it.key();
    let far = std::thread::spawn(move || secure::accept(y, &it, SOON).unwrap());
    let near = secure::connect(x, &me, to, SOON).unwrap();
    let far = far.join().unwrap();
    let send = |mut w: secure::Writing| {
        std::thread::spawn(move || {
            let part: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
            for _ in 0..ALL >> 20 {
                w.write_all(&part).unwrap();
            }
            w.finish().unwrap();
        })
    };
    let read = |mut from: secure::Reading, pause: Duration| {
        std::thread::spawn(move || {
            let (mut all, mut buf) = (0, vec![0; 1 << 20]);
            loop {
                // 每一兆都核对，次序和内容都不能错
                let mut n = 0;
                while n < buf.len() {
                    match from.read(&mut buf[n..]).unwrap() {
                        0 => return all,
                        m => n += m,
                    }
                }
                assert!(buf.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
                all += n;
                std::thread::sleep(pause);
            }
        })
    };
    let done = Arc::new(AtomicUsize::new(0));
    let threads = [send(near.writing), send(far.writing)];
    let readers = [
        read(near.reading, Duration::ZERO),
        read(far.reading, Duration::from_millis(20)),
    ];
    let (mut worst, mut asked) = (Duration::ZERO, 0);
    let d = done.clone();
    let all = std::thread::spawn(move || {
        for t in threads {
            t.join().unwrap();
        }
        let read = readers.map(|t| t.join().unwrap());
        d.store(1, Ordering::SeqCst);
        read
    });
    while done.load(Ordering::SeqCst) == 0 {
        let t = Instant::now();
        r.peer.ask("/echo", b"quick").unwrap();
        worst = worst.max(t.elapsed());
        asked += 1;
    }
    assert_eq!(all.join().unwrap(), [ALL, ALL]);
    assert!(
        asked > 10 && worst < Duration::from_secs(1),
        "{asked} {worst:?}"
    );
}

/// 一边一直等着读，另一边不说话：这时仍然写得出去。
#[test]
fn waiting_to_read_does_not_stop_writing() {
    let (near, far) = pair();
    let mut reading = near.reading;
    let waiting = std::thread::spawn(move || {
        let mut one = [0];
        reading.read(&mut one).map(|n| (n, one[0]))
    });
    std::thread::sleep(Duration::from_millis(100));
    let (mut to, mut far_in, mut far_out) = (near.writing, far.reading, far.writing);
    for i in 0..5 {
        to.write_all(&[i]).unwrap();
        let mut one = [0];
        far_in.until(Some(Instant::now() + SOON));
        far_in.read_exact(&mut one).unwrap();
        assert_eq!(one, [i]);
    }
    far_out.write_all(b"!").unwrap();
    assert_eq!(waiting.join().unwrap().unwrap(), (1, b'!'));
}

/// 一边先说完，另一边还能接着说完；没说完就断的分得出来。
#[test]
fn one_side_finishes_first() {
    let (near, mut far) = pair();
    let mut near_in = near.reading;
    near.writing.finish().unwrap();
    assert_eq!(far.reading.read(&mut [0; 9]).unwrap(), 0);
    let long = vec![5; 3 << 20];
    let sending = std::thread::spawn({
        let long = long.clone();
        move || {
            far.writing.write_all(&long).unwrap();
            far.writing.finish().unwrap();
            far.reading
        }
    });
    let mut all = vec![];
    near_in.read_to_end(&mut all).unwrap();
    assert_eq!(all, long);
    drop(sending.join().unwrap());

    // 只丢掉不说完
    let (near, mut far) = pair();
    let mut writing = near.writing;
    writing.write_all(b"half").unwrap();
    drop(writing);
    let mut all = vec![];
    let e = far.reading.read_to_end(&mut all).unwrap_err();
    assert_eq!(
        (e.kind(), &all[..]),
        (std::io::ErrorKind::UnexpectedEof, &b"half"[..])
    );
}

/// 经过网络时改一个字节：读的一方报错，不会拿到改过的内容。
#[test]
fn a_changed_byte_is_noticed() {
    let (a, b) = (identity(), identity());
    let (x, middle_x) = UnixStream::pair().unwrap();
    let (middle_y, y) = UnixStream::pair().unwrap();
    let to = b.key();
    let changing = Arc::new(AtomicUsize::new(0));
    for (from, onto, at) in [
        (
            middle_x.try_clone().unwrap(),
            middle_y.try_clone().unwrap(),
            true,
        ),
        (middle_y, middle_x, false),
    ] {
        let changing = changing.clone();
        std::thread::spawn(move || {
            let (mut from, mut onto, mut buf) = (from, onto, [0; 4096]);
            while let Ok(n @ 1..) = from.read(&mut buf) {
                if at && changing.load(Ordering::SeqCst) == 1 {
                    buf[n - 1] ^= 1;
                }
                if onto.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        });
    }
    let far = std::thread::spawn(move || secure::accept(y, &b, SOON).unwrap());
    let mut near = secure::connect(x, &a, to, SOON).unwrap();
    let mut far = far.join().unwrap();
    near.writing.write_all(b"fine").unwrap();
    let mut buf = [0; 4];
    far.reading.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"fine");
    changing.store(1, Ordering::SeqCst);
    near.writing.write_all(b"evil").unwrap();
    let e = far.reading.read(&mut buf).unwrap_err();
    assert!(e.to_string().contains("decrypt"), "{e}");
}

#[test]
fn keys_are_written_as_hex_and_read_strictly() {
    let key = DeviceKey([0xab; 32]);
    let json = serde_json::to_string(&key).unwrap();
    assert_eq!(json, format!("\"{}\"", "ab".repeat(32)));
    assert_eq!(serde_json::from_str::<DeviceKey>(&json).unwrap(), key);
    for bad in ["ab", &"zz".repeat(32), &"字".repeat(32), &"ab".repeat(33)] {
        assert!(bad.parse::<DeviceKey>().is_err(), "{bad}");
    }
    let (private, me) = Identity::generate().unwrap();
    assert_eq!(Identity::load(&private).unwrap().key(), me.key());
    assert!(Identity::load(&private[1..]).is_err());
}

/// 对方不收了：这一边写不出去，不会一直等；对方还在说的照样读得到。
#[test]
fn stops_writing_to_one_who_no_longer_reads() {
    let (near, far) = pair();
    let mut far_out = far.writing;
    far_out.write_all(b"enough").unwrap();
    far_out.finish().unwrap();
    drop(far.reading);
    let mut writing = near.writing;
    writing.until(Some(Instant::now() + SOON));
    match writing.write_all(&vec![0; 8 << 20]) {
        Err(e) => assert_ne!(e.kind(), std::io::ErrorKind::TimedOut),
        // Mac 不告诉写的一头，写的都丢掉
        Ok(()) if cfg!(target_vendor = "apple") => {}
        Ok(()) => panic!("对方不收了，却都写完了"),
    }
    let (mut reading, mut all) = (near.reading, vec![]);
    reading.read_to_end(&mut all).unwrap();
    assert_eq!(all, b"enough");
}
