//! 首页上常用的应用排在前面：记下打开过哪些。固定哪些、怎么排在外观里，见 `looks`。
//! 存在核心里而不是浏览器里：桌面版不保留浏览器的数据，几个窗口也要一样。不进账本。

use rusqlite::{Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::DbResult,
};

/// 多久没打开，以前的次数就只算一半：换了习惯，几天就跟得上。
const HALF_LIFE_MS: f64 = 5.0 * 86_400_000.0;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Home {
    /// 打开过的应用，常用和最近用的在前
    pub used: Vec<String>,
}

/// 离现在 `ms` 毫秒的一次打开现在算多少。
fn worth(ms: i64) -> f64 {
    0.5_f64.powf(ms.max(0) as f64 / HALF_LIFE_MS)
}

impl Core {
    pub fn home_page(&self) -> CommandResult<Home> {
        let now = self.now();
        let mut used: Vec<(String, f64)> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT app, score, last FROM opened")?
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get::<_, f64>(1)? * worth(now - r.get::<_, i64>(2)?),
                    ))
                })?
                .collect()
        })?;
        used.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(Home {
            used: used.into_iter().map(|(app, _)| app).collect(),
        })
    }

    /// 用户打开了一次应用。只记常用程度，不记每一次是什么时候。
    pub fn note_opened(&self, app: &str) -> CommandResult<Home> {
        self.must_have(app)?;
        let now = self.now();
        self.store.tx(|tx| {
            let old: Option<(f64, i64)> = tx
                .prepare_cached("SELECT score, last FROM opened WHERE app = ?1")?
                .query_map([app], |r| Ok((r.get(0)?, r.get(1)?)))?
                .next()
                .transpose()?;
            let score = old.map_or(0.0, |(score, last)| score * worth(now - last)) + 1.0;
            tx.execute(
                "INSERT OR REPLACE INTO opened(app, score, last) VALUES(?1, ?2, ?3)",
                params![app, score, now],
            )
        })?;
        self.home_page()
    }

    fn must_have(&self, app: &str) -> CommandResult<()> {
        match self.app(app)? {
            Some(_) => Ok(()),
            None => Err(CommandError::new(
                CommandErrorCode::NotFound,
                format!("没有安装应用 {app}"),
            )),
        }
    }
}

/// 卸载时忘掉：以后装的同名应用不会一来就排在前面。
pub(crate) fn forget(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.execute("DELETE FROM opened WHERE app = ?1", [app])
        .map(|_| ())
}
