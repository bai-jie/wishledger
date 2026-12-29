//! `wishledger uninstall`、`wishledger clear-data`：先说明会怎样，再确认。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    uninstall::{AppData, NeededBy, UninstallCheck},
};

use crate::{
    Client, UNEXPECTED,
    contents::{report, size},
    print,
    show::{self, clean, esc, named},
    terminal,
};

#[derive(clap::Args)]
pub struct UninstallArgs {
    app: String,
    /// 它的运行、许愿、解释的内容也一起删，只留下“发生过这件事”的记录；移动过的文件就不能再撤销
    #[arg(long)]
    contents: bool,
    /// 不再询问
    #[arg(long)]
    yes: bool,
}

#[derive(clap::Args)]
pub struct ClearArgs {
    app: String,
    /// 不再询问
    #[arg(long)]
    yes: bool,
}

#[derive(clap::Args)]
pub struct DiscardArgs {
    app: String,
    /// 从没启用过的应用就此卸载，不再询问
    #[arg(long)]
    yes: bool,
}

pub const LATER: &str = "确定的话加上 --yes 再运行一次";

/// 要直接执行的命令；用户没有同意就返回 None。
pub fn uninstall(c: &Client, a: UninstallArgs, json: bool) -> Result<Option<Command>, String> {
    let check = c.run(Command::CheckUninstall { app: a.app.clone() })?;
    let Response::UninstallCheck(u) = &check else {
        return Err(UNEXPECTED.into());
    };
    let command = Command::Uninstall {
        app: a.app,
        digest: u.digest.clone(),
        contents: a.contents,
    };
    if a.yes {
        return Ok(Some(command));
    }
    if json {
        print(&check, true)?;
        eprintln!("还没有卸载。{LATER}");
        return Ok(None);
    }
    let mut text = show::response(&check);
    text += &match a.contents {
        true => format!("\n内容也一起删：{}", report(&u.contents, false)),
        false => format!(
            "\n记录里的内容（包括它保存过的数据）留着；要一起删就加上 --contents，约 {}",
            size(u.contents.bytes)
        ),
    };
    if !std::io::stdin().is_terminal() {
        println!("{text}");
        eprintln!("还没有卸载。{LATER}");
        return Ok(None);
    }
    let yes = terminal::ask_yes(&text, "卸载它吗？不能恢复。");
    Ok(yes.then_some(command))
}

/// 从没启用过的，放弃就是卸载，同样先说明再问。
pub fn discard(c: &Client, a: DiscardArgs, json: bool) -> Result<Option<Command>, String> {
    let info = c.app(&a.app)?;
    let command = Command::DiscardPending {
        app: a.app.clone(),
        version: info.pending.as_ref().map(|p| p.version),
    };
    if a.yes || info.active.is_some() || info.pending.is_none() {
        return Ok(Some(command));
    }
    let check = c.run(Command::CheckUninstall { app: a.app })?;
    if json || !std::io::stdin().is_terminal() {
        print(&check, json)?;
        eprintln!("它从没启用过，放弃就是卸载。还没有放弃。{LATER}");
        return Ok(None);
    }
    let text = format!("它从没启用过，放弃就是卸载。\n{}", show::response(&check));
    let yes = terminal::ask_yes(&text, "放弃并卸载它吗？不能恢复。");
    Ok(yes.then_some(command))
}

pub fn clear(c: &Client, a: ClearArgs, json: bool) -> Result<Option<Command>, String> {
    let command = Command::ClearAppData { app: a.app.clone() };
    if a.yes {
        return Ok(Some(command));
    }
    let now = c.run(Command::AppData { app: a.app })?;
    let Response::AppData(d) = &now else {
        return Err(UNEXPECTED.into());
    };
    if json || !std::io::stdin().is_terminal() {
        print(&now, json)?;
        eprintln!("还没有清除。{LATER}");
        return Ok(None);
    }
    if d.items == 0 {
        print(&now, false)?;
        return Ok(None);
    }
    let text = format!(
        "{}\n清除后它就像刚装上时一样，没有保存过东西；设置和权限不变。以前对这些数据的改动也不能再撤销。\n\
         时间线的记录里还有它保存过的内容，要删就用 wishledger contents delete --app",
        data(d)
    );
    let yes = terminal::ask_yes(&text, "清除这些数据吗？不能恢复。");
    Ok(yes.then_some(command))
}

pub fn data(d: &AppData) -> String {
    match (d.items, d.exported_at) {
        (0, _) => "它没有保存数据".into(),
        (_, Some(at)) => crate::data::brought(d, at),
        (n, None) => format!("它保存了 {n} 条数据，{}", size(d.bytes)),
    }
}

fn needed(n: &NeededBy) -> String {
    let mut why = vec![];
    if !n.capabilities.is_empty() {
        why.push(format!("请求它的 {}", n.capabilities.join("、")));
    }
    if !n.events.is_empty() {
        why.push(format!("由它的事件 {} 启动", n.events.join("、")));
    }
    format!("{}（{}）", named(&n.name, &n.app), esc(&why.join("；")))
}

pub fn check(c: &UninstallCheck) -> String {
    let mut out = format!("卸载 {}：", named(&c.name, &c.app));
    let mut line = |s: String| {
        let _ = write!(out, "\n- {s}");
    };
    if c.enabled {
        let when = match c.triggers.is_empty() {
            true => String::new(),
            false => format!("（{}）", esc(&c.triggers.join("、"))),
        };
        line(format!("它正在启用{when}，以后不再运行"));
    }
    if !c.wishes.is_empty() {
        let ids: Vec<_> = c.wishes.iter().map(i64::to_string).collect();
        line(format!("取消正在改它的许愿 {}", ids.join("、")));
    }
    for (n, what) in [
        (c.running, "次正在进行的运行会中止，已经做完的不会退回"),
        (c.approvals, "个待批准的请求会取消"),
        (c.plans, "份等着确认的计划会作废"),
    ] {
        if n > 0 {
            line(format!("{n} {what}"));
        }
    }
    if c.explaining {
        line("正在解释它，说完了也看不到".into());
    }
    line(format!(
        "删掉它的 {} 个版本的代码、设置和选过的文件夹",
        c.versions
    ));
    line(match c.data.items {
        0 => "它没有保存数据".into(),
        n => {
            let what = match c.data.exported_at {
                Some(_) => "应用文件带来、还没启用的",
                None => "它保存的",
            };
            format!("删掉{what} {n} 条数据，{}", size(c.data.bytes))
        }
    });
    if !c.rules.is_empty() {
        line("删掉只针对它的规则：".into());
        for r in &c.rules {
            let _ = write!(out, "\n  {}", show::rule(r));
        }
    }
    let mut line = |s: String| {
        let _ = write!(out, "\n- {s}");
    };
    if !c.needed_by.is_empty() {
        let all: Vec<_> = c.needed_by.iter().map(needed).collect();
        line(format!("用到它的应用会受影响：{}", all.join("、")));
    }
    out += "\n留着：做过的事还在时间线里，移动过的文件仍能撤销；密钥库里的密钥也不动。\n\
            只是暂时不用，停用就行。以后还想装回来，先用 wishledger export-app 导出。";
    clean(&out)
}
