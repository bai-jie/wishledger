//! 帮忙连接：这一台有公网地址，让我的其他设备经它找到对方，直连不了时由它中转。见 docs/design/devices.md。
//!
//! - 打开以后开两样：中转（`link/relay.rs`，TCP），和网络进程在同一个数字的 UDP 端口上回答“从外面看，你在哪里”；
//! - 放行的只有认得的设备（[`Core::relist`]），移除的马上断开。正在配对时网络进程让陌生人连进来，中转不让；
//! - 地址、端口、证书在两台互相问候时告诉对方（`Offer`）。对方核对过是这一台说的才收，所以换了也这样传过去，
//!   不用另外签名。收到的一方只用“我的设备”给的：中转看得到谁和谁连、什么时候、多少字节。
//!
//! 证书的私钥由网络私钥算出来，不另外存：换了网络私钥，才换证书。

use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Core, On, error, known_links, not_ready, words};
use crate::{
    builtin::net::is_public,
    capability::to_value,
    command::{CommandErrorCode, CommandResult},
    core::json_column,
    devices::DeviceKey,
    ledger::DbResult,
    link::{
        ask::Answer,
        certificate::CertificateSeed,
        code::Code,
        control::{Known, NetworkSeed},
        links::Line,
        network::{CertificateSum, NetworkKey, Relay},
        process::Setup,
        relay::{self, Pass, RelayProcess},
    },
    ports::own::Mark,
};

/// 打开着时才有这一项设置。
pub(crate) const HELPING: &str = "helping";
/// 请另一台从外面试连。
pub(super) const TRY: &str = "/helping/try";
/// 试连最多等多久。
const TRYING: Duration = Duration::from_secs(5);
/// 刚关掉的进程还没有放开端口时，等它多久。
const FREED: Duration = Duration::from_secs(3);
/// 知道了新的地址，过多久重新打开网络：让正说着的那句话说完。
const SETTLE: Duration = Duration::from_secs(2);
/// 多久把流量记进账本一次，留多少天。
const NOTE: Duration = Duration::from_secs(60);
const DAYS: i64 = 30;
const DAY: i64 = 86_400_000;
/// 配对好了以后，等那台说它帮忙连接，最多等多久。
const TOLD: Duration = Duration::from_secs(60);
/// 一台帮忙连接的，最多记几个局域网地址。
const NEAR: usize = 4;
/// 域名最长多少（RFC 1035）。
const NAME: usize = 253;

/// 打开时用户写的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HelpingAt {
    /// 从外面看，这一台在哪里：公网 IP 或域名
    pub address: String,
    /// TCP 和 UDP 是同一个数字
    pub port: u16,
}

/// 问候时告诉对方的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Offer {
    pub address: String,
    pub port: u16,
    pub certificate: CertificateSum,
    /// 在它的局域网里是哪几个地址，端口一样。只跟“我的设备”说；旧版没有
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub near: Vec<IpAddr>,
}

/// 帮忙连接现在怎样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HelpingNow {
    /// 没有打开就没有
    pub at: Option<HelpingAt>,
    /// 真的开着；常驻进程没有在跑时没有
    pub running: bool,
    /// 常驻进程在跑；还没有开起来、又没有原因的，就是正在打开
    #[serde(default)]
    pub serving: bool,
    /// 为什么用不了
    pub trouble: Option<String>,
    /// 哪几台“我的设备”在帮这一台
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub helpers: Vec<String>,
    /// 经中转连着这一台的设备叫什么
    pub connected: Vec<String>,
    /// 今天、最近 30 天转了多少字节
    pub today: u64,
    pub month: u64,
    /// 刚打开时检查出来的，给用户看
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<String>,
}

/// 开着的那一份。
#[derive(Default)]
pub(crate) struct Helping(Mutex<State>);

#[derive(Default)]
struct State {
    relay: Option<(HelpingAt, Arc<RelayProcess>)>,
    own: Option<NetworkKey>,
    /// 从外面看这一台在哪里，打开时查到的
    outside: Vec<SocketAddr>,
    /// 中转没有开起来的原因
    trouble: Option<String>,
    /// 上次给两个进程的名单
    sent: Option<Known>,
    /// 已经记进账本的流量，和什么时候记的
    counted: u64,
    noted: Option<Instant>,
    /// 帮忙连接的设备变了，要重新打开网络
    changed: Option<Instant>,
    /// 上次找不到地址的域名：刚开机时可能还没有网络
    missing: Vec<(String, u16)>,
    /// 上次没有打开的端口
    closed: Option<u16>,
    /// 上面两样什么时候再试
    tried: Option<Instant>,
    /// 正在和一台帮忙连接的设备配对，它还没有说过自己帮忙：先照配对码里写的用
    borrowed: Option<Borrowed>,
    /// 上次给中转的临时口令，和到什么时候
    passed: Option<(String, Instant)>,
}

#[derive(Clone)]
struct Borrowed {
    relay: Relay,
    word: String,
    /// 配对好了，等到这时还没有听到它说就不用了
    until: Option<Instant>,
}

impl Helping {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 该重新打开网络了。配对到一半时不打断，除非就是为了它。
    pub(super) fn due(&self, pairing: bool) -> bool {
        let s = self.state();
        let now = s.changed.is_some_and(|t| t.elapsed() >= SETTLE);
        now && (!pairing || s.borrowed.as_ref().is_some_and(|b| b.until.is_none()))
    }

    /// 要重新打开网络，是什么时候知道的。
    pub(super) fn changed_at(&self) -> Option<Instant> {
        self.state().changed
    }

    /// 为 `since` 时知道的重新打开过了。打开的时候又知道了新的，还要再来一次。
    pub(super) fn reopened(&self, since: Option<Instant>) {
        self.state().changed.take_if(|t| Some(*t) == since);
    }

    /// 等着重新打开。
    #[cfg(test)]
    pub(super) fn changes(&self) -> bool {
        self.state().changed.is_some()
    }

    pub(super) fn reopen(&self, soon: bool) {
        let now = Instant::now();
        let at = if soon { now.checked_sub(SETTLE) } else { None };
        self.state().changed = Some(at.unwrap_or(now));
    }
}

fn certificate(seed: &NetworkSeed) -> CertificateSeed {
    let mut sum = Sha256::new();
    sum.update("wishledger relay certificate\0");
    sum.update(seed.0);
    CertificateSeed(sum.finalize().into())
}

/// 地址或域名现在是哪几个 IP，IPv4 在前。
fn resolve(address: &str, port: u16) -> Vec<SocketAddr> {
    let found = (address, port).to_socket_addrs();
    let mut all: Vec<_> = found.map(Iterator::collect).unwrap_or_default();
    all.sort_by_key(SocketAddr::is_ipv6);
    all.dedup();
    all
}

/// 其中局域网里的，最多 [`NEAR`] 个，顺序总是一样。`172.` 的多半是虚拟的网卡，放在后面。
fn near(ips: impl IntoIterator<Item = IpAddr>) -> Vec<IpAddr> {
    let private = |ip: IpAddr| match ip {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    };
    let all: BTreeSet<_> = (ips.into_iter().filter_map(private))
        .map(|ip| (ip.octets()[0] == 172, ip))
        .collect();
    all.into_iter()
        .take(NEAR)
        .map(|(_, ip)| ip.into())
        .collect()
}

/// 直连着的那台是不是和这一台在同一个局域网里：这样的话，它连不连得到都说明不了外面的能不能。
/// `own`：这一台的地址；`outside`：从外面看这一台在哪里。
fn beside(there: IpAddr, own: &[SocketAddr], outside: IpAddr) -> bool {
    // 在外面看也是同一个地址的，是路由器把它转了回来
    if !is_public(there) || there == outside {
        return true;
    }
    // 同一个局域网里的 IPv6 地址也是公网的，前一半一样
    let IpAddr::V6(there) = there else {
        return false;
    };
    let half = |ip: Ipv6Addr| ip.to_bits() >> 64;
    own.iter()
        .any(|a| matches!(a.ip(), IpAddr::V6(ip) if half(ip) == half(there)))
}

/// 写得对不对：不解析，只看是不是 IP 或域名。
fn check_address(text: &str) -> CommandResult<String> {
    let bad = |m: &str| Err(error(CommandErrorCode::Invalid, m));
    let text = text.trim().trim_end_matches('.').to_lowercase();
    let text = text
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if text.parse::<IpAddr>().is_ok() {
        return Ok(text);
    }
    let label = |l: &str| {
        let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        (1..=63).contains(&l.len()) && l.bytes().all(ok) && !l.starts_with('-') && !l.ends_with('-')
    };
    let last_is_word = text
        .rsplit('.')
        .next()
        .is_some_and(|l| l.contains(|c: char| c.is_ascii_alphabetic()));
    if text.len() > NAME || !text.contains('.') || !text.split('.').all(label) || !last_is_word {
        return bad(
            "地址要写成公网 IP 或域名，如 203.0.113.5、home.example.com，不带端口和 http://",
        );
    }
    Ok(text)
}

fn firewall(port: u16) -> String {
    format!(
        "{port} 端口的 TCP 和 UDP 都要放行：VPS 在服务商的网页上（安全组、防火墙规则）放行，家里的在路由器上转发到这一台；机器自己有防火墙的也要放行"
    )
}

/// 等到端口能用；别的程序占着就是出错。
fn wait_free<T>(mut open: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let until = Instant::now() + FREED;
    loop {
        match open() {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            r => return r,
        }
    }
}

fn busy(kind: &str, port: u16, e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse => {
            format!("{kind} 端口 {port} 已经被别的程序占用，换一个端口")
        }
        std::io::ErrorKind::PermissionDenied => {
            format!("{kind} 端口 {port} 不让用：1024 以下的要管理员，换一个大一些的")
        }
        _ => format!("{kind} 端口 {port} 打不开：{e}"),
    }
}

impl Core {
    /// 帮忙连接用着的端口，没有打开就没有。转发端口时不能转到它。
    pub(crate) fn relay_port(&self) -> DbResult<Option<u16>> {
        Ok(self.config::<HelpingAt>(HELPING)?.map(|h| h.port))
    }

    /// 打开了没有。打开着的时候，还没有认得别的设备也开着网络。
    pub(super) fn helps(&self) -> DbResult<bool> {
        Ok(self.relay_port()?.is_some())
    }

    /// 要打开网络了：用得着哪几台帮忙，自己要不要帮忙。自己的中转也在这里开。
    pub(super) fn set_up_helping(&self, setup: &mut Setup) -> DbResult<()> {
        let mut missing = vec![];
        let borrowed = self.linking.helping.state().borrowed.clone();
        let mut word = borrowed
            .as_ref()
            .map(|b| (b.relay.certificate, b.word.clone()));
        for (key, offer) in self.offers()? {
            // 域名现在指向哪里，每次打开网络都重新问
            if let Some(at) = resolve(&offer.address, offer.port).first() {
                let relay = Relay {
                    at: *at,
                    certificate: offer.certificate,
                };
                let pass = word.take_if(|(c, _)| *c == offer.certificate);
                setup.relays.push(crate::link::network::Helping {
                    host: Some(key),
                    pass: pass.map(|(_, word)| word),
                    relay,
                    near: offer.near,
                });
            } else {
                missing.push((offer.address, offer.port));
            }
        }
        if let (Some(b), Some((_, pass))) = (borrowed, word) {
            setup.relays.push(crate::link::network::Helping {
                pass: Some(pass),
                ..b.relay.into()
            });
        }
        let own = self.config::<HelpingAt>(HELPING)?;
        if own.is_none() {
            self.stop_helping_now();
        }
        {
            let mut s = self.linking.helping.state();
            (s.missing, s.closed, s.tried) = (missing, None, Some(Instant::now()));
        }
        let Some(at) = own else {
            return Ok(());
        };
        setup.port = at.port;
        setup.outside = resolve(&at.address, at.port);
        // 刚停的那个网络进程可能还占着：等它放开，不然会换成别的端口
        let udp = wait_free(|| UdpSocket::bind(("0.0.0.0", at.port)));
        let udp = udp.map(drop).map_err(|e| busy("UDP", at.port, &e));
        let started = udp.and_then(|()| self.start_relay(&at, setup));
        let own = setup.key.key().ok();
        {
            let mut s = self.linking.helping.state();
            (s.own, s.sent) = (own, None);
            s.outside.clone_from(&setup.outside);
            s.trouble = started.err();
            s.closed = s.trouble.is_some().then_some(at.port);
            if setup.outside.is_empty() {
                s.missing.push((at.address.clone(), at.port));
            }
            if setup.outside.is_empty() && s.trouble.is_none() {
                s.trouble = Some(format!("找不到域名 {} 的地址", at.address));
            }
        }
        setup.known = self.allowed()?;
        Ok(())
    }

    /// 上次有域名找不到、端口打不开的，隔一阵在后台再试；有一样好了就重新打开网络。
    pub(super) fn retry_helping(&self) {
        self.drop_borrowed();
        let (missing, closed) = {
            let mut s = self.linking.helping.state();
            let nothing = s.missing.is_empty() && s.closed.is_none();
            if nothing || s.tried.is_some_and(|t| t.elapsed() < super::RETRY) {
                return;
            }
            s.tried = Some(Instant::now());
            (s.missing.clone(), s.closed)
        };
        let me = self.me.clone();
        std::thread::spawn(move || {
            let found = missing.iter().any(|(a, p)| !resolve(a, *p).is_empty());
            let free = closed.is_some_and(|p| {
                relay::listen(p).is_ok() && UdpSocket::bind(("0.0.0.0", p)).is_ok()
            });
            if let Some(me) = me.upgrade().filter(|_| found || free) {
                me.linking.helping.reopen(true);
            }
        });
    }

    fn start_relay(&self, at: &HelpingAt, setup: &mut Setup) -> Result<(), String> {
        let old = self.linking.helping.state().relay.take();
        let relay = match old {
            // 只是重新打开网络：中转不用跟着断
            Some((then, r)) if then.port == at.port && r.trouble().is_none() => r,
            old => {
                drop(old);
                // 听之前就要算自己的
                let own = Mark::new(at.port);
                let sockets = wait_free(|| relay::listen(at.port));
                let sockets = sockets.map_err(|e| busy("TCP", at.port, &e))?;
                let helper = self.options.helper.clone().ok_or("找不到自己的程序")?;
                let seed = certificate(&setup.key);
                let mut with = relay::Setup::new(helper, seed, sockets);
                with.own = Some(own);
                let r = RelayProcess::start(with)?;
                {
                    let mut s = self.linking.helping.state();
                    (s.counted, s.passed) = (0, None);
                }
                Arc::new(r)
            }
        };
        // 自己也连着它：只能用 TCP 的设备要找到这一台，也得经过它
        let own = relay.at([127, 0, 0, 1].into());
        setup.relays.push(own.into());
        self.linking.helping.state().relay = Some((at.clone(), relay));
        Ok(())
    }

    /// 停下中转。直连着的不受影响。
    pub(super) fn stop_helping_now(&self) {
        let _ = self.note_traffic(true);
        let relay = {
            let mut s = self.linking.helping.state();
            (s.own, s.trouble, s.sent, s.closed, s.passed) = Default::default();
            s.outside.clear();
            s.relay.take()
        };
        drop(relay);
    }

    /// 要和配对码里的那台配对。它帮忙连接、这一台还没有从它那里听说过，就先照配对码用它的中转，
    /// 凭口令放行：只放行了 TCP 时，只有这一条路。
    pub(super) fn borrow_relay(&self, code: &Code) -> CommandResult<()> {
        let Some(relay) = &code.at.relay else {
            return Ok(());
        };
        let offers = self.offers()?;
        let mut known = (offers.iter()).filter(|(_, o)| o.certificate == relay.certificate);
        // 帮忙的是第三台，而且已经在用：不用口令。就是那台自己的话，它可能已经不认得这一台了
        let used = known.any(|(key, _)| *key != code.at.key);
        if used || !is_public(relay.at.ip()) || relay.at.port() < 1024 {
            return Ok(());
        }
        self.linking.helping.state().borrowed = Some(Borrowed {
            relay: relay.clone(),
            word: code.password.relay_word(),
            until: None,
        });
        self.linking.helping.reopen(true);
        self.settle_links();
        self.wait_reopened();
        Ok(())
    }

    /// 配对完了。`mine`：配好了一台“我的设备”，它马上会说自己帮不帮忙，先别断开。
    pub(super) fn return_relay(&self, mine: bool) {
        let gone = {
            let mut s = self.linking.helping.state();
            match &mut s.borrowed {
                Some(b) if mine => {
                    b.until = Some(Instant::now() + TOLD);
                    None
                }
                b => b.take(),
            }
        };
        if gone.is_some() {
            self.linking.helping.reopen(false);
        }
    }

    /// 等了太久，那台没有说自己帮忙。
    fn drop_borrowed(&self) {
        let over = |b: &mut Borrowed| b.until.is_some_and(|t| Instant::now() >= t);
        let gone = self.linking.helping.state().borrowed.take_if(over);
        if gone.is_some() {
            self.linking.helping.reopen(false);
        }
    }

    fn wait_reopened(&self) {
        let until = Instant::now() + Duration::from_secs(30);
        while self.linking.helping.state().changed.is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 正显示着配对码的话，中转让拿着口令的那一台进来；停了就不让。
    pub(super) fn repass(&self) {
        let pass = self.linking.state().pairing.relay_pass();
        let relay = {
            let mut s = self.linking.helping.state();
            let Some((_, relay)) = &s.relay else { return };
            let relay = relay.clone();
            if s.passed == pass {
                return;
            }
            s.passed.clone_from(&pass);
            relay
        };
        relay.pass(pass.map(|(word, until)| Pass {
            word,
            seconds: until.saturating_duration_since(Instant::now()).as_secs(),
        }));
    }

    /// 帮不了别的设备了，是为什么。没有打开、wishledger 没有一直开着的不算。
    pub(crate) fn helping_problem(&self) -> CommandResult<Option<String>> {
        if !self.helps()? || self.linking.state().answers.is_none() {
            return Ok(None);
        }
        Ok(self.helping_now()?.trouble)
    }

    /// 认得哪几把网络公钥。帮忙连接时陌生人连不进来，除非正在配对。
    fn allowed(&self) -> DbResult<Known> {
        let links = self.store.tx(known_links)?;
        let keys: BTreeSet<_> = links.values().map(|(at, _)| at.key.0).collect();
        let pairing = self.linking.state().pairing.is_on();
        Ok(Known {
            keys: keys.into_iter().map(NetworkKey).collect(),
            others: pairing || !self.helps()?,
        })
    }

    /// 名单变了就告诉两个进程，不在里面的马上断开。
    pub(super) fn relist(&self) -> DbResult<()> {
        if !self.helps()? {
            return Ok(());
        }
        let known = self.allowed()?;
        let network = self
            .linking
            .state()
            .on
            .as_ref()
            .map(|on| on.network.clone());
        let relay = {
            let mut s = self.linking.helping.state();
            if network.is_none() || s.sent.as_ref() == Some(&known) {
                return Ok(());
            }
            s.sent = Some(known.clone());
            s.relay.as_ref().map(|(_, r)| (r.clone(), s.own))
        };
        if let Some((relay, own)) = relay {
            relay.allow(known.keys.iter().copied().chain(own).collect());
        }
        if let Some(n) = network {
            n.known(known);
        }
        Ok(())
    }

    /// 问候时告诉对方的；没有打开就没有。`ips`：这一台的地址，只有对“我的设备”才给。
    pub(super) fn own_offer(&self, ips: &[SocketAddr]) -> DbResult<Option<Offer>> {
        let Some(at) = self.config::<HelpingAt>(HELPING)? else {
            return Ok(None);
        };
        let s = self.linking.helping.state();
        let relay = s.relay.as_ref().filter(|(_, r)| r.trouble().is_none());
        Ok(relay.map(|(_, r)| Offer {
            certificate: r.at([127, 0, 0, 1].into()).certificate,
            address: at.address,
            port: at.port,
            near: near(ips.iter().map(SocketAddr::ip)),
        }))
    }

    /// 帮这一台的有哪几台：它的网络公钥，和怎么用。
    fn offers(&self) -> DbResult<Vec<(NetworkKey, Offer)>> {
        let links = self.store.tx(known_links)?;
        let all = self.store.tx(|tx| {
            tx.prepare_cached("SELECT device, offer FROM device_helps ORDER BY device")?
                .query_map([], |r| {
                    let (device, offer): (String, String) = (r.get(0)?, r.get(1)?);
                    Ok((device, json_column::<Offer>(&offer)?))
                })?
                .collect::<DbResult<Vec<_>>>()
        })?;
        let key = |(device, offer)| Some((links.get::<String>(&device)?.0.key, offer));
        Ok(all.into_iter().filter_map(key).collect())
    }

    /// 那台说了它帮不帮忙。`said` 是它亲口说的（安全层核对过是谁）。
    pub(super) fn note_offer(&self, who: &DeviceKey, said: Option<Offer>) -> DbResult<()> {
        // 别人的设备不用：它会看到这一台和谁连、什么时候
        let mine = self.device(who)?.is_some_and(|d| d.mine);
        let ok = |o: &Offer| check_address(&o.address).is_ok_and(|a| a == o.address) && o.port > 0;
        let mut new = said.filter(|o| mine && ok(o));
        if let Some(o) = &mut new {
            // 不能让这一台去连局域网里随便哪个端口：中转的都在 1024 以上
            let ips = std::mem::take(&mut o.near);
            o.near = near(ips.into_iter().filter(|_| o.port >= 1024));
        }
        let sum = new.as_ref().map(|o| o.certificate);
        let mut only_near = None;
        let changed = self.store.tx(|tx| {
            let key = who.to_string();
            let old: Option<String> = tx
                .prepare_cached("SELECT offer FROM device_helps WHERE device = ?1")?
                .query_row([&key], |r| r.get(0))
                .optional()?;
            let old = old.map(|o| json_column::<Offer>(&o)).transpose()?;
            if old == new {
                return Ok(false);
            }
            if let (Some(old), Some(new)) = (old, &new) {
                let near = new.near.clone();
                let same = Offer { near, ..old } == *new;
                only_near = same.then(|| (new.certificate, new.near.clone()));
            }
            if new.is_some() {
                words::helps(tx, &key)?;
            }
            match new.map(|o| to_value(&o).to_string()) {
                Some(o) => tx.execute(
                    "INSERT OR REPLACE INTO device_helps(device, offer) VALUES(?1, ?2)",
                    [&key, &o],
                )?,
                None => tx.execute("DELETE FROM device_helps WHERE device = ?1", [&key])?,
            };
            // 它不再帮忙的，下次打开网络时才不用：现在重开会断开已经直连的
            Ok(sum.is_some() && only_near.is_none())
        })?;
        // 它亲口说过了，不用再照配对码里的
        self.linking
            .helping
            .state()
            .borrowed
            .take_if(|b| Some(b.relay.certificate) == sum);
        if changed {
            self.linking.helping.reopen(false);
        }
        // 只换了局域网地址，不用为它断开
        let on = self.linking.state().on.clone();
        if let (Some((certificate, ips)), Some(on)) = (only_near, on) {
            on.network.near(certificate, ips);
        }
        Ok(())
    }

    /// 移除了一台。
    pub(super) fn forget_offer(&self, device: &DeviceKey) -> DbResult<()> {
        self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM device_helps WHERE device = ?1",
                [device.to_string()],
            )
        })?;
        self.relist()
    }

    /// 流量隔一分钟记一次；`now` 是要停了，马上记。
    pub(super) fn note_traffic(&self, now: bool) -> DbResult<()> {
        let more = {
            let mut s = self.linking.helping.state();
            let Some(bytes) = s.relay.as_ref().map(|(_, r)| r.traffic().bytes) else {
                return Ok(());
            };
            let recent = s.noted.is_some_and(|t| t.elapsed() < NOTE);
            if bytes == s.counted || (recent && !now) {
                return Ok(());
            }
            s.noted = Some(Instant::now());
            let counted = std::mem::replace(&mut s.counted, bytes);
            bytes.saturating_sub(counted)
        };
        let day = day_of(self.now());
        self.store.tx(|tx| {
            tx.execute(
                "INSERT INTO relay_days(day, bytes) VALUES(?1, ?2)
                 ON CONFLICT(day) DO UPDATE SET bytes = bytes + ?2",
                params![day, i64::try_from(more).unwrap_or(i64::MAX)],
            )?;
            tx.execute("DELETE FROM relay_days WHERE day < ?1", [day - DAYS])
        })?;
        Ok(())
    }

    /// 打开，或换地址、端口。返回检查出了什么。
    pub(crate) fn help_others(&self, address: &str, port: u16) -> CommandResult<HelpingNow> {
        let invalid = |m: String| Err(error(CommandErrorCode::Invalid, m));
        if cfg!(target_os = "android") {
            return invalid("手机不能帮忙连接：它没有固定的公网地址".into());
        }
        let address = check_address(address)?;
        if port < 1024 {
            return invalid("端口要在 1024 以上，不写就是 7443".into());
        }
        let ips = resolve(&address, port);
        let Some(first) = ips.first() else {
            return invalid(format!(
                "找不到域名 {address} 的地址，检查有没有写错，或域名还没有设好"
            ));
        };
        if let Some(private) = ips.iter().find(|a| !is_public(a.ip())) {
            return invalid(format!(
                "{} 不是公网地址，外面的设备连不到。VPS 的网卡上常常只有内网地址，公网地址在服务商的网页上看；家里的看路由器上的 WAN 地址，它也不是公网的话，这台帮不了忙",
                private.ip()
            ));
        }
        let at = HelpingAt { address, port };
        // 什么都没有变：只再检查一次，不断开正连着的
        let same = {
            let s = self.linking.helping.state();
            let relay = s.relay.as_ref().filter(|(_, r)| r.trouble().is_none());
            relay.is_some_and(|(then, _)| *then == at) && s.trouble.is_none() && s.outside == ips
        };
        // 端口在用着的话，先说清楚，不改设置
        if self.relay_port()? != Some(port) || self.linking.helping.state().relay.is_none() {
            let udp_ours = self
                .linking
                .state()
                .on
                .as_ref()
                .and_then(|on| on.network.port());
            let failed = |e: String| error(CommandErrorCode::NotReady, e);
            relay::listen(port).map_err(|e| failed(busy("TCP", port, &e)))?;
            if udp_ours != Some(port) {
                UdpSocket::bind(("0.0.0.0", port)).map_err(|e| failed(busy("UDP", port, &e)))?;
            }
        }
        if !same {
            // 存不了私钥就开不了网络：先说清楚，不改设置
            if self.linking.state().on.is_none() {
                self.own_keys(true).map_err(|e| not_ready(e.to_string()))?;
            }
            self.set_config(HELPING, Some(to_value(&at)))?;
            self.linking.helping.reopen(true);
            self.settle_links();
        }
        let mut checked = vec![];
        if self.linking.state().answers.is_some() && self.links_switched_on()? {
            // 等新的那一份开起来
            self.wait_reopened();
            let on = self.links_ready()?;
            let relay = self
                .linking
                .helping
                .state()
                .relay
                .as_ref()
                .map(|(_, r)| r.clone());
            if let Some(r) = relay {
                r.ready().map_err(not_ready)?;
            }
            on.network.address().map_err(not_ready)?;
            checked = self.try_from_outside(&on, &at, *first);
        }
        Ok(HelpingNow {
            checked,
            ..self.helping_now()?
        })
    }

    /// 请认得的设备从外面连一次。和这一台在同一个局域网里的不算，换别的。
    fn try_from_outside(&self, on: &On, at: &HelpingAt, first: SocketAddr) -> Vec<String> {
        let Ok(all) = self.devices() else {
            return vec![];
        };
        let ask = to_value(&first).to_string();
        let own = on.network.address().map(|a| a.ips).unwrap_or_default();
        let near = |line: &Line| {
            let direct = line.route().and_then(|r| r.direct);
            direct.is_some_and(|a| beside(a.ip(), &own, first.ip()))
        };
        let (mut asked, mut inside) = (None, None);
        for d in all.iter().filter(|d| d.mine) {
            let Some(line) = on.links.to(&d.key) else {
                continue;
            };
            let up = line.now().up;
            if up && near(&line) {
                inside = Some(d.name.clone());
                continue;
            }
            let said = match up {
                true => Some(line.ask(TRY, ask.as_bytes())),
                false => line.reach(TRY, ask.as_bytes()),
            };
            if let Some(Ok(a)) = said
                && a.status == 200
            {
                // 刚连上的，现在才知道是怎么连着的
                if near(&line) {
                    inside = Some(d.name.clone());
                    continue;
                }
                let udp = line.route().and_then(|r| r.direct);
                let udp = udp.is_some_and(|a| is_public(a.ip()));
                asked = Some((d.name.clone(), a.body == b"yes", udp));
                break;
            }
        }
        let port = at.port;
        match (asked, inside) {
            (None, Some(name)) => vec![format!(
                "“{name}”和这一台在同一个局域网里，这次不算：让它换到别的网络（如手机热点）再试。{}",
                firewall(port)
            )],
            (None, None) => vec![format!(
                "还没有从外面试过：没有在线的“我的设备”。{}",
                firewall(port)
            )],
            (Some((name, tcp, udp)), _) => {
                let mut out = vec![match tcp {
                    true => format!("“{name}”从外面连得到 TCP {port}"),
                    false => format!(
                        "“{name}”从外面连不到 TCP {port}，多半是没有放行。{}",
                        firewall(port)
                    ),
                }];
                out.push(match udp {
                    true => format!("“{name}”从外面连得到 UDP {port}"),
                    false => format!(
                        "还不确定 UDP {port} 通不通：没有放行的话，两台设备不能直连，都要经这一台中转，会慢一些"
                    ),
                });
                out
            }
        }
    }

    /// 我的另一台请这一台试连它：只连它说的公网地址，只看连不连得上，不收发内容。
    pub(super) fn try_helper(&self, who: &DeviceKey, body: &[u8]) -> Answer {
        let mine = matches!(self.device(who), Ok(Some(d)) if d.mine);
        let at = serde_json::from_slice::<SocketAddr>(body).ok();
        match at.filter(|a| mine && is_public(a.ip()) && a.port() >= 1024) {
            Some(at) => match TcpStream::connect_timeout(&at, TRYING) {
                Ok(_) => Answer::text(200, "yes"),
                Err(_) => Answer::text(200, "no"),
            },
            None => Answer::text(403, "不能试这个地址"),
        }
    }

    pub(crate) fn stop_helping(&self) -> CommandResult<HelpingNow> {
        self.set_config(HELPING, None)?;
        self.stop_helping_now();
        // 网络进程也要重新打开：不再回答别的设备，也不只认名单里的
        if self.linking.state().on.is_some() {
            self.linking.helping.reopen(true);
            self.settle_links();
        }
        self.helping_now()
    }

    pub(crate) fn helping_now(&self) -> CommandResult<HelpingNow> {
        let at = self.config::<HelpingAt>(HELPING)?;
        let (traffic, own, trouble, counted) = {
            let s = self.linking.helping.state();
            let relay = s.relay.as_ref().map(|(_, r)| r);
            let trouble = relay.and_then(|r| r.trouble()).or(s.trouble.clone());
            (relay.map(|r| r.traffic()), s.own, trouble, s.counted)
        };
        // 整个网络没有开起来（如私钥取不到）的，还轮不到中转
        let (serving, closed) = {
            let s = self.linking.state();
            let why = s.trouble.as_ref().filter(|_| s.on.is_none());
            (s.answers.is_some(), why.map(|(why, _)| why.clone()))
        };
        let trouble = closed.or(trouble);
        let day = day_of(self.now());
        let (today, month): (i64, i64) = self.store.tx(|tx| {
            tx.query_row(
                "SELECT COALESCE(SUM(CASE WHEN day = ?1 THEN bytes END), 0), COALESCE(SUM(bytes), 0)
                 FROM relay_days WHERE day > ?1 - ?2",
                [day, DAYS],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })?;
        let links = self.store.tx(known_links)?;
        let running = traffic.is_some();
        let traffic = traffic.unwrap_or_default();
        let fresh = traffic.bytes.saturating_sub(counted);
        let name = |k: &NetworkKey| {
            let (device, _) = links.iter().find(|(_, (at, _))| at.key == *k)?;
            let d = self.device(&device.parse().ok()?).ok()??;
            Some(d.name)
        };
        let trouble = match self.links_switched_on()? {
            false => Some("“和我的其他设备连接”关着，别的设备连不过来".into()),
            true => trouble,
        };
        let helpers = self.offers()?;
        let helpers = helpers.iter().filter_map(|(k, _)| name(k)).collect();
        let connected = traffic.connected.iter().filter(|k| Some(**k) != own);
        Ok(HelpingNow {
            running: running && trouble.is_none(),
            serving,
            trouble: trouble.filter(|_| at.is_some()),
            at,
            helpers,
            connected: connected.filter_map(name).collect(),
            today: today as u64 + fresh,
            month: month as u64 + fresh,
            checked: vec![],
        })
    }
}

/// 从 1970 年起的第几天，照这台机器的时区。
fn day_of(now: i64) -> i64 {
    use chrono::{Local, TimeZone};
    let offset = match Local.timestamp_millis_opt(now).single() {
        Some(t) => i64::from(t.offset().local_minus_utc()) * 1000,
        None => 0,
    };
    (now + offset).div_euclid(DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        for (text, want) in [
            ("8.8.4.4", "8.8.4.4"),
            (" Home.Example.com. ", "home.example.com"),
            ("[2606:4700::1111]", "2606:4700::1111"),
        ] {
            assert_eq!(check_address(text).unwrap(), want);
        }
        for text in [
            "",
            "localhost",
            "8.8.4.4:7443",
            "https://example.com",
            "8.8.4",
            "a..b",
            "-a.com",
            "example.com/x",
            "例子.com",
        ] {
            assert!(check_address(text).is_err(), "{text}");
        }
    }

    #[test]
    fn only_a_few_private_addresses_are_told() {
        let all = "172.17.0.1 8.8.4.4 192.168.1.5 127.0.0.1 169.254.1.1 100.64.0.1 10.0.0.9 fd00::1 192.168.1.5";
        let ips = |s: &str| -> Vec<IpAddr> { s.split(' ').map(|a| a.parse().unwrap()).collect() };
        assert_eq!(near(ips(all)), ips("10.0.0.9 192.168.1.5 172.17.0.1"));
        let many = (1..=9).map(|n| IpAddr::from([10, 0, 0, n]));
        assert_eq!(near(many).len(), NEAR);
    }

    #[test]
    fn a_device_beside_this_one_is_not_outside() {
        let own = ["192.168.1.5:7443", "[2606:4700:1:2::5]:7443"].map(|a| a.parse().unwrap());
        for (there, want) in [
            ("192.168.1.9", true),
            ("2606:4700:1:2::9", true),
            // 路由器转回来的
            ("8.8.4.4", true),
            ("8.8.8.8", false),
            ("2606:4700:1:3::9", false),
        ] {
            let outside = "8.8.4.4".parse().unwrap();
            assert_eq!(
                beside(there.parse().unwrap(), &own, outside),
                want,
                "{there}"
            );
        }
    }

    /// 已配对的设备记着证书的校验和：同一把网络私钥，一直是同一张。
    #[test]
    fn the_certificate_follows_the_network_key() {
        let sum = |b| {
            certificate(&NetworkSeed([b; 32]))
                .certificate()
                .unwrap()
                .sum
        };
        assert_eq!(sum(1), sum(1));
        assert_ne!(sum(1), sum(2));
    }
}
