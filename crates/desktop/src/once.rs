//! 同一个数据目录只开一个，没有 D-Bus 的系统用：先开的锁住一个文件，在旁边的 socket 上等，
//! 后开的叫它到前面。

use std::{
    fs::{DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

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

/// `dir` 只给自己用。`open`：有人再开一个时调用，参数是要不要到前面；正在退出就返回 `false`，
/// 对方会等我们退完。`hidden`：不要窗口的，已经开着时不打扰。`wait`：最多等先开的那个多久。
pub fn once(
    dir: &Path,
    name: &str,
    wait: Duration,
    hidden: bool,
    open: impl Fn(bool) -> bool + Send + Sync + 'static,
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
        match ask(&socket, hidden) {
            Ok(true) => return Ok(Once::Already),
            // 路径太长，先开的那个也没能在这里听，等多久都一样
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                return match hidden {
                    true => Ok(Once::Already),
                    false => Err(format!(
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

fn listen(l: UnixListener, open: Arc<impl Fn(bool) -> bool + Send + Sync + 'static>) {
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
                let mut said = [0];
                if c.read_exact(&mut said).is_ok() && open(said[0] == OPEN) {
                    let _ = c.write_all(OK);
                }
            });
        }
    });
}

fn ask(socket: &Path, hidden: bool) -> io::Result<bool> {
    let mut c = UnixStream::connect(socket)?;
    c.set_read_timeout(Some(Duration::from_secs(5)))?;
    c.write_all(&[if hidden { HIDDEN } else { OPEN }])?;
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
        let first = once(&dir, "x", wait, false, move |show| {
            let stays = !quits.load(Ordering::Relaxed);
            stays && (!show || send.send(()).is_ok())
        });
        let Ok(Once::First(first)) = first else {
            panic!("应该是第一个");
        };
        for _ in 0..2 {
            let again = once(&dir, "x", wait, false, |_| panic!()).unwrap();
            assert!(matches!(again, Once::Already));
            opened.recv_timeout(wait).unwrap();
        }
        // 别的数据目录不受影响
        assert!(matches!(
            once(&dir, "y", wait, false, |_| true).unwrap(),
            Once::First(_)
        ));
        // 登录时自动启动的，不打扰已经开着的
        let again = once(&dir, "x", wait, true, |_| panic!()).unwrap();
        assert!(matches!(again, Once::Already));
        assert!(opened.try_recv().is_err());
        // 正在退出时不答应，等它退完自己开
        quitting.store(true, Ordering::Relaxed);
        assert!(once(&dir, "x", Duration::ZERO, false, |_| true).is_err());
        std::thread::scope(|s| {
            let next = s.spawn(|| once(&dir, "x", wait, false, |_| true));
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
        let again = |hidden| once(&dir, "x", Duration::from_secs(60), hidden, |_| panic!());
        let Ok(Once::First(_first)) = again(false) else {
            panic!("应该是第一个");
        };
        assert!(again(false).is_err_and(|e| e.contains("太长")));
        assert!(matches!(again(true), Ok(Once::Already)));
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn each_data_dir_has_its_own_key() {
        assert_ne!(key("/a"), key("/b"));
        assert_eq!(key(""), "cbf29ce484222325");
    }
}
