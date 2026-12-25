//! 认出 git 会当作仓库的目录。git 在仓库里执行命令时（包括 `git status`），会运行配置和
//! 钩子里写的程序，所以命令和 agent 不能造出或改动仓库；自己的 `.git` 另有规定。
//!
//! 按 git 的规则（setup.c 的 is_git_directory）：有像样的 `HEAD`，并且 `objects` 和 `refs`
//! 在同一个目录里，或在 `commondir` 指的地方。这里不管 `commondir` 指到哪，有就算。

use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

use super::changes::{Change, Node};

pub const WHY: &str = "受保护：这会形成或改动 git 仓库，git 可能执行里面写的命令";

/// git 认不认这个 HEAD：`ref:` 开头，或是一串校验和。读不出来的都算。
pub fn head_like(start: &[u8]) -> bool {
    let start = start.trim_ascii_start();
    start.starts_with(b"ref:") || start.len() >= 40 && start[..40].iter().all(u8::is_ascii_hexdigit)
}

fn lower(n: &std::ffi::OsStr) -> OsString {
    n.to_ascii_lowercase()
}

/// 改动之后的样子：先看改动，没改的看磁盘。
struct After<'a> {
    changes: HashMap<(PathBuf, OsString), &'a Change>,
    /// 新文件开头的内容
    start: &'a dyn Fn(&Path) -> Option<Vec<u8>>,
}

impl After<'_> {
    fn changed(&self, dir: &Path, name: &str) -> Option<&Change> {
        self.changes
            .get(&(dir.to_path_buf(), OsString::from(name.to_ascii_lowercase())))
            .copied()
    }

    fn exists(&self, dir: &Path, name: &str) -> bool {
        match self.changed(dir, name) {
            Some(c) => c.after.is_some(),
            None => dir.join(name).symlink_metadata().is_ok(),
        }
    }

    fn head(&self, dir: &Path) -> bool {
        match self.changed(dir, "HEAD") {
            Some(c) => match &c.after {
                None | Some(Node::Dir { .. }) => false,
                Some(Node::Symlink { .. }) => true,
                Some(Node::File { .. }) => {
                    (self.start)(Path::new(&c.path)).is_none_or(|b| head_like(&b))
                }
            },
            None => head_on_disk(dir),
        }
    }

    fn repository(&self, dir: &Path) -> bool {
        let has = |n| self.exists(dir, n);
        // 后一种：`HEAD` 可能在别处，用 commondir 指到这里
        self.head(dir) && (has("commondir") || has("objects") && has("refs"))
            || has("objects") && has("refs") && has("config")
    }
}

fn head_on_disk(dir: &Path) -> bool {
    let p = dir.join("HEAD");
    match p.symlink_metadata() {
        Err(_) => false,
        Ok(m) if m.is_symlink() => true,
        Ok(m) if m.is_file() => read_start(&p).is_none_or(|b| head_like(&b)),
        Ok(_) => false,
    }
}

/// 文件的开头；`None`：读不了。
pub fn read_start(p: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = vec![];
    let f = std::fs::File::open(p).ok()?;
    f.take(300).read_to_end(&mut out).ok()?;
    Some(out)
}

/// 做了这些改动之后，哪些目录会被当成仓库（或本来就是，而且动到了）。
/// `root` 自己的 `.git` 不算。
pub fn find(
    root: &Path,
    changes: &[Change],
    start: &dyn Fn(&Path) -> Option<Vec<u8>>,
) -> Vec<PathBuf> {
    let split = |c: &Change| {
        let p = Path::new(&c.path);
        Some((p.parent()?.to_path_buf(), lower(p.file_name()?)))
    };
    let after = After {
        changes: changes
            .iter()
            .filter_map(|c| Some((split(c)?, c)))
            .collect(),
        start,
    };
    let own = root.join(".git");
    let mut seen: HashMap<PathBuf, bool> = HashMap::new();
    for c in changes.iter().filter(|c| c.after.is_some()) {
        for dir in Path::new(&c.path).ancestors() {
            if !dir.starts_with(root) || seen.contains_key(dir) {
                break;
            }
            seen.insert(dir.to_path_buf(), dir != own && after.repository(dir));
        }
    }
    let mut out: Vec<PathBuf> = seen.into_iter().filter(|(_, r)| *r).map(|d| d.0).collect();
    out.sort();
    out
}
