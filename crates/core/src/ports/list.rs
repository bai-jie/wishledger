//! B 上的单子：哪几台设备能连到哪个地址的哪个端口。默认是空的，没有写的一律连不到。
//!
//! 能不能连只由 [`given`] 说：每来一条连接现查。单子变少以后调用 [`Core::recheck_ports`]，
//! 已经开着、现在不许了的马上断开。

use rusqlite::{OptionalExtension, Row, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{place, wire};
use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    devices::{DeviceKey, OnDevice, devices_in},
    ledger::DbResult,
    text::{is_deceptive, same_name},
};

/// 最多几条。
const MOST: usize = 50;
const MAX_NAME: usize = 40;

/// 用户填的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PortSpec {
    pub name: String,
    /// 局域网里另一台的 IP 或主机名；空的是这台电脑
    #[serde(default)]
    pub host: Option<String>,
    pub port: u16,
    /// 给哪几台设备用
    pub devices: Vec<DeviceKey>,
}

/// 单子上的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PortEntry {
    pub id: String,
    #[serde(flatten)]
    pub spec: PortSpec,
    /// 现在有几条连接正经过它
    pub connections: usize,
}

/// 一条连到哪里。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub host: Option<String>,
    pub port: u16,
}

/// 某台设备能连到的一处，“自动同意”那一页列的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Granted {
    pub id: String,
    pub name: String,
    pub to: String,
    pub device: OnDevice,
    /// 什么时候给它的
    pub since: i64,
    /// 最近一次连过来
    pub used: Option<i64>,
    /// 现在有几条连接
    pub connections: usize,
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}

/// 这台设备现在能不能用这一条，能的话连到哪里。移除了的设备、改过的单子都马上算数。
pub(super) fn given(tx: &Transaction, id: &str, device: &DeviceKey) -> DbResult<Option<Target>> {
    tx.prepare_cached(
        "SELECT p.host, p.port FROM ports p
         JOIN port_devices g ON g.port = p.id
         JOIN devices d ON d.key = g.device AND d.removed IS NULL
         WHERE p.id = ?1 AND g.device = ?2",
    )?
    .query_row([id, &device.to_string()], |r| {
        Ok(Target {
            host: r.get(0)?,
            port: r.get(1)?,
        })
    })
    .optional()
}

/// 收回给一台设备的全部：移除了它，或不让它碰这一台了。
pub(crate) fn take_back(tx: &Transaction, device: &str) -> DbResult<()> {
    tx.execute("DELETE FROM port_devices WHERE device = ?1", [device])
        .map(|_| ())
}

/// 不认得一台设备了：它那边的端口在这一台上用过哪个数字，也不留。
pub(crate) fn forget_device(tx: &Transaction, device: &str) -> DbResult<()> {
    take_back(tx, device)?;
    tx.execute("DELETE FROM port_numbers WHERE device = ?1", [device])
        .map(|_| ())
}

fn row(r: &Row) -> DbResult<PortEntry> {
    Ok(PortEntry {
        id: r.get("id")?,
        spec: PortSpec {
            name: r.get("name")?,
            host: r.get("host")?,
            port: r.get("port")?,
            devices: vec![],
        },
        connections: 0,
    })
}

fn entries_in(tx: &Transaction) -> DbResult<Vec<PortEntry>> {
    let mut all: Vec<PortEntry> = tx
        .prepare_cached("SELECT * FROM ports ORDER BY time, id")?
        .query_map([], row)?
        .collect::<DbResult<_>>()?;
    let known = devices_in(tx)?;
    let mut given =
        tx.prepare_cached("SELECT 1 FROM port_devices WHERE port = ?1 AND device = ?2")?;
    for e in &mut all {
        for d in &known {
            if given.exists([&e.id, &d.key.to_string()])? {
                e.spec.devices.push(d.key);
            }
        }
    }
    Ok(all)
}

/// 核对用户填的，返回整理过的。
fn check(tx: &Transaction, id: &str, spec: PortSpec) -> DbResult<CommandResult<PortSpec>> {
    let bad = |m: String| Ok(Err(error(CommandErrorCode::Invalid, m)));
    let name = spec.name.trim();
    let same = same_name(name);
    if same.trim().is_empty() {
        return bad("要起个名字，如“家里的网页服务”".into());
    }
    if name.chars().count() > MAX_NAME || name.chars().any(is_deceptive) {
        return bad(format!(
            "名字最多 {MAX_NAME} 个字，不能有换行或看不见的字符"
        ));
    }
    let all = entries_in(tx)?;
    if (all.iter()).any(|e| e.id != id && same_name(&e.spec.name) == same) {
        return bad(format!("已经有一条叫“{name}”"));
    }
    let host = match place::read_host(spec.host.as_deref().unwrap_or_default(), spec.port) {
        Ok(h) => h,
        Err(m) => return bad(m),
    };
    let known = devices_in(tx)?;
    let mut devices = spec.devices;
    if devices.iter().any(|k| known.iter().all(|d| d.key != *k)) {
        return bad("有一台设备不认得，可能刚移除".into());
    }
    devices.sort_by_key(|k| k.0);
    devices.dedup();
    let name = name.into();
    Ok(Ok(PortSpec {
        name,
        host,
        devices,
        ..spec
    }))
}

fn write(tx: &Transaction, id: &str, time: i64, s: &PortSpec) -> DbResult<()> {
    tx.execute(
        "INSERT INTO ports(id, name, host, port, time) VALUES(?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET name = ?2, host = ?3, port = ?4",
        params![id, s.name, s.host, s.port, time],
    )?;
    let keys: Vec<String> = s.devices.iter().map(DeviceKey::to_string).collect();
    // 本来就给了的，什么时候给的不变
    tx.execute(
        "DELETE FROM port_devices WHERE port = ?1 AND device NOT IN (SELECT value FROM json_each(?2))",
        [id, &to_value(&keys).to_string()],
    )?;
    for k in &keys {
        tx.execute(
            "INSERT OR IGNORE INTO port_devices(port, device, time) VALUES(?1, ?2, ?3)",
            params![id, k, time],
        )?;
    }
    Ok(())
}

fn gone() -> CommandError {
    error(CommandErrorCode::NotFound, "没有这一条，可能已经删除")
}

impl Core {
    /// 加一条。写在流里的是编号，所以用随机的：删掉以后不会轮到别的一条。
    pub(crate) fn add_port(&self, spec: PortSpec) -> CommandResult<()> {
        let mut b = [0; 8];
        getrandom::fill(&mut b)
            .map_err(|e| error(CommandErrorCode::Internal, format!("取不到随机数：{e}")))?;
        let id: String = b.iter().map(|b| format!("{b:02x}")).collect();
        self.store.tx(|tx| {
            let n: i64 = tx.query_row("SELECT COUNT(*) FROM ports", [], |r| r.get(0))?;
            if n >= MOST as i64 {
                let m = format!("最多 {MOST} 条，先删掉不用的");
                return Ok(Err(error(CommandErrorCode::NotReady, m)));
            }
            match check(tx, &id, spec)? {
                Ok(s) => write(tx, &id, self.now(), &s).map(Ok),
                Err(e) => Ok(Err(e)),
            }
        })?
    }

    /// 改一条。连到哪里变了、不再给的设备，正连着的马上断开。
    pub(crate) fn change_port(&self, id: &str, spec: PortSpec) -> CommandResult<()> {
        let done = self.store.tx(|tx| {
            if entries_in(tx)?.iter().all(|e| e.id != id) {
                return Ok(Err(gone()));
            }
            match check(tx, id, spec)? {
                Ok(s) => write(tx, id, self.now(), &s).map(Ok),
                Err(e) => Ok(Err(e)),
            }
        })?;
        self.recheck_ports();
        done
    }

    pub(crate) fn remove_port(&self, id: &str) -> CommandResult<()> {
        let n = self.store.tx(|tx| {
            tx.execute("DELETE FROM port_devices WHERE port = ?1", [id])?;
            tx.execute("DELETE FROM ports WHERE id = ?1", [id])
        })?;
        self.recheck_ports();
        if n > 0 { Ok(()) } else { Err(gone()) }
    }

    /// 一条不再给一台设备用。
    pub(crate) fn revoke_port(&self, id: &str, device: &DeviceKey) -> CommandResult<()> {
        let n = self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM port_devices WHERE port = ?1 AND device = ?2",
                [id, &device.to_string()],
            )
        })?;
        self.recheck_ports();
        if n > 0 { Ok(()) } else { Err(gone()) }
    }

    pub(super) fn port_entries(&self) -> DbResult<Vec<PortEntry>> {
        let mut all = self.store.tx(entries_in)?;
        for e in &mut all {
            e.connections = self.ports.serving(&e.id, None);
        }
        Ok(all)
    }

    /// 给了这台设备的，它来问时看到的。
    pub(super) fn ports_for(&self, device: &DeviceKey) -> DbResult<wire::AllGiven> {
        let all = self.store.tx(entries_in)?;
        let theirs = all.into_iter().filter(|e| e.spec.devices.contains(device));
        let ports = theirs.map(|e| wire::Given {
            id: e.id,
            name: e.spec.name,
            port: e.spec.port,
            here: e.spec.host.is_none(),
        });
        Ok(wire::AllGiven {
            ports: ports.collect(),
        })
    }

    /// 这台设备刚连上了一条，记下什么时候用过。
    pub(super) fn used_port(&self, id: &str, device: &DeviceKey) -> DbResult<()> {
        let now = self.now();
        self.store.tx(|tx| {
            tx.execute(
                "UPDATE port_devices SET used = ?3 WHERE port = ?1 AND device = ?2",
                params![id, device.to_string(), now],
            )
            .map(|_| ())
        })
    }

    /// 哪台设备能连到哪里，一处一项。
    pub(crate) fn granted_ports(&self) -> DbResult<Vec<Granted>> {
        let (all, known) = (self.store.tx(entries_in)?, self.devices()?);
        let times: Vec<(String, String, i64, Option<i64>)> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT port, device, time, used FROM port_devices")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect()
        })?;
        let mut out = vec![];
        for e in &all {
            let host = e.spec.host.as_deref().unwrap_or("这台电脑");
            let to = format!("{host} 的端口 {}", e.spec.port);
            for d in known.iter().filter(|d| e.spec.devices.contains(&d.key)) {
                let key = d.key.to_string();
                let Some((.., since, used)) = times.iter().find(|t| t.0 == e.id && t.1 == key)
                else {
                    continue;
                };
                out.push(Granted {
                    since: *since,
                    used: *used,
                    connections: self.ports.serving(&e.id, Some(&d.key)),
                    id: e.id.clone(),
                    name: e.spec.name.clone(),
                    to: to.clone(),
                    device: OnDevice {
                        key: d.key,
                        name: d.name.clone(),
                        removed: false,
                    },
                });
            }
        }
        Ok(out)
    }
}
