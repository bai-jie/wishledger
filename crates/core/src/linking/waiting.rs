//! 自己的几台一起知道：这一台有什么等着批准，告诉“我的设备”里能替它批准、现在连得上的。
//!
//! - 只告诉**现在有哪些**，不是让对方做事：每次说的是当时的整份名单，变了就说，有等着的时候隔 [`AGAIN`] 再说一遍。
//!   所以没听到答复时，下一次照当时的情况另说一遍，不算重发。
//! - 听的一台只记在内存里，[`KEPT`] 没有再听到就当没有：断开了，那台的请求可能已经答复过。
//!   也不替它批：点开是那一台自己的页面（web/there.rs），能不能批由那一台现查。
//! - 名单里不写请求的内容，只有哪个应用、要做哪类事；对方说的都不可信，字照 news.rs 的办法处理过才留下。
//! - 每次带一个递增的编号，晚到的旧名单不盖掉新的。是谁说的由安全层核对。

use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    capability::permission_title,
    core::Core,
    devices::{Device, DeviceKey, DeviceKind, DeviceRights},
    ledger::DbResult,
    link::ask::{Answer, Unanswered},
    news::said_by,
    text::{clip, escape},
};

pub(super) const PATH: &str = "/waiting";
/// 一份名单最多多大。
pub(super) const MOST: usize = 64 << 10;
/// 最多说几个；再多的，答复了前面的就看得到。
const LISTED: usize = 20;
/// 编号要比这小：网页里的数再大就不准了。
const LARGEST: i64 = 1_000_000_000_000_000;
/// 有等着的时候，隔多久再说一遍。
const AGAIN: Duration = Duration::from_secs(8);
/// 多久没有再听到，就当没有了。
const KEPT: Duration = Duration::from_secs(25);
/// 没说成，过多久再试；一直不成就照最后一个。
const RETRY: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
/// 那台不收：版本旧，或不把这一台当作自己的。
const REFUSED: Duration = Duration::from_secs(60);

/// 说给另一台的。
#[derive(Serialize, Deserialize)]
struct Told {
    /// 每次启动换一个，编号从头数
    start: u64,
    number: u64,
    waiting: Vec<One>,
}

#[derive(Serialize, Deserialize)]
struct One {
    id: i64,
    app: Named,
    /// 由哪个应用引起
    #[serde(default, skip_serializing_if = "Option::is_none")]
    through: Option<Named>,
    /// 要做哪类事；应用自己定的能力没有，那是它自己写的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    does: Option<String>,
    /// 就是在听的那一台上刚点出来的
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    yours: bool,
}

#[derive(Serialize, Deserialize)]
struct Named {
    id: String,
    name: String,
}

/// 另一台上等着批准的一个请求。字都处理过，可以给用户看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingThere {
    /// 在那一台上的编号
    pub id: i64,
    /// 是哪个应用，如 `应用“整理”（tidy）`
    pub from: String,
    /// 要做哪类事，如 `移动文件`
    pub does: Option<String>,
    /// 是在这一台上刚点出来的，不用再弹通知
    pub yours: bool,
}

/// 一台自己的设备上等着批准的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Elsewhere {
    pub key: DeviceKey,
    /// 在这一台上叫它什么
    pub name: String,
    pub kind: DeviceKind,
    pub waiting: Vec<WaitingThere>,
}

pub(super) struct Everywhere {
    start: u64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// 上一份名单是第几份
    number: u64,
    told: HashMap<DeviceKey, Telling>,
    heard: HashMap<DeviceKey, Heard>,
}

/// 跟一台说到哪里了。
#[derive(Default)]
struct Telling {
    /// 正在说；同一台一次只说一份
    busy: bool,
    /// 它听到了的那一份
    has: Vec<i64>,
    /// 它可能还留着没有清空的一份，到这时为止
    keeps: Option<Instant>,
    failed: usize,
    /// 名单没有变的话，什么时候再说
    next: Option<Instant>,
}

struct Heard {
    start: u64,
    number: u64,
    at: Instant,
    waiting: Vec<WaitingThere>,
}

impl Default for Everywhere {
    fn default() -> Self {
        Self {
            // 随机的一个数
            start: RandomState::new().hash_one(0),
            state: Mutex::default(),
        }
    }
}

impl Everywhere {
    /// 只锁一会儿，拿着它不做别的。
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 网络关了：听到的都不算了，再打开时重新说、重新听。
    pub fn clear(&self) {
        let mut s = self.state();
        s.told.clear();
        // 编号留着，晚到的旧名单照样不收
        s.heard.values_mut().for_each(|h| h.waiting.clear());
    }

    /// 移除了一台。
    pub fn forget(&self, device: &DeviceKey) {
        let mut s = self.state();
        s.told.remove(device);
        s.heard.remove(device);
    }

    /// 刚又和它说上话：不等下一次，马上把现在的说一遍。
    pub fn again(&self, device: &DeviceKey) {
        if let Some(t) = self.state().told.get_mut(device) {
            (t.failed, t.next) = (0, None);
        }
    }

    /// 该不该现在跟它说 `ids`；该的话就算开始了。
    fn begin(&self, device: DeviceKey, ids: &[i64]) -> bool {
        let now = Instant::now();
        let mut s = self.state();
        let t = s.told.entry(device).or_default();
        let nothing = ids.is_empty() && t.keeps.is_none_or(|k| k <= now);
        let due = t.next.is_none_or(|n| n <= now);
        let go = !t.busy && !nothing && (due || t.failed == 0 && t.has != ids);
        t.busy |= go;
        go
    }

    fn end(&self, device: &DeviceKey, ids: Vec<i64>, said: &Result<Answer, Unanswered>) {
        let now = Instant::now();
        let mut s = self.state();
        let Some(t) = s.told.get_mut(device) else {
            return;
        };
        t.busy = false;
        let kept = (!ids.is_empty()).then(|| now + KEPT);
        let wait = match said {
            Ok(a) if a.status == 200 => {
                (t.failed, t.keeps, t.has) = (0, kept, ids);
                AGAIN
            }
            other => {
                // 不知道听到了没有的，当作听到了：清空时还要跟它说
                if matches!(other, Err(Unanswered::Unknown(_))) {
                    t.keeps = kept.or(t.keeps);
                }
                let n = t.failed.min(RETRY.len() - 1);
                t.failed += 1;
                match other {
                    Ok(_) | Err(Unanswered::Refused(_)) => REFUSED,
                    _ => RETRY[n],
                }
            }
        };
        t.next = Some(now + wait);
    }
}

/// 听它说、告诉它的，都只有自己的设备。
fn may_hear(d: &Device) -> bool {
    d.mine && d.rights == DeviceRights::Approve
}

impl Core {
    /// 名单变了，或该再说一遍了，就在后台告诉每一台。常驻进程每秒调用一次。
    pub(super) fn tell_waiting(&self) -> DbResult<()> {
        if self.linking.state().on.is_none() {
            return Ok(());
        }
        let ids = self.waiting_ids();
        let all = &self.linking.everywhere;
        // 平时什么都没有，不用每秒去查账本
        let now = Instant::now();
        let kept = |t: &Telling| t.keeps.is_some_and(|k| k > now);
        if ids.is_empty() && !all.state().told.values().any(kept) {
            return Ok(());
        }
        for d in self.devices()? {
            let ids = if may_hear(&d) { &ids[..] } else { &[] };
            let Some(me) = self.me.upgrade().filter(|_| all.begin(d.key, ids)) else {
                continue;
            };
            std::thread::spawn(move || {
                let (ids, said) = me.tell_now(&d.key);
                me.linking.everywhere.end(&d.key, ids, &said);
            });
        }
        Ok(())
    }

    /// 返回说了哪些，和它怎么答的。
    fn tell_now(&self, who: &DeviceKey) -> (Vec<i64>, Result<Answer, Unanswered>) {
        let not = |why: String| Err(Unanswered::NotDone(why));
        let line = match self.link_to(who) {
            Ok(line) => line,
            Err(why) => return (vec![], not(why)),
        };
        // 断着就先连上，再看要说什么：连的时候可能已经答复了，或收回了它的权限
        if !line.now().up {
            match self.hello_to(who) {
                Ok(Some(hello)) => match line.reach(super::hello::PATH, &hello) {
                    Some(Ok(a)) if a.status == 200 => self.heard(who, &a.body),
                    Some(Err(e)) => return (vec![], Err(e)),
                    _ => return (vec![], not("别处正在试着连它".into())),
                },
                _ => return (vec![], not("不认得它了".into())),
            }
        }
        match self.waiting_for(who) {
            Ok((ids, body)) => {
                let said = line.ask(PATH, &body);
                (ids, said)
            }
            Err(e) => (vec![], not(format!("账本出错：{e}"))),
        }
    }

    /// 现在该告诉它的一份名单。权限每次现查，没有的给一份空的，它就会收起来。
    fn waiting_for(&self, who: &DeviceKey) -> DbResult<(Vec<i64>, Vec<u8>)> {
        let may = self.device(who)?.is_some_and(|d| may_hear(&d));
        let number = {
            let mut s = self.linking.everywhere.state();
            s.number += 1;
            s.number
        };
        // 先要编号、再看有哪些：编号大的，看到的一定不比编号小的旧
        let pending = if may {
            self.pending_approvals()
        } else {
            vec![]
        };
        let ids = pending.iter().map(|p| p.id).collect();
        let named = |id: &str| Named {
            id: clip(id, 100),
            name: clip(&self.name_of(id), 100),
        };
        let mut waiting = vec![];
        for p in pending.iter().take(LISTED) {
            let does = match &p.contract {
                Some(c) => c.title.clone().filter(|_| c.ours),
                None => Some(permission_title(&p.capability).into()),
            };
            waiting.push(One {
                id: p.id,
                app: named(&p.app),
                through: p.askers.first().map(|a| named(a)),
                does,
                yours: p.tap.is_some() && self.run_from(p.run_id)? == Some(*who),
            });
        }
        let told = Told {
            start: self.linking.everywhere.start,
            number,
            waiting,
        };
        Ok((ids, serde_json::to_vec(&told).expect("能写成 JSON")))
    }

    /// 那台说了它有哪些等着批准。只听自己的设备的。
    pub(super) fn hear_waiting(&self, who: &DeviceKey, body: &[u8]) -> Answer {
        if !matches!(self.device(who), Ok(Some(d)) if d.mine) {
            return Answer::text(403, "只听自己的设备的");
        }
        let Ok(told) = serde_json::from_slice::<Told>(body) else {
            return Answer::text(400, "看不懂");
        };
        let named = |n: &Named| said_by(&n.name, &n.id);
        let mut waiting: Vec<WaitingThere> = vec![];
        for o in told.waiting.iter().take(LISTED) {
            if !(1..LARGEST).contains(&o.id) || waiting.iter().any(|w| w.id == o.id) {
                continue;
            }
            let from = match &o.through {
                Some(t) => format!("{}，由{}引起", named(&o.app), named(t)),
                None => named(&o.app),
            };
            // 引号去掉，免得把后面的话也写进来
            let does = o.does.as_ref().map(|d| {
                let d: String = d.chars().filter(|c| !"“”\"".contains(*c)).collect();
                clip(escape(&d).trim(), 20)
            });
            waiting.push(WaitingThere {
                id: o.id,
                from,
                does: does.filter(|d| !d.is_empty()),
                yours: o.yours,
            });
        }
        let new = Heard {
            start: told.start,
            number: told.number,
            at: Instant::now(),
            waiting,
        };
        let mut s = self.linking.everywhere.state();
        let old = s.heard.get(who);
        if old.is_none_or(|h| h.start != new.start || h.number < new.number) {
            s.heard.insert(*who, new);
        }
        Answer::text(200, "")
    }

    /// 别的自己的设备上，现在知道有哪些等着批准，先配对的在前。
    pub(crate) fn waiting_elsewhere(&self) -> DbResult<Vec<Elsewhere>> {
        if self.linking.state().on.is_none() {
            return Ok(vec![]);
        }
        let mut all: HashMap<_, _> = {
            let mut s = self.linking.everywhere.state();
            for h in s.heard.values_mut().filter(|h| h.at.elapsed() >= KEPT) {
                h.waiting.clear();
            }
            let some = s.heard.iter().filter(|(_, h)| !h.waiting.is_empty());
            some.map(|(k, h)| (*k, h.waiting.clone())).collect()
        };
        if all.is_empty() {
            return Ok(vec![]);
        }
        // 刚移除的、改成别人的，马上就不算
        let mine = self.devices()?.into_iter().filter(|d| d.mine);
        Ok(mine
            .filter_map(|d| {
                Some(Elsewhere {
                    waiting: all.remove(&d.key)?,
                    key: d.key,
                    name: d.name,
                    kind: d.kind,
                })
            })
            .collect())
    }

    #[cfg(test)]
    pub(crate) fn age_waiting(&self) {
        let ago = Instant::now().checked_sub(KEPT).unwrap();
        let mut s = self.linking.everywhere.state();
        s.heard.values_mut().for_each(|h| h.at = ago);
    }
}
