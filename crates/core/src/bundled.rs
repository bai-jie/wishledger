//! wishledger 附带的应用：编译在程序里，用户点了才装。

use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    app_file::asked_for,
    capability::to_value,
    contract_file::Catalog,
    core::LoadedApp,
    manifest::{Config, Package},
    review::{hash, trigger_texts, ui_texts},
    ui::look::{Color, Icon},
};

/// “现成的应用”里分成几类，类和应用都按这里的先后列。最后一类是给别的应用用的。
const SHELVES: &[(&str, &[&str])] = &[
    (
        "日常",
        &["todo", "expense", "habits", "focus", "quick-notes", "board"],
    ),
    (
        "文件和电脑",
        &[
            "tidy-downloads",
            "folder-backup",
            "same-files",
            "this-machine",
        ],
    ),
    (
        "网页和文档",
        &["page-watch", "page-digest", "notes-digest", "word-digest"],
    ),
    ("设备之间", &["port-forward"]),
    ("聊天和游戏", &["chat", "breakout"]),
    ("发消息", &["to-discord", "to-feishu"]),
    (
        "给别的应用用的",
        &["docx-reader", "xlsx-reader", "pdf-reader"],
    ),
];
/// 不展开就看得到的。
const USUAL: &[&str] = &["todo", "expense", "tidy-downloads", "habits"];

/// 网页里列的一个。
#[derive(Serialize)]
pub(crate) struct Sample {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    icon: Icon,
    color: Color,
    shelf: &'static str,
    /// 常用的，不展开就看得到
    usual: bool,
    /// 只给别的应用用，自己打开没有东西看
    helper: bool,
}

pub(crate) fn samples() -> &'static [Sample] {
    static ALL: OnceLock<Vec<Sample>> = OnceLock::new();
    ALL.get_or_init(|| {
        (SHELVES.iter())
            .flat_map(|(shelf, apps)| apps.iter().map(move |app| (shelf, app)))
            .filter_map(|(shelf, app)| {
                let m = &found(app)?.manifest;
                let (icon, color) = m.look();
                Some(Sample {
                    id: &m.id,
                    name: &m.name,
                    description: &m.description,
                    icon,
                    color,
                    shelf,
                    usual: USUAL.contains(app),
                    helper: m.is_pure(),
                })
            })
            .collect()
    })
}

pub(crate) fn found(app: &str) -> Option<&'static Package> {
    packages().iter().find(|p| p.manifest.id == app)
}

/// 附带的一个应用，装之前看它是什么、要什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BundledInfo {
    pub app: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub icon: Icon,
    pub color: Color,
    /// 清单里申请的，一项一行
    pub permissions: Vec<String>,
    pub triggers: Vec<String>,
    /// 启用前必须填的设置
    pub settings: Vec<String>,
    /// 只给别的应用用，自己打开没有东西看
    pub helper: bool,
}

pub(crate) fn info(app: &str) -> Option<BundledInfo> {
    let p = found(app)?;
    let m = &p.manifest;
    let (icon, color) = m.look();
    let mut triggers = trigger_texts(m, None);
    triggers.extend(ui_texts(m));
    // 有权限的由用户自己选，不会一起启用
    let by = |key: &str| {
        let mut all = packages().iter().filter(|x| x.manifest.is_pure());
        all.find(|x| x.manifest.provides.contains_key(key))
    };
    Some(BundledInfo {
        app: m.id.clone(),
        version: m.version,
        name: m.name.clone(),
        description: m.description.clone(),
        icon,
        color,
        permissions: asked_for(p, true, |key, c| match by(key) {
            Some(x) => format!("{}，由“{}”来做，和它一起启用", c.title, x.manifest.name),
            None => c.title.clone(),
        }),
        triggers,
        settings: (m.settings.values())
            .filter(|s| s.required)
            .map(|s| s.title.clone())
            .collect(),
        helper: m.is_pure(),
    })
}

pub(crate) fn packages() -> &'static [Package] {
    static ALL: OnceLock<Vec<Package>> = OnceLock::new();
    ALL.get_or_init(|| read(cfg!(target_os = "android")))
}

/// 安卓的下载文件夹叫 Download，不叫 Downloads。
pub(crate) fn read(phone: bool) -> Vec<Package> {
    macro_rules! app {
        ($name:literal) => {
            (
                include_str!(concat!("../../../apps/", $name, "/manifest.json")),
                include_str!(concat!("../../../apps/", $name, "/main.ts")),
                include_str!(concat!("../../../apps/", $name, "/examples.json")),
            )
        };
    }
    [
        app!("tidy-downloads"),
        app!("chat"),
        app!("folder-backup"),
        app!("same-files"),
        app!("this-machine"),
        app!("page-watch"),
        app!("page-digest"),
        app!("expense"),
        app!("todo"),
        app!("habits"),
        app!("focus"),
        app!("board"),
        app!("breakout"),
        app!("docx-reader"),
        app!("xlsx-reader"),
        app!("pdf-reader"),
        app!("quick-notes"),
        app!("notes-digest"),
        app!("word-digest"),
        app!("port-forward"),
        app!("to-discord"),
        app!("to-feishu"),
    ]
    .into_iter()
    .filter_map(|(manifest, source, examples)| package(phone, manifest, source, examples))
    .collect()
}

pub(crate) fn package(
    phone: bool,
    manifest: &str,
    source: &str,
    examples: &str,
) -> Option<Package> {
    let here = |s: &str| match phone {
        true => s.replace("/Downloads", "/Download"),
        false => s.into(),
    };
    let mut p = Package {
        manifest: serde_json::from_str(&here(manifest)).ok()?,
        sources: [("main".to_string(), source.to_string())].into(),
        examples: serde_json::from_str(&here(examples)).ok()?,
        contracts: Default::default(),
    };
    p.fill(Catalog::bundled());
    Some(p)
}

/// 只算数据、供别的应用请求的那些：可以建议用户和用到它的应用一起启用。
pub(crate) struct Helper {
    pub package: &'static Package,
    /// 没有代码
    pub app: LoadedApp,
    /// 标识这份应用包
    pub hash: String,
}

pub(crate) fn helpers() -> &'static [Helper] {
    static ALL: OnceLock<Vec<Helper>> = OnceLock::new();
    ALL.get_or_init(|| {
        (packages().iter())
            .filter(|p| p.manifest.is_pure())
            .map(|package| Helper {
                package,
                app: LoadedApp {
                    manifest: package.manifest.clone(),
                    config: Config {
                        version: package.manifest.version,
                        settings: Default::default(),
                    },
                    permissions: Default::default(),
                    code: String::new(),
                    contracts: Catalog::bundled().all(&package.contracts),
                    selected: Default::default(),
                },
                hash: hash(&json!(to_value(package))),
            })
            .collect()
    })
}

pub(crate) fn helper(app: &str) -> Option<&'static Helper> {
    helpers().iter().find(|h| h.app.id() == app)
}
