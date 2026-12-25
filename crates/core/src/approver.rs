//! 审批者 `approval/main`：先查权限，再查用户的规则。
//!
//! 这里只查规则，不等待。结果是“询问”时由 asking.rs 请求指定的能力，再得出决定；
//! 它在请求方自己的线程里等，不持有任何锁，等待的时间不计入运行时限。

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    builtin::fs::resolve_scope,
    capability::{self, ScopeKind},
    ledger::{DbResult, Store},
    manifest::{Permissions, Scope, valid_domain, valid_folder},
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
    /// 说明。询问 LLM 时会作为用户的判断标准交给它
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
}

impl RuleSpec {
    /// 添加之前要让用户知道的后果。
    pub fn notice(&self) -> Option<String> {
        matches!(&self.outcome, Outcome::Ask { capability } if capability == ASK_LLM).then(|| {
            "匹配的请求（包括文件路径和网址）会交给外部命令里的 LLM，默认的 claude 会发到云端；\
             它可能判断错，拿不准或出错时改为询问你"
                .into()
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
            let wildcard = c
                .strip_suffix(".*")
                .is_some_and(|p| !p.is_empty() && !p.contains('*'));
            if c.is_empty() || (builtin && !known(c) && !wildcard) || (c.contains('*') && !wildcard)
            {
                return Err(format!("不认识的能力 {c:?}"));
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
    /// 用户直接下的命令（撤销）
    UserCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Basis {
    pub kind: BasisKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<i64>,
    pub text: String,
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

/// 询问过谁、对方的答复。LLM 的理由是解读，不是事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Asked {
    pub capability: String,
    pub answer: Answer,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// 只有 LLM 有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// 查规则的结果。
pub enum Verdict {
    Final(Decision),
    Ask {
        /// 先问谁
        capability: String,
        basis: Basis,
        /// 规则里用户写的说明
        note: String,
    },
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
            },
            asked: vec![],
        }
    }
}

pub struct Approver<'a> {
    pub store: &'a Store,
    pub home: &'a Path,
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
    store.tx(|tx| {
        tx.prepare_cached("SELECT id, body FROM rules ORDER BY id")?
            .query_map([], |r| {
                let body: String = r.get(1)?;
                let spec = serde_json::from_str(&body).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;
                Ok(Rule {
                    id: r.get(0)?,
                    spec,
                })
            })?
            .collect()
    })
}

impl Approver<'_> {
    fn in_folders(&self, folders: &[String], path: &str) -> bool {
        folders
            .iter()
            .any(|f| Path::new(path).starts_with(resolve_scope(f, self.home)))
    }

    fn in_scope(&self, scope: &Scope, r: &Resource) -> bool {
        match (scope, r) {
            (Scope::Folders(f), Resource::Path(p)) => self.in_folders(f, p),
            (Scope::Domains(d), Resource::Domain(h)) => d.iter().any(|s| domain_matches(s, h)),
            (Scope::Events(e), Resource::Event(t)) => e.contains(t),
            _ => false,
        }
    }

    fn check_permission(&self, q: &DecideRequest) -> Decision {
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
        let Some(scope) = q.permissions.get(key) else {
            return deny(format!("清单里没有 {key} 权限"));
        };
        if *scope == Scope::On && matches!(kind, ScopeKind::Switch | ScopeKind::OwnData) {
            return allow(format!("清单的 {key} 权限"));
        }
        // 需要范围的能力：资源必须填了，而且全部在范围内
        match q
            .preview
            .resources
            .iter()
            .find(|r| !self.in_scope(scope, r))
        {
            Some(Resource::Path(r) | Resource::Domain(r) | Resource::Event(r)) => {
                deny(format!("{r} 超出清单的 {key} 权限"))
            }
            None if q.preview.resources.is_empty() => deny("不清楚涉及什么资源".into()),
            None => allow(format!("清单的 {key} 权限")),
        }
    }

    fn rule_matches(&self, r: &RuleSpec, q: &DecideRequest) -> bool {
        let one = |res: &Resource| match res {
            Resource::Path(p) => self.in_folders(&r.folders, p),
            Resource::Domain(d) => r.domains.iter().any(|s| domain_matches(s, d)),
            Resource::Event(_) => false,
        };
        let resources = &q.preview.resources;
        let scoped = !(r.folders.is_empty() && r.domains.is_empty());
        capability_matches(r, &q.capability)
            && r.app.as_ref().is_none_or(|a| *a == q.app_id)
            && match r.outcome {
                _ if !scoped => true,
                // 收紧的规则：碰到一处就算；放行的规则：全部在范围内才算
                Outcome::Allow => !resources.is_empty() && resources.iter().all(one),
                _ => resources.iter().any(one),
            }
    }

    /// 先看权限，再看用户的规则：拒绝 > 询问用户 > 询问 LLM > 允许。
    /// 允许规则不能扩大清单的权限。
    pub fn check(&self, q: &DecideRequest) -> DbResult<Verdict> {
        let base = self.check_permission(q);
        if !base.allowed {
            return Ok(Verdict::Final(base));
        }
        let basis = |rule: &Rule| Basis {
            kind: BasisKind::Rule,
            rule_id: Some(rule.id),
            text: format!("规则 {} {}", rule.id, rule.spec.note)
                .trim_end()
                .into(),
        };
        let mut ask: Option<Verdict> = None;
        for rule in list_rules(self.store)? {
            if !self.rule_matches(&rule.spec, q) {
                continue;
            }
            match &rule.spec.outcome {
                Outcome::Deny => {
                    return Ok(Verdict::Final(Decision {
                        allowed: false,
                        basis: basis(&rule),
                        asked: vec![],
                    }));
                }
                Outcome::Ask { capability } => {
                    let stricter = match &ask {
                        None => true,
                        Some(Verdict::Ask { capability: c, .. }) => {
                            c != ASK_USER && capability == ASK_USER
                        }
                        _ => false,
                    };
                    if stricter {
                        ask = Some(Verdict::Ask {
                            capability: capability.clone(),
                            basis: basis(&rule),
                            note: rule.spec.note.clone(),
                        });
                    }
                }
                Outcome::Allow => {}
            }
        }
        Ok(ask.unwrap_or(Verdict::Final(base)))
    }
}

fn capability_matches(r: &RuleSpec, name: &str) -> bool {
    r.capability.as_deref().is_none_or(|c| covers(c, name))
}

/// 规则里写的能力（可以是 "fs.*"）包不包括 `name`。
pub fn covers(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern == name,
    }
}
