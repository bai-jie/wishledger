//! 数据存在哪、占多大：只看文件的名字和大小，不读钥匙串，也不会弹窗。

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{autostart, core::Core, ledger::DbResult, migrate::backup::UpgradeBackup};

/// 最多数多少个文件：agent 的工作目录副本可能很大。
const MOST: usize = 50_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DataPlace {
    /// 数据目录的完整路径
    pub dir: String,
    /// 账本，连同还没并进去的部分，多少字节
    pub ledger: u64,
    /// 账本里网页正文、命令输出、文件旧内容等大块内容有多少
    pub contents: u64,
    /// 密钥文件
    pub secrets: u64,
    /// 其余的，主要是命令行 agent 还没处理完的改动
    pub other: u64,
    /// 升级数据之前的备份，到期自动删，也可以现在删
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_backup: Option<UpgradeBackup>,
    /// 文件太多，没有数完：实际更大
    pub partial: bool,
    /// 不在数据目录里、卸载后也会留下的
    pub elsewhere: Vec<Elsewhere>,
    /// 在 Mac 上：说法和 Linux 不同
    pub mac: bool,
}

/// 只列真的有的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Elsewhere {
    /// 钥匙串里的主密钥，写的是它的名字。照密钥文件里记的说，没有去钥匙串里看
    MasterKey { name: String },
    /// 登录后自动启动的设置
    Autostart { file: String },
    /// Mac 桌面版用来保证只开一个的文件夹
    Desktop { dir: String },
}

/// 加上一个文件或文件夹里全部的大小。不跟着符号链接走。
fn weigh(path: &Path, left: &mut usize) -> u64 {
    let mut todo = vec![path.to_path_buf()];
    let mut n = 0;
    while let Some(p) = todo.pop() {
        if *left == 0 {
            break;
        }
        *left -= 1;
        let Ok(m) = p.symlink_metadata() else {
            continue;
        };
        if m.is_file() {
            n += m.len();
        } else if m.is_dir()
            && let Ok(all) = p.read_dir()
        {
            todo.extend(all.flatten().take(*left).map(|f| f.path()));
        }
    }
    n
}

fn text(p: &Path) -> String {
    p.display().to_string()
}

impl Core {
    pub fn data_place(&self) -> DbResult<DataPlace> {
        let o = &self.options;
        let (mut ledger, mut secrets, mut other) = (0, 0, 0);
        let mut left = MOST;
        let mut files: Vec<PathBuf> = (o.data_dir.read_dir().into_iter().flatten().flatten())
            .map(|f| f.path())
            .collect();
        // 账本和密钥先数，不会因为别的太多而漏掉
        files.sort_by_key(|p| !p.is_file());
        for p in files {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let to = match () {
                _ if name.starts_with("ledger.db") => &mut ledger,
                _ if name.starts_with("secrets.json") => &mut secrets,
                _ if p == self.store.backup_dir() => continue,
                _ => &mut other,
            };
            *to += weigh(&p, &mut left);
        }
        let mut elsewhere: Vec<_> = (self.master_keys().into_iter())
            .map(|name| Elsewhere::MasterKey { name })
            .collect();
        if let Some(config) = &o.config_dir {
            let at = autostart::Of {
                data_dir: &o.data_dir,
                home: &o.home,
                usual: o.usual,
            };
            elsewhere.extend(
                (autostart::files_of(config, &at).iter())
                    .map(|f| Elsewhere::Autostart { file: text(f) }),
            );
            // `config_dir` 在 Mac 上是“资源库”，见桌面版的 `mac.rs`
            let desktop = config.join("Application Support/wishledger-desktop");
            if desktop.is_dir() {
                elsewhere.push(Elsewhere::Desktop {
                    dir: text(&desktop),
                });
            }
        }
        Ok(DataPlace {
            dir: text(&o.data_dir),
            ledger,
            contents: self.storage()?.bytes,
            secrets,
            other,
            upgrade_backup: self.upgrade_backup()?,
            partial: left == 0,
            elsewhere,
            mac: cfg!(target_os = "macos"),
        })
    }
}
