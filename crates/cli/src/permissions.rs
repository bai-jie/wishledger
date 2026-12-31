//! `wishledger permissions --set`：收紧一条权限，或放回“允许”。`wishledger contracts`：看约定。

use std::{fmt::Write, io::IsTerminal};

use wishledger_core::{
    Command, Response,
    agent::AGENT,
    approver::{Choice, Outcome, Requester},
    auto_allowed::{AgreedHow, AutoAllowed, AutoItem, AutoWhat},
    contract::{Contract, ContractField},
    manifest::PermissionItem,
    optional::{OptionalChoice, OptionalNow},
    sends::{Always, Lasts, PerDay, Terms},
    switches::{PermissionEntry, Through},
};

use crate::{
    Client, UNEXPECTED,
    show::{self, block, clean, esc, plain},
    terminal,
};

#[derive(clap::Subcommand)]
pub enum ContractAction {
    /// 看一种能力会交出去什么、拿回来什么、哪些不记账
    Show {
        /// 能力，如 fs.read、docx.text@1
        capability: String,
        /// 对哪个应用来说：问模型记不记内容，每个应用可以不同；别的应用实现的能力，看它带的那一份
        #[arg(long)]
        app: Option<String>,
    },
    /// 给自己写的应用放一份约定，并写好类型声明：先找 wishledger 定的，再找装着的应用里的
    Add {
        /// 应用目录
        dir: std::path::PathBuf,
        /// 能力，如 docx.text@1
        name: String,
        /// 找到几份不同的时选哪一份：写校验和的开头
        #[arg(long)]
        pick: Option<String>,
    },
}

fn choice(s: &str) -> Result<Choice, String> {
    Ok(match s {
        "allow" => Choice::Allow,
        "ask" => Choice::Ask,
        "deny" => Choice::Deny,
        _ => return Err(format!("{s:?} 要写成 allow、ask（每次问我）或 deny")),
    })
}

/// `--optional` 的选择。
pub fn refuse(s: &str) -> Result<bool, String> {
    match s {
        "ask" => Ok(false),
        "deny" => Ok(true),
        "allow" => Err("这里不能给：在它的界面里用到这个功能时，看着内容给".into()),
        _ => Err(format!("{s:?} 要写成 ask（用到时问我）或 deny（不给）")),
    }
}

/// 往网站提交的选 allow 时，自动提交到什么程度。没写的照现在的。
#[derive(clap::Args)]
pub struct AutoArgs {
    /// 往网站提交的选 allow 时：24 小时内最多自动提交几次，或 unlimited（不限）；到了就先问你。默认 20
    #[arg(long, requires = "set", value_name = "次数|unlimited")]
    per_day: Option<String>,
    /// 往网站提交的选 allow 时：自动提交多久，从现在算起；到期就回到每次问你。默认 always（一直）
    #[arg(long, requires = "set", value_name = "always|day|week|month")]
    lasts: Option<String>,
    /// 往网站提交的选 allow 时：action 只在你操作它时直接提交，它自己运行时先问你；any 都直接提交。默认 any
    #[arg(long, requires = "set", value_name = "any|action")]
    when: Option<String>,
    /// 只改别的应用请求它时直接提交的那一条，写请求方：ask 是收回，allow 是改次数、期限
    #[arg(long = "for", requires = "set", value_name = "请求方")]
    by: Option<String>,
}

impl AutoArgs {
    fn per_day(&self) -> Result<Option<PerDay>, String> {
        let one = |s: &String| match s.as_str() {
            "unlimited" => Ok(PerDay { most: None }),
            n => (n.parse().map(|n| PerDay { most: Some(n) }))
                .map_err(|_| format!("{s:?} 要写成一个数，或 unlimited（不限）")),
        };
        self.per_day.as_ref().map(one).transpose()
    }

    fn lasts(&self) -> Result<Option<Lasts>, String> {
        let one = |s: &String| {
            Ok(match s.as_str() {
                "always" => Lasts::Always,
                "day" => Lasts::Day,
                "week" => Lasts::Week,
                "month" => Lasts::Month,
                _ => {
                    return Err(format!(
                        "{s:?} 要写成 always（一直）、day（一天）、week（一周）或 month（一个月）"
                    ));
                }
            })
        };
        self.lasts.as_ref().map(one).transpose()
    }

    fn only_action(&self) -> Result<Option<bool>, String> {
        let one = |s: &String| match s.as_str() {
            "any" => Ok(false),
            "action" => Ok(true),
            _ => Err(format!("{s:?} 要写成 any 或 action（只在你操作它时）")),
        };
        self.when.as_ref().map(one).transpose()
    }
}

/// 自动提交到什么程度。
pub fn terms(t: &Terms) -> String {
    let mut out = times(&t.per_day);
    if let Some(until) = t.until {
        let _ = write!(out, "；到 {} 为止", show::time(until));
    }
    if t.when.is_some() {
        out += ONLY_ACTION;
    }
    out
}

const ONLY_ACTION: &str = "；只在你操作它时直接提交，它自己运行时先问你";

fn times(n: &PerDay) -> String {
    match n.most {
        Some(n) => format!("24 小时内最多自动提交 {n} 次，到了就先问你"),
        None => "自动提交不限次数".into(),
    }
}

/// 放进命令里给用户复制的参数。
fn quoted(s: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./:@~*".contains(c);
    match !s.is_empty() && s.chars().all(safe) && !s.contains('*') {
        true => s.into(),
        false => format!("'{}'", esc(s).replace('\'', r"'\''")),
    }
}

/// 看约定的命令里写明是哪个应用：问模型时记不记内容，每个应用可以不同。
pub fn of_app(app: &str) -> String {
    match plain(app) && app != AGENT {
        true => format!(" --app {app}"),
        false => String::new(),
    }
}

/// 命令行里怎样写由谁请求：`应用/能力`，几层的用逗号隔开。
fn chain(by: &[Requester]) -> String {
    let one = |r: &Requester| match r {
        Requester::App { id, capability } => format!("{id}/{capability}"),
        Requester::Unknown => "?".into(),
    };
    by.iter().map(one).collect::<Vec<_>>().join(",")
}

/// `--for` 写的是哪一条。只有一条是这几个应用的，可以不写能力。
fn asked_for<'a>(all: &[&'a Through], who: &str) -> Result<&'a Through, String> {
    let apps = |t: &Through| {
        let all = chain(&t.by);
        let ids = all.split(',').filter_map(|x| x.split('/').next());
        ids.collect::<Vec<_>>().join(",")
    };
    if let Some(t) = all.iter().find(|t| chain(&t.by) == who) {
        return Ok(t);
    }
    let found: Vec<_> = all.iter().filter(|t| apps(t) == who).collect();
    match found[..] {
        [t] => Ok(t),
        [] => Err(format!("没有允许过 {who:?} 请求它时直接提交")),
        _ => {
            let all: Vec<_> = found.iter().map(|t| chain(&t.by)).collect();
            Err(format!("有几条，要连能力一起写：{}", all.join("、")))
        }
    }
}

/// `--for`：别的应用请求它时直接提交的那一条。
fn set_through(
    c: &Client,
    app: String,
    of: PermissionItem,
    to: Choice,
    auto: &AutoArgs,
    who: &str,
) -> Result<Command, String> {
    let Response::Permissions(r) = c.run(Command::Permissions {
        app: app.clone(),
        active: true,
    })?
    else {
        return Err(UNEXPECTED.into());
    };
    let all: Vec<_> = (r.items.iter().filter(|e| e.of == of))
        .flat_map(|e| &e.through)
        .collect();
    let t = asked_for(&all, who)?;
    if auto.when.is_some() {
        return Err("--when 只管它自己要提交的，不能和 --for 一起写".into());
    }
    Ok(Command::SetThrough {
        app,
        of,
        by: t.by.clone(),
        to: match to {
            Choice::Ask => None,
            Choice::Allow => Some(Always {
                most: auto.per_day()?.unwrap_or(t.auto.terms.per_day).most,
                lasts: auto.lasts()?,
                only_action: None,
            }),
            Choice::Deny => {
                return Err(
                    "和 --for 一起只能写 ask（收回）或 allow（改次数、期限）；谁请求都不让它提交，就去掉 --for"
                        .into(),
                );
            }
        },
    })
}

/// 只管由谁请求出来的；应用自己要提交的为空。
fn requested(by: &[Requester], names: &[String]) -> String {
    let who: Vec<_> = (names.iter().zip(by))
        .map(|(name, r)| match r {
            Requester::App { id, .. } => show::named(name, id),
            Requester::Unknown => esc(name),
        })
        .collect();
    match who.is_empty() {
        true => String::new(),
        false => format!("{} 请求时，", who.join(" 经 ")),
    }
}

/// 别的应用请求它时直接提交的，和怎样收回。
fn through(t: &Through) -> String {
    let mut out = format!(
        "{}{} 直接提交到 {}：{}；已经 {} 次",
        requested(&t.by, &t.who),
        show::named(&t.name, &t.app),
        esc(&t.sites.join("、")),
        terms(&t.auto.terms),
        t.auto.used
    );
    if let Some(why) = &t.ended {
        let _ = write!(out, "\n        现在不算数了：{}", esc(why));
    }
    let _ = write!(out, "\n        收回：{}", take_back(&t.app, &t.of, &t.by));
    out
}

fn take_back(app: &str, of: &PermissionItem, by: &[Requester]) -> String {
    let by = match by.is_empty() {
        true => String::new(),
        false => format!(" --for {}", quoted(&chain(by))),
    };
    format!(
        "wishledger permissions {} --set {} ask{by}",
        esc(app),
        quoted(&of.to_string())
    )
}

/// 要直接执行的命令；用户没有同意就返回 None。
pub fn set(
    c: &Client,
    app: String,
    key: &str,
    to: &str,
    auto: &AutoArgs,
    yes: bool,
    json: bool,
) -> Result<Option<Command>, String> {
    let to = choice(to)?;
    let (per_day, lasts, only_action) = (auto.per_day()?, auto.lasts()?, auto.only_action()?);
    let of = PermissionItem::from(key);
    if let Some(who) = &auto.by {
        return set_through(c, app, of, to, auto, who).map(Some);
    }
    let mut entry: Option<PermissionEntry> = None;
    // 待启用的版本里没有的，可能在正在用的版本里
    for active in [false, true] {
        let command = Command::Permissions {
            app: app.clone(),
            active,
        };
        match c.run(command) {
            Ok(Response::Permissions(r)) => {
                entry = entry.or(r.items.into_iter().find(|e| e.of == of));
            }
            Ok(_) => return Err(UNEXPECTED.into()),
            // 应用已经卸载，还留着开关：可以去掉，由核心核对
            Err(e) if !active && to != Choice::Allow => return Err(e),
            Err(_) => {}
        }
    }
    let command = Command::SetPermission {
        app: app.clone(),
        of,
        choice: to,
        seen: entry.as_ref().and_then(|e| e.seen.clone()),
        per_day,
        lasts,
        only_action,
        active: false,
    };
    let Some(e) = entry else {
        // 不在清单里的只能去掉，由核心核对
        return Ok(Some(command));
    };
    if to != Choice::Allow {
        let notes = if to == Choice::Ask {
            &e.if_ask
        } else {
            &e.if_deny
        };
        if !json && e.choices.contains(&to) {
            for n in notes {
                println!("{}", esc(n));
            }
        }
        return Ok(Some(command));
    }
    let same = per_day.is_none() && lasts.is_none() && only_action.is_none();
    if e.choice == Choice::Allow && same || yes {
        return Ok(Some(command));
    }
    // 本来就不是“允许”的，谈不上放回
    let back = match Choice::unset(&e.of.permission) {
        Choice::Allow => "放回",
        _ => "改成",
    };
    let mut text = format!(
        "“{}”现在是“{}”。{back}“允许”，它就能直接做，不再问你。",
        name(&e),
        e.choice.title()
    );
    if let Some(a) = &e.auto {
        let n = per_day.unwrap_or(a.terms.per_day);
        let _ = write!(text, "\n{}", times(&n));
        let still = a.terms.until.filter(|_| !a.expired);
        match (lasts, still) {
            (Some(Lasts::Day), _) => text += "；从现在起一天，之后每次问你",
            (Some(Lasts::Week), _) => text += "；从现在起一周，之后每次问你",
            (Some(Lasts::Month), _) => text += "；从现在起 30 天，之后每次问你",
            (None, Some(t)) => {
                let _ = write!(text, "；到 {} 为止", show::time(t));
            }
            _ => {}
        }
        if only_action.unwrap_or(a.terms.when.is_some()) {
            text += ONLY_ACTION;
        }
        text += "。";
        if n.most.is_none() {
            let _ = write!(
                text,
                "提交多少次都不会再问你，发出去的收不回；24 小时内到了 {} 次会通知你一声，但不会停下来。\n\
                 用 wishledger auto 看提交了几次、改回每次问你。",
                a.notice
            );
        }
    }
    if let Some(s) = &e.other_scope {
        let _ = write!(text, "\n{OTHER}{}，也一起放开。", esc(s));
    }
    if !e.opens.is_empty() {
        text += "\n注意：";
        for o in &e.opens {
            let _ = write!(text, "\n  - {}", esc(o));
        }
        text += &whole(&e.allows_full);
    }
    let text = clean(&text);
    if json || !std::io::stdin().is_terminal() {
        eprintln!("{text}\n还没有改。确定的话加上 --yes 再运行一次");
        return Ok(None);
    }
    Ok(terminal::ask_yes(&text, &format!("{back}“允许”吗？")).then_some(command))
}

const OTHER: &str = "正在用的和待启用的版本里，这一条管的地方不一样，另一处是：";

pub fn name(e: &PermissionEntry) -> String {
    let scope = match &e.scope {
        Some(s) => format!("：{}", esc(s)),
        None if e.unset => "：设置还没有填".into(),
        None => String::new(),
    };
    format!("{}{scope}", esc(&e.title))
}

/// 限定的全文：写死的内容都在里面。
pub fn whole(full: &str) -> String {
    match full.is_empty() {
        true => String::new(),
        false => {
            let lines = full.lines().map(|l| format!("\n    {}", esc(l)));
            format!("\n限定的全文：{}", lines.collect::<String>())
        }
    }
}

/// 用到时才要的，按功能一组一组。
pub fn optional(app: &str, all: &[OptionalNow], entries: &[PermissionEntry]) -> String {
    let mut out = String::new();
    if all.is_empty() {
        return out;
    }
    out += "用到时才要的，在它的界面里用到时再问你：\n";
    for g in all {
        let on = g.switch.as_ref().is_some_and(|s| s.on);
        let now = match g.choice {
            _ if on => "开关打开着",
            Some(OptionalChoice::Given) => "已经给了",
            Some(OptionalChoice::Refused) => "不给",
            None => "用到时问我",
        };
        let _ = writeln!(out, "  - [{now}] “{}”（{}）", esc(&g.title), esc(&g.name));
        let alone = match &g.switch {
            Some(s) if on => format!("它自己运行时也有；收回会关掉“{}”", esc(&s.title)),
            Some(s) => format!("它自己运行时用不了，除非打开设置“{}”", esc(&s.title)),
            None => "它自己运行时用不了".into(),
        };
        let _ = writeln!(out, "      {alone}");
        for e in entries.iter().filter(|e| g.items.contains(&e.key)) {
            let _ = writeln!(out, "      {}", name(e));
            for s in &e.allows {
                let _ = writeln!(out, "        {}", esc(s));
            }
        }
        if !g.unset.is_empty() {
            let _ = writeln!(out, "      要先填好设置：{}", esc(&g.unset.join("、")));
        }
        if let Some(t) = g.missed {
            let _ = writeln!(out, "      {} 它自己运行时要用，没有得到", show::time(t));
        }
    }
    if plain(app) {
        let _ = writeln!(
            out,
            "收回或不给，马上生效：wishledger permissions {app} --optional 哪一组 ask|deny"
        );
    }
    out
}

/// 每一条权限：选了什么、为什么不能选、更严的规则，和看约定的命令。
pub fn entries(app: &str, all: &[PermissionEntry]) -> String {
    if all.is_empty() {
        return "没有申请任何权限\n".into();
    }
    let mut out = String::from("允许它做的：\n");
    let mut before = "";
    // 用到时才要的另外列
    for e in all.iter().filter(|e| e.optional.is_none()) {
        let added = if e.added {
            "（新版本多要的）"
        } else {
            ""
        };
        let _ = writeln!(out, "  - [{}] {}{added}", e.choice.title(), name(e));
        match (&e.auto, e.auto.as_ref().and_then(|a| a.terms.until)) {
            (Some(a), _) if e.choice == Choice::Allow => {
                let _ = writeln!(out, "      {}；已经 {} 次", terms(&a.terms), a.used);
            }
            (Some(a), Some(t)) if a.expired => {
                let t = show::time(t);
                let _ = writeln!(out, "      你允许它自动提交到 {t}，已到期，现在每次问你");
            }
            _ => {}
        }
        for s in &e.allows {
            let _ = writeln!(out, "      {}", esc(s));
        }
        if before != e.of.permission {
            let _ = writeln!(out, "      {}：{}", esc(&e.of.permission), esc(&e.about));
            if let Some((first, more)) = e.contracts.split_first() {
                let more = match more.is_empty() {
                    true => String::new(),
                    false => format!("（还有 {}）", esc(&more.join("、"))),
                };
                let (first, of) = (esc(first), of_app(app));
                let _ = writeln!(
                    out,
                    "      约定：wishledger contracts show {first}{of}{more}"
                );
            }
        }
        before = &e.of.permission;
        if let Some(s) = &e.other_scope {
            let _ = writeln!(out, "      {OTHER}{}", esc(s));
        }
        for s in &e.stricter {
            let _ = writeln!(out, "      {}", esc(&s.text));
        }
        for t in &e.through {
            let _ = writeln!(out, "      {}", through(t));
        }
        match &e.fixed {
            Some(why) => {
                let _ = writeln!(out, "      不能单独关：{}", esc(why));
            }
            None if plain(app) => {
                let _ = writeln!(out, "      哪一条：{}", quoted(&e.key));
            }
            None => {}
        }
    }
    if plain(app) {
        let _ = writeln!(
            out,
            "收紧一条，马上生效：wishledger permissions {app} --set 哪一条 ask|deny|allow"
        );
    }
    out
}

fn fields(out: &mut String, all: &[ContractField], depth: usize) {
    for f in all {
        let optional = if f.optional { "，可以没有" } else { "" };
        let name = match &f.title {
            Some(t) => format!("{}（{}，", esc(t), esc(&f.name)),
            None => format!("{}（", esc(&f.name)),
        };
        let _ = write!(
            out,
            "\n{}{name}{}{optional}）{}",
            "  ".repeat(depth),
            esc(&f.kind),
            esc(&f.description)
        );
        if let Some(u) = &f.unrecorded {
            let _ = write!(out, "\n{}  {}", "  ".repeat(depth), esc(u));
        }
        fields(out, &f.fields, depth + 1);
    }
}

pub fn contract(c: &Contract) -> String {
    let mut out = format!("{}，{} 定的", esc(&c.capability), esc(&c.set_by));
    // 应用自己定的，名字、说明都是它说的：每行带竖线，不会当成系统说的
    let mut said = esc(&c.title);
    if !c.description.is_empty() {
        let _ = write!(said, "\n{}", esc(&c.description));
    }
    for (title, all) in [("交出去", &c.request), ("拿回来", &c.reply)] {
        let none = if all.is_empty() { "没有" } else { "" };
        let _ = write!(said, "\n{title}：{none}");
        fields(&mut said, all, 1);
    }
    for n in &c.notes {
        let _ = write!(said, "\n说明：{}", esc(n));
    }
    match c.own {
        true => {
            let _ = write!(out, "\n它自己说是：{}", block(&said));
        }
        false => {
            let _ = write!(out, "\n{said}");
        }
    }
    let _ = write!(out, "\n交给：{}", esc(&c.handled_by));
    for r in &c.remarks {
        let _ = write!(out, "\n{}", esc(r));
    }
    let raw = |v: &serde_json::Value| serde_json::to_string_pretty(v).unwrap_or_default();
    if let Some(s) = &c.sha256 {
        let _ = write!(out, "\n校验和：{}", esc(s));
    }
    for e in &c.examples {
        let _ = write!(
            out,
            "\n例子“{}”\n  请求：{}\n  回复：{}",
            esc(&e.name),
            block(&clip(&raw(&e.request))),
            block(&clip(&raw(&e.reply)))
        );
    }
    let _ = write!(
        out,
        "\n原始格式（JSON Schema）\n  请求：{}\n  回复：{}",
        block(&raw(&c.request_schema)),
        block(&raw(&c.reply_schema))
    );
    clean(&out)
}

/// 例子可能带着整个文件，只看开头。
fn clip(s: &str) -> String {
    match s.char_indices().nth(2000) {
        Some((i, _)) => format!("{}\n……（后面还有 {} 字节）", &s[..i], s.len() - i),
        None => s.into(),
    }
}

/// 不问就会做的一条，和怎样收回。
fn auto_item(app: Option<&str>, i: &AutoItem) -> String {
    let (what, undo) = match &i.what {
        AutoWhat::Rule { rule } => {
            let undo = match rule.spec.outcome {
                Outcome::Allow => format!("wishledger rules remove {}", rule.id),
                _ => format!("wishledger auto --ask {}", rule.id),
            };
            (show::rule(rule), undo)
        }
        AutoWhat::Files { dirs } => {
            let at = match dirs.is_empty() {
                true => String::new(),
                false => format!("（现在是 {}）", esc(&dirs.join("、"))),
            };
            (format!("在工作目录里读写文件{at}"), String::new())
        }
        AutoWhat::Commands { run, dir, .. } => (
            format!("agent（运行 {run}）在 {} 里执行任何命令", esc(dir)),
            String::new(),
        ),
        AutoWhat::WholeRun {
            request,
            run,
            name,
            about,
            left,
            ..
        } => {
            let left = left.map(|n| format!("，最多再 {n} 次"));
            (
                format!(
                    "{}（运行 {run}）：{}{}",
                    esc(name),
                    esc(about),
                    left.unwrap_or_default()
                ),
                format!("wishledger auto --end-run {request}"),
            )
        }
        AutoWhat::Send {
            app,
            name,
            of,
            site,
            auto,
            can_send,
            by,
            who,
            ..
        } => (
            format!(
                "{}{} 往 {} 提交内容，{}{}",
                requested(by, who),
                show::named(name, app),
                esc(site),
                terms(&auto.terms),
                (can_send.iter())
                    .map(|s| format!("\n    {}", esc(s)))
                    .collect::<String>()
            ),
            take_back(app, of, by),
        ),
        AutoWhat::Port {
            name,
            to,
            device,
            connections,
            ..
        } => {
            let now = match connections {
                0 => String::new(),
                n => format!("，现在有 {n} 条连接"),
            };
            let (on, name) = (esc(&device.name), esc(name));
            (
                format!("“{on}”能连到 {}（{name}）{now}", esc(to)),
                format!("wishledger ports revoke {} {}", quoted(&name), quoted(&on)),
            )
        }
        AutoWhat::Permission {
            key,
            title,
            scope,
            choices,
            optional,
            ..
        } => {
            let to = match choices.contains(&Choice::Ask) {
                true => "ask",
                false => "deny",
            };
            let scope = scope.as_ref().map(|s| format!("：{}", esc(s)));
            let what = format!("{}{}", esc(title), scope.unwrap_or_default());
            let app = app.unwrap_or_default();
            match optional {
                Some(g) => (
                    format!("{what}（只在你操作时，用于“{}”）", esc(&g.title)),
                    format!(
                        "wishledger permissions {app} --optional {} ask",
                        esc(&g.name)
                    ),
                ),
                None => (
                    what,
                    format!("wishledger permissions {app} --set {} {to}", esc(key)),
                ),
            }
        }
    };
    let how = match i.how {
        AgreedHow::Enabling => "启用时同意的",
        AgreedHow::Permission => "在权限里改回来的",
        AgreedHow::Rule => "你加的规则",
        AgreedHow::Approving => "批准时选的",
        AgreedHow::Starting => "启动 agent 时选的",
        AgreedHow::Listed => "你写在端口转发里的",
    };
    let since = match i.since {
        Some(t) => format!("{}，{how}", show::time(t)),
        None => format!("{how}，不知道是什么时候"),
    };
    let used = match (i.used.last, i.used.partial) {
        (Some(t), _) if i.how == AgreedHow::Listed => format!("最近一次连过来 {}", show::time(t)),
        (None, _) if i.how == AgreedHow::Listed => "还没有用过".into(),
        (Some(t), p) => format!(
            "最近 {}，24 小时内{} {} 次",
            show::time(t),
            if p { "至少" } else { "" },
            i.used.day
        ),
        (None, true) => "最近没有用过".into(),
        (None, false) => "还没有用过".into(),
    };
    let mut out = format!("  - {what}\n      {since}；{used}");
    for w in i.why.iter().chain(&i.partly) {
        out += &format!("\n      {}", esc(w));
    }
    out + &match &i.fixed {
        Some(why) => format!("\n      不能单独收回：{}", esc(why)),
        None => format!("\n      收回：{undo}"),
    }
}

pub fn auto(a: &AutoAllowed) -> String {
    let mut out = String::from("这些不问你就会做：");
    let mut part = |title: String, app: Option<&str>, items: &[AutoItem]| {
        if !items.is_empty() {
            let items: Vec<_> = items.iter().map(|i| auto_item(app, i)).collect();
            out += &format!("\n{title}\n{}", items.join("\n"));
        }
    };
    part(
        "往网站提交（内容不会先给你看，发出去的收不回）".into(),
        None,
        &a.sends,
    );
    part("agent".into(), None, &a.agent);
    part("别的设备能连到的端口".into(), None, &a.ports);
    let decider = a.decider.as_deref().map(esc).unwrap_or_default();
    part(
        format!("交给模型决定的（由 {decider} 替你决定，它可能判断错；拿不准时才问你）"),
        None,
        &a.model,
    );
    part("只在这次运行里".into(), None, &a.running);
    for x in &a.apps {
        part(
            format!("应用 {}", show::named(&x.name, &x.app)),
            Some(&x.app),
            &x.items,
        );
    }
    let lists = [&a.sends, &a.agent, &a.ports, &a.model, &a.running];
    match lists.iter().all(|x| x.is_empty()) && a.apps.is_empty() {
        true => "没有不问你就会做的".into(),
        false => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wishledger_core::switches::AutoSends;

    fn through(by: &[(&str, &str)]) -> Through {
        let one = |(id, capability): &(&str, &str)| Requester::App {
            id: (*id).into(),
            capability: (*capability).into(),
        };
        Through {
            app: "relay".into(),
            name: "代发".into(),
            of: "net.send:a.example.com".into(),
            by: by.iter().map(one).collect(),
            who: by.iter().map(|(id, _)| format!("应用{id}")).collect(),
            sites: vec!["a.example.com".into()],
            ended: None,
            auto: AutoSends {
                terms: Terms::default(),
                expired: false,
                alone: false,
                can_limit: false,
                used: 3,
                notice: 5000,
            },
        }
    }

    #[test]
    fn whose_requests_can_be_written_short_when_it_is_clear() {
        let all = [
            through(&[("live", "message.send@1")]),
            through(&[("far", "mid.say@1"), ("mid", "message.send@1")]),
            through(&[("two", "a.b@1")]),
            through(&[("two", "a.c@1")]),
        ];
        let all: Vec<_> = all.iter().collect();
        let find = |who: &str| asked_for(&all, who).map(|t| chain(&t.by));
        for t in &all {
            assert_eq!(find(&chain(&t.by)), Ok(chain(&t.by)), "写全的总能找到");
        }
        assert_eq!(find("live"), Ok("live/message.send@1".into()));
        let far = "far/mid.say@1,mid/message.send@1";
        assert_eq!(find("far,mid"), Ok(far.into()));
        let x = find("two").unwrap_err();
        assert!(x.contains("two/a.b@1、two/a.c@1"), "{x}");
        for who in ["mid", "far", "live/a.b@1", "", "nobody"] {
            assert!(find(who).unwrap_err().contains("没有允许过"), "{who}");
        }
        // 列出来的命令照抄就是那一条
        let text = super::through(all[1]);
        assert!(text.contains("请求时，"), "{text}");
        let command =
            format!("wishledger permissions relay --set net.send:a.example.com ask --for '{far}'");
        assert!(text.contains(&command), "{text}");
    }
}
