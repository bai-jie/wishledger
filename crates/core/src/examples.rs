//! 用例子检查应用：actor 在沙箱里跑，请求的回复由例子给出，不碰任何真实资源。

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::{
    builtin::net::send::beyond_limits,
    capability::{
        self, MAIL_ATTACHMENT, MAIL_LIST, MAIL_READ, MAIL_RECEIVED, NetGetArgs, check_schema,
        event_problem, format_problems, to_value,
    },
    contract_file::{ContractExample, ContractFile},
    core::Limits,
    helper::Helper,
    limits::{self, LimitSpec},
    manifest::{Example, ExampleRequest, Package, SettingKind},
    optional, picking,
    runs::Context,
    sandbox::{self, Budget, Export, Host, SandboxLimits, Stop, Stopped, StoppedBy},
    text::clip,
    types::{ErrorCode, Message, Reply, RequestError},
    ui::{
        READS,
        walk::{Walker, World},
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExampleResult {
    pub name: String,
    /// 为空表示通过
    pub problems: Vec<String>,
}

/// 跑了一个例子。
pub struct Tried {
    pub result: ExampleResult,
    /// 代码没有做完的原因，原样；例子本来就预期失败时也有
    pub stopped: Option<Stopped>,
    /// 停在界面操作的那一步，而例子说那一步应当是填得不对
    pub wants_input: bool,
}

impl Tried {
    pub(crate) fn new(name: impl Into<String>, problems: Vec<String>) -> Self {
        let name = name.into();
        Self {
            result: ExampleResult { name, problems },
            stopped: None,
            wants_input: false,
        }
    }
}

/// 正试到哪里，给看进度的人看；不影响检查。
pub enum Trying<'a> {
    /// 开始跑，一共几个例子
    Start(usize),
    /// 一个例子试完了
    Done { name: &'a str, passed: bool },
    /// 系统自动试每个按钮和表单，合成一项，最后说
    Buttons { passed: bool },
}

/// 跑一次例子（或例子里的一步）最多多久；全部例子一共的上限在 `Limits` 里。
const ONE_TIME: Duration = Duration::from_secs(10);

struct Mock<'a> {
    stop: Stop<'a>,
    left: Mutex<Vec<ExampleRequest>>,
    /// 没有列出来的读数据、看时间、取随机数，从这里回答
    world: Mutex<World>,
    problems: Mutex<Vec<String>>,
}

impl Host for Mock<'_> {
    fn request(&self, capability: &str, args: Value, _reason: Option<String>) -> Reply {
        let problem = |p: String| self.problems.lock().unwrap().push(clip(&p, 1000));
        let mut left = self.left.lock().unwrap();
        let found = left.iter().position(|r| r.asks(capability, &args));
        if let Some(i) = found {
            let r = left.remove(i);
            if let Some(p) = wrong_answer(capability, &args, &r.reply) {
                problem(p);
            }
            if capability == "state.set" && matches!(r.reply, Reply::Ok(_)) {
                // 之后读到的是新的；太大的例子里就写不下
                let _ = self.world.lock().unwrap().set(&args);
            }
            return r.reply;
        }
        let mut world = self.world.lock().unwrap();
        if let Some(r) = (world.read(capability, &args)).or_else(|| world.port(capability, &args)) {
            return r.into();
        }
        drop(world);
        let p = unexpected(&left, capability, &args);
        problem(p.clone());
        Reply::Error(RequestError::new(ErrorCode::Unavailable, p))
    }
    fn log(&self, _line: &str) {}
    fn cancelled(&self) -> Option<Stopped> {
        let many = self.problems.lock().unwrap().len() >= 20;
        let why = many.then(|| "不符的地方太多".into());
        let why = why.or_else(|| (self.stop)())?;
        Some(Stopped::new(StoppedBy::System, why))
    }
}

/// `stop` 要求停下时马上停，后面的不再跑，结果不全。`tell`：试完一个说一声。
pub fn run_examples(
    package: &Package,
    code: &str,
    helper: Option<&Helper>,
    limits: &Limits,
    stop: Stop,
    tell: &dyn Fn(Trying),
) -> Vec<Tried> {
    let package = &filled(package);
    let sandbox = SandboxLimits {
        memory: limits.memory,
        message_bytes: limits.message_bytes,
    };
    let walker = Walker {
        package,
        code,
        helper,
        limits: &sandbox,
        requests: limits.requests,
        time: limits.run_time.min(ONE_TIME),
        deadline: Instant::now() + limits.examples_time,
        total: limits.examples_time,
        stop,
    };
    let first_open = (package.manifest.ui.as_ref()).and_then(|_| walker.first_open());
    let mut out = vec![];
    let agreed = contract_examples(package);
    tell(Trying::Start(package.examples.len() + agreed.len()));
    let told = |t: &Tried| {
        let passed = t.result.problems.is_empty();
        let name = &t.result.name;
        tell(Trying::Done { name, passed });
        passed
    };
    // 例子都通过了，才说得上每个按钮都试过
    let mut all_passed = true;
    let mut buttons = first_open.is_none();
    for e in package.examples.iter().chain(&agreed) {
        if stop().is_some() {
            return out;
        }
        let time = walker.time_left();
        if time.is_some() && !e.steps.is_empty() {
            let bad: Vec<_> = (e.steps.iter())
                .flat_map(|s| bad_formats(package, e, &s.requests, true))
                .chain(too_many(package, e.steps.iter().map(|s| &s.requests)))
                .collect();
            // 第一项是例子自己的，后面的是自动试出的问题
            let all = match bad.is_empty() {
                true => walker.example(e),
                false => vec![Tried::new(&e.name, bad)],
            };
            all_passed &= all.first().is_some_and(told);
            buttons &= all.len() < 2;
            out.extend(all);
            continue;
        }
        let (problems, stopped) = match time {
            Some(time) => run_example(package, code, e, helper, &sandbox, time, stop),
            None => (vec![format!("{}，这个没有跑", walker.too_long())], None),
        };
        let t = Tried {
            stopped,
            ..Tried::new(&e.name, problems)
        };
        all_passed &= told(&t);
        out.push(t);
    }
    out.extend(first_open);
    // 没有一个例子走过界面：从各个例子的数据开始，把界面上的操作都试一遍
    let walked = package.examples.iter().any(|e| !e.steps.is_empty());
    if package.manifest.ui.is_some() && !walked {
        for e in package.examples.iter().take(3) {
            if stop().is_some() || walker.time_left().is_none() {
                break;
            }
            let e = Example {
                name: format!("自动检查：在“{}”的数据上打开界面", e.name),
                now: e.now.clone(),
                data: e.data.clone(),
                settings: e.settings.clone(),
                steps: vec![Default::default()],
                ..Default::default()
            };
            let wrong = |t: &Tried| !t.result.problems.is_empty();
            let found = out.len();
            out.extend(walker.example(&e).into_iter().filter(wrong));
            buttons &= out.len() == found;
        }
    }
    let whole = all_passed && stop().is_none() && walker.time_left().is_some();
    if package.manifest.ui.is_some() && (whole || !buttons) {
        tell(Trying::Buttons { passed: buttons });
    }
    out
}

/// 它实现的约定里的例子，交给它跑。要联网、问模型的跑不了：由应用自己的例子给出模拟的回复，
/// 消息和约定的例子一样就算跑过这一个。
fn contract_examples(package: &Package) -> Vec<Example> {
    let provided = (package.manifest.provides.keys()).filter_map(|k| package.contracts.get(k));
    provided
        .flat_map(|c| c.examples.iter().map(move |x| (c, x)))
        .filter(|(c, x)| {
            !(package.examples.iter())
                .any(|e| asked(package, e).is_some_and(|a| a == (*c, Some(*x))))
        })
        .map(|(c, x)| Example {
            name: format!("约定 {} 的例子“{}”", c.id, x.name),
            message: Some(to_value(&Message::Request {
                capability: c.id.clone(),
                args: x.request.clone(),
                from: "example".into(),
            })),
            ..Default::default()
        })
        .collect()
}

/// 这个例子请求的是它实现的哪种能力，和约定里的哪个例子一样。
fn asked<'a>(
    package: &'a Package,
    e: &Example,
) -> Option<(&'a ContractFile, Option<&'a ContractExample>)> {
    let m = e.message.as_ref().filter(|m| m["kind"] == "request")?;
    let name = m["capability"].as_str()?;
    package.manifest.provides.get(name)?;
    let c = package.contracts.get(name)?;
    let same = c.examples.iter().find(|x| x.request == m["args"]);
    Some((c, same))
}

/// 实现者的回复和约定不符的地方。
fn wrong_reply(c: &ContractFile, same: Option<&ContractExample>, reply: &Value) -> Option<String> {
    if let Ok(v) = jsonschema::validator_for(&c.reply)
        && let Err(e) = check_schema(&v, reply, "回复")
    {
        return Some(format!("{}：{}", c.id, e.message));
    }
    let want = &same.filter(|_| !c.any_answer)?.reply;
    (want != reply).then(|| {
        let short = |v: &Value| clip(&v.to_string(), 120);
        let (want, got) = (short(want), short(reply));
        format!(
            "回复和约定 {} 的例子不一样：应当是 {want}，得到 {got}",
            c.id
        )
    })
}

/// 请求和回复里不符合格式的地方。`tapped`：在界面上操作的一步。
fn bad_formats(
    package: &Package,
    e: &Example,
    requests: &[ExampleRequest],
    tapped: bool,
) -> Vec<String> {
    let m = &package.manifest;
    let mut settings = m.default_settings();
    settings.extend(e.settings.clone());
    // 超出限定的真运行时会被拒绝
    let beyond = requests.iter().filter_map(|r| {
        let why = match r.capability.as_str() {
            capability::SEND => {
                beyond_limits(m, &settings, &capability::parse(&r.args).ok()?, tapped)?
            }
            capability::GET => {
                let a: NetGetArgs = capability::parse(&r.args).ok()?;
                limits::reading(&m.items(&settings), &Url::parse(&a.url).ok()?).err()?
            }
            _ => return None,
        };
        Some(format!("{}：{why}", r.capability))
    });
    requests
        .iter()
        .flat_map(|r| {
            let reply = match &r.reply {
                Reply::Ok(v) => Some(v),
                Reply::Error(_) => None,
            };
            match package.contracts.get(&r.capability) {
                Some(c) => {
                    capability::problems_of(&r.capability, (&c.request, &c.reply), &r.args, reply)
                }
                None => format_problems(&r.capability, &r.args, reply),
            }
        })
        .chain(beyond)
        .take(20)
        .map(|p| clip(&p, 300))
        .collect()
}

/// 一个例子，或界面上的一步，是一次运行：提交的次数不能超过限定里写的。
fn too_many<'a>(
    package: &Package,
    runs: impl Iterator<Item = &'a Vec<ExampleRequest>>,
) -> Option<String> {
    let mut all = (package.manifest.limits.values()).filter(|l| matches!(l, LimitSpec::Send(_)));
    // 只有一条时才说得准算在哪一条上
    let (Some(l), None) = (all.next(), all.next()) else {
        return None;
    };
    let most = l.per_run()?;
    // 以前提交过的不再提交，不算
    let again =
        |r: &ExampleRequest| matches!(&r.reply, Reply::Ok(v) if v["result"] == "already_sent");
    let sends = |all: &'a Vec<ExampleRequest>| {
        let mine = |r: &&ExampleRequest| r.capability == capability::SEND && !again(r);
        all.iter().filter(mine).count()
    };
    let n = runs.map(sends).max()?;
    (n > most as usize)
        .then(|| format!("net.send：一次运行提交了 {n} 次，超出 limits 的 per_run（{most}）"))
}

fn run_example(
    package: &Package,
    code: &str,
    e: &Example,
    helper: Option<&Helper>,
    limits: &SandboxLimits,
    time: Duration,
    stop: Stop,
) -> (Vec<String>, Option<Stopped>) {
    let m = &package.manifest;
    let mut settings = m.default_settings();
    settings.extend(e.settings.clone());
    let message = e.message.clone().unwrap_or_else(|| {
        to_value(&Message::Event {
            event_type: "manual".into(),
            payload: json!({"app": m.id}),
            source: "manual/main".into(),
        })
    });
    if let Err(e) = serde_json::from_value::<Message>(message.clone()) {
        return (vec![format!("例子里的 message 不符合格式：{e}")], None);
    }
    if message["kind"] == "event"
        && let Some(p) = event_problem(
            message["type"].as_str().unwrap_or_default(),
            &message["payload"],
        )
    {
        return (vec![format!("例子里的 message：{p}")], None);
    }
    // 格式不对时先不跑：一次说全，也免得引出一串“多出的请求”
    let mut bad = bad_formats(package, e, &e.requests, false);
    bad.extend(too_many(package, std::iter::once(&e.requests)));
    // 这里是它自己运行，或别的应用请求它；用户点出来的写在 steps 里
    bad.extend((e.requests.iter()).find_map(|r| {
        let c = &r.capability;
        let wrong =
            matches!(r.reply, Reply::Ok(_)) && optional::asks_for(m, &settings, c, &r.args, true);
        wrong.then(|| {
            let got = json!(Reply::Error(optional::denied(c)));
            // 有开关的，多半是忘了在例子里打开它
            let switch = (m.items(&settings).iter())
                .filter(|i| i.of.permission == capability::permission_of(c))
                .find_map(|i| i.group.as_ref()?.switch.clone())
                .map(|k| format!("；要写开关打开着的，就在例子的 settings 里加 \"{k}\": \"on\""));
            format!(
                "{c} 是用到时才要的权限，只有用户在界面里操作时才能用，自己运行时一定得不到：\
                 这里的 reply 要写成 {got}；用户点了才做的，写成 steps 的例子{}",
                switch.unwrap_or_default()
            )
        })
    }));
    let picks = |r: &ExampleRequest| {
        picking::field(&r.capability, &r.args).is_some() && matches!(r.reply, Reply::Ok(_))
    };
    if e.requests.iter().any(picks) {
        bad.push(
            "picked: 只有用户在界面里选了文件、提交的那一次能读，自己运行时一定读不到：写成 steps 的例子"
                .into(),
        );
    }
    if !bad.is_empty() {
        return (bad, None);
    }
    let mock = Mock {
        stop,
        left: Mutex::new(e.requests.clone()),
        world: Mutex::new(World::of_requests(e)),
        problems: Mutex::default(),
    };
    let result = sandbox::run(
        helper,
        code,
        Export::Default,
        vec![
            message,
            to_value(&Context {
                settings,
                next_run: None,
                runs: vec![],
                search: None,
            }),
        ],
        &mock,
        &Budget::new(time),
        limits,
    );
    let mut problems = std::mem::take(&mut *mock.problems.lock().unwrap());
    if let (Some((c, same)), Ok(reply)) = (asked(package, e), &result) {
        problems.extend(wrong_reply(c, same, reply));
    }
    let stopped = result.err();
    match (stopped.as_ref().map(|s| &s.reason), &e.fails_with) {
        (None, None) => {}
        (Some(got), Some(want)) if got.contains(want.as_str()) => {}
        (None, Some(want)) => problems.push(format!("应当失败（{want}），但成功了")),
        // 已经说过的不再说一遍
        (Some(got), _) if problems.iter().any(|p| got.starts_with(p.as_str())) => {}
        (Some(got), _) => problems.push(format!("运行失败：{got}")),
    }
    problems.extend(not_sent(&mock.left.lock().unwrap(), &problems));
    (problems, stopped)
}

/// 例子里当作用户选了的邮箱。
pub(crate) const EXAMPLE_MAILBOX: &str = "me@example.com/INBOX";

/// 例子里的消息、请求和回复，没有写的几项补上平常的值。
fn filled(p: &Package) -> Package {
    let mut p = p.clone();
    let mailboxes = p.manifest.settings.iter();
    let mailboxes = mailboxes.filter(|(_, s)| s.kind == SettingKind::Mailbox);
    let mailboxes: Vec<_> = mailboxes.map(|(k, _)| k.clone()).collect();
    for e in &mut p.examples {
        for k in &mailboxes {
            (e.settings.entry(k.clone())).or_insert_with(|| EXAMPLE_MAILBOX.into());
        }
        if let Some(m) = e.message.as_mut().filter(|m| m["type"] == MAIL_RECEIVED) {
            let mailbox = mailboxes.first().map(|k| &e.settings[k]);
            let all = json!({"mailbox": mailbox, "mails": [], "remaining": 0, "hidden": 0});
            put(&mut m["payload"], all);
            fill_mails(&mut m["payload"]["mails"]);
        }
        let steps = e.steps.iter_mut().flat_map(|s| &mut s.requests);
        e.requests.iter_mut().chain(steps).for_each(fill);
    }
    p
}

fn put(v: &mut Value, all: Value) {
    let (Some(o), Value::Object(all)) = (v.as_object_mut(), all) else {
        return;
    };
    for (k, x) in all {
        o.entry(k).or_insert(x);
    }
}

fn fill_mails(all: &mut Value) {
    for m in all.as_array_mut().into_iter().flatten() {
        put(m, json!({"id": "1-1", "size": 5000}));
        fill_mail(m);
    }
}

/// 列出来的和读到的都有的几项。
fn fill_mail(m: &mut Value) {
    put(
        m,
        json!({"from": {}, "subject": "（没有主题）", "received_ms": 0, "unread": true}),
    );
    put(
        &mut m["from"],
        json!({"name": "", "address": "someone@example.com"}),
    );
}

fn fill(r: &mut ExampleRequest) {
    if r.capability == "llm.ask" {
        put(&mut r.args, json!({"instructions": "（没有写）"}));
    }
    let args = &r.args;
    let Reply::Ok(v) = &mut r.reply else { return };
    match r.capability.as_str() {
        "llm.ask" => {
            let text = v.get("json").map(Value::to_string).unwrap_or_default();
            put(
                v,
                json!({"text": text, "model": "某个模型", "input_tokens": 50, "output_tokens": 10}),
            );
            if args.get("messages").is_some() {
                put(v, json!({"stopped": false}));
            }
        }
        "net.get" => put(
            v,
            json!({"status": 200, "url": args["url"], "content_type": "text/html", "body": ""}),
        ),
        "fs.list" => {
            put(v, json!({"entries": [], "skipped": 0, "hidden": 0}));
            for e in v["entries"].as_array_mut().into_iter().flatten() {
                put(e, json!({"type": "file", "size": 1000, "modified_ms": 0}));
            }
        }
        "fs.move" => put(v, json!({"to": args["to"], "created_dirs": []})),
        "fs.copy" => put(
            v,
            json!({"to": args["to"], "size": 1000, "modified_ms": 0, "created_dirs": []}),
        ),
        "fs.trash" => put(v, json!({"size": 1000})),
        "fs.checksum" => put(
            v,
            json!({"sha256": "0".repeat(64), "size": 1000, "modified_ms": 0}),
        ),
        "sys.info" => {
            let folders = args["folders"].as_array().map_or(0, Vec::len);
            put(v, json!({"folders": vec![Value::Null; folders]}));
            let disks = ["system", "home"].map(|k| v.get(k).cloned());
            for (k, d) in ["system", "home"].iter().zip(disks) {
                if let Some(mut d) = d.filter(Value::is_object) {
                    put(&mut d, json!({"id": 0, "total": 1000, "free": 500}));
                    v[*k] = d;
                }
            }
        }
        "fs.create" | "fs.append" | "fs.replace" => {
            put(
                v,
                json!({"path": args["path"], "created": r.capability == "fs.create"}),
            );
        }
        "fs.read" => {
            let lines = v["content"].as_str().map_or(0, |t| t.lines().count());
            put(v, json!({"total_lines": lines, "encoding": "utf-8"}));
        }
        "fs.read_raw" => put(v, json!({"data": "AAEC", "size": 3})),
        "fs.read_image" => put(
            v,
            json!({"data": "AAEC", "width": 1200, "height": 1600, "original_width": 3000, "original_height": 4000}),
        ),
        "notify" => put(v, json!({"delivered": true})),
        "port.open" => put(v, json!({"address": "127.0.0.1:18080"})),
        MAIL_LIST => {
            put(v, json!({"mails": [], "next": null, "hidden": 0}));
            fill_mails(&mut v["mails"]);
        }
        MAIL_READ => {
            put(
                v,
                json!({"id": args["id"], "to": [], "cc": [], "text": "", "truncated": false,
                    "attachments": [], "more_attachments": false}),
            );
            fill_mail(v);
            for (i, a) in (v["attachments"].as_array_mut().into_iter().flatten()).enumerate() {
                let all = json!({"number": i + 2, "type": "application/octet-stream",
                    "size": 1000, "inline": false});
                put(a, all);
            }
        }
        MAIL_ATTACHMENT => put(
            v,
            json!({"data": "AAEC", "size": 3, "name": "a.pdf", "type": "application/pdf"}),
        ),
        _ => {}
    }
}

/// 模型的回答不符合代码要求的格式：真的问时会当成失败，不会给出这样的回复。
pub(crate) fn wrong_answer(capability: &str, args: &Value, reply: &Reply) -> Option<String> {
    let Reply::Ok(v) = reply else { return None };
    let schema = args.get("schema").filter(|s| s.is_object())?;
    let schema = jsonschema::validator_for(schema).ok()?;
    let e = check_schema(&schema, v.get("json")?, "回复里的 json").err()?;
    (capability == "llm.ask").then(|| format!("llm.ask：{}（和代码里的 schema 不符）", e.message))
}

/// 例子里没有这个请求。列了同一种、只是参数不同的，指出差在哪里：参数长时光看原文看不出。
pub(crate) fn unexpected(left: &[ExampleRequest], capability: &str, args: &Value) -> String {
    let near = (left.iter().filter(|r| r.capability == capability))
        .map(|r| differences(&r.like(args), args))
        .min_by_key(Vec::len);
    match near.filter(|d| d.len() <= 3) {
        Some(d) => format!("{DIFFERS}{capability}：{}", d.join("；")),
        None => format!("多出的请求：{capability} {args}"),
    }
}

const DIFFERS: &str = "请求和例子里列的不同：";

/// 列了、代码却没有发出的。
pub(crate) fn not_sent(left: &[ExampleRequest], problems: &[String]) -> Vec<String> {
    (left.iter())
        // 读数据、看时间、取随机数会自动回答，多列了没有关系
        .filter(|r| !READS.contains(&r.capability.as_str()) && r.capability != "random.bytes")
        // 上面已经说过差在哪里
        .filter(|r| {
            let said = format!("{DIFFERS}{}：", r.capability);
            !problems.iter().any(|p| p.starts_with(&said))
        })
        .map(|r| clip(&format!("没有发出请求：{} {}", r.capability, r.args), 300))
        .collect()
}

/// 两份参数不同的地方。
fn differences(want: &Value, got: &Value) -> Vec<String> {
    fn walk(at: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
        match (want, got) {
            _ if want == got => {}
            (Value::Object(a), Value::Object(b)) => {
                let keys = a.keys().chain(b.keys().filter(|k| !a.contains_key(*k)));
                for k in keys {
                    let at = format!("{at}/{k}");
                    match (a.get(k), b.get(k)) {
                        (Some(x), Some(y)) => walk(&at, x, y, out),
                        (Some(x), None) => {
                            out.push(format!("例子写了 {at} 是 {}，代码没有发", short(x, x)));
                        }
                        (_, y) => {
                            let y = y.unwrap_or(&Value::Null);
                            out.push(format!("代码发了 {at} 是 {}，例子没有写", short(y, y)));
                        }
                    }
                }
            }
            (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    walk(&format!("{at}/{i}"), x, y, out);
                }
            }
            _ => out.push(format!(
                "{at} 例子写的是 {}，代码发的是 {}",
                short(want, got),
                short(got, want)
            )),
        }
    }
    /// 长的文字只留开始不同的地方前后。
    fn short(v: &Value, other: &Value) -> String {
        let (Some(a), Some(b)) = (v.as_str(), other.as_str()) else {
            return clip(&v.to_string(), 120);
        };
        let same = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
        let from = if a == b { 0 } else { same.saturating_sub(20) };
        let part: String = a.chars().skip(from).take(80).collect();
        let more = |yes| if yes { "…" } else { "" };
        let end = a.chars().count() > from + 80;
        format!("{}{}{}", more(from > 0), json!(part), more(end))
    }
    let mut out = vec![];
    walk("", want, got, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(capability: &str, args: Value, reply: Option<Value>) -> ExampleRequest {
        let mut v = json!({"capability": capability, "args": args});
        if let Some(r) = reply {
            v["reply"] = r;
        }
        let mut r = serde_json::from_value(v).unwrap();
        fill(&mut r);
        r
    }

    #[test]
    fn what_an_example_leaves_out_is_filled_in() {
        let url = json!({"url": "https://example.com/"});
        let file = json!({"path": "~/a.txt", "content": "甲"});
        for (name, args, ok) in [
            ("llm.ask", json!({"use": "a"}), json!({"json": {"n": 1}})),
            ("net.get", url, json!({"body": "甲"})),
            (
                "fs.list",
                json!({"dir": "~/a"}),
                json!({"entries": [{"name": "a.txt"}]}),
            ),
            (
                "fs.read",
                json!({"path": "~/a.txt"}),
                json!({"content": "甲\n乙"}),
            ),
            ("fs.read_raw", json!({"path": "~/a.pdf"}), json!({})),
            ("fs.read_image", json!({"path": "~/a.jpg"}), json!({})),
            ("fs.move", json!({"from": "~/a", "to": "~/b"}), json!({})),
            ("fs.copy", json!({"from": "~/a", "to": "~/b"}), json!({})),
            ("fs.trash", json!({"path": "~/a"}), json!({})),
            ("fs.checksum", json!({"path": "~/a"}), json!({})),
            (
                "sys.info",
                json!({"folders": ["~/a"]}),
                json!({"system": {}}),
            ),
            ("fs.create", file.clone(), json!({})),
            ("fs.append", file.clone(), json!({})),
            ("fs.replace", file, json!({})),
            ("notify", json!({"title": "甲", "body": "乙"}), json!({})),
            ("state.set", json!({"key": "a", "value": 1}), json!({})),
            (
                MAIL_LIST,
                json!({"mailbox": EXAMPLE_MAILBOX}),
                json!({"mails": [{"subject": "甲"}, {"from": {"name": "乙"}}]}),
            ),
            (
                MAIL_READ,
                json!({"mailbox": EXAMPLE_MAILBOX, "id": "1-1"}),
                json!({"text": "甲", "attachments": [{"name": "a.pdf"}]}),
            ),
            (
                MAIL_ATTACHMENT,
                json!({"mailbox": EXAMPLE_MAILBOX, "id": "1-1", "number": 2}),
                json!({}),
            ),
        ] {
            let r = request(name, args, Some(json!({"ok": ok})));
            let Reply::Ok(v) = &r.reply else { panic!() };
            assert_eq!(
                format_problems(name, &r.args, Some(v)),
                Vec::<String>::new()
            );
        }
        // 写了的不改，出错的也不动
        let r = request(
            "net.get",
            json!({"url": "u"}),
            Some(json!({"ok": {"status": 503}})),
        );
        assert!(matches!(&r.reply, Reply::Ok(v) if v["status"] == 503));
        let error = json!({"error": {"code": "timeout", "message": "慢"}});
        let r = request("net.get", json!({"url": "u"}), Some(error));
        assert!(matches!(r.reply, Reply::Error(_)));
        // 不写回复就是做成了
        let r = request("notify", json!({"title": "甲", "body": "乙"}), None);
        assert!(matches!(&r.reply, Reply::Ok(v) if v["delivered"] == true));
    }

    #[test]
    fn small_differences_in_words_do_not_count() {
        let r = request(
            "notify",
            json!({"title": "该交房租了", "body": "10.5 元，08:30 前"}),
            None,
        );
        let asks =
            |title: &str, body: &str| r.asks("notify", &json!({"title": title, "body": body}));
        assert!(asks("该交房租了！", "10.5 元, 08:30 前。"));
        assert!(!asks("该交水费了", "10.5 元，08:30 前"));
        assert!(!asks("该交房租了", "105 元，08:30 前"));

        let r = request("llm.ask", json!({"use": "a", "content": "甲 乙"}), None);
        let args = |of: &str, content: Value| json!({"use": of, "instructions": "做", "content": content, "schema": {"type": "object"}});
        assert!(r.asks("llm.ask", &args("a", json!("甲\n乙"))));
        assert!(!r.asks("llm.ask", &args("b", json!("甲 乙"))));
        assert!(!r.asks("llm.ask", &args("a", json!("甲，乙"))));
        let mut more = args("a", json!("甲 乙"));
        more["images"] = json!(["AAEC"]);
        assert!(!r.asks("llm.ask", &more));
        // 对话：说的人和每一句都要一样，空白不计
        let chat = |role: &str, text: &str| json!({"use": "a", "messages": [{"role": role, "text": text}]});
        let r = request("llm.ask", chat("user", "你 好"), None);
        assert!(r.asks("llm.ask", &chat("user", "你好\n")));
        assert!(!r.asks("llm.ask", &chat("user", "你好呀")));
        assert!(!r.asks("llm.ask", &chat("model", "你好")));
    }

    #[test]
    fn an_answer_the_code_would_never_get_is_told() {
        let args = json!({"use": "a", "schema": {"type": "object", "required": ["n"]}});
        let bad = |v: Value| wrong_answer("llm.ask", &args, &Reply::Ok(v));
        assert!(bad(json!({"json": {"n": 1}})).is_none());
        assert!(bad(json!({"json": {"m": 1}})).unwrap().contains("schema"));
    }
}
