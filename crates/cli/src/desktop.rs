//! 给桌面版用的：连上常驻进程，没有就自己当；经标准输入输出和桌面版说话，各一行一条。
//!
//! 桌面版因此不用认识数据目录和 socket，沙箱的帮手程序也不用带上 GTK。
//! 标准输入每来一行 `open`，回答一个新的网址；标准输入关闭就退出（自己是常驻进程时，先等运行做完）。
//! 网址带一次性口令，只经管道给桌面版，不进参数和日志。

use std::{
    io::{BufRead, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use serde::Serialize;
use wishledger_core::{
    OpenError, System, SystemOptions, migrate::told::Upgrading, news::News, server,
};

/// 说给桌面版的一行。
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Line<'a> {
    /// 数据是旧格式的，正在升级，好了才会说 `Ready`
    Upgrading(&'a Upgrading),
    /// 可以用了。`own`：自己就是常驻进程，会和桌面版一起退出
    Ready {
        own: bool,
        data_dir: &'a PathBuf,
    },
    /// 网页界面的网址，只能用一次
    Url(String),
    /// 数据目录正被别的进程用着，又连不上它；接着就退出
    Elsewhere,
    /// 给不了网址
    Failed(String),
    News(News),
}

/// 写不出去就是桌面版没了。
fn say(line: &Line) -> bool {
    let Ok(mut text) = serde_json::to_vec(line) else {
        return false;
    };
    text.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&text).and_then(|()| out.flush()).is_ok()
}

static STOP: AtomicBool = AtomicBool::new(false);

/// 常驻进程中途断开时返回出错信息，桌面版会显示。
pub fn run(mut o: SystemOptions) -> Result<(), String> {
    o.can_answer = true;
    // 通知只推给桌面版
    o.notifier = Arc::new(|_| false);
    o.upgrading = Arc::new(|u| {
        say(&Line::Upgrading(u));
    });
    // 刚退出的那个可能还在等运行做完
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match System::open(o.clone()) {
            Ok(system) => {
                let system = Arc::new(system);
                ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed))
                    .map_err(|e| e.to_string())?;
                let o = system.options().clone();
                let ready = |_: &server::Ui| {
                    std::thread::spawn(move || {
                        let _ = talk(&o, true);
                        STOP.store(true, Ordering::Relaxed);
                    });
                };
                return server::serve(system, &STOP, ready).map_err(|e| e.to_string());
            }
            Err(OpenError::Other(e)) => return Err(e),
            Err(OpenError::Locked) => {}
        }
        if server::connect(&server::socket_path(&o.data_dir)).is_ok() {
            return talk(&o, false);
        }
        if Instant::now() > until {
            say(&Line::Elsewhere);
            return Err(OpenError::Locked.to_string());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 一边听常驻进程的，一边听桌面版的，直到一边断开。
fn talk(o: &SystemOptions, own: bool) -> Result<(), String> {
    let ready = Line::Ready {
        own,
        data_dir: &o.data_dir,
    };
    if !say(&ready) {
        return Ok(());
    }
    let to = o.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            match line.as_deref() {
                Ok("open") => {
                    let r = server::send_open_ui(&to.data_dir, &to.home);
                    say(&match r {
                        Ok(o) => Line::Url(o.url),
                        Err(e) => Line::Failed(e.to_string()),
                    });
                }
                _ => break,
            }
        }
        if own {
            STOP.store(true, Ordering::Relaxed);
        } else {
            std::process::exit(0);
        }
    });
    server::watch(&o.data_dir, &o.home, |n| say(&Line::News(n)))
        .map_err(|e| format!("和常驻进程断开了：{e}"))
}
