//! 桌面版的总管：一个线程按顺序处理全部事件，决定窗口、托盘、通知怎么变。

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

use tauri::{AppHandle, Manager, Url, WebviewWindow};

use crate::{
    autostart::{Autostart, Entry},
    notices::{Do, Key, Notices},
    pages::{self, LOST, NO_ADDRESS, Place, State},
    received::{self, Got, Received},
    server::{self, Asks, Line, News, Next, Notice, Restarts, Said, Server, Stage, Upgrading},
    sys::{self, HAS_DOCK, ICON, LEAVE, PLACE, Shows},
    version,
};

pub enum Event {
    /// 第几次启动的常驻进程说的
    Server(u64, Said),
    /// 那一次启动的在升级数据，过了一小会儿还没好
    Slow(u64),
    /// 打开窗口；`page` 为空就留在原来那一页
    Open {
        page: Option<String>,
        token: Option<String>,
    },
    Retry,
    Quit,
    /// 用户关窗口
    Close,
    /// 有没有托盘
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Tray(bool),
    /// 从睡眠里醒来
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Woke,
    Title(String),
    Loaded(Url),
    Saved(Option<PathBuf>),
    /// 用户用 wishledger 打开了一个文件
    File(PathBuf),
    /// 它读好了
    Read(Got),
    /// 网页没有接到
    Missed,
    /// 再给一次
    Give,
    /// 用户打开或关掉登录后自动启动
    Autostart(bool),
    /// 用户要打开数据目录
    Folder,
    /// 用户要看这一版的下载页
    Release(String),
    /// 用户要下载这个安装包
    Download(version::Package),
    /// 没有打开：是什么，原因
    NotOpened(&'static str, String),
}

pub type Tell = Arc<dyn Fn(Event) + Send + Sync>;

/// 窗口线程也要看的。
#[derive(Default)]
pub struct Shared {
    /// 窗口可以去的来源
    pub origin: Mutex<Option<String>>,
    /// 说明页现在的内容
    pub page: Mutex<String>,
    /// 窗口里开着别的设备，见 `pages::is_there`
    pub there: AtomicBool,
    /// 可以真的退出了
    pub done: AtomicBool,
}

impl Shared {
    pub fn origin(&self) -> Option<String> {
        self.origin.lock().unwrap().clone()
    }

    pub fn check(&self, url: &Url) -> pages::Go {
        let there = self.there.load(Ordering::Relaxed);
        pages::check(url, self.origin().as_deref(), there)
    }
}

/// 窗口的名字。
pub const WINDOW: &str = "main";
/// 登录失效时网页的标题，见 `main.js` 的 `loggedOut`。
const LOGGED_OUT: &str = "需要重新打开";
/// 多久没有托盘才当真：桌面重新启动时会没有一会儿。
const TRAY_GONE: Duration = Duration::from_secs(30);
/// 升级数据多久还没好才换成说明：很快就好的，免得一闪。
const SLOW: Duration = Duration::from_millis(500);
/// 换成了说明就至少留这么久，看得清。
const SEEN: Duration = Duration::from_secs(1);
/// 说明淡出要多久，见 `own.css`。
const FADE: Duration = Duration::from_millis(160);
/// 换一个常驻进程前，最多等原来的多久；它还有运行要做完时，新的会接着等。
const OLD: Duration = Duration::from_secs(2);
/// 退出时最多等正在进行的运行多久；还没做完的由常驻进程自己做完再退出。
const QUIT: Duration = Duration::from_secs(20);

pub struct Shell {
    pub app: AppHandle,
    pub shared: Arc<Shared>,
    pub tell: Tell,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub tray: Option<sys::TrayHandle>,
    pub notifier: Sender<Do>,
    pub server: Option<Server>,
    pub status: Status,
    pub notices: Notices,
    /// 换过几次常驻进程；旧的说的话不听
    pub turn: u64,
    pub restarts: Restarts,
    pub asks: Asks,
    /// 常驻进程在运行，但要了几次都没有给网址
    pub no_address: bool,
    pub upgrade: Option<Upgrade>,
    pub place: Place,
    pub title: String,
    pub waiting: usize,
    pub logged_in_at: Option<Instant>,
    pub no_tray_since: Option<Instant>,
    /// 用户知道它现在停着
    pub told_stopped: bool,
    pub autostart: Option<Entry>,
    /// 启动时没有打开窗口，之后也还没有打开过
    pub hidden: bool,
    /// 窗口里是界面，加载好了
    pub ready: bool,
    pub received: Received,
}

/// 正在升级数据。
pub struct Upgrade {
    pub now: Upgrading,
    /// 什么时候换成说明的
    pub shown: Option<Instant>,
}

pub enum Status {
    Starting {
        own: bool,
    },
    Running {
        own: bool,
        data_dir: PathBuf,
    },
    /// 自己启动的停了；在别处启动的只知道连不上
    Stopped {
        own: bool,
    },
}

/// 窗口缩到托盘时，用户该知道什么：现在应用还会不会定时运行。启动中的，等有了结果再说。
fn in_tray(s: &Status) -> Option<(String, String)> {
    let (title, body) = match s {
        Status::Starting { .. } => return None,
        Status::Running { own: true, .. } => (
            "wishledger 还在运行".into(),
            format!("应用照常定时运行。点{ICON}再打开；{LEAVE}。"),
        ),
        Status::Running { own: false, .. } => (
            format!("wishledger 还在{PLACE}里"),
            format!("点{ICON}再打开；{LEAVE}。在别处启动的常驻进程不受影响。"),
        ),
        Status::Stopped { own: true } => (
            "应用现在不会定时运行".into(),
            format!("常驻进程停了。点{ICON}，看原因、重新启动；{LEAVE}。"),
        ),
        Status::Stopped { own: false } => (
            LOST.into(),
            format!("点{ICON}，看原因、重新连接；{LEAVE}。"),
        ),
    };
    Some((title, body))
}

/// 托盘菜单上写的：现在怎样，和退出会怎样。
fn on_tray(s: &Status, waiting: usize, no_address: bool) -> (String, &'static str) {
    let status = match (s, waiting) {
        (Status::Starting { .. }, _) => "正在启动…".into(),
        (Status::Stopped { own: true }, _) => "常驻进程停了，应用不会定时运行".into(),
        (Status::Stopped { own: false }, _) => LOST.into(),
        (_, 0) if no_address => format!("{NO_ADDRESS}，应用照常定时运行"),
        (_, 0) => "没有等你批准的请求".into(),
        (_, n) => format!("{n} 个请求等你批准"),
    };
    let quit = match s {
        Status::Running { own: true, .. } => "（应用不再定时运行）",
        Status::Running { own: false, .. } => "（在别处启动的常驻进程不停）",
        _ => "",
    };
    (status, quit)
}

impl Shell {
    pub fn run(mut self, events: Receiver<Event>) {
        if self.hidden && self.tray.is_none() && !HAS_DOCK {
            self.no_tray_since = Some(Instant::now());
        }
        self.start();
        loop {
            let wait = if self.asks.waiting() { 1 } else { 5 };
            match events.recv_timeout(Duration::from_secs(wait)) {
                Ok(Event::Quit) => break,
                Ok(e) => self.on(e),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self.asks.due(Instant::now()) {
                self.log_in();
            }
            // 窗口藏着，托盘又没有了：不能让人找不到
            if self.no_tray_since.is_some_and(|t| t.elapsed() > TRAY_GONE) && !self.visible() {
                match self.hidden {
                    true => self.show_minimized(),
                    false => self.open(None, None),
                }
            }
        }
        self.quit();
    }

    fn window(&self) -> Option<WebviewWindow> {
        self.app.get_webview_window(WINDOW)
    }
    fn visible(&self) -> bool {
        (self.window()).is_some_and(|w| w.is_visible().unwrap_or(true))
    }

    fn start(&mut self) {
        self.turn += 1;
        let (tell, turn) = (self.tell.clone(), self.turn);
        self.status = Status::Starting { own: true };
        self.asks = Asks::default();
        self.no_address = false;
        self.upgrade = None;
        self.show_own(&State::Starting);
        let started = Server::start(&self.program, &self.args, move |s| {
            tell(Event::Server(turn, s));
        });
        match started {
            Ok(s) => self.server = Some(s),
            Err(e) => return self.on_ended(&e),
        }
        self.draw_tray();
    }

    fn on(&mut self, e: Event) {
        match e {
            Event::Server(turn, s) if turn == self.turn => self.on_server(s),
            Event::Server(..) | Event::Quit => {}
            Event::Slow(turn) => {
                if turn == self.turn
                    && let Some(mut u) = self.upgrade.take()
                {
                    self.show_own(&State::Upgrading(&u.now));
                    u.shown = Some(Instant::now());
                    self.upgrade = Some(u);
                }
            }
            Event::Open { page, token } => self.open(page, token),
            Event::Retry => {
                if matches!(self.status, Status::Stopped { .. }) {
                    self.start();
                } else if self.no_address {
                    self.disconnect(OLD);
                    self.start();
                }
            }
            Event::Close => self.close(),
            Event::Tray(there) => {
                self.no_tray_since = (!there).then(|| self.no_tray_since.unwrap_or(Instant::now()));
            }
            Event::Woke => {
                // 睡着时登录可能过期了；睡着的时间不算在 `elapsed` 里
                self.logged_in_at = None;
                if self.title.ends_with(LOGGED_OUT) {
                    self.log_in();
                }
            }
            Event::Title(t) => {
                // 常驻进程还在，登录却失效了：换一个新的网址，不用用户去终端
                let again =
                    (self.logged_in_at).is_none_or(|t| t.elapsed() > Duration::from_secs(60));
                if t.ends_with(LOGGED_OUT) {
                    self.received.lost();
                    if again {
                        self.log_in();
                    }
                }
                self.title = t;
            }
            Event::Loaded(u) => {
                // 加载的时候可能又到了下一步
                if u.as_str() == pages::OWN {
                    self.go_on();
                }
                let o = self.shared.origin();
                if o.is_some_and(|o| u.origin().ascii_serialization() == o) {
                    let page = self.place.loaded();
                    self.go(page);
                    self.ready = true;
                    self.give();
                }
            }
            Event::File(path) => {
                let tell = self.tell.clone();
                std::thread::spawn(move || tell(Event::Read(received::read(&path))));
            }
            Event::Read(got) => {
                self.received.add(got);
                self.give();
            }
            Event::Missed => {
                if self.received.missed() {
                    let tell = self.tell.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(received::RETRY);
                        tell(Event::Give);
                    });
                }
            }
            Event::Give => self.give(),
            Event::Saved(path) => {
                let (title, body) = match path {
                    Some(p) => ("已保存", p.display().to_string()),
                    None => ("没有保存成功", String::new()),
                };
                self.tell_user("saved", title, &body);
            }
            Event::Autostart(on) => self.set_autostart(on),
            Event::Folder => self.open_data(),
            Event::Release(name) => {
                self.browse(version::repo().and_then(|r| version::release_page(r, &name)));
            }
            Event::Download(p) => self.browse(version::repo().and_then(|r| p.url(r))),
            Event::NotOpened(what, why) => self.tell_user("folder", what, &why),
        }
    }

    fn on_server(&mut self, s: Said) {
        match s {
            Said::Line(Line::Ready { own, data_dir }) => {
                self.status = Status::Running { own, data_dir };
                self.restarts.ready();
                self.correct_autostart();
                self.draw_tray();
                self.upgrade = self.upgrade.take().filter(|u| u.shown.is_some());
                // 启动时就关了窗口的，那时还不知道怎么说
                if !self.visible() {
                    self.say_in_tray();
                }
                self.log_in();
            }
            Said::Line(Line::Upgrading(now)) => self.on_upgrading(now),
            Said::Line(Line::Elsewhere) => self.status = Status::Starting { own: false },
            Said::Line(Line::Url(u)) => match pages::origin(&u) {
                Some((url, origin)) => {
                    self.asks = Asks::default();
                    if let Some(shown) = self.upgrade.take().and_then(|u| u.shown) {
                        return self.leave_upgrade(shown, u);
                    }
                    if std::mem::take(&mut self.no_address) {
                        self.draw_tray();
                    }
                    *self.shared.origin.lock().unwrap() = Some(origin);
                    let page = self.place.log_in();
                    // 换了一页，原来的标题不算了
                    self.title.clear();
                    self.ready = false;
                    self.navigate(pages::with_page(url, &page));
                }
                None => self.on_no_address("它给的网址不对"),
            },
            Said::Line(Line::Failed(e)) => self.on_no_address(&e),
            Said::Line(Line::News(News::Notice(n))) => self.notice(n),
            Said::Line(Line::News(News::Waiting(w))) => {
                let looking = self.title.ends_with("待批准")
                    && (self.window()).is_some_and(|w| w.is_focused().unwrap_or(false));
                self.set_waiting(w.len());
                for d in self.notices.waiting(&w, looking) {
                    self.act(d);
                }
                self.draw_tray();
            }
            Said::Ended(reason) => self.on_ended(&reason),
        }
    }

    fn on_upgrading(&mut self, now: Upgrading) {
        match &mut self.upgrade {
            Some(u) => {
                u.now = now;
                self.go_on();
            }
            None => {
                self.upgrade = Some(Upgrade { now, shown: None });
                let (tell, turn) = (self.tell.clone(), self.turn);
                std::thread::spawn(move || {
                    std::thread::sleep(SLOW);
                    tell(Event::Slow(turn));
                });
            }
        }
    }

    /// 说明开着时到了下一步。
    fn go_on(&self) {
        let Some(u) = self.upgrade.as_ref().filter(|u| u.shown.is_some()) else {
            return;
        };
        *self.shared.page.lock().unwrap() = pages::page(&State::Upgrading(&u.now));
        if let Some(w) = self.window() {
            let _ = w.eval(pages::go_on(u.now.stage));
        }
    }

    /// 可以换成界面了：说明留够时间，淡出，再去。
    fn leave_upgrade(&self, shown: Instant, url: String) {
        let left = SEEN.saturating_sub(shown.elapsed()).max(FADE);
        let (tell, turn, w) = (self.tell.clone(), self.turn, self.window());
        std::thread::spawn(move || {
            std::thread::sleep(left - FADE);
            if let Some(w) = w {
                let _ = w.eval(pages::LEAVE);
            }
            std::thread::sleep(FADE);
            tell(Event::Server(turn, Said::Line(Line::Url(url))));
        });
    }

    /// 没有要到网址。自己启动的留着，应用还要定时运行。
    fn on_no_address(&mut self, reason: &str) {
        if self.asks.failed(Instant::now()) {
            return eprintln!("常驻进程没有给出网址，过一会儿再要：{reason}");
        }
        if !matches!(self.status, Status::Running { own: true, .. }) {
            return self.on_ended(reason);
        }
        self.leave();
        self.show_own(&State::NoAddress { reason });
        let first = !std::mem::replace(&mut self.no_address, true);
        self.draw_tray();
        if first && !self.visible() {
            let body = "常驻进程还在运行，应用照常定时运行。点这里看原因。";
            self.tell_user("stopped", NO_ADDRESS, body);
        }
    }

    /// 界面要没有了：恢复后回到现在这一页。
    fn leave(&mut self) {
        let at = self.window().and_then(|w| w.url().ok());
        self.place.left(at.as_ref());
    }

    /// 和常驻进程断开，它后面再说什么都不听了；自己启动的会跟着停，最多等这么久。
    fn disconnect(&mut self, wait: Duration) {
        self.turn += 1;
        self.asks = Asks::default();
        self.no_address = false;
        if let Some(s) = self.server.take() {
            s.end(wait);
        }
        for d in self.notices.ended() {
            self.act(d);
        }
        self.set_waiting(0);
    }

    /// 常驻进程没有了，或者连不上。
    fn on_ended(&mut self, reason: &str) {
        // 升好了才停的，和升级没有关系
        let upgrade = self.upgrade.take().filter(|u| u.now.stage != Stage::Open);
        self.disconnect(Duration::ZERO);
        self.leave();
        let ran = matches!(self.status, Status::Running { .. });
        let (Status::Starting { own } | Status::Running { own, .. } | Status::Stopped { own }) =
            self.status;
        let tell = match self.restarts.ended(ran, own, Instant::now()) {
            Next::Again => {
                eprintln!("常驻进程意外停了，重新启动。{reason}");
                std::thread::sleep(Duration::from_secs(1));
                return self.start();
            }
            Next::Wait { tell } => tell || !self.visible(),
        };
        self.status = Status::Stopped { own };
        self.show_own(&match &upgrade {
            Some(Upgrade { now, .. }) => {
                let (told, look) = (now.stage == Stage::Failed, now.look);
                let reason = if told { &now.why } else { reason };
                State::NotUpgraded { told, reason, look }
            }
            None => State::Stopped { own, reason },
        });
        self.draw_tray();
        self.told_stopped = tell;
        if tell {
            let (title, body) = match own {
                true => (
                    "常驻进程停了",
                    "应用现在不会定时运行。点这里看原因，重新启动。",
                ),
                false => (LOST, "点这里看原因，重新连接。"),
            };
            self.tell_user("stopped", title, body);
        }
    }

    fn set_waiting(&mut self, n: usize) {
        if n != self.waiting
            && let Some(w) = self.window()
        {
            let _ = w.set_title(&pages::title(n));
        }
        self.waiting = n;
    }

    /// 显示说明页，不再许去原来的来源。
    fn show_own(&mut self, s: &State) {
        self.title.clear();
        self.ready = false;
        *self.shared.origin.lock().unwrap() = None;
        *self.shared.page.lock().unwrap() = pages::page(s);
        self.navigate(pages::OWN.parse().expect("固定的"));
    }

    fn log_in(&mut self) {
        self.logged_in_at = Some(Instant::now());
        self.asks.asked();
        if let Some(s) = &mut self.server {
            s.open();
        }
    }

    fn navigate(&self, u: Url) {
        if let Some(w) = self.window()
            && let Err(e) = w.navigate(u)
        {
            eprintln!("打不开页面：{e}");
        }
    }

    /// 在界面里换一页，不重新加载，写了一半的字还在（同一页时什么也不变）。
    fn go(&self, page: Option<String>) {
        let Some(page) = page else { return };
        let to = serde_json::to_string(&format!("#/{page}")).expect("是文字");
        if let Some(w) = self.window() {
            let _ = w.eval(format!("location.hash = {to}"));
        }
    }

    /// 把打开的文件交给网页；它还没登录好就先留着。
    fn give(&mut self) {
        if !self.ready || self.title.ends_with(LOGGED_OUT) {
            return;
        }
        if let Some(w) = self.window()
            && let Some(g) = self.received.take()
        {
            let tell = self.tell.clone();
            let _ = w.eval_with_callback(g.script(), move |took| {
                if took != "true" {
                    tell(Event::Missed);
                }
            });
        }
    }

    fn show_minimized(&mut self) {
        self.hidden = false;
        if let Some(w) = self.window() {
            let _ = (self.app).run_on_main_thread(move || sys::show_minimized(&w));
        }
    }

    fn set_autostart(&mut self, on: bool) {
        let Some(a) = &self.autostart else { return };
        let checked = match on {
            true => server::may_autostart(&self.program, &self.args, a.program()),
            false => Ok(()),
        };
        if let Err(e) = checked.and_then(|()| a.set(on)) {
            self.tell_user("autostart", "没有设好登录后自动启动", &e);
        }
        self.draw_tray();
    }

    /// 程序换了位置：改成现在这个。要等常驻进程启动了才能核对。
    fn correct_autostart(&mut self) {
        if (self.autostart.as_ref()).is_some_and(Entry::is_outdated) {
            self.set_autostart(true);
        }
    }

    fn open(&mut self, page: Option<String>, token: Option<String>) {
        self.hidden = false;
        let now = self.place.open(page);
        self.go(now);
        // 刚才自动重新登录没有成功
        if self.title.ends_with(LOGGED_OUT) || self.no_address {
            self.log_in();
        }
        if let Some(w) = self.window() {
            let _ = (self.app).run_on_main_thread(move || sys::present(&w, token.as_deref()));
        }
    }

    fn close(&mut self) {
        let Some(w) = self.window() else { return };
        let running = matches!(self.status, Status::Running { own: true, .. });
        if HAS_DOCK || (self.tray.is_some() && self.no_tray_since.is_none()) {
            sys::hide(&w);
            self.say_in_tray();
        } else if running {
            let tell = self.tell.clone();
            let autostart = (self.autostart.as_ref()).map(|a| a.state() != Autostart::Off);
            let _ = (self.app).run_on_main_thread(move || sys::ask_to_close(&w, tell, autostart));
        } else {
            // 没有要接着运行的：常驻进程停着、还没启动好，或者在别处
            (self.tell)(Event::Quit);
        }
    }

    /// 窗口缩到托盘了。能用时只在第一次说，停着时每停一次说一次。
    fn say_in_tray(&mut self) {
        let say = match &self.status {
            Status::Starting { .. } => false,
            Status::Running { data_dir, .. } => first_time(data_dir),
            Status::Stopped { .. } => !std::mem::replace(&mut self.told_stopped, true),
        };
        if let Some((title, body)) = in_tray(&self.status)
            && say
        {
            self.tell_user("tray", &title, &body);
        }
    }

    fn notice(&mut self, n: Notice) {
        if let Some(d) = self.notices.notice(n, Instant::now()) {
            self.act(d);
        }
    }

    /// 只打开正在用的这个数据目录，路径是 `wishledger` 说的。
    fn open_data(&self) {
        let Status::Running { data_dir, .. } = &self.status else {
            return;
        };
        let (dir, tell) = (data_dir.clone(), self.tell.clone());
        // 文件管理器可能很久才答应
        std::thread::spawn(move || {
            let opened = match dir.is_dir() {
                true => sys::open_folder(&dir),
                false => Err(format!("{} 不在了", dir.display())),
            };
            if let Err(e) = opened {
                tell(Event::NotOpened("打不开数据目录", e));
            }
        });
    }

    /// 交给浏览器。只有我们自己拼的网址。
    fn browse(&self, page: Option<String>) {
        let Some(page) = page else { return };
        let tell = self.tell.clone();
        std::thread::spawn(move || {
            if let Err(e) = sys::open_page(&page) {
                tell(Event::NotOpened("打不开下载页", e));
            }
        });
    }

    fn tell_user(&self, what: &'static str, title: &str, body: &str) {
        self.act(Do::Show {
            key: Key::Own(what),
            title: title.into(),
            body: body.into(),
            page: String::new(),
            stay: false,
        });
    }

    fn act(&self, d: Do) {
        let _ = self.notifier.send(d);
    }

    fn draw_tray(&self) {
        let Some(t) = &self.tray else { return };
        let (status, quit) = on_tray(&self.status, self.waiting, self.no_address);
        sys::update(
            t,
            Shows {
                waiting: self.waiting,
                status,
                quit: quit.into(),
                autostart: self.autostart.as_ref().map(Entry::state),
            },
        );
    }

    fn quit(mut self) {
        self.show_own(&State::Quitting);
        for d in self.notices.ended() {
            self.act(d);
        }
        if let Some(s) = self.server.take() {
            // 很快就退出时不用显示什么；慢的话页面上写着在等什么
            s.end(QUIT);
        }
        if let Some(t) = &self.tray {
            sys::remove(t);
        }
        self.shared.done.store(true, Ordering::Relaxed);
        sys::exit(&self.app);
    }
}

/// 数据目录里记着提醒过一次了。
pub fn first_time(data_dir: &Path) -> bool {
    let told = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(data_dir.join("desktop-told"));
    // 记不下来就每次都说
    !matches!(told, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists)
}

/// 注销、关机、Ctrl-C 时也好好退出：收回通知，等正在进行的运行。
pub fn quit_on_signals(tell: &Tell) {
    use tokio::signal::unix::{SignalKind, signal};
    for kind in [SignalKind::terminate(), SignalKind::interrupt()] {
        let tell = tell.clone();
        tauri::async_runtime::spawn(async move {
            match signal(kind) {
                Ok(mut s) => {
                    s.recv().await;
                    tell(Event::Quit);
                }
                Err(e) => eprintln!("{e}"),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_is_true_when_the_window_is_closed() {
        let running = |own| Status::Running {
            own,
            data_dir: "/d".into(),
        };
        assert!(in_tray(&Status::Starting { own: true }).is_none());
        assert!(in_tray(&running(true)).unwrap().1.contains("照常定时运行"));
        assert!(in_tray(&running(false)).unwrap().1.contains("不受影响"));
        let (title, body) = in_tray(&Status::Stopped { own: true }).unwrap();
        assert!(title.contains("不会定时运行") && !body.contains("照常"));
        // 在别处启动的连不上时，不知道它停没停
        let lost = Status::Stopped { own: false };
        let (title, body) = in_tray(&lost).unwrap();
        assert!(title == LOST && !body.contains("运行") && !body.contains("停了"));
        assert_eq!(on_tray(&lost, 0, false), (LOST.into(), ""));
    }

    #[test]
    fn tells_only_once_that_it_keeps_running() {
        let d = tempfile::tempdir().unwrap();
        assert!(first_time(d.path()));
        assert!(!first_time(d.path()));
        assert!(first_time(Path::new("/nonexistent")));
    }

    #[test]
    fn the_tray_says_that_apps_still_run_without_an_address() {
        let s = Status::Running {
            own: true,
            data_dir: "/d".into(),
        };
        assert!(on_tray(&s, 0, true).0.contains("照常定时运行"));
        assert!(on_tray(&s, 2, true).0.starts_with("2 个请求"));
        assert!(on_tray(&s, 0, false).0.contains("没有等你批准"));
    }
}
