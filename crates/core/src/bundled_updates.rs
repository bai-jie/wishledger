//! 附带的应用有没有新版：正在用的是附带的某一版，而程序里带的比它新，就说一声。
//! 用户点了“更新”才装成待启用的版本，之后和别的更新一样，看过、同意才换；这里从不自己换。
//!
//! 认的是内容的校验和，不看 ID：别人分享的、自己写的，ID 相同也不算附带的。认不出就不说。

use std::sync::OnceLock;

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    builtin::changes::sha256,
    bundled,
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult, InstallResult},
    core::{AppRow, Core, package_in},
    ledger::DbResult,
    manifest::Package,
};

/// 附带的应用发布过的每一版。加新版的办法写在文件开头，有测试核对。
const LIST: &str = include_str!("bundled_versions.txt");
/// 许愿改了很多次的，最多往回找这么多版。
const MOST_CHANGES: usize = 200;

/// 附带的应用比正在用的新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BundledUpdate {
    /// 装上后的版本号；它自己写的号用过了就往后排
    pub version: u32,
    /// 正在用的是用户让模型改过的，换成附带的，改过的地方就没有了（能换回）
    pub changed: bool,
    /// 要不要在首页说：改过的、说过“不再提醒”的、换上又换回来的都不说
    pub remind: bool,
}

struct Known {
    app: &'static str,
    version: u32,
    /// 安卓上文件夹的名字不同，内容也就不同
    digests: Vec<&'static str>,
}

fn known() -> &'static [Known] {
    static ALL: OnceLock<Vec<Known>> = OnceLock::new();
    ALL.get_or_init(|| {
        (LIST.lines())
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let mut parts = l.split_whitespace();
                Some(Known {
                    app: parts.next()?,
                    version: parts.next()?.parse().ok()?,
                    digests: parts.collect(),
                })
            })
            .collect()
    })
}

/// 内容的校验和。不算版本号：装的时候可能要往后排。
fn digest(p: &Package) -> String {
    let mut v = to_value(p);
    if let Some(m) = v["manifest"].as_object_mut() {
        m.shift_remove("version");
    }
    sha256(v.to_string().as_bytes())
}

/// 是附带的第几个（越往后越新）；不是附带的就没有。
fn place(p: &Package) -> Option<usize> {
    let d = digest(p);
    known()
        .iter()
        .rposition(|k| k.app == p.manifest.id && k.digests.contains(&&*d))
}

/// 找到的新版：装什么、怎么说。
struct Found {
    package: Package,
    update: BundledUpdate,
    digest: String,
}

impl Core {
    pub(crate) fn bundled_update(&self, a: &AppRow) -> DbResult<Option<BundledUpdate>> {
        Ok(self.newer_bundled(a)?.map(|f| f.update))
    }

    fn newer_bundled(&self, a: &AppRow) -> DbResult<Option<Found>> {
        // 有待启用的，先把它处理完
        let (Some(active), None) = (&a.active, &a.pending) else {
            return Ok(None);
        };
        let ours = (bundled::packages().iter()).find(|p| p.manifest.id == a.app);
        let Some((ours, newest)) = ours.and_then(|p| Some((p, place(p)?))) else {
            return Ok(None);
        };
        self.store.tx(|tx| {
            let Some((from, changed)) = came_from(tx, &a.app, active.version)? else {
                return Ok(None);
            };
            if from >= newest {
                return Ok(None);
            }
            let digest = digest(ours);
            let mut package = ours.clone();
            let mut used = false;
            let all: Vec<u32> = tx
                .prepare("SELECT version FROM versions WHERE app = ?1 ORDER BY version DESC")?
                .query_map([&a.app], |r| r.get(0))?
                .collect::<DbResult<_>>()?;
            // 装过一样的就用那一版
            let mut same = None;
            for v in &all {
                if (package_in(tx, &a.app, *v)?).is_some_and(|(p, _)| self::digest(&p) == digest) {
                    same = Some(*v);
                    break;
                }
            }
            package.manifest.version = match (same, all.first()) {
                (Some(v), _) => {
                    used = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM used_versions WHERE app = ?1 AND version = ?2)",
                        params![a.app, v],
                        |r| r.get(0),
                    )?;
                    v
                }
                (None, Some(last)) => ours.manifest.version.max(last.saturating_add(1)),
                (None, None) => ours.manifest.version,
            };
            let muted: Option<String> = tx
                .query_row(
                    "SELECT digest FROM muted_updates WHERE app = ?1",
                    [&a.app],
                    |r| r.get(0),
                )
                .optional()?;
            let update = BundledUpdate {
                version: package.manifest.version,
                changed,
                remind: !changed && !used && muted.as_ref() != Some(&digest),
            };
            Ok(Some(Found {
                package,
                update,
                digest,
            }))
        })
    }

    fn found(&self, app: &str) -> CommandResult<Found> {
        let a = self.known(app)?;
        self.newer_bundled(&a)?.ok_or_else(|| {
            CommandError::new(
                CommandErrorCode::NotReady,
                "没有要更新的：附带的不比正在用的新，或已经有一个待启用的版本",
            )
        })
    }

    /// 装成待启用的版本，正在用的不变。
    pub(crate) fn update_bundled(&self, app: &str) -> CommandResult<InstallResult> {
        let found = self.found(app)?;
        self.install(found.package)
    }

    /// 附带的这一版不在首页说了；以后再有新的还说。
    pub(crate) fn mute_bundled(&self, app: &str) -> CommandResult<()> {
        let found = self.found(app)?;
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO muted_updates(app, digest) VALUES(?1, ?2)",
                [app, &found.digest],
            )
        })?;
        Ok(())
    }
}

/// 这一版是附带的第几个，中间有没有让模型改过。只认每一步都有许愿记着的：
/// 其中有一版是别处来的，就不算附带的。
fn came_from(tx: &Transaction, app: &str, version: u32) -> DbResult<Option<(usize, bool)>> {
    let mut at = version;
    for n in 0..MOST_CHANGES {
        let Some((p, _)) = package_in(tx, app, at)? else {
            return Ok(None);
        };
        if let Some(i) = place(&p) {
            return Ok(Some((i, n > 0)));
        }
        let base: Option<Option<u32>> = tx
            .query_row(
                "SELECT json_extract(body, '$.base.version') FROM wishes
                 WHERE json_extract(body, '$.result.app') = ?1
                   AND json_extract(body, '$.result.version') = ?2
                   AND json_extract(body, '$.base.app') = ?1
                   AND json_extract(body, '$.uninstalled') IS NULL",
                params![app, at],
                |r| r.get(0),
            )
            .optional()?;
        match base.flatten() {
            Some(b) if b < at => at = b,
            _ => return Ok(None),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// 改了附带的应用，要加版本号，再在 `bundled_versions.txt` 末尾加一行：
    /// 不然装着旧版的人不知道有新版。
    #[test]
    fn every_bundled_app_is_listed() {
        let (here, phone) = (bundled::read(false), bundled::read(true));
        assert_eq!(here.len(), phone.len());
        let mut missing = vec![];
        for (p, on_phone) in here.iter().zip(&phone) {
            let id = &p.manifest.id;
            let mut digests = vec![digest(p), digest(on_phone)];
            digests.dedup();
            let last = known().iter().rfind(|k| k.app == id);
            if last.is_none_or(|k| k.version != p.manifest.version || k.digests != digests) {
                missing.push(format!("{id} {} {}", p.manifest.version, digests.join(" ")));
            }
        }
        assert!(
            missing.is_empty(),
            "附带的应用改过了。发布过的要把清单里的 version 加 1，再在 bundled_versions.txt 末尾加上（发布过的行不改）：\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn versions_only_go_up() {
        let (_, since) = LIST.split_once("# 从这里开始").expect("有这一行");
        let mut last: BTreeMap<&str, u32> = BTreeMap::new();
        for l in since.lines().skip(1).filter(|l| !l.starts_with('#')) {
            let mut parts = l.split_whitespace();
            let (app, version) = (parts.next().unwrap(), parts.next().unwrap());
            let version = version.parse().unwrap();
            let before = last.insert(app, version);
            assert!(before.is_none_or(|b| b < version), "{l}：版本号要加 1");
        }
        for k in known() {
            assert!((1..=2).contains(&k.digests.len()), "{}", k.app);
            assert!(k.digests.iter().all(|d| d.len() == 64), "{}", k.app);
        }
    }
}
