//! 用到时才要的权限写了 `switch`：开关打开着，它自己运行时也有。定时的 `only_if`，和确认页上变大了的各条。

use super::{optional::Say::*, optional::*, switches::choose, unanswered, *};
use crate::{
    approver::{ASK_USER, Choice, Outcome},
    auto_allowed::{AgreedHow, AutoWhat, Really},
    optional::OptionalChoice,
    review::PermissionReview,
};

/// “看下载的文件”由开关 auto 决定；定时也跟着它。自己运行时做 `what`。
fn switched(version: u32, what: &str, more: Value) -> Package {
    let mut m = json!({
        "settings": {"auto": {"title": "每小时看一次", "type": "switch"}},
        "triggers": [{"event": "timer", "every": "1h", "only_if": "auto", "actor": "main"}],
        "optional": {
            "look": {"title": "看下载的文件", "permissions": [LIST], "switch": "auto"},
            "post": {"title": "记到网站", "permissions": [SEND]},
        },
    });
    for (k, v) in more.as_object().unwrap() {
        m[k] = v.clone();
    }
    let p = app(version, m);
    let source = code().replace("await all('list')", &format!("await all('{what}')"));
    let m = serde_json::to_value(&p.manifest).unwrap();
    package("opt", version, m, &source)
}

/// 往网站提交的那一组由开关决定。
fn sending() -> Value {
    json!({"optional": {"post": {"title": "记到网站", "permissions": [SEND], "switch": "auto"},
        "look": {"title": "看下载的文件", "permissions": [LIST]}}})
}

fn auto(e: &Env, on: bool) {
    e.run(Command::SetSettings {
        app: "opt".into(),
        values: [("auto".to_string(), if on { "on" } else { "" }.to_string())].into(),
    });
}

fn is_on(e: &Env) -> bool {
    let a = e.app("opt").active.unwrap();
    a.settings.get("auto").is_some_and(|v| v == "on")
}

fn active(e: &Env) -> PermissionReview {
    let c = Command::Permissions {
        app: "opt".into(),
        active: true,
    };
    match e.run(c) {
        Response::Permissions(r) => r,
        r => panic!("{r:?}"),
    }
}

fn runs(e: &Env) -> usize {
    e.records(RecordType::RunEnd).len()
}

fn hour(e: &Env) {
    e.clock.fetch_add(3_700_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    e.sys().wait_idle();
}

/// 打开要像改设置一样确认；只带出这一组；关掉马上没有，定时也停。
#[test]
fn opening_is_confirmed_and_closing_is_immediate() {
    let e = env(None, |_| {});
    e.enable(switched(1, "list post", json!({})));
    let no = says(&e.trigger("opt")).to_string();
    assert!(no.starts_with(NO), "{no}");
    assert_eq!(e.app("opt").next_run, None);
    let before = runs(&e);
    hour(&e);
    assert_eq!(runs(&e), before, "关着时不定时运行");
    let old = active(&e).digest;

    auto(&e, true);
    assert!(!is_on(&e), "没确认前不算打开");
    assert!(says(&e.trigger("opt")).starts_with(NO));
    let r = e.permissions("opt");
    assert!(r.needs_confirmation);
    let grown = r.grown.as_ref().unwrap();
    assert_eq!(grown.items.len(), 1, "只有这一组：{grown:?}");
    assert_eq!(grown.items[0].key, LIST);
    assert!(
        grown.items[0]
            .before
            .iter()
            .any(|b| b.contains("自己运行时用不了")),
        "{grown:?}"
    );
    assert_eq!((grown.triggers.len(), grown.triggers_before.len()), (1, 1));
    let g = r.optional.iter().find(|g| g.name == "look").unwrap();
    assert!(g.switch.as_ref().unwrap().on);
    // 确认的必须是看到的
    let stale = Command::ConfirmPermissions {
        app: "opt".into(),
        digest: old,
    };
    assert_eq!(e.fail(stale).code, CommandErrorCode::Stale);
    e.finish_pending("opt");
    assert!(is_on(&e));

    let said = says(&e.trigger("opt")).to_string();
    assert!(said.starts_with("ok|denied"), "没有带出别的组：{said}");
    assert!(e.app("opt").next_run.is_some());
    let before = runs(&e);
    hour(&e);
    assert_eq!(runs(&e), before + 1);
    assert_eq!(click(&e, "list", &[]), got("ok", 0), "操作时也不用再问");
    assert_eq!(group(&e, "look").choice, None, "不等于在用到时给过");

    auto(&e, false);
    assert!(!is_on(&e) && e.app("opt").pending.is_none(), "不用确认");
    assert!(says(&e.trigger("opt")).starts_with(NO));
    assert_eq!(e.app("opt").next_run, None);
    let before = runs(&e);
    hour(&e);
    assert_eq!(runs(&e), before);
    assert_eq!(click(&e, "list", &[No]), got(NO, 1), "用到时又问");
}

/// 一起改了别的设置：关掉的马上算，别的照样要确认。别的填得不对，什么都不改。
#[test]
fn closing_does_not_carry_other_changes() {
    let e = env(None, |_| {});
    let more = json!({"settings": {
        "auto": {"title": "每小时看一次", "type": "switch"},
        "at": {"title": "网址", "type": "url"}, "word": {"title": "词"}}});
    e.enable(switched(1, "list", more));
    auto(&e, true);
    e.finish_pending("opt");
    let both = |k: &str, v: &str| Command::SetSettings {
        app: "opt".into(),
        values: [("auto".to_string(), String::new()), (k.into(), v.into())].into(),
    };
    assert_eq!(
        e.fail(both("at", "不是网址")).code,
        CommandErrorCode::Invalid
    );
    assert!(is_on(&e));
    e.run(both("word", "x"));
    let a = e.app("opt");
    assert!(!is_on(&e) && !a.active.unwrap().settings.contains_key("word"));
    let p = a.pending.unwrap();
    assert!(p.settings["word"] == "x" && !p.settings.contains_key("auto"));
}

/// 打开前要填齐这一组用的设置；关着时不用。
#[test]
fn opening_needs_its_settings() {
    let e = env(None, |_| {});
    let more = json!({
        "settings": {"auto": {"title": "每小时发", "type": "switch"},
            "to": {"title": "发到哪", "type": "url", "required": true}},
        "permissions": {"net.send": [{"setting": "to"}]},
        "optional": {"post": {"title": "记到网站", "permissions": ["net.send:@to"], "switch": "auto"}},
    });
    e.enable(switched(1, "post", more));
    auto(&e, true);
    let r = e.permissions("opt");
    assert!(
        r.missing_settings.iter().any(|m| m.contains("发到哪")),
        "{r:?}"
    );
    let c = Command::ConfirmPermissions {
        app: "opt".into(),
        digest: r.digest,
    };
    assert_eq!(e.fail(c).code, CommandErrorCode::NotReady);
    e.run(Command::SetSettings {
        app: "opt".into(),
        values: [("to".to_string(), "https://a.example.com/hook".to_string())].into(),
    });
    e.finish_pending("opt");
    assert!(is_on(&e));
}

/// 在权限里收回：开关一起关，定时也停；再打开要重新确认。
#[test]
fn taking_it_back_closes_the_switch() {
    let e = env(None, |_| {});
    e.enable(switched(1, "list", json!({})));
    for refuse in [false, true] {
        auto(&e, true);
        e.finish_pending("opt");
        assert_eq!(says(&e.trigger("opt")), "ok");
        set(&e, "look", refuse);
        assert!(!is_on(&e));
        assert_eq!(says(&e.trigger("opt")), NO);
        assert_eq!(e.app("opt").next_run, None);
        let choice = refuse.then_some(OptionalChoice::Refused);
        assert_eq!(group(&e, "look").choice, choice);
        auto(&e, true);
        assert!(e.permissions("opt").needs_confirmation);
        assert!(!is_on(&e));
        // 还没确认的那一份里也能收回
        set(&e, "look", refuse);
        assert!(e.app("opt").pending.is_none());
    }
    // 确认了打开，以前的“不给”就不算了
    auto(&e, true);
    e.finish_pending("opt");
    assert_eq!(click(&e, "list", &[]), got("ok", 0));
    auto(&e, false);
    assert_eq!(click(&e, "list", &[Once]), got("ok", 1));
}

/// 往网站提交仍是每次问；没人答复的照平常留着，之后能批准；另外选了“以后都允许”才不问。
#[test]
fn sending_is_still_asked() {
    let s = site();
    s.pages.lock().unwrap().insert("/hook".into(), ok());
    let there = Arc::new(AtomicBool::new(true));
    let t = there.clone();
    let e = env(Some(&s), move |o| {
        o.reachable = Arc::new(move || t.load(Ordering::SeqCst));
    });
    e.enable(switched(1, "post", sending()));
    auto(&e, true);
    e.finish_pending("opt");
    let sent = || s.raw.lock().unwrap().len();
    // 确认的那份计划里，全文列着的那一次
    assert_eq!(sent(), 1);
    let run = Command::Trigger { app: "opt".into() };
    let (d, asked) = during(&e, run, &[Once]);
    assert_eq!((says(&d), asked.len(), sent()), ("sent 200", 1, 2));
    assert!(asked[0].optional.is_none(), "权限已经有了，只问内容");

    there.store(false, Ordering::SeqCst);
    assert!(says(&e.trigger("opt")).starts_with("denied"));
    let left = unanswered::only(&e);
    assert_eq!(sent(), 2);
    let d = unanswered::rerun(&e, &left, true);
    assert_eq!((says(&d), sent()), ("sent 200", 3));

    // 关了开关，留着的也不能再做
    e.trigger("opt");
    let left = unanswered::only(&e);
    choose(&e, "opt", SEND, Choice::Allow);
    assert_eq!(says(&e.trigger("opt")), "sent 200");
    auto(&e, false);
    let _ = e.sys().execute(Command::Rerun {
        request: left.request.id,
        digest: left.request.digest,
        allow: true,
    });
    assert!(says(&e.trigger("opt")).starts_with("denied"));
    assert_eq!(sent(), 4);
}

/// 运行到一半、正等着批准时关掉：批准不生效，后面的也没有了。
#[test]
fn closing_while_it_runs() {
    let s = site();
    s.pages.lock().unwrap().insert("/hook".into(), ok());
    let e = env(Some(&s), |_| {});
    e.enable(switched(1, "post post", sending()));
    auto(&e, true);
    e.finish_pending("opt");
    let before = s.raw.lock().unwrap().len();
    std::thread::scope(|t| {
        let t = t.spawn(|| e.trigger("opt"));
        let p = wait_pending(&e);
        auto(&e, false);
        // 再打开、还没有确认的，不算
        auto(&e, true);
        let _ = e.sys().execute(answer(&p, true));
        let d = t.join().unwrap();
        assert_eq!(says(&d).matches("denied").count(), 2, "{}", says(&d));
    });
    assert_eq!(s.raw.lock().unwrap().len(), before);
}

/// 应用自己改不了开关。
#[test]
fn the_app_cannot_open_it() {
    let e = env(None, |_| {});
    let p = switched(1, "list", json!({}));
    let m = serde_json::to_value(&p.manifest).unwrap();
    let source = "export async function view(): Promise<View> { return { type: 'text', text: 'x' }; }
        export async function act(a: UiAction, context: Context) {
          (context.settings as any).auto = 'on';
          await state.set({ key: 'auto', value: 'on' });
          const out: string[] = [];
          for (const c of ['settings.set', 'set_settings', 'fill_optional'])
            try { await request(c as any, { app: 'opt', values: { auto: 'on' } }); out.push('ok'); }
            catch (e: any) { out.push(e.code); }
          try { await fs.list({ dir: '~/Downloads' }); out.push('ok'); } catch (e: any) { out.push(e.code); }
          return out.join(' ');
        }
        export default async function main() {}";
    e.enable(package("opt", 1, m, source));
    let (d, asked) = during(&e, tap("x"), &[No]);
    assert!(!says(&d).contains("ok"), "{}", says(&d));
    assert_eq!(asked.len(), 1);
    assert!(!is_on(&e) && e.app("opt").pending.is_none());
}

/// 清单写得不对的不能装；没有写的照旧。
#[test]
fn what_can_be_written() {
    let e = env(None, |_| {});
    let bad = |more: Value, want: &str| {
        let r = e.fail(Command::Install {
            package: Box::new(switched(1, "list", more)),
        });
        assert!(r.message.contains(want), "{want}：{}", r.message);
    };
    let spec = |v: Value| json!({"settings": {"auto": v}});
    bad(spec(json!({"title": "x"})), "switch");
    bad(
        spec(json!({"title": "x", "type": "switch", "default": "on"})),
        "由用户打开",
    );
    let twice = json!({
        "a": {"title": "a", "permissions": [LIST], "switch": "auto"},
        "b": {"title": "b", "permissions": [SEND], "switch": "auto"}});
    bad(json!({"optional": twice}), "只能管一组");
    bad(json!({"triggers": []}), "不会自己运行");
    let timer = |k: &str| json!({"event": "timer", "every": "1h", "only_if": k, "actor": "main"});
    bad(json!({"triggers": [timer("nope")]}), "only_if");
    let same = json!([timer("auto"), {"event": "timer", "every": "1h", "actor": "main"}]);
    bad(json!({"triggers": same}), "同一个时间");
    let manual = json!([{"event": "manual", "only_if": "auto", "actor": "main"}]);
    bad(json!({"triggers": manual}), "only_if");
}

/// 确认页先列变大了的：说不准的也算，原来的在旁边；没有变的、变小的不算。
#[test]
fn what_grew_is_listed() {
    let e = env(None, |_| {});
    let limits = |most: u32, max: u32| {
        json!({SEND: {"ways": [{"title": "记一条", "method": "POST", "path": "/hook",
            "json": {"what": {"any": "text", "title": "做了什么", "max": max}}}], "per_run": most}})
    };
    let of = |v: u32, folders: Value, l: Value| {
        app(
            v,
            json!({"permissions": {"fs.list": folders, "net.send": ["a.example.com"], "state": true},
            "optional": {}, "limits": l}),
        )
    };
    let install = |p: Package| {
        e.install(p);
        let r = e.permissions("opt");
        let g = r.grown.clone();
        let all: Vec<_> = g.iter().flat_map(|g| g.items.clone()).collect();
        (
            r,
            all.into_iter()
                .map(|i| (i.key, i.before))
                .collect::<Vec<_>>(),
        )
    };
    e.enable(of(1, json!(["~/Downloads"]), limits(3, 200)));
    assert_eq!(e.permissions("opt").grown, None, "看的就是正在用的");
    let (r, grown) = install(of(2, json!(["~/Downloads"]), limits(2, 100)));
    assert_eq!(grown, [], "数字变小了：{:?}", r.changes);
    let (_, grown) = install(of(3, json!(["~/Downloads", "~/Documents"]), limits(3, 300)));
    let keys: Vec<_> = grown.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(keys, ["fs.list:~/Documents", SEND]);
    assert!(grown[0].1.is_empty(), "原来没有");
    assert!(grown[1].1.iter().any(|b| b.contains("200")), "{grown:?}");
    // 去掉限定、改了写法的，说不准，算变大
    let (_, grown) = install(of(4, json!(["~/Downloads"]), json!({})));
    assert_eq!(grown.len(), 1);
    let mut other = limits(3, 200);
    other[SEND]["ways"][0]["method"] = json!("PUT");
    let (_, grown) = install(of(5, json!(["~/Downloads"]), other));
    assert_eq!(grown.len(), 1);
}

/// “注意”里要给了用到时才要的权限才走得通的，写明是哪一组；开关打开以后就不写了。
#[test]
fn risks_say_what_they_need() {
    let e = env(None, |_| {});
    let more = json!({"optional": {"post": {"title": "记到网站", "permissions": [SEND], "switch": "auto"}}});
    e.enable(switched(1, "list", more));
    let r = active(&e);
    assert!(!r.risks.is_empty());
    assert_eq!(r.later.len(), r.risks.len(), "{r:?}");
    assert!(
        r.later
            .iter()
            .all(|l| l.why.contains("“记到网站”") && r.risks.contains(&l.risk))
    );
    auto(&e, true);
    assert!(e.permissions("opt").later.is_empty());
}

/// 开关打开着的，在“自动同意”里照启用时给的列着。
#[test]
fn it_is_listed_as_automatic() {
    let e = env(None, |_| {});
    e.enable(switched(1, "list", json!({})));
    let items = || match e.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => {
            let all = a.apps.into_iter().flat_map(|a| a.items);
            all.filter(|i| matches!(&i.what, AutoWhat::Permission { key, .. } if key == LIST))
                .collect::<Vec<_>>()
        }
        r => panic!("{r:?}"),
    };
    assert!(items().is_empty());
    auto(&e, true);
    e.finish_pending("opt");
    let all = items();
    assert_eq!(
        (all[0].really, all[0].how),
        (Really::Auto, AgreedHow::Enabling)
    );
    ask_list(
        &e,
        Outcome::Ask {
            capability: ASK_USER.into(),
        },
    );
    assert_ne!(items()[0].really, Really::Auto);
    auto(&e, false);
    assert!(items().is_empty());
}

/// 例子里开着开关的，自己运行时写成得到了是对的；关着的仍然不对。
#[test]
fn examples_follow_the_switch() {
    let e = env(None, |_| {});
    let check = |settings: Value| {
        let mut p = switched(1, "list", json!({}));
        let requests = json!([{"capability": "fs.list", "args": {"dir": "~/Downloads"},
            "reply": {"ok": {"entries": [], "skipped": 0, "hidden": 0}}}]);
        let one = json!([{"name": "自己运行", "settings": settings, "requests": requests}]);
        p.examples = serde_json::from_value(one).unwrap();
        match e.run(Command::Check {
            package: Box::new(p),
        }) {
            Response::Checked(r) => json!(r).to_string(),
            r => panic!("{r:?}"),
        }
    };
    let no = "自己运行时一定得不到";
    let r = check(json!({}));
    assert!(r.contains(no) && r.contains(r#"auto\": \"on"#), "{r}");
    let r = check(json!({"auto": "on"}));
    assert!(!r.contains(no), "{r}");
}
