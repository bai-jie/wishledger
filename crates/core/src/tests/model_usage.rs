//! 使用记录：谁用的、每一次，和上限算的是同一份。

use super::{
    models::{ASKERS, Fake, KEY, with_askers},
    *,
};
use crate::{
    contents::ContentScope,
    llm::{LlmConfig, LlmUse},
    model_usage::{CallCursor, CallPlace, CallStatus, ModelCall, ModelUsage, UsedFor},
    models::{Cost, DAY, add_cost},
};

fn usage(e: &Env, days: u32) -> ModelUsage {
    match e.run(Command::ModelUsage { days }) {
        Response::ModelUsage(u) => u,
        r => panic!("{r:?}"),
    }
}

fn page(e: &Env, days: u32, before: Option<CallCursor>) -> (Vec<ModelCall>, Option<CallCursor>) {
    match e.run(Command::ModelCalls { days, before }) {
        Response::ModelCalls(c) => (c.calls, c.next),
        r => panic!("{r:?}"),
    }
}

fn calls(e: &Env) -> Vec<ModelCall> {
    page(e, 1, None).0
}

fn amounts(mut all: Vec<Cost>) -> Vec<(String, i64)> {
    all.sort_by(|a, b| a.unit.cmp(&b.unit));
    let one = |c: Cost| (c.unit, (c.amount * 1e6).round() as i64);
    all.into_iter().map(one).collect()
}

/// 直接放几次提问，`ago` 毫秒以前，像更新以前的那样没有写是为了什么。
fn past(e: &Env, what: &str, service: &str, unit: &str, ago: i64, cost: Option<f64>, n: usize) {
    let time = e.clock.load(Ordering::SeqCst) - ago;
    let sql = "INSERT INTO model_calls(time, use, service, config, model, input, output, cost, unit, estimated, partial, ms, failed)
        VALUES(?1, ?2, ?3, 'x', 'old', 100, 10, ?4, ?5, 0, 0, 5, 0)";
    let store = &e.sys().core().store;
    store
        .tx(|tx| {
            for _ in 0..n {
                tx.execute(sql, rusqlite::params![time, what, service, cost, unit])?;
            }
            Ok(())
        })
        .unwrap();
}

/// 应用、许愿、审批、解释各问一次。
fn asked() -> (Fake, Env) {
    let (f, e) = with_askers(|_| {});
    for (what, ask) in ASKERS {
        assert_eq!(ask(&f, &e), None, "{what}");
    }
    (f, e)
}

#[test]
fn the_sums_are_the_ones_the_limits_count() {
    let (_f, e) = asked();
    let service = super::models::info(&e).services[0].id.clone();
    // 换过单位、不知道花费、已经删掉的服务、一天以前的
    past(&e, "app:notes/sort", &service, "积分", 1000, Some(3.0), 2);
    past(&e, "trial:notes/sort", &service, "美元", 1000, None, 1);
    past(&e, "wish", "gone", "美元", 1000, Some(0.25), 1);
    past(
        &e,
        "app:notes/sort",
        &service,
        "美元",
        2 * DAY,
        Some(9.0),
        1,
    );
    // 外部命令也算用过模型
    let script = r#"echo '{"total_cost_usd": 0.5, "structured_output": {}}'"#;
    let command = vec!["/bin/sh".into(), "-c".into(), script.into()];
    let what = LlmUse::Wish;
    e.run(Command::SetLlmConfig {
        what,
        config: Some(LlmConfig { command }),
    });
    let to = "/bin/sh".to_string();
    e.run(Command::AcceptWishNotice { to });
    let Response::Wish(_) = e.run(Command::Wish {
        text: "用命令写".into(),
        app: None,
    }) else {
        panic!()
    };
    e.sys().wait_idle();

    let u = usage(&e, 1);
    assert_eq!(u.by_removed, 1);
    assert!(u.by_command >= 1, "{u:?}");
    let (mut n, mut unknown, mut failed, mut costs) = (0, 0, 0, vec![]);
    let core = e.sys().core();
    for id in [&*service, "gone", ""] {
        let s = core.model_usage("service", id).unwrap();
        n += s.calls;
        unknown += s.unknown_cost;
        failed += s.failed;
        s.costs.into_iter().for_each(|c| add_cost(&mut costs, c));
    }
    let t = &u.total;
    assert_eq!(
        (t.calls, t.unknown_cost, t.failed + t.stopped),
        (n, unknown, failed)
    );
    assert_eq!(amounts(t.costs.clone()), amounts(costs));
    // 分开的加起来就是合计，每一次也都列了
    let mut parts = vec![];
    for x in &u.used_by {
        let all = x.spent.costs.iter().cloned();
        all.for_each(|c| add_cost(&mut parts, c));
    }
    assert_eq!(amounts(parts), amounts(t.costs.clone()));
    let sum: u32 = u.used_by.iter().map(|x| x.spent.calls).sum();
    assert_eq!((sum, calls(&e).len() as u32), (t.calls, t.calls));
    // 上限用的 24 小时以外的，要看长一点才有
    assert_eq!(usage(&e, 7).total.calls, n + 1);
    for days in [0, 91] {
        let c = Command::ModelUsage { days };
        assert_eq!(e.fail(c).code, CommandErrorCode::Invalid);
    }
}

#[test]
fn each_call_leads_to_what_it_was_for() {
    let (f, e) = asked();
    let all = calls(&e);
    let of = |all: &[ModelCall], k| all.iter().find(|c| c.kind == k).unwrap().clone();
    let app = of(&all, UsedFor::App);
    let Some(CallPlace::Run(run)) = app.place else {
        panic!("{app:?}")
    };
    assert_eq!(e.detail(run).entry.app_id, "notes");
    assert_eq!(app.app.as_deref(), Some("notes"));
    assert_eq!((app.input_tokens, app.status), (100, CallStatus::Done));
    assert!(matches!(
        of(&all, UsedFor::Wish).place,
        Some(CallPlace::Wish(_))
    ));
    let approval = of(&all, UsedFor::Approval);
    assert_eq!(approval.app.as_deref(), Some("mv"));
    assert!(matches!(approval.place, Some(CallPlace::Run(_))));
    let explain = of(&all, UsedFor::Explain);
    assert_eq!(explain.place, Some(CallPlace::Explain("notes".into())));
    assert!(all.iter().all(|c| !c.unlinked && !c.deleted && !c.erased));
    // 没有内容，也没有密钥
    let text = serde_json::to_string(&all).unwrap();
    assert!(!text.contains("买牛奶") && !text.contains("打招呼") && !text.contains(KEY));

    // 以前的版本问的：知道是谁，不知道是哪一次
    past(&e, "app:notes/sort", "s", "美元", 0, None, 1);
    let old = calls(&e).into_iter().find(|c| c.unlinked).unwrap();
    assert_eq!((old.app.as_deref(), &old.place), (Some("notes"), &None));

    // 没有答成的
    f.raw(401, json!({"error": {"message": "bad key"}}));
    e.trigger("notes");
    assert_eq!(calls(&e)[0].status, CallStatus::Failed);

    // 删了内容、卸载了应用，照样列着
    let what = ContentScope::Run(run);
    e.run(Command::DeleteContents { what });
    let id = app.id;
    let find = |e: &Env| calls(e).into_iter().find(|c| c.id == id).unwrap();
    let c = find(&e);
    assert!(c.erased && c.place == Some(CallPlace::Run(run)) && c.cost == app.cost);
    let before = usage(&e, 1).total;
    super::uninstall::uninstall(&e, "notes", false);
    let c = find(&e);
    assert!(c.uninstalled && !c.deleted, "{c:?}");
    let u = usage(&e, 1);
    assert_eq!(u.total, before);
    assert!(
        u.used_by
            .iter()
            .any(|x| x.kind == UsedFor::App && x.uninstalled)
    );

    // 历史删了，这里还知道花了多少
    let now = e.clock.fetch_add(1000, Ordering::SeqCst);
    e.run(Command::DeleteHistory { before: now + 1 });
    let c = find(&e);
    assert!(
        c.deleted && c.place.is_none() && c.cost == app.cost,
        "{c:?}"
    );
}

#[test]
fn calls_come_a_page_at_a_time() {
    let e = Env::new();
    // 同一毫秒的也不漏、不重
    past(&e, "app:x/a", "s", "美元", 5, Some(0.1), 70);
    past(&e, "app:x/a", "s", "美元", 9, Some(0.1), 50);
    let (mut ids, mut before, mut pages) = (vec![], None, 0);
    loop {
        let (calls, next) = page(&e, 7, before);
        ids.extend(calls.iter().map(|c| c.id));
        pages += 1;
        match next {
            Some(_) => before = next,
            None => break,
        }
    }
    assert_eq!((ids.len(), pages), (120, 3));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 120);
}
