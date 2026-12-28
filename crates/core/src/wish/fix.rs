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
    examples::ExampleResult,
    failure::Failure,
    ledger::{DbResult, ERASED, Record, RecordType},
    manifest::{Manifest, Package, SettingKind},
    sandbox::Stop,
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
}

/// 修的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FixResult {
    /// 新例子，和旧代码跑它时不对的地方：说明它重现了这次失败
    pub proof: Vec<ExampleResult>,
    /// 模型说为什么没法写成例子
    pub no_example_reason: Option<String>,
    /// 比原来多要的权限
    pub wider: Vec<String>,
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
    /// 为空表示做完了，没有请求被拒绝或失败；这时要由用户说明哪里不对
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

/// 除了版本号都一样。
fn same_manifest(a: &Manifest, b: &Manifest) -> bool {
    let a = Manifest {
        version: b.version,
        ..a.clone()
    };
    a == *b
}

/// 只比第一行，数字不算：同样的失败，时间、个数可能不同。
fn same_failure(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        let first = s.lines().next().unwrap_or_default();
        first.chars().filter(|c| !c.is_ascii_digit()).collect()
    };
    norm(a) == norm(b)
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

    /// 同样的失败已经修过几次还没修好：没做成的，和做成了、但新版本照样失败的。
    fn tried(&self, run: i64, version: u32, now: Option<&str>) -> DbResult<usize> {
        let all = self.fix_wishes()?;
        let ended = |w: &&Wish| {
            use WishStatus::*;
            matches!(w.status, Failed | Impossible | Installed)
        };
        let of = |w: &Wish, run: i64| w.fix.as_ref().is_some_and(|f| f.run == run);
        let mut n = all.iter().filter(ended).filter(|w| of(w, run)).count();
        let mut version = version;
        while let Some(w) = all.iter().find(|w| {
            (w.result.as_ref()).is_some_and(|r| {
                r.version == version && w.base.as_ref().is_some_and(|b| b.app == r.app)
            }) && w.base.as_ref().is_some_and(|b| b.version < version)
                && self.is_app_of(w, run).unwrap_or(false)
        }) {
            let before = match &w.fix {
                Some(f) => self.run_detail(f.run)?.and_then(|d| d.entry.error),
                None => break,
            };
            // 内容已经删掉的没法比，当作一样
            let same = match (&before, now) {
                (Some(a), Some(b)) => same_failure(a, b),
                _ => true,
            };
            if !same {
                break;
            }
            n += 1;
            version = w.base.as_ref().map_or(0, |b| b.version);
        }
        Ok(n)
    }

    fn is_app_of(&self, w: &Wish, run: i64) -> DbResult<bool> {
        let r = self.store.record(run)?;
        let app = r.and_then(|r| r.body["app_id"].as_str().map(String::from));
        Ok(w.base.as_ref().map(|b| &b.app) == app.as_ref())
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
        } else if self.tried(run, version, d.entry.error.as_deref())? >= MAX_TRIES {
            Some(format!(
                "同样的失败已经修了 {MAX_TRIES} 次还没有好，再修多半也是白花钱。可以回退到以前能用的版本，或用“修改它”换个说法讲清楚要什么"
            ))
        } else if notice.no_model {
            Some("还没有设置模型：先添加模型服务和模型".into())
        } else {
            None
        };
        let digest = short_hash(&json!([app, version, notice.to, always, parts]));
        Ok(FixCheck {
            run,
            app,
            app_name: d.entry.app_name,
            version,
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
        match &c.failure {
            None if text.is_empty() => {
                return Err(invalid("这次运行没有失败，要写明哪里不对"));
            }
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
        });
        let text = match text.is_empty() {
            true => DEFAULT_TEXT,
            false => text,
        };
        self.go_on(&mut running, w, text.into())
    }

    /// 每次发之前从账本现取，和用户看过的比对。
    pub(super) fn fix_material(&self, w: &Wish, to: &str) -> Result<Option<String>, String> {
        let Some(f) = &w.fix else { return Ok(None) };
        let again = "请回到那次运行，重新看过再开始";
        if f.to != to {
            return Err(format!(
                "看过之后换了模型服务，没有把那次运行的内容发给它；{again}"
            ));
        }
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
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

    /// 修好了没有：至少有一个新例子，旧代码通不过；没法写成例子的要说明原因。
    pub(super) fn check_fixed(
        &self,
        w: &Wish,
        base: &Package,
        new: &Package,
        changes: &[ExampleChange],
        reason: Option<&str>,
        stop: Stop,
    ) -> Result<Result<FixResult, String>, String> {
        if new.sources == base.sources && same_manifest(&new.manifest, &base.manifest) {
            return Ok(Err("代码和清单都没有改，这次失败还会发生".into()));
        }
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let old = Package {
            examples: changes.iter().filter_map(|c| c.after.clone()).collect(),
            ..base.clone()
        };
        let code = (self.package(&old.manifest.id, old.manifest.version)).map_err(db)?;
        let (_, code) = code.ok_or("要修改的版本不在了")?;
        let proof: Vec<ExampleResult> = (self.try_examples(&old, &code, stop).into_iter())
            .filter(|r| !r.problems.is_empty())
            .collect();
        let reason = reason.map(str::trim).filter(|r| !r.is_empty());
        if proof.is_empty() && reason.is_none() {
            return Ok(Err(match old.examples.is_empty() {
                true => "没有加例子。加一个重现这次失败的例子：同样的情况，旧代码不通过，新代码通过；\
                         确实没法写成例子，才在 no_example_reason 里说明原因"
                    .into(),
                false => "新加的例子在旧代码上也全部通过，没有重现这次失败。例子里要有让旧代码出错的数据；\
                          确实没法写成例子，才在 no_example_reason 里说明原因"
                    .into(),
            }));
        }
        let settings = (w.base.as_ref())
            .and_then(|b| self.known(&b.app).ok())
            .and_then(|a| self.target(&a).ok())
            .map(|(c, _)| c.settings)
            .unwrap_or_default();
        Ok(Ok(FixResult {
            no_example_reason: reason.filter(|_| proof.is_empty()).map(|r| clip(r, 1000)),
            proof,
            wider: self.wider(base, new, &settings)?,
        }))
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
