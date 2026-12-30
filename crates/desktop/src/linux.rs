//! Linux 上和桌面打交道的部分：系统通知、托盘、只开一个、把窗口带到前面。都走会话的 D-Bus。

use std::{
    cell::Cell,
    collections::HashMap,
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use gtk::{glib::translate::ToGlibPtr, prelude::*};
use ksni::blocking::{Handle, TrayMethods};
use tauri::{WebviewWindow, async_runtime::block_on};
use zbus::{Connection, Proxy, Variant, connection::Builder};

use crate::{
    autostart::Autostart,
    notices::{Do, Key, markup},
    once::{self, Ask},
    shell::{Event, Tell},
};

/// 说给用户听的：窗口关掉后留在哪里、点哪里再打开、怎么退出。
pub const PLACE: &str = "托盘";
pub const ICON: &str = "托盘里的图标";
pub const LEAVE: &str = "要退出，右键点它";
/// 窗口关掉后，任务栏里就没有它了。
pub const HAS_DOCK: bool = false;

/// 也是 .desktop 文件和图标的名字。
const NAME: &str = "wishledger-desktop";

// ---------- 只开一个 ----------

const PATH: &str = "/io/github/wishledger/wishledger";

/// 同一个数据目录只开一个，所以名字里带上它。
fn bus_name(which: &str) -> String {
    format!("io.github.wishledger.wishledger.d{}", once::key(which))
}

struct Service {
    tell: Tell,
    /// 正在退出：再打开的要等它退完，自己开一个
    quitting: Arc<AtomicBool>,
}

#[zbus::interface(name = "io.github.wishledger.wishledger.Desktop")]
impl Service {
    /// 把窗口带到前面。`token` 是桌面给启动者的，凭它才能到前面。
    /// `file`：要打开的文件，绝对路径；没有就是空的。
    fn open(&self, token: String, file: Vec<u8>) -> zbus::fdo::Result<()> {
        if self.quitting.load(Ordering::Relaxed) {
            return Err(zbus::fdo::Error::Failed("正在退出".into()));
        }
        (self.tell)(Event::Open {
            page: None,
            token: (!token.is_empty()).then_some(token),
        });
        if !file.is_empty() {
            (self.tell)(Event::File(OsString::from_vec(file).into()));
        }
        Ok(())
    }
    /// 登录后自动启动的来问：在退出的话，要等它退完自己开一个。
    fn quitting(&self) -> bool {
        self.quitting.load(Ordering::Relaxed)
    }
}

/// 留着它，名字才一直占着；通知也从这里发。
pub type Hold = Connection;

pub enum Instance {
    First(Hold),
    /// 已经开着，叫它到前面了
    Already,
}

/// 已经开着的那个退出时，最多等它多久：比 `shell.rs` 的 `QUIT` 长。
const WAIT: Duration = Duration::from_secs(40);

/// `which`：是哪个数据目录。`want`：已经开着时，要它做什么。
pub fn instance(
    which: &str,
    tell: Tell,
    quitting: Arc<AtomicBool>,
    want: &Ask,
) -> Result<Instance, String> {
    let name = bus_name(which);
    let token = std::env::var("XDG_ACTIVATION_TOKEN")
        .or_else(|_| std::env::var("DESKTOP_STARTUP_ID"))
        .unwrap_or_default();
    let until = Instant::now() + WAIT;
    loop {
        let made = Builder::session()
            .serve_at(
                PATH,
                Service {
                    tell: tell.clone(),
                    quitting: quitting.clone(),
                },
            )
            .name(name.as_str())
            .method_timeout(Duration::from_secs(30))
            // 默认会把名字从先开的那个手里抢过来
            .allow_name_replacements(false)
            .replace_existing_names(false)
            .build();
        match block_on(made) {
            Ok(c) => return Ok(Instance::First(c)),
            Err(zbus::Error::NameTaken) => {}
            Err(e) => return Err(format!("连不上桌面的 D-Bus：{e}")),
        }
        let asked = block_on(async {
            let c = Builder::session()
                .method_timeout(Duration::from_secs(5))
                .build()
                .await?;
            let p = Proxy::new(
                &c,
                name.as_str(),
                PATH,
                "io.github.wishledger.wishledger.Desktop",
            )
            .await?;
            if let Ask::Show(file) = want {
                let file = file.as_ref().map_or(&[][..], |f| f.as_os_str().as_bytes());
                return p.call::<_, _, ()>("Open", &(&token, file)).await;
            }
            match p.call("Quitting", &()).await? {
                false => Ok(()),
                true => Err(zbus::Error::Failure("正在退出".into())),
            }
        });
        match asked {
            Ok(()) => return Ok(Instance::Already),
            // 它刚好在退出：等它让出名字
            Err(e) if Instant::now() > until => {
                return Err(format!("已经开着的那个没有反应：{e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

// ---------- 系统通知 ----------

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";

/// 弹出来的：桌面给的编号、是哪一条、点了去哪一页。
type Shown = Arc<Mutex<HashMap<u32, (Key, String)>>>;

/// 在自己的线程里发：通知服务可能很久才答复，或者根本没有，不能让窗口等它。
pub fn notifier(c: Hold, tell: Tell) -> Sender<Do> {
    let (send, todo) = channel();
    std::thread::spawn(move || {
        let mut n = None;
        for d in todo {
            let sent = match &n {
                Some(_) => Ok(()),
                // 上次没连上的再试一次
                None => Notifier::new(&c, tell.clone()).map(|new| n = Some(new)),
            };
            let sent = sent.and_then(|()| n.as_ref().map_or(Ok(()), |n| n.act(d)));
            if let Err(e) = sent {
                eprintln!("通知没有发出去：{e}");
            }
        }
    });
    send
}

struct Notifier {
    proxy: Proxy<'static>,
    shown: Shown,
    markup: bool,
}

impl Notifier {
    fn new(c: &Connection, tell: Tell) -> zbus::Result<Self> {
        let path = "/org/freedesktop/Notifications";
        let (proxy, can, mut signals, mut owners) = block_on(async {
            let p = Proxy::new_owned(c.clone(), NOTIFICATIONS, path, NOTIFICATIONS).await?;
            // 没有通知服务时这里就会出错
            let can: Vec<String> = p.call("GetCapabilities", &()).await?;
            let signals = p.receive_all_signals().await?;
            let owners = p.receive_owner_changed().await?;
            zbus::Result::Ok((p, can, signals, owners))
        })?;
        let markup = can.iter().any(|c| c == "body-markup");
        let shown = Shown::default();
        let map = shown.clone();
        // 通知服务重启后，原来的编号都不算了，可能已经是别的程序的
        tauri::async_runtime::spawn(async move {
            while owners.next().await.is_some() {
                lock(&map).clear();
            }
        });
        let map = shown.clone();
        tauri::async_runtime::spawn(async move {
            let mut tokens: HashMap<u32, String> = HashMap::new();
            while let Some(m) = signals.next().await {
                let header = m.header();
                let Some(member) = header.member() else {
                    continue;
                };
                let body = m.body();
                match member.as_str() {
                    // 在 ActionInvoked 之前发来
                    "ActivationToken" => {
                        if let Ok((id, token)) = body.deserialize::<(u32, String)>()
                            && lock(&map).contains_key(&id)
                        {
                            tokens.insert(id, token);
                        }
                    }
                    "ActionInvoked" => {
                        let Ok((id, _)) = body.deserialize::<(u32, String)>() else {
                            continue;
                        };
                        // 信号里也有别的程序的通知
                        let page = lock(&map).get(&id).map(|(_, p)| p.clone());
                        if let Some(page) = page {
                            tell(Event::Open {
                                page: Some(page),
                                token: tokens.remove(&id),
                            });
                        }
                    }
                    "NotificationClosed" => {
                        if let Ok((id, _)) = body.deserialize::<(u32, u32)>() {
                            lock(&map).remove(&id);
                            tokens.remove(&id);
                        }
                    }
                    _ => {}
                }
            }
        });
        Ok(Self {
            proxy,
            shown,
            markup,
        })
    }

    fn id(&self, key: &Key) -> Option<u32> {
        let all = lock(&self.shown);
        all.iter().find(|(_, (k, _))| k == key).map(|(id, _)| *id)
    }

    fn act(&self, d: Do) -> zbus::Result<()> {
        match d {
            Do::Close(key) => match self.id(&key) {
                Some(id) => block_on(self.proxy.call("CloseNotification", &(id,))),
                None => Ok(()),
            },
            Do::Update {
                key,
                title,
                body,
                page,
            } => match self.id(&key) {
                Some(id) => self.show(id, key, title, body, page, true, true),
                None => Ok(()),
            },
            Do::Show {
                key,
                title,
                body,
                page,
                stay,
            } => {
                let old = self.id(&key).unwrap_or(0);
                self.show(old, key, title, body, page, stay, false)
            }
        }
    }

    /// `old`：换掉哪一条，0 是新的。
    #[allow(clippy::too_many_arguments)]
    fn show(
        &self,
        old: u32,
        key: Key,
        title: String,
        body: String,
        page: String,
        stay: bool,
        quiet: bool,
    ) -> zbus::Result<()> {
        let body = match self.markup {
            true => markup(&body),
            false => body,
        };
        let mut hints = HashMap::from([("desktop-entry", Variant::from(NAME))]);
        if quiet {
            hints.insert("suppress-sound", Variant::from(true));
        }
        // 0：不自动消失；-1：由桌面决定
        let time = if stay { 0 } else { -1 };
        // default 是点通知本身
        let actions = ["default", "打开", "open", "查看"];
        let actions = if stay { &actions[..] } else { &actions[..2] };
        let all = ("wishledger", old, NAME, title, body, actions, hints, time);
        let id = block_on(self.proxy.call("Notify", &all))?;
        lock(&self.shown).insert(id, (key, page));
        Ok(())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- 托盘 ----------

/// 托盘上显示的。
#[derive(Clone, Default, PartialEq)]
pub struct Shows {
    pub waiting: usize,
    /// 一句话的状态
    pub status: String,
    /// “退出”后面补一句会怎样
    pub quit: String,
    /// 登录后自动启动；没有的是设不了
    pub autostart: Option<Autostart>,
}

pub struct Tray {
    tell: Tell,
    shows: Shows,
    /// 平常的，和有请求等批准时的
    icons: [ksni::Icon; 2],
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        NAME.into()
    }
    fn title(&self) -> String {
        "wishledger".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.icons[usize::from(self.shows.waiting > 0)].clone()]
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "wishledger".into(),
            description: self.shows.status.clone(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        (self.tell)(Event::Open { page: None, token });
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, StandardItem};
        let status = StandardItem {
            label: self.shows.status.clone(),
            enabled: self.shows.waiting > 0,
            activate: Box::new(|t: &mut Self, token| {
                let page = Some("approvals".into());
                (t.tell)(Event::Open { page, token });
            }),
            ..Default::default()
        };
        let open = StandardItem {
            label: "打开".into(),
            activate: Box::new(|t: &mut Self, token| (t.tell)(Event::Open { page: None, token })),
            ..Default::default()
        };
        let quit = StandardItem {
            label: format!("退出{}", self.shows.quit),
            activate: Box::new(|t: &mut Self, _| (t.tell)(Event::Quit)),
            ..Default::default()
        };
        let mut all = vec![status.into(), open.into(), ksni::MenuItem::Separator];
        if let Some(a) = &self.shows.autostart {
            let on = *a != Autostart::Off;
            let item = CheckmarkItem {
                label: autostart_label(a),
                checked: on,
                activate: Box::new(move |t: &mut Self, _| (t.tell)(Event::Autostart(!on))),
                ..Default::default()
            };
            all.push(item.into());
        }
        all.push(quit.into());
        all
    }
    fn tray_available(&self) {
        (self.tell)(Event::Tray(true));
    }
    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        (self.tell)(Event::Tray(false));
        // 桌面重新启动后还会有
        true
    }
}

pub type TrayHandle = Handle<Tray>;

const AUTOSTART: &str = "登录后自动启动";

fn autostart_label(a: &Autostart) -> String {
    match a {
        Autostart::Foreign => format!("{AUTOSTART}（不是在这里设的）"),
        // 菜单里单个下划线是快捷键
        Autostart::Other(p) => format!(
            "{AUTOSTART}（启动的是 {}）",
            p.display().to_string().replace('_', "__")
        ),
        _ => AUTOSTART.into(),
    }
}

/// 现在没有托盘也留着，出现了就用上。
pub fn tray(app: &tauri::App, tell: Tell) -> Result<TrayHandle, String> {
    let icon = app.default_window_icon().ok_or("没有图标")?;
    let argb = |dot: bool| ksni::Icon {
        width: icon.width() as i32,
        height: icon.height() as i32,
        data: argb(icon.rgba(), icon.width() as usize, dot),
    };
    Tray {
        tell,
        shows: Shows::default(),
        icons: [argb(false), argb(true)],
    }
    .assume_sni_available(true)
    .spawn()
    .map_err(|e| e.to_string())
}

pub fn update(tray: &TrayHandle, shows: Shows) {
    tray.update(|t| t.shows = shows);
}

pub fn remove(tray: &TrayHandle) {
    tray.shutdown().wait();
}

/// 换成托盘要的字节顺序；`dot`：右下角加一个点，表示有请求等批准。
fn argb(rgba: &[u8], width: usize, dot: bool) -> Vec<u8> {
    let radius = width as f64 * 0.24;
    let center = width as f64 - radius;
    let mut out = Vec::with_capacity(rgba.len());
    for (i, [r, g, b, a]) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = ((i % width) as f64 + 0.5, (i / width) as f64 + 0.5);
        let inside = dot && (x - center).hypot(y - center) < radius;
        let [r, g, b, a] = match inside {
            true => [0xe8, 0x6a, 0x17, 0xff],
            false => [*r, *g, *b, *a],
        };
        out.extend([a, r, g, b]);
    }
    out
}

// ---------- 窗口 ----------

/// 开窗口之前调用。没有桌面的字体设置时（Wayland 上常见），GDK 的分辨率是 -1，
/// WebKit 照用，页面会缩成一条。
pub fn prepare(_: &tauri::App, _: &Tell) -> Result<(), String> {
    if let (Some(screen), Some(settings)) = (gtk::gdk::Screen::default(), gtk::Settings::default())
        && screen.resolution() <= 0.0
    {
        let dpi = f64::from(settings.gtk_xft_dpi()) / 1024.0;
        screen.set_resolution(if dpi > 0.0 { dpi } else { 96.0 });
    }
    Ok(())
}

pub fn builder(_hidden: bool) -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
}

pub fn on_run_event(_: &tauri::RunEvent, _: &Tell) {}

/// 事情都做完了，真的退出。
pub fn exit(app: &tauri::AppHandle) {
    app.exit(0);
}

pub fn hide(w: &WebviewWindow) {
    let _ = w.hide();
}

/// 带到前面。
pub fn present(w: &WebviewWindow, token: Option<&str>) {
    if let Ok(w) = w.gtk_window() {
        bring_forward(&w, token);
    }
}

fn bring_forward(w: &gtk::ApplicationWindow, token: Option<&str>) {
    let display = WidgetExt::display(w);
    let wayland = display.type_().name() == "GdkWaylandDisplay";
    match token {
        Some(token) => {
            // X11 上从这里读
            w.set_startup_id(token);
            if wayland && let Ok(token) = std::ffi::CString::new(token) {
                let d: *mut gtk::gdk::ffi::GdkDisplay = display.to_glib_none().0;
                // SAFETY: 刚核对过是 Wayland 的；它会把字符串复制一份
                unsafe {
                    gdk_wayland_sys::gdk_wayland_display_set_startup_notification_id(
                        d.cast(),
                        token.as_ptr(),
                    );
                }
            }
        }
        // Wayland 上没有 token（如从终端启动）时，桌面不让最小化的窗口回来：重新开一次这个窗口
        None if wayland && !w.is_active() => w.hide(),
        None => {}
    }
    // 启动时没有显示过的话，窗口里面的部件也还没有显示
    w.show_all();
    w.deiconify();
    w.present();
}

/// 登录后自动启动，却没有托盘：开着窗口但最小化，任务栏里找得到，也不挡着别的。
pub fn show_minimized(w: &WebviewWindow) {
    if let Ok(w) = w.gtk_window() {
        show_iconified(&w);
    }
}

fn show_iconified(w: &gtk::ApplicationWindow) {
    // X11 上要在显示之前说，Wayland 上要等窗口显示了才说得了
    w.iconify();
    w.show_all();
    w.iconify();
}

/// 没有托盘时关窗口：问一声，免得程序还在却找不到。
/// `autostart`：登录后自动启动现在开着没有；没有托盘菜单，就在这里设。
pub fn ask_to_close(w: &WebviewWindow, tell: Tell, autostart: Option<bool>) {
    let Ok(w) = w.gtk_window() else { return };
    // 只在 GTK 的线程里用
    thread_local!(static ASKING: Cell<bool> = const { Cell::new(false) });
    if ASKING.replace(true) {
        return;
    }
    use gtk::{ButtonsType, CheckButton, DialogFlags, MessageDialog, MessageType, ResponseType};
    let d = MessageDialog::new(
        Some(&w),
        DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
        MessageType::Question,
        ButtonsType::None,
        "应用还要接着定时运行吗？",
    );
    d.set_secondary_text(Some(
        "这个桌面没有托盘。最小化后窗口还在任务栏里，应用照常运行；退出后应用不再定时运行。",
    ));
    d.add_button("取消", ResponseType::Cancel);
    d.add_button("退出", ResponseType::Close);
    d.add_button("最小化", ResponseType::Accept);
    d.set_default_response(ResponseType::Accept);
    let check = autostart.map(|on| {
        let c = CheckButton::with_label(AUTOSTART);
        c.set_active(on);
        c.set_halign(gtk::Align::Center);
        d.content_area().add(&c);
        c
    });
    d.connect_destroy(|_| ASKING.set(false));
    d.connect_response(move |d, r| {
        let now = check.as_ref().map(|c| c.is_active());
        if let Some(now) = now
            && Some(now) != autostart
            && matches!(r, ResponseType::Accept | ResponseType::Close)
        {
            tell(Event::Autostart(now));
        }
        d.close();
        match r {
            ResponseType::Accept => w.iconify(),
            ResponseType::Close => tell(Event::Quit),
            _ => {}
        }
    });
    d.show_all();
}

/// 用默认的文件管理器打开。
pub fn open_folder(dir: &Path) -> Result<(), String> {
    use gtk::{gio, prelude::FileExt};
    gio::AppInfo::launch_default_for_uri(
        &gio::File::for_path(dir).uri(),
        gio::AppLaunchContext::NONE,
    )
    .map_err(|e| e.to_string())
}

/// 用默认的浏览器打开。
pub fn open_page(url: &str) -> Result<(), String> {
    gtk::gio::AppInfo::launch_default_for_uri(url, gtk::gio::AppLaunchContext::NONE)
        .map_err(|e| e.to_string())
}

/// 桌面设置的“下载”文件夹。
pub fn downloads() -> Option<PathBuf> {
    gtk::glib::user_special_dir(gtk::glib::UserDirectory::Downloads)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_data_dir_has_its_own_name() {
        let (a, b) = (bus_name("/a"), bus_name("/b"));
        assert_ne!(a, b);
        assert_eq!(a, bus_name("/a"));
        assert!(zbus::names::WellKnownName::try_from(a).is_ok());
    }

    /// 要有会话的 D-Bus；没有的机器上什么也不检查。
    #[test]
    fn the_second_one_only_calls_the_first() {
        if block_on(Connection::session()).is_err() {
            return eprintln!("没有 D-Bus，跳过");
        }
        let which = format!("test {}", std::process::id());
        let (send, events) = std::sync::mpsc::channel();
        let send = Mutex::new(send);
        let tell: Tell = Arc::new(move |e| {
            let _ = lock(&send).send(e);
        });
        let open = |tell: Tell| instance(&which, tell, Arc::default(), &Ask::Show(None));
        let quitting = Arc::new(AtomicBool::new(false));
        let first = instance(&which, tell.clone(), quitting.clone(), &Ask::Show(None)).unwrap();
        assert!(matches!(first, Instance::First(_)));
        for _ in 0..2 {
            let again = open(Arc::new(|_| panic!())).unwrap();
            assert!(matches!(again, Instance::Already));
            let e = events.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(e, Event::Open { page: None, .. }));
        }
        // 带着文件的
        let file = PathBuf::from("/下载/甲.wishledger");
        let want = Ask::Show(Some(file.clone()));
        let again = instance(&which, tell.clone(), Arc::default(), &want);
        assert!(matches!(again, Ok(Instance::Already)));
        let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(next(), Event::Open { .. }));
        assert!(matches!(next(), Event::File(f) if f == file));
        // 登录时自动启动的，不打扰已经开着的
        let again = instance(&which, tell.clone(), Arc::default(), &Ask::Nothing);
        assert!(matches!(again, Ok(Instance::Already)));
        assert!(events.try_recv().is_err());
        // 正在退出时不答应，等它退完自己开
        quitting.store(true, Ordering::Relaxed);
        std::thread::scope(|s| {
            // 自动启动的也一样
            let next = s.spawn(|| instance(&which, tell.clone(), Arc::default(), &Ask::Nothing));
            std::thread::sleep(Duration::from_millis(500));
            assert!(!next.is_finished());
            drop(first);
            assert!(matches!(next.join().unwrap(), Ok(Instance::First(_))));
        });
        assert!(events.try_recv().is_err());
    }

    /// 要有显示器（如 xvfb-run）；没有的机器上什么也不检查。
    #[test]
    fn a_window_that_started_hidden_is_not_empty() {
        if gtk::init().is_err() {
            return eprintln!("没有显示器，跳过");
        }
        // 和 tao 不显示窗口时一样：里面的部件都没有显示过
        let hidden = || {
            let w = gtk::ApplicationWindow::builder().build();
            let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
            w.add(&inside);
            (w, inside)
        };
        for show in [|w: &_| bring_forward(w, None), show_iconified] {
            let (w, inside) = hidden();
            show(&w);
            assert!(w.is_visible() && inside.is_mapped());
        }
    }

    #[test]
    fn the_dot_is_in_the_corner() {
        let rgba = [1, 2, 3, 4].repeat(100);
        let plain = argb(&rgba, 10, false);
        assert_eq!(plain, [4, 1, 2, 3].repeat(100));
        let dot = argb(&rgba, 10, true);
        assert_eq!(dot[..4], [4, 1, 2, 3]);
        let at = (7 * 10 + 7) * 4;
        assert_eq!(dot[at..at + 4], [0xff, 0xe8, 0x6a, 0x17]);
    }
}
