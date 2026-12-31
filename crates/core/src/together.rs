//! 一起启用：用户启用的应用要请求的能力没有应用来做，而 wishledger 附带的应用能做时，
//! 一次看清两边的权限，一起装好、启用。只建议附带的；能不能建议见 `Core::offer`。
//!
//! 装上、启用、选用和用户的应用要做的，都在一个事务里：中途退出，要么都有，要么都没有。

use rusqlite::{OptionalExtension, Transaction};
use serde_json::json;

use crate::{
    bundled::{self, Helper},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{AppRow, Core, LoadedApp, find_app, update_app},
    ledger::DbResult,
    providers::{Need, Offer, offers, remember, select},
    review::PermissionReview,
    runs::RunKind,
    system::{add_version, agreed_body, missing, record_enabled},
    watching::Watched,
};

fn not_ready(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, m)
}

fn stale() -> CommandError {
    CommandError::new(
        CommandErrorCode::Stale,
        "看过之后，其中一个应用的版本、设置、权限或由谁来做变了，什么都没有做，请重新看",
    )
}

/// 要一起启用的一个。
struct One {
    helper: &'static Helper,
    /// 要装的才有：检查过的代码
    code: Option<String>,
}

impl Core {
    /// `seen`：看到的 `together`。返回一起启用的附带应用的名称。
    pub(crate) fn enable_together(
        &self,
        app: &str,
        seen: &str,
        parent: i64,
    ) -> CommandResult<Vec<String>> {
        // 在看应用状态之前记下，中途停用就不启用
        let stops = self.stops(app);
        let looked = || -> CommandResult<(PermissionReview, AppRow)> {
            let (review, row) = self.permissions(app)?;
            if review.together.as_deref() != Some(seen) {
                return Err(stale());
            }
            match review.missing_settings.is_empty() {
                true => Ok((review, row)),
                false => Err(missing(&review.missing_settings)),
            }
        };
        let (review, row) = looked()?;
        let (config, pending) = self.target(&row)?;
        let invalid = |m| CommandError::new(CommandErrorCode::Invalid, m);
        let loaded = self.load(app, &config).map_err(invalid)?;
        let one_step = pending && review.one_step.is_some();
        if one_step && self.lacks_model(&loaded.manifest)? {
            return Err(not_ready("它要用模型，请先添加一个模型"));
        }
        if one_step || !pending {
            self.check_file_access(&loaded.manifest)?;
        }
        // 慢的先做完，不通过就什么都没有做
        let all = offers(&review.needs).map(|o| self.check_helper(o));
        let all = all.collect::<CommandResult<Vec<_>>>()?;
        let mut _guard = None;
        if one_step {
            // 画不出来就没有看过
            self.app_view(app, true, None)?;
            let lock = self.locks.acquire(&loaded.actor_id(), self.new_chain());
            _guard = Some(lock.map_err(|_| not_ready("应用正忙"))?);
        }
        // 和安装、卸载、选用错开；前面做了一会儿，期间可能又变了
        let _one = self.installing.lock().unwrap_or_else(|e| e.into_inner());
        let (review, _) = looked()?;
        let places = self.watched(&loaded);
        let runs = self.runs(&row);
        let now = self.now();
        let done = self.store.tx(|tx| {
            // 先核对完再写：这里返回时什么也没有改
            let mine = find_app(tx, app)?;
            let same = mine.is_some_and(|a| {
                let config = a.pending.as_ref().map(|p| &p.config).or(a.active.as_ref());
                config == Some(&loaded.config)
                    && a.pending.is_some() == pending
                    && (a.enabled && a.paused.is_none()) == runs
            });
            if !same || self.stops(app) != stops || !still_free(tx, &review.needs)? {
                return Ok(false);
            }
            for one in &all {
                if !fits(tx, one)? {
                    return Ok(false);
                }
            }
            for one in &all {
                self.bring(tx, one, &loaded, now, parent)?;
            }
            self.fault_point("together_helpers");
            for n in &review.needs {
                if let Some(o) = &n.offer {
                    select(tx, &n.sha256, &o.app)?;
                }
            }
            update_app(tx, app, |a| {
                if one_step {
                    self.activate_in(tx, a, &loaded, &places)?;
                    let mut body = agreed_body(&loaded, &review);
                    let names: Vec<_> = all.iter().map(|o| &o.helper.app.manifest.name).collect();
                    body["agreed"]["together"] = json!(names);
                    record_enabled(tx, app, body, now, parent)?;
                } else if let Some(p) = &mut a.pending {
                    p.confirmed = Some(review.digest.clone());
                } else if !runs {
                    self.enable_in(tx, a, &loaded)?;
                }
                Ok(())
            })?;
            if pending {
                remember(tx, &review.needs)?;
            }
            self.fault_point("together");
            Ok(true)
        })?;
        if !done {
            return Err(stale());
        }
        if one_step || (!pending && !runs) {
            self.start_watching(&loaded);
        }
        let names = all.iter().map(|o| o.helper.app.manifest.name.clone());
        Ok(names.collect())
    }

    /// 要装的先检查，和装别的应用一样。
    fn check_helper(&self, o: &Offer) -> CommandResult<One> {
        let helper = bundled::helper(&o.app).ok_or_else(stale)?;
        if o.installed {
            return Ok(One { helper, code: None });
        }
        let failed = |why: String| {
            let m = format!("“{}”装不了，什么都没有做：{why}", o.name);
            CommandError::new(CommandErrorCode::Invalid, m)
        };
        let c = self.check(helper.package, &|| self.closing_reason());
        let c = c.map_err(|e| failed(e.message))?;
        let bad = (c.examples.iter()).find(|e| !e.problems.is_empty());
        if let Some(bad) = bad {
            let why = bad.problems.join("；");
            return Err(failed(format!("例子“{}”不通过：{why}", bad.name)));
        }
        match c.problems.is_empty() {
            true => Ok(One {
                helper,
                code: Some(c.code),
            }),
            false => Err(failed(c.problems.join("；"))),
        }
    }

    /// 装上（没有装的话）、启用一个附带的应用，记下是和谁一起启用的。
    fn bring(
        &self,
        tx: &Transaction,
        one: &One,
        with: &LoadedApp,
        now: i64,
        parent: i64,
    ) -> DbResult<()> {
        let a = &one.helper.app;
        if let Some(code) = &one.code {
            add_version(tx, one.helper.package, code, now)?;
            tx.execute("INSERT INTO apps(app) VALUES(?1)", [a.id()])?;
        }
        update_app(tx, a.id(), |row| match row.active.is_some() {
            true => self.enable_in(tx, row, a),
            false => self.activate_in(tx, row, a, &Watched::default()),
        })?;
        let provides: Vec<_> = (a.provided().iter())
            .map(|c| format!("供别的应用请求 {}", c.title()))
            .collect();
        let mut body = Self::start_body(a, RunKind::Enable);
        body["agreed"] = json!({
            "permissions": provides,
            "risks": [],
            "with": with.manifest.name,
        });
        record_enabled(tx, a.id(), body, now, parent)?;
        Ok(())
    }
}

/// 要交给附带应用的，还没有交给别人。
fn still_free(tx: &Transaction, needs: &[Need]) -> DbResult<bool> {
    for n in needs {
        let Some(o) = &n.offer else { continue };
        let chosen: Option<String> = tx
            .query_row(
                "SELECT app FROM selected WHERE contract = ?1",
                [&n.sha256],
                |r| r.get(0),
            )
            .optional()?;
        if chosen.is_some_and(|c| c != o.app) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 附带的应用还是看到的那样：没有装，或装着、没有暂停。
fn fits(tx: &Transaction, one: &One) -> DbResult<bool> {
    let row = find_app(tx, one.helper.app.id())?;
    Ok(match (row, &one.code) {
        (None, code) => code.is_some(),
        (Some(_), Some(_)) => false,
        (Some(row), None) => {
            let config = row
                .active
                .as_ref()
                .or(row.pending.as_ref().map(|p| &p.config));
            row.paused.is_none() && config == Some(&one.helper.app.config)
        }
    })
}
