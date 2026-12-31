//! 换一个网络进程，不弄断正说着的话。知道了新的帮忙连接的设备就要换：能连哪些端口、认哪几张证书，
//! 是它启动时定死的，正在跑的改不了。
//!
//! 1. 等到没有正在问、正在答的（[`Doors::shut`]）；一直有的话先不接新的，再等不到就不等了；
//! 2. 接进来的流都**好好说完**再关：问的一方看到的是“说完了”，不是断了，就知道刚发的那一问肯定没有做，
//!    过一会儿自己再问（ask.rs）；
//!    从这以后，到旧的网络停下，新来的流不谈，在核对是谁以前就断开（[`Doors::guest`]）：等不了它们说完，
//!    谈到一半断了，问的一方可能已经全发出去了，不知道做了没有；
//! 3. 网络进程把最后几个字节送到了才退出（[`Network::leave`]），再启动新的。这时来问的都等着。
//!
//! 转发着的端口不等：会开很久，等不到它说完，旧的网络一停就断，由用它的程序重新连。
//! 移除设备、收回权限、关掉总开关都不经过这里，照旧马上断。

use std::{
    collections::HashMap,
    net::IpAddr,
    os::unix::net::UnixStream,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use super::{
    control::Known,
    lock,
    network::{Address, CertificateSum, Incoming, Network, NetworkKey, Route},
    secure::Cut,
};

/// 先等多久：这期间照常接新的，正好有一刻空着就换。
const FREE: Duration = Duration::from_secs(10);
/// 总共最多等多久。
const MOST: Duration = Duration::from_secs(20);
/// 接进来的流都说完，最多等多久：陌生人连上来不说话的，不等它。
const FAREWELL: Duration = Duration::from_secs(1);
/// 正在换的时候，来用网络的最多等多久。
const CHANGING: Duration = Duration::from_secs(20);

/// 各等多久，测试里短一些。
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    pub free: Duration,
    pub most: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        let (free, most) = (FREE, MOST);
        Self { free, most }
    }
}

/// 正在问、正在答的有几个，现在接不接新的。
#[derive(Default)]
pub struct Doors {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    shut: bool,
    /// 换过几次网络
    turn: u64,
    /// 正在问的、正在答的
    busy: usize,
    /// 接进来的流
    guests: usize,
    /// 道别完了，旧的网络还没有停
    leaving: bool,
    /// 其中等着下一问的，要叫醒它们才会走
    idle: HashMap<u64, Cut>,
    last: u64,
}

/// 正在问或答一句，丢掉就是完了。
pub(super) struct Busy(Arc<Doors>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.state().busy -= 1;
        self.0.changed.notify_all();
    }
}

/// 接进来的一条流，丢掉就是走了。
pub(super) struct Guest(Arc<Doors>);

impl Drop for Guest {
    fn drop(&mut self) {
        self.0.state().guests -= 1;
        self.0.changed.notify_all();
    }
}

/// 关着门。丢掉就打开。
struct Shut<'a>(&'a Doors);

impl Drop for Shut<'_> {
    fn drop(&mut self) {
        let mut s = self.0.state();
        (s.shut, s.turn) = (false, s.turn + 1);
        drop(s);
        self.0.changed.notify_all();
    }
}

impl Doors {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }
    fn wait<'a>(&self, s: MutexGuard<'a, State>, most: Duration) -> MutexGuard<'a, State> {
        let r = self.changed.wait_timeout(s, most);
        r.unwrap_or_else(PoisonError::into_inner).0
    }

    /// 要问了：正在换网络就等它换好。返回现在是第几个网络，等不到就没有。
    pub(super) fn open(&self) -> Option<u64> {
        let until = Instant::now() + CHANGING;
        let mut s = self.state();
        while s.shut {
            let left = until.checked_duration_since(Instant::now())?;
            s = self.wait(s, left);
        }
        Some(s.turn)
    }

    /// 要在第 `turn` 个网络的流上发一问。已经换了、正要换就没有，那条流不能再用。
    pub(super) fn ask(self: &Arc<Self>, turn: u64) -> Option<Busy> {
        let mut s = self.state();
        (!s.shut && s.turn == turn).then(|| {
            s.busy += 1;
            Busy(self.clone())
        })
    }

    /// 现在是第几个网络；正在换就没有。
    pub(super) fn now(&self) -> Option<u64> {
        let s = self.state();
        (!s.shut).then_some(s.turn)
    }

    /// 还是不是第 `turn` 个网络。
    pub(super) fn is(&self, turn: u64) -> bool {
        self.now() == Some(turn)
    }

    /// 接进来一条流。旧的网络马上要停时没有：一个字都不能和它谈。
    pub(super) fn guest(self: &Arc<Self>) -> Option<Guest> {
        let mut s = self.state();
        (!s.leaving).then(|| {
            s.guests += 1;
            Guest(self.clone())
        })
    }

    /// 等着门关上，关上了就没有在等下一问的。
    fn shut<'a>(
        &'a self,
        patience: Patience,
        still: &dyn Fn() -> bool,
    ) -> Option<(Shut<'a>, Vec<Cut>)> {
        let since = Instant::now();
        let mut shut = None;
        loop {
            // 不能拿着锁去问
            if !still() {
                return None;
            }
            let mut s = self.state();
            let waited = since.elapsed();
            let go = s.busy == 0 || waited >= patience.most;
            if go || waited >= patience.free {
                s.shut = true;
                // 不能用 `get_or_insert`：多出来的那个丢掉时会要这里拿着的锁
                shut.get_or_insert_with(|| Shut(self));
            }
            // 等着下一问的先走，正在答的答完自己会走
            let idle: Vec<_> = match s.shut {
                true => s.idle.drain().map(|(_, cut)| cut).collect(),
                false => vec![],
            };
            if go {
                return Some((shut?, idle));
            }
            if idle.is_empty() {
                drop(self.wait(s, Duration::from_millis(100)));
            } else {
                drop(s);
                idle.iter().for_each(Cut::hush);
            }
        }
    }

    /// 接进来的都走了，或不等了。之后不再接，直到 [`Self::left`]。
    fn farewell(&self) {
        let until = Instant::now() + FAREWELL;
        let mut s = self.state();
        while s.guests > 0
            && let Some(left) = until.checked_duration_since(Instant::now())
        {
            s = self.wait(s, left);
        }
        // 看到没有人了和不再接，中间不能隔开
        s.leaving = true;
    }

    /// 旧的网络停了。
    fn left(&self) {
        self.state().leaving = false;
    }
}

impl Guest {
    /// 要等下一问了。`false`：正要换网络，不等了，说完就走。
    pub fn waits(&self, cut: Cut) -> Option<u64> {
        let mut s = self.0.state();
        if s.shut {
            return None;
        }
        s.last += 1;
        let id = s.last;
        s.idle.insert(id, cut);
        Some(id)
    }

    /// `waits` 给的那一次等完了：来了一问，或断了。来了的，做不做得了；做不了的一点都不能做。
    pub fn begins(&self, id: u64) -> Option<Busy> {
        let mut s = self.0.state();
        s.idle.remove(&id);
        (!s.shut).then(|| {
            s.busy += 1;
            Busy(self.0.clone())
        })
    }
}

/// 可以换的网络。换的时候来用它的等着，拿着它的都不用知道换了。
pub struct Switch {
    now: Mutex<Now>,
    changed: Condvar,
}

struct Now {
    /// 正在换就没有
    network: Option<Arc<dyn Network>>,
    stopped: bool,
}

impl Switch {
    pub fn new(network: Arc<dyn Network>) -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(Now {
                network: Some(network),
                stopped: false,
            }),
            changed: Condvar::new(),
        })
    }

    fn put(&self, network: Arc<dyn Network>) {
        let mut now = lock(&self.now);
        if now.stopped {
            drop(now);
            return network.stop();
        }
        now.network = Some(network);
        drop(now);
        self.changed.notify_all();
    }

    fn now(&self) -> Option<Arc<dyn Network>> {
        lock(&self.now).network.clone()
    }

    /// 正在换就等，最多等到 `until`。
    fn get(&self, until: Option<Instant>) -> Result<Arc<dyn Network>, String> {
        let mut now = lock(&self.now);
        loop {
            if now.stopped {
                return Err("网络停了".into());
            }
            if let Some(n) = &now.network {
                return Ok(n.clone());
            }
            let left = until.map(|t| t.saturating_duration_since(Instant::now()));
            if left.is_some_and(|l| l.is_zero()) {
                return Err("网络正在重新打开".into());
            }
            let wait = left.unwrap_or(CHANGING);
            let r = self.changed.wait_timeout(now, wait);
            now = r.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn soon(&self) -> Result<Arc<dyn Network>, String> {
        self.get(Some(Instant::now() + CHANGING))
    }
}

impl Network for Switch {
    fn address(&self) -> Result<Address, String> {
        self.soon()?.address()
    }
    fn connect(&self, to: &Address, within: Duration) -> Result<UnixStream, String> {
        self.soon()?.connect(to, within)
    }
    fn accept(&self) -> Result<Incoming, String> {
        loop {
            let n = self.get(None)?;
            match n.accept() {
                // 换掉的那个停了，接着听新的
                Err(_) if self.now().is_none_or(|now| !Arc::ptr_eq(&now, &n)) => {}
                r => return r,
            }
        }
    }
    fn moved(&self) {
        // 正在换的，新的那个本来就从头看
        if let Some(n) = self.now() {
            n.moved();
        }
    }
    fn route(&self, to: &NetworkKey) -> Option<Route> {
        self.now()?.route(to)
    }
    fn stop(&self) {
        let network = {
            let mut now = lock(&self.now);
            now.stopped = true;
            now.network.take()
        };
        self.changed.notify_all();
        if let Some(n) = network {
            n.stop();
        }
    }
    fn port(&self) -> Option<u16> {
        self.now()?.port()
    }
    fn trouble(&self) -> Option<String> {
        self.now()?.trouble()
    }
    fn known(&self, known: Known) {
        if let Ok(n) = self.soon() {
            n.known(known);
        }
    }
    fn near(&self, certificate: CertificateSum, ips: Vec<IpAddr>) {
        if let Ok(n) = self.soon() {
            n.near(certificate, ips);
        }
    }
}

/// 换一个网络。`still`：还要不要换，等的时候一直问；不要了就什么都没有动，返回 `false`。
/// `start` 启动新的：这时旧的已经停了，端口也让出来了。启动不了的话，网络就停了。
pub(super) fn reopen(
    doors: &Doors,
    switch: &Switch,
    patience: Patience,
    still: &dyn Fn() -> bool,
    forget: &dyn Fn(),
    start: impl FnOnce() -> Result<Arc<dyn Network>, String>,
) -> Result<bool, String> {
    let Some((_shut, idle)) = doors.shut(patience, still) else {
        return Ok(false);
    };
    idle.iter().for_each(Cut::hush);
    forget();
    doors.farewell();
    let old = lock(&switch.now).network.take();
    if let Some(old) = old {
        old.leave();
        old.stop();
    }
    doors.left();
    match start() {
        Ok(n) => switch.put(n),
        Err(why) => {
            switch.stop();
            return Err(why);
        }
    }
    // 到了时限、没有等完的那几条，也不能留着
    forget();
    Ok(true)
}
