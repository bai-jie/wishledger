use std::{sync::Arc, time::Duration};

use super::{super::fake::*, *};
use crate::mail::MailPolicy;

const FREE: &(dyn Fn() -> Option<String> + Sync) = &|| None;

fn soon() -> Wait<'static> {
    Wait::new(Duration::from_secs(20), FREE)
}

fn code() -> SecretValue {
    SecretValue(CODE.into())
}

fn conn(m: &FakeMail) -> Conn {
    let policy = MailPolicy {
        test_server: Some(m.addr),
        ..Default::default()
    };
    Conn::open("imap.example.com", 993, &policy, soon()).unwrap()
}

fn log_in(m: &FakeMail) -> Result<Imap, MailError> {
    Imap::login(conn(m), USER, &code(), soon())
}

fn say(m: &FakeMail, at: &'static str, what: &'static str) {
    m.change(|s| {
        s.tricks = Some(Arc::new(move |line| {
            line.starts_with(at)
                .then(|| Trick::Say(what.as_bytes().to_vec()))
        }))
    });
}

#[test]
fn reads_without_touching_anything() {
    let m = FakeMail::start();
    m.change(|s| s.wants_id = true);
    let a = m.deliver(letter("a@b.cn", "one", "first"), 1_000_000);
    let b = m.deliver(letter("a@b.cn", "two", "second"), 2_000_000);
    m.change(|s| s.folders.get_mut("INBOX").unwrap().letters[0].seen = true);
    let mut i = log_in(&m).unwrap();
    let o = i.open("INBOX", soon()).unwrap();
    assert_eq!((o.count, o.validity, o.next), (2, 7, Some(b + 1)));
    let all = i.heads(1, 2, soon()).unwrap();
    let brief = |f: &Found| (f.at, f.uid, f.unread, f.received_ms);
    assert_eq!(
        all.iter().map(brief).collect::<Vec<_>>(),
        [(1, a, false, 1_000_000), (2, b, true, 2_000_000)]
    );
    assert!(String::from_utf8_lossy(&all[1].raw).contains("Subject: two\r\n"));
    assert!(!String::from_utf8_lossy(&all[1].raw).contains("second"));
    let l = i.letter(b, 1 << 20, soon()).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&l.raw).ends_with("second\r\n"));
    assert_eq!(l.size, l.raw.len() as u64);
    assert_eq!(i.letter(b, 10, soon()).unwrap().unwrap().raw.len(), 10);
    assert_eq!(i.letter(999, 10, soon()).unwrap(), None);
    assert_eq!(i.heads(0, 5, soon()).unwrap(), []);
    // 从头到尾只有这几种命令，没有会改东西的
    for line in m.heard() {
        let ok = ["LOGIN ", "ID (", "EXAMINE ", "FETCH ", "UID FETCH "];
        assert!(ok.iter().any(|w| line.starts_with(w)), "{line}");
        assert!(!line.contains("BODY[") && !line.contains(CODE), "{line}");
    }
}

#[test]
fn finds_a_place_by_number_in_few_steps() {
    let m = FakeMail::start();
    m.change(|s| {
        let f = s.folders.get_mut("INBOX").unwrap();
        for n in 0..5000 {
            f.add(b"Subject: x\r\n\r\n".to_vec(), n);
        }
    });
    let mut i = log_in(&m).unwrap();
    let o = i.open("INBOX", soon()).unwrap();
    m.heard();
    // 编号是 3、5、7……
    for (uid, at) in [
        (0, 1),
        (2, 1),
        (3, 2),
        (4, 2),
        (5, 3),
        (4999, 2500),
        (10_000, 5000),
        (10_001, 5001),
        (u32::MAX, 5001),
    ] {
        assert_eq!(i.after(uid, o.count, soon()).unwrap(), at, "{uid}");
        assert!(m.heard().len() <= 5);
    }
    assert_eq!(i.after(5, 0, soon()).unwrap(), 1);
}

#[test]
fn folders_with_chinese_names() {
    let m = FakeMail::start();
    m.change(|s| {
        for n in [
            "&g0l6P3ux-",
            "&XfJT0ZAB-",
            "R&-D",
            "a\u{202e}",
            "&bad",
            "Sent Messages",
        ] {
            s.folders.insert(n.into(), Folder::new(1));
        }
    });
    let mut i = log_in(&m).unwrap();
    let all = i.folders(soon()).unwrap();
    assert_eq!(all, ["INBOX", "R&D", "Sent Messages", "已发送", "草稿箱"]);
    i.open("草稿箱", soon()).unwrap();
    let e = i.open("没有的", soon()).unwrap_err();
    assert!(
        matches!(&e, MailError::Gone(w) if w.contains("没有的")),
        "{e:?}"
    );
    assert_eq!(m.heard().last().unwrap(), "EXAMINE \"&bKFnCXaE-\"");
    for s in ["", "a b", "&", "已发送", "a已b&发", "👩\u{200d}💻x", "éa"] {
        let e = names::encode(s);
        assert!(e.is_ascii());
        assert_eq!(names::decode(&e).as_deref(), Some(s), "{e}");
    }
    for bad in ["&", "&a", "&*-", "&2D0-"] {
        assert_eq!(names::decode(bad), None, "{bad}");
    }
}

#[test]
fn says_why_it_cannot_log_in() {
    let m = FakeMail::start();
    for (answer, kind, part) in [
        (
            "NO [AUTHENTICATIONFAILED] Invalid credentials",
            "login",
            "多半是授权码不对",
        ),
        (
            "NO LOGIN Login error or password error",
            "login",
            "多半是授权码不对",
        ),
        // QQ 的一句话把几种原因都列了
        (
            "NO Login fail. Account is abnormal, service is not open, password is incorrect, login frequency limited, or system is busy.",
            "login",
            "多半是授权码不对",
        ),
        (
            "NO Your account is not enabled for IMAP use.",
            "login",
            "还没有打开 IMAP",
        ),
        (
            "NO [ALERT] Application-specific password required",
            "login",
            "要填授权码",
        ),
        ("NO [UNAVAILABLE] Temporary failure", "busy", "过一会儿再试"),
        (
            "BAD abcd-efgh-1234 is wrong",
            "login",
            "对方说：（密钥） is wrong",
        ),
    ] {
        let said: &'static str = Box::leak(format!("TAG {answer}\r\n").into_boxed_str());
        say(&m, "LOGIN", said);
        let e = log_in(&m).err().unwrap();
        let got = match &e {
            MailError::Login(_) => "login",
            MailError::Busy(_) => "busy",
            _ => "other",
        };
        assert_eq!(got, kind, "{answer}");
        let text = e.to_string();
        assert!(text.contains(part) && !text.contains(CODE), "{text}");
    }
    m.change(|s| s.tricks = None);
    let e = Imap::login(
        conn(&m),
        USER,
        &SecretValue("wrong-\"\\code".into()),
        soon(),
    );
    assert!(matches!(e, Err(MailError::Login(_))));
    assert_eq!(
        m.heard().last().unwrap(),
        r#"LOGIN "me@example.com" "wrong-\"\\code""#
    );
    // 要先说自己是谁的，没有说
    m.change(|s| s.wants_id = true);
    say(&m, "ID", "TAG BAD\r\n");
    let mut i = log_in(&m).unwrap();
    let e = i.open("INBOX", soon()).unwrap_err();
    assert!(
        matches!(&e, MailError::Login(w) if w.contains("不安全")),
        "{e:?}"
    );
}

#[test]
fn odd_but_correct_answers() {
    let m = FakeMail::start();
    let mut i = log_in(&m).unwrap();
    // 顺带说别的信改了已读、有新信；字段的先后、大小写不一样；日期前面有空格
    say(
        &m,
        "FETCH",
        "* 3 EXISTS\r\n* 9 FETCH (FLAGS (\\Seen))\r\n* 2 Fetch (body[header.fields (date from sender subject)] {4+}\r\nabcd \
         rfc822.size 12 Flags (\\sEEN $x) internaldate \" 7-Jan-2026 02:44:25 +0800\" uid 8)\r\n\
         * 1 FETCH (UID 5 FLAGS () INTERNALDATE NIL RFC822.SIZE 3 BODY[HEADER.FIELDS (\"DATE\" \"FROM\")] \"a\\\"b\")\r\nTAG OK\r\n",
    );
    let all = i.heads(1, 2, soon()).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        (all[0].uid, &all[0].raw[..], all[0].received_ms),
        (5, &b"a\"b"[..], 0)
    );
    assert!(all[0].unread && !all[1].unread);
    assert_eq!(
        (all[1].uid, &all[1].raw[..], all[1].received_ms),
        (8, &b"abcd"[..], 1_767_725_065_000)
    );
    // 一封的信头大得离谱：当没有，别的照常
    let big = format!(
        "* 1 FETCH (UID 5 BODY[HEADER.FIELDS (DATE)] {{100000}}\r\n{})\r\n* 2 FETCH (UID 6 BODY[HEADER.FIELDS (DATE)] {{1}}\r\nx)\r\nTAG OK\r\n",
        "y".repeat(100_000)
    );
    say(&m, "FETCH", Box::leak(big.into_boxed_str()));
    let all = i.heads(1, 2, soon()).unwrap();
    assert_eq!((all[0].raw.len(), all[1].raw.len()), (0, 1));
}

#[test]
fn what_parts_a_letter_has() {
    let m = FakeMail::start();
    let mut i = log_in(&m).unwrap();
    // 正文有两种写法的、带附件的、转发了一整封的
    say(
        &m,
        "UID FETCH",
        "* 1 FETCH (UID 5 BODYSTRUCTURE (((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"gbk\") NIL NIL \"BASE64\" 100 2 NIL NIL NIL)\
         (\"TEXT\" \"HTML\" NIL NIL NIL \"BASE64\" 300 4 NIL NIL NIL) \"ALTERNATIVE\" (\"BOUNDARY\" \"b\") NIL NIL)\
         (\"APPLICATION\" \"PDF\" (\"NAME\" {5}\r\na.pdf) NIL NIL \"BASE64\" 4000 NIL (\"ATTACHMENT\" (\"FILENAME\" \"b.pdf\")) NIL)\
         (\"MESSAGE\" \"RFC822\" NIL NIL NIL \"7BIT\" 900 (NIL \"x\" NIL NIL NIL NIL NIL NIL NIL NIL) (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 10 1) 20 NIL (\"inline\" NIL) NIL) \"MIXED\"))\r\nTAG OK\r\n",
    );
    let all = i.parts(5, soon()).unwrap().unwrap();
    let brief: Vec<_> = (all.iter())
        .map(|p| {
            (
                p.path.as_str(),
                p.kind.as_str(),
                p.encoding.as_str(),
                p.size,
            )
        })
        .collect();
    assert_eq!(
        brief,
        [
            ("1.1", "text/plain", "BASE64", 100),
            ("1.2", "text/html", "BASE64", 300),
            ("2", "application/pdf", "BASE64", 4000),
            ("3", "message/rfc822", "7BIT", 900),
        ]
    );
    assert_eq!(all[2].params, [("NAME".to_string(), "a.pdf".to_string())]);
    let file = ("FILENAME".to_string(), "b.pdf".to_string());
    assert_eq!(all[2].disposition, Some(("ATTACHMENT".into(), vec![file])));
    assert_eq!(all[3].disposition, Some(("inline".into(), vec![])));
    say(
        &m,
        "UID FETCH",
        "* 1 FETCH (UID 5 BODYSTRUCTURE (\"text\" \"plain\" NIL NIL NIL \"7bit\" 9 1))\r\nTAG OK\r\n",
    );
    assert_eq!(i.parts(5, soon()).unwrap().unwrap()[0].path, "1");
}

#[test]
fn nonsense_ends_with_an_error() {
    let m = FakeMail::start();
    let deep: &'static str =
        Box::leak(format!("* 1 FETCH {}\r\nTAG OK\r\n", "(".repeat(5000)).into_boxed_str());
    let wide: &'static str =
        Box::leak(format!("* 1 FETCH ({})\r\nTAG OK\r\n", "a ".repeat(100_000)).into_boxed_str());
    let long: &'static str = Box::leak("x".repeat(3 << 20).into_boxed_str());
    for bad in [
        "HTTP/1.1 400 Bad Request\r\n",
        "* 1 FETCH (UID 5\r\nTAG OK\r\n",
        "* 1 FETCH UID 5)\r\nTAG OK\r\n",
        "* 1 FETCH (\"abc\r\nTAG OK\r\n",
        "* 1 FETCH (BODY[\r\nTAG OK\r\n",
        "* 1 FETCH (UID 5 BODY[] {99999999999999999999}\r\n",
        "* 1 FETCH (UID 5 BODY[] {20000000}\r\n",
        "* BYE too many connections\r\n",
        "\0\0\0\r\n",
        "TAG NO [LIMIT] slow down\r\n",
        deep,
        wide,
        long,
    ] {
        m.change(|s| s.tricks = None);
        let mut i = log_in(&m).unwrap();
        i.open("INBOX", soon()).unwrap();
        say(&m, "FETCH", bad);
        // 说一半不说了的，等到时间为止
        let short = Wait::new(Duration::from_millis(1500), FREE);
        let e = i.heads(1, 5, short).err();
        let shown = &bad[..bad.len().min(40)];
        assert!(e.is_some(), "{shown}");
    }
    for hello in [
        "HTTP/1.1 200 OK",
        "* BYE full",
        "",
        "220 smtp.example.com ESMTP",
    ] {
        m.change(|s| (s.hello, s.tricks) = (hello.into(), None));
        assert!(matches!(log_in(&m), Err(MailError::Offline(_))), "{hello}");
    }
}

#[test]
fn slow_and_broken_connections() {
    let m = FakeMail::start();
    let trick = |f: fn() -> Trick| {
        m.change(|s| {
            s.tricks = Some(Arc::new(move |l| l.starts_with("EXAMINE").then(f)));
        })
    };
    trick(|| Trick::SayAndCut(b"* 5 EXI".to_vec()));
    let mut i = log_in(&m).unwrap();
    assert!(matches!(
        i.open("INBOX", soon()),
        Err(MailError::Offline(_))
    ));
    trick(|| Trick::Wait(Duration::from_millis(500)));
    let mut i = log_in(&m).unwrap();
    i.open("INBOX", soon()).unwrap();
    // 到时间、用户点了停止，都不等它说完
    trick(|| Trick::Wait(Duration::from_secs(30)));
    let from = std::time::Instant::now();
    let mut i = log_in(&m).unwrap();
    let short = Wait::new(Duration::from_millis(300), FREE);
    assert!(matches!(i.open("INBOX", short), Err(MailError::Offline(_))));
    let mut i = log_in(&m).unwrap();
    let stop = || (from.elapsed() > Duration::from_millis(900)).then(|| "停用了".to_string());
    let e = i.open("INBOX", Wait::new(Duration::from_secs(20), &stop));
    assert_eq!(e, Err(MailError::Stopped("停用了".into())));
    assert!(from.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_folder_can_not_have_absurdly_many_letters() {
    let m = FakeMail::start();
    for (count, ok) in [
        ("100000000", true),
        ("100000001", false),
        ("4294967295", false),
        ("99999999999", false),
    ] {
        let text = format!("* {count} EXISTS\r\n* OK [UIDVALIDITY 7] x\r\nTAG OK\r\n");
        m.change(|s| s.tricks = None);
        let mut i = log_in(&m).unwrap();
        say(&m, "EXAMINE", Box::leak(text.into_boxed_str()));
        assert_eq!(i.open("INBOX", soon()).is_ok(), ok, "{count}");
    }
}
