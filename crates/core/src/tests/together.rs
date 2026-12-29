//! 一起启用：没有应用来做它要请求的能力时，把附带的那个和它一起装好、启用。

use super::{
    contracts::with,
    one_step::looks,
    switches::choose,
    ui::ui_package,
    uninstall::{look, uninstall},
    *,
};
use crate::{
    approver::Choice,
    contract_file::Catalog,
    providers::{NeedState, Offer},
};

const HELPER: &str = "docx-reader";
const DOCX: &str = "docx.text@1";
/// 交给它一个不是 Word 文件的，得到的是哪里不对。
const READ: &str =
    "const r = await request('docx.text@1', { file: 'AAAA' }); return r.problem ?? '';";
const VIEW: &str =
    "export async function view(): Promise<View> { return { type: 'text', text: '你好' }; }
    export async function act() { await request('docx.text@1', { file: 'AAAA' }); }";

fn own(mut p: Package) -> Package {
    p.contracts.clear();
    p.fill(Catalog::bundled());
    p
}

/// 手动运行的，要先预演。
fn runs(version: u32, more: Value) -> Package {
    let mut permissions = json!({DOCX: true});
    (permissions.as_object_mut().unwrap()).extend(more.as_object().unwrap().clone());
    let m = json!({"permissions": permissions});
    own(with(package("w", version, m, &actor(READ)), &[]))
}

/// 只有界面的。
fn shows() -> Package {
    own(ui_package("w", json!({DOCX: true}), VIEW))
}

/// 用户自己装的、也能读 Word 的。
fn maker(id: &str) -> Package {
    let mut p = sample(HELPER);
    p.manifest.id = id.into();
    p.manifest.name = id.into();
    p
}

fn offer(e: &Env) -> Option<Offer> {
    e.permissions("w").needs.remove(0).offer
}

fn seen(e: &Env) -> String {
    e.permissions("w").together.expect("应当可以一起启用")
}

fn command(seen: &str) -> Command {
    Command::EnableTogether {
        app: "w".into(),
        seen: seen.into(),
    }
}

fn together(e: &Env) -> EnabledTogether {
    match e.run(command(&seen(e))) {
        Response::EnabledTogether(r) => *r,
        r => panic!("{r:?}"),
    }
}

fn installed(e: &Env) -> Vec<String> {
    let all = e.sys().core().apps().unwrap();
    all.into_iter().map(|a| a.app).collect()
}

fn chosen(e: &Env) -> Vec<String> {
    let all = e.sys().core().selections().unwrap();
    all.into_values().collect()
}

fn enabled(e: &Env, app: &str) -> bool {
    e.sys().core().is_enabled(app)
}

#[test]
fn an_app_that_runs_brings_the_helper_then_previews() {
    let e = Env::new();
    let r = e.install(runs(1, json!({}))).review;
    let o = r.needs[0].offer.clone().unwrap();
    assert_eq!(
        (&*o.app, &*o.name, o.installed),
        (HELPER, "Word 读取", false)
    );
    assert!(o.powers.contains("没有任何权限") && o.affected.is_empty());
    // 看的时候什么也没有装
    assert_eq!(installed(&e), ["w"]);
    assert_eq!(e.app("w").next_step, Some(NextStep::ConfirmPermissions));
    // 分步的照样过不去，不会留下没人做的
    let confirm = Command::ConfirmPermissions {
        app: "w".into(),
        digest: r.digest.clone(),
    };
    assert_eq!(e.fail(confirm).code, CommandErrorCode::NotReady);
    let preview = Command::Preview { app: "w".into() };
    assert_eq!(e.fail(preview).code, CommandErrorCode::NotReady);
    assert_eq!(e.fail(command(&r.digest)).code, CommandErrorCode::Stale);

    let done = together(&e);
    assert_eq!(done.helpers, ["Word 读取"]);
    assert!(enabled(&e, HELPER) && !enabled(&e, "w"));
    assert_eq!(chosen(&e), [HELPER]);
    // 权限已经确认：看到的，就是装好以后的样子
    assert_eq!(done.app.next_step, Some(NextStep::Preview));
    let after = e.permissions("w");
    assert_eq!((&after.digest, &after.risks), (&r.digest, &r.risks));
    assert!(after.together.is_none() && after.needs[0].state == NeedState::Ready);
    let plan = e.preview("w");
    assert_eq!(plan.error, None);
    e.confirm(plan.id);
    assert_ne!(says(&e.trigger("w")), "");
    // 历史里写明是和谁一起启用的
    let all = e.records(RecordType::RunStart);
    let run = all.iter().find(|r| r.body["app_id"] == HELPER).unwrap().id;
    let d = e.sys().core().run_detail(run).unwrap().unwrap();
    let text = serde_json::to_string(&d).unwrap();
    assert!(
        text.contains("你启用“w”时看过它的权限，一起启用了它"),
        "{text}"
    );
}

#[test]
fn an_app_with_only_a_view_is_enabled_at_once() {
    let e = Env::new();
    let r = e.install(shows()).review;
    assert_eq!(e.app("w").next_step, Some(NextStep::AgreeAndEnable));
    looks(&e, "w").unwrap();
    let one = r.one_step.clone().unwrap();
    assert_eq!(
        e.agree("w", &one).unwrap_err().code,
        CommandErrorCode::NotReady
    );
    assert_eq!(installed(&e), ["w"]);
    let done = together(&e);
    assert!(done.app.next_step.is_none() && enabled(&e, "w") && enabled(&e, HELPER));
    assert_eq!(e.permissions("w").digest, r.digest);
    assert!(e.fail(command("")).code == CommandErrorCode::Stale);
}

#[test]
fn the_helper_is_an_ordinary_app_afterwards() {
    let e = Env::new();
    e.install(shows());
    together(&e);
    assert_eq!(e.app(HELPER).relied_on_by, ["w（docx.text@1）"]);
    let c = serde_json::to_string(&look(&e, HELPER)).unwrap();
    assert!(c.contains(r#""needed_by":[{"app":"w""#), "{c}");
    // 停用了，再从用它的应用里启用回来
    e.run(Command::Disable { app: HELPER.into() });
    let o = offer(&e).unwrap();
    assert!(o.installed);
    together(&e);
    assert!(enabled(&e, HELPER));
    // 卸载了也一样；它自己停用着的，一起启用
    uninstall(&e, HELPER, false);
    assert!(chosen(&e).is_empty());
    e.run(Command::Disable { app: "w".into() });
    let enable = Command::Enable { app: "w".into() };
    assert_eq!(e.fail(enable).code, CommandErrorCode::NotReady);
    assert!(!offer(&e).unwrap().installed);
    together(&e);
    assert!(enabled(&e, "w") && enabled(&e, HELPER) && chosen(&e) == [HELPER]);
}

#[test]
fn installed_but_not_enabled_yet_is_only_enabled() {
    let e = Env::new();
    e.install(sample(HELPER));
    e.install(shows());
    assert!(offer(&e).unwrap().installed);
    together(&e);
    assert!(enabled(&e, "w") && enabled(&e, HELPER));
    assert_eq!(e.app(HELPER).pending, None);
}

#[test]
fn a_change_on_either_side_must_be_seen_again() {
    let stale = |e: &Env, old: &str| {
        assert_eq!(e.fail(command(old)).code, CommandErrorCode::Stale);
        assert!(!enabled(e, "w") && !enabled(e, HELPER) && chosen(e).is_empty());
    };
    // 它换了版本、多了权限
    let e = Env::new();
    e.install(runs(1, json!({})));
    let old = seen(&e);
    e.install(runs(2, json!({})));
    stale(&e, &old);
    let old = seen(&e);
    e.install(runs(3, json!({"notify": true})));
    stale(&e, &old);
    // 用户收紧了它的权限
    let old = seen(&e);
    choose(&e, "w", "notify", Choice::Deny);
    stale(&e, &old);
    // 不许它请求了，就不用别的应用来做
    choose(&e, "w", DOCX, Choice::Deny);
    let r = e.permissions("w");
    assert!(r.together.is_none() && r.needs[0].offer.is_none());
    // 附带的已经装上了：做的事不一样了
    let e = Env::new();
    e.install(runs(1, json!({})));
    let old = seen(&e);
    e.install(sample(HELPER));
    stale(&e, &old);
    // 改由别的应用来做了
    let e = Env::new();
    e.install(runs(1, json!({})));
    let old = seen(&e);
    e.enable(maker("mine"));
    select(&e, DOCX, "mine");
    assert_eq!(e.fail(command(&old)).code, CommandErrorCode::Stale);
    assert_eq!(
        (installed(&e), chosen(&e)),
        (vec!["mine".into(), "w".into()], vec!["mine".to_string()])
    );
}

#[test]
fn only_the_bundled_one_is_suggested() {
    // 用户装的：只列出来，不替用户选
    let e = Env::new();
    e.enable(maker("m1"));
    e.enable(maker("m2"));
    e.install(runs(1, json!({})));
    let n = e.permissions("w").needs.remove(0);
    assert_eq!(n.state, NeedState::Choose);
    assert_eq!(n.offer.unwrap().app, HELPER);
    assert!(n.by.is_none() && n.candidates.len() == 2);
    // 选用过别的，停用着也不换成附带的
    select(&e, DOCX, "m1");
    e.run(Command::Disable { app: "m1".into() });
    assert_eq!(offer(&e), None);
    assert_eq!(e.app("w").next_step, Some(NextStep::ChooseProvider));

    // 同一个 ID，内容不是附带的那份
    let e = Env::new();
    let mut other = sample(HELPER);
    other.manifest.description = "改过".into();
    e.install(other);
    e.install(runs(1, json!({})));
    assert_eq!(offer(&e), None);

    // 被系统暂停的，要用户先看过原因
    let e = Env::new();
    e.enable(sample(HELPER));
    e.sys().core().pause(HELPER, "写得太多", 0).unwrap();
    e.install(runs(1, json!({})));
    assert_eq!(offer(&e), None);
}

#[test]
fn others_that_will_use_it_too_are_named() {
    let e = Env::new();
    let mut p = runs(1, json!({}));
    p.manifest.id = "z".into();
    p.manifest.name = "另一个".into();
    e.enable(sample(HELPER));
    e.enable(p);
    uninstall(&e, HELPER, false);
    e.install(shows());
    assert_eq!(offer(&e).unwrap().affected, ["另一个"]);
    together(&e);
    assert_ne!(says(&e.trigger("z")), "");
}

#[test]
fn what_cannot_be_enabled_leaves_nothing() {
    // 已有的数据让新版本画不出界面：旧的照用
    let e = Env::new();
    let keep = actor("await state.set({ key: 'a', value: 1 });");
    e.enable(package(
        "w",
        1,
        json!({"permissions": {"state": true}}),
        &keep,
    ));
    e.trigger("w");
    let bad = VIEW.replace(
        "return { type",
        "if ((await state.list({})).items.length) throw new Error('坏了'); return { type",
    );
    let mut p = ui_package("w", json!({DOCX: true, "state": true}), &bad);
    p.manifest.version = 2;
    e.install(own(p));
    let c = command(&seen(&e));
    assert_eq!(e.fail(c).code, CommandErrorCode::CannotDraw);
    assert_eq!((installed(&e), chosen(&e).len()), (vec!["w".into()], 0));
    assert_eq!(e.app("w").active.unwrap().version, 1);
    // 设置没有填
    let e = Env::new();
    let m = json!({"permissions": {DOCX: true}, "settings": {"a": {"title": "甲", "type": "text", "required": true}}});
    e.install(own(package("w", 1, m, &actor(READ))));
    assert_eq!(e.app("w").next_step, Some(NextStep::FillSettings));
    assert_eq!(e.fail(command(&seen(&e))).code, CommandErrorCode::NotReady);
    assert_eq!(installed(&e), ["w"]);
}

#[test]
fn a_crash_in_the_middle_leaves_nothing_or_everything() {
    for p in [shows(), runs(1, json!({}))] {
        for point in ["together_helpers", "together"] {
            let root = tempfile::tempdir().unwrap();
            Env::with(|o| *o = options(root.path())).install(p.clone());
            crash(root.path(), point);
            let e = reopened(root.path());
            assert_eq!((installed(&e), chosen(&e).len()), (vec!["w".into()], 0));
            assert!(e.app("w").active.is_none());
            assert!(e.records(RecordType::RunStart).is_empty());
            // 再来一次就好
            together(&e);
            assert!(enabled(&e, HELPER));
        }
    }
}

/// 要用几个附带的，一次都装好。
#[test]
fn several_helpers_come_together() {
    let e = Env::new();
    let read = "const a = await request('docx.text@1', { file: 'AAAA' });
        const b = await request('pdf.text@1', { file: 'AAAA' });
        return `${a.problem}；${b.problem}`;";
    let m = json!({"permissions": {DOCX: true, "pdf.text@1": true}});
    e.install(own(with(package("w", 1, m, &actor(read)), &[])));
    let done = together(&e);
    assert_eq!(done.helpers, ["Word 读取", "PDF 读取"]);
    assert!(enabled(&e, HELPER) && enabled(&e, "pdf-reader"));
    let plan = e.preview("w");
    assert_eq!(plan.error, None);
    e.confirm(plan.id);
    let ran = e.trigger("w");
    let said = says(&ran);
    assert!(
        said.contains("不是 Word 文件") && said.contains("不是 PDF 文件"),
        "{said}"
    );
}
