//! `wishledger wish`：开始许愿，等它做完，再引导确认。

use std::{
    io::{IsTerminal, Read},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use wishledger_core::{
    Command, Response,
    wish::{Speaker, Wish, WishStatus},
};

use crate::{Client, UNEXPECTED, guide, print, show, terminal};

#[derive(clap::Args)]
pub struct WishArgs {
    /// 想要什么；和 --app 一起用时是想怎么改。不写就运行后再填，或从标准输入读
    text: Option<String>,
    /// 修改这个已有的应用
    #[arg(long, conflicts_with_all = ["reply", "cancel"])]
    app: Option<String>,
    /// 回答一次许愿里的提问，或补充说明再试
    #[arg(long, value_name = "编号")]
    reply: Option<i64>,
    /// 这次许愿花到了上限：再给一份（多少见许愿的页面），接着做
    #[arg(long, requires = "reply")]
    more: bool,
    /// 取消一次许愿
    #[arg(long, value_name = "编号", conflicts_with_all = ["text", "reply"])]
    cancel: Option<i64>,
    /// 已经知道需求会发到云端，不再提示
    #[arg(long)]
    agree: bool,
    /// 不等做完就返回；常驻进程在运行时才有用
    #[arg(long)]
    no_wait: bool,
}

pub fn wish(r: Response) -> Result<Wish, String> {
    match r {
        Response::Wish(w) => Ok(*w),
        _ => Err(UNEXPECTED.into()),
    }
}

/// 第一次许愿前说明内容会发给谁；没同意返回 false。
pub fn agree(c: &Client, agreed: bool) -> Result<bool, String> {
    let Response::WishNotice(n) = c.run(Command::WishNotice {})? else {
        return Err(UNEXPECTED.into());
    };
    if n.no_model {
        return Err(
            "还没有设置模型。先添加模型服务和模型：\n  wishledger models add-service <接口地址>\n  wishledger models add <模型服务> <模型>"
                .into(),
        );
    }
    if n.accepted {
        return Ok(true);
    }
    if !agreed {
        if !std::io::stdin().is_terminal() {
            return Err(format!(
                "{}\n同意的话加上 --agree 再运行一次",
                show::esc(&n.text)
            ));
        }
        if !terminal::ask_yes(&show::esc(&n.text), "继续吗？") {
            return Ok(false);
        }
    }
    c.run(Command::AcceptWishNotice { to: n.to })?;
    Ok(true)
}

/// 没有写在命令里的需求：贴在这里的文字不经过 shell。
fn ask_text(change: bool) -> Result<Option<String>, String> {
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        let question = if change {
            "想怎么改："
        } else {
            "想要什么："
        };
        return Ok(terminal::ask("", question, &|| false));
    }
    let mut text = String::new();
    (stdin.by_ref().take(1 << 20))
        .read_to_string(&mut text)
        .map_err(|e| format!("读不了标准输入：{e}"))?;
    Ok(Some(text.trim().into()))
}

pub fn run(c: &Client, args: WishArgs, json: bool) -> Result<(), String> {
    if let Some(id) = args.cancel {
        return print(&c.run(Command::CancelWish { wish: id })?, json);
    }
    if !agree(c, args.agree)? {
        return Ok(());
    }
    let text = match args.text {
        Some(t) => t,
        None if args.reply.is_some() => String::new(),
        None => match ask_text(args.app.is_some())? {
            Some(t) => t,
            None => return Ok(()),
        },
    };
    let command = match args.reply {
        Some(id) if args.more => {
            let now = wish(c.run(Command::WishStatus { wish: id })?)?;
            let over = now.over.ok_or("没有花到上限，不用再给")?;
            Command::MoreForWish {
                wish: id,
                times: over.times,
                text,
            }
        }
        Some(wish) => Command::ReplyWish { wish, text },
        None => Command::Wish {
            text,
            app: args.app,
        },
    };
    follow(c, wish(c.run(command)?)?, args.no_wait, json)
}

/// 等它做完，回答提问，再引导确认。
pub fn follow(c: &Client, mut w: Wish, no_wait: bool, json: bool) -> Result<(), String> {
    if no_wait {
        return print(&Response::Wish(Box::new(w)), json);
    }
    static STOP: AtomicBool = AtomicBool::new(false);
    static WAITING: AtomicBool = AtomicBool::new(false);
    ctrlc::set_handler(|| {
        // 等的时候按一次是取消；其他时候照常退出
        if !WAITING.load(Ordering::Relaxed) || STOP.swap(true, Ordering::Relaxed) {
            std::process::exit(130);
        }
    })
    .map_err(|e| e.to_string())?;
    loop {
        if !json {
            eprintln!(
                "许愿 {}：一般要几分钟，按 Ctrl-C 取消；也可以在别处用 wishledger wishes {} 查看",
                w.id, w.id
            );
        }
        WAITING.store(true, Ordering::Relaxed);
        w = wait(c, w, json, &STOP)?;
        WAITING.store(false, Ordering::Relaxed);
        if json {
            return print(&Response::Wish(Box::new(w)), true);
        }
        println!("{}", show::wish(&w));
        match (w.status, &w.result) {
            (WishStatus::Installed, Some(r)) => return guide(c, &r.app),
            (WishStatus::Question, _) if std::io::stdin().is_terminal() => {
                let last = w.messages.last().filter(|m| m.by == Speaker::Llm);
                let question = last.map_or(String::new(), |m| show::block(&m.text));
                let text = format!("模型问：{question}");
                let Some(text) = terminal::ask(&text, "你的回答：", &|| false) else {
                    return Ok(());
                };
                w = wish(c.run(Command::ReplyWish { wish: w.id, text })?)?;
            }
            (WishStatus::Question, _) => return Ok(()),
            (WishStatus::Cancelled, _) => return Err("你取消了这次许愿".into()),
            _ => return Err("没有做成".into()),
        }
    }
}

/// 等到不再进行；其间显示进度。
fn wait(c: &Client, mut w: Wish, quiet: bool, stop: &AtomicBool) -> Result<Wish, String> {
    let id = w.id;
    let mut shown = show::WishSteps::default();
    let mut cancelled = false;
    loop {
        if stop.load(Ordering::Relaxed) && !cancelled {
            cancelled = true;
            if let Err(e) = c.run(Command::CancelWish { wish: id }) {
                eprintln!("{}", show::clean(&e));
            }
        }
        w = wish(c.run(Command::WishStatus { wish: id })?)?;
        if w.status != WishStatus::Working {
            return Ok(w);
        }
        let progress = Command::WishProgress {
            wish: id,
            thinking: false,
            code: None,
        };
        if let (false, Response::WishProgress(Some(p))) = (quiet, c.run(progress)?) {
            for l in shown.lines(&p) {
                eprintln!("{l}");
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
