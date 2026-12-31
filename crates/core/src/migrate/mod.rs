//! 把旧格式的数据升到现在的格式（试验中）。别处只认最新的格式，旧的怎样只有这里知道，
//! 所以正式发布前定基线时，可以把整个目录连同测试一起删掉，见 `README.md` 开头。
//!
//! 只有 `Store::open` 调用 [`run`]。先备份，再在一个事务里做完全部的步，核对过才提交：
//! 中途出错、断电，数据和没有升过一样。
//!
//! 加一步：
//! 1. 改格式之前，先做一份旧格式的数据（`tests/migrate.rs` 开头）。
//! 2. 写 `vN.rs`，在 [`STEPS`] 里加上，`FORMAT_VERSION` 加 1。只用 SQL 和 JSON，表怎么建、键叫什么都写在
//!    那个文件里，不引用外面的常量和类型：它们以后还会变。什么都不用改的也写一个空的。
//! 3. 那时触发器和索引都去掉了，可以改记录的 `body`；编号、时间、先后不许动。记录的格式号由这里统一改。
//!    新的表自己建；要换列的，建新表、抄过去、删掉旧的、改名。最后表要和新建的库一样。
//! 4. `contents` 按校验和引用，不要改。`sends` 的键如果换了算法，旧的要跟着换，不然同一件事会提交两次。
//! 5. 权限只能变严：“允许”的规则对不上就删掉（以后每次问），不改写成新的；“不允许”的一条也不能少。
//!    应用要的权限变了的，这里会让它停用、重新确认；跟不上新接口的，用 [`needs_update`] 停下来，不删数据。

pub(crate) mod backup;
mod check;
pub mod told;
mod v25;
mod v26;
mod v27;

use std::path::Path;

use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use crate::ledger::{self, DbResult, FORMAT_VERSION, refused};
use told::{Stage, Upgrading};

type Step = fn(&Transaction) -> DbResult<()>;

/// 升到哪一版 → 怎么升。
const STEPS: &[(u32, Step)] = &[(25, v25::up), (26, v26::up), (27, v27::up)];

/// 能升的最旧的格式。
pub(crate) const OLDEST: u32 = STEPS[0].0 - 1;

/// `from`：数据现在的格式，已经知道不是最新的。`tell`：到哪一步了，见 [`Upgrading`]。
pub(crate) fn run(
    conn: &mut Connection,
    path: &Path,
    from: u32,
    tell: &dyn Fn(&Upgrading),
) -> DbResult<()> {
    if from > FORMAT_VERSION {
        return Err(refused(format!(
            "数据是更新的版本存的（格式 {from}，这个版本只认到 {FORMAT_VERSION}）。请把 wishledger 更新到最新版再打开；数据没有动"
        )));
    }
    if from < OLDEST {
        return Err(refused(format!(
            "数据的格式太旧（{from}），这个版本只能从 {OLDEST} 起升级。数据没有动；要接着用，请换一个数据目录，或删掉旧的"
        )));
    }
    let dir = backup::dir(path);
    let look = told::look(conn);
    let again = backup::is_unfinished(&dir, from);
    let at = |stage| tell(&Upgrading { stage, again, look });
    let done = try_to(conn, path, &dir, from, &at);
    if let Err((why, _)) = &done {
        at(Stage::Failed { why: why.clone() });
    }
    done.map_err(|(_, e)| e)?;
    fault("committed");
    at(Stage::Open);
    // 把旧的一份从 WAL 里去掉；做不成也不要紧，平时还会做
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    Ok(())
}

/// 出错时数据没有动过。返回原因，和要说的整句话。
fn try_to(
    conn: &mut Connection,
    path: &Path,
    dir: &Path,
    from: u32,
    at: &dyn Fn(Stage),
) -> Result<(), (String, rusqlite::Error)> {
    let whole = |e: rusqlite::Error| (e.to_string(), e);
    at(Stage::Backup);
    let seen = changes_elsewhere(conn).map_err(whole)?;
    backup::check_room(path).map_err(whole)?;
    backup::make(conn, dir, from).map_err(|e| {
        let all = format!("升级前做不成备份，所以没有升级，数据没有动：{e}");
        (e.to_string(), refused(all))
    })?;
    fault("backed_up");
    at(Stage::Convert);
    upgrade(conn, from, seen, at).map_err(|e| {
        // 数据没有动过，这份备份没有用了
        let _ = backup::remove(dir);
        let all = format!("数据升级没有成功，已经退回原样，数据没有动。原因：{e}");
        (e.to_string(), refused(all))
    })
}

/// 别的连接提交过东西，这个数就变。
fn changes_elsewhere(conn: &Connection) -> DbResult<i64> {
    conn.query_row("PRAGMA data_version", [], |r| r.get(0))
}

fn upgrade(conn: &mut Connection, from: u32, seen: i64, at: &dyn Fn(Stage)) -> DbResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if changes_elsewhere(&tx)? != seen {
        return Err(refused("备份的时候有别的程序在改账本，请关掉它再试"));
    }
    let before = check::Before::of(&tx, from)?;
    // 触发器不许改记录；索引和触发器都由 `ledger::build` 照现在的样子重新建。在事务里，退回时一起回来
    for (kind, name) in own_schema(&tx)? {
        tx.execute_batch(&format!("DROP {kind} \"{name}\""))?;
    }
    for (to, step) in STEPS.iter().filter(|(to, _)| *to > from) {
        step(&tx).map_err(|e| refused(format!("升到格式 {to} 时出错：{e}")))?;
        fault("step");
    }
    // 格式号对不上的本来就是坏记录，留着原样
    tx.execute(
        "UPDATE records SET format_version = ?1 WHERE format_version = ?2",
        params![FORMAT_VERSION, from],
    )?;
    before.tighten(&tx)?;
    ledger::build(&tx)?;
    backup::note(&tx, from)?;
    at(Stage::Check);
    before.check(&tx)?;
    fault("checked");
    tx.commit()
}

/// 触发器和索引（不算主键自带的）。
fn own_schema(tx: &Transaction) -> DbResult<Vec<(String, String)>> {
    tx.prepare(
        "SELECT type, name FROM sqlite_schema WHERE type IN ('trigger', 'index') AND sql IS NOT NULL",
    )?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// 给某一步用：应用跟不上新的接口，先停下来等用户更新它。数据和设置都留着。
#[allow(dead_code)] // 到现在为止的步都不用
fn needs_update(tx: &Transaction, app: &str, why: &str) -> DbResult<()> {
    tx.execute(
        "UPDATE apps SET paused = ?2 WHERE app = ?1 AND enabled",
        params![app, format!("需要更新：{why}")],
    )
    .map(|_| ())
}

#[cfg(not(test))]
fn fault(_: &str) {}
/// 只在测试里有效：在这里崩溃，或做一次这个测试要做的事。
#[cfg(test)]
fn fault(name: &str) {
    if tests::CRASH.lock().unwrap().as_deref() == Some(name) {
        std::process::abort();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 在哪一步崩溃。只在子进程里设。
    pub static CRASH: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    type Change = &'static str;

    /// 当作最后一步还做了这些 SQL，再走完整个升级。
    fn with(path: &Path, sql: Change) -> DbResult<()> {
        let mut conn = Connection::open(path)?;
        let tx = conn.transaction()?;
        let from = OLDEST;
        let before = check::Before::of(&tx, from)?;
        for (kind, name) in own_schema(&tx)? {
            tx.execute_batch(&format!("DROP {kind} \"{name}\""))?;
        }
        for (_, step) in STEPS {
            step(&tx)?;
        }
        tx.execute_batch(sql)?;
        tx.execute("UPDATE records SET format_version = ?1", [FORMAT_VERSION])?;
        before.tighten(&tx)?;
        ledger::build(&tx)?;
        backup::note(&tx, from)?;
        before.check(&tx)?;
        tx.commit()
    }

    /// 写错了的步过不了核对。
    #[test]
    fn a_wrong_step_is_refused() {
        let ok = |sql| {
            let root = crate::tests::migrate::old_data();
            with(&root.path().join("data/ledger.db"), sql).map_err(|e| e.to_string())
        };
        ok("SELECT 1").unwrap();
        for (sql, why) in [
            ("DELETE FROM records WHERE id = 3", "records 原来有"),
            (
                "UPDATE records SET time = time + 1 WHERE id = 3",
                "编号或时间变了",
            ),
            (
                "UPDATE records SET body = '{' WHERE id = 3",
                "第 3 条记录读不出来",
            ),
            ("DELETE FROM app_data", "app_data 原来有"),
            ("ALTER TABLE apps ADD COLUMN x TEXT", "和新建的不一样"),
            ("CREATE TABLE more(x)", "和新建的不一样"),
            ("UPDATE versions SET package = '{}'", "读不出来"),
            ("UPDATE looks SET body = '{}'", "looks 里有读不出来的"),
            (
                "UPDATE config SET value = '3' WHERE key = 'look'",
                "look 里有读不出来的",
            ),
            ("UPDATE apps SET enabled = 1", "多出了启用的应用"),
            (
                "INSERT INTO rules(body) SELECT body FROM rules WHERE json_extract(body, '$.outcome') = 'allow'",
                "rules 原来有",
            ),
            (
                "UPDATE rules SET body = json_set(body, '$.outcome', 'allow')",
                "多出了“允许”的规则",
            ),
            // 管得更宽、次数更多，也是多出来的
            (
                "UPDATE rules SET body = json_remove(body, '$.folders') WHERE json_extract(body, '$.outcome') = 'allow'",
                "多出了“允许”的规则",
            ),
            (
                "UPDATE rules SET body = json_set(body, '$.per_day', json_object('most', 999)) WHERE json_extract(body, '$.outcome') = 'allow'",
                "多出了“允许”的规则",
            ),
            (
                "UPDATE rules SET body = json_set(body, '$.until', 9999999999999) WHERE json_extract(body, '$.outcome') = 'allow'",
                "多出了“允许”的规则",
            ),
            (
                "DELETE FROM rules WHERE json_extract(body, '$.outcome') = 'deny'",
                "少了“不允许”",
            ),
            (
                "UPDATE secrets SET body = json_set(body, '$.send_to', 'b.example.com')",
                "密钥能发给的网站变了",
            ),
            (
                "UPDATE secrets SET body = json_set(body, '$.address', '1')",
                "密钥能发给的网站变了",
            ),
            (
                "UPDATE apps SET pending = json_set(pending, '$.sends', json('[{\"of\":{\"permission\":\"net.send\",\"item\":\"a.example.com\"},\"sites\":[\"a.example.com\"],\"per_day\":{\"most\":null}}]')) WHERE app = 'tidy'",
                "多出了启用后自动提交的网站",
            ),
            (
                "UPDATE model_services SET body = json_set(body, '$.base_url', 'https://b.example.com/v1')",
                "密钥能发给的网站变了",
            ),
            (
                "CREATE TABLE devices(
                   key TEXT PRIMARY KEY, name TEXT NOT NULL, said TEXT NOT NULL, kind TEXT NOT NULL, mine INTEGER NOT NULL,
                   rights TEXT NOT NULL, paired INTEGER NOT NULL, seen INTEGER NOT NULL, removed INTEGER);
                 INSERT INTO devices VALUES(printf('%064d', 1), 'a', 'a', 'phone', 1, 'operate', 1, 1, NULL)",
                "多认得了设备",
            ),
        ] {
            let e = ok(sql).expect_err(sql);
            assert!(e.contains(why), "{sql}：{e}");
        }
        // 收紧可以
        ok("DELETE FROM rules WHERE json_extract(body, '$.outcome') = 'allow'").unwrap();
    }

    /// 应用要的权限变了：停用，当作装好还没有确认；别的应用不受影响。
    #[test]
    fn changed_permissions_must_be_confirmed_again() {
        let root = crate::tests::migrate::old_data();
        let path = root.path().join("data/ledger.db");
        let sql = "UPDATE versions SET package = json_set(package, '$.manifest.permissions.\"fs.list\"', json('[\"~\"]'))
                   WHERE app IN ('mover', 'tidy');
                   UPDATE apps SET pending = json_set(pending, '$.sends',
                     json('[{\"of\":{\"permission\":\"net.send\",\"item\":\"a.example.com\"},\"sites\":[\"a.example.com\"],\"per_day\":{\"most\":null}}]'))
                   WHERE app = 'tidy';";
        with(&path, sql).unwrap();
        let conn = Connection::open(&path).unwrap();
        let of = |app: &str| -> (bool, bool, Option<i64>, Option<String>) {
            let sql =
                "SELECT enabled, active IS NOT NULL, json_extract(pending, '$.config.version'),
                         json_extract(pending, '$.confirmed') FROM apps WHERE app = ?1";
            let row = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
            conn.query_row(sql, [app], row).unwrap()
        };
        assert_eq!(of("mover"), (false, false, Some(1), None));
        // 等着确认的新版本还是那个
        assert_eq!(of("tidy"), (false, false, Some(2), None));
        assert_eq!(of("notes"), (true, true, None, None));
        let sends: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM apps WHERE json_extract(pending, '$.sends') IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sends, 0, "启用后自动提交的，也要重新选");
        let rows: i64 =
            (conn.query_row("SELECT COUNT(*) FROM app_data", [], |r| r.get(0))).unwrap();
        assert_eq!(rows, 2, "保存的数据还在");
    }

    #[test]
    fn steps_lead_to_the_newest_format() {
        for (i, (to, _)) in STEPS.iter().enumerate() {
            assert_eq!(*to, OLDEST + 1 + i as u32);
        }
        assert_eq!(STEPS.last().unwrap().0, FORMAT_VERSION);
    }
}
