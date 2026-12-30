//! macOS 上和系统打交道的部分：菜单、菜单栏图标、系统通知、只开一个、退出、睡眠。
//!
//! 窗口关掉后，Dock 里的图标还在，和别的 Mac 程序一样；点它或菜单栏的图标都能再打开。

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::Duration,
};

use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, Imp, NSObject, NSObjectProtocol, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationTerminateReply, NSWindow, NSWindowDidExitFullScreenNotification,
    NSWindowStyleMask, NSWorkspace, NSWorkspaceDidWakeNotification,
};
use objc2_foundation::{
    NSActivityOptions, NSArray, NSBundle, NSError, NSNotificationCenter, NSProcessInfo, NSString,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationInterruptionLevel,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tauri::{
    App, AppHandle, Manager, RunEvent, WebviewWindow, Wry,
    image::Image,
    menu::{AboutMetadata, CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    tray::{TrayIcon, TrayIconBuilder},
};

use crate::{
    autostart::Autostart,
    notices::{Do, Key},
    once::{self, Ask, Once},
    shell::{Event, Tell},
};

/// 说给用户听的：窗口关掉后留在哪里、点哪里再打开、怎么退出。
pub const PLACE: &str = "菜单栏";
pub const ICON: &str = "菜单栏或 Dock 里的图标";
pub const LEAVE: &str = "要退出，在菜单栏的图标里选“退出”";
/// 菜单栏的图标可能被刘海挡住，但 Dock 里总有它，关窗口时不用问。
pub const HAS_DOCK: bool = true;

// ---------- 只开一个 ----------

/// 留着它，才一直占着。
pub struct Hold {
    _lock: std::fs::File,
    /// 是哪个数据目录，写进通知的编号里
    key: String,
}

pub enum Instance {
    First(Hold),
    /// 已经开着，叫它到前面了
    Already,
}

/// 已经开着的那个退出时，最多等它多久：比 `shell.rs` 的 `QUIT` 长。
const WAIT: Duration = Duration::from_secs(40);

/// `which`：是哪个数据目录。从访达打开时，系统本来就只开一个；这里管的是从终端打开的。
/// `want`：已经开着时，要它做什么。
pub fn instance(
    which: &str,
    tell: Tell,
    quitting: Arc<AtomicBool>,
    want: &Ask,
) -> Result<Instance, String> {
    let home = std::env::home_dir().ok_or("不知道个人文件夹在哪")?;
    let dir = home.join("Library/Application Support/wishledger-desktop");
    let key = once::key(which);
    let open = move |asked| {
        let stays = !quitting.load(Ordering::Relaxed);
        if stays && let Ask::Show(file) = asked {
            tell(Event::Open {
                page: None,
                token: None,
            });
            if let Some(f) = file {
                tell(Event::File(f));
            }
        }
        stays
    };
    Ok(match once::once(&dir, &key, WAIT, want, open)? {
        Once::First(_lock) => Instance::First(Hold { _lock, key }),
        Once::Already => Instance::Already,
    })
}

// ---------- 启动和退出 ----------

static TELL: OnceLock<Tell> = OnceLock::new();
/// 系统在等我们退出（注销、关机、Dock 里的“退出”），退完要告诉它。
static ASKED_TO_QUIT: AtomicBool = AtomicBool::new(false);
/// 收完尾，已经在退出了：系统再来问就不用等。
static EXITING: AtomicBool = AtomicBool::new(false);
/// 系统问了之后，最多让它等多久：比 `shell.rs` 的 `QUIT` 长，比系统放弃注销的两分钟短。
const ANSWER: Duration = Duration::from_secs(30);

/// 登录后自动启动、没有窗口时，不把别的程序挤到后面。
pub fn builder(hidden: bool) -> tauri::Builder<Wry> {
    tauri::Builder::default().activate_ignoring_other_apps(!hidden)
}

/// 开窗口之前在主线程调用。
pub fn prepare(app: &App, tell: &Tell) -> Result<(), String> {
    let _ = TELL.set(tell.clone());
    menu(app).map_err(|e| format!("建不了菜单：{e}"))?;
    let t = tell.clone();
    // 一个处理全部菜单，包括菜单栏图标的
    app.on_menu_event(move |_, e| match e.id().as_ref() {
        QUIT => t(Event::Quit),
        OPEN => t(Event::Open {
            page: None,
            token: None,
        }),
        WAITING => t(Event::Open {
            page: Some("approvals".into()),
            token: None,
        }),
        _ => {}
    });
    // 不成也能用，只是从 Dock 退出、注销时不等手头的运行
    if let Err(e) = quit_properly() {
        eprintln!("{e}");
    }

    let t = tell.clone();
    let woke = RcBlock::new(move |_| t(Event::Woke));
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: 名字是系统的常量；块里只有能跨线程的东西
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            None,
            &woke,
        )
    };
    // 窗口藏着时系统会让程序“小睡”，待批准的通知就会迟到。不妨碍电脑睡眠
    let awake = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str("有请求等批准时要马上通知"),
    );
    // 一直到退出都要
    std::mem::forget((observer, awake));
    Ok(())
}

/// 系统要我们退出时也先收尾。窗口库没有管这件事，会直接退出。
fn quit_properly() -> Result<(), String> {
    let bad = "接不了系统的退出";
    let mtm = MainThreadMarker::new().ok_or(bad)?;
    let app = NSApplication::sharedApplication(mtm);
    let delegate = app.delegate().ok_or(bad)?;
    let object: &AnyObject = (*delegate).as_ref();
    let class = object.class() as *const _ as *mut _;
    // SAFETY: 签名和 applicationShouldTerminate: 一致（"Q@:@"：返回无符号整数，一个对象参数）；
    // 类还没有这个方法时才会加上
    let added = unsafe {
        let imp: unsafe extern "C-unwind" fn(_, _, _) -> _ = should_terminate;
        let imp = std::mem::transmute::<
            unsafe extern "C-unwind" fn(
                *mut AnyObject,
                Sel,
                *mut AnyObject,
            ) -> NSApplicationTerminateReply,
            Imp,
        >(imp);
        let types = c"Q@:@".as_ptr();
        objc2::ffi::class_addMethod(class, sel!(applicationShouldTerminate:), imp, types)
    };
    if !added.as_bool() {
        // 窗口库自己有了，不能再加。`tests/mac_quit.rs` 会先发现
        return Err(bad.into());
    }
    // 它在设置时就记下有哪些方法，要重新设置一次
    app.setDelegate(None);
    app.setDelegate(Some(&delegate));
    Ok(())
}

unsafe extern "C-unwind" fn should_terminate(
    _: *mut AnyObject,
    _: Sel,
    _: *mut AnyObject,
) -> NSApplicationTerminateReply {
    let Some(tell) = TELL.get().filter(|_| !EXITING.load(Ordering::Relaxed)) else {
        return NSApplicationTerminateReply::TerminateNow;
    };
    ASKED_TO_QUIT.store(true, Ordering::Relaxed);
    tell(Event::Quit);
    // 万一收尾卡住了，也不能一直挡着注销
    after(ANSWER, answer);
    NSApplicationTerminateReply::TerminateLater
}

/// 告诉系统可以退出了，在主线程调用。
fn answer() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(true);
    }
}

/// 过一会儿在主线程做。
fn after(wait: Duration, work: impl FnOnce() + Send + 'static) {
    let when = DispatchTime::try_from(wait).unwrap_or(DispatchTime::NOW);
    let _ = DispatchQueue::main().after(when, work);
}

/// 事情都做完了，真的退出。
pub fn exit(app: &AppHandle) {
    let app = app.clone();
    // 不能在窗口库的事件里答复：它会接着退出，再进同一个事件循环
    DispatchQueue::main().exec_async(move || {
        EXITING.store(true, Ordering::Relaxed);
        match ASKED_TO_QUIT.load(Ordering::Relaxed) {
            true => answer(),
            false => app.exit(0),
        }
    });
}

pub fn on_run_event(e: &RunEvent, tell: &Tell) {
    // 在访达里双击应用文件，或拖到图标上
    if let RunEvent::Opened { urls } = e {
        for f in urls.iter().filter_map(|u| u.to_file_path().ok()) {
            tell(Event::Open {
                page: None,
                token: None,
            });
            tell(Event::File(f));
        }
    }
    // 点了 Dock 里的图标，或在访达里又打开一次
    if let RunEvent::Reopen { .. } = e {
        tell(Event::Open {
            page: None,
            token: None,
        });
    }
}

// ---------- 菜单 ----------

const QUIT: &str = "quit";
const OPEN: &str = "open";
const WAITING: &str = "waiting";
const AUTOSTART: &str = "autostart";

/// 屏幕顶上的菜单。复制、粘贴这些快捷键要靠它才有用。
fn menu(app: &App) -> tauri::Result<()> {
    use PredefinedMenuItem as P;
    let line = || P::separator(app);
    let about = AboutMetadata {
        name: Some("wishledger".into()),
        version: Some(crate::version::version().into()),
        ..Default::default()
    };
    // 系统现成的“退出”不等正在进行的运行
    let quit = MenuItem::with_id(app, QUIT, "退出 wishledger", true, Some("Cmd+Q"))?;
    let own = Submenu::with_items(
        app,
        "wishledger",
        true,
        &[
            &P::about(app, Some("关于 wishledger"), Some(about))?,
            &line()?,
            &P::services(app, Some("服务"))?,
            &line()?,
            &P::hide(app, Some("隐藏 wishledger"))?,
            &P::hide_others(app, Some("隐藏其他"))?,
            &P::show_all(app, Some("全部显示"))?,
            &line()?,
            &quit,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "编辑",
        true,
        &[
            &P::undo(app, Some("撤销"))?,
            &P::redo(app, Some("重做"))?,
            &line()?,
            &P::cut(app, Some("剪切"))?,
            &P::copy(app, Some("拷贝"))?,
            &P::paste(app, Some("粘贴"))?,
            &P::select_all(app, Some("全选"))?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "窗口",
        true,
        &[
            &P::minimize(app, Some("最小化"))?,
            &P::maximize(app, Some("缩放"))?,
            &P::fullscreen(app, Some("进入或退出全屏幕"))?,
            &line()?,
            &P::close_window(app, Some("关闭窗口"))?,
        ],
    )?;
    app.set_menu(Menu::with_items(app, &[&own, &edit, &window])?)?;
    window.set_as_windows_menu_for_nsapp()
}

// ---------- 菜单栏图标 ----------

/// 菜单栏图标上显示的。
pub struct Shows {
    pub waiting: usize,
    /// 一句话的状态
    pub status: String,
    /// “退出”后面补一句会怎样
    pub quit: String,
    /// 登录后自动启动；没有的是设不了
    pub autostart: Option<Autostart>,
}

pub struct TrayHandle {
    icon: TrayIcon,
    status: MenuItem<Wry>,
    quit: MenuItem<Wry>,
    autostart: CheckMenuItem<Wry>,
    /// 登录后自动启动现在开着没有
    on: Arc<AtomicBool>,
}

pub fn tray(app: &App, tell: Tell) -> Result<TrayHandle, String> {
    let icon = app.default_window_icon().ok_or("没有图标")?;
    let (width, height) = (icon.width(), icon.height());
    let icon = Image::new_owned(cut_out(icon.rgba()), width, height);
    let make = || {
        let item = |id, text, on| MenuItem::with_id(app, id, text, on, None::<&str>);
        let status = item(WAITING, "正在启动…", false)?;
        let quit = item(QUIT, "退出", true)?;
        let open = item(OPEN, "打开", true)?;
        let line = PredefinedMenuItem::separator(app)?;
        let text = "登录后自动启动";
        let autostart = CheckMenuItem::with_id(app, AUTOSTART, text, false, false, None::<&str>)?;
        let icon = TrayIconBuilder::with_id("wishledger")
            .menu(&Menu::with_items(
                app,
                &[&status, &open, &line, &autostart, &quit],
            )?)
            .icon_templated(icon)
            .tooltip("wishledger")
            .build(app)?;
        let on = Arc::new(AtomicBool::new(false));
        let now = on.clone();
        app.on_menu_event(move |_, e| {
            if e.id().as_ref() == AUTOSTART {
                tell(Event::Autostart(!now.load(Ordering::Relaxed)));
            }
        });
        tauri::Result::Ok(TrayHandle {
            icon,
            status,
            quit,
            autostart,
            on,
        })
    };
    make().map_err(|e| e.to_string())
}

/// 菜单栏的图标只用透明度，颜色由系统按深浅色填。底色留下，白线和勾镂空。
fn cut_out(rgba: &[u8]) -> Vec<u8> {
    let (pixels, _) = rgba.as_chunks::<4>();
    let mut out = Vec::with_capacity(rgba.len());
    for [r, g, b, a] in pixels {
        let light = (u32::from(*r) + u32::from(*g) + u32::from(*b)) / 3;
        // 底色约 65，勾约 193，线 255
        let keep = 255 - (light.clamp(90, 180) - 90) * 255 / 90;
        out.extend([0, 0, 0, (u32::from(*a) * keep / 255) as u8]);
    }
    out
}

pub fn update(t: &TrayHandle, s: Shows) {
    let on = s.autostart.as_ref().is_some_and(|a| *a != Autostart::Off);
    t.on.store(on, Ordering::Relaxed);
    let label = match &s.autostart {
        Some(Autostart::Foreign) => "登录后自动启动（不是在这里设的）".into(),
        // 菜单里单个 & 是快捷键
        Some(Autostart::Other(p)) => format!(
            "登录后自动启动（启动的是 {}）",
            p.display().to_string().replace('&', "&&")
        ),
        _ => "登录后自动启动".into(),
    };
    let title = (s.waiting > 0).then(|| s.waiting.to_string());
    let all = [
        t.icon.set_title(title),
        t.icon.set_tooltip(Some(&s.status)),
        t.status.set_text(&s.status),
        t.status.set_enabled(s.waiting > 0),
        t.quit.set_text(format!("退出{}", s.quit)),
        t.autostart.set_text(label),
        t.autostart.set_enabled(s.autostart.is_some()),
        // 点的时候它自己先变了，没设成的要变回来
        t.autostart.set_checked(on),
    ];
    for e in all.into_iter().filter_map(Result::err) {
        eprintln!("菜单栏的图标没有更新：{e}");
    }
}

pub fn remove(t: &TrayHandle) {
    let _ = t.icon.set_visible(false);
}

// ---------- 系统通知 ----------

/// 编号对应点了去哪一页。
type Pages = Arc<Mutex<HashMap<String, String>>>;

struct Clicks {
    tell: Tell,
    pages: Pages,
}

define_class!(
    // SAFETY: NSObject 没有对子类的要求，也没有实现 Drop
    #[unsafe(super(NSObject))]
    #[name = "WishledgerNoticeDelegate"]
    #[ivars = Clicks]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// 窗口在前面时系统默认不弹；要不要弹已经由 `notices.rs` 决定了。
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _: &UNUserNotificationCenter,
            n: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let quiet = n.request().content().interruptionLevel()
                == UNNotificationInterruptionLevel::Passive;
            let how = match quiet {
                true => UNNotificationPresentationOptions::List,
                false => {
                    UNNotificationPresentationOptions::List
                        | UNNotificationPresentationOptions::Banner
                        | UNNotificationPresentationOptions::Sound
                }
            };
            done.call((how,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _: &UNUserNotificationCenter,
            r: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            // SAFETY: 系统的常量
            let clicked = unsafe { UNNotificationDefaultActionIdentifier };
            if r.actionIdentifier().isEqualToString(clicked) {
                let id = r.notification().request().identifier().to_string();
                // 点过就从通知中心消失。上次没退干净留下的没有记着，只打开窗口
                let page = lock(&self.ivars().pages).remove(&id);
                (self.ivars().tell)(Event::Open { page, token: None });
            }
            done.call(());
        }
    }
);

impl Delegate {
    fn new(clicks: Clicks) -> Retained<Self> {
        let this = Self::alloc().set_ivars(clicks);
        // SAFETY: NSObject 的 init
        unsafe { msg_send![super(this), init] }
    }
}

/// 在自己的线程里发：第一次要等用户答应，可能很久。
pub fn notifier(hold: Hold, tell: Tell) -> Sender<Do> {
    let (send, todo) = channel();
    std::thread::spawn(move || {
        // 程序不是从 .app 里打开的时，一碰通知中心就会崩溃。
        // 以后不要在 `crates/desktop/` 下直接放 `Info.plist`：会被嵌进程序，这里就判断错了
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            eprintln!("不是从 wishledger.app 打开的，系统不让发通知");
            // 还要一直占着
            for _ in todo {}
            return;
        }
        let mut n = Notifier::new(&hold, tell);
        while let Ok(first) = todo.recv() {
            autoreleasepool(|_| {
                let mut all = vec![first];
                if matches!(all[0], Do::Show { .. }) && !n.asked {
                    n.ask();
                }
                // 等的时候又来了的，里面可能有已经处理完的
                all.extend(todo.try_iter());
                for d in settle(all) {
                    n.act(d);
                }
            });
        }
        drop(hold);
    });
    send
}

struct Notifier {
    center: Retained<UNUserNotificationCenter>,
    pages: Pages,
    /// 编号的开头：同一个程序可以开着几个数据目录
    prefix: String,
    /// 问过用户让不让发
    asked: bool,
}

impl Notifier {
    fn new(hold: &Hold, tell: Tell) -> Self {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let pages = Pages::default();
        let delegate = Delegate::new(Clicks {
            tell,
            pages: pages.clone(),
        });
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // 通知中心不留着它，我们要一直用到退出
        std::mem::forget(delegate);
        let n = Self {
            center,
            pages,
            prefix: format!("{}-", hold.key),
            asked: false,
        };
        // 上次没退干净留下的：里面的请求都作废了
        n.take_back(n.delivered());
        n
    }

    /// 第一次有事要说时才问，用户才知道是为了什么。不答应的话，以后在系统设置里打开就行。
    fn ask(&mut self) {
        self.asked = true;
        let (send, answer) = channel();
        let done = RcBlock::new(move |yes: objc2::runtime::Bool, e: *mut NSError| {
            if !yes.as_bool() {
                eprintln!("系统不让发通知。{}", said(e));
            }
            let _ = send.send(());
        });
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &done,
            );
        let _ = answer.recv();
    }

    /// 通知中心里还有的我们的通知。
    fn delivered(&self) -> Vec<String> {
        let (send, ids) = channel();
        let done = RcBlock::new(move |all: std::ptr::NonNull<NSArray<UNNotification>>| {
            // SAFETY: 系统给的，在块里一直有效
            let all = unsafe { all.as_ref() };
            let ids = all.iter().map(|n| n.request().identifier().to_string());
            let _ = send.send(ids.collect::<Vec<_>>());
        });
        self.center
            .getDeliveredNotificationsWithCompletionHandler(&done);
        let mut ids: Vec<String> = soon(&ids).unwrap_or_default();
        ids.retain(|i| i.starts_with(&self.prefix));
        ids
    }

    fn take_back(&self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let mut pages = lock(&self.pages);
        for i in &ids {
            pages.remove(i);
        }
        let ids: Vec<_> = ids.iter().map(|i| NSString::from_str(i)).collect();
        let ids = NSArray::from_retained_slice(&ids);
        self.center
            .removePendingNotificationRequestsWithIdentifiers(&ids);
        self.center
            .removeDeliveredNotificationsWithIdentifiers(&ids);
    }

    fn act(&self, d: Do) {
        match d {
            Do::Close(key) => self.take_back(vec![self.id(&key)]),
            Do::Update {
                key,
                title,
                body,
                page,
            } => {
                let id = self.id(&key);
                // 用户已经关掉的不管
                if self.delivered().contains(&id) {
                    self.show(id, &title, &body, page, false, true);
                }
            }
            Do::Show {
                key,
                title,
                body,
                page,
                stay,
            } => self.show(self.id(&key), &title, &body, page, stay, false),
        }
    }

    fn id(&self, key: &Key) -> String {
        let key = match key {
            Key::Waiting(n) => format!("waiting-{n}"),
            Key::MoreWaiting => "more".into(),
            Key::App(n) => format!("app-{n}"),
            Key::Own(what) => format!("own-{what}"),
        };
        format!("{}{key}", self.prefix)
    }

    /// 编号相同的会换掉。标题和正文都当文字显示，不用转义。
    fn show(&self, id: String, title: &str, body: &str, page: String, sound: bool, quiet: bool) {
        let c = UNMutableNotificationContent::new();
        c.setTitle(&NSString::from_str(title));
        c.setBody(&NSString::from_str(body));
        if quiet {
            // 只换通知中心里的，不再弹
            c.setInterruptionLevel(UNNotificationInterruptionLevel::Passive);
        } else if sound {
            c.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let r = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&id),
            &c,
            None,
        );
        lock(&self.pages).insert(id, page);
        let (send, done) = channel();
        let block = RcBlock::new(move |e: *mut NSError| {
            if !e.is_null() {
                eprintln!("通知没有发出去：{}", said(e));
            }
            let _ = send.send(());
        });
        self.center
            .addNotificationRequest_withCompletionHandler(&r, Some(&block));
        // 按顺序来，后面的“收回”才收得到
        let _ = soon(&done);
    }
}

/// 系统的答复，一般马上就来。
fn soon<T>(r: &Receiver<T>) -> Result<T, RecvTimeoutError> {
    r.recv_timeout(Duration::from_secs(5))
}

fn said(e: *mut NSError) -> String {
    // SAFETY: 系统给的，空的或在块里有效
    unsafe { e.as_ref() }.map_or_else(String::new, |e| e.localizedDescription().to_string())
}

/// 攒了几件时，去掉已经没有用的：弹出后又收回的不弹，换了字的直接弹最后的字。
fn settle(all: Vec<Do>) -> Vec<Do> {
    let mut out: Vec<Do> = vec![];
    for d in all {
        let shown = |k: &Key| {
            out.iter()
                .position(|o| matches!(o, Do::Show { key, .. } if key == k))
        };
        match d {
            Do::Close(k) => {
                if let Some(i) = shown(&k) {
                    out.remove(i);
                }
                // 更早弹出的那条也要收回
                out.push(Do::Close(k));
            }
            Do::Show { ref key, .. } => {
                if let Some(i) = shown(key) {
                    out.remove(i);
                }
                out.push(d);
            }
            Do::Update {
                key,
                title,
                body,
                page,
            } => match shown(&key).map(|i| &mut out[i]) {
                Some(Do::Show {
                    title: t,
                    body: b,
                    page: p,
                    ..
                }) => (*t, *b, *p) = (title, body, page),
                _ => out.push(Do::Update {
                    key,
                    title,
                    body,
                    page,
                }),
            },
        }
    }
    out
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- 窗口 ----------

/// 要藏起来，还没藏；这时又打开就不藏了。
static CLOSE: AtomicBool = AtomicBool::new(false);
/// 正在退出全屏，做完再藏。只在主线程改。
static LEAVING: AtomicBool = AtomicBool::new(false);

/// 关窗口：程序还在，Dock 里的图标也在。
pub fn hide(w: &WebviewWindow) {
    CLOSE.store(true, Ordering::Relaxed);
    let window = w.clone();
    let _ = w.run_on_main_thread(move || {
        if LEAVING.load(Ordering::Relaxed) {
            return;
        }
        match full_screen(&window) {
            false => hide_now(&window),
            // 直接藏起来会留下一块黑屏：先退出全屏，等动画做完
            true => leave_full_screen(window),
        }
    });
}

fn hide_now(w: &WebviewWindow) {
    if CLOSE.swap(false, Ordering::Relaxed) {
        let _ = w.hide();
    }
}

/// 在主线程调用。不用 `is_fullscreen`：它在动画开始前就变了。
fn full_screen(w: &WebviewWindow) -> bool {
    let Ok(w) = w.ns_window() else { return false };
    // SAFETY: 窗口库给的就是 NSWindow，`w` 还在它就在；我们在主线程
    let w = unsafe { &*w.cast::<NSWindow>() };
    w.styleMask().contains(NSWindowStyleMask::FullScreen)
}

fn leave_full_screen(w: WebviewWindow) {
    let Ok(window) = w.ns_window() else { return };
    LEAVING.store(true, Ordering::Relaxed);
    let over = Arc::new(AtomicBool::new(false));
    let left = {
        let w = w.clone();
        move || {
            if over.swap(true, Ordering::Relaxed) {
                return;
            }
            LEAVING.store(false, Ordering::Relaxed);
            match full_screen(&w) {
                // 没退成：留在原来的样子，用户可以再关一次
                true => CLOSE.store(false, Ordering::Relaxed),
                false => hide_now(&w),
            }
        }
    };
    let observer = Rc::new(RefCell::new(None));
    let (mine, then) = (observer.clone(), left.clone());
    let done = RcBlock::new(move |_| {
        if let Some(o) = mine.take() {
            let o: Retained<ProtocolObject<dyn NSObjectProtocol>> = o;
            // SAFETY: 就是下面加的那个
            unsafe { NSNotificationCenter::defaultCenter().removeObserver((*o).as_ref()) };
        }
        // 等窗口库也处理完这件事
        DispatchQueue::main().exec_async(then.clone());
    });
    // SAFETY: 名字是系统的常量，`window` 是活着的 NSWindow；它在主线程发，块也只在主线程用
    let added = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidExitFullScreenNotification),
            Some(&*window.cast::<AnyObject>()),
            None,
            &done,
        )
    };
    observer.replace(Some(added));
    let _ = w.set_fullscreen(false);
    // 动画约一秒；没退成时没有通知
    after(Duration::from_secs(5), left);
}

/// 带到前面。
pub fn present(w: &WebviewWindow, _: Option<&str>) {
    CLOSE.store(false, Ordering::Relaxed);
    // 用 Cmd+H 藏起来的整个程序也要叫回来
    let _ = w.app_handle().show();
    let _ = w.show();
    let _ = w.unminimize();
    let _ = w.set_focus();
}

/// 有 Dock，总找得到，不用问。
pub fn ask_to_close(w: &WebviewWindow, _: Tell, _: Option<bool>) {
    hide(w);
}

pub fn show_minimized(w: &WebviewWindow) {
    let _ = w.minimize();
}

/// 指明用访达：文件夹的名字像程序（`.app`）时也不会运行它。
pub fn open_folder(dir: &Path) -> Result<(), String> {
    let done = std::process::Command::new("/usr/bin/open")
        .args(["-a", "Finder"])
        .arg(dir)
        .status();
    opened(done)
}

/// 用默认的浏览器打开。
pub fn open_page(url: &str) -> Result<(), String> {
    opened(
        std::process::Command::new("/usr/bin/open")
            .arg(url)
            .status(),
    )
}

fn opened(done: std::io::Result<std::process::ExitStatus>) -> Result<(), String> {
    match done {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(s.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn downloads() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Downloads"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(key: Key, title: &str) -> Do {
        Do::Show {
            key,
            title: title.into(),
            body: String::new(),
            page: "p".into(),
            stay: true,
        }
    }

    #[test]
    fn waiting_for_permission_does_not_pile_up_old_notices() {
        let (a, b) = (Key::Waiting(1), Key::MoreWaiting);
        let update = Do::Update {
            key: b.clone(),
            title: "3 个".into(),
            body: String::new(),
            page: "p".into(),
        };
        let all = vec![
            show(a.clone(), "一个"),
            show(b.clone(), "2 个"),
            update.clone(),
            Do::Close(a.clone()),
        ];
        assert_eq!(settle(all), [show(b, "3 个"), Do::Close(a.clone())]);
        // 早先弹出的，照样更新、收回
        let old = vec![update, Do::Close(a)];
        assert_eq!(settle(old.clone()), old);
    }

    #[test]
    fn the_menu_bar_icon_is_only_a_shape() {
        let rgba = [
            [0x1d, 0x5c, 0x4a, 0xff],
            [0xff, 0xff, 0xff, 0xff],
            [0x9f, 0xe0, 0xc6, 0xff],
            [0, 0, 0, 0],
        ];
        let out = cut_out(rgba.as_flattened());
        assert_eq!(
            out.as_chunks::<4>().0,
            [[0, 0, 0, 255], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]]
        );
    }
}
