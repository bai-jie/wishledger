//! `fs/main` 的另一部分：应用写文件。写新的、在末尾加、整个换掉。
//!
//! 和 agent 的写文件（`edit.rs`）共用改动的格式、写法和撤销，规矩另有一套：
//! 只能写几种纯文本，回复里没有旧内容。

use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use serde_json::{Value, json};

use super::{
    Cx,
    changes::{Change, Content, Node, can_change, diff, sha256},
    edit::{MAX_FILE, WriteData, error, write_data},
    fs::{FsActor, aimed, chosen_place, file_type, io_error, split, text},
};
use crate::{
    capability::{FsRestoreReply, FsSaveReply, to_value},
    manifest::Scope,
    text::{is_invisible, same_name},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 能写的扩展名。只列能写的：会被执行或当成配置的列不全。
const TYPES: &[&str] = &["txt", "md", "markdown", "csv", "tsv", "log"];

/// 扩展名能写，但开发工具会照着装东西、运行，或 coding agent 会听从的名字。
const TOOL_FILES: &[&str] = &[
    "agent.md",
    "agents.md",
    "agents.override.md",
    "claude.md",
    "claude.local.md",
    "conventions.md",
    "crush.md",
    "gemini.md",
    "qwen.md",
    "warp.md",
    "skill.md",
    "copilot-instructions.md",
    "cmakelists.txt",
    "cmakecache.txt",
    "conanfile.txt",
    "meson_options.txt",
];
const TOOL_ENDS: &[&str] = &[
    ".instructions.md",
    ".prompt.md",
    ".agent.md",
    ".chatmode.md",
];

/// 同一种文件的不同扩展名。
const SAME_TYPES: &[&[&str]] = &[
    &["jpg", "jpeg"],
    &["tif", "tiff"],
    &["htm", "html"],
    &["mpg", "mpeg"],
    &["md", "markdown"],
    &["yml", "yaml"],
];

fn check_tool_name(real: &Path) -> RequestResult<()> {
    let names: Vec<String> = (real.iter().rev())
        .map(|n| same_name(&n.to_string_lossy()))
        .collect();
    let name = names.first().map_or("", String::as_str);
    // 如 dev-requirements.txt、requirements/base.txt
    let packages = name.ends_with(".txt")
        && (["requirements", "constraints"]
            .iter()
            .any(|x| name.contains(x))
            || names[1..].iter().any(|d| d == "requirements"));
    if packages || TOOL_FILES.contains(&name) || TOOL_ENDS.iter().any(|s| name.ends_with(s)) {
        return Err(error(
            ErrorCode::Denied,
            "开发工具或 coding agent 可能照叫这个名字的文件去做，应用不能写，也不能把别的文件改成它",
        ));
    }
    Ok(())
}

/// 应用移动、复制文件时不能改扩展名，也不能换成工具会听从的名字：不然先写成 `.txt` 再改名，
/// 或两个应用配合，就能写出任何类型的文件。
pub(super) fn check_move(from: &Path, to: &Path) -> RequestResult<()> {
    let end = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_lowercase());
    let (a, b) = (end(from), end(to));
    let same = |t: &&&[&str]| {
        [&a, &b]
            .iter()
            .all(|x| x.as_deref().is_some_and(|x| t.contains(&x)))
    };
    if a != b && !SAME_TYPES.iter().any(|t| same(&t)) {
        return Err(error(ErrorCode::Denied, "应用移动、复制文件时不能改扩展名"));
    }
    check_tool_name(to)
}

/// `real` 是实际路径，最后 `missing` 级还不存在。只看名称。
fn check_name(real: &Path, missing: usize) -> RequestResult<()> {
    let deny = |m: String| Err(error(ErrorCode::Denied, m));
    let end = real.extension().map(|e| e.to_ascii_lowercase());
    if !TYPES.iter().any(|t| end.as_deref() == Some(t.as_ref())) {
        let all: Vec<_> = TYPES.iter().map(|t| format!(".{t}")).collect();
        return deny(format!("应用只能写这些类型的文件：{}", all.join("、")));
    }
    // 看不见的字符会让人看错写的是哪个文件
    let new = real.iter().rev().take(missing.max(1));
    if (new.map(|n| n.to_string_lossy())).any(|n| n.chars().any(is_invisible)) {
        return deny("名称里有看不见的字符".into());
    }
    check_tool_name(real)
}

/// 预演里写过的文件放在 `Overlay` 的这一栏，不会和应用的 ID 相同。
fn planned_key(real: &Path) -> (String, String) {
    ("\0fs".into(), real.to_string_lossy().into_owned())
}

/// 旧内容。只改 UTF-8 文本：换掉别的会毁掉它，加在末尾会混着两种编码。
fn old_text(node: &Option<Node>) -> RequestResult<Option<&str>> {
    match node {
        None => Ok(None),
        Some(Node::File { content: None, .. }) => {
            Err(error(ErrorCode::LimitExceeded, "原来的文件超过 1 MB"))
        }
        Some(Node::File {
            content: Some(Content::Text(t)),
            ..
        }) if !t.contains('\0') => Ok(Some(t)),
        Some(Node::File { .. }) => Err(error(
            ErrorCode::Unsupported,
            "原来的文件不是 UTF-8 文本，不能改",
        )),
        Some(_) => Err(error(ErrorCode::Unsupported, "这里不是普通文件")),
    }
}

/// 写完后的全文。先算大小再拼。
fn new_text(capability: &str, args: &Value, old: Option<&str>) -> RequestResult<String> {
    let content = args["content"].as_str().unwrap_or_default();
    let old = match (capability, old) {
        ("fs.create", Some(_)) => {
            return Err(error(ErrorCode::AlreadyExists, "已经有同名的文件"));
        }
        ("fs.append", Some(old)) => old,
        _ => "",
    };
    let line = if old.is_empty() || old.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    if (old.len() + line.len() + content.len()) as u64 > MAX_FILE {
        return Err(error(ErrorCode::LimitExceeded, "写完后文件会超过 1 MB"));
    }
    Ok([old, line, content].concat())
}

/// 新文件、新目录的权限位：最多自己能写、别人能读，而且不比所在的目录宽。
fn new_modes(existing: &Path) -> (u32, u32) {
    use std::os::unix::fs::PermissionsExt;
    let around = std::fs::metadata(existing).map_or(0, |m| m.permissions().mode());
    (around & 0o644 | 0o600, around & 0o755 | 0o700)
}

impl FsActor {
    /// 现在的样子；预演里写过的以写过的为准。超过 `max` 的不带内容。
    pub(super) fn current(&self, cx: &Cx, real: &Path, max: u64) -> RequestResult<Option<Node>> {
        if let Some(o) = cx.overlay
            && let Some(v) = o.0.lock().unwrap().get(&planned_key(real))
        {
            return serde_json::from_value(v.clone()).map_err(RequestError::failed);
        }
        self.small_node(real, max, cx.cancelled)
    }

    pub(super) fn is_planned(&self, cx: &Cx, real: &Path) -> bool {
        (cx.overlay).is_some_and(|o| o.0.lock().unwrap().contains_key(&planned_key(real)))
    }

    pub(super) fn preview_save(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        let path = args["path"].as_str().unwrap_or_default();
        let summary = match capability {
            "fs.create" => format!("新建 {path}"),
            "fs.append" => format!("在 {path} 末尾加内容"),
            _ => format!("把 {path} 整个换成新的内容"),
        };
        let real = self.real(path);
        let shown = match &real {
            Ok((p, _)) => p.to_string_lossy().into_owned(),
            Err(_) => aimed(path, &self.home).to_string_lossy().into_owned(),
        };
        real.and_then(|(real, missing)| self.plan_save(cx, capability, args, &real, missing))
            .map(|(d, p)| Preview {
                summary: summary.clone(),
                data: to_value(&d),
                ..p
            })
            .unwrap_or_else(|e| Preview::failed(&summary, e))
            .resources(vec![Resource::Path(shown)])
    }

    /// `real` 在哪几个选定的文件夹里。
    pub(super) fn chosen_around(&self, cx: &Cx, capability: &str, real: &Path) -> Vec<PathBuf> {
        let folders = match cx.app.and_then(|a| a.permissions.get(capability)) {
            Some(Scope::Folders(f)) => f.as_slice(),
            _ => &[],
        };
        (folders.iter())
            .map(|f| chosen_place(f, &self.home))
            .filter(|f| real.starts_with(f))
            .collect()
    }

    /// 选的文件夹自己要在：改了名、磁盘没有接上时，不能悄悄另建一个。
    pub(super) fn check_chosen_exists(
        &self,
        cx: &Cx,
        capability: &str,
        real: &Path,
    ) -> RequestResult<()> {
        let around = self.chosen_around(cx, capability, real);
        match around.first() {
            Some(f) if !around.iter().any(|f| f.is_dir()) => {
                Err(io_error("打开目录", f, rustix::io::Errno::NOENT))
            }
            _ => Ok(()),
        }
    }

    /// 已有的文件能不能改：是不是自己的、只读的、可以执行的等。
    fn check_own(&self, capability: &str, real: &Path) -> RequestResult<()> {
        let (dir, name) = split(real)?;
        let dir = match self.open_dir(dir) {
            Err(e) if e.code == ErrorCode::NotFound => return Ok(()),
            dir => dir?,
        };
        match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) if file_type(&s) == FileType::RegularFile => {
                can_change(&s, capability == "fs.replace")
            }
            _ => Ok(()), // 不存在的、不是文件的，后面会看
        }
    }

    fn plan_save(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        real: &Path,
        missing: usize,
    ) -> RequestResult<(WriteData, Preview)> {
        check_name(real, missing)?;
        if capability == "fs.replace"
            && (real.extension()).is_some_and(|e| e.eq_ignore_ascii_case("log"))
        {
            let m = "别的程序可能正开着 .log 往里写，只能新建或在末尾加，不能整个换掉";
            return Err(error(ErrorCode::Denied, m));
        }
        self.check_chosen_exists(cx, capability, real)?;
        if capability != "fs.create" {
            self.check_own(capability, real)?;
        }
        let mut before = self.current(cx, real, MAX_FILE)?;
        let old = old_text(&before)?;
        let new = new_text(capability, args, old)?;
        let name = real.file_name().unwrap_or_default().to_string_lossy();
        let (diff, complete) = diff(
            &name,
            Some(old.unwrap_or_default().as_bytes()),
            Some(new.as_bytes()),
        );
        let existing = real.ancestors().nth(missing.max(1)).unwrap_or(real);
        let (file_mode, dir_mode) = new_modes(existing);
        let mode = match &before {
            Some(Node::File { mode, .. }) => *mode,
            _ => file_mode,
        };
        let mut changes = vec![];
        for dir in real.ancestors().skip(1).take(missing.saturating_sub(1)) {
            changes.insert(
                0,
                Change {
                    path: text(dir)?,
                    before: None,
                    after: Some(Node::Dir { mode: dir_mode }),
                },
            );
        }
        let created = before.is_none();
        let was = match &mut before {
            Some(Node::File {
                sha256, content, ..
            }) => {
                // 原来的都还在文件里，撤销时去掉后面加的就行
                if capability == "fs.append" {
                    *content = None;
                }
                Some(sha256.clone())
            }
            _ => None,
        };
        changes.push(Change {
            path: text(real)?,
            before,
            after: Some(Node::File {
                mode,
                size: new.len() as u64,
                sha256: sha256(new.as_bytes()),
                content: None,
            }),
        });
        let reply = FsSaveReply {
            path: text(real)?,
            created,
        };
        let folder = real.parent().unwrap_or(Path::new("/")).display();
        let mut p = Preview::ok("", format!("{capability} {folder}"), to_value(&reply));
        p.check = json!({"path": reply.path, "before": was});
        p.detail = diff.clone();
        p.truncated = !complete;
        let data = WriteData {
            changes,
            diff,
            undo: false,
        };
        Ok((data, p))
    }

    /// 预演里“写过”了：同一次预演后面的读和写要看得到。
    /// 返回内存里多了多少字节。
    pub(super) fn planned_save(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        p: &Preview,
    ) -> usize {
        let Some(o) = cx.overlay else { return 0 };
        let Ok(d) = write_data(&p.data) else { return 0 };
        let Some(file) = d.changes.last() else {
            return 0;
        };
        let real = Path::new(&file.path);
        let planned = self.is_planned(cx, real);
        let Ok(before) = self.current(cx, real, MAX_FILE) else {
            return 0;
        };
        let was = match &before {
            Some(Node::File { size, .. }) if planned => *size,
            _ => 0,
        };
        let new = old_text(&before).and_then(|old| new_text(capability, args, old));
        if let (Ok(new), Some(Node::File { mode, .. })) = (new, &file.after) {
            let size = new.len() as u64;
            let node = Node::File {
                mode: *mode,
                size,
                sha256: sha256(new.as_bytes()),
                content: Some(Content::Text(new)),
            };
            (o.0.lock().unwrap()).insert(planned_key(real), to_value(&node));
            return size.saturating_sub(was) as usize;
        }
        0
    }

    pub(super) fn execute_save(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        approved: &Preview,
    ) -> RequestResult {
        let d = write_data(&approved.data)?;
        let file = d.changes.last().ok_or(RequestError::failed("没有内容"))?;
        if capability == "fs.append" && file.before.is_some() {
            self.append(cx, file, args)?;
        } else {
            // 按现在的文件重新算一次内容；批准之后变过的话，校验和对不上
            let make = |path: &Path| {
                let now = self.small_node(path, MAX_FILE, cx.cancelled)?;
                new_text(capability, args, old_text(&now)?)
            };
            self.write_new(cx.request_id, &d.changes, &make, Some(&self.noting(cx)))?;
        }
        Ok(to_value(&FsSaveReply {
            path: file.path.clone(),
            created: file.before.is_none(),
        }))
    }

    /// 在原来的文件上加，不换成另一个文件：别的程序可能正开着它往里写。
    fn append(&self, cx: &Cx, c: &Change, args: &Value) -> RequestResult<()> {
        let path = Path::new(&c.path);
        let (Some(Node::File { sha256: old, .. }), Some(Node::File { sha256: new, .. })) =
            (&c.before, &c.after)
        else {
            return Err(RequestError::failed("没有内容"));
        };
        let changed = || error(ErrorCode::Changed, format!("{} 之后又被改过", c.path));
        let (mut file, was) = self.open_own(path)?;
        if sha256(&was) != *old {
            return Err(changed());
        }
        let was = String::from_utf8(was).map_err(|_| changed())?;
        let text = new_text("fs.append", args, Some(&was))?;
        if sha256(text.as_bytes()) != *new {
            return Err(changed());
        }
        let size = was.len() as u64;
        let before = rustix::fs::fstat(&file).map_err(|e| io_error("写入", path, e))?;
        let mut left = &text.as_bytes()[was.len()..];
        let mut write = || {
            while !left.is_empty() {
                match file.write(left) {
                    Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
                    Ok(n) => left = &left[n..],
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            file.sync_all()
        };
        let written = write();
        self.note_changed(cx, path, &file, &before);
        if let Err(e) = written {
            // 如磁盘满：去掉写了一半的。期间别的程序也写过就不动
            let done = (text.len() - left.len()) as u64;
            if file.metadata().is_ok_and(|m| m.len() == done) {
                let _ = file.set_len(size).and_then(|_| file.sync_all());
                self.note_changed(cx, path, &file, &before);
            }
            return Err(RequestError::failed(format!("{}：{e}", c.path)));
        }
        // 有的编辑器存盘时会换成另一个文件，那样就加到了旧的上
        let now = std::fs::symlink_metadata(path).map(|m| (m.dev(), m.ino()));
        match (now, file.metadata()) {
            (Ok(now), Ok(m)) if now == (m.dev(), m.ino()) => Ok(()),
            _ => Err(changed()),
        }
    }

    /// 在原处改过了。文件是应用刚放的时，看着文件夹的应用认的是改之前的样子，要换成现在的。
    /// 记不上最多是多启动它一次，不算失败。
    fn note_changed(&self, cx: &Cx, path: &Path, file: &File, before: &rustix::fs::Stat) {
        if let Ok(now) = rustix::fs::fstat(file) {
            let _ = self.noting(cx)(path, &now, Some(before));
        }
    }

    /// 打开应用能改的文件，在原处加或截短；连同现在的内容。
    fn open_own(&self, path: &Path) -> RequestResult<(File, Vec<u8>)> {
        let (dir, name) = split(path)?;
        let dir = self.open_dir(dir)?;
        let flags =
            OFlags::RDWR | OFlags::APPEND | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let fail = |e| io_error("写入", path, e);
        let s = rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(fail)?;
        if file_type(&s) != FileType::RegularFile {
            return Err(error(ErrorCode::Unsupported, "这里不是普通文件"));
        }
        can_change(&s, false)?;
        let fd = rustix::fs::openat(&dir, name, flags, Mode::empty()).map_err(fail)?;
        let now = rustix::fs::fstat(&fd).map_err(fail)?;
        if (now.st_dev, now.st_ino) != (s.st_dev, s.st_ino) {
            let m = format!("{} 之后又被改过", path.display());
            return Err(error(ErrorCode::Changed, m));
        }
        let mut file = File::from(fd);
        let mut content = vec![];
        (&mut file)
            .take(MAX_FILE + 1)
            .read_to_end(&mut content)
            .map_err(RequestError::failed)?;
        if content.len() as u64 > MAX_FILE {
            return Err(error(ErrorCode::LimitExceeded, "原来的文件超过 1 MB"));
        }
        Ok((file, content))
    }

    /// 撤销“在末尾加”：没有存原来的内容，在原处去掉后面加的那一段。不是这种改动返回 None。
    pub(super) fn cut_back(&self, cx: &Cx, c: &Change) -> Option<RequestResult> {
        let (
            Some(Node::File {
                size,
                sha256: old,
                content: None,
                ..
            }),
            Some(Node::File { sha256: new, .. }),
        ) = (&c.before, &c.after)
        else {
            return None;
        };
        let changed = |why: &str| error(ErrorCode::Changed, format!("{}：{why}", c.path));
        let cut = || {
            let (file, now) = self
                .open_own(Path::new(&c.path))
                .map_err(|e| match e.code {
                    ErrorCode::NotFound => changed("之后被删掉或移走了"),
                    code => error(code, format!("{}：{}", c.path, e.message)),
                })?;
            if sha256(&now) != *new {
                return Err(changed("之后又被改过"));
            }
            if now.get(..*size as usize).map(sha256).as_ref() != Some(old) {
                return Err(changed("和当时记下的对不上"));
            }
            // 读完之后别的程序又写了的，不能截掉
            if !file.metadata().is_ok_and(|m| m.len() == now.len() as u64) {
                return Err(changed("之后又被改过"));
            }
            let before = rustix::fs::fstat(&file).map_err(RequestError::failed)?;
            (file.set_len(*size).and_then(|_| file.sync_all())).map_err(RequestError::failed)?;
            self.note_changed(cx, Path::new(&c.path), &file, &before);
            Ok(to_value(&FsRestoreReply {
                restored: 1,
                skipped: vec![],
            }))
        };
        Some(cut())
    }

    /// 崩溃在“在末尾加”的途中：确实只写了我们要加的前一半，就去掉它。
    pub(super) fn drop_partial(&self, cx: &Cx, data: &Value) {
        let half = || -> Option<()> {
            let d = write_data(data).ok().filter(|d| !d.undo)?;
            let c = d.changes.last()?;
            let Some(Node::File {
                size,
                sha256: old,
                content: None,
                ..
            }) = &c.before
            else {
                return None;
            };
            let (file, now) = self.open_own(Path::new(&c.path)).ok()?;
            let was = now.get(..*size as usize)?;
            if now.len() == was.len() || sha256(was) != *old {
                return None;
            }
            let request = cx.core.store.record(cx.request_id).ok()??;
            let args = cx.core.store.resolve(&request, "/args").ok()?;
            let was = std::str::from_utf8(was).ok()?;
            let whole = new_text("fs.append", &args, Some(was)).ok()?;
            if now.len() < whole.len() && whole.as_bytes().starts_with(&now) {
                file.set_len(*size).and_then(|_| file.sync_all()).ok()?;
            }
            Some(())
        };
        half();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_text_that_nothing_obeys_can_be_written() {
        let ok = |p: &str| check_name(Path::new(p), 0).is_ok();
        for p in [
            "/h/a.txt",
            "/h/总结.MD",
            "/h/a.b.csv",
            "/h/README.md",
            "/h/x.sh.txt",
        ] {
            assert!(ok(p), "{p}");
        }
        for p in [
            "/h/a",
            "/h/a.sh",
            "/h/a.desktop",
            "/h/a.html",
            "/h/a.svg",
            "/h/package.json",
            "/h/a.txt.",
            "/h/a.txt ",
            "/h/Makefile",
            "/h/txt",
            "/h/.txt",
            "/h/CLAUDE.md",
            "/h/ＡＧＥＮＴＳ.md",
            "/h/SKILL.md",
            "/h/x.instructions.md",
            "/h/requirements-dev.txt",
            "/h/dev-requirements.txt",
            "/h/requirements/base.txt",
            "/h/CMakeLists.txt",
            "/h/a\u{202e}b.txt",
            "/h/a\nb.txt",
        ] {
            assert!(!ok(p), "{p}");
        }
        // 已有的目录名是用户的事，新建的不行
        let p = Path::new("/h/a\u{200b}/b/c.txt");
        assert!(check_name(p, 1).is_ok() && check_name(p, 3).is_err());
    }

    #[test]
    fn moving_cannot_change_what_a_file_is() {
        let ok = |a: &str, b: &str| check_move(Path::new(a), Path::new(b)).is_ok();
        for (a, b) in [
            ("/h/a.txt", "/h/子/b.TXT"),
            ("/h/a.jpeg", "/h/a.jpg"),
            ("/h/a", "/h/b"),
            ("/h/x.py", "/h/y.py"),
        ] {
            assert!(ok(a, b), "{a} {b}");
        }
        for (a, b) in [
            ("/h/a.txt", "/h/a.sh"),
            ("/h/a.txt", "/h/Makefile"),
            ("/h/x.py", "/h/x.txt"),
            ("/h/a", "/h/a.txt"),
            ("/h/a.jpg", "/h/a.html"),
            ("/h/a.md", "/h/CLAUDE.md"),
            ("/h/a.txt", "/h/requirements/a.txt"),
        ] {
            assert!(!ok(a, b), "{a} {b}");
        }
    }

    #[test]
    fn appending_starts_on_a_new_line_and_checks_the_size_first() {
        let add = |old, content: &str| new_text("fs.append", &json!({"content": content}), old);
        assert_eq!(add(None, "一").unwrap(), "一");
        assert_eq!(add(Some(""), "一").unwrap(), "一");
        assert_eq!(add(Some("一"), "二").unwrap(), "一\n二");
        assert_eq!(add(Some("一\n"), "二\n").unwrap(), "一\n二\n");
        let max = "x".repeat(MAX_FILE as usize);
        assert!(add(None, &max).is_ok());
        assert_eq!(
            add(Some("a"), &max[1..]).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
    }
}
