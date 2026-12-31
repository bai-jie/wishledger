//! 两台真的核心，中间是假的网络（link/fake.rs）：从一台打开另一台；以及那一台不怀好意的时候。
//! 真的网络、真的浏览器在 tests/ui/link.py 里试。

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use miniz_oxide::deflate::compress_to_vec_zlib;
use serde_json::Value;

use super::*;
use crate::{
    approver::{Outcome, RuleSpec},
    command::{Command, Response},
    core::SystemOptions,
    devices::{DeviceRights, NewDevice},
    link::{
        ask::{Answer, Answers},
        fake::{Fake, Wires},
        links::Links,
        network::Network,
        secure::Identity,
    },
    web::{Web, guest::Guests},
};

fn system(root: &tempfile::TempDir, name: &str) -> Arc<System> {
    let home = root.path().canonicalize().unwrap().join(name);
    std::fs::create_dir(&home).unwrap();
    let mut options = SystemOptions::new(home.join("data"), &home);
    // 测试不联网
    options.updates = None;
    Arc::new(System::open(options).unwrap())
}

fn identity() -> Arc<Identity> {
    Arc::new(Identity::generate().unwrap().1)
}

fn meet(s: &System, key: DeviceKey, name: &str, rights: DeviceRights) {
    let new = NewDevice {
        key,
        name: name.into(),
        said: name.into(),
        kind: DeviceKind::Computer,
        mine: true,
        rights,
    };
    s.core().add_device(new).unwrap();
}

/// 收到的一个 HTTP 回答。头都是小写的。
struct Got {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Got {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
    fn header(&self, name: &str) -> Vec<&str> {
        let all = self.head.lines().filter_map(|l| l.split_once(": "));
        all.filter(|(k, _)| *k == name).map(|(_, v)| v).collect()
    }
}

/// 值为空的头不发。
fn http(host: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Got {
    let mut all = vec![("Host", host)];
    for h in headers {
        all.retain(|(k, _)| k != &h.0);
        all.push(*h);
    }
    let head: String = (all.iter().filter(|(_, v)| !v.is_empty()))
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    let port = host.rsplit(':').next().unwrap();
    let mut s = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    let n = body.len();
    let request = format!("{method} {path} HTTP/1.1\r\n{head}Content-Length: {n}\r\n\r\n{body}");
    s.write_all(request.as_bytes()).unwrap();
    let mut out = vec![];
    let _ = s.read_to_end(&mut out);
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..at]).to_lowercase();
    Got {
        status: head[9..12].parse().unwrap(),
        head,
        body: out[at + 4..].to_vec(),
    }
}

/// 登录过的一页：这一台自己的，或框里那一台的。
struct Page {
    host: String,
    cookie: String,
    token: String,
}

impl Page {
    fn new(url: &str) -> Self {
        let (origin, code) = url.split_once("/#code=").unwrap();
        let host = origin.strip_prefix("http://").unwrap().to_string();
        let mut page = Self {
            host,
            cookie: String::new(),
            token: String::new(),
        };
        let r = page.post("/api/login", &json!({"code": code}));
        assert_eq!(r.status, 200);
        let cookie = r.header("set-cookie").first().copied().unwrap_or_default();
        page.cookie = cookie.split(';').next().unwrap().into();
        page.token = r.json()["token"].as_str().unwrap().into();
        page
    }
    fn with(&self, path: &str, headers: &[(&str, &str)], body: &Value) -> Got {
        let origin = format!("http://{}", self.host);
        let mut all = vec![
            ("Origin", origin.as_str()),
            ("Content-Type", "application/json"),
            ("Cookie", &self.cookie),
            ("X-Wishledger-Token", &self.token),
        ];
        for h in headers {
            all.retain(|(k, _)| k != &h.0);
            all.push(*h);
        }
        http(&self.host, "POST", path, &all, &body.to_string())
    }
    fn post(&self, path: &str, body: &Value) -> Got {
        self.with(path, &[], body)
    }
    fn get(&self, path: &str) -> Got {
        let same = [("Sec-Fetch-Site", "same-origin")];
        http(&self.host, "GET", path, &same, "")
    }
    /// 像界面那样，一直问到做完。
    fn run(&self, c: &Command) -> Value {
        let mut r = self
            .post("/api/command", &serde_json::to_value(c).unwrap())
            .json();
        while let Some(job) = r["running"].as_u64() {
            r = self.post("/api/job", &json!({"job": job})).json();
        }
        r
    }
}

/// 从 `near` 打开 `far`。
struct Two {
    _root: tempfile::TempDir,
    wires: Arc<Wires>,
    near: Arc<System>,
    far: Arc<System>,
    net: Arc<Fake>,
    web: Arc<Web>,
    /// 这一台、那一台的设备公钥
    me: DeviceKey,
    it: DeviceKey,
}

const NAME: &str = "书房电脑";

impl Two {
    fn new(gives: DeviceRights) -> Self {
        Self::with(gives, |far, _| Arc::new(far))
    }
    /// `answers`：那一台怎样答。
    fn with(
        gives: DeviceRights,
        answers: impl FnOnce(Guests, &Arc<Wires>) -> Arc<dyn Answers>,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (near, far) = (system(&root, "near"), system(&root, "far"));
        let wires = Arc::new(Wires::default());
        let (here, there) = (wires.join(1), wires.join(2));
        let (me, it) = (identity(), identity());
        meet(&near, it.key(), NAME, DeviceRights::None);
        meet(&far, me.key(), "笔记本", gives);
        let links = Links::new(here, me.clone(), near.streams().clone());
        links.at(it.key(), there.address().unwrap());
        let guests = Guests(Web::inside(far.clone()));
        Links::new(there.clone(), it.clone(), far.streams().clone())
            .listen(answers(guests, &wires));
        Self {
            _root: root,
            wires,
            web: {
                near.use_links(links);
                Web::start(near.clone()).unwrap()
            },
            near,
            far,
            net: there,
            me: me.key(),
            it: it.key(),
        }
    }
    /// 不怀好意的一台，问什么都由 `says` 答。
    fn bad(says: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Self {
        Self::with(DeviceRights::None, |_, _| Arc::new(Bad(Box::new(says))))
    }
    fn login(&self) -> Page {
        Page::new(&self.web.open().unwrap().url)
    }
    fn outer(&self) -> Got {
        let host = self.web.address().to_string();
        http(&host, "GET", &format!("/there/{}", self.it), &[], "")
    }
    fn there(&self, own: &Page, what: &str) -> Value {
        own.post("/api/there", &json!({what: self.it})).json()
    }
    /// 像外层那样问，直到是 `is`。
    fn wait(&self, own: &Page, is: &str) -> Value {
        let limit = Instant::now() + Duration::from_secs(30);
        loop {
            let r = self.there(own, "look");
            let state = &r["ok"]["device"]["state"];
            if state["is"] == is {
                return r["ok"]["device"].clone();
            }
            assert!(Instant::now() < limit, "等不到 {is}：{r}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// 连上以后，框里登录好的那一页。
    fn open(&self, own: &Page) -> Page {
        self.wait(own, "up");
        Page::new(self.there(own, "open")["ok"]["url"].as_str().unwrap())
    }
}

/// 做完了，还没答复就断开。
struct Cut {
    guests: Guests,
    wires: Arc<Wires>,
    next: Arc<AtomicBool>,
}

impl Answers for Cut {
    fn knows(&self, who: &DeviceKey) -> bool {
        self.guests.knows(who)
    }
    fn accepts(&self, who: &DeviceKey, path: &str) -> usize {
        self.guests.accepts(who, path)
    }
    fn answer(&self, who: &DeviceKey, path: &str, body: Vec<u8>) -> Answer {
        let a = self.guests.answer(who, path, body);
        if self.next.swap(false, Ordering::SeqCst) {
            self.wires.cut();
        }
        a
    }
}

struct Bad(Box<dyn Fn(&str) -> Answer + Send + Sync>);

impl Answers for Bad {
    fn knows(&self, _: &DeviceKey) -> bool {
        true
    }
    fn accepts(&self, _: &DeviceKey, _: &str) -> usize {
        LARGEST
    }
    fn answer(&self, _: &DeviceKey, path: &str, _: Vec<u8>) -> Answer {
        (self.0)(path)
    }
}

/// 照格式编的一包页面。
fn packed(files: &Value) -> Answer {
    let json = files.to_string();
    let mut out = format!("{}\n", pack::sum(json.as_bytes())).into_bytes();
    out.extend(compress_to_vec_zlib(json.as_bytes(), 6));
    Answer::bytes(out)
}

fn said(kind: &'static str, status: u16) -> Answer {
    Answer {
        status,
        kind: kind.into(),
        body: b"x".to_vec(),
    }
}

/// 一条规则，看得出是在哪一台上加的。
fn a_rule() -> Command {
    Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Deny,
            app: None,
            capability: Some("notify".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: "从笔记本加的".into(),
        },
    }
}

fn rules(s: &System) -> usize {
    match s.execute(Command::Rules {}).unwrap() {
        Response::Rules(all) => (all.iter())
            .filter(|r| r.rule.spec.note == "从笔记本加的")
            .count(),
        r => panic!("{r:?}"),
    }
}

#[test]
fn a_device_is_opened_from_another() {
    let t = Two::new(DeviceRights::Approve);
    let own = t.login();
    // 外层是这一台自己的页面，只给那一个端口留了框
    let outer = t.outer();
    assert_eq!(outer.status, 200);
    let csp = outer.header("content-security-policy")[0];
    let (csp, inside) = csp.split_once("; frame-src ").unwrap();
    assert!(csp.contains("script-src 'self'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(outer.header("x-frame-options"), ["deny"]);
    let d = t.wait(&own, "up");
    assert_eq!((&d["name"], &d["mine"]), (&json!(NAME), &json!(true)));

    let page = t.open(&own);
    assert_eq!(inside, format!("http://{}", page.host));
    assert!(page.host.starts_with("localhost:") && page.cookie.is_empty());
    // 框里是那一台的页面，只有这一台自己的页面放得进框里
    let from_frame = [
        ("Sec-Fetch-Dest", "iframe"),
        ("Sec-Fetch-Site", "cross-site"),
    ];
    let html = http(&page.host, "GET", "/", &from_frame, "");
    assert_eq!((html.status, &html.body[..]), (200, asset("/").unwrap().1));
    let csp = html.header("content-security-policy")[0];
    assert!(csp.contains(&format!("frame-ancestors http://{};", own.host)));
    assert!(csp.ends_with("; sandbox allow-scripts allow-same-origin allow-forms"));
    assert!(html.header("x-frame-options").is_empty());
    for path in [
        "/main.js",
        "/app.css",
        "/icon.svg",
        "/engine.wasm",
        http::WORKER,
    ] {
        let got = page.get(path);
        let (kind, body) = asset(path).unwrap();
        assert_eq!(got.header("content-type"), [kind], "{path}");
        assert!(got.status == 200 && got.body == body, "{path}");
    }
    let worker = page.get(http::WORKER);
    let csp = worker.header("content-security-policy")[0];
    assert_eq!(csp, "default-src 'none'; script-src 'wasm-unsafe-eval'");

    // 做的事在那一台上，记的是这一台做的
    let status = page.post("/api/status", &json!({})).json();
    assert_eq!(status["guest"]["rights"], "approve");
    assert_eq!(page.run(&a_rule())["ok"]["result"], "rule_added");
    assert_eq!((rules(&t.near), rules(&t.far)), (0, 1));
    let status = own.post("/api/status", &json!({})).json();
    assert!(status["samples"].is_array() && status.get("guest").is_none());
}

/// 只能操作的，看得到、改不了；收回以后，开着的也马上不能用。
#[test]
fn an_open_page_does_only_what_that_device_allows_now() {
    let t = Two::new(DeviceRights::Operate);
    let own = t.login();
    let page = t.open(&own);
    let status = page.post("/api/status", &json!({})).json();
    assert_eq!(status["guest"]["rights"], "operate");
    assert_eq!(page.run(&Command::Apps {})["ok"]["result"], "apps");
    assert_eq!(page.run(&a_rule())["error"]["code"], "not_granted");
    assert_eq!(rules(&t.far), 0);
    let device = t.me;
    let give = |rights| {
        let c = Command::SetDeviceRights { device, rights };
        t.far.execute(c).unwrap();
    };
    give(DeviceRights::Approve);
    assert_eq!(page.run(&a_rule())["ok"]["result"], "rule_added");
    give(DeviceRights::None);
    // 开着的流断了，多半马上重新连上；断开的消息还没传到时，只知道断了
    let r = page.run(&Command::Apps {});
    let code = r["error"]["code"].as_str().unwrap();
    assert!(["not_granted", "offline"].contains(&code), "{r}");
    // 刷新框里的页面时知道不让看了，外层也说得出来
    page.get("/");
    let d = t.wait(&own, "refused");
    let why = d["state"]["why"].as_str().unwrap();
    assert!(why.contains("没有让你现在用的这台操作它"), "{why}");
}

/// 哪一边移除都马上不能用，不等重新连。
#[test]
fn a_removed_device_is_shut_out_at_once() {
    let t = Two::new(DeviceRights::Approve);
    let own = t.login();
    let page = t.open(&own);
    t.far
        .execute(Command::RemoveDevice { device: t.me })
        .unwrap();
    // 开着的流已经断了，重新连也不让；之后不再去试，直接说没有做
    assert_eq!(page.run(&a_rule())["error"]["code"], "offline");
    let r = page.run(&a_rule());
    let e = r["error"]["message"].as_str().unwrap();
    assert_eq!(r["error"]["code"], "offline", "{r}");
    assert!(e.contains("没有做"), "{e}");
    let why = t.wait(&own, "refused")["state"]["why"].clone();
    assert!(why.as_str().unwrap().contains("不认得"), "{why}");
    assert_eq!(rules(&t.far), 0);

    let t = Two::new(DeviceRights::Approve);
    let own = t.login();
    let page = t.open(&own);
    let device = t.it;
    t.near.execute(Command::RemoveDevice { device }).unwrap();
    assert_eq!(page.run(&a_rule())["error"]["code"], "unknown_device");
    for what in ["look", "open"] {
        let r = t.there(&own, what);
        assert_eq!(r["error"]["code"], "unknown_device", "{what}");
    }
    assert_eq!((page.get("/").status, rules(&t.far)), (403, 0));
}

/// 断开时说得清：没有连上的肯定没有做；问了一半的不知道，也不自动再问。
#[test]
fn a_lost_connection_tells_what_is_known() {
    let cut = Arc::new(AtomicBool::default());
    let t = Two::with(DeviceRights::Approve, |guests, wires| {
        let (wires, next) = (wires.clone(), cut.clone());
        Arc::new(Cut {
            guests,
            wires,
            next,
        })
    });
    let own = t.login();
    let page = t.open(&own);
    t.wires.leave(&t.net);
    cut.store(true, Ordering::SeqCst);
    let r = page.run(&a_rule());
    assert_eq!(r["error"]["code"], "offline", "{r}");
    let e = r["error"]["message"].as_str().unwrap();
    assert!(e.contains("不知道做了没有"), "{e}");
    let r = page.run(&a_rule());
    let e = r["error"]["message"].as_str().unwrap();
    assert!(e.contains("没有做"), "{e}");
    let d = t.wait(&own, "down");
    assert!(d["seen"].as_i64().unwrap() > 0);
    // 断着时文件照样有：框里还是断开以前的样子
    assert_eq!(page.get("/main.js").status, 200);
    assert_eq!(rules(&t.far), 1, "只做了一次");
}

/// 那扇门只给外层的框和框里自己的页面用。
#[test]
fn the_door_serves_only_the_frame() {
    let t = Two::new(DeviceRights::Approve);
    let own = t.login();
    let page = t.open(&own);
    let get = |path, headers: &[(&str, &str)]| http(&page.host, "GET", path, headers, "").status;
    assert_eq!(get("/main.js", &[]), 200);
    let port = page.host.split_once(':').unwrap().1;
    let by_number = format!("127.0.0.1:{port}");
    for host in ["evil.example", &by_number, &own.host] {
        assert_eq!(get("/", &[("Host", host)]), 421, "{host}");
    }
    for bad in [
        // 在标签页里直接打开，看不到是哪一台
        [("Sec-Fetch-Dest", "document"), ("Sec-Fetch-Site", "none")],
        [
            ("Sec-Fetch-Dest", "document"),
            ("Sec-Fetch-Site", "cross-site"),
        ],
        [
            ("Sec-Fetch-Dest", "script"),
            ("Sec-Fetch-Site", "same-site"),
        ],
        [
            ("Sec-Fetch-Dest", "image"),
            ("Sec-Fetch-Site", "cross-site"),
        ],
        // 不许留下 Service Worker：端口以后可能给别的设备用
        [
            ("Service-Worker", "script"),
            ("Sec-Fetch-Site", "same-origin"),
        ],
        [
            ("Sec-Fetch-Dest", "serviceworker"),
            ("Sec-Fetch-Site", "same-origin"),
        ],
    ] {
        assert_eq!(get("/", &bad), 403, "{bad:?}");
    }
    let frame = [("Sec-Fetch-Dest", "iframe")];
    assert_eq!((get("/", &frame), get("/main.js", &frame)), (200, 403));

    let home = json!({"command": "home"});
    let status = |headers: &[(&str, &str)]| page.with("/api/command", headers, &home).status;
    assert_eq!(status(&[]), 200);
    let around = format!("http://{}", own.host);
    for (header, want) in [
        (("X-Wishledger-Token", ""), 401),
        // 这一台自己的登录在这里没有用，反过来也一样
        (("X-Wishledger-Token", own.token.as_str()), 401),
        (("Origin", around.as_str()), 403),
        (("Origin", "null"), 403),
        (("Sec-Fetch-Site", "same-site"), 403),
        (("Content-Type", "text/plain"), 415),
    ] {
        assert_eq!(status(&[header]), want, "{header:?}");
    }
    let borrowed = [("X-Wishledger-Token", page.token.as_str())];
    let r = own.with("/api/there", &borrowed, &json!({"look": t.it}));
    assert_eq!(r.status, 401);
    // 不能经那一台再去别处，也问不到这一台自己的
    for path in [
        "/api/there",
        "/api/scan",
        "/api/login2",
        "/shell/status",
        "/",
    ] {
        assert_eq!(
            page.post(path, &json!({"look": t.it})).status,
            404,
            "{path}"
        );
    }
    // 关掉以后，框里的登录就没有用了
    t.there(&own, "close");
    assert_eq!(status(&[]), 401);
}

/// 每台设备各有一扇门，登录不通用。认不得的没有。
#[test]
fn every_device_has_its_own_door() {
    let root = tempfile::tempdir().unwrap();
    let (near, wires) = (system(&root, "near"), Arc::new(Wires::default()));
    let links = Links::new(wires.join(1), identity(), Arc::default());
    let far: Vec<_> = (2..4)
        .map(|n| {
            let (there, it) = (wires.join(n), identity());
            meet(&near, it.key(), &format!("第 {n} 台"), DeviceRights::None);
            links.at(it.key(), there.address().unwrap());
            let own = move |path: &str| match path {
                pack::PATH => Answer::bytes(pack::Pack::answer(b"")),
                _ => Answer::text(200, &format!("{n}")),
            };
            Links::new(there, it.clone(), Arc::default()).listen(Arc::new(Bad(Box::new(own))));
            it.key()
        })
        .collect();
    near.use_links(links);
    let web = Web::start(near).unwrap();
    let own = Page::new(&web.open().unwrap().url);
    let ask = |what: &str, key| own.post("/api/there", &json!({what: key})).json();
    let pages: Vec<_> = (far.iter())
        .map(|key| {
            let limit = Instant::now() + Duration::from_secs(30);
            while ask("look", *key)["ok"]["device"]["state"]["is"] != "up" {
                assert!(Instant::now() < limit, "连不上");
                std::thread::sleep(Duration::from_millis(20));
            }
            Page::new(ask("open", *key)["ok"]["url"].as_str().unwrap())
        })
        .collect();
    assert_ne!(pages[0].host, pages[1].host);
    for (i, p) in pages.iter().enumerate() {
        let r = p.post("/api/anything", &Value::Null);
        assert_eq!(r.body, format!("{}", i + 2).as_bytes());
        let other = [("X-Wishledger-Token", pages[1 - i].token.as_str())];
        let r = p.with("/api/anything", &other, &Value::Null);
        assert_eq!(r.status, 401);
    }
    // 没有配对过的：外层打得开，但里面放不进任何东西
    let stranger = identity().key();
    assert_eq!(ask("look", stranger)["error"]["code"], "unknown_device");
    let host = web.address().to_string();
    let outer = http(&host, "GET", &format!("/there/{stranger}"), &[], "");
    let csp = outer.header("content-security-policy")[0];
    assert!(csp.ends_with("; frame-src 'none'"), "{csp}");
    for bad in ["/there/", "/there/abc", "/there"] {
        assert_eq!(http(&host, "GET", bad, &[], "").status, 404, "{bad}");
    }
}

/// 那一台说的类型、状态，只认列出来的；管安全的头总是这一台写的。
#[test]
fn what_that_device_says_cannot_change_the_rules() {
    let evil = json!({
        "/": {"kind": "text/html; charset=utf-8", "text": "<script src=/evil.js></script>"},
        "/evil.js": {"kind": "text/javascript\r\nSet-Cookie: a=b", "text": "alert(1)"},
        "/a.exe": {"kind": "application/x-msdownload", "text": "MZ"},
        "/a.html": {"kind": "TEXT/HTML;charset=utf-7", "text": "+ADw-"},
        "/engine.wasm": {"kind": "application/wasm", "sum": "00"},
    });
    let t = Two::bad(move |path| match path {
        pack::PATH => packed(&evil),
        "/engine.wasm" => said("application/wasm", 200),
        "/api/moved" => said("application/json", 302),
        "/api/odd" => said("application/json\r\nLocation: http://evil.example", 7),
        "/api/out" => said("application/json", 401),
        "/api/page" => said("application/xhtml+xml", 200),
        _ => said("multipart/x-mixed-replace", 200),
    });
    let own = t.login();
    let page = t.open(&own);
    let text = "text/plain; charset=utf-8";
    let around = format!("frame-ancestors http://{};", own.host);
    let check = |got: Got, status, kind: &str, path: &str| {
        assert_eq!(got.status, status, "{path}");
        assert_eq!(got.header("content-type"), [kind], "{path}");
        let csp = got.header("content-security-policy");
        assert!(
            csp.len() == 1 && csp[0].contains(&around),
            "{path}：{csp:?}"
        );
        assert!(csp[0].contains("default-src 'none'") && csp[0].contains("sandbox"));
        assert_eq!(got.header("x-content-type-options"), ["nosniff"], "{path}");
        for no in ["set-cookie", "location", "content-disposition"] {
            assert!(got.header(no).is_empty(), "{path} {no}");
        }
    };
    let html = "text/html; charset=utf-8";
    check(page.get("/"), 200, html, "/");
    check(page.get("/evil.js"), 200, text, "/evil.js");
    check(page.get("/a.exe"), 200, text, "/a.exe");
    check(page.get("/a.html"), 200, html, "/a.html");
    check(page.get("/anything"), 200, text, "/anything");
    // 和包里说的不是同一份：照样给它自己的页面，但不留着
    check(page.get("/engine.wasm"), 200, "application/wasm", "wasm");
    let json = "application/json";
    let post = |path: &str| page.post(path, &Value::Null);
    check(post("/api/moved"), 502, json, "/api/moved");
    check(post("/api/odd"), 502, text, "/api/odd");
    check(post("/api/out"), 502, json, "/api/out");
    check(post("/api/page"), 200, text, "/api/page");
}

/// 页面看不懂、大得离谱、不让看：都说得出来，不会一直转。
#[test]
fn a_page_that_cannot_be_shown_is_explained() {
    let bomb = {
        let mut out = b"00\n".to_vec();
        out.extend(compress_to_vec_zlib(&vec![b' '; 40 << 20], 1));
        out
    };
    for (body, want) in [
        (b"no newline".to_vec(), "看不懂"),
        (b"00\nnot packed".to_vec(), "看不懂"),
        (b"00\n".to_vec(), "看不懂"),
        (bomb, "看不懂"),
    ] {
        let t = Two::bad(move |_| Answer::bytes(body.clone()));
        let d = t.wait(&t.login(), "refused");
        let why = d["state"]["why"].as_str().unwrap();
        assert!(why.contains(want), "{why}");
    }
    let t = Two::bad(|_| Answer::text(403, &"不让看".repeat(1000)));
    let d = t.wait(&t.login(), "refused");
    let why = d["state"]["why"].as_str().unwrap();
    assert!(why.starts_with("不让看") && why.chars().count() < 400);
}

/// 几十个文件合成一包；两台一样时什么都不用传。
#[test]
fn pages_travel_in_one_pack() {
    let own = pack::Pack::own();
    for path in ["/", "/main.js", "/app.css", "/characters.js", http::WORKER] {
        let f = own.file(path).unwrap_or_else(|| panic!("缺 {path}"));
        let (kind, body) = asset(path).unwrap();
        assert_eq!(f.kind, kind);
        assert_eq!(f.text.as_deref().map(str::as_bytes), Some(body), "{path}");
    }
    // 不是文字的只写是哪一份
    let engine = own.file("/engine.wasm").unwrap();
    let sum = pack::sum(asset("/engine.wasm").unwrap().1);
    assert_eq!((&engine.text, &engine.sum), (&None, &Some(sum)));
    // 外层不是给别的设备看的
    assert!(own.file("/there.js").is_none());

    let whole = pack::Pack::answer(b"");
    assert!(whole.len() < 700 << 10, "一包 {} KB", whole.len() >> 10);
    let read = pack::Pack::read(&whole, &[]).unwrap();
    assert_eq!(&read, own);
    let asked = pack::Pack::question(std::slice::from_ref(own));
    let short = pack::Pack::answer(asked.as_bytes());
    assert_eq!(short, format!("{}\n", own.sum).as_bytes());
    let have = [own.clone()];
    assert_eq!(&pack::Pack::read(&short, &have).unwrap(), own);
    // 说是手里没有的那一份
    assert!(pack::Pack::read(b"00\n", &have).is_none());
}

/// 安卓版：外壳说是哪一台的窗口，页面只问得到那一台；拿不到这一台的，移除后马上不能用。
#[test]
fn a_window_on_the_phone_reaches_only_its_device() {
    let t = Two::new(DeviceRights::Approve);
    let w = Windows::new(t.near.clone());
    let look =
        |w: &Windows, key: &DeviceKey| -> Value { serde_json::from_str(&w.look(key)).unwrap() };
    let limit = Instant::now() + Duration::from_secs(30);
    while look(&w, &t.it)["ok"]["state"]["is"] != "up" {
        assert!(Instant::now() < limit, "连不上：{}", look(&w, &t.it));
        std::thread::sleep(Duration::from_millis(20));
    }
    let head = |g: &Given, name| {
        (g.headers.iter().find(|(k, _)| *k == name))
            .unwrap()
            .1
            .clone()
    };
    let csp = "Content-Security-Policy";
    let home = w.file(&t.it, "/");
    assert_eq!((home.status, home.kind), (200, KINDS[0]));
    assert_eq!(*home.body, *asset("/").unwrap().1);
    let own = Policy::Own.headers();
    let own = &own.iter().find(|(k, _)| *k == csp).unwrap().1;
    assert_eq!(
        head(&home, csp),
        format!("{own}; sandbox {}", http::SANDBOX)
    );
    assert_eq!(head(&home, "X-Frame-Options"), "DENY");
    let worker = w.file(&t.it, http::WORKER);
    assert!(head(&worker, csp).starts_with("default-src 'none'; script-src 'wasm-unsafe-eval'"));
    let (engine, base64) = (w.file(&t.it, "/engine.wasm"), true);
    assert_eq!((engine.kind, engine.text().1), ("application/wasm", base64));

    // 问的是那一台，不是这一台
    let ask = |path: &str, body: &Value| {
        let g = w.call(&t.it, path, body.to_string().as_bytes());
        (
            g.status,
            serde_json::from_slice(&g.body).unwrap_or(Value::Null),
        )
    };
    let (_, status) = ask("/api/status", &json!({}));
    assert_eq!(status["guest"]["rights"], "approve");
    let add = serde_json::to_value(a_rule()).unwrap();
    let (_, mut r) = ask("/api/command", &add);
    while let Some(job) = r["running"].as_u64() {
        r = ask("/api/job", &json!({"job": job})).1;
    }
    assert_eq!(r["ok"]["result"], "rule_added", "{r}");
    assert_eq!((rules(&t.near), rules(&t.far)), (0, 1));
    // 外壳的、经它再去第三台的、不在 /api/ 下面的，都没有
    for path in [
        "/shell/photo",
        "/shell/share",
        "/held/1",
        "/pages",
        "api/status",
        "",
    ] {
        assert_eq!(ask(path, &json!({})).0, 404, "{path}");
    }
    assert_eq!(ask("/api/there", &json!({"look": t.it})).0, 404);
    let large = vec![b' '; LARGEST + 1];
    assert_eq!(w.call(&t.it, "/api/act", &large).status, 413);

    // 没有配对过的，和移除了的
    let stranger = identity().key();
    let device = t.it;
    t.near.execute(Command::RemoveDevice { device }).unwrap();
    for key in [stranger, t.it] {
        assert_eq!(look(&w, &key)["error"]["code"], "unknown_device");
        assert_eq!(
            (w.file(&key, "/").status, w.file(&key, "/main.js").status),
            (403, 403)
        );
        let r: Value = serde_json::from_slice(&w.call(&key, "/api/status", b"{}").body).unwrap();
        assert_eq!(r["error"]["code"], "unknown_device");
    }
}

/// 它的脚本一直问，也占不满这一台的线程；它答什么都不会成了别的类型、状态。
#[test]
fn a_hostile_window_on_the_phone_is_held_back() {
    let hold = Arc::new(Mutex::new(()));
    let slow = hold.clone();
    let t = Two::bad(move |path| {
        if path == "/api/slow" {
            drop(lock(&slow));
        }
        let mut a = Answer::bytes(vec![0xff, 0xfe]);
        (a.status, a.kind) = (302, "text/html".into());
        a
    });
    let w = Arc::new(Windows::new(t.near.clone()));
    // 先连上
    let limit = Instant::now() + Duration::from_secs(30);
    let up = || w.call(&t.it, "/api/x", b"{}");
    while up().status != 502 {
        assert!(Instant::now() < limit, "连不上");
        w.look(&t.it);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!((up().text().1, up().kind), (true, KINDS[0]));
    let held = lock(&hold);
    let window = w.window(&t.it);
    let all: Vec<_> = (0..ASKING * 2)
        .map(|_| {
            let (w, it) = (w.clone(), t.it);
            std::thread::spawn(move || w.call(&it, "/api/slow", b"{}").status)
        })
        .collect();
    // 多出来的不等，马上回绝
    let limit = Instant::now() + Duration::from_secs(30);
    while all.iter().filter(|a| a.is_finished()).count() < ASKING {
        assert!(Instant::now() < limit, "多出来的一直在等");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(held);
    let said: Vec<_> = all.into_iter().map(|a| a.join().unwrap()).collect();
    assert_eq!(
        said.iter().filter(|s| **s == 429).count(),
        ASKING,
        "{said:?}"
    );
    assert_eq!(window.asking.load(Ordering::SeqCst), 0);
}
