//! 常驻进程：定时，并在数据目录里的 unix socket（0600）上接受命令。
//!
//! 协议：每个连接一问一答，各一行 JSON。请求 `{"home": …, "command": Command}`，
//! 回答 `{"ok": Response}` 或 `{"error": CommandError}`。

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    command::{Command, CommandError, CommandErrorCode, Response},
    system::System,
};

const MAX_LINE: u64 = 32 << 20;

#[derive(Serialize, Deserialize)]
struct Envelope {
    /// 双方对 `~` 的理解必须一致
    home: PathBuf,
    command: Box<Command>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Ok(Box<Response>),
    Error(CommandError),
}

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("socket")
}

/// unix socket 的路径不能超过约 100 字节。Linux 上经过打开的目录引用它，就没有这个限制；
/// 返回的目录在用完路径之前要留着。
fn short(path: &Path) -> io::Result<(Option<std::fs::File>, PathBuf)> {
    use std::os::fd::AsRawFd;
    if !cfg!(target_os = "linux") || path.as_os_str().len() < 100 {
        return Ok((None, path.into()));
    }
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let dir = std::fs::File::open(dir)?;
    let short = Path::new("/proc/self/fd")
        .join(dir.as_raw_fd().to_string())
        .join(name);
    Ok((Some(dir), short))
}

pub fn bind(path: &Path) -> io::Result<UnixListener> {
    let (_dir, p) = short(path)?;
    UnixListener::bind(p)
}

pub fn connect(path: &Path) -> io::Result<UnixStream> {
    let (_dir, p) = short(path)?;
    UnixStream::connect(p)
}

/// 丢弃时别的进程不能再连上；已经连上的由 `System::close` 处理。
pub struct Listening(PathBuf);

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 在后台接受命令。持有数据目录的进程才能调用。
pub fn listen(system: Arc<System>) -> io::Result<Listening> {
    let path = socket_path(&system.options().data_dir);
    // 我们持有数据目录的锁，留下的 socket 一定是上次崩溃剩的
    let _ = std::fs::remove_file(&path);
    let listener = bind(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("建不了 socket {}：{e}", path.display())))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let s = system.clone();
                    std::thread::spawn(move || {
                        let _ = handle(&s, stream);
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    });
    Ok(Listening(path))
}

/// 一直运行到 `stop` 变为 true。`ready` 在可以接受命令时调用一次。
pub fn serve(system: Arc<System>, stop: &AtomicBool, ready: impl FnOnce()) -> io::Result<()> {
    let listening = listen(system.clone())?;
    ready();
    let mut last: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            last = Some(Instant::now());
            if let Err(e) = system.tick() {
                eprintln!("定时出错：{e}");
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(listening);
    system.shut_down();
    Ok(())
}

fn handle(system: &System, stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut line = String::new();
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    BufReader::new((&stream).take(MAX_LINE)).read_line(&mut line)?;
    if line.is_empty() {
        return Ok(());
    }
    // 回答写完之前，退出要等着
    let busy = system.begin();
    let invalid = |m: String| Answer::Error(CommandError::new(CommandErrorCode::Invalid, m));
    let answer = match serde_json::from_str::<Envelope>(&line) {
        _ if busy.is_none() => Answer::Error(CommandError::new(
            CommandErrorCode::NotReady,
            "常驻进程正在退出，这个命令没有执行，请再运行一次",
        )),
        Err(e) => invalid(format!("看不懂的命令：{e}")),
        Ok(e) if e.home != system.options().home => invalid(format!(
            "常驻进程的 home 是 {}，和这次命令的 {} 不同",
            system.options().home.display(),
            e.home.display()
        )),
        Ok(e) => match system.execute(*e.command) {
            Ok(r) => Answer::Ok(Box::new(r)),
            Err(e) => Answer::Error(e),
        },
    };
    let mut out = serde_json::to_vec(&answer)?;
    out.push(b'\n');
    (&stream).write_all(&out)
}

/// 通过常驻进程执行命令。连不上时返回 `Err`。
pub fn send(
    data_dir: &Path,
    home: &Path,
    command: &Command,
) -> io::Result<Result<Response, CommandError>> {
    let mut stream = connect(&socket_path(data_dir))?;
    let mut out = serde_json::to_vec(&Envelope {
        home: home.into(),
        command: Box::new(command.clone()),
    })?;
    out.push(b'\n');
    stream.write_all(&out)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::Error::other(
            "它中途退出了，命令可能没有做完；用 wishledger timeline 看做到哪了",
        ));
    }
    Ok(match serde_json::from_str(&line)? {
        Answer::Ok(r) => Ok(*r),
        Answer::Error(e) => Err(e),
    })
}
