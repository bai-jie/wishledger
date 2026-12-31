//! 别的应用请求它提交的：“以后都允许”按由谁请求分开给、分开数、分开收回，编号也认是谁给的。

use super::*;
use crate::{
    approver::{Requester, Rule},
    sends::Lasts,
    switches::{PermissionEntry, Through},
};

pub(in crate::tests) const SAY: &str = "relay.say@1";

/// 应别的应用的请求提交一条；手动运行时提交自己的一条。`more` 盖过清单里的。
fn relay(version: u32, more: Value) -> Package {
    let mut m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"]},
        "provides": {"relay.say": {"actor": "main", "description": "代发", "request": {"type": "object"}, "reply": {}}}});
    let all = m.as_object_mut().unwrap();
    all.extend(more.as_object().unwrap().clone());
    let body = "const send = async (text: string, once?: string) => {
            try { return (await net.send({ url: 'http://a.example.com/hook', method: 'POST', text, ...(once ? { once } : {}) })).result; }
            catch (e: any) { return e.code; } };
        const a = message.args as any;
        if (message.kind === 'request') return await send(a.text, a.own ? 'own' : a.once);
        if ((message as any).source === 'manual/main') return await send('自己的');";
    package("relay", version, m, &actor(body))
}

/// 手动运行时，依次请求 `what` 做这些。
fn asker(id: &str, what: &str, all: Value) -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {what: true}});
    let body = format!(
        "const out: string[] = [];
        for (const a of {all}) out.push(String(await request('{what}', a)));
        return out.join(' ');"
    );
    package(id, 1, m, &actor(&only_by_hand(&body)))
}

/// 把请求原样转交给 `relay`；手动运行时自己也请求一次。
fn mid() -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"relay.say": true},
        "provides": {"mid.say": {"actor": "main", "description": "转交", "request": {"type": "object"}, "reply": {}}}});
    let body = "if (message.kind === 'request') return await request('relay.say@1', message.args as any);
        if ((message as any).source === 'manual/main') return await request('relay.say@1', { text: '中间的', once: '1' });";
    package("mid", 1, m, &actor(body))
}

pub(in crate::tests) fn ready(more: Value) -> (Site, Env) {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    e.enable(relay(1, more));
    for id in ["one", "two"] {
        e.enable(asker(id, "relay.say", json!([{"text": id}])));
    }
    (s, e)
}

/// 触发，依次照 `ways` 批准，后面的都拒绝；返回说了什么、问了几次。
pub(in crate::tests) fn go(e: &Env, app: &str, ways: &[(bool, Option<Always>)]) -> (String, usize) {
    let (d, asked) = run_and_agree(e, app, ways);
    (says(&d).into(), asked.len())
}

/// 只问了一次，拒绝了；返回那张卡。
fn asks(e: &Env, app: &str) -> PendingApproval {
    let (d, mut asked) = run_and_agree(e, app, &[]);
    assert_eq!((says(&d), asked.len()), ("denied", 1));
    asked.remove(0)
}

pub(in crate::tests) fn by(all: &[(&str, &str)]) -> Vec<Requester> {
    let one = |(id, capability): &(&str, &str)| Requester::App {
        id: (*id).into(),
        capability: (*capability).into(),
    };
    all.iter().map(one).collect()
}

fn entry(e: &Env, app: &str, key: &str) -> PermissionEntry {
    let items = e.permissions(app).items;
    items.into_iter().find(|i| i.key == key).unwrap()
}

fn through(e: &Env, app: &str, key: &str) -> Vec<Through> {
    entry(e, app, key).through
}

pub(in crate::tests) fn set(by: &[Requester], to: Option<Always>) -> Command {
    Command::SetThrough {
        app: "relay".into(),
        of: KEY.into(),
        by: by.to_vec(),
        to,
    }
}

/// 存着的、为别的应用选的。
fn rules(e: &Env) -> Vec<Rule> {
    match e.run(Command::Rules {}) {
        Response::Rules(all) => (all.into_iter().map(|r| r.rule))
            .filter(|r| !r.by.is_empty())
            .collect(),
        r => panic!("{r:?}"),
    }
}

/// 只管那个应用请求的：另一个应用请求的、它自己要提交的仍然问，次数各数各的。
#[test]
fn it_is_only_for_the_app_that_was_seen() {
    let (_s, e) = ready(json!({}));
    let (d, asked) = run_and_agree(&e, "one", &[always(Some(2))]);
    assert_eq!((says(&d), asked.len()), ("sent", 1));
    let offer = asked[0].send.as_ref().unwrap();
    assert!(offer.always && offer.again.is_none());
    assert_eq!(
        offer.notes[0],
        "以后应用“one”（one）请求它往这里提交的内容，不会先给你看，发出去的收不回。"
    );
    for _ in 0..2 {
        assert_eq!(go(&e, "one", &[]), ("sent".into(), 0));
    }
    let last = e.records(RecordType::Decision).pop().unwrap().body;
    assert_eq!(last["basis"]["kind"], "through", "{last}");
    let p = asks(&e, "one");
    assert!(
        p.basis.contains("应 one 的请求自动提交 2 次"),
        "{}",
        p.basis
    );
    assert!(p.send.unwrap().again.unwrap().contains("到了你定的上限"));

    for id in ["two", "relay"] {
        assert_eq!(asks(&e, id).send.unwrap().again, None);
    }
    assert_eq!(entry(&e, "relay", KEY).choice, Choice::Ask);
    assert_eq!(auto(&e, "relay").used, 0);
    // 两边的权限里都看得到
    let [t] = &through(&e, "relay", KEY)[..] else {
        panic!()
    };
    assert_eq!((&*t.app, &t.by), ("relay", &by(&[("one", SAY)])));
    assert_eq!(
        (&t.who[..], &t.sites[..]),
        (&["one".into()][..], &["a.example.com".into()][..])
    );
    assert_eq!(
        (t.auto.terms.per_day.most, t.auto.used, &t.ended),
        (Some(2), 2, &None)
    );
    assert_eq!(through(&e, "one", SAY), std::slice::from_ref(t));
    assert!(through(&e, "two", SAY).is_empty());

    // 它自己的“允许”只管它自己的
    choose(&e, "relay", KEY, Choice::Allow);
    assert_eq!(go(&e, "relay", &[]), ("sent".into(), 0));
    assert_eq!(auto(&e, "relay").used, 1);
    let p = asks(&e, "two");
    assert!(p.basis.contains("你允许的是它自己要提交的"), "{}", p.basis);
    assert!(p.send.unwrap().again.unwrap().contains("它自己要提交的"));
    assert_eq!(through(&e, "relay", KEY).len(), 1);
    let p = asks(&e, "one");
    assert!(
        p.basis.contains("应 one 的请求"),
        "说专为它选过的：{}",
        p.basis
    );
}

/// 同一个应用用另一种能力请求它，是另一串。
#[test]
fn another_capability_is_asked_again() {
    let one =
        json!({"actor": "main", "description": "代发", "request": {"type": "object"}, "reply": {}});
    let (_s, e) = ready(json!({"provides": {"relay.say": one, "relay.shout": one}}));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"relay.say": true, "relay.shout": true}});
    let body = "const say = await request('relay.say', { text: '说' });
        return `${say} ${await request('relay.shout', { text: '喊' })}`;";
    e.enable(package("both", 1, m, &actor(&only_by_hand(body))));
    assert_eq!(
        go(&e, "both", &[always(None), ONCE]),
        ("sent sent".into(), 2)
    );
    assert_eq!(go(&e, "both", &[]), ("sent denied".into(), 1));
    assert_eq!(rules(&e)[0].by, by(&[("both", SAY)]));
}

/// 没有界面、自己不运行的，没有“它自己要提交的”可以允许。
#[test]
fn nothing_of_its_own_to_allow() {
    let (_s, e) = ready(json!({"triggers": []}));
    let i = entry(&e, "relay", KEY);
    assert_eq!(i.choices, [Choice::Ask, Choice::Deny]);
    assert!(!i.auto.unwrap().alone);
    let x = e.fail(super::super::switches::change(
        "relay",
        KEY,
        Choice::Allow,
        i.seen,
    ));
    assert_eq!(x.code, CommandErrorCode::Invalid);
    assert_eq!(go(&e, "one", &[always(None)]), ("sent".into(), 1));
    assert_eq!(go(&e, "one", &[]), ("sent".into(), 0));
}

/// 在权限里能改次数和期限、能收回，不能给，也不能续上已经不算数的。
#[test]
fn it_can_be_changed_and_taken_back_but_not_given() {
    let (_s, e) = ready(json!({}));
    let one = by(&[("one", SAY)]);
    let code = |c| e.fail(c).code;
    for who in [&one[..], &[]] {
        assert_eq!(
            code(set(who, Some(every(None)))),
            CommandErrorCode::NotFound
        );
        assert_eq!(code(set(who, None)), CommandErrorCode::NotFound);
    }
    go(&e, "one", &[always(Some(1))]);
    let mut to = every(None);
    to.only_action = Some(true);
    assert_eq!(code(set(&one, Some(to))), CommandErrorCode::Invalid);
    assert_eq!(
        code(set(&one, Some(every(Some(0))))),
        CommandErrorCode::Invalid
    );
    to = every(None);
    to.lasts = Some(Lasts::Day);
    e.run(set(&one, Some(to)));
    for _ in 0..3 {
        assert_eq!(go(&e, "one", &[]), ("sent".into(), 0));
    }
    // 期限不写就照旧
    e.run(set(&one, Some(every(Some(50)))));
    let t = through(&e, "relay", KEY).remove(0);
    assert_eq!(t.auto.terms.per_day.most, Some(50));
    assert!(t.auto.terms.until.is_some());
    e.days_pass(1);
    let t = through(&e, "relay", KEY).remove(0);
    assert_eq!(
        (t.auto.expired, t.ended.as_deref()),
        (true, Some("期限到了"))
    );
    assert!(asks(&e, "one").basis.contains("期限到了"));
    assert_eq!(code(set(&one, Some(every(None)))), CommandErrorCode::Stale);
    // 批准时能再给一次
    assert_eq!(go(&e, "one", &[always(None)]), ("sent".into(), 1));
    assert_eq!(go(&e, "one", &[]), ("sent".into(), 0));
    assert_eq!(rules(&e).len(), 1);
    e.run(set(&one, None));
    assert!(rules(&e).is_empty());
    asks(&e, "one");
    assert_eq!(code(set(&one, None)), CommandErrorCode::NotFound);
}

/// 只能操作这一台的设备：能让应用运行，用得到你已经同意的，自己给不了、改不了、也收不回。
#[test]
fn a_device_that_only_operates_cannot_allow_more() {
    use crate::devices::{
        DeviceKey,
        DeviceRights::{Approve, Operate},
    };
    let (s, e) = ready(json!({}));
    let (phone, laptop) = (devices::PHONE, DeviceKey([0xb2; 32]));
    for (key, name, rights) in [(phone, "手机", Operate), (laptop, "电脑", Approve)] {
        e.sys()
            .core()
            .add_device(devices::new(key, name, rights))
            .unwrap();
    }
    let run = |app: &str| match e
        .sys()
        .execute_from(&phone, Command::Trigger { app: app.into() })
    {
        Ok(Response::Triggered(r)) => *r,
        r => panic!("{r:?}"),
    };
    let refused = |c: Command| {
        let x = e.sys().execute_from(&phone, c.clone()).unwrap_err();
        assert_eq!(x.code, CommandErrorCode::NotGranted, "{c:?}");
    };
    let one = by(&[("one", SAY)]);
    let allow = || {
        let seen = entry(&e, "relay", KEY).seen;
        refused(super::super::switches::change(
            "relay",
            KEY,
            Choice::Allow,
            seen,
        ));
        refused(set(&one, Some(every(None))));
        refused(set(&one, None));
    };
    allow();
    // 它让“one”运行，引起的提交照样来问；它自己怎么批准都不行
    std::thread::scope(|t| {
        let d = t.spawn(|| run("one"));
        let p = wait_pending(&e);
        for how in [ONCE, (true, None), always(None)] {
            refused(agree(&p, how));
        }
        assert_eq!((pending(&e)[0].id, hits(&s)), (p.id, 0));
        assert!(rules(&e).is_empty());
        e.run(agree(&p, always(Some(2))));
        assert_eq!(says(&d.join().unwrap()), "sent");
    });
    // 你同意过的，从它那里引起也不问；别的应用请求的不算在里面，次数一起数
    let before = rules(&e);
    allow();
    assert_eq!(rules(&e), before);
    assert_eq!(says(&run("one")), "sent");
    let (d, asked) = agree_during(&e, || run("two"), &[]);
    assert_eq!((says(&d), asked.len()), ("denied", 1));
    assert_eq!(says(&run("one")), "sent");
    let (d, asked) = agree_during(&e, || run("one"), &[]);
    assert_eq!((says(&d), asked.len()), ("denied", 1), "到了次数");
    assert_eq!(hits(&s), 3);
    // 能替这一台批准的可以改、可以收回
    e.sys()
        .execute_from(&laptop, set(&one, Some(every(Some(9)))))
        .unwrap();
    e.sys().execute_from(&laptop, set(&one, None)).unwrap();
    assert!(rules(&e).is_empty());
}

/// 应用自己的收紧了，或选了“每次问我”，为别的应用选的也一起没有。
#[test]
fn tightening_the_app_takes_back_all() {
    let (s, e) = ready(json!({}));
    for own in [Choice::Allow, Choice::Ask] {
        for to in [Choice::Ask, Choice::Deny] {
            choose(&e, "relay", KEY, own);
            for id in ["one", "two"] {
                assert_eq!(go(&e, id, &[always(None)]), ("sent".into(), 1));
            }
            assert_eq!(rules(&e).len(), 2, "它自己的不影响为别人选的");
            choose(&e, "relay", KEY, to);
            assert!(rules(&e).is_empty());
            let before = hits(&s);
            let asked = usize::from(to == Choice::Ask);
            for id in ["one", "two"] {
                assert_eq!(go(&e, id, &[]), ("denied".into(), asked));
            }
            assert_eq!(hits(&s), before);
        }
    }
    // 问的时候在别处收紧了：这一次作废，也不会记下“以后都允许”
    choose(&e, "relay", KEY, Choice::Ask);
    std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("one"));
        let p = wait_pending(&e);
        choose(&e, "relay", KEY, Choice::Deny);
        e.fail(agree(&p, always(None)));
        assert_eq!(says(&run.join().unwrap()), "denied");
    });
    assert!(rules(&e).is_empty());
}

/// 隔着应用请求的，整串一样才算。
#[test]
fn the_whole_chain_has_to_be_the_same() {
    let (_s, e) = ready(json!({}));
    e.enable(mid());
    for id in ["far", "other"] {
        e.enable(asker(id, "mid.say", json!([{"text": id}])));
    }
    let (d, asked) = run_and_agree(&e, "far", &[always(None)]);
    assert_eq!(
        (says(&d), &asked[0].askers[..]),
        ("sent", &["far".into(), "mid".into()][..])
    );
    assert!(
        asked[0].send.as_ref().unwrap().notes[0]
            .contains("应用“far”（far）经应用“mid”（mid）请求它")
    );
    assert_eq!(go(&e, "far", &[]), ("sent".into(), 0));
    for id in ["mid", "other", "one"] {
        asks(&e, id);
    }
    // 只允许 mid 自己的，也不管 far 经它来的
    assert_eq!(go(&e, "mid", &[always(None)]).1, 1);
    let far = by(&[("far", "mid.say@1"), ("mid", SAY)]);
    e.run(set(&far, None));
    asks(&e, "far");
    go(&e, "far", &[always(None)]);
    let all = through(&e, "relay", KEY);
    let who: Vec<_> = all.iter().map(|t| t.who.join(" 经 ")).collect();
    assert_eq!(who, ["mid", "far 经 mid"]);
    assert_eq!(through(&e, "far", "mid.say@1"), all[1..]);
    assert_eq!(through(&e, "mid", SAY), all);
    // 卸载其中一个，提到它的都不留
    uninstall(&e, "far");
    assert_eq!(rules(&e).len(), 1);
    uninstall(&e, "mid");
    assert!(rules(&e).is_empty());
}

fn uninstall(e: &Env, app: &str) {
    let Response::UninstallCheck(c) = e.run(Command::CheckUninstall { app: app.into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: app.into(),
        digest: c.digest,
        contents: false,
    });
}

/// 卸载了请求的应用，以后同名的不会接着有；提交过几次的记录里也没有它。
#[test]
fn uninstalling_the_requester_forgets_it() {
    let (_s, e) = ready(json!({}));
    for id in ["one", "two"] {
        go(&e, id, &[always(None)]);
        go(&e, id, &[]);
    }
    uninstall(&e, "one");
    let left: Vec<_> = rules(&e).into_iter().map(|r| r.by).collect();
    assert_eq!(left, [by(&[("two", SAY)])]);
    let noted: String = (e.sys().core().store)
        .tx(|tx| {
            tx.query_row("SELECT group_concat(asked_by) FROM auto_sends", [], |r| {
                r.get(0)
            })
        })
        .unwrap();
    assert!(noted.contains("two") && !noted.contains("one"), "{noted}");
    e.enable(asker("one", "relay.say", json!([{"text": "one"}])));
    asks(&e, "one");
    assert_eq!(go(&e, "two", &[]), ("sent".into(), 0));
    uninstall(&e, "relay");
    assert!(rules(&e).is_empty());
}

/// 能提交什么放宽了，就不算数了；说得出为什么，再批准一次才又有。
#[test]
fn loosened_limits_are_asked_again() {
    let limits = |max: u32| {
        json!({"limits": {KEY: {"ways": [{"title": "说一句", "method": "POST", "path": "/hook",
            "text": {"any": "text", "title": "内容", "max": max}}]}}})
    };
    let (_s, e) = ready(limits(10));
    go(&e, "one", &[always(None)]);
    e.enable(relay(2, limits(5)));
    assert_eq!(go(&e, "one", &[]), ("sent".into(), 0), "收窄的照旧");
    e.enable(relay(3, limits(20)));
    let t = through(&e, "relay", KEY).remove(0);
    assert!(t.ended.unwrap().contains("能提交什么变了"));
    asks(&e, "one");
    let one = by(&[("one", SAY)]);
    assert_eq!(
        e.fail(set(&one, Some(every(None)))).code,
        CommandErrorCode::Stale
    );
    assert_eq!(go(&e, "one", &[always(None)]), ("sent".into(), 1));
    assert_eq!(go(&e, "one", &[]), ("sent".into(), 0));
    e.run(Command::Disable {
        app: "relay".into(),
    });
    let t = through(&e, "one", SAY).remove(0);
    assert!(t.ended.unwrap().contains("停用了"));
}

/// 存着的认不出：“允许”的谁也不管，收紧的谁都管。
#[test]
fn what_is_not_understood_allows_nobody() {
    let (s, mut e) = ready(json!({}));
    let sql = |e: &mut Env, sql: &str| {
        e.sys().wait_idle();
        let c = rusqlite::Connection::open(e.options.data_dir.join("ledger.db")).unwrap();
        assert_eq!(c.execute(sql, []).unwrap(), 1);
        drop(c);
        e.restart();
    };
    let app = json!({"kind": "app", "id": "one", "capability": SAY});
    let mut more = app.clone();
    more["version"] = json!(1);
    for bad in [
        json!([]),
        json!("one"),
        json!(null),
        json!([{"kind": "app", "id": "one"}]),
        json!([more]),
        json!([{"kind": "device", "key": "00"}]),
        json!([{"kind": "device"}, app]),
    ] {
        go(&e, "one", &[always(None)]);
        assert_eq!(go(&e, "one", &[]), ("sent".into(), 0));
        let change = format!("UPDATE rules SET body = json_set(body, '$.by', json('{bad}'))");
        sql(&mut e, &change);
        for id in ["one", "two", "relay"] {
            asks(&e, id);
        }
        // 收紧的照样管所有的
        sql(
            &mut e,
            "UPDATE rules SET body = json_set(body, '$.outcome', 'deny')",
        );
        let before = hits(&s);
        for id in ["one", "two", "relay"] {
            assert_eq!(go(&e, id, &[]), ("denied".into(), 0), "{bad}");
        }
        assert_eq!(hits(&s), before);
        choose(&e, "relay", KEY, Choice::Ask);
        assert!(rules(&e).is_empty());
    }
}

/// 编号是谁给的就按谁分开：别的应用用一样的编号是另一件事；转交的认最先给的那个，不管经过谁。
/// 做的应用自己编的不分是谁请求的。
#[test]
fn numbers_belong_to_whoever_gave_them() {
    let (s, e) = ready(json!({}));
    let twice = json!([{"text": "甲", "once": "1"}, {"text": "乙", "once": "1"}]);
    e.enable(asker("aa", "relay.say", twice.clone()));
    e.enable(asker("bb", "relay.say", twice));
    let own = json!([{"text": "丙", "own": true}]);
    e.enable(asker("cc", "relay.say", own.clone()));
    e.enable(asker("dd", "relay.say", own));
    assert_eq!(go(&e, "aa", &[ONCE]), ("sent already_sent".into(), 1));
    assert_eq!(go(&e, "aa", &[]), ("already_sent already_sent".into(), 0));
    assert_eq!(go(&e, "bb", &[ONCE]), ("sent already_sent".into(), 1));
    assert_eq!(go(&e, "cc", &[ONCE]), ("sent".into(), 1));
    assert_eq!(go(&e, "dd", &[]), ("already_sent".into(), 0));
    assert_eq!(hits(&s), 3);

    e.enable(mid());
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"mid.say": true, "relay.say": true}});
    let body = "const a = { text: '丁', once: '1' };
        return [await request('mid.say@1', a), await request('relay.say@1', a)].join(' ');";
    e.enable(package("far", 1, m, &actor(&only_by_hand(body))));
    assert_eq!(go(&e, "far", &[ONCE]), ("sent already_sent".into(), 1));
    assert_eq!(
        go(&e, "mid", &[ONCE]),
        ("sent".into(), 1),
        "mid 自己的 1 是另一件事"
    );
    assert_eq!(hits(&s), 5);
}

/// 请求方在等的时候没等到用户答复，之后在“待批准”里重新运行：从请求方重来，
/// 发过的不再发，没发的只发一次。有没有编号都一样。
#[test]
fn a_rerun_from_the_requester_sends_each_once() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let e = online(&s, |o| {
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    e.enable(relay(1, json!({"triggers": []})));
    let plain = json!([{"text": "一"}, {"text": "一"}, {"text": "二"}]);
    let numbered = json!([{"text": "一", "once": "1"}, {"text": "一", "once": "2"}, {"text": "二", "once": "3"}]);
    for (id, all) in [("plain", plain), ("numbered", numbered)] {
        e.enable(asker(id, "relay.say", all));
        here.store(true, Ordering::SeqCst);
        // 前两条批准了，第三条的时候人不在
        let d = std::thread::scope(|t| {
            let run = t.spawn(|| e.trigger(id));
            let p = wait_pending(&e);
            e.run(agree(&p, ONCE));
            let second = loop {
                let next = pending(&e).into_iter().find(|x| x.id != p.id);
                match next {
                    Some(x) => break x,
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            here.store(false, Ordering::SeqCst);
            e.run(agree(&second, ONCE));
            run.join().unwrap()
        });
        assert_eq!(says(&d), "sent sent denied", "{id}");
        s.raw.lock().unwrap().clear();
        let x = only(&e);
        assert_eq!((&*x.app, &*x.request.app), (id, "relay"));
        // 先不批准：还是没等到
        let d = rerun(&e, &x, false);
        assert_eq!(says(&d), "already_sent already_sent denied", "{id}");
        assert_eq!(hits(&s), 0);
        let d = rerun(&e, &only(&e), true);
        assert_eq!(says(&d), "already_sent already_sent sent", "{id}");
        assert_eq!(hits(&s), 1);
        assert!(crate::tests::unanswered::list(&e).is_empty());
    }
}
