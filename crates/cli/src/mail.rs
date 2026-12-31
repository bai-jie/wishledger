//! `wishledger mail`：应用能读的邮箱。

use std::fmt::Write;

use clap::Subcommand;
use wishledger_core::{
    command::{Command, Response},
    mail::{
        accounts::{MailAccounts, MailInfo, MailSettings},
        servers::MailServer,
    },
    secrets::SecretValue,
};

use crate::{
    Client,
    show::{self, esc},
    terminal,
};

#[derive(Subcommand)]
pub enum MailAction {
    /// 添加一个邮箱，或给已有的换授权码。授权码在提示后输入（不显示），或从标准输入读
    Add {
        address: String,
        /// 服务器，如 imap.example.com；常见的邮箱不用写
        #[arg(long)]
        server: Option<String>,
        /// 端口，默认 993；一定加密
        #[arg(long)]
        port: Option<u16>,
        /// 登录名，和地址不一样时才写
        #[arg(long)]
        user: Option<String>,
    },
    /// 再登录一次，看还行不行
    Try { address: String },
    /// 有哪些文件夹；应用的设置里照着写
    Folders { address: String },
    /// 不再用这个邮箱，授权码一起删掉；邮箱里的邮件不受影响
    Remove { address: String },
    /// 让不让一个应用看像验证码、重置密码的邮件。默认不让
    Sensitive { app: String, switch: Switch },
}

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

fn accounts(c: &Client) -> Result<MailAccounts, String> {
    match c.run(Command::MailAccounts {})? {
        Response::MailAccounts(a) => Ok(a),
        _ => Err(crate::UNEXPECTED.into()),
    }
}

impl MailAction {
    pub fn command(self, c: &Client) -> Result<Command, String> {
        Ok(match self {
            Self::Add {
                address,
                server,
                port,
                user,
            } => {
                let address = address.trim().to_lowercase();
                let site = address.split_once('@').map_or("", |(_, d)| d);
                let all = accounts(c)?;
                let known = |s: &&MailServer| match &server {
                    Some(h) => s.host.as_ref() == Some(h),
                    None => s.domains.iter().any(|(d, _)| d == site),
                };
                if let Some(s) = all.servers.iter().find(known) {
                    if let Some(why) = &s.blocked {
                        return Err(why.clone());
                    }
                    println!("{}：{}", s.name, s.help);
                }
                // 只换授权码的，服务器照原来的
                let old = all.accounts.into_iter().find(|a| a.address == address);
                let old = old.filter(|_| server.is_none() && port.is_none() && user.is_none());
                let (host, port, user) = match old {
                    Some(o) => (Some(o.host), Some(o.port), Some(o.user)),
                    None => (server, port, user),
                };
                Command::SetMailAccount {
                    account: MailSettings {
                        address,
                        host,
                        port,
                        user,
                    },
                    code: Some(SecretValue(terminal::ask_hidden(
                        "粘贴授权码（不会显示）：",
                    )?)),
                }
            }
            Self::Try { address } => Command::TryMailAccount { address },
            Self::Folders { address } => Command::MailFolders { address },
            Self::Remove { address } => Command::RemoveMailAccount { address },
            Self::Sensitive { app, switch } => Command::SetMailSensitive {
                app,
                on: switch == Switch::On,
            },
        })
    }
}

pub fn account(a: &MailInfo) -> String {
    let mut out = format!("{}  {}:{}", esc(&a.address), esc(&a.host), a.port);
    if a.user != a.address {
        let _ = write!(out, "，登录名 {}", esc(&a.user));
    }
    if !a.used_by.is_empty() {
        let apps: Vec<_> = a.used_by.iter().map(|a| esc(a)).collect();
        let _ = write!(out, "；在用它的应用：{}", apps.join("、"));
    }
    if let Some(p) = &a.problem {
        let _ = write!(
            out,
            "\n  收不了：{}\n  再试一次：wishledger mail try {}",
            esc(p),
            esc(&a.address)
        );
    }
    if let Some(n) = &a.notice {
        let _ = write!(out, "\n注意：{}", esc(n));
    }
    out
}

pub fn list(a: &MailAccounts) -> String {
    let empty = "还没有加邮箱。添加：wishledger mail add <地址>";
    show::lines(&a.accounts, account, empty)
}

/// 每行一个。应用的设置里写“地址/文件夹”。
pub fn folders(all: &[String]) -> String {
    show::lines(all, |f| esc(f), "没有文件夹")
}
