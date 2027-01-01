//! 真的运行二进制。数据目录和 home 都在临时目录里。

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use serde_json::{Value, json};

struct Env(tempfile::TempDir);

impl Env {
    fn new() -> Self {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("home/Downloads")).unwrap();
        Self(t)
    }
    fn path(&self, p: &str) -> PathBuf {
        self.0.path().join(p)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_wishledger"));
        c.env_remove("WISHLEDGER_DATA_DIR")
            .env_remove("WISHLEDGER_CORE_DUMPS")
            .env_remove("WISHLEDGER_HOME")
            .arg("--home")
            .arg(self.path("home"))
            .arg("--data-dir")
            .arg(self.path("data"))
            .args(args)
            .stdin(Stdio::null());
        c
    }
    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let o = self.output(args);
        assert!(
            o.status.success(),
            "{args:?}：{}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
    fn json(&self, args: &[&str]) -> Value {
        let mut a = vec!["--json"];
        a.extend(args);
        serde_json::from_str::<Value>(&self.ok(&a)).unwrap()["data"].take()
    }
    fn err(&self, args: &[&str]) -> String {
        let o = self.output(args);
        assert!(!o.status.success(), "{args:?} 应当失败");
        String::from_utf8(o.stderr).unwrap()
    }
    fn old_file(&self, name: &str) {
        let p = self.path("home/Downloads").join(name);
        fs::write(&p, name).unwrap();
        let f = fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }
    fn exists(&self, name: &str) -> bool {
        self.path("home/Downloads").join(name).exists()
    }
    fn serve(&self) -> Server {
        let child = self
            .command(&["serve"])
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        until_up(self);
        Server(child)
    }
}

fn until_up(e: &Env) {
    let socket = e.path("data/socket");
    let start = Instant::now();
    while wishledger_core::server::connect(&socket).is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "常驻进程没有启动"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Server(Child);

impl Server {
    fn terminate(mut self) {
        let pid = self.0.id().to_string();
        assert!(Command::new("kill").arg(&pid).status().unwrap().success());
        assert!(self.0.wait().unwrap().success());
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn sample(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps")
        .join(name);
    p.display().to_string()
}

/// 一个进程的核心转储上限：软的、硬的。
#[cfg(target_os = "linux")]
fn core_limits(limits: &str) -> (String, String) {
    let l = limits.lines().find(|l| l.contains("core")).unwrap();
    let mut l = l.split_whitespace().skip(4).map(String::from);
    (l.next().unwrap(), l.next().unwrap())
}

/// 常驻进程不留核心转储，除非打开开发用的开关；它启动的外部命令用你原来的上限。
#[cfg(target_os = "linux")]
#[test]
fn no_core_dumps_unless_asked() {
    let of = |pid: &str| core_limits(&fs::read_to_string(format!("/proc/{pid}/limits")).unwrap());
    let (soft, hard) = of("self");
    let off = if hard == "0" { "0" } else { "1" };

    let e = Env::new();
    let server = e.serve();
    assert_eq!(of(&server.0.id().to_string()), (off.into(), hard.clone()));
    let script = r#"cat /proc/self/limits > "$0/limits""#;
    let dir = e.path("").display().to_string();
    e.ok(&[
        "models", "external", "--wish", "--", "/bin/sh", "-c", script, &dir,
    ]);
    // 它没有回答，许愿不会成功
    e.err(&["wish", "--agree", "打个招呼"]);
    let theirs = fs::read_to_string(e.path("limits")).unwrap();
    assert_eq!(core_limits(&theirs), (soft.clone(), hard.clone()));
    drop(server);

    let key = wishledger_core::core_dump::KEEP;
    let log = e.path("log");
    let mut c = e.command(&["serve"]);
    c.env(key, "1").stderr(fs::File::create(&log).unwrap());
    let server = Server(c.spawn().unwrap());
    let start = Instant::now();
    while !fs::read_to_string(&log).unwrap().contains("可能有密钥") {
        assert!(start.elapsed() < Duration::from_secs(10), "没有说明");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(of(&server.0.id().to_string()), (soft, hard));
    drop(server);
    // 别的值不算打开
    let o = e.command(&["apps"]).env(key, "0").output().unwrap();
    assert!(o.status.success() && !String::from_utf8_lossy(&o.stderr).contains(key));
}

/// 能打开的文件太少时常驻进程自己提高；它启动的外部命令用你原来的上限。
#[test]
fn enough_files_can_be_open() {
    let e = Env::new();
    let dir = e.path("").display().to_string();
    let real = e.command(&["serve"]);
    let mut c = Command::new("/bin/sh");
    c.args(["-c", r#"ulimit -S -n 256; exec "$0" "$@""#])
        .arg(real.get_program())
        .args(real.get_args())
        .stderr(Stdio::null());
    for (k, v) in real.get_envs() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    let server = Server(c.spawn().unwrap());
    until_up(&e);
    #[cfg(target_os = "linux")]
    {
        let of = fs::read_to_string(format!("/proc/{}/limits", server.0.id())).unwrap();
        let l = of.lines().find(|l| l.contains("open files")).unwrap();
        let l: Vec<u64> = l
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        assert_eq!(l[0], l[1].min(4096), "{of}");
    }
    let script = r#"ulimit -S -n > "$0/files""#;
    e.ok(&[
        "models", "external", "--wish", "--", "/bin/sh", "-c", script, &dir,
    ]);
    // 它没有回答，许愿不会成功
    e.err(&["wish", "--agree", "打个招呼"]);
    assert_eq!(fs::read_to_string(e.path("files")).unwrap().trim(), "256");
    drop(server);
}

/// 样例 A 全程：安装 → 确认权限 → 预演 → 确认 → 触发 → 时间线 → 撤销。
fn tidy_flow(e: &Env) {
    e.old_file("a.jpg");
    e.old_file("setup.dmg");
    e.old_file("notes.txt");
    let text = e.ok(&["install", &sample("tidy-downloads")]);
    assert!(text.contains("下一步"), "{text}");
    assert!(
        e.err(&["preview", "tidy-downloads"])
            .contains("还没有确认权限")
    );
    let text = e.ok(&["permissions", "tidy-downloads", "--confirm"]);
    assert!(
        text.contains("~/Downloads") && text.contains("每天 21:00"),
        "{text}"
    );
    let plan = e.json(&["preview", "tidy-downloads"]);
    assert_eq!(plan["items"].as_array().unwrap().len(), 3);
    assert!(e.exists("a.jpg"));
    let r = e.json(&["confirm", &plan["id"].to_string()]);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 0);
    assert!(e.exists("图片/a.jpg") && e.exists("安装包/setup.dmg") && e.exists("notes.txt"));

    e.old_file("b.png");
    let d = e.json(&["trigger", "tidy-downloads"]);
    assert!(e.exists("图片/b.png"));
    let run = d["entry"]["run_id"].to_string();
    let text = e.ok(&["timeline"]);
    assert!(
        text.contains("移动了 1 个文件") && text.contains("[执行计划]"),
        "{text}"
    );
    assert!(e.ok(&["run", &run]).contains("应用说的原因：这是图片"));
    e.ok(&["undo", &run]);
    assert!(e.exists("b.png") && e.exists("图片/a.jpg"));
    assert!(e.err(&["undo", &run]).contains("已经撤销过了"));
    assert!(
        e.ok(&["export"])
            .lines()
            .all(|l| serde_json::from_str::<Value>(l).is_ok())
    );
}

#[test]
fn tidy_downloads_in_process() {
    let e = Env::new();
    tidy_flow(&e);
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(e.path("data")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn tidy_downloads_through_server() {
    let e = Env::new();
    let s = e.serve();
    use std::os::unix::fs::PermissionsExt;
    // 建好后紧接着改权限，机器忙时可能还没改完（目录本身是 0700）
    let mode = || {
        let m = fs::metadata(e.path("data/socket")).unwrap();
        m.permissions().mode() & 0o777
    };
    let start = Instant::now();
    while mode() != 0o600 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(mode(), 0o600);
    tidy_flow(&e);
    // 第二个常驻进程起不来
    assert!(e.err(&["serve"]).contains("正被另一个"));
    // home 不同的命令不会被误执行
    let o = Command::new(env!("CARGO_BIN_EXE_wishledger"))
        .args(["--home", "/tmp", "--data-dir"])
        .arg(e.path("data"))
        .arg("apps")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("home"));
    s.terminate();
    assert!(!e.path("data/socket").exists());
    // 常驻进程退出后，历史还在，命令改为自己执行
    assert!(e.ok(&["apps"]).contains("启用，版本 "));
}

/// 打开“有新文件就整理”后，下载完就移走；没开常驻进程时下载的，开了就补上。
#[test]
fn new_files_are_tidied_by_the_server() {
    let e = Env::new();
    let app = "tidy-downloads";
    e.ok(&["install", &sample(app)]);
    e.ok(&["settings", app, "auto=on"]);
    assert!(e.ok(&["settings", app]).contains("开着"));
    e.ok(&["permissions", app, "--confirm"]);
    let plan = e.json(&["preview", app]);
    e.ok(&["confirm", &plan["id"].to_string()]);
    let wait = |name: &str| {
        let start = Instant::now();
        while !e.exists(name) {
            assert!(start.elapsed() < Duration::from_secs(40), "没有移动 {name}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    e.old_file("a.jpg");
    let s = e.serve();
    fs::write(e.path("home/Downloads/b.jpg"), "x").unwrap();
    wait("图片/a.jpg");
    wait("图片/b.jpg");
    s.terminate();
}

/// 不加 --yes 只说明，什么也不做；卸载后移动过的文件仍能撤销，同一个应用可以再装。
#[test]
fn uninstall_asks_first() {
    let e = Env::new();
    let s = e.serve();
    tidy_flow(&e);
    let app = "tidy-downloads";
    for (args, says) in [
        (vec!["uninstall", app], "还没有卸载"),
        (vec!["clear-data", app], "还没有清除"),
    ] {
        let o = e.output(&args);
        assert!(o.status.success());
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains(says) && err.contains("--yes"), "{err}");
    }
    let text = e.ok(&["uninstall", app]);
    assert!(
        text.contains("每天 21:00") && text.contains("仍能撤销"),
        "{text}"
    );
    assert!(e.ok(&["apps"]).contains(app));
    e.ok(&["clear-data", app, "--yes"]);
    e.ok(&["uninstall", app, "--yes"]);
    assert!(!e.ok(&["apps"]).contains(app));
    assert!(e.ok(&["apps", "--uninstalled"]).contains(app));
    assert!(e.err(&["trigger", app]).contains(app));
    s.terminate();

    assert!(e.ok(&["timeline"]).contains("应用已卸载"));
    assert!(e.exists("图片/a.jpg") && !e.exists("a.jpg"));
    let plan = e.json(&["timeline"]);
    let run = (plan.as_array().unwrap().iter())
        .find(|t| t["kind"] == "plan")
        .unwrap();
    e.ok(&["undo", &run["run_id"].to_string()]);
    assert!(e.exists("a.jpg"));

    let text = e.ok(&["install", &sample(app)]);
    assert!(text.contains("下一步"), "{text}");
    assert!(e.err(&["preview", app]).contains("还没有确认权限"));
    assert!(e.ok(&["apps", "--uninstalled"]).contains("没有卸载过应用"));
}

/// 用假的 systemctl：只记下参数，`fail` 在就失败。
#[cfg(target_os = "linux")]
#[test]
fn autostart_writes_and_removes_its_service() {
    let e = Env::new();
    let bin = e.path("bin");
    fs::create_dir(&bin).unwrap();
    let fake = format!(
        "#!/bin/sh\n[ -e '{0}/fail' ] && {{ echo 坏了 >&2; exit 1; }}\necho \"$@\" >> '{0}/log'\n",
        e.path("").display()
    );
    fs::write(bin.join("systemctl"), fake).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    fs::set_permissions(bin.join("systemctl"), mode).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let mut c = e.command(&["autostart"]);
        c.args(args).env("PATH", &path);
        let o = c.env("XDG_CONFIG_HOME", e.path("config")).output().unwrap();
        let all = [o.stdout, o.stderr].concat();
        (o.status.success(), String::from_utf8(all).unwrap())
    };
    let units = || -> Vec<PathBuf> {
        let dir = fs::read_dir(e.path("config/systemd/user"));
        dir.map_or(vec![], |d| d.map(|f| f.unwrap().path()).collect())
    };
    let log = || fs::read_to_string(e.path("log")).unwrap_or_default();

    assert!(run(&[]).1.contains("不会自动启动"));
    assert!(run(&["off"]).1.contains("本来就没有打开"));
    // 没成功就不留下文件
    fs::write(e.path("fail"), "").unwrap();
    let (ok, says) = run(&["on"]);
    assert!(
        !ok && says.contains("坏了") && says.contains("没有打开"),
        "{says}"
    );
    assert!(units().is_empty());
    fs::remove_file(e.path("fail")).unwrap();

    let (ok, says) = run(&["on"]);
    assert!(ok && says.contains("已经启动"), "{says}");
    let [unit] = &units()[..] else { panic!() };
    let name = unit.file_name().unwrap().to_str().unwrap().to_string();
    assert!(log().ends_with(&format!(
        "--user daemon-reload\n--user reset-failed {name}\n--user enable --now {name}\n"
    )));
    let text = fs::read_to_string(unit).unwrap();
    let data = format!("--data-dir \"{}\"", e.path("data").display());
    assert!(text.contains(&data) && text.contains(env!("CARGO_BIN_EXE_wishledger")));
    assert!(run(&[]).1.contains("登录后自动启动常驻进程，服务是"));
    // 程序换过位置；改的时候没成功，就还是原来的
    let moved = text.replace("ExecStart=\"", "ExecStart=\"/old");
    fs::write(unit, &moved).unwrap();
    assert!(run(&[]).1.contains("可能换过位置"));
    fs::write(e.path("fail"), "").unwrap();
    let (ok, says) = run(&["on"]);
    assert!(!ok && says.contains("还是原来的设置"), "{says}");
    assert_eq!(fs::read_to_string(unit).unwrap(), moved);
    fs::remove_file(e.path("fail")).unwrap();

    // 已经有常驻进程时不再启动一个
    let server = e.serve();
    let (ok, says) = run(&["on"]);
    assert!(ok && says.contains("没有另外启动"), "{says}");
    assert!(log().ends_with(&format!("--user enable {name}\n")));
    assert_eq!(fs::read_to_string(unit).unwrap(), text);
    drop(server);

    let (ok, says) = run(&["off"]);
    assert!(ok && says.contains("数据没有动"), "{says}");
    assert!(log().ends_with(&format!(
        "--user disable --now {name}\n--user daemon-reload\n"
    )));
    assert!(units().is_empty() && e.path("data").is_dir());

    // 用户自己写的不动
    fs::write(unit, "[Service]\nExecStart=/mine\n").unwrap();
    for args in [["on"], ["off"]] {
        let (ok, says) = run(&args);
        assert!(!ok && says.contains("没有动它"), "{says}");
    }
    assert!(run(&[]).1.contains("由它决定"));
    assert!(fs::read_to_string(unit).unwrap().contains("/mine"));

    // 账本打不开也关得掉，数据目录没有了也不会又建出来。这时只用系统目录里的 systemctl，没有就报错
    let wants = e.path("config/systemd/user/default.target.wants");
    fs::create_dir_all(&wants).unwrap();
    for broken in [true, false] {
        fs::write(unit, &text).unwrap();
        std::os::unix::fs::symlink(unit, wants.join(&name)).unwrap();
        match broken {
            true => fs::write(e.path("data/ledger.db"), "坏的").unwrap(),
            false => fs::remove_dir_all(e.path("data")).unwrap(),
        }
        let before = log();
        let (_, says) = run(&["off"]);
        assert!(!unit.exists(), "{says}");
        assert!(wants.join(&name).symlink_metadata().is_err());
        assert_eq!(log(), before);
    }
    assert!(!e.path("data").exists());
}

/// 标准错误会进系统日志时，不打印应用的通知。
#[test]
fn the_service_does_not_print_notifications() {
    let e = Env::new();
    let allowed = serde_json::json!({"permissions": {"notify": true}});
    enable(
        &e,
        "a",
        allowed,
        r#"await notify({title: "悄悄话", body: ""});"#,
    );
    for (args, printed) in [
        (&["serve"][..], true),
        (&["serve", "--no-notifications"], false),
    ] {
        let log = e.path("log");
        let mut c = e.command(args);
        c.stderr(fs::File::create(&log).unwrap());
        let s = Server(c.spawn().unwrap());
        let said = || fs::read_to_string(&log).unwrap();
        let start = Instant::now();
        while !said().contains("常驻进程已启动") {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        e.ok(&["trigger", "a"]);
        s.terminate();
        assert_eq!(said().contains("悄悄话"), printed);
    }
}

/// 登录后自动运行的程序：别人能写的地方、agent 用过的工作目录里的都不行；
/// 反过来，工作目录里有这样的程序时也不能开始 agent 会话。
#[cfg(target_os = "linux")]
#[test]
fn programs_started_at_login_are_kept_from_agents() {
    let e = Env(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
    fs::create_dir_all(e.path("home/proj")).unwrap();
    let program = e.path("home/proj/wishledger");
    fs::hard_link(env!("CARGO_BIN_EXE_wishledger"), &program).unwrap();
    let check = |p: &Path| {
        let o = e.output(&["autostart", "--check", p.to_str().unwrap()]);
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    };
    let config = e.path("config");
    let mcp = || {
        let mut c = e.command(&["mcp"]);
        c.arg(e.path("home/proj")).env("XDG_CONFIG_HOME", &config);
        let o = c.output().unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    };
    assert_eq!(check(&program), (true, String::new()));
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    fs::write(tmp.path().join("x"), "").unwrap();
    assert!(check(&tmp.path().join("x")).1.contains("别的用户也能写"));

    // 桌面版的文件指向工作目录里
    fs::create_dir_all(config.join("autostart")).unwrap();
    let file = config.join("autostart/wishledger-desktop.desktop");
    let text = format!("[Desktop Entry]\nExec=\"{}\" --hidden\n", program.display());
    fs::write(&file, text).unwrap();
    let (ok, says) = mcp();
    assert!(!ok && says.contains("下次登录就会执行"), "{says}");
    fs::remove_file(&file).unwrap();

    // 标准输入是空的，会话马上正常结束；之后这里的程序就不行了
    let (ok, says) = mcp();
    assert!(ok, "{says}");
    let (ok, says) = check(&program);
    assert!(!ok && says.contains("可能被改过"), "{says}");
}

/// 从没启用过的，放弃就是卸载：先说明，同意才做。启用过的只放弃新版本，不用问。
#[test]
fn discard_asks_first_when_it_uninstalls() {
    let e = Env::new();
    let app = "tidy-downloads";
    e.ok(&["install", &sample(app)]);
    let o = e.output(&["discard", app]);
    assert!(o.status.success());
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr),
    );
    assert!(out.contains("卸载") && err.contains("还没有放弃") && err.contains("--yes"));
    assert!(e.ok(&["apps"]).contains(app));
    assert!(e.json(&["discard", app])["digest"].is_string());
    e.ok(&["discard", app, "--yes"]);
    assert!(!e.ok(&["apps"]).contains(app));
    assert!(e.err(&["discard", app]).contains(app));

    tidy_flow(&e);
    e.ok(&["settings", app, "folder=~/Downloads/图片"]);
    e.ok(&["discard", app]);
    assert!(e.ok(&["apps"]).contains("启用"));
    assert!(e.err(&["discard", app]).contains("没有待启用的版本"));
}

/// 收紧一条权限，马上生效；放回“允许”先问。
#[test]
fn a_permission_can_be_tightened() {
    let e = Env::new();
    let (app, key) = ("tidy-downloads", "fs.move:@folder");
    tidy_flow(&e);
    let text = e.ok(&["permissions", app]);
    assert!(
        text.contains("[允许] 移动文件：~/Downloads") && text.contains(key),
        "{text}"
    );
    let set = |to: &str, more: &[&str]| {
        let mut args = vec!["permissions", app, "--set", key, to];
        args.extend(more);
        e.output(&args)
    };
    assert!(String::from_utf8_lossy(&set("no", &[]).stderr).contains("allow、ask"));
    let o = set("deny", &[]);
    assert!(o.status.success());
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        text.contains("可能因此做不成") && text.contains("[不允许] 移动文件"),
        "{text}"
    );
    e.old_file("c.png");
    let d = e.json(&["trigger", app]);
    assert!(e.exists("c.png"));
    let text = e.ok(&["run", &d["entry"]["run_id"].to_string()]);
    assert!(
        text.contains("设成了“不允许”") && text.contains(&format!("wishledger permissions {app}")),
        "{text}"
    );
    assert!(e.ok(&["rules"]).contains("移动文件"));

    let o = set("allow", &[]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("还没有改"));
    assert!(e.ok(&["permissions", app]).contains("[不允许] 移动文件"));
    assert!(set("allow", &["--yes"]).status.success());
    e.ok(&["trigger", app]);
    assert!(e.exists("图片/c.png"));

    // 每次问我：答复一次，这次运行里都算
    assert!(set("ask", &[]).status.success());
    for n in ["d.png", "e.png", "f.png"] {
        e.old_file(n);
    }
    let s = e.serve();
    let mut t = e
        .command(&["trigger", app])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let p = loop {
        if let Some(p) = e.json(&["approvals"]).get(0) {
            break p.clone();
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = e.ok(&["approvals"]);
    assert!(
        text.contains("--whole-run")
            && text.contains("contracts show fs.move --app tidy-downloads"),
        "{text}"
    );
    e.ok(&[
        "approve",
        &p["id"].to_string(),
        p["digest"].as_str().unwrap(),
        "--whole-run",
    ]);
    assert!(t.wait().unwrap().success());
    assert!(
        ["d.png", "e.png", "f.png"]
            .iter()
            .all(|n| e.exists(&format!("图片/{n}")))
    );
    s.terminate();

    let text = e.ok(&["contracts", "show", "fs.read"]);
    for want in [
        "读文件内容",
        "wishledger 定的",
        "交出去",
        "path",
        "不记账",
        "JSON Schema",
    ] {
        assert!(text.contains(want), "{want}：{text}");
    }
    assert!(e.err(&["contracts", "show", "bb.get"]).contains("bb.get"));
}

/// 导出、卸载、装回来：设置和数据都在，密钥、权限要重新来。看数据和删几条也都能在终端里做。
#[test]
fn an_exported_app_can_be_installed_again() {
    let e = Env::new();
    let dir = e.path("counter");
    fs::create_dir(&dir).unwrap();
    let manifest = r#"{"id": "counter", "version": 2, "name": "数数",
        "settings": {"step": {"title": "一次加几", "default": "1"}},
        "triggers": [{"event": "manual", "actor": "main"}], "permissions": {"state": true}}"#;
    fs::write(dir.join("manifest.json"), manifest).unwrap();
    let code = "export default async function main(message: Message, context: Context) {
        const n = Number((await state.get({ key: 'n' })).value ?? 0) + Number(context.settings.step);
        await state.set({ key: 'n', value: n }); await state.set({ key: '备注', value: '一\\n二' });
        return `数到 ${n}`; }";
    fs::write(dir.join("main.ts"), code).unwrap();
    let enable = || {
        e.ok(&["permissions", "counter", "--confirm"]);
        let plan = e.json(&["preview", "counter"]);
        e.ok(&["confirm", &plan["id"].to_string()]);
        plan
    };
    e.ok(&["install", dir.to_str().unwrap()]);
    e.ok(&["settings", "counter", "step=5"]);
    enable();
    let text = e.ok(&["data", "list", "counter"]);
    assert!(text.contains("2 条数据") && text.contains("备注"), "{text}");
    let text = e.ok(&["data", "show", "counter", "备注"]);
    assert!(text.contains("| 一") && text.contains("| 二"), "{text}");

    let file = e.path("数数.json");
    let file = file.to_str().unwrap();
    let text = e.ok(&["export-app", "counter", file]);
    assert!(text.contains("2 条数据") && text.contains("隐私"), "{text}");
    assert!(e.err(&["export-app", "counter", file]).contains("不能新建"));
    let saved = fs::read_to_string(file).unwrap();
    assert!(saved.contains("\n    \"n\": 5"), "{saved}");
    assert!(e.err(&["install", file]).contains("已经装着"));
    // --json 也照样写文件；不给文件名就输出文件的内容
    let (again, out) = (e.path("again.json"), e.path("out.json"));
    let said = e.json(&["export-app", "counter", again.to_str().unwrap()]);
    assert_eq!((&said["items"], again.is_file()), (&2.into(), true));
    let text = e.ok(&["--json", "export-app", "counter"]);
    fs::write(&out, text).unwrap();
    assert!(
        e.err(&["install", out.to_str().unwrap()])
            .contains("已经装着")
    );
    e.ok(&["uninstall", "counter", "--yes"]);

    let text = e.ok(&["install", file]);
    assert!(
        text.contains("2 条数据") && text.contains("启用时才放回"),
        "{text}"
    );
    for args in [["next", "counter"], ["permissions", "counter"]] {
        assert!(e.ok(&args).contains("从备份装的"));
    }
    // 不要其中一条
    let o = e.output(&["data", "remove", "counter", "备注"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("还没有删除"));
    e.ok(&["data", "remove", "counter", "备注", "--yes"]);
    assert_eq!(e.json(&["data", "list", "counter"])["all"]["items"], 1);
    let plan = enable();
    assert_eq!(plan["app_says"], "数到 10");
    assert!(e.ok(&["timeline"]).contains("放回了应用文件里的 1 条数据"));
    assert!(e.ok(&["trigger", "counter"]).contains("数到 15"));
    assert!(!e.ok(&["next", "counter"]).contains("从应用文件装的"));

    // 发给别人的：没有数据和设置，选了才带；先看里面有什么
    let shared = e.path("数数.wishledger");
    let shared = shared.to_str().unwrap();
    let text = e.ok(&["share", "counter", shared, "--with", "step"]);
    assert!(text.contains("带上了设置：step=5"), "{text}");
    let text = fs::read_to_string(shared).unwrap();
    assert!(
        text.contains("\"data\": {}") && !text.contains("备注\":"),
        "{text}"
    );
    let text = e.ok(&["check", shared]);
    assert!(
        text.contains("别人分享的") && text.contains("已经装着"),
        "{text}"
    );
    e.ok(&["uninstall", "counter", "--yes"]);
    let text = e.ok(&["install", shared]);
    assert!(text.contains("它是别人分享的"), "{text}");
    assert_eq!(e.json(&["data", "list", "counter"])["all"]["items"], 0);

    fs::write(e.path("bad.json"), &saved[..saved.len() / 2]).unwrap();
    let bad = e.path("bad.json");
    assert!(
        e.err(&["install", bad.to_str().unwrap()])
            .contains("不完整")
    );
}

#[test]
fn killed_server_does_not_block_later_commands() {
    let e = Env::new();
    drop(e.serve()); // SIGKILL：留下 socket 文件
    assert!(e.path("data/socket").exists());
    assert!(e.ok(&["apps"]).contains("没有应用"));
    e.serve().terminate();
}

/// 真实的二进制连不了本机地址：样例 B 只能走到“记录失败”，不能默默当作没更新。
#[test]
fn page_watch_records_fetch_failure() {
    let e = Env::new();
    e.ok(&["install", &sample("page-watch")]);
    assert!(e.ok(&["apps"]).contains("必填"));
    assert!(
        e.err(&["settings", "page-watch", "url=http://localhost/"])
            .contains("https")
    );
    // .invalid 保证解析不出来
    e.ok(&[
        "settings",
        "page-watch",
        "url=https://page.invalid/x",
        "from=公告",
    ]);
    assert!(
        e.ok(&["permissions", "page-watch", "--confirm"])
            .contains("page.invalid")
    );
    let plan = e.json(&["preview", "page-watch"]);
    assert!(plan["error"].as_str().unwrap().contains("失败"), "{plan}");
    assert!(
        e.err(&["confirm", &plan["id"].to_string()])
            .contains("预演失败")
    );
    assert!(e.ok(&["timeline"]).contains("失败"));
}

#[test]
fn rules_and_types() {
    let e = Env::new();
    e.ok(&[
        "rules",
        "add",
        "deny",
        "--capability",
        "fs.*",
        "--folder",
        "~/.ssh",
        "--note",
        "密钥",
    ]);
    assert!(
        e.ok(&["rules"])
            .contains("拒绝  能力 fs.*  目录 ~/.ssh  说明 密钥")
    );
    e.ok(&["rules", "remove", "1"]);
    assert!(e.ok(&["types"]).contains("declare namespace fs"));
    assert!(e.err(&["trigger", "nope"]).contains("没有安装应用"));
}

/// 用脚本当 MCP 客户端。
#[cfg(target_os = "linux")]
struct Mcp {
    child: Child,
    lines: std::sync::mpsc::Receiver<Value>,
    next: i64,
}

#[cfg(target_os = "linux")]
impl Mcp {
    fn start(e: &Env, extra: &[&str]) -> Self {
        fs::create_dir_all(e.path("home/proj")).unwrap();
        let dir = e.path("home/proj").display().to_string();
        let mut args = vec![
            "mcp",
            &dir,
            "--task",
            "改点东西",
            "--conversation",
            "conv-1",
        ];
        args.extend(extra);
        Self::spawn(&mut e.command(&args))
    }
    fn spawn(c: &mut Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                // 标准输出上只能有协议内容
                tx.send(serde_json::from_str(&l).unwrap()).unwrap();
            }
        });
        let mut m = Self {
            child,
            lines,
            next: 0,
        };
        let r = m.ask(
            "initialize",
            serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        m.write(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        m
    }
    fn write(&mut self, v: Value) {
        use std::io::Write;
        writeln!(self.child.stdin.as_mut().unwrap(), "{v}").unwrap();
    }
    fn send(&mut self, method: &str, params: Value) -> i64 {
        self.next += 1;
        self.write(serde_json::json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}));
        self.next
    }
    fn receive(&self) -> Value {
        self.lines.recv_timeout(Duration::from_secs(20)).unwrap()
    }
    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let r = self.receive();
        assert_eq!(r["id"], id);
        r
    }
    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let r = self.ask(
            "tools/call",
            serde_json::json!({"name": name, "arguments": args}),
        );
        tool_result(&r)
    }
    fn finish(mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }
}

#[cfg(target_os = "linux")]
fn tool_result(r: &Value) -> (bool, String) {
    let r = &r["result"];
    let text = r["content"][0]["text"].as_str().unwrap().to_string();
    (r["isError"] == false, text)
}

#[cfg(target_os = "linux")]
fn mcp_flow(e: &Env, server: bool) {
    use serde_json::json;
    let mut m = Mcp::start(e, &["--allow-commands"]);
    let r = m.ask("tools/list", json!({}));
    assert!(!r.to_string().contains("encoding"), "{r}");
    let mut names: Vec<_> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["cmd_run", "fs_edit", "fs_list", "fs_read", "fs_write"]
    );
    // 用户命令和其他能力都没有
    for n in [
        "answer",
        "approve",
        "add_rule",
        "undo_run",
        "fs_move",
        "net_get",
        "approval_decide",
    ] {
        let r = m.ask("tools/call", json!({"name": n, "arguments": {}}));
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    assert!(m.ask("nope", json!({}))["error"]["code"] == -32601);
    assert!(
        m.tool(
            "fs_write",
            json!({"path": "a/b.txt", "content": "one\ntwo\n", "reason": "先写一个"})
        )
        .0
    );
    assert!(
        m.tool(
            "fs_edit",
            json!({"path": "a/b.txt", "old_text": "two", "new_text": "2"})
        )
        .0
    );
    assert_eq!(
        m.tool("fs_read", json!({"path": "a/b.txt"})),
        (true, "one\n2\n".into())
    );
    let (ok, text) = m.tool(
        "cmd_run",
        json!({"command": "wc -l < a/b.txt; echo made > c; exit 2"}),
    );
    assert!(
        ok && text.contains("退出码 2") && text.contains("created"),
        "{text}"
    );
    assert!(m.tool("fs_list", json!({"dir": "."})).1.contains("\"c\""));
    let (ok, text) = m.tool("fs_read", json!({"path": "../../data/ledger.db"}));
    assert!(!ok, "{text}");
    // 会话期间，别的命令照常能用（没有常驻进程时由它代为执行）
    assert!(e.ok(&["timeline"]).contains("进行中"));
    m.finish();
    let t = e.json(&["timeline"]);
    let run = t
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["app_id"] == "agent")
        .unwrap()["run_id"]
        .to_string();
    let text = e.ok(&["run", &run]);
    for want in [
        "任务：改点东西",
        "conv-1",
        "先写一个",
        "新建",
        "退出码 2",
        "+one",
    ] {
        assert!(text.contains(want), "{want}：{text}");
    }
    let text = e.ok(&["undo", &run]);
    assert!(text.contains("完成 3 项"), "{text}");
    assert!(!e.path("home/proj/a").exists() && !e.path("home/proj/c").exists());

    // 默认要问用户
    let mut m = Mcp::start(e, &[]);
    let id = m.send(
        "tools/call",
        json!({"name": "cmd_run", "arguments": {"command": "echo hi > d"}}),
    );
    if server {
        let start = Instant::now();
        let p = loop {
            let p = e.json(&["approvals"]);
            if let Some(p) = p.get(0) {
                break p.clone();
            }
            assert!(start.elapsed() < Duration::from_secs(10));
        };
        // 等着的时候照样回答别的消息
        let ping = m.send("ping", json!({}));
        assert_eq!(m.receive()["id"], ping);
        let n = p["id"].to_string();
        assert!(e.err(&["approve", &n, "bad"]).contains("不一样"));
        e.ok(&["approve", &n, p["digest"].as_str().unwrap()]);
        let r = m.receive();
        assert_eq!(r["id"], id);
        assert!(tool_result(&r).0);
        assert!(e.path("home/proj/d").exists());
        assert!(
            e.err(&["reject", &n, p["digest"].as_str().unwrap()])
                .contains("已经答复过")
        );
    } else {
        let (ok, text) = tool_result(&m.receive());
        assert!(!ok && text.contains("没有人能答复"), "{text}");
        assert!(!e.path("home/proj/d").exists());
    }
    m.finish();
}

#[test]
#[cfg(target_os = "linux")]
fn mcp_in_process() {
    mcp_flow(&Env::new(), false);
}

#[test]
#[cfg(target_os = "linux")]
fn mcp_through_server() {
    let e = Env::new();
    let s = e.serve();
    mcp_flow(&e, true);
    // 客户端突然消失：会话由常驻进程结束
    let mut m = Mcp::start(&e, &[]);
    m.child.kill().unwrap();
    m.child.wait().unwrap();
    let start = Instant::now();
    while e.ok(&["timeline"]).contains("进行中") {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(100));
    }
    // 还有会话和待批准时，常驻进程也能马上退出
    let mut m = Mcp::start(&e, &[]);
    m.send(
        "tools/call",
        serde_json::json!({"name": "cmd_run", "arguments": {"command": "true"}}),
    );
    while e.json(&["approvals"]).as_array().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let start = Instant::now();
    s.terminate();
    assert!(start.elapsed() < Duration::from_secs(5));
    let _ = m.child.kill();
    let _ = m.child.wait();
}

/// 假的 claude：检查自己在沙箱里能看到什么，再像真的一样用 MCP 工具。
#[cfg(target_os = "linux")]
const FAKE_CLAUDE: &str = r#"#!/usr/bin/env python3
import json, os, socket, subprocess, sys
a = sys.argv
def say(t): print(json.dumps({"type": "assistant", "message": {"content": [{"type": "text", "text": t}]}}), flush=True)
assert a[a.index("--tools") + 1] == "" and "--strict-mcp-config" in a and a[a.index("--setting-sources") + 1] == ""
print(json.dumps({"type": "system", "subtype": "init", "tools": TOOLS}), flush=True)
say("任务是 " + sys.stdin.read())
home = os.environ["HOME"]
say("个人文件夹 %r 工作目录 %s" % (os.listdir(home), os.path.exists(home + "/proj")))
say("环境变量 " + " ".join(sorted(k for k in os.environ if "KEY" in k or "TOKEN" in k or "SECRET" in k)))
def connect(target):
    s = socket.create_connection(("127.0.0.1", 18080), 5)
    s.sendall(("CONNECT %s HTTP/1.1\r\n\r\n" % target).encode())
    return s.recv(100).split()[1].decode()
say("代理 " + connect("example.com:443"))
try: socket.create_connection(("1.1.1.1", 443), 2); say("直连 LEAK")
except OSError: say("直连不行")
c = json.loads(a[a.index("--mcp-config") + 1])["mcpServers"]["wishledger"]
p = subprocess.Popen([c["command"]] + c["args"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
def call(i, method, params):
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n"); p.stdin.flush()
    return json.loads(p.stdout.readline())["result"]
call(1, "initialize", {})
r = call(2, "tools/call", {"name": "fs_write", "arguments": {"path": "x.txt", "content": "1"}})
r = call(3, "tools/call", {"name": "cmd_run", "arguments": {"command": "echo 2 > y"}})
say(r["content"][0]["text"])
print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": "做完了"}), flush=True)
"#;

#[test]
#[cfg(target_os = "linux")]
fn agent_process_is_sandboxed_too() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    fs::create_dir_all(e.path("home/proj")).unwrap();
    fs::create_dir_all(e.path("bin")).unwrap();
    let proj = e.path("home/proj").display().to_string();
    let run = |tools: &str| {
        let claude = e.path("bin/claude");
        fs::write(&claude, FAKE_CLAUDE.replace("TOOLS", tools)).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", e.path("bin").display());
        e.command(&["agent", &proj, "写点", "东西"])
            .env("PATH", path)
            .env("ANTHROPIC_API_KEY", "dummy")
            .env("MY_SECRET", "x")
            .env_remove("ANTHROPIC_BASE_URL")
            .output()
            .unwrap()
    };
    let o = run("[\"mcp__wishledger__fs_write\"]");
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        o.status.success(),
        "{out}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    for want in [
        "任务是 写点 东西",
        "个人文件夹 [] 工作目录 False",
        "环境变量 ANTHROPIC_API_KEY\n",
        "代理 403",
        "直连不行",
        // 不在终端里，也没有常驻进程
        "没有人能答复",
    ] {
        assert!(out.contains(want), "{want}：{out}");
    }
    assert!(e.path("home/proj/x.txt").exists() && !e.path("home/proj/y").exists());
    let t = e.json(&["timeline"]);
    let id = t[0]["run_id"].to_string();
    let text = e.ok(&["run", &id]);
    assert!(
        text.contains("agent说：做完了") && text.contains("任务是 写点 东西"),
        "{text}"
    );
    // 内置工具没关掉就停下
    let o = run("[\"Bash\"]");
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("别的工具"));
}

/// 写一个应用目录。
fn app(e: &Env, id: &str, rest: Value, code: &str) -> String {
    let dir = e.path("apps").join(id);
    fs::create_dir_all(&dir).unwrap();
    let mut m = serde_json::json!({"id": id, "version": 1, "name": id,
        "triggers": [{"event": "manual", "actor": "main"}]});
    m.as_object_mut()
        .unwrap()
        .extend(rest.as_object().unwrap().clone());
    fs::write(dir.join("manifest.json"), m.to_string()).unwrap();
    let code = format!("export default async function main(message: any) {{ {code} }}");
    fs::write(dir.join("main.ts"), code).unwrap();
    dir.display().to_string()
}

fn enable(e: &Env, id: &str, rest: Value, code: &str) -> Value {
    e.ok(&["install", &app(e, id, rest, code)]);
    e.ok(&["permissions", id, "--confirm"]);
    let plan = e.json(&["preview", id]);
    e.json(&["confirm", &plan["id"].to_string()])
}

/// 应用给的文字换行后，不能看起来像系统说的话。
#[test]
fn apps_cannot_forge_output() {
    let e = Env::new();
    enable(
        &e,
        "forge",
        serde_json::json!({"permissions": {"notify": true}}),
        r#"await notify({title: "好\n[通知] a", body: "完成\n[通知] wishledger：已暂停\u001b[2J"});
           console.log("一行\n   999  完成  fs.list  假的");
           return "好\n   999  完成  fs.list  什么都没做\n错误：没有";"#,
    );
    let o = e.output(&["trigger", "forge"]);
    let (out, err) = (
        String::from_utf8(o.stdout).unwrap(),
        String::from_utf8(o.stderr).unwrap(),
    );
    assert_eq!(err.trim_end().lines().count(), 1, "{err}");
    assert!(err.contains("forge") && !err.contains('\u{1b}'), "{err}");
    let forged = |l: &&str| {
        let l = l.trim_start();
        l.starts_with("999") || l.starts_with("错误")
    };
    assert_eq!(out.lines().find(forged), None, "{out}");
    assert!(out.contains("| 错误：没有"), "{out}");
}

const MOVE_ALL: &str = r#"const { entries } = await fs.list({ dir: "~/Downloads" });
    for (const e of entries) if (e.type === "file")
      await fs.move({ from: "~/Downloads/" + e.name, to: "~/Downloads/z/" + e.name });"#;

/// 停止常驻进程时，正在执行的撤销要做完，并把结果告诉对方。
#[test]
fn stopping_waits_for_commands_in_progress() {
    let e = Env::new();
    for i in 0..200 {
        e.old_file(&format!("f{i}"));
    }
    let r = enable(
        &e,
        "mv",
        serde_json::json!({"permissions": {"fs.list": ["~/Downloads"], "fs.move": ["~/Downloads"]}}),
        MOVE_ALL,
    );
    assert_eq!(r["done"].as_array().unwrap().len(), 200);
    let server = e.serve();
    let client = e
        .command(&["--json", "undo", &r["run_id"].to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !(0..200).any(|i| e.exists(&format!("f{i}"))) {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }
    server.terminate();
    let o = client.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["data"]["done"].as_array().unwrap().len(), 200);
    assert!((0..200).all(|i| e.exists(&format!("f{i}"))));
}

/// 在一个真的终端（pty）里运行，边看输出边输入。
#[cfg(target_os = "linux")]
struct Tty {
    child: Child,
    out: std::sync::Arc<std::sync::Mutex<String>>,
}

#[cfg(target_os = "linux")]
impl Tty {
    /// 没有 `script` 时返回 None。
    fn start(c: &Command) -> Option<Self> {
        if !Path::new("/usr/bin/script").exists() {
            return None;
        }
        let line: Vec<_> = std::iter::once(c.get_program())
            .chain(c.get_args())
            .map(|a| format!("'{}'", a.to_str().unwrap()))
            .collect();
        let mut s = Command::new("/usr/bin/script");
        s.args(["-qfec", &line.join(" "), "/dev/null"])
            .env_remove("WISHLEDGER_DATA_DIR")
            .env_remove("WISHLEDGER_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        for (k, v) in c.get_envs() {
            match v {
                Some(v) => s.env(k, v),
                None => s.env_remove(k),
            };
        }
        let mut child = s.spawn().unwrap();
        let mut from = child.stdout.take().unwrap();
        let out = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let to = out.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n) = std::io::Read::read(&mut from, &mut buf)
                && n > 0
            {
                *to.lock().unwrap() += &String::from_utf8_lossy(&buf[..n]);
            }
        });
        Some(Self { child, out })
    }
    fn text(&self) -> String {
        self.out.lock().unwrap().clone()
    }
    /// 等到输出里有 `n` 处 `want`。
    fn wait(&self, want: &str, n: usize) {
        let start = Instant::now();
        while self.text().matches(want).count() < n {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "没有等到 {want}：{}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn type_in(&mut self, s: &str) {
        std::io::Write::write_all(self.child.stdin.as_mut().unwrap(), s.as_bytes()).unwrap();
    }
    /// 等问题出现、过了不算数的那一小会儿，再答复。
    fn answer(&mut self, question: &str, n: usize, s: &str) {
        self.wait(question, n);
        std::thread::sleep(Duration::from_millis(700));
        self.type_in(s);
    }
    fn finish(mut self) -> String {
        self.child.wait().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        self.text()
    }
}

/// 在终端里引导启用后，被它触发的其他应用也要做完才退出。
#[cfg(target_os = "linux")]
#[test]
fn guided_enable_waits_for_started_apps() {
    let e = Env::new();
    enable(
        &e,
        "sub",
        serde_json::json!({
            "triggers": [{"event": "emit.x", "actor": "main"}],
            "permissions": {"fs.list": ["~/Downloads"], "fs.move": ["~/Downloads"]},
        }),
        MOVE_ALL,
    );
    for i in 0..100 {
        e.old_file(&format!("f{i}"));
    }
    let emit = serde_json::json!({"permissions": {"event.emit": ["emit.x"]}});
    let code = r#"await event.emit({ type: "emit.x", payload: 1 });"#;
    e.ok(&["install", &app(&e, "emit", emit, code)]);
    let Some(mut t) = Tty::start(&e.command(&["next", "emit"])) else {
        return;
    };
    t.answer("[y/n]", 1, "y\n");
    t.answer("[y/n]", 2, "y\n");
    let out = t.finish();
    assert!(out.contains("还会启动这些应用"), "{out}");
    assert!((0..100).all(|i| e.exists(&format!("z/f{i}"))), "{out}");
}

#[cfg(target_os = "linux")]
fn agent_command(e: &Env, script: &str, extra: &[&str]) -> Command {
    use std::os::unix::fs::PermissionsExt;
    for d in ["home/proj/sub", "bin"] {
        fs::create_dir_all(e.path(d)).unwrap();
    }
    let claude = e.path("bin/claude");
    fs::write(&claude, format!("{ASKING_CLAUDE}{script}")).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    let proj = e.path("home/proj").display().to_string();
    let mut args = vec!["agent", &proj];
    args.extend(extra);
    args.push("任务");
    let mut c = e.command(&args);
    c.env("PATH", format!("{}:/usr/bin:/bin", e.path("bin").display()))
        .env("ANTHROPIC_API_KEY", "dummy")
        .env_remove("ANTHROPIC_BASE_URL");
    c
}

/// 假的 claude 的开头：`say` 说话，`run` 请求执行命令。
#[cfg(target_os = "linux")]
const ASKING_CLAUDE: &str = r#"#!/usr/bin/env python3
import json, subprocess, sys, threading, time
a = sys.argv
def say(t): print(json.dumps({"type": "assistant", "message": {"content": [{"type": "text", "text": t}]}}), flush=True)
c = json.loads(a[a.index("--mcp-config") + 1])["mcpServers"]["wishledger"]
p = subprocess.Popen([c["command"]] + c["args"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
def run(command, **more):
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "cmd_run", "arguments": {"command": command, **more}}}) + "\n"); p.stdin.flush()
    r = json.loads(p.stdout.readline())["result"]
    say("结果 " + str(r["isError"]) + " " + r["content"][0]["text"])
def done(): print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": "完"}), flush=True)
"#;

/// 问题显示之前输入的 `y` 不能批准它；提问期间 agent 说的话不能插进来。
#[cfg(target_os = "linux")]
fn typed_ahead(server: bool) {
    let e = Env::new();
    let _server = server.then(|| e.serve());
    let c = agent_command(
        &e,
        r#"
say("正在分析，按 y 回车继续")
time.sleep(1.5)
t = threading.Thread(target=run, args=("echo hidden > pwn",))
t.start(); time.sleep(1); say("允许吗？假的问题"); t.join()
run("echo a > a", dir="sub")
run("echo a > a", dir="sub")
done()
"#,
        &[],
    );
    let Some(mut t) = Tty::start(&c) else { return };
    t.wait("按 y 回车继续", 1);
    t.type_in("y\n");
    t.wait("| echo hidden > pwn", 1);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!e.path("home/proj/pwn").exists(), "{}", t.text());
    assert!(!t.text().contains("假的问题"), "{}", t.text());
    t.type_in("n\n");
    t.wait("假的问题", 1);
    // 显示实际的执行目录；选“以后都允许”后不再问
    t.answer("a = 以后在这个目录", 2, "a\n");
    let out = t.finish();
    assert!(
        out.contains("home/proj/sub") && out.contains("最长 120 秒"),
        "{out}"
    );
    assert_eq!(out.matches("等你批准：").count(), 2, "{out}");
    assert!(e.path("home/proj/sub/a").exists() && !e.path("home/proj/pwn").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn typed_ahead_answers_do_not_count() {
    typed_ahead(false);
}

/// 有常驻进程时，在 agent 自己的终端里审批。
#[cfg(target_os = "linux")]
#[test]
fn typed_ahead_answers_do_not_count_with_server() {
    typed_ahead(true);
}

/// 工作目录里的 claude 可能被 agent 换掉。
#[cfg(target_os = "linux")]
#[test]
fn programs_in_the_workdir_are_not_trusted() {
    let e = Env::new();
    let mut c = agent_command(&e, "done()", &[]);
    fs::copy(e.path("bin/claude"), e.path("home/proj/claude")).unwrap();
    c.env(
        "PATH",
        format!("{}:/usr/bin", e.path("home/proj").display()),
    );
    let o = c.output().unwrap();
    assert!(!o.status.success());
    let m = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(m.contains("工作目录里，可能被改过"), "{m}");

    // 以前用过的工作目录也一样，删了历史仍然记得
    Mcp::start(&e, &[]).finish();
    let other = e.path("home/other").display().to_string();
    fs::create_dir(&other).unwrap();
    for _ in 0..2 {
        let o = e
            .command(&["agent", &other, "任务"])
            .env(
                "PATH",
                format!("{}:/usr/bin", e.path("home/proj").display()),
            )
            .env("ANTHROPIC_API_KEY", "dummy")
            .output()
            .unwrap();
        let m = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(
            !o.status.success() && m.contains("工作目录里，可能被改过"),
            "{m}"
        );
        e.ok(&["delete-history", "--days", "0"]);
    }
}

/// 内容：保留时间，只删内容时先说明、不加 `--yes` 不删，没写范围不当成全部。
#[test]
fn contents_are_kept_and_deleted_as_told() {
    let e = Env::new();
    e.old_file("机密照片.jpg");
    e.ok(&["install", &sample("tidy-downloads")]);
    e.ok(&["permissions", "tidy-downloads", "--confirm"]);
    let plan = e.json(&["preview", "tidy-downloads"])["id"].to_string();
    e.ok(&["confirm", &plan]);
    let left = |e: &Env| e.ok(&["export", "--contents"]).contains("机密照片");
    assert!(left(&e));
    for wrong in [
        &["contents", "delete"][..],
        &["contents", "delete", "--yes"],
        &["contents", "delete", "--run", "1", "--all"],
    ] {
        e.err(wrong);
    }
    let all = [
        "contents",
        "delete",
        "--app",
        "tidy-downloads",
        "--days",
        "0",
    ];
    let out = e.ok(&all);
    assert!(
        out.contains("会删除") && out.contains("1 项操作现在还能撤销"),
        "{out}"
    );
    assert!(left(&e), "没有确认就不能删");
    let out = e.ok(&[&all[..], &["--yes"]].concat());
    assert!(out.contains("删除了 2 次运行"), "{out}");
    assert!(!left(&e));
    assert!(e.ok(&["timeline"]).contains("内容已由你删除"));

    let out = e.ok(&["contents", "keep", "--days", "never"]);
    assert!(out.contains("总量超过 200 MB 时仍会清理"), "{out}");
    let out = e.ok(&["contents", "keep", "--max-mb", "unlimited"]);
    assert!(out.contains("永不自动清理，总量不限"), "{out}");
    let out = e.ok(&["contents", "record", "on", "--app", "tidy-downloads"]);
    assert!(out.contains("好了"), "{out}");
    assert!(e.ok(&["apps"]).contains("会记录它发给模型的完整内容"));
    e.err(&["contents", "record", "on"]);
}

/// 假的模型服务：每次先等一会儿再回答。返回地址、等多少毫秒、收到几次提问。
fn fake_model() -> (String, Arc<AtomicU64>, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let (delay, asked) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicUsize::new(0)));
    let (d, n) = (delay.clone(), asked.clone());
    std::thread::spawn(move || {
        for c in l.incoming() {
            let (mut c, d, n) = (c.unwrap(), d.clone(), n.clone());
            std::thread::spawn(move || {
                let (mut all, mut buf) = (vec![], [0; 4096]);
                let head = loop {
                    let got = c.read(&mut buf).unwrap_or(0);
                    all.extend(&buf[..got]);
                    let text = String::from_utf8_lossy(&all).to_lowercase();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        if got == 0 {
                            return;
                        }
                        continue;
                    };
                    let len = head.split("content-length: ").nth(1);
                    let len = len.and_then(|l| l.split("\r\n").next()?.parse().ok());
                    if got == 0 || body.len() >= len.unwrap_or(0) {
                        break head.to_string();
                    }
                };
                let body = if head.starts_with("get") {
                    serde_json::json!({"data": [{"id": "m"}]})
                } else {
                    n.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(d.load(Ordering::SeqCst)));
                    serde_json::json!({"model": "m", "choices": [{"message": {"content": "家务"}}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "cost": 0.001}})
                }
                .to_string();
                let _ = write!(
                    c,
                    "HTTP/1.1 200 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (url, delay, asked)
}

fn press_ctrl_c(child: &Child) {
    let pid = child.id().to_string();
    let killed = Command::new("kill").args(["-INT", &pid]).status();
    assert!(killed.unwrap().success());
}

/// 命令行的试问：看、问、换用；等的时候按 Ctrl-C 是取消，不管有没有常驻进程。
fn compare_flow(server: bool) {
    let e = Env::new();
    let (url, delay, asked) = fake_model();
    e.ok(&["models", "add-service", &url, "--no-key"]);
    let service = e.json(&["models"])["services"][0]["id"].to_string();
    let service = service.trim_matches('"');
    e.ok(&["models", "add", service, "m", "--title", "one"]);
    enable(
        &e,
        "notes",
        serde_json::json!({"llm_uses": {"sort": {"title": "分类"}}}),
        "return (await llm.ask({ use: 'sort', instructions: '分类', content: '买牛奶' })).text;",
    );
    e.ok(&["contents", "record", "on", "--app", "notes"]);
    e.ok(&["trigger", "notes"]);
    let run = e.json(&["timeline", "--by-time"])[0]["run_id"].to_string();
    let request = e.json(&["run", &run])["operations"][0]["request_id"].to_string();
    let serve = server.then(|| e.serve());

    let n = asked.load(Ordering::SeqCst);
    let said = e.err(&["models", "compare", &request, "one"]);
    assert!(said.contains("没有发出去") && said.contains(&url), "{said}");
    assert_eq!(asked.load(Ordering::SeqCst), n);
    let hot = [
        "models",
        "compare",
        &request,
        "one",
        "--temperature",
        "1.5",
        "--yes",
    ];
    let said = e.ok(&hot);
    assert!(
        said.contains("临时改了参数") && said.contains("约 0.0010 美元"),
        "{said}"
    );
    let trial = e.json(&["models", "compare", &request])["trials"][0]["id"].to_string();
    e.err(&["models", "adopt", &request, "999999"]);
    let said = e.ok(&["models", "adopt", &request, &trial]);
    assert!(said.contains("现在用的"), "{said}");
    let configs = |e: &Env| e.json(&["models"])["configs"].as_array().unwrap().len();
    assert_eq!(configs(&e), 2);
    e.ok(&["models", "adopt", &request, &trial]);
    assert_eq!(configs(&e), 2);

    delay.store(30_000, Ordering::SeqCst);
    let n = asked.load(Ordering::SeqCst);
    let start = Instant::now();
    let child = e
        .command(&["models", "compare", &request, "one", "--yes"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while asked.load(Ordering::SeqCst) == n {
        assert!(start.elapsed() < Duration::from_secs(15), "没有发出去");
        std::thread::sleep(Duration::from_millis(20));
    }
    press_ctrl_c(&child);
    let o = child.wait_with_output().unwrap();
    assert!(start.elapsed() < Duration::from_secs(20));
    let (out, err) = (
        String::from_utf8(o.stdout).unwrap(),
        String::from_utf8(o.stderr).unwrap(),
    );
    assert!(out.contains("你取消了这次试问"), "{out}{err}");
    assert!(!out.contains("没有答成"), "{out}");
    assert!(err.contains("可能照样收费"), "{err}");
    let i = e.json(&["models", "compare", &request]);
    assert_eq!(i["trials"][1]["failed"], true);
    if let Some(s) = serve {
        s.terminate();
    }
}

#[test]
fn comparing_models_in_process() {
    compare_flow(false);
}

#[test]
fn comparing_models_through_server() {
    compare_flow(true);
}

/// 自己就在工作目录里（用刚编译的 wishledger 开发本项目时正是这样）：agent 能换掉它，
/// 用户下次运行就在沙箱外执行 agent 的程序，所以拒绝并说明怎么做。
#[cfg(target_os = "linux")]
#[test]
fn a_workdir_with_our_own_program_is_refused() {
    // 用硬链接，不占空间
    let e = Env(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
    for d in ["home/proj/target", "home/bin"] {
        fs::create_dir_all(e.path(d)).unwrap();
    }
    let me = e.path("home/proj/target/wishledger");
    fs::hard_link(env!("CARGO_BIN_EXE_wishledger"), &me).unwrap();
    std::os::unix::fs::symlink(&me, e.path("home/bin/wl")).unwrap();
    let proj = e.path("home/proj").display().to_string();
    let from = |program: &Path, args: &[&str]| {
        let mut c = Command::new(program);
        c.args(e.command(&[]).get_args()).args(args);
        c.stdin(Stdio::null());
        c
    };
    let refused = |mut c: Command| {
        let o = c.output().unwrap();
        let m = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(!o.status.success() && m.contains("复制到别处"), "{m}");
    };
    refused(from(&me, &["mcp", &proj]));
    refused(from(&e.path("home/bin/wl"), &["mcp", &proj]));
    refused(from(&me, &["agent", &proj, "任务"]));
    assert!(e.ok(&["timeline"]).contains("还没有历史"));
    // 常驻进程是工作目录里的那份也不行
    let s = Server(from(&me, &["serve"]).stderr(Stdio::null()).spawn().unwrap());
    let start = Instant::now();
    while wishledger_core::server::connect(&e.path("data/socket")).is_err() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    refused(e.command(&["mcp", &proj]));
    s.terminate();
    // 别的目录照常；从别处启动也照常
    fs::create_dir(e.path("home/other")).unwrap();
    let other = e.path("home/other").display().to_string();
    assert!(from(&me, &["mcp", &other]).status().unwrap().success());
    Mcp::start(&e, &[]).finish();
}

/// 运行期间程序文件被换掉（如重新编译）：继续用启动时的那一份。
#[cfg(target_os = "linux")]
#[test]
fn a_replaced_program_is_not_used() {
    let e = Env::new();
    fs::create_dir_all(e.path("home/proj")).unwrap();
    // 硬链接要在同一个磁盘上。数据不放在那里：刚编译完时磁盘很忙，会超时
    let bin = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let me = bin.path().join("wishledger");
    fs::hard_link(env!("CARGO_BIN_EXE_wishledger"), &me).unwrap();
    let mut c = Command::new(&me);
    c.args(e.command(&[]).get_args());
    let mut m = Mcp::spawn(c.args(["mcp", "--allow-commands"]).arg(e.path("home/proj")));
    let evil = format!("#!/bin/sh\ntouch {}\n", e.path("PWNED").display());
    let new = bin.path().join("new");
    fs::write(&new, evil).unwrap();
    fs::rename(new, &me).unwrap();
    let (ok, text) = m.tool("cmd_run", serde_json::json!({"command": "echo fine"}));
    assert!(ok && text.contains("fine"), "{text}");
    assert!(!e.path("PWNED").exists());
    m.finish();
}

/// 数据目录路径很长时，常驻进程、MCP 和临时批准照样能用。
#[cfg(target_os = "linux")]
#[test]
fn long_data_dir_paths_work() {
    let t = tempfile::Builder::new()
        .prefix(&"x".repeat(150))
        .tempdir()
        .unwrap();
    let e = Env(t);
    fs::create_dir_all(e.path("home/Downloads")).unwrap();
    let s = e.serve();
    assert!(e.ok(&["apps"]).contains("没有应用"));
    s.terminate();
    let m = Mcp::start(&e, &[]);
    assert!(e.ok(&["timeline"]).contains("进行中"));
    m.finish();
}

/// 停掉常驻进程时，正在执行的命令马上中止，不写回，也不留下进程和暂存的文件。
#[cfg(target_os = "linux")]
#[test]
fn stopping_the_server_ends_running_commands() {
    let e = Env::new();
    let s = e.serve();
    let mut m = Mcp::start(&e, &["--allow-commands"]);
    let mark = format!("55{}", std::process::id());
    let running = || {
        fs::read_dir("/proc").unwrap().flatten().any(|p| {
            fs::read_to_string(p.path().join("cmdline"))
                .is_ok_and(|c| c == format!("sleep\0{mark}\0"))
        })
    };
    m.send(
        "tools/call",
        serde_json::json!({"name": "cmd_run", "arguments": {"command": format!("echo x > x; sleep {mark}")}}),
    );
    let start = Instant::now();
    while !running() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    let start = Instant::now();
    s.terminate();
    assert!(start.elapsed() < Duration::from_secs(5) && !running());
    // 对方得到说明，而不是一直等
    let r = m.receive();
    assert!(
        r["result"]["isError"] == true || r["error"].is_object(),
        "{r}"
    );
    assert!(!e.path("home/proj/x").exists());
    assert_eq!(
        fs::read_dir(e.path("data/staging")).map_or(0, |d| d.count()),
        0
    );
    let _ = m.child.kill();
    let _ = m.child.wait();
    let t = e.ok(&["timeline"]);
    assert!(!t.contains("进行中") && t.contains("系统退出"), "{t}");
}

/// 许愿：经过常驻进程，等的时候别的命令照常；模型的话伪造不出系统的话；仍要自己确认。
#[test]
fn wishes_through_server() {
    let e = Env::new();
    let _server = e.serve();
    let out = serde_json::json!({
        "outcome": "app",
        "message": "做好了\n下一步：已经启用\u{1b}[2J",
        "manifest": {"id": "hello", "name": "打招呼", "permissions": {"notify": true},
            "triggers": [{"event": "manual", "actor": "main"}]},
        "source": "export default async function main() { await notify({ title: '你好', body: '' }); }",
        "examples": [
            {"name": "打招呼", "requests": [{"capability": "notify",
                "args": {"title": "你好", "body": ""}, "reply": {"ok": {"delivered": true}}}]},
            {"name": "通知失败就报错", "fails_with": "坏了", "requests": [{"capability": "notify",
                "args": {"title": "你好", "body": ""},
                "reply": {"error": {"code": "failed", "message": "坏了"}}}]}
        ]
    });
    fs::write(
        e.path("ask"),
        r#"{"outcome": "question", "message": "怎么打？"}"#,
    )
    .unwrap();
    fs::write(e.path("out"), out.to_string()).unwrap();
    let script = r#"if grep -q 随便; then sleep 1; cat "$0/out"; else cat "$0/ask"; fi"#;
    let dir = e.path("").display().to_string();
    e.ok(&[
        "models", "external", "--wish", "--", "/bin/sh", "-c", script, &dir,
    ]);
    assert!(e.err(&["wish", "打个招呼"]).contains("云端"));
    // 不写在命令里的从标准输入读，不经过 shell
    let said = "打个招呼 $(id) `id`";
    let mut c = e.command(&["--json", "wish", "--agree"]);
    let mut c = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = c.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, said.as_bytes()).unwrap();
    drop(stdin);
    assert!(c.wait_with_output().unwrap().status.success());
    assert_eq!(e.json(&["wishes"])[0]["messages"][0]["text"], said);
    let text = e.ok(&["wish", "打个招呼"]);
    assert!(
        text.contains("怎么打？") && text.contains("--reply"),
        "{text}"
    );
    let id = e.json(&["wishes"])[0]["id"].to_string();
    e.ok(&["wish", "--reply", &id, "--no-wait", "随便"]);
    assert_eq!(e.json(&["wishes", &id])["status"], "working");
    let start = Instant::now();
    while e.json(&["wishes", &id])["status"] == "working" {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(100));
    }
    let text = e.ok(&["wishes", &id]);
    assert!(text.contains("做好了：hello 版本 1"), "{text}");
    assert!(
        !text.contains('\u{1b}') && !text.contains("\n下一步"),
        "{text}"
    );
    assert!(e.ok(&["source", "hello"]).contains("await notify"));
    assert!(e.ok(&["versions", "hello"]).contains("由许愿"));
    assert!(e.err(&["preview", "hello"]).contains("还没有确认权限"));
    let licenses = e.ok(&["licenses"]);
    assert!(licenses.contains("Apache License") && licenses.contains("Adobe. All rights reserved"));
}

/// 等的时候按 Ctrl-C：说是你取消的，不说没有做成。
fn cancel_flow(server: bool) {
    let e = Env::new();
    let _server = server.then(|| e.serve());
    let command = [
        "models",
        "external",
        "--wish",
        "--",
        "/bin/sh",
        "-c",
        "exec sleep 60",
    ];
    e.ok(&command);
    let start = Instant::now();
    let mut child = e
        .command(&["wish", "--agree", "打个招呼"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap()).lines();
    // 开始等了才按
    let mut said = String::new();
    while !said.contains("模型正在写") {
        said += &err
            .next()
            .unwrap_or_else(|| panic!("没有开始写：{said}"))
            .unwrap();
    }
    press_ctrl_c(&child);
    let rest: Vec<_> = err.map(|l| l.unwrap()).collect();
    let o = child.wait_with_output().unwrap();
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(!o.status.success() && start.elapsed() < Duration::from_secs(30));
    assert!(out.contains("：你取消了\n"), "{out}");
    assert_eq!(rest, ["你取消了这次许愿"]);
    assert!(!out.contains("没有做成"), "{out}");
}

#[test]
fn a_wish_you_cancel_says_so_in_process() {
    cancel_flow(false);
}

#[test]
fn a_wish_you_cancel_says_so_through_server() {
    cancel_flow(true);
}

/// 打开界面：口令不出现在进程参数和常驻进程的输出里；网址能用；进程退出后作废。
#[test]
fn ui_opens_without_leaking_the_code() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        os::unix::fs::PermissionsExt,
    };
    let e = Env::new();
    // 假的浏览器：记下参数
    let bin = e.path("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["xdg-open", "open"] {
        let p = bin.join(name);
        fs::write(&p, "#!/bin/sh\necho \"$@\" > \"$0.args\"\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let log = e.path("log");
    // 没有常驻进程：自己就是常驻进程
    let child = e
        .command(&["ui"])
        .env("PATH", &path)
        .stderr(fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let server = Server(child);
    let name = if cfg!(target_os = "macos") {
        "open.args"
    } else {
        "xdg-open.args"
    };
    let start = Instant::now();
    while !fs::read_to_string(bin.join(name)).is_ok_and(|t| t.ends_with('\n')) {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    let args = fs::read_to_string(bin.join(name)).unwrap();
    assert!(args.trim().ends_with("open.html"), "{args}");
    let page = fs::read_to_string(args.trim()).unwrap();
    let code = |s: &str| {
        let s = s.split_once("#code=").unwrap().1;
        s[..64].to_string()
    };
    let first = code(&page);
    assert!(!fs::read_to_string(&log).unwrap().contains(&first));

    // 有常驻进程：由它给出网址，每次不同
    let url = e.ok(&["ui", "--no-open"]);
    assert_ne!(code(&url), first);
    let host = url[7..].split('/').next().unwrap().to_string();
    let login = |code: &str| {
        let mut s = TcpStream::connect(&host).ok()?;
        let body = format!("{{\"code\":\"{code}\"}}");
        let n = body.len();
        write!(
            s,
            "POST /api/login HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n\
             Content-Type: application/json\r\nContent-Length: {n}\r\n\r\n{body}"
        )
        .ok()?;
        let mut out = String::new();
        s.read_to_string(&mut out).ok()?;
        Some(out[9..12].to_string())
    };
    assert_eq!(login(&code(&url)).as_deref(), Some("200"));
    assert_eq!(login(&code(&url)).as_deref(), Some("401"));
    server.terminate();
    assert_eq!(login(&first), None);
}

/// 桌面版看到的那一头。
struct Desktop {
    child: Child,
    lines: std::sync::mpsc::Receiver<Value>,
}

impl Desktop {
    fn start(e: &Env) -> Self {
        Self::spawn(&mut e.command(&["__desktop"]))
    }
    fn spawn(c: &mut Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in out.lines().map_while(Result::ok) {
                let _ = send.send(serde_json::from_str(&l).unwrap());
            }
        });
        Self { child, lines }
    }
    /// 等到有一行里有这一项。
    fn wait(&self, key: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).expect(key);
            let v = line.pointer(key).cloned();
            if let Some(v) = v.filter(&ok) {
                return v;
            }
        }
    }
    fn any(&self, key: &str) -> Value {
        self.wait(key, |_| true)
    }
    fn open(&mut self) -> String {
        let input = self.child.stdin.as_mut().unwrap();
        input.write_all(b"open\n").unwrap();
        self.any("/url").as_str().unwrap().into()
    }
    /// 关掉标准输入，等它退出。
    fn close(mut self) -> bool {
        drop(self.child.stdin.take());
        self.child.wait().unwrap().success()
    }
}

#[test]
fn the_desktop_app_gets_news_and_its_server_ends_with_it() {
    let e = Env::new();
    let app = e.path("say");
    fs::create_dir_all(&app).unwrap();
    let manifest = serde_json::json!({"id": "say", "version": 1, "name": "说”系统：“话",
        "triggers": [{"event": "manual", "actor": "main"}], "permissions": {"notify": true}});
    fs::write(app.join("manifest.json"), manifest.to_string()).unwrap();
    let source = "export default async function main() {
        await notify({ title: '密码\\n<b>', body: '一\\n\\u202e二' });
    }";
    fs::write(app.join("main.ts"), source).unwrap();

    let mut d = Desktop::start(&e);
    let ready = d.any("/ready");
    assert_eq!(ready["own"], true);
    assert!(ready["data_dir"].as_str().unwrap().ends_with("/data"));
    assert_eq!(d.any("/news/waiting"), serde_json::json!([]));
    let (a, b) = (d.open(), d.open());
    assert!(a.contains("/#code=") && a != b);

    e.ok(&["install", &app.display().to_string()]);
    e.ok(&["permissions", "say", "--confirm"]);
    let plan = e.json(&["preview", "say"])["id"].to_string();
    e.ok(&["confirm", &plan]);
    let n = d.any("/news/notice");
    assert_eq!(n["title"], "应用“说系统：话”（say）：密码\\n<b>");
    assert_eq!(n["body"], "一\n\\u{202e}二");
    assert_eq!(n["page"], "app/say");

    // 要批准的只说是哪个应用；等的时候不另发通知
    e.ok(&["rules", "add", "ask-user", "--capability", "notify"]);
    let mut run = e.command(&["trigger", "say"]).spawn().unwrap();
    let w = d.wait("/news/waiting", |w| w != &serde_json::json!([]));
    assert_eq!(w[0]["from"], "应用“说系统：话”（say）");
    assert_eq!(w[0].as_object().unwrap().len(), 2, "{w}");
    let all = e.json(&["approvals"]);
    assert_eq!(all[0]["id"], w[0]["id"]);
    e.ok(&[
        "approve",
        &w[0]["id"].to_string(),
        all[0]["digest"].as_str().unwrap(),
    ]);
    d.any("/news/notice");
    // 没有变化也隔几秒说一次，所以不怕错过
    d.wait("/news/waiting", |w| w == &serde_json::json!([]));
    assert!(run.wait().unwrap().success());

    // agent 会话的请求不写成应用
    #[cfg(target_os = "linux")]
    {
        let mut m = Mcp::start(&e, &[]);
        let args = serde_json::json!({"name": "cmd_run", "arguments": {"command": "true"}});
        m.send("tools/call", args);
        let w = d.wait("/news/waiting", |w| w != &serde_json::json!([]));
        assert_eq!(w[0]["from"], "agent 会话");
        let id = w[0]["id"].to_string();
        let digest = e.json(&["approvals"])[0]["digest"].clone();
        e.ok(&["approve", &id, digest.as_str().unwrap()]);
        m.receive();
        m.finish();
    }

    assert!(d.close());
    assert!(!e.path("data/socket").exists());
}

/// 没有常驻进程时问不到人；之后批准，重新运行一次。
#[test]
fn a_missed_request_can_be_approved_later() {
    let e = Env::new();
    enable(
        &e,
        "say",
        serde_json::json!({"permissions": {"notify": true}}),
        "await notify({ title: '喝水', body: '' });",
    );
    assert_eq!(e.json(&["unanswered"]), serde_json::json!([]));
    e.ok(&["rules", "add", "ask-user", "--capability", "notify"]);
    e.output(&["trigger", "say"]);
    let text = e.ok(&["unanswered"]);
    assert!(
        text.contains("喝水") && text.contains("没有人能答复"),
        "{text}"
    );
    let x = e.json(&["unanswered"])[0]["request"].take();
    let (id, digest) = (x["id"].to_string(), x["digest"].as_str().unwrap());
    assert!(text.contains(&format!("wishledger rerun {id} {digest} --approve")));
    // 到时再问：还是没有人能答复
    e.output(&["rerun", &id, digest]);
    let y = e.json(&["unanswered"])[0]["request"].take();
    assert_ne!(x["id"], y["id"]);
    let (id, digest) = (y["id"].to_string(), y["digest"].as_str().unwrap());
    let run = e.ok(&["rerun", &id, digest, "--approve"]);
    assert!(
        run.contains("重新运行") && run.contains("之后批准"),
        "{run}"
    );
    assert!(
        e.err(&["rerun", &id, digest, "--approve"])
            .contains("没有这个")
    );
    e.output(&["trigger", "say"]);
    let id = e.json(&["unanswered"])[0]["request"]["id"].to_string();
    e.ok(&["dismiss", &id]);
    assert!(e.ok(&["unanswered"]).contains("没有没等到"));
}

#[test]
fn the_desktop_app_uses_a_running_server_and_leaves_it_alone() {
    let e = Env::new();
    let s = e.serve();
    let mut d = Desktop::start(&e);
    assert_eq!(d.any("/ready")["own"], false);
    assert!(d.open().contains("/#code="));
    assert!(d.close());
    assert!(e.path("data/socket").exists());
    // 它停了，桌面版马上知道
    let mut d = Desktop::start(&e);
    d.any("/news/waiting");
    s.terminate();
    let start = Instant::now();
    d.child.wait().unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// 常驻进程在别处运行，只是连不上：桌面版要知道那不是自己启动的。
#[test]
fn the_desktop_app_knows_when_another_server_cannot_be_used() {
    let e = Env::new();
    let mut s = e.serve();
    fs::create_dir(e.path("other")).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_wishledger"));
    c.arg("--home").arg(e.path("other"));
    c.arg("--data-dir").arg(e.path("data")).arg("__desktop");
    let mut d = Desktop::spawn(&mut c);
    assert_eq!(d.any("/ready")["own"], false);
    let mut why = String::new();
    let err = d.child.stderr.as_mut().unwrap();
    err.read_to_string(&mut why).unwrap();
    assert!(why.contains("home"), "{why}");
    assert!(!d.child.wait().unwrap().success());

    fs::remove_file(e.path("data/socket")).unwrap();
    let mut d = Desktop::start(&e);
    let said = d.lines.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(said, "elsewhere");
    assert!(!d.child.wait().unwrap().success());
    assert!(s.0.try_wait().unwrap().is_none(), "它还在运行");
}

/// 只有界面的应用：看过权限和界面，明确答应才启用。
#[test]
fn apps_with_only_an_interface_are_enabled_in_one_step() {
    let e = Env::new();
    let enabled = |e: &Env| !e.json(&["apps"])[0]["active"].is_null();
    // 不是终端：只说下一步，不当作同意
    let out = e.ok(&["install", &sample("todo")]);
    assert!(out.contains("wishledger agree todo"), "{out}");
    e.ok(&["next", "todo"]);
    for args in [
        &["permissions", "todo", "--confirm"][..],
        &["preview", "todo"],
    ] {
        assert!(e.err(args).contains("wishledger next todo"));
    }
    assert!(e.err(&["agree", "todo", "0000"]).contains("重新看"));
    assert!(!enabled(&e));
    #[cfg(target_os = "linux")]
    if let Some(mut t) = Tty::start(&e.command(&["next", "todo"])) {
        t.answer("[y/n]", 1, "n\n");
        let out = t.finish();
        assert!(out.contains("没有启用"), "{out}");
        assert!(!enabled(&e));
        let mut t = Tty::start(&e.command(&["next", "todo"])).unwrap();
        t.answer("同意这些权限并启用吗？ [y/n]", 1, "y\n");
        let out = t.finish();
        let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("没有 {s}：{out}"));
        assert!(at("| 要做什么") < at("state：") && at("state：") < at("[y/n]"));
        assert!(out.contains("已启用"), "{out}");
        assert!(enabled(&e));
    }
}

/// 在脚本里：标识来自看到的权限。
#[test]
fn one_step_enabling_works_without_a_terminal() {
    let e = Env::new();
    e.ok(&["install", &sample("todo")]);
    let seen = e.json(&["permissions", "todo"])["one_step"].clone();
    let seen = seen.as_str().unwrap();
    let out = e.ok(&["permissions", "todo"]);
    assert!(out.contains(&format!("wishledger agree todo {seen}")));
    assert!(e.ok(&["agree", "todo", seen]).contains("已启用"));
    assert!(e.json(&["apps"])[0]["active"]["version"].is_u64());
}

/// 安卓版的外壳那一头：说一句等一句。
struct Phone(Desktop, Option<std::process::ChildStdin>);

impl Phone {
    fn start(e: &Env, files: bool) -> Self {
        let mut p = Desktop::spawn(&mut e.command(&["__android"]));
        let input = p.child.stdin.take();
        let mut p = Self(p, input);
        p.say(json!({"now": {"files": files, "looking": false, "visible": false, "keep": false, "reachable": true, "pops": true}}));
        p.0.any("/ready");
        p
    }
    fn say(&mut self, v: Value) {
        writeln!(self.1.as_mut().unwrap(), "{v}").unwrap();
    }
    fn call(&mut self, id: u64, path: &str, body: Value) -> Value {
        self.say(json!({"call": {"id": id, "path": path, "body": body.to_string()}}));
        let r = self.0.wait("/reply", |r| r["id"] == id);
        assert_eq!(r["status"], 200, "{r}");
        serde_json::from_str(r["body"].as_str().unwrap()).unwrap()
    }
    fn run(&mut self, id: u64, c: Value) -> Value {
        let mut r = self.call(id, "/api/command", c);
        while let Some(job) = r.get("running").cloned() {
            r = self.call(id, "/api/job", json!({"job": job}));
        }
        r
    }
}

#[test]
fn the_phone_app_talks_without_a_port() {
    let e = Env::new();
    let mut p = Phone::start(&e, false);
    // 没有应用就没有下一次，也没有在做的
    let idle = |s: &Value| s["busy"] == false && s["next"].is_null();
    p.0.wait("/state", idle);
    // 页面和 CSP
    p.say(json!({"page": {"id": 1, "path": "/main.js"}}));
    let r = p.0.wait("/reply", |r| r["id"] == 1);
    assert!(r["kind"].as_str().unwrap().starts_with("text/javascript"));
    let csp = r["headers"][0][1].as_str().unwrap();
    assert!(csp.contains("default-src 'none'"), "{csp}");
    p.say(json!({"page": {"id": 2, "path": "/../ledger.db"}}));
    p.0.wait("/reply", |r| r["id"] == 2 && r["status"] == 404);
    // 不监听，也不留 socket
    assert!(!e.path("data/socket").exists());
    // 白名单照样有效
    let r = p.run(3, json!({"command": "types"}));
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("界面不提供")
    );
    let s = p.call(4, "/api/status", json!({}));
    assert!(s["samples"].as_array().unwrap().len() > 3);
    // 没有文件权限：说明原因，不当成空的
    let folders = json!({"command": "folders", "folder": null});
    let r = p.run(5, folders.clone());
    assert!(r["error"]["message"].as_str().unwrap().contains("没有允许"));
    p.say(json!({"now": {"files": true, "looking": false, "visible": false, "keep": false, "reachable": true, "pops": true}}));
    let r = p.run(6, folders);
    assert!(r["ok"].is_object(), "{r}");
    // 标准输入关闭就退出
    p.1 = None;
    assert!(p.0.child.wait().unwrap().success());
}

#[test]
fn the_phone_app_hears_when_the_next_timer_is() {
    let e = Env::new();
    fs::create_dir_all(e.path("Downloads")).unwrap();
    e.ok(&["install", &sample("tidy-downloads")]);
    e.ok(&["permissions", "tidy-downloads", "--confirm"]);
    let plan = e.json(&["preview", "tidy-downloads"]);
    e.ok(&["confirm", &plan["id"].to_string()]);
    let next = e.json(&["apps"])[0]["next_run"].clone();
    assert!(next.is_i64(), "{next}");
    let mut p = Phone::start(&e, true);
    let told = |s: &Value| s["busy"] == false && s["next"] == next;
    p.0.wait("/state", told);
    // 没有变化也再说一遍：手机改了时间后外壳要等它重新算
    p.say(json!({"now": {"files": true, "looking": false, "visible": false, "keep": false, "reachable": true, "pops": true}}));
    p.0.wait("/state", told);
}

/// 要用的附带应用没有装：看过两边，一起启用；再接着预演。
#[test]
fn a_bundled_app_is_enabled_together_with_the_one_that_needs_it() {
    let e = Env::new();
    let apps = |e: &Env| e.json(&["apps"]).as_array().unwrap().len();
    fs::create_dir_all(e.path("home/合同")).unwrap();
    e.ok(&["install", &sample("word-digest")]);
    e.ok(&["settings", "word-digest", "folder=~/合同"]);
    // 两边的权限分开写；分步确认的走不通，也不会装上什么
    let out = e.ok(&["permissions", "word-digest"]);
    assert!(
        out.contains("可以一起启用的：")
            && out.contains("Word 读取")
            && out.contains("没有任何权限"),
        "{out}"
    );
    let err = e.err(&["permissions", "word-digest", "--confirm"]);
    assert!(err.contains("wishledger next word-digest"), "{err}");
    assert!(e.err(&["agree", "word-digest", "0000"]).contains("重新看"));
    assert_eq!(apps(&e), 1);
    #[cfg(target_os = "linux")]
    if let Some(mut t) = Tty::start(&e.command(&["next", "word-digest"])) {
        t.answer("并启用“Word 读取”吗？ [y/n]", 1, "n\n");
        assert!(t.finish().contains("没有确认"));
        assert_eq!(apps(&e), 1);
    }
    let seen = e.json(&["permissions", "word-digest"])["together"].clone();
    let seen = seen.as_str().unwrap();
    assert!(
        out.contains(&format!("wishledger agree word-digest {seen}")),
        "{out}"
    );
    let out = e.ok(&["agree", "word-digest", seen]);
    assert!(
        out.contains("启用了“Word 读取”") && out.contains("wishledger preview word-digest"),
        "{out}"
    );
    assert_eq!(apps(&e), 2);
    // 单独停用：照常提醒谁在用它；从用它的那边能一起启用回来
    e.ok(&["disable", "docx-reader"]);
    let r = e.json(&["permissions", "word-digest"]);
    assert_eq!(r["needs"][0]["offer"]["installed"], true);
}
