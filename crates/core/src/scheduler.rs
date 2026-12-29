//! 定时：由 `time/main` 发出 timer 事件。常驻进程每秒调用一次 `tick`。
//!
//! “已处理到哪个预定时间”和事件记录在同一个事务里写入，所以重启后不会重复触发。

use chrono::{DateTime, Days, Local, LocalResult, NaiveTime, TimeZone};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    capability::{TimerEvent, to_value},
    clock::{GRACE_MS, ahead},
    core::{Core, LoadedApp},
    ledger::{DbResult, NewRecord, RecordType, append},
    manifest::{IfMissed, Trigger, parse_daily, parse_every},
    types::Event,
};

/// 当地某天的某个时刻。夏令时跳过的时刻顺延一小时，重复的取第一次。
pub(crate) fn at(day: chrono::NaiveDate, time: NaiveTime) -> Option<DateTime<Local>> {
    let t = day.and_time(time);
    match Local.from_local_datetime(&t) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t),
        LocalResult::None => Local
            .from_local_datetime(&(t + chrono::Duration::hours(1)))
            .earliest(),
    }
}

/// 当地时间，精确到分。
pub(crate) fn shown(ms: i64) -> String {
    let t = Local.timestamp_millis_opt(ms).single();
    t.map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M").to_string())
}

/// `(last, now]` 之间最后一个预定时间，以及共有几个。
fn due(t: &Trigger, last: i64, now: i64) -> Option<(i64, u32)> {
    if now <= last {
        return None;
    }
    if let Some(every) = t.every.as_deref().and_then(parse_every) {
        let n = (now - last) / every;
        return (n > 0).then(|| (last + n * every, n.min(u32::MAX as i64) as u32));
    }
    let (h, m) = parse_daily(t.daily.as_deref()?)?;
    let time = NaiveTime::from_hms_opt(h, m, 0)?;
    let (from, to) = (
        Local.timestamp_millis_opt(last).single()?,
        Local.timestamp_millis_opt(now).single()?,
    );
    let mut day = to.date_naive();
    let mut latest = None;
    let mut n = 0;
    while day >= from.date_naive() && n < 10_000 {
        if let Some(s) = at(day, time).map(|t| t.timestamp_millis())
            && s > last
            && s <= now
        {
            latest.get_or_insert(s);
            n += 1;
        }
        day = day.checked_sub_days(Days::new(1))?;
    }
    latest.map(|s| (s, n))
}

/// `now` 之后第一个预定时间。
fn next(t: &Trigger, last: i64, now: i64) -> Option<i64> {
    if let Some(every) = t.every.as_deref().and_then(parse_every) {
        return Some(last + ((now - last).max(0) / every + 1) * every);
    }
    let (h, m) = parse_daily(t.daily.as_deref()?)?;
    let time = NaiveTime::from_hms_opt(h, m, 0)?;
    let today = Local.timestamp_millis_opt(now).single()?.date_naive();
    (0..3).find_map(|n| {
        let s = at(today.checked_add_days(Days::new(n))?, time)?.timestamp_millis();
        (s > now).then_some(s)
    })
}

pub fn timer_key(t: &Trigger) -> String {
    match (&t.daily, &t.every) {
        (Some(d), _) => format!("daily {d}"),
        (_, Some(e)) => format!("every {e}"),
        _ => String::new(),
    }
}

impl Core {
    /// 从现在开始计时。`keep`：定时没变的保留原来的进度。
    pub fn reset_timers(
        &self,
        tx: &rusqlite::Transaction,
        app: &str,
        triggers: &[Trigger],
        keep: bool,
    ) -> DbResult<()> {
        let old: Vec<(String, i64, Option<i64>)> = tx
            .prepare_cached("SELECT timer, last, was FROM timers WHERE app = ?1")?
            .query_map([app], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<DbResult<_>>()?;
        tx.execute("DELETE FROM timers WHERE app = ?1", [app])?;
        let now = self.now();
        // 系统时间可能是错的：改回来以后，不从错的时间算起
        let ahead = ahead(tx)?;
        let fresh = (now, (ahead > 0).then_some(now + ahead));
        for t in triggers.iter().filter(|t| t.event == "timer") {
            let key = timer_key(t);
            let (last, was) = old
                .iter()
                .find(|(k, ..)| keep && *k == key)
                .map_or(fresh, |(_, last, was)| (*last, *was));
            tx.execute(
                "INSERT OR REPLACE INTO timers(app, timer, last, was) VALUES(?1, ?2, ?3, ?4)",
                params![app, key, last, was],
            )?;
        }
        Ok(())
    }

    /// 应用的下一次定时。
    pub fn next_run(&self, app: &str, triggers: &[Trigger]) -> DbResult<Option<i64>> {
        let now = self.now();
        let mut out = None;
        for t in triggers.iter().filter(|t| t.event == "timer") {
            if let Some(n) = self.last_timer(app, t)?.and_then(|l| next(t, l, now)) {
                out = Some(out.map_or(n, |o: i64| o.min(n)));
            }
        }
        Ok(out)
    }

    /// 给应用看的下一次定时。
    pub(crate) fn next_run_shown(&self, app: &LoadedApp) -> DbResult<Option<String>> {
        let next = self.next_run(app.id(), &app.manifest.triggers)?;
        Ok(next.map(shown))
    }

    /// 全部启用中的应用里最早的下一次定时或提醒。
    pub fn next_timer(&self) -> DbResult<Option<i64>> {
        let mut out = None;
        for app in self.enabled_apps()? {
            let n = self.next_run(app.id(), &app.manifest.triggers)?;
            let reminder = self.reminders(app.id())?.map(|(_, at, _)| at);
            out = out.into_iter().chain(n).chain(reminder).min();
        }
        Ok(out)
    }

    /// 处理到哪个预定时间了。
    fn last_timer(&self, app: &str, t: &Trigger) -> DbResult<Option<i64>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT last FROM timers WHERE app = ?1 AND timer = ?2")?
                .query_row([app, &timer_key(t)], |r| r.get(0))
                .optional()
        })
    }

    /// 发出到期的定时事件。
    pub fn tick(&self) -> DbResult<()> {
        let now = self.now();
        for app in self.enabled_apps()? {
            self.restart_timers(app.id(), now)?;
            for t in app.manifest.triggers.iter().filter(|t| t.event == "timer") {
                let key = timer_key(t);
                let last = self.last_timer(app.id(), t)?;
                let Some((scheduled, n)) = last.and_then(|l| due(t, l, now)) else {
                    continue;
                };
                self.fire(app.id(), t, &key, scheduled, n, now)?;
            }
        }
        self.remind(now)
    }

    /// 系统时间往回改了：定时从现在重新计，否则到那时才会再运行；原来处理到哪里另外记下。
    /// 又改回来了：接着原来的，已经运行过的不再运行。
    fn restart_timers(&self, app: &str, now: i64) -> DbResult<()> {
        self.store.tx(|tx| {
            let say = |reason: &str| {
                let body = json!({"app_id": app, "reason": reason, "timers_restarted": true});
                append(tx, now, NewRecord::new(RecordType::Skip, body)).map(|_| ())
            };
            let n = tx
                .prepare_cached(
                    "UPDATE timers SET was = MAX(last, COALESCE(was, last)), last = ?2
                     WHERE app = ?1 AND last > ?3",
                )?
                .execute(params![app, now, now + GRACE_MS])?;
            if n > 0 {
                say("系统时间往回改了，它的定时从现在重新计")?;
            }
            if ahead(tx)? > 0 {
                // 没有跳，是慢慢走到这里的：改过以后的时间才对
                tx.prepare_cached("UPDATE timers SET was = NULL WHERE app = ?1 AND was <= ?2")?
                    .execute(params![app, now])?;
                return Ok(());
            }
            let n = tx
                .prepare_cached(
                    "UPDATE timers SET last = MIN(was, ?2) WHERE app = ?1 AND MIN(was, ?2) > last",
                )?
                .execute(params![app, now])?;
            tx.prepare_cached("UPDATE timers SET was = NULL WHERE app = ?1 AND was IS NOT NULL")?
                .execute([app])?;
            if n > 0 {
                say("系统时间改回来了，它的定时接着原来的计，已经运行过的不再运行")?;
            }
            Ok(())
        })
    }

    fn fire(
        &self,
        app: &str,
        t: &Trigger,
        key: &str,
        scheduled: i64,
        n: u32,
        now: i64,
    ) -> DbResult<()> {
        // 晚得多才算“错过”
        let late = now - scheduled > GRACE_MS;
        let advance = |tx: &rusqlite::Transaction| {
            tx.execute(
                "UPDATE timers SET last = ?3 WHERE app = ?1 AND timer = ?2",
                params![app, key, scheduled],
            )
            .map(|_| ())
        };
        let payload = |missed: u32| {
            to_value(&TimerEvent {
                scheduled_ms: scheduled,
                actual_ms: now,
                missed,
            })
        };
        let event = |payload: Value| Event {
            event_type: "timer".into(),
            payload,
            source: "time/main".into(),
            target: Some(app.into()),
        };
        if late && t.if_missed.unwrap_or_default() == IfMissed::Skip {
            let mut body = to_value(&event(payload(n)));
            body["deliver_to"] = json!([]);
            return self.store.tx(|tx| {
                advance(tx)?;
                let id = append(tx, now, NewRecord::new(RecordType::Event, body))?;
                let body =
                    json!({"app_id": app, "reason": format!("错过了 {n} 次定时，按清单不补")});
                append(tx, now, NewRecord::new(RecordType::Skip, body).parent(id))?;
                Ok(())
            });
        }
        let missed = if late { n } else { n - 1 };
        self.publish_with(event(payload(missed)), None, 0, |tx, _| advance(tx))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(daily: Option<&str>, every: Option<&str>) -> Trigger {
        Trigger {
            event: "timer".into(),
            daily: daily.map(Into::into),
            every: every.map(Into::into),
            if_missed: None,
            folder: None,
            only_if: None,
            actor: "main".into(),
        }
    }

    #[test]
    fn computes_due_times() {
        let h = 3_600_000;
        let t = trigger(None, Some("1h"));
        assert_eq!(due(&t, 0, h - 1), None);
        assert_eq!(due(&t, 0, h), Some((h, 1)));
        assert_eq!(due(&t, 0, 5 * h + 7), Some((5 * h, 5)));
        assert_eq!(due(&t, 5 * h, 3 * h), None); // 时钟倒退

        let local = |d, hh, mm| {
            Local
                .with_ymd_and_hms(2026, 1, d, hh, mm, 0)
                .unwrap()
                .timestamp_millis()
        };
        let t = trigger(Some("21:00"), None);
        assert_eq!(due(&t, local(5, 20, 0), local(5, 20, 59)), None);
        assert_eq!(
            due(&t, local(5, 20, 0), local(5, 21, 0)),
            Some((local(5, 21, 0), 1))
        );
        assert_eq!(due(&t, local(5, 21, 0), local(6, 20, 0)), None);
        assert_eq!(
            due(&t, local(5, 21, 0), local(9, 8, 0)),
            Some((local(8, 21, 0), 3))
        );
        assert_eq!(next(&t, 0, local(5, 21, 0)), Some(local(6, 21, 0)));
        assert_eq!(next(&t, 0, local(5, 20, 59)), Some(local(5, 21, 0)));
        let t = trigger(None, Some("1h"));
        assert_eq!(next(&t, 7, 7), Some(h + 7));
        assert_eq!(next(&t, 7, 2 * h + 7), Some(3 * h + 7));
    }
}
