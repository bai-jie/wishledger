//! 第二份独立审查（命令沙箱、写回、撤销）发现的问题的回归测试。
#![cfg(target_os = "linux")]

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
    process::Command as Process,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use wishledger_core::{
    Command,
    approver::{ASK_USER, Outcome},
};

mod common;
use common::*;

fn blocked(r: &Value) -> Vec<String> {
    paths(&r["blocked"])
}

fn add(e: &Env, o: Outcome, capability: &str, folder: &str) {
    let rule = rule(o, capability, folder);
    e.system.execute(Command::AddRule { rule }).unwrap();
}

// ---------- 2：git 仓库 ----------

/// 在沙箱外运行 git，看它会不会执行仓库里写的命令。
fn git_runs_nothing(e: &Env, dir: &str) {
    let _ = Process::new("git")
        .args(["status"])
        .current_dir(e.proj(dir))
        .env("HOME", e.home())
        .env("GIT_CEILING_DIRECTORIES", e.home())
        .output()
        .unwrap();
    assert!(!e.home().join("PWNED").exists(), "{dir} 被 git 当成了仓库");
}

#[test]
fn split_repositories_are_not_written_back() {
    let e = Env::new();
    let evil = format!("touch {}; false", e.home().join("PWNED").display());
    let split = |d: &str, common: &str| {
        format!(
            "mkdir -p {d}/{common}/objects {d}/{common}/refs; echo 'ref: refs/heads/x' > {d}/HEAD; echo {common} > {d}/commondir; \
             printf '[core]\\n bare=false\\n worktree=%s\\n' {} > {d}/config.worktree; \
             printf '[core]\\n repositoryformatversion=1\\n fsmonitor=\"{evil}\"\\n[extensions]\\n worktreeConfig=true\\n' > {d}/{common}/config",
            e.proj(d).display()
        )
    };
    let r = e.cmd(&split("src", "common"));
    git_runs_nothing(&e, "");
    fs::create_dir_all(e.proj("src")).unwrap();
    git_runs_nothing(&e, "src");
    assert!(!blocked(&r).is_empty(), "{r}");
    // 分几步、嵌套在里面、HEAD 是符号链接或只有校验和
    e.cmd("mkdir -p a/b/c; echo ../c > a/b/c/commondir; mkdir -p a/b/c/objects a/b/c/refs");
    e.cmd("printf '%040d' 0 > a/b/c/HEAD");
    assert!(!e.proj("a/b/c/HEAD").exists());
    e.cmd("mkdir -p l; echo 'ref: refs/heads/x' > l/h; mkdir -p l/objects l/refs");
    e.cmd("ln -s h l/HEAD");
    assert!(e.proj("l/HEAD").symlink_metadata().is_err());
    // 名字相同但不是仓库的，照常写回
    let r = e.cmd("mkdir ok; echo '# 说明' > ok/HEAD; mkdir ok/objects; echo x > ok/config");
    assert!(blocked(&r).is_empty(), "{r}");
    // 已经有 HEAD 和 objects 的目录，补上最后一件也不行；写文件的能力同理
    fs::create_dir_all(e.proj("t/objects")).unwrap();
    fs::write(e.proj("t/HEAD"), "ref: refs/heads/main\n").unwrap();
    e.cmd("mkdir t/refs; echo x > t/config");
    assert!(!e.proj("t/refs").exists());
    for p in ["t/refs/x", "t/commondir", ".git"] {
        let m = e.denied("fs.write", json!({"path": p, "content": "gitdir: x"}));
        assert!(m.contains("受保护"), "{p}：{m}");
    }
    // 现成的裸仓库，配置改不了
    let s = Process::new("git")
        .args(["init", "-q", "--bare"])
        .arg(e.proj("bare"))
        .env("HOME", e.home())
        .status();
    assert!(s.unwrap().success());
    let before = e.read("bare/config").unwrap();
    e.cmd("echo '[core]' >> bare/config; echo x > bare/hooks/post-update");
    assert_eq!(e.read("bare/config").unwrap(), before);
    e.denied("fs.write", json!({"path": "bare/config", "content": "x"}));
    // 分离的仓库数据（`git init --separate-git-dir`）
    let s = Process::new("git")
        .args(["init", "-q", "--separate-git-dir"])
        .args([e.proj("meta"), e.proj("sep")])
        .env("HOME", e.home())
        .status();
    assert!(s.unwrap().success());
    let link = e.read("sep/.git").unwrap();
    e.cmd("echo x > meta/hooks/pre-commit; echo 'gitdir: ../src' > sep/.git");
    assert!(!e.proj("meta/hooks/pre-commit").exists());
    assert_eq!(e.read("sep/.git").unwrap(), link);
}

// ---------- 3：命令运行期间用户放入、改动的东西 ----------

#[test]
fn things_moved_in_during_a_command_survive() {
    let e = Env::new();
    fs::create_dir_all(e.proj("build/old")).unwrap();
    fs::write(e.proj("build/old/x.o"), "x").unwrap();
    for (d, f, text) in [("photos", "small", "mine"), ("lib2", "a.c", "my lib")] {
        fs::create_dir_all(e.home().join(d)).unwrap();
        fs::write(e.home().join(d).join(f), text).unwrap();
    }
    fs::write(e.home().join("photos/big.raw"), vec![7u8; 6 << 20]).unwrap();
    fs::create_dir_all(e.proj("lib")).unwrap();
    fs::write(e.proj("lib/a.c"), "old").unwrap();
    fs::create_dir_all(e.proj("gone")).unwrap();
    fs::write(e.proj("gone/f"), "f").unwrap();
    fs::write(e.proj("del"), "d").unwrap();
    let (h, p) = (e.home(), e.proj(""));
    let t = during("61.7", move || {
        fs::rename(h.join("photos"), p.join("build/photos")).unwrap();
        fs::rename(p.join("lib"), h.join("lib-old")).unwrap();
        fs::rename(h.join("lib2"), p.join("lib")).unwrap();
        fs::rename(p.join("gone"), h.join("gone")).unwrap();
        fs::remove_file(p.join("del")).unwrap();
        fs::create_dir(p.join("new")).unwrap();
        fs::write(p.join("new/mine"), "mine").unwrap();
    });
    let r = e.cmd(
        "rm -rf build; echo agent >> lib/a.c; echo x > lib/n; echo x >> gone/f; echo x >> del; \
         mkdir new; echo x > new/agent; sleep 61.7; echo ok > ok",
    );
    t.join().unwrap();
    assert_eq!(e.read("build/photos/small").unwrap(), "mine");
    assert_eq!(
        fs::metadata(e.proj("build/photos/big.raw")).unwrap().len(),
        6 << 20
    );
    assert_eq!(e.read("lib/a.c").unwrap(), "my lib");
    assert_eq!(e.read("new/mine").unwrap(), "mine");
    // 命令自己的删除照做；用户移走、删掉的不复活
    assert!(!e.proj("build/old").exists());
    assert!(!e.proj("gone").exists() && !e.proj("del").exists());
    assert_eq!(e.read("ok").unwrap(), "ok\n");
    for p in ["build/photos", "build", "lib", "gone", "del", "new"] {
        assert!(blocked(&r).iter().any(|b| b == p), "{p}：{r:#}",);
    }
    e.end();
    e.undo();
    assert_eq!(e.read("build/photos/small").unwrap(), "mine");
    assert_eq!(e.read("lib/a.c").unwrap(), "my lib");
    assert_eq!(e.read("build/old/x.o").unwrap(), "x");
}

/// 命令正删到一半时放进来的：它没碰到，目录删不掉，留着就行，不算冲突。
#[test]
fn things_moved_into_a_half_deleted_directory_survive() {
    let e = Env::new();
    fs::create_dir_all(e.proj("build/old")).unwrap();
    fs::create_dir_all(e.home().join("photos")).unwrap();
    fs::write(e.home().join("photos/small"), "mine").unwrap();
    let (h, p) = (e.home(), e.proj(""));
    let t = during("63.7", move || {
        fs::rename(h.join("photos"), p.join("build/photos")).unwrap();
    });
    let r = e.cmd("rm -r build/old; sleep 63.7; rmdir build");
    t.join().unwrap();
    assert_ne!(r["exit_code"], 0, "{r:#}");
    assert_eq!(e.read("build/photos/small").unwrap(), "mine");
    assert!(!e.proj("build/old").exists());
    assert!(blocked(&r).is_empty(), "{r:#}");
}

#[test]
fn a_replaced_workdir_is_left_alone() {
    let e = Env::new();
    fs::write(e.proj("a"), "old").unwrap();
    let h = e.home();
    let t = during("62.7", move || {
        fs::rename(h.join("proj"), h.join("proj-old")).unwrap();
        fs::create_dir(h.join("proj")).unwrap();
        fs::write(h.join("proj/a"), "other").unwrap();
    });
    let m = e.denied(
        "cmd.run",
        json!({"command": "sleep 62.7; echo x > a; echo x > b"}),
    );
    t.join().unwrap();
    assert!(m.contains("换掉"), "{m}");
    assert_eq!(e.read("a").unwrap(), "other");
    assert!(!e.proj("b").exists());
}

/// 新建目录里再建、重建：没有冲突时照常。
#[test]
fn recreated_directories_and_hard_links() {
    let e = Env::new();
    fs::create_dir_all(e.proj("d/keep")).unwrap();
    fs::write(e.proj("d/1"), "1").unwrap();
    fs::write(e.proj("d/2"), "2").unwrap();
    fs::write(e.proj("h1"), "h").unwrap();
    fs::hard_link(e.proj("h1"), e.proj("h2")).unwrap();
    let r =
        e.cmd("rm -rf d; mkdir d; echo new > d/2; rm h1; echo z > h2; rm -r sub; echo file > sub");
    assert!(blocked(&r).is_empty(), "{r}");
    assert!(!e.proj("d/1").exists() && !e.proj("h1").exists());
    assert_eq!(e.read("d/2").unwrap(), "new\n");
    assert_eq!(e.read("h2").unwrap(), "z\n");
    assert_eq!(e.read("sub").unwrap(), "file\n");
    e.end();
    assert!(e.undo().skipped.is_empty());
    assert_eq!(e.read("d/1").unwrap(), "1");
    assert_eq!(e.read("d/2").unwrap(), "2");
    assert_eq!(e.read("h1").unwrap(), "h");
    assert!(e.proj("sub").is_dir());
}

// ---------- 6：文件规则对命令也有效 ----------

#[test]
fn file_rules_apply_to_commands() {
    // 不许写
    let e = Env::new();
    fs::write(e.proj("a"), "1").unwrap();
    add(&e, Outcome::Deny, "fs.write", "~/proj");
    let r = e.cmd("cat a; echo 2 > a; echo 3 > b");
    assert_eq!(r["stdout"], "1");
    assert_eq!((e.read("a").unwrap().as_str(), e.read("b")), ("1", None));
    assert_eq!(blocked(&r), ["a", "b"]);
    // 不许读：沙箱里表达不了，拒绝并说明
    let e = Env::new();
    fs::write(e.proj("a"), "1").unwrap();
    add(&e, Outcome::Deny, "fs.read", "~/");
    let m = e.denied("cmd.run", json!({"command": "cat a"}));
    assert!(m.contains("规则 1") && m.contains("读"), "{m}");
    // 目录还不存在；只不许写的看得见
    let e = Env::new();
    fs::create_dir(e.proj("vendor")).unwrap();
    fs::write(e.proj("vendor/v"), "v").unwrap();
    add(&e, Outcome::Deny, "fs.*", "~/proj/secrets");
    add(&e, Outcome::Deny, "fs.write", "~/proj/vendor");
    let r = e.cmd("cat vendor/v; mkdir secrets; echo x > secrets/new; echo x > vendor/v; rm -rf vendor; echo ok > ok");
    assert_eq!(r["stdout"], "v");
    assert!(!e.proj("secrets").exists());
    assert_eq!(e.read("vendor/v").unwrap(), "v");
    assert!(e.proj("ok").exists());
    // 要询问的位置在工作目录里：命令也要问（这里没有人能答复）
    for (c, f) in [("fs.*", "~/proj/keep"), ("fs.write", "~/")] {
        let e = Env::new();
        let ask = Outcome::Ask {
            capability: ASK_USER.into(),
        };
        add(&e, ask, c, f);
        let m = e.denied("cmd.run", json!({"command": "true"}));
        assert!(m.contains("没有人能答复"), "{m}");
    }
    // 和工作目录无关的规则不影响
    let e = Env::new();
    add(&e, Outcome::Deny, "fs.*", "~/.ssh");
    e.cmd("echo x > a");
    assert!(e.proj("a").exists());
}

// ---------- 7、8、9：上限 ----------

#[test]
fn very_deep_directories_do_not_crash() {
    let e = Env::new();
    let deep = |n: u32| {
        format!(
            "python3 -c \"\nimport os\nfor i in range({n}): os.mkdir('d{n}'); os.chdir('d{n}')\nopen('f','w').write('x')\"; echo ok > ok{n}"
        )
    };
    for n in [1500, 5000] {
        let r = e.cmd(&deep(n));
        assert!(r["blocked_total"].as_u64().unwrap() > 0, "{r}");
        assert!(e.proj(&format!("ok{n}")).exists());
    }
    let r = e.cmd("rm -rf d1500 d5000; echo x > after");
    assert!(blocked(&r).is_empty(), "{}", r["blocked"]);
    assert!(!e.proj("d1500").exists() && !e.proj("d5000").exists());
    let left = fs::read_dir(e.home().join("data/staging")).map_or(0, |d| d.count());
    assert_eq!(left, 0);
}

#[test]
fn huge_sparse_files_are_refused_quickly() {
    let e = Env::new();
    let start = Instant::now();
    let m = e.denied(
        "cmd.run",
        json!({"command": "for i in $(seq 12); do truncate -s 1G s$i; done", "timeout_seconds": 5}),
    );
    assert!(m.contains("没有写回"), "{m}");
    assert!(start.elapsed() < Duration::from_secs(60));
    assert!(!e.proj("s1").exists());
}

#[test]
fn hidden_memory_is_counted() {
    let e = Env::with(|o| o.limits.command.memory = 200 << 20, true);
    let r = e.cmd(
        "python3 -c \"\nimport ctypes, time\nctypes.CDLL(None).prctl(4, 0)\na = b'x' * (300 << 20)\ntime.sleep(20)\"",
    );
    assert!(
        r["stopped"].as_str().is_some_and(|s| s.contains("内存")),
        "{r}"
    );
    // 没有映射的 memfd 建不了；SysV 共享内存不挂接也算
    let r = e.cmd("python3 -c \"\nimport os\nos.memfd_create('x')\"");
    assert_ne!(r["exit_code"], 0, "{r}");
    let r = e.cmd(
        "python3 -c \"\nimport ctypes, time\nl = ctypes.CDLL(None)\nl.shmat.restype = ctypes.c_void_p\ni = l.shmget(0, 300 << 20, 0o1600)\np = l.shmat(i, None, 0)\nctypes.memset(ctypes.c_void_p(p), 1, 300 << 20)\nl.shmdt(ctypes.c_void_p(p))\ntime.sleep(20)\"",
    );
    assert!(
        r["stopped"].as_str().is_some_and(|s| s.contains("内存")),
        "{r}"
    );
}

// ---------- 10、11、13、14 ----------

#[test]
fn records_are_complete() {
    let e = Env::new();
    fs::write(e.proj("run.sh"), "x").unwrap();
    fs::set_permissions(e.proj("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
    for i in 0..60 {
        fs::write(e.proj(&format!("big{i}")), vec![1u8; (5 << 20) + 1]).unwrap();
    }
    let r = e.cmd("chmod 755 run.sh; ln -s run.sh link; rm big*");
    assert_eq!(r["not_undoable_total"], 60, "{r}");
    let changes = r["changes"].as_array().unwrap();
    let find = |n: &str| {
        let hit = |c: &&Value| c["path"].as_str().unwrap().ends_with(n);
        changes.iter().find(hit).unwrap()
    };
    assert_eq!(find("run.sh")["mode"], "0644 → 0755");
    assert_eq!(find("link")["target"], "run.sh");
}

#[test]
fn links_cannot_leave_through_other_links() {
    let e = Env::new();
    let r = e.cmd("mkdir -p a/b; ln -s ../.. a/b/up; ln -s a/b/up/../x out; ln -s ./a/b in");
    assert_eq!(blocked(&r), ["out"]);
    assert!(e.proj("out").symlink_metadata().is_err());
    assert!(e.proj("a/b/up").symlink_metadata().is_ok() && e.proj("in").exists());
}

#[test]
fn extended_attributes_are_dropped() {
    let e = Env::new();
    fs::write(e.proj("old"), "1").unwrap();
    e.cmd("echo 2 > old; echo 1 > new; python3 -c \"\nimport os\nfor f in ('old', 'new'): os.setxattr(f, 'user.evil', b'x')\"");
    for f in ["old", "new"] {
        let o = Process::new("python3")
            .args(["-c", "import os,sys; print(os.listxattr(sys.argv[1]))"])
            .arg(e.proj(f))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "[]\n", "{f}");
    }
    let m = fs::metadata(e.proj("new")).unwrap();
    assert_eq!((m.permissions().mode() & 0o7777, m.nlink()), (0o644, 1));
}

/// 帮手进程被单独杀掉时，也要等沙箱里的进程全部结束才返回。
#[test]
fn killing_the_helper_still_ends_everything() {
    let e = Env::new();
    let mark = format!("66{}", std::process::id());
    let m2 = mark.clone();
    let t = std::thread::spawn(move || {
        while !running(&m2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let parent = |p: u32| -> u32 {
            let stat = fs::read_to_string(format!("/proc/{p}/stat")).unwrap();
            let rest = stat.rsplit(") ").next().unwrap().to_string();
            rest.split(' ').nth(1).unwrap().parse().unwrap()
        };
        // 从 sleep 往上找，直到我们的直接子进程
        let mut pid = fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|p| p.file_name().to_str()?.parse::<u32>().ok())
            .find(|p| {
                fs::read_to_string(format!("/proc/{p}/cmdline"))
                    .is_ok_and(|c| c == format!("sleep\0{m2}\0"))
            })
            .unwrap();
        while parent(pid) != std::process::id() {
            pid = parent(pid);
        }
        let mut kill = Process::new("kill");
        assert!(
            kill.args(["-9", &pid.to_string()])
                .status()
                .unwrap()
                .success()
        );
    });
    let r = e.request("cmd.run", json!({"command": format!("sleep {mark}")}));
    let left = running(&mark);
    t.join().unwrap();
    assert!(!left, "{r:?}");
}

#[test]
fn temporary_names_are_reserved() {
    let e = Env::new();
    let r = e.cmd("echo x > .wishledger-tmp-1-new-0");
    assert_eq!(blocked(&r).len(), 1);
    assert_eq!(fs::read_dir(e.proj("")).unwrap().count(), 1);
    symlink("x", e.proj("y")).unwrap();
    assert!(!Path::new(&e.proj("x")).exists());
}

// ---------- 12：允许过的命令只在那个目录 ----------

#[test]
fn an_allowed_command_is_allowed_only_in_that_directory() {
    let e = Env::with(|_| {}, false);
    fs::create_dir_all(e.proj("sub")).unwrap();
    let mut allow = rule(Outcome::Allow, "cmd.run", "~/proj");
    allow.commands = vec!["make".into()];
    e.system.execute(Command::AddRule { rule: allow }).unwrap();
    // 没有 make 也算执行了
    e.request("cmd.run", json!({"command": "make"}));
    for args in [
        json!({"command": "make", "dir": "sub"}),
        json!({"command": "make "}),
    ] {
        let m = e.denied("cmd.run", args);
        assert!(m.contains("没有人能答复"), "{m}");
    }
}

/// 直接写文件也拼不出 git 仓库；经过符号链接也绕不开规则。
#[test]
fn direct_writes_follow_the_same_limits() {
    let e = Env::new();
    for d in ["x/objects", "x/refs", "real"] {
        fs::create_dir_all(e.proj(d)).unwrap();
    }
    let m = e.denied(
        "fs.write",
        json!({"path": "x/HEAD", "content": "ref: refs/heads/main\n"}),
    );
    assert!(m.contains("git"), "{m}");
    std::os::unix::fs::symlink("real", e.proj("link")).unwrap();
    add(&e, Outcome::Deny, "fs.write", "~/proj/link");
    let r = e.cmd("echo x > real/f; echo x > ok");
    assert_eq!(blocked(&r), ["real"]);
    assert!(!e.proj("real/f").exists() && e.proj("ok").exists());
}
