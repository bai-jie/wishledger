//! `wishledger contents`：内容保留多久、要不要记发给模型的、删除内容。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    contents::{ContentScope, ContentsReport, StorageInfo, WishCallContent},
    data_place::{DataPlace, Elsewhere},
};

use crate::{
    Client, UNEXPECTED, print,
    show::{self, block, esc},
    terminal,
};

#[derive(clap::Subcommand)]
pub enum ContentsAction {
    /// 大块内容保留多久、一共最多占多少；没写的那项不变
    Keep {
        /// 多少天后自动清理；写 never 永不按时间清理
        #[arg(long, value_parser = number_or("never"))]
        days: Option<Limit>,
        /// 一共最多多少 MB，超过就清理最旧的；写 unlimited 不限
        #[arg(long, value_parser = number_or("unlimited"))]
        max_mb: Option<Limit>,
    },
    /// 记不记发给模型的完整内容：默认不记，只影响以后的
    Record {
        #[arg(value_parser = ["on", "off"])]
        state: String,
        /// 这个应用问模型时的
        #[arg(long, required_unless_present = "wish")]
        app: Option<String>,
        /// 许愿和解释应用时的
        #[arg(long, conflicts_with = "app")]
        wish: bool,
    },
    /// 一次许愿里每次发给模型的内容和它的回答
    Wish { wish: i64 },
    /// 一次解释里发给模型的内容和它的回答；编号在 explain --json 里
    Explanation { explanation: i64 },
    /// 删除内容，但留下“发生过这件事”的记录。先说明会删什么，再确认
    Delete(DeleteArgs),
}

#[derive(clap::Args)]
pub struct DeleteArgs {
    /// 一个请求
    #[arg(long, conflicts_with_all = ["run", "wish", "app", "days", "all"])]
    request: Option<i64>,
    /// 一次运行，和它引起的、撤销它的
    #[arg(long, conflicts_with_all = ["wish", "app", "days", "all"])]
    run: Option<i64>,
    /// 一次许愿
    #[arg(long, conflicts_with_all = ["app", "days", "all"])]
    wish: Option<i64>,
    /// 对这个应用的解释，全部版本的
    #[arg(long, value_name = "应用", conflicts_with_all = ["request", "run", "wish", "app", "days", "all"])]
    explanations: Option<String>,
    /// 为换外观说的一句话；编号在 look 里
    #[arg(long, value_name = "编号", conflicts_with_all = ["explanations", "request", "run", "wish", "app", "days", "all"])]
    look: Option<i64>,
    /// 这个应用的；可以和 --days 一起用
    #[arg(long)]
    app: Option<String>,
    /// 多少天以前的
    #[arg(long)]
    days: Option<u32>,
    /// 全部
    #[arg(long, conflicts_with_all = ["app", "days"])]
    all: bool,
    /// 不再询问
    #[arg(long)]
    yes: bool,
}

/// 有数或没有限制。
#[derive(Clone, Copy)]
pub struct Limit(Option<u32>);

fn number_or(word: &'static str) -> impl Fn(&str) -> Result<Limit, String> + Clone + Send + Sync {
    move |s| match s {
        _ if s == word => Ok(Limit(None)),
        _ => (s.parse().map(|n| Limit(Some(n)))).map_err(|_| format!("要写整数或 {word}")),
    }
}

/// 要直接执行的命令；自己处理完了的返回 None。
pub fn command(
    c: &Client,
    a: ContentsAction,
    now: i64,
    json: bool,
) -> Result<Option<Command>, String> {
    Ok(Some(match a {
        ContentsAction::Keep { days, max_mb } => {
            if days.is_none() && max_mb.is_none() {
                return Ok(Some(Command::Storage {}));
            }
            let Response::Storage(s) = c.run(Command::Storage {})? else {
                return Err(UNEXPECTED.into());
            };
            Command::SetContentRetention {
                days: days.map_or(s.days, |l| l.0),
                max_mb: max_mb.map_or(s.max_mb, |l| l.0),
            }
        }
        ContentsAction::Record { state, app, .. } => Command::SetRecordInput {
            app,
            on: state == "on",
        },
        ContentsAction::Wish { wish } => Command::WishCalls { wish },
        ContentsAction::Explanation { explanation } => Command::ExplanationCall { explanation },
        ContentsAction::Delete(d) => return delete(c, d, now, json),
    }))
}

fn delete(c: &Client, d: DeleteArgs, now: i64, json: bool) -> Result<Option<Command>, String> {
    let what = match (d.request, d.run, d.wish) {
        _ if d.look.is_some() => ContentScope::Look(d.look.unwrap_or_default()),
        _ if d.explanations.is_some() => ContentScope::Explanations {
            app: d.explanations.unwrap_or_default(),
            version: None,
        },
        (Some(r), _, _) => ContentScope::Request(r),
        (_, Some(r), _) => ContentScope::Run(r),
        (_, _, Some(w)) => ContentScope::Wish(w),
        // 不能什么都没写就当成全部
        _ if d.app.is_none() && d.days.is_none() && !d.all => {
            return Err(
                "要写删除哪些：--request、--run、--wish、--explanations、--look，或 --app、--days（可以一起用），或 --all"
                    .into(),
            );
        }
        _ => ContentScope::Many {
            app: d.app,
            before: Some(d.days.map_or(now, |n| now - i64::from(n) * 86_400_000)),
        },
    };
    if d.yes {
        return Ok(Some(Command::DeleteContents { what }));
    }
    let check = c.run(Command::CheckDeleteContents { what: what.clone() })?;
    let Response::ContentsToDelete(r) = &check else {
        return Err(UNEXPECTED.into());
    };
    if json || !std::io::stdin().is_terminal() {
        print(&check, json)?;
        eprintln!("还没有删除。确定的话加上 --yes 再运行一次");
        return Ok(None);
    }
    if r.records == 0 {
        print(&check, false)?;
        return Ok(None);
    }
    let mut text = show::response(&check);
    if matches!(what, ContentScope::Request(_)) {
        text.push_str("\n这次运行的日志、应用说的话、你在应用界面里填的和点的哪一项不会删，里面可能有同样的内容；要一起删就用 --run");
    }
    let yes = terminal::ask_yes(&text, "删除这些内容吗？不能恢复。");
    Ok(yes.then_some(Command::DeleteContents { what }))
}

pub fn size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} 字节"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn limits(s: &StorageInfo) -> String {
    match (s.days, s.max_mb) {
        (None, None) => "永不自动清理，总量不限".into(),
        (Some(d), None) => format!("{d} 天后自动清理，总量不限"),
        (None, Some(m)) => format!("不按时间清理；总量超过 {m} MB 时仍会清理最旧的"),
        (Some(d), Some(m)) => format!("{d} 天后自动清理；总量超过 {m} MB 时提前清理最旧的"),
    }
}

pub fn place(p: &DataPlace) -> String {
    let backup = p.upgrade_backup.as_ref().map_or(0, |b| b.bytes);
    let total = size(p.ledger + p.secrets + p.other + backup);
    let mut out = format!(
        "数据目录：{}\n占 {}{total}：账本 {}（其中大块内容 {}），密钥文件 {}，其余 {}",
        show::esc(&p.dir),
        if p.partial { "至少 " } else { "" },
        size(p.ledger),
        size(p.contents),
        size(p.secrets),
        size(p.other)
    );
    if backup > 0 {
        out += &format!(
            "\n升级数据之前的备份 {}，几天后自动删；你删除内容、应用或数据时会一起删",
            size(backup)
        );
    }
    for e in &p.elsewhere {
        out += &match e {
            Elsewhere::MasterKey { name } => format!(
                "\n钥匙串里：“wishledger 的主密钥”，编号 {}",
                show::esc(name)
            ),
            Elsewhere::Autostart { file } => {
                format!("\n登录后自动启动的设置：{}", show::esc(file))
            }
            Elsewhere::Desktop { dir } => {
                format!("\n保证桌面版只开一个的文件夹：{}", show::esc(dir))
            }
        };
    }
    out + "\n卸载程序不会删这些，见 README 的“卸载”。应用整理过的文件是你自己的，不受影响"
}

pub fn storage(s: &StorageInfo) -> String {
    let mut out = format!(
        "大块内容：{}\n现在有 {} 份，占 {}；整个账本文件 {}",
        limits(s),
        s.contents,
        size(s.bytes),
        size(s.file_bytes)
    );
    if s.purged > 0 {
        let _ = write!(
            out,
            "\n刚才清理了 {} 份，用到它们的操作不能再撤销",
            s.purged
        );
    }
    if let (Some(until), Some(_)) = (s.waits_until, s.days) {
        let _ = write!(
            out,
            "\n离上次运行隔了很久，也可能是系统时间不对：过期的内容先不清理，等到 {} 时间还是没有改回去，再照常清理",
            show::time(until)
        );
    }
    out
}

pub fn report(r: &ContentsReport, done: bool) -> String {
    let mut parts = vec![];
    for (n, what) in [
        (r.runs, "次运行"),
        (r.requests, "个请求"),
        (r.wishes, "次许愿"),
        (r.explanations, "次解释"),
        (r.looks, "次换外观"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    let of = match parts.is_empty() {
        true => String::new(),
        false => format!("{} 的内容，", parts.join("、")),
    };
    let mut out = match r.records {
        0 => "没有可以删除的内容".into(),
        n => format!(
            "{}{of}共 {n} 条记录，约 {}。时间、应用、结果、花费等仍然留着",
            if done { "删除了 " } else { "会删除 " },
            size(r.bytes)
        ),
    };
    if r.undoable > 0 {
        let _ = match done {
            true => write!(out, "\n其中 {} 项操作不能再撤销了", r.undoable),
            false => write!(
                out,
                "\n注意：其中 {} 项操作现在还能撤销，删除后就不能了",
                r.undoable
            ),
        };
    }
    if r.event_runs > 0 {
        let _ = write!(
            out,
            "\n它发出的事件还引起了 {} 次别的运行，里面可能有同样的内容，没有包括在内",
            r.event_runs
        );
    }
    if r.requested > 0 {
        let _ = write!(
            out,
            "\n其中 {} 次运行是应别的应用的请求做的：对方的记录里还留着请求的参数和给它的回复，没有包括在内",
            r.requested
        );
    }
    for s in &r.skipped {
        let _ = write!(out, "\n不能删除：{}：{}", esc(&s.summary), esc(&s.reason));
    }
    if r.skipped_total > r.skipped.len() {
        let _ = write!(out, "\n不能删除的一共 {} 处", r.skipped_total);
    }
    out
}

pub fn wish_call(c: &WishCallContent) -> String {
    let mut out = format!("发给 {}，{}", esc(&c.to), size(c.bytes));
    if let Some(m) = &c.missing {
        let _ = write!(out, "\n  看不到内容：{}", esc(m));
    } else if !c.input_recorded {
        out.push_str("\n  没有记录发出去的内容（wishledger contents record on --wish 打开）");
    }
    for (title, text) in [
        ("固定的说明", &c.instructions),
        ("发出去的内容", &c.content),
        ("模型写的", &c.output),
        ("出错", &c.error),
    ] {
        if let Some(t) = text {
            let _ = write!(out, "\n  {title}：{}", block(t));
        }
    }
    out
}
