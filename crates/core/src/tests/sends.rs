//! 往网站提交内容（`net.send`）：不经用户同意不发，不发两次，不发到没同意的地方，不漏密钥。

use super::{
    models::Fake,
    switches::choose,
    unanswered::{only, rerun},
    *,
};
use crate::{
    approver::{ASK_LLM, ASK_USER, Choice},
    asking::PendingApproval,
    secrets::SecretValue,
    timeline::Operation,
};

const KEY: &str = "net.send:a.example.com";

fn online(s: &Site, f: impl FnOnce(&mut SystemOptions)) -> Env {
    Env::with(|o| {
        o.net.test_server = Some(s.addr);
        o.net.timeout = Duration::from_millis(700);
        can_answer(o);
        f(o);
    })
}

fn page(s: &Site, path: &str, body: &str) {
    s.pages.lock().unwrap().insert(path.into(), body.into());
}

fn answer(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn hits(s: &Site) -> usize {
    s.raw.lock().unwrap().len()
}

/// 手动触发时才做。
fn sender(id: &str, body: &str) -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"], "net.get": ["b.example.com"], "state": true}});
    package(id, 1, m, &actor(&only_by_hand(body)))
}

fn only_by_hand(body: &str) -> String {
    format!("if ((message as any).source !== 'manual/main') return; {body}")
}

/// 把结果写成一句话返回。
const TELL: &str = "const tell = async (f: () => Promise<any>) => {
    try { const r = await f(); return `${r.result} ${r.status} ${r.location ?? ''} ${r.body}`; }
    catch (e: any) { return `${e.code}: ${e.message}`; } };";

fn sent(d: &RunDetail) -> Vec<&Operation> {
    let all = d.operations.iter().filter(|o| o.capability == "net.send");
    all.collect()
}

/// 触发，对每个待批准的照 `allow` 答复。
fn run_and_answer(e: &Env, app: &str, allow: bool) -> (RunDetail, Vec<PendingApproval>) {
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger(app));
        let mut seen: Vec<PendingApproval> = vec![];
        while !t.is_finished() {
            for p in pending(e) {
                if seen.iter().any(|x| x.id == p.id) {
                    continue;
                }
                let c = Command::Answer {
                    id: p.id,
                    digest: p.digest.clone(),
                    allow,
                    note: String::new(),
                    whole_run: false,
                };
                e.run(c);
                seen.push(p);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (t.join().unwrap(), seen)
    })
}

#[test]
fn asks_each_time_and_sends_what_was_shown() {
    let s = site();
    page(&s, "/hook", &answer("201 Created", "{\"id\":7}"));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const out = [];
        for (const n of [1, 2]) out.push(await tell(() => net.send({{ url: 'http://a.example.com/hook?x=1#y',
          method: 'POST', json: {{ n, text: '买菜\\u202e' }}, headers: {{ 'notion-version': '2022-06-28' }} }})));
        return out.join('|');"
    );
    e.enable(sender("post", &body));
    assert_eq!(hits(&s), 0);
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), "sent 201  {\"id\":7}|sent 201  {\"id\":7}");
    assert_eq!(asked.len(), 2, "每次都问");
    let p = &asked[0];
    assert!(p.whole_run.is_none(), "不能选这次运行里都允许");
    assert!(p.basis.contains("每次都要问你"), "{}", p.basis);
    assert!(!p.truncated);
    assert!(p.summary.contains("向 a.example.com 提交"), "{}", p.summary);
    assert_eq!(
        p.detail,
        "POST http://a.example.com/hook?x=1\nNotion-Version: 2022-06-28\nContent-Type: application/json\n\n\
         {\n  \"n\": 1,\n  \"text\": \"买菜\u{202e}\"\n}\n"
    );
    let raw = s.raw.lock().unwrap()[0].clone();
    let lower = raw.to_lowercase();
    assert!(raw.starts_with("POST /hook?x=1 HTTP/1.1\r\n"), "{raw}");
    assert!(lower.contains("content-type: application/json\r\n"));
    assert!(lower.contains("notion-version: 2022-06-28\r\n"));
    assert!(
        raw.ends_with("\r\n\r\n{\"n\":1,\"text\":\"买菜\u{202e}\"}"),
        "{raw}"
    );
    assert!(!lower.contains("idempotency-key"), "没写 once 就没有");
    let ops = sent(&d);
    assert!(ops.iter().all(|o| !o.undoable && o.changes()));
    assert!(
        d.entry.summary.contains("往网站提交内容 2 次"),
        "{}",
        d.entry.summary
    );

    // 拒绝的不发；想选“这次运行里都允许”也不行
    let (d, _) = run_and_answer(&e, "post", false);
    assert!(says(&d).starts_with("denied"), "{}", says(&d));
    assert_eq!(hits(&s), 2);
    std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("post"));
        for _ in 0..2 {
            let p = wait_pending(&e);
            let say = |allow, whole_run| Command::Answer {
                id: p.id,
                digest: p.digest.clone(),
                allow,
                note: String::new(),
                whole_run,
            };
            assert_eq!(e.fail(say(true, true)).code, CommandErrorCode::Invalid);
            e.run(say(false, false));
            while pending(&e).iter().any(|x| x.id == p.id) {}
        }
        run.join().unwrap();
    });
    assert_eq!(hits(&s), 2);
}

/// 一般的“允许”规则、问模型都不能代替用户；更严的规则照样有效。
#[test]
fn only_the_user_can_agree() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", "好"));
    let (e, f) = (online(&s, |_| {}), Fake::new());
    f.add(&e);
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'PUT', text: 'x' }}));"
    );
    e.enable(sender("post", &body));
    let rule = |outcome, app: Option<&str>| RuleSpec {
        outcome,
        app: app.map(Into::into),
        capability: Some("net.send".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    };
    e.run(Command::AddRule {
        rule: rule(Outcome::Allow, Some("post")),
    });
    e.run(Command::AddRule {
        rule: rule(Outcome::Allow, None),
    });
    let ask = |c: &str| Outcome::Ask {
        capability: c.into(),
    };
    e.run(Command::AddRule {
        rule: rule(ask(ASK_LLM), None),
    });
    let (d, asked) = run_and_answer(&e, "post", false);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].asked.len(), 0, "没有白问模型");
    assert!(says(&d).starts_with("denied"));
    assert_eq!((hits(&s), f.asked().len()), (0, 0));

    // 用户改成“允许”以后，问模型的规则照样有效；它拒绝就不发
    choose(&e, "post", KEY, Choice::Allow);
    f.says("{\"answer\":\"deny\",\"reason\":\"不行\"}");
    let (d, asked) = run_and_answer(&e, "post", true);
    assert!(says(&d).starts_with("denied"), "{}", says(&d));
    assert_eq!((hits(&s), asked.len(), f.asked().len()), (0, 0, 1));
    let Response::Rules(all) = e.run(Command::Rules {}) else {
        panic!()
    };
    let llm = all.iter().find(|r| r.spec.outcome == ask(ASK_LLM)).unwrap();
    e.run(Command::RemoveRule { id: llm.id });

    // 只有这时不再问
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!((says(&d), asked.len()), ("sent 200  好", 0));
    let basis = sent(&d)[0].basis.clone().unwrap();
    assert!(basis.contains("设成了“允许”"), "{basis}");
    e.run(Command::AddRule {
        rule: rule(ask(ASK_USER), None),
    });
    assert_eq!(run_and_answer(&e, "post", true).1.len(), 1);
    choose(&e, "post", KEY, Choice::Deny);
    let (d, asked) = run_and_answer(&e, "post", true);
    assert!(says(&d).starts_with("denied") && asked.is_empty());
    assert_eq!(hits(&s), 2);
}

/// 改成“允许”要看过后果；换了网站就不算了。
#[test]
fn allowing_is_for_the_sites_that_were_seen() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"to": {"title": "地址", "type": "url", "required": true}},
        "permissions": {"net.send": [{"setting": "to"}]}});
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: context.settings.to.replace('https', 'http'), method: 'POST' }}));"
    );
    e.install(package("hook", 1, m, &actor(&only_by_hand(&body))));
    let to = |site: &str| {
        e.run(Command::SetSettings {
            app: "hook".into(),
            values: [("to".to_string(), format!("https://{site}/hook"))].into(),
        });
        e.finish_pending("hook");
    };
    to("a.example.com");
    let key = "net.send:@to";
    let entry = || {
        let r = e.permissions("hook");
        r.items.into_iter().find(|i| i.key == key).unwrap()
    };
    let i = entry();
    assert_eq!(i.choice, Choice::Ask);
    assert!(i.opens.iter().any(|o| o.contains("收不回")), "{i:?}");
    let blind = Command::SetPermission {
        app: "hook".into(),
        of: key.into(),
        choice: Choice::Allow,
        seen: None,
    };
    assert_eq!(e.fail(blind).code, CommandErrorCode::Stale);
    choose(&e, "hook", key, Choice::Allow);
    assert_eq!(entry().choice, Choice::Allow);
    assert!(run_and_answer(&e, "hook", true).1.is_empty());
    assert_eq!(hits(&s), 1);

    to("b.example.com");
    assert_eq!(entry().choice, Choice::Ask, "换了网站");
    assert_eq!(run_and_answer(&e, "hook", false).1.len(), 1);
    assert_eq!(hits(&s), 1);
    // 再选一次，记的是新的
    choose(&e, "hook", key, Choice::Allow);
    assert_eq!(entry().choice, Choice::Allow);
    assert!(run_and_answer(&e, "hook", true).1.is_empty());
    to("a.example.com");
    assert_eq!(entry().choice, Choice::Ask);
    // 改回去就没有规则了
    choose(&e, "hook", key, Choice::Allow);
    choose(&e, "hook", key, Choice::Ask);
    let Response::Rules(r) = e.run(Command::Rules {}) else {
        panic!()
    };
    assert!(r.is_empty(), "{r:?}");
}

#[test]
fn refuses_other_places_headers_and_shapes() {
    let s = site();
    for p in ["/ok", "/away"] {
        page(&s, p, &answer("200 OK", ""));
    }
    page(&s, "/away", &redirect("http://evil.test/take"));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const out = [];
        for (const a of [
          {{ url: 'http://evil.test/ok' }}, {{ url: 'http://b.example.com/ok' }}, {{ url: 'http://x.a.example.com/ok' }},
          {{ url: 'http://127.0.0.1/ok' }}, {{ url: 'http://u:p@a.example.com/ok' }},
          {{ headers: {{ Host: 'evil.test' }} }}, {{ headers: {{ cookie: 'a=1' }} }}, {{ headers: {{ Authorization: 'x' }} }},
          {{ headers: {{ 'Idempotency-Key': 'x' }} }}, {{ headers: {{ 'Content-Type': 'x' }} }},
          {{ headers: {{ Accept: 'a\\r\\nHost: evil.test' }} }}, {{ headers: {{ Accept: 'a', accept: 'b' }} }},
          {{ json: 1, text: '2' }}, {{ text: 'x'.repeat(100001) }}, {{ method: 'DELETE', text: 'x' }},
          {{ secret: 'nope' }}, {{ method: 'GET' }}, {{ url: 'http://a.example.com/away' }},
        ]) out.push((await tell(() => net.send({{ url: 'http://a.example.com/ok', method: 'POST', ...a }} as any))).split(':')[0]);
        return out.join(' ');"
    );
    e.enable(sender("post", &body));
    choose(&e, "post", KEY, Choice::Allow);
    let d = e.trigger("post");
    let bad = " invalid_args";
    assert_eq!(
        says(&d),
        format!(
            "denied denied denied denied denied{} limit_exceeded{bad} denied{bad} sent 302 http",
            bad.repeat(8)
        ),
        "{d:#?}"
    );
    // 不跟着去，目标告诉应用
    let hits = s.hits.lock().unwrap().clone();
    assert_eq!(hits, ["a.example.com/away"]);
    let last = sent(&d).last().unwrap().reply.clone().unwrap();
    assert_eq!(last["location"], "http://evil.test/take");

    let wild = json!({"permissions": {"net.send": ["*.example.com"]}});
    let x = e.fail(Command::Install {
        package: package("w", 1, wild, &actor("")).into(),
    });
    assert!(x.message.contains("要写明是哪个网站"), "{x}");
}

/// 预演时不发，计划里看得到全文；确认才发。
#[test]
fn preview_only_lists() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", "好"));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', form: {{ a: '1 2', b: '&' }} }}));"
    );
    let m = json!({"permissions": {"net.send": ["a.example.com"]}});
    e.install(package("post", 1, m, &actor(&body)));
    e.confirm_permissions("post");
    let p = e.preview("post");
    assert_eq!(p.app_says.as_deref(), Some("preview 200  "));
    assert_eq!((p.items.len(), hits(&s)), (1, 0));
    assert!(!p.items[0].undoable);
    assert!(
        p.items[0].preview.detail.ends_with("\n\na = 1 2\nb = &\n"),
        "{:?}",
        p.items[0]
    );
    let r = e.confirm(p.id);
    assert_eq!((r.done.len(), hits(&s)), (1, 1));
    assert!(s.raw.lock().unwrap()[0].ends_with("\r\n\r\na=1+2&b=%26"));
}

/// 发出去以后没有回音：说不知道，不自动重发；再来要用户同意，改成了“允许”也要。
#[test]
fn an_unknown_result_is_never_sent_again_silently() {
    let s = site();
    page(&s, "/hook", "close");
    page(&s, "/slow", "hang");
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const send = (path: string, once?: string) => tell(() => net.send({{
            url: 'http://a.example.com' + path, method: 'POST', text: 'x', ...(once ? {{ once }} : {{}}) }}));
        return [await send('/hook'), await send('/hook'), await send('/slow', 'k')].map((x) => x.split(':')[0]).join(' ');"
    );
    e.enable(sender("post", &body));
    choose(&e, "post", KEY, Choice::Allow);
    let (d, asked) = run_and_answer(&e, "post", false);
    assert_eq!(says(&d), "uncertain denied uncertain");
    assert_eq!((hits(&s), asked.len()), (2, 1));
    assert!(
        asked[0].summary.contains("不知道有没有成功"),
        "{}",
        asked[0].summary
    );
    let ops = sent(&d);
    assert_eq!(ops[0].status, OperationStatus::Unknown);
    assert!(ops[0].did() && d.entry.flags.contains(&Flag::Unknown));
    assert!(ops[0].error.as_ref().unwrap().contains("先到那边看看"));

    // 写了编号的，以后的运行也记得
    page(&s, "/slow", &answer("200 OK", "收到"));
    page(&s, "/hook", &answer("200 OK", ""));
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(says(&d), "sent 200   sent 200   sent 200  收到");
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0].detail.contains("Idempotency-Key"),
        "{}",
        asked[0].detail
    );
    let keys: Vec<_> = (s.raw.lock().unwrap().iter())
        .filter(|r| r.contains("/slow"))
        .map(|r| {
            let r = r.to_lowercase();
            let k = r.split("idempotency-key: ").nth(1).unwrap();
            k.split("\r\n").next().unwrap().to_string()
        })
        .collect();
    assert_eq!((keys.len(), keys[0].len()), (2, 32));
    assert_eq!(keys[0], keys[1], "同一件事，编号不变");
    // 做成了就不再发，给出那次的回复
    let before = hits(&s);
    let (d, _) = run_and_answer(&e, "post", true);
    assert!(says(&d).ends_with("already_sent 200  收到"), "{}", says(&d));
    assert_eq!(hits(&s), before + 2);
    assert_eq!(sent(&d).iter().filter(|o| o.changes()).count(), 2);
    // 清除数据后也记得；卸载后不记得
    e.run(Command::ClearAppData { app: "post".into() });
    let (d, _) = run_and_answer(&e, "post", true);
    assert!(says(&d).ends_with("already_sent 200  收到"), "{}", says(&d));
}

/// 确实没有发出去的、对方明确不收的，可以再来；对方出错的不行。
#[test]
fn a_refusal_can_be_tried_again() {
    let s = site();
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', text: 'x', once: 'k' }}));"
    );
    e.enable(sender("post", &body));
    choose(&e, "post", KEY, Choice::Allow);
    for (answered, says_, asks) in [
        ("429 Too Many Requests", "sent 429  ", 0),
        ("400 Bad Request", "sent 400  ", 0),
        ("500 Internal Server Error", "sent 500  ", 0),
        ("502 Bad Gateway", "sent 502  ", 1),
        ("204 No Content", "sent 204  ", 1),
        ("204 No Content", "already_sent 204  ", 0),
    ] {
        page(&s, "/hook", &answer(answered, ""));
        let (d, asked) = run_and_answer(&e, "post", true);
        assert_eq!((says(&d), asked.len()), (says_, asks), "{answered}");
    }
    assert_eq!(hits(&s), 5);

    // 没有人在听：没有发出去
    let e = online(&s, |o| {
        o.net.test_server = Some("127.0.0.1:1".parse().unwrap());
    });
    e.enable(sender("post", &body));
    choose(&e, "post", KEY, Choice::Allow);
    for _ in 0..2 {
        let d = e.trigger("post");
        assert!(says(&d).starts_with("network"), "{}", says(&d));
        assert!(says(&d).contains("没有提交"));
        assert_eq!(sent(&d)[0].status, OperationStatus::Failed);
    }
}

/// 没等到答复，之后批准并重新运行：前面发过的不再发。
#[test]
fn a_rerun_does_not_send_twice() {
    let s = site();
    page(&s, "/one", &answer("200 OK", "一"));
    page(&s, "/two", &answer("200 OK", "二"));
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let e = online(&s, |o| {
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    let mut m = sender("post", "").manifest;
    m.permissions.insert(
        "net.send".into(),
        serde_json::from_value(json!(["a.example.com", "c.example.com"])).unwrap(),
    );
    let body = format!(
        "{TELL} const send = (site: string, path: string) => tell(() => net.send({{ url: `http://${{site}}.example.com${{path}}`, method: 'POST', text: 'x' }}));
        return [await send('a', '/one'), await send('a', '/one'), await send('c', '/two')].join('|');"
    );
    let mut p = package("post", 1, json!({}), &actor(&only_by_hand(&body)));
    p.manifest = m;
    e.enable(p);
    // 一个网站不用问，另一个要问而人不在
    choose(&e, "post", KEY, Choice::Allow);
    here.store(false, Ordering::SeqCst);
    let d = e.trigger("post");
    assert!(
        says(&d).starts_with("sent 200  一|sent 200  一|denied"),
        "{}",
        says(&d)
    );
    assert_eq!(hits(&s), 2);
    // 先不批准，重新运行：还是没等到
    let d = rerun(&e, &only(&e), false);
    assert!(
        says(&d).starts_with("already_sent 200  一|already_sent 200  一|denied"),
        "{}",
        says(&d)
    );
    // 再批准：是第二层的重新运行，也认得最初那次
    let d = rerun(&e, &only(&e), true);
    assert_eq!(
        says(&d),
        "already_sent 200  一|already_sent 200  一|sent 200  二"
    );
    assert_eq!(hits(&s), 3);
    // 另一次触发是另一回事
    here.store(true, Ordering::SeqCst);
    run_and_answer(&e, "post", true);
    assert_eq!(hits(&s), 6);
}

/// 计划执行到一半系统没了：重新预演时，发过的不列，不知道的写明。
#[test]
fn an_interrupted_plan_does_not_send_twice() {
    let s = site();
    for p in ["/a", "/b", "/c"] {
        page(&s, p, &answer("200 OK", ""));
    }
    let mut e = online(&s, |_| {});
    let body = "for (const p of ['/a', '/a', '/b', '/c']) await net.send({ url: 'http://a.example.com' + p, method: 'POST' });";
    let m = json!({"permissions": {"net.send": ["a.example.com"]}});
    e.install(package("post", 1, m, &actor(body)));
    e.confirm_permissions("post");
    let p = e.preview("post");
    assert_eq!(p.items.len(), 4);
    // 像是做完第一个、第三个发到一半时断了
    let store = |e: &Env, sql: &str| {
        let store = &e.sys().core().store;
        store.tx(|tx| tx.execute(sql, [])).unwrap()
    };
    let key = |n: usize| {
        p.items[n].preview.check["key"]
            .as_str()
            .unwrap()
            .to_string()
    };
    for (n, state) in [(0, "done"), (2, "unknown")] {
        let sql = format!(
            "INSERT INTO sends(app, key, request, time, state, status, service_key) VALUES('post', '{}', {n}, {T0}, '{state}', 200, 'k')",
            key(n)
        );
        store(&e, &sql);
    }
    store(&e, "UPDATE plans SET status = 'executing'");
    e.restart();
    e.fail(Command::ConfirmPlan { plan: p.id });
    let p = e.preview("post");
    let shown: Vec<_> = (p.items.iter())
        .map(|i| i.preview.summary.contains("不知道有没有成功"))
        .collect();
    assert_eq!(shown, [false, true, false], "{:#?}", p.items);
    // 看了没确认，再预演一次也一样
    let p = e.preview("post");
    assert_eq!(p.items.len(), 3);
    let r = e.confirm(p.id);
    assert_eq!(
        (r.done.len(), r.skipped.len(), hits(&s)),
        (3, 0, 3),
        "{r:?}"
    );
    // 做完以后，下一份计划是新的
    assert_eq!(e.preview("post").items.len(), 4);
}

#[test]
fn the_number_of_sends_is_limited() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |o| {
        o.limits.sends = 3;
        o.limits.sends_per_day = 5;
    });
    let body = format!(
        "{TELL} const out = [];
        for (const n of [1, 2, 3, 4]) out.push((await tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: n }}))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    e.enable(sender("post", &body));
    choose(&e, "post", KEY, Choice::Allow);
    assert_eq!(says(&e.trigger("post")), "sent sent sent limit_exceeded");
    let d = e.trigger("post");
    assert_eq!(says(&d), "sent sent limit_exceeded limit_exceeded");
    assert_eq!(hits(&s), 5);
    e.days_pass(2);
    assert!(says(&e.trigger("post")).starts_with("sent"));
}

/// 密钥只在发出的请求里；对方送回来的、连不上时的说明里都没有。
#[test]
fn a_key_never_leaves_the_request() {
    const SECRET: &str = "sk-test/ABCdef+123456";
    let s = site();
    page(
        &s,
        "/hook",
        &format!(
            "HTTP/1.1 201 Created\r\nlocation: http://a.example.com/{SECRET}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n你的密钥是 {SECRET}",
            SECRET.len() + "你的密钥是 ".len()
        ),
    );
    page(&s, "/close", "close");
    let e = online(&s, |_| {});
    let secret = Command::SetSecret {
        id: None,
        title: "测试".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue(SECRET.into())),
    };
    let Response::Secret(k) = e.run(secret) else {
        panic!()
    };
    let how = [
        (
            "head",
            json!({"header": "Authorization", "prefix": "Bearer "}),
        ),
        ("ask", json!({"query": "key"})),
        ("bad", json!({"header": "Notion-Version"})),
    ];
    let body = format!(
        "{TELL} const out = [];
        for (const [site, p] of [['a', '/hook'], ['a', '/close'], ['c', '/hook']])
          out.push(await tell(() => net.send({{ url: `http://${{site}}.example.com${{p}}`, method: 'POST', text: 'x',
            headers: {{ 'Notion-Version': '1' }}, secret: context.settings.key }})));
        return out.join('|');"
    );
    for (id, how) in how {
        let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
            "settings": {"key": {"title": "密钥", "type": "secret", "required": true, "send_to": "a.example.com", "send_as": how}},
            "permissions": {"net.send": ["a.example.com", "c.example.com"]}});
        e.install(package(id, 1, m, &actor(&only_by_hand(&body))));
        e.run(Command::SetSettings {
            app: id.into(),
            values: [("key".to_string(), k.id.clone())].into(),
        });
        e.finish_pending(id);
        let (d, asked) = run_and_answer(&e, id, true);
        let said = says(&d);
        let shown = format!("{asked:?}{d:?}");
        assert!(
            !shown.contains(SECRET) && !shown.contains("ABCdef%2B"),
            "{shown}"
        );
        if id == "bad" {
            assert!(
                said.starts_with("invalid_args") && asked.is_empty(),
                "{said}"
            );
            continue;
        }
        assert!(said.starts_with("sent 201 http://a.example.com/"), "{said}");
        assert!(said.contains("|uncertain:"), "{said}");
        let last = said.split('|').next_back().unwrap();
        assert!(last.starts_with("denied"), "密钥只能发给登记的网站：{last}");
        assert_eq!(asked.len(), 2);
        assert!(
            asked[0].detail.contains(&format!("（密钥 {}）", k.id)),
            "{}",
            asked[0].detail
        );
    }
    let raw = s.raw.lock().unwrap().clone();
    assert_eq!(raw.len(), 4);
    assert!(raw[0].contains(&format!("Bearer {SECRET}")));
    assert!(raw[2].contains("key=sk-test%2FABCdef%2B123456"));
    assert!(
        e.left("ABCdef").iter().all(|f| f == "secrets.json"),
        "{:?}",
        e.left("ABCdef")
    );
}

/// 别的应用请求它时，两头的开关都管。
#[test]
fn both_ends_are_checked_when_another_app_asks() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let provides = json!({"post.send": {"actor": "main", "description": "代发", "request": {"type": "object"}, "reply": {}}});
    let m = json!({"provides": provides, "permissions": {"net.send": ["a.example.com"]}});
    let body = format!(
        "{TELL} if (message.kind !== 'request') return;
        return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: message.args }}));"
    );
    e.enable(package("post", 1, m, &actor(&body)));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"post.send": true, "fs.list": ["~/Downloads"]}});
    let r = e.install(package(
        "ask",
        1,
        m,
        &actor(&only_by_hand(
            "try { return String(await request('post.send@1', { x: 1 })); } catch (e: any) { return e.code + e.message; }",
        )),
    ));
    let risks = &r.review.risks;
    assert!(
        risks.iter().any(|r| r.contains("可能经这些应用发到网上")),
        "{risks:?}"
    );
    e.finish_pending("ask");
    let (d, asked) = run_and_answer(&e, "ask", true);
    assert!(says(&d).starts_with("sent"), "{}", says(&d));
    assert_eq!(
        (asked.len(), asked[0].askers.clone()),
        (1, vec!["ask".to_string()])
    );
    // 那一头不允许
    choose(&e, "post", KEY, Choice::Allow);
    choose(&e, "ask", "post.send@1", Choice::Deny);
    e.trigger("ask");
    assert_eq!(hits(&s), 1);
    choose(&e, "ask", "post.send@1", Choice::Allow);
    e.trigger("ask");
    assert_eq!(hits(&s), 2, "两头都允许");
    choose(&e, "post", KEY, Choice::Deny);
    assert!(says(&e.trigger("ask")).contains("没有得到允许"));
    assert_eq!(hits(&s), 2);
}

#[test]
fn risks_name_where_contents_may_go() {
    let e = Env::new();
    let m = json!({
        "llm_uses": {"u": {"title": "整理"}},
        "settings": {"f": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"net.send": ["a.example.com"], "net.get": ["b.example.com"], "fs.read": [{"setting": "f"}]}});
    e.install(package("x", 1, m, &actor("")));
    e.run(Command::SetSettings {
        app: "x".into(),
        values: [("f".to_string(), "~/Downloads".to_string())].into(),
    });
    let r = e.permissions("x");
    for want in [
        "读到的内容可能发给 a.example.com、b.example.com",
        "从 b.example.com 读到的内容和模型的回答可能提交给 a.example.com",
    ] {
        assert!(
            r.risks.iter().any(|x| x.contains(want)),
            "{want}：{:?}",
            r.risks
        );
    }
    // 收紧以后走不通；它本来就先问，也算在“会放开什么”里
    let i = r.items.iter().find(|i| i.key == KEY).unwrap();
    assert!(i.opens.iter().any(|o| o.contains("可能提交给")), "{i:?}");
}
