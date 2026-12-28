//! `fs/main` 的另一部分：应用写文件。写新的、在末尾加、整个换掉。
//!
//! 和 agent 的写文件（`edit.rs`）共用改动的格式、写法和撤销，规矩另有一套：
//! 只能写几种纯文本，回复里没有旧内容。

use std::path::Path;

use serde_json::{Value, json};

use super::{
    Cx,
    changes::{Change, Content, Node, Source, Writer, bytes, diff, sha256},
    edit::{MAX_FILE, WriteData, error, write_data},
    fs::{FsActor, aimed, text},
};
use crate::{
    capability::{FsRestoreReply, FsSaveReply, to_value},
    text::{is_invisible, same_name},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 能写的扩展名。只列能写的：会被执行或当成配置的列不全。
const TYPES: &[&str] = &["txt", "md", "markdown", "csv", "tsv", "log"];

/// 扩展名能写，但开发工具会照着装东西、运行，或 coding agent 会听从的名字。
const TOOL_FILES: &[&str] = &[
    "agents.md",
    "agents.override.md",
    "claude.md",
    "claude.local.md",
    "gemini.md",
    "qwen.md",
    "skill.md",
    "copilot-instructions.md",
    "cmakelists.txt",
    "cmakecache.txt",
    "conanfile.txt",
    "meson_options.txt",
];
const TOOL_STARTS: &[&str] = &["requirements", "constraints"];
const TOOL_ENDS: &[&str] = &[".instructions.md", ".prompt.md", ".agent.md"];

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
    let name = same_name(&real.file_name().unwrap_or_default().to_string_lossy());
    if TOOL_FILES.contains(&name.as_str())
        || TOOL_STARTS.iter().any(|s| name.starts_with(s)) && name.ends_with(".txt")
        || TOOL_ENDS.iter().any(|s| name.ends_with(s))
    {
        return deny("开发工具或 coding agent 可能照这个文件里写的去做，应用不能写".into());
    }
    Ok(())
}

/// 预演里写过的文件放在 `Overlay` 的这一栏，不会和应用的 ID 相同。
fn planned_key(real: &Path) -> (String, String) {
    ("\0fs".into(), real.to_string_lossy().into_owned())
}

/// 旧内容。只改 UTF-8 文本：换掉别的会毁掉它，加在末尾会混着两种编码。
fn old_text(node: &Option<Node>) -> RequestResult<Option<&str>> {
    match node {
        None => Ok(None),
        Some(Node::File { mode, .. }) if mode & 0o111 != 0 => {
            Err(error(ErrorCode::Denied, "这个文件可以执行，应用不能改"))
        }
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
    /// 现在的样子；预演里写过的以写过的为准。
    pub(super) fn current(&self, cx: &Cx, real: &Path) -> RequestResult<Option<Node>> {
        if let Some(o) = cx.overlay
            && let Some(v) = o.0.lock().unwrap().get(&planned_key(real))
        {
            return serde_json::from_value(v.clone()).map_err(RequestError::failed);
        }
        self.small_node(real, MAX_FILE, cx.cancelled)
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

    fn plan_save(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        real: &Path,
        missing: usize,
    ) -> RequestResult<(WriteData, Preview)> {
        check_name(real, missing)?;
        let mut before = self.current(cx, real)?;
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
    pub(super) fn planned_save(&self, cx: &Cx, capability: &str, args: &Value, p: &Preview) {
        let Some(o) = cx.overlay else { return };
        let Ok(d) = write_data(&p.data) else { return };
        let Some(file) = d.changes.last() else { return };
        let real = Path::new(&file.path);
        let Ok(before) = self.current(cx, real) else {
            return;
        };
        let new = old_text(&before).and_then(|old| new_text(capability, args, old));
        if let (Ok(new), Some(Node::File { mode, .. })) = (new, &file.after) {
            let node = Node::File {
                mode: *mode,
                size: new.len() as u64,
                sha256: sha256(new.as_bytes()),
                content: Some(Content::Text(new)),
            };
            (o.0.lock().unwrap()).insert(planned_key(real), to_value(&node));
        }
    }

    pub(super) fn execute_save(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        approved: &Preview,
    ) -> RequestResult {
        let d = write_data(&approved.data)?;
        // 按现在的文件重新算一次内容；批准之后变过的话，校验和对不上
        let make = |path: &Path| {
            let now = self.small_node(path, MAX_FILE, cx.cancelled)?;
            new_text(capability, args, old_text(&now)?)
        };
        self.write_new(cx.request_id, &d.changes, &make)?;
        let file = d.changes.last().ok_or(RequestError::failed("没有内容"))?;
        Ok(to_value(&FsSaveReply {
            path: file.path.clone(),
            created: file.before.is_none(),
        }))
    }

    /// 撤销“在末尾加”：没有存原来的内容，去掉后面加的那一段。不是这种改动返回 None。
    pub(super) fn cut_back(&self, request: i64, c: &Change) -> Option<RequestResult> {
        let (
            Some(
                before @ Node::File {
                    size,
                    sha256: old,
                    content: None,
                    ..
                },
            ),
            Some(after @ Node::File { sha256: new, .. }),
        ) = (&c.before, &c.after)
        else {
            return None;
        };
        let path = Path::new(&c.path);
        let changed = |why: &str| error(ErrorCode::Changed, format!("{}：{why}", c.path));
        let cut = || {
            let mut now = match self.small_node(path, MAX_FILE, &|| None)? {
                Some(Node::File {
                    sha256,
                    content: Some(c),
                    ..
                }) if sha256 == *new => bytes(&c).unwrap_or_default(),
                None => return Err(changed("之后被删掉或移走了")),
                _ => return Err(changed("之后又被改过")),
            };
            now.truncate(*size as usize);
            if sha256(&now) != *old {
                return Err(changed("和当时记下的对不上"));
            }
            Writer::new(self, request, Source::Bytes(&now))
                .put(path, Some(after), before)
                .map_err(|e| error(e.code, format!("{}：{}", c.path, e.message)))?;
            Ok(to_value(&FsRestoreReply {
                restored: 1,
                skipped: vec![],
            }))
        };
        Some(cut())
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
