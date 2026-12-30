//! 应用的要点：`view` 顺便给出的最要紧的一条（如“这个月 ¥3,404”），显示在首页的应用卡片上。
//!
//! 首页只读上次存下的（`AppInfo`），不运行应用；旧了的才用 `Command::Glance` 一个个再算。
//! 它是应用的数据里来的，所以卸载、清除数据、删除内容时跟着没有。

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::json;

use crate::{
    builtin::{changes::sha256, time::local},
    command::{CommandErrorCode, CommandResult},
    core::{AppRow, Core},
    ledger::DbResult,
    manifest::Config,
    text::{clip, is_deceptive, same_name},
    ui::view::{Glance, GlanceTodo},
};

/// 随时间变的（如“还有 3 小时”）过这么久再算。
const MAX_AGE: i64 = 3_600_000;
const MAX_LABEL: usize = 10;
const MAX_VALUE: usize = 14;
const MAX_TODO: usize = 20;

/// 这些话只该由系统说。
const SYSTEM_WORDS: &[&str] = &["批准", "审批", "授权", "权限", "密码", "wishledger"];

/// 画之前的样子；画完时数据又变了的不存。
pub(super) struct Mark {
    changes: i64,
    config: String,
}

fn config_mark(c: &Config) -> String {
    sha256(json!(c).to_string().as_bytes())
}

/// 能放在首页的样子：一行、不长、不像系统的提示。不合适的就不显示，不算应用出错：
/// 里面多半是用户自己的数据。
fn tidy(g: &Glance) -> Option<Glance> {
    let short = |s: &str, max| {
        let s: String = s.chars().filter(|c| !is_deceptive(*c)).collect();
        clip(s.trim(), max).to_string()
    };
    let todos = g.todos.iter().map(|t| GlanceTodo {
        text: short(&t.text, MAX_TODO),
        done: t.done,
    });
    let g = Glance {
        label: short(&g.label, MAX_LABEL),
        value: short(&g.value, MAX_VALUE),
        mini: g.mini.clone().filter(|m| !m.values.is_empty()),
        todos: todos
            .filter(|t| !t.text.is_empty() && !like_system(&t.text))
            .collect(),
    };
    let fine = !g.label.is_empty() && !g.value.is_empty();
    (fine && !like_system(&format!("{}{}", g.label, g.value))).then_some(g)
}

fn like_system(s: &str) -> bool {
    let s: String = same_name(s).split_whitespace().collect();
    SYSTEM_WORDS.iter().any(|w| s.contains(w))
}

/// 忘掉存下的要点，正在画的也不会再存回来。不写应用是全部：删除内容时不去算它们各自从哪里来，
/// 反正能再算。
pub(crate) fn forget(tx: &Transaction, app: Option<&str>) -> DbResult<()> {
    tx.execute(
        "UPDATE glances SET body = NULL, fresh = 0, changes = changes + 1 WHERE app = ifnull(?1, app)",
        [app],
    )
    .map(|_| ())
}

/// 数据没变，但可能要说别的了：下次要用时再算。
pub(crate) fn outdate(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.prepare_cached("UPDATE glances SET fresh = 0, changes = changes + 1 WHERE app = ?1")?
        .execute([app])
        .map(|_| ())
}

impl Core {
    pub(super) fn before_glance(&self, app: &str, c: &Config) -> DbResult<Mark> {
        let now = self.now();
        let changes = self.store.tx(|tx| {
            // 从现在的时间数起：卸载后又装的同名应用不会碰巧对上
            tx.execute(
                "INSERT OR IGNORE INTO glances(app, changes) VALUES(?1, ?2)",
                params![app, now],
            )?;
            tx.query_row("SELECT changes FROM glances WHERE app = ?1", [app], |r| {
                r.get(0)
            })
        })?;
        Ok(Mark {
            changes,
            config: config_mark(c),
        })
    }

    /// 画不出来的存成没有，数据变了再试。
    pub(super) fn keep_glance(&self, app: &str, m: &Mark, g: Option<&Glance>) -> DbResult<()> {
        let body = g.and_then(tidy).map(|g| json!(g).to_string());
        let now = self.now();
        self.store.tx(|tx| {
            tx.execute(
                "UPDATE glances SET body = ?1, fresh = 1, time = ?2, config = ?3
                 WHERE app = ?4 AND changes = ?5",
                params![body, now, m.config, app, m.changes],
            )
        })?;
        Ok(())
    }

    /// 上次存下的，和是不是该再算了。只有启用着的才有。`ui`：它有自己的界面。
    pub(crate) fn glance(&self, a: &AppRow, ui: bool) -> DbResult<(Option<Glance>, bool)> {
        let Some(c) = a
            .active
            .as_ref()
            .filter(|_| ui && a.enabled && a.paused.is_none())
        else {
            return Ok((None, false));
        };
        type Row = (Option<String>, bool, i64, String);
        let row: Option<Row> = self.store.tx(|tx| {
            tx.query_row(
                "SELECT body, fresh, time, config FROM glances WHERE app = ?1",
                [&a.app],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
        })?;
        let Some((body, fresh, time, config)) = row else {
            return Ok((None, true));
        };
        // 换了版本或设置，旧的说的可能不是一回事
        if config != config_mark(c) {
            return Ok((None, true));
        }
        let g: Option<Glance> = body.and_then(|b| serde_json::from_str(&b).ok());
        let now = self.now();
        let day = |t| local(t).date_naive();
        let old = !(0..MAX_AGE).contains(&(now - time)) || day(now) != day(time);
        let stale = !fresh || (g.is_some() && old);
        Ok((g, stale))
    }

    /// 旧了就再画一次，得到现在的。
    pub(crate) fn fresh_glance(&self, app: &str) -> CommandResult<Option<Glance>> {
        let ui = |a: &AppRow| -> DbResult<bool> {
            let Some(c) = &a.active else { return Ok(false) };
            let p = self.package(app, c.version)?;
            Ok(p.is_some_and(|(p, _)| p.manifest.ui.is_some()))
        };
        let row = self.known(app)?;
        let (g, stale) = self.glance(&row, ui(&row)?)?;
        if !stale {
            return Ok(g);
        }
        match self.app_view(app, false, None) {
            Err(e) if e.code != CommandErrorCode::CannotDraw => return Err(e),
            _ => {}
        }
        let row = self.known(app)?;
        Ok(self.glance(&row, ui(&row)?)?.0)
    }
}
