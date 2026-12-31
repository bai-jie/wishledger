//! 两台连上以后互相说一遍自己：叫什么、是什么设备、在哪里、让对方做什么。
//!
//! 由 [`Front`] 答，不到上层的页面。对方说的只拿来显示、用来找到它：用户确认过的名字、给了它什么都不变。

use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{
    On, giving,
    helping::{Offer, TRY},
    known_links, waiting, words,
};
use crate::{
    core::Core,
    devices::{DeviceKey, DeviceRights},
    ledger::DbResult,
    link::{
        ask::{Answer, Answers},
        network::Address,
        pair::{Card, rights},
        secure::Secure,
    },
    ports::{serve::serve, wire},
};

pub(super) const PATH: &str = "/hello";
const MOST: usize = 8 << 10;
/// 一台设备最多记几个地址。
const IPS: usize = 16;
/// 有人在看“我的设备”时，多久问一次。
const LOOKING: Duration = Duration::from_secs(10);
/// 没有人看也隔这么久说一次：换了地址，别的设备才找得到。
const QUIET: Duration = Duration::from_secs(300);

#[derive(Serialize, Deserialize)]
struct Hello {
    who: Card,
    /// 不知道自己在哪时没有
    #[serde(default)]
    at: Option<Address>,
    #[serde(deserialize_with = "rights")]
    gives: DeviceRights,
    /// 它帮忙连接。看不懂的当作没有，别的照样有用
    #[serde(default, deserialize_with = "maybe")]
    helps: Option<Offer>,
}

fn maybe<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Offer>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).ok())
}

/// 挡在上层的 `answers` 前面：配对、问候由这里答，别的转交。
pub(super) struct Front {
    pub core: Weak<Core>,
    pub inner: Arc<dyn Answers>,
}

impl Answers for Front {
    fn knows(&self, who: &DeviceKey) -> bool {
        self.inner.knows(who)
    }
    fn accepts(&self, who: &DeviceKey, path: &str) -> usize {
        match path {
            PATH | TRY => MOST,
            giving::OFFER | giving::AGREE | giving::STATE => giving::MOST,
            giving::VALUES => giving::MOST_VALUES,
            waiting::PATH => waiting::MOST,
            words::PATH => words::MOST,
            wire::PATH => wire::MOST,
            _ => self.inner.accepts(who, path),
        }
    }
    fn answer(&self, who: &DeviceKey, path: &str, body: Vec<u8>) -> Answer {
        if path == wire::PATH {
            let own = self.core.upgrade().and_then(|c| c.ports_given(who).ok());
            return own.map_or_else(|| Answer::text(503, "正在退出"), Answer::bytes);
        }
        if path == TRY {
            return match self.core.upgrade() {
                Some(core) => core.try_helper(who, &body),
                None => Answer::text(503, "正在退出"),
            };
        }
        if path == waiting::PATH {
            return match self.core.upgrade() {
                Some(core) => core.hear_waiting(who, &body),
                None => Answer::text(503, "正在退出"),
            };
        }
        if path == words::PATH {
            return match self.core.upgrade() {
                Some(core) => core.hear_word(who, &body),
                None => Answer::text(503, "正在退出"),
            };
        }
        if [giving::OFFER, giving::AGREE, giving::VALUES, giving::STATE].contains(&path) {
            let Some(core) = self.core.upgrade() else {
                return Answer::text(503, "正在退出");
            };
            return match path {
                giving::OFFER => core.hear_offer(who, &body),
                giving::AGREE => core.hear_agree(who, &body),
                giving::VALUES => core.hear_values(who, body),
                _ => core.hear_state(who, &body),
            };
        }
        if path != PATH {
            return self.inner.answer(who, path, body);
        }
        let own = (self.core.upgrade()).and_then(|core| {
            core.heard(who, &body);
            core.greet_back(who);
            core.hello_to(who).ok().flatten()
        });
        match own {
            Some(own) => Answer::bytes(own),
            None => Answer::text(503, "正在退出"),
        }
    }
    fn pairs(&self) -> bool {
        (self.core.upgrade()).is_some_and(|core| core.linking.state().pairs())
    }
    fn pair(&self, s: Secure) {
        if let Some(core) = self.core.upgrade() {
            core.guest_comes(s);
        }
    }
    fn forward(&self, s: Secure, port: &str) {
        serve(&self.core, s, port);
    }
}

impl Core {
    /// 跟那台说的；不认得它就没有。
    pub(super) fn hello_to(&self, who: &DeviceKey) -> DbResult<Option<Vec<u8>>> {
        let Some(d) = self.device(who)? else {
            return Ok(None);
        };
        let network = self
            .linking
            .state()
            .on
            .as_ref()
            .map(|on| on.network.clone());
        let at = network.and_then(|n| n.address().ok());
        // 别人的设备不用这一台帮忙，不用告诉它局域网地址
        let ips = at.as_ref().filter(|_| d.mine).map(|a| &a.ips[..]);
        let helps = self.own_offer(ips.unwrap_or_default())?;
        let hello = Hello {
            who: self.own_card()?,
            at,
            gives: d.rights,
            helps,
        };
        Ok(serde_json::to_vec(&hello).ok())
    }

    /// 那台说了一遍自己。看不懂就算了：两台的版本可以不同。
    pub(super) fn heard(&self, who: &DeviceKey, said: &[u8]) {
        let Ok(mut h) = serde_json::from_slice::<Hello>(said) else {
            return;
        };
        if let Some(at) = &mut h.at {
            at.ips.truncate(IPS);
        }
        // 刚断过网的，一时只说得出回环，别的机器用不上：和一个地址都不知道的一样，不如原来记着的。
        // 同一台机器上的两个本来就只有回环，照记
        let far = |a: &Address| a.relay.is_some() || a.ips.iter().any(|i| !i.ip().is_loopback());
        let known = self.store.tx(known_links).unwrap_or_default();
        let was_far = known.get(&who.to_string()).is_some_and(|(a, _)| far(a));
        let at = h.at.filter(|a| far(a) || !a.ips.is_empty() && !was_far);
        let noted = self
            .device_says(who, &h.who)
            .and_then(|()| self.note_link(who, at.as_ref(), Some(h.gives)))
            .and_then(|()| self.note_offer(who, h.helps));
        if let Err(e) = noted {
            eprintln!("记不下别的设备：{e}");
        }
        // 刚连上的：它那里还没有这一台的名单，或已经过期了
        self.linking.everywhere.again(who);
        self.linking.words.again(who);
    }

    /// 在后台跟那台说一遍，也就知道它在不在线。
    pub(super) fn greet(&self, who: &DeviceKey, every: Duration) {
        let on = {
            let mut s = self.linking.state();
            let Some(on) = s.on.clone() else { return };
            let last = s.greeted.get(who);
            if last.is_some_and(|t| t.elapsed() < every) {
                return;
            }
            s.greeted.insert(*who, Instant::now());
            on
        };
        let (Some(me), who) = (self.me.upgrade(), *who) else {
            return;
        };
        std::thread::spawn(move || me.greet_now(&on, &who));
    }

    fn greet_now(&self, on: &On, who: &DeviceKey) {
        let (Some(line), Ok(Some(hello))) = (on.links.to(who), self.hello_to(who)) else {
            return;
        };
        let was = line.now().up;
        let said = match was {
            true => Some(line.ask(PATH, &hello)),
            // 别处正在试着连的，不用再试
            false => line.reach(PATH, &hello),
        };
        match said {
            Some(Ok(a)) if a.status == 200 => {
                self.knows_device(who);
                self.heard(who, &a.body);
            }
            // 刚才还连着的：可能是这一台换了网络，有的系统上它自己看不出来
            Some(Err(_)) if was => on.network.moved(),
            _ => {}
        }
    }

    /// 它来问候，这一台却没有连着它：马上去连，不等下一次。介绍来的两台先后同意，先同意的那台被拒过，
    /// 不这样的话要过很久才知道对方也同意了。已经在连的，`reach` 不会再连。
    fn greet_back(&self, who: &DeviceKey) {
        let line = self.links().and_then(|links| links.to(who));
        if line.is_some_and(|l| !l.now().up) {
            self.greet(who, Duration::ZERO);
        }
    }

    pub(crate) fn greet_soon(&self, who: &DeviceKey) {
        self.greet(who, LOOKING);
    }

    /// 隔一阵跟每台都说一遍。
    pub(super) fn greet_all(&self) -> DbResult<()> {
        if self.linking.state().on.is_some() {
            for d in self.devices()? {
                self.greet(&d.key, QUIET);
            }
        }
        Ok(())
    }
}
