//! 没等到答复的请求：存下问过什么，用户之后仍能答复，并用原来的事件重新运行一次。
//!
//! 开始等的时候就存一行（`why` 为空），所以进程突然没了也还在；等到答复就删掉。
//! 批准了要重新运行的，那一行改记新事件的编号（`rerun`），运行开始时取走：只用得了一次。

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    approver::{DecideRequest, ToAsk},
    asking::PendingApproval,
    capability,
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_value::{self, AskedField, for_ledger},
    core::{Core, json_column},
    handed,
    ledger::{DbResult, Record, RecordType},
    news::SYSTEM,
    sends,
    timeline::RunDetail,
    types::Event,
    ui,
};

const DAY: i64 = 86_400_000;
/// 留多少天；内容的保留时间更短就按它。
const KEEP_DAYS: i64 = 7;
/// 每个应用最多留几个。
const MAX_PER_APP: i64 = 20;
/// 批准之后，多久以内开始的运行才算。
const GRANT_TIME: i64 = 3_600_000;
/// 最多列出几件已经做过的事。
const MAX_DONE: usize = 20;
/// 系统突然停了，没来得及写原因的。
const STOPPED: &str = "等你答复时系统停了";

/// 没等到答复的一个请求。那次运行已经结束，用户可以批准并重新运行一次。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Unanswered {
    /// 问过什么。`expires` 已经过了，不能再用 `answer` 答复
    pub request: PendingApproval,
    /// 为什么没等到
    pub why: String,
    /// 留到什么时候（毫秒时间戳）
    pub until: i64,
    /// 重新运行的是哪个应用：最外层的那个
    pub app: String,
    /// 它的哪次运行；已经不在了就没有
    pub run_id: Option<i64>,
    /// 那次运行由什么引起
    pub cause: Option<String>,
    /// 那次运行已经做了的事，重新运行会再做一遍；最多列出一部分
    pub done: Vec<String>,
    pub done_total: usize,
    /// 为什么不能直接批准，只能重新运行、到时再问
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_again: Option<String>,
    /// 为什么现在不能重新运行
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

struct Row {
    event: i64,
    why: String,
    until: i64,
    /// 从最外层到发出请求的应用
    apps: Vec<String>,
    partial: bool,
    view: PendingApproval,
}

fn stale(m: &str) -> CommandError {
    CommandError::new(CommandErrorCode::Stale, m)
}
fn not_ready(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, m)
}

/// 两次请求的这些都一样，才算完全相同。
pub(crate) fn fingerprint(q: &DecideRequest, need: &ToAsk) -> String {
    let v = json!([
        q.app_id,
        q.app_version,
        q.actor_id,
        q.askers,
        q.capability,
        // 换了约定，换了应用来做，或它换了版本，就不是同一个请求
        q.contract,
        q.args,
        q.preview.summary,
        q.preview.resources,
        q.preview.check,
        q.preview.detail,
        q.preview.truncated,
        q.permissions,
        need.rules,
    ]);
    Sha256::digest(v.to_string().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 等到了答复，或不用等了。
fn forget(tx: &Transaction, request: i64) -> DbResult<()> {
    tx.execute("DELETE FROM unanswered WHERE request_id = ?1", [request])?;
    Ok(())
}

/// 内容、历史删除之后：请求或引起它的事件不在了、内容删了的，一并删掉。
pub(crate) fn forget_erased(tx: &Transaction) -> DbResult<()> {
    let there = |id: &str| {
        format!(
            "EXISTS(SELECT 1 FROM records r WHERE r.id = {id}
               AND CASE WHEN json_valid(r.body) THEN json_type(r.body, '$.erased') IS NULL END)"
        )
    };
    tx.execute(
        &format!(
            "DELETE FROM unanswered WHERE NOT ({} AND {})",
            there("unanswered.request_id"),
            there("unanswered.event")
        ),
        [],
    )?;
    Ok(())
}

/// 卸载应用：由它发出的、由它引起的、经过它的。
pub(crate) fn forget_app(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.execute(
        "DELETE FROM unanswered WHERE EXISTS(SELECT 1 FROM json_each(apps) WHERE value = ?1)",
        [app],
    )?;
    Ok(())
}

impl Core {
    /// 开始等用户答复：先存下来。`why`：已经知道等不到，不等了。
    pub(crate) fn keep_unanswered(
        &self,
        event: i64,
        q: &DecideRequest,
        need: &ToAsk,
        p: &PendingApproval,
        why: Option<&str>,
    ) -> DbResult<()> {
        let mut view = p.clone();
        // 和账本一样：没有打开记录开关，就不存发给模型的内容
        let mut partial = p.truncated;
        if q.capability == capability::LLM && !self.records_input(Some(&q.app_id))? {
            capability::shorten_args_for_ledger(&q.capability, &mut view.args);
            view.detail.clear();
            // 有图片时逐项列着，也要换掉
            for f in &mut view.fields {
                if let Some(t) = view.args[&f.name].as_str().filter(|_| f.text.is_some()) {
                    f.text = Some(t.into());
                }
            }
            partial = true;
        }
        // 约定里写明不记账的，这里也不存
        if let Some(c) = &q.agreed {
            let args = for_ledger(c, false, &q.args);
            if args != q.args {
                let s = contract_value::shown(c, &args, &q.raw_files);
                view.args = s.args;
                // 二进制的那几项里没有原文，照样留着，看得出是哪个文件
                let kept = |f: AskedField| {
                    let old = view.fields.iter().find(|o| o.name == f.name);
                    old.filter(|o| o.binary.is_some()).cloned().unwrap_or(f)
                };
                view.fields = s.fields.into_iter().map(kept).collect();
                partial = true;
            }
        }
        if let Some(h) = handed::for_later(q) {
            view.handed = Some(h);
        }
        let mut apps = p.askers.clone();
        apps.push(q.app_id.clone());
        let days = self.storage()?.days.map_or(KEEP_DAYS, i64::from);
        let until = self.now() + days.min(KEEP_DAYS) * DAY;
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO unanswered(request_id, event, apps, fingerprint, until, partial, why, view)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    p.id,
                    event,
                    json!(apps).to_string(),
                    fingerprint(q, need),
                    until,
                    partial,
                    None::<String>,
                    json!(view).to_string()
                ],
            )?;
            Ok(())
        })?;
        match why {
            Some(why) => self.missed(p.id, why),
            None => Ok(()),
        }
    }

    /// 没等到。同样的只留这一个，第一次才提醒。
    pub(crate) fn missed(&self, request: i64, why: &str) -> DbResult<()> {
        let app = self.store.tx(|tx| {
            tx.execute(
                "UPDATE unanswered SET why = ?2 WHERE request_id = ?1",
                params![request, why],
            )?;
            let apps: Option<String> = tx
                .query_row(
                    "SELECT apps FROM unanswered WHERE request_id = ?1",
                    [request],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(apps) = apps else {
                return Ok(None);
            };
            let old = tx.execute(
                "DELETE FROM unanswered WHERE request_id < ?1 AND why IS NOT NULL AND rerun IS NULL
                   AND (apps, fingerprint) = (SELECT apps, fingerprint FROM unanswered WHERE request_id = ?1)",
                [request],
            )?;
            tx.execute(
                "DELETE FROM unanswered WHERE why IS NOT NULL AND rerun IS NULL AND request_id IN (
                   SELECT request_id FROM unanswered WHERE why IS NOT NULL AND rerun IS NULL
                     AND json_extract(apps, '$[0]') = json_extract(?1, '$[0]')
                   ORDER BY request_id DESC LIMIT -1 OFFSET ?2)",
                params![apps, MAX_PER_APP],
            )?;
            let apps: Vec<String> = json_column(&apps)?;
            Ok(apps.into_iter().next().filter(|_| old == 0))
        })?;
        if let Some(app) = app {
            self.notify(
                SYSTEM,
                "有一个请求没等到你答复",
                &format!(
                    "{}的这次运行已经结束，那件事没有做。之后可以在“待批准”里答复，让它重新运行一次",
                    self.called(&app)
                ),
                "approvals",
            );
        }
        Ok(())
    }

    /// 等到了答复：同样的旧请求也算答复过了。应用停用等不用再等的，只去掉这一个（`answered` 为否）。
    pub(crate) fn settled(&self, request: i64, answered: bool) -> DbResult<()> {
        self.store.tx(|tx| {
            if answered {
                tx.execute(
                    "DELETE FROM unanswered WHERE why IS NOT NULL AND rerun IS NULL
                       AND (apps, fingerprint) = (SELECT apps, fingerprint FROM unanswered WHERE request_id = ?1)",
                    [request],
                )?;
            }
            forget(tx, request)
        })
    }

    /// 启动时：上次还在等的，都没等到。
    pub(crate) fn miss_open(&self) -> DbResult<()> {
        let open: Vec<i64> = self.store.tx(|tx| {
            tx.prepare("SELECT request_id FROM unanswered WHERE why IS NULL ORDER BY request_id")?
                .query_map([], |r| r.get(0))?
                .collect()
        })?;
        for id in open {
            self.missed(id, STOPPED)?;
        }
        Ok(())
    }

    /// 取走用户给这个事件的批准（校验和）。
    pub(crate) fn take_grant(&self, event: i64) -> DbResult<Option<String>> {
        self.store.tx(|tx| {
            let now = self.now();
            tx.prepare_cached(
                "DELETE FROM unanswered WHERE rerun = ?1 RETURNING fingerprint, until",
            )?
            .query_row([event], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()
            .map(|g| g.filter(|(_, until)| *until > now).map(|(f, _)| f))
        })
    }

    pub(crate) fn purge_unanswered(&self) -> DbResult<()> {
        let now = self.steady_now()?;
        self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM unanswered WHERE until < ?1 AND why IS NOT NULL",
                [now],
            )?;
            Ok(())
        })
    }

    /// 这个应用因这个事件而运行的那次，有没有留着没等到答复的请求。
    pub(crate) fn has_unanswered(&self, event: i64, app: &str) -> DbResult<bool> {
        self.store.tx(|tx| {
            let now = self.now();
            tx.prepare_cached(
                "SELECT 1 FROM unanswered WHERE event = ?1 AND why IS NOT NULL
                   AND rerun IS NULL AND until > ?2 AND json_extract(apps, '$[0]') = ?3",
            )?
            .exists(params![event, now, app])
        })
    }

    /// 一个（不写是全部），新的在前。
    fn unanswered_rows(&self, request: Option<i64>) -> DbResult<Vec<Row>> {
        self.store.tx(|tx| {
            let now = self.now();
            tx.prepare_cached(
                "SELECT event, why, until, apps, partial, view FROM unanswered
                 WHERE why IS NOT NULL AND rerun IS NULL AND until > ?1
                   AND (?2 IS NULL OR request_id = ?2) ORDER BY request_id DESC",
            )?
            .query_map(params![now, request], |r| {
                Ok(Row {
                    event: r.get(0)?,
                    why: r.get(1)?,
                    until: r.get(2)?,
                    apps: json_column(&r.get::<_, String>(3)?)?,
                    partial: r.get(4)?,
                    view: json_column(&r.get::<_, String>(5)?)?,
                })
            })?
            .collect()
        })
    }

    fn unanswered_row(&self, request: i64) -> CommandResult<Row> {
        let row = self.unanswered_rows(Some(request))?.pop();
        row.ok_or_else(|| {
            CommandError::new(
                CommandErrorCode::NotFound,
                "没有这个没等到答复的请求：已经答复过、过期了，或又问过一次",
            )
        })
    }

    /// 每个应用有几个。同样的正在问，就不算：它已经在“待批准”的最前面。
    pub(crate) fn unanswered_count(&self) -> DbResult<std::collections::BTreeMap<String, usize>> {
        let mut out = std::collections::BTreeMap::new();
        let asking: Vec<i64> = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT o.request_id FROM unanswered o JOIN unanswered n
                   ON (n.apps, n.fingerprint) = (o.apps, o.fingerprint)
                 WHERE n.why IS NULL AND o.why IS NOT NULL",
            )?
            .query_map([], |r| r.get(0))?
            .collect()
        })?;
        for r in self.unanswered_rows(None)? {
            if !asking.contains(&r.view.id) {
                *out.entry(r.apps[0].clone()).or_default() += 1;
            }
        }
        Ok(out)
    }

    pub fn unanswered(&self) -> DbResult<Vec<Unanswered>> {
        self.unanswered_rows(None)?
            .into_iter()
            .map(|r| self.describe(r))
            .collect()
    }

    /// 最外层的那次运行。
    fn run_of_event(&self, event: i64, app: &str) -> DbResult<Option<RunDetail>> {
        let runs = self
            .store
            .records("parent_id = ?1 AND type = 'run_start'", [event])?;
        match runs.iter().find(|r| r.body["app_id"] == app) {
            Some(r) => self.run_detail(r.id),
            None => Ok(None),
        }
    }

    fn describe(&self, r: Row) -> DbResult<Unanswered> {
        let app = r.apps[0].clone();
        let run = self.run_of_event(r.event, &app)?;
        let done: Vec<_> = (run.iter().flat_map(|d| &d.operations))
            .filter(|o| o.did())
            .map(|o| o.summary.clone())
            .collect();
        let blocked = match self.original(r.event, &app, run.as_ref()) {
            Ok(_) => None,
            Err(e) => Some(e.message),
        };
        Ok(Unanswered {
            ask_again: r.partial.then(|| {
                let why = match r.view.truncated {
                    true => "内容太长，没有存完整",
                    false if r.view.contract.is_some() => {
                        "约定里写明有的内容不记账，所以没有存下来"
                    }
                    false => {
                        "没有打开“记录发给模型的完整内容”（在它的应用页，“用的模型”里），所以没有存下来"
                    },
                };
                why.into()
            }),
            request: r.view,
            why: r.why,
            until: r.until,
            run_id: run.as_ref().and_then(|d| d.entry.run_id),
            cause: run.map(|d| d.cause),
            done_total: done.len(),
            done: done.into_iter().take(MAX_DONE).collect(),
            app,
            blocked,
        })
    }

    /// 原来的事件和它在触发链里的层数，用来重新运行。不能重新运行就说明原因。
    fn original(
        &self,
        event: i64,
        app: &str,
        run: Option<&RunDetail>,
    ) -> CommandResult<(Event, u32)> {
        let Some(loaded) = self.load_enabled(app) else {
            return Err(not_ready("应用没有启用，或已暂停：先启用它"));
        };
        if run.is_some_and(|d| d.entry.in_progress) {
            return Err(not_ready("那次运行还没有结束，等它结束再说"));
        }
        let gone = || not_ready("引起那次运行的事件已经删除或清理了，不能重新运行");
        let whole = |r: Record| {
            let there = r.kind == RecordType::Event && r.damaged.is_none() && !r.erased();
            let body = there.then(|| self.store.resolve(&r, "").ok()).flatten()?;
            let depth = body["depth"].as_u64().unwrap_or(0) as u32;
            Some((serde_json::from_value::<Event>(body).ok()?, depth))
        };
        let (event, depth) = (self.store.record(event)?)
            .and_then(whole)
            .ok_or_else(gone)?;
        if event.event_type == ui::ACTION
            && event.payload["version"] != json!(loaded.config.version)
        {
            return Err(not_ready("应用已更新，请在它的界面里再点一次"));
        }
        if event.payload["picked"] == true && event.event_type == ui::ACTION {
            return Err(not_ready(
                "那次用了你当场选的文件，文件没有留下，请在它的界面里重新选",
            ));
        }
        let event = Event {
            target: Some(app.into()),
            ..event
        };
        Ok((event, depth))
    }

    /// 重新运行一次，等它结束。`allow`：批准这个请求；否则到时再问。
    pub(crate) fn rerun(
        &self,
        request: i64,
        digest: &str,
        allow: bool,
        parent: i64,
    ) -> CommandResult<RunDetail> {
        let r = self.unanswered_row(request)?;
        if r.view.digest != digest {
            return Err(stale("这个请求和你看到的不一样，请重新查看"));
        }
        if allow && r.partial {
            return Err(CommandError::new(
                CommandErrorCode::Invalid,
                "存下的内容不完整，不能直接批准；可以重新运行，到时再问你",
            ));
        }
        let run = self.run_of_event(r.event, &r.apps[0])?;
        let (event, depth) = self.original(r.event, &r.apps[0], run.as_ref())?;
        let now = self.now();
        let until = now + GRANT_TIME;
        // 已经往网站提交过的，重新运行时不再提交
        let origin = self.origin_of_event(r.event)?;
        self.publish_and_wait(event, parent, depth, |tx, event| {
            sends::rerun(tx, event, &r.apps[0], &origin, now)?;
            let n = tx.execute(
                "UPDATE unanswered SET rerun = ?2, until = ?3, view = 'null'
                 WHERE request_id = ?1 AND rerun IS NULL",
                params![request, event, until],
            )?;
            if n == 0 {
                // 同时点了两次：这一次不算
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            match allow {
                true => Ok(()),
                false => forget(tx, request),
            }
        })
    }

    /// 不允许：不重新运行，从列表里去掉。
    pub(crate) fn dismiss_unanswered(&self, request: i64) -> CommandResult<()> {
        self.unanswered_row(request)?;
        Ok(self.store.tx(|tx| forget(tx, request))?)
    }
}
