//! 配对做好以前的隐藏开关：数据目录里有 [`FILE`]，就认得、连着里面写的设备。
//! `wishledger __try-link pair` 一次写好两份，两边再各自启动；`pretend` 冒充其中一台，试它不怀好意时会怎样。
//!
//! 只给试验用：设备私钥写在文件里，没有进密钥库。配对做好以后，这个文件和那个子命令一起删掉。

use std::{
    io::Write,
    net::{IpAddr, UdpSocket},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    sync::Arc,
};

use ::aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};

use super::{
    ask::Answers,
    control::NetworkSeed,
    links::Links,
    network::{Address, NetworkKey, Relay},
    process::{Process, Setup},
    secure::Identity,
    streams::Streams,
};
use crate::{
    devices::{DeviceKey, DeviceKind, DeviceRights, NewDevice},
    helper::Helper,
    system::System,
};

pub const FILE: &str = "try-link.json";

#[derive(Serialize, Deserialize)]
struct Trial {
    /// 设备私钥（PKCS#8）
    private: Vec<u8>,
    network: NetworkSeed,
    port: u16,
    #[serde(default)]
    relays: Vec<Relay>,
    devices: Vec<Met>,
}

#[derive(Serialize, Deserialize)]
struct Met {
    key: DeviceKey,
    name: String,
    kind: DeviceKind,
    mine: bool,
    /// 第一次认得时给它什么；以后以账本里的为准
    rights: DeviceRights,
    at: Address,
    /// 已经记进账本了。之后移除了它，不再加回来
    #[serde(default)]
    noted: bool,
}

/// 要写给谁的一份。
pub struct Side<'a> {
    pub data_dir: &'a Path,
    pub name: &'a str,
    pub kind: DeviceKind,
    /// 另一台从哪里找得到它
    pub ip: IpAddr,
    /// 它给另一台什么
    pub gives: DeviceRights,
}

/// 已经有的，或新的一份。
fn begin(side: &Side) -> Result<(Trial, DeviceKey, Address), String> {
    let trial = match read(side.data_dir)? {
        Some(t) => t,
        None => {
            let free = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.local_addr());
            Trial {
                private: Identity::generate()?.0,
                network: NetworkSeed::random()?,
                port: free.map_err(|e| e.to_string())?.port(),
                relays: vec![],
                devices: vec![],
            }
        }
    };
    let pair = Ed25519KeyPair::from_seed_unchecked(&trial.network.0).map_err(|e| e.to_string())?;
    let at = Address {
        key: NetworkKey(pair.public_key().as_ref().try_into().expect("32 个字节")),
        ips: vec![(side.ip, trial.port).into()],
        relay: None,
    };
    let key = Identity::load(&trial.private)?.key();
    Ok((trial, key, at))
}

/// 让两个数据目录互相认得，两边都不能在运行。一台可以和几台配。返回两边的设备公钥。
pub fn pair(sides: [&Side; 2]) -> Result<[DeviceKey; 2], String> {
    let mut both = [begin(sides[0])?, begin(sides[1])?];
    let known = [0, 1].map(|i| (both[i].1, both[i].2.clone()));
    for (i, (trial, ..)) in both.iter_mut().enumerate() {
        let (side, met, (key, at)) = (sides[i], sides[1 - i], &known[1 - i]);
        trial.devices.retain(|d| d.key != *key);
        trial.devices.push(Met {
            key: *key,
            name: met.name.into(),
            kind: met.kind,
            mine: true,
            rights: side.gives,
            at: at.clone(),
            noted: false,
        });
        // 还没有的数据目录，照平常那样只有自己进得去
        let mut dir = std::fs::DirBuilder::new();
        let made = dir.recursive(true).mode(0o700).create(side.data_dir);
        made.map_err(|e| e.to_string())?;
        write(&side.data_dir.join(FILE), trial)?;
    }
    Ok(known.map(|(key, _)| key))
}

/// 没有这个文件是平常的情况。
fn read(data_dir: &Path) -> Result<Option<Trial>, String> {
    let file = data_dir.join(FILE);
    let json = match std::fs::read(&file) {
        Ok(j) => j,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读不了 {}：{e}", file.display())),
    };
    // 出错时不带上内容：里面有私钥
    let trial = serde_json::from_slice(&json).map_err(|_| format!("看不懂 {}", file.display()))?;
    Ok(Some(trial))
}

/// 只有自己读得到。写好再换上，中途停了也不会剩半份。
fn write(file: &Path, trial: &Trial) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(trial).map_err(|e| e.to_string())?;
    let new = file.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut options = std::fs::OpenOptions::new();
    (options.write(true).create_new(true).mode(0o600).open(&new))
        .and_then(|mut f| f.write_all(&json))
        .and_then(|()| std::fs::rename(&new, file))
        .map_err(|e| format!("写不了 {}：{e}", file.display()))
}

/// 有这个文件就连上。
pub fn open(system: &System) -> Result<Option<Arc<Links>>, String> {
    let data_dir = &system.options().data_dir;
    let Some(mut trial) = read(data_dir)? else {
        return Ok(None);
    };
    for d in trial.devices.iter_mut().filter(|d| !d.noted) {
        let new = NewDevice {
            key: d.key,
            name: d.name.clone(),
            said: d.name.clone(),
            kind: d.kind,
            mine: d.mine,
            rights: d.rights,
        };
        system.add_device(new).map_err(|e| e.message)?;
        d.noted = true;
    }
    write(&data_dir.join(FILE), &trial)?;
    start(trial, system.streams().clone()).map(Some)
}

/// 不开常驻进程，用这个数据目录的身份，别的设备来问时由 `answers` 答。
pub fn pretend(data_dir: &Path, answers: Arc<dyn Answers>) -> Result<Arc<Links>, String> {
    let trial = read(data_dir)?.ok_or("这个数据目录没有配对过")?;
    let links = start(trial, Arc::default())?;
    links.listen(answers);
    Ok(links)
}

fn start(trial: Trial, streams: Arc<Streams>) -> Result<Arc<Links>, String> {
    let me = Arc::new(Identity::load(&trial.private)?);
    let helper = Helper::current().map_err(|e| format!("找不到自己的程序：{e}"))?;
    let setup = Setup {
        port: trial.port,
        relays: trial.relays,
        ..Setup::new(helper, trial.network)
    };
    let links = Links::new(Arc::new(Process::start(setup)), me, streams);
    for d in trial.devices {
        links.at(d.key, d.at);
    }
    Ok(links)
}
