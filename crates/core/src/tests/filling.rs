//! 在要权限的卡上填设置：只填这一组的，和给权限一起存；没有批准就什么都不留下。

use super::{optional::Say::*, optional::*, *};
use crate::{
    asking::PendingApproval, failure::Place, optional::OptionalChoice, secrets::SecretValue,
};

const VALUE: &str = "not-a-real-key-filled-1";
const TEXT: &str = "填进去的数据库编号";

fn filled_app(more: Value) -> Package {
    let mut m = json!({
        "settings": {
            "db": {"title": "哪个数据库", "required": true},
            "token": {"title": "网站的密钥", "type": "secret", "required": true,
                "send_to": "a.example.com", "send_as": {"header": "X-Key"}},
            "word": {"title": "别的"},
        },
        "ui": {"actor": "main"},
        "triggers": [],
        "permissions": {"net.send": ["a.example.com"], "state": true},
        "limits": {SEND: {"ways": [{"title": "记一条", "method": "POST", "path": "/hook",
            "json": {"db": {"setting": "db"}, "what": {"any": "text", "title": "内容", "max": 50}}}]}},
        "optional": {"post": {"title": "记到网站", "permissions": [SEND, "secret:@token"]}},
    });
    for (k, v) in more.as_object().unwrap() {
        m[k] = v.clone();
    }
    let source = "export async function view(): Promise<View> { return { type: 'text', text: 'x' }; }
        export async function act(a: UiAction, context: Context) {
          const out: string[] = [];
          for (const what of a.name.split(' '))
            try { out.push((await net.send({ url: 'http://a.example.com/hook', method: 'POST',
              secret: (context.settings as any).token, json: { db: (context.settings as any).db, what } })).result); }
            catch (e: any) { out.push(`${e.code}: ${e.message}`); }
          return out.join('|');
        }";
    package("opt", 1, m, source)
}

/// 发到哪由设置决定的：还没填时管不到任何网站。
fn by_url() -> Package {
    filled_app(json!({
        "settings": {"to": {"title": "发到哪", "type": "url", "required": true},
            "token": {"title": "密钥", "type": "secret", "required": true,
                "send_to": "a.example.com", "send_as": {"header": "X-Key"}},
            "word": {"title": "别的"}},
        "permissions": {"net.send": [{"setting": "to"}], "state": true},
        "limits": {},
        "optional": {"post": {"title": "记到网站", "permissions": ["net.send:@to", "secret:@token"]}},
    }))
}

/// 密钥库的文件里有哪几条，登记过没有都算。
fn kept(e: &Env) -> Vec<String> {
    kept_in(&e.sys().options().data_dir)
}

fn kept_in(data: &Path) -> Vec<String> {
    let text = fs::read_to_string(data.join("secrets.json"));
    let all: Value = serde_json::from_str(&text.unwrap_or("{}".into())).unwrap();
    let values = all["values"].as_object();
    values
        .into_iter()
        .flatten()
        .map(|(k, _)| k.clone())
        .collect()
}

const DENIED: &str = "denied: 没有得到允许：net.send";

fn fill(p: &PendingApproval, values: Value, secret: Option<&str>) -> Command {
    Command::FillOptional {
        id: p.id,
        digest: p.digest.clone(),
        values: serde_json::from_value(values).unwrap(),
        secrets: secret
            .map(|v| ("token".to_string(), SecretValue(v.into())))
            .into_iter()
            .collect(),
    }
}

fn redrawn(e: &Env, c: Command) -> PendingApproval {
    match e.run(c) {
        Response::Approvals(mut all) => all.pop().unwrap(),
        r => panic!("{r:?}"),
    }
}

/// 点一下，卡出来时做 `f`；返回那次运行。
fn while_asked(e: &Env, name: &str, f: impl FnOnce(PendingApproval)) -> RunDetail {
    std::thread::scope(|t| {
        let t = t.spawn(|| e.run(tap(name)));
        f(wait_pending(e));
        match t.join().unwrap() {
            Response::Triggered(d) => *d,
            r => panic!("{r:?}"),
        }
    })
}

fn settings(e: &Env) -> BTreeMap<String, String> {
    e.app("opt").active.unwrap().settings
}

fn secrets(e: &Env) -> usize {
    match e.run(Command::Secrets {}) {
        Response::Secrets(all) => all.len(),
        r => panic!("{r:?}"),
    }
}

/// 账本和数据目录里的每个文件，都没有这些字。
fn nowhere(e: &Env, words: &[&str]) {
    let all: Vec<u8> = walk(&e.sys().options().data_dir);
    for w in words {
        assert!(
            !all.windows(w.len()).any(|x| x == w.as_bytes()),
            "留下了 {w}"
        );
    }
}

fn walk(dir: &Path) -> Vec<u8> {
    let mut out = vec![];
    for f in fs::read_dir(dir).unwrap() {
        let f = f.unwrap();
        match f.file_type().unwrap() {
            t if t.is_dir() => out.extend(walk(&f.path())),
            t if t.is_file() => out.extend(fs::read(f.path()).unwrap()),
            _ => {}
        }
    }
    out
}

/// 填好、给它，一起存；这一次不做，再点一次才照新的做，往网站提交仍然问。
#[test]
fn filled_and_given_together() {
    let s = site();
    s.pages.lock().unwrap().insert("/hook".into(), ok());
    let e = env(Some(&s), |_| {});
    e.enable(filled_app(json!({})));
    let d = while_asked(&e, "one two", |p| {
        let o = p.optional.as_ref().unwrap();
        let keys: Vec<_> = o.fill.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["db", "token"], "只有这一组用的");
        assert_eq!(o.items.len(), 2);
        assert!(
            p.detail.is_empty() && p.args.is_null(),
            "照没填时写的内容不给看"
        );
        // 没填齐、没选“给它”，都不行
        assert_eq!(e.fail(reply(&p, Give)).code, CommandErrorCode::Invalid);
        assert_eq!(e.fail(reply(&p, Once)).code, CommandErrorCode::Invalid);

        let half = redrawn(&e, fill(&p, json!({"db": TEXT}), None));
        assert_ne!(half.digest, p.digest);
        assert_eq!(e.fail(reply(&half, Give)).code, CommandErrorCode::Invalid);
        let r = e.run(fill(&half, json!({}), Some(VALUE)));
        assert!(!json!(r).to_string().contains(VALUE), "不进回复");
        let Response::Approvals(mut all) = r else {
            panic!()
        };
        let full = all.pop().unwrap();
        let o = full.optional.as_ref().unwrap();
        assert!(o.fill[1].new_secret && o.fill[1].value.is_some());
        let key = o
            .items
            .iter()
            .find(|i| i.of.permission == "secret")
            .unwrap();
        let scope = key.scope.as_ref().unwrap();
        assert!(!key.unset && scope.contains("a.example.com"));
        assert!(scope.starts_with("网站的密钥（"), "名称只写一遍：{scope}");
        let can = o.items.iter().flat_map(|i| i.can_send.clone());
        assert!(can.into_iter().any(|x| x.contains(TEXT)), "照新的范围重画");
        assert!(settings(&e).is_empty() && secrets(&e) == 0, "还没有存");
        // 看的是旧的那张
        for old in [&p, &half] {
            assert_eq!(e.fail(reply(old, Give)).code, CommandErrorCode::Stale);
        }
        e.run(reply(&full, Give));
    });
    assert_eq!(says(&d), format!("{DENIED}|{DENIED}"));
    let f = d.failure.unwrap();
    assert!(!f.code && f.reason.contains("填好了"), "{f:?}");
    assert_eq!(s.raw.lock().unwrap().len(), 0);
    assert_eq!((settings(&e).len(), secrets(&e)), (2, 1));
    assert_eq!(settings(&e)["db"], TEXT);
    assert_eq!(group(&e, "post").choice, Some(OptionalChoice::Given));
    assert!(e.app("opt").pending.is_none());

    let (d, asked) = during(&e, tap("three"), &[Once]);
    assert_eq!((says(&d), asked.len()), ("sent", 1));
    assert!(asked[0].optional.is_none());
    let raw = s.raw.lock().unwrap()[0].clone();
    assert!(raw.contains(VALUE) && raw.contains(TEXT));
    // 值只在存密钥的文件里
    for kind in [
        RecordType::Command,
        RecordType::Ask,
        RecordType::Decision,
        RecordType::RunEnd,
    ] {
        let all = e.records(kind);
        assert!(all.iter().all(|r| !r.body.to_string().contains(VALUE)));
    }
}

/// 关掉卡、超时、不给：填过的什么都不留下。
#[test]
fn nothing_is_left_without_agreeing() {
    let s = site();
    let e = env(Some(&s), |o| {
        o.limits.ask_user_time = Duration::from_millis(600)
    });
    e.enable(filled_app(json!({})));
    let d = while_asked(&e, "one", |p| {
        redrawn(&e, fill(&p, json!({"db": TEXT}), Some(VALUE)));
    });
    assert_eq!(says(&d), DENIED);
    assert_eq!(group(&e, "post").choice, None);
    let check = || {
        assert!(settings(&e).is_empty() && secrets(&e) == 0);
        assert!(super::unanswered::list(&e).is_empty());
        nowhere(&e, &[VALUE, TEXT]);
    };
    check();
    while_asked(&e, "one", |p| {
        let p = redrawn(&e, fill(&p, json!({"db": TEXT}), Some(VALUE)));
        e.run(reply(&p, No));
    });
    assert_eq!(group(&e, "post").choice, None);
    check();
    while_asked(&e, "one", |p| {
        let p = redrawn(&e, fill(&p, json!({"db": TEXT}), Some(VALUE)));
        e.run(reply(&p, Refuse));
    });
    assert_eq!(group(&e, "post").choice, Some(OptionalChoice::Refused));
    check();
    assert_eq!(click(&e, "one", &[Give]), got(DENIED, 0), "不给以后不再弹");
}

/// 只能填卡上那几项；填得不对的说明原因，不带出填的密钥。
#[test]
fn only_what_the_group_uses() {
    let s = site();
    let e = env(Some(&s), |_| {});
    e.enable(filled_app(json!({})));
    while_asked(&e, "one", |p| {
        for (values, secret) in [
            (json!({"word": "x"}), None),
            (json!({"nope": "x"}), None),
            (json!({"token": "没有这条"}), None),
            (json!({}), Some("short")),
            (json!({}), Some("不能有 中文的密钥值")),
        ] {
            let r = e.fail(fill(&p, values, secret));
            assert_eq!(r.code, CommandErrorCode::Invalid);
            assert!(
                secret.is_none_or(|s| !r.message.contains(s)),
                "{}",
                r.message
            );
        }
        assert_eq!(pending(&e)[0].digest, p.digest, "没有变");
        e.run(reply(&p, No));
    });
    // 平常的卡上不能填
    let e = env(None, |_| {});
    e.enable(app(1, json!({})));
    while_asked(&e, "list", |p| {
        assert_eq!(
            e.fail(fill(&p, json!({"a": "b"}), None)).code,
            CommandErrorCode::Invalid
        );
        e.run(reply(&p, No));
    });
}

/// 别的权限也用着的设置，填了会一起变大：不在卡上填，带他去设置。
#[test]
fn shared_settings_are_not_filled_here() {
    let s = site();
    let e = env(Some(&s), |_| {});
    let more = json!({
        "settings": {"to": {"title": "发到哪", "type": "url", "required": true}},
        "permissions": {"net.send": [{"setting": "to"}], "net.get": [{"setting": "to"}]},
        "limits": {},
        "optional": {"post": {"title": "记到网站", "permissions": ["net.send:@to"]},
            "see": {"title": "看网站", "permissions": ["net.get:@to"]}},
    });
    e.enable(filled_app(more));
    let (d, asked) = during(&e, tap("one"), &[Give]);
    assert!(asked.is_empty(), "{asked:?}");
    assert_eq!(group(&e, "post").choice, None);
    assert_eq!(d.failure.unwrap().go, Some(Place::Settings));
}

/// 填的网址变了，管到的地方跟着变；等着的时候设置、规则在别处改了，批准不生效，密钥也不留下。
#[test]
fn it_must_be_what_was_seen() {
    let s = site();
    let e = env(Some(&s), |_| {});
    e.enable(by_url());
    while_asked(&e, "one", |p| {
        let site = |p: &PendingApproval| {
            let o = p.optional.as_ref().unwrap();
            let i = o
                .items
                .iter()
                .find(|i| i.of.permission == "net.send")
                .unwrap();
            i.scope.clone()
        };
        assert_eq!(site(&p), None);
        let a = redrawn(
            &e,
            fill(&p, json!({"to": "https://a.example.com/x"}), Some(VALUE)),
        );
        assert_eq!(site(&a).as_deref(), Some("a.example.com"));
        let b = redrawn(&e, fill(&a, json!({"to": "https://b.example.com/x"}), None));
        assert_eq!(site(&b).as_deref(), Some("b.example.com"));
        assert_eq!(e.fail(reply(&a, Give)).code, CommandErrorCode::Stale);
        // 那时它的设置在别处改了
        e.sys()
            .core()
            .update_app("opt", |_, x| {
                let c = x.active.as_mut().unwrap();
                c.settings.insert("word".into(), "改过".into());
                Ok(())
            })
            .unwrap();
        assert_eq!(e.fail(reply(&b, Give)).code, CommandErrorCode::Stale);
        assert_eq!((settings(&e).len(), secrets(&e)), (1, 0));
        assert_eq!(kept(&e), Vec::<String>::new(), "密钥库里的也撤掉了");
        assert_eq!(group(&e, "post").choice, None);
        nowhere(&e, &[VALUE]);
        e.run(reply(&b, No));
    });
}

/// 事务做到最后才出错：前面存的设置、给的权限一起退回，密钥库里的也撤掉；之后还能再存。
#[test]
fn a_failure_at_the_end_undoes_everything() {
    let e = env(None, |_| {});
    e.enable(by_url());
    let sql = |text: &str| {
        (e.sys().core().store)
            .tx(|tx| tx.execute_batch(text))
            .unwrap()
    };
    while_asked(&e, "one", |p| {
        let p = redrawn(
            &e,
            fill(&p, json!({"to": "https://a.example.com/x"}), Some(VALUE)),
        );
        sql("CREATE TRIGGER no BEFORE INSERT ON secrets BEGIN SELECT RAISE(ABORT, '存不了'); END");
        let r = e.fail(reply(&p, Give));
        assert!(!r.message.contains(VALUE));
        assert!(settings(&e).is_empty() && secrets(&e) == 0);
        assert_eq!(group(&e, "post").choice, None);
        assert_eq!(kept(&e), Vec::<String>::new());
        nowhere(&e, &[VALUE]);
        sql("DROP TRIGGER no");
        e.run(reply(&p, Give));
    });
    assert_eq!((settings(&e).len(), secrets(&e), kept(&e).len()), (2, 1, 1));
}

/// 子进程：填好、给它，死在事务提交之前。
pub(super) fn crash_child(s: &System) {
    std::thread::scope(|t| {
        t.spawn(|| s.execute(tap("one")));
        let p = loop {
            if let Some(p) = s.core().pending_approvals().pop() {
                break p;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let c = fill(&p, json!({"to": "https://a.example.com/x"}), Some(VALUE));
        let Ok(Response::Approvals(all)) = s.execute(c) else {
            panic!()
        };
        *s.core().fault.lock().unwrap() = Some("filled");
        let _ = s.execute(reply(&all[0], Give));
        unreachable!("应当已经崩溃");
    });
}

/// 值写进了密钥库、事务还没提交时进程没了：设置、登记、权限都没有；重开时把没有登记的值也清掉。
#[test]
fn a_crash_before_the_commit_gives_nothing() {
    let root = crash_setup(by_url());
    crash(root.path(), "filled");
    assert_eq!(
        kept_in(&root.path().join("data")).len(),
        1,
        "死在存好值以后"
    );
    let r = root.path().to_path_buf();
    let e = Env::with(|o| {
        *o = options(&r);
        can_answer(o);
    });
    assert!(settings(&e).is_empty() && secrets(&e) == 0);
    assert_eq!(group(&e, "post").choice, None);
    assert_eq!(kept(&e), Vec::<String>::new());
    nowhere(&e, &[VALUE]);
    while_asked(&e, "one", |p| {
        let p = redrawn(
            &e,
            fill(&p, json!({"to": "https://a.example.com/x"}), Some(VALUE)),
        );
        e.run(reply(&p, Give));
    });
    assert_eq!((settings(&e).len(), kept(&e).len()), (2, 1));
}

/// 库里已有的密钥可以直接选；待启用的版本里同样空着的也填上。
#[test]
fn an_existing_secret_can_be_chosen() {
    let s = site();
    let e = env(Some(&s), |_| {});
    e.enable(filled_app(json!({})));
    let made = e.run(Command::SetSecret {
        id: None,
        title: "以前的".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue(VALUE.into())),
        address: false,
    });
    let Response::Secret(made) = made else {
        panic!()
    };
    e.run(Command::SetSettings {
        app: "opt".into(),
        values: [("word".to_string(), "x".to_string())].into(),
    });
    while_asked(&e, "one", |p| {
        let p = redrawn(&e, fill(&p, json!({"db": "d", "token": made.id}), None));
        e.run(reply(&p, Give));
    });
    assert_eq!(secrets(&e), 1);
    let a = e.app("opt");
    assert_eq!(a.active.unwrap().settings["token"], made.id);
    let p = a.pending.unwrap().settings;
    assert!(p["token"] == made.id && p["db"] == "d" && p["word"] == "x");
}
