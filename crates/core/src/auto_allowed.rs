//! “自动同意”：现在哪些情况不问用户就会做。
//!
//! 每一条都是照它的样子编一个请求，交给审批者（`Approver::check`）查出来的，和真的请求走同一段判断，
//! 不另写一套。什么时候同意的、最近用过没有，从账本里查；查不到就是不知道。
//! 新加一种会自动允许的办法，要在这里列出来，也在 `tests/auto_allowed.rs` 里加上。

use std::{collections::BTreeMap, path::Path};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    agent::{self, AGENT},
    approver::{
        ASK_LLM, ASK_USER, Asked, AskedBy, Basis, Choice, DecideRequest, Outcome, Requester, Rule,
        RuleSpec, Verdict, add_rule, covers, list_rules, rules_in,
    },
    builtin::fs::resolve_scope,
    capability::{self, ScopeKind},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, LoadedApp},
    devices::OnDevice,
    ledger::{DbResult, Record, activations, agreed_commands, app_id},
    llm::LlmUse,
    manifest::{ItemNow, PermissionItem, Permissions, SECRET, Scope, ScopeItem},
    optional::{OptionalChoice, OptionalNow},
    ports,
    secrets::site_shown,
    switches::{AutoSends, PermissionEntry, switch_of},
    types::{Preview, Resource},
};

/// 数用过几次时，最多往回看多少个决定。
const MOST: usize = 20_000;
/// 查什么时候同意的，最多往回看多少条命令。
const COMMANDS: usize = 2_000;
const DAY: i64 = 86_400_000;
/// 批准命令时选“以后都允许”，加的规则写的说明；`approvals.js` 里是同一句。
pub const FROM_APPROVAL: &str = "批准时选了以后都允许";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AutoAllowed {
    /// 用户选了以后都允许的“往网站提交”
    pub sends: Vec<AutoItem>,
    /// agent：能直接执行的命令，和在工作目录里读写文件
    pub agent: Vec<AutoItem>,
    /// 别的设备能连到这台、这里的局域网的哪些端口
    pub ports: Vec<AutoItem>,
    /// 用户交给模型决定的
    pub model: Vec<AutoItem>,
    /// 由谁来决定：模型服务的网站，或外部命令
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decider: Option<String>,
    /// 只管一次运行，那次还在进行
    pub running: Vec<AutoItem>,
    pub apps: Vec<AutoApp>,
}

/// 一个启用着的应用，不问就会做的几条权限。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AutoApp {
    pub app: String,
    pub name: String,
    pub items: Vec<AutoItem>,
    /// 另有几条用户收紧了
    pub tightened: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AutoItem {
    pub what: AutoWhat,
    pub really: Really,
    /// 不会直接做时，为什么
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// 其中一部分管得更严
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partly: Vec<String>,
    /// 什么时候同意的（毫秒时间戳）；账本里查不到就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    pub how: AgreedHow,
    pub used: Used,
    /// 不能单独收回的原因；没有就可以
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutoWhat {
    /// 用户的规则。“允许”的收回就是删掉，“先问模型”的改成先问用户（`AskInstead`）：删掉反而更松
    Rule { rule: Rule },
    /// agent 在工作目录里读写文件；`dirs` 是正在进行的会话的
    Files { dirs: Vec<String> },
    /// 一次 agent 会话，启动时说了执行命令不用问
    Commands { run: i64, dir: String, task: String },
    /// 这次运行里都允许，用 `EndWholeRun` 收回
    WholeRun {
        request: i64,
        run: i64,
        app: String,
        name: String,
        /// 是哪一条
        about: String,
        /// 往网站提交的：还能自动提交几次，用完再问
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left: Option<u32>,
    },
    /// 一个应用往一个网站提交，用 `SetPermission` 改回每次都问
    Send {
        app: String,
        name: String,
        of: PermissionItem,
        key: String,
        site: String,
        auto: AutoSends,
        /// 能提交到哪里、提交什么
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        can_send: Vec<String>,
        /// 只管由它们请求出来的，从最先引起的排起，用 `SetThrough` 收回；没有就是它自己要提交的
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        by: Vec<Requester>,
        /// 它们的名称
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        who: Vec<String>,
    },
    /// 一台设备能连到的一个端口，用 `RevokePort` 收回
    Port {
        id: String,
        name: String,
        /// 连到哪里
        to: String,
        device: OnDevice,
        /// 现在有几条连接
        connections: usize,
    },
    /// 应用的一条权限，用 `SetPermission` 收紧
    Permission {
        of: PermissionItem,
        key: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        choices: Vec<Choice>,
        /// 用到时给的：是哪一组，只在用户操作时有效，用 `SetOptional` 收回
        #[serde(default, skip_serializing_if = "Option::is_none")]
        optional: Option<OptionalNow>,
    },
}

/// 现在来一个这样的请求，会怎样。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Really {
    /// 直接做
    Auto,
    /// 由模型决定，它拿不准才问用户
    Model,
    /// 其实还会问用户：别的规则更严
    Ask,
    /// 其实不会做
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgreedHow {
    /// 启用应用时，看过权限同意的
    Enabling,
    /// 在权限里改回“允许”的
    Permission,
    /// 自己加的规则
    Rule,
    /// 批准一个请求时选的
    Approving,
    /// 启动 agent 时选的
    Starting,
    /// 写在端口转发的单子上的
    Listed,
}

/// 没有问用户就做了的。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Used {
    /// 最近一次（毫秒时间戳）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<i64>,
    /// 24 小时内几次
    pub day: u32,
    /// 记录太多，没有往回看完：实际可能更多、更早用过
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// 几个这样的请求一起的结果：有一个直接做就算直接做，别的写在 `partly` 里。
struct Judged {
    really: Really,
    why: Option<String>,
    partly: Vec<String>,
}

fn judge(v: Verdict) -> (Really, Option<String>) {
    let say = |head: &str, b: &Basis| Some(format!("{head}：{}", b.shown()));
    match v {
        Verdict::Final(d) if d.allowed => (Really::Auto, None),
        Verdict::Final(d) => (Really::Deny, say("其实不会做", &d.basis)),
        Verdict::Ask(a) if a.capability == ASK_LLM => (Really::Model, say("先问模型", &a.basis)),
        Verdict::Ask(a) => (Really::Ask, say("其实还会问你", &a.basis)),
    }
}

/// 照一个应用（或 agent）现在的样子编一个请求。
pub(crate) fn probe(
    a: &LoadedApp,
    capability: &str,
    args: Value,
    resources: Vec<Resource>,
) -> DecideRequest {
    DecideRequest {
        request_id: 0,
        app_id: a.id().into(),
        app_version: a.config.version,
        actor_id: a.actor_id(),
        capability: capability.into(),
        args,
        preview: Preview::ok("", "", Value::Null).resources(resources),
        permissions: a.permissions.clone(),
        task: None,
        ask_by_default: false,
        workdir: None,
        items: a.manifest.items(&a.config.settings),
        askers: vec![],
        contract: None,
        agreed: None,
        handed: None,
        tapped: false,
        live: true,
        once: Default::default(),
        raw_files: Default::default(),
    }
}

/// agent 在 `dir` 里的一个请求。`free`：启动时说了命令不用问。
fn agent_probe(dir: &Path, capability: &str, command: &str, free: bool) -> DecideRequest {
    let at = dir.to_string_lossy().into_owned();
    let app = agent::app(&at);
    let args = match capability {
        "cmd.run" => json!({"command": command}),
        _ => Value::Null,
    };
    DecideRequest {
        ask_by_default: capability == "cmd.run" && !free,
        workdir: Some(dir.into()),
        ..probe(&app, capability, args, vec![Resource::Path(at)])
    }
}

/// 一个范围里的一处。只管一部分的规则不该算上，所以通配的域名用一个不会有人写的。
fn place_in(s: &Scope, home: &Path) -> Vec<Resource> {
    match s {
        Scope::Folders(f) => (f.iter())
            .map(|f| Resource::Path(resolve_scope(f, home).to_string_lossy().into_owned()))
            .collect(),
        Scope::Domains(d) => (d.iter())
            .map(|d| match d.contains('@') {
                true => Resource::Address(d.clone()),
                false => Resource::Domain(d.replace('*', "wishledger-any")),
            })
            .collect(),
        Scope::Events(e) => e.iter().cloned().map(Resource::Event).collect(),
        Scope::Ports(p) => p.iter().cloned().map(Resource::Port).collect(),
        Scope::Secrets(s) => s.iter().cloned().map(Resource::Secret).collect(),
        Scope::Mailboxes(m) => m.iter().cloned().map(Resource::Mailbox).collect(),
        Scope::Picked(_) => vec![Resource::Picked("任何文件".into())],
        Scope::On => vec![],
    }
}

/// 账本里的一个决定，和它答的请求。
struct Seen<'a> {
    run: i64,
    decision: &'a Value,
    request: &'a Value,
    resources: Vec<Resource>,
}

impl Seen<'_> {
    fn app(&self) -> &str {
        self.request["app_id"].as_str().unwrap_or_default()
    }

    fn capability(&self) -> &str {
        self.request["capability"].as_str().unwrap_or_default()
    }

    fn by_rule(&self, id: i64) -> bool {
        self.decision["basis"]["rule_id"] == id
    }

    /// 是别的应用请求它提交、用户允许了以后都这样的。
    fn through(&self) -> bool {
        self.decision["basis"]["kind"] == "through"
    }
}

type Matches<'a> = Box<dyn Fn(&Seen) -> bool + 'a>;

/// 要数的，和数到的。
#[derive(Default)]
struct Tallies<'a>(Vec<(Matches<'a>, Used)>);

impl<'a> Tallies<'a> {
    fn add(&mut self, f: impl Fn(&Seen) -> bool + 'a) -> usize {
        self.0.push((Box::new(f), Used::default()));
        self.0.len() - 1
    }
}

/// 用户同意过什么，从账本里查出来的。新的在前。
struct Agreed {
    commands: Vec<Record>,
}

impl Core {
    fn agreements(&self) -> DbResult<Agreed> {
        let filter = format!(
            "{} AND EXISTS(SELECT 1 FROM records x WHERE x.parent_id = records.id \
             AND x.type = 'command_result' AND json_extract(x.body, '$.status') = 'succeeded') \
             ORDER BY id DESC LIMIT {COMMANDS}",
            agreed_commands("records")
        );
        Ok(Agreed {
            commands: self.store.records(&filter, [])?,
        })
    }

    fn rule_since(&self, all: &Agreed, rule: &RuleSpec) -> Option<i64> {
        let same = |r: &&Record| {
            let made = r.body["command"] == "add_rule";
            made && (self.store.resolve(r, "/rule").ok())
                .and_then(|v| serde_json::from_value::<RuleSpec>(v).ok())
                .is_some_and(|x| x == *rule)
        };
        all.commands.iter().find(same).map(|r| r.time)
    }

    /// 正在用的这一版，是哪一次同意的。
    fn enabled_since(&self, all: &Agreed, app: &str) -> DbResult<Option<(i64, i64)>> {
        let filter = format!(
            "{} = ?1 AND {} ORDER BY id DESC LIMIT 1",
            app_id("records"),
            activations("records")
        );
        let Some(start) = self.store.records(&filter, [app])?.pop() else {
            return Ok(None);
        };
        if start.body["kind"] == "enable" {
            return Ok(Some((start.id, start.time)));
        }
        // 确认的是现在这一版：在换上它之前最近的一次
        let confirm = all.commands.iter().find(|r| {
            r.id < start.id && r.body["command"] == "confirm_permissions" && r.body["app"] == app
        });
        Ok(confirm.map(|r| (r.id, r.time)))
    }

    fn count(&self, t: &mut Tallies) -> DbResult<()> {
        let since = self.steady_now()? - DAY;
        // 先只取编号，免得一次读进来太多
        let mut before = i64::MAX;
        let mut left = MOST;
        while left > 0 && !t.0.is_empty() {
            let rows: Vec<(i64, i64, i64, String, String)> = self.store.tx(|tx| {
                tx.prepare_cached(
                    "SELECT d.id, d.time, d.run_id, d.body, r.body FROM records d \
                     JOIN records r ON r.id = d.request_id \
                     WHERE d.type = 'decision' AND d.id < ?1 ORDER BY d.id DESC LIMIT 1000",
                )?
                .query_map([before], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect()
            })?;
            let Some(last) = rows.last() else {
                return Ok(());
            };
            before = last.0;
            left = left.saturating_sub(rows.len());
            for (_, time, run, decision, request) in &rows {
                let parse = |s: &str| serde_json::from_str::<Value>(s).unwrap_or_default();
                let (decision, request) = (parse(decision), parse(request));
                let asked: Vec<Asked> =
                    serde_json::from_value(decision["asked"].clone()).unwrap_or_default();
                if decision["allowed"] != true
                    || request["preview"] == true
                    || asked.iter().any(|a| a.capability == ASK_USER)
                {
                    continue;
                }
                let seen = Seen {
                    run: *run,
                    resources: serde_json::from_value(decision["resources"].clone())
                        .unwrap_or_default(),
                    decision: &decision,
                    request: &request,
                };
                for (matches, used) in &mut t.0 {
                    if matches(&seen) {
                        used.last.get_or_insert(*time);
                        used.day += u32::from(*time > since);
                    }
                }
            }
            if before_all(&rows, since) && t.0.iter().all(|(_, u)| u.last.is_some()) {
                return Ok(());
            }
        }
        for (_, u) in &mut t.0 {
            u.partial = true;
        }
        Ok(())
    }

    fn judge_all(&self, all: Vec<DecideRequest>) -> DbResult<Option<Judged>> {
        let mut out = vec![];
        for q in all {
            out.push(judge(self.approver().check(&q)?));
        }
        out.sort_by_key(|(r, _)| *r);
        let mut out = out.into_iter();
        let Some((really, why)) = out.next() else {
            return Ok(None);
        };
        let mut partly: Vec<String> = vec![];
        for (r, why) in out {
            if let Some(why) = why.filter(|w| r != really && !partly.contains(w)) {
                partly.push(why);
            }
        }
        Ok(Some(Judged {
            really,
            why,
            partly,
        }))
    }

    /// 应用的一条权限，编出来的请求。没有填范围的没有。
    /// 用到时给的、当场选的，照用户正在操作时看。
    fn item_probes(&self, a: &LoadedApp, i: &ItemNow) -> DbResult<Vec<DecideRequest>> {
        let mut all = self.bare_probes(a, i);
        if i.group.is_some() {
            let items = self.items_of(a)?;
            for q in &mut all {
                q.tapped = i.later();
                q.items = items.clone();
            }
        }
        if let Some(Scope::Picked(_)) = i.scope {
            all.iter_mut().for_each(|q| q.tapped = true);
        }
        Ok(all)
    }

    fn bare_probes(&self, a: &LoadedApp, i: &ItemNow) -> Vec<DecideRequest> {
        let Some(scope) = &i.scope else {
            return vec![];
        };
        let home = self.home();
        let of = &i.of.permission;
        if of == SECRET {
            // 密钥总是跟着一个请求用的：那个请求能去哪里，就编成去哪里
            return (capability::for_apps().filter(|c| c.scope == ScopeKind::Domains))
                .filter_map(|c| {
                    let to = place_in(a.permissions.get(c.permission)?, home);
                    let all = place_in(scope, home).into_iter().chain(to).collect();
                    Some(probe(a, c.name, Value::Null, all))
                })
                .collect();
        }
        let (mut args, mut resources) = (Value::Null, place_in(scope, home));
        if let (capability::LLM, Some(ScopeItem::Literal(what))) = (of.as_str(), &i.of.item) {
            args = json!({"use": what});
            let to = self.model_for_app(a.id(), what).ok().flatten();
            resources = vec![Resource::Domain(to.map(|m| m.site()).unwrap_or_default())];
        }
        let mut names: Vec<&str> = (capability::for_apps())
            .filter(|c| c.permission == *of)
            .map(|c| c.name)
            .collect();
        // 别的应用实现的能力
        if names.is_empty() {
            names.push(of);
        }
        (names.into_iter())
            .map(|c| probe(a, c, args.clone(), resources.clone()))
            .collect()
    }

    /// 照一条规则写的范围编请求。只在工作目录里管用的那些，工作目录就是规则写的文件夹。
    fn rule_probes(&self, r: &RuleSpec) -> Vec<DecideRequest> {
        let home = self.home();
        let hits = |name: &str| r.capability.as_deref().is_none_or(|c| covers(c, name));
        let folders: Vec<_> = match r.folders.is_empty() {
            true => vec![home.join("wishledger-any")],
            false => r.folders.iter().map(|f| resolve_scope(f, home)).collect(),
        };
        let mut out = vec![];
        if r.app.as_deref().is_none_or(|a| a == AGENT) {
            for c in agent::CAPABILITIES.iter().filter(|c| hits(c)) {
                for dir in &folders {
                    let any = ["任何命令".to_string()];
                    let commands = if *c == "cmd.run" && !r.commands.is_empty() {
                        &r.commands
                    } else {
                        &any[..]
                    };
                    out.extend(commands.iter().map(|x| agent_probe(dir, c, x, false)));
                }
            }
        }
        if r.app.as_deref() != Some(AGENT) && r.commands.is_empty() {
            let mut names: Vec<(&str, &str, ScopeKind)> = (capability::for_apps())
                .filter(|c| hits(c.name))
                .map(|c| (c.name, c.permission, c.scope))
                .collect();
            if let Some(c) = r.capability.as_deref().filter(|_| names.is_empty())
                && !agent::CAPABILITIES.contains(&c)
            {
                names.push((c, c, ScopeKind::Switch));
            }
            for (name, permission, kind) in names {
                let scope = match kind {
                    ScopeKind::Folders => Scope::Folders(
                        (folders.iter())
                            .map(|f| f.to_string_lossy().into_owned())
                            .collect(),
                    ),
                    ScopeKind::Domains if r.domains.is_empty() => {
                        Scope::Domains(vec!["wishledger-any".into()])
                    }
                    ScopeKind::Domains => Scope::Domains(r.domains.clone()),
                    ScopeKind::Events => Scope::Events(vec!["wishledger-any".into()]),
                    ScopeKind::Ports => Scope::Ports(vec![ports::ANY.into()]),
                    ScopeKind::Mailboxes => Scope::Mailboxes(vec!["wishledger-any".into()]),
                    _ => Scope::On,
                };
                let mut resources = place_in(&scope, home);
                // 问模型就是把内容发给模型服务的网站
                if permission == capability::LLM {
                    let d = r.domains.iter().map(|d| d.replace('*', "wishledger-any"));
                    resources = d.map(Resource::Domain).collect();
                }
                let permissions: Permissions = [(permission.to_string(), scope)].into();
                let mut a = agent::app("");
                a.manifest.id = r.app.clone().unwrap_or_default();
                a.permissions = permissions;
                out.push(probe(&a, name, Value::Null, resources));
            }
        }
        // 只有用户选过“允许”的提交才会轮到模型决定，所以照真的应用看
        if hits("net.send") && r.commands.is_empty() {
            for a in self.enabled_apps().unwrap_or_default() {
                let items = self.items_of(&a).unwrap_or_default();
                let sends = items.iter().filter(|i| i.of.permission == capability::SEND);
                out.extend(sends.flat_map(|i| self.item_probes(&a, i).unwrap_or_default()));
            }
        }
        // 没碰到这条规则的不算：它写了文件夹，而那种能力和文件夹无关
        out.retain(|q| self.approver().rule_matches(r, q));
        out.truncate(200);
        out
    }

    fn rule_item(&self, agreed: &Agreed, rule: &Rule) -> DbResult<Option<AutoItem>> {
        let probes = self.rule_probes(&rule.spec);
        // 应用不需要“允许”规则：同意过的权限本来就不问；agent 读写工作目录也是
        let ask_by_default = matches!(rule.spec.outcome, Outcome::Allow);
        let probes = (probes.into_iter())
            .filter(|q| !ask_by_default || q.ask_by_default)
            .collect();
        let Some(j) = self.judge_all(probes)? else {
            return Ok(None);
        };
        let from_approval = rule.spec.note == FROM_APPROVAL;
        Ok(Some(AutoItem {
            really: j.really,
            // 就是它自己要求先问模型的，不用再说一遍
            why: j.why.filter(|_| j.really != Really::Model),
            partly: j.partly,
            since: self.rule_since(agreed, &rule.spec),
            how: match from_approval {
                true => AgreedHow::Approving,
                false => AgreedHow::Rule,
            },
            used: Used::default(),
            fixed: None,
            what: AutoWhat::Rule { rule: rule.clone() },
        }))
    }

    fn files_item(&self) -> DbResult<Option<AutoItem>> {
        let going = self.sessions_now();
        let mut dirs: Vec<_> = going.iter().map(|s| s.workdir.clone()).collect();
        let shown: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        // 现在没有会话：照以前用过的工作目录看
        if dirs.is_empty() {
            dirs = self.agent_workdirs()?;
            dirs.truncate(50);
        }
        let probes = (dirs.iter())
            .flat_map(|d| {
                let files = agent::CAPABILITIES.iter().filter(|c| **c != "cmd.run");
                files.map(|c| agent_probe(d, c, "", false))
            })
            .collect();
        Ok(self.judge_all(probes)?.map(|j| AutoItem {
            what: AutoWhat::Files { dirs: shown },
            really: j.really,
            why: j.why,
            partly: j.partly,
            since: going.first().and_then(|s| self.time_of(s.run)),
            how: AgreedHow::Starting,
            used: Used::default(),
            fixed: Some(
                "每次启动 agent 时选工作目录，它在里面读写文件不逐个问，改动都有记录。\
                 想让它先问你，加一条规则"
                    .into(),
            ),
        }))
    }

    fn time_of(&self, record: i64) -> Option<i64> {
        let r = self.store.record(record).ok()?;
        r.map(|r| r.time)
    }

    fn app_items(&self, agreed: &Agreed, a: &LoadedApp) -> DbResult<(Vec<AutoItem>, usize)> {
        let (entries, groups) = match self.look_at(a.id(), &a.config, None) {
            Ok(l) => (l.review.items, l.review.optional),
            Err(_) => return Ok((vec![], 0)),
        };
        let enabled = self.enabled_since(agreed, a.id())?;
        let all_mail = self.gives_sensitive(a.id())?;
        let mut tightened = 0;
        let mut out = vec![];
        for (i, e) in (self.items_of(a)?.iter())
            .filter_map(|i| Some((i, entries.iter().find(|e| e.of == i.of)?)))
        {
            // 用到时才要的，没给就会问，也不算收紧
            let group = (i.group.as_ref())
                .and_then(|g| groups.iter().find(|n| n.name == g.name))
                .cloned();
            let asked = |g: &OptionalNow| g.choice != Some(OptionalChoice::Given);
            if i.later() && group.as_ref().is_some_and(asked) {
                continue;
            }
            // 往网站提交的本来就要问，那不算收紧；选了“允许”的另外列，见 `send_items`
            if i.of.permission == capability::SEND {
                tightened += usize::from(e.choice == Choice::Deny);
                continue;
            }
            if e.choice != Choice::Allow {
                tightened += 1;
                continue;
            }
            let Some(mut j) = self.judge_all(self.item_probes(a, i)?)? else {
                continue;
            };
            if j.really == Really::Auto {
                j.partly = e.stricter.iter().map(|s| s.text.clone()).collect();
            }
            // 后来在权限里改回来的
            let back = (agreed.commands.iter()).find(|r| self.set_allow(r, a.id(), &i.of));
            let back = back.filter(|r| enabled.is_none_or(|(id, _)| r.id > id));
            out.push(AutoItem {
                what: AutoWhat::Permission {
                    of: i.of.clone(),
                    key: e.key.clone(),
                    title: match all_mail && capability::mail_content(&i.of.permission).is_some() {
                        true => format!("{}（像验证码、重置密码的也给它看）", e.title),
                        false => e.title.clone(),
                    },
                    scope: e.scope.clone(),
                    choices: e.choices.clone(),
                    optional: group.clone(),
                },
                really: j.really,
                why: j.why,
                partly: j.partly,
                since: match &group {
                    Some(g) if i.later() => g.since,
                    _ => back.map(|r| r.time).or(enabled.map(|(_, t)| t)),
                },
                how: match back {
                    _ if i.later() => AgreedHow::Approving,
                    Some(_) => AgreedHow::Permission,
                    None => AgreedHow::Enabling,
                },
                used: Used::default(),
                fixed: e.fixed.clone(),
            });
        }
        Ok((out, tightened))
    }

    /// 这条命令把这一条权限改成了“允许”。
    fn set_allow(&self, r: &Record, app: &str, of: &PermissionItem) -> bool {
        r.body["command"] == "set_permission"
            && r.body["choice"] == "allow"
            && r.body["app"] == app
            && (self.store.resolve(r, "/of").ok()).is_some_and(|x| x == capability::to_value(of))
    }

    /// 一个请求是由谁一层层请求出来的，照账本看。
    fn requested_by(&self, q: &Record) -> DbResult<Vec<Requester>> {
        let (mut out, mut run) = (vec![], q.run_id);
        while let Some(id) = run {
            let Some(start) = self.store.record(id)? else {
                break;
            };
            if start.body["kind"] != "request" {
                break;
            }
            let m = &start.body["message"];
            out.push(match (m["from"].as_str(), m["capability"].as_str()) {
                (Some(id), Some(capability)) => Requester::App {
                    id: id.into(),
                    capability: capability.into(),
                },
                _ => Requester::Unknown,
            });
            let asked = start.parent_id.map(|p| self.store.record(p)).transpose()?;
            run = asked.flatten().and_then(|r| r.run_id).filter(|r| *r < id);
        }
        out.reverse();
        Ok(out)
    }

    /// 这条命令是批准这个应用往 `site` 提交、由 `by` 请求出来的，并选了以后都允许。
    fn agreed_always(&self, r: &Record, app: &str, site: &str, by: &[Requester]) -> bool {
        let to = || {
            let q = self.store.record(r.body["id"].as_i64()?).ok()??;
            let args = self.store.resolve(&q, "/args").ok()?;
            let to = match site.split_once('@') {
                Some((id, _)) => (args["secret"] == id).then(|| site.to_string()),
                None => (url::Url::parse(args["url"].as_str()?).ok()?)
                    .host_str()
                    .map(str::to_string),
            };
            to.filter(|_| q.body["app_id"] == app && q.body["capability"] == "net.send")
                .filter(|_| self.requested_by(&q).is_ok_and(|x| x == by))
        };
        r.body["command"] == "answer"
            && !r.body["always"].is_null()
            && to().as_deref() == Some(site)
    }

    /// 选了以后都允许的“往网站提交”。换了网站的，开关已经不算“允许”。
    fn send_items(&self, agreed: &Agreed, a: &LoadedApp) -> DbResult<Vec<AutoItem>> {
        let now = self.items_of(a)?;
        let sends = now.iter().filter(|i| i.of.permission == capability::SEND);
        let sends: Vec<_> = sends.collect();
        if sends.is_empty() {
            return Ok(vec![]);
        }
        let entries: Vec<PermissionEntry> = match self.look_at(a.id(), &a.config, None) {
            Ok(l) => l.review.items,
            Err(_) => return Ok(vec![]),
        };
        let secrets = self.secret_specs()?;
        let mut out = vec![];
        for i in sends {
            let Some(e) = entries.iter().find(|e| e.of == i.of) else {
                continue;
            };
            let Some(Scope::Domains(sites)) = &i.scope else {
                continue;
            };
            let shown: Vec<_> = sites
                .iter()
                .map(|s| site_shown(s, Some(&secrets)))
                .collect();
            // 它自己要提交的，和别的应用请求它提交的：请求方都启用着才会有
            let own = e.auto.clone().filter(|_| e.choice == Choice::Allow);
            let own = own.map(|auto| (vec![], vec![], auto));
            let runs =
                |r: &Requester| matches!(r, Requester::App { id, .. } if self.is_enabled(id));
            let others = (e.through.iter())
                .filter(|t| t.ended.is_none() && t.by.iter().all(runs))
                .map(|t| (t.by.clone(), t.who.clone(), t.auto.clone()));
            for (by, who, auto) in own.into_iter().chain(others) {
                let mut probes = self.item_probes(a, i)?;
                for q in &mut probes {
                    // 只在用户操作时直接提交的，照他正在操作时看；请求出来的都不算
                    q.tapped |= by.is_empty() && (auto.terms.when.is_some() || i.needs_tap());
                    q.askers = asked_by(&by);
                }
                let Some(mut j) = self.judge_all(probes)? else {
                    continue;
                };
                // 次数用完了，和提交时的判断一样（`auto_send`）
                if let (Some(most), Really::Auto | Really::Model) =
                    (auto.terms.per_day.most, j.really)
                    && auto.used >= most
                {
                    j.really = Really::Ask;
                    j.why = Some(format!(
                        "其实还会问你：24 小时内已经自动提交 {} 次，到了你定的上限",
                        auto.used
                    ));
                }
                if j.really == Really::Auto {
                    j.partly = e.stricter.iter().map(|s| s.text.clone()).collect();
                }
                let since = agreed.commands.iter().find_map(|r| {
                    if by.is_empty() && self.set_allow(r, a.id(), &i.of) {
                        return Some((r.time, AgreedHow::Permission));
                    }
                    let here = |s: &String| self.agreed_always(r, a.id(), s, &by);
                    (sites.iter().any(here)).then_some((r.time, AgreedHow::Approving))
                });
                let how = match by.is_empty() {
                    true => AgreedHow::Permission,
                    false => AgreedHow::Approving,
                };
                out.push(AutoItem {
                    what: AutoWhat::Send {
                        app: a.id().into(),
                        name: a.manifest.name.clone(),
                        of: i.of.clone(),
                        key: e.key.clone(),
                        site: shown.join("、"),
                        auto,
                        can_send: e.allows.clone(),
                        by,
                        who,
                    },
                    really: j.really,
                    why: j.why,
                    partly: j.partly,
                    since: since.map(|(t, _)| t),
                    how: since.map_or(how, |(_, how)| how),
                    used: Used::default(),
                    fixed: None,
                });
            }
        }
        Ok(out)
    }

    /// 别的设备连过来不问：能连到哪里都写在单子上，见 ports/list.rs。
    fn port_items(&self) -> DbResult<Vec<AutoItem>> {
        let all = self.granted_ports()?.into_iter().map(|g| AutoItem {
            really: Really::Auto,
            why: None,
            partly: vec![],
            since: Some(g.since),
            how: AgreedHow::Listed,
            // 只记最近一次，不数有几次
            used: Used {
                last: g.used,
                day: 0,
                partial: true,
            },
            fixed: None,
            what: AutoWhat::Port {
                id: g.id,
                name: g.name,
                to: g.to,
                device: g.device,
                connections: g.connections,
            },
        });
        Ok(all.collect())
    }

    /// 现在哪些情况不问用户就会做。
    pub fn auto_allowed(&self) -> DbResult<AutoAllowed> {
        let agreed = self.agreements()?;
        let apps = self.enabled_apps()?;
        let rules = list_rules(&self.store)?;
        let names: BTreeMap<String, String> = (apps.iter())
            .map(|a| (a.id().to_string(), a.manifest.name.clone()))
            .collect();
        let installed: Vec<String> = self.apps()?.into_iter().map(|a| a.app).collect();
        let mut t = Tallies::default();
        let mut out = AutoAllowed {
            sends: vec![],
            agent: vec![],
            ports: self.port_items()?,
            model: vec![],
            decider: None,
            running: vec![],
            apps: vec![],
        };
        // 哪一条用 `t` 里的第几个
        let (mut agent_used, mut model_used, mut running_used) = (vec![], vec![], vec![]);
        for r in rules.iter().filter(|r| r.switch.is_none()) {
            let to = match &r.spec.outcome {
                Outcome::Allow => (&mut out.agent, &mut agent_used),
                Outcome::Ask { capability } if capability == ASK_LLM => {
                    (&mut out.model, &mut model_used)
                }
                _ => continue,
            };
            // 卸载了的应用，规则现在管不到什么
            let gone = |a: &String| a != AGENT && !installed.contains(a);
            if r.spec.app.as_ref().is_some_and(gone) {
                continue;
            }
            if let Some(item) = self.rule_item(&agreed, r)? {
                to.0.push(item);
                let id = r.id;
                to.1.push(t.add(move |s| s.by_rule(id)));
            }
        }
        if !out.model.is_empty() {
            out.decider = Some(self.model_for_system(LlmUse::Approval)?.to());
        }
        if let Some(item) = self.files_item()? {
            out.agent.push(item);
            agent_used.push(t.add(|s| s.app() == AGENT && s.capability() != "cmd.run"));
        }
        for s in self.sessions_now().into_iter().filter(|s| s.allow_commands) {
            let probe = agent_probe(&s.workdir, "cmd.run", "任何命令", true);
            let Some(j) = self.judge_all(vec![probe])? else {
                continue;
            };
            out.running.push(AutoItem {
                really: j.really,
                why: j.why,
                partly: j.partly,
                since: self.time_of(s.run),
                how: AgreedHow::Starting,
                used: Used::default(),
                fixed: Some(
                    "启动它时说了执行命令不用问。想改就结束它，再启动一次；\
                     或加一条“agent 执行命令先问我”的规则，马上生效"
                        .into(),
                ),
                what: AutoWhat::Commands {
                    run: s.run,
                    dir: s.workdir.display().to_string(),
                    task: s.task,
                },
            });
            let run = s.run;
            running_used.push(t.add(move |x| x.run == run && x.capability() == "cmd.run"));
        }
        for w in self.whole_runs()? {
            let (really, why) = judge(w.now);
            out.running.push(AutoItem {
                really,
                why,
                partly: vec![],
                since: Some(w.since),
                how: AgreedHow::Approving,
                used: Used {
                    day: w.used.0,
                    last: w.used.1,
                    partial: false,
                },
                fixed: None,
                what: AutoWhat::WholeRun {
                    request: w.request,
                    run: w.run,
                    name: names.get(&w.app).unwrap_or(&w.app).clone(),
                    app: w.app,
                    about: w.what,
                    left: w.left,
                },
            });
        }
        let (mut apps_used, mut sends_used) = (vec![], vec![]);
        for a in &apps {
            for item in self.send_items(&agreed, a)? {
                if let AutoWhat::Send { of, by, .. } = &item.what {
                    let now = self.items_of(a)?.into_iter().find(|i| i.of == *of);
                    let sites = match now.and_then(|i| i.scope) {
                        Some(Scope::Domains(d)) => d,
                        _ => vec![],
                    };
                    // 改过次数、期限的换了编号，以前用过的看 24 小时内记下的
                    let rule = switch_of(&rules, a.id(), of, by).map(|r| r.id);
                    let rule = rule.filter(|_| !by.is_empty());
                    sends_used.push(t.add(move |s| {
                        let to = |r: &Resource| matches!(r, Resource::Domain(d) | Resource::Address(d) if sites.contains(d));
                        s.app() == a.id()
                            && s.capability() == "net.send"
                            && s.resources.iter().any(to)
                            && rule.map_or(!s.through(), |id| s.by_rule(id))
                    }));
                }
                out.sends.push(item);
            }
            let (items, tightened) = self.app_items(&agreed, a)?;
            let now = self.items_of(a)?;
            let mut mine = vec![];
            for x in &items {
                let AutoWhat::Permission { of, .. } = &x.what else {
                    continue;
                };
                let i = now.iter().find(|i| i.of == *of).cloned();
                mine.push(t.add(move |s| {
                    let Some(i) = i.as_ref().filter(|_| s.app() == a.id()) else {
                        return false;
                    };
                    let args = json!({"use": s.request["args"]["use"]});
                    let q = probe(a, s.capability(), args, s.resources.clone());
                    self.approver().touches(i, &q)
                }));
            }
            apps_used.push(mine);
            out.apps.push(AutoApp {
                app: a.id().into(),
                name: a.manifest.name.clone(),
                items,
                tightened,
            });
        }
        self.count(&mut t)?;
        let fill = |items: &mut [AutoItem], used: &[usize]| {
            for (i, n) in items.iter_mut().zip(used) {
                i.used = t.0[*n].1;
            }
        };
        fill(&mut out.sends, &sends_used);
        for i in &mut out.sends {
            // 次数和提交时数的是同一份，包括“这次运行里都允许”的
            if let AutoWhat::Send {
                app, of, by, auto, ..
            } = &i.what
            {
                i.used.day = auto.used;
                i.used.last = i.used.last.max(self.last_auto(app, of, by)?);
            }
        }
        fill(&mut out.agent, &agent_used);
        fill(&mut out.model, &model_used);
        fill(&mut out.running, &running_used);
        for (a, used) in out.apps.iter_mut().zip(&apps_used) {
            fill(&mut a.items, used);
        }
        out.apps.retain(|a| !a.items.is_empty());
        out.apps.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// 把一条“先问模型”的规则改成先问用户。换一个编号：已经问过模型、还没做的也重新问。
    pub(crate) fn ask_instead(&self, id: i64) -> CommandResult<()> {
        let done = self.store.tx(|tx| {
            let rule = rules_in(tx)?.into_iter().find(|r| {
                let by_model =
                    |o: &Outcome| matches!(o, Outcome::Ask { capability } if capability == ASK_LLM);
                r.id == id && r.switch.is_none() && by_model(&r.spec.outcome)
            });
            let Some(rule) = rule else { return Ok(false) };
            tx.execute("DELETE FROM rules WHERE id = ?1", [id])?;
            let outcome = Choice::Ask.outcome();
            add_rule(
                tx,
                &RuleSpec {
                    outcome,
                    ..rule.spec
                },
                None,
            )?;
            Ok(true)
        })?;
        match done {
            true => Ok(()),
            false => Err(CommandError::new(
                CommandErrorCode::NotFound,
                "没有这条先问模型的规则，可能已经改过了",
            )),
        }
    }
}

/// 编请求用：由谁请求出来的，版本不影响怎么判断。
fn asked_by(by: &[Requester]) -> Vec<AskedBy> {
    let one = |r: &Requester| match r {
        Requester::App { id, capability } => Some(AskedBy {
            app_id: id.clone(),
            app_version: 0,
            capability: capability.clone(),
        }),
        Requester::Unknown => None,
    };
    by.iter().filter_map(one).collect()
}

fn before_all(rows: &[(i64, i64, i64, String, String)], since: i64) -> bool {
    rows.last().is_some_and(|r| r.1 <= since)
}
