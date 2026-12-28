//! 桌面版：一个窗口显示网页界面，关掉后留在托盘里，有请求等批准时发系统通知。
//!
//! 界面和常驻进程都是原来的（`wishledger`，和这个程序放在一起）。网页拿不到桌面版的任何接口：
//! 没有 Tauri 的命令，也没有给它权限；窗口只能停在常驻进程的地址上（`pages.rs`）。

#[path = "../../core/src/core_dump.rs"]
#[allow(dead_code)]
mod core_dump;
mod linux;
mod notices;
mod pages;
mod server;
mod shell;

use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex, atomic::Ordering, mpsc::channel},
};

use clap::Parser;
use tauri::{RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent, webview::DownloadEvent};

use linux::Instance;
use pages::Go;
use shell::{Event, Shared, Shell, Status, Tell};

/// wishledger 的桌面版
#[derive(Parser)]
#[command(name = "wishledger-desktop", version)]
struct Args {
    /// 数据目录（账本、应用、设置）
    #[arg(long, env = "WISHLEDGER_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// `~` 指哪里，默认是个人文件夹；试用时可以指到临时目录
    #[arg(long, env = "WISHLEDGER_HOME")]
    home: Option<PathBuf>,
    /// wishledger 程序在哪里，默认和这个程序在同一个目录
    #[arg(long)]
    wishledger: Option<PathBuf>,
}

fn run(a: Args) -> Result<(), String> {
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
            let p = p.into_os_string().into_string();
            args.extend([name.into(), p.map_err(|_| "路径不是有效的文字")?]);
        }
    }

    let (send, events) = channel();
    let send = Mutex::new(send);
    let tell: Tell = Arc::new(move |e| {
        let _ = send.lock().unwrap_or_else(|e| e.into_inner()).send(e);
    });
    let bus = match linux::instance(&args.join("\n"), tell.clone())? {
        Instance::First(c) => c,
        Instance::Already => return Ok(()),
    };

    let shared = Arc::new(Shared::default());
    let page = shared.clone();
    let app = tauri::Builder::default()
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

    linux::fix_resolution();
    window(&app, &shared, &tell).map_err(|e| format!("打不开窗口：{e}"))?;
    let icon = app.default_window_icon().ok_or("没有图标")?;
    let tray = linux::tray(tell.clone(), icon);
    let notifier = linux::Notifier::new(&bus, tell.clone());
    let shell = Shell {
        app: app.handle().clone(),
        shared: shared.clone(),
        tell: tell.clone(),
        program,
        args,
        tray: tray.map_err(|e| eprintln!("没有托盘：{e}")).ok(),
        notifier: notifier.map_err(|e| eprintln!("发不了通知：{e}")).ok(),
        server: None,
        status: Status::Starting,
        notices: Default::default(),
        turn: 0,
        restarts: Default::default(),
        page: String::new(),
        loaded: false,
        title: String::new(),
        waiting: 0,
        logged_in_at: None,
        no_tray_since: None,
    };
    std::thread::spawn(move || shell.run(events));
    linux::quit_on_signals(&tell);
    app.run(move |_, e| {
        // 窗口都没了也不退出，由总管决定
        if let RunEvent::ExitRequested { api, .. } = e
            && !shared.done.load(Ordering::Relaxed)
        {
            api.prevent_exit();
        }
    });
    Ok(())
}

fn window(app: &tauri::App, shared: &Arc<Shared>, tell: &Tell) -> tauri::Result<()> {
    let own = pages::OWN.parse().expect("固定的");
    let (go, save) = (shared.clone(), shared.clone());
    let (on_go, on_load, on_title, on_save, on_close) = (
        tell.clone(),
        tell.clone(),
        tell.clone(),
        tell.clone(),
        tell.clone(),
    );
    let w = WebviewWindowBuilder::new(app, shell::WINDOW, WebviewUrl::External(own))
        .title("wishledger")
        .inner_size(1100.0, 800.0)
        .min_inner_size(360.0, 400.0)
        // 登录只留在内存里
        .incognito(true)
        .devtools(cfg!(debug_assertions))
        .on_navigation(move |u| match pages::check(u, go.origin().as_deref()) {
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
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_page_load(move |_, p| {
            if p.event() == tauri::webview::PageLoadEvent::Finished {
                on_load(Event::Loaded(p.url().clone()));
            }
        })
        .on_document_title_changed(move |_, t| on_title(Event::Title(t)))
        .on_download(move |_, d| {
            match d {
                // 位置默认是“下载”，重名的会加编号
                DownloadEvent::Requested { url, .. } => {
                    return pages::may_save(&url, save.origin().as_deref());
                }
                DownloadEvent::Finished { path, success, .. } => {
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
