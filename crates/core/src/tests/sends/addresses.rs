//! 整个网址都是密钥的（webhook）：哪里都看不到它，换了网址以前同意的就不算；启用前选“自动提交”，启用后才生效。

use super::*;
use crate::{
    command::NextStep, explain::ExplainAsk, manifest::PermissionItem, secrets::HIDDEN,
    switches::PermissionEntry,
};

/// 路径、参数里的每一段都特别，搜得出来。
const TO: &str = "/api/webhooks/90817263545/Zq7tokENx9KfwQm2Lr8Ts?thread=Kk42mNpQx";
const PATH: &str = "/api/webhooks/90817263545/Zq7tokENx9KfwQm2Lr8Ts";
const OTHER: &str = "/api/webhooks/11122233344/Another9TokenValue77";
/// 小写的
const PIECES: &[&str] = &["90817263", "zq7token", "x9kfwqm2", "qm2lr8ts", "kk42mnpq"];
const WHICH: &str = "net.send:@to";

fn https(path: &str) -> String {
    format!("https://a.example.com{path}")
}

fn save(e: &Env, id: Option<&str>, value: &str) -> String {
    let c = Command::SetSecret {
        id: id.map(Into::into),
        title: "我的频道".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue(value.into())),
        address: true,
    };
    match e.run(c) {
        Response::Secret(s) => s.id,
        r => panic!("{r:?}"),
    }
}

fn hook(version: u32, body: &str) -> Package {
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"to": {"title": "频道的网址", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": {"url": {"wait": "true"}}}},
        "permissions": {"net.send": [{"setting": "to"}], "state": true, "notify": true}});
    package("hook", version, m, &actor(&only_by_hand(body)))
}

/// 提交一次，返回结果。
fn one() -> String {
    format!(
        "{TELL} return tell(() => net.send({{ secret: context.settings.to, method: 'POST', json: {{ content: '开播了' }} }} as any));"
    )
}

fn set_to(e: &Env, id: &str) {
    e.run(Command::SetSettings {
        app: "hook".into(),
        values: [("to".to_string(), id.to_string())].into(),
    });
}

fn installed(e: &Env, body: &str) -> String {
    let id = save(e, None, &https(TO));
    e.install(hook(1, body));
    set_to(e, &id);
    id
}

fn look(e: &Env, active: bool) -> PermissionEntry {
    let c = Command::Permissions {
        app: "hook".into(),
        active,
    };
    let Response::Permissions(r) = e.run(c) else {
        panic!()
    };
    r.items.into_iter().find(|i| i.key == WHICH).unwrap()
}

fn allow(e: &Env, most: Option<u32>, active: bool) -> CommandResult {
    e.sys().execute(Command::SetPermission {
        app: "hook".into(),
        of: PermissionItem::from(WHICH),
        choice: Choice::Allow,
        seen: look(e, active).seen,
        per_day: Some(PerDay { most }),
        lasts: None,
        only_action: None,
        active,
    })
}

fn rules(e: &Env) -> Vec<crate::approver::Rule> {
    match e.run(Command::Rules {}) {
        Response::Rules(r) => r.into_iter().map(|r| r.rule).collect(),
        r => panic!("{r:?}"),
    }
}

/// 做一次，把说的都记下来；出错也算。
fn told(e: &Env, all: &mut String, c: Command) -> Option<Response> {
    let r = e.sys().execute(c);
    match &r {
        Ok(r) => *all += &serde_json::to_string(r).unwrap(),
        Err(x) => *all += &format!("{x:?}"),
    }
    *all += "\n";
    r.ok()
}

fn hidden_in(what: &str, text: &str) {
    let lower = text.to_lowercase();
    for p in PIECES {
        if let Some(at) = lower.find(p) {
            let from = lower.floor_char_boundary(at.saturating_sub(150));
            let to = lower.ceil_char_boundary((at + 80).min(lower.len()));
            panic!("{what}里有 {p}：{}", &lower[from..to]);
        }
    }
}

/// 界面、导出、发给模型的里面，和整个数据目录里，都没有。
fn nowhere(e: &Env, f: &Fake, app: &str, mut all: String) {
    let timeline = Command::Timeline {
        app: None,
        before: None,
        limit: 500,
        attention_first: false,
    };
    let Some(Response::Timeline(t)) = told(e, &mut all, timeline) else {
        panic!()
    };
    for run in t.iter().filter_map(|t| t.run_id) {
        told(e, &mut all, Command::Run { run });
        told(e, &mut all, Command::CheckFix { run });
    }
    let (a, b) = (app.to_string(), app.to_string());
    for c in [
        Command::Records {
            after: 0,
            limit: 10_000,
            contents: true,
        },
        Command::Apps {},
        Command::Problems {},
        Command::Rules {},
        Command::Secrets {},
        Command::AutoAllowed {},
        Command::Unanswered {},
        Command::Approvals {},
        Command::AppData { app: a },
        Command::ExportApp { app: b.clone() },
        Command::ShareApp {
            app: b.clone(),
            settings: vec![],
        },
        Command::ShareApp {
            app: b.clone(),
            settings: vec!["to".into()],
        },
        Command::Explanations { app: b.clone() },
    ] {
        told(e, &mut all, c);
    }
    f.says("{\"summary\": \"它会提交\"}");
    let i = crate::tests::explain::info(e, app);
    let ask = Command::Explain {
        app: b,
        version: i.version,
        to: i.to.unwrap_or_default(),
        ask: ExplainAsk::Overview,
    };
    let before = f.asked().len();
    told(e, &mut all, ask);
    assert!(f.asked().len() > before, "解释应用的材料也看过了");
    for x in f.asked() {
        all += &x.body.to_string();
    }
    all += &format!("{:?}", e.notes.lock().unwrap());
    hidden_in("界面、导出或给模型的材料", &all);
    let mut dirs = vec![e.root.path().to_path_buf()];
    while let Some(d) = dirs.pop() {
        for x in fs::read_dir(d).unwrap().map(Result::unwrap) {
            let kind = x.file_type().unwrap();
            if kind.is_dir() {
                dirs.push(x.path());
            } else if kind.is_file() && x.file_name() != "secrets.json" {
                let bytes = fs::read(x.path()).unwrap();
                hidden_in(
                    &x.path().to_string_lossy(),
                    &String::from_utf8_lossy(&bytes),
                );
            }
        }
    }
}

/// 想把看到的都留下来的应用：记日志、存起来、通知、写进出错信息。
fn nosy() -> String {
    format!(
        "{TELL} const r = await tell(() => net.send({{ secret: context.settings.to, method: 'POST', json: {{ content: '开播了' }} }} as any));
        console.log(r, JSON.stringify(context));
        await state.set({{ key: 'got', value: r }});
        await notify({{ title: '结果', body: r }});
        throw new Error(r);"
    )
}

#[test]
fn the_address_shows_up_nowhere() {
    let s = site();
    let (e, f) = (online(&s, |_| {}), Fake::new());
    f.add(&e);
    let mut all = String::new();
    let id = installed(&e, &nosy());
    e.finish_pending("hook");
    assert!(!id.contains("9081"), "名字里也没有：{id}");

    // 网站把收到的网址用各种写法送回来
    let echo = format!(
        "Cannot POST {TO} | {} | {} | \\/api\\/webhooks\\/90817263545\\/Zq7tokENx9KfwQm2Lr8Ts | token=Zq7tokENx9KfwQm2Lr8Ts | {} | Zq7tokENx9…",
        https(TO),
        TO.replace('/', "%2F").replace('=', "%3D"),
        TO.to_uppercase(),
    );
    let head = |status: &str, more: &str| {
        format!(
            "HTTP/1.1 {status}\r\n{more}content-length: {}\r\nconnection: close\r\n\r\n{echo}",
            echo.len()
        )
    };
    let to_other = format!("location: https://b.example.com{TO}\r\n");
    let to_self = format!("location: {TO}\r\n");
    for (page_is, want) in [
        (head("200 OK", ""), "sent 200"),
        (head("404 Not Found", ""), "sent 404"),
        (head("500 Oops", ""), "sent 500"),
        (
            head("302 Found", &to_other),
            "sent 302 https://b.example.com/ ",
        ),
        (
            head("307 Again", &to_self),
            "sent 307 https://a.example.com/ ",
        ),
        ("close".to_string(), "uncertain"),
        ("乱来".to_string(), "uncertain"),
    ] {
        page(&s, PATH, &page_is);
        let (d, asked) = run_and_answer(&e, "hook", true);
        assert_eq!(asked.len(), 1);
        let p = &asked[0];
        assert!(
            p.detail.starts_with("POST a.example.com（完整网址是密钥：")
                && p.detail.contains("发送时另加 wait=true"),
            "{}",
            p.detail
        );
        let said = d.entry.error.clone().unwrap();
        assert!(said.contains(want), "{want}：{said}");
        all += &format!("{d:?}{asked:?}");
        if want.starts_with("sent") {
            assert!(said.contains(HIDDEN), "{said}");
        }
    }
    let raw = s.raw.lock().unwrap().clone();
    assert_eq!(raw.len(), 7, "不跟着转向");
    for r in &raw {
        assert!(
            r.starts_with(&format!("POST {TO}&wait=true HTTP/1.1")),
            "{r}"
        );
    }

    // 填错：不是那个网站的、不全的、填到别的栏里
    let wrong = |id: Option<&str>, title: &str, to: &str, value: String| Command::SetSecret {
        id: id.map(Into::into),
        title: title.into(),
        send_to: to.into(),
        value: Some(SecretValue(value)),
        address: true,
    };
    for c in [
        wrong(
            None,
            "",
            "a.example.com",
            format!("https://b.example.com{TO}"),
        ),
        wrong(
            None,
            "",
            "a.example.com",
            format!("http://a.example.com{TO}"),
        ),
        wrong(None, "", "a.example.com", TO.into()),
        wrong(
            Some(&id),
            "",
            "a.example.com",
            format!("http://a.example.com{TO}"),
        ),
        wrong(None, &https(TO), "a.example.com", https(TO)),
        Command::SetSecret {
            id: Some(https(TO)),
            title: "x".into(),
            send_to: "a.example.com".into(),
            value: None,
            address: true,
        },
    ] {
        assert!(told(&e, &mut all, c).is_none());
    }
    // 网站那一栏贴了完整的网址，只取网站
    let c = wrong(None, "另一个", &https(TO), https(TO));
    assert!(told(&e, &mut all, c).is_some());
    let c = Command::SetSettings {
        app: "hook".into(),
        values: [("to".to_string(), https(TO))].into(),
    };
    assert!(told(&e, &mut all, c).is_none());
    nowhere(&e, &f, "hook", all);
}

/// 连不上、预演计划、界面上的应用数据。
#[test]
fn nor_when_it_cannot_connect_or_only_previews() {
    let s = site();
    // 占一个地址再放开：没有人在听
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = nobody.local_addr().unwrap();
    drop(nobody);
    let (e, f) = (online(&s, |o| o.net.test_server = Some(addr)), Fake::new());
    f.add(&e);
    installed(&e, &nosy());
    e.finish_pending("hook");
    let (d, asked) = run_and_answer(&e, "hook", true);
    let said = d.entry.error.clone().unwrap();
    assert!(said.contains("连接出错"), "{said}");
    nowhere(&e, &f, "hook", format!("{d:?}{asked:?}"));

    let e = online(&s, |_| {});
    let f = Fake::new();
    f.add(&e);
    let id = save(&e, None, &https(TO));
    let mut p = hook(1, "");
    p.sources = [("main".to_string(), actor(&one()))].into();
    e.install(p);
    set_to(&e, &id);
    e.confirm_permissions("hook");
    let mut all = String::new();
    let r = told(&e, &mut all, Command::Preview { app: "hook".into() });
    let Some(Response::Plan(p)) = r else { panic!() };
    assert_eq!(p.items.len(), 1);
    page(&s, PATH, &answer("204 No Content", ""));
    let r = told(&e, &mut all, Command::ConfirmPlan { plan: p.id });
    let Some(Response::Executed(r)) = r else {
        panic!()
    };
    assert_eq!((r.done.len(), hits(&s)), (1, 1));
    nowhere(&e, &f, "hook", all);
}

/// 应用不能加路径和参数，不能把它拿去别处用，也不能靠出错信息问出来。
#[test]
fn an_app_cannot_change_or_probe_it() {
    let s = site();
    page(&s, PATH, &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const secret = context.settings.to; const out = [secret];
        for (const a of [
          {{ url: 'https://a.example.com/x' }}, {{ url: '/x' }}, {{ url: '' }}, {{ url: '?wait=false' }}, {{ query: {{ wait: 'false' }} }},
          {{ secret: undefined }}, {{ secret: 'nope' }}, {{ secret: secret + '#1' }}, {{ secret: undefined, url: 'https://a.example.com/x' }},
        ]) out.push(await tell(() => net.send({{ secret, method: 'POST', text: 'x', ...a }} as any)));
        out.push(await tell(() => net.get({{ url: 'https://a.example.com/x', secret }} as any)));
        console.log(out.join('|'));
        return out.map((x) => x.split(':')[0]).join('|');"
    );
    let id = save(&e, None, &https(TO));
    let mut p = hook(1, &body);
    p.manifest = {
        let mut m = serde_json::to_value(&p.manifest).unwrap();
        m["permissions"]["net.get"] = json!(["a.example.com"]);
        serde_json::from_value(m).unwrap()
    };
    e.install(p);
    set_to(&e, &id);
    e.finish_pending("hook");
    let (d, asked) = run_and_answer(&e, "hook", true);
    let said = says(&d);
    let all: Vec<_> = said.split('|').collect();
    assert_eq!(all[0], id, "应用只看得到名字");
    assert_eq!(all.len(), 11, "{said}");
    for x in &all[1..] {
        assert!(
            x.starts_with("invalid_args") || x.starts_with("denied"),
            "{x}"
        );
    }
    assert!(asked.is_empty(), "{asked:?}");
    assert_eq!(hits(&s), 0);
    hidden_in("出错信息", &format!("{d:?}"));

    // 两种密钥不能混着用
    let plain = Command::SetSecret {
        id: None,
        title: "普通的".into(),
        send_to: "a.example.com".into(),
        value: Some(SecretValue("sk-123456789".into())),
        address: false,
    };
    let Response::Secret(k) = e.run(plain) else {
        panic!()
    };
    let x = e.fail(Command::SetSettings {
        app: "hook".into(),
        values: [("to".to_string(), k.id)].into(),
    });
    assert!(x.message.contains("不是完整的网址"), "{x}");

    // 固定的参数只能明写；这样的设置只能用在 net.send 里
    let bad = |send_as: Value, permissions: Value| {
        let m = json!({"settings": {"to": {"title": "网址", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": send_as}}, "permissions": permissions});
        e.fail(Command::Install {
            package: package("bad", 1, m, &actor("")).into(),
        })
        .message
    };
    let here = json!({"net.send": [{"setting": "to"}]});
    for how in [
        json!({"url": {"wait": {"setting": "x"}}}),
        json!({"url": {}, "header": "X"}),
        json!({"url": "x"}),
    ] {
        assert!(serde_json::from_value::<crate::secrets::SendAs>(how).is_err());
    }
    for how in [
        json!({"url": {"a b": "1"}}),
        json!({"url": {"a": "有 空格"}}),
    ] {
        bad(how, here.clone());
    }
    bad(json!({"url": {}}), json!({"net.send": ["a.example.com"]}));
    bad(
        json!({"url": {}}),
        json!({"net.send": [{"setting": "to"}], "net.get": [{"setting": "to"}]}),
    );
    bad(json!({"query": "k"}), here);
}

/// 用户的网址里已经有同名的参数：发的是给他看过的那个。
#[test]
fn fixed_parameters_win() {
    let s = site();
    page(&s, PATH, &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let id = save(&e, None, &https(&format!("{PATH}?wait=false&b=%26")));
    e.install(hook(1, &one()));
    set_to(&e, &id);
    e.finish_pending("hook");
    run_and_answer(&e, "hook", true);
    let raw = s.raw.lock().unwrap()[0].clone();
    assert!(
        raw.starts_with(&format!("POST {PATH}?b=%26&wait=true ")),
        "{raw}"
    );
}

/// 换了网址，“以后都允许”就不算了，只改名称的还算；删了又建一个同名的也算换。
#[test]
fn a_new_address_is_asked_about_again() {
    let s = site();
    for p in [PATH, OTHER] {
        page(&s, p, &answer("200 OK", ""));
    }
    let mut e = online(&s, |_| {});
    let id = installed(&e, &one());
    e.finish_pending("hook");
    let (_, asked) = run_and_agree(&e, "hook", &[always(None)]);
    let site = &asked[0].send.as_ref().unwrap().site;
    assert!(site.contains("我的频道") && !site.contains('#'), "{site}");
    assert!(run_and_agree(&e, "hook", &[]).1.is_empty(), "以后都允许");
    assert_eq!(hits(&s), 2);
    // 规则里记的是编号，看不出网址
    let r = rules(&e);
    assert_eq!(r.len(), 1);
    assert!(r[0].spec.domains[0].starts_with(&format!("{id}@a.example.com?wait=true#")));

    // 只改名称
    let rename = Command::SetSecret {
        id: Some(id.clone()),
        title: "改了名".into(),
        send_to: "a.example.com".into(),
        value: None,
        address: false,
    };
    e.run(rename);
    e.restart();
    assert!(run_and_agree(&e, "hook", &[]).1.is_empty());

    let asks_again = |e: &Env, why: &str| {
        assert_eq!(look(e, true).choice, Choice::Ask, "{why}");
        let (d, asked) = run_and_agree(e, "hook", &[]);
        assert!(says(&d).starts_with("denied") && asked.len() == 1, "{why}");
    };
    save(&e, Some(&id), &https(OTHER));
    asks_again(&e, "换了网址");
    // 换回原来的网址，也是换
    save(&e, Some(&id), &https(TO));
    asks_again(&e, "换回来");
    allow(&e, Some(5), true).unwrap();
    assert!(run_and_agree(&e, "hook", &[]).1.is_empty());

    e.run(Command::RemoveSecret { id: id.clone() });
    let d = e.trigger("hook");
    assert!(!says(&d).starts_with("sent"), "{}", says(&d));
    assert_eq!(save(&e, None, &https(OTHER)), id, "名字一样");
    asks_again(&e, "删了又建");
    assert_eq!(hits(&s), 4);
}

/// 已经批准、还没发的：逐次批准、这次运行里都允许、计划、没等到答复后重新运行，换了都不发。
#[test]
fn approvals_do_not_reach_a_new_address() {
    let s = site();
    for p in [PATH, OTHER] {
        page(&s, p, &answer("200 OK", ""));
    }
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} const out = [];
        for (const n of [1, 2]) out.push((await tell(() => net.send({{ secret: context.settings.to, method: 'POST', json: {{ n }} }} as any))).split(/[ :]/)[0]);
        return out.join(' ');"
    );
    let id = installed(&e, &body);
    e.finish_pending("hook");

    // 问着的时候换了：批准的是旧的，不发
    let (d, _) = std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("hook"));
        let p = wait_pending(&e);
        save(&e, Some(&id), &https(OTHER));
        e.sys()
            .execute(agree(&p, (true, None)))
            .expect("批准得了，但不发");
        // 第二条要重新问：这次运行里都允许的是旧网址
        let q = loop {
            let q = wait_pending(&e);
            if q.id != p.id {
                break q;
            }
        };
        assert_eq!(hits(&s), 0, "旧的没有发到新网址去");
        e.run(agree(&q, (false, None)));
        (run.join().unwrap(), q)
    });
    assert_eq!(says(&d), "denied sent");
    assert_eq!(hits(&s), 1);

    // 这次运行里都允许以后，发完一条再换：第二条又问
    let (d, asked) = std::thread::scope(|t| {
        let run = t.spawn(|| e.trigger("hook"));
        let p = wait_pending(&e);
        page(&s, OTHER, "hang");
        e.run(agree(&p, (true, None)));
        while hits(&s) < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        save(&e, Some(&id), &https(TO));
        let q = wait_pending(&e);
        let r = e.run(Command::AutoAllowed {});
        let listed = serde_json::to_string(&r).unwrap();
        e.run(answer_no(&q));
        assert!(!listed.contains("whole_run"), "不再列出：{listed}");
        (run.join().unwrap(), q)
    });
    assert_eq!(says(&d), "uncertain denied", "{asked:?}");
    assert_eq!(hits(&s), 2);
}

fn answer_no(p: &PendingApproval) -> Command {
    Command::Answer {
        id: p.id,
        digest: p.digest.clone(),
        allow: false,
        note: String::new(),
        whole_run: false,
        always: None,
        optional: None,
    }
}

#[test]
fn plans_and_late_answers_do_not_reach_a_new_address() {
    let s = site();
    for p in [PATH, OTHER] {
        page(&s, p, &answer("200 OK", ""));
    }
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let e = online(&s, |o| {
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    let id = save(&e, None, &https(TO));
    let mut p = hook(1, "");
    p.sources = [("main".to_string(), actor(&one()))].into();
    e.install(p);
    set_to(&e, &id);
    e.confirm_permissions("hook");
    let plan = e.preview("hook");
    save(&e, Some(&id), &https(OTHER));
    match e.sys().execute(Command::ConfirmPlan { plan: plan.id }) {
        Ok(Response::Executed(r)) => assert!(r.done.is_empty(), "{r:?}"),
        Ok(r) => panic!("{r:?}"),
        Err(_) => {}
    }
    assert_eq!(hits(&s), 0);
    if e.app("hook").next_step.is_some() {
        e.finish_pending("hook");
    }
    let sent = hits(&s);

    // 没等到答复，之后才批准，中间换了
    here.store(false, Ordering::SeqCst);
    e.trigger("hook");
    let x = only(&e);
    save(&e, Some(&id), &https(TO));
    let c = Command::Rerun {
        request: x.request.id,
        digest: x.request.digest.clone(),
        allow: true,
    };
    let _ = e.sys().execute(c);
    assert_eq!(hits(&s), sent, "没有发");
}

/// 批准以后、发出之前换了：取网址时再核对一遍。
#[test]
fn the_number_is_checked_when_taking_it_out() {
    let e = Env::new();
    let id = save(&e, None, &https(TO));
    let core = e.sys().core();
    let number = core.secret(&id).unwrap().unwrap().address.unwrap();
    let mark = format!("{id}@a.example.com#{number}");
    assert!(core.address(&id, "a.example.com", &mark).is_ok());
    for m in [&*format!("{id}@a.example.com"), "", "x#"] {
        assert!(core.address(&id, "a.example.com", m).is_err());
    }
    assert!(core.address(&id, "b.example.com", &mark).is_err());
    assert!(
        core.credential(&id, "a.example.com").is_err(),
        "不能当别的密钥取"
    );
    save(&e, Some(&id), &https(TO));
    let x = core.address(&id, "a.example.com", &mark).unwrap_err();
    assert!(x.message.contains("刚刚换过"), "{x:?}");
}

/// 启用前就选了“自动提交”：启用后真的不问，只对那时的网址，次数也算数。
#[test]
fn choosing_before_enabling_works() {
    let s = site();
    for p in [PATH, OTHER] {
        page(&s, p, &answer("200 OK", ""));
    }
    let e = online(&s, |_| {});
    let id = installed(&e, &one());
    let first = look(&e, false);
    assert_eq!(first.choice, Choice::Ask, "默认每次问");
    allow(&e, Some(2), false).unwrap();
    assert_eq!(look(&e, false).choice, Choice::Allow);
    assert!(rules(&e).is_empty(), "还没启用，什么也没放开");
    e.finish_pending("hook");
    assert_eq!(rules(&e).len(), 1);
    assert_eq!(look(&e, true).auto.unwrap().terms.per_day.most, Some(2));
    for want in [0, 0, 1] {
        assert_eq!(run_and_agree(&e, "hook", &[]).1.len(), want);
    }
    assert_eq!(hits(&s), 2);
    save(&e, Some(&id), &https(OTHER));
    assert_eq!(run_and_agree(&e, "hook", &[]).1.len(), 1);
    assert_eq!(hits(&s), 2);
}

/// 在应用界面里点一下引起的：带着那一下的名字，卡上写明往哪、用哪个密钥，没有密钥的值；启用时已经选了自动提交的不问。
#[test]
fn a_tap_asks_without_showing_the_address() {
    let s = site();
    page(&s, PATH, &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let id = save(&e, None, &https(TO));
    let install = |app: &str| {
        let m = json!({"ui": {"actor": "main"},
            "settings": {"to": {"title": "频道的网址", "type": "secret", "required": true,
                "send_to": "a.example.com", "send_as": {"url": {"wait": "true"}}}},
            "permissions": {"net.send": [{"setting": "to"}], "state": true, "notify": true}});
        let source = format!(
            "export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
            export async function act(_a: UiAction, context: Context) {{ {} }}
            export default async function main(_m: Message) {{}}",
            one()
        );
        e.install(package(app, 1, m, &source));
        e.run(Command::SetSettings {
            app: app.into(),
            values: [("to".to_string(), id.clone())].into(),
        });
    };
    let tap = |app: &str| Command::AppAct {
        picked: Default::default(),
        app: app.into(),
        version: 1,
        action: "go".into(),
        data: Value::Null,
        values: Default::default(),
        label: "开播了".into(),
        tap: Some("t-1".into()),
    };
    install("hook");
    allow(&e, Some(5), false).unwrap();
    e.finish_pending("hook");
    let before = hits(&s);
    e.run(tap("hook"));
    assert_eq!(hits(&s), before + 1, "启用时同意过自动提交，点一下直接发");
    assert!(pending(&e).is_empty());

    install("asks");
    e.finish_pending("asks");
    let before = hits(&s);
    std::thread::scope(|t| {
        let act = t.spawn(|| e.run(tap("asks")));
        let p = wait_pending(&e);
        assert_eq!((p.app.as_str(), p.tap.as_deref()), ("asks", Some("t-1")));
        assert_eq!(p.args["secret"], json!(id), "写明用哪个密钥");
        assert!(
            p.resources.iter().any(
                |r| matches!(r, crate::types::Resource::Address(a) if a.contains("@a.example.com"))
            ),
            "写明发到哪：{:?}",
            p.resources
        );
        hidden_in("弹出来的", &serde_json::to_string(&p).unwrap());
        assert_eq!(hits(&s), before, "没批准不发");
        e.run(agree(&p, (false, None)));
        act.join().unwrap();
    });
    assert_eq!(hits(&s), before + 1);
}

/// 只写网站的也一样，而且说清楚是这个网站上的任何地址。
#[test]
fn a_whole_site_is_said_to_be_any_address() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let body = format!(
        "{TELL} return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST' }}));"
    );
    e.install(sender("post", &body));
    let entry = |e: &Env| {
        let r = e.permissions("post");
        r.items.into_iter().find(|i| i.key == KEY).unwrap()
    };
    let i = entry(&e);
    assert!(
        i.opens
            .iter()
            .any(|o| o.contains("a.example.com 上的任何地址")),
        "{i:?}"
    );
    choose(&e, "post", KEY, Choice::Allow);
    assert!(rules(&e).is_empty());
    e.finish_pending("post");
    assert!(run_and_agree(&e, "post", &[]).1.is_empty());
    assert_eq!(hits(&s), 1);
    // 一个地址的不这样说
    installed(&e, &one());
    let i = look(&e, false);
    assert!(!i.opens.iter().any(|o| o.contains("任何地址")), "{i:?}");
}

/// 没启用成、放弃了、换了网址、换了版本：都没有留下“允许”。
#[test]
fn a_choice_does_not_outlive_what_it_was_for() {
    let s = site();
    page(&s, PATH, &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let id = installed(&e, &one());
    allow(&e, None, false).unwrap();
    let old = e.permissions("hook");
    e.run(Command::DiscardPending {
        app: "hook".into(),
        version: Some(1),
    });
    assert!(rules(&e).is_empty());

    // 放弃以后再装，不带着以前选的
    if e.sys().core().app("hook").unwrap().is_none()
        || e.app("hook").next_step != Some(NextStep::FillSettings)
    {
        e.install(hook(1, &one()));
    }
    set_to(&e, &id);
    assert_eq!(look(&e, false).choice, Choice::Ask, "{old:?}");

    // 选了以后换了网址：看到的标识不对，启用不了；重新看就是每次问
    allow(&e, None, false).unwrap();
    let digest = e.permissions("hook").digest;
    save(&e, Some(&id), &https(OTHER));
    e.fail(Command::ConfirmPermissions {
        app: "hook".into(),
        digest,
    });
    assert_eq!(look(&e, false).choice, Choice::Ask);
    e.finish_pending("hook");
    assert_eq!(look(&e, true).choice, Choice::Ask);
    assert_eq!(run_and_agree(&e, "hook", &[]).1.len(), 1);

    // 新版本：为它选的只在启用它以后才有；在用的那个照旧每次问
    e.install(hook(2, &format!("/* 2 */ {}", one())));
    allow(&e, None, false).unwrap();
    assert_eq!(look(&e, false).choice, Choice::Allow);
    assert_eq!(look(&e, true).choice, Choice::Ask);
    assert_eq!(run_and_agree(&e, "hook", &[]).1.len(), 1, "在用的还是问");
    e.install(hook(3, &format!("/* 3 */ {}", one())));
    assert_eq!(look(&e, false).choice, Choice::Ask, "又换了版本");
    // 改回每次问
    allow(&e, None, false).unwrap();
    choose(&e, "hook", WHICH, Choice::Ask);
    assert_eq!(look(&e, false).choice, Choice::Ask);
    allow(&e, None, false).unwrap();
    e.run(Command::DiscardPending {
        app: "hook".into(),
        version: Some(3),
    });
    assert!(rules(&e).is_empty());
    assert_eq!(hits(&s), 0);

    // 只改正在用的
    allow(&e, Some(3), true).unwrap();
    assert_eq!(rules(&e).len(), 1);
}

/// 启用的最后一步没做成，开关也没有留下。
#[test]
fn a_failed_enabling_leaves_nothing_allowed() {
    let s = site();
    page(&s, PATH, &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let id = save(&e, None, &https(TO));
    let mut p = hook(1, "");
    p.sources = [("main".to_string(), actor("throw new Error('坏了');"))].into();
    e.install(p);
    set_to(&e, &id);
    allow(&e, None, false).unwrap();
    e.confirm_permissions("hook");
    let plan = e.preview("hook");
    assert!(plan.error.is_some());
    let _ = e.sys().execute(Command::ConfirmPlan { plan: plan.id });
    assert!(rules(&e).is_empty());
    assert!(e.app("hook").next_step.is_some(), "没有启用");
}

/// 应用文件、清单都不能让它先选上；带来的文件里也没有选过的。
#[test]
fn files_and_manifests_cannot_choose_for_the_user() {
    let s = site();
    let e = online(&s, |_| {});
    installed(&e, &one());
    allow(&e, None, false).unwrap();
    e.finish_pending("hook");
    let Response::AppFile(f) = e.run(Command::ExportApp { app: "hook".into() }) else {
        panic!()
    };
    let text = f.to_text();
    for no in ["per_day", "\"sends\"", "@a.example.com"] {
        assert!(!text.contains(no), "{no}：{text}");
    }
    let there = online(&s, |_| {});
    let id = save(&there, None, &https(TO));
    // 硬塞进去的，要么不认，要么没有用
    for (n, more) in [
        json!({}),
        json!({"sends": [{"of": WHICH, "sites": ["x"], "per_day": {"most": null}}]}),
        json!({"choices": {WHICH: "allow"}}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let Ok(file) = serde_json::from_value(v) else {
            assert!(n > 0);
            continue;
        };
        if there.sys().execute(Command::ImportApp { file }).is_err() {
            assert!(n > 0);
            continue;
        }
        set_to(&there, &id);
        assert_eq!(look(&there, false).choice, Choice::Ask);
        assert!(rules(&there).is_empty());
    }
}
