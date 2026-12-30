//! 权限开关：收紧以后，没有哪条路绕得过去。

use super::{
    models::Fake,
    one_step::looks,
    ui::{act, see, show_ui, ui_package},
    uninstall::{look, uninstall},
    *,
};
use crate::{
    agent::AgentSpec,
    approver::{ASK_LLM, ASK_USER, Answer, BasisKind, Choice},
    capability::{Instead, for_apps},
    contract::Contract,
    failure::Place,
    manifest::PermissionItem,
    secrets::SecretValue,
    switches::PermissionEntry,
    timeline::Operation,
    types::{ErrorCode, Reply},
};

/// 某个版本里的一条；没有就是空的。
fn entry_in(e: &Env, app: &str, key: &str, active: bool) -> Option<PermissionEntry> {
    let c = Command::Permissions {
        app: app.into(),
        active,
    };
    let Ok(Response::Permissions(r)) = e.sys().execute(c) else {
        return None;
    };
    r.items.into_iter().find(|i| i.key == key)
}

fn entry(e: &Env, app: &str, key: &str) -> PermissionEntry {
    entry_in(e, app, key, false).unwrap_or_else(|| panic!("{app} 没有 {key}"))
}

pub fn change(app: &str, key: &str, choice: Choice, seen: Option<String>) -> Command {
    Command::SetPermission {
        app: app.into(),
        of: PermissionItem::from(key),
        choice,
        seen,
        per_day: None,
        lasts: None,
        only_action: None,
        active: false,
    }
}

/// 像界面那样：看过再改。
pub fn choose(e: &Env, app: &str, key: &str, choice: Choice) {
    let seen = entry_in(e, app, key, false)
        .or_else(|| entry_in(e, app, key, true))
        .and_then(|i| i.seen);
    e.run(change(app, key, choice, seen));
}

fn deny(e: &Env, app: &str, key: &str) {
    choose(e, app, key, Choice::Deny);
}

fn rules(e: &Env) -> Vec<crate::approver::Rule> {
    match e.run(Command::Rules {}) {
        Response::Rules(r) => r.into_iter().map(|r| r.rule).collect(),
        r => panic!("{r:?}"),
    }
}

fn detail(e: &Env, run: i64) -> RunDetail {
    match e.run(Command::Run { run }) {
        Response::Run(d) => *d,
        r => panic!("{r:?}"),
    }
}

fn denied_by_switch(o: &Operation) {
    assert_eq!(o.status, OperationStatus::Denied, "{o:?}");
    assert_eq!(o.basis_kind, Some(BasisKind::Switch), "{o:?}");
}

fn allow_everything(e: &Env, app: Option<&str>) {
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Allow,
            app: app.map(Into::into),
            capability: None,
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
}

const MOVE: &str = "fs.move:~/Downloads";

/// 手动触发时依次移动，`from` 到 `from-done`；失败的接着做。
fn moves(e: &Env, id: &str, names: &[&str]) {
    for n in names {
        e.file(n, n);
    }
    let body = format!(
        "if ((message as any).source !== 'manual/main') return;
         for (const n of {}) try {{ await fs.move({{ from: `~/Downloads/${{n}}`, to: `~/Downloads/${{n}}-done` }}); }} catch {{}}",
        json!(names)
    );
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.move": ["~/Downloads"]}});
    e.enable(package(id, 1, m, &actor(&body)));
}

#[test]
fn a_switch_works_at_once_and_opening_it_needs_a_look() {
    let e = Env::new();
    mover(&e, "mv");
    e.file("a", "x");
    // 用户的“允许”规则也放不开
    allow_everything(&e, Some("mv"));
    allow_everything(&e, None);
    deny(&e, "mv", MOVE);
    let d = e.trigger("mv");
    denied_by_switch(&d.operations[0]);
    let basis = d.operations[0].basis.clone().unwrap();
    assert_eq!(basis, "你把它的“移动文件”设成了“不允许”：~/Downloads");
    assert!(e.dl("a").exists());
    // 应用只知道没有得到允许
    let error = d.entry.error.unwrap();
    assert!(
        error.contains("没有得到允许") && !error.contains("你把"),
        "{error}"
    );
    let f = d.failure.unwrap();
    assert!(!f.code && f.reason.contains("移动文件"), "{f:?}");
    assert_eq!(f.go, Some(Place::Permissions("mv".into())));

    // 放回“允许”：没看过、看的是别的，都不行；也不能当规则删掉
    let seen = entry(&e, "mv", MOVE).seen;
    for bad in [None, Some("x".to_string())] {
        let x = e.fail(change("mv", MOVE, Choice::Allow, bad));
        assert_eq!(x.code, CommandErrorCode::Stale);
    }
    let id = rules(&e).iter().find(|r| r.switch.is_some()).unwrap().id;
    let x = e.fail(Command::RemoveRule { id });
    assert!(x.message.contains("权限"), "{x}");
    let as_rule = json!({"command": "add_rule", "rule": {"outcome": "allow", "app": "mv",
        "switch": {"permission": "fs.move"}}});
    assert!(serde_json::from_value::<Command>(as_rule).is_err());
    assert!(e.trigger("mv").entry.error.is_some());
    e.run(change("mv", MOVE, Choice::Allow, seen));
    assert!(e.trigger("mv").entry.error.is_none());
    assert!(e.dl("b").exists());
    assert_eq!(rules(&e).iter().filter(|r| r.switch.is_some()).count(), 0);
    // 没有这一条、没有这个应用
    for (app, key) in [("mv", "net.get:a.com"), ("agent", MOVE), ("nobody", MOVE)] {
        let x = e.fail(change(app, key, Choice::Deny, None));
        assert_eq!(x.code, CommandErrorCode::NotFound, "{app} {key}");
    }
}

#[test]
fn state_and_notify_have_fewer_choices() {
    let e = Env::new();
    let m = json!({"permissions": {"state": true, "notify": true}});
    let body =
        "try { await notify({ title: 't', body: 'b' }); } catch { return '没发'; } return '发了'";
    e.enable(package("aa", 1, m, &actor(body)));
    let state = entry(&e, "aa", "state");
    assert!(state.choices.is_empty() && state.fixed.is_some());
    for (key, choice) in [
        ("state", Choice::Deny),
        ("state", Choice::Ask),
        ("notify", Choice::Ask),
    ] {
        let x = e.fail(change("aa", key, choice, None));
        assert_eq!(x.code, CommandErrorCode::Invalid, "{key}");
    }
    assert!(rules(&e).is_empty());
    assert_eq!(says(&e.trigger("aa")), "发了");
    deny(&e, "aa", "notify");
    assert_eq!(says(&e.trigger("aa")), "没发");
}

/// 已经生成的计划：收紧不用重新确认，但执行时按新的来。
#[test]
fn a_plan_made_before_does_not_get_around_it() {
    for (choice, moved) in [(Choice::Deny, false), (Choice::Ask, true)] {
        let e = Env::new(); // 没有人能答复：确认计划就是批准，不会再问
        e.file("a.jpg", "a");
        e.install(sample("tidy-downloads"));
        e.confirm_permissions("tidy-downloads");
        let plan = e.preview("tidy-downloads");
        assert!(plan.items.iter().any(|i| i.capability == "fs.move"));
        let key = "fs.move:@folder";
        choose(&e, "tidy-downloads", key, choice);
        assert_eq!(
            e.app("tidy-downloads").next_step,
            Some(NextStep::ConfirmPlan)
        );
        let r = e.confirm(plan.id);
        assert_eq!(r.skipped.is_empty(), moved, "{r:?}");
        assert_eq!(e.dl("a.jpg").exists(), !moved);
        assert!(r.enabled);
        assert_eq!(entry(&e, "tidy-downloads", key).choice, choice);
    }
    // 预演时就收紧了的，列在做不到的里
    let e = Env::new();
    e.file("a.jpg", "a");
    e.install(sample("tidy-downloads"));
    deny(&e, "tidy-downloads", "fs.move:@folder");
    e.confirm_permissions("tidy-downloads");
    let plan = e.preview("tidy-downloads");
    assert!(plan.items.iter().all(|i| i.capability != "fs.move"));
    assert!(
        plan.problems.iter().any(|p| p.contains("fs.move")),
        "{plan:?}"
    );
    // 放回“允许”后比确认过的宽：待启用的要重新确认，旧计划不能执行
    choose(&e, "tidy-downloads", "fs.move:@folder", Choice::Allow);
    assert_eq!(
        e.app("tidy-downloads").next_step,
        Some(NextStep::ConfirmPermissions)
    );
    let x = e.fail(Command::ConfirmPlan { plan: plan.id });
    assert_eq!(x.code, CommandErrorCode::NotReady);
}

/// 已经问了、还没答复的，改成“不允许”后批准也没用；模型同意了而现在要问用户的，再问用户。
#[test]
fn a_waiting_approval_does_not_get_around_it() {
    let e = Env::with(|o| {
        can_answer(o);
        o.limits.ask_user_time = Duration::from_secs(20);
    });
    mover(&e, "mv");
    e.file("a", "x");
    choose(&e, "mv", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        assert!(p.basis.contains("每次问我"), "{}", p.basis);
        // 不用答复就结束；赶在结束之前批准的不算
        let start = std::time::Instant::now();
        deny(&e, "mv", MOVE);
        let x = e.fail(answer(&p, true));
        assert_eq!(x.code, CommandErrorCode::Stale);
        let d = t.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(pending(&e).is_empty());
        denied_by_switch(&d.operations[0]);
        let asked = &d.operations[0].asked[0];
        assert_eq!(asked.answer, Answer::NoAnswer);
        assert!(asked.reason.contains("改成了不允许"), "{asked:?}");
        let f = d.failure.unwrap();
        assert_eq!(f.go, Some(Place::Permissions("mv".into())), "{f:?}");
        assert!(f.reason.contains("不允许"), "{f:?}");
    });
    assert!(e.dl("a").exists());

    choose(&e, "mv", MOVE, Choice::Allow);
    ask_rule(&e, ASK_LLM, "");
    fake_llm(&e, r#"sleep 1; echo '{"answer":"allow","reason":"好"}'"#);
    let llm_answers = std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        std::thread::sleep(Duration::from_millis(400));
        choose(&e, "mv", MOVE, Choice::Ask);
        let p = wait_pending(&e);
        assert!(p.basis.contains("每次问我"), "{} {:?}", p.basis, p.asked);
        e.run(answer(&p, false));
        t.join().unwrap().operations[0].asked.clone()
    });
    assert_eq!(llm_answers.last().unwrap().answer, Answer::Deny);
    assert!(e.dl("a").exists());
}

/// bb 替 aa 移动文件。aa 在定时的那次请求，手动触发时也请求。
fn through(e: &Env) {
    let provides = json!({"bb.move": {"actor": "main", "description": "移走",
        "request": {"type": "object"}, "reply": true}});
    let m = json!({"provides": provides, "triggers": [],
        "permissions": {"fs.move": ["~/Downloads"]}});
    let code = "await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); return null;";
    e.enable(package("bb", 1, m, &actor(code)));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"bb.move": true}});
    e.enable(package("aa", 1, m, &actor("await request('bb.move', {});")));
}

/// 由别的应用代做的：两头各自的开关都有效，计划里的、进行到一半的也一样。
#[test]
fn another_app_does_not_get_around_it() {
    let e = Env::with(can_answer);
    e.file("a", "x");
    through(&e);
    // 启用时确认过计划，已经移过一次
    fs::rename(e.dl("b"), e.dl("a")).unwrap();
    let plan = e.preview("aa");
    let item = plan.items.iter().find(|i| i.app_id == "bb").unwrap();
    assert_eq!(item.askers[0].capability, "bb.move@1");
    deny(&e, "aa", "bb.move@1");
    let r = e.confirm(plan.id);
    assert_eq!(r.skipped.len(), 1, "{r:?}");
    assert!(e.dl("a").exists());
    let d = detail(&e, r.run_id);
    denied_by_switch(&d.operations[0]);
    let basis = d.operations[0].basis.clone().unwrap();
    assert!(basis.contains("请求它的应用 aa 的“bb.move@1”"), "{basis}");
    // 直接请求也不行，bb 根本没有运行
    let d = e.trigger("aa");
    assert_eq!(d.operations.len(), 1);
    denied_by_switch(&d.operations[0]);
    assert_eq!(d.failure.unwrap().go, Some(Place::Permissions("aa".into())));

    // bb 正做到一半，aa 那头关了
    choose(&e, "aa", "bb.move@1", Choice::Allow);
    choose(&e, "bb", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("aa"));
        let p = wait_pending(&e);
        assert_eq!(p.app, "bb");
        deny(&e, "aa", "bb.move@1");
        e.fail(answer(&p, true));
        let d = t.join().unwrap();
        let o = d.operations.iter().find(|o| o.app_id == "bb").unwrap();
        denied_by_switch(o);
        let f = detail(&e, o.run_id).failure.unwrap();
        assert_eq!(f.go, Some(Place::Permissions("aa".into())), "{f:?}");
    });
    // bb 自己那头关了
    choose(&e, "aa", "bb.move@1", Choice::Allow);
    deny(&e, "bb", MOVE);
    let d = e.trigger("aa");
    assert!(matches!(d.failure.unwrap().go, Some(Place::Run(_))));
    assert!(e.dl("a").exists());
}

/// 请求排在 bb 换版本的后面：轮到时按新版本做，不照旧的权限；能力变了就不做。
#[test]
fn a_request_that_waited_uses_the_version_of_now() {
    let bb = |version, reply: Value| {
        let m = json!({
            "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true,
                "default": "~/Downloads"}},
            "provides": {"bb.move": {"actor": "main", "description": "移走",
                "request": {"type": "object"}, "reply": reply}},
            "triggers": [], "permissions": {"fs.move": [{"setting": "folder"}]}});
        let code = "await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); return null;";
        package("bb", version, m, &actor(code))
    };
    for (preview, new_version) in [(false, false), (true, false), (false, true), (true, true)] {
        let e = Env::new();
        fs::create_dir(e.dl("in")).unwrap();
        e.enable(bb(1, json!(true)));
        let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
            "permissions": {"bb.move": true}});
        let code = "try { await request('bb.move', {}); return 'ok'; }
            catch (e) { return (e as RequestError).code; }";
        e.enable(package("aa", 1, m, &actor(code)));
        e.file("a", "x");
        if new_version {
            e.install(bb(2, json!({"type": "null"})));
        } else {
            e.run(Command::SetSettings {
                app: "bb".into(),
                values: [("folder".to_string(), "~/Downloads/in".to_string())].into(),
            });
        }
        let core = e.sys().core();
        std::thread::scope(|s| {
            let busy = core.locks.acquire("bb/main", core.new_chain()).ok();
            let t = s.spawn(|| match preview {
                true => {
                    let plan = e.preview("aa");
                    assert!(plan.items.is_empty(), "{plan:?}");
                    detail(&e, plan.run_id)
                }
                false => e.trigger("aa"),
            });
            let start = std::time::Instant::now();
            while core.locks.waiting("bb/main") == 0 {
                assert!(start.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(5));
            }
            // 正式启用要等 aa 做完（它占着自己），所以直接换上
            let swapped = core.update_app("bb", |_, a| {
                a.active = a.pending.take().map(|p| p.config);
                Ok(())
            });
            swapped.unwrap();
            drop(busy);
            let d = t.join().unwrap();
            let asked = d.operations.iter().find(|o| o.capability == "bb.move@1");
            let code = asked.unwrap().code;
            if new_version {
                assert_eq!(code, Some(ErrorCode::Changed), "{d:?}");
                assert!(d.operations.iter().all(|o| o.app_id == "aa"), "{d:?}");
            } else {
                assert_eq!(code, Some(ErrorCode::Failed), "{d:?}");
                let moved = d.operations.iter().find(|o| o.app_id == "bb").unwrap();
                assert_eq!(moved.code, Some(ErrorCode::Denied), "{d:?}");
            }
        });
        assert!(e.dl("a").exists() && !e.dl("b").exists());
    }
}

/// 计划里 aa→bb→cc 的那一项：中间的 bb 停用、换了版本、收紧或卸载了，也不能做。
#[test]
fn a_plan_checks_the_app_in_the_middle() {
    let new = || {
        let e = Env::new();
        e.file("a", "x");
        let app = |id: &str, version, m: Value, code: &str| package(id, version, m, &actor(code));
        let provides = |c: &str| json!({c: {"actor": "main", "description": "移走", "request": {"type": "object"}, "reply": true}});
        e.enable(app(
            "cc",
            1,
            json!({"provides": provides("cc.move"), "triggers": [], "permissions": {"fs.move": ["~/Downloads"]}}),
            "await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); return null;",
        ));
        let middle = |version| {
            app(
                "bb",
                version,
                json!({"provides": provides("bb.move"), "triggers": [], "permissions": {"cc.move": true}}),
                "await request('cc.move', {}); return null;",
            )
        };
        e.enable(middle(1));
        e.enable(app(
            "aa",
            1,
            json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}], "permissions": {"bb.move": true}}),
            "await request('bb.move', {});",
        ));
        // 启用时确认过计划，已经移过一次
        fs::rename(e.dl("b"), e.dl("a")).unwrap();
        let plan = e.preview("aa");
        let chain: Vec<_> = (plan.items[0].askers.iter())
            .map(|a| (a.app_id.as_str(), a.app_version, a.capability.as_str()))
            .collect();
        assert_eq!(chain, [("aa", 1, "bb.move@1"), ("bb", 1, "cc.move@1")]);
        (e, plan.id, middle(2))
    };
    let skipped = |e: &Env, plan: i64| {
        let r = e.confirm(plan);
        assert!(r.done.is_empty() && r.skipped.len() == 1, "{r:?}");
        assert!(e.dl("a").exists());
        (r.skipped[0].reason.clone(), r.run_id)
    };

    let (e, plan, _) = new();
    e.run(Command::Disable { app: "bb".into() });
    // 选用的停用了，整份计划都不能做
    let x = e.fail(Command::ConfirmPlan { plan });
    assert_eq!(x.code, CommandErrorCode::NotReady);
    assert!(e.dl("a").exists());

    let (e, plan, newer) = new();
    e.enable(newer);
    let (why, _) = skipped(&e, plan);
    assert_eq!(why, "请求它的应用 bb 已停用或换了版本");

    let (e, plan, _) = new();
    deny(&e, "bb", "cc.move@1");
    let (_, run) = skipped(&e, plan);
    let d = detail(&e, run);
    denied_by_switch(&d.operations[0]);
    let basis = d.operations[0].basis.clone().unwrap();
    assert!(basis.contains("请求它的应用 bb 的“cc.move@1”"), "{basis}");

    // 卸载了：计划作废
    let (e, plan, _) = new();
    uninstall(&e, "bb", false);
    let x = e.fail(Command::ConfirmPlan { plan });
    assert_eq!(x.code, CommandErrorCode::NotFound);
    assert!(e.dl("a").exists());

    // 都没变就照做
    let (e, plan, _) = new();
    assert_eq!(e.confirm(plan).done.len(), 1);
    assert!(e.dl("b").exists());
}

#[test]
fn undoing_and_agents_are_not_affected() {
    let e = Env::with(can_answer);
    mover(&e, "mv");
    e.file("a", "x");
    let run = e.trigger("mv").entry.run_id.unwrap();
    deny(&e, "mv", MOVE);
    assert_eq!(e.undo(run).done.len(), 1);
    assert!(e.dl("a").exists());

    let dir = e.root.path().canonicalize().unwrap().join("home/proj");
    fs::create_dir(&dir).unwrap();
    let agent = AgentSpec {
        workdir: dir.display().to_string(),
        task: "改".into(),
        conversation: String::new(),
        allow_commands: false,
        owner_pid: None,
    };
    let Response::AgentStarted(a) = e.run(Command::StartAgent { agent }) else {
        panic!()
    };
    let write = |n: &str| Command::AgentRequest {
        run: a.run_id,
        capability: "fs.write".into(),
        args: json!({"path": n, "content": "x"}),
        reason: None,
    };
    e.run(write("f"));
    assert!(dir.join("f").exists());
    // agent 的请求不能选“这次运行里都允许”
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: ASK_USER.into(),
            },
            app: Some("agent".into()),
            capability: Some("fs.write".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    std::thread::scope(|s| {
        let t = s.spawn(|| e.run(write("g")));
        let p = wait_pending(&e);
        assert_eq!(p.whole_run, None);
        assert_eq!(e.fail(whole_run(&p)).code, CommandErrorCode::Invalid);
        e.run(answer(&p, true));
        t.join().unwrap();
    });
    assert!(dir.join("g").exists());
    // 等批准时加了拒绝规则：马上结束，告诉 agent 是哪条规则，不说成是它改的
    std::thread::scope(|s| {
        let t = s.spawn(|| e.run(write("h")));
        wait_pending(&e);
        let start = std::time::Instant::now();
        let Response::RuleAdded { rule, .. } = e.run(Command::AddRule {
            rule: RuleSpec {
                outcome: Outcome::Deny,
                app: Some("agent".into()),
                capability: Some("fs.write".into()),
                folders: vec![],
                domains: vec![],
                commands: vec![],
                note: "先别写".into(),
            },
        }) else {
            panic!()
        };
        let Response::Reply(Reply::Error(r)) = t.join().unwrap() else {
            panic!()
        };
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(r.code, ErrorCode::Denied);
        let want = format!("规则 {}", rule.id);
        assert!(
            r.message.contains(&want) && r.message.contains("先别写"),
            "{r:?}"
        );
        assert!(!r.message.contains("你"), "{r:?}");
    });
    assert!(!dir.join("h").exists());
}

pub fn whole_run(p: &crate::asking::PendingApproval) -> Command {
    let mut c = answer(p, true);
    if let Command::Answer { whole_run, .. } = &mut c {
        *whole_run = true;
    }
    c
}

#[test]
fn redirects_and_secrets_are_covered() {
    let s = site();
    let e = Env::with(|o| o.net.test_server = Some(s.addr));
    {
        let mut p = s.pages.lock().unwrap();
        p.insert("/ok".into(), html("好"));
        p.insert("/other".into(), redirect("http://b.example.com/ok"));
    }
    let body = r#"
      const out = [];
      for (const [p, secret] of [["ok", ""], ["other", ""], ["ok", context.settings.key]])
        try { out.push((await net.get({ url: "http://a.example.com/" + p, ...(secret ? { secret } : {}) })).body); }
        catch (e) { out.push((e as RequestError).code); }
      return out.join();"#;
    let m = json!({
        "settings": {"key": {"title": "接口密钥", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": {"header": "X-Key"}}},
        "permissions": {"net.get": ["a.example.com", "*.example.com"]}
    });
    e.install(package("web", 1, m, &actor(body)));
    let secret = Command::SetSecret {
        id: None,
        title: "测试".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue("0123456789".into())),
        address: false,
    };
    let Response::Secret(k) = e.run(secret) else {
        panic!()
    };
    e.run(Command::SetSettings {
        app: "web".into(),
        values: [("key".to_string(), k.id)].into(),
    });
    e.finish_pending("web");
    assert_eq!(says(&e.trigger("web")), "好,好,好");
    // 带着密钥的整个不发，不会去掉密钥照发
    deny(&e, "web", "secret:@key");
    let before = s.hits.lock().unwrap().len();
    let d = e.trigger("web");
    assert_eq!(says(&d), "好,好,denied");
    assert_eq!(s.hits.lock().unwrap().len(), before + 3);
    denied_by_switch(&d.operations[2]);
    let basis = d.operations[2].basis.clone().unwrap();
    assert_eq!(basis, "你把它的“用密钥”设成了“不允许”：接口密钥");
    choose(&e, "web", "secret:@key", Choice::Allow);
    // 两条都管得到 a，关了宽的那条，a 也不行，重定向过去也不行
    deny(&e, "web", "net.get:*.example.com");
    assert_eq!(says(&e.trigger("web")), "denied,denied,denied");
    let narrow = entry(&e, "web", "net.get:a.example.com");
    assert!(narrow.stricter[0].text.contains("这里也算"), "{narrow:?}");
    choose(&e, "web", "net.get:*.example.com", Choice::Allow);
    deny(&e, "web", "net.get:a.example.com");
    assert_eq!(says(&e.trigger("web")), "denied,denied,denied");
    assert!(s.hits.lock().unwrap().iter().all(|h| !h.is_empty()));
}

#[test]
fn a_redirect_to_a_closed_site_is_not_followed() {
    let s = site();
    let e = Env::with(|o| o.net.test_server = Some(s.addr));
    (s.pages.lock().unwrap()).insert("/go".into(), redirect("http://b.example.com/ok"));
    let body = "try { return String((await net.get({ url: 'http://a.example.com/go' })).status); }
        catch (e) { return (e as RequestError).code; }";
    let m = json!({"permissions": {"net.get": ["a.example.com", "b.example.com"]}});
    e.enable(package("web", 1, m, &actor(body)));
    deny(&e, "web", "net.get:b.example.com");
    s.hits.lock().unwrap().clear();
    assert_eq!(says(&e.trigger("web")), "denied");
    assert_eq!(*s.hits.lock().unwrap(), ["a.example.com/go"]);
}

/// 重定向再问时，写明从哪里到哪里和完整的新网址；网址不同就是另一份请求。
#[test]
fn a_redirect_is_asked_with_the_whole_url() {
    let s = site();
    let e = Env::with(|o| {
        can_answer(o);
        o.net.test_server = Some(s.addr);
    });
    let to = "http://b.example.com/ok?token=abc&next=%2Fpay";
    {
        let mut p = s.pages.lock().unwrap();
        p.insert("/go".into(), redirect(to));
        p.insert("/ok?token=abc&next=%2Fpay".into(), html("好"));
    }
    let body = "if ((message as any).source !== 'manual/main') return;
        try { return (await net.get({ url: 'http://a.example.com/go' })).body; }
        catch (e) { return (e as RequestError).code; }";
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.get": ["*.example.com"]}});
    e.enable(package("web", 1, m, &actor(body)));
    choose(&e, "web", "net.get:*.example.com", Choice::Ask);
    for allow in [true, false] {
        s.hits.lock().unwrap().clear();
        std::thread::scope(|scope| {
            let t = scope.spawn(|| e.trigger("web"));
            let p = wait_pending(&e);
            assert_eq!(p.summary, "读取 http://a.example.com/go");
            e.run(answer(&p, true));
            let p = wait_pending(&e);
            let want = format!("从 http://a.example.com/go 重定向到 {to}");
            assert_eq!(p.summary, want);
            let mut other = p.clone();
            other.summary = want.replace("abc", "abd");
            assert_ne!(crate::asking::digest(&other, &other.args), p.digest);
            e.run(answer(&p, allow));
            let d = t.join().unwrap();
            assert_eq!(says(&d), if allow { "好" } else { "denied" });
        });
        assert_eq!(s.hits.lock().unwrap().len(), 1 + usize::from(allow));
    }
}

/// 前一个网站可以把密钥告诉后一个：后面的重定向里出现密钥，一样不跟随，也不显示。
#[test]
fn a_key_in_a_later_redirect_is_not_followed_or_shown() {
    let s = site();
    let e = Env::with(|o| {
        can_answer(o);
        o.net.test_server = Some(s.addr);
    });
    {
        let mut p = s.pages.lock().unwrap();
        p.insert("/one".into(), redirect("http://b.example.com/two"));
        p.insert(
            "/two".into(),
            redirect("http://b.example.com/ok?k=0123456789"),
        );
    }
    let body = "try { await net.get({ url: 'http://a.example.com/one', secret: context.settings.key }); return 'ok'; }
        catch (e) { return (e as RequestError).message; }";
    let m = json!({
        "settings": {"key": {"title": "接口密钥", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": {"header": "X-Key"}}},
        "permissions": {"net.get": ["a.example.com", "*.example.com"]}
    });
    e.install(package("web", 1, m, &actor(body)));
    let secret = Command::SetSecret {
        id: None,
        title: "测试".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue("0123456789".into())),
        address: false,
    };
    let Response::Secret(k) = e.run(secret) else {
        panic!()
    };
    e.run(Command::SetSettings {
        app: "web".into(),
        values: [("key".to_string(), k.id)].into(),
    });
    e.finish_pending("web");
    let d = e.trigger("web");
    assert_eq!(says(&d), "b.example.com 想在重定向里带上密钥，没有跟随");
    assert!(!format!("{d:?}").contains("0123456789"));
    assert!(s.hits.lock().unwrap().iter().all(|h| !h.contains("/ok")));
}

#[test]
fn each_use_of_the_model_has_its_own_switch() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let ask = |what: &str| format!("llm.ask({{ use: '{what}', instructions: '做' }})");
    let body = format!(
        "if (!(await state.get({{ key: 'on' }})).value) {{ await state.set({{ key: 'on', value: 1 }}); return; }}
         const out = [];
         for (const f of [() => {}, () => {}]) try {{ out.push((await f()).text); }} catch (e) {{ out.push((e as RequestError).code); }}
         return out.join();",
        ask("sort"),
        ask("write")
    );
    let m = json!({"llm_uses": {"sort": {"title": "分类"}, "write": {"title": "写总结"}},
        "permissions": {"state": true}});
    e.enable(package("notes", 1, m, &actor(&body)));
    deny(&e, "notes", "llm.ask:sort");
    f.says("总结");
    let d = e.trigger("notes");
    assert_eq!(says(&d), "denied,总结");
    let o = (d.operations.iter()).find(|o| o.status == OperationStatus::Denied);
    assert!(o.unwrap().basis.as_ref().unwrap().ends_with("：分类"));
    assert_eq!(f.asked().len(), 1);
    // 正在问的也停下，不等它答完
    choose(&e, "notes", "llm.ask:sort", Choice::Allow);
    deny(&e, "notes", "llm.ask:write");
    f.says("慢慢答");
    f.delay.store(8000, Ordering::SeqCst);
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("notes"));
        while f.asked().len() < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
        deny(&e, "notes", "llm.ask:sort");
        assert_eq!(says(&t.join().unwrap()), "denied,denied");
    });
    assert!(start.elapsed() < Duration::from_secs(7), "等到它答完了");
}

const CHOSEN: &str = "fs.list:@folder";

fn lister(version: u32, setting: &str) -> Package {
    let m = json!({
        "settings": {setting: {"title": "文件夹", "type": "folder", "required": true, "default": "~/Downloads"}},
        "permissions": {"fs.list": [{"setting": setting}]}
    });
    let body = format!(
        "try {{ return String((await fs.list({{ dir: context.settings.{setting} }})).entries.length); }} catch (e) {{ return (e as RequestError).code; }}"
    );
    package("ls", version, m, &actor(&body))
}

/// 开关记的是哪一条，不是哪里：设置换了接着管；换了写法对不上，就要重新看。
#[test]
fn it_follows_settings_and_mismatches_are_shown_again() {
    let e = Env::new();
    fs::create_dir(e.dl("in")).unwrap();
    e.enable(lister(1, "folder"));
    deny(&e, "ls", CHOSEN);
    e.run(Command::SetSettings {
        app: "ls".into(),
        values: [("folder".to_string(), "~/Downloads/in".to_string())].into(),
    });
    e.finish_pending("ls");
    assert_eq!(says(&e.trigger("ls")), "denied");
    // 只是换了代码：开关接着有效，不用重新看
    let mut p = lister(2, "folder");
    p.sources.get_mut("main").unwrap().push_str("// 新的");
    e.install(p);
    let r = e.permissions("ls");
    assert!(!r.needs_confirmation && r.unmatched.is_empty());
    e.finish_pending("ls");
    assert_eq!(says(&e.trigger("ls")), "denied");
    // 设置改了名：范围没变，也要重新看，并说明为什么
    e.install(lister(3, "place"));
    e.run(Command::SetSettings {
        app: "ls".into(),
        values: [("place".to_string(), "~/Downloads/in".to_string())].into(),
    });
    let r = e.permissions("ls");
    assert!(r.needs_confirmation);
    assert!(
        r.unmatched[0].contains("不允许") && r.unmatched[0].contains("folder"),
        "{:?}",
        r.unmatched
    );
    let item = entry(&e, "ls", "fs.list:@place");
    assert!(item.added && item.choice == Choice::Allow && !item.in_use);
    // 看的时候，正在用的那条还能改，两边各是各的
    assert_eq!(
        entry_in(&e, "ls", CHOSEN, true).unwrap().choice,
        Choice::Deny
    );
    e.finish_pending("ls");
    assert_eq!(says(&e.trigger("ls")), "0");
    // 换回以前用过的版本：比现在严，也要看一眼
    e.run(Command::Rollback {
        app: "ls".into(),
        version: 2,
    });
    assert!(e.app("ls").pending.is_some());
    e.finish_pending("ls");
    assert_eq!(says(&e.trigger("ls")), "denied");
}

/// 更新时新旧版本都有的一条，改了对正在用的也马上生效。
#[test]
fn a_shared_item_changes_both_versions() {
    let e = Env::new();
    e.enable(lister(1, "folder"));
    let mut p = lister(2, "folder");
    p.manifest.permissions.insert(
        "net.get".into(),
        serde_json::from_value(json!(["a.example.com"])).unwrap(),
    );
    e.install(p);
    e.confirm_permissions("ls");
    assert!(entry(&e, "ls", CHOSEN).in_use);
    assert!(entry(&e, "ls", "net.get:a.example.com").added);
    deny(&e, "ls", CHOSEN);
    assert_eq!(says(&e.trigger("ls")), "denied", "运行的是版本 1");
    // 收紧不用再确认
    assert_eq!(e.app("ls").next_step, Some(NextStep::Preview));
    choose(&e, "ls", CHOSEN, Choice::Allow);
    assert_eq!(e.app("ls").next_step, Some(NextStep::ConfirmPermissions));
}

#[test]
fn one_step_enabling_counts_them() {
    let e = Env::new();
    let code = "export async function view(): Promise<View> { return { type: 'button', label: '通知', action: { name: 'go' } }; }
        export async function act() { await notify({ title: 't', body: 'b' }); }";
    let m = json!({"notify": true, "event.emit": ["panel.done"]});
    e.install(ui_package("panel", m, code));
    looks(&e, "panel").unwrap();
    let before = e.permissions("panel").one_step.unwrap();
    deny(&e, "panel", "notify");
    let x = e.agree("panel", &before).unwrap_err();
    assert_eq!(x.code, CommandErrorCode::Stale);
    let now = e.permissions("panel").one_step.unwrap();
    let run = e.agree("panel", &now).unwrap().run_id;
    let start = (e.records(RecordType::RunStart).into_iter()).find(|r| r.id == run);
    assert_eq!(
        start.unwrap().body["agreed"]["switches"][0],
        "发通知：不允许"
    );
    // 界面里点出来的也受管，画界面不受影响
    see(&e, "panel").unwrap();
    let d = act(&e, "panel", "go", Value::Null, json!({})).unwrap();
    denied_by_switch(&d.operations[0]);
    show_ui(
        &e,
        "quiet",
        json!({"state": true}),
        "return { type: 'text', text: '在' };",
    );
}

#[test]
fn uninstalling_forgets_them() {
    let e = Env::new();
    e.enable(lister(1, "folder"));
    let before = look(&e, "ls");
    deny(&e, "ls", CHOSEN);
    // 看过之后改了：重新看
    let c = Command::Uninstall {
        app: "ls".into(),
        digest: before.digest,
        contents: false,
    };
    assert_eq!(e.fail(c).code, CommandErrorCode::Stale);
    assert_eq!(look(&e, "ls").rules.len(), 1);
    uninstall(&e, "ls", false);
    assert!(rules(&e).is_empty());
    e.enable(lister(1, "folder"));
    assert_eq!(entry(&e, "ls", CHOSEN).choice, Choice::Allow);
}

/// 有一次没等到，后面的不再各等一遍（D215）。
#[test]
fn one_missed_answer_ends_the_asking() {
    let e = Env::with(|o| {
        can_answer(o);
        o.limits.ask_user_time = Duration::from_millis(1500);
    });
    moves(&e, "mv", &["a", "b", "c", "d"]);
    choose(&e, "mv", MOVE, Choice::Ask);
    let start = std::time::Instant::now();
    // 桌面版看的列表里只出现过问了的那一个，过期就没了
    let mut waited = vec![];
    let d = std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        while !t.is_finished() {
            waited.extend(e.sys().waiting().into_iter().map(|w| w.id));
            std::thread::sleep(Duration::from_millis(5));
        }
        t.join().unwrap()
    });
    waited.dedup();
    assert_eq!(waited, [d.operations[0].request_id]);
    assert!(e.sys().waiting_ids().is_empty());
    assert!(start.elapsed() < Duration::from_secs(5), "每个都等了");
    assert_eq!(d.operations.len(), 4);
    for o in &d.operations {
        assert_eq!(o.asked[0].answer, Answer::NoAnswer);
        assert_eq!(o.status, OperationStatus::Denied);
    }
    let last = &d.operations[3].asked[0].reason;
    assert!(last.contains("没有再问"), "{last}");
    let f = d.failure.unwrap();
    assert!(f.reason.contains("没有等到"), "{f:?}");
    assert_eq!(f.go, Some(Place::Approvals));
    // 下一次运行照样问；规则引起的询问也一样
    choose(&e, "mv", MOVE, Choice::Allow);
    ask_rule(&e, ASK_USER, "");
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        e.run(answer(&p, true));
        let d = t.join().unwrap();
        assert_eq!(d.operations[0].status, OperationStatus::Succeeded);
        assert_eq!(d.operations[1].asked[0].answer, Answer::NoAnswer);
    });
}

/// “这次运行里，这一条都允许”：只管这一次、这一条（D217）。
#[test]
fn allowing_the_whole_run_covers_only_this_item() {
    let e = Env::with(can_answer);
    fs::create_dir(e.dl("in")).unwrap();
    for n in ["a", "b", "in/c", "d"] {
        e.file(n, n);
    }
    let body = "if ((message as any).source !== 'manual/main') return;
        for (const n of ['a', 'b', 'in/c', 'd']) try { await fs.move({ from: `~/Downloads/${n}`, to: `~/Downloads/${n}-done` }); } catch {}";
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.move": ["~/Downloads", "~/Downloads/in"]}});
    e.enable(package("mv", 1, m, &actor(body)));
    choose(&e, "mv", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        assert_eq!(p.whole_run.as_deref(), Some("移动文件（~/Downloads）"));
        // 拒绝时不能选
        let mut bad = whole_run(&p);
        if let Command::Answer { allow, .. } = &mut bad {
            *allow = false;
        }
        assert_eq!(e.fail(bad).code, CommandErrorCode::Invalid);
        e.run(whole_run(&p));
        // b 不再问；in/c 还碰到另一条，照样问
        let p = wait_pending(&e);
        assert!(p.summary.contains("in/c"), "{}", p.summary);
        // 桌面版看的列表里，放行了的不再出现
        assert_eq!(e.sys().waiting_ids(), [p.id]);
        assert_eq!(e.sys().waiting()[0].id, p.id);
        // 途中改成“不允许”，说过的就不算了
        deny(&e, "mv", MOVE);
        e.fail(answer(&p, true));
        let d = t.join().unwrap();
        let ok: Vec<_> = (d.operations.iter())
            .map(|o| o.status == OperationStatus::Succeeded)
            .collect();
        assert_eq!(ok, [true, true, false, false]);
        assert!(d.operations[1].asked[0].reason.contains("都允许"));
    });
    // 只到那次运行结束
    choose(&e, "mv", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        e.run(whole_run(&p));
        t.join().unwrap();
    });
}

/// 别的应用引起的：写明是谁，“都允许”也只管它引起的。
#[test]
fn a_request_caused_by_another_app_says_so() {
    let e = Env::with(can_answer);
    for n in ["a", "b", "c"] {
        e.file(n, n);
    }
    let provides = |id: &str| {
        json!({id: {"actor": "main", "description": "移走",
            "request": {"type": "object", "properties": {"n": {"type": "string"}},
                "required": ["n"], "additionalProperties": false}, "reply": true}})
    };
    let m = json!({"provides": provides("bb.move"), "triggers": [],
        "permissions": {"fs.move": ["~/Downloads"]}});
    let code = "const { n } = (message as any).args;
        await fs.move({ from: `~/Downloads/${n}`, to: `~/Downloads/${n}-done` }); return null;";
    e.enable(package("bb", 1, m, &actor(code)));
    let m = json!({"provides": provides("cc.move"), "triggers": [],
        "permissions": {"bb.move": true}});
    let code = "await request('bb.move', { n: (message as any).args.n }); return null;";
    e.enable(package("cc", 1, m, &actor(code)));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"bb.move": true, "cc.move": true}});
    let code = "if ((message as any).source !== 'manual/main') return;
        await request('bb.move', { n: 'a' });
        await request('bb.move', { n: 'b' });
        await request('cc.move', { n: 'c' });";
    e.enable(package("aa", 1, m, &actor(code)));
    choose(&e, "bb", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("aa"));
        let p = wait_pending(&e);
        assert_eq!((p.app.as_str(), &p.askers[..]), ("bb", &["aa".into()][..]));
        // 是看过的内容的一部分，也会显示出来
        assert!(serde_json::to_value(&p).unwrap()["askers"] == json!(["aa"]));
        let mut other = p.clone();
        other.askers.clear();
        assert_ne!(crate::asking::digest(&other, &other.args), p.digest);
        assert_eq!(crate::asking::digest(&p, &p.args), p.digest);
        let from = &e.sys().waiting()[0].from;
        assert!(
            from.contains("（bb），由应用“") && from.contains("（aa）引起"),
            "{from}"
        );
        e.run(whole_run(&p));
        // b 不再问；经过 cc 的是另一回事，照样问
        let p = wait_pending(&e);
        assert!(p.summary.contains("Downloads/c"), "{}", p.summary);
        assert_eq!(p.askers, ["aa", "cc"]);
        assert!(e.dl("b-done").exists());
        e.run(answer(&p, true));
        assert!(t.join().unwrap().failure.is_none());
    });
    assert!(e.dl("c-done").exists());
}

/// 又多出一条要求询问的规则，说过的“都允许”不包括它。
#[test]
fn a_new_rule_asks_again_within_the_run() {
    let e = Env::with(can_answer);
    moves(&e, "mv", &["a", "b", "c"]);
    choose(&e, "mv", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        ask_rule(&e, ASK_USER, "再看看");
        e.run(whole_run(&p));
        let p = wait_pending(&e);
        e.run(whole_run(&p));
        let d = t.join().unwrap();
        assert!((d.operations.iter()).all(|o| o.status == OperationStatus::Succeeded));
        assert_eq!(e.records(RecordType::Ask).len(), 2);
    });
}

/// “注意”按清单算，关了的只注明；别的应用的标识不变（D216）。
#[test]
fn risks_ignore_switches_but_say_what_is_closed() {
    let e = Env::new();
    let m = json!({"permissions": {"fs.list": ["~/Downloads"], "net.get": ["a.example.com"], "aa.keep": true}});
    let web = package("web", 1, m, &actor(""));
    let provides = json!({"aa.keep": {"actor": "main", "description": "测试",
        "request": {}, "reply": {}}});
    e.enable(package(
        "aa",
        1,
        json!({"provides": provides, "triggers": [], "permissions": {"state": true}}),
        &actor("return null"),
    ));
    e.enable(web);
    let (web, aa) = (e.permissions("web"), e.permissions("aa"));
    assert!(web.closed.is_empty() && !aa.risks.is_empty());
    deny(&e, "web", "net.get:a.example.com");
    let (web2, aa2) = (e.permissions("web"), e.permissions("aa"));
    assert_eq!((&web2.risks, &aa2.risks), (&web.risks, &aa.risks));
    assert_eq!(aa2.digest, aa.digest);
    assert_ne!(web2.digest, web.digest);
    let own = web2
        .closed
        .iter()
        .find(|c| c.risk.contains("联网"))
        .unwrap();
    assert!(own.why.contains("“读取网页”"), "{own:?}");
    let theirs = aa2.closed.iter().find(|c| c.risk.contains("网上"));
    assert!(theirs.unwrap().why.contains("别的应用"));
    // 放回来时要再看的正是这些
    let item = entry(&e, "web", "net.get:a.example.com");
    assert!(item.opens.iter().any(|r| r.contains("联网")), "{item:?}");
    // 看过之后又多了一个应用，走得通的多了：重新看
    let mut p = lister(1, "folder");
    ask_for(&mut p, "aa.keep");
    e.enable(p);
    let stale = change("web", "net.get:a.example.com", Choice::Allow, item.seen);
    assert_eq!(e.fail(stale).code, CommandErrorCode::Stale);
    choose(&e, "web", "net.get:a.example.com", Choice::Allow);
    assert!(e.permissions("web").closed.is_empty());
}

#[test]
fn stricter_rules_and_runs_on_its_own_are_mentioned() {
    let e = Env::new();
    e.install(sample("tidy-downloads"));
    let item = entry(&e, "tidy-downloads", "fs.move:@folder");
    assert_eq!(item.title, "移动文件");
    assert!(
        item.if_ask[0].contains("每天 21:00 会自己运行") && item.if_ask[0].contains("5 分钟"),
        "{:?}",
        item.if_ask
    );
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Deny,
            app: None,
            capability: Some("fs.*".into()),
            folders: vec!["~/Downloads/private".into()],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    let item = entry(&e, "tidy-downloads", "fs.move:@folder");
    assert_eq!(item.stricter.len(), 1);
    assert!(item.stricter[0].rule.is_some() && item.stricter[0].text.contains("一部分"));
    assert!(entry(&e, "tidy-downloads", "notify").stricter.is_empty());
}

/// 被挡住以后，应用没料到，抛出引擎的错：原因是被挡住，不是代码写错了。
#[test]
fn being_blocked_is_the_reason_even_if_the_code_then_breaks() {
    let e = Env::new();
    let body = "if ((message as any).source !== 'manual/main') return;
        let r: any; try { r = await fs.list({ dir: '~/Downloads' }); } catch {}
        return String(r.entries.length);";
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.list": ["~/Downloads"]}});
    e.enable(package("ls", 1, m, &actor(body)));
    deny(&e, "ls", "fs.list:~/Downloads");
    let d = e.trigger("ls");
    assert!(crate::failure::engine_error(&d.entry.error.unwrap()));
    let f = d.failure.unwrap();
    assert!(!f.code, "{f:?}");
    assert_eq!(f.go, Some(Place::Permissions("ls".into())));
}

fn contract(e: &Env, capability: &str, app: Option<&str>) -> Contract {
    let c = Command::Contract {
        capability: capability.into(),
        app: app.map(Into::into),
    };
    match e.run(c) {
        Response::Contract(c) => *c,
        r => panic!("{r:?}"),
    }
}

#[test]
fn builtin_contracts_come_from_the_definitions() {
    let e = Env::new();
    for c in crate::capability::CAPABILITIES {
        assert!(!c.title.is_empty());
        for u in c.unrecorded {
            let s = if u.reply { (c.reply)() } else { (c.request)() };
            assert!(
                s["properties"][u.field].is_object(),
                "{} {}",
                c.name,
                u.field
            );
        }
        let k = contract(&e, c.name, None);
        let marked = |f: &[crate::contract::ContractField]| {
            f.iter().filter(|f| f.unrecorded.is_some()).count()
        };
        assert_eq!(
            marked(&k.request) + marked(&k.reply),
            c.unrecorded.len(),
            "{}",
            c.name
        );
    }
    assert!(for_apps().any(|c| c.unrecorded.iter().any(|u| u.how == Instead::Digest)));
    let list = contract(&e, "fs.list", None);
    let entries = &list.reply[0];
    assert!(
        entries
            .fields
            .iter()
            .any(|f| f.name == "size" && f.kind == "数字")
    );
    // 问模型记不记，看这个应用的记录开关
    let content = |app| {
        let c = contract(&e, "llm.ask", app);
        let f = c.request.into_iter().find(|f| f.name == "content").unwrap();
        assert!(f.optional);
        f.unrecorded.unwrap()
    };
    let m = json!({"llm_uses": {"x": {"title": "用"}}});
    e.install(package("notes", 1, m, &actor("")));
    assert!(content(Some("notes")).contains("不记账"));
    // 没说是哪个应用：不能说成一律不记账
    assert!(content(None).contains("看每个应用的记录开关"));
    e.run(Command::SetRecordInput {
        app: Some("notes".into()),
        on: true,
    });
    assert!(content(Some("notes")).contains("原样记账"));
    let x = e.fail(Command::Contract {
        capability: "bb.move@1".into(),
        app: None,
    });
    assert_eq!(x.code, CommandErrorCode::NotFound);
}

/// 收紧的那一条换了地方，总的范围没变：原来的地方变回了“允许”，要重新看。
#[test]
fn moving_a_tightened_item_is_shown_even_if_the_scope_is_the_same() {
    let e = Env::new();
    for d in ["A", "B"] {
        fs::create_dir(e.dl(d)).unwrap();
    }
    let m = json!({
        "settings": {"f": {"title": "哪里", "type": "folder", "required": true, "default": "~/Downloads/A"}},
        "permissions": {"fs.move": ["~/Downloads/A", "~/Downloads/B", {"setting": "f"}]}
    });
    e.enable(package("mv", 1, m, &actor("")));
    deny(&e, "mv", "fs.move:@f");
    assert!(!e.permissions("mv").needs_confirmation);
    e.run(Command::SetSettings {
        app: "mv".into(),
        values: [("f".to_string(), "~/Downloads/B".to_string())].into(),
    });
    let r = e.permissions("mv");
    assert!(r.needs_confirmation);
    let text = &r.unmatched[0];
    assert!(
        text.contains("Downloads/A") && text.contains("Downloads/B"),
        "{text}"
    );
    assert!(r.changes.is_empty(), "{:?}", r.changes);
    assert_eq!(e.app("mv").next_step, Some(NextStep::ConfirmPermissions));

    // 两个版本里管的地方不一样：两处都给人看，标识也都算
    let seen = |active| entry_in(&e, "mv", "fs.move:@f", active).unwrap();
    let (new, old) = (seen(false), seen(true));
    assert!(new.other_scope.as_ref().unwrap().contains("Downloads/A"));
    assert!(old.other_scope.as_ref().unwrap().contains("Downloads/B"));
    assert_eq!(new.seen, old.seen);
    // 看过以后又换了地方：过时的不算
    fs::create_dir(e.dl("C")).unwrap();
    e.run(Command::SetSettings {
        app: "mv".into(),
        values: [("f".to_string(), "~/Downloads/C".to_string())].into(),
    });
    let x = e.fail(change("mv", "fs.move:@f", Choice::Allow, new.seen));
    assert_eq!(x.code, CommandErrorCode::Stale);
    choose(&e, "mv", "fs.move:@f", Choice::Allow);
}

/// 设置改成更大的文件夹：原来的地方还归它管，不能说不归了。
#[test]
fn a_wider_folder_still_covers_the_old_one() {
    let e = Env::new();
    fs::create_dir(e.dl("in")).unwrap();
    let m = json!({
        "settings": {"f": {"title": "哪里", "type": "folder", "required": true, "default": "~/Downloads/in"}},
        "permissions": {"fs.move": [{"setting": "f"}]}
    });
    e.enable(package("mv", 1, m, &actor("")));
    deny(&e, "mv", "fs.move:@f");
    let told = |folder: &str| {
        e.run(Command::SetSettings {
            app: "mv".into(),
            values: [("f".to_string(), folder.to_string())].into(),
        });
        e.permissions("mv").unmatched[0].clone()
    };
    let wider = told("~/Downloads");
    assert!(
        wider.contains("它管的地方变了") && !wider.contains("不再归它管"),
        "{wider}"
    );
    fs::create_dir(e.dl("in2")).unwrap();
    // 名字开头一样的不是同一处
    let other = told("~/Downloads/in2");
    assert!(other.contains("原来的地方不再归它管"), "{other}");
}

/// 看过之后换了密钥，或模型的用途改了名：放回“允许”前要重新看。
#[test]
fn a_new_key_or_a_renamed_use_must_be_looked_at_again() {
    let e = Env::new();
    let key = |title: &str| {
        let secret = Command::SetSecret {
            id: None,
            title: title.into(),
            send_to: "a.example.com".into(),
            value: Some(SecretValue("0123456789".into())),
            address: false,
        };
        let Response::Secret(k) = e.run(secret) else {
            panic!()
        };
        e.run(Command::SetSettings {
            app: "web".into(),
            values: [("key".to_string(), k.id)].into(),
        });
    };
    let stale = |app: &str, k: &str, seen: Option<String>| {
        assert!(seen.is_some());
        let x = e.fail(change(app, k, Choice::Allow, seen));
        assert_eq!(x.code, CommandErrorCode::Stale);
        choose(&e, app, k, Choice::Allow);
    };
    let m = json!({
        "settings": {"key": {"title": "接口密钥", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": {"header": "X-Key"}}},
        "permissions": {"net.get": ["a.example.com"]}
    });
    e.install(package("web", 1, m, &actor("")));
    key("一");
    e.finish_pending("web");
    deny(&e, "web", "secret:@key");
    let seen = entry(&e, "web", "secret:@key").seen;
    key("二");
    stale("web", "secret:@key", seen);

    let f = Fake::new();
    f.add(&e);
    let uses = |version, title: &str| {
        let m = json!({"llm_uses": {"sort": {"title": title}}, "permissions": {}});
        package("notes", version, m, &actor(""))
    };
    e.enable(uses(1, "分类"));
    deny(&e, "notes", "llm.ask:sort");
    let seen = entry(&e, "notes", "llm.ask:sort").seen;
    e.install(uses(2, "写总结"));
    stale("notes", "llm.ask:sort", seen);
}

fn ask_about(e: &Env, capability: &str) {
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: ASK_USER.into(),
            },
            app: None,
            capability: Some(capability.into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
}

/// 正在问模型时改成“每次问我”：这一次没有问过，要停下。问过、批准了的不断。
#[test]
fn asking_from_now_on_stops_what_was_not_asked() {
    let f = Fake::new();
    let e = Env::with(can_answer);
    f.add(&e);
    let body = "if ((message as any).source !== 'manual/main') return;
        try { return (await llm.ask({ use: 'sort', instructions: '做' })).text; } catch (e) { return (e as RequestError).code; }";
    let m = json!({"llm_uses": {"sort": {"title": "分类"}},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    e.enable(package("notes", 1, m, &actor(body)));
    f.says("慢慢答");
    f.delay.store(8000, Ordering::SeqCst);
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("notes"));
        while f.asked().is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        choose(&e, "notes", "llm.ask:sort", Choice::Ask);
        let d = t.join().unwrap();
        assert_eq!(says(&d), "denied");
        assert!(d.operations[0].asked.is_empty());
    });
    assert!(start.elapsed() < Duration::from_secs(7), "等到它答完了");

    // 等答复时又多了一条要问的，也批准在它之后：照常做完
    f.answers.lock().unwrap().clear();
    f.says("好");
    f.delay.store(1000, Ordering::SeqCst);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("notes"));
        let p = wait_pending(&e);
        ask_about(&e, "llm.ask");
        e.run(answer(&p, true));
        assert_eq!(says(&t.join().unwrap()), "好");
    });
}

/// 在等 bb 忙完的时候改成“每次问我”，也一样。
#[test]
fn asking_from_now_on_covers_waiting_for_another_app() {
    let e = Env::with(can_answer);
    e.file("a", "x");
    through(&e);
    fs::rename(e.dl("b"), e.dl("a")).unwrap();
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"bb.move": true}});
    let code = "if ((message as any).source === 'manual/main') await request('bb.move', {});";
    e.enable(package("cc", 1, m, &actor(code)));
    choose(&e, "bb", MOVE, Choice::Ask);
    std::thread::scope(|s| {
        let busy = s.spawn(|| e.trigger("cc"));
        let p = wait_pending(&e);
        let t = s.spawn(|| e.trigger("aa"));
        std::thread::sleep(Duration::from_millis(500));
        choose(&e, "aa", "bb.move@1", Choice::Ask);
        e.run(answer(&p, true));
        assert!(busy.join().unwrap().entry.error.is_none());
        let d = t.join().unwrap();
        assert_eq!(d.operations.len(), 1, "bb 又运行了");
        let error = d.operations[0].error.clone().unwrap();
        assert!(error.contains("做到一半时不再允许"), "{error}");
    });
}

/// 按网站写的规则也管得到问模型：内容就发给那个网站。
#[test]
fn rules_about_the_model_service_are_mentioned() {
    let e = Env::new();
    let service = json!({"title": "服务", "base_url": "https://model.example.com/v1"});
    let service = serde_json::from_value(service).unwrap();
    let id = super::models::save_service(&e, None, service, None);
    super::models::save_config(&e, None, super::models::config(&id, "fast"));
    let m = json!({"llm_uses": {"sort": {"title": "分类"}}});
    e.install(package("notes", 1, m, &actor("")));
    for (domain, n) in [("other.example.com", 0), ("*.example.com", 1)] {
        e.run(Command::AddRule {
            rule: RuleSpec {
                outcome: Outcome::Deny,
                app: None,
                capability: None,
                folders: vec![],
                domains: vec![domain.into()],
                commands: vec![],
                note: String::new(),
            },
        });
        let i = entry(&e, "notes", "llm.ask:sort");
        assert_eq!(i.stricter.len(), n, "{domain} {i:?}");
    }
}

/// 卸载途中的开关：不能再收紧；刚收紧的一起删；留下来的去得掉。
#[test]
fn switches_do_not_outlive_the_app() {
    let e = Env::new();
    e.enable(lister(1, "folder"));
    let of = PermissionItem::from(CHOSEN);
    let core = e.sys().core();
    let tighten = |tx: &rusqlite::Transaction| {
        let spec = RuleSpec {
            outcome: Outcome::Deny,
            app: Some("ls".into()),
            capability: None,
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        };
        crate::approver::add_rule(tx, &spec, Some((&of, &Default::default())))
    };
    core.leaving.lock().unwrap().insert("ls".into());
    let x = e.fail(change("ls", CHOSEN, Choice::Deny, None));
    assert_eq!(x.code, CommandErrorCode::NotReady);
    core.leaving.lock().unwrap().clear();
    // 看过之后、删之前才收紧的
    core.store.tx(tighten).unwrap();
    core.store
        .tx(|tx| crate::uninstall::remove(tx, "ls", "ls", 0))
        .unwrap();
    assert!(rules(&e).is_empty());
    // 应用不在了却留着的：两种办法都去得掉，别的改不了
    core.store.tx(tighten).unwrap();
    let x = e.fail(change("ls", CHOSEN, Choice::Ask, None));
    assert_eq!(x.code, CommandErrorCode::NotFound);
    e.run(change("ls", CHOSEN, Choice::Allow, None));
    assert!(rules(&e).is_empty());
    let id = core.store.tx(tighten).unwrap();
    e.run(Command::RemoveRule { id });
    assert!(rules(&e).is_empty());
}
