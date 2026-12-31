//! `sys/main`：这台机器的状态，只读：磁盘还剩多少、内存、负载、开机多久、电量。
//!
//! 只给这几个数：不给主机名、用户名、网络地址，也不说别的程序在做什么。
//! 取不到的就没有那一项，Mac、安卓上会少几样。

use std::{
    fs,
    os::fd::AsFd,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{
    BuiltinActor, Cx, Reconciled,
    disk::Space,
    fs::{chosen_place, error, private_place, text},
};
use crate::{
    capability::{
        SysBattery, SysDisk, SysInfoArgs, SysInfoReply, SysLoad, SysMemory, parse, to_value,
    },
    manifest::SettingKind,
    types::{ErrorCode, Preview, RequestResult, Resource},
};

pub struct SysActor;

/// 要看哪些文件夹所在的磁盘：只能是用户在这个应用的设置里选的。
fn folders(cx: &Cx, args: &Value) -> RequestResult<Vec<PathBuf>> {
    let args: SysInfoArgs = parse(args)?;
    let home = cx.core.home();
    let mut chosen = vec![];
    if let Some(a) = cx.app {
        for (k, s) in &a.manifest.settings {
            if s.kind == SettingKind::Folder
                && let Some(v) = a.config.settings.get(k).filter(|v| !v.is_empty())
            {
                chosen.push(chosen_place(v, home));
            }
        }
    }
    (args.folders.unwrap_or_default().iter())
        .map(|f| {
            let place = chosen_place(f, home);
            if !chosen.contains(&place) {
                let m = format!("{f} 不是设置里选的文件夹，folders 里只能写用户在设置里选的");
                return Err(error(ErrorCode::Denied, m));
            }
            match private_place(&place, home) {
                Some(why) => Err(error(ErrorCode::Denied, format!("应用碰不到这里：{why}"))),
                None => Ok(place),
            }
        })
        .collect()
}

/// 看过的磁盘：同一个磁盘的编号相同。
#[derive(Default)]
struct Seen(Vec<(u64, Space)>);

impl Seen {
    /// 不在、打不开、说不出有多大的是 `None`。
    fn disk(&mut self, cx: &Cx, dir: &Path) -> Option<SysDisk> {
        let dir = fs::File::open(dir).ok()?;
        let on = rustix::fs::fstat(&dir).ok()?;
        if rustix::fs::FileType::from_raw_mode(on.st_mode) != rustix::fs::FileType::Directory {
            return None;
        }
        #[allow(clippy::unnecessary_cast)] // 各平台的字段类型不同
        let dev = on.st_dev as u64;
        let space = cx.core.options.disks.space(dir.as_fd()).ok()?;
        if space.total == 0 {
            return None;
        }
        // 一个磁盘可能分成几块，各有编号，一共和剩下的却是同一份（btrfs 的子卷、Mac 的系统盘）
        let same = |(d, s): &(u64, Space)| (*d == dev && s.total == space.total) || *s == space;
        let id = match self.0.iter().position(same) {
            Some(i) => i,
            None => {
                self.0.push((dev, space));
                self.0.len() - 1
            }
        };
        Some(SysDisk {
            id: id as u32,
            total: space.total,
            free: space.free,
        })
    }
}

fn memory(machine: &Path) -> Option<SysMemory> {
    let all = fs::read_to_string(machine.join("proc/meminfo")).ok()?;
    let of = |name: &str| {
        let line = all
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
        let kb: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kb.checked_mul(1024)
    };
    Some(SysMemory {
        total: of("MemTotal")?,
        available: of("MemAvailable")?,
    })
}

fn load(machine: &Path) -> Option<SysLoad> {
    let n = match fs::read_to_string(machine.join("proc/loadavg")) {
        Ok(all) => {
            let n: Vec<f64> = (all.split_whitespace().take(3))
                .filter_map(|n| n.parse().ok())
                .collect();
            <[f64; 3]>::try_from(n).ok()?
        }
        Err(_) => system_load()?,
    };
    Some(SysLoad {
        one: n[0],
        five: n[1],
        fifteen: n[2],
    })
}

/// 没有 `/proc` 的系统。
fn system_load() -> Option<[f64; 3]> {
    #[cfg(target_os = "macos")]
    {
        let mut n = [0.0; 3];
        // SAFETY: 最多写三个数，`n` 正好放得下
        if unsafe { libc::getloadavg(n.as_mut_ptr(), 3) } == 3 {
            return Some(n);
        }
    }
    None
}

fn uptime(machine: &Path) -> Option<u64> {
    let all = fs::read_to_string(machine.join("proc/uptime")).ok()?;
    let seconds: f64 = all.split_whitespace().next()?.parse().ok()?;
    (seconds >= 0.0).then_some(seconds as u64)
}

/// 有几块电池时按容量合起来算；鼠标、键盘的不算。
fn battery(machine: &Path) -> Option<SysBattery> {
    let (mut now, mut full, mut plugged) = (0.0, 0.0, false);
    let all = fs::read_dir(machine.join("sys/class/power_supply")).ok()?;
    for b in all.flatten().map(|e| e.path()) {
        let read = |name: &str| {
            let v = fs::read_to_string(b.join(name)).ok()?;
            Some(v.trim().to_string())
        };
        if read("type").as_deref() != Some("Battery") || read("scope").as_deref() == Some("Device")
        {
            continue;
        }
        let Some(percent) = read("capacity").and_then(|v| v.parse::<f64>().ok()) else {
            continue;
        };
        let weight = (read("energy_full").or_else(|| read("charge_full")))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|w| *w > 0.0)
            .unwrap_or(1.0);
        now += percent.clamp(0.0, 100.0) * weight;
        full += weight;
        plugged |= read("status").is_some_and(|s| s != "Discharging" && s != "Unknown");
    }
    (full > 0.0).then(|| SysBattery {
        percent: (now / full).round() as u32,
        charging: plugged,
    })
}

impl BuiltinActor for SysActor {
    fn id(&self) -> &'static str {
        "sys/main"
    }

    fn preview(&self, cx: &Cx, _capability: &str, args: &Value) -> Preview {
        let summary = "看这台机器的状态";
        match folders(cx, args) {
            Ok(all) => {
                let mut p = Preview::ok(summary, "", Value::Null);
                for f in &all {
                    match text(f) {
                        Ok(f) => p.resources.push(Resource::Path(f)),
                        Err(e) => return Preview::failed(summary, e),
                    }
                }
                p.data = to_value(&all);
                p
            }
            Err(e) => Preview::failed(summary, e),
        }
    }

    fn execute(
        &self,
        cx: &Cx,
        _capability: &str,
        args: &Value,
        _approved: &Preview,
    ) -> RequestResult {
        let machine = &cx.core.options.system_root;
        let mut seen = Seen::default();
        // 安卓的最上一层是只读的系统分区，总是满的，说了没有用
        let system = match cfg!(target_os = "android") {
            true => None,
            false => seen.disk(cx, machine),
        };
        let home = seen.disk(cx, cx.core.home());
        let folders = (folders(cx, args)?.iter())
            .map(|f| seen.disk(cx, f))
            .collect();
        Ok(to_value(&SysInfoReply {
            system,
            home,
            folders,
            memory: memory(machine),
            load: load(machine),
            cpus: (std::thread::available_parallelism().ok()).map(|n| n.get() as u32),
            uptime_s: uptime(machine),
            battery: battery(machine),
        }))
    }

    fn reconcile(&self, _cx: &Cx, _capability: &str, _data: &Value) -> Reconciled {
        Reconciled::NotExecuted
    }
}
