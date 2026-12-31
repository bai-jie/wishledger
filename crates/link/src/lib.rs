//! 网络进程：用 iroh 把字节送到一个网络地址。核心用隐藏子命令启动它（core 的 link/process.rs），
//! 说什么话见 link/control.rs，为什么单独一个进程见 docs/devices.md。
//!
//! 它不可信，所以这里不用想着保护内容：设备私钥、内容、是哪台设备都不在这里。
//! 不查域名，不连任何公共的服务：iroh 里会这样做的都没有打开。

mod net;
mod relay;

use std::{
    mem::ManuallyDrop,
    os::{fd::FromRawFd, unix::net::UnixStream},
    panic::Location,
    sync::Arc,
    time::Duration,
};

use tokio::sync::mpsc;
use wishledger_core::link::{
    confine::confine,
    control::{FromNetwork, Orders, ToNetwork, say},
};

/// 网络进程的入口，不会返回。
pub fn main() -> ! {
    // 线程多，每个线程先占一大片地址空间的话，会超过内存上限
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: 还没有别的线程
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    // SAFETY: 0 号 fd 是核心给的 socket，这里是唯一用它的
    let mut orders = Orders::new(unsafe { UnixStream::from_raw_fd(0) });
    let Ok(Some((ToNetwork::Start(start), _))) = orders.read() else {
        exit()
    };
    stop_on_panic();
    let confined = confine(!start.relays.is_empty());
    // 0 号以外的 fd 刚才都关了，所以这时才复制
    let Ok(to_core) = orders.answer_to() else {
        exit()
    };
    let to_core = Arc::new(ToCore(to_core));
    // 关不起来就不往下：宁可没有网络
    if let Err(why) = confined {
        to_core.say(&FromNetwork::Broken(why));
        exit()
    }
    let (tx, rx) = mpsc::unbounded_channel();
    // 单独一个线程一直读，核心说话时不会等
    std::thread::spawn(move || {
        while let Ok(Some(order)) = orders.read() {
            let _ = tx.send(order);
        }
        // 核心关了、退出了。那边会和连着的说一声再走，太久就不等了
        drop(tx);
        std::thread::sleep(Duration::from_secs(1));
        exit()
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let why = match runtime {
        Ok(r) => r.block_on(net::run(start, rx, to_core.clone())),
        Err(e) => e.to_string(),
    };
    to_core.say(&FromNetwork::Broken(why));
    exit()
}

/// 对核心说话。
struct ToCore(UnixStream);

impl ToCore {
    fn say(&self, message: &FromNetwork) {
        // 一句一次写完，几个线程同时说也不会混：都比 socket 的缓冲小得多，核心也一直在读
        if say(&self.0, message).is_err() {
            exit()
        }
    }
}

fn exit() -> ! {
    // SAFETY: 立即退出，不运行别的线程留下的清理代码
    unsafe { libc::_exit(0) }
}

/// 一个任务崩了，iroh 可能就半死不活，外面又看不出来：干脆整个结束，由核心重新启动。
fn stop_on_panic() {
    std::panic::set_hook(Box::new(|p| {
        // 安卓上 netdev 会故意碰一次这个再接住，因为这里没有 Java 虚拟机
        let at = p.location();
        if at.is_some_and(|l| l.file().contains("ndk-context")) {
            return;
        }
        // 只说崩在哪一行：崩的时候说的话里，可能有陌生人发来的东西
        let why = format!("网络进程崩了：{}", at.map(place).unwrap_or_default());
        // SAFETY: 0 号一直是核心给的 socket；用完不在这里关
        let core = ManuallyDrop::new(unsafe { UnixStream::from_raw_fd(0) });
        let _ = say(&core, &FromNetwork::Broken(why));
        // SAFETY: 同上
        unsafe { libc::_exit(101) }
    }));
}

/// 哪个包的哪个文件哪一行，不带编译那台机器上的路径。
fn place(l: &Location) -> String {
    let parts: Vec<_> = l.file().split('/').collect();
    let src = parts.iter().rposition(|p| *p == "src");
    let from = src.unwrap_or(parts.len() - 1).saturating_sub(1);
    format!("{}:{}", parts[from..].join("/"), l.line())
}
