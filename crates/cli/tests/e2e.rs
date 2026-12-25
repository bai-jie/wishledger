//! 真的运行二进制。数据目录和 home 都在临时目录里。

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant, SystemTime},
};

use serde_json::Value;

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
        let socket = self.path("data/socket");
        let start = Instant::now();
        while wishledger_core::server::connect(&socket).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "常驻进程没有启动"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Server(child)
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
    assert!(e.ok(&["apps"]).contains("启用，版本 1"));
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

/// 数据目录路径很长时，常驻进程照样能用。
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
}
