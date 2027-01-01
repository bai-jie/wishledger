//! 端口转发：已经配对的设备之间转发 TCP 端口，在外面也能连到家里的服务。做法见 docs/design/port-forwarding.md。
//! 下面叫被连的一台 B，用户面前的一台 A。
//!
//! 谁说了算：
//! - B：[`list`] 是单子，哪几台设备能连到哪里；[`place`] 只许这台电脑和局域网；[`serve`] 照单子连，
//!   收回以后马上断开（[`Core::recheck_ports`]）。A 只说得出编号，说不出地址。
//! - A：[`open`] 只在 127.0.0.1 听，只在打开着时听；[`owner`] 只让同一个用户的程序用。
//!
//!   应用也能打开（能力 `port.*`），要有权限，[`refer`] 是权限里的写法。
//!
//! wire.rs 是两台之间说的话，pipe.rs 把两头接起来，own.rs 记着自己在听哪些端口。

#[cfg(test)]
mod app_tests;
pub(crate) mod list;
mod open;
pub(crate) mod own;
mod owner;
mod pipe;
mod place;
mod refer;
pub(crate) mod serve;
#[cfg(test)]
mod tests;
pub(crate) mod wire;

use std::sync::{Arc, Mutex, PoisonError};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use list::{PortEntry, PortSpec};
pub use open::{DevicePorts, OpenPort, RemotePort};
pub(crate) use owner::CHECKED as CHECKS_USER;
pub use refer::shown;
pub(crate) use refer::{ANY, covers, read, refer};

use crate::{
    capability::to_value, command::CommandResult, core::Core, devices::DeviceKey, ledger::DbResult,
};

/// 现在开着的。
#[derive(Default)]
pub(crate) struct Ports {
    /// 别的设备连进来的
    serving: Arc<Mutex<Vec<Arc<serve::Serving>>>>,
    /// 这一台打开的，连到别的设备
    open: open::Openings,
}

impl Ports {
    /// 一条现在有几条连接；`by` 是只数一台设备的。
    fn serving(&self, id: &str, by: Option<&DeviceKey>) -> usize {
        let all = self.serving.lock().unwrap_or_else(PoisonError::into_inner);
        (all.iter())
            .filter(|s| s.id == id && by.is_none_or(|d| *d == s.device))
            .count()
    }
}

/// 两边的都在这里：别的设备能连到这一台的哪里，这一台能连到别的设备的哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PortsInfo {
    pub entries: Vec<PortEntry>,
    pub devices: Vec<DevicePorts>,
    /// 打开的端口只有同一个用户的程序能用；查不了的系统上为假，要告诉用户
    pub checks_user: bool,
}

impl Core {
    /// 这台设备来问给了它哪些。
    pub(crate) fn ports_given(&self, device: &DeviceKey) -> DbResult<Vec<u8>> {
        Ok(to_value(&self.ports_for(device)?).to_string().into_bytes())
    }

    pub(crate) fn ports_info(&self) -> CommandResult<PortsInfo> {
        Ok(PortsInfo {
            entries: self.port_entries()?,
            devices: self.ports_there(open::LOOKING)?,
            checks_user: owner::CHECKED,
        })
    }
}
