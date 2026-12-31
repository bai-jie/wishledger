use super::{
    sends::{
        KEY, always,
        others::{SAY, by, go, ready, set},
    },
    switches::{choose, whole_run},
    *,
};
use crate::{
    agent::AgentSpec,
    approver::{ASK_LLM, ASK_USER, Choice, Requester},
    auto_allowed::{AgreedHow, AutoAllowed, AutoItem, AutoWhat, FROM_APPROVAL, Really},
};

const MOVE: &str = "fs.move:~/Downloads";

fn auto(e: &Env) -> AutoAllowed {
    match e.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => a,
        r => panic!("{r:?}"),
    }
}

/// 一个应用的一条权限。
fn item(e: &Env, app: &str, key: &str) -> Option<AutoItem> {
    let a = auto(e).apps.into_iter().find(|a| a.app == app)?;
    (a.items.into_iter())
        .find(|i| matches!(&i.what, AutoWhat::Permission { key: k, .. } if k == key))
}

fn rule(outcome: Outcome, app: Option<&str>, capability: Option<&str>) -> RuleSpec {
    RuleSpec {
        outcome,
        app: app.map(Into::into),
        capability: capability.map(Into::into),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    }
}

fn ask(who: &str) -> Outcome {
    Outcome::Ask {
        capability: who.into(),
    }
}

fn add(e: &Env, rule: RuleSpec) -> i64 {
    match e.run(Command::AddRule { rule }) {
        Response::RuleAdded { rule, .. } => rule.id,
        r => panic!("{r:?}"),
    }
}

fn start(e: &Env, name: &str, allow_commands: bool) -> (i64, PathBuf) {
    let dir = e
        .root
        .path()
        .canonicalize()
        .unwrap()
        .join("home")
        .join(name);
    fs::create_dir_all(&dir).unwrap();
    let agent = AgentSpec {
        workdir: dir.display().to_string(),
        task: "改".into(),
        conversation: String::new(),
        allow_commands,
        owner_pid: None,
    };
    match e.run(Command::StartAgent { agent }) {
        Response::AgentStarted(a) => (a.run_id, dir),
        r => panic!("{r:?}"),
    }
}

/// 应用的权限：启用时同意的列得到，收紧、规则更严、放回来、停用、卸载以后都跟着变。
#[test]
fn permissions_agreed_when_enabling() {
    let e = Env::with(can_answer);
    e.file("a", "x");
    mover(&e, "mv");
    let i = item(&e, "mv", MOVE).unwrap();
    assert_eq!((i.really, i.how), (Really::Auto, AgreedHow::Enabling));
    assert_eq!((i.since, i.used.last, i.used.day), (Some(T0), None, 0));

    e.clock.fetch_add(1000, Ordering::SeqCst);
    e.trigger("mv");
    let i = item(&e, "mv", MOVE).unwrap();
    assert_eq!((i.used.last, i.used.day), (Some(T0 + 1000), 1));
    e.days_pass(2);
    let i = item(&e, "mv", MOVE).unwrap();
    assert_eq!((i.used.last, i.used.day), (Some(T0 + 1000), 0));

    // 改回每次问我：不再列，真的会问
    choose(&e, "mv", MOVE, Choice::Ask);
    assert_eq!(item(&e, "mv", MOVE), None);
    fs::rename(e.dl("b"), e.dl("a")).unwrap();
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        e.run(answer(&wait_pending(&e), true));
        t.join().unwrap();
    });
    // 放回来：什么时候、怎么同意的跟着变；问过用户的那次不算自动
    choose(&e, "mv", MOVE, Choice::Allow);
    let i = item(&e, "mv", MOVE).unwrap();
    assert_eq!(i.how, AgreedHow::Permission);
    assert_eq!(i.since, Some(T0 + 1000 + 2 * 86_400_000));
    assert_eq!(i.used.last, Some(T0 + 1000));

    // 规则更严：还列着，写明其实会问、不会做
    let id = add(&e, rule(ask(ASK_USER), None, Some("fs.*")));
    let i = item(&e, "mv", MOVE).unwrap();
    assert_eq!(i.really, Really::Ask);
    assert!(i.why.unwrap().contains(&format!("规则 {id}")));
    e.run(Command::RemoveRule { id });
    let id = add(&e, rule(Outcome::Deny, Some("mv"), None));
    assert_eq!(item(&e, "mv", MOVE).unwrap().really, Really::Deny);
    e.run(Command::RemoveRule { id });
    // 只管一部分的
    let mut part = rule(ask(ASK_USER), None, Some("fs.move"));
    part.folders = vec!["~/Downloads/in".into()];
    let id = add(&e, part);
    let i = item(&e, "mv", MOVE).unwrap();
    assert_eq!((i.really, i.partly.len()), (Really::Auto, 1), "{i:?}");
    e.run(Command::RemoveRule { id });

    e.run(Command::Disable { app: "mv".into() });
    assert!(auto(&e).apps.is_empty());
}

/// 读邮件的：打开了“像验证码的也给它看”，这一页要写明。
#[test]
fn reading_mail_and_the_switch_for_codes() {
    let (e, _) = super::mail::mail_env();
    super::mail::add(&e);
    let inbox = json!([{"setting": "inbox"}]);
    let m = json!({
        "settings": {"inbox": {"title": "邮箱", "type": "mailbox", "required": true}},
        "permissions": {"mail.list": inbox, "mail.read": inbox},
        "triggers": [{"event": "mail.received", "mailbox": inbox[0], "actor": "main"}],
    });
    e.install(package("ma", 1, m, &actor("")));
    super::mail::choose(&e, "ma", "me@example.com/INBOX");
    e.finish_pending("ma");
    let titles = || -> Vec<String> {
        (auto(&e).apps.remove(0).items.into_iter())
            .map(|i| match i.what {
                AutoWhat::Permission { title, .. } => title,
                w => panic!("{w:?}"),
            })
            .collect()
    };
    let before = titles();
    assert_eq!(before.len(), 2);
    assert!(before.iter().all(|t| !t.contains("验证码")), "{before:?}");
    let i = item(&e, "ma", "mail.read:@inbox").unwrap();
    assert_eq!(i.really, Really::Auto);
    e.run(Command::SetMailSensitive {
        app: "ma".into(),
        on: true,
    });
    let after = titles();
    assert!(after.iter().all(|t| t.contains("验证码")), "{after:?}");
}

/// 换了网站、更新了版本：没有同意过的不列，去掉了的也不列。
#[test]
fn other_places_are_not_listed_until_agreed() {
    let e = Env::new();
    let web = |version, site: &str| {
        let m = json!({"permissions": {"net.get": [{"setting": "url"}, "fixed.example.com"], "state": true},
            "settings": {"url": {"title": "网页", "type": "url", "required": true, "default": site}}});
        package("web", version, m, &actor(""))
    };
    e.enable(web(1, "https://a.example.com/"));
    let sites = |e: &Env| -> Vec<String> {
        let a = auto(e).apps.pop().unwrap();
        (a.items.iter())
            .filter_map(|i| match &i.what {
                AutoWhat::Permission { scope, .. } => scope.clone(),
                _ => None,
            })
            .collect()
    };
    assert_eq!(sites(&e), ["a.example.com", "fixed.example.com"]);
    // 换网站要重新确认：确认之前仍然是原来的
    let values = [("url".to_string(), "https://b.example.com/".to_string())];
    e.run(Command::SetSettings {
        app: "web".into(),
        values: values.into(),
    });
    assert_eq!(sites(&e), ["a.example.com", "fixed.example.com"]);
    e.clock.fetch_add(5000, Ordering::SeqCst);
    e.finish_pending("web");
    assert_eq!(sites(&e), ["b.example.com", "fixed.example.com"]);
    let i = item(&e, "web", "net.get:fixed.example.com").unwrap();
    assert_eq!(i.since, Some(T0 + 5000));
    // 更新后没有了的
    let m = json!({"permissions": {"state": true}});
    e.enable(package("web", 2, m, &actor("")));
    assert_eq!(sites(&e), [""; 0]);
    // 自己的数据不能单独关，写明原因
    assert!(item(&e, "web", "state").unwrap().fixed.is_some());
}

/// 读当场选的文件、问模型、用密钥、请求别的应用、发通知：每一种权限都编得出请求，结果是“直接做”。
#[test]
fn every_kind_of_permission_is_listed() {
    let e = Env::new();
    let provides = json!({"bb.do": {"actor": "main", "description": "做",
        "request": {"type": "object"}, "reply": true}});
    e.enable(package(
        "bb",
        1,
        json!({"provides": provides, "triggers": []}),
        &actor("return null;"),
    ));
    let m = json!({
        "permissions": {"fs.list": ["~/Downloads"], "fs.read": [{"setting": "out"}], "fs.move": ["~/Downloads"],
            "fs.read_raw": [{"picked": "file"}], "fs.create": [{"setting": "out"}], "net.get": ["*.example.com"], "notify": true, "state": true,
            "remind": true, "bb.do": true},
        "settings": {"out": {"title": "放在哪", "type": "folder", "required": true},
            "key": {"title": "密钥", "type": "secret", "required": true,
                "send_to": "a.example.com", "send_as": {"header": "X-Key"}}},
        "ui": {"actor": "main"},
        "llm_uses": {"sum": {"title": "总结"}},
    });
    let code = actor("")
        + " export async function view(): Promise<View> { return { type: 'text', text: '' }; }";
    let p = package("all", 1, m, &code);
    let keys: Vec<String> = (p.manifest.items(&Default::default()).iter())
        .map(|i| i.of.to_string())
        .collect();
    assert_eq!(keys.len(), 12, "{keys:?}");
    e.install(p);
    let secret = Command::SetSecret {
        id: None,
        title: "测试".into(),
        send_to: "a.example.com".into(),
        value: Some(crate::secrets::SecretValue("0123456789".into())),
        address: false,
    };
    let Response::Secret(secret) = e.run(secret) else {
        panic!()
    };
    let values = [("out", "~/Downloads"), ("key", &secret.id)];
    e.run(Command::SetSettings {
        app: "all".into(),
        values: values.map(|(k, v)| (k.into(), v.into())).into(),
    });
    e.finish_pending("all");
    for k in keys {
        let i = item(&e, "all", &k).unwrap_or_else(|| panic!("没有列出 {k}"));
        assert_eq!(i.really, Really::Auto, "{i:?}");
    }
}

/// agent：工作目录里的文件、允许过的命令、启动时说了命令不用问。
#[test]
fn what_an_agent_does_without_asking() {
    let e = Env::with(can_answer);
    assert!(auto(&e).agent.is_empty(), "没有用过 agent");
    let (run, dir) = start(&e, "proj", false);
    let write = Command::AgentRequest {
        run,
        capability: "fs.write".into(),
        args: json!({"path": "f", "content": "x"}),
        reason: None,
    };
    e.run(write);
    let a = auto(&e);
    let [files] = &a.agent[..] else {
        panic!("{a:?}")
    };
    let dirs = vec![dir.display().to_string()];
    assert_eq!(files.what, AutoWhat::Files { dirs });
    assert_eq!((files.really, files.used.day), (Really::Auto, 1));
    assert!(files.fixed.is_some() && a.running.is_empty());
    // 改文件先问我：读还是直接读，写的那部分写明
    let id = add(&e, rule(ask(ASK_USER), Some("agent"), Some("fs.write")));
    let a = auto(&e);
    assert_eq!(a.agent[0].really, Really::Auto);
    assert!(a.agent[0].partly[0].contains(&format!("规则 {id}")));
    e.run(Command::RemoveRule { id });

    // 批准时选了以后都允许
    let mut r = rule(Outcome::Allow, Some("agent"), Some("cmd.run"));
    r.folders = vec![dir.display().to_string()];
    r.commands = vec!["true".into()];
    r.note = FROM_APPROVAL.into();
    let id = add(&e, r);
    let a = auto(&e);
    let i = &a.agent[0];
    assert!(matches!(&i.what, AutoWhat::Rule { rule } if rule.id == id));
    assert_eq!((i.really, i.how), (Really::Auto, AgreedHow::Approving));
    assert_eq!(i.since, Some(T0));
    // 更严的规则压着它
    let strict = add(&e, rule(ask(ASK_USER), None, Some("cmd.run")));
    let i = auto(&e).agent.remove(0);
    assert_eq!(i.really, Really::Ask);
    assert!(i.why.unwrap().contains(&format!("规则 {strict}")));
    e.run(Command::RemoveRule { id: strict });
    e.run(Command::RemoveRule { id });
    assert_eq!(auto(&e).agent.len(), 1);
    // 只管文件的“允许”，和不限命令的
    add(&e, rule(Outcome::Allow, None, Some("fs.*")));
    assert_eq!(auto(&e).agent.len(), 1);
    let id = add(&e, rule(Outcome::Allow, None, None));
    let i = auto(&e).agent.remove(0);
    assert_eq!((i.really, i.how), (Really::Auto, AgreedHow::Rule));
    e.run(Command::RemoveRule { id });

    let (free, _) = start(&e, "free", true);
    let a = auto(&e);
    let [i] = &a.running[..] else { panic!("{a:?}") };
    assert!(matches!(&i.what, AutoWhat::Commands { run, .. } if *run == free));
    assert_eq!(i.really, Really::Auto);
    let id = add(&e, rule(ask(ASK_USER), Some("agent"), Some("cmd.run")));
    assert_eq!(auto(&e).running[0].really, Really::Ask);
    e.run(Command::RemoveRule { id });
    e.run(Command::EndAgent {
        run: free,
        error: None,
        says: None,
        log: String::new(),
    });
    assert!(auto(&e).running.is_empty());
}

/// 交给模型的：写明是模型在决定；收回是改成先问用户，不是删掉。
#[test]
fn rules_that_leave_it_to_the_model() {
    let e = Env::with(can_answer);
    e.file("a", "x");
    mover(&e, "mv");
    ask_rule(&e, ASK_LLM, "看着办");
    fake_llm(&e, r#"echo '{"answer":"allow","reason":"好"}'"#);
    e.trigger("mv");
    assert!(e.dl("b").exists());
    let a = auto(&e);
    let [i] = &a.model[..] else { panic!("{a:?}") };
    let AutoWhat::Rule { rule: r } = &i.what else {
        panic!()
    };
    assert_eq!((i.really, i.used.day), (Really::Model, 1));
    assert_eq!(a.decider.as_deref(), Some("/bin/sh"));
    // 应用那边也写明
    let j = item(&e, "mv", MOVE).unwrap();
    assert_eq!((j.really, j.used.day), (Really::Model, 1));

    e.run(Command::AskInstead { id: r.id });
    assert!(auto(&e).model.is_empty());
    assert_eq!(item(&e, "mv", MOVE).unwrap().really, Really::Ask);
    let x = e.fail(Command::AskInstead { id: r.id });
    assert_eq!(x.code, CommandErrorCode::NotFound);
    fs::rename(e.dl("b"), e.dl("a")).unwrap();
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        assert!(p.basis.contains("看着办") && p.asked.is_empty(), "{p:?}");
        e.run(answer(&p, false));
        t.join().unwrap();
    });
    assert!(e.dl("a").exists());
    // 卸载了的应用的规则管不到什么
    add(&e, rule(ask(ASK_LLM), Some("nobody"), None));
    assert!(auto(&e).model.is_empty());
}

/// 应别的应用的请求提交的“以后都允许”：和它自己的分开列，各数各的；请求方停用、收回了就不列。
#[test]
fn sends_for_other_apps_are_listed_apart() {
    let (_s, e) = ready(json!({}));
    let list = |e: &Env| -> Vec<(Vec<Requester>, AutoItem)> {
        let sends = auto(e).sends.into_iter();
        let one = |i: AutoItem| match &i.what {
            AutoWhat::Send { app, by, who, .. } => {
                assert_eq!((&**app, by.len()), ("relay", who.len()));
                (by.clone(), i)
            }
            w => panic!("{w:?}"),
        };
        sends.map(one).collect()
    };
    let one = by(&[("one", SAY)]);
    assert!(list(&e).is_empty());
    e.clock.fetch_add(1000, Ordering::SeqCst);
    go(&e, "one", &[always(Some(1))]);
    let [(who, i)] = &list(&e)[..] else { panic!() };
    assert_eq!((who, i.really), (&one, Really::Auto));
    assert_eq!(
        (i.since, i.how),
        (Some(T0 + 1000), AgreedHow::Approving),
        "是批准的时候选的"
    );
    assert_eq!((i.used.last, i.used.day), (None, 0), "问过的那次不算");

    // 它自己的也选了“允许”：两条，次数不混
    choose(&e, "relay", KEY, Choice::Allow);
    e.clock.fetch_add(1000, Ordering::SeqCst);
    assert_eq!(go(&e, "relay", &[]).1, 0);
    let used = |e: &Env| -> Vec<_> {
        let all = list(e).into_iter();
        all.map(|(by, i)| (by, i.used.day, i.used.last)).collect()
    };
    let first = Some(T0 + 2000);
    assert_eq!(used(&e), [(vec![], 1, first), (one.clone(), 0, None)]);
    e.clock.fetch_add(1000, Ordering::SeqCst);
    assert_eq!(go(&e, "one", &[]).1, 0);
    let both = [(vec![], 1, first), (one.clone(), 1, Some(T0 + 3000))];
    assert_eq!(used(&e), both);
    // 替它提交的次数用完了：其实会问，它自己的不受影响
    let all = list(&e);
    assert_eq!(
        (all[0].1.really, all[1].1.really),
        (Really::Auto, Really::Ask)
    );
    assert!(all[1].1.why.as_ref().unwrap().contains("到了你定的上限"));
    e.run(set(&one, always(Some(5)).1));
    assert_eq!(list(&e)[1].1.really, Really::Auto);
    let id = add(&e, rule(ask(ASK_USER), None, Some("net.send")));
    assert_eq!(list(&e)[1].1.really, Really::Ask);
    e.run(Command::RemoveRule { id });

    e.run(Command::Disable { app: "one".into() });
    assert_eq!(list(&e).len(), 1);
    e.run(Command::Enable { app: "one".into() });
    assert_eq!(list(&e).len(), 2);
    e.run(set(&one, None));
    assert_eq!(list(&e).len(), 1);
    assert_eq!(go(&e, "one", &[]).1, 1, "收回以后真的会问");
}

/// 这次运行里都允许：看得到、收得回，运行结束就没有了。
#[test]
fn whole_runs_can_be_taken_back() {
    let e = Env::with(can_answer);
    for n in ["a", "b", "c", "d"] {
        e.file(n, n);
    }
    // c 之前停一下，好在途中收回
    let body = "if ((message as any).source !== 'manual/main') return;
        for (const n of ['a', 'b', 'c', 'd']) {
          if (n === 'c') await fs.list({ dir: '~/Downloads' });
          try { await fs.move({ from: `~/Downloads/${n}`, to: `~/Downloads/${n}-done` }); } catch {}
        }";
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.move": ["~/Downloads"], "fs.list": ["~/Downloads"]}});
    e.enable(package("mv", 1, m, &actor(body)));
    choose(&e, "mv", MOVE, Choice::Ask);
    choose(&e, "mv", "fs.list:~/Downloads", Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let first = wait_pending(&e);
        e.run(whole_run(&first));
        let p = wait_pending(&e);
        assert_eq!(p.capability, "fs.list");
        let a = auto(&e);
        let [i] = &a.running[..] else { panic!("{a:?}") };
        let AutoWhat::WholeRun { request, about, .. } = &i.what else {
            panic!()
        };
        assert_eq!((*request, &**about), (first.id, "移动文件（~/Downloads）"));
        assert_eq!((i.really, i.used.day), (Really::Auto, 1));
        // 途中多了一条更严的：说明其实会问
        let id = add(&e, rule(ask(ASK_USER), None, Some("fs.move")));
        assert_eq!(auto(&e).running[0].really, Really::Ask);
        e.run(Command::RemoveRule { id });

        e.run(Command::EndWholeRun { request: first.id });
        assert!(auto(&e).running.is_empty());
        let again = Command::EndWholeRun { request: first.id };
        assert_eq!(e.fail(again).code, CommandErrorCode::NotFound);
        e.run(answer(&p, true));
        let p = wait_pending(&e);
        assert!(p.summary.contains("Downloads/c"), "{}", p.summary);
        e.run(whole_run(&p));
        t.join().unwrap();
    });
    assert!(auto(&e).running.is_empty());
    assert!(e.dl("d-done").exists());
}

/// 查不到什么时候同意的就不写。
#[test]
fn unknown_times_are_left_out() {
    let e = Env::with(can_answer);
    e.enable(package(
        "x",
        1,
        json!({"permissions": {"notify": true}}),
        &actor(""),
    ));
    let id = add(&e, rule(ask(ASK_LLM), None, Some("fs.move")));
    e.days_pass(3);
    e.run(Command::DeleteHistory {
        before: T0 + 86_400_000,
    });
    let a = auto(&e);
    assert!(matches!(&a.model[0].what, AutoWhat::Rule { rule } if rule.id == id));
    assert_eq!(a.model[0].since, None);
    assert_eq!(a.apps[0].items[0].since, None);
}

/// 页面加规则写的说明和核心认的是同一句，不然认不出是批准时选的。
#[test]
fn the_page_writes_the_same_note() {
    let page = include_str!("../web/assets/approvals.js");
    assert!(page.contains(&format!("note: \"{FROM_APPROVAL}\"")));
}
