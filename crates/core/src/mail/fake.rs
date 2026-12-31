//! 测试用的假邮箱：说一点 IMAP 的小服务器，可以让它慢、断开、说胡话。

use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};

pub(crate) const USER: &str = "me@example.com";
pub(crate) const CODE: &str = "abcd-efgh-1234";

#[derive(Clone)]
pub(crate) struct Letter {
    pub uid: u32,
    pub raw: Vec<u8>,
    pub seen: bool,
    pub received_ms: i64,
}

#[derive(Clone)]
pub(crate) struct Folder {
    pub validity: u32,
    pub letters: Vec<Letter>,
}

/// 收到一条命令时另外做的事。
pub(crate) enum Trick {
    /// 不照常回答，说这些
    Say(Vec<u8>),
    /// 说完这些就断开
    SayAndCut(Vec<u8>),
    /// 过一会儿再照常回答
    Wait(Duration),
}

type Tricks = Arc<dyn Fn(&str) -> Option<Trick> + Send + Sync>;

pub(crate) struct State {
    pub hello: String,
    pub code: String,
    /// 协议里的名字 → 文件夹
    pub folders: BTreeMap<String, Folder>,
    /// 像网易那样，没说自己是谁就不让看信
    pub wants_id: bool,
    /// 没有就照常
    pub tricks: Option<Tricks>,
    /// 收到过的命令，没有编号和授权码
    pub log: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct FakeMail {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<State>>,
}

impl FakeMail {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = State {
            hello: "* OK [CAPABILITY IMAP4rev1] ready".into(),
            code: CODE.into(),
            folders: BTreeMap::from([("INBOX".into(), Folder::new(7))]),
            wants_id: false,
            tricks: None,
            log: vec![],
        };
        let state = Arc::new(Mutex::new(state));
        let shared = state.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let state = shared.clone();
                std::thread::spawn(move || {
                    let _ = serve(s, &state);
                });
            }
        });
        Self { addr, state }
    }

    pub fn change(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }

    /// 收件箱来一封信，返回编号。
    pub fn deliver(&self, raw: impl Into<Vec<u8>>, received_ms: i64) -> u32 {
        let mut s = self.state.lock().unwrap();
        s.folders
            .get_mut("INBOX")
            .unwrap()
            .add(raw.into(), received_ms)
    }

    /// 收到过的命令，顺便清空。
    pub fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().log)
    }
}

impl Folder {
    pub fn new(validity: u32) -> Self {
        let letters = vec![];
        Self { validity, letters }
    }

    pub fn add(&mut self, raw: Vec<u8>, received_ms: i64) -> u32 {
        // 中间空着几个，像删过信
        let uid = self.letters.last().map_or(3, |l| l.uid + 2);
        self.letters.push(Letter {
            uid,
            raw,
            seen: false,
            received_ms,
        });
        uid
    }
}

/// 一封简单的信。
pub(crate) fn letter(from: &str, subject: &str, body: &str) -> String {
    format!(
        "From: {from}\r\nTo: {USER}\r\nSubject: {subject}\r\nDate: Wed, 30 Dec 2026 08:00:00 +0800\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
}

fn serve(s: TcpStream, state: &Mutex<State>) -> std::io::Result<()> {
    let mut out = s.try_clone()?;
    out.write_all(format!("{}\r\n", state.lock().unwrap().hello).as_bytes())?;
    let mut opened: Option<Folder> = None;
    let mut said_id = false;
    for line in BufReader::new(s).lines() {
        let line = line?;
        let (tag, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let word = rest.split(' ').next().unwrap_or("").to_uppercase();
        let tricks = {
            let mut st = state.lock().unwrap();
            let shown = rest.replace(&st.code, "…");
            st.log.push(shown);
            st.tricks.clone()
        };
        match tricks.and_then(|t| t(rest)) {
            Some(Trick::Say(b)) => {
                let b = String::from_utf8_lossy(&b).replace("TAG", tag);
                out.write_all(b.as_bytes())?;
                continue;
            }
            Some(Trick::SayAndCut(b)) => {
                out.write_all(&b)?;
                return Ok(());
            }
            Some(Trick::Wait(d)) => std::thread::sleep(d),
            None => {}
        }
        let st = state.lock().unwrap();
        let mut answer: Vec<u8> = vec![];
        let ok = match word.as_str() {
            "LOGIN" => match rest == format!("LOGIN \"{USER}\" \"{}\"", st.code) {
                true => "OK [CAPABILITY IMAP4rev1] done",
                false => "NO [AUTHENTICATIONFAILED] Authentication failed.",
            },
            "ID" => {
                said_id = true;
                answer.extend(b"* ID (\"name\" \"fake\")\r\n");
                "OK done"
            }
            "LIST" => {
                for name in st.folders.keys() {
                    let l = format!("* LIST (\\HasNoChildren) \"/\" \"{name}\"\r\n");
                    answer.extend(l.as_bytes());
                }
                answer.extend(b"* LIST (\\Noselect) \"/\" \"[Gmail]\"\r\n");
                "OK done"
            }
            "EXAMINE" if st.wants_id && !said_id => {
                "NO EXAMINE Unsafe Login. Please contact kefu@188.com for help"
            }
            "EXAMINE" => {
                let name = rest["EXAMINE ".len()..].trim_matches('"');
                opened = st.folders.get(name).cloned();
                match &opened {
                    Some(f) => {
                        let next = f.letters.last().map_or(1, |l| l.uid + 1);
                        answer.extend(
                            format!(
                                "* {} EXISTS\r\n* 0 RECENT\r\n* FLAGS (\\Seen \\Answered)\r\n\
                                 * OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {next}] ok\r\n",
                                f.letters.len(),
                                f.validity
                            )
                            .as_bytes(),
                        );
                        "OK [READ-ONLY] done"
                    }
                    None => "NO [NONEXISTENT] no such mailbox",
                }
            }
            "FETCH" | "UID" => {
                let by_uid = word == "UID";
                let rest = rest.strip_prefix("UID ").unwrap_or(rest);
                let mut p = rest.splitn(3, ' ').skip(1);
                let (set, items) = (p.next().unwrap(), p.next().unwrap());
                let all = opened.iter().flat_map(|f| f.letters.iter().enumerate());
                for (i, l) in all {
                    let at = i as u32 + 1;
                    let number = if by_uid { l.uid } else { at };
                    if in_set(set, number) {
                        fetch(&mut answer, at, l, items);
                    }
                }
                "OK done"
            }
            "NOOP" => "OK done",
            _ => "BAD what?",
        };
        drop(st);
        answer.extend(format!("{tag} {ok}\r\n").as_bytes());
        out.write_all(&answer)?;
    }
    Ok(())
}

fn in_set(set: &str, n: u32) -> bool {
    set.split(',').any(|part| {
        let (a, b) = part.split_once(':').unwrap_or((part, part));
        (a.parse::<u32>().unwrap()..=b.parse().unwrap()).contains(&n)
    })
}

fn fetch(out: &mut Vec<u8>, at: u32, l: &Letter, items: &str) {
    out.extend(format!("* {at} FETCH (UID {}", l.uid).as_bytes());
    let mut literal = |name: &str, b: &[u8]| {
        out.extend(format!(" {name} {{{}}}\r\n", b.len()).as_bytes());
        out.extend(b);
    };
    let end = l
        .raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(l.raw.len(), |i| i + 4);
    if items.contains("HEADER.FIELDS") {
        let head = String::from_utf8_lossy(&l.raw[..end]).into_owned();
        let mut kept = String::new();
        let mut keep = false;
        for line in head.split_inclusive("\r\n") {
            if !line.starts_with([' ', '\t']) {
                let name = line.split(':').next().unwrap_or("").to_uppercase();
                keep = ["DATE", "FROM", "SENDER", "SUBJECT"].contains(&&*name);
            }
            if keep {
                kept += line;
            }
        }
        // 直接写在里面的旧编码，要原样给
        let b = match std::str::from_utf8(&l.raw[..end]) {
            Ok(_) => (kept + "\r\n").into_bytes(),
            Err(_) => l.raw[..end].to_vec(),
        };
        literal("BODY[HEADER.FIELDS (DATE FROM SENDER SUBJECT)]", &b);
    } else if let Some((_, most)) = items.split_once("BODY.PEEK[]<0.") {
        let most: usize = most.split('>').next().unwrap().parse().unwrap();
        literal("BODY[]<0>", &l.raw[..most.min(l.raw.len())]);
    } else if let Some((_, path)) = items.split_once("BODY.PEEK[") {
        // 只会给出单独的一部分：信里第 n 个分隔之后
        let path = path.split(']').next().unwrap();
        let n: usize = path.parse().unwrap();
        let text = String::from_utf8_lossy(&l.raw).into_owned();
        let part = text.split("--xx\r\n").nth(n).unwrap_or("");
        let body = part.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        let body = body.split("\r\n--xx").next().unwrap();
        literal(&format!("BODY[{path}]"), body.as_bytes());
    }
    if items.contains("BODYSTRUCTURE") {
        let text = String::from_utf8_lossy(&l.raw).into_owned();
        let parts = text.split("--xx\r\n").skip(1).map(|p| {
            let size = p.split_once("\r\n\r\n").map_or(0, |(_, b)| b.trim_end().len());
            match p.contains("text/plain") {
                true => format!("(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"8BIT\" {size} 1 NIL NIL NIL NIL)"),
                false => format!("(\"APPLICATION\" \"PDF\" (\"NAME\" \"a.pdf\") NIL NIL \"BASE64\" {size} NIL (\"ATTACHMENT\" (\"FILENAME\" \"a.pdf\")) NIL NIL)"),
            }
        });
        let all: String = parts.collect();
        out.extend(
            format!(" BODYSTRUCTURE ({all} \"MIXED\" (\"BOUNDARY\" \"xx\") NIL NIL NIL)")
                .as_bytes(),
        );
    }
    if items.contains("FLAGS") {
        let flags = if l.seen { "\\Seen" } else { "" };
        let time: DateTime<Utc> = DateTime::from_timestamp_millis(l.received_ms).unwrap();
        out.extend(
            format!(
                " FLAGS ({flags}) INTERNALDATE \"{}\" RFC822.SIZE {}",
                time.format("%d-%b-%Y %H:%M:%S +0000"),
                l.raw.len()
            )
            .as_bytes(),
        );
    }
    out.extend(b")\r\n");
}
