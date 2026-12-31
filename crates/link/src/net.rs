//! 一个 iroh 端点：连出去、接进来，把每条字节流和核心给的一条 socket 接起来。

use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, UdpSocket},
    os::{fd::OwnedFd, unix::net::UnixStream},
    pin::pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId, SecretKey, TransportAddr, Watcher,
    endpoint::{
        BindOpts, Connection, Incoming, IncomingAddr, QuicTransportConfig, RecvStream, SendStream,
        VarInt, presets,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
    time::{sleep, sleep_until, timeout},
};
use wishledger_core::link::{
    control::{FromNetwork, Known, Start, ToNetwork},
    network::{Address, Helping, NetworkKey, Relay, Route},
};

use crate::{
    gate::Gate,
    life::{ToCore, Told},
    outside, relay,
};

const ALPN: &[u8] = b"wishledger-link/1";
/// 一条连接上同时开着的流：转发着的端口最多 64 条，另给一问一答留一些。
const STREAMS: u32 = 128;
/// 同时开着的连接，和其中不认得的。
const LINKS: usize = 128;
const STRANGE: usize = 32;
/// 接进来、核心还没有说接不接的流。
const WAITING: usize = 64;
/// 陌生人连上来以后，这么久没有做完该做的就断开。
const PATIENCE: Duration = Duration::from_secs(10);
/// 我们连出去的，这么久没有流就断开：开着就要一直发心跳，手机上费电。
const QUIET: Duration = Duration::from_secs(60);
/// 我们说了话，对方这么久一点回音都没有，就当连接断了。
const SILENT: Duration = Duration::from_secs(5);
const CHUNK: usize = 64 << 10;
/// 从外面看的地址，刚问过就不用再问；经中转连着时隔一阵子再问一次，路由器可能换了端口。
const FRESH: Duration = Duration::from_secs(20);
const STALE: Duration = Duration::from_secs(60);
/// 没有问到的，隔这么久就再问：那台可能刚重新启动。
const AGAIN: Duration = Duration::from_secs(10);
/// 要停了，等对方收到最后的多久，再等说一声多久。
const DELIVER: Duration = Duration::from_secs(1);
const GOODBYE: Duration = Duration::from_millis(500);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 一条连接，上面有好几条流。
struct Link {
    connection: Connection,
    streams: AtomicUsize,
    /// 其中这边还没有说完、或对方还没有收全的
    saying: AtomicUsize,
    /// 上次还有流是什么时候
    busy: Mutex<Instant>,
    /// 说了话、还没有回音的：说之前听到过多少，什么时候说的
    unanswered: Mutex<Option<(u64, Instant)>>,
}

/// 占着一条流，丢掉就是用完了。
struct Using(Arc<Link>);

impl Using {
    fn new(link: &Arc<Link>) -> Self {
        link.streams.fetch_add(1, Ordering::SeqCst);
        Self(link.clone())
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        *lock(&self.0.busy) = Instant::now();
        self.0.streams.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Link {
    fn quiet(&self) -> bool {
        self.streams.load(Ordering::SeqCst) == 0 && lock(&self.busy).elapsed() > QUIET
    }
    fn close(&self) {
        self.connection.close(VarInt::from_u32(0), b"");
    }
    fn heard(&self) -> u64 {
        self.connection.stats().udp_rx.datagrams
    }
    fn relayed(&self) -> bool {
        let paths = self.connection.paths();
        paths
            .iter()
            .any(|p| p.is_selected() && p.remote_addr().is_relay())
    }

    /// 刚说了话，`before` 是说之前听到过多少。对方收到了一定会有回音；一点都没有，就是它重新启动了、
    /// 睡着了或换了地方，QUIC 自己要十几秒才发现。断开，核心就知道要重新连。
    fn spoke(self: &Arc<Self>, before: u64) {
        let (mut unanswered, now) = (lock(&self.unanswered), Instant::now());
        match *unanswered {
            // 早些时候说的也还没有回音，照早的算
            Some((heard, _)) if heard == self.heard() => return,
            Some(_) => return *unanswered = Some((before, now)),
            None => *unanswered = Some((before, now)),
        }
        drop(unanswered);
        let l = self.clone();
        tokio::spawn(async move {
            while let Some((heard, since)) = l.unanswered() {
                sleep_until((since + SILENT).into()).await;
                // 手机上刚从冻结中醒来时，早就收到的也还没有看
                sleep(Duration::from_millis(300)).await;
                let mut unanswered = lock(&l.unanswered);
                if unanswered.is_some_and(|(_, s)| s != since) {
                    // 有了回音，又说了别的：等那一次的
                    continue;
                }
                *unanswered = None;
                if l.heard() == heard {
                    l.close();
                }
                return;
            }
        });
    }
    fn unanswered(&self) -> Option<(u64, Instant)> {
        *lock(&self.unanswered)
    }
}

struct Stream {
    send: SendStream,
    recv: RecvStream,
    using: Using,
}

struct Net {
    endpoint: Endpoint,
    core: Arc<ToCore>,
    relays: Vec<Helping>,
    names: relay::Names,
    /// 这台自己帮别的设备连接，要在公网上听陌生人说话
    helps: bool,
    known: Mutex<(HashSet<NetworkKey>, bool)>,
    gate: Arc<Gate>,
    /// 从外面看，这台在哪里；什么时候问的
    seen: tokio::sync::Mutex<(Option<SocketAddr>, Option<Instant>)>,
    /// 开着的，后来的在后面
    links: Mutex<HashMap<EndpointId, Vec<Arc<Link>>>>,
    /// 同一台同时只连一次，别的等它
    dialing: Mutex<HashMap<EndpointId, Arc<tokio::sync::Mutex<()>>>>,
    arrived: Mutex<HashMap<u64, Stream>>,
    last: AtomicU64,
}

/// 一直跑到核心不说话了为止；返回启动不了的原因。
pub async fn run(start: Start, mut orders: Told<ToNetwork>, core: Arc<ToCore>) -> String {
    let names = relay::Names::new(&start.relays);
    let endpoint = match bind(&start, &names).await {
        Ok(e) => e,
        Err(why) => return why,
    };
    let net = Arc::new(Net {
        endpoint,
        core,
        relays: start.relays,
        names,
        helps: !start.outside.is_empty(),
        known: Mutex::default(),
        gate: Gate::new(),
        seen: Default::default(),
        links: Mutex::default(),
        dialing: Mutex::default(),
        arrived: Mutex::default(),
        last: AtomicU64::new(0),
    });
    net.know(start.known);
    tokio::spawn(net.clone().tell_address());
    tokio::spawn(net.clone().accept());
    while let Some((order, fds)) = orders.recv().await {
        match (order, fds.into_iter().next()) {
            (ToNetwork::Connect { id, to, seconds }, Some(fd)) => {
                let limit = Duration::from_secs(seconds);
                tokio::spawn(net.clone().connect(id, to, limit, fd));
            }
            (ToNetwork::Take { id, incoming }, Some(fd)) => {
                let stream = lock(&net.arrived).remove(&incoming);
                match stream {
                    Some(s) => {
                        net.core.say(&FromNetwork::Open { id });
                        tokio::spawn(s.carry(fd));
                    }
                    None => net.failed(id, "那条流已经断了".into()),
                }
            }
            (ToNetwork::Refuse { incoming }, _) => {
                lock(&net.arrived).remove(&incoming);
            }
            (ToNetwork::Moved, _) => {
                net.endpoint.network_change().await;
                net.look(Duration::ZERO);
            }
            (ToNetwork::Leave, _) => {
                net.leave().await;
                net.core.say(&FromNetwork::Left);
            }
            (ToNetwork::Known(known), _) => net.know(known),
            (ToNetwork::Near { certificate, ips }, _) => net.names.moved(certificate, &ips),
            (ToNetwork::Route { id, key }, _) => {
                let route = net.route(key);
                net.core.say(&FromNetwork::Route { id, route });
            }
            _ => return "核心说的看不懂".into(),
        }
    }
    // 说一声再走，对方马上就知道；不说的话它要等十几秒
    let _ = timeout(Duration::from_millis(150), net.endpoint.close()).await;
    "核心退出了".into()
}

async fn bind(start: &Start, names: &relay::Names) -> Result<Endpoint, String> {
    let free = || {
        let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        s.local_addr().ok().map(|a| a.port())
    };
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(STREAMS))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .datagram_receive_buffer_size(None)
        .build();
    let mut why = String::new();
    // IPv4、IPv6 用同一个端口，防火墙好写
    for port in [Some(start.port).filter(|p| *p > 0), free(), free(), Some(0)] {
        let Some(port) = port else { continue };
        let optional = BindOpts::default().set_is_required(false);
        let mut alpns = vec![ALPN.into()];
        if !start.outside.is_empty() {
            alpns.push(outside::ALPN.into());
        }
        let builder = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::from_bytes(&start.key.0))
            .alpns(alpns)
            .relay_mode(relay::mode(&start.relays))
            .ca_tls_config(relay::certificates(&start.relays))
            .dns_resolver(names.resolver())
            .transport_config(transport.clone())
            .clear_ip_transports()
            .bind_addr((Ipv4Addr::UNSPECIFIED, port))
            .and_then(|b| b.bind_addr_with_opts((Ipv6Addr::UNSPECIFIED, port), optional))
            .map_err(|e| e.to_string())?;
        let builder = (start.outside.iter()).fold(builder, |b, a| b.external_addr(*a));
        match builder.bind().await {
            Ok(e) => return Ok(e),
            Err(e) => why = format!("网络打不开：{e}"),
        }
    }
    Err(why)
}

impl Net {
    /// 核心都说完了：等对方收全，再说一声。不等的话，路上的那几个字节就丢了。
    async fn leave(&self) {
        let saying = || {
            let links = lock(&self.links);
            let mut all = links.values().flatten();
            all.any(|l| l.saying.load(Ordering::SeqCst) > 0)
        };
        let delivered = async {
            while saying() {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let _ = timeout(DELIVER, delivered).await;
        let _ = timeout(GOODBYE, self.endpoint.close()).await;
    }

    fn failed(&self, id: u64, reason: String) {
        // 太长的一行核心不收
        let reason = reason.chars().take(300).collect();
        self.core.say(&FromNetwork::Failed { id, reason });
    }

    /// 地址一变就告诉核心。第一次等到有地址再说，说了就是准备好了。
    async fn tell_address(self: Arc<Self>) {
        let mut all = self.endpoint.watch_addr();
        let first =
            async { while all.get().ip_addrs().next().is_none() && all.updated().await.is_ok() {} };
        let _ = timeout(Duration::from_secs(2), first).await;
        let mut before = vec![];
        loop {
            let a = all.get();
            let relay = a.relay_urls().next();
            let ours = |u| {
                let mut all = self.relays.iter().map(|h| &h.relay);
                all.find(|r| relay::url(r).as_ref() == Some(u))
            };
            let address = Address {
                key: NetworkKey(*a.id.as_bytes()),
                ips: a.ip_addrs().copied().take(32).collect(),
                relay: relay.and_then(ours).cloned(),
            };
            if address.ips != before {
                before.clone_from(&address.ips);
                self.look(FRESH);
            }
            let port = self
                .endpoint
                .bound_sockets()
                .first()
                .map_or(0, |s| s.port());
            self.core.say(&FromNetwork::Address { address, port });
            if all.updated().await.is_err() {
                return;
            }
        }
    }

    /// 接进来一条连接，先核对对方的网络公钥，再看是做什么用的。
    ///
    /// 帮忙连接的那台在公网上，谁都能往这里发：没有证明身份以前能占多少由 gate.rs 管。
    async fn accept(self: Arc<Self>) {
        while let Some(incoming) = self.endpoint.accept().await {
            let kicked = Arc::new(Notify::new());
            let kick = {
                let kicked = kicked.clone();
                move || kicked.notify_one()
            };
            let (ip, seat) = match incoming.remote_addr() {
                // 先让它证明真的在那个地址，再往下做：不然有人冒充别人的地址，回答就都打到那个人那里
                IncomingAddr::Ip(_) if self.helps && !incoming.remote_addr_validated() => {
                    let _ = incoming.retry();
                    continue;
                }
                IncomingAddr::Ip(a) => (Some(a.ip()), self.gate.enter(a.ip(), kick)),
                IncomingAddr::Relay { endpoint_id, .. } => {
                    let key = *endpoint_id.as_bytes();
                    (None, self.gate.enter_relayed(key, kick))
                }
                _ => (None, None),
            };
            let Some(seat) = seat else {
                incoming.refuse();
                continue;
            };
            let net = self.clone();
            tokio::spawn(async move {
                let met = tokio::select! {
                    met = timeout(PATIENCE, meet(incoming)) => met.ok().flatten(),
                    () = kicked.notified() => None,
                };
                let Some(c) = met else { return };
                let (known, others) = net.knows(&c.remote_id());
                if let Some(ip) = ip.filter(|_| known) {
                    net.gate.proven(ip);
                }
                drop(seat);
                match c.alpn() {
                    outside::ALPN if known => outside::answer(c).await,
                    ALPN if (known || others) && net.has_room(known) => {
                        net.keep(c, false);
                    }
                    _ => c.close(VarInt::from_u32(1), b""),
                }
            });
        }
    }

    /// 在不在名单里，和不在的能不能连进来。
    fn knows(&self, key: &EndpointId) -> (bool, bool) {
        let (keys, others) = &*lock(&self.known);
        (keys.contains(&NetworkKey(*key.as_bytes())), *others)
    }

    /// 换名单。以前认得、现在不认得的断开；不再让陌生人进来时，已经进来的也断开。
    fn know(&self, known: Known) {
        let Known { keys, others } = known;
        let new: HashSet<_> = keys.into_iter().collect();
        let old = std::mem::replace(&mut *lock(&self.known), (new.clone(), others)).0;
        for (key, all) in &*lock(&self.links) {
            let key = NetworkKey(*key.as_bytes());
            if !new.contains(&key) && (!others || old.contains(&key)) {
                all.iter().for_each(|l| l.close());
            }
        }
    }

    /// 满了就断开最久没有流的那条，先断不认得的：陌生人连上来占着不用，不能挡住认得的。
    fn has_room(&self, known: bool) -> bool {
        let links = lock(&self.links);
        let keys = lock(&self.known).0.clone();
        let strange = |k: &EndpointId| !keys.contains(&NetworkKey(*k.as_bytes()));
        let count = |only_strange: bool| -> usize {
            let these = links.iter().filter(|(k, _)| !only_strange || strange(k));
            these.map(|(_, all)| all.len()).sum()
        };
        if count(false) < LINKS && (known || count(true) < STRANGE) {
            return true;
        }
        let idle = links
            .iter()
            .flat_map(|(k, all)| all.iter().map(move |l| (!strange(k), l)));
        let oldest = idle
            .filter(|(k, l)| l.streams.load(Ordering::SeqCst) == 0 && (known || !k))
            .min_by_key(|(k, l)| (*k, *lock(&l.busy)));
        if let Some((_, l)) = oldest {
            l.close();
        }
        oldest.is_some()
    }

    /// 问帮忙连接的那台“从外面看，我的地址是什么”，告诉 iroh。`fresh`：多久以内问过就不用再问。
    fn look(self: &Arc<Self>, fresh: Duration) {
        if self.relays.iter().all(|h| h.host.is_none()) {
            return;
        }
        let net = self.clone();
        tokio::spawn(async move {
            let mut seen = net.seen.lock().await;
            if seen.1.is_some_and(|t| t.elapsed() < fresh) {
                return;
            }
            let mut told = false;
            for h in &net.relays {
                let Some(now) = outside::ask(&net.endpoint, h).await else {
                    continue;
                };
                if let Some(old) = seen.0.replace(now).filter(|old| *old != now) {
                    net.endpoint.remove_external_addr(&old).await;
                }
                net.endpoint.add_external_addr(now).await;
                told = true;
                break;
            }
            // 没有问到的，当作早就问过
            let ago = if told { Duration::ZERO } else { STALE - AGAIN };
            seen.1 = Instant::now().checked_sub(ago);
        });
    }

    /// 记下一条连接，对方在上面开的流都告诉核心。
    fn keep(self: &Arc<Self>, connection: Connection, ours: bool) -> Arc<Link> {
        let link = Arc::new(Link {
            connection,
            streams: AtomicUsize::new(0),
            saying: AtomicUsize::new(0),
            busy: Mutex::new(Instant::now()),
            unanswered: Mutex::default(),
        });
        let from = link.connection.remote_id();
        lock(&self.links)
            .entry(from)
            .or_default()
            .push(link.clone());
        // 两边都要知道自己现在从外面看在哪里，才能从中转变成直连
        self.look(FRESH);
        let (net, l) = (self.clone(), link.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    s = l.connection.accept_bi() => match s {
                        Ok((send, recv)) => {
                            let using = Using::new(&l);
                            net.arrive(from, Stream { send, recv, using });
                        }
                        Err(_) => break,
                    },
                    _ = sleep(PATIENCE) => {
                        // 自己连出去的闲久了就断开；对方连来的由对方断，免得正好它要用
                        if ours && l.quiet() {
                            l.close();
                        } else if l.relayed() {
                            net.look(STALE);
                        }
                    }
                }
            }
            let mut links = lock(&net.links);
            if let Some(all) = links.get_mut(&from) {
                all.retain(|x| !Arc::ptr_eq(x, &l));
                if all.is_empty() {
                    links.remove(&from);
                }
            }
        });
        link
    }

    fn arrive(self: &Arc<Self>, from: EndpointId, s: Stream) {
        let incoming = self.last.fetch_add(1, Ordering::SeqCst);
        {
            let mut arrived = lock(&self.arrived);
            if arrived.len() >= WAITING {
                return;
            }
            arrived.insert(incoming, s);
        }
        let from = NetworkKey(*from.as_bytes());
        self.core.say(&FromNetwork::Incoming { incoming, from });
        let net = self.clone();
        tokio::spawn(async move {
            sleep(PATIENCE).await;
            lock(&net.arrived).remove(&incoming);
        });
    }

    async fn connect(self: Arc<Self>, id: u64, to: Address, limit: Duration, fd: OwnedFd) {
        match timeout(limit, self.open(&to)).await {
            Ok(Ok(s)) => {
                self.core.say(&FromNetwork::Open { id });
                s.carry(fd).await;
            }
            Ok(Err(why)) => self.failed(id, why),
            Err(_) => self.failed(id, format!("连不上：{} 秒没有回应", limit.as_secs())),
        }
    }

    async fn open(self: &Arc<Self>, to: &Address) -> Result<Stream, String> {
        let key = EndpointId::from_bytes(&to.key.0).map_err(|_| "网络公钥不对")?;
        let mut why = String::new();
        // 开着的那条可能刚断：什么都还没有发，再连一次
        for _ in 0..2 {
            let link = self.dial(key, to).await?;
            let using = Using::new(&link);
            match link.connection.open_bi().await {
                Ok((send, recv)) => return Ok(Stream { send, recv, using }),
                Err(e) => why = format!("连接断了：{e}"),
            }
        }
        Err(why)
    }

    fn live(&self, key: EndpointId) -> Option<Arc<Link>> {
        let links = lock(&self.links);
        let mut all = links.get(&key)?.iter().rev();
        all.find(|l| l.connection.close_reason().is_none()).cloned()
    }

    /// 已经连着就用那一条，不管是谁连的谁。
    async fn dial(self: &Arc<Self>, key: EndpointId, to: &Address) -> Result<Arc<Link>, String> {
        let turn = lock(&self.dialing).entry(key).or_default().clone();
        let _turn = turn.lock().await;
        if let Some(l) = self.live(key) {
            return Ok(l);
        }
        // 中转只用核心一开始就给了的，别的没有证书可以核对
        // 证书、端口一样就是同一台；它在哪里照自己知道的，对方说的可能是旧的
        let given = |r: &&Relay| self.relays.iter().any(|h| h.relay.url() == r.url());
        let relay = to.relay.as_ref().filter(given);
        let ips = to.ips.iter().copied().map(TransportAddr::Ip);
        let relay = relay.and_then(relay::url).map(TransportAddr::Relay);
        let at = EndpointAddr::from_parts(key, ips.chain(relay));
        let c = self.endpoint.connect(at, ALPN).await;
        c.map(|c| self.keep(c, true))
            .map_err(|e| format!("连不上：{e}"))
    }

    fn route(&self, key: NetworkKey) -> Option<Route> {
        let link = self.live(EndpointId::from_bytes(&key.0).ok()?)?;
        let paths = link.connection.paths();
        let p = paths.iter().find(|p| p.is_selected())?;
        Some(Route {
            direct: match p.remote_addr() {
                TransportAddr::Ip(a) => Some(*a),
                _ => None,
            },
            round_trip: p.rtt(),
        })
    }
}

async fn meet(incoming: Incoming) -> Option<Connection> {
    incoming.accept().ok()?.await.ok()
}

impl Stream {
    /// 和核心给的 socket 接起来。两个方向各管各的：一边说完了，另一边还能接着说。
    async fn carry(self, fd: OwnedFd) {
        let Stream {
            mut send,
            mut recv,
            using,
        } = self;
        let socket = UnixStream::from(fd);
        let (Ok(core), Ok(())) = (socket.try_clone(), socket.set_nonblocking(true)) else {
            return;
        };
        let Ok(socket) = tokio::net::UnixStream::from_std(socket) else {
            return;
        };
        let (mut from_core, mut to_core) = socket.into_split();
        let up = async {
            let mut buf = vec![0; CHUNK];
            let mut stopped = pin!(send.stopped());
            loop {
                let read = tokio::select! {
                    read = from_core.read(&mut buf) => read,
                    // 对方不收了，或断了
                    _ = &mut stopped => break,
                };
                // 核心那一头关了，就告诉对方说完了；是不是真的说完，安全层看得出来
                let Ok(n @ 1..) = read else {
                    let _ = send.finish();
                    // 等对方收到
                    let _ = stopped.await;
                    return;
                };
                let before = using.0.heard();
                if send.write_all(&buf[..n]).await.is_err() {
                    break;
                }
                using.0.spoke(before);
            }
            // 让核心也写不进来，不然它会一直等
            let _ = core.shutdown(Shutdown::Read);
        };
        let down = async {
            let mut buf = vec![0; CHUNK];
            let mut unwanted = pin!(unwanted(&core));
            loop {
                let read = tokio::select! {
                    read = recv.read(&mut buf) => read,
                    _ = &mut unwanted => break,
                };
                let Ok(Some(n)) = read else {
                    let _ = to_core.shutdown().await;
                    return;
                };
                if to_core.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            // 告诉对方不用再说了
            let _ = recv.stop(VarInt::from_u32(0));
        };
        let up = async {
            using.0.saying.fetch_add(1, Ordering::SeqCst);
            up.await;
            using.0.saying.fetch_sub(1, Ordering::SeqCst);
        };
        tokio::join!(up, down);
    }
}

/// 等到核心把整条流都丢掉。不往里写东西的时候发现不了，所以隔一会儿看一眼。
async fn unwanted(core: &UnixStream) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    loop {
        sleep(Duration::from_secs(1)).await;
        // 什么都不等，只看两个方向是不是都关了
        let mut fds = [PollFd::new(core, PollFlags::empty())];
        if poll(&mut fds, Some(&Timespec::default())) != Ok(0) {
            return;
        }
    }
}
