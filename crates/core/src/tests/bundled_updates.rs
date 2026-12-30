//! 附带的应用有新版：什么时候说、装上后什么不变。

use super::{uninstall::uninstall, *};
use crate::bundled_updates::BundledUpdate;

const APP: &str = "quick-notes";

/// 以前真的发布过的一版，照原样留在 `tests/old-apps/`。
pub(super) fn old() -> Package {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/old-apps/quick-notes");
    Package::read_dir(&dir).unwrap()
}

/// 选好文件夹再启用。
pub(super) fn enable_with_folder(e: &Env, p: Package) {
    e.install(p);
    fs::create_dir_all(e.root.path().join("home/笔记")).unwrap();
    e.run(Command::SetSettings {
        app: APP.into(),
        values: [("folder".to_string(), "~/笔记".to_string())].into(),
    });
    e.finish_pending(APP);
}

fn update() -> Command {
    Command::UpdateBundled { app: APP.into() }
}
fn offered(e: &Env) -> Option<BundledUpdate> {
    e.app(APP).bundled_update
}

#[test]
fn a_newer_bundled_version_waits_for_the_user() {
    let e = Env::new();
    enable_with_folder(&e, old());
    // 两份都写着版本 1，内容不同：往后排
    let new = BundledUpdate {
        version: 2,
        changed: false,
        remind: true,
    };
    assert_eq!(offered(&e), Some(new.clone()));

    e.run(update());
    let a = e.app(APP);
    let active = a.active.clone().unwrap();
    assert_eq!(active.version, 1, "点了更新，也要看过、同意才换");
    let pending = a.pending.unwrap();
    assert_eq!(pending.version, 2);
    assert_eq!(pending.settings, active.settings);
    assert_eq!(a.bundled_update, None, "已经在等启用了");
    assert_eq!(e.fail(update()).code, CommandErrorCode::NotReady);

    // 放弃了还能再更新，用装过的那一版
    e.run(Command::DiscardPending {
        app: APP.into(),
        version: Some(2),
    });
    assert_eq!(offered(&e), Some(new));
    e.run(update());
    e.finish_pending(APP);
    let a = e.app(APP);
    assert_eq!(a.active.unwrap().version, 2);
    assert_eq!(a.bundled_update, None);

    // 换回旧的：还能更新，但不在首页说
    e.run(Command::Rollback {
        app: APP.into(),
        version: 1,
    });
    assert_eq!(e.app(APP).active.unwrap().version, 1);
    let again = offered(&e).unwrap();
    assert!(!again.remind && again.version == 2, "{again:?}");
}

#[test]
fn a_muted_version_is_only_quiet() {
    let e = Env::new();
    enable_with_folder(&e, old());
    e.run(Command::MuteBundled { app: APP.into() });
    assert!(!offered(&e).unwrap().remind);
    // 卸载后重装，不记得以前说过不提醒
    uninstall(&e, APP, false);
    enable_with_folder(&e, old());
    assert!(offered(&e).unwrap().remind);
}

#[test]
fn other_apps_with_the_same_id_are_left_alone() {
    // 差一个字就不是附带的
    let e = Env::new();
    let mut p = old();
    p.sources.get_mut("main").unwrap().push_str("\n// 我的");
    enable_with_folder(&e, p.clone());
    assert_eq!(offered(&e), None);
    assert_eq!(e.fail(update()).code, CommandErrorCode::NotReady);
    assert_eq!(
        e.fail(Command::MuteBundled { app: APP.into() }).code,
        CommandErrorCode::NotReady
    );
    // 装着附带的，后来自己装了一份别的：不是许愿改的，也不算
    let e = Env::new();
    enable_with_folder(&e, old());
    p.manifest.version = 2;
    e.enable(p);
    assert_eq!(e.app(APP).active.unwrap().version, 2);
    assert_eq!(offered(&e), None);
    // 最新的不用更新
    let e = Env::new();
    enable_with_folder(&e, sample(APP));
    assert_eq!(offered(&e), None);
}
