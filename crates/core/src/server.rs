//! 常驻进程：定时，并在数据目录里的 unix socket（0600）上接受命令。
//!
//! 协议：每个连接一问一答，各一行 JSON。请求 `{"home": …, "ask": {"command": Command}}`，
//! 回答 `{"ok": Response}` 或 `{"error": CommandError}`；请求 `"ask": "open_ui"` 则打开网页界面，
//! 回答 `{"ui": Opening}`。

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    command::{Command, CommandError, CommandErrorCode, Response},
    system::System,
    web::{Opening, Web},
};

const MAX_LINE: u64 = 32 << 20;

#[derive(Serialize, Deserialize)]
struct Envelope {
    /// 双方对 `~` 的理解必须一致
    home: PathBuf,
    ask: Ask,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Ask {
    Command(Box<Command>),
    /// 打开网页界面（没有监听就开始监听），给一个一次性的网址
    OpenUi,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Ok(Box<Response>),
    Ui(Opening),
    Error(CommandError),
}

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("socket")
}

/// unix socket 的路径不能超过约 100 字节。Linux 上经过打开的目录引用它，就没有这个限制；
/// 返回的目录在用完路径之前要留着。
fn short(path: &Path) -> io::Result<(Option<std::fs::File>, PathBuf)> {
    use std::os::fd::AsRawFd;
    if !cfg!(any(target_os = "linux", target_os = "android")) || path.as_os_str().len() < 100 {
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

/// 网页界面，第一次打开时才开始监听。
pub type Ui = OnceLock<Arc<Web>>;

pub fn open_ui(system: &Arc<System>, ui: &Ui) -> io::Result<Opening> {
    if ui.get().is_none() {
        // 同时打开两次时多出来的那个没有人知道地址，不碍事
        let _ = ui.set(Web::start(system.clone())?);
    }
    ui.get().expect("刚设置").open()
}

/// 在后台接受命令。持有数据目录的进程才能调用。
pub fn listen(system: Arc<System>, ui: Arc<Ui>) -> io::Result<Listening> {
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
                    let (s, ui) = (system.clone(), ui.clone());
                    std::thread::spawn(move || {
                        let _ = handle(&s, &ui, stream);
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    });
    Ok(Listening(path))
}

/// 一直运行到 `stop` 变为 true。`ready` 在可以接受命令时调用一次。
pub fn serve(system: Arc<System>, stop: &AtomicBool, ready: impl FnOnce(&Ui)) -> io::Result<()> {
    let ui = Arc::new(Ui::new());
    let listening = listen(system.clone(), ui.clone())?;
    ready(&ui);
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

fn handle(system: &Arc<System>, ui: &Ui, stream: UnixStream) -> io::Result<()> {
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
        Ok(Envelope {
            ask: Ask::OpenUi, ..
        }) => match open_ui(system, ui) {
            Ok(o) => Answer::Ui(o),
            Err(e) => Answer::Error(CommandError::new(
                CommandErrorCode::Internal,
                format!("打不开界面：{e}"),
            )),
        },
        Ok(Envelope {
            ask: Ask::Command(c),
            ..
        }) => match system.execute(*c) {
            Ok(r) => Answer::Ok(Box::new(r)),
            Err(e) => Answer::Error(e),
        },
    };
    let mut out = serde_json::to_vec(&answer)?;
    out.push(b'\n');
    (&stream).write_all(&out)
}

fn ask(data_dir: &Path, home: &Path, ask: Ask) -> io::Result<Answer> {
    let mut stream = connect(&socket_path(data_dir))?;
    let mut out = serde_json::to_vec(&Envelope {
        home: home.into(),
        ask,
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
    Ok(serde_json::from_str(&line)?)
}

/// 通过常驻进程执行命令。连不上时返回 `Err`。
pub fn send(
    data_dir: &Path,
    home: &Path,
    command: &Command,
) -> io::Result<Result<Response, CommandError>> {
    match ask(data_dir, home, Ask::Command(Box::new(command.clone())))? {
        Answer::Ok(r) => Ok(Ok(*r)),
        Answer::Error(e) => Ok(Err(e)),
        Answer::Ui(_) => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// 让常驻进程打开网页界面。
pub fn send_open_ui(data_dir: &Path, home: &Path) -> io::Result<Opening> {
    match ask(data_dir, home, Ask::OpenUi)? {
        Answer::Ui(o) => Ok(o),
        Answer::Error(e) => Err(io::Error::other(e.message)),
        Answer::Ok(_) => Err(io::ErrorKind::InvalidData.into()),
    }
}
