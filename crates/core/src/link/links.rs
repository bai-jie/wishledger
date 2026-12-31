//! 这一台连着的别的设备，每台一条线，和它现在连着没有。
//!
//! 断着的时候只由一处去试着重新连（[`Line::reach`]），别的马上说没有做：一页有几十个请求，
//! 不能都等在一台连不上的设备上。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use super::{
    ask::{Answer, Answers, Peer, Unanswered},
    listen::listen,
    lock,
    network::{Address, Network, NetworkKey, Route},
    purpose::{Purpose, Refusal},
    reopen::{self, Patience, Switch},
    secure::{DeviceKey, Identity, Secure},
    streams::Streams,
};

/// 原以为连着、其实要重新连时，最多等多久。这期间页面上还写着连着，点了也在等，所以不等满；
/// 没连上就算断开，接着由 [`Line::reach`] 去试，那里等得久。
const AGAIN: Duration = Duration::from_secs(8);

pub struct Links {
    network: Arc<Switch>,
    me: Arc<Identity>,
    streams: Arc<Streams>,
    lines: Mutex<HashMap<DeviceKey, Arc<Line>>>,
}

impl Links {
    /// `streams`：移除一台时用它断开（`System::streams`）。
    pub fn new(network: Arc<dyn Network>, me: Arc<Identity>, streams: Arc<Streams>) -> Arc<Self> {
        Arc::new(Self {
            network: Switch::new(network),
            me,
            streams,
            lines: Mutex::default(),
        })
    }

    /// 用着的网络。换了也还是它。
    pub fn network(&self) -> Arc<dyn Network> {
        self.network.clone()
    }

    /// 换一个网络，不弄断正说着的话，见 [`reopen`]。连着的各台不用重新打听在哪里。
    pub fn reopen(
        &self,
        patience: Patience,
        still: &dyn Fn() -> bool,
        start: impl FnOnce() -> Result<Arc<dyn Network>, String>,
    ) -> Result<bool, String> {
        let forget = || {
            let lines: Vec<_> = lock(&self.lines).values().cloned().collect();
            lines.iter().for_each(|l| l.peer.forget_streams());
        };
        let doors = &self.streams.doors;
        reopen::reopen(doors, &self.network, patience, still, &forget, start)
    }

    #[cfg(test)]
    pub fn parts(&self) -> (Arc<dyn Network>, Arc<Identity>) {
        (self.network(), self.me.clone())
    }

    /// 别的设备来问时由 `answers` 答，在另一个线程里一直听到网络停了。
    pub fn listen(&self, answers: Arc<dyn Answers>) {
        let (network, me) = (self.network.clone(), self.me.clone());
        let streams = self.streams.clone();
        std::thread::spawn(move || listen(&*network, &me, &answers, &streams));
    }

    /// 那台设备在哪里。换了地址也用它，连着的不断。
    pub fn at(&self, device: DeviceKey, address: Address) {
        let mut lines = lock(&self.lines);
        if let Some(l) = lines.get(&device) {
            *lock(&l.at) = address.key;
            return l.peer.moved_to(address);
        }
        let line = Line {
            at: Mutex::new(address.key),
            peer: Peer::new(
                self.network.clone(),
                self.me.clone(),
                self.streams.clone(),
                device,
                address,
            ),
            network: self.network.clone(),
            now: Mutex::default(),
        };
        lines.insert(device, Arc::new(line));
    }

    /// 移除了：不再连它。
    pub fn forget(&self, device: &DeviceKey) {
        lock(&self.lines).remove(device);
    }

    /// 不知道它在哪里时没有。
    pub fn to(&self, device: &DeviceKey) -> Option<Arc<Line>> {
        lock(&self.lines).get(device).cloned()
    }
}

/// 和一台设备之间。
pub struct Line {
    peer: Peer,
    network: Arc<Switch>,
    at: Mutex<NetworkKey>,
    now: Mutex<Now>,
}

/// 现在连着没有。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Now {
    /// 上一次问到了
    pub up: bool,
    /// 上一次没有问到的原因；还没有试完第一次时没有
    pub trouble: Option<String>,
    /// 是那台说不接，等一等也没有用：不认得这一台了、它的版本太旧。太忙的不算
    pub refused: bool,
    trying: bool,
}

impl Line {
    pub fn now(&self) -> Now {
        lock(&self.now).clone()
    }

    /// 直连还是中转，来回多久。
    pub fn route(&self) -> Option<Route> {
        let at = *lock(&self.at);
        self.network.route(&at)
    }

    /// 问一句。断着的话不去连，肯定没有做。
    ///
    /// 留着的流刚断了的，就用这一问去重新连，连上了照样做。等的时候别处要看得到已经断了，也不另外去连。
    pub fn ask(&self, path: &str, body: &[u8]) -> Result<Answer, Unanswered> {
        let again = {
            let mut now = lock(&self.now);
            if !now.up {
                let why = now.trouble.clone();
                return Err(Unanswered::NotDone(
                    why.unwrap_or_else(|| "还没有连上".into()),
                ));
            }
            let lost = self.peer.lost();
            if lost {
                (now.up, now.trying) = (false, true);
                now.trouble = Some("连接断了".into());
            }
            lost
        };
        let r = self.peer.ask_within(path, body, AGAIN);
        self.note(r, again)
    }

    /// 断着就试着连一次，拿这一问去试：要问做几遍都一样的。连着、或已经有人在试，就什么也不做。
    pub fn reach(&self, path: &str, body: &[u8]) -> Option<Result<Answer, Unanswered>> {
        {
            let mut now = lock(&self.now);
            if now.up || now.trying {
                return None;
            }
            now.trying = true;
        }
        let r = self.peer.ask(path, body);
        Some(self.note(r, true))
    }

    /// 另开一条流，见 [`Peer::start`]。断着也去连：来用它的正等着。
    pub fn start(&self, purpose: Purpose) -> Result<Secure, Unanswered> {
        self.peer.start(purpose)
    }

    /// `tried`：是由这一问去连的，连完了。
    fn note(&self, r: Result<Answer, Unanswered>, tried: bool) -> Result<Answer, Unanswered> {
        let mut now = lock(&self.now);
        now.trying &= !tried;
        now.up = r.is_ok();
        now.trouble = r.as_ref().err().map(Unanswered::why);
        now.refused = matches!(&r, Err(Unanswered::Refused(why)) if *why != Refusal::Busy);
        r
    }
}
