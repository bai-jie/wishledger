//! 首页上常用的应用排在前面。

use super::*;
use crate::home::Home;

fn home(e: &Env, c: Command) -> Home {
    match e.run(c) {
        Response::Home(h) => h,
        r => panic!("{r:?}"),
    }
}

#[test]
fn used_apps_come_first() {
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

    // 不记账
    assert_eq!(e.sys().last_record().unwrap(), records);

    assert!(
        e.sys()
            .execute(Command::Opened {
                app: "没有".into()
            })
            .is_err()
    );
}
