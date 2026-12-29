use std::sync::atomic::Ordering;

use super::*;
use crate::{agent::AgentSpec, core::CRASH_AT_STEP, types::Reply};

pub(super) fn start(s: &System) -> i64 {
    let agent = AgentSpec {
        workdir: "~/proj".into(),
        task: "测试".into(),
        conversation: "c".into(),
        allow_commands: true,
        owner_pid: None,
    };
    match s.execute(Command::StartAgent { agent }).unwrap() {
        Response::AgentStarted(a) => a.run_id,
        r => panic!("{r:?}"),
    }
}

pub(super) fn request(s: &System, run: i64, capability: &str, args: Value) -> Value {
    let c = Command::AgentRequest {
        run,
        capability: capability.into(),
        args,
        reason: None,
    };
    match s.execute(c).unwrap() {
        Response::Reply(Reply::Ok(v)) => v,
        r => panic!("{r:?}"),
    }
}

/// 先改、再撤销；在第 `step` 步崩溃。加了 1000 的只数撤销时的。
pub fn crash_child(s: &System, step: i64) {
    let run = start(s);
    let set = |n| CRASH_AT_STEP.store(n, Ordering::Relaxed);
    let undo = step >= 1000;
    if !undo {
        set(step);
    }
    let command = fs::read_to_string(s.options().home.join("command")).unwrap();
    request(s, run, "cmd.run", json!({"command": command}));
    set(-1);
    if undo {
        s.execute(Command::EndAgent {
            run,
            error: None,
            says: None,
            log: String::new(),
        })
        .unwrap();
        set(step - 1000);
        s.execute(Command::UndoRun { run }).unwrap();
        set(-1);
    }
}

/// 目录里的全部内容，按路径排好。
pub(super) fn tree(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            let (p, t) = (e.path(), e.file_type().unwrap());
            use std::os::unix::fs::PermissionsExt;
            let mode = e.metadata().unwrap().permissions().mode() & 0o777;
            let what = if t.is_dir() {
                todo.push(p.clone());
                format!("dir {mode:o}")
            } else if t.is_symlink() {
                format!("link {}", fs::read_link(&p).unwrap().display())
            } else {
                let sum = crate::builtin::changes::sha256(&fs::read(&p).unwrap());
                format!("file {mode:o} {sum}")
            };
            let rel = p.strip_prefix(dir).unwrap().display().to_string();
            out.insert(rel, what);
        }
    }
    out
}

/// 在子进程里跑到第 `step` 步崩溃。返回是否真的崩溃了（步数超出时会正常做完）。
fn crash_at(root: &Path, step: i64) -> bool {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["tests::crash_child", "--exact"])
        .env(CHILD, format!("{}|apply:{step}", root.display()))
        .output()
        .unwrap();
    use std::os::unix::process::ExitStatusExt;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.signal() == Some(6) || out.status.success(),
        "{text}"
    );
    !out.status.success()
}

pub(super) fn setup(big: bool) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("home/proj");
    fs::create_dir_all(proj.join("d/e")).unwrap();
    for (f, text) in [
        ("a", "1"),
        ("b", "2"),
        ("d/x", "3"),
        ("d/e/y", "4"),
        ("m", "5"),
    ] {
        fs::write(proj.join(f), text).unwrap();
    }
    std::os::unix::fs::symlink("a", proj.join("l")).unwrap();
    if big {
        fs::write(proj.join("big"), vec![1u8; 6 << 20]).unwrap();
        fs::write(proj.join("huge"), vec![2u8; 6 << 20]).unwrap();
    }
    let more = if big { "; rm big; echo z >> huge" } else { "" };
    let command = format!(
        "echo new > a; rm b; rm -r d; echo file > d; mkdir -p n/m; echo n > n/m/f; chmod 755 m; ln -sf m l{more}"
    );
    fs::write(root.path().join("home/command"), command).unwrap();
    (root, proj)
}

fn operation(e: &Env) -> crate::timeline::Operation {
    let t = e.timeline();
    let run = t
        .iter()
        .find(|t| t.app_id == "agent" && matches!(t.kind, EntryKind::Agent))
        .unwrap();
    match e.run(Command::Run {
        run: run.run_id.unwrap(),
    }) {
        Response::Run(d) => d.operations[0].clone(),
        r => panic!("{r:?}"),
    }
}

/// 写回的每一步都崩溃一次：重启后要么全部退回，要么（退不回去时）全部做完，
/// 不留临时文件，记录和实际一致。
#[test]
fn crash_at_every_step_of_writing_back() {
    for big in [false, true] {
        let mut steps = 0;
        let (mut undone, mut finished) = (0, 0);
        loop {
            let (root, proj) = setup(big);
            let before = tree(&proj);
            if !crash_at(root.path(), steps) {
                break;
            }
            let e = reopened(root.path());
            let (o, now) = (operation(&e), tree(&proj));
            assert!(!now.keys().any(|k| k.contains("wishledger-tmp")), "{now:?}");
            match o.status {
                OperationStatus::NotExecuted => {
                    assert_eq!(now, before, "第 {steps} 步");
                    undone += 1;
                }
                OperationStatus::Succeeded => {
                    let r = o.reply.unwrap();
                    assert_eq!(r["blocked_total"], 0, "第 {steps} 步：{r}");
                    assert_eq!(fs::read_to_string(proj.join("d")).unwrap(), "file\n");
                    assert_eq!(fs::read_to_string(proj.join("n/m/f")).unwrap(), "n\n");
                    assert!(!proj.join("b").exists() && !proj.join("big").exists());
                    // 丢了旧内容的要如实标明
                    assert_eq!(r["not_undoable_total"], if big { 2 } else { 0 });
                    finished += 1;
                }
                s => panic!("第 {steps} 步：{s:?} {now:?}"),
            }
            steps += 1;
        }
        assert!(steps > 8 && undone > 0, "{steps} {undone} {finished}");
        assert_eq!(finished > 0, big, "{steps} {undone} {finished}");
    }
}

/// 撤销途中崩溃：重启后接着做完。
#[test]
fn crash_at_every_step_of_undoing() {
    let mut steps = 0;
    loop {
        let (root, proj) = setup(false);
        let before = tree(&proj);
        if !crash_at(root.path(), 1000 + steps) {
            assert_eq!(tree(&proj), before);
            break;
        }
        drop(reopened(root.path()));
        let now = tree(&proj);
        assert!(!now.keys().any(|k| k.contains("wishledger-tmp")), "{now:?}");
        // 第一步之前还没有动过任何东西，可以算没有执行
        if steps > 0 {
            assert_eq!(now, before, "第 {steps} 步");
        }
        steps += 1;
    }
    assert!(steps > 5);
}

/// 崩溃之后、重启之前用户又改过的，不动。
#[test]
fn changes_made_after_a_crash_survive() {
    let (root, proj) = setup(false);
    assert!(crash_at(root.path(), 6));
    fs::write(proj.join("a"), "mine").unwrap();
    fs::write(proj.join("mine"), "mine").unwrap();
    drop(reopened(root.path()));
    assert_eq!(fs::read_to_string(proj.join("a")).unwrap(), "mine");
    assert_eq!(fs::read_to_string(proj.join("mine")).unwrap(), "mine");
}

/// 看不到完整内容的请求不能批准。
#[test]
fn truncated_requests_cannot_be_approved() {
    use crate::approver::ASK_USER;
    let e = Env::with(can_answer);
    fs::create_dir_all(e.options.home.join("proj")).unwrap();
    let run = start(e.sys());
    let rule = RuleSpec {
        outcome: Outcome::Ask {
            capability: ASK_USER.into(),
        },
        app: None,
        capability: Some("fs.*".into()),
        folders: vec![],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    };
    e.run(Command::AddRule { rule });
    let write = |content: String| Command::AgentRequest {
        run,
        capability: "fs.write".into(),
        args: json!({"path": "f", "content": content}),
        reason: None,
    };
    std::thread::scope(|s| {
        let t = s.spawn(|| e.run(write("一行内容\n".repeat(20_000))));
        let p = wait_pending(&e);
        assert!(p.truncated);
        let m = e.fail(answer(&p, true)).message;
        assert!(m.contains("不能批准"), "{m}");
        e.run(answer(&p, false));
        assert!(matches!(
            t.join().unwrap(),
            Response::Reply(Reply::Error(_))
        ));
        let t = s.spawn(|| e.run(write("短\n".into())));
        let p = wait_pending(&e);
        assert!(!p.truncated && p.command.is_none());
        e.run(answer(&p, true));
        assert!(matches!(t.join().unwrap(), Response::Reply(Reply::Ok(_))));
        // 命令的各部分都有单独的字段
        let c = Command::AgentRequest {
            run,
            capability: "cmd.run".into(),
            args: json!({"command": "a\tb\nc", "timeout_seconds": 7}),
            reason: None,
        };
        let t = s.spawn(|| e.run(c));
        let p = wait_pending(&e);
        let v = p.command.clone().unwrap();
        assert_eq!(v.lines, ["a\\tb", "c"]);
        assert!(v.special && v.timeout_seconds == 7 && v.dir.ends_with("proj"));
        e.run(answer(&p, false));
        t.join().unwrap();
    });
}

/// 崩溃前正好有人存过，旁边留着的那份不是我们的：崩溃后用户又存了一次，两份都不能删。
#[test]
fn a_users_copy_left_aside_by_a_crash_survives() {
    for step in 0.. {
        let (root, proj) = setup(false);
        assert!(crash_at(root.path(), step), "没有停在刚换好的时候");
        let aside = tree(&proj).into_keys().find(|k| k.contains("-new-"));
        let Some(aside) = aside.filter(|_| fs::read_to_string(proj.join("a")).unwrap() == "new\n")
        else {
            continue;
        };
        if fs::read_to_string(proj.join(&aside)).ok().as_deref() != Some("1") {
            continue;
        }
        fs::write(proj.join(&aside), "first").unwrap();
        fs::write(proj.join("a"), "second").unwrap();
        drop(reopened(root.path()));
        let have: Vec<_> = (tree(&proj).keys())
            .filter_map(|f| fs::read_to_string(proj.join(f)).ok())
            .collect();
        assert!(
            have.contains(&"first".into()) && have.contains(&"second".into()),
            "{have:?}"
        );
        return;
    }
}
