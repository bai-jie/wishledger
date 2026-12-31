//! 权限开关：清单里的每一条权限，用户可以单独收紧成“每次问我”或“不允许”，马上生效。
//!
//! 开关就是规则表里的一条规则（`Rule::switch`），记的是清单的哪一条，不是哪里：设置换了，
//! 它管的范围跟着换。“允许”就是没有这条规则；往网站提交的相反，没有规则是“每次问我”，
//! “允许”是一条规则，记着当时管到哪些网站（见 `Rule::choice_for`）。查的时候见 approver.rs；这里是给用户看的
//! 那一份，和改开关。

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use rusqlite::Transaction;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    approver::{
        ASK_LLM, Choice, Opened, Outcome, Rule, RuleSpec, add_rule, domain_matches, list_rules,
        rule_covers, rules_in,
    },
    builtin::fs::{chosen_place, resolve_scope},
    capability::{self, FS_ADDED},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, LoadedApp, Pending, find_app, save_app},
    ledger::DbResult,
    limits::{self, LimitsNow},
    manifest::{Config, ItemNow, Manifest, PICKED, PermissionItem, SECRET, Scope, ScopeItem},
    picking::{self, WHAT},
    ports,
    review::{
        PermissionReview, Risk, Secrets, hash, more, risks, said_about, scope_text, trigger_texts,
    },
    secrets::{number, site_in, site_shown},
    sends::{Always, Chosen, PerDay, StagedSend, Terms},
};

/// 权限里的一条，和它选了什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionEntry {
    pub of: PermissionItem,
    /// 命令行里的写法
    pub key: String,
    /// 短名字，如“读取网页”
    pub title: String,
    /// 这项权限能做什么
    pub about: String,
    /// 管到哪里；没有范围的，或决定它的设置还没填时为空
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 决定范围的设置还没填
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unset: bool,
    pub choice: Choice,
    /// 可以选哪些；空的不能单独关，原因在 `fixed`
    pub choices: Vec<Choice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
    /// 管得更严的规则，和范围有重叠、选得更严的别的条目
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stricter: Vec<Stricter>,
    /// 正在用的版本没有这一条
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub added: bool,
    /// 正在用的版本有这一条：改了对它马上生效
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_use: bool,
    /// 正在用的和待启用的两个版本里管的地方不一样时，另一个版本里是哪里：选择对两边都有效
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_scope: Option<String>,
    /// 选“每次问我”时要知道的
    pub if_ask: Vec<String>,
    /// 选“不允许”时要知道的
    pub if_deny: Vec<String>,
    /// 现在收紧着，放回“允许”时要再看一遍的“注意”
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opens: Vec<String>,
    /// 标识会放开什么（`opens`、两个版本里各管到哪里），放回“允许”时要带上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<String>,
    /// 往网站提交的才有：选“允许”时自动提交到什么程度，和已经自动提交了几次
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<AutoSends>,
    /// 往网站提交的：能提交到哪里、提交什么。读取网页的，清单写了限定才有：能读哪些地址
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allows: Vec<String>,
    /// 清单写了限定的，每一种的全文：写死的都在里面
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub allows_full: String,
    /// 用到时才要的：是 `PermissionReview::optional` 里的哪一组
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<String>,
    /// 它能请求哪些能力，约定用 `Contract` 看
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Stricter {
    /// 用户自己加的规则的编号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<i64>,
    pub text: String,
}

/// 不经询问的提交。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutoSends {
    /// 选了“允许”的是现在的，到期了的是那时选的，不然是默认的
    #[serde(flatten)]
    pub terms: Terms,
    /// 期限到了，现在每次都问
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expired: bool,
    /// 不在用户操作它时也会提交：会自己运行，或供别的应用请求，而且清单没有写只在操作时
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone: bool,
    /// 能选“只在我操作时直接提交”：有界面，不在操作时也会提交；已经选了的总能改回来
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_limit: bool,
    /// 24 小时内已经自动提交几次
    pub used: u32,
    /// 24 小时内自动提交到多少次会通知用户
    pub notice: u32,
}

/// 一条“注意”因为收紧了权限，现在走不通。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClosedRisk {
    pub risk: String,
    pub why: String,
}

/// 和正在用的版本比，多出来的；说不准大小的也算。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Grown {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<GrownItem>,
    /// 新的运行时机
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<String>,
    /// 有新的时机时，原来有、现在没有了的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers_before: Vec<String>,
    /// 新实现的能力
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
}

/// 变大了的一条权限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GrownItem {
    /// `PermissionEntry::key`
    pub key: String,
    /// 原来是什么样，一行一句；空的就是原来没有
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
}

type Choices = BTreeMap<PermissionItem, Choice>;

/// 一条权限现在选的是什么。
pub(crate) fn choice_now(rules: &[Rule], app: &str, i: &ItemNow, now: i64) -> Choice {
    (rules.iter())
        .filter(|r| r.spec.app.as_deref() == Some(app))
        .find(|r| r.switch.as_ref() == Some(&i.of))
        .map_or(Choice::unset(&i.of.permission), |r| r.choice_for(i, now))
}

/// 一个应用选过哪些，不管到期没有；和没选过时一样的不在里面。
pub(crate) fn choices_of<'a>(rules: impl IntoIterator<Item = &'a Rule>, app: &str) -> Choices {
    (rules.into_iter())
        .filter(|r| r.spec.app.as_deref() == Some(app))
        .filter_map(|r| Some((r.switch.clone()?, r.choice())))
        .collect()
}

/// 看待启用的版本时，规则里算上为它选的“自动提交”：启用以后就是这样。
pub(crate) fn with_staged(mut rules: Vec<Rule>, app: &str, staged: &[StagedSend]) -> Vec<Rule> {
    for s in staged {
        rules.retain(|r| r.spec.app.as_deref() != Some(app) || r.switch.as_ref() != Some(&s.of));
        rules.push(Rule {
            id: 0,
            spec: switch_spec(app, Choice::Allow, s.sites.clone()),
            switch: Some(s.of.clone()),
            terms: Some(s.terms),
            limits: s.limits.clone(),
        });
    }
    rules
}

fn switch_spec(app: &str, choice: Choice, sites: Vec<String>) -> RuleSpec {
    RuleSpec {
        outcome: choice.outcome(),
        app: Some(app.into()),
        capability: None,
        folders: vec![],
        domains: sites,
        commands: vec![],
        note: String::new(),
    }
}

/// 启用时：为它选的“自动提交”成为开关。
pub(crate) fn apply_staged(tx: &Transaction, app: &str, staged: Vec<StagedSend>) -> DbResult<()> {
    for s in staged {
        let rules = rules_in(tx)?;
        let opened = Opened {
            sites: s.sites,
            terms: Some(s.terms),
            limits: s.limits,
        };
        replace(tx, &rules, app, &s.of, Choice::Allow, opened)?;
    }
    Ok(())
}

/// 确认权限的标识里算上开关：有一条变松了，就要重新看。都是“允许”时和没有开关一样。
/// 收紧的那一条现在管到哪里也算：它换了地方，原来的地方就变回“允许”，而总的范围可能没变。
pub(crate) fn with_choices(digest: &str, items: &[ItemNow], choices: &Choices) -> String {
    let mine: BTreeMap<String, _> = (items.iter())
        .filter_map(|i| {
            let c = choices.get(&i.of)?;
            Some((i.of.to_string(), json!([c, i.scope])))
        })
        .collect();
    match mine.is_empty() {
        true => digest.into(),
        false => hash(&json!([digest, mine])),
    }
}

fn denied(choices: &Choices) -> BTreeSet<PermissionItem> {
    (choices.iter())
        .filter(|(_, c)| **c == Choice::Deny)
        .map(|(of, _)| of.clone())
        .collect()
}

/// 清单里的哪一条，给人看的写法。
pub fn item_text(of: &PermissionItem) -> String {
    let title = capability::permission_title(&of.permission);
    match &of.item {
        None => title.into(),
        Some(ScopeItem::Literal(s)) => format!("{title}：{s}"),
        Some(ScopeItem::Setting { setting }) => format!("{title}：设置“{setting}”决定的"),
        Some(ScopeItem::Picked { .. }) => format!("{title}：{WHAT}"),
    }
}

fn rank(o: &Outcome) -> u8 {
    match o {
        Outcome::Allow => 0,
        Outcome::Ask { capability } if capability == ASK_LLM => 1,
        Outcome::Ask { .. } => 2,
        Outcome::Deny => 3,
    }
}

fn said(o: &Outcome) -> &'static str {
    match o {
        Outcome::Allow => "允许",
        Outcome::Ask { capability } if capability == ASK_LLM => "先问模型",
        Outcome::Ask { .. } => "先问你",
        Outcome::Deny => "不允许",
    }
}

/// `b` 管到的，和 `a` 有没有重叠。`Some(true)`：`a` 全在里面。
fn overlap(a: &Scope, b: &Scope, home: &std::path::Path) -> Option<bool> {
    let all = |mut x: Scope, y: &Scope| !more(&mut x, Some(y), home);
    if all(a.clone(), b) {
        return Some(true);
    }
    let some = match (a, b) {
        (Scope::Folders(a), Scope::Folders(b)) => a.iter().any(|a| {
            b.iter()
                .any(|b| resolve_scope(b, home).starts_with(resolve_scope(a, home)))
        }),
        (Scope::Domains(a), Scope::Domains(b)) => a
            .iter()
            .any(|a| b.iter().any(|b| a == b || domain_matches(a, b))),
        (Scope::Ports(a), Scope::Ports(b)) => {
            a.iter().any(|a| b.iter().any(|b| ports::covers(a, b)))
        }
        _ => false,
    };
    some.then_some(false)
}

/// 去掉不允许的几条以后，应用还剩哪些权限。
fn without(a: &LoadedApp, denied: &BTreeSet<PermissionItem>, home: &std::path::Path) -> LoadedApp {
    let mut manifest = a.manifest.clone();
    let mut permissions = a.permissions.clone();
    for i in a.manifest.items(&a.config.settings) {
        if !denied.contains(&i.of) {
            continue;
        }
        let key = &i.of.permission;
        if let (true, Some(ScopeItem::Literal(what))) = (key == capability::LLM, &i.of.item) {
            manifest.llm_uses.remove(what);
            if manifest.llm_uses.is_empty() {
                permissions.remove(key);
            }
            continue;
        }
        // 收紧读内容，别的读法也收紧（D240）
        let others = match key == capability::FILE_CONTENT {
            true => capability::OTHER_READS,
            false => &[],
        };
        for key in std::iter::once(key.as_str()).chain(others.iter().copied()) {
            // 当场选的和选定的文件夹分开记，一样没有了才算没有这项权限
            if let Some(Scope::Picked(_)) = &i.scope {
                if let Some(Scope::Picked(all)) = permissions.get_mut(PICKED) {
                    all.retain(|k| k != key);
                }
                if matches!(permissions.get(key), Some(Scope::Folders(f)) if f.is_empty()) {
                    permissions.remove(key);
                }
                continue;
            }
            let picks = picking::allows(&permissions, key);
            let gone = match (&i.scope, permissions.get_mut(key)) {
                (Some(Scope::On), Some(_)) => true,
                (Some(s), Some(now)) => !more(now, Some(s), home),
                _ => false,
            };
            if gone && !picks {
                permissions.remove(key);
            }
        }
    }
    LoadedApp {
        manifest,
        config: a.config.clone(),
        permissions,
        code: String::new(),
        contracts: a.contracts.clone(),
        selected: a.selected.clone(),
    }
}

fn ways(all: &[Risk]) -> BTreeSet<String> {
    all.iter().flat_map(|r| r.ways.iter().cloned()).collect()
}

/// 这几条“注意”里，有一条路要靠 `of` 才走得通的：它放回“允许”时要再看的。
/// 不管别的开关，因为它们以后也可能放开。
fn opens(
    a: &LoadedApp,
    others: &[&LoadedApp],
    of: &PermissionItem,
    home: &std::path::Path,
) -> Vec<String> {
    let left = ways(&risks(
        &without(a, &[of.clone()].into(), home),
        others,
        home,
    ));
    (risks(a, others, home).into_iter())
        .filter(|r| r.ways.iter().any(|w| !left.contains(w)))
        .map(|r| r.text)
        .collect()
}

/// 看权限时和开关有关的部分。
pub(crate) struct Look<'a> {
    pub core: &'a Core,
    pub app: &'a LoadedApp,
    pub others: &'a [&'a LoadedApp],
    /// 正在用的版本；看的就是它时也一样
    pub active: Option<&'a LoadedApp>,
    /// 待启用的版本
    pub pending: Option<&'a LoadedApp>,
    /// 正在用的和待启用的版本里的各条
    pub versions: &'a [Vec<ItemNow>],
    pub rules: &'a [Rule],
    pub secrets: &'a Secrets,
    /// 看有没有到期用，见 `Core::latest_now`
    pub now: i64,
}

impl Look<'_> {
    fn home(&self) -> &std::path::Path {
        self.core.home()
    }

    /// 每一条权限现在的范围，网址是密钥的带编号。
    fn items(&self, a: &LoadedApp) -> Vec<ItemNow> {
        let mut items = a.manifest.items(&a.config.settings);
        number(&mut items, self.secrets);
        items
    }

    fn choices(&self) -> Choices {
        choices_of(self.rules, self.app.id())
    }

    fn auto(&self, i: &ItemNow, choice: Choice) -> Option<AutoSends> {
        let of = &i.of;
        if of.permission != capability::SEND {
            return None;
        }
        let id = self.app.id();
        let mut mine = (self.rules.iter()).filter(|r| r.spec.app.as_deref() == Some(id));
        let rule = mine.find(|r| r.switch.as_ref() == Some(of) && r.choice() == Choice::Allow);
        let expired = rule.is_some_and(|r| r.expired(self.now));
        let rule = rule.filter(|_| expired || choice == Choice::Allow);
        let terms = rule.and_then(|r| r.terms).unwrap_or_default();
        let m = &self.app.manifest;
        let already = i.limits.as_ref().is_some_and(LimitsNow::needs_tap);
        let alone = !m.provides.is_empty() || m.triggers.iter().any(|t| t.event != "manual");
        let alone = alone && !already;
        Some(AutoSends {
            terms,
            expired,
            alone,
            can_limit: alone && m.ui.is_some() || !already && terms.when.is_some(),
            // 只给用户看；数不了时发送也会失败
            used: self.core.auto_sent(id, of).unwrap_or_default(),
            notice: self.core.limits().many_sends,
        })
    }

    pub fn entries(&self) -> Vec<PermissionEntry> {
        let items = self.items(self.app);
        let in_active = |of: &PermissionItem| {
            (self.active).map(|a| {
                let all = self.items(a);
                all.iter().any(|i| i.of == *of)
            })
        };
        (items.iter())
            .map(|i| {
                let choice = choice_now(self.rules, self.app.id(), i, self.now);
                let (allowed, fixed) = self.can_choose(&i.of);
                let opens = match choice {
                    Choice::Allow => vec![],
                    _ => self.opens(&i.of),
                };
                let active = in_active(&i.of);
                // 看哪个版本都一样，次序固定
                let everywhere: Vec<_> = (self.versions.iter().flatten())
                    .filter(|x| x.of == i.of)
                    .map(|x| match &x.limits {
                        None => json!([x.scope, x.shown]),
                        l => json!([x.scope, x.shown, l]),
                    })
                    .collect();
                let other = (self.versions.iter().flatten())
                    .find(|x| x.of == i.of && (&x.scope, &x.shown) != (&i.scope, &i.shown));
                PermissionEntry {
                    key: i.of.to_string(),
                    title: self.app.permission_title(&i.of.permission),
                    about: match &i.of.item {
                        Some(ScopeItem::Picked { .. }) => picking::about(&i.of.permission).into(),
                        _ => said_about(self.app, self.others, &i.of.permission),
                    },
                    scope: self.scope(i),
                    unset: i.scope.is_none(),
                    choice,
                    choices: allowed,
                    fixed,
                    stricter: self.stricter(i, choice, &items),
                    added: active == Some(false),
                    in_use: active == Some(true),
                    if_ask: self.if_ask(&i.of),
                    if_deny: [self.beyond(&i.of), if_deny(&i.of)].concat(),
                    other_scope: other.and_then(|x| self.scope(x)),
                    seen: (choice != Choice::Allow)
                        .then(|| hash(&json!([i.of, everywhere, choice, opens]))),
                    opens,
                    auto: self.auto(i, choice),
                    allows: self.allows(&i.of).0,
                    allows_full: self.allows(&i.of).1,
                    contracts: capability::for_apps()
                        .filter(|c| c.permission == i.of.permission)
                        .map(|c| c.name.to_string())
                        .chain(
                            self.app
                                .contracts
                                .get(&i.of.permission)
                                .map(|c| c.file.id.clone()),
                        )
                        .collect(),
                    optional: i.group.as_ref().map(|g| g.name.clone()),
                    of: i.of.clone(),
                }
            })
            .collect()
    }

    fn scope(&self, i: &ItemNow) -> Option<String> {
        let scope = i.scope.as_ref()?;
        let text = scope_text(scope, self.home(), self.secrets);
        let text = text.trim_start_matches('：');
        match (scope, &i.shown) {
            (Scope::On, shown) => shown.clone(),
            // 设置名和密钥同名时只写一遍
            (Scope::Secrets(ids), Some(title)) => {
                let named = |id: &String| self.secrets.get(id).is_some_and(|s| s.title == *title);
                match &ids[..] {
                    [id] if named(id) => Some(text.into()),
                    _ => Some(format!("{title}：{text}")),
                }
            }
            _ => Some(text.into()),
        }
    }

    fn can_choose(&self, of: &PermissionItem) -> (Vec<Choice>, Option<String>) {
        match of.permission.as_str() {
            "state" => {
                let why = "只碰它自己的数据。关了它，应用会忘记做过什么，有界面的打不开；\
                           不想让它存，就停用它，或清除它保存的数据";
                (vec![], Some(why.into()))
            }
            // 为了一条通知先发通知问你，没有意义
            "notify" => (vec![Choice::Allow, Choice::Deny], None),
            _ => (vec![Choice::Allow, Choice::Ask, Choice::Deny], None),
        }
    }

    /// 有新文件时运行，看的是不是这一条权限里的文件夹。
    fn watches(&self, of: &PermissionItem) -> bool {
        of.permission == "fs.list"
            && (self.app.manifest.triggers.iter())
                .any(|t| t.folder == of.item && t.watches(&self.app.config.settings).is_some())
    }

    /// 收紧这一条，还会影响什么。
    fn beyond(&self, of: &PermissionItem) -> Vec<String> {
        let mut out = vec![];
        // 看文件夹没有请求可以批准，所以选“每次问我”也不行，见 watching.rs 的 `refused`
        if self.watches(of) {
            out.push("这个文件夹里有新文件时，它不会再自动运行。".into());
        }
        let has = |k: &&&str| self.app.permissions.contains_key(**k);
        let others = capability::OTHER_READS.iter().filter(has);
        let picked = matches!(of.item, Some(ScopeItem::Picked { .. }));
        for other in others.filter(|_| of.permission == capability::FILE_CONTENT) {
            let title = capability::permission_title(other);
            match picked {
                true if picking::allows(&self.app.permissions, other) => {
                    out.push(format!("当场选的文件，“{title}”也一样收紧。"));
                }
                true => {}
                false => out.push(format!("“{title}”在这个文件夹里也一样收紧。")),
            }
        }
        out
    }

    fn if_ask(&self, of: &PermissionItem) -> Vec<String> {
        let m: &Manifest = &self.app.manifest;
        let seconds = self.core.limits().ask_user_time.as_secs();
        let wait = match seconds % 60 {
            0 => format!("{} 分钟", seconds / 60),
            _ => format!("{seconds} 秒"),
        };
        let late = format!("那时会来问你，{wait}没有答复就算不允许，那一次可能做不成。");
        let mut out: Vec<String> = self.beyond(of);
        // 只在用户操作时用得到，不会自己运行时来问
        if let Some(ScopeItem::Picked { .. }) = of.item {
            return out;
        }
        let settings = &self.app.config.settings;
        let alone: Vec<_> = (m.triggers.iter().zip(trigger_texts(m, Some(settings))))
            .filter(|(t, _)| match t.event.as_str() {
                "manual" => false,
                FS_ADDED => t.watches(settings).is_some() && !self.watches(of),
                _ => t.is_on(settings),
            })
            .map(|(_, text)| text.split('（').next().unwrap_or_default().to_string())
            .collect();
        if !alone.is_empty() {
            out.push(format!("它{} 会自己运行。{late}", alone.join("、")));
        }
        if !m.provides.is_empty() {
            out.push(format!("别的应用请求它时，它也会运行。{late}"));
        }
        if capability::SAVES.contains(&&*of.permission) {
            out.push("一次改动超过 64 KB 时看不全，只能拒绝。".into());
        }
        if of.permission == capability::SEND {
            out.push("往网站提交的本来就是每次都问；你批准的是看到的那一份，内容不会再变。".into());
        }
        if of.permission == capability::LLM {
            out.push("发给模型的内容超过 100 KB 时看不全，只能拒绝。".into());
        }
        out
    }

    /// 往网站提交的：能提交到哪里、提交什么；读取网页、写了限定的：能读哪些地址。写了限定的还有全文。
    fn allows(&self, of: &PermissionItem) -> (Vec<String>, String) {
        self.allows_in(self.app, of)
    }

    fn allows_in(&self, a: &LoadedApp, of: &PermissionItem) -> (Vec<String>, String) {
        let limits = a.manifest.limits.get(&of.to_string());
        if of.permission != capability::SEND {
            let told = limits.map(|l| limits::told(&a.manifest, &a.config.settings, l));
            return told.map_or_else(Default::default, |t| (t.lines, t.full));
        }
        let here = self.items(a).into_iter().find(|i| i.of == *of);
        let sites = match here.and_then(|i| i.scope) {
            Some(Scope::Domains(d)) => d,
            _ => vec![],
        };
        let one = |d: &String| match (d.contains('@'), limits) {
            (true, None) => format!(
                "只能提交到 {}，就这一个地址，提交什么不限。",
                site_shown(d, Some(self.secrets))
            ),
            (true, Some(_)) => format!(
                "只能提交到 {}，就这一个地址，而且只能提交下面这样的，别的一律拒绝。",
                site_shown(d, Some(self.secrets))
            ),
            (false, None) => format!("可以提交到 {d} 上的任何地址，提交什么不限。"),
            (false, Some(_)) => format!("只能往 {d} 提交下面这样的，别的一律拒绝。"),
        };
        let mut lines: Vec<_> = sites.iter().map(one).collect();
        let Some(l) = limits else {
            return (lines, String::new());
        };
        if lines.is_empty() {
            lines.push("往哪里提交的设置还没有填。只能提交下面这样的，别的一律拒绝。".into());
        }
        let told = limits::told(&a.manifest, &a.config.settings, l);
        lines.extend(told.lines);
        (lines, told.full)
    }

    fn opens(&self, of: &PermissionItem) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        if of.permission == capability::SEND {
            out.push("以后它往这里提交的内容不会先给你看，发出去的收不回。".into());
            out.extend(self.allows(of).0);
            if !self.app.manifest.provides.is_empty() {
                out.push(
                    "别的应用请求它时也一样：别的应用交给它的内容，也可能不经你看就提交。".into(),
                );
            }
        }
        // 上面几句有先后（“下面这样的”指后面几句），只排后果，免得看的是哪一版次序就不同
        let mut risks: Vec<String> = [Some(self.app), self.active, self.pending]
            .into_iter()
            .flatten()
            .flat_map(|a| opens(a, self.others, of, self.home()))
            .filter(|r| !out.contains(r))
            .collect();
        risks.sort();
        risks.dedup();
        out.extend(risks);
        out
    }

    /// 问模型的一个用途，内容现在会发给哪个网站。
    fn model_site(&self, of: &PermissionItem) -> Option<String> {
        let Some(ScopeItem::Literal(what)) = &of.item else {
            return None;
        };
        if of.permission != capability::LLM {
            return None;
        }
        let m = self.core.model_for_app(self.app.id(), what).ok()??;
        Some(m.site()).filter(|s| !s.is_empty())
    }

    fn stricter(&self, i: &ItemNow, choice: Choice, items: &[ItemNow]) -> Vec<Stricter> {
        let (Some(scope), home) = (&i.scope, self.home()) else {
            return vec![];
        };
        let mine = rank(&choice.outcome());
        let mut out = vec![];
        let site = self.model_site(&i.of);
        for r in self.rules.iter().filter(|r| r.switch.is_none()) {
            let s = &r.spec;
            let whole = s.folders.is_empty() && s.domains.is_empty();
            let covers_it = (s.capability.as_deref()).is_none_or(|c| {
                let known = capability::for_apps().any(|k| k.permission == i.of.permission);
                match known {
                    true => capability::for_apps()
                        .any(|k| k.permission == i.of.permission && rule_covers(c, k.name)),
                    false => i.of.permission != SECRET && rule_covers(c, &i.of.permission),
                }
            });
            let part = match scope {
                _ if whole => Some(true),
                // 问模型就是把内容发给模型服务的网站
                Scope::On if site.is_some() => (s.domains.iter())
                    .any(|d| domain_matches(d, site.as_deref().unwrap_or_default()))
                    .then_some(true),
                Scope::Folders(_) => overlap(scope, &Scope::Folders(s.folders.clone()), home),
                Scope::Domains(d) => {
                    let sites = d.iter().map(|d| site_in(d).into()).collect();
                    let rule = Scope::Domains(s.domains.clone());
                    overlap(&Scope::Domains(sites), &rule, home)
                }
                _ => None,
            };
            if rank(&s.outcome) <= mine
                || !covers_it
                || !s.commands.is_empty()
                || (s.app.as_ref()).is_some_and(|a| a != self.app.id())
            {
                continue;
            }
            if let Some(all) = part {
                let only = if all { "" } else { "，只管其中一部分" };
                out.push(Stricter {
                    rule: Some(r.id),
                    text: format!("规则 {} 更严{only}：{}", r.id, said(&s.outcome)),
                });
            }
        }
        for o in items.iter().filter(|o| o.of != i.of) {
            let theirs = choice_now(self.rules, self.app.id(), o, self.now);
            let other_way = o.of.permission == capability::FILE_CONTENT
                && capability::OTHER_READS.contains(&&*i.of.permission);
            if o.of.permission != i.of.permission && !other_way || theirs <= choice {
                continue;
            }
            // 没有范围的不会重叠；问模型的各个用途互不相干
            let Some(s) = o.scope.as_ref().filter(|s| **s != Scope::On) else {
                continue;
            };
            if let Some(all) = overlap(scope, s, home) {
                let mut what = o.shown.clone().unwrap_or_default();
                if other_way {
                    what = format!("{}：{what}", capability::permission_title(&o.of.permission));
                }
                let only = if all {
                    "这里也算"
                } else {
                    "这里面的那部分按它算"
                };
                out.push(Stricter {
                    rule: None,
                    text: format!("“{what}”选了“{}”，{only}", theirs.title()),
                });
            }
        }
        out
    }

    /// 哪些“注意”现在走不通，和收紧以后还剩下的另一种。`all`：按清单算的。
    pub fn closed(&self, all: &[Risk]) -> (Vec<ClosedRisk>, Vec<String>) {
        if !(self.rules.iter()).any(|r| r.switch.is_some() && r.choice() == Choice::Deny) {
            return (vec![], vec![]);
        }
        let home = self.home();
        let less = |a: &LoadedApp| without(a, &denied(&choices_of(self.rules, a.id())), home);
        let others: Vec<_> = self.others.iter().map(|a| less(a)).collect();
        let others: Vec<_> = others.iter().collect();
        let now = risks(&less(self.app), &others, home);
        let (open, before) = (ways(&now), ways(all));
        // 它自己关了的，各管着哪些
        let mine: Vec<_> = (denied(&self.choices()).into_iter())
            .map(|of| (opens(self.app, self.others, &of, home), of))
            .collect();
        let closed = (all.iter())
            .filter(|r| !r.ways.iter().any(|w| open.contains(w)))
            .map(|r| {
                let mut causes: Vec<_> = (mine.iter())
                    .filter(|(opens, _)| opens.contains(&r.text))
                    .map(|(_, of)| format!("“{}”", capability::permission_title(&of.permission)))
                    .collect();
                causes.sort();
                causes.dedup();
                ClosedRisk {
                    risk: r.text.clone(),
                    why: match causes.is_empty() {
                        true => "你关了别的应用的有关权限，现在走不通".into(),
                        false => format!("你关了它的{}，现在走不通", causes.join("、")),
                    },
                }
            })
            .collect();
        let left = (now.into_iter())
            .filter(|r| r.ways.iter().any(|w| !before.contains(w)))
            .map(|r| r.text)
            .collect();
        (closed, left)
    }

    /// 哪些“注意”要给了用到时才要的权限以后才走得通，是哪几组。开关打开着的算已经给了。
    pub fn later(&self, all: &[Risk]) -> Vec<ClosedRisk> {
        let mut groups: BTreeMap<String, (String, BTreeSet<PermissionItem>)> = BTreeMap::new();
        for i in self.items(self.app).into_iter().filter(ItemNow::later) {
            if let Some(g) = i.group {
                let g = groups.entry(g.name).or_insert((g.title, BTreeSet::new()));
                g.1.insert(i.of);
            }
        }
        if groups.is_empty() {
            return vec![];
        }
        let home = self.home();
        let left = |less: &BTreeSet<PermissionItem>| {
            ways(&risks(&without(self.app, less, home), self.others, home))
        };
        let every = groups.values().flat_map(|(_, of)| of.clone()).collect();
        let now = left(&every);
        let each: Vec<_> = groups.values().map(|(t, of)| (t, left(of))).collect();
        (all.iter())
            .filter_map(|r| {
                let shut: Vec<_> = r.ways.iter().filter(|w| !now.contains(*w)).collect();
                if shut.is_empty() {
                    return None;
                }
                let quoted = |t: &String| format!("“{}”", t.replace(['“', '”'], "'"));
                // 去掉这一组就走不通了的；一组都没有时，是有几组各自都能走通
                let mut need: Vec<_> = (each.iter())
                    .filter(|(_, left)| shut.iter().any(|w| !left.contains(*w)))
                    .map(|(t, _)| quoted(t))
                    .collect();
                need.dedup();
                let what = match need.is_empty() {
                    true => "用到时才要的权限".into(),
                    false => format!("{}的权限", need.join("、")),
                };
                let some = match shut.len() == r.ways.len() {
                    true => "",
                    false => "其中有的，",
                };
                Some(ClosedRisk {
                    risk: r.text.clone(),
                    why: format!("{some}给了{what}以后才会"),
                })
            })
            .collect()
    }

    /// 比正在用的 `old` 多出来的各条，和原来是什么样。范围、限定、什么时候能用，有一样变大、
    /// 或说不准的都算。
    pub fn grown(&self, old: &LoadedApp) -> Vec<GrownItem> {
        let before = self.items(old);
        let bigger = |i: &ItemNow, b: &ItemNow| {
            let scope = match (&i.scope, &b.scope) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(now), Some(old)) => more(&mut now.clone(), Some(old), self.home()),
            };
            let key = &i.of.permission;
            // 用途的说明变了，就可能是另一件事
            let other = key == capability::LLM && i.shown != b.shown
                || old.contracts.get(key) != self.app.contracts.get(key);
            // 原来不限、现在写了限定的，是变小
            let limits = b.limits.is_some() && !kept(b, i);
            scope || other || limits || b.later() && !i.later()
        };
        (self.items(self.app).iter())
            .filter_map(|i| {
                let old_one = before.iter().find(|b| b.of == i.of);
                if old_one.is_some_and(|b| !bigger(i, b)) {
                    return None;
                }
                let before = old_one.map_or(vec![], |b| self.said_before(old, b));
                Some(GrownItem {
                    key: i.of.to_string(),
                    before,
                })
            })
            .collect()
    }

    fn said_before(&self, old: &LoadedApp, b: &ItemNow) -> Vec<String> {
        let mut out = vec![match (&b.scope, self.scope(b)) {
            (None, _) => "设置还没有填".into(),
            (_, Some(s)) => s,
            (_, None) => "有这一条".into(),
        }];
        out.extend(self.allows_in(old, &b.of).0);
        if b.later() {
            out.push("用到时才要，它自己运行时用不了".into());
        }
        out
    }

    /// 以前选过、和在看的这个版本对不上的。
    pub fn unmatched(&self) -> Vec<String> {
        let before = self.active.map(|a| self.items(a));
        let live = self.rules.iter().filter(|r| !r.expired(self.now));
        mismatches(
            &choices_of(live, self.app.id()),
            before.as_deref(),
            &self.items(self.app),
            self.home(),
        )
    }
}

/// 收紧过的，在新的这一份里找不到了，或者管的地方变了：原来管的地方可能变回“允许”。
/// 早就去掉了的不提。
pub(crate) fn mismatches(
    choices: &Choices,
    before: Option<&[ItemNow]>,
    now: &[ItemNow],
    home: &Path,
) -> Vec<String> {
    (choices.iter())
        .filter_map(|(of, c)| {
            let old = before.map(|b| b.iter().find(|i| i.of == *of));
            match (old, now.iter().find(|i| i.of == *of)) {
                (Some(None), _) => None,
                (_, None) => Some(lost(of, *c)),
                (Some(Some(old)), Some(new)) if old.scope != new.scope => {
                    Some(shifted(*c, old, new, home))
                }
                (Some(Some(old)), Some(new)) if *c == Choice::Allow && !kept(old, new) => {
                    Some(format!(
                        "“{}”选的是“允许”，但能提交什么变了，回到每次问你",
                        item_text(&new.of)
                    ))
                }
                _ => None,
            }
        })
        .collect()
}

/// 限定没有变，或只是变小。
fn kept(old: &ItemNow, new: &ItemNow) -> bool {
    match (&old.limits, &new.limits) {
        (Some(old), Some(new)) => new.within(old),
        (old, new) => old == new,
    }
}

/// 原来管的地方，现在是不是还都管着。
fn still_covers(new: &Scope, old: &Scope, home: &Path) -> bool {
    match (new, old) {
        (Scope::Folders(new), Scope::Folders(old)) => old.iter().all(|o| {
            let o = chosen_place(o, home);
            new.iter().any(|n| o.starts_with(chosen_place(n, home)))
        }),
        (Scope::Domains(new), Scope::Domains(old)) => old.iter().all(|o| {
            new.iter().any(|n| match o.strip_prefix("*.") {
                Some(base) => n == o || n.starts_with("*.") && domain_matches(n, base),
                None => domain_matches(n, o),
            })
        }),
        (Scope::Ports(new), Scope::Ports(old)) => {
            (old.iter()).all(|o| new.iter().any(|n| ports::covers(n, o)))
        }
        _ => new == old,
    }
}

fn shifted(c: Choice, old: &ItemNow, new: &ItemNow, home: &Path) -> String {
    let place = |i: &ItemNow| match (&i.scope, &i.shown) {
        (None, _) => "还没有填".to_string(),
        (Some(Scope::Secrets(ids)), _) => ids.join("、"),
        (_, shown) => shown.clone().unwrap_or_default(),
    };
    let lost = match (&old.scope, &new.scope) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(old), Some(new)) => !still_covers(new, old, home),
    };
    format!(
        "“{}”选的是“{}”，它管的地方变了：原来是 {}，现在是 {}{}",
        item_text(&new.of),
        c.title(),
        place(old),
        place(new),
        if lost {
            "。原来的地方不再归它管"
        } else {
            ""
        }
    )
}

fn lost(of: &PermissionItem, c: Choice) -> String {
    format!(
        "“{}”以前选的是“{}”，这个版本里没有这一条了。如果是换了写法，新的那条现在是“{}”",
        item_text(of),
        c.title(),
        Choice::unset(&of.permission).title()
    )
}

fn if_deny(of: &PermissionItem) -> Vec<String> {
    let mut out = vec![];
    if of.permission == SECRET {
        out.push("带着这个密钥的请求会整个被拒绝，不会去掉密钥照发。".into());
    }
    out.push("它是按“都允许”写的，也只这样检查过，所以可能因此做不成。".into());
    out
}

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

fn stale(m: &str) -> CommandError {
    CommandError::new(CommandErrorCode::Stale, m)
}

fn replace(
    tx: &Transaction,
    rules: &[Rule],
    app: &str,
    of: &PermissionItem,
    choice: Choice,
    opened: Opened,
) -> DbResult<()> {
    for r in rules {
        if r.spec.app.as_deref() == Some(app) && r.switch.as_ref() == Some(of) {
            tx.execute("DELETE FROM rules WHERE id = ?1", [r.id])?;
        }
    }
    if choice != Choice::unset(&of.permission) {
        let spec = switch_spec(app, choice, opened.sites.clone());
        add_rule(tx, &spec, Some((of, &opened)))?;
    }
    Ok(())
}

impl Core {
    /// 往网站提交的改成“允许”。有待启用的版本时只为它选，启用时才生效：没启用成、放弃了，什么也不会放开。
    /// `active`：只改正在用的版本。
    fn allow_sends(
        &self,
        app: &str,
        of: &PermissionItem,
        seen: Option<&str>,
        chosen: Chosen,
        active: bool,
    ) -> CommandResult<()> {
        let now = self.latest_now()?;
        let row = self.known(app)?;
        let has = |c: &Config| -> CommandResult<Option<(PermissionEntry, Opened)>> {
            let l = self.look_at(app, c, None).map_err(invalid)?;
            let e = l.review.items.into_iter().find(|e| e.of == *of);
            let mut opened = Opened::default();
            if let Some(i) = l.items.into_iter().find(|i| i.of == *of) {
                opened.limits = i.limits;
                if let Some(Scope::Domains(d)) = i.scope {
                    opened.sites = d;
                }
            }
            Ok(e.map(|e| (e, opened)))
        };
        let pending = row.pending.as_ref().filter(|_| !active);
        let mut found = match pending {
            Some(p) => has(&p.config)?.map(|x| (x, true)),
            None => None,
        };
        if let (None, Some(c)) = (&found, &row.active) {
            found = has(c)?.map(|x| (x, false));
        }
        let Some(((e, mut opened), staged)) = found else {
            // 哪个版本里都没有：去掉以前选的
            let rules = list_rules(&self.store)?;
            let unset = Choice::unset(&of.permission);
            self.store
                .tx(|tx| replace(tx, &rules, app, of, unset, Opened::default()))?;
            return Ok(());
        };
        if opened.sites.is_empty() {
            return Err(invalid("先填好决定它往哪里提交的设置"));
        }
        let old = e.auto.as_ref().map(|a| a.terms).unwrap_or_default();
        let old = old.live(now);
        let terms = old.with(chosen, now);
        opened.terms = Some(terms);
        if e.choice == Choice::Allow && old == terms {
            return Ok(());
        }
        if e.choice != Choice::Allow && (seen.is_none() || e.seen.as_deref() != seen) {
            return Err(stale(
                "改成“允许”会放开什么，和你看到的不一样了，没有改，请重新看",
            ));
        }
        let before = list_rules(&self.store)?;
        let done = self.store.tx(|tx| {
            let rules = rules_in(tx)?;
            let Some(mut a) = find_app(tx, app)? else {
                return Ok(false);
            };
            if a.active != row.active || rules != before {
                return Ok(false);
            }
            if !staged {
                replace(tx, &rules, app, of, Choice::Allow, opened.clone())?;
                return Ok(true);
            }
            let same = |p: &&mut Pending| {
                (row.pending.as_ref()).is_some_and(|x| x.config == p.config && x.sends == p.sends)
            };
            let Some(p) = a.pending.as_mut().filter(same) else {
                return Ok(false);
            };
            p.sends.retain(|s| s.of != *of);
            p.sends.push(StagedSend {
                of: of.clone(),
                sites: opened.sites.clone(),
                terms,
                limits: opened.limits.clone(),
            });
            save_app(tx, &a)?;
            Ok(true)
        })?;
        match done {
            true => Ok(()),
            false => Err(stale("刚刚在别处改过了，没有改，请重新看")),
        }
    }

    /// 改一条权限的开关，马上生效。收紧不用重新确认权限；放回“允许”要带上看过的 `seen`。
    pub(crate) fn set_permission(
        &self,
        app: &str,
        of: &PermissionItem,
        choice: Choice,
        seen: Option<&str>,
        chosen: Chosen,
        active: bool,
    ) -> CommandResult<()> {
        let sends = of.permission == capability::SEND && choice == Choice::Allow;
        let Chosen {
            per_day,
            lasts,
            only_action,
        } = chosen;
        if !sends && (per_day.is_some() || lasts.is_some() || only_action.is_some()) {
            return Err(invalid(
                "只有往网站提交的选“允许”时，才有次数、期限和什么时候",
            ));
        }
        self.check_per_day(per_day)?;
        if sends && self.app(app)?.is_some() {
            return self.allow_sends(app, of, seen, chosen, active);
        }
        // 卸载以后还留着的，不会再管到什么：可以去掉
        if choice == Choice::Allow && self.app(app)?.is_none() {
            let there = self.store.tx(|tx| {
                // 刚刚又装上了的，要看过才能放开
                if find_app(tx, app)?.is_some() {
                    return Ok(false);
                }
                let rules = rules_in(tx)?;
                let there = choices_of(&rules, app).contains_key(of);
                let unset = Choice::unset(&of.permission);
                replace(tx, &rules, app, of, unset, Opened::default())?;
                Ok(there)
            })?;
            if there {
                return Ok(());
            }
        }
        let row = self.known(app)?;
        let pending = row.pending.as_ref().map(|p| &p.config);
        let mut found: Vec<PermissionEntry> = vec![];
        // 待启用的版本确认权限时的标识，不含开关
        let mut confirming: Option<(Config, String, Vec<ItemNow>)> = None;
        for (config, waits) in [(row.active.as_ref(), false), (pending, true)] {
            let Some(config) = config else { continue };
            let looked = self.look_at(app, config, None).map_err(invalid)?;
            found.extend(looked.review.items.into_iter().filter(|e| e.of == *of));
            if waits {
                confirming = Some((config.clone(), looked.base, looked.items));
            }
        }
        let mine = |rules: &[Rule]| {
            let mut r = rules.iter().filter(|r| r.spec.app.as_deref() == Some(app));
            r.find(|r| r.switch.as_ref() == Some(of)).cloned()
        };
        let old_rule = mine(&list_rules(&self.store)?);
        // 两个版本里不一样时按严的算；都没有这一条的看规则
        let before = (found.iter().map(|e| e.choice).max())
            .or(old_rule.as_ref().map(Rule::choice))
            .unwrap_or(Choice::unset(&of.permission));
        if choice != Choice::Allow {
            let Some(e) = found.first() else {
                return Err(CommandError::new(
                    CommandErrorCode::NotFound,
                    "它的清单里没有这一条权限",
                ));
            };
            if !e.choices.contains(&choice) {
                let why = match &e.fixed {
                    Some(why) => format!("“{}”不能单独关：{why}", e.title),
                    None => format!("“{}”没有“{}”", e.title, choice.title()),
                };
                return Err(invalid(why));
            }
        }
        // 到期了的、换了网站的“允许”还存着：选了“每次问我”就去掉，不会再算数
        let kept = (old_rule.as_ref()).map_or(Choice::unset(&of.permission), Rule::choice);
        let same = before == choice && kept == choice && found.iter().all(|e| e.choice == choice);
        if same {
            return Ok(());
        }
        // 不在任何一个版本里的，放回去什么也不会放开
        if choice == Choice::Allow
            && !same
            && !found.is_empty()
            && !(seen.is_some() && found.iter().all(|e| e.seen.as_deref() == seen))
        {
            return Err(stale(
                "放回“允许”会放开什么，和你看到的不一样了，没有改，请重新看",
            ));
        }
        let done = self.store.tx(|tx| {
            let rules = rules_in(tx)?;
            let Some(mut a) = find_app(tx, app)? else {
                return Ok(false);
            };
            let staged = (a.pending.as_ref()).map_or(vec![], |p| p.sends.clone());
            let old = choices_of(&with_staged(rules.clone(), app, &staged), app);
            if mine(&rules) != old_rule {
                return Ok(false);
            }
            replace(tx, &rules, app, of, choice, Opened::default())?;
            let had = staged.iter().any(|s| s.of == *of);
            if had && let Some(p) = &mut a.pending {
                p.sends.retain(|s| s.of != *of);
                save_app(tx, &a)?;
            }
            // 收紧的不用再确认一遍：确认过的比现在宽
            if (choice > before || had)
                && let (Some(p), Some((config, base, items))) = (&mut a.pending, &confirming)
                && p.config == *config
                && p.confirmed.as_deref() == Some(&with_choices(base, items, &old))
            {
                let new = with_staged(rules_in(tx)?, app, &p.sends);
                let new = choices_of(&new, app);
                p.confirmed = Some(with_choices(base, items, &new));
                save_app(tx, &a)?;
            }
            Ok(true)
        })?;
        match done {
            true => Ok(()),
            false => Err(stale("刚刚在别处改过了，没有改，请重新看")),
        }
    }

    pub(crate) fn check_per_day(&self, n: Option<PerDay>) -> CommandResult<()> {
        match n.and_then(|n| n.most) {
            Some(n) if n == 0 || n > PerDay::MOST => Err(invalid(format!(
                "次数要写 1 到 {}，或者选不限",
                PerDay::MOST
            ))),
            _ => Ok(()),
        }
    }

    /// 批准往网站提交时选了“以后都允许”：把那几条的开关改成“允许”，只对看到的这个网站、这个网址、
    /// 这样的限定。
    pub(crate) fn always_send(
        &self,
        app: &str,
        items: &[&ItemNow],
        site: &str,
        always: Always,
    ) -> CommandResult<()> {
        let now = self.latest_now()?;
        let row = self.known(app)?;
        let looked = match &row.active {
            Some(config) => self.look_at(app, config, None).map_err(invalid)?,
            None => return Err(stale("它没有在用，没有改")),
        };
        let there = |x: &&ItemNow| {
            let here = |i: &ItemNow| matches!(&i.scope, Some(Scope::Domains(d)) if d.iter().any(|d| d == site));
            (looked.items.iter()).any(|i| i.of == x.of && i.limits == x.limits && here(i))
        };
        if items.is_empty() || !items.iter().all(there) {
            return Err(stale("它的设置或能提交的内容刚刚变了，没有改"));
        }
        let done = self.store.tx(|tx| {
            // 看的时候在用的版本和设置，现在还是它
            if find_app(tx, app)?.is_none_or(|a| a.active != row.active) {
                return Ok(false);
            }
            for ItemNow { of, limits, .. } in items {
                let rules = rules_in(tx)?;
                let mut mine = (rules.iter()).filter(|r| r.spec.app.as_deref() == Some(app));
                let old = mine.find(|r| r.switch.as_ref() == Some(of));
                // 刚刚收紧了的，不能放开
                if old.is_some_and(|r| r.choice() != Choice::Allow) {
                    return Ok(false);
                }
                let old = old.filter(|r| r.limits == *limits);
                let was = old.and_then(|r| r.terms).unwrap_or_default().live(now);
                let terms = was.with(always.into(), now);
                // 以前的网站是照以前的限定、期限同意的：到期了、放宽了，就只算现在这个
                let same = old.filter(|r| !r.expired(now) && terms.within(was));
                let mut sites = same.map(|r| r.spec.domains.clone()).unwrap_or_default();
                if !sites.iter().any(|s| s == site) {
                    sites.push(site.into());
                }
                let opened = Opened {
                    sites,
                    terms: Some(terms),
                    limits: limits.clone(),
                };
                replace(tx, &rules, app, of, Choice::Allow, opened)?;
            }
            Ok(true)
        })?;
        match done {
            true => Ok(()),
            false => Err(stale("刚刚在别处改过了，没有改，请重新看")),
        }
    }
}

/// 收紧了的各条，写进启用的依据。
pub fn chosen_lines(r: &PermissionReview) -> Vec<String> {
    (r.items.iter())
        .filter(|e| e.choice != Choice::unset(&e.of.permission))
        .map(|e| {
            let scope = e.scope.as_ref().map(|s| format!("（{s}）"));
            let scope = scope.unwrap_or_default();
            format!("{}{scope}：{}", e.title, e.choice.title())
        })
        .collect()
}
