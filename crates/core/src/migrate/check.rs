//! 升级提交之前的核对。这里可以用现在的类型：核对的就是升完以后别处读不读得出来。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, Transaction};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::backup;
use crate::{
    app_file::FromFile,
    approver::{self, Requester},
    asking::PendingApproval,
    clock,
    command::Plan,
    contents,
    core::{app_rows, json_column},
    devices::{DeviceKind, DeviceRights, devices_in},
    explain::Explanation,
    ledger::{self, COLUMNS, DbResult, from_row, refused},
    link::network::Address,
    linking,
    llm::{LlmConfig, LlmUse},
    looks,
    mail::{self, accounts::MailAccount},
    manifest::Package,
    models::{ModelConfig, ModelService},
    secrets::SecretSpec,
    ui::view::Glance,
    wish,
};

/// 这几张表的行数可以变少：对不上的规则、按旧接口预演的计划、再画一次就有的要点。
const MAY_SHRINK: &[&str] = &["rules", "plans", "glances"];

/// 数据库文件是好的。
pub(super) fn sound(conn: &Connection) -> DbResult<()> {
    let said: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    match said.as_str() {
        "ok" => Ok(()),
        s => Err(refused(format!("数据库文件有损坏：{s}"))),
    }
}

/// 每张表有几行。
pub(super) fn counts(conn: &Connection) -> DbResult<BTreeMap<String, i64>> {
    (tables(conn)?.into_iter())
        .map(|t| {
            let sql = format!("SELECT COUNT(*) FROM \"{t}\"");
            Ok((t, conn.query_row(&sql, [], |r| r.get(0))?))
        })
        .collect()
}

fn tables(conn: &Connection) -> DbResult<Vec<String>> {
    conn.prepare(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND substr(name, 1, 7) <> 'sqlite_'",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

/// 每张表有哪些列，和是不是 `WITHOUT ROWID`。不管先后。
fn columns(conn: &Connection) -> DbResult<BTreeMap<String, BTreeSet<String>>> {
    let mut all = BTreeMap::new();
    for t in tables(conn)? {
        let mut cols: BTreeSet<String> = conn
            .prepare(
                "SELECT json_array(name, type, \"notnull\", dflt_value, pk) FROM pragma_table_info(?1)",
            )?
            .query_map([&t], |r| r.get(0))?
            .collect::<DbResult<_>>()?;
        let bare: bool = conn.query_row(
            "SELECT wr FROM pragma_table_list WHERE schema = 'main' AND name = ?1",
            [&t],
            |r| r.get(0),
        )?;
        cols.insert(format!("WITHOUT ROWID {bare}"));
        all.insert(t, cols);
    }
    Ok(all)
}

/// 升级前的样子。只看 JSON，不管那时的类型。
pub(super) struct Before {
    counts: BTreeMap<String, i64>,
    /// 本来就读不出来的记录
    damaged: BTreeSet<i64>,
    /// 编号、时间、先后
    history: String,
    enabled: BTreeSet<String>,
    /// 每个应用用着的版本里和许可有关的
    agreed: BTreeMap<String, Value>,
    allowed: Vec<String>,
    /// 不是“允许”的规则有几条
    stricter: usize,
    /// 每个密钥能发到哪里
    sites: BTreeSet<String>,
    /// 为待启用的版本选的“自动提交”，启用后就成了“允许”
    staged: BTreeSet<String>,
    /// 认得的设备和各给了什么
    devices: BTreeSet<String>,
}

impl Before {
    pub fn of(tx: &Transaction, from: u32) -> DbResult<Self> {
        let damaged = tx
            .prepare(
                "SELECT id FROM records WHERE format_version <> ?1 OR NOT json_valid(body)
                 OR refs IS NOT NULL AND NOT json_valid(refs)",
            )?
            .query_map([from], |r| r.get(0))?
            .collect::<DbResult<_>>()?;
        let (allowed, stricter) = rules(tx)?;
        Ok(Self {
            counts: counts(tx)?,
            damaged,
            history: history(tx)?,
            enabled: enabled(tx)?,
            agreed: agreed(tx)?,
            allowed,
            stricter,
            sites: sites(tx)?,
            staged: staged(tx)?,
            devices: devices(tx)?,
        })
    }

    /// 能做的和确认时不一样了的应用：停用，当作装好还没有确认。
    pub fn tighten(&self, tx: &Transaction) -> DbResult<()> {
        for (app, now) in agreed(tx)? {
            if self.agreed.get(&app) == Some(&now) {
                continue;
            }
            tx.execute(
                "UPDATE apps SET enabled = 0, active = NULL,
                   pending = json_remove(json_set(COALESCE(pending, json_object('config', json(active))),
                     '$.confirmed', NULL), '$.sends')
                 WHERE app = ?1",
                [&app],
            )?;
        }
        Ok(())
    }

    /// 已经是新的了：表对、一条不少、都读得出来、没有多出许可。
    pub fn check(&self, tx: &Transaction) -> DbResult<()> {
        sound(tx)?;
        let mut fresh = Connection::open_in_memory()?;
        let made = fresh.transaction()?;
        ledger::build(&made)?;
        let (want, have) = (columns(&made)?, columns(tx)?);
        if want != have {
            let wrong: BTreeSet<_> = (want.keys().chain(have.keys()))
                .filter(|t| want.get(*t) != have.get(*t))
                .collect();
            return Err(refused(format!("这些表和新建的不一样：{wrong:?}")));
        }
        for (table, n) in counts(tx)? {
            let was = *self.counts.get(&table).unwrap_or(&n);
            let ok = match table.as_str() {
                // 多记一项“升级前的备份”
                "config" => n == was || n == was + 1,
                t if MAY_SHRINK.contains(&t) => n <= was,
                _ => n == was,
            };
            if !ok {
                return Err(refused(format!("{table} 原来有 {was} 行，现在是 {n} 行")));
            }
        }
        if history(tx)? != self.history {
            return Err(refused("记录的编号或时间变了"));
        }
        self.readable(tx)?;
        self.not_looser(tx)
    }

    fn readable(&self, tx: &Transaction) -> DbResult<()> {
        let mut stmt = tx.prepare(&format!("SELECT {COLUMNS} FROM records"))?;
        for r in stmt.query_map([], from_row)? {
            let r = r?;
            // 本来就坏的留着原样，只看有没有新弄坏的
            if let Some(why) = r.damaged.filter(|_| !self.damaged.contains(&r.id)) {
                return Err(refused(format!("第 {} 条记录读不出来：{why}", r.id)));
            }
        }
        app_rows(tx).map_err(|e| unreadable("apps", e))?;
        approver::rules_in(tx).map_err(|e| unreadable("rules", e))?;
        devices_in(tx).map_err(|e| unreadable("devices", e))?;
        each::<Address>(tx, "device_links", "address")?;
        each::<Address>(tx, "device_introductions", "address")?;
        each::<DeviceKind>(tx, "device_introductions", "kind")?;
        each::<linking::Offer>(tx, "device_helps", "offer")?;
        each::<DeviceRights>(tx, "device_links", "gives")?;
        each::<Package>(tx, "versions", "package")?;
        each::<Plan>(tx, "plans", "body")?;
        each::<wish::Wish>(tx, "wishes", "body")?;
        each::<wish::draft::Draft>(tx, "wish_drafts", "body")?;
        each::<Explanation>(tx, "explanations", "body")?;
        each::<looks::Saved>(tx, "looks", "body")?;
        each::<looks::AppLook>(tx, "app_looks", "body")?;
        each::<SecretSpec>(tx, "secrets", "body")?;
        each::<MailAccount>(tx, "mail_accounts", "body")?;
        each::<ModelService>(tx, "model_services", "body")?;
        each::<ModelConfig>(tx, "model_configs", "body")?;
        each::<String>(tx, "model_uses", "body")?;
        each::<FromFile>(tx, "from_files", "body")?;
        each::<Glance>(tx, "glances", "body")?;
        each::<Vec<Requester>>(tx, "auto_sends", "asked_by")?;
        each::<Vec<String>>(tx, "unanswered", "apps")?;
        each::<PendingApproval>(tx, "unanswered", "view")?;
        each::<Value>(tx, "app_data", "value")?;
        each::<Value>(tx, "brought_data", "value")?;
        each::<Value>(tx, "config", "value")?;
        one::<clock::Seen>(tx, clock::KEY)?;
        one::<String>(tx, linking::NAME)?;
        one::<bool>(tx, linking::OFF)?;
        one::<u16>(tx, linking::PORT)?;
        one::<linking::HelpingAt>(tx, linking::HELPING)?;
        one::<contents::Retention>(tx, contents::RETENTION)?;
        one::<BTreeSet<String>>(tx, contents::RECORD_INPUT)?;
        one::<BTreeSet<String>>(tx, mail::SENSITIVE)?;
        one::<looks::State>(tx, looks::NOW)?;
        one::<String>(tx, wish::ACCEPTED)?;
        one::<backup::Noted>(tx, backup::KEY)?;
        for what in [LlmUse::Approval, LlmUse::Wish] {
            one::<LlmConfig>(tx, what.key())?;
        }
        Ok(())
    }

    fn not_looser(&self, tx: &Transaction) -> DbResult<()> {
        if !enabled(tx)?.is_subset(&self.enabled) {
            return Err(refused("多出了启用的应用"));
        }
        let agreed = agreed(tx)?;
        if (agreed.iter()).any(|(app, v)| self.agreed.get(app) != Some(v)) {
            return Err(refused("应用能做的和你确认时不一样"));
        }
        if !sites(tx)?.is_subset(&self.sites) {
            return Err(refused("密钥能发给的网站变了"));
        }
        if !staged(tx)?.is_subset(&self.staged) {
            return Err(refused("多出了启用后自动提交的网站"));
        }
        if !devices(tx)?.is_subset(&self.devices) {
            return Err(refused("多认得了设备，或给它的权限变了"));
        }
        // “允许”的规则要和原来一字不差：范围、网站、次数都不会变大
        let (allowed, stricter) = rules(tx)?;
        let mut left = self.allowed.clone();
        for r in allowed {
            let Some(i) = left.iter().position(|x| *x == r) else {
                return Err(refused("多出了“允许”的规则，或管得更宽了"));
            };
            left.swap_remove(i);
        }
        match stricter < self.stricter {
            true => Err(refused("少了“不允许”或“每次问”的规则")),
            false => Ok(()),
        }
    }
}

fn unreadable(what: &str, e: rusqlite::Error) -> rusqlite::Error {
    refused(format!("{what} 里有读不出来的：{e}"))
}

/// 这一列每一行都是这种类型的 JSON，或者没有。
fn each<T: DeserializeOwned>(tx: &Transaction, table: &str, column: &str) -> DbResult<()> {
    let sql = format!("SELECT {column} FROM {table} WHERE {column} IS NOT NULL");
    for text in tx.prepare(&sql)?.query_map([], |r| r.get::<_, String>(0))? {
        json_column::<T>(&text?).map_err(|e| unreadable(table, e))?;
    }
    Ok(())
}

/// 设置表里的这一项是这种类型，或者没有。
fn one<T: DeserializeOwned>(tx: &Transaction, key: &str) -> DbResult<()> {
    let mut stmt = tx.prepare("SELECT value FROM config WHERE key = ?1")?;
    for text in stmt.query_map([key], |r| r.get::<_, String>(0))? {
        json_column::<T>(&text?).map_err(|e| unreadable(key, e))?;
    }
    Ok(())
}

/// 全部记录的编号、时间和互相的关系，合成一个校验和。
fn history(tx: &Transaction) -> DbResult<String> {
    use sha2::Digest;
    let mut sum = sha2::Sha256::new();
    let mut stmt =
        tx.prepare("SELECT id, time, run_id, parent_id, request_id FROM records ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        for i in 0..5 {
            let n: Option<i64> = r.get(i)?;
            sum.update([u8::from(n.is_some())]);
            sum.update(n.unwrap_or(0).to_le_bytes());
        }
    }
    Ok(format!("{:?}", sum.finalize()))
}

fn enabled(tx: &Transaction) -> DbResult<BTreeSet<String>> {
    tx.prepare("SELECT app FROM apps WHERE enabled AND paused IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// 用着的版本里和许可有关的部分：要的权限、设置（范围和密钥能发到哪里都引用它们）、实现的能力、约定，
/// 和用户填的设置。
fn agreed(tx: &Transaction) -> DbResult<BTreeMap<String, Value>> {
    let mut stmt = tx.prepare(
        "SELECT a.app, a.active, v.package FROM apps a LEFT JOIN versions v
           ON v.app = a.app AND v.version = json_extract(a.active, '$.version')
         WHERE a.active IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |r| {
        let (active, package): (String, Option<String>) = (r.get(1)?, r.get(2)?);
        let active: Value = json_column(&active)?;
        let package: Value = package.map_or(Ok(Value::Null), |p| json_column(&p))?;
        let m = &package["manifest"];
        let parts = json!([
            active,
            m["permissions"],
            m["settings"],
            m["limits"],
            m["provides"],
            package["contracts"]
        ]);
        Ok((r.get(0)?, parts))
    })?;
    rows.collect()
}

/// 每个密钥、每个模型服务会把密钥发到哪里。
fn sites(tx: &Transaction) -> DbResult<BTreeSet<String>> {
    tx.prepare(
        "SELECT json_array('secret', id, json_extract(body, '$.send_to'), json_extract(body, '$.address')) FROM secrets UNION ALL
         SELECT json_array('service', id, json_extract(body, '$.base_url'), json_extract(body, '$.secret'))
           FROM model_services",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

fn staged(tx: &Transaction) -> DbResult<BTreeSet<String>> {
    tx.prepare(
        "SELECT json_array(app, json(s.value)) FROM apps, json_each(pending, '$.sends') s
         WHERE pending IS NOT NULL",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

/// 后来才有的表，旧的数据里可能没有。
fn devices(tx: &Transaction) -> DbResult<BTreeSet<String>> {
    if !tables(tx)?.iter().any(|t| t == "devices") {
        return Ok(BTreeSet::new());
    }
    tx.prepare("SELECT json_array(key, mine, rights) FROM devices WHERE removed IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// “允许”的规则原文，和其余的有几条。
fn rules(tx: &Transaction) -> DbResult<(Vec<String>, usize)> {
    let mut stmt =
        tx.prepare("SELECT body, json_extract(body, '$.outcome') IS 'allow' FROM rules")?;
    let all: Vec<(String, bool)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<DbResult<_>>()?;
    let stricter = all.iter().filter(|(_, allow)| !allow).count();
    let allowed = all.into_iter().filter(|(_, allow)| *allow);
    Ok((allowed.map(|(r, _)| r).collect(), stricter))
}
