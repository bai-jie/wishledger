//! 看管一个在单独的进程里、不可信的帮手：启动它、和它说话、它崩了重新启动。
//! 网络进程（process.rs）和中转（relay.rs）都用它，各说什么话、记着什么由 `Role` 说。
//!
//! 它说的看不懂就杀掉重来。重新启动一次比一次等得久，连着崩太多次就停下，等有人叫它再试。

use std::{
    io::{self, BufReader},
    net::Shutdown,
    ops::Deref,
    os::{
        fd::{BorrowedFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Child, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};

use super::{
    control::{self, Order},
    lock,
};
use crate::{helper::Helper, text::clip};

/// 一句话发不出去，就是它卡住了。
const STUCK: Duration = Duration::from_secs(5);

/// 怎么看管。
pub struct Keep {
    pub helper: Helper,
    /// 启动以后多久要准备好
    pub ready: Duration,
    /// 崩了以后各等多久再启动，用完就停下
    pub waits: Vec<Duration>,
    /// 好好跑了这么久，就从头算
    pub steady: Duration,
}

impl Keep {
    pub fn new(helper: Helper) -> Self {
        Self {
            helper,
            ready: Duration::from_secs(20),
            waits: [1, 2, 5, 15, 60, 300, 900].map(Duration::from_secs).into(),
            steady: Duration::from_secs(600),
        }
    }
}

/// 帮手做什么。
pub trait Role: Send + Sync + Sized + 'static {
    /// 隐藏子命令的名字
    const COMMAND: &'static str;
    /// 对用户怎么称呼它
    const NAME: &'static str;
    type Say: Order + Serialize;
    type Hear: DeserializeOwned;
    /// 另外要记着的，和它的状态用同一把锁
    type State: Send + 'static;

    /// 每次启动，对它说的第一句。
    fn first(&self, state: &Self::State) -> Self::Say;
    /// 它说了一句。不能拿着锁等它。
    fn heard(kept: &Kept<Self>, said: Self::Hear) -> Heard;
    /// 它停了，只和那一个有关的都忘掉。
    fn ended(state: &mut Self::State);
}

pub enum Heard {
    Fine,
    /// 准备好了，之后它可以一直不说话
    Ready,
    /// 它自己说不行了
    Broken(String),
}

/// 丢掉就停。
pub struct Keeper<R: Role>(Arc<Kept<R>>);

pub struct Kept<R: Role> {
    keep: Keep,
    pub role: R,
    now: Mutex<Now<R::State>>,
    changed: Condvar,
}

pub struct Now<S> {
    /// 对正在跑的那个说话用
    line: Option<Arc<Line>>,
    pid: Option<u32>,
    ready: bool,
    /// 为什么现在用不了
    pub trouble: String,
    /// 连着崩了太多次，不再自己启动
    pub gave_up: bool,
    /// 有新情况，不用等就再试
    nudged: bool,
    pub stopped: bool,
    pub state: S,
}

/// 说完一句再说下一句，两句不会混在一起。断开它不用等。
struct Line {
    to: UnixStream,
    turn: Mutex<()>,
}

/// 离开时一定杀掉。
struct Killed(Child);

impl Killed {
    /// 它是怎么停的。给它一点时间自己退出；没有退出的，离开时杀掉。
    fn how(&mut self) -> String {
        for _ in 0..20 {
            if let Ok(Some(how)) = self.0.try_wait() {
                return format!("：{how}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        String::new()
    }
}

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl<R: Role> Keeper<R> {
    pub fn start(keep: Keep, role: R, state: R::State) -> Self {
        let kept = Arc::new(Kept {
            keep,
            role,
            now: Mutex::new(Now {
                line: None,
                pid: None,
                ready: false,
                trouble: format!("{}还没有准备好", R::NAME),
                gave_up: false,
                nudged: false,
                stopped: false,
                state,
            }),
            changed: Condvar::new(),
        });
        // 要一直由这一个线程启动它：线程结束时，系统会把它启动的进程一起结束
        let k = kept.clone();
        std::thread::spawn(move || k.keep_running());
        Self(kept)
    }
}

impl<R: Role> Deref for Keeper<R> {
    type Target = Arc<Kept<R>>;
    fn deref(&self) -> &Arc<Kept<R>> {
        &self.0
    }
}

impl<R: Role> Drop for Keeper<R> {
    fn drop(&mut self) {
        self.stop();
    }
}

impl<R: Role> Kept<R> {
    /// 不用了。丢掉 `Keeper` 也一样；别处可能还拿着它时，用这个。
    pub fn stop(&self) {
        let mut now = self.now();
        (now.stopped, now.ready) = (true, false);
        now.trouble = format!("{}停了", R::NAME);
        R::ended(&mut now.state);
        // 等着读它的线程马上醒来
        if let Some(line) = now.line.take() {
            let _ = line.to.shutdown(Shutdown::Both);
        }
        self.changed.notify_all();
    }

    /// 现在为什么用不了。刚启动、还没有准备好的不算。
    pub fn trouble(&self) -> Option<String> {
        let now = self.now();
        (!now.ready && (now.gave_up || now.line.is_none())).then(|| now.trouble.clone())
    }

    pub fn now(&self) -> MutexGuard<'_, Now<R::State>> {
        lock(&self.now)
    }

    /// 改过 `now` 以后，让等着的都再看一眼。
    pub fn notify(&self) {
        self.changed.notify_all();
    }

    /// 正在跑的那个进程的号，给试验和测试用。
    pub fn pid(&self) -> Option<u32> {
        self.now().pid
    }

    /// 等到 `found` 找到了为止。它停了，或过了 `until`，就是出错。
    pub fn wait_for<T>(
        &self,
        until: Option<Instant>,
        mut found: impl FnMut(&mut Now<R::State>) -> Option<T>,
    ) -> Result<T, String> {
        let mut now = self.now();
        loop {
            if let Some(x) = found(&mut now) {
                return Ok(x);
            }
            let late = until.is_some_and(|t| now.gave_up || Instant::now() >= t);
            if now.stopped || late {
                return Err(now.trouble.clone());
            }
            now = match until {
                Some(t) => self.wait(now, t),
                None => (self.changed.wait(now)).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// 等到准备好。
    pub fn ready(&self, within: Duration) -> Result<(), String> {
        self.wait_for(Some(Instant::now() + within), |now| now.ready.then_some(()))
    }

    /// 最多等它多久准备好。
    pub fn patience(&self) -> Duration {
        self.keep.ready
    }

    /// 正在等着重新启动、或已经不再试的，现在就试。返回它是不是已经在跑。
    pub fn nudge(&self) -> bool {
        let mut now = self.now();
        if now.line.is_none() {
            now.nudged = true;
            self.changed.notify_all();
        }
        now.line.is_some()
    }

    /// 对正在跑的那个说一句。`message` 造这句话时，可以顺便记下些什么。
    pub fn say(
        &self,
        fds: &[BorrowedFd],
        message: impl FnOnce(&mut R::State) -> R::Say,
    ) -> Result<(), String> {
        let (line, message) = {
            let mut now = self.now();
            let line = now.line.clone().ok_or(now.trouble.clone())?;
            (line, message(&mut now.state))
        };
        line.send(&message, fds)
            .map_err(|e| format!("{}没有反应：{e}", R::NAME))
    }

    fn wait<'a>(
        &self,
        now: MutexGuard<'a, Now<R::State>>,
        until: Instant,
    ) -> MutexGuard<'a, Now<R::State>> {
        let left = until.saturating_duration_since(Instant::now());
        let r = self.changed.wait_timeout(now, left);
        r.unwrap_or_else(PoisonError::into_inner).0
    }

    /// 一直到不用了为止。
    fn keep_running(&self) {
        let mut waits = self.keep.waits.iter();
        loop {
            let since = Instant::now();
            let why = self.run();
            if since.elapsed() >= self.keep.steady {
                waits = self.keep.waits.iter();
            }
            let mut now = self.now();
            (now.line, now.pid, now.ready) = (None, None, false);
            R::ended(&mut now.state);
            if now.stopped {
                return self.changed.notify_all();
            }
            now.trouble = clip(&why, 500);
            let until = waits.next().map(|w| Instant::now() + *w);
            now.gave_up = until.is_none();
            self.changed.notify_all();
            while !now.stopped && !now.nudged && until.is_none_or(|t| Instant::now() < t) {
                let far = Instant::now() + Duration::from_secs(3600);
                now = self.wait(now, until.unwrap_or(far));
            }
            if now.stopped {
                return;
            }
            if std::mem::take(&mut now.nudged) {
                waits = self.keep.waits.iter();
            }
            now.gave_up = false;
        }
    }

    /// 启动一个，听到它停了为止，返回原因。
    fn run(&self) -> String {
        let name = R::NAME;
        let (mut child, to, ours) = match self.spawn() {
            Ok(x) => x,
            Err(e) => return format!("{name}启动不了：{e}"),
        };
        {
            let mut now = self.now();
            if now.stopped {
                return String::new();
            }
            let line = Line {
                to,
                turn: Mutex::default(),
            };
            if let Err(e) = line.send(&self.role.first(&now.state), &[]) {
                return format!("{name}启动不了：{e}");
            }
            now.line = Some(Arc::new(line));
            now.pid = Some(child.0.id());
        }
        let mut from = BufReader::new(ours);
        loop {
            match control::hear(&mut from) {
                Ok(said) => match R::heard(self, said) {
                    Heard::Fine => {}
                    Heard::Broken(why) => return why,
                    Heard::Ready => {
                        let _ = from.get_ref().set_read_timeout(None);
                        self.now().ready = true;
                        self.changed.notify_all();
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return format!("{name}停了{}", child.how());
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return format!("{name}一直没有准备好");
                }
                Err(e) => return format!("{name}说的看不懂：{e}"),
            }
        }
    }

    fn spawn(&self) -> io::Result<(Killed, UnixStream, UnixStream)> {
        let (ours, theirs) = UnixStream::pair()?;
        // 启动以前就设：它要是马上就退出了，Mac 不让再改
        ours.set_write_timeout(Some(STUCK))?;
        ours.set_read_timeout(Some(self.keep.ready))?;
        let child = self
            .keep
            .helper
            .command()?
            .arg(R::COMMAND)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // 终端里的 Ctrl-C 不直接打断它，由我们决定
            .process_group(0)
            .spawn()?;
        let child = Killed(child);
        Ok((child, ours.try_clone()?, ours))
    }
}

impl Line {
    fn send(&self, message: &(impl Order + Serialize), fds: &[BorrowedFd]) -> io::Result<()> {
        let _turn = lock(&self.turn);
        control::send(&self.to, message, fds).inspect_err(|_| {
            // 可能只说了半句，后面的它都看不懂了：断开，由等着读它的线程重新启动
            let _ = self.to.shutdown(Shutdown::Both);
        })
    }
}
