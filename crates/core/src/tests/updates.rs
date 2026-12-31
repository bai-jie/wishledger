//! 检查更新：问的是测试里本机的假网站。

use std::time::Instant;

use super::*;
use crate::updates::{About, Channel, Updates};

const NOW: &str = "dev-2026-12-29-071205-60f1008";
const NEW: &str = "dev-2026-12-30-010000-aaaaaaa";
const LIST: &str = "/repos/someone/something/releases";

fn env(s: &Site) -> Env {
    let api = format!("http://{}", s.addr);
    Env::with(|o| {
        o.updates = Some(Channel {
            build: NOW.into(),
            repo: "someone/something".into(),
            api,
            installed: Some("deb"),
        });
    })
}
fn about(e: &Env, c: Command) -> Updates {
    match e.run(c) {
        Response::About(About { updates, .. }) => updates.unwrap(),
        r => panic!("{r:?}"),
    }
}
fn says(s: &Site, body: impl Into<String>) {
    s.pages.lock().unwrap().insert(LIST.into(), body.into());
}

#[test]
fn asks_only_when_told_and_keeps_what_it_saw() {
    let s = site();
    let e = env(&s);
    says(&s, html(&json!([{"tag_name": NEW}]).to_string()));
    let u = about(&e, Command::About {});
    assert!(u.checked.is_none() && u.newer.is_empty() && !u.daily);
    e.sys().tick().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(s.hits.lock().unwrap().is_empty(), "没有打开就不联网");

    let u = about(&e, Command::CheckUpdates {});
    assert_eq!((u.checked, u.newer.len()), (Some(T0), 1));
    assert_eq!(
        u.newer[0].page,
        format!("https://github.com/someone/something/releases/tag/{NEW}")
    );
    let sent = s.raw.lock().unwrap()[0].to_lowercase();
    assert!(sent.contains("user-agent: wishledger\r\n"), "{sent}");
    assert!(!sent.contains("60f1008") && !sent.contains(env!("CARGO_PKG_VERSION")));

    // 没有看成：说原因，以前看到的还在
    let limited = "HTTP/1.1 403 x\r\nx-ratelimit-remaining: 0\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
    let huge = html(&"x".repeat(3 << 20));
    let away = redirect("https://example.com/");
    for (body, why) in [
        (limited, "太多"),
        ("close", "连"),
        (&*huge, "太大"),
        (&*html("<html>"), "看不懂"),
        (&*away, "换了"),
    ] {
        says(&s, body);
        let u = about(&e, Command::CheckUpdates {});
        let failed = u.failed.unwrap();
        assert!(failed.contains(why), "{failed}");
        assert_eq!((u.checked, u.newer.len()), (Some(T0), 1));
    }
}

/// 知道是用哪种包装的，就只给那一种；网址是自己拼的，不用回答里的。
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn offers_the_package_it_was_installed_from() {
    let s = site();
    let e = env(&s);
    let deb = format!("wishledger_0.2.0-{NEW}_amd64.deb");
    let tar = format!("wishledger-0.2.0-{NEW}-linux-amd64.tar.gz");
    let asset =
        |name: &str| json!({"name": name, "browser_download_url": "https://evil.example/x"});
    let list = |all: Vec<serde_json::Value>| json!([{"tag_name": NEW, "assets": all}]).to_string();
    says(&s, html(&list(vec![asset(&tar), asset(&deb)])));
    let u = about(&e, Command::CheckUpdates {});
    let [p] = &u.newer[0].packages[..] else {
        panic!("{u:?}")
    };
    assert_eq!((&*p.kind, &*p.number, &p.file), ("deb", "0.2.0", &deb));
    assert_eq!(
        p.url,
        format!("https://github.com/someone/something/releases/download/{NEW}/{deb}")
    );
    // 这一版只有另一种：照实说没有
    says(&s, html(&list(vec![asset(&tar)])));
    let u = about(&e, Command::CheckUpdates {});
    assert!(u.newer[0].packages.is_empty());
}

#[test]
fn once_a_day_when_switched_on() {
    let s = site();
    let e = env(&s);
    says(&s, html("[]"));
    assert!(about(&e, Command::SetDailyUpdates { on: true }).daily);
    let hits = || s.hits.lock().unwrap().len();
    let wait = |n| {
        let until = Instant::now() + Duration::from_secs(10);
        while (hits() < n || about(&e, Command::About {}).checked.is_none())
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hits(), n);
    };
    e.sys().tick().unwrap();
    wait(1);
    for hours in [2, 23] {
        e.clock.store(T0 + hours * 3_600_000, Ordering::SeqCst);
        e.sys().tick().unwrap();
    }
    wait(1);
    e.clock.store(T0 + 25 * 3_600_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    wait(2);
    assert!(!about(&e, Command::SetDailyUpdates { on: false }).daily);
    e.clock.store(T0 + 60 * 3_600_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    wait(2);
}

#[test]
fn a_build_of_ones_own_does_not_look() {
    let e = Env::with(|o| o.updates = None);
    let Response::About(a) = e.run(Command::About {}) else {
        panic!()
    };
    assert!(a.updates.is_none());
    for c in [
        Command::CheckUpdates {},
        Command::SetDailyUpdates { on: true },
    ] {
        assert!(e.fail(c).message.contains("自己编译"));
    }
}
