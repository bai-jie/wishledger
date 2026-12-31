//! 用户加的邮箱：地址、服务器，和密钥库里的授权码。
//!
//! 存之前真的登录一次。授权码和邮箱一起存、一起删。它登记的网站是“服务器:端口”，
//! 清单里写不出带端口的网站，所以应用的“密钥”设置选不到它，只有这里取。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    MailError, MailResult, Place,
    conn::{Conn, Wait},
    imap::Imap,
    servers::{self, MailServer},
};
use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, json_column},
    ledger::DbResult,
    manifest::{Config, Manifest, SettingKind},
    news::SYSTEM,
    secrets::{SecretValue, site},
    types::ErrorCode,
};

const MAX_ACCOUNTS: usize = 20;
/// 登录不了时，隔多久自己再试；连着试这么多次还不行，就等用户来改。
/// 有的邮箱忙的时候也说密码不对；一直试又会被锁。
const AGAIN_MS: i64 = 3_600_000;
const TRIES: u32 = 3;

/// 存着的一个邮箱，编号就是地址。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MailAccount {
    pub host: String,
    pub port: u16,
    /// 登录名，多半就是地址
    pub user: String,
    /// 授权码在密钥库里的名字
    pub secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refused>,
}

/// 上次不让登录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Refused {
    pub why: String,
    pub time: i64,
    /// 连着几次了
    pub times: u32,
}

impl Refused {
    fn may_try(&self, now: i64) -> bool {
        self.times < TRIES && now - self.time >= AGAIN_MS
    }
}

/// 用户填的一个邮箱。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MailSettings {
    pub address: String,
    /// 服务器，如 `imap.example.com`；常见的邮箱可以不写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// 不写就是 993
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// 登录名和地址不一样时才写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MailInfo {
    pub address: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// 现在登录不了的原因
    pub problem: Option<String>,
    /// 哪些应用在用（含待启用的）
    pub used_by: Vec<String>,
    /// 刚存完时要告诉用户的话：授权码存成了明文
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MailAccounts {
    pub accounts: Vec<MailInfo>,
    /// 各家邮箱怎么填
    pub servers: Vec<MailServer>,
}

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

fn none(address: &str) -> CommandError {
    let m = format!("没有加过 {address} 这个邮箱");
    CommandError::new(CommandErrorCode::NotFound, m)
}

impl From<MailError> for CommandError {
    fn from(e: MailError) -> Self {
        let code = match &e {
            MailError::Gone(_) => CommandErrorCode::NotFound,
            _ => CommandErrorCode::NotReady,
        };
        CommandError::new(code, e.to_string())
    }
}

fn row(tx: &Transaction, address: &str) -> DbResult<Option<MailAccount>> {
    tx.prepare_cached("SELECT body FROM mail_accounts WHERE address = ?1")?
        .query_row([address], |r| json_column(&r.get::<_, String>(0)?))
        .optional()
}

fn write(tx: &Transaction, address: &str, a: &MailAccount) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO mail_accounts(address, body) VALUES(?1, ?2)",
        params![address, to_value(a).to_string()],
    )?;
    Ok(())
}

/// 应用用到的邮箱和文件夹：设置的名字 → 设置的值。
pub fn used<'a>(m: &'a Manifest, c: &'a Config) -> impl Iterator<Item = (&'a str, &'a str)> {
    (m.settings.iter())
        .filter(|(_, s)| s.kind == SettingKind::Mailbox)
        .filter_map(|(k, _)| Some((k.as_str(), c.settings.get(k)?.as_str())))
}

/// 授权码登记的网站。
fn site_at(host: &str, port: u16) -> String {
    let s = format!("{host}:{port}");
    site(&s).unwrap_or(s)
}

impl Core {
    pub(crate) fn mail_account(&self, address: &str) -> DbResult<Option<MailAccount>> {
        self.store.tx(|tx| row(tx, address))
    }

    fn all_accounts(&self) -> DbResult<Vec<(String, MailAccount)>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT address, body FROM mail_accounts ORDER BY address")?
                .query_map([], |r| {
                    Ok((r.get(0)?, json_column(&r.get::<_, String>(1)?)?))
                })?
                .collect()
        })
    }

    /// 哪些密钥是授权码：编号 → 地址。
    pub(crate) fn mail_codes(&self) -> DbResult<BTreeMap<String, String>> {
        let all = self.all_accounts()?.into_iter();
        Ok(all.map(|(address, a)| (a.secret, address)).collect())
    }

    /// 授权码不能当普通的密钥改、删：改了没有登录试过，删了邮箱还在。
    pub(crate) fn not_mail_code(&self, id: &str, what: &str) -> CommandResult<()> {
        match self.mail_codes()?.remove(id) {
            Some(address) => Err(invalid(format!(
                "这是 {address} 的授权码，要到“我的 → 邮箱”里{what}"
            ))),
            None => Ok(()),
        }
    }

    /// 设置里选的邮箱加过没有。文件夹在不在，用的时候才知道。
    pub(crate) fn check_mailbox(&self, value: &str) -> DbResult<Result<(), String>> {
        let Some(place) = Place::read(value) else {
            return Ok(Err("要写成 me@example.com/INBOX 的样子".into()));
        };
        let address = place.address;
        Ok((self.mail_account(&address)?.map(|_| ()))
            .ok_or_else(|| format!("没有加过 {address} 这个邮箱，先到“我的 → 邮箱”里加")))
    }

    /// 选了但用不了的邮箱，写成“设置（标题）：原因”。
    pub(crate) fn unusable_mailboxes(&self, m: &Manifest, c: &Config) -> DbResult<Vec<String>> {
        let mut out = vec![];
        for (key, value) in used(m, c).filter(|(_, v)| !v.is_empty()) {
            if let Err(e) = self.check_mailbox(value)? {
                out.push(format!("{key}（{}）：{e}", m.settings[key].title));
            }
        }
        Ok(out)
    }

    pub(crate) fn set_mail_sensitive(&self, app: &str, on: bool) -> CommandResult<()> {
        self.known(app)?;
        let a = self.permissions(app)?.0;
        if on && a.sensitive_mail.is_none() {
            return Err(invalid("它不读邮件，不用打开"));
        }
        Ok(self.set_gives_sensitive(app, on)?)
    }

    pub fn mail_accounts(&self) -> CommandResult<MailAccounts> {
        let mut users: Vec<(String, String)> = vec![];
        for a in self.apps()? {
            let pending = a.pending.as_ref().map(|p| &p.config);
            for c in a.active.iter().chain(pending) {
                let Some((p, _)) = self.package(&a.app, c.version)? else {
                    continue;
                };
                let places = used(&p.manifest, c).filter_map(|(_, v)| Place::read(v));
                for place in places {
                    let pair = (place.address, a.app.clone());
                    if !users.contains(&pair) {
                        users.push(pair);
                    }
                }
            }
        }
        let accounts = self
            .all_accounts()?
            .into_iter()
            .map(|(address, a)| MailInfo {
                used_by: (users.iter())
                    .filter(|(x, _)| *x == address)
                    .map(|(_, app)| app.clone())
                    .collect(),
                problem: a.refused.map(|r| r.why).or_else(|| {
                    (self.secret_missing(&a.secret)).then(|| "授权码不见了，请重新填".into())
                }),
                address,
                host: a.host,
                port: a.port,
                user: a.user,
                notice: None,
            });
        Ok(MailAccounts {
            accounts: accounts.collect(),
            servers: servers::all(),
        })
    }

    fn mail_info(&self, address: &str) -> CommandResult<MailInfo> {
        let all = self.mail_accounts()?.accounts;
        let one = all.into_iter().find(|a| a.address == address);
        one.ok_or_else(|| none(address))
    }

    /// 加一个，或改已有的。登录得了才存。不写授权码就用原来的，换了服务器的要重新填。
    pub fn set_mail_account(
        &self,
        new: &MailSettings,
        code: Option<SecretValue>,
    ) -> CommandResult<MailInfo> {
        let address = servers::address(&new.address);
        let address = address.ok_or_else(|| invalid("这不像一个邮箱地址"))?;
        if let Some(why) = servers::blocked(&address) {
            return Err(invalid(why));
        }
        let given = new.host.as_deref().map(str::trim).filter(|h| !h.is_empty());
        let host = match given {
            Some(h) => h.trim_end_matches('.').to_ascii_lowercase(),
            None => (servers::host(&address))
                .ok_or_else(|| invalid("不知道这个邮箱的服务器在哪里，要选是哪一家，或自己填"))?
                .into(),
        };
        if !servers::is_host(&host) {
            return Err(invalid("服务器要写成 imap.example.com 的样子"));
        }
        let port = new.port.unwrap_or(servers::PORT);
        // 443 会和网站的密钥混在一起；另外几个是不加密的，或发信用的
        if matches!(port, 0 | 25 | 80 | 110 | 143 | 443 | 465 | 587 | 995) {
            return Err(invalid(
                "端口不对：要填收信的、加密的 IMAP 端口，一般是 993",
            ));
        }
        let code = code.map(|c| SecretValue(c.0.split_whitespace().collect()));
        if let Some(c) = &code {
            c.check()
                .map_err(|e| invalid(e.replace("密钥", "授权码")))?;
        }
        // 从看原来的到存完，中间不能有别的改动
        let _one = self.mailboxes.setting.lock().unwrap();
        let old = self.mail_account(&address)?;
        if old.is_none() && self.all_accounts()?.len() >= MAX_ACCOUNTS {
            return Err(invalid(format!("最多加 {MAX_ACCOUNTS} 个邮箱")));
        }
        let at = site_at(&host, port);
        let same = old.as_ref().filter(|o| (&o.host, o.port) == (&host, port));
        let value = match (&code, same) {
            (Some(c), _) => c.clone(),
            (None, Some(o)) => (self.credential(&o.secret, &at))
                .map_err(|e| CommandError::new(CommandErrorCode::NotReady, e.message))?,
            (None, None) => return Err(invalid("没有填授权码")),
        };
        let names = match new.user.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) if u.len() <= 200 && u.bytes().all(|b| b.is_ascii_graphic()) => vec![u.into()],
            Some(_) => return Err(invalid("登录名里只能有英文字母、数字和符号")),
            None => servers::names(&address, &host),
        };
        let user = self.first_login(&host, port, names, &value)?;
        let mut notice = None;
        let secret = match code {
            Some(c) => {
                let id = same.map(|o| o.secret.clone());
                let saved =
                    self.set_secret(id, format!("{address} 的授权码"), &at, Some(c), false)?;
                notice = saved.notice;
                saved.id
            }
            None => same.map(|o| o.secret.clone()).unwrap_or_default(),
        };
        let now = MailAccount {
            host,
            port,
            user,
            secret,
            refused: None,
        };
        self.store.tx(|tx| write(tx, &address, &now))?;
        self.mailboxes.forget(&address);
        self.mailboxes.look_soon(&address);
        // 换了服务器：原来那条不再用
        if let Some(o) = old.filter(|o| o.secret != now.secret) {
            self.drop_code(&o.secret)?;
        }
        Ok(MailInfo {
            notice,
            ..self.mail_info(&address)?
        })
    }

    fn drop_code(&self, id: &str) -> CommandResult<()> {
        match self.remove_secret(id) {
            Err(e) if e.code == CommandErrorCode::NotFound => Ok(()),
            r => r,
        }
    }

    /// 真的登录一次，返回用得了的登录名。
    fn first_login(
        &self,
        host: &str,
        port: u16,
        names: Vec<String>,
        code: &SecretValue,
    ) -> MailResult<String> {
        let mut last = MailError::Failed("没有登录名".into());
        for name in names {
            let wait = self.mail_wait(&|| None);
            let conn = Conn::open(host, port, &self.options.mail, wait)?;
            match Imap::login(conn, &name, code, wait) {
                // 登录得了、却看不了信的，也要现在就说
                Ok(mut i) => return i.open("INBOX", wait).map(|_| name),
                Err(e @ MailError::Login(_)) => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    /// 用存着的再登录一次。登录得了，以前不让登录的就不算了。
    pub fn try_mail_account(&self, address: &str) -> CommandResult<MailInfo> {
        let a = self.mail_account(address)?.ok_or_else(|| none(address))?;
        self.mailboxes.forget(address);
        let wait = self.mail_wait(&|| None);
        let r = (self.log_in(address, &a, wait)).and_then(|mut i| i.open("INBOX", wait));
        self.mailboxes.look_soon(address);
        r?;
        self.mail_info(address)
    }

    pub fn mail_folders(&self, address: &str) -> CommandResult<Vec<String>> {
        let a = self.usable_account(address)?;
        let wait = self.mail_wait(&|| None);
        Ok(self.log_in(address, &a, wait)?.folders(wait)?)
    }

    /// 先删邮箱再删授权码：中途失败时，剩下的授权码在密钥页还看得到、删得掉。
    pub fn remove_mail_account(&self, address: &str) -> CommandResult<()> {
        let _one = self.mailboxes.setting.lock().unwrap();
        let a = self.mail_account(address)?.ok_or_else(|| none(address))?;
        self.store.tx(|tx| {
            tx.execute("DELETE FROM mail_accounts WHERE address = ?1", [address])?;
            super::watch::forget_account(tx, address)
        })?;
        self.mailboxes.forget(address);
        self.drop_code(&a.secret)
    }

    /// 现在能不能去登录：刚被拒绝过的，先不再试。
    pub(super) fn usable_account(&self, address: &str) -> MailResult<MailAccount> {
        let failed = |e: rusqlite::Error| MailError::Failed(format!("账本出错：{e}"));
        let a = self.mail_account(address).map_err(failed)?;
        let a =
            a.ok_or_else(|| MailError::Gone(format!("没有加过 {address} 这个邮箱，或已经删了")))?;
        let now = self.steady_now().map_err(failed)?;
        match &a.refused {
            Some(r) if !r.may_try(now) => Err(MailError::Login(r.why.clone())),
            _ => Ok(a),
        }
    }

    /// 应用要看信时，隔了一小时还不让登录：通知用户一次，不打开界面的人不会知道它停了。
    /// 第一次不说：有的邮箱忙的时候也说密码不对。`before` 是登录以前的。
    pub(super) fn tell_refused(&self, address: &str, before: &MailAccount) {
        let times = |a: &MailAccount| a.refused.as_ref().map_or(0, |r| r.times);
        let now = self.mail_account(address).ok().flatten();
        if times(before) == 1 && now.is_some_and(|a| times(&a) == 2) {
            self.notify(
                SYSTEM,
                &format!("收不了 {address} 的邮件"),
                "邮箱不让登录，多半是授权码作废了。要重新填，应用才能接着收信。",
                &format!("mail/{address}"),
            );
        }
    }

    /// 登录，并记下让不让登录。取授权码只在这里和 `set_mail_account`。
    pub(super) fn log_in(&self, address: &str, a: &MailAccount, wait: Wait) -> MailResult<Imap> {
        let code = self.credential(&a.secret, &site_at(&a.host, a.port));
        // 钥匙串锁着的，照它说的去解锁
        let code = code.map_err(|e| match e.code {
            ErrorCode::Unavailable => MailError::Login(e.message),
            _ => MailError::Login("授权码打不开了，请到“我的 → 邮箱”里重新填".into()),
        })?;
        let conn = Conn::open(&a.host, a.port, &self.options.mail, wait)?;
        let r = Imap::login(conn, &a.user, &code, wait);
        let refused = match &r {
            Ok(_) => None,
            Err(MailError::Login(why)) => Some(Refused {
                why: why.clone(),
                time: (self.steady_now()).map_err(|e| MailError::Failed(e.to_string()))?,
                times: a.refused.as_ref().map_or(0, |r| r.times) + 1,
            }),
            Err(_) => return r,
        };
        if refused != a.refused {
            let saved = self.store.tx(|tx| match row(tx, address)? {
                // 这期间换过授权码的不算
                Some(now) if now == *a => {
                    let refused = refused.clone();
                    write(tx, address, &MailAccount { refused, ..now })
                }
                _ => Ok(()),
            });
            saved.map_err(|e| MailError::Failed(format!("账本出错：{e}")))?;
        }
        r
    }
}
