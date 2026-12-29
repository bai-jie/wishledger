//! `wishledger explain`：让模型解释一个应用，或回答关于它的问题。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    explain::{
        ExplainAsk, ExplainInfo, Explanation, ExplanationStatus, LineRange, PermissionFact, Undo,
    },
    review::PermissionReview,
    switches::chosen_lines,
};

use crate::{
    Client, UNEXPECTED, print,
    show::{self, clean, esc, inline_or_block},
    terminal,
};

#[derive(clap::Args)]
pub struct ExplainArgs {
    app: String,
    /// 关于它的问题；不写就解释整个应用
    question: Option<String>,
    /// 问的是代码里的这几行，如 3-9；有几份代码时写 main:3-9
    #[arg(long, requires = "question")]
    lines: Option<String>,
    /// 只解释和正在用的版本（没有则和上一个版本）比改了哪里
    #[arg(long, conflicts_with = "question")]
    changes: bool,
    /// 解释过也重新问一次
    #[arg(long, conflicts_with = "question")]
    again: bool,
    /// 已经知道代码会发给模型服务，不再提示
    #[arg(long)]
    agree: bool,
}

fn line_range(s: &str) -> Result<LineRange, String> {
    let (file, rest) = s.split_once(':').unwrap_or(("main", s));
    let (from, to) = rest.split_once('-').unwrap_or((rest, rest));
    let n = |x: &str| {
        x.parse()
            .map_err(|_| "--lines 要写成 3-9 或 main:3-9".to_string())
    };
    Ok(LineRange {
        file: file.into(),
        from: n(from)?,
        to: n(to)?,
    })
}

pub fn run(c: &Client, args: ExplainArgs, json: bool) -> Result<(), String> {
    let read = Command::Explanations {
        app: args.app.clone(),
    };
    let Response::Explanations(info) = c.run(read)? else {
        return Err(UNEXPECTED.into());
    };
    let ask = match (args.question, args.changes) {
        (Some(text), _) => ExplainAsk::Question {
            text,
            lines: args.lines.as_deref().map(line_range).transpose()?,
        },
        (None, true) => ExplainAsk::Changes,
        (None, false) => ExplainAsk::Overview,
    };
    if !json {
        let app = args.app.clone();
        let Response::Permissions(review) = c.run(Command::Permissions { app, active: false })?
        else {
            return Err(UNEXPECTED.into());
        };
        println!("{}", facts(&info, &review));
    }
    // 解释过就不再花钱
    let old = (info.explanations.iter().rev())
        .find(|x| x.ask == ask && x.status == ExplanationStatus::Done && x.from_is(&info));
    let kept = args.again && old.is_some();
    if let Some(x) = old.filter(|_| !args.again && !matches!(ask, ExplainAsk::Question { .. })) {
        print(&Response::Explanation(Box::new(x.clone())), json)?;
        if !json {
            println!("（以前解释过的；--again 重新问一次）");
        }
        return Ok(());
    }
    let Some(to) = info.to else {
        return Err(format!(
            "{}：\n  wishledger models add-service <接口地址>\n  wishledger models add <模型服务> <模型>",
            show::esc(&info.notice)
        ));
    };
    if !args.agree {
        if !std::io::stdin().is_terminal() {
            return Err(format!(
                "{}\n同意的话加上 --agree 再运行一次",
                esc(&info.notice)
            ));
        }
        if !terminal::ask_yes(&esc(&info.notice), "继续吗？") {
            return Ok(());
        }
    }
    if !json {
        eprintln!("正在问模型，一般要十几秒…");
    }
    let r = c.run(Command::Explain {
        app: args.app,
        version: info.version,
        to,
        ask,
    })?;
    let failed = matches!(&r, Response::Explanation(x) if x.status == ExplanationStatus::Failed);
    print(&r, json)?;
    match failed {
        true if kept => Err("没有答成；上一次的解释还在，不加 --again 就能看".into()),
        true => Err("没有答成".into()),
        false => Ok(()),
    }
}

/// 系统确认的，和模型说的分开。
fn facts(i: &ExplainInfo, r: &PermissionReview) -> String {
    let mut out = format!(
        "{} 版本 {}{}\n系统确认的（从清单和设置得出）：",
        show::named(&i.name, &i.app),
        i.version,
        if i.pending { "，还没有启用" } else { "" }
    );
    if i.permissions.is_empty() {
        out.push_str("\n  没有申请任何权限");
    }
    for p in &i.permissions {
        let _ = write!(out, "\n  {}", fact(p, r));
    }
    for t in chosen_lines(r) {
        let _ = write!(out, "\n  你收紧了 {}", esc(&t));
    }
    for t in &r.triggers {
        let _ = write!(out, "\n  运行：{}", esc(t));
    }
    for t in &r.risks {
        let _ = write!(out, "\n  注意：{}", esc(t));
    }
    for t in &r.missing_settings {
        let _ = write!(out, "\n  还不能用，先填好设置：{}", esc(t));
    }
    let _ = write!(
        out,
        "\n  做过什么：wishledger timeline --app {}",
        esc(&i.app)
    );
    clean(&out)
}

/// 能用在哪里，看确认权限时的那一行；还没有选的不在那里。
fn fact(p: &PermissionFact, r: &PermissionReview) -> String {
    let undo = match p.undo {
        Undo::Nothing => "只是看",
        Undo::Yes => "能撤销",
        Undo::No => "不能撤销",
        Undo::Depends => "能不能撤销看那个应用",
    };
    let start = format!("{}（", p.name);
    let line = r.permissions.iter().find(|l| l.starts_with(&start));
    match line {
        Some(l) => format!("{}。{undo}", esc(l)),
        None => format!("{}（{}）。{undo}", esc(&p.name), esc(&p.description)),
    }
}

fn at(lines: &[LineRange]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let all: Vec<_> = (lines.iter())
        .map(|l| {
            let file = match l.file.as_str() {
                "main" => String::new(),
                f => format!("{} ", esc(f)),
            };
            match l.from == l.to {
                true => format!("{file}{}", l.from),
                false => format!("{file}{}-{}", l.from, l.to),
            }
        })
        .collect();
    format!("（第 {} 行）", all.join("、"))
}

pub fn explanation(x: &Explanation) -> String {
    let mut out = match &x.ask {
        ExplainAsk::Overview => "模型的解释".to_string(),
        ExplainAsk::Changes => format!("模型说的和版本 {} 的不同", x.from.unwrap_or(0)),
        ExplainAsk::Question { text, lines } => {
            let lines: Vec<_> = lines.iter().cloned().collect();
            format!("你问{}：{}\n模型的回答", at(&lines), inline_or_block(text))
        }
    };
    let _ = write!(
        out,
        "（{}{}；可能有错）：",
        esc(x.model.as_deref().unwrap_or("未知模型")),
        x.cost.as_ref().map_or(String::new(), |c| format!(
            "，{}",
            crate::models::cost(c, "估算")
        ))
    );
    for p in &x.problems {
        let _ = write!(out, "\n  注意，系统核对出：{}", esc(p));
    }
    if let Some(s) = &x.said {
        for w in &s.warnings {
            let _ = write!(out, "\n  它提醒，代码里有这样的文字：{}", esc(w));
        }
        let _ = write!(out, "\n  {}", inline_or_block(&s.summary));
        for (i, p) in s.sections.iter().enumerate() {
            let _ = write!(
                out,
                "\n  {}. {}{}：{}",
                i + 1,
                esc(&p.title),
                at(&p.lines),
                inline_or_block(&p.text)
            );
        }
        for p in &s.permissions {
            let _ = write!(
                out,
                "\n  权限 {}{}：{}",
                esc(&p.name),
                at(&p.lines),
                inline_or_block(&p.text)
            );
        }
        if let Some(c) = &s.change {
            // 模型写的话不拼进命令：复制到终端里，`$(…)` 之类会被执行
            let _ = write!(
                out,
                "\n  想改的话，可以这样说：{}\n  运行下面这条，再把那句话贴进去：\n    wishledger wish --app {}",
                esc(c),
                esc(&x.app)
            );
        }
    }
    if let Some(t) = &x.plain {
        out += &show::block(t);
    }
    if let Some(e) = &x.error {
        let _ = write!(out, "\n  没有答成：{}", inline_or_block(e));
    }
    clean(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 模型写的话里可能有 `$(…)`：不能出现在要用户复制的命令里。
    #[test]
    fn the_suggested_change_is_not_part_of_a_command() {
        let x = serde_json::from_value(serde_json::json!({
            "id": 1, "app": "a", "version": 1, "ask": "overview", "from": null, "status": "done",
            "said": {"summary": "它", "sections": [], "permissions": [], "warnings": [],
                "change": "改成$(touch /tmp/x)`id`”; id #"},
            "plain": null, "problems": [], "to": "x", "model": "m", "cost": null, "error": null,
            "started": 0, "ended": 0
        }))
        .unwrap();
        let text = explanation(&x);
        assert!(text.contains("可以这样说：改成$(touch"), "{text}");
        for l in text.lines().filter(|l| l.contains("wishledger ")) {
            assert_eq!(l.trim(), "wishledger wish --app a");
        }
    }
}
