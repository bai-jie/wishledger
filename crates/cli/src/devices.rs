//! `wishledger devices`：没有屏幕的设备也能配对、移除。确认配对只在终端里问，不能写在参数里。

use std::{io::IsTerminal, time::Duration};

use clap::{Subcommand, ValueEnum};
use wishledger_core::{
    Command, Response,
    devices::{DeviceKey, DeviceRights},
    linking::{DeviceNow, DevicesInfo, Guest, Introduced, PairingNow},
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
        "{}\n核对数字：{number}\n在那台设备的“我的设备”里，应当也有“{}”，写着同样的数字。没有、不一样，就选 n",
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
