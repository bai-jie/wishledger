//! 和邮箱服务器的一条连接：只用 TLS，只连公网地址，读到多少、等多久都有上限。

use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use rustls::{
    ClientConfig, ClientConnection, RootCertStore,
    pki_types::ServerName,
    version::{TLS12, TLS13},
};

use super::{MailError, MailPolicy};
use crate::{builtin::net::public_addrs, sandbox::Stop};

/// 隔多久看一次该不该停下。
const POLL: Duration = Duration::from_millis(200);
/// 一个地址最多连多久。
const CONNECT: Duration = Duration::from_secs(8);
/// 最多试几个地址。
const MAX_ADDRS: usize = 4;
/// 一行最多多长；大的内容不在行里，另外报长度。
const MAX_LINE: usize = 1 << 20;

/// 等到什么时候，和要不要提前停。
#[derive(Clone, Copy)]
pub(super) struct Wait<'a> {
    until: Instant,
    stop: Stop<'a>,
}

impl<'a> Wait<'a> {
    pub fn new(time: Duration, stop: Stop<'a>) -> Self {
        let until = Instant::now() + time;
        Self { until, stop }
    }

    pub fn check(&self) -> Result<(), MailError> {
        if let Some(why) = (self.stop)() {
            return Err(MailError::Stopped(why));
        }
        match self.left().is_zero() {
            true => Err(MailError::Offline("邮箱太久没有回答".into())),
            false => Ok(()),
        }
    }

    fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }
}

/// 做一次读或写。每次之前都看该不该停；套接字自己最多等 `POLL`。
fn once<T>(wait: Wait, mut f: impl FnMut() -> std::io::Result<T>) -> Result<T, MailError> {
    loop {
        wait.check()?;
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if again(&e) => {}
            Err(e) => return Err(broken(&e)),
        }
    }
}

/// 不用 rustls 的 `complete_io` 和 `StreamOwned`：它们凑齐一条记录才回来，
/// 对方一个字节一个字节地给，就一直看不到该停了。
struct Tls {
    conn: ClientConnection,
    socket: TcpStream,
}

impl Tls {
    /// 收或发一次，返回几个字节；0 是对方断了。
    fn step(&mut self, wait: Wait) -> Result<usize, MailError> {
        let Self { conn, socket } = self;
        if conn.wants_write() {
            return once(wait, || conn.write_tls(socket));
        }
        let n = once(wait, || conn.read_tls(socket))?;
        if let Err(e) = conn.process_new_packets() {
            // 告诉对方为什么断，发不出去就算了
            let _ = conn.write_tls(socket);
            return Err(not_safe(&std::io::Error::new(ErrorKind::InvalidData, e)));
        }
        Ok(n)
    }

    fn flush(&mut self, wait: Wait) -> Result<(), MailError> {
        while self.conn.wants_write() {
            if self.step(wait)? == 0 {
                return Err(gone());
            }
        }
        Ok(())
    }

    fn read(&mut self, b: &mut [u8], wait: Wait) -> Result<usize, MailError> {
        loop {
            match self.conn.reader().read(b) {
                Err(e) if again(&e) => self.step(wait)?,
                r => return r.map_err(|e| broken(&e)),
            };
        }
    }

    fn write(&mut self, b: &[u8], wait: Wait) -> Result<usize, MailError> {
        let n = self.conn.writer().write(b).map_err(|e| broken(&e))?;
        self.flush(wait)?;
        Ok(n)
    }
}

enum Stream {
    Tls(Box<Tls>),
    /// 只在测试里有：连本机的假服务器
    #[cfg(any(test, debug_assertions))]
    Plain(TcpStream),
}

impl Stream {
    fn read(&mut self, b: &mut [u8], wait: Wait) -> Result<usize, MailError> {
        match self {
            Self::Tls(s) => s.read(b, wait),
            #[cfg(any(test, debug_assertions))]
            Self::Plain(s) => once(wait, || s.read(b)),
        }
    }

    fn write(&mut self, b: &[u8], wait: Wait) -> Result<usize, MailError> {
        match self {
            Self::Tls(s) => s.write(b, wait),
            #[cfg(any(test, debug_assertions))]
            Self::Plain(s) => once(wait, || s.write(b)),
        }
    }
}

pub(super) struct Conn {
    stream: Stream,
    /// 读到了、还没用的
    got: Vec<u8>,
    at: usize,
    /// 还能再读多少字节，由发命令的定
    pub budget: u64,
}

impl Conn {
    pub fn open(host: &str, port: u16, policy: &MailPolicy, wait: Wait) -> Result<Self, MailError> {
        #[cfg(any(test, debug_assertions))]
        if let Some(a) = policy.test_server {
            let socket = connect(&[a], wait)?;
            return Ok(Self::new(Stream::Plain(socket)));
        }
        let _ = policy;
        let all = public_addrs(host, port, wait.left()).map_err(MailError::Offline)?;
        let socket = connect(&all, wait)?;
        let tls = secure(socket, host, config(), wait)?;
        Ok(Self::new(Stream::Tls(Box::new(tls))))
    }

    fn new(stream: Stream) -> Self {
        Self {
            stream,
            got: vec![],
            at: 0,
            budget: 0,
        }
    }

    pub fn send(&mut self, b: &[u8], wait: Wait) -> Result<(), MailError> {
        let mut left = b;
        while !left.is_empty() {
            match self.stream.write(left, wait)? {
                0 => return Err(gone()),
                n => left = &left[n..],
            }
        }
        Ok(())
    }

    /// 一行，不带换行。
    pub fn line(&mut self, wait: Wait) -> Result<Vec<u8>, MailError> {
        let mut seen = 0;
        loop {
            let new = &self.got[self.at + seen..];
            if let Some(i) = new.iter().position(|c| *c == b'\n') {
                let end = self.at + seen + i;
                let line = &self.got[self.at..end];
                let line = line.strip_suffix(b"\r").unwrap_or(line).to_vec();
                self.at = end + 1;
                return Ok(line);
            }
            seen += new.len();
            if seen > MAX_LINE {
                return Err(MailError::Failed("邮箱的回答看不懂：一行太长".into()));
            }
            self.fill(wait)?;
        }
    }

    /// 接下来的 `n` 个字节。`keep` 为假时读过去，不留。
    pub fn bytes(&mut self, n: usize, keep: bool, wait: Wait) -> Result<Vec<u8>, MailError> {
        let mut out = vec![];
        let mut left = n;
        while left > 0 {
            if self.at == self.got.len() {
                self.fill(wait)?;
            }
            let take = left.min(self.got.len() - self.at);
            if keep {
                out.extend_from_slice(&self.got[self.at..self.at + take]);
            }
            self.at += take;
            left -= take;
        }
        Ok(out)
    }

    fn fill(&mut self, wait: Wait) -> Result<(), MailError> {
        self.got.drain(..self.at);
        self.at = 0;
        let mut b = [0; 16 * 1024];
        // 一个字节一个字节地慢慢给的，也不能超过时间
        wait.check()?;
        match self.stream.read(&mut b, wait)? {
            0 => Err(gone()),
            n => {
                self.budget = (self.budget.checked_sub(n as u64))
                    .ok_or_else(|| MailError::Failed("邮箱的回答太长".into()))?;
                self.got.extend_from_slice(&b[..n]);
                Ok(())
            }
        }
    }
}

fn again(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

fn gone() -> MailError {
    MailError::Offline("邮箱断开了连接".into())
}

fn broken(e: &std::io::Error) -> MailError {
    let why = match e.kind() {
        ErrorKind::ConnectionRefused => "对方拒绝了连接，检查服务器和端口对不对",
        ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => "网络不通",
        ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::BrokenPipe
        | ErrorKind::UnexpectedEof => return gone(),
        // 证书不对、说的不是 TLS，都包在这种错误里
        ErrorKind::InvalidData => return not_safe(e),
        _ => return MailError::Offline(format!("连不上邮箱：{e}")),
    };
    MailError::Offline(format!("连不上邮箱：{why}"))
}

fn not_safe(e: &std::io::Error) -> MailError {
    let inner = e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>());
    MailError::Offline(match inner {
        Some(rustls::Error::InvalidCertificate(c)) => {
            use rustls::CertificateError as C;
            let why = match c {
                C::Expired | C::ExpiredContext { .. } => "过期了（或者这台设备的时间不对）",
                C::NotValidForName | C::NotValidForNameContext { .. } => "不是这个服务器的",
                C::UnknownIssuer => "不是公认的机构发的",
                _ => "不对",
            };
            format!("没有连：对方的证书{why}，可能有人冒充这个邮箱")
        }
        Some(rustls::Error::InvalidMessage(_)) => {
            "这个端口不能用加密连接，检查端口对不对（一般是 993）".into()
        }
        _ => "建立不了加密连接，检查服务器和端口对不对".into(),
    })
}

fn connect(all: &[SocketAddr], wait: Wait) -> Result<TcpStream, MailError> {
    // 有的网络分到了 IPv6 地址，却走不通
    let (v4, v6): (Vec<_>, Vec<_>) = all.iter().partition(|a| a.is_ipv4());
    let mut last = MailError::Offline("找不到这个服务器".into());
    for a in v4.into_iter().chain(v6).take(MAX_ADDRS) {
        wait.check()?;
        match TcpStream::connect_timeout(a, CONNECT.min(wait.left())) {
            Ok(s) => {
                let set = (s.set_read_timeout(Some(POLL)))
                    .and_then(|()| s.set_write_timeout(Some(POLL)))
                    .and_then(|()| s.set_nodelay(true));
                match set {
                    Ok(()) => return Ok(s),
                    // Mac 上，对方一接上就关掉的，设不了时限
                    Err(e) if e.kind() == ErrorKind::InvalidInput => last = gone(),
                    Err(e) => last = broken(&e),
                }
            }
            Err(e) if e.kind() == ErrorKind::TimedOut => {
                last = MailError::Offline("连不上邮箱：等了很久没有回应".into());
            }
            Err(e) => last = broken(&e),
        }
    }
    Err(last)
}

/// 和读网页时信任的一样。
fn config() -> Arc<ClientConfig> {
    static ONE: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let make = || {
        let roots = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect();
        trusting(roots)
    };
    ONE.get_or_init(make).clone()
}

fn trusting(roots: RootCertStore) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let c = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13, &TLS12])
        .expect("自带的加密方法支持这两个版本")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(c)
}

/// 握手，核对证书。
fn secure(
    socket: TcpStream,
    host: &str,
    config: Arc<ClientConfig>,
    wait: Wait,
) -> Result<Tls, MailError> {
    let name = ServerName::try_from(host.to_string());
    let name = name.map_err(|_| MailError::Offline("服务器地址写得不对".into()))?;
    let conn = ClientConnection::new(config, name);
    let conn = conn.map_err(|e| MailError::Failed(format!("建立不了加密连接：{e}")))?;
    let mut s = Tls { conn, socket };
    while s.conn.is_handshaking() {
        if s.step(wait)? == 0 {
            return Err(gone());
        }
    }
    s.flush(wait)?;
    Ok(s)
}

#[cfg(test)]
mod tests;
