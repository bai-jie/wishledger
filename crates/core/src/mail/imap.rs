//! IMAP 里用到的很少一部分：登录、列出文件夹、用只读的方式打开（`EXAMINE`）、取信（`BODY.PEEK`，不改已读）。
//!
//! 自己写，不用现成的库：要的很少，而对方的回答不可信，长度、嵌套、个数都要有上限。
//! 只发这里写着的几条命令，没有一条会改邮箱里的东西。不用 `SEARCH`：各家的毛病很多，
//! 找信都是把信头取回来自己比。

use chrono::DateTime;

use super::{
    MailError,
    conn::{Conn, Wait},
    letter::PartSpec,
};
use crate::{
    secrets::SecretValue,
    text::{clip, escape},
};

/// 一条命令的回答一共最多多大，信和附件的内容也算在里面。
const MOST: u64 = 16 << 20;
/// 一封的信头最多多大，更大的当没有。
const MAX_HEAD: usize = 64 * 1024;
const MAX_NESTING: usize = 32;
const MAX_ITEMS: usize = 50_000;
/// 一封信最多看几部分。
const MAX_PARTS: usize = 500;
const MAX_FOLDERS: usize = 500;
/// 一个文件夹最多几封。真的不会有这么多；再大，后面算第几封时会超出 `u32`。
const MAX_MAILS: u64 = 100_000_000;

/// 回答里的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    /// 没有引号的一个词，如 `FLAGS`、`172`、`NIL`
    Atom(Vec<u8>),
    /// 带引号，或另外报了长度的
    Text(Vec<u8>),
    List(Vec<Item>),
}

impl Item {
    fn word(&self) -> Option<String> {
        match self {
            Self::Atom(b) => Some(String::from_utf8_lossy(b).to_ascii_uppercase()),
            _ => None,
        }
    }
    fn number(&self) -> Option<u64> {
        match self {
            Self::Atom(b) => std::str::from_utf8(b).ok()?.parse().ok(),
            _ => None,
        }
    }
    /// 文字；有的服务器该加引号的不加。`NIL` 是没有。
    fn text(&self) -> Option<&[u8]> {
        match self {
            Self::Text(b) => Some(b),
            Self::Atom(b) if !b.eq_ignore_ascii_case(b"nil") => Some(b),
            _ => None,
        }
    }
    fn string(&self) -> String {
        String::from_utf8_lossy(self.text().unwrap_or_default()).into_owned()
    }
    fn list(&self) -> Option<&[Item]> {
        match self {
            Self::List(l) => Some(l),
            _ => None,
        }
    }
}

/// 不是给这条命令的结果，是服务器一路说的。
enum Said {
    /// `* OK [UIDVALIDITY 1] …` 这种，给出整句
    Note(String),
    Data(Vec<Item>),
}

/// 一条命令的结果。
struct Done {
    ok: bool,
    /// 服务器写的说明
    text: String,
}

/// 打开的文件夹。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Opened {
    /// 有几封
    pub count: u32,
    /// 它变了，以前记的编号就都不算了
    pub validity: u32,
    /// 下一封新来的编号至少是多少；有的服务器不说
    pub next: Option<u32>,
}

/// 一封信的信头那几行，和邮箱记的情况。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    /// 在文件夹里排第几，从 1 开始
    pub at: u32,
    pub uid: u32,
    pub unread: bool,
    pub received_ms: i64,
    pub size: u64,
    pub raw: Vec<u8>,
}

pub(super) struct Imap {
    conn: Conn,
    count: u32,
    /// 只用来从服务器说的话里抹掉它
    code: SecretValue,
}

impl Imap {
    /// 等它打招呼，再登录。
    pub fn login(
        mut conn: Conn,
        user: &str,
        code: &SecretValue,
        wait: Wait,
    ) -> Result<Self, MailError> {
        conn.budget = 64 * 1024;
        let hello = conn.line(wait)?;
        let hello = String::from_utf8_lossy(&hello).into_owned();
        match hello
            .to_ascii_uppercase()
            .split(' ')
            .take(2)
            .collect::<Vec<_>>()[..]
        {
            ["*", "OK"] => {}
            ["*", "BYE"] => {
                let why = said(&hello["* BYE".len()..], code);
                return Err(MailError::Offline(format!("邮箱现在不让连：{why}")));
            }
            _ => {
                let m = "对方不像是收邮件的服务器，检查服务器和端口对不对";
                return Err(MailError::Offline(m.into()));
            }
        }
        let mut s = Self {
            conn,
            count: 0,
            code: code.clone(),
        };
        let line = format!("LOGIN {} {}", quoted(user)?, quoted(&code.0)?);
        let r = s.command(&line, wait, &mut |_| Ok(()))?;
        if !r.ok {
            return Err(refused(&r.text, code));
        }
        // 网易的邮箱不先说自己是谁，就不让看信；别的不认就算了
        let id = format!(
            r#"ID ("name" "wishledger" "version" "{}" "vendor" "wishledger")"#,
            env!("CARGO_PKG_VERSION")
        );
        s.command(&id, wait, &mut |_| Ok(()))?;
        Ok(s)
    }

    /// 能打开的文件夹，写成平常的文字。
    pub fn folders(&mut self, wait: Wait) -> Result<Vec<String>, MailError> {
        let mut out = vec![];
        let r = self.command(r#"LIST "" "*""#, wait, &mut |said| {
            let Said::Data(d) = said else { return Ok(()) };
            let [kind, flags, _, name] = &d[..] else {
                return Ok(());
            };
            let shut =
                |f: &Item| matches!(f.word().as_deref(), Some("\\NOSELECT" | "\\NONEXISTENT"));
            if kind.word().as_deref() != Some("LIST")
                || flags.list().unwrap_or_default().iter().any(shut)
                || out.len() >= MAX_FOLDERS
            {
                return Ok(());
            }
            let raw = name.string();
            // 打开时要能写回一模一样的名字
            let name = names::decode(&raw).filter(|n| names::encode(n) == raw);
            let name = name.filter(|n| !n.is_empty() && n.chars().count() <= 200);
            out.extend(name.filter(|n| !n.chars().any(crate::text::is_deceptive)));
            Ok(())
        })?;
        if !r.ok {
            let why = said(&r.text, &self.code);
            return Err(MailError::Failed(format!("列不出文件夹：{why}")));
        }
        // 收件箱的名字不分大小写
        for n in out.iter_mut().filter(|n| n.eq_ignore_ascii_case("inbox")) {
            *n = "INBOX".into();
        }
        out.sort_by_key(|n| (n != "INBOX", n.clone()));
        out.dedup();
        Ok(out)
    }

    /// 用只读的方式打开。
    pub fn open(&mut self, folder: &str, wait: Wait) -> Result<Opened, MailError> {
        let (mut count, mut validity, mut next) = (None, None, None);
        let line = format!("EXAMINE {}", quoted(&names::encode(folder))?);
        let r = self.command(&line, wait, &mut |s| {
            match s {
                Said::Data(d) => {
                    if let [n, what] = &d[..]
                        && what.word().as_deref() == Some("EXISTS")
                    {
                        count = n.number();
                    }
                }
                Said::Note(t) => {
                    let of = |what: &str| -> Option<u64> {
                        let (_, after) = t.split_once(&format!("[{what} "))?;
                        after.split_once(']')?.0.trim().parse().ok()
                    };
                    validity = of("UIDVALIDITY").or(validity);
                    next = of("UIDNEXT").or(next);
                }
            }
            Ok(())
        })?;
        if !r.ok {
            if r.text.to_ascii_lowercase().contains("unsafe login") {
                let m = "邮箱觉得这次登录不安全，不让看信。到网页版的设置里看看有没有登录提醒，或重新生成授权码";
                return Err(MailError::Login(m.into()));
            }
            let m = format!(
                "打不开文件夹“{}”，可能改了名字或删了",
                clip(&escape(folder), 100)
            );
            return Err(MailError::Gone(m));
        }
        if count.is_some_and(|n| n > MAX_MAILS) {
            return Err(unclear());
        }
        let small = |n: Option<u64>| n.and_then(|n| u32::try_from(n).ok());
        // 0 不合规定，我们用它表示还没有看过
        match (small(count), small(validity).filter(|v| *v > 0)) {
            (Some(count), Some(validity)) => Ok(Opened {
                count,
                validity,
                next: small(next).filter(|n| *n > 0),
            }),
            _ => Err(MailError::Failed(
                "这个邮箱没有给邮件编号，分不清哪些看过".into(),
            )),
        }
    }

    /// 排在 `from` 到 `to` 的几封的信头，按先后。
    pub fn heads(&mut self, from: u32, to: u32, wait: Wait) -> Result<Vec<Found>, MailError> {
        if from == 0 || from > to {
            return Ok(vec![]);
        }
        let what = "BODY.PEEK[HEADER.FIELDS (DATE FROM SENDER SUBJECT)]";
        let line = format!("FETCH {from}:{to} (UID FLAGS INTERNALDATE RFC822.SIZE {what})");
        let mut all = self.fetch(&line, MAX_HEAD, wait)?;
        all.retain(|f| (from..=to).contains(&f.at));
        all.sort_by_key(|f| f.at);
        all.dedup_by_key(|f| f.at);
        Ok(all)
    }

    /// 排在这几个位置的编号，按先后。
    pub fn uids(&mut self, at: &[u32], wait: Wait) -> Result<Vec<(u32, u32)>, MailError> {
        let set: Vec<_> = at.iter().map(u32::to_string).collect();
        let mut out = vec![];
        let r = self.command(&format!("FETCH {} (UID)", set.join(",")), wait, &mut |s| {
            if let Some((n, fields)) = fetched(&s)
                && at.contains(&n)
                && out.len() < 1000
                && let Some(uid) = field(fields, "UID").and_then(Item::number)
            {
                out.push((n, u32::try_from(uid).unwrap_or(0)));
            }
            Ok(())
        })?;
        self.done(&r)?;
        out.sort_unstable();
        out.dedup_by_key(|x| x.0);
        Ok(out)
    }

    /// 第一封编号比 `uid` 大的排第几；没有就是 `count + 1`。
    pub fn after(&mut self, uid: u32, count: u32, wait: Wait) -> Result<u32, MailError> {
        // 答案在 low..=high 里。一次问 16 个位置，十万封也只要几个来回
        let (mut low, mut high) = (1, count + 1);
        while low < high {
            let step = ((high - low) / 16).max(1);
            let at: Vec<u32> = (low..high).step_by(step as usize).take(17).collect();
            let found = self.uids(&at, wait)?;
            if found.is_empty() {
                return Err(MailError::Failed("邮箱没有给出邮件的编号".into()));
            }
            let (was_low, was_high) = (low, high);
            for (n, u) in found {
                match u > uid {
                    true => high = high.min(n),
                    false => low = low.max(n + 1),
                }
            }
            // 正在删信时，前后可能对不上
            low = low.min(high);
            if (low, high) == (was_low, was_high) {
                return Err(MailError::Failed("邮箱给的邮件编号前后对不上".into()));
            }
        }
        Ok(low)
    }

    /// 一封信，最多前 `most` 个字节。没有这封就没有。
    pub fn letter(
        &mut self,
        uid: u32,
        most: usize,
        wait: Wait,
    ) -> Result<Option<Found>, MailError> {
        let line =
            format!("UID FETCH {uid} (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[]<0.{most}>)");
        let all = self.fetch(&line, most, wait)?;
        Ok(all.into_iter().find(|f| f.uid == uid))
    }

    /// 一封信有哪几部分，最里面的，按先后；取它们时要的写法也在里面。
    pub fn parts(&mut self, uid: u32, wait: Wait) -> Result<Option<Vec<PartSpec>>, MailError> {
        let mut out = None;
        let r = self.command(
            &format!("UID FETCH {uid} (UID BODYSTRUCTURE)"),
            wait,
            &mut |s| {
                if let Some((_, fields)) = fetched(&s)
                    && field(fields, "UID").and_then(Item::number) == Some(uid.into())
                    && let Some(Item::List(body)) = field(fields, "BODYSTRUCTURE")
                {
                    let mut all = vec![];
                    walk(body, "", &mut all);
                    out = Some(all);
                }
                Ok(())
            },
        )?;
        self.done(&r)?;
        Ok(out)
    }

    /// 一封信里的一部分，原样。
    pub fn part(
        &mut self,
        uid: u32,
        path: &str,
        most: usize,
        wait: Wait,
    ) -> Result<Option<Vec<u8>>, MailError> {
        let line = format!("UID FETCH {uid} (UID BODY.PEEK[{path}])");
        let mut out = None;
        let r = self.take(&line, most, wait, &mut |s| {
            if let Some((_, fields)) = fetched(&s)
                && field(fields, "UID").and_then(Item::number) == Some(uid.into())
            {
                out = field(fields, "BODY[").and_then(Item::text).map(Vec::from);
            }
            Ok(())
        })?;
        self.done(&r)?;
        Ok(out)
    }

    fn fetch(&mut self, line: &str, most: usize, wait: Wait) -> Result<Vec<Found>, MailError> {
        let mut out = vec![];
        let r = self.take(line, most, wait, &mut |s| {
            let Some((at, fields)) = fetched(&s) else {
                return Ok(());
            };
            // 别人改了已读，服务器也会这样说一声，那里没有我们要的
            let number = |name| field(fields, name).and_then(Item::number);
            let (Some(uid), Some(raw)) = (number("UID"), field(fields, "BODY[")) else {
                return Ok(());
            };
            let flags = field(fields, "FLAGS")
                .and_then(Item::list)
                .unwrap_or_default();
            let time = field(fields, "INTERNALDATE").map(Item::string);
            out.push(Found {
                at,
                uid: u32::try_from(uid).unwrap_or(0),
                unread: !flags.iter().any(|f| f.word().as_deref() == Some("\\SEEN")),
                received_ms: time.and_then(|t| moment(&t)).unwrap_or(0),
                size: number("RFC822.SIZE").unwrap_or(0),
                raw: raw.text().unwrap_or_default().to_vec(),
            });
            Ok(())
        })?;
        self.done(&r)?;
        Ok(out)
    }

    fn done(&self, r: &Done) -> Result<(), MailError> {
        if r.ok {
            return Ok(());
        }
        let why = said(&r.text, &self.code);
        Err(MailError::Failed(format!("邮箱没有给：{why}")))
    }

    fn command(
        &mut self,
        line: &str,
        wait: Wait,
        each: &mut dyn FnMut(Said) -> Result<(), MailError>,
    ) -> Result<Done, MailError> {
        self.take(line, MAX_HEAD, wait, each)
    }

    /// 发一条命令，读到它的结果为止。`most`：另外报了长度的内容，一个最多多大；更大的读过去，当没有。
    fn take(
        &mut self,
        line: &str,
        most: usize,
        wait: Wait,
        each: &mut dyn FnMut(Said) -> Result<(), MailError>,
    ) -> Result<Done, MailError> {
        self.count += 1;
        let tag = format!("w{} ", self.count);
        self.conn.budget = MOST;
        (self.conn).send(format!("{tag}{line}\r\n").as_bytes(), wait)?;
        loop {
            let got = self.conn.line(wait)?;
            if let Some(rest) = got.strip_prefix(tag.as_bytes()) {
                let rest = String::from_utf8_lossy(rest).into_owned();
                let (word, text) = rest.split_once(' ').unwrap_or((&rest, ""));
                let ok = word.eq_ignore_ascii_case("ok");
                let text = text.into();
                return Ok(Done { ok, text });
            }
            let Some(rest) = got.strip_prefix(b"* ") else {
                return Err(unclear());
            };
            let word = rest.split(|c| *c == b' ').next().unwrap_or_default();
            match word.to_ascii_uppercase().as_slice() {
                b"OK" | b"NO" | b"BAD" | b"PREAUTH" => {
                    each(Said::Note(String::from_utf8_lossy(rest).into_owned()))?;
                }
                b"BYE" => {
                    let why = said(&String::from_utf8_lossy(&rest[3..]), &self.code);
                    return Err(MailError::Offline(format!("邮箱断开了连接：{why}")));
                }
                _ => {
                    let d = self.items(rest.to_vec(), most, wait)?;
                    each(Said::Data(d))?;
                }
            }
        }
    }

    /// 一条数据。里面可以有几段另外报长度的内容，每段后面接着下一行。
    fn items(
        &mut self,
        mut line: Vec<u8>,
        most: usize,
        wait: Wait,
    ) -> Result<Vec<Item>, MailError> {
        let mut open: Vec<Vec<Item>> = vec![vec![]];
        let mut count = 0;
        loop {
            let (text, more) = announced(&line);
            split(text, &mut open, &mut count).ok_or_else(unclear)?;
            let Some(n) = more else { break };
            let keep = n <= most;
            let b = self.conn.bytes(n, keep, wait)?;
            open.last_mut().ok_or_else(unclear)?.push(Item::Text(b));
            line = self.conn.line(wait)?;
        }
        match (open.pop(), open.is_empty()) {
            (Some(all), true) => Ok(all),
            _ => Err(unclear()),
        }
    }
}

fn unclear() -> MailError {
    MailError::Failed("邮箱的回答看不懂".into())
}

/// 一行末尾的 `{123}`：接下来有这么多个字节。
fn announced(line: &[u8]) -> (&[u8], Option<usize>) {
    let n = || {
        let inner = line.strip_suffix(b"}")?;
        let from = inner.iter().rposition(|c| *c == b'{')?;
        let digits = &inner[from + 1..];
        let digits = digits.strip_suffix(b"+").unwrap_or(digits);
        let n = std::str::from_utf8(digits).ok()?;
        let n = n.bytes().all(|c| c.is_ascii_digit()).then_some(n)?;
        Some((from, n.parse().ok()?))
    };
    match n() {
        Some((from, n)) => (&line[..from], Some(n)),
        None => (line, None),
    }
}

/// 把一行切成词，接在 `open` 里正开着的那一层。看不懂就没有。
fn split(b: &[u8], open: &mut Vec<Vec<Item>>, count: &mut usize) -> Option<()> {
    let mut at = 0;
    while let Some(c) = b.get(at) {
        *count += 1;
        if *count > MAX_ITEMS {
            return None;
        }
        match c {
            b' ' => at += 1,
            b'(' => {
                if open.len() > MAX_NESTING {
                    return None;
                }
                open.push(vec![]);
                at += 1;
            }
            b')' => {
                let inner = open.pop()?;
                open.last_mut()?.push(Item::List(inner));
                at += 1;
            }
            b'"' => {
                let mut text = vec![];
                loop {
                    at += 1;
                    match *b.get(at)? {
                        b'"' => break,
                        b'\\' => {
                            at += 1;
                            text.push(*b.get(at)?);
                        }
                        c => text.push(c),
                    }
                }
                at += 1;
                open.last_mut()?.push(Item::Text(text));
            }
            _ => {
                let from = at;
                while let Some(c) = b.get(at) {
                    match c {
                        b' ' | b'(' | b')' => break,
                        // `BODY[HEADER.FIELDS (DATE FROM)]` 是一个词
                        b'[' => at += b[at..].iter().position(|c| *c == b']')? + 1,
                        _ => at += 1,
                    }
                }
                open.last_mut()?.push(Item::Atom(b[from..at].to_vec()));
            }
        }
    }
    Some(())
}

/// `* 12 FETCH (…)`：排第几，和括号里的。
fn fetched(s: &Said) -> Option<(u32, &[Item])> {
    let Said::Data(d) = s else { return None };
    let [n, what, Item::List(fields)] = &d[..] else {
        return None;
    };
    (what.word().as_deref() == Some("FETCH")).then_some(())?;
    Some((u32::try_from(n.number()?).ok()?, fields))
}

/// 括号里名字和值交替着写。`BODY[` 只比开头。
fn field<'a>(fields: &'a [Item], name: &str) -> Option<&'a Item> {
    let same = |i: &Item| {
        i.word().is_some_and(|w| match name.ends_with('[') {
            true => w.starts_with(name),
            false => w == name,
        })
    };
    let at = fields.chunks(2).find(|c| same(&c[0]))?;
    at.get(1)
}

/// `17-Jul-2026 02:44:25 -0700`
fn moment(s: &str) -> Option<i64> {
    let t = DateTime::parse_from_str(s.trim(), "%d-%b-%Y %H:%M:%S %z").ok()?;
    Some(t.timestamp_millis())
}

/// `BODYSTRUCTURE`：几部分套在一起时，开头是一个个括号。层数已经有上限。
fn walk(body: &[Item], path: &str, out: &mut Vec<PartSpec>) {
    if out.len() >= MAX_PARTS {
        return;
    }
    let join = |n: usize| match path {
        "" => n.to_string(),
        p => format!("{p}.{n}"),
    };
    if matches!(body.first(), Some(Item::List(_))) {
        let children = body.iter().map_while(Item::list).enumerate();
        for (i, c) in children {
            walk(c, &join(i + 1), out);
        }
        return;
    }
    let text = |i: usize| body.get(i).map(Item::string).unwrap_or_default();
    let kind = format!("{}/{}", text(0), text(1)).to_ascii_lowercase();
    // 有几项只有文字、转发的信才有，排在前面
    let extra = match &*kind {
        "message/rfc822" | "message/global" => 3,
        k if k.starts_with("text/") => 1,
        _ => 0,
    };
    let disposition = body.get(8 + extra).and_then(Item::list);
    out.push(PartSpec {
        // 整封就是一部分的，编号是 1
        path: if path.is_empty() {
            "1".into()
        } else {
            path.into()
        },
        kind,
        params: pairs(body.get(2)),
        encoding: text(5),
        size: body.get(6).and_then(Item::number).unwrap_or(0),
        disposition: disposition.and_then(|d| Some((d.first()?.string(), pairs(d.get(1))))),
    });
}

fn pairs(i: Option<&Item>) -> Vec<(String, String)> {
    let l = i.and_then(Item::list).unwrap_or_default();
    (l.chunks(2).take(50))
        .filter_map(|c| Some((c[0].string(), c.get(1)?.string())))
        .collect()
}

/// 命令里的一段文字。
fn quoted(s: &str) -> Result<String, MailError> {
    if !s.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
        let m = "地址、授权码里有不能用的字符";
        return Err(MailError::Failed(m.into()));
    }
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// 服务器写的话，给人看：短一点，去掉开头的 `[…]`，抹掉授权码。
fn said(text: &str, code: &SecretValue) -> String {
    let text = code.hide(text.trim());
    let text = match text.strip_prefix('[').and_then(|t| t.split_once(']')) {
        Some((_, rest)) if !rest.trim().is_empty() => rest.trim(),
        _ => &text,
    };
    match text.is_empty() {
        true => "没有说原因".into(),
        false => clip(&escape(text), 300),
    }
}

fn told(what: &str, text: &str, code: &SecretValue) -> String {
    format!("{what}。对方说：{}", said(text, code))
}

/// 登录不了。各家的说法不一样，只认得出一种原因时才说得具体。
fn refused(text: &str, code: &SecretValue) -> MailError {
    let t = text.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let busy = any(&[
        "[unavailable]",
        "[inuse]",
        "[limit]",
        "too many",
        "frequen",
        "try again",
        "temporar",
        "频繁",
        "稍后",
    ]);
    let shut = any(&[
        "not enabled",
        "disabled",
        "not open",
        "not been enabled",
        "turned off",
        "未开启",
        "没有开启",
        "未开通",
        "已关闭",
    ]);
    let wants_code = any(&[
        "authorization code",
        "authorisation code",
        "auth code",
        "app password",
        "app-specific",
        "application-specific",
        "授权码",
        "专用密码",
    ]);
    match (busy, shut, wants_code) {
        (true, false, false) => {
            MailError::Busy(told("邮箱说现在不能登录，过一会儿再试", text, code))
        }
        (false, true, false) => MailError::Login(told("这个邮箱还没有打开 IMAP", text, code)),
        (false, false, true) => {
            let m = "这里要填授权码（有的叫应用专用密码），不是平时登录用的密码";
            MailError::Login(told(m, text, code))
        }
        _ => {
            let m = "登录不了：多半是授权码不对，或还没有打开 IMAP";
            MailError::Login(told(m, text, code))
        }
    }
}

/// 文件夹名在协议里的写法：一种改过的 UTF-7（RFC 3501 第 5.1.3 节）。
mod names {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

    pub fn encode(s: &str) -> String {
        let mut out = String::new();
        let mut wide: Vec<u16> = vec![];
        let mut units = [0; 2];
        for c in s.chars() {
            if (' '..='~').contains(&c) {
                close(&mut out, &mut wide);
                out.push(c);
                if c == '&' {
                    out.push('-');
                }
            } else {
                wide.extend_from_slice(c.encode_utf16(&mut units));
            }
        }
        close(&mut out, &mut wide);
        out
    }

    fn close(out: &mut String, wide: &mut Vec<u16>) {
        if wide.is_empty() {
            return;
        }
        out.push('&');
        let (mut bits, mut have) = (0u32, 0);
        for b in wide.drain(..).flat_map(u16::to_be_bytes) {
            bits = bits << 8 | u32::from(b);
            have += 8;
            while have >= 6 {
                have -= 6;
                out.push(LETTERS[(bits >> have & 63) as usize] as char);
            }
        }
        if have > 0 {
            out.push(LETTERS[(bits << (6 - have) & 63) as usize] as char);
        }
        out.push('-');
    }

    pub fn decode(s: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = s;
        while let Some((plain, after)) = rest.split_once('&') {
            out.push_str(plain);
            let (inner, after) = after.split_once('-')?;
            rest = after;
            if inner.is_empty() {
                out.push('&');
                continue;
            }
            let (mut bits, mut have, mut wide) = (0u32, 0, vec![]);
            for c in inner.bytes() {
                let n = LETTERS.iter().position(|l| *l == c)? as u32;
                bits = bits << 6 | n;
                have += 6;
                if have >= 16 {
                    have -= 16;
                    wide.push((bits >> have & 0xffff) as u16);
                }
            }
            out.push_str(&String::from_utf16(&wide).ok()?);
        }
        out.push_str(rest);
        Some(out)
    }
}

#[cfg(test)]
mod tests;
