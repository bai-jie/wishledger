//! 中转的证书。对方只认它的校验和，所以自己签就行，里面写什么没有人看。
//!
//! 只存一份 32 字节的种子，证书每次由它算出来，**一个字节都不能变**：已配对的设备记着校验和。
//! 改了这里，下面测试里的校验和对不上，就是换了证书。

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::network::CertificateSum;

/// 证书的私钥（Ed25519 的种子）。不能打印。
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct CertificateSeed(pub [u8; 32]);

pub struct Certificate {
    pub der: Vec<u8>,
    /// PKCS #8
    pub private: Vec<u8>,
    pub sum: CertificateSum,
}

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const INTEGER: u8 = 0x02;
const BITS: u8 = 0x03;
const OCTETS: u8 = 0x04;
const OID: u8 = 0x06;
const UTF8: u8 = 0x0c;
const NAME: &[u8] = b"relay.invalid";

/// DER 的一项。
fn item(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let mut out = vec![tag];
    match body.len() {
        n @ ..0x80 => out.push(n as u8),
        n @ ..0x100 => out.extend([0x81, n as u8]),
        n => out.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend(body);
    out
}

impl CertificateSeed {
    pub fn random() -> Result<Self, String> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("取不到随机数：{e}"))?;
        Ok(Self(seed))
    }

    pub fn certificate(&self) -> Result<Certificate, String> {
        let pair = Ed25519KeyPair::from_seed_unchecked(&self.0).map_err(|_| "证书的私钥不对")?;
        let ed25519 = item(SEQUENCE, &[&item(OID, &[&[0x2b, 0x65, 0x70]])]);
        let name = item(OID, &[&[0x55, 0x04, 0x03]]);
        let name = item(SEQUENCE, &[&name, &item(UTF8, &[NAME])]);
        let name = item(SEQUENCE, &[&item(SET, &[&name])]);
        // 从 2020 年起，一直有效
        let time = [
            item(0x17, &[b"200101000000Z"]),
            item(0x18, &[b"99991231235959Z"]),
        ];
        let public = item(BITS, &[&[0], pair.public_key().as_ref()]);
        let names = item(SEQUENCE, &[&item(0x82, &[NAME])]);
        let names = [item(OID, &[&[0x55, 0x1d, 0x11]]), item(OCTETS, &[&names])];
        let more = item(SEQUENCE, &[&item(SEQUENCE, &[&names.concat()])]);
        let body = item(
            SEQUENCE,
            &[
                &item(0xa0, &[&item(INTEGER, &[&[2]])]),
                &item(INTEGER, &[&[1]]),
                &ed25519,
                &name,
                &item(SEQUENCE, &[&time.concat()]),
                &name,
                &item(SEQUENCE, &[&ed25519, &public]),
                &item(0xa3, &[&more]),
            ],
        );
        let signature = item(BITS, &[&[0], pair.sign(&body).as_ref()]);
        let der = item(SEQUENCE, &[&body, &ed25519, &signature]);
        let private = item(OCTETS, &[&item(OCTETS, &[&self.0])]);
        let private = item(SEQUENCE, &[&item(INTEGER, &[&[0]]), &ed25519, &private]);
        let sum = CertificateSum(Sha256::digest(&der).into());
        Ok(Certificate { der, private, sum })
    }
}

#[cfg(test)]
mod tests {
    use rustls::{
        crypto::aws_lc_rs::sign::any_eddsa_type,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    };

    use super::*;

    /// 已配对的设备记着的就是它：对不上，它们就都连不上了。
    #[test]
    fn the_same_seed_always_gives_the_same_certificate() {
        let c = CertificateSeed([7; 32]).certificate().unwrap();
        assert_eq!(
            c.sum.to_string(),
            "fc5d1f615fd53199ec26893d06e32aad2c9366ef71e41a89f97586ed30afa96a"
        );
        assert_eq!(c.der, CertificateSeed([7; 32]).certificate().unwrap().der);
        assert_ne!(c.der, CertificateSeed([8; 32]).certificate().unwrap().der);
    }

    /// 真的能拿来建 TLS，签名、格式都有人核对。
    #[test]
    fn it_is_a_real_certificate() {
        let c = CertificateSeed::random().unwrap().certificate().unwrap();
        let key = PrivatePkcs8KeyDer::from(c.private.clone());
        any_eddsa_type(&key).unwrap();
        let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![c.der.into()], PrivateKeyDer::from(key))
            .unwrap();
    }
}
