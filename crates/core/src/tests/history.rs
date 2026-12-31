use std::time::Instant;

use super::{
    devices::{PHONE, new},
    *,
};
use crate::{devices::DeviceRights, ledger::NewRecord, types::Event, ui};

const H: i64 = 3_600_000;
const DAY: i64 = 24 * H;

fn manual(app: &str, payload: Value) -> Event {
    Event {
        event_type: "manual".into(),
        payload,
        source: "manual/main".into(),
        target: Some(app.into()),
    }
}

fn runs_of(e: &Env, app: &str, kind: &str) -> Vec<Record> {
    let mut all = e.records(RecordType::RunStart);
    all.retain(|r| r.body["app_id"] == app && r.body["kind"] == kind);
    all
}

/// 直接往账本里写很多次没有变化的运行，每次读一个网页。
fn quiet_runs(e: &Env, app: &str, n: usize) {
    let add = |kind, body| NewRecord::new(kind, body);
    let store = &e.sys().core().store;
    store
        .tx(|tx| {
            for _ in 0..n {
                let append = |r| crate::ledger::append(tx, T0, r);
                let event = json!({"type": "timer", "source": "time/main", "payload": {}, "depth": 0, "deliver_to": [app]});
                let event = append(add(RecordType::Event, event))?;
                let start = json!({"app_id": app, "app_name": app, "app_version": 1,
                    "actor_id": format!("{app}/main"), "kind": "event", "message": {}, "settings": {}});
                let run = append(add(RecordType::RunStart, start).parent(event))?;
                let ask = json!({"app_id": app, "app_version": 1, "actor_id": format!("{app}/main"),
                    "capability": "net.get", "args": {"url": "https://example.com/"}});
                let request = append(add(RecordType::Request, ask).run(run).parent(run))?;
                let reply = json!({"reply": {"ok": {"status": 200, "text": "x"}}});
                append(add(RecordType::Reply, reply).run(run).request(request))?;
                let end = json!({"status": "succeeded", "result": null});
                append(add(RecordType::RunEnd, end).run(run).parent(run))?;
            }
            Ok(())
        })
        .unwrap();
}

/// 加数，有请求才做。
fn counter() -> Package {
    provider(
        "counter",
        "counter.add",
        json!({"state": true}),
        r#"if (message.kind !== "request") return;
           const old = ((await state.get({ key: "sum" })).value ?? 0) as number;
           const n = old + (message.args as any).n;
           await state.set({ key: "sum", value: n });
           return { n };"#,
    )
}

fn asks(capability: &str) -> Package {
    let body = format!(
        "if ((message as any).source !== 'manual/main') return;
         return String((await request('{capability}', {{ n: 1 }}) as any).n);"
    );
    let m = json!({"permissions": {capability: true}});
    package("user", 1, m, &actor(&body))
}

/// 要把全部运行、全部记录翻一遍的查法。
fn walks_everything(plan: &str) -> bool {
    let table = plan.strip_prefix("SCAN ").map(|t| t.split(' ').next());
    matches!(
        table,
        Some(Some(
            "records"
                | "r"
                | "s"
                | "q"
                | "e"
                | "o"
                | "c"
                | "model_calls"
                | "model_call_links"
                | "m"
                | "l"
        ))
    ) || plan.contains("records_type (type=?)")
}

/// 平时一直在做的事，花的时间不随历史变长。
#[test]
fn everyday_queries_do_not_walk_the_whole_history() {
    let e = Env::new();
    e.enable(counter());
    e.enable(asks("counter.add"));
    let run = e.trigger("user").entry.run_id.unwrap();
    let phone = new(PHONE, "手机", DeviceRights::Operate);
    e.sys().core().add_device(phone).unwrap();
    let timeline = |app: Option<&str>| Command::Timeline {
        app: app.map(Into::into),
        before: None,
        limit: 100,
        attention_first: false,
    };
    let (_, plans) = e.sys().core().store.plans(|| {
        e.run(timeline(None));
        e.run(timeline(Some("counter")));
        e.run(Command::Run { run });
        e.run(Command::Apps {});
        e.run(Command::Approvals {});
        e.run(Command::Storage {});
        e.run(Command::ModelUsage { days: 30 });
        let before = Some(crate::model_usage::CallCursor { steady: T0, id: 1 });
        e.run(Command::ModelCalls { days: 30, before });
        e.sys().last_record().unwrap();
        e.sys().tick().unwrap();
        e.trigger("user");
        e.undo(run);
        // 从别的设备来的
        let trigger = Command::Trigger { app: "user".into() };
        e.sys().execute_from(&PHONE, trigger).unwrap();
        e.sys().execute_from(&PHONE, timeline(None)).unwrap();
        e.run(Command::Devices {});
        e.run(Command::Ports {});
        e.records(RecordType::Command);
        e.sys().wait_idle();
    });
    assert!(plans.len() > 10, "{}", plans.len());
    let bad: Vec<_> = (plans.iter())
        .filter(|(_, p)| p.iter().any(|l| walks_everything(l)))
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// 合并成一行的运行很多时，时间线也有总量上限。
#[test]
fn a_long_quiet_history_opens_quickly() {
    let e = Env::new();
    e.enable(package("x", 1, json!({}), &actor("")));
    quiet_runs(&e, "x", 3000);
    let start = Instant::now();
    let t = e.timeline();
    let took = start.elapsed();
    assert!(t[0].merged > 1000, "{}", t[0].merged);
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// 几个月的历史。平时不跑：`cargo test -- --ignored --nocapture big_history`。
#[test]
#[ignore = "要写几十万条记录"]
fn big_history_stays_fast() {
    let e = Env::new();
    e.enable(package("x", 1, json!({}), &actor("")));
    let time = |what: &str, most: u64, f: &dyn Fn()| {
        let start = Instant::now();
        f();
        let took = start.elapsed();
        println!("{what}：{took:?}");
        assert!(took < Duration::from_secs(most), "{what}：{took:?}");
    };
    // 分几次写，日志文件不会太大
    for _ in 0..10 {
        quiet_runs(&e, "x", 3000);
        e.sys().core().store.checkpoint().unwrap();
    }
    let store = &e.sys().core().store;
    let put = |tx: &rusqlite::Transaction, i: usize| {
        let body = json!({"app_id": "x", "detail": format!("{i} {}", "长".repeat(1400))});
        crate::ledger::append(tx, T0, NewRecord::new(RecordType::Pause, body))
    };
    store
        .tx(|tx| (0..10_000).try_for_each(|i| put(tx, i).map(|_| ())))
        .unwrap();
    time("时间线", 10, &|| drop(e.timeline()));
    time("清理", 10, &|| {
        assert_eq!(e.sys().core().purge().unwrap(), 0)
    });
    time("删除历史", 60, &|| {
        e.run(Command::DeleteHistory { before: T0 });
    });
}

/// 别的记录还在用的内容留着，没有用的删掉。
#[test]
fn deleting_history_keeps_contents_still_used() {
    let e = Env::new();
    let store = &e.sys().core().store;
    let put = |time: i64, text: &str| {
        let body = json!({"app_id": "x", "detail": text.repeat(3000)});
        store.append(time, NewRecord::new(RecordType::Pause, body))
    };
    put(T0, "甲").unwrap();
    put(T0, "乙").unwrap();
    let kept = put(T0 + 10, "乙").unwrap();
    e.run(Command::DeleteHistory { before: T0 + 5 });
    assert_eq!(store.size().unwrap().0, 1);
    let r = store.record(kept).unwrap().unwrap();
    assert_eq!(
        store.resolve(&r, "/detail").unwrap(),
        json!("乙".repeat(3000))
    );
}

// ---------- 系统时间不对 ----------

#[test]
fn timers_go_on_after_the_clock_is_set_back() {
    let e = Env::with(|o| o.limits.runs_per_window = 2);
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    e.enable(package("hourly", 1, m, &actor("")));
    let at = |t: i64| {
        e.clock.store(t, Ordering::SeqCst);
        e.sys().tick().unwrap();
        e.sys().wait_idle();
        runs_of(&e, "hourly", "event").len()
    };
    // 往后跳了八小时，又走了一会儿
    assert_eq!(at(T0 + 8 * H), 1);
    assert_eq!(at(T0 + 9 * H), 2);
    // 改回来：从现在重新计，在时间线里说一声，只说一次
    assert_eq!(at(T0 + 2 * H), 2);
    assert_eq!(at(T0 + 2 * H + 1000), 2);
    let said = |e: &Env| {
        let all = e.timeline().into_iter();
        all.filter(|t| t.summary == "系统时间往回改了，它的定时从现在重新计")
            .count()
    };
    assert_eq!(said(&e), 1);
    assert_eq!(at(T0 + 3 * H), 3);
    // 在错的时间里运行的不算在最近几分钟里
    assert_eq!(e.app("hourly").status, AppStatus::Enabled);
    assert_eq!(e.app("hourly").next_run, Some(T0 + 4 * H));
}

/// 在错的时间里提前跑过的，真到了点还要跑。
#[test]
fn a_daily_timer_runs_at_the_real_time_too() {
    use chrono::{Local, TimeZone};
    let local = |h: u32, m: u32| {
        let t = Local.with_ymd_and_hms(2026, 1, 5, h, m, 0).unwrap();
        t.timestamp_millis()
    };
    let e = Env::new();
    e.clock.store(local(13, 0), Ordering::SeqCst);
    let m = json!({"triggers": [{"event": "timer", "daily": "21:00", "actor": "main"}]});
    e.enable(package("daily", 1, m, &actor("")));
    let at = |t: i64| {
        e.clock.store(t, Ordering::SeqCst);
        e.sys().tick().unwrap();
        e.sys().wait_idle();
        runs_of(&e, "daily", "event").len()
    };
    assert_eq!(at(local(21, 0)), 1);
    for h in 13..21 {
        assert_eq!((at(local(h, 5)), at(local(h, 59))), (1, 1));
    }
    assert_eq!(at(local(21, 0)), 2);
}

#[test]
fn a_wrong_clock_does_not_purge() {
    let mut e = Env::new();
    let body = "await state.set({ key: 'v', value: '旧'.repeat(3000) });";
    e.enable(package(
        "x",
        1,
        json!({"permissions": {"state": true}}),
        &actor(body),
    ));
    e.trigger("x");
    let storage = |e: &Env| match e.run(Command::Storage {}) {
        Response::Storage(s) => s,
        r => panic!("{r:?}"),
    };
    let n = storage(&e).contents;
    assert!(n > 0);
    let jump = |e: &mut Env, t: i64| {
        e.clock.store(t, Ordering::SeqCst);
        e.sys().tick().unwrap();
        // 重启也记得
        e.restart();
    };
    jump(&mut e, T0 + 60 * DAY);
    let s = storage(&e);
    assert_eq!((s.contents, s.waits_until), (n, Some(T0 + 61 * DAY)));
    // 其间花的钱，改回来以后也算在最近一天里
    let store = &e.sys().core().store;
    let sql = "INSERT INTO model_calls(time, use, service, config, model, input, output, cost, unit, estimated, partial, ms, failed)
               VALUES(?1, 'u', 's', 'c', 'm', 1, 1, 0.5, '美元', 0, 0, 5, 0)";
    store.tx(|tx| tx.execute(sql, [T0 + 60 * DAY])).unwrap();
    jump(&mut e, T0 + H);
    let s = storage(&e);
    assert_eq!((s.contents, s.waits_until), (n, None));
    let spent = e.sys().core().model_usage("service", "s").unwrap();
    assert_eq!((spent.calls, spent.costs[0].amount), (1, 0.5));
    let all = e.sys().core().model_usage_by_source(1).unwrap().total;
    assert_eq!((all.calls, all.costs[0].amount), (1, 0.5));
    // 真的过了这么久：等一天再清理
    jump(&mut e, T0 + 60 * DAY);
    jump(&mut e, T0 + 60 * DAY + 23 * H);
    assert_eq!(storage(&e).contents, n);
    jump(&mut e, T0 + 61 * DAY);
    let s = storage(&e);
    assert_eq!((s.contents, s.waits_until), (0, None));
}

/// 每天 21:00 运行一次，花 0.5 美元，存下一份大块内容。返回运行过几次、
/// 内容还有几份、24 小时内花了多少。
struct Clocked {
    e: Env,
    /// 第一天 0 点
    day: i64,
}

impl Clocked {
    fn new() -> Self {
        use chrono::{Days, Local, NaiveTime, TimeZone};
        let today = Local.timestamp_millis_opt(T0).unwrap().date_naive();
        let day = (today + Days::new(1)).and_time(NaiveTime::MIN);
        let day = day.and_local_timezone(Local).unwrap().timestamp_millis();
        let e = Env::new();
        e.days_pass(1);
        e.clock.store(day + 20 * H, Ordering::SeqCst);
        e.sys().tick().unwrap();
        let body = "const old = (await state.get({ key: 'n' })).value as number ?? 0;
            await state.set({ key: 'n', value: old + 1 });
            await state.set({ key: 'v', value: String(old).repeat(5000) });";
        let m = json!({"permissions": {"state": true},
            "triggers": [{"event": "timer", "daily": "21:00", "actor": "main"}]});
        e.enable(package("daily", 1, m, &actor(body)));
        Self { e, day }
    }

    /// 第几天的几点（可以是很早以前），常驻进程看到了，清理了一次。
    fn at(&self, day: i64, hour: i64) -> (usize, u64, f64) {
        let e = &self.e;
        let core = e.sys().core();
        e.clock
            .store(self.day + day * DAY + hour * H, Ordering::SeqCst);
        let before = runs_of(e, "daily", "event").len();
        e.sys().tick().unwrap();
        e.sys().wait_idle();
        core.purge().unwrap();
        let runs = runs_of(e, "daily", "event").len();
        for _ in before..runs {
            let sql = "INSERT INTO model_calls(time, use, service, config, model, input, output, cost, unit, estimated, partial, ms, failed)
                       VALUES(?1, 'u', 's', 'c', 'm', 1, 1, 0.5, '美元', 0, 0, 5, 0)";
            let now = core.steady_now().unwrap();
            core.store.tx(|tx| tx.execute(sql, [now])).unwrap();
        }
        let spent = core.model_usage("service", "s").unwrap();
        let spent = spent.costs.first().map_or(0.0, |c| c.amount);
        (runs, core.store.size().unwrap().0, spent)
    }
}

/// 没对时就开机，过一会儿对了时。
#[test]
fn a_clock_once_far_too_early_loses_nothing() {
    let mut c = Clocked::new();
    let (runs, kept, spent) = c.at(0, 21);
    assert_eq!((runs, spent), (1, 0.5));
    assert!(kept > 0);
    let past = -6000;
    assert_eq!(c.at(past, 5), (1, kept, 0.5));
    // 重启也记得
    c.e.restart();
    // 错的时间里也到点运行，记下的东西一样保留、计数
    let (runs, more, spent) = c.at(past, 21);
    assert_eq!((runs, spent), (2, 1.0));
    assert!(more > kept);
    // 对了时：昨晚那次不再运行，花的钱还算着，内容都在
    assert_eq!(c.at(1, 14), (2, more, 1.0));
    c.e.restart();
    assert_eq!(c.at(1, 20), (2, more, 1.0));
    // 过一天：照常到点运行，内容还没有到期
    let (runs, all, _) = c.at(1, 21);
    assert_eq!(runs, 3);
    assert!(all > more);
    assert_eq!(c.at(2, 20), (3, all, 0.5));
    let said: Vec<_> = (c.e.timeline().into_iter())
        .filter(|t| t.summary.starts_with("系统时间"))
        .collect();
    assert_eq!(said.len(), 2);
    // 真到期了才清理
    for day in 2..40 {
        c.at(day, 20);
    }
    assert!(c.at(40, 20).1 < all + 38);
}

/// 错成很晚，又改回来。
#[test]
fn a_clock_once_far_too_late_loses_nothing() {
    let c = Clocked::new();
    let (_, kept, _) = c.at(0, 21);
    // 错过的补一次
    let (runs, more, spent) = c.at(60, 8);
    assert_eq!((runs, spent), (2, 1.0));
    assert!(more > kept);
    assert_eq!(c.at(0, 22), (2, more, 1.0));
    assert_eq!(c.at(1, 20), (2, more, 1.0));
    assert_eq!(c.at(1, 21).0, 3);
    assert_eq!(c.at(2, 20).2, 0.5);
}

#[test]
fn a_clock_jumping_to_and_fro_loses_nothing() {
    let c = Clocked::new();
    let (_, kept, _) = c.at(0, 21);
    for n in 0..3 {
        assert_eq!(c.at(-6000, 5 + n), (1, kept, 0.5));
        assert_eq!(c.at(0, 22 + n), (1, kept, 0.5));
    }
    let (runs, more, spent) = c.at(60, 8);
    assert_eq!((runs, spent), (2, 1.0));
    assert_eq!(c.at(-6000, 8), (2, more, 1.0));
    assert_eq!(c.at(1, 14), (2, more, 1.0));
    assert_eq!(c.at(1, 21).0, 3);
}

/// 只错几小时，运行过的不重复运行。
#[test]
fn a_clock_a_few_hours_off_does_not_run_twice() {
    let c = Clocked::new();
    let (_, kept, _) = c.at(0, 21);
    assert_eq!(c.at(0, 16), (1, kept, 0.5));
    assert_eq!(c.at(0, 17), (1, kept, 0.5));
    assert_eq!(c.at(0, 23), (1, kept, 0.5));
    assert_eq!(c.at(1, 20), (1, kept, 0.5));
    assert_eq!(c.at(1, 21).0, 2);
}

// ---------- 等别的应用、撤销 ----------

#[test]
fn waiting_for_another_app_is_not_counted_as_running() {
    use crate::approver::ASK_USER;
    let e = Env::with(can_answer);
    // 触发时等你批准，这期间占着自己
    let mut b = provider(
        "b",
        "b.get",
        json!({"fs.move": ["~/Downloads"]}),
        "if (message.kind === 'request') return { n: 7 };
         if ((message as any).source === 'manual/main')
           await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' });",
    );
    b.manifest.triggers =
        serde_json::from_value(json!([{"event": "timer", "every": "1h", "actor": "main"}]))
            .unwrap();
    e.enable(b);
    e.enable(asks("b.get"));
    ask_rule(&e, ASK_USER, "");
    e.file("a", "a");
    // 等的比一次运行的上限长也没关系
    std::thread::scope(|s| {
        let busy = s.spawn(|| e.trigger("b"));
        let p = wait_pending(&e);
        let user = s.spawn(|| e.trigger("user"));
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!user.is_finished());
        e.run(answer(&p, false));
        busy.join().unwrap();
        assert_eq!(says(&user.join().unwrap()), "7");
    });
    // 停用了就不再等，对方也不会再做它的请求
    let done = runs_of(&e, "b", "request").len();
    std::thread::scope(|s| {
        let busy = s.spawn(|| e.trigger("b"));
        let p = wait_pending(&e);
        let asked = e.records(RecordType::Request).len();
        let user = s.spawn(|| e.trigger("user"));
        while e.records(RecordType::Request).len() == asked {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        e.run(Command::Disable { app: "user".into() });
        assert!(user.join().unwrap().entry.error.unwrap().contains("停用"));
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        e.run(answer(&p, false));
        busy.join().unwrap();
    });
    assert_eq!(runs_of(&e, "b", "request").len(), done);
}

#[test]
fn waiting_for_another_app_has_its_own_limit() {
    let e = Env::with(|o| o.limits.app_run_time = Duration::from_millis(300));
    e.enable(counter());
    e.enable(asks("counter.add"));
    let core = e.sys().core();
    let held = core.locks.acquire("counter/main", core.new_chain()).ok();
    let d = e.trigger("user");
    let error = d.entry.error.unwrap();
    assert!(error.contains("等应用“counter”做完手头的事"), "{error}");
    assert!(d.failure.unwrap().reason.contains("一直在忙"));
    drop(held);
    assert_eq!(e.trigger("user").entry.error, None);
}

/// 撤销改到别的应用的数据：等它做完手头的。
#[test]
fn undo_waits_for_every_app_it_touches() {
    let e = Env::new();
    e.enable(counter());
    e.enable(asks("counter.add"));
    let run = e.trigger("user").entry.run_id.unwrap();
    let core = e.sys().core();
    let held = core.locks.acquire("counter/main", core.new_chain()).ok();
    std::thread::scope(|s| {
        let undo = s.spawn(|| e.undo(run));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!undo.is_finished());
        drop(held);
        assert_eq!(undo.join().unwrap().done.len(), 1);
    });
}

/// 执行计划时别的应用代做的部分没有自己的运行，撤销时也要等它。
#[test]
fn undoing_a_plan_waits_for_the_apps_that_did_its_parts() {
    let e = Env::new();
    e.enable(counter());
    let mut user = asks("counter.add");
    let code = user.sources.values_mut().next().unwrap();
    *code = code.replace("if ((message as any).source !== 'manual/main') return;", "");
    e.enable(user);
    let plan = e.preview("user");
    assert!(plan.items.iter().any(|i| i.actor_id == "counter/main"));
    let run = e.confirm(plan.id).run_id;
    let core = e.sys().core();
    let held = core.locks.acquire("counter/main", core.new_chain()).ok();
    std::thread::scope(|s| {
        let undo = s.spawn(|| e.undo(run));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!undo.is_finished());
        drop(held);
        assert_eq!(undo.join().unwrap().done.len(), 1);
    });
}

// ---------- 退出和中断 ----------

#[test]
fn exit_leaves_queued_events_for_the_next_start() {
    let mut e = Env::new();
    let body = "for (let i = 0; i < 3e6; i++) {} return String((message as any).payload?.n);";
    e.enable(package("slow", 1, json!({}), &actor(body)));
    let core = e.sys().core();
    let held = core.locks.acquire("slow/main", core.new_chain()).ok();
    for n in 0..5 {
        core.publish(manual("slow", json!({"n": n})), None, 0)
            .unwrap();
    }
    // 界面操作不补做，所以做完
    let mut act = manual("slow", json!({"action": "x", "label": "", "version": 1}));
    act.event_type = ui::ACTION.into();
    core.publish(act, None, 0).unwrap();
    drop(held);
    while runs_of(&e, "slow", "event").is_empty() {
        std::thread::sleep(Duration::from_millis(1));
    }
    e.sys().shut_down();
    let first = runs_of(&e, "slow", "event").len();
    assert!(first < 5, "{first}");
    assert_eq!(runs_of(&e, "slow", "action").len(), 1);
    e.restart();
    e.sys().wait_idle();
    let runs = runs_of(&e, "slow", "event");
    let mut n: Vec<_> = (runs.iter())
        .map(|r| r.body["message"]["payload"]["n"].as_i64())
        .collect();
    n.sort();
    assert_eq!(n, (0..5).map(Some).collect::<Vec<_>>());
    assert_eq!(runs_of(&e, "slow", "action").len(), 1);
}

#[test]
fn deleting_all_history_keeps_events_not_handled_yet() {
    let mut e = Env::new();
    e.enable(package("x", 1, json!({}), &actor("")));
    e.trigger("x");
    let core = e.sys().core();
    let held = core.locks.acquire("x/main", core.new_chain()).ok();
    let mut events = vec![];
    for n in 0..2 {
        let p = core.publish(manual("x", json!({"n": n})), None, 0).unwrap();
        events.push(p.id);
    }
    e.run(Command::DeleteHistory { before: T0 + 1 });
    // 以前的删了
    assert!(e.records(RecordType::RunStart).is_empty());
    // 没有处理就退出了
    core.close();
    drop(held);
    e.sys().wait_idle();
    assert!(e.records(RecordType::RunStart).is_empty());
    e.restart();
    e.sys().wait_idle();
    let done: Vec<_> = (runs_of(&e, "x", "event").iter())
        .map(|r| r.parent_id.unwrap())
        .collect();
    assert_eq!(done, events);
}

/// 事件是一次运行发出的：那次运行整个留着。
#[test]
fn deleting_history_keeps_the_run_that_sent_a_waiting_event() {
    let e = Env::new();
    e.enable(package("x", 1, json!({}), &actor("")));
    let old = e.trigger("x").entry.run_id.unwrap();
    let run = e.trigger("x").entry.run_id.unwrap();
    let core = e.sys().core();
    let add = |r| core.store.append(T0, r).unwrap();
    let ask = json!({"app_id": "x", "capability": "events.publish", "args": {}});
    let ask = add(NewRecord::new(RecordType::Request, ask)
        .run(run)
        .parent(run));
    let event = json!({"type": "x.done", "source": "x/main", "payload": {}, "depth": 1, "deliver_to": ["x"]});
    let event = add(NewRecord::new(RecordType::Event, event).parent(ask));
    let reply = json!({"reply": {"ok": null}});
    add(NewRecord::new(RecordType::Reply, reply)
        .run(run)
        .request(ask));
    e.run(Command::DeleteHistory { before: T0 + 1 });
    let there = |id| core.store.record(id).unwrap().is_some();
    assert!(!there(old));
    assert!(there(run) && there(ask) && there(event));
}

#[test]
fn a_crash_while_installing_leaves_nothing() {
    let root = tempfile::tempdir().unwrap();
    drop(Env::with(|o| *o = options(root.path())));
    crash(root.path(), "installing");
    let e = reopened(root.path());
    e.enable(package("x", 1, json!({}), &actor("return '新的'")));
    assert_eq!(says(&e.trigger("x")), "新的");
}
