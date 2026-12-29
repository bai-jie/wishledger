//! `cmd/main`：在操作系统级沙箱里执行命令。只有 agent 能用。
//!
//! 命令改的是工作目录的副本（overlay）。它结束后算出实际改动，先记账，再写回工作目录；
//! 受保护的位置、用户的规则不许写的位置、命令运行期间别人动过的都不写回。
//! 写回途中崩溃的话，重启后由 `reconcile` 退回原状；旧内容没保存、退不回去时接着写完。

use std::{
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    BuiltinActor, Cx, Reconciled,
    changes::{Change, Progress, Rules, Scanner, Source, Writer},
    edit::restore,
    fs::{FsActor, absolute, resolve, text},
    snapshot::Snapshot,
};
use crate::{
    capability::{CmdRunArgs, CmdRunReply, PathProblem, parse, to_value},
    helper::Helper,
    os_sandbox::{self, End, Spec, Workdir},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

pub struct CmdActor {
    pub fs: FsActor,
    /// 放命令写入的内容，在数据目录里
    pub staging: PathBuf,
    /// 沙箱的帮手程序；没有则不能执行命令
    pub helper: Option<Helper>,
}

/// 开始前只有命令；命令结束、写回之前再记一次，这时有改动。
#[derive(Serialize, Deserialize)]
struct RunData {
    dir: String,
    /// 工作目录
    #[serde(default)]
    root: String,
    /// `Vec<Change>` 的 JSON 文本：整块放进大块内容区
    #[serde(default)]
    changes: Option<String>,
    /// 不写回的和原因，最多 `LISTED` 项
    #[serde(default)]
    blocked: Vec<PathProblem>,
    /// 这是在撤销
    #[serde(default)]
    undo: bool,
}

pub const DEFAULT_SECONDS: u32 = 120;
/// 回复里最多列出多少个文件。
const LISTED: usize = 200;

fn failed(m: impl std::fmt::Display) -> RequestError {
    RequestError::failed(m)
}

fn run_data(v: &Value) -> RequestResult<(RunData, Vec<Change>)> {
    let d: RunData = serde_json::from_value(v.clone()).map_err(failed)?;
    let changes = match &d.changes {
        Some(t) => serde_json::from_str(t).map_err(failed)?,
        None => vec![],
    };
    Ok((d, changes))
}

/// 删掉暂存目录。程序可能把其中的目录设成不可读写，也可能嵌套几千层：
/// 所以不递归，而是把深处的目录逐个移到最上层再删。
pub fn remove_tree(dir: &Path) {
    fn open(dir: &Path) {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let list = |d: &Path| -> Vec<(PathBuf, bool)> {
        let entries = std::fs::read_dir(d).into_iter().flatten().flatten();
        entries
            .map(|e| (e.path(), e.file_type().is_ok_and(|t| t.is_dir())))
            .collect()
    };
    match dir.symlink_metadata() {
        Ok(m) if m.is_dir() => {}
        _ => return,
    }
    open(dir);
    let mut next = 0u64;
    loop {
        let entries = list(dir);
        if entries.is_empty() {
            break;
        }
        let mut progress = false;
        for (path, is_dir) in entries {
            if !is_dir {
                progress |= std::fs::remove_file(&path).is_ok();
                continue;
            }
            open(&path);
            for (inner, is_dir) in list(&path) {
                if !is_dir {
                    let _ = std::fs::remove_file(&inner);
                    continue;
                }
                // 移动目录要能写它自己（里面的 `..` 会变）
                open(&inner);
                loop {
                    next += 1;
                    let to = dir.join(format!(".moved-{next}"));
                    if to.symlink_metadata().is_err() {
                        progress |= std::fs::rename(&inner, to).is_ok();
                        break;
                    }
                }
            }
            progress |= std::fs::remove_dir(&path).is_ok();
        }
        if !progress {
            break; // 删不掉的留着，不要一直转
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// 离开时清理暂存目录。
struct Staging(PathBuf);

impl Staging {
    fn new(dir: PathBuf) -> std::io::Result<Self> {
        remove_tree(&dir);
        for d in ["upper", "work"] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir.join(d))?;
        }
        Ok(Self(dir))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

impl CmdActor {
    fn plan(&self, cx: &Cx, args: &Value) -> RequestResult<(CmdRunArgs, PathBuf)> {
        let a: CmdRunArgs = parse(args)?;
        let session = cx.session.ok_or(RequestError::new(
            ErrorCode::Denied,
            "只有 agent 能执行命令",
        ))?;
        if !os_sandbox::SUPPORTED || self.helper.is_none() {
            return Err(RequestError::new(
                ErrorCode::Unsupported,
                "这个系统上还不支持在沙箱里执行命令",
            ));
        }
        let dir = match &a.dir {
            None => session.workdir.clone(),
            Some(d) => {
                let p = absolute(d, &self.fs.home)?;
                match resolve(&p) {
                    Ok((real, 0)) if real.is_dir() => real,
                    _ => {
                        return Err(RequestError::new(
                            ErrorCode::NotFound,
                            format!("目录 {d} 不存在"),
                        ));
                    }
                }
            }
        };
        Ok((a, dir))
    }

    fn run(&self, cx: &Cx, args: &Value) -> RequestResult {
        let (a, dir) = self.plan(cx, args)?;
        let session = cx.session.ok_or(failed("只有 agent 能执行命令"))?;
        let helper = self.helper.as_ref().ok_or(failed("没有沙箱"))?;
        // 同一个工作目录里的命令依次执行，免得互相当成“别人改的”
        let _one = session.writing.lock().unwrap_or_else(|e| e.into_inner());
        session.check_workdir().map_err(failed)?;
        let staging = Staging::new(self.staging.join(cx.request_id.to_string()))
            .map_err(|e| failed(format!("建不了暂存目录：{e}")))?;
        let ended = || session.ended().then(|| "agent 会话已结束".to_string());
        let longest = cx.core.limits().changes_time;
        let deadline = |start: Instant| {
            move || {
                (start.elapsed() > longest)
                    .then(|| format!("整理文件超过 {} 秒", longest.as_secs()))
            }
        };
        let late = deadline(Instant::now());
        let snapshot = Snapshot::take(&session.workdir, &|| ended().or_else(late))
            .map_err(|e| failed(format!("没有执行命令：{e}")))?;
        crate::core::moment("snapshot");
        let mut limits = cx.core.limits().command.clone();
        let seconds = u64::from(a.timeout_seconds.unwrap_or(DEFAULT_SECONDS));
        let limits_free = limits.free_disk;
        limits.time = limits.time.min(Duration::from_secs(seconds));
        let argv = ["/bin/sh", "-c", &a.command].map(String::from).into();
        let mut spec = Spec::new(argv, &self.fs.home, limits).with_toolchains();
        spec.cwd = dir;
        spec.workdir = Some(Workdir {
            path: session.workdir.clone(),
            staging: staging.0.clone(),
            hidden: denials(cx, session)?.hidden(&session.workdir),
        });
        let done = os_sandbox::run(helper, &spec, &ended, None)
            .map_err(|e| RequestError::new(ErrorCode::Unavailable, e))?;

        crate::core::moment("ran");
        let unwritten = |e: String| failed(format!("命令执行了，但没有写回任何改动：{e}"));
        session.check_workdir().map_err(unwritten)?;
        let upper = staging.0.join("upper");
        // 规则可能在命令运行期间改过
        let denials = denials(cx, session)?;
        let late = deadline(Instant::now());
        let rules = Rules {
            denied: &|p| denials.write(p),
            stop: &|| ended().or_else(late),
            max_bytes: cx.core.limits().changes_bytes,
        };
        let scan = Scanner::new(&self.fs, &session.workdir, &upper, &snapshot, rules)
            .scan()
            .and_then(|s| {
                enough_space(&upper, &session.workdir, s.bytes, limits_free)?;
                Ok(s)
            })
            .map_err(unwritten)?;
        let changes = scan.changes;
        let dir = text(&spec.cwd)?;
        let record = |changes: &[Change], blocked: &[PathProblem]| {
            (cx.record_data)(&to_value(&RunData {
                dir: dir.clone(),
                root: text(&session.workdir)?,
                changes: Some(to_value(&changes).to_string()),
                blocked: blocked.iter().take(LISTED).cloned().collect(),
                undo: false,
            }))
        };
        // 先记下旧内容，再动工作目录
        record(&changes, &scan.blocked)?;
        cx.core.fault_point("before_apply");
        crate::core::moment("scanned");
        session.check_workdir().map_err(unwritten)?;
        let source = Source::Upper {
            root: &session.workdir,
            upper: &upper,
            snapshot: Some(&snapshot),
        };
        let writer = Writer::new(&self.fs, cx.request_id, source);
        let applied = writer.apply(&changes, false);
        writer.touch(&scan.touched);
        cx.core.fault_point("after_apply");

        let mut blocked = scan.blocked;
        let any_skipped = !applied.skipped.is_empty();
        blocked.extend(applied.skipped);
        let skipped: std::collections::HashSet<&str> =
            blocked.iter().map(|b| b.path.as_str()).collect();
        let written: Vec<Change> = changes
            .into_iter()
            .filter(|c| !skipped.contains(c.path.as_str()))
            .collect();
        if any_skipped {
            // 没做成的不能算进撤销里
            record(&written, &blocked)?;
        }
        let (exit_code, stopped) = match done.end {
            End::Exit(n) => (Some(n), None),
            End::Signal(n) => (None, Some(format!("被信号 {n} 结束"))),
            End::Stopped(r) => (None, Some(r)),
        };
        Ok(to_value(&CmdRunReply {
            exit_code,
            stopped,
            stdout: done.stdout,
            stderr: done.stderr,
            truncated: done.truncated,
            diff: scan.diff,
            ..reply(&written, &blocked)
        }))
    }
}

/// 回复里和改动有关的部分。
fn reply(written: &[Change], blocked: &[PathProblem]) -> CmdRunReply {
    let lost = || written.iter().filter(|c| c.lost());
    CmdRunReply {
        exit_code: None,
        stopped: None,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        changes_total: written.len() as u32,
        changes: written.iter().take(LISTED).map(Change::info).collect(),
        not_undoable_total: lost().count() as u32,
        not_undoable: lost().take(LISTED).map(|c| c.path.clone()).collect(),
        blocked_total: blocked.len() as u32,
        blocked: blocked.iter().take(LISTED).cloned().collect(),
        diff: String::new(),
    }
}

/// 拒绝规则管到这个工作目录的部分。
fn denials(cx: &Cx, session: &crate::agent::Session) -> RequestResult<crate::approver::Denials> {
    cx.core
        .approver()
        .denials(cx.app_id, &session.workdir)
        .map_err(failed)
}

/// 不在同一个文件系统上时要复制，先看放不放得下（稀疏文件复制后是实际大小）。
fn enough_space(from: &Path, to: &Path, bytes: u64, keep: u64) -> Result<(), String> {
    let dev = |p: &Path| p.metadata().map(|m| m.dev()).map_err(|e| e.to_string());
    if dev(from)? == dev(to)? {
        return Ok(());
    }
    let s = rustix::fs::statvfs(to).map_err(|e| e.to_string())?;
    if (s.f_bavail * s.f_frsize).saturating_sub(keep) < bytes {
        return Err("硬盘空间不够".into());
    }
    Ok(())
}

impl BuiltinActor for CmdActor {
    fn id(&self) -> &'static str {
        "cmd/main"
    }

    fn preview(&self, cx: &Cx, _capability: &str, args: &Value) -> Preview {
        let command = args["command"].as_str().unwrap_or_default();
        let summary = format!("执行命令：{command}");
        match self.plan(cx, args) {
            Ok((_, dir)) => {
                let word = command.split_whitespace().next().unwrap_or_default();
                let mut p = Preview::ok(summary, format!("cmd.run {word}"), Value::Null);
                p.data = json!({"dir": dir.to_string_lossy()});
                p.resources(vec![Resource::Path(dir.to_string_lossy().into())])
            }
            Err(e) => {
                let dir = args["dir"].as_str().map(str::to_string).or_else(|| {
                    let s = cx.session?;
                    Some(s.workdir.to_string_lossy().into_owned())
                });
                Preview::failed(summary, e).resources(dir.map(Resource::Path).into_iter().collect())
            }
        }
    }

    fn execute(&self, cx: &Cx, _c: &str, args: &Value, _approved: &Preview) -> RequestResult {
        self.run(cx, args)
    }

    fn preview_undo(&self, _cx: &Cx, _capability: &str, done: &Value) -> RequestResult<Preview> {
        let (_, changes) = run_data(done)?;
        let mut p = Preview::ok(
            format!("恢复这条命令改过的 {} 处", changes.len()),
            "",
            Value::Null,
        );
        p.data = done.clone();
        p.data["undo"] = json!(true);
        Ok(p)
    }

    fn execute_undo(&self, cx: &Cx, _capability: &str, undo: &Preview) -> RequestResult {
        let (_, changes) = run_data(&undo.data)?;
        if changes.is_empty() {
            return Ok(json!({"restored": 0, "skipped": []}));
        }
        restore(&self.fs, cx.request_id, &changes, None)
    }

    /// 命令自己碰不到工作目录，所以只要看写回做到哪了。
    fn reconcile(&self, cx: &Cx, _capability: &str, data: &Value) -> Reconciled {
        let Ok((d, changes)) = run_data(data) else {
            return Reconciled::Unknown;
        };
        if changes.is_empty() {
            return Reconciled::NotExecuted;
        }
        let upper = self.staging.join(cx.request_id.to_string()).join("upper");
        let writer = |source| {
            let mut w = Writer::new(&self.fs, cx.request_id, source);
            w.resuming = true;
            w
        };
        let back = writer(Source::Saved);
        if back.settle(&changes, d.undo).is_err() {
            return Reconciled::Unknown;
        }
        let pick = |undo: bool, want: &[Progress]| -> Vec<Change> {
            let all = changes.iter();
            all.filter(|c| want.contains(&back.progress(c, undo)))
                .cloned()
                .collect()
        };
        use Progress::{Done, Half, NotStarted};
        let begun = pick(d.undo, &[Half, Done]);
        let rest = pick(d.undo, &[Half, NotStarted]);
        let result = if begun.is_empty() {
            Reconciled::NotExecuted
        } else if d.undo {
            // 用户要求过撤销：没做完就接着做完
            back.clean(&changes);
            let r = back.apply(&rest, true);
            Reconciled::Succeeded(json!({
                "restored": pick(true, &[Done]).len(),
                "skipped": r.skipped,
            }))
        } else {
            if !rest.is_empty() && !begun.iter().any(Change::lost) {
                // 写回做到一半：退回原状。退不回去的（用户之后又改过）留给用户看
                back.clean(&changes);
                back.apply(&begun, true);
                if pick(false, &[NotStarted]).len() == changes.len() {
                    Reconciled::NotExecuted
                } else {
                    Reconciled::Unknown
                }
            } else {
                // 都做完了；或者有的旧内容没保存、退不回去，那就接着写完
                let source = Source::Upper {
                    root: Path::new(&d.root),
                    upper: &upper,
                    snapshot: None,
                };
                let r = writer(source).apply(&rest, false);
                let mut blocked = d.blocked;
                blocked.extend(r.skipped);
                Reconciled::Succeeded(to_value(&CmdRunReply {
                    stopped: Some("系统中途退出，没有留下命令的输出".into()),
                    ..reply(&pick(false, &[Done]), &blocked)
                }))
            }
        };
        back.clean(&changes);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::changes::Node;

    #[test]
    fn removes_very_deep_and_locked_trees() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("r");
        std::fs::create_dir(&root).unwrap();
        // 路径总长超过系统上限，所以从里往外搭
        for i in 0..3000 {
            let (a, b) = (root.join("a"), root.join("b"));
            std::fs::create_dir(&b).unwrap();
            if i > 0 {
                std::fs::rename(&a, b.join("d")).unwrap();
            }
            std::fs::write(b.join("f"), "").unwrap();
            std::fs::rename(&b, &a).unwrap();
        }
        std::fs::create_dir_all(root.join("locked/in")).unwrap();
        std::os::unix::fs::symlink(t.path(), root.join("link")).unwrap();
        std::fs::write(t.path().join("outside"), "").unwrap();
        for p in ["locked/in", "locked"] {
            let none = std::fs::Permissions::from_mode(0o0);
            std::fs::set_permissions(root.join(p), none).unwrap();
        }
        remove_tree(&root);
        assert!(!root.exists() && t.path().join("outside").exists());
    }

    #[test]
    fn node_same_ignores_missing_sums() {
        let f = |sha: &str, size| Node::File {
            mode: 0o644,
            size,
            sha256: sha.into(),
            content: None,
        };
        assert!(f("", 1).same(&f("a", 1)));
        assert!(!f("", 1).same(&f("a", 2)) && !f("b", 1).same(&f("a", 1)));
    }
}
