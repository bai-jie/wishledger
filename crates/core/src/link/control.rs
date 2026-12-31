//! 核心和网络进程之间说的话：一对 socket，一行一个 JSON。
//!
//! 每条字节流另是一对 socket，由核心造好，把一头跟着消息交过去（`SCM_RIGHTS`）。核心从不收 fd，
//! 所以那边塞不进来别的东西。网络进程说的都不可信：长度有上限，看不懂就当它坏了。

use std::{
    collections::VecDeque,
    io::{self, BufRead, IoSlice, IoSliceMut, Read, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
};

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use serde::{Deserialize, Serialize};

use super::network::{Address, NetworkKey, Relay, Route};

/// 一行最长多少。
pub const MAX_LINE: usize = 16 << 10;

/// 核心说的。带 `id` 的都有一句答复。里面有网络私钥，所以不能打印。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToNetwork {
    /// 第一句
    Start(Start),
    /// 连过去。跟着一个 fd
    Connect { id: u64, to: Address, seconds: u64 },
    /// 接下 `Incoming` 说的那一条。跟着一个 fd
    Take { id: u64, incoming: u64 },
    /// 不接
    Refuse { incoming: u64 },
    /// 换了网络，或刚从睡眠中醒来
    Moved,
    /// 现在怎么连着它
    Route { id: u64, key: NetworkKey },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// 网络私钥，不是设备私钥
    pub key: NetworkSeed,
    /// 最好用这个 UDP 端口，0 是随便；用不了就另找一个
    pub port: u16,
    /// 能经谁中转。空的就只用 UDP
    pub relays: Vec<Relay>,
}

/// 网络私钥（Ed25519 的种子），可以换。不能打印。
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct NetworkSeed(pub [u8; 32]);

impl NetworkSeed {
    pub fn random() -> Result<Self, String> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("取不到随机数：{e}"))?;
        Ok(Self(seed))
    }
}

impl ToNetwork {
    fn carries_fd(&self) -> bool {
        matches!(self, Self::Connect { .. } | Self::Take { .. })
    }
}

/// 网络进程说的。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FromNetwork {
    /// 准备好了，或地址变了。`port` 是这台用的 UDP 端口，重新启动时还用它
    Address {
        address: Address,
        port: u16,
    },
    /// `Connect`、`Take` 成了，字节从那条流走
    Open {
        id: u64,
    },
    Failed {
        id: u64,
        reason: String,
    },
    Incoming {
        incoming: u64,
        from: NetworkKey,
    },
    Route {
        id: u64,
        route: Option<Route>,
    },
    /// 启动不了，说完就退出
    Broken(String),
}

fn line(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    match line.len() > MAX_LINE {
        true => Err(io::Error::new(io::ErrorKind::InvalidInput, "一行太长")),
        false => Ok(line),
    }
}

/// 核心发一行，`fd` 跟着第一个字节过去。两行不能同时发，由调用的人锁着。
pub fn send(to: &UnixStream, message: &ToNetwork, fd: Option<&UnixStream>) -> io::Result<()> {
    debug_assert_eq!(message.carries_fd(), fd.is_some());
    let line = line(message)?;
    let fds = fd.map(|f| [f.as_fd()]);
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if let Some(fds) = &fds {
        control.push(SendAncillaryMessage::ScmRights(fds));
    }
    let sent = rustix::io::retry_on_intr(|| {
        sendmsg(to, &[IoSlice::new(&line)], &mut control, SendFlags::empty())
    })?;
    (&mut &*to).write_all(&line[sent..])
}

/// 网络进程发一行。
pub fn say(to: &UnixStream, message: &FromNetwork) -> io::Result<()> {
    (&mut &*to).write_all(&line(message)?)
}

/// 核心读一行。对方关了是 `UnexpectedEof`，太长、看不懂是 `InvalidData`。
pub fn hear(from: &mut impl BufRead) -> io::Result<FromNetwork> {
    let mut line = vec![];
    from.take(MAX_LINE as u64).read_until(b'\n', &mut line)?;
    match line.pop() {
        None => Err(io::ErrorKind::UnexpectedEof.into()),
        Some(b'\n') => serde_json::from_slice(&line)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
        Some(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "一行没有说完")),
    }
}

/// 网络进程读核心说的，连同跟着来的 fd。
pub struct Orders {
    from: UnixStream,
    text: Vec<u8>,
    fds: VecDeque<OwnedFd>,
}

impl Orders {
    pub fn new(from: UnixStream) -> Self {
        Self {
            from,
            text: vec![],
            fds: VecDeque::new(),
        }
    }

    /// 回答往这里说。
    pub fn answer_to(&self) -> io::Result<UnixStream> {
        self.from.try_clone()
    }

    /// 核心关了、退出了，就是空的。
    pub fn read(&mut self) -> io::Result<Option<(ToNetwork, Option<OwnedFd>)>> {
        let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what);
        loop {
            if let Some(end) = self.text.iter().position(|b| *b == b'\n') {
                let message: ToNetwork = serde_json::from_slice(&self.text[..end])?;
                self.text.drain(..=end);
                if !message.carries_fd() {
                    return Ok(Some((message, None)));
                }
                // fd 跟着那一行的第一个字节，读完这一行时一定已经到了，次序也一样
                let fd = self.fds.pop_front().ok_or_else(|| bad("没有收到 fd"))?;
                return Ok(Some((message, Some(fd))));
            }
            if self.text.len() > MAX_LINE {
                return Err(bad("一行太长"));
            }
            if !self.more()? {
                return Ok(None);
            }
        }
    }

    fn more(&mut self) -> io::Result<bool> {
        // 收到就设成执行别的程序时关掉。Mac 没有这个标志，不过这个进程不执行别的程序
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = RecvFlags::CMSG_CLOEXEC;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = RecvFlags::empty();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(8))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let mut chunk = [0; 4096];
        let got = rustix::io::retry_on_intr(|| {
            recvmsg(
                &self.from,
                &mut [IoSliceMut::new(&mut chunk)],
                &mut control,
                flags,
            )
        })?;
        for m in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = m {
                self.fds.extend(fds);
            }
        }
        if got.flags.contains(ReturnFlags::CTRUNC) {
            return Err(io::Error::other("fd 没有收全"));
        }
        self.text.extend_from_slice(&chunk[..got.bytes]);
        Ok(got.bytes > 0)
    }
}
