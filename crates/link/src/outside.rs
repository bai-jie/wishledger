//! “从外面看，我的地址是什么”。问的是帮忙连接的那台设备，它有公网地址，看到的就是我的路由器给的那个；
//! 告诉了对方，两边才能同时往对方的路由器上打洞，变成直连。
//!
//! 走的是同一个 UDP 端口上的另一种连接，所以两边都证明过自己的网络公钥：只回答名单里的，陌生人问不到。

use std::{net::SocketAddr, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, EndpointId, TransportAddr,
    endpoint::{Connection, VarInt},
};
use tokio::time::timeout;
use wishledger_core::link::network::Helping;

pub const ALPN: &[u8] = b"wishledger-where/1";
const PATIENCE: Duration = Duration::from_secs(5);

fn seen(c: &Connection) -> Option<SocketAddr> {
    let paths = c.paths();
    paths.iter().find_map(|p| match p.remote_addr() {
        TransportAddr::Ip(a) => Some(*a),
        _ => None,
    })
}

/// 告诉它。已经核对过它在名单里。
pub async fn answer(c: Connection) {
    let told = async {
        let (mut send, _) = c.accept_bi().await.ok()?;
        let seen = seen(&c)?.to_string();
        send.write_all(seen.as_bytes()).await.ok()?;
        send.finish().ok()?;
        // 它收到了会断开
        c.closed().await;
        Some(())
    };
    let _ = timeout(PATIENCE, told).await;
    c.close(VarInt::from_u32(0), b"");
}

/// 问一次。问不到多半是那边的防火墙没有放行 UDP，或这边的网络不让用 UDP。
pub async fn ask(endpoint: &Endpoint, helping: &Helping) -> Option<SocketAddr> {
    let key = EndpointId::from_bytes(&helping.host?.0).ok()?;
    let at = EndpointAddr::from_parts(key, [TransportAddr::Ip(helping.relay.at)]);
    let asked = async {
        let c = endpoint.connect(at, ALPN).await.ok()?;
        let (mut send, mut recv) = c.open_bi().await.ok()?;
        send.finish().ok()?;
        let said = recv.read_to_end(64).await.ok();
        c.close(VarInt::from_u32(0), b"");
        String::from_utf8(said?).ok()?.parse().ok()
    };
    timeout(PATIENCE, asked).await.ok()?
}
