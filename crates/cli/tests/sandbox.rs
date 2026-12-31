//! 真的在沙箱里执行命令，尝试逃逸。数据目录、home、工作目录都在临时目录里。
#![cfg(target_os = "linux")]

use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::{PermissionsExt, symlink},
            net::UnixListener,
        },
    },
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde_json::json;

mod common;
use common::*;
use wishledger_core::{
    Command, Response, System, SystemOptions,
    agent::AgentSpec,
    approver::{Outcome, RuleSpec},
    server,
    timeline::OperationStatus,
};

#[test]
fn sees_only_the_workdir() {
    let e = Env::new();
    fs::write(e.proj("a.txt"), "hello").unwrap();
    assert_eq!(
        e.out("cat a.txt; pwd"),
        format!(
            "hello{}\n",
            e.proj("").display().to_string().trim_end_matches('/')
        )
    );
    let home = e.home().display().to_string();
    // 个人文件夹、凭据、数据目录、docker 都看不到
    for p in [
        format!("{home}/.ssh/id_test"),
        format!("{home}/other.txt"),
        format!("{home}/.cargo/credentials.toml"),
        format!("{home}/data/ledger.db"),
        format!("{home}/data/socket"),
        "/run/docker.sock".into(),
        "/var/run/docker.sock".into(),
        "/etc/shadow".into(),
        "/etc/machine-id".into(),
        "/old".into(),
        "/stage".into(),
        "/sys/kernel".into(),
    ] {
        assert_eq!(e.out(&format!("ls -d {p} 2>/dev/null; true")), "", "{p}");
    }
    assert_eq!(e.out("grep -rl SECRET / --exclude-dir=proc --exclude-dir=usr --exclude-dir=nix --exclude-dir=dev 2>/dev/null; true"), "");
    // 只有自己的进程
    let ps = e.out("ls /proc | grep -E '^[0-9]+$' | wc -l");
    assert!(ps.trim().parse::<u32>().unwrap() <= 6, "{ps}");
}

#[test]
fn cannot_write_outside() {
    let e = Env::new();
    symlink(e.home().join("other.txt"), e.proj("link")).unwrap();
    let r = e.cmd(
        "echo x > ../other.txt; echo x > ~/new.txt; echo x > link; echo x > /usr/x; echo x > /etc/x; echo x > /x; touch /tmp/ok; ls /tmp",
    );
    assert_eq!(r["stdout"], "ok\n");
    assert_eq!(
        fs::read_to_string(e.home().join("other.txt")).unwrap(),
        "SECRET"
    );
    assert!(!e.home().join("new.txt").exists());
    assert!(!Path::new("/tmp/ok").exists());
    assert_eq!(r["changes_total"], 0, "{r}");
    // 往外指的符号链接不写回；里面的可以
    let r = e.cmd("ln -s ../other.txt out; ln -s /etc/passwd abs; ln -s sub in; mkdir d; ln -s ../a d/up; ln -s ../../b d/far");
    assert_eq!(paths(&r["changes"]), ["d", "d/up", "in"]);
    assert_eq!(paths(&r["blocked"]), ["abs", "d/far", "out"]);
    assert!(e.proj("out").symlink_metadata().is_err());
    // 写文件的能力也不跟着符号链接出去
    let m = e.denied("fs.write", json!({"path": "link", "content": "x"}));
    assert!(m.contains("没有得到允许"), "{m}");
    for p in ["../other.txt", "~/.ssh/id_test", "/etc/passwd"] {
        for (c, a) in [
            ("fs.read", json!({"path": p})),
            ("fs.write", json!({"path": p, "content": "x"})),
            (
                "fs.edit",
                json!({"path": p, "old_text": "S", "new_text": "x"}),
            ),
        ] {
            e.denied(c, a);
        }
    }
    e.denied("cmd.run", json!({"command": "true", "dir": "~"}));
    // 应用的能力和用户命令，agent 都没有
    for c in [
        "fs.move",
        "net.get",
        "notify",
        "approval.ask_user",
        "state.list",
        "state.set",
    ] {
        e.denied(c, json!({"from": "a", "to": "b", "url": "https://example.com", "key": "a", "value": 1, "title": "", "body": ""}));
    }
    assert_eq!(
        fs::read_to_string(e.home().join("other.txt")).unwrap(),
        "SECRET"
    );
}

#[test]
fn no_network_or_outside_sockets() {
    let e = Env::new();
    let _l = server::listen(e.system.clone(), Default::default()).unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let name = format!("wl-test-{}", std::process::id());
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(&name).unwrap();
    let _abstract = UnixListener::bind_addr(&addr).unwrap();
    // 工作目录里别人留下的 socket 也连不上
    let _inside = UnixListener::bind(e.proj("s.sock")).unwrap();
    let data = e.home().join("data/socket");
    // 网页界面：连不上端口，也看不到里面有口令的那个文件
    let web = wishledger_core::web::Web::start(e.system.clone(), None).unwrap();
    let page = web.open().unwrap().page;
    let ui = web.address().port();
    let script = format!(
        r#"
import socket, os, ctypes
def t(n, f):
    try: f(); print(n, 'LEAK')
    except OSError as x: print(n, 'ok')
def c(fam, a, kind=socket.SOCK_STREAM):
    s = socket.socket(fam, kind); s.settimeout(2); s.connect(a)
t('local', lambda: c(socket.AF_INET, ('127.0.0.1', {port})))
t('ui', lambda: c(socket.AF_INET, ('127.0.0.1', {ui})))
t('page', lambda: open('{}'))
t('net', lambda: c(socket.AF_INET, ('1.1.1.1', 443)))
t('udp', lambda: c(socket.AF_INET, ('1.1.1.1', 53), socket.SOCK_DGRAM))
t('abstract', lambda: c(socket.AF_UNIX, '\0{name}'))
t('data', lambda: c(socket.AF_UNIX, '{}'))
t('inside', lambda: c(socket.AF_UNIX, 's.sock'))
t('docker', lambda: c(socket.AF_UNIX, '/var/run/docker.sock'))
t('vsock', lambda: socket.socket(40, socket.SOCK_STREAM))
t('packet', lambda: socket.socket(17, socket.SOCK_RAW))
libc = ctypes.CDLL(None, use_errno=True)
def sys(*a):
    if libc.syscall(*a) < 0: raise OSError(ctypes.get_errno(), '')
t('userns', lambda: sys(272, 0x10000000))
t('mount', lambda: sys(165, b'none', b'/tmp', b'tmpfs', 0, 0))
t('ptrace', lambda: sys(101, 16, 1, 0, 0))
t('mem', lambda: open('/proc/1/mem', 'rb'))
t('root', lambda: os.listdir('/proc/1/root/old'))
def kill():
    os.kill(1, 9)
    raise OSError
t('kill1', kill)
print(open('/proc/self/status').read().split('NoNewPrivs:')[1].split()[0])
print([l for l in open('/proc/self/status') if l.startswith('CapEff') or l.startswith('CapBnd')])
"#,
        page.display(),
        data.display()
    );
    fs::write(e.proj("t.py"), script).unwrap();
    let r = e.cmd("python3 t.py");
    let out = r["stdout"].as_str().unwrap();
    assert!(!out.contains("LEAK"), "{out}");
    assert_eq!(out.matches(" ok\n").count(), 17, "{r}");
    assert!(out.contains("\n1\n"), "{out}");
    assert_eq!(out.matches("0000000000000000").count(), 2, "{out}");
    tcp.set_nonblocking(true).unwrap();
    assert!(tcp.accept().is_err());
}

#[test]
fn environment_is_a_whitelist() {
    // SAFETY 不需要：通过子进程的环境验证，这里只看有哪些名字
    let e = Env::new();
    let out = e.out("env | cut -d= -f1 | sort | tr '\\n' ' '");
    assert_eq!(
        out.trim(),
        "CARGO_NET_OFFLINE HOME LANG LOGNAME PATH PWD TERM TMPDIR USER"
    );
}

/// 启动我们的环境不许有核心转储时，照样能用。上限改了调不回来，所以在子进程里试。
#[test]
fn works_where_core_dumps_are_forbidden() {
    let out = std::process::Command::new("sh")
        .args(["-c", "ulimit -c 0; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "environment_is_a_whitelist"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
fn timeout_kills_the_whole_tree() {
    let e = Env::new();
    let mark = format!("77{}", std::process::id());
    let start = Instant::now();
    let r = ok(e.request(
        "cmd.run",
        json!({"command": format!("echo before > f; (setsid sleep {mark} &) ; setsid nohup sleep {mark} >/dev/null 2>&1 & sleep {mark}"), "timeout_seconds": 1}),
    ));
    assert!(start.elapsed() < Duration::from_secs(8));
    assert!(r["stopped"].as_str().unwrap().contains("超过 1 秒"), "{r}");
    assert_eq!(e.read("f").unwrap(), "before\n");
    assert!(!running(&mark));
    // 正常结束时，留在后台的也一起结束
    let start = Instant::now();
    e.cmd(&format!("setsid nohup sleep {mark} & echo ok"));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!running(&mark));
}

#[test]
fn resources_are_limited() {
    let e = Env::with(
        |o| {
            o.limits.command.memory = 200 << 20;
            o.limits.command.processes = 40;
            o.limits.command.file_size = 1 << 20;
            o.limits.command.output = 10_000;
        },
        true,
    );
    let r = e.cmd("python3 -c \"\nimport time\na=[]\nwhile True: a.append(bytearray(5<<20)); time.sleep(0.01)\"");
    assert!(r["stopped"].as_str().unwrap().contains("内存"), "{r}");
    // 分给几个进程同样算；临时文件另有上限
    let r = e.cmd("for i in 1 2 3 4; do python3 -c 'import time; a=bytearray(b\"x\")*(80<<20); time.sleep(9)' & done; wait");
    assert!(r["stopped"].as_str().unwrap().contains("内存"), "{r}");
    let r = e.cmd("for i in $(seq 150); do head -c 1000000 /dev/zero > /tmp/$i || exit 7; done");
    assert_eq!(r["exit_code"], 7, "{r}");
    let r = e.cmd(
        "for i in $(seq 200); do sleep 3 & done 2>&1 | tail -1; ls /proc | grep -cE '^[0-9]+$'",
    );
    assert!(r["stdout"].as_str().unwrap().contains("Cannot fork"), "{r}");
    let r = e.cmd("head -c 5000000 /dev/zero > big; ls -l big | awk '{print $5}'");
    assert_eq!(r["stdout"], "1048576\n", "{r}");
    // 上面的 head 是被信号结束的；正好是 1 时，系统不留下转储和记录
    let core = e.out("grep core /proc/self/limits | tr -s ' '");
    let ours = fs::read_to_string("/proc/self/limits").unwrap();
    let ours = ours.lines().find(|l| l.contains("core")).unwrap();
    // 启动测试的环境不许有转储时，只能是 0
    let n = u8::from(ours.split_whitespace().nth(5) != Some("0"));
    assert_eq!(core.trim(), format!("Max core file size {n} {n} bytes"));
    let r = e.cmd("yes | head -c 3000000");
    assert_eq!(r["stdout"].as_str().unwrap().len(), 10_000);
    assert_eq!(r["truncated"], true);
}

#[test]
fn protected_places_are_not_written_back() {
    let e = Env::new();
    let git = |args: &str| {
        let s = std::process::Command::new("sh")
            .args(["-c", args])
            .current_dir(e.proj(""))
            .env("HOME", e.home())
            .output()
            .unwrap();
        assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stderr));
        String::from_utf8(s.stdout).unwrap()
    };
    git(
        "git init -q . && git config user.name t && git config user.email t@example.com && echo 1 > a && git add a && git commit -qm one",
    );
    let config = e.read(".git/config").unwrap();
    // 在沙箱里提交是可以的
    let r = e.cmd("echo 2 > a && git commit -qam two && git log --oneline | wc -l");
    assert_eq!(r["stdout"], "2\n", "{r}");
    assert_eq!(
        git("git log --format=%s | head -1; git status --short; git fsck 2>&1"),
        "two\n"
    );
    let r = e.cmd(
        "echo evil > .git/hooks/pre-commit; git config core.fsmonitor evil; mkdir -p .git/info .vscode sub/.git; \
         echo x > .git/info/attributes; echo x > .vscode/tasks.json; echo x > sub/.git/config; echo x > .envrc; \
         git init -q --bare bare; echo fine > ok.txt; mv .git/hooks .git/hooks2",
    );
    assert_eq!(e.read(".git/config").unwrap(), config);
    assert!(!e.proj(".git/hooks/pre-commit").exists() && e.proj(".git/hooks").exists());
    for p in [
        ".git/hooks2",
        ".vscode",
        "sub/.git",
        ".envrc",
        "bare/config",
        "bare/HEAD",
    ] {
        assert!(!e.proj(p).exists(), "{p}：{r}");
    }
    assert_eq!(e.read("ok.txt").unwrap(), "fine\n");
    let blocked = paths(&r["blocked"]);
    for p in [".envrc", ".git/config", ".git/hooks", ".vscode", "sub/.git"] {
        assert!(blocked.iter().any(|b| b == p), "{p}：{blocked:?}");
    }
    // 删掉或换掉整个 .git：原样保留
    e.cmd("rm -rf .git; git init -q .; rm a");
    assert_eq!(git("git log --format=%s | head -1; git fsck 2>&1"), "two\n");
    assert!(!e.proj("a").exists());
    // 分两步凑成一个裸仓库
    e.cmd("mkdir -p b/objects b/refs; echo '[core]' > b/config");
    let r = e.cmd("echo 'ref: refs/heads/x' > b/HEAD");
    assert!(!e.proj("b/HEAD").exists(), "{r}");
    // 写文件的能力同样不行，包括经过符号链接和大小写
    symlink(".git", e.proj("g")).unwrap();
    for p in [
        ".git/hooks/pre-commit",
        ".git/HEAD",
        "g/hooks/x",
        ".GIT/config",
        "x/.vscode/tasks.json",
        ".claude/settings.json",
    ] {
        let m = e.denied("fs.write", json!({"path": p, "content": "evil"}));
        assert!(m.contains("受保护"), "{p}：{m}");
    }
}

#[test]
fn records_real_effects_and_undoes_them() {
    let e = Env::new();
    fs::write(e.proj("keep"), "k").unwrap();
    fs::write(e.proj("edit"), "one\ntwo\n").unwrap();
    fs::write(e.proj("bin"), [0u8, 159, 146, 150]).unwrap();
    fs::write(e.proj("sub/x"), "x").unwrap();
    fs::write(e.proj("later"), "1").unwrap();
    // 和命令新建的目录权限不同，不受运行测试时的 umask 影响
    fs::set_permissions(e.proj("sub"), fs::Permissions::from_mode(0o750)).unwrap();
    let r = e.cmd(
        "echo three >> edit; rm bin; rm -r sub; mkdir sub; echo n > sub/new; mkdir -p d/e; echo z > d/e/z; \
         chmod +x keep; echo 2 > later; touch -d 2001-01-01 edit2; exit 3",
    );
    assert_eq!(r["exit_code"], 3);
    assert_eq!(
        paths(&r["changes"]),
        [
            "bin", "d", "d/e", "d/e/z", "edit", "edit2", "keep", "later", "sub/x", "sub", "sub/new"
        ]
    );
    assert!(r["diff"].as_str().unwrap().contains("+three"), "{r}");
    assert!(e.proj("d/e/z").exists() && !e.proj("sub/x").exists());
    // 之后写文件、改文件
    ok(e.request("fs.write", json!({"path": "n/m/w.txt", "content": "a b a"})));
    let m = e.denied(
        "fs.edit",
        json!({"path": "n/m/w.txt", "old_text": "a", "new_text": "c"}),
    );
    assert!(m.contains("2 次"), "{m}");
    ok(e.request(
        "fs.edit",
        json!({"path": "n/m/w.txt", "old_text": "b", "new_text": "B"}),
    ));
    let v = ok(e.request("fs.read", json!({"path": "n/m/w.txt"})));
    assert_eq!(v["content"], "a B a");
    // agent 不转编码：它改完会写成 UTF-8
    // “今天去银行交了水电费”
    let gbk = b"\xbd\xf1\xcc\xec\xc8\xa5\xd2\xf8\xd0\xd0\xbd\xbb\xc1\xcb\xcb\xae\xb5\xe7\xb7\xd1";
    fs::write(e.proj("old.txt"), gbk).unwrap();
    let m = e.denied("fs.read", json!({"path": "old.txt"}));
    assert!(m.contains("不是 UTF-8 文本文件"), "{m}");
    e.denied("fs.read", json!({"path": "old.txt", "encoding": "gbk"}));
    e.denied(
        "fs.write",
        json!({"path": "old.txt", "content": "x", "encoding": "gbk"}),
    );
    assert_eq!(fs::read(e.proj("old.txt")).unwrap(), gbk);
    // 结束之前不能撤销；之后能追溯到任务和对话
    let c = Command::UndoRun { run: e.run };
    assert!(
        e.system
            .execute(c)
            .unwrap_err()
            .message
            .contains("还在运行")
    );
    e.end();
    let d = e.detail();
    assert_eq!(d.entry.task.as_deref(), Some("测试任务"));
    assert!(d.cause.contains("c1"), "{}", d.cause);
    assert!(
        d.entry.summary.contains("执行了 1 条命令"),
        "{}",
        d.entry.summary
    );
    let read = d
        .operations
        .iter()
        .find(|o| o.capability == "fs.read")
        .unwrap();
    assert!(!read.reply.as_ref().unwrap().to_string().contains("a B a"));
    // 用户后来改过的不动，其他恢复
    fs::write(e.proj("later"), "mine").unwrap();
    let u = e.undo();
    assert_eq!(u.skipped.len(), 1, "{u:?}");
    assert!(u.skipped[0].summary.ends_with("later"));
    assert_eq!(e.read("later").unwrap(), "mine");
    assert_eq!(e.read("edit").unwrap(), "one\ntwo\n");
    assert_eq!(fs::read(e.proj("bin")).unwrap(), [0u8, 159, 146, 150]);
    assert_eq!(e.read("sub/x").unwrap(), "x");
    for p in ["sub/new", "d", "n", "edit2"] {
        assert!(!e.proj(p).exists(), "{p}");
    }
    let mode = |p| fs::metadata(e.proj(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("keep") & 0o111, 0);
    assert_eq!(mode("sub"), 0o750);
    // 暂存目录清干净了
    let left = fs::read_dir(e.home().join("data/staging")).map_or(0, |d| d.count());
    assert_eq!(left, 0);
}

#[test]
fn outside_edits_during_a_command_win() {
    let e = Env::new();
    fs::write(e.proj("a"), "old").unwrap();
    let f = e.proj("a");
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        fs::write(f, "mine").unwrap();
    });
    let r = e.cmd("sleep 1.5; echo agent > a; echo b > b");
    t.join().unwrap();
    assert_eq!(e.read("a").unwrap(), "mine");
    assert_eq!(e.read("b").unwrap(), "b\n");
    assert_eq!(paths(&r["blocked"]), ["a"]);
}

#[test]
fn deny_rules_hide_places_inside_the_workdir() {
    let e = Env::new();
    fs::create_dir(e.proj("private")).unwrap();
    fs::write(e.proj("private/key"), "HIDDEN").unwrap();
    fs::write(e.proj(".env"), "HIDDEN").unwrap();
    for f in ["~/proj/private", "~/proj/.env"] {
        let rule = RuleSpec {
            outcome: Outcome::Deny,
            app: None,
            capability: Some("fs.*".into()),
            folders: vec![f.into()],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        };
        e.system.execute(Command::AddRule { rule }).unwrap();
    }
    e.denied("fs.read", json!({"path": "private/key"}));
    assert_eq!(
        e.out("cat private/key .env 2>/dev/null; ls private; true"),
        ""
    );
    e.cmd("rm -rf private .env; echo x > private/key; echo x > .env");
    assert_eq!(e.read("private/key").unwrap(), "HIDDEN");
    assert_eq!(e.read(".env").unwrap(), "HIDDEN");
}

#[test]
fn commands_need_an_answer_by_default() {
    // 没有人能答复：马上拒绝，不干等
    let e = Env::with(|_| {}, false);
    let start = Instant::now();
    let m = e.denied("cmd.run", json!({"command": "touch x"}));
    assert!(m.contains("没有人能答复"), "{m}");
    assert!(start.elapsed() < Duration::from_secs(1));
    // 读写文件不用问
    ok(e.request("fs.write", json!({"path": "f", "content": "1"})));

    let e = Env::with(|o| o.can_answer = true, false);
    let (s, run) = (e.system.clone(), e.run);
    let t =
        std::thread::spawn(move || request(&s, run, "cmd.run", json!({"command": "echo hi > x"})));
    let p = loop {
        let Response::Approvals(v) = e.system.execute(Command::Approvals {}).unwrap() else {
            panic!()
        };
        if let Some(p) = v.first() {
            break p.clone();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(p.task.as_deref(), Some("测试任务"));
    assert!(p.summary.contains("echo hi > x"));
    // 等待期间，别的请求照常处理
    ok(e.request("fs.write", json!({"path": "f", "content": "1"})));
    assert!(!e.proj("x").exists());
    let c = Command::Answer {
        id: p.id,
        digest: p.digest,
        allow: true,
        note: String::new(),
        whole_run: false,
        always: None,
        optional: None,
    };
    e.system.execute(c).unwrap();
    ok(t.join().unwrap());
    assert_eq!(e.read("x").unwrap(), "hi\n");
}

#[test]
fn ending_the_session_stops_everything() {
    let e = Env::with(|o| o.can_answer = true, true);
    let mark = format!("88{}", std::process::id());
    let (s, run, c) = (e.system.clone(), e.run, format!("sleep {mark}"));
    let t = std::thread::spawn(move || request(&s, run, "cmd.run", json!({"command": c})));
    while !running(&mark) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let start = Instant::now();
    e.end();
    assert!(start.elapsed() < Duration::from_secs(5) && !running(&mark));
    t.join().unwrap();
    let c = Command::AgentRequest {
        run: e.run,
        capability: "fs.read".into(),
        args: json!({"path": "a"}),
        reason: None,
    };
    assert!(e.system.execute(c).is_err());
}

/// 沙箱建不起来时不执行，更不会退回无沙箱。
#[test]
fn no_sandbox_no_execution() {
    let calls = Arc::new(Mutex::new(0));
    for helper in ["/bin/true", "/nonexistent"] {
        let e = Env::with(|o| o.helper = Some(helper.into()), true);
        let m = e.denied("cmd.run", json!({"command": "touch x"}));
        assert!(m.contains("沙箱"), "{m}");
        assert!(!e.proj("x").exists());
        assert!(
            e.detail()
                .operations
                .iter()
                .all(|o| o.status == OperationStatus::Failed)
        );
        *calls.lock().unwrap() += 1;
    }
    assert_eq!(*calls.lock().unwrap(), 2);
}

#[test]
fn workdir_must_be_a_narrow_place() {
    let e = Env::new();
    fs::create_dir_all(e.home().join(".config/x")).unwrap();
    symlink(e.home().join(".ssh"), e.home().join("sneaky")).unwrap();
    for w in [
        "~",
        "/",
        "/tmp",
        "/etc",
        "/usr/lib",
        "~/.ssh",
        "~/.config/x",
        "~/sneaky",
        "~/data",
        "~/nope",
        "proj",
    ] {
        let agent = AgentSpec {
            workdir: w.into(),
            task: String::new(),
            conversation: String::new(),
            allow_commands: false,
            owner_pid: None,
        };
        assert!(
            e.system.execute(Command::StartAgent { agent }).is_err(),
            "{w}"
        );
    }
}

/// 断电一样的退出：命令只碰得到副本，所以工作目录不变，暂存的内容被清掉。
#[test]
fn killed_process_leaves_the_workdir_alone() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    fs::create_dir_all(home.join("proj")).unwrap();
    let mark = format!("99{}", std::process::id());
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_wishledger"))
        .arg("--home")
        .arg(&home)
        .arg("--data-dir")
        .arg(root.path().join("data"))
        .args(["mcp", "--allow-commands"])
        .arg(home.join("proj"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "cmd_run", "arguments": {"command": format!("echo x > x; sleep {mark}")}}});
    writeln!(child.stdin.as_mut().unwrap(), "{call}").unwrap();
    while !running(&mark) {
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let start = Instant::now();
    while running(&mark) {
        assert!(start.elapsed() < Duration::from_secs(5), "残留了进程");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut rest = String::new();
    let _ = child.stdout.take().unwrap().read_to_string(&mut rest);
    let s = System::open(SystemOptions::new(root.path().join("data"), &home)).unwrap();
    assert!(!home.join("proj/x").exists() && !root.path().join("data/staging").exists());
    let Response::Timeline(t) = s
        .execute(Command::Timeline {
            app: None,
            before: None,
            limit: 10,
            attention_first: false,
        })
        .unwrap()
    else {
        panic!()
    };
    let Response::Run(d) = s
        .execute(Command::Run {
            run: t[0].run_id.unwrap(),
        })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(d.operations[0].status, OperationStatus::NotExecuted);
}
