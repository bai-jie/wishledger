//! 设备互联里和用户、账本打交道的一侧：连接什么时候开着、这一台是谁、配对到了哪一步、别的设备在不在线。
//! 见 docs/design/devices.md。两台之间怎么连、说什么在 `link/`，认得哪些、各能做什么在 `devices.rs`。
//!
//! - 网络只在用得着时开：常驻进程在跑、总开关开着、手机上 app 开着，而且认得至少一台；或者正在配对。
//!   只在这里开和关（[`Core::settle_links`]），别处每次现拿 [`System::links`](crate::System::links)，没有开就没有。
//! - own.rs：这一台的私钥、名字；数据目录复制到了另一台机器上怎么办。
//! - pairing.rs：配对。hello.rs：两台连上后互相说一遍自己。
//! - helping.rs：这一台有公网地址时，帮别的设备找到对方、中转。
//! - words.rs：自己的几台之间签了名的话；introduce.rs：介绍一台新的；removal.rs：移除了一台。
//! - giving.rs：把密钥、模型服务给自己的另一台一份。
//! - waiting.rs：自己的几台一起知道有什么等着批准。

pub(crate) mod giving;
mod hello;
mod helping;
mod introduce;
mod own;
mod pairing;
mod removal;
#[cfg(test)]
pub(crate) mod tests;
mod waiting;
mod words;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, json_column},
    devices::{Device, DeviceKey, DeviceKind, DeviceRights, devices_in},
    ledger::DbResult,
    link::{
        ask::Answers,
        control::NetworkSeed,
        links::{Line, Links},
        network::{Address, Network},
        pair::No,
        process::{Process, Setup},
        reopen::Patience,
        secure::Identity,
    },
};
use giving::Giving;
pub use giving::{
    CanGiveConfig, CanGiveSecret, CanGiveService, CanGiveTo, Given, GivingInfo, GivingNow,
    GivingTo, Offered, OfferedConfig, OfferedSecret, OfferedService, SameSecret, SameService,
    TakeSecret, TakeService,
};
use hello::Front;
use helping::Helping;
pub(crate) use helping::{HELPING, Offer};
pub use helping::{HelpingAt, HelpingNow};
pub use introduce::{Introduced, IntroducedBy, RemovedBefore};
pub(crate) use introduce::{added, note_gone, removed};
pub(crate) use own::NAME;
use own::NoKeys;
pub use own::machine;
use pairing::Pairing;
pub use pairing::{Guest, PairingNow};
pub use removal::ToldRemoved;
pub(crate) use removal::tell_removed;
use waiting::Everywhere;
pub use waiting::{Elsewhere, WaitingThere};
use words::Words;

const OFF_SAYS: &str = "“和我的其他设备连接”关着，先在“我的设备”里打开";
/// 总开关关着时才有这一项设置。
pub(crate) const OFF: &str = "links_off";
/// 上次用的 UDP 端口：别的设备记着的是它，重新启动后还用它。
pub(crate) const PORT: &str = "link_port";
/// 没有开起来，过多久再试。
const RETRY: Duration = Duration::from_secs(30);
/// 配对停下以后，网络过多久才关。
const LINGER: Duration = Duration::from_secs(3);
/// 移除了最后一台以后，网络过多久才关：它马上会重新来连，要告诉它不再认得了，不然它只看到连不上。
const FAREWELL: Duration = Duration::from_secs(60);
/// 开网络最多等多久：取私钥可能要等用户解锁钥匙串。
const OPENING: Duration = Duration::from_secs(45);

/// 开一个网络：网络私钥、最好用哪个端口。测试换成假的。
pub type StartNetwork =
    Arc<dyn Fn(NetworkSeed, u16) -> Result<Arc<dyn Network>, String> + Send + Sync>;

/// “我的设备”那一页要的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DevicesInfo {
    /// 这一台叫什么，配对时别的设备看到它
    pub name: String,
    pub kind: DeviceKind,
    /// 总开关
    pub on: bool,
    pub identity: IdentityNow,
    /// 网络现在为什么用不了；还没有用到时没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<String>,
    pub devices: Vec<DeviceNow>,
    /// 别的自己的设备介绍来、等用户同意的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub introduced: Vec<Introduced>,
    /// 最近别的自己的设备说移除了、这一台也跟着移除了的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<ToldRemoved>,
    /// 哪几台还不知道这一台移除过什么：不在线，连上了再说
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untold: Vec<String>,
}

/// 这一台的私钥怎样了。有事时不连别的设备，等用户决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IdentityNow {
    #[default]
    Fine,
    /// 数据是从另一台机器复制来的：接着用，还是换新的
    Copied,
    /// 打不开了，只能换新的
    Lost,
}

/// 一台认得的设备现在怎样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceNow {
    #[serde(flatten)]
    pub device: Device,
    /// 它让这一台做什么；它还没有说过时没有
    pub gives: Option<DeviceRights>,
    /// 互联没有开着时没有
    pub state: Option<LinkState>,
    /// 由介绍来的才有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<IntroducedBy>,
}

/// 和一台设备连着没有。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "is")]
pub enum LinkState {
    /// 第一次连，还没有结果
    Connecting,
    /// `relayed`：经中转；还不知道怎么连着的时候没有
    Up {
        relayed: Option<bool>,
        /// 来回多少毫秒
        round_trip: Option<u64>,
    },
    /// 连不上、断开了，会接着试
    Down { why: String },
    /// 找到了，但它不接：不认得这一台了，或版本太旧
    Refused { why: String },
}

impl LinkState {
    pub(crate) fn of(line: &Line) -> Self {
        let now = line.now();
        match now.trouble {
            _ if now.up => {
                let route = line.route();
                Self::Up {
                    relayed: route.as_ref().map(|r| r.direct.is_none()),
                    round_trip: route.map(|r| r.round_trip.as_millis() as u64),
                }
            }
            Some(why) if now.refused => Self::Refused { why },
            Some(why) => Self::Down { why },
            None => Self::Connecting,
        }
    }
}

/// 开着的网络。
#[derive(Clone)]
struct On {
    network: Arc<dyn Network>,
    me: Arc<Identity>,
    links: Arc<Links>,
}

#[derive(Default)]
pub(crate) struct Linking {
    state: Mutex<State>,
    changed: Condvar,
    /// 开、关一次一个，做完再看一遍该不该开
    switching: Mutex<()>,
    helping: Helping,
    everywhere: Everywhere,
    giving: Giving,
    words: Words,
}

#[derive(Default)]
struct State {
    /// 别的设备来问时怎么答，常驻进程给的；没有就是它没有在跑
    answers: Option<Arc<dyn Answers>>,
    /// 手机上 app 没有开着
    asleep: bool,
    on: Option<On>,
    /// 没有开起来的原因，和什么时候
    trouble: Option<(String, Instant)>,
    identity: IdentityNow,
    /// 记下过的端口
    port: Option<u16>,
    pairing: Pairing,
    /// 上次移除一台设备是什么时候
    removed: Option<Instant>,
    /// 上次去问候各台设备是什么时候
    greeted: HashMap<DeviceKey, Instant>,
}

/// 该不该开着。
enum Want {
    Yes,
    /// 开着的再过一会儿才关
    ForNow(Duration),
    No,
}

impl Linking {
    /// 只锁一会儿，**不拿着它等网络、等钥匙串**。可以拿着它用账本，反过来不行。
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, s: MutexGuard<'a, State>, most: Duration) -> MutexGuard<'a, State> {
        let r = self.changed.wait_timeout(s, most);
        r.unwrap_or_else(PoisonError::into_inner).0
    }
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}
fn not_ready(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::NotReady, m)
}

/// 一台设备在网络上的哪里，和它让这一台做什么。
type Known = (Address, Option<DeviceRights>);

fn known_links(tx: &Transaction) -> DbResult<BTreeMap<String, Known>> {
    tx.prepare_cached("SELECT device, address, gives FROM device_links")?
        .query_map([], |r| {
            let (address, gives): (String, Option<String>) = (r.get(1)?, r.get(2)?);
            let gives = gives.map(|g| json_column(&g)).transpose()?;
            Ok((r.get(0)?, (json_column(&address)?, gives)))
        })?
        .collect()
}

impl Core {
    /// 别的设备来问时由 `answers` 答。常驻进程开始时调用一次，之后网络该开就开、该关就关。
    pub(crate) fn serve_links(&self, answers: Arc<dyn Answers>) {
        self.linking.state().answers = Some(answers);
        self.settle_links();
    }

    /// 要退出了：流都断开。`answers` 里拿着整个系统，也要丢掉。
    pub(crate) fn stop_links(&self) {
        let on = {
            let mut s = self.linking.state();
            s.answers = None;
            s.pairing.end(None, No::Over);
            s.on.take()
        };
        self.linking.changed.notify_all();
        self.stop_helping_now();
        if let Some(on) = on {
            on.network.stop();
        }
    }

    /// 手机上 app 开着没有：切到后台就断开，免得费电。
    pub(crate) fn links_asleep(&self, asleep: bool) {
        let before = std::mem::replace(&mut self.linking.state().asleep, asleep);
        if before != asleep {
            self.settle_links();
        }
    }

    #[cfg(test)]
    pub(crate) fn use_links(&self, links: Arc<Links>) {
        let (network, me) = links.parts();
        self.linking.state().on = Some(On { network, me, links });
    }

    /// 开着的话，和别的设备之间的。每次现拿：关了再开就是新的一份。
    pub(crate) fn links(&self) -> Option<Arc<Links>> {
        self.linking.state().on.as_ref().map(|on| on.links.clone())
    }

    /// 和一台设备之间的线；没有的话说为什么，给用户看。
    pub(crate) fn link_to(&self, device: &DeviceKey) -> Result<Arc<Line>, String> {
        let trouble = {
            let s = self.linking.state();
            if let Some(on) = &s.on {
                let unknown = "还不知道它在哪里，等它连过来";
                return on.links.to(device).ok_or(unknown.into());
            }
            s.trouble.as_ref().map(|(why, _)| why.clone())
        };
        Err(match self.links_switched_on() {
            Ok(false) => OFF_SAYS.into(),
            _ => trouble.unwrap_or_else(|| "网络还没有准备好".into()),
        })
    }

    fn links_switched_on(&self) -> DbResult<bool> {
        Ok(self.config::<bool>(OFF)? != Some(true))
    }

    fn links_wanted(&self) -> DbResult<Want> {
        if !self.links_switched_on()? {
            return Ok(Want::No);
        }
        let (any, helps) = (!self.devices()?.is_empty(), self.helps()?);
        let s = self.linking.state();
        Ok(match () {
            () if s.answers.is_none() => Want::No,
            () if s.pairing.is_on() || helps || any && !s.asleep => Want::Yes,
            // 刚谈完：最后一句“不同意”要送得到
            () => {
                let ended = s.pairing.ended_for().map(|t| LINGER.saturating_sub(t));
                let removed = s.removed.filter(|_| !s.asleep);
                let removed = removed.map(|t| FAREWELL.saturating_sub(t.elapsed()));
                match ended.max(removed) {
                    Some(left) if !left.is_zero() => Want::ForNow(left),
                    _ => Want::No,
                }
            }
        })
    }

    /// 网络该开就开，该关就关。在另一个线程里做：取私钥可能要等用户解锁钥匙串。
    pub(crate) fn settle_links(&self) {
        if let Some(me) = self.me.upgrade() {
            std::thread::spawn(move || me.settle_now());
        }
    }

    fn settle_now(&self) {
        let _one = (self.linking.switching.lock()).unwrap_or_else(PoisonError::into_inner);
        loop {
            let pairing = self.linking.state().pairing.is_busy();
            if self.linking.helping.due(pairing) {
                self.reopen_links();
            }
            let on = self.linking.state().on.is_some();
            let done = match (self.links_wanted(), on) {
                (Ok(Want::Yes), false) => self.open_links(),
                (Ok(Want::ForNow(left)), true) => {
                    drop(self.linking.wait(self.linking.state(), left));
                    Ok(())
                }
                (Ok(Want::No), true) => {
                    let on = self.linking.state().on.take();
                    on.iter().for_each(|on| on.network.stop());
                    self.linking.everywhere.clear();
                    self.stop_helping_now();
                    Ok(())
                }
                // 正在配对时才让陌生人连进来
                (Ok(_), _) => match self.relist() {
                    Ok(()) => return,
                    Err(e) => Err(e.to_string()),
                },
                (Err(e), _) => Err(e.to_string()),
            };
            if let Err(why) = done {
                self.linking.state().trouble = Some((why, Instant::now()));
                self.linking.changed.notify_all();
                return;
            }
        }
    }

    /// 重新打开网络，用上刚知道的。正说着的话先说完；正在换的时候，来问的都等着。
    fn reopen_links(&self) {
        let changed = self.linking.helping.changed_at();
        let Some(on) = self.linking.state().on.clone() else {
            // 本来就没有开，要开的话会用上新的
            return self.linking.helping.reopened(changed);
        };
        // 等的时候关掉了、移除了最后一台：不换了，照旧马上断
        let still =
            || self.linking.state().on.is_some() && matches!(self.links_wanted(), Ok(Want::Yes));
        let user = self.linking.state().pairing.is_on();
        let own = self.own_keys(user).ok();
        let Some(own) = own.filter(|own| own.me.key() == on.me.key()) else {
            // 私钥换了、取不到：从头开，开不了的话由那里说为什么
            self.linking.state().on = None;
            on.network.stop();
            return self.linking.helping.reopened(changed);
        };
        let mut port = None;
        let start = || {
            let (network, used) = self.new_network(own.seed)?;
            port = used;
            Ok(network)
        };
        match on.links.reopen(Patience::default(), &still, start) {
            Ok(false) => return,
            Ok(true) => {
                let mut s = self.linking.state();
                (s.trouble, s.port) = (None, port);
                s.greeted.clear();
            }
            // 启动不了，已经停了：从头开一次，由那里说为什么
            Err(_) => self.linking.state().on = None,
        }
        self.linking.helping.reopened(changed);
        self.linking.changed.notify_all();
    }

    /// 启动一个网络，返回它最好用哪个端口。
    fn new_network(&self, seed: NetworkSeed) -> Result<(Arc<dyn Network>, Option<u16>), String> {
        let port = self.config::<u16>(PORT);
        let port = port.map_err(|e| format!("账本出错：{e}"))?;
        let network = match &self.options.network {
            Some(start) => start(seed, port.unwrap_or(0))?,
            None => self.start_network(seed, port.unwrap_or(0))?,
        };
        Ok((network, port))
    }

    fn open_links(&self) -> Result<(), String> {
        // 用户正在配对，才可以弹窗问钥匙串
        let user = self.linking.state().pairing.is_on();
        let own = match self.own_keys(user) {
            Ok(own) => own,
            Err(e) => {
                self.linking.state().identity = e.now();
                return Err(e.to_string());
            }
        };
        let failed = |e: rusqlite::Error| format!("账本出错：{e}");
        let (network, port) = self.new_network(own.seed)?;
        let me = own.me;
        let links = Links::new(network, me.clone(), self.streams.clone());
        let network = links.network();
        for (device, (at, _)) in self.store.tx(known_links).map_err(failed)? {
            links.at(device.parse()?, at);
        }
        let mut s = self.linking.state();
        // 正好在这时要退出了
        let Some(inner) = s.answers.clone() else {
            network.stop();
            return Ok(());
        };
        let core = self.me.clone();
        links.listen(Arc::new(Front { core, inner }));
        s.on = Some(On { network, me, links });
        (s.trouble, s.port, s.identity) = (None, port, IdentityNow::Fine);
        s.greeted.clear();
        self.linking.changed.notify_all();
        Ok(())
    }

    /// 真的网络，在单独的进程里。只在这一处启动。
    fn start_network(&self, seed: NetworkSeed, port: u16) -> Result<Arc<dyn Network>, String> {
        let helper = self.options.helper.clone().ok_or("找不到自己的程序")?;
        let mut setup = Setup {
            port,
            ..Setup::new(helper, seed)
        };
        (self.set_up_helping(&mut setup)).map_err(|e| format!("账本出错：{e}"))?;
        Ok(Arc::new(Process::start(setup)))
    }

    /// 开着的网络；正在开就等它开好。
    fn links_ready(&self) -> CommandResult<On> {
        let since = Instant::now();
        self.settle_links();
        let mut s = self.linking.state();
        loop {
            if let Some(on) = &s.on {
                return Ok(on.clone());
            }
            if let Some((why, _)) = s.trouble.as_ref().filter(|(_, at)| *at >= since) {
                return Err(not_ready(why));
            }
            let Some(left) = OPENING.checked_sub(since.elapsed()) else {
                return Err(not_ready("网络一直没有准备好，过一会儿再试"));
            };
            s = self.linking.wait(s, left);
        }
    }

    /// 常驻进程每秒调用一次。
    pub(crate) fn tick_links(&self) -> DbResult<()> {
        let (settle, port) = {
            let mut s = self.linking.state();
            let over = s.pairing.expire();
            let again = s.trouble.as_ref().filter(|_| s.on.is_none());
            let again = again.is_some_and(|(_, at)| at.elapsed() >= RETRY);
            let port = s.on.as_ref().and_then(|on| on.network.port());
            let port = port.filter(|p| s.port != Some(*p));
            s.port = port.or(s.port);
            // 正在换的不用再催
            let idle = self.linking.switching.try_lock().is_ok();
            let changed = idle && self.linking.helping.due(s.pairing.is_busy());
            (over || again || changed, port)
        };
        self.retry_helping();
        self.repass();
        self.note_traffic(false)?;
        if settle {
            self.linking.changed.notify_all();
            self.settle_links();
        }
        if let Some(p) = port {
            self.set_config(PORT, Some(json!(p)))?;
        }
        self.greet_all()?;
        self.tell_words()?;
        self.ask_stored()?;
        self.tell_waiting()
    }

    /// 打开、关掉总开关。关掉的话，和别的设备之间的马上断开。
    pub(crate) fn set_linking(&self, on: bool) -> CommandResult<()> {
        self.set_config(OFF, (!on).then(|| json!(true)))?;
        if !on {
            self.stop_pairing();
        }
        // 用户刚打开的，马上再试，不等上次没有开起来的
        self.settle_links();
        Ok(())
    }

    /// 记下一台设备在哪里、给了这一台什么；空的保持原来的。
    fn note_link(
        &self,
        device: &DeviceKey,
        at: Option<&Address>,
        gives: Option<DeviceRights>,
    ) -> DbResult<()> {
        let key = device.to_string();
        let now = self.store.tx(|tx| {
            // 刚好在这时移除了的，不留下
            if !devices_in(tx)?.iter().any(|d| d.key == *device) {
                return Ok(None);
            }
            let old = tx
                .prepare_cached("SELECT address, gives FROM device_links WHERE device = ?1")?
                .query_row([&key], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })
                .optional()?;
            let address = at.map(|a| to_value(a).to_string());
            let gives = gives.map(|g| to_value(&g).to_string());
            let new = match &old {
                Some((a, g)) => (address.or(Some(a.clone())), gives.or(g.clone())),
                None => (address, gives),
            };
            let Some(address) = new.0 else {
                return Ok(None);
            };
            if old != Some((address.clone(), new.1.clone())) {
                tx.execute(
                    "INSERT OR REPLACE INTO device_links(device, address, gives) VALUES(?1, ?2, ?3)",
                    params![key, address, new.1],
                )?;
            }
            json_column(&address).map(Some)
        })?;
        if let (Some(at), Some(links)) = (now, self.links()) {
            links.at(*device, at);
        }
        self.relist()
    }

    /// “我的设备”那一页。看的时候顺便在后台问候各台，下一次来看就知道在不在线。
    pub(crate) fn devices_info(&self) -> CommandResult<DevicesInfo> {
        let (all, known) = (self.devices()?, self.store.tx(known_links)?);
        let own = self.own_card()?;
        let on = self.links_switched_on()?;
        let introduced = self.introduced(&all, &own.name)?;
        let (removed, untold) = (self.told_removed(&all)?, self.untold(&all)?);
        let mut through = self.introducers()?;
        let (running, trouble, identity) = {
            let s = self.linking.state();
            let network = s.on.as_ref().and_then(|on| on.network.trouble());
            let trouble = network.or_else(|| s.trouble.as_ref().map(|(why, _)| why.clone()));
            (s.on.is_some(), trouble, s.identity)
        };
        let devices = all.into_iter().map(|device| {
            self.greet_soon(&device.key);
            let state = running.then(|| match self.link_to(&device.key) {
                Ok(line) => LinkState::of(&line),
                Err(why) => LinkState::Down { why },
            });
            let gives = known.get(&device.key.to_string()).and_then(|(_, g)| *g);
            DeviceNow {
                through: through.remove(&device.key),
                device,
                gives,
                state,
            }
        });
        Ok(DevicesInfo {
            name: own.name,
            kind: own.kind,
            on,
            identity,
            trouble,
            devices: devices.collect(),
            introduced,
            removed,
            untold,
        })
    }

    /// 移除了一台：不再去连它，没有别的设备了就关掉网络。
    pub(crate) fn forget_link(&self, device: &DeviceKey) -> DbResult<()> {
        self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM device_links WHERE device = ?1",
                [device.to_string()],
            )
        })?;
        if let Some(links) = self.links() {
            links.forget(device);
            self.linking.state().removed = Some(Instant::now());
        }
        self.linking.everywhere.forget(device);
        self.linking.words.forget(device);
        self.linking.giving.forget(device);
        self.forget_offer(device)?;
        self.settle_links();
        Ok(())
    }

    /// 数据是从另一台机器复制来的，或私钥打不开了：用户决定了怎么办。
    /// `new`：换一份新的，原来认得的都要重新配对；否则接着用，原来那台机器不再用了。
    pub(crate) fn set_identity(&self, new: bool) -> CommandResult<()> {
        let now = self.linking.state().identity;
        if now == IdentityNow::Fine {
            return Err(not_ready("这一台没有要决定的"));
        }
        if new {
            // 它们认的是原来的那一把，留着也连不上
            for d in self.devices()? {
                self.drop_device(&d.key, false)?;
            }
            self.store.tx(words::clear)?;
            self.renew_keys()?;
        } else {
            self.keep_keys().map_err(|e| match e {
                NoKeys::Lost => not_ready("原来的私钥打不开，只能换新的"),
                e => not_ready(e.to_string()),
            })?;
        }
        self.linking.state().identity = IdentityNow::Fine;
        self.settle_links();
        Ok(())
    }
}
