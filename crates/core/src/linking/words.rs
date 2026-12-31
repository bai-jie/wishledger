//! 自己的设备之间说的、签了名的话（`link/word.rs`）：什么时候说，听了算不算数。介绍一台新的在 introduce.rs，
//! 移除了一台在 removal.rs。
//!
//! - 要说的先记在账本的 `device_words` 里，一台对一台最多一句，后来的换掉先前的。对方不在线就一直留着，
//!   连上了再说；所以离线的早晚也会知道。
//! - 每句第一次说时定下编号，没听到答复时**照原来的编号**再说：听的一台只听比以前大的，不会做两遍。
//! - 只说给我的设备，只听我的设备的。不转手：听来的不再往下说。

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{introduce, known_links, removal};
use crate::{
    core::Core,
    devices::{Device, DeviceKey, devices_in},
    ledger::DbResult,
    link::{
        ask::{Answer, Unanswered},
        links::Line,
        secure::Identity,
        word::{self, Act, LARGEST, Word},
    },
};

pub(super) const PATH: &str = "/word";
/// 一句最多多大。
pub(super) const MOST: usize = 8 << 10;
/// 没有说成，过多久再试；连着的那台又打了招呼也再试。
const RETRY: Duration = Duration::from_secs(15);
/// 那台不收：版本旧，不把这一台当作自己的，或等用户看的太多了。
const REFUSED: Duration = Duration::from_secs(600);

pub(super) const INTRODUCE: &str = "introduce";
pub(super) const REMOVE: &str = "remove";

/// 听到了第几句。
#[derive(Serialize, Deserialize)]
struct Heard {
    heard: i64,
}

#[derive(Default)]
pub(super) struct Words {
    /// 没有要说的：平时不用每秒去查账本
    none: AtomicBool,
    telling: Mutex<HashMap<DeviceKey, Telling>>,
    pub introduced: introduce::Seen,
}

#[derive(Default)]
struct Telling {
    /// 正在说；同一台一次只说一句
    busy: bool,
    next: Option<Instant>,
    /// 刚连过来跟这一台说过话：这一台这边还没有连它，也去说
    here: bool,
}

impl Words {
    fn telling(&self) -> MutexGuard<'_, HashMap<DeviceKey, Telling>> {
        self.telling.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 刚又和它说上话：不等了，马上再试。
    pub fn again(&self, device: &DeviceKey) {
        let mut all = self.telling();
        let t = all.entry(*device).or_default();
        (t.next, t.here) = (None, true);
    }

    /// 移除了一台。
    pub fn forget(&self, device: &DeviceKey) {
        self.telling().remove(device);
    }

    /// 可能有要说的了。
    pub fn some(&self) {
        self.none.store(false, Ordering::SeqCst);
    }

    /// 该不该现在跟它说；该的话就算开始了。`up`：连着。断着的不为它去连：隔一阵就会问候每一台，连上了再说。
    fn begin(&self, device: DeviceKey, up: bool) -> bool {
        let now = Instant::now();
        let mut all = self.telling();
        let t = all.entry(device).or_default();
        let go = !t.busy && (up || t.here) && t.next.is_none_or(|n| n <= now);
        t.busy |= go;
        t.here &= !go;
        go
    }

    fn end(&self, device: &DeviceKey, wait: Duration) {
        if let Some(t) = self.telling().get_mut(device) {
            (t.busy, t.next) = (false, Some(Instant::now() + wait));
        }
    }
}

/// 记下要跟 `to` 说 `about` 的什么。以前要说的、还没有说到的，不用再说。
pub(super) fn put(tx: &Transaction, to: &str, about: &str, act: &str) -> DbResult<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO device_words(device, about, act, number) VALUES(?1, ?2, ?3, NULL)",
    )?
    .execute([to, about, act])
    .map(|_| ())
}

/// 跟它说到、听它说到第几句的那一行，没有就加上。
fn count(tx: &Transaction, device: &str) -> DbResult<(i64, i64)> {
    tx.prepare_cached("INSERT OR IGNORE INTO device_counts(device) VALUES(?1)")?
        .execute([device])?;
    tx.prepare_cached("SELECT said, heard FROM device_counts WHERE device = ?1")?
        .query_row([device], |r| Ok((r.get(0)?, r.get(1)?)))
}

/// 听到的一句怎么办了。
pub(super) enum Taken {
    /// 算数，或用不着做什么
    Yes,
    /// 现在不收，以后可以再说
    Later(&'static str),
    /// 不听它说这个
    No(&'static str),
}

/// 听了以后，提交了账本还要做什么。
enum Told {
    Nothing,
    /// 谁介绍了新的一台
    Introduced(Device),
    /// 谁说移除了哪一台
    Removed(Device, Device),
}

impl Core {
    /// 可能有要跟别的设备说的了。
    pub(crate) fn words_changed(&self) {
        // 刚有的不等上次没说成的：移除了一台，要马上告诉
        self.linking
            .words
            .telling()
            .values_mut()
            .for_each(|t| t.next = None);
        self.linking.words.some();
    }

    /// 有要说的、那台连着，就在后台说。常驻进程每秒调用一次。
    pub(super) fn tell_words(&self) -> DbResult<()> {
        let words = &self.linking.words;
        let Some(on) = self.linking.state().on.clone() else {
            return Ok(());
        };
        // 先放下记号再查：查的时候新加的，下一次看得到
        if words.none.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let to: Vec<String> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT DISTINCT device FROM device_words")?
                .query_map([], |r| r.get(0))?
                .collect()
        })?;
        if !to.is_empty() {
            words.some();
        }
        for who in to.iter().filter_map(|k| k.parse::<DeviceKey>().ok()) {
            let Some(line) = on.links.to(&who) else {
                continue;
            };
            let up = line.now().up;
            let Some(core) = self.me.upgrade().filter(|_| words.begin(who, up)) else {
                continue;
            };
            let me = on.me.clone();
            std::thread::spawn(move || {
                let wait = core.say_words(&me, &who, &line);
                core.linking.words.end(&who, wait);
            });
        }
        Ok(())
    }

    /// 一句句说完。返回过多久再来看。
    fn say_words(&self, me: &Identity, who: &DeviceKey, line: &Arc<Line>) -> Duration {
        for _ in 0..200 {
            let w = match self.next_word(me, who) {
                Ok(Some(w)) => w,
                Ok(None) => return Duration::ZERO,
                Err(e) => {
                    eprintln!("记不下要告诉别的设备的：{e}");
                    return RETRY;
                }
            };
            let body = word::sign(me, &w);
            // 编号不变，说几遍都只算一遍，所以断着的也可以边连边说
            let said = match line.now().up {
                true => Some(line.ask(PATH, &body)),
                false => line.reach(PATH, &body),
            };
            let heard = match said {
                Some(Ok(a)) if a.status == 200 => serde_json::from_slice::<Heard>(&a.body).ok(),
                Some(Ok(_) | Err(Unanswered::Refused(_))) => None,
                // 不知道听到了没有的也一样
                Some(Err(_)) | None => return RETRY,
            };
            let Some(heard) = heard else { return REFUSED };
            if let Err(e) = self.word_heard(&w, heard.heard) {
                eprintln!("记不下别的设备听到了：{e}");
                return RETRY;
            }
        }
        RETRY
    }

    /// 下一句要跟它说的；说不成了的顺便去掉。移除的先说：介绍可能要等那边的用户处理，
    /// 不能挡着它。同一种里已经有编号的先说，它可能听到过了。
    fn next_word(&self, me: &Identity, who: &DeviceKey) -> DbResult<Option<Word>> {
        let time = self.now();
        let links = self.store.tx(known_links)?;
        self.store.tx(|tx| {
            let to = who.to_string();
            let all = devices_in(tx)?;
            let mine = all.iter().any(|d| d.key == *who && d.mine);
            let rows: Vec<(String, String, Option<i64>)> = tx
                .prepare_cached(
                    "SELECT about, act, number FROM device_words WHERE device = ?1
                     ORDER BY act = 'introduce', number IS NULL, number, about",
                )?
                .query_map([&to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<DbResult<_>>()?;
            for (about, act, number) in rows {
                let act = match &*act {
                    _ if !mine => None,
                    INTRODUCE => {
                        let it = all.iter().find(|d| d.key.to_string() == about && d.mine);
                        match (it, links.get(&about)) {
                            (Some(d), Some((at, _))) => Some(Act::Introduce {
                                name: d.said.clone(),
                                kind: d.kind,
                                at: at.clone(),
                            }),
                            // 刚配好的，马上就会记下它在哪里
                            (Some(_), None) => continue,
                            (None, _) => None,
                        }
                    }
                    // 又配对上了的，不用再说
                    REMOVE if all.iter().all(|d| d.key.to_string() != about) => {
                        Some(Act::Remove {})
                    }
                    _ => None,
                };
                let said = count(tx, &to)?.0;
                let number = number.unwrap_or(said + 1);
                let (Some(act), Ok(about), true) =
                    (act, about.parse::<DeviceKey>(), number < LARGEST)
                else {
                    tx.execute(
                        "DELETE FROM device_words WHERE device = ?1 AND about = ?2",
                        [&to, &about],
                    )?;
                    continue;
                };
                tx.execute(
                    "UPDATE device_words SET number = ?3 WHERE device = ?1 AND about = ?2",
                    params![to, about.to_string(), number],
                )?;
                tx.execute(
                    "UPDATE device_counts SET said = MAX(said, ?2) WHERE device = ?1",
                    params![to, number],
                )?;
                return Ok(Some(Word {
                    from: me.key(),
                    to: *who,
                    about,
                    number,
                    time,
                    act,
                }));
            }
            Ok(None)
        })
    }

    /// 它听到了第 `heard` 句。
    fn word_heard(&self, w: &Word, heard: i64) -> DbResult<()> {
        let (to, about) = (w.to.to_string(), w.about.to_string());
        self.store.tx(|tx| {
            // 等答复时又换成了别的一句：那一句还没有编号
            if heard <= w.number {
                let sql =
                    "DELETE FROM device_words WHERE device = ?1 AND about = ?2 AND number = ?3";
                return tx.execute(sql, params![to, about, w.number]).map(|_| ());
            }
            // 它听过更大的：这一台的数据恢复成了以前的。接着它的往下数，换个编号再说
            tx.execute(
                "UPDATE device_counts SET said = MAX(said, ?2) WHERE device = ?1",
                params![to, heard.min(LARGEST)],
            )?;
            tx.execute(
                "UPDATE device_words SET number = NULL WHERE device = ?1",
                [to],
            )
            .map(|_| ())
        })
    }

    /// 那台说了一句。它是谁由安全层核对过，签名、说给谁在 `word::check` 里核对。
    pub(super) fn hear_word(&self, who: &DeviceKey, body: &[u8]) -> Answer {
        let Some(me) = self.linking.state().on.as_ref().map(|on| on.me.key()) else {
            return Answer::text(503, "正在退出");
        };
        let Some(w) = word::check(who, &me, body) else {
            return Answer::text(400, "看不懂，或签名不对");
        };
        let now = self.now();
        let done = self.store.tx(|tx| {
            // 和做的事在同一个事务里：刚移除的，说的就不算了
            let all = devices_in(tx)?;
            let Some(by) = all.iter().find(|d| d.key == *who && d.mine) else {
                return Ok((Taken::No("只听自己的设备的"), 0, Told::Nothing));
            };
            let from = who.to_string();
            let heard = count(tx, &from)?.1;
            if w.number <= heard {
                return Ok((Taken::Yes, heard, Told::Nothing));
            }
            let mut told = Told::Nothing;
            let taken = match &w.act {
                _ if w.about == me => Taken::Yes,
                Act::Introduce { name, kind, at } => {
                    let said = introduce::Said {
                        name,
                        kind: *kind,
                        at,
                    };
                    let (taken, new) =
                        introduce::hear(tx, self.limits(), now, by, &w.about, &said, &all)?;
                    if new {
                        told = Told::Introduced(by.clone());
                    }
                    taken
                }
                Act::Remove {} => {
                    let gone = removal::hear(tx, self.limits(), now, by, &w.about, &all)?;
                    if let Some(d) = gone {
                        told = Told::Removed(by.clone(), d);
                    }
                    Taken::Yes
                }
            };
            if matches!(taken, Taken::Yes) {
                tx.execute(
                    "UPDATE device_counts SET heard = ?2 WHERE device = ?1",
                    params![from, w.number],
                )?;
            }
            Ok((taken, w.number, told))
        });
        match done {
            Ok((Taken::Yes, heard, told)) => {
                match told {
                    Told::Nothing => {}
                    Told::Introduced(by) => self.notify_introduced(&by, &w.about),
                    Told::Removed(by, d) => self.was_told_removed(&by, &d),
                }
                Answer::bytes(serde_json::to_vec(&Heard { heard }).expect("能写成 JSON"))
            }
            Ok((Taken::Later(why), ..)) => Answer::text(429, why),
            Ok((Taken::No(why), ..)) => Answer::text(403, why),
            Err(e) => {
                eprintln!("记不下别的设备说的：{e}");
                Answer::text(503, "记不下来")
            }
        }
    }
}

/// 这一台换了身份：要说的、数到第几句都从头来。
pub(super) fn clear(tx: &Transaction) -> DbResult<()> {
    tx.execute_batch(
        "DELETE FROM device_words; DELETE FROM device_counts; DELETE FROM device_introductions;",
    )
}

/// 它帮忙连接过。
pub(super) fn has_helped(tx: &Transaction, device: &str) -> DbResult<bool> {
    let helped: Option<bool> = tx
        .prepare_cached("SELECT helped FROM device_counts WHERE device = ?1")?
        .query_row([device], |r| r.get(0))
        .optional()?;
    Ok(helped.unwrap_or(false))
}

/// 它说自己帮忙连接：以后不听它介绍，等着的也去掉。它以后说不帮忙了也一样，直到重新配对。
pub(super) fn helps(tx: &Transaction, device: &str) -> DbResult<()> {
    count(tx, device)?;
    tx.execute(
        "UPDATE device_counts SET helped = 1 WHERE device = ?1",
        [device],
    )?;
    introduce::drop_by(tx, device)
}
