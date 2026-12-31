//! `wishledger ports`：端口转发。B 上写明哪台设备能连到哪里，A 上打开。

use clap::Subcommand;
use wishledger_core::{
    Command, Response,
    devices::DeviceKey,
    linking::LinkState,
    ports::{DevicePorts, PortEntry, PortSpec, PortsInfo, RemotePort},
};

use crate::{Client, UNEXPECTED, devices::key_of};

#[derive(Subcommand)]
pub enum PortsAction {
    /// 让别的设备能连到这台电脑，或它局域网里另一台的一个端口
    Add {
        /// 如“家里的网页服务”
        name: String,
        /// 那个服务听的 TCP 端口，如 8080
        port: u16,
        /// 局域网里另一台的 IP 或主机名；不写就是这台电脑
        #[arg(long)]
        host: Option<String>,
        /// 给哪台设备用，写名字；可以写几次
        #[arg(long = "for", required = true)]
        devices: Vec<String>,
    },
    /// 删掉一条，正连着的马上断开
    Remove { name: String },
    /// 一条不再给一台设备用，它正连着的马上断开
    Revoke { name: String, device: String },
    /// 打开别的设备给的一条，打印要填的地址
    Open { device: String, name: String },
    /// 关掉，正开着的连接也断开
    Close { device: String, name: String },
}

fn info(c: &Client) -> Result<PortsInfo, String> {
    match c.run(Command::Ports {})? {
        Response::Ports(p) => Ok(*p),
        _ => Err(UNEXPECTED.into()),
    }
}

fn entry(c: &Client, name: &str) -> Result<PortEntry, String> {
    let all = info(c)?.entries;
    let found = all
        .into_iter()
        .find(|e| e.spec.name == name || e.id == name);
    found.ok_or("没有这一条。运行 wishledger ports 看有哪些".into())
}

fn remote(c: &Client, device: DeviceKey, name: &str) -> Result<RemotePort, String> {
    let all: Vec<DevicePorts> = info(c)?.devices;
    let d = all.into_iter().find(|d| d.device == device);
    let mut d = d.ok_or(UNEXPECTED)?;
    match d.ports.iter().position(|p| p.name == name || p.id == name) {
        Some(i) => Ok(d.ports.remove(i)),
        // 没连着时看到的是以前的单子
        None => Err(match (d.trouble, d.state) {
            (Some(why), _) | (None, Some(LinkState::Down { why } | LinkState::Refused { why })) => {
                crate::show::esc(&why)
            }
            (None, None | Some(LinkState::Connecting)) => "正在连接那台设备，过一会儿再试".into(),
            (None, Some(LinkState::Up { .. })) => {
                "那台设备没有给你用这一条。要在它上面加：wishledger ports add".into()
            }
        }),
    }
}

pub fn command(c: &Client, a: PortsAction) -> Result<Command, String> {
    Ok(match a {
        PortsAction::Add {
            name,
            port,
            host,
            devices,
        } => {
            let devices = devices
                .iter()
                .map(|d| key_of(c, d))
                .collect::<Result<_, _>>()?;
            Command::AddPort {
                port: PortSpec {
                    name,
                    host,
                    port,
                    devices,
                },
            }
        }
        PortsAction::Remove { name } => Command::RemovePort {
            id: entry(c, &name)?.id,
        },
        PortsAction::Revoke { name, device } => Command::RevokePort {
            id: entry(c, &name)?.id,
            device: key_of(c, &device)?,
        },
        PortsAction::Open { device, name } => {
            let device = key_of(c, &device)?;
            let id = remote(c, device, &name)?.id;
            Command::OpenPort { device, id }
        }
        PortsAction::Close { device, name } => {
            let device = key_of(c, &device)?;
            let id = remote(c, device, &name)?.id;
            Command::ClosePort { device, id }
        }
    })
}
