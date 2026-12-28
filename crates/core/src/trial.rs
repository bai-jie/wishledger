//! 试问：把一次问模型时发出去的，原样再发给别的模型或参数，和原来的回答比较。
//!
//! 只是比较：不重放应用后面的操作，不改应用的数据，那次运行的记录也不变，只在它的请求下面
//! 多记一条 `trial`。输入只从账本里来：没有记录、清理了或删除了就不能试问，不另外凑一份。

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    capability::{LLM, LlmAskArgs, LlmAskReply, parse, to_value},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::{ERASED, NewRecord, Record, RecordType, append, has_field},
    model_call::{BAD_FORMAT, Question},
    models::{Cost, ModelConfig, ModelParams, sane_cost},
    text::clip,
};

/// 同一个请求最多同时试问几次。
const MAX_AT_ONCE: usize = 3;
/// 回答最多记多少字，和许愿时模型写的一样。
const MAX_TEXT: usize = 100_000;
/// 一次最多取回最近几次试问。
const MAX_SHOWN: usize = 30;
/// 多小都分开存：和记录下来的输入一样按时清理，也不算进应用的写入量。
const APART: &[&str] = &["/text", "/error/message"];

/// 一个回答：原来的，或试问得到的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Trial {
    /// 记录的编号；原来的回答是请求的编号
    pub id: i64,
    pub time: i64,
    /// 用的哪套模型配置（编号）。原来的回答没有记，内容删除后也没有
    pub config: Option<String>,
    /// 那套配置当时的样子，参数是实际用的；配置以后可能改了或删了
    pub with: Option<ModelConfig>,
    /// 参数是临时改的，和那套配置不同
    pub changed: bool,
    /// 发给了哪个模型服务（名称）；原来的回答没有记
    pub service: Option<String>,
    /// 实际回答的模型；没有答成时是要用的那个
    pub model: Option<String>,
    pub ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// 不知道时为空
    pub cost: Option<Cost>,
    /// 回答符不符合要求的格式；没有要求格式、没有答成时为空
    pub format: Option<bool>,
    pub text: Option<String>,
    pub error: Option<String>,
    /// 为什么看不到回答：清理了、删除了
    pub missing: Option<String>,
}

/// 用一套配置再问，大约要花多少；没有单价时没有花费。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrialChoice {
    pub config: String,
    pub cost: Option<Cost>,
}

/// 试问之前要让用户看到的，和已经有的回答。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrialInfo {
    pub request: i64,
    pub run: i64,
    pub app: String,
    /// 哪个用途；内容删除后没有
    #[serde(rename = "use")]
    pub what: Option<String>,
    /// 为什么现在不能试问，以及可以怎么做
    pub problem: Option<String>,
    /// 打开这个应用的记录开关、等它再运行一次，就能试问
    pub turn_on: bool,
    /// 会发出去大约多少词元
    pub tokens: u64,
    pub choices: Vec<TrialChoice>,
    pub original: Trial,
    /// 以前的试问，旧的在前
    pub trials: Vec<Trial>,
}

/// 正在进行的一次试问。
pub(crate) struct Running {
    request: i64,
    cancelled: Arc<AtomicBool>,
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}

/// 粗略估计词元数：汉字约一字一个，其余约四字节一个。只在原来的回答没有报告时用。
fn guess(text: &str) -> u64 {
    let wide = text.chars().filter(|c| c.len_utf8() > 2).count();
    (wide
        + text
            .chars()
            .filter(|c| c.len_utf8() <= 2)
            .count()
            .div_ceil(4)) as u64
}

/// 一次请求，和它现在能不能试问。
struct Asked {
    request: Record,
    /// 能试问时，发出去的
    args: Result<LlmAskArgs, String>,
    turn_on: bool,
    original: Trial,
}

impl Core {
    fn asked_request(&self, id: i64) -> CommandResult<Asked> {
        let request = (self.store.record(id)?)
            .filter(|r| r.kind == RecordType::Request)
            .ok_or(error(CommandErrorCode::NotFound, "没有这个请求"))?;
        if request.body["capability"] != LLM {
            return Err(error(CommandErrorCode::Invalid, "这个请求不是问模型"));
        }
        let steps = (self.store).records("request_id = ?1 ORDER BY id", [id])?;
        let reply = steps.iter().rfind(|r| r.kind == RecordType::Reply);
        let mut original = Trial {
            id,
            time: request.time,
            config: None,
            with: None,
            changed: false,
            service: None,
            model: None,
            ms: 0,
            input_tokens: 0,
            output_tokens: 0,
            cost: None,
            format: None,
            text: None,
            error: None,
            missing: request.erased().then(|| ERASED.into()),
        };
        let mut denied = false;
        if let Some(r) = reply {
            // 送审批的时间不算
            let from = (steps.iter()).rfind(|s| s.id < r.id && s.kind == RecordType::Start);
            original.ms = from.map_or(0, |s| (r.time - s.time).max(0) as u64);
            let b = &r.body["reply"];
            denied = b["error"]["code"] == "denied";
            // 必须留下的几项在记录里，正文可能已经清理了
            let ok = &b["ok"];
            original.model = ok["model"].as_str().map(Into::into);
            original.input_tokens = ok["input_tokens"].as_u64().unwrap_or(0);
            original.output_tokens = ok["output_tokens"].as_u64().unwrap_or(0);
            original.cost = serde_json::from_value(ok["cost"].clone()).ok();
            if !request.erased() {
                match self.store.resolve(r, "/reply") {
                    Err(e) => original.missing = Some(e.message),
                    Ok(v) if v.get("error").is_some() => {
                        original.error = v["error"]["message"].as_str().map(Into::into);
                    }
                    Ok(v) => {
                        if let Ok(a) = serde_json::from_value::<LlmAskReply>(v["ok"].clone()) {
                            // 应用拿到的都核对过格式
                            original.format = a.json.is_some().then_some(true);
                            original.text = Some(a.text);
                            original.model = Some(a.model);
                            original.input_tokens = a.input_tokens;
                            original.output_tokens = a.output_tokens;
                            original.cost = a.cost;
                        }
                    }
                }
            }
        }
        let recorded = request.body["input_recorded"] == true;
        let app = request.body["app_id"].as_str().unwrap_or_default();
        let on = self.records_input(Some(app))?;
        // 打开开关对以后的都有用，不管这次是没有记、清理了还是删除了
        let next = match on {
            true => "记录开关开着：等它再运行一次，就能用新的那次来试",
            false => "在应用页打开“记录发给模型的完整内容”，等它再运行一次，就能用新的那次来试",
        };
        let args = if request.erased() {
            Err(format!("{ERASED}，没有同样的输入可以再问。{next}"))
        } else if request.damaged.is_some() {
            Err("记录已损坏，读不出发给模型的内容".into())
        } else if request.body.get("bad_args").is_some() {
            Err("这个请求的参数不合格，没有发给模型".into())
        } else if reply.is_none() {
            Err("这次提问还没有结束，或中途断了，不能试问".into())
        } else if denied {
            Err("这个请求被拒绝了，内容没有发给模型，不能用它试问".into())
        } else if !recorded {
            Err(format!(
                "那时没有记录发给模型的内容，没有同样的输入可以再问。{next}"
            ))
        } else {
            match self.store.resolve(&request, "/args") {
                Ok(v) => parse(&v).map_err(|e| format!("读不出发给模型的内容：{}", e.message)),
                Err(_) => Err(format!(
                    "发给模型的内容已按保留时间清理，没有同样的输入可以再问。{next}"
                )),
            }
        };
        let gone =
            request.erased() || !recorded || request.refs.keys().any(|k| k.starts_with("/args"));
        Ok(Asked {
            turn_on: args.is_err() && reply.is_some() && !denied && gone && !on,
            request,
            args,
            original,
        })
    }

    pub fn trial_info(&self, id: i64) -> CommandResult<TrialInfo> {
        let a = self.asked_request(id)?;
        let o = &a.original;
        let tokens = match (&a.args, o.input_tokens) {
            (Ok(x), 0) => {
                let schema = x.schema.as_ref().map(Value::to_string);
                guess(&x.instructions)
                    + guess(x.content.as_deref().unwrap_or_default())
                    + guess(schema.as_deref().unwrap_or_default())
            }
            (_, n) => n,
        };
        let mut choices = vec![];
        if a.args.is_ok() {
            let services = self.model_services()?;
            for (config, c) in self.model_configs()? {
                let service = services.get(&c.service);
                let cost = service.and_then(|s| {
                    let p = s.prices.get(&c.model)?;
                    Some(Cost {
                        amount: sane_cost(p.of(tokens, o.output_tokens))?,
                        unit: s.unit.clone(),
                        estimated: true,
                        // 原来没有答成：不知道会写多少
                        partial: o.output_tokens == 0,
                    })
                });
                choices.push(TrialChoice { config, cost });
            }
        }
        let mut trials = self.store.records(
            "request_id = ?1 AND type = 'trial' ORDER BY id DESC LIMIT ?2",
            [id, MAX_SHOWN as i64],
        )?;
        trials.reverse();
        Ok(TrialInfo {
            request: id,
            run: a.request.run_id.unwrap_or_default(),
            app: a.request.body["app_id"].as_str().unwrap_or_default().into(),
            what: a.request.body["args"]["use"].as_str().map(Into::into),
            turn_on: a.turn_on,
            tokens,
            choices,
            trials: trials.iter().map(|r| self.read_trial(r)).collect(),
            problem: a.args.err(),
            original: a.original,
        })
    }

    fn read_trial(&self, r: &Record) -> Trial {
        let b = &r.body;
        let text = |at: &str| b[at].as_str().map(str::to_string);
        let mut missing = r.erased().then(|| ERASED.to_string());
        let mut get = |at: &str| match self.store.resolve(r, at) {
            Ok(v) => v.as_str().map(str::to_string),
            Err(e) => {
                missing = Some(e.message);
                None
            }
        };
        let (answer, error) = (get("/text"), get("/error/message"));
        Trial {
            id: r.id,
            time: r.time,
            config: text("config"),
            with: serde_json::from_value(b["with"].clone()).ok(),
            changed: b["changed"] == true,
            service: text("service"),
            model: text("model"),
            ms: b["ms"].as_u64().unwrap_or(0),
            input_tokens: b["input_tokens"].as_u64().unwrap_or(0),
            output_tokens: b["output_tokens"].as_u64().unwrap_or(0),
            cost: serde_json::from_value(b["cost"].clone()).ok(),
            format: b["format"].as_bool(),
            text: answer,
            error,
            missing,
        }
    }

    /// 用一套配置再问一次，等到答完。没有答成也是一个结果，写在 `error` 里。
    /// `params`：临时改的参数，不影响那套配置。
    pub fn run_trial(
        &self,
        request: i64,
        id: &str,
        params: Option<ModelParams>,
    ) -> CommandResult<Trial> {
        let asked = self.asked_request(request)?;
        let args = (asked.args).map_err(|e| error(CommandErrorCode::NotReady, e))?;
        let mut config = (self.model_configs()?.remove(id))
            .ok_or(error(CommandErrorCode::NotFound, "没有这套模型配置"))?;
        let service = (self.model_service(&config.service)?).ok_or(error(
            CommandErrorCode::NotFound,
            "模型配置里的模型服务不在了",
        ))?;
        let changed = params.as_ref().is_some_and(|p| *p != config.params);
        if let Some(p) = params {
            config.params = p;
            self.check_params(&config)?;
        }
        let running = Trying::start(self, request)?;
        let app = asked.request.body["app_id"].as_str().unwrap_or_default();
        let what = format!("trial:{app}/{}", args.r#use);
        let question = Question {
            what: &what,
            instructions: &args.instructions,
            content: args.content.as_deref(),
            untrusted: true,
            schema: args.schema.as_ref(),
            // 和应用问的时候一样：格式不对会让它改一次
            fix: true,
            timeout: self.limits().model_call_time,
        };
        let start = Instant::now();
        let r = self.ask_model(id, &config, &question, &|| match running
            .cancelled
            .load(Ordering::Relaxed)
        {
            true => Some("你取消了这次试问".into()),
            false => self.closing_reason(),
        });
        let mut body = json!({
            "config": id,
            "with": config,
            "changed": changed,
            "service": service.title,
            "ms": start.elapsed().as_millis() as u64,
        });
        match r {
            Ok(a) => {
                body["model"] = json!(a.model);
                body["input_tokens"] = json!(a.input_tokens);
                body["output_tokens"] = json!(a.output_tokens);
                body["cost"] = to_value(&a.cost);
                body["format"] = json!(a.json.as_ref().map(|_| true));
                body["text"] = json!(clip(&a.text, MAX_TEXT));
            }
            Err(f) => {
                body["model"] = json!(config.model);
                body["cost"] = to_value(&f.cost);
                body["format"] = json!(f.error.message.starts_with(BAD_FORMAT).then_some(false));
                body["error"] = json!({"code": f.error.code, "message": f.error.message});
            }
        }
        let now = self.now();
        let run = asked.request.run_id.unwrap_or_default();
        let gone = has_field("records", "$.erased");
        let saved = self.store.tx(|tx| {
            // 等的时候那条请求可能被删了：不能再写回内容
            let kept = tx
                .prepare_cached(&format!(
                    "SELECT 1 FROM records WHERE id = ?1 AND NOT {gone}"
                ))?
                .exists([request])?;
            if !kept {
                return Ok(None);
            }
            let r = NewRecord::new(RecordType::Trial, body)
                .run(run)
                .request(request)
                .apart(APART);
            append(tx, now, r).map(Some)
        })?;
        let r = match saved {
            Some(id) => self.store.record(id)?,
            None => None,
        };
        let r = r.ok_or(error(
            CommandErrorCode::NotReady,
            "等回答的时候，那次提问的内容已经删除，回答没有留下",
        ))?;
        Ok(self.read_trial(&r))
    }

    /// 不再等这个请求的试问；已经发出去的，对方可能照样收费。返回停了几个。
    pub fn cancel_trials(&self, request: i64) -> usize {
        let all = self.trials.lock().unwrap_or_else(|e| e.into_inner());
        (all.iter().filter(|t| t.request == request))
            .filter(|t| !t.cancelled.swap(true, Ordering::Relaxed))
            .count()
    }
}

/// 登记着一次试问，丢掉时注销。
struct Trying<'a> {
    core: &'a Core,
    cancelled: Arc<AtomicBool>,
}

impl<'a> Trying<'a> {
    fn start(core: &'a Core, request: i64) -> CommandResult<Self> {
        let mut all = core.trials.lock().unwrap_or_else(|e| e.into_inner());
        if all.iter().filter(|t| t.request == request).count() >= MAX_AT_ONCE {
            let m = format!("同一次提问最多同时试 {MAX_AT_ONCE} 套，等一些答完再试");
            return Err(error(CommandErrorCode::NotReady, m));
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        all.push(Running {
            request,
            cancelled: cancelled.clone(),
        });
        Ok(Self { core, cancelled })
    }
}

impl Drop for Trying<'_> {
    fn drop(&mut self) {
        let mut all = self.core.trials.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|t| !Arc::ptr_eq(&t.cancelled, &self.cancelled));
    }
}
