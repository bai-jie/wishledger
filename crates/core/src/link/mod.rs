//! 设备互联里核心的一侧。为什么这样分层、做到哪一步，见 docs/devices.md。
//!
//! - network.rs：网络的接口，只把字节送到一个网络地址，**当作不可信的**。真的在单独的进程里
//!   （process.rs 和它说话，进程里面是 crates/link，confine.rs 把它关起来），测试用 fake.rs。
//! - relay.rs：帮别的设备连接时才有的中转，另一个不可信的进程；certificate.rs 是它的证书。
//!   两个进程都由 keeper.rs 启动、看着。
//! - secure.rs：安全层。两边用设备公钥证明自己，内容只有两头看得到；读和写可以同时进行。
//! - purpose.rs：一条流的开头说明用来做什么，认不出的拒绝。
//! - ask.rs：一问一答，用途之一；listen.rs 接进来的，核对是谁再交给上层。

pub mod ask;
pub mod certificate;
pub mod confine;
pub mod control;
#[cfg(test)]
pub mod fake;
pub mod keeper;
pub mod listen;
pub mod network;
pub mod process;
pub mod purpose;
pub mod relay;
pub mod secure;

#[cfg(test)]
mod tests;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// 别的线程崩了也照样用：里面的都是一步改完的。
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 32 个字节，写成十六进制。几种分开，不会拿错。
macro_rules! bytes32 {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name(pub [u8; 32]);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
            }
        }
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "{}({self})", stringify!($name))
            }
        }
        impl std::str::FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                let bad = || format!("应当是 64 个十六进制的字：{}", crate::text::clip(s, 80));
                if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(bad());
                }
                let mut out = [0; 32];
                for (i, b) in out.iter_mut().enumerate() {
                    *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
                }
                Ok(Self(out))
            }
        }
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                <String as serde::Deserialize>::deserialize(d)?.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}
use bytes32;
