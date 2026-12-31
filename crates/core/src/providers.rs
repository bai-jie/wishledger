//! 选用：一份约定（按校验和）可以有几个应用实现，由哪个来做由用户选，存在 `selected` 表里。
//!
//! 只有一个启用着的实现、不会把内容带到别处的，看权限时写明是谁，确认权限就选用它。
//! 选用的停用了、卸载了、不再实现了，都不自动换成另一个：内容交给谁要用户知道。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use rusqlite::{Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    approver::list_rules,
    bundled,
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_file::{Agreed, is_versioned},
    core::{AppRow, Core, LoadedApp},
    ledger::DbResult,
    review::{hash, risks},
    switches::{choices_of, denied},
};

/// 一个应用正在用的、待启用的版本。
type Everyone = (Vec<Arc<LoadedApp>>, AppRow);

/// 约定的校验和 → 选用的应用。
pub(crate) type Selections = BTreeMap<String, String>;

/// 实现一种能力的应用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Implementer {
    pub app: String,
    pub name: String,
    /// 它有什么权限，一句话
    pub powers: String,
    /// 一项权限也没有
    pub harmless: bool,
    /// 现在还不能选用的原因，如“已停用”
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NeedState {
    /// 有 `by` 来做
    Ready,
    /// 有能做的，要用户选一个
    Choose,
    /// 装着能做的，但没有启用
    Enable,
    /// 没有装能做的
    Missing,
}

/// 应用要请求的一种别的应用实现的能力，和由谁来做。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Need {
    pub capability: String,
    /// 它是做什么的；应用自己定的写明是它自己说的
    pub title: String,
    pub sha256: String,
    pub state: NeedState,
    /// 选用的；停用着的也写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Implementer>,
    /// 还没有选过，确认权限时就选用 `by`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub will_choose: bool,
    /// 用户不允许它请求，缺实现也不要紧
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub denied: bool,
    /// 装着的、能做它的应用
    pub candidates: Vec<Implementer>,
    /// 还差什么；不差就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// 差的可以由 wishledger 附带的应用来做，和它一起启用
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<Offer>,
    /// 没有装能做的：wishledger 附带的里哪几个能做，但它们有权限、要填设置，得先单独装好、启用，再来选用
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub makers: Vec<Maker>,
}

/// 附带的、能做它的一个应用，还没有装。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Maker {
    pub app: String,
    pub name: String,
    pub description: String,
}

/// 建议一起启用的附带应用。只有没有任何权限、只算数据的才建议。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Offer {
    pub app: String,
    pub name: String,
    pub description: String,
    pub version: u32,
    /// 已经装着，只差启用；没有就是还要装
    pub installed: bool,
    /// 它有什么权限，一句话
    pub powers: String,
    /// 实现哪些能力供别的应用请求
    pub provides: Vec<String>,
    /// 别的正在用的应用，以后也交给它
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected: Vec<String>,
    /// 标识它的应用包
    pub package: String,
}

/// 一份约定：谁能做、选用了谁、谁在用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Selection {
    pub capability: String,
    pub title: String,
    pub sha256: String,
    /// wishledger 定的
    pub ours: bool,
    pub candidates: Vec<Implementer>,
    /// 选用的应用
    pub chosen: Option<String>,
    /// 会请求它的应用
    pub used_by: Vec<String>,
}

/// 换成另一个实现会怎样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderCheck {
    pub capability: String,
    pub title: String,
    pub sha256: String,
    /// 现在选用的
    pub from: Option<String>,
    pub to: Implementer,
    /// 以后都交给它的应用
    pub affected: Vec<String>,
    /// 新增的“注意”
    pub risks: Vec<String>,
    /// 标识看到的这份，选用时要带上
    pub seen: String,
}

/// 建议一起启用的，各一次。
pub(crate) fn offers(needs: &[Need]) -> impl Iterator<Item = &Offer> {
    let one = |(i, n): (usize, &'_ Need)| -> bool {
        let app = n.offer.as_ref().map(|o| &o.app);
        !needs[..i]
            .iter()
            .any(|m| m.offer.as_ref().map(|o| &o.app) == app)
    };
    (needs.iter().enumerate())
        .filter(move |x| one(*x))
        .filter_map(|(_, n)| n.offer.as_ref())
}

/// 还没有选过时，记下看过的那个。
pub(crate) fn remember(tx: &Transaction, needs: &[Need]) -> DbResult<()> {
    for n in needs.iter().filter(|n| n.will_choose) {
        if let Some(by) = &n.by {
            select(tx, &n.sha256, &by.app)?;
        }
    }
    Ok(())
}

pub(crate) fn select(tx: &Transaction, sha256: &str, app: &str) -> DbResult<()> {
    tx.execute(
        "INSERT OR IGNORE INTO selected(contract, app) VALUES(?1, ?2)",
        params![sha256, app],
    )?;
    Ok(())
}

/// 换上的版本不再实现的，就没有选用的了。
pub(crate) fn forget_dropped(tx: &Transaction, a: &LoadedApp) -> DbResult<()> {
    let all: Vec<String> = tx
        .prepare_cached("SELECT contract FROM selected WHERE app = ?1")?
        .query_map([a.id()], |r| r.get(0))?
        .collect::<DbResult<_>>()?;
    for sha256 in all.iter().filter(|s| a.implements(s).is_none()) {
        tx.execute("DELETE FROM selected WHERE contract = ?1", [sha256])?;
    }
    Ok(())
}

/// 要请求的约定。
fn asked(a: &LoadedApp) -> impl Iterator<Item = &Arc<Agreed>> {
    (a.permissions.keys()).filter_map(|k| a.contracts.get(k))
}

fn quoted(names: impl IntoIterator<Item = String>) -> String {
    let all: Vec<_> = names.into_iter().map(|n| format!("“{n}”")).collect();
    all.join("、")
}

impl Core {
    pub(crate) fn selections(&self) -> DbResult<Selections> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT contract, app FROM selected")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
    }

    /// 选用的、启用着的那个应用。没有选用的，或它做不了，就没有，不换成别的。
    pub fn provider(&self, sha256: &str) -> DbResult<Option<Arc<LoadedApp>>> {
        let app = self.selections()?.remove(sha256);
        let loaded = app.and_then(|a| self.load_enabled(&a));
        Ok(loaded.filter(|a| a.implements(sha256).is_some()))
    }

    /// 为什么现在没有应用来做 `name`，和怎么办。
    pub(crate) fn why_no_provider(&self, name: &str, sha256: &str) -> DbResult<String> {
        let chosen = self.selections()?.remove(sha256);
        let all = self.implementers(&self.everyone()?, sha256);
        let by = chosen.and_then(|c| all.iter().find(|a| a.app == c));
        Ok(match (by, all.is_empty()) {
            (Some(by), _) => format!(
                "没有应用来做 {name}：选用的“{}”{}",
                by.name,
                by.waiting.as_deref().unwrap_or("现在做不了")
            ),
            (None, false) => format!("没有应用来做 {name}：还没有选用由谁来做"),
            (None, true) => format!("没有应用来做 {name}：没有装能做它的应用"),
        })
    }

    /// 正在用的和待启用的版本，读不出来的不算。
    fn installed(&self, a: &AppRow) -> Vec<Arc<LoadedApp>> {
        let pending = a.pending.as_ref().map(|p| &p.config);
        (a.active.iter().chain(pending))
            .filter_map(|c| self.load_with(&a.app, c, true).ok())
            .collect()
    }

    /// 装着的全部应用。要查几份约定时，只读一次。
    fn everyone(&self) -> DbResult<Vec<Everyone>> {
        let rows = self.apps()?.into_iter();
        Ok(rows.map(|r| (self.installed(&r), r)).collect())
    }

    /// `all` 里实现了这份约定的应用。
    fn implementers(&self, all: &[Everyone], sha256: &str) -> Vec<Implementer> {
        let mut out = vec![];
        for (all, row) in all {
            let Some(a) = all.iter().find(|a| a.implements(sha256).is_some()) else {
                continue;
            };
            let waiting = if row.active.as_ref() != Some(&a.config) {
                Some(match row.active.is_some() {
                    true => "的新版本才能做它，还没有启用",
                    false => "还没有启用",
                })
            } else if row.paused.is_some() {
                Some("被系统暂停了")
            } else if !self.runs(row) {
                Some("已停用")
            } else {
                None
            };
            out.push(Implementer {
                app: row.app.clone(),
                name: a.manifest.name.clone(),
                powers: a.powers(),
                harmless: a.permissions.is_empty(),
                waiting: waiting.map(Into::into),
            });
        }
        out
    }

    /// 它要请求的能力各由谁来做。`fresh`：要确认权限的，可以顺便选用；
    /// 正在用的版本没有选用的，只能另外去选。
    pub(crate) fn needs(&self, a: &LoadedApp, fresh: bool) -> DbResult<Vec<Need>> {
        let selected = self.selections()?;
        let rules = list_rules(&self.store)?;
        let denied: BTreeSet<String> = (denied(&choices_of(&rules, a.id())).into_iter())
            .map(|of| of.permission)
            .collect();
        let mut out: Vec<Need> = vec![];
        if asked(a).next().is_none() {
            return Ok(out);
        }
        let mut everyone = self.everyone()?;
        everyone.retain(|(_, r)| r.app != a.id());
        // 要请求 `a` 实现的能力的
        let mutual: BTreeSet<&str> = (everyone.iter())
            .filter(|(all, _)| {
                (all.iter()).any(|b| asked(b).any(|c| a.implements(&c.sha256).is_some()))
            })
            .map(|(_, r)| &*r.app)
            .collect();
        for c in asked(a) {
            let candidates = self.implementers(&everyone, &c.sha256);
            let chosen = selected.get(&c.sha256);
            let chosen = chosen.and_then(|s| candidates.iter().find(|x| x.app == *s));
            let usable: Vec<_> = candidates.iter().filter(|x| x.waiting.is_none()).collect();
            // 选用对所有应用生效：别的应用正在用，就不能只看着这一个应用替它们选
            let shared = (everyone.iter()).any(|(all, r)| {
                let active = all.iter().find(|b| Some(&b.config) == r.active.as_ref());
                active.is_some_and(|b| asked(b).any(|x| x.sha256 == c.sha256))
            });
            // wishledger 定的，做它的会越来越多，有权限的要用户看清楚再选
            let only = match usable[..] {
                [one] if fresh && !shared && (one.harmless || !c.ours) => Some(one),
                _ => None,
            };
            let name = &c.file.id;
            let (state, by, problem) = match (chosen, only) {
                (Some(by), _) => match &by.waiting {
                    None => (NeedState::Ready, Some(by), None),
                    Some(w) => {
                        let m = format!("{name} 选用的“{}”{w}：启用它，或换一个", by.name);
                        (NeedState::Enable, Some(by), Some(m))
                    }
                },
                (None, Some(one)) => (NeedState::Ready, Some(one), None),
                (None, None) if !usable.is_empty() => {
                    let names = quoted(usable.iter().map(|x| x.name.clone()));
                    let m = format!("{name} 还没有选用由谁来做，能做它的有{names}");
                    (NeedState::Choose, None, Some(m))
                }
                (None, None) if !candidates.is_empty() => {
                    let all = candidates.iter().map(|x| {
                        let why = x.waiting.as_deref().unwrap_or_default();
                        format!("“{}”{why}", x.name)
                    });
                    let all: Vec<_> = all.collect();
                    let m = format!("{name} 现在没有应用来做：{}", all.join("，"));
                    (NeedState::Enable, None, Some(m))
                }
                (None, None) => {
                    let same: Vec<_> = (everyone.iter())
                        .flat_map(|(all, _)| all)
                        .filter(|o| o.manifest.provides.contains_key(name))
                        .map(|o| o.manifest.name.clone())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    let other = match same.is_empty() {
                        true => String::new(),
                        false => format!("；{}实现的是另一份同名的，不能用", quoted(same)),
                    };
                    let m = format!("{name} 没有应用来做：没有装能做它的应用{other}");
                    (NeedState::Missing, None, Some(m))
                }
            };
            let denied = denied.contains(name);
            let selected_app = selected.get(&c.sha256).map(|s| &**s);
            // 互相请求的两个应用：总要有一个先启用
            let mutual = state == NeedState::Enable
                && candidates
                    .iter()
                    .any(|x| chosen.is_none_or(|s| s.app == x.app) && mutual.contains(&*x.app));
            let problem = problem.filter(|_| !denied && !mutual);
            let offer = match &problem {
                Some(_) => self.offer(&everyone, &c.sha256, selected_app)?,
                None => None,
            };
            let makers = match (&problem, &offer, state) {
                (Some(_), None, NeedState::Missing) => self.makers(c)?,
                _ => vec![],
            };
            let problem = match (problem, &offer) {
                (Some(m), Some(o)) => Some(format!("{m}；wishledger 附带的“{}”能做", o.name)),
                (Some(m), None) if !makers.is_empty() => {
                    let names = quoted(makers.iter().map(|x| x.name.clone()));
                    Some(format!(
                        "{m}；wishledger 附带的{names}能做，先装好一个并启用"
                    ))
                }
                (m, _) => m,
            };
            out.push(Need {
                capability: name.clone(),
                title: c.title(),
                sha256: c.sha256.clone(),
                state,
                will_choose: chosen.is_none() && by.is_some(),
                by: by.cloned(),
                denied,
                problem,
                offer,
                makers,
                candidates,
            });
        }
        Ok(out)
    }

    /// 没有装的附带应用里，有权限、又能做它的。
    fn makers(&self, c: &Agreed) -> DbResult<Vec<Maker>> {
        let mut out = vec![];
        for p in bundled::packages() {
            let (m, name) = (&p.manifest, &c.file.id);
            let does = m.provides.contains_key(name) && p.contracts.get(name) == Some(&c.file);
            if does && !m.is_pure() && self.app(&m.id)?.is_none() {
                out.push(Maker {
                    app: m.id.clone(),
                    name: m.name.clone(),
                    description: m.description.clone(),
                });
            }
        }
        Ok(out)
    }

    /// 哪个附带的应用能来做。选用了别的、装着的同名应用不是这一份、被系统暂停了的，都不建议。
    fn offer(
        &self,
        everyone: &[Everyone],
        sha256: &str,
        selected: Option<&str>,
    ) -> DbResult<Option<Offer>> {
        let all = bundled::helpers().iter();
        for h in all.filter(|h| h.app.implements(sha256).is_some()) {
            let id = h.app.id();
            if selected.is_some_and(|s| s != id) || self.is_leaving(id) {
                continue;
            }
            // 不看 `everyone`：里面没有正在看的这个应用自己
            let installed = match self.app(id)? {
                None => false,
                Some(row) => {
                    let one = match (&row.active, &row.pending) {
                        (Some(c), None) => Some(c),
                        (None, Some(p)) => Some(&p.config),
                        _ => None,
                    };
                    let version = h.app.config.version;
                    let same = one == Some(&h.app.config)
                        && (self.package(id, version)?).is_some_and(|(p, _)| p == *h.package);
                    if !same || row.paused.is_some() {
                        continue;
                    }
                    true
                }
            };
            let affected = everyone.iter().filter_map(|(all, r)| {
                let active = all.iter().find(|b| Some(&b.config) == r.active.as_ref())?;
                let asks = asked(active).any(|c| c.sha256 == sha256);
                asks.then(|| active.manifest.name.clone())
            });
            return Ok(Some(Offer {
                app: id.into(),
                name: h.app.manifest.name.clone(),
                description: h.app.manifest.description.clone(),
                version: h.app.config.version,
                installed,
                powers: h.app.powers(),
                provides: h.app.provided().iter().map(|c| c.title()).collect(),
                affected: affected.collect(),
                package: h.hash.clone(),
            }));
        }
        Ok(None)
    }

    /// 选用的，加上确认权限时会选用的、会一起启用的。
    pub(crate) fn selections_with(&self, needs: &[Need]) -> DbResult<Arc<Selections>> {
        let mut all = self.selections()?;
        for n in needs.iter().filter(|n| n.will_choose) {
            if let Some(by) = &n.by {
                all.insert(n.sha256.clone(), by.app.clone());
            }
        }
        for n in needs {
            if let Some(o) = &n.offer {
                all.insert(n.sha256.clone(), o.app.clone());
            }
        }
        Ok(Arc::new(all))
    }

    /// 正在用的版本会请求这份约定的应用。
    fn askers_of(&self, sha256: &str) -> DbResult<Vec<Arc<LoadedApp>>> {
        let rows = self.apps()?;
        let active = |a: &AppRow| self.load_with(&a.app, a.active.as_ref()?, true).ok();
        let asks = |a: &Arc<LoadedApp>| asked(a).any(|c| c.sha256 == sha256);
        Ok(rows.iter().filter_map(active).filter(asks).collect())
    }

    /// 选用了 `app`、现在用着它的：停用它，这些就做不成。`kept`：它换成的版本还实现哪些。
    pub(crate) fn relying_on(
        &self,
        app: &str,
        selected: &Selections,
        kept: Option<&LoadedApp>,
    ) -> DbResult<Vec<String>> {
        let mut out = vec![];
        for sha256 in selected.iter().filter(|(_, a)| *a == app).map(|(s, _)| s) {
            if kept.is_some_and(|k| k.implements(sha256).is_some()) {
                continue;
            }
            for a in self.askers_of(sha256)? {
                if a.id() != app
                    && self.is_enabled(a.id())
                    && let Some(c) = asked(&a).find(|c| c.sha256 == *sha256)
                {
                    out.push(format!("{}（{}）", a.manifest.name, c.file.id));
                }
            }
        }
        Ok(out)
    }

    /// 每一份约定：装着的应用实现的、要请求的。
    pub(crate) fn list_providers(&self) -> CommandResult<Vec<Selection>> {
        let mut selected = self.selections()?;
        let mut found: BTreeMap<(String, String), Selection> = BTreeMap::new();
        let everyone = self.everyone()?;
        for (all, _) in &everyone {
            for a in all {
                for (name, c) in a.contracts.iter().filter(|(k, _)| is_versioned(k)) {
                    let one = found
                        .entry((name.clone(), c.sha256.clone()))
                        .or_insert_with(|| Selection {
                            capability: name.clone(),
                            title: c.title(),
                            sha256: c.sha256.clone(),
                            ours: c.ours,
                            candidates: vec![],
                            chosen: None,
                            used_by: vec![],
                        });
                    let by = a.manifest.name.clone();
                    if a.permissions.contains_key(name) && !one.used_by.contains(&by) {
                        one.used_by.push(by);
                    }
                }
            }
        }
        let mut out: Vec<_> = found.into_values().collect();
        for s in &mut out {
            s.candidates = self.implementers(&everyone, &s.sha256);
            s.chosen = selected.remove(&s.sha256);
        }
        Ok(out)
    }

    /// 由 `app` 来做会怎样；什么也不改。
    pub(crate) fn check_provider(&self, sha256: &str, app: &str) -> CommandResult<ProviderCheck> {
        self.known(app)?;
        let everyone = self.everyone()?;
        let all = self.implementers(&everyone, sha256);
        let missing = || CommandError::new(CommandErrorCode::NotFound, "它不实现这份约定");
        let to = (all.iter().find(|x| x.app == app)).ok_or_else(missing)?;
        if let Some(w) = &to.waiting {
            let m = format!("“{}”{w}，先启用它，再选用", to.name);
            return Err(CommandError::new(CommandErrorCode::NotReady, m));
        }
        let mut selected = self.selections()?;
        let from = selected.get(sha256).cloned();
        let from_name = from.as_ref().map(|f| {
            let known = all.iter().find(|x| x.app == *f);
            known.map_or(f.clone(), |x| x.name.clone())
        });
        // 没有选过的，和“谁都不做”比：新的路都要说
        let nobody = String::new();
        selected
            .entry(sha256.into())
            .or_insert_with(|| nobody.clone());
        let before = Arc::new(selected.clone());
        selected.insert(sha256.into(), app.into());
        let after = Arc::new(selected);
        let every: Vec<_> = everyone.iter().flat_map(|(all, _)| all).collect();
        let set = |a: &LoadedApp, s: &Arc<Selections>| LoadedApp {
            selected: s.clone(),
            ..a.clone()
        };
        let askers = self.askers_of(sha256)?;
        let mut new = vec![];
        for a in askers
            .iter()
            .map(|a| &**a)
            .chain(self.load_enabled(app).as_deref())
        {
            let look = |s: &Arc<Selections>| {
                let others: Vec<_> = (every.iter().filter(|o| o.id() != a.id()))
                    .map(|o| set(o, s))
                    .collect();
                let others: Vec<_> = others.iter().collect();
                risks(&set(a, s), &others, self.home())
            };
            let old: BTreeSet<String> = look(&before).into_iter().flat_map(|r| r.ways).collect();
            for r in look(&after) {
                if r.ways.iter().any(|w| !old.contains(w)) {
                    new.push(format!("“{}”：{}", a.manifest.name, r.text));
                }
            }
        }
        let c = (self.load_enabled(app)).and_then(|a| a.implements(sha256).cloned());
        let c = c.ok_or_else(missing)?;
        let mut check = ProviderCheck {
            capability: c.file.id.clone(),
            title: c.title(),
            sha256: sha256.into(),
            from: from_name,
            to: to.clone(),
            affected: askers.iter().map(|a| a.manifest.name.clone()).collect(),
            risks: new,
            seen: String::new(),
        };
        check.seen = hash(&json!([from, check]));
        Ok(check)
    }

    /// 以后都由 `app` 来做。正在进行的请求由原来的做完。
    pub(crate) fn choose_provider(&self, sha256: &str, app: &str, seen: &str) -> CommandResult<()> {
        // 和安装、卸载错开
        let _one = self.installing.lock().unwrap_or_else(|e| e.into_inner());
        if self.check_provider(sha256, app)?.seen != seen {
            return Err(CommandError::new(
                CommandErrorCode::Stale,
                "看过之后，装着的应用或它们的权限变了，没有换，请重新看一遍",
            ));
        }
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO selected(contract, app) VALUES(?1, ?2)",
                params![sha256, app],
            )
        })?;
        Ok(())
    }
}
