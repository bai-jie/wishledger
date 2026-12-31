//! 直接发字节，看界面服务怎样把关。
use std::{
    io::{Read, Write},
    net::TcpStream,
};

use super::{
    gate::{CODE_TIME, IDLE_TIME},
    *,
};
use crate::{
    approver::RuleSpec,
    core::SystemOptions,
    devices::{DeviceKind, DeviceRights, NewDevice},
};

struct Env {
    _root: tempfile::TempDir,
    web: Arc<Web>,
    host: String,
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Env {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap().join("home");
        std::fs::create_dir(&home).unwrap();
        let options = SystemOptions::new(home.join("data"), &home);
        let web = Web::start(Arc::new(System::open(options).unwrap())).unwrap();
        Self {
            _root: root,
            host: web.address().to_string(),
            web,
        }
    }

    fn raw(&self, bytes: &[u8]) -> Answer {
        let mut s = TcpStream::connect(self.web.address()).unwrap();
        s.write_all(bytes).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        Answer {
            status: head.get(9..12).map_or(0, |s| s.parse().unwrap()),
            head: head.to_lowercase(),
            body: body.into(),
        }
    }

    /// `headers` 里值为空的表示去掉这一项。
    fn post(&self, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let origin = format!("http://{}", self.host);
        let mut all = vec![
            ("Host", self.host.as_str()),
            ("Origin", &origin),
            ("Content-Type", "application/json"),
        ];
        for h in headers {
            all.retain(|(k, _)| k != &h.0);
            all.push(*h);
        }
        let head: String = all
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| format!("{k}: {v}\r\n"))
            .collect();
        let n = body.len();
        self.raw(
            format!("POST {path} HTTP/1.1\r\n{head}Content-Length: {n}\r\n\r\n{body}").as_bytes(),
        )
    }

    fn code(&self) -> String {
        let url = self.web.open().unwrap().url;
        url.split_once("#code=").unwrap().1.to_string()
    }

    /// 登录，返回 cookie 和令牌。
    fn login(&self) -> (String, String) {
        let a = self.post("/api/login", &[], &json!({"code": self.code()}).to_string());
        assert_eq!(a.status, 200, "{}", a.body);
        let cookie = a.head.split("set-cookie: ").nth(1).unwrap();
        assert!(cookie.contains("httponly") && cookie.contains("samesite=strict"));
        let v: Value = serde_json::from_str(&a.body).unwrap();
        let cookie = cookie.split(';').next().unwrap();
        (cookie.into(), v["token"].as_str().unwrap().into())
    }

    fn command(&self, (cookie, token): &(String, String), c: Value) -> Value {
        let headers = [("Cookie", cookie.as_str()), ("X-Wishledger-Token", token)];
        let a = self.post("/api/command", &headers, &c.to_string());
        assert_eq!(a.status, 200, "{}", a.body);
        serde_json::from_str(&a.body).unwrap()
    }
}

#[test]
fn pages_carry_security_headers_and_no_secrets() {
    let e = Env::new();
    let page = e.raw(format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", e.host).as_bytes());
    assert_eq!(page.status, 200);
    for want in [
        "default-src 'none'",
        "frame-ancestors 'none'",
        "script-src 'self'",
        "nosniff",
        "no-referrer",
        "no-store",
        "x-frame-options: deny",
        "cross-origin-resource-policy: same-origin",
    ] {
        assert!(page.head.contains(want), "{want}：{}", page.head);
    }
    assert!(!page.head.contains("unsafe") && !page.head.contains("set-cookie"));
    // 没有内联脚本和样式，没有外部地址
    for (path, ()) in [
        "/",
        "/app.css",
        "/view.css",
        "/view.js",
        "/pictures.js",
        "/prefill.js",
        "/give.js",
        "/qr.js",
        "/widgets.js",
        "/main.js",
        "/api.js",
        "/guest.js",
        "/there.css",
        "/there.js",
        "/dom.js",
        "/secret.js",
        "/inputs.js",
        "/words.js",
        "/home.js",
        "/me.js",
        "/place.js",
        "/look.js",
        "/looks.css",
        "/bench.css",
        "/workbench.js",
        "/looks.js",
        "/nav.js",
        "/samples.js",
        "/sample-looks.json",
        "/appbar.js",
        "/effects.js",
        "/moves.js",
        "/touch.js",
        "/motion.js",
        "/glass.js",
        "/bar.js",
        "/apps.js",
        "/wish.js",
        "/timeline.js",
        "/approvals.js",
        "/asking.js",
        "/auto.js",
        "/rules.js",
        "/mail.js",
        "/settings.js",
        "/about.js",
        "/download.js",
        "/phone-update.js",
        "/uninstall.js",
        "/permissions.js",
        "/characters.js",
        "/capabilities.js",
    ]
    .map(|p| (p, ()))
    {
        let (_, body) = asset(path).unwrap();
        let body = std::str::from_utf8(body).unwrap();
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "style=",
            "http://",
            "//cdn",
        ] {
            assert!(!body.contains(bad), "{path} 里有 {bad}");
        }
    }
    assert!(asset("/").unwrap().1.ends_with(b"</html>\n"));
    for path in [
        "/../Cargo.toml",
        "/api/command",
        "/%2e%2e/x",
        "/main.js?x",
        "//x",
    ] {
        let a = e.raw(format!("GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", e.host).as_bytes());
        assert_eq!(a.status, 404, "{path}");
    }
}

#[test]
fn login_codes_work_once() {
    let e = Env::new();
    let code = e.code();
    let body = json!({"code": code}).to_string();
    // 恶意网页就算知道口令也用不了，而且不会把它用掉
    let evil = [("Origin", "https://evil.example")];
    assert_eq!(e.post("/api/login", &evil, &body).status, 403);
    assert_eq!(e.post("/api/login", &[], &body).status, 200);
    assert_eq!(e.post("/api/login", &[], &body).status, 401);
    assert_eq!(e.post("/api/login", &[], r#"{"code":""}"#).status, 401);
    // 太久没用的作废
    let code = e.code();
    lock(&e.web.gate.codes)[0].1 = Instant::now().checked_sub(CODE_TIME).unwrap();
    let body = json!({"code": code}).to_string();
    assert_eq!(e.post("/api/login", &[], &body).status, 401);
}

#[test]
fn the_opening_page_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    for _ in 0..2 {
        let o = e.web.open().unwrap();
        let mode = o.page.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(std::fs::read_to_string(&o.page).unwrap().contains(&o.url));
    }
}

#[test]
fn every_request_is_authenticated() {
    let e = Env::new();
    let s = e.login();
    let (cookie, token) = (s.0.as_str(), s.1.as_str());
    let good = [("Cookie", cookie), ("X-Wishledger-Token", token)];
    let body = r#"{"command":"apps"}"#;
    let status = |extra: &[(&str, &str)]| {
        let mut h = good.to_vec();
        for x in extra {
            h.retain(|(k, _)| k != &x.0);
            h.push(*x);
        }
        e.post("/api/command", &h, body).status
    };
    assert_eq!(status(&[]), 200);
    // 两样缺一不可，也不能用别人的
    let other = e.login();
    for bad in [
        ("Cookie", ""),
        ("X-Wishledger-Token", ""),
        ("Cookie", other.0.as_str()),
        ("X-Wishledger-Token", other.1.as_str()),
        ("X-Wishledger-Token", "undefined"),
    ] {
        assert_eq!(status(&[bad]), 401, "{bad:?}");
    }
    // DNS rebinding：浏览器会带上攻击者的域名
    let port = e.host.split_once(':').unwrap().1;
    let localhost = format!("localhost:{port}");
    for host in ["evil.example", localhost.as_str(), "127.0.0.1", ""] {
        assert_eq!(status(&[("Host", host)]), 421, "{host}");
    }
    // 跨站请求
    for origin in ["", "null", "https://evil.example", "http://127.0.0.1:1"] {
        assert_eq!(status(&[("Origin", origin)]), 403, "{origin}");
    }
    for site in ["cross-site", "same-site", "none"] {
        assert_eq!(status(&[("Sec-Fetch-Site", site)]), 403, "{site}");
    }
    assert_eq!(status(&[("Sec-Fetch-Site", "same-origin")]), 200);
    for kind in [
        "",
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
        "text/plain; application/json",
    ] {
        assert_eq!(status(&[("Content-Type", kind)]), 415, "{kind}");
    }
    // 其他方法都不行，预检也得不到许可
    for method in ["GET", "PUT", "DELETE", "OPTIONS"] {
        let r = format!(
            "{method} /api/command HTTP/1.1\r\nHost: {}\r\nCookie: {cookie}\r\nX-Wishledger-Token: {token}\r\n\r\n",
            e.host
        );
        let a = e.raw(r.as_bytes());
        assert!([404, 405].contains(&a.status), "{method} {}", a.status);
        assert!(!a.head.contains("access-control"));
    }
    // 很久没动静就作废
    for s in lock(&e.web.gate.sessions).iter_mut() {
        s.used = Instant::now().checked_sub(IDLE_TIME).unwrap();
    }
    assert_eq!(status(&[]), 401);
}

#[test]
fn only_listed_commands_run() {
    let e = Env::new();
    let s = e.login();
    for c in [
        json!({"command": "start_agent", "agent": {"workdir": "~/x", "task": "", "conversation": "", "allow_commands": true}}),
        json!({"command": "agent_request", "run": 1, "capability": "cmd.run", "args": {"command": "id"}}),
        json!({"command": "end_agent", "run": 1}),
        json!({"command": "types"}),
        json!({"command": "set_llm_config", "use": "wish", "config": {"command": ["/bin/sh", "-c", "id"]}}),
        json!({"command": "install", "package": {"manifest": {"id": "x", "version": 1, "name": "x"}, "sources": {}}}),
        json!({"command": "nothing"}),
    ] {
        let r = e.command(&s, c.clone());
        assert_eq!(r["error"]["code"], "invalid", "{c} {r}");
    }
    // 没有一条进了账本
    let r = e.command(&s, json!({"command": "records"}));
    assert_eq!(r["ok"]["data"], json!([]));

    let rule = RuleSpec {
        outcome: crate::approver::Outcome::Deny,
        app: None,
        capability: Some("notify".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: "<img src=x onerror=alert(1)>".into(),
    };
    let r = e.command(&s, json!({"command": "add_rule", "rule": rule}));
    assert_eq!(r["ok"]["result"], "rule_added", "{r}");
}

#[test]
fn llm_settings_only_change_model_and_budget() {
    for what in [LlmUse::Approval, LlmUse::Wish] {
        let default = LlmConfig::default_for(what).command;
        let with = |after: &str, v: &str| {
            let mut c = default.clone();
            let i = c.iter().position(|a| a == after).unwrap() + 1;
            c[i] = v.into();
            is_default_but_model(what, &LlmConfig { command: c })
        };
        assert!(with("--model", "opus") && with("--model", "claude-opus-4-1[1m]"));
        assert!(with("--max-budget-usd", "1.5"));
        for bad in ["", "--dangerously-skip-permissions", "a b", "$(id)"] {
            assert!(!with("--model", bad), "{bad}");
        }
        for bad in ["", "0", "nan", "inf", "1e2", "-1", "100"] {
            assert!(!with("--max-budget-usd", bad), "{bad}");
        }
        assert!(!with("--tools", "Bash") && !with("--setting-sources", "user"));
        let mut c = default.clone();
        c[0] = "/tmp/claude".into();
        assert!(!is_default_but_model(what, &LlmConfig { command: c }));
        let mut c = default.clone();
        c.push("--add-dir".into());
        assert!(!is_default_but_model(what, &LlmConfig { command: c }));
    }
}

#[test]
fn malformed_and_oversized_requests_are_refused() {
    let e = Env::new();
    let h = format!("Host: {}\r\n", e.host);
    for (r, want) in [
        ("garbage\r\n\r\n".to_string(), 400),
        (format!("GET / HTTP/1.1\r\n{h}{h}\r\n"), 421),
        (format!("GET http://{}/ HTTP/1.1\r\n{h}\r\n", e.host), 404),
        (
            format!("POST /api/login HTTP/1.1\r\n{h}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
            400,
        ),
        (
            format!(
                "POST /api/login HTTP/1.1\r\n{h}Content-Length: 1\r\nContent-Length: 2\r\n\r\na"
            ),
            400,
        ),
        (
            format!("POST /api/login HTTP/1.1\r\n{h}Content-Length: +5\r\n\r\nhello"),
            400,
        ),
        (
            format!("POST /api/login HTTP/1.1\r\n{h}Content-Length: 99999999\r\n\r\n"),
            413,
        ),
        (
            format!("GET / HTTP/1.1\r\n{h}X: {}\r\n\r\n", "a".repeat(20_000)),
            431,
        ),
        (
            format!("GET / HTTP/1.1\r\n{h}\r\nGET /api HTTP/1.1\r\n\r\n"),
            400,
        ),
    ] {
        let a = e.raw(r.as_bytes());
        assert_eq!(a.status, want, "{}", r.chars().take(80).collect::<String>());
    }
    // 嵌套很深的 JSON 不会撑爆栈
    let s = e.login();
    let deep = format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000));
    let headers = [("Cookie", s.0.as_str()), ("X-Wishledger-Token", &s.1)];
    let a = e.post("/api/command", &headers, &deep);
    assert!(a.body.contains("invalid"), "{}", a.body);
}

/// 占着连接不说话的会被关掉，之后别人照常能用。
#[test]
fn slow_connections_are_dropped() {
    let e = Env::new();
    let get = format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", e.host);
    let count = || e.web.connections.load(Ordering::Relaxed);
    // 机器忙时，占满之前最早的可能已经到时限了：补上。时限只用来防止一直等
    let limit = Instant::now() + Duration::from_secs(60);
    let mut held = vec![];
    loop {
        assert!(Instant::now() < limit, "占不满");
        for _ in count()..Web::MOST {
            let mut s = TcpStream::connect(e.web.address()).unwrap();
            let _ = s.write_all(b"GET / HT");
            held.push(s);
        }
        std::thread::sleep(Duration::from_millis(20));
        if count() < Web::MOST {
            continue;
        }
        // 满了：直接关掉，不排队
        let mut s = TcpStream::connect(e.web.address()).unwrap();
        let _ = s.write_all(get.as_bytes());
        let mut out = vec![];
        let _ = s.read_to_end(&mut out);
        // 有回答的话，只能是其间空出来了
        if out.is_empty() {
            break;
        }
    }
    // 慢慢地一次发一个字节也拖不过时限：拖得过的话，永远不会空出来
    let limit = Instant::now() + Duration::from_secs(60);
    while count() > 0 {
        assert!(Instant::now() < limit, "一直占着");
        for s in &mut held {
            let _ = s.write_all(b"T");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(e.raw(get.as_bytes()).status, 200);
}

/// 一个连接的源地址可以是 127.0.0.0/8 里的任何一个，不能借此躲过“是不是别的用户”的检查。
#[test]
#[cfg(target_os = "linux")]
fn only_the_plain_loopback_address_may_connect() {
    use rustix::net::{AddressFamily, SocketType, bind, connect, socket};
    let e = Env::new();
    let get = |from: [u8; 4]| {
        let s = socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
        bind(&s, &SocketAddr::from((from, 0))).unwrap();
        connect(&s, &e.web.address()).unwrap();
        let mut s = TcpStream::from(s);
        let _ = write!(s, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", e.host);
        let mut out = vec![];
        let _ = s.read_to_end(&mut out);
        !out.is_empty()
    };
    assert!(get([127, 0, 0, 1]));
    assert!(!get([127, 0, 0, 2]));
}

#[test]
fn characters_come_from_the_core() {
    let s = &*CHARACTERS;
    for want in ["[0,31]", "[127,159]", "[8232,8238]", "[917504,917631]"] {
        assert!(s.contains(want), "{want}：{s}");
    }
}

/// 附带的应用都列得出来，各在一类里；给别的应用用的单独一类，在最后。
#[test]
fn samples_are_valid() {
    let all = json!(crate::bundled::samples());
    let all = all.as_array().unwrap();
    let mut ids: Vec<_> = all.iter().map(|s| s["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    let mut want: Vec<_> = (crate::bundled::packages().iter())
        .map(|p| &*p.manifest.id)
        .collect();
    want.sort_unstable();
    assert_eq!(ids, want);
    assert_eq!(ids.len(), 22);

    let last = &all.last().unwrap()["shelf"];
    for s in all {
        assert_eq!(s["helper"] == true, s["shelf"] == *last, "{s}");
    }
    assert_eq!(all.iter().filter(|s| s["usual"] == true).count(), 4);
    assert!(
        all.iter()
            .all(|s| s["usual"] == false || s["helper"] == false)
    );
}

/// 装之前看的：要什么、什么时候运行、先要填什么，和清单对得上。
#[test]
fn a_bundled_app_can_be_read_before_installing() {
    let e = Env::new();
    let s = e.login();
    let ask = |app: &str| e.command(&s, json!({"command": "bundled_app", "app": app}));
    let word = &ask("word-digest")["ok"]["data"];
    let said = word["permissions"].to_string();
    for want in [
        "fs.read_raw（",
        "设置“看哪个文件夹”决定的",
        "由“Word 读取”来做，和它一起启用",
    ] {
        assert!(said.contains(want), "{want}：{said}");
    }
    assert_eq!(word["settings"], json!(["看哪个文件夹"]));
    let tidy = ask("tidy-downloads")["ok"]["data"]["permissions"].to_string();
    assert!(
        tidy.contains("：~/Downloads（设置“要整理的文件夹”，可以改）"),
        "{tidy}"
    );
    let chat = &ask("chat")["ok"]["data"];
    let said = chat["permissions"].to_string();
    assert!(said.contains("llm.ask（问模型"), "{said}");
    assert!(said.contains("）：陪你聊天"), "{said}");
    let docx = &ask("docx-reader")["ok"]["data"];
    assert_eq!(docx["helper"], true);
    assert_eq!(docx["permissions"], json!([]));
    assert_eq!(docx["triggers"], json!([]));
    assert_eq!(ask("no-such-app")["error"]["code"], "invalid");
    // 只是看，没有装
    let apps = e.command(&s, json!({"command": "apps"}));
    assert_eq!(apps["ok"]["data"], json!([]));
}

/// 应用文件可以大，但只有登录后、只在这一个接口。
#[test]
fn app_files_go_through_their_own_path() {
    let e = Env::new();
    let s = e.login();
    let headers = [("Cookie", s.0.as_str()), ("X-Wishledger-Token", &*s.1)];
    let file = |data: usize| {
        json!({"wishledger_app": 3, "kind": "backup", "exported_at": "2026-01-01T00:00:00Z",
            "manifest": {"id": "aa", "version": 1, "name": "甲", "ui": {"actor": "main"},
                "permissions": {"state": true}},
            "code": {"main": ["export async function view(): Promise<View> { return { type: 'text', text: '' }; }",
                "export async function act() {}"]},
            "data": {"k": "a".repeat(data), "l": "a".repeat(data)}})
    };
    let big = file(700_000).to_string();
    assert_eq!(e.post("/api/import", &[], &big).status, 413);
    assert_eq!(e.post("/api/command", &headers, &big).status, 413);
    assert_eq!(e.post("/api/import", &[], &file(1).to_string()).status, 401);
    let r = e.command(&s, json!({"command": "import_app", "file": file(1)}));
    assert_eq!(r["error"]["code"], "invalid");
    // 装之前看：不运行代码，所以这里也行；没登录、内容大时一样
    assert_eq!(e.post("/api/inspect", &[], &big).status, 413);
    let small = file(1).to_string();
    assert_eq!(e.post("/api/inspect", &[], &small).status, 401);
    let r = e.command(&s, json!({"command": "inspect_app_file", "file": file(1)}));
    assert_eq!(r["error"]["code"], "invalid");
    let a = e.post("/api/inspect", &headers, &big);
    assert!(a.body.contains("\"items\":2"), "{}", a.body);
    let a = e.post("/api/import", &headers, "{\"wishledger_app\": 3");
    assert!(a.body.contains("不完整"), "{}", a.body);
    // 这里没有帮手程序：查过文件，到了要运行代码才停下
    let a = e.post("/api/import", &headers, &big);
    assert!(a.body.contains("沙箱"), "{}", a.body);
}

/// 外壳转交的也一样：装之前看和装，收得下一样大的文件。
#[test]
fn the_shell_can_pass_on_a_whole_app_file() {
    let e = Env::new();
    let big = " ".repeat(http::MAX_BODY + 1);
    for path in [IMPORT, INSPECT] {
        let (status, r) = e.web.call(path, big.as_bytes());
        assert_eq!(status, 200, "{path}");
        assert!(String::from_utf8_lossy(&r).contains("不完整"), "{path}");
    }
    assert_eq!(e.web.call("/api/command", big.as_bytes()).0, 413);
}

/// 别的设备发起的，只有它自己取得到结果；取的时候权限不够了也不给。
#[test]
fn results_go_only_to_the_device_that_asked() {
    let e = Env::new();
    let (a, b) = (DeviceKey([1; 32]), DeviceKey([2; 32]));
    let core = e.web.system.core();
    for (key, name) in [(a, "甲"), (b, "乙")] {
        core.add_device(NewDevice {
            key,
            name: name.into(),
            said: String::new(),
            kind: DeviceKind::Phone,
            mine: true,
            rights: DeviceRights::Approve,
        })
        .unwrap();
    }
    let result = r#"{"ok":1}"#;
    let put = |id, from: Option<Need>| {
        let from = from.map(|need| (a, need));
        let done = Some((Instant::now(), result.as_bytes().to_vec()));
        lock(&e.web.jobs).all.insert(id, Work { from, done });
    };
    let take = |who: Option<&DeviceKey>, id: u64| {
        let body = json!({"job": id}).to_string();
        let (_, r) = match who {
            Some(d) => e.web.call_from(d, JOB, body.as_bytes()),
            None => e.web.call(JOB, body.as_bytes()),
        };
        String::from_utf8(r.into_owned()).unwrap()
    };
    put(71, Some(Need::Approve));
    put(72, None);
    // 编号猜得到，但不是它的
    for (who, id) in [(None, 71), (Some(&b), 71), (Some(&a), 72), (Some(&b), 72)] {
        assert!(take(who, id).contains("not_found"), "{who:?} {id}");
    }
    assert_eq!(take(Some(&a), 71), result);
    assert!(take(Some(&a), 71).contains("not_found"), "只给一次");
    assert_eq!(take(None, 72), result);

    put(73, Some(Need::Approve));
    put(74, Some(Need::Operate));
    core.set_device_rights(&a, DeviceRights::Operate).unwrap();
    assert!(take(Some(&a), 73).contains("not_granted"));
    assert_eq!(take(Some(&a), 74), result);
}

/// 一台别的设备占得再满，也不耽误这一台自己的和别的设备的。
#[test]
fn one_device_cannot_take_all_the_room() {
    let (a, b) = (DeviceKey([1; 32]), DeviceKey([2; 32]));
    let mut jobs = Jobs::default();
    let doing = |who: Option<DeviceKey>| Work {
        from: who.map(|d| (d, Need::Operate)),
        done: None,
    };
    for id in 0..MAX_DEVICE_JOBS as u64 {
        assert!(jobs.make_room(Some(&a)));
        jobs.all.insert(id, doing(Some(a)));
    }
    assert!(!jobs.make_room(Some(&a)));
    assert!(jobs.make_room(Some(&b)) && jobs.make_room(None));
    // 做完了没来取的，丢掉最早的一个
    for id in [3, 5] {
        jobs.all.get_mut(&id).unwrap().done = Some((Instant::now(), vec![]));
    }
    assert!(jobs.make_room(Some(&a)));
    assert!(!jobs.all.contains_key(&3) && jobs.all.contains_key(&5));
    // 这一台自己的照旧：只数没做完的
    for id in 100..100 + MAX_JOBS as u64 {
        assert!(jobs.make_room(None));
        jobs.all.insert(id, doing(None));
    }
    assert!(!jobs.make_room(None) && jobs.make_room(Some(&b)));
    jobs.all.get_mut(&100).unwrap().done = Some((Instant::now(), vec![]));
    assert!(jobs.make_room(None) && jobs.all.contains_key(&100));
}

/// 每一页都要表态：整套外观都用，还是要看清再决定、只换底色。漏了的当成后一种。
#[test]
fn every_page_says_how_much_of_the_look_it_takes() {
    let look = include_str!("assets/look.js");
    let list = |name: &str| -> Vec<&str> {
        let (_, rest) = look.split_once(&format!("const {name} = [")).unwrap();
        let (all, _) = rest.split_once(']').unwrap();
        all.split(", ").map(|x| x.trim_matches('"')).collect()
    };
    let (full, careful) = (list("FULL"), list("CAREFUL"));
    let main = include_str!("assets/main.js");
    let pages: Vec<_> = (main.lines())
        .filter_map(|l| l.strip_prefix("  [\"")?.split('"').next())
        // 另外的一页（there.js）
        .chain(["there"])
        .collect();
    assert!(pages.len() > 15, "{pages:?}");
    for p in &pages {
        assert!(full.contains(p) != careful.contains(p), "{p}");
    }
    assert_eq!(pages.len(), full.len() + careful.len());
}

/// 间距只用 `--s1` 到 `--s8`（docs/interaction.md 的“布局”）。3 像素以下的微调不管；别的例外在同一行注明“不是间距”。
#[test]
fn spacing_comes_from_the_scale() {
    let mut wrong = vec![];
    for (file, css) in [
        ("app.css", include_str!("assets/app.css")),
        ("shell.css", include_str!("assets/shell.css")),
        ("looks.css", include_str!("assets/looks.css")),
        ("bench.css", include_str!("assets/bench.css")),
        ("effects.css", include_str!("assets/effects.css")),
        ("view.css", include_str!("assets/view.css")),
        ("there.css", include_str!("assets/there.css")),
    ] {
        for (n, line) in css.lines().enumerate() {
            if line.contains("不是间距") {
                continue;
            }
            for part in line.split(['{', ';', '}']) {
                let Some((name, value)) = part.split_once(':') else {
                    continue;
                };
                let name = name.trim();
                let spacing = name == "gap"
                    || name.ends_with("-gap")
                    || ["margin", "padding"].iter().any(|p| {
                        name.strip_prefix(p)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
                    });
                let large = value.match_indices("px").any(|(at, _)| {
                    let before = &value[..at];
                    let start = before
                        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
                        .map_or(0, |i| i + 1);
                    before[start..].parse::<f64>().is_ok_and(|p| p > 3.0)
                });
                if spacing && large {
                    wrong.push(format!("{file}:{}：{}", n + 1, part.trim()));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "间距要用 --s1 到 --s8：\n{}",
        wrong.join("\n")
    );
}

/// 画布的引擎在自己的 Worker 里，那里不能联网；别的页面不许编译 WASM。
#[test]
fn only_the_canvas_worker_runs_wasm() {
    let csp = |path| {
        let headers = page(path).unwrap().headers;
        let found = headers
            .iter()
            .find(|(k, _)| *k == "Content-Security-Policy");
        found.unwrap().1.clone()
    };
    assert_eq!(
        csp("/canvas-worker.js"),
        "default-src 'none'; script-src 'wasm-unsafe-eval'"
    );
    assert!(!csp("/").contains("wasm") && csp("/").contains("worker-src 'self'"));
}

/// 安卓的外壳只收文字，引擎要写成 base64。
#[test]
fn files_that_are_not_text_are_marked() {
    let (body, base64) = page("/engine.wasm").unwrap().text();
    assert!(base64 && body.starts_with("AGFzbQ"));
    let (body, base64) = page("/").unwrap().text();
    assert!(!base64 && body.contains("<html"));
}

/// 带着当场选的文件的操作可以大，但只有登录后、只在这一个接口、只收界面操作。
#[test]
fn picked_files_go_through_their_own_path() {
    let e = Env::new();
    let s = e.login();
    let headers = [("Cookie", s.0.as_str()), ("X-Wishledger-Token", &*s.1)];
    let act = |n: usize| {
        json!({"command": "app_act", "app": "aa", "version": 1, "action": "a", "tap": "t",
            "values": {"doc": ""}, "picked": {"doc": {"name": "a.txt", "data": "AAAA".repeat(n)}}})
        .to_string()
    };
    let big = act(200_000);
    assert_eq!(e.post("/api/act", &[], &big).status, 413);
    assert_eq!(e.post("/api/act", &[], &act(1)).status, 401);
    assert_eq!(e.post("/api/command", &headers, &big).status, 413);
    let a = e.post("/api/act", &headers, &big);
    assert!(a.body.contains("没有安装应用"), "{}", a.body);
    let a = e.post("/api/act", &headers, "{\"command\":\"home\"}");
    assert!(a.body.contains("只收界面操作"), "{}", a.body);
    let huge = "a".repeat(crate::picking::MAX_BODY + 1);
    assert_eq!(e.post("/api/act", &headers, &huge).status, 413);
}
