//! 中转的客户端一侧：只认给定的那几台，照证书的校验和核对，不看域名、有效期和是谁签的。

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use iroh::{
    RelayConfig, RelayMap, RelayMode, RelayUrl,
    dns::{BoxIter, DnsError, DnsResolver, Resolver, TxtRecordData},
    tls::CaTlsConfig,
};
use rustls::{
    DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};
use tokio::{net::TcpStream, task::JoinSet, time::timeout};
use tokio_rustls::TlsConnector;
use wishledger_core::link::network::{CertificateSum, Helping, Relay};

pub fn url(r: &Relay) -> Option<RelayUrl> {
    r.url().parse().ok()
}

/// 用这几台，别的都不用。
pub fn mode(relays: &[Helping]) -> RelayMode {
    if relays.is_empty() {
        return RelayMode::Disabled;
    }
    let one = |h: &Helping| {
        // 不用它自带的办法问“我的地址是什么”：那个服务谁问都答，我们另有一个（outside.rs）
        let config = RelayConfig::new(url(&h.relay)?, None);
        Some(match &h.pass {
            Some(word) => config.with_auth_token(word.clone()),
            None => config,
        })
    };
    RelayMode::Custom(relays.iter().filter_map(one).collect::<RelayMap>())
}

/// 试局域网地址最多多久。不在家时要白等这么久，所以很短。
const NEAR: Duration = Duration::from_millis(500);
/// 局域网里没有它，隔这么久再试：iroh 每隔二十来秒就要问一次地址，不能在别人的网络里一直试。
const AWAY: Duration = Duration::from_secs(30);

/// 不查任何域名，只知道这几台中转在哪里。安卓上 iroh 自带的读不到系统设置时，会去问公共的服务器。
///
/// 有局域网地址的先试那里，证书对得上才用，不然用公网的。不能把几个地址都交给 iroh：它用最先连上的那个，
/// 别的局域网里正好也有一台在这个地址，就一直连不上。
#[derive(Debug, Clone)]
pub struct Names(Arc<HashMap<String, Mutex<Place>>>);

#[derive(Debug, Clone)]
struct Place {
    relay: Relay,
    near: Vec<IpAddr>,
    /// 上次在局域网里没有找到：那时从自己的哪些地址去找的，什么时候
    missed: Option<(Vec<IpAddr>, Instant)>,
}

fn lock(place: &Mutex<Place>) -> MutexGuard<'_, Place> {
    place.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 连到那里会从自己的哪个地址出去；没有路就没有。不发东西。
fn from(to: SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect(to).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// 那里是不是真的是它：只握手，看它拿不拿得出那张证书，不说自己是谁。
async fn is_there(at: SocketAddr, relay: Relay) -> Option<IpAddr> {
    let stream = TcpStream::connect(at).await.ok()?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let given = Given {
        known: HashMap::from([(relay.name(), relay.certificate)]),
        provider: provider.clone(),
    };
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(given))
        .with_no_client_auth();
    let name = ServerName::try_from(relay.name()).ok()?;
    let tls = TlsConnector::from(Arc::new(config));
    tls.connect(name, stream).await.ok().map(|_| at.ip())
}

/// 同一个局域网里的它在哪里，几个地址一起试。不在就没有。
async fn near(place: &Mutex<Place>) -> Option<IpAddr> {
    let now = lock(place).clone();
    let port = now.relay.at.port();
    let to = now.near.iter().map(|ip| SocketAddr::new(*ip, port));
    // 正好是自己的地址，就不是它
    let ways = to.filter_map(|to| Some((to, from(to).filter(|ip| *ip != to.ip())?)));
    let (to, own): (Vec<_>, Vec<_>) = ways.unzip();
    // 换了网络就马上再试
    let recent = |(then, at): &(Vec<IpAddr>, Instant)| *then == own && at.elapsed() < AWAY;
    if to.is_empty() || now.missed.as_ref().is_some_and(recent) {
        return None;
    }
    let mut all = JoinSet::new();
    for to in to {
        all.spawn(is_there(to, now.relay.clone()));
    }
    let first = async {
        while let Some(r) = all.join_next().await {
            if let Ok(Some(ip)) = r {
                return Some(ip);
            }
        }
        None
    };
    let found = timeout(NEAR, first).await.ok().flatten();
    let mut place = lock(place);
    // 正试着的时候它换了地址，就不算
    if place.near == now.near {
        place.missed = found.is_none().then(|| (own, Instant::now()));
    }
    found
}

type Lookup<T> = Pin<Box<dyn Future<Output = Result<BoxIter<T>, DnsError>> + Send>>;

impl Names {
    fn find<T: Send + 'static>(&self, name: &str, pick: fn(&IpAddr) -> Option<T>) -> Lookup<T> {
        let (all, name) = (self.0.clone(), name.trim_end_matches('.').to_string());
        Box::pin(async move {
            let Some(place) = all.get(&name) else {
                return Err(n0_error::e!(DnsError::NoResponse));
            };
            let at = lock(place).relay.at.ip();
            // 局域网地址都是 IPv4 的，问 IPv6 时不用试
            let four = pick(&Ipv4Addr::LOCALHOST.into()).is_some();
            let found = if four { near(place).await } else { None };
            match pick(&found.unwrap_or(at)) {
                Some(ip) => Ok(Box::new([ip].into_iter()) as BoxIter<T>),
                None => Err(n0_error::e!(DnsError::NoResponse)),
            }
        })
    }
}

impl Resolver for Names {
    fn lookup_ipv4(&self, name: String) -> Lookup<Ipv4Addr> {
        self.find(&name, |ip| match ip {
            IpAddr::V4(a) => Some(*a),
            IpAddr::V6(_) => None,
        })
    }
    fn lookup_ipv6(&self, name: String) -> Lookup<Ipv6Addr> {
        self.find(&name, |ip| match ip {
            IpAddr::V6(a) => Some(*a),
            IpAddr::V4(_) => None,
        })
    }
    fn lookup_txt(&self, _: String) -> Lookup<TxtRecordData> {
        self.find("", |_| None)
    }
    fn clear_cache(&self) {}
    fn reset(&self) -> Box<dyn Resolver> {
        Box::new(self.clone())
    }
}

impl Names {
    pub fn new(relays: &[Helping]) -> Self {
        let place = |h: &Helping| {
            let place = Place {
                relay: h.relay.clone(),
                near: h.near.clone(),
                missed: None,
            };
            (h.relay.name(), Mutex::new(place))
        };
        Self(Arc::new(relays.iter().map(place).collect()))
    }

    pub fn resolver(&self) -> DnsResolver {
        DnsResolver::custom(self.clone())
    }

    /// 它换了局域网地址，下次连的时候用。
    pub fn moved(&self, certificate: CertificateSum, ips: &[IpAddr]) {
        for place in self.0.values() {
            let mut p = lock(place);
            if p.relay.certificate == certificate {
                (p.near, p.missed) = (ips.to_vec(), None);
            }
        }
    }
}

pub fn certificates(relays: &[Helping]) -> CaTlsConfig {
    let all = relays.iter().map(|h| (h.relay.name(), h.relay.certificate));
    let known: HashMap<_, _> = all.collect();
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        let known = known.clone();
        Ok(Arc::new(Given { known, provider }) as Arc<dyn ServerCertVerifier>)
            as io::Result<Arc<dyn ServerCertVerifier>>
    }))
}

#[derive(Debug)]
struct Given {
    /// 哪个名字是哪一张
    known: HashMap<String, CertificateSum>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Given {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let known = match name {
            ServerName::DnsName(name) => self.known.get(name.as_ref()),
            _ => None,
        };
        let sum = CertificateSum(Sha256::digest(end).into());
        match known == Some(&sum) {
            true => Ok(ServerCertVerified::assertion()),
            false => Err(Error::General("不是给定的那张证书".into())),
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, signed, algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, signed, algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        (self.provider.signature_verification_algorithms).supported_schemes()
    }
}

/// 127.0.0.2 这样的地址只有 Linux 上不用另外设。
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use wishledger_core::link::certificate::CertificateSeed;

    /// 在这个地址上拿出这张证书。
    fn serve(at: SocketAddr, seed: u8) {
        let tls = crate::server::tls(&CertificateSeed([seed; 32])).unwrap().0;
        let s = std::net::TcpListener::bind(at).unwrap();
        s.set_nonblocking(true).unwrap();
        let s = tokio::net::TcpListener::from_std(s).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = s.accept().await {
                let _ = tls.accept(stream).await;
            }
        });
    }

    #[tokio::test]
    async fn the_address_nearby_is_used_only_if_it_is_really_there() {
        let silent = std::net::TcpListener::bind("127.0.0.2:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        let ip = |n| IpAddr::from([127, 0, 0, n]);
        serve((ip(3), port).into(), 2);
        serve((ip(4), port).into(), 1);
        let certificate = CertificateSeed([1; 32]).certificate().unwrap().sum;
        let (public, there) = (Ipv4Addr::new(8, 8, 4, 4), Ipv4Addr::new(127, 0, 0, 4));
        let relay = Relay {
            at: (public, port).into(),
            certificate,
        };
        let name = relay.name();
        let names = Names::new(&[relay.into()]);
        let ask = async || -> Vec<Ipv4Addr> {
            let since = Instant::now();
            let found = names.lookup_ipv4(name.clone()).await.unwrap().collect();
            assert!(since.elapsed() < NEAR * 3);
            found
        };
        assert_eq!(ask().await, [public]);
        // 不说话的、证书不对的、没有人在听的
        names.moved(certificate, &[ip(2), ip(3), ip(5)]);
        assert_eq!(ask().await, [public]);
        // 刚试过，不一直试
        let since = Instant::now();
        assert_eq!(ask().await, [public]);
        assert!(since.elapsed() < NEAR / 2);
        // 它换了地址，马上再试；有真的就用真的
        names.moved(certificate, &[ip(2), ip(3), ip(4)]);
        assert_eq!(ask().await, [there]);
        // 说的是别的中转
        names.moved(CertificateSum([9; 32]), &[]);
        assert_eq!(ask().await, [there]);
    }
}
