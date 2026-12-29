//! `wishledger fix`：看一次运行为什么失败、会把什么发给模型，再开始修。

use std::io::IsTerminal;

use wishledger_core::{
    Command, Response,
    failure::{Failure, Place},
    wish::fix::{FixCheck, RunFix},
};

use crate::{Client, UNEXPECTED, print, show, terminal, wish};

#[derive(clap::Args)]
pub struct FixArgs {
    /// 运行的编号，在 timeline 里
    run: i64,
    /// 你的说明；没有失败、但结果不对的运行要写明哪里不对
    #[arg(default_value = "")]
    text: String,
    /// 带上哪些材料，编号用逗号隔开，如 error,logs,op:12；写 none 是都不带。默认只带出错信息
    #[arg(long, value_delimiter = ',')]
    with: Option<Vec<String>>,
    /// 只看为什么失败、有哪些材料和它们的全文，不开始
    #[arg(long)]
    show: bool,
    /// 看过要发的内容了，不再问；不在终端里运行时必须写
    #[arg(long)]
    agree: bool,
    /// 知道多半不是代码的错，还是要让模型改
    #[arg(long)]
    anyway: bool,
    /// 不等做完就返回；常驻进程在运行时才有用
    #[arg(long)]
    no_wait: bool,
}

/// 原因和该怎么办，一两行。
pub fn failure(f: &Failure, app: &str) -> String {
    let mut out = format!("推测的原因：{}", show::esc(&f.reason));
    if let Some(a) = &f.advice {
        out += &format!("\n该怎么办：{}", show::esc(a));
    }
    // 应用的名字也可能是乱写的，不合格的不放进命令
    out += &match &f.go {
        Some(Place::Settings) if show::plain(app) => format!("\n  wishledger settings {app}"),
        Some(Place::Models) => "\n  wishledger models".into(),
        Some(Place::Permissions(app)) if show::plain(app) => {
            format!("\n  wishledger permissions {app}")
        }
        Some(Place::Rules) => "\n  wishledger rules".into(),
        Some(Place::Approvals) => "\n  wishledger unanswered".into(),
        Some(Place::Run(run)) => format!("\n  wishledger run {run}"),
        _ => String::new(),
    };
    out
}

pub fn fixes(v: &[RunFix]) -> String {
    let all: Vec<_> = (v.iter())
        .map(|f| match f.version {
            Some(n) => format!("许愿 {}（做出了版本 {n}）", f.wish),
            None => format!("许愿 {}", f.wish),
        })
        .collect();
    format!("为它让模型修过：{}", all.join("、"))
}

/// 要发的和可以选的。`full`：连同全文。
pub fn check(c: &FixCheck, with: &[String], full: bool) -> String {
    let mut out = format!(
        "修 {} 的运行 {}（版本 {}）",
        show::named(&c.app_name, &c.app),
        c.run,
        c.version
    );
    if let Some(f) = &c.failure {
        out += &format!("\n{}", failure(f, &c.app));
    }
    if !c.fixes.is_empty() {
        out += &format!("\n{}", fixes(&c.fixes));
    }
    if let Some(b) = &c.blocked {
        out += &format!("\n现在不能修：{}", show::esc(b));
    }
    out += &format!(
        "\n会{}：\n  应用的清单、代码和例子（wishledger source 可以看）\n  这次运行做了哪些操作、结果怎样：{}",
        show::esc(&c.who),
        show::block(&c.always)
    );
    out += "\n可以选的材料（[x] 是要发的）：";
    for p in &c.parts {
        let mark = if with.contains(&p.id) { "x" } else { " " };
        out += &format!("\n  [{mark}] {}：{}", show::esc(&p.id), show::esc(&p.name));
        if let Some(s) = &p.summary {
            out += &format!("；{}", show::esc(s));
        }
        match &p.missing {
            Some(m) => out += &format!("（{}）", show::esc(m)),
            None if full || with.contains(&p.id) => out += &show::block(&p.text),
            None => out += &format!("（{} 字节）", p.text.len()),
        }
    }
    if c.more > 0 {
        out += &format!("\n  还有 {} 个请求没有列出来，不会发它们的内容", c.more);
    }
    show::clean(&out)
}

pub fn run(c: &Client, args: FixArgs, json: bool) -> Result<(), String> {
    let r = c.run(Command::CheckFix { run: args.run })?;
    let Response::FixCheck(f) = &r else {
        return Err(UNEXPECTED.into());
    };
    let with: Vec<String> = match &args.with {
        Some(w) => (w.iter().filter(|x| *x != "none").cloned()).collect(),
        None => (f.parts.iter().filter(|p| p.chosen))
            .map(|p| p.id.clone())
            .collect(),
    };
    if args.show {
        if json {
            return print(&r, true);
        }
        println!("{}", check(f, &with, true));
        return Ok(());
    }
    if let Some(b) = &f.blocked {
        return Err(format!("现在不能修：{b}"));
    }
    if f.failure.as_ref().is_some_and(|x| !x.code) && !args.anyway {
        let why = f
            .failure
            .as_ref()
            .map_or(String::new(), |x| failure(x, &f.app));
        return Err(format!(
            "多半不是代码的错，改代码会白花钱。\n{why}\n还是要改的话，加上 --anyway"
        ));
    }
    if !f.failed && args.text.trim().is_empty() {
        return Err(
            "这次运行没有失败；要写明哪里不对，如 wishledger fix 运行 \"价格应该按分算\"".into(),
        );
    }
    let mut text = check(f, &with, false);
    if let Some(r) = &f.reminder {
        text = format!("提醒：{r}\n{text}");
    }
    if !args.agree {
        if !std::io::stdin().is_terminal() {
            return Err(format!("{text}\n同意发送的话加上 --agree 再运行一次"));
        }
        if !terminal::ask_yes(&text, "把标了 [x] 的发给模型，开始修吗？可能产生费用")
        {
            return Ok(());
        }
    }
    if !wish::agree(c, args.agree)? {
        return Ok(());
    }
    let w = c.run(Command::Fix {
        run: args.run,
        text: args.text,
        with,
        to: f.to.clone(),
        digest: f.digest.clone(),
        anyway: args.anyway,
    })?;
    wish::follow(c, wish::wish(w)?, args.no_wait, json)
}
