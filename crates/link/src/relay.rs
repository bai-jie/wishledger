//! 中转的客户端一侧：只认给定的那几台，照证书的校验和核对，不看域名、有效期和是谁签的。

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    pin::Pin,
    sync::Arc,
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

/// 不查任何域名，只知道这几台中转在哪里。安卓上 iroh 自带的读不到系统设置时，会去问公共的服务器。
#[derive(Debug, Clone)]
struct Names(Arc<HashMap<String, IpAddr>>);

type Lookup<T> = Pin<Box<dyn Future<Output = Result<BoxIter<T>, DnsError>> + Send>>;

impl Names {
    fn find<T: Send + 'static>(&self, name: &str, pick: fn(&IpAddr) -> Option<T>) -> Lookup<T> {
        let ip = self.0.get(name.trim_end_matches('.')).and_then(pick);
        Box::pin(async move {
            match ip {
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

pub fn names(relays: &[Helping]) -> DnsResolver {
    let all = relays.iter().map(|h| (h.relay.name(), h.relay.at.ip()));
    DnsResolver::custom(Names(Arc::new(all.collect())))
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
