//! `wishledger devices`：没有屏幕的设备也能配对、移除。确认配对只在终端里问，不能写在参数里。

use std::{io::IsTerminal, time::Duration};

use clap::{Subcommand, ValueEnum};
use wishledger_core::{
    Command, Response,
    devices::{DeviceKey, DeviceRights},
    linking::{
        DeviceNow, DevicesInfo, GivingInfo, Guest, Introduced, PairingNow, TakeSecret, TakeService,
    },
    qr::Qr,
    secrets::SecretValue,
    server,
};

use crate::{Client, UNEXPECTED, show, terminal};

#[derive(Subcommand)]
pub enum DevicesAction {
    /// 显示配对码，等另一台来扫；要在终端里确认
    Pair,
    /// 用另一台的配对码配对，等那边同意。不写就粘贴
    Join {
        code: Option<String>,
        /// 是别人的设备
        #[arg(long)]
        others: bool,
    },
    /// 同意认得别的设备介绍来的一台；要在终端里核对数字
    Accept {
        /// 设备公钥的开头几个字，不写就看第一台
        device: Option<String>,
    },
    /// 不要别的设备介绍来的一台，以后也不再问
    Decline { device: String },
    /// 改一台设备在这一台上能做什么，马上生效
    Rights {
        /// 名字，或设备公钥的开头几个字
        device: String,
        rights: Rights,
    },
    /// 给一台设备改个名字
    Rename { device: String, name: String },
    /// 移除一台设备，马上断开，也告诉你的其他设备。再要用得重新配对
    Remove { device: String },
    /// 把密钥、模型服务给自己的另一台一份；要在终端里确认，那台上也要同意
    Give {
        /// 名字，或设备公钥的开头几个字
        device: String,
        /// 密钥的名字，见 wishledger secrets
        #[arg(long = "secret")]
        secrets: Vec<String>,
        /// 模型服务的编号，连它的密钥一起给
        #[arg(long = "service")]
        services: Vec<String>,
        /// 模型配置的编号，连它的模型服务和密钥一起给
        #[arg(long = "model")]
        models: Vec<String>,
    },
    /// 看另一台要给这一台什么，一样样定收不收；要在终端里
    Take {
        /// 名字，或设备公钥的开头几个字；只有一台要给时可以不写
        device: Option<String>,
    },
    /// 给过别的设备哪些密钥，移除了的设备手里还有哪些要换
    Given,
    /// 移除了的那台手里的一条，已经去网站上换过了，不再提醒
    Changed {
        /// 设备公钥的开头几个字，见 wishledger devices given
        device: String,
        /// 密钥的名字
        secret: String,
    },
    /// 给这一台起个名字，别的设备配对时看到它
    Name { name: String },
    /// 和我的其他设备连接
    On,
    /// 不连接，正连着的马上断开；认得的设备还留着
    Off,
    /// 数据是从另一台机器复制来的，或私钥打不开了，选怎么办
    Identity { how: Identity },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Rights {
    /// 只知道有它、在不在线
    None,
    /// 看和用应用、许愿，不能批准、改设置
    Operate,
    /// 再加上批准、启用、改权限和密钥
    Approve,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Identity {
    /// 原来那台机器不用了，接着用它的
    Keep,
    /// 两台都要用：这一台换新的，和别的设备重新配对
    New,
}

impl From<Rights> for DeviceRights {
    fn from(r: Rights) -> Self {
        match r {
            Rights::None => Self::None,
            Rights::Operate => Self::Operate,
            Rights::Approve => Self::Approve,
        }
    }
}

fn info(c: &Client) -> Result<DevicesInfo, String> {
    match c.run(Command::Devices {})? {
        Response::Devices(d) => Ok(*d),
        _ => Err(UNEXPECTED.into()),
    }
}

/// 照名字，或设备公钥的开头找。
fn find(c: &Client, what: &str) -> Result<DeviceNow, String> {
    let all = info(c)?.devices;
    let named = |d: &&DeviceNow| d.device.name == what;
    let keyed = |d: &&DeviceNow| what.len() >= 6 && d.device.key.to_string().starts_with(what);
    let mut found = all.iter().filter(named);
    if let Some(d) = found.next() {
        return Ok(d.clone());
    }
    let found: Vec<_> = all.iter().filter(keyed).collect();
    match found[..] {
        [d] => Ok(d.clone()),
        _ => Err("没有这台设备。运行 wishledger devices 看有哪些".into()),
    }
}

/// 等着同意的一台，照设备公钥的开头找。名字是它自己起的，不拿来找。
fn introduced(c: &Client, what: Option<&str>) -> Result<Introduced, String> {
    let all = info(c)?.introduced;
    let mut found = all.into_iter().filter(|x| match what {
        Some(w) => w.len() >= 6 && x.key.to_string().starts_with(w),
        None => true,
    });
    found
        .next()
        .ok_or("没有这样一台在等你同意。运行 wishledger devices 看有哪些".into())
}

/// 看过、核对过数字，才同意。
fn meet(c: &Client, what: Option<&str>) -> Result<Command, String> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("要在终端里确认：请直接在终端里运行 wishledger devices accept".into());
    }
    let x = introduced(c, what)?;
    let Some(number) = &x.number else {
        return Err("互联没有开着，核对不了。先让 wishledger 一直开着：wishledger serve".into());
    };
    let own = info(c)?.name;
    let text = format!(
        "{}\n核对数字：{number}\n在那台设备的“我的设备”里（没有屏幕的，在它的终端里运行 wishledger devices accept），应当也有“{}”，写着同样的数字。没有、不一样，就选 n",
        show::introduced(&x),
        show::esc(&own)
    );
    if !terminal::ask_yes(&text, "认得这台设备吗？") {
        return Err("没有同意，还留着。不要它的话：wishledger devices decline".into());
    }
    Ok(Command::AcceptIntroduced {
        device: x.key,
        name: x.name,
    })
}

fn giving(c: &Client) -> Result<GivingInfo, String> {
    match c.run(Command::Giving {})? {
        Response::Giving(g) => Ok(*g),
        _ => Err(UNEXPECTED.into()),
    }
}

/// 给密钥、收密钥都只在终端里问，没有跳过的办法。
fn in_terminal(what: &str) -> Result<(), String> {
    match std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        true => Ok(()),
        false => Err(format!(
            "要在终端里确认：请直接在终端里运行 wishledger devices {what}"
        )),
    }
}

/// 选的连同它们要用的，写清楚，问过才给。
fn give(
    c: &Client,
    device: DeviceKey,
    mut secrets: Vec<String>,
    mut services: Vec<String>,
    configs: Vec<String>,
) -> Result<Command, String> {
    in_terminal("give")?;
    let g = giving(c)?;
    let to = (g.to.iter().find(|t| t.device == device)).ok_or("只能给自己的设备")?;
    if let Some(why) = &to.why_not {
        return Err(why.clone());
    }
    let add = |all: &mut Vec<String>, id: &String| {
        if !all.contains(id) {
            all.push(id.clone());
        }
    };
    let mut lines = vec![];
    for id in &configs {
        let x = g.configs.iter().find(|x| x.id == *id);
        let x = x.ok_or_else(|| format!("没有这套模型配置：{id}"))?;
        add(&mut services, &x.service);
        lines.push(format!(
            "模型配置“{}”：{}",
            show::esc(&x.title),
            show::esc(&x.model)
        ));
    }
    for id in &services {
        let x = g.services.iter().find(|x| x.id == *id);
        let x = x.ok_or_else(|| format!("没有这个模型服务：{id}"))?;
        if let Some(s) = &x.secret {
            add(&mut secrets, s);
        }
        let local = if x.local {
            "（在本机或本地网络里，那台多半用不了）"
        } else {
            ""
        };
        lines.push(format!(
            "模型服务“{}”：{}{local}",
            show::esc(&x.title),
            show::esc(&x.base_url)
        ));
    }
    for id in &secrets {
        let x = g.secrets.iter().find(|x| x.id == *id);
        let x = x.ok_or_else(|| {
            format!("没有这条密钥，或还不能给：{id}。整个网址都是密钥的、邮箱的授权码都不能给")
        })?;
        lines.push(format!(
            "密钥“{}”：用在 {}",
            show::esc(&x.title),
            show::esc(&x.site)
        ));
    }
    if lines.is_empty() {
        return Err("要给什么：用 --secret、--service、--model 写上".into());
    }
    let name = show::esc(&to.name);
    let text = format!(
        "要给“{name}”一份：\n  {}\n给出去就收不回来：以后移除那台，也要到网站上把密钥换掉。到那台上同意以后才给",
        lines.join("\n  ")
    );
    if !terminal::ask_yes(&text, "给它吗？") {
        return Err("没有给".into());
    }
    if to.exposed {
        let text = "它帮忙连接，从外面连得到，被攻破的话密钥会一起丢";
        if !terminal::ask_yes(text, "知道了，还是给它吗？") {
            return Err("没有给".into());
        }
    }
    Ok(Command::GiveSecrets {
        device,
        secrets,
        services,
        configs,
        exposed: to.exposed,
    })
}

/// 一样样问收不收，最后再问一次。
fn take(c: &Client, device: Option<&str>) -> Result<Command, String> {
    in_terminal("take")?;
    let g = giving(c)?;
    let key = device.map(|d| key_of(c, d)).transpose()?;
    let mut all = (g.offered.iter()).filter(|x| key.is_none_or(|k| x.device == k));
    let Some(x) = all.next() else {
        return Err("没有设备要给这一台密钥，或过了十分钟。要的话，在那台上重新给一次".into());
    };
    if key.is_none() && all.next().is_some() {
        return Err("不止一台要给：写上是哪一台，如 wishledger devices take 书房".into());
    }
    let no = || "没有收".to_string();
    let gone = || !giving(c).is_ok_and(|g| g.offered.iter().any(|o| o.checksum == x.checksum));
    let ask = |text: &str, question: &str| terminal::ask(text, question, &gone).ok_or_else(no);
    println!("{}", show::offered(x, &g.store));
    let (mut secrets, mut services, mut configs) = (vec![], vec![], vec![]);
    for (item, s) in x.secrets.iter().enumerate() {
        let title = show::esc(&s.title);
        let new = |title: String| TakeSecret {
            item,
            replace: None,
            title,
        };
        let head = format!("密钥“{title}”，只会发给 {}", show::esc(&s.site));
        if s.same.is_empty() {
            if yes(&ask(&head, "收下吗？[y/n] ")?) {
                secrets.push(new(s.title.clone()));
            }
            continue;
        }
        let mut text = format!("{head}\n这一台已经有同一个网站的：\n  0  不收");
        for (i, o) in s.same.iter().enumerate() {
            let used: Vec<_> = o
                .apps
                .iter()
                .chain(&o.services)
                .map(|u| show::esc(u))
                .collect();
            let used = match used.is_empty() {
                true => String::new(),
                false => format!("；现在在用它的也会改用新的：{}", used.join("、")),
            };
            text += &format!("\n  {}  换掉“{}”{used}", i + 1, show::esc(&o.title));
        }
        text += "\n  n  另起名，都留着";
        match &*ask(&text, "怎么办？")? {
            "n" => secrets.push(new(ask("", "叫什么？")?)),
            n => {
                let n: usize = n.parse().map_err(|_| no())?;
                if let Some(o) = n.checked_sub(1).and_then(|i| s.same.get(i)) {
                    secrets.push(TakeSecret {
                        item,
                        replace: Some(o.id.clone()),
                        title: String::new(),
                    });
                }
            }
        }
    }
    for (item, s) in x.services.iter().enumerate() {
        let mut t = TakeService {
            item,
            existing: None,
            title: s.title.clone(),
            daily_cost: s.daily_cost,
            daily_calls: s.daily_calls,
        };
        let head = format!(
            "模型服务“{}”，内容会发到 {}",
            show::esc(&s.title),
            show::esc(&s.base_url)
        );
        let limits = format!(
            "新的每天最多花 {} {}、请求 {} 次，以后可以改",
            s.daily_cost,
            show::esc(&s.unit),
            s.daily_calls
        );
        let Some(o) = &s.same else {
            if yes(&ask(&format!("{head}\n{limits}"), "收下吗？[y/n] ")?) {
                services.push(t);
            }
            continue;
        };
        let text = format!(
            "{head}\n  0  不收\n  1  用这一台已经有的“{}”，它的上限不变\n  n  另起名，都留着。{limits}",
            show::esc(&o.title)
        );
        match &*ask(&text, "怎么办？")? {
            "1" => t.existing = Some(o.id.clone()),
            "n" => t.title = ask("", "叫什么？")?,
            _ => continue,
        }
        services.push(t);
    }
    for (i, m) in x.configs.iter().enumerate() {
        if services.iter().any(|t| t.item == m.service) {
            let text = format!("模型配置“{}”：{}", show::esc(&m.title), show::esc(&m.model));
            if yes(&ask(&text, "收下吗？[y/n] ")?) {
                configs.push(i);
            }
        }
    }
    if secrets.is_empty() && services.is_empty() {
        return Err("一样都没有选，没有收。不要的话不用管它，十分钟后作废".into());
    }
    let default = match configs.first() {
        Some(i) if x.can_be_default => {
            let text = "这一台还没有别的模型。设成默认的话，许愿、解释和应用都会用它";
            yes(&ask(text, "设成默认模型吗？[y/n] ")?).then_some(*i)
        }
        _ => None,
    };
    if !terminal::ask_yes("", "都定好了，收下吗？") {
        return Err(no());
    }
    eprintln!("正在等那台给过来…");
    Ok(Command::TakeSecrets {
        device: x.device,
        checksum: x.checksum.clone(),
        secrets,
        services,
        configs,
        default,
    })
}

fn yes(answer: &str) -> bool {
    matches!(answer, "y" | "Y" | "yes" | "是")
}

/// 照名字，或设备公钥的开头找，返回公钥。
pub fn key_of(c: &Client, what: &str) -> Result<DeviceKey, String> {
    find(c, what).map(|d| d.device.key)
}

/// 要做的一条用户命令；自己做完了的没有。
pub fn command(c: &Client, a: DevicesAction) -> Result<Option<Command>, String> {
    // 没有常驻进程时，这个命令自己开着网络，直到配好
    let alone = match c {
        Client::Local(s) if matches!(a, DevicesAction::Pair | DevicesAction::Join { .. }) => {
            server::answer_devices(s);
            true
        }
        _ => false,
    };
    let key = |what: &str| key_of(c, what);
    let command = match a {
        DevicesAction::Pair => {
            pair(c)?;
            if alone {
                eprintln!("wishledger 一直开着，别的设备才连得到这一台：运行 wishledger serve");
            }
            return Ok(None);
        }
        DevicesAction::Join { code, others } => {
            let code = match code {
                Some(code) => code,
                None => terminal::ask_hidden("粘贴另一台的配对码（不会显示）：")?,
            };
            return join(c, SecretValue(code), !others).map(Some);
        }
        DevicesAction::Accept { device } => meet(c, device.as_deref())?,
        DevicesAction::Decline { device } => Command::DeclineIntroduced {
            device: introduced(c, Some(&device))?.key,
        },
        DevicesAction::Rights { device, rights } => Command::SetDeviceRights {
            device: key(&device)?,
            rights: rights.into(),
        },
        DevicesAction::Rename { device, name } => Command::RenameDevice {
            device: key(&device)?,
            name,
        },
        DevicesAction::Remove { device } => Command::RemoveDevice {
            device: key(&device)?,
        },
        DevicesAction::Give {
            device,
            secrets,
            services,
            models,
        } => give(c, key(&device)?, secrets, services, models)?,
        DevicesAction::Take { device } => take(c, device.as_deref())?,
        DevicesAction::Given => Command::Giving {},
        DevicesAction::Changed { device, secret } => {
            let all = giving(c)?
                .given
                .into_iter()
                .filter(|g| g.lost && g.secret == secret);
            let mut all = all.filter(|g| {
                device.len() >= 6 && g.device.to_string().starts_with(&device) || g.name == device
            });
            let found = all
                .next()
                .ok_or("没有这样一条。运行 wishledger devices given 看有哪些")?;
            if all.any(|g| g.device != found.device) {
                return Err("不止一台叫这个名字，改写设备公钥的开头几个字".into());
            }
            Command::ForgetGiven {
                device: found.device,
                secret,
            }
        }
        DevicesAction::Name { name } => Command::NameThisDevice { name },
        DevicesAction::On => Command::SetLinking { on: true },
        DevicesAction::Off => Command::SetLinking { on: false },
        DevicesAction::Identity { how } => Command::SetIdentity {
            new: matches!(how, Identity::New),
        },
    };
    Ok(Some(command))
}

fn pairing(c: &Client, command: Command) -> Result<PairingNow, String> {
    match c.run(command)? {
        Response::Pairing(p) => Ok(*p),
        _ => Err(UNEXPECTED.into()),
    }
}

/// 贴了另一台的码。等答复时显示核对数字。
fn join(c: &Client, code: SecretValue, mine: bool) -> Result<Command, String> {
    eprintln!("正在找那台设备…多半几秒就好，网络慢时要半分钟");
    std::thread::scope(|s| {
        let joining = s.spawn(|| c.run(Command::JoinDevice { code, mine }));
        let mut told = None;
        while !joining.is_finished() {
            std::thread::sleep(Duration::from_millis(300));
            let Ok(PairingNow::Waiting { name, number, .. }) = pairing(c, Command::Pairing {})
            else {
                continue;
            };
            if told.as_ref() != Some(&number) {
                let name = show::esc(&name);
                eprintln!("找到了“{name}”。核对数字 {number}，和那台上显示的一样，就在那台上同意");
                told = Some(number);
            }
        }
        joining.join().map_err(|_| UNEXPECTED)?
    })?;
    eprintln!("配对好了。它还不能操作这一台；要给的话用 wishledger devices rights");
    Ok(Command::Devices {})
}

fn pair(c: &Client) -> Result<(), String> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("配对要在终端里确认：请直接在终端里运行 wishledger devices pair".into());
    }
    let mut now = pairing(c, Command::StartPairing {})?;
    let mut shown = String::new();
    loop {
        match &now {
            PairingNow::Showing { code, seconds, .. } if *code != shown => {
                let color = std::env::var_os("NO_COLOR").is_none();
                println!("{}", Qr::new(code)?.terminal(color));
                println!(
                    "扫上面的二维码，或把这一串字贴到另一台的“我的设备 → 加一台”：\n\n{code}\n"
                );
                println!(
                    "{} 分钟内有效，只能用一次。看到它的人都能来配对，不要发给别人。按 Ctrl-C 停止",
                    seconds.div_ceil(60)
                );
                shown.clone_from(code);
            }
            PairingNow::Asking { guest, .. } => return answer(c, guest),
            PairingNow::Idle { why } => {
                return Err(why.clone().unwrap_or("这次配对停下了".into()));
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(500));
        now = pairing(c, Command::Pairing {})?;
    }
}

/// 有一台扫了码，问用户。
fn answer(c: &Client, g: &Guest) -> Result<(), String> {
    // 不在等了、换成了别的，就不用再问
    let gone = || {
        !matches!(pairing(c, Command::Pairing {}), Ok(PairingNow::Asking { guest, .. })
            if guest.key == g.key && guest.number == g.number)
    };
    let known = match &g.known {
        Some(d) => format!(
            "\n已经认得它，叫“{}”，{}",
            show::esc(&d.name),
            d.rights.title()
        ),
        None => String::new(),
    };
    let others = match g.others {
        true => "\n注意：还有别的设备用过同一个配对码，码可能被别人看到了",
        false => "",
    };
    let text = format!(
        "有一台{}来配对，它说自己叫“{}”。{known}{others}\n核对数字 {}：它上面显示的要一样，不一样就选 n",
        g.kind.title(),
        show::esc(&g.said),
        g.number
    );
    let stop = || c.run(Command::StopPairing {}).map(|_| ());
    let yes = |a: Option<String>| matches!(a.as_deref(), Some("y" | "Y" | "yes" | "是"));
    if !yes(terminal::ask(&text, "和它配对吗？[y/n] ", &gone)) {
        stop()?;
        return Err("没有配对".into());
    }
    let mine = yes(terminal::ask("", "是你自己的设备吗？[y/n] ", &gone));
    let rights = "让它在这一台上做什么？\n  0  不给\n  1  能操作：看和用应用、许愿；包括你已经同意应用自动做的事，如往网站提交、整理文件夹。不能批准新的\n  2  能替你批准：再加上批准、启用、改权限和密钥";
    let advice = match mine {
        true => "",
        false => "\n别人的设备，只在信得过时才给",
    };
    let rights = loop {
        let text = format!("{rights}{advice}");
        match terminal::ask(&text, "选哪个？[0/1/2] ", &gone).as_deref() {
            Some("0") => break DeviceRights::None,
            Some("1") => break DeviceRights::Operate,
            Some("2") => break DeviceRights::Approve,
            Some(_) => {}
            None => return Err("那台设备不在等了，请重新运行".into()),
        }
    };
    accept(c, g.key, g.name.clone(), mine, rights)?;
    println!(
        "配对好了，在这一台上叫“{}”，{}",
        show::esc(&g.name),
        rights.title()
    );
    // 等那台说收到，这个进程可能马上就要退出
    if matches!(c, Client::Local(_)) {
        std::thread::sleep(Duration::from_secs(3));
    }
    Ok(())
}

fn accept(
    c: &Client,
    device: DeviceKey,
    name: String,
    mine: bool,
    rights: DeviceRights,
) -> Result<(), String> {
    let accept = Command::AcceptPairing {
        device,
        name,
        mine,
        rights,
    };
    c.run(accept).map(|_| ())
}
