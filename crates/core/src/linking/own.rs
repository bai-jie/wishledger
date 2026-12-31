//! 这一台自己：私钥、叫什么、是什么设备，和数据目录是不是从另一台机器复制来的。
//!
//! 私钥有两把，设备私钥代表这一台，网络私钥给网络进程用。它们放在密钥库里单独的一格
//! （`secrets.rs` 的 `OWN`）：不在密钥的单子上，按名字取密钥的几条路都取不到。和它们一起存的还有这台机器的记号。
//!
//! 整个数据目录复制到另一台机器上（换电脑、恢复备份），两台就有同一把私钥：别的设备分不清是哪一台。
//! 记号对不上时先不连，问用户是搬过来了，还是两台都要用。把记号也一起复制了的（克隆整台虚拟机）看不出来。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::IdentityNow;
use crate::{
    builtin::changes::{hex, sha256, unhex},
    command::CommandResult,
    core::Core,
    devices::{DeviceKind, own_name, tidy_name},
    ledger::DbResult,
    link::{control::NetworkSeed, pair::Card, secure::Identity},
    secrets::{OwnValue, SecretValue},
};

/// 用户给这一台起的名字。
pub(crate) const NAME: &str = "device_name";

/// 存下来的样子，都写成十六进制。
#[derive(Serialize, Deserialize)]
struct Kept {
    /// 设备私钥（PKCS#8）
    device: String,
    network: String,
    /// 这台机器的记号；不知道时是空的
    #[serde(default)]
    machine: String,
}

pub(super) struct Own {
    pub me: Arc<Identity>,
    pub seed: NetworkSeed,
}

/// 用不了自己的私钥。
pub(super) enum NoKeys {
    /// 数据是从另一台机器复制来的，等用户决定
    Copied,
    /// 打不开了，等用户决定
    Lost,
    /// 这次没有取到，如钥匙串锁着
    Failed(String),
}

impl NoKeys {
    pub fn now(&self) -> IdentityNow {
        match self {
            Self::Copied => IdentityNow::Copied,
            Self::Lost => IdentityNow::Lost,
            Self::Failed(_) => IdentityNow::Fine,
        }
    }
}

impl std::fmt::Display for NoKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Copied => "数据是从另一台机器复制来的，要先选这一台怎么办，才连别的设备",
            Self::Lost => "这一台的私钥打不开了，要先换一份新的，才连别的设备",
            Self::Failed(why) => why,
        })
    }
}

/// 这台机器的记号：只用来看出数据是不是到了另一台机器上，从它推不出机器的编号。取不到就没有。
pub fn machine() -> Option<String> {
    let id = machine_id().filter(|id| !id.is_empty())?;
    Some(sha256(format!("wishledger machine\n{id}").as_bytes()))
}

#[cfg(target_os = "linux")]
fn machine_id() -> Option<String> {
    let id = std::fs::read_to_string("/etc/machine-id").ok()?;
    Some(id.trim().into())
}

#[cfg(target_os = "macos")]
fn machine_id() -> Option<String> {
    let (mut id, wait) = (
        [0; 16],
        libc::timespec {
            tv_sec: 1,
            tv_nsec: 0,
        },
    );
    // SAFETY: 写进去的正好是 16 个字节
    let r = unsafe { libc::gethostuuid(id.as_mut_ptr(), &wait) };
    (r == 0).then(|| hex(&id))
}

/// 安卓上 app 的数据不会自己到别的手机上：清单里写了不备份。
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn machine_id() -> Option<String> {
    None
}

/// 机器自己的名字，如 `study-pc`。
fn host_name() -> String {
    let name = rustix::system::uname();
    let name = name.nodename().to_string_lossy();
    match name.strip_suffix(".local").unwrap_or(&name) {
        // 手机上都是这样，不如说是什么设备
        "localhost" => String::new(),
        name => name.into(),
    }
}

fn default_kind() -> DeviceKind {
    let some = |dir: &str| std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some());
    let desktop = || {
        ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|v| std::env::var_os(v).is_some())
            || [
                "/usr/share/wayland-sessions",
                "/usr/share/xsessions",
                "/run/current-system/sw/share/wayland-sessions",
                "/run/current-system/sw/share/xsessions",
            ]
            .iter()
            .any(|d| some(d))
    };
    match () {
        () if cfg!(target_os = "android") => DeviceKind::Phone,
        () if cfg!(target_os = "macos") || desktop() => DeviceKind::Computer,
        () => DeviceKind::Server,
    }
}

impl Core {
    fn machine(&self) -> String {
        self.options.machine.clone().unwrap_or_default()
    }

    fn save_keys(&self, private: &[u8], seed: &NetworkSeed) -> CommandResult<()> {
        let kept = Kept {
            device: hex(private),
            network: hex(&seed.0),
            machine: self.machine(),
        };
        let text = serde_json::to_string(&kept).expect("都是文字");
        self.save_own_value(SecretValue(text))
    }

    pub(crate) fn name_this_device(&self, name: &str) -> CommandResult<()> {
        let name = own_name(name)?;
        Ok(self.set_config(NAME, Some(json!(name)))?)
    }

    /// 换一份新的。
    pub(super) fn renew_keys(&self) -> CommandResult<Own> {
        let failed = super::not_ready;
        let (private, me) = Identity::generate().map_err(failed)?;
        let seed = NetworkSeed::random().map_err(failed)?;
        self.save_keys(&private, &seed)?;
        let me = Arc::new(me);
        Ok(Own { me, seed })
    }

    fn read_keys(&self, user: bool) -> Result<Option<(Kept, Own, Vec<u8>)>, NoKeys> {
        let text = match self.own_value(user) {
            Ok(OwnValue::Some(v)) => v.0,
            Ok(OwnValue::None) => return Ok(None),
            Ok(OwnValue::Lost) => return Err(NoKeys::Lost),
            Err(e) => return Err(NoKeys::Failed(e.message)),
        };
        // 坏了就当打不开，不说里面是什么
        let read = || -> Option<_> {
            let kept: Kept = serde_json::from_str(&text).ok()?;
            let private = unhex(&kept.device)?;
            let me = Arc::new(Identity::load(&private).ok()?);
            let seed = NetworkSeed(unhex(&kept.network)?.try_into().ok()?);
            Some((kept, Own { me, seed }, private))
        };
        read().map(Some).ok_or(NoKeys::Lost)
    }

    /// 这一台的私钥，还没有就造一份。`user`：用户刚点了什么，可以再弹窗问钥匙串。
    pub(super) fn own_keys(&self, user: bool) -> Result<Own, NoKeys> {
        let why = match self.read_keys(user) {
            Err(NoKeys::Lost) => NoKeys::Lost,
            Err(e) => return Err(e),
            Ok(Some((kept, own, private))) => {
                let (then, now) = (kept.machine, self.machine());
                if then == now || now.is_empty() {
                    return Ok(own);
                }
                if then.is_empty() {
                    // 那时还不知道是哪台机器，补上
                    let saved = self.save_keys(&private, &own.seed);
                    return saved.map(|()| own).map_err(|e| NoKeys::Failed(e.message));
                }
                NoKeys::Copied
            }
            // 有设备认得它，私钥却不见了：和打不开一样，不悄悄换
            Ok(None) => NoKeys::Lost,
        };
        let failed = |e: String| NoKeys::Failed(e);
        let any = self.devices().map_err(|e| failed(e.to_string()))?;
        match any.is_empty() {
            false => Err(why),
            // 还没有设备认得它的，直接造一份：不用问
            true => self.renew_keys().map_err(|e| failed(e.message)),
        }
    }

    /// 接着用复制来的，记成这台机器的。
    pub(super) fn keep_keys(&self) -> Result<(), NoKeys> {
        let (_, own, private) = self.read_keys(true)?.ok_or(NoKeys::Lost)?;
        let saved = self.save_keys(&private, &own.seed);
        saved.map_err(|e| NoKeys::Failed(e.message))
    }

    /// 这一台跟别的设备说自己是谁。
    pub(super) fn own_card(&self) -> DbResult<Card> {
        let o = &self.options;
        let kind = o.device_kind.unwrap_or_else(default_kind);
        let name = match self.config::<String>(NAME)? {
            Some(n) => n,
            None => tidy_name(&o.device_name.clone().unwrap_or_else(host_name)),
        };
        Ok(Card {
            name: match name.is_empty() {
                true => kind.title().into(),
                false => name,
            },
            kind,
        })
    }
}
