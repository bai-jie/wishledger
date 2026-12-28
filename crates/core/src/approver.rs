//! 审批者 `approval/main`：先查权限，再查用户的规则。
//!
//! 这里只查规则，不等待。结果是“询问”时由 asking.rs 请求指定的能力，再得出决定；
//! 它在请求方自己的线程里等，不持有任何锁，等待的时间不计入运行时限。

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    builtin::fs::{chosen_place, moved_to, resolve_scope},
    capability::{self, ScopeKind},
    ledger::{DbResult, Store},
    manifest::{Permissions, SECRET, Scope, expand_home, valid_domain, valid_folder},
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
    /// 用户交给 agent 的任务
    #[serde(default)]
    pub task: Option<String>,
    /// 没有别的规则匹配时，默认询问用户
    #[serde(default)]
    pub ask_by_default: bool,
    /// 由 agent 发出时：工作目录
    #[serde(default)]
    pub workdir: Option<PathBuf>,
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
                detail: None,
            },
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
            (Scope::Events(e), Resource::Event(t)) => e.contains(t),
            (Scope::Secrets(s), Resource::Secret(id)) => s.contains(id),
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
        // 密钥另有一项权限，和能力自己的范围分开核对
        let (secrets, resources): (Vec<_>, Vec<_>) =
            (q.preview.resources.iter()).partition(|r| matches!(r, Resource::Secret(_)));
        let secret_scope = q.permissions.get(SECRET);
        if let Some(Resource::Secret(id)) =
            (secrets.iter()).find(|r| secret_scope.is_none_or(|s| !self.in_scope(s, &[], r)))
        {
            return deny("设置里没有选这个密钥".into()).detail(id);
        }
        let Some(scope) = q.permissions.get(key) else {
            return deny(format!("清单里没有 {key} 权限"));
        };
        if *scope == Scope::On && matches!(kind, ScopeKind::Switch | ScopeKind::OwnData) {
            return allow(format!("清单的 {key} 权限"));
        }
        let chosen: Vec<String> = (q.permissions.iter())
            .filter(|(k, _)| capability::file_content(k).is_some())
            .flat_map(|(_, s)| match s {
                Scope::Folders(f) => f.as_slice(),
                _ => &[],
            })
            .cloned()
            .collect();
        let moved = |p: &str| match scope {
            Scope::Folders(f) => (f.iter().filter(|f| chosen.contains(f))).find_map(|f| {
                let now = moved_to(f, self.home).filter(|now| Path::new(p).starts_with(now))?;
                Some(moved_detail(f, &now.display().to_string()))
            }),
            _ => None,
        };
        // 需要范围的能力：资源必须填了，而且全部在范围内
        match resources.iter().find(|r| !self.in_scope(scope, &chosen, r)) {
            Some(Resource::Path(p)) if let Some(why) = moved(p) => deny(MOVED.into()).detail(&why),
            Some(
                Resource::Path(r) | Resource::Domain(r) | Resource::Event(r) | Resource::Secret(r),
            ) => deny(format!("超出清单的 {key} 权限")).detail(r),
            None if resources.is_empty() => deny("不清楚涉及什么资源".into()),
            None => allow(format!("清单的 {key} 权限")),
        }
    }

    fn rule_matches(&self, r: &RuleSpec, q: &DecideRequest) -> bool {
        let one = |res: &Resource| match res {
            // 允许过一条命令，不等于在 agent 自己建的子目录里也允许
            Resource::Path(p) if r.outcome == Outcome::Allow && !r.commands.is_empty() => r
                .folders
                .iter()
                .any(|f| resolve_scope(f, self.home) == Path::new(p)),
            Resource::Path(p) => self.in_folders(&r.folders, p),
            Resource::Domain(d) => r.domains.iter().any(|s| domain_matches(s, d)),
            Resource::Event(_) | Resource::Secret(_) => false,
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
        let basis = |rule: &Rule| Basis {
            kind: BasisKind::Rule,
            rule_id: Some(rule.id),
            text: format!("规则 {} {}", rule.id, rule.spec.note)
                .trim_end()
                .into(),
            detail: None,
        };
        let mut ask: Option<Verdict> = None;
        let mut allow = None;
        let command = q.workdir.as_deref().filter(|_| q.capability == "cmd.run");
        for rule in list_rules(self.store)? {
            if !self.rule_matches(&rule.spec, q) {
                // 管文件的规则，对能碰到那些文件的命令也有效
                let reach = command.and_then(|w| self.reach(&rule.spec, &q.app_id, w));
                match (&rule.spec.outcome, reach) {
                    // 工作目录里面的位置在沙箱里藏起来，不许写的在写回时去掉；
                    // 整个工作目录都不许读，就没法执行了
                    (Outcome::Deny, Some(r)) if r.read && r.all => {
                        let mut b = basis(&rule);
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
                        let mut b = basis(&rule);
                        if command.is_some() && !self.rule_matches(&rule.spec, q) {
                            b.text += "（管的是文件，这条命令可能会碰到）";
                        }
                        ask = Some(Verdict::Ask {
                            capability: capability.clone(),
                            basis: b,
                            note: rule.spec.note.clone(),
                        });
                    }
                }
                Outcome::Allow => {
                    allow.get_or_insert(basis(&rule));
                }
            }
        }
        Ok(match (ask, allow) {
            (Some(a), _) => a,
            (None, None) if q.ask_by_default => Verdict::Ask {
                capability: ASK_USER.into(),
                basis: Basis {
                    kind: BasisKind::Default,
                    rule_id: None,
                    text: "默认规则：执行命令要询问用户".into(),
                    detail: None,
                },
                note: String::new(),
            },
            (None, Some(basis)) if q.ask_by_default => Verdict::Final(Decision {
                allowed: true,
                basis,
                asked: vec![],
            }),
            _ => Verdict::Final(base),
        })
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
    fn reach(&self, r: &RuleSpec, app: &str, workdir: &Path) -> Option<Reach> {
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
                .filter_map(|r| Some((r.id, self.reach(&r.spec, app, workdir)?)))
                .collect(),
        ))
    }
}

const READS: &[&str] = &[capability::FILE_CONTENT, capability::RAW_CONTENT, "fs.list"];
const WRITES: &[&str] = &["fs.write", "fs.edit", "fs.move"];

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
    r.capability.as_deref().is_none_or(|c| {
        covers(c, name)
            // 不许读内容的地方，换一种读法也不许
            || name == capability::RAW_CONTENT && covers(c, capability::FILE_CONTENT)
    })
}

/// 规则里写的能力（可以是 "fs.*"）包不包括 `name`。
pub fn covers(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern == name,
    }
}
