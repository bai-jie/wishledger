//! 介绍一台新的自己的设备：这一台和两台都当面配对过，就让它们互相知道，不用再两两扫码。
//!
//! 听到的介绍只是**让用户看一眼**：记下来等用户在这一台上同意，同意以前不连它，它来连也是陌生人。
//! 要防的是一台自己的设备被偷走、攻破以后，介绍一台冒充的，起名叫“我的手机”，骗用户点同意：
//! - 写明是哪台介绍的（这一台上起的名字）、对方的名字是它自己起的、是不是重名、是不是移除过。
//! - 同意前能核对一串数字（`word::digits`），真的那台上显示的一样。
//! - 只收和这一台当面配对过的那台说的（[`hear`]），由介绍认得的说了不算；听来的也不再往下说。帮忙连接的设备不能介绍。
//! - 介绍它的那台移除了，还没有同意的一起没有了。

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    not_ready,
    words::{INTRODUCE, Taken, has_helped, put},
};
use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, Limits, json_column},
    devices::{Device, DeviceKey, DeviceKind, DeviceRights, NewDevice, tidy_name},
    ledger::DbResult,
    link::{network::Address, word::digits},
    news::SYSTEM,
    text::same_name,
};

/// 一台设备在 [`DAY`] 里最多为它弹几次通知；再多的只在页面上看得到。
const POPS: usize = 3;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// 一个地址最多记几个 IP，和问候时一样。
const IPS: usize = 16;

/// 别的自己的设备介绍来的一台，等用户同意。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Introduced {
    pub key: DeviceKey,
    /// 先填上的名字，用户可以改
    pub name: String,
    /// 它自己报的名字，不可信；去掉了看不见的字
    pub said: String,
    pub kind: DeviceKind,
    /// 哪几台介绍的，写的是在这一台上叫它们什么
    pub by: Vec<String>,
    /// 这一台什么时候听到的
    pub time: i64,
    /// 核对数字，那台上显示的应当一样；互联没有开着时没有
    pub number: Option<String>,
    /// 已经有一台叫这个名字，或就叫这一台的名字
    pub same_name: bool,
    pub removed: Option<RemovedBefore>,
}

/// 介绍来的一台，以前移除过。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemovedBefore {
    pub time: i64,
    /// 哪台自己的设备说移除的，那时叫它什么；没有的是用户在这一台上移除的
    pub by: Option<String>,
}

/// 一台认得的设备是由介绍来的，没有当面配对过。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IntroducedBy {
    /// 谁介绍的，那时叫它什么
    pub by: String,
    /// 用户什么时候同意的
    pub time: i64,
    pub number: Option<String>,
}

/// 介绍的那台说的。
pub(super) struct Said<'a> {
    pub name: &'a str,
    pub kind: DeviceKind,
    pub at: &'a Address,
}

#[derive(Default)]
pub(super) struct Seen {
    /// 算一次要一点时间，页面几秒问一次
    digits: Mutex<HashMap<(DeviceKey, DeviceKey), String>>,
    popped: Mutex<HashMap<DeviceKey, Vec<Instant>>>,
}

fn refused(m: &str) -> CommandError {
    CommandError::new(CommandErrorCode::Stale, m)
}

/// 听到了一句介绍。返回收不收，是不是新的一台。
pub(super) fn hear(
    tx: &Transaction,
    limits: &Limits,
    now: i64,
    by: &Device,
    about: &DeviceKey,
    said: &Said,
    known: &[Device],
) -> DbResult<(Taken, bool)> {
    let (it, from) = (about.to_string(), by.key.to_string());
    if has_helped(tx, &from)? {
        return Ok((Taken::No("帮忙连接的设备不能介绍"), false));
    }
    if was_introduced(tx, &from)? {
        drop_by(tx, &from)?;
        return Ok((Taken::No("没有当面配对过的不能介绍"), false));
    }
    // 早就认得的，用户说过不要的，都不再问
    let nothing = Ok((Taken::Yes, false));
    let declined: bool = tx
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM devices_gone WHERE device = ?1 AND how = 'declined')",
        )?
        .query_row([&it], |r| r.get(0))?;
    // 移除过的记满了：说不出它是不是移除过，就不收了，只能当面配对
    if declined || known.iter().any(|d| d.key == *about) || gone(tx)? >= limits.devices_gone {
        return nothing;
    }
    let all: Vec<(String, String)> = tx
        .prepare_cached("SELECT device, by FROM device_introductions")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<DbResult<_>>()?;
    let waiting = all.iter().any(|(d, _)| *d == it);
    if !all.contains(&(it.clone(), from.clone())) {
        let count = |f: &dyn Fn(&(String, String)) -> bool| all.iter().filter(|x| f(x)).count();
        if count(&|(_, b)| *b == from) >= limits.introductions / 2
            || count(&|_| true) >= limits.introductions
        {
            return Ok((Taken::Later("等用户看的太多了"), false));
        }
    }
    let mut at = said.at.clone();
    at.ips.truncate(IPS);
    let kind = to_value(&said.kind);
    tx.execute(
        "INSERT INTO device_introductions(device, by, name, kind, address, time) VALUES(?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(device, by) DO UPDATE SET name = ?3, kind = ?4, address = ?5",
        params![
            it,
            from,
            tidy_name(said.name),
            kind.to_string(),
            to_value(&at).to_string(),
            now
        ],
    )?;
    Ok((Taken::Yes, !waiting))
}

/// 这一台由介绍认得它，没有当面配对过。
pub(super) fn was_introduced(tx: &Transaction, device: &str) -> DbResult<bool> {
    tx.prepare_cached("SELECT 1 FROM device_introducers WHERE device = ?1")?
        .exists([device])
}

/// 记着移除过、不要的几台。
pub(super) fn gone(tx: &Transaction) -> DbResult<usize> {
    tx.prepare_cached("SELECT COUNT(*) FROM devices_gone")?
        .query_row([], |r| r.get::<_, i64>(0))
        .map(|n| n as usize)
}

/// 这台以后不听它介绍，或移除了。
pub(super) fn drop_by(tx: &Transaction, by: &str) -> DbResult<()> {
    tx.execute("DELETE FROM device_introductions WHERE by = ?1", [by])
        .map(|_| ())
}

/// 记下用户移除过、不要的一台。记满了就不再记，也不再收介绍（见 [`hear`]）。
pub(crate) fn note_gone(
    tx: &Transaction,
    most: usize,
    now: i64,
    device: &str,
    how: &str,
) -> DbResult<()> {
    if gone(tx)? < most {
        tx.execute(
            "INSERT OR REPLACE INTO devices_gone(device, time, how) VALUES(?1, ?2, ?3)",
            params![device, now, how],
        )?;
    }
    Ok(())
}

/// 用户同意了一台，和它在同一个事务里。`through`：是由介绍来的；否则是当面配对的，
/// 要让当面配对过的别的自己的设备知道，也让它知道它们。`helps`：这一台帮忙连接，就不介绍。
/// 返回由介绍来的在哪里。
pub(crate) fn added(
    tx: &Transaction,
    limits: &Limits,
    now: i64,
    d: &NewDevice,
    through: bool,
    helps: bool,
    known: &[Device],
) -> DbResult<CommandResult<()>> {
    let it = d.key.to_string();
    if through {
        let by: Option<String> = tx
            .prepare_cached(
                "SELECT by FROM device_introductions WHERE device = ?1 ORDER BY time, by",
            )?
            .query_row([&it], |r| r.get(0))
            .optional()?;
        let Some(by) = by else {
            return Ok(Err(refused(
                "这条介绍已经不在了：介绍它的那台可能刚移除。请在两台上重新配对",
            )));
        };
        let name = known.iter().find(|x| x.key.to_string() == by);
        tx.execute(
            "INSERT OR REPLACE INTO device_introducers(device, by, name, time) VALUES(?1, ?2, ?3, ?4)",
            params![it, by, name.map_or("", |x| &x.name), now],
        )?;
    } else {
        tx.execute("DELETE FROM device_introducers WHERE device = ?1", [&it])?;
        tx.execute(
            "UPDATE device_counts SET helped = 0 WHERE device = ?1",
            [&it],
        )?;
    }
    tx.execute("DELETE FROM device_introductions WHERE device = ?1", [&it])?;
    // 记满过的就一直是满的：可能有没记下的
    if gone(tx)? < limits.devices_gone {
        tx.execute("DELETE FROM devices_gone WHERE device = ?1", [&it])?;
    }
    tx.execute(
        "DELETE FROM device_words WHERE device = ?1 OR about = ?1",
        [&it],
    )?;
    if !d.mine || through {
        drop_by(tx, &it)?;
    }
    if !d.mine || through || helps {
        return Ok(Ok(()));
    }
    for x in known.iter().filter(|x| x.mine && x.key != d.key) {
        let other = x.key.to_string();
        // 只介绍两台都当面配对过的，听来的不往下传
        if !was_introduced(tx, &other)? {
            put(tx, &other, &it, INTRODUCE)?;
            put(tx, &it, &other, INTRODUCE)?;
        }
    }
    Ok(Ok(()))
}

/// 移除了一台，和它在同一个事务里。它介绍的、要跟它说的都不算了。
pub(crate) fn removed(tx: &Transaction, device: &str) -> DbResult<()> {
    drop_by(tx, device)?;
    tx.execute("DELETE FROM device_introducers WHERE device = ?1", [device])?;
    tx.execute("DELETE FROM taken_gifts WHERE device = ?1", [device])?;
    tx.execute(
        "DELETE FROM device_words WHERE device = ?1 OR about = ?1",
        [device],
    )
    .map(|_| ())
}

impl Core {
    /// 两台的核对数字。
    fn digits(&self, me: Option<&DeviceKey>, it: &DeviceKey) -> Option<String> {
        let me = me?;
        let seen = &self.linking.words.introduced.digits;
        let mut all = seen.lock().unwrap_or_else(PoisonError::into_inner);
        // 只为正在看的几台，不会多
        if all.len() > 200 {
            all.clear();
        }
        let one = all.entry((*me, *it)).or_insert_with(|| digits(me, it));
        Some(one.clone())
    }

    pub(super) fn my_key(&self) -> Option<DeviceKey> {
        self.linking.state().on.as_ref().map(|on| on.me.key())
    }

    /// 有几台等用户同意。
    pub(crate) fn introduced_count(&self) -> DbResult<usize> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT COUNT(DISTINCT device) FROM device_introductions")?
                .query_row([], |r| r.get::<_, i64>(0))
                .map(|n| n as usize)
        })
    }

    /// 等用户同意的几台，先听到的在前。
    pub(super) fn introduced(&self, known: &[Device], own: &str) -> DbResult<Vec<Introduced>> {
        type One = (
            DeviceKey,
            String,
            DeviceKind,
            i64,
            Option<RemovedBefore>,
            Vec<String>,
        );
        let all: Vec<One> = self.store.tx(|tx| {
            let mut all: Vec<One> = vec![];
            let mut stmt = tx.prepare_cached(
                "SELECT i.device, i.by, i.name, i.kind, i.time, COALESCE(
                   (SELECT time FROM devices_gone g WHERE g.device = i.device),
                   (SELECT removed FROM devices d WHERE d.key = i.device)),
                   (SELECT by_name FROM devices_gone g WHERE g.device = i.device AND how = 'told')
                 FROM device_introductions i ORDER BY i.time, i.device, i.by",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let (key, by): (String, String) = (r.get(0)?, r.get(1)?);
                let Ok(key) = key.parse::<DeviceKey>() else {
                    continue;
                };
                let by = known.iter().find(|d| d.key.to_string() == by);
                let by = by.map(|d| d.name.clone());
                match all.iter_mut().find(|x| x.0 == key) {
                    // 几台都介绍了：名字照先说的那台
                    Some(x) => x.5.extend(by),
                    None => all.push((
                        key,
                        r.get(2)?,
                        json_column(&r.get::<_, String>(3)?)?,
                        r.get(4)?,
                        match r.get::<_, Option<i64>>(5)? {
                            Some(time) => Some(RemovedBefore {
                                time,
                                by: r.get(6)?,
                            }),
                            None => None,
                        },
                        by.into_iter().collect(),
                    )),
                }
            }
            Ok(all)
        })?;
        let me = self.my_key();
        all.into_iter()
            .map(|(key, said, kind, time, removed, by)| {
                let said = match said.is_empty() {
                    true => kind.title().into(),
                    false => said,
                };
                let same = same_name(&said);
                let names = known.iter().map(|d| &*d.name).chain([own]);
                Ok(Introduced {
                    name: self.suggest_device_name(&key, &said, kind)?,
                    same_name: names.into_iter().any(|n| same_name(n) == same),
                    number: self.digits(me.as_ref(), &key),
                    key,
                    said,
                    kind,
                    by,
                    time,
                    removed,
                })
            })
            .collect()
    }

    /// 由介绍认得的几台，各是谁介绍的。
    pub(super) fn introducers(&self) -> DbResult<HashMap<DeviceKey, IntroducedBy>> {
        let me = self.my_key();
        let all: Vec<(String, String, i64)> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT device, name, time FROM device_introducers")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect()
        })?;
        let one = |(key, by, time): (String, String, i64)| {
            let key = key.parse().ok()?;
            let number = self.digits(me.as_ref(), &key);
            Some((key, IntroducedBy { by, time, number }))
        };
        Ok(all.into_iter().filter_map(one).collect())
    }

    /// 用户在这一台上看过、同意了。什么权限都不给，那台也要同意这一台才连得上。
    pub(crate) fn accept_introduced(&self, device: DeviceKey, name: String) -> CommandResult<()> {
        if self.my_key().is_none() {
            return Err(not_ready("互联没有开着，核对不了，先打开再同意"));
        }
        let found: Option<(String, String, String)> = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT name, kind, address FROM device_introductions WHERE device = ?1 ORDER BY time, by",
            )?
            .query_row([device.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
        })?;
        let Some((said, kind, at)) = found else {
            return Err(refused("这条介绍已经不在了，请刷新再看"));
        };
        let new = NewDevice {
            key: device,
            name,
            said,
            kind: json_column(&kind)?,
            mine: true,
            rights: DeviceRights::None,
        };
        self.add_introduced(new)?;
        self.note_link(&device, Some(&json_column(&at)?), None)?;
        self.settle_links();
        self.greet_soon(&device);
        Ok(())
    }

    /// 用户不要这一台：再有人介绍也不问了。要用的话当面配对。
    pub(crate) fn decline_introduced(&self, device: &DeviceKey) -> CommandResult<()> {
        let (now, most) = (self.now(), self.limits().devices_gone);
        let some = self.store.tx(|tx| {
            let it = device.to_string();
            let sql = "DELETE FROM device_introductions WHERE device = ?1";
            let some = tx.execute(sql, [&it])? > 0;
            if some {
                note_gone(tx, most, now, &it, "declined")?;
            }
            Ok(some)
        })?;
        match some {
            true => Ok(()),
            false => Err(refused("这条介绍已经不在了，请刷新再看")),
        }
    }

    /// 告诉用户有新的一台等着看。只写是哪台介绍的：别的都是对方说的。
    pub(super) fn notify_introduced(&self, by: &Device, about: &DeviceKey) {
        {
            let seen = &self.linking.words.introduced.popped;
            let mut all = seen.lock().unwrap_or_else(PoisonError::into_inner);
            let times = all.entry(by.key).or_default();
            times.retain(|t| t.elapsed() < DAY);
            if times.len() >= POPS {
                return;
            }
            times.push(Instant::now());
        }
        let title = format!("“{}”介绍了一台设备", by.name);
        let body = "要认得它的话，核对数字以后在这一台上同意。不同意以前，它连不上这一台。";
        self.notify(SYSTEM, &title, body, &format!("devices/new-{about}"));
    }
}
