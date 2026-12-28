//! 常驻进程那一头：启动 `wishledger __desktop`，它连上常驻进程，没有就自己当。
//! 说话的格式见 `crates/cli/src/desktop.rs`。

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::core_dump;

/// 它说的一行。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Line {
    Ready { own: bool, data_dir: PathBuf },
    Url(String),
    Failed(String),
    News(News),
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
        while Instant::now() < until && matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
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

/// 自己停了之后要不要自动再启动：十分钟里最多三次，免得一直重来。
#[derive(Default)]
pub struct Restarts(VecDeque<Instant>);

impl Restarts {
    pub fn again(&mut self, now: Instant) -> bool {
        const WINDOW: Duration = Duration::from_secs(600);
        self.0.retain(|t| now.duration_since(*t) < WINDOW);
        if self.0.len() >= 3 {
            return false;
        }
        self.0.push_back(now);
        true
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
        let w = Waiting {
            id: 3,
            from: "a".into(),
        };
        assert_eq!(
            line(r#"{"news":{"waiting":[{"id":3,"from":"a"}]}}"#),
            Line::News(News::Waiting(vec![w]))
        );
        let n = r#"{"news":{"notice":{"app":"a","title":"t","body":"b","page":"app/a"}}}"#;
        assert!(matches!(line(n), Line::News(News::Notice(n)) if n.page == "app/a"));
    }

    fn run(script: &str) -> Vec<Said> {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("wishledger");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&program, mode).unwrap();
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

    #[test]
    fn gives_up_after_three_restarts() {
        let mut r = Restarts::default();
        let t = Instant::now();
        assert!((0..3).all(|_| r.again(t)) && !r.again(t + Duration::from_secs(500)));
        assert!(r.again(t + Duration::from_secs(601)));
    }
}
