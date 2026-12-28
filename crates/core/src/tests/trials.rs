//! 试问：换个模型或参数，用同样的输入再问一次，和原来的比较。

use super::{
    contents::{all, asker, delete},
    models::{Fake, KEY, config, info, reply, save_config, save_service, set_price, set_use},
    *,
};
use crate::{
    capability::to_value,
    contents::ContentScope,
    models::{Cost, ModelParams},
    timeline::Operation,
    trial::{Trial, TrialInfo},
};

pub fn record(app: &str, on: bool) -> Command {
    Command::SetRecordInput {
        app: Some(app.into()),
        on,
    }
}
/// 看过之后发出去。
pub fn trial(e: &Env, request: i64, config: &str) -> Command {
    trial_with(e, request, config, None)
}
fn trial_with(e: &Env, request: i64, config: &str, params: Option<ModelParams>) -> Command {
    let seen = e.sys().execute(Command::TrialInfo { request });
    let digest = match seen {
        Ok(Response::TrialInfo(i)) => (i.choices.into_iter())
            .find(|c| c.config == config)
            .map(|c| c.digest),
        _ => None,
    };
    Command::RunTrial {
        request,
        config: config.into(),
        params,
        digest: digest.unwrap_or_default(),
    }
}
fn use_it(t: &Trial) -> Command {
    Command::UseTrial {
        trial: t.id,
        digest: t.adopt.as_ref().map_or(String::new(), |a| a.digest.clone()),
    }
}

impl Env {
    fn trials(&self, request: i64) -> TrialInfo {
        match self.run(Command::TrialInfo { request }) {
            Response::TrialInfo(t) => *t,
            r => panic!("{r:?}"),
        }
    }
    pub fn ask_again(&self, c: Command) -> Trial {
        match self.run(c) {
            Response::Trial(t) => *t,
            r => panic!("{r:?}"),
        }
    }
}

fn asked(d: &RunDetail) -> &Operation {
    (d.operations.iter())
        .find(|o| o.capability == "llm.ask")
        .unwrap()
}

/// 打开了记录开关、问过一次的应用；返回那个请求。
pub fn asked_once(f: &Fake, e: &Env, answer: &str) -> (RunDetail, i64) {
    e.enable(asker("notes", "买牛奶"));
    e.run(record("notes", true));
    f.says(answer);
    let d = e.trigger("notes");
    let id = asked(&d).request_id;
    (d, id)
}

fn count(e: &Env) -> usize {
    e.records(RecordType::Trial).len()
}

#[test]
fn the_same_input_goes_to_another_model() {
    let (f, e) = (Fake::new(), Env::new());
    let fast = f.add(&e);
    let service = info(&e).services[0].id.clone();
    let slow = save_config(&e, None, config(&service, "slow"));
    e.run(set_price(&service, "slow", Some((1000.0, 2000.0))));
    let (d, id) = asked_once(&f, &e, "家务");

    let i = e.trials(id);
    assert_eq!((i.problem.as_deref(), i.turn_on), (None, false));
    // 按要发的内容估计，不用报告的（那里面可能有两遍）
    assert!((30..80).contains(&i.tokens), "{}", i.tokens);
    assert_eq!((i.app.as_str(), i.what.as_deref()), ("notes", Some("sort")));
    assert_eq!(i.original.text.as_deref(), Some("家务"));
    assert_eq!(i.original.cost, Some(Cost::usd(0.01)));
    // 只有填了单价的能估算
    let cost = |c: &str| {
        i.choices
            .iter()
            .find(|x| x.config == c)
            .unwrap()
            .cost
            .clone()
    };
    assert_eq!(cost(&fast), None);
    let c = cost(&slow).unwrap();
    assert!(
        (c.amount - (i.tokens as f64 * 0.001 + 0.02)).abs() < 1e-9 && c.estimated && !c.partial,
        "{c:?}"
    );

    f.says("购物");
    let t = e.ask_again(trial(&e, id, &slow));
    assert_eq!(
        (t.text.as_deref(), t.error.as_deref(), t.changed),
        (Some("购物"), None, false)
    );
    assert_eq!(
        (
            t.config.as_deref(),
            t.with.as_ref().map(|w| w.title.as_str())
        ),
        (Some(slow.as_str()), Some("slow"))
    );
    // 发出去的，除了模型都一样
    let got = f.asked();
    let mut again = got[1].body.clone();
    assert_eq!(again["model"], "slow");
    again["model"] = json!("fast");
    assert_eq!(got[0].body, again);

    // 临时改参数：不影响那套配置
    f.says("家务。");
    let params = ModelParams {
        effort: Some("high".into()),
        ..Default::default()
    };
    let t = e.ask_again(trial_with(&e, id, &fast, Some(params.clone())));
    assert_eq!((t.changed, t.with.map(|w| w.params)), (true, Some(params)));
    assert_eq!(f.asked()[2].body["reasoning_effort"], "high");
    let m = info(&e);
    let kept = m.configs.iter().find(|c| c.id == fast).unwrap();
    assert_eq!(kept.config.params, ModelParams::default());
    assert!(
        m.uses
            .iter()
            .all(|u| u.chosen.is_none() || u.key == "default")
    );
    // 花费算在模型服务上
    assert_eq!(m.services[0].usage.calls, 3);
    assert!((m.services[0].usage.costs[0].amount - 0.03).abs() < 1e-9);

    // 那次运行还是原来的样子，只多了试问的次数
    let mut now = e.detail(d.entry.run_id.unwrap());
    assert_eq!(asked(&now).trials, 2);
    for o in &mut now.operations {
        o.trials = 0;
    }
    assert_eq!(to_value(&now), to_value(&d));
    assert_eq!(e.app("notes").failures, 0);
    let i = e.trials(id);
    let said: Vec<_> = i
        .trials
        .iter()
        .map(|t| t.text.as_deref().unwrap())
        .collect();
    assert_eq!(said, ["购物", "家务。"]);
}

#[test]
fn without_the_input_it_says_why() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    e.enable(asker("notes", "买牛奶"));
    f.says("家务");
    let d = e.trigger("notes");
    let id = asked(&d).request_id;
    let refused = |id: i64, why: &str| {
        let i = e.trials(id);
        assert!(i.problem.as_ref().unwrap().contains(why), "{i:?}");
        assert!(i.choices.is_empty());
        let x = e.fail(trial(&e, id, &c));
        assert_eq!(
            (x.code, &x.message),
            (CommandErrorCode::NotReady, i.problem.as_ref().unwrap())
        );
        i
    };
    let i = refused(id, "那时没有记录");
    assert!(i.turn_on);
    assert_eq!(i.original.text.as_deref(), Some("家务"));
    // 打开之后只对新的有用
    e.run(record("notes", true));
    let i = refused(id, "记录开关开着");
    assert!(!i.turn_on);

    f.says("家务");
    let id = asked(&e.trigger("notes")).request_id;
    assert_eq!(e.trials(id).problem, None);
    f.says("购物");
    e.ask_again(trial(&e, id, &c));
    // 清理：输入和试问的回答都没了，花费还在
    e.clock.fetch_add(31 * 86_400_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    let t = refused(id, "按保留时间清理").trials.remove(0);
    assert_eq!((t.text, t.missing.as_deref()), (None, Some("内容已清理")));
    assert_eq!(
        (t.cost, t.model.as_deref()),
        (Some(Cost::usd(0.01)), Some("fast-0101"))
    );

    f.says("家务");
    let d = e.trigger("notes");
    let id = asked(&d).request_id;
    e.delete(ContentScope::Request(id));
    refused(id, "内容已由你删除");

    let other = |o: &&Operation| o.capability == "state.get";
    let other = d.operations.iter().find(other).unwrap().request_id;
    for (id, code) in [
        (other, CommandErrorCode::Invalid),
        (999_999, CommandErrorCode::NotFound),
    ] {
        assert_eq!(e.fail(Command::TrialInfo { request: id }).code, code);
        assert_eq!(e.fail(trial(&e, id, &c)).code, code);
    }
    assert_eq!(f.asked().len(), 4, "3 次运行、1 次试问，没有多发");
}

#[test]
fn a_denied_question_is_not_sent_by_a_trial() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    e.enable(asker("notes", "买牛奶"));
    e.run(record("notes", true));
    let rule = RuleSpec {
        outcome: Outcome::Deny,
        app: Some("notes".into()),
        capability: Some("llm.ask".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    };
    e.run(Command::AddRule { rule });
    let id = asked(&e.trigger("notes")).request_id;
    assert!(e.trials(id).problem.unwrap().contains("被拒绝"));
    e.fail(trial(&e, id, &c));
    assert!(f.asked().is_empty());
}

#[test]
fn failures_are_results_too() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let body = "if (!(await state.get({key: 'on'})).value) { await state.set({key: 'on', value: true}); return; }
        const r = await llm.ask({ use: 'sort', instructions: '分类', content: '买牛奶',
          schema: { type: 'object', properties: { kind: { type: 'string' } }, required: ['kind'] } });
        return r.json.kind;";
    e.enable(package(
        "notes",
        1,
        json!({"llm_uses": {"sort": {"title": "给笔记分类"}}, "permissions": {"state": true}}),
        &actor(body),
    ));
    e.run(record("notes", true));
    f.says(r#"{"kind":"家务"}"#);
    let id = asked(&e.trigger("notes")).request_id;
    assert_eq!(e.trials(id).original.format, Some(true));
    f.says(r#"{"kind":"购物"}"#);
    assert_eq!(e.ask_again(trial(&e, id, &c)).format, Some(true));
    // 两遍都不合格式：两遍的钱都算
    f.says("家务");
    f.says("还是家务");
    let t = e.ask_again(trial(&e, id, &c));
    assert_eq!((t.format, t.text.as_deref()), (Some(false), None));
    assert!(t.error.unwrap().contains("没有按要求的格式回答"));
    assert!((t.cost.unwrap().amount - 0.02).abs() < 1e-9);
    // 服务出错
    f.raw(500, json!({"error": {"message": "坏了<b>"}}));
    let t = e.ask_again(trial(&e, id, &c));
    assert_eq!((t.format, t.model.as_deref()), (None, Some("fast")));
    assert!(t.error.unwrap().contains("坏了<b>"));

    // 参数不合格、没有这套配置：不发出去，也不留下记录
    let n = (f.asked().len(), count(&e));
    let hot = ModelParams {
        temperature: Some(9.0),
        ..Default::default()
    };
    let bad = trial_with(&e, id, &c, Some(hot));
    assert_eq!(e.fail(bad).code, CommandErrorCode::Invalid);
    assert_eq!(
        e.fail(trial(&e, id, "none")).code,
        CommandErrorCode::NotFound
    );
    assert_eq!((f.asked().len(), count(&e)), n);

    // 每天的上限也管它
    let mut s = f.service();
    s.secret = info(&e).services[0].service.secret.clone();
    s.daily_calls = 1;
    save_service(&e, Some(&info(&e).services[0].id), s, None);
    let t = e.ask_again(trial(&e, id, &c));
    assert!(t.error.unwrap().contains("到了上限"));
    assert_eq!(f.asked().len(), n.0);
}

#[test]
fn several_at_once_can_be_cancelled() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (d, id) = asked_once(&f, &e, "家务");
    f.delay.store(20_000, Ordering::SeqCst);
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        let asking: Vec<_> = (0..3)
            .map(|_| s.spawn(|| e.ask_again(trial(&e, id, &c))))
            .collect();
        while f.asked().len() < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            e.fail(trial(&e, id, &c))
                .message
                .contains("最多同时试 3 套")
        );
        // 这时不能删内容：回答回来会带着内容
        let run = d.entry.run_id.unwrap();
        let x = e.fail(delete(ContentScope::Run(run)));
        assert!(x.message.contains("还在进行"), "{x}");
        assert_eq!(e.run(Command::DeleteContents { what: all() }).skipped(), 1);
        let Response::TrialsCancelled { count } = e.run(Command::CancelTrials { request: id })
        else {
            panic!()
        };
        assert_eq!(count, 3);
        for t in asking {
            assert!(t.join().unwrap().error.unwrap().contains("你取消了"));
        }
    });
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(count(&e), 3);
    let usage = &info(&e).services[0].usage;
    assert_eq!((usage.failed, usage.unknown_cost), (3, 3), "可能照样收费");
    e.delete(ContentScope::Run(d.entry.run_id.unwrap()));
}

impl Response {
    fn skipped(&self) -> usize {
        match self {
            Response::ContentsDeleted(r) => r.skipped_total,
            r => panic!("{r:?}"),
        }
    }
}

/// 等回答时历史被删了：回答不能再写回来。
#[test]
fn answers_do_not_come_back_after_the_history_is_deleted() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (_, id) = asked_once(&f, &e, "家务");
    f.delay.store(1500, Ordering::SeqCst);
    f.raw(200, reply("迟到的回答", "stop"));
    e.clock.fetch_add(1000, Ordering::SeqCst);
    std::thread::scope(|s| {
        let t = s.spawn(|| e.fail(trial(&e, id, &c)));
        while f.asked().len() < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
        e.run(Command::DeleteHistory { before: T0 + 500 });
        assert!(t.join().unwrap().message.contains("没有留下"));
    });
    assert_eq!(count(&e), 0);
    assert!(e.left("迟到的回答").is_empty());
}

#[test]
fn deleting_the_contents_covers_trials() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (d, id) = asked_once(&f, &e, "家务");
    // 任何大小都一样：正文总是分开存，要留下的总在记录里
    for n in (3900..4200).step_by(37).chain([1, 20_000]) {
        f.says(&format!("甲{}", "x".repeat(n)));
        e.ask_again(trial(&e, id, &c));
    }
    f.raw(500, json!({"error": {"message": "乙出错的话"}}));
    e.ask_again(trial(&e, id, &c));
    let mut before = e.trials(id).trials;
    let r = e.delete(ContentScope::Request(id));
    assert_eq!((r.requests, r.undoable), (1, 0));
    let after = e.trials(id).trials;
    for t in &mut before {
        t.missing = Some("内容已由你删除".into());
        (t.text, t.error, t.config, t.with, t.adopt) = (None, None, None, None, None);
    }
    assert_eq!(after, before);
    // 原因没了，仍看得出哪次没有答成
    assert!(after.last().unwrap().failed && !after[0].failed);
    for text in ["甲x", "乙出错的话"] {
        assert!(e.left(text).is_empty(), "{text}");
    }
    let run = e.detail(d.entry.run_id.unwrap());
    assert_eq!(asked(&run).trials, before.len());
}

/// 满意了就换过去：和平时换用途一样。
#[test]
fn trials_do_not_change_what_the_app_uses() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let service = info(&e).services[0].id.clone();
    let slow = save_config(&e, None, config(&service, "slow"));
    let (_, id) = asked_once(&f, &e, "家务");
    f.says("购物");
    e.ask_again(trial(&e, id, &slow));
    f.says("家务");
    e.trigger("notes");
    assert_eq!(f.asked().last().unwrap().body["model"], "fast");
    e.run(set_use("app:notes/sort", Some(&slow)));
    f.says("家务");
    e.trigger("notes");
    assert_eq!(f.asked().last().unwrap().body["model"], "slow");
}

/// 有格式要求的应用，问过一次。
fn asked_for_json(f: &Fake, e: &Env) -> i64 {
    let body = "if (!(await state.get({key: 'on'})).value) { await state.set({key: 'on', value: true}); return; }
        const r = await llm.ask({ use: 'sort', instructions: '分类', content: '买牛奶',
          schema: { type: 'object', properties: { kind: { type: 'string' } }, required: ['kind'] } });
        return r.json.kind;";
    e.enable(package(
        "notes",
        1,
        json!({"llm_uses": {"sort": {"title": "给笔记分类"}}, "permissions": {"state": true}}),
        &actor(body),
    ));
    e.run(record("notes", true));
    f.says(r#"{"kind":"家务"}"#);
    asked(&e.trigger("notes")).request_id
}

fn wait(what: &str, f: impl Fn() -> bool) {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(std::time::Instant::now() < until, "没有等到：{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cancel(e: &Env, request: i64) -> usize {
    match e.run(Command::CancelTrials { request }) {
        Response::TrialsCancelled { count } => count,
        r => panic!("{r:?}"),
    }
}

/// 取消之后不会为了改格式再发一遍；已经发出去的那遍记上。
#[test]
fn nothing_is_sent_after_cancelling() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let id = asked_for_json(&f, &e);
    f.delay.store(700, Ordering::SeqCst);
    f.says("不是 JSON");
    std::thread::scope(|s| {
        let t = s.spawn(|| e.ask_again(trial(&e, id, &c)));
        wait("发出去", || f.asked().len() == 2);
        assert_eq!(cancel(&e, id), 1);
        assert!(t.join().unwrap().failed);
    });
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(f.asked().len(), 2, "取消以后又发了一遍");
    let u = &info(&e).services[0].usage;
    assert_eq!((u.calls, u.unknown_cost, u.failed), (2, 1, 1));

    // 第一遍答完、第二遍正在等：第一遍的钱知道，第二遍不知道
    f.says("不是 JSON");
    f.says("还不是");
    std::thread::scope(|s| {
        let t = s.spawn(|| e.ask_again(trial(&e, id, &c)));
        wait("再问", || f.asked().len() == 4);
        cancel(&e, id);
        let c = t.join().unwrap().cost.unwrap();
        assert!((c.amount - 0.01).abs() < 1e-9 && c.partial, "{c:?}");
    });
}

/// 应用停用时也一样，走的是同一段。
#[test]
fn nothing_is_sent_after_the_app_is_disabled() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    asked_for_json(&f, &e);
    f.delay.store(700, Ordering::SeqCst);
    f.says("不是 JSON");
    std::thread::scope(|s| {
        let t = s.spawn(|| {
            let app = "notes".into();
            e.sys().execute(Command::Trigger { app })
        });
        wait("发出去", || f.asked().len() == 2);
        e.run(Command::Disable {
            app: "notes".into(),
        });
        let _ = t.join().unwrap();
    });
    e.sys().wait_idle();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(f.asked().len(), 2, "停用以后又发了一遍");
    let u = &info(&e).services[0].usage;
    assert_eq!((u.calls, u.unknown_cost, u.failed), (2, 1, 1));
}

/// 停用时已经发出去的，对方可能收到了内容：可以拿它试问。
#[test]
fn what_was_sent_can_be_tried_even_if_the_app_was_stopped() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    asked_for_json(&f, &e);
    f.delay.store(700, Ordering::SeqCst);
    f.says("{}");
    std::thread::scope(|s| {
        let t = s.spawn(|| {
            let app = "notes".into();
            e.sys().execute(Command::Trigger { app })
        });
        wait("发出去", || f.asked().len() == 2);
        e.run(Command::Disable {
            app: "notes".into(),
        });
        let _ = t.join().unwrap();
    });
    e.sys().wait_idle();
    let last = |k: RecordType| e.records(k).into_iter().max_by_key(|r| r.id).unwrap();
    let id = last(RecordType::Request).id;
    let i = e.trials(id);
    assert!(i.original.failed, "{i:?}");
    assert_eq!(i.problem, None);
}

/// 试问旧的运行，不影响历史从哪里分开删；试问的记录跟着那次运行走。
#[test]
fn old_runs_with_new_trials_are_still_old() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (old, id) = asked_once(&f, &e, "家务");
    e.clock.fetch_add(1000, Ordering::SeqCst);
    f.says("家务");
    let kept = e.trigger("notes");
    let kept_id = asked(&kept).request_id;
    e.clock.fetch_add(1000, Ordering::SeqCst);
    for id in [id, kept_id] {
        f.says("甲试问的回答");
        e.ask_again(trial(&e, id, &c));
    }
    e.run(Command::DeleteHistory { before: T0 + 500 });
    let gone = Command::Run {
        run: old.entry.run_id.unwrap(),
    };
    assert_eq!(e.fail(gone).code, CommandErrorCode::NotFound);
    assert_eq!(count(&e), 1);
    assert_eq!(e.trials(kept_id).trials.len(), 1);
    // 只剩试问比分界新的运行也删掉
    e.run(Command::DeleteHistory { before: T0 + 1500 });
    assert_eq!(count(&e), 0);
    assert!(e.left("甲试问的回答").is_empty());
}

/// 取模型列表很慢时也能取消；没取到的一会儿内不再去取。
#[test]
fn cancelling_works_while_checking_the_params() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (_, id) = asked_once(&f, &e, "家务");
    // 让记住的列表过期
    e.clock.fetch_add(2 * 3_600_000, Ordering::SeqCst);
    let lists = || {
        let all = f.got.lock().unwrap();
        all.iter().filter(|g| g.path.ends_with("/models")).count()
    };
    let before = lists();
    let params = Some(ModelParams {
        effort: Some("high".into()),
        ..Default::default()
    });
    let again = trial_with(&e, id, &c, params);
    f.list_delay.store(5000, Ordering::SeqCst);
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        let t = s.spawn(|| e.ask_again(again.clone()));
        wait("取列表", || lists() == before + 1);
        assert_eq!(cancel(&e, id), 1);
        let t = t.join().unwrap();
        assert!(t.failed && t.error.unwrap().contains("你取消了"));
        assert_eq!(t.cost.unwrap().amount, 0.0, "没有发出去，没有花钱");
    });
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(f.asked().len(), 1);
    // 没有发出去的不占次数
    assert_eq!(info(&e).services[0].usage.calls, 1);

    f.list_delay.store(0, Ordering::SeqCst);
    f.no_list.store(true, Ordering::SeqCst);
    let before = lists();
    for _ in 0..2 {
        f.says("购物");
        assert!(!e.ask_again(again.clone()).failed);
    }
    assert_eq!(lists(), before + 1);
    // 用户自己看列表时每次都去取
    let service = info(&e).services[0].id.clone();
    e.fail(Command::ListModels { service });
    assert_eq!(lists(), before + 2);
}

/// 没有答成的、格式不对的、清理后的，都不能当成答好的换用。
#[test]
fn only_good_answers_can_be_used() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let id = asked_for_json(&f, &e);
    f.raw(500, json!({"error": {"message": "坏了"}}));
    let broken = e.ask_again(trial(&e, id, &c));
    f.says("不是");
    f.says("还不是");
    let shape = e.ask_again(trial(&e, id, &c));
    f.says(r#"{"kind":"购物"}"#);
    let good = e.ask_again(trial(&e, id, &c));
    assert!(broken.adopt.is_none() && shape.adopt.is_none() && good.adopt.is_some());
    e.clock.fetch_add(31 * 86_400_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    let after = e.trials(id).trials;
    let failed: Vec<_> = after.iter().map(|t| (t.failed, t.format)).collect();
    assert_eq!(
        failed,
        [(true, None), (true, Some(false)), (false, Some(true))]
    );
    assert!(
        after
            .iter()
            .all(|t| t.missing.is_some() && t.error.is_none())
    );
    for (t, ok) in after.iter().zip([false, false, true]) {
        assert_eq!(t.adopt.is_some(), ok);
        let r = e.sys().execute(use_it(t));
        assert_eq!(r.is_ok(), ok, "{r:?}");
        // 带上别的标识也不行
        if !ok {
            let digest = good.adopt.clone().unwrap().digest;
            let x = e.fail(Command::UseTrial {
                trial: t.id,
                digest,
            });
            assert!(x.message.contains("没有答成"), "{x}");
        }
    }
}

/// 看过之后配置或模型服务改了：不发，也不换。
#[test]
fn what_changed_after_looking_is_refused() {
    let (f, g, e) = (Fake::new(), Fake::new(), Env::new());
    let c = f.add(&e);
    let (_, id) = asked_once(&f, &e, "家务");
    let service = info(&e).services[0].id.clone();
    let seen = trial(&e, id, &c);
    save_config(&e, Some(&c), config(&service, "slow"));
    assert_eq!(e.fail(seen).code, CommandErrorCode::Stale);
    // 换了地址，内容会发给别的地方
    let seen = trial(&e, id, &c);
    save_service(&e, Some(&service), g.service(), Some(KEY));
    let x = e.fail(seen);
    assert!(x.code == CommandErrorCode::Stale && x.message.contains("没有发出去"));
    assert!(f.asked().len() == 1 && g.asked().is_empty() && count(&e) == 0);

    g.says("购物");
    let t = e.ask_again(trial(&e, id, &c));
    let seen = use_it(&t);
    save_service(&e, Some(&service), f.service(), Some(KEY));
    let x = e.fail(seen);
    assert!(x.code == CommandErrorCode::Stale && x.message.contains("没有换"));
    // 现在用的变了也要重看：可能从只留在本机变成发到云端
    let t = &e.trials(id).trials[0];
    assert!(!t.adopt.as_ref().unwrap().leaves_local);
    let mut cloud = f.service();
    cloud.base_url = "https://cloud.invalid/v1".into();
    let cloud = save_service(&e, None, cloud, None);
    let far = save_config(&e, None, config(&cloud, "big"));
    e.run(set_use("app:notes/sort", Some(&far)));
    assert_eq!(e.fail(use_it(t)).code, CommandErrorCode::Stale);
}

/// 核对之后、发送之前（在等模型列表）改了设置：只会发给核对过的那个，或者不发。
#[test]
fn changes_between_checking_and_sending_do_not_redirect() {
    type Change = fn(&Env, &Fake, &str);
    let changes: [(&str, Change); 3] = [
        ("改地址", |e, g, id| {
            save_service(e, Some(id), g.service(), Some(KEY));
        }),
        ("改密钥", |e, _, id| {
            let service = info(e).services.remove(0).service;
            save_service(e, Some(id), service, Some("sk-new-456"));
        }),
        ("删服务", |e, g, id| {
            let other = save_service(e, None, g.service(), None);
            let other = save_config(e, None, config(&other, "fast"));
            let old = (info(e).configs.into_iter())
                .find(|c| c.config.service == id)
                .unwrap();
            e.run(Command::RemoveModelConfig {
                id: old.id,
                replace_with: Some(other),
            });
            e.run(Command::RemoveModelService { id: id.into() });
        }),
    ];
    for (what, change) in changes {
        let (f, g, e) = (Fake::new(), Fake::new(), Env::new());
        let c = f.add(&e);
        let service = info(&e).services[0].id.clone();
        let (_, id) = asked_once(&f, &e, "家务");
        e.clock.fetch_add(2 * 3_600_000, Ordering::SeqCst);
        f.list_delay.store(1500, Ordering::SeqCst);
        f.says("购物");
        g.says("不该问到这里");
        let lists = || {
            let all = f.got.lock().unwrap();
            all.iter().filter(|g| g.path.ends_with("/models")).count()
        };
        let before = lists();
        let params = Some(ModelParams {
            effort: Some("high".into()),
            ..Default::default()
        });
        let r = std::thread::scope(|s| {
            let t = s.spawn(|| e.sys().execute(trial_with(&e, id, &c, params)));
            wait("取列表", || lists() == before + 1);
            change(&e, &g, &service);
            t.join().unwrap()
        });
        assert!(g.asked().is_empty(), "{what}");
        let asked = f.asked();
        match r {
            Err(x) => assert_eq!(x.code, CommandErrorCode::Stale, "{what} {x}"),
            Ok(Response::Trial(t)) => assert_eq!(asked.len(), 1 + usize::from(!t.failed), "{what}"),
            r => panic!("{r:?}"),
        }
        if what == "改密钥" {
            assert_eq!(asked.len(), 2);
            assert!(asked[1].head.contains("sk-new-456") && !asked[1].head.contains(KEY));
        }
    }
}

/// 从本机换到云端要先说明。
#[test]
fn going_from_local_to_the_cloud_is_pointed_out() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (_, id) = asked_once(&f, &e, "家务");
    f.says("购物");
    e.ask_again(trial(&e, id, &c));
    let service = info(&e).services[0].id.clone();
    let mut near = f.service();
    near.title = "近的".into();
    let near = save_service(&e, None, near, None);
    let near = save_config(&e, None, config(&near, "fast"));
    e.run(set_use("app:notes/sort", Some(&near)));
    let mut far = f.service();
    far.base_url = "https://cloud.invalid/v1".into();
    save_service(&e, Some(&service), far, None);
    let t = &e.trials(id).trials[0];
    let a = t.adopt.as_ref().unwrap();
    assert!(a.leaves_local && !a.current, "{a:?}");
    assert!(a.to.contains("cloud.invalid"));
}

/// 临时改过参数的：另存一套，换上后就是“现在用的”，再换也不再新建。
#[test]
fn a_temporary_change_is_saved_once() {
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let (_, id) = asked_once(&f, &e, "家务");
    let params = Some(ModelParams {
        effort: Some("high".into()),
        ..Default::default()
    });
    f.says("购物");
    let t = e.ask_again(trial_with(&e, id, &c, params.clone()));
    let a = t.adopt.clone().unwrap();
    assert!(a.saves && !a.current);
    f.says("购物");
    let plain = e.ask_again(trial(&e, id, &c));
    assert!(plain.adopt.as_ref().unwrap().current);
    let using = |e: &Env| {
        let i = info(e);
        let u = i.uses.iter().find(|u| u.key == "app:notes/sort").unwrap();
        (i.configs.len(), u.config.clone().unwrap())
    };
    let after = match e.run(use_it(&t)) {
        Response::TrialInfo(i) => i.trials,
        r => panic!("{r:?}"),
    };
    let (n, saved) = using(&e);
    assert_eq!(n, 2);
    let now = |i: usize, all: &[Trial]| {
        let a = all[i].adopt.clone().unwrap();
        (a.current, a.saves)
    };
    assert_eq!(
        (now(0, &after), now(1, &after)),
        ((true, false), (false, false))
    );
    // 同时又点一次：看到的已经旧了；看过新的再点，什么也不做
    assert_eq!(e.fail(use_it(&t)).code, CommandErrorCode::Stale);
    e.run(use_it(&after[0]));
    // 换回去再换过来，用的还是存过的那套
    e.run(use_it(&after[1]));
    assert_eq!(using(&e), (2, c));
    e.run(use_it(&e.trials(id).trials[0]));
    assert_eq!(using(&e), (2, saved.clone()));
    let kept = info(&e)
        .configs
        .into_iter()
        .find(|x| x.id == saved)
        .unwrap();
    assert_eq!(Some(kept.config.params), params);
    f.says("家务");
    e.trigger("notes");
    assert_eq!(f.asked().last().unwrap().body["reasoning_effort"], "high");
}

/// 原来格式不对问过两遍时，报告的是两遍的和，约多少词元仍按一遍算。
#[test]
fn tokens_are_for_one_pass() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let once = asked_for_json(&f, &e);
    f.says("不是 JSON");
    f.says(r#"{"kind":"家务"}"#);
    let twice = asked(&e.trigger("notes")).request_id;
    let (once, twice) = (e.trials(once), e.trials(twice));
    assert_eq!(
        (once.original.input_tokens, twice.original.input_tokens),
        (100, 200)
    );
    assert_eq!(once.tokens, twice.tokens);
}

/// 在应用的界面里点按钮引起的提问，也能换个模型再问，看中的能换上。
#[test]
fn a_question_asked_from_an_apps_page() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let service = info(&e).services[0].id.clone();
    let slow = save_config(&e, None, config(&service, "slow"));
    e.enable(package(
        "notes",
        1,
        json!({"triggers": [], "ui": {"actor": "main"}, "llm_uses": {"sort": {"title": "给笔记分类"}}}),
        "export async function view(): Promise<View> { return { type: 'text', text: '笔记' }; }
         export async function act(a: UiAction): Promise<string> {
           return (await llm.ask({ use: 'sort', instructions: '分类说明', content: String(a.values.text) })).text;
         }",
    ));
    e.run(record("notes", true));
    f.says("家务");
    let act = Command::AppAct {
        app: "notes".into(),
        version: 1,
        action: "sort".into(),
        data: Value::Null,
        values: serde_json::from_value(json!({"text": "买牛奶"})).unwrap(),
        label: "分类".into(),
    };
    let Response::Triggered(d) = e.run(act) else {
        panic!()
    };
    assert_eq!(d.entry.app_says.as_deref(), Some("家务"));
    let id = asked(&d).request_id;
    let i = e.trials(id);
    assert_eq!((i.problem.as_deref(), i.turn_on), (None, false));
    assert_eq!(i.original.text.as_deref(), Some("家务"));
    f.says("购物");
    let t = e.ask_again(trial(&e, id, &slow));
    assert_eq!(
        (t.text.as_deref(), t.error.as_deref()),
        (Some("购物"), None)
    );
    let got = f.asked();
    let mut again = got[1].body.clone();
    again["model"] = got[0].body["model"].clone();
    assert_eq!(got[0].body, again);
    e.run(use_it(&t));
}
