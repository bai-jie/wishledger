//! `wishledger data`：应用保存了什么、删掉几条；`wishledger export-app`、`share` 和装应用文件。

use std::{
    fmt::Write as _,
    io::{IsTerminal, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use wishledger_core::{
    Command, Response,
    app_file::{self, AppFile, FileInfo, FileKind, FromFile, ImportResult, MAX_FILE},
    builtin::time::local,
    bundled::BundledInfo,
    uninstall::{AppData, AppDataList, AppDataValue},
};

use crate::{
    Client, UNEXPECTED,
    contents::size,
    print,
    show::{self, block, clean, esc, time},
    terminal,
    uninstall::LATER,
};

#[derive(clap::Subcommand)]
pub enum DataAction {
    /// 列出保存的数据：键、大小、最后改的时间
    List {
        app: String,
        /// 从这个键之后接着列
        #[arg(long)]
        after: Option<String>,
    },
    /// 看一条数据的内容
    Show { app: String, key: String },
    /// 只删这几条，不能恢复。全部清除用 wishledger clear-data
    Remove {
        app: String,
        #[arg(required = true)]
        keys: Vec<String>,
        /// 不再询问
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub struct ExportArgs {
    app: String,
    /// 存到哪里，不写就在当前目录起一个名字；已经有这个文件时不覆盖
    file: Option<PathBuf>,
}

#[derive(clap::Args)]
pub struct ShareArgs {
    app: String,
    /// 存到哪里，不写就在当前目录起一个名字；已经有这个文件时不覆盖
    file: Option<PathBuf>,
    /// 带上这项设置现在的值，可以写多次；密钥和文件夹不能带
    #[arg(long, value_name = "设置")]
    with: Vec<String>,
}

/// 要直接执行的命令；已经做完、或用户没有同意就返回 None。
pub fn command(c: &Client, a: DataAction, json: bool) -> Result<Option<Command>, String> {
    Ok(match a {
        DataAction::List { app, after } => Some(Command::AppDataList { app, after }),
        DataAction::Show { app, key } => {
            show_value(c, app, key, json)?;
            None
        }
        DataAction::Remove { app, keys, yes } => {
            let text = format!(
                "会删掉 {} 条数据：{}\n\
                 以前对它保存的数据的改动都不能再撤销，包括没删的那几条；等着确认的计划作废。\n\
                 时间线的记录里还有它保存过的内容，要删就用 wishledger contents delete --app",
                keys.len(),
                keys.iter().map(|k| esc(k)).collect::<Vec<_>>().join("、"),
            );
            if !yes && (json || !std::io::stdin().is_terminal()) {
                eprintln!("{text}\n还没有删除。{LATER}");
                return Ok(None);
            }
            let yes = yes || terminal::ask_yes(&text, "删掉吗？不能恢复。");
            yes.then_some(Command::RemoveAppData { app, keys })
        }
    })
}

fn show_value(c: &Client, app: String, key: String, json: bool) -> Result<(), String> {
    let mut from = 0;
    let mut all: Option<AppDataValue> = None;
    loop {
        let r = c.run(Command::AppDataValue {
            app: app.clone(),
            key: key.clone(),
            from,
        })?;
        let Response::AppDataValue(v) = r else {
            return Err(UNEXPECTED.into());
        };
        let next = v.next;
        match &mut all {
            Some(a) if a.item != v.item => return Err("看的时候它又变了，请再运行一次".into()),
            Some(a) => a.text += &v.text,
            None => all = Some(v),
        }
        match next {
            Some(n) => from = n,
            None => break,
        }
    }
    let mut v = all.ok_or(UNEXPECTED)?;
    v.next = None;
    print(&Response::AppDataValue(v), json)
}

pub fn list(l: &AppDataList) -> String {
    let mut out = super::uninstall::data(&l.all);
    for i in &l.items {
        let _ = write!(
            out,
            "\n{}  {}  {}",
            time(i.time),
            size(i.bytes),
            esc(&i.key)
        );
    }
    if let Some(k) = &l.next {
        let _ = write!(out, "\n后面还有，接着列：加上 --after {}", esc(k));
    }
    clean(&out)
}

pub fn value(v: &AppDataValue) -> String {
    let i = &v.item;
    format!(
        "{}  {}  {}{}",
        esc(&i.key),
        time(i.time),
        size(i.bytes),
        block(&v.text)
    )
}

pub fn brought(d: &AppData, at: i64) -> String {
    format!(
        "应用文件带来了 {} 条数据，{}，{} 导出的；启用时才放回",
        d.items,
        size(d.bytes),
        local(at).format("%Y-%m-%d %H:%M")
    )
}

pub fn export(c: &Client, a: ExportArgs, json: bool) -> Result<(), String> {
    let f = app_file(c, Command::ExportApp { app: a.app })?;
    let Some(shown) = write_file(&f, a.file, json)? else {
        return Ok(());
    };
    let mut said = format!(
        "备份到 {shown}：代码、设置和 {} 条数据，用文本编辑器就能看。\n\
         装回来：先卸载它（如果还装着），再运行 wishledger install 加上这个文件。\n\
         里面可能有隐私，自己留着；要发给别人，用 wishledger share。",
        f.data.len()
    );
    if !f.left_out.is_empty() {
        let _ = write!(
            said,
            "\n没有带上这些设置（密钥、文件夹），装回来时要重新填：{}",
            esc(&f.left_out.join("、"))
        );
    }
    println!("{said}");
    Ok(())
}

pub fn share(c: &Client, a: ShareArgs, json: bool) -> Result<(), String> {
    let f = app_file(
        c,
        Command::ShareApp {
            app: a.app,
            settings: a.with,
        },
    )?;
    let Some(shown) = write_file(&f, a.file, json)? else {
        return Ok(());
    };
    let with = match f.settings.is_empty() {
        true => "没有带设置".into(),
        false => {
            let all: Vec<_> = f.settings.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("带上了设置：{}", esc(&all.join("、")))
        }
    };
    println!(
        "做好了 {shown}：清单、代码、例子，没有保存的数据；{with}。\n\
         发出去之前，先用文本编辑器看一遍：说明、代码、例子、默认值里，可能有你许愿时说过的名字、网址、文件夹。\n\
         收到的人用 wishledger 打开它，或运行 wishledger install 加上这个文件。"
    );
    Ok(())
}

fn app_file(c: &Client, command: Command) -> Result<Box<AppFile>, String> {
    match c.run(command)? {
        Response::AppFile(f) => Ok(f),
        _ => Err(UNEXPECTED.into()),
    }
}

/// 写成文件，不覆盖已有的。返回存到了哪里；用 `--json` 时已经输出完，返回 None。
fn write_file(f: &AppFile, to: Option<PathBuf>, json: bool) -> Result<Option<String>, String> {
    // 没说存到哪里：输出文件的内容，也能存下来装回去
    if json && to.is_none() {
        print!("{}", f.to_text());
        return Ok(None);
    }
    let path = to.unwrap_or_else(|| f.name().into());
    let shown = esc(&path.display().to_string());
    let mut out = (std::fs::OpenOptions::new().write(true).create_new(true))
        // 里面可能有隐私
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("不能新建 {shown}：{e}"))?;
    let text = f.to_text();
    if let Err(e) = out.write_all(text.as_bytes()).and_then(|()| out.sync_all()) {
        // 刚才自己新建的，不留下残缺的
        let _ = std::fs::remove_file(&path);
        return Err(format!("没有写完 {shown}：{e}"));
    }
    if json {
        let said = json!({"result": "exported", "data": {
            "file": path.display().to_string(), "items": f.data.len(), "left_out": f.left_out}});
        println!("{}", show::json_text(&said.to_string()));
        return Ok(None);
    }
    Ok(Some(shown))
}

/// `install`、`check` 给的是文件时：读出应用文件。
pub fn read_file(path: &Path) -> Result<Value, String> {
    let shown = esc(&path.display().to_string());
    let wrong = |e: std::io::Error| format!("读不了 {shown}：{e}");
    let mut text = vec![];
    let f = std::fs::File::open(path).map_err(wrong)?;
    (f.take(MAX_FILE as u64 + 1).read_to_end(&mut text)).map_err(wrong)?;
    if text.len() > MAX_FILE {
        return Err(format!("{shown} 超过 {} MB，不是应用文件", MAX_FILE >> 20));
    }
    app_file::read(&text).map_err(|e| format!("{shown}：{e}"))
}

/// 装之前看应用文件里有什么。
pub fn info(i: &FileInfo) -> String {
    let at = local(i.exported_at).format("%Y-%m-%d %H:%M");
    let mut out = format!(
        "{}，版本 {}：{}\n{}，文件里写着 {at} 导出。wishledger 没有检查过它，也不知道是谁写的。\n",
        show::named(&i.name, &i.app),
        i.version,
        esc(&i.description),
        match i.kind {
            FileKind::Backup => "应用的备份",
            FileKind::Share => "别人分享的应用",
        },
    );
    for (what, all) in [
        ("申请的权限", &i.permissions),
        ("什么时候运行", &i.triggers),
    ] {
        for line in all {
            let _ = writeln!(out, "{what}：{}", esc(line));
        }
    }
    if !i.settings.is_empty() {
        let _ = writeln!(out, "带来的设置：{}", esc(&i.settings.join("、")));
    }
    if i.data.items > 0 {
        let _ = writeln!(out, "带来 {} 条数据，{}", i.data.items, size(i.data.bytes));
    }
    if let Some(name) = &i.installed {
        let _ = writeln!(
            out,
            "已经装着同一个 ID 的应用“{}”：要先卸载它才能装",
            esc(name)
        );
    }
    clean(out.trim_end())
}

/// 附带的一个应用，装之前看。
pub fn bundled(i: &BundledInfo) -> String {
    let mut out = format!(
        "{}，版本 {}：{}\n",
        show::named(&i.name, &i.app),
        i.version,
        esc(&i.description)
    );
    for (what, all) in [
        ("申请的权限", &i.permissions),
        ("什么时候运行", &i.triggers),
        ("启用前要填的设置", &i.settings),
    ] {
        for line in all {
            let _ = writeln!(out, "{what}：{}", esc(line));
        }
    }
    clean(out.trim_end())
}

pub fn imported(r: &ImportResult) -> String {
    let mut out = String::new();
    if r.data.items > 0 {
        let _ = writeln!(out, "{}", super::uninstall::data(&r.data));
    }
    // 从哪里来、哪些设置没有用上，接着的“下一步”里会说
    clean(out.trim_end())
}

/// 启用之前一直说明：它是文件里来的，哪些设置没有用上。
pub fn from_file(r: &FromFile) -> String {
    let mut out = format!(
        "{}（文件里写着 {} 导出）。wishledger 没有检查过它；不是你自己导出的，就要像陌生的应用一样看清楚。\n",
        match r.kind {
            FileKind::Backup => "它是从备份装的",
            FileKind::Share => "它是别人分享的",
        },
        local(r.exported_at).format("%Y-%m-%d %H:%M")
    );
    for s in &r.skipped {
        let _ = writeln!(
            out,
            "没有用文件里的设置 {}：{}",
            esc(&s.summary),
            esc(&s.reason)
        );
    }
    if r.skipped_total > r.skipped.len() {
        let _ = writeln!(out, "……一共 {} 项设置用不了", r.skipped_total);
    }
    if !r.to_fill.is_empty() {
        let _ = writeln!(
            out,
            "没有带来、要重新填的设置：{}",
            esc(&r.to_fill.join("、"))
        );
    }
    clean(out.trim_end())
}
