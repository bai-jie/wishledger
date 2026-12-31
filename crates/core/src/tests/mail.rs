//! 收邮件。全部连到测试里的假邮箱（`mail/fake.rs`），不碰真的。

use super::*;
use crate::{
    approver::{ASK_USER, Choice},
    mail::{
        accounts::{MailAccounts, MailInfo, MailSettings},
        fake::{CODE, FakeMail, Folder, Trick, USER, letter},
    },
    secrets::{SecretInfo, SecretValue},
};

const MIN: i64 = 60_000;
const INBOX: &str = "me@example.com/INBOX";
/// 每一封都读一遍，说出主题。
const SUBJECTS: &str = "const p = (message as any).payload; return p.mails.map((m: any) => m.subject).join('|') + '+' + p.remaining + '-' + p.hidden;";

pub(super) fn mail_env() -> (Env, FakeMail) {
    with_mail(|_| {})
}

fn with_mail(f: impl FnOnce(&mut SystemOptions)) -> (Env, FakeMail) {
    let mail = FakeMail::start();
    let e = Env::with(|o| {
        o.mail.test_server = Some(mail.addr);
        f(o);
    });
    (e, mail)
}

fn account(host: Option<&str>, code: Option<&str>) -> Command {
    Command::SetMailAccount {
        account: MailSettings {
            address: "Me@Example.com ".into(),
            host: host.map(Into::into),
            port: None,
            user: None,
        },
        code: code.map(|c| SecretValue(c.into())),
    }
}

/// 加上假邮箱。
pub(super) fn add(e: &Env) -> MailInfo {
    match e.run(account(Some("imap.example.com"), Some(CODE))) {
        Response::MailAccount(a) => a,
        r => panic!("{r:?}"),
    }
}

fn accounts(e: &Env) -> MailAccounts {
    match e.run(Command::MailAccounts {}) {
        Response::MailAccounts(a) => a,
        r => panic!("{r:?}"),
    }
}

fn secrets(e: &Env) -> Vec<SecretInfo> {
    match e.run(Command::Secrets {}) {
        Response::Secrets(s) => s,
        r => panic!("{r:?}"),
    }
}

/// 读一个邮箱的应用；`more` 加到清单里。
fn reader(id: &str, version: u32, more: Value, body: &str) -> Package {
    let inbox = json!([{"setting": "inbox"}]);
    let mut m = json!({
        "settings": {"inbox": {"title": "看哪个邮箱", "type": "mailbox", "required": true}},
        "permissions": {"mail.list": inbox, "mail.read": inbox},
    });
    let m_all = m.as_object_mut().unwrap();
    for (k, v) in more.as_object().unwrap() {
        match m_all.get_mut(k).and_then(Value::as_object_mut) {
            Some(old) => old.extend(v.as_object().unwrap().clone()),
            None => _ = m_all.insert(k.clone(), v.clone()),
        }
    }
    package(id, version, m, &actor(body))
}

/// 有新邮件时运行的。
fn watcher(id: &str, body: &str) -> Package {
    let on = json!({"triggers": [
        {"event": "mail.received", "mailbox": {"setting": "inbox"}, "actor": "main"}]});
    reader(id, 1, on, body)
}

pub(super) fn choose(e: &Env, app: &str, mailbox: &str) {
    e.run(Command::SetSettings {
        app: app.into(),
        values: [("inbox".to_string(), mailbox.to_string())].into(),
    });
}

fn enable(e: &Env, p: Package) {
    let id = p.manifest.id.clone();
    e.install(p);
    choose(e, &id, INBOX);
    e.finish_pending(&id);
}

/// 装上一个读邮箱的应用，手动运行一次，返回它说的话。它说的话会进账本，要核对正文时用 `back` 倒过来写。
fn ask(e: &Env, id: &str, body: &str) -> String {
    let start = "const mailbox = context.settings.inbox; const back = (s: string) => [...s.trim()].reverse().join('');";
    let body = format!("{start} {body}");
    let timer = json!({"triggers": [{"event": "timer", "every": "30d", "actor": "main"}]});
    enable(e, reader(id, 1, timer, &body));
    says(&e.trigger(id)).to_string()
}

pub(super) fn pass(e: &Env, ms: i64) {
    e.clock.fetch_add(ms, Ordering::SeqCst);
    e.sys().watch_mails().unwrap();
    e.sys().wait_idle();
}

fn now(e: &Env) -> i64 {
    e.clock.load(Ordering::SeqCst)
}

fn note(m: &FakeMail, e: &Env, subject: &str) -> u32 {
    m.deliver(letter("a@example.org", subject, "正文"), now(e))
}

/// 交给应用的每一批：主题，和 `+` 还剩几封、`-` 没给的几封。
fn told(e: &Env, app: &str) -> Vec<String> {
    let c = Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    };
    let Response::Records(r) = e.run(c) else {
        panic!()
    };
    let ours = |r: &&Record| {
        r.kind == RecordType::Event && r.body["source"] == "mail/main" && r.body["target"] == app
    };
    (r.iter().filter(ours).map(|r| &r.body["payload"]))
        .filter(|p| p["mailbox"] != "")
        .map(|p| {
            let mails = p["mails"].as_array().unwrap();
            let names: Vec<_> = mails
                .iter()
                .map(|m| m["subject"].as_str().unwrap())
                .collect();
            format!("{}+{}-{}", names.join("|"), p["remaining"], p["hidden"])
        })
        .collect()
}

fn problem(e: &Env, app: &str) -> Option<String> {
    e.app(app).watch_problem
}

/// 导出的账本，内容都放回去。
fn whole_ledger(e: &Env) -> String {
    let c = Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    };
    let Response::Records(r) = e.run(c) else {
        panic!()
    };
    serde_json::to_string(&r).unwrap()
}

#[test]
fn an_account_is_kept_only_after_logging_in() {
    let (e, mail) = mail_env();
    // 不认得的域名要写服务器；写错的、加不了的都说清楚
    let x = e.fail(account(None, Some(CODE)));
    assert!(x.message.contains("服务器"), "{x}");
    let x = e.fail(Command::SetMailAccount {
        account: MailSettings {
            address: "me@outlook.com".into(),
            host: None,
            port: None,
            user: None,
        },
        code: Some(SecretValue(CODE.into())),
    });
    assert!(x.message.contains("Outlook"), "{x}");
    assert_eq!(mail.heard(), [""; 0]);

    let x = e.fail(account(Some("imap.example.com"), Some("wrong-code")));
    assert!(x.message.contains("授权码"), "{x}");
    assert!(accounts(&e).accounts.is_empty() && secrets(&e).is_empty());

    // 复制来的授权码里有空格也行
    let spaced = format!(" {} ", CODE.replace('-', "- "));
    let Response::MailAccount(a) = e.run(account(Some("imap.example.com"), Some(&spaced))) else {
        panic!()
    };
    assert_eq!(
        (&*a.address, &*a.host, a.port, &*a.user, a.problem),
        (USER, "imap.example.com", 993, USER, None)
    );
    // 哪里都没有授权码
    let ledger = whole_ledger(&e);
    assert!(!ledger.contains(CODE) && !ledger.contains("wrong-code"));
    for f in fs::read_dir(&e.options.data_dir).unwrap() {
        let f = f.unwrap().path();
        if f.is_file() && f.file_name().unwrap() != "secrets.json" {
            let b = fs::read(&f).unwrap();
            assert!(
                !b.windows(CODE.len()).any(|w| w == CODE.as_bytes()),
                "{f:?}"
            );
        }
    }

    // 密钥页看得到是谁的，但不能从那里改、删
    let s = secrets(&e).remove(0);
    assert_eq!(s.mail.as_deref(), Some(USER));
    assert_eq!(s.spec.send_to, "imap.example.com:993");
    let x = e.fail(Command::RemoveSecret { id: s.id.clone() });
    assert!(x.message.contains("邮箱"), "{x}");
    let x = e.fail(Command::SetSecret {
        id: Some(s.id.clone()),
        title: "x".into(),
        send_to: s.spec.send_to.clone(),
        value: Some(SecretValue("x".into())),
        address: false,
    });
    assert!(x.message.contains("邮箱"), "{x}");

    // 换授权码：新的登录不了就还用原来的；换服务器一定要重新填
    e.fail(account(Some("imap.example.com"), Some("wrong-code")));
    let x = e.fail(account(Some("imap2.example.com"), None));
    assert!(x.message.contains("没有填授权码"), "{x}");
    e.run(Command::TryMailAccount {
        address: USER.into(),
    });
    mail.change(|s| s.code = "new-code".into());
    e.run(account(Some("imap.example.com"), Some("new-code")));
    assert_eq!(secrets(&e).len(), 1);
    e.run(account(Some("imap2.example.com"), Some("new-code")));
    let left = secrets(&e);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].spec.send_to, "imap2.example.com:993");

    e.run(Command::RemoveMailAccount {
        address: USER.into(),
    });
    assert!(accounts(&e).accounts.is_empty() && secrets(&e).is_empty());
}

/// 授权码只在登录邮箱时用：应用的“密钥”设置选不到它，写不出那样的网站。
#[test]
fn a_mail_code_can_not_be_used_as_a_secret() {
    let (e, _) = mail_env();
    add(&e);
    let id = secrets(&e).remove(0).id;
    let app = |site: &str| {
        let key = json!({"title": "密钥", "type": "secret", "required": true, "send_to": site, "send_as": {"header": "Authorization"}});
        let m = json!({"settings": {"key": key}, "permissions": {"net.get": ["*.example.com"]}});
        package("k", 1, m, &actor(""))
    };
    e.fail(Command::Install {
        package: app("imap.example.com:993").into(),
    });
    e.install(app("imap.example.com"));
    let x = e.fail(Command::SetSettings {
        app: "k".into(),
        values: [("key".to_string(), id)].into(),
    });
    assert!(x.message.contains("只能发给"), "{x}");
}

#[test]
fn choosing_a_mailbox() {
    let (e, mail) = mail_env();
    e.install(watcher("w", SUBJECTS));
    let x = e.fail(Command::SetSettings {
        app: "w".into(),
        values: [("inbox".to_string(), INBOX.to_string())].into(),
    });
    assert!(x.message.contains("没有加过"), "{x}");
    add(&e);
    mail.change(|s| {
        s.folders.insert("&XfJSIJZk-".into(), Folder::new(1));
    });
    let Response::MailFolders(all) = e.run(Command::MailFolders {
        address: USER.into(),
    }) else {
        panic!()
    };
    assert_eq!(all, ["INBOX", "已删除"]);
    for bad in ["me@example.com", "me@example.com/", "x/INBOX"] {
        e.fail(Command::SetSettings {
            app: "w".into(),
            values: [("inbox".to_string(), bad.to_string())].into(),
        });
    }
    choose(&e, "w", INBOX);
    assert_eq!(accounts(&e).accounts[0].used_by, ["w"]);
    let r = e.permissions("w");
    let text = format!("{:?}", r.triggers);
    assert!(
        text.contains("me@example.com 的收件箱里来了新邮件时"),
        "{text}"
    );
    assert_eq!(r.sensitive_mail, Some(false));
    // 删了邮箱：启用不了，说清楚是哪个
    e.run(Command::RemoveMailAccount {
        address: USER.into(),
    });
    let r = e.permissions("w");
    assert!(r.missing_settings[0].contains("没有加过"), "{r:?}");
}

#[test]
fn listing_and_reading() {
    let (e, mail) = mail_env();
    add(&e);
    let day = 24 * 60 * MIN;
    mail.deliver(
        letter("老师 <t@school.example>", "作业一", "第一课"),
        now(&e) - 3 * day,
    );
    mail.deliver(
        letter("t@school.example", "作业二", "第二课"),
        now(&e) - day,
    );
    mail.deliver(
        letter("Shop <no-reply@shop.example>", "发货了", "在路上"),
        now(&e) - MIN,
    );
    mail.change(|s| s.folders.get_mut("INBOX").unwrap().letters[1].seen = true);
    let got = ask(
        &e,
        "a",
        "const names = (l: any) => l.mails.map((m: any) => m.subject).join('|');
         const all = await mail.list({ mailbox });
         const unread = await mail.list({ mailbox, unread: true });
         const from = await mail.list({ mailbox, from: 'SCHOOL' });
         const last = await mail.list({ mailbox, limit: 1 });
         const older = await mail.list({ mailbox, before: last.next, limit: 5 });
         const newer = await mail.list({ mailbox, after: all.mails[2].id });
         const late = await mail.list({ mailbox, since_ms: (await time.now()).unix_ms - 2 * 86400000 });
         const one = await mail.read({ mailbox, id: all.mails[2].id });
         return [names(all), names(unread), names(from), names(last), names(older), names(newer), names(late),
           one.from.name, one.from.address, back(one.text), one.unread, one.attachments.length].join('\\n');",
    );
    let want = "发货了|作业二|作业一\n发货了|作业一\n作业二|作业一\n发货了\n作业二|作业一\n发货了|作业二\n发货了|作业二\n老师\nt@school.example\n课一第\ntrue\n0";
    assert_eq!(got, want);

    // 账本里没有正文，只有校验和
    let ledger = whole_ledger(&e);
    assert!(
        ledger.contains("作业一") && !ledger.contains("第一课"),
        "{ledger}"
    );
    // 只读：没有一条会改邮箱的命令
    let heard = mail.heard();
    assert!(heard.iter().any(|c| c.contains("BODY.PEEK[]")), "{heard:?}");
    for c in heard {
        let word = c.split(' ').take(2).collect::<Vec<_>>().join(" ");
        let reads = ["ID", "LIST", "NOOP", "LOGOUT", "CAPABILITY"];
        let ok = word.starts_with("LOGIN")
            || word.starts_with("EXAMINE")
            || reads.iter().any(|r| word.starts_with(r))
            || word.starts_with("FETCH")
            || word == "UID FETCH";
        assert!(
            ok && !(c.contains("BODY[") && !c.contains("BODY.PEEK[")),
            "{c}"
        );
    }
}

#[test]
fn mails_that_look_like_codes_are_held_back() {
    let (e, mail) = mail_env();
    add(&e);
    mail.deliver(
        letter("a@example.org", "晚上吃什么", "随便"),
        now(&e) - 3 * MIN,
    );
    mail.deliver(
        letter("no-reply@bank.example", "登录验证码", "验证码是 839201"),
        now(&e) - 2 * MIN,
    );
    // 主题看不出来，读了正文才知道
    mail.deliver(
        letter(
            "no-reply@site.example",
            "你好",
            "你的验证码是 839201，5 分钟内有效",
        ),
        now(&e) - MIN,
    );
    let body = "const l = await mail.list({ mailbox }); const out = [l.mails.length, l.hidden];
         for (const m of l.mails) try { const r = await mail.read({ mailbox, id: m.id }); out.push(r.subject); }
           catch (e) { out.push(e.code); }
         return out.join('|');";
    assert_eq!(ask(&e, "a", body), "2|1|denied|晚上吃什么");
    // 打开以后都给，写进风险，不用重新确认；别的应用不受影响
    let r = e.permissions("a");
    assert_eq!(r.sensitive_mail, Some(false));
    assert!(!r.risks.iter().any(|x| x.contains("验证码")), "{r:?}");
    let on = |app: &str, on| Command::SetMailSensitive {
        app: app.into(),
        on,
    };
    let Response::Permissions(r) = e.run(on("a", true)) else {
        panic!()
    };
    assert_eq!(
        (r.sensitive_mail, r.needs_confirmation),
        (Some(true), false)
    );
    assert!(r.risks.iter().any(|x| x.contains("验证码")), "{r:?}");
    assert_eq!(says(&e.trigger("a")), "3|0|你好|登录验证码|晚上吃什么");
    assert_eq!(ask(&e, "b", body), "2|1|denied|晚上吃什么");
    e.run(on("a", false));
    assert_eq!(says(&e.trigger("a")), "2|1|denied|晚上吃什么");

    // 新版本要重新确认时，看得到它开着；不读邮件的打不开
    e.run(on("a", true));
    let timer = json!({"triggers": [{"event": "timer", "every": "30d", "actor": "main"}]});
    e.install(reader("a", 2, timer.clone(), "return 'x';"));
    assert!(
        e.permissions("a")
            .risks
            .iter()
            .any(|x| x.contains("验证码"))
    );
    let no_mail = package("a", 3, timer.clone(), &actor("return 'x';"));
    e.enable(no_mail.clone());
    let x = e.fail(on("a", true));
    assert!(x.message.contains("不读邮件"), "{x}");
    // 不再读邮件时忘掉了：以后又要读，从头来
    e.install(reader("a", 4, timer, "return 'x';"));
    choose(&e, "a", INBOX);
    assert_eq!(e.permissions("a").sensitive_mail, Some(false));
}

/// 没给的有几封，和应用写的主题、发件人无关：不然换着字反复问，能把验证码一位位猜出来。
#[test]
fn withheld_mails_can_not_be_guessed() {
    let (e, mail) = mail_env();
    add(&e);
    note(&mail, &e, "你的验证码是 482913");
    note(&mail, &e, "晚上吃什么");
    let got = ask(
        &e,
        "a",
        "const out = [];
         for (const f of [{}, { subject: '4829' }, { subject: '1111' }, { from: 'example.org' }, { from: 'nobody' }]) {
           const l = await mail.list({ mailbox, ...f });
           out.push(`${l.mails.length}-${l.hidden}`);
         }
         return out.join();",
    );
    assert_eq!(got, "1-1,0-1,0-1,1-1,0-1");
}

#[test]
fn attachments_go_to_the_app_but_not_to_the_ledger() {
    let (e, mail) = mail_env();
    add(&e);
    let content = "电子发票里的内容，不进账本";
    let b64 = crate::builtin::edit::base64(content.as_bytes());
    let raw = format!(
        "From: a@example.org\r\nSubject: fapiao\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=xx\r\n\r\n\
         --xx\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n请查收\r\n\
         --xx\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\
         Content-Disposition: attachment; filename=\"a.pdf\"\r\n\r\n{b64}\r\n--xx--\r\n"
    );
    mail.deliver(raw, now(&e) - MIN);
    let got = ask(
        &e,
        "a",
        "const [m] = (await mail.list({ mailbox })).mails;
         const { attachments: [a], text } = await mail.read({ mailbox, id: m.id });
         const f = await mail.attachment({ mailbox, id: m.id, number: a.number });
         let gone = ''; try { await mail.attachment({ mailbox, id: m.id, number: 9 }); } catch (e) { gone = e.code; }
         return [back(text), a.name, a.type, a.size, f.name, f.size, f.data.length, gone].join('|');",
    );
    let size = content.len();
    let want = format!(
        "收查请|a.pdf|application/pdf|{size}|a.pdf|{size}|{}|not_found",
        b64.len()
    );
    assert_eq!(got, want);
    let ledger = whole_ledger(&e);
    assert!(!ledger.contains(&b64) && !ledger.contains("请查收"));
}

#[test]
fn new_mails_come_once() {
    let (e, mail) = mail_env();
    add(&e);
    note(&mail, &e, "启用以前的");
    e.clock.fetch_add(MIN, Ordering::SeqCst);
    enable(&e, watcher("w", SUBJECTS));
    pass(&e, MIN);
    assert_eq!(told(&e, "w"), [""; 0]);

    note(&mail, &e, "一");
    note(&mail, &e, "二");
    // 五分钟才看一次
    pass(&e, MIN);
    assert_eq!(told(&e, "w"), [""; 0]);
    pass(&e, 5 * MIN);
    assert_eq!(told(&e, "w"), ["一|二+0-0"]);
    let run = e.timeline().remove(0).run_id.unwrap();
    let Response::Run(d) = e.run(Command::Run { run }) else {
        panic!()
    };
    assert_eq!(d.cause, "来了 2 封新邮件");
    assert_eq!(says(&d), "一|二+0-0");
    pass(&e, 5 * MIN);
    assert_eq!(told(&e, "w").len(), 1);

    // 像验证码的只给个数；全是的话不运行，也不留记录
    mail.deliver(
        letter("no-reply@bank.example", "登录验证码", "839201"),
        now(&e),
    );
    note(&mail, &e, "三");
    pass(&e, 5 * MIN);
    mail.deliver(
        letter("no-reply@bank.example", "登录验证码", "839202"),
        now(&e),
    );
    pass(&e, 5 * MIN);
    note(&mail, &e, "四");
    pass(&e, 5 * MIN);
    assert_eq!(told(&e, "w")[1..], ["三+0-1", "四+0-0"]);
    assert!(!whole_ledger(&e).contains("登录验证码"));
}

/// 邮箱记的时间只到秒：刚启用的那一秒里来的也算新的。
#[test]
fn mails_right_after_enabling_are_new() {
    let (e, mail) = mail_env();
    add(&e);
    e.clock.fetch_add(700, Ordering::SeqCst);
    enable(&e, watcher("w", SUBJECTS));
    e.clock.fetch_add(100, Ordering::SeqCst);
    note(&mail, &e, "马上来的");
    pass(&e, 0);
    assert_eq!(told(&e, "w"), ["马上来的+0-0"]);
}

/// 关机、停用、换了编号、删了又加回来：不漏不重，停用期间的不算。
#[test]
fn new_mails_after_breaks() {
    let (mut e, mail) = mail_env();
    add(&e);
    enable(&e, watcher("w", SUBJECTS));
    pass(&e, MIN);
    // 没开着时来的，开了以后补上
    e.system = None;
    note(&mail, &e, "关着时");
    e.clock.fetch_add(100 * MIN, Ordering::SeqCst);
    e.system = Some(Arc::new(System::open(e.options.clone()).unwrap()));
    pass(&e, 0);
    assert_eq!(told(&e, "w"), ["关着时+0-0"]);
    e.restart();
    pass(&e, 0);
    assert_eq!(told(&e, "w").len(), 1);

    // 停用期间的不算
    e.run(Command::Disable { app: "w".into() });
    note(&mail, &e, "停用时");
    pass(&e, 10 * MIN);
    e.run(Command::Enable { app: "w".into() });
    pass(&e, MIN);
    note(&mail, &e, "又开了");
    pass(&e, 5 * MIN);
    assert_eq!(told(&e, "w")[1..], ["又开了+0-0"]);

    // 邮箱重新编了号：交过的不再交，新的照样交
    let at = now(&e) + MIN;
    mail.change(|s| {
        let f = s.folders.get_mut("INBOX").unwrap();
        f.validity += 1;
        for l in &mut f.letters {
            l.uid += 1000;
        }
        f.add(letter("a@example.org", "编号换了", "x").into(), at);
    });
    pass(&e, 5 * MIN);
    pass(&e, 5 * MIN);
    assert_eq!(told(&e, "w")[2..], ["编号换了+0-0"]);

    // 换了授权码：接着看，不从头来
    note(&mail, &e, "换过以后");
    add(&e);
    pass(&e, 0);
    assert_eq!(told(&e, "w")[3..], ["换过以后+0-0"]);
}

#[test]
fn many_new_mails_are_split() {
    let (e, mail) = mail_env();
    add(&e);
    enable(&e, watcher("w", SUBJECTS));
    pass(&e, 0);
    for n in 0..120 {
        note(&mail, &e, &format!("第 {n} 封"));
    }
    let batches = || -> Vec<(usize, String)> {
        let all = told(&e, "w").into_iter();
        all.map(|t| {
            let (names, rest) = t.rsplit_once('+').unwrap();
            (names.split('|').count(), rest.to_string())
        })
        .collect()
    };
    pass(&e, 5 * MIN);
    pass(&e, 30_000);
    assert_eq!(batches(), [(50, "70-0".into())], "两批至少隔一分钟");
    pass(&e, 30_000);
    pass(&e, MIN);
    pass(&e, MIN);
    assert_eq!(batches()[1..], [(50, "20-0".into()), (20, "0-0".into())]);
}

/// 断开、胡说：这一次作废，下次从同一处接着来；第二次还不行才说，好了就不说了。
#[test]
fn a_broken_connection_loses_nothing() {
    let (e, mail) = mail_env();
    add(&e);
    enable(&e, watcher("w", SUBJECTS));
    pass(&e, 0);
    note(&mail, &e, "一");
    let cut = |s: &'static [u8]| {
        mail.change(|st| {
            st.tricks = Some(Arc::new(move |c| {
                c.starts_with("FETCH").then(|| Trick::SayAndCut(s.into()))
            }));
        })
    };
    cut(b"* 1 FETCH (UID 3 BODY[HEADER.FIELDS (DATE FROM SENDER SUBJECT)] {50}\r\nFrom: a");
    pass(&e, 5 * MIN);
    assert_eq!(problem(&e, "w"), None, "断一下不说");
    pass(&e, MIN);
    let p = problem(&e, "w").unwrap();
    assert!(p.starts_with("不会因新邮件运行："), "{p}");
    let Response::Problems(all) = e.run(Command::Problems {}) else {
        panic!()
    };
    assert_eq!(all.len(), 1, "{all:?}");
    cut(b"* 1 FETCH (((((((((((((((((((((((((\r\n");
    pass(&e, 5 * MIN);
    assert!(problem(&e, "w").is_some());
    mail.change(|s| s.tricks = None);
    for _ in 0..4 {
        pass(&e, 5 * MIN);
    }
    assert_eq!(told(&e, "w"), ["一+0-0"]);
    assert_eq!(problem(&e, "w"), None);
}

/// 授权码失效：马上写明，不一直试；用户重新填了就接着来。
#[test]
fn a_refused_login_is_not_tried_over_and_over() {
    let (e, mail) = mail_env();
    add(&e);
    enable(&e, watcher("w", SUBJECTS));
    pass(&e, 0);
    let fine = e.sys().watch_state();
    // 用完的连接留一分钟，等它断开
    mail.change(|s| {
        s.code = "changed-code".into();
        s.tricks = Some(Arc::new(|c| {
            c.starts_with("EXAMINE").then(|| Trick::SayAndCut(vec![]))
        }));
    });
    pass(&e, 5 * MIN);
    mail.change(|s| s.tricks = None);
    note(&mail, &e, "一");
    mail.heard();
    let logins = |m: &FakeMail| m.heard().iter().filter(|c| c.starts_with("LOGIN")).count();
    let mut tried = 0;
    for _ in 0..24 * 12 {
        pass(&e, 5 * MIN);
        tried += logins(&mail);
    }
    assert!((1..=3).contains(&tried), "一天里试了 {tried} 次");
    assert_eq!(
        e.note_titles(),
        [format!("收不了 {USER} 的邮件")],
        "只通知一次"
    );
    // 开着的页面靠它知道要重画
    assert_ne!(e.sys().watch_state(), fine);
    let p = problem(&e, "w").unwrap();
    assert!(p.contains("授权码"), "{p}");
    assert!(accounts(&e).accounts[0].problem.is_some());
    let x = e.fail(Command::TryMailAccount {
        address: USER.into(),
    });
    assert!(x.message.contains("授权码"), "{x}");
    let Response::MailAccount(a) = e.run(account(Some("imap.example.com"), Some("changed-code")))
    else {
        panic!()
    };
    assert_eq!(a.problem, None);
    pass(&e, 0);
    assert_eq!(told(&e, "w"), ["一+0-0"]);
    assert_eq!(problem(&e, "w"), None);
    assert_eq!(e.sys().watch_state(), fine);
}

#[test]
fn rules_and_tightening_stop_the_event_too() {
    let (e, mail) = mail_env();
    add(&e);
    enable(&e, watcher("w", SUBJECTS));
    pass(&e, 0);
    let rule = |outcome| {
        let rule = RuleSpec {
            outcome,
            app: Some("w".into()),
            capability: Some("mail.list".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        };
        match e.run(Command::AddRule { rule }) {
            Response::RuleAdded { rule, .. } => rule.id,
            r => panic!("{r:?}"),
        }
    };
    let ask = Outcome::Ask {
        capability: ASK_USER.into(),
    };
    for (outcome, what) in [(Outcome::Deny, "不许它看"), (ask, "要先问你")] {
        let id = rule(outcome);
        note(&mail, &e, "不给看");
        pass(&e, 5 * MIN);
        let p = problem(&e, "w").unwrap();
        assert!(p.contains(what), "{p}");
        e.run(Command::RemoveRule { id });
        pass(&e, 5 * MIN);
        assert_eq!(problem(&e, "w"), None);
    }
    assert_eq!(told(&e, "w"), [""; 0]);
    let skips = e.records(RecordType::Skip);
    assert_eq!(skips.len(), 2);
    assert!(!whole_ledger(&e).contains("不给看"));
    // 收紧了 mail.list 也一样；收紧 mail.read 的，附件也不给
    super::switches::choose(&e, "w", "mail.list:@inbox", Choice::Deny);
    note(&mail, &e, "也不给看");
    pass(&e, 5 * MIN);
    assert!(problem(&e, "w").is_some());
    super::switches::choose(&e, "w", "mail.list:@inbox", Choice::Allow);
    pass(&e, 5 * MIN);
    note(&mail, &e, "给看");
    pass(&e, 5 * MIN);
    assert_eq!(told(&e, "w"), ["给看+0-0"]);

    super::switches::choose(&e, "w", "mail.read:@inbox", Choice::Deny);
    let body = "const mailbox = context.settings.inbox; const out = [];
        for (const f of [() => mail.read({ mailbox, id: '7-3' }), () => mail.attachment({ mailbox, id: '7-3', number: 1 })])
          try { await f(); } catch (e) { out.push(e.code); } return out.join('|');";
    enable(
        &e,
        reader(
            "r",
            1,
            json!({"triggers": [{"event": "timer", "every": "30d", "actor": "main"}]}),
            body,
        ),
    );
    super::switches::choose(&e, "r", "mail.read:@inbox", Choice::Deny);
    assert_eq!(says(&e.trigger("r")), "denied|denied");
}

/// 只靠新邮件运行的应用不一定自己列：清单里要写的 `mail.list` 不算没用到，别的照样算。
#[test]
fn watching_uses_the_list_permission() {
    let (e, _) = with_mail(|o| o.check_types = true);
    let unused = |p: Package| match e.run(Command::Check { package: p.into() }) {
        Response::Checked(c) => {
            assert!(c.problems.is_empty(), "{c:?}");
            c.unused_permissions
        }
        r => panic!("{r:?}"),
    };
    assert_eq!(unused(watcher("w", SUBJECTS)), ["mail.read"]);
    let timer = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    let idle = reader("r", 1, timer, "return '';");
    assert_eq!(unused(idle), ["mail.list", "mail.read"]);
}

/// 应用只能碰用户选的那个文件夹。
#[test]
fn only_the_chosen_folder() {
    let (e, mail) = mail_env();
    add(&e);
    mail.change(|s| {
        let mut f = Folder::new(1);
        f.add(letter("a@example.org", "别处的", "x").into(), T0);
        s.folders.insert("Work".into(), f);
    });
    let got = ask(
        &e,
        "a",
        "const out = []; for (const m of [mailbox.replace('INBOX', 'Work'), 'you@example.com/INBOX', 'INBOX', mailbox + '/x'])
           try { await mail.list({ mailbox: m }); out.push('ok'); } catch (e) { out.push(e.code); }
         return out.join('|');",
    );
    assert_eq!(got, "denied|denied|denied|denied");
}

/// 慢的邮箱：到时间就算了，不会一直等；停用以后马上停下。
#[test]
fn slow_servers_are_given_up() {
    let (e, mail) = with_mail(|o| o.mail.timeout = Duration::from_millis(600));
    add(&e);
    mail.change(|s| {
        s.tricks = Some(Arc::new(|c| {
            c.starts_with("FETCH")
                .then(|| Trick::Wait(Duration::from_secs(5)))
        }));
    });
    note(&mail, &e, "一");
    let t = std::time::Instant::now();
    let got = ask(
        &e,
        "a",
        "try { await mail.list({ mailbox }); } catch (e) { return e.code; }",
    );
    assert_eq!(got, "network");
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}

/// 卸载以后什么都不留，装回来要重新选、重新打开；邮箱是用户的，还在。
#[test]
fn uninstalling_forgets_what_it_watched() {
    let (e, _) = mail_env();
    add(&e);
    enable(&e, watcher("mailer", SUBJECTS));
    pass(&e, 0);
    e.run(Command::SetMailSensitive {
        app: "mailer".into(),
        on: true,
    });
    assert!(!super::uninstall::mentions(&e, "mailer").is_empty());
    super::uninstall::uninstall(&e, "mailer", false);
    assert_eq!(super::uninstall::mentions(&e, "mailer"), [""; 0]);
    assert_eq!(accounts(&e).accounts.len(), 1);
    assert_eq!(accounts(&e).accounts[0].used_by, [""; 0]);
    e.install(watcher("mailer", SUBJECTS));
    let r = e.permissions("mailer");
    assert_eq!(r.sensitive_mail, Some(false));
    assert_eq!(r.missing_settings.len(), 1);
}

/// 只有它一种触发的，预演和手动运行时用最近的几封。
#[test]
fn previews_use_the_latest_mails() {
    let (e, mail) = mail_env();
    add(&e);
    for n in 1..=7 {
        note(&mail, &e, &format!("第 {n} 封"));
    }
    mail.deliver(
        letter("no-reply@bank.example", "登录验证码", "839201"),
        now(&e),
    );
    enable(&e, watcher("w", SUBJECTS));
    let d = e.trigger("w");
    assert_eq!(says(&d), "第 3 封|第 4 封|第 5 封|第 6 封|第 7 封+0-1");
    assert_eq!(d.cause, "手动触发（邮箱里最近的几封）");
    mail.change(|s| s.folders.clear());
    let x = e.fail(Command::Trigger { app: "w".into() });
    assert!(x.message.contains("看不了它的邮箱"), "{x}");
}

#[test]
fn what_a_manifest_may_say_about_mail() {
    let inbox = json!({"title": "邮箱", "type": "mailbox", "required": true});
    let at = json!([{"setting": "inbox"}]);
    let on = json!([{"event": "mail.received", "mailbox": {"setting": "inbox"}, "actor": "main"}]);
    let check = |m: Value| {
        let p = package("x", 1, m, &actor(""));
        p.manifest.validate()
    };
    let good =
        json!({"settings": {"inbox": inbox}, "permissions": {"mail.list": at}, "triggers": on});
    check(good.clone()).unwrap();
    let change = |path: &str, v: Value| {
        let mut m = good.clone();
        *m.pointer_mut(path).unwrap() = v;
        m
    };
    for (path, v) in [
        ("/settings/inbox/required", json!(false)),
        ("/settings/inbox/type", json!("text")),
        ("/permissions/mail.list", json!(["me@example.com/INBOX"])),
        ("/permissions/mail.list", json!(true)),
        ("/triggers/0/mailbox", json!("me@example.com/INBOX")),
        ("/triggers/0/mailbox/setting", json!("other")),
        ("/permissions", json!({"mail.read": at})),
        ("/permissions", json!({"mail.attachment": at})),
        ("/permissions", json!({"mail.list": at, "fs.list": at})),
    ] {
        let r = check(change(path, v.clone()));
        assert!(r.is_err(), "{path} = {v}");
    }
}
