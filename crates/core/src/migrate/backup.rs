//! 升级前的备份：数据目录里的 `before-upgrade/ledger-旧格式.db`，只有自己能读，一次只留一份。
//! 里面没有密钥的值（在 `secrets.json`，不复制）。
//!
//! 里面有用户以后可能删除的内容，所以用户一删除什么（都经过 `Store::checkpoint`）就整份删掉，
//! 平时 7 天后自动删。按时间自动清理的内容会在里面多留到那时，界面上写明。

use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::check;
use crate::{
    core::{Core, json_column},
    ledger::{DbResult, Store, refused},
    models::DAY,
};

const DIR: &str = "before-upgrade";
/// 设置表里记着它是什么时候做的。
pub(super) const KEY: &str = "before_upgrade";
/// 留几天。用户定的内容保留天数更短时，按那个。
const KEEP_DAYS: u32 = 7;
/// 除了账本本身，再多留这么多空。
const SPARE: u64 = 16 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Noted {
    from: u32,
    /// 升级时最后一条记录
    record: i64,
    /// 从什么时候算起；升级时还不知道时间对不对，第一次清理时才写
    since: Option<i64>,
}

/// 给界面看的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeBackup {
    pub bytes: u64,
    /// 什么时候自动删（毫秒时间戳）；还没有算出来就没有
    pub until: Option<i64>,
}

pub(crate) fn dir(ledger: &Path) -> PathBuf {
    ledger.with_file_name(DIR)
}

fn failed(what: &str, e: io::Error) -> rusqlite::Error {
    refused(format!("{what}：{e}"))
}

/// 备份一份，事务里改过的每一页在 WAL 里又一份，最后账本可能变大。
pub(super) fn check_room(ledger: &Path) -> DbResult<()> {
    let size = |p: PathBuf| p.metadata().map_or(0, |m| m.len());
    let mut wal = ledger.as_os_str().to_owned();
    wal.push("-wal");
    let need = 3 * (size(ledger.into()) + size(wal.into())) + SPARE;
    let free = free(ledger)?;
    if free >= need {
        return Ok(());
    }
    Err(refused(format!(
        "升级数据要先做备份，空间不够：要空出 {} MB，现在只有 {} MB。数据没有动，腾出空间后再打开",
        need.div_ceil(1 << 20),
        free >> 20
    )))
}

#[cfg(test)]
thread_local! {
    /// 当作只剩这么多空间。
    pub(crate) static FREE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn free(ledger: &Path) -> DbResult<u64> {
    #[cfg(test)]
    if let Some(n) = FREE.get() {
        return Ok(n);
    }
    let at = ledger.parent().unwrap_or(ledger);
    let s = rustix::fs::statvfs(at).map_err(|e| failed("看不到还剩多少空间", e.into()))?;
    Ok(s.f_bavail.saturating_mul(s.f_frsize))
}

/// 用 SQLite 自己的 `VACUUM INTO`：是同一时刻的完整一份，也不带已经删掉的内容留下的空页。
/// 先写成别的名字，核对过再改名：有这个名字的就是完整的。
pub(super) fn make(conn: &Connection, dir: &Path, from: u32) -> DbResult<()> {
    // 上一次留下的，或做到一半的
    remove(dir)?;
    (DirBuilder::new().mode(0o700).create(dir))
        .and_then(|()| fs::set_permissions(dir, Permissions::from_mode(0o700)))
        .map_err(|e| failed("建不了放备份的文件夹", e))?;
    let done = write_copy(conn, dir, from);
    if done.is_err() {
        let _ = remove(dir);
    }
    done
}

fn write_copy(conn: &Connection, dir: &Path, from: u32) -> DbResult<()> {
    let new = dir.join("new.db");
    let file = (OpenOptions::new().write(true).create_new(true).mode(0o600))
        .open(&new)
        .map_err(|e| failed("建不了备份文件", e))?;
    let name = new
        .to_str()
        .ok_or_else(|| refused("数据目录的路径不是 UTF-8"))?;
    conn.execute("VACUUM INTO ?1", [name])?;
    super::fault("copied");
    let copy = Connection::open_with_flags(&new, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check::sound(&copy)?;
    let version: u32 = copy.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != from || check::counts(&copy)? != check::counts(conn)? {
        return Err(refused("备份和原来的不一样"));
    }
    drop(copy);
    let unsaved = |e| failed("备份没有写到磁盘上", e);
    file.sync_all().map_err(unsaved)?;
    fs::rename(&new, dir.join(format!("ledger-{from}.db")))
        .map_err(|e| failed("备份改不了名", e))?;
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        File::open(d).and_then(|d| d.sync_all()).map_err(unsaved)?;
    }
    Ok(())
}

/// 上一次从这个格式升级时中途停了：没有成功的会删掉备份，升好了的留着的是更旧的格式。
pub(super) fn is_unfinished(dir: &Path, from: u32) -> bool {
    dir.join("new.db").exists() || dir.join(format!("ledger-{from}.db")).exists()
}

/// 删掉备份，连同做到一半的；没有就什么都不做。
pub(crate) fn remove(dir: &Path) -> DbResult<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(failed(
            &format!(
                "升级前的备份删不掉，里面可能还有你删除过的内容，请自己删掉 {}",
                dir.display()
            ),
            e,
        )),
        _ => Ok(()),
    }
}

pub(super) fn note(tx: &Transaction, from: u32) -> DbResult<()> {
    let record = tx.query_row("SELECT COALESCE(MAX(id), 0) FROM records", [], |r| r.get(0))?;
    write(
        tx,
        &Noted {
            from,
            record,
            since: None,
        },
    )
}

fn write(tx: &Transaction, n: &Noted) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO config(key, value) VALUES(?1, ?2)",
        params![KEY, json!(n).to_string()],
    )
    .map(|_| ())
}

fn noted(tx: &Transaction) -> DbResult<Option<Noted>> {
    tx.query_row("SELECT value FROM config WHERE key = ?1", [KEY], |r| {
        json_column(&r.get::<_, String>(0)?)
    })
    .optional()
}

/// 升级以后，用户删除过什么没有。平时删除完就会删备份；这里补上正好在中间断电、或那时没删掉的。
fn deleted_since(tx: &Transaction, record: i64) -> DbResult<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM records WHERE id > ?1 AND (type IN ('contents_deleted', 'history_deleted')
           OR type = 'command' AND json_valid(body) AND json_extract(body, '$.command') IN (
             'uninstall', 'clear_app_data', 'remove_app_data', 'delete_contents', 'delete_history', 'set_content_retention')))",
        [record],
        |r| r.get(0),
    )
}

impl Store {
    /// 到期了，或该跟着删的，就删掉备份。`days`：用户定的内容保留天数。
    pub(crate) fn expire_backup(&self, steady: i64, days: Option<u32>) -> DbResult<()> {
        let dir = self.backup_dir();
        if !dir.exists() {
            return Ok(());
        }
        let over = self.tx(|tx| {
            // 没有记着的，是升级没做完时留下的
            let Some(mut n) = noted(tx)? else {
                return Ok(true);
            };
            if n.since.is_none() {
                n.since = Some(steady);
                write(tx, &n)?;
            }
            Ok(until(&n, days).is_some_and(|t| t <= steady) || deleted_since(tx, n.record)?)
        })?;
        match over {
            true => remove(dir),
            false => Ok(()),
        }
    }
}

fn until(n: &Noted, days: Option<u32>) -> Option<i64> {
    let days = days.map_or(KEEP_DAYS, |d| d.min(KEEP_DAYS));
    Some(n.since? + i64::from(days) * DAY)
}

impl Core {
    pub(crate) fn upgrade_backup(&self) -> DbResult<Option<UpgradeBackup>> {
        let Ok(all) = self.store.backup_dir().read_dir() else {
            return Ok(None);
        };
        let bytes = (all.flatten())
            .filter_map(|f| Some(f.metadata().ok()?.len()))
            .sum();
        let noted = self.store.tx(noted)?;
        let days = self.retention()?.days;
        Ok(Some(UpgradeBackup {
            bytes,
            until: noted.and_then(|n| until(&n, days)),
        }))
    }
}
