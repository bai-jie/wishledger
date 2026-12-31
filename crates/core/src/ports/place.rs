//! 能连到哪里：只有这台电脑和局域网。每次连都重新解析、全部核对，再照核对过的地址连，
//! 不会核对的是一个、连的是另一个。

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::mpsc,
    time::Duration,
};

use super::{own, wire::Why};

/// 等域名解析多久。
const RESOLVE: Duration = Duration::from_secs(8);
/// 连一个地址等多久，最多试几个。
const CONNECT: Duration = Duration::from_secs(4);
const TRIES: usize = 4;
const MAX_HOST: usize = 253;

const HERE: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

/// 回环、私有网段、链路本地、IPv6 的 ULA。没有列出来的都不行；云主机问元数据的地址（里面有
/// 那台主机的凭据）也在链路本地和 ULA 里，连同它旁边的一起去掉。
pub(super) fn allowed(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let metadata = matches!(ip.octets(), [169, 254, 169 | 170, _]);
            (ip.is_loopback() || ip.is_private() || ip.is_link_local()) && !metadata
        }
        IpAddr::V6(ip) => {
            let metadata = matches!(ip.segments(), [0xfd00, 0x0ec2, ..] | [0xfd20, 0x00ce, ..]);
            (ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()) && !metadata
        }
    }
}

/// 是不是 wishledger 自己在听的：连进去就等于坐在这台电脑前打开它的界面，或经这一台再去连第三台。
fn is_ours(to: SocketAddr) -> bool {
    own::is(to.port()) && is_here(to)
}

/// 是不是这台电脑自己的地址：别的机器上碰巧同一个端口的不算。
fn is_here(mut to: SocketAddr) -> bool {
    to.set_port(0);
    to.ip().is_loopback() || UdpSocket::bind(to).is_ok()
}

/// 有一个不行就都不行：不能靠运气连到行的那个。
pub(super) fn check(found: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, Why> {
    let found: Vec<_> = (found.into_iter())
        .map(|mut a| {
            // 写成 IPv6 样子的 IPv4；真的 IPv6 要留着是哪块网卡
            if let ip @ IpAddr::V4(_) = a.ip().to_canonical() {
                a = SocketAddr::new(ip, a.port());
            }
            a
        })
        .collect();
    if found.is_empty() {
        return Err(Why::NotFound);
    }
    match found.iter().all(|a| allowed(a.ip()) && !is_ours(*a)) {
        true => Ok(found),
        false => Err(Why::NotAllowed),
    }
}

/// 现在在哪里，已经核对过。`host` 空的是这台电脑。
fn find(host: Option<&str>, port: u16) -> Result<Vec<SocketAddr>, Why> {
    let Some(host) = host else {
        return check(HERE.map(|ip| SocketAddr::new(ip, port)).into());
    };
    let (done, answer) = mpsc::channel();
    let host = host.to_string();
    // 解析可能卡很久，又停不下来
    std::thread::spawn(move || {
        let found = (host.as_str(), port).to_socket_addrs();
        let _ = done.send(found.map(Iterator::collect).unwrap_or_default());
    });
    check(answer.recv_timeout(RESOLVE).unwrap_or_default())
}

/// 连过去。
pub(super) fn connect(host: Option<&str>, port: u16) -> Result<TcpStream, Why> {
    let mut why = Why::Down;
    for at in find(host, port)?.iter().take(TRIES) {
        match TcpStream::connect_timeout(at, CONNECT) {
            // 没有人听的端口，连的时候自己碰巧用了同一个，就会连上自己
            Ok(s) if s.local_addr().ok() == s.peer_addr().ok() => why = Why::Nobody,
            // 核对以后才开始听的，在这里拦住：连得上时它已经记着了
            Ok(_) if is_ours(*at) => return Err(Why::NotAllowed),
            Ok(s) => return Ok(s),
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => why = Why::Nobody,
            Err(_) => {}
        }
    }
    Err(why)
}

/// 用户填的地址能不能用；空的、说的就是这台电脑的，返回空的。名称在连的时候才解析。
pub(super) fn read_host(host: &str, port: u16) -> Result<Option<String>, String> {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if port == 0 {
        return Err("端口要写 1 到 65535 的数".into());
    }
    let here = host.is_empty() || host.eq_ignore_ascii_case("localhost");
    let number = host.split('%').next().unwrap_or(host);
    let ip: Option<IpAddr> = match here {
        true => Some(HERE[0]),
        false => number.parse().ok(),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-_".contains(c);
    if ip.is_none() && (host.len() > MAX_HOST || !host.chars().all(plain)) {
        return Err("地址只写 IP 或主机名，如 192.168.1.20，不要带 http:// 和端口".into());
    }
    match ip.map(|ip| check(vec![SocketAddr::new(ip, port)])) {
        Some(Err(_)) if ip.is_some_and(allowed) => {
            Err("这个端口是 wishledger 自己在用的，不能给别的设备".into())
        }
        Some(Err(_)) => Err(
            "只能是这台电脑或局域网里的地址，如 192.168.1.20；公网的、云主机内部的都不行".into(),
        ),
        _ => Ok((!here).then(|| host.into())),
    }
}
