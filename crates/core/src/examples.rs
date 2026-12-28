//! 用例子检查应用：actor 在沙箱里跑，请求的回复由例子给出，不碰任何真实资源。

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    capability::{event_problem, format_problems, to_value},
    core::Limits,
    helper::Helper,
    manifest::{Example, ExampleRequest, Package},
    runs::Context,
    sandbox::{self, Budget, Export, Host, SandboxLimits, Stop, Stopped, StoppedBy},
    text::clip,
    types::{ErrorCode, Message, Reply, RequestError},
    ui::walk::{Walker, World},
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
        let problem = |p: String| self.problems.lock().unwrap().push(clip(&p, 300));
        let mut left = self.left.lock().unwrap();
        let found = left
            .iter()
            .position(|r| r.capability == capability && r.args == args);
        if let Some(i) = found {
            let r = left.remove(i);
            if capability == "state.set" && matches!(r.reply, Reply::Ok(_)) {
                // 之后读到的是新的；太大的例子里就写不下
                let _ = self.world.lock().unwrap().set(&args);
            }
            return r.reply;
        }
        if let Some(r) = self.world.lock().unwrap().read(capability, &args) {
            return r.into();
        }
        let p = format!("多出的请求：{capability} {args}");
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

/// `stop` 要求停下时马上停，后面的不再跑，结果不全。
pub fn run_examples(
    package: &Package,
    code: &str,
    helper: Option<&Helper>,
    limits: &Limits,
    stop: Stop,
) -> Vec<Tried> {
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
    for e in &package.examples {
        if stop().is_some() {
            return out;
        }
        let time = walker.time_left();
        if time.is_some() && !e.steps.is_empty() {
            let bad: Vec<_> = (e.steps.iter())
                .flat_map(|s| bad_formats(&s.requests))
                .collect();
            match bad.is_empty() {
                true => out.extend(walker.example(e)),
                false => out.push(Tried::new(&e.name, bad)),
            }
            continue;
        }
        let (problems, stopped) = match time {
            Some(time) => run_example(package, code, e, helper, &sandbox, time, stop),
            None => (vec![format!("{}，这个没有跑", walker.too_long())], None),
        };
        out.push(Tried {
            stopped,
            ..Tried::new(&e.name, problems)
        });
    }
    out.extend(first_open);
    out
}

/// 请求和回复里不符合格式的地方。
fn bad_formats(requests: &[ExampleRequest]) -> Vec<String> {
    requests
        .iter()
        .flat_map(|r| {
            let reply = match &r.reply {
                Reply::Ok(v) => Some(v),
                Reply::Error(_) => None,
            };
            format_problems(&r.capability, &r.args, reply)
        })
        .take(20)
        .map(|p| clip(&p, 300))
        .collect()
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
    let bad = bad_formats(&e.requests);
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
        vec![message, to_value(&Context { settings })],
        &mock,
        &Budget::new(time),
        limits,
    );
    let mut problems = std::mem::take(&mut *mock.problems.lock().unwrap());
    let stopped = result.err();
    match (stopped.as_ref().map(|s| &s.reason), &e.fails_with) {
        (None, None) => {}
        (Some(got), Some(want)) if got.contains(want.as_str()) => {}
        (None, Some(want)) => problems.push(format!("应当失败（{want}），但成功了")),
        // 已经说过的不再说一遍
        (Some(got), _) if problems.iter().any(|p| got.starts_with(p.as_str())) => {}
        (Some(got), _) => problems.push(format!("运行失败：{got}")),
    }
    for r in mock.left.lock().unwrap().iter() {
        let p = format!("没有发出请求：{} {}", r.capability, r.args);
        problems.push(clip(&p, 300));
    }
    (problems, stopped)
}
