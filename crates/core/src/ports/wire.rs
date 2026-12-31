//! 两台之间说的话。A 在流的用途里只写条目的编号（`Purpose::Forward`），B 自己查单子、连好了，
//! 答一句 [`Answer`]，之后就是原样的字节，两个方向各自说完。
//!
//! 有哪些条目给了对方用 [`PATH`] 问，一问一答。

use serde::{Deserialize, Serialize};

pub(crate) const PATH: &str = "/ports";
/// 问的内容最多多大：没有内容。
pub(crate) const MOST: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Answer {
    Connected,
    No(Why),
}

/// 为什么连不上。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Why {
    /// 没有这一条，或没有给这台设备用；不说是哪一种
    NotGiven,
    /// 不是本机、局域网的地址，或是 wishledger 自己的端口
    NotAllowed,
    /// 主机名找不到
    NotFound,
    /// 那台机器没有回应
    Down,
    /// 那台机器在，但这个端口没有程序在听
    Nobody,
    /// 同时开着的太多
    Busy,
    /// 更新的版本才有的原因
    #[serde(other)]
    Other,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotGiven => "那台设备没有给你用这一条，或已经收回了",
            Self::NotAllowed => "那台设备不许连这个地址：只能是它自己和它的局域网",
            Self::NotFound => "那台设备找不到这个主机名",
            Self::Down => "要连的机器没有回应，可能没有开机",
            Self::Nobody => "要连的机器开着，但这个端口没有程序在听，要连的服务可能没有打开",
            Self::Busy => "同时开着的连接太多",
            Self::Other => "那台设备没有连上",
        })
    }
}

/// 给了对方的一条，它看得到的只有这些：不说局域网里的地址。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Given {
    pub id: String,
    pub name: String,
    /// 原来的端口
    pub port: u16,
    /// 就是那台设备自己；否则是它局域网里的另一台
    pub here: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct AllGiven {
    pub ports: Vec<Given>,
}
