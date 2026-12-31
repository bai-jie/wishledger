//! 旧格式的数据升上来：什么都不丢，中途停下就和没有升过一样，权限不会变多。
//!
//! 旧数据是真的用那时的代码做出来的，在 `migrate/format-N/`。改格式之前，在还没有加
//! `FORMAT_VERSION` 的代码上做一份这一格式的：
//! `TMPDIR=/tmp WISHLEDGER_OLD_DATA=目录 cargo test -p wishledger-core make_old_data -- --ignored`

use super::{
    devices,
    models::Fake,
    optional::{self, Say},
    sends,
    switches::{change, choose},
    ui::{act, ui_package},
    *,
};
use crate::{
    approver::{ASK_USER, Choice},
    command::AppStatus::{Disabled, Enabled, NotEnabledYet},
    contents::ContentScope,
    devices::DeviceRights,
    ledger::{FORMAT_VERSION, Store},
    migrate::told::{
        Stage::{self, Backup, Check, Convert, Failed, Open},
        Upgrading,
    },
    secrets::SecretValue,
    sends::{Lasts, PerDay},
};

/// 每样来一点：应用（启用、停用、等着确认新版本、只有界面、别人来做的能力）、运行、撤销、没等到答复的、
/// 开关和规则、“以后都允许”、提交、提醒、保存的数据、外观、模型、密钥（假的）、许愿、解释。
#[test]
#[ignore = "做一份这一格式的旧数据，见文件开头"]
fn make_old_data() {
    let to = PathBuf::from(std::env::var("WISHLEDGER_OLD_DATA").expect("要写做到哪个目录"));
    let to = to.join(format!("format-{FORMAT_VERSION}"));
    fs::create_dir_all(&to).unwrap();
    let mut e = lived_in();
    e.sys().wait_idle();
    e.system = None;
    let data = e.options.data_dir.clone();
    rusqlite::Connection::open(data.join("ledger.db"))
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE; VACUUM;")
        .unwrap();
    let all = fs::read(data.join("ledger.db")).unwrap();
    fs::write(
        to.join("ledger.db.z"),
        miniz_oxide::deflate::compress_to_vec_zlib(&all, 10),
    )
    .unwrap();
    fs::copy(data.join("secrets.json"), to.join("secrets.json")).unwrap();
}

fn lived_in() -> Env {
    let (site, f) = (site(), Fake::new());
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let e = Env::with(|o| {
        o.net.test_server = Some(site.addr);
        o.can_answer = true;
        o.limits.run_time = Duration::from_secs(20);
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    let page = |path: &str, body: &str| {
        site.pages.lock().unwrap().insert(path.into(), html(body));
    };
    page("/hook", "收到了");
    page("/page", &"网页里的字。".repeat(600));

    // 模型、密钥、许愿、解释
    let config = f.add(&e);
    e.run(Command::SetSecret {
        id: None,
        title: "天气网站".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue("not-a-real-key-000000".into())),
        address: false,
    });
    e.run(Command::SetModelUse {
        what: "wish".into(),
        config: Some(config),
    });
    let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
        panic!()
    };
    e.run(Command::AcceptWishNotice { to: n.to });
    e.run(Command::SetRecordInput {
        app: None,
        on: true,
    });
    f.says(&json!({"outcome": "question", "message": "几点提醒？"}).to_string());
    e.run(Command::Wish {
        text: "提醒我喝水".into(),
        app: None,
    });
    e.sys().wait_idle();

    // 别的应用来做的能力
    let provides = json!({"echo.say": {"actor": "main", "description": "照样返回",
        "request": {"type": "object"}, "reply": {"type": "object"}}});
    e.enable(package(
        "echo",
        1,
        json!({"provides": provides}),
        &actor("if (message.kind === 'request') return message.args;"),
    ));

    // 移动文件、读网页、提交、存数据
    let by_hand = |body: &str| {
        actor(&format!(
            "if ((message as any).source !== 'manual/main') return; {body}"
        ))
    };
    let m = json!({
        "settings": {"word": {"title": "关键词", "default": "发票"}},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.list": ["~/Downloads"], "fs.move": ["~/Downloads"], "net.get": ["a.example.com"],
            "net.send": ["a.example.com"], "state": true, "echo.say": true},
    });
    let body = "const all = (await fs.list({ dir: '~/Downloads' })).entries;
        for (const x of all) if (x.name.endsWith('.txt'))
          await fs.move({ from: `~/Downloads/${x.name}`, to: `~/Downloads/done/${x.name}` });
        const r = await net.get({ url: 'http://a.example.com/page' });
        await net.send({ url: 'http://a.example.com/hook', method: 'POST', once: 'one', json: { n: all.length } });
        await state.set({ key: 'last', value: { n: all.length, text: r.body } });
        await request('echo.say', { x: 1 });
        return `整理了 ${all.length} 个`;";
    e.enable(package("tidy", 1, m.clone(), &by_hand(body)));
    choose(&e, "tidy", "net.send:a.example.com", Choice::Allow);
    e.file("a.txt", "一");
    let d = e.trigger("tidy");
    assert_eq!(d.entry.error, None);
    e.undo(d.entry.run_id.unwrap());
    // 新版本装好了，还没有确认
    e.install(package("tidy", 2, m, &by_hand(&format!("{body} "))));

    // 没等到答复的
    ask_rule(&e, ASK_USER, "移动前问我");
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.move": ["~/Downloads"], "fs.list": ["~/Downloads"]}});
    let body = "await fs.move({ from: '~/Downloads/a.txt', to: '~/Downloads/b.txt' });";
    e.enable(package("mover", 1, m, &by_hand(body)));
    choose(&e, "mover", "fs.list:~/Downloads", Choice::Deny);
    here.store(false, Ordering::SeqCst);
    e.trigger("mover");

    // 提交过几次，有的不知道有没有成功，接着没等到答复
    page("/two", "收到了");
    site.pages
        .lock()
        .unwrap()
        .insert("/gone".into(), "close".into());
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com", "c.example.com"]}});
    let body = "const send = async (site: string, path: string, once?: string) => {
          try { return (await net.send({ url: `http://${site}.example.com${path}`, method: 'POST', text: 'x', ...(once ? { once } : {}) })).result; }
          catch (e: any) { return e.code; } };
        return [await send('a', '/hook'), await send('a', '/hook', 'k1'), await send('a', '/gone'), await send('a', '/gone', 'k2'),
          await send('c', '/two')].join(' ');";
    e.enable(package("poster", 1, m, &by_hand(body)));
    choose(&e, "poster", "net.send:a.example.com", Choice::Allow);
    let d = e.trigger("poster");
    assert_eq!(says(&d), "sent sent uncertain uncertain denied");
    here.store(true, Ordering::SeqCst);

    // 以后都允许
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Allow,
            app: Some("mover".into()),
            capability: Some("fs.move".into()),
            folders: vec!["~/Downloads/好".into()],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });

    // 只有界面的，有提醒
    let code = "export async function view(): Promise<View> { return { type: 'text', text: '有' }; }
        export async function act(a: UiAction): Promise<string> {
          await remind.set(a.data); await state.set({ key: a.data.id, value: a.data.title }); return '好'; }";
    e.enable(ui_package(
        "notes",
        json!({"remind": true, "state": true}),
        code,
    ));
    for (id, daily) in [("once", false), ("daily", true)] {
        let at = crate::scheduler::shown((T0 + 7_200_000) / 60_000 * 60_000);
        let data = json!({"id": id, "at": at, "daily": daily, "title": "吃药", "body": "饭后"});
        act(&e, "notes", "set", data, json!({})).unwrap();
    }

    // 预演好了，还没有确认
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"], "state": true}});
    let body = "await net.send({ url: 'http://a.example.com/hook', method: 'POST', text: '草稿' });
        await state.set({ key: 'sent', value: true });";
    e.install(package("draft", 1, m, &actor(body)));
    e.confirm_permissions("draft");
    assert_eq!(e.preview("draft").items.len(), 2);

    // 停用的、出错停下来的、卸载了的
    e.enable(package("off", 1, json!({}), &actor("return '好';")));
    e.run(Command::Disable { app: "off".into() });
    e.enable(package("gone", 1, json!({}), &actor("return '好';")));
    e.trigger("gone");
    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: "gone".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "gone".into(),
        digest: c.digest,
        contents: false,
    });

    f.says(
        &json!({"summary": "整理下载文件夹", "sections": [], "permissions": [], "warnings": []})
            .to_string(),
    );
    super::explain::explain(&e, "tidy", crate::explain::ExplainAsk::Overview).unwrap();

    // 外观
    let mut look = e.look().now.look;
    look.font_size = 18;
    look.pinned = vec!["notes".into()];
    e.run(Command::UseLook {
        look: Box::new(look),
        saved: None,
    });
    let id = e.look().now.trying.as_ref().unwrap().id;
    e.run(Command::KeepLook { id });
    e.run(Command::SetAppLook {
        app: "notes".into(),
        look: crate::looks::AppLook {
            radius: Some(8),
            ..Default::default()
        },
    });
    e.run(Command::SetContentRetention {
        days: Some(60),
        max_mb: Some(500),
    });
    since_25(&e);
    since_26(&e);
    e
}

/// 格式 25 起有的：限定、自动提交的次数、启用前选好的、用到时才要的权限（给了的、不给的）。
fn since_25(e: &Env) {
    let key = "net.send:a.example.com";
    let limits = json!({key: {"per_run": 3, "ways": [{"title": "记一条", "method": "POST", "path": "/hook",
        "json": {"to": "me", "text": {"any": "text", "title": "内容", "max": 20}}}]}});
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"]}, "limits": limits});
    let body = "if ((message as any).source !== 'manual/main') return;
        return (await net.send({ url: 'http://a.example.com/hook', method: 'POST', json: { to: 'me', text: '有限定的' } })).result;";
    let allow = |app: &str, most: Option<u32>| {
        let items = e.permissions(app).items;
        let seen = items.into_iter().find(|i| i.key == key).unwrap().seen;
        let mut c = change(app, key, Choice::Allow, seen);
        if let Command::SetPermission { per_day, .. } = &mut c {
            *per_day = Some(PerDay { most });
        }
        e.run(c);
    };
    e.enable(package("limited", 1, m.clone(), &actor(body)));
    allow("limited", Some(5));
    assert_eq!(says(&e.trigger("limited")), "sent");
    e.install(package("chosen", 1, m, &actor(body)));
    allow("chosen", None);
    e.enable(optional::app(1, json!({})));
    assert_eq!(optional::click(e, "list", &[Say::Give]).0, "ok");
    let (said, asked) = optional::click(e, "post", &[Say::Refuse]);
    assert!(said.starts_with("denied") && asked == 1, "{said}");
}

const HOURLY: &str = r#"[{"event": "timer", "every": "1h", "actor": "main"}]"#;

/// 格式 26 起有的：有期限的、只在用户操作时的“允许”，为待启用的版本选的期限，读取网页的限定。
/// `relay` 替 `asker` 这几个提交：那时“允许”不分是谁请求的，所以不问；编号也不分是谁给的。认得的别的设备。
fn since_26(e: &Env) {
    let key = "net.send:a.example.com";
    let allow = |app: &str, most: Option<u32>, lasts: Lasts, only_action: Option<bool>| {
        let items = e.permissions(app).items;
        let seen = items.into_iter().find(|i| i.key == key).unwrap().seen;
        let mut c = change(app, key, Choice::Allow, seen);
        if let Command::SetPermission {
            per_day,
            lasts: l,
            only_action: o,
            ..
        } = &mut c
        {
            (*per_day, *l, *o) = (Some(PerDay { most }), Some(lasts), only_action);
        }
        e.run(c);
    };
    let hourly: Value = serde_json::from_str(HOURLY).unwrap();
    let send = "const send = async (text: string, once?: string) => {
          try { return (await net.send({ url: 'http://a.example.com/hook', method: 'POST', text, ...(once ? { once } : {}) })).result; }
          catch (e: any) { return e.code; } };
        const by_hand = (m: Message) => (m as any).source === 'manual/main';";
    let sends = |more: Value| {
        let mut m = json!({"triggers": hourly, "permissions": {"net.send": ["a.example.com"]}});
        (m.as_object_mut().unwrap()).extend(more.as_object().unwrap().clone());
        m
    };
    let main = |body: &str| {
        format!("{send} export default async function main(message: Message) {{ {body} }}")
    };

    let provides = json!({"relay.say": {"actor": "main", "description": "替你说一句",
        "request": {"type": "object"}, "reply": {}}});
    let body = "const a = message.args as any;
        if (message.kind === 'request') return await send(a.text, a.own ? '它编的' : a.once);
        if (by_hand(message)) return await send('自己的');";
    let m = sends(json!({"provides": provides}));
    e.enable(package("relay", 1, m, &main(body)));
    allow("relay", Some(9), Lasts::Month, None);
    assert_eq!(says(&e.trigger("relay")), "sent");
    let m = json!({"triggers": hourly, "permissions": {"relay.say": true}});
    let body = |all: Value| {
        format!(
            "const out: string[] = [];
            for (const a of {all}) out.push(String(await request('relay.say@1', a)));
            return out.join(' ');"
        )
    };
    let said = body(
        json!([{"text": "转交的"}, {"text": "有编号的", "once": "n1"},
        {"text": "另一件", "own": true}]),
    );
    let said = main(&format!("if (!by_hand(message)) return; {said}"));
    e.enable(package("asker", 1, m.clone(), &said));
    assert_eq!(says(&e.trigger("asker")), "sent sent sent");
    // 删了内容，查不出编号是谁给的
    let one = body(json!([{"text": "删掉的", "once": "w1"}]));
    let said = main(&format!("if (!by_hand(message)) return; {one}"));
    e.enable(package("wiped", 1, m.clone(), &said));
    let d = e.trigger("wiped");
    assert_eq!(says(&d), "sent");
    e.run(Command::DeleteContents {
        what: ContentScope::Run(d.entry.run_id.unwrap()),
    });
    // 隔着一个应用，编号原样转交
    let provides = json!({"mid.say": {"actor": "main", "description": "转交一句",
        "request": {"type": "object"}, "reply": {}}});
    let through = json!({"provides": provides, "permissions": {"relay.say": true}});
    let said = main(
        "if (message.kind === 'request') return await request('relay.say@1', message.args as any);",
    );
    e.enable(package("mid", 1, through, &said));
    let far = json!({"triggers": hourly, "permissions": {"mid.say": true}});
    let said = main(
        "if (by_hand(message)) return await request('mid.say@1', { text: '隔了一层', once: 'f1' });",
    );
    e.enable(package("far", 1, far, &said));
    assert_eq!(says(&e.trigger("far")), "sent");
    // 预演好了，还没有确认
    let said = main(&body(
        json!([{"text": "转交的"}, {"text": "有编号的", "once": "n2"}]),
    ));
    e.install(package("planned", 1, m, &said));
    e.confirm_permissions("planned");
    assert_eq!(e.preview("planned").items.len(), 2);

    let view =
        "export async function view(): Promise<View> { return { type: 'text', text: '有' }; }
        export async function act() { return await send('点的'); }";
    let body = main("if (by_hand(message)) return await send('自己的');");
    let m = sends(json!({"ui": {"actor": "main"}}));
    e.enable(package("clicked", 1, m, &format!("{body} {view}")));
    allow("clicked", None, Lasts::Always, Some(true));
    e.install(package("later", 1, sends(json!({})), &body));
    allow("later", None, Lasts::Week, None);

    let m = json!({"triggers": hourly, "permissions": {"net.get": ["a.example.com"]},
        "limits": {"net.get:a.example.com": {"paths": ["/page"]}}});
    let body = "if (!by_hand(message)) return; const out: string[] = [];
        for (const p of ['/page', '/hook']) try { out.push(String((await net.get({ url: `http://a.example.com${p}` })).status)); }
          catch (e: any) { out.push(e.code); }
        return out.join(' ');";
    e.enable(package("reader", 1, m, &main(body)));
    assert_eq!(says(&e.trigger("reader")), "200 invalid_args");

    // 认得的设备，和从它来的一个用户命令
    let phone = devices::new(devices::PHONE, "我的手机", DeviceRights::Operate);
    e.sys().core().add_device(phone).unwrap();
    let c = Command::Trigger {
        app: "reader".into(),
    };
    e.sys().execute_from(&devices::PHONE, c).unwrap();
}

/// 能升的最旧的那一份。
pub fn old_data() -> tempfile::TempDir {
    made_by(24)
}

/// 用这一格式时的代码做的那一份，解开在新的临时目录里。
fn made_by(format: u32) -> tempfile::TempDir {
    let (z, secrets): (&[u8], &str) = match format {
        24 => (
            include_bytes!("migrate/format-24/ledger.db.z"),
            include_str!("migrate/format-24/secrets.json"),
        ),
        25 => (
            include_bytes!("migrate/format-25/ledger.db.z"),
            include_str!("migrate/format-25/secrets.json"),
        ),
        26 => (
            include_bytes!("migrate/format-26/ledger.db.z"),
            include_str!("migrate/format-26/secrets.json"),
        ),
        _ => panic!("没有这一份"),
    };
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir(&data).unwrap();
    let all = miniz_oxide::inflate::decompress_to_vec_zlib(z).unwrap();
    fs::write(data.join("ledger.db"), all).unwrap();
    fs::write(data.join("secrets.json"), secrets).unwrap();
    fs::write(data.join("lock"), "").unwrap();
    root
}

fn ledger(root: &tempfile::TempDir) -> PathBuf {
    root.path().join("data/ledger.db")
}
fn backups(root: &tempfile::TempDir) -> PathBuf {
    root.path().join("data/before-upgrade")
}

/// 只升级，不做别的。
fn upgrade(root: &tempfile::TempDir) -> Result<(), String> {
    let r = Store::open(&ledger(root), &|_| {});
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// 升级，和它每到一步说的：到哪里了，是不是从头再来。
fn told(root: &tempfile::TempDir) -> (Result<(), String>, Vec<(Stage, bool)>) {
    let said = Mutex::new(vec![]);
    let r = Store::open(&ledger(root), &|u| {
        said.lock().unwrap().push((u.stage.clone(), u.again));
    });
    (
        r.map(|_| ()).map_err(|e| e.to_string()),
        said.into_inner().unwrap(),
    )
}

/// 打开它，时间接着那时的。
fn open(root: &tempfile::TempDir, f: impl FnOnce(&mut SystemOptions)) -> Env {
    let data = root.path().join("data");
    Env::with(|o| {
        o.data_dir = data;
        f(o);
    })
}

/// 全部表的全部内容。格式号、备份的记号不算。
fn dump(db: &Path) -> BTreeMap<String, Vec<String>> {
    let c = rusqlite::Connection::open(db).unwrap();
    let names = |sql: &str| -> Vec<String> {
        let mut s = c.prepare(sql).unwrap();
        let all = s.query_map([], |r| r.get(0)).unwrap();
        all.map(Result::unwrap).collect()
    };
    let mut out = BTreeMap::new();
    for t in names("SELECT name FROM sqlite_schema WHERE type = 'table'") {
        let cols = names(&format!("SELECT name FROM pragma_table_info('{t}')"));
        let cols: Vec<_> = (cols.iter())
            .filter(|c| *c != "format_version")
            .map(|c| format!("quote(\"{c}\")"))
            .collect();
        let mut rows = names(&format!("SELECT {} FROM \"{t}\"", cols.join("||'|'||")));
        rows.retain(|r| !r.starts_with("'before_upgrade'"));
        rows.sort();
        out.insert(t, rows);
    }
    out
}

fn version(db: &Path) -> u32 {
    let c = rusqlite::Connection::open(db).unwrap();
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

/// 表、索引、触发器怎么写的。
fn schema(db: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(db).unwrap();
    let sql = "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type, name";
    let mut s = c.prepare(sql).unwrap();
    let all = s.query_map([], |r| r.get(0)).unwrap();
    all.map(Result::unwrap).collect()
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().unwrap().permissions().mode() & 0o777
}

fn storage(e: &Env) -> Option<crate::migrate::backup::UpgradeBackup> {
    match e.run(Command::DataPlace {}) {
        Response::DataPlace(p) => p.upgrade_backup,
        r => panic!("{r:?}"),
    }
}

/// 从 24 升上来应该有的：多几张空表，只少一份还没确认、要往网站提交的计划，它要重新预演。
fn upgraded(before: &Dump) -> Dump {
    let mut after = from_25(before);
    let plans = after.get_mut("plans").unwrap();
    let all = plans.len();
    plans.retain(|p| !p.contains("'ready'"));
    assert_eq!(plans.len(), all - 1);
    for new in ["run_sends", "optional", "muted_updates"] {
        after.insert(new.into(), vec![]);
    }
    after
}

/// 从 25 升上来应该有的：多几张空表；自动提交过的以前不分是谁请求的，都算应用自己的。
fn from_25(before: &Dump) -> Dump {
    let mut after = before.clone();
    for t in OF_DEVICES.into_iter().chain([
        "mail_accounts",
        "mail_watches",
        "unfinished_copies",
        "copied_to",
        "ports",
        "port_devices",
        "port_numbers",
        "model_call_links",
        "device_words",
        "device_counts",
        "device_introductions",
        "device_introducers",
        "devices_gone",
        "wish_talks",
        "wish_waiting",
        "given_secrets",
        "taken_gifts",
        "wish_drafts",
        "wish_more",
    ]) {
        after.insert(t.into(), vec![]);
    }
    let sent = after.get_mut("auto_sends").unwrap();
    assert!(!sent.is_empty());
    sent.iter_mut().for_each(|r| r.push_str("|'[]'"));
    after
}

/// 格式 26 陆续多的几张表，只多表不加格式号：先做的那份数据里没有后来的几张。
const OF_DEVICES: [&str; 5] = [
    "devices",
    "device_commands",
    "device_links",
    "device_helps",
    "relay_days",
];

/// 从 26 升上来应该有的：别的应用给的编号，连同给它的应用一起认；替别的应用提交、写了编号、
/// 还没确认的计划要重新预演。应用自己编的，和删了内容、查不出是谁给的，都不变。
fn from_26(before: &Dump) -> Dump {
    let mut after = from_25(before);
    for t in OF_DEVICES {
        if let Some(rows) = before.get(t) {
            assert_eq!(rows.len(), 1, "{t}");
            after.insert(t.into(), rows.clone());
        }
    }
    assert!(before.contains_key("device_commands"));
    let plans = after.get_mut("plans").unwrap();
    let all = plans.len();
    plans.retain(|p| !p.contains("'ready'") || !p.contains("relay.say@1"));
    assert_eq!(plans.len(), all - 1);
    let sends = after.get_mut("sends").unwrap();
    let hash = crate::review::hash;
    for (n, by) in [("n1", "asker"), ("f1", "far")] {
        let old = hash(&json!(["POST", "http://a.example.com/hook", n]));
        let row = sends.iter_mut().find(|r| r.contains(&old)).unwrap();
        *row = row.replace(&old, &hash(&json!([old, by])));
    }
    sends.sort();
    after
}

#[test]
fn nothing_is_lost() {
    nothing_is_lost_from(24, upgraded);
    nothing_is_lost_from(25, from_25);
    nothing_is_lost_from(26, from_26);
}

type Dump = BTreeMap<String, Vec<String>>;

fn nothing_is_lost_from(from: u32, upgraded: fn(&Dump) -> Dump) {
    let root = made_by(from);
    let before = dump(&ledger(&root));
    let after = upgraded(&before);
    assert_eq!(version(&ledger(&root)), from);
    let told = AtomicUsize::new(0);
    let tell = |u: &Upgrading| {
        assert!(!u.again);
        told.fetch_add(1, Ordering::SeqCst);
    };
    drop(Store::open(&ledger(&root), &tell).unwrap());
    assert_eq!(version(&ledger(&root)), FORMAT_VERSION);
    assert_eq!(dump(&ledger(&root)), after);
    let fresh = tempfile::tempdir().unwrap();
    let new = fresh.path().join("ledger.db");
    drop(Store::open(&new, &tell).unwrap());
    assert_eq!(schema(&ledger(&root)), schema(&new));
    drop(Store::open(&ledger(&root), &tell).unwrap());
    assert_eq!(
        told.load(Ordering::SeqCst),
        4,
        "只有旧的要升，只升一次，四步"
    );

    // 账本还是只能追加
    let c = rusqlite::Connection::open(ledger(&root)).unwrap();
    c.execute("UPDATE records SET time = 0", []).unwrap_err();
    c.execute("DELETE FROM records", []).unwrap_err();

    // 备份是完整的一份，只有自己能读；换回去就和升级前一样
    let copy = backups(&root).join(format!("ledger-{from}.db"));
    assert_eq!((mode(&backups(&root)), mode(&copy)), (0o700, 0o600));
    assert_eq!(fs::read_dir(backups(&root)).unwrap().count(), 1);
    assert_eq!((version(&copy), dump(&copy)), (from, before.clone()));
    let again = made_by(from);
    fs::copy(&copy, ledger(&again)).unwrap();
    upgrade(&again).unwrap();
    assert_eq!(dump(&ledger(&again)), after);
}

#[test]
fn everything_works_afterwards() {
    let root = old_data();
    let site = site();
    let page = "网页";
    for path in ["/page", "/hook"] {
        (site.pages.lock().unwrap()).insert(path.into(), html(page));
    }
    let e = open(&root, |o| o.net.test_server = Some(site.addr));
    let Response::Apps(apps) = e.run(Command::Apps {}) else {
        panic!()
    };
    let shown: Vec<_> = apps.iter().map(|a| (a.app.as_str(), a.status)).collect();
    assert_eq!(
        shown,
        [
            ("draft", NotEnabledYet),
            ("echo", Enabled),
            ("mover", Enabled),
            ("notes", Enabled),
            ("off", Disabled),
            ("poster", Enabled),
            ("tidy", Enabled)
        ]
    );
    assert_eq!(e.app("tidy").next_step, Some(NextStep::Preview));
    // 升级前预演好的提交：旧计划执行不了，什么也没发，重新预演后照常
    assert_eq!(e.app("draft").next_step, Some(NextStep::Preview));
    let old = rusqlite::Connection::open(backups(&root).join("ledger-24.db")).unwrap();
    let sql = "SELECT id FROM plans WHERE status = 'ready'";
    let plan = old.query_row(sql, [], |r| r.get(0)).unwrap();
    let r = e.sys().execute(Command::ConfirmPlan { plan });
    assert_eq!(r.unwrap_err().code, CommandErrorCode::NotFound);
    let hits = || {
        let raw = site.raw.lock().unwrap();
        raw.iter().filter(|r| r.contains("草稿")).count()
    };
    assert_eq!((hits(), e.app("draft").status), (0, NotEnabledYet));
    let r = e.confirm(e.preview("draft").id);
    assert_eq!((r.done.len(), r.skipped.len(), r.enabled), (2, 0, true));
    assert_eq!(hits(), 1);
    assert_eq!(e.app("notes").reminders.unwrap().count, 2);
    let Response::Rules(rules) = e.run(Command::Rules {}) else {
        panic!()
    };
    assert_eq!(rules.len(), 5);
    let sends = (rules.iter().map(|r| &r.rule)).filter(|r| r.terms.is_some());
    let sends: Vec<_> = sends
        .map(|r| (r.spec.app.as_deref().unwrap(), &r.spec.domains[..]))
        .collect();
    let only = &["a.example.com".to_string()][..];
    assert_eq!(sends, [("tidy", only), ("poster", only)], "没有变宽");
    let look = e.look().now;
    // 以前没有的几项是默认的，看起来和升级前一样
    let same = crate::looks::Look {
        font_size: 18,
        pinned: vec!["notes".into()],
        ..Default::default()
    };
    assert_eq!((look.look, look.trying), (same, None));
    assert_eq!(look.apps.len(), 1);
    assert_eq!(super::models::info(&e).configs.len(), 1);
    let Response::Secrets(secrets) = e.run(Command::Secrets {}) else {
        panic!()
    };
    assert!(secrets.len() == 2 && secrets.iter().all(|s| !s.missing));
    let left: Vec<_> = (super::unanswered::list(&e).into_iter())
        .map(|x| x.app)
        .collect();
    assert_eq!(left, ["poster", "mover"]);
    let t = e.timeline();
    assert!(t.iter().any(|x| x.app_id == "gone"), "卸载了的，历史还在");
    assert!(e.records(RecordType::Unreadable).is_empty());

    // 接着用：照样运行，提交过的不再提交，到点照样提醒
    let d = e.trigger("tidy");
    assert_eq!(d.entry.error, None);
    assert_eq!(says(&d), "整理了 0 个");
    let sent = site.raw.lock().unwrap();
    assert!(
        !sent
            .iter()
            .any(|r| r.contains("/hook") && !r.contains("草稿")),
        "{sent:?}"
    );
    drop(sent);
    e.clock.fetch_add(7_200_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    // “草稿”这时也会运行，提交前问用户，没人答复另有通知，早晚不一定
    let mut notes = e.notes.lock().unwrap().clone();
    notes.retain(|n| n.app == "notes");
    let titles: Vec<_> = notes.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["吃药", "吃药"]);
    // 没有写限定的应用、那时选的“以后都允许”照旧，不问就能提交
    let d = e.trigger("poster");
    assert!(says(&d).starts_with("sent already_sent "), "{}", says(&d));
}

/// 格式 25 起有的都照旧：限定、次数、启用前选好的、用到时才要的权限给了的和不给的。那时没有期限，就是一直。
#[test]
fn what_was_agreed_since_25_still_holds() {
    let root = made_by(25);
    let site = site();
    (site.pages.lock().unwrap()).insert("/hook".into(), html("收到了"));
    let e = open(&root, |o| {
        o.net.test_server = Some(site.addr);
        can_answer(o);
    });
    let look = |app: &str| {
        let i = e.permissions(app).items;
        let i = i.into_iter().find(|i| i.key == "net.send:a.example.com");
        let i = i.unwrap();
        let a = i.auto.unwrap();
        assert_eq!(
            (a.terms.until, a.terms.when, a.expired),
            (None, None, false)
        );
        (i.choice, a.terms.per_day.most)
    };
    e.days_pass(40);
    assert_eq!(look("limited"), (Choice::Allow, Some(5)));
    assert_eq!(look("chosen"), (Choice::Allow, None));
    assert_eq!(says(&e.trigger("limited")), "sent");
    e.finish_pending("chosen");
    assert_eq!(look("chosen"), (Choice::Allow, None));
    assert_eq!(says(&e.trigger("chosen")), "sent");
    assert_eq!(optional::click(&e, "list", &[]), optional::got("ok", 0));
    let (said, asked) = optional::click(&e, "post", &[]);
    assert!(said.starts_with("denied") && asked == 0, "{said}");
    assert!(e.records(RecordType::Unreadable).is_empty());
}

/// 格式 26 起有的都照旧：期限、只在用户操作时、启用前选好的、读取网页的限定、认得的设备。
/// 替别的应用提交的，那时跟着应用自己的“允许”不问，现在要问；它们给过编号的认得出来，不再发。
#[test]
fn what_was_agreed_since_26_still_holds() {
    let root = made_by(26);
    let site = site();
    for path in ["/hook", "/page"] {
        (site.pages.lock().unwrap()).insert(path.into(), html("收到了"));
    }
    let e = open(&root, |o| {
        o.net.test_server = Some(site.addr);
        can_answer(o);
    });
    let look = |app: &str| {
        let i = e.permissions(app).items;
        let mut i = i.into_iter();
        let i = i.find(|i| i.key == "net.send:a.example.com").unwrap();
        assert!(i.through.is_empty());
        let t = i.auto.unwrap().terms;
        (
            i.choice,
            t.per_day.most,
            t.until.is_some(),
            t.when.is_some(),
        )
    };
    assert_eq!(look("relay"), (Choice::Allow, Some(9), true, false));
    assert_eq!(look("clicked"), (Choice::Allow, None, false, true));
    assert_eq!(look("later"), (Choice::Allow, None, true, false));
    let go = |app: &str| {
        let (d, asked) = sends::run_and_answer(&e, app, false);
        (says(&d).to_string(), asked.len())
    };
    let said = |s: &str, asked| (s.to_string(), asked);
    assert_eq!(go("relay"), said("sent", 0));
    assert_eq!(go("asker"), said("denied already_sent already_sent", 1));
    assert_eq!(go("far"), said("already_sent", 0));
    assert_eq!(go("wiped"), said("denied", 1), "查不出是谁给的，先问");
    assert_eq!(go("reader"), said("200 invalid_args", 0));
    assert_eq!(e.app("planned").next_step, Some(NextStep::Preview));
    assert_eq!(e.preview("planned").items.len(), 2);
    let known = e.sys().core().devices().unwrap();
    let known: Vec<_> = known.iter().map(|d| (&*d.name, d.rights)).collect();
    assert_eq!(known, [("我的手机", DeviceRights::Operate)]);
    assert!(e.records(RecordType::Unreadable).is_empty());
}

/// 升级前提交过的，重新运行时认得出来：成功的不再发，不知道的先问；写没写 `once` 都一样。
#[test]
fn submissions_are_remembered() {
    for allow in [false, true] {
        let root = old_data();
        let site = site();
        for path in ["/hook", "/gone", "/two"] {
            (site.pages.lock().unwrap()).insert(path.into(), html("好"));
        }
        let e = open(&root, |o| {
            o.net.test_server = Some(site.addr);
            can_answer(o);
        });
        let hits = |path: &str| {
            let raw = site.raw.lock().unwrap();
            raw.iter()
                .filter(|r| r.starts_with(&format!("POST {path} ")))
                .count()
        };
        let x = super::unanswered::list(&e);
        let x = x.into_iter().find(|x| x.app == "poster").unwrap();
        let mut asked = 0;
        let d = std::thread::scope(|s| {
            let t = s.spawn(|| super::unanswered::rerun(&e, &x, true));
            while !t.is_finished() {
                for p in pending(&e) {
                    // 那时没等到答复的，现在多核对两样，和那次不算完全相同：再问一次，不会不问就发
                    if p.summary.contains("/two") {
                        assert_eq!(hits("/two"), 0);
                    } else {
                        assert!(p.summary.contains("不知道有没有成功"), "{}", p.summary);
                        assert_eq!(hits("/gone"), if allow { asked } else { 0 });
                    }
                    asked += 1;
                    e.run(Command::Answer {
                        id: p.id,
                        digest: p.digest,
                        allow,
                        note: String::new(),
                        whole_run: false,
                        always: None,
                        optional: None,
                    });
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            t.join().unwrap()
        });
        let rest = if allow {
            "sent sent sent"
        } else {
            "denied denied denied"
        };
        assert_eq!(says(&d), format!("already_sent already_sent {rest}"));
        assert_eq!((asked, hits("/hook")), (3, 0));
        assert_eq!(
            (hits("/gone"), hits("/two")),
            if allow { (2, 1) } else { (0, 0) }
        );
    }
}

/// 停在哪里都一样：要么还是原来的，要么已经升好。
#[test]
fn stops_anywhere_without_harm() {
    for point in ["copied", "backed_up", "step", "checked", "committed"] {
        let root = old_data();
        let before = dump(&ledger(&root));
        crash(root.path(), &format!("migrate:{point}"));
        let done = point == "committed";
        let now = if done { FORMAT_VERSION } else { 24 };
        assert_eq!(version(&ledger(&root)), now, "{point}");
        let after = upgraded(&before);
        let want = if done { &after } else { &before };
        assert_eq!(dump(&ledger(&root)), *want, "{point}");
        // 没有做完的，再打开时知道是从头再来
        let (r, said) = told(&root);
        r.unwrap();
        let whole = [Backup, Convert, Check, Open].map(|s| (s, true));
        assert_eq!(said, if done { &[][..] } else { &whole }, "{point}");
        assert_eq!(version(&ledger(&root)), FORMAT_VERSION);
        assert_eq!(dump(&ledger(&root)), after, "{point}");
        let left: Vec<_> = (fs::read_dir(backups(&root)).unwrap().flatten())
            .map(|f| f.file_name())
            .collect();
        assert_eq!(left, ["ledger-24.db"], "{point}");
    }
}

#[test]
fn says_why_it_cannot() {
    let root = old_data();
    let before = dump(&ledger(&root));
    let same = |why: &str| {
        let e = upgrade(&root).unwrap_err();
        assert!(e.contains(why), "{e}");
        assert_eq!(version(&ledger(&root)), 24);
        assert_eq!(dump(&ledger(&root)), before);
    };
    let free = &crate::migrate::backup::FREE;
    free.set(Some(3 << 20));
    // 也告诉外壳：没有成功，和原因
    let said = told(&root).1;
    let [(Backup, false), (Failed { why }, false)] = &said[..] else {
        panic!("{said:?}");
    };
    assert!(why.contains("空间不够"), "{why}");
    same("空间不够：要空出 18 MB，现在只有 3 MB");
    assert!(!backups(&root).exists());
    free.set(None);

    // 备份的文件夹建不了
    fs::write(backups(&root), "").unwrap();
    same("升级前做不成备份");
    fs::remove_file(backups(&root)).unwrap();

    // 只读的目录
    use std::os::unix::fs::PermissionsExt;
    let data = root.path().join("data");
    let set = |m| fs::set_permissions(&data, fs::Permissions::from_mode(m)).unwrap();
    set(0o500);
    upgrade(&root).unwrap_err();
    set(0o700);
    assert_eq!(version(&ledger(&root)), 24);
    assert_eq!(dump(&ledger(&root)), before);

    // 太旧、太新的
    let c = rusqlite::Connection::open(ledger(&root)).unwrap();
    for (v, why) in [(23, "太旧"), (FORMAT_VERSION + 1, "更新到最新版")] {
        c.pragma_update(None, "user_version", v).unwrap();
        let e = upgrade(&root).unwrap_err();
        assert!(e.contains(why), "{e}");
        assert_eq!(version(&ledger(&root)), v);
        assert!(!backups(&root).exists());
    }
}

/// 本来就坏的记录不拦着升级，也不会被当成好的。
#[test]
fn damaged_records_stay_damaged() {
    let root = old_data();
    let c = rusqlite::Connection::open(ledger(&root)).unwrap();
    c.execute_batch(
        "INSERT INTO records(time, type, format_version, body) VALUES(1, 'event', 7, '{}'), (1, 'event', 24, '{');",
    )
    .unwrap();
    drop(c);
    let e = open(&root, |_| {});
    let bad: Vec<_> = (e.records(RecordType::Event).into_iter())
        .filter(|r| r.damaged.is_some())
        .map(|r| r.format_version)
        .collect();
    assert_eq!(bad, [7, FORMAT_VERSION]);
}

#[test]
fn the_backup_goes_when_it_should() {
    let days = |e: &Env, n: usize| {
        e.days_pass(n);
        e.sys().tick().unwrap();
    };
    // 7 天后
    let root = old_data();
    let e = open(&root, |_| {});
    e.sys().tick().unwrap();
    let b = storage(&e).unwrap();
    assert!(b.bytes > 100_000);
    assert_eq!(b.until, Some(T0 + 7 * 86_400_000));
    days(&e, 6);
    assert!(backups(&root).exists());
    days(&e, 1);
    assert!(!backups(&root).exists() && storage(&e).is_none());

    // 用户自己删；删内容、卸载、清除数据、删历史、改保留时间时一起删
    let run = |e: &Env| e.timeline()[0].run_id.unwrap();
    type Make = Box<dyn Fn(&Env) -> Command>;
    let ways: Vec<Make> = vec![
        Box::new(|_| Command::DeleteUpgradeBackup {}),
        Box::new(move |e| Command::DeleteContents {
            what: crate::contents::ContentScope::Run(run(e)),
        }),
        Box::new(|e| Command::Uninstall {
            app: "off".into(),
            digest: super::uninstall::look(e, "off").digest,
            contents: false,
        }),
        Box::new(|_| Command::ClearAppData {
            app: "notes".into(),
        }),
        Box::new(|_| Command::DeleteHistory { before: T0 }),
        Box::new(|_| Command::SetContentRetention {
            days: Some(3),
            max_mb: None,
        }),
    ];
    for way in ways {
        let root = old_data();
        let e = open(&root, |_| {});
        assert!(backups(&root).exists());
        let c = way(&e);
        e.run(c.clone());
        assert!(!backups(&root).exists(), "{c:?}");
    }
}

/// 备份删不掉时不说删干净了，以后还会再试。
#[test]
fn a_backup_that_stays_is_not_hidden() {
    use std::os::unix::fs::PermissionsExt;
    let root = old_data();
    let e = open(&root, |_| {});
    let set = |m| fs::set_permissions(backups(&root), fs::Permissions::from_mode(m)).unwrap();
    set(0o500);
    let x = e.fail(Command::ClearAppData {
        app: "notes".into(),
    });
    assert!(x.message.contains("备份删不掉"), "{x}");
    set(0o700);
    e.sys().tick().unwrap();
    assert!(!backups(&root).exists());
}

/// 历史很长时要多久、占多少。
#[test]
#[ignore = "只用来量，要一会儿"]
fn a_long_history_takes() {
    let root = old_data();
    let c = rusqlite::Connection::open(ledger(&root)).unwrap();
    c.pragma_update(None, "synchronous", "OFF").unwrap();
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)
         INSERT INTO records(time, type, format_version, run_id, parent_id, request_id, body, refs)
           SELECT time, type, format_version, run_id, parent_id, request_id, body, refs FROM records, n
           LIMIT 100000;",
    )
    .unwrap();
    drop(c);
    let mb = |p: &Path| p.metadata().map_or(0, |m| m.len()) as f64 / 1e6;
    let was = mb(&ledger(&root));
    let wal = root.path().join("data/ledger.db-wal");
    let most = Mutex::new(0f64);
    let done = AtomicBool::new(false);
    let t = std::time::Instant::now();
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                let all = mb(&ledger(&root))
                    + mb(&wal)
                    + mb(&backups(&root).join("new.db"))
                    + mb(&backups(&root).join("ledger-24.db"));
                let mut m = most.lock().unwrap();
                *m = m.max(all);
                drop(m);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let r = upgrade(&root);
        done.store(true, Ordering::SeqCst);
        r.unwrap();
    });
    println!(
        "{:?}；账本 {was:.0} MB，途中最多一共 {:.0} MB，升完 {:.0} MB",
        t.elapsed(),
        most.lock().unwrap(),
        mb(&ledger(&root))
    );
}
