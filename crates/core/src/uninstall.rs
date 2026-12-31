//! 卸载应用，和清除它保存的数据。都不能恢复，所以先给用户看会怎样。
//!
//! 删掉的是会影响以后的：版本、设置、数据、计划、定时、只针对它的规则、选过的模型、解释。
//! 账本不动：做过的事仍看得到，移动过的文件仍能撤销（撤销不运行应用的代码）。
//! 以后可以装同一个 ID 的应用，所以 `removed` 表记下卸载时账本到了哪里：
//! 那之前的运行、许愿都算那个已经卸载的应用的。

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    approver::{Requester, Rule, list_rules, rules_in},
    broker::PlanItem,
    builtin::remind::forget_reminders,
    command::{CommandError, CommandErrorCode, CommandResult, Plan},
    contents::{ContentScope, ContentsReport, erase_in, forget_input_switch},
    core::{Core, find_app, json_column},
    home,
    ledger::{DbResult, LISTED, app_id},
    manifest::{Package, Scope},
    review::trigger_texts,
    ui::glance,
    unanswered::forget_app,
    watching::forget_watches,
};

pub(crate) const STATE_SET: &str = "state.set";

/// 等正在改它的许愿停下来最多多久。
const WISH_TIME: Duration = Duration::from_secs(30);

/// 应用保存的数据有多少。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppData {
    pub items: u64,
    /// 键和值一共多少字节
    pub bytes: u64,
    /// 是应用文件带来的，启用时才放回；这是导出的时间
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at: Option<i64>,
}

impl AppData {
    pub(crate) fn table(&self) -> &'static str {
        match self.exported_at {
            Some(_) => "brought_data",
            None => "app_data",
        }
    }
}

/// 应用保存的一条数据，不带内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppDataItem {
    pub key: String,
    /// 键和值一共多少字节
    pub bytes: u64,
    /// 最后改的时间；带来的数据是导出的时间
    pub time: i64,
}

/// 应用保存的数据的一页，按键排。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppDataList {
    /// 全部的
    pub all: AppData,
    pub items: Vec<AppDataItem>,
    /// 后面还有时，从哪个键之后接着列
    pub next: Option<String>,
}

/// 一条数据的内容，长的分段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppDataValue {
    pub item: AppDataItem,
    /// 文字的原样，或排好版的 JSON
    pub text: String,
    /// `text` 是文字，不是 JSON
    pub is_text: bool,
    /// 后面还有时，下一段从哪里开始
    pub next: Option<usize>,
}

/// 一次列多少条，一段多少字节，一次最多删几条。
const PAGE: usize = 200;
const PART: usize = 60_000;
const MAX_KEYS: usize = 1000;

/// 卸载之前要给用户看的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UninstallCheck {
    pub app: String,
    pub name: String,
    /// 正在启用
    pub enabled: bool,
    /// 会停掉的：什么时候运行
    pub triggers: Vec<String>,
    /// 会中止几次正在进行的运行
    pub running: usize,
    /// 会取消几个待批准的请求
    pub approvals: usize,
    /// 会作废几份等着确认的计划
    pub plans: usize,
    /// 会删掉几个版本
    pub versions: usize,
    pub data: AppData,
    /// 会删掉的规则：只针对它的，和它请求别的应用时以后都允许的
    pub rules: Vec<Rule>,
    /// 给它的几个用途单独选过模型
    pub models: usize,
    /// 会取消的：正在改它的许愿
    pub wishes: Vec<i64>,
    /// 正在解释它：花了钱，但看不到结果
    pub explaining: bool,
    /// 用到它的别的应用
    pub needed_by: Vec<NeededBy>,
    /// 选了“内容也一起删”时会删掉多少
    pub contents: ContentsReport,
    /// 标识看到的这份，卸载时要带上
    pub digest: String,
}

/// 一个应用用到了要卸载的应用的什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NeededBy {
    pub app: String,
    pub name: String,
    /// 请求它实现的能力
    pub capabilities: Vec<String>,
    /// 由它发出的事件启动
    pub events: Vec<String>,
}

/// 卸载过、现在没有装着的应用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UninstalledApp {
    pub app: String,
    pub name: String,
    /// 什么时候卸载的
    pub time: i64,
}

/// 到账本的哪条记录为止，属于已经卸载的那个应用、数据已经清除。没有过是 0。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Past {
    pub uninstalled: i64,
    pub cleared: i64,
}

fn not_ready(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, m)
}

fn past(tx: &Transaction, app: &str) -> DbResult<Past> {
    let r = tx
        .prepare_cached("SELECT uninstalled, cleared FROM removed WHERE app = ?1")?
        .query_row([app], |r| {
            Ok(Past {
                uninstalled: r.get(0)?,
                cleared: r.get(1)?,
            })
        })
        .optional()?;
    Ok(r.unwrap_or_default())
}

/// 这条记录属于已经卸载的那个应用，不是现在装着的同名的。
pub(crate) fn is_gone(tx: &Transaction, app: &str, record: i64) -> DbResult<bool> {
    Ok(record <= past(tx, app)?.uninstalled)
}

/// 这条记录之后，应用保存的数据清除过，或它卸载过。
pub(crate) fn is_cleared(tx: &Transaction, app: &str, record: i64) -> DbResult<bool> {
    Ok(record <= past(tx, app)?.cleared)
}

/// 应用保存的；还没启用时是应用文件带来的。两样不会都有：带来的只在从没启用过时有。
pub(crate) fn data_of(tx: &Transaction, app: &str) -> DbResult<AppData> {
    let count = |table: &str, time: &str| {
        tx.query_row(
            &format!(
                "SELECT COUNT(*), COALESCE(SUM(octet_length(key) + octet_length(value)), 0), {time}
                 FROM {table} WHERE app = ?1"
            ),
            [app],
            |r| {
                Ok(AppData {
                    items: r.get::<_, i64>(0)? as u64,
                    bytes: r.get::<_, i64>(1)? as u64,
                    exported_at: r.get(2)?,
                })
            },
        )
    };
    let brought = count("brought_data", "MAX(time)")?;
    match brought.items {
        0 => count("app_data", "NULL"),
        _ => Ok(brought),
    }
}

fn data_item(r: &rusqlite::Row) -> DbResult<AppDataItem> {
    Ok(AppDataItem {
        key: r.get(0)?,
        bytes: r.get::<_, i64>(1)? as u64,
        time: r.get(2)?,
    })
}

fn last_record(tx: &Transaction) -> DbResult<i64> {
    tx.query_row("SELECT COALESCE(MAX(id), 0) FROM records", [], |r| r.get(0))
}

/// 要作废的计划：它自己的，和别的应用里要由它做、经它请求、会启动它的。别的应用正在执行的不动，
/// 轮到它做的那几项会跳过（见 `execute_item`）。
fn plans_with(tx: &Transaction, app: &str) -> DbResult<Vec<i64>> {
    let all: Vec<(i64, String, String, String)> = tx
        .prepare("SELECT id, app, status, body FROM plans")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<DbResult<_>>()?;
    let mut out = vec![];
    for (id, of, status, body) in all {
        let does = |i: &PlanItem| i.app_id == app || i.askers.iter().any(|a| a.app_id == app);
        let uses = |p: Plan| p.items.iter().any(does) || p.starts.iter().any(|s| s == app);
        if of == app || (status != "executing" && uses(json_column(&body)?)) {
            out.push(id);
        }
    }
    Ok(out)
}

fn versions_of(tx: &Transaction, app: &str) -> DbResult<Vec<Package>> {
    tx.prepare("SELECT package FROM versions WHERE app = ?1 ORDER BY version")?
        .query_map([app], |r| json_column(&r.get::<_, String>(0)?))?
        .collect()
}

/// 只针对它的规则，和它请求别的应用时以后都允许的。
fn rules_for(all: Vec<Rule>, app: &str) -> Vec<Rule> {
    let asks = |r: &Requester| matches!(r, Requester::App { id, .. } if id == app);
    (all.into_iter())
        .filter(|r| r.spec.app.as_deref() == Some(app) || r.by.iter().any(asks))
        .collect()
}

/// 删掉应用除账本以外的一切，记下账本到了哪里。
pub(crate) fn remove(tx: &Transaction, app: &str, name: &str, now: i64) -> DbResult<()> {
    for id in plans_with(tx, app)? {
        tx.execute("DELETE FROM plans WHERE id = ?1", [id])?;
    }
    forget_watches(tx, app)?;
    for table in [
        "apps",
        "versions",
        "used_versions",
        "timers",
        "reminders",
        "placed_files",
        "copied_to",
        "app_data",
        "glances",
        "brought_data",
        "from_files",
        "seen_behaviors",
        "explanations",
        "app_looks",
        "selected",
        "sends",
        "sent_from",
        "auto_sends",
        "run_sends",
        "optional",
        "many_sends",
        "muted_updates",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE app = ?1"), [app])?;
    }
    tx.execute(
        "DELETE FROM auto_sends WHERE EXISTS(
           SELECT 1 FROM json_each(asked_by) WHERE json_extract(value, '$.id') = ?1)",
        [app],
    )?;
    // 看过之后才收紧的也要删，不能留给以后装的同名应用
    for r in rules_for(rules_in(tx)?, app) {
        tx.execute("DELETE FROM rules WHERE id = ?1", [r.id])?;
    }
    tx.execute(
        "DELETE FROM model_uses WHERE id = ?1 OR substr(id, 1, length(?1) + 1) = ?1 || '/'",
        [format!("app:{app}")],
    )?;
    forget_input_switch(tx, app)?;
    crate::mail::forget_sensitive(tx, app)?;
    crate::looks::forget_app(tx, app)?;
    home::forget(tx, app)?;
    forget_app(tx, app)?;
    crate::wish::talk::forget_app(tx, app)?;
    tx.execute(
        "UPDATE wishes SET body = json_set(body, '$.uninstalled', json('true'))
         WHERE json_extract(body, '$.base.app') = ?1 OR json_extract(body, '$.result.app') = ?1",
        [app],
    )?;
    crate::wish::draft::forget_gone(tx)?;
    tx.execute(
        "INSERT OR REPLACE INTO removed(app, name, time, uninstalled, cleared)
         VALUES(?1, ?2, ?3, ?4, ?4)",
        params![app, name, now, last_record(tx)?],
    )?;
    Ok(())
}

/// 正在卸载的标志：有它时应用不算启用，也不能对它做别的。
struct Leaving<'a>(&'a Core, &'a str);

impl<'a> Leaving<'a> {
    fn start(core: &'a Core, app: &'a str) -> CommandResult<Self> {
        let mut all = core.leaving.lock().unwrap_or_else(|e| e.into_inner());
        match all.insert(app.into()) {
            true => Ok(Self(core, app)),
            false => Err(not_ready(format!("正在卸载应用 {app}"))),
        }
    }
}

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        let mut all = self.0.leaving.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(self.1);
    }
}

impl Core {
    pub(crate) fn removed(&self) -> DbResult<BTreeMap<String, Past>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT app, uninstalled, cleared FROM removed")?
                .query_map([], |r| {
                    let past = Past {
                        uninstalled: r.get(1)?,
                        cleared: r.get(2)?,
                    };
                    Ok((r.get(0)?, past))
                })?
                .collect()
        })
    }

    pub(crate) fn is_gone(&self, app: &str, record: i64) -> DbResult<bool> {
        self.store.tx(|tx| is_gone(tx, app, record))
    }

    pub(crate) fn uninstalled_since(&self, app: &str, time: i64) -> DbResult<bool> {
        self.store.tx(|tx| {
            tx.query_row(
                "SELECT COUNT(*) FROM removed WHERE app = ?1 AND uninstalled > 0 AND time > ?2",
                params![app, time],
                |r| Ok(r.get::<_, i64>(0)? > 0),
            )
        })
    }

    pub fn uninstalled_apps(&self) -> CommandResult<Vec<UninstalledApp>> {
        Ok(self.store.tx(|tx| {
            tx.prepare(
                "SELECT app, name, time FROM removed
                 WHERE uninstalled > 0 AND app NOT IN (SELECT app FROM apps)
                 ORDER BY time DESC, app",
            )?
            .query_map([], |r| {
                Ok(UninstalledApp {
                    app: r.get(0)?,
                    name: r.get(1)?,
                    time: r.get(2)?,
                })
            })?
            .collect()
        })?)
    }

    pub fn app_data(&self, app: &str) -> CommandResult<AppData> {
        Ok(self.store.tx(|tx| data_of(tx, app))?)
    }

    /// `after`：从这个键之后接着列。
    pub fn app_data_list(&self, app: &str, after: Option<&str>) -> CommandResult<AppDataList> {
        self.known(app)?;
        Ok(self.store.tx(|tx| {
            let all = data_of(tx, app)?;
            let mut items: Vec<AppDataItem> = tx
                .prepare(&format!(
                    "SELECT key, octet_length(key) + octet_length(value), time FROM {}
                     WHERE app = ?1 AND (?2 IS NULL OR key > ?2) ORDER BY key LIMIT ?3",
                    all.table()
                ))?
                .query_map(params![app, after, PAGE as i64 + 1], data_item)?
                .collect::<DbResult<_>>()?;
            let more = items.len() > PAGE;
            items.truncate(PAGE);
            let next = items.last().filter(|_| more).map(|i| i.key.clone());
            Ok(AppDataList { all, items, next })
        })?)
    }

    /// `from`：上一段的 `next`，第一段是 0。
    pub fn app_data_value(&self, app: &str, key: &str, from: usize) -> CommandResult<AppDataValue> {
        self.known(app)?;
        let (item, text) = self
            .store
            .tx(|tx| {
                let table = data_of(tx, app)?.table();
                tx.query_row(
                    &format!(
                        "SELECT key, octet_length(key) + octet_length(value), time, value
                         FROM {table} WHERE app = ?1 AND key = ?2"
                    ),
                    [app, key],
                    |r| Ok((data_item(r)?, r.get::<_, String>(3)?)),
                )
                .optional()
            })?
            .ok_or_else(|| {
                CommandError::new(CommandErrorCode::NotFound, "没有这条数据，可能刚刚删掉了")
            })?;
        let value: serde_json::Value = json_column(&text)?;
        let is_text = value.is_string();
        let text = match value {
            serde_json::Value::String(s) => s,
            v => serde_json::to_string_pretty(&v).unwrap_or(text),
        };
        let (from, to) = (
            text.floor_char_boundary(from),
            text.floor_char_boundary(from.saturating_add(PART)),
        );
        Ok(AppDataValue {
            item,
            is_text,
            next: (to < text.len()).then_some(to),
            text: text[from..to].into(),
        })
    }

    /// 正在进行的运行有几次。
    fn running(&self, app: &str) -> DbResult<usize> {
        self.store.tx(|tx| {
            tx.query_row(
                &format!(
                    "SELECT COUNT(*) FROM records WHERE type = 'run_start' AND {LISTED} AND {} = ?1
                     AND NOT EXISTS(SELECT 1 FROM records e
                       WHERE e.run_id = records.id AND e.type = 'run_end')",
                    app_id("records")
                ),
                [app],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as usize)
        })
    }

    /// 正在改它的许愿。
    fn wishes_on(&self, app: &str) -> DbResult<Vec<i64>> {
        // 拿着锁看：不会漏掉正要开始的
        let _wishes = self.wishes.0.lock().unwrap_or_else(|e| e.into_inner());
        self.store.tx(|tx| {
            tx.prepare(
                "SELECT id FROM wishes WHERE json_extract(body, '$.base.app') = ?1
                   AND json_extract(body, '$.status') = 'working' ORDER BY id",
            )?
            .query_map([app], |r| r.get(0))?
            .collect()
        })
    }

    /// 请求它实现的能力、由它发出的事件启动的别的应用。
    fn needed_by(&self, app: &str) -> CommandResult<Vec<NeededBy>> {
        // 选用了它来做的
        let provides: BTreeSet<String> = (self.selections()?.into_iter())
            .filter(|(_, a)| a == app)
            .map(|(sha256, _)| sha256)
            .collect();
        let mut emits: BTreeSet<String> = BTreeSet::new();
        let configs = |a: &crate::core::AppRow| {
            let pending = a.pending.as_ref().map(|p| p.config.clone());
            a.active.clone().into_iter().chain(pending)
        };
        for c in self.app(app)?.iter().flat_map(configs) {
            if let Ok(l) = self.load_with(app, &c, true)
                && let Some(Scope::Events(e)) = l.permissions.get("event.emit")
            {
                emits.extend(e.iter().cloned());
            }
        }
        let mut out = vec![];
        for a in self.apps()?.iter().filter(|a| a.app != app) {
            let mut n = NeededBy {
                app: a.app.clone(),
                name: a.app.clone(),
                capabilities: vec![],
                events: vec![],
            };
            for c in configs(a) {
                let Some((p, _)) = self.package(&a.app, c.version)? else {
                    continue;
                };
                n.name = p.manifest.name;
                let asks = (p.contracts.iter())
                    .filter(|(k, c)| {
                        p.manifest.permissions.contains_key(*k) && provides.contains(&c.sha256())
                    })
                    .map(|(k, _)| k.clone());
                n.capabilities.extend(asks);
                let events = p.manifest.triggers.into_iter().map(|t| t.event);
                n.events.extend(events.filter(|e| emits.contains(e)));
            }
            for v in [&mut n.capabilities, &mut n.events] {
                v.sort();
                v.dedup();
            }
            if !n.capabilities.is_empty() || !n.events.is_empty() {
                out.push(n);
            }
        }
        Ok(out)
    }

    /// 除“内容也一起删”以外的。
    fn look_uninstall(&self, app: &str) -> CommandResult<UninstallCheck> {
        let gone = || {
            let m = format!("没有安装应用 {app}");
            CommandError::new(CommandErrorCode::NotFound, m)
        };
        let a = self.app(app)?.ok_or_else(gone)?;
        let version = |c: &crate::manifest::Config| c.version;
        let active = a.active.as_ref().map(version);
        let pending = a.pending.as_ref().map(|p| p.config.version);
        let (versions, data, plans, models) = self.store.tx(|tx| {
            let models: i64 = tx.query_row(
                "SELECT COUNT(*) FROM model_uses
                 WHERE id = ?1 OR substr(id, 1, length(?1) + 1) = ?1 || '/'",
                [format!("app:{app}")],
                |r| r.get(0),
            )?;
            let mut plans = 0;
            for id in plans_with(tx, app)? {
                let sql = "SELECT status = 'ready' FROM plans WHERE id = ?1";
                plans += tx.query_row(sql, [id], |r| r.get::<_, i64>(0))? as usize;
            }
            Ok((
                versions_of(tx, app)?,
                data_of(tx, app)?,
                plans,
                models as usize,
            ))
        })?;
        let manifest = |v: Option<u32>| {
            let v = v?;
            (versions.iter())
                .find(|p| p.manifest.version == v)
                .map(|p| &p.manifest)
        };
        let enabled = self.is_enabled(app);
        let settings =
            (self.app(app)?.and_then(|a| a.active)).map_or_else(BTreeMap::new, |c| c.settings);
        let rules = rules_for(list_rules(&self.store)?, app);
        let needed_by = self.needed_by(app)?;
        let seen: Vec<_> = versions.iter().map(|p| p.manifest.version).collect();
        // 会一直变的（数据、运行）不算，不然永远对不上
        let digest = json!([app, active, pending, seen, rules, needed_by]);
        let digest = Sha256::digest(digest.to_string().as_bytes());
        let explaining = {
            let all = self.explaining.0.lock().unwrap_or_else(|e| e.into_inner());
            all.contains(app)
        };
        Ok(UninstallCheck {
            app: app.into(),
            name: manifest(pending.or(active)).map_or(app.into(), |m| m.name.clone()),
            enabled,
            triggers: match manifest(active).filter(|_| enabled) {
                Some(m) => trigger_texts(m, Some(&settings)),
                None => vec![],
            },
            running: self.running(app)?,
            approvals: (self.pending_approvals().iter())
                .filter(|p| p.app == app || p.askers.iter().any(|a| a == app))
                .count(),
            plans,
            versions: versions.len(),
            data,
            rules,
            models,
            wishes: self.wishes_on(app)?,
            explaining,
            needed_by,
            contents: ContentsReport::default(),
            digest: digest.iter().take(8).map(|b| format!("{b:02x}")).collect(),
        })
    }

    pub(crate) fn uninstall_digest(&self, app: &str) -> CommandResult<String> {
        Ok(self.look_uninstall(app)?.digest)
    }

    /// 什么也不改。
    pub fn check_uninstall(&self, app: &str) -> CommandResult<UninstallCheck> {
        self.known(app)?;
        let mut c = self.look_uninstall(app)?;
        c.contents = self.uninstall_now(&c, true, None)?.unwrap_or_default();
        Ok(c)
    }

    /// 全部在一个事务里。`by` 为空时真的做一遍再退回，这样说的和之后做的一致。
    fn uninstall_now(
        &self,
        c: &UninstallCheck,
        contents: bool,
        by: Option<i64>,
    ) -> CommandResult<Option<ContentsReport>> {
        // 和删除内容一样，期间许愿不会接着进行，别的用户命令也不能开始或结束
        let _wishes = self.wishes.0.lock().unwrap_or_else(|e| e.into_inner());
        let commands = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        // 这条卸载命令自己也算：它的结果还没写
        let running: BTreeSet<i64> = commands.iter().copied().collect();
        let now = self.now();
        let what = ContentScope::Many {
            app: Some(c.app.clone()),
            before: None,
        };
        let r = self.store.tx(|tx| {
            if by.is_none() {
                tx.execute_batch("SAVEPOINT uninstalling")?;
            }
            remove(tx, &c.app, &c.name, now)?;
            let r = match contents {
                true => erase_in(tx, &what, by, now, running)?.map(Some),
                false => Ok(None),
            };
            match by {
                None => tx.execute_batch("ROLLBACK TO uninstalling; RELEASE uninstalling")?,
                Some(_) => self.fault_point("uninstalling"),
            }
            Ok(r)
        })?;
        if by.is_some() {
            self.fault_point("uninstalled");
            self.pictures.forget(&c.app);
        }
        r
    }

    /// `digest`：用户看到的那份。返回一起删掉的内容。
    pub fn uninstall(
        &self,
        app: &str,
        digest: &str,
        contents: bool,
        by: i64,
    ) -> CommandResult<Option<ContentsReport>> {
        self.known(app)?;
        let look = || -> CommandResult<UninstallCheck> {
            let c = self.look_uninstall(app)?;
            match c.digest == digest {
                true => Ok(c),
                false => Err(CommandError::new(
                    CommandErrorCode::Stale,
                    "看过之后，它的版本、规则或用到它的应用变了，没有卸载，请重新看一遍",
                )),
            }
        };
        look()?;
        let _leaving = Leaving::start(self, app)?;
        // 正在进行的运行随后中止，等着批准的请求也不再等
        self.count_stop(app);
        let until = Instant::now() + WISH_TIME;
        loop {
            let wishes = self.wishes_on(app)?;
            if wishes.is_empty() {
                break;
            }
            if Instant::now() > until {
                let m = "正在改它的许愿还没有停下来，没有卸载，过一会儿再试";
                return Err(not_ready(m));
            }
            for w in wishes {
                // 刚好做完了的取消不了：装好的新版本要让用户重新看一遍
                let _ = self.cancel_wish(w);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _actors = self.hold_actors(app)?;
        let _one = self.installing.lock().unwrap_or_else(|e| e.into_inner());
        let r = self.uninstall_now(&look()?, contents, Some(by))?;
        self.store.checkpoint()?;
        Ok(r)
    }

    /// 等它正在做的（运行、撤销）结束，期间不能开始新的。
    fn hold_actors(&self, app: &str) -> CommandResult<Vec<crate::locks::Guard<'_>>> {
        let versions = self.store.tx(|tx| versions_of(tx, app))?;
        let actors: BTreeSet<String> = (versions.iter())
            .flat_map(|p| p.manifest.actors())
            .map(|a| format!("{app}/{a}"))
            .collect();
        let chain = self.new_chain();
        (actors.iter())
            .map(|a| (self.locks.acquire(a, chain)).map_err(|_| not_ready("应用正忙")))
            .collect()
    }

    /// 清除应用保存的数据（包括带来的），或只删 `keys` 这几条。返回清除了多少。
    /// 只删几条时，以前对它的数据的改动也都不能再撤销：账本不按键分别记到了哪里。
    pub fn clear_app_data(&self, app: &str, keys: Option<&[String]>) -> CommandResult<AppData> {
        self.known(app)?;
        if keys.is_some_and(|k| k.is_empty() || k.len() > MAX_KEYS) {
            let m = format!("一次可以删 1 到 {MAX_KEYS} 条数据");
            return Err(CommandError::new(CommandErrorCode::Invalid, m));
        }
        if self.running(app)? > 0 {
            let m = "它正在运行，等它做完，或先停用它，再清除数据";
            return Err(not_ready(m));
        }
        let _actors = self.hold_actors(app)?;
        let data = self.store.tx(|tx| {
            if find_app(tx, app)?.is_none() {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            let before = data_of(tx, app)?;
            let table = before.table();
            let mut data = before;
            if let Some(keys) = keys {
                let sql = format!("DELETE FROM {table} WHERE app = ?1 AND key = ?2");
                for k in keys {
                    tx.execute(&sql, [app, k])?;
                }
                let left = data_of(tx, app)?;
                data.items -= left.items;
                data.bytes -= left.bytes;
                if data.items == 0 {
                    return Ok(data);
                }
            } else {
                tx.execute(&format!("DELETE FROM {table} WHERE app = ?1"), [app])?;
                forget_reminders(tx, app)?;
            }
            glance::forget(tx, Some(app))?;
            // 按旧的数据预演出来的，要重新预演
            for id in plans_with(tx, app)? {
                let sql = "DELETE FROM plans WHERE id = ?1 AND status <> 'executing'";
                tx.execute(sql, [id])?;
            }
            tx.execute(
                "INSERT INTO removed(app, cleared) VALUES(?1, ?2)
                 ON CONFLICT(app) DO UPDATE SET cleared = excluded.cleared",
                params![app, last_record(tx)?],
            )?;
            Ok(data)
        })?;
        self.store.checkpoint()?;
        Ok(data)
    }
}
