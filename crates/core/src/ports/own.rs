//! 这个进程自己在听的 TCP 端口：网页界面、打开别的设备时的门、转发到别的设备的。
//! 新加一种会听端口的，听之前要 [`mark`]，不然别的设备经端口转发连得进来。

use std::{
    collections::BTreeSet,
    sync::{Mutex, PoisonError},
};

/// 端口归整个进程，所以不放在 `Core` 里。
static OWN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

pub(crate) fn mark(port: u16) {
    (OWN.lock().unwrap_or_else(PoisonError::into_inner)).insert(port);
}

/// 不再听了。
pub(crate) fn unmark(port: u16) {
    (OWN.lock().unwrap_or_else(PoisonError::into_inner)).remove(&port);
}

pub(super) fn is(port: u16) -> bool {
    (OWN.lock().unwrap_or_else(PoisonError::into_inner)).contains(&port)
}
