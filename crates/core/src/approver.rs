//! 审批者 `approval/main`：先查权限，再查用户的规则。
//!
//! 这里只查规则，不等待。结果是“询问”时由 asking.rs 请求指定的能力，再得出决定；
//! 它在请求方自己的线程里等，不持有任何锁，等待的时间不计入运行时限。

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use rusqlite::Transaction;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    builtin::fs::{chosen_place, moved_to, resolve_scope},
    capability::{self, ScopeKind},
    contract_file::{Agreed, is_versioned},
    contract_value::{self, RawFiles, Shown},
    core::find_app,
    failure::ASKER,
    handed::Handed,
    ledger::{DbResult, Store},
    limits::LimitsNow,
    mail::Place,
    manifest::{
        ItemNow, PICKED, PermissionItem, Permissions, SECRET, Scope, ScopeItem, expand_home,
        valid_domain, valid_folder,
    },
    optional::{Closed, Group, OptionalChoice, Why, is_on, kept_in, of_group},
    picking, ports,
    secrets::{same_address, site_in, site_shown},
    sends::{ALONE, ASKS, EXPIRED, FOR_OTHERS, Terms},
    types::{Preview, Resource},
};

/// 规则的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Allow,
    Deny,
    /// 先请求指定的能力判断：approval.ask_user 或 approval.ask_llm
    Ask {
        capability: String,
    },
}

/// 规则。没写的条件表示不限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// 能力，可以写 "fs.*"；不写表示全部
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    /// 只对 cmd.run：命令和其中之一完全相同；允许规则还要求正好在 `folders` 里的目录执行，
    /// 不含子目录
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// 说明。询问模型时会作为用户的判断标准交给它
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

pub const ASK_USER: &str = "approval.ask_user";
pub const ASK_LLM: &str = "approval.ask_llm";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Rule {
    pub id: i64,
    #[serde(flatten)]
    pub spec: RuleSpec,
    /// 是权限开关：收紧 `app` 的哪一条权限。管到哪里每次按清单和设置现算，不写在规则里。
    /// 只能在权限那里改，不能当规则添加、删除
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<PermissionItem>,
    /// 往网站提交的开关选了“允许”时，自动提交到什么程度
    #[serde(flatten)]
    pub terms: Option<Terms>,
    /// 选“允许”时清单里写的限定；没有写的是空的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsNow>,
    /// 只管这一串请求出来的提交，见 `Requester`；空的见 `covers`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<Requester>,
}

/// 一次提交是由谁一层层请求出来的，这是其中一层。整串从最先引起的排到直接请求它的，
/// 一字不差才算同一串，所以只会多问。
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Requester {
    /// 一个应用请求了这种能力。不记版本：它更新以后照旧算，和它自己的“允许”一样
    App { id: String, capability: String },
    /// 认不出的。真的一串里绝不会有，所以有它的规则谁也管不到
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

/// 列出来的一条规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListedRule {
    #[serde(flatten)]
    pub rule: Rule,
    /// 自动提交的期限到了，现在每次都问
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expired: bool,
}

/// 往网站提交的选了“允许”时一起记的：看到的是哪些网站、什么限定，自动提交到什么程度，
/// 只管由谁请求出来的（空的是它自己要提交的）。
#[derive(Debug, Clone, Default)]
pub(crate) struct Opened {
    pub sites: Vec<String>,
    pub terms: Option<Terms>,
    pub limits: Option<LimitsNow>,
    pub by: Vec<Requester>,
}

/// 一条权限选了什么（权限开关）。没选过的是哪个，见 `Choice::unset`。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    #[default]
    Allow,
    /// 每次问我
    Ask,
    Deny,
}

impl Choice {
    /// 没有选过时是哪个。往网站提交的收不回，所以先问；其他的，确认权限就是允许。
    pub fn unset(permission: &str) -> Self {
        match permission {
            capability::SEND => Self::Ask,
            _ => Self::Allow,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Allow => "允许",
            Self::Ask => "每次问我",
            Self::Deny => "不允许",
        }
    }

    pub(crate) fn outcome(self) -> Outcome {
        match self {
            Self::Allow => Outcome::Allow,
            Self::Ask => Outcome::Ask {
                capability: ASK_USER.into(),
            },
            Self::Deny => Outcome::Deny,
        }
    }
}

impl Rule {
    /// 权限开关选的是什么。
    pub fn choice(&self) -> Choice {
        match self.spec.outcome {
            Outcome::Allow => Choice::Allow,
            Outcome::Ask { .. } => Choice::Ask,
            Outcome::Deny => Choice::Deny,
        }
    }

    /// 权限开关现在算什么。往网站提交的“允许”只对选的时候看到的网站有效：
    /// 设置换了别的网站、别的网址，就回到每次都问。清单里写的限定变了也一样，除非是变小；
    /// 到期了也一样。`now`：见 `Core::latest_now`。
    pub(crate) fn choice_for(&self, i: &ItemNow, now: i64) -> Choice {
        let unset = Choice::unset(&i.of.permission);
        match (self.choice(), &i.scope) {
            (Choice::Allow, Some(Scope::Domains(sites))) if unset != Choice::Allow => {
                let limits = match (&i.limits, &self.limits) {
                    (None, None) => true,
                    (Some(now), Some(then)) => now.within(then),
                    _ => false,
                };
                let same = limits && sites.iter().all(|d| self.spec.domains.contains(d));
                match same && !self.expired(now) {
                    true => Choice::Allow,
                    false => unset,
                }
            }
            (Choice::Allow, _) => unset,
            (c, _) => c,
        }
    }

    /// 这个开关管不管由 `by` 请求出来的。没写 `by` 的，收紧了的谁请求都管；
    /// “允许”只管应用自己要提交的，因为选的时候没有看到别的应用会交来什么。
    pub(crate) fn covers(&self, by: &[Requester]) -> bool {
        match self.by.is_empty() {
            true => by.is_empty() || self.choice() != Choice::Allow,
            false => self.by == by,
        }
    }

    /// 自动提交的期限到了。
    pub(crate) fn expired(&self, now: i64) -> bool {
        self.terms.is_some_and(|t| t.expired(now))
    }

    /// 往网站提交的开关选了“允许”，这一次为什么还是要问用户；不用问的为空。`by`：由谁请求出来的。
    pub(crate) fn why_ask(
        &self,
        i: &ItemNow,
        now: i64,
        tapped: bool,
        by: &[Requester],
    ) -> Option<&'static str> {
        match self.choice_for(i, now) {
            _ if !self.covers(by) => Some(FOR_OTHERS),
            Choice::Allow if self.terms.is_some_and(|t| t.when.is_some()) && !tapped => Some(ALONE),
            Choice::Allow => None,
            _ if self.choice() == Choice::Allow && self.expired(now) => Some(EXPIRED),
            _ => Some(ASKS),
        }
    }

    /// 同意时一起记的：次数、期限、什么时候才算，和限定。
    fn know(&mut self, terms: Map<String, Value>, limits: Option<Value>) -> serde_json::Result<()> {
        if !terms.is_empty() {
            self.terms = Some(serde_json::from_value(terms.into())?);
        }
        self.limits = limits.map(serde_json::from_value).transpose()?;
        Ok(())
    }
}

impl RuleSpec {
    /// 添加之前要让用户知道的后果。
    pub fn notice(&self) -> Option<String> {
        matches!(&self.outcome, Outcome::Ask { capability } if capability == ASK_LLM).then(|| {
            "匹配的请求（包括文件路径、网址、命令和文件改动）会交给你给审批选的模型，通常会发到云端；\
             它可能判断错，拿不准或出错时改为询问你".into()
        })
    }
    pub fn validate(&self) -> Result<(), String> {
        if crate::capability::to_value(self).to_string().len() > 100_000 {
            return Err("规则太长".into());
        }
        if let Outcome::Ask { capability } = &self.outcome
            && ![ASK_USER, ASK_LLM].contains(&capability.as_str())
        {
            return Err(format!("目前只能询问 {ASK_USER} 或 {ASK_LLM}"));
        }
        if !self.commands.is_empty() && self.capability.as_deref() != Some("cmd.run") {
            return Err("写了命令的规则，能力要写 cmd.run".into());
        }
        if let Some(f) = self.folders.iter().find(|f| !valid_folder(f)) {
            return Err(format!(
                "目录 {f:?} 要写绝对路径或以 ~/ 开头，且不能含 ..、连续的 / 或控制字符"
            ));
        }
        if let Some(d) = self.domains.iter().find(|d| !valid_domain(d)) {
            return Err(format!("{d:?} 不是有效的域名"));
        }
        if let Some(c) = &self.capability {
            let known = |n: &str| capability::find(n).is_some();
            let ns = c.split('.').next().unwrap_or("");
            let builtin = capability::RESERVED.contains(&ns);
            let wildcard = (c.strip_suffix(".*").or(c.strip_suffix("@*")))
                .is_some_and(|p| !p.is_empty() && !p.contains(['*', '@']));
            if c.is_empty() || (builtin && !known(c) && !wildcard) || (c.contains('*') && !wildcard)
            {
                return Err(format!("不认识的能力 {c:?}"));
            }
            if !builtin && !wildcard && !is_versioned(c) {
                return Err(format!(
                    "{c:?} 管不到任何请求：别的应用的能力要写上号，如 {c}@1，或用 {c}@* 管全部"
                ));
            }
            // 否则规则看起来有，其实管不到任何请求
            if builtin && !capability::CAPABILITIES.iter().any(|k| covers(c, k.name)) {
                let hint = match known(ns) {
                    true => format!("，直接写 {ns}"),
                    false => String::new(),
                };
                return Err(format!("{c:?} 不匹配任何能力{hint}"));
            }
        }
        Ok(())
    }
}

/// `approval.decide` 的请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecideRequest {
    pub request_id: i64,
    pub app_id: String,
    pub app_version: u32,
    pub actor_id: String,
    pub capability: String,
    pub args: Value,
    pub preview: Preview,
    /// 这次运行所用版本的权限
    pub permissions: Permissions,
    /// 用户交给 agent 的任务
    #[serde(default)]
    pub task: Option<String>,
    /// 没有别的规则匹配时，默认询问用户
    #[serde(default)]
    pub ask_by_default: bool,
    /// 由 agent 发出时：工作目录
    #[serde(default)]
    pub workdir: Option<PathBuf>,
    /// 清单里的每一条权限现在管到哪里，权限开关按它算
    #[serde(default)]
    pub items: Vec<ItemNow>,
    /// 由哪些应用一层层请求出来的，和它们请求的能力。那边收紧了，这里也不能做
    #[serde(default)]
    pub askers: Vec<AskedBy>,
    /// 请求别的应用实现的能力时，约定说的，和交给谁
    #[serde(skip)]
    pub contract: Option<RequestedContract>,
    /// 约定的全文，用来说明每一项参数
    #[serde(skip)]
    pub agreed: Option<std::sync::Arc<Agreed>>,
    /// 应别的应用的请求往网站提交时，那个应用交出来了什么；只给用户看
    #[serde(skip)]
    pub(crate) handed: Option<Handed>,
    /// 这次运行里原样读过的文件、看过的图片，用来认出交出的是哪一个
    #[serde(skip)]
    pub raw_files: RawFiles,
    /// 用户刚在这个应用的界面里点的那一下引起的，而且是它自己请求的：用到时才要的权限只在这时有效
    #[serde(skip)]
    pub tapped: bool,
    /// 应用真的在运行，不是预演、执行计划：开关以正在用的设置为准
    #[serde(skip)]
    pub live: bool,
    /// 用户说了只这一次的：用到时才要的权限里的哪几组
    #[serde(skip)]
    pub once: BTreeSet<String>,
}

impl DecideRequest {
    /// 由谁一层层请求出来的，“允许”按它分开算。
    pub(crate) fn by(&self) -> Vec<Requester> {
        self.askers.iter().map(Requester::from).collect()
    }

    /// 照约定列出交出的内容；内置能力只有发图片给模型时有。
    pub(crate) fn shown(&self) -> Option<Shown> {
        if self.capability == capability::LLM {
            return contract_value::shown_pictures(&self.args, &self.raw_files);
        }
        let c = self.agreed.as_ref()?;
        Some(contract_value::shown(c, &self.args, &self.raw_files))
    }
}

/// 请求的是别的应用实现的能力时，按请求那时的约定：它是什么、谁定的、交给了谁。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RequestedContract {
    /// 内容删除后没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 是 wishledger 定的；否则是应用自己定的，`title` 是它自己说的
    pub ours: bool,
    pub sha256: String,
    /// 交给了哪个应用；那时没有应用实现它就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled_by: Option<String>,
    /// 那个应用的 ID：名称由应用自己写，可能一样
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_app: Option<String>,
    /// 它的版本；账本里没有记，看历史时没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_version: Option<u32>,
}

impl RequestedContract {
    /// 应用自己定的要说明是它自己说的。
    pub fn title(&self) -> String {
        let title = self.title.as_deref().unwrap_or("（内容已删除）");
        match self.ours {
            true => title.into(),
            false => format!("它自己说是：{title}"),
        }
    }
}

/// 一个应用请求了别的应用的一种能力。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskedBy {
    pub app_id: String,
    pub app_version: u32,
    pub capability: String,
}

/// 一串都是谁，从最先引起的写起。
pub fn requesters(by: &[Requester]) -> String {
    let id = |r: &Requester| match r {
        Requester::App { id, .. } => id.clone(),
        Requester::Unknown => "（认不出）".into(),
    };
    by.iter().map(id).collect::<Vec<_>>().join(" 经 ")
}

impl From<&AskedBy> for Requester {
    fn from(a: &AskedBy) -> Self {
        Self::App {
            id: a.app_id.clone(),
            capability: a.capability.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BasisKind {
    /// 清单的权限
    Permission,
    /// 无需权限的能力
    NotNeeded,
    /// 用户的规则
    Rule,
    /// 用户在权限那里选的“每次问我”或“不允许”
    Switch,
    /// 批准往网站提交时，用户选了这个应用请求它的以后都允许（`Rule::by`）
    Through,
    /// 用到时才要的权限：没有给，或刚问过
    Optional,
    /// 用户直接下的命令（撤销）
    UserCommand,
    /// 没有规则匹配时的默认规则
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Basis {
    pub kind: BasisKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<i64>,
    /// 哪条规则（连同用户写的说明）或哪种原因。删除内容后仍然留着，不能带具体的路径、网址等
    pub text: String,
    /// 具体是什么，如超出范围的路径；删除内容时去掉
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Basis {
    /// 给人看的一句话。
    pub fn shown(&self) -> String {
        match &self.detail {
            Some(d) => format!("{}：{d}", self.text),
            None => self.text.clone(),
        }
    }

    /// 账本里的依据给人看的样子。用户写的说明很长时另外存放，清理或删除后只剩规则编号。
    pub fn shown_of(v: &Value) -> Option<String> {
        if let Ok(b) = serde_json::from_value::<Self>(v.clone()) {
            return Some(b.shown());
        }
        v["rule_id"].as_i64().map(|id| format!("规则 {id}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allow,
    Deny,
    Unsure,
    /// 超时、出错或没有人能答复
    NoAnswer,
}

/// 询问过谁、对方的答复。模型的理由是解读，不是事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Asked {
    pub capability: String,
    pub answer: Answer,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// 只有模型有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// 查规则的结果。
pub enum Verdict {
    Final(Decision),
    Ask(ToAsk),
}

pub struct ToAsk {
    /// 先问谁
    pub capability: String,
    pub basis: Basis,
    /// 规则里用户写的说明
    pub note: String,
    /// 要求询问的全部规则
    pub rules: BTreeSet<i64>,
}

impl ToAsk {
    /// 没有规则要求，但要先问用户。
    pub(crate) fn user(why: impl Into<String>) -> Self {
        Self {
            capability: ASK_USER.into(),
            basis: Basis {
                kind: BasisKind::Default,
                rule_id: None,
                text: why.into(),
                detail: None,
            },
            note: String::new(),
            rules: BTreeSet::new(),
        }
    }
}

/// 决定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Decision {
    pub allowed: bool,
    pub basis: Basis,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<Asked>,
}

impl Decision {
    pub fn new(
        allowed: bool,
        kind: BasisKind,
        rule_id: Option<i64>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            allowed,
            basis: Basis {
                kind,
                rule_id,
                text: text.into(),
                detail: None,
            },
            asked: vec![],
        }
    }
    pub(crate) fn by(allowed: bool, basis: Basis) -> Self {
        Self {
            allowed,
            basis,
            asked: vec![],
        }
    }
    fn detail(mut self, detail: &str) -> Self {
        self.basis.detail = Some(detail.into());
        self
    }
}

pub struct Approver<'a> {
    pub store: &'a Store,
    pub home: &'a Path,
    /// 看有没有到期用，见 `Core::latest_now`
    pub now: i64,
}

pub fn domain_matches(scope: &str, domain: &str) -> bool {
    match scope.strip_prefix("*.") {
        Some(base) => domain
            .strip_suffix(base)
            .is_some_and(|p| p.ends_with('.') && p.len() > 1),
        None => scope == domain,
    }
}

pub fn list_rules(store: &Store) -> DbResult<Vec<Rule>> {
    store.tx(rules_in)
}

pub(crate) fn rules_in(tx: &Transaction) -> DbResult<Vec<Rule>> {
    let read = |id: i64, body: &str| -> serde_json::Result<Rule> {
        let mut spec: Value = serde_json::from_str(body)?;
        let mut take = |k: &str| spec.as_object_mut().and_then(|o| o.remove(k));
        let (switch, limits, by) = (take("switch"), take("limits"), take("by"));
        let terms = ["per_day", "since", "until", "when"];
        let terms = terms.map(|k| Some((k.to_string(), take(k)?)));
        let mut rule = Rule {
            id,
            spec: serde_json::from_value(spec)?,
            switch: switch.map(serde_json::from_value).transpose()?,
            terms: None,
            limits: None,
            by: vec![],
        };
        let allows = rule.choice() == Choice::Allow;
        if let Some(by) = by {
            let known = |by: &Vec<_>| !by.is_empty() && !by.contains(&Requester::Unknown);
            // 认不出的：放开的谁也不管，收紧的谁都管
            rule.by = match serde_json::from_value(by) {
                Ok(by) if known(&by) => by,
                _ if allows => vec![Requester::Unknown],
                _ => vec![],
            };
        }
        // 有一样认不出，就不知道当时同意了什么：当作没有同意过
        let known = rule.know(terms.into_iter().flatten().collect(), limits);
        if known.is_err() && allows {
            rule.spec.outcome = Choice::Ask.outcome();
        }
        Ok(rule)
    };
    tx.prepare_cached("SELECT id, body FROM rules ORDER BY id")?
        .query_map([], |r| {
            let body: String = r.get(1)?;
            read(r.get(0)?, &body).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        })?
        .collect()
}

pub(crate) fn add_rule(
    tx: &Transaction,
    spec: &RuleSpec,
    switch: Option<(&PermissionItem, &Opened)>,
) -> DbResult<i64> {
    let mut body = capability::to_value(spec);
    if let Some((s, opened)) = switch {
        body["switch"] = capability::to_value(s);
        if let (Some(t), Some(body)) = (&opened.terms, body.as_object_mut())
            && let Value::Object(t) = capability::to_value(t)
        {
            body.extend(t);
        }
        if let Some(l) = &opened.limits {
            body["limits"] = capability::to_value(l);
        }
        if !opened.by.is_empty() {
            body["by"] = capability::to_value(&opened.by);
        }
    }
    tx.execute("INSERT INTO rules(body) VALUES(?1)", [body.to_string()])?;
    Ok(tx.last_insert_rowid())
}

/// 选定的文件夹换了位置：以前同意的不是现在这里。
const MOVED: &str = "你选的文件夹换了位置，和你确认时不一样，应用用不了；请到它的设置里重新选";

fn moved_detail(folder: &str, now: &str) -> String {
    format!("{folder} 现在通到 {now}")
}

pub fn moved_text(folder: &str, now: &str) -> String {
    format!("{MOVED}：{}", moved_detail(folder, now))
}

impl Approver<'_> {
    fn in_folders(&self, folders: &[String], path: &str) -> bool {
        folders
            .iter()
            .any(|f| Path::new(path).starts_with(resolve_scope(f, self.home)))
    }

    /// `chosen`：选定的文件夹。它们只认选的时候的实际位置。
    fn in_scope(&self, scope: &Scope, chosen: &[String], r: &Resource) -> bool {
        match (scope, r) {
            (Scope::Folders(f), Resource::Path(p)) => {
                let (chosen, other): (Vec<_>, Vec<_>) =
                    f.iter().cloned().partition(|f| chosen.contains(f));
                (chosen.iter()).any(|f| Path::new(p).starts_with(chosen_place(f, self.home)))
                    || self.in_folders(&other, p)
            }
            (Scope::Domains(d), Resource::Domain(h)) => d.iter().any(|s| domain_matches(s, h)),
            (Scope::Domains(d), Resource::Address(a)) => d.iter().any(|s| same_address(s, a)),
            (Scope::Events(e), Resource::Event(t)) => e.contains(t),
            (Scope::Ports(p), Resource::Port(r)) => p.iter().any(|s| ports::covers(s, r)),
            (Scope::Secrets(s), Resource::Secret(id)) => s.contains(id),
            (Scope::Mailboxes(all), Resource::Mailbox(m)) => all.contains(m),
            // 用哪种读法另外看
            (Scope::Picked(_), Resource::Picked(_)) => true,
            _ => false,
        }
    }

    fn check_permission(&self, q: &DecideRequest) -> Decision {
        self.permitted(q, &q.permissions)
    }

    fn permitted(&self, q: &DecideRequest, permissions: &Permissions) -> Decision {
        let deny = |t: String| Decision::new(false, BasisKind::Permission, None, t);
        let allow = |t: String| Decision::new(true, BasisKind::Permission, None, t);
        let spec = capability::find(&q.capability);
        let (key, kind) = spec.map_or((q.capability.as_str(), ScopeKind::Switch), |s| {
            (s.permission, s.scope)
        });
        match kind {
            ScopeKind::Internal => return deny(format!("应用不能请求 {}", q.capability)),
            ScopeKind::None => {
                return Decision::new(true, BasisKind::NotNeeded, None, "这种能力无需权限");
            }
            _ => {}
        }
        // 密钥另有一项权限，和能力自己的范围分开核对
        let (secrets, resources): (Vec<_>, Vec<_>) =
            (q.preview.resources.iter()).partition(|r| matches!(r, Resource::Secret(_)));
        let secret_scope = permissions.get(SECRET);
        if let Some(Resource::Secret(id)) =
            (secrets.iter()).find(|r| secret_scope.is_none_or(|s| !self.in_scope(s, &[], r)))
        {
            return deny("设置里没有选这个密钥".into()).detail(id);
        }
        if (resources.iter()).any(|r| matches!(r, Resource::Picked(_))) {
            if !picking::allows(permissions, key) {
                return deny(format!("清单的 {key} 权限不含你当场选的文件"));
            }
            if !q.tapped || resources.len() > 1 {
                return deny("你当场选的文件，只有选了、提交的那一次能读".into());
            }
            return allow("你刚在它的界面里选了这个文件".into());
        }
        let Some(scope) = permissions.get(key) else {
            return deny(format!("清单里没有 {key} 权限"));
        };
        if *scope == Scope::On && matches!(kind, ScopeKind::Switch | ScopeKind::OwnData) {
            return allow(format!("清单的 {key} 权限"));
        }
        let chosen = &self.chosen(q)[..];
        let moved = |p: &str| match scope {
            Scope::Folders(f) => (f.iter().filter(|f| chosen.contains(f))).find_map(|f| {
                let now = moved_to(f, self.home).filter(|now| Path::new(p).starts_with(now))?;
                Some(moved_detail(f, &now.display().to_string()))
            }),
            _ => None,
        };
        // 需要范围的能力：资源必须填了，而且全部在范围内
        match resources.iter().find(|r| !self.in_scope(scope, chosen, r)) {
            Some(Resource::Path(p)) if let Some(why) = moved(p) => deny(MOVED.into()).detail(&why),
            Some(Resource::Address(a)) => {
                deny(format!("超出清单的 {key} 权限")).detail(&site_shown(a, None))
            }
            Some(Resource::Port(p)) => {
                deny(format!("超出清单的 {key} 权限")).detail(ports::shown(p))
            }
            Some(Resource::Mailbox(m)) => {
                deny(format!("超出清单的 {key} 权限")).detail(&Place::shown(m))
            }
            Some(
                Resource::Path(r)
                | Resource::Domain(r)
                | Resource::Event(r)
                | Resource::Secret(r)
                | Resource::Picked(r),
            ) => deny(format!("超出清单的 {key} 权限")).detail(r),
            None if resources.is_empty() => deny("不清楚涉及什么资源".into()),
            None => allow(format!("清单的 {key} 权限")),
        }
    }

    /// 请求要靠用到时才要的权限，而那一组现在不能用。有几组时先说第一组。
    pub(crate) fn closed(&self, q: &DecideRequest) -> DbResult<Option<Closed>> {
        let groups: Vec<_> = q.items.iter().filter_map(|i| i.group.as_ref()).collect();
        if groups.is_empty() {
            return Ok(None);
        }
        let (kept, now) = self.store.tx(|tx| {
            let now = match q.live {
                true => find_app(tx, &q.app_id)?.and_then(|a| a.active),
                false => None,
            };
            Ok((kept_in(tx, &q.app_id)?, now))
        })?;
        // 开关以现在的为准：运行到一半时关掉了，后面的就没有了
        let on = |g: &Group| {
            g.on && (!q.live
                || (now.as_ref().zip(g.switch.as_ref()))
                    .is_some_and(|(c, k)| is_on(&c.settings, k)))
        };
        let why = |g: &Group| {
            if on(g) {
                return None;
            }
            let name = &g.name;
            let mine = of_group(&q.items, name);
            let choice = kept.get(name).and_then(|k| k.choice_for(&mine));
            match choice {
                Some(OptionalChoice::Refused) => Some(Why::Refused),
                _ if !q.tapped => Some(Why::NotTapped),
                Some(OptionalChoice::Given) => None,
                None if q.once.contains(name) => None,
                None => Some(Why::NotGiven),
            }
        };
        let shut: BTreeMap<&String, Closed> = (groups.into_iter())
            .filter_map(|g| {
                let why = why(g)?;
                let group = g.clone();
                Some((&g.name, Closed { group, why }))
            })
            .collect();
        let open = |i: &&ItemNow| (i.group.as_ref()).is_none_or(|g| !shut.contains_key(&g.name));
        if shut.is_empty() || self.enough(&q.items.iter().filter(open).collect::<Vec<_>>(), q) {
            return Ok(None);
        }
        let mut needed = (q.items.iter())
            .filter(|i| self.touches(i, q))
            .filter_map(|i| shut.get(&i.group.as_ref()?.name));
        // 说不清是哪一组：也不能放过去
        Ok(needed.next().cloned().or_else(|| {
            let first = shut.into_values().next()?;
            Some(Closed {
                why: Why::Refused,
                ..first
            })
        }))
    }

    /// 只靠这几条权限，够不够做这个请求。
    fn enough(&self, open: &[&ItemNow], q: &DecideRequest) -> bool {
        let key = capability::permission_of(&q.capability);
        let mut permissions = Permissions::new();
        for i in open {
            // 往网站提交的、读取网页的，还要合得上那一条的限定；问模型的，要是那一个用途
            let narrow = [capability::SEND, capability::GET, capability::LLM];
            let narrow = narrow.contains(&&*i.of.permission);
            if narrow && i.of.permission == key && !self.touches(i, q) {
                continue;
            }
            let Some(scope) = i.scope.clone() else {
                continue;
            };
            let key = match scope {
                Scope::Picked(_) => PICKED,
                _ => &i.of.permission,
            };
            match (permissions.get_mut(key), scope) {
                (Some(Scope::Folders(all)), Scope::Folders(s))
                | (Some(Scope::Domains(all)), Scope::Domains(s))
                | (Some(Scope::Events(all)), Scope::Events(s))
                | (Some(Scope::Ports(all)), Scope::Ports(s))
                | (Some(Scope::Secrets(all)), Scope::Secrets(s))
                | (Some(Scope::Mailboxes(all)), Scope::Mailboxes(s))
                | (Some(Scope::Picked(all)), Scope::Picked(s)) => all.extend(s),
                (_, scope) => {
                    permissions.insert(key.into(), scope);
                }
            }
        }
        // 清单里没有对应的一条的（别的应用实现的能力等）照旧
        for (k, s) in &q.permissions {
            if !q.items.iter().any(|i| i.of.permission == *k) {
                permissions.insert(k.clone(), s.clone());
            }
        }
        self.permitted(q, &permissions).allowed
    }

    /// 选定的文件夹：只认选的时候的实际位置。
    fn chosen(&self, q: &DecideRequest) -> Vec<String> {
        capability::chosen()
            .filter_map(|c| match q.permissions.get(c) {
                Some(Scope::Folders(f)) => Some(f),
                _ => None,
            })
            .flatten()
            .cloned()
            .collect()
    }

    /// 请求碰到了清单里的这一条权限。有一处碰到就算，如移动的一头。
    pub(crate) fn touches(&self, i: &ItemNow, q: &DecideRequest) -> bool {
        let secret = i.of.permission == SECRET;
        if !secret && i.of.permission != capability::permission_of(&q.capability) {
            return false;
        }
        // 同一个网站有几条时，只算限定合得上的（net/main 核对过，重定向的每一跳也是）
        if [capability::SEND, capability::GET].contains(&&*i.of.permission)
            && let Some(within) = q.preview.check["within"].as_array()
            && !within.iter().any(|x| *x == i.of.to_string())
        {
            return false;
        }
        self.reaches(i, q)
    }

    /// 只看资源在不在这一条的范围里。
    fn reaches(&self, i: &ItemNow, q: &DecideRequest) -> bool {
        let chosen = &self.chosen(q);
        match (&i.scope, &i.of.item) {
            (None, _) => false,
            // 问模型的一个用途
            (Some(Scope::On), Some(ScopeItem::Literal(what))) => q.args["use"] == what.as_str(),
            (Some(Scope::On), _) => true,
            // 选定的文件夹换了位置时，原来的和现在的都算
            (Some(s), _) => (q.preview.resources.iter())
                .any(|r| self.in_scope(s, chosen, r) || self.in_scope(s, &[], r)),
        }
    }

    /// 请求碰到的全部权限。
    pub(crate) fn touched<'q>(&self, q: &'q DecideRequest) -> Vec<&'q ItemNow> {
        q.items.iter().filter(|i| self.touches(i, q)).collect()
    }

    /// 这条规则管不管这个请求；是权限开关的话，也给出它现在的范围。`by`：由谁请求出来的。
    fn matches<'q>(
        &self,
        r: &Rule,
        q: &'q DecideRequest,
        by: &[Requester],
    ) -> Option<Option<&'q ItemNow>> {
        let Some(of) = &r.switch else {
            return self.rule_matches(&r.spec, q).then_some(None);
        };
        if r.spec.app.as_ref() != Some(&q.app_id) || !r.by.is_empty() && r.by != by {
            return None;
        }
        // 关掉提醒以后，做完的事仍然要能取消，不然重新允许后会响（D590）
        if q.capability == "remind.cancel" {
            return None;
        }
        let i = q.items.iter().find(|i| i.of == *of)?;
        // 收紧了读内容，换一种读法也算（D240）
        let other_way = of.permission == capability::FILE_CONTENT
            && capability::OTHER_READS.contains(&&*q.capability);
        (self.touches(i, q) || other_way && self.reaches(i, q)).then_some(Some(i))
    }

    /// 请求出这次运行的应用，现在是不是已经不能请求那种能力了。
    fn asker_denied(&self, rules: &[Rule], a: &AskedBy) -> Option<Basis> {
        let of = PermissionItem {
            permission: a.capability.clone(),
            item: None,
        };
        rules.iter().find_map(|r| {
            let s = &r.spec;
            let app = s.app.as_ref();
            if s.outcome != Outcome::Deny || app.is_some_and(|x| *x != a.app_id) {
                return None;
            }
            let id = &a.app_id;
            let (kind, text) = match &r.switch {
                Some(x) if *x == of => {
                    let c = &a.capability;
                    let text = format!("你把{ASKER}{id} 的“{c}”设成了“不允许”");
                    (BasisKind::Switch, text)
                }
                None if s.folders.is_empty()
                    && s.domains.is_empty()
                    && s.commands.is_empty()
                    && capability_matches(s, &a.capability) =>
                {
                    let text = format!("规则 {} {}", r.id, s.note);
                    let text = format!("{}（管的是{ASKER}{id}）", text.trim_end());
                    (BasisKind::Rule, text)
                }
                _ => return None,
            };
            Some(Basis {
                kind,
                rule_id: Some(r.id),
                text,
                detail: None,
            })
        })
    }

    pub(crate) fn rule_matches(&self, r: &RuleSpec, q: &DecideRequest) -> bool {
        let one = |res: &Resource| match res {
            // 允许过一条命令，不等于在 agent 自己建的子目录里也允许
            Resource::Path(p) if r.outcome == Outcome::Allow && !r.commands.is_empty() => r
                .folders
                .iter()
                .any(|f| resolve_scope(f, self.home) == Path::new(p)),
            Resource::Path(p) => self.in_folders(&r.folders, p),
            Resource::Domain(d) => r.domains.iter().any(|s| domain_matches(s, d)),
            Resource::Address(a) => r.domains.iter().any(|s| domain_matches(s, site_in(a))),
            // 不知道在哪个文件夹，管文件夹的规则对不上；是用户自己点着选的
            Resource::Event(_)
            | Resource::Port(_)
            | Resource::Secret(_)
            | Resource::Picked(_)
            | Resource::Mailbox(_) => false,
        };
        let resources = &q.preview.resources;
        let scoped = !(r.folders.is_empty() && r.domains.is_empty());
        capability_matches(r, &q.capability)
            && r.app.as_ref().is_none_or(|a| *a == q.app_id)
            && (r.commands.is_empty()
                || q.args["command"]
                    .as_str()
                    .is_some_and(|c| r.commands.iter().any(|x| x == c)))
            && match r.outcome {
                _ if !scoped => true,
                // 收紧的规则：碰到一处就算；放行的规则：全部在范围内才算
                Outcome::Allow => !resources.is_empty() && resources.iter().all(one),
                _ => resources.iter().any(one),
            }
    }

    /// 先看权限，再看用户的规则：拒绝 > 询问用户 > 询问模型 > 允许。
    /// 允许规则不能扩大清单的权限。
    pub fn check(&self, q: &DecideRequest) -> DbResult<Verdict> {
        let base = self.check_permission(q);
        if !base.allowed {
            return Ok(Verdict::Final(base));
        }
        if let Some(c) = self.closed(q)? {
            return Ok(Verdict::Final(Decision::by(false, c.basis())));
        }
        let basis = |rule: &Rule, switch: Option<&ItemNow>| match switch {
            Some(i) if !rule.by.is_empty() => Basis {
                kind: BasisKind::Through,
                rule_id: Some(rule.id),
                text: format!("应用 {} 请求它时，你选了“以后都允许”", requesters(&rule.by)),
                detail: i.shown.clone(),
            },
            Some(i) => Basis {
                kind: BasisKind::Switch,
                rule_id: Some(rule.id),
                text: format!(
                    "你把它的“{}”设成了“{}”",
                    capability::permission_title(&i.of.permission),
                    rule.choice().title()
                ),
                detail: i.shown.clone(),
            },
            None => Basis {
                kind: BasisKind::Rule,
                rule_id: Some(rule.id),
                text: format!("规则 {} {}", rule.id, rule.spec.note)
                    .trim_end()
                    .into(),
                detail: None,
            },
        };
        let rules = list_rules(self.store)?;
        if let Some(basis) = (q.askers.iter()).find_map(|a| self.asker_denied(&rules, a)) {
            return Ok(Verdict::Final(Decision {
                allowed: false,
                basis,
                asked: vec![],
            }));
        }
        let mut ask: Option<ToAsk> = None;
        let mut asking = BTreeSet::new();
        let mut allow = None;
        // 往网站提交的：用户在开关里选了“允许”的那几条；选过、这一次却要问的，为什么
        let mut opened: Vec<(&PermissionItem, Basis)> = vec![];
        let mut why = ASKS;
        let by = q.by();
        let command = q.workdir.as_deref().filter(|_| q.capability == "cmd.run");
        for rule in rules {
            let matched = self.matches(&rule, q, &by);
            if matched.is_none() {
                // 管文件的规则，对能碰到那些文件的命令也有效
                let reach = command.and_then(|w| self.reach(&rule, &q.app_id, w));
                match (&rule.spec.outcome, reach) {
                    // 工作目录里面的位置在沙箱里藏起来，不许写的在写回时去掉；
                    // 整个工作目录都不许读，就没法执行了
                    (Outcome::Deny, Some(r)) if r.read && r.all => {
                        let mut b = basis(&rule, None);
                        b.text += "（不许读工作目录；命令绕不开它，所以不能执行）";
                        return Ok(Verdict::Final(Decision {
                            allowed: false,
                            basis: b,
                            asked: vec![],
                        }));
                    }
                    (Outcome::Ask { .. }, Some(_)) => {}
                    _ => continue,
                }
            }
            match &rule.spec.outcome {
                Outcome::Deny => {
                    return Ok(Verdict::Final(Decision {
                        allowed: false,
                        basis: basis(&rule, matched.flatten()),
                        asked: vec![],
                    }));
                }
                Outcome::Ask { capability } => {
                    asking.insert(rule.id);
                    let stricter = (ask.as_ref())
                        .is_none_or(|a| a.capability != ASK_USER && capability == ASK_USER);
                    if stricter {
                        let mut b = basis(&rule, matched.flatten());
                        if matched.is_none() {
                            b.text += "（管的是文件，这条命令可能会碰到）";
                        }
                        ask = Some(ToAsk {
                            capability: capability.clone(),
                            basis: b,
                            note: rule.spec.note.clone(),
                            rules: BTreeSet::new(),
                        });
                    }
                }
                Outcome::Allow => match matched.flatten() {
                    Some(i) => match rule.why_ask(i, self.now, q.tapped, &by) {
                        None => opened.push((&i.of, basis(&rule, Some(i)))),
                        // 专为这一串选过的，原因更说得清
                        Some(FOR_OTHERS) if why != ASKS => {}
                        Some(w) => why = w,
                    },
                    None => {
                        allow.get_or_insert(basis(&rule, None));
                    }
                },
            }
        }
        if q.capability == capability::SEND {
            return Ok(self.check_send(q, base, ask, asking, opened, why));
        }
        Ok(match (ask, allow) {
            (Some(a), _) => Verdict::Ask(ToAsk { rules: asking, ..a }),
            (None, None) if q.ask_by_default => Verdict::Ask(ToAsk {
                capability: ASK_USER.into(),
                basis: Basis {
                    kind: BasisKind::Default,
                    rule_id: None,
                    text: "默认规则：执行命令要询问用户".into(),
                    detail: None,
                },
                note: String::new(),
                rules: asking,
            }),
            (None, Some(basis)) if q.ask_by_default => Verdict::Final(Decision {
                allowed: true,
                basis,
                asked: vec![],
            }),
            _ => Verdict::Final(base),
        })
    }

    /// 往网站提交：只有用户自己能同意。他在开关里选了“允许”的才不问；
    /// 一般的“允许”规则、模型的同意都不算。更严的规则照样有效。
    fn check_send(
        &self,
        q: &DecideRequest,
        base: Decision,
        ask: Option<ToAsk>,
        rules: BTreeSet<i64>,
        opened: Vec<(&PermissionItem, Basis)>,
        why: &str,
    ) -> Verdict {
        let again = crate::sends::again(&q.preview.data).is_some();
        let touched: Vec<_> = (self.touched(q).into_iter())
            .filter(|i| i.of.permission == capability::SEND)
            .collect();
        let open = !touched.is_empty()
            && (touched.iter()).all(|i| opened.iter().any(|(of, _)| **of == i.of));
        match ask {
            Some(a) if a.capability == ASK_USER || open && !again => {
                Verdict::Ask(ToAsk { rules, ..a })
            }
            None if open && !again => Verdict::Final(Decision {
                basis: (opened.into_iter().next()).map_or(base.basis, |(_, b)| b),
                allowed: true,
                asked: vec![],
            }),
            _ => Verdict::Ask(ToAsk {
                rules,
                ..ToAsk::user(match again {
                    true => "以前提交过一次，不知道有没有成功，再提交要先问你",
                    false => why,
                })
            }),
        }
    }

    /// 规则里的一个目录：解析符号链接前后的位置都算，免得换一个链接就管不到。
    fn places(&self, folder: &str) -> [PathBuf; 2] {
        [
            expand_home(folder, self.home),
            resolve_scope(folder, self.home),
        ]
    }

    /// 文件规则（`fs.*`）和一个工作目录的关系。命令启动后读写文件不再经过 broker，
    /// 所以这些规则要在命令之前、写回时另外执行。
    fn reach(&self, rule: &Rule, app: &str, workdir: &Path) -> Option<Reach> {
        // 权限开关只管应用，agent 没有
        if rule.switch.is_some() {
            return None;
        }
        let r = &rule.spec;
        let any = |list: &[&str]| list.iter().any(|c| capability_matches(r, c));
        let (read, write) = (any(READS), any(WRITES));
        // 只写了域名、限定了具体命令的规则和文件无关。管 cmd.run 的规则如果写了子目录，
        // 也算不让命令碰那里
        let only_command = r.capability.as_deref() == Some("cmd.run") && !r.folders.is_empty();
        if r.app.as_ref().is_some_and(|a| a != app)
            || !(read || write || only_command)
            || !r.commands.is_empty()
            || r.folders.is_empty() && !r.domains.is_empty()
        {
            return None;
        }
        let places: Vec<PathBuf> = r.folders.iter().flat_map(|f| self.places(f)).collect();
        let all = r.folders.is_empty() || places.iter().any(|p| workdir.starts_with(p));
        let inside: Vec<PathBuf> = places
            .into_iter()
            .filter(|p| p.starts_with(workdir) && p != workdir)
            .collect();
        (all && !only_command || !inside.is_empty()).then_some(Reach {
            read: read || only_command,
            all: all && !only_command,
            inside,
        })
    }

    /// 拒绝规则对工作目录里的命令意味着什么。
    pub fn denials(&self, app: &str, workdir: &Path) -> DbResult<Denials> {
        let rules = list_rules(self.store)?;
        Ok(Denials(
            rules
                .iter()
                .filter(|r| r.spec.outcome == Outcome::Deny)
                .filter_map(|r| Some((r.id, self.reach(r, app, workdir)?)))
                .collect(),
        ))
    }
}

const READS: &[&str] = &[
    capability::FILE_CONTENT,
    capability::RAW_CONTENT,
    capability::IMAGE_CONTENT,
    capability::CHECKSUM,
    "fs.list",
];
const WRITES: &[&str] = &[
    "fs.write",
    "fs.edit",
    "fs.move",
    capability::COPY,
    capability::TRASH,
    "fs.create",
    "fs.append",
    "fs.replace",
];

struct Reach {
    /// 管读；否则只管写
    read: bool,
    /// 包括整个工作目录
    all: bool,
    /// 工作目录里面的位置
    inside: Vec<PathBuf>,
}

/// 拒绝规则管到一个工作目录的部分：规则编号和范围。
pub struct Denials(Vec<(i64, Reach)>);

impl Denials {
    /// 命令的沙箱里要看不到的位置。
    pub fn hidden(&self, workdir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .0
            .iter()
            .filter(|(_, r)| r.read)
            .flat_map(|(_, r)| r.inside.iter().cloned())
            .filter(|p| p.starts_with(workdir))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// 不能把改动写到这里的原因。
    pub fn write(&self, path: &Path) -> Option<String> {
        let (id, _) = self
            .0
            .iter()
            .find(|(_, r)| r.all || r.inside.iter().any(|p| path.starts_with(p)))?;
        Some(format!("规则 {id} 不允许"))
    }
}

fn capability_matches(r: &RuleSpec, name: &str) -> bool {
    r.capability.as_deref().is_none_or(|c| rule_covers(c, name))
}

/// 规则里写的能力管不管 `name`。
pub(crate) fn rule_covers(c: &str, name: &str) -> bool {
    covers(c, name)
        // 不许读内容的地方，换一种读法、复制出去也不许
        || (capability::OTHER_READS.contains(&name) || name == capability::COPY)
            && covers(c, capability::FILE_CONTENT)
        || name == capability::MAIL_ATTACHMENT && covers(c, capability::MAIL_READ)
}

/// 规则里写的能力（可以是 "fs.*"）包不包括 `name`。
pub fn covers(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern == name,
    }
}
