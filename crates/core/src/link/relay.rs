//! 中转在核心这一侧：听哪个端口、放行谁、现在连着几台。进程里面是 crates/link 的 server.rs。
//!
//! 它要听陌生人说话，所以单独一个进程，不可信：只有证书的私钥和放行名单，不知道哪把网络公钥是谁，
//! 转发的内容也看不懂。听着的 socket 由核心打开、交给它：它自己开不了新的，崩了重新启动时端口也还在。

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener},
    os::fd::AsFd,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    certificate::CertificateSeed,
    control::Order,
    keeper::{Heard, Keep, Keeper, Kept, Role},
    network::{CertificateSum, NetworkKey, Relay},
};
use crate::{helper::Helper, ports::own::Mark};

/// 隐藏子命令的名字。可执行文件的 main 要先检查它。
pub const HELPER: &str = Relaying::COMMAND;

/// 没有另外说明时用的端口，TCP 和 UDP 是同一个数字。
pub const PORT: u16 = 7443;

/// 核心说的。里面有证书的私钥和口令，所以不能打印。
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToRelay {
    /// 第一句
    Start(Start),
    /// 从这几个 socket 接人，跟着几个 fd。它说把自己关好了才给
    Listen { sockets: usize },
    /// 换成这份名单，不在里面的马上断开
    Allow(Vec<NetworkKey>),
    /// 换成这个口令；空的就不再凭口令放行，凭它进来的也断开
    Pass(Option<Pass>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub certificate: CertificateSeed,
    /// 对方用哪个端口连来，写在对方签名的网址里
    pub port: u16,
    pub allow: Vec<NetworkKey>,
    pub pass: Option<Pass>,
}

/// 临时放行一台：名单里还没有它，凭口令进来，只认第一台拿来的。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub word: String,
    /// 从收到时算起，多少秒以后不再有效
    pub seconds: u64,
}

impl Pass {
    /// 中转也不可信，所以不给它配对的口令本身，只给由它算出来的。两边都这样算。
    pub fn word(code: &str) -> String {
        let sum: [u8; 32] = Sha256::new()
            .chain_update("wishledger relay pass\0")
            .chain_update(code)
            .finalize()
            .into();
        CertificateSum(sum).to_string()
    }
}

impl Order for ToRelay {
    fn carries(&self) -> usize {
        match self {
            Self::Listen { sockets } => *sockets,
            _ => 0,
        }
    }
}

/// 中转说的。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FromRelay {
    /// 把自己关好了
    Confined,
    /// 开始接人了
    Ready,
    /// 有变化时说一次
    Now {
        /// 现在连着的，一台连着几条也只算一次
        connected: Vec<NetworkKey>,
        /// 启动以来转了多少字节
        bytes: u64,
    },
    /// 做不下去了，说完就退出
    Broken(String),
}

pub struct Setup {
    pub keep: Keep,
    pub certificate: CertificateSeed,
    pub sockets: Vec<TcpListener>,
    /// 这个端口是自己的，别的设备不能经端口转发连进来。拿到进程停了、端口放开为止
    pub(crate) own: Option<Mark>,
    pub allow: Vec<NetworkKey>,
}

impl Setup {
    pub fn new(helper: Helper, certificate: CertificateSeed, sockets: Vec<TcpListener>) -> Self {
        Self {
            keep: Keep::new(helper),
            certificate,
            sockets,
            own: None,
            allow: vec![],
        }
    }
}

/// 在单独进程里的中转。丢掉就停，端口也放开。
pub struct RelayProcess {
    keeper: Keeper<Relaying>,
    sum: CertificateSum,
}

struct Relaying {
    certificate: CertificateSeed,
    port: u16,
    sockets: Vec<TcpListener>,
    /// 排在后面：先放开端口，再丢掉它
    _own: Option<Mark>,
}

#[derive(Default)]
struct State {
    allow: Vec<NetworkKey>,
    pass: Option<(Pass, Instant)>,
    connected: Vec<NetworkKey>,
    /// 正在跑的这一个转了多少，和以前的几个一共转了多少
    bytes: u64,
    before: u64,
}

/// 现在怎么样。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Traffic {
    pub connected: Vec<NetworkKey>,
    /// 从打开起一共转了多少字节
    pub bytes: u64,
}

impl Role for Relaying {
    const COMMAND: &'static str = "__relay";
    const NAME: &'static str = "中转";
    type Say = ToRelay;
    type Hear = FromRelay;
    type State = State;

    fn first(&self, state: &State) -> ToRelay {
        let pass = state.pass.as_ref().and_then(|(pass, until)| {
            let left = until.checked_duration_since(Instant::now())?;
            let word = pass.word.clone();
            Some(Pass {
                word,
                seconds: left.as_secs(),
            })
        });
        ToRelay::Start(Start {
            certificate: self.certificate,
            port: self.port,
            allow: state.allow.clone(),
            pass,
        })
    }

    fn heard(kept: &Kept<Self>, said: FromRelay) -> Heard {
        match said {
            FromRelay::Confined => {
                let fds: Vec<_> = kept.role.sockets.iter().map(|s| s.as_fd()).collect();
                let sockets = fds.len();
                match kept.say(&fds, |_| ToRelay::Listen { sockets }) {
                    Ok(()) => Heard::Fine,
                    Err(why) => Heard::Broken(why),
                }
            }
            FromRelay::Ready => Heard::Ready,
            FromRelay::Now { connected, bytes } => {
                let state = &mut kept.now().state;
                state.connected = connected;
                // 它说的不可信，至少不会越来越少
                state.bytes = bytes.max(state.bytes);
                Heard::Fine
            }
            FromRelay::Broken(why) => Heard::Broken(why),
        }
    }

    fn ended(state: &mut State) {
        state.connected.clear();
        state.before = state
            .before
            .saturating_add(std::mem::take(&mut state.bytes));
    }
}

impl RelayProcess {
    pub fn start(setup: Setup) -> Result<Self, String> {
        let first = setup.sockets.first().ok_or("没有可以听的端口")?;
        let port = first.local_addr().map_err(|e| e.to_string())?.port();
        let sum = setup.certificate.certificate()?.sum;
        let role = Relaying {
            certificate: setup.certificate,
            port,
            sockets: setup.sockets,
            _own: setup.own,
        };
        let state = State {
            allow: setup.allow,
            ..State::default()
        };
        let keeper = Keeper::start(setup.keep, role, state);
        Ok(Self { keeper, sum })
    }

    /// 别的设备经这个地址找到它。
    pub fn at(&self, ip: IpAddr) -> Relay {
        Relay {
            at: SocketAddr::new(ip, self.keeper.role.port),
            certificate: self.sum,
        }
    }

    /// 等到真的在接人。
    pub fn ready(&self) -> Result<(), String> {
        self.keeper.ready(self.keeper.patience())
    }

    /// 停下、不再自己重新启动了，是为什么。
    pub fn trouble(&self) -> Option<String> {
        let now = self.keeper.now();
        now.gave_up.then(|| now.trouble.clone())
    }

    /// 停下以后，再试一轮。
    pub fn again(&self) {
        self.keeper.nudge();
    }

    /// 换成这份名单，马上生效。
    pub fn allow(&self, list: Vec<NetworkKey>) {
        self.keeper.now().state.allow = list.clone();
        // 它没有在跑的话，下次启动时会给它
        let _ = self.keeper.say(&[], |_| ToRelay::Allow(list));
    }

    /// 临时放行拿着这个口令的一台。空的是不放行了。
    pub fn pass(&self, pass: Option<Pass>) {
        let until = |p: Pass| {
            let until = Instant::now() + Duration::from_secs(p.seconds);
            (p, until)
        };
        self.keeper.now().state.pass = pass.clone().map(until);
        let _ = self.keeper.say(&[], |_| ToRelay::Pass(pass));
    }

    pub fn traffic(&self) -> Traffic {
        let state = &self.keeper.now().state;
        Traffic {
            connected: state.connected.clone(),
            bytes: state.before.saturating_add(state.bytes),
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.keeper.pid()
    }
}

/// 在一个 TCP 端口上听，IPv4、IPv6 都听；没有 IPv6 的机器上只有 IPv4。端口是 0 就随便找一个。
pub fn listen(port: u16) -> io::Result<Vec<TcpListener>> {
    use rustix::net::{AddressFamily, SocketType, bind, listen, socket, sockopt};
    let one = |ip: IpAddr, port| -> io::Result<TcpListener> {
        let family = match ip {
            IpAddr::V4(_) => AddressFamily::INET,
            IpAddr::V6(_) => AddressFamily::INET6,
        };
        let s = socket(family, SocketType::STREAM, None)?;
        rustix::io::fcntl_setfd(&s, rustix::io::FdFlags::CLOEXEC)?;
        if ip.is_ipv6() {
            // 两个 socket 各管各的，不然占的是同一个端口
            sockopt::set_ipv6_v6only(&s, true)?;
        }
        // 刚关掉再打开时，还有旧的连接没有完全结束
        sockopt::set_socket_reuseaddr(&s, true)?;
        bind(&s, &SocketAddr::new(ip, port))?;
        listen(&s, 1024)?;
        Ok(s.into())
    };
    let four = one(Ipv4Addr::UNSPECIFIED.into(), port)?;
    let port = four.local_addr()?.port();
    let mut all = vec![four];
    match one(Ipv6Addr::UNSPECIFIED.into(), port) {
        Ok(six) => all.push(six),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
        Err(_) => {}
    }
    Ok(all)
}
