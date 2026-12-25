//! 操作系统提供的隔离办法。

#[cfg(target_os = "linux")]
pub(crate) mod linux;
