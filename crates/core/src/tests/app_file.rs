//! 导出应用、装应用文件，和看、删应用保存的数据。

use super::{
    ui::{NOTES, act, see, ui_package},
    uninstall::uninstall,
    *,
};
use crate::{
    app_file::{self, AppFile, FileInfo, FileKind, ImportResult},
    uninstall::{AppData, AppDataList, AppDataValue},
};

fn export(e: &Env, app: &str) -> AppFile {
    match e.run(Command::ExportApp { app: app.into() }) {
        Response::AppFile(f) => *f,
        r => panic!("{r:?}"),
    }
}

/// 像真的一样，经过写成文字、再读回来。
fn import(e: &Env, f: &AppFile) -> CommandResult<ImportResult> {
    let file = serde_json::from_str(&f.to_text()).unwrap();
    match e.sys().execute(Command::ImportApp { file })? {
        Response::Imported(r) => Ok(*r),
        r => panic!("{r:?}"),
    }
}

fn share(e: &Env, app: &str, settings: &[&str]) -> CommandResult<AppFile> {
    let c = Command::ShareApp {
        app: app.into(),
        settings: settings.iter().map(|s| s.to_string()).collect(),
    };
    match e.sys().execute(c)? {
        Response::AppFile(f) => Ok(*f),
        r => panic!("{r:?}"),
    }
}

fn inspect(e: &Env, f: &AppFile) -> CommandResult<FileInfo> {
    let file = serde_json::from_str(&f.to_text()).unwrap();
    match e.sys().execute(Command::InspectAppFile { file })? {
        Response::AppFileInfo(i) => Ok(*i),
        r => panic!("{r:?}"),
    }
}

fn data(e: &Env, app: &str) -> AppData {
    e.sys().core().app_data(app).unwrap()
}

fn listed(e: &Env, app: &str, after: Option<&str>) -> AppDataList {
    match e.run(Command::AppDataList {
        app: app.into(),
        after: after.map(Into::into),
    }) {
        Response::AppDataList(l) => l,
        r => panic!("{r:?}"),
    }
}

fn value(e: &Env, app: &str, key: &str, from: usize) -> AppDataValue {
    match e.run(Command::AppDataValue {
        app: app.into(),
        key: key.into(),
        from,
    }) {
        Response::AppDataValue(v) => v,
        r => panic!("{r:?}"),
    }
}

fn remove(app: &str, keys: &[&str]) -> Command {
    Command::RemoveAppData {
        app: app.into(),
        keys: keys.iter().map(|k| k.to_string()).collect(),
    }
}

/// 每次触发数一次；有各种设置。
fn counter() -> Package {
    package(
        "counter",
        3,
        json!({
            "settings": {
                "step": {"title": "一次加几", "default": "1"},
                "note": {"title": "备注", "default": "默认的"},
                "to": {"title": "放哪里", "type": "folder", "default": "~/Downloads"},
                "from": {"title": "读哪里", "type": "folder", "required": true},
                "key": {"title": "密钥", "type": "secret", "send_to": "api.example.com", "send_as": {"query": "key"}},
            },
            "permissions": {
                "state": true,
                "fs.read": [{"setting": "from"}],
                "fs.move": [{"setting": "to"}],
            },
        }),
        &format!(
            "// 第一行\n{}",
            actor(
                "const n = Number((await state.get({ key: 'n' })).value ?? 0);
                 await state.set({ key: 'n', value: n + Number(context.settings.step) });
                 return String(n);"
            )
        ),
    )
}

fn set(e: &Env, app: &str, values: Value) {
    e.run(Command::SetSettings {
        app: app.into(),
        values: serde_json::from_value(values).unwrap(),
    });
}

/// 装好、填好、启用，跑过两次：n 是 9。
fn used(e: &Env) -> String {
    fs::create_dir_all(e.root.path().join("home/Documents/a")).unwrap();
    let c = Command::SetSecret {
        id: None,
        title: "钥匙".into(),
        send_to: "api.example.com".into(),
        value: Some(crate::secrets::SecretValue("sk-very-secret".into())),
        address: false,
    };
    let Response::Secret(s) = e.run(c) else {
        panic!()
    };
    e.install(counter());
    let v = json!({"step": "3", "note": "", "from": "~/Documents/a",
        "to": "~/Documents/b", "key": s.id});
    set(e, "counter", v);
    e.finish_pending("counter");
    e.trigger("counter");
    e.trigger("counter");
    s.id
}

#[test]
fn an_exported_app_comes_back_with_its_settings_and_data() {
    let e = Env::new();
    let secret = used(&e);
    assert_eq!(value(&e, "counter", "n", 0).text, "9");
    let f = export(&e, "counter");
    assert_eq!(f.package(), counter());
    assert_eq!(f.code["main"][0], "// 第一行");
    assert_eq!(f.settings, BTreeMap::from([("step".into(), "3".into())]));
    assert_eq!(f.left_out, ["from", "key", "to"]);
    let text = f.to_text();
    for hidden in ["sk-very-secret", secret.as_str(), "Documents/"] {
        assert!(!text.contains(hidden), "{hidden}\n{text}");
    }
    assert!(text.contains("\n    \"n\": 9\n"), "{text}");
    // 什么也没改，也不记账
    assert_eq!(serde_json::from_str::<AppFile>(&text).unwrap(), f);

    // 装着的时候不合并
    let x = import(&e, &f).unwrap_err();
    assert!(x.message.contains("已经装着"), "{x}");
    let before = e.timeline().len();
    uninstall(&e, "counter", false);
    let r = import(&e, &f).unwrap();
    assert_eq!(
        (r.from_file.skipped.len(), r.from_file.skipped_total),
        (0, 0)
    );
    let to_fill = ["from（读哪里）", "key（密钥）", "to（放哪里）"];
    assert_eq!(r.from_file.to_fill, to_fill);
    assert_eq!(r.data.items, 1);
    // 只是待启用，一步也没有省
    let a = e.app("counter");
    assert_eq!(a.active, None);
    assert_eq!(a.next_step, Some(NextStep::FillSettings));
    let settings = a.pending.unwrap();
    assert_eq!(settings.version, 3);
    // 文件夹回到默认的；清空过的文字不会变回默认值
    let want = json!({"step": "3", "to": "~/Downloads"});
    assert_eq!(serde_json::to_value(settings.settings).unwrap(), want);
    let stored = |table: &str| -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        let store = &e.sys().core().store;
        store.tx(|tx| tx.query_row(&sql, [], |r| r.get(0))).unwrap()
    };
    assert_eq!((stored("app_data"), stored("brought_data")), (0, 1));
    assert_eq!(e.timeline().len(), before);

    set(&e, "counter", json!({"from": "~/Documents/a"}));
    // 启用之前一直说明它是文件里来的
    let a = e.app("counter");
    assert_eq!(a.next_step, Some(NextStep::ConfirmPermissions));
    assert_eq!(a.from_file, Some(r.from_file));
    e.confirm_permissions("counter");
    // 预演看得到带来的数据，但还没有放进去
    let plan = e.preview("counter");
    assert_eq!(plan.app_says.as_deref(), Some("9"));
    assert_eq!((stored("app_data"), stored("brought_data")), (0, 1));
    let done = e.confirm(plan.id);
    assert!(done.enabled && done.skipped.is_empty(), "{done:?}");
    assert_eq!((stored("app_data"), stored("brought_data")), (1, 0));
    assert_eq!(value(&e, "counter", "n", 0).text, "12");
    assert_eq!(data(&e, "counter").exported_at, None);
    assert_eq!(e.app("counter").from_file, None);
    // 时间线里看得到
    let Response::Run(d) = e.run(Command::Run { run: done.run_id }) else {
        panic!()
    };
    assert!(d.entry.summary.contains("放回了应用文件里的 1 条数据"));
    assert!(d.entry.did && !d.entry.uninstalled);
}

/// 只有界面的应用：同意之前看到的就是带来的数据；同意之后才放回。
#[test]
fn brought_data_is_seen_before_agreeing_and_put_back_after() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    for t in ["买菜", "洗碗"] {
        act(
            &e,
            "notes",
            "add",
            Value::Null,
            json!({"text": t, "n": "1"}),
        )
        .unwrap();
    }
    let f = export(&e, "notes");
    uninstall(&e, "notes", true);
    import(&e, &f).unwrap();
    let look = || {
        let c = Command::AppView {
            app: "notes".into(),
            preview: true,
            search: None,
        };
        match e.run(c) {
            Response::AppView(v) => v.view.text(),
            r => panic!("{r:?}"),
        }
    };
    assert!(look().contains("买菜") && look().contains("洗碗"));
    let seen = e.permissions("notes").one_step.unwrap();
    // 不要其中一条：要重新看过
    let all = listed(&e, "notes", None);
    assert_eq!(all.all.items, 2);
    assert!(all.all.exported_at.is_some());
    let first = &all.items[0];
    let gone = value(&e, "notes", &first.key, 0);
    assert!(gone.is_text);
    e.run(remove("notes", &[&first.key]));
    assert!(!look().contains(&gone.text));
    let x = e.agree("notes", &seen).unwrap_err();
    assert_eq!(x.code, CommandErrorCode::Stale);
    let seen = e.permissions("notes").one_step.unwrap();
    let done = e.agree("notes", &seen).unwrap();
    let Response::Run(d) = e.run(Command::Run { run: done.run_id }) else {
        panic!()
    };
    assert_eq!(d.entry.summary, "启用版本 1，放回了应用文件里的 1 条数据");
    let shown = see(&e, "notes").unwrap().view.text();
    assert!(!shown.contains(&gone.text));
    assert_eq!(data(&e, "notes").items, 1);
}

/// 数据和代码对不上：启用之前就看得出来，删掉带来的数据就能从头开始。
#[test]
fn data_that_does_not_fit_is_noticed_before_enabling() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let mut f = export(&e, "notes");
    f.manifest.id = "strict".into();
    f.code.insert(
        "main".into(),
        "export async function view(): Promise<View> {
           const v = (await state.get({ key: 'v' })).value as { list: string[] } | null;
           return { type: 'text', text: v ? v.list.join('、') : '空的' }; }
         export async function act() {}"
            .split('\n')
            .map(Into::into)
            .collect(),
    );
    f.data.insert("v".into(), json!("旧格式"));
    import(&e, &f).unwrap();
    let c = || Command::AppView {
        app: "strict".into(),
        preview: true,
        search: None,
    };
    assert_eq!(e.fail(c()).code, CommandErrorCode::CannotDraw);
    let seen = e.permissions("strict").one_step.unwrap();
    let x = e.agree("strict", &seen).unwrap_err();
    assert_eq!(x.code, CommandErrorCode::CannotDraw);
    e.run(Command::ClearAppData {
        app: "strict".into(),
    });
    e.run(c());
    let seen = e.permissions("strict").one_step.unwrap();
    assert!(e.agree("strict", &seen).unwrap().enabled);
}

#[test]
fn app_files_are_checked() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let good = serde_json::to_value(export(&e, "notes")).unwrap();
    uninstall(&e, "notes", false);
    let deep = (0..70).fold(json!(1), |v, _| json!([v]));
    let many: serde_json::Map<_, _> = (0..21)
        .map(|i| (format!("k{i}"), json!("a".repeat(1_000_000))))
        .collect();
    for (at, bad, why) in [
        ("wishledger_app", json!(1), "格式是 1"),
        ("wishledger_app", json!("1"), "不是 wishledger 导出的"),
        ("kind", json!("official"), "不合格"),
        ("more", json!(1), "不合格"),
        ("exported_at", json!("昨天"), "时间"),
        ("code", json!({"other": []}), "源码"),
        (
            "code",
            json!({"main": ["export const x: number = '';"]}),
            "view",
        ),
        ("data", json!({"": 1}), "不合格"),
        ("data", json!({"k": null}), "没有值"),
        ("data", json!({"k": deep}), "嵌套"),
        ("data", json!({"k": "a".repeat(1_100_000)}), "1 MB"),
        ("data", Value::Object(many), "20 MB"),
    ] {
        let mut file = good.clone();
        file[at] = bad;
        let x = e.fail(Command::ImportApp { file });
        assert_eq!(x.code, CommandErrorCode::Invalid, "{x}");
        assert!(x.message.contains(why), "{why}：{x}");
    }
    let x = e.fail(Command::ImportApp { file: json!([]) });
    assert!(x.message.contains("不是 wishledger 导出的"), "{x}");
    assert!(e.sys().core().apps().unwrap().is_empty());
}

/// 改过的文件不能代用户选密钥和文件夹，也塞不进不合格的设置。
#[test]
fn settings_in_a_file_cannot_choose_for_the_user() {
    let e = Env::new();
    let secret = used(&e);
    let mut f = export(&e, "counter");
    uninstall(&e, "counter", false);
    for (k, v) in [
        ("key", secret.as_str()),
        ("from", "~/Documents/a"),
        ("to", "~/Documents/b"),
        ("note", &"长".repeat(5000)),
        ("other", "x"),
    ] {
        f.settings.insert(k.into(), v.into());
    }
    let r = import(&e, &f).unwrap();
    let skipped = &r.from_file.skipped;
    let skipped: Vec<_> = skipped.iter().map(|s| s.summary.as_str()).collect();
    assert_eq!(skipped, ["from", "key", "note", "other", "to"]);
    let a = e.app("counter").pending.unwrap();
    let want = json!({"step": "3", "note": "默认的", "to": "~/Downloads"});
    assert_eq!(serde_json::to_value(a.settings).unwrap(), want);
}

/// 还没启用就卸载（放弃），带来的数据也不留给以后的同名应用。
#[test]
fn giving_up_drops_brought_data() {
    let e = Env::new();
    used(&e);
    let f = export(&e, "counter");
    uninstall(&e, "counter", true);
    import(&e, &f).unwrap();
    // 还没启用的也能再导出，和原来的一样
    let again = export(&e, "counter");
    assert_eq!((&again.data, &again.settings), (&f.data, &f.settings));
    e.run(Command::DiscardPending {
        app: "counter".into(),
        version: None,
    });
    e.install(counter());
    assert_eq!(data(&e, "counter"), AppData::default());
}

/// 放回数据和启用是一件事：中途退出，要么都有，要么都没有。
#[test]
fn putting_back_and_enabling_happen_together() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    act(
        &e,
        "notes",
        "add",
        Value::Null,
        json!({"text": "买菜", "n": "1"}),
    )
    .unwrap();
    let f = export(&e, "notes");
    for (point, done) in [("enabling", false), ("enabled", true)] {
        let root = tempfile::tempdir().unwrap();
        import(&reopened(root.path()), &f).unwrap();
        crash(root.path(), point);
        let e = reopened(root.path());
        let d = data(&e, "notes");
        assert_eq!(d.items, 1);
        assert_eq!(d.exported_at.is_none(), done);
        assert_eq!(e.app("notes").active.is_some(), done);
    }
}

#[test]
fn saved_data_is_listed_and_shown_in_parts() {
    let e = Env::new();
    let code = "for (let i = 0; i < 250; i++) await state.set({ key: `k/${String(i).padStart(3, '0')}`, value: i });
        await state.set({ key: 'long', value: '长'.repeat(50_000) });
        await state.set({ key: 'obj', value: { a: [1] } });";
    e.enable(package(
        "k",
        1,
        json!({"permissions": {"state": true}}),
        &actor(code),
    ));
    let a = listed(&e, "k", None);
    assert_eq!((a.all.items, a.items.len()), (252, 200));
    let b = listed(&e, "k", a.next.as_deref());
    assert_eq!((b.items.len(), b.next), (52, None));
    assert_eq!(b.items[0].key, "k/200");
    let sum: u64 = a.items.iter().chain(&b.items).map(|i| i.bytes).sum();
    assert_eq!(sum, a.all.bytes);
    assert!(a.items[0].time > 0);
    let v = value(&e, "k", "obj", 0);
    assert_eq!(
        (v.text.as_str(), v.is_text),
        ("{\n  \"a\": [\n    1\n  ]\n}", false)
    );
    let (mut all, mut from) = (String::new(), Some(0));
    while let Some(at) = from {
        let v = value(&e, "k", "long", at);
        assert!(v.text.len() <= 60_000 && !v.text.is_empty());
        all += &v.text;
        from = v.next;
    }
    assert_eq!(all, "长".repeat(50_000));
    let c = Command::AppDataValue {
        app: "k".into(),
        key: "none".into(),
        from: 0,
    };
    assert_eq!(e.fail(c).code, CommandErrorCode::NotFound);
}

/// 删几条和全部清除是同一套规则。
#[test]
fn removing_some_data_follows_the_rules_of_clearing() {
    let e = Env::new();
    let code = "await state.set({ key: 'a', value: 1 }); await state.set({ key: 'b', value: 2 });";
    e.enable(package(
        "k",
        1,
        json!({"permissions": {"state": true}}),
        &actor(code),
    ));
    let run = e.trigger("k").entry.run_id.unwrap();
    let plan = e.preview("k");
    assert_eq!(e.fail(remove("k", &[])).code, CommandErrorCode::Invalid);
    // 没有这一条，什么也不变
    let Response::AppDataCleared(d) = e.run(remove("k", &["none"])) else {
        panic!()
    };
    assert_eq!(d.items, 0);
    assert_eq!(e.app("k").next_step, None);
    let Response::AppDataCleared(d) = e.run(remove("k", &["a", "none"])) else {
        panic!()
    };
    assert_eq!((d.items, d.bytes), (1, 2));
    let left = listed(&e, "k", None).items;
    assert_eq!(left.iter().map(|i| &i.key).collect::<Vec<_>>(), ["b"]);
    let c = Command::ConfirmPlan { plan: plan.id };
    assert_eq!(e.fail(c).code, CommandErrorCode::NotFound);
    let r = e.sys().execute(Command::UndoRun { run });
    assert!(r.is_err() || matches!(r, Ok(Response::Executed(x)) if x.done.is_empty()));
    assert_eq!(value(&e, "k", "b", 0).text, "2");
    // 账本只记几条，不记是哪些
    let last = (e.records(RecordType::Command).into_iter())
        .rfind(|r| r.body["command"] == "remove_app_data")
        .unwrap();
    assert_eq!(last.body["keys"], 2);
}

/// 账本里只留下装了哪个应用。
#[test]
fn the_ledger_does_not_keep_the_file() {
    let e = Env::new();
    used(&e);
    let mut f = export(&e, "counter");
    f.data.insert("k".into(), json!("只在文件里"));
    uninstall(&e, "counter", true);
    import(&e, &f).unwrap();
    let c = e.records(RecordType::Command).pop().unwrap().body;
    assert_eq!(
        c,
        json!({"command": "import_app", "package": {"id": "counter", "version": 3}})
    );
}

/// 有计划要执行的，先放回再执行：中途退出，数据还在、看得到，再走一遍不会放回两次。
#[test]
fn a_crash_after_putting_back_loses_nothing() {
    let e = Env::new();
    let m = json!({"permissions": {"state": true}});
    let code = "const n = Number((await state.get({ key: 'n' })).value ?? 0);
        await state.set({ key: 'n', value: n + 1 });";
    e.enable(package("k", 1, m, &actor(code)));
    let f = export(&e, "k");
    let root = tempfile::tempdir().unwrap();
    {
        let e = reopened(root.path());
        import(&e, &f).unwrap();
        e.confirm_permissions("k");
    }
    crash(root.path(), "put_back");
    let e = reopened(root.path());
    let a = e.app("k");
    assert!(a.active.is_none() && a.from_file.is_some());
    assert_eq!(value(&e, "k", "n", 0).text, "1");
    assert_eq!(data(&e, "k").exported_at, None);
    e.finish_pending("k");
    assert_eq!(value(&e, "k", "n", 0).text, "2");
    assert!(e.app("k").from_file.is_none());
}

/// 很小的文件也不能占满内存；导出用同样的上限。
#[test]
fn files_with_too_many_values_are_refused() {
    let many = format!("[{}0]", "0,".repeat(1_000_000));
    assert!(app_file::read(many.as_bytes()).unwrap_err().contains("个"));
    let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
    assert!(app_file::read(deep.as_bytes()).unwrap_err().contains("层"));
    assert!(app_file::read(b"{").unwrap_err().contains("不完整"));

    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let mut f = export(&e, "notes");
    let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i <= 100000)
        INSERT INTO app_data(app, key, value, time) SELECT 'notes', 'k' || i, '1', 1 FROM n";
    e.sys().core().store.tx(|tx| tx.execute(sql, [])).unwrap();
    let c = Command::ExportApp {
        app: "notes".into(),
    };
    assert!(e.fail(c).message.contains("条"));
    uninstall(&e, "notes", false);
    f.data = (0..=100_000).map(|i| (format!("k{i}"), json!(1))).collect();
    assert!(import(&e, &f).unwrap_err().message.contains("条"));

    // 用不了的设置只列出一部分
    f.data.clear();
    f.settings = (0..100).map(|i| (format!("s{i}"), String::new())).collect();
    let r = import(&e, &f).unwrap().from_file;
    assert_eq!((r.skipped.len(), r.skipped_total), (20, 100));
}

/// 会看错的字符写成 \\u：直接打开看不会上当，大小也按这样算，读回来不变。
#[test]
fn deceptive_characters_are_written_out() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let mut f = export(&e, "notes");
    f.data.insert("k".into(), json!("a\u{202e}b\u{200b}"));
    let text = f.to_text();
    assert!(text.contains(r#""a\u202eb\u200b""#), "{text}");
    let back = app_file::read(text.as_bytes()).unwrap();
    assert_eq!(AppFile::parse(back).unwrap(), f);
}

/// 数据的键不会随着错误说明进账本，用户看得到。
#[test]
fn a_failed_import_leaves_no_contents_in_the_ledger() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let mut f = export(&e, "notes");
    uninstall(&e, "notes", false);
    f.data.insert("张三".into(), Value::Null);
    assert!(import(&e, &f).unwrap_err().message.contains("张三"));
    let last = e.records(RecordType::CommandResult).pop().unwrap().body;
    assert_eq!(last["status"], "failed");
    assert!(!last.to_string().contains("张三"), "{last}");
}

/// 约定按内容配对：少了它就装不回来，变了一个字就没有应用请求得到。
#[test]
fn contracts_go_with_the_app() {
    let e = Env::new();
    let p = sample("docx-reader");
    assert!(p.contracts.contains_key("docx.text@1"));
    e.enable(p.clone());
    let f = export(&e, "docx-reader");
    let f = AppFile::parse(serde_json::from_str(&f.to_text()).unwrap()).unwrap();
    assert_eq!(f.package(), p);
    uninstall(&e, "docx-reader", false);
    import(&e, &f).unwrap();
    e.finish_pending("docx-reader");
}

/// 分享的只有应用本身：数据、没有选的设置、密钥和文件夹都不在里面，连选没选过也看不出来。
#[test]
fn a_shared_file_holds_only_what_was_chosen() {
    let e = Env::new();
    let secret = used(&e);
    e.run(Command::SetSettings {
        app: "counter".into(),
        values: BTreeMap::from([("note".into(), "写给张三的".into())]),
    });
    e.finish_pending("counter");
    let before = e.records(RecordType::Command).len();
    let f = share(&e, "counter", &[]).unwrap();
    assert_eq!((f.kind, f.package()), (FileKind::Share, counter()));
    assert!(f.settings.is_empty() && f.left_out.is_empty() && f.data.is_empty());
    let text = f.to_text();
    for hidden in ["sk-very-secret", &*secret, "Documents", "张三", "\"3\""] {
        assert!(!text.contains(hidden), "{hidden}\n{text}");
    }
    // 时区说得出人在哪里
    assert!(f.exported_at.ends_with('Z'), "{}", f.exported_at);

    let f = share(&e, "counter", &["note"]).unwrap();
    let want = BTreeMap::from([("note".to_string(), "写给张三的".to_string())]);
    assert_eq!(f.settings, want);
    for k in ["key", "from", "to", "nothing"] {
        let x = share(&e, "counter", &[k]).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::Invalid, "{k}");
    }
    // 只是看，不记账
    assert_eq!(e.records(RecordType::Command).len(), before);
}

/// 收到的人：没有带来的设置用默认值，清空了又选了带上的是空的；后面的步骤一步不少。
#[test]
fn a_shared_file_goes_through_every_step() {
    let e = Env::new();
    used(&e);
    let (plain, chosen) = (
        share(&e, "counter", &[]).unwrap(),
        share(&e, "counter", &["step", "note"]).unwrap(),
    );
    assert!(import(&e, &plain).unwrap_err().message.contains("已经装着"));
    uninstall(&e, "counter", false);
    for (f, want) in [
        (
            plain,
            json!({"step": "1", "note": "默认的", "to": "~/Downloads"}),
        ),
        (chosen, json!({"step": "3", "to": "~/Downloads"})),
    ] {
        let r = import(&e, &f).unwrap();
        assert_eq!(r.from_file.kind, FileKind::Share);
        assert!(r.from_file.to_fill.is_empty() && r.from_file.skipped.is_empty());
        let a = e.app("counter");
        assert_eq!(
            (a.active, a.next_step),
            (None, Some(NextStep::FillSettings))
        );
        let settings = a.pending.unwrap().settings;
        assert_eq!(serde_json::to_value(settings).unwrap(), want);
        uninstall(&e, "counter", false);
    }
}

/// 装之前看：什么也不改、不运行代码；清单申请什么就列什么。
#[test]
fn looking_at_a_file_changes_nothing() {
    let e = Env::new();
    used(&e);
    let mut f = export(&e, "counter");
    // 代码写错了也看得到有什么，装的时候才检查
    f.code.insert("main".into(), vec!["这不是代码".into()]);
    let before = e.records(RecordType::Command).len();
    let i = inspect(&e, &f).unwrap();
    assert_eq!(
        (&*i.app, i.kind, i.data.items),
        ("counter", FileKind::Backup, 1)
    );
    assert_eq!(i.installed.as_deref(), Some(&*i.name));
    let all = i.permissions.join("\n");
    assert!(all.contains("fs.move（"), "{all}");
    assert!(all.contains("：设置“放哪里”决定的"), "{all}");
    assert_eq!(i.settings, ["step（一次加几）"]);
    // 当场选的另写一行，不说能读文件夹里的
    let read = json!([{"setting": "from"}, {"picked": "file"}]);
    let mut m = json!(f.manifest);
    m["permissions"]["fs.read"] = read;
    m["ui"] = json!({"actor": "main"});
    m["llm_uses"] = json!({"sum": {"title": "总结成几句话"}});
    let mut f3 = f.clone();
    f3.manifest = serde_json::from_value(m).unwrap();
    let all = inspect(&e, &f3).unwrap().permissions;
    // 要用模型的，不在清单的权限里，也要看得到
    let model = all.iter().find(|x| x.starts_with("llm.ask（")).unwrap();
    assert!(model.ends_with("：总结成几句话"), "{model}");
    let lines: Vec<_> = all.iter().filter(|x| x.starts_with("fs.read")).collect();
    assert_eq!(lines.len(), 2, "{all:?}");
    assert!(
        lines[0].contains("子文件夹")
            && !lines[0].contains("当场")
            && !lines[0].contains("那个文件")
    );
    assert!(lines[1].contains("你选的那个文本文件") && !lines[1].contains("子文件夹"));
    uninstall(&e, "counter", false);
    let mut f2 = f.clone();
    f2.manifest.id = "other".into();
    assert_eq!(inspect(&e, &f2).unwrap().installed, None);
    assert!(e.sys().core().apps().unwrap().is_empty());
    assert_eq!(e.records(RecordType::Command).len(), before + 1, "只有卸载");

    // 自称是分享，却带着数据；内置应用的名字
    f.kind = FileKind::Share;
    assert!(inspect(&e, &f).unwrap_err().message.contains("保存的数据"));
    assert!(import(&e, &f).unwrap_err().message.contains("保存的数据"));
    f2.manifest.id = "fs".into();
    assert!(inspect(&e, &f2).unwrap_err().message.contains("不合格"));
}
