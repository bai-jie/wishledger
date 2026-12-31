//! 配对码：一台显示成二维码、也能粘贴的一串字，另一台照着它连过来。
//!
//! 里面有这一台的设备公钥、在网络上的哪里、一次性口令。公钥是从屏幕上直接拿到的，网络上没人能掉包；
//! 看到这一串的人都能来配对，所以口令很快失效、只能用一次，还要用户看过再同意（pair.rs）。
//!
//! 字节的次序：版本，设备公钥，网络公钥，口令，几个地址，中转，前面全部的校验和。写成 base32：
//! 整串都是二维码“字母数字”那一种字，格子比小写的少，隔着屏幕、在终端里都好扫。

use std::net::{IpAddr, SocketAddr};

use sha2::{Digest, Sha256};

use super::{
    network::{Address, CertificateSum, NetworkKey, Relay},
    pair::Password,
    secure::DeviceKey,
};

const HEAD: &str = "WISHLEDGER:PAIR:";
/// 字节的次序变了就加一：旧的版本会说要先更新。
const VERSION: u8 = 1;
/// 最多放几个地址，再多二维码太密。
const MOST: usize = 6;
/// 校验和取前几个字节：只为看出没有贴全、贴错了。
const SUM: usize = 4;
/// base32 的字（RFC 4648），末尾不补 `=`。
const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

#[derive(Clone, PartialEq, Eq)]
pub struct Code {
    pub device: DeviceKey,
    pub at: Address,
    pub password: Password,
}

/// 为什么读不出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    NotACode,
    Damaged,
    Newer,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotACode => {
                "这不是配对码。配对码是一长串字，开头是 WISHLEDGER:PAIR:，在另一台设备的“我的设备”里点“加一台”就有"
            }
            Self::Damaged => "配对码不完整，或有几个字不对。请整串复制，再试一次",
            Self::Newer => "那台设备的 wishledger 比这一台新，认不出它的配对码。先更新这一台",
        })
    }
}

/// 局域网里的在前：配对时两台多半在一起。
fn rank(at: &SocketAddr) -> u8 {
    match at.ip() {
        IpAddr::V4(ip) if ip.is_loopback() => 4,
        IpAddr::V4(ip) if ip.is_private() => 0,
        IpAddr::V4(ip) if ip.is_link_local() => 3,
        IpAddr::V4(_) => 1,
        IpAddr::V6(ip) if ip.is_loopback() || ip.is_unicast_link_local() => 4,
        IpAddr::V6(_) => 2,
    }
}

fn put(out: &mut Vec<u8>, at: &SocketAddr) {
    match at.ip() {
        IpAddr::V4(ip) => {
            out.push(4);
            out.extend(ip.octets());
        }
        IpAddr::V6(ip) => {
            out.push(6);
            out.extend(ip.octets());
        }
    }
    out.extend(at.port().to_be_bytes());
}

/// 一段一段往后取，不够了就没有。
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (first, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*first)
    }
    fn one(&mut self) -> Option<u8> {
        self.take::<1>().map(|[b]| b)
    }
    fn at(&mut self) -> Option<SocketAddr> {
        let ip: IpAddr = match self.one()? {
            4 => self.take::<4>()?.into(),
            6 => self.take::<16>()?.into(),
            _ => return None,
        };
        Some((ip, u16::from_be_bytes(self.take()?)).into())
    }
}

fn base32(bytes: &[u8]) -> String {
    let (mut out, mut held, mut bits) = (String::new(), 0_u32, 0);
    for b in bytes {
        held = held << 8 | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(LETTERS[(held >> bits) as usize & 31].into());
        }
        held &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(LETTERS[(held << (5 - bits)) as usize & 31].into());
    }
    out
}

fn unbase32(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut held, mut bits) = (vec![], 0_u32, 0);
    for b in text.bytes() {
        held = held << 5 | LETTERS.iter().position(|l| *l == b)? as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    // 末尾凑数的都是零
    (bits < 5 && held == 0).then_some(out)
}

impl Code {
    /// 给人看、给人复制的一串，也是二维码里的内容。
    pub fn text(&self) -> String {
        let mut out = vec![VERSION];
        out.extend(self.device.0);
        out.extend(self.at.key.0);
        out.extend(self.password.0);
        let mut ips = self.at.ips.clone();
        ips.sort_by_key(rank);
        // 连不到的（只在自己这一台上有意义的），有别的就不放
        if ips.iter().any(|i| rank(i) < 4) {
            ips.retain(|i| rank(i) < 4);
        }
        ips.truncate(MOST);
        out.push(ips.len() as u8);
        ips.iter().for_each(|at| put(&mut out, at));
        match &self.at.relay {
            None => out.push(0),
            Some(r) => {
                out.push(1);
                put(&mut out, &r.at);
                out.extend(r.certificate.0);
            }
        }
        let sum = Sha256::digest(&out);
        out.extend(&sum[..SUM]);
        format!("{HEAD}{}", base32(&out))
    }

    /// 读粘贴来的、扫出来的。不分大小写，中间的空格、换行不管。
    pub fn read(text: &str) -> Result<Self, Unreadable> {
        let text: String = (text.chars().filter(|c| !c.is_whitespace()))
            .take(2000)
            .collect();
        let text = text.to_ascii_uppercase();
        let (_, inside) = text.split_once(HEAD).ok_or(Unreadable::NotACode)?;
        let bytes = unbase32(inside).ok_or(Unreadable::Damaged)?;
        match bytes.first() {
            Some(v) if *v > VERSION => return Err(Unreadable::Newer),
            Some(&VERSION) => {}
            _ => return Err(Unreadable::Damaged),
        }
        let end = bytes.len().saturating_sub(SUM);
        let (all, sum) = bytes.split_at(end);
        if Sha256::digest(all)[..SUM] != *sum {
            return Err(Unreadable::Damaged);
        }
        Self::from_bytes(Bytes(&all[1..])).ok_or(Unreadable::Damaged)
    }

    fn from_bytes(mut b: Bytes) -> Option<Self> {
        let device = DeviceKey(b.take()?);
        let key = NetworkKey(b.take()?);
        let password = Password(b.take()?);
        let ips = (0..b.one()?).map(|_| b.at()).collect::<Option<_>>()?;
        let relay = match b.one()? {
            0 => None,
            1 => Some(Relay {
                at: b.at()?,
                certificate: CertificateSum(b.take()?),
            }),
            _ => return None,
        };
        let at = Address { key, ips, relay };
        b.0.is_empty().then_some(Self {
            device,
            at,
            password,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qr::Qr;

    fn sample(ips: &[&str], relay: bool) -> Code {
        Code {
            device: DeviceKey(std::array::from_fn(|i| i as u8)),
            at: Address {
                key: NetworkKey([0xff; 32]),
                ips: ips.iter().map(|i| i.parse().unwrap()).collect(),
                relay: relay.then(|| Relay {
                    at: "203.0.113.7:4433".parse().unwrap(),
                    certificate: CertificateSum([7; 32]),
                }),
            },
            password: Password([0xa5; 16]),
        }
    }

    #[test]
    fn what_is_written_can_be_read_back() {
        for (ips, relay) in [
            (vec![], false),
            (vec!["192.168.1.7:51820"], false),
            (vec!["192.168.1.7:51820", "[2001:db8::7]:51820"], true),
        ] {
            let code = sample(&ips, relay);
            let text = code.text();
            assert!(Code::read(&text) == Ok(code.clone()), "{text}");
            // 聊天软件会换行、改成小写，前面还可能有别的字
            let folded: String = (text.to_lowercase().as_bytes().chunks(20))
                .map(|c| format!("{}\n", std::str::from_utf8(c).unwrap()))
                .collect();
            assert!(Code::read(&format!("配对码：\n {folded}")) == Ok(code));
            // 二维码不用小写的那种，格子才少
            let size = Qr::new(&text).unwrap().size;
            assert!(size <= if relay { 61 } else { 49 }, "{size}");
        }
    }

    #[test]
    fn the_near_ones_come_first() {
        let many = [
            "127.0.0.1:1",
            "[fe80::1]:1",
            "[2001:db8::7]:1",
            "203.0.113.7:1",
            "169.254.1.1:1",
            "10.0.0.1:1",
            "192.168.1.7:1",
            "172.17.0.1:1",
            "192.168.1.8:1",
        ];
        let ips = Code::read(&sample(&many, false).text()).unwrap().at.ips;
        let ips: Vec<_> = ips.iter().map(ToString::to_string).collect();
        let want = [
            "10.0.0.1:1",
            "192.168.1.7:1",
            "172.17.0.1:1",
            "192.168.1.8:1",
            "203.0.113.7:1",
            "[2001:db8::7]:1",
        ];
        assert_eq!(ips, want);
        // 没有别的，才用自己这一台的
        let own = sample(&["127.0.0.1:1"], false);
        assert_eq!(Code::read(&own.text()).unwrap().at.ips.len(), 1);
    }

    #[test]
    fn says_what_is_wrong_with_it() {
        let text = sample(&["192.168.1.7:51820"], false).text();
        let why = |t: &str| Code::read(t).err();
        assert_eq!(why(""), Some(Unreadable::NotACode));
        assert_eq!(why("https://example.com/"), Some(Unreadable::NotACode));
        // 少几个字、错一个字、多几个字
        for n in [0, 1, 2, 30, text.len() - HEAD.len() - 1] {
            assert_eq!(why(&text[..HEAD.len() + n]), Some(Unreadable::Damaged));
        }
        for i in HEAD.len() + 2..text.len() {
            let other = if &text[i..i + 1] == "Q" { "R" } else { "Q" };
            let wrong = format!("{}{other}{}", &text[..i], &text[i + 1..]);
            assert_eq!(why(&wrong), Some(Unreadable::Damaged), "{i}");
        }
        assert_eq!(why(&format!("{text}AB")), Some(Unreadable::Damaged));
        assert_eq!(why(&format!("{text}。")), Some(Unreadable::Damaged));
        let mut newer = vec![VERSION + 1];
        newer.extend([1, 2, 3]);
        let newer = format!("{HEAD}{}", base32(&newer));
        assert_eq!(why(&newer), Some(Unreadable::Newer));
    }
}
