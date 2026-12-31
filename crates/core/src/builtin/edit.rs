//! `fs/main` 的另一部分：读、写、改工作目录里的文本文件。写和改只有 agent 能用，
//! 应用写文件在 `save.rs`。

use std::{
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Cx, FileRead, Reconciled,
    changes::{
        Change, Content, Node, Placing, Source, Writer, bytes, content, diff, protected, sha256,
    },
    encoding,
    fs::{FsActor, absolute, aimed, resolve, text},
    repository,
};
use crate::{
    capability::{
        FsEditArgs, FsReadArgs, FsReadImageArgs, FsReadImageReply, FsReadRawReply, FsReadReply,
        FsRestoreReply, FsWriteArgs, FsWriteReply, TextEncoding, file_content, parse, to_value,
    },
    contract_value::unbase64,
    picking::{self, Pick},
    picture,
    text::clip,
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 能读写的文件大小。
pub(crate) const MAX_FILE: u64 = 1 << 20;
/// 能原样读的文件大小：写成 base64 会大三分之一，要放得进一条 4 MB 的消息。
pub(crate) const MAX_RAW: u64 = 3_000_000;

/// 执行、撤销和核对都用它。
#[derive(Serialize, Deserialize)]
pub(super) struct WriteData {
    /// 先是新建的目录，最后是文件
    pub changes: Vec<Change>,
    pub diff: String,
    /// 这是在撤销
    #[serde(default)]
    pub undo: bool,
}

pub(super) fn error(code: ErrorCode, m: impl Into<String>) -> RequestError {
    RequestError::new(code, m)
}

pub(super) fn too_much(cx: &Cx) -> RequestError {
    let max = cx.core.limits().file_bytes >> 20;
    error(
        ErrorCode::LimitExceeded,
        format!("这次运行读到的文件内容超过 {max} MB"),
    )
}

/// 替换后的全文。先算出有多长再生成：原文很短、出现很多次时，结果可以大到用光内存。
fn replaced(old: &str, a: &FsEditArgs) -> RequestResult<String> {
    let n = match old.matches(&a.old_text).count() {
        0 => return Err(error(ErrorCode::NotFound, "文件里没有这段原文")),
        n if n > 1 && !a.replace_all => {
            return Err(error(
                ErrorCode::InvalidArgs,
                format!("这段原文出现了 {n} 次，请多带一些上下文，或设 replace_all"),
            ));
        }
        n => n,
    };
    // 换掉的几处互不重叠，加起来不会比原文长
    let kept = old.len() - n * a.old_text.len();
    let size = (n.checked_mul(a.new_text.len())).and_then(|x| x.checked_add(kept));
    if size.is_none_or(|s| s as u64 > MAX_FILE) {
        return Err(too_long());
    }
    Ok(old.replace(&a.old_text, &a.new_text))
}

fn too_long() -> RequestError {
    error(ErrorCode::LimitExceeded, "文件不能超过 1 MB")
}

pub(super) fn write_data(v: &Value) -> RequestResult<WriteData> {
    serde_json::from_value(v.clone()).map_err(RequestError::failed)
}

fn summary(capability: &str, path: &str, args: &Value) -> String {
    let verb = match capability {
        "fs.read" => "读取",
        "fs.read_raw" => "原样读取",
        "fs.read_image" => "看图片",
        "fs.write" => "写入",
        _ => "修改",
    };
    let page = match args["page"].as_u64() {
        Some(n) if capability == "fs.read_image" => format!(" 第 {n} 页"),
        _ => String::new(),
    };
    format!("{verb} {path}{page}")
}

/// 那一下当场选的文件。
fn picked<'a>(cx: &'a Cx, field: &str) -> RequestResult<&'a Pick> {
    let all = cx.picked.as_ref().ok_or(error(
        ErrorCode::Denied,
        "当场选的文件只有选了、提交的那一次能读，以后要用就再选一次",
    ))?;
    all.get(field).ok_or_else(|| {
        let field = clip(field, 100);
        error(ErrorCode::NotFound, format!("字段 {field} 没有选文件"))
    })
}

/// 读当场选的文件。涉及的资源只有文件名：放在哪里，系统也不知道。
pub(super) fn preview_picked(cx: &Cx, capability: &str, field: &str, args: &Value) -> Preview {
    match picked(cx, field) {
        Ok(p) => {
            let what = summary(capability, &format!("你选的 {}", p.name), args);
            let behavior = format!("{capability} 当场选的文件");
            let mut out = Preview::ok(what, behavior, Value::Null);
            out.data = args["path"].clone();
            out.resources(vec![Resource::Picked(p.name.clone())])
        }
        Err(e) => Preview::failed(summary(capability, "你当场选的文件", args), e)
            .resources(vec![Resource::Picked(String::new())]),
    }
}

impl FsActor {
    /// 实际路径（跟随符号链接）和末尾不存在的级数。
    pub(super) fn real(&self, path: &str) -> RequestResult<(PathBuf, usize)> {
        let p = absolute(path, &self.home)?;
        resolve(&p).map_err(|e| {
            error(
                ErrorCode::NotFound,
                format!("解析路径 {}：{e}", p.display()),
            )
        })
    }

    pub(super) fn preview_file(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        let path = args["path"].as_str().unwrap_or_default();
        let summary = summary(capability, path, args);
        let real = self.real(path);
        let resource = match &real {
            Ok((p, _)) => p.to_string_lossy().into_owned(),
            Err(_) => aimed(path, &self.home).to_string_lossy().into_owned(),
        };
        let r = real.and_then(|(real, missing)| {
            if file_content(capability).is_some() {
                if missing > 0 && !self.is_planned(cx, &real) {
                    return Err(error(ErrorCode::NotFound, format!("{path} 不存在")));
                }
                // agent 本来就在工作目录里到处读，不标“第一次出现”
                let behavior = match (cx.session, real.parent()) {
                    (None, Some(d)) => format!("{capability} {}", d.display()),
                    _ => String::new(),
                };
                let mut p = Preview::ok(&summary, behavior, Value::Null);
                p.data = Value::String(text(&real)?);
                return Ok(p);
            }
            let session = cx
                .session
                .ok_or(error(ErrorCode::Denied, "只有 agent 能写文件"))?;
            let rel = real
                .strip_prefix(&session.workdir)
                .map_err(|_| error(ErrorCode::Denied, format!("{path} 不在工作目录里")))?;
            if let Some(why) = protected(&session.workdir, rel, false) {
                return Err(error(ErrorCode::Denied, format!("{path} {why}")));
            }
            let (new, before) = self.new_content(cx, capability, args, &real)?;
            let old = match &before {
                Some(Node::File {
                    content: Some(c), ..
                }) => match c {
                    Content::Text(t) => Some(t.as_bytes()),
                    Content::Hex(_) => None,
                },
                Some(_) => None,
                None => Some(&b""[..]),
            };
            let (d, complete) = diff(&rel.to_string_lossy(), old, Some(new.as_bytes()));
            let mode = match &before {
                Some(Node::File { mode, .. }) => *mode,
                _ => 0o644,
            };
            let mut changes = vec![];
            let mut dir = real.parent();
            for _ in 1..missing.max(1) {
                let Some(p) = dir else { break };
                changes.insert(
                    0,
                    Change {
                        path: text(p)?,
                        before: None,
                        after: Some(Node::Dir { mode: 0o755 }),
                    },
                );
                dir = p.parent();
            }
            let created = before.is_none();
            changes.push(Change {
                path: text(&real)?,
                before,
                after: Some(Node::File {
                    mode,
                    size: new.len() as u64,
                    sha256: sha256(new.as_bytes()),
                    content: None,
                }),
            });
            let start = |_: &Path| Some(new.as_bytes().to_vec());
            if !repository::find(&session.workdir, &changes, &start).is_empty() {
                return Err(error(
                    ErrorCode::Denied,
                    format!("{path} {}", repository::WHY),
                ));
            }
            let reply = FsWriteReply {
                path: text(&real)?,
                created,
                diff: d.clone(),
            };
            let folder = real
                .parent()
                .unwrap_or(Path::new("/"))
                .display()
                .to_string();
            let mut p = Preview::ok(&summary, format!("fs.write {folder}"), to_value(&reply));
            p.detail = d.clone();
            p.truncated = !complete;
            p.data = to_value(&WriteData {
                changes,
                diff: d,
                undo: false,
            });
            Ok(p)
        });
        r.unwrap_or_else(|e| Preview::failed(&summary, e))
            .resources(vec![Resource::Path(resource)])
    }

    /// 写完后的全文，和现在的样子。
    fn new_content(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        real: &Path,
    ) -> RequestResult<(String, Option<Node>)> {
        let before = self.small_node(real, MAX_FILE, cx.cancelled)?;
        let old = match &before {
            None => None,
            Some(Node::File {
                content: Some(c), ..
            }) => match c {
                Content::Text(t) => Some(t.clone()),
                // 可以整个覆盖，但不能按文字修改
                Content::Hex(_) => None,
            },
            Some(Node::File { .. }) => {
                return Err(error(ErrorCode::LimitExceeded, "文件超过 1 MB"));
            }
            Some(_) => return Err(error(ErrorCode::Unsupported, "这里不是普通文件")),
        };
        let new = if capability == "fs.write" {
            parse::<FsWriteArgs>(args)?.content
        } else {
            let a: FsEditArgs = parse(args)?;
            let old = old.ok_or(error(ErrorCode::NotFound, "文件不存在，或不是文本文件"))?;
            replaced(&old, &a)?
        };
        if new.len() as u64 > MAX_FILE {
            return Err(too_long());
        }
        Ok((new, before))
    }

    pub(super) fn execute_file(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        approved: &Preview,
    ) -> RequestResult {
        if capability == "fs.read" {
            return self.read(cx, args, approved.data.as_str().unwrap_or_default());
        }
        let d = write_data(&approved.data)?;
        let make = |path: &Path| Ok(self.new_content(cx, capability, args, path)?.0);
        self.write_new(cx.request_id, &d.changes, &make, None)?;
        let file = d.changes.last().ok_or(RequestError::failed("没有内容"))?;
        Ok(to_value(&FsWriteReply {
            path: file.path.clone(),
            created: file.before.is_none(),
            diff: d.diff,
        }))
    }

    /// 写一个文件，连同要新建的目录。`make`：按现在的文件重新算一次内容；`keep` 见 `Writer`。
    pub(super) fn write_new(
        &self,
        request: i64,
        changes: &[Change],
        make: &dyn Fn(&Path) -> RequestResult<String>,
        keep: Option<Placing>,
    ) -> RequestResult<()> {
        let (file, dirs) = changes
            .split_last()
            .ok_or(RequestError::failed("没有内容"))?;
        let path = Path::new(&file.path);
        let after = file
            .after
            .as_ref()
            .ok_or(RequestError::failed("没有内容"))?;
        // 批准之后变过的话，校验和对不上
        let new = make(path)?;
        if !matches!(after, Node::File { sha256: s, .. } if *s == sha256(new.as_bytes())) {
            return Err(error(
                ErrorCode::Changed,
                format!("{} 之后又被改过", file.path),
            ));
        }
        let mut writer = Writer::new(self, request, Source::Bytes(new.as_bytes()));
        writer.keep = keep;
        let made = writer.apply(dirs, false);
        // 目录可能刚被别的请求建好；真有问题时下面打开会失败
        if let Err(e) = writer.put(path, file.before.as_ref(), after) {
            self.remove_empty_dirs(&made.done);
            return Err(e);
        }
        Ok(())
    }

    /// 整个文件的大小、校验和、内容。`fs.read`、`fs.read_raw`、`fs.read_image` 都只从这里读。
    fn whole(
        &self,
        cx: &Cx,
        real: &str,
        max: u64,
        too_big: &str,
    ) -> RequestResult<(u64, String, Content)> {
        // 实际路径都以 `/` 开头，不会混
        if let Some(field) = real.strip_prefix(picking::PREFIX) {
            let p = picked(cx, field)?;
            if p.bytes.len() as u64 > max {
                return Err(error(ErrorCode::LimitExceeded, too_big));
            }
            let all = content(p.bytes.clone());
            return Ok((p.bytes.len() as u64, sha256(&p.bytes), all));
        }
        match self.current(cx, Path::new(real), max)? {
            Some(Node::File {
                size,
                sha256,
                content: Some(c),
                ..
            }) => Ok((size, sha256, c)),
            Some(Node::File { .. }) => Err(error(ErrorCode::LimitExceeded, too_big)),
            Some(_) => Err(error(ErrorCode::Unsupported, "不是普通文件")),
            None => Err(error(ErrorCode::NotFound, "文件不存在")),
        }
    }

    fn read(&self, cx: &Cx, args: &Value, real: &str) -> RequestResult {
        let a: FsReadArgs = parse(args)?;
        let (size, sum, raw) = self.whole(cx, real, MAX_FILE, "文件超过 1 MB")?;
        // agent 会接着改文件，写回去的是 UTF-8，所以只让它读 UTF-8 的
        let (content, encoding) = if cx.session.is_some() {
            if a.encoding.is_some() {
                return Err(error(ErrorCode::Unsupported, "只有应用能写明编码"));
            }
            match raw {
                Content::Text(t) if !t.contains('\0') => (t, TextEncoding::Utf8),
                _ => return Err(error(ErrorCode::Unsupported, "不是 UTF-8 文本文件")),
            }
        } else {
            // 已经超过就不必再认编码
            if cx.file_bytes.load(Ordering::Relaxed) > cx.core.limits().file_bytes {
                return Err(too_much(cx));
            }
            let raw = bytes(&raw).ok_or(RequestError::failed("读到的内容不完整"))?;
            encoding::decode(&raw, a.encoding).inspect_err(|_| {
                // 认不出也花了时间，一样计入
                cx.file_bytes.fetch_add(size, Ordering::Relaxed);
            })?
        };
        let whole = content.len() as u64;
        let total = content.lines().count();
        let from = a.first_line.unwrap_or(1).max(1) as usize;
        // 应用不会想到要接着读，悄悄少给会让它得出错的结果
        let all = if cx.session.is_some() { 2000 } else { u32::MAX };
        let count = a.lines.unwrap_or(all) as usize;
        let content = if from == 1 && count >= total {
            content
        } else {
            content
                .split_inclusive('\n')
                .skip(from - 1)
                .take(count)
                .collect()
        };
        if cx.session.is_none() {
            // 按原文件算；只要其中几行时按比例
            let new = (size * content.len() as u64).div_ceil(whole.max(1));
            let new = if content.len() as u64 == whole {
                size
            } else {
                new
            };
            if cx.file_bytes.fetch_add(new, Ordering::Relaxed) + new > cx.core.limits().file_bytes {
                return Err(too_much(cx));
            }
            let _ = cx.read.set(FileRead {
                size,
                sha256: sum,
                shrunk: None,
                partial: false,
            });
        }
        Ok(to_value(&FsReadReply {
            content,
            total_lines: total as u32,
            encoding,
        }))
    }

    /// 只给应用用；agent 没有这种能力。
    pub(super) fn read_raw(&self, cx: &Cx, real: &str) -> RequestResult {
        if cx.file_bytes.load(Ordering::Relaxed) > cx.core.limits().file_bytes {
            return Err(too_much(cx));
        }
        let (size, sum, raw) = self.whole(cx, real, MAX_RAW, "文件超过 3 MB")?;
        let raw = bytes(&raw).ok_or(RequestError::failed("读到的内容不完整"))?;
        if cx.file_bytes.fetch_add(size, Ordering::Relaxed) + size > cx.core.limits().file_bytes {
            return Err(too_much(cx));
        }
        let _ = cx.read.set(FileRead {
            size,
            sha256: sum,
            shrunk: None,
            partial: false,
        });
        Ok(to_value(&FsReadRawReply {
            data: base64(&raw),
            size,
        }))
    }

    /// 原文件的大小、校验和，和缩小后的。应用读图片、在界面里显示图片都经过这里。
    pub(crate) fn shrunk(
        &self,
        cx: &Cx,
        real: &str,
        page: Option<u32>,
        longest: u32,
        most: u64,
    ) -> RequestResult<(u64, String, picture::Shrunk)> {
        let _turn = picture::turn(cx.cancelled)?;
        let (size, sum, raw) = self.whole(cx, real, picture::MAX_FILE, "文件超过 20 MB")?;
        let raw = bytes(&raw).ok_or(RequestError::failed("读到的内容不完整"))?;
        let helper = cx.core.options.helper.as_ref();
        let r = picture::shrink(helper, &raw, page, longest, most, cx.cancelled)?;
        Ok((size, sum, r))
    }

    /// 只给应用用。合计按应用拿到的算，不按原文件：手机照片一张就有几 MB。
    pub(super) fn read_image(&self, cx: &Cx, args: &Value, real: &str) -> RequestResult {
        let a: FsReadImageArgs = parse(args)?;
        let limits = cx.core.limits();
        if cx.file_bytes.load(Ordering::Relaxed) > limits.file_bytes {
            return Err(too_much(cx));
        }
        let (size, sum, r) =
            self.shrunk(cx, real, a.page, picture::LONGEST, limits.picture_bytes)?;
        let small = unbase64(&r.data).ok_or(RequestError::failed("读到的内容不完整"))?;
        let new = small.len() as u64;
        if cx.file_bytes.fetch_add(new, Ordering::Relaxed) + new > limits.file_bytes {
            return Err(too_much(cx));
        }
        let _ = cx.read.set(FileRead {
            size,
            sha256: sum,
            shrunk: Some(sha256(&small)),
            partial: r.missing.told().is_some(),
        });
        Ok(to_value(&FsReadImageReply {
            data: r.data,
            width: r.width,
            height: r.height,
            original_width: r.original_width,
            original_height: r.original_height,
            page_count: r.page_count,
            not_drawn: r.missing.told(),
        }))
    }

    pub(super) fn preview_restore(&self, done: &Value) -> RequestResult<Preview> {
        let d = write_data(done)?;
        let file = d.changes.last().ok_or(RequestError::failed("没有内容"))?;
        let path = self.shown(&file.path);
        let what = if file.lost() {
            format!("去掉加在 {path} 末尾的内容")
        } else if file.before.is_some() {
            format!("把 {path} 恢复成原来的内容")
        } else {
            format!("删除新建的 {path}")
        };
        let mut p =
            Preview::ok(what, "", Value::Null).resources(vec![Resource::Path(file.path.clone())]);
        p.data = done.clone();
        p.data["undo"] = Value::Bool(true);
        Ok(p)
    }

    pub(super) fn execute_restore(&self, cx: &Cx, undo: &Preview, app: bool) -> RequestResult {
        let changes = write_data(&undo.data)?.changes;
        if let Some(r) = changes.last().and_then(|c| self.cut_back(cx, c)) {
            return r;
        }
        let noted = self.noting(cx);
        restore(self, cx.request_id, &changes, app.then_some(&noted))
    }

    pub(super) fn reconcile_file(
        &self,
        request: i64,
        capability: &str,
        data: &Value,
    ) -> Reconciled {
        if file_content(capability).is_some() {
            return Reconciled::NotExecuted;
        }
        let Ok(d) = write_data(data) else {
            return Reconciled::Unknown;
        };
        let Some(file) = d.changes.last() else {
            return Reconciled::Unknown;
        };
        let writer = Writer::new(self, request, Source::Saved);
        if writer.settle(&d.changes, d.undo).is_err() {
            return Reconciled::Unknown;
        }
        writer.clean(&d.changes);
        let now = match self.node(Path::new(&file.path), 0) {
            Ok(n) => n,
            Err(_) => return Reconciled::Unknown,
        };
        let is = |want: &Option<Node>| match (&now, want) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same(b),
            _ => false,
        };
        // 崩溃在建好目录之后、写文件之前，或撤销时删了文件、还没删目录
        let remove_dirs = || {
            if file.before.is_none() {
                let dirs = d.changes.iter().filter(|c| c.before.is_none());
                self.remove_empty_dirs(&dirs.map(|c| c.path.clone()).collect::<Vec<_>>());
            }
        };
        if d.undo {
            return if is(&file.before) {
                remove_dirs();
                Reconciled::Succeeded(serde_json::json!({"restored": 1, "skipped": []}))
            } else if is(&file.after) {
                Reconciled::NotExecuted
            } else {
                Reconciled::Unknown
            };
        }
        if is(&file.after) {
            Reconciled::Succeeded(to_value(&FsWriteReply {
                path: file.path.clone(),
                created: file.before.is_none(),
                diff: d.diff,
            }))
        } else if is(&file.before) {
            remove_dirs();
            Reconciled::NotExecuted
        } else {
            Reconciled::Unknown
        }
    }
}

/// 标准的 base64，末尾补 `=`。
pub(crate) fn base64(b: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(match i > c.len() {
                true => '=',
                false => LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char,
            });
        }
    }
    out
}

/// 撤销一组改动。全都做不了时算失败，否则列出跳过的。
/// `keep` 见 `Writer`。
pub(super) fn restore(
    fs: &FsActor,
    request: i64,
    changes: &[Change],
    keep: Option<Placing>,
) -> RequestResult {
    let mut writer = Writer::new(fs, request, Source::Saved);
    writer.keep = keep;
    let r = writer.apply(changes, true);
    if r.done.is_empty()
        && let Some(first) = r.skipped.first()
    {
        let more = match r.skipped.len() {
            1 => String::new(),
            n => format!(" 等 {n} 项都没有撤销"),
        };
        return Err(error(
            ErrorCode::Changed,
            format!("{}：{}{more}", first.path, first.reason),
        ));
    }
    Ok(to_value(&FsRestoreReply {
        restored: r.done.len() as u32,
        skipped: r.skipped,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(old: &str, from: &str, to: &str, all: bool) -> RequestResult<String> {
        let args = serde_json::json!({
            "path": "f", "old_text": from, "new_text": to, "replace_all": all,
        });
        replaced(old, &parse(&args).unwrap())
    }

    /// 真的去生成的话要 1 TB：在算长度那一步就停下，测试才跑得完。
    #[test]
    fn the_size_is_known_before_replacing() {
        let old = "a".repeat(MAX_FILE as usize);
        let e = edit(&old, "a", &old, true).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded, "{e:?}");
        let e = edit(&old, "", &old, true).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded, "{e:?}");
    }

    #[test]
    fn a_result_of_exactly_the_limit_is_fine() {
        let old = "ab".repeat(MAX_FILE as usize / 4);
        let new = edit(&old, "a", "ccc", true).unwrap();
        assert_eq!(new.len() as u64, MAX_FILE);
        assert!(edit(&old, "a", "cccc", true).is_err());
        assert_eq!(edit("aba", "b", "", false).unwrap(), "aa");
        assert_eq!(edit("aba", "a", "x", true).unwrap(), "xbx");
        let e = edit("aba", "a", "x", false).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidArgs);
        let e = edit("aba", "c", "x", true).unwrap_err();
        assert_eq!(e.code, ErrorCode::NotFound);
    }
}
