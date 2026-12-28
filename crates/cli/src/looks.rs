//! `wishledger look`：看、换、恢复 wishledger 自己的外观。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    looks::{LookFrom, LookInfo, SavedLook, TRY_TIME, wish::LookWish},
};

use crate::{
    Client, UNEXPECTED, print,
    show::{clean, esc, time},
    terminal,
};

#[derive(clap::Subcommand)]
pub enum LookAction {
    /// 换上一份：写现成的名称，或保存的编号。一分钟内没有保留就自动换回去
    Use { which: String },
    /// 用一句话换，如“换成暖色、字大一点”：会发给模型，可能花一点钱
    Wish {
        text: String,
        /// 已经知道会发给谁，不再提示
        #[arg(long)]
        agree: bool,
    },
    /// 保留正在试用的
    Keep,
    /// 不要正在试用的，换回去
    Back,
    /// 恢复默认，立即生效。界面看不清、打不开时用它
    Reset,
    /// 把这些应用固定在首页最前面，按写的顺序；都不写就是不固定
    Pin { apps: Vec<String> },
}

fn info(c: &Client) -> Result<LookInfo, String> {
    match c.run(Command::Look {})? {
        Response::Look(i) => Ok(*i),
        _ => Err(UNEXPECTED.into()),
    }
}

fn trying(c: &Client) -> Result<i64, String> {
    let t = info(c)?.now.trying;
    Ok(t.ok_or("现在没有在试用的外观")?.id)
}

pub fn run(c: &Client, action: Option<LookAction>, json: bool) -> Result<(), String> {
    let command = match action {
        None => Command::Look {},
        // 不先看现在的样子：它坏了也要能恢复
        Some(LookAction::Reset) => Command::ResetLook {},
        Some(LookAction::Pin { apps }) => Command::PinApps { pinned: apps },
        Some(LookAction::Keep) => Command::KeepLook { id: trying(c)? },
        Some(LookAction::Back) => Command::BackLook { id: trying(c)? },
        Some(LookAction::Use { which }) => return use_one(c, &which, json),
        Some(LookAction::Wish { text, agree }) => return wish(c, text, agree, json),
    };
    print(&c.run(command)?, json)
}

fn use_one(c: &Client, which: &str, json: bool) -> Result<(), String> {
    let i = info(c)?;
    let preset = i.presets.into_iter().find(|p| p.title == which);
    let saved = || {
        let id = which.parse().ok()?;
        let s = i.saved.iter().find(|s| s.id == id)?;
        Some((s.look.clone(), Some(id)))
    };
    let (look, saved) = (preset.map(|p| (p.look, None)))
        .or_else(saved)
        .ok_or_else(|| format!("没有“{}”，运行 wishledger look 看有哪些", esc(which)))?;
    let look = Box::new(look);
    let r = c.run(Command::UseLook { look, saved })?;
    let Response::Look(new) = &r else {
        return Err(UNEXPECTED.into());
    };
    let Some(t) = new.now.trying.filter(|_| !json) else {
        return print(&r, json);
    };
    let seconds = TRY_TIME / 1000;
    if !std::io::stdin().is_terminal() {
        println!("换上了。{seconds} 秒内运行 wishledger look keep 保留，不然自动换回去");
        return Ok(());
    }
    let keep = terminal::ask_yes(
        &format!("换上了，打开着的界面已经变了。{seconds} 秒内没有保留，会自动换回去。"),
        "保留吗？",
    );
    let command = match keep {
        true => Command::KeepLook { id: t.id },
        false => Command::BackLook { id: t.id },
    };
    c.run(command)?;
    println!("{}", if keep { "保留了" } else { "换回去了" });
    Ok(())
}

fn wish(c: &Client, text: String, agree: bool, json: bool) -> Result<(), String> {
    let n = info(c)?.wish;
    let Some(to) = n.to else {
        return Err(n.text);
    };
    if !agree {
        if !std::io::stdin().is_terminal() {
            return Err(format!("{}\n同意的话加上 --agree 再运行一次", n.text));
        }
        if !terminal::ask_yes(&esc(&n.text), "继续吗？") {
            return Ok(());
        }
    }
    if !json {
        eprintln!("正在问模型，一般要十几秒…");
    }
    let from = None;
    let r = c.run(Command::WishLook { text, to, from })?;
    let failed = matches!(&r, Response::LookWish(w) if w.error.is_some());
    print(&r, json)?;
    match failed {
        true => Err("没有改".into()),
        false => Ok(()),
    }
}

pub fn wished(w: &LookWish) -> String {
    let mut out = String::new();
    if let Some(e) = &w.error {
        return clean(&format!("没有成功：{}", esc(e)));
    }
    for c in &w.changes {
        let _ = writeln!(out, "  {}", esc(c));
    }
    if w.changes.is_empty() {
        out += "什么都没有改\n";
    }
    let adjusted = w.paint.iter().flat_map(|p| &p.adjusted);
    for a in adjusted {
        let _ = writeln!(out, "为了看得清会调整：{}", esc(a));
    }
    for i in &w.ignored {
        let _ = writeln!(out, "模型给的有一处没有采用：{}", esc(i));
    }
    if let Some(s) = &w.said {
        let _ = writeln!(out, "模型说：{}", esc(s));
    }
    if let Some(s) = &w.cannot {
        let _ = writeln!(out, "模型说做不到的：{}", esc(s));
    }
    if w.look.is_some() {
        let _ = writeln!(
            out,
            "还没有换上：打开界面的“外观”预览，或直接换上：wishledger look use {}",
            w.id
        );
    }
    clean(out.trim_end())
}

pub fn look(i: &LookInfo) -> String {
    let mut out = match (&i.now.trying, i.is_default) {
        (Some(t), _) => format!(
            "正在试用外观 {}，还有 {} 秒；保留：wishledger look keep，不要了：wishledger look back\n",
            t.id,
            t.left_ms / 1000
        ),
        (None, true) => "现在用的是默认的外观\n".into(),
        (None, false) => "现在用的外观改过；恢复默认：wishledger look reset\n".into(),
    };
    for a in &i.now.paint.adjusted {
        let _ = writeln!(out, "  为了看得清调过：{}", esc(a));
    }
    out += "\n现成的（wishledger look use <名称>）：\n";
    for p in &i.presets {
        let _ = writeln!(out, "  {}：{}", p.title, p.description);
    }
    if !i.saved.is_empty() {
        out += "\n保存的（wishledger look use <编号>）：\n";
    }
    for s in &i.saved {
        out += &saved(s);
    }
    clean(out.trim_end())
}

fn saved(s: &SavedLook) -> String {
    let what = match (&s.text, &s.from) {
        (Some(t), _) => format!("你说：{}", esc(t)),
        (None, LookFrom::Preset(p)) => format!("现成的“{}”", esc(p)),
        (None, LookFrom::Own) => "自己调的".into(),
        (None, LookFrom::Wish) => "许愿得到的，说过的话已由你删除".into(),
    };
    let state = match (s.current, s.used) {
        (true, _) => "，现在用的",
        (false, None) => "，还没有用过",
        _ => "",
    };
    let mut out = format!(
        "  {}  {}  {what}{state}\n",
        s.id,
        time(s.used.unwrap_or(s.time))
    );
    if !s.changes.is_empty() {
        let changes: Vec<_> = s.changes.iter().map(|c| esc(c)).collect();
        let _ = writeln!(out, "      {}", changes.join("；"));
    }
    out
}
