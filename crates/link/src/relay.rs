//! 中转的客户端一侧：只认给定的那张证书，不看域名、有效期和是谁签的。

use std::{collections::HashMap, io, net::IpAddr, sync::Arc};

use iroh::{RelayConfig, RelayMap, RelayMode, RelayUrl, tls::CaTlsConfig};
use rustls::{
    DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};
use wishledger_core::link::network::{CertificateSum, Relay};

pub fn url(r: &Relay) -> Option<RelayUrl> {
    format!("https://{}", r.at).parse().ok()
}

/// 用这几台，别的都不用。
pub fn mode(relays: &[Relay]) -> RelayMode {
    match relays {
        [] => RelayMode::Disabled,
        // 不问它“我的地址是什么”：那个服务谁问都答，我们不开（docs/devices.md）
        all => RelayMode::Custom(
            all.iter()
                .filter_map(url)
                .map(|u| RelayConfig::new(u, None))
                .collect::<RelayMap>(),
        ),
    }
}

pub fn certificates(relays: &[Relay]) -> CaTlsConfig {
    let mut known: HashMap<IpAddr, Vec<CertificateSum>> = HashMap::new();
    for r in relays {
        known.entry(r.at.ip()).or_default().push(r.certificate);
    }
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        let known = known.clone();
        Ok(Arc::new(Given { known, provider }) as Arc<dyn ServerCertVerifier>)
            as io::Result<Arc<dyn ServerCertVerifier>>
    }))
}

#[derive(Debug)]
struct Given {
    known: HashMap<IpAddr, Vec<CertificateSum>>,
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
            ServerName::IpAddress(ip) => self.known.get(&IpAddr::from(*ip)),
            _ => None,
        };
        let sum = CertificateSum(Sha256::digest(end).into());
        match known.is_some_and(|k| k.contains(&sum)) {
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
