//! 一问一答：路径、内容 → 状态、内容类型、内容，和网页界面的 `/api` 一样。一条流上问完一个再问下一个，
//! 做完留着再用；大的占着一条时，小的另开一条。
//!
//! 断开时分清两种：`NotDone`、`Refused` 是肯定没有做，`Unknown` 是全发出去了、没等到答复。后一种**绝不自动再发**，
//! 调用的人也不能当成没有做：同一件事可能做两次。要重新连上，看过那边的情况再说。

use std::{
    borrow::Cow,
    io::{self, Read, Write},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{
    lock,
    network::{Address, Network},
    purpose::{Opening, Purpose, Refusal, Reply, read_head, write_head},
    secure::{self, DeviceKey, Identity, Secure, Unsafe},
    streams::{Streams, Way},
};
use crate::{app_file, picking, web::http};

/// 平常的一问，内容最多多大；大的（应用文件、选的文件）由上层看路径另给。都和网页界面一样。
pub const SMALL: usize = http::MAX_BODY;
/// 一问、一答最多多大。
pub const LARGEST: usize = {
    let (file, picked) = (app_file::MAX_FILE + (1 << 20), picking::MAX_BODY);
    if file > picked { file } else { picked }
};
const MAX_PATH: usize = 1024;

/// 连上、核对身份，各最多多久。
pub(super) const CONNECT: Duration = Duration::from_secs(20);
pub(super) const HANDSHAKE: Duration = Duration::from_secs(10);
/// 发完以后，等对方做完多久。
const THINK: Duration = Duration::from_secs(60);
/// 问完的流留多久。不留更久：对方可能已经重新启动，用旧的去问，只能得到“不知道做了没有”，
/// 新开一条只多一个来回。问的一方先丢掉，免得正要用时那边关了。
const KEEP: Duration = Duration::from_secs(10);
const KEEP_ANSWERING: Duration = Duration::from_secs(20);
/// 最多留几条。
const IDLE: usize = 8;
/// 同时新开几条，别的等着。要比对方 `listen.rs` 的 `UNPROVEN` 少得多：超过了它直接断开，看起来像断线了。
const OPENING: usize = 6;

/// 这么多内容最多收发多久：隔着网络，比本机宽得多，但每秒不到 50 KB 就算太慢。
fn time_for(bytes: usize) -> Duration {
    Duration::from_secs(30 + bytes as u64 / (50 << 10))
}

/// 开头的一段。看不懂的字段不理会：两台的版本可以不同。
#[derive(Serialize, Deserialize)]
struct Question {
    path: String,
    length: usize,
}

#[derive(Serialize, Deserialize)]
struct Head {
    status: u16,
    #[serde(default)]
    kind: String,
    length: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    /// 内容类型，和 HTTP 的一样写。对方说的，要用时先看是不是认得的
    pub kind: Cow<'static, str>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            kind: "text/plain; charset=utf-8".into(),
            body: body.into(),
        }
    }
    /// 没有说是什么类型的字节。
    pub fn bytes(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            kind: "application/octet-stream".into(),
            body,
        }
    }
}

/// 没有得到回答。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// 肯定没有做：没有连上，或没有全发出去
    NotDone(String),
    /// 肯定没有做：连上了，对方说不接
    Refused(Refusal),
    /// **不知道做了没有**：全发出去了，没等到答复
    Unknown(String),
}

impl Unanswered {
    pub fn why(&self) -> String {
        match self {
            Self::NotDone(why) | Self::Unknown(why) => why.clone(),
            Self::Refused(why) => why.to_string(),
        }
    }
}

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let done = match self {
            Self::NotDone(_) | Self::Refused(_) => "没有做",
            Self::Unknown(_) => "不知道做了没有",
        };
        write!(f, "{done}：{}", self.why())
    }
}

/// 收 `length` 个字节。对方说得再长，也是收到多少才占多少内存。
fn read_body(from: &mut impl Read, length: usize) -> io::Result<Vec<u8>> {
    let mut body = vec![];
    from.take(length as u64).read_to_end(&mut body)?;
    match body.len() == length {
        true => Ok(body),
        false => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// 读掉 `length` 个字节，不要里面的内容。
fn skip(from: &mut impl Read, length: usize) -> io::Result<()> {
    match io::copy(&mut from.take(length as u64), &mut io::sink())? == length as u64 {
        true => Ok(()),
        false => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// 一台认得的设备，向它提问。
pub struct Peer {
    network: Arc<dyn Network>,
    me: Arc<Identity>,
    streams: Arc<Streams>,
    key: DeviceKey,
    at: Mutex<Address>,
    idle: Mutex<Vec<(Secure, Instant)>>,
    opening: Mutex<usize>,
    opened: Condvar,
}

/// 轮到新开一条；丢掉就让给下一个。
struct Turn<'a>(&'a Peer);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *lock(&self.0.opening) -= 1;
        self.0.opened.notify_one();
    }
}

impl Peer {
    /// `streams`：移除它时用来断开。
    pub fn new(
        network: Arc<dyn Network>,
        me: Arc<Identity>,
        streams: Arc<Streams>,
        key: DeviceKey,
        at: Address,
    ) -> Self {
        Self {
            network,
            me,
            streams,
            key,
            at: Mutex::new(at),
            idle: Mutex::default(),
            opening: Mutex::default(),
            opened: Condvar::new(),
        }
    }

    /// 它换了地址。
    pub fn moved_to(&self, at: Address) {
        *lock(&self.at) = at;
    }

    /// 另开一条流，做一问一答以外的事。对方答应了才返回。
    pub fn start(&self, purpose: Purpose) -> Result<Secure, Unanswered> {
        // 和一问一答的一起排：对方只看总数
        let turn = self.turn(CONNECT).map_err(Unanswered::NotDone)?;
        let mut s = self.open(CONNECT).map_err(Unanswered::NotDone)?;
        s.until(Some(Instant::now() + HANDSHAKE));
        let sent = write_head(&mut s.writing, &Opening { purpose });
        drop(turn);
        match read_head(&mut s.reading) {
            Ok(Reply::Go) => Ok(s),
            Ok(Reply::Refused(why)) => Err(Unanswered::Refused(why)),
            Err(e) => Err(broken(&sent, e)),
        }
    }

    pub fn ask(&self, path: &str, body: &[u8]) -> Result<Answer, Unanswered> {
        self.ask_within(path, body, CONNECT)
    }

    /// 没有留着的流时，`connect` 是连过去最多等多久。
    pub(super) fn ask_within(
        &self,
        path: &str,
        body: &[u8],
        connect: Duration,
    ) -> Result<Answer, Unanswered> {
        use Unanswered::{NotDone, Unknown};
        if path.len() > MAX_PATH || body.len() > LARGEST {
            return Err(NotDone("内容太大".into()));
        }
        // 留着的已经断了就换一条：还什么都没有发，不算重发
        let (mut s, turn) = match self.kept() {
            Some(s) => (s, None),
            None => {
                let turn = self.turn(connect).map_err(NotDone)?;
                (self.open(connect).map_err(NotDone)?, Some(turn))
            }
        };
        let new = turn.is_some();
        let start = Instant::now();
        s.until(Some(start + time_for(body.len())));
        let sent = (|| {
            if new {
                let purpose = Purpose::Ask;
                write_head(&mut s.writing, &Opening { purpose })?;
            }
            // 对方看了开头就让出位子
            drop(turn);
            let length = body.len();
            let path = path.into();
            write_head(&mut s.writing, &Question { path, length })?;
            s.writing.write_all(body)
        })();
        s.until(Some(match &sent {
            // 发出去的可能还有一些在路上，也算上它们要的时间
            Ok(()) => start + time_for(body.len()) + THINK,
            // 没有全发出去，对方就不会做；但它可能是没收完就回绝了，那句话要看到
            Err(_) => Instant::now() + Duration::from_secs(2),
        }));
        if new {
            match read_head(&mut s.reading) {
                Ok(Reply::Go) => {}
                Ok(Reply::Refused(why)) => return Err(Unanswered::Refused(why)),
                Err(e) => return Err(broken(&sent, e)),
            }
        }
        let head: Head = read_head(&mut s.reading).map_err(|e| broken(&sent, e))?;
        if head.length > LARGEST {
            return Err(Unknown("答复太大".into()));
        }
        s.until(Some(Instant::now() + time_for(head.length)));
        let body = read_body(&mut s.reading, head.length).map_err(|e| Unknown(why(&e)))?;
        if sent.is_ok() {
            self.keep(s);
        }
        Ok(Answer {
            status: head.status,
            kind: head.kind.into(),
            body,
        })
    }

    /// 等轮到新开一条，最多等 `within`。
    fn turn(&self, within: Duration) -> Result<Turn<'_>, String> {
        let full = |n: &mut usize| *n >= OPENING;
        let r = self
            .opened
            .wait_timeout_while(lock(&self.opening), within, full);
        let (mut n, _) = r.unwrap_or_else(|e| e.into_inner());
        if *n >= OPENING {
            return Err("正在连的太多，没有轮到".into());
        }
        *n += 1;
        Ok(Turn(self))
    }

    /// 连过去，两边核对。
    fn open(&self, within: Duration) -> Result<Secure, String> {
        let at = lock(&self.at).clone();
        let once = || -> Result<_, String> {
            let stream = self.network.connect(&at, within)?;
            Ok(secure::connect(stream, &self.me, self.key, HANDSHAKE))
        };
        let mut opened = once()?;
        // 网络以为还连着，其实对方已经重新启动，要试过才知道：再连一次。还没有问，不算重发
        if let Err(Unsafe::Failed(_)) = opened {
            opened = once()?;
        }
        let s = opened.map_err(|e| e.to_string())?;
        self.streams.add(&s, Way::Out);
        Ok(s)
    }

    /// 刚才还留着的流全断了：它多半不在了，重新连可能要等很久。
    pub fn lost(&self) -> bool {
        let mut idle = lock(&self.idle);
        idle.retain(|(_, since)| since.elapsed() < KEEP);
        !idle.is_empty() && !idle.iter().any(|(s, _)| s.quiet())
    }

    fn kept(&self) -> Option<Secure> {
        let mut idle = lock(&self.idle);
        idle.retain(|(s, since)| since.elapsed() < KEEP && s.quiet());
        idle.pop().map(|(s, _)| s)
    }

    fn keep(&self, s: Secure) {
        let mut idle = lock(&self.idle);
        if idle.len() < IDLE {
            idle.push((s, Instant::now()));
        }
    }
}

/// 等答复时断了。
fn broken(sent: &io::Result<()>, e: io::Error) -> Unanswered {
    if let Err(first) = sent {
        return Unanswered::NotDone(format!("没有发完：{}", why(first)));
    }
    // 那边在安全层就回绝了，根本没有看内容
    let tls = e.get_ref().and_then(|x| x.downcast_ref());
    if let Some(rustls::Error::AlertReceived(_)) = tls {
        return Unanswered::NotDone(Unsafe::from(e).to_string());
    }
    Unanswered::Unknown(why(&e))
}

fn why(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::TimedOut => "太久没有动静".into(),
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset => "连接断了".into(),
        io::ErrorKind::InvalidData => "对方说的看不懂".into(),
        _ => e.to_string(),
    }
}

/// 上层怎么看、怎么答。
pub trait Answers: Send + Sync {
    /// 认不认得这台设备。不认得的，说一声就断开。
    fn knows(&self, who: &DeviceKey) -> bool;
    /// 问这个路径，内容最多收多大。
    fn accepts(&self, who: &DeviceKey, path: &str) -> usize;
    fn answer(&self, who: &DeviceKey, path: &str, body: Vec<u8>) -> Answer;
    /// 正显示着配对码：这时陌生人也能来，凭口令。
    fn pairs(&self) -> bool {
        false
    }
    /// 有人来配对，从头谈到完；`pairs` 为真时才会有。
    fn pair(&self, _: Secure) {}
    /// 认得的一台要转发单子上的一条，从头到完。能不能用由这里查。
    fn forward(&self, _: Secure, _port: &str) {}
}

/// 在一条流上一直答，直到对方不问了、断了，或说的看不懂。
pub(super) fn answer_all(mut s: Secure, answers: &dyn Answers) -> io::Result<()> {
    let who = s.peer;
    loop {
        s.until(Some(Instant::now() + KEEP_ANSWERING));
        let q: Question = read_head(&mut s.reading)?;
        let most = answers.accepts(&who, &q.path).min(LARGEST);
        s.until(Some(Instant::now() + time_for(q.length.min(LARGEST))));
        let a = if q.path.len() > MAX_PATH || q.length > most {
            // 照样读完，那边才能接着问下一个；读了就丢，不占内存
            skip(&mut s.reading, q.length)?;
            Answer::text(413, "内容太大")
        } else {
            let body = read_body(&mut s.reading, q.length)?;
            answers.answer(&who, &q.path, body)
        };
        s.until(Some(Instant::now() + time_for(a.body.len())));
        reply(&mut s, a)?;
        // 刚移除的，答完这一句就断开；对方再连来就会知道
        if !answers.knows(&who) {
            return Ok(());
        }
    }
}

fn reply(s: &mut Secure, a: Answer) -> io::Result<()> {
    let head = Head {
        status: a.status,
        kind: a.kind.into(),
        length: a.body.len(),
    };
    write_head(&mut s.writing, &head)?;
    s.writing.write_all(&a.body)
}
