use std::{
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::channel,
    },
    time::{Duration, Instant},
};

use super::{Desk, Room, identity, until};
use crate::link::{
    ask::Unanswered,
    fake::{Fake, Wires},
    links::{Line, Links},
    network::{Address, Incoming, Network, NetworkKey, Route},
    reopen::Patience,
    secure::DeviceKey,
};

/// 两台，都能换网络。
struct Two {
    r: Room,
    phone: Arc<Links>,
    /// 手机到电脑的线
    line: Arc<Line>,
    far: Arc<Links>,
    desk: Arc<Desk>,
}

const LONG: Patience = Patience {
    free: Duration::from_secs(20),
    most: Duration::from_secs(30),
};

impl Two {
    fn new() -> Self {
        let r = Room::new();
        let (it, net) = (identity(), r.wires.join(3));
        let desk = Arc::new(Desk {
            known: vec![r.me.key()].into(),
            done: Default::default(),
            wires: r.wires.clone(),
            streams: Arc::default(),
            hold: Default::default(),
            leaving: AtomicBool::new(false),
        });
        let far = Links::new(net.clone(), it.clone(), desk.streams.clone());
        far.listen(desk.clone());
        let phone = Links::new(r.phone.clone(), r.me.clone(), r.mine.clone());
        let line = add(&phone, it.key(), &*net);
        line.reach("/echo", b"").unwrap().unwrap();
        Self {
            r,
            phone,
            line,
            far,
            desk,
        }
    }
    fn wires(&self) -> &Arc<Wires> {
        &self.r.wires
    }
    fn did(&self, path: &str) -> usize {
        let done = self.desk.done.lock().unwrap();
        done.iter().filter(|(p, _)| p == path).count()
    }
    /// 换 `links` 的网络，它在网络上是第 `n` 台。返回换了几次。
    fn reopen(&self, links: &Links, n: u8, patience: Patience) -> bool {
        let start = || Ok(self.wires().join(n) as Arc<dyn Network>);
        links.reopen(patience, &|| true, start).unwrap()
    }
}

fn add(links: &Links, key: DeviceKey, net: &dyn Network) -> Arc<Line> {
    links.at(key, net.address().unwrap());
    links.to(&key).unwrap()
}

/// 正在问、正在答的都等到有了答复才换，两边哪一边要换都一样。等的时候别的照常问。
#[test]
fn what_is_being_asked_is_answered_first() {
    for far in [false, true] {
        let t = Two::new();
        let held = t.desk.hold.lock().unwrap();
        std::thread::scope(|s| {
            let slow = s.spawn(|| t.line.ask("/slow", b"1"));
            until("开始做", || t.did("/slow") == 1);
            let changing = s.spawn(|| match far {
                true => t.reopen(&t.far, 3, LONG),
                false => t.reopen(&t.phone, 1, LONG),
            });
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(t.line.ask("/echo", b"2").unwrap().body, b"2");
            assert!(!changing.is_finished() && !slow.is_finished());
            drop(held);
            assert_eq!(slow.join().unwrap().unwrap().body, b"1");
            assert!(changing.join().unwrap());
        });
        assert!(t.line.now().up);
        assert_eq!(t.line.ask("/echo", b"3").unwrap().body, b"3");
        assert_eq!((t.did("/slow"), t.did("/echo")), (1, 3));
    }
}

/// 一直没有答复的，到时限就不等了：那一问不知道做了没有，别的接着能问。
#[test]
fn it_does_not_wait_for_ever() {
    let patience = Patience {
        free: Duration::from_millis(200),
        most: Duration::from_secs(3),
    };
    let t = Two::new();
    let held = t.desk.hold.lock().unwrap();
    let mut unknown = 0;
    std::thread::scope(|s| {
        let slow = s.spawn(|| t.line.ask("/slow", b""));
        until("开始做", || t.did("/slow") == 1);
        let since = Instant::now();
        let changing = s.spawn(|| t.reopen(&t.far, 3, patience));
        // 在这以前问出去的，机器忙时可能到时限还没有答复，也会断
        until("不接新的了", || t.desk.streams.doors.now().is_none());
        // 先不接新的，换好了才做
        let mut r = t.line.ask("/echo", b"x");
        let a = loop {
            match r {
                Ok(a) => break a,
                // 停的那一刻正好在问的也断了：到了那边、还没有轮到的，换好以后可能照样做了
                Err(Unanswered::Unknown(_)) => unknown += 1,
                Err(Unanswered::NotDone(_)) => assert!(t.did("/echo") <= 1 + unknown),
                Err(e) => panic!("{e:?}"),
            }
            assert!(since.elapsed() < Duration::from_secs(60));
            // 断过了，要重新连
            r = t.line.reach("/echo", b"x").unwrap();
        };
        assert_eq!(a.body, b"x");
        assert!(since.elapsed() >= patience.most);
        assert!(changing.join().unwrap());
        let e = slow.join().unwrap().unwrap_err();
        assert!(matches!(e, Unanswered::Unknown(_)), "{e:?}");
        drop(held);
    });
    assert_eq!(t.did("/slow"), 1);
    assert!((2..=2 + unknown).contains(&t.did("/echo")));
}

/// 不用换了，就什么都没有动。
#[test]
fn it_can_be_called_off() {
    let still = AtomicBool::new(true);
    let patience = Patience {
        free: Duration::ZERO,
        ..LONG
    };
    let start = || -> Result<Arc<dyn Network>, String> { panic!("不该启动") };
    let t = Two::new();
    let held = t.desk.hold.lock().unwrap();
    std::thread::scope(|s| {
        let slow = s.spawn(|| t.line.ask("/slow", b"1"));
        until("开始做", || t.did("/slow") == 1);
        let changing = s.spawn(|| {
            let still = || still.load(Ordering::SeqCst);
            t.far.reopen(patience, &still, start)
        });
        std::thread::sleep(Duration::from_millis(100));
        still.store(false, Ordering::SeqCst);
        assert_eq!(changing.join().unwrap(), Ok(false));
        drop(held);
        assert_eq!(slow.join().unwrap().unwrap().body, b"1");
    });
    assert_eq!(t.line.ask("/echo", b"").unwrap().status, 200);
}

/// 要停的时候又有人来问的网络。
struct Late {
    it: Arc<Fake>,
    /// 都道别完了、还没有停的时候做
    late: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Network for Late {
    fn address(&self) -> Result<Address, String> {
        self.it.address()
    }
    fn connect(&self, to: &Address, within: Duration) -> Result<UnixStream, String> {
        self.it.connect(to, within)
    }
    fn accept(&self) -> Result<Incoming, String> {
        self.it.accept()
    }
    fn moved(&self) {}
    fn route(&self, _: &NetworkKey) -> Option<Route> {
        None
    }
    fn leave(&self) {
        let late = self.late.lock().unwrap().take();
        late.unwrap()();
    }
    fn stop(&self) {
        self.it.stop();
    }
    fn port(&self) -> Option<u16> {
        None
    }
    fn trouble(&self) -> Option<String> {
        None
    }
}

/// 道别完了、旧的网络还没有停时才来问的：也知道肯定没有做，换好了自己再问。
#[test]
fn a_question_that_comes_too_late_is_asked_again() {
    // 停在新的一条谈到一半的各个时候
    for n in 1..6 {
        let t = Two::new();
        let (say, answer) = channel();
        let (line, wires) = (t.line.clone(), t.wires().clone());
        let late = move || {
            wires.slow(Duration::from_millis(50));
            std::thread::spawn(move || say.send(line.ask("/echo", b"x")));
            std::thread::sleep(Duration::from_millis(50 * n + 25));
            wires.slow(Duration::ZERO);
        };
        let late = Mutex::new(Some(Box::new(late) as Box<dyn FnOnce() + Send>));
        let start = || {
            let it = t.wires().join(3);
            Ok(Arc::new(Late { it, late }) as Arc<dyn Network>)
        };
        assert_eq!(t.far.reopen(LONG, &|| true, start), Ok(true));
        assert_eq!(t.line.ask("/echo", b"").unwrap().status, 200);
        assert!(t.reopen(&t.far, 3, LONG));
        let a = answer.recv().unwrap();
        assert_eq!(a.map(|a| a.body), Ok(b"x".to_vec()), "{n}");
        assert_eq!(t.did("/echo"), 3);
    }
}

/// 一边不停地问，两边轮着换：每一问都有答复，都只做了一次。
#[test]
fn nothing_is_lost_or_done_twice_while_it_changes() {
    let t = Two::new();
    let (over, asked) = (AtomicBool::new(false), AtomicUsize::new(1));
    std::thread::scope(|s| {
        for n in 0..4 {
            let (t, over, asked) = (&t, &over, &asked);
            s.spawn(move || {
                let body = vec![n; if n == 0 { 60 << 10 } else { 10 }];
                while !over.load(Ordering::SeqCst) {
                    let a = t.line.ask("/echo", &body);
                    assert_eq!(a.map(|a| a.body == body), Ok(true));
                    asked.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
        for _ in 0..8 {
            for (who, n) in [(&t.far, 3), (&t.phone, 1)] {
                assert!(t.reopen(who, n, LONG));
                let before = asked.load(Ordering::SeqCst);
                until("又有了答复", || asked.load(Ordering::SeqCst) > before);
            }
        }
        over.store(true, Ordering::SeqCst);
    });
    assert!(asked.load(Ordering::SeqCst) > 16);
    assert_eq!(t.did("/echo"), asked.load(Ordering::SeqCst));
}
