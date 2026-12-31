//! 操作系统级沙箱：在独立的 namespace 里启动外部程序。只支持 Linux。
//!
//! 分两半：这里是可信的一侧，启动帮手进程（同一个可执行文件加隐藏子命令 `HELPER`）
//! 并盯着它；linux.rs 在帮手进程里建好沙箱再执行程序。两边用一对 socket 通信：
//! 先传一行 `Spec`，再传回一行行状态。任何一步失败都不执行，没有“退回无沙箱”。

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) mod inherited;
#[cfg(target_os = "linux")]
pub(crate) mod landlock;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) mod seccomp;

#[cfg(target_os = "linux")]
pub(crate) use linux::drop_privileges;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::helper::Helper;

/// 隐藏子命令的名字。可执行文件的 main 要先检查它，再调用 `helper_main`。
pub const HELPER: &str = "__sandbox";

/// 只读可见的一处。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bind {
    pub from: PathBuf,
    pub to: PathBuf,
    /// 不存在时跳过，否则失败
    pub optional: bool,
    /// 挂上的必须是这个文件（设备，inode），否则失败
    #[serde(default)]
    pub id: Option<(u64, u64)>,
}

/// 工作目录：命令看到的是副本，写入落在 `staging/upper`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workdir {
    pub path: PathBuf,
    pub staging: PathBuf,
    /// 其中要看不到的位置
    pub hidden: Vec<PathBuf>,
}

/// 沙箱里的 127.0.0.1:port 转发到一个 unix socket（在外面由我们把关）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Forward {
    pub port: u16,
    /// 沙箱里的路径
    pub socket: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Limits {
    pub time: Duration,
    /// 全部进程加临时文件的内存（字节），每 0.1 秒检查一次
    pub memory: u64,
    pub processes: u64,
    /// 单个文件
    pub file_size: u64,
    /// 标准输出、标准错误各保留多少，超过的丢掉
    pub output: usize,
    /// 硬盘剩余少于它就中止
    pub free_disk: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spec {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// 全部环境变量，不继承其他的
    pub env: BTreeMap<String, String>,
    pub stdin: String,
    /// 空的临时个人文件夹放在这个路径
    pub home: PathBuf,
    pub binds: Vec<Bind>,
    pub workdir: Option<Workdir>,
    pub forward: Option<Forward>,
    pub limits: Limits,
}

const NIX_STORE: &str = "/nix/store";

/// 加上我们自己的 PATH 里实际位于 /nix/store 的目录（系统、用户的 profile 和 `nix develop`）。
fn with_nix_path(base: &str) -> String {
    let own = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&own)
        .filter_map(|d| d.canonicalize().ok())
        .filter(|d| d.starts_with(NIX_STORE))
        .filter_map(|d| d.into_os_string().into_string().ok())
        .fold(base.to_string(), |path, d| format!("{path}:{d}"))
}

impl Spec {
    /// 系统目录只读可见，其他都看不到。`home` 是真实的个人文件夹。
    pub fn new(argv: Vec<String>, home: &Path, limits: Limits) -> Self {
        let same = |p: PathBuf| Bind {
            from: p.clone(),
            to: p,
            optional: true,
            id: None,
        };
        let mut binds = vec![same("/usr".into())];
        // /etc 里只放程序需要、不含秘密的
        for f in [
            "ld.so.cache",
            "ld.so.conf",
            "ld.so.conf.d",
            "alternatives",
            "ssl/certs",
            "ssl/openssl.cnf",
            "ca-certificates",
            "pki/tls/certs",
            "localtime",
            "timezone",
            "os-release",
            "mime.types",
        ] {
            binds.push(same(Path::new("/etc").join(f)));
        }
        // NixOS：/bin/sh 和全部工具都在 /nix/store（谁都能读，不应有秘密），/etc 里的文件是
        // 经 /etc/static 指过去的链接。不含 /nix/var，那里有 nix 守护进程的 socket。
        let store = Path::new(NIX_STORE);
        if store.is_dir() {
            binds.push(same(store.into()));
            binds.push(same("/etc/static".into()));
        }
        let env = [
            ("HOME", home.to_string_lossy().into_owned()),
            ("PATH", with_nix_path("/usr/local/bin:/usr/bin:/bin")),
            ("LANG", "C.UTF-8".into()),
            ("TERM", "dumb".into()),
            ("TMPDIR", "/tmp".into()),
            ("USER", "user".into()),
            ("LOGNAME", "user".into()),
        ];
        Self {
            argv,
            cwd: "/tmp".into(),
            env: env.map(|(k, v)| (k.to_string(), v)).into(),
            stdin: String::new(),
            home: home.into(),
            binds,
            workdir: None,
            forward: None,
            limits,
        }
    }

    /// 个人文件夹里的工具链，只读可见。不含 `~/.cargo/config.toml`、
    /// `credentials.toml` 这类可能有凭据的文件。
    pub fn with_toolchains(mut self) -> Self {
        for d in [
            ".cargo/bin",
            ".cargo/registry",
            ".rustup",
            ".nvm/versions",
            ".bun/bin",
        ] {
            let p = self.home.join(d);
            self.binds.push(Bind {
                from: p.clone(),
                to: p,
                optional: true,
                id: None,
            });
        }
        let home = self.home.display();
        let extra = [
            (
                "PATH",
                with_nix_path(&format!(
                    "{home}/.cargo/bin:{home}/.bun/bin:/usr/local/bin:/usr/bin:/bin"
                )),
            ),
            ("CARGO_NET_OFFLINE", "true".into()),
        ];
        self.env.extend(extra.map(|(k, v)| (k.to_string(), v)));
        self
    }
}

/// 程序怎样结束。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Exit(i32),
    Signal(i32),
    /// 被系统中止的原因：超时、内存等
    Stopped(String),
}

pub struct Finished {
    pub end: End,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

/// 每读到一行就调用一次。
pub type OnLine = Box<dyn FnMut(&str) + Send>;

/// 在沙箱里执行，等整个进程树结束。`Err`：沙箱没有建起来，程序没有执行。
/// `on_stdout`：给了就逐行交出标准输出，不再收集。
#[cfg(target_os = "linux")]
pub fn run(
    helper: &Helper,
    spec: &Spec,
    cancelled: &dyn Fn() -> Option<String>,
    on_stdout: Option<OnLine>,
) -> Result<Finished, String> {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        os::{
            fd::OwnedFd,
            unix::{net::UnixStream, process::CommandExt},
        },
        process::Stdio,
        time::Instant,
    };

    let fail = |e: std::io::Error| format!("沙箱启动失败：{e}");
    let (ours, theirs) = UnixStream::pair().map_err(fail)?;
    let mut c = helper.command().map_err(fail)?;
    c.arg(HELPER);
    let mut child = c
        .env_clear()
        // 终端里的 Ctrl-C 不直接打断它，由我们决定
        .process_group(0)
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("沙箱启动失败：{}：{e}", helper.path().display()))?;
    let mut line = serde_json::to_vec(spec).map_err(|e| e.to_string())?;
    line.push(b'\n');
    let sent = (&ours).write_all(&line);
    let limit = spec.limits.output;
    let stdout = child.stdout.take().expect("已设为管道");
    let out = match on_stdout {
        None => crate::process::capture(stdout, limit),
        Some(mut f) => std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let mut line = vec![];
            // 一行太长就截断，不让它占满内存
            while r
                .by_ref()
                .take(16 << 20)
                .read_until(b'\n', &mut line)
                .is_ok_and(|n| n > 0)
            {
                f(&String::from_utf8_lossy(&line));
                line.clear();
            }
            crate::process::Captured::default()
        }),
    };
    let err = crate::process::capture(child.stderr.take().expect("已设为管道"), limit);

    ours.set_read_timeout(Some(Duration::from_millis(50)))
        .map_err(fail)?;
    let start = Instant::now();
    let mut stopped: Option<String> = None;
    let mut stop_at: Option<Instant> = None;
    let mut buffer = String::new();
    let mut chunk = [0u8; 4096];
    let mut last_disk = Instant::now();
    // 沙箱里的 1 号进程：它结束时，里面的其他进程已经全部结束（PID namespace 的保证）
    let mut init = None;
    let status = loop {
        match (&ours).read(&mut chunk) {
            Ok(0) => std::thread::sleep(Duration::from_millis(10)),
            Ok(n) => buffer.push_str(&String::from_utf8_lossy(&chunk[..n])),
            Err(_) => {}
        }
        if init.is_none()
            && let Some(pid) = buffer
                .lines()
                .next()
                .filter(|_| buffer.contains('\n'))
                .and_then(|l| l.strip_prefix("pid ")?.parse().ok())
        {
            init = Some(open_process(pid)?);
        }
        if let Some(s) = child.try_wait().map_err(fail)? {
            break s;
        }
        if stop_at.is_none() {
            let mut reason = cancelled();
            if start.elapsed() > spec.limits.time {
                reason = Some(format!("超过 {} 秒", spec.limits.time.as_secs()));
            }
            if let Some(w) = &spec.workdir
                && last_disk.elapsed() > Duration::from_millis(300)
            {
                last_disk = Instant::now();
                if rustix::fs::statvfs(&w.staging)
                    .is_ok_and(|s| s.f_bavail * s.f_frsize < spec.limits.free_disk)
                {
                    reason = Some("硬盘快满了".into());
                }
            }
            if let Some(r) = reason {
                stopped = Some(r);
                stop_at = Some(Instant::now());
                // 对方看到连接关闭就结束整个进程树
                let _ = ours.shutdown(std::net::Shutdown::Write);
            }
        } else if stop_at.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("沙箱没有按时停下，已强制结束；没有写回任何改动".into());
        }
    };
    // 帮手进程可能被单独杀掉，所以不只看它
    if let Some(Some(p)) = &init
        && !ended(p, Duration::from_secs(10))
    {
        return Err("沙箱没有按时停下；没有写回任何改动".into());
    }
    let _ = ours.set_nonblocking(true);
    while let Ok(n) = (&ours).read(&mut chunk)
        && n > 0
    {
        buffer.push_str(&String::from_utf8_lossy(&chunk[..n]));
    }
    let (out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    let mut ready = false;
    let mut end = None;
    for line in buffer.lines() {
        match line.split_once(' ').unwrap_or((line, "")) {
            ("ready", _) => ready = true,
            ("error", e) => return Err(format!("沙箱建不起来，没有执行：{e}")),
            ("exit", n) => end = n.parse().ok().map(End::Exit),
            ("signal", n) => end = n.parse().ok().map(End::Signal),
            ("stopped", why) => end = Some(End::Stopped(why.into())),
            _ => {}
        }
    }
    if !ready {
        sent.map_err(fail)?;
        return Err(match stopped {
            Some(r) => format!("沙箱还没建好就中止了：{r}"),
            None => format!(
                "沙箱建不起来，没有执行（{status}）{}",
                err.text().lines().next().unwrap_or_default()
            ),
        });
    }
    Ok(Finished {
        end: match (stopped, end) {
            (Some(r), _) => End::Stopped(r),
            (None, Some(e)) => e,
            (None, None) => End::Stopped("沙箱意外退出".into()),
        },
        truncated: out.truncated || err.truncated,
        stdout: out.text(),
        stderr: err.text(),
    })
}

/// 已经结束的返回 None。
#[cfg(target_os = "linux")]
fn open_process(pid: i32) -> Result<Option<std::os::fd::OwnedFd>, String> {
    let pid = rustix::process::Pid::from_raw(pid).ok_or("沙箱启动失败")?;
    match rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) {
        Ok(p) => Ok(Some(p)),
        Err(rustix::io::Errno::SRCH) => Ok(None),
        Err(e) => Err(format!("沙箱启动失败：{e}")),
    }
}

/// 等它结束，最多等 `limit`。
#[cfg(target_os = "linux")]
fn ended(process: &std::os::fd::OwnedFd, limit: Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let until = std::time::Instant::now() + limit;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        let wait = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        match poll(&mut [PollFd::new(process, PollFlags::IN)], Some(&wait)) {
            Err(rustix::io::Errno::INTR) => {}
            r => return r.is_ok_and(|n| n > 0),
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn run(
    _helper: &Helper,
    _spec: &Spec,
    _cancelled: &dyn Fn() -> Option<String>,
    _on_stdout: Option<OnLine>,
) -> Result<Finished, String> {
    Err("这个系统上还不支持在沙箱里执行命令".into())
}

/// 帮手进程的入口，不会返回。
pub fn helper_main() -> ! {
    #[cfg(target_os = "linux")]
    linux::main();
    #[cfg(not(target_os = "linux"))]
    std::process::exit(1);
}

pub const SUPPORTED: bool = cfg!(target_os = "linux");
