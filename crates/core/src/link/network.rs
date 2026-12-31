//! 网络的接口。实现它的不用保证安全：内容已经加密过，连到的是不是那台设备由安全层核对，
//! 所以换一种实现（iroh 换成别的、普通 TCP、蓝牙）不用重新配对。

use std::{
    net::{IpAddr, SocketAddr},
    os::unix::net::UnixStream,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{bytes32, control::Known};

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

impl Relay {
    /// 它的名字，由证书的校验和得来：换了地址、IPv4 和 IPv6 都有，也还是同一台。
    /// 域名系统里没有这个名字，网络进程自己把它对到地址。
    pub fn name(&self) -> String {
        format!("{}.invalid", &self.certificate.to_string()[..32])
    }

    /// 连它的一方会签上这个网址，别的中转就不能拿着签名来冒充。
    pub fn url(&self) -> String {
        format!("https://{}:{}", self.name(), self.at.port())
    }
}

/// 这台要用的一台帮忙连接的设备。
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Helping {
    pub relay: Relay,
    /// 它自己的网络公钥。知道了才能问它“从外面看，我的地址是什么”；没有就只能中转
    pub host: Option<NetworkKey>,
    /// 还不在它的名单里时，凭它临时放行（`relay::Pass`）
    pub pass: Option<String>,
    /// 它在自己的局域网里的地址，端口一样。和它在同一个局域网里时，路由器可能不让连它的公网地址。
    /// 别的局域网里也可能有一台是这个地址，所以要先看证书对不对
    pub near: Vec<IpAddr>,
}

impl From<Relay> for Helping {
    fn from(relay: Relay) -> Self {
        Self {
            relay,
            host: None,
            pass: None,
            near: vec![],
        }
    }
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
    /// 要停了：已经交给它的都送到再返回，等不了多久。之后还要 `stop`。
    fn leave(&self) {}
    /// 用着哪个 UDP 端口，记下来下次还用；还不知道、没有端口的没有。
    fn port(&self) -> Option<u16>;
    /// 现在为什么用不了。不等它准备好。
    fn trouble(&self) -> Option<String>;
    /// 换成这份名单，马上生效：以前认得、现在不认得的断开。
    fn known(&self, _: Known) {}
    /// 用这张证书的那台帮忙连接的，换了局域网地址。已经连着的不断。
    fn near(&self, _: CertificateSum, _: Vec<IpAddr>) {}
}
