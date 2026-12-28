//! 桌面版的总管：一个线程按顺序处理全部事件，决定窗口、托盘、通知怎么变。

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use tauri::{AppHandle, Manager, Url, WebviewWindow};

use crate::{
    linux::{self, Notifier, Shows, Tray},
    notices::{Do, Key, Notices},
    pages::{self, State},
    server::{Line, News, Notice, Restarts, Said, Server},
};

pub enum Event {
    /// 第几次启动的常驻进程说的
    Server(u64, Said),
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
    Tray(bool),
    Title(String),
    Loaded(Url),
    Saved(Option<PathBuf>),
}

pub type Tell = Arc<dyn Fn(Event) + Send + Sync>;

/// 窗口线程也要看的。
#[derive(Default)]
pub struct Shared {
    /// 窗口可以去的来源
    pub origin: Mutex<Option<String>>,
    /// 桌面版自己的页面现在的内容
    pub page: Mutex<String>,
    /// 可以真的退出了
    pub done: AtomicBool,
}

impl Shared {
    pub fn origin(&self) -> Option<String> {
        self.origin.lock().unwrap().clone()
    }
}

/// 窗口的名字。
pub const WINDOW: &str = "main";
/// 登录失效时网页的标题，见 `main.js` 的 `loggedOut`。
const LOGGED_OUT: &str = "需要重新打开";
/// 多久没有托盘才当真：桌面重新启动时会没有一会儿。
const TRAY_GONE: Duration = Duration::from_secs(30);
/// 退出时最多等正在进行的运行多久；还没做完的由常驻进程自己做完再退出。
const QUIT: Duration = Duration::from_secs(20);

pub struct Shell {
    pub app: AppHandle,
    pub shared: Arc<Shared>,
    pub tell: Tell,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub tray: Option<ksni::blocking::Handle<Tray>>,
    pub notifier: Option<Notifier>,
    pub server: Option<Server>,
    pub status: Status,
    pub notices: Notices,
    /// 换过几次常驻进程；旧的说的话不听
    pub turn: u64,
    pub restarts: Restarts,
    /// 登录完要去的那一页
    pub page: String,
    /// 界面登录好了
    pub loaded: bool,
    pub title: String,
    pub waiting: usize,
    pub logged_in_at: Option<Instant>,
    pub no_tray_since: Option<Instant>,
}

pub enum Status {
    Starting,
    Running { own: bool, data_dir: PathBuf },
    Stopped,
}

impl Shell {
    pub fn run(mut self, events: Receiver<Event>) {
        self.start();
        loop {
            match events.recv_timeout(Duration::from_secs(5)) {
                Ok(Event::Quit) => break,
                Ok(e) => self.on(e),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // 窗口藏着，托盘又没有了：不能让人找不到
            if self.no_tray_since.is_some_and(|t| t.elapsed() > TRAY_GONE) && !self.visible() {
                self.open(None, None);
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
        self.status = Status::Starting;
        self.show_own(&State::Starting);
        let started = Server::start(&self.program, &self.args, move |s| {
            tell(Event::Server(turn, s));
        });
        match started {
            Ok(s) => self.server = Some(s),
            Err(e) => self.stopped(true, &e),
        }
        self.draw_tray();
    }

    fn on(&mut self, e: Event) {
        match e {
            Event::Server(turn, s) if turn == self.turn => self.on_server(s),
            Event::Server(..) | Event::Quit => {}
            Event::Open { page, token } => self.open(page, token),
            Event::Retry => {
                if matches!(self.status, Status::Stopped) {
                    self.start();
                }
            }
            Event::Close => self.close(),
            Event::Tray(there) => {
                self.no_tray_since = (!there).then(|| self.no_tray_since.unwrap_or(Instant::now()));
            }
            Event::Title(t) => {
                // 常驻进程还在，登录却失效了：换一个新的网址，不用用户去终端
                let again =
                    (self.logged_in_at).is_none_or(|t| t.elapsed() > Duration::from_secs(60));
                if t.ends_with(LOGGED_OUT) && again {
                    self.log_in();
                }
                self.title = t;
            }
            Event::Loaded(u) => {
                let o = self.shared.origin();
                if o.is_some_and(|o| u.origin().ascii_serialization() == o) {
                    self.loaded = true;
                    let page = std::mem::take(&mut self.page);
                    self.go(&page);
                }
            }
            Event::Saved(path) => {
                let (title, body) = match path {
                    Some(p) => ("已保存", p.display().to_string()),
                    None => ("没有保存成功", String::new()),
                };
                self.tell_user("saved", title, &body);
            }
        }
    }

    fn on_server(&mut self, s: Said) {
        match s {
            Said::Line(Line::Ready { own, data_dir }) => {
                self.status = Status::Running { own, data_dir };
                self.draw_tray();
                self.log_in();
            }
            Said::Line(Line::Url(u)) => match pages::origin(&u) {
                Some((url, origin)) => {
                    *self.shared.origin.lock().unwrap() = Some(origin);
                    self.loaded = false;
                    let page = std::mem::take(&mut self.page);
                    self.navigate(pages::with_page(url, &page));
                }
                None => eprintln!("常驻进程给的网址不对"),
            },
            Said::Line(Line::Failed(e)) => {
                if let Some(s) = self.server.take() {
                    s.end(Duration::ZERO);
                }
                self.turn += 1;
                self.stopped(self.own(), &e);
            }
            Said::Line(Line::News(News::Notice(n))) => self.notice(n),
            Said::Line(Line::News(News::Waiting(w))) => {
                let looking = self.title.ends_with("待批准")
                    && (self.window()).is_some_and(|w| w.is_focused().unwrap_or(false));
                self.waiting = w.len();
                for d in self.notices.waiting(&w, looking) {
                    self.act(d);
                }
                self.draw_tray();
            }
            Said::Ended(reason) => self.on_ended(&reason),
        }
    }

    fn on_ended(&mut self, reason: &str) {
        if let Some(s) = self.server.take() {
            s.end(Duration::ZERO);
        }
        for d in self.notices.ended() {
            self.act(d);
        }
        self.waiting = 0;
        // 恢复后回到原来那一页
        if let Some(u) = self.window().and_then(|w| w.url().ok())
            && self.loaded
        {
            self.page = pages::page_of(&u);
        }
        let ran = matches!(self.status, Status::Running { .. });
        let own = self.own();
        if ran && own && self.restarts.again(Instant::now()) {
            eprintln!("常驻进程意外停了，重新启动");
            std::thread::sleep(Duration::from_secs(1));
            return self.start();
        }
        self.stopped(own, reason);
        if ran {
            let body = "应用现在不会定时运行。点这里看原因，重新启动。";
            self.tell_user("stopped", "常驻进程停了", body);
        }
    }

    /// 是不是桌面版自己启动的那个。
    fn own(&self) -> bool {
        !matches!(self.status, Status::Running { own: false, .. })
    }

    fn stopped(&mut self, own: bool, reason: &str) {
        self.status = Status::Stopped;
        self.show_own(&State::Stopped { own, reason });
        self.draw_tray();
    }

    /// 显示桌面版自己的页面，不再许去原来的来源。
    fn show_own(&mut self, s: &State) {
        self.loaded = false;
        self.title.clear();
        *self.shared.origin.lock().unwrap() = None;
        *self.shared.page.lock().unwrap() = pages::page(s);
        self.navigate(pages::OWN.parse().expect("固定的"));
    }

    fn log_in(&mut self) {
        self.logged_in_at = Some(Instant::now());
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
    fn go(&self, page: &str) {
        if page.is_empty() {
            return;
        }
        let to = serde_json::to_string(&format!("#/{page}")).expect("是文字");
        if let Some(w) = self.window() {
            let _ = w.eval(format!("location.hash = {to}"));
        }
    }

    fn open(&mut self, page: Option<String>, token: Option<String>) {
        if let Some(page) = page {
            match self.loaded {
                true => self.go(&page),
                false => self.page = page,
            }
        }
        // 刚才自动重新登录没有成功
        if self.title.ends_with(LOGGED_OUT) {
            self.log_in();
        }
        if let Some(w) = self.window() {
            let _ = self.app.run_on_main_thread(move || {
                if let Ok(w) = w.gtk_window() {
                    linux::present(&w, token.as_deref());
                }
            });
        }
    }

    fn close(&mut self) {
        let Some(w) = self.window() else { return };
        let running = matches!(self.status, Status::Running { own: true, .. });
        if self.tray.is_some() && self.no_tray_since.is_none() {
            let _ = w.hide();
            let first = match &self.status {
                Status::Running { data_dir, .. } => linux::first_time(data_dir),
                _ => true,
            };
            if first {
                self.tell_user(
                    "background",
                    "wishledger 还在运行",
                    "应用照常定时运行。点托盘里的图标再打开；要退出，右键点它。",
                );
            }
        } else if running {
            let tell = self.tell.clone();
            let _ = self.app.run_on_main_thread(move || {
                if let Ok(w) = w.gtk_window() {
                    linux::ask_to_close(&w, tell);
                }
            });
        } else {
            // 常驻进程不在这里，退出不影响应用
            (self.tell)(Event::Quit);
        }
    }

    fn notice(&mut self, n: Notice) {
        if let Some(d) = self.notices.notice(n, Instant::now()) {
            self.act(d);
        }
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
        if let Some(n) = &self.notifier
            && let Err(e) = n.act(d)
        {
            eprintln!("通知没有发出去：{e}");
        }
    }

    fn draw_tray(&self) {
        let Some(t) = &self.tray else { return };
        let status = match (&self.status, self.waiting) {
            (Status::Starting, _) => "正在启动…".into(),
            (Status::Stopped, _) => "常驻进程停了，应用不会定时运行".into(),
            (_, 0) => "没有等你批准的请求".into(),
            (_, n) => format!("{n} 个请求等你批准"),
        };
        let quit = match self.status {
            Status::Running { own: true, .. } => "（应用不再定时运行）",
            Status::Running { own: false, .. } => "（在别处启动的常驻进程不停）",
            _ => "",
        };
        linux::update(
            t,
            Shows {
                waiting: self.waiting,
                status,
                quit: quit.into(),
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
            t.shutdown().wait();
        }
        self.shared.done.store(true, Ordering::Relaxed);
        self.app.exit(0);
    }
}
