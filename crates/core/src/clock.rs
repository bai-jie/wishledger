//! 系统时间不对的时候：没对时就开机、改错了又改回来。睡眠、关机很久再打开，看起来和往后改一样。
//!
//! - 往后跳：定时照常算错过（见 `scheduler.rs`）。清理不能恢复，跳得多就先按跳之前的时间算，
//!   这样过了一天还没有改回来，才当它是对的。
//! - 往回改：在错的时间里记下的次数、花费和内容，把时间一起挪回来，否则“最近多久”会把它们都算进去。

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{core::Core, ledger::DbResult, models::DAY};

/// 相差这么多以内不算改过时间：对时常有的小调整。
pub(crate) const GRACE_MS: i64 = 60_000;
/// 一下子过去这么久，可能是时间不对。
const JUMP: i64 = DAY;
/// 多久存一次，重启后接着用。
const SAVE_EVERY: i64 = 3_600_000;

const KEY: &str = "clock";

/// 看到的系统时间。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seen {
    /// 上次看到的
    last: i64,
    /// 能确信已经过去的时间：没有疑问时就是 `last`
    sure: i64,
    /// 从什么时候起不能确定（那时看到的时间）
    doubt: Option<i64>,
}

impl Seen {
    fn new(now: i64) -> Self {
        Self {
            last: now,
            sure: now,
            doubt: None,
        }
    }

    /// 现在是 `now`。另外返回往回改了多少。
    fn next(self, now: i64) -> (Self, Option<i64>) {
        if now < self.last - GRACE_MS {
            return (Self::new(now), Some(self.last - now));
        }
        if self.doubt.is_some_and(|d| now - d < JUMP) {
            return (Self { last: now, ..self }, None);
        }
        let mut next = Self::new(now);
        if now - self.last > JUMP {
            next.sure = self.last;
            next.doubt = Some(now);
        }
        (next, None)
    }
}

/// 看到的，和存下来的是什么时候的。
#[derive(Default)]
pub(crate) struct Watch(Option<(Seen, i64)>);

impl Core {
    /// 看一眼系统时间。常驻进程每秒一次，打开数据目录和清理之前也看。
    pub(crate) fn check_clock(&self) -> DbResult<Seen> {
        let mut watch = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.now();
        let (seen, saved) = match watch.0 {
            Some(w) => w,
            None => match self.config::<Seen>(KEY)? {
                Some(s) => (s, s.last),
                None => (Seen::new(now), i64::MIN),
            },
        };
        let (next, back) = seen.next(now);
        if let Some(by) = back {
            self.store.tx(|tx| {
                for table in ["run_bytes", "model_calls", "contents"] {
                    tx.execute(
                        &format!("UPDATE {table} SET time = MIN(time - ?1, ?2) WHERE time > ?2"),
                        [by, now],
                    )?;
                }
                Ok(())
            })?;
        }
        let save =
            back.is_some() || next.doubt != seen.doubt || now.saturating_sub(saved) >= SAVE_EVERY;
        if save {
            self.set_config(KEY, Some(json!(next)))?;
        }
        watch.0 = Some((next, if save { now } else { saved }));
        Ok(next)
    }

    /// 删除旧东西时，以什么时间为准。
    pub(crate) fn sure_now(&self) -> DbResult<i64> {
        Ok(self.check_clock()?.sure)
    }

    /// 时间可能不对，要等到什么时候才照常清理。
    pub(crate) fn purge_waits(&self) -> DbResult<Option<i64>> {
        Ok(self.check_clock()?.doubt.map(|d| d + JUMP))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3_600_000;

    fn after(times: &[i64]) -> Seen {
        let first = Seen::new(times[0]);
        (times[1..].iter()).fold(first, |s, t| s.next(*t).0)
    }

    #[test]
    fn waits_a_day_after_a_long_gap() {
        // 平时、睡了一夜：不用等
        assert_eq!(after(&[0, 1000, 10 * H]).sure, 10 * H);
        // 隔了很久：先按之前的算
        let jumped = after(&[0, 60 * DAY]);
        assert_eq!((jumped.sure, jumped.doubt), (0, Some(60 * DAY)));
        let later = after(&[0, 60 * DAY, 60 * DAY + 5 * H]);
        assert_eq!((later.sure, later.doubt), (0, Some(60 * DAY)));
        // 一天里没有改回来
        let day: Vec<_> = (0..=24).map(|h| 60 * DAY + h * H).collect();
        let s = after(&[&[0], &day[..]].concat());
        assert_eq!((s.sure, s.doubt), (61 * DAY, None));
        // 每个周末开一会儿：上一次的确定了，不会一直不清理
        let s = after(&[0, 7 * DAY, 7 * DAY + 2 * H, 14 * DAY, 14 * DAY + H]);
        assert_eq!((s.sure, s.doubt), (7 * DAY + 2 * H, Some(14 * DAY)));
    }

    #[test]
    fn notices_going_back() {
        let s = after(&[0, 60 * DAY]);
        assert_eq!(s.next(H), (Seen::new(H), Some(60 * DAY - H)));
        assert_eq!(Seen::new(H).next(H - 1000), (Seen::new(H - 1000), None));
        // 没对时就开机，对时以后往后跳
        let s = after(&[60 * DAY, 0, 60 * DAY + H]);
        assert_eq!((s.sure, s.doubt), (0, Some(60 * DAY + H)));
    }
}
