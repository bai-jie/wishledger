//! 隐藏的试验命令：两台机器上各跑一头，看直连还是中转、来回多久、传多快、断了多久能再连上。
//! 每次用新的钥匙，不碰数据目录。等着的一头谁连来都答，但只会原样送回、收下或给出没有意义的字节。
//!
//!   一台：wishledger __try-link wait              打印一串字
//!   另一台：wishledger __try-link to '那一串字'
//!   只有一台：wishledger __try-link cost          自己连自己，看安全层多花多少
//!   第三台：wishledger __try-link relay …         帮那两头连接，打印给它们的 --relay
//!
//! 试不怀好意的另一台：`pretend 配对码 文件夹` 像平常的设备那样配对，之后问什么都照文件夹里的答。
//!
//! 模拟两个家用路由器的跑法见 tests/link/README.md。

use std::{
    fs,
    io::{Read, Write},
    net::Shutdown,
    path::{Component, Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use wishledger_core::{
    devices::DeviceKind,
    helper::Helper,
    link::{
        ask::{Answer, Answers, LARGEST, Peer},
        code::Code,
        control::NetworkSeed,
        listen::listen,
        network::{Address, Helping, Network, NetworkKey, Relay},
        pair::{self, Card, Knock},
        process::{Process, Setup},
        secure::{self, DeviceKey, Identity},
    },
};
#[cfg(not(target_os = "android"))]
use {
    std::net::{IpAddr, Ipv4Addr, SocketAddr},
    wishledger_core::link::{
        certificate::CertificateSeed,
        control::Known,
        relay::{self, RelayProcess},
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
        #[command(flatten)]
        with: With,
        /// 不给自己的地址，对方就只能先经中转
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
        #[command(flatten)]
        with: With,
    },
    /// 帮另外两头连接：当中转，也告诉它们从外面看在哪里
    #[cfg(not(target_os = "android"))]
    Relay {
        /// 从外面看，这台在哪里
        address: IpAddr,
        /// 用哪个端口，TCP 和 UDP 都是它
        #[arg(long, default_value_t = relay::PORT)]
        port: u16,
        /// 放行谁：一行一把网络公钥，改了马上生效
        #[arg(long)]
        allow: PathBuf,
    },
    /// 造一把网络私钥存到文件里，打印公钥，给 relay 的名单用
    Key { file: PathBuf },
    /// 自己连自己，经过和不经过安全层各传几次
    Cost {
        /// 每次传多少 MB
        #[arg(long, default_value_t = 100)]
        megabytes: usize,
    },
    /// 冒充一台设备：先照配对码配对，再有人来问什么路径，就原样给文件夹里的哪个文件
    Pretend { code: String, folder: PathBuf },
}

/// 照文件夹里的答，不管是谁问的。
struct Pretend(PathBuf);

impl Answers for Pretend {
    fn knows(&self, _: &DeviceKey) -> bool {
        true
    }
    fn accepts(&self, _: &DeviceKey, _: &str) -> usize {
        1 << 20
    }
    fn answer(&self, _: &DeviceKey, path: &str, _: Vec<u8>) -> Answer {
        let inside = Path::new(path.trim_start_matches('/'));
        if !inside
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Answer::text(404, "没有");
        }
        match std::fs::read(self.0.join(inside)) {
            Ok(body) if path.starts_with("/api/") => Answer {
                kind: "application/json".into(),
                ..Answer::bytes(body)
            },
            Ok(body) => Answer::bytes(body),
            Err(_) => Answer::text(404, "没有"),
        }
    }
}

#[derive(Args)]
pub struct With {
    /// 经谁中转：IP:端口/证书的 SHA-256，后面还可以有 /它的网络公钥
    #[arg(long, value_parser = helping)]
    relay: Option<Helping>,
    /// 用 key 存的那把网络私钥，不写就用新的
    #[arg(long, value_parser = seed)]
    key: Option<NetworkSeed>,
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

fn helping(s: &str) -> Result<Helping, String> {
    let mut parts = s.split('/');
    let mut next = || parts.next().ok_or("要写成 IP:端口/证书的 SHA-256");
    let (at, certificate) = (next()?, next()?.parse()?);
    let at = at.parse().map_err(|e| format!("{at}：{e}"))?;
    Ok(Helping {
        host: parts.next().map(str::parse).transpose()?,
        ..Relay { at, certificate }.into()
    })
}

fn seed(file: &str) -> Result<NetworkSeed, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("{file}：{e}"))?;
    Ok(NetworkSeed(text.trim().parse::<NetworkKey>()?.0))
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
            "/echo" => Answer::bytes(body),
            "/take" => Answer::text(200, &body.len().to_string()),
            "/give" => Answer::bytes(vec![0x5a; PART]),
            _ => Answer::text(404, "没有"),
        }
    }
}

fn helper() -> Result<Helper, String> {
    Helper::current().map_err(|e| format!("找不到自己的程序：{e}"))
}

fn start(port: u16, with: With) -> Result<(Arc<Process>, Arc<Identity>), String> {
    let key = with.key.map_or_else(NetworkSeed::random, Ok)?;
    let mut setup = Setup::new(helper()?, key);
    (setup.port, setup.relays) = (port, with.relay.into_iter().collect());
    let (_, me) = Identity::generate()?;
    Ok((Arc::new(Process::start(setup)), Arc::new(me)))
}

pub fn run(end: End) -> Result<(), String> {
    match end {
        End::Wait { port, with, hide } => {
            let relay = with.relay.as_ref().map(|h| h.relay.clone());
            let (network, me) = start(port, with)?;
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
            mut with,
        } => {
            let theirs = there.at.relay.clone().map(Into::into);
            with.relay = with.relay.or(theirs);
            let (network, me) = start(0, with)?;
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
        #[cfg(not(target_os = "android"))]
        End::Relay {
            address,
            port,
            allow,
        } => help(address, port, &allow),
        End::Key { file } => {
            let key = NetworkSeed::random()?;
            let text = NetworkKey(key.0).to_string();
            fs::write(&file, text).map_err(|e| format!("{}：{e}", file.display()))?;
            println!("{}", key.key()?);
            Ok(())
        }
        End::Cost { megabytes } => cost(megabytes),
        End::Pretend { code, folder } => pretend(&code, folder),
    }
}

/// 一直帮忙连接，名单每 0.1 秒看一次。
#[cfg(not(target_os = "android"))]
fn help(address: IpAddr, port: u16, allow: &Path) -> Result<(), String> {
    let list = || -> Vec<NetworkKey> {
        let text = fs::read_to_string(allow).unwrap_or_default();
        text.lines().filter_map(|l| l.trim().parse().ok()).collect()
    };
    let key = NetworkSeed::random()?;
    let me = key.key()?;
    let known = |keys: Vec<NetworkKey>| Known {
        keys,
        others: false,
    };
    let sockets = relay::listen(port).map_err(|e| format!("端口 {port} 听不了：{e}"))?;
    let setup = relay::Setup::new(helper()?, CertificateSeed::random()?, sockets);
    let relay = RelayProcess::start(setup)?;
    relay.ready()?;
    let mut setup = Setup::new(helper()?, key);
    // 自己也经它中转：只能用 TCP 的设备要找到这一台，也得经过它
    setup.relays = vec![relay.at(Ipv4Addr::LOCALHOST.into()).into()];
    setup.outside = vec![SocketAddr::new(address, port)];
    (setup.port, setup.known) = (port, known(vec![]));
    let network = Process::start(setup);
    network.address()?;
    let at = relay.at(address);
    println!("--relay {}/{}/{me}", at.at, at.certificate);
    let pid = (relay.pid(), network.pid());
    println!("中转的进程 {:?}，网络进程 {:?}", pid.0, pid.1);
    let (mut now, mut said) = (vec![], None);
    loop {
        let new = list();
        if new != now {
            network.known(known(new.clone()));
            relay.allow(new.iter().copied().chain([me]).collect());
            println!("名单里有 {} 台", new.len());
            now = new;
        }
        let traffic = relay.traffic();
        if said.as_ref() != Some(&traffic) {
            let others = traffic.connected.iter().filter(|k| **k != me).count();
            println!("连着 {others} 台，转了 {} 字节", traffic.bytes);
            said = Some(traffic);
        }
        if let Some(why) = relay.trouble() {
            return Err(why);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn pretend(code: &str, folder: PathBuf) -> Result<(), String> {
    let code = Code::read(code).map_err(|e| e.to_string())?;
    let (network, me) = start(
        0,
        With {
            relay: None,
            key: None,
        },
    )?;
    let knock = Knock {
        password: code.password,
        who: Card {
            name: "不怀好意的电脑".into(),
            kind: DeviceKind::Computer,
        },
        at: network.address()?,
    };
    let stream = network.connect(&code.at, Duration::from_secs(20))?;
    let failed = |e: pair::Failed| e.to_string();
    let (mut s, _) = pair::knock(stream, &me, code.device, &knock, &mut false).map_err(failed)?;
    pair::answer(&mut s, Instant::now() + Duration::from_secs(300)).map_err(failed)?;
    pair::noted(&mut s)?;
    println!("{}", me.key());
    let answers: Arc<dyn Answers> = Arc::new(Pretend(folder));
    listen(&*network, &me, &answers, &Arc::default());
    Err("网络停了".into())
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
    let with = || With {
        relay: None,
        key: None,
    };
    let ((a, me), (b, it)) = (start(0, with())?, start(0, with())?);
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
