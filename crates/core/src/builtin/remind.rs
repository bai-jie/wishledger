//! `remind/main`：应用定好的提醒，到时刻发一条通知，不运行应用。每秒由 `scheduler.rs` 的 `tick` 调用。
//!
//! - 按系统时间。晚了一分钟以上才发的，写明原定时间；每天的错过几次只补一次。
//! - 发出和“已处理”在同一个事务里，重启后不重复。
//! - 停用、暂停或不允许提醒时先留着，到时刻不响；恢复后还没到的照常，错过的合成一条说（`held`）。
//! - 卸载、清除应用的数据、新版本不再要这项权限时，定好的都清掉。

use chrono::{DateTime, Local, NaiveDateTime, NaiveTime, TimeZone};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{BuiltinActor, Cx, Reconciled};
use crate::{
    approver::{DecideRequest, Verdict},
    capability::{RemindCancelArgs, RemindSetArgs, parse, permission_title, to_value},
    clock::GRACE_MS,
    core::{Core, LoadedApp, find_app},
    ledger::{DbResult, NewRecord, RecordType, append},
    models::DAY,
    scheduler::{at, shown},
    types::{ErrorCode, Preview, RequestError, RequestResult},
    uninstall::is_cleared,
};

pub(crate) const REMIND: &str = "remind";
/// 一个应用同时最多定几个。
const MAX: i64 = 200;
/// 最多定到多久以后；每天的，第一次最多在多久以后。
const FAR: i64 = 5 * 366 * DAY;
const FIRST: i64 = 2 * DAY;
/// 错过的合成一条通知时，列出几个。
const LISTED: usize = 5;

pub struct RemindActor;

/// 定好的一个提醒。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Reminder {
    at: i64,
    /// 每天的这个时刻，`HH:MM`
    daily: Option<String>,
    title: String,
    body: String,
}

/// 从 `old` 改成 `new`，没有就是空。
#[derive(Serialize, Deserialize)]
struct Swap {
    app: String,
    id: String,
    old: Option<Reminder>,
    new: Option<Reminder>,
}

fn local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

/// `now` 之后第一次到每天的这个时刻。
fn next_daily(time: &str, now: i64) -> Option<i64> {
    let time = NaiveTime::parse_from_str(time, "%H:%M").ok()?;
    let today = local(now)?.date_naive();
    (0..3).find_map(|n| {
        let day = today.checked_add_days(chrono::Days::new(n))?;
        Some(at(day, time)?.timestamp_millis()).filter(|t| *t > now)
    })
}

impl Reminder {
    /// 每天的发过一次就改了下一次的时间，仍然是同一个。
    fn same(&self, other: &Self) -> bool {
        self.daily == other.daily
            && self.title == other.title
            && self.body == other.body
            && (self.daily.is_some() || self.at == other.at)
    }

    fn text(&self) -> String {
        let when = match &self.daily {
            Some(t) => format!("每天 {t}，从 {} 起", shown(self.at)),
            None => shown(self.at),
        };
        let body = match self.body.is_empty() {
            true => String::new(),
            false => format!("：{}", self.body),
        };
        format!("{when} 提醒“{}”{body}", self.title)
    }
}

/// 现在的和当初看到的是一回事：一样，或当初的已经发出去了。
fn matches(now: i64, current: Option<&Reminder>, seen: Option<&Reminder>) -> bool {
    match (current, seen) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same(b),
        (None, Some(b)) => b.daily.is_none() && b.at <= now,
        (Some(_), None) => false,
    }
}

fn wrong(m: impl Into<String>) -> RequestError {
    RequestError::new(ErrorCode::InvalidArgs, m)
}

fn wanted(a: RemindSetArgs, now: i64) -> RequestResult<Reminder> {
    let time = NaiveDateTime::parse_from_str(&a.at, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(&a.at, "%Y-%m-%d %H:%M:%S"))
        .map_err(|_| wrong("at 要写成当地时间，如 2026-01-15 08:30"))?;
    let mut ms = at(time.date(), time.time())
        .ok_or_else(|| wrong("没有这个时刻"))?
        .timestamp_millis();
    if a.title.trim().is_empty() {
        return Err(wrong("title 不能是空的"));
    }
    let daily = a.daily.then(|| time.format("%H:%M").to_string());
    match &daily {
        Some(t) if ms <= now => ms = next_daily(t, now).ok_or_else(|| wrong("没有这个时刻"))?,
        Some(_) if ms > now + FIRST => {
            return Err(wrong("每天的提醒，第一次最晚在两天以内"));
        }
        None if ms <= now => return Err(wrong(format!("{} 已经过了", a.at))),
        None if ms > now + FAR => return Err(wrong("最多定到五年以后")),
        _ => {}
    }
    Ok(Reminder {
        at: ms,
        daily,
        title: a.title,
        body: a.body,
    })
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Reminder> {
    Ok(Reminder {
        at: r.get("at")?,
        daily: r.get("daily")?,
        title: r.get("title")?,
        body: r.get("body")?,
    })
}

fn stored(tx: &Transaction, app: &str, id: &str) -> DbResult<Option<Reminder>> {
    tx.prepare_cached("SELECT * FROM reminders WHERE app = ?1 AND id = ?2")?
        .query_row([app, id], row)
        .optional()
}

/// 预演里定过、取消过的记在 `overlay` 里，应用自己的数据那边看不到。
fn overlaid(app: &str, id: &str) -> (String, String) {
    (format!("{REMIND}:{app}"), id.into())
}

fn read(cx: &Cx, id: &str) -> RequestResult<Option<Reminder>> {
    if let Some(o) = cx.overlay
        && let Some(v) = o.0.lock().unwrap().get(&overlaid(cx.app_id, id))
    {
        return serde_json::from_value(v.clone()).map_err(RequestError::failed);
    }
    (cx.core.store.tx(|tx| stored(tx, cx.app_id, id))).map_err(RequestError::failed)
}

fn swap(cx: &Cx, d: &Swap) -> RequestResult<()> {
    let now = cx.core.now();
    let fail = |code, m: &str| Ok(Err(RequestError::new(code, m)));
    let done = cx.core.store.tx(|tx| {
        if !matches(now, stored(tx, &d.app, &d.id)?.as_ref(), d.old.as_ref()) {
            return fail(ErrorCode::Changed, "这个提醒之后又被改过");
        }
        let Some(new) = &d.new else {
            tx.execute(
                "DELETE FROM reminders WHERE app = ?1 AND id = ?2",
                [&d.app, &d.id],
            )?;
            return Ok(Ok(()));
        };
        if is_cleared(tx, &d.app, cx.request_id)? {
            return fail(ErrorCode::Changed, "它保存的数据刚刚清除了");
        }
        if !find_app(tx, &d.app)?.is_some_and(|a| a.enabled) {
            return fail(ErrorCode::Changed, "应用已停用，不能再定提醒");
        }
        let others: i64 = tx.query_row(
            "SELECT COUNT(*) FROM reminders WHERE app = ?1 AND id <> ?2",
            [&d.app, &d.id],
            |r| r.get(0),
        )?;
        if others >= MAX {
            let m = format!("一个应用最多同时定 {MAX} 个提醒");
            return fail(ErrorCode::LimitExceeded, &m);
        }
        tx.execute(
            "INSERT OR REPLACE INTO reminders(app, id, at, daily, title, body, request)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                d.app,
                d.id,
                new.at,
                new.daily,
                new.title,
                new.body,
                cx.request_id
            ],
        )?;
        Ok(Ok(()))
    });
    done.map_err(RequestError::failed)?
}

fn data(v: &Value) -> RequestResult<Swap> {
    serde_json::from_value(v.clone()).map_err(RequestError::failed)
}

impl BuiltinActor for RemindActor {
    fn id(&self) -> &'static str {
        "remind/main"
    }

    fn preview(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        let what = |cx: &Cx| -> RequestResult<(String, Swap)> {
            let (id, new) = match capability {
                "remind.set" => {
                    let a: RemindSetArgs = parse(args)?;
                    (a.id.clone(), Some(wanted(a, cx.core.now())?))
                }
                _ => (parse::<RemindCancelArgs>(args)?.id, None),
            };
            let old = read(cx, &id)?;
            let text = match (&old, &new) {
                (None, Some(n)) => format!("定好：{}", n.text()),
                (Some(o), Some(n)) => format!("改成：{}（原来是 {}）", n.text(), o.text()),
                (Some(o), None) => format!("取消：{}", o.text()),
                (None, None) => "没有这个提醒，不用取消".into(),
            };
            let app = cx.app_id.into();
            Ok((text, Swap { app, id, old, new }))
        };
        match what(cx) {
            Ok((text, d)) => {
                // 一个提醒一个编号：不能把每个新的都当成第一次出现的行为
                let mut p = Preview::ok(text, capability, json!({}));
                p.data = to_value(&d);
                p.check = p.data.clone();
                p
            }
            Err(e) => Preview::failed("定提醒", e),
        }
    }

    fn planned(&self, cx: &Cx, _capability: &str, _args: &Value, preview: &Preview) -> usize {
        if let (Some(o), Ok(d)) = (cx.overlay, data(&preview.data)) {
            let mut o = o.0.lock().unwrap();
            o.insert(overlaid(&d.app, &d.id), to_value(&d.new));
        }
        0
    }

    fn execute(&self, cx: &Cx, _: &str, _: &Value, approved: &Preview) -> RequestResult {
        swap(cx, &data(&approved.data)?)?;
        Ok(json!({}))
    }

    fn preview_undo(&self, cx: &Cx, _capability: &str, done: &Value) -> RequestResult<Preview> {
        let d = data(done)?;
        let now = cx.core.now();
        // 原来的时刻已经过了，就不再放回去
        let old = d.old.and_then(|mut r| {
            if r.at <= now {
                r.at = next_daily(r.daily.as_deref()?, now)?;
            }
            Some(r)
        });
        let text = match &old {
            Some(o) => format!("恢复：{}", o.text()),
            None => format!(
                "取消提醒“{}”",
                d.new.as_ref().map_or("", |n| n.title.as_str())
            ),
        };
        let mut p = Preview::ok(text, "", json!({}));
        p.data = to_value(&Swap {
            app: d.app,
            id: d.id,
            old: d.new,
            new: old,
        });
        Ok(p)
    }

    fn execute_undo(&self, cx: &Cx, _capability: &str, undo: &Preview) -> RequestResult {
        swap(cx, &data(&undo.data)?)?;
        Ok(json!({}))
    }

    fn reconcile(&self, cx: &Cx, _capability: &str, v: &Value) -> Reconciled {
        let Ok(d) = data(v) else {
            return Reconciled::Unknown;
        };
        let now = cx.core.now();
        match cx.core.store.tx(|tx| stored(tx, &d.app, &d.id)) {
            Ok(r) if matches(now, r.as_ref(), d.new.as_ref()) => Reconciled::Succeeded(json!({})),
            Ok(r) if matches(now, r.as_ref(), d.old.as_ref()) => Reconciled::NotExecuted,
            _ => Reconciled::Unknown,
        }
    }
}

/// 清掉它定好的全部提醒。
pub(crate) fn forget_reminders(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.prepare_cached("DELETE FROM reminders WHERE app = ?1")?
        .execute([app])
        .map(|_| ())
}

/// 换上的版本不再要这项权限：清掉，并记下清了几个。
pub(crate) fn drop_reminders(tx: &Transaction, app: &str, now: i64) -> DbResult<()> {
    let n: i64 = tx.query_row(
        "SELECT COUNT(*) FROM reminders WHERE app = ?1",
        [app],
        |r| r.get(0),
    )?;
    if n == 0 {
        return Ok(());
    }
    forget_reminders(tx, app)?;
    let title = permission_title(REMIND);
    let reason = format!("新版本不再要“{title}”这项权限，原来定好的 {n} 个提醒取消了");
    let body = json!({"app_id": app, "reason": reason, "reminders_dropped": n});
    append(tx, now, NewRecord::new(RecordType::Skip, body)).map(|_| ())
}

/// 停用、暂停后重新启用：这期间到了时刻的不逐条补，随后由 `remind` 合成一条说。
pub(crate) fn hold_reminders(tx: &Transaction, app: &str, now: i64) -> DbResult<()> {
    tx.prepare_cached(
        "UPDATE reminders SET held = 'stopped' WHERE app = ?1 AND at <= ?2 AND held IS NULL",
    )?
    .execute(params![app, now])
    .map(|_| ())
}

/// 不能提醒的时候错过的，合成一条通知。
fn missed_text(missed: &[(&Reminder, &str)]) -> (String, String) {
    let all = |why: &str| missed.iter().all(|(_, held)| *held == why);
    let during = match (all("stopped"), all("refused")) {
        (true, _) => "停用期间",
        (_, true) => "不允许提醒期间",
        _ => "停用或不允许提醒期间",
    };
    let mut lines: Vec<String> = (missed.iter().take(LISTED))
        .map(|(r, _)| match &r.daily {
            Some(t) => format!("每天 {t} {}", r.title),
            None => format!("{} {}", shown(r.at), r.title),
        })
        .collect();
    if missed.len() > LISTED {
        lines.push(format!("还有 {} 个，见动态", missed.len() - LISTED));
    }
    let title = format!("{during}错过了 {} 个提醒", missed.len());
    (title, lines.join("\n"))
}

impl Core {
    /// 应用定好了几个，最近的一个是什么时候、写着什么。错过了、只等着说一声的不算。
    pub(crate) fn reminders(&self, app: &str) -> DbResult<Option<(u32, i64, String)>> {
        self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT COUNT(*) OVER (), at, title FROM reminders
                 WHERE app = ?1 AND (daily IS NOT NULL OR held IS NULL AND at > ?2)
                 ORDER BY at, id LIMIT 1",
            )?
            .query_row(params![app, self.now()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
        })
    }

    /// 到时刻也不会响：没有启用，或不允许它提醒。
    pub(crate) fn reminders_silent(&self, app: &str) -> DbResult<bool> {
        match self.load_enabled(app) {
            Some(a) => Ok(self.may_not_remind(&a)?.is_some()),
            None => Ok(true),
        }
    }

    /// 下一次要为提醒醒来的时刻。
    pub(crate) fn next_reminder(&self, app: &str) -> DbResult<Option<i64>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT MIN(at) FROM reminders WHERE app = ?1 AND held IS NULL")?
                .query_row([app], |r| r.get(0))
        })
    }

    /// 发出到了时刻的提醒。
    pub(crate) fn remind(&self, now: i64) -> DbResult<()> {
        // 系统时间错到以后时定的下一次：按现在的时间重新算
        let wrong: Vec<(String, String, String)> = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT app, id, daily FROM reminders WHERE at > ?1 AND daily IS NOT NULL",
            )?
            .query_map([now + FIRST + DAY], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect()
        })?;
        for (app, id, daily) in wrong {
            if let Some(at) = next_daily(&daily, now) {
                self.store.tx(|tx| {
                    tx.execute(
                        "UPDATE reminders SET at = ?3 WHERE app = ?1 AND id = ?2",
                        params![app, id, at],
                    )
                })?;
            }
        }
        let apps: Vec<String> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT DISTINCT app FROM reminders WHERE at <= ?1")?
                .query_map([now], |r| r.get(0))?
                .collect()
        })?;
        if apps.is_empty() {
            return Ok(());
        }
        for app in self.enabled_apps()? {
            if apps.iter().any(|a| a == app.id()) {
                self.remind_for(&app, now)?;
            }
        }
        Ok(())
    }

    fn remind_for(&self, app: &LoadedApp, now: i64) -> DbResult<()> {
        let refused = self.may_not_remind(app)?;
        // 照样发：用户可能刚好打开。这里只管怎么记
        let unseen = !self.may_pop();
        // 和“已处理”一起记下，然后才发：宁可在这中间断电时少一条，也不重复
        let due: Vec<(Reminder, Option<String>)> = self.store.tx(|tx| {
            if !find_app(tx, app.id())?.is_some_and(|a| self.runs(&a)) {
                return Ok(vec![]);
            }
            let due: Vec<(String, i64, Option<String>, Reminder)> = tx
                .prepare_cached(
                    "SELECT * FROM reminders
                     WHERE app = ?1 AND at <= ?2 AND (held IS NULL OR ?3) ORDER BY at, id",
                )?
                .query_map(params![app.id(), now, refused.is_none()], |r| {
                    Ok((r.get("id")?, r.get("request")?, r.get("held")?, row(r)?))
                })?
                .collect::<DbResult<_>>()?;
            for (id, request, held, r) in &due {
                let next = r.daily.as_deref().and_then(|t| next_daily(t, now));
                match (&refused, next) {
                    // 留着，重新允许后再说
                    (Some(_), _) => tx.execute(
                        "UPDATE reminders SET held = 'refused' WHERE app = ?1 AND id = ?2",
                        [app.id(), id],
                    )?,
                    (None, Some(at)) => tx.execute(
                        "UPDATE reminders SET at = ?3, held = NULL WHERE app = ?1 AND id = ?2",
                        params![app.id(), id, at],
                    )?,
                    (None, None) => tx.execute(
                        "DELETE FROM reminders WHERE app = ?1 AND id = ?2",
                        [app.id(), id],
                    )?,
                };
                // 因为不允许没有发的，到时刻就记过了
                if held.as_deref() == Some("refused") {
                    continue;
                }
                let body = json!({"app_id": app.id(), "reminder": r.at, "refused": refused,
                    "late": now - r.at > GRACE_MS, "missed": held.is_some(),
                    "unseen": unseen, "title": r.title, "body": r.body});
                append(
                    tx,
                    now,
                    NewRecord::new(RecordType::Skip, body).parent(*request),
                )?;
            }
            Ok(due.into_iter().map(|(_, _, held, r)| (r, held)).collect())
        })?;
        if refused.is_some() {
            return Ok(());
        }
        let missed: Vec<(&Reminder, &str)> = (due.iter())
            .filter_map(|(r, held)| Some((r, held.as_deref()?)))
            .collect();
        if !missed.is_empty() {
            let (title, body) = missed_text(&missed);
            self.notify(app.id(), &title, &body, "");
        }
        for (r, _) in due.iter().filter(|(_, held)| held.is_none()) {
            let late = match now - r.at > GRACE_MS {
                true => format!("（原定 {}）", shown(r.at)),
                false => String::new(),
            };
            let body = [r.body.as_str(), &late]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            self.notify(app.id(), &r.title, &body, "");
        }
        Ok(())
    }

    /// 定的时候允许过，后来不允许了。“每次问我”的在定的时候已经问过。
    fn may_not_remind(&self, app: &LoadedApp) -> DbResult<Option<String>> {
        let q = DecideRequest {
            request_id: 0,
            app_id: app.id().into(),
            app_version: app.config.version,
            actor_id: app.actor_id(),
            capability: "remind.set".into(),
            args: Value::Null,
            preview: Preview::ok("", "", Value::Null),
            permissions: app.permissions.clone(),
            task: None,
            ask_by_default: false,
            workdir: None,
            items: (app.manifest).items(&app.config.settings),
            askers: vec![],
            contract: None,
            agreed: None,
            handed: None,
            tapped: false,
            live: true,
            once: Default::default(),
            raw_files: Default::default(),
        };
        Ok(match self.approver().check(&q)? {
            Verdict::Final(d) if !d.allowed => Some(d.basis.shown()),
            _ => None,
        })
    }
}
