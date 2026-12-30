use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::{
    keyring::{Trouble, tests::Fake},
    secrets::{SecretInfo, SecretPlace, SecretStore, SecretValue},
};

const KEY: &str = "sk-test/ABCdef+123456";
const ENCODED: &str = "sk-test%2FABCdef%2B123456";

fn set(e: &Env, id: Option<&str>, send_to: &str, value: Option<&str>) -> Command {
    let _ = e;
    Command::SetSecret {
        id: id.map(Into::into),
        title: "测试".into(),
        send_to: send_to.into(),
        value: value.map(|v| SecretValue(v.into())),
        address: false,
    }
}

fn save(e: &Env, send_to: &str, value: &str) -> String {
    match e.run(set(e, None, send_to, Some(value))) {
        Response::Secret(s) => s.id,
        r => panic!("{r:?}"),
    }
}

fn all(e: &Env) -> Vec<SecretInfo> {
    match e.run(Command::Secrets {}) {
        Response::Secrets(s) => s,
        r => panic!("{r:?}"),
    }
}

fn settings(app: &str, value: &str) -> Command {
    Command::SetSettings {
        app: app.into(),
        values: [("key".to_string(), value.to_string())].into(),
    }
}

/// 有一项密钥设置的应用；`how` 是 `send_as`。
fn app(id: &str, version: u32, how: Value, body: &str) -> Package {
    package(
        id,
        version,
        json!({
            "settings": {"key": {
                "title": "接口密钥", "type": "secret", "required": true,
                "send_to": "a.example.com", "send_as": how
            }},
            "permissions": {"net.get": ["*.example.com", "evil.test"]}
        }),
        &actor(body),
    )
}

/// 装好、选好密钥、启用并运行一次，返回应用说的话。
fn run_with_key(e: &Env, id: &str, how: Value, body: &str) -> String {
    let secret = save(e, "a.example.com", KEY);
    e.install(app(id, 1, how, body));
    e.run(settings(id, &secret));
    e.finish_pending(id);
    let d = e.trigger(id);
    says(&d).to_string()
}

/// 除了 secrets.json，数据目录里哪里都没有密钥；导出的账本里也没有。
fn assert_not_leaked(e: &Env) {
    let Response::Records(r) = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    }) else {
        panic!()
    };
    let text = serde_json::to_string(&r).unwrap();
    assert!(
        !text.contains(KEY) && !text.contains(ENCODED),
        "账本里有密钥"
    );
    let mut seen = 0;
    for f in fs::read_dir(e.root.path().join("data")).unwrap() {
        let f = f.unwrap();
        if f.file_name() == "secrets.json" || !f.file_type().unwrap().is_file() {
            continue;
        }
        seen += 1;
        let bytes = fs::read(f.path()).unwrap();
        for k in [KEY, ENCODED] {
            let found = bytes.windows(k.len()).any(|w| w == k.as_bytes());
            assert!(!found, "{:?} 里有密钥", f.file_name());
        }
    }
    assert!(seen > 0);
}

fn online(s: &Site) -> Env {
    Env::with(|o| o.net.test_server = Some(s.addr))
}

#[test]
fn a_key_goes_only_into_the_request() {
    let s = site();
    let e = online(&s);
    // 对方把收到的原样送回来
    s.pages.lock().unwrap().insert(
        "/me".into(),
        html(&format!("你的密钥是 {KEY}，网址里是 {ENCODED}")),
    );
    let said = run_with_key(
        &e,
        "header",
        json!({"header": "Authorization", "prefix": "Bearer "}),
        r#"const r = await net.get({ url: "http://a.example.com/me", secret: context.settings.key });
           return r.body + "|" + context.settings.key;"#,
    );
    assert_eq!(said, "你的密钥是 （密钥），网址里是 （密钥）|a-example-com");
    let raw = s.raw.lock().unwrap().join("\n").to_lowercase();
    let want = format!("authorization: bearer {}", KEY.to_lowercase());
    assert!(raw.contains(&want), "{raw}");
    assert_not_leaked(&e);
    let file = e.root.path().join("data/secrets.json");
    let mode = file.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(fs::read_to_string(file).unwrap().contains("sk-test"));
    let info = all(&e);
    assert_eq!(info[0].used_by, ["header"]);
    assert!(!info[0].missing);
}

#[test]
fn redirects_do_not_carry_the_key_away() {
    let s = site();
    let e = online(&s);
    {
        let mut p = s.pages.lock().unwrap();
        p.insert("/same".into(), redirect("/ok"));
        p.insert("/ok".into(), html("好"));
        p.insert("/away".into(), redirect("http://b.example.com/ok"));
        let steal = |k: &str| redirect(&format!("http://evil.test/ok?k={k}"));
        p.insert("/steal".into(), steal(KEY));
        p.insert("/steal2".into(), steal(ENCODED));
    }
    let said = run_with_key(
        &e,
        "query",
        json!({"query": "appid"}),
        r#"const out = [];
           for (const p of ["ok?q=1", "same", "away", "steal", "steal2", "ok?appid=mine", "none"])
             try {
               const r = await net.get({ url: "http://a.example.com/" + p, secret: context.settings.key });
               out.push(r.status + r.body + r.url);
             } catch (e) { out.push((e as RequestError).code + (e as RequestError).message); }
           return out.join("\n");"#,
    );
    let said: Vec<_> = said.split('\n').collect();
    assert_eq!(
        said,
        [
            "200好http://a.example.com/ok?q=1",
            "200好http://a.example.com/ok",
            "200好http://b.example.com/ok",
            "networka.example.com 想在重定向里带上密钥，没有跟随",
            "networka.example.com 想在重定向里带上密钥，没有跟随",
            "invalid_args网址里不要写参数 appid，系统会把密钥放进去",
            "404http://a.example.com/none",
        ]
    );
    let hits = s.hits.lock().unwrap();
    assert!(
        hits.contains(&format!("a.example.com/ok?q=1&appid={ENCODED}")),
        "{hits:?}"
    );
    // 同一个网站的重定向仍然带上
    assert!(
        hits.contains(&format!("a.example.com/ok?appid={ENCODED}")),
        "{hits:?}"
    );
    assert!(hits.contains(&"b.example.com/ok".to_string()), "{hits:?}");
    assert!(!hits.iter().any(|h| h.starts_with("evil")), "{hits:?}");
    drop(hits);
    assert_not_leaked(&e);
}

#[test]
fn a_header_key_is_dropped_on_another_site() {
    let s = site();
    let e = online(&s);
    s.pages
        .lock()
        .unwrap()
        .insert("/away".into(), redirect("http://b.example.com/ok"));
    run_with_key(
        &e,
        "header",
        json!({"header": "X-Api-Key"}),
        r#"await net.get({ url: "http://a.example.com/away", secret: context.settings.key }); return "好";"#,
    );
    for r in s.raw.lock().unwrap().iter() {
        let to_a = r.to_lowercase().contains("host: a.example.com");
        assert_eq!(r.contains(KEY), to_a, "{r}");
    }
    assert_eq!(s.raw.lock().unwrap().len(), 4, "预演和运行各两次");
}

#[test]
fn only_the_chosen_key_and_its_site() {
    let s = site();
    let e = online(&s);
    s.pages.lock().unwrap().insert("/ok".into(), html("好"));
    let other = save(&e, "b.example.com", "another-key-123");
    let said = run_with_key(
        &e,
        "app",
        json!({"query": "k"}),
        &format!(
            r#"const out = [];
           const tries: [string, string][] = [["a", context.settings.key!], ["b", context.settings.key!],
             ["b", {other:?}], ["a", {KEY:?}], ["a", "none"]];
           for (const [site, secret] of tries)
             try {{ out.push((await net.get({{ url: `http://${{site}}.example.com/ok`, secret }})).body); }}
             catch (e) {{ out.push((e as RequestError).code); }}
           return out.join();"#
        ),
    );
    assert_eq!(said, "好,denied,denied,denied,denied");
    let hits = s.hits.lock().unwrap();
    assert!(
        hits.iter().all(|h| h.starts_with("a.example.com/ok?k=")),
        "{hits:?}"
    );
    drop(hits);

    // 换值不用重新确认；删掉之后请求失败
    let id = all(&e)[0].id.clone();
    e.run(set(
        &e,
        Some(&id),
        "a.example.com",
        Some("new-value-123456"),
    ));
    e.trigger("app");
    assert!(
        s.hits
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .contains("new-value-123456")
    );
    assert!(e.app("app").next_step.is_none());
    e.run(Command::RemoveSecret { id });
    assert!(says(&e.trigger("app")).starts_with("denied"));
    let kept = fs::read_to_string(e.root.path().join("data/secrets.json")).unwrap();
    assert!(!kept.contains("new-value"), "删除时连值一起删");
}

#[test]
fn choosing_a_key_needs_confirmation() {
    let e = Env::new();
    let a = save(&e, "a.example.com", KEY);
    let a2 = save(&e, "https://a.example.com/v1", "second-key-1234");
    let b = save(&e, "b.example.com", "third-key-12345");
    assert_eq!(
        (a.as_str(), a2.as_str()),
        ("a-example-com", "a-example-com-2")
    );
    e.install(app("app", 1, json!({"query": "k"}), "return 1;"));
    assert_eq!(e.app("app").next_step, Some(NextStep::FillSettings));
    // 把密钥本身填进了设置：拒绝，而且不记账
    for wrong in [KEY, "looks-like-a-name-123"] {
        let err = e.fail(settings("app", wrong));
        assert_eq!(err.code, CommandErrorCode::Invalid);
        let r = serde_json::to_string(&e.records(RecordType::Command)).unwrap();
        assert!(!r.contains(wrong), "{r}");
    }
    let err = e.fail(settings("app", &b));
    assert!(err.message.contains("只能发给 b.example.com"), "{err}");
    e.run(settings("app", &a));
    let review = |e: &Env| match e.run(Command::Permissions {
        app: "app".into(),
        active: false,
    }) {
        Response::Permissions(r) => r,
        r => panic!("{r:?}"),
    };
    let line =
        "secret（使用密钥，但看不到密钥本身）：测试（a-example-com），只能发给 a.example.com";
    assert!(
        review(&e).permissions.contains(&line.to_string()),
        "{:?}",
        review(&e)
    );
    assert!(review(&e).risks.is_empty(), "{:?}", review(&e).risks);
    e.finish_pending("app");
    // 换成另一条要重新确认
    e.run(settings("app", &a2));
    assert!(review(&e).needs_confirmation);
    // 选的那条没了，就当没填
    e.run(Command::RemoveSecret { id: a2 });
    assert_eq!(e.app("app").next_step, Some(NextStep::FillSettings));
    assert_not_leaked(&e);
}

#[test]
fn bad_secrets_and_manifests_are_rejected() {
    let e = Env::new();
    for (site, value) in [
        ("", KEY),
        ("https://u:p@a.example.com", KEY),
        ("a.example.com", "short"),
        ("a.example.com", "has space in it"),
        ("a.example.com", "换成中文的密钥"),
    ] {
        let err = e.fail(set(&e, None, site, Some(value)));
        assert_eq!(err.code, CommandErrorCode::Invalid, "{site} {value}");
    }
    e.fail(set(&e, None, "a.example.com", None));
    e.fail(set(&e, Some("none"), "a.example.com", Some(KEY)));
    let id = save(&e, "a.example.com", KEY);
    // 只改名称可以；换网站不行，填了新值也不行
    e.run(set(&e, Some(&id), "a.example.com", None));
    let before = (stored(&e), all(&e));
    for value in [None, Some("new-value-123456")] {
        let err = e.fail(set(&e, Some(&id), "evil.test", value));
        assert_eq!(err.code, CommandErrorCode::Invalid);
        assert!(err.message.contains("新建"), "{err}");
    }
    assert_eq!((stored(&e), all(&e)), before);

    let setting = |v: Value| {
        let mut p = app("app", 1, json!({"query": "k"}), "return 1;");
        p.manifest.settings = serde_json::from_value(json!({"key": v})).unwrap();
        p.manifest.validate()
    };
    let q = json!({"query": "k"});
    for (v, want) in [
        (
            json!({"title": "x", "type": "secret"}),
            "要写 send_to 和 send_as",
        ),
        (
            json!({"title": "x", "type": "secret", "send_to": "*.example.com", "send_as": q}),
            "一个域名",
        ),
        (
            json!({"title": "x", "type": "secret", "send_to": "a.example.com:8080", "send_as": q}),
            "一个域名",
        ),
        (
            json!({"title": "x", "type": "secret", "send_to": "$(id).example.com", "send_as": q}),
            "一个域名",
        ),
        (
            json!({"title": "x", "type": "secret", "send_to": "a.example.com", "send_as": {"header": "Host"}}),
            "不能用来放密钥",
        ),
        (
            json!({"title": "x", "type": "secret", "send_to": "a.example.com", "send_as": q, "default": "abc"}),
            "不能写默认值",
        ),
        (json!({"title": "x", "send_to": "a.example.com"}), "只用于"),
    ] {
        let err = setting(v.clone()).unwrap_err();
        assert!(err.contains(want), "{v}：{err}");
    }
    let mut p = app("app", 1, q, "return 1;");
    p.manifest.permissions = serde_json::from_value(json!({"secret": true})).unwrap();
    assert!(
        p.manifest
            .validate()
            .unwrap_err()
            .contains("不用写权限 secret")
    );
    assert_not_leaked(&e);
}

// ---------- 系统的钥匙串（都是假的） ----------

fn with_keyring(f: &Arc<Fake>, first: bool) -> Env {
    let f = f.clone();
    Env::with(move |o| {
        o.keyring = f;
        o.keyring_first = first;
    })
}

fn stored(e: &Env) -> String {
    fs::read_to_string(e.root.path().join("data/secrets.json")).unwrap()
}

fn store(e: &Env, c: Command) -> SecretStore {
    match e.run(c) {
        Response::SecretStore(s) => s,
        r => panic!("{r:?}"),
    }
}

fn place(e: &Env) -> Option<SecretPlace> {
    store(e, Command::SecretStore {}).place
}

fn open(e: &Env, id: &str) -> Result<String, String> {
    let core = e.sys().core();
    core.credential(id, "a.example.com")
        .map(|v| v.0)
        .map_err(|e| e.message)
}

fn to(to: SecretPlace, leave_locked: bool) -> Command {
    Command::MoveSecrets { to, leave_locked }
}

fn silent() -> Trouble {
    Trouble::Failed("没有回应".into())
}

fn locked() -> Trouble {
    Trouble::Refused("钥匙串锁着".into())
}

#[test]
fn values_are_sealed_with_a_key_from_the_keyring() {
    let f = Arc::new(Fake::default());
    let mut e = with_keyring(&f, true);
    assert_eq!(place(&e), None);
    let id = save(&e, "a.example.com", KEY);
    let other = save(&e, "a.example.com", "second-key-1234");
    assert_eq!(place(&e), Some(SecretPlace::Keyring));
    assert_eq!(f.items.lock().unwrap().len(), 1, "只放一把主密钥");
    assert!(!stored(&e).contains("sk-test") && !stored(&e).contains("second-key"));
    assert_not_leaked(&e);
    // 主密钥也不在数据目录里
    let master = crate::builtin::changes::hex(f.items.lock().unwrap().values().next().unwrap());
    assert!(!stored(&e).contains(&master));
    e.restart();
    assert_eq!(open(&e, &id).unwrap(), KEY);
    assert_eq!(open(&e, &other).unwrap(), "second-key-1234");
    // 调换两条，都解不开
    let mut v: Value = serde_json::from_str(&stored(&e)).unwrap();
    let (a, b) = (v["values"][&id].take(), v["values"][&other].take());
    v["values"][&id] = b;
    v["values"][&other] = a;
    fs::write(e.root.path().join("data/secrets.json"), v.to_string()).unwrap();
    assert!(open(&e, &id).unwrap_err().contains("对不上"));
}

#[test]
fn without_a_keyring_the_reason_is_shown() {
    let f = Arc::new(Fake::default());
    *f.trouble.lock().unwrap() = Some(Trouble::Missing("没有登录桌面".into()));
    let e = with_keyring(&f, true);
    // 存成了明文，当场就说，不用去别处看
    let Response::Secret(s) = e.run(set(&e, None, "a.example.com", Some(KEY))) else {
        panic!()
    };
    let (id, notice) = (s.id, s.notice.unwrap());
    assert!(
        notice.contains("明文") && notice.contains("没有登录桌面"),
        "{notice}"
    );
    assert_eq!(all(&e)[0].notice, None);
    let Response::ModelService(s) = e.run(Command::SetModelService {
        id: None,
        service: serde_json::from_value(json!({
            "title": "", "base_url": "https://m.example.com/v1",
            "daily_cost": 1.0, "daily_calls": 10
        }))
        .unwrap(),
        key: Some(SecretValue("model-key-1234".into())),
        change_unit: false,
    }) else {
        panic!()
    };
    assert_eq!(s.notice, Some(notice));
    let s = store(&e, Command::SecretStore {});
    assert_eq!(s.place, Some(SecretPlace::File));
    assert_eq!(s.why.as_deref(), Some("没有登录桌面"));
    assert_eq!(open(&e, &id).unwrap(), KEY);
    // 之后不自动换，也不再问
    let asked = f.asked.load(Ordering::SeqCst);
    *f.trouble.lock().unwrap() = None;
    save(&e, "a.example.com", "second-key-1234");
    assert_eq!(f.asked.load(Ordering::SeqCst), asked);
    assert_eq!(place(&e), Some(SecretPlace::File));
    // 试用的数据目录根本不碰钥匙串
    let f = Arc::new(Fake::default());
    let e = with_keyring(&f, false);
    save(&e, "a.example.com", KEY);
    assert_eq!(f.asked.load(Ordering::SeqCst), 0);
    assert!(store(&e, Command::SecretStore {}).why.is_some());
}

#[test]
fn moving_leaves_no_plain_text_and_loses_nothing() {
    let f = Arc::new(Fake::default());
    let e = with_keyring(&f, false);
    let id = save(&e, "a.example.com", KEY);
    let dir = e.root.path().join("data");
    // 换之前就打开着的旧文件，和上次中途退出留下的
    let mut old = fs::File::open(dir.join("secrets.json")).unwrap();
    fs::write(dir.join("secrets.json.new"), KEY).unwrap();
    // 钥匙串用不了：什么都不变
    *f.trouble.lock().unwrap() = Some(locked());
    let before = stored(&e);
    assert!(
        e.fail(to(SecretPlace::Keyring, false))
            .message
            .contains("锁着")
    );
    assert_eq!(stored(&e), before);
    *f.trouble.lock().unwrap() = None;
    let s = store(&e, to(SecretPlace::Keyring, false));
    assert_eq!((s.place, s.why), (Some(SecretPlace::Keyring), None));
    assert!(!stored(&e).contains("sk-test") && !dir.join("secrets.json.new").exists());
    let mut left = vec![];
    old.read_to_end(&mut left).unwrap();
    assert!(!left.is_empty() && left.iter().all(|b| *b == 0));
    assert_eq!(open(&e, &id).unwrap(), KEY);
    let s = store(&e, to(SecretPlace::File, false));
    assert_eq!((s.place, s.why), (Some(SecretPlace::File), None));
    assert!(stored(&e).contains("sk-test"));
    assert_eq!(open(&e, &id).unwrap(), KEY);
    // 换来换去都是同一把主密钥
    let master = f.items.lock().unwrap().clone();
    assert_eq!(master.len(), 1);
    store(&e, to(SecretPlace::Keyring, false));
    store(&e, to(SecretPlace::Keyring, false));
    assert_eq!(*f.items.lock().unwrap(), master);
    assert_eq!(open(&e, &id).unwrap(), KEY);
}

#[test]
fn a_locked_keyring_fails_clearly_until_the_user_unlocks() {
    let f = Arc::new(Fake::default());
    let mut e = with_keyring(&f, true);
    let id = save(&e, "a.example.com", KEY);
    e.restart();
    *f.trouble.lock().unwrap() = Some(locked());
    let said = open(&e, &id).unwrap_err();
    assert!(said.contains("锁着") && said.contains("解锁") && !said.contains("sk-test"));
    assert!(open(&e, &id).is_err());
    let s = store(&e, Command::SecretStore {});
    assert_eq!(s.trouble.as_deref(), Some("钥匙串锁着"));
    // 换回明文也要先解锁，不能丢
    let before = stored(&e);
    let err = e.fail(to(SecretPlace::File, false));
    assert_eq!(err.code, CommandErrorCode::KeyringUnavailable);
    assert_eq!(stored(&e), before);
    // 看有哪些密钥不用解锁
    assert!(!all(&e)[0].missing);
    *f.trouble.lock().unwrap() = None;
    assert!(open(&e, &id).is_err(), "不自己再弹窗");
    assert_eq!(store(&e, Command::UnlockSecrets {}).trouble, None);
    assert_eq!(open(&e, &id).unwrap(), KEY);
}

#[test]
fn a_lost_master_key_only_needs_the_values_again() {
    let f = Arc::new(Fake::default());
    let mut e = with_keyring(&f, true);
    let id = save(&e, "a.example.com", KEY);
    let other = save(&e, "a.example.com", "second-key-1234");
    let lost = std::mem::take(&mut *f.items.lock().unwrap());
    e.restart();
    assert!(
        store(&e, Command::SecretStore {}).lost.is_empty(),
        "还没问过"
    );
    assert!(open(&e, &id).unwrap_err().contains("重新填"));
    let s = store(&e, Command::SecretStore {});
    assert_eq!((s.lost, s.trouble), (vec![id.clone(), other.clone()], None));
    // 换存法也不会说换好了
    assert_eq!(store(&e, to(SecretPlace::Keyring, false)).lost.len(), 2);
    e.run(set(&e, Some(&id), "a.example.com", Some("third-key-12345")));
    assert_eq!(open(&e, &id).unwrap(), "third-key-12345");
    assert!(open(&e, &other).is_err());
    // 原来的主密钥又找到了
    f.items.lock().unwrap().extend(lost);
    assert!(store(&e, Command::UnlockSecrets {}).lost.is_empty());
    assert_eq!(open(&e, &other).unwrap(), "second-key-1234");
    assert_eq!(open(&e, &id).unwrap(), "third-key-12345");
    e.run(Command::RemoveSecret { id: id.clone() });
    let v: Value = serde_json::from_str(&stored(&e)).unwrap();
    assert!(v["values"].get(&id).is_none() && v["values"].get(&other).is_some());
}

#[test]
fn nothing_becomes_plain_text_without_asking() {
    for no in [locked(), silent()] {
        let f = Arc::new(Fake::default());
        let e = with_keyring(&f, true);
        *f.trouble.lock().unwrap() = Some(no.clone());
        let err = e.fail(set(&e, None, "a.example.com", Some(KEY)));
        assert_eq!(err.code, CommandErrorCode::KeyringUnavailable);
        assert!(!err.message.contains(KEY));
        assert!(all(&e).is_empty() && place(&e).is_none());
        assert!(!e.root.path().join("data/secrets.json").exists());
        // 再试一次就好
        *f.trouble.lock().unwrap() = None;
        save(&e, "a.example.com", KEY);
        assert_eq!(place(&e), Some(SecretPlace::Keyring));
        // 或者用户自己选明文：不再说它
        let f = Arc::new(Fake::default());
        let e = with_keyring(&f, true);
        *f.trouble.lock().unwrap() = Some(no);
        store(&e, to(SecretPlace::File, true));
        let Response::Secret(s) = e.run(set(&e, None, "a.example.com", Some(KEY))) else {
            panic!()
        };
        assert_eq!(s.notice, None);
        assert_eq!(open(&e, &s.id).unwrap(), KEY);
    }
}

#[test]
fn a_locked_keyring_can_be_left_behind() {
    let f = Arc::new(Fake::default());
    let mut e = with_keyring(&f, true);
    let id = save(&e, "a.example.com", KEY);
    let other = save(&e, "a.example.com", "second-key-1234");
    e.restart();
    // 没有桌面的机器：怎么都解不开
    *f.trouble.lock().unwrap() = Some(Trouble::NoDesktop("没有桌面".into()));
    let err = e.fail(set(&e, Some(&id), "a.example.com", Some("third-key-12345")));
    assert_eq!(err.code, CommandErrorCode::KeyringUnavailable);
    let s = store(&e, to(SecretPlace::File, true));
    assert_eq!(s.place, Some(SecretPlace::File));
    assert_eq!(s.sealed, [id.clone(), other.clone()]);
    assert_eq!(s.trouble.as_deref(), Some("没有桌面"));
    e.run(set(&e, Some(&id), "a.example.com", Some("third-key-12345")));
    assert_eq!(open(&e, &id).unwrap(), "third-key-12345");
    assert_eq!(
        store(&e, Command::SecretStore {}).sealed,
        vec![other.clone()]
    );
    // 以后解锁了，剩下的也能换
    *f.trouble.lock().unwrap() = None;
    let s = store(&e, to(SecretPlace::File, false));
    assert!(s.sealed.is_empty() && s.lost.is_empty() && s.trouble.is_none());
    assert_eq!(open(&e, &other).unwrap(), "second-key-1234");
    assert!(stored(&e).contains("second-key-1234"));
}

#[test]
fn a_copied_data_directory_still_opens() {
    let f = Arc::new(Fake::default());
    let e = with_keyring(&f, true);
    let id = save(&e, "a.example.com", KEY);
    let mut copy = with_keyring(&f, true);
    save(&copy, "a.example.com", "second-key-1234");
    let file = "data/secrets.json";
    fs::copy(e.root.path().join(file), copy.root.path().join(file)).unwrap();
    store(&e, to(SecretPlace::File, false));
    store(&e, to(SecretPlace::Keyring, false));
    store(&e, to(SecretPlace::File, false));
    copy.restart();
    assert_eq!(open(&copy, &id).unwrap(), KEY);
}

#[test]
fn unlocking_says_so_only_when_it_is_open() {
    let f = Arc::new(Fake::default());
    let g = f.clone();
    let mut e = Env::with(move |o| {
        o.keyring = g;
        o.keyring_first = true;
        o.keyring_wait = Duration::from_millis(400);
    });
    let id = save(&e, "a.example.com", KEY);
    e.restart();
    *f.slow.lock().unwrap() = Duration::from_millis(1000);
    let s = store(&e, Command::UnlockSecrets {});
    assert!(s.trouble.unwrap().contains("还没有回应"));
    // 用户过了一会儿才解锁
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(store(&e, Command::SecretStore {}).trouble, None);
    assert_eq!(open(&e, &id).unwrap(), KEY);
}

#[test]
fn an_answered_prompt_is_enough() {
    let f = Arc::new(Fake::default());
    let g = f.clone();
    let mut e = Env::with(move |o| {
        o.keyring = g;
        o.keyring_first = true;
        o.keyring_wait = Duration::from_millis(400);
    });
    let id = save(&e, "a.example.com", KEY);
    e.restart();
    // 第一个窗口晾着，又点一次，第二个窗口一直没人理
    *f.slow.lock().unwrap() = Duration::from_millis(1500);
    assert!(store(&e, Command::UnlockSecrets {}).trouble.is_some());
    *f.slow.lock().unwrap() = Duration::from_secs(6);
    assert!(store(&e, Command::UnlockSecrets {}).trouble.is_some());
    // 在第一个里解锁了
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(store(&e, Command::SecretStore {}).trouble, None);
    assert_eq!(open(&e, &id).unwrap(), KEY);
}

#[test]
fn leaving_locked_values_asks_nobody() {
    let f = Arc::new(Fake::default());
    let mut e = with_keyring(&f, true);
    let id = save(&e, "a.example.com", KEY);
    e.restart();
    let asked = f.asked.load(Ordering::SeqCst);
    assert_eq!(store(&e, to(SecretPlace::File, true)).sealed, vec![id]);
    assert_eq!(f.asked.load(Ordering::SeqCst), asked);
}

#[test]
fn values_without_an_entry_are_dropped() {
    let f = Arc::new(Fake::default());
    let mut e = with_keyring(&f, false);
    let id = save(&e, "a.example.com", KEY);
    let file = e.root.path().join("data/secrets.json");
    let new = e.root.path().join("data/secrets.json.new");
    let stray = || {
        let mut v: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v["values"]["stray"] = json!("stray-key-12345");
        fs::write(&file, v.to_string()).unwrap();
    };
    stray();
    store(&e, to(SecretPlace::Keyring, false));
    assert!(!stored(&e).contains("stray"));
    stray();
    fs::write(&new, KEY).unwrap();
    e.restart();
    assert!(!stored(&e).contains("stray") && !new.exists());
    assert_eq!(open(&e, &id).unwrap(), KEY);
    // 删到一半没成：还在，可以再删
    fs::create_dir(&new).unwrap();
    e.fail(Command::RemoveSecret { id: id.clone() });
    assert_eq!(all(&e).len(), 1);
    fs::remove_dir(&new).unwrap();
    e.run(Command::RemoveSecret { id: id.clone() });
    assert!(all(&e).is_empty() && !stored(&e).contains(&id));
}

#[test]
fn keys_saved_at_the_same_time_are_all_kept() {
    let f = Arc::new(Fake::default());
    let e = with_keyring(&f, true);
    *f.slow.lock().unwrap() = Duration::from_millis(100);
    let values: Vec<String> = (0..4).map(|n| format!("some-key-1234{n}")).collect();
    std::thread::scope(|s| {
        for v in &values {
            s.spawn(|| save(&e, "a.example.com", v));
        }
    });
    let ids: Vec<_> = all(&e).into_iter().map(|s| s.id).collect();
    let mut got: Vec<_> = ids.iter().map(|id| open(&e, id).unwrap()).collect();
    got.sort();
    assert_eq!(got, values);
    assert_eq!(f.items.lock().unwrap().len(), 1);
}
