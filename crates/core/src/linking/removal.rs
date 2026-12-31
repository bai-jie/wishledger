//! 在一台上移除了一台自己的设备，告诉别的自己的设备：它们马上断开、不再认得它。
//!
//! 听来的只会收紧，加不回什么。被偷的那台假冒说“移除了某某”，最多让用户重新配对一次；所以不必分对错，
//! 听到就照做，写明是哪台说的。谁先说的算数：移除了的那台以后说什么都不听（见 words.rs 的 `hear_word`）。
//! 不转手：只有用户亲手移除的那台去说，听来的不往下说。

use rusqlite::{Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    giving,
    introduce::gone,
    words::{REMOVE, put},
};
use crate::{
    core::{Core, Limits},
    devices::{Device, DeviceKey, drop_in},
    ledger::{DbResult, NewRecord, RecordType, append},
    news::SYSTEM,
};

/// 听来的写在页面上多久。
const SHOWN: i64 = 30 * 24 * 3600 * 1000;
/// 最多写几台。
const LISTED: usize = 10;
/// 不认得的那些，最多记几台：对方想说多少就说多少。
const UNKNOWN: i64 = 100;

/// 别的自己的设备说移除了、这一台也跟着移除了的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToldRemoved {
    pub key: DeviceKey,
    /// 那时在这一台上叫它什么
    pub name: String,
    /// 谁说的，那时叫它什么
    pub by: String,
    /// 说的那台现在还认得，就是它的设备公钥
    pub by_key: Option<DeviceKey>,
    /// 这一台什么时候听到的
    pub time: i64,
}

/// 用户在这一台上移除了 `device`：记下要告诉别的自己的设备。别人的设备谁也不告诉。
pub(crate) fn tell_removed(tx: &Transaction, device: &str, known: &[Device]) -> DbResult<()> {
    if !(known.iter()).any(|d| d.mine && d.key.to_string() == device) {
        return Ok(());
    }
    for d in known.iter().filter(|d| d.mine) {
        let to = d.key.to_string();
        if to != device {
            put(tx, &to, device, REMOVE)?;
        }
    }
    Ok(())
}

/// 听到 `by` 说移除了 `about`，在同一个事务里照做。返回本来认得的那台：提交以后要断开它。
pub(super) fn hear(
    tx: &Transaction,
    limits: &Limits,
    now: i64,
    by: &Device,
    about: &DeviceKey,
    known: &[Device],
) -> DbResult<Option<Device>> {
    let it = about.to_string();
    tx.execute("DELETE FROM device_introductions WHERE device = ?1", [&it])?;
    let found = known.iter().find(|d| d.key == *about);
    let room = gone(tx)? < limits.devices_gone;
    let sql = |how: &str| {
        format!(
            "INSERT OR {how} INTO devices_gone(device, time, how, by, by_name, name)
             VALUES(?1, ?2, 'told', ?3, ?4, ?5)"
        )
    };
    let from = by.key.to_string();
    let Some(d) = found else {
        // 以后有人介绍它时写得出来
        let sql_count = "SELECT COUNT(*) FROM devices_gone WHERE how = 'told' AND name = ''";
        let unknown: i64 = tx.query_row(sql_count, [], |r| r.get(0))?;
        if room && unknown < UNKNOWN {
            tx.execute(&sql("IGNORE"), params![it, now, from, by.name, ""])?;
        }
        return Ok(None);
    };
    giving::lost(tx, now, &it, &d.name)?;
    drop_in(tx, now, &it)?;
    if room {
        tx.execute(&sql("REPLACE"), params![it, now, from, by.name, d.name])?;
    }
    // 账本里留一条，没有应用要处理它。只写设备公钥，名字在上面的表里
    let body = json!({
        "type": "device.removed", "source": "device", "depth": 0, "deliver_to": [],
        "payload": {"device": it, "by": from},
    });
    append(tx, now, NewRecord::new(RecordType::Event, body))?;
    Ok(Some(d.clone()))
}

impl Core {
    /// 听来的，新的在前。
    pub(super) fn told_removed(&self, known: &[Device]) -> DbResult<Vec<ToldRemoved>> {
        let after = self.steady_now()? - SHOWN;
        self.store.tx(|tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT device, name, by, by_name, time FROM devices_gone
                 WHERE how = 'told' AND name <> '' AND time > ?1 ORDER BY time DESC, device LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![after, LISTED as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?, r.get(4)?))
            })?;
            let mut all = vec![];
            for row in rows {
                let (device, name, from, by, time) = row?;
                let Ok(key) = device.parse() else { continue };
                let by_key = known.iter().map(|d| d.key).find(|k| k.to_string() == from);
                all.push(ToldRemoved {
                    key,
                    name,
                    by,
                    by_key,
                    time,
                });
            }
            Ok(all)
        })
    }

    /// 还不知道这一台移除过什么的几台，写它们的名字。
    pub(super) fn untold(&self, known: &[Device]) -> DbResult<Vec<String>> {
        let all: Vec<String> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT DISTINCT device FROM device_words WHERE act = ?1")?
                .query_map([REMOVE], |r| r.get(0))?
                .collect()
        })?;
        let left = known.iter().filter(|d| all.contains(&d.key.to_string()));
        Ok(left.map(|d| d.name.clone()).collect())
    }

    /// 听来的移除了一台：断开它，告诉用户是谁说的。
    pub(super) fn was_told_removed(&self, by: &Device, d: &Device) {
        if let Err(e) = self.after_drop(&d.key) {
            eprintln!("移除“{}”以后没有收拾完：{e}", d.name);
        }
        let title = format!("“{}”移除了“{}”", by.name, d.name);
        let body = format!(
            "这一台也不再认得它。不是你做的话，“{}”可能在别人手里：移除它，再重新配对别的。",
            by.name
        );
        self.notify(SYSTEM, &title, &body, "devices");
        if let Err(e) = self.notify_lost(&d.key, &d.name) {
            eprintln!("查不了给过“{}”哪些密钥：{e}", d.name);
        }
    }
}
