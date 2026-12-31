//! 应别的应用的请求提交时，卡上写着那个应用交出来了什么、和要发的是不是一样；
//! 附带的两个发消息的应用，由别的应用请求着真的发一遍。

use super::{super::contracts::with, *};
use crate::{asking::digest, contract_file::Catalog, handed::HandedOver};

const SEND: &str = "message.send@1";
const DISCORD: &str = "/api/webhooks/1/abc";
const FEISHU: &str = "/open-apis/bot/v2/hook/abc";

/// 手动运行时依次请求发这些，说出每一次的结果。
fn writer(version: u32, all: Value) -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {SEND: true}});
    let body = format!(
        "const out: string[] = [];
        for (const a of {all} as any[]) {{
          try {{ out.push((await request('{SEND}', a)).result); }}
          catch (e: any) {{ out.push(e.message); }}
        }}
        return out.join('|');"
    );
    let mut p = with(
        package("writer", version, m, &actor(&only_by_hand(&body))),
        &[],
    );
    p.fill(Catalog::bundled());
    p
}

/// 装好附带的一个，填好网址、启用，选用它。
fn ready(app: &str, to: &str, path: &str, f: impl FnOnce(&mut SystemOptions)) -> (Site, Env) {
    let s = site();
    let e = online(&s, f);
    let c = Command::SetSecret {
        id: None,
        title: "我的频道".into(),
        send_to: to.into(),
        value: Some(SecretValue(format!("https://{to}{path}"))),
        address: true,
    };
    let Response::Secret(k) = e.run(c) else {
        panic!()
    };
    e.install(sample(app));
    e.run(Command::SetSettings {
        app: app.into(),
        values: [("webhook".to_string(), k.id)].into(),
    });
    e.finish_pending(app);
    select(&e, SEND, app);
    (s, e)
}

fn shown(x: &HandedOver) -> Vec<(&str, &str)> {
    let all = x.fields.iter();
    all.map(|f| (f.title.as_deref().unwrap(), f.text.as_deref().unwrap()))
        .collect()
}

#[test]
fn another_app_sends_to_a_channel() {
    let (s, e) = ready("to-discord", "discord.com", DISCORD, |_| {});
    page(&s, DISCORD, &answer("200 OK", "{\"id\":\"7\"}"));
    let first = json!({"title": "开播了", "text": "快来\n@everyone", "once": "live/1"});
    e.enable(writer(
        1,
        json!([first, {"text": "没有标题"}, {"text": "字".repeat(2001)}, {"text": "x", "to": "别处"}, first]),
    ));
    let (d, asked) = run_and_agree(&e, "writer", &[ONCE, ONCE]);
    let said: Vec<_> = says(&d).split('|').collect();
    assert_eq!(
        (said[0], said[1], said[4]),
        ("sent", "sent", "already_sent")
    );
    assert!(
        said[2].contains("Discord 一条最多 2000 字，这一条有 2001 字"),
        "{said:?}"
    );
    assert!(said[3].contains("to"), "{said:?}");
    assert_eq!(
        (asked.len(), hits(&s)),
        (2, 2),
        "太长的、不合约定的不拿去问"
    );

    let p = &asked[0];
    assert_eq!(
        (&*p.app, &p.askers[..]),
        ("to-discord", &["writer".to_string()][..])
    );
    let h = p.handed.as_ref().unwrap();
    assert_eq!(
        (&*h.from, h.ours, h.same, h.too_long),
        ("writer", true, true, None)
    );
    assert_eq!(
        shown(h),
        [
            ("标题", "开播了"),
            ("内容", "快来\n@everyone"),
            ("防重复编号", "live/1")
        ]
    );
    assert_eq!(
        shown(asked[1].handed.as_ref().unwrap()),
        [("内容", "没有标题")]
    );
    // 真正要发的照样是全的，两样都算在答复里带的标识里
    assert!(
        p.items.is_some()
            && p.detail
                .contains("\"content\": \"开播了\\n快来\\n@everyone\"")
    );
    let mut other = p.clone();
    assert_eq!(digest(&other, &other.args), p.digest);
    other.handed.as_mut().unwrap().fields[1].text = Some("别的".into());
    assert_ne!(digest(&other, &other.args), p.digest);

    let raw = s.raw.lock().unwrap()[0].clone();
    assert!(
        raw.starts_with(&format!("POST {DISCORD}?wait=true HTTP/1.1\r\n")),
        "{raw}"
    );
    assert!(
        raw.ends_with(
            "{\"content\":\"开播了\\n快来\\n@everyone\",\"allowed_mentions\":{\"parse\":[]}}"
        ),
        "{raw}"
    );
    // 被删了的说清楚
    page(&s, DISCORD, &answer("404 Not Found", "{\"code\":10015}"));
    e.enable(writer(2, json!([{"text": "还在吗"}])));
    let (d, _) = run_and_agree(&e, "writer", &[ONCE]);
    assert!(says(&d).contains("没有这个 webhook"), "{}", says(&d));
}

/// 飞书没有收下也回 200：算没有发，同一个编号还能再来。
#[test]
fn a_group_that_refuses_is_not_sent_to() {
    let (s, e) = ready("to-feishu", "open.feishu.cn", FEISHU, |_| {});
    e.enable(writer(1, json!([{"text": "开播了", "once": "live/1"}])));
    for (got, said) in [
        (
            "{\"code\":19024,\"msg\":\"Key Words Not Found\"}",
            "只收带关键词的",
        ),
        ("{\"code\":0,\"msg\":\"success\"}", "sent"),
        ("", "already_sent"),
    ] {
        page(&s, FEISHU, &answer("200 OK", got));
        let (d, asked) = run_and_agree(&e, "writer", &[ONCE]);
        assert!(says(&d).contains(said), "{got}：{}", says(&d));
        assert_eq!(asked.len(), usize::from(!got.is_empty()));
        assert!(asked.iter().all(|p| p.handed.as_ref().unwrap().same));
    }
    // 提醒人的记号换掉了，就不说一样
    e.enable(writer(
        2,
        json!([{"text": "<at user_id=\"all\">所有人</at> 交周报"}]),
    ));
    page(&s, FEISHU, &answer("200 OK", "{\"code\":0}"));
    let (d, asked) = run_and_agree(&e, "writer", &[ONCE]);
    assert_eq!(says(&d), "sent");
    assert!(!asked[0].handed.as_ref().unwrap().same);
    assert!(!s.raw.lock().unwrap().concat().contains("<at"));
}

/// 没等到答复的，之后看也有。
#[test]
fn it_is_kept_for_a_late_answer() {
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let (s, e) = ready("to-discord", "discord.com", DISCORD, |o| {
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    page(&s, DISCORD, &answer("200 OK", "{}"));
    e.enable(writer(
        1,
        json!([{"title": "开播了", "text": "快来", "once": "live/1"}]),
    ));
    here.store(false, Ordering::SeqCst);
    e.trigger("writer");
    let x = only(&e);
    let h = x.request.handed.as_ref().unwrap();
    assert!(h.same && h.from == "writer");
    assert_eq!(shown(h)[0], ("标题", "开播了"));
    here.store(true, Ordering::SeqCst);
    assert_eq!(says(&rerun(&e, &x, true)), "sent");
    assert_eq!(hits(&s), 1);
}

/// 清单里写死的、会变的照限定分；只有会变的那一处正好是交出来的那些，才说一样。
#[test]
fn only_exactly_what_was_handed_over_is_called_the_same() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let text = json!({"any": "text", "title": "内容"});
    let both = "a.title + '\\n' + a.text";
    let cases = [
        (
            json!({"content": text}),
            format!("{{ content: {both} }}"),
            true,
        ),
        (
            json!({"type": "text", "content": {"text": text}}),
            format!("{{ type: 'text', content: {{ text: {both} }} }}"),
            true,
        ),
        (
            json!({"all": {"each": text, "max": 3}}),
            format!("{{ all: [{both}] }}"),
            true,
        ),
        // 改了、少了、多了
        (
            json!({"content": text}),
            "{ content: a.title + '：' + a.text }".into(),
            false,
        ),
        (
            json!({"content": text}),
            "{ content: a.text }".into(),
            false,
        ),
        (
            json!({"content": text, "n": {"any": "number", "title": "几个"}}),
            format!("{{ content: {both}, n: 1 }}"),
            false,
        ),
        (
            json!({"content": text, "loud": {"optional": true}}),
            format!("{{ content: {both}, loud: true }}"),
            false,
        ),
        (
            json!({"content": text, "loud": {"optional": true}}),
            format!("{{ content: {both} }}"),
            true,
        ),
        // 分成几处的，哪一处写了什么要逐项看
        (
            json!({"head": text, "body": text}),
            "{ head: a.title, body: a.text }".into(),
            false,
        ),
        // 没写限定的说不清
        (Value::Null, format!("{{ content: {both} }}"), false),
    ];
    let provides = json!({"relay.say": {"actor": "main", "description": "代发", "reply": {}, "request": {
        "type": "object", "properties": {"title": {"type": "string"}, "text": {"type": "string"}}}}});
    for (n, (limit, body, same)) in cases.into_iter().enumerate() {
        let mut m = json!({"triggers": [], "permissions": {"net.send": ["a.example.com"]}, "provides": provides});
        if !limit.is_null() {
            m["limits"] = json!({KEY: {"ways": [{"title": "发一条", "method": "POST", "path": "/hook", "json": limit}]}});
        }
        let body = format!(
            "const a = (message as any).args;
            await net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: {body} }}); return 'ok';"
        );
        e.enable(package("relay", n as u32 + 1, m, &actor(&body)));
        if n == 0 {
            let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}], "permissions": {"relay.say": true}});
            let body = "return String(await request('relay.say', { text: '快来\\n看', title: '开播了' }));";
            e.enable(package("asker", 1, m, &actor(&only_by_hand(body))));
        }
        let (d, asked) = run_and_agree(&e, "asker", &[ONCE]);
        assert_eq!((says(&d), asked.len()), ("ok", 1), "{limit}");
        let h = asked[0].handed.as_ref().unwrap();
        assert_eq!((h.same, h.ours), (same, false), "{limit} {body}");
        assert_eq!(shown(h), [("title", "开播了"), ("text", "快来\n看")]);
    }
    // 它自己要提交的没有
    let e = online(&s, |_| {});
    e.enable(sender(
        "post",
        "await net.send({ url: 'http://a.example.com/hook', method: 'POST', text: 'x' });",
    ));
    let (_, asked) = run_and_agree(&e, "post", &[ONCE]);
    assert!(asked[0].handed.is_none());
}
