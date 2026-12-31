//! 自己的设备之间说的、要签名的话：介绍一台新的、移除了一台。什么时候说、听了怎么办在 `linking/words.rs`。
//!
//! 用设备私钥签名。签的是一句固定的话接上原文：这句话写死了用途和版本，别处的签名挪不过来，
//! 这里的签名也不能当作别的用（TLS 签的以 64 个空格开头）。核对过签名才去读原文。

use ::aws_lc_rs::{pbkdf2, signature};
use serde::{Deserialize, Serialize};

use super::{
    network::Address,
    secure::{DeviceKey, Identity},
};
use crate::{
    builtin::changes::{hex, unhex},
    devices::DeviceKind,
};

/// 用途和版本。以后不兼容的改动换一个数字。
const USE: &[u8] = b"wishledger word between own devices 1\0";
/// 编号到不了这么大；网页里的数再大也不准了。
pub const LARGEST: i64 = 1_000_000_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    /// 谁说的
    pub from: DeviceKey,
    /// 说给谁：别的设备拿去没有用
    pub to: DeviceKey,
    /// 说的是哪一台
    pub about: DeviceKey,
    /// 同一台说给同一台的，一句比一句大
    pub number: i64,
    /// 说的那台的时间（毫秒）。两台的钟可能不一样，不拿来判断
    pub time: i64,
    pub act: Act,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    /// 我和它当面配对过，它也是你的设备
    Introduce {
        /// 它自己报的名字
        name: String,
        #[serde(deserialize_with = "super::pair::kind")]
        kind: DeviceKind,
        at: Address,
    },
    /// 用户在我这里移除了它
    Remove {},
}

/// 送过去的样子。
#[derive(Serialize, Deserialize)]
struct Signed {
    said: String,
    signature: String,
}

fn whole(said: &str) -> Vec<u8> {
    [USE, said.as_bytes()].concat()
}

/// 签好名，可以送过去了。
pub fn sign(me: &Identity, word: &Word) -> Vec<u8> {
    let said = serde_json::to_string(word).expect("能写成 JSON");
    let signature = hex(&me.sign(&whole(&said)));
    serde_json::to_vec(&Signed { said, signature }).expect("能写成 JSON")
}

/// `from` 交来一句说给 `me` 的。签名、谁说的、说给谁都对，才有。
pub fn check(from: &DeviceKey, me: &DeviceKey, body: &[u8]) -> Option<Word> {
    let s: Signed = serde_json::from_slice(body).ok()?;
    let key = signature::UnparsedPublicKey::new(&signature::ED25519, from.0);
    key.verify(&whole(&s.said), &unhex(&s.signature)?).ok()?;
    let word: Word = serde_json::from_str(&s.said).ok()?;
    let right = word.from == *from && word.to == *me && (1..LARGEST).contains(&word.number);
    (right && word.about != *from).then_some(word)
}

/// 两把设备公钥对应的一串数字，在两台上算出来一样。
///
/// 配对时的核对数字由连接算出来，这里两台还没有连过，只能由公钥算：想冒充的人可以不停地换自己的公钥去凑，
/// 所以长得多（16 位），每试一次也要算十万遍。
pub fn digits(a: &DeviceKey, b: &DeviceKey) -> String {
    let (first, last) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let mut out = [0; 8];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        100_000.try_into().expect("不是 0"),
        b"wishledger digits of two devices 1",
        &[first.0, last.0].concat(),
        &mut out,
    );
    let n = u64::from_be_bytes(out) % 10_u64.pow(16);
    let part = |i: u32| n / 10_u64.pow(4 * i) % 10_000;
    format!(
        "{:04} {:04} {:04} {:04}",
        part(3),
        part(2),
        part(1),
        part(0)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::network::NetworkKey;

    fn one() -> Identity {
        Identity::generate().unwrap().1
    }

    #[test]
    fn a_word_is_good_only_from_its_signer_to_its_reader() {
        let (a, b, c) = (one(), one(), one());
        let word = |from: DeviceKey, to, about, number| Word {
            from,
            to,
            about,
            number,
            time: 1,
            act: Act::Introduce {
                name: "手机".into(),
                kind: DeviceKind::Phone,
                at: Address {
                    key: NetworkKey([1; 32]),
                    ips: vec![],
                    relay: None,
                },
            },
        };
        let good = word(a.key(), b.key(), c.key(), 1);
        let body = sign(&a, &good);
        assert_eq!(check(&a.key(), &b.key(), &body), Some(good.clone()));
        // 转给别人、由别人转交
        assert_eq!(check(&a.key(), &c.key(), &body), None);
        assert_eq!(check(&c.key(), &b.key(), &body), None);
        // 写着是 a 说的，却是 c 签的
        assert_eq!(check(&a.key(), &b.key(), &sign(&c, &good)), None);
        assert_eq!(check(&c.key(), &b.key(), &sign(&c, &good)), None);
        // 改一个字
        let text = String::from_utf8(body).unwrap();
        let changed = text.replace("手机", "电脑");
        assert_ne!(text, changed);
        assert_eq!(check(&a.key(), &b.key(), changed.as_bytes()), None);
        // 介绍自己、编号不对
        for w in [
            word(a.key(), b.key(), a.key(), 1),
            word(a.key(), b.key(), c.key(), 0),
            word(a.key(), b.key(), c.key(), LARGEST),
        ] {
            assert_eq!(check(&a.key(), &b.key(), &sign(&a, &w)), None, "{w:?}");
        }
        // 没有带上用途的签名不算
        let said = serde_json::to_string(&good).unwrap();
        let signature = hex(&a.sign(said.as_bytes()));
        let bare = serde_json::to_vec(&Signed { said, signature }).unwrap();
        assert_eq!(check(&a.key(), &b.key(), &bare), None);
    }

    #[test]
    fn both_sides_see_the_same_digits() {
        let (a, b, c) = (one().key(), one().key(), one().key());
        assert_eq!(digits(&a, &b), digits(&b, &a));
        assert_ne!(digits(&a, &b), digits(&a, &c));
        assert_eq!(digits(&a, &b).len(), 19);
        // 换了算法，两台不同版本的就对不上了
        let fixed = digits(&DeviceKey([1; 32]), &DeviceKey([2; 32]));
        assert_eq!(fixed, "2720 3457 9589 4041");
    }
}
