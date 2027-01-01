//! 只有界面的应用：权限和打开时的样子一起看，一步启用。其他应用照样分步。

use super::{
    models::Fake,
    ui::{NOTES, act_on, see, show_ui, ui_package},
    *,
};

const VIEW: &str =
    "export async function view(): Promise<View> { return { type: 'text', text: '你好' }; }
    export async function act() {}";

pub fn looks(e: &Env, app: &str) -> CommandResult<AppView> {
    let c = Command::AppView {
        app: app.into(),
        preview: true,
        search: None,
    };
    e.sys().execute(c).map(|r| match r {
        Response::AppView(v) => *v,
        r => panic!("{r:?}"),
    })
}

fn seen(e: &Env, app: &str) -> String {
    e.permissions(app).one_step.unwrap()
}

fn not_enabled(e: &Env, app: &str) {
    assert_eq!(e.app(app).active, None);
    assert!(!e.sys().core().is_enabled(app));
}

#[test]
fn seeing_and_agreeing_is_one_step() {
    let e = Env::new();
    let r = e.install(ui_package("notes", json!({"state": true}), NOTES));
    assert_eq!(e.app("notes").next_step, Some(NextStep::AgreeAndEnable));
    let before = e.records(RecordType::Request).len();
    let v = looks(&e, "notes").unwrap();
    assert!(!v.enabled && v.view.text().contains("还没有"));
    assert_eq!(e.records(RecordType::Request).len(), before);
    assert!(e.records(RecordType::RunStart).is_empty());
    // 只留一条路：分步的不行
    let digest = r.review.digest;
    for c in [
        Command::ConfirmPermissions {
            app: "notes".into(),
            digest: digest.clone(),
        },
        Command::Preview {
            app: "notes".into(),
        },
    ] {
        assert_eq!(e.fail(c).code, CommandErrorCode::NotReady);
    }
    // 没看过：空的、权限的 digest 都不算
    for bad in ["", &digest] {
        let x = e.agree("notes", bad).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::Stale);
    }
    not_enabled(&e, "notes");
    let done = e.agree("notes", &seen(&e, "notes")).unwrap();
    assert!(done.enabled && done.done.is_empty());
    assert!(see(&e, "notes").unwrap().enabled);
    // 时间线看得出同意了什么
    let Response::Run(d) = e.run(Command::Run { run: done.run_id }) else {
        panic!()
    };
    assert!(matches!(d.entry.kind, EntryKind::Enable));
    assert_eq!(d.entry.summary, "启用版本 1");
    assert!(d.cause.contains("同意并启用"), "{}", d.cause);
    assert!(d.cause.contains("state（"), "{}", d.cause);
    // 已经启用了，不能再来一次
    let x = e.agree("notes", &seen(&e, "notes")).unwrap_err();
    assert_eq!(x.code, CommandErrorCode::NotReady);
}

/// 会自己运行的、供别的应用请求的，写了界面也要分步。
#[test]
fn apps_that_act_on_their_own_are_not_enabled_in_one_step() {
    let e = Env::new();
    let source = format!("{VIEW}\n{}", actor(""));
    let offer = json!({"x.go": {"actor": "main", "description": "", "request": {}, "reply": {}}});
    for (id, more) in [
        (
            "by-hand",
            json!({"triggers": [{"event": "manual", "actor": "main"}]}),
        ),
        (
            "by-time",
            json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}]}),
        ),
        (
            "by-event",
            json!({"triggers": [{"event": "emit.x", "actor": "main"}]}),
        ),
        ("by-request", json!({"triggers": [], "provides": offer})),
    ] {
        let mut m = json!({"ui": {"actor": "main"}});
        m.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        e.install(package(id, 1, m, &source));
        assert_eq!(
            e.app(id).next_step,
            Some(NextStep::ConfirmPermissions),
            "{id}"
        );
        assert_eq!(e.permissions(id).one_step, None);
        // 先看得到样子，但不能一步启用
        assert!(!looks(&e, id).unwrap().enabled);
        let x = e.agree(id, &e.permissions(id).digest).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::NotReady);
        not_enabled(&e, id);
        e.finish_pending(id);
        assert!(e.sys().core().is_enabled(id));
    }
    e.install(package("plain", 1, json!({}), &actor("")));
    assert_eq!(e.permissions("plain").one_step, None);
}

#[test]
fn what_was_seen_no_longer_counts_after_a_change() {
    let e = Env::new();
    let settings = json!({"who": {"title": "谁", "type": "text", "required": true}});
    let p = |n: u32, permissions: Value| {
        let m = json!({"triggers": [], "ui": {"actor": "main"},
            "settings": settings, "permissions": permissions});
        package("x", n, m, VIEW)
    };
    let set = |v: &str| {
        e.run(Command::SetSettings {
            app: "x".into(),
            values: BTreeMap::from([("who".into(), v.into())]),
        })
    };
    let stale = |old: &str| {
        assert_eq!(e.agree("x", old).unwrap_err().code, CommandErrorCode::Stale);
    };
    e.install(p(1, json!({})));
    // 先填设置
    assert_eq!(e.app("x").next_step, Some(NextStep::FillSettings));
    assert_eq!(looks(&e, "x").unwrap_err().code, CommandErrorCode::NotReady);
    let x = e.agree("x", &seen(&e, "x")).unwrap_err();
    assert_eq!(x.code, CommandErrorCode::NotReady);
    set("甲");
    assert_eq!(e.app("x").next_step, Some(NextStep::AgreeAndEnable));
    let old = seen(&e, "x");
    set("乙");
    stale(&old);
    // 换了版本，权限一样也要重新看
    let old = seen(&e, "x");
    e.install(p(2, json!({})));
    stale(&old);
    let old = seen(&e, "x");
    e.install(p(3, json!({"notify": true})));
    stale(&old);
    not_enabled(&e, "x");
    let old = seen(&e, "x");
    e.agree("x", &old).unwrap();
    assert_eq!(e.app("x").active.unwrap().version, 3);
    // 改设置：走同一页，旧的照用
    set("丙");
    assert_eq!(e.app("x").next_step, Some(NextStep::AgreeAndEnable));
    stale(&old);
    assert_eq!(e.app("x").active.unwrap().settings["who"], "乙");
    e.finish_pending("x");
    assert_eq!(e.app("x").active.unwrap().settings["who"], "丙");
}

#[test]
fn a_model_is_added_first() {
    let (f, e) = (Fake::new(), Env::new());
    let m = json!({"triggers": [], "ui": {"actor": "main"},
        "llm_uses": {"sort": {"title": "分类"}}});
    e.install(package("x", 1, m, VIEW));
    assert_eq!(e.app("x").next_step, Some(NextStep::AddModel));
    let x = e.agree("x", &seen(&e, "x")).unwrap_err();
    assert!(x.message.contains("模型"), "{x}");
    not_enabled(&e, "x");
    f.add(&e);
    assert_eq!(e.app("x").next_step, Some(NextStep::AgreeAndEnable));
    e.finish_pending("x");
    assert!(e.sys().core().is_enabled("x"));
    assert!(f.asked().is_empty());
}

/// 更新、换回、停用后再启用。
#[test]
fn updates_and_rollbacks_are_seen_too() {
    let e = Env::new();
    let p = |n: u32, permissions: Value, source: &str| {
        let mut p = ui_package("notes", permissions, source);
        p.manifest.version = n;
        p
    };
    let version = || e.app("notes").active.unwrap().version;
    let back = |version: u32| {
        e.run(Command::Rollback {
            app: "notes".into(),
            version,
        })
    };
    show_ui(
        &e,
        "notes",
        json!({"state": true}),
        "return { type: 'text', text: '旧的' };",
    );
    // 权限没变：也要看一眼，旧版本照常用
    let r = e.install(p(2, json!({"state": true}), NOTES));
    assert!(!r.review.needs_confirmation);
    assert_eq!(e.app("notes").next_step, Some(NextStep::AgreeAndEnable));
    assert!(see(&e, "notes").unwrap().view.text().contains("旧的"));
    e.finish_pending("notes");
    assert_eq!(version(), 2);
    // 权限变了
    let r = e.install(p(3, json!({"state": true, "notify": true}), NOTES));
    assert!(r.review.needs_confirmation && !r.review.changes.is_empty());
    e.finish_pending("notes");
    assert_eq!(version(), 3);
    // 换回权限不同的：重新看
    back(2);
    assert_eq!(
        (version(), e.app("notes").next_step),
        (3, Some(NextStep::AgreeAndEnable))
    );
    e.finish_pending("notes");
    // 启用过、权限一样的：马上生效
    back(1);
    assert_eq!((version(), e.app("notes").next_step), (1, None));
    // 停用后再启用不用重新看
    e.run(Command::Disable {
        app: "notes".into(),
    });
    e.run(Command::Enable {
        app: "notes".into(),
    });
    assert!(e.sys().core().is_enabled("notes"));
    // 已有的数据让新版本画不出来：不能启用，旧的照用
    let bad = "export async function view(): Promise<View> {
          if ((await state.list({})).items.length) throw new Error('坏了');
          return { type: 'text', text: '空的' }; }
        export async function act() {}";
    e.install(p(4, json!({"state": true}), bad));
    assert_eq!(
        looks(&e, "notes").unwrap_err().code,
        CommandErrorCode::CannotDraw
    );
    let runs = e.records(RecordType::RunStart).len();
    let x = e.agree("notes", &seen(&e, "notes")).unwrap_err();
    assert_eq!(x.code, CommandErrorCode::CannotDraw);
    assert!(x.message.contains("坏了"));
    assert_eq!(
        (version(), e.records(RecordType::RunStart).len()),
        (1, runs)
    );
    act_on(&e, "notes", 1, "go", Value::Null, json!({})).unwrap();
}

/// 换上新版本和记账是一件事：中途退出，要么都有，要么都没有。
#[test]
fn a_crash_leaves_no_half_enabled_app() {
    for (point, on) in [("enabled", true), ("enabling", false)] {
        let root = tempfile::tempdir().unwrap();
        let e = Env::with(|o| *o = options(root.path()));
        e.install(ui_package("notes", json!({"state": true}), NOTES));
        drop(e);
        crash(root.path(), point);
        let e = reopened(root.path());
        assert_eq!(e.app("notes").active.is_some(), on, "{point}");
        let t = e.timeline();
        assert_eq!(t.len(), usize::from(on), "{point}：{t:?}");
        assert!(t.iter().all(|x| x.error.is_none()), "{point}：{t:?}");
    }
}

/// 卸载后又装了同名的：版本号、权限都一样，代码不一样，看过的不算。
#[test]
fn what_was_seen_before_uninstalling_does_not_count() {
    let e = Env::new();
    for enabled in [false, true] {
        e.install(ui_package("notes", json!({"state": true}), NOTES));
        let old = seen(&e, "notes");
        assert_eq!(seen(&e, "notes"), old);
        if enabled {
            e.finish_pending("notes");
        }
        super::uninstall::uninstall(&e, "notes", false);
        let x = e.agree("notes", &old).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::NotFound);
        e.install(ui_package("notes", json!({"state": true}), VIEW));
        let x = e.agree("notes", &old).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::Stale);
        not_enabled(&e, "notes");
        e.finish_pending("notes");
        assert!(see(&e, "notes").unwrap().view.text().contains("你好"));
        super::uninstall::uninstall(&e, "notes", false);
    }
}

/// 同意了什么是依据：再长也不随大块内容清理；用户自己删除的说明已删除。
#[test]
fn what_was_agreed_is_kept() {
    let e = Env::new();
    let sites: Vec<_> = (0..50)
        .map(|i| format!("site-{i}.{0}.{0}.example.com", "a".repeat(60)))
        .collect();
    e.install(ui_package("notes", json!({"net.get": sites}), VIEW));
    let run = e.agree("notes", &seen(&e, "notes")).unwrap().run_id;
    e.days_pass(40);
    e.sys().core().purge().unwrap();
    let cause = || match e.run(Command::Run { run }) {
        Response::Run(d) => d.cause,
        r => panic!("{r:?}"),
    };
    assert!(cause().contains("site-49.aaa"), "{}", cause());
    e.run(Command::DeleteContents {
        what: crate::contents::ContentScope::Run(run),
    });
    assert!(!cause().contains("site-"), "{}", cause());
    assert!(cause().contains("已由你删除"), "{}", cause());
}

/// 自带的样例里只有界面的，和会自己运行的。
#[test]
fn samples_take_the_right_way() {
    let e = Env::new();
    for name in ["todo", "expense", "habits", "focus"] {
        e.install(sample(name));
        assert_eq!(
            e.app(name).next_step,
            Some(NextStep::AgreeAndEnable),
            "{name}"
        );
        e.finish_pending(name);
    }
    e.install(sample("tidy-downloads"));
    assert_eq!(
        e.app("tidy-downloads").next_step,
        Some(NextStep::ConfirmPermissions)
    );
}

/// 会自己运行的应用：没确认权限也能先看样子，但什么都没有开始，启用的步骤一样不少。
/// 画的时候只能读，见 `drawing_can_only_read_its_own_data`。
#[test]
fn an_app_that_runs_by_itself_can_be_seen_before_agreeing() {
    let e = Env::new();
    let source = r#"
export async function view(context: Context): Promise<View> {
  const n = (await state.list({})).items.length;
  return { type: "text", text: `数据 ${n} 下次 ${context.next_run ?? "没有"}` };
}
export async function act() {}
export async function main() { await notify({ title: "喝水", body: "该喝水了" }); }"#;
    let mut pkg = ui_package("water", json!({"state": true, "notify": true}), source);
    let hourly = json!([{"event": "timer", "every": "1h", "actor": "main"}]);
    pkg.manifest.triggers = serde_json::from_value(hourly).unwrap();
    let r = e.install(pkg);
    assert!(r.review.one_step.is_none() && r.review.needs_confirmation);
    let v = looks(&e, "water").unwrap();
    assert_eq!(v.view.text(), "数据 0 下次 没有");
    assert!(!v.enabled);
    assert!(e.records(RecordType::RunStart).is_empty());
    assert!(e.records(RecordType::Request).is_empty());
    assert_eq!(e.app("water").next_step, Some(NextStep::ConfirmPermissions));
    let c = Command::Preview {
        app: "water".into(),
    };
    assert_eq!(e.fail(c).code, CommandErrorCode::NotReady);
    not_enabled(&e, "water");
}
