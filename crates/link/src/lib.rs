//! 设备互联里两个不可信的进程，核心用隐藏子命令启动它们，说什么话见 core 的 link/control.rs、link/relay.rs，
//! 为什么单独的进程见 docs/design/devices.md。
//!
//! - 网络进程（net.rs）：用 iroh 把字节送到一个网络地址；
//! - 中转（server.rs）：有公网地址的一台打开“帮忙连接”时才有。安卓上不编译进来。
//!
//! 它们不可信，所以这里不用想着保护内容：设备私钥、内容、是哪台设备都不在这里。
//! 不查域名，不连任何公共的服务：iroh 里会这样做的都没有打开。

mod gate;
mod life;
mod net;
mod outside;
mod relay;
#[cfg(not(target_os = "android"))]
mod server;

use wishledger_core::link::{confine::For, control::ToNetwork};

/// 网络进程的入口，不会返回。
pub fn main() -> ! {
    let (life, first) = life::Life::begin("网络进程");
    let ToNetwork::Start(start) = first else {
        life::exit()
    };
    let ports: Vec<_> = start.relays.iter().map(|h| h.relay.at.port()).collect();
    life.confined(For::Network(&ports), |told, core| {
        net::run(start, told, core)
    })
}

#[cfg(not(target_os = "android"))]
pub use server::main as relay_main;
