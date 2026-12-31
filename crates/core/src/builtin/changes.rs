//! 改动：工作目录里一组文件的“之前”和“之后”。写回、撤销、算 diff 都在这里，
//! `fs/main` 的写文件和 `cmd/main` 的命令共用。
//!
//! 每一项动手前都核对现状：不是预期的“之前”就跳过并说明，绝不覆盖别人的改动。

use std::{
    collections::{BTreeSet, HashSet},
    ffi::OsStr,
    fmt::Write as _,
    fs::File,
    io::{Read, Write},
    os::{
        fd::OwnedFd,
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt, PermissionsExt},
        },
    },
    path::{Component, Path, PathBuf},
};

use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, RenameFlags},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    fs::{FsActor, file_type, io_error, split, sync_dir},
    repository,
    snapshot::{Ident, MAX_DEPTH, Snapshot},
};
use crate::{
    capability::{ChangeKind, FileChange, PathProblem},
    types::{ErrorCode, RequestError, RequestResult},
};

/// 一个文件的旧内容超过它就不保存，不能撤销。
const MAX_OLD_FILE: u64 = 5 << 20;
/// 一次操作保存的旧内容总量。
const MAX_OLD_TOTAL: u64 = 20 << 20;
const MAX_DIFF_FILE: u64 = 1 << 20;
const MAX_DIFF: usize = 64 << 10;
const MAX_CHANGES: usize = 100_000;
/// 路径再长，有些系统调用就用不了。
const MAX_PATH: usize = 3500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    Text(String),
    Hex(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Node {
    File {
        mode: u32,
        size: u64,
        /// 旧内容没有保存时可能为空，表示没有算
        sha256: String,
        /// 只有“之前”才存；太大时没有
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<Content>,
    },
    Symlink {
        target: String,
    },
    Dir {
        mode: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// 实际的绝对路径
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Node>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Node>,
}

impl Node {
    fn kind(&self) -> u8 {
        match self {
            Node::File { .. } => 0,
            Node::Symlink { .. } => 1,
            Node::Dir { .. } => 2,
        }
    }
    /// 内容相同；不管权限位。
    pub fn same(&self, o: &Node) -> bool {
        match (self, o) {
            (
                Node::File {
                    sha256: a, size: x, ..
                },
                Node::File {
                    sha256: b, size: y, ..
                },
            ) => x == y && (a == b || a.is_empty() || b.is_empty()),
            (Node::Symlink { target: a }, Node::Symlink { target: b }) => a == b,
            (Node::Dir { .. }, Node::Dir { .. }) => true,
            _ => false,
        }
    }
    fn mode(&self) -> Option<u32> {
        match self {
            Node::File { mode, .. } => Some(*mode),
            // 写回时目录至少让自己能进去
            Node::Dir { mode } => Some(*mode | 0o700),
            Node::Symlink { .. } => None,
        }
    }
    /// 内容和权限位都相同。
    pub fn exact(&self, o: &Node) -> bool {
        self.same(o) && self.mode() == o.mode()
    }
}

impl Change {
    pub fn info(&self) -> FileChange {
        let mode = |n: &Option<Node>| n.as_ref().and_then(Node::mode);
        FileChange {
            path: self.path.clone(),
            change: match (&self.before, &self.after) {
                (None, _) => ChangeKind::Created,
                (_, None) => ChangeKind::Deleted,
                _ => ChangeKind::Modified,
            },
            mode: match (mode(&self.before), mode(&self.after)) {
                (Some(a), Some(b)) if a != b => Some(format!("{a:04o} → {b:04o}")),
                // 新建的可执行文件也要看得出
                (None, Some(b))
                    if b & 0o111 != 0 && !matches!(self.after, Some(Node::Dir { .. })) =>
                {
                    Some(format!("{b:04o}"))
                }
                _ => None,
            },
            target: match &self.after {
                Some(Node::Symlink { target }) => Some(target.clone()),
                _ => None,
            },
        }
    }
    /// 旧内容没保存，撤销不了。
    pub fn lost(&self) -> bool {
        matches!(&self.before, Some(Node::File { content: None, .. }))
            && self
                .after
                .as_ref()
                .is_none_or(|a| !a.same(self.before.as_ref().expect("刚查过")))
    }
}

pub fn problem(path: impl Into<String>, reason: impl Into<String>) -> PathProblem {
    PathProblem {
        path: path.into(),
        reason: reason.into(),
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn sha256(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

/// 读到末尾，算出校验和；内容不超过 `keep` 时一并返回。
/// `more`：读到这个大小时还要不要接着读，不读就没有校验和。文件可能边读边变大。
fn read_file(
    f: &mut impl Read,
    keep: u64,
    more: &dyn Fn(u64) -> bool,
    stop: &dyn Fn() -> Option<String>,
) -> std::io::Result<(u64, String, Option<Vec<u8>>)> {
    let mut h = Sha256::new();
    let mut kept = Some(vec![]);
    let mut size = 0;
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(why) = stop() {
            return Err(std::io::Error::other(why));
        }
        size += n as u64;
        if !more(size) {
            return Ok((size, String::new(), None));
        }
        h.update(&buf[..n]);
        if size > keep {
            kept = None;
        } else if let Some(k) = &mut kept {
            k.extend_from_slice(&buf[..n]);
        }
    }
    Ok((size, hex(&h.finalize()), kept))
}

pub(super) fn content(b: Vec<u8>) -> Content {
    match String::from_utf8(b) {
        Ok(s) => Content::Text(s),
        Err(e) => Content::Hex(hex(e.as_bytes())),
    }
}

pub(super) fn bytes(c: &Content) -> Option<Vec<u8>> {
    match c {
        Content::Text(s) => Some(s.clone().into_bytes()),
        Content::Hex(h) => unhex(h),
    }
}

/// 名字受保护：编辑器、agent、git 会自动执行里面写的命令。
const PROTECTED: &[&str] = &[
    ".vscode",
    ".idea",
    ".cursor",
    ".claude",
    ".codex",
    ".gemini",
    ".mcp.json",
    ".envrc",
    ".husky",
    ".gitmodules",
];
/// `.git` 里可以写的：提交、分支要用，但不会让 git 执行命令。
const GIT_DATA: &[&str] = &[
    "objects",
    "refs",
    "logs",
    "index",
    "HEAD",
    "ORIG_HEAD",
    "FETCH_HEAD",
    "MERGE_HEAD",
    "MERGE_MSG",
    "MERGE_MODE",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "COMMIT_EDITMSG",
    "packed-refs",
];

/// 我们写文件时用的临时名字；崩溃后靠它找到做到一半的，所以别人不能用。
pub(super) const TEMP: &str = ".wishledger-tmp-";

/// 不能写的位置：以后可能在沙箱外执行代码。`rel` 相对于工作目录。
/// `git_data`：允许改已有仓库的 `.git` 里的数据（命令可以，写文件的能力不行）。
/// 会不会形成别的仓库要看全部改动，见 `repository`。
pub fn protected(root: &Path, rel: &Path, git_data: bool) -> Option<&'static str> {
    // 有的文件系统会忽略名字里看不见的字符
    let names: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy()),
            _ => None,
        })
        .map(|n| {
            n.chars()
                .filter(|c| !crate::text::is_invisible(*c))
                .collect()
        })
        .collect();
    let is = |n: &String, s: &str| n.eq_ignore_ascii_case(s);
    if names.iter().any(|n| PROTECTED.iter().any(|p| is(n, p))) {
        return Some("受保护：编辑器或工具可能自动执行里面的命令");
    }
    if names.iter().any(|n| n.starts_with(TEMP)) {
        return Some("这个名字留给系统自己用");
    }
    if let Some(i) = names.iter().position(|n| is(n, ".git")) {
        let known = git_data
            && i == 0
            && rel.starts_with(".git")
            && std::fs::symlink_metadata(root.join(".git")).is_ok_and(|m| m.is_dir())
            && names.get(1).is_some_and(|n| GIT_DATA.contains(&&**n));
        if !known {
            return Some("受保护：git 可能执行里面写的命令（钩子、配置等）");
        }
    }
    None
}

/// 命令产生的改动，以及不写回的部分。
#[derive(Default)]
pub struct Scan {
    pub changes: Vec<Change>,
    /// 不写回的和原因
    pub blocked: Vec<PathProblem>,
    pub diff: String,
    /// 内容没变、只有修改时间变了的：写回之后更新
    pub touched: Vec<(PathBuf, (i64, i64))>,
    /// 新内容的总大小
    pub bytes: u64,
}

/// 里面的文件加起来多大，按文件大小算。读不了的（如嵌套太深）不算，反正也不会写回。
fn total_size(dir: &Path) -> u64 {
    let mut todo = vec![dir.to_path_buf()];
    let mut total = 0u64;
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => todo.push(e.path()),
                Ok(m) if m.is_file() => total = total.saturating_add(m.len()),
                _ => {}
            }
        }
    }
    total
}

/// 整理改动时的限制。
pub struct Rules<'a> {
    /// 用户的规则不许写这里的原因
    pub denied: &'a dyn Fn(&Path) -> Option<String>,
    /// 要马上停下的原因：会话结束、太久
    pub stop: &'a dyn Fn() -> Option<String>,
    pub max_bytes: u64,
}

/// 比较 overlay 的上层和工作目录，得出命令实际改了什么。
pub struct Scanner<'a> {
    pub fs: &'a FsActor,
    pub root: &'a Path,
    pub upper: &'a Path,
    /// 命令开始前的样子；现在对不上的说明别人动过，不写回
    pub snapshot: &'a Snapshot,
    pub rules: Rules<'a>,
    out: Scan,
    kept: u64,
}

type Done = Result<(), String>;

impl<'a> Scanner<'a> {
    pub fn new(
        fs: &'a FsActor,
        root: &'a Path,
        upper: &'a Path,
        snapshot: &'a Snapshot,
        rules: Rules<'a>,
    ) -> Self {
        Self {
            fs,
            root,
            upper,
            snapshot,
            rules,
            out: Scan::default(),
            kept: 0,
        }
    }

    pub fn scan(mut self) -> Result<Scan, String> {
        self.out.bytes = total_size(self.upper);
        if self.out.bytes > self.rules.max_bytes {
            let mb = self.rules.max_bytes >> 20;
            return Err(format!("改动的文件加起来超过 {mb} MB"));
        }
        self.dir(Path::new(""), false)?;
        self.block_repositories();
        Ok(self.out)
    }

    fn block(&mut self, rel: &Path, reason: &str) {
        let path = self.root.join(rel).to_string_lossy().into_owned();
        self.out.blocked.push(problem(path, reason));
    }

    /// 可以写回返回路径，否则记下原因。
    fn allowed(&mut self, rel: &Path) -> Option<String> {
        let path = self.root.join(rel);
        if rel.components().count() > MAX_DEPTH || path.as_os_str().len() > MAX_PATH {
            self.block(rel, "目录嵌套太深或路径太长");
            return None;
        }
        if let Some(r) = protected(self.root, rel, true) {
            self.block(rel, r);
            return None;
        }
        if let Some(r) = (self.rules.denied)(&path) {
            self.block(rel, &r);
            return None;
        }
        match path.to_str() {
            Some(p) => Some(p.to_string()),
            None => {
                self.block(rel, "文件名不是有效的 UTF-8");
                None
            }
        }
    }

    /// 命令看到的和现在的是不是同一个。不是就记下原因，返回 false。
    fn untouched(&mut self, rel: &Path) -> bool {
        let was = self.snapshot.get(rel);
        let now = match self.root.join(rel).symlink_metadata() {
            Ok(m) => Some(Ident::of(&m)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                self.block(rel, &e.to_string());
                return false;
            }
        };
        let why = match (was, now) {
            (a, b) if a == b => return true,
            (None, _) => "命令运行期间在外面新建的，没有动它",
            (_, None) => "命令运行期间在外面被删掉或移走了，没有写回",
            _ => "命令运行期间在外面被改过或换掉了，没有动它",
        };
        self.block(rel, why);
        false
    }

    /// 工作目录里现在的样子。`Err`：命令运行期间被别人动过，已记下。
    /// `new_size`：新文件的大小；删除时没有。
    fn lower(&mut self, rel: &Path, new_size: Option<u64>) -> Result<Option<Node>, ()> {
        if !self.untouched(rel) {
            return Err(());
        }
        let path = self.root.join(rel);
        let room = MAX_OLD_FILE.min(MAX_OLD_TOTAL - self.kept);
        // 旧内容存不下、又不用比较内容时，不花时间去读
        let read = |size: u64| size <= room || new_size == Some(size);
        match self.fs.node_with(&path, room, &read, self.rules.stop) {
            Ok(None) => Ok(None),
            Ok(Some((node, _))) => {
                if let Node::File {
                    content: Some(_),
                    size,
                    ..
                } = &node
                {
                    self.kept += size;
                }
                Ok(Some(node))
            }
            Err(e) => {
                self.block(rel, &e.message);
                Err(())
            }
        }
    }

    fn push(&mut self, path: String, before: Option<Node>, after: Option<Node>) -> Done {
        if self.out.changes.len() >= MAX_CHANGES {
            return Err(format!("改动超过 {MAX_CHANGES} 项"));
        }
        self.out.changes.push(Change {
            path,
            before,
            after,
        });
        Ok(())
    }

    fn check(&self) -> Done {
        (self.rules.stop)().map_or(Ok(()), Err)
    }

    /// 工作目录里的一项（和它下面的全部）被删掉了。返回是否整个都能删。
    fn deleted(&mut self, rel: &Path) -> Result<bool, String> {
        self.check()?;
        // 整个 .git 被删掉或换掉时在这里就停下，不会只剩半个仓库
        let Some(path) = self.allowed(rel) else {
            return Ok(false);
        };
        let node = match self.lower(rel, None) {
            Ok(Some(n)) => n,
            Ok(None) => return Ok(true),
            Err(()) => return Ok(false),
        };
        if matches!(node, Node::Dir { .. }) && !self.emptied(rel, &|_| true)? {
            self.block(rel, "里面有没删掉的内容，所以目录保留");
            return Ok(false);
        }
        self.push(path, Some(node), None)?;
        Ok(true)
    }

    /// 目录里原有的、`gone` 的各项都算删除。只删命令看到过的；用户后来放进去的保留并记下。
    /// 返回是否删得一项不剩（`gone` 之外的不管）。
    fn emptied(&mut self, rel: &Path, gone: &dyn Fn(&OsStr) -> bool) -> Result<bool, String> {
        let dir = self.root.join(rel);
        let fail = |e: std::io::Error| format!("{}：{e}", dir.display());
        let snapshot = self.snapshot;
        let Some(old) = snapshot.children(rel) else {
            self.block(rel, "命令开始时没能读到里面的内容");
            return Ok(false);
        };
        let mut all = true;
        for (name, _) in old {
            if gone(name) {
                all &= self.deleted(&rel.join(name))?;
            }
        }
        for e in std::fs::read_dir(&dir).map_err(fail)? {
            let name = e.map_err(fail)?.file_name();
            let known = old
                .binary_search_by(|(n, _)| n.as_os_str().cmp(&name))
                .is_ok();
            if !known {
                self.untouched(&rel.join(name));
                all = false;
            }
        }
        Ok(all)
    }

    /// `fresh`：上级目录是删掉后重建的，这里原有的内容命令都看不到了。
    fn dir(&mut self, rel: &Path, fresh: bool) -> Done {
        self.check()?;
        let dir = self.upper.join(rel);
        let fail = |e: std::io::Error| format!("读取沙箱的改动 {}：{e}", rel.display());
        // 程序可能把目录设成自己也读不了
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .map_err(fail)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()
            .map_err(fail)?;
        names.sort();
        for name in names {
            self.entry(&rel.join(name), fresh)?;
        }
        Ok(())
    }

    fn entry(&mut self, rel: &Path, fresh: bool) -> Done {
        let upper = self.upper.join(rel);
        let fail = |e: std::io::Error| format!("读取沙箱的改动 {}：{e}", rel.display());
        let meta = upper.symlink_metadata().map_err(fail)?;
        let kind = meta.file_type();
        // overlay 用 0/0 字符设备表示“删掉了”
        if kind.is_char_device() && meta.rdev() == 0 {
            if self.snapshot.get(rel).is_some() {
                self.deleted(rel)?;
            } else {
                // 命令开始时没有：删掉的是它自己建的，或者用户刚放进来的，那就留着并告诉他
                self.untouched(rel);
            }
            return Ok(());
        }
        let mode = meta.mode() & 0o777;
        if kind.is_dir() {
            return self.directory(rel, fresh, mode);
        }
        let Some(path) = self.allowed(rel) else {
            return Ok(());
        };
        let Ok(before) = self.lower(rel, kind.is_file().then_some(meta.len())) else {
            return Ok(());
        };
        let after = if kind.is_symlink() {
            let target = std::fs::read_link(&upper).map_err(fail)?;
            if !stays_inside(self.root, rel, &target) {
                self.block(rel, "符号链接可能指向工作目录外面");
                return Ok(());
            }
            let Some(target) = target.to_str() else {
                self.block(rel, "符号链接的目标不是有效的 UTF-8");
                return Ok(());
            };
            Node::Symlink {
                target: target.into(),
            }
        } else if kind.is_file() {
            // 自己是属主，可以先改成可读
            if mode & 0o400 == 0 {
                let p = std::fs::Permissions::from_mode(mode | 0o600);
                std::fs::set_permissions(&upper, p).map_err(fail)?;
            }
            let mut f = File::open(&upper).map_err(fail)?;
            let (size, sha256, text) =
                read_file(&mut f, MAX_DIFF_FILE, &|_| true, self.rules.stop).map_err(fail)?;
            let after = Node::File {
                mode,
                size,
                sha256,
                content: None,
            };
            if before.as_ref().is_none_or(|b| !b.same(&after)) {
                self.add_diff(rel, before.as_ref(), Some(text));
            }
            after
        } else {
            self.block(rel, "特殊文件（管道、socket 等）不写回");
            return Ok(());
        };
        if before.as_ref().is_some_and(|b| b.exact(&after)) {
            // 内容没变，只是修改时间变了：照样更新时间，构建工具要靠它
            if let Node::File { .. } = after {
                let time = (meta.mtime(), meta.mtime_nsec());
                self.out.touched.push((rel.into(), time));
            }
            return Ok(());
        }
        if matches!(before, Some(Node::Dir { .. })) && !self.emptied(rel, &|_| true)? {
            self.block(rel, "原来的目录里有没删掉的内容，所以没有换成新的");
            return Ok(());
        }
        self.push(path, before, Some(after))
    }

    fn directory(&mut self, rel: &Path, fresh: bool, mode: u32) -> Done {
        let upper = self.upper.join(rel);
        let opaque = fresh || {
            let mut v = [0u8; 4];
            rustix::fs::lgetxattr(&upper, "user.overlay.opaque", &mut v[..])
                .is_ok_and(|n| n > 0 && v[0] == b'y')
        };
        let existing = std::fs::symlink_metadata(self.root.join(rel));
        if rel == Path::new(".git") && !opaque && existing.is_ok_and(|m| m.is_dir()) {
            return match self.untouched(rel) {
                true => self.dir(rel, false),
                false => Ok(()),
            };
        }
        let Some(path) = self.allowed(rel) else {
            return Ok(());
        };
        // 目录被换掉或移走时，里面的改动一概不写回
        let Ok(before) = self.lower(rel, None) else {
            return Ok(());
        };
        let after = Node::Dir { mode };
        let existed = matches!(before, Some(Node::Dir { .. }));
        if existed && opaque {
            // 原来的目录被删掉后重建：原有的、新的里面没有的都算删除
            self.emptied(rel, &|n| upper.join(n).symlink_metadata().is_err())?;
        }
        if before.as_ref().is_none_or(|b| !b.exact(&after)) {
            self.push(path, before, Some(after))?;
        }
        // 重建的目录里，下面各级也都是重建的
        self.dir(rel, opaque)
    }

    /// 单看每个文件看不出仓库，所以最后按改完的样子再看一遍。
    fn block_repositories(&mut self) {
        loop {
            let upper = |p: &Path| {
                let rel = p.strip_prefix(self.root).ok()?;
                repository::read_start(&self.upper.join(rel))
            };
            let found = repository::find(self.root, &self.out.changes, &upper);
            if found.is_empty() {
                return;
            }
            let inside = |c: &Change| found.iter().any(|r| Path::new(&c.path).starts_with(r));
            let (bad, good) = std::mem::take(&mut self.out.changes)
                .into_iter()
                .partition(inside);
            self.out.changes = good;
            for c in bad {
                self.out.blocked.push(problem(c.path, repository::WHY));
            }
            // 不写回的可能包括删除，于是别的目录又成了仓库：再看一遍
        }
    }

    fn add_diff(&mut self, rel: &Path, before: Option<&Node>, after: Option<Option<Vec<u8>>>) {
        if self.out.diff.len() >= MAX_DIFF {
            return;
        }
        let old = match before {
            Some(Node::File { content, .. }) => content.as_ref().and_then(bytes),
            _ => Some(vec![]),
        };
        let new = after.unwrap_or(Some(vec![]));
        self.out.diff += &diff(&rel.to_string_lossy(), old.as_deref(), new.as_deref()).0;
        truncate(&mut self.out.diff, MAX_DIFF);
    }
}

/// 返回是否完整。
fn truncate(s: &mut String, max: usize) -> bool {
    let fits = s.len() <= max;
    if !fits {
        let mut n = max;
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        s.truncate(n);
        s.push_str("\n…（后面的省略）\n");
    }
    fits
}

/// 一个文件的文本 diff，和它是不是完整。`None` 表示太大。
pub fn diff(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> (String, bool) {
    let path = &crate::text::escape(path);
    let texts = match (old, new) {
        (Some(o), Some(n)) if !o.contains(&0) && !n.contains(&0) => {
            std::str::from_utf8(o).ok().zip(std::str::from_utf8(n).ok())
        }
        _ => None,
    };
    let Some((old, new)) = texts else {
        return (
            format!("--- {path}\n（二进制文件或太大，不显示内容）\n"),
            false,
        );
    };
    let mut out = similar::TextDiff::configure()
        .timeout(std::time::Duration::from_millis(500))
        .diff_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(path, path)
        .to_string();
    let complete = truncate(&mut out, MAX_DIFF);
    (out, complete)
}

/// 符号链接不能指到工作目录外面。`..` 只能在最前面：在别的名字后面时，
/// 那个名字可能又是符号链接，按字面算不准。
fn stays_inside(root: &Path, rel: &Path, target: &Path) -> bool {
    let mut at = if target.is_absolute() {
        PathBuf::new()
    } else {
        root.join(rel.parent().unwrap_or(Path::new("")))
    };
    let mut named = false;
    for c in target.components() {
        match c {
            Component::ParentDir if named => return false,
            Component::ParentDir => {
                at.pop();
            }
            c => {
                named |= matches!(c, Component::Normal(_));
                at.push(c);
            }
        }
    }
    at.starts_with(root)
}

/// 新内容从哪来。
pub enum Source<'a> {
    /// overlay 上层：文件直接移过去
    Upper {
        root: &'a Path,
        upper: &'a Path,
        /// 有的话凭它核对现状；没有（崩溃后）就比较内容
        snapshot: Option<&'a Snapshot>,
    },
    Bytes(&'a [u8]),
    /// 撤销：用保存的旧内容
    Saved,
}

#[derive(Default)]
pub struct Applied {
    pub done: Vec<String>,
    pub skipped: Vec<PathProblem>,
}

/// 动手前看到的那个文件。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    ident: Ident,
    size: u64,
}

#[allow(clippy::unnecessary_cast)] // 各平台的字段类型不同
fn seen(s: &rustix::fs::Stat) -> Seen {
    Seen {
        ident: Ident::new(
            file_type(s) == FileType::Directory,
            (s.st_dev as u64, s.st_ino as u64),
            (s.st_ctime as i64, s.st_ctime_nsec as i64),
            (s.st_mtime as i64, s.st_mtime_nsec as i64),
        ),
        size: s.st_size as u64,
    }
}

impl Seen {
    /// 移动过之后（ctime 会变）还是不是它，内容有没有变。
    fn unmodified(&self, now: &Seen) -> bool {
        self.ident.unmodified(&now.ident) && self.size == now.size
    }
}

/// 临时文件的两种用途：准备好的新内容（交换之后是换下来的旧文件），和正要删除的旧文件。
const NEW: &str = "new";
const OLD: &str = "old";
/// 崩溃后发现不是我们的，留给用户。
const KEPT: &str = "kept";

/// 名字由请求和路径决定，所以崩溃后找得到。
fn temp_name(request: i64, role: &str, name: &OsStr) -> String {
    let sum = sha256(name.as_bytes());
    format!("{TEMP}{request}-{role}-{}", &sum[..16])
}

/// 从“之前”变成“之后”；`undo` 时反过来。
fn ends(c: &Change, undo: bool) -> (Option<&Node>, Option<&Node>) {
    match undo {
        true => (c.after.as_ref(), c.before.as_ref()),
        false => (c.before.as_ref(), c.after.as_ref()),
    }
}

fn changed(m: impl Into<String>) -> RequestError {
    RequestError::new(ErrorCode::Changed, m)
}

/// 崩溃后一项改动的状态。`Half`：旧的已删、另一类的新东西还没建；`Unknown`：两边都不是。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    NotStarted,
    Half,
    Done,
    Unknown,
}

/// 新文件准备好了，就要放到这个路径：新文件的样子，和要换掉的那个的。
pub type Placing<'a> =
    &'a dyn Fn(&Path, &rustix::fs::Stat, Option<&rustix::fs::Stat>) -> RequestResult<()>;

/// 把一组改动写到工作目录。任何时候都不删除、不覆盖预期之外的东西：先把旧文件换下来，
/// 看清确实是它，才删除；不是就换回去。每一步崩溃后都能由 `settle` 接着处理。
pub struct Writer<'a> {
    pub fs: &'a FsActor,
    /// 哪个请求，用来给临时文件起名
    pub request: i64,
    pub source: Source<'a>,
    /// 接着崩溃前没做完的做：可以用或删掉自己留下的临时文件
    pub resuming: bool,
    /// 应用写文件时用。换掉已有的文件时，权限位、扩展属性和 ACL 都照它现在的，带不上就不写；
    /// 目录项也落盘；文件换上之前先调用它，看着那个文件夹的应用由此知道是谁写的
    pub keep: Option<Placing<'a>>,
    /// 我们动过的 inode：它的其他硬链接的 ctime 会跟着变
    moved: std::cell::RefCell<HashSet<u64>>,
}

impl<'a> Writer<'a> {
    pub fn new(fs: &'a FsActor, request: i64, source: Source<'a>) -> Self {
        Self {
            fs,
            request,
            source,
            resuming: false,
            keep: None,
            moved: Default::default(),
        }
    }

    /// 先删后建，子目录在合适的时候处理。
    pub fn apply(&self, changes: &[Change], undo: bool) -> Applied {
        let mut out = Applied::default();
        let mut order: Vec<&Change> = changes.iter().collect();
        order.sort_by(|a, b| Path::new(&a.path).cmp(Path::new(&b.path)));
        let mut failed: BTreeSet<&str> = BTreeSet::new();
        for c in order.iter().rev() {
            let (Some(from), to) = ends(c, undo) else {
                continue;
            };
            if to.is_some_and(|t| t.kind() == from.kind()) {
                continue;
            }
            // 恢复不了的先不删
            let r = if undo && c.lost() {
                Err(lost())
            } else if self.resuming && to.is_some() && self.absent(Path::new(&c.path)) {
                Ok(()) // 换成另一类东西时，崩溃在删了旧的、还没建新的之间
            } else {
                self.remove(Path::new(&c.path), from)
            };
            match r {
                Ok(()) if to.is_none() => out.done.push(c.path.clone()),
                Ok(()) => {}
                Err(e) => {
                    failed.insert(&c.path);
                    out.skipped.push(problem(&c.path, e.message));
                }
            }
        }
        for c in &order {
            let (from, Some(to)) = ends(c, undo) else {
                continue;
            };
            if failed.contains(c.path.as_str()) {
                continue;
            }
            let from = from.filter(|f| f.kind() == to.kind());
            let r = if undo && c.lost() {
                Err(lost())
            } else {
                self.put(Path::new(&c.path), from, to)
            };
            match r {
                Ok(()) => out.done.push(c.path.clone()),
                Err(e) => out.skipped.push(problem(&c.path, e.message)),
            }
        }
        out
    }

    /// 确实没有东西；上级不是目录也算。
    pub fn absent(&self, path: &Path) -> bool {
        match self.fs.node(path, 0) {
            Ok(n) => n.is_none(),
            Err(_) => !path.parent().is_some_and(Path::is_dir),
        }
    }

    /// 崩溃后看这一项做到哪了。
    pub fn progress(&self, c: &Change, undo: bool) -> Progress {
        let (from, to) = ends(c, undo);
        let path = Path::new(&c.path);
        if self.absent(path) {
            return match (from, to) {
                (_, None) => Progress::Done,
                (None, _) => Progress::NotStarted,
                (Some(f), Some(t)) if f.kind() != t.kind() => Progress::Half,
                _ => Progress::Unknown,
            };
        }
        let Ok(Some(now)) = self.fs.node(path, 0) else {
            return Progress::Unknown;
        };
        // 只改权限位的看权限位，其他的看内容
        let only_mode = from.zip(to).is_some_and(|(f, t)| f.same(t));
        let is = |n: Option<&Node>| n.is_some_and(|n| now.same(n) && (!only_mode || now.exact(n)));
        match (is(to), is(from)) {
            (true, _) => Progress::Done,
            (_, true) => Progress::NotStarted,
            _ => Progress::Unknown,
        }
    }

    fn stat(&self, dir: &OwnedFd, name: &OsStr) -> Result<Option<Seen>, Errno> {
        match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => Ok(Some(seen(&s))),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 现状必须是 `want`。
    fn expect(
        &self,
        dir: &OwnedFd,
        path: &Path,
        want: Option<&Node>,
    ) -> RequestResult<Option<Seen>> {
        let differs = |now: bool| {
            changed(match (now, want) {
                (false, _) => "之后被删掉或移走了",
                (_, None) => "这个位置已经有别的东西",
                _ => "之后又被改过",
            })
        };
        let (_, name) = split(path)?;
        let now = self
            .stat(dir, name)
            .map_err(|e| io_error("读取", path, e))?;
        let (Some(want), Some(seen)) = (want, now) else {
            return match (want, now) {
                (None, None) => Ok(None),
                _ => Err(differs(now.is_some())),
            };
        };
        if let Source::Upper {
            root,
            snapshot: Some(snapshot),
            ..
        } = &self.source
        {
            let rel = path.strip_prefix(root).map_err(RequestError::failed)?;
            let ok = snapshot.get(rel).is_some_and(|was| {
                was == seen.ident
                    || was.unmodified(&seen.ident) && self.moved.borrow().contains(&was.ino)
            });
            return ok.then_some(Some(seen)).ok_or_else(|| differs(true));
        }
        match self.fs.node_in(dir, path, 0, &|_| true, &|| None)? {
            Some((node, seen)) if node.same(want) => Ok(Some(seen)),
            n => Err(differs(n.is_some())),
        }
    }

    fn rename(
        &self,
        dir: &OwnedFd,
        from: &OsStr,
        to: &OsStr,
        how: RenameFlags,
        path: &Path,
    ) -> RequestResult<()> {
        rustix::fs::renameat_with(dir, from, dir, to, how).map_err(|e| {
            if how == RenameFlags::EXCHANGE && matches!(e, Errno::INVAL | Errno::NOSYS) {
                // 安卓的共享存储就是这样。分两步换，断电时可能两个都不在原处
                return unsupported("这里不支持换掉整个文件：文件系统不能一步换好。没有改");
            }
            io_error("写入", path, e)
        })
    }

    fn remove(&self, path: &Path, from: &Node) -> RequestResult<()> {
        let (dir, name) = split(path)?;
        let dir = self.fs.open_dir(dir)?;
        let before = self.expect(&dir, path, Some(from))?;
        let fail = |e| io_error("删除", path, e);
        if let Node::Dir { .. } = from {
            // 只删得掉空目录
            return rustix::fs::unlinkat(&dir, name, AtFlags::REMOVEDIR).map_err(|e| {
                if e == Errno::NOTEMPTY || e == Errno::EXIST {
                    changed("目录里还有别的内容")
                } else {
                    fail(e)
                }
            });
        }
        let temp = temp_name(self.request, OLD, name);
        let temp = OsStr::new(&temp);
        self.rename(&dir, name, temp, RenameFlags::NOREPLACE, path)?;
        crate::core::apply_step();
        if !self.is(&dir, temp, before) {
            self.rename(&dir, temp, name, RenameFlags::NOREPLACE, path)
                .map_err(|_| self.stuck(path, temp))?;
            return Err(changed("之后又被改过"));
        }
        rustix::fs::unlinkat(&dir, temp, AtFlags::empty()).map_err(fail)?;
        self.sync(&dir);
        Ok(())
    }

    fn sync(&self, dir: &OwnedFd) {
        if self.keep.is_some() {
            sync_dir(dir);
        }
    }

    /// 换下来的确实是动手前看到的那个；是的话记下它的 inode。
    fn is(&self, dir: &OwnedFd, name: &OsStr, before: Option<Seen>) -> bool {
        let now = self.stat(dir, name).ok().flatten();
        let ok = before
            .zip(now)
            .is_some_and(|(before, now)| before.unmodified(&now));
        if ok && let Some(b) = before {
            self.moved.borrow_mut().insert(b.ident.ino);
        }
        ok
    }

    fn stuck(&self, path: &Path, temp: &OsStr) -> RequestError {
        changed(format!(
            "和别的程序同时在改 {}，原来的内容在同一目录的 {}",
            path.display(),
            temp.to_string_lossy()
        ))
    }

    /// 建好或替换一项。`from` 是同类的旧内容，没有就必须是空位。
    pub fn put(&self, path: &Path, from: Option<&Node>, to: &Node) -> RequestResult<()> {
        let (parent, name) = split(path)?;
        let dir = self.fs.open_dir(parent)?;
        let before = self.expect(&dir, path, from)?;
        let fail = |e| io_error("写入", path, e);
        if let Node::Dir { .. } = to
            && from.is_none()
        {
            let mode = Mode::from_raw_mode(to.mode().unwrap_or(0o700) as _);
            rustix::fs::mkdirat(&dir, name, mode).map_err(fail)?;
            self.sync(&dir);
            crate::core::apply_step();
            // mkdir 会受 umask 影响
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let fd = rustix::fs::openat(&dir, name, flags, Mode::empty()).map_err(fail)?;
            return rustix::fs::fchmod(&fd, mode).map_err(fail);
        }
        if let (Some(f), Some(mode)) = (from, to.mode())
            && f.same(to)
        {
            if self.keep.is_some() {
                return Ok(()); // 内容一样，权限位照现在的
            }
            // 只改权限位。目录同样走这里
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
            let fd = rustix::fs::openat(&dir, name, flags, Mode::empty()).map_err(fail)?;
            let now = seen(&rustix::fs::fstat(&fd).map_err(fail)?);
            if !before.is_some_and(|b| b.ident.same_inode(&now.ident)) {
                return Err(changed("之后又被改过"));
            }
            self.moved.borrow_mut().insert(now.ident.ino);
            return rustix::fs::fchmod(&fd, Mode::from_raw_mode(mode as _)).map_err(fail);
        }
        let temp = temp_name(self.request, NEW, name);
        let temp = OsStr::new(&temp);
        let discard = |e: RequestError| {
            let _ = rustix::fs::unlinkat(&dir, temp, AtFlags::empty());
            e
        };
        self.prepare(&dir, temp, path, to)?;
        let ours = self.stat(&dir, temp).map_err(fail)?;
        crate::core::apply_step();
        if let Some(placing) = self.keep {
            let look =
                |n: &OsStr| rustix::fs::statat(&dir, n, AtFlags::SYMLINK_NOFOLLOW).map_err(fail);
            let note = || {
                let old = before.is_some().then(|| look(name)).transpose()?;
                placing(path, &look(temp)?, old.as_ref())
            };
            note().map_err(discard)?;
        }
        if before.is_none() {
            self.rename(&dir, temp, name, RenameFlags::NOREPLACE, path)
                .map_err(discard)?;
            self.sync(&dir);
            return Ok(());
        }
        if self.keep.is_some() {
            self.carry_over(&dir, name, temp, path).map_err(discard)?;
        }
        self.rename(&dir, temp, name, RenameFlags::EXCHANGE, path)
            .map_err(discard)?;
        crate::core::apply_step();
        if !self.is(&dir, temp, before) {
            // 换下来的不是预期的：换回去
            self.rename(&dir, temp, name, RenameFlags::EXCHANGE, path)
                .map_err(|_| self.stuck(path, temp))?;
            let back = self.stat(&dir, temp).ok().flatten();
            if ours
                .zip(back)
                .is_none_or(|(ours, back)| !ours.unmodified(&back))
            {
                // 两次交换之间又有人存过，换回来的不是我们的：新存的放原处，先存的留在旁边
                let _ = self.rename(&dir, temp, name, RenameFlags::EXCHANGE, path);
                return Err(self.stuck(path, temp));
            }
            return Err(discard(changed("之后又被改过")));
        }
        // 先让交换落盘再删旧的，否则断电后可能两个都不对
        self.sync(&dir);
        rustix::fs::unlinkat(&dir, temp, AtFlags::empty()).map_err(fail)?;
        self.sync(&dir);
        Ok(())
    }

    /// 把现在的文件的权限位、扩展属性和 ACL 带到准备好的新文件上。
    fn carry_over(
        &self,
        dir: &OwnedFd,
        name: &OsStr,
        temp: &OsStr,
        path: &Path,
    ) -> RequestResult<()> {
        let fail = |e| io_error("写入", path, e);
        let old = self.fs.open_file(dir, name, path)?;
        let new = self.fs.open_file(dir, temp, path)?;
        let s = rustix::fs::fstat(&old).map_err(fail)?;
        can_change(&s, true)?;
        copy_attributes(&old, &new)
            .map_err(|_| unsupported("这个文件的扩展属性或 ACL 带不过去，没有改"))?;
        let mode = Mode::from_raw_mode(s.st_mode & 0o777);
        rustix::fs::fchmod(&new, mode).map_err(fail)?;
        new.sync_all().map_err(RequestError::failed)
    }

    /// 在同一个目录里准备好新内容，权限位也设好。
    fn prepare(&self, dir: &OwnedFd, temp: &OsStr, path: &Path, to: &Node) -> RequestResult<()> {
        let fail = |e| io_error("写入", path, e);
        let failed = |e: std::io::Error| RequestError::failed(format!("{}：{e}", path.display()));
        // 崩溃前准备到一半的
        match self
            .fs
            .node_in(dir, &path.with_file_name(temp), 0, &|_| true, &|| None)?
        {
            None => {}
            Some(_) if !self.resuming => {
                return Err(RequestError::new(
                    ErrorCode::AlreadyExists,
                    format!("{} 旁边有同名的临时文件", path.display()),
                ));
            }
            Some((n, _)) if n.same(to) => {
                let Some(mode) = to.mode() else { return Ok(()) };
                let mode = Mode::from_raw_mode(mode as _);
                return rustix::fs::chmodat(dir, temp, mode, AtFlags::empty()).map_err(fail);
            }
            Some(_) => rustix::fs::unlinkat(dir, temp, AtFlags::empty()).map_err(fail)?,
        }
        let (mode, content) = match to {
            Node::Symlink { target } => {
                return rustix::fs::symlinkat(target.as_str(), dir, temp).map_err(fail);
            }
            Node::File { mode, content, .. } => (mode & 0o777, content),
            Node::Dir { .. } => return Err(RequestError::failed("目录不能这样写")),
        };
        let saved;
        let mut reader: Box<dyn Read> = match &self.source {
            Source::Upper { root, upper, .. } => {
                let file = upper.join(path.strip_prefix(root).map_err(RequestError::failed)?);
                if !file.symlink_metadata().map_err(failed)?.is_file() {
                    return Err(RequestError::failed("沙箱里的新内容不见了"));
                }
                let p = std::fs::Permissions::from_mode(mode | 0o600);
                std::fs::set_permissions(&file, p).map_err(failed)?;
                let moved = strip_attributes(&file)
                    && rustix::fs::renameat_with(
                        rustix::fs::CWD,
                        &file,
                        dir,
                        temp,
                        RenameFlags::NOREPLACE,
                    )
                    .is_ok();
                if moved {
                    let mode = Mode::from_raw_mode(mode as _);
                    // 刚移进来的、名字只有我们用；不是符号链接
                    return rustix::fs::chmodat(dir, temp, mode, AtFlags::empty()).map_err(fail);
                }
                // 不在同一个文件系统上：复制
                Box::new(File::open(&file).map_err(failed)?)
            }
            Source::Bytes(b) => Box::new(*b),
            Source::Saved => {
                saved = content.as_ref().and_then(bytes).ok_or_else(lost)?;
                Box::new(&saved[..])
            }
        };
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(dir, temp, flags, Mode::from_raw_mode(0o600)).map_err(fail)?;
        let mut f = File::from(fd);
        std::io::copy(&mut reader, &mut f)
            .and_then(|_| f.flush())
            .and_then(|_| f.set_permissions(std::fs::Permissions::from_mode(mode)))
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                let _ = rustix::fs::unlinkat(dir, temp, AtFlags::empty());
                failed(e)
            })
    }

    /// 崩溃后：把做到一半的那一步做完或退回。换下来的如果不是预期的旧文件，就放回原位。
    /// 准备好、还没用上的新内容留着，由后面的 `put` 接着用，最后由 `clean` 删掉。
    pub fn settle(&self, changes: &[Change], undo: bool) -> RequestResult<()> {
        for c in changes {
            let path = Path::new(&c.path);
            let (Some(from), to) = ends(c, undo) else {
                continue;
            };
            let (parent, name) = split(path)?;
            let dir = match self.fs.open_dir(parent) {
                Ok(d) => d,
                // 上级没有了，或变成了别的
                Err(e) if matches!(e.code, ErrorCode::NotFound | ErrorCode::Changed) => continue,
                Err(e) => return Err(e),
            };
            let node = |n: &OsStr| -> RequestResult<Option<Node>> {
                let p = path.with_file_name(n);
                Ok(self
                    .fs
                    .node_in(&dir, &p, 0, &|_| true, &|| None)?
                    .map(|n| n.0))
            };
            let old = temp_name(self.request, OLD, name);
            let new = temp_name(self.request, NEW, name);
            for (temp, how) in [
                (OsStr::new(&old), RenameFlags::NOREPLACE),
                (OsStr::new(&new), RenameFlags::EXCHANGE),
            ] {
                let Some(held) = node(temp)? else { continue };
                if how == RenameFlags::EXCHANGE {
                    // 还没有交换过：里面是准备好的新内容
                    let same_kind = to.filter(|t| t.kind() == from.kind());
                    let now = node(name)?;
                    if !same_kind
                        .zip(now.as_ref())
                        .is_some_and(|(to, now)| now.same(to))
                    {
                        // 换过以后原处又变了，而这份既不是新的也不是旧的：是别人存的，
                        // 改个名字留着，不让 `clean` 删掉
                        let is = |n: Option<&Node>, x: &Node| n.is_some_and(|n| n.same(x));
                        if same_kind.is_some()
                            && !is(same_kind, &held)
                            && !held.same(from)
                            && !is(now.as_ref(), from)
                        {
                            let kept = temp_name(self.request, KEPT, name);
                            self.rename(
                                &dir,
                                temp,
                                OsStr::new(&kept),
                                RenameFlags::NOREPLACE,
                                path,
                            )
                            .map_err(|_| self.stuck(path, temp))?;
                        }
                        continue;
                    }
                }
                if held.same(from) {
                    rustix::fs::unlinkat(&dir, temp, AtFlags::empty())
                        .map_err(|e| io_error("删除", path, e))?;
                } else {
                    self.rename(&dir, temp, name, how, path)
                        .map_err(|_| self.stuck(path, temp))?;
                }
            }
        }
        Ok(())
    }

    /// `settle` 之后，删掉没用上的新内容。
    pub fn clean(&self, changes: &[Change]) {
        for c in changes {
            if let Ok((parent, name)) = split(Path::new(&c.path))
                && let Ok(dir) = self.fs.open_dir(parent)
            {
                let temp = temp_name(self.request, NEW, name);
                let _ = rustix::fs::unlinkat(&dir, temp, AtFlags::empty());
            }
        }
    }

    /// 只更新修改时间；期间被动过的不管。
    pub fn touch(&self, touched: &[(PathBuf, (i64, i64))]) {
        let Source::Upper {
            root,
            snapshot: Some(snapshot),
            ..
        } = &self.source
        else {
            return;
        };
        for (rel, (s, ns)) in touched {
            let path = root.join(rel);
            let _ = split(&path).and_then(|(parent, name)| {
                let dir = self.fs.open_dir(parent)?;
                if self.stat(&dir, name).ok().flatten().map(|s| s.ident) == snapshot.get(rel) {
                    let t = rustix::fs::Timespec {
                        tv_sec: *s,
                        tv_nsec: *ns as _,
                    };
                    let times = rustix::fs::Timestamps {
                        last_access: t,
                        last_modification: t,
                    };
                    let _ = rustix::fs::utimensat(&dir, name, &times, AtFlags::SYMLINK_NOFOLLOW);
                }
                Ok(())
            });
        }
    }
}

fn unsupported(m: &str) -> RequestError {
    RequestError::new(ErrorCode::Unsupported, m)
}

/// 用户自己保护起来的、改了会有别的影响的文件，应用不能改。`swap`：要换成另一个文件。
pub fn can_change(s: &rustix::fs::Stat, swap: bool) -> RequestResult<()> {
    // 安卓共享存储里的文件都算系统的媒体服务的，谁能改由“所有文件”权限决定
    if !cfg!(target_os = "android") && s.st_uid != rustix::process::geteuid().as_raw() {
        return Err(unsupported("这个文件属于别的用户，应用不能改"));
    }
    if s.st_mode & 0o200 == 0 {
        return Err(unsupported("这个文件是只读的，应用不能改"));
    }
    if s.st_mode & 0o111 != 0 {
        return Err(unsupported("这个文件可以执行，应用不能改"));
    }
    if swap && s.st_nlink > 1 {
        return Err(unsupported(
            "这个文件还有别的名字（硬链接），换掉会让它们断开，应用不能换",
        ));
    }
    Ok(())
}

pub(super) fn attributes(f: &File) -> Result<Vec<Vec<u8>>, Errno> {
    let mut buf = vec![0u8; 64 << 10];
    let n = match rustix::fs::flistxattr(f, &mut buf[..]) {
        Err(Errno::NOTSUP) => 0,
        n => n?,
    };
    let names = buf[..n].split(|b| *b == 0).filter(|a| !a.is_empty());
    // macOS 自己记的来源，别的程序写不了
    let ours = names.filter(|a| *a != b"com.apple.provenance");
    Ok(ours.map(<[u8]>::to_vec).collect())
}

/// 让 `new` 的扩展属性（Linux 上包括 ACL）和 `old` 一样。
fn copy_attributes(old: &File, new: &File) -> Result<(), Errno> {
    let value = |f: &File, name: &[u8]| {
        let mut buf = vec![0u8; 64 << 10];
        rustix::fs::fgetxattr(f, name, &mut buf[..]).map(|n| {
            buf.truncate(n);
            buf
        })
    };
    let (names, extra) = (attributes(old)?, attributes(new)?);
    // 新文件可能从目录继承了 ACL
    for a in extra.iter().filter(|a| !names.contains(a)) {
        rustix::fs::fremovexattr(new, &a[..])?;
    }
    for a in &names {
        let want = value(old, a)?;
        if value(new, a).as_ref() != Ok(&want) {
            rustix::fs::fsetxattr(new, &a[..], &want, rustix::fs::XattrFlags::empty())?;
        }
    }
    // macOS 的 ACL 不在扩展属性里（未在 Mac 上验证）
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let (from, to) = (old.as_raw_fd(), new.as_raw_fd());
        // 两个描述符在调用期间都开着，不用 state
        if unsafe { libc::fcopyfile(from, to, std::ptr::null_mut(), libc::COPYFILE_ACL) } != 0 {
            return Err(Errno::PERM);
        }
    }
    Ok(())
}

/// 去掉命令留在文件上的扩展属性和 ACL。去不干净就返回 false，由调用者改用复制。
fn strip_attributes(file: &Path) -> bool {
    let mut buf = vec![0u8; 64 << 10];
    let Ok(n) = rustix::fs::llistxattr(file, &mut buf[..]) else {
        // 文件系统不支持扩展属性
        return true;
    };
    buf[..n]
        .split(|b| *b == 0)
        .filter(|a| a.starts_with(b"user.") || a.starts_with(b"system.posix_acl"))
        .all(|a| rustix::fs::lremovexattr(file, a).is_ok())
}

impl FsActor {
    /// 现在的样子；不存在返回 None。`keep`：内容不超过它就一并读出。
    pub fn node(&self, path: &Path, keep: u64) -> RequestResult<Option<Node>> {
        self.node_with(path, keep, &|_| true, &|| None)
            .map(|n| n.map(|n| n.0))
    }

    /// 同上，但超过 `max` 的不去读（没有内容和校验和），边读边变大也一样。
    pub fn small_node(
        &self,
        path: &Path,
        max: u64,
        stop: &dyn Fn() -> Option<String>,
    ) -> RequestResult<Option<Node>> {
        self.node_with(path, max, &|size| size <= max, stop)
            .map(|n| n.map(|n| n.0))
    }

    /// `read`：这个大小的文件要不要读内容，不读就没有校验和。
    fn node_with(
        &self,
        path: &Path,
        keep: u64,
        read: &dyn Fn(u64) -> bool,
        stop: &dyn Fn() -> Option<String>,
    ) -> RequestResult<Option<(Node, Seen)>> {
        match self.open_dir(split(path)?.0) {
            Ok(dir) => self.node_in(&dir, path, keep, read, stop),
            Err(e) if e.code == ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `dir` 是 `path` 所在的、已经打开的目录。
    fn node_in(
        &self,
        dir: &OwnedFd,
        path: &Path,
        keep: u64,
        read: &dyn Fn(u64) -> bool,
        stop: &dyn Fn() -> Option<String>,
    ) -> RequestResult<Option<(Node, Seen)>> {
        let (_, name) = split(path)?;
        let fail = |e| io_error("读取", path, e);
        let s = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => s,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(fail(e)),
        };
        let now = seen(&s);
        #[allow(clippy::unnecessary_cast)]
        let mode = s.st_mode as u32 & 0o777;
        let node = match file_type(&s) {
            FileType::RegularFile if !read(now.size) => Node::File {
                mode,
                size: now.size,
                sha256: String::new(),
                content: None,
            },
            FileType::RegularFile => {
                let mut f = self.open_file(dir, name, path)?;
                let more = |size| size <= now.size || read(size);
                let (size, sha256, kept) =
                    read_file(&mut f, keep, &more, stop).map_err(RequestError::failed)?;
                Node::File {
                    mode,
                    size,
                    sha256,
                    content: kept.map(content),
                }
            }
            FileType::Symlink => {
                let t = rustix::fs::readlinkat(dir, name, vec![]).map_err(fail)?;
                Node::Symlink {
                    target: t.to_string_lossy().into_owned(),
                }
            }
            FileType::Directory => Node::Dir { mode },
            _ => {
                return Err(RequestError::new(
                    ErrorCode::Unsupported,
                    format!("{} 是特殊文件", path.display()),
                ));
            }
        };
        Ok(Some((node, now)))
    }

    /// 打开普通文件来读；不跟随符号链接，也不会卡在管道上。
    pub fn open_file(&self, dir: &OwnedFd, name: &OsStr, path: &Path) -> RequestResult<File> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let fd = rustix::fs::openat(dir, name, flags, Mode::empty())
            .map_err(|e| io_error("读取", path, e))?;
        let s = rustix::fs::fstat(&fd).map_err(|e| io_error("读取", path, e))?;
        if file_type(&s) != FileType::RegularFile {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                format!("{} 不是普通文件", path.display()),
            ));
        }
        Ok(File::from(fd))
    }
}

fn lost() -> RequestError {
    RequestError::new(ErrorCode::Unsupported, "旧内容太大，当时没有保存")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_stops_when_a_file_keeps_growing_or_nobody_waits() {
        // 永远读不完，像一个不停变大的文件
        let mut endless = std::io::repeat(b'x');
        let max = 1 << 20;
        let (size, sha256, kept) = read_file(&mut endless, max, &|n| n <= max, &|| None).unwrap();
        assert!(size > max && size <= max + (64 << 10));
        assert!(sha256.is_empty() && kept.is_none());
        let stopped = || Some("应用已停用".to_string());
        let e = read_file(&mut endless, max, &|_| true, &stopped).unwrap_err();
        assert!(e.to_string().contains("应用已停用"));
    }
}
