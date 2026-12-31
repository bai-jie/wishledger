//! 时间线：由账本整理出给用户看的历史。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    approver::{Asked, Basis, BasisKind, RequestedContract},
    capability::{self, Effect, FS_ADDED, MAIL_RECEIVED},
    core::Core,
    devices::OnDevice,
    failure::Failure,
    ledger::{DbResult, ERASED, LISTED, Record, RecordType, app_id, field, has_field},
    runs::{RunKind, RunStatus},
    sandbox::StoppedBy,
    scheduler::shown,
    text::clip,
    types::ErrorCode,
    ui,
    uninstall::STATE_SET,
    wish::fix::RunFix,
};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Succeeded,
    /// 预演：没有执行
    Previewed,
    Denied,
    Failed,
    /// 崩溃后核对：没有执行，或只读操作被中断
    NotExecuted,
    Unknown,
    InProgress,
}

/// 一个请求从头到尾的情况。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Operation {
    pub request_id: i64,
    pub run_id: i64,
    pub time: i64,
    pub app_id: String,
    pub capability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<RequestedContract>,
    pub args: Value,
    /// 请求方说的原因，仅供参考
    pub reason: Option<String>,
    pub summary: String,
    pub status: OperationStatus,
    /// 决定的依据
    pub basis: Option<String>,
    /// 询问过谁、对方的答复；模型的理由是解读，不是事实
    #[serde(default)]
    pub asked: Vec<Asked>,
    /// 用户在哪台别的设备上答复的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_on: Option<OnDevice>,
    pub error: Option<String>,
    pub reply: Option<Value>,
    /// 太大没有放进来的部分，如 "args"、"reply.diff"；导出账本时可以看到
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
    /// 按你设的时间或总量清理掉了的部分，写法同上
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub purged: Vec<String>,
    /// 问模型时，有没有记录发给它的完整内容；没有记录时 `args` 里只有大小和校验和
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_recorded: Option<bool>,
    /// 现在开着记录它的应用发给模型的内容没有；只在看一次运行、那次没有记录时有，应用已卸载的没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records_input: Option<bool>,
    /// 参数、回复等内容已由用户删除
    #[serde(default)]
    pub erased: bool,
    /// 用它的输入试问过几次
    #[serde(default, skip_serializing_if = "is_zero")]
    pub trials: usize,
    /// 可以撤销，且还没撤销
    pub undoable: bool,
    /// 已经发出去了，收不回来：提交的内容、通知、事件、发给模型的
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lasting: bool,
    /// 发出它的应用后来卸载了；现在就算有同名的，也不是那一个
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uninstalled: bool,
    /// 由哪个请求撤销了
    pub undone_by: Option<i64>,
    /// 这是对哪个请求的撤销
    pub undo_of: Option<i64>,
    /// 失败时的错误代号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
    /// 没有做，是因为用到时才要的权限没有给
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lacks_optional: bool,
    #[serde(skip)]
    pub basis_kind: Option<BasisKind>,
    /// “开始”记录的编号，撤销所需的信息在里面
    #[serde(skip)]
    pub start: Option<i64>,
}

impl Operation {
    /// 看一个文件夹在不在，不在：应用常先这样看，再新建，不算没做成。
    fn looked_for_folder(&self) -> bool {
        self.status == OperationStatus::Failed
            && self.code.is_some_and(|c| no_folder(&self.capability, c))
    }

    /// 做成了会留下影响的事，或不知道做没做成。对外的请求只要开始发了就算，后来出错也收不回来。
    /// 请求别的应用不算：那个应用做的事另有记录。
    pub(crate) fn did(&self) -> bool {
        match capability::find(&self.capability).map(|c| c.effect) {
            _ if self.status == OperationStatus::Unknown => true,
            Some(Effect::Outbound) => self.start.is_some(),
            _ => self.changes(),
        }
    }

    pub fn changes(&self) -> bool {
        // 以前提交过、这次没有再提交的不算
        let already = self.capability == capability::SEND
            && (self.reply.as_ref()).is_some_and(|r| r["result"] == "already_sent");
        self.status == OperationStatus::Succeeded
            && !already
            && capability::find(&self.capability).is_some_and(|c| c.effect == Effect::Mutating)
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    /// 运行失败
    Failed,
    /// 有请求被拒绝
    Denied,
    /// 有请求失败
    RequestFailed,
    /// 有操作核对不出是否已执行
    Unknown,
    Paused,
    /// 第一次出现的行为
    FirstSeen,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Run,
    Preview,
    Plan,
    /// 用户同意并启用了一个只有界面的应用
    Enable,
    Undo,
    Agent,
    /// 用户在应用的界面里做的一次操作
    Action,
    /// 没有启动运行的事：错过定时、暂停等
    Notice,
}

/// 时间线的一行。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TimelineEntry {
    pub kind: EntryKind,
    /// 展开用；合并显示时是最近一次
    pub run_id: Option<i64>,
    pub time: i64,
    pub app_id: String,
    pub app_name: String,
    pub app_version: Option<u32>,
    /// 应哪个应用的请求而运行
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    /// 用户在哪台别的设备上让它运行的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<OnDevice>,
    /// 由记录得出的事实
    pub summary: String,
    /// 应用自己的说法，仅供参考
    pub app_says: Option<String>,
    /// 用户交给 agent 的任务
    #[serde(default)]
    pub task: Option<String>,
    /// 用户在界面里点了什么：按钮上的字。内容已删除时没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// 应用说用户填得不对；不算失败
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_error: Option<String>,
    pub error: Option<String>,
    /// 至少做成了一件事、对外发出过请求，或有一件不知道做没做成；只看过东西不算。
    /// 为假时才能说“没有做”
    pub did: bool,
    pub flags: Vec<Flag>,
    /// 还能撤销的操作数
    pub undoable: usize,
    /// 还能撤销的是哪几样，如“保存的数据”
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo_kinds: Vec<String>,
    /// 收不回来的是哪几样，如“提交的内容”；撤销时它们还在
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lasting: Vec<String>,
    pub undone: usize,
    /// 合并了几次没有变化的运行
    pub merged: usize,
    /// 内容已由用户删除
    #[serde(default)]
    pub erased: bool,
    /// 这个应用后来卸载了；现在就算有同名的，也不是那一个
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uninstalled: bool,
    /// 读取网页的次数，含合并进来的运行
    #[serde(default)]
    pub net_reads: usize,
    /// 读了哪些网址；不同的运行不合并
    #[serde(skip)]
    urls: Vec<String>,
    pub in_progress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RunDetail {
    pub entry: TimelineEntry,
    /// 由什么引起
    pub cause: String,
    /// 含它请求其他应用引起的操作
    pub operations: Vec<Operation>,
    pub logs: Option<String>,
    /// 没有做完时，是谁停下的
    #[serde(skip)]
    pub(crate) stopped_by: Option<StoppedBy>,
    /// 失败时为什么；做完了，但有请求没做成而且不是代码的错时，那个请求为什么
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    /// 为它让模型修过的许愿
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<RunFix>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// SQL 条件：时间线上从 `?1` 往前的 100 条。三种记录分别用索引从新的找起，再合起来；
/// 写成 `type IN (…)` 会先把更早的全部取出来排序。
fn newest() -> String {
    let of = |kind: &str, more: &str| {
        format!(
            "SELECT * FROM (SELECT id FROM records WHERE type = '{kind}' AND id < ?1 {more}
               ORDER BY id DESC LIMIT 100)"
        )
    };
    let run = format!(
        "AND COALESCE({}, '') <> 'request'",
        field("records", "$.kind")
    );
    format!(
        "id IN ({} UNION ALL {} UNION ALL {}) ORDER BY id DESC LIMIT 100",
        of("run_start", &run),
        of("skip", ""),
        of("pause", ""),
    )
}

/// 展开时，一次运行里分开存的回复最多取回多少字节，单个多大以内才取。
const DETAIL_BYTES: u64 = 2 << 20;
const DETAIL_PART: u64 = 96 << 10;

impl Core {
    /// 一次运行，以及它的请求引起的其他应用的运行。
    pub(crate) fn run_tree(&self, run: i64) -> DbResult<Vec<i64>> {
        self.store.tx(|tx| {
            // CROSS JOIN 让 SQLite 按这个顺序找；它自己选的话会从全部运行找起
            tx.prepare_cached(
                "WITH RECURSIVE tree(id) AS (
                   SELECT ?1 UNION
                   SELECT s.id FROM tree
                     CROSS JOIN records q ON q.run_id = tree.id AND q.type = 'request'
                     CROSS JOIN records s ON s.parent_id = q.id AND s.type = 'run_start')
                 SELECT id FROM tree ORDER BY id",
            )?
            .query_map([run], |r| r.get(0))?
            .collect()
        })
    }

    pub fn operations(&self, run: i64) -> DbResult<Vec<Operation>> {
        self.operations_with(&self.run_tree(run)?, 0)
    }

    /// `runs`：见 `run_tree`。`room`：分开存的回复最多取回多少字节。
    fn operations_with(&self, runs: &[i64], mut room: u64) -> DbResult<Vec<Operation>> {
        let mut ops: BTreeMap<i64, Operation> = BTreeMap::new();
        for id in runs {
            for r in self
                .store
                .records("run_id = ?1 AND request_id IS NOT NULL ORDER BY id", [id])?
            {
                self.collect(&mut ops, r, &mut room);
            }
        }
        // 撤销的请求的 `parent_id` 就是它撤销的那个
        self.store.tx(|tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT q.id FROM records q
                 WHERE q.parent_id = ?1 AND q.type = 'request' AND {} = ?1
                 AND EXISTS(SELECT 1 FROM records r WHERE r.request_id = q.id AND (
                   (r.type = 'reply' AND {}) OR
                   (r.type = 'reconcile' AND {} = 'succeeded')))",
                field("q", "$.undo_of"),
                has_field("r", "$.reply.ok"),
                field("r", "$.status"),
            ))?;
            for o in ops.values_mut().filter(|o| o.changes()) {
                o.undone_by = stmt.query_row([o.request_id], |r| r.get(0)).optional()?;
            }
            Ok(())
        })?;
        let mut ops: Vec<_> = ops.into_values().collect();
        let removed = self.removed()?;
        for o in &mut ops {
            let past = removed.get(&o.app_id).copied().unwrap_or_default();
            o.uninstalled = o.undo_of.unwrap_or(o.request_id) <= past.uninstalled;
            o.undoable = o.changes()
                && !(o.capability == STATE_SET && o.request_id <= past.cleared)
                && !o.erased
                && o.undone_by.is_none()
                && o.undo_of.is_none()
                && capability::find(&o.capability).is_some_and(|c| c.undoable);
            o.lasting = lasting(&o.capability).is_some() && o.did();
            o.answered_on = self.answered_on(o.request_id, &o.asked)?;
        }
        Ok(ops)
    }

    fn entry(&self, start: &Record, room: u64) -> DbResult<(TimelineEntry, Vec<Operation>)> {
        let runs = self.run_tree(start.id)?;
        let ops = self.operations_with(&runs, room)?;
        let end = self
            .store
            .records("run_id = ?1 AND type = 'run_end' LIMIT 1", [start.id])?
            .pop();
        let kind: RunKind =
            serde_json::from_value(start.body["kind"].clone()).unwrap_or(RunKind::Event);
        let status: Option<RunStatus> = end
            .as_ref()
            .and_then(|e| serde_json::from_value(e.body["status"].clone()).ok());
        let mut flags = vec![];
        if matches!(status, Some(RunStatus::Failed | RunStatus::Interrupted)) {
            flags.push(Flag::Failed);
        }
        for (s, f) in [
            (OperationStatus::Denied, Flag::Denied),
            (OperationStatus::Failed, Flag::RequestFailed),
            (OperationStatus::Unknown, Flag::Unknown),
        ] {
            if ops.iter().any(|o| o.status == s && !o.looked_for_folder()) {
                flags.push(f);
            }
        }
        if self.first_seen(&runs)? {
            flags.push(Flag::FirstSeen);
        }
        if start.damaged.is_some() {
            flags.push(Flag::Unknown);
        }
        let body = &start.body;
        // 分开存的也取回来，已清理的就说已清理
        let part = |at: &str| -> Option<Value> {
            let e = end.as_ref().filter(|e| !e.erased())?;
            let v = self.store.resolve(e, at);
            Some(v.unwrap_or_else(|e| format!("（{}）", e.message).into())).filter(|v| !v.is_null())
        };
        let requested_by = match (kind, start.parent_id) {
            (RunKind::Request, Some(p)) => {
                self.store.record(p)?.and_then(|r| text(&r.body["app_id"]))
            }
            _ => None,
        };
        let mut urls: Vec<String> = ops
            .iter()
            .filter(|o| o.capability == "net.get" && o.status == OperationStatus::Succeeded)
            .map(|o| o.args["url"].as_str().unwrap_or("?").to_string())
            .collect();
        urls.sort();
        let entry = TimelineEntry {
            kind: match kind {
                RunKind::Event | RunKind::Request => EntryKind::Run,
                RunKind::Preview => EntryKind::Preview,
                RunKind::Plan => EntryKind::Plan,
                RunKind::Enable => EntryKind::Enable,
                RunKind::Undo => EntryKind::Undo,
                RunKind::Agent => EntryKind::Agent,
                RunKind::Action => EntryKind::Action,
            },
            run_id: Some(start.id),
            time: start.time,
            app_id: text(&body["app_id"]).unwrap_or_default(),
            app_name: text(&body["app_name"]).unwrap_or_default(),
            app_version: body["app_version"].as_u64().map(|v| v as u32),
            requested_by,
            device: self.device_behind(start.parent_id)?,
            summary: match &start.damaged {
                Some(_) => "这次运行的记录已损坏，读不出内容".into(),
                None if kind == RunKind::Enable => {
                    format!("启用版本 {}", body["app_version"].as_u64().unwrap_or(0))
                }
                None => summarize(kind, &ops, end.is_none()),
            } + &brought(body),
            app_says: part("/result").map(|v| match v {
                Value::String(s) => clip(&s, 300),
                v => clip(&v.to_string(), 300),
            }),
            task: self
                .store
                .resolve(start, "/task")
                .ok()
                .and_then(|t| text(&t)),
            action: (self.store.resolve(start, "/action/label").ok())
                .and_then(|l| text(&l))
                .filter(|l| !l.is_empty()),
            input_error: match end
                .as_ref()
                .is_some_and(|e| e.body["stopped_by"] == "input")
            {
                true => part("/input_error")
                    .and_then(|v| text(&v))
                    .or_else(|| Some(format!("（{ERASED}）"))),
                false => None,
            },
            error: part("/error")
                .and_then(|v| text(&v))
                .map(|e| clip(&e, 4000)),
            did: ops.iter().any(Operation::did) || body.get("brought").is_some(),
            flags,
            undoable: ops.iter().filter(|o| o.undoable).count(),
            undo_kinds: kinds(&ops, |o| o.undoable.then(|| undo_kind(&o.capability))),
            lasting: kinds(&ops, |o| lasting(&o.capability).filter(|_| o.lasting)),
            undone: ops.iter().filter(|o| o.undone_by.is_some()).count(),
            merged: 1,
            erased: start.erased(),
            uninstalled: self.is_gone(
                body["app_id"].as_str().unwrap_or_default(),
                // 撤销的是卸载前的运行，就也算那个应用的
                body["undo_of_run"].as_i64().unwrap_or(start.id),
            )?,
            net_reads: urls.len(),
            urls,
            in_progress: end.is_none(),
        };
        Ok((entry, ops))
    }

    fn first_seen(&self, runs: &[i64]) -> DbResult<bool> {
        for id in runs {
            let n: i64 = self.store.tx(|tx| {
                tx.prepare_cached("SELECT COUNT(*) FROM seen_behaviors WHERE run_id = ?1")?
                    .query_row([id], |r| r.get(0))
            })?;
            if n > 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 新的在前。`attention_first`：失败、被拒绝、第一次出现的行为排在前面。
    pub fn timeline(
        &self,
        app: Option<&str>,
        before: Option<i64>,
        limit: usize,
        attention_first: bool,
    ) -> DbResult<Vec<TimelineEntry>> {
        let mut out: Vec<TimelineEntry> = vec![];
        let mut cursor = before.unwrap_or(i64::MAX);
        // 无变化的会合并，所以多读一些；总量有上限
        for _ in 0..20 {
            // 应别的应用请求的运行平时算在对方那一行里；只看一个应用时单独列出
            let batch = match app {
                Some(a) => self.store.records(
                    &format!(
                        "{LISTED} AND {} = ?2 AND id < ?1 ORDER BY id DESC LIMIT 100",
                        app_id("records"),
                    ),
                    params![cursor, a],
                )?,
                None => self.store.records(&newest(), [cursor])?,
            };
            let done = batch.len() < 100;
            for r in batch {
                cursor = r.id;
                let e = if r.kind == RecordType::RunStart {
                    self.entry(&r, 0)?.0
                } else {
                    let e = notice(&r);
                    let uninstalled = self.is_gone(&e.app_id, r.id)?;
                    TimelineEntry {
                        uninstalled,
                        // 卸载以后又装的同名应用，不是那一个
                        app_name: match uninstalled {
                            true => e.app_id.clone(),
                            false => self.name_of(&e.app_id),
                        },
                        ..e
                    }
                };
                let quiet = is_quiet(&e);
                // 同一个应用两次有内容的运行之间，没有变化的合成一行
                let last = out.iter().rposition(|o| o.app_id == e.app_id);
                match last {
                    Some(i)
                        if quiet
                            && is_quiet(&out[i])
                            && out[i].urls == e.urls
                            && out[i].device == e.device
                            && out[i].erased == e.erased =>
                    {
                        out[i].merged += 1;
                        out[i].net_reads += e.net_reads;
                    }
                    _ if out.len() >= limit => return Ok(sorted(out, attention_first)),
                    _ => out.push(e),
                }
            }
            if done {
                break;
            }
        }
        Ok(sorted(out, attention_first))
    }

    /// 一步启用时同意了什么。
    fn agreed(&self, start: &Record) -> String {
        let with = self.store.resolve(start, "/agreed/with").ok();
        let out = match with.as_ref().and_then(Value::as_str) {
            Some(app) => format!("你启用“{app}”时看过它的权限，一起启用了它"),
            None => "你看过权限和打开时的样子，同意并启用了它".into(),
        };
        let agreed = match self.store.resolve(start, "/agreed") {
            Ok(v) => v,
            Err(e) => return format!("{out}。同意了哪些权限：{}", e.message),
        };
        let lines = |k: &str| {
            let v = agreed[k].as_array().into_iter().flatten();
            v.filter_map(Value::as_str).collect::<Vec<_>>().join("；")
        };
        let mut out = out;
        for (what, k) in [
            ("权限", "permissions"),
            ("要留意的", "risks"),
            ("一起启用的", "together"),
        ] {
            let v = lines(k);
            if !v.is_empty() {
                out += &format!("。{what}：{v}");
            }
        }
        out
    }

    pub fn run_detail(&self, run: i64) -> DbResult<Option<RunDetail>> {
        let Some(start) = self
            .store
            .record(run)?
            .filter(|r| r.kind == RecordType::RunStart)
        else {
            return Ok(None);
        };
        let (entry, mut operations) = self.entry(&start, DETAIL_BYTES)?;
        for o in &mut operations {
            if o.input_recorded == Some(false) && !o.erased && !o.uninstalled {
                o.records_input = Some(self.records_input(Some(&o.app_id))?);
            }
        }
        let cause = match start
            .parent_id
            .map(|p| self.store.record(p))
            .transpose()?
            .flatten()
        {
            Some(p) if p.kind == RecordType::Event => {
                let payload = &p.body["payload"];
                let cause = match p.body["type"].as_str().unwrap_or_default() {
                    "timer" => match payload["missed"].as_u64().unwrap_or(0) {
                        0 => "定时".into(),
                        n => format!("定时（之前错过 {n} 次，补这一次）"),
                    },
                    "manual" => "手动触发".into(),
                    // 从账本里删掉内容后就没有数目了
                    FS_ADDED if p.body["source"] == "manual/main" => {
                        "手动触发（文件夹里现有的文件）".into()
                    }
                    FS_ADDED => match self.store.resolve(&p, "/payload") {
                        Ok(Value::Object(p)) if p.contains_key("files") => format!(
                            "文件夹里出现了 {} 个新文件",
                            p["files"].as_array().map_or(0, Vec::len)
                        ),
                        _ => "文件夹里出现了新文件".into(),
                    },
                    MAIL_RECEIVED if p.body["source"] == "manual/main" => {
                        "手动触发（邮箱里最近的几封）".into()
                    }
                    MAIL_RECEIVED => match self.store.resolve(&p, "/payload") {
                        Ok(Value::Object(p)) if p.contains_key("mails") => format!(
                            "来了 {} 封新邮件",
                            p["mails"].as_array().map_or(0, Vec::len)
                        ),
                        _ => "来了新邮件".into(),
                    },
                    ui::ACTION => "你在它的界面里的操作".into(),
                    t => format!(
                        "事件 {t}（来自 {}）",
                        p.body["source"].as_str().unwrap_or("?")
                    ),
                };
                let by = p.parent_id.map(|c| self.store.record(c)).transpose()?;
                match by.flatten().filter(|c| c.body["command"] == "rerun") {
                    Some(c) => format!(
                        "你让它重新运行一次（请求 {} 当时没等到答复）；原来的原因：{cause}",
                        c.body["request"]
                    ),
                    None => cause,
                }
            }
            Some(p) if p.kind == RecordType::Request => {
                format!("{} 的请求", p.body["app_id"].as_str().unwrap_or("?"))
            }
            Some(_) if start.body["kind"] == "agent" && start.erased() => "用户启动 agent".into(),
            Some(_) if start.body["kind"] == "agent" => format!(
                "用户启动 agent；工作目录 {}；对话 {}",
                start.body["workdir"].as_str().unwrap_or("?"),
                start.body["conversation"].as_str().unwrap_or("?")
            ),
            Some(_) if start.body["kind"] == "enable" => self.agreed(&start),
            Some(_) => "用户的命令".into(),
            None => "原因记录已删除".into(),
        };
        let end = self
            .store
            .records("run_id = ?1 AND type = 'run_end' LIMIT 1", [run])?
            .pop();
        let logs = (end.as_ref())
            .and_then(|e| self.store.resolve(e, "/logs").ok())
            .and_then(|l| text(&l));
        let by = end.map(|e| e.body["stopped_by"].clone());
        let mut d = RunDetail {
            entry,
            cause,
            operations,
            logs,
            stopped_by: by.and_then(|b| serde_json::from_value(b).ok()),
            failure: None,
            fixes: self.fixes_of(run)?,
        };
        d.failure = self.failure_of(&start, &d)?;
        if let Some(f) = d.failure.as_mut().filter(|_| d.entry.uninstalled) {
            // 只说原因：设置、代码都不在了，没有什么可做的
            (f.code, f.advice, f.go) = (false, None, None);
        }
        Ok(Some(d))
    }
}

/// 启用时放回了应用文件带来的数据。
fn brought(start: &Value) -> String {
    match start["brought"]["items"].as_u64() {
        Some(n) => format!("，放回了应用文件里的 {n} 条数据"),
        None => String::new(),
    }
}

fn is_quiet(e: &TimelineEntry) -> bool {
    matches!(e.kind, EntryKind::Run)
        && !e.in_progress
        && e.summary.starts_with(NO_CHANGE)
        && e.flags.is_empty()
}

fn sorted(mut v: Vec<TimelineEntry>, attention_first: bool) -> Vec<TimelineEntry> {
    if attention_first {
        v.sort_by_key(|e| e.flags.is_empty()); // 稳定排序，组内仍按时间
    }
    v
}

/// 发出去就收不回来的，是什么。读网页也会发出请求，但那是平常事，只在撤销前的确认里提。
fn lasting(capability: &str) -> Option<&'static str> {
    Some(match capability {
        capability::SEND => "提交的内容",
        "notify" => "发出的通知",
        "event.emit" => "发出的事件",
        "llm.ask" => "发给模型的内容",
        _ => return None,
    })
}

/// 能撤销的，是什么。
fn undo_kind(capability: &str) -> &'static str {
    match capability {
        STATE_SET => "保存的数据",
        "remind.set" | "remind.cancel" => "定好的提醒",
        _ => "对文件的改动",
    }
}

/// 有哪几样，不重复。
fn kinds(ops: &[Operation], of: impl Fn(&Operation) -> Option<&'static str>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for k in ops.iter().filter_map(of) {
        if !out.iter().any(|x| x == k) {
            out.push(k.into());
        }
    }
    out
}

const NO_CHANGE: &str = "没有变化";

fn notice(r: &Record) -> TimelineEntry {
    let app = text(&r.body["app_id"]).unwrap_or_default();
    let reason = text(&r.body["reason"]).unwrap_or_default();
    let paused = r.kind == RecordType::Pause;
    TimelineEntry {
        kind: EntryKind::Notice,
        run_id: None,
        time: r.time,
        app_name: app.clone(),
        app_id: app,
        app_version: None,
        requested_by: None,
        device: None,
        summary: if r.body["reminder"].is_i64() {
            reminded(r)
        } else if paused {
            format!("系统暂停了这个应用：{reason}")
        } else if r.body["timers_restarted"] == true || r.body["reminders_dropped"].is_i64() {
            reason
        } else {
            match r.body["detail"].as_str() {
                Some(d) => format!("没有运行：{reason}：{d}"),
                None => format!("没有运行：{reason}"),
            }
        },
        app_says: None,
        task: None,
        action: None,
        input_error: None,
        error: None,
        did: false,
        flags: if paused { vec![Flag::Paused] } else { vec![] },
        undoable: 0,
        undo_kinds: vec![],
        lasting: vec![],
        undone: 0,
        merged: 1,
        erased: false,
        uninstalled: false,
        net_reads: 0,
        urls: vec![],
        in_progress: false,
    }
}

/// 到了时刻的提醒，见 builtin/remind.rs。
fn reminded(r: &Record) -> String {
    let b = &r.body;
    let said = |k: &str| b[k].as_str().unwrap_or_default();
    let what = match (r.erased(), said("body")) {
        (true, _) => format!("（{ERASED}）"),
        (_, "") => format!("“{}”", said("title")),
        (_, body) => format!("“{}”：{body}", said("title")),
    };
    if b["missed"] == true {
        let at = b["reminder"].as_i64().map(shown).unwrap_or_default();
        return format!("停用期间错过了 {at} 的提醒{what}");
    }
    if b["unseen"] == true && b["refused"].is_null() {
        return format!("到了定好的时刻，系统不让弹出通知，没有提醒到你{what}");
    }
    match b["refused"].as_str() {
        Some(why) => format!("到了定好的时刻，没有提醒你{what}（{why}）"),
        None if b["late"] == true => format!("提醒了你{what}（比定好的时刻晚）"),
        None => format!("提醒了你{what}"),
    }
}

/// 列一个不存在的文件夹。
pub fn no_folder(capability: &str, code: ErrorCode) -> bool {
    capability == "fs.list" && code == ErrorCode::NotFound
}

fn summarize(kind: RunKind, ops: &[Operation], running: bool) -> String {
    let count = |f: &dyn Fn(&&Operation) -> bool| ops.iter().filter(f).count();
    let mut parts = vec![];
    let previewed = count(&|o| o.status == OperationStatus::Previewed);
    if kind == RunKind::Preview {
        parts.push(format!("预演：打算做 {previewed} 件事"));
    }
    for c in capability::CAPABILITIES {
        let n = count(&|o| o.capability == c.name && o.changes());
        if n > 0 {
            let done = c.done.replace("{n}", &n.to_string());
            parts.push(if kind == RunKind::Undo {
                format!("撤销：{done}")
            } else {
                done
            });
        }
    }
    let changed = !parts.is_empty();
    for (s, t) in [
        (OperationStatus::Denied, "个请求被拒绝"),
        (OperationStatus::Failed, "个请求失败"),
        (OperationStatus::Unknown, "个操作结果未知"),
    ] {
        let n = count(&|o| o.status == s && !o.looked_for_folder());
        if n > 0 {
            parts.push(format!("{n} {t}"));
        }
    }
    // 不算变化，但网址参数能把数据带出去，要看得到
    let reads = count(&|o| o.capability == "net.get" && o.status == OperationStatus::Succeeded);
    if reads > 0 {
        parts.push(format!("读取网页 {reads} 次"));
    }
    // agent 读文件是平常事，次数多；应用读到的可能接着发给模型
    let files = count(&|o| {
        capability::file_content(&o.capability).is_some() && o.status == OperationStatus::Succeeded
    });
    if files > 0 && kind != RunKind::Agent {
        parts.push(format!("读取文件 {files} 次"));
    }
    let sums =
        count(&|o| o.capability == capability::CHECKSUM && o.status == OperationStatus::Succeeded);
    if sums > 0 {
        parts.push(format!("算了 {sums} 个文件的校验和"));
    }
    let asked = count(&|o| o.capability == "llm.ask" && o.status == OperationStatus::Succeeded);
    if asked > 0 {
        parts.push(format!("问了模型 {asked} 次"));
    }
    if running {
        parts.push("进行中".into());
    } else if !changed {
        parts.insert(0, NO_CHANGE.into());
    }
    parts.join("，")
}

impl Core {
    fn collect(&self, ops: &mut BTreeMap<i64, Operation>, r: Record, room: &mut u64) {
        let id = r.request_id.unwrap_or_default();
        if r.kind == RecordType::Request {
            let (b, omitted, purged) = self.fetch(&r, room);
            let erased = r.erased();
            let capability = text(&b["capability"]).unwrap_or_default();
            let bad = b["bad_args"].as_str();
            let summary = match (&r.damaged, bad) {
                (Some(_), _) => "记录已损坏，读不出内容".into(),
                _ if erased => ERASED.into(),
                (_, Some(a)) => format!("{capability} {a}"),
                _ => format!("{capability} {}", clip(&b["args"].to_string(), 500)),
            };
            ops.insert(
                id,
                Operation {
                    request_id: id,
                    run_id: r.run_id.unwrap_or_default(),
                    time: r.time,
                    app_id: text(&b["app_id"]).unwrap_or_default(),
                    contract: text(&b["contract"]["sha256"]).map(|sha256| RequestedContract {
                        title: text(&b["contract"]["title"]),
                        ours: b["contract"]["ours"] == true,
                        sha256,
                        handled_by: text(&b["provider"]["name"]),
                        by_app: text(&b["provider"]["id"]),
                        by_version: None,
                    }),
                    args: b["args"].clone(),
                    reason: text(&b["reason"]),
                    summary,
                    capability,
                    status: OperationStatus::InProgress,
                    basis: None,
                    asked: vec![],
                    answered_on: None,
                    error: None,
                    reply: None,
                    omitted,
                    purged,
                    input_recorded: (b["capability"] == "llm.ask")
                        .then(|| b["input_recorded"] == true),
                    records_input: None,
                    erased,
                    trials: 0,
                    undoable: false,
                    lasting: false,
                    uninstalled: false,
                    undone_by: None,
                    undo_of: b["undo_of"].as_i64(),
                    code: None,
                    lacks_optional: false,
                    basis_kind: None,
                    start: None,
                },
            );
            return;
        }
        let Some(o) = ops.get_mut(&id) else { return };
        if r.damaged.is_some() {
            if matches!(r.kind, RecordType::Reply | RecordType::Reconcile) {
                o.status = OperationStatus::Unknown;
                o.error = Some("记录已损坏，读不出结果".into());
            }
            return;
        }
        let b = &r.body;
        match r.kind {
            RecordType::Decision => {
                // 重定向会有第二个决定；说明以第一个为准，依据以最后一个为准
                if o.basis.is_none()
                    && let Ok(s) = self.store.resolve(&r, "/summary")
                    && let Some(s) = text(&s)
                {
                    o.summary = s;
                }
                o.basis = Basis::shown_of(&b["basis"]);
                o.basis_kind = serde_json::from_value(b["basis"]["kind"].clone()).ok();
                o.lacks_optional =
                    o.basis_kind == Some(BasisKind::Optional) && b["allowed"] == false;
                let asked = self.store.resolve(&r, "/asked").unwrap_or_default();
                o.asked = serde_json::from_value(asked).unwrap_or_default();
            }
            RecordType::Start => o.start = Some(r.id),
            RecordType::Trial => o.trials += 1,
            RecordType::Reply => {
                let error = b["reply"].get("error").map(|e| {
                    let m = self.store.resolve(&r, "/reply/error/message");
                    (e["code"] == "denied", m.ok().and_then(|m| text(&m)))
                });
                o.status = match error {
                    Some((denied, m)) => {
                        let code = b["reply"]["error"]["code"].clone();
                        o.code = serde_json::from_value(code).ok();
                        o.error = Some(m.unwrap_or_default());
                        if denied {
                            OperationStatus::Denied
                        } else if o.code == Some(ErrorCode::Uncertain) {
                            OperationStatus::Unknown
                        } else {
                            OperationStatus::Failed
                        }
                    }
                    None if b["preview"] == true => OperationStatus::Previewed,
                    None => OperationStatus::Succeeded,
                };
                self.take_reply(o, &r, room);
            }
            RecordType::Reconcile => {
                o.error = text(&b["note"]);
                self.take_reply(o, &r, room);
                o.status = match b["status"].as_str() {
                    Some("succeeded") => OperationStatus::Succeeded,
                    Some("not_executed" | "interrupted") => OperationStatus::NotExecuted,
                    _ => OperationStatus::Unknown,
                };
            }
            _ => {}
        }
    }

    fn take_reply(&self, o: &mut Operation, r: &Record, room: &mut u64) {
        let (body, omitted, purged) = self.fetch(r, room);
        o.omitted.extend(omitted);
        o.purged.extend(purged);
        o.reply = body["reply"].get("ok").cloned();
    }

    /// 记录的全文。分开存的部分，太大或放不下的、已经清理的只列出名字。
    fn fetch(&self, r: &Record, room: &mut u64) -> (Value, Vec<String>, Vec<String>) {
        let mut body = r.body.clone();
        let (mut omitted, mut purged) = (vec![], vec![]);
        for (at, c) in &r.refs {
            if c.size > DETAIL_PART || c.size > *room {
                omitted.push(dotted(at));
                continue;
            }
            match (self.store.resolve(r, at), body.pointer_mut(at)) {
                (Ok(v), Some(slot)) => {
                    *slot = v;
                    *room -= c.size;
                }
                _ => purged.push(dotted(at)),
            }
        }
        (body, omitted, purged)
    }
}

/// `/reply/ok/diff` → `reply.diff`
fn dotted(at: &str) -> String {
    let at = at.replacen("/reply/ok", "/reply", 1);
    at.trim_start_matches('/').replace('/', ".")
}
