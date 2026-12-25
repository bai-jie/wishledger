//! 启动外部进程：输出有上限，超时杀掉整个进程组。

use std::{
    io::{Read, Write},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// 有上限的输出；超过的部分读掉不要。
#[derive(Default)]
pub struct Captured {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

impl Captured {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

pub fn capture(mut from: impl Read + Send + 'static, limit: usize) -> JoinHandle<Captured> {
    std::thread::spawn(move || {
        let mut out = Captured::default();
        let mut buf = [0; 16 * 1024];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = limit - out.bytes.len();
            out.bytes.extend_from_slice(&buf[..n.min(room)]);
            out.truncated |= n > room;
        }
        out
    })
}

fn kill_group(child: &mut Child) {
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// 没有结果的原因。
#[derive(Debug)]
pub struct Failure {
    pub reason: String,
    /// 命令已经启动：可能做了一部分，也可能已经花了钱
    pub started: bool,
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self {
            reason,
            started: false,
        }
    }
}

impl From<Failure> for String {
    fn from(f: Failure) -> Self {
        f.reason
    }
}

/// 把 `input` 交给标准输入，等它结束。`cancelled` 返回原因时提前结束。
pub fn run(
    command: &mut Command,
    input: String,
    timeout: Duration,
    limit: usize,
    cancelled: &dyn Fn() -> Option<String>,
) -> Result<(Option<i32>, String, String), Failure> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("启动不了 {:?}：{e}", command.get_program()))?;
    let mut stdin = child.stdin.take().expect("已设为管道");
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let out = capture(child.stdout.take().expect("已设为管道"), limit);
    let err = capture(child.stderr.take().expect("已设为管道"), 64 * 1024);
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        let stop = cancelled().or_else(|| {
            (start.elapsed() > timeout).then(|| format!("超过 {} 秒没有结果", timeout.as_secs()))
        });
        if let Some(reason) = stop {
            kill_group(&mut child);
            return Err(Failure {
                reason,
                started: true,
            });
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    // 留在后台的子进程不能占着管道
    kill_group(&mut child);
    let (out, err) = (out.join(), err.join());
    let text = |c: std::thread::Result<Captured>| c.map(|c| c.text()).unwrap_or_default();
    Ok((status.code(), text(out), text(err)))
}
