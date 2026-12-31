//! 解释应用：让模型用日常的话说明一个应用的清单和代码，也能接着问。
//!
//! 模型的话只给人看，不影响任何决定：审批、权限、启用都不读 `explanations` 表。
//! 代码和清单是不可信数据；回答里能核对的（说到哪些权限、指的是哪几行）由这里核对，
//! 对不上的写进 `problems`，和模型的话分开显示。
//! 发出去的只有清单、代码和用户的问题，没有设置的值、读到的数据和历史。

pub(crate) mod prompt;

use std::{collections::BTreeSet, sync::Mutex};

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    capability::{self, Effect, to_value},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, json_column},
    ledger::{DbResult, NewRecord, RecordType},
    llm,
    manifest::{PICKED, Package, Permissions, SECRET, SettingKind},
    model_call::Question,
    model_usage::Source,
    models::{Cost, DAY, EXPLAIN, Usage},
    text::clip,
};

const MAX_QUESTION: usize = 2000;
/// 提示词一共最多多少字节。
const MAX_PROMPT: usize = 400_000;
/// 没有按格式回答时，最多留下多少字。
const MAX_PLAIN: usize = 20_000;

/// 代码里的几行，从 1 数起，含两头。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LineRange {
    /// 哪份代码，如 `main`
    pub file: String,
    pub from: u32,
    pub to: u32,
}

impl LineRange {
    pub fn is_in(&self, p: &Package) -> bool {
        let lines = p.sources.get(&self.file).map_or(0, |s| s.lines().count());
        1 <= self.from && self.from <= self.to && self.to as usize <= lines
    }
}

/// 要模型说什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ExplainAsk {
    /// 整个应用
    Overview,
    /// 和 `ExplainInfo::from` 那个版本比，改了哪里
    Changes,
    Question {
        text: String,
        /// 问的是这几行
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<LineRange>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Section {
    pub title: String,
    pub text: String,
    pub lines: Vec<LineRange>,
}

/// 模型说一个权限用来做什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionSaid {
    pub name: String,
    pub text: String,
    pub lines: Vec<LineRange>,
}

/// 模型说的，全部只供参考。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Said {
    pub summary: String,
    pub sections: Vec<Section>,
    pub permissions: Vec<PermissionSaid>,
    /// 可以拿去许愿的一句话
    pub change: Option<String>,
    /// 代码里想影响解释的文字
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExplanationStatus {
    Working,
    Done,
    Failed,
}

/// 问模型的一次。`id` 是那条用户命令在账本里的编号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Explanation {
    pub id: i64,
    pub app: String,
    pub version: u32,
    pub ask: ExplainAsk,
    /// 和哪个版本比；只有 `Changes` 有
    pub from: Option<u32>,
    pub status: ExplanationStatus,
    pub said: Option<Said>,
    /// 没有按格式回答时的原话
    pub plain: Option<String>,
    /// 系统核对出的：模型说的和清单、代码对不上
    pub problems: Vec<String>,
    /// 发给谁
    pub to: String,
    pub model: Option<String>,
    pub cost: Option<Cost>,
    pub error: Option<String>,
    pub started: i64,
    pub ended: Option<i64>,
}

/// 做了以后能不能撤销。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Undo {
    /// 只是看，不改变什么
    Nothing,
    Yes,
    No,
    /// 由别的应用去做，要看它做了什么
    Depends,
}

impl Explanation {
    /// 比较的还是同一个版本；不是比较的总是。
    pub fn from_is(&self, now: &ExplainInfo) -> bool {
        self.ask != ExplainAsk::Changes || self.from == now.from
    }
}

/// 系统确认的一个权限：从清单和能力表得出，不靠模型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionFact {
    pub name: String,
    pub description: String,
    pub undo: Undo,
    /// 代码里直接写到它的行（按文字找的）
    pub lines: Vec<LineRange>,
}

/// 一个应用的解释，和开始之前要告诉用户的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExplainInfo {
    pub app: String,
    pub name: String,
    /// 解释的是这个版本：待启用的，没有则为正在用的
    pub version: u32,
    /// 它还没有启用
    pub pending: bool,
    /// 可以和哪个版本比较：正在用的，没有则为再上一个
    pub from: Option<u32>,
    /// 清单和代码会发给谁；开始时要带上，换了要重新看。没有表示还没有设置模型
    pub to: Option<String>,
    /// 给用户看的说明
    pub notice: String,
    pub permissions: Vec<PermissionFact>,
    /// 这个应用自己最近 24 小时用模型花了多少
    pub usage: Usage,
    /// 这段时间里卸载过又装上：也算了卸载之前的
    pub usage_from_before: bool,
    /// 这个版本的，旧的在前
    pub explanations: Vec<Explanation>,
}

const NO_MODEL: &str = "还没有设置模型：先添加模型服务和模型";

/// 正在解释的应用。
#[derive(Default)]
pub struct Running(pub(crate) Mutex<BTreeSet<String>>);

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}
fn invalid(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::Invalid, m)
}
fn not_ready(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::NotReady, m)
}

/// 实际生效的每个权限是什么、能不能撤销、代码的哪几行写到它。`permissions` 是代入设置后的：
/// 清单里写了 `false` 的不算。要用密钥的，还没有填也算。
fn facts(p: &Package, permissions: &Permissions) -> Vec<PermissionFact> {
    // 密钥在代码里只见得到设置的名字
    let secrets: Vec<&str> = (p.manifest.settings.iter())
        .filter(|(_, s)| s.kind == SettingKind::Secret)
        .map(|(k, _)| k.as_str())
        .collect();
    // 当场选的文件也是用 `fs.read` 等读的
    let mut keys: BTreeSet<&str> = (permissions.keys().map(String::as_str))
        .filter(|k| *k != PICKED)
        .collect();
    if !secrets.is_empty() {
        keys.insert(SECRET);
    }
    (keys.into_iter())
        .map(|k| {
            let known: Vec<_> = (capability::for_apps())
                .filter(|c| c.permission == k || c.name == k)
                .collect();
            let names: Vec<&str> = match known.is_empty() {
                _ if k == SECRET => secrets.clone(),
                true => vec![k],
                false => known.iter().map(|c| c.name).collect(),
            };
            let mut lines = vec![];
            for (file, source) in &p.sources {
                for (n, l) in source.lines().enumerate() {
                    if names.iter().any(|x| mentions(l, x)) {
                        let n = n as u32 + 1;
                        let file = file.clone();
                        lines.push(LineRange {
                            file,
                            from: n,
                            to: n,
                        });
                    }
                }
            }
            let changes: Vec<_> = (known.iter())
                .filter(|c| c.effect != Effect::ReadOnly)
                .collect();
            PermissionFact {
                name: k.into(),
                description: match known.as_slice() {
                    _ if k == SECRET => "使用密钥，但看不到密钥本身".into(),
                    [] => "请求其他应用实现的能力".into(),
                    _ if k == "state" => "读写本应用自己的数据".into(),
                    [c, ..] => (capability::file_content(k).or(capability::mail_content(k)))
                        .unwrap_or(c.description)
                        .into(),
                },
                undo: match changes.as_slice() {
                    // 发给了它登记的网站，收不回来
                    _ if k == SECRET => Undo::No,
                    _ if known.is_empty() => Undo::Depends,
                    [] => Undo::Nothing,
                    all if all.iter().all(|c| c.undoable) => Undo::Yes,
                    _ => Undo::No,
                },
                lines,
            }
        })
        .collect()
}

/// 这一行里单独写着这个名字：`fs.move` 不算在 `fs.moved`、`xfs.move` 里。
fn mentions(line: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    line.match_indices(name)
        .any(|(i, _)| !line[..i].ends_with(part) && !line[i + name.len()..].starts_with(part))
}

/// 模型写的名字是不是系统里的一项权限，如 `state.get` 算 `state`。
fn known_permission(name: &str) -> Option<&'static str> {
    let c = capability::for_apps().find(|c| c.permission == name || c.name == name);
    c.map(|c| c.permission)
        .or((name == SECRET).then_some(SECRET))
}

/// 模型说的权限和清单、代码是不是对得上。写出来的都是系统的话：
/// 模型写的名字，系统不认得的不照抄，只说有几个。
fn check(said: &Said, facts: &[PermissionFact], ask: &ExplainAsk) -> Vec<String> {
    let mut out = vec![];
    if *ask == ExplainAsk::Overview {
        for f in facts {
            let same = |p: &PermissionSaid| {
                p.name == f.name || known_permission(&p.name) == Some(f.name.as_str())
            };
            if !said.permissions.iter().any(same) {
                out.push(format!("它没有说到权限 {}：{}", f.name, f.description));
            }
        }
    }
    let (mut extra, mut unknown) = (BTreeSet::new(), BTreeSet::new());
    for p in &said.permissions {
        let known = known_permission(&p.name);
        let name = known.unwrap_or(&p.name);
        let Some(f) = facts.iter().find(|f| f.name == name) else {
            match known {
                // 看时间、取随机数不用权限
                Some(k) if k != SECRET && capability::permission_scope(k).is_none() => {}
                Some(k) => drop(extra.insert(k)),
                None => drop(unknown.insert(&p.name)),
            }
            continue;
        };
        let covers = |l: &LineRange| {
            (p.lines.iter()).any(|r| r.file == l.file && r.from <= l.from && l.to <= r.to)
        };
        if !p.lines.is_empty() && !f.lines.is_empty() && !f.lines.iter().any(covers) {
            let at: Vec<_> = f
                .lines
                .iter()
                .take(10)
                .map(|l| l.from.to_string())
                .collect();
            out.push(format!(
                "它给权限 {} 指的行不对，代码里写到它的是第 {} 行",
                f.name,
                at.join("、")
            ));
        }
    }
    out.extend((extra.iter()).map(|k| format!("它说到权限 {k}，清单里没有")));
    if !unknown.is_empty() {
        out.push(format!("它提到了 {} 个清单里没有的权限", unknown.len()));
    }
    out
}

impl Core {
    fn explanations(&self, app: &str, version: u32) -> DbResult<Vec<Explanation>> {
        self.store.tx(|tx| {
            tx.prepare("SELECT body FROM explanations WHERE app = ?1 AND version = ?2 ORDER BY id")?
                .query_map(params![app, version], |r| {
                    json_column(&r.get::<_, String>(0)?)
                })?
                .collect()
        })
    }

    fn save_explanation(&self, x: &Explanation) -> DbResult<()> {
        self.store.tx(|tx| {
            tx.execute(
                // 说到一半应用卸载了的，不再存回来
                "INSERT OR REPLACE INTO explanations(id, app, version, body)
                 SELECT ?1, ?2, ?3, ?4 WHERE NOT EXISTS(
                   SELECT 1 FROM removed WHERE app = ?2 AND uninstalled >= ?1)",
                params![x.id, x.app, x.version, to_value(x).to_string()],
            )
            .map(|_| ())
        })
    }

    fn record_explanation(&self, x: &Explanation, step: &str, mut body: Value) -> DbResult<()> {
        body["step"] = json!(step);
        body["app"] = json!(x.app);
        body["version"] = json!(x.version);
        let r = NewRecord::new(RecordType::Explain, body)
            .parent(x.id)
            .apart(&["/instructions", "/content"]);
        self.append(r).map(|_| ())
    }

    pub fn explain_info(&self, app: &str) -> CommandResult<ExplainInfo> {
        let a = self.known(app)?;
        let (config, pending) = self.target(&a)?;
        let (p, _) = (self.package(app, config.version)?)
            .ok_or_else(|| error(CommandErrorCode::NotFound, "这个版本不在了"))?;
        let permissions = (p.manifest)
            .effective_permissions(&config.settings, true)
            .map_err(invalid)?;
        let explanations = self.explanations(app, config.version)?;
        let active = a.active.as_ref().map(|c| c.version);
        let from = match active.filter(|v| *v != config.version) {
            Some(v) => Some(v),
            None => self.store.tx(|tx| {
                tx.query_row(
                    "SELECT MAX(version) FROM versions WHERE app = ?1 AND version < ?2",
                    params![app, config.version],
                    |r| r.get(0),
                )
            })?,
        };
        let model = self.model_for_explaining()?;
        let (to, notice) = match model.and_then(|m| Some((m.site(), m.service?))) {
            None => (None, NO_MODEL.into()),
            Some((site, s)) => {
                let mut notice = format!(
                    "它的清单、代码、你问的话，和之前对这个版本的问答，会发给{}。\
                     不会发送：设置里填的值、它读到的数据、运行的历史。",
                    s.spoken(&site)
                );
                let others: BTreeSet<&str> = (explanations.iter())
                    .filter(|x| x.said.is_some() && x.to != site)
                    .map(|x| x.to.as_str())
                    .collect();
                if !others.is_empty() {
                    let others: Vec<_> = others.into_iter().collect();
                    notice += &format!(
                        "模型服务换过：以前和 {} 的问答，接着问时也会发给现在这个。",
                        others.join("、")
                    );
                }
                (Some(site), notice)
            }
        };
        Ok(ExplainInfo {
            app: app.into(),
            name: p.manifest.name.clone(),
            version: config.version,
            pending,
            from,
            to,
            notice,
            permissions: facts(&p, &permissions),
            usage: self.model_usage(
                "substr(use, 1, instr(use || '/', '/') - 1)",
                &format!("app:{app}"),
            )?,
            usage_from_before: self.uninstalled_since(app, self.now() - DAY)?,
            explanations,
        })
    }

    /// 问一次，等到有结果。模型没有答成时也返回，原因在 `error`；还没有发出去的问题才算命令失败。
    pub fn explain(
        &self,
        id: i64,
        app: &str,
        version: u32,
        to: &str,
        ask: ExplainAsk,
    ) -> CommandResult<Explanation> {
        let info = self.explain_info(app)?;
        if info.version != version {
            return Err(error(
                CommandErrorCode::Stale,
                "应用的版本变了，请重新打开这一页",
            ));
        }
        // 核对的、真的去问的、记下来的是同一份：期间换了模型也不会发到别处
        let model = (self.model_for_explaining()?)
            .filter(|m| m.service.is_some())
            .ok_or_else(|| not_ready(NO_MODEL))?;
        if model.site() != to {
            return Err(error(
                CommandErrorCode::Stale,
                "用的模型服务变了，请重新看一遍会发给谁",
            ));
        }
        let gone = || error(CommandErrorCode::NotFound, "这个版本不在了");
        let (p, _) = self.package(app, version)?.ok_or_else(gone)?;
        let mut old = None;
        match &ask {
            ExplainAsk::Overview => {}
            ExplainAsk::Changes => {
                let from = info.from.ok_or_else(|| invalid("没有更早的版本可以比较"))?;
                old = Some(self.package(app, from)?.ok_or_else(gone)?.0);
            }
            ExplainAsk::Question { text, lines } => {
                if text.trim().is_empty() {
                    return Err(invalid("要写想问什么"));
                }
                if text.chars().count() > MAX_QUESTION {
                    return Err(invalid(format!("太长了，最多 {MAX_QUESTION} 个字")));
                }
                if lines.as_ref().is_some_and(|l| !l.is_in(&p)) {
                    return Err(invalid("选的行不在代码里"));
                }
            }
        }
        let limits = self.limits();
        let since = self.steady_now()? - DAY;
        let used: i64 = self.store.tx(|tx| {
            tx.query_row(
                "SELECT COUNT(*) FROM model_calls WHERE use = ?1 AND time > ?2",
                params![EXPLAIN, since],
                |r| r.get(0),
            )
        })?;
        if used >= i64::from(limits.explain_calls) {
            return Err(not_ready(format!(
                "24 小时内已经问了 {used} 次，到了上限，明天再问"
            )));
        }
        // 同一个应用一次一个：点了两下、开了两个页面时不会花两份钱
        struct Done<'a>(&'a Running, &'a str);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                let mut all = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
                all.remove(self.1);
            }
        }
        {
            let mut all = self.explaining.0.lock().unwrap();
            if all.contains(app) {
                return Err(not_ready("正在解释这个应用，等它说完"));
            }
            if all.len() >= limits.explains {
                return Err(not_ready("正在解释别的应用，等它们说完"));
            }
            all.insert(app.into());
        }
        let _done = Done(&self.explaining, app);

        let nonce = llm::nonce().map_err(|e| error(CommandErrorCode::Internal, e))?;
        let text = prompt::prompt(
            &p,
            old.as_ref(),
            &info.permissions,
            &ask,
            &info.explanations,
            &nonce,
        );
        if text.len() > MAX_PROMPT {
            return Err(invalid("应用太大，没法交给模型解释"));
        }
        let mut x = Explanation {
            id,
            app: app.into(),
            version,
            from: (ask == ExplainAsk::Changes).then_some(info.from).flatten(),
            ask,
            status: ExplanationStatus::Working,
            said: None,
            plain: None,
            problems: vec![],
            to: to.into(),
            model: None,
            cost: None,
            error: None,
            started: self.now(),
            ended: None,
        };
        self.save_explanation(&x)?;
        let mut send = json!({"to": to, "bytes": text.len(), "from": x.from});
        if self.records_input(None)? {
            send["instructions"] = json!(prompt::SYSTEM);
            send["content"] = json!(text);
        }
        self.record_explanation(&x, "send", send)?;
        let q = Question {
            dialog: None,
            what: EXPLAIN,
            source: Some(Source::Explanation(id)),
            instructions: prompt::SYSTEM,
            content: Some(&text),
            images: &[],
            messages: &[],
            untrusted: false,
            schema: Some(&prompt::output_schema()),
            // 强制格式会让长的回答乱码；格式不对时原样显示就行，不为它再花一次钱
            fix: false,
            timeout: limits.explain_time,
        };
        let stopped = || self.closing_reason();
        let now = self.progress.explaining(app, id, p.clone());
        let asked = self.ask_model_live(&model, &q, &stopped, Some(now.live.clone()));
        let body = match asked {
            Ok(a) => {
                match prompt::parse(&a.text, &p) {
                    Some((said, bad)) => {
                        x.problems = check(&said, &info.permissions, &x.ask);
                        if bad > 0 {
                            let m = format!("它写的行号有 {bad} 处不在代码里，没有标出来");
                            x.problems.push(m);
                        }
                        x.said = Some(said);
                    }
                    None => {
                        x.plain = Some(clip(a.text.trim(), MAX_PLAIN));
                        x.problems.push(
                            "它没有按要求的格式回答，下面是原话，没有对应到代码，也没有核对".into(),
                        );
                    }
                }
                x.status = ExplanationStatus::Done;
                (x.model, x.cost) = (Some(a.model), a.cost);
                json!({"model": x.model, "cost": x.cost, "output": clip(&a.text, 100_000)})
            }
            Err(e) => {
                x.status = ExplanationStatus::Failed;
                (x.error, x.cost) = (Some(e.error.message), e.cost);
                json!({"error": x.error, "cost": x.cost})
            }
        };
        x.ended = Some(self.now());
        self.record_explanation(&x, "reply", body)?;
        self.save_explanation(&x)?;
        drop(now);
        Ok(x)
    }

    /// 上次退出时没做完的。
    pub(crate) fn interrupt_explanations(&self) -> DbResult<()> {
        let open: Vec<Explanation> = self.store.tx(|tx| {
            tx.prepare(
                "SELECT body FROM explanations WHERE json_extract(body, '$.status') = 'working'",
            )?
            .query_map([], |r| json_column(&r.get::<_, String>(0)?))?
            .collect()
        })?;
        for mut x in open {
            x.status = ExplanationStatus::Failed;
            x.error = Some("系统中途退出，没有做完".into());
            x.ended = Some(self.now());
            self.record_explanation(&x, "reply", json!({"error": x.error}))?;
            self.save_explanation(&x)?;
        }
        Ok(())
    }

    pub(crate) fn explanation(&self, id: i64) -> CommandResult<Explanation> {
        self.store
            .tx(|tx| {
                tx.query_row("SELECT body FROM explanations WHERE id = ?1", [id], |r| {
                    json_column(&r.get::<_, String>(0)?)
                })
                .optional()
            })?
            .ok_or_else(|| error(CommandErrorCode::NotFound, "没有这次解释"))
    }
}
