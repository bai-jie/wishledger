//! 确认权限时给用户看的内容，以及外带数据的风险提示。

use std::{collections::BTreeMap, path::Path};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    builtin::fs::resolve_scope,
    capability,
    core::{Core, LoadedApp},
    manifest::{Config, IfMissed, SECRET, Scope, Trigger},
    secrets::SecretSpec,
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
    /// 什么时候运行
    pub triggers: Vec<String>,
    /// 实现哪些能力供其他应用请求
    pub provides: Vec<String>,
    /// 和正在用的版本相比的变化
    pub changes: Vec<String>,
    pub risks: Vec<String>,
    pub digest: String,
    /// false：和正在用的版本相同，或已经确认过
    pub needs_confirmation: bool,
}

type Secrets = BTreeMap<String, SecretSpec>;

fn scope_text(s: &Scope, home: &Path, secrets: &Secrets) -> String {
    match s {
        Scope::On => String::new(),
        // 实际位置可能因为 `~` 或符号链接而不是字面上那样
        Scope::Folders(v) => {
            let v: Vec<_> = v
                .iter()
                .map(|f| {
                    let real = resolve_scope(f, home).display().to_string();
                    if real == *f {
                        real
                    } else {
                        format!("{f}（即 {real}）")
                    }
                })
                .collect();
            format!("：{}", v.join("、"))
        }
        Scope::Domains(v) | Scope::Events(v) => format!("：{}", v.join("、")),
        Scope::Secrets(v) => {
            let v: Vec<_> = v
                .iter()
                .map(|id| match secrets.get(id) {
                    Some(s) => format!("{}（{id}），只能发给 {}", s.title, s.send_to),
                    None => format!("{id}（密钥库里没有）"),
                })
                .collect();
            format!("：{}", v.join("、"))
        }
    }
}

pub(crate) fn trigger_text(t: &Trigger) -> String {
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

fn lines(a: &LoadedApp, home: &Path, secrets: &Secrets) -> (Vec<String>, Vec<String>, Vec<String>) {
    let permissions = a
        .permissions
        .iter()
        .map(|(k, s)| {
            let what = match capability::CAPABILITIES.iter().find(|c| c.permission == k) {
                Some(_) if k == "state" => "读写本应用自己的数据",
                None if k == SECRET => "使用密钥，但看不到密钥本身",
                Some(c) => c.description,
                None => "请求其他应用实现的能力",
            };
            // 用途也列出来：看得出为什么要用模型
            let uses: Vec<_> = a.manifest.llm_uses.values().map(|u| &*u.title).collect();
            match k == capability::LLM {
                true => format!(
                    "{k}（问模型，内容会发给你选的模型服务）：{}",
                    uses.join("、")
                ),
                false if k == capability::FILE_CONTENT => format!(
                    "{k}（读文本文件的内容，含子文件夹里的；隐藏文件和私钥读不到）{}",
                    scope_text(s, home, secrets)
                ),
                false => format!("{k}（{what}）{}", scope_text(s, home, secrets)),
            }
        })
        .collect();
    let provides = a
        .manifest
        .provides
        .iter()
        .map(|(k, p)| format!("{k}：{}", p.description))
        .collect();
    (
        permissions,
        a.manifest.triggers.iter().map(trigger_text).collect(),
        provides,
    )
}

/// 风险也算在内：装了别的应用之后有了新的风险，要重新确认。
fn digest(a: &LoadedApp, risks: &[String]) -> String {
    let mut v = json!({
        "app": a.id(),
        "permissions": a.permissions,
        "triggers": a.manifest.triggers,
        "provides": a.manifest.provides,
        "risks": risks,
    });
    if !a.manifest.llm_uses.is_empty() {
        v["llm_uses"] = json!(a.manifest.llm_uses);
    }
    Sha256::digest(v.to_string().as_bytes())
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn reads_files(a: &LoadedApp) -> bool {
    a.permissions.keys().any(|k| k.starts_with("fs."))
}

fn reads_content(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::FILE_CONTENT)
}

fn uses_model(a: &LoadedApp) -> bool {
    a.permissions.contains_key(capability::LLM)
}

fn uses_net(a: &LoadedApp) -> bool {
    a.permissions.keys().any(|k| k.starts_with("net."))
}

fn moves_files(a: &LoadedApp) -> bool {
    a.permissions.contains_key("fs.move")
}

/// a 能请求 b 实现的能力。
fn requests(a: &LoadedApp, b: &LoadedApp) -> bool {
    a.permissions
        .keys()
        .any(|k| b.manifest.provides.contains_key(k))
}

/// a 能让 b 运行，并决定交给它什么内容：请求 b，或发出 b 订阅的事件。
fn starts(a: &LoadedApp, b: &LoadedApp) -> bool {
    a.id() != b.id()
        && (requests(a, b)
            || matches!(a.permissions.get("event.emit"), Some(Scope::Events(e))
                if b.manifest.triggers.iter().any(|t| e.contains(&t.event))))
}

/// a 能把数据交给 b。请求是双向的：参数交给对方，回复交回来。
fn sends_to(a: &LoadedApp, b: &LoadedApp) -> bool {
    a.id() != b.id() && (starts(a, b) || requests(b, a))
}

/// 从 `from` 出发按 `next` 能到的应用（下标），不含自己。
fn reachable(
    apps: &[&LoadedApp],
    from: usize,
    next: fn(&LoadedApp, &LoadedApp) -> bool,
) -> Vec<usize> {
    let mut seen = vec![from];
    let mut i = 0;
    while i < seen.len() {
        for (j, b) in apps.iter().enumerate() {
            if !seen.contains(&j) && next(apps[seen[i]], b) {
                seen.push(j);
            }
        }
        i += 1;
    }
    seen.remove(0);
    seen
}

fn risks(app: &LoadedApp, others: &[&LoadedApp], home: &Path) -> Vec<String> {
    let mut out = vec![];
    if reads_files(app) && uses_net(app) {
        let to = match app.permissions.get("net.get") {
            Some(Scope::Domains(d)) => d.join("、"),
            _ => String::new(),
        };
        out.push(match reads_content(app) {
            true => format!("既能读文件内容又能联网：读到的内容可能放在网址里发给 {to}"),
            false => "既能看到文件又能联网：文件名等信息可能放在网址里发出去".into(),
        });
    }
    if reads_files(app) && uses_model(app) {
        out.push(match reads_content(app) {
            true => "读到的文件内容会发给你选的模型服务；选本机的模型才不离开这台电脑".into(),
            false => "既能看到文件又能问模型：文件名等信息可能发给你选的模型服务".into(),
        });
    }
    let mut all = vec![app];
    all.extend(others);
    // 一个应用可能有正在用的和待启用的两份
    let mut add = |text: &str, found: Vec<usize>| {
        let mut names: Vec<_> = found
            .into_iter()
            .map(|i| &all[i].manifest)
            .filter(|m| m.id != app.id())
            .map(|m| match m.name == m.id {
                true => m.id.clone(),
                false => format!("{}（{}）", m.name, m.id),
            })
            .collect();
        names.sort();
        names.dedup();
        if !names.is_empty() {
            out.push(format!("{text}：{}", names.join("、")));
        }
    };
    let from = |next, has: fn(&LoadedApp) -> bool| {
        (1..all.len())
            .filter(|&i| !has(all[i]) && reachable(&all, i, next).contains(&0))
            .collect::<Vec<_>>()
    };
    let to = |next, has: fn(&LoadedApp) -> bool| {
        let mut v = reachable(&all, 0, next);
        v.retain(|&i| has(all[i]));
        v
    };
    if uses_net(app) {
        add("这些应用的数据可能经它发到网上", from(sends_to, uses_net));
    } else {
        add("它的数据可能经这些应用发到网上", to(sends_to, uses_net));
    }
    // 读到的文件内容也可能经别的应用发给模型
    if uses_model(app) {
        let mut v = from(sends_to, uses_model);
        v.retain(|&i| reads_content(all[i]));
        add("这些应用读到的文件内容可能经它发给模型服务", v);
    } else if reads_content(app) {
        add(
            "它读到的文件内容可能经这些应用发给模型服务",
            to(sends_to, uses_model),
        );
    }
    if moves_files(app) {
        add("这些应用能让它移动文件", from(starts, moves_files));
    } else {
        add("它能让这些应用移动文件", to(starts, moves_files));
    }
    for k in app.permissions.keys().filter(|k| *k != SECRET) {
        let known = capability::permission_scope(k).is_some()
            || others.iter().any(|o| o.manifest.provides.contains_key(k));
        if !known {
            out.push(format!(
                "{k} 现在没有应用实现；以后由谁实现，数据就会交给谁"
            ));
        }
    }
    for (k, s) in &app.permissions {
        if let Scope::Folders(f) = s
            && let Some(f) = f
                .iter()
                .find(|f| home.starts_with(crate::manifest::expand_home(f, home)))
        {
            out.push(format!("{k} 的范围很大：{f} 包含整个个人文件夹"));
        }
    }
    out
}

impl Core {
    /// 其他应用正在用的和待启用的版本（含停用的：随时可能再启用）。
    fn other_apps(&self, app: &str) -> Vec<std::sync::Arc<LoadedApp>> {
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

    pub fn review(
        &self,
        app: &str,
        config: &Config,
        confirmed: Option<&str>,
    ) -> Result<PermissionReview, String> {
        let (package, _) = self
            .package(app, config.version)
            .map_err(|e| e.to_string())?
            .ok_or("没有这个版本")?;
        let mut missing = package.manifest.missing_settings(&config.settings);
        missing.extend(
            self.unusable_secrets(&package.manifest, config)
                .map_err(|e| e.to_string())?,
        );
        let secrets = self.secret_specs().map_err(|e| e.to_string())?;
        let permissions = package
            .manifest
            .effective_permissions(&config.settings, true)?;
        let a = LoadedApp {
            manifest: package.manifest,
            config: config.clone(),
            permissions,
            code: String::new(),
        };
        let row = self
            .app(app)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let active = row.active.as_ref().and_then(|c| self.load(app, c).ok());
        let others = self.other_apps(app);
        let others: Vec<&LoadedApp> = others.iter().map(|a| &**a).collect();
        let risks_of = |a: &LoadedApp| risks(a, &others, self.home());
        let risks = risks_of(&a);
        let digest = digest(&a, &risks);
        let same = active
            .as_ref()
            .is_some_and(|x| self::digest(x, &risks_of(x)) == digest);
        let (permissions, triggers, provides) = lines(&a, self.home(), &secrets);
        let mut changes = vec![];
        if let Some(old) = &active {
            let (p, t, v) = lines(old, self.home(), &secrets);
            for (new, old) in [(&permissions, &p), (&triggers, &t), (&provides, &v)] {
                changes.extend(
                    new.iter()
                        .filter(|l| !old.contains(l))
                        .map(|l| format!("新增 {l}")),
                );
                changes.extend(
                    old.iter()
                        .filter(|l| !new.contains(l))
                        .map(|l| format!("去掉 {l}")),
                );
            }
            if changes.is_empty() && !same {
                changes.push("实现的能力的请求或回复格式有变化".into());
            }
        }
        Ok(PermissionReview {
            app: app.into(),
            name: a.manifest.name.clone(),
            version: config.version,
            needs_confirmation: !same && confirmed != Some(digest.as_str()),
            missing_settings: missing,
            risks,
            permissions,
            triggers,
            provides,
            changes,
            digest,
        })
    }
}
