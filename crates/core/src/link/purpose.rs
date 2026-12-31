//! 一条流的开头：先说用来做什么，对方答应了才算数。用途不同，后面的字节意思也不同。

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// 开头的一段 JSON 最长多少。
const MAX_HEAD: usize = 4 << 10;

/// 一条流用来做什么。旧版本认不出新加的，会拒绝，不会当成别的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// 一问一答，见 ask.rs
    Ask,
    /// 配对，见 pair.rs。还不认得的设备唯一能开的
    Pair,
    /// 转发一个端口，见 ports/。只写对方单子上的编号，地址由对方自己查
    Forward { port: String },
}

/// 连过来的说的第一句。
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Opening {
    pub purpose: Purpose,
}

/// 对它的答复。
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reply {
    Go,
    Refused(Refusal),
}

/// 为什么不接。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// 不认得这台设备：没有配对过，或已经移除
    Stranger,
    /// 认不出这个用途：那边的版本旧
    Purpose,
    /// 同时开着的太多
    Busy,
    /// 更新的版本才有的原因
    #[serde(other)]
    Other,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stranger => "那台设备不认得这一台，要重新配对",
            Self::Purpose => "那台设备的 wishledger 太旧，还不会做这件事",
            Self::Busy => "那台设备现在太忙",
            Self::Other => "那台设备没有接受",
        })
    }
}

/// 一段 JSON，前面 4 个字节是它的长度。
pub(crate) fn write_head(to: &mut impl Write, head: &impl Serialize) -> io::Result<()> {
    let json = serde_json::to_vec(head)?;
    if json.len() > MAX_HEAD {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "开头太长"));
    }
    let mut all = (json.len() as u32).to_be_bytes().to_vec();
    all.extend(json);
    to.write_all(&all)
}

/// 看不懂时是 `InvalidData`，断了是 `UnexpectedEof`。
pub(crate) fn read_head<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<T> {
    read_head_or_end(from)?.ok_or(io::ErrorKind::UnexpectedEof.into())
}

/// 对方一个字都没有说就好好说完了，是空的。
pub(super) fn read_head_or_end<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<Option<T>> {
    let mut length = [0; 4];
    if from.read(&mut length[..1])? == 0 {
        return Ok(None);
    }
    from.read_exact(&mut length[1..])?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_HEAD {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "开头太长"));
    }
    let mut json = vec![0; length];
    from.read_exact(&mut json)?;
    // 不用 `?`：JSON 缺了一半会被说成断了
    let head = serde_json::from_slice(&json);
    head.map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
