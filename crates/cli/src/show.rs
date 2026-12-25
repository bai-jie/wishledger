//! 把结果变成给人看的文字。内容可能来自网页、应用、文件名，约定见 command.rs 开头：
//! 单行的字段用 `esc`，多行的用 `block`（每行带前缀），这样伪造不出系统说的话。

use std::fmt::Write;

use wishledger_core::{
    Response,
    approver::{ASK_LLM, Answer, Asked, Outcome, Rule},
    asking::PendingApproval,
    builtin::time::local,
    command::*,
    examples::ExampleResult,
    review::PermissionReview,
    text::{exact, is_deceptive},
    timeline::{EntryKind, Flag, Operation, OperationStatus, RunDetail, TimelineEntry},
    types::Resource,
};

pub use wishledger_core::text::escape as esc;

/// 最后一道：除了换行，不输出任何会操纵终端的字符。拼好的文字用它，单个字段用 `esc`。
pub fn clean(s: &str) -> String {
    s.split('\n').map(esc).collect::<Vec<_>>().join("\n")
}

/// 多行内容，每行带 `| `。
pub fn block(s: &str) -> String {
    let lines = s.trim_end_matches('\n').split('\n');
    lines.map(|l| format!("\n        | {}", esc(l))).collect()
}

/// 自己折行：接着上一行的部分以 `:` 开头。否则靠很多空格把后面的字挤到终端的下一行，
/// 看起来就像另起了一行。
pub fn fold(text: &str, width: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut used = 0;
        for c in line.chars() {
            let w = if c.is_ascii() { 1 } else { 2 };
            if used + w > width.max(20) {
                out.push_str("\n        : ");
                used = 10;
            }
            out.push(c);
            used += w;
        }
    }
    out
}

/// 只有一行就接在后面，否则另起几行。
fn inline_or_block(s: &str) -> String {
    let s = s.trim_end();
    if s.contains('\n') { block(s) } else { esc(s) }
}

/// 名称由应用自己写，编号才认得准，所以两个都显示。
fn named(name: &str, id: &str) -> String {
    if name == id {
        esc(id)
    } else {
        format!("{}（{}）", esc(name), esc(id))
    }
}

/// JSON 输出：危险字符写成 `\\uXXXX`，解析出来还是原样。
pub fn json_text(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut units = [0; 2];
    for c in json.chars() {
        if c != '\n' && is_deceptive(c) {
            for u in c.encode_utf16(&mut units) {
                let _ = write!(out, "\\u{u:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn time(ms: i64) -> String {
    local(ms).format("%m-%d %H:%M").to_string()
}

fn list(out: &mut String, title: &str, items: &[String]) {
    if !items.is_empty() {
        let _ = writeln!(out, "{title}：");
        for i in items {
            let _ = writeln!(out, "  - {}", esc(i));
        }
    }
}

pub fn permissions(r: &PermissionReview) -> String {
    let mut out = format!("{} 版本 {}\n", named(&r.name, &r.app), r.version);
    list(&mut out, "什么时候运行", &r.triggers);
    list(&mut out, "权限", &r.permissions);
    list(&mut out, "供其他应用请求的能力", &r.provides);
    list(&mut out, "和正在用的版本相比", &r.changes);
    list(&mut out, "注意", &r.risks);
    list(&mut out, "还没填的必填设置", &r.missing_settings);
    if r.permissions.is_empty() {
        out.push_str("没有申请任何权限\n");
    }
    clean(out.trim_end())
}

pub fn plan(p: &Plan) -> String {
    let mut out = format!(
        "计划 {}（{} 版本 {}）\n",
        p.id,
        esc(&p.app),
        p.config.version
    );
    if p.items.is_empty() && p.error.is_none() {
        out.push_str("现在没有要做的事\n");
    }
    for i in &p.items {
        let undo = if i.undoable { "" } else { "（不能撤销）" };
        let by = if i.app_id == p.app {
            String::new()
        } else {
            format!("[{}] ", esc(&i.app_id))
        };
        let _ = writeln!(out, "  - {by}{}{undo}", esc(&i.preview.summary));
    }
    if !p.starts.is_empty() {
        let _ = writeln!(
            out,
            "还会启动这些应用，它们会做什么没有预演：{}",
            esc(&p.starts.join("、"))
        );
    }
    list(&mut out, "预演中失败或被拒绝的请求", &p.problems);
    if let Some(s) = &p.app_says {
        let _ = writeln!(out, "应用说：{}", esc(s));
    }
    match &p.error {
        Some(e) => {
            let _ = writeln!(out, "预演失败，不能确认：{}", inline_or_block(e));
        }
        None => {
            let then = if p.enables { "并启用" } else { "" };
            let _ = writeln!(
                out,
                "还没有执行。确认后只执行上面这些{then}：wishledger confirm {}",
                p.id
            );
        }
    }
    clean(out.trim_end())
}

fn executed(r: &ExecutionResult) -> String {
    let mut out = format!("运行 {}：完成 {} 项\n", r.run_id, r.done.len());
    for d in &r.done {
        let _ = writeln!(out, "  - {}", esc(d));
    }
    let skipped: Vec<_> = r
        .skipped
        .iter()
        .map(|s| format!("{}：{}", s.summary, s.reason))
        .collect();
    list(&mut out, "没有做，请自己看一下", &skipped);
    list(&mut out, "删除了已空的目录", &r.removed_dirs);
    if r.enabled {
        out.push_str("应用已启用，会按 trigger 继续运行；不想让它再做就停用它\n");
    }
    clean(out.trim_end())
}

fn flag(f: &Flag) -> &'static str {
    match f {
        Flag::Failed => "失败",
        Flag::Denied => "被拒绝",
        Flag::RequestFailed => "有请求失败",
        Flag::Unknown => "结果未知",
        Flag::Paused => "已暂停",
        Flag::FirstSeen => "首次",
    }
}

fn entry(e: &TimelineEntry) -> String {
    let id = e.run_id.map_or(String::new(), |i| i.to_string());
    let kind = match e.kind {
        EntryKind::Run | EntryKind::Notice | EntryKind::Preview => "",
        EntryKind::Plan => "[执行计划] ",
        EntryKind::Undo => "[撤销] ",
    };
    let mut out = format!(
        "{id:>6}  {}  {}：{kind}{}",
        time(e.time),
        named(&e.app_name, &e.app_id),
        esc(&e.summary)
    );
    if let Some(by) = &e.requested_by {
        let _ = write!(out, "（应 {} 的请求）", esc(by));
    }
    if e.merged > 1 {
        let _ = write!(out, "（{} 次", e.merged);
        if e.net_reads > 0 {
            let _ = write!(out, "，共读取网页 {} 次", e.net_reads);
        }
        out.push('）');
    }
    if !e.flags.is_empty() {
        let f: Vec<_> = e.flags.iter().map(flag).collect();
        let _ = write!(out, "【{}】", f.join("、"));
    }
    if e.undoable > 0 {
        let _ = write!(out, " 可撤销 {}", e.undoable);
    }
    if e.undone > 0 {
        let _ = write!(out, " 已撤销 {}", e.undone);
    }
    if let Some(e) = &e.error {
        let _ = write!(
            out,
            "\n        {}",
            esc(e.lines().next().unwrap_or_default())
        );
    }
    out
}

fn operation(o: &Operation) -> String {
    let status = match o.status {
        OperationStatus::Succeeded if o.undone_by.is_some() => "已撤销",
        OperationStatus::Succeeded => "完成",
        OperationStatus::Previewed => "只预演",
        OperationStatus::Denied => "拒绝",
        OperationStatus::Failed => "失败",
        OperationStatus::NotExecuted => "没有执行",
        OperationStatus::Unknown => "未知",
        OperationStatus::InProgress => "进行中",
    };
    let mut out = format!(
        "{:>6}  {status}  {}  {}",
        o.request_id,
        esc(&o.capability),
        esc(&o.summary)
    );
    if let Some(b) = &o.basis {
        let _ = write!(out, "\n        依据：{}", esc(b));
    }
    for a in &o.asked {
        let _ = write!(out, "\n        {}", asked(a));
    }
    if let Some(r) = &o.reason {
        let _ = write!(out, "\n        应用说的原因：{}", esc(r));
    }
    if let Some(e) = &o.error {
        let _ = write!(out, "\n        {}", inline_or_block(e));
    }
    if !o.omitted.is_empty() {
        let what = esc(&o.omitted.join("、"));
        let _ = write!(
            out,
            "\n        较大，没有显示：{what}（export --contents 里有）"
        );
    }
    out
}

/// 询问过谁和答复。LLM 的话要标明是解读。
pub fn asked(a: &Asked) -> String {
    let answer = match a.answer {
        Answer::Allow => "允许",
        Answer::Deny => "拒绝",
        Answer::Unsure => "拿不准",
        Answer::NoAnswer => "没有答复",
    };
    let why = if a.reason.is_empty() {
        String::new()
    } else {
        format!("：{}", esc(&a.reason))
    };
    if a.capability == ASK_LLM {
        let model = esc(a.model.as_deref().unwrap_or("未知模型"));
        format!("询问 LLM（{model}，只是解读，可能有误）：{answer}{why}")
    } else {
        format!("询问用户：{answer}{why}")
    }
}

pub fn approval(p: &PendingApproval) -> String {
    approval_in(p, crate::terminal::width())
}

fn approval_in(p: &PendingApproval, width: usize) -> String {
    let left = (p.expires - p.since) / 1000;
    let mut out = format!("{:>6}  {} 请求 {}", p.id, esc(&p.app), esc(&p.capability));
    let text = |s: &str| {
        let (lines, special) = exact(s);
        let shown: Vec<_> = lines.iter().map(|l| format!("\n        | {l}")).collect();
        let note = if special {
            "（有看不见的字符，已写成 \\u{…} 等；原有的 \\ 写成两个）"
        } else {
            ""
        };
        format!("共 {} 行{note}：{}", lines.len(), shown.concat())
    };
    let _ = write!(out, "：{}", esc(&p.summary));
    let places = p.resources.iter().map(|r| match r {
        Resource::Path(s) | Resource::Domain(s) | Resource::Event(s) => esc(s),
    });
    for r in places {
        let _ = write!(out, "\n        实际位置：{r}");
    }
    if p.detail.is_empty() {
        for (k, v) in p.args.as_object().into_iter().flatten() {
            let v = v.as_str().map_or_else(|| v.to_string(), str::to_string);
            let _ = write!(out, "\n        {}，{}", esc(k), text(&v));
        }
    } else {
        let detail = p.detail.trim_end_matches('\n');
        let _ = write!(out, "\n        改动，{}", text(detail));
    }
    if p.truncated {
        out.push_str("\n        内容太长，上面的不完整，所以不能批准，只能拒绝");
    }
    let _ = write!(out, "\n        为什么问：{}", esc(&p.basis));
    if let Some(r) = &p.reason {
        let _ = write!(out, "\n        对方说的原因：{}", esc(r));
    }
    for a in &p.asked {
        let _ = write!(out, "\n        {}", asked(a));
    }
    let approve = if p.truncated {
        String::new()
    } else {
        format!("批准：wishledger approve {} {}；", p.id, p.digest)
    };
    let _ = write!(
        out,
        "\n        {} 起等 {left} 秒；{approve}拒绝：wishledger reject {} {}",
        time(p.since),
        p.id,
        p.digest
    );
    fold(&clean(&out), width)
}

fn run_detail(d: &RunDetail) -> String {
    let mut out = entry(&d.entry);
    let _ = write!(out, "\n原因：{}", esc(&d.cause));
    if let Some(v) = d.entry.app_version {
        let _ = write!(out, "；应用版本 {v}");
    }
    if let Some(s) = &d.entry.app_says {
        let _ = write!(out, "\n应用说：{}", inline_or_block(s));
    }
    for o in &d.operations {
        let _ = write!(out, "\n{}", operation(o));
    }
    if let Some(e) = &d.entry.error {
        let _ = write!(out, "\n错误：{}", inline_or_block(e));
    }
    if let Some(l) = &d.logs {
        let _ = write!(out, "\n应用的日志：{}", block(l));
    }
    clean(out.trim_end())
}

pub fn next_step(a: &AppInfo) -> String {
    let app = &a.app;
    let step = match a.next_step {
        None => return format!("{}：没有待启用的版本", named(&a.name, app)),
        Some(NextStep::FillSettings) => {
            format!(
                "先填必填的设置：wishledger settings {app} 查看，wishledger settings {app} 名字=值 修改"
            )
        }
        Some(NextStep::ConfirmPermissions) => {
            format!("看过权限后确认：wishledger permissions {app} --confirm")
        }
        Some(NextStep::Preview) => format!("预演：wishledger preview {app}"),
        Some(NextStep::ConfirmPlan) => {
            format!("确认刚才预演的计划；忘了内容就重新预演：wishledger preview {app}")
        }
    };
    clean(&format!("下一步：{step}"))
}

fn app(a: &AppInfo) -> String {
    let status = match a.status {
        AppStatus::Enabled => "启用",
        AppStatus::Disabled => "停用",
        AppStatus::Paused => "已暂停",
        AppStatus::NotEnabledYet => "从未启用",
    };
    let mut out = format!("{}：{status}", named(&a.name, &a.app));
    if let Some(c) = &a.active {
        let _ = write!(out, "，版本 {}", c.version);
    }
    if let Some(r) = &a.paused_reason {
        let _ = write!(
            out,
            "\n  暂停原因：{}\n  恢复：wishledger enable {}",
            esc(r),
            a.app
        );
    }
    if a.failures > 0 {
        let e = a.last_error.as_deref().unwrap_or_default();
        let _ = write!(
            out,
            "\n  连续失败 {} 次：{}",
            a.failures,
            esc(e.lines().next().unwrap_or_default())
        );
    }
    if let Some(p) = &a.pending {
        let _ = write!(out, "\n  待启用：版本 {}。{}", p.version, next_step(a));
    }
    clean(&out)
}

fn examples(v: &[ExampleResult]) -> String {
    if v.is_empty() {
        return "没有例子".into();
    }
    v.iter()
        .map(|e| {
            if e.problems.is_empty() {
                format!("例子通过：{}", esc(&e.name))
            } else {
                let p: Vec<_> = e.problems.iter().map(|p| esc(p)).collect();
                format!("例子不通过：{}\n  {}", esc(&e.name), p.join("\n  "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn rule(r: &Rule) -> String {
    let s = &r.spec;
    let outcome = match &s.outcome {
        Outcome::Allow => "允许".to_string(),
        Outcome::Deny => "拒绝".into(),
        Outcome::Ask { capability } if capability == ASK_LLM => "询问 LLM".into(),
        Outcome::Ask { .. } => "询问用户".into(),
    };
    let mut out = format!("{:>4}  {outcome}", r.id);
    let mut add = |k: &str, v: String| {
        if !v.is_empty() {
            let _ = write!(out, "  {k} {}", esc(&v));
        }
    };
    add("应用", s.app.clone().unwrap_or_default());
    add("能力", s.capability.clone().unwrap_or_default());
    add("目录", s.folders.join("、"));
    add("域名", s.domains.join("、"));
    add("说明", s.note.clone());
    out
}

fn lines<T>(items: &[T], f: impl Fn(&T) -> String, empty: &str) -> String {
    if items.is_empty() {
        return empty.into();
    }
    clean(&items.iter().map(f).collect::<Vec<_>>().join("\n"))
}

pub fn response(r: &Response) -> String {
    match r {
        Response::Done => "好了".into(),
        Response::Checked(c) => clean(&examples(&c.examples)),
        Response::Installed(i) => {
            let same = if i.review.needs_confirmation {
                ""
            } else {
                "（权限和正在用的版本相同，不用再确认）"
            };
            clean(&format!(
                "已安装，还没有启用{same}\n{}",
                examples(&i.examples)
            ))
        }
        Response::Permissions(p) => permissions(p),
        Response::Plan(p) => plan(p),
        Response::Executed(e) => executed(e),
        Response::Settings(s) => lines(
            s,
            |s| {
                let need = if s.spec.required { "，必填" } else { "" };
                let mut out = format!(
                    "{} = {}\n  {}{need}",
                    s.key,
                    esc(s.value.as_deref().unwrap_or("（没填）")),
                    esc(&s.spec.title)
                );
                if !s.spec.description.is_empty() {
                    let _ = write!(out, "。{}", esc(&s.spec.description));
                }
                if s.value != s.active_value {
                    let _ = write!(
                        out,
                        "\n  正在用的值：{}",
                        esc(s.active_value.as_deref().unwrap_or("（无）"))
                    );
                }
                out
            },
            "没有设置",
        ),
        Response::Triggered(d) | Response::Run(d) => run_detail(d),
        Response::Timeline(t) => lines(t, entry, "还没有历史"),
        Response::Rules(r) => lines(r, rule, "没有规则"),
        Response::RuleAdded { rule: r, notice } => clean(&match notice {
            Some(n) => format!("{}\n注意：{}", rule(r), esc(n)),
            None => rule(r),
        }),
        Response::Approvals(a) => lines(a, approval, "没有等你批准的请求"),
        Response::LlmConfig { config, is_default } => clean(&format!(
            "审批时询问 LLM 用的命令{}：\n  {}",
            if *is_default { "（默认）" } else { "" },
            config
                .command
                .iter()
                .map(|a| if a.is_empty() || a.contains(char::is_whitespace) {
                    format!("{a:?}")
                } else {
                    esc(a)
                })
                .collect::<Vec<_>>()
                .join(" ")
        )),
        Response::Apps(a) => lines(a, app, "没有应用"),
        Response::App(a) => app(a),
        Response::Versions(v) => lines(
            v,
            |v| {
                let mark = match (v.active, v.pending) {
                    (true, _) => "  正在用",
                    (_, true) => "  待启用",
                    _ => "",
                };
                format!(
                    "{:>4}  {}  {}{mark}",
                    v.version,
                    time(v.installed_at),
                    esc(&v.manifest.name)
                )
            },
            "没有版本",
        ),
        Response::Problems(p) => lines(
            p,
            |p| {
                let run = p.run_id.map_or(String::new(), |r| format!("（运行 {r}）"));
                format!("{}：{}{run}", esc(&p.app), esc(&p.text))
            },
            "没有需要留意的事",
        ),
        Response::Records(r) => format!("{} 条记录", r.len()),
        Response::HistoryDeleted { records } => format!("删除了 {records} 条记录"),
        Response::Types { typescript, .. } => typescript.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_stays_valid_and_equal() {
        let v = serde_json::json!({"a\u{202e}": "一\u{2028}\u{9b}\n\u{e0001}"});
        let text = json_text(&serde_json::to_string_pretty(&v).unwrap());
        assert!(!text.contains(['\u{202e}', '\u{2028}', '\u{9b}', '\u{e0001}']));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap(), v);
    }

    #[test]
    fn multi_line_content_is_marked_on_every_line() {
        assert_eq!(block("a\r\nb\n"), "\n        | a\\r\n        | b");
    }

    fn pending(body: &str) -> PendingApproval {
        serde_json::from_value(serde_json::json!({
            "id": 7, "run_id": 1, "app": "x", "capability": "notify",
            "args": {"body": body}, "summary": "通知", "detail": "",
            "resources": [], "basis": "规则 1", "reason": null, "asked": [],
            "since": 0, "expires": 300_000, "digest": "d", "truncated": false,
        }))
        .unwrap()
    }

    /// 审批时显示的和执行的逐字一致，也冒充不了别的行。
    #[test]
    fn approval_shows_the_exact_content() {
        let show = |c: &str| approval_in(&pending(c), 80);
        let t = show("a\tb");
        assert!(t.contains("| a\\tb") && t.contains("看不见的字符"), "{t}");
        // 换行、很多空格都不能让伪造的内容看起来像另一项
        let fake = "    12  x（notify）：通知：你好";
        for c in [
            format!("evil;:{}{fake}", "\n".repeat(61)),
            format!("evil;:{}{fake}", " ".repeat(500)),
        ] {
            let t = show(&c);
            let line = t.lines().find(|l| l.contains("你好")).unwrap();
            assert!(
                line.starts_with("        | ") || line.starts_with("        : "),
                "{t}"
            );
        }
        assert!(show(&"a\n".repeat(61)).contains("共 62 行"));
        let mut p = pending("x");
        p.truncated = true;
        let t = approval_in(&p, 80);
        assert!(
            t.contains("只能拒绝") && !t.contains("wishledger approve"),
            "{t}"
        );
    }
}
