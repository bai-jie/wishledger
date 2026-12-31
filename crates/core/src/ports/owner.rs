//! 本机的谁能用打开的端口：只有和 wishledger 同一个用户的程序。Linux 上查内核的表；安卓（10 以后）不让看，
//! Mac 没有这张表，查不了，要告诉用户。

use std::net::SocketAddr;

/// 这个系统上查得了吗。
pub(crate) const CHECKED: bool = cfg!(target_os = "linux");

#[cfg(not(target_os = "linux"))]
pub(super) fn is_ours(client: SocketAddr, _: SocketAddr) -> bool {
    client.ip().is_loopback()
}

/// 连过来的那一头是不是同一个用户的。查不到、拿不准都不算。
#[cfg(target_os = "linux")]
pub(super) fn is_ours(client: SocketAddr, ours: SocketAddr) -> bool {
    let me = rustix::process::geteuid().as_raw();
    client.ip().is_loopback()
        && (0..3).any(|n| {
            // 表正在变时可能漏看一行，再看一遍
            std::thread::sleep(std::time::Duration::from_millis(n * 10));
            let read = |t| std::fs::read_to_string(t).unwrap_or_default();
            let all = [read("/proc/net/tcp"), read("/proc/net/tcp6")].concat();
            is_users(&all, client, ours, me)
        })
}

/// 看不出是谁的用户都显示成它。
#[cfg(target_os = "linux")]
const NOBODY: u32 = 65534;

/// 表里从 `client` 到 `ours` 的那一头，是不是都属于 `me`。
#[cfg(target_os = "linux")]
fn is_users(table: &str, client: SocketAddr, ours: SocketAddr, me: u32) -> bool {
    let (from, to) = (shown(client), shown(ours));
    // 每行：序号 本端 对端 状态 队列 定时 重传 uid 超时 inode …
    let rows = table.lines().filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let same = |all: &[String; 2], at: &str| all.iter().any(|a| a == at);
        (f.len() > 9 && same(&from, f[1]) && same(&to, f[2])).then(|| {
            // 已经关闭的不属于谁：uid 写成 0，inode 也是 0
            f[7].parse() == Ok(me) && f[9] != "0" && me != NOBODY
        })
    });
    let rows: Vec<bool> = rows.collect();
    !rows.is_empty() && rows.iter().all(|ok| *ok)
}

/// 一个地址在 tcp、tcp6 两张表里各怎么写：程序用 IPv6 的 socket 也能连 127.0.0.1。
#[cfg(target_os = "linux")]
fn shown(at: SocketAddr) -> [String; 2] {
    let hex = |bytes: &[u8]| -> String {
        let words = bytes.as_chunks().0.iter();
        words
            .map(|w| format!("{:08X}", u32::from_ne_bytes(*w)))
            .collect()
    };
    let port = at.port();
    let six = match at.ip() {
        std::net::IpAddr::V4(ip) => {
            let six = ip.to_ipv6_mapped().octets();
            return [
                format!("{}:{port:04X}", hex(&ip.octets())),
                format!("{}:{port:04X}", hex(&six)),
            ];
        }
        std::net::IpAddr::V6(ip) => format!("{}:{port:04X}", hex(&ip.octets())),
    };
    [six.clone(), six]
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    fn row(from: &str, to: &str, uid: u32, inode: u32) -> String {
        format!(
            "   1: {from} {to} 01 00000000:00000000 00:00000000 00000000  {uid}        0 {inode} 1 0 20 4 30 10 -1\n"
        )
    }

    #[test]
    fn only_the_same_user() {
        let (client, ours) = (
            "127.0.0.1:50000".parse().unwrap(),
            "127.0.0.1:18080".parse().unwrap(),
        );
        let [c4, c6] = shown(client);
        let [o4, o6] = shown(ours);
        let is = |rows: &[String]| is_users(&[HEAD, &rows.concat()].concat(), client, ours, 1000);
        assert!(is(&[row(&c4, &o4, 1000, 7)]));
        // 用 IPv6 的 socket 连的
        assert!(is(&[row(&c6, &o6, 1000, 7)]));
        // 别的用户、root、已经关闭的、查不到的
        for no in [
            vec![],
            vec![row(&c4, &o4, 1001, 7)],
            vec![row(&c4, &o4, 0, 7)],
            vec![row(&c4, &o4, 1000, 0)],
            vec![row(&c6, &o6, 1001, 7)],
            // 有一行说不是就不是
            vec![row(&c4, &o4, 1000, 7), row(&c6, &o6, 1001, 8)],
            // 我们自己这一头是同一个用户的，不算
            vec![row(&o4, &c4, 1000, 7)],
        ] {
            assert!(!is(&no), "{no:?}");
        }
        // 端口只有后面几位一样的，不是它
        let near = format!("{}1", &c4[..c4.len() - 1]);
        assert!(!is(&[row(&near, &o4, 1000, 7)]));
        let all = [HEAD, &row(&c4, &o4, NOBODY, 7)].concat();
        assert!(!is_users(&all, client, ours, NOBODY));
    }

    #[test]
    fn real_connections_are_found() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let _c = std::net::TcpStream::connect(at).unwrap();
        let (_s, client) = l.accept().unwrap();
        assert!(is_ours(client, at));
        // 没有这样一条连接
        assert!(!is_ours("127.0.0.1:1".parse().unwrap(), at));
        assert!(!is_ours("192.168.1.2:5000".parse().unwrap(), at));
    }
}
