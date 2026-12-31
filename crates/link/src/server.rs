//! 中转：有公网地址的一台打开“帮忙连接”时才有，别的设备直连不了时，数据经它转发。
//! 转发的都已经加密过，它看不懂；看得到的只有哪把网络公钥和哪把连、多少字节、什么时候。
//!
//! 转发本身用 iroh 的（`iroh_relay::server`），谁能进来由这里管，因为听着的是公网：
//! - 没有证明自己是谁以前，能占多少位置、多久，由 gate.rs 和 `PATIENCE` 限制；
//! - 证明以后，名单里的才放行（`Door`），名单换了马上生效；
//! - 每台能开几条连接、每条每秒能转多少，见下面几个数。

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Shutdown, TcpListener},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};

use http_body_util::Empty;
use hyper::{
    HeaderMap, Method, Request, StatusCode, body::Incoming, header::HeaderValue,
    server::conn::http1, service::Service,
};
use hyper_util::rt::TokioIo;
use iroh::EndpointId;
use iroh_relay::{
    KeyCache,
    http::ProtocolVersion,
    server::{
        Access, AccessControl, ClientRateLimit, ClientRequest, ConnectionId, Metrics, RelayUrls,
        http_server::{Handlers, RelayService, RelayServiceWithNotify},
        streams::MaybeTlsStream,
    },
};
use rustls::{
    ServerConfig,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    server::NoServerSessionStorage,
    version::TLS13,
};
use tokio::{
    net::TcpStream,
    sync::Notify,
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;
use wishledger_core::link::{
    certificate::CertificateSeed,
    confine::For,
    network::{CertificateSum, NetworkKey, Relay},
    relay::{FromRelay, Pass, Start, ToRelay},
};

use crate::{
    gate::{Gate, Seat},
    life::{Life, ToCore, Told, exit},
};

/// 连上来以后，这么久没有证明自己是谁就断开。
const PATIENCE: Duration = Duration::from_secs(10);
/// 一台设备同时几条，再多就断开最早的：换了网络以后，旧的那条要一阵子才断。
const EACH: usize = 4;
/// 一条连接每秒最多转多少，和一下子能多转多少。一台设备用不掉整台机器。
const PER_SECOND: u32 = 25 << 20;
const BURST: u32 = 4 << 20;
/// 没有放行的有一句原因，对方会显示在日志里。
const REFUSED: &str = "not on the list";
/// 从哪个地址来的。总是由这里写，对方自己写的会被换掉。
const FROM: &str = "x-wishledger-from";

/// 中转进程的入口，不会返回。
pub fn main() -> ! {
    let (life, first) = Life::begin("中转");
    let ToRelay::Start(start) = first else { exit() };
    life.confined(For::Relay, |told, core| run(start, told, core))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 谁能进来。
#[derive(Debug)]
struct Door {
    now: Mutex<Now>,
    gate: DebugGate,
    service: Mutex<Option<WeakService>>,
}

/// `Door` 里有服务、服务里又有 `Door`，所以一边是弱的。
#[derive(Debug, Clone)]
struct WeakService(Weak<RelayService>);

struct DebugGate(Arc<Gate>);

impl std::fmt::Debug for DebugGate {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Gate")
    }
}

#[derive(Default)]
struct Now {
    allow: HashSet<NetworkKey>,
    pass: Option<Opened>,
    /// 放行了、还连着的，早的在前面
    open: HashMap<NetworkKey, Vec<ConnectionId>>,
}

impl std::fmt::Debug for Now {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "{} on the list, {} open",
            self.allow.len(),
            self.open.len()
        )
    }
}

/// 临时放行的口令，和第一个拿它来的是谁。
struct Opened {
    word: String,
    until: Instant,
    used_by: Option<NetworkKey>,
}

impl Now {
    /// 名单里的，或正拿着有效口令的那一台。
    fn lets_in(&self, key: &NetworkKey) -> bool {
        let passed = |p: &Opened| p.used_by == Some(*key) && Instant::now() < p.until;
        self.allow.contains(key) || self.pass.as_ref().is_some_and(passed)
    }

    /// 拿着口令来的：对、没有过期、没有被别的一台用掉，就记成它的。
    fn show_pass(&mut self, key: &NetworkKey, word: &str) {
        if let Some(p) = &mut self.pass
            && Instant::now() < p.until
            && p.used_by.is_none()
            && same(&p.word, word)
        {
            p.used_by = Some(*key);
        }
    }

    fn give_pass(&mut self, pass: Option<Pass>) {
        let used_by = |word: &str| {
            let old = self.pass.as_ref().filter(|p| p.word == word)?;
            old.used_by
        };
        self.pass = pass.map(|p| Opened {
            used_by: used_by(&p.word),
            until: Instant::now() + Duration::from_secs(p.seconds.min(3600)),
            word: p.word,
        });
    }
}

/// 比较口令，用的时间和差在哪里没有关系。
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn key(id: &EndpointId) -> NetworkKey {
    NetworkKey(*id.as_bytes())
}

impl AccessControl for Door {
    /// 只有这里能放行：对方已经用签名证明了自己有这把网络公钥。
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let who = key(&request.endpoint_id());
        let oldest = {
            let mut now = lock(&self.now);
            if !now.allow.contains(&who)
                && let Some(word) = request.auth_token()
            {
                now.show_pass(&who, &word);
            }
            if !now.lets_in(&who) {
                return Access::Deny {
                    reason: Some(REFUSED.into()),
                };
            }
            let open = now.open.entry(who).or_default();
            open.push(request.connection_id());
            (open.len() > EACH).then(|| open[0])
        };
        let from = request.headers().get(FROM).and_then(|v| v.to_str().ok());
        if let Some(ip) = from.and_then(|v| v.parse::<IpAddr>().ok()) {
            self.gate.0.proven(ip);
        }
        if let (Some(oldest), Some(s)) = (oldest, self.service()) {
            s.clients().disconnect(request.endpoint_id(), Some(oldest));
        }
        Access::Allow
    }

    fn on_disconnect(&self, id: EndpointId, connection: ConnectionId) {
        let mut now = lock(&self.now);
        let who = key(&id);
        if let Some(open) = now.open.get_mut(&who) {
            open.retain(|c| *c != connection);
            if open.is_empty() {
                now.open.remove(&who);
            }
        }
    }
}

impl Door {
    fn service(&self) -> Option<Arc<RelayService>> {
        lock(&self.service).as_ref()?.0.upgrade()
    }

    /// 断开不该再连着的。刚放行、还没有登记好的那一瞬间断不开，所以由 `run` 隔一会儿再叫一次。
    fn sweep(&self) {
        let gone: Vec<_> = {
            let now = lock(&self.now);
            let keys = now.open.keys();
            keys.filter(|k| !now.lets_in(k)).copied().collect()
        };
        let Some(service) = self.service() else {
            return;
        };
        for k in gone {
            if let Ok(id) = EndpointId::from_bytes(&k.0) {
                service.clients().disconnect(id, None);
            }
        }
    }
}

pub(crate) fn tls(certificate: &CertificateSeed) -> Result<(TlsAcceptor, CertificateSum), String> {
    let c = certificate.certificate()?;
    let private = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(c.private));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![c.der.into()], private)
        .map_err(|e| e.to_string())?;
    // 不恢复以前的会话：省得记着陌生人的东西
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok((TlsAcceptor::from(Arc::new(config)), c.sum))
}

struct Server {
    tls: TlsAcceptor,
    service: Arc<RelayService>,
    gate: Arc<Gate>,
}

async fn run(start: Start, mut told: Told<ToRelay>, core: Arc<ToCore>) -> String {
    let (tls, certificate) = match tls(&start.certificate) {
        Ok(x) => x,
        Err(why) => return format!("证书用不了：{why}"),
    };
    let gate = Gate::new();
    let door = Arc::new(Door {
        now: Mutex::default(),
        gate: DebugGate(gate.clone()),
        service: Mutex::default(),
    });
    {
        let mut now = lock(&door.now);
        now.allow = start.allow.into_iter().collect();
        now.give_pass(start.pass);
    }
    // 对方签名里的网址。只有名字和端口有用，地址随便写一个
    let at = Relay {
        at: ([0, 0, 0, 0], start.port).into(),
        certificate,
    };
    let metrics = Arc::new(Metrics::default());
    let service = || {
        let mut limit = ClientRateLimit::new(NonZeroU32::new(PER_SECOND)?);
        limit.max_burst_bytes = NonZeroU32::new(BURST);
        let mut others = Handlers::default();
        // iroh 用它量到各台中转有多远，还没有证明自己也要回答
        let ping: Ping = |_, answer| {
            let empty = Box::new(Empty::new());
            Ok(answer.status(StatusCode::OK).body(empty as _)?)
        };
        others.insert((Method::GET, "/ping"), Box::new(ping));
        RelayService::builder()
            .handlers(others)
            .headers(HeaderMap::new())
            .key_cache(KeyCache::new(256))
            .client_rx_ratelimit(limit)
            .access(door.clone())
            .metrics(metrics.clone())
            // 只有第 3 版的签名里有网址，别的中转拿着签名来冒充不了
            .min_protocol_version(ProtocolVersion::V3)
            .relay_urls(RelayUrls::new([at.url().parse().ok()?]).ok()?)
            .build()
            .ok()
    };
    let Some(service) = service().map(Arc::new) else {
        return "中转配置不对".into();
    };
    *lock(&door.service) = Some(WeakService(Arc::downgrade(&service)));
    let server = Arc::new(Server { tls, service, gate });

    core.say(&FromRelay::Confined);
    let mut said = (vec![], 0);
    loop {
        tokio::select! {
            order = told.recv() => match order {
                Some((ToRelay::Listen { .. }, sockets)) => {
                    for s in sockets {
                        if let Err(e) = server.clone().listen(s.into()) {
                            return format!("听不了：{e}");
                        }
                    }
                    core.say(&FromRelay::Ready);
                }
                Some((ToRelay::Allow(list), _)) => {
                    lock(&door.now).allow = list.into_iter().collect();
                    door.sweep();
                }
                Some((ToRelay::Pass(pass), _)) => {
                    lock(&door.now).give_pass(pass);
                    door.sweep();
                }
                Some((ToRelay::Start(_), _)) => return "核心说的看不懂".into(),
                None => {
                    let _ = timeout(Duration::from_millis(150), server.service.shutdown()).await;
                    return "核心退出了".into();
                }
            },
            () = sleep(Duration::from_secs(1)) => {
                door.sweep();
                let mut connected: Vec<_> = lock(&door.now).open.keys().copied().collect();
                connected.sort_by_key(|k| k.0);
                let now = (connected, metrics.bytes_sent.get());
                if now != said {
                    let (connected, bytes) = now.clone();
                    core.say(&FromRelay::Now { connected, bytes });
                    said = now;
                }
            }
        }
    }
}

type Answer = iroh_relay::server::http_server::HyperResult<
    hyper::Response<iroh_relay::server::http_server::BytesBody>,
>;
type Ping = fn(Request<Incoming>, hyper::http::response::Builder) -> Answer;

impl Server {
    /// 从一个已经在听的 socket 接人。
    fn listen(self: Arc<Self>, socket: TcpListener) -> std::io::Result<()> {
        socket.set_nonblocking(true)?;
        let socket = tokio::net::TcpListener::from_std(socket)?;
        tokio::spawn(async move {
            loop {
                match socket.accept().await {
                    Ok((stream, from)) => self.clone().arrive(stream, from.ip()),
                    // 对方刚连上就走了的不用等；fd 用完了之类的，马上再试还是一样
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => {}
                    Err(_) => sleep(Duration::from_millis(100)).await,
                }
            }
        });
        Ok(())
    }

    fn arrive(self: Arc<Self>, stream: TcpStream, from: IpAddr) {
        // 挤掉它时直接关掉 socket，不管它做到了哪一步
        let Ok(stream) = stream.into_std() else {
            return;
        };
        let Ok(other) = stream.try_clone() else {
            return;
        };
        let kick = move || {
            let _ = other.shutdown(Shutdown::Both);
        };
        let Some(seat) = self.gate.enter(from, kick) else {
            return;
        };
        let Ok(stream) = TcpStream::from_std(stream) else {
            return;
        };
        tokio::spawn(async move {
            let seat = Arc::new(seat);
            let _ = timeout(PATIENCE, self.serve(stream, from, seat)).await;
        });
    }

    /// 一条连接只答一次。升级成中转以后，证明自己是谁在另一个任务里做，也有时限；
    /// 做完、放弃了，`seat` 才跟着那次请求丢掉。
    async fn serve(&self, stream: TcpStream, from: IpAddr, seat: Arc<Seat>) {
        let Ok(stream) = self.tls.accept(stream).await else {
            return;
        };
        let service = RelayServiceWithNotify::with_timeout(
            (*self.service).clone(),
            Arc::new(Notify::new()),
            PATIENCE,
        );
        let answer = hyper::service::service_fn(move |mut r: Request<Incoming>| {
            if let Ok(from) = HeaderValue::from_str(&from.to_string()) {
                r.headers_mut().insert(FROM, from);
            }
            r.extensions_mut().insert(seat.clone());
            let answer = service.call(r);
            async { answer.await.map_err(std::io::Error::other) }
        });
        let _ = http1::Builder::new()
            .keep_alive(false)
            .max_buf_size(16 << 10)
            .max_headers(32)
            .serve_connection(TokioIo::new(MaybeTlsStream::Tls(stream)), answer)
            .with_upgrades()
            .await;
    }
}
