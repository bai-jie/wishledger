//! broker：一个请求的经过。找到负责者、取预演结果、送审、记账、转交。
//! 不懂具体资源，也不懂规则。

use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    agent::Session,
    approver::{ASK_USER, Answer, Asked, AskedBy, Basis, DecideRequest, Decision, Verdict},
    asking::{AskedInRun, Asking},
    bounds,
    builtin::{BuiltinActor, Cx, FileRead, Overlay},
    capability::{self, CapabilitySpec, Effect},
    core::{Core, LoadedApp},
    failure::{self, ASKER, WITHDRAWN},
    ledger::{NewRecord, RecordType, append},
    manifest::Provided,
    sandbox::{Budget, Host, MAX_LOG, MAX_LOG_LINE, Stopped, StoppedBy},
    text::clip,
    types::{ErrorCode, Message, Preview, Reply, RequestError, RequestResult, Resource},
    uninstall::is_cleared,
};

/// 计划里的一项：预演时得到允许、确认后要执行的请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanItem {
    pub app_id: String,
    /// 由哪些应用一层层请求出来的；执行时它们也要仍然允许
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub askers: Vec<AskedBy>,
    pub app_version: u32,
    pub actor_id: String,
    pub capability: String,
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub preview: Preview,
    pub undoable: bool,
}

/// 预演的收集器，一次预演（含它引起的其他应用的运行）共用。
#[derive(Default)]
pub struct Collector {
    pub items: Mutex<Vec<PlanItem>>,
    /// 预演中失败或被拒绝的请求
    pub problems: Mutex<Vec<String>>,
    pub overlay: Overlay,
    /// 计划里的改动，和写过的文件的内容，一共多少字节
    pub bytes: Mutex<usize>,
}

/// 一次进行中的运行。
pub struct Run {
    pub core: Arc<Core>,
    pub id: i64,
    pub chain: u64,
    pub depth: u32,
    pub app: Arc<LoadedApp>,
    pub preview: Option<Arc<Collector>>,
    pub budget: Arc<Budget>,
    pub requests: AtomicU32,
    /// 等模型用了多久
    pub model_ms: AtomicU64,
    /// 读到的文件内容有多少字节
    pub file_bytes: AtomicU64,
    /// 已发出的事件数
    pub events: AtomicU32,
    /// 开始时的 `Core::stops`；变了说明应用被停用过
    pub stops: u64,
    pub askers: Askers,
    /// 问用户的情况，和它请求别的应用引起的运行共用
    pub asked: Arc<AskedInRun>,
    pub logs: Mutex<String>,
    /// 由 agent 发出请求时有值
    pub session: Option<Arc<Session>>,
    /// 是一次界面操作
    pub action: bool,
}

/// 请求出这次运行的一个应用。它停用或卸载了，这次运行也就不用做了。
#[derive(Clone)]
pub struct Asker {
    pub by: AskedBy,
    /// 它那次运行开始时的 `Core::stops`
    pub stops: u64,
}

/// 一层层请求出这次运行的应用，最先的在前。
pub type Askers = Vec<Asker>;

/// 谁来处理。
enum Handler<'a> {
    Builtin(&'static CapabilitySpec, &'a dyn BuiltinActor),
    App(Arc<LoadedApp>, Provided),
}

pub fn internal(e: impl std::fmt::Display) -> RequestError {
    RequestError::failed(format!("账本出错：{e}"))
}

impl Host for Run {
    fn request(&self, capability: &str, args: Value, reason: Option<String>) -> Reply {
        let n = self.requests.fetch_add(1, Ordering::Relaxed);
        if n >= self.core.limits().requests {
            let r = format!("请求超过 {} 个，已中止", self.core.limits().requests);
            self.budget.abort(StoppedBy::Limit, &r);
            return Reply::Error(RequestError::new(ErrorCode::LimitExceeded, r));
        }
        if capability == "event.emit" {
            let max = self.core.limits().events;
            if self.events.fetch_add(1, Ordering::Relaxed) >= max {
                let r = format!("发出的事件超过 {max} 个，已中止");
                self.budget.abort(StoppedBy::Limit, &r);
                return Reply::Error(RequestError::new(ErrorCode::LimitExceeded, r));
            }
        }
        self.core.request(self, capability, args, reason).into()
    }

    fn log(&self, line: &str) {
        let mut l = self.logs.lock().unwrap();
        if l.len() < MAX_LOG {
            l.extend(line.chars().take(MAX_LOG_LINE));
            l.push('\n');
        }
    }

    fn cancelled(&self) -> Option<Stopped> {
        if self.core.stops(self.app.id()) != self.stops {
            return Some(Stopped::new(StoppedBy::Disabled, "应用已停用，运行中止"));
        }
        (self.core.asker_stopped(&self.askers))
            .map(|why| Stopped::new(StoppedBy::Disabled, format!("{why}，运行中止")))
    }
}

/// 执行一个已经写好 request 记录的请求所需的信息。
struct Step<'a> {
    run_id: i64,
    request_id: i64,
    depth: u32,
    app: &'a LoadedApp,
    capability: &'a str,
    args: &'a Value,
    reason: Option<&'a str>,
    session: Option<&'a Session>,
    action: bool,
    /// 不要求应用已启用
    any_state: bool,
    /// 开始时的 `Core::stops`
    stops: u64,
    askers: &'a [Asker],
    /// 这次运行里问用户的情况；agent 没有，它的会话可以很长
    asked: Option<&'a AskedInRun>,
    /// 还能等模型多久
    model_time: Duration,
    /// 这次运行读到的文件内容有多少字节
    file_bytes: &'a AtomicU64,
    /// 得到允许时，哪些规则要求过询问；还没有决定时为空
    asked_by: OnceLock<BTreeSet<i64>>,
    /// 应用读了哪个文件，`fs.read`、`fs.read_raw` 执行后才有
    read: OnceLock<FileRead>,
}

/// 规则要求询问时怎么办。
#[derive(Clone, Copy, PartialEq)]
enum Asks {
    /// 真的询问
    Ask,
    /// 只是预演，不会执行：不打扰用户
    Later,
    /// 用户刚确认了包含它的计划，就是答复
    Confirmed,
}

impl Core {
    fn request(
        &self,
        run: &Run,
        capability: &str,
        args: Value,
        reason: Option<String>,
    ) -> RequestResult {
        let limit = self.limits().message_bytes;
        let too_much = |m: String| RequestError::new(ErrorCode::LimitExceeded, m);
        if capability.len() > 200 || args.to_string().len() > limit {
            return Err(too_much(format!("请求超过 {} KB", limit / 1024)));
        }
        bounds::check_value(&args).map_err(too_much)?;
        let most = match run.session {
            Some(_) => self.limits().agent_bytes,
            None => self.limits().run_bytes,
        };
        if self
            .store
            .run_bytes(run.id)
            .map_err(|e| self.stop(run, e))?
            > most
        {
            let r = format!("写进账本的内容超过 {} MB，已中止", most >> 20);
            run.budget.abort(StoppedBy::Limit, &r);
            return Err(too_much(r));
        }
        // 先看格式：不合格的反正不会执行，只记摘要
        let handler = self.find_handler(capability).and_then(|h| {
            match &h {
                Handler::Builtin(..) => capability::check_request(capability, &args),
                Handler::App(_, p) => check(&p.request, &args, "请求的参数"),
            }
            .map(|_| h)
        });
        let reason = reason.map(|r| clip(&r, 500));
        let mut body = json!({
            "app_id": run.app.id(),
            "app_version": run.app.config.version,
            "actor_id": run.app.actor_id(),
            "capability": capability,
        });
        match &handler {
            Ok(_) => {
                body["args"] = args.clone();
                if capability == "llm.ask" {
                    let on = self.records_input(Some(run.app.id())).map_err(internal)?;
                    if on {
                        body["input_recorded"] = json!(true);
                    } else {
                        capability::shorten_args_for_ledger(capability, &mut body["args"]);
                    }
                }
            }
            Err(_) => body["bad_args"] = json!(clip(&args.to_string(), 500)),
        }
        if let Some(r) = &reason {
            body["reason"] = json!(r);
        }
        if run.preview.is_some() {
            body["preview"] = json!(true);
        }
        let apart: &[&str] = match body["input_recorded"] == true {
            true => &["/args/instructions", "/args/content"],
            false => &[],
        };
        let request_id = self
            .append(
                NewRecord::new(RecordType::Request, body)
                    .run(run.id)
                    .parent(run.id)
                    .apart(apart),
            )
            .map_err(|e| self.stop(run, e))?;
        let step = Step {
            run_id: run.id,
            request_id,
            depth: run.depth,
            app: &run.app,
            capability,
            args: &args,
            reason: reason.as_deref(),
            session: run.session.as_deref(),
            action: run.action,
            any_state: run.preview.is_some(),
            stops: run.stops,
            askers: &run.askers,
            asked: run.session.is_none().then_some(&*run.asked),
            model_time: (self.limits().model_run_time)
                .saturating_sub(Duration::from_millis(run.model_ms.load(Ordering::Relaxed))),
            file_bytes: &run.file_bytes,
            asked_by: OnceLock::new(),
            read: OnceLock::new(),
        };
        let result = match handler {
            Ok(h) => self.process(run, &step, h),
            Err(e) => self.finish(&step, Err(e), None),
        };
        if let (Some(c), Err(e)) = (&run.preview, &result) {
            let line = format!("{capability}：{}", e.message);
            c.problems.lock().unwrap().push(line);
        }
        result
    }

    /// 账本写不进去：不能继续运行。
    fn stop(&self, run: &Run, e: rusqlite::Error) -> RequestError {
        let reason = format!("账本出错，已中止：{e}");
        run.budget.abort(StoppedBy::System, reason);
        internal(e)
    }

    fn process(&self, run: &Run, step: &Step, handler: Handler) -> RequestResult {
        let collector = run.preview.as_deref();
        let preview = self.preview(step, &handler, collector);
        let waiting = Instant::now();
        let only_preview = collector.is_some()
            && matches!(&handler, Handler::Builtin(s, _) if s.effect == Effect::Mutating);
        let asks = if only_preview { Asks::Later } else { Asks::Ask };
        let decision = self.decide(step, &preview, asks);
        run.budget.add_wait(waiting.elapsed());
        if let Err(e) = decision.and_then(|_| {
            // 运行中被停用：不再允许新的操作
            match self.stopped(step) {
                Some(why) => Err(RequestError::new(ErrorCode::Denied, why)),
                None => Ok(()),
            }
        }) {
            return self.finish(step, Err(e), None);
        }
        if let Reply::Error(e) = preview.outcome {
            return self.finish(step, Err(e), None);
        }
        if let (Some(c), Handler::Builtin(spec, actor)) = (collector, &handler)
            && spec.effect == Effect::Mutating
        {
            let (approve, record) = (|_: String, _: Vec<Resource>| Ok(()), |_: &Value| Ok(()));
            let cx = self.cx(step, collector, &approve, &record, &|| None);
            let kept = actor.planned(&cx, step.capability, step.args, &preview);
            let most = self.limits().run_bytes;
            let mut bytes = c.bytes.lock().unwrap();
            *bytes += kept + preview.detail.len();
            if *bytes as u64 > most {
                let r = format!("预演里要写的内容和改动超过 {} MB，已中止", most >> 20);
                run.budget.abort(StoppedBy::Limit, &r);
                return self.finish(
                    step,
                    Err(RequestError::new(ErrorCode::LimitExceeded, r)),
                    None,
                );
            }
            drop(bytes);
            let reply = preview.outcome.clone().into_result();
            // 执行时重新预演，不用它；里面有旧内容，不存进计划
            let preview = Preview {
                data: Value::Null,
                ..preview
            };
            c.items.lock().unwrap().push(PlanItem {
                app_id: step.app.id().into(),
                askers: step.askers.iter().map(|a| a.by.clone()).collect(),
                app_version: step.app.config.version,
                actor_id: step.app.actor_id(),
                capability: step.capability.into(),
                args: step.args.clone(),
                reason: step.reason.map(str::to_string),
                preview,
                undoable: spec.undoable,
            });
            self.record_reply(step, &reply, json!({"preview": true}), None)?;
            return reply;
        }
        match handler {
            Handler::Builtin(_, actor) => {
                let start = Instant::now();
                let r = self.execute(step, actor, &preview, collector);
                if step.capability == "llm.ask" {
                    let ms = start.elapsed();
                    run.budget.add_wait(ms);
                    run.model_ms
                        .fetch_add(ms.as_millis() as u64, Ordering::Relaxed);
                }
                r
            }
            Handler::App(app, provided) => {
                self.start(step, &preview)?;
                let result = self.call_app(run, step, app, &provided, &preview);
                self.finish(step, result, Some(&preview))
            }
        }
    }

    fn find_handler(&self, name: &str) -> RequestResult<Handler<'_>> {
        if let Some(spec) = capability::find(name)
            && let Some(actor) = self.builtin(spec.actor)
        {
            return Ok(Handler::Builtin(spec, actor));
        }
        if let Some((app, p)) = self.provider(name).map_err(internal)? {
            return Ok(Handler::App(app, p));
        }
        Err(RequestError::new(
            ErrorCode::Unavailable,
            format!("没有启用中的应用实现 {name}"),
        ))
    }

    fn preview(&self, step: &Step, handler: &Handler, c: Option<&Collector>) -> Preview {
        match handler {
            Handler::Builtin(_, actor) => {
                let approve = |_, _| Ok(());
                let record = |_: &Value| Ok(());
                let cx = self.cx(step, c, &approve, &record, &|| None);
                actor.preview(&cx, step.capability, step.args)
            }
            Handler::App(app, p) => Preview::ok(
                format!(
                    "请求 {} {}：{}",
                    app.manifest.name, step.capability, p.description
                ),
                step.capability,
                Value::Null,
            ),
        }
    }

    fn cx<'a>(
        &'a self,
        step: &'a Step,
        c: Option<&'a Collector>,
        approve: &'a dyn Fn(String, Vec<Resource>) -> RequestResult<()>,
        record_data: &'a dyn Fn(&Value) -> RequestResult<()>,
        cancelled: &'a dyn Fn() -> Option<String>,
    ) -> Cx<'a> {
        Cx {
            core: self,
            app_id: step.app.id(),
            app: Some(step.app),
            request_id: step.request_id,
            depth: step.depth,
            overlay: c.map(|c| &c.overlay),
            approve,
            cancelled,
            model_time: step.model_time,
            file_bytes: step.file_bytes,
            read: &step.read,
            session: step.session,
            record_data,
        }
    }

    fn question(&self, step: &Step, preview: &Preview) -> DecideRequest {
        DecideRequest {
            request_id: step.request_id,
            app_id: step.app.id().into(),
            app_version: step.app.config.version,
            actor_id: step.app.actor_id(),
            capability: step.capability.into(),
            args: step.args.clone(),
            preview: preview.clone(),
            permissions: step.app.permissions.clone(),
            task: step.session.map(|s| s.task.clone()),
            ask_by_default: step.capability == "cmd.run"
                && step.session.is_some_and(|s| !s.allow_commands),
            workdir: step.session.map(|s| s.workdir.clone()),
            items: (step.app.manifest).items(&step.app.config.settings),
            askers: step.askers.iter().map(|a| a.by.clone()).collect(),
        }
    }

    /// 已经允许、还没做完的请求，现在是不是不允许了，或多了一条要问的规则。查不了也算不允许。
    fn withdrawn(&self, step: &Step, preview: &Preview) -> Option<String> {
        let now = self.approver().check(&self.question(step, preview));
        match now {
            Ok(Verdict::Final(d)) if !d.allowed => {
                Some(format!("没有得到允许：{}，{WITHDRAWN}", step.capability))
            }
            // 问过、批准了的不用再问；后来才要求问的，这一次没有问过
            Ok(Verdict::Ask(now))
                if step
                    .asked_by
                    .get()
                    .is_none_or(|old| !now.rules.is_subset(old)) =>
            {
                Some(format!("没有得到允许：{}，{WITHDRAWN}", step.capability))
            }
            Ok(_) => None,
            Err(e) => Some(internal(e).message),
        }
    }

    /// 送审并记账。得到“拒绝”时返回错误；给应用的说明里不含实际路径。
    fn decide(&self, step: &Step, preview: &Preview, asks: Asks) -> RequestResult<()> {
        let q = self.question(step, preview);
        let mut pointless = false;
        let mut rules = BTreeSet::new();
        let decision = match self.approver().check(&q).map_err(internal)? {
            Verdict::Final(d) => d,
            Verdict::Ask(need) => {
                rules.clone_from(&need.rules);
                match asks {
                    // 现在执行一定会失败，不用为它打扰用户；失败原因由 broker 返回
                    _ if matches!(preview.outcome, Reply::Error(_)) => {
                        pointless = true;
                        Decision {
                            allowed: false,
                            basis: Basis {
                                text: format!(
                                    "{}（现在执行一定会失败，没有询问）",
                                    need.basis.text
                                ),
                                ..need.basis
                            },
                            asked: vec![],
                        }
                    }
                    Asks::Later => Decision {
                        allowed: true,
                        basis: Basis {
                            text: format!("{}（只预演，没有询问）", need.basis.text),
                            ..need.basis
                        },
                        asked: vec![],
                    },
                    Asks::Confirmed => Decision {
                        allowed: true,
                        basis: need.basis,
                        asked: vec![Asked {
                            capability: ASK_USER.into(),
                            answer: Answer::Allow,
                            reason: "用户确认了计划".into(),
                            model: None,
                        }],
                    },
                    Asks::Ask => {
                        let cancelled = || self.stopped(step);
                        let a = Asking {
                            run_id: step.run_id,
                            request_id: step.request_id,
                            reason: step.reason,
                            askers: step.askers,
                            in_run: step.asked,
                            cancelled: &cancelled,
                        };
                        let (d, now) = self.ask(&a, &q, need)?;
                        rules = now;
                        d
                    }
                }
            }
        };
        self.record_decision(step.run_id, step.request_id, &decision, preview)?;
        if decision.allowed {
            // 执行中遇到新的资源时还会再查，那时的不算
            step.asked_by.get_or_init(|| rules);
            Ok(())
        } else {
            if let (true, Reply::Error(e)) = (pointless, &preview.outcome) {
                return Err(e.clone());
            }
            // 用户拒绝时写的话要让 agent 看到
            let why = match decision.asked.last() {
                Some(a) if !failure::allowed(a) => a.reason.clone(),
                _ => decision.basis.shown(),
            };
            let why = match (step.session, why) {
                (Some(_), w) if !w.is_empty() => format!("（{w}）"),
                _ => String::new(),
            };
            Err(RequestError::new(
                ErrorCode::Denied,
                format!("没有得到允许：{}{why}", step.capability),
            ))
        }
    }

    /// 请求出这次运行的应用里，有没有停用或卸载了的。
    fn asker_stopped(&self, askers: &[Asker]) -> Option<String> {
        (askers.iter())
            .find(|a| self.stops(&a.by.app_id) != a.stops)
            .map(|a| format!("{ASKER}{} 已停用", a.by.app_id))
    }

    /// 请求方已经停用或结束：不再允许新的操作，也不必再等答复。
    fn stopped(&self, step: &Step) -> Option<String> {
        if let Some(why) = self.asker_stopped(step.askers) {
            return Some(why);
        }
        match step.session {
            Some(s) => s.ended().then(|| "agent 会话已结束".into()),
            None if self.stops(step.app.id()) != step.stops => Some("应用已停用".into()),
            // 预演的版本可能还没启用；执行计划由用户发起
            None if step.any_state || self.is_enabled(step.app.id()) => None,
            None => Some("应用已停用".into()),
        }
    }

    pub(crate) fn record_decision(
        &self,
        run_id: i64,
        request_id: i64,
        d: &Decision,
        p: &Preview,
    ) -> RequestResult<()> {
        let mut body = capability::to_value(d);
        body["summary"] = json!(p.summary);
        body["resources"] = json!(p.resources);
        self.append(
            NewRecord::new(RecordType::Decision, body)
                .run(run_id)
                .request(request_id),
        )
        .map(|_| ())
        .map_err(internal)
    }

    fn start(&self, step: &Step, preview: &Preview) -> RequestResult<()> {
        self.record_start(step.run_id, step.request_id, step.capability, preview)
    }

    /// “开始”落盘后才能执行。
    pub(crate) fn record_start(
        &self,
        run_id: i64,
        request_id: i64,
        capability: &str,
        preview: &Preview,
    ) -> RequestResult<()> {
        let body = json!({"capability": capability, "data": preview.data});
        self.append(
            NewRecord::new(RecordType::Start, body)
                .run(run_id)
                .request(request_id),
        )
        .map_err(internal)?;
        self.fault_point("after_start");
        Ok(())
    }

    fn execute(
        &self,
        step: &Step,
        actor: &dyn BuiltinActor,
        preview: &Preview,
        c: Option<&Collector>,
    ) -> RequestResult {
        self.start(step, preview)?;
        let approve = |summary: String, resources: Vec<Resource>| {
            let p = Preview::ok(summary, "", Value::Null).resources(resources);
            self.decide(step, &p, Asks::Ask)
        };
        let record = |data: &Value| {
            let p = Preview {
                data: data.clone(),
                ..preview.clone()
            };
            self.record_start(step.run_id, step.request_id, step.capability, &p)
        };
        // 问模型要排队、重试，可能等很久：其间收紧了就不再发
        let cancelled = || {
            let slow = step.capability == "llm.ask";
            self.stopped(step)
                .or_else(|| slow.then(|| self.withdrawn(step, preview))?)
        };
        let result = actor
            .execute(
                &self.cx(step, c, &approve, &record, &cancelled),
                step.capability,
                step.args,
                preview,
            )
            .and_then(|r| {
                capability::check_reply(step.capability, &r)?;
                Ok(r)
            });
        self.fault_point("after_execute");
        self.finish(step, result, Some(preview))
    }

    fn call_app(
        &self,
        run: &Run,
        step: &Step,
        app: Arc<LoadedApp>,
        provided: &Provided,
        preview: &Preview,
    ) -> RequestResult {
        let message = Message::Request {
            capability: step.capability.into(),
            args: step.args.clone(),
            from: run.app.id().into(),
        };
        let withdrawn = || self.withdrawn(step, preview);
        let reply = self.run_for_request(run, app, message, step.request_id, &withdrawn)?;
        check(&provided.reply, &reply, "回复")?;
        if reply.to_string().len() > self.limits().message_bytes {
            return Err(RequestError::new(ErrorCode::LimitExceeded, "回复太大"));
        }
        Ok(reply)
    }

    /// 记下回复并返回它。`done`：执行过的操作的预演结果。
    fn finish(&self, step: &Step, r: RequestResult, done: Option<&Preview>) -> RequestResult {
        self.record_reply(step, &r, json!({}), done)?;
        r
    }

    fn record_reply(
        &self,
        step: &Step,
        r: &RequestResult,
        mut body: Value,
        done: Option<&Preview>,
    ) -> RequestResult<()> {
        body["reply"] = capability::to_value(&Reply::from(r.clone()));
        // 给用户看的比较；应用拿到的回复里没有
        if capability::SAVES.contains(&step.capability)
            && let (Ok(_), Some(p)) = (r, done)
        {
            body["reply"]["ok"]["diff"] = p.data["diff"].clone();
        }
        let read = step.read.get();
        capability::shorten_for_ledger(step.capability, step.action, &mut body["reply"], read);
        let now = self.now();
        self.store
            .tx(|tx| {
                append(
                    tx,
                    now,
                    NewRecord::new(RecordType::Reply, body)
                        .run(step.run_id)
                        .request(step.request_id),
                )?;
                if let (Ok(_), Some(p)) = (r, done)
                    && !p.behavior.is_empty()
                {
                    tx.execute(
                        "INSERT OR IGNORE INTO seen_behaviors(app, behavior, run_id) VALUES(?1, ?2, ?3)",
                        rusqlite::params![step.app.id(), p.behavior, step.run_id],
                    )?;
                }
                Ok(())
            })
            .map_err(internal)
    }

    /// 执行计划里的一项：先比对现状，再送审、执行。`preview_run`：预演的那次运行。
    pub(crate) fn execute_item(
        &self,
        (run_id, preview_run): (i64, i64),
        app: &LoadedApp,
        item: &PlanItem,
        stops: u64,
        askers: &[Asker],
    ) -> RequestResult {
        let mut body = json!({
            "app_id": item.app_id,
            "app_version": item.app_version,
            "actor_id": item.actor_id,
            "capability": item.capability,
            "args": item.args,
        });
        if let Some(r) = &item.reason {
            body["reason"] = json!(r);
        }
        let request_id = self
            .append(
                NewRecord::new(RecordType::Request, body)
                    .run(run_id)
                    .parent(run_id),
            )
            .map_err(internal)?;
        let step = Step {
            run_id,
            request_id,
            depth: 0,
            app,
            capability: &item.capability,
            args: &item.args,
            reason: item.reason.as_deref(),
            session: None,
            action: false,
            any_state: true,
            stops,
            askers,
            asked: None,
            model_time: Duration::ZERO,
            file_bytes: &AtomicU64::new(0),
            asked_by: OnceLock::new(),
            read: OnceLock::new(),
        };
        // 记下请求之后再看：在这之后才清除的，写数据时会发现
        let gone = self.store.tx(|tx| is_cleared(tx, app.id(), preview_run));
        if gone.map_err(internal)? {
            let m = format!("预演之后，应用 {} 卸载过或清除了数据，已跳过", app.id());
            let e = RequestError::new(ErrorCode::Changed, m);
            return self.finish(&step, Err(e), None);
        }
        let handler = match self.find_handler(&item.capability) {
            Ok(h) => h,
            Err(e) => return self.finish(&step, Err(e), None),
        };
        let Handler::Builtin(_, actor) = handler else {
            let e = RequestError::failed("计划里只能有内置 actor 的操作");
            return self.finish(&step, Err(e), None);
        };
        let now = self.preview(&step, &handler, None);
        if let Err(e) = self.decide(&step, &now, Asks::Confirmed) {
            return self.finish(&step, Err(e), None);
        }
        if let Reply::Error(e) = now.outcome {
            return self.finish(&step, Err(e), None);
        }
        if now.check != item.preview.check {
            let e = RequestError::new(ErrorCode::Changed, "和预演时不一样了，已跳过");
            return self.finish(&step, Err(e), None);
        }
        self.execute(&step, actor, &now, None)
    }
}

fn check(schema: &Value, value: &Value, what: &str) -> RequestResult<()> {
    let v = jsonschema::validator_for(schema).map_err(RequestError::failed)?;
    capability::check_schema(&v, value, what)
}
