//! 试问：换个模型或参数，用同样的输入再问一次，和原来的比较。

use super::{
    contents::{all, asker, delete},
    models::{Fake, config, info, reply, save_config, save_service, set_price, set_use},
    *,
};
use crate::{
    capability::to_value,
    contents::ContentScope,
    models::{Cost, ModelParams},
    timeline::Operation,
    trial::{Trial, TrialInfo},
};

fn record(app: &str, on: bool) -> Command {
    Command::SetRecordInput {
        app: Some(app.into()),
        on,
    }
}
fn trial(request: i64, config: &str) -> Command {
    Command::RunTrial {
        request,
        config: config.into(),
        params: None,
    }
}

impl Env {
    fn trials(&self, request: i64) -> TrialInfo {
        match self.run(Command::TrialInfo { request }) {
            Response::TrialInfo(t) => *t,
            r => panic!("{r:?}"),
        }
    }
    fn ask_again(&self, c: Command) -> Trial {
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
fn asked_once(f: &Fake, e: &Env, answer: &str) -> (RunDetail, i64) {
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
    assert_eq!(
        (i.problem.as_deref(), i.turn_on, i.tokens),
        (None, false, 100)
    );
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
        (c.amount - 0.12).abs() < 1e-9 && c.estimated && !c.partial,
        "{c:?}"
    );

    f.says("购物");
    let t = e.ask_again(trial(id, &slow));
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
    let t = e.ask_again(Command::RunTrial {
        request: id,
        config: fast.clone(),
        params: Some(params.clone()),
    });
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
        let x = e.fail(trial(id, &c));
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
    e.ask_again(trial(id, &c));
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
        assert_eq!(e.fail(trial(id, &c)).code, code);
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
    e.fail(trial(id, &c));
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
    assert_eq!(e.ask_again(trial(id, &c)).format, Some(true));
    // 两遍都不合格式：两遍的钱都算
    f.says("家务");
    f.says("还是家务");
    let t = e.ask_again(trial(id, &c));
    assert_eq!((t.format, t.text.as_deref()), (Some(false), None));
    assert!(t.error.unwrap().contains("没有按要求的格式回答"));
    assert!((t.cost.unwrap().amount - 0.02).abs() < 1e-9);
    // 服务出错
    f.raw(500, json!({"error": {"message": "坏了<b>"}}));
    let t = e.ask_again(trial(id, &c));
    assert_eq!((t.format, t.model.as_deref()), (None, Some("fast")));
    assert!(t.error.unwrap().contains("坏了<b>"));

    // 参数不合格、没有这套配置：不发出去，也不留下记录
    let n = (f.asked().len(), count(&e));
    let hot = ModelParams {
        temperature: Some(9.0),
        ..Default::default()
    };
    let bad = Command::RunTrial {
        request: id,
        config: c.clone(),
        params: Some(hot),
    };
    assert_eq!(e.fail(bad).code, CommandErrorCode::Invalid);
    assert_eq!(e.fail(trial(id, "none")).code, CommandErrorCode::NotFound);
    assert_eq!((f.asked().len(), count(&e)), n);

    // 每天的上限也管它
    let mut s = f.service();
    s.secret = info(&e).services[0].service.secret.clone();
    s.daily_calls = 1;
    save_service(&e, Some(&info(&e).services[0].id), s, None);
    let t = e.ask_again(trial(id, &c));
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
            .map(|_| s.spawn(|| e.ask_again(trial(id, &c))))
            .collect();
        while f.asked().len() < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(e.fail(trial(id, &c)).message.contains("最多同时试 3 套"));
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
        let t = s.spawn(|| e.fail(trial(id, &c)));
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
        e.ask_again(trial(id, &c));
    }
    f.raw(500, json!({"error": {"message": "乙出错的话"}}));
    e.ask_again(trial(id, &c));
    let mut before = e.trials(id).trials;
    let r = e.delete(ContentScope::Request(id));
    assert_eq!((r.requests, r.undoable), (1, 0));
    let after = e.trials(id).trials;
    for t in &mut before {
        (t.text, t.error, t.config, t.with) = (None, None, None, None);
        t.missing = Some("内容已由你删除".into());
    }
    assert_eq!(after, before);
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
    e.ask_again(trial(id, &slow));
    f.says("家务");
    e.trigger("notes");
    assert_eq!(f.asked().last().unwrap().body["model"], "fast");
    e.run(set_use("app:notes/sort", Some(&slow)));
    f.says("家务");
    e.trigger("notes");
    assert_eq!(f.asked().last().unwrap().body["model"], "slow");
}
