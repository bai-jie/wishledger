//! A 的一侧：打开以后在 127.0.0.1 听一个端口，来一条连接就开一条到那台设备的流。
//!
//! 打开着不等于连着：那台不在线、收回了，来连的那一条马上断开，原因留在 `trouble`。
//! 关掉时正开着的也断。重新启动后都是关着的。

use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::unix::net::UnixStream,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, params};
use rustix::event::{PollFd, PollFlags, poll};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    own, owner,
    pipe::{Live, Traffic, pipe},
    read, refer,
    wire::{AllGiven, Answer, Given, PATH},
};
use crate::{
    approver::{Decision, Verdict},
    auto_allowed::probe,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    devices::{Device, DeviceKey, tidy_name},
    ledger::DbResult,
    link::{
        ask::Unanswered,
        listen::Seat,
        purpose::{Purpose, Refusal, read_head},
        secure::Secure,
    },
    linking::LinkState,
    types::Resource,
};

/// 一个打开的端口同时有几条连接；和 B 那边一样。
const PER_PORT: usize = 64;
/// 同时打开几个。
const MOST: usize = 50;
/// 一个端口同时有几条在等那边连好。一台设备一共同时新开几条，由 `link/ask.rs` 管。
const DIALING: usize = 8;
/// 这么久没有连接就自己关掉。
const IDLE: Duration = Duration::from_secs(8 * 3600);
/// 那边查单子、解析、连过去，最多等多久。
const REACHING: Duration = Duration::from_secs(40);
/// 看有哪些时，最多等各台回答多久；只问一台时；用户点了打开时。
pub(super) const LOOKING: Duration = Duration::from_secs(2);
const ASKING: Duration = Duration::from_secs(10);
const OPENING: Duration = Duration::from_secs(25);
/// 本地端口从原来的加这么多开始找，找几个。
const ADD: u32 = 10_000;
const NUMBERS: u32 = 200;

/// 别的设备给了这一台用的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DevicePorts {
    pub device: DeviceKey,
    pub name: String,
    /// 互联没有开着时没有
    pub state: Option<LinkState>,
    /// 为什么不知道它给了哪些；知道的没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<String>,
    /// 不在线的是上次问到的
    pub ports: Vec<RemotePort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemotePort {
    pub id: String,
    /// 那台设备起的名字，不可信；去掉了看不见的字
    pub name: String,
    /// 那边原来的端口
    pub port: u16,
    /// 就在那台设备上；否则是它局域网里的另一台
    pub here: bool,
    /// 打开着才有
    pub open: Option<OpenPort>,
}

/// 打开着的一个。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OpenPort {
    /// 填进要连的程序里的地址，如 `127.0.0.1:18080`
    pub address: String,
    pub port: u16,
    pub connections: usize,
    /// 经过了多少字节
    pub sent: u64,
    pub received: u64,
    /// 是哪个应用打开的；用户自己打开的没有
    pub app: Option<String>,
    /// 上一次没有连上、中途断了的原因；之后连上了就没有
    pub trouble: Option<String>,
}

#[derive(Default)]
pub(super) struct Openings {
    all: Mutex<Vec<Arc<Opened>>>,
    /// 开、关一次一个
    turn: Mutex<()>,
    /// 上次问到的
    lists: Mutex<HashMap<DeviceKey, Result<Vec<Given>, String>>>,
}

struct Opened {
    device: DeviceKey,
    id: String,
    /// 打开时那边给的样子：收回以后还要显示得出来，好让人关掉
    given: Given,
    at: SocketAddr,
    app: Option<String>,
    closed: AtomicBool,
    /// 丢掉它，听着的线程就醒来退出
    wake: Mutex<Option<UnixStream>>,
    listening: Mutex<Option<JoinHandle<()>>>,
    seats: Arc<AtomicUsize>,
    lives: Mutex<Vec<Arc<Live>>>,
    traffic: Traffic,
    trouble: Mutex<Option<String>>,
    /// 从什么时候起一条连接也没有
    quiet: Mutex<Instant>,
    dialing: Turns,
}

/// 最多几个同时做，多的等。
#[derive(Default)]
struct Turns(Mutex<usize>, Condvar);

struct Turn<'a>(&'a Turns);

impl Turns {
    fn take(&self) -> Turn<'_> {
        let busy = lock(&self.0);
        let wait = self.1.wait_while(busy, |n| *n >= DIALING);
        *wait.unwrap_or_else(PoisonError::into_inner) += 1;
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *lock(&self.0.0) -= 1;
        self.0.1.notify_one();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
fn not_ready(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, m)
}

impl Opened {
    fn now(&self) -> OpenPort {
        OpenPort {
            address: self.at.to_string(),
            port: self.at.port(),
            connections: lock(&self.lives).len(),
            sent: self.traffic.sent.load(Ordering::Relaxed),
            received: self.traffic.received.load(Ordering::Relaxed),
            app: self.app.clone(),
            trouble: lock(&self.trouble).clone(),
        }
    }

    fn say(&self, trouble: Option<String>) {
        *lock(&self.trouble) = trouble;
    }

    fn is_idle(&self, since: Duration) -> bool {
        self.seats.load(Ordering::SeqCst) == 0 && lock(&self.quiet).elapsed() > since
    }

    /// 不再听，正开着的都断开。返回时端口已经让出来了。
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        lock(&self.wake).take();
        if let Some(t) = lock(&self.listening).take() {
            let _ = t.join();
        }
        lock(&self.lives).iter().for_each(|l| l.cut());
    }

    fn listen(self: &Arc<Self>, core: &Weak<Core>, listener: &TcpListener, woken: &UnixStream) {
        loop {
            let mut fds = [
                PollFd::new(listener, PollFlags::IN),
                PollFd::new(woken, PollFlags::IN),
            ];
            let polled = poll(&mut fds, None);
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            let (Ok(_), Ok((tcp, client))) = (polled, listener.accept()) else {
                // 没有人来，或一时没有文件句柄了
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let Some(seat) = Seat::take(&self.seats, PER_PORT) else {
                self.say(Some(format!("同时最多 {PER_PORT} 条连接")));
                continue;
            };
            let (me, core) = (self.clone(), core.clone());
            std::thread::spawn(move || {
                let _seat = seat;
                me.serve(&core, &tcp, client);
                *lock(&me.quiet) = Instant::now();
            });
        }
    }

    /// 本机来的一条，从头到完。
    fn serve(&self, core: &Weak<Core>, tcp: &TcpStream, client: SocketAddr) {
        if !owner::is_ours(client, self.at) {
            self.say(Some(
                "有一个程序来连，看不出是你自己运行的，没有让它连".into(),
            ));
            return;
        }
        let Some(core) = core.upgrade() else { return };
        // 有的系统上，接进来的跟着听的那个一样不等
        let _ = tcp.set_nonblocking(false);
        let turn = self.dialing.take();
        let started = self.reach(&core);
        let network = core.streams.network();
        let me = Arc::downgrade(&core);
        drop((turn, core));
        let (s, live) = match started {
            Ok(x) => x,
            Err(why) => return self.say(Some(why)),
        };
        // 先登记再看关了没有：刚好在这时关掉的，不是在这里发现，就是被它断开
        lock(&self.lives).push(live.clone());
        if live.hold(tcp).is_ok() && !self.closed.load(Ordering::SeqCst) {
            self.say(None);
            pipe(s, tcp, &live, &self.traffic);
            let changed = || (me.upgrade()).is_some_and(|c| c.streams.network() != network);
            if live.is_cut() && !self.closed.load(Ordering::SeqCst) && changed() {
                self.say(Some(
                    "这台设备重新打开了网络，开着的连接断了，再连一次就行".into(),
                ));
            }
        }
        lock(&self.lives).retain(|l| !Arc::ptr_eq(l, &live));
    }

    /// 到那台设备，等它说连好了。
    fn reach(&self, core: &Core) -> Result<(Secure, Arc<Live>), String> {
        let start = || -> Result<Secure, (String, bool)> {
            let line = core.link_to(&self.device).map_err(|why| (why, false))?;
            let port = self.id.clone();
            line.start(Purpose::Forward { port }).map_err(|e| {
                let refused = matches!(e, Unanswered::Refused(why) if why != Refusal::Busy);
                (e.why(), !refused)
            })
        };
        // 刚换了网络、那边正好很挤的，再试一次：还什么都没有传
        let mut s = start()
            .or_else(|(why, again)| {
                if !again {
                    return Err((why, false));
                }
                std::thread::sleep(Duration::from_millis(300));
                start()
            })
            .map_err(|(why, _)| why)?;
        s.until(Some(Instant::now() + REACHING));
        let live = Arc::new(Live::new(&s));
        match read_head(&mut s.reading) {
            Ok(Answer::Connected) => Ok((s, live)),
            Ok(Answer::No(why)) => Err(why.to_string()),
            Err(_) => Err("和那台设备的连接断了".into()),
        }
    }
}

impl Core {
    /// 问那台设备给了这一台哪些。
    fn ask_ports(&self, device: &DeviceKey, within: Duration) -> Result<Vec<Given>, String> {
        let limit = Instant::now() + within;
        let line = self.link_to(device)?;
        let answer = loop {
            if line.now().up {
                break line.ask(PATH, b"");
            }
            match line.reach(PATH, b"") {
                Some(a) => break a,
                // 别处正在试着连
                None if Instant::now() > limit => return Err("还没有连上那台设备".into()),
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        let answer = answer.map_err(|e| e.why())?;
        let old = "那台设备的 wishledger 太旧，还不会转发端口";
        if answer.status != 200 {
            return Err(old.into());
        }
        let all: AllGiven = serde_json::from_slice(&answer.body).map_err(|_| old)?;
        let mut all = all.ports;
        all.truncate(MOST);
        all.retain(|p| p.port > 0 && p.id.len() <= 64);
        for p in &mut all {
            p.name = tidy_name(&p.name);
        }
        Ok(all)
    }

    fn learn_ports(&self, device: &DeviceKey, within: Duration) -> Result<Vec<Given>, String> {
        let asked = self.ask_ports(device, within);
        let mut lists = lock(&self.ports.open.lists);
        // 没有问到的，上次的还留着给人看
        if asked.is_ok() || !lists.contains_key(device) {
            lists.insert(*device, asked.clone());
        }
        asked
    }

    /// 各台设备给了哪些，打开着哪些。不在线的不多等。
    pub(crate) fn ports_there(&self, wait: Duration) -> DbResult<Vec<DevicePorts>> {
        let all = self.devices()?;
        let limit = Instant::now() + wait;
        let mut asking = vec![];
        for d in &all {
            let Ok(line) = self.link_to(&d.key) else {
                continue;
            };
            let state = LinkState::of(&line);
            match state {
                LinkState::Up { .. } | LinkState::Connecting => {
                    if let Some(me) = self.me.upgrade() {
                        let key = d.key;
                        asking.push(std::thread::spawn(move || {
                            let _ = me.learn_ports(&key, LOOKING);
                        }));
                    }
                }
                // 在后台再试，下一次来看就知道
                _ => self.greet_soon(&d.key),
            }
        }
        while asking.iter().any(|t| !t.is_finished()) && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(all.iter().map(|d| self.ports_on(d)).collect())
    }

    fn ports_on(&self, d: &Device) -> DevicePorts {
        let line = self.link_to(&d.key);
        let list = lock(&self.ports.open.lists).get(&d.key).cloned();
        let (list, asked) = match list {
            Some(Ok(list)) => (list, None),
            Some(Err(why)) => (vec![], Some(why)),
            None => (vec![], None),
        };
        let mut opened = lock(&self.ports.open.all).clone();
        opened.retain(|o| o.device == d.key);
        let mut list = list;
        for o in &opened {
            if list.iter().all(|p| p.id != o.id) {
                list.push(o.given.clone());
            }
        }
        let ports = list.into_iter().map(|p| RemotePort {
            open: (opened.iter()).find(|o| o.id == p.id).map(|o| o.now()),
            id: p.id,
            name: p.name,
            port: p.port,
            here: p.here,
        });
        DevicePorts {
            device: d.key,
            name: d.name.clone(),
            state: line.as_ref().ok().map(|l| LinkState::of(l)),
            trouble: line.err().or(asked),
            ports: ports.collect(),
        }
    }

    /// 打开一个，返回要填的地址。已经打开着就还是那一个。
    pub(crate) fn open_port(
        &self,
        device: &DeviceKey,
        id: &str,
        app: Option<&str>,
    ) -> CommandResult<OpenPort> {
        if self.device(device)?.is_none() {
            let m = "不认得这台设备，可能已经移除";
            return Err(CommandError::new(CommandErrorCode::NotFound, m));
        }
        // 问的时候不占着：那台可能很久才回答
        if self.opened(device, id).is_none() {
            let all = self.learn_ports(device, OPENING).map_err(not_ready)?;
            let Some(given) = all.into_iter().find(|p| p.id == id) else {
                return Err(not_ready(super::wire::Why::NotGiven.to_string()));
            };
            let _turn = lock(&self.ports.open.turn);
            if self.opened(device, id).is_none() {
                self.listen_for(device, &given, app)?;
            }
        }
        (self.opened(device, id).map(|o| o.now())).ok_or_else(|| not_ready("刚打开又关掉了"))
    }

    fn opened(&self, device: &DeviceKey, id: &str) -> Option<Arc<Opened>> {
        let all = lock(&self.ports.open.all);
        (all.iter().find(|o| o.device == *device && o.id == id)).cloned()
    }

    fn listen_for(&self, device: &DeviceKey, p: &Given, app: Option<&str>) -> CommandResult<()> {
        if lock(&self.ports.open.all).len() >= MOST {
            return Err(not_ready(format!("最多同时打开 {MOST} 个，先关掉不用的")));
        }
        let failed = |e: io::Error| not_ready(format!("这台设备上打不开端口：{e}"));
        let listener = self.bind_number(device, p)?;
        let at = listener.local_addr().map_err(failed)?;
        let (wake, woken) = UnixStream::pair().map_err(failed)?;
        listener.set_nonblocking(true).map_err(failed)?;
        let o = Arc::new(Opened {
            device: *device,
            id: p.id.clone(),
            given: p.clone(),
            at,
            app: app.map(Into::into),
            closed: AtomicBool::new(false),
            wake: Mutex::new(Some(wake)),
            listening: Mutex::default(),
            seats: Arc::default(),
            lives: Mutex::default(),
            traffic: Traffic::default(),
            trouble: Mutex::default(),
            quiet: Mutex::new(Instant::now()),
            dialing: Turns::default(),
        });
        let (me, core) = (o.clone(), self.me.clone());
        let t = std::thread::spawn(move || {
            me.listen(&core, &listener, &woken);
            drop(listener);
        });
        *lock(&o.listening) = Some(t);
        lock(&self.ports.open.all).push(o);
        Ok(())
    }

    /// 上次用的那个数字；没有用过、被占了就从原来的加一万起往后找。用了哪个就记下。
    fn bind_number(&self, device: &DeviceKey, p: &Given) -> CommandResult<own::Listening> {
        let key = device.to_string();
        let (last, others) = self.store.tx(|tx| {
            let last: Option<u16> = tx
                .prepare_cached("SELECT number FROM port_numbers WHERE device = ?1 AND port = ?2")?
                .query_row([&key, &p.id], |r| r.get(0))
                .optional()?;
            let others: Vec<u16> = tx
                .prepare_cached(
                    "SELECT number FROM port_numbers WHERE NOT (device = ?1 AND port = ?2)",
                )?
                .query_map([&key, &p.id], |r| r.get(0))?
                .collect::<DbResult<_>>()?;
            Ok((last, others))
        })?;
        let first = match u32::from(p.port) + ADD {
            n if n + NUMBERS <= u32::from(u16::MAX) => n,
            _ => ADD + u32::from(p.port) % ADD,
        };
        let next = (first..first + NUMBERS).filter_map(|n| u16::try_from(n).ok());
        let next = next.filter(|n| !others.contains(n) && Some(*n) != last);
        for n in last.into_iter().chain(next) {
            // 自己在听的，换了别的本机地址也不去挤
            if own::is(n) || own::is_taken(n) {
                continue;
            }
            let Ok(l) = own::listen(Ipv4Addr::LOCALHOST, n) else {
                continue;
            };
            if Some(n) != last {
                self.store.tx(|tx| {
                    tx.execute(
                        "INSERT OR REPLACE INTO port_numbers(device, port, number) VALUES(?1, ?2, ?3)",
                        params![key, p.id, n],
                    )
                })?;
            }
            return Ok(l);
        }
        Err(not_ready("这台设备上找不到空着的端口"))
    }

    /// 关掉，正开着的连接也断开。没有打开着也算关了。
    pub(crate) fn close_port(&self, device: &DeviceKey, id: &str) {
        self.close_ports(|o| o.device == *device && o.id == id);
    }

    /// 要退出了。
    pub(crate) fn close_all_ports(&self) {
        self.close_ports(|_| true);
    }

    /// 移除了一台设备：连到它的都关掉。
    pub(crate) fn forget_ports(&self, device: &DeviceKey) {
        self.close_ports(|o| o.device == *device);
        lock(&self.ports.open.lists).remove(device);
    }

    fn close_ports(&self, those: impl Fn(&Opened) -> bool) {
        let _turn = lock(&self.ports.open.turn);
        let closing: Vec<_> = {
            let mut all = lock(&self.ports.open.all);
            let (closing, left) = all.drain(..).partition(|o| those(o));
            *all = left;
            closing
        };
        closing.iter().for_each(|o| o.close());
    }

    /// 有打开着的，正有连接，或 `within` 以内用过、刚打开。
    pub(crate) fn ports_in_use(&self, within: Duration) -> bool {
        lock(&self.ports.open.all)
            .iter()
            .any(|o| !o.is_idle(within))
    }

    /// 上次问到的那一条叫什么；没有问过就去问。
    fn told_port(&self, device: &DeviceKey, id: &str) -> Result<(Device, Given), String> {
        let d = self.device(device).map_err(|e| e.to_string())?;
        let d = d.ok_or("不认得这台设备，可能已经移除")?;
        let find = |all: Vec<Given>| all.into_iter().find(|p| p.id == id);
        let known = match lock(&self.ports.open.lists).get(device) {
            Some(Ok(all)) => find(all.clone()),
            _ => None,
        };
        let given = match known {
            Some(p) => Some(p),
            // 刚加的，上次还没有
            None => find(self.learn_ports(device, ASKING)?),
        };
        let given = given.ok_or_else(|| super::wire::Why::NotGiven.to_string())?;
        Ok((d, given))
    }

    /// 应用写的、用户选的一个，换成带着现在的名字的写法。
    pub(crate) fn named_port(&self, port: &str) -> Result<String, String> {
        let (device, id) = read(port).ok_or("不是选好的端口，要从别的设备给的里面选")?;
        let (d, p) = self.told_port(&device, id)?;
        Ok(refer(&device, id, &d.name, &p.name))
    }

    /// 应用打开的，现在不许了：停用、卸载、换了版本、收紧了权限。
    fn may_not_open(&self, app: &str, port: &str) -> bool {
        let Some(a) = self.load_enabled(app) else {
            return true;
        };
        let to = vec![Resource::Port(port.into())];
        let q = probe(&a, "port.open", Value::Null, to);
        // “每次问我”的，打开的时候已经问过
        !matches!(
            self.approver().check(&q),
            Ok(Verdict::Ask(_)) | Ok(Verdict::Final(Decision { allowed: true, .. }))
        )
    }

    /// 常驻进程每秒调用一次。
    pub(crate) fn tick_ports(&self) {
        let by_apps: Vec<_> = (lock(&self.ports.open.all).iter())
            .filter_map(|o| Some((o.app.clone()?, o.clone())))
            .collect();
        for (app, o) in by_apps {
            if self.may_not_open(&app, &refer(&o.device, &o.id, "", "")) {
                self.close_ports(|x| std::ptr::eq(x, &*o));
            }
        }
        if lock(&self.ports.open.all).iter().any(|o| o.is_idle(IDLE)) {
            self.close_ports(|o| o.is_idle(IDLE));
        }
    }
}
