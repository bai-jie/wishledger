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
    auto_allowed::{AgreedHow, AutoWhat, Really},
    secrets::SecretValue,
    sends::{Always, PerDay},
    switches::AutoSends,
    timeline::{Operation, TimelineEntry},
};

mod addresses;
mod handed;
mod limits;
pub(super) mod others;
mod terms;

pub(super) const KEY: &str = "net.send:a.example.com";

fn online(s: &Site, f: impl FnOnce(&mut SystemOptions)) -> Env {
    Env::with(|o| {
        o.net.test_server = Some(s.addr);
        o.net.timeout = Duration::from_millis(700);
        can_answer(o);
        // 一次提交很多条的，机器忙时那里定的两秒不够
        o.limits.run_time = Duration::from_secs(20);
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
pub(super) fn run_and_answer(e: &Env, app: &str, allow: bool) -> (RunDetail, Vec<PendingApproval>) {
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
                    always: None,
                    optional: None,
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
    assert!(p.whole_run.is_some() && p.send.is_some());
    assert!(p.basis.contains("每次都要问你"), "{}", p.basis);
    assert!(!p.truncated);
    assert!(p.summary.contains("向 a.example.com 提交"), "{}", p.summary);
    assert_eq!(
        p.detail,
        "POST http://a.example.com/hook?x=1\nNotion-Version: 2022-06-28\nContent-Type: application/json\n\n\
         {\n  \"n\": 1,\n  \"text\": \"买菜\u{202e}\"\n}\n"
    );
    let names: Vec<_> = p.items.iter().flat_map(|x| &x.items).collect();
    assert!(
        p.items.as_ref().unwrap().why.is_some(),
        "有看不见的字符的不逐项列"
    );
    assert!(
        names.is_empty() && p.summary.ends_with("，不带密钥"),
        "{}",
        p.summary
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

    // 拒绝的不发
    let (d, _) = run_and_answer(&e, "post", false);
    assert!(says(&d).starts_with("denied"), "{}", says(&d));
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
    let llm = (all.iter().map(|r| &r.rule)).find(|r| r.spec.outcome == ask(ASK_LLM));
    e.run(Command::RemoveRule {
        id: llm.unwrap().id,
    });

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
        per_day: None,
        lasts: None,
        only_action: None,
        active: false,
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

/// 给用户看的全文里，内容不能冒充别的项、别的行；网址写成真的会去的那个。
#[test]
fn contents_cannot_pose_as_something_else() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const out = [];
        for (const a of [
          {{ form: {{ a: '1\\nb = 2', 'c\\n\"d\" = \"4': '3\\r' }} }},
          {{ json: {{ 'x\": 1,\\n\"y': '1\\n}}' }} }},
          {{ url: 'http://A.example.com/ho\\nok?q=买 菜\\u202e\"\\nHost: b#x', text: 'x' }},
          {{ url: 'http://a.example.com\\\\@b.example.com/hook', text: 'x' }},
          {{ url: 'http://а.example.com/hook', text: 'x' }},
          {{ headers: {{ Accept: 'a\\u202eb' }}, text: 'x' }}, {{ headers: {{ 'Accept\\nX': 'a' }}, text: 'x' }},
        ]) out.push((await tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', ...a }} as any))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    e.enable(sender("post", &body));
    let (d, asked) = run_and_answer(&e, "post", true);
    assert_eq!(
        says(&d),
        "sent sent sent sent denied invalid_args invalid_args",
        "{d:#?}"
    );
    let shown: Vec<_> = asked.iter().map(|p| &*p.detail).collect();
    assert_eq!(
        shown[0],
        "POST http://a.example.com/hook\nContent-Type: application/x-www-form-urlencoded\n\n\
         \"a\" = \"1\\nb = 2\"\n\"c\\n\\\"d\\\" = \\\"4\" = \"3\\r\"\n"
    );
    assert!(
        shown[1].ends_with("\n\n{\n  \"x\\\": 1,\\n\\\"y\": \"1\\n}\"\n}\n"),
        "{}",
        shown[1]
    );
    let first = |i: usize| shown[i].lines().next().unwrap();
    assert_eq!(
        first(2),
        "POST http://a.example.com/hook?q=%E4%B9%B0%20%E8%8F%9C%E2%80%AE%22Host:%20b"
    );
    assert_eq!(first(3), "POST http://a.example.com/@b.example.com/hook");
    // 发出的和看到的是同一个网址
    let raw = s.raw.lock().unwrap().clone();
    assert_eq!(raw.len(), 4);
    for (raw, shown) in raw.iter().zip(&shown) {
        let path = shown.lines().next().unwrap();
        let path = path.strip_prefix("POST http://a.example.com").unwrap();
        assert!(
            raw.starts_with(&format!("POST {path} HTTP/1.1\r\n")),
            "{raw}"
        );
        assert!(
            raw.to_lowercase().contains("\r\nhost: a.example.com\r\n"),
            "{raw}"
        );
    }
    assert!(
        raw[0].ends_with("\r\n\r\na=1%0Ab+%3D+2&c%0A%22d%22+%3D+%224=3%0D"),
        "{}",
        raw[0]
    );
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
        p.items[0]
            .preview
            .detail
            .ends_with("\n\n\"a\" = \"1 2\"\n\"b\" = \"&\"\n"),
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

/// 服务回了 200，正文里说没有收下：编号不占用。没说的、看不懂的都算收下了。
#[test]
fn a_refusal_may_be_said_only_in_the_body() {
    let s = site();
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', text: 'x',
          once: context.settings.once, accepted_if: {{ code: 0 }} }}));"
    );
    let mut p = sender("post", &body);
    let once = json!({"once": {"title": "编号", "required": true}});
    p.manifest.settings = serde_json::from_value(once).unwrap();
    e.install(p);
    let set = |once: &str| {
        e.run(Command::SetSettings {
            app: "post".into(),
            values: [("once".to_string(), once.to_string())].into(),
        });
    };
    set("一");
    e.finish_pending("post");
    choose(&e, "post", KEY, Choice::Allow);
    let (mut n, mut now) = (0, "一");
    for (once, status, got, says_) in [
        (
            "一",
            "200 OK",
            "{\"code\":19024}",
            "sent 200  {\"code\":19024}",
        ),
        (
            "一",
            "200 OK",
            "{\"code\":\"0\"}",
            "sent 200  {\"code\":\"0\"}",
        ),
        (
            "一",
            "200 OK",
            "{\"code\":0.0,\"x\":1}",
            "sent 200  {\"code\":0.0,\"x\":1}",
        ),
        (
            "一",
            "200 OK",
            "",
            "already_sent 200  {\"code\":0.0,\"x\":1}",
        ),
        ("二", "200 OK", "{}", "sent 200  {}"),
        ("二", "200 OK", "", "already_sent 200  {}"),
        ("三", "200 OK", "好", "sent 200  好"),
        ("三", "200 OK", "", "already_sent 200  好"),
        (
            "四",
            "201 Created",
            "[{\"code\":1}]",
            "sent 201  [{\"code\":1}]",
        ),
        ("四", "200 OK", "", "already_sent 201  [{\"code\":1}]"),
        // 出错的不看正文：不知道做了没有
        (
            "五",
            "500 Internal Server Error",
            "{\"code\":1}",
            "sent 500  {\"code\":1}",
        ),
        ("五", "200 OK", "", "denied: 没有得到允许"),
    ] {
        if once != now {
            set(once);
            e.finish_pending("post");
            now = once;
        }
        page(&s, "/hook", &answer(status, got));
        let (d, _) = run_and_answer(&e, "post", false);
        assert!(says(&d).starts_with(says_), "{once} {got}：{}", says(&d));
        n += usize::from(says_.starts_with("sent"));
        assert_eq!(hits(&s), n, "{once} {got}");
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

/// 一次运行里提交 `n` 条，把结果连起来。
fn many(id: &str, n: u32) -> Package {
    let body = format!(
        "{TELL} const out = [];
        for (let n = 1; n <= {n}; n++) out.push((await tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: n }}))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    sender(id, &body)
}

const ONCE: (bool, Option<Always>) = (false, None);
const RUN: (bool, Option<Always>) = (true, None);

pub(super) fn always(most: Option<u32>) -> (bool, Option<Always>) {
    (false, Some(every(most)))
}

/// 以后都允许，只选了次数。
fn every(most: Option<u32>) -> Always {
    Always {
        most,
        lasts: None,
        only_action: None,
    }
}

fn agree(p: &PendingApproval, (whole_run, always): (bool, Option<Always>)) -> Command {
    Command::Answer {
        id: p.id,
        digest: p.digest.clone(),
        allow: true,
        note: String::new(),
        whole_run,
        always,
        optional: None,
    }
}

/// 触发，依次照 `ways` 批准，后面的都拒绝；返回问了哪些。
fn run_and_agree(
    e: &Env,
    app: &str,
    ways: &[(bool, Option<Always>)],
) -> (RunDetail, Vec<PendingApproval>) {
    agree_during(e, || e.trigger(app), ways)
}

fn agree_during(
    e: &Env,
    run: impl FnOnce() -> RunDetail + Send,
    ways: &[(bool, Option<Always>)],
) -> (RunDetail, Vec<PendingApproval>) {
    std::thread::scope(|s| {
        let t = s.spawn(run);
        let mut seen: Vec<PendingApproval> = vec![];
        while !t.is_finished() {
            for p in pending(e) {
                if seen.iter().any(|x| x.id == p.id) {
                    continue;
                }
                let c = match ways.get(seen.len()) {
                    Some(how) => agree(&p, *how),
                    None => Command::Answer {
                        id: p.id,
                        digest: p.digest.clone(),
                        allow: false,
                        note: String::new(),
                        whole_run: false,
                        always: None,
                        optional: None,
                    },
                };
                e.run(c);
                seen.push(p);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (t.join().unwrap(), seen)
    })
}

fn auto(e: &Env, app: &str) -> AutoSends {
    let r = e.permissions(app);
    let i = r.items.into_iter().find(|i| i.key == KEY).unwrap();
    i.auto.unwrap()
}

/// 这次运行里都允许：只管这一次、这个网站，用完一批再问。
#[test]
fn agreeing_to_the_whole_run() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    e.enable(many("post", 23));
    let (d, asked) = run_and_agree(&e, "post", &[RUN, ONCE]);
    assert_eq!(says(&d), format!("{}denied", "sent ".repeat(22)), "{d:#?}");
    assert_eq!(asked.len(), 3, "第 1 条、用完 20 次以后的两条");
    let offer = asked[0].send.as_ref().unwrap();
    assert_eq!((&*offer.site, offer.batch), ("a.example.com", 20));
    assert!(offer.always && offer.notes.iter().any(|n| n.contains("收不回")));
    assert!(asked[1].basis.contains("已经用完"), "{}", asked[1].basis);
    let ops = sent(&d);
    let how = &ops[1].asked.last().unwrap().reason;
    assert!(how.contains("这次运行里这一条都允许"), "{how}");
    // 逐条批准的不算
    assert_eq!(auto(&e, "post").used, 20);
    // 下一次运行又要问；开关没有变
    let (_, asked) = run_and_agree(&e, "post", &[]);
    assert!(!asked.is_empty());
    assert_eq!(hits(&s), 22);

    // 别的网站不算
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com", "b.example.com"]}});
    let body = format!(
        "{TELL} const out = [];
        for (const x of 'aabb') out.push((await tell(() => net.send({{ url: `http://${{x}}.example.com/hook`, method: 'POST' }}))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    e.enable(package("two", 1, m, &actor(&only_by_hand(&body))));
    let (d, asked) = run_and_agree(&e, "two", &[RUN]);
    assert_eq!(says(&d), "sent sent denied denied");
    assert!(asked[1].summary.contains("b.example.com"));
}

/// 以后都允许：和权限开关是同一个；次数到了就回到每次问，不报错。
#[test]
fn agreeing_from_now_on() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let mut e = online(&s, |o| o.limits.many_sends = 9);
    e.enable(many("post", 5));
    assert_eq!(auto(&e, "post").terms.per_day.most, Some(20), "默认的");
    let (d, asked) = run_and_agree(&e, "post", &[always(Some(3)), ONCE]);
    assert_eq!(says(&d), "sent sent sent sent sent");
    assert_eq!(asked.len(), 2, "第 1 条是批准的，自动 3 条，第 5 条再问");
    assert!(
        asked[1].basis.contains("已经自动提交 3 次，到了你定的上限"),
        "{}",
        asked[1].basis
    );
    // 批准页上直接写着
    let again = |p: &PendingApproval| p.send.as_ref().and_then(|s| s.again.clone());
    assert_eq!(again(&asked[0]), None);
    assert_eq!(
        again(&asked[1]).as_deref(),
        Some("24 小时内已经自动提交 3 次，到了你定的上限，所以又问你")
    );
    let ops = sent(&d);
    let basis = ops[2].basis.as_ref().unwrap();
    assert!(basis.contains("第 2 次，最多 3 次"), "{basis}");
    let i = e.permissions("post").items;
    let i = i.iter().find(|i| i.key == KEY).unwrap();
    assert_eq!(i.choice, Choice::Allow);
    let now = auto(&e, "post");
    assert_eq!((now.terms.per_day.most, now.used), (Some(3), 3));

    // 重启、改系统时间都不会清掉次数
    e.restart();
    let first_asked = |e: &Env| {
        let (d, asked) = run_and_agree(e, "post", &[]);
        says(&d).starts_with("denied") && !asked.is_empty()
    };
    assert!(first_asked(&e));
    e.clock.fetch_sub(5 * 86_400_000, Ordering::SeqCst);
    assert!(first_asked(&e), "往回改");
    e.clock.fetch_add(9 * 86_400_000, Ordering::SeqCst);
    assert!(first_asked(&e), "一下子往后跳");
    e.clock.fetch_sub(4 * 86_400_000, Ordering::SeqCst);
    assert!(first_asked(&e), "改回来");
    let before = hits(&s);
    e.days_pass(2);
    assert_eq!(auto(&e, "post").used, 0);
    let (d, asked) = run_and_agree(&e, "post", &[]);
    assert_eq!(says(&d), "sent sent sent denied denied");
    assert_eq!((asked.len(), hits(&s) - before), (2, 3));

    // 改次数：在开关里改，或者再批准时改
    let set = |most| Command::SetPermission {
        app: "post".into(),
        of: KEY.into(),
        choice: Choice::Allow,
        seen: None,
        per_day: Some(PerDay { most }),
        lasts: None,
        only_action: None,
        active: false,
    };
    e.run(set(Some(4)));
    let (d, _) = run_and_agree(&e, "post", &[]);
    assert_eq!(says(&d), "sent denied denied denied denied");
    let (d, asked) = run_and_agree(&e, "post", &[always(None)]);
    assert_eq!(says(&d), "sent sent sent sent sent", "不限");
    assert_eq!((asked.len(), auto(&e, "post").used), (1, 8));
    // 特别多时只通知、不拦；一天最多一次，重启了也是
    let told = |e: &Env| {
        let all = e.note_titles();
        all.iter()
            .filter(|t| t.contains("自动提交了很多次"))
            .count()
    };
    assert_eq!(told(&e), 0);
    for n in [13, 18] {
        let (d, asked) = run_and_agree(&e, "post", &[]);
        assert_eq!(says(&d), "sent sent sent sent sent");
        assert_eq!((asked.len(), auto(&e, "post").used, told(&e)), (0, n, 1));
        e.restart();
    }
    let note = e.notes.lock().unwrap().last().unwrap().clone();
    assert_eq!(note.title, "应用“post”（post）自动提交了很多次");
    assert!(note.body.contains("已经往网站自动提交 9 次"), "{note:?}");
    e.days_pass(2);
    for n in [1, 2] {
        run_and_agree(&e, "post", &[]);
        assert_eq!((auto(&e, "post").used, told(&e)), (n * 5, n as usize));
    }
    // 自己填的次数很大，也一样
    e.fail(set(Some(1_000_001)));
    e.run(set(Some(1_000_000)));

    // 改回每次问，马上有效；再放开时次数不会重新数
    choose(&e, "post", KEY, Choice::Ask);
    let asked = run_and_agree(&e, "post", &[ONCE, ONCE]).1;
    assert_eq!(asked.len(), 5);
    assert!(asked.iter().all(|p| again(p).is_none()), "不是因为次数");
    choose(&e, "post", KEY, Choice::Allow);
    e.run(set(Some(10)));
    assert_eq!(auto(&e, "post").used, 10);
    assert!(first_asked(&e));
}

/// 不限次数时，写错了不停地提交的应用，靠一般的限制停下来：一次运行的请求数、
/// 10 分钟内由事件启动几次、写进账本多少。
#[test]
fn a_runaway_sender_is_stopped_by_the_general_limits() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let sender = |e: &Env, n| {
        e.enable(many("post", n));
        let seen = e.permissions("post").items;
        let seen = seen.iter().find(|i| i.key == KEY).unwrap().seen.clone();
        e.run(Command::SetPermission {
            app: "post".into(),
            of: KEY.into(),
            choice: Choice::Allow,
            seen,
            per_day: Some(PerDay { most: None }),
            lasts: None,
            only_action: None,
            active: false,
        });
    };
    // 停下来以后再启动会被拒绝，写着为什么
    let start = |e: &Env| {
        let c = Command::Trigger { app: "post".into() };
        e.sys().execute(c).err().map(|e| e.message)
    };

    // 一次运行里不停地提交：到了请求数就中止
    let e = online(&s, |o| o.limits.requests = 30);
    sender(&e, 1000);
    let d = e.trigger("post");
    assert!(
        d.entry.error.as_ref().unwrap().contains("请求超过 30 个"),
        "{d:#?}"
    );
    assert_eq!(hits(&s), 30);

    // 每次只提交几条、启动得很密
    let e = online(&s, |o| o.limits.runs_per_window = 3);
    sender(&e, 1);
    let before = hits(&s);
    let why = (0..50).find_map(|_| start(&e)).unwrap();
    assert!(why.contains("超过 3 次"), "{why}");
    assert_eq!(hits(&s) - before, 3);
    assert_eq!(e.app("post").status, AppStatus::Paused);

    // 启动得没那么密，一次提交很多：按写进账本的大小。每次提交再小，也要记这么多
    let e = online(&s, |o| o.limits.app_bytes = 60_000);
    sender(&e, 20);
    let before = hits(&s);
    let later = || {
        e.clock.fetch_add(600_001, Ordering::SeqCst);
        e.sys().core().check_clock().unwrap();
        start(&e)
    };
    let why = (0..50).find_map(|_| later()).unwrap();
    assert!(why.contains("写进账本的内容超过"), "{why}");
    assert_eq!(e.app("post").status, AppStatus::Paused);
    let bytes = e.sys().core().store.app_bytes("post", 0).unwrap();
    let each = bytes / (hits(&s) - before) as u64;
    println!("每次提交写进账本 {each} 字节");
    assert!((500..5000).contains(&each), "{each}");
}

/// 不能选的时候。
#[test]
fn what_cannot_be_agreed_to() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    page(&s, "/close", "close");
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const out = [];
        for (const p of ['close', 'close', 'hook']) out.push((await tell(() => net.send({{ url: `http://a.example.com/${{p}}`, method: 'POST', once: p }}))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    e.enable(sender("post", &body));
    std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("post"));
        let p = wait_pending(&e);
        let mut bad = vec![
            agree(&p, (true, Some(every(Some(1))))),
            agree(&p, always(Some(0))),
            agree(&p, always(Some(1_000_001))),
        ];
        let mut no = agree(&p, always(Some(1)));
        if let Command::Answer { allow, .. } = &mut no {
            *allow = false;
        }
        bad.push(no);
        for c in bad {
            assert_eq!(e.fail(c.clone()).code, CommandErrorCode::Invalid, "{c:?}");
        }
        let mut other = agree(&p, always(Some(1)));
        if let Command::Answer { digest, .. } = &mut other {
            *digest = "x".into();
        }
        assert_eq!(e.fail(other).code, CommandErrorCode::Stale);
        let i = e.permissions("post").items;
        let i = i.iter().find(|i| i.key == KEY).unwrap();
        assert_eq!(i.choice, Choice::Ask, "没有成的都不能放开");

        // 上次不知道有没有成功的，总要单独问：批准过“都允许”也不算
        e.run(agree(&p, always(Some(9))));
        while pending(&e).iter().any(|x| x.id == p.id) {}
        let p = wait_pending(&e);
        assert!(p.summary.contains("不知道有没有成功"), "{}", p.summary);
        assert!(p.whole_run.is_none() && p.send.is_none());
        for how in [RUN, always(Some(1))] {
            assert_eq!(e.fail(agree(&p, how)).code, CommandErrorCode::Invalid);
        }
        e.run(agree(&p, ONCE));
        assert_eq!(says(&run.join().unwrap()), "uncertain uncertain sent");
    });
    assert_eq!(hits(&s), 3);
    // 成功过的不再发，也不算次数
    let used = auto(&e, "post").used;
    let (d, asked) = run_and_agree(&e, "post", &[ONCE, ONCE]);
    assert_eq!(says(&d), "uncertain uncertain already_sent");
    assert_eq!((asked.len(), auto(&e, "post").used), (2, used));

    // 有规则要求先问的，“以后都允许”没有用，不给选
    e.enable(many("two", 2));
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: ASK_USER.into(),
            },
            app: None,
            capability: Some("net.send".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    let (_, asked) = run_and_agree(&e, "two", &[RUN]);
    assert_eq!(asked.len(), 1);
    assert!(!asked[0].send.as_ref().unwrap().always);

    // 漏写次数不能当成不限
    let x = json!({"command": "answer", "id": 1, "digest": "x", "allow": true, "always": {}});
    assert!(serde_json::from_value::<Always>(x["always"].clone()).is_err());
}

/// 模型的审批规则和“以后都允许”一起时，模型同意的也算次数；几个一起来不会超过。
#[test]
fn counting_with_a_model_and_all_at_once() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let (e, f) = (online(&s, |_| {}), Fake::new());
    f.add(&e);
    let body = format!(
        "{TELL} const all = await Promise.all([1, 2, 3, 4, 5, 6].map((n) => tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: n }}))));
        return all.map((x) => x.split(/[ :]/)[0]).sort().join(' ');"
    );
    e.enable(sender("post", &body));
    let seen = e.permissions("post").items;
    let seen = seen.iter().find(|i| i.key == KEY).unwrap().seen.clone();
    e.run(Command::SetPermission {
        app: "post".into(),
        of: KEY.into(),
        choice: Choice::Allow,
        seen,
        per_day: Some(PerDay { most: Some(2) }),
        lasts: None,
        only_action: None,
        active: false,
    });
    let (d, asked) = run_and_agree(&e, "post", &[]);
    assert_eq!(says(&d), "denied denied denied denied sent sent");
    assert_eq!((asked.len(), hits(&s)), (4, 2));

    e.enable(many("two", 3));
    let seen = e.permissions("two").items;
    let seen = seen.iter().find(|i| i.key == KEY).unwrap().seen.clone();
    e.run(Command::SetPermission {
        app: "two".into(),
        of: KEY.into(),
        choice: Choice::Allow,
        seen,
        per_day: Some(PerDay { most: Some(1) }),
        lasts: None,
        only_action: None,
        active: false,
    });
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: ASK_LLM.into(),
            },
            app: Some("two".into()),
            capability: Some("net.send".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    for _ in 0..3 {
        f.says("{\"answer\":\"allow\",\"reason\":\"行\"}");
    }
    let (d, asked) = run_and_agree(&e, "two", &[]);
    assert_eq!(says(&d), "sent denied denied", "{d:#?}");
    assert_eq!((asked.len(), auto(&e, "two").used), (2, 1));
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
        address: false,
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
    // 提交的那一头以后都允许，请求的那一头不允许
    let (d, asked) = run_and_agree(&e, "ask", &[always(None)]);
    assert!(says(&d).starts_with("sent") && asked.len() == 1);
    choose(&e, "ask", "post.send@1", Choice::Deny);
    e.trigger("ask");
    assert_eq!(hits(&s), 2);
    choose(&e, "ask", "post.send@1", Choice::Allow);
    e.trigger("ask");
    assert_eq!(hits(&s), 3, "两头都允许");
    choose(&e, "post", KEY, Choice::Deny);
    assert!(says(&e.trigger("ask")).contains("没有得到允许"));
    assert_eq!(hits(&s), 3);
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
    // 图片也一样：直接提交，或先给模型看、再提交它的回答
    let m = json!({
        "llm_uses": {"u": {"title": "认字"}},
        "settings": {"f": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"net.send": ["a.example.com"], "fs.read_image": [{"setting": "f"}]}});
    e.install(package("y", 1, m, &actor("")));
    e.run(Command::SetSettings {
        app: "y".into(),
        values: [("f".to_string(), "~/Downloads".to_string())].into(),
    });
    let y = e.permissions("y");
    for want in [
        "既能读文件内容又能联网：读到的内容可能发给 a.example.com",
        "模型的回答可能提交给 a.example.com",
    ] {
        assert!(
            y.risks.iter().any(|x| x.contains(want)),
            "{want}：{:?}",
            y.risks
        );
    }
    // 收紧以后走不通；它本来就先问，也算在“会放开什么”里
    let i = r.items.iter().find(|i| i.key == KEY).unwrap();
    assert!(i.opens.iter().any(|o| o.contains("可能提交给")), "{i:?}");
}

/// “自动同意”：选了以后都允许的列得到；到了次数、换了网站、收回以后不再算。
#[test]
fn sends_agreed_to_are_listed() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let (e, f) = (online(&s, |_| {}), Fake::new());
    f.add(&e);
    let list = |e: &Env| match e.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => a,
        r => panic!("{r:?}"),
    };
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"to": {"title": "地址", "type": "url", "required": true}},
        "permissions": {"net.send": [{"setting": "to"}]}});
    let body = format!(
        "{TELL} return (await tell(() => net.send({{ url: context.settings.to.replace('https', 'http'), method: 'POST' }}))).split(/[ :]/)[0];"
    );
    e.install(package("post", 1, m, &actor(&only_by_hand(&body))));
    let to = |site: &str| {
        e.run(Command::SetSettings {
            app: "post".into(),
            values: [("to".to_string(), format!("https://{site}/hook"))].into(),
        });
        e.finish_pending("post");
    };
    to("a.example.com");
    // 默认每次都问：不列，也不算用户收紧的
    let a = list(&e);
    assert!(a.sends.is_empty() && a.apps.is_empty(), "{a:?}");

    e.clock.fetch_add(1000, Ordering::SeqCst);
    let (d, asked) = run_and_agree(&e, "post", &[always(Some(2))]);
    assert_eq!((says(&d), asked.len()), ("sent", 1));
    let one = |e: &Env| {
        let mut a = list(e);
        assert_eq!(a.sends.len(), 1, "{a:?}");
        a.sends.remove(0)
    };
    let i = one(&e);
    let AutoWhat::Send { site: at, auto, .. } = &i.what else {
        panic!()
    };
    assert_eq!((&**at, auto.terms.per_day.most), ("a.example.com", Some(2)));
    assert_eq!((i.really, i.how), (Really::Auto, AgreedHow::Approving));
    let now = e.clock.load(Ordering::SeqCst);
    assert_eq!((i.since, i.used.last, i.used.day), (Some(now), None, 0));
    for n in [1, 2] {
        e.clock.fetch_add(1000, Ordering::SeqCst);
        assert!(run_and_agree(&e, "post", &[]).1.is_empty());
        let i = one(&e);
        let last = Some(now + 1000 * n);
        assert_eq!((i.used.last, i.used.day), (last, n as u32));
    }
    // 到了次数：说明其实会问，也真的会问
    let i = one(&e);
    assert_eq!(i.really, Really::Ask);
    assert!(i.why.unwrap().contains("到了你定的上限"));
    assert_eq!(run_and_agree(&e, "post", &[]).1.len(), 1);

    let key = "net.send:@to";
    let set = |choice, most: Option<Option<u32>>| Command::SetPermission {
        app: "post".into(),
        of: key.into(),
        choice,
        seen: None,
        per_day: most.map(|most| PerDay { most }),
        lasts: None,
        only_action: None,
        active: false,
    };
    e.clock.fetch_add(1000, Ordering::SeqCst);
    e.run(set(Choice::Allow, Some(None)));
    let i = one(&e);
    assert_eq!((i.really, i.how), (Really::Auto, AgreedHow::Permission));
    assert_eq!(i.since, Some(now + 3000));

    // 交给模型决定的规则，对选过“允许”的提交才有用
    let rule = |who: &str| RuleSpec {
        outcome: Outcome::Ask {
            capability: who.into(),
        },
        app: None,
        capability: Some("net.send".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    };
    let add = |who| match e.run(Command::AddRule { rule: rule(who) }) {
        Response::RuleAdded { rule, .. } => rule.id,
        r => panic!("{r:?}"),
    };
    let id = add(ASK_LLM);
    let a = list(&e);
    assert_eq!(
        (a.model[0].really, a.sends[0].really),
        (Really::Model, Really::Model)
    );
    e.run(Command::RemoveRule { id });
    let id = add(ASK_USER);
    assert_eq!(one(&e).really, Really::Ask);
    e.run(Command::RemoveRule { id });

    // 换了网站：不再列，也真的会问；换回来又算
    to("b.example.com");
    assert!(list(&e).sends.is_empty());
    assert_eq!(run_and_agree(&e, "post", &[]).1.len(), 1);
    to("a.example.com");
    assert_eq!(one(&e).really, Really::Auto);

    // 收回以后马上会问
    e.run(set(Choice::Ask, None));
    assert!(list(&e).sends.is_empty());
    assert_eq!(run_and_agree(&e, "post", &[]).1.len(), 1);
}

/// 正在进行的“这次运行里都允许”，写明还剩几次。
#[test]
fn a_whole_run_of_sends_is_listed_with_what_is_left() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    e.enable(many("post", 22));
    let running = || match e.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => a.running,
        r => panic!("{r:?}"),
    };
    std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("post"));
        let p = wait_pending(&e);
        e.run(agree(&p, RUN));
        // 用完 20 次后又来问：这时已经不算自动同意
        let p = loop {
            if let Some(x) = pending(&e).into_iter().find(|x| x.id != p.id) {
                break x;
            }
            for i in running() {
                let AutoWhat::WholeRun { left, .. } = i.what else {
                    panic!()
                };
                assert_eq!(left.unwrap() + i.used.day, 20);
            }
        };
        assert!(running().is_empty());
        e.run(agree(&p, RUN));
        run.join().unwrap();
    });
    assert_eq!(hits(&s), 22);
}

/// 批准时逐项列出的，是从真正发出去的正文里解析的。
#[test]
fn items_shown_are_what_is_sent() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const url = 'http://a.example.com/hook'; const method = 'POST';
        await tell(() => net.send({{ url, method, json: {{ 标题: '买菜', 页: {{ 日期: '2026-12-29' }}, 备注: '1\\n金额：2' }} }}));
        await tell(() => net.send({{ url, method, form: {{ a: '1&b=2' }} }}));
        await tell(() => net.send({{ url, method, text: '{{\"a\":1}}' }}));"
    );
    e.enable(sender("post", &body));
    let (_, asked) = run_and_answer(&e, "post", true);
    let raw = s.raw.lock().unwrap().clone();
    assert_eq!((asked.len(), raw.len()), (3, 3));
    for (p, raw) in asked.iter().zip(&raw) {
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let kind = head.to_lowercase();
        let kind = kind.lines().find_map(|l| l.strip_prefix("content-type: "));
        assert_eq!(p.items, crate::send_items::list(kind.unwrap(), body));
    }
    let n = |i: usize| asked[i].items.as_ref().map(|x| x.items.len());
    assert_eq!((n(0), n(1), n(2)), (Some(4), Some(1), None));
}

/// 撤销时说清楚哪些能撤、哪些收不回；没有可撤的就不给撤销。
#[test]
fn undoing_says_what_stays_out_there() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let body = |more: &str| {
        format!(
            "await net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: 1 }}); {more} return '好';"
        )
    };
    e.enable(sender(
        "both",
        &body("await state.set({ key: 'n', value: 1 });"),
    ));
    e.enable(sender("only", &body("")));
    let (d, _) = run_and_agree(&e, "both", &[ONCE]);
    let run = d.entry.run_id.unwrap();
    let kinds = |t: &TimelineEntry| (t.undoable, t.undo_kinds.concat(), t.lasting.concat());
    let (data, sent_out) = ("保存的数据".to_string(), "提交的内容".to_string());
    assert_eq!(kinds(&d.entry), (1, data, sent_out.clone()));
    let lasting: Vec<_> = d.operations.iter().filter(|o| o.lasting).collect();
    assert_eq!(lasting.len(), 1);
    assert_eq!(lasting[0].capability, "net.send");
    // 撤销以后，提交的还在那里
    e.undo(run);
    let Response::Run(after) = e.run(Command::Run { run }) else {
        panic!()
    };
    assert_eq!(kinds(&after.entry), (0, String::new(), sent_out.clone()));

    let (d, _) = run_and_agree(&e, "only", &[ONCE]);
    assert_eq!(kinds(&d.entry), (0, String::new(), sent_out));
    // 被拒绝的没有发出去
    let (d, _) = run_and_answer(&e, "only", false);
    assert_eq!(kinds(&d.entry), (0, String::new(), String::new()));
}

/// 用户在界面里点的那一下引起的，带着那一下的名字，界面才好在原处问；别的都没有。
#[test]
fn only_what_the_tap_asks_for_is_marked() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let send =
        "await net.send({ url: 'http://a.example.com/hook', method: 'POST', json: { a: 1 } });";
    let source = format!(
        "export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act(_a: UiAction) {{ {send} await event.emit({{ type: 'post.done', payload: {{}} }}); }}
        export default async function main(message: Message) {{ {} }}",
        only_by_hand(send)
    );
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}], "ui": {"actor": "main"},
        "permissions": {"net.send": ["a.example.com"], "event.emit": ["post.done"]}});
    e.enable(package("post", 1, m, &source));
    // 那一下引起的事件又让别的应用运行：不是用户点的，照旧只在待批准里
    let m = json!({"triggers": [{"event": "post.done", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"]}});
    e.enable(package("after", 1, m, &actor(send)));
    // 启用时执行了计划里的那一次
    let before = hits(&s);

    let tapped = |tap: Option<&str>| Command::AppAct {
        picked: Default::default(),
        app: "post".into(),
        version: 1,
        action: "go".into(),
        data: Value::Null,
        values: Default::default(),
        label: "存".into(),
        tap: tap.map(Into::into),
    };
    let allow = |p: &PendingApproval| {
        e.run(Command::Answer {
            id: p.id,
            digest: p.digest.clone(),
            allow: true,
            note: String::new(),
            whole_run: false,
            always: None,
            optional: None,
        })
    };
    let one = |app: &str| {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(p) = pending(&e).into_iter().find(|p| p.app == app) {
                return p;
            }
            assert!(std::time::Instant::now() < end, "没有等到 {app} 的请求");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    std::thread::scope(|t| {
        let act = t.spawn(|| e.sys().execute(tapped(Some("t-1"))));
        let p = one("post");
        assert_eq!(p.tap.as_deref(), Some("t-1"));
        // 只决定在哪里问：看到的内容的标识和它无关
        let other = PendingApproval {
            tap: None,
            ..p.clone()
        };
        assert_eq!(
            crate::asking::digest(&p, &p.args),
            crate::asking::digest(&other, &p.args)
        );
        // 没有答复之前不发，也不算拒绝
        assert_eq!((hits(&s), pending(&e).len()), (before, 1));
        allow(&p);
        act.join().unwrap().unwrap();
        let p = one("after");
        assert_eq!(p.tap, None, "事件引起的");
        allow(&p);
        // 手动运行的也没有
        let run = t.spawn(|| e.trigger("post"));
        let p = one("post");
        assert_eq!(p.tap, None);
        allow(&p);
        run.join().unwrap();
        // 那一下做完了就忘掉；没给名字的就没有
        let act = t.spawn(|| e.sys().execute(tapped(None)));
        let p = one("post");
        assert_eq!(p.tap, None);
        allow(&p);
        act.join().unwrap().unwrap();
        allow(&one("after"));
    });
    for bad in [String::new(), "x".repeat(65)] {
        let r = e.sys().execute(tapped(Some(&bad)));
        assert_eq!(r.unwrap_err().code, CommandErrorCode::Invalid);
    }
    // 名字不进账本，也不给应用看
    for kind in [
        RecordType::Command,
        RecordType::CommandResult,
        RecordType::Event,
        RecordType::RunStart,
        RecordType::Request,
        RecordType::Ask,
    ] {
        let all = e.records(kind);
        assert!(!all.is_empty(), "{kind:?}");
        assert!(all.iter().all(|r| !r.body.to_string().contains("t-1")));
    }
}
