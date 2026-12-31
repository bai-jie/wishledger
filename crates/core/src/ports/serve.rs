//! B 的一侧：认得的一台开了一条转发的流。查单子、核对地址、连过去，都在这里；对方只说得出编号。

use std::{
    net::TcpStream,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::{Duration, Instant},
};

use super::{
    list::{Target, given},
    pipe::{Live, Traffic, pipe},
    place,
    wire::{Answer, Why},
};
use crate::{
    core::Core,
    devices::DeviceKey,
    link::{purpose::write_head, secure::Secure},
};

/// 一台设备同时开着几条；一共几条由 listen.rs 管。
const PER_DEVICE: usize = 64;
const ANSWERING: Duration = Duration::from_secs(10);

/// 正开着的一条。
pub(super) struct Serving {
    pub id: String,
    pub device: DeviceKey,
    live: Live,
    /// 照单子连到了哪里；还在查时没有
    target: Mutex<Option<Target>>,
}

type All = Arc<Mutex<Vec<Arc<Serving>>>>;

/// 登记着的一条，丢掉就划掉。
struct Listed {
    all: All,
    it: Arc<Serving>,
}

impl Drop for Listed {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|s| !Arc::ptr_eq(s, &self.it));
    }
}

/// 一条从头到完。`s` 的那一头是谁由安全层核对过。
pub(crate) fn serve(core: &Weak<Core>, mut s: Secure, id: &str) {
    s.until(None);
    // 先登记再查，见 `Live`
    let live = Live::new(&s);
    // 查完就放开：转发会开很久，不能一直拿着整个核心
    let Some(reached) = core.upgrade().map(|c| c.reach_port(s.peer, id, live)) else {
        return;
    };
    s.until(Some(Instant::now() + ANSWERING));
    let (listed, tcp) = match reached {
        Ok(x) => x,
        Err(why) => return drop(write_head(&mut s.writing, &Answer::No(why))),
    };
    if write_head(&mut s.writing, &Answer::Connected).is_ok() {
        pipe(s, &tcp, &listed.it.live, &Traffic::default());
    }
}

impl Core {
    fn reach_port(
        &self,
        device: DeviceKey,
        id: &str,
        live: Live,
    ) -> Result<(Listed, TcpStream), Why> {
        let serving = Arc::new(Serving {
            id: id.into(),
            device,
            live,
            target: Mutex::default(),
        });
        {
            let mut all = (self.ports.serving.lock()).unwrap_or_else(PoisonError::into_inner);
            if all.iter().filter(|s| s.device == device).count() >= PER_DEVICE {
                return Err(Why::Busy);
            }
            all.push(serving.clone());
        }
        let listed = Listed {
            all: self.ports.serving.clone(),
            it: serving,
        };
        let found = self.store.tx(|tx| given(tx, id, &device));
        let target = found.ok().flatten().ok_or(Why::NotGiven)?;
        *(listed.it.target.lock()).unwrap_or_else(PoisonError::into_inner) = Some(target.clone());
        let tcp = place::connect(target.host.as_deref(), target.port)?;
        // 连的这一会儿里收回了的，到这里为止，一个字节也没有过去
        (listed.it.live.hold(&tcp)).map_err(|_| Why::NotGiven)?;
        // 记不下来不碍事
        let _ = self.used_port(id, &device);
        Ok((listed, tcp))
    }

    /// 单子、认得的设备变了：正开着的都再查一次，不许了的、换了地方的马上断开。写进账本以后才调用。
    pub(crate) fn recheck_ports(&self) {
        let all: Vec<_> = (self.ports.serving.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for s in all {
            let now = self.store.tx(|tx| given(tx, &s.id, &s.device));
            let was = s.target.lock().unwrap_or_else(PoisonError::into_inner);
            // 查不了的、正在查的也断：它会重新连来，按新的算
            if was.is_none() || now.ok().flatten() != *was {
                drop(was);
                s.live.cut();
            }
        }
    }
}
