//! 命令开始前工作目录的样子：每一项的编号和 ctime，不含内容。
//! 写回时凭它认出“还是命令看到的那一个”：用户在命令运行期间放入、移走、改过的都对不上。

use std::{
    collections::HashMap,
    ffi::OsString,
    fs::Metadata,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// 一条命令能处理的工作目录大小。
const MAX_ENTRIES: usize = 1_000_000;
/// 最多往下几层；更深的不写回。
pub const MAX_DEPTH: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ident {
    dir: bool,
    dev: u64,
    pub ino: u64,
    /// 目录里增减文件也会变，所以目录不比较它
    ctime: (i64, i64),
    mtime: (i64, i64),
}

impl Ident {
    pub fn new(dir: bool, (dev, ino): (u64, u64), ctime: (i64, i64), mtime: (i64, i64)) -> Self {
        let time = |t| if dir { (0, 0) } else { t };
        Self {
            dir,
            dev,
            ino,
            ctime: time(ctime),
            mtime: time(mtime),
        }
    }
    pub fn of(m: &Metadata) -> Self {
        Self::new(
            m.is_dir(),
            (m.dev(), m.ino()),
            (m.ctime(), m.ctime_nsec()),
            (m.mtime(), m.mtime_nsec()),
        )
    }
    /// 同一个，修改时间也没变，但 ctime 可能变过（被移动、它的其他硬链接被删）。
    pub fn unmodified(&self, o: &Self) -> bool {
        self.same_inode(o) && self.mtime == o.mtime
    }
    pub fn same_inode(&self, o: &Self) -> bool {
        (self.dir, self.dev, self.ino) == (o.dir, o.dev, o.ino)
    }
}

pub struct Snapshot {
    /// 每个目录（相对路径）里的各项，按名字排好
    dirs: HashMap<PathBuf, Vec<(OsString, Ident)>>,
}

impl Snapshot {
    pub fn take(root: &Path, stop: &dyn Fn() -> Option<String>) -> Result<Self, String> {
        let mut dirs = HashMap::new();
        let mut todo = vec![PathBuf::new()];
        let mut count = 0;
        while let Some(rel) = todo.pop() {
            if let Some(why) = stop() {
                return Err(why);
            }
            // 没有权限读的目录，沙箱里也读不了；不记下，写回时就不碰它
            let Ok(list) = std::fs::read_dir(root.join(&rel)) else {
                continue;
            };
            let mut entries = vec![];
            for e in list {
                let read = e.and_then(|e| Ok((e.file_name(), e.metadata()?)));
                let (name, meta) = match read {
                    Ok(x) => x,
                    // 刚好被删掉
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("读取工作目录 {}：{e}", rel.display())),
                };
                if meta.is_dir() && rel.components().count() < MAX_DEPTH {
                    todo.push(rel.join(&name));
                }
                entries.push((name, Ident::of(&meta)));
                count += 1;
                if count > MAX_ENTRIES {
                    return Err(format!("工作目录里超过 {MAX_ENTRIES} 个文件，不能执行命令"));
                }
            }
            entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            dirs.insert(rel, entries);
        }
        Ok(Self { dirs })
    }

    /// `rel` 在命令开始前是什么；当时没有则返回 None。
    pub fn get(&self, rel: &Path) -> Option<Ident> {
        let list = self.dirs.get(rel.parent()?)?;
        let name = rel.file_name()?;
        let i = list
            .binary_search_by(|(n, _)| n.as_os_str().cmp(name))
            .ok()?;
        Some(list[i].1)
    }

    /// 目录里当时有哪些；当时没有读到则返回 None。
    pub fn children(&self, rel: &Path) -> Option<&[(OsString, Ident)]> {
        self.dirs.get(rel).map(Vec::as_slice)
    }
}
