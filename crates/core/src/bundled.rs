//! wishledger 附带的应用：编译在程序里，用户点了才装。

use std::sync::OnceLock;

use serde_json::json;

use crate::{
    capability::to_value,
    contract_file::Catalog,
    core::LoadedApp,
    manifest::{Config, Package},
    review::hash,
};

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
