//! 网络的接口。实现它的不用保证安全：内容已经加密过，连到的是不是那台设备由安全层核对，
//! 所以换一种实现（iroh 换成别的、普通 TCP、蓝牙）不用重新配对。

use std::{net::SocketAddr, os::unix::net::UnixStream, time::Duration};

use serde::{Deserialize, Serialize};

use super::bytes32;

bytes32! {
    /// 网络公钥：网络靠它找到对方，可以换。不代表设备，代表设备的是 `devices::DeviceKey`。
    NetworkKey
}
bytes32! {
    /// 一张证书的 SHA-256。
    CertificateSum
}

/// 一台设备在网络上的哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub key: NetworkKey,
    /// 局域网里的，或从外面看到的
    pub ips: Vec<SocketAddr>,
    /// 经谁中转
    pub relay: Option<Relay>,
}

/// 一台帮忙连接的设备。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Relay {
    pub at: SocketAddr,
    /// 只认这一张证书
    pub certificate: CertificateSum,
}

/// 有人连进来了。
#[derive(Debug)]
pub struct Incoming {
    pub from: NetworkKey,
    pub stream: UnixStream,
}

/// 现在怎么连着对方。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// 直连时对方的地址；空的是经中转
    pub direct: Option<SocketAddr>,
    /// 一来一回
    pub round_trip: Duration,
}

/// 每条字节流是一对 socket 的一头，读写、只关一个方向、断开都和 TCP 一样。
pub trait Network: Send + Sync {
    /// 这台现在的网络地址。换了网络会变，要用时再问。
    fn address(&self) -> Result<Address, String>;
    /// 连到一个地址，得到一条字节流。连过去的一方要先说话，对方才知道有这条流。
    fn connect(&self, to: &Address, within: Duration) -> Result<UnixStream, String>;
    /// 等下一个连进来的。出错就是网络停了，不会再有。
    fn accept(&self) -> Result<Incoming, String>;
    /// 这台换了网络，或刚从睡眠中醒来。
    fn moved(&self);
    /// 没有连着是空的。
    fn route(&self, to: &NetworkKey) -> Option<Route>;
    /// 不用了：流都断开，`accept` 出错。丢掉它不一定停，别处可能还拿着。
    fn stop(&self);
    /// 用着哪个 UDP 端口，记下来下次还用；还不知道、没有端口的没有。
    fn port(&self) -> Option<u16>;
    /// 现在为什么用不了。不等它准备好。
    fn trouble(&self) -> Option<String>;
}
