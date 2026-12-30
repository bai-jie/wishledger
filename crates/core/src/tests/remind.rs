//! 应用定好的提醒：到点、改期、取消、错过、重启、改时间、停用和卸载、权限、撤销、删除内容。

use super::{
    switches::choose,
    ui::{act, ui_package},
    *,
};
use crate::{approver::Choice, contents::ContentScope, scheduler::shown};

const MIN: i64 = 60_000;
const DAY: i64 = 86_400_000;

const CODE: &str = r#"
export async function view(context: Context): Promise<View> { return { type: "text", text: "有" }; }
export async function act(a: UiAction, context: Context): Promise<string | void> {
  if (a.name === "both") {
    await remind.set({ id: "z", at: a.data, title: "先" });
    await remind.set({ id: "z", at: a.data, title: "后" });
    return;
  }
  try {
    if (a.name === "set") await remind.set(a.data); else await remind.cancel(a.data);
  } catch (e) { return (e as RequestError).code; }
  return "好";
}"#;

fn enabled(id: &str) -> Env {
    let e = Env::new();
    install(&e, id);
    e
}

fn install(e: &Env, id: &str) {
    e.enable(ui_package(id, json!({"remind": true, "state": true}), CODE));
}

fn set(e: &Env, app: &str, id: &str, at: i64, daily: bool) -> RunDetail {
    let data = json!({"id": id, "at": shown(at), "daily": daily, "title": format!("该{id}了"), "body": "别忘"});
    act(e, app, "set", data, json!({})).unwrap()
}

fn cancel(e: &Env, app: &str, id: &str) -> RunDetail {
    act(e, app, "cancel", json!({"id": id}), json!({})).unwrap()
}

/// 到了这个时间，发出了哪些。
fn sent_at(e: &Env, now: i64) -> Vec<String> {
    e.clock.store(now, Ordering::SeqCst);
    sent(e)
}

fn sent(e: &Env) -> Vec<String> {
    e.notes.lock().unwrap().clear();
    e.sys().tick().unwrap();
    let all = e.notes.lock().unwrap();
    all.iter()
        .map(|n| format!("{} {}", n.title, n.body))
        .collect()
}

fn count(e: &Env, app: &str) -> u32 {
    e.app(app).reminders.map_or(0, |r| r.count)
}

/// 整分，`shown` 出来的正好是它。
fn from(ms: i64) -> i64 {
    (T0 + ms) / MIN * MIN
}

#[test]
fn reminds_once_even_after_a_restart() {
    let mut e = enabled("a");
    let at = from(10 * MIN);
    set(&e, "a", "交费", at, false);
    assert_eq!(e.app("a").reminders.unwrap().next, at);
    assert_eq!(e.sys().next_timer().unwrap(), Some(at));
    assert!(sent_at(&e, at - 1000).is_empty());
    e.restart();
    assert_eq!(sent_at(&e, at), ["该交费了 别忘"]);
    e.restart();
    assert!(sent_at(&e, at + 1000).is_empty());
    assert_eq!((count(&e, "a"), e.sys().next_timer().unwrap()), (0, None));
    assert_eq!(e.timeline()[0].summary, "提醒了你“该交费了”：别忘");
}

#[test]
fn a_notice_opens_the_apps_own_screen() {
    let e = enabled("a");
    let news = e.sys().core().listeners.add();
    let at = from(10 * MIN);
    set(&e, "a", "交费", at, false);
    sent_at(&e, at);
    assert_eq!(news.try_recv().unwrap().page, "open/a");
    // 停用以后界面不能用
    e.run(Command::Disable { app: "a".into() });
    e.sys().core().notify("a", "在吗", "", "");
    assert_eq!(news.try_recv().unwrap().page, "app/a");
}

#[test]
fn moves_and_cancels() {
    let e = enabled("a");
    let at = from(10 * MIN);
    set(&e, "a", "一", at, false);
    set(&e, "a", "二", at, false);
    set(&e, "a", "一", at + 5 * MIN, false);
    cancel(&e, "a", "二");
    assert_eq!(says(&cancel(&e, "a", "没有")), "好");
    assert_eq!(count(&e, "a"), 1);
    assert!(sent_at(&e, at + MIN).is_empty());
    assert_eq!(sent_at(&e, at + 5 * MIN).len(), 1);
}

#[test]
fn a_missed_one_comes_late_and_says_so() {
    let mut e = enabled("a");
    let (once, daily) = (from(10 * MIN), from(20 * MIN));
    set(&e, "a", "一次", once, false);
    set(&e, "a", "每天", daily, true);
    e.restart();
    // 关机三天：每样只补一次
    let got = sent_at(&e, once + 3 * DAY + 60 * MIN);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], format!("该一次了 别忘\n（原定 {}）", shown(once)));
    assert!(got[1].contains("原定"));
    assert_eq!(e.app("a").reminders.unwrap().next, daily + 4 * DAY);
    assert_eq!(sent_at(&e, daily + 4 * DAY), ["该每天了 别忘"]);
}

#[test]
fn daily_recovers_when_the_clock_was_far_ahead() {
    let e = enabled("a");
    let at = from(20 * MIN);
    e.clock.store(T0 + 300 * DAY, Ordering::SeqCst);
    set(&e, "a", "每天", at + 300 * DAY, true);
    assert!(sent_at(&e, T0).is_empty());
    assert_eq!(e.app("a").reminders.unwrap().next, at);
    assert_eq!(sent_at(&e, at).len(), 1);
}

#[test]
fn refuses_what_makes_no_sense() {
    let e = enabled("a");
    let bad = |at: &str, daily: bool| {
        let data = json!({"id": "x", "at": at, "daily": daily, "title": "t"});
        says(&act(&e, "a", "set", data, json!({})).unwrap()).to_string()
    };
    assert_eq!(bad(&shown(T0 - DAY), false), "invalid_args");
    assert_eq!(bad(&shown(T0 + 3000 * DAY), false), "invalid_args");
    assert_eq!(bad(&shown(T0 + 5 * DAY), true), "invalid_args");
    assert_eq!(bad("明天", false), "invalid_args");
    // 每天的，今天的过了就从明天起
    assert_eq!(bad(&shown(T0 - 60 * MIN), true), "好");
    let next = e.app("a").reminders.unwrap().next;
    assert!(next > T0 + 22 * 60 * MIN && next < T0 + DAY);
}

#[test]
fn has_a_limit_for_each_app() {
    let e = enabled("a");
    let at = from(10 * MIN);
    set(&e, "a", "0", at, false);
    let core = e.sys().core();
    core.store
        .tx(|tx| {
            for i in 1..200 {
                tx.execute(
                    "INSERT INTO reminders SELECT app, ?1, at, daily, title, body, request, held
                     FROM reminders WHERE id = '0'",
                    [i.to_string()],
                )?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(says(&set(&e, "a", "多", at, false)), "limit_exceeded");
    assert_eq!(says(&set(&e, "a", "7", at + MIN, false)), "好");
    install(&e, "b");
    assert_eq!(says(&set(&e, "b", "多", at, false)), "好");
}

/// 停用、启用，或不允许、重新允许。
fn stop(e: &Env) {
    e.run(Command::Disable { app: "a".into() });
}
fn start(e: &Env) {
    e.run(Command::Enable { app: "a".into() });
}

#[test]
fn stopping_keeps_them_silent_and_starting_tells_what_was_missed() {
    let mut e = enabled("a");
    let at = from(10 * MIN);
    set(&e, "a", "一", at, false);
    set(&e, "a", "二", at + MIN, false);
    set(&e, "a", "天天", at + 2 * MIN, true);
    set(&e, "a", "以后", at + 9 * MIN, false);
    let reminds = |e: &Env| {
        let c = Command::AppView {
            app: "a".into(),
            preview: false,
            search: None,
        };
        let Response::AppView(v) = e.run(c) else {
            panic!()
        };
        v.reminds
    };
    assert!(reminds(&e));
    stop(&e);
    assert!(!reminds(&e));
    let r = e.app("a").reminders.unwrap();
    assert_eq!((r.count, r.silent), (4, true));
    assert_eq!(e.sys().next_timer().unwrap(), None);
    assert!(sent_at(&e, at + 5 * MIN).is_empty());
    e.restart();
    assert!(sent(&e).is_empty());
    start(&e);
    let got = sent(&e);
    assert_eq!(got.len(), 1, "{got:?}");
    let (a, b) = (shown(at), shown(at + MIN));
    let day = &shown(at + 2 * MIN)[11..16];
    assert_eq!(
        got[0],
        format!("停用期间错过了 3 个提醒 {a} 该一了\n{b} 该二了\n每天 {day} 该天天了")
    );
    assert!(sent(&e).is_empty(), "只说一次");
    let told = e.timeline();
    assert!(
        told.iter()
            .any(|t| t.summary == format!("停用期间错过了 {a} 的提醒“该一了”：别忘"))
    );
    let r = e.app("a").reminders.unwrap();
    assert_eq!((r.count, r.next, r.silent), (2, at + 9 * MIN, false));
    assert_eq!(e.sys().next_timer().unwrap(), Some(at + 9 * MIN));
    assert_eq!(sent_at(&e, at + 9 * MIN), ["该以后了 别忘"]);
    assert_eq!(sent_at(&e, at + 2 * MIN + DAY), ["该天天了 别忘"]);
}

#[test]
fn a_long_list_of_missed_ones_is_cut() {
    let e = enabled("a");
    let at = from(10 * MIN);
    for i in 0..8 {
        set(&e, "a", &i.to_string(), at, false);
    }
    stop(&e);
    e.clock.store(at + MIN, Ordering::SeqCst);
    start(&e);
    let got = sent(&e);
    assert_eq!(got.len(), 1);
    assert!(got[0].ends_with("还有 3 个，见动态"), "{got:?}");
}

#[test]
fn a_new_version_keeps_them_unless_it_drops_the_permission() {
    let e = enabled("a");
    let at = from(10 * MIN);
    set(&e, "a", "一", at, false);
    set(&e, "a", "二", at + 5 * MIN, false);
    let update = |version, permissions| {
        let mut p = ui_package("a", permissions, CODE);
        p.manifest.version = version;
        e.enable(p);
    };
    update(2, json!({"remind": true, "state": true}));
    assert_eq!(e.app("a").reminders.unwrap().next, at);
    // 停用着换版本，也一样留着
    stop(&e);
    e.clock.store(at + MIN, Ordering::SeqCst);
    update(3, json!({"remind": true, "state": true}));
    let got = sent(&e);
    assert_eq!(got.len(), 1);
    assert!(got[0].starts_with("停用期间错过了 1 个提醒"), "{got:?}");

    let code = "export async function view(c: Context): Promise<View> { return { type: 'text', text: '4' }; }
        export async function act(a: UiAction): Promise<void> { await state.set({ key: 'k', value: 1 }); }";
    let mut p = ui_package("a", json!({"state": true}), code);
    p.manifest.version = 4;
    e.install(p.clone());
    assert!(e.app("a").reminders.unwrap().dropped_by_pending);
    e.enable(p);
    assert_eq!(count(&e, "a"), 0);
    let told = e.timeline();
    assert!(
        told.iter()
            .any(|t| t.summary.contains("原来定好的 1 个提醒取消了"))
    );
    assert!(sent_at(&e, at + 5 * MIN).is_empty());
}

#[test]
fn clearing_or_removing_the_app_forgets_them() {
    let e = enabled("a");
    let at = from(10 * MIN);
    let run = set(&e, "a", "一", at, false).entry.run_id.unwrap();
    e.run(Command::ClearAppData { app: "a".into() });
    assert_eq!(count(&e, "a"), 0);
    // 撤销不会放回清掉的
    set(&e, "a", "一", at, false);
    let gone = cancel(&e, "a", "一").entry.run_id.unwrap();
    e.run(Command::ClearAppData { app: "a".into() });
    e.undo(gone);
    e.undo(run);
    assert_eq!(count(&e, "a"), 0);

    install(&e, "b");
    set(&e, "b", "一", at + DAY, false);
    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: "b".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "b".into(),
        digest: c.digest,
        contents: false,
    });
    install(&e, "b");
    assert_eq!(count(&e, "b"), 0);
    assert!(sent_at(&e, at + DAY).is_empty());
}

#[test]
fn undo_takes_it_back_or_restores_it() {
    let e = enabled("a");
    let at = from(10 * MIN);
    let first = set(&e, "a", "一", at, false).entry.run_id.unwrap();
    let moved = set(&e, "a", "一", at + MIN, false).entry.run_id.unwrap();
    e.undo(moved);
    assert_eq!(e.app("a").reminders.unwrap().next, at);
    e.undo(first);
    assert_eq!(count(&e, "a"), 0);
    // 已经发过的，撤销时没有什么可取消，也不算失败
    let run = set(&e, "a", "二", at, false).entry.run_id.unwrap();
    assert_eq!(sent_at(&e, at).len(), 1);
    assert!(e.undo(run).skipped.is_empty());
    // 每天的发过一次以后还能撤销
    let run = set(&e, "a", "三", at + MIN, true).entry.run_id.unwrap();
    assert_eq!(sent_at(&e, at + MIN).len(), 1);
    e.undo(run);
    assert_eq!(count(&e, "a"), 0);
    // 原来的时刻过了，不放回来
    set(&e, "a", "四", at + 5 * MIN, false);
    let run = cancel(&e, "a", "四").entry.run_id.unwrap();
    e.clock.store(at + 6 * MIN, Ordering::SeqCst);
    e.undo(run);
    assert_eq!(count(&e, "a"), 0);
}

#[test]
fn obeys_the_switch_when_the_time_comes() {
    let e = enabled("a");
    let at = from(10 * MIN);
    set(&e, "a", "一", at, false);
    set(&e, "a", "天天", at, true);
    set(&e, "a", "做完的", at + MIN, false);
    set(&e, "a", "以后", at + 30 * MIN, false);
    choose(&e, "a", "remind", Choice::Deny);
    assert_eq!(says(&set(&e, "a", "二", at, false)), "denied");
    // 不允许了也能取消，不然重新允许后会响
    assert_eq!(says(&cancel(&e, "a", "做完的")), "好");
    assert!(e.app("a").reminders.unwrap().silent);
    assert!(sent_at(&e, at).is_empty());
    assert!(e.timeline()[0].summary.contains("没有提醒你"));
    let told = e.records(RecordType::Skip).len();
    assert!(sent_at(&e, at + 2 * MIN).is_empty());
    assert_eq!(e.records(RecordType::Skip).len(), told, "只记一次");
    assert_eq!(e.sys().next_timer().unwrap(), Some(at + 30 * MIN));
    // 定的时候同意过的，不用到时候再问
    choose(&e, "a", "remind", Choice::Allow);
    choose(&e, "a", "remind", Choice::Ask);
    let got = sent(&e);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(
        got[0].starts_with("不允许提醒期间错过了 2 个提醒"),
        "{got:?}"
    );
    assert_eq!(sent_at(&e, at + 30 * MIN), ["该以后了 别忘"]);
    assert_eq!(sent_at(&e, at + DAY), ["该天天了 别忘"]);
}

#[test]
fn setting_it_twice_in_one_run_keeps_the_last() {
    let e = enabled("a");
    let r = act(&e, "a", "both", json!(shown(from(10 * MIN))), json!({})).unwrap();
    assert!(r.entry.error.is_none());
    assert_eq!(e.app("a").reminders.unwrap().title, "后");
}

#[test]
fn deleting_contents_removes_what_was_said() {
    let e = enabled("a");
    let at = from(10 * MIN);
    let run = set(&e, "a", "秘密", at, false).entry.run_id.unwrap();
    sent_at(&e, at);
    e.run(Command::DeleteContents {
        what: ContentScope::Run(run),
    });
    let left = e.records(RecordType::Skip);
    assert_eq!(left[0].body["reminder"], at);
    let all = json!(left.iter().map(|r| &r.body).collect::<Vec<_>>()).to_string();
    assert!(!all.contains("秘密") && !all.contains("别忘"), "{all}");
    assert!(e.timeline()[0].summary.starts_with("提醒了你（"));
}

/// 系统不让弹出通知：照样算到点了，动态里如实写。
#[test]
fn one_that_could_not_pop_up_is_told_as_it_is() {
    let pops = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let p = pops.clone();
    let e = Env::with(move |o| {
        let p = p.clone();
        o.may_pop = Arc::new(move || p.load(Ordering::SeqCst));
    });
    let m = json!({"triggers": [], "ui": {"actor": "main"}, "name": "专注",
        "permissions": {"remind": true, "state": true}});
    e.enable(package("a", 1, m, CODE));
    let at = from(10 * MIN);
    set(&e, "a", "一", at, false);
    set(&e, "a", "二", at + 5 * MIN, false);
    sent_at(&e, at);
    pops.store(true, Ordering::SeqCst);
    sent_at(&e, at + 5 * MIN);
    let told: Vec<_> = e.timeline().into_iter().map(|t| t.summary).collect();
    for s in [
        "到了定好的时刻，系统不让弹出通知，没有提醒到你“该一了”：别忘",
        "提醒了你“该二了”：别忘",
    ] {
        assert!(told.iter().any(|t| t == s), "{told:?}");
    }
    // 写应用的名称，不写它的 ID
    assert!(e.timeline().iter().all(|t| t.app_name == "专注"));
}
