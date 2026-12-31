//! 清单写了只能读哪些地址的（`net.get` 的 `limits`）：第一个网址和重定向的每一跳都核对，不合的不发出去。

use super::*;

const ONLY: &str = "net.get:a.example.com";

/// 读这几个网址，各返回状态码，或出错的代号。
fn reads(urls: &[&str]) -> String {
    format!(
        "const out: string[] = [];
        for (const url of {}) try {{ out.push(String((await net.get({{ url }})).status)); }}
          catch (e) {{ out.push((e as RequestError).code); }}
        return out.join(' ');",
        json!(urls)
    )
}

fn reader(version: u32, more: Value, body: &str) -> Package {
    let mut m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    (m.as_object_mut().unwrap()).extend(more.as_object().unwrap().clone());
    let body = format!("if ((message as any).source !== 'manual/main') return; {body}");
    package("reader", version, m, &actor(&body))
}

fn online(pages: &[(&str, String)]) -> (Site, Env) {
    let s = site();
    for (path, page) in pages {
        s.pages.lock().unwrap().insert((*path).into(), page.clone());
    }
    let e = Env::with(|o| {
        o.net.test_server = Some(s.addr);
        o.net.timeout = Duration::from_secs(3);
        o.limits.run_time = Duration::from_secs(20);
    });
    (s, e)
}

fn hits(s: &Site) -> Vec<String> {
    std::mem::take(&mut *s.hits.lock().unwrap())
}

#[test]
fn only_the_declared_pages_are_fetched() {
    let (s, e) = online(&[("/x/1", html("好")), ("/x/1?page=2", html("好"))]);
    let m = json!({"permissions": {"net.get": ["a.example.com"]}, "limits": {ONLY: {
        "paths": ["/x/*"], "query": {"page": {"optional": {"any": "number", "title": "第几页", "max": 5}}}}}});
    let at = |p: &str| format!("http://a.example.com{p}");
    let all = [
        "/x/1",
        "/x/1?page=2",
        "/x/1?page=6",
        "/x/1?q=机密",
        "/y",
        "/x/1/2",
        "/x/%2e%2e",
    ]
    .map(at);
    e.enable(reader(1, m, &reads(&all.each_ref().map(|s| &**s))));
    let d = e.trigger("reader");
    assert_eq!(says(&d), format!("200 200{}", " invalid_args".repeat(5)));
    assert_eq!(hits(&s).len(), 2, "不合的没有发出去");
    let errors: Vec<_> = d
        .operations
        .iter()
        .filter_map(|o| o.error.clone())
        .collect();
    assert!(
        errors.iter().all(|x| x.contains("超出清单里写的限定")),
        "{errors:?}"
    );
    assert!(!errors.concat().contains("机密"), "{errors:?}");

    // 权限里写着能读哪些，收紧、放回来照旧
    let r = e.permissions("reader");
    let i = r.items.iter().find(|i| i.key == ONLY).unwrap();
    assert!(i.allows[0].starts_with("只能读这些地址：/x/*。"), "{i:?}");
    assert!(i.allows_full.contains("GET /x/*") && i.auto.is_none());
    assert!(
        r.permissions.iter().any(|l| l.contains("只能读这些地址")),
        "{r:?}"
    );
}

/// 重定向的每一跳照目标网站自己的限定查；没写限定的网站照旧只看权限。
#[test]
fn every_hop_keeps_to_the_limits_of_its_site() {
    let b = |p: &str| redirect(&format!("http://b.example.com{p}"));
    let (s, e) = online(&[
        ("/ok", html("好")),
        ("/go/same", redirect("/ok")),
        ("/go/out", redirect("/secret")),
        ("/go/query", redirect("/ok?token=abc")),
        ("/go/b", b("/feed")),
        ("/go/b-out", b("/other")),
        ("/go/free", redirect("http://c.example.com/anything?x=1")),
        ("/go/none", redirect("http://d.example.com/ok")),
        // 从没写限定的网站绕回来也要查
        ("/go/around", redirect("http://c.example.com/back")),
        ("/back", redirect("http://a.example.com/secret")),
        ("/feed", html("b")),
        ("/anything?x=1", html("c")),
        ("/secret", html("秘密")),
        ("/other", html("别的")),
    ]);
    let m = json!({"permissions": {"net.get": ["a.example.com", "b.example.com", "c.example.com"]},
        "limits": {ONLY: {"paths": ["/ok", "/go/*"]}, "net.get:b.example.com": {"paths": ["/feed"]}}});
    let all = [
        "same", "out", "query", "b", "b-out", "free", "none", "around",
    ];
    let all = all.map(|p| format!("http://a.example.com/go/{p}"));
    e.enable(reader(1, m, &reads(&all.each_ref().map(|s| &**s))));
    let d = e.trigger("reader");
    assert_eq!(
        says(&d),
        "200 invalid_args invalid_args 200 invalid_args 200 denied invalid_args"
    );
    let hits = hits(&s);
    for bad in ["/secret", "token", "/other", "d.example.com"] {
        assert!(!hits.iter().any(|h| h.contains(bad)), "{bad} {hits:?}");
    }
    let errors: Vec<_> = d
        .operations
        .iter()
        .filter_map(|o| o.error.clone())
        .collect();
    assert!(
        errors[0].contains("重定向到 a.example.com/secret，超出清单里写的限定"),
        "{errors:?}"
    );
    assert!(
        !errors.concat().contains("abc"),
        "参数不写进说明：{errors:?}"
    );
}

/// 同一个网站有两条权限：启用时就给的那条写了限定，用到时才要的那条没有写。
/// 不能靠启用时就给的那一条，去做要另外问用户的事；重定向也一样。
#[test]
fn a_limited_entry_does_not_open_the_way_for_another() {
    let (s, e) = online(&[
        ("/a", html("好")),
        ("/b", html("好")),
        ("/go", redirect("/b")),
    ]);
    let m = json!({"ui": {"actor": "main"},
        "permissions": {"net.get": ["a.example.com", "*.example.com"]},
        "limits": {ONLY: {"paths": ["/a", "/go"]}},
        "optional": {"all": {"title": "看别的页面", "permissions": ["net.get:*.example.com"]}}});
    let urls = ["/a", "/b", "/go"].map(|p| format!("http://a.example.com{p}"));
    let mut p = reader(1, m, &reads(&urls.each_ref().map(|s| &**s)));
    let code = p.sources.get_mut("main").unwrap();
    *code += "\nexport async function view(): Promise<View> { return { type: 'text', text: 'x' }; }
        export async function act() {}";
    e.enable(p);
    assert_eq!(says(&e.trigger("reader")), "200 denied denied");
    assert!(!hits(&s).iter().any(|h| h.contains("/b")));
}

/// 限定变小了，收紧过、给过的照旧；变大、去掉了，更新时要说出来。
#[test]
fn an_update_says_what_it_can_read_now() {
    let (_s, e) = online(&[]);
    let m = |paths: Value| {
        let mut m = json!({"permissions": {"net.get": ["a.example.com"]}});
        if !paths.is_null() {
            m["limits"] = json!({ONLY: {"paths": paths}});
        }
        m
    };
    let mut version = 0;
    let mut to = |paths: Value| {
        version += 1;
        e.install(reader(version, m(paths), "return 'x';"));
        let r = e.permissions("reader");
        e.finish_pending("reader");
        (r.changes.join("；"), r.grown.map_or(0, |g| g.items.len()))
    };
    to(json!(["/a", "/b"]));
    let (said, grown) = to(json!(["/a"]));
    assert!(
        said.contains("读取 a.example.com：能读的地址比原来少") && grown == 0,
        "{said} {grown}"
    );
    let (said, grown) = to(json!(["/a", "/c"]));
    assert!(
        said.contains("和原来不一样了") && grown == 1,
        "{said} {grown}"
    );
    let (said, grown) = to(Value::Null);
    assert!(
        said.contains("现在这个网站上的都能读") && grown == 1,
        "{said} {grown}"
    );
    let (said, grown) = to(json!(["/a"]));
    assert!(
        said.contains("现在写明了只能读哪些地址") && grown == 0,
        "{said} {grown}"
    );
}

/// 例子里读了限定以外的，装的时候就说。
#[test]
fn examples_must_keep_to_the_limits() {
    let (_s, e) = online(&[]);
    let limits = json!({ONLY: {"paths": ["/a"]}});
    let one = |url: &str| {
        let m = json!({"permissions": {"net.get": ["a.example.com"]}, "limits": limits});
        let mut p = package(
            "reader",
            1,
            m,
            &actor(&format!("await net.get({{ url: '{url}' }});")),
        );
        p.examples = vec![
            serde_json::from_value(json!({
                "name": "读",
                "requests": [{"capability": "net.get", "args": {"url": url},
                    "reply": {"ok": {"status": 200, "body": "", "url": url}}}],
            }))
            .unwrap(),
        ];
        e.sys().execute(Command::Install {
            package: Box::new(p),
        })
    };
    let told = format!("{:?}", one("https://a.example.com/b"));
    assert!(told.contains("超出清单里写的限定"), "{told}");
    one("https://a.example.com/a").unwrap();
}

/// 密钥由系统放进网址的参数里，不算应用带的参数。
#[test]
fn a_key_in_the_address_is_not_a_parameter_of_the_app() {
    let (s, e) = online(&[("/a?key=not-a-real-key", html("好"))]);
    let made = e.run(Command::SetSecret {
        id: None,
        title: "天气".into(),
        send_to: "a.example.com".into(),
        value: Some(crate::secrets::SecretValue("not-a-real-key".into())),
        address: false,
    });
    let Response::Secret(k) = made else { panic!() };
    let m = json!({"permissions": {"net.get": ["a.example.com"]},
        "settings": {"key": {"title": "密钥", "type": "secret", "required": true,
            "send_to": "a.example.com", "send_as": {"query": "key"}}},
        "limits": {ONLY: {"paths": ["/a"]}}});
    let body = "return String((await net.get({ url: 'http://a.example.com/a', secret: context.settings.key })).status);";
    e.install(reader(1, m, body));
    e.run(Command::SetSettings {
        app: "reader".into(),
        values: [("key".to_string(), k.id)].into(),
    });
    e.finish_pending("reader");
    assert_eq!(says(&e.trigger("reader")), "200");
    assert_eq!(hits(&s).len(), 1);
}
