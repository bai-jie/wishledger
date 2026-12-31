//! 运行和事件：发出事件、启动 actor、限制触发链和频率、崩溃后的恢复。

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use rusqlite::Transaction;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    approver::{ASK_USER, Answer, Asked, AskedBy, Basis, BasisKind, Decision},
    asking::AskedInRun,
    broker::{Asker, Askers, Collector, Run, internal},
    builtin::{Cx, Reconciled},
    capability::{self, Effect, to_value},
    contract_file::Agreed,
    contract_value::for_ledger,
    core::{Core, LoadedApp, find_app, update_app},
    ledger::{
        DbResult, LISTED, NewRecord, Record, RecordType, WAITING_EVENT, app_id, append, field,
    },
    locks::{Guard, Refused},
    news::SYSTEM,
    sandbox::{self, Budget, Export, Host, SandboxLimits, Stopped, StoppedBy},
    scheduler::shown,
    sends,
    text::clip,
    types::{ErrorCode, Event, Message, Preview, Reply, RequestError, RequestResult},
    ui,
    uninstall::is_cleared,
};

/// 已发出的事件。
pub struct Published {
    /// 事件记录的 id
    pub id: i64,
    /// 每个订阅者处理完后断开
    pub done: Vec<Receiver<()>>,
}

/// 排队等着交给一个应用的事件。
pub struct Delivery {
    event: Arc<Event>,
    event_id: i64,
    depth: u32,
    /// 处理完就丢弃，等结果的人随之知道
    _done: Sender<()>,
}

/// 运行由什么引起。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Event,
    /// 别的应用的请求
    Request,
    Preview,
    /// 执行用户确认过的计划，不运行 actor
    Plan,
    /// 用户同意并启用只有界面的应用，不运行 actor
    Enable,
    Undo,
    /// 用户启动的 agent 会话，由外部的 agent 发出请求
    Agent,
    /// 用户在应用的界面里点了按钮、勾选或提交了表单
    Action,
}

/// 中断的运行的错误信息。
const INTERRUPTED: &str = "系统中途退出，这次运行没有做完";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Succeeded,
    Failed,
    /// 进程中途退出
    Interrupted,
}

/// 给应用的 actor 的第二个参数。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Context {
    /// 设置的当前值
    pub settings: std::collections::BTreeMap<String, String>,
    /// 下一次定时运行的当地时间，如 `2026-01-15 21:00`；没有定时就没有，例子里也总是没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run: Option<String>,
    /// 最近 10 次有结果的运行，新的在前，不含正在进行的。只有 view 和 act 里有
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<PastRun>,
    /// 用户正在写了 `search_all` 的地方搜的字，几个词用空格隔开。只有 view 里有，没有在搜就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
}

/// 应用以前的一次运行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PastRun {
    /// 什么时候开始的，当地时间，如 `2026-01-15 21:00`
    pub at: String,
    /// 那次返回的文字，太长的只有开头；没有返回、失败了、已经清理了就是空的
    pub says: String,
    /// 没有做成
    pub failed: bool,
}

/// 给应用看以前几次运行、每次说的话最多几个字。
const PAST_RUNS: usize = 10;
const PAST_SAYS: usize = 1000;

pub struct RunStart {
    pub app: Arc<LoadedApp>,
    pub kind: RunKind,
    pub message: Message,
    pub parent: i64,
    pub chain: u64,
    pub depth: u32,
    pub preview: Option<Arc<Collector>>,
    /// 决定要运行时的 `Core::stops`
    pub stops: u64,
    pub askers: Askers,
    pub asked: Arc<AskedInRun>,
    /// 应别的应用的请求运行时：请求的是哪份约定
    pub contract: Option<Arc<Agreed>>,
}

/// 应 `Run` 的一个请求，让别的应用运行。
pub(crate) struct ForRequest {
    pub app: Arc<LoadedApp>,
    pub contract: Arc<Agreed>,
    pub message: Message,
    pub request_id: i64,
}

pub struct RunDone {
    pub id: i64,
    pub result: Result<Value, Stopped>,
    /// 其中等待审批和模型的时间，含经别的应用的
    pub idle: Duration,
}

pub(crate) fn end_record(id: i64, result: &Result<Value, Stopped>, logs: String) -> NewRecord {
    let mut body = match result {
        Ok(v) => json!({"status": RunStatus::Succeeded, "result": v}),
        // 填得不对不算运行失败；`stopped_by` 在删除内容后留下，仍看得出来
        Err(e) if e.by == StoppedBy::Input => {
            json!({"status": RunStatus::Succeeded, "input_error": e.reason})
        }
        Err(e) => json!({"status": RunStatus::Failed, "error": e.reason}),
    };
    if let Err(e) = result {
        body["stopped_by"] = json!(e.by);
    }
    if !logs.is_empty() {
        body["logs"] = json!(logs);
    }
    NewRecord::new(RecordType::RunEnd, body).run(id).parent(id)
}

/// 记下连续失败几次和最近一次的原因。返回次数。
fn count_failures(tx: &Transaction, app: &str, run: i64, error: Option<&str>) -> DbResult<u32> {
    if find_app(tx, app)?.is_none() {
        return Ok(0);
    }
    // 要点里可能有上次运行的结果
    crate::ui::glance::outdate(tx, app)?;
    update_app(tx, app, |a| {
        a.failures = if error.is_some() { a.failures + 1 } else { 0 };
        a.last_error = error.map(str::to_string);
        a.last_failed_run = error.map(|_| run);
        Ok(a.failures)
    })
}

/// 是不是用户在界面里的操作。
fn is_action(m: &Message) -> bool {
    matches!(m, Message::Event { event_type, .. } if event_type == ui::ACTION)
}

impl Core {
    /// 应用自己的运行：清除过数据的，只有那以后的。
    pub(crate) fn past_runs(&self, app: &str) -> DbResult<Vec<PastRun>> {
        let starts = self.store.records(
            &format!(
                "{LISTED} AND {} = ?1 AND type = 'run_start' ORDER BY id DESC LIMIT 30",
                app_id("records")
            ),
            [app],
        )?;
        let mut out = vec![];
        for s in starts {
            let ours = matches!(
                serde_json::from_value(s.body["kind"].clone()),
                Ok(RunKind::Event | RunKind::Action)
            );
            if self.store.tx(|tx| is_cleared(tx, app, s.id))? {
                break;
            }
            if !ours {
                continue;
            }
            let end = (self.store)
                .records("run_id = ?1 AND type = 'run_end' LIMIT 1", [s.id])?
                .pop();
            let Some(end) = end.filter(|e| !e.erased() && e.body.get("input_error").is_none())
            else {
                continue;
            };
            let says = self.store.resolve(&end, "/result").ok();
            let says = says.as_ref().and_then(Value::as_str).unwrap_or_default();
            out.push(PastRun {
                at: shown(s.time),
                says: clip(says, PAST_SAYS),
                failed: end.body["status"] != to_value(&RunStatus::Succeeded),
            });
            if out.len() == PAST_RUNS {
                break;
            }
        }
        Ok(out)
    }

    pub fn start_body(app: &LoadedApp, kind: RunKind) -> Value {
        json!({
            "app_id": app.id(),
            "app_name": app.manifest.name,
            "app_version": app.config.version,
            "actor_id": app.actor_id(),
            "kind": kind,
        })
    }

    /// 运行一次 actor。调用者已拿到这个 actor 的锁。
    pub fn run_actor(&self, r: RunStart) -> DbResult<RunDone> {
        let mut body = Self::start_body(&r.app, r.kind);
        let message = to_value(&r.message);
        // 填的内容在事件的记录里，不再记一遍
        let export = match r.kind {
            RunKind::Action => {
                let p = &message["payload"];
                body["action"] = json!({"name": p["action"], "label": p["label"]});
                let a = json!({"name": p["action"], "data": p["data"], "values": p["values"]});
                Some(a)
            }
            _ => {
                body["message"] = message.clone();
                if let Some(c) = &r.contract {
                    body["message"]["args"] = for_ledger(c, false, &message["args"]);
                }
                None
            }
        };
        body["depth"] = json!(r.depth);
        body["settings"] = json!(r.app.config.settings);
        let id = self.append(NewRecord::new(RecordType::RunStart, body).parent(r.parent))?;
        let budget = Budget::new(self.limits().run_time);
        let run = Arc::new(Run {
            core: self.me.upgrade().expect("Core 由 Arc 持有"),
            id,
            chain: r.chain,
            depth: r.depth,
            app: r.app.clone(),
            preview: r.preview,
            budget: budget.clone(),
            requests: AtomicU32::new(0),
            model_ms: AtomicU64::new(0),
            app_ms: AtomicU64::new(0),
            idle_ms: AtomicU64::new(0),
            file_bytes: AtomicU64::new(0),
            raw_files: Default::default(),
            events: AtomicU32::new(0),
            stops: r.stops,
            askers: r.askers,
            asked: r.asked,
            logs: Mutex::default(),
            session: None,
            action: r.kind == RunKind::Action,
            files: Arc::default(),
            unanswered: AtomicBool::new(false),
        });
        let context = to_value(&Context {
            settings: r.app.config.settings.clone(),
            next_run: self.next_run_shown(&r.app)?,
            runs: match export {
                Some(_) => self.past_runs(r.app.id())?,
                None => vec![],
            },
            search: None,
        });
        let (export, input) = match export {
            Some(a) => (Export::Act, a),
            None => (Export::Default, message),
        };
        let mut result = sandbox::run(
            self.options.helper.as_ref(),
            &r.app.code,
            export,
            vec![input, context],
            &*run,
            &budget,
            &self.sandbox_limits(),
        );
        // 没有用户在填东西，说不上填错
        if let (Export::Default, Err(e)) = (export, &mut result)
            && e.by == StoppedBy::Input
        {
            *e = Stopped::new(StoppedBy::App, format!("InputError：{}", e.reason));
        }
        let logs = std::mem::take(&mut *run.logs.lock().unwrap());
        // 运行中被停用而中止的不算失败
        let counts =
            r.kind == RunKind::Event && (result.is_ok() || self.stops(r.app.id()) == r.stops);
        let error = match &result {
            Err(e) if e.by != StoppedBy::Input => Some(e.reason.as_str()),
            _ => None,
        };
        let recorded = match (&r.contract, &result) {
            (Some(c), Ok(v)) => Ok(for_ledger(c, true, v)),
            _ => result.clone(),
        };
        let now = self.now();
        // 有请求没等到答复，或用到时才要的权限没有给：记完了才看得出是不是因为它
        let lacked = run.asked.lacked.load(Relaxed);
        let look =
            counts && error.is_some() && (lacked || self.has_unanswered(r.parent, r.app.id())?);
        // 在一个事务里：中间若正好删除内容，“最近一次失败”会把它写回来
        let mut failures = self.store.tx(|tx| {
            append(tx, now, end_record(id, &recorded, logs))?;
            match counts && !look {
                true => count_failures(tx, r.app.id(), id, error).map(Some),
                false => Ok(None),
            }
        })?;
        // 你没答复、没给它不是应用出错：不算失败，也不说明之前的好了
        if look && !self.failed_unanswered(id)? {
            failures = self.store.tx(|tx| {
                let erased = tx.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM records WHERE run_id = ?1 AND type = 'run_end'
                       AND json_type(body, '$.erased') IS NULL)",
                    [id],
                    |r| r.get(0),
                )?;
                match erased {
                    true => Ok(None),
                    false => count_failures(tx, r.app.id(), id, error).map(Some),
                }
            })?;
        }
        if let (Some(n), Some(e)) = (failures, error) {
            self.warn_failures(r.app.id(), id, n, e);
        }
        Ok(RunDone {
            id,
            result,
            idle: Duration::from_millis(run.idle_ms.load(Relaxed)),
        })
    }

    pub fn sandbox_limits(&self) -> SandboxLimits {
        SandboxLimits {
            memory: self.limits().memory,
            message_bytes: self.limits().message_bytes,
        }
    }

    pub fn end_run(&self, id: i64, result: &Result<Value, Stopped>, logs: String) -> DbResult<()> {
        self.append(end_record(id, result, logs)).map(|_| ())
    }

    /// 等 `app` 做完手头的。等的时间不算请求方的（它可能在等你答复），另有上限；
    /// 请求方停用了、系统要退出时不再等。
    fn wait_for(&self, from: &Run, app: &LoadedApp) -> RequestResult<Guard<'_>> {
        let limit = self.limits().app_run_time;
        let used = Duration::from_millis(from.app_ms.load(Relaxed));
        let left = limit.saturating_sub(used);
        let start = Instant::now();
        let name = &app.manifest.name;
        let stop = || {
            (from.cancelled().map(|s| s.reason))
                .or_else(|| self.closing_reason())
                .or_else(|| {
                    let ended = from.session.as_ref().is_some_and(|s| s.ended());
                    ended.then(|| "agent 会话已结束".into())
                })
        };
        let late = || {
            let m = format!(
                "等应用“{name}”做完手头的事：这次运行等别的应用已经超过 {} 秒",
                limit.as_secs()
            );
            (start.elapsed() >= left).then_some(m)
        };
        let actor = app.actor_id();
        let r = (self.locks).acquire_unless(&actor, from.chain, &|| stop().or_else(late));
        from.waited_for_app(start.elapsed());
        r.map_err(|e| match e {
            Refused::Deadlock => RequestError::new(
                ErrorCode::Deadlock,
                format!("{actor} 正在等待这次请求的一方，继续等会永远等下去（死锁）"),
            ),
            Refused::Stopped(why) => {
                let code = match stop() {
                    Some(_) => ErrorCode::Denied,
                    None => ErrorCode::Timeout,
                };
                RequestError::new(code, why)
            }
        })
    }

    /// 处理别的应用发来的请求：在请求方的线程里等结果。
    pub(crate) fn run_for_request(
        &self,
        from: &Run,
        r: ForRequest,
        withdrawn: &dyn Fn() -> Option<String>,
    ) -> RequestResult {
        let (app, message) = (r.app, r.message);
        let depth = from.depth + 1;
        if depth > self.limits().chain_depth {
            return Err(RequestError::new(
                ErrorCode::LimitExceeded,
                format!("触发链超过 {} 层", self.limits().chain_depth),
            ));
        }
        if let Some(r) = self.wrote_too_much(app.id()).map_err(internal)? {
            let r = format!("{} {r}", app.id());
            return Err(RequestError::new(ErrorCode::LimitExceeded, r));
        }
        let mut askers = from.askers.clone();
        if let Message::Request {
            capability, args, ..
        } = &message
        {
            askers.push(Asker {
                by: AskedBy {
                    app_id: from.app.id().into(),
                    app_version: from.app.config.version,
                    capability: capability.clone(),
                },
                args: Arc::new(args.clone()),
                stops: from.stops,
            });
        }
        let _guard = self.wait_for(from, &app)?;
        // 等的时候可能升级、改了设置或停用了：用此刻的版本，不能照旧的权限做
        let stops = self.stops(app.id());
        let Some(now) = self.load_enabled(app.id()) else {
            let gone = self.app(app.id()).map_err(internal)?.is_none();
            return Err(match gone {
                true => RequestError::failed(format!("应用 {} 已卸载", app.id())),
                false => {
                    let m = format!("应用 {} 已停用或暂停", app.id());
                    RequestError::new(ErrorCode::Unavailable, m)
                }
            });
        };
        // 参数是按原来那版的格式核对的，回复也会按它核对
        if now.implements(&r.contract.sha256).is_none() {
            let m = format!("应用 {} 刚换了版本，它的这种能力变了", app.id());
            return Err(RequestError::new(ErrorCode::Changed, m));
        }
        if let Some(why) = withdrawn() {
            return Err(RequestError::new(ErrorCode::Denied, why));
        }
        // 等它的时间不算请求方的，所以另设上限；等它做完别的事也算
        let limit = self.limits().app_run_time;
        if Duration::from_millis(from.app_ms.load(Relaxed)) >= limit {
            let m = format!("这次运行等别的应用已经超过 {} 秒", limit.as_secs());
            return Err(RequestError::new(ErrorCode::LimitExceeded, m));
        }
        let started = Instant::now();
        let done = self
            .run_actor(RunStart {
                app: now,
                kind: RunKind::Request,
                message,
                parent: r.request_id,
                contract: Some(r.contract),
                chain: from.chain,
                depth,
                preview: from.preview.clone(),
                stops,
                askers,
                asked: from.asked.clone(),
            })
            .map_err(internal)?;
        // 对方等用户和模型的时间，两边都不算
        from.idle(done.idle);
        from.waited_for_app(started.elapsed().saturating_sub(done.idle));
        done.result.map_err(|e| {
            let first = e.reason.lines().next().unwrap_or_default().to_string();
            RequestError::failed(format!("{} 处理失败：{first}", app.manifest.name))
        })
    }

    /// 哪些启用中的应用订阅了这种事件。
    pub fn subscribers(&self, event_type: &str) -> DbResult<Vec<String>> {
        Ok(self
            .enabled_apps()?
            .iter()
            .filter(|a| a.manifest.triggers.iter().any(|t| t.event == event_type))
            .map(|a| a.id().to_string())
            .collect())
    }

    /// 发出事件：先记账，再在后台启动订阅者。
    pub fn publish(&self, e: Event, parent: Option<i64>, depth: u32) -> DbResult<Published> {
        self.publish_with(e, parent, depth, |_, _| Ok(()))
    }

    /// `also`：和事件记录在同一个事务里做的事，给它事件的编号。
    pub fn publish_with(
        &self,
        e: Event,
        parent: Option<i64>,
        depth: u32,
        also: impl FnOnce(&Transaction, i64) -> DbResult<()>,
    ) -> DbResult<Published> {
        let to: Vec<String> = match &e.target {
            Some(app) => vec![app.clone()],
            None => self.subscribers(&e.event_type)?,
        };
        let mut body = to_value(&e);
        body["depth"] = json!(depth);
        body["deliver_to"] = json!(to);
        let now = self.now();
        let id = self.store.tx(|tx| {
            let id = append(
                tx,
                now,
                NewRecord::new(RecordType::Event, body).parent(parent),
            )?;
            also(tx, id)?;
            Ok(id)
        })?;
        let e = Arc::new(e);
        let done = to
            .into_iter()
            .map(|app| self.deliver(app, &e, id, depth))
            .collect();
        Ok(Published { id, done })
    }

    /// 交给一个应用。它一次只处理一个，所以每个应用最多一个线程，其余排队。
    fn deliver(&self, app: String, event: &Arc<Event>, event_id: i64, depth: u32) -> Receiver<()> {
        let (sender, done) = channel();
        let d = Delivery {
            event: event.clone(),
            event_id,
            depth,
            _done: sender,
        };
        let mut queues = self.queues.lock().unwrap();
        if let Some(q) = queues.get_mut(&app) {
            if q.len() < self.limits().queue {
                q.push_back(d);
                return done;
            }
            drop(queues);
            let body = json!({"app_id": app, "reason": "排队的事件太多"});
            let r = self.append(NewRecord::new(RecordType::Skip, body).parent(event_id));
            self.report(r.map(|_| ()));
            return done;
        }
        queues.insert(app.clone(), [d].into());
        drop(queues);
        self.spawn(move |core| {
            loop {
                let mut queues = core.queues.lock().unwrap();
                if let Some(q) = queues.get_mut(&app)
                    && core.is_closing()
                {
                    // 留给下次启动补上，见 `recover`；界面操作不补做，所以做完
                    q.retain(|d| d.event.event_type == ui::ACTION);
                }
                let Some(d) = queues.get_mut(&app).and_then(|q| q.pop_front()) else {
                    queues.remove(&app);
                    return;
                };
                drop(queues);
                let message = Message::Event {
                    event_type: d.event.event_type.clone(),
                    payload: d.event.payload.clone(),
                    source: d.event.source.clone(),
                };
                // 出了意外也要接着处理后面的
                let handle = || core.handle_event(&app, message, d.event_id, d.depth);
                if let Ok(r) = catch_unwind(AssertUnwindSafe(handle)) {
                    core.report(r);
                }
            }
        });
        done
    }

    fn report(&self, r: DbResult<()>) {
        if let Err(e) = r {
            self.notify(SYSTEM, "账本出错", &e.to_string(), "timeline");
        }
    }

    fn handle_event(&self, app: &str, message: Message, event: i64, depth: u32) -> DbResult<()> {
        let skip = |reason: String| -> DbResult<()> {
            let body = json!({"app_id": app, "reason": reason});
            self.append(NewRecord::new(RecordType::Skip, body).parent(event))?;
            Ok(())
        };
        // 不管运行没运行，批准都用掉了
        let granted = self.take_grant(event)?;
        let asked = Arc::new(AskedInRun::of(event, granted, self.origin_of_event(event)?));
        let off = || match self.app(app) {
            Ok(None) => skip("应用已卸载".into()),
            _ => skip("应用已停用或暂停".into()),
        };
        let Some(a) = self.load_enabled(app) else {
            return off();
        };
        if depth > self.limits().chain_depth {
            let r = format!(
                "触发链超过 {} 层，可能在循环触发",
                self.limits().chain_depth
            );
            skip(r.clone())?;
            return self.pause(app, &r, event);
        }
        let chain = self.new_chain();
        let actor = a.actor_id();
        // 新的运行链不占着别的锁，不会死锁
        let Ok(_guard) = self.locks.acquire(&actor, chain) else {
            return skip("死锁".into());
        };
        // 等到时已经在退出了：同 `deliver`，留给下次启动
        if self.is_closing() && !is_action(&message) {
            return Ok(());
        }
        // 等待期间可能升级、停用了：用此刻的版本
        let stops = self.stops(app);
        let Some(a) = self.load_enabled(app) else {
            return off();
        };
        // 界面操作由用户一下一下点出来，次数和总量在点的时候就检查过，不因此暂停应用
        if let Message::Event { payload, .. } = &message
            && is_action(&message)
        {
            if payload["version"] != json!(a.config.version) {
                return skip("应用已更新，和你看到的界面不是同一个版本".into());
            }
            self.run_actor(RunStart {
                contract: None,
                app: a,
                kind: RunKind::Action,
                message,
                parent: event,
                chain,
                depth,
                preview: None,
                stops,
                askers: vec![],
                asked,
            })?;
            return Ok(());
        }
        let window = self.limits().rate_window;
        if self.recent_runs(app, RunKind::Event)? >= self.limits().runs_per_window {
            let r = format!(
                "{} 分钟内运行超过 {} 次，可能在循环触发",
                window.as_secs() / 60,
                self.limits().runs_per_window
            );
            skip(r.clone())?;
            return self.pause(app, &r, event);
        }
        if let Some(r) = self.wrote_too_much(app)? {
            skip(r.clone())?;
            return self.pause(app, &r, event);
        }
        self.run_actor(RunStart {
            contract: None,
            app: a,
            kind: RunKind::Event,
            message,
            parent: event,
            chain,
            depth,
            preview: None,
            stops,
            askers: vec![],
            asked,
        })?;
        Ok(())
    }

    /// `rate_window` 内这个应用这样运行过几次。
    pub(crate) fn recent_runs(&self, app: &str, kind: RunKind) -> DbResult<i64> {
        let since = self.steady_now()? - self.limits().rate_window.as_millis() as i64;
        let kind = to_value(&kind);
        self.store.tx(|tx| {
            tx.prepare_cached(&format!(
                "SELECT COUNT(*) FROM run_bytes b JOIN records r ON r.id = b.run_id
                 WHERE b.app = ?1 AND b.time >= ?2 AND {} = ?3",
                field("r", "$.kind"),
            ))?
            .query_row(rusqlite::params![app, since, kind.as_str()], |r| r.get(0))
        })
    }

    /// 连续失败要提醒：第 3、6、12、24… 次。
    fn warn_failures(&self, app: &str, run: i64, n: u32, error: &str) {
        let first = self.limits().failures_to_notify;
        if n.is_multiple_of(first) && (n / first).is_power_of_two() {
            let line = error.lines().next().unwrap_or_default();
            let next = match self.failure_of_run(run) {
                Ok(Some(f)) if f.code => format!("\n可以让模型修：在时间线里打开运行 {run}"),
                Ok(Some(f)) => format!("\n{}{}", f.reason, f.advice.unwrap_or_default()),
                _ => String::new(),
            };
            let title = format!("{app} 连续失败 {n} 次");
            let page = format!("timeline?run={run}");
            self.notify(SYSTEM, &title, &format!("{line}{next}"), &page);
        }
    }

    /// 启动时：核对上次没做完的操作，结束中断的运行，处理还没处理的事件。
    pub fn recover(&self) -> DbResult<()> {
        self.void_asks()?;
        self.miss_open()?;
        self.interrupt_wishes()?;
        self.interrupt_explanations()?;
        // 一个请求可能有几条“开始”，以最后一条为准
        let open = self.store.records(
            "type = 'start' AND NOT EXISTS(SELECT 1 FROM records r
               WHERE r.request_id = records.request_id AND (r.type IN ('reply', 'reconcile')
                 OR (r.type = 'start' AND r.id > records.id))) ORDER BY id",
            [],
        )?;
        for s in open {
            let request_id = s.request_id.unwrap_or_default();
            let capability = s.body["capability"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let body = self.reconcile(request_id, &capability, &s);
            let mut r = NewRecord::new(RecordType::Reconcile, body).request(request_id);
            r.run_id = s.run_id;
            self.append(r)?;
        }
        let runs = self.store.records(
            "type = 'run_start' AND NOT EXISTS(SELECT 1 FROM records r
               WHERE r.run_id = records.id AND r.type = 'run_end') ORDER BY id",
            [],
        )?;
        for r in runs {
            let body = json!({
                "status": RunStatus::Interrupted,
                "error": INTERRUPTED,
                "stopped_by": StoppedBy::Exit,
            });
            self.append(
                NewRecord::new(RecordType::RunEnd, body)
                    .run(r.id)
                    .parent(r.id),
            )?;
        }
        // 核对用完了；里面是没有写回的改动
        crate::builtin::cmd::remove_tree(&self.options.data_dir.join("staging"));
        let now = self.now();
        self.store.tx(|tx| {
            sends::plans_interrupted(tx, now)?;
            tx.execute(
                "UPDATE plans SET status = 'interrupted' WHERE status = 'executing'",
                [],
            )
        })?;
        let events = self
            .store
            .records(&format!("{WAITING_EVENT} ORDER BY id"), [])?;
        for r in events {
            let skip = |app: &str, why: &str| {
                let body = json!({"app_id": app, "reason": "系统重启后没有补上", "detail": why});
                self.append(NewRecord::new(RecordType::Skip, body).parent(r.id))
            };
            if r.damaged.is_some() {
                skip("", "事件的记录已损坏")?;
                continue;
            }
            let event = self.store.resolve(&r, "").and_then(|b| {
                serde_json::from_value::<Event>(b)
                    .map(Arc::new)
                    .map_err(RequestError::failed)
            });
            let body = &r.body;
            let handled: Vec<String> = self
                .store
                .records("parent_id = ?1 AND type IN ('run_start', 'skip')", [r.id])?
                .iter()
                .filter_map(|c| c.body["app_id"].as_str().map(str::to_string))
                .collect();
            let depth = body["depth"].as_u64().unwrap_or(0) as u32;
            for app in body["deliver_to"].as_array().into_iter().flatten() {
                if let Some(app) = app.as_str()
                    && !handled.iter().any(|h| h == app)
                {
                    match &event {
                        // 用户早就不在等了，补做反而意外
                        Ok(e) if e.event_type == ui::ACTION => {
                            skip(app, "这是在界面里点的，需要的话再点一次")?;
                        }
                        Ok(e) => drop(self.deliver(app.into(), e, r.id, depth)),
                        Err(e) => drop(skip(app, &e.message)?),
                    }
                }
            }
        }
        self.purge()?;
        Ok(())
    }

    /// 上次退出时还在等答复的请求作废。
    fn void_asks(&self) -> DbResult<()> {
        let open = self.store.records(
            "type = 'ask' AND NOT EXISTS(SELECT 1 FROM records r
               WHERE r.request_id = records.request_id AND (r.type = 'decision'
                 OR (r.type = 'ask' AND r.id > records.id))) ORDER BY id",
            [],
        )?;
        for a in open {
            let id = a.request_id.unwrap_or_default();
            let text = "等待答复时系统退出，请求作废";
            let who = a.body["capability"].as_str().unwrap_or(ASK_USER);
            let decision = Decision {
                allowed: false,
                basis: serde_json::from_value(a.body["basis"].clone()).unwrap_or(Basis {
                    kind: BasisKind::Rule,
                    rule_id: None,
                    text: String::new(),
                    detail: None,
                }),
                asked: vec![Asked {
                    capability: who.into(),
                    answer: Answer::NoAnswer,
                    reason: text.into(),
                    model: None,
                }],
            };
            let error = RequestError::new(ErrorCode::Denied, text);
            for (kind, body) in [
                (RecordType::Decision, to_value(&decision)),
                (RecordType::Reply, json!({"reply": Reply::Error(error)})),
            ] {
                let mut r = NewRecord::new(kind, body).request(id);
                r.run_id = a.run_id;
                self.append(r)?;
            }
        }
        Ok(())
    }

    fn reconcile(&self, request_id: i64, capability: &str, start: &Record) -> Value {
        if start.damaged.is_some() {
            return json!({"status": "unknown", "note": "记录已损坏，核对不出是否已执行"});
        }
        let Some(spec) = capability::find(capability) else {
            return json!({"status": "interrupted", "note": "对方应用的处理被中断，它自己的操作另有记录"});
        };
        let approve = |_: Preview| Ok(());
        let app = self
            .store
            .record(request_id)
            .ok()
            .flatten()
            .and_then(|r| r.body["app_id"].as_str().map(str::to_string))
            .unwrap_or_default();
        let cx = Cx {
            chat: None,
            core: self,
            app_id: &app,
            app: None,
            request_id,
            depth: 0,
            overlay: None,
            approve: &approve,
            cancelled: &|| None,
            model_time: Duration::ZERO,
            file_bytes: &AtomicU64::new(0),
            run_id: 0,
            files: &Arc::default(),
            in_run: None,
            sending: None,
            read: &OnceLock::new(),
            picked: None,
            tapped: false,
            session: None,
            record_data: &|_| Ok(()),
        };
        let result = match (self.builtin(spec.actor), self.store.resolve(start, "/data")) {
            (Some(a), Ok(d)) => a.reconcile(&cx, capability, &d),
            _ => Reconciled::Unknown,
        };
        match result {
            Reconciled::Succeeded(v) => {
                json!({"status": "succeeded", "reply": Reply::Ok(v), "note": "核对：其实已完成"})
            }
            Reconciled::NotExecuted if spec.effect == Effect::ReadOnly => {
                json!({"status": "interrupted", "note": "只读操作，没有影响"})
            }
            Reconciled::NotExecuted => {
                json!({"status": "not_executed", "note": "核对：没有执行"})
            }
            Reconciled::Unknown => {
                json!({"status": "unknown", "note": "核对不出是否已执行"})
            }
        }
    }
}
