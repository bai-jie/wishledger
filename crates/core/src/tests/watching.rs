//! 事件 `fs.added`：什么算新文件、成批、不漏不重、不循环。

use std::collections::BTreeSet;

use super::*;
use crate::{approver::ASK_USER, builtin::fs::Fingerprint};

const S: i64 = 1000;
const NOTHING: &str = "return 'ok';";

/// 看着 `folder`，出现新文件时运行 `body`。
fn watcher(id: &str, folder: &str, body: &str) -> Package {
    let m = json!({
        "permissions": {"fs.list": [folder], "fs.move": ["~/Downloads"]},
        "triggers": [{"event": "fs.added", "folder": folder, "actor": "main"}],
    });
    let code = format!("const files = (message as any).payload.files; {body}");
    package(id, 1, m, &actor(&code))
}

fn pass(e: &Env, ms: i64) {
    e.clock.fetch_add(ms, Ordering::SeqCst);
    e.sys().watch_files().unwrap();
    e.sys().wait_idle();
}

/// 过足够久：上一批早已发出，现在有的都看过、稳定了。
fn settle(e: &Env) {
    pass(e, 61 * S);
    pass(e, 11 * S);
}

/// 发给各应用的每一批：“应用：文件名,…+没列出的”。
fn batches(e: &Env) -> Vec<String> {
    let c = Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    };
    let Response::Records(r) = e.run(c) else {
        panic!()
    };
    r.iter()
        .filter(|r| r.kind == RecordType::Event && r.body["source"] == "fs/main")
        .map(|r| {
            let p = &r.body["payload"];
            let files = p["files"].as_array().unwrap();
            let names: Vec<_> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
            let app = r.body["target"].as_str().unwrap();
            format!("{app}：{}+{}", names.join(","), p["remaining"])
        })
        .collect()
}

fn skips(e: &Env) -> Vec<Value> {
    let all = e.records(RecordType::Skip);
    all.into_iter().map(|r| r.body).collect()
}

#[test]
fn new_files_come_in_one_batch() {
    let e = Env::new();
    e.file("旧.txt", "x");
    e.enable(watcher("w", "~/Downloads", "return files[0].path;"));
    settle(&e);
    assert_eq!(batches(&e), [""; 0]);

    e.file("a.txt", "x");
    e.file("b.txt", "x");
    e.file("空.txt", "");
    e.file("c.zip.crdownload", "x");
    e.file("d.zip.part", "x");
    e.file("d.zip", "x");
    e.file("~$e.docx", "x");
    e.file(".hidden", "x");
    fs::create_dir(e.dl("目录")).unwrap();
    std::os::unix::fs::symlink(e.dl("旧.txt"), e.dl("链接.txt")).unwrap();
    pass(&e, 3 * S);
    pass(&e, 9 * S);
    assert_eq!(batches(&e), [""; 0], "还不到 10 秒");
    pass(&e, 3 * S);
    assert_eq!(batches(&e), ["w：a.txt,b.txt+0"]);
    let run = e.timeline().remove(0).run_id.unwrap();
    let Response::Run(d) = e.run(Command::Run { run }) else {
        panic!()
    };
    assert_eq!(d.cause, "文件夹里出现了 2 个新文件");
    assert!(says(&d).ends_with("/home/Downloads/a.txt"), "{}", says(&d));

    // 下载完了改成原来的名字
    fs::rename(e.dl("c.zip.crdownload"), e.dl("c.zip")).unwrap();
    fs::remove_file(e.dl("d.zip.part")).unwrap();
    e.file("空.txt", "有了");
    settle(&e);
    settle(&e);
    assert_eq!(batches(&e)[1..], ["w：c.zip,d.zip,空.txt+0"]);
}

#[test]
fn renames_and_edits_inside_the_folder_are_not_new() {
    let e = Env::new();
    e.file("a.txt", "x");
    fs::write(e.root.path().join("home/外面.txt"), "x").unwrap();
    write_old(&e.root.path().join("home/外面.txt"), "x");
    e.enable(watcher("w", "~/Downloads", NOTHING));
    fs::rename(e.dl("a.txt"), e.dl("b.txt")).unwrap();
    settle(&e);
    // 编辑器先写到旁边，再换掉原来的
    e.file("新的", "改过");
    fs::rename(e.dl("新的"), e.dl("b.txt")).unwrap();
    settle(&e);
    assert_eq!(batches(&e), [""; 0]);
    // 移进来的算，不管多旧
    fs::rename(e.root.path().join("home/外面.txt"), e.dl("外面.txt")).unwrap();
    settle(&e);
    // 移走后又放回来的也算
    fs::rename(e.dl("b.txt"), e.root.path().join("home/b.txt")).unwrap();
    settle(&e);
    fs::rename(e.root.path().join("home/b.txt"), e.dl("b.txt")).unwrap();
    settle(&e);
    assert_eq!(batches(&e), ["w：外面.txt+0", "w：b.txt+0"]);
}

#[test]
fn writing_files_wait_but_not_forever() {
    let e = Env::new();
    e.enable(watcher("w", "~/Downloads", NOTHING));
    e.file("好了.txt", "x");
    for n in 1..8 {
        e.file("还在写.txt", &"x".repeat(n));
        assert_eq!(batches(&e), [""; 0]);
        pass(&e, 9 * S);
    }
    e.file("还在写.txt", "xxxxxxxxxxxx");
    pass(&e, 9 * S);
    assert_eq!(batches(&e), ["w：好了.txt+1"]);
    settle(&e);
    assert_eq!(batches(&e)[1..], ["w：还在写.txt+0"]);
}

#[test]
fn many_files_are_split() {
    let e = Env::new();
    e.enable(watcher("w", "~/Downloads", NOTHING));
    for n in 0..450 {
        e.file(&format!("{n:03}.txt"), "x");
    }
    settle(&e);
    pass(&e, 30 * S);
    assert_eq!(batches(&e).len(), 1, "两批至少隔一分钟");
    settle(&e);
    settle(&e);
    settle(&e);
    let b = batches(&e);
    assert_eq!(b.len(), 3);
    assert!(b[0].starts_with("w：000.txt,") && b[0].ends_with("199.txt+250"));
    assert!(b[1].starts_with("w：200.txt,") && b[1].ends_with("399.txt+50"));
    assert!(b[2].starts_with("w：400.txt,") && b[2].ends_with("449.txt+0"));
}

#[test]
fn files_added_while_not_running_are_caught_up_once() {
    let mut e = Env::new();
    e.enable(watcher("w", "~/Downloads", NOTHING));
    settle(&e);
    e.system = None;
    e.file("a.txt", "x");
    e.system = Some(Arc::new(System::open(e.options.clone()).unwrap()));
    settle(&e);
    assert_eq!(batches(&e), ["w：a.txt+0"]);
    e.restart();
    settle(&e);
    assert_eq!(batches(&e).len(), 1);

    // 停用期间的不算
    e.run(Command::Disable { app: "w".into() });
    e.file("b.txt", "x");
    settle(&e);
    e.run(Command::Enable { app: "w".into() });
    settle(&e);
    e.file("c.txt", "x");
    settle(&e);
    assert_eq!(batches(&e)[1..], ["w：c.txt+0"]);
    let left = |e: &Env| -> i64 {
        let sql = "SELECT (SELECT count(*) FROM watches) + (SELECT count(*) FROM watched_files)";
        let db = rusqlite::Connection::open(e.options.data_dir.join("ledger.db")).unwrap();
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(left(&e), 4);
    e.run(Command::Disable { app: "w".into() });
    settle(&e);
    assert_eq!(e.app("w").watch_problem, None);
    let c = Command::CheckUninstall { app: "w".into() };
    let Response::UninstallCheck(c) = e.run(c) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "w".into(),
        digest: c.digest,
        contents: false,
    });
    assert_eq!(left(&e), 0);
}

#[test]
fn a_missing_folder_is_not_an_empty_one() {
    let e = Env::new();
    e.file("a.txt", "x");
    e.enable(watcher("w", "~/Downloads", NOTHING));
    let (here, away) = (e.dl(""), e.root.path().join("home/别处"));
    let (state, records) = (e.sys().watch_state(), e.sys().last_record().unwrap());
    fs::rename(&here, &away).unwrap();
    settle(&e);
    assert!(e.app("w").watch_problem.is_some());
    assert_eq!(e.sys().last_record().unwrap(), records);
    assert_ne!(e.sys().watch_state(), state, "没有记账，开着的页面也要知道");
    let Response::Problems(p) = e.run(Command::Problems {}) else {
        panic!()
    };
    assert_eq!(p.len(), 1, "{p:?}");
    assert_eq!(p[0].kind, ProblemKind::Stuck);
    // 挂载点还在，盘不在
    fs::create_dir(&here).unwrap();
    settle(&e);
    assert_eq!(e.app("w").watch_problem, None);
    assert_eq!(e.sys().watch_state(), state);
    fs::remove_dir(&here).unwrap();
    fs::rename(&away, &here).unwrap();
    e.file("b.txt", "x");
    settle(&e);
    assert_eq!(batches(&e), ["w：b.txt+0"]);
}

const MOVE: &str = "for (const f of files) await fs.move({ from: f.path, to: f.path.replace(FROM, TO) }); return 'ok';";

#[test]
fn own_moves_and_undo_do_not_trigger_again() {
    let e = Env::new();
    let body = MOVE
        .replace("FROM", "/([^/]+)$/")
        .replace("TO", "'整理/$1'");
    e.enable(watcher("w", "~/Downloads", &body));
    e.file("a.txt", "x");
    settle(&e);
    assert!(e.dl("整理/a.txt").exists());
    settle(&e);
    let run = e.timeline()[0].run_id.unwrap();
    e.undo(run);
    assert!(e.dl("a.txt").exists());
    settle(&e);
    settle(&e);
    assert_eq!(batches(&e), ["w：a.txt+0"]);
    assert!(e.dl("a.txt").exists());
}

/// 自己复制进来的也不算新文件，撤销也不会再触发。
#[test]
fn own_copies_do_not_trigger_again() {
    let e = Env::new();
    let folder = json!([{"setting": "folder"}]);
    let m = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.list": folder, "fs.copy": folder},
        "triggers": [{"event": "fs.added", "folder": {"setting": "folder"}, "actor": "main"}],
    });
    let code = "const files = (message as any).payload.files;
        for (const f of files) await fs.copy({ from: f.path, to: f.path.replace(/\\.txt$/, ' 副本.txt') });";
    e.install(package("w", 1, m, &actor(code)));
    e.run(Command::SetSettings {
        app: "w".into(),
        values: [("folder".into(), "~/Downloads".into())].into(),
    });
    e.finish_pending("w");
    e.file("a.txt", "x");
    settle(&e);
    assert!(e.dl("a 副本.txt").exists());
    settle(&e);
    let run = e.timeline()[0].run_id.unwrap();
    e.undo(run);
    settle(&e);
    assert!(e.dl("a.txt").exists() && !e.dl("a 副本.txt").exists());
    assert_eq!(batches(&e), ["w：a.txt+0"]);
}

/// 应用写出的文件不会触发自己，接着改它也不会；别的应用照样知道。
/// 它在外面刚来的文件里加了一行，那个文件仍然算新的。
#[test]
fn files_an_app_writes_do_not_trigger_itself() {
    let e = Env::new();
    let folder = json!([{"setting": "folder"}]);
    let m = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.list": ["~/Downloads"],
            "fs.create": folder, "fs.append": folder, "fs.replace": folder},
        "triggers": [{"event": "fs.added", "folder": "~/Downloads", "actor": "main"},
            {"event": "timer", "every": "30d", "actor": "main"}],
    });
    let code = "if ((message as any).source !== 'manual/main') return;
        const at = (n: string) => context.settings.folder + '/' + n;
        for (const n of ['只写.txt', '加.txt', '换.txt']) await fs.create({ path: at(n), content: '一' });
        await fs.append({ path: at('加.txt'), content: '二' });
        await fs.replace({ path: at('换.txt'), content: '二' });
        await fs.append({ path: at('新加.txt'), content: '一' });
        await fs.replace({ path: at('新换.txt'), content: '一' });
        await fs.append({ path: at('外.txt'), content: '二' });";
    e.install(package("w", 1, m, &actor(code)));
    e.run(Command::SetSettings {
        app: "w".into(),
        values: [("folder".to_string(), "~/Downloads".to_string())].into(),
    });
    e.finish_pending("w");
    e.enable(watcher("o", "~/Downloads", NOTHING));
    settle(&e);
    e.file("外.txt", "x");
    let d = e.trigger("w");
    assert_eq!(d.entry.error, None);
    // 撤销“在末尾加”：文件还在，也不算新的
    let add = |n: &str| {
        let mut all = d.operations.iter();
        let of = |o: &&crate::timeline::Operation| {
            o.capability == "fs.append" && o.args["path"].as_str().unwrap().ends_with(n)
        };
        all.find(of).unwrap().request_id
    };
    e.run(Command::UndoRequest {
        request: add("/加.txt"),
    });
    settle(&e);
    settle(&e);
    let mut all: Vec<BTreeSet<String>> = vec![];
    for b in batches(&e) {
        let (app, files) = b.split_once('：').unwrap();
        let files = files.strip_suffix("+0").unwrap().split(',');
        all.push(files.map(|f| format!("{app} {f}")).collect());
    }
    let all: BTreeSet<_> = all.into_iter().flatten().collect();
    let others = ["只写", "加", "换", "新加", "新换", "外"].map(|f| format!("o {f}.txt"));
    let want: BTreeSet<_> = others.into_iter().chain(["w 外.txt".into()]).collect();
    assert_eq!(all, want);
}

#[test]
fn apps_that_move_files_to_each_other_stop() {
    let e = Env::new();
    for (id, from, to) in [("aa", "/甲/", "/乙/"), ("bb", "/乙/", "/甲/")] {
        fs::create_dir(e.dl(from.trim_matches('/'))).unwrap();
        let body = (MOVE.replace("FROM", &format!("'{from}'"))).replace("TO", &format!("'{to}'"));
        let folder = format!("~/Downloads{}", from.trim_end_matches('/'));
        e.enable(watcher(id, &folder, &body));
    }
    e.file("甲/a.txt", "x");
    for _ in 0..15 {
        settle(&e);
    }
    let n = batches(&e).len();
    assert!((3..=10).contains(&n), "{n}");
    assert_eq!(skips(&e).len(), 1, "{:?}", skips(&e));
}

#[test]
fn rules_about_listing_apply() {
    let e = Env::new();
    e.enable(watcher("w", "~/Downloads", NOTHING));
    let rule = RuleSpec {
        outcome: Outcome::Ask {
            capability: ASK_USER.into(),
        },
        app: None,
        capability: Some("fs.list".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    };
    let Response::RuleAdded { rule, .. } = e.run(Command::AddRule { rule }) else {
        panic!()
    };
    e.file("a.txt", "x");
    settle(&e);
    let s = skips(&e);
    assert_eq!(s.len(), 1);
    assert_eq!(
        s[0]["reason"],
        "有 1 个新文件，但规则不让它看这个文件夹，没有交给它"
    );
    assert_eq!(batches(&e), ["w：+0"]);
    assert!(e.app("w").watch_problem.unwrap().contains("先问你"));
    e.run(Command::RemoveRule { id: rule.id });
    settle(&e);
    assert_eq!(e.app("w").watch_problem, None);
    assert_eq!(batches(&e).len(), 1, "以前的不再补");
}

/// 权限开关管 `fs.list`，也就管新文件；选之前就说明。
#[test]
fn a_tightened_folder_is_not_watched() {
    let e = Env::new();
    e.enable(watcher("w", "~/Downloads", NOTHING));
    let of = |permission: &str| {
        let r = e.permissions("w");
        let mut all = r.items.into_iter();
        all.find(|i| i.of.permission == permission).unwrap()
    };
    let list = of("fs.list");
    assert!(list.if_ask[0].contains("不会再自动运行") && list.if_deny[0] == list.if_ask[0]);
    assert!(!of("fs.move").if_deny.concat().contains("新文件"));
    super::switches::choose(&e, "w", &list.key, crate::approver::Choice::Deny);
    e.file("a.txt", "x");
    settle(&e);
    assert_eq!((batches(&e), skips(&e).len()), (vec!["w：+0".into()], 1));
    assert!(e.app("w").watch_problem.unwrap().contains("不许它看"));
}

#[test]
fn preview_and_manual_runs_use_the_files_there() {
    let e = Env::new();
    e.file("a.txt", "x");
    e.file("b.part", "x");
    let body = MOVE
        .replace("FROM", "/([^/]+)$/")
        .replace("TO", "'整理/$1'");
    e.install(watcher("w", "~/Downloads", &body));
    e.confirm_permissions("w");
    let plan = e.preview("w");
    assert_eq!(plan.items.len(), 1, "{:?}", plan.items);
    e.confirm(plan.id);
    assert!(e.dl("整理/a.txt").exists());
    e.file("c.txt", "x");
    let d = e.trigger("w");
    assert_eq!(d.cause, "手动触发（文件夹里现有的文件）");
    assert!(e.dl("整理/c.txt").exists());
}

#[test]
fn the_sample_tidies_new_files_when_switched_on() {
    let e = Env::new();
    let app = || "tidy-downloads".to_string();
    e.enable(sample("tidy-downloads"));
    e.file("a.jpg", "x");
    settle(&e);
    assert!(e.dl("a.jpg").exists());
    assert_eq!(
        e.app(&app()).triggers[1],
        "出现新文件时不运行：设置“有新文件就整理”关着"
    );
    assert_eq!(
        crate::review::trigger_texts(&sample("tidy-downloads").manifest, None)[1],
        "设置“有新文件就整理”开着，设置“要整理的文件夹”选的文件夹里出现新文件时（停止变化 10 秒后，一起处理）"
    );
    let set = |v: &str| Command::SetSettings {
        app: app(),
        values: [("auto".to_string(), v.to_string())].into(),
    };
    assert!(e.fail(set("yes")).message.contains("开关"));
    e.run(set("on"));
    e.finish_pending(&app());
    assert!(e.dl("图片/a.jpg").exists());
    // 刚写完的也整理，不用等到晚上
    let new = e.dl("b.jpg");
    fs::write(&new, "x").unwrap();
    let f = fs::File::options().write(true).open(&new).unwrap();
    let now = e.clock.load(Ordering::SeqCst) as u64;
    f.set_modified(std::time::UNIX_EPOCH + Duration::from_millis(now))
        .unwrap();
    pass(&e, S);
    pass(&e, 11 * S);
    assert!(e.dl("图片/b.jpg").exists());
}

#[test]
fn watch_manifests_are_checked() {
    let e = Env::new();
    let list = json!({"fs.list": ["~/Downloads"]});
    let on = json!({"x": {"title": "x", "type": "switch"}, "y": {"title": "y", "type": "text"}});
    let check = |permissions: &Value, trigger: Value| {
        let m = json!({"permissions": permissions, "settings": on, "triggers": [trigger]});
        let package = package("x", 1, m, &actor("")).into();
        e.sys().execute(Command::Check { package })
    };
    let t = |more: Value| {
        let mut t = json!({"event": "fs.added", "actor": "main"});
        let more = more.as_object().unwrap().clone();
        t.as_object_mut().unwrap().extend(more);
        t
    };
    let folder = json!({"folder": "~/Downloads"});
    check(&list, t(folder.clone())).unwrap();
    check(&list, t(json!({"folder": "~/Downloads", "only_if": "x"}))).unwrap();
    check(&json!({}), t(folder)).unwrap_err();
    check(&list, t(json!({}))).unwrap_err();
    check(&list, t(json!({"folder": "~/Documents"}))).unwrap_err();
    check(&list, t(json!({"folder": "~/Downloads", "only_if": "y"}))).unwrap_err();
    check(
        &list,
        json!({"event": "manual", "folder": "~/Downloads", "actor": "main"}),
    )
    .unwrap_err();
}

/// 往别的应用看着的文件夹里放文件，就能让它运行：确认两边的权限时都提醒。
#[test]
fn putting_files_into_a_watched_folder_counts_as_starting_the_app() {
    let e = Env::new();
    for d in ["看", "看/里", "别处"] {
        fs::create_dir(e.dl(d)).unwrap();
    }
    e.enable(watcher("w", "~/Downloads/看", NOTHING));
    let notes = |id: &str, folder: &str| {
        let m = json!({
            "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
            "permissions": {"fs.create": [{"setting": "folder"}]},
        });
        e.install(package(id, 1, m, &actor(NOTHING)));
        e.run(Command::SetSettings {
            app: id.into(),
            values: [("folder".to_string(), folder.to_string())].into(),
        });
    };
    let risks = |app: &str| e.permissions(app).risks.join("\n");
    notes("li", "~/Downloads/看/里");
    notes("bie", "~/Downloads/别处");
    for app in ["li", "bie", "w"] {
        assert!(!risks(app).contains("移动文件"), "{app} {}", risks(app));
    }
    notes("xie", "~/Downloads/看");
    assert!(risks("xie").contains("它能让这些应用移动文件：w"));
    assert!(risks("w").contains("这些应用能让它移动文件：xie"));
}

/// 同时放两个文件：先记下的，不会被排在后面的当成时间不对而删掉。
#[test]
fn a_file_noted_while_another_waits_stays_noted() {
    let e = Env::new();
    e.enable(watcher("w", "~/Downloads", NOTHING));
    let f = |ino| Fingerprint {
        ino,
        size: 1,
        mtime_ns: 1,
    };
    let first = |tx: &rusqlite::Transaction, now: i64| {
        let sql = "INSERT INTO placed_files(folder, ino, mtime, app, request, depth, time)
                   VALUES('/x', 1, 1, 'w', 1, 0, ?1)";
        tx.execute(sql, [now]).unwrap();
    };
    e.queued(S, first, |c| {
        c.note_placed("/x", &f(2), "w", 2, 0).unwrap();
    });
    let n = e.sys().core().store.tx(|tx| {
        tx.query_row("SELECT COUNT(*) FROM placed_files", [], |r| {
            r.get::<_, i64>(0)
        })
    });
    assert_eq!(n.unwrap(), 2);
}
