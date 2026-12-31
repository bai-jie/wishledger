//! 每台设备开着的流都登记在这里，移除一台、收回它的权限时一下子断开：只在每一问时查的话，
//! 一直开着的（打开的页面、转发端口）要等到下一问才停。
//!
//! 登记跟着流走，流的两半都丢掉时自己划掉。接进来的要**先登记、再查认不认得**：刚好在这时移除的，
//! 不是被这里断开，就是查出来已经不认得。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use super::{
    lock,
    reopen::Doors,
    secure::{Cut, DeviceKey, Secure},
};

#[derive(Default)]
pub struct Streams {
    open: Mutex<Open>,
    /// 要换网络时，在这里等正说着的说完
    pub(super) doors: Arc<Doors>,
}

#[derive(Default)]
struct Open {
    last: u64,
    all: HashMap<u64, One>,
}

struct One {
    device: DeviceKey,
    way: Way,
    cut: Cut,
}

/// 哪一边开的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// 那台连过来的，它能做什么由这一台给
    In,
    /// 这一台连过去的
    Out,
}

/// 一条流在单子上的那一行，和流放在一起。
pub(super) struct Listed {
    streams: Arc<Streams>,
    id: u64,
}

impl Drop for Listed {
    fn drop(&mut self) {
        lock(&self.streams.open).all.remove(&self.id);
    }
}

impl Streams {
    /// 记下一条已经核对过是谁的流。
    pub fn add(self: &Arc<Self>, s: &Secure, way: Way) {
        let id = {
            let mut open = lock(&self.open);
            open.last += 1;
            let id = open.last;
            let (device, cut) = (s.peer, s.cut());
            open.all.insert(id, One { device, way, cut });
            id
        };
        let streams = self.clone();
        s.list(Listed { streams, id });
    }

    /// 移除了一台：和它之间的全部断开。
    pub fn cut(&self, device: &DeviceKey) {
        self.cut_those(|s| s.device == *device);
    }

    /// 收回了给它的权限：它连过来的都断开，还认得的话它会重新连，按新的来。
    pub fn cut_from(&self, device: &DeviceKey) {
        self.cut_those(|s| s.device == *device && s.way == Way::In);
    }

    fn cut_those(&self, those: impl Fn(&One) -> bool) {
        let cuts: Vec<Cut> = lock(&self.open)
            .all
            .values()
            .filter(|s| those(s))
            .map(|s| s.cut.clone())
            .collect();
        // 放开锁再断：断的时候正好是最后一个拿着它的，会回头来划掉自己
        cuts.iter().for_each(Cut::cut);
    }

    /// 现在是第几个网络；正在换就没有。
    pub(crate) fn network(&self) -> Option<u64> {
        self.doors.now()
    }

    #[cfg(test)]
    pub fn open(&self) -> usize {
        lock(&self.open).all.len()
    }
}
