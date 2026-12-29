//! 首页怎么摆和外观：用户固定的应用、常用的排在前面、浅色还是深色、特效多强。
//! 存在核心里而不是浏览器里：桌面版不保留浏览器的数据，几个窗口也要一样。不进账本。

use rusqlite::{Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::DbResult,
};

const KEY: &str = "home";
/// 固定太多就等于没有固定。
const MAX_PINNED: usize = 24;
/// 多久没打开，以前的次数就只算一半：换了习惯，几天就跟得上。
const HALF_LIFE_MS: f64 = 5.0 * 86_400_000.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// 跟随系统
    #[default]
    System,
    Light,
    Dark,
}

/// 光、玻璃、展开的过渡等特效多强。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Effects {
    Off,
    /// 淡淡的光和玻璃
    #[default]
    Light,
    Strong,
}

/// 首页上的应用怎么摆。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// 常用的是卡片，其余是列表
    #[default]
    Cards,
    /// 全部是图标
    Icons,
}

/// 用户选的。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
struct Chosen {
    pinned: Vec<String>,
    theme: Theme,
    effects: Effects,
    layout: Layout,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Home {
    /// 用户固定的应用，按用户排的顺序
    pub pinned: Vec<String>,
    /// 打开过的应用，常用和最近用的在前
    pub used: Vec<String>,
    pub theme: Theme,
    pub effects: Effects,
    pub layout: Layout,
}

/// 只改写了的几项。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeChange {
    #[serde(default)]
    pub pinned: Option<Vec<String>>,
    #[serde(default)]
    pub theme: Option<Theme>,
    #[serde(default)]
    pub effects: Option<Effects>,
    #[serde(default)]
    pub layout: Option<Layout>,
}

/// 离现在 `ms` 毫秒的一次打开现在算多少。
fn worth(ms: i64) -> f64 {
    0.5_f64.powf(ms.max(0) as f64 / HALF_LIFE_MS)
}

impl Core {
    pub fn home_page(&self) -> CommandResult<Home> {
        let c: Chosen = self.config(KEY)?.unwrap_or_default();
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
            pinned: c.pinned,
            used: used.into_iter().map(|(app, _)| app).collect(),
            theme: c.theme,
            effects: c.effects,
            layout: c.layout,
        })
    }

    pub fn set_home(&self, change: HomeChange) -> CommandResult<Home> {
        let mut c: Chosen = self.config(KEY)?.unwrap_or_default();
        if let Some(mut pinned) = change.pinned {
            let mut seen = std::collections::HashSet::new();
            pinned.retain(|a| seen.insert(a.clone()));
            if pinned.len() > MAX_PINNED {
                return Err(CommandError::new(
                    CommandErrorCode::Invalid,
                    format!("最多固定 {MAX_PINNED} 个应用"),
                ));
            }
            for a in &pinned {
                self.must_have(a)?;
            }
            c.pinned = pinned;
        }
        c.theme = change.theme.unwrap_or(c.theme);
        c.effects = change.effects.unwrap_or(c.effects);
        c.layout = change.layout.unwrap_or(c.layout);
        self.set_config(KEY, Some(crate::capability::to_value(&c)))?;
        self.home_page()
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

/// 卸载时忘掉：以后装的同名应用不会一来就是固定的。
pub(crate) fn forget(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.execute("DELETE FROM opened WHERE app = ?1", [app])?;
    tx.execute(
        // 子查询的结果只是文字，不套一层 json() 就会存成字符串，以后读不出来
        "UPDATE config SET value = json_set(value, '$.pinned', json(
           (SELECT json_group_array(value) FROM json_each(config.value, '$.pinned') WHERE value <> ?2)))
         WHERE key = ?1",
        [KEY, app],
    )
    .map(|_| ())
}
