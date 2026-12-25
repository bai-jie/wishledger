//! 在终端里逐个询问待批准的请求。

use std::{
    collections::HashSet,
    io::IsTerminal,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use wishledger_core::{Command, Response, asking::PendingApproval};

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

fn ask(c: &Client, p: &PendingApproval, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let question = match p.truncated {
        true => "只能拒绝。n = 拒绝，也可以直接写拒绝的理由：",
        false => "允许吗？y = 允许，n = 拒绝，也可以直接写拒绝的理由：",
    };
    let gone = || stop() || pending(c, None).is_ok_and(|v| v.iter().all(|x| x.id != p.id));
    let text = format!("\n等你批准：\n{}", show::approval(p));
    let Some(line) = terminal::ask(&text, question, &gone) else {
        println!("（不用答复了）");
        return Ok(());
    };
    let (allow, note) = match line.as_str() {
        "y" | "Y" | "yes" | "是" => (true, String::new()),
        "n" | "N" | "no" | "否" => (false, String::new()),
        other => (false, other.to_string()),
    };
    let answer = Command::Answer {
        id: p.id,
        digest: p.digest.clone(),
        allow,
        note,
    };
    c.run(answer)?;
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
    Ok(())
}
