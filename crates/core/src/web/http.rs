//! 只够自己的界面用的 HTTP/1.1：一个连接一个请求，大小和时间都有上限。
//! 连上来的可能是本机的任何程序，所以宁可拒绝，不猜对方的意思。

use std::{
    borrow::Cow,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    time::{Duration, Instant},
};

const MAX_HEAD: usize = 16 << 10;
const MAX_HEADERS: usize = 64;
pub const MAX_BODY: usize = 512 << 10;
/// 整个请求要在这段时间内到齐；回答要在这段时间内收完。
pub const READ_TIME: Duration = Duration::from_secs(5);
const WRITE_TIME: Duration = Duration::from_secs(30);

pub struct Request {
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// 正好出现一次才算数。
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut found = self.all(name);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
    pub fn has(&self, name: &str) -> bool {
        self.all(name).next().is_some()
    }
    fn all<'a, 'b>(&'a self, name: &'b str) -> impl Iterator<Item = &'a str> + use<'a, 'b> {
        self.headers
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub cookie: Option<String>,
    pub policy: Policy,
    pub body: Cow<'static, [u8]>,
}

impl Reply {
    pub fn new(
        status: u16,
        content_type: &'static str,
        body: impl Into<Cow<'static, [u8]>>,
    ) -> Self {
        Self {
            status,
            content_type,
            cookie: None,
            policy: Policy::Own,
            body: body.into(),
        }
    }
    pub fn text(status: u16, body: &'static str) -> Self {
        Self::new(status, "text/plain; charset=utf-8", body.as_bytes())
    }
}

fn left(until: Instant) -> io::Result<Duration> {
    let d = until.saturating_duration_since(Instant::now());
    if d.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(d)
}

/// 读一个请求。内层的错误是要回给对方的话。`accepts`：看过请求头后，内容最多收多大、收多久。
pub fn read(
    s: &mut TcpStream,
    accepts: impl FnOnce(&Request) -> (usize, Duration),
) -> io::Result<Result<Request, Reply>> {
    let mut until = Instant::now() + READ_TIME;
    let mut buf = vec![];
    let mut chunk = [0; 8192];
    let mut more = |buf: &mut Vec<u8>, until: Instant| -> io::Result<()> {
        s.set_read_timeout(Some(left(until)?))?;
        match s.read(&mut chunk)? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                buf.extend_from_slice(&chunk[..n]);
                Ok(())
            }
        }
    };
    let (mut r, head, length) = loop {
        more(&mut buf, until)?;
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
        match end {
            Some(e) if e + 4 > MAX_HEAD => return Ok(Err(Reply::text(431, "请求头太大"))),
            Some(_) => {}
            None if buf.len() > MAX_HEAD => return Ok(Err(Reply::text(431, "请求头太大"))),
            None => continue,
        }
        match parse(&buf) {
            Ok(x) => break x,
            Err(e) => return Ok(Err(e)),
        }
    };
    let (max, time) = accepts(&r);
    if length > max {
        return Ok(Err(Reply::text(413, "内容太大")));
    }
    until = until.max(Instant::now() + time.saturating_sub(READ_TIME));
    while buf.len() < head + length {
        more(&mut buf, until)?;
    }
    if buf.len() > head + length {
        return Ok(Err(Reply::text(400, "多出了内容")));
    }
    r.body = buf.split_off(head);
    Ok(Ok(r))
}

fn parse(buf: &[u8]) -> Result<(Request, usize, usize), Reply> {
    let bad = || Reply::text(400, "看不懂的请求");
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut r = httparse::Request::new(&mut headers);
    let httparse::Status::Complete(head) = r.parse(buf).map_err(|_| bad())? else {
        return Err(bad());
    };
    let mut out = vec![];
    for h in r.headers.iter() {
        let v = std::str::from_utf8(h.value).map_err(|_| bad())?;
        out.push((h.name.to_string(), v.trim().to_string()));
    }
    let r = Request {
        method: r.method.ok_or_else(bad)?.into(),
        path: r.path.ok_or_else(bad)?.into(),
        headers: out,
        body: vec![],
    };
    if r.has("transfer-encoding") {
        return Err(bad());
    }
    let length = match r.has("content-length") {
        false => 0,
        true => r
            .header("content-length")
            .filter(|v| v.len() < 12 && v.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|v| v.parse().ok())
            .ok_or_else(bad)?,
    };
    if r.method != "POST" && length > 0 {
        return Err(bad());
    }
    Ok((r, head, length))
}

/// 每个回答都带的：不许内联和外部内容、不许被别的网页嵌入、不缓存。
const SECURITY: &str = "Content-Security-Policy: default-src 'none'; script-src 'self'; \
     style-src 'self'; img-src 'self' blob:; connect-src 'self'; worker-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types canvas\r\n\
     X-Frame-Options: DENY\r\n\
     X-Content-Type-Options: nosniff\r\n\
     Referrer-Policy: no-referrer\r\n\
     Cache-Control: no-store\r\n\
     Cross-Origin-Resource-Policy: same-origin\r\n\
     Cross-Origin-Opener-Policy: same-origin\r\n\
     Permissions-Policy: camera=(), microphone=(), geolocation=()\r\n";

/// 画布的引擎在这个 Worker 里跑。
pub const WORKER: &str = "/canvas-worker.js";
/// 它不能联网，也不能取别的文件，只多一样：能编译 WASM。
const WORKER_SECURITY: &str = "default-src 'none'; script-src 'wasm-unsafe-eval'";

/// 框里的页面能做什么。没有写的都不行：换掉外层、开新窗口、弹窗、下载、全屏、锁住鼠标。
/// 要 `allow-same-origin`：它本来就是另一个来源；没有的话画布的 Worker 开不了。
pub const SANDBOX: &str = "allow-scripts allow-same-origin allow-forms";

/// 管安全的头按哪一份写。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Policy {
    /// 自己的页面和接口
    Own,
    /// 画布的 Worker
    Worker,
    /// 外层：里面能放一个框，只能是这个来源的页面
    Around(String),
    /// 框里的，是别的设备的页面：只有这个来源能放它
    Inside(String),
    /// 也是别的设备的页面，在安卓版里单独一个窗口：谁也不能放它
    Alone,
}

impl Policy {
    /// 自己的一个文件要带的。
    pub fn of(path: &str) -> Self {
        match path == WORKER {
            true => Self::Worker,
            false => Self::Own,
        }
    }

    /// 要带的头，一项一项的。
    pub fn headers(&self) -> Vec<(&'static str, Cow<'static, str>)> {
        let own = SECURITY.lines().filter_map(|l| l.split_once(": "));
        own.filter_map(|(k, v)| {
            let v: Cow<_> = match (self, k) {
                (Self::Worker, "Content-Security-Policy") => WORKER_SECURITY.into(),
                (Self::Around(inside), "Content-Security-Policy") => {
                    format!("{v}; frame-src {inside}").into()
                }
                (Self::Inside(around), "Content-Security-Policy") => {
                    let v = v.replace(
                        "frame-ancestors 'none'",
                        &format!("frame-ancestors {around}"),
                    );
                    format!("{v}; sandbox {SANDBOX}").into()
                }
                (Self::Inside(_), "X-Frame-Options") => return None,
                (Self::Alone, "Content-Security-Policy") => {
                    format!("{v}; sandbox {SANDBOX}").into()
                }
                _ => v.into(),
            };
            Some((k, v))
        })
        .collect()
    }
}

pub fn write(s: &mut TcpStream, r: &Reply, head_only: bool) -> io::Result<()> {
    let until = Instant::now() + WRITE_TIME;
    let cookie = match &r.cookie {
        Some(c) => format!("Set-Cookie: {c}\r\n"),
        None => String::new(),
    };
    let security: String = (r.policy.headers().iter())
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    let head = format!(
        "HTTP/1.1 {} -\r\nContent-Type: {}\r\nContent-Length: {}\r\n{security}Connection: close\r\n{cookie}\r\n",
        r.status,
        r.content_type,
        r.body.len()
    );
    let body: &[u8] = if head_only { &[] } else { &r.body };
    for mut part in [head.as_bytes(), body] {
        while !part.is_empty() {
            s.set_write_timeout(Some(left(until)?))?;
            let n = s.write(part)?;
            part = &part[n..];
        }
    }
    s.shutdown(Shutdown::Write)?;
    // 对方可能还在发：读掉一些再关，否则它会收到重置而看不到回答
    let until = Instant::now() + Duration::from_millis(500);
    let mut rest = [0; 8192];
    while let Ok(d) = left(until) {
        s.set_read_timeout(Some(d))?;
        if s.read(&mut rest)? == 0 {
            break;
        }
    }
    Ok(())
}
