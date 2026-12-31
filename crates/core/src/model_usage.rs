//! 问模型的记录：按谁用的合计，和每一次。只有时间、谁用的、模型、词元、花费和结果，没有内容。
//!
//! 数字来自 `model_calls` 表，和每个模型服务 24 小时的上限算的是同一份（`models.rs` 的 `usage_of`）。
//! 外部命令问的也记在里面，`service`、`config` 是空的，不算进哪个模型服务。
//! 是哪个请求、哪次许愿问的，在 `model_call_links` 表；加这张表以前的没有。

use std::{
    collections::{BTreeMap, btree_map::Entry},
    time::Instant,
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    agent::AGENT,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::DbResult,
    models::{APPROVAL, Cost, DAY, EXPLAIN, USD, WISH, add_cost},
    uninstall::Past,
};

/// 提问记多久。
const KEPT_DAYS: u32 = 90;
/// 一次取几条。
const PAGE: usize = 50;

/// 为了什么问的，和对应的记录：请求、许愿、解释，或换外观那条命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 应用自己请求的
    Request(i64),
    /// 审批这个请求
    Approval(i64),
    /// 拿这个请求的输入试问
    Trial(i64),
    Wish(i64),
    Look(i64),
    Explanation(i64),
}

impl Source {
    fn parts(self) -> (&'static str, i64) {
        match self {
            Self::Request(id) => ("request", id),
            Self::Approval(id) => ("approval", id),
            Self::Trial(id) => ("trial", id),
            Self::Wish(id) => ("wish", id),
            Self::Look(id) => (LOOK, id),
            Self::Explanation(id) => ("explanation", id),
        }
    }
    fn read(kind: &str, id: i64) -> Option<Self> {
        Some(match kind {
            "request" => Self::Request(id),
            "approval" => Self::Approval(id),
            "trial" => Self::Trial(id),
            "wish" => Self::Wish(id),
            LOOK => Self::Look(id),
            "explanation" => Self::Explanation(id),
            _ => return None,
        })
    }
}

/// 换外观用的是许愿的模型，用途也是许愿，靠它分开。
const LOOK: &str = "look";

/// 谁用的。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UsedFor {
    App,
    Wish,
    Look,
    Explain,
    Approval,
    Trial,
    /// 在“模型”里试一句
    Try,
}

/// 用途 → 谁用的，和哪个应用的。
fn used_for(what: &str, link: Option<&str>) -> (UsedFor, Option<String>) {
    let app = |rest: &str| rest.split('/').next().map(str::to_string);
    if let Some(rest) = what.strip_prefix("app:") {
        return (UsedFor::App, app(rest));
    }
    if let Some(rest) = what.strip_prefix("trial:") {
        return (UsedFor::Trial, app(rest));
    }
    let kind = match what {
        WISH if link == Some(LOOK) => UsedFor::Look,
        WISH => UsedFor::Wish,
        EXPLAIN => UsedFor::Explain,
        APPROVAL => UsedFor::Approval,
        _ => UsedFor::Try,
    };
    (kind, None)
}

/// 几次加起来。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Spent {
    pub calls: u32,
    /// 每种单位一项；不含不知道花费的
    pub costs: Vec<Cost>,
    /// 不知道花费，或只知道一部分的次数；正在问的不算
    pub unknown_cost: u32,
    /// 没有答成的，不含停止的
    pub failed: u32,
    /// 你停止、取消的，或应用停用、系统退出时断开的
    pub stopped: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Spent {
    fn add(&mut self, x: &Spent) {
        self.calls += x.calls;
        for c in &x.costs {
            add_cost(&mut self.costs, c.clone());
        }
        self.unknown_cost += x.unknown_cost;
        self.failed += x.failed;
        self.stopped += x.stopped;
        self.input_tokens += x.input_tokens;
        self.output_tokens += x.output_tokens;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsedBy {
    pub kind: UsedFor,
    /// 是应用时，它的 ID
    pub app: Option<String>,
    pub name: Option<String>,
    /// 应用已经卸载，现在没有装着同名的
    pub uninstalled: bool,
    #[serde(flatten)]
    pub spent: Spent,
}

/// 一段时间里用模型的合计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelUsage {
    pub days: u32,
    pub total: Spent,
    /// 用得多的在前
    pub used_by: Vec<UsedBy>,
    /// 其中几次是外部命令问的，不算进模型服务的上限
    pub by_command: u32,
    /// 其中几次的模型服务已经删掉了
    pub by_removed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    Running,
    Done,
    Failed,
    Stopped,
}

/// 在哪里看这一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallPlace {
    /// 动态里的一次运行
    Run(i64),
    Wish(i64),
    /// 这个应用的解释
    Explain(String),
    Look,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelCall {
    pub id: i64,
    /// 问完的时间；正在问的是开始的时间
    pub time: i64,
    pub kind: UsedFor,
    /// 哪个应用问的；审批是谁的请求，试问是谁的提问，解释是解释哪个应用
    pub app: Option<String>,
    pub name: Option<String>,
    /// 那个应用后来卸载了
    pub uninstalled: bool,
    /// 外部命令没有报告时为空
    pub model: Option<String>,
    pub by_command: bool,
    /// 都是 0 表示不知道
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// 没有表示不知道，或还没有问完
    pub cost: Option<Cost>,
    pub status: CallStatus,
    /// 没有表示看不到，原因是下面两项之一，或“试一句”
    pub place: Option<CallPlace>,
    /// 没有记下是哪一次：以前的版本问的
    pub unlinked: bool,
    /// 那次的记录已经删除
    pub deleted: bool,
    /// 那次的内容已由你删除
    pub erased: bool,
}

/// 从哪一条往更早取。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallCursor {
    /// 计时，不一定是系统时间
    pub steady: i64,
    pub id: i64,
}

/// 每一次，新的在前。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelCalls {
    pub calls: Vec<ModelCall>,
    /// 还有更早的：下一次从这里取
    pub next: Option<CallCursor>,
}

/// 外部命令问了一次。
pub(crate) struct ByCommand {
    pub model: Option<String>,
    /// 它自己报告的
    pub cost_usd: Option<f64>,
    /// 命令里写明的单次上限；没有报告时按它算
    pub max_usd: Option<f64>,
    pub failed: bool,
    pub stopped: bool,
    pub began: Instant,
}

/// 刚登记了一次提问。`time` 和 `model_calls` 里的一样：备份、升级后编号可能变，对不上的不算。
pub(crate) fn link(
    tx: &Transaction,
    call: i64,
    time: i64,
    at: i64,
    source: Option<Source>,
) -> DbResult<()> {
    let (kind, record) = source.map_or(("", 0), Source::parts);
    tx.execute(
        "INSERT OR REPLACE INTO model_call_links(call, time, at, kind, record, stopped)
         VALUES(?1, ?2, ?3, ?4, ?5, 0)",
        params![call, time, at, kind, record],
    )?;
    Ok(())
}

/// 问完了。
pub(crate) fn settle(
    tx: &Transaction,
    call: i64,
    time: i64,
    at: i64,
    stopped: bool,
) -> DbResult<()> {
    tx.execute(
        "UPDATE model_call_links SET time = ?2, at = ?3, stopped = ?4 WHERE call = ?1",
        params![call, time, at, stopped],
    )?;
    Ok(())
}

/// 没有发出去的，不算问过。
pub(crate) fn forget(tx: &Transaction, call: i64) -> DbResult<()> {
    tx.execute("DELETE FROM model_call_links WHERE call = ?1", [call])?;
    tx.execute("DELETE FROM model_calls WHERE rowid = ?1", [call])?;
    Ok(())
}

/// 清掉太早的。
pub(crate) fn prune(tx: &Transaction, now: i64) -> DbResult<()> {
    let before = now - i64::from(KEPT_DAYS) * DAY;
    tx.execute(
        "DELETE FROM model_call_links WHERE call IN (SELECT rowid FROM model_calls WHERE time < ?1)",
        [before],
    )?;
    tx.execute("DELETE FROM model_calls WHERE time < ?1", [before])?;
    Ok(())
}

/// 两张表对上。
const JOINED: &str =
    "model_calls m LEFT JOIN model_call_links l ON l.call = m.rowid AND l.time = m.time";

/// 查应用的名称和有没有卸载；同一个只查一次。
struct Apps<'a> {
    core: &'a Core,
    removed: BTreeMap<String, Past>,
    old: BTreeMap<String, String>,
    known: BTreeMap<String, Option<String>>,
}

impl<'a> Apps<'a> {
    fn new(core: &'a Core) -> CommandResult<Self> {
        let old = core.uninstalled_apps()?.into_iter();
        Ok(Self {
            core,
            removed: core.removed()?,
            old: old.map(|a| (a.app, a.name)).collect(),
            known: BTreeMap::new(),
        })
    }

    /// 名称，和是不是已经卸载。`record`：那时的一条记录；卸载以后又装的同名应用，不是那一个。
    fn get(&mut self, app: &str, record: Option<i64>) -> DbResult<(String, bool)> {
        if app == AGENT {
            return Ok(("agent 会话".into(), false));
        }
        let gone = |p: &Past| record.is_some_and(|r| r <= p.uninstalled);
        let now = match self.known.entry(app.into()) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let there = self.core.app(app)?.is_some();
                e.insert(there.then(|| self.core.name_of(app)))
            }
        };
        Ok(match now {
            Some(name) if !self.removed.get(app).is_some_and(gone) => (name.clone(), false),
            Some(_) => (app.into(), true),
            None => {
                let name = self.old.get(app).filter(|n| !n.is_empty());
                (name.cloned().unwrap_or_else(|| app.into()), true)
            }
        })
    }
}

struct Row {
    id: i64,
    steady: i64,
    at: Option<i64>,
    what: String,
    link: Option<(String, i64)>,
    stopped: bool,
    service: String,
    model: String,
    tokens: (i64, i64),
    cost: Option<Cost>,
    failed: bool,
    running: bool,
}

fn count(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

impl Core {
    /// 从哪时算起，和 24 小时的上限用同一个“现在”。
    fn usage_since(&self, days: u32) -> CommandResult<i64> {
        if !(1..=KEPT_DAYS).contains(&days) {
            let m = format!("天数要在 1 到 {KEPT_DAYS} 之间，更早的没有留");
            return Err(CommandError::new(CommandErrorCode::Invalid, m));
        }
        Ok(self.steady_now()? - i64::from(days) * DAY)
    }

    pub fn model_usage_by_source(&self, days: u32) -> CommandResult<ModelUsage> {
        let since = self.usage_since(days)?;
        let mut all: BTreeMap<(UsedFor, Option<String>), Spent> = BTreeMap::new();
        let (mut total, mut by_command, mut by_removed) = (Spent::default(), 0, 0);
        let services = self.model_services()?;
        self.store.tx(|tx| {
            let mut s = tx.prepare_cached(&format!(
                "SELECT m.use, CASE WHEN l.kind = '{LOOK}' THEN l.kind END AS link, m.service, m.unit,
                   COUNT(*), SUM(m.cost),
                   MAX(m.cost IS NOT NULL AND m.estimated), MAX(m.cost IS NOT NULL AND m.partial),
                   SUM(NOT m.running AND (m.cost IS NULL OR m.partial)),
                   SUM(m.failed AND NOT COALESCE(l.stopped, 0)), SUM(m.failed AND COALESCE(l.stopped, 0)),
                   SUM(m.input), SUM(m.output)
                 FROM {JOINED} WHERE m.time > ?1 GROUP BY m.use, link, m.service, m.unit"
            ))?;
            let mut rows = s.query([since])?;
            while let Some(r) = rows.next()? {
                let (what, link): (String, Option<String>) = (r.get(0)?, r.get(1)?);
                let service: String = r.get(2)?;
                let (estimated, partial) = (r.get(6)?, r.get(7)?);
                let unit = r.get(3)?;
                let cost = (r.get::<_, Option<f64>>(5)?).map(|amount| Cost {
                    amount,
                    unit,
                    estimated,
                    partial,
                });
                let spent = Spent {
                    calls: count(r.get(4)?),
                    costs: cost.into_iter().collect(),
                    unknown_cost: count(r.get(8)?),
                    failed: count(r.get(9)?),
                    stopped: count(r.get(10)?),
                    input_tokens: r.get::<_, i64>(11)?.max(0) as u64,
                    output_tokens: r.get::<_, i64>(12)?.max(0) as u64,
                };
                if service.is_empty() {
                    by_command += spent.calls;
                } else if !services.contains_key(&service) {
                    by_removed += spent.calls;
                }
                total.add(&spent);
                let (kind, app) = used_for(&what, link.as_deref());
                let app = app.filter(|_| kind == UsedFor::App);
                all.entry((kind, app)).or_default().add(&spent);
            }
            Ok(())
        })?;
        let mut apps = Apps::new(self)?;
        let mut used_by = vec![];
        for ((kind, app), spent) in all {
            let of = app.as_deref().map(|a| apps.get(a, None)).transpose()?;
            let (name, uninstalled) = of.map_or((None, false), |(n, gone)| (Some(n), gone));
            used_by.push(UsedBy {
                kind,
                app,
                name,
                uninstalled,
                spent,
            });
        }
        used_by.sort_by_key(|u| std::cmp::Reverse(u.spent.calls));
        Ok(ModelUsage {
            days,
            total,
            used_by,
            by_command,
            by_removed,
        })
    }

    /// 每一次，一次取一段。
    pub fn model_calls(&self, days: u32, before: Option<CallCursor>) -> CommandResult<ModelCalls> {
        let since = self.usage_since(days)?;
        let from = before.map_or((i64::MAX, i64::MAX), |c| (c.steady, c.id));
        let mut rows: Vec<Row> = self.store.tx(|tx| {
            tx.prepare_cached(&format!(
                "SELECT m.rowid, m.time, l.at, m.use, l.kind, l.record, COALESCE(l.stopped, 0),
                   m.service, m.model, m.input, m.output, m.cost, m.unit, m.estimated, m.partial,
                   m.failed, m.running
                 FROM {JOINED} WHERE m.time > ?1 AND (m.time, m.rowid) < (?2, ?3)
                 ORDER BY m.time DESC, m.rowid DESC LIMIT ?4"
            ))?
            .query_map(params![since, from.0, from.1, PAGE as i64 + 1], |r| {
                let (unit, estimated, partial) = (r.get(12)?, r.get(13)?, r.get(14)?);
                Ok(Row {
                    id: r.get(0)?,
                    steady: r.get(1)?,
                    at: r.get(2)?,
                    what: r.get(3)?,
                    link: r.get::<_, Option<String>>(4)?.zip(r.get(5)?),
                    stopped: r.get(6)?,
                    service: r.get(7)?,
                    model: r.get(8)?,
                    tokens: (r.get(9)?, r.get(10)?),
                    cost: (r.get::<_, Option<f64>>(11)?).map(|amount| Cost {
                        amount,
                        unit,
                        estimated,
                        partial,
                    }),
                    failed: r.get(15)?,
                    running: r.get(16)?,
                })
            })?
            .collect()
        })?;
        let more = rows.len() > PAGE;
        rows.truncate(PAGE);
        let next = rows.last().filter(|_| more).map(|r| CallCursor {
            steady: r.steady,
            id: r.id,
        });
        let mut apps = Apps::new(self)?;
        let calls = (rows.into_iter())
            .map(|r| self.read_call(r, &mut apps))
            .collect::<CommandResult<_>>()?;
        Ok(ModelCalls { calls, next })
    }

    fn read_call(&self, r: Row, apps: &mut Apps) -> CommandResult<ModelCall> {
        let link = r.link.as_ref().map(|(k, _)| k.as_str());
        let (kind, mut app) = used_for(&r.what, link);
        let source = r.link.as_ref().and_then(|(k, id)| Source::read(k, *id));
        let mut c = ModelCall {
            id: r.id,
            time: r.at.unwrap_or(r.steady),
            kind,
            app: None,
            name: None,
            uninstalled: false,
            by_command: r.service.is_empty(),
            model: Some(r.model).filter(|m| !m.is_empty()),
            input_tokens: r.tokens.0.max(0) as u64,
            output_tokens: r.tokens.1.max(0) as u64,
            cost: r.cost,
            status: match (r.running, r.failed, r.stopped) {
                (true, ..) => CallStatus::Running,
                (_, true, true) => CallStatus::Stopped,
                (_, true, _) => CallStatus::Failed,
                _ => CallStatus::Done,
            },
            place: None,
            unlinked: r.link.is_none() && kind != UsedFor::Try,
            deleted: false,
            erased: false,
        };
        // 应用是不是那一个，看那时的记录
        let mut record = None;
        match source {
            None => {}
            Some(Source::Request(id) | Source::Approval(id) | Source::Trial(id)) => {
                record = Some(id);
                match self.store.record(id)? {
                    Some(r) => {
                        c.erased = r.erased();
                        c.place = r.run_id.map(CallPlace::Run);
                        app = app.or_else(|| r.body["app_id"].as_str().map(Into::into));
                    }
                    None => c.deleted = true,
                }
            }
            Some(Source::Wish(id)) => match self.find_wish(id)? {
                Some(w) => (c.erased, c.place) = (w.erased, Some(CallPlace::Wish(id))),
                None => c.deleted = true,
            },
            Some(Source::Look(id)) => match self.store.record(id)? {
                Some(r) => (c.erased, c.place) = (r.erased(), Some(CallPlace::Look)),
                None => c.deleted = true,
            },
            Some(Source::Explanation(id)) => {
                record = Some(id);
                let of: Option<String> = self.store.tx(|tx| {
                    let sql = "SELECT app FROM explanations WHERE id = ?1";
                    tx.query_row(sql, [id], |r| r.get(0)).optional()
                })?;
                match of {
                    Some(a) => {
                        c.place = Some(CallPlace::Explain(a.clone()));
                        app = Some(a);
                    }
                    None => c.deleted = true,
                }
            }
        }
        if let Some(a) = app {
            let (name, gone) = apps.get(&a, record)?;
            // 解释跟着应用一起没了
            if gone && matches!(c.place, Some(CallPlace::Explain(_))) {
                (c.place, c.deleted) = (None, true);
            }
            (c.app, c.name, c.uninstalled) = (Some(a), Some(name), gone);
        }
        Ok(c)
    }

    /// 外部命令问完了一次，记进同一张表。没有启动的不要记。
    pub(crate) fn note_command(&self, what: &str, source: Source, c: ByCommand) -> DbResult<()> {
        let (steady, at) = (self.steady_now()?, self.now());
        let cost = c.cost_usd.or(c.max_usd.filter(|m| *m > 0.0));
        let ms = i64::try_from(c.began.elapsed().as_millis()).unwrap_or(i64::MAX);
        self.store.tx(|tx| {
            prune(tx, steady)?;
            tx.execute(
                "INSERT INTO model_calls(time, use, service, config, model, input, output, cost, unit, estimated, partial, ms, failed)
                 VALUES(?1, ?2, '', '', ?3, 0, 0, ?4, ?5, ?6, 0, ?7, ?8)",
                params![
                    steady,
                    what,
                    c.model.unwrap_or_default(),
                    cost,
                    USD,
                    cost.is_some() && c.cost_usd.is_none(),
                    ms,
                    c.failed || c.stopped
                ],
            )?;
            let call = tx.last_insert_rowid();
            link(tx, call, steady, at, Some(source))?;
            settle(tx, call, steady, at, c.stopped)
        })
    }
}
