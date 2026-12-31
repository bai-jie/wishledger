//! 只用命令行的人：让系统在登录后启动常驻进程（systemd 用户服务）。用户运行了命令才写。
//! 用桌面版的不需要它，桌面版自己有“登录后自动启动”。

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
};

use clap::ValueEnum;
use wishledger_core::{
    SystemOptions,
    agent::is_system_dir,
    autostart::{check_place, config_dir, quoted, this_program},
    llm::{Place, find_program},
    open_files,
};

use crate::{Client, places::places, show};

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Switch {
    /// 写好服务，现在就启动，以后登录后自动启动
    On,
    /// 停掉并删掉服务
    Off,
}

/// 我们写的服务第一行是这个，别的不动。
const MARK: &str = "# 由 wishledger autostart 写的";

/// 这个程序以后自动运行安不安全。桌面版也来问，它不认识账本。
pub fn check(o: SystemOptions, program: &Path) -> Result<(), String> {
    allowed(program, &Client::connect(o)?.agent_workdirs()?).map(|_| ())
}

/// `used`：agent 用过的工作目录。返回去掉了它们的 PATH。
fn allowed(program: &Path, used: &[PathBuf]) -> Result<OsString, String> {
    check_place(program)?;
    let path = program.to_str().ok_or("路径不是有效的文字")?;
    let place = Place {
        dir: Path::new("/"),
        untrusted: used,
    };
    Ok(find_program(path, &[], &place)?.1)
}

pub fn run(o: SystemOptions, switch: Option<Switch>) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("只支持用 systemd 的 Linux".into());
    }
    let name = service_name(&o.data_dir);
    let file = config_dir()?.join("systemd/user").join(&name);
    let old = match std::fs::read_to_string(&file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(failed(&file, e)),
    };
    let ours = old.as_ref().is_none_or(|t| t.starts_with(MARK));
    let Some(switch) = switch else {
        let now = unit(&this_program()?, &o.data_dir, &o.home, "");
        println!(
            "{}",
            match old {
                None => "登录后不会自动启动常驻进程。打开：wishledger autostart on".into(),
                Some(_) if !ours => format!(
                    "{} 不是 wishledger 写的，登录后会不会启动由它决定",
                    show::esc(&file.display().to_string())
                ),
                Some(old) if now.is_ok_and(|n| command(&n) == command(&old)) =>
                    format!("登录后自动启动常驻进程，服务是 {name}"),
                Some(_) => format!(
                    "登录后自动启动常驻进程（{name}），但写的和现在这个程序不一样，可能换过位置。再运行一次 wishledger autostart on 就改成现在这个"
                ),
            }
        );
        return Ok(());
    };
    if !ours {
        return Err(format!(
            "{} 不是 wishledger 写的，没有动它。不要它了就自己停掉、删掉再试",
            show::esc(&file.display().to_string())
        ));
    }
    match switch {
        Switch::On => on(o, &name, &file, old),
        Switch::Off if old.is_none() => {
            println!("本来就没有打开");
            Ok(())
        }
        Switch::Off => off(o, &name, &file),
    }
}

fn on(o: SystemOptions, name: &str, file: &Path, old: Option<String>) -> Result<(), String> {
    let (data, home) = (o.data_dir.clone(), o.home.clone());
    // 查完就放开数据目录，服务才启动得了
    let (used, running) = {
        let c = Client::connect(o)?;
        (c.agent_workdirs()?, matches!(c, Client::Remote(_)))
    };
    let program = this_program()?;
    let path = allowed(&program, &used)?;
    let text = unit(&program, &data, &home, &lasting_path(&path))?;
    write(file, &text).map_err(|e| failed(file, e))?;

    let systemctl = |args: &[&str]| systemctl(args, Some(&used));
    let mut args = vec!["enable"];
    // 已经有一个常驻进程时，再启动一个只会失败
    if !running {
        args.push("--now");
    }
    args.push(name);
    let done = systemctl(&["daemon-reload"]).and_then(|()| {
        // 以前失败的次数不算；从没启动过的会出错，不要紧
        let _ = systemctl(&["reset-failed", name]);
        systemctl(&args)
    });
    if let Err(e) = done {
        let back = match &old {
            Some(old) => {
                let r = write(file, old);
                let _ = systemctl(&["daemon-reload"]);
                r.map(|()| "没有改，还是原来的设置")
            }
            None => {
                let _ = systemctl(&["disable", name]);
                remove(file).map(|()| "没有打开")
            }
        };
        return Err(format!("{e}\n{}", back.map_err(|e| failed(file, e))?));
    }
    println!("打开了，服务是 {name}");
    match (running, old) {
        (false, _) => println!("常驻进程已经启动"),
        (true, Some(old)) if command(&old) == command(&text) => {}
        (true, _) => println!("现在已经有一个常驻进程在运行，没有另外启动；下次登录起由系统启动"),
    }
    println!(
        "应用的通知只在时间线里，要看就用 wishledger ui 或桌面版；出错信息在 journalctl --user -u {name}。注销后会停；想不登录也运行：loginctl enable-linger"
    );
    Ok(())
}

/// 账本打不开、程序不在了，也要关得掉。
fn off(o: SystemOptions, name: &str, file: &Path) -> Result<(), String> {
    // 数据目录已经没有时，不要因此又建出来
    let used = (o.data_dir.is_dir())
        .then(|| Client::connect(o).and_then(|c| c.agent_workdirs()).ok())
        .flatten();
    let stopped = systemctl(&["disable", "--now", name], used.as_deref());
    remove(file).map_err(|e| failed(file, e))?;
    let stopped = stopped.and(systemctl(&["daemon-reload"], used.as_deref()));
    if let Err(e) = stopped {
        return Err(format!(
            "{e}\n文件已经删掉，以后登录不会再启动；现在在运行的可能还没有停"
        ));
    }
    println!("关掉了，服务和它的文件都删了；数据没有动");
    Ok(())
}

fn failed(file: &Path, e: std::io::Error) -> String {
    format!("{}：{e}", show::esc(&file.display().to_string()))
}

/// 先写好再换上；结尾不是 .service，systemd 不认。
fn write(file: &Path, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(file.parent().expect("在 systemd/user 里"))?;
    let new = file.with_extension("new");
    std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, file))
}

/// 连同“登录后启动”的那个链接，systemctl 没删成时也不留下。
fn remove(file: &Path) -> std::io::Result<()> {
    let name = file.file_name().expect("是文件");
    let _ = std::fs::remove_file(file.with_file_name("default.target.wants").join(name));
    std::fs::remove_file(file)
}

/// 不是默认的数据目录时，各用各的服务。
fn service_name(data_dir: &Path) -> String {
    let default = places(None, None).is_ok_and(|(d, _)| d == data_dir);
    if default {
        return "wishledger.service".into();
    }
    // FNV-1a：不同版本的程序算出来也一样
    let dir = data_dir.as_os_str().as_encoded_bytes();
    let hash = dir.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("wishledger-{hash:016x}.service")
}

/// 启动的是什么；PATH 随终端变，不比。
fn command(unit: &str) -> Option<&str> {
    unit.lines().find(|l| l.starts_with("ExecStart="))
}

/// 服务自己的 PATH 常常很短，找不到 `~/.local/bin` 里的 claude 等，所以记下现在的。
/// 只留以后还在、别人不能写的。
fn lasting_path(path: &OsString) -> String {
    let dirs = std::env::split_paths(path).filter_map(|d| {
        let s = d.to_str()?.to_string();
        let keep = !d.starts_with("/nix/store") && check_place(&d).is_ok() && quoted(&s).is_ok();
        keep.then_some(s)
    });
    dirs.collect::<Vec<_>>().join(":")
}

fn unit(program: &Path, data_dir: &Path, home: &Path, path: &str) -> Result<String, String> {
    let q = |p: &Path| quoted(p.to_str().ok_or("路径不是有效的文字")?);
    let command = q(program)?;
    let path = match path {
        "" => String::new(),
        p => format!("Environment={}\n", quoted(&format!("PATH={p}"))?),
    };
    Ok(format!(
        "{MARK}，不要改；关掉用 wishledger autostart off
[Unit]
Description=wishledger
# 程序卸载了就不启动
ConditionFileIsExecutable={}
StartLimitIntervalSec=600
StartLimitBurst=4

[Service]
{path}ExecStart={command} --data-dir {} --home {} serve --no-notifications
Restart=on-failure
RestartSec=10
# 只告诉常驻进程要停了，正在进行的运行由它等
KillMode=mixed
TimeoutStopSec=60

[Install]
WantedBy=default.target
",
        program.display(),
        q(data_dir)?,
        q(home)?
    ))
}

/// `used`：agent 用过的工作目录；不知道有哪些时，只用系统目录里的。
fn systemctl(args: &[&str], used: Option<&[PathBuf]>) -> Result<(), String> {
    let (program, path) = match used {
        Some(used) => {
            let place = Place {
                dir: Path::new("/"),
                untrusted: used,
            };
            find_program("systemctl", &[], &place)?
        }
        None => {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let dirs: Vec<_> = std::env::split_paths(&path)
                .filter(|d| d.canonicalize().is_ok_and(|d| is_system_dir(&d)))
                .collect();
            let found = (dirs.iter().map(|d| d.join("systemctl"))).find(|f| f.is_file());
            let path = std::env::join_paths(&dirs).map_err(|e| e.to_string())?;
            (found.ok_or("找不到 systemctl")?, path)
        }
    };
    let out = open_files::as_user(&mut std::process::Command::new(program))
        .env("PATH", path)
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("systemctl：{e}"))?;
    match out.status.success() {
        true => Ok(()),
        false => Err(format!(
            "systemctl --user {}：{}",
            args.join(" "),
            show::esc(String::from_utf8_lossy(&out.stderr).trim())
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_quoted_or_refused() {
        let u = |data: &str, path: &str| {
            let program = Path::new("/a b/wishledger");
            unit(program, Path::new(data), Path::new("/h"), path)
        };
        let text = u("/数据", "/bin:/b c").unwrap();
        let want = "\nEnvironment=\"PATH=/bin:/b c\"\nExecStart=\"/a b/wishledger\" --data-dir \"/数据\" --home \"/h\" serve --no-notifications\n";
        assert!(text.contains(want), "{text}");
        assert!(text.contains("\nConditionFileIsExecutable=/a b/wishledger\n"));
        // 出错信息要进系统日志
        assert!(text.starts_with(MARK) && !text.contains("Standard"));
        // PATH 变了不算换过程序
        assert_eq!(command(&text), command(&u("/数据", "").unwrap()));
        assert!(u("/%h", "").is_err() && u("/a\nExecStart=/x", "").is_err());
    }

    #[test]
    fn the_path_keeps_only_places_that_last() {
        let t = tempfile::tempdir_in("/tmp").unwrap();
        let dirs = ["/nix/store/x/bin".into(), t.path().into(), "/".into()] as [PathBuf; 3];
        assert_eq!(lasting_path(&std::env::join_paths(dirs).unwrap()), "/");
    }
}
