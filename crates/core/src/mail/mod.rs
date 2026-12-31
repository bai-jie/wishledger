//! 收邮件：用户加的邮箱（accounts.rs），和从里面读信。能力在 `builtin/mail.rs`，看新邮件在 watch.rs。
//!
//! 只读：IMAP 只用 `EXAMINE` 和 `BODY.PEEK`，不改已读，不移动，不删（imap.rs）。
//! 只连公网地址，只用 TLS，证书核对过（conn.rs）；授权码只经 `Core::credential` 取，只在登录那一下用。
//! 服务器的回答和信都是外来的：大小、层数、时间都有上限，信在沙箱的子进程里解析（letter.rs、child.rs）。

pub mod accounts;
mod child;
mod conn;
#[cfg(test)]
pub(crate) mod fake;
mod imap;
pub(crate) mod letter;
mod private;
pub mod servers;
pub(crate) mod watch;

use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
    time::{Duration, Instant},
};

pub(crate) use child::run;
use conn::Wait;
use imap::{Found, Imap, Opened};
use letter::{Attached, Head, Letter, PartSpec, Person, Reader, Taken};
use rusqlite::{Transaction, params};
use serde_json::json;

use crate::{
    capability::{MailItem, MailPerson},
    core::Core,
    ledger::DbResult,
    sandbox::Stop,
    types::{ErrorCode, RequestError},
};

/// 哪些应用能看像验证码的邮件。默认都不能，用户在应用的权限里一个个打开。
pub(crate) const SENSITIVE: &str = "mail_sensitive";

/// 一封信先只取这么多：文字都在前面，后面是附件。
const LETTER: usize = 512 * 1024;
/// 一次取几封的信头。
const BATCH: u32 = 50;
/// 找信时，一次最多往前看多少封。
const MOST_SEEN: u32 = 1000;
/// 用完的连接留这么久，接着用时不用重新登录。
const IDLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct MailPolicy {
    /// 从排队到做完，一次最多多久
    pub timeout: Duration,
    /// 隔多久看一次有没有新邮件
    pub every: Duration,
    /// 只在测试和调试版里有：不管是哪个邮箱都连到这里，不加密。发布的程序里没有
    #[cfg(any(test, debug_assertions))]
    pub test_server: Option<std::net::SocketAddr>,
}

impl Default for MailPolicy {
    fn default() -> Self {
        let usual = Self {
            timeout: Duration::from_secs(40),
            every: Duration::from_secs(300),
            #[cfg(any(test, debug_assertions))]
            test_server: None,
        };
        // 假邮箱不怕看得勤
        #[cfg(any(test, debug_assertions))]
        if let Some(a) = test_server() {
            return Self {
                every: Duration::from_secs(2),
                test_server: Some(a),
                ..usual
            };
        }
        usual
    }
}

/// 界面的端到端测试（tests/ui）用它换成本机的假邮箱。只认本机的地址。
#[cfg(any(test, debug_assertions))]
fn test_server() -> Option<std::net::SocketAddr> {
    let set = std::env::var("WISHLEDGER_TEST_MAIL").ok()?;
    let addr: std::net::SocketAddr = set.parse().ok()?;
    addr.ip().is_loopback().then_some(addr)
}

/// 没有做成的原因，都能直接给用户看，里面没有授权码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MailError {
    /// 连不上，或中途断了
    Offline(String),
    /// 不让登录：授权码不对、没有打开 IMAP
    Login(String),
    /// 邮箱说现在不行，过一会儿再试
    Busy(String),
    /// 没有这个邮箱、文件夹、这封信
    Gone(String),
    TooBig(String),
    /// 这封信本身看不懂
    Unreadable(String),
    /// 应用停用了、用户点了停止
    Stopped(String),
    Failed(String),
}

impl fmt::Display for MailError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Offline(m)
            | Self::Login(m)
            | Self::Busy(m)
            | Self::Gone(m)
            | Self::TooBig(m)
            | Self::Unreadable(m)
            | Self::Stopped(m)
            | Self::Failed(m) => m,
        })
    }
}

impl From<MailError> for RequestError {
    fn from(e: MailError) -> Self {
        let code = match &e {
            MailError::Offline(_) => ErrorCode::Network,
            MailError::Login(_) | MailError::Busy(_) => ErrorCode::Unavailable,
            MailError::Gone(_) => ErrorCode::NotFound,
            MailError::TooBig(_) => ErrorCode::LimitExceeded,
            MailError::Unreadable(_) => ErrorCode::Unsupported,
            MailError::Stopped(_) => ErrorCode::Denied,
            MailError::Failed(_) => ErrorCode::Failed,
        };
        RequestError::new(code, e.to_string())
    }
}

type MailResult<T> = Result<T, MailError>;

/// 应用能看的范围：一个邮箱里的一个文件夹。写成 `me@example.com/INBOX`；地址里不会有 `/`。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub address: String,
    pub folder: String,
}

impl Place {
    pub fn read(s: &str) -> Option<Self> {
        let (address, folder) = s.split_once('/')?;
        let ok = servers::address(address).as_deref() == Some(address)
            && !folder.is_empty()
            && folder.chars().count() <= 200
            && !folder.chars().any(crate::text::is_deceptive);
        ok.then(|| Self {
            address: address.into(),
            folder: folder.into(),
        })
    }

    /// 给人看的写法。
    pub fn shown(s: &str) -> String {
        match s.split_once('/') {
            Some((address, "INBOX")) => format!("{address} 的收件箱"),
            Some((address, folder)) => format!("{address} 的“{folder}”"),
            None => s.into(),
        }
    }
}

/// 一封信在文件夹里的编号：`UIDVALIDITY-UID`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MailId {
    pub validity: u32,
    pub uid: u32,
}

impl MailId {
    pub fn read(s: &str) -> Option<Self> {
        let (validity, uid) = s.split_once('-')?;
        let id = Self {
            validity: validity.parse().ok()?,
            uid: uid.parse().ok()?,
        };
        (id.to_string() == s).then_some(id)
    }
}

impl fmt::Display for MailId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}-{}", self.validity, self.uid)
    }
}

/// 找到的一封。
#[derive(Debug, Clone)]
pub(crate) struct Mail {
    pub id: MailId,
    pub head: Head,
    pub unread: bool,
    /// 邮箱收到它的时间；没有就用信里写的
    pub received_ms: i64,
    pub size: u64,
}

impl Mail {
    fn new(validity: u32, f: &Found, head: Head) -> Self {
        Self {
            id: MailId {
                validity,
                uid: f.uid,
            },
            received_ms: match f.received_ms {
                0 => head.date_ms.unwrap_or(0),
                n => n,
            },
            unread: f.unread,
            size: f.size,
            head,
        }
    }

    pub fn item(self) -> MailItem {
        MailItem {
            id: self.id.to_string(),
            from: self.head.from.into(),
            subject: self.head.subject,
            received_ms: self.received_ms,
            unread: self.unread,
            size: self.size,
        }
    }
}

impl From<Person> for MailPerson {
    fn from(p: Person) -> Self {
        Self {
            name: p.name,
            address: p.address,
        }
    }
}

/// 找哪些信。
pub(crate) struct Search<'a> {
    /// 只要比它新的
    pub after: Option<MailId>,
    /// 只要比它旧的
    pub before: Option<MailId>,
    /// 比这个时间早的都不要；一批全都更早时就不再往前找
    pub since_ms: Option<i64>,
    pub wanted: &'a dyn Fn(&Mail) -> bool,
    pub most: usize,
}

pub(crate) struct Listed {
    /// 新的在前
    pub mails: Vec<Mail>,
    /// 接着往前找时从哪里开始；没有就是找完了
    pub next: Option<MailId>,
}

/// 各个邮箱的连接。一个邮箱同时只用一条：有的邮箱开几条就不让连了。
#[derive(Default)]
pub(crate) struct Mailboxes {
    all: Mutex<HashMap<String, Slot>>,
    /// 改邮箱时一次一个
    setting: Mutex<()>,
    watching: Mutex<watch::Watching>,
}

type Slot = Arc<Mutex<Option<Idle>>>;

/// 刚用过、还登录着的一条。
struct Idle {
    imap: Imap,
    since: Instant,
}

impl Mailboxes {
    fn slot(&self, address: &str) -> Slot {
        let mut all = self.all.lock().unwrap();
        all.entry(address.into()).or_default().clone()
    }

    /// 很久没用的断开。
    fn close_idle(&self) {
        let all: Vec<Slot> = self.all.lock().unwrap().values().cloned().collect();
        for s in all {
            if let Ok(mut s) = s.try_lock() {
                s.take_if(|i| i.since.elapsed() >= IDLE);
            }
        }
    }

    /// 改了授权码、删了邮箱：以前登录的不接着用。正在用的那一次做完为止。
    fn forget(&self, address: &str) {
        self.all.lock().unwrap().remove(address);
    }
}

/// 等前面的用完。
fn turn<'a>(slot: &'a Mutex<Option<Idle>>, wait: Wait) -> MailResult<MutexGuard<'a, Option<Idle>>> {
    loop {
        match slot.try_lock() {
            Ok(g) => return Ok(g),
            Err(TryLockError::Poisoned(g)) => return Ok(g.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        wait.check()?;
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn no_mail() -> MailError {
    MailError::Gone("这封邮件已经不在这个文件夹里了".into())
}

/// 编号是不是这个文件夹现在用的那一套。
fn same_set(id: MailId, now: Opened) -> MailResult<u32> {
    match id.validity == now.validity {
        true => Ok(id.uid),
        false => Err(MailError::Gone(
            "邮箱给邮件重新编了号，以前的编号都不能用了，要重新列一遍".into(),
        )),
    }
}

/// 卸载、不再读邮件时：以后的同名应用、以后再要时，用户要重新打开。
pub(crate) fn forget_sensitive(tx: &Transaction, app: &str) -> DbResult<()> {
    let sql = "UPDATE config SET value = (SELECT json_group_array(value)
           FROM json_each(config.value) WHERE value <> ?2) WHERE key = ?1";
    tx.execute(sql, params![SENSITIVE, app]).map(|_| ())
}

impl Core {
    /// 像验证码、重置密码的邮件，用户让不让这个应用看。
    pub(crate) fn gives_sensitive(&self, app: &str) -> DbResult<bool> {
        let on: Option<BTreeSet<String>> = self.config(SENSITIVE)?;
        Ok(on.is_some_and(|s| s.contains(app)))
    }

    pub(crate) fn set_gives_sensitive(&self, app: &str, on: bool) -> DbResult<()> {
        let mut all: BTreeSet<String> = self.config(SENSITIVE)?.unwrap_or_default();
        match on {
            true => all.insert(app.into()),
            false => all.remove(app),
        };
        self.set_config(SENSITIVE, Some(json!(all)))
    }

    fn mail_wait<'a>(&self, stop: Stop<'a>) -> Wait<'a> {
        Wait::new(self.options.mail.timeout, stop)
    }

    fn mail_reader<'a>(&'a self, stop: Stop<'a>) -> Reader<'a> {
        Reader {
            helper: self.options.helper.as_ref(),
            stop,
        }
    }

    /// 用只读的方式打开一个文件夹，做一件事。登录、重新用刚才的连接都在这里。
    fn in_folder<T>(
        &self,
        place: &Place,
        wait: Wait,
        f: impl FnOnce(&mut Imap, Opened) -> MailResult<T>,
    ) -> MailResult<T> {
        let account = self.usable_account(&place.address)?;
        let slot = self.mailboxes.slot(&place.address);
        let mut held = turn(&slot, wait)?;
        let kept = held.take().filter(|i| i.since.elapsed() < IDLE);
        let kept = kept.and_then(|mut i| match i.imap.open(&place.folder, wait) {
            Ok(o) => Some(Ok((i.imap, o))),
            // 没在用时断了，重新登录一次
            Err(MailError::Offline(_)) => None,
            Err(e) => Some(Err(e)),
        });
        let (mut imap, opened) = match kept {
            Some(r) => r?,
            None => {
                let mut imap = self
                    .log_in(&place.address, &account, wait)
                    .inspect_err(|_| self.tell_refused(&place.address, &account))?;
                let opened = imap.open(&place.folder, wait)?;
                (imap, opened)
            }
        };
        // 出了错的连接不留：不知道读到了哪里
        let out = f(&mut imap, opened)?;
        *held = Some(Idle {
            imap,
            since: Instant::now(),
        });
        Ok(out)
    }

    /// 从新到旧找信。
    pub(crate) fn find_mails(&self, place: &Place, s: &Search, stop: Stop) -> MailResult<Listed> {
        let wait = self.mail_wait(stop);
        let reader = self.mail_reader(stop);
        self.in_folder(place, wait, |imap, now| {
            let after = s
                .after
                .map(|id| same_set(id, now))
                .transpose()?
                .unwrap_or(0);
            let mut to = match s.before {
                Some(id) => {
                    let uid = same_set(id, now)?.saturating_sub(1);
                    imap.after(uid, now.count, wait)? - 1
                }
                None => now.count,
            };
            let mut mails = vec![];
            let mut seen = 0;
            while to > 0 {
                let from = to.saturating_sub(BATCH - 1).max(1);
                let found = imap.heads(from, to, wait)?;
                let raw: Vec<_> = found.iter().map(|f| f.raw.clone()).collect();
                let heads = reader.heads(&raw)?;
                let mut any_new = false;
                let mut last = None;
                for (f, head) in found.iter().zip(heads).rev() {
                    if f.uid <= after {
                        return Ok(Listed { mails, next: None });
                    }
                    let m = Mail::new(now.validity, f, head);
                    last = Some(m.id);
                    if s.since_ms.is_some_and(|t| m.received_ms < t) {
                        continue;
                    }
                    any_new = true;
                    if !(s.wanted)(&m) {
                        continue;
                    }
                    mails.push(m);
                    if mails.len() >= s.most {
                        let next = last.filter(|_| f.at > 1);
                        return Ok(Listed { mails, next });
                    }
                }
                if s.since_ms.is_some() && !any_new && !found.is_empty() {
                    break;
                }
                seen += to - from + 1;
                to = from - 1;
                if seen >= MOST_SEEN {
                    let next = last.filter(|_| to > 0);
                    return Ok(Listed { mails, next });
                }
            }
            Ok(Listed { mails, next: None })
        })
    }

    /// 读一封。
    pub(crate) fn read_mail(
        &self,
        place: &Place,
        id: MailId,
        stop: Stop,
    ) -> MailResult<(Mail, Letter)> {
        let (f, parts) = self.fetch_mail(place, id, stop)?;
        let cut = is_cut(&f);
        let unknown = cut && parts.is_none();
        let mut letter = self.mail_reader(stop).letter(&f.raw, parts)?;
        letter.more_attachments |= unknown;
        Ok((Mail::new(id.validity, &f, letter.head.clone()), letter))
    }

    fn fetch_mail(
        &self,
        place: &Place,
        id: MailId,
        stop: Stop,
    ) -> MailResult<(Found, Option<Vec<PartSpec>>)> {
        let wait = self.mail_wait(stop);
        self.in_folder(place, wait, |imap, now| {
            let uid = same_set(id, now)?;
            let f = imap.letter(uid, LETTER, wait)?.ok_or_else(no_mail)?;
            let parts = match is_cut(&f) {
                true => imap.parts(uid, wait)?,
                false => None,
            };
            Ok((f, parts))
        })
    }

    /// 取一个附件。`most`：解开后最多多少字节。
    pub(crate) fn mail_attachment(
        &self,
        place: &Place,
        id: MailId,
        number: u32,
        most: u64,
        stop: Stop,
    ) -> MailResult<(Mail, Taken)> {
        let reader = self.mail_reader(stop);
        let (f, parts) = self.fetch_mail(place, id, stop)?;
        let Some(parts) = parts else {
            let t = reader.attachment(&f.raw, number, most)?;
            let head = reader.heads(std::slice::from_ref(&f.raw))?.remove(0);
            return Ok((Mail::new(id.validity, &f, head), t));
        };
        // 名字、像不像验证码，从开头那一段看；内容单独取
        let letter = reader.letter(&f.raw, Some(parts.clone()))?;
        let is_it = |a: &&Attached| a.number == number;
        let spec = parts.get((number as usize).wrapping_sub(1));
        let (Some(a), Some(spec)) = (letter.attachments.iter().find(is_it), spec) else {
            return Err(letter::no_attachment(number));
        };
        // 编码以后要大三分之一多，另有换行
        let raw_most = most * 3 / 2;
        let too_big = || {
            let m = format!("附件超过 {} MB，读不了", most / 1_000_000);
            MailError::TooBig(m)
        };
        if spec.size > raw_most {
            return Err(too_big());
        }
        let wait = self.mail_wait(stop);
        let raw = self.in_folder(place, wait, |imap, now| {
            let uid = same_set(id, now)?;
            let raw = imap.part(uid, &spec.path, raw_most as usize, wait)?;
            raw.ok_or_else(no_mail)
        })?;
        // 比说好的大的，读过去时没有留
        if raw.is_empty() && spec.size > 0 {
            return Err(too_big());
        }
        let t = reader.part(&raw, &spec.encoding, most)?;
        let (name, kind) = (a.name.clone(), a.kind.clone());
        let sensitive = letter.head.sensitive;
        let mail = Mail::new(id.validity, &f, letter.head);
        Ok((
            mail,
            Taken {
                name,
                kind,
                sensitive,
                ..t
            },
        ))
    }
}

/// 只取到了开头。不看邮箱说的总大小：有的说不准。
fn is_cut(f: &Found) -> bool {
    f.raw.len() >= LETTER
}
