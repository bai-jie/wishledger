//! 只用命令行的人：让系统在登录后启动常驻进程（systemd 用户服务）。用户运行了命令才写。
//! 用桌面版的不需要它，桌面版自己有“登录后自动启动”。

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use clap::ValueEnum;
use wishledger_core::{
    SystemOptions, core_dump,
    llm::{Place, find_program},
};

use crate::{
    Client,
    places::{config_dir, places, quoted, this_program},
    show,
};

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Switch {
    /// 写好服务，现在就启动，以后登录后自动启动
    On,
    /// 停掉并删掉服务
    Off,
}

pub fn run(o: SystemOptions, switch: Option<Switch>) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("只支持用 systemd 的 Linux".into());
    }
    let name = service_name(&o.data_dir);
    let file = config_dir()?.join("systemd/user").join(&name);
    let program = this_program()?;
    let text = unit(&program, &o.data_dir, &o.home);
    let old = std::fs::read_to_string(&file).ok();
    let Some(switch) = switch else {
        println!(
            "{}",
            match old {
                None => "登录后不会自动启动常驻进程。打开：wishledger autostart on".into(),
                Some(old) if text.as_ref() == Ok(&old) =>
                    format!("登录后自动启动常驻进程，服务是 {name}"),
                Some(_) => format!(
                    "登录后自动启动常驻进程（{name}），但写的和现在这个程序不一样，可能换过位置。再运行一次 wishledger autostart on 就改成现在这个"
                ),
            }
        );
        return Ok(());
    };
    // 查完就放开数据目录，服务才启动得了
    let (used, running) = {
        let c = Client::connect(o)?;
        (c.agent_workdirs()?, matches!(c, Client::Remote(_)))
    };
    let place = Place {
        dir: Path::new("/"),
        untrusted: &used,
    };
    let path = program.to_str().ok_or("路径不是有效的文字")?;
    find_program(path, &[], &place)?;
    let systemctl = |args: &[&str]| systemctl(args, &place);
    let failed = |e: std::io::Error| format!("{}：{e}", show::esc(&file.display().to_string()));

    if switch == Switch::Off {
        if old.is_none() {
            println!("本来就没有打开");
            return Ok(());
        }
        // 停不下来也要删掉文件，下次登录就不会再启动
        let stopped = systemctl(&["disable", "--now", &name]);
        std::fs::remove_file(&file).map_err(failed)?;
        systemctl(&["daemon-reload"])?;
        stopped?;
        println!("关掉了，服务和它的文件都删了；数据没有动");
        return Ok(());
    }

    let text = text?;
    let dir = file.parent().expect("在 systemd/user 里");
    std::fs::create_dir_all(dir).map_err(failed)?;
    // 先写好再换上；结尾不是 .service，systemd 不认
    let new = file.with_extension("new");
    std::fs::write(&new, &text)
        .and_then(|()| std::fs::rename(&new, &file))
        .map_err(failed)?;
    let mut args = vec!["enable"];
    // 已经有一个常驻进程时，再启动一个只会失败
    if !running {
        args.push("--now");
    }
    args.push(&name);
    if let Err(e) = systemctl(&["daemon-reload"]).and_then(|()| systemctl(&args)) {
        if old.is_none() {
            let _ = systemctl(&["disable", &name]);
            let _ = std::fs::remove_file(&file);
        }
        return Err(format!("{e}\n没有打开"));
    }
    println!("打开了，服务是 {name}");
    match (running, old) {
        (false, _) => println!("常驻进程已经启动"),
        (true, Some(old)) if old == text => {}
        (true, _) => println!("现在已经有一个常驻进程在运行，没有另外启动；下次登录起由系统启动"),
    }
    println!(
        "应用的通知只在时间线里，要看就用 wishledger ui 或桌面版。注销后会停；想不登录也运行：loginctl enable-linger"
    );
    Ok(())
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

fn unit(program: &Path, data_dir: &Path, home: &Path) -> Result<String, String> {
    let q = |p: &Path| quoted(p.to_str().ok_or("路径不是有效的文字")?);
    Ok(format!(
        "[Unit]
Description=wishledger
StartLimitIntervalSec=600
StartLimitBurst=4

[Service]
ExecStart={} --data-dir {} --home {} serve
Restart=on-failure
RestartSec=10
# 只告诉常驻进程要停了，正在进行的运行由它等
KillMode=mixed
TimeoutStopSec=60
# 应用的通知会打印出来，不要留进系统日志
StandardOutput=null

[Install]
WantedBy=default.target
",
        q(program)?,
        q(data_dir)?,
        q(home)?
    ))
}

fn systemctl(args: &[&str], place: &Place) -> Result<(), String> {
    let (program, path): (PathBuf, _) = find_program("systemctl", &[], place)?;
    let out = core_dump::as_user(&mut std::process::Command::new(program))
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
        let u = |data: &str| {
            unit(
                Path::new("/a b/wishledger"),
                Path::new(data),
                Path::new("/h"),
            )
        };
        let text = u("/数据").unwrap();
        let want = "\nExecStart=\"/a b/wishledger\" --data-dir \"/数据\" --home \"/h\" serve\n";
        assert!(text.contains(want), "{text}");
        assert!(u("/%h").is_err() && u("/a\nExecStart=/x").is_err());
    }
}
