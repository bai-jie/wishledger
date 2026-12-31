//! 系统时间不对的时候：没对时就开机、改错了又改回来。睡眠、关机很久再打开，看起来和往后改一样。
//!
//! 已有的数据一律不改。另有一个“计时”：内容保留多久、24 小时内花了多少，都按它算。
//! 平时它就是系统时间，拿不准时宁可走得慢：
//! - 往回改了：它不跟着退，接着往前走，等系统时间再追上来。
//! - 一下子往后跳了一天以上：先不跟，过一天还没有改回来，才当系统时间是对的。
//!
//! 定时按系统时间，见 `scheduler.rs`。

use rusqlite::Transaction;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{core::Core, ledger::DbResult, models::DAY, sends::end_doubted};

/// 相差这么多以内不算改过时间：对时常有的小调整。
pub(crate) const GRACE_MS: i64 = 60_000;
/// 一下子过去这么久，可能是时间不对。
const JUMP: i64 = DAY;
/// 多久存一次，重启后接着用。
const SAVE_EVERY: i64 = 3_600_000;

pub(crate) const KEY: &str = "clock";

/// 看到的系统时间，和计时比它多多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seen {
    /// 上次看到的
    last: i64,
    /// 计时减去系统时间。大于 0：系统时间往回改过；小于 0：往后跳了很多，还没有跟上
    ahead: i64,
    /// 从什么时候起不能确定往后跳得对不对（那时看到的时间）
    doubt: Option<i64>,
}

impl Seen {
    fn new(now: i64) -> Self {
        Self {
            last: now,
            ahead: 0,
            doubt: None,
        }
    }

    /// 现在是 `now`。
    fn next(self, now: i64) -> Self {
        let passed = now - self.last;
        let steady = self.last + self.ahead;
        if (-GRACE_MS..=JUMP).contains(&(now - steady)) {
            return Self::new(now);
        }
        // 跳得多的不当成真的过了这么久
        let normal = (-GRACE_MS..=JUMP).contains(&passed);
        let held = Self {
            last: now,
            ahead: steady + if normal { passed } else { 0 } - now,
            doubt: None,
        };
        if now < steady {
            return held;
        }
        match self.doubt {
            Some(d) if passed >= -GRACE_MS && now - d < JUMP => Self {
                doubt: Some(d),
                ..held
            },
            // 过了一天没有改回去
            Some(_) if normal => Self::new(now),
            // 上一次的确定了，这次又隔了很久
            Some(_) if passed > 0 => Self {
                last: now,
                ahead: self.last - now,
                doubt: Some(now),
            },
            _ => Self {
                doubt: Some(now),
                ..held
            },
        }
    }
}

/// 计时比系统时间多多少。在事务里也能用；打开数据目录时和每秒更新。
pub(crate) fn ahead(tx: &Transaction) -> DbResult<i64> {
    tx.prepare_cached(
        "SELECT COALESCE((SELECT json_extract(value, '$.ahead') FROM config WHERE key = ?1), 0)",
    )?
    .query_row([KEY], |r| r.get(0))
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
        let next = seen.next(now);
        // 还拿不准时又改了回去：那段时间是错的
        if let Some(from) = seen.doubt.filter(|_| now < seen.last - GRACE_MS) {
            let latest = now.max(next.last + next.ahead);
            (self.store).tx(|tx| end_doubted(tx, from - GRACE_MS, latest))?;
        }
        let save = next.ahead != seen.ahead
            || next.doubt != seen.doubt
            || now.saturating_sub(saved) >= SAVE_EVERY;
        if save {
            self.set_config(KEY, Some(json!(next)))?;
        }
        watch.0 = Some((next, if save { now } else { saved }));
        Ok(next)
    }

    /// 计时到了什么时候：删除旧东西、算“最近多久”以它为准。不能在事务里调用。
    pub(crate) fn steady_now(&self) -> DbResult<i64> {
        let seen = self.check_clock()?;
        Ok(seen.last + seen.ahead)
    }

    /// 用户给的期限从它算起，到没到也和它比：计时和系统时间里晚的那一个。往回改时间不会让期限变长；
    /// 关机很久再打开，计时还没有跟上，也按系统时间算。先取它再读规则：错的时间改回来了，
    /// 那时选的期限在取它的时候结束。不能在事务里调用。
    pub(crate) fn latest_now(&self) -> DbResult<i64> {
        Ok(self.steady_now()?.max(self.now()))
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
        (times[1..].iter()).fold(first, |s, t| s.next(*t))
    }

    /// 计时，和从什么时候起不能确定。
    fn at(times: &[i64]) -> (i64, Option<i64>) {
        let s = after(times);
        (s.last + s.ahead, s.doubt)
    }

    #[test]
    fn waits_a_day_after_a_long_gap() {
        // 平时、睡了一夜：不用等
        assert_eq!(at(&[0, 1000, 10 * H]), (10 * H, None));
        // 隔了很久：先接着之前的算
        assert_eq!(at(&[0, 60 * DAY]), (0, Some(60 * DAY)));
        assert_eq!(
            at(&[0, 60 * DAY, 60 * DAY + 5 * H]),
            (5 * H, Some(60 * DAY))
        );
        // 改回来了
        assert_eq!(at(&[0, 60 * DAY, 60 * DAY + 5 * H, 6 * H]), (6 * H, None));
        // 一天里没有改回来
        let day: Vec<_> = (0..=24).map(|h| 60 * DAY + h * H).collect();
        assert_eq!(at(&[&[0], &day[..]].concat()), (61 * DAY, None));
        // 每个周末开一会儿：上一次的确定了，不会一直不清理
        assert_eq!(
            at(&[0, 7 * DAY, 7 * DAY + 2 * H, 14 * DAY, 14 * DAY + H]),
            (7 * DAY + 3 * H, Some(14 * DAY))
        );
    }

    #[test]
    fn goes_on_when_set_back() {
        let years = 3000 * DAY;
        // 错成很早：接着往前走；对时以后和系统时间一样，不用等
        assert_eq!(at(&[years, 0, 2 * H]), (years + 2 * H, None));
        assert_eq!(at(&[years, 0, 2 * H, years + 3 * H]), (years + 3 * H, None));
        // 反复跳
        let s = [
            years,
            0,
            H,
            years + H,
            2 * H,
            years + 2 * H,
            0,
            years + 3 * H,
        ];
        assert_eq!(at(&s), (years + 3 * H, None));
        // 只错几小时
        assert_eq!(at(&[10 * H, 5 * H]), (10 * H, None));
        assert_eq!(at(&[10 * H, 5 * H, 11 * H]), (11 * H, None));
        // 对时常有的小调整
        assert_eq!(at(&[H, H - 1000]), (H - 1000, None));
    }
}
