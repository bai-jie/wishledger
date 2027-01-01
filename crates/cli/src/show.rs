//! 把结果变成给人看的文字。内容可能来自网页、应用、文件名、agent，约定见 command.rs 开头：
//! 单行的字段用 `esc`，多行的用 `block`（每行带前缀），这样伪造不出系统说的话。

use std::fmt::Write;

use wishledger_core::{
    Response,
    approver::{ASK_LLM, Answer, Asked, ListedRule, Outcome, Rule, requesters},
    asking::PendingApproval,
    builtin::time::local,
    capability::{self, TextEncoding},
    command::*,
    contract_value::AskedField,
    devices::{Device, DeviceKey, DeviceRights, OnDevice},
    examples::ExampleResult,
    failure::Failure,
    handed::HandedOver,
    linking::{
        DeviceNow, DevicesInfo, Given, GivingInfo, GivingNow, HelpingNow, IdentityNow, Introduced,
        LinkState, Offered,
    },
    llm::LlmUse,
    mail::Place,
    manifest::{Example, ExampleRequest, ON, Package, SettingKind},
    ports::{PortEntry, PortsInfo},
    progress::{FileProgress, StepKind, WishProgress},
    review::PermissionReview,
    secrets::{SecretInfo, SecretPlace, SecretStore, site_in},
    send_items::{ItemName, ItemValue, SendItems},
    switches::{GrownItem, item_text},
    text::exact,
    timeline::{EntryKind, Flag, Operation, OperationStatus, RunDetail, TimelineEntry},
    types::Resource,
    unanswered::Unanswered,
    wish::{ExampleChange, Speaker, Wish, WishStage, WishStatus, fix::FixResult},
};

pub use wishledger_core::text::{escape as esc, json_text};

use crate::{contents, data, explain, fix, looks, mail, models, permissions, providers, uninstall};

/// 最后一道：除了换行，不输出任何会操纵终端的字符。拼好的文字用它，单个字段用 `esc`。
pub fn clean(s: &str) -> String {
    s.split('\n').map(esc).collect::<Vec<_>>().join("\n")
}

/// 多行内容，每行带 `| `。
pub fn block(s: &str) -> String {
    let lines = s.trim_end_matches('\n').split('\n');
    lines.map(|l| format!("\n        | {}", esc(l))).collect()
}

/// 自己折行：接着上一行的部分以 `:` 开头。否则靠很多空格把后面的字挤到终端的下一行，
/// 看起来就像另起了一行。
pub fn fold(text: &str, width: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut used = 0;
        for c in line.chars() {
            let w = if c.is_ascii() { 1 } else { 2 };
            if used + w > width.max(20) {
                out.push_str("\n        : ");
                used = 10;
            }
            out.push(c);
            used += w;
        }
    }
    out
}

/// 只有一行就接在后面，否则另起几行。
pub fn inline_or_block(s: &str) -> String {
    let s = s.trim_end();
    if s.contains('\n') { block(s) } else { esc(s) }
}

/// 能不能原样放进让用户复制的命令。
pub fn plain(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && (id.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 名称由应用自己写，编号才认得准，所以两个都显示。
pub fn named(name: &str, id: &str) -> String {
    if name == id {
        esc(id)
    } else {
        format!("{}（{}）", esc(name), esc(id))
    }
}

pub fn time(ms: i64) -> String {
    local(ms).format("%m-%d %H:%M").to_string()
}

fn list(out: &mut String, title: &str, items: &[String]) {
    if !items.is_empty() {
        let _ = writeln!(out, "{title}：");
        for i in items {
            let _ = writeln!(out, "  - {}", esc(i));
        }
    }
}

pub fn review(r: &PermissionReview) -> String {
    let mut out = format!("应用 {} 版本 {}\n", named(&r.name, &r.app), r.version);
    list(&mut out, "什么时候运行", &r.triggers);
    out += &permissions::entries(&r.app, &r.items);
    out += &permissions::optional(&r.app, &r.optional, &r.items);
    if r.pure {
        out += "没有任何权限：拿不到你的文件，不能联网，也留不下内容\n";
    }
    list(&mut out, "由谁来做", &providers::needs(&r.needs));
    list(&mut out, "可以一起启用的", &providers::offered(r));
    list(&mut out, "以前选的对不上了", &r.unmatched);
    list(&mut out, "供其他应用请求的能力", &r.provides);
    list(&mut out, "和正在用的版本相比", &r.changes);
    let risks: Vec<_> = (r.risks.iter())
        .map(|x| match r.closed.iter().find(|c| c.risk == *x) {
            Some(c) => format!("{x}（{}）", c.why),
            None => match r.later.iter().find(|c| c.risk == *x) {
                Some(c) => format!("{x}（{}）", c.why),
                None => x.clone(),
            },
        })
        .collect();
    if let Some(g) = &r.grown {
        let one = |i: &GrownItem| match i.before.is_empty() {
            true => format!("{}，原来没有", i.key),
            false => format!("{}，原来是：{}", i.key, i.before.join("；")),
        };
        let items = g.items.iter().map(one);
        let more = (g.triggers.iter().map(|t| format!("运行时机：{t}")))
            .chain(g.provides.iter().map(|p| format!("供别的应用请求：{p}")));
        let all: Vec<_> = items.chain(more).collect();
        list(&mut out, "变大了，或说不准大小的", &all);
    }
    list(&mut out, "注意", &risks);
    list(&mut out, "收紧以后还会", &r.left);
    list(&mut out, "还没填的必填设置", &r.missing_settings);
    clean(out.trim_end())
}

/// 预演给出的细节是什么。
fn detail_title(capability: &str) -> &'static str {
    match capability {
        capability::SEND => "要发出去的全部内容",
        _ => "改动",
    }
}

pub fn plan(p: &Plan) -> String {
    let mut out = format!(
        "计划 {}（{} 版本 {}）\n",
        p.id,
        esc(&p.app),
        p.config.version
    );
    if p.items.is_empty() && p.error.is_none() {
        out.push_str("现在没有要做的事\n");
    }
    for i in &p.items {
        let undo = if i.undoable { "" } else { "（不能撤销）" };
        let by = if i.app_id == p.app {
            String::new()
        } else {
            format!("[{}] ", esc(&i.app_id))
        };
        let _ = writeln!(out, "  - {by}{}{undo}", esc(&i.preview.summary));
        // 写文件的：和原来哪里不同；太长时另外给出要写的全部内容
        if !i.preview.detail.is_empty() {
            let _ = writeln!(
                out,
                "    {}：{}",
                detail_title(&i.capability),
                block(&i.preview.detail)
            );
        }
        if let (true, Some(s)) = (i.preview.truncated, i.args["content"].as_str()) {
            let _ = writeln!(
                out,
                "    改动太长，上面不完整。要写的全部内容：{}",
                block(s)
            );
        }
    }
    if !p.starts.is_empty() {
        let _ = writeln!(
            out,
            "还会启动这些应用，它们会做什么没有预演：{}",
            esc(&p.starts.join("、"))
        );
    }
    list(&mut out, "预演中失败或被拒绝的请求", &p.problems);
    if let Some(s) = &p.app_says {
        let _ = writeln!(out, "应用说：{}", esc(s));
    }
    match &p.error {
        Some(e) => {
            let _ = writeln!(out, "预演失败，不能确认：{}", inline_or_block(e));
            let _ = writeln!(out, "看原因，让模型修：wishledger fix {}", p.run_id);
        }
        None => {
            let then = if p.enables { "并启用" } else { "" };
            let _ = writeln!(
                out,
                "还没有执行。确认后只执行上面这些{then}：wishledger confirm {}",
                p.id
            );
        }
    }
    clean(out.trim_end())
}

/// 启用前看的：打开时的样子在前，权限挨着后面的问题，不会被长的界面挤走。
pub fn look(v: &AppView, r: &PermissionReview) -> String {
    const MAX: usize = 40;
    let text = v.view.text();
    let lines: Vec<_> = text.lines().collect();
    let mut out = format!(
        "打开时的样子（文字由应用提供）：{}",
        block(&lines[..lines.len().min(MAX)].join("\n"))
    );
    if lines.len() > MAX {
        let _ = write!(out, "\n        还有 {} 行", lines.len() - MAX);
    }
    format!("{out}\n\n{}", review(r))
}

/// 只有界面的应用启用了。
pub fn enabled(app: &str) -> String {
    format!(
        "应用 {} 已启用。运行 wishledger ui，在浏览器里打开它",
        esc(app)
    )
}

fn executed(r: &ExecutionResult) -> String {
    let mut out = format!("运行 {}：完成 {} 项\n", r.run_id, r.done.len());
    for d in &r.done {
        let _ = writeln!(out, "  - {}", esc(d));
    }
    let skipped: Vec<_> = r
        .skipped
        .iter()
        .map(|s| format!("{}：{}", s.summary, s.reason))
        .collect();
    list(&mut out, "没有做，请自己看一下", &skipped);
    list(&mut out, "删除了已空的目录", &r.removed_dirs);
    if r.enabled {
        out.push_str("应用已启用，会按 trigger 继续运行；不想让它再做就停用它\n");
    }
    clean(out.trim_end())
}

fn flag(f: &Flag) -> &'static str {
    match f {
        Flag::Failed => "失败",
        Flag::Denied => "被拒绝",
        Flag::RequestFailed => "有请求失败",
        Flag::Unknown => "结果未知",
        Flag::Paused => "已暂停",
        Flag::FirstSeen => "首次",
    }
}

fn entry(e: &TimelineEntry) -> String {
    let id = e.run_id.map_or(String::new(), |i| i.to_string());
    let kind = match e.kind {
        EntryKind::Run | EntryKind::Notice | EntryKind::Preview => "",
        EntryKind::Plan => "[执行计划] ",
        EntryKind::Enable => "",
        EntryKind::Undo => "[撤销] ",
        EntryKind::Agent => "[agent] ",
        EntryKind::Action => "[界面操作] ",
    };
    let kind = match &e.action {
        Some(a) => format!("{kind}你点了“{}”，", esc(a)),
        None => kind.into(),
    };
    let mut out = format!(
        "{id:>6}  {}  {}：{kind}{}",
        time(e.time),
        named(&e.app_name, &e.app_id),
        esc(&e.summary)
    );
    if let Some(by) = &e.requested_by {
        let _ = write!(out, "（应 {} 的请求）", esc(by));
    }
    if let Some(d) = &e.device {
        let _ = write!(out, "（在{}操作的）", on_device(d));
    }
    if e.merged > 1 {
        let _ = write!(out, "（{} 次", e.merged);
        if e.net_reads > 0 {
            let _ = write!(out, "，共读取网页 {} 次", e.net_reads);
        }
        out.push('）');
    }
    if !e.flags.is_empty() {
        let f: Vec<_> = e.flags.iter().map(flag).collect();
        let _ = write!(out, "【{}】", f.join("、"));
    }
    if e.undoable > 0 {
        let _ = write!(out, " 可撤销 {}", e.undoable);
        if !e.lasting.is_empty() {
            let (can, not) = (e.undo_kinds.join("、"), e.lasting.join("、"));
            let _ = write!(out, "（只有{can}；{not}收不回）");
        }
    }
    if e.undone > 0 {
        let _ = write!(out, " 已撤销 {}", e.undone);
    }
    if e.erased {
        out.push_str(" 内容已由你删除");
    }
    if e.uninstalled {
        out.push_str(" 应用已卸载");
    }
    if let Some(t) = &e.task {
        let line: String = t
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(80)
            .collect();
        let _ = write!(out, "\n        任务：{}", esc(&line));
    }
    if let Some(m) = &e.input_error {
        let _ = write!(
            out,
            "\n        {}，它说：{}",
            match e.did {
                true => "没有做完",
                false => "没有做",
            },
            inline_or_block(m)
        );
    }
    if let Some(e) = &e.error {
        let _ = write!(
            out,
            "\n        {}",
            esc(e.lines().next().unwrap_or_default())
        );
    }
    out
}

fn operation(o: &Operation) -> String {
    let status = match o.status {
        OperationStatus::Succeeded if o.undone_by.is_some() => "已撤销",
        OperationStatus::Succeeded => "完成",
        OperationStatus::Previewed => "只预演",
        OperationStatus::Denied => "拒绝",
        OperationStatus::Failed => "失败",
        OperationStatus::NotExecuted => "没有执行",
        OperationStatus::Unknown => "未知",
        OperationStatus::InProgress => "进行中",
    };
    let mut out = format!(
        "{:>6}  {status}  {}  {}",
        o.request_id,
        esc(&o.capability),
        esc(&o.summary)
    );
    if let Some(c) = &o.contract {
        let title = esc(c.title.as_deref().unwrap_or("（内容已删除）"));
        let _ = match c.ours {
            true => write!(out, "\n        约定：{title}，wishledger 定的"),
            false => write!(out, "\n        约定：应用自己定的，它自己说是：{title}"),
        };
        if let Some(to) = &c.handled_by {
            let _ = write!(out, "；交给了“{}”", esc(to));
        }
    }
    if let Some(b) = &o.basis {
        let _ = write!(out, "\n        依据：{}", esc(b));
    }
    for a in &o.asked {
        let _ = write!(out, "\n        {}", asked(a));
    }
    if let Some(d) = &o.answered_on {
        let _ = write!(out, "\n        在{}答复的", on_device(d));
    }
    if let Some(r) = &o.reason {
        let _ = write!(out, "\n        应用说的原因：{}", esc(r));
    }
    if let Some(e) = &o.error {
        let _ = write!(out, "\n        {}", inline_or_block(e));
    }
    out += &effects(o);
    out += &question(o);
    if !o.purged.is_empty() {
        let what = esc(&o.purged.join("、"));
        let _ = write!(out, "\n        已自动清理：{what}");
    }
    if !o.omitted.is_empty() {
        let what = esc(&o.omitted.join("、"));
        let _ = write!(
            out,
            "\n        较大，没有显示：{what}（export --contents 里有）"
        );
    }
    out
}

/// 在哪台别的设备上。
fn on_device(d: &OnDevice) -> String {
    let gone = if d.removed { "（已移除）" } else { "" };
    format!("“{}”{gone}上", esc(&d.name))
}

fn helping(h: &HelpingNow) -> String {
    let mut out = match &h.at {
        Some(at) => {
            let (address, port) = (esc(&at.address), at.port);
            format!("帮忙连接打开了：{address} 端口 {port}（TCP 和 UDP）")
        }
        None => "帮忙连接没有打开。这台一直开着、从外面连得到的话：wishledger relay on --address <公网 IP 或域名>".into(),
    };
    if !h.helpers.is_empty() {
        let _ = write!(out, "\n帮这一台的：{}", esc(&h.helpers.join("、")));
    }
    if h.at.is_none() {
        return out;
    }
    match &h.trouble {
        Some(why) => {
            let _ = write!(out, "\n现在用不了：{}", esc(why));
        }
        None if h.running => {
            let _ = match &h.connected[..] {
                [] => write!(out, "\n现在没有设备连着"),
                all => write!(out, "\n现在连着 {} 台：{}", all.len(), esc(&all.join("、"))),
            };
        }
        None if h.serving => out += "\n正在打开，过几秒再看",
        None => out += "\nwishledger 要一直开着才能帮忙：运行 wishledger serve",
    }
    let (today, month) = (contents::size(h.today), contents::size(h.month));
    let _ = write!(out, "\n中转了：今天 {today}，最近 30 天 {month}");
    for line in &h.checked {
        let _ = write!(out, "\n{}", esc(line));
    }
    out
}

/// 别的设备介绍来的一台，要不要认得。
pub fn introduced(x: &Introduced) -> String {
    let by: Vec<_> = x.by.iter().map(|n| format!("“{}”", esc(n))).collect();
    let mut out = format!(
        "{}介绍了一台{}，它说自己叫“{}”（名字是它自己起的）",
        by.join("、"),
        x.kind.title(),
        esc(&x.said)
    );
    if x.same_name {
        out += "\n  注意：已经有一台叫这个名字，这一台可能是冒充的";
    }
    if let Some(t) = &x.removed {
        let who = match &t.by {
            Some(by) => format!("“{}”说", esc(by)),
            None => "你".into(),
        };
        let _ = write!(out, "\n  注意：{who}移除过它，{}", time(t.time));
    }
    out
}

/// 别的设备要给这一台的，一项项问以前先写清楚。
pub fn offered(x: &Offered, store: &SecretStore) -> String {
    let mut out = format!(
        "“{}”要给这一台 {} 样，{}。不是你在那台上点的，就不要收",
        esc(&x.name),
        x.secrets.len() + x.services.len() + x.configs.len(),
        time(x.time)
    );
    for s in x.services.iter().filter(|s| !s.usual) {
        let _ = write!(
            out,
            "\n注意：用“{}”时，你的内容会发到 {}。它不是常见的几家，不认得就不要收",
            esc(&s.title),
            esc(&s.base_url)
        );
    }
    if store.place == Some(SecretPlace::File) {
        out += "\n这一台把密钥存成明文，只有你的账号能读";
    }
    out + "\n收下的密钥，哪个应用都还不能用；要用时再到那个应用里选"
}

fn giving(g: &GivingInfo) -> String {
    let mut out = String::new();
    for x in &g.offered {
        let _ = writeln!(
            out,
            "“{}”要给这一台密钥：wishledger devices take",
            esc(&x.name)
        );
    }
    for x in &g.giving {
        let name = esc(&x.name);
        let _ = match &x.now {
            GivingNow::Telling => writeln!(out, "正在告诉“{name}”"),
            GivingNow::Waiting { seconds } => writeln!(
                out,
                "等“{name}”那边同意，还有 {} 分钟。在那台上打开“我的设备”，或运行 wishledger devices take",
                seconds.div_ceil(60)
            ),
            GivingNow::Sending => writeln!(out, "正在给“{name}”"),
            GivingNow::Given => writeln!(out, "“{name}”说存好了"),
            GivingNow::Unknown => {
                writeln!(
                    out,
                    "可能已经给到“{name}”：没有听到答复，不再发，连上以后会问它"
                )
            }
            GivingNow::NotStored => writeln!(out, "“{name}”说没有存下；密钥已经发到过那台"),
            GivingNow::Void { why } => writeln!(out, "没有给“{name}”：{}", esc(why)),
        };
    }
    let line = |x: &Given| {
        let mut s = format!(
            "{}（{}）{}给“{}”，{}",
            esc(&x.secret),
            esc(&x.site),
            if x.stored {
                "给过，"
            } else {
                "可能给过，"
            },
            esc(&x.name),
            time(x.time)
        );
        if x.changed {
            s += "，后来在这一台上换过或删了";
        }
        if x.lost {
            let _ = write!(
                s,
                "\n  那台移除了：到 {} 换掉它，再运行 wishledger devices changed {} {}",
                esc(&x.site),
                &x.device.to_string()[..12],
                esc(&x.secret)
            );
        }
        s
    };
    out + &lines(&g.given, line, "没有给过别的设备密钥")
}

fn devices(i: &DevicesInfo) -> String {
    let mut out = format!("这一台：{}，{}", esc(&i.name), i.kind.title());
    match i.identity {
        _ if !i.on => out += "\n没有打开和其他设备的连接：wishledger devices on",
        IdentityNow::Copied => {
            out += "\n数据是从另一台机器复制来的，先不连别的设备。原来那台不用了：wishledger devices identity keep；两台都要用：wishledger devices identity new（要重新配对）";
        }
        IdentityNow::Lost => {
            out += "\n这一台的私钥打不开了，要换新的，再重新配对：wishledger devices identity new";
        }
        IdentityNow::Fine => {
            if let Some(why) = &i.trouble {
                let _ = write!(out, "\n现在连不了别的设备：{}", esc(why));
            }
        }
    }
    let none = "没有配对过别的设备。加一台：wishledger devices pair，或 wishledger devices join";
    for x in &i.removed {
        let _ = write!(
            out,
            "\n“{}”说移除了“{}”，这一台也不再认得它，{}。不是你做的话，先移除说的那台",
            esc(&x.by),
            esc(&x.name),
            time(x.time)
        );
    }
    if !i.untold.is_empty() {
        let names: Vec<_> = i.untold.iter().map(|n| format!("“{}”", esc(n))).collect();
        let _ = write!(
            out,
            "\n{}还不知道你移除过的设备，连上就告诉",
            names.join("、")
        );
    }
    for x in &i.introduced {
        let _ = write!(
            out,
            "\n等你同意：{}\n  看过再同意：wishledger devices accept {}",
            introduced(x),
            &x.key.to_string()[..12]
        );
    }
    format!("{out}\n{}", lines(&i.devices, device_now, none))
}

fn size(bytes: u64) -> String {
    match bytes as f64 {
        n if n < 1e3 => format!("{n} 字节"),
        n if n < 1e6 => format!("{:.1} KB", n / 1e3),
        n if n < 1e9 => format!("{:.1} MB", n / 1e6),
        n => format!("{:.1} GB", n / 1e9),
    }
}

fn ports(i: &PortsInfo) -> String {
    let names = |e: &PortEntry| {
        let name = |k: &DeviceKey| {
            i.devices
                .iter()
                .find(|d| d.device == *k)
                .map(|d| esc(&d.name))
        };
        let all: Vec<_> = e.spec.devices.iter().filter_map(name).collect();
        match all.is_empty() {
            true => "没有给哪台设备用".into(),
            false => format!("给 {} 用", all.join("、")),
        }
    };
    let entry = |e: &PortEntry| {
        let host = e.spec.host.as_deref().unwrap_or("这台电脑");
        let live = match e.connections {
            0 => String::new(),
            n => format!("；现在有 {n} 条连接"),
        };
        let (name, port) = (esc(&e.spec.name), e.spec.port);
        format!("{name}  {} 的端口 {port}，{}{live}", esc(host), names(e))
    };
    let none = "没有。加一条：wishledger ports add 名称 端口 --for 设备";
    let mut out = format!("别的设备能连到这里的\n{}", lines(&i.entries, entry, none));
    for d in &i.devices {
        let _ = write!(out, "\n\n“{}”给你用的", esc(&d.name));
        if let Some(LinkState::Down { why } | LinkState::Refused { why }) = &d.state {
            let _ = write!(out, "\n现在连不上它：{}", esc(why));
        } else if let Some(why) = &d.trouble {
            let _ = write!(out, "\n{}", esc(why));
        }
        if d.ports.is_empty() {
            out += "\n没有。要在那台设备上加：wishledger ports add";
        }
        for p in &d.ports {
            let _ = write!(out, "\n{}  原来的端口 {}", esc(&p.name), p.port);
            match &p.open {
                None => out += "，没有打开",
                Some(o) => {
                    let (n, sent, got) = (o.connections, size(o.sent), size(o.received));
                    let _ = write!(
                        out,
                        "\n        打开着，填 {}；{n} 条连接，发了 {sent}，收了 {got}",
                        o.address
                    );
                    if let Some(why) = &o.trouble {
                        let _ = write!(out, "\n        上一次出的问题：{}", esc(why));
                    }
                }
            }
        }
    }
    if !i.checks_user {
        out += "\n\n注意：打开的端口，这台设备上别的程序也能连；对方该有的密码照样要输";
    }
    out
}

fn device_now(d: &DeviceNow) -> String {
    let state = match &d.state {
        None => "没有在连".into(),
        Some(LinkState::Connecting) => "正在连接".into(),
        Some(LinkState::Up { relayed, .. }) => match relayed {
            Some(true) => "在线，经中转".into(),
            _ => "在线".to_string(),
        },
        Some(LinkState::Down { why }) => format!("不在线：{}", esc(why)),
        Some(LinkState::Refused { why }) => esc(why),
    };
    let gives = match d.gives {
        None => "还不知道",
        Some(DeviceRights::None) => "没有给你权限",
        Some(DeviceRights::Operate) => "你能操作它",
        Some(DeviceRights::Approve) => "你能操作它，也能替它批准",
    };
    format!("{}\n        {state}；在它上面：{gives}", device(&d.device))
}

fn device(d: &Device) -> String {
    let whose = if d.mine {
        "我的设备"
    } else {
        "别人的设备"
    };
    let said = match d.said == d.name {
        true => String::new(),
        false => format!("；它自己报的名字：{}", esc(&d.said)),
    };
    format!(
        "{}  {}，{whose}，{}，最后在线 {}{said}\n        设备公钥 {}",
        esc(&d.name),
        d.kind.title(),
        d.rights.title(),
        time(d.seen),
        d.key
    )
}

/// 询问过谁和答复。模型的话要标明是解读。
pub fn asked(a: &Asked) -> String {
    let answer = match a.answer {
        Answer::Allow => "允许",
        Answer::Deny => "拒绝",
        Answer::Unsure => "拿不准",
        Answer::NoAnswer => "没有答复",
    };
    let why = if a.reason.is_empty() {
        String::new()
    } else {
        format!("：{}", esc(&a.reason))
    };
    if a.capability == ASK_LLM {
        let model = esc(a.model.as_deref().unwrap_or("未知模型"));
        format!("询问模型（{model}，只是解读，可能有误）：{answer}{why}")
    } else {
        format!("询问用户：{answer}{why}")
    }
}

/// 命令和写文件的实际结果。
fn effects(o: &Operation) -> String {
    let Some(r) = &o.reply else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(n) = r["exit_code"].as_i64() {
        let _ = write!(out, "\n        退出码 {n}");
    }
    if let Some(s) = r["stopped"].as_str() {
        let _ = write!(out, "\n        被中止：{}", esc(s));
    }
    if o.capability == capability::SEND {
        let what = match r["result"].as_str() {
            Some("already_sent") => "以前提交过一样的，这次没有再提交；那次的状态码",
            Some("preview") => return out,
            _ => "状态码",
        };
        let _ = write!(out, "\n        {what} {}", r["status"]);
        if let Some(to) = r["location"].as_str() {
            let _ = write!(out, "，要转到 {}，没有跟着去", esc(to));
        }
    }
    // 读到的文件内容不记，这里只有大小和校验和
    if capability::file_content(&o.capability).is_some() {
        if let Ok(e) = serde_json::from_value::<TextEncoding>(r["encoding"].clone()) {
            let _ = write!(out, "\n        编码 {}", e.title());
        }
        if let Some(s) = r["content"].as_str().or(r["data"].as_str()) {
            let _ = write!(out, "\n        内容{}", esc(s));
        }
    }
    for c in r["changes"].as_array().into_iter().flatten().take(50) {
        let kind = match c["change"].as_str() {
            Some("created") => "新建",
            Some("deleted") => "删除",
            _ => "修改",
        };
        let _ = write!(
            out,
            "\n        {kind} {}",
            esc(c["path"].as_str().unwrap_or("?"))
        );
        if let Some(t) = c["target"].as_str() {
            let _ = write!(out, "（符号链接 → {}）", esc(t));
        }
        if let Some(m) = c["mode"].as_str() {
            let _ = write!(out, "（权限 {}）", esc(m));
        }
    }
    if let Some(n) = r["changes_total"].as_u64().filter(|n| *n > 50) {
        let _ = write!(out, "\n        共改动 {n} 处");
    }
    if let Some(n) = r["blocked_total"].as_u64().filter(|n| *n > 0) {
        let _ = write!(out, "\n        没有写回的共 {n} 处");
    }
    for (key, what) in [("blocked", "没有写回"), ("skipped", "没有恢复")] {
        for b in r[key].as_array().into_iter().flatten().take(50) {
            let (p, why) = (b["path"].as_str(), b["reason"].as_str());
            let _ = write!(
                out,
                "\n        {what} {}：{}",
                esc(p.unwrap_or("?")),
                esc(why.unwrap_or("?"))
            );
        }
    }
    if let Some(n) = r["not_undoable_total"].as_u64().filter(|n| *n > 0) {
        let _ = write!(out, "\n        旧内容太大没有保存、不能撤销的共 {n} 处");
    }
    for p in r["not_undoable"].as_array().into_iter().flatten().take(50) {
        let _ = write!(out, "\n        不能撤销 {}", esc(p.as_str().unwrap_or("?")));
    }
    if let Some(d) = r["diff"].as_str().filter(|d| !d.is_empty()) {
        out += &block(d);
    }
    for (key, what) in [("stdout", "标准输出"), ("stderr", "标准错误")] {
        let Some(s) = r[key].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let total = s.trim_end_matches('\n').split('\n').count();
        let part: Vec<&str> = s.split('\n').take(OUTPUT_LINES).collect();
        let _ = write!(out, "\n        {what}：{}", block(&part.join("\n")));
        if total > OUTPUT_LINES {
            let _ = write!(
                out,
                "\n        共 {total} 行，后面的没有显示（export --contents 里有）"
            );
        }
    }
    if r["truncated"] == true {
        out.push_str("\n        输出太长，超过上限的部分没有保存");
    }
    out
}

/// 问模型时发出去的和它的回答。
fn question(o: &Operation) -> String {
    let mut out = String::new();
    let Some(recorded) = o.input_recorded.filter(|_| !o.erased) else {
        return out;
    };
    if recorded {
        for (key, what) in [
            ("instructions", "发出去的说明"),
            ("content", "发出去的内容"),
        ] {
            if let Some(s) = o.args[key].as_str() {
                let _ = write!(out, "\n        {what}：{}", block(s));
            }
        }
    } else {
        let _ = write!(
            out,
            "\n        没有记录发出去的内容（wishledger contents record on --app {} 打开）",
            esc(&o.app_id)
        );
    }
    if let Some(s) = o.reply.as_ref().and_then(|r| r["text"].as_str()) {
        let _ = write!(out, "\n        回答：{}", block(s));
    }
    if o.trials > 0 {
        let _ = write!(
            out,
            "\n        换模型试过 {} 次（wishledger models compare {} 查看）",
            o.trials, o.request_id
        );
    }
    out
}

/// 命令的输出最多显示几行。
const OUTPUT_LINES: usize = 200;

pub fn approval(p: &PendingApproval) -> String {
    approval_in(p, crate::terminal::width())
}

/// 是哪个应用引起的，经过哪些；它自己要做的就没有。
fn caused_by(p: &PendingApproval) -> Option<(String, String)> {
    let (first, rest) = p.askers.split_first()?;
    let rest: Vec<_> = rest.iter().map(|a| esc(a)).collect();
    let through = match rest.is_empty() {
        true => String::new(),
        false => format!("（经过 {}）", rest.join("、")),
    };
    Some((esc(first), through))
}

/// “这次运行里都允许”具体管到哪里。
pub fn whole_run(p: &PendingApproval) -> Option<String> {
    let what = esc(p.whole_run.as_ref()?);
    Some(match caused_by(p) {
        Some((by, through)) => format!(
            "{by} {through}这次运行引起的，{} 的“{what}”都允许",
            esc(&p.app)
        ),
        None => format!("这次运行里，“{what}”都允许"),
    })
    .map(|s| match &p.send {
        Some(o) => format!(
            "{s}（后面的内容不会先给你看；最多再自动提交 {} 次）",
            o.batch
        ),
        None => s,
    })
}

fn approval_in(p: &PendingApproval, width: usize) -> String {
    let left = (p.expires - p.since) / 1000;
    let mut out = asked_for(p);
    if p.truncated {
        out.push_str("\n        内容太长，上面的不完整，所以不能批准，只能拒绝");
    }
    if let Some(o) = p.optional.as_ref().filter(|o| !o.fill.is_empty()) {
        let what: Vec<_> = o.fill.iter().map(|f| esc(&f.spec.title)).collect();
        let _ = write!(
            out,
            "\n        “{}”要先填好 {} 才能用；在网页界面里填，也可以在它的设置里填好再点一次",
            esc(&o.title),
            what.join("、")
        );
    } else if let Some(o) = &p.optional {
        let _ = write!(
            out,
            "\n        用到时才要的权限“{}”还没有给，批准只是给这一次，这一组有：",
            esc(&o.title)
        );
        for e in &o.items {
            let _ = write!(out, "\n          {}", permissions::name(e));
        }
        let _ = write!(
            out,
            "\n        以后也给它，到网页界面里选；不给，也不再问：wishledger permissions {} --optional {} deny",
            esc(&p.app),
            esc(&o.name)
        );
    }
    if let Some(what) = whole_run(p) {
        let _ = write!(
            out,
            "\n        {what}：wishledger approve {} {} --whole-run",
            p.id, p.digest
        );
    }
    let fill = p.optional.as_ref().is_some_and(|o| !o.fill.is_empty());
    let approve = if p.truncated || fill {
        String::new()
    } else {
        format!("批准：wishledger approve {} {}；", p.id, p.digest)
    };
    let _ = write!(
        out,
        "\n        {} 起等 {left} 秒；{approve}拒绝：wishledger reject {} {}",
        time(p.since),
        p.id,
        p.digest
    );
    fold(&clean(&out), width)
}

/// 没等到答复的一个请求。
fn unanswered(x: &Unanswered) -> String {
    let p = &x.request;
    let mut out = asked_for(p);
    let _ = write!(
        out,
        "\n        {} 问的，没等到：{}",
        time(p.since),
        esc(&x.why)
    );
    if let Some(run) = x.run_id {
        let cause = x.cause.as_deref().unwrap_or_default();
        let _ = write!(
            out,
            "\n        那次运行：{run}（{}），原因：{}",
            esc(&x.app),
            esc(cause)
        );
    }
    if x.done_total > 0 {
        let _ = write!(
            out,
            "\n        那次运行已经做了 {} 件事，重新运行会从头再来，可能再做一遍：",
            x.done_total
        );
        for d in &x.done {
            let _ = write!(out, "\n        - {}", esc(d));
        }
        if x.done_total > x.done.len() {
            out.push_str("\n        - …");
        }
    }
    if let Some(why) = &x.blocked {
        let _ = write!(out, "\n        现在不能重新运行：{}", esc(why));
    } else {
        let _ = match &x.ask_again {
            Some(why) => write!(out, "\n        不能直接批准：{}", esc(why)),
            None => write!(
                out,
                "\n        批准，并重新运行一次（只对完全相同的请求算一次）：\n          wishledger rerun {} {} --approve",
                p.id, p.digest
            ),
        };
        let _ = write!(
            out,
            "\n        重新运行，到时再问你：\n          wishledger rerun {} {}",
            p.id, p.digest
        );
    }
    let _ = write!(
        out,
        "\n        不允许：wishledger dismiss {}；留到 {}",
        p.id,
        time(x.until)
    );
    fold(&clean(&out), crate::terminal::width())
}

/// 请求了什么、为什么问。
fn asked_for(p: &PendingApproval) -> String {
    let mut out = format!("{:>6}  {} 请求 {}", p.id, esc(&p.app), esc(&p.capability));
    if let Some(c) = &p.command {
        let _ = write!(out, "\n        命令，{}", verbatim(&c.text));
        let _ = write!(out, "\n        执行目录：{}", esc(&c.dir));
        if c.dir != c.workdir {
            let _ = write!(out, "\n        能改的范围：{}", esc(&c.workdir));
        }
        let _ = write!(out, "\n        最长 {} 秒", c.timeout_seconds);
    } else {
        let _ = write!(out, "：{}", esc(&p.summary));
        let places = p.resources.iter().map(|r| match r {
            Resource::Path(s) | Resource::Domain(s) | Resource::Event(s) => {
                format!("实际位置：{}", esc(s))
            }
            Resource::Address(s) => {
                format!("实际位置：{}（完整的网址是密钥）", esc(site_in(s)))
            }
            Resource::Secret(s) => format!("带上密钥：{}", esc(s)),
            Resource::Mailbox(s) => format!("邮箱：{}", esc(&Place::shown(s))),
            Resource::Picked(s) => format!("你在界面里选的文件：{}", esc(s)),
            Resource::Port(s) => format!("要用的端口：{}", esc(wishledger_core::ports::shown(s))),
        });
        for r in places {
            let _ = write!(out, "\n        {r}");
        }
        out.extend(p.fields.iter().map(asked_field));
        if p.detail.is_empty() && p.fields.is_empty() {
            for (k, v) in p.args.as_object().into_iter().flatten() {
                let v = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                let _ = write!(out, "\n        {}，{}", esc(k), verbatim(&v));
            }
        } else if !p.detail.is_empty() {
            if let Some(x) = &p.handed {
                out += &handed_over(x);
            }
            // 和交来的一样，就不再列一遍
            if let Some(x) =
                (p.items.as_ref()).filter(|_| !p.handed.as_ref().is_some_and(|x| x.same))
            {
                out += &send_items(x);
            }
            let detail = p.detail.trim_end_matches('\n');
            let _ = write!(
                out,
                "\n        {}，{}",
                detail_title(&p.capability),
                verbatim(detail)
            );
            if p.capability == capability::SEND {
                out += "\n        批准以后发出的就是这一份，发出去收不回";
            }
        }
    }
    if let Some((by, through)) = caused_by(p) {
        let _ = write!(out, "\n        由应用 {by} 引起{through}");
    }
    let _ = write!(out, "\n        为什么问：{}", esc(&p.basis));
    if let Some(t) = &p.task {
        let _ = write!(out, "\n        你交给它的任务：{}", inline_or_block(t));
    }
    if let Some(r) = &p.reason {
        let _ = write!(out, "\n        对方说的原因：{}", esc(r));
    }
    for a in &p.asked {
        let _ = write!(out, "\n        {}", asked(a));
    }
    if let Some(c) = &p.contract {
        let by = if c.ours { "wishledger" } else { "应用自己" };
        let to = match (&c.handled_by, &c.by_app) {
            (Some(to), Some(id)) => {
                let version = c.by_version.map(|v| format!(" 版本 {v}"));
                format!("{to}（{id}{}）", version.unwrap_or_default())
            }
            _ => "现在没有应用实现它".into(),
        };
        let _ = write!(
            out,
            "\n        约定：{by}定的，{}\n        交给：{}",
            esc(&c.title()),
            esc(&to)
        );
    }
    if p.contract.is_some() || capability::find(&p.capability).is_some() {
        let _ = write!(
            out,
            "\n        看约定：wishledger contracts show {}{}",
            esc(&p.capability),
            permissions::of_app(&p.app)
        );
    }
    out
}

/// 一段原文，一行一行写。
fn verbatim(s: &str) -> String {
    let (lines, special) = exact(s);
    let shown: Vec<_> = lines.iter().map(|l| format!("\n        | {l}")).collect();
    let note = if special {
        "（有看不见的字符，已写成 \\u{…} 等；原有的 \\ 写成两个）"
    } else {
        ""
    };
    format!("共 {} 行{note}：{}", lines.len(), shown.concat())
}

/// 照约定列出的一项。
fn asked_field(f: &AskedField) -> String {
    let name = match &f.title {
        Some(t) => format!("{}（{}）", esc(t), esc(&f.name)),
        None => format!("{}（约定里没有写这一项）", esc(&f.name)),
    };
    let mut out = match (&f.binary, &f.text) {
        (Some(b), _) => format!(
            "\n        {name}：{} 字节的二进制内容，校验和 {}。{}",
            b.bytes,
            esc(&b.sha256),
            esc(&b.what)
        ),
        (_, Some(t)) if f.decoded => format!("\n        {name}，解开后是文字，{}", verbatim(t)),
        (_, t) => format!("\n        {name}，{}", verbatim(t.as_deref().unwrap_or(""))),
    };
    if !f.meaning.is_empty() {
        let _ = write!(out, "\n          约定里的意思：{}", esc(&f.meaning));
    }
    out
}

/// 应别的应用的请求提交的：那个应用交来了什么，要发的是不是就是这些。
fn handed_over(x: &HandedOver) -> String {
    let mut out = format!("\n        应用 {} 交给它的：", esc(&x.from));
    if !x.ours {
        out += "（各项叫什么，是应用自己定的）";
    }
    match x.too_long {
        Some(n) => out += &format!("太长，没有列出来，一共 {n} 字节"),
        None => out.extend(x.fields.iter().map(asked_field)),
    }
    out += match x.same {
        true => "\n        要发出去的文字就是这些，一字不差",
        false => "\n        要发出去的以下面的为准，和它交来的不一定一样",
    };
    out
}

/// 往网站提交的，逐项列出来；全文另外显示。
fn send_items(x: &SendItems) -> String {
    if let Some(why) = &x.why {
        return format!("\n        没有逐项列出：{why}。请看下面的原始请求");
    }
    let mut out = String::from("\n        内容（逐项）：");
    for i in &x.items {
        let name = match &i.name {
            // 名字里有冒号的加上引号，看得出到哪里为止
            ItemName::Name(n) if n.contains(['：', ':', '"']) => format!("{n:?}"),
            ItemName::Name(n) => esc(n),
            ItemName::Nth(n) => format!("第 {n} 个"),
        };
        let value = match &i.value {
            ItemValue::Text { text } => esc(text),
            ItemValue::Long {
                start,
                chars,
                lines,
            } => format!(
                "{}…（只是开头，共 {lines} 行、{chars} 字，全文在下面）",
                esc(start)
            ),
            ItemValue::Group { count: 0 } => "（没有内容）".into(),
            ItemValue::Group { count } => format!("（{count} 项）"),
            ItemValue::Empty => "（空的）".into(),
            ItemValue::Null => "（没有值）".into(),
        };
        let depth = "  ".repeat(i.depth as usize);
        let _ = write!(out, "\n          {depth}{name}：{value}");
    }
    out
}

fn run_detail(d: &RunDetail) -> String {
    let mut out = entry(&d.entry);
    let _ = write!(out, "\n原因：{}", esc(&d.cause));
    if let Some(v) = d.entry.app_version {
        let _ = write!(out, "；应用版本 {v}");
    }
    let agent = d.entry.task.is_some();
    if let Some(s) = &d.entry.app_says {
        let who = if agent { "agent" } else { "应用" };
        let _ = write!(out, "\n{who}说：{}", inline_or_block(s));
    }
    for o in &d.operations {
        let _ = write!(out, "\n{}", operation(o));
    }
    if let Some(e) = &d.entry.error {
        let _ = write!(out, "\n错误：{}", inline_or_block(e));
    }
    if let Some(l) = &d.logs {
        let _ = write!(
            out,
            "\n{}：{}",
            if agent {
                "agent 说过的话"
            } else {
                "应用的日志"
            },
            block(l)
        );
    }
    if let Some(f) = &d.failure {
        let (app, run) = (d.entry.app_id.as_str(), d.entry.run_id);
        if d.entry.error.is_none() {
            out.push_str("\n有请求没有做成。");
        }
        let _ = write!(out, "\n{}", fix::failure(f, app));
        if let (true, Some(run)) = (f.code, run) {
            let _ = write!(out, "\n让模型修：wishledger fix {run}");
        }
    }
    if !d.fixes.is_empty() {
        let _ = write!(out, "\n{}", fix::fixes(&d.fixes));
    }
    clean(out.trim_end())
}

pub fn next_step(a: &AppInfo) -> String {
    let app = &a.app;
    let step = match a.next_step {
        None => return format!("应用 {}：没有待启用的版本", named(&a.name, app)),
        Some(NextStep::FillSettings) => {
            format!(
                "先填必填的设置：wishledger settings {app} 查看，wishledger settings {app} 名字=值 修改"
            )
        }
        Some(NextStep::ChooseProvider) => format!(
            "它要用的能力还没有应用来做：看 wishledger permissions {app} 里的“由谁来做”；选好后 wishledger next {app}"
        ),
        Some(NextStep::ConfirmPermissions) => {
            format!(
                "看过权限后确认：wishledger next {app}，或 wishledger permissions {app} --confirm"
            )
        }
        Some(NextStep::Preview) => format!("预演：wishledger preview {app}"),
        Some(NextStep::ConfirmPlan) => {
            format!("确认刚才预演的计划；忘了内容就重新预演：wishledger preview {app}")
        }
        Some(NextStep::AddModel) => {
            "它要用模型，但还没有模型可用。先在 wishledger ui 里添加，或运行 wishledger models add-service <接口地址>，再 wishledger models add <模型服务> <模型>"
                .into()
        }
        Some(NextStep::AgreeAndEnable) => format!(
            "看过权限和打开时的样子，一步启用。在终端里运行 wishledger next {app}；\
             或者看 wishledger permissions {app} 和 wishledger view {app} --preview，再运行 wishledger agree {app} 标识"
        ),
    };
    let from = a.from_file.as_ref().map(data::from_file);
    clean(&format!("{}下一步：{step}", from.unwrap_or_default()))
}

fn app(a: &AppInfo) -> String {
    let status = match a.status {
        AppStatus::Enabled => "启用",
        AppStatus::Disabled => "停用",
        AppStatus::Paused => "已暂停",
        AppStatus::NotEnabledYet => "从未启用",
    };
    let mut out = format!("{}：{status}", named(&a.name, &a.app));
    if let Some(c) = &a.active {
        let _ = write!(out, "，版本 {}", c.version);
    }
    if a.from_file.is_some() {
        out += "，从应用文件装的";
    }
    if let Some(u) = &a.bundled_update {
        let _ = write!(
            out,
            "\n  附带的有新版（版本 {}）：wishledger update {}{}",
            u.version,
            a.app,
            if u.changed {
                "。你让模型改过它，更新会换成附带的，改过的版本还能换回"
            } else {
                ""
            }
        );
    }
    if let Some(p) = &a.watch_problem {
        let _ = write!(out, "\n  现在{}", esc(p));
    }
    if let Some(r) = &a.paused_reason {
        let _ = write!(
            out,
            "\n  暂停原因：{}\n  恢复：wishledger enable {}",
            esc(r),
            a.app
        );
    }
    if a.failures > 0 {
        let e = a.last_error.as_deref().unwrap_or_default();
        let _ = write!(
            out,
            "\n  连续失败 {} 次：{}",
            a.failures,
            esc(e.lines().next().unwrap_or_default())
        );
    }
    if let (Some(f), Some(run)) = (&a.last_failure, a.last_failed_run) {
        let _ = write!(out, "\n  {}", failed(f, &a.app, run).replace('\n', "\n  "));
    }
    if !a.relied_on_by.is_empty() {
        let _ = write!(
            out,
            "\n  这些应用在用它：{}",
            esc(&a.relied_on_by.join("、"))
        );
    }
    if a.records_input {
        out.push_str("\n  会记录它发给模型的完整内容");
    }
    if let Some(p) = &a.pending {
        let _ = write!(out, "\n  待启用：版本 {}。{}", p.version, next_step(a));
    }
    clean(&out)
}

/// 最近一次失败：原因，和接下来能做什么。
fn failed(f: &Failure, app: &str, run: i64) -> String {
    let next = match f.code {
        true => format!("让模型修：wishledger fix {run}"),
        false => format!("那次运行：wishledger run {run}"),
    };
    format!("{}\n{next}", fix::failure(f, app))
}

fn examples(v: &[ExampleResult]) -> String {
    if v.is_empty() {
        return "没有例子".into();
    }
    v.iter()
        .map(|e| {
            if e.problems.is_empty() {
                format!("例子通过：{}", esc(&e.name))
            } else {
                let p: Vec<_> = e.problems.iter().map(|p| esc(p)).collect();
                format!("例子不通过：{}\n  {}", esc(&e.name), p.join("\n  "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn unused(permissions: &[String]) -> String {
    if permissions.is_empty() {
        return String::new();
    }
    let p = esc(&permissions.join("、"));
    format!("\n提示：清单里有这些权限，但代码没有用到，可以去掉：{p}")
}

fn wish_status(w: &Wish) -> String {
    match w.status {
        WishStatus::Working => match w.stage {
            Some(WishStage::Checking) => "正在检查".into(),
            _ => "模型正在写".into(),
        },
        WishStatus::Question if w.uninstalled || w.stuck.is_some() => "接不下去了".into(),
        WishStatus::Question => "等你回答".into(),
        WishStatus::Impossible => "模型说做不到".into(),
        WishStatus::Failed => "没有成功".into(),
        WishStatus::Cancelled => "你取消了".into(),
        WishStatus::Installed => match &w.result {
            Some(r) => format!("做好了：{} 版本 {}", esc(&r.app), r.version),
            None => "做好了".into(),
        },
    }
}

/// 等许愿时，已经显示到哪里了。
#[derive(Default)]
pub struct WishSteps {
    shown: Option<(usize, Option<StepKind>)>,
    /// 说过前几次用了多久
    told: bool,
    /// 说过第几次写比前几次都久
    slower: Option<usize>,
}

impl WishSteps {
    /// 比上次多出来的几行。
    pub fn lines(&mut self, p: &WishProgress) -> Vec<String> {
        let mut lines = vec![];
        if p.slower {
            if self.slower.replace(p.before.len()) != Some(p.before.len()) {
                lines.push("这次写得比前几次都久，还在做".into());
            }
        } else if let (false, Some(t)) = (self.told, recent_time(p)) {
            // 开始时还没有算出来
            lines.push(t);
            self.told = true;
        }
        let now = (p.before.len(), p.steps.last().map(|s| s.kind));
        if self.shown != Some(now) {
            lines.extend(wish_step(p, self.shown.map(|(n, _)| n)));
            self.shown = Some(now);
        }
        lines
    }
}

/// 和网页上说的一样（`progress.js`）。
fn recent_time(p: &WishProgress) -> Option<String> {
    let spent = |ms: u64| match ms / 1000 {
        s @ 0..60 => format!("{s} 秒"),
        s => format!("{} 分 {} 秒", s / 60, s % 60),
    };
    let (from, to) = p.recent_ms.map(|(a, b)| (spent(a), spent(b)))?;
    let time = match from == to {
        true => from,
        false => format!("{from}到 {to}"),
    };
    Some(format!(
        "这个模型前几次每次写了 {time}；需求复杂、没写对要再写时会更久"
    ))
}

/// 许愿换到新的一步时显示的几行。`before`：上次显示时写完了几次，第一次为空。
fn wish_step(p: &WishProgress, before: Option<usize>) -> Vec<String> {
    let mut out = vec![];
    if let Some(a) = p.before.last().filter(|_| before != Some(p.before.len())) {
        let n = a.problems;
        let next = p.before.len() + 1;
        out.push(match a.unproven {
            true => format!("通过了检查，但没有证明修好了，请模型再写（第 {next} 次写）"),
            false => format!("检查出 {n} 个问题，模型正在改（第 {next} 次写）"),
        });
    }
    let now = match p.steps.last().map(|s| s.kind) {
        None | Some(StepKind::Queued) => return out,
        Some(StepKind::Waiting) => "发出去了，等模型开始…",
        Some(StepKind::External) => "模型正在写…",
        Some(StepKind::Thinking) => "模型在想怎么做…",
        Some(StepKind::Message) => "在写说明…",
        Some(StepKind::Manifest) => "在写清单…",
        Some(StepKind::Code) => "在写代码…",
        Some(StepKind::Examples) => "在写例子…",
        Some(StepKind::Types) => "正在检查类型…",
        Some(StepKind::TryExamples) => "正在跑例子…",
        Some(StepKind::Plan) => "在说打算…",
        Some(StepKind::Guide) => "在看说明…",
        Some(StepKind::Read) => "在看写到现在的样子…",
        Some(StepKind::Edit) => "在改要变的地方…",
        Some(StepKind::Prove) => "正在用旧代码跑新例子，看是不是真的修好了…",
    };
    out.push(now.into());
    out
}

fn wish_line(w: &Wish) -> String {
    let text = w.messages.first().map_or("", |m| m.text.as_str());
    let line: String = match w.erased {
        true => "（内容已由你删除）".into(),
        false => text.chars().take(60).collect(),
    };
    let status = wish_status(w);
    format!("{:>6}  {}  {status}：{}", w.id, time(w.started), esc(&line))
}

/// 一次许愿：说过的话、写了几次、结果。
pub fn wish(w: &Wish) -> String {
    let mut out = format!("许愿 {}：{}", w.id, wish_status(w));
    if w.erased {
        out.push_str("\n内容已由你删除");
    }
    if w.uninstalled {
        out.push_str("\n那个应用后来卸载了");
    }
    if let Some(b) = &w.base {
        let _ = write!(out, "\n修改 {} 版本 {}", esc(&b.app), b.version);
    }
    if let Some(f) = &w.fix {
        let _ = write!(out, "\n修它的运行 {0}：wishledger run {0}", f.run);
    }
    for m in &w.messages {
        let who = match m.by {
            Speaker::User => "你",
            Speaker::Llm => "模型",
        };
        let _ = write!(out, "\n{who}说：{}", inline_or_block(&m.text));
    }
    if let Some(p) = &w.plan {
        let _ = write!(out, "\n写之前模型说的打算：{}", esc(&p.what));
        if !p.when.is_empty() {
            let _ = write!(out, "\n  什么时候运行：{}", esc(&p.when));
        }
        for g in &p.guesses {
            let _ = write!(out, "\n  它猜的：{}", esc(g));
        }
        if !p.sketch.is_empty() {
            let all: Vec<_> = p.sketch.iter().map(|x| esc(&x.name)).collect();
            let _ = write!(out, "\n  界面上有：{}", all.join("、"));
        }
    }
    for (i, c) in w.calls.iter().enumerate() {
        let model = esc(c.model.as_deref().unwrap_or("未知模型"));
        let _ = write!(out, "\n第 {} 次问模型（{model}", i + 1);
        if let Some(c) = &c.cost {
            let _ = write!(out, "，{}", crate::models::cost(c, "估算"));
        }
        out.push('）');
        if !c.problems.is_empty() {
            let _ = write!(out, "：检查出 {} 个问题", c.problems.len());
            out += &block(&c.problems.join("\n"));
        }
    }
    if let Some(r) = &w.result {
        if !w.erased {
            let _ = write!(out, "\n{}", examples(&r.examples));
        }
        out += &example_changes(&r.example_changes);
        if let Some(f) = &r.fix {
            out += &fixed(f);
        }
        let base = w.base.as_ref().filter(|b| plain(&b.app) && !w.uninstalled);
        if let Some(b) = base {
            let (app, from, to) = (&b.app, b.version, r.version);
            let _ = write!(out, "\n看改了哪里：wishledger changes {app} {from} {to}");
        }
        if !w.uninstalled {
            let _ = write!(
                out,
                "\n看清单、源码和例子：wishledger source {} {}",
                esc(&r.app),
                r.version
            );
        }
    }
    if let Some(e) = &w.error {
        let _ = write!(out, "\n原因：{}", inline_or_block(e));
    }
    let told = |why: &&String| w.error.as_ref().is_some_and(|e| e.contains(*why));
    if let Some(why) = w.stuck.as_ref().filter(|why| !told(why)) {
        let _ = write!(out, "\n接不下去了：{}", esc(why));
    }
    if let Some(k) = &w.kept {
        let _ = write!(out, "\n{}", esc(k));
    }
    let next = match w.status {
        _ if w.erased || w.uninstalled || w.stuck.is_some() || w.over.is_some() => None,
        WishStatus::Question => Some("回答"),
        WishStatus::Failed | WishStatus::Impossible | WishStatus::Cancelled => Some("补充说明再试"),
        _ => None,
    };
    if let Some(o) = &w.over {
        let _ = write!(
            out,
            "\n已经花了约 {:.2} 美元，到了上限。再给 {} 美元，接着做：wishledger wish --reply {} --more",
            o.spent, o.add, w.id
        );
    }
    if let Some(n) = next {
        let _ = write!(out, "\n{n}：wishledger wish --reply {} \"…\"", w.id);
    }
    if let (WishStatus::Question, false, Some(f)) = (
        w.status,
        w.erased || w.uninstalled || w.stuck.is_some(),
        &w.fix,
    ) {
        let _ = write!(
            out,
            "\n它要看没有带上的内容时，重新开始，用 --with 带上：wishledger fix {0} --show 看有哪些",
            f.run
        );
    }
    clean(&out)
}

/// 凭什么说修好了，比正在用的版本多要了什么。
fn fixed(f: &FixResult) -> String {
    let mut out = String::new();
    let how = match f.failed {
        true => "原来的代码以同样的错误失败",
        false => "原来的代码通不过",
    };
    for e in &f.proof {
        let name = esc(&e.name);
        let _ = write!(out, "\n例子“{name}”：{how}，新代码通过。原来的代码：");
        out += &e.problems.iter().map(|p| block(p)).collect::<String>();
    }
    for e in &f.explained {
        let name = esc(&e.name);
        let _ = write!(
            out,
            "\n注意，遇到例子“{name}”的情况仍会失败，只是会说明原因，不算修好。原来的代码："
        );
        out += &e.problems.iter().map(|p| block(p)).collect::<String>();
    }
    for e in &f.refused {
        let name = esc(&e.name);
        let _ = write!(
            out,
            "\n注意，遇到例子“{name}”的情况，现在会说填得不对，不算修好；本来就该能填的话，还要再改。原来的代码："
        );
        out += &e.problems.iter().map(|p| block(p)).collect::<String>();
    }
    if f.proof.is_empty() && f.explained.is_empty() && f.refused.is_empty() {
        out.push_str("\n注意，通过了检查，没能证明修好了这次的问题，要自己看看");
    }
    if let Some(r) = &f.no_example_reason {
        let r = inline_or_block(r);
        let _ = write!(out, "\n模型说为什么没有例子能证明：{r}");
    }
    let wider = f.wider.iter().map(|p| block(p)).collect::<String>();
    match (f.wider_than, f.wider.is_empty()) {
        (Some(v), true) => {
            let _ = write!(out, "\n没有比正在用的版本 {v} 多要权限");
        }
        (Some(v), false) => {
            let _ = write!(out, "\n注意，比正在用的版本 {v} 多要了这些：{wider}");
        }
        (None, true) => {}
        (None, false) => {
            let _ = write!(out, "\n它还没有启用过，这些都要你同意才能做：{wider}");
        }
    }
    out
}

fn example_changes(changes: &[ExampleChange]) -> String {
    let mut out = String::new();
    for c in changes {
        let what = match (&c.before, &c.after) {
            (Some(_), Some(_)) => "改了旧例子",
            (Some(_), None) => "去掉了旧例子",
            _ => {
                let _ = write!(out, "\n新增例子：{}", esc(&c.name));
                continue;
            }
        };
        let _ = write!(out, "\n注意，{what}：{}", esc(&c.name));
        if let Some(r) = &c.old_result {
            out += match r.problems.is_empty() {
                true => "（旧例子其实仍然通过）",
                false => "。同样的情况，新版本的做法和旧例子不同：",
            };
            out += &r.problems.iter().map(|p| block(p)).collect::<String>();
        }
        for (title, e) in [("原来", &c.before), ("现在", &c.after)] {
            if let Some(e) = e {
                let _ = write!(out, "\n      {title}：{}", example(e));
            }
        }
    }
    out
}

/// 一个例子的内容：设置、事件、会发出的请求。
fn example(e: &Example) -> String {
    let mut out = String::new();
    for (k, v) in &e.settings {
        let _ = writeln!(out, "设置 {k} = {}", esc(v));
    }
    if let Some(m) = &e.message {
        let _ = writeln!(out, "收到 {m}");
    }
    if let Some(n) = &e.now {
        let _ = writeln!(out, "时间 {}", esc(n));
    }
    for (k, v) in &e.data {
        let _ = writeln!(out, "已有数据 {} = {v}", esc(k));
    }
    let requests = |out: &mut String, all: &[ExampleRequest]| {
        for r in all {
            let reply = serde_json::to_string(&r.reply).unwrap_or_default();
            let _ = writeln!(out, "{} {} → {reply}", r.capability, r.args);
        }
    };
    requests(&mut out, &e.requests);
    for (i, s) in e.steps.iter().enumerate() {
        let _ = write!(out, "第 {} 步：", i + 1);
        match &s.act {
            Some(a) => {
                let _ = write!(out, "操作 {}", esc(&a.name));
                if !a.data.is_null() {
                    let _ = write!(out, " {}", a.data);
                }
                for (k, v) in &s.values {
                    let _ = write!(out, "，{} 填 {v:?}", esc(k));
                }
            }
            None => out.push_str("看界面"),
        }
        out.push('\n');
        requests(&mut out, &s.requests);
        for (what, all) in [("有", &s.shows), ("没有", &s.hides)] {
            for t in all {
                let _ = writeln!(out, "  界面上{what}“{}”", esc(t));
            }
        }
        if let Some(m) = &s.input_error {
            let _ = writeln!(out, "  应用说填得不对：{}", esc(m));
        }
    }
    if let Some(f) = &e.fails_with {
        let _ = writeln!(out, "应当失败：{}", esc(f));
    }
    if out.is_empty() {
        out.push_str("不发出请求");
    }
    block(&out)
}

fn package(p: &Package) -> String {
    let m = serde_json::to_string_pretty(&p.manifest).unwrap_or_default();
    let mut out = format!("清单：{}", block(&m));
    for (name, s) in &p.sources {
        let _ = write!(out, "\n{}.ts：{}", esc(name), block(s));
    }
    for e in &p.examples {
        let _ = write!(out, "\n例子“{}”：{}", esc(&e.name), example(e));
    }
    clean(&out)
}

fn listed(r: &ListedRule) -> String {
    let mut out = rule(&r.rule);
    if r.expired {
        out += "，已到期，现在每次问你";
    }
    out
}

pub fn rule(r: &Rule) -> String {
    let s = &r.spec;
    if let (Some(of), Some(app)) = (&r.switch, &s.app) {
        let by = match r.by.is_empty() {
            true => String::new(),
            false => format!("  只管应用 {} 请求的", esc(&requesters(&r.by))),
        };
        return format!(
            "{:>4}  {}  应用 {}  权限 {}{by}{}（在 wishledger permissions 里改）",
            r.id,
            r.choice().title(),
            esc(app),
            esc(&item_text(of)),
            r.terms
                .map_or(String::new(), |t| format!("，{}", permissions::terms(&t)))
        );
    }
    let outcome = match &s.outcome {
        Outcome::Allow => "允许".to_string(),
        Outcome::Deny => "拒绝".into(),
        Outcome::Ask { capability } if capability == ASK_LLM => "询问模型".into(),
        Outcome::Ask { .. } => "询问用户".into(),
    };
    let mut out = format!("{:>4}  {outcome}", r.id);
    let mut add = |k: &str, v: String| {
        if !v.is_empty() {
            let _ = write!(out, "  {k} {}", esc(&v));
        }
    };
    add("应用", s.app.clone().unwrap_or_default());
    add("能力", s.capability.clone().unwrap_or_default());
    add("目录", s.folders.join("、"));
    let sites: Vec<_> = s.domains.iter().map(|d| site_in(d)).collect();
    add("域名", sites.join("、"));
    add("命令", s.commands.join("；"));
    add("说明", s.note.clone());
    out
}

fn secret(s: &SecretInfo) -> String {
    let mut out = format!(
        "{}  {}，只能发给 {}",
        esc(&s.id),
        esc(&s.spec.title),
        esc(&s.spec.send_to)
    );
    if s.spec.address.is_some() {
        out += "；整个网址都是密钥";
    }
    if s.missing {
        out += "；值不见了，要重新填";
    }
    if !s.used_by.is_empty() {
        let apps: Vec<_> = s.used_by.iter().map(|a| esc(a)).collect();
        let _ = write!(out, "；在用它的应用：{}", apps.join("、"));
    }
    if let Some(m) = &s.mail {
        let _ = write!(out, "；{} 的授权码，在 wishledger mail 里改", esc(m));
    }
    if !s.services.is_empty() {
        let all: Vec<_> = s.services.iter().map(|a| esc(a)).collect();
        let _ = write!(out, "；在用它的模型服务：{}", all.join("、"));
    }
    if let Some(n) = &s.notice {
        let _ = write!(out, "\n注意：{}", esc(n));
    }
    out
}

fn secret_store(s: &SecretStore) -> String {
    let mut out = match s.place {
        None => "还没有存过密钥。第一次存时，能用系统的钥匙串就用".into(),
        Some(SecretPlace::Keyring) => "加密后存在数据目录里，主密钥在系统的钥匙串里".to_string(),
        Some(SecretPlace::File) => {
            "明文存在数据目录的 secrets.json 里，只有你的账号能读".to_string()
        }
    };
    if let Some(w) = &s.why {
        let _ = write!(
            out,
            "\n没有用系统的钥匙串：{}\n要改用它：wishledger secrets move keyring",
            esc(w)
        );
    }
    if let Some(t) = &s.trouble {
        let _ = write!(
            out,
            "\n现在打不开：{}\n再试一次：wishledger secrets unlock",
            esc(t)
        );
    }
    let ids = |all: &[String]| all.iter().map(|i| esc(i)).collect::<Vec<_>>().join("、");
    if !s.lost.is_empty() {
        let _ = write!(
            out,
            "\n钥匙串里没有它们的主密钥，或内容对不上：{}\n重新填：wishledger secrets replace <名字>；找回主密钥后再试一次：wishledger secrets unlock",
            ids(&s.lost)
        );
    }
    if !s.sealed.is_empty() {
        let _ = write!(
            out,
            "\n还加密着，没有换成明文：{}\n解锁后再换一次：wishledger secrets move file",
            ids(&s.sealed)
        );
    }
    out
}

fn file_progress(p: &FileProgress) -> String {
    let percent = p.done.saturating_mul(100).checked_div(p.size);
    let now = match p.active {
        true => format!("正在读 {}（{}%）", esc(&p.path), percent.unwrap_or(100)),
        false => "在做别的".into(),
    };
    let done = match p.copies {
        0 => String::new(),
        n => format!("，已经复制好 {n} 个，{}", contents::size(p.copied)),
    };
    let stopping = if p.stopping { "，正在停止" } else { "" };
    format!("运行 {}（{}）：{now}{done}{stopping}", p.run, p.app)
}

pub fn lines<T>(items: &[T], f: impl Fn(&T) -> String, empty: &str) -> String {
    if items.is_empty() {
        return empty.into();
    }
    clean(&items.iter().map(f).collect::<Vec<_>>().join("\n"))
}

pub fn response(r: &Response) -> String {
    match r {
        Response::Done => "好了".into(),
        Response::Answered { notice } => format!("好了。{notice}"),
        Response::EnabledTogether(t) => {
            let names: Vec<_> = t.helpers.iter().map(|n| format!("“{}”", esc(n))).collect();
            clean(&format!("启用了{}。\n{}", names.join("、"), app(&t.app)))
        }
        Response::UninstallCheck(c) => uninstall::check(c),
        Response::Uninstalled { contents: None } => {
            "卸载了。做过的事还在时间线里：wishledger timeline --app 应用".into()
        }
        Response::Uninstalled { contents: Some(r) } => {
            clean(&format!("卸载了。{}", contents::report(r, true)))
        }
        Response::UninstalledApps(all) => lines(
            all,
            |a| format!("{}  {}", time(a.time), named(&a.name, &a.app)),
            "没有卸载过应用",
        ),
        Response::AppData(d) => uninstall::data(d),
        Response::AppDataList(l) => data::list(l),
        Response::AppDataValue(v) => data::value(v),
        Response::AppFile(f) => json_text(&f.to_text()),
        Response::AppFileInfo(i) => data::info(i),
        Response::BundledApp(i) => data::bundled(i),
        Response::Imported(r) => clean(&format!(
            "{}\n{}",
            response(&Response::Installed(r.installed.clone())),
            data::imported(r)
        )),
        Response::AppDataCleared(d) => match d.items {
            0 => "它没有保存数据".into(),
            n => format!("清除了 {n} 条数据，{}", contents::size(d.bytes)),
        },
        Response::Checked(c) => {
            let mut out = String::new();
            for p in &c.problems {
                let _ = writeln!(out, "代码有问题：{}", inline_or_block(p));
            }
            if c.problems.is_empty() {
                out = examples(&c.examples);
            }
            clean(format!("{}{}", out.trim_end(), unused(&c.unused_permissions)).as_str())
        }
        Response::WishNotice(n) => clean(&format!(
            "{}{}",
            esc(&n.text),
            if n.accepted {
                "\n（你已经同意过）"
            } else {
                ""
            }
        )),
        Response::Wish(w) => wish(w),
        // 三样都只给界面用，命令行还没有
        Response::WishTalk(t) => format!(
            "一串 {} 次许愿，排着 {} 句",
            t.wishes.len(),
            t.waiting.len()
        ),
        Response::LookChanges(c) => format!(
            "版本 {} 和 {} 比，界面上 {} 处不同",
            c.from,
            c.to,
            c.places.len() + c.more
        ),
        Response::RollbackCheck(c) => c.why.clone().unwrap_or("换回后马上就用".into()),
        // 只给界面用，命令行在等许愿时自己显示
        Response::WishProgress(p) => p.as_ref().map_or("没有在进行".into(), |p| {
            WishSteps::default().lines(p).join("\n")
        }),
        Response::ExplainProgress(p) => p.as_ref().map_or("没有在进行".into(), |p| {
            format!("已写约 {} 字", p.answer.chars)
        }),
        Response::ChatProgress(p) => p.as_ref().map_or("没有在进行".into(), |p| {
            format!("已写约 {} 字", p.answer.chars)
        }),
        Response::FileProgress(p) => lines(p, file_progress, "没有在复制文件，也没有在算校验和"),
        Response::TrialProgress(p) => format!("{} 次正在进行", p.len()),
        Response::FixCheck(c) => fix::check(c, &[], true),
        Response::VersionChanges { diff } if diff.is_empty() => "清单和代码一样".into(),
        Response::VersionChanges { diff } => clean(&format!("改动：{}", block(diff))),
        Response::Wishes(w) => lines(w, wish_line, "还没有许过愿"),
        // 只有 --json 会用到：文字由 explain.rs 自己写
        Response::Explanations(i) => format!("{} 次解释", i.explanations.len()),
        Response::Explanation(x) => explain::explanation(x),
        Response::Package(p) => package(p),
        Response::Installed(i) => {
            let same = if i.review.needs_confirmation {
                ""
            } else {
                "（权限和正在用的版本相同，不用再确认）"
            };
            clean(&format!(
                "已安装，还没有启用{same}\n{}{}",
                examples(&i.examples),
                unused(&i.unused_permissions)
            ))
        }
        Response::Permissions(p) => review(p),
        Response::Contract(c) => permissions::contract(c),
        Response::FoundContracts(all) => lines(
            all,
            |f| format!("{}  {}", esc(&f.sha256), esc(&f.file.title)),
            "没有找到",
        ),
        Response::Providers(all) => providers::list(all),
        Response::ProviderCheck(p) => providers::check(p),
        Response::Plan(p) => plan(p),
        Response::Executed(e) => executed(e),
        Response::Settings(s) => lines(
            s,
            |s| {
                let need = if s.spec.required { "，必填" } else { "" };
                let mut out = format!(
                    "{} = {}\n  {}{need}",
                    s.key,
                    esc(s.value.as_deref().unwrap_or("（没填）")),
                    esc(&s.spec.title)
                );
                if !s.spec.description.is_empty() {
                    let _ = write!(out, "。{}", esc(&s.spec.description));
                }
                if s.spec.kind == SettingKind::Switch {
                    let on = s.value.as_deref().is_some_and(|v| !v.is_empty());
                    let _ = write!(
                        out,
                        "\n  开关，现在{}：{k}={ON} 打开，{k}= 关掉",
                        if on { "开着" } else { "关着" },
                        k = s.key
                    );
                }
                if s.spec.kind == SettingKind::Mailbox {
                    out += "\n  填邮箱和文件夹，如 me@example.com/INBOX；邮箱要先加：wishledger mail add <地址>，\
                            有哪些文件夹：wishledger mail folders <地址>";
                }
                if let Some(site) = &s.spec.send_to {
                    let whole = s.spec.send_as.as_ref().is_some_and(|s| s.is_address());
                    let _ = write!(
                        out,
                        "\n  填密钥库里的名字；没有就先运行 wishledger secrets add {}<网站>，网站是：{}",
                        if whole { "--address " } else { "" },
                        esc(site)
                    );
                }
                if s.value != s.active_value {
                    let _ = write!(
                        out,
                        "\n  正在用的值：{}",
                        esc(s.active_value.as_deref().unwrap_or("（无）"))
                    );
                }
                out
            },
            "没有设置",
        ),
        Response::Folders(f) => {
            let more = if f.more {
                "\n（太多，没有列全）"
            } else {
                ""
            };
            let list = lines(&f.folders, |n| esc(n), "里面没有别的文件夹");
            clean(&format!("{}\n{list}{more}", esc(&f.folder)))
        }
        Response::Triggered(d) | Response::Run(d) => run_detail(d),
        // 给写应用的人看的；危险字符由 json_text 写成 \u
        Response::AppView(v) => {
            json_text(&serde_json::to_string_pretty(&v.view).unwrap_or_default())
        }
        // 只有网页会取
        Response::AppPicture(_) => "图片".into(),
        Response::AppCanvas(_) => "画布的代码".into(),
        Response::Glance(g) => g.as_ref().map_or("没有".into(), |g| {
            clean(&format!("{} {}", esc(&g.label), esc(&g.value)))
        }),
        Response::Timeline(t) => lines(t, entry, "还没有历史"),
        Response::Rules(r) => lines(r, listed, "没有规则"),
        Response::RuleAdded { rule: r, notice } => clean(&match notice {
            Some(n) => format!("{}\n注意：{}", rule(r), esc(n)),
            None => rule(r),
        }),
        Response::Models(m) => clean(&models::all(m)),
        Response::ModelUsage(u) => clean(&models::used(u)),
        Response::ModelCalls(c) => clean(&models::calls(c)),
        Response::ModelService(s) => clean(&models::service(s)),
        Response::ModelConfig { id, notice } => clean(&match notice {
            Some(n) => format!("{}\n注意：{}", esc(id), esc(n)),
            None => esc(id),
        }),
        Response::ModelList(l) => lines(l, models::listed, "没有符合的模型"),
        Response::ModelTried(t) => clean(&models::tried(t)),
        Response::TrialInfo(i) => clean(&models::trials(i)),
        Response::Trial(t) => clean(&models::answer(t, false)),
        Response::TrialsCancelled { count } => format!("停了 {count} 个"),
        Response::Secrets(s) => lines(s, secret, "密钥库是空的"),
        Response::Secret(s) => secret(s),
        Response::MailAccounts(a) => mail::list(a),
        Response::MailAccount(a) => mail::account(a),
        Response::MailFolders(f) => mail::folders(f),
        Response::SecretStore(s) => secret_store(s),
        Response::Approvals(a) => lines(a, approval, "没有等你批准的请求"),
        Response::Unanswered(a) => lines(a, unanswered, "没有没等到答复的请求"),
        Response::LlmConfig {
            what,
            config,
            is_default,
        } => clean(&format!(
            "{}用的命令{}：\n  {}",
            match what {
                LlmUse::Approval => "审批时询问模型",
                LlmUse::Wish => "许愿",
            },
            if *is_default { "（默认）" } else { "" },
            config
                .command
                .iter()
                .map(|a| if a.is_empty() || a.contains(char::is_whitespace) {
                    format!("{a:?}")
                } else {
                    esc(a)
                })
                .collect::<Vec<_>>()
                .join(" ")
        )),
        Response::AgentStarted(a) => {
            clean(&format!("agent 会话 {}：{}", a.run_id, esc(&a.workdir)))
        }
        Response::AgentWorkdirs(d) => clean(&d.join("\n")),
        Response::Reply(r) => clean(&serde_json::to_string(r).unwrap_or_default()),
        Response::Apps(a) => lines(a, app, "没有应用"),
        Response::App(a) => app(a),
        Response::Versions(v) => lines(
            v,
            |v| {
                let mark = match (v.active, v.pending) {
                    (true, _) => "  正在用",
                    (_, true) => "  待启用",
                    _ => "",
                };
                let from = v
                    .wish
                    .map_or(String::new(), |w| format!("  由许愿 {w} 生成"));
                format!(
                    "{:>4}  {}  {}{mark}{from}",
                    v.version,
                    time(v.installed_at),
                    esc(&v.manifest.name)
                )
            },
            "没有版本",
        ),
        Response::Problems(p) => lines(
            p,
            |p| {
                let run = p.run_id.map_or(String::new(), |r| format!("（运行 {r}）"));
                let app = p.app.as_deref();
                let next = match (&p.failure, p.run_id) {
                    (Some(f), Some(r)) => {
                        format!(
                            "\n  {}",
                            failed(f, app.unwrap_or_default(), r).replace('\n', "\n  ")
                        )
                    }
                    _ => String::new(),
                };
                format!(
                    "{}：{}{run}{next}",
                    esc(app.unwrap_or("帮忙连接")),
                    esc(&p.text)
                )
            },
            "没有需要留意的事",
        ),
        Response::Records(r) => format!("{} 条记录", r.len()),
        Response::Home(h) => format!("常用的：{}", esc(&h.used.join("、"))),
        Response::Storage(s) => contents::storage(s),
        Response::DataPlace(p) => contents::place(p),
        Response::About(a) => format!("{}\n数据格式：{}", esc(&a.version), a.format),
        Response::Licenses(l) => format!("{}\n{}", l.own, l.built_in),
        Response::AutoAllowed(a) => permissions::auto(a),
        Response::ContentsToDelete(r) => clean(&contents::report(r, false)),
        Response::ContentsDeleted(r) => clean(&contents::report(r, true)),
        Response::WishCalls(c) => lines(c, contents::wish_call, "还没有问过模型"),
        Response::HistoryDeleted { records } => format!("删除了 {records} 条记录"),
        Response::Look(i) => looks::look(i),
        Response::LookNow(_) => "换好了".into(),
        Response::LookWish(w) => looks::wished(w),
        Response::LookPreview(p) => clean(&p.changes.join("\n")),
        Response::Devices(i) => devices(i),
        Response::Giving(g) => giving(g),
        Response::Taken { notice } => match notice {
            Some(n) => format!("收下了。{n}"),
            None => "收下了".into(),
        },
        Response::Pairing(_) => "好了".into(),
        Response::Ports(p) => ports(p),
        Response::Helping(h) => helping(h),
        Response::Types { typescript, .. } => typescript.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_stays_valid_and_equal() {
        let v = serde_json::json!({"a\u{202e}": "一\u{2028}\u{9b}\n\u{e0001}"});
        let text = json_text(&serde_json::to_string_pretty(&v).unwrap());
        assert!(!text.contains(['\u{202e}', '\u{2028}', '\u{9b}', '\u{e0001}']));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap(), v);
    }

    #[test]
    fn how_long_it_took_before_is_told_once() {
        let at = |kind: &str, recent: Option<(u64, u64)>, slower: bool, before: usize| {
            let before =
                vec![serde_json::json!({"ms": 1, "problems": 2, "unproven": false}); before];
            serde_json::from_value::<WishProgress>(serde_json::json!({
                "ms": 1, "before": before, "recent_ms": recent, "slower": slower, "message": null,
                "thinking": null, "steps": [{"kind": kind, "ms": 1, "size": null}]
            }))
            .unwrap()
        };
        let recent = Some((33_900, 125_000));
        let told = "这个模型前几次每次写了 33 秒到 2 分 5 秒；需求复杂、没写对要再写时会更久";
        let longer = "这次写得比前几次都久，还在做";
        let mut s = WishSteps::default();
        assert!(s.lines(&at("queued", None, false, 0)).is_empty());
        // 还是那一步，刚算出来
        assert_eq!(s.lines(&at("queued", recent, false, 0)), [told]);
        assert!(s.lines(&at("queued", recent, false, 0)).is_empty());
        let thinking = "模型在想怎么做…";
        assert_eq!(s.lines(&at("thinking", recent, false, 0)), [thinking]);
        // 超过了：说一次，每次写重新算
        assert_eq!(s.lines(&at("thinking", recent, true, 0)), [longer]);
        assert!(s.lines(&at("thinking", recent, true, 0)).is_empty());
        let again = s.lines(&at("thinking", recent, false, 1));
        assert!(again.iter().all(|l| l != told && l != longer), "{again:?}");
        assert_eq!(s.lines(&at("thinking", recent, true, 1)), [longer]);
        // 中途来看，已经超过了：不再给那个范围
        let mut s = WishSteps::default();
        assert_eq!(s.lines(&at("code", recent, true, 0)), [longer, "在写代码…"]);
    }

    #[test]
    fn multi_line_content_is_marked_on_every_line() {
        assert_eq!(block("a\r\nb\n"), "\n        | a\\r\n        | b");
    }

    fn pending(command: &str, dir: &str) -> PendingApproval {
        let (lines, special) = exact(command);
        serde_json::from_value(serde_json::json!({
            "id": 7, "run_id": 1, "app": "agent", "capability": "cmd.run",
            "args": {"command": command}, "summary": "执行命令", "detail": "",
            "resources": [], "basis": "默认规则", "reason": null, "task": "任务", "asked": [],
            "since": 0, "expires": 300_000, "digest": "d", "truncated": false,
            "command": {"text": command, "lines": lines, "special": special, "dir": dir,
                "workdir": "/w", "timeout_seconds": 120},
        }))
        .unwrap()
    }

    /// 审批时显示的和执行的逐字一致，也冒充不了别的行。
    #[test]
    fn approval_shows_the_exact_command() {
        let show = |c: &str| approval_in(&pending(c, "/w/sub"), 80);
        let t = show("rm -rf build\tsrc");
        assert!(
            t.contains("| rm -rf build\\tsrc") && t.contains("看不见的字符"),
            "{t}"
        );
        assert!(
            t.contains("执行目录：/w/sub") && t.contains("最长 120 秒"),
            "{t}"
        );
        // 换行、很多空格都不能让伪造的内容看起来像另一项
        let fake = "    12  agent（cmd.run）：执行命令：cargo test";
        for c in [
            format!("touch evil;:{}{fake}", "\n".repeat(61)),
            format!("touch evil;:{}{fake}", " ".repeat(500)),
        ] {
            let t = show(&c);
            let line = t.lines().find(|l| l.contains("cargo test")).unwrap();
            assert!(
                line.starts_with("        | ") || line.starts_with("        : "),
                "{t}"
            );
            assert!(
                t.lines()
                    .all(|l| l.chars().count() <= 80 || !l.contains("| ")),
                "{t}"
            );
        }
        // 别的应用引起的：写明是谁，“都允许”也说清楚管到哪里
        let mut p = pending("x", "/w");
        (p.app, p.whole_run) = ("bb".into(), Some("移动文件（~/a）".into()));
        let t = approval_in(&p, 80);
        assert!(
            !t.contains("引起") && t.contains("这次运行里，“移动文件（~/a）”都允许"),
            "{t}"
        );
        p.askers = vec!["aa".into()];
        let t = approval_in(&p, 80);
        assert!(t.contains("\n        由应用 aa 引起\n"), "{t}");
        assert!(
            t.contains("aa 这次运行引起的，bb 的“移动文件（~/a）”都允许"),
            "{t}"
        );
        p.askers.push("cc".into());
        assert!(approval_in(&p, 80).contains("由应用 aa 引起（经过 cc）"));
        assert!(show(&"a\n".repeat(61)).contains("共 62 行"));
        // 用到时才要的权限：写明批准只算这一次
        let mut p = pending("x", "/w");
        p.app = "bb".into();
        p.optional = Some(wishledger_core::optional::OptionalOffer {
            name: "export".into(),
            title: "导出\n批准：".into(),
            items: vec![],
            fill: vec![],
        });
        let t = approval_in(&p, 200);
        assert!(
            t.contains("还没有给，批准只是给这一次") && t.contains("--optional export deny"),
            "{t}"
        );
        assert!(!t.contains("导出\n"), "{t}");
        let one = serde_json::json!([{"key": "to", "spec": {"title": "发到\n哪"}, "value": null, "new_secret": false}]);
        p.optional.as_mut().unwrap().fill = serde_json::from_value(one).unwrap();
        let t = approval_in(&p, 200);
        assert!(
            t.contains("要先填好") && !t.contains("发到\n") && !t.contains("wishledger approve"),
            "{t}"
        );
        let mut p = pending("x", "/w");
        p.truncated = true;
        let t = approval_in(&p, 80);
        assert!(
            t.contains("只能拒绝") && !t.contains("wishledger approve"),
            "{t}"
        );
    }
}
