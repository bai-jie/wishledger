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

/// 往 `url` 用 POST 发 JSON 原文。
fn post(l: &LimitsNow, url: &str, json: &str) -> Result<(), String> {
    l.admit(&Sent {
        method: SendMethod::Post,
        url: Some(&Url::parse(url).unwrap()),
        headers: vec![],
        kind: Some("application/json"),
        body: Some(json),
    })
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
        l.admit(&Sent {
            method: SendMethod::Put,
            url: Some(&Url::parse(&format!("https://api.example.com/x{q}")).unwrap()),
            headers,
            kind: Some("application/x-www-form-urlencoded"),
            body: Some(body),
        })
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
        l.admit(&Sent {
            method,
            url: Some(&url),
            headers: vec![],
            kind,
            body,
        })
    };
    let plain = Some("text/plain; charset=utf-8");
    send(SendMethod::Post, plain, Some("好")).unwrap();
    assert!(send(SendMethod::Put, plain, Some("好")).is_err());
    assert!(send(SendMethod::Post, plain, Some("不好")).is_err());
    assert!(send(SendMethod::Post, Some("application/json"), Some("\"好\"")).is_err());
    assert!(send(SendMethod::Post, None, None).is_err());
    let l = now(json!({"title": "删", "method": "DELETE", "path": "/x"}));
    let gone = |kind, body| {
        l.admit(&Sent {
            method: SendMethod::Delete,
            url: Some(&url),
            headers: vec![],
            kind,
            body,
        })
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
        l.admit(&Sent {
            method: SendMethod::Post,
            url,
            headers: vec![],
            kind: Some("application/json"),
            body: Some(body),
        })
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
