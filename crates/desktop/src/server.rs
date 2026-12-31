//! 常驻进程那一头：启动 `wishledger __desktop`，它连上常驻进程，没有就自己当。
//! 说话的格式见 `crates/cli/src/desktop.rs`。

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::core_dump;

/// 它说的一行。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Line {
    /// 数据是旧格式的，正在升级，每到一步说一次；好了才会说 `Ready`
    Upgrading(Upgrading),
    Ready {
        own: bool,
        data_dir: PathBuf,
    },
    /// 数据目录正被别的进程用着，又连不上它
    Elsewhere,
    Url(String),
    /// 给不了网址，它自己还在运行
    Failed(String),
    News(News),
}

/// 见 `crates/core/src/migrate/told.rs`。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Upgrading {
    pub stage: Stage,
    /// 没有成功的原因
    #[serde(default)]
    pub why: String,
    pub again: bool,
    pub look: Look,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Backup,
    Convert,
    Check,
    Open,
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Look {
    /// 用户定了深色或浅色；没有就跟随系统
    pub dark: Option<bool>,
    /// 用户关掉了特效：没有光，不动
    pub plain: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum News {
    Waiting(Vec<Waiting>),
    Notice(Notice),
}

/// 一个待批准的请求。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Waiting {
    pub id: i64,
    pub from: String,
    /// 在别的自己的设备上等着的才有
    pub there: Option<There>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct There {
    pub device: String,
    pub name: String,
    pub does: Option<String>,
    pub yours: bool,
}

/// 名称、控制字符、长度都由核心处理过，但还不能当标记显示。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Notice {
    pub app: String,
    pub title: String,
    pub body: String,
    pub page: String,
}

pub enum Said {
    Line(Line),
    /// 断开了，和最后说的话
    Ended(String),
}

pub struct Server {
    child: Child,
    input: Option<ChildStdin>,
}

/// 出错信息最多留多少。
const MAX_ERROR: usize = 2000;

impl Server {
    /// `tell` 在别的线程里调用，最后一次一定是 `Ended`。
    pub fn start(
        program: &PathBuf,
        args: &[String],
        tell: impl Fn(Said) + Send + 'static,
    ) -> Result<Self, String> {
        // 它自己会再关掉；它启动的用户程序要用原来的上限
        let mut child = core_dump::as_user(&mut Command::new(program))
            .args(args)
            .arg("__desktop")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // 在终端里按 Ctrl-C 只关桌面版，它自己会跟着好好退出
            .process_group(0)
            .spawn()
            .map_err(|e| format!("启动不了 {}：{e}", program.display()))?;
        let out = child.stdout.take().expect("刚要的管道");
        let err = child.stderr.take().expect("刚要的管道");
        let errors = std::thread::spawn(move || last_words(err));
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(l) => tell(Said::Line(l)),
                    Err(e) => {
                        tell(Said::Ended(format!("看不懂它说的话，可能版本不同：{e}")));
                        return;
                    }
                }
            }
            tell(Said::Ended(errors.join().unwrap_or_default()));
        });
        Ok(Self {
            input: child.stdin.take(),
            child,
        })
    }

    /// 要一个新的网址。
    pub fn open(&mut self) {
        if let Some(i) = &mut self.input {
            // 写不进去时它已经没了，另有 `Ended`
            let _ = i.write_all(b"open\n");
        }
    }

    /// 让它退出，最多等这么久。没等到也会在做完手头的事后自己退出。
    pub fn end(mut self, wait: Duration) {
        drop(self.input.take());
        let until = Instant::now() + wait;
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= until {
                // 不等了，但要有人收尾，不然退出后一直占着进程号
                std::thread::spawn(move || self.child.wait());
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// 登录后自动运行这些程序安不安全：由 `wishledger` 核对，它知道 agent 用过哪些工作目录。
/// `args`：数据目录和 `~`。
pub fn may_autostart(wishledger: &Path, args: &[String], desktop: &Path) -> Result<(), String> {
    for p in [desktop, wishledger] {
        let out = core_dump::as_user(&mut Command::new(wishledger))
            .args(args)
            .args(["autostart", "--check"])
            .arg(p)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("启动不了 {}：{e}", wishledger.display()))?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            return Err(said.trim().chars().take(MAX_ERROR).collect());
        }
    }
    Ok(())
}

/// 照样显示在终端里，留下最后一段。
fn last_words(err: impl Read) -> String {
    let mut last = VecDeque::new();
    let mut err = BufReader::new(err);
    let mut line = vec![];
    while matches!(err.read_until(b'\n', &mut line), Ok(1..)) {
        let _ = std::io::stderr().write_all(&line);
        last.push_back(String::from_utf8_lossy(&line).into_owned());
        line.clear();
        while last.len() > 5 {
            last.pop_front();
        }
    }
    let all: String = last.into_iter().collect();
    all.trim().chars().take(MAX_ERROR).collect()
}

/// 常驻进程没有了，接下来怎么办。
#[derive(Debug, PartialEq)]
pub enum Next {
    /// 自动再启动一次
    Again,
    /// 等用户点；`tell`：用户不知道它停了，要通知
    Wait { tell: bool },
}

/// 自己停了之后要不要自动再启动：十分钟里最多三次，免得一直重来。
#[derive(Default)]
pub struct Restarts {
    times: VecDeque<Instant>,
    /// 正在进行的这次是自动启动的，还没有成功
    trying: bool,
}

impl Restarts {
    /// 启动成功了。
    pub fn ready(&mut self) {
        self.trying = false;
    }

    /// `ran`：停之前能用；`own`：是桌面版自己启动的。
    pub fn ended(&mut self, ran: bool, own: bool, now: Instant) -> Next {
        const WINDOW: Duration = Duration::from_secs(600);
        // 用户点了才启动的，一开始就不成，原因写在窗口里，不用再试
        let unexpected = ran || self.trying;
        self.times.retain(|t| now.duration_since(*t) < WINDOW);
        self.trying = unexpected && own && self.times.len() < 3;
        if self.trying {
            self.times.push_back(now);
            return Next::Again;
        }
        Next::Wait { tell: unexpected }
    }
}

/// 没有要到网址：它还在运行，过一会儿再要，三次都不成才算了。
#[derive(Default)]
pub struct Asks {
    failed: u32,
    again: Option<Instant>,
}

impl Asks {
    /// 没有要到。返回还会不会再要。
    pub fn failed(&mut self, now: Instant) -> bool {
        self.failed += 1;
        self.again = (self.failed < 3).then(|| now + Duration::from_secs(3));
        self.again.is_some()
    }
    pub fn waiting(&self) -> bool {
        self.again.is_some()
    }
    /// 到了再要的时候。
    pub fn due(&self, now: Instant) -> bool {
        self.again.is_some_and(|t| now >= t)
    }
    /// 刚又要了一次。
    pub fn asked(&mut self) {
        self.again = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> Line {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn understands_the_server() {
        assert_eq!(
            line(r#"{"ready":{"own":true,"data_dir":"/d"}}"#),
            Line::Ready {
                own: true,
                data_dir: "/d".into()
            }
        );
        assert_eq!(line(r#"{"url":"u"}"#), Line::Url("u".into()));
        assert_eq!(line(r#"{"failed":"x"}"#), Line::Failed("x".into()));
        assert_eq!(line(r#""elsewhere""#), Line::Elsewhere);
        let u = r#"{"upgrading":{"stage":"failed","why":"满了","again":true,"look":{"dark":null,"plain":false}}}"#;
        assert!(matches!(line(u), Line::Upgrading(u)
            if u.stage == Stage::Failed && u.why == "满了" && u.again && u.look == Look::default()));
        let w = Waiting {
            id: 3,
            from: "a".into(),
            there: None,
        };
        assert_eq!(
            line(r#"{"news":{"waiting":[{"id":3,"from":"a"}]}}"#),
            Line::News(News::Waiting(vec![w]))
        );
        let far = r#"{"news":{"waiting":[{"id":3,"from":"a","there":{"device":"k","name":"书房","does":null,"yours":true}}]}}"#;
        assert!(matches!(line(far), Line::News(News::Waiting(w)) if w[0].there.is_some()));
        let n = r#"{"news":{"notice":{"app":"a","title":"t","body":"b","page":"app/a"}}}"#;
        assert!(matches!(line(n), Line::News(News::Notice(n)) if n.page == "app/a"));
    }

    /// 假的 wishledger。
    fn script(dir: &std::path::Path, script: &str) -> PathBuf {
        let program = dir.join("wishledger");
        // 不自己写：写的时候别的测试正好启动程序，会带走打开着的文件，这里就执行不了
        let mut write = (Command::new("/bin/sh")
            .args(["-c", "cat > \"$0\""])
            .arg(&program))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
        let text = format!("#!/bin/sh\n{script}\n");
        (write.stdin.take().unwrap().write_all(text.as_bytes())).unwrap();
        assert!(write.wait().unwrap().success());
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&program, mode).unwrap();
        program
    }

    fn run(text: &str) -> Vec<Said> {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), text);
        let (send, said) = std::sync::mpsc::channel();
        let mut s = Server::start(&program, &["--home".into(), "/h".into()], move |x| {
            let _ = send.send(x);
        })
        .unwrap();
        s.open();
        s.end(Duration::from_secs(5));
        said.iter().collect()
    }

    #[test]
    fn asks_answers_and_ends_with_the_reason() {
        let said = run(r#"read x; echo "{\"url\":\"$1 $2 $3 $x\"}"; cat; echo 坏了 >&2"#);
        assert!(matches!(&said[0], Said::Line(Line::Url(u)) if u == "--home /h __desktop open"));
        assert!(matches!(&said[1], Said::Ended(e) if e == "坏了"));
        assert_eq!(said.len(), 2);
        let said = run("echo 乱说; cat");
        assert!(matches!(&said[..], [Said::Ended(e)] if e.contains("版本")));
    }

    /// 照 `asks` 要网址，直到要到或不再要。返回说过的话，和它是不是还在运行。
    fn ask(text: &str) -> (Vec<Line>, bool) {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), text);
        let (send, said) = std::sync::mpsc::channel();
        let mut s = Server::start(&program, &[], move |x| {
            let _ = send.send(x);
        })
        .unwrap();
        let (mut asks, mut now, mut lines) = (Asks::default(), Instant::now(), vec![]);
        loop {
            assert!(lines.len() < 10);
            s.open();
            asks.asked();
            let Ok(Said::Line(l)) = said.recv_timeout(Duration::from_secs(10)) else {
                panic!("它退出了");
            };
            let failed = matches!(l, Line::Failed(_));
            lines.push(l);
            if !failed || !asks.failed(now) {
                break;
            }
            assert!(asks.waiting() && !asks.due(now));
            now += Duration::from_secs(3);
            assert!(asks.due(now));
        }
        let alive = matches!(s.child.try_wait(), Ok(None));
        s.end(Duration::from_secs(5));
        (lines, alive)
    }

    #[test]
    fn asks_the_same_server_again_for_an_address() {
        let failed = || Line::Failed("忙".into());
        // 第三次才给；一直是同一个进程，次数才数得到三
        let busy = r#"n=0; while read x; do n=$((n+1))
            if [ $n -lt 3 ]; then echo '{"failed":"忙"}'; else echo "{\"url\":\"$n\"}"; fi; done"#;
        let (lines, alive) = ask(busy);
        assert_eq!(lines, [failed(), failed(), Line::Url("3".into())]);
        assert!(alive);
        // 一直不给：要三次就算了，也不停掉它
        let (lines, alive) = ask(r#"while read x; do echo '{"failed":"忙"}'; done"#);
        assert_eq!(lines, [failed(), failed(), failed()]);
        assert!(alive);
    }

    #[test]
    fn asks_wishledger_before_starting_at_login() {
        let dir = tempfile::tempdir().unwrap();
        // 桌面版在 agent 用过的目录里
        let text = r#"[ "$1 $2 $3 $4" = "--home /h autostart --check" ] || exit 2
            case $5 in /work/*) echo "$5 可能被改过" >&2; exit 1;; esac"#;
        let program = script(dir.path(), text);
        let ask = |p: &str| may_autostart(&program, &["--home".into(), "/h".into()], Path::new(p));
        assert_eq!(ask("/usr/bin/x"), Ok(()));
        assert_eq!(ask("/work/x").unwrap_err(), "/work/x 可能被改过");
    }

    #[test]
    fn leaves_no_zombies_when_not_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "cat; sleep 0.3");
        let s = Server::start(&program, &[], |_| ()).unwrap();
        let pid = s.child.id() as i32;
        // 僵尸也算在；不看 /proc，Mac 上没有。SAFETY: 信号 0 只问在不在
        let there = || unsafe { libc::kill(pid, 0) } == 0;
        s.end(Duration::ZERO);
        assert!(there());
        let until = Instant::now() + Duration::from_secs(10);
        while there() {
            assert!(Instant::now() < until, "还留着");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn gives_up_after_three_restarts() {
        let mut r = Restarts::default();
        let t = Instant::now();
        let later = |s| t + Duration::from_secs(s);
        // 能用一会儿再停，和还没能用就停，都算
        assert_eq!(r.ended(true, true, t), Next::Again);
        assert_eq!(r.ended(false, true, t), Next::Again);
        r.ready();
        assert_eq!(r.ended(true, true, t), Next::Again);
        assert_eq!(r.ended(false, true, later(500)), Next::Wait { tell: true });
        // 用户自己点的，不成就停在那里
        assert_eq!(r.ended(false, true, later(501)), Next::Wait { tell: false });
        r.ready();
        assert_eq!(r.ended(true, true, later(601)), Next::Again);
    }

    #[test]
    fn those_started_elsewhere_are_not_taken_over() {
        let mut r = Restarts::default();
        let t = Instant::now();
        assert_eq!(r.ended(true, false, t), Next::Wait { tell: true });
        assert_eq!(r.ended(false, true, t), Next::Wait { tell: false });
    }
}
