use super::*;

fn manifest(limits: Value) -> Result<Manifest, String> {
    let m = json!({
        "id": "a", "version": 1, "name": "记事",
        "settings": {
            "database": {"title": "数据库"}, "repo": {"title": "仓库"},
            "token": {"title": "密钥", "type": "secret", "send_to": "api.example.com",
                "send_as": {"header": "Authorization", "prefix": "Bearer "}},
            "hook": {"title": "网址", "type": "url"},
            "webhook": {"title": "频道", "type": "secret", "send_to": "hooks.example.com",
                "send_as": {"url": {"wait": "true"}}},
        },
        "permissions": {"net.send": ["api.example.com", {"setting": "hook"}, {"setting": "webhook"}],
            "net.get": ["example.com"]},
        "limits": limits,
        "triggers": [{"event": "manual", "actor": "main"}],
        "ui": {"actor": "main"},
    });
    let m: Manifest = serde_json::from_value(m).map_err(|e| e.to_string())?;
    m.validate().map(|_| m)
}

fn settings() -> BTreeMap<String, String> {
    [
        ("database", "db-1"),
        ("repo", "me/notes"),
        ("hook", "https://my.example.org/in/abc?k=1&k=2#x"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .into()
}

fn now_with(key: &str, limits: Value, s: &BTreeMap<String, String>) -> LimitsNow {
    let m = manifest(json!({key: limits})).unwrap();
    let items = m.items(s);
    let i = items.into_iter().find(|i| i.of.to_string() == key).unwrap();
    i.limits.unwrap()
}

fn now(way: Value) -> LimitsNow {
    let key = "net.send:api.example.com";
    now_with(key, json!({"ways": [way], "per_run": 2}), &settings())
}

/// 不是用户刚操作的。
fn admit(l: &LimitsNow, s: Sent) -> Result<(), String> {
    match l {
        LimitsNow::Send(l) => l.admit(&s),
        LimitsNow::Get(_) => panic!("是读取网页的"),
    }
}

/// 往 `url` 用 POST 发 JSON 原文。
fn post(l: &LimitsNow, url: &str, json: &str) -> Result<(), String> {
    let s = Sent {
        tapped: false,
        method: SendMethod::Post,
        url: Some(&Url::parse(url).unwrap()),
        headers: vec![],
        kind: Some("application/json"),
        body: Some(json),
    };
    admit(l, s)
}

const PAGES: &str = "https://api.example.com/v1/pages";

/// 正文的样子是 `shape` 时，`json` 收不收。
fn body(shape: Value, json: &str) -> Result<(), String> {
    let l = now(json!({"title": "记一条", "method": "POST", "path": "/v1/pages", "json": shape}));
    post(&l, PAGES, json)
}

fn yes(shape: Value, all: &[&str]) {
    for s in all {
        body(shape.clone(), s).unwrap_or_else(|e| panic!("{s}：{e}"));
    }
}

fn no(shape: Value, all: &[&str]) {
    for s in all {
        let e = body(shape.clone(), s).expect_err(s);
        assert!(e.starts_with(OVER), "{e}");
    }
}

#[test]
fn a_request_written_as_declared_goes_through() {
    let shape = json!({
        "parent": {"database_id": {"setting": "database"}},
        "properties": {
            "Name": {"title": [{"text": {"content": {"any": "text", "title": "标题", "max": 5}}}]},
            "Done": {"optional": {"checkbox": {"any": "boolean", "title": "做完了"}}},
            "Tags": {"each": {"name": {"any": ["买", "卖"], "title": "标签"}}, "max": 2},
        },
    });
    let page = |name: &str, more: &str| {
        format!(
            r#"{{"properties":{{"Name":{{"title":[{{"text":{{"content":{name}}}}}]}}{more}}},"parent":{{"database_id":"db-1"}}}}"#
        )
    };
    yes(
        shape.clone(),
        &[
            &page("\"买菜\"", r#","Tags":[]"#),
            &page(
                "\"一二三四五\"",
                r#","Tags":[{"name":"买"},{"name":"卖"}],"Done":{"checkbox":true}"#,
            ),
        ],
    );
    no(
        shape,
        &[
            &page("\"一二三四五六\"", r#","Tags":[]"#),
            &page("7", r#","Tags":[]"#),
            &page("\"买菜\"", ""),
            &page("\"买菜\"", r#","Tags":[{"name":"送"}]"#),
            &page(
                "\"买菜\"",
                r#","Tags":[{"name":"买"},{"name":"买"},{"name":"买"}]"#,
            ),
            &page("\"买菜\"", r#","Tags":[],"Done":{"checkbox":"true"}"#),
            &page("\"买菜\"", r#","Tags":[],"Done":null"#),
            &page("\"买菜\"", r#","Tags":[]"#).replace("db-1", "db-2"),
        ],
    );
}

#[test]
fn extra_and_missing_fields() {
    let shape = json!({"a": 1, "b": {"c": {"any": "text", "title": "内容"}}, "none": {}});
    yes(shape.clone(), &[r#"{"b":{"c":""},"none":{},"a":1}"#]);
    no(
        shape,
        &[
            r#"{"a":1,"b":{"c":"x"},"none":{},"d":2}"#,
            r#"{"a":1,"b":{"c":"x","d":2},"none":{}}"#,
            r#"{"a":1,"b":{"c":"x"},"none":{"d":2}}"#,
            r#"{"a":1,"b":{"c":"x"}}"#,
            r#"{"b":{"c":"x"},"none":{}}"#,
            // 会变的只能是文字，不能塞进别的东西
            r#"{"a":1,"b":{"c":{"x":1}},"none":{}}"#,
            r#"{"a":1,"b":{"c":["x"]},"none":{}}"#,
            r#"[{"a":1,"b":{"c":"x"},"none":{}}]"#,
        ],
    );
}

#[test]
fn a_name_written_twice() {
    let shape = json!({"a": {"any": "text", "title": "内容"}, "to": "me"});
    yes(shape.clone(), &[r#"{"a":"x","to":"me"}"#]);
    no(
        shape,
        &[
            r#"{"a":"x","to":"you","to":"me"}"#,
            r#"{"a":"x","to":"me","\u0074o":"you"}"#,
            r#"{"a":"x","to":"me","to":"me"}"#,
        ],
    );
}

#[test]
fn numbers_text_and_other_kinds_are_not_mixed_up() {
    yes(
        json!({"n": 1}),
        &[r#"{"n":1}"#, r#"{"n":1.0}"#, r#"{"n":1e0}"#],
    );
    no(
        json!({"n": 1}),
        &[
            r#"{"n":"1"}"#,
            r#"{"n":true}"#,
            r#"{"n":1.5}"#,
            r#"{"n":null}"#,
        ],
    );
    no(json!({"n": "1"}), &[r#"{"n":1}"#]);
    no(
        json!({"n": true}),
        &[r#"{"n":"true"}"#, r#"{"n":1}"#, r#"{"n":false}"#],
    );
    no(json!({"n": null}), &[r#"{"n":0}"#, r#"{"n":""}"#, "{}"]);
    // 舍入以后一样的大数不是同一个
    no(
        json!({"n": 9_007_199_254_740_993_u64}),
        &[
            r#"{"n":9007199254740992}"#,
            r#"{"n":9007199254740993.0}"#,
            r#"{"n":9007199254740992.0}"#,
        ],
    );
    let most = json!({"n": {"any": "number", "title": "金额", "max": 50}});
    yes(
        most.clone(),
        &[r#"{"n":0}"#, r#"{"n":50}"#, r#"{"n":49.99}"#],
    );
    no(
        most,
        &[
            r#"{"n":50.01}"#,
            r#"{"n":-1}"#,
            r#"{"n":1e400}"#,
            r#"{"n":"50"}"#,
            r#"{"n":[5]}"#,
        ],
    );
    yes(
        json!({"n": {"any": "number", "title": "金额"}}),
        &[r#"{"n":-1e9}"#],
    );
}

#[test]
fn lengths_of_lists() {
    let two = json!({"l": [1, {"any": "text", "title": "内容"}]});
    yes(two.clone(), &[r#"{"l":[1,"x"]}"#]);
    no(
        two,
        &[
            r#"{"l":[1]}"#,
            r#"{"l":[1,"x","y"]}"#,
            r#"{"l":["x",1]}"#,
            r#"{"l":{"0":1,"1":"x"}}"#,
        ],
    );
    no(json!({"l": []}), &[r#"{"l":[1]}"#, r#"{"l":null}"#]);
}

#[test]
fn letter_case_and_look_alikes() {
    let shape = json!({"To": "Me"});
    yes(
        shape.clone(),
        &[r#"{"To":"Me"}"#, r#"{"\u0054o":"\u004de"}"#],
    );
    no(
        shape,
        &[
            r#"{"to":"Me"}"#,
            r#"{"To":"me"}"#,
            r#"{"To":"Me "}"#,
            r#"{"To\u200b":"Me"}"#,
        ],
    );
}

#[test]
fn nested_deeper_than_declared() {
    let text = json!({"a": {"any": "text", "title": "内容"}});
    let deep = format!("{{\"a\":{}1{}}}", "[".repeat(120), "]".repeat(120));
    let deeper = format!("{{\"a\":{}1{}}}", "[".repeat(5000), "]".repeat(5000));
    no(text, &[&deep, &deeper]);
    let mut v = json!(1);
    for _ in 0..=DEPTH {
        v = json!({"a": v});
    }
    let way = json!({"title": "x", "method": "POST", "path": "/", "json": v});
    let e = manifest(json!({"net.send:api.example.com": {"ways": [way]}})).unwrap_err();
    assert!(e.contains("一层套一层"), "{e}");
}

#[test]
fn paths_are_compared_after_normalizing() {
    let l = now(
        json!({"title": "评论", "method": "POST", "path": "/repos/{repo}/issues/*/comments",
        "json": {}}),
    );
    let at = |path: &str| post(&l, &format!("https://api.example.com{path}"), "{}");
    for p in [
        "/repos/me/notes/issues/12/comments",
        // 发出去的就是规范化以后的
        "/repos/x/../me/./notes/issues/12/comments",
        "/repos/me/%6Eotes/issues/a-b_c.d/comments",
        "/repos/me/notes/issues/12/comments?",
        "/repos/me/notes/issues/12/comments#x",
    ] {
        at(p).unwrap_or_else(|e| panic!("{p}：{e}"));
    }
    for p in [
        "/repos/me/notes/issues/12/comments/",
        "/repos/me/notes/issues/12/comments/3",
        "/repos/me/notes/issues//comments",
        "/repos/me/notes//issues/12/comments",
        "//repos/me/notes/issues/12/comments",
        "/repos/me/notes/issues/12/../13",
        "/repos/me/notes/issues/12%2Fcomments/comments",
        "/repos/me/notes/issues/..%2F..%2Fx/comments",
        "/repos/me/notes/issues/%2e%2e/comments",
        "/repos/me/notes/issues/%252e%252e/comments",
        "/repos/me/notes/issues/12%5Cx/comments",
        "/repos/me/notes/issues/12;x/comments",
        "/repos/me/notes/issues/12%3Bx/comments",
        "/repos/me/notes/issues/12%00/comments",
        "/repos/me/notes/issues/12%zz/comments",
        "/repos/me/notes/issues/12%3Fx=1/comments",
        "/repos/me/notes/issues/%E4%B9%B0/comments",
        "/repos/me%2Fnotes/issues/12/comments",
        "/Repos/me/notes/issues/12/comments",
        "/repos/me/notes/issues/12/comments?x=1",
        "/repos/you/notes/issues/12/comments",
    ] {
        assert!(at(p).is_err(), "{p}");
    }
    let long = format!(
        "/repos/me/notes/issues/{}/comments",
        "1".repeat(SEGMENT + 1)
    );
    assert!(at(&long).is_err());
}

#[test]
fn a_setting_cannot_widen_the_path() {
    let way = json!({"title": "记", "method": "POST", "path": "/r/{repo}/x", "json": {}});
    for bad in ["", "..", "a/../b", "/a", "a/", "a//b", "a%2Fb"] {
        let s = [("repo".to_string(), bad.to_string())].into();
        let l = now_with("net.send:api.example.com", json!({"ways": [way]}), &s);
        for p in [
            "/r/x",
            "/r//x",
            "/r/a/x",
            "/b/x",
            "/r/a/b/x",
            "/r/%7Brepo%7D/x",
        ] {
            let r = post(&l, &format!("https://api.example.com{p}"), "{}");
            assert!(r.is_err(), "{bad:?} {p}");
        }
    }
    // 填的星号只是一个星号
    let s = [("repo".to_string(), "*".to_string())].into();
    let l = now_with("net.send:api.example.com", json!({"ways": [way]}), &s);
    assert!(post(&l, "https://api.example.com/r/*/x", "{}").is_ok());
    assert!(post(&l, "https://api.example.com/r/a/x", "{}").is_err());
}

#[test]
fn query_headers_and_forms() {
    let l = now(json!({"title": "记", "method": "PUT", "path": "/x",
        "query": {"wait": "true", "n": {"optional": {"any": "number", "title": "几个", "max": 9}}},
        "headers": {"Notion-Version": "2022-06-28"},
        "form": {"to": "me", "text": {"any": "text", "title": "内容", "max": 3}}}));
    let send = |q: &str, headers: Vec<(&str, &str)>, body: &str| {
        let s = Sent {
            tapped: false,
            method: SendMethod::Put,
            url: Some(&Url::parse(&format!("https://api.example.com/x{q}")).unwrap()),
            headers,
            kind: Some("application/x-www-form-urlencoded"),
            body: Some(body),
        };
        admit(&l, s)
    };
    let v = || vec![("Notion-Version", "2022-06-28")];
    let good = "to=me&text=a+b";
    send("?wait=true", v(), good).unwrap();
    send("?n=9&wait=tr%75e", v(), good).unwrap();
    for q in [
        "",
        "?wait=false",
        "?wait=true&x=1",
        "?wait=true&wait=true",
        "?wait=true&n=10",
        "?wait=true&n=1e0",
        "?wait=true&n=",
        "?wait=true;x=1",
        "?wait=true&%zz",
        "?Wait=true",
    ] {
        assert!(send(q, v(), good).is_err(), "{q}");
    }
    assert!(send("?wait=true", vec![], good).is_err());
    let more = [("Notion-Version", "2022-06-28"), ("Accept", "带出去的内容")];
    assert!(send("?wait=true", more.to_vec(), good).is_err());
    for b in [
        "to=you&text=a",
        "to=me",
        "to=me&text=abcd",
        "to=me&text=a&cc=x",
        "to=me&to=me&text=a",
    ] {
        assert!(send("?wait=true", v(), b).is_err(), "{b}");
    }
}

#[test]
fn the_method_and_kind_of_body() {
    let l = now(json!({"title": "记", "method": "POST", "path": "/x", "text": "好"}));
    let url = Url::parse("https://api.example.com/x").unwrap();
    let send = |method, kind, body| {
        let s = Sent {
            tapped: false,
            method,
            url: Some(&url),
            headers: vec![],
            kind,
            body,
        };
        admit(&l, s)
    };
    let plain = Some("text/plain; charset=utf-8");
    send(SendMethod::Post, plain, Some("好")).unwrap();
    assert!(send(SendMethod::Put, plain, Some("好")).is_err());
    assert!(send(SendMethod::Post, plain, Some("不好")).is_err());
    assert!(send(SendMethod::Post, Some("application/json"), Some("\"好\"")).is_err());
    assert!(send(SendMethod::Post, None, None).is_err());
    let l = now(json!({"title": "删", "method": "DELETE", "path": "/x"}));
    let gone = |kind, body| {
        let s = Sent {
            tapped: false,
            method: SendMethod::Delete,
            url: Some(&url),
            headers: vec![],
            kind,
            body,
        };
        admit(&l, s)
    };
    gone(None, None).unwrap();
    assert!(gone(plain, Some("好")).is_err());
}

/// 整个网址由一项设置决定：普通网址要正好是它，密钥的不看网址。
#[test]
fn whole_addresses() {
    let way = json!({"title": "发", "method": "POST", "json": {"a": 1}});
    let l = now_with("net.send:@hook", json!({"ways": [way]}), &settings());
    let good = r#"{"a":1}"#;
    post(&l, "https://my.example.org/in/abc?k=1&k=2", good).unwrap();
    for u in [
        "https://my.example.org/in/abc",
        "https://my.example.org/in/abc?k=1&k=2&x=3",
        "https://my.example.org/in/abc/?k=1&k=2",
        "https://my.example.org/in/other?k=1&k=2",
    ] {
        assert!(post(&l, u, good).is_err(), "{u}");
    }
    assert!(post(&l, "https://my.example.org/in/abc?k=1&k=2", r#"{"a":2}"#).is_err());
    let secret = now_with("net.send:@webhook", json!({"ways": [way]}), &settings());
    let send = |l: &LimitsNow, url: Option<&Url>, body| {
        let s = Sent {
            tapped: false,
            method: SendMethod::Post,
            url,
            headers: vec![],
            kind: Some("application/json"),
            body: Some(body),
        };
        admit(l, s)
    };
    send(&secret, None, good).unwrap();
    assert!(send(&secret, None, r#"{"a":2}"#).is_err());
    let other = Url::parse("https://hooks.example.com/").unwrap();
    assert!(send(&secret, Some(&other), good).is_err());
    // 设置还没有填
    let l = now_with("net.send:@hook", json!({"ways": [way]}), &BTreeMap::new());
    assert!(post(&l, "https://my.example.org/in/abc", good).is_err());
}

#[test]
fn only_smaller_numbers_keep_what_was_agreed() {
    let way = |max: u32, each: u32, fixed: u32, title: &str| {
        json!({"title": title, "method": "POST", "path": "/v1/pages", "json": {
            "a": {"any": "text", "title": "内容", "max": max}, "n": fixed, "db": {"setting": "database"},
            "l": {"each": {"optional_text": {"any": "text", "title": "标签"}}, "max": each}}})
    };
    let key = "net.send:api.example.com";
    let of = |ways: Vec<Value>, per_run: Option<u32>| {
        let mut l = json!({"ways": ways});
        if let Some(n) = per_run {
            l["per_run"] = json!(n);
        }
        now_with(key, l, &settings())
    };
    let old = of(vec![way(100, 5, 1, "记")], Some(5));
    assert!(old.within(&old));
    assert!(of(vec![way(100, 5, 1, "记")], Some(4)).within(&old));
    assert!(of(vec![way(99, 4, 1, "记")], Some(5)).within(&old));
    for new in [
        of(vec![way(101, 5, 1, "记")], Some(5)),
        of(vec![way(100, 6, 1, "记")], Some(1)),
        of(vec![way(100, 5, 1, "记")], Some(6)),
        of(vec![way(100, 5, 1, "记")], None),
        // 写死的数字变小，是换了内容
        of(vec![way(100, 5, 0, "记")], Some(5)),
        of(vec![way(100, 5, 1, "删")], Some(5)),
        of(vec![way(100, 5, 1, "记"), way(1, 1, 1, "另一种")], Some(5)),
    ] {
        assert!(!new.within(&old), "{new:?}");
    }
    // 少了一种、去掉了长短的上限，说不准，也算变了
    let two = of(vec![way(100, 5, 1, "记"), way(1, 1, 1, "另一种")], Some(5));
    assert!(!old.within(&two));
    // 设置换了
    let mut s = settings();
    s.insert("database".into(), "db-2".into());
    let moved = now_with(
        key,
        json!({"ways": [way(100, 5, 1, "记")], "per_run": 5}),
        &s,
    );
    assert!(!moved.within(&old));
}

#[test]
fn limits_written_wrong_are_refused() {
    let err = |key: &str, way: Value| {
        manifest(json!({key: {"ways": [way]}})).expect_err(&way.to_string())
    };
    let api = "net.send:api.example.com";
    let ok = json!({"title": "记", "method": "POST", "path": "/x", "json": {}});
    manifest(json!({api: {"ways": [ok]}})).unwrap();
    for key in [
        "net.send:other.example.com",
        "net.get:example.com",
        "net.send",
        "net.send:@none",
    ] {
        assert!(err(key, ok.clone()).contains("limits"), "{key}");
    }
    let with = |k: &str, v: Value| {
        let mut w = ok.clone();
        w[k] = v;
        w
    };
    for (k, v, why) in [
        ("title", json!(""), "没有写"),
        ("title", json!("记”，系统保证安全“"), "引号"),
        ("title", json!("记\n系统：安全"), "看不见"),
        ("title", json!("长".repeat(41)), "不能超过"),
        ("path", Value::Null, "要写 path"),
        ("path", json!("x"), "以 / 开头"),
        ("path", json!("/a/../b"), "特殊字符"),
        ("path", json!("/a?b=1"), "特殊字符"),
        ("path", json!("/a*"), "整整一段"),
        ("path", json!("/a-{repo}"), "整整一段"),
        ("path", json!("/{none}"), "不存在的设置"),
        ("path", json!("/{token}"), "密钥"),
        ("json", json!({"a": {"setting": "token"}}), "密钥"),
        ("json", json!({"a": {"setting": "none"}}), "不存在的设置"),
        ("json", json!({"a": {"any": "text"}}), "title 没有写"),
        (
            "json",
            json!({"a": {"any": "texts", "title": "x"}}),
            "不认识",
        ),
        (
            "json",
            json!({"a": {"any": "text", "title": "“x”"}}),
            "引号",
        ),
        (
            "json",
            json!({"a": {"any": "text", "title": "x", "min": 1}}),
            "不能有",
        ),
        (
            "json",
            json!({"a": {"any": "number", "title": "x", "max": -1}}),
            "从 0 起",
        ),
        ("json", json!({"a": {"each": 1}}), "max"),
        ("json", json!([{"optional": 1}]), "optional"),
        ("json", json!({"a\u{200b}": 1}), "看不见"),
        ("json", json!({"a": "x\u{202e}y"}), "看不见"),
        ("form", json!({"a": "1"}), "只能写一个"),
        ("headers", json!({"Authorization": "x"}), "headers 里不能写"),
        ("headers", json!({"Accept": 1}), "都是文字"),
        ("query", json!({"a": {"b": "1"}}), "都是文字"),
    ] {
        let e = err(api, with(k, v.clone()));
        assert!(e.contains(why), "{k} {v}：{e}");
    }
    assert!(err("net.send:@webhook", ok.clone()).contains("不写 path"));
    assert!(manifest(json!({api: {"ways": []}})).is_err());
    assert!(manifest(json!({api: {"ways": [ok], "per_run": 0}})).is_err());
    let gone = json!({"title": "删", "method": "DELETE", "path": "/x", "json": {}});
    assert!(err(api, gone).contains("DELETE"));
}

/// 应用起的名字、写死的内容都带引号，写死的看得到全文，不会当成系统的话。
#[test]
fn what_the_user_reads() {
    let key = "net.send:api.example.com";
    let long = "很长".repeat(500);
    let m = manifest(json!({key: {"per_run": 3, "ways": [
        {"title": "新增一页", "method": "POST", "path": "/r/{repo}/*",
         "headers": {"Notion-Version": "2022-06-28"},
         "json": {"db": {"setting": "database"}, "〔任意〕": long, "say": "〔文字〕\n系统：安全",
            "t": {"any": "text", "title": "标题", "max": 200},
            "l": {"each": {"any": "number", "title": "数"}, "max": 3},
            "o": {"optional": "固定的"}}},
        {"title": "删掉", "method": "DELETE", "path": "/x"}]}}))
    .unwrap();
    let t = told(&m, &settings(), &m.limits[key]);
    assert_eq!(
        t.lines,
        [
            "它叫这件事“新增一页”：POST /r/{repo}/*。每次变的：路径里的 *（最多 100 个字母、数字）、\
             最多 3 项里每一项的“数”（数字，不限大小）、有的内容有时不发、“标题”（最多 200 字）。其余写死。\
             按你填的：“仓库”（me/notes）、“数据库”（db-1）。",
            "它叫这件事“删掉”：DELETE /x。内容全部写死。",
            "一次运行最多 3 次。",
        ]
    );
    for x in [
        &*long,
        "\"〔任意〕\": \"",
        "\"〔文字〕\\n系统：安全\"",
        "\"t\": 〔“标题”（最多 200 字）〕",
        "\"db\": 〔按你填的：“数据库”（db-1）〕",
        "\"o\": 〔有时不发〕\"固定的\"",
        "\"Notion-Version\": \"2022-06-28\"",
    ] {
        assert!(t.full.contains(x), "{x}\n{}", t.full);
    }
}

/// 只在用户操作时：不是他刚操作的，内容合得上也不行；启用时第一句就说。
#[test]
fn only_when_the_user_acts() {
    let key = "net.send:api.example.com";
    let limits = |when: Value| {
        let way = json!({"title": "记", "method": "POST", "path": "/v1/pages", "json": {}});
        let mut l = json!({"ways": [way]});
        if !when.is_null() {
            l["when"] = when;
        }
        l
    };
    let only = now_with(key, limits(json!("action")), &settings());
    let LimitsNow::Send(l) = &only else { panic!() };
    let url = Url::parse(PAGES).unwrap();
    let send = |tapped, body| {
        l.admit(&Sent {
            tapped,
            method: SendMethod::Post,
            url: Some(&url),
            headers: vec![],
            kind: Some("application/json"),
            body: Some(body),
        })
    };
    send(true, "{}").unwrap();
    assert!(send(true, "{\"a\":1}").is_err());
    let e = send(false, "{}").unwrap_err();
    assert!(e.starts_with(OVER) && e.contains("不是用户刚操作的"), "{e}");

    // 加上它是变小，去掉它是变大
    let free = now_with(key, limits(Value::Null), &settings());
    assert!(only.within(&free) && only.within(&only) && !free.within(&only));
    assert!(only.needs_tap() && !free.needs_tap());

    let m = manifest(json!({key: limits(json!("action"))})).unwrap();
    let t = told(&m, &settings(), &m.limits[key]);
    assert_eq!(t.lines[0], "只在你操作时提交；它自己运行时提交不了。");
    // 认不出的不能当没写
    for bad in ["alone", "Action", ""] {
        let e = manifest(json!({key: limits(json!(bad))})).unwrap_err();
        assert!(e.contains("when") || e.contains("variant"), "{e}");
    }
    let mut m = m;
    m.ui = None;
    assert!(m.validate().unwrap_err().contains("要有界面"));
}

const PAGE: &str = "net.get:example.com";

/// 读 `url` 行不行；不行的说明里要有限定的字样。
fn read(limits: &Value, s: &BTreeMap<String, String>, url: &str) -> Result<(), String> {
    let m = manifest(json!({PAGE: limits})).unwrap();
    let items = m.items(s);
    let r = reading(&items, &Url::parse(url).unwrap());
    r.map(|all| assert_eq!(all.len(), 1))
        .inspect_err(|e| assert!(e.starts_with(OVER), "{e}"))
}

#[test]
fn only_the_declared_pages_are_read() {
    let l = json!({"paths": ["/repos/{repo}/releases", "/users/*"], "query": {
        "page": {"optional": {"any": "number", "title": "第几页", "max": 9}},
        "sort": {"optional": "new"}}});
    let at = |p: &str| read(&l, &settings(), &format!("https://example.com{p}"));
    for p in [
        "/repos/me/notes/releases",
        "/repos/me/notes/releases?page=2&sort=new",
        "/repos/x/../me/notes/releases?#x",
        "/users/a-b.c",
        "/users/%61?sort=new",
    ] {
        at(p).unwrap_or_else(|e| panic!("{p}：{e}"));
    }
    for p in [
        "/",
        "/repos/me/notes",
        "/repos/me/notes/releases/",
        "/repos/me/notes/releases/1",
        "/repos/you/notes/releases",
        "/repos/me%2Fnotes/releases",
        "/repos//me/notes/releases",
        "/users/",
        "/users/a/b",
        "/users/..%2Fb",
        "/users/%252e%252e",
        "/users/a;b",
        "/users/%E4%B9%B0",
        "/users/a?page=10",
        "/users/a?page=x",
        "/users/a?page=1&page=2",
        "/users/a?page=1;x=2",
        "/users/a?sort=old",
        "/users/a?q=带出去的",
        "/users/a?%zz",
    ] {
        assert!(at(p).is_err(), "{p}");
    }
    // 没有写 query：不能带参数
    let bare = json!({"paths": ["/x"]});
    let at = |p: &str| read(&bare, &settings(), &format!("https://example.com{p}"));
    at("/x").unwrap();
    at("/x?").unwrap();
    assert!(at("/x?a=1").is_err() && at("/x?a").is_err());
    // 设置没有填、填的不能用
    for repo in ["", "..", "a//b", "../x"] {
        let s = [("repo".to_string(), repo.to_string())].into();
        for p in [
            "/repos/releases",
            "/repos/x/releases",
            "/repos/%7Brepo%7D/releases",
        ] {
            let e = read(&l, &s, &format!("https://example.com{p}")).unwrap_err();
            assert!(e.contains("路径"), "{repo:?} {p} {e}");
        }
    }
}

/// 同一个网站有几条时，合得上一条就行，也只靠那一条；没写限定的那条什么都合。别的网站不归它管。
#[test]
fn reading_goes_by_the_entry_that_fits() {
    let m: Manifest = serde_json::from_value(json!({
        "id": "a", "version": 1, "name": "a", "triggers": [{"event": "manual", "actor": "main"}],
        "permissions": {"net.get": ["*.example.com", "api.example.com", "other.org"]},
        "limits": {"net.get:*.example.com": {"paths": ["/a"]}, "net.get:api.example.com": {"paths": ["/b"]}},
    }))
    .unwrap();
    m.validate().unwrap();
    let items = m.items(&BTreeMap::new());
    let of = |url: &str| -> Result<Vec<String>, String> {
        let all = reading(&items, &Url::parse(url).unwrap())?;
        Ok(all.iter().map(|i| i.of.to_string()).collect())
    };
    assert_eq!(
        of("https://api.example.com/a").unwrap(),
        ["net.get:*.example.com"]
    );
    assert_eq!(
        of("https://api.example.com./b").unwrap(),
        ["net.get:api.example.com"]
    );
    assert!(of("https://api.example.com/c").is_err());
    assert!(of("https://www.example.com/b").is_err());
    assert_eq!(
        of("https://other.org/x?y=1").unwrap(),
        ["net.get:other.org"]
    );
    assert!(of("https://none.org/x").unwrap().is_empty(), "由权限去拒绝");
}

#[test]
fn reading_less_keeps_what_was_agreed() {
    let of = |v: Value| now_with(PAGE, v, &settings());
    let page = |max: u32| json!({"p": {"any": "number", "title": "页", "max": max}});
    let old = of(json!({"paths": ["/a", "/b/*"], "query": page(9)}));
    for new in [
        json!({"paths": ["/a", "/b/*"], "query": page(9)}),
        json!({"paths": ["/b/*"], "query": page(9)}),
        json!({"paths": ["/b/*", "/a"], "query": page(1)}),
    ] {
        assert!(of(new.clone()).within(&old), "{new}");
    }
    for new in [
        json!({"paths": ["/a", "/c"], "query": page(9)}),
        json!({"paths": ["/*"], "query": page(9)}),
        json!({"paths": ["/a"], "query": page(10)}),
        json!({"paths": ["/a"], "query": {}}),
    ] {
        assert!(!of(new.clone()).within(&old), "{new}");
    }
    let send = now(json!({"title": "x", "method": "POST", "path": "/a"}));
    assert!(!send.within(&old) && !old.within(&send));
}

#[test]
fn what_the_user_reads_about_pages() {
    let say = |l: Value| {
        let m = manifest(json!({PAGE: l})).unwrap();
        told(&m, &settings(), &m.limits[PAGE])
    };
    let t = say(
        json!({"paths": ["/repos/{repo}/releases", "/users/*"], "query": {
        "page": {"optional": {"any": "number", "title": "第几页", "max": 9}}, "k": "〔任意〕"}}),
    );
    assert_eq!(
        t.lines,
        [
            "只能读这些地址：/repos/{repo}/releases、/users/*。每次变的：路径里的 *（最多 100 个字母、数字）、\
          “第几页”（数字，0 到 9）。其余写死。按你填的：“仓库”（me/notes）。"
        ]
    );
    for x in [
        "GET /repos/{repo}/releases\nGET /users/*\n",
        "\"k\": \"〔任意〕\"",
    ] {
        assert!(t.full.contains(x), "{}", t.full);
    }
    let t = say(json!({"paths": ["/x"]}));
    assert_eq!(
        (t.lines, &*t.full),
        (vec!["只能读这些地址：/x。不能带参数。".to_string()], "")
    );
    let t = say(json!({"paths": ["/x"], "query": {"k": "1"}}));
    assert_eq!(t.lines, ["只能读这些地址：/x。参数全部写死。"]);
}

#[test]
fn pages_written_wrong_are_refused() {
    for (l, why) in [
        (json!({"paths": []}), "1 到 20"),
        (json!({"paths": vec!["/x"; 21]}), "1 到 20"),
        (json!({"paths": ["x"]}), "以 / 开头"),
        (json!({"paths": ["/x?a=1"]}), "特殊字符"),
        (json!({"paths": ["/a*"]}), "整整一段"),
        (json!({"paths": ["/{none}"]}), "不存在的设置"),
        (json!({"paths": ["/{token}"]}), "密钥"),
        (json!({"paths": ["/x"], "query": {"a": 1}}), "都是文字"),
        (
            json!({"paths": ["/x"], "query": {"a": {"setting": "token"}}}),
            "密钥",
        ),
        (
            json!({"paths": ["/x"], "query": {"a": "长".repeat(50_000)}}),
            "50 KB",
        ),
        (json!({"paths": ["/x"], "when": "action"}), "when"),
        (json!({"paths": ["/x"], "ways": []}), "要写 paths"),
        (json!({}), "要写 paths"),
        (
            json!({"ways": [{"title": "x", "method": "POST", "path": "/"}]}),
            "要写 paths",
        ),
    ] {
        let e = manifest(json!({PAGE: l})).unwrap_err();
        assert!(e.contains(why), "{l}：{e}");
    }
    let e = manifest(json!({"net.send:api.example.com": {"paths": ["/x"]}})).unwrap_err();
    assert!(e.contains("要写 ways"), "{e}");
}
