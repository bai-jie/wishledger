//! 首页的固定和排序、外观。

use super::*;
use crate::home::{Home, HomeChange, Theme};

fn home(e: &Env, c: Command) -> Home {
    match e.run(c) {
        Response::Home(h) => h,
        r => panic!("{r:?}"),
    }
}

fn change(change: HomeChange) -> Command {
    Command::SetHome { change }
}

#[test]
fn used_apps_come_first_and_pinned_ones_stay_in_order() {
    let e = Env::new();
    for id in ["a", "b", "c"] {
        e.enable(package(id, 1, json!({}), &actor("return '';")));
    }
    let records = e.sys().last_record().unwrap();
    let open = |app: &str| home(&e, Command::Opened { app: app.into() });
    open("a");
    open("a");
    open("a");
    assert_eq!(open("b").used, ["a", "b"]);
    // 三周没有打开 a，刚打开过 b
    e.clock.fetch_add(21 * 86_400_000, Ordering::SeqCst);
    assert_eq!(open("b").used, ["b", "a"]);

    let h = home(
        &e,
        change(HomeChange {
            pinned: Some(vec!["c".into(), "a".into(), "c".into()]),
            ..Default::default()
        }),
    );
    assert_eq!(h.pinned, ["c", "a"]);
    // 只改写了的
    let h = home(
        &e,
        change(HomeChange {
            theme: Some(Theme::Dark),
            ..Default::default()
        }),
    );
    assert_eq!((h.pinned.len(), h.theme), (2, Theme::Dark));
    assert_eq!(home(&e, Command::Home {}), h);
    // 不记账
    assert_eq!(e.sys().last_record().unwrap(), records);

    let unknown = HomeChange {
        pinned: Some(vec!["没有".into()]),
        ..Default::default()
    };
    assert!(e.sys().execute(change(unknown)).is_err());
    assert!(
        e.sys()
            .execute(Command::Opened {
                app: "没有".into()
            })
            .is_err()
    );
}

/// 卸载固定了的应用：别的仍固定着，首页照样读得出来。
#[test]
fn uninstalling_a_pinned_app_leaves_the_others_pinned() {
    let e = Env::new();
    for id in ["a", "b", "c"] {
        e.enable(package(id, 1, json!({}), &actor("return '';")));
    }
    let pinned = Some(vec!["c".into(), "a".into(), "b".into()]);
    e.run(change(HomeChange {
        pinned,
        ..Default::default()
    }));
    for (gone, left) in [("a", vec!["c", "b"]), ("c", vec!["b"]), ("b", vec![])] {
        let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: gone.into() })
        else {
            panic!()
        };
        e.run(Command::Uninstall {
            app: c.app,
            digest: c.digest,
            contents: false,
        });
        assert_eq!(home(&e, Command::Home {}).pinned, left);
    }
}
