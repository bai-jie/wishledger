//! 让模型修：把一次失败（或结果不对）的运行连同应用交给模型，走许愿修改应用的流程。
//!
//! 发出去的材料先列给用户看：默认只有出错信息、操作的名称和结果，具体内容由用户勾选。
//! 材料每次都从账本现取，不另存一份：运行的内容删掉之后，就不会再发出去。
//! 材料全部是不可信文字，提示词里放进标签；修好了没有，用旧代码跑新例子来核对。

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ExampleChange, MAX_TEXT, Wish, WishBase, WishResult, WishStatus, error, invalid, not_ready,
};
use crate::{
    builtin::changes::{diff, sha256},
    command::{CommandErrorCode, CommandResult},
    core::Core,
    examples::{ExampleResult, Tried},
    failure::{Failure, engine_error},
    ledger::{DbResult, ERASED, Record, RecordType},
    llm::LlmUse,
    manifest::{Example, Manifest, Package, SettingKind},
    models::Chosen,
    sandbox::{Stop, Stopped, StoppedBy},
    text::clip,
    timeline::{EntryKind, Operation, OperationStatus, RunDetail},
};

/// 同样的失败修几次还不好就停下。
const MAX_TRIES: usize = 3;
/// 同一个应用连续修了几次后，每次开始前提醒一句。
const REMIND_AFTER: usize = 5;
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
    /// 新代码遇到这些例子仍会失败，只是会说明原因：不算修好
    pub explained: Vec<ExampleResult>,
    /// 旧代码在界面操作里出错，新代码说是填得不对：没有处理，也不算修好
    pub refused: Vec<ExampleResult>,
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
    /// 连续修了很多次时提醒一句，不拦
    pub reminder: Option<String>,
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
        "同样的{what}已经修了 {MAX_TRIES} 次还没有好，再修多半也是白花钱。可以换回以前能用的版本，\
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

/// 错误的主要文字：第一行去掉网址、路径、数字和空白，这些是当时的数据。
/// `names`：引号里的也算进去；不算时一起去掉。
fn main_text(s: &str, names: bool) -> Vec<char> {
    const QUOTES: [(char, char); 6] = [
        ('“', '”'),
        ('‘', '’'),
        ('「', '」'),
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
    ];
    let ends = |c: char| c.is_whitespace() || "，。；：、（）()“”‘’「」\"'`".contains(c);
    let in_path = |c: char| c.is_ascii_alphanumeric() || "._~-".contains(c);
    let mut out: Vec<char> = vec![];
    let mut left = s.lines().next().unwrap_or_default();
    while let Some(c) = left.chars().next() {
        let rest = &left[c.len_utf8()..];
        let quoted = QUOTES.iter().find(|q| !names && q.0 == c);
        if let Some(n) = quoted.and_then(|q| Some(rest.find(q.1)? + q.1.len_utf8())) {
            left = &rest[n..];
        } else if left.starts_with("https://") || left.starts_with("http://") {
            let end = left.find(|c: char| c.is_whitespace() || !c.is_ascii());
            left = &left[end.unwrap_or(left.len())..];
        } else if c == '/' {
            // 连同前面已经放进去的那一段，如 ~、notes
            let keep = out.iter().rposition(|c| !in_path(*c)).map_or(0, |i| i + 1);
            out.truncate(keep);
            left = &left[left.find(ends).unwrap_or(left.len())..];
        } else if c.is_ascii_digit() {
            let more = |(i, c): (usize, char)| {
                let next = rest[i + c.len_utf8()..].chars().next();
                let inside = ".,:".contains(c) && next.is_some_and(|n| n.is_ascii_digit());
                (!c.is_ascii_digit() && !inside).then_some(i)
            };
            left = &rest[rest.char_indices().find_map(more).unwrap_or(rest.len())..];
        } else {
            if !c.is_whitespace() {
                out.push(c);
            }
            left = rest;
        }
    }
    out
}

/// 一样，或夹着的数据不同、但至少一头有一半一样。
fn alike(a: &[char], b: &[char]) -> bool {
    if a == b {
        return true;
    }
    let short = a.len().min(b.len());
    let same = |x: &mut dyn Iterator<Item = (&char, &char)>| x.take_while(|(p, q)| p == q).count();
    let head = same(&mut a.iter().zip(b));
    let tail = same(&mut a.iter().rev().zip(b.iter().rev())).min(short - head);
    head + tail >= 4 && (head + tail) * 2 >= short
}

/// 应用的代码里哪个函数的哪一行抛出的：栈里最上面的那一处。
fn place(s: &str) -> Option<(&str, &str)> {
    let mut own = (s.lines().skip(1)).filter_map(|l| {
        let (name, at) = l.trim().strip_prefix("at ")?.split_once(" (actor:")?;
        Some((name, at.split(':').next()?))
    });
    own.next()
}

/// 错误的种类。
#[derive(PartialEq)]
enum Kind {
    /// JS 引擎报的
    Engine,
    /// 解析 JSON 不成，文字随数据变
    Parse,
    /// 请求没有做成，原样抛出
    Request,
    /// 应用自己写的
    Own,
}

fn kind(s: &str) -> Kind {
    let first = s.lines().nth(1).unwrap_or_default().trim();
    if first == "at parse (native)" {
        Kind::Parse
    } else if engine_error(s) {
        Kind::Engine
    } else if first.starts_with("at RequestError (eval_script") {
        Kind::Request
    } else {
        Kind::Own
    }
}

/// 不同版本的代码是不是同样的失败：位置会变，所以只比谁停下的、错误种类和主要文字，
/// 引号里的名字也算。
fn same_failure(a: &Stopped, b: &Stopped) -> bool {
    let (x, y) = (&a.reason, &b.reason);
    a.by == b.by
        && kind(x) == kind(y)
        && (kind(x) == Kind::Parse || main_text(x, true) == main_text(y, true))
}

/// 同一份代码的两次运行是不是同样的失败：要是同一处抛出的，文字只有数据不同。
/// 没有写明是哪一处的（如超过上限），比法和不同版本的一样。
fn same_here(a: &Stopped, b: &Stopped) -> bool {
    let (x, y) = (&a.reason, &b.reason);
    let (Some(p), Some(q)) = (place(x), place(y)) else {
        return place(x) == place(y) && same_failure(a, b);
    };
    a.by == b.by
        && p == q
        && kind(x) == kind(y)
        && match kind(x) {
            Kind::Parse => true,
            // 引号里是代码写的名字，不是数据
            Kind::Engine => main_text(x, true) == main_text(y, true),
            _ => alike(&main_text(x, false), &main_text(y, false)),
        }
}

/// 请模型重写例子。出错信息没有带上的，不说原来是什么错误。
/// `r`：其中有新代码仍会失败、或说填得不对的例子。
fn unproven(knows: bool, tried: &[Tried], r: &FixResult) -> String {
    let among = |all: &[ExampleResult], t: &Tried| all.iter().any(|e| e.name == t.result.name);
    let want = match (r.failed, knows) {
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
            _ if among(&r.explained, t) => {
                "重现了，但它写着 fails_with：新代码仍会失败，只是换了说法，不算修好。\
                 能处理就处理好；确实处理不了、本来就该失败的，在 no_example_reason 里说明"
                    .into()
            }
            _ if among(&r.refused, t) => {
                "重现了，但那一步写着 input_error：新代码只是说填得不对，没有处理，不算修好。\
                 本来就该能用的就处理好；确实不该这样填的，在 no_example_reason 里说明"
                    .into()
            }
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

    /// 一次运行没有做完的原因，应用说填得不对的也算；做完了，或内容已经不在的为空。
    fn run_stopped(&self, run: i64) -> DbResult<Option<Stopped>> {
        let end = self
            .store
            .records("run_id = ?1 AND type = 'run_end' LIMIT 1", [run])?
            .pop();
        Ok(end.and_then(|r| {
            let by = serde_json::from_value(r.body["stopped_by"].clone());
            let by = by.unwrap_or(StoppedBy::App);
            let field = match by {
                StoppedBy::Input => "/input_error",
                _ => "/error",
            };
            match self.store.resolve(&r, field).ok()? {
                Value::String(reason) => Some(Stopped::new(by, reason)),
                _ => None,
            }
        }))
    }

    /// 这个应用算数的修，新的在前。
    fn tries(&self, app: &str) -> DbResult<Vec<Wish>> {
        let mut all = self.fix_wishes()?;
        all.retain(|w| {
            w.fix.as_ref().is_some_and(|f| f.tried)
                && w.base.as_ref().is_some_and(|b| b.app == app)
                && !w.uninstalled
        });
        Ok(all)
    }

    /// 同样的失败已经修过几次还没好，不管是对哪次运行修的：这个版本上的，
    /// 和修出了这个版本、但照样失败的。只把错误说清楚了、改说填得不对的，换了说法也算照样失败。
    /// 应用说填得不对的，不是由失败改成的就不数：那本来就不是失败。
    fn tried(&self, app: &str, mut version: u32, now: &Stopped) -> DbResult<usize> {
        let mut all = vec![];
        for w in self.tries(app)? {
            let (Some(f), Some(b)) = (&w.fix, &w.base) else {
                continue;
            };
            if let Some(before) = self.run_stopped(f.run)? {
                all.push((b.version, before, w.result));
            }
        }
        // 只有应用说填得不对，还没有追到真的失败
        let mut only_input = now.by == StoppedBy::Input;
        let mut now = vec![now.clone()];
        let mut n = 0;
        loop {
            let same = |s: &Stopped| now.iter().any(|x| same_failure(s, x));
            n += (all.iter())
                .filter(|(from, before, _)| *from == version && same(before))
                .count();
            let made = all.iter().find(|(from, _, r)| {
                *from < version && r.as_ref().is_some_and(|r| r.version == version)
            });
            let so_far = if only_input { 0 } else { n };
            let Some((from, before, Some(r))) = made else {
                return Ok(so_far);
            };
            if !same(before) {
                if !self.only_explained(app, r, &now)? {
                    return Ok(so_far);
                }
                only_input &= before.by == StoppedBy::Input;
                now.push(before.clone());
            }
            version = *from;
        }
    }

    /// 那次修只把错误说清楚了，或改说填得不对，而现在就是它写的那种。
    fn only_explained(&self, app: &str, r: &WishResult, now: &[Stopped]) -> DbResult<bool> {
        let Some(f) = r.fix.as_ref().filter(|f| f.proof.is_empty()) else {
            return Ok(false);
        };
        let package = self.package(app, r.version)?;
        let examples = package.map(|(p, _)| p.examples).unwrap_or_default();
        let says = |input: bool, want: &str| {
            (now.iter()).any(|s| (s.by == StoppedBy::Input) == input && s.reason.contains(want))
        };
        let among = |all: &[ExampleResult], e: &Example| all.iter().any(|x| x.name == e.name);
        Ok(examples.iter().any(|e| {
            (among(&f.explained, e) && e.fails_with.iter().any(|want| says(false, want)))
                || (among(&f.refused, e)
                    && (e.steps.iter().filter_map(|s| s.input_error.as_ref()))
                        .any(|want| says(true, want)))
        }))
    }

    /// 上一次许愿改过它之后，连续修了几次。
    fn fixed_in_a_row(&self, app: &str) -> DbResult<usize> {
        let all: Vec<Wish> = self.store.tx(|tx| {
            tx.prepare(
                "SELECT body FROM wishes WHERE json_extract(body, '$.base.app') = ?1
                   AND json_extract(body, '$.uninstalled') IS NULL
                 ORDER BY id DESC",
            )?
            .query_map([app], |r| crate::core::json_column(&r.get::<_, String>(0)?))?
            .collect()
        })?;
        Ok(all
            .iter()
            .take_while(|w| w.fix.is_some() || w.status != WishStatus::Installed)
            .filter(|w| w.fix.as_ref().is_some_and(|f| f.tried))
            .count())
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

    /// 修之前给用户看的。什么也不改，也不问模型。
    pub fn check_fix(&self, run: i64) -> CommandResult<FixCheck> {
        self.look(run).map(|(c, _)| c)
    }

    /// 另外返回会发给的模型的标识。
    fn look(&self, run: i64) -> CommandResult<(FixCheck, String)> {
        let none = || error(CommandErrorCode::NotFound, "没有这次运行，可能历史已经删除");
        let start = self.store.record(run)?;
        let start = (start.filter(|r| r.kind == RecordType::RunStart)).ok_or_else(none)?;
        let d = self.run_detail(run)?.ok_or_else(none)?;
        if !matches!(
            d.entry.kind,
            EntryKind::Run | EntryKind::Preview | EntryKind::Plan | EntryKind::Action
        ) {
            return Err(not_ready("只有应用的运行能让模型修，agent 会话和撤销不行"));
        }
        let app = d.entry.app_id.clone();
        if d.entry.uninstalled {
            return Err(not_ready("这个应用已经卸载，不能再修它以前的运行"));
        }
        let version = d.entry.app_version.unwrap_or_default();
        let (package, _) = (self.package(&app, version)?)
            .ok_or_else(|| error(CommandErrorCode::NotFound, "这次运行用的版本不在了"))?;
        let now = self.target(&self.known(&app)?)?.0.version;
        // 说明和核对用的是同一份，中间换了也对得上
        let chosen = self.model_for_system(LlmUse::Wish)?;
        let notice = self.wish_notice_for(&chosen)?;
        let model = short_hash(&chosen.identity());
        let stopped = self.run_stopped(run)?;
        let tried = match &stopped {
            Some(s) => self.tried(&app, version, s)?,
            None => 0,
        };
        let row = self.fixed_in_a_row(&app)?;
        let reminder = (row >= REMIND_AFTER).then(|| {
            format!(
                "这个应用已经连续修了 {row} 次。一直修不好的话，换回以前能用的版本，\
                 或用“修改它”换个说法讲清楚要什么，可能更省钱"
            )
        });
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
                "这次运行用的是版本 {version}，现在是版本 {now}。先用现在的版本再做一次或预演一次，还不对再修那一次"
            ))
        } else if tried >= MAX_TRIES {
            Some(too_often(if d.entry.error.is_some() {
                "失败"
            } else {
                "问题"
            }))
        } else if notice.no_model {
            Some("还没有设置模型：先添加模型服务和模型".into())
        } else {
            None
        };
        let digest = short_hash(&json!([app, version, notice.to, model, always, parts]));
        let c = FixCheck {
            run,
            app,
            app_name: d.entry.app_name,
            version,
            reminder,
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
        };
        Ok((c, model))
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
            match e.kind {
                EntryKind::Action => "用户在它的界面里的操作",
                _ => &d.cause,
            },
            match (&e.error, &e.input_error) {
                (Some(_), _) => "失败",
                (_, Some(_)) if e.did => "应用说用户填得不对，没有做完",
                (_, Some(_)) => "应用说用户填得不对，没有做",
                _ => "做完了",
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
        if let Some(s) = &e.input_error {
            add("says", "应用说哪里填得不对", None, s.clone(), false);
        }
        if matches!(e.kind, EntryKind::Action) {
            let event = start.parent_id.map(|p| self.store.record(p)).transpose()?;
            let payload = event
                .flatten()
                .and_then(|r| self.store.resolve(&r, "/payload").ok());
            if let Some(p) = payload {
                let label = p["label"].as_str().unwrap_or_default();
                let label = Some(format!("点了“{label}”"));
                let p = json!({"name": p["action"], "label": p["label"], "data": p["data"],
                    "values": p["values"]});
                let name = "用户在界面里点的和填的";
                add("action", name, label.as_deref(), pretty(&p), false);
            }
        }
        let mut settings = self.store.resolve(start, "/settings").unwrap_or_default();
        if let Some(s) = settings.as_object_mut().filter(|s| !s.is_empty()) {
            for (k, v) in s.iter_mut() {
                match package.manifest.settings.get(k).map(|x| x.kind) {
                    None | Some(SettingKind::Secret) => *v = json!("（密钥，不发）"),
                    Some(SettingKind::Mailbox) => *v = json!("（用户选的邮箱，不发是哪一个）"),
                    Some(_) => {}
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
        // 写文件时和旧内容的比较：应用自己都看不到，不交给模型
        if crate::capability::SAVES.contains(&&*o.capability)
            && let Some(Value::Object(r)) = &mut reply
        {
            r.remove("diff");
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
        let (c, model) = self.look(q.run)?;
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
            // `digest` 里有它，核对过，所以就是用户看过的那个
            model,
            tried: false,
        });
        let text = match text.is_empty() {
            true => DEFAULT_TEXT,
            false => text,
        };
        self.go_on(&mut running, w, text.into(), None)
    }

    /// 每次发之前从账本现取，和用户看过的比对。`chosen`：这一次就发给它。
    pub(super) fn fix_material(&self, w: &Wish, chosen: &Chosen) -> Result<Option<String>, String> {
        let Some(f) = &w.fix else { return Ok(None) };
        let again = "请回到那次运行，重新看过再开始";
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        if f.model != short_hash(&chosen.identity()) {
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
        // 应用说填得不对的不是失败，只是结果不对
        let before = (self.run_stopped(f.run).map_err(db)?).filter(|s| s.by != StoppedBy::Input);
        let mut tried = self.try_examples(&old, &code, stop, &|_| {});
        // 自动检查的不算，那不是模型给的例子
        tried.retain(|t| old.examples.iter().any(|e| e.name == t.result.name));
        let shows = |t: &Tried| {
            !t.result.problems.is_empty()
                && match (&before, &t.stopped) {
                    // 别的地方不对，说明不了这次的失败修好了
                    (Some(b), Some(s)) => same_here(b, s),
                    (Some(_), None) => false,
                    (None, _) => true,
                }
        };
        let reason = reason.map(str::trim).filter(|r| !r.is_empty());
        // 预期失败的例子通过了，只说明新代码也会失败
        let fails = |t: &Tried| {
            let mut e = old.examples.iter().filter(|e| e.name == t.result.name);
            e.any(|e| e.fails_with.is_some())
        };
        // 旧代码出错的那一步，例子说应当是填得不对：新代码只是换成不让这样填。
        // 旧代码本来就说填得不对的，是在改那句话
        let refuses = |t: &Tried| {
            t.wants_input && (t.stopped.as_ref()).is_some_and(|s| s.by != StoppedBy::Input)
        };
        let shown = tried.iter().filter(|t| shows(t));
        let (explained, rest): (Vec<_>, Vec<_>) = shown.partition(|t| fails(t));
        let (refused, proof): (Vec<_>, Vec<_>) = rest.into_iter().partition(|t| refuses(t));
        let results = |v: Vec<&Tried>| v.into_iter().map(|t| t.result.clone()).collect::<Vec<_>>();
        let target = (self.known(&base.manifest.id)).and_then(|a| self.target(&a));
        let (config, _) = target.map_err(|e| e.message)?;
        let settings = self.carried(&new.manifest, Some(&config));
        let (wider_than, wider) = self.wider(new, &settings.map_err(|e| e.message)?)?;
        let r = FixResult {
            failed: before.is_some(),
            no_example_reason: reason.map(|r| clip(r, 1000)),
            proof: results(proof),
            explained: results(explained),
            refused: results(refused),
            wider,
            wider_than,
        };
        let problem = (r.proof.is_empty() && reason.is_none()).then(|| {
            let knows = f.with.iter().any(|w| w == "error");
            unproven(knows, &tried, &r)
        });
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

    fn app(s: &str) -> Stopped {
        Stopped::new(StoppedBy::App, s)
    }

    #[test]
    fn the_same_place_and_text_is_the_same_failure() {
        let same = |a: &str, b: &str| same_here(&app(a), &app(b));
        let at = "\n    at main (actor:7:77)\n    at <anonymous> (actor:9:1)";
        for (a, b) in [
            ("看不懂“房租”的金额：1,234.50", "看不懂“打车”的金额：约 30"),
            (
                "读取 https://a.example.com/x 失败",
                "读取 https://b.example.com/ 失败",
            ),
            ("第 3 行不对", "第 12 行不对"),
            ("3", "17"),
            // 很长和很短的路径
            (
                "打不开：/home/me/文档/2026/很长很长的一个文件夹/账本.csv 没有",
                "打不开：~/a 没有",
            ),
        ] {
            assert!(same(&format!("{a}{at}"), &format!("{b}{at}")), "{a} / {b}");
        }
        for (a, b) in [
            ("网页里找不到标题", "看不懂日期"),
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
            assert!(!same(&format!("{a}{at}"), &format!("{b}{at}")), "{a} / {b}");
        }
        // 文字一样，但不是同一处抛出的；同一行里的不同列算同一处
        let from = |p: &str| format!("找不到标题\n    at {p})");
        assert!(!same(&from("main (actor:1:1"), &from("main (actor:2:1")));
        assert!(!same(&from("a (actor:1:1"), &from("b (actor:1:1")));
        assert!(same(&from("a (actor:1:1"), &from("a (actor:1:9")));
        assert!(!same(&from("a (actor:1:1"), "找不到标题"));
        // 种类不同：请求的错误原样抛出，和应用自己写的
        let request = format!("没有这个文件\n    at RequestError (eval_script:6:28){at}");
        assert!(!same(&request, &format!("没有这个文件{at}")));
        // 解析 JSON 的错随数据变
        let parse = "\n    at parse (native)\n    at main (actor:3:9)";
        assert!(same(
            &format!("unexpected token: '坏'{parse}"),
            &format!("unexpected end of input{parse}")
        ));
        // 没有写是哪一处的，引号里的名字也要相同
        assert!(same("超过 5 秒", "超过 10 秒"));
        assert!(!same("找不到“标题”", "找不到“价格”"));
        // 谁停下的不同就不同
        let limit = |s: &str| Stopped::new(StoppedBy::Limit, s);
        assert!(!same_here(&limit("超过 5 秒"), &app("超过 5 秒")));
        assert!(same_here(&limit("超过 5 秒"), &limit("超过 10 秒")));
    }

    #[test]
    fn failures_of_different_versions_are_told_apart_by_names() {
        let same = |a: &str, b: &str| {
            same_failure(
                &app(&format!("{a}\n    at main (actor:1:1)")),
                &app(&format!("{b}\n    at read (actor:8:2)")),
            )
        };
        assert!(same("找不到“标题”", "找不到“标题”"));
        assert!(!same("找不到“标题”", "找不到“价格”"));
        assert!(same(
            "第 3 行：/a/b.csv 不对",
            "第 1,200 行：~/很长/c.csv 不对"
        ));
        assert!(!same("找不到标题", "找不到价格"));
    }
}
