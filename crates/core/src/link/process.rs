//! 网络进程在核心这一侧：启动它、和它说话、它崩了重新启动。进程里面是 crates/link，用 iroh。
//!
//! 它不可信，也会听陌生人说话。它说的看不懂就杀掉重来；崩了也只是流都断开，应用照常运行。
//! 重新启动一次比一次等得久，连着崩太多次就停下，等换了网络或重新打开时再试。

use std::{
    collections::{HashMap, VecDeque},
    io::BufReader,
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Child, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    time::{Duration, Instant},
};

use super::{
    control::{self, FromNetwork, NetworkSeed, Start, ToNetwork},
    lock,
    network::{Address, Incoming, Network, NetworkKey, Relay, Route},
};
use crate::{helper::Helper, text::clip};

/// 隐藏子命令的名字。可执行文件的 main 要先检查它。
pub const HELPER: &str = "__link";

/// 一句话发不出去，就是它卡住了。
const STUCK: Duration = Duration::from_secs(5);
/// 除了连接本身的时限，再等它答复多久。
const GRACE: Duration = Duration::from_secs(3);
/// 接进来、还没有接好或上层还没有取走的，最多几条。
const WAITING: usize = 32;

pub struct Setup {
    pub helper: Helper,
    /// 网络私钥，可以换；不是设备私钥
    pub key: NetworkSeed,
    /// 最好用这个 UDP 端口，0 是随便
    pub port: u16,
    pub relays: Vec<Relay>,
    /// 启动以后多久要准备好
    pub ready: Duration,
    /// 崩了以后各等多久再启动，用完就停下
    pub waits: Vec<Duration>,
    /// 好好跑了这么久，就从头算
    pub steady: Duration,
}

impl Setup {
    pub fn new(helper: Helper, key: NetworkSeed) -> Self {
        Self {
            helper,
            key,
            port: 0,
            relays: vec![],
            ready: Duration::from_secs(20),
            waits: [1, 2, 5, 15, 60, 300, 900].map(Duration::from_secs).into(),
            steady: Duration::from_secs(600),
        }
    }
}

/// 用单独的进程实现的网络。丢掉就停。
pub struct Process(Arc<Shared>);

struct Shared {
    setup: Setup,
    now: Mutex<Now>,
    changed: Condvar,
}

#[derive(Default)]
struct Now {
    /// 对正在跑的那个说话用
    line: Option<Arc<Line>>,
    pid: Option<u32>,
    /// 准备好了才有
    address: Option<Address>,
    asked: HashMap<u64, Asked>,
    last: u64,
    incoming: VecDeque<Incoming>,
    /// 上次用的端口，重新启动时还用它
    port: u16,
    /// 为什么现在用不了
    trouble: String,
    /// 连着崩了太多次，不再自己启动
    gave_up: bool,
    /// 有新情况，不用等就再试
    nudged: bool,
    stopped: bool,
}

/// 说完一句再说下一句，两句不会混在一起。断开它不用等。
struct Line {
    to: UnixStream,
    turn: Mutex<()>,
}

impl Line {
    fn send(&self, message: &ToNetwork, fd: Option<&UnixStream>) -> Result<(), String> {
        let _turn = lock(&self.turn);
        control::send(&self.to, message, fd).map_err(|e| {
            // 可能只说了半句，后面的它都看不懂了：断开，由等着读它的线程重新启动
            let _ = self.to.shutdown(Shutdown::Both);
            format!("网络进程没有反应：{e}")
        })
    }
}

/// 问了、还没有答复的。流的那一头等答复了才在这里关：Mac 上刚交出去就关，那边会拿到坏的。
enum Asked {
    Open(
        mpsc::Sender<Result<(), String>>,
        #[allow(dead_code)] UnixStream,
    ),
    Take(#[allow(dead_code)] UnixStream),
    Route(mpsc::Sender<Option<Route>>),
}

/// 离开时一定杀掉。
struct Killed(Child);

impl Killed {
    /// 它是怎么停的。给它一点时间自己退出；没有退出的，离开时杀掉。
    fn how(&mut self) -> String {
        for _ in 0..20 {
            if let Ok(Some(how)) = self.0.try_wait() {
                return format!("：{how}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        String::new()
    }
}

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    pub fn start(setup: Setup) -> Self {
        let port = setup.port;
        let shared = Arc::new(Shared {
            setup,
            now: Mutex::new(Now {
                port,
                trouble: "网络还没有准备好".into(),
                ..Now::default()
            }),
            changed: Condvar::new(),
        });
        // 要一直由这一个线程启动它：线程结束时，系统会把它启动的进程一起结束
        let s = shared.clone();
        std::thread::spawn(move || s.keep_running());
        Self(shared)
    }

    /// 正在跑的那个进程的号，给试验和测试用。
    pub fn pid(&self) -> Option<u32> {
        lock(&self.0.now).pid
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn wait<'a>(&self, now: MutexGuard<'a, Now>, until: Instant) -> MutexGuard<'a, Now> {
        let left = until.saturating_duration_since(Instant::now());
        let r = self.changed.wait_timeout(now, left);
        r.unwrap_or_else(PoisonError::into_inner).0
    }

    /// 一直到不用了为止。
    fn keep_running(&self) {
        let mut waits = self.setup.waits.iter();
        loop {
            let since = Instant::now();
            let why = self.run();
            if since.elapsed() >= self.setup.steady {
                waits = self.setup.waits.iter();
            }
            let mut now = lock(&self.now);
            // 等答复的会知道它停了；流的那一头也都断了
            (now.line, now.pid, now.address) = (None, None, None);
            now.asked.clear();
            if now.stopped {
                return self.changed.notify_all();
            }
            now.trouble = clip(&why, 500);
            let until = waits.next().map(|w| Instant::now() + *w);
            now.gave_up = until.is_none();
            self.changed.notify_all();
            while !now.stopped && !now.nudged && until.is_none_or(|t| Instant::now() < t) {
                let far = Instant::now() + Duration::from_secs(3600);
                now = self.wait(now, until.unwrap_or(far));
            }
            if now.stopped {
                return;
            }
            if std::mem::take(&mut now.nudged) {
                waits = self.setup.waits.iter();
            }
            now.gave_up = false;
        }
    }

    /// 启动一个，听到它停了为止，返回原因。
    fn run(&self) -> String {
        let fail = |e: std::io::Error| format!("网络进程启动不了：{e}");
        let started = (|| {
            let (ours, theirs) = UnixStream::pair()?;
            let child = self
                .setup
                .helper
                .command()?
                .arg(HELPER)
                .env_clear()
                .current_dir("/")
                .stdin(Stdio::from(OwnedFd::from(theirs)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                // 终端里的 Ctrl-C 不直接打断它，由我们决定
                .process_group(0)
                .spawn()?;
            let child = Killed(child);
            ours.set_write_timeout(Some(STUCK))?;
            ours.set_read_timeout(Some(self.setup.ready))?;
            Ok((child, ours.try_clone()?, ours))
        })();
        let (mut child, to, ours) = match started {
            Ok(x) => x,
            Err(e) => return fail(e),
        };
        {
            let mut now = lock(&self.now);
            if now.stopped {
                return String::new();
            }
            let start = Start {
                key: self.setup.key,
                port: now.port,
                relays: self.setup.relays.clone(),
            };
            if let Err(e) = control::send(&to, &ToNetwork::Start(start), None) {
                return fail(e);
            }
            let turn = Mutex::default();
            now.line = Some(Arc::new(Line { to, turn }));
            now.pid = Some(child.0.id());
        }
        let mut from = BufReader::new(ours);
        loop {
            match control::hear(&mut from) {
                Ok(FromNetwork::Broken(why)) => return why,
                Ok(m) => {
                    if self.heard(m) {
                        let _ = from.get_ref().set_read_timeout(None);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return format!("网络进程停了{}", child.how());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    return "网络进程一直没有准备好".into();
                }
                Err(e) => return format!("网络进程说的看不懂：{e}"),
            }
        }
    }

    /// 它说了一句。返回真是刚准备好。
    fn heard(&self, m: FromNetwork) -> bool {
        let mut now = lock(&self.now);
        match m {
            FromNetwork::Address { address, port } => {
                now.port = port;
                self.changed.notify_all();
                return now.address.replace(address).is_none();
            }
            FromNetwork::Open { id } => {
                if let Some(Asked::Open(done, _)) = now.asked.remove(&id) {
                    let _ = done.send(Ok(()));
                }
            }
            FromNetwork::Failed { id, reason } => {
                if let Some(Asked::Open(done, _)) = now.asked.remove(&id) {
                    let _ = done.send(Err(clip(&reason, 300)));
                }
            }
            FromNetwork::Route { id, route } => {
                if let Some(Asked::Route(done)) = now.asked.remove(&id) {
                    let _ = done.send(route);
                }
            }
            FromNetwork::Incoming { incoming, from } => {
                drop(now);
                self.take(incoming, from);
            }
            FromNetwork::Broken(_) => {}
        }
        false
    }

    /// 接下它说的那一条，等上层来取。
    fn take(&self, incoming: u64, from: NetworkKey) {
        // 它一直说有人连来、又不接着往下做，也占不满我们的 fd
        let waiting = {
            let now = lock(&self.now);
            let taking = now.asked.values().filter(|a| matches!(a, Asked::Take(_)));
            taking.count() + now.incoming.len()
        };
        let pair = UnixStream::pair().ok().filter(|_| waiting < WAITING);
        let Some((ours, theirs)) = pair else {
            return self.tell(&ToNetwork::Refuse { incoming });
        };
        let hand = theirs.try_clone();
        let sent = hand.map_err(|e| e.to_string()).and_then(|hand| {
            let take = |id| ToNetwork::Take { id, incoming };
            self.say(take, Asked::Take(theirs), Some(&hand))
        });
        if sent.is_ok() {
            let stream = ours;
            let mut now = lock(&self.now);
            now.incoming.push_back(Incoming { from, stream });
            self.changed.notify_all();
        }
    }

    /// 说一句要答复的。
    fn say(
        &self,
        message: impl FnOnce(u64) -> ToNetwork,
        asked: Asked,
        fd: Option<&UnixStream>,
    ) -> Result<u64, String> {
        let (line, id) = {
            let mut now = lock(&self.now);
            let line = now.line.clone().ok_or(now.trouble.clone())?;
            now.last += 1;
            let id = now.last;
            now.asked.insert(id, asked);
            (line, id)
        };
        line.send(&message(id), fd)?;
        Ok(id)
    }

    /// 说一句不用答复的。它不在就算了。
    fn tell(&self, message: &ToNetwork) {
        let line = lock(&self.now).line.clone();
        if let Some(line) = line {
            let _ = line.send(message, None);
        }
    }

    /// 等到准备好。
    fn ready(&self, within: Duration) -> Result<Address, String> {
        let until = Instant::now() + within;
        let mut now = lock(&self.now);
        loop {
            if let Some(a) = &now.address {
                return Ok(a.clone());
            }
            if now.stopped || now.gave_up || Instant::now() >= until {
                return Err(now.trouble.clone());
            }
            now = self.wait(now, until);
        }
    }
}

impl Network for Process {
    fn address(&self) -> Result<Address, String> {
        self.0.ready(self.0.setup.ready)
    }

    fn connect(&self, to: &Address, within: Duration) -> Result<UnixStream, String> {
        let start = Instant::now();
        self.0.ready(within)?;
        let left = within.saturating_sub(start.elapsed());
        let e = |e: std::io::Error| format!("开不了新的流：{e}");
        let (ours, theirs) = UnixStream::pair().map_err(e)?;
        let hand = theirs.try_clone().map_err(e)?;
        let (done, answer) = mpsc::channel();
        let connect = |id| ToNetwork::Connect {
            id,
            to: to.clone(),
            seconds: left.as_secs().max(1),
        };
        let id = (self.0).say(connect, Asked::Open(done, theirs), Some(&hand))?;
        drop(hand);
        match answer.recv_timeout(left + GRACE) {
            Ok(r) => r.map(|()| ours),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("网络进程停了".into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.0.now).asked.remove(&id);
                Err("网络进程没有答复".into())
            }
        }
    }

    fn accept(&self) -> Result<Incoming, String> {
        let mut now = lock(&self.0.now);
        loop {
            if now.stopped {
                return Err(now.trouble.clone());
            }
            if let Some(i) = now.incoming.pop_front() {
                return Ok(i);
            }
            now = self
                .0
                .changed
                .wait(now)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn moved(&self) {
        let mut now = lock(&self.0.now);
        if now.line.is_none() {
            now.nudged = true;
            return self.0.changed.notify_all();
        }
        drop(now);
        self.0.tell(&ToNetwork::Moved);
    }

    fn route(&self, to: &NetworkKey) -> Option<Route> {
        let (done, answer) = mpsc::channel();
        let route = |id| ToNetwork::Route { id, key: *to };
        let id = self.0.say(route, Asked::Route(done), None).ok()?;
        let route = answer.recv_timeout(GRACE);
        lock(&self.0.now).asked.remove(&id);
        route.ok()?
    }

    /// 进程一停，它手里的流都断。
    fn stop(&self) {
        let mut now = lock(&self.0.now);
        now.stopped = true;
        now.address = None;
        now.trouble = "网络停了".into();
        // 等着读它的线程马上醒来
        if let Some(line) = now.line.take() {
            let _ = line.to.shutdown(Shutdown::Both);
        }
        self.0.changed.notify_all();
    }

    fn port(&self) -> Option<u16> {
        let now = lock(&self.0.now);
        now.address.as_ref().map(|_| now.port)
    }

    fn trouble(&self) -> Option<String> {
        let now = lock(&self.0.now);
        // 刚启动还没有准备好的不算
        (now.address.is_none() && (now.gave_up || now.line.is_none())).then(|| now.trouble.clone())
    }
}
