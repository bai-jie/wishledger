//! 卸载应用，和清除它保存的数据。

use super::{
    contents::delete,
    explain::{explain, info as explanations},
    models::{Fake, info as models, set_use},
    *,
};
use crate::{
    approver::ASK_USER,
    contents::{ContentScope, ContentsReport},
    explain::ExplainAsk,
    home::HomeChange,
    ledger::NewRecord,
    types::ErrorCode,
    uninstall::{AppData, UninstallCheck},
};

pub fn look(e: &Env, app: &str) -> UninstallCheck {
    match e.run(Command::CheckUninstall { app: app.into() }) {
        Response::UninstallCheck(c) => *c,
        r => panic!("{r:?}"),
    }
}

/// 看过的那份就是要做的。
fn command(c: &UninstallCheck, contents: bool) -> Command {
    Command::Uninstall {
        app: c.app.clone(),
        digest: c.digest.clone(),
        contents,
    }
}

pub fn uninstall(e: &Env, app: &str, contents: bool) -> Option<ContentsReport> {
    match e.run(command(&look(e, app), contents)) {
        Response::Uninstalled { contents } => contents,
        r => panic!("{r:?}"),
    }
}

fn clear(app: &str) -> Command {
    Command::ClearAppData { app: app.into() }
}

fn data(e: &Env, app: &str) -> AppData {
    match e.run(Command::AppData { app: app.into() }) {
        Response::AppData(d) => d,
        r => panic!("{r:?}"),
    }
}

fn installed(e: &Env) -> Vec<String> {
    let all = e.sys().core().apps().unwrap();
    all.into_iter().map(|a| a.app).collect()
}

fn detail(e: &Env, run: i64) -> RunDetail {
    match e.run(Command::Run { run }) {
        Response::Run(d) => *d,
        r => panic!("{r:?}"),
    }
}

/// 除账本、许愿和记着卸载过的 `removed` 以外，哪些表里还有它的名字。
fn mentions(e: &Env, app: &str) -> Vec<String> {
    let store = &e.sys().core().store;
    let mut out = vec![];
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table'
        AND name NOT IN ('records', 'run_bytes', 'contents', 'wishes', 'removed', 'model_calls')
        AND name NOT LIKE 'sqlite_%'";
    store
        .tx(|tx| {
            let names: Vec<String> = tx
                .prepare(tables)?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for t in names {
                let mut stmt = tx.prepare(&format!("SELECT * FROM {t}"))?;
                let n = stmt.column_count();
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    for i in 0..n {
                        if let Ok(s) = r.get::<_, String>(i)
                            && s.contains(app)
                        {
                            out.push(format!("{t}：{s}"));
                        }
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    out
}

/// 每次触发时把 a 移走、存一条数据；有设置、定时、用途，预演时也会做。
fn keeper(version: u32) -> Package {
    package(
        "keeper",
        version,
        json!({
            "name": "收着",
            "triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
            "settings": {"dir": {"title": "放哪", "default": "~/Downloads/d"}},
            "llm_uses": {"sort": {"title": "分类"}},
            "permissions": {"state": true, "fs.move": ["~/Downloads"]},
        }),
        &actor(
            "const n = (await state.get({ key: 'n' })).value ?? 0;
             await state.set({ key: 'n', value: (n as number) + 1 });
             try { await fs.move({ from: '~/Downloads/a', to: context.settings.dir + '/a' }); } catch {}
             return '第 ' + ((n as number) + 1) + ' 次';",
        ),
    )
}

fn set_dir(e: &Env, dir: &str) {
    e.run(Command::SetSettings {
        app: "keeper".into(),
        values: [("dir".into(), dir.into())].into(),
    });
}

fn rule_for(e: &Env, app: Option<&str>) {
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Deny,
            app: app.map(Into::into),
            capability: Some("net.get".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
}

#[test]
fn a_new_app_with_the_same_id_starts_from_nothing() {
    let (f, e) = (Fake::new(), Env::new());
    let config = f.add(&e);
    e.file("a", "x");
    e.install(keeper(1));
    set_dir(&e, "~/Downloads/我选的");
    e.finish_pending("keeper");
    assert!(e.dl("我选的/a").exists());
    e.enable(keeper(2));
    for key in ["app:keeper", "app:keeper/sort"] {
        e.run(set_use(key, Some(&config)));
    }
    e.run(Command::SetRecordInput {
        app: Some("keeper".into()),
        on: true,
    });
    e.run(Command::Opened {
        app: "keeper".into(),
    });
    e.run(Command::SetHome {
        change: HomeChange {
            pinned: Some(vec!["keeper".into()]),
            ..Default::default()
        },
    });
    rule_for(&e, Some("keeper"));
    rule_for(&e, None);
    f.says("{\"summary\": \"旧的解释\", \"sections\": []}");
    explain(&e, "keeper", ExplainAsk::Overview).unwrap();
    e.preview("keeper");

    let c = look(&e, "keeper");
    assert_eq!((c.name.as_str(), c.enabled, c.versions), ("收着", true, 2));
    assert_eq!((c.plans, c.models, c.rules.len()), (1, 2, 1));
    assert_eq!((c.running, c.approvals, c.explaining), (0, 0, false));
    assert_eq!(c.triggers.len(), 1);
    assert_eq!(c.data, data(&e, "keeper"));
    assert_eq!(c.data.items, 1);
    assert!(c.needed_by.is_empty() && c.wishes.is_empty());
    // 只是看，什么也没有改
    assert_eq!(look(&e, "keeper"), c);
    assert!(e.app("keeper").records_input);
    assert_eq!(uninstall(&e, "keeper", false), None);

    assert_eq!(installed(&e), Vec::<String>::new());
    assert_eq!(mentions(&e, "keeper"), Vec::<String>::new());
    let Response::Rules(rules) = e.run(Command::Rules {}) else {
        panic!()
    };
    assert_eq!(rules.len(), 1, "不针对它的规则留着");
    // 选过的模型不留下，那套配置以后还能删
    assert_eq!(models(&e).configs[0].used_by, ["default"]);
    let Response::UninstalledApps(gone) = e.run(Command::UninstalledApps {}) else {
        panic!()
    };
    assert_eq!((gone.len(), gone[0].name.as_str()), (1, "收着"));
    for c in [
        Command::Permissions {
            app: "keeper".into(),
            active: false,
        },
        Command::Enable {
            app: "keeper".into(),
        },
        Command::Trigger {
            app: "keeper".into(),
        },
        Command::CheckUninstall {
            app: "keeper".into(),
        },
        clear("keeper"),
    ] {
        assert_eq!(e.fail(c).code, CommandErrorCode::NotFound);
    }

    // 版本 1 的内容和以前的不同，也能装
    let mut p = keeper(1);
    p.sources.get_mut("main").unwrap().push_str("// 新的");
    e.install(p);
    let a = e.app("keeper");
    assert_eq!(a.next_step, Some(NextStep::ConfirmPermissions));
    assert_eq!(a.status, AppStatus::NotEnabledYet);
    assert!(!a.records_input && a.last_error.is_none());
    assert_eq!(a.pending.unwrap().settings["dir"], "~/Downloads/d");
    assert_eq!(data(&e, "keeper").items, 0);
    assert!(explanations(&e, "keeper").explanations.is_empty());
    let uses = models(&e).uses;
    let own = uses.iter().find(|u| u.key == "app:keeper/sort").unwrap();
    assert_eq!(own.chosen, None);
    e.finish_pending("keeper");
    // 又从第一次数起，行为也算第一次出现
    let d = e.trigger("keeper");
    assert_eq!(says(&d), "第 2 次");
    let Response::UninstalledApps(gone) = e.run(Command::UninstalledApps {}) else {
        panic!()
    };
    assert!(gone.is_empty(), "又装上了就不算");
}

#[test]
fn moved_files_can_be_put_back_after_uninstalling() {
    let e = Env::new();
    e.enable(keeper(1));
    e.file("a", "x");
    let run = e.trigger("keeper").entry.run_id.unwrap();
    let before = detail(&e, run);
    assert_eq!(
        (before.entry.undoable, before.entry.uninstalled),
        (2, false)
    );
    uninstall(&e, "keeper", false);

    let d = detail(&e, run);
    assert!(d.entry.uninstalled && d.operations.iter().all(|o| o.uninstalled));
    assert_eq!((d.entry.app_name.as_str(), says(&d)), ("收着", "第 2 次"));
    assert_eq!(d.entry.undoable, 1, "数据没有了，只有文件能撤销");
    // 又装了一个同名的，也不影响
    e.enable(keeper(1));
    let count = data(&e, "keeper");
    let r = e.undo(run);
    assert!(!r.enabled, "现在启用的不是那时的应用");
    assert_eq!((r.done.len(), r.skipped.len()), (1, 0), "{r:?}");
    let undo = detail(&e, r.run_id);
    assert!(undo.entry.uninstalled, "撤销的是以前那个应用做的事");
    assert!(undo.operations.iter().all(|o| o.uninstalled));
    assert!(e.dl("a").exists() && !e.dl("d").exists());
    assert_eq!(data(&e, "keeper"), count);
    let new = e.trigger("keeper");
    assert!(!new.entry.uninstalled && new.entry.undoable == 2);
    // 历史删掉了，就不用再分清
    e.clock.fetch_add(60_000, Ordering::SeqCst);
    e.run(Command::DeleteHistory {
        before: T0 + 30_000,
    });
    let removed = e.sys().core().removed().unwrap();
    assert!(removed.is_empty(), "{removed:?}");
}

/// “没有运行”也是时间线里的一行，要分清是卸载前的还是新装的。
#[test]
fn skipped_runs_of_the_old_app_are_marked() {
    let e = Env::new();
    for last in [false, true] {
        e.install(keeper(1));
        let skip = json!({"app_id": "keeper", "reason": "已停用"});
        let skip = NewRecord::new(RecordType::Skip, skip);
        e.sys().core().append(skip).unwrap();
        if !last {
            uninstall(&e, "keeper", false);
        }
    }
    let marks: Vec<_> = (e.timeline().iter())
        .filter(|t| t.summary.starts_with("没有运行"))
        .map(|t| t.uninstalled)
        .collect();
    assert_eq!(marks, [false, true]);
}

#[test]
fn a_run_waiting_for_approval_is_stopped() {
    let e = Env::with(|o| o.can_answer = true);
    mover(&e, "m");
    ask_rule(&e, ASK_USER, "");
    e.file("a", "x");
    std::thread::scope(|s| {
        let t = s.spawn(|| e.sys().execute(Command::Trigger { app: "m".into() }));
        wait_pending(&e);
        let busy = e.fail(clear("m"));
        assert!(busy.message.contains("正在运行"), "{busy}");
        let c = look(&e, "m");
        assert_eq!((c.running, c.approvals), (1, 1));
        e.run(command(&c, false));
        let d = t.join().unwrap().unwrap();
        let Response::Triggered(d) = d else { panic!() };
        assert!(d.entry.error.unwrap().contains("停用"));
    });
    assert!(e.sys().core().pending_approvals().is_empty());
    assert!(e.dl("a").exists());
    assert!(installed(&e).is_empty(), "运行结束时没有把它写回来");
    assert!(mentions(&e, "\"m\"").is_empty());
}

#[test]
fn what_changed_after_looking_is_not_uninstalled() {
    let e = Env::new();
    e.enable(keeper(1));
    let c = look(&e, "keeper");
    // 一直在变的不算
    e.trigger("keeper");
    assert_eq!(look(&e, "keeper").digest, c.digest);
    e.install(keeper(2));
    assert_eq!(e.fail(command(&c, true)).code, CommandErrorCode::Stale);
    let c = look(&e, "keeper");
    rule_for(&e, Some("keeper"));
    assert_eq!(e.fail(command(&c, true)).code, CommandErrorCode::Stale);
    // 没有卸载成的，照常能用
    assert_eq!(e.app("keeper").status, AppStatus::Enabled);
    assert!(e.trigger("keeper").entry.error.is_none());
}

/// 要么没有卸载，要么卸载完。
#[test]
fn a_crash_leaves_it_whole_or_gone() {
    for (point, gone) in [("uninstalling", false), ("uninstalled", true)] {
        let root = tempfile::tempdir().unwrap();
        let run = {
            let e = Env::with(|o| *o = options(root.path()));
            e.enable(keeper(1));
            rule_for(&e, Some("keeper"));
            fs::write(root.path().join("home/Downloads/a"), "x").unwrap();
            e.trigger("keeper").entry.run_id.unwrap()
        };
        crash(root.path(), point);
        let e = reopened(root.path());
        let d = detail(&e, run);
        assert_eq!(d.entry.uninstalled, gone);
        assert_eq!(d.entry.erased, gone, "内容也一起");
        if gone {
            assert_eq!(mentions(&e, "keeper"), Vec::<String>::new());
            e.enable(keeper(1));
        } else {
            assert_eq!(data(&e, "keeper").items, 1);
            assert_eq!(look(&e, "keeper").rules.len(), 1);
            assert_eq!(e.undo(run).done.len(), 2);
        }
        assert!(e.trigger("keeper").entry.error.is_none());
    }
}

#[test]
fn contents_go_along_only_if_chosen() {
    let e = Env::new();
    e.enable(keeper(1));
    e.file("a", "x");
    let run = e.trigger("keeper").entry.run_id.unwrap();
    let c = look(&e, "keeper").contents;
    assert_eq!(c.undoable, 1, "保存数据的本来就不能再撤销：{c:?}");
    let r = uninstall(&e, "keeper", true).unwrap();
    // 这条命令自己多一条、又多跑了看的那次以外，和说的一样
    assert_eq!(
        (r.runs, r.requests, r.undoable, r.skipped_total),
        (c.runs, c.requests, c.undoable, 0)
    );
    let d = detail(&e, run);
    assert!(d.entry.erased && d.entry.uninstalled);
    assert_eq!(d.operations.len(), 3);
    assert!(
        e.fail(Command::UndoRun { run })
            .message
            .contains("没有可以")
    );
    // 没有选的，以后也能删
    e.enable(keeper(1));
    let run = e.trigger("keeper").entry.run_id.unwrap();
    uninstall(&e, "keeper", false);
    assert!(!detail(&e, run).entry.erased);
    e.run(delete(ContentScope::Many {
        app: Some("keeper".into()),
        before: None,
    }));
    assert!(detail(&e, run).entry.erased);
}

#[test]
fn cleared_data_does_not_come_back() {
    let e = Env::new();
    let code = "const old = (await state.get({ key: 'k' })).value;
        await state.set({ key: 'k', value: old ? null : '旧数据' });
        try { await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); } catch {}";
    let m = json!({"permissions": {"state": true, "fs.move": ["~/Downloads"]}});
    e.enable(package("k", 1, m.clone(), &actor(code)));
    e.file("a", "x");
    let removed = e.trigger("k").entry.run_id.unwrap();
    assert_eq!(data(&e, "k").items, 0);
    e.trigger("k");
    let had = data(&e, "k");
    assert_eq!(had.items, 1);
    e.preview("k");
    let Response::AppDataCleared(d) = e.run(clear("k")) else {
        panic!()
    };
    assert_eq!(d, had);
    assert_eq!(data(&e, "k"), AppData::default());
    assert_eq!(look(&e, "k").plans, 0, "按旧数据做的计划作废");
    // 那次运行删掉过数据，撤销它本来会写回来
    let d = detail(&e, removed);
    assert_eq!((d.entry.undoable, d.entry.uninstalled), (1, false));
    assert_eq!(e.undo(removed).done.len(), 1);
    assert!(e.dl("a").exists());
    assert_eq!(data(&e, "k").items, 0);
    // 应用照常，之后的改动照常能撤销
    let new = e.trigger("k");
    assert_eq!((data(&e, "k").items, new.entry.undoable), (1, 2));
    e.undo(new.entry.run_id.unwrap());
    assert_eq!(data(&e, "k").items, 0);
    let Response::UninstalledApps(gone) = e.run(Command::UninstalledApps {}) else {
        panic!()
    };
    assert!(gone.is_empty());
}

/// 实现 `bb.copy`：每次把自己的旧数据抄到一个新的键。`own` 是它自己运行时做的。
fn copier(own: &str) -> Package {
    let provides = json!({"bb.copy": {"actor": "main", "description": "抄一份",
        "request": {"type": "object"}, "reply": true}});
    let m = json!({"provides": provides, "triggers": [{"event": "manual", "actor": "main"}],
        "permissions": {"state": true}});
    let code = format!(
        "if (message.kind !== 'request') {{ {own} return; }}
         const n = (await state.list({{ prefix: 'c' }})).items.length;
         const v = (await state.get({{ key: 'old' }})).value;
         await state.set({{ key: 'c' + n, value: v }}); return null;"
    );
    package("bb", 1, m, &actor(&code))
}

const KEEPS: &str = "await state.set({ key: 'old', value: '旧数据' });";

/// 别的应用的计划里由它做的那几项，也是按旧的数据来的。
#[test]
fn plans_of_other_apps_do_not_bring_cleared_data_back() {
    let e = Env::new();
    e.enable(copier(KEEPS));
    let m = json!({"permissions": {"bb.copy": true}});
    e.enable(package("aa", 1, m, &actor("await request('bb.copy', {});")));
    assert_eq!(data(&e, "bb").items, 2);
    let plan = e.preview("aa");
    assert!(plan.items.iter().any(|i| i.app_id == "bb"));
    e.run(clear("bb"));
    // 已经在执行那份计划，才轮到它做的
    let core = e.sys().core();
    let bb = core.load_enabled("bb").unwrap();
    let item = plan.items.iter().find(|i| i.app_id == "bb").unwrap();
    let runs = (plan.run_id, plan.run_id);
    let r = core.execute_item(runs, &bb, item, core.stops("bb"), &[]);
    assert_eq!(r.unwrap_err().code, ErrorCode::Changed);
    let r = e.sys().execute(Command::ConfirmPlan { plan: plan.id });
    assert_eq!(data(&e, "bb"), AppData::default());
    assert_eq!(r.unwrap_err().code, CommandErrorCode::NotFound);
}

/// 预演途中它卸载了、数据清除了，这次预演就不算数。
#[test]
fn previews_going_on_do_not_keep_what_an_app_had() {
    for cleared in [false, true] {
        let (f, e) = (Fake::new(), Env::new());
        f.add(&e);
        e.enable(copier(KEEPS));
        let m = json!({"llm_uses": {"u": {"title": "用途"}},
            "permissions": {"bb.copy": true}});
        let code = "await request('bb.copy', {});
            await llm.ask({ use: 'u', instructions: '说', content: '话' });";
        f.says("好");
        e.enable(package("aa", 1, m, &actor(code)));
        let asked = f.asked().len();
        f.says("好");
        f.delay.store(3000, Ordering::SeqCst);
        std::thread::scope(|s| {
            let t = s.spawn(|| e.sys().execute(Command::Preview { app: "aa".into() }));
            while f.asked().len() == asked {
                std::thread::sleep(Duration::from_millis(5));
            }
            if cleared {
                e.run(clear("bb"));
            } else {
                uninstall(&e, "bb", false);
                e.enable(copier(""));
            }
            let r = t.join().unwrap();
            if let Ok(Response::Plan(p)) = &r {
                e.confirm(p.id);
            }
            assert_eq!(data(&e, "bb"), AppData::default());
            let why = r.unwrap_err();
            assert_eq!(why.code, CommandErrorCode::Stale);
            assert!(why.message.contains("bb"), "{why}");
        });
    }
}

/// 撤销的途中清除了数据，后面几项不能再写回来。
#[test]
fn undoing_meanwhile_does_not_bring_cleared_data_back() {
    let e = Env::new();
    let code = "const old = (await state.get({ key: 'k' })).value;
        await state.set({ key: 'k', value: old ? null : '旧数据' });";
    e.enable(package(
        "k",
        1,
        json!({"permissions": {"state": true}}),
        &actor(code),
    ));
    let run = e.trigger("k").entry.run_id.unwrap();
    let core = e.sys().core();
    let ops = core.operations(run).unwrap();
    let o = ops.iter().find(|o| o.undoable).unwrap();
    e.run(clear("k"));
    let r = core.undo_one(run, o);
    assert_eq!(data(&e, "k"), AppData::default());
    assert!(r.unwrap_err().message.contains("清除"));
}

/// 从没启用过的，放弃就是卸载：不给以后的同名应用留下什么。
#[test]
fn discarding_what_was_never_enabled_leaves_nothing() {
    let (f, e) = (Fake::new(), Env::new());
    let config = f.add(&e);
    e.install(keeper(1));
    rule_for(&e, Some("keeper"));
    rule_for(&e, None);
    e.run(set_use("app:keeper", Some(&config)));
    f.says("{\"summary\": \"旧的解释\", \"sections\": []}");
    explain(&e, "keeper", ExplainAsk::Overview).unwrap();
    e.confirm_permissions("keeper");
    let run = e.preview("keeper").run_id;
    let discard = |version| Command::DiscardPending {
        app: "keeper".into(),
        version,
    };
    assert_eq!(e.fail(discard(Some(2))).code, CommandErrorCode::Stale);
    e.run(discard(Some(1)));
    assert_eq!(mentions(&e, "keeper"), Vec::<String>::new());
    assert!(detail(&e, run).entry.uninstalled);
    let Response::Rules(rules) = e.run(Command::Rules {}) else {
        panic!()
    };
    assert_eq!(rules.len(), 1, "不针对它的规则留着");
    // 同一个版本号，内容不同
    let mut p = keeper(1);
    p.sources.get_mut("main").unwrap().push_str("// 新的");
    e.install(p);
    assert!(explanations(&e, "keeper").explanations.is_empty());
    assert_eq!(
        e.app("keeper").next_step,
        Some(NextStep::ConfirmPermissions)
    );
    // 启用过的，放弃的只是新版本
    e.finish_pending("keeper");
    e.install(keeper(2));
    e.run(discard(None));
    assert_eq!(look(&e, "keeper").versions, 2);
}

/// 它请求别的应用做的事在等批准：不用再等，也不能再做。
#[test]
fn what_it_asked_others_to_do_is_stopped_too() {
    for uninstalls in [true, false] {
        let e = Env::with(|o| {
            o.can_answer = true;
            o.limits.ask_user_time = Duration::from_secs(20);
        });
        let provides = json!({"bb.move": {"actor": "main", "description": "移走",
            "request": {"type": "object"}, "reply": true}});
        let m = json!({"provides": provides, "triggers": [],
            "permissions": {"fs.move": ["~/Downloads"]}});
        let code = "await fs.move({ from: '~/Downloads/a', to: '~/Downloads/b' }); return null;";
        e.enable(package("bb", 1, m, &actor(code)));
        let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
            "permissions": {"bb.move": true}});
        let code = "if ((message as any).source !== 'manual/main') return;
            await request('bb.move', {});";
        e.enable(package("aa", 1, m, &actor(code)));
        ask_rule(&e, ASK_USER, "");
        e.file("a", "x");
        std::thread::scope(|s| {
            let t = s.spawn(|| e.sys().execute(Command::Trigger { app: "aa".into() }));
            assert_eq!(wait_pending(&e).app, "bb");
            let c = look(&e, "aa");
            assert_eq!((c.running, c.approvals), (1, 1));
            assert_eq!(look(&e, "bb").approvals, 1);
            let start = std::time::Instant::now();
            if uninstalls {
                e.run(command(&c, false));
            } else {
                e.run(Command::Disable { app: "aa".into() });
            }
            let Response::Triggered(d) = t.join().unwrap().unwrap() else {
                panic!()
            };
            assert!(start.elapsed() < Duration::from_secs(15), "一直等到了超时");
            assert!(d.entry.error.unwrap().contains("停用"));
            // 停用的是 aa，不能说成停用了 bb
            let asked = d.operations.iter().find(|o| o.app_id == "bb").unwrap();
            let failure = detail(&e, asked.run_id).failure.unwrap();
            let said = format!("{}{}", failure.reason, failure.advice.unwrap());
            assert!(
                said.contains("请求它的应用 aa") && said.contains("启用 aa"),
                "{said}"
            );
            let failure = d.failure.unwrap();
            assert!(failure.reason.contains("你停用了它"), "{failure:?}");
        });
        assert!(e.sys().core().pending_approvals().is_empty());
        assert!(e.dl("a").exists());
        assert_eq!(e.app("bb").status, AppStatus::Enabled);
    }
}

#[test]
fn apps_that_need_it_are_named_and_get_an_error() {
    let e = Env::new();
    let provides = json!({"bb.echo": {"actor": "main", "description": "照样返回",
        "request": {"type": "object"}, "reply": {"type": "object"}}});
    let bb = |version| {
        let m = json!({"provides": provides, "triggers": [{"event": "manual", "actor": "main"}],
            "permissions": {"event.emit": ["bb.done"], "state": true}});
        let body = "if (message.kind !== 'request') { await event.emit({ type: 'bb.done', payload: {} }); return; }
            await state.set({ key: 'k', value: 1 }); return message.args;";
        package("bb", version, m, &actor(body))
    };
    e.enable(bb(1));
    let m = json!({"permissions": {"bb.echo": true}});
    e.enable(package(
        "aa",
        1,
        m,
        &actor("await request('bb.echo', { x: 1 });"),
    ));
    let m = json!({"triggers": [{"event": "bb.done", "actor": "main"}]});
    e.enable(package("cc", 1, m, &actor("")));
    let run = e.trigger("aa").entry.run_id.unwrap();
    let plan = e.preview("aa");
    assert!(plan.items.iter().any(|i| i.app_id == "bb"));

    let c = look(&e, "bb");
    let needs: Vec<_> = (c.needed_by.iter())
        .map(|n| {
            (
                n.app.as_str(),
                n.capabilities.join("、"),
                n.events.join("、"),
            )
        })
        .collect();
    assert_eq!(
        needs,
        [
            ("aa", "bb.echo@1".to_string(), String::new()),
            ("cc", String::new(), "bb.done".to_string())
        ]
    );
    assert_eq!(c.plans, 1, "要由它做的计划也作废");
    uninstall(&e, "bb", false);
    let c = Command::ConfirmPlan { plan: plan.id };
    assert_eq!(e.fail(c).code, CommandErrorCode::NotFound);
    let d = e.trigger("aa");
    assert!(d.entry.error.is_some() && !d.entry.uninstalled);
    let o = &d.operations[0];
    assert_eq!(
        (o.status, o.code),
        (OperationStatus::Failed, Some(ErrorCode::Unavailable))
    );
    // 别的应用的运行里，它做的那部分认得出
    let old = detail(&e, run);
    let gone: Vec<_> = (old.operations.iter())
        .map(|o| (o.app_id.as_str(), o.uninstalled))
        .collect();
    assert_eq!(gone, [("aa", false), ("bb", true)]);
    assert_eq!(old.entry.undoable, 0);
    // 以后装的同名应用不会自动接着做
    e.enable(bb(1));
    assert!(e.trigger("aa").entry.error.is_some());
    select(&e, "bb.echo@1", "bb");
    assert!(e.trigger("aa").entry.error.is_none());
}

#[test]
fn models_and_fixes_of_the_old_app_do_not_reach_the_new_one() {
    let (f, e) = (Fake::new(), Env::new());
    let config = f.add(&e);
    let p = || {
        let m = json!({"llm_uses": {"u": {"title": "用途"}}});
        let body = "const r = await llm.ask({ use: 'u', instructions: '说', content: '话' });
            if (r.text !== '好') throw new Error('答得不对');";
        package("ask", 1, m, &actor(body))
    };
    e.install(p());
    e.run(super::trials::record("ask", true));
    f.says("好");
    e.finish_pending("ask");
    f.says("不好");
    let d = e.trigger("ask");
    let (run, asked) = (d.entry.run_id.unwrap(), d.operations[0].request_id);
    assert!(d.failure.unwrap().code);
    f.says("好");
    let trial = super::trials::trial(&e, asked, &config);
    let Response::Trial(t) = e.run(trial) else {
        panic!()
    };
    let adopt = t.adopt.clone().unwrap();
    let used = explanations(&e, "ask");
    assert!(used.usage.calls > 0 && !used.usage_from_before);
    uninstall(&e, "ask", false);
    e.install(p());
    let now = explanations(&e, "ask");
    assert_eq!(now.usage.calls, used.usage.calls, "用量接着算");
    assert!(now.usage_from_before);

    let failure = detail(&e, run).failure.unwrap();
    assert!(!failure.code && failure.advice.is_none(), "{failure:?}");
    let why = e.fail(Command::CheckFix { run });
    assert!(why.message.contains("已经卸载"), "{why}");
    let Response::TrialInfo(i) = e.run(Command::TrialInfo { request: asked }) else {
        panic!()
    };
    assert!(i.trials[0].adopt.is_none() && !i.turn_on);
    let use_it = Command::UseTrial {
        trial: t.id,
        digest: adopt.digest,
    };
    assert_eq!(e.fail(use_it).code, CommandErrorCode::NotReady);
}

#[test]
fn an_explanation_that_ends_later_is_not_kept() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.install(keeper(1));
    f.delay.store(1500, Ordering::SeqCst);
    f.says("{\"summary\": \"旧的\", \"sections\": []}");
    std::thread::scope(|s| {
        let t = s.spawn(|| explain(&e, "keeper", ExplainAsk::Overview));
        while f.asked().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let c = look(&e, "keeper");
        assert!(c.explaining);
        e.run(command(&c, false));
        e.install(keeper(1));
        assert!(t.join().unwrap().unwrap().said.is_some());
    });
    assert!(explanations(&e, "keeper").explanations.is_empty());
}

/// 自带的样例卸载后可以照样再装一遍。
#[test]
fn samples_can_be_installed_again() {
    for name in ["todo", "expense", "tidy-downloads"] {
        let e = Env::new();
        let first = e.install(sample(name));
        uninstall(&e, name, true);
        let again = e.install(sample(name));
        assert_eq!(first.review.digest, again.review.digest);
        uninstall(&e, name, false);
        assert!(installed(&e).is_empty());
    }
}

/// 只有用户命令能卸载；应用和 agent 只能发请求，没有这种能力。
#[test]
fn apps_cannot_uninstall() {
    let e = Env::new();
    let d = run_code(
        &e,
        json!({}),
        "const out = [];
         for (const c of ['app.uninstall', 'uninstall', 'clear_app_data', 'state.clear'])
           try { await request(c, { app: 't0' }); out.push(c); } catch {}
         return '做成了：' + out.join();",
    );
    assert_eq!(says(&d), "做成了：");
}
