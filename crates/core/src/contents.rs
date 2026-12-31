//! 账本里的内容：要不要记发给模型的、保留多久、由用户删除。
//!
//! 删除内容时记录还在：留下时间、应用、能力、结果、依据、模型、花费和记录之间的关系，
//! 其余都去掉，见 `KEEP` 和 `kept`：没写在里面的一律删掉，以后加了字段、命令忘了写也不会漏删。

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    agent::AGENT,
    capability::{self, Effect, LLM, to_value},
    command::{CommandError, CommandErrorCode, CommandResult, ItemProblem},
    core::{Core, Pending, json_column},
    ledger::{
        COLUMNS, DbResult, ERASED, LISTED, NewRecord, Record, RecordType, WAITING_EVENT, app_id,
        append, delete_unused, field, from_row, has_field,
    },
    looks,
    manifest::is_name,
    models::Cost,
    ui::glance,
    uninstall::{STATE_SET, is_cleared},
    wish::{self, Wish, WishStatus},
};

/// 删除哪些内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentScope {
    /// 一个请求，和为它做的事
    Request(i64),
    /// 一次运行，和它的请求引起的其他应用的运行、对它的撤销
    Run(i64),
    /// 一次许愿
    Wish(i64),
    /// 对一个应用的解释；不写版本是全部
    Explanations {
        app: String,
        #[serde(default)]
        version: Option<u32>,
    },
    /// 为换外观说的一句话；得到的外观还在
    Look(i64),
    /// 这个应用的（不写是全部），在这个时间（毫秒时间戳，不写是现在）以前开始的
    Many {
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        before: Option<i64>,
    },
}

/// 删了（或会删）哪些内容。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContentsReport {
    pub runs: usize,
    pub requests: usize,
    pub wishes: usize,
    /// 几次解释
    pub explanations: usize,
    /// 几次为换外观说的话
    #[serde(default)]
    pub looks: usize,
    /// 动了多少条记录
    pub records: usize,
    /// 大约多少字节
    pub bytes: u64,
    /// 其中有几项操作现在还能撤销，删了就不能
    pub undoable: usize,
    /// 它们发出的事件引起了几次别的运行，没有包括在内
    pub event_runs: usize,
    /// 其中几次运行是应别的应用的请求做的，对方不在范围里：那边的记录还留着请求的参数和给它的回复
    pub requested: usize,
    /// 没有删的一共几处
    pub skipped_total: usize,
    /// 没有删的和原因，最多列出一部分
    pub skipped: Vec<ItemProblem>,
}

/// 内容保留多久、现在占了多少。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StorageInfo {
    /// 大块内容多少天后自动清理；没有表示不按时间清理
    pub days: Option<u32>,
    /// 大块内容一共最多多少 MB，超过就清理最旧的；没有表示不限
    pub max_mb: Option<u32>,
    /// 现在有几份大块内容，一共多少字节
    pub contents: u64,
    pub bytes: u64,
    /// 整个账本文件多少字节
    pub file_bytes: u64,
    /// 刚才因此清理了几份
    pub purged: usize,
    /// 隔了很久才又运行，也可能是系统时间不对：过期的等到这个时间再清理
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_until: Option<i64>,
}

/// 许愿或解释应用时问模型的一次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WishCallContent {
    pub time: i64,
    /// 发给谁
    pub to: String,
    /// 发出去多少字节，不含固定的说明
    pub bytes: u64,
    /// 记录了发出去的完整内容；没有记录时下面两项为空
    pub input_recorded: bool,
    pub instructions: Option<String>,
    pub content: Option<String>,
    pub model: Option<String>,
    pub cost: Option<Cost>,
    /// 模型写的
    pub output: Option<String>,
    pub error: Option<String>,
    /// 为什么有的内容看不到：清理了、删除了、太大
    pub missing: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Retention {
    pub days: Option<u32>,
    max_mb: Option<u32>,
}

/// 设置表里的键。
pub(crate) const RETENTION: &str = "content_retention";
pub(crate) const RECORD_INPUT: &str = "record_input";

const DAY: i64 = 86_400_000;
/// 没有删的最多列出几处。
const MAX_SKIPPED: usize = 20;
/// 看一次许愿时最多取回多少字节的内容。
const MAX_WISH_CONTENTS: usize = 8 << 20;

fn not_ready(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, m)
}
fn not_found(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotFound, m)
}

impl Core {
    pub(crate) fn retention(&self) -> DbResult<Retention> {
        let l = self.limits();
        Ok(self.config(RETENTION)?.unwrap_or(Retention {
            days: Some(l.content_days),
            max_mb: Some(l.content_mb),
        }))
    }

    /// 按用户选的时间和总量清理大块内容。
    pub fn purge(&self) -> DbResult<usize> {
        self.purge_unanswered()?;
        self.purge_sends()?;
        let r = self.retention()?;
        self.purge_drafts(r.days)?;
        // 删不掉不耽误别的，下次再试
        if let Err(e) = self.store.expire_backup(self.steady_now()?, r.days) {
            eprintln!("{e}");
        }
        self.store.purge(
            self.now(),
            self.steady_now()?,
            r.days.map_or(i64::MAX, |d| d as i64 * DAY),
            r.max_mb.map_or(i64::MAX, |m| (m as i64) << 20),
        )
    }

    pub fn storage(&self) -> DbResult<StorageInfo> {
        let r = self.retention()?;
        let (contents, bytes, file_bytes) = self.store.size()?;
        Ok(StorageInfo {
            days: r.days,
            max_mb: r.max_mb,
            contents,
            bytes,
            file_bytes,
            purged: 0,
            waits_until: self.purge_waits()?,
        })
    }

    pub fn set_retention(
        &self,
        days: Option<u32>,
        max_mb: Option<u32>,
    ) -> CommandResult<StorageInfo> {
        let bad = |m: &str| Err(CommandError::new(CommandErrorCode::Invalid, m));
        if days.is_some_and(|d| !(1..=36_500).contains(&d)) {
            return bad("天数要在 1 到 36500 之间；不想自动清理就选“永不”");
        }
        if max_mb.is_some_and(|m| !(10..=1_000_000).contains(&m)) {
            return bad("总量要在 10 到 1000000 MB 之间；不想限制就选“不限”");
        }
        self.set_config(RETENTION, Some(json!(Retention { days, max_mb })))?;
        let purged = self.purge()?;
        self.store.checkpoint()?;
        Ok(StorageInfo {
            purged,
            ..self.storage()?
        })
    }

    /// 要不要记发给模型的完整内容：这个应用问模型时的，或许愿的（不写应用）。
    pub fn records_input(&self, app: Option<&str>) -> DbResult<bool> {
        let on: Option<BTreeSet<String>> = self.config(RECORD_INPUT)?;
        Ok(on.is_some_and(|s| s.contains(&input_key(app))))
    }

    pub fn set_records_input(&self, app: Option<&str>, on: bool) -> DbResult<()> {
        let mut all: BTreeSet<String> = self.config(RECORD_INPUT)?.unwrap_or_default();
        match on {
            true => all.insert(input_key(app)),
            false => all.remove(&input_key(app)),
        };
        self.set_config(RECORD_INPUT, Some(json!(all)))
    }

    pub fn wish_calls(&self, id: i64) -> CommandResult<Vec<WishCallContent>> {
        self.wish(id)?;
        self.calls_of(id, "wish")
    }

    pub fn explanation_calls(&self, id: i64) -> CommandResult<Vec<WishCallContent>> {
        self.explanation(id)?;
        self.calls_of(id, "explain")
    }

    /// `kind`：记录类型的名字。
    fn calls_of(&self, id: i64, kind: &str) -> CommandResult<Vec<WishCallContent>> {
        let mut room = MAX_WISH_CONTENTS;
        let mut out: Vec<WishCallContent> = vec![];
        for r in self.store.records(
            "parent_id = ?1 AND type = ?2 ORDER BY id",
            params![id, kind],
        )? {
            let step = r.body["step"].as_str().unwrap_or_default();
            if step == "send" {
                out.push(WishCallContent {
                    time: r.time,
                    to: r.body["to"].as_str().unwrap_or_default().into(),
                    bytes: r.body["bytes"].as_u64().unwrap_or(0),
                    input_recorded: r.body.get("content").is_some(),
                    instructions: None,
                    content: None,
                    model: None,
                    cost: None,
                    output: None,
                    error: None,
                    missing: r.erased().then(|| ERASED.into()),
                });
            } else if step != "reply" {
                continue;
            }
            let Some(c) = out.last_mut() else { continue };
            let mut get = |at: &str| -> Option<String> {
                r.body.get(&at[1..])?;
                let size = (r.refs.iter())
                    .filter(|(p, _)| p.starts_with(at))
                    .map(|(_, c)| c.size as usize)
                    .sum::<usize>();
                if size > room {
                    c.missing = Some("太大，没有取回，导出的历史里有".into());
                    return None;
                }
                room -= size;
                match self.store.resolve(&r, at) {
                    Ok(Value::Null) => None,
                    Ok(Value::String(s)) => Some(s),
                    Ok(v) => serde_json::to_string_pretty(&v).ok(),
                    Err(e) => {
                        c.missing = Some(e.message);
                        None
                    }
                }
            };
            if step == "send" {
                (c.instructions, c.content) = (get("/instructions"), get("/content"));
            } else {
                (c.output, c.error) = (get("/output"), get("/error"));
                c.model = r.body["model"].as_str().map(Into::into);
                c.cost = serde_json::from_value(r.body["cost"].clone()).ok();
            }
        }
        Ok(out)
    }

    pub fn check_delete_contents(&self, what: &ContentScope) -> CommandResult<ContentsReport> {
        self.erase_contents(what, None)
    }

    /// `by`：用户那条命令的编号。
    pub fn delete_contents(&self, what: &ContentScope, by: i64) -> CommandResult<ContentsReport> {
        let r = self.erase_contents(what, Some(by))?;
        self.store.checkpoint()?;
        Ok(r)
    }

    /// 全部在一个事务里：选出记录，去掉内容，记账。`by` 为空时只算不改。
    fn erase_contents(
        &self,
        what: &ContentScope,
        by: Option<i64>,
    ) -> CommandResult<ContentsReport> {
        // 拿着锁，删的时候许愿不会接着进行，也不会把旧内容存回来
        let _wishes = self.wishes.0.lock().unwrap_or_else(|e| e.into_inner());
        // 也没有别的用户命令能开始或结束
        let commands = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        let running: BTreeSet<i64> = (commands.iter().copied())
            .filter(|c| Some(*c) != by)
            .collect();
        let now = self.now();
        self.store.tx(|tx| erase_in(tx, what, by, now, running))?
    }
}

/// 在调用者的事务里删除内容。要拿着 `wishes` 和 `commands` 两把锁；`running` 是正在执行的用户命令。
pub(crate) fn erase_in(
    tx: &Transaction,
    what: &ContentScope,
    by: Option<i64>,
    now: i64,
    running: BTreeSet<i64>,
) -> DbResult<CommandResult<ContentsReport>> {
    let picked = match pick(tx, what, now, running)? {
        Ok(p) => p,
        Err(e) => return Ok(Err(e)),
    };
    let report = remove(tx, &picked, by)?;
    if report.records == 0 && !matches!(what, ContentScope::Many { .. }) {
        if let Some(p) = report.skipped.first() {
            let m = format!("没有删除：{}：{}", p.summary, p.reason);
            return Ok(Err(not_ready(m)));
        }
        return Ok(Err(not_ready("它的内容已经删除过了")));
    }
    if let Some(by) = by {
        if let ContentScope::Many { app: None, before } = what {
            crate::linking::giving::forget_titles(tx, *before)?;
        }
        let body = json!({"what": what, "runs": report.runs, "requests": report.requests,
            "wishes": report.wishes, "explanations": report.explanations, "looks": report.looks,
            "records": report.records, "bytes": report.bytes, "skipped": report.skipped_total});
        let r = NewRecord::new(RecordType::ContentsDeleted, body).parent(by);
        append(tx, now, r)?;
    }
    Ok(Ok(report))
}

/// 以后装的同名应用要重新打开记录开关。
pub(crate) fn forget_input_switch(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.execute(
        "UPDATE config SET value = (SELECT json_group_array(value) FROM json_each(config.value)
           WHERE value <> ?2) WHERE key = ?1",
        [RECORD_INPUT, &input_key(Some(app))],
    )
    .map(|_| ())
}

fn input_key(app: Option<&str>) -> String {
    match app {
        Some(a) => format!("app:{a}"),
        None => "wish".into(),
    }
}

// ---------- 选出要删的 ----------

#[derive(Default)]
struct Picked {
    /// 要去掉内容的记录；不含内容的在 `remove` 里跳过
    records: BTreeSet<i64>,
    runs: BTreeSet<i64>,
    wishes: Vec<i64>,
    explanations: Vec<i64>,
    looks: Vec<i64>,
    plans: Vec<i64>,
    /// 这些运行里第一次出现的行为，不再记得
    behaviors: BTreeSet<i64>,
    event_runs: usize,
    requested: usize,
    skipped: Vec<ItemProblem>,
}

struct RunRow {
    id: i64,
    time: i64,
    app: String,
    parent: Option<i64>,
    /// `parent` 记录的类型
    parent_type: Option<String>,
    undo_of: Option<i64>,
    /// 由哪次运行的请求引起
    asked_by: Option<i64>,
    /// 执行的是哪份计划
    plan: Option<i64>,
    ended: bool,
}

/// 一份计划。
pub(crate) struct PlanRow {
    pub id: i64,
    pub app: String,
    /// 还要用：正在执行，或等着确认
    pub waiting: bool,
}

/// 一条用户命令说的是谁：内容跟着它走。
#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Run(i64),
    Wish(i64),
}

struct CommandRow {
    id: i64,
    time: i64,
    app: Option<String>,
    owner: Option<Owner>,
}

/// 全部运行、用户命令和它们之间的关系，一次读出来：批量删除时不用为每次运行查一遍。
struct Runs {
    rows: BTreeMap<i64, RunRow>,
    /// 请求 → 因它启动的运行（别的应用代做）
    of_request: BTreeMap<i64, Vec<i64>>,
    /// 运行 → 它的请求引起的运行，和对它的撤销
    next: BTreeMap<i64, Vec<i64>>,
    /// 事件 → 它启动的运行
    of_event: BTreeMap<i64, Vec<i64>>,
    /// 预演的运行 → 计划
    plans: BTreeMap<i64, PlanRow>,
    /// 还有应用没处理的事件
    waiting_events: HashSet<i64>,
    /// 用户的命令，按编号
    commands: Vec<CommandRow>,
    /// 运行 → 说它的命令，如撤销它、答复它的请求；也包括启动它的
    commands_of_run: BTreeMap<i64, Vec<i64>>,
    /// 请求 → 说它的命令
    commands_of_request: BTreeMap<i64, Vec<i64>>,
    /// 许愿 → 许愿、答复、取消的命令
    commands_of_wish: BTreeMap<i64, Vec<i64>>,
    /// 正在执行的命令
    running: BTreeSet<i64>,
    /// 运行 → 撤销它里面的请求的请求，和所在的（撤销的）运行
    undos: BTreeMap<i64, Vec<(i64, i64)>>,
    /// 运行 → 修它的许愿
    fixes: BTreeMap<i64, Vec<Wish>>,
}

/// 记录 `table` 里的一个整数；不是整数得到 NULL。
fn int(table: &str, path: &str) -> String {
    let (v, b) = (field(table, path), format!("{table}.body"));
    format!("(CASE WHEN json_valid({b}) AND json_type({b}, '{path}') = 'integer' THEN {v} END)")
}

impl Runs {
    fn load(tx: &Transaction, now: i64, running: BTreeSet<i64>) -> DbResult<Self> {
        let mut r = Self {
            rows: BTreeMap::new(),
            of_request: BTreeMap::new(),
            next: BTreeMap::new(),
            of_event: BTreeMap::new(),
            plans: waiting_plans(tx, now)?,
            waiting_events: HashSet::new(),
            commands: vec![],
            commands_of_run: BTreeMap::new(),
            commands_of_request: BTreeMap::new(),
            commands_of_wish: BTreeMap::new(),
            running,
            undos: BTreeMap::new(),
            fixes: BTreeMap::new(),
        };
        // 计划 → 预演的运行
        let mut previews: BTreeMap<i64, i64> =
            r.plans.iter().map(|(run, p)| (p.id, *run)).collect();
        let mut started: BTreeMap<i64, i64> = BTreeMap::new();
        let mut stmt = tx.prepare(&format!(
            "SELECT s.id, s.time, {}, s.parent_id, p.type, {}, p.run_id, {}, {},
               EXISTS(SELECT 1 FROM records e WHERE e.run_id = s.id AND e.type = 'run_end')
             FROM records s LEFT JOIN records p ON p.id = s.parent_id
             WHERE s.type = 'run_start' ORDER BY s.id",
            field("s", "$.app_id"),
            int("s", "$.undo_of_run"),
            int("s", "$.plan"),
            int("s", "$.preview_run"),
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(x) = rows.next()? {
            let parent_type: Option<String> = x.get(4)?;
            let by_request = parent_type.as_deref() == Some("request");
            let row = RunRow {
                id: x.get(0)?,
                time: x.get(1)?,
                app: x.get::<_, Option<String>>(2)?.unwrap_or_default(),
                parent: x.get(3)?,
                parent_type,
                undo_of: x.get(5)?,
                asked_by: x.get::<_, Option<i64>>(6)?.filter(|_| by_request),
                plan: x.get(7)?,
                ended: x.get(9)?,
            };
            match (row.parent_type.as_deref(), row.parent) {
                (Some("request"), Some(q)) => {
                    r.of_request.entry(q).or_default().push(row.id);
                    if let Some(from) = row.asked_by {
                        r.next.entry(from).or_default().push(row.id);
                    }
                }
                (Some("event"), Some(e)) => r.of_event.entry(e).or_default().push(row.id),
                (Some("command"), Some(c)) => drop(started.insert(c, row.id)),
                _ => {}
            }
            if let Some(u) = row.undo_of {
                r.next.entry(u).or_default().push(row.id);
            }
            if let (Some(plan), Some(preview)) = (row.plan, x.get::<_, Option<i64>>(8)?) {
                previews.insert(plan, preview);
            }
            r.rows.insert(row.id, row);
        }
        r.waiting_events = tx
            .prepare(&format!("SELECT id FROM records WHERE {WAITING_EVENT}"))?
            .query_map([], |x| x.get(0))?
            .collect::<DbResult<_>>()?;
        r.load_commands(tx, &previews, &started)?;
        for w in all_wishes(tx)? {
            if let Some(f) = &w.fix {
                r.fixes.entry(f.run).or_default().push(w);
            }
        }
        let mut stmt = tx.prepare(&format!(
            "SELECT o.run_id, u.id, u.run_id FROM records u JOIN records o ON o.id = u.parent_id
             WHERE u.type = 'request' AND o.type = 'request' AND {} = o.id",
            int("u", "$.undo_of")
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(x) = rows.next()? {
            if let (Some(run), Some(by)) = (x.get(0)?, x.get(2)?) {
                r.undos.entry(run).or_default().push((x.get(1)?, by));
            }
        }
        Ok(r)
    }

    fn load_commands(
        &mut self,
        tx: &Transaction,
        previews: &BTreeMap<i64, i64>,
        started: &BTreeMap<i64, i64>,
    ) -> DbResult<()> {
        let mut stmt = tx.prepare(&format!(
            "WITH c AS (SELECT id, time, {} AS name, COALESCE({}, {}) AS app, {} AS run,
                 COALESCE({}, CASE {} WHEN 'answer' THEN {} END) AS request, {} AS plan,
                 CASE WHEN EXISTS(SELECT 1 FROM wishes WHERE wishes.id = records.id) THEN records.id ELSE {} END AS wish
               FROM records WHERE type = 'command')
             SELECT c.*, q.run_id FROM c LEFT JOIN records q ON q.id = c.request ORDER BY c.id",
            field("records", "$.command"),
            field("records", "$.app"),
            field("records", "$.package.id"),
            int("records", "$.run"),
            int("records", "$.request"),
            field("records", "$.command"),
            int("records", "$.id"),
            int("records", "$.plan"),
            int("records", "$.wish"),
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(x) = rows.next()? {
            let id: i64 = x.get(0)?;
            let name: Option<String> = x.get(2)?;
            let (run, request): (Option<i64>, Option<i64>) = (x.get(4)?, x.get(5)?);
            let (plan, wish): (Option<i64>, Option<i64>) = (x.get(6)?, x.get(7)?);
            let run = (run.or(x.get(8)?))
                .or(plan.and_then(|p| previews.get(&p).copied()))
                .or(started.get(&id).copied());
            let fix = name.as_deref() == Some("fix");
            let wish = wish.or((fix || name.as_deref() == Some("wish")).then_some(id));
            let owner = run.map(Owner::Run).or(wish.map(Owner::Wish));
            if let Some(q) = request {
                self.commands_of_request.entry(q).or_default().push(id);
            }
            match owner {
                Some(Owner::Run(r)) => self.commands_of_run.entry(r).or_default().push(id),
                Some(Owner::Wish(w)) => self.commands_of_wish.entry(w).or_default().push(id),
                None => {}
            }
            // 让模型修的命令，既说的是那次运行，也开始了一次许愿
            if fix && run.is_some() {
                self.commands_of_wish.entry(id).or_default().push(id);
            }
            // 确认计划的命令，既说的是预演，也启动了执行
            if let Some(r) = started.get(&id).filter(|r| run != Some(**r)) {
                self.commands_of_run.entry(*r).or_default().push(id);
            }
            self.commands.push(CommandRow {
                id,
                time: x.get(1)?,
                app: match name.as_deref() {
                    Some("start_agent") => Some(AGENT.into()),
                    _ => x.get(3)?,
                },
                owner,
            });
        }
        Ok(())
    }

    /// 这些运行，和它们的请求引起的运行、对它们的撤销。
    fn with_next(&self, mut todo: Vec<i64>) -> BTreeSet<i64> {
        let mut all = BTreeSet::new();
        while let Some(id) = todo.pop() {
            if all.insert(id) {
                todo.extend(self.next.get(&id).into_iter().flatten());
            }
        }
        all
    }

    /// 最外层的运行：撤销以它为单位。
    fn root(&self, mut id: i64) -> i64 {
        while let Some(up) = self.rows.get(&id).and_then(|r| r.asked_by) {
            id = up;
        }
        id
    }

    fn command_running(&self, of: &BTreeMap<i64, Vec<i64>>, id: i64) -> bool {
        (of.get(&id).into_iter().flatten()).any(|c| self.running.contains(c))
    }

    /// 现在还不能删的原因。
    fn busy(&self, tx: &Transaction, runs: &BTreeSet<i64>) -> DbResult<Option<&'static str>> {
        for id in runs {
            if let Some(r) = self.rows.get(id) {
                if !r.ended {
                    return Ok(Some("还在进行"));
                }
                if r.parent.is_some_and(|p| self.waiting_events.contains(&p)) {
                    return Ok(Some("引起它的事件还有应用没处理完"));
                }
            }
            let mut fixes = self.fixes.get(id).into_iter().flatten();
            if fixes.any(|w| {
                w.status == WishStatus::Working
                    || self.command_running(&self.commands_of_wish, w.id)
            }) {
                return Ok(Some("正在拿它修应用"));
            }
            // 命令还没做完：可能刚要撤销它，或预演完了还没存下计划
            if self.command_running(&self.commands_of_run, *id) {
                return Ok(Some("还在进行"));
            }
            let root = self.root(*id);
            let undoing = (self.next.get(&root).into_iter().flatten())
                .filter_map(|u| self.rows.get(u))
                .any(|u| u.undo_of == Some(root) && !u.ended);
            if undoing || self.command_running(&self.commands_of_run, root) {
                return Ok(Some("正在撤销引起它的运行"));
            }
            if self.plans.get(id).is_some_and(|p| p.waiting) {
                return Ok(Some("预演出的计划还等着你确认，先确认或放弃"));
            }
            if !self.waiting_events.is_empty()
                && events_of(tx, "q.run_id", *id)?
                    .iter()
                    .any(|e| self.waiting_events.contains(e))
            {
                return Ok(Some("它发出的事件还有应用没处理完"));
            }
        }
        Ok(None)
    }

    fn label(&self, id: i64) -> String {
        let app = self.rows.get(&id).map_or("", |r| r.app.as_str());
        format!("{app} 的运行 {id}")
    }
}

/// 预演的运行 → 计划和它是不是还要用。
/// 不为启用新版本而做的预演没有“放弃”，过了一天就不算在等了。
pub(crate) fn waiting_plans(tx: &Transaction, now: i64) -> DbResult<BTreeMap<i64, PlanRow>> {
    type Row = (i64, String, String, String, Option<String>);
    let rows: Vec<Row> = tx
        .prepare(
            "SELECT p.id, p.app, p.status, p.body, a.pending
             FROM plans p LEFT JOIN apps a ON a.app = p.app",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<DbResult<_>>()?;
    let mut out = BTreeMap::new();
    for (id, app, status, body, pending) in rows {
        let body: Value = serde_json::from_str(&body).unwrap_or_default();
        let Some(run) = body["run_id"].as_i64() else {
            continue;
        };
        let waiting = match status.as_str() {
            "executing" => true,
            "ready" => {
                let pending: Option<Pending> = pending.and_then(|p| serde_json::from_str(&p).ok());
                let time: Option<i64> = tx
                    .query_row("SELECT time FROM records WHERE id = ?1", [run], |r| {
                        r.get(0)
                    })
                    .optional()?;
                pending.is_some_and(|p| to_value(&p.config) == body["config"])
                    || time.is_some_and(|t| t > now - DAY)
            }
            _ => false,
        };
        out.insert(run, PlanRow { id, app, waiting });
    }
    Ok(out)
}

/// 为换外观许愿时发出去的和收到的。
const LOOK_STEPS: &str = "SELECT id FROM records WHERE parent_id = ?1 AND type = 'look'";

fn ids(tx: &Transaction, sql: &str, id: i64) -> DbResult<Vec<i64>> {
    tx.prepare_cached(sql)?
        .query_map([id], |r| r.get(0))?
        .collect()
}

/// 请求发出的事件，和它定的提醒到时发出的记录（CROSS JOIN：从请求找起，不从全部事件找起）；`by` 是 `q.id`（一个请求）或 `q.run_id`（一次运行的全部请求）。
fn events_of(tx: &Transaction, by: &str, id: i64) -> DbResult<Vec<i64>> {
    let sql = format!(
        "SELECT e.id FROM records q CROSS JOIN records e ON e.parent_id = q.id AND e.type IN ('event', 'skip')
         WHERE {by} = ?1 AND q.type = 'request'"
    );
    ids(tx, &sql, id)
}

impl Picked {
    fn skip(&mut self, summary: String, reason: &str) {
        self.skipped.push(ItemProblem {
            summary,
            reason: reason.into(),
        });
    }

    fn add_request(&mut self, tx: &Transaction, all: &Runs, id: i64) -> DbResult<()> {
        self.records.insert(id);
        self.records
            .extend(ids(tx, "SELECT id FROM records WHERE request_id = ?1", id)?);
        self.records.extend(events_of(tx, "q.id", id)?);
        self.add_commands(tx, all, all.commands_of_request.get(&id))
    }

    /// 对这些请求的撤销：所在的运行可能不在范围里（撤销以最外层的运行为单位），只删这些请求的。
    fn add_undos(&mut self, tx: &Transaction, all: &Runs, undos: &[(i64, i64)]) -> DbResult<()> {
        for (undo, run) in undos {
            self.add_request(tx, all, *undo)?;
            // 结束的记录里列着顺便删掉的空文件夹
            self.records.extend(ids(
                tx,
                "SELECT id FROM records WHERE run_id = ?1 AND type = 'run_end'",
                *run,
            )?);
        }
        Ok(())
    }

    fn add_runs(&mut self, tx: &Transaction, all: &Runs, runs: &BTreeSet<i64>) -> DbResult<()> {
        for id in runs {
            if !self.runs.insert(*id) {
                continue;
            }
            self.behaviors.insert(*id);
            self.records
                .extend(ids(tx, "SELECT id FROM records WHERE run_id = ?1", *id)?);
            self.records.extend(events_of(tx, "q.run_id", *id)?);
            self.add_commands(tx, all, all.commands_of_run.get(id))?;
            self.add_undos(tx, all, all.undos.get(id).map_or(&[], Vec::as_slice))?;
            // 修它的许愿里有从它抄来的材料
            for w in all.fixes.get(id).into_iter().flatten() {
                self.add_wish(tx, all, w)?;
            }
            if let Some(r) = all.rows.get(id) {
                if r.parent_type.as_deref() == Some("event") {
                    self.records.extend(r.parent);
                }
                // 预演的历史已经整条删掉了，计划只能跟着执行它的运行走
                let kept = |p: &i64| {
                    all.plans
                        .iter()
                        .any(|(run, x)| x.id == *p && all.rows.contains_key(run))
                };
                self.plans.extend(r.plan.filter(|p| !kept(p)));
            }
            self.plans.extend(all.plans.get(id).map(|p| p.id));
        }
        Ok(())
    }

    fn add_commands(
        &mut self,
        tx: &Transaction,
        all: &Runs,
        commands: Option<&Vec<i64>>,
    ) -> DbResult<()> {
        for c in commands.into_iter().flatten() {
            self.add_command(tx, all, *c)?;
        }
        Ok(())
    }

    /// 用户的一条命令和它的结果。还没做完的不动：结果还没写，写下时会带着内容。
    fn add_command(&mut self, tx: &Transaction, all: &Runs, id: i64) -> DbResult<()> {
        // 命令可能已经随历史删掉了
        let there = all.commands.binary_search_by_key(&id, |c| c.id).is_ok();
        if there && !all.running.contains(&id) {
            self.records.insert(id);
            self.records.extend(ids(
                tx,
                "SELECT id FROM records WHERE parent_id = ?1 AND type = 'command_result'",
                id,
            )?);
        }
        Ok(())
    }

    /// 返回不能删的原因。
    fn add_wish(
        &mut self,
        tx: &Transaction,
        all: &Runs,
        w: &Wish,
    ) -> DbResult<Option<&'static str>> {
        if w.status == WishStatus::Working || all.command_running(&all.commands_of_wish, w.id) {
            return Ok(Some("还在进行"));
        }
        if self.wishes.contains(&w.id) {
            return Ok(None);
        }
        self.wishes.push(w.id);
        self.records.extend(ids(
            tx,
            "SELECT id FROM records WHERE parent_id = ?1 AND type = 'wish'",
            w.id,
        )?);
        self.add_commands(tx, all, all.commands_of_wish.get(&w.id))?;
        Ok(None)
    }
}

/// 选出一个应用（不写是全部）、一个版本（不写是全部）在 `before` 以前开始的解释。
/// 正在说的跳过。返回一共有几次。`explanations` 表里没有了、账本里还有的也算：
/// 模型的回答两处都有。
fn pick_explanations(
    tx: &Transaction,
    all: &Runs,
    p: &mut Picked,
    app: Option<&str>,
    version: Option<u32>,
    before: i64,
) -> DbResult<usize> {
    let rows: BTreeMap<i64, String> = tx
        .prepare(&format!(
            "SELECT id, app FROM explanations WHERE (?1 IS NULL OR app = ?1)
               AND (?2 IS NULL OR version = ?2) AND json_extract(body, '$.started') < ?3
             UNION ALL
             SELECT parent_id, COALESCE({0}, '') FROM records
             WHERE type = 'explain' AND parent_id IS NOT NULL AND time < ?3
               AND (?1 IS NULL OR {0} = ?1) AND (?2 IS NULL OR {1} = ?2)",
            field("records", "$.app"),
            int("records", "$.version"),
        ))?
        .query_map(params![app, version, before], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<DbResult<_>>()?;
    for (id, app) in &rows {
        if all.running.contains(id) {
            p.skip(format!("对 {app} 的解释"), "还在进行");
            continue;
        }
        if tx
            .prepare_cached("SELECT 1 FROM explanations WHERE id = ?1")?
            .exists([id])?
        {
            p.explanations.push(*id);
        }
        p.records.extend(ids(
            tx,
            "SELECT id FROM records WHERE parent_id = ?1 AND type = 'explain'",
            *id,
        )?);
        p.add_command(tx, all, *id)?;
    }
    Ok(rows.len())
}

/// 删除内容的命令会留在账本里，不能带着随便写的文字；出错说明里也不重复它。
fn bad_name() -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, "应用的名字不对")
}

fn all_wishes(tx: &Transaction) -> DbResult<Vec<Wish>> {
    tx.prepare("SELECT body FROM wishes ORDER BY id")?
        .query_map([], |r| json_column(&r.get::<_, String>(0)?))?
        .collect()
}

/// `running`：正在执行的用户命令。
fn pick(
    tx: &Transaction,
    what: &ContentScope,
    now: i64,
    running: BTreeSet<i64>,
) -> DbResult<Result<Picked, CommandError>> {
    let mut p = Picked::default();
    let mut emitted = BTreeSet::new();
    let all = Runs::load(tx, now, running)?;
    match what {
        ContentScope::Wish(id) => {
            let Some(w) = all_wishes(tx)?.into_iter().find(|w| w.id == *id) else {
                return Ok(Err(not_found("没有这次许愿")));
            };
            if let Some(why) = p.add_wish(tx, &all, &w)? {
                return Ok(Err(not_ready(format!("这次许愿{why}，不能删除内容"))));
            }
        }
        ContentScope::Run(id) => {
            if !all.rows.contains_key(id) {
                return Ok(Err(not_found("没有这次运行")));
            }
            let runs = all.with_next(vec![*id]);
            if let Some(why) = all.busy(tx, &runs)? {
                return Ok(Err(not_ready(format!("不能删除内容：{why}"))));
            }
            p.add_runs(tx, &all, &runs)?;
            for r in &runs {
                emitted.extend(events_of(tx, "q.run_id", *r)?);
            }
        }
        ContentScope::Request(id) => {
            let run: Option<i64> = tx
                .query_row(
                    "SELECT run_id FROM records WHERE id = ?1 AND type = 'request'",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(run) = run else {
                return Ok(Err(not_found("没有这个请求")));
            };
            let runs = all.with_next(all.of_request.get(id).cloned().unwrap_or_default());
            let mut check = runs.clone();
            check.insert(run);
            if let Some(why) = all.busy(tx, &check)? {
                return Ok(Err(not_ready(format!("不能删除内容：它所在的运行{why}"))));
            }
            p.add_request(tx, &all, *id)?;
            // 带上了它的参数、回复或出错信息的修
            let failed = tx
                .prepare(&format!(
                    "SELECT 1 FROM records WHERE request_id = ?1 AND type = 'reply' AND {}",
                    has_field("records", "$.reply.error")
                ))?
                .exists([id])?;
            for w in all.fixes.get(&run).into_iter().flatten() {
                let with = w.fix.iter().flat_map(|f| &f.with);
                let mut with =
                    with.filter(|x| **x == format!("op:{id}") || failed && *x == "error");
                if with.next().is_some() {
                    p.add_wish(tx, &all, w)?;
                }
            }
            let undos: Vec<(i64, i64)> = tx
                .prepare(&format!(
                    "SELECT id, run_id FROM records
                     WHERE parent_id = ?1 AND type = 'request' AND {} = ?1",
                    int("records", "$.undo_of")
                ))?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<DbResult<_>>()?;
            p.add_undos(tx, &all, &undos)?;
            p.add_runs(tx, &all, &runs)?;
            // 只知道行为第一次出现在哪次运行，不知道是哪个请求的
            p.behaviors.insert(run);
            // 计划里有同样的参数
            p.plans.extend(all.plans.get(&run).map(|p| p.id));
            emitted.extend(events_of(tx, "q.id", *id)?);
        }
        ContentScope::Explanations { app, version } => {
            if !is_name(app) {
                return Ok(Err(bad_name()));
            }
            let n = pick_explanations(tx, &all, &mut p, Some(app), *version, i64::MAX)?;
            // 没有发出去的，命令里也有问的话
            let commands: Vec<i64> = tx
                .prepare(&format!(
                    "SELECT id FROM records WHERE type = 'command' AND {} = 'explain'
                       AND {} = ?1 AND (?2 IS NULL OR {} = ?2)",
                    field("records", "$.command"),
                    field("records", "$.app"),
                    int("records", "$.version"),
                ))?
                .query_map(params![app, version], |r| r.get(0))?
                .collect::<DbResult<_>>()?;
            if n == 0 && commands.is_empty() {
                return Ok(Err(not_found("没有解释过它")));
            }
            p.add_commands(tx, &all, Some(&commands))?;
        }
        ContentScope::Look(id) => {
            if all.running.contains(id) {
                return Ok(Err(not_ready("还在进行，不能删除内容")));
            }
            let steps = ids(tx, LOOK_STEPS, *id)?;
            if steps.is_empty() && !looks::exists(tx, *id)? {
                return Ok(Err(not_found("没有这份外观")));
            }
            p.records.extend(steps);
            p.add_command(tx, &all, *id)?;
            p.looks.push(*id);
        }
        ContentScope::Many { app, before } => {
            if app.as_deref().is_some_and(|a| !is_name(a)) {
                return Ok(Err(bad_name()));
            }
            let before = before.unwrap_or(i64::MAX);
            pick_many(tx, &all, &mut p, app.as_deref(), before)?;
        }
    }
    p.event_runs = (emitted.iter())
        .flat_map(|e| all.of_event.get(e).into_iter().flatten())
        .filter(|r| !p.runs.contains(r))
        .count();
    for r in p.runs.iter().filter_map(|r| all.rows.get(r)) {
        if let Some(q) = r
            .parent
            .filter(|q| r.asked_by.is_some() && !p.records.contains(q))
        {
            let gone = format!(
                "SELECT 1 FROM records WHERE id = ?1 AND {}",
                has_field("records", "$.erased")
            );
            if !tx.prepare_cached(&gone)?.exists([q])? {
                p.requested += 1;
            }
        }
    }
    Ok(Ok(p))
}

/// 一个应用的（不写是全部）在 `before` 以前开始的。
fn pick_many(
    tx: &Transaction,
    all: &Runs,
    p: &mut Picked,
    app: Option<&str>,
    before: i64,
) -> DbResult<()> {
    let of_app = |a: &str| app.is_none_or(|x| x == a);
    for r in all.rows.values() {
        if r.time >= before || !of_app(&r.app) || p.runs.contains(&r.id) {
            continue;
        }
        let runs = all.with_next(vec![r.id]);
        match all.busy(tx, &runs)? {
            Some(why) => p.skip(all.label(r.id), why),
            None => p.add_runs(tx, all, &runs)?,
        }
    }
    // 预演的历史已经整条删掉了的计划
    for (run, plan) in &all.plans {
        if of_app(&plan.app) && !all.rows.contains_key(run) {
            match plan.waiting {
                true => p.skip(format!("{} 的计划 {}", plan.app, plan.id), "还等着你确认"),
                false => p.plans.push(plan.id),
            }
        }
    }
    let mut known = BTreeSet::new();
    for w in all_wishes(tx)? {
        known.insert(w.id);
        let base = w.base.as_ref().map(|b| b.app.as_str());
        let made = w.result.as_ref().map(|r| r.app.as_str());
        let its = app.is_none() || app == base || app == made;
        if its
            && w.updated < before
            && let Some(why) = p.add_wish(tx, all, &w)?
        {
            p.skip(format!("许愿 {}", w.id), why);
        }
    }
    pick_explanations(tx, all, p, app, None, before)?;
    // 不是对哪个应用说的
    if app.is_none() {
        for s in looks::all_saved(tx)? {
            if s.time < before && !all.running.contains(&s.id) {
                p.looks.push(s.id);
            }
        }
    }
    // 说某次运行、某次许愿的命令跟着它们走，除非它们已经不在了
    for c in all.commands.iter().filter(|c| c.time < before) {
        let follows = match c.owner {
            Some(Owner::Run(r)) => all.rows.contains_key(&r),
            Some(Owner::Wish(w)) => known.contains(&w),
            None => false,
        };
        if !follows && (app.is_none() || app == c.app.as_deref()) {
            p.add_command(tx, all, c.id)?;
        }
    }
    // 其余的记录：没有启动运行的原因、暂停、清理，和关系已经不在了的
    let mut stmt = tx.prepare(&format!(
        "SELECT r.id, r.type, r.run_id, r.parent_id, COALESCE({}, {}),
           EXISTS(SELECT 1 FROM records p WHERE p.id = r.parent_id)
         FROM records r WHERE r.time < ?1
           AND r.type <> 'command'",
        // 界面操作的事件写着给哪个应用；换了版本、停用了就没有运行
        field("r", "$.app_id"),
        field("r", "$.target"),
    ))?;
    let mut rows = stmt.query([before])?;
    while let Some(x) = rows.next()? {
        // 事件启动的运行没有删的，它也不删：两处内容相同
        let done = |event: i64| {
            !all.waiting_events.contains(&event)
                && (all.of_event.get(&event).into_iter().flatten()).all(|r| p.runs.contains(r))
        };
        let (id, kind): (i64, String) = (x.get(0)?, x.get(1)?);
        let (run, parent): (Option<i64>, Option<i64>) = (x.get(2)?, x.get(3)?);
        let its = match (app, run) {
            (_, Some(r)) => app.is_none() && !all.rows.contains_key(&r),
            (Some(a), _) => {
                x.get::<_, Option<String>>(4)?.as_deref() == Some(a)
                    && match kind.as_str() {
                        "event" => done(id),
                        k => ["skip", "pause"].contains(&k),
                    }
            }
            (None, _) => match kind.as_str() {
                "event" => done(id),
                "wish" => !parent.is_some_and(|w| known.contains(&w)),
                // 正在说的，还会写下回答
                "explain" | "look" => !parent.is_some_and(|c| all.running.contains(&c)),
                "command_result" => !x.get::<_, bool>(5)?,
                _ => true,
            },
        };
        if its {
            p.records.insert(id);
        }
    }
    Ok(())
}

// ---------- 去掉内容 ----------

/// 从 `body` 里只取这些位置（JSON Pointer）的。
fn only(body: &Value, at: &[&str]) -> Value {
    let mut out = json!({});
    for p in at {
        let Some(v) = body.pointer(p) else { continue };
        let mut slot = &mut out;
        for k in p[1..].split('/') {
            if slot.is_null() {
                *slot = json!({});
            }
            slot = &mut slot[k];
        }
        *slot = v.clone();
    }
    out
}

/// 各种记录删除内容后一定留下的字段（JSON Pointer）。数据库的触发器也按它把关。
/// **不在这里、也没有在 `kept` 里另外写明的，一律删掉**：新加的记录类型、字段、用户命令，
/// 忘了写也是安全的。这里只能写不含具体内容的字段（用户写的规则说明除外，它是依据）。
pub(crate) const KEEP: &[(&str, &[&str])] = &[
    (
        "event",
        &["/type", "/source", "/target", "/depth", "/deliver_to"],
    ),
    (
        "run_start",
        &[
            "/app_id",
            "/app_name",
            "/app_version",
            "/actor_id",
            "/kind",
            "/depth",
            "/plan",
            "/preview_run",
            "/undo_of_run",
            "/allow_commands",
            "/brought",
        ],
    ),
    ("run_end", &["/status", "/stopped_by"]),
    // `capability` 见 `kept`
    (
        "request",
        &[
            "/app_id",
            "/app_version",
            "/actor_id",
            "/preview",
            "/undo_of",
            "/input_recorded",
            "/contract/sha256",
            "/contract/ours",
            "/provider/id",
            "/provider/name",
        ],
    ),
    (
        "ask",
        &[
            "/capability",
            "/to",
            "/basis/kind",
            "/basis/rule_id",
            "/basis/text",
        ],
    ),
    (
        "decision",
        &["/allowed", "/basis/kind", "/basis/rule_id", "/basis/text"],
    ),
    ("start", &["/capability"]),
    ("reply", &["/preview", "/reply/error/code"]),
    ("reconcile", &["/status", "/note", "/reply/error/code"]),
    (
        "trial",
        &[
            "/service",
            "/model",
            "/ms",
            "/input_tokens",
            "/output_tokens",
            "/cost",
            "/format",
            "/error/code",
        ],
    ),
    (
        "skip",
        &[
            "/app_id",
            "/reason",
            "/timers_restarted",
            "/reminder",
            "/refused",
            "/late",
            "/missed",
            "/unseen",
            "/reminders_dropped",
        ],
    ),
    ("pause", &["/app_id", "/reason"]),
    ("command", &["/command"]),
    ("command_result", &["/status"]),
    (
        "wish",
        &[
            "/wish",
            "/step",
            "/to",
            "/bytes",
            "/sent_app",
            "/fixing",
            "/time",
            "/model",
            "/cost",
            "/counted",
            "/exit_code",
            "/status",
            "/app",
            "/version",
            "/run",
            "/with",
            "/added",
            "/spent",
            "/most",
        ],
    ),
    (
        "explain",
        &[
            "/step", "/app", "/version", "/from", "/to", "/bytes", "/model", "/cost",
        ],
    ),
    (
        "look",
        &["/step", "/id", "/to", "/bytes", "/model", "/cost"],
    ),
    ("content_purged", &["/note", "/count", "/bytes"]),
    (
        "contents_deleted",
        &[
            "/what",
            "/runs",
            "/requests",
            "/wishes",
            "/explanations",
            "/looks",
            "/records",
            "/bytes",
            "/skipped",
        ],
    ),
    ("history_deleted", &["/before", "/deleted"]),
];

/// 问模型的回复里另外留下的：模型和花费（单位是用户填的）。
pub(crate) const LLM_USED: &[&str] = &[
    "/reply/ok/model",
    "/reply/ok/input_tokens",
    "/reply/ok/output_tokens",
    "/reply/ok/cost",
];

/// 问过谁、怎么答的；理由是内容。
const ASKED: &[&str] = &["/asked/*/capability", "/asked/*/answer", "/asked/*/model"];

/// 用户命令里可以留下的：说的是谁、开还是关。只留数字、是否和权限选的那一档，应用要是合格的名字。
const COMMAND_FIELDS: &[&str] = &[
    "/version",
    "/plan",
    "/run",
    "/request",
    "/id",
    "/wish",
    "/allow",
    "/whole_run",
    "/optional",
    "/refuse",
    "/always/most",
    "/always/lasts",
    "/always/only_action",
    "/to/most",
    "/to/lasts",
    "/per_day/most",
    "/lasts",
    "/only_action",
    "/choice",
    "/on",
    "/days",
    "/keys",
    "/max_mb",
    "/before",
    "/contents",
    "/package/version",
    "/agent/allow_commands",
    "/device",
    "/rights",
];

/// 用户删除内容的命令：范围。
const WHAT: &[&str] = &[
    "/what/request",
    "/what/run",
    "/what/wish",
    "/what/look",
    "/what/explanations/app",
    "/what/explanations/version",
    "/what/many/app",
    "/what/many/before",
];

/// 一种记录里清理、删除内容之后还要留下的位置（`*` 是数组的每一项）。
/// 账本把大的部分分开存时，这些总是留在记录里。
pub(crate) fn keeps(kind: &str, b: &Value, llm: bool) -> Vec<&'static str> {
    let must = KEEP.iter().find(|(k, _)| *k == kind);
    let also: &[&str] = match kind {
        "decision" => ASKED,
        "reply" if llm => LLM_USED,
        // 用户同意了什么是依据，不随大块内容清理；用户删除内容时照样删
        "run_start" => &["/agreed"],
        _ => &[],
    };
    // 这些位置上也可能是随便写的文字；这么长的不会是名字，照内容处理
    let names: &[&[&str]] = match kind {
        "request" => &[&["/capability"]],
        "command" => &[COMMAND_FIELDS, WHAT, &["/app", "/package/id"]],
        _ => &[],
    };
    let short = |p: &&str| {
        let text = b.pointer(p).and_then(Value::as_str);
        text.is_none_or(|s| s.len() <= 200)
    };
    (must.map_or(&[][..], |k| k.1).iter())
        .chain(also)
        .chain(names.iter().copied().flatten().filter(|p| short(p)))
        .copied()
        .collect()
}

/// 读应用自己的数据的回复里另外留下的：几条、多大。
const DATA_READ: &[&str] = &["/reply/ok/count", "/reply/ok/bytes"];

/// 删除内容后一条记录还留下什么。`kind` 是记录类型的名字，`capability`：回复的是哪种请求。
fn kept(kind: &str, b: &Value, capability: &str) -> Value {
    let must = KEEP
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or(&[][..], |k| k.1);
    let mut v = only(b, must);
    match kind {
        // 系统发的，里面只有时间和应用
        // 手动运行时，也可能把文件夹里现有的文件交给它
        "event" if ["timer", "manual"].contains(&b["type"].as_str().unwrap_or("")) => {
            v["payload"] = b["payload"].clone();
        }
        "request" => {
            // 没有对上能力的请求，名字也是应用随便写的
            let c = b["capability"].as_str().unwrap_or_default();
            if b.get("bad_args").is_none() || capability::find(c).is_some() {
                v["capability"] = b["capability"].clone();
            }
        }
        "decision" => {
            if let Some(asked) = b["asked"].as_array() {
                v["asked"] = (asked.iter())
                    .map(|a| only(a, &["/capability", "/answer", "/model"]))
                    .collect();
            }
        }
        "reply" | "reconcile" => {
            if let Some(ok) = b.pointer("/reply/ok") {
                let also = match capability {
                    LLM => LLM_USED,
                    "state.list" | "state.get" => DATA_READ,
                    _ => &[],
                };
                v["reply"]["ok"] = match ok.is_object() {
                    true => only(b, also)["reply"]["ok"].clone(),
                    false => Value::Null,
                };
            }
        }
        "command" => {
            let numbers = only(b, COMMAND_FIELDS);
            for (k, x) in numbers.as_object().into_iter().flatten() {
                // 这几样的字符串都是代号
                if !x.is_string()
                    || ["choice", "lasts", "optional", "device", "rights"].contains(&k.as_str())
                {
                    v[k] = x.clone();
                }
            }
            for at in ["/app", "/package/id"] {
                if b.pointer(at).and_then(Value::as_str).is_some_and(is_name) {
                    let (first, rest) = at[1..].split_once('/').unwrap_or((&at[1..], ""));
                    match rest {
                        "" => v[first] = b[first].clone(),
                        _ => v[first][rest] = b[first][rest].clone(),
                    }
                }
            }
            if b.get("what").is_some() {
                v["what"] = only(b, WHAT)["what"].clone();
                for at in ["/what/many/app", "/what/explanations/app"] {
                    if let Some(app) = v.pointer_mut(at)
                        && !app.as_str().is_some_and(is_name)
                    {
                        *app = Value::Null;
                    }
                }
            }
        }
        _ => {}
    }
    if let Some(o) = v.as_object_mut() {
        o.retain(|_, x| !x.is_null());
    }
    v
}

/// 一个请求还能不能撤销，要看它的几条记录。
#[derive(Default)]
struct Undo {
    can: bool,
    done: bool,
    /// 撤销所需的信息还在
    data: bool,
    is_undo_of: Option<i64>,
}

fn remove(tx: &Transaction, p: &Picked, by: Option<i64>) -> DbResult<ContentsReport> {
    let mut report = ContentsReport {
        event_runs: p.event_runs,
        requested: p.requested,
        skipped_total: p.skipped.len(),
        skipped: p.skipped.iter().take(MAX_SKIPPED).cloned().collect(),
        ..Default::default()
    };
    let mut hashes: BTreeMap<String, u64> = BTreeMap::new();
    let mut undo: BTreeMap<i64, Undo> = BTreeMap::new();
    // 预览也真的改一遍再退回，这样说的和之后做的一致
    tx.execute_batch("SAVEPOINT erasing")?;
    tx.execute("INSERT INTO flags(name) VALUES('deleting_contents')", [])?;
    // 要点是从应用的数据里来的，可能就是要删的内容
    glance::forget(tx, None)?;
    let mut explained: BTreeSet<i64> = p.explanations.iter().copied().collect();
    let mut looked = BTreeSet::new();
    let asked = format!(
        "SELECT {} FROM records q WHERE q.id = ?1 AND q.type = 'request'",
        field("q", "$.capability")
    );
    for id in &p.records {
        let (r, kind, raw): (Record, String, Option<String>) = tx
            .prepare_cached(&format!("SELECT {COLUMNS} FROM records WHERE id = ?1"))?
            .query_row([id], |r| Ok((from_row(r)?, r.get(2)?, r.get(7).ok())))?;
        note_undo(tx, &r, &mut undo)?;
        let raw = raw.unwrap_or_default();
        // 坏的记录也尽量留下该留的
        let old = match &r.damaged {
            Some(_) => serde_json::from_str(&raw).unwrap_or(Value::Null),
            None => r.body.clone(),
        };
        if old.get("erased").is_some() {
            continue;
        }
        let capability: Option<String> = match r.request_id {
            Some(q) if kind == "reply" => tx
                .prepare_cached(&asked)?
                .query_row([q], |r| r.get(0))
                .optional()?
                .flatten(),
            _ => None,
        };
        let mut body = kept(&kind, &old, &capability.unwrap_or_default());
        // 运行和请求总要标上，界面靠它说明；别的没有东西可删就不动
        let mark = matches!(r.kind, RecordType::RunStart | RecordType::Request);
        if !mark && r.refs.is_empty() && r.damaged.is_none() && same(&body, &old) {
            continue;
        }
        let inline = (raw.len() as u64).saturating_sub(body.to_string().len() as u64);
        let apart: u64 = r.refs.values().map(|c| c.size).sum();
        // 账本不让改的（我们的错误）留着并说明，不连累别的
        if !erase(tx, *id, &mut body, by.unwrap_or(0), inline + apart)? {
            eprintln!("删除内容：账本不允许改记录 {id}（{kind}）");
            report.skipped_total += 1;
            if report.skipped.len() < MAX_SKIPPED {
                report.skipped.push(ItemProblem {
                    summary: format!("账本记录 {id}（{kind}）"),
                    reason: "账本不允许这样改，内容还在。这是 wishledger 的错误".into(),
                });
            }
            continue;
        }
        match r.kind {
            RecordType::RunStart => report.runs += 1,
            RecordType::Request => report.requests += 1,
            RecordType::Explain => explained.extend(r.parent_id),
            RecordType::Look => looked.extend(r.parent_id),
            _ => {}
        }
        report.records += 1;
        report.bytes += inline;
        for c in r.refs.values() {
            hashes.insert(c.hash.clone(), c.size);
        }
    }
    if by.is_none() {
        tx.execute_batch("ROLLBACK TO erasing")?;
    }
    tx.execute_batch("RELEASE erasing")?;
    report.bytes += hashes.values().sum::<u64>();
    let undone: BTreeSet<i64> = (undo.values())
        .filter(|u| u.done)
        .filter_map(|u| u.is_undo_of)
        .collect();
    report.undoable = (undo.iter())
        .filter(|(id, u)| {
            u.can && u.done && u.data && u.is_undo_of.is_none() && !undone.contains(id)
        })
        .count();
    for id in &p.wishes {
        let w: Wish = tx.query_row("SELECT body FROM wishes WHERE id = ?1", [id], |r| {
            json_column(&r.get::<_, String>(0)?)
        })?;
        if w.erased {
            continue;
        }
        report.wishes += 1;
        report.records += 1;
        if by.is_some() {
            tx.execute(
                "UPDATE wishes SET body = ?2 WHERE id = ?1",
                params![id, to_value(&w.without_contents()).to_string()],
            )?;
            wish::talk::erase(tx, *id)?;
        }
    }
    if by.is_some() {
        wish::draft::forget_gone(tx)?;
    }
    for id in &p.looks {
        if let Some(bytes) = looks::erase(tx, *id, by.is_some())? {
            looked.insert(*id);
            report.records += 1;
            report.bytes += bytes;
        }
    }
    report.looks = looked.len();
    // 整条去掉：什么时候问过、花了多少，账本里还有
    report.explanations = explained.len();
    report.records += p.explanations.len();
    if by.is_none() {
        return Ok(report);
    }
    for id in &p.explanations {
        tx.execute("DELETE FROM explanations WHERE id = ?1", [id])?;
    }
    tx.execute("DELETE FROM flags", [])?;
    for id in &p.plans {
        tx.execute("DELETE FROM plans WHERE id = ?1", [id])?;
    }
    for run in &p.behaviors {
        tx.prepare_cached("DELETE FROM seen_behaviors WHERE run_id = ?1")?
            .execute([run])?;
    }
    forget_rest(tx)?;
    delete_unused(tx, hashes.into_keys().collect())?;
    Ok(report)
}

/// 把一条记录换成只剩 `body` 的，标上是哪条命令删的、删了多少字节。触发器不允许就返回否。
fn erase(tx: &Transaction, id: i64, body: &mut Value, by: i64, bytes: u64) -> DbResult<bool> {
    body["erased"] = json!({"by": by, "bytes": bytes});
    let done = tx
        .prepare_cached("UPDATE records SET body = ?2, refs = NULL WHERE id = ?1")?
        .execute(params![id, body.to_string()]);
    match done {
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER =>
        {
            Ok(false)
        }
        done => done.map(|_| true),
    }
}

/// 账本以外跟着历史走的：来处已经不在的“出现过的行为”、没等到答复的请求，和“最近一次失败”里的话。
pub(crate) fn forget_rest(tx: &Transaction) -> DbResult<()> {
    tx.execute(
        "DELETE FROM seen_behaviors WHERE NOT EXISTS(
           SELECT 1 FROM records WHERE id = seen_behaviors.run_id)",
        [],
    )?;
    crate::unanswered::forget_erased(tx)?;
    let erased = format!("（{ERASED}）");
    let errors: Vec<(String, String)> = tx
        .prepare("SELECT app, last_error FROM apps WHERE last_error IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<DbResult<_>>()?;
    for (app, error) in errors.iter().filter(|(_, e)| *e != erased) {
        // 长的出错信息在账本里是分开存的，按哈希找
        let hash = crate::builtin::changes::sha256(json!(error).to_string().as_bytes());
        let still = tx
            .prepare_cached(&format!(
                "SELECT 1 FROM records s CROSS JOIN records e ON e.run_id = s.id AND e.type = 'run_end'
                 WHERE s.type = 'run_start' AND s.{LISTED} AND {} = ?1
                   AND ({} = ?2 OR instr(COALESCE(e.refs, ''), ?3) > 0)",
                app_id("s"),
                field("e", "$.error"),
            ))?
            .exists(params![app, error, hash])?;
        if !still {
            tx.execute(
                "UPDATE apps SET last_error = ?2 WHERE app = ?1",
                params![app, erased],
            )?;
        }
    }
    Ok(())
}

/// `only` 会漏掉的只有 null 和空的，所以比较时不算它们。
fn same(new: &Value, old: &Value) -> bool {
    match (new, old) {
        (Value::Object(a), Value::Object(b)) => b.iter().all(|(k, v)| match a.get(k) {
            Some(x) => same(x, v),
            None => v.is_null(),
        }),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (a, b) => a == b,
    }
}

fn note_undo(tx: &Transaction, r: &Record, all: &mut BTreeMap<i64, Undo>) -> DbResult<()> {
    let Some(id) = r.request_id else {
        return Ok(());
    };
    let u = all.entry(id).or_default();
    match r.kind {
        RecordType::Request => {
            let c = r.body["capability"].as_str().unwrap_or_default();
            // 内容已经删了的，本来就不能撤销了
            u.can = !r.erased()
                && capability::find(c).is_some_and(|c| c.undoable && c.effect == Effect::Mutating)
                && !(c == STATE_SET
                    && is_cleared(tx, r.body["app_id"].as_str().unwrap_or_default(), r.id)?);
            u.is_undo_of = r.body["undo_of"].as_i64();
        }
        RecordType::Start => {
            u.data = true;
            for c in r.refs.values() {
                u.data &= tx
                    .prepare_cached("SELECT 1 FROM contents WHERE hash = ?1")?
                    .exists([&c.hash])?;
            }
        }
        RecordType::Reply => {
            u.done = r.body.pointer("/reply/ok").is_some() && r.body["preview"] != true;
        }
        RecordType::Reconcile => u.done = r.body["status"] == "succeeded",
        _ => {}
    }
    Ok(())
}
