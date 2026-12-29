//! `wishledger permissions --set`：收紧一条权限，或放回“允许”。`wishledger contracts`：看约定。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    agent::AGENT,
    approver::{Choice, Outcome},
    auto_allowed::{AgreedHow, AutoAllowed, AutoItem, AutoWhat, Really},
    contract::{Contract, ContractField},
    manifest::PermissionItem,
    switches::PermissionEntry,
};

use crate::{
    Client, UNEXPECTED,
    show::{self, block, clean, esc, plain},
    terminal,
};

#[derive(clap::Subcommand)]
pub enum ContractAction {
    /// 看一种能力会交出去什么、拿回来什么、哪些不记账
    Show {
        /// 能力，如 fs.read、docx.text@1
        capability: String,
        /// 对哪个应用来说：问模型记不记内容，每个应用可以不同；别的应用实现的能力，看它带的那一份
        #[arg(long)]
        app: Option<String>,
    },
    /// 给自己写的应用放一份约定，并写好类型声明：先找 wishledger 定的，再找装着的应用里的
    Add {
        /// 应用目录
        dir: std::path::PathBuf,
        /// 能力，如 docx.text@1
        name: String,
        /// 找到几份不同的时选哪一份：写校验和的开头
        #[arg(long)]
        pick: Option<String>,
    },
}

fn choice(s: &str) -> Result<Choice, String> {
    Ok(match s {
        "allow" => Choice::Allow,
        "ask" => Choice::Ask,
        "deny" => Choice::Deny,
        _ => return Err(format!("{s:?} 要写成 allow、ask（每次问我）或 deny")),
    })
}

/// 放进命令里给用户复制的参数。
fn quoted(s: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./:@~*".contains(c);
    match !s.is_empty() && s.chars().all(safe) && !s.contains('*') {
        true => s.into(),
        false => format!("'{}'", esc(s).replace('\'', r"'\''")),
    }
}

/// 看约定的命令里写明是哪个应用：问模型时记不记内容，每个应用可以不同。
pub fn of_app(app: &str) -> String {
    match plain(app) && app != AGENT {
        true => format!(" --app {app}"),
        false => String::new(),
    }
}

/// 要直接执行的命令；用户没有同意就返回 None。
pub fn set(
    c: &Client,
    app: String,
    key: &str,
    to: &str,
    yes: bool,
    json: bool,
) -> Result<Option<Command>, String> {
    let to = choice(to)?;
    let of = PermissionItem::from(key);
    let mut entry: Option<PermissionEntry> = None;
    // 待启用的版本里没有的，可能在正在用的版本里
    for active in [false, true] {
        let command = Command::Permissions {
            app: app.clone(),
            active,
        };
        match c.run(command) {
            Ok(Response::Permissions(r)) => {
                entry = entry.or(r.items.into_iter().find(|e| e.of == of));
            }
            Ok(_) => return Err(UNEXPECTED.into()),
            // 应用已经卸载，还留着开关：可以去掉，由核心核对
            Err(e) if !active && to != Choice::Allow => return Err(e),
            Err(_) => {}
        }
    }
    let command = Command::SetPermission {
        app: app.clone(),
        of,
        choice: to,
        seen: entry.as_ref().and_then(|e| e.seen.clone()),
    };
    let Some(e) = entry else {
        // 不在清单里的只能去掉，由核心核对
        return Ok(Some(command));
    };
    if to != Choice::Allow {
        let notes = if to == Choice::Ask {
            &e.if_ask
        } else {
            &e.if_deny
        };
        if !json && e.choices.contains(&to) {
            for n in notes {
                println!("{}", esc(n));
            }
        }
        return Ok(Some(command));
    }
    if e.choice == Choice::Allow || yes {
        return Ok(Some(command));
    }
    let mut text = format!(
        "“{}”现在是“{}”。放回“允许”，它就能直接做，不再问你。",
        name(&e),
        e.choice.title()
    );
    if let Some(s) = &e.other_scope {
        let _ = write!(text, "\n{OTHER}{}，也一起放开。", esc(s));
    }
    if !e.opens.is_empty() {
        text += "\n注意，放回以后可能会：";
        for o in &e.opens {
            let _ = write!(text, "\n  - {}", esc(o));
        }
    }
    let text = clean(&text);
    if json || !std::io::stdin().is_terminal() {
        eprintln!("{text}\n还没有改。确定的话加上 --yes 再运行一次");
        return Ok(None);
    }
    Ok(terminal::ask_yes(&text, "放回“允许”吗？").then_some(command))
}

const OTHER: &str = "正在用的和待启用的版本里，这一条管的地方不一样，另一处是：";

fn name(e: &PermissionEntry) -> String {
    let scope = match &e.scope {
        Some(s) => format!("：{}", esc(s)),
        None if e.unset => "：设置还没有填".into(),
        None => String::new(),
    };
    format!("{}{scope}", esc(&e.title))
}

/// 每一条权限：选了什么、为什么不能选、更严的规则，和看约定的命令。
pub fn entries(app: &str, all: &[PermissionEntry]) -> String {
    if all.is_empty() {
        return "没有申请任何权限\n".into();
    }
    let mut out = String::from("允许它做的：\n");
    let mut before = "";
    for e in all {
        let added = if e.added {
            "（新版本多要的）"
        } else {
            ""
        };
        let _ = writeln!(out, "  - [{}] {}{added}", e.choice.title(), name(e));
        if before != e.of.permission {
            let _ = writeln!(out, "      {}：{}", esc(&e.of.permission), esc(&e.about));
            if let Some((first, more)) = e.contracts.split_first() {
                let more = match more.is_empty() {
                    true => String::new(),
                    false => format!("（还有 {}）", esc(&more.join("、"))),
                };
                let (first, of) = (esc(first), of_app(app));
                let _ = writeln!(
                    out,
                    "      约定：wishledger contracts show {first}{of}{more}"
                );
            }
        }
        before = &e.of.permission;
        if let Some(s) = &e.other_scope {
            let _ = writeln!(out, "      {OTHER}{}", esc(s));
        }
        for s in &e.stricter {
            let _ = writeln!(out, "      {}", esc(&s.text));
        }
        match &e.fixed {
            Some(why) => {
                let _ = writeln!(out, "      不能单独关：{}", esc(why));
            }
            None if plain(app) => {
                let _ = writeln!(out, "      哪一条：{}", quoted(&e.key));
            }
            None => {}
        }
    }
    if plain(app) {
        let _ = writeln!(
            out,
            "收紧一条，马上生效：wishledger permissions {app} --set 哪一条 ask|deny|allow"
        );
    }
    out
}

fn fields(out: &mut String, all: &[ContractField], depth: usize) {
    for f in all {
        let optional = if f.optional { "，可以没有" } else { "" };
        let name = match &f.title {
            Some(t) => format!("{}（{}，", esc(t), esc(&f.name)),
            None => format!("{}（", esc(&f.name)),
        };
        let _ = write!(
            out,
            "\n{}{name}{}{optional}）{}",
            "  ".repeat(depth),
            esc(&f.kind),
            esc(&f.description)
        );
        if let Some(u) = &f.unrecorded {
            let _ = write!(out, "\n{}  {}", "  ".repeat(depth), esc(u));
        }
        fields(out, &f.fields, depth + 1);
    }
}

pub fn contract(c: &Contract) -> String {
    let mut out = format!("{}，{} 定的", esc(&c.capability), esc(&c.set_by));
    // 应用自己定的，名字、说明都是它说的：每行带竖线，不会当成系统说的
    let mut said = esc(&c.title);
    if !c.description.is_empty() {
        let _ = write!(said, "\n{}", esc(&c.description));
    }
    for (title, all) in [("交出去", &c.request), ("拿回来", &c.reply)] {
        let none = if all.is_empty() { "没有" } else { "" };
        let _ = write!(said, "\n{title}：{none}");
        fields(&mut said, all, 1);
    }
    for n in &c.notes {
        let _ = write!(said, "\n说明：{}", esc(n));
    }
    match c.own {
        true => {
            let _ = write!(out, "\n它自己说是：{}", block(&said));
        }
        false => {
            let _ = write!(out, "\n{said}");
        }
    }
    let _ = write!(out, "\n交给：{}", esc(&c.handled_by));
    for r in &c.remarks {
        let _ = write!(out, "\n{}", esc(r));
    }
    let raw = |v: &serde_json::Value| serde_json::to_string_pretty(v).unwrap_or_default();
    if let Some(s) = &c.sha256 {
        let _ = write!(out, "\n校验和：{}", esc(s));
    }
    for e in &c.examples {
        let _ = write!(
            out,
            "\n例子“{}”\n  请求：{}\n  回复：{}",
            esc(&e.name),
            block(&clip(&raw(&e.request))),
            block(&clip(&raw(&e.reply)))
        );
    }
    let _ = write!(
        out,
        "\n原始格式（JSON Schema）\n  请求：{}\n  回复：{}",
        block(&raw(&c.request_schema)),
        block(&raw(&c.reply_schema))
    );
    clean(&out)
}

/// 例子可能带着整个文件，只看开头。
fn clip(s: &str) -> String {
    match s.char_indices().nth(2000) {
        Some((i, _)) => format!("{}\n……（后面还有 {} 字节）", &s[..i], s.len() - i),
        None => s.into(),
    }
}

/// 不问就会做的一条，和怎样收回。
fn auto_item(app: Option<&str>, i: &AutoItem) -> String {
    let (what, undo) = match &i.what {
        AutoWhat::Rule { rule } => {
            let undo = match rule.spec.outcome {
                Outcome::Allow => format!("wishledger rules remove {}", rule.id),
                _ => format!("wishledger auto --ask {}", rule.id),
            };
            (show::rule(rule), undo)
        }
        AutoWhat::Files { dirs } => {
            let at = match dirs.is_empty() {
                true => String::new(),
                false => format!("（现在是 {}）", esc(&dirs.join("、"))),
            };
            (format!("在工作目录里读写文件{at}"), String::new())
        }
        AutoWhat::Commands { run, dir, .. } => (
            format!("agent（运行 {run}）在 {} 里执行任何命令", esc(dir)),
            String::new(),
        ),
        AutoWhat::WholeRun {
            request,
            run,
            name,
            about,
            ..
        } => (
            format!("{}（运行 {run}）：{}", esc(name), esc(about)),
            format!("wishledger auto --end-run {request}"),
        ),
        AutoWhat::Permission {
            key,
            title,
            scope,
            choices,
            ..
        } => {
            let to = match choices.contains(&Choice::Ask) {
                true => "ask",
                false => "deny",
            };
            let scope = scope.as_ref().map(|s| format!("：{}", esc(s)));
            (
                format!("{}{}", esc(title), scope.unwrap_or_default()),
                format!(
                    "wishledger permissions {} --set {} {to}",
                    app.unwrap_or_default(),
                    esc(key)
                ),
            )
        }
    };
    let how = match i.how {
        AgreedHow::Enabling => "启用时同意的",
        AgreedHow::Permission => "在权限里改回来的",
        AgreedHow::Rule => "你加的规则",
        AgreedHow::Approving => "批准时选的",
        AgreedHow::Starting => "启动 agent 时选的",
    };
    let since = match i.since {
        Some(t) => format!("{}，{how}", show::time(t)),
        None => format!("{how}，不知道是什么时候"),
    };
    let used = match (i.used.last, i.used.partial) {
        (Some(t), p) => format!(
            "最近 {}，24 小时内{} {} 次",
            show::time(t),
            if p { "至少" } else { "" },
            i.used.day
        ),
        (None, true) => "最近没有用过".into(),
        (None, false) => "还没有用过".into(),
    };
    let mut out = format!("  - {what}\n      {since}；{used}");
    for w in i.why.iter().chain(&i.partly) {
        out += &format!("\n      {}", esc(w));
    }
    out + &match &i.fixed {
        Some(why) => format!("\n      不能单独收回：{}", esc(why)),
        None => format!("\n      收回：{undo}"),
    }
}

pub fn auto(a: &AutoAllowed) -> String {
    let mut out = String::from("这些不问你就会做：");
    let mut part = |title: String, app: Option<&str>, items: &[AutoItem]| {
        if !items.is_empty() {
            let items: Vec<_> = items.iter().map(|i| auto_item(app, i)).collect();
            out += &format!("\n{title}\n{}", items.join("\n"));
        }
    };
    part("agent".into(), None, &a.agent);
    let decider = a.decider.as_deref().map(esc).unwrap_or_default();
    part(
        format!("交给模型决定的（由 {decider} 替你决定，它可能判断错；拿不准时才问你）"),
        None,
        &a.model,
    );
    part("只在这次运行里".into(), None, &a.running);
    for x in &a.apps {
        part(
            format!("应用 {}", show::named(&x.name, &x.app)),
            Some(&x.app),
            &x.items,
        );
    }
    match a.agent.is_empty() && a.model.is_empty() && a.running.is_empty() && a.apps.is_empty() {
        true => "没有不问你就会做的".into(),
        false => out,
    }
}
