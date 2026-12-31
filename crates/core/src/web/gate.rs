//! 一个只听本机的端口怎样把关：谁能连、是不是自己的页面发来的、登录过没有。为什么要这样见 mod.rs 开头。
//! 自己的界面一个，打开的别的设备各一个（there.rs），规矩是同一份。

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Mutex, atomic::AtomicUsize},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{
    body,
    http::{self, Reply, Request},
    lock, reply,
};
use crate::link::listen::Seat;

const LOGIN: &str = "/api/login";
/// 一次性口令多久没用就作废。
pub(super) const CODE_TIME: Duration = Duration::from_secs(120);
/// 登录后多久没有动静就作废；页面开着时一直有。
pub(super) const IDLE_TIME: Duration = Duration::from_secs(12 * 3600);
const MAX_SESSIONS: usize = 20;

type Hash = [u8; 32];

pub(super) struct Session {
    /// 没有 cookie 的门是空的
    cookie: Option<Hash>,
    token: Hash,
    pub(super) used: Instant,
}

/// 一扇门。
pub(super) struct Gate {
    /// 浏览器里写的地址，带端口。别的写法一律不认（防 DNS rebinding）
    host: String,
    /// 登录后除了令牌还要带的 cookie 叫什么
    cookie: Option<String>,
    pub(super) codes: Mutex<Vec<(Hash, Instant)>>,
    pub(super) sessions: Mutex<Vec<Session>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    code: String,
}

fn secret() -> io::Result<String> {
    let mut b = [0; 32];
    getrandom::fill(&mut b).map_err(io::Error::other)?;
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

/// 只存和比较校验和：比较花的时间泄露不出原文。
fn hash(s: &str) -> Hash {
    Sha256::digest(s.as_bytes()).into()
}

impl Gate {
    pub fn new(host: String, cookie: Option<String>) -> Self {
        Self {
            host,
            cookie,
            codes: Mutex::default(),
            sessions: Mutex::default(),
        }
    }

    /// 这扇门后面的页面是哪个来源。
    pub fn origin(&self) -> String {
        format!("http://{}", self.host)
    }

    /// 带着新的一次性口令的网址。口令写在 `#` 后面，不会发给服务器。
    pub fn url(&self) -> io::Result<String> {
        let code = secret()?;
        let now = Instant::now();
        let mut codes = lock(&self.codes);
        codes.retain(|(_, t)| now.duration_since(*t) < CODE_TIME);
        if codes.len() >= MAX_SESSIONS {
            codes.remove(0);
        }
        codes.push((hash(&code), now));
        Ok(format!("{}/#code={code}", self.origin()))
    }

    /// 地址对不对。每个请求都先看它。
    pub fn right_host(&self, r: &Request) -> bool {
        r.header("host") == Some(&self.host)
    }

    /// 交来内容的（POST）：要由自己的页面发来，登录过。`Err` 是要回的话，登录也在里面做完。
    pub fn enter(&self, r: &Request) -> Result<(), Reply> {
        if r.header("origin") != Some(&self.origin())
            || r.has("sec-fetch-site") && r.header("sec-fetch-site") != Some("same-origin")
        {
            return Err(Reply::text(403, "不是从这个界面发来的"));
        }
        let kind = r.header("content-type").unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        if !kind.eq_ignore_ascii_case("application/json") {
            return Err(Reply::text(415, "只接受 JSON"));
        }
        if r.path == LOGIN {
            return Err(self.login(r));
        }
        match self.logged_in(r) {
            true => Ok(()),
            false => Err(Reply::text(401, "没有登录，或登录已失效")),
        }
    }

    fn login(&self, r: &Request) -> Reply {
        let now = Instant::now();
        let ok = body::<Login>(&r.body).is_ok_and(|l| {
            let h = hash(&l.code);
            let mut codes = lock(&self.codes);
            codes.retain(|(_, t)| now.duration_since(*t) < CODE_TIME);
            let i = codes.iter().position(|(c, _)| *c == h);
            i.map(|i| codes.remove(i)).is_some()
        });
        if !ok {
            return Reply::text(401, "这个链接用过了或已过期");
        }
        let (Ok(cookie), Ok(token)) = (secret(), secret()) else {
            return Reply::text(500, "取不到随机数");
        };
        let mut sessions = lock(&self.sessions);
        if sessions.len() >= MAX_SESSIONS {
            sessions.sort_by_key(|s| s.used);
            sessions.remove(0);
        }
        sessions.push(Session {
            cookie: self.cookie.is_some().then(|| hash(&cookie)),
            token: hash(&token),
            used: now,
        });
        let mut out = reply(json!({"token": token}).to_string().into_bytes());
        out.cookie = (self.cookie.as_ref())
            .map(|name| format!("{name}={cookie}; Path=/api/; HttpOnly; SameSite=Strict"));
        out
    }

    pub fn logged_in(&self, r: &Request) -> bool {
        let Some(token) = r.header("x-wishledger-token").map(hash) else {
            return false;
        };
        // 同名的可能不止一个：本机别的网页服务也写得进来，都要比，不能让它把真的挤掉
        let cookies: Vec<Hash> = match &self.cookie {
            None => vec![],
            Some(name) => (r.header("cookie").unwrap_or_default().split(';'))
                .filter_map(|p| p.trim().split_once('='))
                .filter(|(k, _)| k == name)
                .map(|(_, v)| hash(v))
                .collect(),
        };
        let now = Instant::now();
        let mut sessions = lock(&self.sessions);
        sessions.retain(|s| now.duration_since(s.used) < IDLE_TIME);
        let own = sessions
            .iter_mut()
            .find(|s| s.token == token && s.cookie.is_none_or(|c| cookies.contains(&c)));
        match own {
            Some(s) => {
                s.used = now;
                true
            }
            None => false,
        }
    }

    /// 登录过的都不算了，没用过的口令也作废。
    pub fn shut(&self) {
        lock(&self.codes).clear();
        lock(&self.sessions).clear();
    }
}

/// 看过请求头以后，内容最多收多大、收多久。
pub(super) struct Room {
    pub most: usize,
    pub time: Duration,
    /// 收大的要占的位子，答完才让出来
    pub seat: Option<Seat>,
}

impl Room {
    pub const SMALL: Self = Self {
        most: http::MAX_BODY,
        time: http::READ_TIME,
        seat: None,
    };
}

/// 门后面是谁。
pub(super) trait Behind: Send + Sync + 'static {
    /// 同时处理几个连接，多的直接关掉。
    const MOST: usize;
    fn room(&self, r: &Request) -> Room;
    fn handle(self: &Arc<Self>, r: &Request) -> Reply;
}

/// 开始接。监听的一直开着，到进程退出。`connections`：正开着几个。
pub(super) fn serve<B: Behind>(
    listeners: Vec<TcpListener>,
    behind: &Arc<B>,
    connections: &Arc<AtomicUsize>,
) {
    for l in listeners {
        // 别的设备经端口转发连不进来
        if let Ok(at) = l.local_addr() {
            crate::ports::own::mark(at.port());
        }
        let (behind, connections) = (behind.clone(), connections.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                match s {
                    Ok(s) => accept(s, &behind, &connections),
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
    }
}

fn accept<B: Behind>(mut s: TcpStream, behind: &Arc<B>, connections: &Arc<AtomicUsize>) {
    let (Ok(peer), Ok(ours)) = (s.peer_addr(), s.local_addr()) else {
        return;
    };
    let Some(seat) = Seat::take(connections, B::MOST) else {
        return;
    };
    if is_other_user(peer, ours) {
        return;
    }
    let behind = behind.clone();
    let _ = std::thread::Builder::new().spawn(move || {
        let _seat = seat;
        // 收大的占的位子，答完才让出来
        let mut large = None;
        let (reply, head) = match http::read(&mut s, |r| {
            let room = behind.room(r);
            large = room.seat;
            (room.most, room.time)
        }) {
            Ok(Ok(r)) => (behind.handle(&r), r.method == "HEAD"),
            Ok(Err(e)) => (e, false),
            Err(_) => return,
        };
        let _ = http::write(&mut s, &reply, head);
    });
}

/// 听 `localhost` 的一个端口。浏览器两种地址都可能去连，所以都占住：
/// 只占一个的话，本机别的用户能占另一个，冒充我们。
pub(super) fn bind_localhost() -> io::Result<(Vec<TcpListener>, u16)> {
    for _ in 0..50 {
        let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = v4.local_addr()?.port();
        match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
            Ok(v6) => return Ok((vec![v4, v6], port)),
            // 正好有人占着：换一个端口
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
            // 这台电脑没有 IPv6，别人也占不了
            Err(_) => return Ok((vec![v4], port)),
        }
    }
    Err(io::ErrorKind::AddrInUse.into())
}

/// 连接的另一头是不是别的用户的程序。查不到时当作不是，还有登录把关。
/// 源地址可以是 127.0.0.0/8 里的任何一个，浏览器总是用 127.0.0.1（或 ::1），别的都不要。
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn is_other_user(peer: SocketAddr, ours: SocketAddr) -> bool {
    let me = rustix::process::geteuid().as_raw();
    // 每行：序号 本端 对端 状态 队列 定时 重传 uid …；地址是 地址:端口，都是十六进制
    let place = match peer {
        SocketAddr::V4(p) if *p.ip() == Ipv4Addr::LOCALHOST => "0100007F",
        SocketAddr::V6(p) if *p.ip() == Ipv6Addr::LOCALHOST => "00000000000000000000000001000000",
        _ => return true,
    };
    let (from, to) = (
        format!("{place}:{:04X}", peer.port()),
        format!("{place}:{:04X}", ours.port()),
    );
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().any(|table| {
        std::fs::read_to_string(table).is_ok_and(|t| {
            t.lines().skip(1).any(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                f.len() > 7
                    && f[1].ends_with(&from)
                    && f[2].ends_with(&to)
                    // 已经关闭、等着过期的，uid 都是 0
                    && f[3] != "06"
                    && f[7].parse() != Ok(me)
            })
        })
    })
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(super) fn is_other_user(_: SocketAddr, _: SocketAddr) -> bool {
    false
}
