//! 没等到答复的请求：之后批准，并重新运行一次。

use super::{switches::choose, *};
use crate::{
    approver::{ASK_USER, Answer, Choice},
    contents::ContentScope,
    failure::Place,
    timeline::Operation,
    unanswered::Unanswered,
};

/// 开关：现在能不能问到用户。默认不能，这样测试不用等到超时。
fn away() -> (Env, Arc<AtomicBool>) {
    let here = Arc::new(AtomicBool::new(false));
    let h = here.clone();
    let e = Env::with(|o| {
        can_answer(o);
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    (e, here)
}

pub fn list(e: &Env) -> Vec<Unanswered> {
    match e.run(Command::Unanswered {}) {
        Response::Unanswered(v) => v,
        r => panic!("{r:?}"),
    }
}

pub fn only(e: &Env) -> Unanswered {
    let mut v = list(e);
    assert_eq!(v.len(), 1, "{v:#?}");
    v.pop().unwrap()
}

fn rerun_command(x: &Unanswered, allow: bool) -> Command {
    Command::Rerun {
        request: x.request.id,
        digest: x.request.digest.clone(),
        allow,
    }
}

pub fn rerun(e: &Env, x: &Unanswered, allow: bool) -> RunDetail {
    match e.run(rerun_command(x, allow)) {
        Response::Triggered(d) => *d,
        r => panic!("{r:?}"),
    }
}

fn moved(d: &RunDetail) -> &Operation {
    let o = d.operations.iter().find(|o| o.capability == "fs.move");
    o.unwrap_or_else(|| panic!("{d:#?}"))
}

/// 手动触发时先通知，再把 a 移到 b；移不了就失败。
fn notifier(version: u32) -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.move": ["~/Downloads"], "notify": true}});
    let body = "if ((message as any).source !== 'manual/main') return;
        await notify({ title: '开始', body: '' });
        await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' });";
    package("mv", version, m, &actor(body))
}

/// 装好上面那个，要问的那次没等到。
fn missed(e: &Env) -> Unanswered {
    e.enable(notifier(1));
    ask_rule(e, ASK_USER, "");
    e.file("a", "a");
    let d = e.trigger("mv");
    assert_eq!(moved(&d).status, OperationStatus::Denied);
    only(e)
}

fn kinds(e: &Env) -> Vec<ProblemKind> {
    match e.run(Command::Problems {}) {
        Response::Problems(p) => p.iter().map(|p| p.kind).collect(),
        r => panic!("{r:?}"),
    }
}

/// 没等到答复只说一次，不算应用出错；应用自己的错照样算，两件都要说。
#[test]
fn silence_is_not_the_apps_failure() {
    let strict = |o: &mut SystemOptions| {
        can_answer(o);
        o.reachable = Arc::new(|| false);
        o.limits.failures_to_notify = 1;
    };
    let e = Env::with(strict);
    missed(&e);
    assert_eq!(e.app("mv").failures, 0);
    assert_eq!(kinds(&e), [ProblemKind::Unanswered]);

    // 第一次吞掉拒绝，然后因为别的出错；第二次是因为没等到答复
    let e = Env::with(strict);
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.list": ["~/Downloads"], "fs.move": ["~/Downloads"], "state": true}});
    let body = "if ((message as any).source !== 'manual/main') return;
        let said: unknown;
        try { await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); } catch (e) { said = e; }
        if ((await state.get({ key: 'later' })).value) throw said;
        await state.set({ key: 'later', value: true });
        await fs.list({ dir: '~/Downloads/没有这个' });";
    e.enable(package("mv", 1, m, &actor(body)));
    ask_rule(&e, ASK_USER, "");
    e.file("a", "a");
    for _ in 0..2 {
        let d = e.trigger("mv");
        assert!(d.entry.error.is_some());
        assert_eq!(e.app("mv").failures, 1, "{d:#?}");
        assert_eq!(kinds(&e), [ProblemKind::Failing, ProblemKind::Unanswered]);
    }
}

#[test]
fn a_late_answer_runs_the_app_once_more() {
    let e = Env::with(|o| {
        can_answer(o);
        o.limits.ask_user_time = Duration::from_millis(1500);
    });
    let x = missed(&e);
    assert!(e.dl("a").exists());
    assert!(x.why.contains("没有答复"), "{}", x.why);
    assert_eq!((x.app.as_str(), x.done_total), ("mv", 1), "{x:?}");
    assert!(x.done[0].contains("开始"), "{x:?}");
    assert_eq!((&x.blocked, &x.ask_again), (&None, &None));
    assert!(pending(&e).is_empty(), "正在等的里没有它");
    let said = |e: &Env| {
        e.note_titles()
            .iter()
            .filter(|t| t.contains("没等到"))
            .count()
    };
    assert_eq!(said(&e), 1);
    let Response::Problems(p) = e.run(Command::Problems {}) else {
        panic!()
    };
    assert!(p.iter().any(|p| p.text.contains("没等到你答复")), "{p:?}");
    let Response::Run(d) = e.run(Command::Run {
        run: x.run_id.unwrap(),
    }) else {
        panic!()
    };
    assert_eq!(d.failure.unwrap().go, Some(Place::Approvals));
    // 看到的不是这一份：不算数
    let mut wrong = x.clone();
    wrong.request.digest = "0".into();
    assert_eq!(
        e.fail(rerun_command(&wrong, true)).code,
        CommandErrorCode::Stale
    );
    let d = rerun(&e, &x, true);
    let o = moved(&d);
    assert_eq!(o.status, OperationStatus::Succeeded);
    assert_eq!(o.asked[0].answer, Answer::Allow);
    assert!(o.asked[0].reason.contains("之后批准"), "{o:?}");
    assert!(d.cause.contains("重新运行") && d.cause.contains("手动触发"));
    assert!(e.dl("b").exists());
    // 只算一次
    assert!(list(&e).is_empty());
    assert_eq!(
        e.fail(rerun_command(&x, true)).code,
        CommandErrorCode::NotFound
    );
    fs::rename(e.dl("b"), e.dl("a")).unwrap();
    assert_eq!(moved(&e.trigger("mv")).status, OperationStatus::Denied);
    // 又没等到：再提醒一次，因为上一个已经答复过了
    assert_eq!(said(&e), 2);
}

/// 重新运行时变了的，照常问。
#[test]
fn only_the_very_same_request_is_let_through() {
    type Change = (&'static str, &'static dyn Fn(&Env));
    let changes: [Change; 4] = [
        ("什么都没变", &|_| ()),
        ("文件变了", &|e| {
            fs::write(e.dl("a"), "换了内容，长短也不同").unwrap()
        }),
        ("应用更新了", &|e| {
            e.install(notifier(2));
            e.finish_pending("mv");
        }),
        ("又多了一条要问的", &|e| {
            choose(e, "mv", "fs.move:~/Downloads", Choice::Ask)
        }),
    ];
    for (i, (what, change)) in changes.into_iter().enumerate() {
        let (e, _) = away();
        let x = missed(&e);
        change(&e);
        let d = rerun(&e, &x, true);
        let done = moved(&d).status == OperationStatus::Succeeded;
        assert_eq!(done, i == 0, "{what}");
        assert_eq!(list(&e).len(), usize::from(i != 0), "{what}");
    }
    // 规则改成了不允许：批准过也不行
    let (e, _) = away();
    let x = missed(&e);
    choose(&e, "mv", "fs.move:~/Downloads", Choice::Deny);
    let d = rerun(&e, &x, true);
    assert_eq!(moved(&d).status, OperationStatus::Denied);
    assert!(e.dl("a").exists() && list(&e).is_empty());
}

/// 取批准时在排队，轮到时已经过期了：不能再用。
#[test]
fn a_grant_that_ran_out_while_waiting_is_not_used() {
    let (e, _) = away();
    let x = missed(&e);
    let until = T0 + 3_600_000;
    let grant = || {
        e.sys().core().store.tx(|tx| {
            let sql = "UPDATE unanswered SET rerun = 1, until = ?2 WHERE request_id = ?1";
            tx.execute(sql, [x.request.id, until])
        })
    };
    assert_eq!(grant().unwrap(), 1);
    let left = until - e.sys().core().now();
    let take = |c: &Core| c.take_grant(1).unwrap();
    assert_eq!(e.queued(left, |_, _| {}, take), None);
}

#[test]
fn it_can_ask_again_or_be_dismissed() {
    let (e, here) = away();
    let x = missed(&e);
    assert!(x.why.contains("问不到你"), "{}", x.why);
    here.store(true, Ordering::SeqCst);
    std::thread::scope(|s| {
        let t = s.spawn(|| rerun(&e, &x, false));
        let p = wait_pending(&e);
        e.run(answer(&p, true));
        let d = t.join().unwrap();
        assert_eq!(moved(&d).status, OperationStatus::Succeeded);
    });
    assert!(list(&e).is_empty());
    here.store(false, Ordering::SeqCst);
    e.file("a", "a");
    fs::remove_file(e.dl("b")).unwrap();
    e.trigger("mv");
    let x = only(&e);
    e.run(Command::Dismiss {
        request: x.request.id,
    });
    assert!(list(&e).is_empty() && e.dl("a").exists());
    assert_eq!(
        e.fail(rerun_command(&x, true)).code,
        CommandErrorCode::NotFound
    );
}

/// 同一个请求只留最近一次、只提醒一次；当场答复了，旧的也不用再答。
#[test]
fn the_same_request_is_kept_once() {
    let (e, here) = away();
    let first = missed(&e);
    e.trigger("mv");
    let x = only(&e);
    assert!(x.request.id > first.request.id);
    let said = e.note_titles();
    assert_eq!(said.iter().filter(|t| t.contains("没等到")).count(), 1);
    here.store(true, Ordering::SeqCst);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        let p = wait_pending(&e);
        assert_eq!(list(&e).len(), 1, "正在等的不算");
        assert!(kinds(&e).is_empty(), "正在问同样的，不用再说上次的");
        e.run(answer(&p, false));
        t.join().unwrap();
    });
    assert!(list(&e).is_empty());
    // 等的时候改成了不允许：是你不让做，不算没等到
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("mv"));
        wait_pending(&e);
        choose(&e, "mv", "fs.move:~/Downloads", Choice::Deny);
        t.join().unwrap();
    });
    assert!(list(&e).is_empty());
}

/// 一次运行只存第一个；重新运行时后面的照常问。没有人能答复时也一样。
#[test]
fn one_run_keeps_one_request() {
    let e = Env::new();
    for n in ["a", "b"] {
        e.file(n, n);
    }
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.move": ["~/Downloads"]}});
    let body = "if ((message as any).source !== 'manual/main') return;
        for (const n of ['a', 'b']) try { await fs.move({ from: `~/Downloads/${n}`, to: `~/Downloads/done-${n}` }); } catch {}";
    e.enable(package("mv", 1, m, &actor(body)));
    ask_rule(&e, ASK_USER, "");
    e.trigger("mv");
    let x = only(&e);
    assert!(x.why.contains("没有人能答复"), "{}", x.why);
    let d = rerun(&e, &x, true);
    let done: Vec<_> = d.operations.iter().map(|o| o.status).collect();
    assert_eq!(done, [OperationStatus::Succeeded, OperationStatus::Denied]);
    // 剩下的那个又成了没等到的，可以接着批准
    let y = only(&e);
    assert!(y.request.summary.contains('b'), "{y:?}");
}

/// 别的应用代做的：重新运行最外层的那个。
#[test]
fn the_outermost_app_runs_again() {
    let (e, _) = away();
    let provides = json!({"bb.move": {"actor": "main", "description": "移走",
        "request": {"type": "object"}, "reply": true}});
    let m =
        json!({"provides": provides, "triggers": [], "permissions": {"fs.move": ["~/Downloads"]}});
    let code = "await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); return null;";
    e.enable(package("bb", 1, m, &actor(code)));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"bb.move": true}});
    let code =
        "if ((message as any).source !== 'manual/main') return; await request('bb.move', {});";
    e.enable(package("aa", 1, m, &actor(code)));
    ask_rule(&e, ASK_USER, "");
    e.file("a", "a");
    e.trigger("aa");
    let x = only(&e);
    assert_eq!((x.app.as_str(), x.request.app.as_str()), ("aa", "bb"));
    assert_eq!(x.request.askers, ["aa"], "写明是谁引起的");
    let d = rerun(&e, &x, true);
    assert_eq!(d.entry.app_id, "aa");
    assert!(e.dl("b").exists());
    // 卸载其中任何一个，都不用再答
    fs::rename(e.dl("b"), e.dl("a")).unwrap();
    e.trigger("aa");
    only(&e);
    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: "bb".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "bb".into(),
        digest: c.digest,
        contents: false,
    });
    assert!(list(&e).is_empty());
}

#[test]
fn what_cannot_run_again_says_why() {
    let (e, _) = away();
    let x = missed(&e);
    e.run(Command::Disable { app: "mv".into() });
    let why = only(&e).blocked.unwrap();
    assert!(why.contains("没有启用"), "{why}");
    assert_eq!(
        e.fail(rerun_command(&x, true)).code,
        CommandErrorCode::NotReady
    );
    e.run(Command::Enable { app: "mv".into() });
    assert_eq!(only(&e).blocked, None);
    // 过几天就不留了
    e.clock.fetch_add(8 * 86_400_000, Ordering::SeqCst);
    assert!(list(&e).is_empty());
    // 界面操作：填的内容照旧，但要是同一个版本
    let source = "export function view(): View { return { type: 'text', text: '好' }; }
        export async function act(a: UiAction) {
          await fs.move({ from: `~/Downloads/${a.values.n}`, to: '~/Downloads/c' }); }";
    let ui = |v| {
        let mut p = super::ui::ui_package("clicks", json!({"fs.move": ["~/Downloads"]}), source);
        p.manifest.version = v;
        p
    };
    e.enable(ui(1));
    let click = |v| {
        super::ui::act_on(&e, "clicks", v, "go", Value::Null, json!({"n": "a"})).unwrap();
        only(&e)
    };
    let x = click(1);
    let d = rerun(&e, &x, true);
    assert!(matches!(d.entry.kind, EntryKind::Action));
    assert!(e.dl("c").exists());
    fs::rename(e.dl("c"), e.dl("a")).unwrap();
    let x = click(1);
    e.install(ui(2));
    e.finish_pending("clicks");
    let why = only(&e).blocked.unwrap();
    assert!(why.contains("应用已更新"), "{why}");
    e.fail(rerun_command(&x, false));
    assert!(e.dl("a").exists());
}

/// 等的时候进程突然没了，下次启动后仍能答复。
#[test]
fn it_survives_a_crash() {
    let root = tempfile::tempdir().unwrap();
    {
        let e = Env::with(|o| *o = options(root.path()));
        mover(&e, "mv");
        ask_rule(&e, ASK_USER, "");
        fs::write(e.options.home.join("Downloads/a"), "a").unwrap();
    }
    crash(root.path(), "while_asking");
    let e = reopened(root.path());
    let x = only(&e);
    assert!(x.why.contains("系统停了"), "{}", x.why);
    let d = rerun(&e, &x, true);
    assert_eq!(moved(&d).status, OperationStatus::Succeeded);
    assert!(e.options.home.join("Downloads/b").exists());
}

/// 不能重新运行的不存；存下来的跟着内容、历史一起删。
#[test]
fn it_goes_with_the_contents_and_the_history() {
    let (mut e, _) = away();
    let x = missed(&e);
    let delete = |e: &Env, what| e.run(Command::DeleteContents { what });
    delete(&e, ContentScope::Run(x.run_id.unwrap()));
    assert!(list(&e).is_empty());
    e.trigger("mv");
    delete(&e, ContentScope::Request(only(&e).request.id));
    assert!(list(&e).is_empty());
    e.trigger("mv");
    e.restart();
    only(&e);
    e.clock.fetch_add(2 * 86_400_000, Ordering::SeqCst);
    e.run(Command::DeleteHistory {
        before: e.clock.load(Ordering::SeqCst) - 86_400_000,
    });
    assert!(list(&e).is_empty());
    // 预演里问到的不存
    let e = Env::new();
    let m = json!({"permissions": {"fs.list": ["~/Downloads"]}});
    let p = package(
        "ls",
        1,
        m,
        &actor("try { await fs.list({ dir: '~/Downloads' }); } catch {}"),
    );
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: ASK_USER.into(),
            },
            app: None,
            capability: Some("fs.list".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    e.install(p);
    e.confirm_permissions("ls");
    e.preview("ls");
    assert!(list(&e).is_empty());
}

/// 没有打开记录开关：不存发给模型的内容，也就不能直接批准。
#[test]
fn what_is_not_recorded_is_not_kept() {
    let (e, _) = away();
    let m = json!({"llm_uses": {"u": {"title": "用途"}},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    let body = "if ((message as any).source !== 'manual/main') return;
        await llm.ask({ use: 'u', instructions: '秘密一', content: '秘密二' });";
    e.enable(package("ai", 1, m, &actor(body)));
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: ASK_USER.into(),
            },
            app: None,
            capability: Some("llm.ask".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    let f = super::models::Fake::new();
    f.add(&e);
    e.trigger("ai");
    let x = only(&e);
    assert!(!format!("{x:?}").contains("秘密"), "{x:?}");
    assert!(x.ask_again.is_some() && x.blocked.is_none());
    assert_eq!(
        e.fail(rerun_command(&x, true)).code,
        CommandErrorCode::Invalid
    );
    only(&e);
}
