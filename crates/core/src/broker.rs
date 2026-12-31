//! broker：一个请求的经过。找到负责者、取预演结果、送审、记账、转交。
//! 不懂具体资源，也不懂规则。

use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    agent::Session,
    approver::{
        ASK_USER, Answer, Asked, AskedBy, Basis, BasisKind, DecideRequest, Decision,
        RequestedContract, ToAsk, Verdict,
    },
    asking::{AskedInRun, Asking},
    bounds,
    builtin::{BuiltinActor, Cx, FileRead, Overlay},
    capability::{self, CapabilitySpec, Effect, LLM, NetSendArgs, ScopeKind},
    contract_file::{Agreed, is_versioned},
    contract_value::{RawFiles, for_ledger},
    core::{Core, LoadedApp},
    failure::{self, ASKER, HALTED, NOT_IN_MANIFEST, WITHDRAWN},
    filling::can_fill,
    handed::Handed,
    ledger::{DbResult, NewRecord, RecordType, append},
    manifest::ItemNow,
    optional::{self, Closed, Group, NOT_GIVEN, Why},
    progress::{Chat, FileWork},
    runs::ForRequest,
    sandbox::{Budget, Host, MAX_LOG, MAX_LOG_LINE, Stop, Stopped, StoppedBy},
    sends::{self, Sending},
    text::clip,
    timeline,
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
    /// 等别的应用用了多久：等它们做完手头的事，和做这里请求的事；后者不含等用户和模型的
    pub app_ms: AtomicU64,
    /// 等用户和模型用了多久，含经别的应用的
    pub idle_ms: AtomicU64,
    /// 读到的文件内容有多少字节
    pub file_bytes: AtomicU64,
    /// 原样读过的文件、看过的图片，待批准时用来认出交出的是哪一个
    pub raw_files: Mutex<RawFiles>,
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
    /// 对文件做了多少。里面的 `halted` 是用户点了停止（对话、复制）：之后只能读写自己的数据、看时间
    pub files: Arc<FileWork>,
    /// 停止时模型一个字都没有写：应用没有什么可接着做的
    pub unanswered: AtomicBool,
}

/// 请求出这次运行的一个应用。它停用或卸载了，这次运行也就不用做了。
#[derive(Clone)]
pub struct Asker {
    pub by: AskedBy,
    /// 它交出来的参数；执行计划时没有
    pub args: Arc<Value>,
    /// 它那次运行开始时的 `Core::stops`
    pub stops: u64,
}

/// 一层层请求出这次运行的应用，最先的在前。
pub type Askers = Vec<Asker>;

/// 谁来处理。
enum Handler<'a> {
    Builtin(&'static CapabilitySpec, &'a dyn BuiltinActor),
    /// 实现这份约定的应用
    App(Arc<LoadedApp>, Arc<Agreed>),
}

pub fn internal(e: impl std::fmt::Display) -> RequestError {
    RequestError::failed(format!("账本出错：{e}"))
}

impl Run {
    /// 等了用户或模型：不算它自己的时间。
    pub fn idle(&self, d: Duration) {
        self.budget.add_wait(d);
        (self.idle_ms).fetch_add(d.as_millis() as u64, Ordering::Relaxed);
    }

    /// 等了别的应用：也不算它自己的时间，另有上限。
    pub fn waited_for_app(&self, d: Duration) {
        self.budget.add_wait(d);
        (self.app_ms).fetch_add(d.as_millis() as u64, Ordering::Relaxed);
    }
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
        if self.unanswered.load(Ordering::Relaxed) {
            return Some(Stopped::new(StoppedBy::User, "你停止了"));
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
    /// 由哪个应用实现；内置的没有
    to: Option<&'a LoadedApp>,
    args: &'a Value,
    reason: Option<&'a str>,
    session: Option<&'a Session>,
    action: bool,
    files: &'a Arc<FileWork>,
    chat: Option<&'a Chat>,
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
    /// 这次运行里原样读过的文件、看过的图片；计划执行时没有
    raw_files: Option<&'a Mutex<RawFiles>>,
    /// 得到允许时，哪些规则要求过询问；还没有决定时为空
    asked_by: OnceLock<BTreeSet<i64>>,
    /// 往网站提交时：是哪件事，以前提交过没有
    sending: OnceLock<Sending>,
    /// 往网站提交、没有问过用户就允许了
    auto_send: OnceLock<()>,
    /// 因为用到时才要的权限没有给，没有做：原因
    lacked: OnceLock<String>,
    /// 应用读了哪个文件，`fs.read`、`fs.read_raw`、`fs.read_image` 执行后才有
    read: OnceLock<FileRead>,
}

/// 规则要求询问时怎么办。
#[derive(Clone, Copy, PartialEq)]
enum Asks {
    /// 真的询问
    Ask,
    /// 只是预演，不会执行：不打扰用户
    Later,
    /// 以前往网站提交过，这次不会再提交
    Already,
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
        let contract = run.app.contracts.get(capability);
        let handler = self.find_handler(&run.app, capability).and_then(|h| {
            match &h {
                Handler::Builtin(..) => capability::check_request(capability, &args),
                Handler::App(_, c) => check(&c.file.request, &args, "请求的参数"),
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
                body["args"] = match contract {
                    Some(c) => for_ledger(c, false, &args),
                    None => args.clone(),
                };
                capability::hide_pictures(capability, &mut body["args"], false);
                if capability == "llm.ask" {
                    let on = self.records_input(Some(run.app.id())).map_err(internal)?;
                    if on {
                        body["input_recorded"] = json!(true);
                    } else {
                        capability::shorten_args_for_ledger(capability, &mut body["args"]);
                    }
                }
            }
            Err(_) => {
                // 有不记账的字段时，格式不对也只记大小和校验和
                let mut args = contract.map_or(args.clone(), |c| for_ledger(c, false, &args));
                capability::hide_pictures(capability, &mut args, true);
                body["bad_args"] = match args {
                    Value::String(s) => json!(clip(&s, 500)),
                    v => json!(clip(&v.to_string(), 500)),
                };
            }
        }
        if let Some(c) = contract {
            body["contract"] = json!({"title": c.file.title, "sha256": c.sha256, "ours": c.ours});
        }
        if let Ok(Handler::App(to, _)) = &handler {
            body["provider"] = json!({"id": to.id(), "name": to.manifest.name});
        }
        if let Some(r) = &reason {
            body["reason"] = json!(r);
        }
        if run.preview.is_some() {
            body["preview"] = json!(true);
        }
        let apart: &[&str] = match body["input_recorded"] == true {
            true => &["/args/instructions", "/args/content", "/args/messages"],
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
        let chat = match (&handler, args["messages"].is_array()) {
            (Ok(_), true) if capability == LLM && run.action => {
                let what = args["use"].as_str().unwrap_or_default();
                let m = self.model_for_app(run.app.id(), what).ok().flatten();
                let title = m.map_or(String::new(), |m| m.config.title);
                let halted = run.files.halted.clone();
                Some((self.progress).chatting(run.app.id(), request_id, title, halted))
            }
            _ => None,
        };
        let step = Step {
            run_id: run.id,
            request_id,
            depth: run.depth,
            app: &run.app,
            capability,
            to: match &handler {
                Ok(Handler::App(to, _)) => Some(to),
                _ => None,
            },
            args: &args,
            reason: reason.as_deref(),
            session: run.session.as_deref(),
            action: run.action,
            files: &run.files,
            chat: chat.as_ref().map(|c| &*c.chat),
            any_state: run.preview.is_some(),
            stops: run.stops,
            askers: &run.askers,
            asked: run.session.is_none().then_some(&*run.asked),
            model_time: (self.limits().model_run_time)
                .saturating_sub(Duration::from_millis(run.model_ms.load(Ordering::Relaxed))),
            file_bytes: &run.file_bytes,
            raw_files: Some(&run.raw_files),
            asked_by: OnceLock::new(),
            sending: OnceLock::new(),
            auto_send: OnceLock::new(),
            lacked: OnceLock::new(),
            read: OnceLock::new(),
        };
        let result = match &handler {
            Ok(h) => self.process(run, &step, h),
            Err(e) => {
                let waiting = Instant::now();
                let r = self.cannot_start(&step, e);
                run.idle(waiting.elapsed());
                r
            }
        };
        if chat.as_ref().is_some_and(|c| c.chat.halted()) && result.is_err() {
            run.unanswered.store(true, Ordering::Relaxed);
        }
        if let (Some(c), Err(e)) = (&run.preview, &result)
            && !timeline::no_folder(capability, e.code)
        {
            let line = match step.lacked.get() {
                Some(why) => format!("{why}；预演时没有给，所以没做"),
                None => format!("{capability}：{}", e.message),
            };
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

    fn process(&self, run: &Run, step: &Step, handler: &Handler) -> RequestResult {
        let collector = run.preview.as_deref();
        if let Some(a) = sending_args(step)
            && let Err(e) = (self.sending(step.app, &a, &run.asked.sends, step.askers))
                .map(|s| step.sending.get_or_init(|| s))
        {
            return self.finish(step, Err(e), None);
        }
        let preview = self.preview(step, handler, collector);
        let already = sends::already(&preview.data);
        let waiting = Instant::now();
        let only_preview = collector.is_some()
            && matches!(handler, Handler::Builtin(s, _) if s.effect == Effect::Mutating);
        let asks = match only_preview {
            _ if already => Asks::Already,
            true => Asks::Later,
            false => Asks::Ask,
        };
        let decision = self.decide(step, &preview, asks);
        run.idle(waiting.elapsed());
        if let Err(e) = decision.and_then(|_| {
            // 运行中被停用：不再允许新的操作
            match self.stopped(step) {
                Some(why) => Err(RequestError::new(ErrorCode::Denied, why)),
                None => Ok(()),
            }
        }) {
            return self.finish(step, Err(e), None);
        }
        if let Some(c) = step.chat {
            c.allow();
        }
        if let Reply::Error(e) = preview.outcome {
            return self.finish(step, Err(e), None);
        }
        if already {
            return self.finish(step, preview.outcome.into_result(), None);
        }
        if let (Some(c), Handler::Builtin(spec, actor)) = (collector, handler)
            && spec.effect == Effect::Mutating
        {
            let (approve, record) = (|_: Preview| Ok(()), |_: &Value| Ok(()));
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
                let r = self.execute(step, *actor, &preview, collector);
                let ms = start.elapsed();
                if step.capability == capability::LLM {
                    run.model_ms
                        .fetch_add(ms.as_millis() as u64, Ordering::Relaxed);
                }
                // 复制多久由文件大小和磁盘决定，另有总量的上限，用户能停
                if [&[capability::LLM], capability::LONG]
                    .concat()
                    .contains(&step.capability)
                {
                    run.idle(ms);
                }
                if let (
                    Ok(got),
                    Some(read),
                    Some(Resource::Path(at) | Resource::Picked(at) | Resource::Mailbox(at)),
                ) = (&r, step.read.get(), preview.resources.first())
                {
                    let known = match (step.capability, &read.shrunk) {
                        (capability::RAW_CONTENT, _) => Some((read.sha256.clone(), at.clone())),
                        (capability::MAIL_ATTACHMENT, _) => {
                            let name = got["name"].as_str().unwrap_or_default();
                            let what = format!("邮件附件“{name}”");
                            Some((read.sha256.clone(), what))
                        }
                        (_, Some(sum)) => {
                            let page = step.args["page"].as_u64();
                            let page = page.map_or(String::new(), |n| format!(" 第 {n} 页"));
                            let partial = if read.partial {
                                "，有没画出来的"
                            } else {
                                ""
                            };
                            let what = format!("{at}{page}（缩小后的图片{partial}）");
                            Some((sum.clone(), what))
                        }
                        _ => None,
                    };
                    if let Some((sum, what)) = known {
                        // 同样的内容读到两次，留先读到的
                        let mut all = run.raw_files.lock().unwrap();
                        all.entry(sum).or_insert(what);
                    }
                }
                r
            }
            Handler::App(app, contract) => {
                self.start(step, &preview)?;
                let result = self.call_app(run, step, app.clone(), contract, &preview);
                self.finish(step, result, Some(&preview))
            }
        }
    }

    /// `from`：请求方。名字指它包里的那份约定。
    fn find_handler(&self, from: &LoadedApp, name: &str) -> RequestResult<Handler<'_>> {
        if let Some(spec) = capability::find(name)
            && let Some(actor) = self.builtin(spec.actor)
        {
            return Ok(Handler::Builtin(spec, actor));
        }
        let contract = from.contracts.get(name);
        if contract.is_none() && is_versioned(name) {
            let m = format!("没有得到允许：{name}，{NOT_IN_MANIFEST}");
            return Err(RequestError::new(ErrorCode::Denied, m));
        }
        if let Some(c) = contract
            && let Some(app) = self.provider(&c.sha256).map_err(internal)?
        {
            return Ok(Handler::App(app, c.clone()));
        }
        if let Some(c) = contract {
            let needs = self.needs(from, false).map_err(internal)?;
            if needs.iter().any(|n| n.sha256 == c.sha256 && n.denied) {
                let m = format!("没有得到允许：{name}，你在它的权限里选了“不允许”");
                return Err(RequestError::new(ErrorCode::Denied, m));
            }
        }
        let m = match contract {
            Some(c) => (self.why_no_provider(name, &c.sha256)).map_err(internal)?,
            None => format!("没有 {name} 这种能力"),
        };
        Err(RequestError::new(ErrorCode::Unavailable, m))
    }

    fn preview(&self, step: &Step, handler: &Handler, c: Option<&Collector>) -> Preview {
        match handler {
            Handler::Builtin(_, actor) => {
                let approve = |_: Preview| Ok(());
                let record = |_: &Value| Ok(());
                let cx = self.cx(step, c, &approve, &record, &|| None);
                actor.preview(&cx, step.capability, step.args)
            }
            Handler::App(app, c) => Preview::ok(
                format!(
                    "请求 {} {}：{}",
                    app.manifest.name,
                    step.capability,
                    c.title()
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
        approve: &'a dyn Fn(Preview) -> RequestResult<()>,
        record_data: &'a dyn Fn(&Value) -> RequestResult<()>,
        cancelled: Stop<'a>,
    ) -> Cx<'a> {
        Cx {
            core: self,
            app_id: step.app.id(),
            app: Some(step.app),
            request_id: step.request_id,
            depth: step.depth,
            overlay: c.map(|c| &c.overlay),
            approve,
            chat: step.chat,
            cancelled,
            model_time: step.model_time,
            file_bytes: step.file_bytes,
            run_id: step.run_id,
            files: step.files,
            in_run: step.asked.map(|a| &a.sends),
            sending: step.sending.get(),
            read: &step.read,
            picked: (step.asked.filter(|_| self.tapped(step)))
                .and_then(|a| self.approvals.picks(a)),
            tapped: self.tapped(step),
            session: step.session,
            record_data,
        }
    }

    fn question(&self, step: &Step, preview: &Preview) -> DbResult<DecideRequest> {
        Ok(DecideRequest {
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
            items: self.items_of(step.app)?,
            tapped: self.tapped(step),
            live: step.asked.is_some_and(AskedInRun::is_real),
            once: (step.asked)
                .map(|a| a.once_of(step.app.id()))
                .unwrap_or_default(),
            askers: step.askers.iter().map(|a| a.by.clone()).collect(),
            agreed: step.app.contracts.get(step.capability).cloned(),
            handed: handed_to(step),
            raw_files: (step.raw_files)
                .filter(|_| {
                    step.capability == capability::LLM
                        || step.app.contracts.contains_key(step.capability)
                })
                .map(|f| f.lock().unwrap().clone())
                .unwrap_or_default(),
            contract: (step.app.contracts.get(step.capability)).map(|c| RequestedContract {
                title: Some(c.file.title.clone()),
                ours: c.ours,
                sha256: c.sha256.clone(),
                handled_by: step
                    .to
                    .map(|a| format!("{}：{}", a.manifest.name, a.powers())),
                by_app: step.to.map(|a| a.id().into()),
                by_version: step.to.map(|a| a.config.version),
            }),
        })
    }

    /// 用户刚在这个应用的界面里点的那一下引起的，而且是它自己请求的。
    fn tapped(&self, step: &Step) -> bool {
        step.action
            && step.askers.is_empty()
            && step.session.is_none()
            && step.asked.is_some_and(|a| self.approvals.is_tapped(a))
    }

    /// 要用到时才要的权限，而决定它管到哪里的设置还没填：应用多半因此连请求都写不对。
    fn must_fill(&self, step: &Step) -> Option<Group> {
        if !self.tapped(step) {
            return None;
        }
        let (m, settings) = (&step.app.manifest, &step.app.config.settings);
        let key = capability::permission_of(step.capability);
        let items = m.items(settings);
        let missing = |i: &&ItemNow| i.of.permission == key && i.scope.is_none();
        let group = items.iter().find(|i| missing(i) && i.later())?;
        group.group.clone()
    }

    /// 这一组的设置还没填：能在卡上填就问，不然说明要先填好。照现在的样子请求不了，
    /// 填好了也要用户再点一次。
    fn fill_first(&self, step: &Step, q: &DecideRequest, g: &Group) -> RequestResult<Decision> {
        let (m, settings) = (&step.app.manifest, &step.app.config.settings);
        let kept = self.optional_kept(step.app.id()).map_err(internal)?;
        if kept.get(&g.name).is_some_and(|k| k.is_refused()) {
            let c = Closed {
                group: g.clone(),
                why: Why::Refused,
            };
            return Ok(Decision::by(false, c.basis()));
        }
        let Some(run) = step.asked.filter(|_| self.tapped(step)) else {
            let unset = optional::unset(m, settings, &g.name);
            return Ok(Decision::by(false, optional::must_fill(&g.title, &unset)));
        };
        if run.just_filled(step.app.id(), &g.name) {
            return Ok(Decision::by(false, optional::just_filled(&g.title)));
        }
        let must = optional::must_fill(&g.title, &optional::unset(m, settings, &g.name));
        if can_fill(m, settings, &g.name).is_none() {
            return Ok(Decision::by(false, must));
        }
        let cancelled = || self.stopped(step);
        let a = Asking {
            run_id: step.run_id,
            request_id: step.request_id,
            reason: None,
            askers: step.askers,
            in_run: step.asked,
            cancelled: &cancelled,
        };
        let answer = self.ask_to_fill(&a, q, g)?;
        let basis = match answer.answer {
            Answer::Allow => {
                run.note_filled(step.app.id(), &g.name);
                optional::just_filled(&g.title)
            }
            _ => must,
        };
        Ok(Decision {
            asked: vec![answer],
            ..Decision::by(false, basis)
        })
    }

    /// 格式不对、找不到负责者的请求。
    fn cannot_start(&self, step: &Step, e: &RequestError) -> RequestResult {
        let why = (self.must_fill(step)).filter(|_| e.code == ErrorCode::InvalidArgs);
        let Some(g) = why else {
            return self.finish(step, Err(e.clone()), None);
        };
        let what = capability::permission_title(capability::permission_of(step.capability));
        let p = Preview::ok(what, "", Value::Null);
        let q = self.question(step, &p).map_err(internal)?;
        let d = self.fill_first(step, &q, &g)?;
        self.record_decision(step.run_id, step.request_id, &d, &p)?;
        self.finish(step, Err(optional::denied(step.capability)), None)
    }

    /// 要靠用到时才要的权限：能问就问用户要。返回得出的决定和当时要求询问的规则；
    /// 用不着它、或已经能用时为空，照平常的办。
    fn ask_optional(
        &self,
        step: &Step,
        preview: &Preview,
        q: &mut DecideRequest,
    ) -> RequestResult<Option<(Decision, BTreeSet<i64>)>> {
        let mut given: Option<Decision> = None;
        loop {
            let mut rules = BTreeSet::new();
            let refused = match self.approver().check(q).map_err(internal)? {
                Verdict::Final(d) if !d.allowed => Some(d),
                Verdict::Final(_) => None,
                Verdict::Ask(need) => {
                    rules = need.rules;
                    None
                }
            };
            let Some(d) = refused else {
                // 批准那张卡时，这一次要做的全在上面，不用再问一遍
                return Ok(given.map(|d| (d, rules)));
            };
            let deny = |why: Basis| Ok(Some((Decision::by(false, why), BTreeSet::new())));
            if d.basis.kind != BasisKind::Optional {
                return match (self.must_fill(step), d.basis.kind.clone()) {
                    (Some(g), BasisKind::Permission) => {
                        Ok(Some((self.fill_first(step, q, &g)?, BTreeSet::new())))
                    }
                    _ => Ok(given.map(|_| (d, rules))),
                };
            }
            let Some(c) = self.approver().closed(q).map_err(internal)? else {
                continue;
            };
            match c.why {
                Why::NotGiven => {}
                Why::NotTapped => {
                    if let Some(a) = step.asked.filter(|a| a.is_real()) {
                        a.lacked.store(true, Ordering::Relaxed);
                        self.note_missed(step.app.id(), &c.group.name)
                            .map_err(internal)?;
                    }
                    return deny(c.basis());
                }
                Why::Refused => return deny(c.basis()),
            }
            let (m, settings) = (&step.app.manifest, &step.app.config.settings);
            if !optional::unset(m, settings, &c.group.name).is_empty() {
                let d = self.fill_first(step, q, &c.group)?;
                return Ok(Some((d, BTreeSet::new())));
            }
            // 现在执行一定会失败，不用为它打扰用户
            if matches!(preview.outcome, Reply::Error(_)) {
                return deny(c.basis());
            }
            let mut then = q.clone();
            then.once.insert(c.group.name.clone());
            let need = match self.approver().check(&then).map_err(internal)? {
                // 给了也还是不许：不用问
                Verdict::Final(d) if !d.allowed && d.basis.kind != BasisKind::Optional => {
                    return Ok(Some((d, BTreeSet::new())));
                }
                Verdict::Ask(need) => Some(need),
                Verdict::Final(_) => None,
            };
            let cancelled = || self.stopped(step);
            let a = Asking {
                run_id: step.run_id,
                request_id: step.request_id,
                reason: step.reason,
                askers: step.askers,
                in_run: step.asked,
                cancelled: &cancelled,
            };
            let answer = self.ask_for_group(&a, &then, &c, need)?;
            let allowed = answer.answer == Answer::Allow;
            let d = Decision {
                asked: (given.map(|d| d.asked).into_iter().flatten())
                    .chain([answer])
                    .collect(),
                ..Decision::by(allowed, c.basis())
            };
            if !allowed {
                return Ok(Some((d, BTreeSet::new())));
            }
            // 选了“给它”的已经存下来了；不然只算这一次操作的
            let now = self.approver().closed(q).map_err(internal)?;
            if now.is_some_and(|now| now.group.name == c.group.name && now.why == Why::NotGiven)
                && let Some(run) = step.asked
            {
                run.once(step.app.id(), &c.group.name);
                q.once = run.once_of(step.app.id());
            }
            given = Some(d);
        }
    }

    /// 已经允许、还没做完的请求，现在是不是不允许了，或多了一条要问的规则。查不了也算不允许。
    fn withdrawn(&self, step: &Step, preview: &Preview) -> Option<String> {
        let now = (self.question(step, preview)).and_then(|q| self.approver().check(&q));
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
            // 往网站提交，没有问过用户；他刚刚改回了每次都问
            Ok(Verdict::Ask(now))
                if step.auto_send.get().is_some() && now.capability == ASK_USER =>
            {
                Some(format!("没有得到允许：{}，{WITHDRAWN}", step.capability))
            }
            Ok(_) => None,
            Err(e) => Some(internal(e).message),
        }
    }

    /// 送审并记账。得到“拒绝”时返回错误；给应用的说明里不含实际路径。
    fn decide(&self, step: &Step, preview: &Preview, asks: Asks) -> RequestResult<()> {
        let mut q = self.question(step, preview).map_err(internal)?;
        let mut pointless = false;
        let mut rules = BTreeSet::new();
        // 不会再提交，只告诉它以前提交过了：没有给也不用问；选了不给的照样不行
        if q.tapped && matches!(asks, Asks::Already) {
            let groups = q
                .items
                .iter()
                .filter(|i| i.later())
                .filter_map(|i| i.group.as_ref());
            q.once = groups.map(|g| g.name.clone()).collect();
        }
        let asked = match asks {
            Asks::Ask => self.ask_optional(step, preview, &mut q)?,
            _ => None,
        };
        let mut verdict = match asked {
            Some((d, now)) => {
                rules = now;
                // 现在执行一定会失败，所以没有问；失败原因由 broker 返回
                pointless = d.asked.is_empty() && d.basis.text == NOT_GIVEN;
                Verdict::Final(d)
            }
            None => self.approver().check(&q).map_err(internal)?,
        };
        let answered = matches!(&verdict, Verdict::Final(d) if !d.asked.is_empty());
        if let Verdict::Final(d) = &verdict
            && !d.allowed
            && d.basis.kind == BasisKind::Optional
        {
            step.lacked.get_or_init(|| d.basis.shown());
        }
        let sends = step.capability == capability::SEND
            && matches!(asks, Asks::Ask)
            && matches!(preview.outcome, Reply::Ok(_));
        if let Verdict::Final(d) = &mut verdict
            && d.allowed
            && sends
            && !answered
        {
            match self.auto_send(&q, step.request_id).map_err(internal)? {
                Ok(said) => d.basis.text += &said,
                Err(why) => verdict = Verdict::Ask(ToAsk::user(why)),
            }
        }
        let decision = match verdict {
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
                    Asks::Already => Decision {
                        allowed: true,
                        basis: Basis {
                            text: format!(
                                "{}（以前提交过，没有再提交，也没有询问）",
                                need.basis.text
                            ),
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
            if sends && (decision.asked.last()).is_none_or(|a| a.capability != ASK_USER) {
                step.auto_send.get_or_init(|| ());
            }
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
        // 停止前说的话、已经写出的回答要存得下来
        let harmless = capability::find(step.capability).is_some_and(|c| {
            c.scope == ScopeKind::OwnData || matches!(c.name, "time.now" | "random.bytes")
        });
        if !harmless && step.files.halted.load(Ordering::Relaxed) {
            return Some(HALTED.into());
        }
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
        let approve = |p: Preview| self.decide(step, &p, Asks::Ask);
        let record = |data: &Value| {
            let p = Preview {
                data: data.clone(),
                ..preview.clone()
            };
            self.record_start(step.run_id, step.request_id, step.capability, &p)
        };
        // 问模型要排队、重试，可能等很久：其间收紧了就不再发。往网站提交的收不回，发之前也再看一次
        let cancelled = || {
            let slow = [&[capability::LLM, capability::SEND], capability::LONG]
                .concat()
                .contains(&step.capability);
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
        contract: &Arc<Agreed>,
        preview: &Preview,
    ) -> RequestResult {
        let message = Message::Request {
            capability: step.capability.into(),
            args: step.args.clone(),
            from: run.app.id().into(),
        };
        let withdrawn = || self.withdrawn(step, preview);
        let r = ForRequest {
            app,
            contract: contract.clone(),
            message,
            request_id: step.request_id,
        };
        let reply = self.run_for_request(run, r, &withdrawn)?;
        check(&contract.file.reply, &reply, "回复")?;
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
        if let (Some(c), Some(ok)) = (
            step.app.contracts.get(step.capability),
            body["reply"].get_mut("ok"),
        ) {
            *ok = for_ledger(c, true, ok);
        }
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
        files: &Arc<FileWork>,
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
            to: None,
            args: &item.args,
            reason: item.reason.as_deref(),
            session: None,
            action: false,
            files,
            chat: None,
            any_state: true,
            stops,
            askers,
            asked: None,
            model_time: Duration::ZERO,
            file_bytes: &AtomicU64::new(0),
            raw_files: None,
            asked_by: OnceLock::new(),
            sending: OnceLock::new(),
            auto_send: OnceLock::new(),
            lacked: OnceLock::new(),
            read: OnceLock::new(),
        };
        // 记下请求之后再看：在这之后才清除的，写数据时会发现
        let gone = self.store.tx(|tx| is_cleared(tx, app.id(), preview_run));
        if gone.map_err(internal)? {
            let m = format!("预演之后，应用 {} 卸载过或清除了数据，已跳过", app.id());
            let e = RequestError::new(ErrorCode::Changed, m);
            return self.finish(&step, Err(e), None);
        }
        let handler = match self.find_handler(app, &item.capability) {
            Ok(h) => h,
            Err(e) => return self.finish(&step, Err(e), None),
        };
        let Handler::Builtin(_, actor) = handler else {
            let e = RequestError::failed("计划里只能有内置 actor 的操作");
            return self.finish(&step, Err(e), None);
        };
        // 是哪件事在预演时就定了
        if step.capability == capability::SEND {
            let was = |k: &str| {
                item.preview.check[k]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            };
            let s = self.sent_before(app.id(), was("key"), was("origin"));
            let s = s.map_err(internal)?;
            step.sending.get_or_init(|| s);
        }
        let now = self.preview(&step, &handler, None);
        let already = sends::already(&now.data);
        let asks = match already {
            true => Asks::Already,
            false => Asks::Confirmed,
        };
        if let Err(e) = self.decide(&step, &now, asks) {
            return self.finish(&step, Err(e), None);
        }
        if let Reply::Error(e) = now.outcome {
            return self.finish(&step, Err(e), None);
        }
        if already {
            return self.finish(&step, now.outcome.into_result(), None);
        }
        if now.check != item.preview.check {
            let e = RequestError::new(ErrorCode::Changed, "和预演时不一样了，已跳过");
            return self.finish(&step, Err(e), None);
        }
        self.execute(&step, actor, &now, None)
    }
}

/// 应别的应用的请求往网站提交：直接请求它的那个应用交出来的。执行计划时没有。
fn handed_to(step: &Step) -> Option<Handed> {
    let last = (step.askers.last()).filter(|_| step.capability == capability::SEND)?;
    let agreed = step.app.contracts.get(&last.by.capability)?;
    (!last.args.is_null()).then(|| Handed {
        from: last.by.app_id.clone(),
        agreed: agreed.clone(),
        args: last.args.clone(),
    })
}

/// 格式对的 `net.send` 的参数。
fn sending_args(step: &Step) -> Option<NetSendArgs> {
    (step.capability == capability::SEND).then(|| capability::parse(step.args).ok())?
}

fn check(schema: &Value, value: &Value, what: &str) -> RequestResult<()> {
    let v = jsonschema::validator_for(schema).map_err(RequestError::failed)?;
    capability::check_schema(&v, value, what)
}
