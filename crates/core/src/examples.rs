//! 用例子检查应用：actor 在沙箱里跑，请求的回复由例子给出，不碰任何真实资源。

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    capability::{check_reply, check_request, to_value},
    helper::Helper,
    manifest::{Example, ExampleRequest, Package},
    runs::Context,
    sandbox::{self, Budget, Host, SandboxLimits, Stop},
    text::clip,
    types::{ErrorCode, Message, Reply, RequestError},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExampleResult {
    pub name: String,
    /// 为空表示通过
    pub problems: Vec<String>,
}

/// 一次检查里全部例子最多跑多久；一个例子的上限另由调用者给。
const TOTAL_TIME: Duration = Duration::from_secs(60);

struct Mock<'a> {
    stop: Stop<'a>,
    left: Mutex<Vec<ExampleRequest>>,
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
            let ok = match &r.reply {
                Reply::Ok(v) => check_reply(capability, v),
                Reply::Error(_) => Ok(()),
            };
            if let Err(e) = check_request(capability, &args).and(ok) {
                problem(format!("{capability}：{e}"));
            }
            return r.reply;
        }
        let p = format!("多出的请求：{capability} {args}");
        problem(p.clone());
        Reply::Error(RequestError::new(ErrorCode::Unavailable, p))
    }
    fn log(&self, _line: &str) {}
    fn cancelled(&self) -> Option<String> {
        let many = self.problems.lock().unwrap().len() >= 20;
        many.then(|| "不符的地方太多".into())
            .or_else(|| (self.stop)())
    }
}

/// `stop` 要求停下时马上停，后面的不再跑，结果不全。
pub fn run_examples(
    package: &Package,
    code: &str,
    helper: Option<&Helper>,
    limits: &SandboxLimits,
    time: Duration,
    stop: Stop,
) -> Vec<ExampleResult> {
    let start = Instant::now();
    package
        .examples
        .iter()
        .take_while(|_| stop().is_none())
        .map(|e| ExampleResult {
            name: e.name.clone(),
            problems: if start.elapsed() < TOTAL_TIME {
                run_example(package, code, e, helper, limits, time, stop)
            } else {
                let s = TOTAL_TIME.as_secs();
                vec![format!("前面的例子一共跑了超过 {s} 秒，这个没有跑")]
            },
        })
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
) -> Vec<String> {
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
        return vec![format!("例子里的 message 不符合格式：{e}")];
    }
    let mock = Mock {
        stop,
        left: Mutex::new(e.requests.clone()),
        problems: Mutex::default(),
    };
    let result = sandbox::run(
        helper,
        code,
        &message,
        &to_value(&Context { settings }),
        &mock,
        &Budget::new(time),
        limits,
    );
    let mut problems = std::mem::take(&mut *mock.problems.lock().unwrap());
    match (result, &e.fails_with) {
        (Ok(_), None) => {}
        (Err(got), Some(want)) if got.contains(want.as_str()) => {}
        (Ok(_), Some(want)) => problems.push(format!("应当失败（{want}），但成功了")),
        (Err(got), _) => problems.push(format!("运行失败：{got}")),
    }
    for r in mock.left.lock().unwrap().iter() {
        let p = format!("没有发出请求：{} {}", r.capability, r.args);
        problems.push(clip(&p, 300));
    }
    problems
}
