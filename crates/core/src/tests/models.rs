//! 模型都是假的：本机的一个 HTTP 服务，按顺序给出事先放好的回答。

use std::{collections::VecDeque, net::TcpStream};

use super::*;
use crate::{
    models::{Cost, ListedModel, ModelConfig, ModelParams, ModelService, ModelsInfo, Price},
    secrets::SecretValue,
};

pub const KEY: &str = "sk-model-abc123";

#[derive(Clone)]
pub struct Got {
    pub path: String,
    pub head: String,
    pub body: Value,
}

/// 流里依次做的。
#[derive(Clone)]
pub enum Part {
    Send(String),
    /// 可以切在字的中间
    Bytes(Vec<u8>),
    Wait(u64),
    /// 一直不断开，直到对方断开
    Hold,
}

/// 流里的一个事件。
pub fn event(v: Value) -> Part {
    Part::Send(format!("data: {v}\n\n"))
}

pub fn delta(delta: Value) -> Part {
    event(
        json!({"id": "gen-1", "model": "fast-0101", "choices": [{"index": 0, "delta": delta, "finish_reason": null}]}),
    )
}

/// 答完了：先说原因，再给花费，和真实的服务一样。
pub fn finish(why: &str, cost: f64) -> Vec<Part> {
    let done = json!([{"index": 0, "delta": {"content": ""}, "finish_reason": why}]);
    vec![
        event(json!({"choices": done})),
        event(
            json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 10, "cost": cost}}),
        ),
        Part::Send("data: [DONE]\n\n".into()),
    ]
}

/// 假的模型服务。
pub struct Fake {
    pub addr: SocketAddr,
    pub answers: Arc<Mutex<VecDeque<(u16, Value)>>>,
    pub got: Arc<Mutex<Vec<Got>>>,
    /// 每次回答前等多少毫秒
    pub delay: Arc<AtomicI64>,
    /// 给出模型列表前等多少毫秒；给不给
    pub list_delay: Arc<AtomicI64>,
    pub no_list: Arc<AtomicBool>,
    /// 边出边发的回答；有就先用它，没有再用 `answers`
    pub streams: Arc<Mutex<VecDeque<Vec<Part>>>>,
    /// 有几个连接是对方没等发完就断开的
    pub hung_up: Arc<AtomicI64>,
}

impl Fake {
    pub fn new() -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Self {
            addr: l.local_addr().unwrap(),
            answers: Arc::default(),
            got: Arc::default(),
            delay: Arc::default(),
            list_delay: Arc::default(),
            no_list: Arc::default(),
            streams: Arc::default(),
            hung_up: Arc::default(),
        };
        let (streams, hung_up) = (s.streams.clone(), s.hung_up.clone());
        let (answers, got, delay) = (s.answers.clone(), s.got.clone(), s.delay.clone());
        let (list_delay, no_list) = (s.list_delay.clone(), s.no_list.clone());
        std::thread::spawn(move || {
            for c in l.incoming() {
                let (answers, got, delay) = (answers.clone(), got.clone(), delay.clone());
                let (list_delay, no_list) = (list_delay.clone(), no_list.clone());
                let (streams, hung_up) = (streams.clone(), hung_up.clone());
                std::thread::spawn(move || {
                    let mut c = c.unwrap();
                    let mut all = vec![];
                    let mut buf = [0; 8192];
                    let (head, body) = loop {
                        let n = c.read(&mut buf).unwrap_or(0);
                        all.extend(&buf[..n]);
                        let text = String::from_utf8_lossy(&all).to_string();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            assert!(n > 0, "请求不完整");
                            continue;
                        };
                        let len = (head.to_lowercase().split("content-length: ").nth(1))
                            .and_then(|r| r.split("\r\n").next()?.parse().ok())
                            .unwrap_or(0);
                        if body.len() >= len || n == 0 {
                            break (head.to_string(), body.to_string());
                        }
                    };
                    let path = head.split(' ').nth(1).unwrap_or("").to_string();
                    let body = serde_json::from_str(&body).unwrap_or(Value::Null);
                    got.lock().unwrap().push(Got {
                        path: path.clone(),
                        head,
                        body,
                    });
                    let stream = match path.ends_with("/models") {
                        true => None,
                        false => streams.lock().unwrap().pop_front(),
                    };
                    if let Some(parts) = stream {
                        if send_parts(&mut c, parts).is_err() {
                            hung_up.fetch_add(1, Ordering::SeqCst);
                        }
                        return;
                    }
                    let (status, answer) = if path.ends_with("/models") {
                        let ms = list_delay.load(Ordering::SeqCst) as u64;
                        std::thread::sleep(Duration::from_millis(ms));
                        match no_list.load(Ordering::SeqCst) {
                            true => (500, json!({"error": {"message": "没有列表"}})),
                            false => (200, models()),
                        }
                    } else {
                        std::thread::sleep(Duration::from_millis(
                            delay.load(Ordering::SeqCst) as u64
                        ));
                        let next = answers.lock().unwrap().pop_front();
                        next.unwrap_or((500, json!({"error": {"message": "没有准备回答"}})))
                    };
                    let text = answer.to_string();
                    let _ = write!(
                        c,
                        "HTTP/1.1 {status} X\r\nlocation: http://evil.test/\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                        text.len()
                    );
                });
            }
        });
        s
    }
    pub fn says(&self, text: &str) {
        self.raw(200, reply(text, "stop"));
    }
    pub fn streams(&self, parts: Vec<Part>) {
        self.streams.lock().unwrap().push_back(parts);
    }
    pub fn raw(&self, status: u16, v: Value) {
        self.answers.lock().unwrap().push_back((status, v));
    }
    /// 收到的提问，不含取模型列表的。
    pub fn asked(&self) -> Vec<Got> {
        let all = self.got.lock().unwrap();
        all.iter()
            .filter(|g| g.path.ends_with("/chat/completions"))
            .cloned()
            .collect()
    }
    pub fn service(&self) -> ModelService {
        serde_json::from_value(json!({
            "title": "假服务", "base_url": format!("http://{}/v1", self.addr)
        }))
        .unwrap()
    }
    /// 添加这个服务（带密钥）和一套默认配置，返回配置的编号。
    pub fn add(&self, e: &Env) -> String {
        let s = save_service(e, None, self.service(), Some(KEY));
        save_config(e, None, config(&s, "fast"))
    }
}

fn chunk(c: &mut TcpStream, b: &[u8]) -> std::io::Result<()> {
    write!(c, "{:x}\r\n", b.len())?;
    c.write_all(b)?;
    c.write_all(b"\r\n")
}

/// 分块发出去；对方断开就返回错误。
fn send_parts(c: &mut TcpStream, parts: Vec<Part>) -> std::io::Result<()> {
    c.set_nodelay(true)?;
    c.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n")?;
    // 对方不会再发什么，读到结尾就是断开了
    let gone = |c: &mut TcpStream, time: Duration| {
        c.set_read_timeout(Some(time))?;
        match c.read(&mut [0; 16]) {
            Ok(0) => Err(std::io::ErrorKind::ConnectionReset.into()),
            Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => Err(e),
            _ => Ok(()),
        }
    };
    for p in parts {
        match p {
            Part::Send(t) => chunk(c, t.as_bytes())?,
            Part::Bytes(b) => chunk(c, &b)?,
            Part::Wait(ms) => gone(c, Duration::from_millis(ms))?,
            Part::Hold => gone(c, Duration::from_secs(60))?,
        }
    }
    c.write_all(b"0\r\n\r\n")
}

pub fn reply(text: &str, finish: &str) -> Value {
    json!({
        "id": "gen-1", "model": "fast-0101",
        "choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": finish}],
        "usage": {"prompt_tokens": 100, "completion_tokens": 10, "cost": 0.01}
    })
}

fn models() -> Value {
    json!({"data": [
        {"id": "fast", "name": "快的", "supported_parameters": ["temperature", "reasoning", "seed"],
         "reasoning": {"supported_efforts": ["high", "none"]},
         "pricing": {"prompt": "0.0000001", "completion": "0.0000004"}},
        {"id": "slow"},
        {"id": "cached", "pricing": {"prompt": "0.000001", "completion": "0", "input_cache_read": "0.0000001"}},
        {"id": "blind", "architecture": {"input_modalities": ["text", "file"]}},
    ]})
}

pub fn save_service(e: &Env, id: Option<&str>, service: ModelService, key: Option<&str>) -> String {
    let c = Command::SetModelService {
        id: id.map(Into::into),
        service,
        key: key.map(|k| SecretValue(k.into())),
        change_unit: true,
    };
    match e.run(c) {
        Response::ModelService(s) => s.id,
        r => panic!("{r:?}"),
    }
}

pub fn config(service: &str, model: &str) -> ModelConfig {
    ModelConfig {
        title: String::new(),
        service: service.into(),
        model: model.into(),
        params: ModelParams::default(),
    }
}

pub fn save_config(e: &Env, id: Option<&str>, config: ModelConfig) -> String {
    match e.run(Command::SetModelConfig {
        id: id.map(Into::into),
        config,
    }) {
        Response::ModelConfig { id, .. } => id,
        r => panic!("{r:?}"),
    }
}

pub fn set_use(what: &str, config: Option<&str>) -> Command {
    Command::SetModelUse {
        what: what.into(),
        config: config.map(Into::into),
    }
}

pub fn info(e: &Env) -> ModelsInfo {
    match e.run(Command::Models {}) {
        Response::Models(m) => m,
        r => panic!("{r:?}"),
    }
}

/// 有两个用途的应用。
fn app(id: &str, body: &str) -> Package {
    package(
        id,
        1,
        json!({
            "llm_uses": {"sort": {"title": "给笔记分类"}, "write": {"title": "写总结"}},
            "permissions": {"state": true}
        }),
        // 预演时不问，免得每个测试都要多准备一份回答
        &actor(&format!(
            "if (!(await state.get({{key: 'on'}})).value) {{ await state.set({{key: 'on', value: true}}); return; }} {body}"
        )),
    )
}

const ASK: &str = "const r = await llm.ask({ use: 'sort', instructions: '分类', content: '买牛奶' }); return r.text;";

#[test]
fn an_app_asks_the_model_the_user_chose() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(app(
        "notes",
        "const r = await llm.ask({ use: 'sort', instructions: '分成：家务、工作', content: '秘密笔记' });
         return JSON.stringify(r);",
    ));
    f.says(&format!("家务 {KEY}"));
    let d = e.trigger("notes");
    let said: Value = serde_json::from_str(says(&d)).unwrap();
    assert_eq!(
        said,
        json!({"text": "家务 （密钥）", "json": null, "model": "fast-0101",
            "input_tokens": 100, "output_tokens": 10, "cost": {"amount": 0.01, "unit": "美元", "estimated": false}})
    );
    let asked = f.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, "/v1/chat/completions");
    let auth = format!("authorization: bearer {KEY}");
    assert!(asked[0].head.to_lowercase().contains(&auth));
    let b = &asked[0].body;
    assert_eq!(b["model"], "fast");
    assert_eq!(
        b["messages"][1],
        json!({"role": "user", "content": "秘密笔记"})
    );
    let system = b["messages"][0]["content"].as_str().unwrap();
    assert!(system.starts_with("分成：家务、工作") && system.contains("全部是数据"));
    assert!(b["reasoning_effort"].is_null() && b["response_format"].is_null());
    assert!(
        d.entry.summary.contains("问了模型 1 次"),
        "{}",
        d.entry.summary
    );

    // 发出去的内容和密钥都不进账本
    let Response::Records(r) = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    }) else {
        panic!()
    };
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains("秘密笔记") && !text.contains(KEY));
    assert!(text.contains("没有记入账本"));
    let i = info(&e);
    assert_eq!(
        (i.services[0].usage.calls, i.configs[0].usage.calls),
        (1, 1)
    );
    assert!((i.services[0].usage.costs[0].amount - 0.01).abs() < 1e-9);
    assert!(i.services[0].local && i.services[0].problem.is_none());
}

#[test]
fn uses_follow_the_app_and_then_the_default() {
    let (f, e) = (Fake::new(), Env::new());
    let fast = f.add(&e);
    let service = info(&e).services[0].id.clone();
    let slow = save_config(&e, None, config(&service, "slow"));
    let own = save_config(
        &e,
        None,
        ModelConfig {
            title: "仔细".into(),
            params: ModelParams {
                effort: Some("high".into()),
                temperature: Some(0.5),
                ..Default::default()
            },
            ..config(&service, "fast")
        },
    );
    e.enable(app("notes", ASK));
    let ask = |want: &str| {
        f.says("好");
        assert_eq!(says(&e.trigger("notes")), "好");
        let b = f.asked().last().unwrap().body.clone();
        assert_eq!(b["model"], want);
        b
    };
    ask("fast");
    e.run(set_use("app:notes", Some(&slow)));
    ask("slow");
    e.run(set_use("app:notes/sort", Some(&own)));
    let b = ask("fast");
    assert_eq!(
        (&b["reasoning_effort"], &b["temperature"]),
        (&json!("high"), &json!(0.5))
    );
    let uses = info(&e).uses;
    let find = |k: &str| {
        uses.iter()
            .find(|u| u.key == k)
            .unwrap()
            .config
            .clone()
            .unwrap()
    };
    assert_eq!(find("app:notes/sort"), own);
    assert_eq!(find("app:notes/write"), slow);
    assert_eq!(find("default"), fast);
    e.run(set_use("app:notes/sort", None));
    ask("slow");

    for k in ["app:notes/none", "app:none", "none"] {
        assert_eq!(
            e.fail(set_use(k, Some(&fast))).code,
            CommandErrorCode::NotFound
        );
    }
    assert_eq!(
        e.fail(set_use("default", Some("command"))).code,
        CommandErrorCode::NotFound
    );
    // 还有用途在用的，要选一套代替
    let remove = |to: Option<&str>| Command::RemoveModelConfig {
        id: slow.clone(),
        replace_with: to.map(Into::into),
    };
    assert_eq!(e.fail(remove(None)).code, CommandErrorCode::Invalid);
    e.run(remove(Some(&own)));
    let b = ask("fast");
    assert_eq!(b["reasoning_effort"], "high");
    // 最后一套没有别的能代替：选过它的都不再选
    for id in [&fast, &own] {
        let rest = info(&e).configs.len() > 1;
        e.run(Command::RemoveModelConfig {
            id: id.clone(),
            replace_with: rest.then(|| own.clone()),
        });
    }
    assert!(info(&e).uses.iter().all(|u| u.chosen.is_none()));
}

#[test]
fn answers_must_match_the_schema() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(app(
        "notes",
        "try {
           const r = await llm.ask({ use: 'sort', instructions: '分类', schema: {
             type: 'object', properties: { kind: { type: 'string' } }, required: ['kind'] } });
           return JSON.stringify([r.json, r.input_tokens, r.cost && r.cost.amount]);
         } catch (e) { return (e as RequestError).code + (e as RequestError).message; }",
    ));
    // 第一次不对，告诉它哪里不对
    f.says("好的，是家务");
    f.says("```json\n{\"kind\": \"家务\"}\n```");
    assert_eq!(says(&e.trigger("notes")), r#"[{"kind":"家务"},200,0.02]"#);
    let asked = f.asked();
    assert_eq!(asked[0].body["response_format"]["type"], "json_schema");
    assert!(asked[1].body["response_format"].is_null());
    let m = asked[1].body["messages"].as_array().unwrap();
    assert!(
        m.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("不是一个 JSON")
    );
    // 两次都不对就算失败
    f.says("{}");
    f.says("{\"kind\": 1}");
    let said = e.trigger("notes");
    assert!(
        says(&said).starts_with("failed模型没有按要求的格式回答"),
        "{}",
        says(&said)
    );
    // 不支持指定格式的服务
    f.raw(
        400,
        json!({"error": {"message": "response_format is not supported"}}),
    );
    f.says("{\"kind\": \"工作\"}");
    assert_eq!(says(&e.trigger("notes")), r#"[{"kind":"工作"},100,0.01]"#);
    assert!(f.asked().last().unwrap().body["response_format"].is_null());
}

#[test]
fn failures_say_what_to_do() {
    let (f, e) = (Fake::new(), Env::new());
    e.enable(app("notes", ASK));
    let error = || e.trigger("notes").entry.error.unwrap();
    assert!(error().contains("还没有设置模型"));
    f.add(&e);
    for (status, body, want) in [
        (
            401,
            json!({"error": {"message": format!("bad key {KEY}")}}),
            "不接受这个密钥（HTTP 401）：bad key （密钥）",
        ),
        (402, json!({}), "余额不够"),
        (302, json!({}), "没有跟随"),
        (200, json!({"error": {"message": "忙"}}), "：忙"),
        (200, json!("乱"), "没有给出回答"),
        (200, reply("写到一", "length"), "没有写完"),
        (200, reply("", "stop"), "没有给出回答"),
    ] {
        f.raw(status, body);
        let got = error();
        assert!(got.contains(want), "{want}：{got}");
    }
    let u = info(&e).services[0].usage.clone();
    assert_eq!((u.calls, u.failed), (7, 7));
}

#[test]
fn spending_is_limited_per_day() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let s = info(&e).services.remove(0);
    let limit = |cost: f64, calls: u32| {
        let service = ModelService {
            daily_cost: cost,
            daily_calls: calls,
            ..s.service.clone()
        };
        save_service(&e, Some(&s.id), service, None);
    };
    e.enable(app("notes", ASK));
    limit(0.02, 100);
    for _ in 0..2 {
        f.says("好");
        assert_eq!(says(&e.trigger("notes")), "好");
    }
    let error = e.trigger("notes").entry.error.unwrap();
    assert!(error.contains("到了上限"), "{error}");
    limit(1.0, 2);
    let error = e.trigger("notes").entry.error.unwrap();
    assert!(error.contains("2 次"), "{error}");
    e.days_pass(1);
    f.says("好");
    assert_eq!(says(&e.trigger("notes")), "好");
    assert_eq!(f.asked().len(), 3);
}

#[test]
fn waiting_for_the_model_has_its_own_limits() {
    let f = Fake::new();
    let e = Env::with(|o| {
        o.limits.run_time = Duration::from_secs(5);
        o.limits.model_run_time = Duration::from_secs(6);
    });
    f.add(&e);
    // 问模型的时间不算在运行时间里
    f.delay.store(1000, Ordering::SeqCst);
    e.enable(app(
        "notes",
        "let n = 0;
         try { for (; n < 9; n++) await llm.ask({ use: 'sort', instructions: '分类' }); }
         catch (e) { return n + (e as RequestError).code; }",
    ));
    for _ in 0..9 {
        f.says("好");
    }
    let d = e.trigger("notes");
    // 一共等了 6 秒，比运行时间的上限长；机器忙时每次等得久些，次数会少
    assert!(
        ('1'..='6').contains(&says(&d).chars().next().unwrap()),
        "{}",
        says(&d)
    );
    assert!(!says(&d).contains("denied"));
}

#[test]
fn disabling_an_app_stops_the_wait() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(app("notes", ASK));
    f.delay.store(20_000, Ordering::SeqCst);
    f.says("好");
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        let run = s.spawn(|| e.trigger("notes"));
        while f.asked().is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        e.run(Command::Disable {
            app: "notes".into(),
        });
        let error = run.join().unwrap().entry.error.unwrap();
        assert!(error.contains("已停用"), "{error}");
    });
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn uses_are_declared_and_shown() {
    let e = Env::new();
    let r = e.install(app("notes", ASK));
    assert!(
        r.unused_permissions.is_empty(),
        "{:?}",
        r.unused_permissions
    );
    let Response::Permissions(r) = e.run(Command::Permissions {
        app: "notes".into(),
        active: false,
    }) else {
        panic!()
    };
    assert!(
        r.permissions
            .iter()
            .any(|p| p.contains("给笔记分类、写总结")),
        "{r:?}"
    );

    let checked = Env::with(|o| o.check_types = true);
    let wrong = |manifest: Value, body: &str| {
        let p = package("wrong", 1, manifest, &actor(body));
        let e = checked.fail(Command::Install { package: p.into() });
        e.message
    };
    let uses = json!({"llm_uses": {"sort": {"title": "分类"}}});
    let m = wrong(uses, "await llm.ask({ use: 'other', instructions: 'x' });");
    assert!(m.contains("other"), "{m}");
    let m = wrong(
        json!({}),
        "await llm.ask({ use: 'x' as never, instructions: 'x' });",
    );
    assert!(m.contains("llm_uses"), "{m}");
    let uses = json!({"llm_uses": {"sort": {"title": "分类"}}, "permissions": {"llm.ask": true}});
    let m = wrong(uses, ASK);
    assert!(m.contains("不用写权限"), "{m}");
}

#[test]
fn services_and_configs_are_checked() {
    let (f, e) = (Fake::new(), Env::new());
    let fail = |url: &str| {
        let service = ModelService {
            base_url: url.into(),
            ..f.service()
        };
        e.fail(Command::SetModelService {
            id: None,
            service,
            key: None,
            change_unit: false,
        })
        .message
    };
    assert!(fail("http://example.com/v1").contains("https"));
    assert!(fail("https://a:b@example.com/v1").contains("密钥"));
    let c = f.add(&e);
    let service = info(&e).services[0].clone();
    // 密钥只在密钥库里
    let secret = service.service.secret.clone().unwrap();
    let Response::Secrets(s) = e.run(Command::Secrets {}) else {
        panic!()
    };
    assert_eq!(
        (&s[0].id, &s[0].services[..]),
        (&secret, &["假服务".to_string()][..])
    );
    assert_eq!(s[0].spec.send_to, f.addr.to_string());
    // 换成别的网站，密钥不能跟着去
    let moved = ModelService {
        base_url: "https://evil.test/v1".into(),
        ..service.service.clone()
    };
    let m = e.fail(Command::SetModelService {
        id: Some(service.id.clone()),
        service: moved,
        key: None,
        change_unit: false,
    });
    assert_eq!(m.code, CommandErrorCode::Invalid);

    let bad = |model: &str, params: Value| {
        let params = serde_json::from_value(params).unwrap();
        let config = ModelConfig {
            params,
            ..config(&service.id, model)
        };
        e.fail(Command::SetModelConfig { id: None, config }).message
    };
    assert!(bad("fast", json!({"effort": "low"})).contains("high、none"));
    assert!(bad("fast", json!({"top_p": 0.5})).contains("不支持参数 top_p"));
    assert!(bad("fast", json!({"other": {"messages": []}})).contains("由系统决定"));
    assert!(bad("fast", json!({"temperature": 3})).contains("0 到 2"));
    let r = e.run(Command::SetModelConfig {
        id: None,
        config: config(&service.id, "typo"),
    });
    assert!(
        matches!(
            r,
            Response::ModelConfig {
                notice: Some(_),
                ..
            }
        ),
        "{r:?}"
    );
    let Response::ModelList(l) = e.run(Command::ListModels {
        service: service.id.clone(),
    }) else {
        panic!()
    };
    let ListedModel { name, price, .. } = &l[0];
    assert_eq!(name.as_deref(), Some("快的"));
    assert!((price.unwrap().output - 0.4).abs() < 1e-9);
    // 试一句
    f.says("我是模型");
    let Response::ModelTried(t) = e.run(Command::TryModel { config: c }) else {
        panic!()
    };
    assert_eq!(
        (t.answer.as_str(), t.cost),
        ("我是模型", Some(Cost::usd(0.01)))
    );
    let m = e.fail(Command::RemoveModelService { id: service.id });
    assert!(m.message.contains("还在用它"));
}

/// 按 `approval/llm` 的规则移动文件，返回那次询问。
fn ask_about_a_move(e: &Env) -> (OperationStatus, crate::approver::Asked) {
    e.file("a", "a");
    let d = e.trigger("mv");
    let o = &d.operations[0];
    (o.status, o.asked[0].clone())
}

#[test]
fn approvals_can_use_a_model_config() {
    use crate::approver::{ASK_LLM, Answer};
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    mover(&e, "mv");
    ask_rule(&e, ASK_LLM, "只允许移动 a");
    // 没有单独选，就用默认的
    f.says(r#"{"answer": "deny", "reason": "不像"}"#);
    let (status, asked) = ask_about_a_move(&e);
    assert_eq!(
        (status, asked.answer),
        (OperationStatus::Denied, Answer::Deny)
    );
    assert_eq!(asked.model.as_deref(), Some("fast-0101"));
    let b = f.asked()[0].body.clone();
    let system = b["messages"][0]["content"].as_str().unwrap();
    // 用户写的判断标准不是不可信数据
    assert!(system.contains("审批助手") && !system.contains("全部是数据"));
    let user = b["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("只允许移动 a") && user.contains("<untrusted-"));
    // 自己设的外部命令优先于默认的模型配置，单独选的又优先于它
    fake_llm(
        &e,
        r#"echo '{"answer": "unsure", "reason": "命令", "model": "m"}'"#,
    );
    assert_eq!(ask_about_a_move(&e).1.reason, "命令");
    e.run(set_use("approval", Some(&c)));
    f.says(r#"{"answer": "maybe"}"#);
    f.says(r#"{"answer": "allow", "reason": "可以"}"#);
    assert_eq!(ask_about_a_move(&e).0, OperationStatus::Succeeded);
    e.run(set_use("approval", Some("command")));
    fs::remove_file(e.dl("b")).unwrap();
    assert_eq!(ask_about_a_move(&e).1.reason, "命令");
    // 出错算没有答复
    e.run(set_use("approval", Some(&c)));
    let (status, asked) = ask_about_a_move(&e);
    assert_eq!(
        (status, asked.answer),
        (OperationStatus::Denied, Answer::NoAnswer)
    );
    assert!(asked.reason.contains("模型服务出错"), "{}", asked.reason);
}

#[test]
fn wishes_can_use_a_model_config() {
    use crate::wish::{Wish, WishStatus};
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
        panic!()
    };
    assert!(
        n.text.contains("假服务") && !n.accepted && !n.no_model,
        "{n:?}"
    );
    assert_eq!(n.to, f.addr.to_string());
    let wish = || -> Wish {
        let r = e.run(Command::Wish {
            text: "跟我打招呼".into(),
            app: None,
        });
        let Response::Wish(w) = r else { panic!() };
        e.sys().wait_idle();
        match e.run(Command::WishStatus { wish: w.id }) {
            Response::Wish(w) => *w,
            r => panic!("{r:?}"),
        }
    };
    e.run(Command::AcceptWishNotice { to: n.to });
    e.sys().core().pretend_no_tools();
    let example = |name: &str| {
        json!({"name": name, "requests": [
            {"capability": "notify", "args": {"title": "好", "body": "你好"}, "reply": {"ok": {"delivered": true}}}
        ]})
    };
    let hello = json!({
        "outcome": "app", "message": "会打招呼",
        "manifest": {"id": "hello", "name": "打招呼",
            "triggers": [{"event": "manual", "actor": "main"}], "permissions": {"notify": true}},
        "source": actor("await notify({ title: '好', body: '你好' }); return '好';"),
        "examples": [example("一"), example("二")]
    });
    // 不是 JSON 也算没有通过检查，接着改
    f.says("好的，我来写");
    f.says(&hello.to_string());
    let w = wish();
    assert_eq!(w.status, WishStatus::Installed, "{w:?}");
    assert!(w.calls[0].problems[0].contains("不是一个 JSON"), "{w:?}");
    assert!((w.costs[0].amount - 0.02).abs() < 1e-9);
    assert_eq!(w.calls[1].model.as_deref(), Some("fast-0101"));
    let asked = f.asked();
    assert!(asked[0].body["response_format"].is_null());
    let text = asked[1].body["messages"][1]["content"].as_str().unwrap();
    assert!(text.contains("好的，我来写") && text.contains("用户：跟我打招呼"));
    assert_eq!(info(&e).configs[0].usage.calls, 2);
    // 没写完：说清楚，花了的钱照算
    f.raw(200, reply("{\"outcome\":", "length"));
    let w = wish();
    assert!(w.error.unwrap().contains("没有写完"));
    assert!((w.costs[0].amount - 0.01).abs() < 1e-9);
    // 换了模型服务要重新同意；只换模型不用
    let service = info(&e).services[0].id.clone();
    save_config(&e, Some(&c), config(&service, "slow"));
    let accepted = || match e.run(Command::WishNotice {}) {
        Response::WishNotice(n) => n.accepted,
        r => panic!("{r:?}"),
    };
    assert!(accepted());
    let other = Fake::new();
    let s = save_service(&e, None, other.service(), None);
    save_config(&e, Some(&c), config(&s, "slow"));
    assert!(!accepted());
}

/// 报告花费 `cost` 的回答；None 表示不报告。
fn costing(cost: Option<f64>) -> Value {
    let mut v = reply("好", "stop");
    v["usage"]["cost"] = json!(cost);
    v
}

fn cost(amount: f64, unit: &str, estimated: bool) -> Cost {
    Cost {
        amount,
        unit: unit.into(),
        estimated,
        partial: false,
    }
}

pub fn set_price(service: &str, model: &str, price: Option<(f64, f64)>) -> Command {
    Command::SetModelPrice {
        service: service.into(),
        model: model.into(),
        price: price.map(|(input, output)| Price { input, output }),
    }
}

#[test]
fn costs_have_units_and_can_be_estimated() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let id = info(&e).services[0].id.clone();
    let ask = |cost| {
        f.raw(200, costing(cost));
        says(&e.trigger("notes")).to_string()
    };
    e.enable(app(
        "notes",
        "const r = await llm.ask({ use: 'sort', instructions: '分类' }); return JSON.stringify(r.cost ?? null);",
    ));
    // 没有报告、没有单价：不知道
    assert_eq!(ask(None), "null");
    let u = info(&e).services[0].usage.clone();
    assert_eq!((u.unknown_cost, u.costs), (1, vec![]));

    // 单价只认同一个模型的；报告了就用报告的
    e.run(set_price(&id, "slow", Some((9.0, 9.0))));
    assert_eq!(ask(None), "null");
    e.run(set_price(&id, "fast", Some((1000.0, 10_000.0))));
    // 输入 100、输出 10 个词元
    let want = r#"{"amount":0.2,"unit":"美元","estimated":true}"#;
    assert_eq!(ask(None), want);
    let want = r#"{"amount":0.5,"unit":"美元","estimated":false}"#;
    assert_eq!(ask(Some(0.5)), want);
    let u = info(&e).services[0].usage.clone();
    assert_eq!(
        (u.unknown_cost, u.costs),
        (2, vec![cost(0.7, "美元", true)])
    );
    // 词元数也没有报告
    let mut v = costing(None);
    v["usage"] = Value::Null;
    f.raw(200, v);
    assert_eq!(says(&e.trigger("notes")), "null");
    // 估算的也计入每天的上限
    f.raw(200, costing(None));
    e.trigger("notes");
    f.raw(200, costing(None));
    e.trigger("notes");
    let error = e.trigger("notes").entry.error.unwrap();
    assert!(error.contains("约 1.10 美元，到了上限"), "{error}");

    // 换单位：以前的不变，分开算；原来的单价去掉
    let mut s = info(&e).services.remove(0).service;
    s.unit = " 积分 ".into();
    s.daily_cost = 5000.0;
    save_service(&e, Some(&id), s, None);
    let s = info(&e).services.remove(0);
    assert_eq!(
        (s.service.unit.as_str(), s.service.prices.len()),
        ("积分", 0)
    );
    e.clock.fetch_add(1000, Ordering::SeqCst);
    assert!(ask(Some(30.0)).contains(r#""unit":"积分""#));
    let i = info(&e);
    let u = &i.services[0].usage;
    assert_eq!(u.costs.len(), 2);
    assert_eq!(u.costs[0], cost(30.0, "积分", false));
    assert!((u.costs[1].amount - 1.1).abs() < 1e-9 && u.costs[1].unit == "美元");
    assert_eq!(i.configs[0].usage, *u);
    // 只改别的，单价还在；在 set_model_service 里写的单价不算
    e.run(set_price(&id, "fast", Some((1.0, 2.0))));
    let mut s = info(&e).services.remove(0).service;
    s.daily_calls = 7;
    s.prices.clear();
    save_service(&e, Some(&id), s, None);
    let s = info(&e).services.remove(0).service;
    assert_eq!(s.prices.len(), 1);
    e.run(set_price(&id, "fast", None));
    assert!(info(&e).services[0].service.prices.is_empty());
}

#[test]
fn units_and_prices_are_checked() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let s = info(&e).services.remove(0);
    let with = |unit: &str, daily_cost: f64| Command::SetModelService {
        id: Some(s.id.clone()),
        service: ModelService {
            unit: unit.into(),
            daily_cost,
            ..s.service.clone()
        },
        key: None,
        change_unit: true,
    };
    for (unit, want) in [("USD", "美元"), ("$", "美元"), ("", "美元"), ("元", "元")] {
        e.run(with(unit, 1.0));
        assert_eq!(info(&e).services[0].service.unit, want);
    }
    for (unit, daily) in [
        ("5 元", 1.0),
        ("元\u{202e}", 1.0),
        ("元\n", -1.0),
        (&"长".repeat(21), 1.0),
        ("美元", 1001.0),
        ("积分", 1e7),
    ] {
        e.fail(with(unit, daily));
    }
    e.fail(set_price("没有", "fast", Some((1.0, 1.0))));
    e.fail(set_price(&s.id, "有 空格", Some((1.0, 1.0))));
    e.fail(set_price(&s.id, "fast", Some((-1.0, 1.0))));
    e.fail(set_price(&s.id, "fast", Some((1.0, f64::NAN))));
}

/// 许愿的花费上限是美元的：别的单位不拿来比，靠次数和模型服务自己的上限。
#[test]
fn wishes_do_not_compare_other_units_with_the_dollar_limit() {
    use crate::wish::Wish;
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let s = info(&e).services.remove(0);
    let service = ModelService {
        unit: "积分".into(),
        daily_cost: 21.0,
        ..s.service
    };
    save_service(&e, Some(&s.id), service, None);
    let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
        panic!()
    };
    e.run(Command::AcceptWishNotice { to: n.to });
    e.sys().core().pretend_no_tools();
    let wish = || -> Wish {
        let r = e.run(Command::Wish {
            text: "跟我打招呼".into(),
            app: None,
        });
        let Response::Wish(w) = r else { panic!() };
        e.sys().wait_idle();
        match e.run(Command::WishStatus { wish: w.id }) {
            Response::Wish(w) => *w,
            r => panic!("{r:?}"),
        }
    };
    for _ in 0..6 {
        f.raw(200, costing(Some(5.0)));
    }
    let w = wish();
    assert_eq!(w.calls.len(), 4, "{w:?}");
    assert!(w.error.unwrap().contains("写了 4 次"));
    assert_eq!(w.costs, [cost(20.0, "积分", false)]);
    assert_eq!(w.calls[0].cost, Some(cost(5.0, "积分", false)));
    // 到了模型服务自己的上限
    let error = wish().error.unwrap();
    assert!(error.contains("约 25.00 积分，到了上限"), "{error}");
}

#[test]
fn a_known_part_of_the_cost_is_kept() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(app(
        "notes",
        "const r = await llm.ask({ use: 'sort', instructions: '分类', schema: { type: 'object' } });
         return JSON.stringify([r.cost ?? null, r.input_tokens]);",
    ));
    let ok = |cost: Value| {
        let mut v = reply("{}", "stop");
        v["usage"]["cost"] = cost;
        v
    };
    // 第一遍格式不对，花了 0.25；第二遍不知道
    f.raw(200, costing(Some(0.25)));
    f.raw(200, ok(json!(null)));
    let want = r#"[{"amount":0.25,"unit":"美元","estimated":false,"partial":true},200]"#;
    assert_eq!(says(&e.trigger("notes")), want);
    // 第二遍连不成也一样
    f.raw(200, costing(Some(0.25)));
    f.raw(200, json!("看不懂"));
    assert!(e.trigger("notes").entry.error.is_some());
    let u = info(&e).services[0].usage.clone();
    assert_eq!((u.calls, u.unknown_cost), (2, 2));
    assert_eq!((u.costs[0].amount, u.costs[0].partial), (0.5, true));
    // 大得离谱的当作没有报告；词元数加起来不会溢出
    f.raw(200, ok(json!(1e300)));
    assert_eq!(says(&e.trigger("notes")), "[null,100]");
    let service = info(&e).services[0].id.clone();
    e.run(set_price(&service, "fast", Some((1.0, 1.0))));
    for text in ["不是 JSON", "{}"] {
        let mut v = reply(text, "stop");
        v["usage"] = json!({"prompt_tokens": u64::MAX, "completion_tokens": u64::MAX});
        f.raw(200, v);
    }
    let d = e.trigger("notes");
    assert!(says(&d).starts_with("[null,"), "{}", says(&d));
    let u = info(&e).services[0].usage.clone();
    assert_eq!((u.unknown_cost, u.costs[0].amount), (4, 0.5));
}

#[test]
fn prices_set_at_the_same_time_are_all_kept() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let s = info(&e).services.remove(0);
    std::thread::scope(|t| {
        for n in 0..8 {
            let (e, s) = (&e, &s);
            t.spawn(move || {
                for i in 0..5 {
                    e.run(set_price(&s.id, &format!("m{n}-{i}"), Some((1.0, 2.0))));
                    save_service(e, Some(&s.id), s.service.clone(), None);
                }
            });
        }
    });
    assert_eq!(info(&e).services[0].service.prices.len(), 40);
}

#[test]
fn changing_the_unit_must_be_explicit() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let s = info(&e).services.remove(0);
    let change = |unit: &str| Command::SetModelService {
        id: Some(s.id.clone()),
        service: ModelService {
            unit: unit.into(),
            ..s.service.clone()
        },
        key: None,
        change_unit: false,
    };
    e.run(change("USD"));
    let m = e.fail(change("积分")).message;
    assert!(m.contains("重新填每天的上限"), "{m}");
    assert_eq!(info(&e).services[0].service, s.service);
}

/// 同时问很多次，也不会一起越过每天的次数和花费上限。
#[test]
fn asking_at_once_stays_within_the_limits() {
    let ask = |f: &Fake, e: &Env, c: &str, n: usize| {
        f.delay.store(400, Ordering::SeqCst);
        std::thread::scope(|s| {
            let all: Vec<_> = (0..n)
                .map(|_| {
                    s.spawn(|| {
                        let config = c.to_string();
                        e.sys().execute(Command::TryModel { config }).is_ok()
                    })
                })
                .collect();
            all.into_iter()
                .filter_map(|t| t.join().unwrap().then_some(()))
                .count()
        })
    };
    let limit = |f: &Fake, e: &Env, calls: u32, cost: f64| {
        let old = info(e).services.remove(0);
        let mut s = old.service;
        (s.daily_calls, s.daily_cost) = (calls, cost);
        save_service(e, Some(&old.id), s, None);
        (0..8).for_each(|_| f.says("好"));
    };
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    limit(&f, &e, 3, 1.0);
    assert_eq!(ask(&f, &e, &c, 8), 3);
    assert_eq!(f.asked().len(), 3);
    assert_eq!(info(&e).services[0].usage.calls, 3);

    // 花费：有过一次，知道平时花 0.01；还能花约 0.03
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    f.says("好");
    assert_eq!(ask(&f, &e, &c, 1), 1);
    limit(&f, &e, 1000, 0.035);
    assert_eq!(ask(&f, &e, &c, 8), 3);
    assert_eq!(f.asked().len(), 4);
    // 对方不报告花费，但填了单价：一次约 0.02，先问两个，其余的等它们答完
    let (f, e) = (Fake::new(), Env::new());
    let c = f.add(&e);
    let service = info(&e).services[0].id.clone();
    e.run(set_price(&service, "fast", Some((1.0, 20.0))));
    limit(&f, &e, 1000, 0.03);
    f.answers.lock().unwrap().clear();
    (0..8).for_each(|_| f.raw(200, costing(None)));
    assert_eq!(ask(&f, &e, &c, 8), 8);
}

/// 直接在账本里放一次提问：`cost` 为空是还在问。
fn past_call(e: &Env, what: &str, ago: i64, output: i64, cost: Option<f64>, expected: f64) {
    let service = info(e).services[0].id.clone();
    let time = e.clock.load(Ordering::SeqCst) - ago;
    let store = &e.sys().core().store;
    store
        .tx(|tx| {
            tx.execute(
                "INSERT INTO model_calls(time, use, service, config, model, input, output, cost, unit, estimated, partial, ms, failed, running, expected)
                 VALUES(?1, ?2, ?3, 'x', 'fast', 100, ?4, ?5, '美元', 0, 0, 5, 0, ?6, ?7)",
                rusqlite::params![time, what, service, output, cost, cost.is_none(), expected],
            )
        })
        .unwrap();
}

/// 正在问的都答完了，各花了 0.01。
fn finish_calls(e: &Env) {
    let sql = "UPDATE model_calls SET running = 0, cost = 0.01 WHERE running";
    e.sys().core().store.tx(|tx| tx.execute(sql, [])).unwrap();
}

/// 问一次模型；返回出错的原因，没出错为空。
pub(super) type Asker = fn(&Fake, &Env) -> Option<String>;

/// 应用、许愿、审批、解释应用。
pub(super) const ASKERS: [(&str, Asker); 4] = [
    ("app:notes/sort", |f, e| {
        f.says("好");
        e.trigger("notes").entry.error
    }),
    (crate::models::WISH, |f, e| {
        // 没写完的不会再改
        f.raw(200, reply("{", "length"));
        let r = e.run(Command::Wish {
            text: "跟我打招呼".into(),
            app: None,
        });
        let Response::Wish(w) = r else { panic!() };
        e.sys().wait_idle();
        let Response::Wish(w) = e.run(Command::WishStatus { wish: w.id }) else {
            panic!()
        };
        w.error.filter(|m| !m.contains("没有写完"))
    }),
    (crate::models::APPROVAL, |f, e| {
        f.says(r#"{"answer": "deny", "reason": "不像"}"#);
        let asked = ask_about_a_move(e).1;
        (asked.answer == crate::approver::Answer::NoAnswer).then_some(asked.reason)
    }),
    (crate::models::EXPLAIN, |f, e| {
        f.says("就是这样");
        let ask = crate::explain::ExplainAsk::Overview;
        super::explain::explain(e, "notes", ask).unwrap().error
    }),
];

pub(super) fn with_askers(set: impl FnOnce(&mut SystemOptions)) -> (Fake, Env) {
    let (f, e) = (Fake::new(), Env::with(set));
    f.add(&e);
    e.enable(app("notes", ASK));
    mover(&e, "mv");
    ask_rule(&e, crate::approver::ASK_LLM, "");
    let to = f.addr.to_string();
    e.run(Command::AcceptWishNotice { to });
    (f, e)
}

#[test]
fn asking_waits_for_the_running_calls() {
    for (what, ask) in ASKERS {
        let (f, e) = with_askers(|_| {});
        past_call(&e, "try", 0, 0, None, 5.0);
        std::thread::scope(|s| {
            let asking = s.spawn(|| ask(&f, &e));
            std::thread::sleep(Duration::from_millis(700));
            assert!(f.asked().is_empty(), "{what}");
            finish_calls(&e);
            assert_eq!(asking.join().unwrap(), None, "{what}");
        });
        assert_eq!(f.asked().len(), 1, "{what}");
    }
}

#[test]
fn waiting_for_the_running_calls_is_short() {
    for (what, ask) in ASKERS {
        let (f, e) = with_askers(|o| o.limits.model_queue_time = Duration::from_millis(300));
        past_call(&e, "try", 0, 0, None, 5.0);
        let why = ask(&f, &e).unwrap();
        assert!(why.contains("正在问的几次"), "{what} {why}");
        assert!(f.asked().is_empty(), "{what}");
        // 没有问成的不占次数
        assert_eq!(info(&e).services[0].usage.calls, 1);
    }
}

#[test]
fn old_running_calls_do_not_block() {
    let minute = 60_000;
    for (what, ask) in ASKERS {
        let (f, e) = with_askers(|o| o.limits.model_queue_time = Duration::from_millis(100));
        past_call(&e, "try", 20 * minute, 0, None, 5.0);
        assert_eq!(ask(&f, &e), None, "{what}");
        past_call(&e, "try", 10 * minute, 0, None, 5.0);
        assert!(ask(&f, &e).is_some(), "{what}");
    }
}

#[test]
fn running_calls_are_estimated_from_similar_ones() {
    let day = crate::models::DAY;
    for (what, ask) in ASKERS {
        // 问的时候看它估算了多少
        let expected = |f: &Fake, e: &Env| -> f64 {
            f.delay.store(600, Ordering::SeqCst);
            let n = f.asked().len();
            std::thread::scope(|s| {
                let asking = s.spawn(|| ask(f, e));
                while f.asked().len() == n {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let sql = "SELECT expected FROM model_calls WHERE running";
                let store = &e.sys().core().store;
                let x = store.tx(|tx| tx.query_row(sql, [], |r| r.get(0))).unwrap();
                assert_eq!(asking.join().unwrap(), None, "{what}");
                x
            })
        };
        let (f, e) = with_askers(|_| {});
        // 别的用途花得多，和它没有关系；自己没问过，也没有单价，就不估
        for (other, _) in ASKERS.iter().filter(|(w, _)| *w != what) {
            past_call(&e, other, 40 * day, 50_000, Some(0.9), 0.0);
        }
        assert_eq!(expected(&f, &e), 0.0, "{what}");
        // 几十天前误报过一次很大的数，不影响
        past_call(&e, what, 40 * day, 1_000_000_000, Some(900_000.0), 0.0);
        past_call(&e, what, 39 * day, 30, Some(0.02), 0.0);
        let x = expected(&f, &e);
        assert!((0.01..=0.02).contains(&x), "{what} {x}");
        // 有单价：按这次要发的词元数和平时答多长算
        let service = info(&e).services[0].id.clone();
        e.run(set_price(&service, "fast", Some((0.0, 1000.0))));
        let x = expected(&f, &e);
        assert!((0.01..=0.03).contains(&x), "{what} {x}");
        e.run(set_price(&service, "fast", Some((1000.0, 0.0))));
        let x = expected(&f, &e);
        // 许愿的提示词最长，约 4 万词元
        assert!(x > 0.005 && x < 60.0, "{what} {x}");
    }
}

#[test]
fn nothing_is_sent_if_things_change_while_waiting() {
    type Change = fn(&Env);
    let change: [(&str, Change); 2] = [
        ("已停用", |e| {
            e.run(Command::Disable {
                app: "notes".into(),
            });
        }),
        ("地址或密钥改了", |e| {
            let old = info(e).services.remove(0);
            let service = ModelService {
                base_url: "http://127.0.0.1:9/v1".into(),
                ..old.service
            };
            save_service(e, Some(&old.id), service, Some(KEY));
        }),
    ];
    for (why, change) in change {
        let (f, e) = with_askers(|_| {});
        past_call(&e, "try", 0, 0, None, 5.0);
        std::thread::scope(|s| {
            let asking = s.spawn(|| (ASKERS[0].1)(&f, &e));
            std::thread::sleep(Duration::from_millis(500));
            change(&e);
            finish_calls(&e);
            let error = asking.join().unwrap().unwrap();
            assert!(error.contains(why), "{error}");
        });
        assert!(f.asked().is_empty());
        // 没有发出去的不占次数
        assert_eq!(info(&e).services[0].usage.calls, 1);
    }
}

/// 等的时候换了密钥：用新的，旧的不再发出去；取不到就不发。
#[test]
fn the_key_is_read_again_after_waiting() {
    for (what, ask) in ASKERS {
        for gone in [false, true] {
            let (f, e) = with_askers(|_| {});
            past_call(&e, "try", 0, 0, None, 5.0);
            std::thread::scope(|s| {
                let asking = s.spawn(|| ask(&f, &e));
                std::thread::sleep(Duration::from_millis(500));
                let old = info(&e).services.remove(0);
                match gone {
                    false => {
                        save_service(&e, Some(&old.id), old.service, Some("sk-new-456"));
                    }
                    true => {
                        let id = old.service.secret.unwrap();
                        e.run(Command::RemoveSecret { id });
                    }
                }
                finish_calls(&e);
                let error = asking.join().unwrap();
                match gone {
                    false => assert_eq!(error, None, "{what}"),
                    true => {
                        let error = error.unwrap();
                        assert!(error.contains("没有发出去"), "{what} {error}");
                    }
                }
            });
            let asked = f.asked();
            assert_eq!(asked.len(), usize::from(!gone), "{what}");
            let heads: String = asked.into_iter().map(|g| g.head).collect();
            assert!(!heads.contains(KEY) && (gone || heads.contains("sk-new-456")));
        }
    }
}

/// 核对之后改了模型服务的地址：发给核对过的那个，不会按编号再去读。
#[test]
fn a_question_goes_to_the_service_that_was_checked() {
    let (f, other, e) = (Fake::new(), Fake::new(), Env::new());
    let id = f.add(&e);
    let core = e.sys().core();
    let m = core.model(&id).unwrap().unwrap();
    assert_eq!(m.site(), f.addr.to_string());
    let service = m.config.service.clone();
    save_service(&e, Some(&service), other.service(), Some(KEY));
    let q = crate::model_call::Question {
        dialog: None,
        what: "try",
        source: None,
        instructions: "问",
        content: None,
        images: &[],
        messages: &[],
        untrusted: true,
        schema: None,
        fix: false,
        timeout: Duration::from_secs(5),
    };
    f.says("好");
    // 新地址的密钥不能带给旧地址：要么发给核对过的，要么不发
    let r = core.ask_model(&m, &q, &|| None);
    assert!(other.asked().is_empty(), "{r:?}");
}

/// 等批准的时候换了地址、模型或参数：批准的是原来那个，不发。只改标题不算。
#[test]
fn approval_to_ask_a_model_does_not_carry_over_to_another() {
    let (f, other) = (Fake::new(), Fake::new());
    let e = Env::with(|o| o.can_answer = true);
    let id = f.add(&e);
    e.enable(app("notes", ASK));
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Ask {
                capability: crate::approver::ASK_USER.into(),
            },
            app: None,
            capability: Some("llm.ask".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    let service = info(&e).services[0].id.clone();
    let titled = |s: ModelService, t: &str| ModelService {
        title: t.into(),
        ..s
    };
    let set = |change: &dyn Fn(&mut ModelConfig)| {
        let mut c = info(&e).configs[0].config.clone();
        change(&mut c);
        save_config(&e, Some(&id), c);
    };
    // 等批准时做 `change`，再批准；返回这次运行的错误
    let during = |change: &dyn Fn()| {
        std::thread::scope(|s| {
            let t = s.spawn(|| e.trigger("notes"));
            let p = wait_pending(&e);
            assert!(p.summary.contains(&f.addr.to_string()), "{}", p.summary);
            change();
            e.run(answer(&p, true));
            t.join().unwrap().entry.error
        })
    };
    f.says("好");
    let same = during(&|| {
        set(&|c| c.title = "换个名字".into());
        save_service(&e, Some(&service), titled(f.service(), "也换个名字"), None);
    });
    assert_eq!(same, None);
    assert_eq!(f.asked().len(), 1);
    let changes: [&dyn Fn(); 3] = [
        // 标题不变，看不出来
        &|| set(&|c| c.model = "acme/slow".into()),
        &|| set(&|c| c.params.effort = Some("high".into())),
        &|| {
            drop(save_service(
                &e,
                Some(&service),
                titled(other.service(), "也换个名字"),
                Some(KEY),
            ))
        },
    ];
    for change in changes {
        let error = during(change).unwrap();
        assert!(error.contains("和批准的不同"), "{error}");
    }
    assert_eq!(f.asked().len(), 1);
    assert!(other.asked().is_empty());
}

/// 让模型审批时，账本里写着内容发给了谁。
#[test]
fn asking_a_model_to_approve_records_where_it_went() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.file("a", "x");
    mover(&e, "m");
    ask_rule(&e, crate::approver::ASK_LLM, "");
    f.says(&json!({"answer": "allow", "reason": "好"}).to_string());
    e.trigger("m");
    let asks = e.records(RecordType::Ask);
    assert_eq!(asks[0].body["to"], f.addr.to_string());
    assert_eq!(f.asked().len(), 1);
}
