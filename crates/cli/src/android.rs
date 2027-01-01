//! 给安卓版的外壳（`android/`）用的：自己就是核心，经标准输入输出和外壳说话，一行一条 JSON。
//!
//! 不开端口也不建 socket：能写进这个管道的只有启动它的 app。标准输入关闭就退出，先等运行做完。
//!
//! 外壳说的（[`Ask`]）：
//! - `{"page": {"id": 1, "path": "/main.js"}}` 页面要一个文件
//! - `{"call": {"id": 2, "path": "/api/status", "body": "{}"}}` 页面的一个请求
//! - 这两样加上 `"device": "设备公钥"`：是打开着那台设备的窗口要的，外壳按窗口说，不信页面
//! - `{"look": {"id": 3, "device": "设备公钥"}}` 那台设备现在怎样，写在那个窗口最上面
//! - `{"now": {"files": true, "looking": false, "visible": true, "keep": false, "reachable": true, "pops": true}}` 手机上现在怎样；第一行必须是它
//!
//! 回答的见 [`Say`]。每个 `id` 正好回答一次，先后不定。

use std::{
    borrow::Cow,
    io::{BufRead, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use wishledger_core::{
    OpenError, System, SystemOptions,
    builtin::trash,
    devices::DeviceKey,
    migrate::told::Upgrading,
    news::News,
    server::{answer_devices, start_watching, tell_news},
    web::{
        Web, page,
        there::{Given, Windows},
    },
};

use crate::notices::{Do, Key, Notices};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Ask {
    Page {
        id: u64,
        path: String,
        #[serde(default)]
        device: Option<DeviceKey>,
    },
    Call {
        id: u64,
        path: String,
        body: String,
        #[serde(default)]
        device: Option<DeviceKey>,
    },
    Look {
        id: u64,
        device: DeviceKey,
    },
    Now(Now),
}

#[derive(Clone, Copy, Deserialize)]
struct Now {
    /// 用户给了“所有文件访问权限”
    files: bool,
    /// 用户正看着待批准那一页
    looking: bool,
    /// 界面开着；不开着时不连别的设备，除非 `keep`
    visible: bool,
    /// 用户打开了“保持运行”：不看着时也和别的设备连着
    keep: bool,
    /// 问得到用户：界面开着，或许可发通知
    reachable: bool,
    /// 系统许可弹出通知
    pops: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Say<'a> {
    /// 数据是旧格式的，正在升级，每到一步说一次；好了才会说 `ready`
    Upgrading(&'a Upgrading),
    /// 可以用了
    Ready {},
    Reply {
        id: u64,
        status: u16,
        /// 只有页面的文件有这两项
        #[serde(skip_serializing_if = "str::is_empty")]
        kind: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        headers: Vec<(&'a str, Cow<'a, str>)>,
        body: &'a str,
        /// `body` 是 base64
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        base64: bool,
    },
    /// 弹出一条通知；`quiet` 是换掉还在的那条的字，已经没有了就不管
    Show {
        key: String,
        title: String,
        body: String,
        page: String,
        /// 待批准的
        urgent: bool,
        quiet: bool,
    },
    Close {
        key: String,
    },
    /// 有没有在做的，和下一次定时（毫秒时间戳）。有变化、外壳又说了 `now` 就说；说之前到点的都已经开始了
    State {
        busy: bool,
        next: Option<i64>,
    },
}

/// 写不出去就是外壳没了。
fn say(s: &Say) -> std::io::Result<()> {
    let mut text = serde_json::to_vec(s)?;
    text.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&text)?;
    out.flush()
}

static STOP: AtomicBool = AtomicBool::new(false);
static FILES: AtomicBool = AtomicBool::new(false);
static LOOKING: AtomicBool = AtomicBool::new(false);
static VISIBLE: AtomicBool = AtomicBool::new(false);
static KEEP: AtomicBool = AtomicBool::new(false);
static REACHABLE: AtomicBool = AtomicBool::new(false);
static POPS: AtomicBool = AtomicBool::new(false);
/// 外壳又说了手机上怎样：可能改了时间或时区，重新算下一次，再说一遍。
static AGAIN: AtomicBool = AtomicBool::new(false);
/// 收尾的运行也做完了，不会再有通知。
static OVER: AtomicBool = AtomicBool::new(false);

fn now(n: Now) {
    FILES.store(n.files, Ordering::Relaxed);
    LOOKING.store(n.looking, Ordering::Relaxed);
    VISIBLE.store(n.visible, Ordering::Relaxed);
    KEEP.store(n.keep, Ordering::Relaxed);
    REACHABLE.store(n.reachable, Ordering::Relaxed);
    POPS.store(n.pops, Ordering::Relaxed);
    AGAIN.store(true, Ordering::Relaxed);
}

/// 没有权限时系统不报错，只让文件夹看起来是空的。
fn file_access() -> Result<(), String> {
    match FILES.load(Ordering::Relaxed) {
        true => Ok(()),
        false => Err(
            "手机没有允许 wishledger 读写文件，现在看不到文件夹里有什么。到“我的 → 在手机上”打开“读写文件”再试"
                .into(),
        ),
    }
}

fn open(o: SystemOptions) -> Result<System, String> {
    // 刚退出的那个可能还在等运行做完
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match System::open(o.clone()) {
            Ok(s) => return Ok(s),
            Err(OpenError::Locked) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

pub fn run(mut o: SystemOptions) -> Result<(), String> {
    let mut lines = std::io::stdin().lock().lines();
    // 先知道有没有文件权限，再去做到点的事
    match lines.next().map(|l| l.map(|l| serde_json::from_str(&l))) {
        Some(Ok(Ok(Ask::Now(n)))) => now(n),
        _ => return Err("这是给安卓版用的，第一行要说手机上现在怎样".into()),
    }
    drop(lines);
    o.can_answer = true;
    o.notifier = Arc::new(|_| false);
    o.upgrading = Arc::new(|u| {
        let _ = say(&Say::Upgrading(u));
    });
    o.device_name = std::env::var("WISHLEDGER_DEVICE_NAME").ok();
    o.file_access = Arc::new(file_access);
    // 共享存储不支持交换两个文件
    o.swaps_files = false;
    // 也没有系统的回收站
    o.trash = trash::Bin::Missing;
    o.reachable = Arc::new(|| REACHABLE.load(Ordering::Relaxed));
    o.may_pop = Arc::new(|| POPS.load(Ordering::Relaxed));
    let system = Arc::new(open(o)?);
    // 用不着时不连别的设备，见 `keep_time`
    system.links_asleep(true);
    answer_devices(&system);
    let web = Web::inside(system.clone());
    let windows = Arc::new(Windows::new(system.clone()));
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(a) => answer(&web, &windows, a),
                Err(e) => eprintln!("看不懂外壳说的话，可能版本不同：{e}"),
            }
        }
        STOP.store(true, Ordering::Relaxed);
    });
    let s = system.clone();
    let news = std::thread::spawn(move || {
        let mut notices = Notices::default();
        let over = || OVER.load(Ordering::Relaxed);
        let _ = tell_news(&s, over, |n| {
            let all = match n {
                News::Waiting(w) => notices.waiting(&w, LOOKING.load(Ordering::Relaxed)),
                News::Notice(n) => notices.notice(n, Instant::now()).into_iter().collect(),
            };
            all.into_iter().try_for_each(tell)
        });
        // 等着的都作废了，外壳没了的话说不出去也不要紧
        let _ = notices.ended().into_iter().try_for_each(tell);
    });
    let _ = say(&Say::Ready {});
    let watchers = start_watching(&system);
    keep_time(&system);
    watchers.stop();
    system.shut_down();
    OVER.store(true, Ordering::Relaxed);
    let _ = news.join();
    Ok(())
}

/// 打开的端口这么久没有连接，切到后台就不再为它连着。
const FORWARDING: Duration = Duration::from_secs(600);

/// 到点的发出去，有变化就告诉外壳，直到要退出。
fn keep_time(system: &System) {
    let mut told = None;
    // 算下一次要查全部应用，账本没有新记录时不变；换了时区会变，隔一会儿也算一次
    let mut next: Option<(i64, Instant, Option<i64>)> = None;
    while !STOP.load(Ordering::Relaxed) {
        if AGAIN.swap(false, Ordering::Relaxed) {
            (told, next) = (None, None);
        }
        // 打开了端口的，这时用户多半在别的 app 里用着它：接着连着，也不让系统冻结
        let forwarding = system.ports_in_use(FORWARDING);
        let wanted = VISIBLE.load(Ordering::Relaxed) || KEEP.load(Ordering::Relaxed);
        system.links_asleep(!wanted && !forwarding);
        if let Err(e) = system.tick() {
            eprintln!("定时出错：{e}");
        }
        // 该看的邮箱看完以前也不能睡
        let (looking, look) = system.mail_turns();
        let busy = system.is_busy() || forwarding || looking;
        let record = system.last_record().unwrap_or_default();
        if next.is_none_or(|(at, t, _)| at != record || t.elapsed() > Duration::from_secs(60)) {
            match system.next_timer() {
                Ok(n) => next = Some((record, Instant::now(), n)),
                Err(e) => eprintln!("定时出错：{e}"),
            }
        }
        let timer = next.and_then(|(_, _, n)| n);
        let state = (busy, timer.into_iter().chain(look).min());
        if told != Some(state) {
            let (busy, next) = state;
            if say(&Say::State { busy, next }).is_err() {
                return;
            }
            told = Some(state);
        }
        for _ in 0..10 {
            if !STOP.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// 别的设备给的。
fn given(id: u64, g: &Given) {
    let (body, base64) = g.text();
    let _ = say(&Say::Reply {
        id,
        status: g.status,
        kind: g.kind,
        headers: g.headers.clone(),
        body: &body,
        base64,
    });
}

fn answer(web: &Arc<Web>, windows: &Arc<Windows>, a: Ask) {
    let reply = |id, status, kind: &str, headers, (body, base64): (&str, bool)| {
        let _ = say(&Say::Reply {
            id,
            status,
            kind,
            headers,
            body,
            base64,
        });
    };
    match a {
        Ask::Now(n) => now(n),
        // 要等那台设备，每一问另开一个线程
        Ask::Look { id, device } => {
            let windows = windows.clone();
            std::thread::spawn(move || {
                reply(id, 200, "", vec![], (&windows.look(&device), false));
            });
        }
        Ask::Page {
            id,
            path,
            device: Some(device),
        } => {
            let windows = windows.clone();
            std::thread::spawn(move || given(id, &windows.file(&device, &path)));
        }
        Ask::Call {
            id,
            path,
            body,
            device: Some(device),
        } => {
            let windows = windows.clone();
            std::thread::spawn(move || given(id, &windows.call(&device, &path, body.as_bytes())));
        }
        Ask::Page { id, path, .. } => match page(&path) {
            Some(p) => {
                let (body, base64) = p.text();
                reply(id, 200, p.kind, p.headers, (&body, base64));
            }
            None => reply(id, 404, "text/plain; charset=utf-8", vec![], ("", false)),
        },
        Ask::Call { id, path, body, .. } => {
            // 等做完最多占一两秒，别的请求不等它
            let web = web.clone();
            std::thread::spawn(move || {
                let (status, body) = web.call(&path, body.as_bytes());
                let body = std::str::from_utf8(&body).expect("回答都是 JSON");
                reply(id, status, "", vec![], (body, false));
            });
        }
    }
}

fn tell(d: Do) -> std::io::Result<()> {
    let show = |key: Key, title, body, page, quiet| {
        say(&Say::Show {
            urgent: matches!(key, Key::Waiting(_) | Key::MoreWaiting),
            key: name(&key),
            title,
            body,
            page,
            quiet,
        })
    };
    match d {
        Do::Show {
            key,
            title,
            body,
            page,
            ..
        } => show(key, title, body, page, false),
        Do::Update {
            key,
            title,
            body,
            page,
        } => show(key, title, body, page, true),
        Do::Close(key) => say(&Say::Close { key: name(&key) }),
    }
}

/// 通知的名字，同一件事用同一个。应用的通知要带上这次启动，免得换掉以前还没看的。
fn name(k: &Key) -> String {
    match k {
        Key::Waiting(id) => format!("waiting-{id}"),
        Key::MoreWaiting => "waiting".into(),
        Key::App(n) => format!("app-{}-{n}", std::process::id()),
        Key::Own(s) => (*s).into(),
    }
}
