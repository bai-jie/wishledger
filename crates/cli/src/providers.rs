//! `wishledger providers`：别的应用实现的能力由谁来做。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    command::AppInfo,
    providers::{Implementer, Need, NeedState, ProviderCheck, Selection},
    review::PermissionReview,
};

use crate::{
    Client, UNEXPECTED, print,
    show::{clean, esc, named},
    terminal,
};

#[derive(clap::Subcommand)]
pub enum ProviderAction {
    /// 选用：以后请求这种能力的都交给这个应用
    Choose {
        /// 能力，如 docx.text@1
        capability: String,
        app: String,
        /// 有几份同名、内容不同的约定时选哪一份：写校验和的开头
        #[arg(long)]
        pick: Option<String>,
        /// 不再询问
        #[arg(long)]
        yes: bool,
    },
}

fn one(i: &Implementer) -> String {
    let wait = match &i.waiting {
        Some(w) => format!("（{}）", esc(w)),
        None => String::new(),
    };
    format!("{}{wait}：{}", named(&i.name, &i.app), esc(&i.powers))
}

pub fn list(all: &[Selection]) -> String {
    if all.is_empty() {
        return "装着的应用都没有实现或请求别的应用的能力".into();
    }
    let mut out = String::new();
    for s in all {
        let by = if s.ours {
            "wishledger 定的"
        } else {
            "应用自己定的"
        };
        let _ = writeln!(
            out,
            "{} {}（{by}，校验和 {}）",
            esc(&s.capability),
            esc(&s.title),
            esc(&s.sha256).chars().take(12).collect::<String>()
        );
        for i in &s.candidates {
            let mark = match s.chosen.as_deref() == Some(&i.app) {
                true => "[选用] ",
                false => "       ",
            };
            let _ = writeln!(out, "  {mark}{}", one(i));
        }
        if s.candidates.is_empty() {
            let _ = writeln!(out, "  没有装能做它的应用");
        } else if s.chosen.is_none() {
            let _ = writeln!(out, "  还没有选用");
        }
        if !s.used_by.is_empty() {
            let _ = writeln!(out, "  在用它的：{}", esc(&s.used_by.join("、")));
        }
    }
    out += "选用另一个：wishledger providers choose 能力 应用";
    clean(&out)
}

/// 看权限时：要请求的能力各由谁来做，一行一条。
pub fn needs(all: &[Need]) -> Vec<String> {
    (all.iter())
        .flat_map(|n| {
            let mut lines = vec![match (&n.by, n.state) {
                (Some(by), NeedState::Ready) => {
                    let new = if n.will_choose {
                        "；确认权限后就选用它"
                    } else {
                        ""
                    };
                    format!("{} 由 {}{new}", n.capability, named(&by.name, &by.app))
                }
                _ if n.offer.is_some() && !n.denied => {
                    let name = n.offer.as_ref().map_or("", |o| &o.name);
                    format!(
                        "{} 还没有应用来做；wishledger 附带的“{name}”能做，见“可以一起启用的”",
                        n.capability
                    )
                }
                _ if n.denied => format!("{} 你不允许它请求", n.capability),
                _ => n.problem.clone().unwrap_or_default(),
            }];
            if n.state == NeedState::Choose {
                for c in &n.candidates {
                    lines.push(format!(
                        "选 {}：wishledger providers choose {} {} --pick {}",
                        one(c),
                        n.capability,
                        c.app,
                        n.sha256.chars().take(12).collect::<String>()
                    ));
                }
            }
            lines
        })
        .collect()
}

/// 可以一起启用的附带应用，各能做什么。
pub fn offered(r: &PermissionReview) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for o in r.needs.iter().filter_map(|n| n.offer.as_ref()) {
        let now = match o.installed {
            true => "装着，没有启用",
            false => "还没有装",
        };
        let mut line = format!(
            "{} 版本 {}（wishledger 附带的，{now}）：{}；供别的应用请求：{}",
            named(&o.name, &o.app),
            o.version,
            o.powers,
            o.provides.join("、")
        );
        if !o.affected.is_empty() {
            line += &format!("；以后也交给它的应用：{}", o.affected.join("、"));
        }
        if !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

/// “Word 读取”这样，用在问题里。
pub fn offered_names(r: &PermissionReview) -> String {
    let all = r.needs.iter().filter_map(|n| n.offer.as_ref());
    let mut names: Vec<_> = all.map(|o| format!("“{}”", o.name)).collect();
    names.dedup();
    names.join("、")
}

pub fn check(p: &ProviderCheck) -> String {
    let mut out = format!(
        "{} {}\n以后由 {} 来做",
        esc(&p.capability),
        esc(&p.title),
        one(&p.to)
    );
    if let Some(from) = &p.from {
        let _ = write!(out, "\n现在是 {}", esc(from));
    }
    match p.affected.is_empty() {
        true => out += "\n现在没有应用在用它",
        false => {
            let _ = write!(out, "\n这些应用都改交给它：{}", esc(&p.affected.join("、")));
        }
    }
    if !p.risks.is_empty() {
        out += "\n注意，会新增：";
        for r in &p.risks {
            let _ = write!(out, "\n  - {}", esc(r));
        }
    }
    clean(&out)
}

/// 要直接执行的命令；用户没有同意就返回 None。
pub fn choose(c: &Client, a: ProviderAction, json: bool) -> Result<Option<Command>, String> {
    let ProviderAction::Choose {
        capability,
        app,
        pick,
        yes,
    } = a;
    let Response::Providers(mut all) = c.run(Command::Providers {})? else {
        return Err(UNEXPECTED.into());
    };
    all.retain(|s| {
        s.capability == capability
            && pick
                .as_ref()
                .is_none_or(|p| s.sha256.starts_with(p.as_str()))
            && s.candidates.iter().any(|i| i.app == app)
    });
    let sha256 = match &all[..] {
        [one] => one.sha256.clone(),
        [] => return Err(format!("应用 {app} 没有实现 {capability}")),
        _ => return Err("有几份同名的约定，加上 --pick 和校验和的开头，选一份".into()),
    };
    let found = c.run(Command::CheckProvider {
        sha256: sha256.clone(),
        app: app.clone(),
    })?;
    let Response::ProviderCheck(p) = &found else {
        return Err(UNEXPECTED.into());
    };
    let command = Command::ChooseProvider {
        sha256,
        app,
        seen: p.seen.clone(),
    };
    if yes {
        return Ok(Some(command));
    }
    if json || !std::io::stdin().is_terminal() {
        print(&found, json)?;
        eprintln!("还没有选用。确定的话加上 --yes 再运行一次");
        return Ok(None);
    }
    Ok(terminal::ask_yes(&check(p), "选用它吗？").then_some(command))
}

/// 停用以前：有应用在用它做的能力，就先说。不在终端里只提醒，照样停用。
pub fn disable(c: &Client, app: String, json: bool) -> Result<Option<Command>, String> {
    let info: AppInfo = c.app(&app)?;
    let command = Command::Disable { app };
    if info.relied_on_by.is_empty() || json {
        return Ok(Some(command));
    }
    let text = clean(&format!(
        "这些应用正在用它，停用后它们的请求会失败，不会自动换成别的应用：{}",
        esc(&info.relied_on_by.join("、"))
    ));
    if !std::io::stdin().is_terminal() {
        eprintln!("{text}");
        return Ok(Some(command));
    }
    Ok(terminal::ask_yes(&text, "停用它吗？").then_some(command))
}
