//! 试问：把一次问模型时发出去的，原样再发给别的模型或参数，和原来的回答比较。
//!
//! 只是比较：不重放应用后面的操作，不改应用的数据，那次运行的记录也不变，只在它的请求下面
//! 多记一条 `trial`。输入只从账本里来：没有记录、清理了或删除了就不能试问，不另外凑一份。

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rusqlite::Transaction;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    capability::{LLM, LlmAskArgs, LlmAskReply, parse, to_value},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::{DbResult, ERASED, NewRecord, Record, RecordType, append, has_field},
    model_call::{BAD_FORMAT, Question, expected_input},
    model_stream::Live,
    model_usage::Source,
    models::{Cost, Model, ModelConfig, ModelParams, ModelService, sane_cost},
    progress::TrialProgress,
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
    /// 没有答成；原因清理或删除后仍然知道
    pub failed: bool,
    pub error: Option<String>,
    /// 为什么看不到回答：清理了、删除了
    pub missing: Option<String>,
    /// 能让这个用途以后就用它；没有答成、格式不对、内容删除了的不能
    pub adopt: Option<Adopt>,
}

/// 让一个用途改用试过的一套会怎样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Adopt {
    /// 现在用的就是一样的
    pub current: bool,
    /// 没有一样的模型配置，会另存一套
    pub saves: bool,
    /// 会发给哪个模型服务：名称（地址）
    pub to: String,
    /// 现在内容只留在本机或本地网络，换了会发到云端
    pub leaves_local: bool,
    /// 标识看到的这份，换的时候要带上
    pub digest: String,
}

/// 用一套配置再问，大约要花多少；没有单价时没有花费。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrialChoice {
    pub config: String,
    pub cost: Option<Cost>,
    /// 标识看到的这份配置和模型服务，发送时要带上
    pub digest: String,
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
    /// 问一遍会发出去大约多少词元
    pub tokens: u64,
    pub choices: Vec<TrialChoice>,
    pub original: Trial,
    /// 以前的试问，旧的在前
    pub trials: Vec<Trial>,
}

/// 正在进行的一次试问。
pub(crate) struct Running {
    request: i64,
    config: String,
    params: Option<ModelParams>,
    live: Arc<Live>,
    cancelled: Arc<AtomicBool>,
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}

/// 用户看到的内容的标识。
fn digest(v: Value) -> String {
    let hash = Sha256::digest(v.to_string().as_bytes());
    hash.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// 名称之外都一样。
fn same(a: &ModelConfig, b: &ModelConfig) -> bool {
    (&a.service, &a.model, &a.params) == (&b.service, &b.model, &b.params)
}

fn question<'a>(what: &'a str, a: &'a LlmAskArgs, timeout: Duration) -> Question<'a> {
    Question {
        dialog: None,
        what,
        source: None,
        instructions: &a.instructions,
        content: a.content.as_deref(),
        images: &[],
        untrusted: true,
        schema: a.schema.as_ref(),
        messages: a.messages.as_deref().unwrap_or_default(),
        // 和应用问的时候一样：格式不对会让它改一次
        fix: true,
        timeout,
    }
}

/// 一个用途现在用的，和有哪些可以用；用来算换过去会怎样。
struct Uses {
    /// `app:应用/用途`；应用已经没有这个用途时为空
    key: Option<String>,
    title: String,
    config: Option<String>,
    models: BTreeMap<String, Model>,
    services: BTreeMap<String, ModelService>,
}

impl Uses {
    fn adopt(&self, t: &Trial) -> Option<Adopt> {
        self.key.as_ref()?;
        let with = t.with.as_ref()?;
        if t.failed || t.format == Some(false) {
            return None;
        }
        let service = self.services.get(&with.service)?;
        let now = self.config.as_ref().and_then(|id| self.models.get(id));
        let from = now.and_then(|m| m.service.as_ref());
        let target = self.same(t.config.as_deref(), with);
        let then = Model {
            id: target.clone().unwrap_or_default(),
            config: with.clone(),
            service: Some(service.clone()),
        };
        Some(Adopt {
            current: now.is_some_and(|m| same(&m.config, with)),
            saves: target.is_none(),
            to: format!("{}（{}）", service.title, service.base_url),
            leaves_local: from.is_some_and(ModelService::is_local) && !service.is_local(),
            digest: digest(json!([self.key, now.map(Model::identity), then.identity()])),
        })
    }

    /// 和试过的一样的那套配置，先看当时用的那套。
    fn same(&self, id: Option<&str>, with: &ModelConfig) -> Option<String> {
        let first = id.and_then(|id| self.models.get_key_value(id));
        (first.into_iter().chain(&self.models))
            .find(|(_, m)| same(&m.config, with))
            .map(|(id, _)| id.clone())
    }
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
            failed: false,
            error: None,
            missing: request.erased().then(|| ERASED.into()),
            adopt: None,
        };
        // 记下“开始”才会发给模型：被拒绝的、参数不对的都没有
        let sent = steps.iter().any(|s| s.kind == RecordType::Start);
        if let Some(r) = reply {
            // 送审批的时间不算
            let from = (steps.iter()).rfind(|s| s.id < r.id && s.kind == RecordType::Start);
            original.ms = from.map_or(0, |s| (r.time - s.time).max(0) as u64);
            let b = &r.body["reply"];
            original.failed = !b["error"].is_null();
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
        let gone = self.is_gone(app, id)?;
        let next = match on {
            _ if gone => "那个应用已经卸载了",
            true => "记录开关开着：等它再运行一次，就能用新的那次来试",
            false => "打开“记录发给模型的完整内容”，等它再运行一次，就能用新的那次来试",
        };
        // 图片从来不存，打开记录开关也没有用
        let pictures = request.body["args"]["images"]
            .as_array()
            .map_or(0, Vec::len);
        let args = if request.erased() {
            Err(format!("{ERASED}，没有同样的输入可以再问。{next}"))
        } else if request.damaged.is_some() {
            Err("记录已损坏，读不出发给模型的内容".into())
        } else if request.body.get("bad_args").is_some() {
            Err("这个请求的参数不合格，没有发给模型".into())
        } else if reply.is_none() {
            Err("这次提问还没有结束，或中途断了，不能试问".into())
        } else if !sent {
            Err("这个请求被拒绝了或不合格，内容没有发给模型，不能用它试问".into())
        } else if pictures > 0 {
            Err(format!(
                "这次提问带了 {pictures} 张图片，账本里不存图片，没有同样的输入可以再问"
            ))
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
        let lost =
            request.erased() || !recorded || request.refs.keys().any(|k| k.starts_with("/args"));
        Ok(Asked {
            turn_on: args.is_err()
                && reply.is_some()
                && sent
                && lost
                && pictures == 0
                && !on
                && !gone,
            request,
            args,
            original,
        })
    }

    pub fn trial_info(&self, id: i64) -> CommandResult<TrialInfo> {
        let a = self.asked_request(id)?;
        let o = &a.original;
        // 格式不对时会问两遍，报告的是两遍的和，所以按要发的内容估计
        let tokens = match &a.args {
            Ok(x) => {
                let any = ModelConfig {
                    title: String::new(),
                    service: String::new(),
                    model: String::new(),
                    params: ModelParams::default(),
                };
                expected_input(&any, &question("", x, Duration::ZERO))
            }
            Err(_) => 0,
        };
        let mut choices = vec![];
        if a.args.is_ok() {
            for (config, m) in self.all_models()? {
                let (c, Some(s)) = (&m.config, &m.service) else {
                    continue;
                };
                let cost = s.prices.get(&c.model).and_then(|p| {
                    Some(Cost {
                        amount: sane_cost(p.of(tokens, o.output_tokens))?,
                        unit: s.unit.clone(),
                        estimated: true,
                        // 原来没有答成：不知道会写多少
                        partial: o.output_tokens == 0,
                    })
                });
                let digest = digest(m.identity());
                choices.push(TrialChoice {
                    config,
                    cost,
                    digest,
                });
            }
        }
        let mut trials = self.store.records(
            "request_id = ?1 AND type = 'trial' ORDER BY id DESC LIMIT ?2",
            [id, MAX_SHOWN as i64],
        )?;
        trials.reverse();
        let uses = self.uses_of(&a.request)?;
        Ok(TrialInfo {
            request: id,
            run: a.request.run_id.unwrap_or_default(),
            app: a.request.body["app_id"].as_str().unwrap_or_default().into(),
            what: a.request.body["args"]["use"].as_str().map(Into::into),
            turn_on: a.turn_on,
            tokens,
            choices,
            trials: trials.iter().map(|r| self.read_trial(r, &uses)).collect(),
            problem: a.args.err(),
            original: a.original,
        })
    }

    /// 那次提问的用途现在用哪套。
    fn uses_of(&self, request: &Record) -> CommandResult<Uses> {
        let b = &request.body;
        let app = b["app_id"].as_str().unwrap_or_default();
        // 卸载后重新装的，不算是那个用途
        let known = !self.is_gone(app, request.id)?;
        let key = (known.then_some(app).zip(b["args"]["use"].as_str()))
            .map(|(app, what)| format!("app:{app}/{what}"));
        let x = (self.models_info()?.uses.into_iter()).find(|x| Some(&x.key) == key.as_ref());
        Ok(Uses {
            key: x.as_ref().map(|x| x.key.clone()),
            title: x.as_ref().map_or(String::new(), |x| x.title.clone()),
            config: x.and_then(|x| x.config),
            models: self.all_models()?,
            services: self.model_services()?,
        })
    }

    fn read_trial(&self, r: &Record, uses: &Uses) -> Trial {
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
        let mut t = Trial {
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
            failed: !b["error"].is_null(),
            error,
            missing,
            adopt: None,
        };
        t.adopt = uses.adopt(&t);
        t
    }

    /// 用一套配置再问一次，等到答完。没有答成也是一个结果，写在 `error` 里。
    /// `params`：临时改的参数，不影响那套配置。
    pub fn run_trial(
        &self,
        request: i64,
        id: &str,
        params: Option<ModelParams>,
        digest: &str,
    ) -> CommandResult<Trial> {
        // 先登记：从这时起取消都有效，包括取模型列表的时候
        let running = Trying::start(self, request, id, params.clone())?;
        let stopped = || {
            if running.cancelled.load(Ordering::Relaxed) {
                return Some("你取消了这次试问".into());
            }
            match self.can_keep(request) {
                Ok(true) => self.closing_reason(),
                Ok(false) => Some("那次提问的内容已经删除".into()),
                Err(e) => Some(e.to_string()),
            }
        };
        let asked = self.asked_request(request)?;
        let args = (asked.args).map_err(|e| error(CommandErrorCode::NotReady, e))?;
        // 核对的、发送的、记下来的是同一份：期间改了设置也不会发到别处
        let mut model =
            (self.model(id)?).ok_or(error(CommandErrorCode::NotFound, "没有这套模型配置"))?;
        let service = (model.service.clone()).ok_or(error(
            CommandErrorCode::NotFound,
            "模型配置里的模型服务不在了",
        ))?;
        if self::digest(model.identity()) != digest {
            return Err(error(
                CommandErrorCode::Stale,
                "这套模型配置或模型服务刚才改过，没有发出去，请重新看过再发",
            ));
        }
        let changed = (params.as_ref()).is_some_and(|p| *p != model.config.params);
        if let Some(p) = params {
            model.config.params = p;
            let list = || self.models_to_check(&model.config.service, &service, &stopped);
            Self::check_params(&model.config, list)?;
        }
        let app = asked.request.body["app_id"].as_str().unwrap_or_default();
        let what = format!("trial:{app}/{}", args.r#use);
        let mut question = question(&what, &args, self.limits().model_call_time);
        question.source = Some(Source::Trial(request));
        let start = Instant::now();
        let live = Some(running.live.clone());
        let r = self.ask_model_live(&model, &question, &stopped, live);
        let mut body = json!({
            "config": id,
            "with": model.config,
            "changed": changed,
            "service": service.title,
            "ms": start.elapsed().as_millis() as u64,
        });
        match r {
            Ok(a) => {
                // 不含排队等上限的时间，才好比较
                body["ms"] = json!(a.ms);
                body["model"] = json!(a.model);
                body["input_tokens"] = json!(a.input_tokens);
                body["output_tokens"] = json!(a.output_tokens);
                body["cost"] = to_value(&a.cost);
                body["format"] = json!(a.json.as_ref().map(|_| true));
                body["text"] = json!(clip(&a.text, MAX_TEXT));
            }
            Err(f) => {
                body["model"] = json!(model.config.model);
                body["cost"] = to_value(&f.cost);
                body["format"] = json!(f.error.message.starts_with(BAD_FORMAT).then_some(false));
                body["error"] = json!({"code": f.error.code, "message": f.error.message});
            }
        }
        let now = self.now();
        let run = asked.request.run_id.unwrap_or_default();
        let saved = self.store.tx(|tx| {
            // 等的时候那条请求可能被删了：不能再写回内容
            if !kept(tx, request)? {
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
        Ok(self.read_trial(&r, &self.uses_of(&asked.request)?))
    }

    fn can_keep(&self, request: i64) -> DbResult<bool> {
        self.store.tx(|tx| kept(tx, request))
    }

    /// 那个用途以后就用试过的这一套。只有答成了、格式也对的能用。
    pub fn use_trial(&self, id: i64, digest: &str) -> CommandResult<TrialInfo> {
        // 同时点两次也只存一套
        let _one = self.adopting.lock().unwrap_or_else(|e| e.into_inner());
        let r = (self.store.record(id)?)
            .filter(|r| r.kind == RecordType::Trial)
            .ok_or(error(CommandErrorCode::NotFound, "没有这次试问"))?;
        let request = r.request_id.unwrap_or_default();
        let asked = (self.store.record(request)?)
            .ok_or(error(CommandErrorCode::NotFound, "没有这个请求"))?;
        let uses = self.uses_of(&asked)?;
        let t = self.read_trial(&r, &uses);
        if t.failed || t.format == Some(false) {
            let m = "这次试问没有答成，或回答不符合要求的格式，不能换用";
            return Err(error(CommandErrorCode::NotReady, m));
        }
        let (Some(adopt), Some(with), Some(key)) = (&t.adopt, &t.with, &uses.key) else {
            let m = "不能换用：内容已经删除，或那个用途、模型服务不在了";
            return Err(error(CommandErrorCode::NotReady, m));
        };
        if adopt.digest != digest {
            let m = "这个用途现在用的，或试过的那套，刚才改过，没有换，请重新看过再换";
            return Err(error(CommandErrorCode::Stale, m));
        }
        if !adopt.current {
            let config = ModelConfig {
                title: clip(&format!("{} · {}", with.title, uses.title), 56),
                ..with.clone()
            };
            self.use_tried(key, uses.same(t.config.as_deref(), with), config)?;
        }
        self.trial_info(request)
    }

    /// 这个请求正在进行的试问，各答到哪里了。
    pub fn trial_progress(&self, request: i64) -> Vec<TrialProgress> {
        let all = self.trials.lock().unwrap_or_else(|e| e.into_inner());
        (all.iter().filter(|t| t.request == request))
            .map(|t| TrialProgress {
                config: t.config.clone(),
                params: t.params.clone(),
                answer: t.live.progress(),
            })
            .collect()
    }

    /// 不再等这个请求的试问；已经发出去的，对方可能照样收费。返回停了几个。
    pub fn cancel_trials(&self, request: i64) -> usize {
        let all = self.trials.lock().unwrap_or_else(|e| e.into_inner());
        (all.iter().filter(|t| t.request == request))
            .filter(|t| !t.cancelled.swap(true, Ordering::Relaxed))
            .count()
    }
}

/// 那条请求还在，内容也没删。
fn kept(tx: &Transaction, request: i64) -> DbResult<bool> {
    let gone = has_field("records", "$.erased");
    tx.prepare_cached(&format!(
        "SELECT 1 FROM records WHERE id = ?1 AND NOT {gone}"
    ))?
    .exists([request])
}

/// 登记着一次试问，丢掉时注销。
struct Trying<'a> {
    core: &'a Core,
    cancelled: Arc<AtomicBool>,
    live: Arc<Live>,
}

impl<'a> Trying<'a> {
    fn start(
        core: &'a Core,
        request: i64,
        config: &str,
        params: Option<ModelParams>,
    ) -> CommandResult<Self> {
        let mut all = core.trials.lock().unwrap_or_else(|e| e.into_inner());
        if all.iter().filter(|t| t.request == request).count() >= MAX_AT_ONCE {
            let m = format!("同一次提问最多同时试 {MAX_AT_ONCE} 套，等一些答完再试");
            return Err(error(CommandErrorCode::NotReady, m));
        }
        let (cancelled, live) = (Arc::new(AtomicBool::new(false)), Arc::new(Live::default()));
        all.push(Running {
            request,
            config: config.into(),
            params,
            live: live.clone(),
            cancelled: cancelled.clone(),
        });
        Ok(Self {
            core,
            cancelled,
            live,
        })
    }
}

impl Drop for Trying<'_> {
    fn drop(&mut self) {
        let mut all = self.core.trials.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|t| !Arc::ptr_eq(&t.cancelled, &self.cancelled));
    }
}
