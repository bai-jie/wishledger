//! 接着说：做好了一个版本以后，在旁边再说一句，对现在的版本再许一次愿。这样接下来的几次是“一串”。
//!
//! 每一句仍然是一次平常的许愿（`go_on`），做好的仍然只是待启用的版本：这里不启用，也不确认任何东西。
//! 正在写的时候说的先排着，做好了再接着做；提问、失败、取消以后停住，等用户说接着做。
//! 能不能在旁边直接“启用”由 `enable_beside` 判断，真的启用仍然只走 `AgreeAndEnable`。

use std::collections::HashMap;
use std::sync::{Arc, atomic::AtomicU8};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{MAX_TEXT, Wish, WishBase, WishStatus, invalid, not_ready};
use crate::{
    command::{CommandResult, NextStep},
    core::{Core, json_column},
    ledger::DbResult,
    models::{Cost, add_cost},
};

/// 一串里最多排着几句。
const MAX_WAITING: usize = 5;
/// 一串给最近的几次。
const MAX_SHOWN: usize = 30;

/// 写的时候说的、还排着的一句。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitingWords {
    /// 那条用户命令的编号；开始做时就是那次许愿的编号
    pub id: i64,
    pub text: String,
    pub time: i64,
}

/// 一次接一次说下来的许愿。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Talk {
    /// 做的是哪个应用；还没有做出来则为空
    pub app: Option<String>,
    /// 旧的在前，最多最近 30 次
    pub wishes: Vec<Wish>,
    /// 排着的话，先说的在前
    pub waiting: Vec<WaitingWords>,
    /// 一共花了多少，每种单位一项
    pub costs: Vec<Cost>,
    /// 正在用的版本
    pub active: Option<u32>,
    /// 待启用的版本
    pub pending: Option<u32>,
    /// 可以在旁边直接启用待启用的版本：启用时交给 `AgreeAndEnable` 的 `seen`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable: Option<String>,
    /// 有待启用的版本，但要到启用页去看，为什么
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_first: Option<String>,
    /// 待启用的版本比正在用的多要了哪些权限，短名字；第一次启用的不算多要
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks_more: Vec<String>,
}

/// 这次许愿属于哪一串：第一次的编号。
fn talk_of(tx: &Transaction, wish: i64) -> DbResult<i64> {
    let talk = tx
        .query_row("SELECT talk FROM wish_talks WHERE wish = ?1", [wish], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(talk.unwrap_or(wish))
}

/// 一串里的全部许愿，旧的在前。
fn wishes_of(tx: &Transaction, talk: i64) -> DbResult<Vec<Wish>> {
    tx.prepare(
        "SELECT body FROM wishes WHERE id = ?1
           OR id IN (SELECT wish FROM wish_talks WHERE talk = ?1) ORDER BY id",
    )?
    .query_map([talk], |r| json_column(&r.get::<_, String>(0)?))?
    .collect()
}

/// 排着的。已经开始做的不算：存下许愿以后、删掉这一句之前可能中途退出过。
fn waiting_of(tx: &Transaction, talk: i64) -> DbResult<Vec<WaitingWords>> {
    tx.prepare(
        "SELECT id, text, time FROM wish_waiting WHERE talk = ?1
           AND NOT EXISTS(SELECT 1 FROM wishes WHERE wishes.id = wish_waiting.id) ORDER BY id",
    )?
    .query_map([talk], |r| {
        Ok(WaitingWords {
            id: r.get(0)?,
            text: r.get(1)?,
            time: r.get(2)?,
        })
    })?
    .collect()
}

/// 做的是哪个应用：最近做出来的，否则是要改的。
fn app_of(wishes: &[Wish]) -> Option<String> {
    let made = |w: &Wish| w.result.as_ref().map(|r| r.app.clone());
    let base = |w: &Wish| w.base.as_ref().map(|b| b.app.clone());
    (wishes.iter().rev()).find_map(|w| made(w).or_else(|| base(w)))
}

/// 删除一次许愿的内容时：对着它说的、还排着的话也是内容。和那几条 `SayNext` 命令归同一次许愿（contents.rs）。
pub(crate) fn erase(tx: &Transaction, wish: i64) -> DbResult<()> {
    tx.execute("DELETE FROM wish_waiting WHERE wish = ?1", [wish])?;
    Ok(())
}

/// 按时间删历史以后：不留下已经没有的许愿，和那以前说的话。
pub(crate) fn forget_before(tx: &Transaction, before: i64) -> DbResult<()> {
    tx.execute(
        "DELETE FROM wish_talks WHERE NOT EXISTS(SELECT 1 FROM wishes WHERE id = wish_talks.wish)",
        [],
    )?;
    tx.execute(
        "DELETE FROM wish_waiting WHERE time < ?1
           OR NOT EXISTS(SELECT 1 FROM wishes WHERE id = wish_waiting.wish)",
        [before],
    )?;
    Ok(())
}

/// 卸载应用时：做它、改它的那几串里排着的话不会再做。
pub(crate) fn forget_app(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.execute(
        "WITH gone AS (SELECT id FROM wishes
           WHERE json_extract(body, '$.base.app') = ?1 OR json_extract(body, '$.result.app') = ?1)
         DELETE FROM wish_waiting WHERE wish IN gone OR talk IN gone
           OR talk IN (SELECT talk FROM wish_talks WHERE wish IN gone)",
        [app],
    )?;
    Ok(())
}

impl Core {
    pub(crate) fn wish_talk(&self, wish: i64) -> CommandResult<Talk> {
        self.wish(wish)?;
        let (mut wishes, waiting) = self.store.tx(|tx| {
            let talk = talk_of(tx, wish)?;
            Ok((wishes_of(tx, talk)?, waiting_of(tx, talk)?))
        })?;
        let mut costs = vec![];
        for c in wishes.iter().flat_map(|w| &w.costs) {
            add_cost(&mut costs, c.clone());
        }
        let mut out = Talk {
            app: app_of(&wishes),
            wishes: vec![],
            waiting,
            costs,
            active: None,
            pending: None,
            enable: None,
            look_first: None,
            asks_more: vec![],
        };
        let there = wishes.last().is_some_and(|w| !w.uninstalled);
        if let Some(app) = out.app.as_deref().filter(|_| there)
            && let Some(row) = self.app(app)?
        {
            out.active = row.active.as_ref().map(|c| c.version);
            out.pending = row.pending.as_ref().map(|p| p.config.version);
            if out.pending.is_some() {
                match self.enable_beside(app, &wishes)? {
                    Ok(seen) => out.enable = Some(seen),
                    Err(why) => {
                        out.look_first = Some(why);
                        out.asks_more = self.asks_more(app)?;
                    }
                }
            }
        }
        wishes.drain(..wishes.len().saturating_sub(MAX_SHOWN));
        for w in &mut wishes {
            self.look_again(w);
        }
        out.wishes = wishes;
        Ok(out)
    }

    /// 对这一串再说一句。正在写就排着；做好了就对现在的版本再许一次愿。
    /// `text` 为空：把停住的、排着的接着做。
    pub(crate) fn say_next(&self, id: i64, wish: i64, text: String) -> CommandResult<Talk> {
        if text.chars().count() > MAX_TEXT {
            return Err(invalid(format!("太长了，最多 {MAX_TEXT} 个字")));
        }
        // 拿着锁：看着在写，存的时候已经写完，这一句就没有人接着做了
        let mut running = self.wishes.0.lock().unwrap();
        self.wish(wish)?;
        let (talk, wishes, waiting) = self.store.tx(|tx| {
            let talk = talk_of(tx, wish)?;
            Ok((talk, wishes_of(tx, talk)?, waiting_of(tx, talk)?))
        })?;
        let last = wishes.last().ok_or_else(|| not_ready("没有这次许愿"))?;
        if last.uninstalled {
            return Err(not_ready("那个应用已经卸载，接不下去了，请重新许愿"));
        }
        let working = last.status == WishStatus::Working;
        let empty = text.trim().is_empty();
        if empty && (working || waiting.is_empty()) {
            return Err(invalid("要写明想改什么"));
        }
        if last.status == WishStatus::Question && self.stuck(last).is_none() && !last.erased {
            return Err(not_ready("它有问题要问你，先回答，再接着说"));
        }
        let app = app_of(&wishes);
        if !working && app.is_none() {
            return Err(not_ready(
                "还没有做出应用：在这次许愿里补充说明再试，或重新许愿",
            ));
        }
        if !empty && (working || !waiting.is_empty()) {
            if waiting.len() >= MAX_WAITING {
                return Err(not_ready(format!(
                    "已经排着 {MAX_WAITING} 句，等它做完再说"
                )));
            }
            let now = self.now();
            self.store.tx(|tx| {
                tx.execute(
                    "INSERT INTO wish_waiting(id, talk, wish, time, text) VALUES(?1, ?2, ?3, ?4, ?5)",
                    params![id, talk, wish, now, text],
                )
            })?;
        }
        if !working {
            match waiting.into_iter().next() {
                Some(next) => self.begin_waiting(&mut running, talk, next, app)?,
                None => self.begin_next(&mut running, talk, (id, text), app)?,
            }
        }
        drop(running);
        self.wish_talk(wish)
    }

    /// 对应用现在的版本再许一次愿，记在这一串里。
    fn begin_next(
        &self,
        running: &mut HashMap<i64, Arc<AtomicU8>>,
        talk: i64,
        (id, text): (i64, String),
        app: Option<String>,
    ) -> CommandResult<()> {
        let app = app.ok_or_else(|| not_ready("还没有做出应用"))?;
        let version = self.target(&self.known(&app)?)?.0.version;
        let w = self.new_wish(id, Some(WishBase { app, version }));
        // 先记下是哪一串：一开始就看得到
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO wish_talks(wish, talk) VALUES(?1, ?2)",
                [id, talk],
            )
        })?;
        if let Err(e) = self.go_on(running, w, text, None) {
            self.store
                .tx(|tx| tx.execute("DELETE FROM wish_talks WHERE wish = ?1", [id]))?;
            return Err(e);
        }
        Ok(())
    }

    fn begin_waiting(
        &self,
        running: &mut HashMap<i64, Arc<AtomicU8>>,
        talk: i64,
        next: WaitingWords,
        app: Option<String>,
    ) -> CommandResult<()> {
        self.begin_next(running, talk, (next.id, next.text), app)?;
        self.store
            .tx(|tx| tx.execute("DELETE FROM wish_waiting WHERE id = ?1", [next.id]))?;
        Ok(())
    }

    /// 一次做好以后，接着做排着的下一句。开始不了（如同时在做的太多）就留着，等用户说接着做。
    /// `running`：做完的那次已经让出了位置。
    pub(super) fn go_on_waiting(&self, running: &mut HashMap<i64, Arc<AtomicU8>>, done: &Wish) {
        let next = self.store.tx(|tx| {
            let talk = talk_of(tx, done.id)?;
            Ok((talk, waiting_of(tx, talk)?.into_iter().next()))
        });
        if let Ok((talk, Some(next))) = next {
            let app = done.result.as_ref().map(|r| r.app.clone());
            let _ = self.begin_waiting(running, talk, next, app);
        }
    }

    /// 不要排着的一句了。已经开始做的要取消许愿。
    pub(crate) fn unsay_next(&self, wish: i64, said: i64) -> CommandResult<Talk> {
        let _running = self.wishes.0.lock().unwrap();
        self.wish(wish)?;
        let gone = self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM wish_waiting WHERE id = ?1 AND talk = ?2",
                [said, talk_of(tx, wish)?],
            )
        })?;
        if gone == 0 {
            return Err(not_ready("这一句已经开始做了，或已经撤回"));
        }
        drop(_running);
        self.wish_talk(wish)
    }

    /// 多要的权限，按启用页上列出来的；一项变大几处的只说一次。
    fn asks_more(&self, app: &str) -> CommandResult<Vec<String>> {
        let (review, _) = self.permissions(app)?;
        let more = review.grown.map_or(vec![], |g| g.items);
        let mut out: Vec<String> = vec![];
        for i in &review.items {
            if more.iter().any(|g| g.key == i.key) && !out.contains(&i.title) {
                out.push(i.title.clone());
            }
        }
        Ok(out)
    }

    /// 能不能在旁边直接启用待启用的版本。能的话是启用时要带上的标识，不能就说为什么。
    ///
    /// 只看得到界面、看不到权限的地方，所以只限一步启用、权限和正在用的完全一样、没有要注意的、
    /// 没有改旧例子的。其余的都到启用页去，那里什么都看得到。
    fn enable_beside(&self, app: &str, wishes: &[Wish]) -> CommandResult<Result<String, String>> {
        let no = |why: &str| Ok(Err(why.to_string()));
        let info = self.app_info(self.known(app)?)?;
        let (Some(now), Some(new)) = (&info.active, &info.pending) else {
            return no("第一次启用，要先看它的权限");
        };
        if !self.is_enabled(app) {
            return no("它现在没有启用，或已经暂停");
        }
        let last = wishes.iter().rev().find_map(|w| w.result.as_ref());
        if last.is_none_or(|r| r.app != app || r.version != new.version) {
            return no("待启用的不是这里刚做好的版本");
        }
        let (review, _) = self.permissions(app)?;
        let Some(seen) = &review.one_step else {
            return no("它会自己运行，或供别的应用请求，要先预演");
        };
        if review.needs_confirmation
            || !review.changes.is_empty()
            || !review.unmatched.is_empty()
            || review.grown.as_ref().is_none_or(|g| {
                !(g.items.is_empty()
                    && g.triggers.is_empty()
                    && g.triggers_before.is_empty()
                    && g.provides.is_empty())
            })
        {
            return no("权限和正在用的版本不一样");
        }
        if !review.risks.is_empty() {
            return no("有要注意的，启用前再看一眼");
        }
        if info.next_step != Some(NextStep::AgreeAndEnable) {
            return no("还有设置、模型或别的应用要先准备好");
        }
        // 中间可能又改过几版，所以直接和正在用的比，不看各次许愿自己说的
        let old = self.package(app, now.version)?;
        let next = self.package(app, new.version)?;
        let (Some((old, _)), Some((next, _))) = (old, next) else {
            return no("读不到这两个版本");
        };
        if old.examples.iter().any(|e| !next.examples.contains(e)) {
            return no("它改了旧例子，要先看改了哪些");
        }
        for v in now.version + 1..=new.version {
            let by = match self.wish_of(app, v)? {
                Some(id) => self.find_wish(id)?,
                None => None,
            };
            if by.is_some_and(|w| w.fix.is_some()) {
                return no("里面有一次修，要先看修好了没有");
            }
        }
        Ok(Ok(seen.clone()))
    }
}
