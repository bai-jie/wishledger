//! 确认权限时给用户看的内容，以及外带数据的风险提示。

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    approver::{domain_matches, list_rules, moved_text},
    builtin::fs::{chosen_place, readable, resolve_scope},
    bundled,
    capability::{self, FS_ADDED, MAIL_RECEIVED},
    contract::changes as contract_changes,
    core::{AppRow, Core, LoadedApp},
    limits,
    mail::Place,
    manifest::{
        Config, IfMissed, ItemNow, Manifest, PICKED, Package, PermissionSpec, SECRET, Scope,
        ScopeItem, Trigger,
    },
    optional::{self, OptionalNow},
    picking::{self, WHAT},
    ports,
    providers::{Need, offers},
    secrets::SecretSpec,
    secrets::{number, site_in, site_shown},
    switches::with_staged,
    switches::{ClosedRisk, Grown, Look, PermissionEntry, choices_of, mismatches, with_choices},
};

/// 一个版本（代入设置后）能做什么。`digest` 标识这份内容，确认时要带上它，
/// 保证确认的就是看过的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionReview {
    pub app: String,
    pub name: String,
    pub version: u32,
    /// 还没填的必填设置；填完才能确认
    pub missing_settings: Vec<String>,
    pub permissions: Vec<String>,
    /// 每一条权限，和用户选了什么
    pub items: Vec<PermissionEntry>,
    /// 以前收紧过、这个版本里对不上的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched: Vec<String>,
    /// 什么时候运行
    pub triggers: Vec<String>,
    /// 用到时才要的，按功能一组一组，和用户选了什么；各条也在 `items` 里
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional: Vec<OptionalNow>,
    /// 你不在时它也会自己运行
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runs_alone: bool,
    /// 要请求的、别的应用实现的能力，各由谁来做
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Need>,
    /// 只算数据：没有任何权限，也留不下内容
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pure: bool,
    /// 实现哪些能力供其他应用请求
    pub provides: Vec<String>,
    /// 和正在用的版本相比的变化
    pub changes: Vec<String>,
    /// 按清单算，不看用户收紧了什么：以后放开就走得通了
    pub risks: Vec<String>,
    /// `risks` 里因为收紧了权限，现在走不通的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<ClosedRisk>,
    /// `risks` 里要给了用到时才要的权限以后才走得通的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub later: Vec<ClosedRisk>,
    /// 更新、改设置时：比正在用的多出来的。没有正在用的，或看的就是它时没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grown: Option<Grown>,
    /// 有的收紧以后，换成另一种的：如读不了内容，但还看得到文件名
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
    /// 要读邮件的才有：用户让不让它看像验证码、重置密码的，用 `SetMailSensitive` 改
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_mail: Option<bool>,
    pub digest: String,
    /// false：和正在用的版本相同，或已经确认过
    pub needs_confirmation: bool,
    /// 只有界面的应用才有：标识这份权限连同版本、代码和设置，同意并启用时要带上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_step: Option<String>,
    /// 差的能力都可以由附带的应用来做（`needs` 里的 `offer`）时才有：
    /// 标识这两边的版本和权限，一起启用时要带上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub together: Option<String>,
}

pub(crate) type Secrets = BTreeMap<String, SecretSpec>;

pub(crate) fn scope_text(s: &Scope, home: &Path, secrets: &Secrets) -> String {
    let list: Vec<String> = match s {
        Scope::On => return String::new(),
        Scope::Picked(_) => return format!("：{WHAT}"),
        // 实际位置可能因为 `~` 或符号链接而不是字面上那样
        Scope::Folders(v) => v
            .iter()
            .map(|f| {
                let real = resolve_scope(f, home).display().to_string();
                if real == *f {
                    real
                } else {
                    format!("{f}（即 {real}）")
                }
            })
            .collect(),
        Scope::Domains(v) => v.iter().map(|d| site_shown(d, Some(secrets))).collect(),
        Scope::Events(v) => v.clone(),
        Scope::Ports(v) => v.iter().map(|p| ports::shown(p).to_string()).collect(),
        Scope::Secrets(v) => (v.iter())
            .map(|id| match secrets.get(id) {
                Some(s) => format!("{}（{id}），只能发给 {}", s.title, s.send_to),
                None => format!("{id}（密钥库里没有）"),
            })
            .collect(),
        Scope::Mailboxes(v) => v.iter().map(|m| Place::shown(m)).collect(),
    };
    match list.is_empty() {
        true => "：设置里还没有填".into(),
        false => format!("：{}", list.join("、")),
    }
}

/// 什么时候运行。`settings` 不给时，不说现在开没开、看哪里。
pub(crate) fn trigger_texts(
    m: &Manifest,
    settings: Option<&BTreeMap<String, String>>,
) -> Vec<String> {
    let one = |t: &Trigger| match t.event.as_str() {
        FS_ADDED | MAIL_RECEIVED => added_text(t, m, settings),
        _ => timer_text(t, m, settings),
    };
    m.triggers.iter().map(one).collect()
}

/// 看着文件夹或邮箱的。
fn added_text(t: &Trigger, m: &Manifest, settings: Option<&BTreeMap<String, String>>) -> String {
    let mail = t.event == MAIL_RECEIVED;
    let (new, place, how) = match mail {
        true => ("来了新邮件", "邮箱", "（约 5 分钟看一次，一起处理）"),
        false => ("出现新文件", "文件夹", "（停止变化 10 秒后，一起处理）"),
    };
    let how = format!("里{new}时{how}");
    let title = |k: &String| m.settings.get(k).map_or(k.clone(), |s| s.title.clone());
    let quoted = |f: &str| match mail {
        true => Place::shown(f),
        false => format!("“{f}”"),
    };
    let now = settings.and_then(|s| t.watches(s).or_else(|| t.watches_mail(s)));
    if let Some(f) = now {
        return format!("{}{how}", quoted(&f));
    }
    let off = |s: &BTreeMap<_, String>, k| s.get(k).is_none_or(String::is_empty);
    let switch = match &t.only_if {
        Some(k) if settings.is_some_and(|s| off(s, k)) => {
            return format!("{new}时不运行：设置“{}”关着", title(k));
        }
        Some(k) => format!("设置“{}”开着，", title(k)),
        None => String::new(),
    };
    match t.folder.as_ref().or(t.mailbox.as_ref()) {
        Some(ScopeItem::Setting { setting }) => {
            format!("{switch}设置“{}”选的{place}{how}", title(setting))
        }
        Some(ScopeItem::Literal(f)) => format!("{switch}{}{how}", quoted(f)),
        Some(ScopeItem::Picked { .. }) | None => format!("{switch}{place}{how}"),
    }
}

/// 定时可以有开关；别的没有。
fn timer_text(t: &Trigger, m: &Manifest, settings: Option<&BTreeMap<String, String>>) -> String {
    let text = trigger_text(t);
    let Some(k) = &t.only_if else {
        return text;
    };
    let title = m.settings.get(k).map_or(k.clone(), |s| s.title.clone());
    match settings {
        Some(s) if t.is_on(s) => text,
        Some(_) => format!("{text}不运行：设置“{title}”关着"),
        None => format!("设置“{title}”开着，{text}"),
    }
}

fn trigger_text(t: &Trigger) -> String {
    // "30m" → "30 分钟"
    let every = |e: &str| {
        let (n, unit) = e.split_at(e.len().saturating_sub(1));
        match unit {
            "m" => format!("{n} 分钟"),
            "h" => format!("{n} 小时"),
            "d" => format!("{n} 天"),
            _ => e.into(),
        }
    };
    let missed = match t.if_missed.unwrap_or_default() {
        IfMissed::RunOnce => "错过了补一次",
        IfMissed::Skip => "错过了不补",
    };
    match (&t.daily, &t.every) {
        (Some(d), _) => format!("每天 {d}（{missed}）"),
        (_, Some(e)) => format!("每隔 {}（{missed}）", every(e)),
        _ if t.event == "manual" => "手动触发时".into(),
        _ => format!("收到事件 {} 时", t.event),
    }
}

/// 用户打开了 `SetMailSensitive` 时，算进风险里。
const SENSITIVE_MAIL: &str =
    "你让它也看像验证码、重置密码的邮件：拿到它们，就可能登录你别的账号，或改掉密码";

pub(crate) const HAS_UI: &str = "打开它的界面时；在里面点按钮、勾选、提交表单时，填的内容会交给它";

/// 有界面的，什么时候用得到它。
pub(crate) fn ui_texts(m: &Manifest) -> Vec<String> {
    let mut out: Vec<String> = m.ui.iter().map(|_| HAS_UI.into()).collect();
    out.extend(takes_shared(m));
    out
}

/// 能收别的 app 分享来的什么。
pub(crate) fn takes_shared(m: &Manifest) -> Option<String> {
    let all = &m.ui.as_ref()?.receives;
    let what: Vec<_> = [
        ("文字", all.iter().any(|r| r.text.is_some())),
        ("网址", all.iter().any(|r| r.link.is_some())),
        ("图片", all.iter().any(|r| r.image.is_some())),
    ]
    .into_iter()
    .filter_map(|(what, has)| has.then_some(what))
    .collect();
    (!what.is_empty()).then(|| {
        format!(
            "手机上，在别的 app 里分享{}并选了它时：替你填进它的表单，你提交了才交给它",
            what.join("、")
        )
    })
}

/// 一项权限能做什么。
pub(crate) fn about(key: &str) -> &'static str {
    match capability::CAPABILITIES
        .iter()
        .find(|c| c.permission == key)
    {
        _ if key == SECRET => "使用密钥，但看不到密钥本身",
        _ if key == capability::LLM => "问模型，内容会发给你选的模型服务；下面的用途是应用自己写的",
        _ if key == capability::PORT => {
            "看别的设备给这台用的端口，在这台设备上打开、关掉；打开后，你在这台设备上就能连到那里"
        }
        Some(_) if key == "state" => "读写本应用自己的数据",
        Some(c) => (capability::file_content(key).or(capability::mail_content(key)))
            .unwrap_or(c.description),
        None => "请求其他应用实现的能力",
    }
}

/// 一项权限能做什么；请求别的应用的，写约定说它是什么、谁定的、交给谁。
pub(crate) fn said_about(a: &LoadedApp, others: &[&LoadedApp], key: &str) -> String {
    let Some(c) = a.contracts.get(key) else {
        return about(key).into();
    };
    let can = |o: &&&LoadedApp| o.implements(&c.sha256).is_some();
    let chosen = a.selected.get(&c.sha256);
    let by = chosen.and_then(|s| others.iter().filter(can).find(|o| o.id() == s));
    let name = by.map_or(&a.manifest.name, |b| &b.manifest.name);
    let to = match by {
        Some(b) => format!("交给“{}”，{}", b.manifest.name, b.powers()),
        None if others.iter().any(|o| can(&o)) => "还没有选用由谁来做".into(),
        None => "现在没有应用实现".into(),
    };
    format!("{}；{}，{to}", c.title(), c.by(name))
}

/// 权限、运行时间、供别人请求的（`lines` 的三样）等，新的比旧的多了、少了什么。
fn differences(
    (old, before): (&LoadedApp, [&[String]; 3]),
    (new, now): (&LoadedApp, [&[String]; 3]),
) -> Vec<String> {
    let mut out = vec![];
    for (new, old) in now.into_iter().zip(before) {
        let more = new.iter().filter(|l| !old.contains(l));
        out.extend(more.map(|l| format!("新增 {l}")));
        let less = old.iter().filter(|l| !new.contains(l));
        out.extend(less.map(|l| format!("去掉 {l}")));
    }
    out.extend(limits::changed(old, new, false));
    out.extend(optional::now_required(old, new));
    out.extend(contract_changes(&old.contracts, &new.contracts));
    out
}

fn lines(
    a: &LoadedApp,
    others: &[&LoadedApp],
    home: &Path,
    secrets: &Secrets,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    // 当场选的另写一行，读法一种一行；只有它的，就没有文件夹可说
    let only_picked = |k: &str, s: &Scope| {
        matches!(s, Scope::Folders(f) if f.is_empty()) && picking::allows(&a.permissions, k)
    };
    let picked = match a.permissions.get(PICKED) {
        Some(s @ Scope::Picked(keys)) => (keys.iter())
            .map(|k| {
                let title = capability::permission_title(k);
                format!("{k}（{title}）{}", scope_text(s, home, secrets))
            })
            .collect(),
        _ => vec![],
    };
    let permissions = a
        .permissions
        .iter()
        .filter(|(k, s)| *k != PICKED && !only_picked(k, s))
        .map(|(k, s)| {
            let what = said_about(a, others, k);
            // 用途也列出来：看得出为什么要用模型
            let uses: Vec<_> = a.manifest.llm_uses.values().map(|u| &*u.title).collect();
            match k == capability::LLM {
                true => format!("{k}（{what}）：{}", uses.join("、")),
                false => format!("{k}（{what}）{}", scope_text(s, home, secrets)),
            }
        })
        .chain(picked)
        .chain(limits::lines(a))
        .chain(optional::lines(a))
        .collect();
    let provides = (a.manifest.provides.keys())
        .filter_map(|k| a.contracts.get(k))
        .map(|c| {
            let by = match c.ours {
                true => "wishledger 定的",
                false => "它自己定的",
            };
            format!("{}：{}（{by}）", c.file.id, c.file.title)
        })
        .collect();
    let mut triggers: Vec<_> = trigger_texts(&a.manifest, Some(&a.config.settings));
    triggers.extend(ui_texts(&a.manifest));
    (permissions, triggers, provides)
}

/// 一项权限比原来多出来的范围；只留下多的。没有多的返回 false。
pub(crate) fn more(new: &mut Scope, old: Option<&Scope>, home: &Path) -> bool {
    match (new, old) {
        (_, None) => true,
        (Scope::Folders(new), Some(Scope::Folders(old))) => {
            let real = |f: &str| resolve_scope(f, home);
            new.retain(|n| !old.iter().any(|o| real(n).starts_with(real(o))));
            !new.is_empty()
        }
        (Scope::Domains(new), Some(Scope::Domains(old))) => {
            new.retain(|n| !old.iter().any(|o| o == n || domain_matches(o, n)));
            !new.is_empty()
        }
        (Scope::Ports(new), Some(Scope::Ports(old))) => {
            new.retain(|n| !old.iter().any(|o| ports::covers(o, n)));
            !new.is_empty()
        }
        (Scope::Events(new), Some(Scope::Events(old)))
        | (Scope::Secrets(new), Some(Scope::Secrets(old)))
        | (Scope::Mailboxes(new), Some(Scope::Mailboxes(old)))
        | (Scope::Picked(new), Some(Scope::Picked(old))) => {
            new.retain(|n| !old.contains(n));
            !new.is_empty()
        }
        (new, Some(old)) => new != old,
    }
}

/// 风险也算在内：装了别的应用之后有了新的风险，要重新确认。
fn digest(a: &LoadedApp, risks: &[String]) -> String {
    let mut v = json!({
        "app": a.id(),
        "permissions": a.permissions,
        "triggers": a.manifest.triggers,
        "provides": a.manifest.provides,
        "contracts": (a.contracts.iter()).map(|(k, c)| (k, &c.sha256)).collect::<BTreeMap<_, _>>(),
        "risks": risks,
        "providers": (a.permissions.keys())
            .filter_map(|k| Some((k, a.selected.get(&a.contracts.get(k)?.sha256)?)))
            .collect::<BTreeMap<_, _>>(),
    });
    if !a.manifest.llm_uses.is_empty() {
        v["llm_uses"] = json!(a.manifest.llm_uses);
    }
    if a.manifest.ui.is_some() {
        v["ui"] = json!(true);
    }
    let limits: BTreeMap<String, _> = (a.manifest.items(&a.config.settings).into_iter())
        .filter_map(|i| Some((i.of.to_string(), i.limits?)))
        .collect();
    if !limits.is_empty() {
        v["limits"] = json!(limits);
    }
    if !a.manifest.optional.is_empty() {
        v["optional"] = json!(a.manifest.optional);
    }
    // 打开着的开关：哪几组自己运行时也有，哪些定时在走
    let on: Vec<_> = (a.manifest.optional.values())
        .filter_map(|o| o.switch.as_ref())
        .filter(|k| optional::is_on(&a.config.settings, k))
        .collect();
    if !on.is_empty() {
        v["on"] = json!(on);
    }
    let mut timers = a.timers();
    timers.retain(|t| t.only_if.is_some());
    if !timers.is_empty() {
        v["timers"] = json!(timers);
    }
    // 看哪个文件夹、哪个邮箱，开没开着，由设置决定
    let watched = |t: &Trigger| {
        let s = &a.config.settings;
        t.watches(s).or_else(|| t.watches_mail(s))
    };
    let watches: Vec<_> = a.manifest.triggers.iter().filter_map(watched).collect();
    if !watches.is_empty() {
        v["watches"] = json!(watches);
    }
    hash(&v)
}

pub(crate) fn hash(v: &Value) -> String {
    Sha256::digest(v.to_string().as_bytes())
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn reads_files(a: &LoadedApp) -> bool {
    (a.permissions.keys()).any(|k| k.starts_with("fs.") && !capability::SAVES.contains(&&**k))
}

fn reads_content(a: &LoadedApp) -> bool {
    (a.permissions.keys()).any(|k| capability::file_content(k).is_some())
}

/// 看得到邮件，至少是发件人和主题。
pub(crate) fn reads_mail(a: &LoadedApp) -> bool {
    (a.permissions.keys()).any(|k| capability::mail_content(k).is_some())
}

fn reads_letters(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::MAIL_READ)
}

fn uses_model(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::LLM)
}

fn uses_net(a: &LoadedApp) -> bool {
    a.permissions.keys().any(|k| k.starts_with("net."))
}

fn sends(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::SEND)
}

fn domains(a: &LoadedApp, permission: &str) -> Vec<String> {
    match a.permissions.get(permission) {
        Some(Scope::Domains(d)) => d.iter().map(|d| site_in(d).into()).collect(),
        _ => vec![],
    }
}

fn moves_files(a: &LoadedApp) -> bool {
    a.permissions.contains_key("fs.move")
}

fn copies_files(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::COPY)
}

fn trashes_files(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::TRASH)
}

/// a 能把 b 读不到的文件移进、复制进 b 读的文件夹。自己这样做会被拒绝（`fs::brings_in`），
/// 两个应用之间没有请求也没有事件，拦不住，只能提醒。
fn feeds(a: &LoadedApp, b: &LoadedApp, home: &Path) -> bool {
    ["fs.move", capability::COPY]
        .iter()
        .any(|c| feeds_by(a, c, b, home))
}

fn feeds_by(a: &LoadedApp, capability: &str, b: &LoadedApp, home: &Path) -> bool {
    let Some(Scope::Folders(moves)) = a.permissions.get(capability) else {
        return false;
    };
    let moves: Vec<_> = moves.iter().map(|f| resolve_scope(f, home)).collect();
    // 两种读法各选各的文件夹，分开看
    let into = |reads: &[String]| {
        let reads: Vec<_> = reads.iter().map(|f| chosen_place(f, home)).collect();
        let within = |m: &Path| reads.iter().any(|r| m.starts_with(r));
        (moves.iter()).any(|m| within(m) || reads.iter().any(|r| r.starts_with(m)))
            && !moves.iter().all(|m| within(m))
    };
    a.id() != b.id() && readable(&b.permissions).any(into)
}

fn writes_files(a: &LoadedApp) -> bool {
    (capability::SAVES.iter()).any(|c| a.permissions.contains_key(*c))
}

/// a 能请求 b 实现的能力。选用了别的应用来做的不算；还没有选的，谁都可能。
fn requests(a: &LoadedApp, b: &LoadedApp) -> bool {
    (a.permissions.keys())
        .filter_map(|k| a.contracts.get(k))
        .filter(|c| a.selected.get(&c.sha256).is_none_or(|s| s == b.id()))
        .any(|c| b.implements(&c.sha256).is_some())
}

/// x 的这些权限管到的文件夹（实际位置）。
fn folders(x: &LoadedApp, keys: &[&str], home: &Path) -> Vec<PathBuf> {
    (keys.iter())
        .filter_map(|k| match x.permissions.get(*k) {
            Some(Scope::Folders(f)) => Some(f),
            _ => None,
        })
        .flatten()
        .map(|f| resolve_scope(f, home))
        .collect()
}

/// a 能往 b 看着的文件夹里放文件，b 就会因新文件运行。只看文件夹的第一层，放进子文件夹的不算。
fn fills_watched(a: &LoadedApp, b: &LoadedApp, home: &Path) -> bool {
    let puts = [&["fs.move", capability::COPY], capability::SAVES].concat();
    let puts = folders(a, &puts, home);
    let may_list = folders(b, &["fs.list"], home);
    (b.manifest.triggers.iter())
        .filter_map(|t| t.watches(&b.config.settings))
        .map(|f| resolve_scope(&f, home))
        .any(|f| may_list.iter().any(|l| f.starts_with(l)) && puts.iter().any(|p| f.starts_with(p)))
}

/// a 能让 b 运行，并决定交给它什么内容：请求 b，发出 b 订阅的事件，或往 b 看着的文件夹里放文件。
fn starts(a: &LoadedApp, b: &LoadedApp, home: &Path) -> bool {
    a.id() != b.id()
        && !b.manifest.is_pure()
        && (requests(a, b)
            || matches!(a.permissions.get("event.emit"), Some(Scope::Events(e))
                if b.manifest.triggers.iter().any(|t| e.contains(&t.event)))
            || fills_watched(a, b, home))
}

/// a 能写文件、复制文件的文件夹和 b 能读、能列出的重叠：内容和文件名都能用来交数据。
fn leaves_files(a: &LoadedApp, b: &LoadedApp, home: &Path) -> bool {
    let from = folders(a, &[capability::SAVES, &[capability::COPY]].concat(), home);
    if from.is_empty() {
        return false;
    }
    let to = folders(
        b,
        &[
            capability::FILE_CONTENT,
            capability::RAW_CONTENT,
            capability::IMAGE_CONTENT,
            "fs.list",
        ],
        home,
    );
    (from.iter()).any(|x| to.iter().any(|y| x.starts_with(y) || y.starts_with(x)))
}

/// a 能把数据交给 b。请求是双向的：参数交给对方，回复交回来。
/// 只算数据的应用不算：它每次都从头开始，这次收到的，下次交不给别人。
pub(crate) fn sends_to(a: &LoadedApp, b: &LoadedApp, home: &Path) -> bool {
    let pure = a.manifest.is_pure() || b.manifest.is_pure();
    a.id() != b.id() && !pure && (starts(a, b, home) || requests(b, a) || leaves_files(a, b, home))
}

type Is = fn(&LoadedApp) -> bool;

/// 谁能到谁：`[a][b]`。先一次算好，应用多时找路才快。
type Links = Vec<Vec<bool>>;

fn links(apps: &[&LoadedApp], next: impl Fn(&LoadedApp, &LoadedApp) -> bool) -> Links {
    apps.iter()
        .map(|a| apps.iter().map(|b| next(a, b)).collect())
        .collect()
}

/// 从 `from` 出发能到的应用，每个给出最短的一条路（下标，含两端），不含自己。
/// `avoid`：不经过这些。
fn reachable(links: &Links, from: usize, avoid: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let mut seen: Vec<bool> = (0..links.len()).map(avoid).collect();
    seen[from] = true;
    let mut paths = vec![vec![from]];
    let mut i = 0;
    while i < paths.len() {
        let at = *paths[i].last().expect("至少有起点");
        for (j, next) in links[at].iter().enumerate() {
            if *next && !seen[j] {
                seen[j] = true;
                let mut p = paths[i].clone();
                p.push(j);
                paths.push(p);
            }
        }
        i += 1;
    }
    paths.remove(0);
    paths
}

/// 反过来：能到 `to` 的应用，每个给出最短的一条路。
fn leading(links: &Links, to: usize, avoid: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let back = (0..links.len())
        .map(|a| links.iter().map(|l| l[a]).collect())
        .collect();
    let mut paths = reachable(&back, to, avoid);
    paths.iter_mut().for_each(|p| p.reverse());
    paths
}

/// 一条风险。
pub(crate) struct Risk {
    pub text: String,
    /// 每条路从哪到哪：和别的版本比时，看有没有多出来的，不比文字
    pub ways: Vec<String>,
}

impl Risk {
    fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            ways: vec![text.clone()],
            text,
        }
    }
    fn with(text: String, kind: &str, ends: impl IntoIterator<Item = String>) -> Self {
        let ways = ends.into_iter().map(|e| format!("{kind} {e}")).collect();
        Self { text, ways }
    }
}

pub(crate) fn risks(app: &LoadedApp, others: &[&LoadedApp], home: &Path) -> Vec<Risk> {
    let mut out = vec![];
    let mut to = [domains(app, "net.get"), domains(app, capability::SEND)].concat();
    to.sort();
    to.dedup();
    if reads_mail(app) && uses_net(app) {
        let what = match reads_letters(app) {
            true => "既能读你的邮件又能联网：邮件里的内容",
            false => "既能看到邮件的发件人和主题又能联网：它们",
        };
        let how = if sends(app) { "" } else { "放在网址里" };
        let text = format!("{what}可能{how}发给 {}", to.join("、"));
        out.push(Risk::with(text, "邮件", to.clone()));
    }
    if reads_mail(app) && uses_model(app) {
        out.push(Risk::new(match reads_letters(app) {
            true => "读到的邮件会发给你选的模型服务；选本机的模型才不离开这台设备",
            false => "既能看到邮件的发件人和主题又能问模型：它们会发给你选的模型服务",
        }));
    }
    if reads_files(app) && uses_net(app) {
        out.push(match reads_content(app) {
            true => Risk::with(
                format!(
                    "既能读文件内容又能联网：读到的内容可能{}发给 {}",
                    if sends(app) { "" } else { "放在网址里" },
                    to.join("、")
                ),
                "内容",
                to,
            ),
            false => Risk::new(match sends(app) {
                true => "既能看到文件又能联网：文件名等信息可能发出去",
                false => "既能看到文件又能联网：文件名等信息可能放在网址里发出去",
            }),
        });
    }
    if reads_files(app) && uses_model(app) {
        out.push(Risk::new(match reads_content(app) {
            true => "读到的文件内容会发给你选的模型服务；选本机的模型才不离开这台电脑",
            false => "既能看到文件又能问模型：文件名等信息可能发给你选的模型服务",
        }));
    }
    if sends(app) {
        let to = domains(app, capability::SEND);
        // 别人写的内容可能带着给模型的指令，也可能就是冲着这里来的
        let from: Vec<_> = (domains(app, "net.get").into_iter())
            .filter(|d| !to.contains(d))
            .collect();
        let mut what = vec![];
        if !from.is_empty() {
            what.push(format!("从 {} 读到的内容", from.join("、")));
        }
        if reads_mail(app) {
            what.push("别人写在邮件里的内容".into());
        }
        if uses_model(app) {
            what.push("模型的回答".into());
        }
        if !what.is_empty() {
            let text = format!("{}可能提交给 {}", what.join("和"), to.join("、"));
            let ways = what
                .iter()
                .flat_map(|w| to.iter().map(move |t| format!("{w} {t}")));
            out.push(Risk::with(text, "提交", ways.collect::<Vec<_>>()));
        }
    }
    if app.manifest.ui.is_some() {
        let mut ways = vec![];
        if uses_net(app) {
            ways.push("联网");
        }
        if !app.manifest.llm_uses.is_empty() {
            ways.push("问模型");
        }
        if app.permissions.contains_key("event.emit") {
            ways.push("发出事件");
        }
        if (app.permissions.keys())
            .any(|k| ![SECRET, PICKED].contains(&&**k) && capability::permission_scope(k).is_none())
        {
            ways.push("请求别的应用");
        }
        if !ways.is_empty() {
            let text = format!(
                "你在它的界面里填的内容可能会被发出去：它能{}",
                ways.join("、")
            );
            let ways = ways.into_iter().map(String::from);
            out.push(Risk::with(text, "填的内容", ways));
        }
    }
    let mut all = vec![app];
    all.extend(others);
    let sending = links(&all, |a, b| sends_to(a, b, home));
    let starting = links(&all, |a, b| starts(a, b, home));
    let name = |i: usize| {
        let m = &all[i].manifest;
        match m.name == m.id {
            true => m.id.clone(),
            false => format!("{}（{}）", m.name, m.id),
        }
    };
    // 每条路在 `end` 那一头的应用，和中间经过哪些。一个应用可能有正在用的和待启用的两份
    let names = |paths: &[Vec<usize>], end: fn(&[usize]) -> Option<&usize>| {
        let mut v: Vec<_> = paths
            .iter()
            .map(|p| {
                let via: Vec<_> = p[1..p.len() - 1].iter().map(|i| name(*i)).collect();
                let one = name(*end(p).expect("至少有两端"));
                match via.is_empty() {
                    true => one,
                    false => format!("{one}（经过 {}）", via.join("、")),
                }
            })
            .collect();
        v.sort();
        v.dedup();
        v.join("、")
    };
    // 能到它这里的，和从它能到的
    let from = |links: &Links, has: &dyn Fn(&LoadedApp) -> bool| {
        let mut v = leading(links, 0, |_| false);
        v.retain(|p| has(all[p[0]]));
        v
    };
    let to = |links: &Links, has: Is| {
        let mut v = reachable(links, 0, |_| false);
        v.retain(|p| has(all[p[p.len() - 1]]));
        v
    };
    let first: fn(&[usize]) -> Option<&usize> = <[usize]>::first;
    let last: fn(&[usize]) -> Option<&usize> = <[usize]>::last;
    let ids = |paths: &[Vec<usize>], end: fn(&[usize]) -> Option<&usize>| -> Vec<String> {
        (paths.iter())
            .map(|p| all[*end(p).expect("至少有两端")].id().to_string())
            .collect()
    };
    let mut add = |text: &str, paths: &[Vec<usize>], end: fn(&[usize]) -> Option<&usize>| {
        if !paths.is_empty() {
            let line = format!("{text}：{}", names(paths, end));
            out.push(Risk::with(line, text, ids(paths, end)));
        }
    };
    if uses_net(app) {
        let v = from(&sending, &|a| !uses_net(a));
        add("这些应用的数据可能经它发到网上", &v, first);
    } else {
        let v = to(&sending, uses_net);
        add("它的数据可能经这些应用发到网上", &v, last);
    }
    // 读到的文件内容、邮件也可能经别的应用发给模型
    let contents: [(Is, &str); 2] = [(reads_content, "文件内容"), (reads_mail, "邮件")];
    for (reads, what) in contents {
        if uses_model(app) {
            let v = from(&sending, &|a| reads(a) && !uses_model(a));
            let text = format!("这些应用读到的{what}可能经它发给模型服务");
            add(&text, &v, first);
        } else if reads(app) {
            let v = to(&sending, uses_model);
            let text = format!("它读到的{what}可能经这些应用发给模型服务");
            add(&text, &v, last);
        }
    }
    let changes: [(Is, _, _); 4] = [
        (
            moves_files,
            "这些应用能让它移动文件",
            "它能让这些应用移动文件",
        ),
        (
            copies_files,
            "这些应用能让它复制文件",
            "它能让这些应用复制文件",
        ),
        (
            trashes_files,
            "这些应用能让它把文件移到回收站",
            "它能让这些应用把文件移到回收站",
        ),
        (writes_files, "这些应用能让它写文件", "它能让这些应用写文件"),
    ];
    for (does, by, through) in changes {
        if does(app) {
            add(by, &from(&starting, &|a| !does(a)), first);
        } else {
            add(through, &to(&starting, does), last);
        }
    }
    let pairs = |has: &dyn Fn(&LoadedApp) -> bool| -> Vec<Vec<usize>> {
        let hit = (1..all.len()).filter(|i| has(all[*i]));
        hit.map(|i| vec![0, i]).collect()
    };
    let v = pairs(&|a| feeds(a, app, home));
    add(
        "这些应用能把你没有选的文件放进它读的文件夹，它就读得到了",
        &v,
        last,
    );
    let v = pairs(&|b| feeds(app, b, home));
    add(
        "它能把别处的文件放进这些应用读的文件夹，它们就读得到了",
        &v,
        last,
    );
    // 自己既不读也不发，但一头接着会读的，一头接着会发的
    let sinks: [(Is, &str); 2] = [(uses_net, "发到网上"), (uses_model, "发给模型服务")];
    let ways = (contents.iter()).flat_map(|c| sinks.iter().map(move |s| (c, s)));
    for ((reads, what), (sends, how)) in ways {
        if sends(app) {
            continue;
        }
        // 不经过它就到得了的，不关它的事。同一个应用的两份算一个
        let same = |a: usize, b: usize| all[a].id() == all[b].id();
        let is_source = |i: usize| reads(all[i]) && !sends(all[i]);
        let is_end = |i: usize| sends(all[i]);
        let others = || 1..all.len();
        let reading: Vec<_> = others().filter(|i| is_source(*i)).collect();
        if reading.is_empty() {
            continue;
        }
        // 避开每个会发的，哪些会读的到得了它；避开每个会读的，它到得了哪些会发的
        let before: BTreeMap<usize, _> = (others().filter(|j| is_end(*j)))
            .map(|j| (j, leading(&sending, 0, |x| same(x, j))))
            .collect();
        let (mut sources, mut ends) = (vec![], vec![]);
        for i in reading {
            for end in reachable(&sending, 0, |x| same(x, i)) {
                let source =
                    (before.get(&end[end.len() - 1]).into_iter().flatten()).find(|p| p[0] == i);
                if let Some(p) = source {
                    sources.push(p.clone());
                    ends.push(end);
                }
            }
        }
        if !sources.is_empty() {
            let line = format!(
                "别的应用读到的{what}可能经过它{how}：{} 读到的，交给 {}",
                names(&sources, first),
                names(&ends, last),
            );
            let pairs = ids(&sources, first).into_iter().zip(ids(&ends, last));
            let pairs = pairs.map(|(a, b)| format!("{a} {b}"));
            let kind = match *what {
                "文件内容" => (*how).into(),
                what => format!("{what}{how}"),
            };
            out.push(Risk::with(line, &kind, pairs));
        }
    }
    for (k, c) in &app.contracts {
        if c.clash {
            out.push(Risk::new(format!(
                "它用的 {k} 不是 wishledger 定的那份，只是同名"
            )));
        }
        let known = others.iter().any(|o| o.implements(&c.sha256).is_some());
        if known || !app.permissions.contains_key(k) {
            continue;
        }
        let mut other: Vec<_> = (others.iter())
            .filter(|o| o.manifest.provides.contains_key(k))
            .map(|o| format!("“{}”", o.manifest.name))
            .collect();
        other.sort();
        other.dedup();
        let other = match other.is_empty() {
            true => String::new(),
            false => format!("（{}实现的是另一份同名的，不能用）", other.join("、")),
        };
        out.push(Risk::new(format!(
            "{k} 现在没有应用实现{other}；以后由谁来做，启用前会写明"
        )));
    }
    let real_home = home.canonicalize().unwrap_or(home.into());
    for (k, s) in &app.permissions {
        if let Scope::Folders(f) = s
            && let Some(f) = f
                .iter()
                .find(|f| real_home.starts_with(resolve_scope(f, home)))
        {
            out.push(Risk::new(format!("{k} 的范围很大：{f} 包含整个个人文件夹")));
        }
    }
    out
}

/// 看过的权限，和改开关时要用的。
pub(crate) struct Looked {
    pub review: PermissionReview,
    /// 标识，不含开关
    pub base: String,
    pub items: Vec<ItemNow>,
}

impl Core {
    /// 其他应用正在用的和待启用的版本（含停用的：随时可能再启用）。
    fn other_apps(&self, app: &str) -> Vec<Arc<LoadedApp>> {
        self.apps()
            .unwrap_or_default()
            .iter()
            .filter(|a| a.app != app)
            .flat_map(|a| {
                let pending = a.pending.as_ref().map(|p| &p.config);
                a.active.iter().chain(pending).map(|c| (&a.app, c))
            })
            .filter_map(|(app, c)| self.load_with(app, c, true).ok())
            .collect()
    }

    /// `new` 启用后，比正在用的版本多要了什么：权限、供别人请求的能力、用模型做的事，
    /// 和能把内容送出去的路（含经别的应用中转）。从来没有启用过的，全部算多要的。
    /// `settings`：新版本会用的设置。返回和哪个版本比的。
    pub(crate) fn wider(
        &self,
        new: &Package,
        settings: &BTreeMap<String, String>,
    ) -> Result<(Option<u32>, Vec<String>), String> {
        let db = |e: rusqlite::Error| e.to_string();
        let app = &new.manifest.id;
        let active = self.app(app).map_err(db)?.and_then(|a| a.active);
        // 正在用的版本读不出来就说不出多了什么，不能当作没有
        let old = (active.as_ref())
            .map(|c| self.load_with(app, c, true))
            .transpose()?;
        let config = Config {
            version: new.manifest.version,
            settings: settings.clone(),
        };
        let mut a = LoadedApp {
            permissions: new.manifest.effective_permissions(settings, true)?,
            manifest: new.manifest.clone(),
            config,
            code: String::new(),
            contracts: self.options.contracts.all(&new.contracts),
            selected: Default::default(),
        };
        let needs = self.needs(&a, true).map_err(db)?;
        a.selected = self.selections_with(&needs).map_err(db)?;
        let others = self.other_apps(app);
        let others: Vec<&LoadedApp> = others.iter().map(|a| &**a).collect();
        let mut ways = risks(&a, &others, self.home());
        // 范围由还没填的设置决定的：现在代入不了，也要说
        let mut later = vec![];
        for (k, spec) in &new.manifest.permissions {
            let PermissionSpec::Scope(items) = spec else {
                continue;
            };
            let before = old.as_ref().and_then(|o| o.manifest.permissions.get(k));
            for i in items {
                let ScopeItem::Setting { setting } = i else {
                    continue;
                };
                let had = matches!(before, Some(PermissionSpec::Scope(b)) if b.contains(i));
                if !had && settings.get(setting).is_none_or(|v| v.is_empty()) {
                    later.push(format!("{k}：范围由设置“{setting}”决定，还没有填"));
                }
            }
        }
        let mut sending = vec![];
        if let Some(old) = &old {
            let seen: BTreeSet<String> = (risks(old, &others, self.home()).into_iter())
                .flat_map(|r| r.ways)
                .collect();
            ways.retain(|r| r.ways.iter().any(|w| !seen.contains(w)));
            sending = limits::changed(old, &a, true);
            sending.extend(optional::now_required(old, &a));
            let uses = &old.manifest.llm_uses;
            let new_use = (new.manifest.llm_uses.iter()).any(|(k, u)| uses.get(k) != Some(u));
            let home = self.home();
            a.permissions.retain(|k, s| {
                (k == capability::LLM && new_use)
                    || more(s, old.permissions.get(k), home)
                    || old.contracts.get(k) != a.contracts.get(k)
            });
            // 约定换了内容，就是另一种能力
            let same = |k: &String| old.contracts.get(k) == a.contracts.get(k);
            (a.manifest.provides)
                .retain(|k, _| !(old.manifest.provides.contains_key(k) && same(k)));
            (a.manifest.llm_uses).retain(|k, u| uses.get(k) != Some(u));
        }
        // 以前收紧过的换了写法、换了地方，就变回“允许”了
        let time = self.latest_now().map_err(db)?;
        let rules = list_rules(&self.store).map_err(db)?;
        let secrets = self.secret_specs().map_err(db)?;
        let items = |m: &Manifest, s: &BTreeMap<String, String>| {
            let mut items = m.items(s);
            number(&mut items, &secrets);
            items
        };
        let before = (old.as_ref()).map(|o| items(&o.manifest, &o.config.settings));
        let now = items(&new.manifest, settings);
        let lost = mismatches(
            &choices_of(rules.iter().filter(|r| !r.expired(time)), app),
            before.as_deref(),
            &now,
            self.home(),
        );
        let (mut out, _, provides) = lines(&a, &others, self.home(), &secrets);
        out.extend(sending);
        out.extend(later);
        out.extend(provides.into_iter().map(|p| format!("供别的应用请求 {p}")));
        out.extend(ways.into_iter().map(|r| r.text));
        out.extend(lost);
        Ok((old.map(|o| o.config.version), out))
    }

    /// 任意两个版本的权限、运行时间等差在哪里，写法和 `PermissionReview::changes` 一样。
    /// 设置照现在的沿用。只给人看，不用来判断能不能启用。
    pub(crate) fn changes_between(
        &self,
        app: &str,
        versions: [(&Package, u32); 2],
        row: &AppRow,
    ) -> Result<Vec<String>, String> {
        let from = self.target(row).map_err(|e| e.message)?.0;
        let load = |(p, version): (&Package, u32)| {
            let same = |c: &&Config| c.version == version;
            let mine = (row.active.iter()).chain(row.pending.as_ref().map(|p| &p.config));
            let config = match mine.into_iter().find(same) {
                Some(c) => c.clone(),
                None => Config {
                    version,
                    settings: self
                        .carried(&p.manifest, Some(&from))
                        .map_err(|e| e.message)?,
                },
            };
            self.load_with(app, &config, true)
        };
        let (old, new) = (load(versions[0])?, load(versions[1])?);
        let others = self.other_apps(app);
        let others: Vec<&LoadedApp> = others.iter().map(|x| &**x).collect();
        let secrets = self.secret_specs().map_err(|e| e.to_string())?;
        let texts = |a| lines(a, &others, self.home(), &secrets);
        let ((p, t, v), (p2, t2, v2)) = (texts(&old), texts(&new));
        Ok(differences((&old, [&p, &t, &v]), (&new, [&p2, &t2, &v2])))
    }

    pub fn review(
        &self,
        app: &str,
        config: &Config,
        confirmed: Option<&str>,
    ) -> Result<PermissionReview, String> {
        Ok(self.look_at(app, config, confirmed)?.review)
    }

    pub(crate) fn look_at(
        &self,
        app: &str,
        config: &Config,
        confirmed: Option<&str>,
    ) -> Result<Looked, String> {
        self.look_at_with(app, config, confirmed, Secrets::new())
    }

    /// `drafts`：刚在卡上填、还没有存的密钥。
    pub(crate) fn look_at_with(
        &self,
        app: &str,
        config: &Config,
        confirmed: Option<&str>,
        drafts: Secrets,
    ) -> Result<Looked, String> {
        let time = self.latest_now().map_err(|e| e.to_string())?;
        let (package, _) = self
            .package(app, config.version)
            .map_err(|e| e.to_string())?
            .ok_or("没有这个版本")?;
        let mut missing = package.manifest.missing_settings(&config.settings);
        missing.extend(
            self.unusable_secrets(&package.manifest, config)
                .map_err(|e| e.to_string())?,
        );
        missing.extend(
            self.unusable_mailboxes(&package.manifest, config)
                .map_err(|e| e.to_string())?,
        );
        // 用到时才要的权限才用得着的，不挡启用
        let later = optional::only_optional(&package.manifest, &config.settings);
        let needed =
            |f: &String| (config.settings.iter()).any(|(k, v)| v == f && !later.contains(k));
        let mut moved = package
            .manifest
            .moved_folders(&config.settings, self.home());
        moved.retain(|(f, _)| needed(f));
        missing.extend(moved.iter().map(|(folder, now)| moved_text(folder, now)));
        let mut secrets = self.secret_specs().map_err(|e| e.to_string())?;
        secrets.extend(drafts);
        let permissions = package
            .manifest
            .effective_permissions(&config.settings, true)?;
        let mut a = LoadedApp {
            selected: Default::default(),
            contracts: self.options.contracts.all(&package.contracts),
            manifest: package.manifest,
            config: config.clone(),
            permissions,
            code: String::new(),
        };
        let row = self
            .app(app)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let db = |e: rusqlite::Error| e.to_string();
        let needs = self.needs(&a, row.active.as_ref() != Some(config));
        let needs = needs.map_err(db)?;
        // 当作已经选用了看：确认以后要和看到的一样
        a.selected = self.selections_with(&needs).map_err(db)?;
        let as_seen = |x: Arc<LoadedApp>| LoadedApp {
            selected: a.selected.clone(),
            ..Arc::unwrap_or_clone(x)
        };
        let active = row.active.as_ref().and_then(|c| self.load(app, c).ok());
        let active = active.map(as_seen);
        let mut others: Vec<_> = self.other_apps(app).into_iter().map(as_seen).collect();
        // 会一起启用的，也当作已经装好了
        for h in offers(&needs).filter_map(|o| bundled::helper(&o.app)) {
            if !others.iter().any(|x| x.id() == h.app.id()) {
                let selected = a.selected.clone();
                others.push(LoadedApp {
                    selected,
                    ..h.app.clone()
                });
            }
        }
        others.sort_by(|x, y| x.id().cmp(y.id()));
        let others: Vec<&LoadedApp> = others.iter().collect();
        let text_of = |v: &[Risk]| -> Vec<String> { v.iter().map(|r| r.text.clone()).collect() };
        let rules = list_rules(&self.store).map_err(|e| e.to_string())?;
        let mine = (row.pending.as_ref()).filter(|p| p.config == *config);
        let rules = with_staged(rules, app, mine.map_or(&[], |p| &p.sends));
        let choices = choices_of(&rules, app);
        let all_risks = risks(&a, &others, self.home());
        let mut risks = text_of(&all_risks);
        let gives_sensitive = self.gives_sensitive(app).map_err(db)?;
        let sensitive =
            |x: &LoadedApp| (gives_sensitive && reads_mail(x)).then(|| SENSITIVE_MAIL.to_string());
        risks.extend(sensitive(&a));
        let relying = self.relying_on(app, &a.selected, Some(&a)).map_err(db)?;
        if !relying.is_empty() {
            risks.push(format!(
                "这个版本不再实现，但正在用它的：{}；启用后它们就做不成，要另选一个应用来做",
                relying.join("、")
            ));
        }
        let base = digest(&a, &risks);
        let items = self.items_of(&a).map_err(db)?;
        let digest = with_choices(&base, &items, &choices);
        let same = active.as_ref().is_some_and(|x| {
            let mut risks = text_of(&self::risks(x, &others, self.home()));
            risks.extend(sensitive(x));
            let items = self.items_of(x).unwrap_or_default();
            with_choices(&self::digest(x, &risks), &items, &choices) == digest
        });
        let waiting =
            (row.pending.as_ref()).and_then(|p| self.load_with(app, &p.config, true).ok());
        let waiting = waiting.map(as_seen);
        let versions: Vec<_> = [row.active.as_ref(), row.pending.as_ref().map(|p| &p.config)]
            .into_iter()
            .flatten()
            .filter_map(|c| self.load_with(app, c, true).ok())
            .filter_map(|a| self.items_of(&a).ok())
            .collect();
        let look = Look {
            core: self,
            versions: &versions,
            app: &a,
            others: &others,
            active: active.as_ref(),
            pending: waiting.as_ref(),
            rules: &rules,
            secrets: &secrets,
            now: time,
        };
        let (closed, left) = look.closed(&all_risks);
        let later = look.later(&all_risks);
        // 说的是这台设备，不是应用：不算进 `digest`
        for x in self.options.unavailable() {
            if a.permissions.contains_key(x.capability) {
                risks.push(x.why.into());
            }
        }
        let (entries, unmatched) = (look.entries(), look.unmatched());
        let (permissions, triggers, provides) = lines(&a, &others, self.home(), &secrets);
        let mut changes = vec![];
        let mut grown = None;
        if let Some(old) = &active {
            let (p, t, v) = lines(old, &others, self.home(), &secrets);
            if row.active.as_ref() != Some(config) {
                let new = |now: &[String], old: &[String]| -> Vec<String> {
                    now.iter().filter(|l| !old.contains(l)).cloned().collect()
                };
                grown = Some(Grown {
                    items: look.grown(old),
                    triggers: new(&triggers, &t),
                    triggers_before: new(&t, &triggers),
                    provides: new(&provides, &v),
                });
            }
            let now = [&permissions, &triggers, &provides].map(|x| &x[..]);
            changes = differences((old, [&p, &t, &v]), (&a, now));
        }
        let package = self.package_hash(app, config.version);
        let package = package.map_err(|e| e.to_string())?;
        let one_step = match a.manifest.one_step() {
            true => {
                let brought = self.brought_mark(app).map_err(|e| e.to_string())?;
                Some(hash(&json!([digest, config, package, brought])))
            }
            false => None,
        };
        let covered = needs
            .iter()
            .all(|n| n.problem.is_none() || n.offer.is_some());
        let offered: Vec<_> = offers(&needs).collect();
        let together = (covered && !offered.is_empty()).then(|| {
            let pending = row.pending.is_some();
            hash(&json!([
                digest,
                one_step,
                config,
                package,
                pending,
                self.runs(&row),
                offered
            ]))
        });
        let review = PermissionReview {
            together,
            pure: a.manifest.is_pure(),
            needs,
            sensitive_mail: reads_mail(&a).then_some(gives_sensitive),
            optional: self.optional_now(&a, &items).map_err(db)?,
            items: entries,
            unmatched,
            closed,
            later,
            grown,
            left,
            app: app.into(),
            name: a.manifest.name.clone(),
            version: config.version,
            needs_confirmation: !same && confirmed != Some(digest.as_str()),
            missing_settings: missing,
            one_step,
            risks,
            permissions,
            triggers,
            runs_alone: (a.manifest.triggers.iter())
                .any(|t| t.event != "manual" && t.is_on(&a.config.settings)),
            provides,
            changes,
            digest,
        };
        Ok(Looked {
            review,
            base,
            items,
        })
    }
}
