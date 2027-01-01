//! 别的设备：认得哪些、各能做什么，绕不过去；账本里认得出是哪一台。

use std::os::unix::net::UnixStream;

use super::{
    optional::{Say::*, app, env, group, reply, tap},
    ui::{NOTES, ui_package},
    *,
};
use crate::{
    app_file,
    approver::ASK_USER,
    codegen,
    devices::{Device, DeviceKey, DeviceKind, DeviceRights, Need, NewDevice, OnDevice, need},
    link::{
        secure::{self, Identity, Secure},
        streams::Way,
    },
    mail::{
        accounts::MailSettings,
        fake::{CODE, FakeMail, Trick, USER},
    },
    optional::OptionalChoice,
    picking,
    secrets::SecretValue,
    sends::Always,
    timeline::TimelineEntry,
    web::Web,
};
use CommandErrorCode::{Invalid, NotGranted, NotReady, UnknownDevice};

/// 只能操作。
pub(super) const PHONE: DeviceKey = DeviceKey([0xa1; 32]);
/// 也能替它批准。
const LAPTOP: DeviceKey = DeviceKey([0xb2; 32]);
/// 认得，什么都没有给。
const WATCH: DeviceKey = DeviceKey([0xc3; 32]);
/// 没有配对过。
const STRANGER: DeviceKey = DeviceKey([0xd4; 32]);

const SOON: Duration = Duration::from_secs(30);

/// 真的有私钥的一台。
fn identity() -> Arc<Identity> {
    Arc::new(Identity::generate().unwrap().1)
}

/// 每个用户命令从别的设备来时要有什么权限。加了命令，先想好它归哪一种，再写进来；
/// 要从严的一种挪到宽的一种，要说得出理由（docs/design/devices.md）。
const OPERATE: &str = "
    apps app_view app_picture app_canvas glance app_act trigger chat_progress stop_chat file_progress stop_files home opened problems
    permissions contract providers settings versions version_changes package bundled_app app_data app_data_list app_data_value
    timeline run undo_run undo_request uninstalled_apps approvals unanswered
    wish_notice wish reply_wish more_for_wish cancel_wish check_fix fix wish_status wish_progress wish_calls wishes
    say_next unsay_next wish_talk look_changes
    explanations explain explain_progress explanation_call
    look preview_look wish_look cancel_look_wish use_look keep_look back_look reset_look pin_apps set_app_look
    rules auto_allowed secrets mail_accounts secret_store models model_usage model_calls storage data_place about licenses";
const APPROVE: &str = "
    answer fill_optional rerun dismiss accept_wish_notice
    update_bundled mute_bundled inspect_app_file import_app confirm_permissions preview confirm_plan agree_and_enable
    enable_together discard_pending enable disable rollback check_rollback check_uninstall uninstall
    set_permission set_through set_optional check_provider choose_provider add_rule remove_rule ask_instead end_whole_run
    set_settings folders
    set_secret remove_secret set_model_service remove_model_service set_model_price set_model_config
    remove_model_config set_model_use llm_config set_llm_config list_models try_model
    set_mail_account remove_mail_account try_mail_account mail_folders set_mail_sensitive
    trial_info trial_progress run_trial use_trial cancel_trials
    export_app share_app records
    clear_app_data remove_app_data check_delete_contents delete_contents delete_upgrade_backup set_content_retention
    set_record_input check_updates set_daily_updates devices
    ports add_port change_port remove_port revoke_port open_port close_port";
const NEVER: &str = "
    install check find_contracts types start_agent agent_request end_agent agent_workdirs
    rename_device set_device_rights remove_device name_this_device set_linking set_identity
    start_pairing join_device pairing accept_pairing stop_pairing accept_introduced decline_introduced
    giving give_secrets stop_giving take_secrets decline_secrets forget_given help_others stop_helping helping_now
    delete_history unlock_secrets move_secrets";

/// 照格式编一个最小的例子：只看能不能做，内容不要紧。
fn least(s: &Value) -> Value {
    if let Some(c) = s.get("const") {
        return c.clone();
    }
    for any in ["enum", "oneOf", "anyOf"] {
        if let Some(all) = s[any].as_array() {
            return if any == "enum" {
                all[0].clone()
            } else {
                least(&all[0])
            };
        }
    }
    match s["type"].as_str() {
        Some("object") => (s["required"].as_array().into_iter().flatten())
            .map(|k| k.as_str().unwrap())
            .map(|k| (k.to_string(), least(&s["properties"][k])))
            .collect(),
        Some("array") => json!([]),
        Some("integer") => json!(1),
        Some("boolean") => json!(true),
        Some("string") if s.get("pattern").is_some() => json!("00".repeat(32)),
        Some("string") => json!("a"),
        _ => Value::Null,
    }
}

/// 全部用户命令，每个一例。
fn commands() -> Vec<(String, Command)> {
    let schema = codegen::json_schema();
    let all = schema["command"]["oneOf"].as_array().unwrap();
    let one = |s: &Value| {
        let mut v = least(s);
        let name = v["command"].as_str().unwrap().to_string();
        if v.get("file").is_some() {
            v["file"] = file();
        }
        let c = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}：{e}"));
        (name, c)
    };
    all.iter().map(one).collect()
}

/// 一个应用文件。
fn file() -> Value {
    json!({"wishledger_app": 3, "kind": "backup", "exported_at": "2026-01-01T00:00:00Z",
        "manifest": {"id": "aa", "version": 1, "name": "甲", "ui": {"actor": "main"}, "permissions": {"state": true}},
        "code": {"main": ["export async function view(): Promise<View> { return { type: 'text', text: '' }; }",
            "export async function act() {}"]},
        "data": {}})
}

pub(super) fn new(key: DeviceKey, name: &str, rights: DeviceRights) -> NewDevice {
    NewDevice {
        key,
        name: name.into(),
        said: name.into(),
        kind: DeviceKind::Phone,
        mine: true,
        rights,
    }
}

/// 和三台设备配对过的一台。
struct Linked {
    web: Arc<Web>,
    e: Env,
}

impl Linked {
    fn new() -> Self {
        Self::with(|_| {})
    }
    fn with(f: impl FnOnce(&mut SystemOptions)) -> Self {
        let e = env(None, |o| {
            // 测试不联网
            o.updates = None;
            f(o);
        });
        let web = Web::inside(e.system.clone().unwrap());
        for (key, name, rights) in [
            (PHONE, "我的手机", DeviceRights::Operate),
            (LAPTOP, "电脑", DeviceRights::Approve),
            (WATCH, "手表", DeviceRights::None),
        ] {
            e.sys().core().add_device(new(key, name, rights)).unwrap();
        }
        Self { web, e }
    }
    /// 那台设备发来一个请求。
    fn ask(&self, from: DeviceKey, path: &str, body: &Value) -> (u16, Value) {
        let (status, r) = self.web.call_from(&from, path, body.to_string().as_bytes());
        (status, serde_json::from_slice(&r).unwrap_or_default())
    }
    /// 像界面那样，一直问到做完。
    fn done(&self, from: DeviceKey, path: &str, body: &Value) -> CommandResult {
        let (_, mut r) = self.ask(from, path, body);
        while let Some(job) = r["running"].as_u64() {
            r = self.ask(from, "/api/job", &json!({"job": job})).1;
        }
        match r.get("ok") {
            Some(v) => Ok(serde_json::from_value(v.clone()).unwrap()),
            None => Err(serde_json::from_value(r["error"].clone()).unwrap()),
        }
    }
    fn does(&self, from: DeviceKey, c: &Command) -> CommandResult {
        self.done(from, "/api/command", &serde_json::to_value(c).unwrap())
    }
    fn refused(&self, from: DeviceKey, c: &Command) -> CommandErrorCode {
        match self.does(from, c) {
            Ok(r) => panic!("{c:?} 应当被拒绝：{r:?}"),
            Err(e) => e.code,
        }
    }
    fn devices(&self) -> Vec<Device> {
        self.e.sys().core().devices().unwrap()
    }
    fn device(&self, key: DeviceKey) -> Device {
        let mut all = self.devices().into_iter();
        all.find(|d| d.key == key).unwrap()
    }
    fn set_rights(&self, device: DeviceKey, rights: DeviceRights) {
        self.e.run(Command::SetDeviceRights { device, rights });
    }
    fn last_record(&self) -> i64 {
        self.e.sys().last_record().unwrap()
    }
    /// 数据库里有几行。
    fn count(&self, table: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM {table}");
        let store = &self.e.sys().core().store;
        store.tx(|tx| tx.query_row(&sql, [], |r| r.get(0))).unwrap()
    }
}

fn granted(rights: DeviceRights, n: Need) -> bool {
    match n {
        Need::Operate => rights != DeviceRights::None,
        Need::Approve => rights == DeviceRights::Approve,
        Need::Never => false,
    }
}

const PAIRED: [(DeviceKey, DeviceRights); 3] = [
    (PHONE, DeviceRights::Operate),
    (LAPTOP, DeviceRights::Approve),
    (WATCH, DeviceRights::None),
];

// ---------- 能做什么 ----------

/// 上面那张表和代码一样，一个不漏。
#[test]
fn every_command_says_what_it_takes() {
    let mut table = BTreeMap::new();
    for (n, names) in [
        (Need::Operate, OPERATE),
        (Need::Approve, APPROVE),
        (Need::Never, NEVER),
    ] {
        for name in names.split_whitespace() {
            let twice = table.insert(name.to_string(), format!("{n:?}"));
            assert_eq!(twice, None, "{name} 写了两次");
        }
    }
    let real: BTreeMap<_, _> = (commands().into_iter())
        .map(|(name, c)| (name, format!("{:?}", need(&c))))
        .collect();
    let differ: Vec<_> = (real.keys().chain(table.keys()))
        .filter(|k| real.get(*k) != table.get(*k))
        .map(|k| format!("{k}：代码 {:?}，表 {:?}", real.get(k), table.get(k)))
        .collect();
    assert!(differ.is_empty(), "{differ:#?}");
    // 只有附带的应用，内容一字不差，才能从别的设备装
    let install = |p: Package| need(&Command::Install { package: p.into() });
    assert_eq!(install(sample("todo")), Need::Approve);
    let mut changed = sample("todo");
    *changed.sources.values_mut().next().unwrap() += "\n";
    assert_eq!(install(changed), Need::Never);
}

/// 每个命令，每种权限都试一次。不能做的什么都没有做，也没有记账。
#[test]
fn a_device_does_only_what_it_was_given() {
    let l = Linked::new();
    // 界面本来就不能用的，或要走自己那条路的
    let not_here =
        "install check find_contracts types start_agent agent_request end_agent agent_workdirs
        inspect_app_file import_app";
    let not_here: Vec<_> = not_here.split_whitespace().collect();
    let before = l.last_record();
    let mut may = vec![];
    for (name, c) in commands() {
        for (device, rights) in PAIRED {
            if granted(rights, need(&c)) {
                may.push((name.clone(), device, c.clone()));
                continue;
            }
            let e = l.e.sys().execute_from(&device, c.clone()).unwrap_err();
            assert_eq!(e.code, NotGranted, "{name} {e}");
            // 什么都没有给的，路径那里就不行了
            let offered = rights == DeviceRights::None || !not_here.contains(&name.as_str());
            let want = if offered { NotGranted } else { Invalid };
            assert_eq!(l.refused(device, &c), want, "{name}");
        }
        let e = l.e.sys().execute_from(&STRANGER, c.clone()).unwrap_err();
        assert_eq!(e.code, UnknownDevice, "{name}");
        assert_eq!(l.refused(STRANGER, &c), UnknownDevice, "{name}");
    }
    assert_eq!(l.last_record(), before);
    assert_eq!(l.count("device_commands"), 0);
    assert!(may.len() > 150, "{}", may.len());
    for (name, device, c) in may {
        if let Err(e) = l.e.sys().execute_from(&device, c) {
            assert!(![NotGranted, UnknownDevice].contains(&e.code), "{name}");
        }
    }
}

/// 路径也各要各的；没有说的一律没有。大的内容只在有权限时才收。
#[test]
fn every_path_says_what_it_takes() {
    let l = Linked::new();
    let act = serde_json::to_value(tap("list")).unwrap();
    for (path, body, n, big) in [
        ("/api/status", Value::Null, Need::Operate, None),
        (
            "/api/command",
            json!({"command": "home"}),
            Need::Operate,
            None,
        ),
        (
            "/api/act",
            act.clone(),
            Need::Operate,
            Some(picking::MAX_BODY),
        ),
        ("/api/job", json!({"job": 9}), Need::Operate, None),
        (
            "/api/inspect",
            file(),
            Need::Approve,
            Some(app_file::MAX_FILE),
        ),
        (
            "/api/import",
            file(),
            Need::Approve,
            Some(app_file::MAX_FILE),
        ),
        (
            "/api/sample",
            json!({"sample": "todo"}),
            Need::Approve,
            None,
        ),
    ] {
        for (device, rights) in PAIRED {
            let (status, r) = l.ask(device, path, &body);
            assert_eq!(status, 200, "{path}");
            let refused = r["error"]["code"] == "not_granted";
            assert_eq!(refused, !granted(rights, n), "{path} {rights:?}：{r}");
            let most = l.web.accepts_from(&device, path);
            match big.filter(|_| granted(rights, n)) {
                Some(big) => assert_eq!(most, big, "{path}"),
                None => assert!(most <= 1 << 20, "{path} {rights:?}：{most}"),
            }
        }
        let (_, r) = l.ask(STRANGER, path, &body);
        assert_eq!(r["error"]["code"], "unknown_device", "{path}");
        assert!(l.web.accepts_from(&STRANGER, path) <= 1 << 20, "{path}");
    }
    for path in [
        "/",
        "/app.css",
        "/api/login",
        "/api/commands",
        "/api/command/",
        "",
    ] {
        assert_eq!(l.ask(LAPTOP, path, &Value::Null).0, 404, "{path}");
    }
    let huge = Value::from("a".repeat(2 << 20));
    assert_eq!(l.ask(LAPTOP, "/api/command", &huge).0, 413);
    // 那几个只收各自的内容，夹不进别的命令
    let home = json!({"command": "home"});
    for path in ["/api/act", "/api/import", "/api/inspect", "/api/sample"] {
        let (_, r) = l.ask(LAPTOP, path, &home);
        assert_eq!(r["error"]["code"], "invalid", "{path}");
    }
}

fn page_file(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/web/assets");
    fs::read_to_string(dir.join(name)).unwrap()
}

/// 网页里照着决定给不给按钮的两份单子（guest.js），和上面的一样。
#[test]
fn the_page_has_the_same_lists() {
    let js = page_file("guest.js");
    let words = |s: &str| -> Vec<String> { s.split_whitespace().map(String::from).collect() };
    for (name, want) in [("APPROVE", APPROVE), ("NEVER", NEVER)] {
        let (_, rest) = js.split_once(&format!("const {name} = new Set(`")).unwrap();
        assert_eq!(
            words(rest.split_once('`').unwrap().0),
            words(want),
            "{name}"
        );
    }
}

/// 用到了这些用户命令，却不在同一个文件里写 `needs` 或 `may` 的：为什么从别的设备点不到。
const COVERED: &[(&str, &str, &str)] = &[
    (
        "approvals.js",
        "add_rule dismiss",
        "和批准、重新运行在同一张卡片上，那里问了",
    ),
    (
        "apps.js",
        "confirm_permissions agree_and_enable discard_pending",
        "启用前的那一块，整块看 enable",
    ),
    (
        "auto.js",
        "remove_rule ask_instead end_whole_run set_optional revoke_port",
        "一个按钮按情况做其中一样，写的是 set_permission",
    ),
    ("contents.js", "check_delete_contents", "点了删除以后"),
    (
        "devices.js",
        "join_device pairing accept_pairing stop_pairing",
        "加一台那一页整页看 start_pairing",
    ),
    (
        "devices.js",
        "decline_introduced",
        "和同意在同一块，那里写的是 accept_introduced",
    ),
    (
        "giving.js",
        "giving stop_giving decline_secrets forget_given",
        "给和收的两页整页看 give_secrets、take_secrets，别处要先问到 giving 才有",
    ),
    (
        "inputs.js",
        "set_secret ports",
        "只在应用设置和待批准的表单里",
    ),
    ("mail.js", "mail_folders", "同上"),
    ("permissions.js", "check_provider", "点了选用以后"),
    ("resources.js", "set_model_price", "在模型配置的表单里"),
    (
        "saved.js",
        "export_app",
        "从别的设备打开时都没有：存不了文件",
    ),
    ("settings.js", "records", "同上"),
    ("share.js", "share_app", "同上"),
    ("settings.js", "set_llm_config", "那一页整页看 llm_config"),
    (
        "trial.js",
        "trial_progress run_trial use_trial cancel_trials list_models",
        "展开以后的，入口看 trial_info",
    ),
    ("uninstall.js", "check_uninstall", "点了卸载以后"),
    (
        "workbench.js",
        "discard_pending check_rollback",
        "点了换回以后，那里看 rollback",
    ),
];

/// 从别的设备打开时不能做的，页面要先说，不能点了才知道：每个文件里用到的这种命令，
/// 都写了 `needs: "…"`、`may("…")`，或在上面说了为什么不用。
#[test]
fn the_page_says_first_what_cannot_be_done() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/web/assets");
    let guarded: Vec<_> = [APPROVE, NEVER]
        .map(str::split_whitespace)
        .into_iter()
        .flatten()
        .collect();
    let covered = |file: &str, c: &str| {
        (COVERED.iter()).any(|(f, all, _)| *f == file && all.split_whitespace().any(|x| x == c))
    };
    let (mut silent, mut needless, mut seen) = (vec![], vec![], 0);
    for f in fs::read_dir(dir).unwrap() {
        let file = f.unwrap().file_name().into_string().unwrap();
        if !file.ends_with(".js") || file == "guest.js" {
            continue;
        }
        let js = page_file(&file);
        for c in &guarded {
            let has = |ways: &[&str]| ways.iter().any(|w| js.contains(&w.replace('X', c)));
            if !has(&[r#"run("X""#, r#"storing("X""#]) {
                continue;
            }
            seen += 1;
            // 最后一种：交给画按钮的函数
            let says = has(&[r#"needs: "X""#, r#"may("X")"#, r#", "X")"#]);
            match (says, covered(&file, c)) {
                (false, false) => silent.push(format!("{file}：{c}")),
                (true, true) => needless.push(format!("{file}：{c}")),
                _ => {}
            }
        }
    }
    assert!(silent.is_empty(), "没有说能不能做：{silent:#?}");
    assert!(needless.is_empty(), "写了，不用再列：{needless:#?}");
    assert!(seen > 50, "{seen}");
}

/// 只能操作的，点按钮引起的请求照样要批准：看得到，怎么答复都不行，换条路也不行。
#[test]
fn a_click_from_a_device_does_not_carry_the_approval() {
    let l = Linked::new();
    l.e.enable(app(1, json!({})));
    assert_eq!(l.refused(WATCH, &tap("list")), NotGranted);
    let r = std::thread::scope(|s| {
        let click = s.spawn(|| l.does(PHONE, &tap("list")));
        let p = wait_pending(&l.e);
        let Ok(Response::Approvals(seen)) = l.does(PHONE, &Command::Approvals {}) else {
            panic!()
        };
        assert_eq!((seen.len(), seen[0].id), (1, p.id));
        let mut whole = reply(&p, Once);
        let mut always = reply(&p, Once);
        if let (Command::Answer { whole_run, .. }, Command::Answer { always, .. }) =
            (&mut whole, &mut always)
        {
            *whole_run = true;
            *always = Some(Always {
                most: None,
                lasts: None,
                only_action: None,
            });
        }
        let fill = Command::FillOptional {
            id: p.id,
            digest: p.digest.clone(),
            values: Default::default(),
            secrets: [("token".to_string(), SecretValue("not-a-real-key".into()))].into(),
        };
        let mut answers = vec![whole, always, fill];
        answers.extend([Give, Once, No, Refuse].map(|x| reply(&p, x)));
        for c in &answers {
            assert_eq!(l.refused(PHONE, c), NotGranted, "{c:?}");
            // 夹在界面操作里
            let c = serde_json::to_value(c).unwrap();
            assert_eq!(l.done(PHONE, "/api/act", &c).unwrap_err().code, Invalid);
        }
        assert_eq!(pending(&l.e)[0].id, p.id, "还在等");
        assert_eq!(group(&l.e, "look").choice, None);
        l.does(LAPTOP, &reply(&p, Give)).unwrap();
        click.join().unwrap().unwrap()
    });
    let Response::Triggered(d) = r else { panic!() };
    assert_eq!(says(&d), "ok");
    assert_eq!(group(&l.e, "look").choice, Some(OptionalChoice::Given));
    // 谁点的、谁答复的，都看得出
    let d = l.e.detail(d.entry.run_id.unwrap());
    assert_eq!(on(&d.entry.device), Some((PHONE, "我的手机", false)));
    let asked = &d.operations[0];
    assert_eq!(on(&asked.answered_on), Some((LAPTOP, "电脑", false)));

    // 给过的，在哪台设备上点都算用户刚点的
    let Ok(Response::Triggered(d)) = l.does(PHONE, &tap("list")) else {
        panic!()
    };
    assert_eq!(says(&d), "ok");
    assert_eq!(
        l.e.detail(d.entry.run_id.unwrap()).operations[0].answered_on,
        None
    );
}

fn on(d: &Option<OnDevice>) -> Option<(DeviceKey, &str, bool)> {
    d.as_ref().map(|d| (d.key, d.name.as_str(), d.removed))
}

/// 邮箱的授权码从哪台设备都读不出来：加、换、试，邮箱那边把它说回来，再把能做的都做一遍，
/// 回复里都没有。只能操作的只看得到加过哪些。
#[test]
fn a_mail_code_never_reaches_another_device() {
    let mail = FakeMail::start();
    let l = Linked::with(|o| o.mail.test_server = Some(mail.addr));
    let wrong = "wrong-code-5678";
    let address = || USER.to_string();
    let set = |host: &str, code: Option<&str>| Command::SetMailAccount {
        account: MailSettings {
            address: address(),
            host: Some(host.into()),
            port: None,
            user: None,
        },
        code: code.map(|c| SecretValue(c.into())),
    };
    let ask = |from: DeviceKey, c: &Command| {
        let mut body = serde_json::to_value(c).unwrap();
        let mut path = "/api/command";
        loop {
            let (_, r) = l.ask(from, path, &body);
            let said = r.to_string();
            assert!(!said.contains(CODE) && !said.contains(wrong), "{c:?}");
            let Some(job) = r["running"].as_u64() else {
                return r;
            };
            (path, body) = ("/api/job", json!({ "job": job }));
        }
    };
    let good = |c: &Command| {
        let r = ask(LAPTOP, c);
        assert!(r.get("ok").is_some(), "{c:?} {r}");
        r["ok"].to_string()
    };
    let bad = |c: &Command| {
        let r = ask(LAPTOP, c);
        assert!(r.get("error").is_some(), "{c:?} {r}");
        r["error"].to_string()
    };
    // 登录时把收到的授权码原样说回来
    let echo = |code: &str| {
        let line = format!("* BYE you sent {code}\r\n").into_bytes();
        mail.change(|s| {
            s.tricks = Some(Arc::new(move |c| {
                (!c.starts_with("CAPABILITY")).then(|| Trick::SayAndCut(line.clone()))
            }))
        });
    };
    let (host, attempt) = (
        "imap.example.com",
        Command::TryMailAccount { address: address() },
    );
    let folders = Command::MailFolders { address: address() };

    echo(wrong);
    assert!(bad(&set(host, Some(wrong))).contains("you sent"));
    mail.change(|s| s.tricks = None);
    bad(&set(host, Some(wrong)));
    good(&set(host, Some(CODE)));
    good(&attempt);
    assert!(good(&folders).contains("INBOX"));
    // 换到别的服务器，不重新填就不发
    mail.heard();
    bad(&set("imap.evil.example", None));
    assert_eq!(mail.heard(), [""; 0]);
    echo(CODE);
    assert!(bad(&attempt).contains("you sent"));
    bad(&folders);
    mail.change(|s| s.tricks = None);

    // 只能操作的，碰都碰不到邮箱那边
    mail.heard();
    let sensitive = Command::SetMailSensitive {
        app: "a".into(),
        on: true,
    };
    let remove = Command::RemoveMailAccount { address: address() };
    let all = [set(host, Some(CODE)), attempt, folders, sensitive, remove];
    for c in &all {
        assert_eq!(l.refused(PHONE, c), NotGranted, "{c:?}");
    }
    assert_eq!(mail.heard(), [""; 0]);
    for from in [PHONE, LAPTOP] {
        let seen = ask(from, &Command::MailAccounts {}).to_string();
        assert!(seen.contains(USER), "{seen}");
        for (_, c) in commands() {
            ask(from, &c);
        }
        let (status, r) = l.ask(from, "/api/status", &json!({}));
        assert!(status == 200 && !r.to_string().contains(CODE), "{r}");
    }
    // 还在，上面不是因为已经没有了
    good(&all[1]);
    good(&all[4]);
}

/// 装和启用的每一步都要能批准：附带的、应用文件、分步的、一步的。
#[test]
fn a_device_that_only_operates_cannot_install_or_enable() {
    let l = Linked::new();
    let sample = json!({"sample": "todo"});
    for (path, body) in [("/api/sample", &sample), ("/api/import", &file())] {
        assert_eq!(l.done(PHONE, path, body).unwrap_err().code, NotGranted);
    }
    let Response::Apps(none) = l.e.run(Command::Apps {}) else {
        panic!()
    };
    assert!(none.is_empty());

    l.e.install(app(1, json!({})));
    l.e.install(ui_package("notes", json!({"state": true}), NOTES));
    let digest = l.e.permissions("opt").digest;
    let seen = l.e.permissions("notes").one_step.unwrap();
    let (opt, notes) = (|| "opt".to_string(), || "notes".to_string());
    let confirm = Command::ConfirmPermissions {
        app: opt(),
        digest: digest.clone(),
    };
    let agree = Command::AgreeAndEnable {
        app: notes(),
        seen: seen.clone(),
    };
    let preview = Command::Preview { app: opt() };
    for c in [
        &confirm,
        &preview,
        &agree,
        &Command::EnableTogether { app: notes(), seen },
        &Command::Enable { app: opt() },
        &Command::Enable { app: notes() },
        &Command::Rollback {
            app: notes(),
            version: 1,
        },
        &Command::SetOptional {
            app: opt(),
            name: "look".into(),
            refuse: false,
        },
    ] {
        assert_eq!(l.refused(PHONE, c), NotGranted, "{c:?}");
    }
    assert!(l.e.app("opt").active.is_none() && l.e.app("notes").active.is_none());
    // 在这一台上看过权限、预演好了，最后一步也还是要能批准
    l.e.confirm_permissions("opt");
    let plan = l.e.preview("opt");
    let go = Command::ConfirmPlan { plan: plan.id };
    assert_eq!(l.refused(PHONE, &go), NotGranted);
    assert!(l.e.app("opt").active.is_none());

    // 能替它批准的，和在这一台上做一样
    for c in [&agree, &go] {
        l.does(LAPTOP, c).unwrap();
    }
    assert!(l.e.app("opt").active.is_some() && l.e.app("notes").active.is_some());
    let Response::Installed(_) = l.done(LAPTOP, "/api/sample", &sample).unwrap() else {
        panic!()
    };
    assert_eq!(l.e.app("todo").active, None, "装上了，还没有启用");
}

/// 移除、收回权限马上有效，正在做的也拿不到结果。
#[test]
fn a_removed_device_is_out_at_once() {
    let l = Linked::new();
    l.e.enable(app(1, json!({})));
    std::thread::scope(|s| {
        let click = s.spawn(|| l.does(PHONE, &tap("list")));
        let p = wait_pending(&l.e);
        let Response::Devices(left) = l.e.run(Command::RemoveDevice { device: PHONE }) else {
            panic!()
        };
        assert!(left.devices.iter().all(|d| d.device.key != PHONE) && left.devices.len() == 2);
        assert_eq!(click.join().unwrap().unwrap_err().code, UnknownDevice);
        // 它引起的那个请求还在等，由这一台决定
        assert_eq!(pending(&l.e)[0].id, p.id);
        l.e.run(reply(&p, No));
    });
    assert!(!l.web.knows(&PHONE) && l.web.knows(&LAPTOP) && l.web.knows(&WATCH));
    assert_eq!(l.refused(PHONE, &Command::Home {}), UnknownDevice);
    let status = l.ask(PHONE, "/api/status", &Value::Null).1;
    assert_eq!(status["error"]["code"], "unknown_device");
    for c in [
        Command::RemoveDevice { device: PHONE },
        Command::RenameDevice {
            device: PHONE,
            name: "回来".into(),
        },
        Command::SetDeviceRights {
            device: PHONE,
            rights: DeviceRights::Approve,
        },
    ] {
        assert_eq!(l.e.fail(c).code, CommandErrorCode::NotFound);
    }

    let approve = Command::Disable { app: "opt".into() };
    l.set_rights(LAPTOP, DeviceRights::Operate);
    assert_eq!(l.refused(LAPTOP, &approve), NotGranted);
    l.does(LAPTOP, &Command::Home {}).unwrap();
    l.set_rights(LAPTOP, DeviceRights::None);
    assert_eq!(l.refused(LAPTOP, &Command::Home {}), NotGranted);
    l.set_rights(LAPTOP, DeviceRights::Approve);
    l.does(LAPTOP, &approve).unwrap();
}

/// 移除、收回权限时，它开着的流马上断开，不等下一问；多给权限、改名字不断。
#[test]
fn its_open_streams_end_at_once() {
    let l = Linked::new();
    let core = l.e.sys().core();
    let (here, phone) = (identity(), identity());
    core.add_device(new(phone.key(), "真的手机", DeviceRights::Operate))
        .unwrap();
    // 它连过来一条，这一台也连过去一条
    let open = || {
        let (x, y) = UnixStream::pair().unwrap();
        let (me, to) = (here.clone(), here.key());
        let far = std::thread::spawn(move || secure::accept(y, &me, SOON).unwrap());
        let its = secure::connect(x, &phone, to, SOON).unwrap();
        (its, far.join().unwrap())
    };
    let alive = |its: &mut Secure, ours: &mut Secure| {
        let sent = its.writing.write_all(b"x");
        let got = ours.reading.read_exact(&mut [0]);
        sent.is_ok() && got.is_ok()
    };
    let (mut a, mut a2) = open();
    let (mut b, mut b2) = open();
    l.e.sys().streams().add(&a2, Way::In);
    l.e.sys().streams().add(&b2, Way::Out);
    l.set_rights(phone.key(), DeviceRights::Approve);
    l.e.run(Command::RenameDevice {
        device: phone.key(),
        name: "新名字".into(),
    });
    assert!(alive(&mut a, &mut a2) && alive(&mut b, &mut b2));
    l.set_rights(phone.key(), DeviceRights::Operate);
    assert!(!alive(&mut a, &mut a2) && alive(&mut b, &mut b2));
    // 移除别的不碍事
    l.e.run(Command::RemoveDevice { device: PHONE });
    assert!(alive(&mut b, &mut b2));
    l.e.run(Command::RemoveDevice {
        device: phone.key(),
    });
    assert!(!alive(&mut b, &mut b2));
}

// ---------- 名字 ----------

#[test]
fn names_can_be_told_apart() {
    let l = Linked::new();
    let core = l.e.sys().core();
    let rename = |name: &str| {
        let c = Command::RenameDevice {
            device: PHONE,
            name: name.into(),
        };
        l.e.sys().execute(c).map(|_| l.device(PHONE).name)
    };
    let long = "长".repeat(40);
    for (name, kept) in [
        ("  小明的 手机 ", "小明的 手机"),
        // 只换了大小写，和自己不算重名
        ("Phone", "Phone"),
        ("PHONE", "PHONE"),
        (
            "👨\u{200d}👩\u{200d}👧 的平板",
            "👨\u{200d}👩\u{200d}👧 的平板",
        ),
        ("<b>手机</b>", "<b>手机</b>"),
        (&long, &long),
    ] {
        assert_eq!(rename(name).unwrap(), kept);
    }
    let too_long = format!("{long}长");
    for (bad, why) in [
        ("", "起个名字"),
        (" \u{3000} ", "起个名字"),
        ("\u{200b}\u{feff}", "起个名字"),
        ("手\n机", "控制字符"),
        ("手\u{202e}机", "控制字符"),
        (&too_long, "太长"),
        // 看着一样的也算
        ("电脑", "已经有一台"),
        ("电\u{2060}脑", "控制字符"),
        (" 手表 ", "已经有一台"),
    ] {
        let e = rename(bad).unwrap_err();
        assert!(e.code == Invalid && e.message.contains(why), "{bad:?}：{e}");
    }
    core.rename_device(&PHONE, "ABC").unwrap();
    let e = core.rename_device(&WATCH, "ａｂｃ").unwrap_err();
    assert!(e.message.contains("已经有一台"), "{e}");
    assert_eq!(l.device(PHONE).name, "ABC");

    // 配对时先填上的：对方自己报的不可信，只留看得见的，重名的加上数
    let suggest = |said: &str| {
        core.suggest_device_name(&STRANGER, said, DeviceKind::Server)
            .unwrap()
    };
    assert_eq!(suggest("\u{202e}Pixel\n 9\u{0} "), "Pixel 9");
    assert_eq!(suggest("abc"), "abc 2");
    assert_eq!(suggest(" \u{200b}"), "服务器");
    assert!(suggest(&"长".repeat(10_000)).chars().count() <= 40);
    let named = |name: &str, said: &str| {
        let d = NewDevice {
            said: said.into(),
            ..new(STRANGER, name, DeviceRights::None)
        };
        core.add_device(d)
    };
    assert_eq!(named("电脑", "").unwrap_err().code, Invalid);
    let d = named("书房的", &format!("\u{202e}{}", "好".repeat(500))).unwrap();
    assert_eq!(d.said, "好".repeat(40));
    assert_eq!(l.device(STRANGER), d);
}

#[test]
fn a_device_pairs_again_and_there_is_a_limit() {
    let l = Linked::with(|o| o.limits.devices = 3);
    let core = l.e.sys().core();
    let e = (core.add_device(new(STRANGER, "第四台", DeviceRights::None))).unwrap_err();
    assert!(e.code == NotReady && e.message.contains("3 台"), "{e}");
    // 已经认得的：换成这次说的
    let again = NewDevice {
        kind: DeviceKind::Server,
        mine: false,
        ..new(PHONE, "机房的", DeviceRights::None)
    };
    l.e.clock.fetch_add(5, Ordering::SeqCst);
    let d = core.add_device(again).unwrap();
    assert_eq!(l.device(PHONE), d);
    assert_eq!(
        (d.name.as_str(), d.kind, d.mine),
        ("机房的", DeviceKind::Server, false)
    );
    assert_eq!((d.rights, d.paired), (DeviceRights::None, T0 + 5));
    assert_eq!(l.refused(PHONE, &Command::Home {}), NotGranted);
    // 移除了就空出来；没有记录提到它，什么都不留
    core.remove_device(&PHONE).unwrap();
    assert_eq!(l.count("devices"), 2);
    core.add_device(new(STRANGER, "第四台", DeviceRights::None))
        .unwrap();
}

/// 最后一次在线：它来过就算，不用每次都写。
#[test]
fn remembers_when_a_device_was_last_here() {
    let l = Linked::new();
    let seen = |ms: i64| {
        l.e.clock.store(ms, Ordering::SeqCst);
        l.web.knows(&WATCH);
        l.device(WATCH).seen
    };
    assert_eq!(seen(T0 + 59_000), T0);
    assert_eq!(seen(T0 + 60_000), T0 + 60_000);
    // 系统时间往回改过
    assert_eq!(seen(T0 - 60_000), T0 - 60_000);
    // 没有权限的请求也说明它在线
    l.e.clock.store(T0 + 90_000, Ordering::SeqCst);
    assert_eq!(l.refused(WATCH, &Command::Home {}), NotGranted);
    assert_eq!(l.device(WATCH).seen, T0 + 90_000);
}

// ---------- 账本 ----------

fn entry(t: &[TimelineEntry], run: i64) -> &TimelineEntry {
    t.iter().find(|x| x.run_id == Some(run)).unwrap()
}

#[test]
fn the_ledger_tells_which_device() {
    let l = Linked::new();
    mover(&l.e, "mv");
    ask_rule(&l.e, ASK_USER, "");
    l.e.file("a", "a");
    let trigger = Command::Trigger { app: "mv".into() };
    let asked = |from: DeviceKey, answers: &dyn Fn(Command, Command)| {
        std::thread::scope(|s| {
            let t = s.spawn(|| l.does(from, &trigger));
            let p = wait_pending(&l.e);
            let mut stale = answer(&p, true);
            if let Command::Answer { digest, .. } = &mut stale {
                *digest = "0".repeat(64);
            }
            answers(stale, answer(&p, true));
            match t.join().unwrap().unwrap() {
                Response::Triggered(d) => d.entry.run_id.unwrap(),
                r => panic!("{r:?}"),
            }
        })
    };
    // 手机上运行，电脑上答复
    let run = asked(PHONE, &|_, yes| drop(l.does(LAPTOP, &yes).unwrap()));
    // 电脑上运行，电脑上答复没有成功，在这一台上答复的
    l.e.undo(run);
    l.e.file("a", "a");
    let second = asked(LAPTOP, &|stale, yes| {
        assert_eq!(l.refused(LAPTOP, &stale), CommandErrorCode::Stale);
        l.e.run(yes);
    });
    let on_op = |run: i64| {
        let d = l.e.detail(run);
        let o = d.operations.iter().find(|o| o.capability == "fs.move");
        on(&o.unwrap().answered_on).map(|(k, n, _)| (k, n.to_string()))
    };
    assert_eq!(on_op(run), Some((LAPTOP, "电脑".into())));
    assert_eq!(on_op(second), None);
    let t = l.e.timeline();
    assert_eq!(on(&entry(&t, run).device), Some((PHONE, "我的手机", false)));
    assert_eq!(on(&entry(&t, second).device), Some((LAPTOP, "电脑", false)));
    // 在手机上撤销的
    let Ok(Response::Executed(undone)) = l.does(PHONE, &Command::UndoRun { run: second }) else {
        panic!()
    };
    let t = l.e.timeline();
    assert_eq!(on(&entry(&t, undone.run_id).device).unwrap().0, PHONE);
    let own = t.iter().filter(|x| x.device.is_none()).count();
    assert_eq!(own, t.len() - 3, "在这一台上做的不写：{t:#?}");

    // 导出的历史里，每条用户命令写着是哪一台；没有写的就是这一台
    let commands = l.e.records(RecordType::Command);
    let from: Vec<_> = (commands.iter())
        .filter_map(|r| Some((r.body["command"].as_str()?, r.device.as_ref()?.key)))
        .collect();
    let want = [
        ("trigger", PHONE),
        ("answer", LAPTOP),
        ("trigger", LAPTOP),
        ("answer", LAPTOP),
        ("undo_run", PHONE),
    ];
    assert_eq!(from, want);
    assert!(
        l.e.records(RecordType::RunStart)
            .iter()
            .all(|r| r.device.is_none())
    );

    // 改了名字，旧的也写新的；移除了写明，名字留着
    l.e.run(Command::RenameDevice {
        device: PHONE,
        name: "旧手机".into(),
    });
    for device in [PHONE, LAPTOP] {
        l.e.run(Command::RemoveDevice { device });
    }
    let t = l.e.timeline();
    assert_eq!(on(&entry(&t, run).device), Some((PHONE, "旧手机", true)));
    // 重新配对，又对得上
    let core = l.e.sys().core();
    core.add_device(new(PHONE, "又是它", DeviceRights::None))
        .unwrap();
    let t = l.e.timeline();
    assert_eq!(on(&entry(&t, run).device), Some((PHONE, "又是它", false)));

    // 历史删了，移除了的也不再留名字
    assert_eq!(l.count("devices"), 3);
    l.e.run(Command::DeleteHistory { before: T0 + 1 });
    assert_eq!((l.count("device_commands"), l.count("devices")), (0, 2));
}

/// 没有变化的几次合成一行时，不同设备上的不合在一起。
#[test]
fn quiet_runs_of_different_devices_stay_apart() {
    let l = Linked::new();
    l.e.enable(package("q", 1, json!({}), &actor("")));
    let run = Command::Trigger { app: "q".into() };
    for from in [Some(PHONE), Some(PHONE), None, None, Some(LAPTOP)] {
        match from {
            Some(d) => drop(l.does(d, &run).unwrap()),
            None => drop(l.e.run(run.clone())),
        }
    }
    let t = l.e.timeline();
    let lines: Vec<_> = (t.iter())
        .filter(|x| matches!(x.kind, EntryKind::Run))
        .map(|x| (x.device.as_ref().map(|d| d.key), x.merged))
        .collect();
    assert_eq!(lines, [(Some(LAPTOP), 1), (None, 2), (Some(PHONE), 2)]);
}
