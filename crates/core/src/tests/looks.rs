//! wishledger 自己的外观：换上、试用、自动换回、恢复、删除说过的话。

use super::models::Fake;
use super::*;
use crate::looks::{Look, LookFrom, LookInfo, Mode, Section, TRY_TIME, wish::LookWish};

fn done(r: Response) -> LookInfo {
    match r {
        Response::Look(i) => *i,
        r => panic!("{r:?}"),
    }
}

impl Env {
    pub fn look(&self) -> LookInfo {
        done(self.run(Command::Look {}))
    }
    fn use_look(&self, look: Look, saved: Option<i64>) -> LookInfo {
        let look = Box::new(look);
        done(self.run(Command::UseLook { look, saved }))
    }
    fn later(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

fn big(n: u8) -> Look {
    Look {
        font_size: n,
        ..Look::default()
    }
}

#[test]
fn a_look_goes_back_unless_kept() {
    let mut e = Env::new();
    assert!(e.look().is_default && e.look().saved.is_empty());

    let i = e.use_look(big(18), None);
    let t = i.now.trying.unwrap();
    assert_eq!((i.now.look.font_size, t.left_ms), (18, TRY_TIME));
    assert_eq!(i.saved[0].changes, ["字号：15 → 18"]);
    assert!(i.saved[0].current);
    // 没点保留：到时间换回去，还能再换上
    e.later(TRY_TIME - 1);
    assert_eq!(e.look().now.look.font_size, 18);
    e.later(1);
    e.sys().tick().unwrap();
    assert_eq!(e.records(RecordType::Look).len(), 1);
    let i = e.look();
    assert!(i.is_default && i.now.trying.is_none() && !i.saved[0].current);
    assert_eq!(
        e.fail(Command::KeepLook { id: t.id }).code,
        CommandErrorCode::Stale
    );

    let i = e.use_look(big(18), Some(t.id));
    assert_eq!((i.saved.len(), i.now.trying.unwrap().id), (1, t.id));
    let i = done(e.run(Command::KeepLook { id: t.id }));
    assert!(i.now.trying.is_none());
    e.later(TRY_TIME * 10);
    e.restart();
    assert_eq!(e.look().now.look, big(18));

    // 接着换几次：换回的总是上一次保留的
    e.use_look(big(20), None);
    let i = e.use_look(big(22), None);
    let id = i.now.trying.unwrap().id;
    let i = done(e.run(Command::BackLook { id }));
    assert_eq!((i.now.look.font_size, i.saved.len()), (18, 3));
    // 试用时退出了，过了时间再打开也一样；时间往回调了也不会一直等
    e.use_look(big(20), None);
    e.restart();
    e.later(-5000);
    assert_eq!(e.look().now.look.font_size, 18);
}

/// 每秒的检查、页面的查询在排队时，刚开始的试用不能被当成到时间了。
#[test]
fn a_look_just_put_on_outlives_checks_that_were_waiting() {
    let checks: [fn(&Core); 2] = [
        |c| c.settle_look().unwrap(),
        |c| drop(c.look_now().unwrap()),
    ];
    for check in checks {
        let e = Env::new();
        let id = e.use_look(big(18), None).now.trying.unwrap().id;
        let begin = |tx: &rusqlite::Transaction, now: i64| {
            let sql =
                "UPDATE config SET value = json_set(value, '$.trying[1]', ?1) WHERE key = 'look'";
            assert_eq!(tx.execute(sql, [now]).unwrap(), 1);
        };
        e.queued(1000, begin, check);
        let t = e.look().now.trying.unwrap();
        assert_eq!((t.id, t.left_ms), (id, TRY_TIME));
        assert!(e.records(RecordType::Look).is_empty());
    }
}

#[test]
fn default_always_comes_back() {
    let e = Env::new();
    let id = e.use_look(big(22), None).now.trying.unwrap().id;
    e.run(Command::KeepLook { id });
    e.use_look(big(21), None);
    let i = done(e.run(Command::ResetLook {}));
    assert!(i.is_default && i.now.trying.is_none());
    assert_eq!(i.saved.len(), 2, "以前的还在");

    // 存着的坏了：当成默认的
    e.run(Command::UseLook {
        look: Box::new(big(22)),
        saved: None,
    });
    let break_it = |sql: &str| {
        let r = e.sys().core().store.tx(|tx| tx.execute(sql, []));
        assert!(r.unwrap() > 0);
    };
    break_it("UPDATE looks SET body = json_set(body, '$.look.font_size', 200)");
    assert!(e.look().is_default);
    break_it("UPDATE looks SET body = '{'");
    assert!(e.look().is_default && e.look().saved.is_empty());
    break_it("UPDATE config SET value = '[1' WHERE key = 'look'");
    assert!(e.look().is_default);
    assert!(done(e.run(Command::ResetLook {})).is_default);
}

#[test]
fn only_known_options_are_taken() {
    let e = Env::new();
    for bad in [
        json!({"css": "body{display:none}"}),
        json!({"accent": "url(http://a.example.com)"}),
        json!({"accent": "red"}),
        json!({"mode": "blue"}),
        json!({"font_size": -1}),
        json!({"sections": ["approvals"]}),
        json!({"background": "#fff\";}"}),
    ] {
        assert!(
            serde_json::from_value::<Look>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    let look = |v: Value| Box::new(serde_json::from_value::<Look>(v).unwrap());
    for bad in [
        json!({"font_size": 8}),
        json!({"font_size": 40}),
        json!({"radius": 29}),
        json!({"columns": 5}),
        json!({"sections": ["ask"]}),
        json!({"sections": ["all", "all"]}),
        json!({"nav": ["apps", "wish", "me"]}),
        json!({"nav": ["apps", "wish", "me", "me"]}),
        json!({"pinned": ["../x"]}),
        json!({"glow": ["#000000", "#000001", "#000002", "#000003"]}),
    ] {
        let look = look(bad.clone());
        for c in [
            Command::PreviewLook { look: look.clone() },
            Command::UseLook { look, saved: None },
        ] {
            assert_eq!(e.fail(c).code, CommandErrorCode::Invalid, "{bad}");
        }
    }
    assert!(e.look().saved.is_empty());
    // 应用和 agent 没有这种能力
    let all = crate::capability::CAPABILITIES;
    assert!(all.iter().all(|c| !c.name.starts_with("look")));
}

#[test]
fn previewing_changes_nothing() {
    let e = Env::new();
    let look: Look =
        serde_json::from_value(json!({"mode": "dark", "accent": "#101010", "pinned": ["nope"]}))
            .unwrap();
    let before = e.sys().last_record().unwrap();
    let look = Box::new(look);
    let Response::LookPreview(p) = e.run(Command::PreviewLook { look }) else {
        panic!()
    };
    assert_eq!(p.look.mode, Mode::Dark);
    assert!(p.look.pinned.is_empty(), "没装的不固定");
    assert_eq!(p.paint.adjusted.len(), 1);
    assert_eq!(
        p.changes,
        ["深浅：跟随系统 → 深色", "主题色：默认 → #101010"]
    );
    assert_eq!(e.sys().last_record().unwrap(), before);
    assert!(e.look().is_default);
}

#[test]
fn old_ones_go_but_not_the_one_in_use() {
    let e = Env::new();
    let id = e.use_look(big(22), None).now.trying.unwrap().id;
    e.run(Command::KeepLook { id });
    for i in 0..40u8 {
        e.later(1000);
        let look = Look {
            radius: i % 29,
            columns: i / 29,
            ..Look::default()
        };
        e.use_look(look, None);
    }
    let i = e.look();
    assert_eq!(i.saved.len(), 31);
    assert!(i.saved.iter().any(|s| s.id == id));
    let trying = i.now.trying.unwrap().id;
    let i = done(e.run(Command::BackLook { id: trying }));
    assert_eq!(i.now.look, big(22));
}

#[test]
fn presets_keep_what_they_do_not_change() {
    let e = Env::new();
    e.enable(package("todo", 1, json!({}), &actor("")));
    let mine = Look {
        pinned: vec!["todo".into()],
        large: vec!["todo".into()],
        sections: vec![Section::Pinned, Section::All],
        ..Look::default()
    };
    let id = e.use_look(mine, None).now.trying.unwrap().id;
    let i = done(e.run(Command::KeepLook { id }));
    let warm = &i.presets[0];
    assert_eq!(warm.look.pinned, ["todo"]);
    let i = e.use_look(warm.look.clone(), None);
    assert_eq!(i.saved[0].from, LookFrom::Preset(warm.title.clone()));

    // 卸载了就不再固定，以前的里面也去掉
    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: "todo".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "todo".into(),
        digest: c.digest,
        contents: false,
    });
    let i = e.look();
    assert_eq!(i.saved.len(), 2);
    for l in i.saved.iter().map(|s| &s.look).chain([&i.now.look]) {
        assert!(l.pinned.is_empty() && l.large.is_empty());
    }
}

/// 整理首页不算换外观：换来换去、恢复默认时，固定的都在。
#[test]
fn pinned_apps_stay_when_the_look_changes() {
    let e = Env::new();
    for app in ["aa", "bb"] {
        e.enable(package(app, 1, json!({}), &actor("")));
    }
    let pin = |all: &[&str]| {
        let pinned = all.iter().map(|a| a.to_string()).collect();
        match e.run(Command::PinApps { pinned }) {
            Response::LookNow(l) => l.look.pinned,
            r => panic!("{r:?}"),
        }
    };
    assert_eq!(pin(&["bb", "nope", "aa"]), ["bb", "aa"]);
    assert!(e.look().is_default && e.look().now.choose);
    let look = Look {
        font_size: 18,
        ..e.look().now.look
    };
    let i = e.use_look(look, None);
    assert_eq!(i.saved[0].changes, ["字号：15 → 18"]);
    pin(&["aa"]);
    let id = e.look().now.trying.unwrap().id;
    let i = done(e.run(Command::BackLook { id }));
    assert_eq!((i.now.look.pinned, i.is_default), (vec!["aa".into()], true));
    let i = e.use_look(i.saved[0].look.clone(), Some(id));
    assert_eq!((i.now.look.font_size, i.saved.len()), (18, 1));
    let i = done(e.run(Command::ResetLook {}));
    assert_eq!((i.now.look.pinned, i.is_default), (vec!["aa".into()], true));

    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: "aa".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "aa".into(),
        digest: c.digest,
        contents: false,
    });
    assert!(e.look().now.look.pinned.is_empty());
}

fn wish(e: &Env, text: &str, from: Option<Look>) -> CommandResult<LookWish> {
    let to = e.look().wish.to.unwrap_or_default();
    let (text, from) = (text.to_string(), from.map(Box::new));
    match e.sys().execute(Command::WishLook { text, to, from })? {
        Response::LookWish(w) => Ok(*w),
        r => panic!("{r:?}"),
    }
}

#[test]
fn a_wish_only_offers_a_look() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(package(
        "secret-id",
        1,
        json!({"name": "记账本", "description": "说明不发"}),
        &actor(""),
    ));
    let i = e.look();
    assert!(i.wish.text.contains("应用的名称") && !i.wish.working);

    f.says(
        &json!({"change": {"font_size": 18, "accent": "#ffee00", "pinned": [1], "radius": 90},
            "message": "字大了", "cannot": "加不了图片"})
        .to_string(),
    );
    let w = wish(&e, "字大一点，主题黄色，记账放前面，加张图", None).unwrap();
    let look = w.look.clone().unwrap();
    assert_eq!(look.pinned, ["secret-id"]);
    assert_eq!(
        w.changes,
        [
            "主题色：默认 → #ffee00",
            "字号：15 → 18",
            "固定的应用：按最近用过的 → 记账本"
        ]
    );
    assert_eq!(w.ignored, ["圆角要在 0 到 28 之间"]);
    assert_eq!(w.cannot.as_deref(), Some("加不了图片"));
    assert!((w.cost.as_ref().unwrap().amount - 0.01).abs() < 1e-9);
    let sent = f.asked().last().unwrap().body.to_string();
    assert!(sent.contains("记账本") && sent.contains("字大一点"));
    for not_sent in ["secret-id", "说明不发"] {
        assert!(!sent.contains(not_sent), "{not_sent}");
    }

    // 没有换上，存着一份，刷新了页面也找得回
    let i = e.look();
    assert!(i.is_default && i.now.trying.is_none());
    let s = &i.saved[0];
    assert_eq!((s.id, s.used, s.from.clone()), (w.id, None, LookFrom::Wish));
    assert_eq!(
        s.text.as_deref(),
        Some("字大一点，主题黄色，记账放前面，加张图")
    );

    // 接着改：在预览的那份上改，不是现在用的
    f.says(&json!({"change": {"font_size": 20}, "message": "", "cannot": ""}).to_string());
    let more = wish(&e, "再大一点", Some(look.clone())).unwrap();
    assert_eq!(more.changes, ["字号：18 → 20"]);
    assert_eq!(more.look.unwrap().accent, look.accent);

    // 都做不到、没按格式回答的，什么也不存
    f.says(&json!({"change": {}, "message": "", "cannot": "换不了字体"}).to_string());
    let w = wish(&e, "换成楷体", None).unwrap();
    assert!(w.look.is_none() && w.changes.is_empty() && w.error.is_none());
    f.says("好的，已经改好了");
    let w = wish(&e, "换成楷体", None).unwrap();
    assert!(w.error.unwrap().contains("格式") && w.cost.is_some());
    assert_eq!(e.look().saved.len(), 2);
}

#[test]
fn a_wish_can_be_cancelled_and_needs_a_model() {
    let (f, e) = (Fake::new(), Env::new());
    e.run(Command::SetLlmConfig {
        what: crate::llm::LlmUse::Wish,
        config: Some(crate::llm::LlmConfig {
            command: vec!["no-such-program".into()],
        }),
    });
    let w = wish(&e, "暖一点", None).unwrap();
    assert!(w.error.unwrap().contains("外部命令"));
    let config = f.add(&e);
    e.run(Command::SetModelUse {
        what: "wish".into(),
        config: Some(config),
    });
    // 看到的是发给谁，换了就不发
    let x = e.fail(Command::WishLook {
        text: "暖一点".into(),
        to: "other.example.com".into(),
        from: None,
    });
    assert_eq!(x.code, CommandErrorCode::Stale);
    assert!(f.asked().is_empty());

    f.delay.store(5000, Ordering::SeqCst);
    f.says("{}");
    std::thread::scope(|s| {
        let t = s.spawn(|| wish(&e, "暖一点", None));
        while f.asked().is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(e.look().wish.working);
        let x = wish(&e, "冷一点", None).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::NotReady);
        e.run(Command::CancelLookWish {});
        let w = t.join().unwrap().unwrap();
        assert_eq!(w.error.as_deref(), Some("你取消了"));
    });
    assert!(!e.look().wish.working && e.look().saved.is_empty());
}

#[test]
fn choosing_is_offered_once() {
    let e = Env::new();
    assert!(e.look().now.choose);
    e.run(Command::ResetLook {});
    assert!(!e.look().now.choose, "跳过了就不再问");
    let e = Env::new();
    e.use_look(big(18), None);
    e.later(TRY_TIME);
    assert!(!e.look().now.choose);
}

#[test]
fn an_app_can_have_its_own() {
    let e = Env::new();
    let p = |v| package("aa", v, json!({}), &actor(""));
    e.enable(p(1));
    let set = |own: Value| Command::SetAppLook {
        app: "aa".into(),
        look: serde_json::from_value(own).unwrap(),
    };
    assert_eq!(
        e.fail(set(json!({"font_size": 99}))).code,
        CommandErrorCode::Invalid
    );
    let Response::LookNow(l) = e.run(set(json!({"accent": "#aa3300", "font_size": 20}))) else {
        panic!()
    };
    assert_eq!((l.look.font_size, l.apps["aa"].look.font_size), (15, 20));
    // 没调的跟着整体变；更新了应用还在
    let whole = Look {
        radius: 4,
        ..Look::default()
    };
    e.use_look(whole, None);
    e.install(p(2));
    e.finish_pending("aa");
    let a = &e.look().now.apps["aa"];
    assert_eq!((a.look.radius, a.look.font_size), (4, 20));
    assert!(a.paint.light.accent.is_some());
    e.run(set(json!({})));
    assert!(e.look().now.apps.is_empty());

    e.run(set(json!({"density": "roomy"})));
    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: "aa".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "aa".into(),
        digest: c.digest,
        contents: false,
    });
    e.enable(p(1));
    assert!(e.look().now.apps.is_empty(), "以后装的同名应用不继承");
}
