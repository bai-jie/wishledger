//! 还没有证明自己是谁的连接能占多少。中转（TCP）和网络进程（UDP）都用它。
//!
//! - 每个来源：同时几个、每分钟几个；
//! - 陌生的来源一共：同时几个、每秒几个。满了就挤掉来得最早的，连上不说话的占不住；
//! - 名单里的设备证明过自己的来源算熟悉的，有另外的一份，陌生人再多也不影响它们。
//!
//! 来源是一个 IPv4 地址；IPv6 一台机器通常有整整一段 /64，买一台主机能有一段 /48，所以两段都算。

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// 一个来源同时几个。同一个路由器后面的几台设备是同一个来源，iroh 一次也会连好几条。
const EACH: usize = 12;
/// 一个来源一下子能来几个，用完以后每分钟补几个。
const BURST: f64 = 60.;
const PER_MINUTE: f64 = 60.;
/// 熟悉的来源是陌生的几倍；一段 /48 是一段 /64 的几倍。
const MORE: usize = 4;
/// 陌生的来源一共同时几个，熟悉的另有这么多。
const ALL: usize = 128;
/// 陌生的来源一共每秒几个，和一下子能来几个。握手要用 CPU，这就是陌生人最多能用掉的。
const PER_SECOND: f64 = 50.;
const AT_ONCE: f64 = 300.;
/// 证明过以后，这么久都算熟悉。
const REMEMBER: Duration = Duration::from_secs(24 * 3600);
/// 最多记住几个熟悉的来源。
const FAMILIAR: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    V4(u32),
    V6([u16; 4]),
    Wide([u16; 3]),
    /// 经中转来的，只知道是谁
    Key([u8; 32]),
}

impl Source {
    /// 要同时满足的几个，第一个最具体。
    fn of(ip: IpAddr) -> Vec<Self> {
        match ip.to_canonical() {
            IpAddr::V4(a) => vec![Self::V4(a.into())],
            IpAddr::V6(a) => {
                let [a, b, c, d, ..] = Ipv6Addr::segments(&a);
                vec![Self::V6([a, b, c, d]), Self::Wide([a, b, c])]
            }
        }
    }
    fn times(&self, familiar: bool) -> usize {
        let wide = if matches!(self, Self::Wide(_)) {
            MORE
        } else {
            1
        };
        wide * if familiar { MORE } else { 1 }
    }
}

/// 漏桶：还剩几个，什么时候算的。
#[derive(Clone, Copy)]
struct Bucket {
    left: f64,
    at: Instant,
}

impl Bucket {
    fn refill(&mut self, now: Instant, most: f64, per_second: f64) {
        let passed = now.saturating_duration_since(self.at).as_secs_f64();
        (self.left, self.at) = ((self.left + passed * per_second).min(most), now);
    }
}

struct Visitor {
    bucket: Bucket,
    /// 现在占着几个
    seats: usize,
}

type Kick = Box<dyn FnOnce() + Send>;

struct Sitting {
    id: u64,
    familiar: bool,
    kick: Kick,
}

struct Inner {
    sources: HashMap<Source, Visitor>,
    /// 来得早的在前面
    seats: Vec<Sitting>,
    familiar: HashMap<Source, Instant>,
    strangers: Bucket,
    last: u64,
    /// 没有让进来的有几个
    turned_away: u64,
}

pub struct Gate(Mutex<Inner>);

/// 占着一个位置，丢掉就让出来。
pub struct Seat {
    gate: Arc<Gate>,
    id: u64,
    sources: Vec<Source>,
}

impl Gate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Inner {
            sources: HashMap::new(),
            seats: vec![],
            familiar: HashMap::new(),
            strangers: Bucket {
                left: AT_ONCE,
                at: Instant::now(),
            },
            last: 0,
            turned_away: 0,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 从这个地址又来了一个。空的是不让它进来。`kick`：以后要挤掉它时怎么断开它。
    pub fn enter(
        self: &Arc<Self>,
        ip: IpAddr,
        kick: impl FnOnce() + Send + 'static,
    ) -> Option<Seat> {
        self.enter_at(Source::of(ip), Instant::now(), Box::new(kick))
    }

    /// 经中转来的，中转已经核对过它有这把网络公钥。
    pub fn enter_relayed(
        self: &Arc<Self>,
        key: [u8; 32],
        kick: impl FnOnce() + Send + 'static,
    ) -> Option<Seat> {
        self.enter_at(vec![Source::Key(key)], Instant::now(), Box::new(kick))
    }

    fn enter_at(self: &Arc<Self>, sources: Vec<Source>, now: Instant, kick: Kick) -> Option<Seat> {
        let mut inner = self.lock();
        let (id, kicked) = match inner.admit(&sources, now, kick) {
            Some(x) => x,
            None => {
                inner.turned_away += 1;
                return None;
            }
        };
        drop(inner);
        // 断开别人时不拿着锁
        if let Some(kick) = kicked {
            kick();
        }
        Some(Seat {
            gate: self.clone(),
            id,
            sources,
        })
    }

    /// 名单里的一台在这个地址证明了自己。
    pub fn proven(&self, ip: IpAddr) {
        self.proven_at(ip, Instant::now());
    }

    fn proven_at(&self, ip: IpAddr, now: Instant) {
        let mut inner = self.lock();
        if inner.familiar.len() >= FAMILIAR {
            let oldest = inner
                .familiar
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(s, _)| *s);
            if let Some(s) = oldest {
                inner.familiar.remove(&s);
            }
        }
        // 只有最具体的一段算：同一段 /48 里别的可能是陌生人
        if let Some(s) = Source::of(ip).first() {
            inner.familiar.insert(*s, now);
        }
    }
}

impl Inner {
    fn admit(
        &mut self,
        sources: &[Source],
        now: Instant,
        kick: Kick,
    ) -> Option<(u64, Option<Kick>)> {
        let familiar = sources.first().is_some_and(|s| {
            let at = self.familiar.get(s);
            at.is_some_and(|t| now.saturating_duration_since(*t) < REMEMBER)
        });
        for s in sources {
            let Some(v) = self.sources.get_mut(s) else {
                continue;
            };
            let times = s.times(familiar) as f64;
            v.bucket
                .refill(now, BURST * times, PER_MINUTE * times / 60.);
            if v.bucket.left < 1. || v.seats >= EACH * s.times(familiar) {
                return None;
            }
        }
        // 先看过这个来源自己的，再从大家共用的里面拿：一个来源猛连，用不掉别人的
        if !familiar {
            self.strangers.refill(now, AT_ONCE, PER_SECOND);
            if self.strangers.left < 1. {
                return None;
            }
            self.strangers.left -= 1.;
        }
        for s in sources {
            let times = s.times(familiar) as f64;
            let v = self.sources.entry(*s).or_insert(Visitor {
                bucket: Bucket {
                    left: BURST * times,
                    at: now,
                },
                seats: 0,
            });
            v.bucket.left -= 1.;
            v.seats += 1;
        }
        // 已经补满、又没有占着位置的，和没来过一样。新来源都用掉了一个共用的，所以留着的有数
        if self.sources.len() > 4 * FAMILIAR {
            self.sources.retain(|s, v| {
                let times = s.times(false) as f64;
                v.bucket
                    .refill(now, BURST * times, PER_MINUTE * times / 60.);
                v.seats > 0 || v.bucket.left < BURST * times
            });
        }
        let same = |s: &Sitting| s.familiar == familiar;
        let full = self.seats.iter().filter(|s| same(s)).count() >= ALL;
        let oldest = self.seats.iter().position(same).filter(|_| full);
        let kicked = oldest.map(|i| self.seats.remove(i).kick);
        self.last += 1;
        let id = self.last;
        self.seats.push(Sitting { id, familiar, kick });
        Some((id, kicked))
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut inner = self.gate.lock();
        inner.seats.retain(|s| s.id != self.id);
        for s in &self.sources {
            if let Some(v) = inner.sources.get_mut(s) {
                v.seats = v.seats.saturating_sub(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    struct Try {
        gate: Arc<Gate>,
        now: Instant,
        kicked: Arc<AtomicUsize>,
    }

    impl Try {
        fn new() -> Self {
            Self {
                gate: Gate::new(),
                now: Instant::now(),
                kicked: Arc::default(),
            }
        }
        fn enter(&self, from: IpAddr) -> Option<Seat> {
            let kicked = self.kicked.clone();
            let kick = move || {
                kicked.fetch_add(1, Ordering::SeqCst);
            };
            let from = Source::of(from);
            self.gate.enter_at(from, self.now, Box::new(kick))
        }
        fn wait(&mut self, seconds: f64) {
            self.now += Duration::from_secs_f64(seconds);
        }
        /// 不占着，能连着进来几个。
        fn in_a_row(&self, from: &str) -> usize {
            (0..100_000)
                .take_while(|_| self.enter(ip(from)).is_some())
                .count()
        }
    }

    #[test]
    fn one_source_has_its_own_share() {
        let mut t = Try::new();
        let sitting: Vec<_> = (0..EACH)
            .map(|_| t.enter(ip("192.0.2.1")).unwrap())
            .collect();
        assert!(t.enter(ip("192.0.2.1")).is_none());
        // 写成 IPv6 的 IPv4 地址是同一个来源
        assert!(t.enter(ip("::ffff:192.0.2.1")).is_none());
        assert!(t.enter(ip("192.0.2.2")).is_some());
        drop(sitting);
        // 让出来以后还能来，直到这一分钟的用完
        assert_eq!(t.in_a_row("192.0.2.1"), BURST as usize - EACH);
        t.wait(10.);
        assert_eq!(t.in_a_row("192.0.2.1"), 10);
        t.wait(3600.);
        assert_eq!(t.in_a_row("192.0.2.1"), BURST as usize);
        assert_eq!(t.kicked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_whole_ipv6_network_is_one_source() {
        let mut t = Try::new();
        // 同一段 /64 里换地址没有用
        let n = (0..1000).filter(|i| t.enter(ip(&format!("2001:db8:1:1::{i:x}"))).is_some());
        assert_eq!(n.count(), BURST as usize);
        // 换 /64 也只有几倍
        t.wait(4.);
        let n = (0..10_000).filter(|i| {
            let from = format!("2001:db8:1:{i:x}::1");
            t.enter(ip(&from)).is_some()
        });
        let n = n.count();
        assert!((150..=MORE * BURST as usize).contains(&n), "{n}");
        // 用不光大家的那一份
        assert!(t.enter(ip("2001:db8:2:1::1")).is_some());
    }

    /// 很多来源一起猛连：总数有限，占着不走的被挤掉，新来的还能进来。
    #[test]
    fn strangers_together_are_bounded() {
        let mut t = Try::new();
        let from = |i: u32| IpAddr::V4(i.into());
        let mut sitting = vec![];
        for i in 0..5000 {
            t.wait(0.01);
            sitting.extend(t.enter(from(i)));
        }
        let seats = t.gate.lock().seats.len();
        assert_eq!(seats, ALL);
        assert_eq!(t.kicked.load(Ordering::SeqCst), sitting.len() - ALL);
        // 50 秒，每秒 50 个，加上一开始的
        let most = 50. * PER_SECOND + AT_ONCE;
        assert!((sitting.len() as f64) <= most + 1., "{}", sitting.len());
        assert!(sitting.len() > 2000);
        // 记着的来源也有数：过一阵子就和没来过一样
        drop(sitting);
        t.wait(120.);
        for i in 0..5000 {
            t.wait(0.02);
            t.enter(from(1 << 20 | i));
        }
        assert!(t.gate.lock().sources.len() <= 4 * FAMILIAR + 1);
    }

    /// 陌生人把自己的那一份全占满，认得的设备照样进得来。
    #[test]
    fn familiar_sources_have_their_own_share() {
        let mut t = Try::new();
        let home = ip("198.51.100.7");
        t.gate.proven_at(home, t.now);
        let mut sitting = vec![];
        for i in 0..20_000 {
            t.wait(0.001);
            sitting.extend(t.enter(IpAddr::V4(i.into())));
        }
        assert!(t.enter(IpAddr::V4(77_777.into())).is_none());
        let ours: Vec<_> = (0..EACH * MORE).map_while(|_| t.enter(home)).collect();
        assert_eq!(ours.len(), EACH * MORE);
        let before = t.kicked.load(Ordering::SeqCst);
        for i in 0..1000 {
            t.wait(0.02);
            sitting.extend(t.enter(IpAddr::V4((1 << 24 | i).into())));
        }
        // 被挤掉的都是陌生人
        let kicked = t.kicked.load(Ordering::SeqCst) - before;
        assert!(kicked > 900, "{kicked}");
        let familiar = t.gate.lock().seats.iter().filter(|s| s.familiar).count();
        assert_eq!(familiar, ours.len());
        // 过了一天就不算熟悉了
        t.wait(REMEMBER.as_secs_f64() + 1.);
        drop(ours);
        assert_eq!(t.in_a_row("198.51.100.7"), BURST as usize);
    }
}
