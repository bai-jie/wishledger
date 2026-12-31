//! 网络进程在核心这一侧：和它说话，记着哪些流还没有接好。进程里面是 crates/link，用 iroh。
//!
//! 它不可信，也会听陌生人说话。启动它、它崩了怎么办由 keeper.rs 管：崩了也只是流都断开，应用照常运行。

use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, SocketAddr},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::mpsc,
    time::{Duration, Instant},
};

use super::{
    control::{FromNetwork, Known, NetworkSeed, Start, ToNetwork},
    keeper::{Heard, Keep, Keeper, Kept, Now, Role},
    network::{Address, CertificateSum, Helping, Incoming, Network, NetworkKey, Relay, Route},
};
use crate::{helper::Helper, text::clip};

/// 隐藏子命令的名字。可执行文件的 main 要先检查它。
pub const HELPER: &str = Net::COMMAND;

/// 除了连接本身的时限，再等它答复多久。
const GRACE: Duration = Duration::from_secs(3);
/// 要停了，等它把最后的送到，最多多久。比它自己的时限长一点。
const LEAVING: Duration = Duration::from_secs(2);
/// 接进来、还没有接好或上层还没有取走的，最多几条。
const WAITING: usize = 32;

pub struct Setup {
    pub keep: Keep,
    /// 网络私钥，可以换；不是设备私钥
    pub key: NetworkSeed,
    /// 最好用这个 UDP 端口，0 是随便
    pub port: u16,
    pub relays: Vec<Helping>,
    pub known: Known,
    /// 这台自己帮别的设备连接时，从外面看它在哪里
    pub outside: Vec<SocketAddr>,
}

impl Setup {
    pub fn new(helper: Helper, key: NetworkSeed) -> Self {
        Self {
            keep: Keep::new(helper),
            key,
            port: 0,
            relays: vec![],
            known: Known::default(),
            outside: vec![],
        }
    }
}

/// 用单独的进程实现的网络。丢掉就停。
pub struct Process(Keeper<Net>);

/// 每次启动都一样的。
struct Net {
    key: NetworkSeed,
    outside: Vec<SocketAddr>,
}

#[derive(Default)]
struct State {
    relays: Vec<Helping>,
    /// 准备好了才有
    address: Option<Address>,
    asked: HashMap<u64, Asked>,
    last: u64,
    incoming: VecDeque<Incoming>,
    /// 上次用的端口，重新启动时还用它
    port: u16,
    known: Known,
    /// 说了要停，它做完了
    left: bool,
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

impl Role for Net {
    const COMMAND: &'static str = "__link";
    const NAME: &'static str = "网络进程";
    type Say = ToNetwork;
    type Hear = FromNetwork;
    type State = State;

    fn first(&self, state: &State) -> ToNetwork {
        ToNetwork::Start(Start {
            key: self.key,
            port: state.port,
            relays: state.relays.clone(),
            known: state.known.clone(),
            outside: self.outside.clone(),
        })
    }

    fn heard(kept: &Kept<Self>, said: FromNetwork) -> Heard {
        let mut now = kept.now();
        let state = &mut now.state;
        match said {
            FromNetwork::Address { address, port } => {
                state.port = port;
                state.address = Some(address);
                return Heard::Ready;
            }
            FromNetwork::Open { id } => {
                if let Some(Asked::Open(done, _)) = state.asked.remove(&id) {
                    let _ = done.send(Ok(()));
                }
            }
            FromNetwork::Failed { id, reason } => {
                if let Some(Asked::Open(done, _)) = state.asked.remove(&id) {
                    let _ = done.send(Err(clip(&reason, 300)));
                }
            }
            FromNetwork::Route { id, route } => {
                if let Some(Asked::Route(done)) = state.asked.remove(&id) {
                    let _ = done.send(route);
                }
            }
            FromNetwork::Incoming { incoming, from } => {
                drop(now);
                take(kept, incoming, from);
            }
            FromNetwork::Left => {
                state.left = true;
                drop(now);
                kept.notify();
            }
            FromNetwork::Broken(why) => return Heard::Broken(why),
        }
        Heard::Fine
    }

    fn ended(state: &mut State) {
        // 等答复的会知道它停了；流的那一头也都断了
        state.address = None;
        state.asked.clear();
    }
}

/// 接下它说的那一条，等上层来取。
fn take(kept: &Kept<Net>, incoming: u64, from: NetworkKey) {
    // 它一直说有人连来、又不接着往下做，也占不满我们的 fd
    let waiting = {
        let state = &kept.now().state;
        let taking = state.asked.values().filter(|a| matches!(a, Asked::Take(_)));
        taking.count() + state.incoming.len()
    };
    let pair = UnixStream::pair().ok().filter(|_| waiting < WAITING);
    let Some((ours, theirs)) = pair else {
        let _ = kept.say(&[], |_| ToNetwork::Refuse { incoming });
        return;
    };
    let sent = theirs.try_clone().map_err(|e| e.to_string());
    let sent = sent.and_then(|hand| {
        let take = |id| ToNetwork::Take { id, incoming };
        ask(kept, take, Asked::Take(theirs), Some(&hand))
    });
    if sent.is_ok() {
        let stream = ours;
        kept.now()
            .state
            .incoming
            .push_back(Incoming { from, stream });
        kept.notify();
    }
}

/// 说一句要答复的。
fn ask(
    kept: &Kept<Net>,
    message: impl FnOnce(u64) -> ToNetwork,
    asked: Asked,
    fd: Option<&UnixStream>,
) -> Result<u64, String> {
    let mut id = 0;
    let fds: Vec<_> = fd.iter().map(|f| f.as_fd()).collect();
    kept.say(&fds, |state| {
        state.last += 1;
        id = state.last;
        state.asked.insert(id, asked);
        message(id)
    })?;
    Ok(id)
}

impl Process {
    pub fn start(setup: Setup) -> Self {
        let Setup {
            keep,
            key,
            port,
            relays,
            known,
            outside,
        } = setup;
        let state = State {
            port,
            known,
            relays,
            ..State::default()
        };
        let net = Net { key, outside };
        Self(Keeper::start(keep, net, state))
    }

    /// 正在跑的那个进程的号，给试验和测试用。
    pub fn pid(&self) -> Option<u32> {
        self.0.pid()
    }
}

impl Network for Process {
    fn address(&self) -> Result<Address, String> {
        let until = Instant::now() + self.0.patience();
        let mut at = (self.0).wait_for(Some(until), |now| now.state.address.clone())?;
        // 自己帮忙连接时，自己连的是本机的中转；别的设备要从外面连。还没有连上它也照样写：
        // 刚打开就显示的配对码里，没有它的话，只放行了 TCP 的配对不了
        let own = |h: &&Helping| h.relay.at.ip().is_loopback();
        if let Some(own) = self.0.now().state.relays.iter().find(own)
            && let Some(outside) = self.0.role.outside.first()
        {
            at.relay = Some(Relay {
                at: *outside,
                certificate: own.relay.certificate,
            });
        }
        // 刚打开、还没有连上的也写：不写的话，这一刻记下的配对码只能在局域网里用。有好几台时先写第一台，
        // 连上了就知道是哪一台。凭配对码临时借用的不写，别人用不了
        if at.relay.is_none() {
            let now = self.0.now();
            let lasting = now.state.relays.iter().find(|h| h.pass.is_none());
            at.relay = lasting.map(|h| h.relay.clone());
        }
        Ok(at)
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
        let id = ask(&self.0, connect, Asked::Open(done, theirs), Some(&hand))?;
        drop(hand);
        match answer.recv_timeout(left + GRACE) {
            Ok(r) => r.map(|()| ours),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("网络进程停了".into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.0.now().state.asked.remove(&id);
                Err("网络进程没有答复".into())
            }
        }
    }

    fn accept(&self) -> Result<Incoming, String> {
        (self.0).wait_for(None, |now| {
            // 停了以后，还没有取走的也不要了
            let left = !now.stopped;
            left.then(|| now.state.incoming.pop_front()).flatten()
        })
    }

    fn moved(&self) {
        if self.0.nudge() {
            let _ = self.0.say(&[], |_| ToNetwork::Moved);
        }
    }

    fn route(&self, to: &NetworkKey) -> Option<Route> {
        let (done, answer) = mpsc::channel();
        let route = |id| ToNetwork::Route { id, key: *to };
        let id = ask(&self.0, route, Asked::Route(done), None).ok()?;
        let route = answer.recv_timeout(GRACE);
        self.0.now().state.asked.remove(&id);
        route.ok()?
    }

    fn leave(&self) {
        // 没有在跑的、崩了的，没有要送的
        if self.0.say(&[], |_| ToNetwork::Leave).is_ok() {
            let until = Instant::now() + LEAVING;
            let done = |now: &mut Now<State>| {
                (now.state.left || now.state.address.is_none()).then_some(())
            };
            let _ = self.0.wait_for(Some(until), done);
        }
    }

    /// 进程一停，它手里的流都断。
    fn stop(&self) {
        self.0.stop();
    }

    fn port(&self) -> Option<u16> {
        let state = &self.0.now().state;
        state.address.as_ref().map(|_| state.port)
    }

    fn trouble(&self) -> Option<String> {
        self.0.trouble()
    }

    fn known(&self, known: Known) {
        self.0.now().state.known = known.clone();
        // 它没有在跑的话，下次启动时会给它
        let _ = self.0.say(&[], |_| ToNetwork::Known(known));
    }

    fn near(&self, certificate: CertificateSum, ips: Vec<IpAddr>) {
        for h in &mut self.0.now().state.relays {
            if h.relay.certificate == certificate {
                h.near.clone_from(&ips);
            }
        }
        let _ = (self.0).say(&[], |_| ToNetwork::Near { certificate, ips });
    }
}
