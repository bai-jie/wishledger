//! 同一个数据目录只开一个，没有 D-Bus 的系统用：先开的锁住一个文件，在旁边的 socket 上等，
//! 后开的叫它到前面。

use std::{
    ffi::OsStr,
    fs::{DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// 后开的要先开的那个做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// 登录后自动启动的，不要窗口：什么也不用做
    Nothing,
    /// 到前面来，可能还要打开一个文件（绝对路径）
    Show(Option<PathBuf>),
}

/// 数据目录的编号。FNV-1a：不同版本的程序算出来也一样。
pub fn number(which: &str) -> u64 {
    which.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

pub fn key(which: &str) -> String {
    format!("{:016x}", number(which))
}

pub enum Once {
    /// 留着它，才一直锁着
    First(File),
    /// 已经开着，叫它到前面了
    Already,
}

/// `dir` 只给自己用。`open`：有人再开一个时调用；正在退出就返回 `false`，
/// 对方会等我们退完。`wait`：最多等先开的那个多久。
pub fn once(
    dir: &Path,
    name: &str,
    wait: Duration,
    want: &Ask,
    open: impl Fn(Ask) -> bool + Send + Sync + 'static,
) -> Result<Once, String> {
    let bad = |e: io::Error| format!("{}：{e}", dir.display());
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(bad)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(format!("{name}.lock")))
        .map_err(bad)?;
    // 名字要短：路径在 macOS 上最多 103 个字节
    let socket = dir.join(name);
    let until = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                let _ = std::fs::remove_file(&socket);
                match UnixListener::bind(&socket) {
                    Ok(l) => listen(l, Arc::new(open)),
                    // 照样只开一个，只是再开时叫不出来
                    Err(e) => eprintln!("{}：{e}", socket.display()),
                }
                return Ok(Once::First(lock));
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return Err(bad(e)),
        }
        match ask(&socket, want) {
            Ok(true) => return Ok(Once::Already),
            // 路径太长，先开的那个也没能在这里听，等多久都一样
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                return match want {
                    Ask::Nothing => Ok(Once::Already),
                    Ask::Show(_) => Err(format!(
                        "已经开着了，但叫不到前面，请自己点它的图标：路径太长（{}）",
                        socket.display()
                    )),
                };
            }
            _ if Instant::now() > until => return Err("已经开着的那个没有反应".into()),
            // 它正在退出，或者刚启动、还没开始听
            _ => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

const OK: &[u8] = b"ok";
const OPEN: u8 = b'o';
const HIDDEN: u8 = b'h';
/// 说的话最长多少：一个路径。
const MAX_SAID: u64 = 64 << 10;

fn listen(l: UnixListener, open: Arc<impl Fn(Ask) -> bool + Send + Sync + 'static>) {
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let open = open.clone();
            // 一个不说话的不能让别的都等着
            std::thread::spawn(move || {
                let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
                let mut said = vec![];
                let heard = (&c).take(MAX_SAID).read_to_end(&mut said).is_ok();
                let asked = match said.split_first() {
                    Some((&OPEN, [])) => Ask::Show(None),
                    Some((&OPEN, file)) => Ask::Show(Some(OsStr::from_bytes(file).into())),
                    Some((&HIDDEN, [])) => Ask::Nothing,
                    _ => return,
                };
                if heard && open(asked) {
                    let _ = c.write_all(OK);
                }
            });
        }
    });
}

fn ask(socket: &Path, want: &Ask) -> io::Result<bool> {
    let mut c = UnixStream::connect(socket)?;
    c.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut said = vec![];
    match want {
        Ask::Nothing => said.push(HIDDEN),
        Ask::Show(file) => {
            said.push(OPEN);
            said.extend(file.iter().flat_map(|f| f.as_os_str().as_bytes()));
        }
    }
    c.write_all(&said)?;
    c.shutdown(Shutdown::Write)?;
    let mut answer = vec![];
    c.read_to_end(&mut answer)?;
    Ok(answer == OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::channel,
    };

    #[test]
    fn the_second_one_only_calls_the_first() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a/b");
        let wait = Duration::from_secs(10);
        let (send, opened) = channel();
        let quitting = Arc::new(AtomicBool::new(false));
        let quits = quitting.clone();
        let show = Ask::Show(None);
        let first = once(&dir, "x", wait, &show, move |asked| {
            let stays = !quits.load(Ordering::Relaxed);
            stays && (asked == Ask::Nothing || send.send(asked).is_ok())
        });
        let Ok(Once::First(first)) = first else {
            panic!("应该是第一个");
        };
        let file = Ask::Show(Some("/下载/甲 乙.wishledger".into()));
        for want in [&show, &file] {
            let again = once(&dir, "x", wait, want, |_| panic!()).unwrap();
            assert!(matches!(again, Once::Already));
            assert_eq!(&opened.recv_timeout(wait).unwrap(), want);
        }
        // 别的数据目录不受影响
        assert!(matches!(
            once(&dir, "y", wait, &show, |_| true).unwrap(),
            Once::First(_)
        ));
        // 登录时自动启动的，不打扰已经开着的
        let again = once(&dir, "x", wait, &Ask::Nothing, |_| panic!()).unwrap();
        assert!(matches!(again, Once::Already));
        assert!(opened.try_recv().is_err());
        // 正在退出时不答应，等它退完自己开
        quitting.store(true, Ordering::Relaxed);
        assert!(once(&dir, "x", Duration::ZERO, &show, |_| true).is_err());
        std::thread::scope(|s| {
            let next = s.spawn(|| once(&dir, "x", wait, &show, |_| true));
            std::thread::sleep(Duration::from_millis(500));
            assert!(!next.is_finished());
            drop(first);
            assert!(matches!(next.join().unwrap(), Ok(Once::First(_))));
        });
        assert!(opened.try_recv().is_err());
    }

    #[test]
    fn says_at_once_when_the_path_is_too_long() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("x".repeat(120));
        let start = Instant::now();
        let again = |want| once(&dir, "x", Duration::from_secs(60), &want, |_| panic!());
        let Ok(Once::First(_first)) = again(Ask::Show(None)) else {
            panic!("应该是第一个");
        };
        assert!(again(Ask::Show(None)).is_err_and(|e| e.contains("太长")));
        assert!(matches!(again(Ask::Nothing), Ok(Once::Already)));
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn each_data_dir_has_its_own_key() {
        assert_ne!(key("/a"), key("/b"));
        assert_eq!(key(""), "cbf29ce484222325");
    }
}
