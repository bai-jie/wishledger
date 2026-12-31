//! 桌面版：一个窗口显示网页界面，关掉后留在托盘（Mac 上是菜单栏）里，有请求等批准时发系统通知。
//!
//! 界面和常驻进程都是原来的（`wishledger`，和这个程序放在一起）。网页拿不到桌面版的任何接口：
//! 没有 Tauri 的命令，也没有给它权限；窗口只能停在常驻进程的地址上（`pages.rs`）。

mod autostart;
#[path = "../../core/src/core_dump.rs"]
#[allow(dead_code)]
mod core_dump;
mod notices;
#[cfg_attr(target_os = "linux", allow(dead_code))]
mod once;
mod pages;
#[path = "../../cli/src/places.rs"]
mod places;
mod received;
mod server;
mod shell;
/// 和系统打交道的部分，各系统的接口一样。
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "mac.rs")]
mod sys;
#[path = "../../core/src/version.rs"]
mod version;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::channel,
    },
};

use clap::Parser;
use tauri::{RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent, webview::DownloadEvent};

use autostart::Entry;
use once::Ask;
use pages::Go;
use shell::{Event, Shared, Shell, Status, Tell};
use sys::Instance;

/// wishledger 的桌面版
#[derive(Parser)]
#[command(name = "wishledger-desktop", version = version::version())]
struct Args {
    /// 打开这个应用文件：先看里面有什么，不会直接装
    #[arg(conflicts_with_all = ["hidden", "autostart"])]
    file: Option<PathBuf>,
    /// 数据目录（账本、应用、设置）
    #[arg(long, env = "WISHLEDGER_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// `~` 指哪里，默认是个人文件夹；试用时可以指到临时目录
    #[arg(long, env = "WISHLEDGER_HOME")]
    home: Option<PathBuf>,
    /// wishledger 程序在哪里，默认和这个程序在同一个目录
    #[arg(long)]
    wishledger: Option<PathBuf>,
    /// 只留在托盘里，不打开窗口。登录后自动启动时用
    #[arg(long)]
    hidden: bool,
    /// 打开（on）或关掉（off）登录后自动启动，然后退出；也可以在托盘菜单里点
    #[arg(long, value_name = "on|off", value_parser = ["on", "off"], conflicts_with = "hidden")]
    autostart: Option<String>,
}

/// 解开路上的符号链接；还不存在的部分照原样接上。
fn real(p: &Path) -> PathBuf {
    match (p.canonicalize(), p.parent(), p.file_name()) {
        (Ok(p), ..) => p,
        (Err(_), Some(up), Some(name)) => real(up).join(name),
        _ => p.to_path_buf(),
    }
}

/// 同一个数据目录只开一个，不管参数怎么写。
fn which(a: &Args) -> String {
    match places::places(a.data_dir.as_deref(), a.home.as_deref()) {
        Ok((data, _)) => real(&data).display().to_string(),
        // 打不开的原因由 wishledger 说，显示在窗口里
        Err(_) => format!("{:?} {:?}", a.data_dir, a.home),
    }
}

/// 默认的数据目录。
fn default_data_dir() -> Option<String> {
    Some(
        real(&places::places(None, None).ok()?.0)
            .display()
            .to_string(),
    )
}

fn text(p: PathBuf) -> Result<String, String> {
    let s = p.into_os_string().into_string();
    s.map_err(|_| "路径不是有效的文字".into())
}

fn run(a: Args) -> Result<(), String> {
    let (which, hidden) = (which(&a), a.hidden);
    let file = (a.file.as_ref().map(std::path::absolute).transpose()).map_err(|e| e.to_string())?;
    let want = match hidden {
        true => Ask::Nothing,
        false => Ask::Show(file.clone()),
    };
    let mut own = vec![];
    if let Some(p) = &a.wishledger {
        let p = std::path::absolute(p).map_err(|e| e.to_string())?;
        own = vec!["--wishledger".to_string(), text(p)?];
    }
    let program = match a.wishledger {
        Some(p) => std::path::absolute(p).map_err(|e| e.to_string())?,
        None => std::env::current_exe()
            .map_err(|e| format!("不知道自己在哪里：{e}"))?
            .with_file_name("wishledger"),
    };
    let mut args = vec![];
    for (name, path) in [("--data-dir", a.data_dir), ("--home", a.home)] {
        if let Some(p) = path {
            let p = std::path::absolute(p).map_err(|e| e.to_string())?;
            args.extend([name.into(), text(p)?]);
        }
    }
    let other = (default_data_dir().as_ref() != Some(&which))
        .then(|| (which.as_str(), once::number(&which)));
    let autostart = Entry::new(other, [&args[..], &own].concat());
    if let Some(on) = a.autostart {
        let on = on == "on";
        let a = autostart?;
        if on {
            server::may_autostart(&program, &args, a.program())?;
        }
        a.set(on)?;
        println!("登录后自动启动：{}", if on { "打开了" } else { "关掉了" });
        return Ok(());
    }
    let autostart = autostart
        .map_err(|e| eprintln!("设不了登录后自动启动：{e}"))
        .ok();

    let shared = Arc::new(Shared::default());
    let (send, events) = channel();
    let send = Mutex::new(send);
    let quitting = Arc::new(AtomicBool::new(false));
    let (quits, ending) = (quitting.clone(), shared.clone());
    let tell: Tell = Arc::new(move |e| {
        let quit = matches!(e, Event::Quit);
        if quit {
            quits.store(true, Ordering::Relaxed);
        }
        let sent = send.lock().unwrap_or_else(|e| e.into_inner()).send(e);
        // 总管崩溃了，没有人收尾：直接退出，常驻进程会自己跟着停
        if quit && sent.is_err() && !ending.done.load(Ordering::Relaxed) {
            std::process::exit(1);
        }
    });
    let hold = match sys::instance(&which, tell.clone(), quitting, &want)? {
        Instance::First(c) => c,
        Instance::Already => return Ok(()),
    };
    if let Some(f) = file {
        tell(Event::File(f));
    }

    let page = shared.clone();
    let app = sys::builder(hidden)
        .register_uri_scheme_protocol(pages::SCHEME, move |_, _| {
            tauri::http::Response::builder()
                .header("content-type", "text/html; charset=utf-8")
                .header("content-security-policy", pages::CSP)
                .header("cache-control", "no-store")
                .body(page.page.lock().unwrap().clone().into_bytes())
                .expect("头都是固定的")
        })
        .build(tauri::generate_context!())
        .map_err(|e| format!("打不开窗口：{e}"))?;

    sys::prepare(&app, &tell)?;
    window(&app, &shared, &tell, !hidden).map_err(|e| format!("打不开窗口：{e}"))?;
    let tray = sys::tray(&app, tell.clone());
    let shell = Shell {
        app: app.handle().clone(),
        shared: shared.clone(),
        tell: tell.clone(),
        program,
        args,
        tray: tray.map_err(|e| eprintln!("没有托盘：{e}")).ok(),
        notifier: sys::notifier(hold, tell.clone()),
        server: None,
        status: Status::Starting { own: true },
        notices: Default::default(),
        turn: 0,
        asks: Default::default(),
        no_address: false,
        upgrade: None,
        restarts: Default::default(),
        place: Default::default(),
        title: String::new(),
        waiting: 0,
        logged_in_at: None,
        no_tray_since: None,
        told_stopped: false,
        autostart,
        hidden,
        ready: false,
        received: Default::default(),
    };
    std::thread::spawn(move || shell.run(events));
    shell::quit_on_signals(&tell);
    app.run(move |_, e| {
        sys::on_run_event(&e, &tell);
        // 窗口都没了也不退出，由总管决定
        if let RunEvent::ExitRequested { api, .. } = e
            && !shared.done.load(Ordering::Relaxed)
        {
            api.prevent_exit();
        }
    });
    Ok(())
}

fn window(app: &tauri::App, shared: &Arc<Shared>, tell: &Tell, visible: bool) -> tauri::Result<()> {
    let own = pages::OWN.parse().expect("固定的");
    let (go, save, shown) = (shared.clone(), shared.clone(), shared.clone());
    let (on_go, on_load, on_title, on_save, on_close) = (
        tell.clone(),
        tell.clone(),
        tell.clone(),
        tell.clone(),
        tell.clone(),
    );
    // macOS 存完后不说存到了哪里。可能同时存几个
    let saved_to = Mutex::new(HashMap::new());
    let w = WebviewWindowBuilder::new(app, shell::WINDOW, WebviewUrl::External(own))
        .title(pages::title(0))
        .inner_size(1100.0, 800.0)
        .min_inner_size(360.0, 400.0)
        .visible(visible)
        // 登录只留在内存里
        .incognito(true)
        // 界面看到它才显示“打开文件夹”
        .initialization_script("window.wishledgerDesktop = true")
        .devtools(cfg!(debug_assertions))
        .on_navigation(move |u| match go.check(u) {
            Go::Yes => true,
            Go::No => false,
            Go::Retry => {
                on_go(Event::Retry);
                false
            }
            Go::Quit => {
                on_go(Event::Quit);
                false
            }
            Go::Folder => {
                on_go(Event::Folder);
                false
            }
            Go::Release(name) => {
                on_go(Event::Release(name));
                false
            }
            Go::Download(p) => {
                on_go(Event::Download(p));
                false
            }
        })
        // 拖进来的文件由网页自己接
        .disable_drag_drop_handler()
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        // 只有整个窗口换了页才会来，框里的不会
        .on_page_load(move |_, p| {
            let there = pages::is_there(p.url(), shown.origin().as_deref());
            shown.there.store(there, Ordering::Relaxed);
            if p.event() == tauri::webview::PageLoadEvent::Finished {
                on_load(Event::Loaded(p.url().clone()));
            }
        })
        .on_document_title_changed(move |_, t| on_title(Event::Title(t)))
        .on_download(move |_, d| {
            match d {
                // 默认位置里重名的已经加了编号
                DownloadEvent::Requested { url, destination } => {
                    if !pages::may_save(&url, save.origin().as_deref()) {
                        return false;
                    }
                    let (downloads, home) = (sys::downloads(), std::env::home_dir());
                    match pages::save_to(destination, downloads.as_deref(), home.as_deref()) {
                        Some(to) => {
                            saved_to.lock().unwrap().insert(url, to.clone());
                            *destination = to;
                        }
                        None => {
                            on_save(Event::Saved(None));
                            return false;
                        }
                    }
                }
                DownloadEvent::Finished { url, path, success } => {
                    let known = saved_to.lock().unwrap().remove(&url);
                    let path = path.or(known);
                    on_save(Event::Saved(path.filter(|_| success)));
                }
                _ => {}
            }
            true
        })
        .build()?;
    w.on_window_event(move |e| {
        if let WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            on_close(Event::Close);
        }
    });
    Ok(())
}

fn main() -> ExitCode {
    // 内存里有界面的内容；WebKit 的子进程也跟着不留
    let keep = std::env::var_os(core_dump::KEEP).is_some_and(|v| v == "1");
    if !keep && let Err(e) = core_dump::turn_off() {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_data_dir_is_found_however_it_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let at = |data: Option<PathBuf>, home: &Path| {
            which(&Args {
                file: None,
                data_dir: data,
                home: Some(home.into()),
                wishledger: None,
                hidden: false,
                autostart: None,
            })
        };
        let default = at(None, &home);
        assert!(default.starts_with(home.to_str().unwrap()));
        // 还没有建时，和建了之后一样
        std::fs::create_dir_all(&default).unwrap();
        assert_eq!(at(None, &home), default);
        let link = home.join("link");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        assert_eq!(at(None, &link), default);
        assert_eq!(at(Some((&default).into()), &link), default);
        // `~` 不同，数据目录相同，也是同一个
        let other = home.join("other");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(at(Some((&default).into()), &other), default);
        assert_ne!(at(None, &other), default);
    }
}
