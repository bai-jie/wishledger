//! 隐藏的试验命令：两台机器上各跑一头，看直连还是中转、来回多久、传多快、断了多久能再连上。
//! 每次用新的钥匙，不碰数据目录。等着的一头谁连来都答，但只会原样送回、收下或给出没有意义的字节。
//!
//!   一台：wishledger __try-link wait              打印一串字
//!   另一台：wishledger __try-link to '那一串字'
//!   只有一台：wishledger __try-link cost          自己连自己，看安全层多花多少
//!
//! 模拟两个家用路由器的跑法见 tests/link/README.md。

use std::{
    io::{Read, Write},
    net::Shutdown,
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use clap::Subcommand;
use serde::{Deserialize, Serialize};
use wishledger_core::{
    helper::Helper,
    link::{
        ask::{Answer, Answers, LARGEST, Peer},
        control::NetworkSeed,
        listen::listen,
        network::{Address, Network, Relay},
        process::{Process, Setup},
        secure::{self, DeviceKey, Identity},
    },
};

/// 一次传多少。
const PART: usize = 8 << 20;

#[derive(Subcommand)]
pub enum End {
    /// 等另一头连过来
    Wait {
        /// 用哪个 UDP 端口，0 是随便
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// 经谁中转：IP:端口/证书的 SHA-256
        #[arg(long, value_parser = relay)]
        relay: Option<Relay>,
        /// 不给局域网里的地址，对方就只能先经中转
        #[arg(long, requires = "relay")]
        hide: bool,
    },
    /// 连到打印那一串字的一头
    To {
        there: There,
        /// 连着看多少秒，这时可以换网络试试
        #[arg(long, default_value_t = 10)]
        seconds: u64,
        /// 每个方向传多少 MB，0 是不传
        #[arg(long, default_value_t = 64)]
        megabytes: usize,
    },
    /// 自己连自己，经过和不经过安全层各传几次
    Cost {
        /// 每次传多少 MB
        #[arg(long, default_value_t = 100)]
        megabytes: usize,
    },
}

/// 等着的那一头在哪、是谁。
#[derive(Clone, Serialize, Deserialize)]
pub struct There {
    device: DeviceKey,
    at: Address,
}

impl FromStr for There {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("看不懂，要整串带着引号贴：{e}"))
    }
}

fn relay(s: &str) -> Result<Relay, String> {
    let (at, certificate) = s.split_once('/').ok_or("要写成 IP:端口/证书的 SHA-256")?;
    Ok(Relay {
        at: at.parse().map_err(|e| format!("{at}：{e}"))?,
        certificate: certificate.parse()?,
    })
}

struct Echo;

impl Answers for Echo {
    fn knows(&self, who: &DeviceKey) -> bool {
        println!("{} 连来一条流", &who.to_string()[..8]);
        true
    }
    fn accepts(&self, _: &DeviceKey, _: &str) -> usize {
        LARGEST
    }
    fn answer(&self, _: &DeviceKey, path: &str, body: Vec<u8>) -> Answer {
        match path {
            "/echo" => Answer { status: 200, body },
            "/take" => Answer::text(200, &body.len().to_string()),
            "/give" => Answer {
                status: 200,
                body: vec![0x5a; PART],
            },
            _ => Answer::text(404, "没有"),
        }
    }
}

fn start(port: u16, relays: Vec<Relay>) -> Result<(Arc<Process>, Arc<Identity>), String> {
    let helper = Helper::current().map_err(|e| format!("找不到自己的程序：{e}"))?;
    let mut setup = Setup::new(helper, NetworkSeed::random()?);
    (setup.port, setup.relays) = (port, relays);
    let (_, me) = Identity::generate()?;
    Ok((Arc::new(Process::start(setup)), Arc::new(me)))
}

pub fn run(end: End) -> Result<(), String> {
    match end {
        End::Wait { port, relay, hide } => {
            let (network, me) = start(port, relay.clone().into_iter().collect())?;
            let mut at = network.address()?;
            // 中转刚连上时地址里还没有它
            at.relay = at.relay.or(relay);
            if hide {
                at.ips.clear();
            }
            let device = me.key();
            let there = serde_json::to_string(&There { device, at }).map_err(|e| e.to_string())?;
            println!("在另一台上运行：\nwishledger __try-link to '{there}'");
            let answers: Arc<dyn Answers> = Arc::new(Echo);
            listen(&*network, &me, &answers, &Arc::default());
            Err("网络停了".into())
        }
        End::To {
            there,
            seconds,
            megabytes,
        } => {
            let (network, me) = start(0, there.at.relay.clone().into_iter().collect())?;
            println!("这一台：{:?}", network.address()?.ips);
            let (net, at) = (network.clone(), there.at.clone());
            let peer = Peer::new(net, me, Arc::default(), there.device, at);
            watch(&*network, &peer, &there, Duration::from_secs(seconds));
            if megabytes > 0 {
                speed(&peer, megabytes)?;
                println!("{}", way(&*network, &there));
            }
            Ok(())
        }
        End::Cost { megabytes } => cost(megabytes),
    }
}

fn way(network: &dyn Network, there: &There) -> String {
    match network.route(&there.at.key) {
        None => "没有连着".into(),
        Some(r) => match r.direct {
            Some(a) => format!("直连 {a}"),
            None => "经中转".into(),
        },
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1} 毫秒", d.as_secs_f64() * 1000.)
}

/// 每 0.1 秒问一次，有变化就说。
fn watch(network: &dyn Network, peer: &Peer, there: &There, time: Duration) {
    let start = Instant::now();
    let (mut last, mut times) = (String::new(), vec![]);
    // 从哪一次开始问不到的
    let mut failed: Option<Instant> = None;
    while start.elapsed() < time {
        let t = Instant::now();
        let r = peer.ask("/echo", b"wishledger-plain-text-marker");
        let at = format!("+{:.1} 秒", start.elapsed().as_secs_f64());
        match r {
            Ok(_) => {
                times.push(t.elapsed());
                if let Some(since) = failed.take() {
                    let gone = since.elapsed().as_secs_f64();
                    println!("{at} 又连上了，断了 {gone:.1} 秒");
                }
                let now = way(network, there);
                if now != last {
                    println!("{at} {now}，这次来回 {}", ms(t.elapsed()));
                    last = now;
                }
            }
            Err(why) => {
                println!("{at} {why}");
                failed.get_or_insert(t);
                last.clear();
                // 手机上 iroh 自己看不到换了网络
                network.moved();
                std::thread::sleep(Duration::from_millis(400));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    times.sort();
    if let (Some(slowest), Some(middle)) = (times.last(), times.get(times.len() / 2)) {
        let n = times.len();
        println!(
            "问了 {n} 次，来回的中位数 {}，最慢 {}",
            ms(*middle),
            ms(*slowest)
        );
    }
}

fn speed(peer: &Peer, megabytes: usize) -> Result<(), String> {
    let parts = megabytes.div_ceil(PART >> 20);
    let part = vec![0x5a; PART];
    for (what, path, body) in [("发", "/take", &part[..]), ("收", "/give", &[][..])] {
        let t = Instant::now();
        for _ in 0..parts {
            let a = peer.ask(path, body).map_err(|e| e.to_string())?;
            if a.status != 200 {
                return Err(format!("那一头说 {}", a.status));
            }
        }
        let (mb, s) = ((parts * PART) as f64 / 1e6, t.elapsed().as_secs_f64());
        println!("{what} {mb:.0} MB 用了 {s:.2} 秒，每秒 {:.1} MB", mb / s);
    }
    Ok(())
}

/// 这个进程用了多少 CPU，不包括网络进程。
fn cpu() -> f64 {
    use rustix::time::{ClockId, clock_gettime};
    let t = clock_gettime(ClockId::ProcessCPUTime);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

fn cost(megabytes: usize) -> Result<(), String> {
    const WAIT: Duration = Duration::from_secs(20);
    let ((a, me), (b, it)) = (start(0, vec![])?, start(0, vec![])?);
    let (at, to) = (b.address()?, it.key());
    for secured in [false, true, false, true] {
        let (b, it) = (b.clone(), it.clone());
        let reading = std::thread::spawn(move || -> Result<usize, String> {
            let stream = b.accept()?.stream;
            let mut from: Box<dyn Read> = match secured {
                true => {
                    let s = secure::accept(stream, &it, WAIT).map_err(|e| e.to_string())?;
                    Box::new(s.reading)
                }
                false => Box::new(stream),
            };
            let (mut all, mut buf) = (0, vec![0; 64 << 10]);
            loop {
                match from.read(&mut buf).map_err(|e| e.to_string())? {
                    0 => return Ok(all),
                    n => all += n,
                }
            }
        });
        let mut stream = a.connect(&at, WAIT)?;
        let (t, before) = (Instant::now(), cpu());
        let part = vec![0x5a; 1 << 20];
        let sent = match secured {
            true => {
                let s = secure::connect(stream, &me, to, WAIT).map_err(|e| e.to_string())?;
                let mut to = s.writing;
                (0..megabytes)
                    .try_for_each(|_| to.write_all(&part))
                    .and_then(|()| to.finish())
            }
            false => (0..megabytes)
                .try_for_each(|_| stream.write_all(&part))
                .and_then(|()| stream.shutdown(Shutdown::Write)),
        };
        sent.map_err(|e| e.to_string())?;
        let got = reading.join().map_err(|_| "读的线程崩了")??;
        let (s, used) = (t.elapsed().as_secs_f64(), cpu() - before);
        let what = if secured { "有安全层" } else { "没有" };
        let mb = got as f64 / 1e6;
        println!(
            "{what}：{mb:.0} MB 用了 {s:.2} 秒，每秒 {:.0} MB，核心用了 {used:.2} 秒 CPU",
            mb / s
        );
    }
    Ok(())
}
