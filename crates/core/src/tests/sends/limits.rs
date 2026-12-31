//! 清单写了只能提交什么的（`limits`）：超出的不发、不问，用户同意的只对那时的限定有效，次数不会多。

use super::*;
use crate::{approver::AskedBy, broker::Asker};

/// 只能记一条：文字最多 5 个字，一次运行最多 `per_run` 次。
fn note(per_run: u32) -> Value {
    json!({"per_run": per_run, "ways": [{"title": "记一条", "method": "POST", "path": "/hook",
        "json": {"to": "me", "text": {"any": "text", "title": "内容", "max": 5}}}]})
}

fn limited(version: u32, limits: Value, body: &str) -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"], "state": true}, "limits": {KEY: limits}});
    package("post", version, m, &actor(&only_by_hand(body)))
}

/// 依次提交这些参数，各返回结果的第一个词。
fn each(all: &str) -> String {
    format!(
        "{TELL} const out = [];
        for (const a of [{all}]) out.push((await tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', ...a }} as any))).split(/[ :]/)[0]);
        return out.join(' ');"
    )
}

/// 提交 `n` 条不一样的。
fn notes(n: u32) -> String {
    let all: Vec<_> = (0..n)
        .map(|n| format!("{{ json: {{ to: 'me', text: '{n}' }} }}"))
        .collect();
    each(&all.join(", "))
}

fn ready() -> (Site, Env) {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    (s, e)
}

fn choice(e: &Env) -> Choice {
    let items = e.permissions("post").items;
    items.iter().find(|i| i.key == KEY).unwrap().choice
}

/// 超出的直接拒绝，不拿去问用户；说明里没有要发的内容。
#[test]
fn what_was_not_declared_is_never_sent_nor_asked_about() {
    let (s, e) = ready();
    let body = each(
        "{ json: { to: 'me', text: '好' } }, { json: { to: 'you', text: '好' } }, { json: { to: 'me', text: '机密的内容太长' } },
         { json: { to: 'me', text: '好', cc: 'you' } }, { json: { to: 'me' } }, { url: 'http://a.example.com/hook/../other', json: { to: 'me', text: '好' } },
         { method: 'PUT', json: { to: 'me', text: '好' } }, { form: { to: 'me', text: '好' } }, { headers: { Accept: 'x' }, json: { to: 'me', text: '好' } },
         { url: 'http://a.example.com/hook?x=1', json: { to: 'me', text: '好' } }",
    );
    e.enable(limited(1, note(10), &body));
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), format!("sent{}", " invalid_args".repeat(9)));
    assert_eq!((asked.len(), hits(&s)), (1, 1));
    // 选了“允许”也一样
    choose(&e, "post", KEY, Choice::Allow);
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), format!("sent{}", " invalid_args".repeat(9)));
    assert_eq!((asked.len(), hits(&s)), (0, 2));
    let errors: Vec<_> = sent(&d).iter().filter_map(|o| o.error.clone()).collect();
    assert!(
        errors.iter().all(|x| x.contains("超出清单里写的限定")),
        "{errors:?}"
    );
    assert!(!errors.concat().contains("机密"));
    let one = &sent(&d)[1];
    assert!(
        one.error
            .as_ref()
            .unwrap()
            .contains("json.to 和写死的不一样")
    );
}

/// 用户看到的由系统拼，批准时也写；没写限定的写明不限。
#[test]
fn it_is_told_before_agreeing() {
    let (_s, e) = ready();
    e.enable(limited(1, note(3), &notes(1)));
    let r = e.permissions("post");
    let i = r.items.iter().find(|i| i.key == KEY).unwrap();
    assert_eq!(
        i.allows,
        [
            "只能往 a.example.com 提交下面这样的，别的一律拒绝。",
            "它叫这件事“记一条”：POST /hook。每次变的：“内容”（最多 5 字）。其余写死。",
            "一次运行最多 3 次。",
        ]
    );
    assert!(
        i.allows_full.contains("\"to\": \"me\""),
        "{}",
        i.allows_full
    );
    assert_eq!(i.opens[1..4], i.allows, "照这个先后");
    assert!(r.permissions.iter().any(|l| l.contains("记一条")), "{r:?}");
    let (_, asked) = run_and_agree(&e, "post", &[ONCE]);
    let notes = &asked[0].send.as_ref().unwrap().notes;
    assert!(notes.iter().any(|n| n.contains("最多 5 字")), "{notes:?}");

    e.enable(sender("any", "return '';"));
    let r = e.permissions("any");
    let i = r.items.iter().find(|i| i.key == KEY).unwrap();
    assert!(i.allows[0].contains("提交什么不限") && i.allows_full.is_empty());
}

/// 限定变了，“以后都允许”就不算了；只是数字变小的还算。
#[test]
fn agreeing_is_for_the_limits_that_were_seen() {
    let (s, e) = ready();
    let sent_by_itself = |hits_before: usize| {
        let (_, asked) = run_and_agree(&e, "post", &[]);
        (asked.len(), hits(&s) - hits_before)
    };
    e.enable(limited(1, note(3), &notes(1)));
    let (_, asked) = run_and_agree(&e, "post", &[always(None)]);
    assert_eq!((asked.len(), hits(&s), choice(&e)), (1, 1, Choice::Allow));
    assert_eq!(sent_by_itself(1), (0, 1));

    // 数字变小
    e.enable(limited(2, note(2), &notes(1)));
    assert_eq!(choice(&e), Choice::Allow);
    assert_eq!(sent_by_itself(2), (0, 1));
    // 又变大到原来的：同意过的就是 3
    e.enable(limited(3, note(3), &notes(1)));
    assert_eq!(choice(&e), Choice::Allow);

    let mut other = note(3);
    other["ways"][0]["json"]["to"] = json!({"any": "text", "title": "给谁"});
    let changed = |version: u32, limits: Value| {
        let was = e.permissions("post").digest;
        e.install(limited(version, limits, &notes(1)));
        let r = e.permissions("post");
        assert!(r.needs_confirmation && r.digest != was, "要重新确认");
        assert!(
            r.unmatched.iter().any(|m| m.contains("能提交什么变了")),
            "{r:?}"
        );
        assert!(
            r.changes
                .iter()
                .any(|m| m.starts_with("往 a.example.com：")),
            "{r:?}"
        );
        e.finish_pending("post");
        assert_eq!(choice(&e), Choice::Ask);
    };
    changed(4, other);
    assert_eq!(sent_by_itself(3), (1, 0));
    // 改回来，还是那时同意的
    e.enable(limited(5, note(3), &notes(1)));
    assert_eq!(choice(&e), Choice::Allow);
    changed(6, note(4));
    // 去掉限定
    let mut p = limited(7, note(3), &notes(1));
    p.manifest.limits.clear();
    e.enable(p.clone());
    assert_eq!(choice(&e), Choice::Ask);
    // 不限时同意的，加上限定也要重新同意
    choose(&e, "post", KEY, Choice::Allow);
    e.enable(limited(8, note(3), &notes(1)));
    assert_eq!(choice(&e), Choice::Ask);
    assert_eq!(sent_by_itself(3), (1, 0));
}

/// 限定里用到的设置换了，也不算了。
#[test]
fn a_setting_used_in_the_limits_counts_too() {
    let (s, e) = ready();
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"to": {"title": "给谁", "required": true}},
        "permissions": {"net.send": ["a.example.com"]},
        "limits": {KEY: {"per_run": 1, "ways": [{"title": "记", "method": "POST", "path": "/hook",
            "json": {"to": {"setting": "to"}}}]}}});
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: {{ to: context.settings.to }} }}));"
    );
    e.install(package("post", 1, m, &actor(&only_by_hand(&body))));
    let to = |who: &str| {
        e.run(Command::SetSettings {
            app: "post".into(),
            values: [("to".to_string(), who.to_string())].into(),
        });
        e.finish_pending("post");
    };
    to("me");
    choose(&e, "post", KEY, Choice::Allow);
    assert_eq!(run_and_agree(&e, "post", &[]).1.len(), 0);
    to("you");
    assert_eq!(choice(&e), Choice::Ask);
    assert_eq!((run_and_agree(&e, "post", &[]).1.len(), hits(&s)), (1, 1));
}

/// 启用前选的“自动提交”也记着看到的限定；放弃后换了限定的版本，不能拿来用。
#[test]
fn choosing_before_enabling_remembers_the_limits() {
    let (s, e) = ready();
    e.install(limited(1, note(3), &notes(1)));
    choose(&e, "post", KEY, Choice::Allow);
    e.finish_pending("post");
    assert_eq!(choice(&e), Choice::Allow);
    let Response::Rules(r) = e.run(Command::Rules {}) else {
        panic!()
    };
    assert_eq!(r[0].rule.limits.as_ref().unwrap().per_run(), Some(3));
    assert_eq!((run_and_agree(&e, "post", &[]).1.len(), hits(&s)), (0, 1));
}

/// 一次运行的次数：自动的、逐条批准的、一起来的都不能超过。
#[test]
fn a_run_sends_no_more_than_declared() {
    let (s, e) = ready();
    e.enable(limited(1, note(2), &notes(4)));
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), "sent sent limit_exceeded limit_exceeded");
    assert_eq!((asked.len(), hits(&s)), (2, 2), "超出的不拿去问");
    // 这次运行里都允许
    let (d, asked) = run_and_agree(&e, "post", &[RUN]);
    assert_eq!(says(&d), "sent sent limit_exceeded limit_exceeded");
    assert_eq!((asked.len(), hits(&s)), (1, 4));
    choose(&e, "post", KEY, Choice::Allow);
    let (d, _) = run_and_agree(&e, "post", &[]);
    assert_eq!(says(&d), "sent sent limit_exceeded limit_exceeded");
    assert_eq!((hits(&s), auto(&e, "post").used), (6, 3));

    let all = format!(
        "{TELL} const all = await Promise.all([1, 2, 3, 4, 5, 6].map((n) => tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: {{ to: 'me', text: `${{n}}` }} }}))));
        return all.map((x) => x.split(/[ :]/)[0]).sort().join(' ');"
    );
    e.enable(limited(2, note(2), &all));
    let (d, _) = run_and_agree(&e, "post", &[]);
    let over = "limit_exceeded ".repeat(4);
    assert_eq!((says(&d), hits(&s)), (&*format!("{over}sent sent"), 8));
}

/// 占次数的那一步：同一次运行，不管重启、并发，一共就这么多；同一个请求只占一次。
#[test]
fn the_count_survives_restarts_and_races() {
    let (_s, mut e) = ready();
    e.enable(limited(1, note(3), &notes(1)));
    let claim = |e: &Env, request: i64, origin: &str| {
        let core = e.sys().core();
        let row = core.app("post").unwrap().unwrap();
        let a = core.load("post", &row.active.unwrap()).unwrap();
        let items = core.items_of(&a).unwrap();
        let mine: Vec<_> = items.iter().filter(|i| i.limits.is_some()).collect();
        let key = format!("{origin}:x:{request}");
        let s = core.sent_before("post", key, origin.into()).unwrap();
        let c = core.claim_send("post", &s, request, None, &mine).unwrap();
        matches!(c, crate::sends::Claim::Go(_))
    };
    assert!(claim(&e, 1, "event:1"));
    e.restart();
    let won = std::thread::scope(|s| {
        let all: Vec<_> = (2..10)
            .map(|n| (n, &e))
            .map(|(n, e)| s.spawn(move || claim(e, n, "event:1")))
            .collect();
        all.into_iter()
            .map(|t| t.join().unwrap())
            .filter(|x| *x)
            .count()
    });
    assert_eq!(won, 2);
    e.restart();
    assert!(!claim(&e, 20, "event:1"));
    assert!(claim(&e, 21, "event:2"), "另一次运行另外数");
}

/// 普通网址提交的键写死在这里：改了算法或参数的写法，升级后就认不出以前交过的，会不问就再交一次。
/// 有没有限定也不能影响它；编号是请求它的应用给的，还要认是哪个应用。
#[test]
fn keys_of_plain_addresses_never_change() {
    let (_s, e) = ready();
    let of = |p: Package| {
        e.enable(p);
        let core = e.sys().core();
        let row = core.app("post").unwrap().unwrap();
        let a = core.load("post", &row.active.unwrap()).unwrap();
        let key = |v: Value, askers: &[Asker]| {
            let args = serde_json::from_value(v).unwrap();
            let run = crate::sends::InRun::of("event:7".into());
            core.sending(&a, &args, &run, askers).unwrap().key
        };
        let asker = |app: &str, args: Value| Asker {
            by: AskedBy {
                app_id: app.into(),
                app_version: 1,
                capability: "post.send@1".into(),
            },
            args: Arc::new(args),
            stops: 0,
        };
        let url = "https://a.example.com/hook";
        let once =
            json!({"url": url, "method": "POST", "text": "好", "secret": "k", "once": "a/1"});
        // 请求方给的编号，转交了一层；做的应用自己编的
        let [far, near] = ["far", "near"].map(|a| asker(a, json!({"id": "a/1"})));
        let other = asker("near", json!({"id": "a/2"}));
        [
            key(
                json!({"url": url, "method": "POST", "json": {"to": "me", "text": "好"}}),
                &[],
            ),
            key(once.clone(), &[]),
            key(once.clone(), &[far, near]),
            key(once, &[other]),
        ]
    };
    let hashed = |text: &str| {
        let v: Value = serde_json::from_str(text).unwrap();
        crate::review::hash(&v)
    };
    let once = hashed(r#"["POST","https://a.example.com/hook","a/1"]"#);
    let want = [
        format!(
            "event:7:{}:1",
            hashed(
                r#"{"url":"https://a.example.com/hook","method":"POST","json":{"to":"me","text":"好"},"secret":null,"headers":null,"once":null}"#
            )
        ),
        format!("once:{once}"),
        format!("once:{}", hashed(&format!(r#"["{once}","far"]"#))),
        format!("once:{once}"),
    ];
    let mut plain = limited(1, note(3), &notes(1));
    plain.manifest.limits.clear();
    assert_eq!(of(plain), want);
    assert_eq!(of(limited(2, note(3), &notes(1))), want);
}

/// 没等到答复之后重新运行：接着原来那次数。
#[test]
fn a_rerun_keeps_counting() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let e = online(&s, |o| {
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    // 每次内容都不一样，认不出是同一件事
    let body = format!(
        "{TELL} const go = async () => (await tell(async () => net.send({{ url: 'http://a.example.com/hook', method: 'POST',
           json: {{ to: 'me', text: (await random.bytes({{ length: 2 }})).bytes.join('').slice(0, 5) }} }}))).split(/[ :]/)[0];
        return [await go(), await go()].join(' ');"
    );
    e.enable(limited(1, note(2), &body));
    let ask = RuleSpec {
        outcome: Outcome::Ask {
            capability: ASK_USER.into(),
        },
        app: Some("post".into()),
        capability: Some("net.send".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    };
    // 第一条批准了，第二条时人不在
    e.run(Command::AddRule { rule: ask });
    let d = std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("post"));
        while !run.is_finished() {
            if let Some(p) = pending(&e).first() {
                here.store(false, Ordering::SeqCst);
                e.run(agree(p, ONCE));
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        run.join().unwrap()
    });
    assert_eq!((says(&d), hits(&s)), ("sent denied", 1));
    // 批准后重新运行：加上上次的一条，只剩一次
    here.store(true, Ordering::SeqCst);
    let waiting = only(&e);
    let d = std::thread::scope(|t| {
        let run = t.spawn(|| rerun(&e, &waiting, true));
        while !run.is_finished() {
            for p in pending(&e) {
                e.run(agree(&p, ONCE));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        run.join().unwrap()
    });
    assert_eq!((says(&d), hits(&s)), ("sent limit_exceeded", 2));
    let (d, _) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), "sent sent", "新的一次重新数");
}

/// 计划里最多列这么多，确认后也只发这么多。
#[test]
fn a_plan_lists_no_more_than_declared() {
    let (s, e) = ready();
    let m = json!({"permissions": {"net.send": ["a.example.com"]}, "limits": {KEY: note(2)}});
    e.install(package("post", 1, m, &actor(&notes(4))));
    e.confirm_permissions("post");
    let p = e.preview("post");
    assert_eq!(p.items.len(), 2);
    let r = e.confirm(p.id);
    assert_eq!((r.done.len(), hits(&s)), (2, 2), "{r:?}");
}

/// 同一个网站有两条权限时，只算合得上的那一条。
#[test]
fn each_permission_has_its_own_limits() {
    let (s, e) = ready();
    page(&s, "/one", &answer("200 OK", ""));
    page(&s, "/two", &answer("200 OK", ""));
    let way = json!({"ways": [{"title": "发", "method": "POST", "text": {"any": "text", "title": "内容"}}]});
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"one": {"title": "一", "type": "url", "default": "https://a.example.com/one"},
            "two": {"title": "二", "type": "url", "default": "https://a.example.com/two"}},
        "permissions": {"net.send": [{"setting": "one"}, {"setting": "two"}]},
        "limits": {"net.send:@one": way, "net.send:@two": way}});
    let body = format!(
        "{TELL} const out = [];
        for (const url of ['one', 'two', 'three']) out.push((await tell(() => net.send({{ url: 'https://a.example.com/' + url, method: 'POST', text: 'x' }}))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    e.enable(package("post", 1, m, &actor(&only_by_hand(&body))));
    choose(&e, "post", "net.send:@one", Choice::Allow);
    let (d, asked) = run_and_answer(&e, "post", false);
    // 测试网站没有 https：第一条不问就去连了，第二条问了，第三条直接拒绝
    let said = says(&d);
    assert!(
        said.ends_with("denied invalid_args") && !said.starts_with("denied"),
        "{said}"
    );
    assert_eq!(asked.len(), 1);
    assert!(asked[0].summary.contains("/two"), "{}", asked[0].summary);
}

/// 整个网址是密钥的。
#[test]
fn an_address_kept_as_a_secret_can_be_limited() {
    let (s, e) = ready();
    let c = Command::SetSecret {
        id: None,
        title: "我的频道".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue(
            "https://a.example.com/api/Zq7tokENx9KfwQm2".into(),
        )),
        address: true,
    };
    let Response::Secret(k) = e.run(c) else {
        panic!()
    };
    page(&s, "/api/Zq7tokENx9KfwQm2", &answer("200 OK", ""));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"to": {"title": "频道的网址", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": {"url": {"wait": "true"}}}},
        "permissions": {"net.send": [{"setting": "to"}]},
        "limits": {"net.send:@to": {"per_run": 2, "ways": [{"title": "发一条消息", "method": "POST",
            "json": {"content": {"any": "text", "title": "消息", "max": 3}, "allowed_mentions": {"parse": []}}}]}}});
    let body = format!(
        "{TELL} const out = [];
        for (const json of [{{ content: '好', allowed_mentions: {{ parse: [] }} }}, {{ content: '好' }}, {{ content: '@所有人', allowed_mentions: {{ parse: [] }} }}])
          out.push((await tell(() => net.send({{ secret: context.settings.to, method: 'POST', json }} as any))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    e.install(package("post", 1, m, &actor(&only_by_hand(&body))));
    e.run(Command::SetSettings {
        app: "post".into(),
        values: [("to".to_string(), k.id)].into(),
    });
    let r = e.permissions("post");
    let i = r.items.iter().find(|i| i.key == "net.send:@to").unwrap();
    assert!(
        i.allows[0].contains("就这一个地址，而且只能提交下面这样的"),
        "{:?}",
        i.allows
    );
    assert!(
        i.allows[1].contains("“消息”（最多 3 字）"),
        "{:?}",
        i.allows
    );
    choose(&e, "post", "net.send:@to", Choice::Allow);
    e.finish_pending("post");
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), "sent invalid_args invalid_args");
    assert_eq!((asked.len(), hits(&s)), (0, 1));
}

/// 自动检查时就发现：例子里提交的不合限定、次数太多。
#[test]
fn examples_are_checked_against_the_limits() {
    let e = Env::new();
    let check = |per_run: u32, all: &[&str]| {
        let mut p = limited(1, note(per_run), "");
        let requests: Vec<_> = (all.iter())
            .map(|t| {
                json!({"capability": "net.send", "args": {"url": "https://a.example.com/hook",
                "method": "POST", "json": {"to": "me", "text": t}}})
            })
            .collect();
        p.examples =
            vec![serde_json::from_value(json!({"name": "平常", "requests": requests})).unwrap()];
        match e.run(Command::Check { package: p.into() }) {
            Response::Checked(mut c) => c.examples.remove(0).problems.join("\n"),
            r => panic!("{r:?}"),
        }
    };
    assert!(!check(2, &["一", "二"]).contains("limits"));
    let p = check(2, &["一二三四五六"]);
    assert!(
        p.contains("超出清单里写的限定") && p.contains("超过 5 个字"),
        "{p}"
    );
    let p = check(2, &["一", "二", "三"]);
    assert!(p.contains("提交了 3 次") && p.contains("per_run"), "{p}");
}

/// 数到几次了里没有内容，清除数据时留着，免得又能多提交；卸载时删掉。
#[test]
fn counting_goes_away_with_the_app() {
    let (_s, e) = ready();
    e.enable(limited(1, note(3), &notes(1)));
    let rows = || -> i64 {
        let store = &e.sys().core().store;
        let sql = "SELECT count(*) FROM run_sends WHERE app = 'post'";
        store.tx(|tx| tx.query_row(sql, [], |r| r.get(0))).unwrap()
    };
    run_and_answer(&e, "post", true);
    let n = rows();
    assert!(n > 0);
    e.run(Command::ClearAppData { app: "post".into() });
    assert_eq!(rows(), n);
    super::super::uninstall::uninstall(&e, "post", true);
    assert_eq!(rows(), 0);
}
