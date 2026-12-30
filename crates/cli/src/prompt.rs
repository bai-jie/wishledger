//! 在终端里逐个询问待批准的请求。

use std::{
    collections::HashSet,
    io::IsTerminal,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use wishledger_core::{
    Command, Response,
    approver::{Outcome, RuleSpec},
    asking::PendingApproval,
    auto_allowed::FROM_APPROVAL,
};

use crate::{Client, UNEXPECTED, show, terminal};

fn pending(c: &Client, run: Option<i64>) -> Result<Vec<PendingApproval>, String> {
    match c.run(Command::Approvals {})? {
        Response::Approvals(v) => Ok(v
            .into_iter()
            .filter(|p| run.is_none_or(|r| p.run_id == r))
            .collect()),
        _ => Err(UNEXPECTED.into()),
    }
}

/// 往网站提交的选“这次运行里都允许”，后面的内容不会先给用户看：说清楚，再问一次。
fn sure(p: &PendingApproval) -> bool {
    let Some(s) = &p.send else {
        return true;
    };
    let text = format!(
        "这次运行里，它接着往 {} 提交的内容不会先给你看，发出去收不回；最多再自动提交 {} 次，到了再问你。",
        show::esc(&s.site),
        s.batch
    );
    if !std::io::stdin().is_terminal() {
        eprintln!("{text}\n要在终端里确认，或到网页界面里选；没有答复");
        return false;
    }
    terminal::ask_yes(&text, "这次运行里都允许吗？")
}

/// `approve --whole-run`：往网站提交的要再确认一次。
pub fn sure_of_whole_run(c: &Client, id: i64) -> Result<bool, String> {
    let all = pending(c, None)?;
    Ok(all.iter().find(|p| p.id == id).is_none_or(sure))
}

fn ask(c: &Client, p: &PendingApproval, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let more = match (&p.command, show::whole_run(p)) {
        (Some(_), _) => "，a = 以后在这个目录（不含子目录）都允许完全相同的命令".into(),
        (None, Some(what)) => format!("，r = {what}"),
        (None, None) => String::new(),
    };
    let fill = p.optional.as_ref().is_some_and(|o| !o.fill.is_empty());
    let question = match p.truncated {
        true => "只能拒绝。n = 拒绝，也可以直接写拒绝的理由：".into(),
        false if fill => "要在网页界面里填。n = 这次先不做：".into(),
        false => format!("允许吗？y = 允许，n = 拒绝，也可以直接写拒绝的理由{more}："),
    };
    let gone = || stop() || pending(c, None).is_ok_and(|v| v.iter().all(|x| x.id != p.id));
    let text = format!("\n等你批准：\n{}", show::approval(p));
    let Some(line) = terminal::ask(&text, &question, &gone) else {
        println!("（不用答复了）");
        return Ok(());
    };
    let always = !p.truncated && p.command.is_some() && matches!(line.as_str(), "a" | "A");
    let whole_run = p.whole_run.is_some() && matches!(line.as_str(), "r" | "R");
    let (allow, note) = match line.as_str() {
        _ if always || whole_run => (true, String::new()),
        "y" | "Y" | "yes" | "是" if !fill => (true, String::new()),
        "n" | "N" | "no" | "否" => (false, String::new()),
        other => (false, other.to_string()),
    };
    if whole_run && !sure(p) {
        println!("没有答复，它还在等。");
        return ask(c, p, stop);
    }
    let answer = Command::Answer {
        id: p.id,
        digest: p.digest.clone(),
        allow,
        note,
        whole_run,
        always: None,
        optional: None,
    };
    c.run(answer)?;
    if let (true, Some(command)) = (always, &p.command) {
        let rule = RuleSpec {
            outcome: Outcome::Allow,
            app: Some(p.app.clone()),
            capability: Some("cmd.run".into()),
            folders: vec![command.dir.clone()],
            domains: vec![],
            commands: vec![command.text.clone()],
            note: FROM_APPROVAL.into(),
        };
        println!("{}", show::response(&c.run(Command::AddRule { rule })?));
    }
    Ok(())
}

/// 执行 `f`，其间在终端里逐个询问（`run`：只问这次运行的）。不在终端里就只执行 `f`。
pub fn while_running<T>(c: &Client, run: Option<i64>, f: impl FnOnce() -> T) -> T {
    if !std::io::stdin().is_terminal() {
        return f();
    }
    let done = AtomicBool::new(false);
    let stop = || done.load(Ordering::Relaxed);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut seen = HashSet::new();
            while !stop() {
                std::thread::sleep(Duration::from_millis(200));
                for p in pending(c, run).unwrap_or_default() {
                    if !stop()
                        && seen.insert(p.id)
                        && let Err(e) = ask(c, &p, &stop)
                    {
                        println!("{}", show::clean(&e));
                    }
                }
            }
        });
        struct Finish<'a>(&'a AtomicBool);
        impl Drop for Finish<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _finish = Finish(&done);
        f()
    })
}

/// 逐个询问现有的。
pub fn answer_all(c: &Client) -> Result<(), String> {
    let all = pending(c, None)?;
    if all.is_empty() {
        println!("没有等你批准的请求");
    }
    for p in all {
        if let Err(e) = ask(c, &p, &|| false) {
            println!("{}", show::clean(&e));
        }
    }
    if let Response::Unanswered(v) = c.run(Command::Unanswered {})?
        && !v.is_empty()
    {
        println!(
            "另有 {} 个没等到你答复的，可以批准并重新运行：wishledger unanswered",
            v.len()
        );
    }
    Ok(())
}
