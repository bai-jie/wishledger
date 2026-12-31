//! 配对：流的一种用途，也是还不认得的设备唯一能开的一种，而且只在这一台显示着配对码的时候。
//!
//! 1. 扫了码的一台连过来，出示口令，说自己叫什么、是什么设备、在哪里。它照码上的设备公钥核对过对方，
//!    所以口令只有对方看得到。
//! 2. 显示码的一台说口令对不对。对的话，两边显示同样的 4 位核对数字，等用户在显示码的那一台上同意。
//! 3. 同意了，那一台先记下对方，再告诉它让它做什么；它也记下，说一声就断开。
//!
//! 等的时候断了就再连一次，口令还是那一个：它第一次用过以后，只认那时的设备公钥。
//! 这里只有两边说的话，一次配对从头到尾到了哪一步在 `linking/pairing.rs`。

use std::{
    io,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

use ::aws_lc_rs::constant_time::verify_slices_are_equal;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

pub(crate) use super::purpose::{read_head, write_head};
use super::{
    ask::HANDSHAKE,
    network::Address,
    purpose::{Opening, Purpose, Refusal, Reply},
    relay::Pass,
    secure::{self, DeviceKey, Identity, Secure, Unsafe},
};
use crate::{
    builtin::changes::{hex, unhex},
    devices::{DeviceKind, DeviceRights},
};

/// 一次性口令，128 位，猜不出来。没有 `Debug`，免得写进日志。
#[derive(Clone, Copy, Eq)]
pub struct Password(pub [u8; 16]);

impl Password {
    pub fn random() -> Result<Self, String> {
        let mut all = [0; 16];
        getrandom::fill(&mut all).map_err(|e| format!("取不到随机数：{e}"))?;
        Ok(Self(all))
    }

    /// 帮忙连接的那台还不认得来配对的，中转凭它放行。由口令算出来：中转不可信，不给它口令本身。
    pub fn relay_word(&self) -> String {
        Pass::word(&hex(&self.0))
    }
}

impl PartialEq for Password {
    /// 花的时间看不出对了几个字节。
    fn eq(&self, other: &Self) -> bool {
        verify_slices_are_equal(&self.0, &other.0).is_ok()
    }
}

impl Serialize for Password {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // 出错时不带上内容
        let bytes = unhex(&String::deserialize(d)?).and_then(|b| b.try_into().ok());
        bytes.map(Self).ok_or(D::Error::custom("口令的样子不对"))
    }
}

/// 一台设备说自己是谁。没有人能作证，只拿来显示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    #[serde(deserialize_with = "kind")]
    pub kind: DeviceKind,
}

/// 更新的版本可能多几种，认不出的当作电脑。
pub fn kind<'de, D: Deserializer<'de>>(d: D) -> Result<DeviceKind, D::Error> {
    let said = String::deserialize(d)?;
    Ok(serde_json::from_value(said.into()).unwrap_or(DeviceKind::Computer))
}

/// 认不出的当作没有给：少说不多说。
pub fn rights<'de, D: Deserializer<'de>>(d: D) -> Result<DeviceRights, D::Error> {
    let said = String::deserialize(d)?;
    Ok(serde_json::from_value(said.into()).unwrap_or(DeviceRights::None))
}

/// 扫了码的一台说的第一句。
#[derive(Serialize, Deserialize)]
pub struct Knock {
    pub password: Password,
    pub who: Card,
    /// 以后到哪里找它
    pub at: Address,
}

/// 显示码的一台说的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    /// 口令对，等用户同意
    Wait(Card),
    /// 同意了，已经记下你；你能对它做什么
    Yes(#[serde(deserialize_with = "rights")] DeviceRights),
    No(No),
}

/// 为什么没有配成。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum No {
    /// 口令不对
    Wrong,
    /// 别的设备先用了这个口令
    Used,
    /// 过了时间，或那边不等了
    Over,
    /// 用户没有同意
    Declined,
    /// 更新的版本才有的原因
    #[serde(other)]
    Other,
}

/// 我也记下了。
#[derive(Serialize, Deserialize)]
pub struct Noted {}

/// 扫了码的一台没有配成。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// 断了，可以再连一次
    Lost(String),
    /// 它说的看不懂，再连也一样
    Unclear,
    /// 连到的不是码上的那一台
    WrongDevice,
    /// 它没有在等着配对，或版本太旧
    Refused(Refusal),
    No(No),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        const AGAIN: &str = "在那台设备上重新显示一个配对码，再试一次";
        match self {
            Self::Lost(why) => write!(f, "和那台设备断开了：{why}"),
            Self::Unclear => f.write_str("那台设备说的看不懂，两台的版本可能差得太多"),
            Self::WrongDevice => write!(f, "连到的不是显示配对码的那台设备。{AGAIN}"),
            Self::Refused(Refusal::Stranger) => write!(
                f,
                "那台设备现在没有等着配对：配对码可能过期了、用过了，或那一页已经关掉。{AGAIN}"
            ),
            Self::Refused(why) => write!(f, "{why}"),
            Self::No(No::Wrong) => write!(f, "这个配对码不能用了。{AGAIN}"),
            Self::No(No::Used) => write!(
                f,
                "这个配对码已经被别的设备用了。要是不是你自己的设备，在那台设备上点“不同意”，再重新显示一个"
            ),
            Self::No(No::Over) => write!(f, "等了太久，配对码过期了。{AGAIN}"),
            Self::No(No::Declined) => f.write_str("那台设备上没有同意"),
            Self::No(No::Other) => f.write_str("那台设备没有接受"),
        }
    }
}

impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Self {
        Self::Lost(match e.kind() {
            io::ErrorKind::TimedOut => "太久没有动静".into(),
            io::ErrorKind::InvalidData => return Self::Unclear,
            _ => "连接断了".into(),
        })
    }
}

/// 扫了码的一台：在连好的流上核对那一台、出示口令。返回等着答复的流，和那一台说它是谁。
/// `found`：核对过就是那一台，改成真；之后断了，口令可能已经交到了，只有这一台能用它再来。
pub fn knock(
    stream: UnixStream,
    me: &Identity,
    to: DeviceKey,
    knock: &Knock,
    found: &mut bool,
) -> Result<(Secure, Card), Failed> {
    let mut s = secure::connect(stream, me, to, HANDSHAKE).map_err(|e| match e {
        Unsafe::WrongDevice => Failed::WrongDevice,
        e @ (Unsafe::Cut | Unsafe::Failed(_)) => Failed::Lost(e.to_string()),
    })?;
    *found = true;
    s.until(Some(Instant::now() + HANDSHAKE));
    let purpose = Purpose::Pair;
    write_head(&mut s.writing, &Opening { purpose })?;
    if let Reply::Refused(why) = read_head(&mut s.reading)? {
        return Err(Failed::Refused(why));
    }
    write_head(&mut s.writing, knock)?;
    match read_head(&mut s.reading)? {
        Said::Wait(card) => Ok((s, card)),
        Said::No(why) => Err(Failed::No(why)),
        Said::Yes(_) => Err(io::Error::from(io::ErrorKind::InvalidData).into()),
    }
}

/// 等到那边的用户答复，返回那一台让这一台做什么。
pub fn answer(s: &mut Secure, until: Instant) -> Result<DeviceRights, Failed> {
    s.until(Some(until));
    match read_head(&mut s.reading)? {
        Said::Yes(rights) => Ok(rights),
        Said::No(why) => Err(Failed::No(why)),
        Said::Wait(_) => Err(io::Error::from(io::ErrorKind::InvalidData).into()),
    }
}

/// 说一声我也记下了，就不再说别的。
pub fn noted(s: &mut Secure) -> Result<(), String> {
    s.until(Some(Instant::now() + LAST));
    write_head(&mut s.writing, &Noted {}).map_err(|e| Failed::from(e).to_string())
}

/// 最后一句，两边各说各的，最多多久。
pub const LAST: Duration = Duration::from_secs(10);
