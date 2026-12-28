//! 让模型修：把一次失败（或结果不对）的运行连同应用交给模型，走许愿修改应用的流程。
//!
//! 发出去的材料先列给用户看：默认只有出错信息、操作的名称和结果，具体内容由用户勾选。
//! 材料每次都从账本现取，不另存一份：运行的内容删掉之后，就不会再发出去。
//! 材料全部是不可信文字，提示词里放进标签；修好了没有，用旧代码跑新例子来核对。

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ExampleChange, MAX_TEXT, Wish, WishBase, WishStatus, error, invalid, not_ready};
use crate::{
    builtin::changes::{diff, sha256},
    command::{CommandErrorCode, CommandResult},
    core::Core,
    examples::{ExampleResult, Tried},
    failure::{Failure, engine_error},
    ledger::{DbResult, ERASED, Record, RecordType},
    llm::LlmUse,
    manifest::{Manifest, Package, SettingKind},
    models::Chosen,
    sandbox::{Stop, Stopped, StoppedBy},
    text::clip,
    timeline::{EntryKind, Operation, OperationStatus, RunDetail},
};

/// 同样的失败修几次还不好就停下。
const MAX_TRIES: usize = 3;
/// 一次修，模型一共最多写几次（含用户补充说明后接着来的）。
pub(super) const MAX_CALLS: usize = 12;
/// 一份材料、勾选的全部材料最多多少字节。
const MAX_PART: usize = 60_000;
const MAX_CHOSEN: usize = 200_000;
/// 最多列出多少个操作供勾选。
const MAX_OPERATIONS: usize = 40;

/// 这次许愿是在修哪次运行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WishFix {
    pub run: i64,
    /// 材料发给谁；和许愿的说明里的相同
    pub to: String,
    /// 带上了哪些材料
    pub with: Vec<String>,
    /// 发出去的材料的标识：接着做之前核对，变了就不再发
    pub digest: String,
    /// 用户看的时候是哪个模型（模型服务、地址、参数都算）的标识；变了也不再发
    pub model: String,
    /// 模型写过了，算修过一次；中途退出、模型服务不回答等不算
    pub tried: bool,
}

/// 修的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FixResult {
    /// 那次运行失败了；没有失败的是结果不对
    pub failed: bool,
    /// 能证明的新例子，和旧代码跑它时不对的地方。失败了的：旧代码以同样的错误失败；
    /// 结果不对的：旧代码通不过。新代码都通过。为空表示没能证明
    pub proof: Vec<ExampleResult>,
    /// 模型说为什么没法写成例子
    pub no_example_reason: Option<String>,
    /// 比正在用的版本多要的：权限、供别人请求的能力、把内容送出去的路
    pub wider: Vec<String>,
    /// 和哪个版本比的；空表示还没有启用过，`wider` 是全部
    pub wider_than: Option<u32>,
}

/// 为一次运行开始过的修。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunFix {
    pub wish: i64,
    pub status: WishStatus,
    /// 做出了哪个版本
    pub version: Option<u32>,
}

/// 一份可以选择带不带的材料。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FixPart {
    pub id: String,
    /// 是什么；会发给模型
    pub name: String,
    /// 给用户看的说明；不发
    pub summary: Option<String>,
    /// 会发出去的全文
    pub text: String,
    /// 默认带上
    pub chosen: bool,
    /// 没有内容可以带的原因，如已经清理
    pub missing: Option<String>,
}

/// 修之前要给用户看的：为什么失败，会把什么发给谁。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FixCheck {
    pub run: i64,
    pub app: String,
    pub app_name: String,
    /// 会发送这个版本的清单、代码和例子
    pub version: u32,
    /// 那次运行失败了；做完了的要由用户说明哪里不对
    pub failed: bool,
    pub failure: Option<Failure>,
    /// 现在不能修的原因
    pub blocked: Option<String>,
    /// 交给谁；开始时要带上
    pub to: String,
    /// 怎样交给它，如“发给模型服务……”
    pub who: String,
    /// 一定会发的：什么时候、做了哪些操作、结果
    pub always: String,
    pub parts: Vec<FixPart>,
    /// 操作太多，没有列出来供选择的
    pub more: usize,
    /// 以上内容的标识；开始时要带上，保证发出去的就是看过的
    pub digest: String,
    pub fixes: Vec<RunFix>,
}

/// 用户看过说明后开始修。
pub struct FixRequest {
    pub run: i64,
    pub text: String,
    pub with: Vec<String>,
    pub to: String,
    pub digest: String,
    pub anyway: bool,
}

const DEFAULT_TEXT: &str = "这次运行失败了，请找出原因并修好。";

fn too_often(what: &str) -> String {
    format!(
        "同样的{what}已经修了 {MAX_TRIES} 次还没有好，再修多半也是白花钱。可以回退到以前能用的版本，\
         或用“修改它”换个说法讲清楚要什么"
    )
}

fn status_name(s: OperationStatus) -> &'static str {
    match s {
        OperationStatus::Succeeded => "完成",
        OperationStatus::Previewed => "只预演，没有执行",
        OperationStatus::Denied => "被拒绝",
        OperationStatus::Failed => "失败",
        OperationStatus::NotExecuted => "没有执行",
        OperationStatus::Unknown => "结果未知",
        OperationStatus::InProgress => "进行中",
    }
}

fn bad(o: &Operation) -> bool {
    matches!(o.status, OperationStatus::Denied | OperationStatus::Failed)
}

/// 应用随便写的能力名不当成名称。
fn capability_name(o: &Operation, manifest: &Package) -> String {
    let known = crate::capability::find(&o.capability).is_some()
        || manifest.manifest.permissions.contains_key(&o.capability);
    match known {
        true => o.capability.clone(),
        false => "（不认识的能力）".into(),
    }
}

/// 操作的名称和结果，连续相同的合成一行。
fn outline(ops: &[(usize, &Operation)], p: &Package) -> String {
    let one = |o: &Operation| {
        let code = (o.code.filter(|_| o.status == OperationStatus::Failed))
            .map_or(String::new(), |c| {
                format!("（{}）", json!(c).as_str().unwrap_or("?"))
            });
        format!("{}：{}{code}", capability_name(o, p), status_name(o.status))
    };
    let mut lines: Vec<(usize, usize, String)> = vec![];
    for (n, o) in ops {
        let text = one(o);
        match lines.last_mut() {
            Some((_, to, t)) if *t == text => *to = *n,
            _ => lines.push((*n, *n, text)),
        }
    }
    let total = lines.len();
    let mut out: Vec<String> = (lines.into_iter().take(200))
        .map(|(from, to, t)| match from == to {
            true => format!("{from}. {t}"),
            false => format!("{from} 到 {to}. {t}"),
        })
        .collect();
    if total > 200 {
        out.push(format!("……（共 {} 个操作）", ops.len()));
    }
    out.join("\n")
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// 太长的只留开头，并说明。
fn short(text: &str) -> String {
    if text.len() <= MAX_PART {
        return text.into();
    }
    let mut n = MAX_PART;
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    format!("{}\n……（太长，只有开头这些）", &text[..n])
}

/// 发给模型的材料。
fn render(always: &str, parts: &[FixPart], with: &[String]) -> String {
    let mut out = always.to_string();
    let has = |p: &&FixPart| with.contains(&p.id);
    for p in parts.iter().filter(has) {
        out += &format!("\n\n【{}】\n{}", p.name, p.text);
    }
    let left: Vec<_> = (parts.iter().filter(|p| !has(p)))
        .map(|p| match &p.missing {
            Some(_) => format!("{}（已经不在了）", p.name),
            None => p.name.clone(),
        })
        .collect();
    if !left.is_empty() {
        out += &format!("\n\n【用户没有带上的】\n{}", left.join("\n"));
    }
    out
}

fn short_hash(v: &Value) -> String {
    sha256(v.to_string().as_bytes())[..32].into()
}

/// 除了版本号都一样：什么也没有改。
pub(super) fn unchanged(old: &Package, new: &Package) -> bool {
    let manifest = Manifest {
        version: old.manifest.version,
        ..new.manifest.clone()
    };
    new.sources == old.sources && manifest == old.manifest
}

/// 错误里的主要文字：第一行去掉引号里的、网址和数字，这些是当时的数据。
fn main_text(s: &str) -> Vec<char> {
    let mut out = vec![];
    let mut left = s.lines().next().unwrap_or_default();
    while let Some(c) = left.chars().next() {
        let quote = [
            ('“', '”'),
            ('‘', '’'),
            ('「', '」'),
            ('"', '"'),
            ('\'', '\''),
            ('`', '`'),
        ];
        let end = quote.iter().find(|q| q.0 == c).and_then(|q| {
            let rest = &left[c.len_utf8()..];
            Some(c.len_utf8() + rest.find(q.1)? + q.1.len_utf8())
        });
        let url = ["https://", "http://"]
            .iter()
            .any(|p| left.starts_with(p))
            .then(|| {
                (left.find(|c: char| c.is_whitespace() || !c.is_ascii())).unwrap_or(left.len())
            });
        match end.or(url) {
            Some(n) => left = &left[n..],
            None => {
                if !c.is_ascii_digit() && !c.is_whitespace() {
                    out.push(c);
                }
                left = &left[c.len_utf8()..];
            }
        }
    }
    out
}

/// 主要文字一样；夹着的数据不同的，至少一头有一半一样。
fn same_text(a: &[char], b: &[char]) -> bool {
    if a == b {
        return !a.is_empty();
    }
    let short = a.len().min(b.len());
    let same = |x: &mut dyn Iterator<Item = (&char, &char)>| x.take_while(|(p, q)| p == q).count();
    let head = same(&mut a.iter().zip(b));
    let tail = same(&mut a.iter().rev().zip(b.iter().rev())).min(short - head);
    head + tail >= 4 && (head + tail) * 2 >= short
}

/// 代码里的哪一处抛出的。
fn places(s: &str) -> Vec<&str> {
    let own = |l: &&str| l.starts_with("at ") && l.contains("(actor:");
    s.lines().skip(1).map(str::trim).filter(own).collect()
}

/// 解析 JSON 的错，后面的文字随数据变。
fn parsing(s: &str) -> bool {
    s.lines()
        .nth(1)
        .is_some_and(|l| l.trim() == "at parse (native)")
}

/// 是不是同样的失败：同样是谁停下的，主要文字一样；行号、数据可以不同。
/// `same_code`：两次跑的是同样的代码，文字不完全一样的还要是同一处抛出的。
fn same_failure(a: &Stopped, b: &Stopped, same_code: bool) -> bool {
    if a.by != b.by {
        return false;
    }
    let (x, y) = (&a.reason, &b.reason);
    let same_place = !same_code || (!places(x).is_empty() && places(x) == places(y));
    if parsing(x) && parsing(y) {
        return same_place;
    }
    // 引擎报的，引号里是代码写的名字，不是数据
    if engine_error(x) || engine_error(y) {
        let first = |s: &str| -> String {
            let first = s.lines().next().unwrap_or_default();
            first.chars().filter(|c| !c.is_ascii_digit()).collect()
        };
        return first(x) == first(y);
    }
    let (p, q) = (main_text(x), main_text(y));
    let nothing = p.is_empty() && q.is_empty();
    (p == q && !nothing) || (same_place && (nothing || same_text(&p, &q)))
}

/// 请模型重写例子。出错信息没有带上的，不说原来是什么错误。
fn unproven(failed: bool, knows: bool, tried: &[Tried]) -> String {
    let want = match (failed, knows) {
        (true, true) => "同样的情况，旧代码要以材料里那样的错误失败，新代码通过",
        (true, false) => "同样的情况，旧代码要以那次运行同样的错误失败，新代码通过",
        (false, _) => "同样的情况，旧代码不通过，新代码通过",
    };
    let mut out = match tried.is_empty() {
        true => format!("没有加例子。加一个例子重现这次的问题：{want}。"),
        false => format!("新加的例子没有重现这次的问题。要做到：{want}。旧代码跑它们时："),
    };
    for t in tried.iter().take(5) {
        let how = match (&t.stopped, t.result.problems.first()) {
            (_, None) => "通过了".into(),
            (Some(s), _) => format!("失败了，但不是同样的错误：{}", clip(&s.reason, 500)),
            (None, Some(p)) => format!("没有失败，只是请求不同：{}", clip(p, 500)),
        };
        out += &format!("\n- “{}”：{how}", t.result.name);
    }
    out + "\n确实没法写成例子，才在 no_example_reason 里说明原因。代码没有问题的话不用改"
}

impl Core {
    /// 为一次运行开始过的修，新的在前。
    pub(crate) fn fixes_of(&self, run: i64) -> DbResult<Vec<RunFix>> {
        Ok((self.fix_wishes()?.iter())
            .filter(|w| w.fix.as_ref().is_some_and(|f| f.run == run))
            .map(|w| RunFix {
                wish: w.id,
                status: w.status,
                version: w.result.as_ref().map(|r| r.version),
            })
            .collect())
    }

    fn fix_wishes(&self) -> DbResult<Vec<Wish>> {
        self.store.tx(|tx| {
            tx.prepare(
                "SELECT body FROM wishes WHERE json_extract(body, '$.fix.run') IS NOT NULL
                 ORDER BY id DESC",
            )?
            .query_map([], |r| crate::core::json_column(&r.get::<_, String>(0)?))?
            .collect()
        })
    }

    /// 一次运行没有做完的原因；做完了，或内容已经不在的为空。
    fn run_stopped(&self, run: i64) -> DbResult<Option<Stopped>> {
        let end = self
            .store
            .records("run_id = ?1 AND type = 'run_end' LIMIT 1", [run])?
            .pop();
        let error = |r: &Record| self.store.resolve(r, "/error").ok();
        Ok(end.and_then(|r| {
            let Some(Value::String(reason)) = error(&r) else {
                return None;
            };
            let by = serde_json::from_value(r.body["stopped_by"].clone());
            Some(Stopped::new(by.unwrap_or(StoppedBy::App), reason))
        }))
    }

    /// 这个应用算数的修，新的在前。
    fn tries(&self, app: &str) -> DbResult<Vec<Wish>> {
        let mut all = self.fix_wishes()?;
        all.retain(|w| {
            w.fix.as_ref().is_some_and(|f| f.tried) && w.base.as_ref().is_some_and(|b| b.app == app)
        });
        Ok(all)
    }

    /// 同样的失败已经修过几次还没好，不管是对哪次运行修的：这个版本上的，
    /// 和修出了这个版本、但照样失败的。
    fn tried(&self, app: &str, mut version: u32, now: &Stopped) -> DbResult<usize> {
        let mut same = vec![];
        for w in self.tries(app)? {
            let (Some(f), Some(b)) = (&w.fix, &w.base) else {
                continue;
            };
            let before = self.run_stopped(f.run)?;
            if before.is_some_and(|s| same_failure(&s, now, false)) {
                same.push((b.version, w.result.map(|r| r.version)));
            }
        }
        let mut n = 0;
        loop {
            n += same.iter().filter(|(from, _)| *from == version).count();
            let made = |(from, to): &&(u32, Option<u32>)| *to == Some(version) && *from < version;
            match same.iter().find(made) {
                Some((from, _)) => version = *from,
                None => return Ok(n),
            }
        }
    }

    /// 结果不对的：同样的要求没有做成过几次。做成了的不算，用户可能又想要别的。
    fn asked_before(&self, app: &str, version: u32, text: &str) -> DbResult<usize> {
        let same = |w: &Wish| {
            w.status != WishStatus::Installed
                && w.base.as_ref().is_some_and(|b| b.version == version)
                && w.messages.first().is_some_and(|m| m.text.trim() == text)
        };
        Ok(self.tries(app)?.iter().filter(|w| same(w)).count())
    }

    /// 哪个模型：和它不同就要重新给用户看。
    fn model_identity(&self, chosen: &Chosen) -> DbResult<String> {
        Ok(short_hash(&match chosen {
            Chosen::Config(id, c) => {
                let service = self.model_service(&c.service)?;
                json!({"config": id, "model": c.model, "params": c.params,
                    "service": c.service, "base_url": service.map(|s| s.base_url)})
            }
            Chosen::Command(c) => json!(c.command),
        }))
    }

    /// 修之前给用户看的。什么也不改，也不问模型。
    pub fn check_fix(&self, run: i64) -> CommandResult<FixCheck> {
        let none = || error(CommandErrorCode::NotFound, "没有这次运行，可能历史已经删除");
        let start = self.store.record(run)?;
        let start = (start.filter(|r| r.kind == RecordType::RunStart)).ok_or_else(none)?;
        let d = self.run_detail(run)?.ok_or_else(none)?;
        if !matches!(
            d.entry.kind,
            EntryKind::Run | EntryKind::Preview | EntryKind::Plan
        ) {
            return Err(not_ready("只有应用的运行能让模型修，agent 会话和撤销不行"));
        }
        let app = d.entry.app_id.clone();
        let version = d.entry.app_version.unwrap_or_default();
        let (package, _) = (self.package(&app, version)?)
            .ok_or_else(|| error(CommandErrorCode::NotFound, "这次运行用的版本不在了"))?;
        let now = self.target(&self.known(&app)?)?.0.version;
        let notice = self.wish_notice()?;
        let model = self.model_identity(&self.model_for_system(LlmUse::Wish)?)?;
        let stopped = self.run_stopped(run)?;
        let tried = match &stopped {
            Some(s) => self.tried(&app, version, s)?,
            None => 0,
        };
        let (always, parts, more) = self.material(&start, &d, &package)?;
        let working = d.fixes.iter().find(|f| f.status == WishStatus::Working);
        let blocked = if d.entry.in_progress {
            Some("它还在运行，等它结束".into())
        } else if d.entry.erased {
            Some(format!(
                "{ERASED}，没有可以给模型看的了。再运行一次，对新的那次修"
            ))
        } else if let Some(f) = working {
            Some(format!("正在修，见许愿 {}", f.wish))
        } else if now != version {
            Some(format!(
                "这次运行用的是版本 {version}，现在是版本 {now}。先用现在的版本运行或预演一次，还不对再修那一次"
            ))
        } else if tried >= MAX_TRIES {
            Some(too_often("失败"))
        } else if notice.no_model {
            Some("还没有设置模型：先添加模型服务和模型".into())
        } else {
            None
        };
        let digest = short_hash(&json!([app, version, notice.to, model, always, parts]));
        Ok(FixCheck {
            run,
            app,
            app_name: d.entry.app_name,
            version,
            failed: d.entry.error.is_some(),
            failure: d.failure,
            blocked,
            to: notice.to,
            who: notice.who,
            always,
            parts,
            more,
            digest,
            fixes: d.fixes,
        })
    }

    /// 一定会发的、可以选的，和没有列出来的操作数。
    fn material(
        &self,
        start: &Record,
        d: &RunDetail,
        package: &Package,
    ) -> DbResult<(String, Vec<FixPart>, usize)> {
        let e = &d.entry;
        // 别的应用应它的请求做的，是别的应用的事
        let own: Vec<(usize, &Operation)> = (d.operations.iter())
            .filter(|o| o.run_id == start.id)
            .enumerate()
            .map(|(i, o)| (i + 1, o))
            .collect();
        let mut always = format!(
            "应用 {} 版本 {}\n由什么引起：{}\n结果：{}",
            e.app_id,
            e.app_version.unwrap_or_default(),
            d.cause,
            match &e.error {
                Some(_) => "失败",
                None => "做完了",
            }
        );
        if let Some(f) = &d.failure {
            always += &format!("\n系统的推测：{}", f.reason);
        }
        always += &match own.is_empty() {
            true => "\n没有发出任何请求。".to_string(),
            false => format!(
                "\n发出的请求（编号、能力、结果）：\n{}",
                outline(&own, package)
            ),
        };
        if e.erased || e.in_progress {
            return Ok((always, vec![], 0));
        }

        let mut parts = vec![];
        let mut add = |id: &str, name: &str, summary: Option<&str>, text: String, chosen| {
            parts.push(FixPart {
                id: id.into(),
                name: name.into(),
                summary: summary.map(Into::into),
                text: short(&text),
                chosen,
                missing: None,
            });
        };
        let mut errors = vec![];
        if let Some(e) = &e.error {
            errors.push(e.clone());
        }
        for (n, o) in own.iter().filter(|(_, o)| bad(o)).take(20) {
            let said = [
                o.error.as_deref(),
                o.basis
                    .as_deref()
                    .filter(|_| o.status == OperationStatus::Denied),
            ];
            let said: Vec<_> = said.into_iter().flatten().collect();
            errors.push(format!("第 {n} 个请求：{}", said.join("；")));
        }
        if !errors.is_empty() {
            add("error", "出错信息", None, errors.join("\n"), true);
        }
        if let Some(l) = d.logs.as_ref().filter(|l| !l.is_empty()) {
            add("logs", "应用的日志", None, l.clone(), false);
        }
        let end = self
            .store
            .records("run_id = ?1 AND type = 'run_end' LIMIT 1", [start.id])?
            .pop();
        let result = end.and_then(|r| self.store.resolve(&r, "/result").ok());
        match result {
            Some(Value::String(s)) if !s.is_empty() => {
                add("says", "应用返回的话", None, s, false);
            }
            Some(v) if !v.is_null() && v != json!("") => {
                add("says", "应用返回的内容", None, pretty(&v), false);
            }
            _ => {}
        }
        let mut settings = self.store.resolve(start, "/settings").unwrap_or_default();
        if let Some(s) = settings.as_object_mut().filter(|s| !s.is_empty()) {
            for (k, v) in s.iter_mut() {
                let spec = package.manifest.settings.get(k);
                if spec.is_none_or(|x| x.kind == SettingKind::Secret) {
                    *v = json!("（密钥，不发）");
                }
            }
            add("settings", "设置里填的值", None, pretty(&settings), false);
        }
        let message = self.store.resolve(start, "/message").unwrap_or_default();
        let plain = ["timer", "manual"]
            .map(Some)
            .contains(&message["type"].as_str());
        if !plain && !message.is_null() {
            add("message", "收到的消息", None, pretty(&message), false);
        }

        // 出错的优先列出来
        let mut listed: BTreeSet<usize> = (own.iter().filter(|(_, o)| bad(o)).map(|(n, _)| *n))
            .take(MAX_OPERATIONS)
            .collect();
        for (n, _) in &own {
            if listed.len() >= MAX_OPERATIONS {
                break;
            }
            listed.insert(*n);
        }
        for (n, o) in own.iter().filter(|(n, _)| listed.contains(n)) {
            parts.push(self.operation_part(*n, o, package)?);
        }
        Ok((always, parts, own.len() - listed.len()))
    }

    fn operation_part(&self, n: usize, o: &Operation, p: &Package) -> DbResult<FixPart> {
        let name = format!("第 {n} 个请求（{}）的参数和回复", capability_name(o, p));
        let mut part = FixPart {
            id: format!("op:{}", o.request_id),
            name,
            summary: Some(clip(&o.summary, 300)),
            text: String::new(),
            chosen: false,
            missing: None,
        };
        if o.erased {
            part.missing = Some(ERASED.into());
            return Ok(part);
        }
        // 太大没有随明细取回的，这里单独取
        let (mut args, mut reply) = (o.args.clone(), o.reply.clone());
        if !o.omitted.is_empty() {
            let records = self.store.records(
                "request_id = ?1 AND type IN ('request', 'reply') OR id = ?1 ORDER BY id",
                [o.request_id],
            )?;
            for r in records {
                match r.kind {
                    RecordType::Request => args = self.store.resolve(&r, "/args").unwrap_or(args),
                    RecordType::Reply => {
                        reply = self.store.resolve(&r, "/reply/ok").ok().or(reply);
                    }
                    _ => {}
                }
            }
        }
        part.text = format!("参数：{}", pretty(&args));
        if let Some(r) = reply.filter(|r| !r.is_null()) {
            part.text += &format!("\n回复：{}", pretty(&r));
        }
        if !o.purged.is_empty() {
            part.text += "\n（其中的大块内容已经按保留时间清理）";
        }
        part.text = short(&part.text);
        Ok(part)
    }

    /// 用户看过说明之后开始修。
    pub fn start_fix(&self, id: i64, q: FixRequest) -> CommandResult<Wish> {
        let mut running = self.wishes.0.lock().unwrap();
        let c = self.check_fix(q.run)?;
        if let Some(why) = c.blocked {
            return Err(not_ready(why));
        }
        if c.to != q.to || c.digest != q.digest {
            return Err(error(
                CommandErrorCode::Stale,
                "看过之后，要发的内容或模型服务变了，请重新看一遍",
            ));
        }
        let text = q.text.trim();
        if text.chars().count() > MAX_TEXT {
            return Err(invalid(format!("太长了，最多 {MAX_TEXT} 个字")));
        }
        if !c.failed {
            if text.is_empty() {
                return Err(invalid("这次运行没有失败，要写明哪里不对"));
            }
            if self.asked_before(&c.app, c.version, text)? >= MAX_TRIES {
                return Err(not_ready(too_often("要求")));
            }
        }
        match &c.failure {
            Some(f) if !f.code && !q.anyway => {
                let advice = f.advice.clone().unwrap_or_default();
                return Err(not_ready(format!(
                    "{}{advice}改代码多半没有用；还是想让模型改，就再确认一次",
                    f.reason
                )));
            }
            _ => {}
        }
        // 顺序和重复不影响发什么
        let with: Vec<String> = (c.parts.iter())
            .filter(|p| q.with.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        let unknown = (q.with.iter()).any(|x| !with.contains(x));
        let gone = (c.parts.iter()).any(|p| p.missing.is_some() && with.contains(&p.id));
        if unknown || gone {
            return Err(invalid("选的材料里有不存在的"));
        }
        let material = render(&c.always, &c.parts, &with);
        if material.len() > MAX_CHOSEN {
            return Err(invalid(format!(
                "带上的内容太多，最多 {} KB，少选几项",
                MAX_CHOSEN / 1000
            )));
        }
        let mut w = self.new_wish(
            id,
            Some(WishBase {
                app: c.app,
                version: c.version,
            }),
        );
        w.fix = Some(WishFix {
            run: q.run,
            to: c.to,
            with,
            digest: short_hash(&json!(material)),
            // `digest` 相同，所以就是用户看过的那个
            model: self.model_identity(&self.model_for_system(LlmUse::Wish)?)?,
            tried: false,
        });
        let text = match text.is_empty() {
            true => DEFAULT_TEXT,
            false => text,
        };
        self.go_on(&mut running, w, text.into())
    }

    /// 每次发之前从账本现取，和用户看过的比对。`chosen`：这一次就发给它。
    pub(super) fn fix_material(&self, w: &Wish, chosen: &Chosen) -> Result<Option<String>, String> {
        let Some(f) = &w.fix else { return Ok(None) };
        let again = "请回到那次运行，重新看过再开始";
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        if f.model != self.model_identity(chosen).map_err(db)? {
            return Err(format!(
                "看过之后换了模型或模型服务，没有把那次运行的内容发给它；{again}"
            ));
        }
        let start =
            (self.store.record(f.run).map_err(db)?).filter(|r| r.kind == RecordType::RunStart);
        let detail = self.run_detail(f.run).map_err(db)?;
        let (Some(start), Some(d), Some(b)) = (start, detail, &w.base) else {
            return Err("要修的那次运行，历史已经删除了".into());
        };
        let package = self.package(&b.app, b.version).map_err(db)?;
        let (package, _) = package.ok_or("要修改的版本不在了")?;
        let (always, parts, _) = self.material(&start, &d, &package).map_err(db)?;
        let text = render(&always, &parts, &f.with);
        if short_hash(&json!(text)) != f.digest {
            return Err(format!(
                "那次运行的内容变了（可能已经清理或删除），没有发出去；{again}"
            ));
        }
        Ok(Some(text))
    }

    /// 修好了没有：用旧代码跑新例子。没能证明、模型也没说为什么的，另外返回要它怎样重写。
    pub(super) fn check_fixed(
        &self,
        f: &WishFix,
        base: &Package,
        new: &Package,
        changes: &[ExampleChange],
        reason: Option<&str>,
        stop: Stop,
    ) -> Result<(FixResult, Option<String>), String> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let old = Package {
            examples: changes.iter().filter_map(|c| c.after.clone()).collect(),
            ..base.clone()
        };
        let code = (self.package(&old.manifest.id, old.manifest.version)).map_err(db)?;
        let (_, code) = code.ok_or("要修改的版本不在了")?;
        let before = self.run_stopped(f.run).map_err(db)?;
        let tried = self.try_examples(&old, &code, stop);
        let proves = |t: &Tried| {
            !t.result.problems.is_empty()
                && match (&before, &t.stopped) {
                    // 别的地方不对，说明不了这次的失败修好了
                    (Some(b), Some(s)) => same_failure(b, s, true),
                    (Some(_), None) => false,
                    (None, _) => true,
                }
        };
        let reason = reason.map(str::trim).filter(|r| !r.is_empty());
        let proven = tried.iter().any(proves);
        let problem = (!proven && reason.is_none()).then(|| {
            unproven(
                before.is_some(),
                f.with.iter().any(|w| w == "error"),
                &tried,
            )
        });
        let target = (self.known(&base.manifest.id)).and_then(|a| self.target(&a));
        let (config, _) = target.map_err(|e| e.message)?;
        let settings = self.carried(&new.manifest, Some(&config));
        let (wider_than, wider) = self.wider(new, &settings.map_err(|e| e.message)?)?;
        let r = FixResult {
            failed: before.is_some(),
            no_example_reason: reason.map(|r| clip(r, 1000)),
            proof: (tried.into_iter().filter(proves))
                .map(|t| t.result)
                .collect(),
            wider,
            wider_than,
        };
        Ok((r, problem))
    }

    /// 两个版本的清单和代码差在哪里。
    pub fn version_changes(&self, app: &str, from: u32, to: u32) -> CommandResult<String> {
        self.known(app)?;
        let get = |v: u32| -> CommandResult<Package> {
            let none = || error(CommandErrorCode::NotFound, format!("没有版本 {v}"));
            Ok(self.package(app, v)?.ok_or_else(none)?.0)
        };
        let (old, new) = (get(from)?, get(to)?);
        let manifest = |p: &Package| {
            let mut m = crate::capability::to_value(&p.manifest);
            m.as_object_mut().map(|m| m.shift_remove("version"));
            pretty(&m) + "\n"
        };
        let source = |p: &Package, k: &str| p.sources.get(k).cloned().unwrap_or_default();
        let names: BTreeSet<&String> = old.sources.keys().chain(new.sources.keys()).collect();
        let mut files: Vec<(String, String, String)> = (names.into_iter())
            .map(|k| (format!("{k}.ts"), source(&old, k), source(&new, k)))
            .collect();
        files.push(("清单".into(), manifest(&old), manifest(&new)));
        Ok((files.iter().filter(|(_, a, b)| a != b))
            .map(|(name, a, b)| diff(name, Some(a.as_bytes()), Some(b.as_bytes())).0)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_failures_differ_only_in_data() {
        let app = |s: &str| Stopped::new(StoppedBy::App, s);
        let same = |a: &str, b: &str| same_failure(&app(a), &app(b), true);
        let at = "\n    at main (actor:7:77)";
        for (a, b) in [
            ("看不懂“房租”的金额：1,234.50", "看不懂“打车”的金额：约 30"),
            (
                "读取 https://a.example.com/x 失败",
                "读取 https://b.example.com/ 失败",
            ),
            ("第 3 行不对", "第 12 行不对"),
            ("3", "17"),
        ] {
            assert!(same(&format!("{a}{at}"), &format!("{b}{at}")), "{a} / {b}");
        }
        for (a, b) in [
            ("网页里找不到标题", "网页里找不到价格表"),
            ("价格不对：太高了", "数量不对：太低了"),
            ("网站返回了 503", "看不懂日期"),
            // 引擎报的，引号里是代码写的名字
            (
                "cannot read property 'trim' of undefined",
                "cannot read property 'price' of undefined",
            ),
            (
                "cannot read property 'a' of undefined",
                "x is not a function",
            ),
        ] {
            let elsewhere = "\n    at main (actor:9:1)";
            let b = format!("{b}{elsewhere}");
            assert!(!same(&format!("{a}{at}"), &b), "{a} / {b}");
        }
        // 主要文字一样就行，行号不用一样；数据夹在里面的，要是同一处
        assert!(same(
            "找不到标题\n at main (actor:1:1)",
            "找不到标题\n at main (actor:2:2)"
        ));
        let (a, b) = (
            "看不懂金额：甲\n at f (actor:1:1)",
            "看不懂金额：乙\n at g (actor:2:2)",
        );
        assert!(!same(a, b) && same_failure(&app(a), &app(b), false));
        // 谁停下的不同就不同
        let limit = Stopped::new(StoppedBy::Limit, "运行超过 5 秒，已中止");
        assert!(!same_failure(&limit, &app("运行超过 5 秒，已中止"), true));
        assert!(same_failure(
            &limit,
            &Stopped::new(StoppedBy::Limit, "运行超过 10 秒，已中止"),
            true
        ));
        // 解析 JSON 的错随数据变
        let parse = "\n    at parse (native)\n    at main (actor:3:9)";
        assert!(same(
            &format!("unexpected token: '坏'{parse}"),
            &format!("unexpected end of input{parse}")
        ));
    }
}
