//! 密钥库：用户存的密钥，如 API key。
//!
//! 名称和能发往的网站在账本数据库的 `secrets` 表里，值单独放在数据目录的 `secrets.json`
//! （只有自己能读）：能用系统的钥匙串时是加密的，主密钥在钥匙串里（`keyring.rs`）。应用、审批、账本和界面都只看得到名字；没有“读取密钥”的能力，
//! 只有内置 actor 在发出请求时用 `Core::credential` 取值，而且先核对网站。

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ureq::http::HeaderName;

use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, json_column},
    keyring::{MasterKey, Trouble},
    ledger::DbResult,
    manifest::{Config, Manifest, SettingKind},
    text::is_deceptive,
    types::{ErrorCode, RequestError, RequestResult},
};

/// 密钥的值。`Debug` 不显示内容；写成 JSON 是为了交给常驻进程，记账前由
/// `System::execute` 去掉。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct SecretValue(pub String);

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("（密钥）")
    }
}

/// 显示和记账时代替密钥的文字。
pub const HIDDEN: &str = "（密钥）";

impl SecretValue {
    fn check(&self) -> Result<(), String> {
        // 太短的会把回复里不相干的字也抹掉
        if !(8..=4096).contains(&self.0.len()) {
            return Err("密钥的长度要在 8 到 4096 个字符之间".into());
        }
        if !self.0.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("密钥里只能有英文字母、数字和符号，不能有空格或换行".into());
        }
        Ok(())
    }

    /// 可能出现在文字里的写法：原样，和放进网址时的写法。
    pub(crate) fn forms(&self) -> [String; 2] {
        let encoded = url::form_urlencoded::byte_serialize(self.0.as_bytes()).collect();
        [self.0.clone(), encoded]
    }

    pub fn is_in(&self, text: &str) -> bool {
        self.forms().iter().any(|f| text.contains(f))
    }

    /// 抹掉文字里的密钥。对方改写过的（如编码、截短）认不出来。
    pub fn hide(&self, text: &str) -> String {
        self.forms()
            .iter()
            .fold(text.to_string(), |t, f| t.replace(f, HIDDEN))
    }
}

/// 密钥放在请求的哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum SendAs {
    Query {
        /// 网址参数的名字，如 `appid`
        query: String,
    },
    Header {
        /// 请求头的名字，如 `Authorization`
        header: String,
        /// 写在密钥前面的文字，如 `Bearer `（注意后面的空格）
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prefix: String,
    },
}

/// 由系统决定、不能拿来放密钥的请求头。
const SYSTEM_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "te",
    "trailer",
    "expect",
    "user-agent",
    "accept-encoding",
];

impl SendAs {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Query { query } => {
                let ok = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
                if query.is_empty() || query.len() > 64 || !query.chars().all(ok) {
                    return Err(format!("网址参数的名字 {query:?} 不合格"));
                }
            }
            Self::Header { header, prefix } => {
                let name = header.to_ascii_lowercase();
                if header.len() > 64
                    || HeaderName::from_bytes(header.as_bytes()).is_err()
                    || SYSTEM_HEADERS.contains(&name.as_str())
                    || name.starts_with("proxy-")
                {
                    return Err(format!("请求头 {header:?} 不能用来放密钥"));
                }
                if prefix.len() > 32 || !prefix.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
                    return Err(format!("密钥前面的文字 {prefix:?} 不合格"));
                }
            }
        }
        Ok(())
    }
}

/// 网站写成统一的样子：`example.com`，或带端口的 `127.0.0.1:8080`；443 端口不写。
/// 也接受粘贴来的网址。
pub fn site(text: &str) -> Option<String> {
    let text = text.trim();
    let u = match text.contains("://") {
        true => url::Url::parse(text),
        false => url::Url::parse(&format!("https://{text}")),
    }
    .ok()?;
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    site_of(&u)
}

pub fn site_of(u: &url::Url) -> Option<String> {
    let host = u.host_str().filter(|h| !h.is_empty())?;
    let host = host.trim_end_matches('.');
    Some(match u.port_or_known_default()? {
        443 => host.to_string(),
        port => format!("{host}:{port}"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretSpec {
    /// 给人看的名称
    pub title: String,
    /// 只能发给这个网站，如 `api.example.com`
    pub send_to: String,
}

/// 密钥库里的一条，不含值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecretInfo {
    pub id: String,
    #[serde(flatten)]
    pub spec: SecretSpec,
    /// 哪些应用在用（含待启用的）
    pub used_by: Vec<String>,
    /// 哪些模型服务在用
    pub services: Vec<String>,
    /// 值不见了，要重新填
    pub missing: bool,
}

/// 密钥的值怎么存。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SecretPlace {
    /// 加密，主密钥在系统的钥匙串里
    Keyring,
    /// 明文，只有用户自己的账号能读
    File,
}

/// 密钥的值现在存在哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SecretStore {
    /// 没有就是还没存过，第一次存时决定
    pub place: Option<SecretPlace>,
    /// 存明文时：为什么没有用钥匙串。没有就是用户选的
    pub why: Option<String>,
    /// 上次没能从钥匙串取到主密钥的原因
    pub trouble: Option<String>,
}

/// `secrets.json` 的内容。
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    /// 新的值怎么存
    #[serde(default)]
    place: Option<SecretPlace>,
    #[serde(default)]
    why: Option<String>,
    /// 现在用的主密钥在钥匙串里的名字
    #[serde(default)]
    master: Option<String>,
    #[serde(default)]
    values: BTreeMap<String, KeptValue>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum KeptValue {
    Plain(SecretValue),
    Sealed {
        /// 用哪把主密钥
        master: String,
        /// 加密后的，十六进制
        sealed: String,
    },
}

/// 加密的值和它绑在一起：名字和网站改了、两条对调了，都解不开。
fn bound(id: &str, site: &str) -> String {
    format!("{id}\n{site}")
}

/// 取不出值的错误都这样开头，`failure.rs` 靠它认出不是应用的错。
pub(crate) const CANNOT_OPEN: &str = "密钥打不开：";

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 设置的值是不是密钥的名字的样子。粘贴来的密钥多半不是。
pub fn check_id(id: &str) -> Result<(), String> {
    match valid_id(id) {
        true => Ok(()),
        // 不带上内容：可能就是密钥
        false => Err("这项设置要填密钥库里的名字，不是密钥本身".into()),
    }
}

/// 应用用到的密钥：设置的名字 → 密钥的名字。
pub fn used<'a>(m: &'a Manifest, c: &'a Config) -> impl Iterator<Item = (&'a str, &'a str)> {
    m.settings
        .iter()
        .filter(|(_, s)| s.kind == SettingKind::Secret)
        .filter_map(|(k, _)| Some((k.as_str(), c.settings.get(k)?.as_str())))
}

fn failed(m: String) -> CommandError {
    CommandError::new(CommandErrorCode::Internal, m)
}

fn not_open(t: Trouble) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, format!("{CANNOT_OPEN}{t}"))
}

fn not_saved(t: Trouble) -> CommandError {
    let m = format!("系统的钥匙串用不了，密钥没有存：{t}");
    CommandError::new(CommandErrorCode::NotReady, m)
}

fn seal(
    master: &str,
    key: &MasterKey,
    id: &str,
    site: &str,
    v: &SecretValue,
) -> CommandResult<KeptValue> {
    let sealed = key.seal(&bound(id, site), &v.0).map_err(failed)?;
    Ok(KeptValue::Sealed {
        master: master.into(),
        sealed: crate::builtin::changes::hex(&sealed),
    })
}

impl Core {
    fn secrets_file(&self) -> PathBuf {
        self.options.data_dir.join("secrets.json")
    }

    fn read_kept(&self) -> Result<Kept, String> {
        match std::fs::read(self.secrets_file()) {
            // 出错时不带上内容
            Ok(b) => serde_json::from_slice(&b).map_err(|_| "secrets.json 的格式坏了".into()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Kept::default()),
            Err(e) => Err(format!("读不了 secrets.json：{e}")),
        }
    }

    /// 先写好新文件再换过去，中途退出不会丢掉已有的。换下来的旧文件抹成零：里面可能有明文。
    fn write_kept(&self, kept: &Kept) -> CommandResult<()> {
        let file = self.secrets_file();
        let new = file.with_extension("json.new");
        let write = || {
            match std::fs::remove_file(&new) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            out.write_all(&serde_json::to_vec(kept)?)?;
            out.sync_all()?;
            // 不跟着符号链接走，免得抹掉别的文件
            let old = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&file);
            std::fs::rename(&new, &file)?;
            std::fs::File::open(&self.options.data_dir)?.sync_all()?;
            Ok(old.ok())
        };
        let old = write().map_err(|e: std::io::Error| failed(format!("存不了密钥：{e}")))?;
        if let Some(mut old) = old {
            let _ = old
                .metadata()
                .and_then(|m| old.write_all(&vec![0; m.len() as usize]))
                .and_then(|()| old.sync_all());
        }
        Ok(())
    }

    /// 上次写到一半退出时留下的，里面可能有明文。
    pub(crate) fn clean_secrets(&self) {
        let _ = std::fs::remove_file(self.secrets_file().with_extension("json.new"));
    }

    /// 决定新的值怎么存，准备好要用的主密钥。会弹窗、会等。
    fn prepare(&self, kept: &mut Kept) -> CommandResult<Option<(String, MasterKey)>> {
        let fresh = |kept: &mut Kept| -> Result<_, Trouble> {
            let (name, key) = self.keys.create()?;
            kept.place = Some(SecretPlace::Keyring);
            kept.why = None;
            kept.master = Some(name.clone());
            Ok(Some((name, key)))
        };
        match (kept.place, kept.master.clone()) {
            (Some(SecretPlace::File), _) => Ok(None),
            (Some(SecretPlace::Keyring), Some(name)) => {
                let key = self.keys.get(&name, true).map_err(not_saved)?;
                match key {
                    Some(key) => Ok(Some((name, key))),
                    // 找不回来了：旧的留着，新的用一把新的
                    None => fresh(kept).map_err(not_saved),
                }
            }
            (Some(SecretPlace::Keyring), None) => fresh(kept).map_err(not_saved),
            (None, _) => {
                let why = match self.options.keyring_first {
                    true => match fresh(kept) {
                        Ok(k) => return Ok(k),
                        Err(t) => t.to_string(),
                    },
                    false => "数据目录不是默认的那个，没有自动用".into(),
                };
                kept.place = Some(SecretPlace::File);
                kept.why = Some(why);
                Ok(None)
            }
        }
    }

    fn save_value(&self, id: &str, site: &str, value: SecretValue) -> CommandResult<()> {
        let _one = self.secrets.lock().unwrap();
        let mut kept = self.read_kept().map_err(failed)?;
        let v = match self.prepare(&mut kept)? {
            None => KeptValue::Plain(value),
            Some((master, key)) => seal(&master, &key, id, site, &value)?,
        };
        kept.values.insert(id.into(), v);
        self.write_kept(&kept)
    }

    /// 解开一条；主密钥不在了、内容对不上时是 `None`。
    fn open_value(
        &self,
        id: &str,
        site: &str,
        v: &KeptValue,
        user: bool,
    ) -> Result<Option<SecretValue>, Trouble> {
        let (master, sealed) = match v {
            KeptValue::Plain(v) => return Ok(Some(v.clone())),
            KeptValue::Sealed { master, sealed } => (master, sealed),
        };
        let key = self.keys.get(master, user)?;
        Ok(key
            .zip(crate::builtin::changes::unhex(sealed))
            .and_then(|(k, b)| k.open(&bound(id, site), &b))
            .map(SecretValue))
    }

    pub fn secret_store(&self) -> CommandResult<SecretStore> {
        let kept = self.read_kept().map_err(failed)?;
        let sealed = |v: &KeptValue| matches!(v, KeptValue::Sealed { .. });
        Ok(SecretStore {
            place: kept.place,
            why: kept.why,
            trouble: (kept.values.values().any(sealed))
                .then(|| self.keys.trouble().map(|t| t.to_string()))
                .flatten(),
        })
    }

    /// 用户点了“解锁”：再向钥匙串要一次。
    pub fn unlock_secrets(&self) -> CommandResult<SecretStore> {
        let kept = self.read_kept().map_err(failed)?;
        let masters: BTreeSet<&String> = (kept.values.values())
            .filter_map(|v| match v {
                KeptValue::Sealed { master, .. } => Some(master),
                KeptValue::Plain(_) => None,
            })
            .collect();
        for m in masters {
            // 要不到时原因在回复里
            if self.keys.get(m, true).is_err() {
                break;
            }
        }
        self.secret_store()
    }

    /// 换一种存法，已有的也换过去。解不开的原样留着，等主密钥找回来或用户重新填。
    pub fn move_secrets(&self, to: SecretPlace) -> CommandResult<SecretStore> {
        {
            let _one = self.secrets.lock().unwrap();
            let mut kept = self.read_kept().map_err(failed)?;
            let sites = self.secret_specs()?;
            // 先全部解开：有一条要等解锁就什么也不改
            let mut open = vec![];
            for (id, v) in &kept.values {
                // 没有登记的，是删到一半留下的
                let Some(site) = sites.get(id).map(|s| &s.send_to) else {
                    continue;
                };
                if let Some(value) = self.open_value(id, site, v, true).map_err(not_open)? {
                    open.push((id.clone(), site, value));
                }
            }
            let old = kept.master.take();
            kept.place = Some(to);
            kept.why = None;
            let key = self.prepare(&mut kept)?;
            for (id, site, value) in open {
                let v = match &key {
                    None => KeptValue::Plain(value),
                    Some((master, key)) => seal(master, key, &id, site, &value)?,
                };
                kept.values.insert(id, v);
            }
            self.write_kept(&kept)?;
            let used = |name: &String| {
                kept.master.as_ref() == Some(name)
                    || (kept.values.values())
                        .any(|v| matches!(v, KeptValue::Sealed { master, .. } if master == name))
            };
            if let Some(old) = old.filter(|o| !used(o)) {
                self.keys.forget(&old);
            }
        }
        self.secret_store()
    }

    pub fn secret(&self, id: &str) -> DbResult<Option<SecretSpec>> {
        let body: Option<String> = self.store.tx(|tx| {
            tx.query_row("SELECT body FROM secrets WHERE id = ?1", [id], |r| r.get(0))
                .optional()
        })?;
        body.map(|b| json_column(&b)).transpose()
    }

    pub fn secret_specs(&self) -> DbResult<BTreeMap<String, SecretSpec>> {
        Ok(self.all_secrets()?.into_iter().collect())
    }

    fn all_secrets(&self) -> DbResult<Vec<(String, SecretSpec)>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT id, body FROM secrets ORDER BY id")?
                .query_map([], |r| {
                    let body: String = r.get(1)?;
                    Ok((r.get(0)?, json_column(&body)?))
                })?
                .collect()
        })
    }

    pub fn list_secrets(&self) -> CommandResult<Vec<SecretInfo>> {
        let values = self.read_kept().map_err(failed)?.values;
        let mut users: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for a in self.apps()? {
            let pending = a.pending.as_ref().map(|p| &p.config);
            for c in a.active.iter().chain(pending) {
                let Some((p, _)) = self.package(&a.app, c.version)? else {
                    continue;
                };
                for (_, id) in used(&p.manifest, c) {
                    let v = users.entry(id.into()).or_default();
                    if !v.contains(&a.app) {
                        v.push(a.app.clone());
                    }
                }
            }
        }
        let services = self.model_services()?;
        Ok(self
            .all_secrets()?
            .into_iter()
            .map(|(id, spec)| SecretInfo {
                services: (services.values())
                    .filter(|s| s.secret.as_ref() == Some(&id))
                    .map(|s| s.title.clone())
                    .collect(),
                used_by: users.remove(&id).unwrap_or_default(),
                missing: !values.contains_key(&id),
                id,
                spec,
            })
            .collect())
    }

    /// 新建（`id` 为空）或修改一条密钥。不写值表示保持原来的；换网站必须重新填值，
    /// 免得只改一个字段就把已有的密钥发到别处。
    pub fn set_secret(
        &self,
        id: Option<String>,
        title: String,
        send_to: &str,
        value: Option<SecretValue>,
    ) -> CommandResult<SecretInfo> {
        let title = title.trim().to_string();
        let site = site(send_to).ok_or(invalid("网站要写成 api.example.com 的样子"))?;
        if title.chars().count() > 100 || title.chars().any(is_deceptive) {
            return Err(invalid("密钥的名称太长，或含有换行等控制字符"));
        }
        if let Some(v) = &value {
            v.check().map_err(invalid)?;
        }
        let spec = SecretSpec {
            title: if title.is_empty() {
                site.clone()
            } else {
                title
            },
            send_to: site,
        };
        let id = match id {
            Some(id) => {
                let old = self.secret(&id)?.ok_or(CommandError::new(
                    CommandErrorCode::NotFound,
                    "没有这条密钥",
                ))?;
                if old.send_to != spec.send_to && value.is_none() {
                    return Err(invalid("换网站时要重新填密钥"));
                }
                id
            }
            None if value.is_none() => return Err(invalid("没有填密钥")),
            None => {
                let have = self.all_secrets()?;
                let base: String = spec
                    .send_to
                    .to_ascii_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .take(60)
                    .collect();
                let base = base.trim_matches('-');
                (1..)
                    .map(|n| match n {
                        1 => base.to_string(),
                        n => format!("{base}-{n}"),
                    })
                    .find(|id| have.iter().all(|(h, _)| h != id))
                    .expect("总有没用过的名字")
            }
        };
        if let Some(v) = value {
            self.save_value(&id, &spec.send_to, v)?;
        }
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO secrets(id, body) VALUES(?1, ?2)",
                params![id, to_value(&spec).to_string()],
            )
        })?;
        let all = self.list_secrets()?;
        all.into_iter()
            .find(|s| s.id == id)
            .ok_or(CommandError::new(CommandErrorCode::Internal, "没有存进去"))
    }

    pub fn remove_secret(&self, id: &str) -> CommandResult<()> {
        let n = self
            .store
            .tx(|tx| tx.execute("DELETE FROM secrets WHERE id = ?1", [id]))?;
        if n == 0 {
            return Err(CommandError::new(
                CommandErrorCode::NotFound,
                "没有这条密钥",
            ));
        }
        let _one = self.secrets.lock().unwrap();
        let mut kept = self.read_kept().map_err(failed)?;
        kept.values.remove(id);
        self.write_kept(&kept)
    }

    /// 登记过，但值不见了。
    pub fn secret_missing(&self, id: &str) -> bool {
        self.read_kept().is_ok_and(|k| !k.values.contains_key(id))
    }

    /// 这条密钥能不能发给这个网站；不能时是原因。
    pub fn check_secret(&self, id: &str, send_to: &str) -> DbResult<Result<(), String>> {
        check_id(id).map_or_else(
            |e| Ok(Err(e)),
            |()| {
                Ok(match self.secret(id)? {
                    None => Err(format!("密钥库里没有 {id}")),
                    Some(s) if s.send_to != send_to => Err(format!(
                        "密钥 {id} 只能发给 {}，不能发给 {send_to}",
                        s.send_to
                    )),
                    Some(_) => Ok(()),
                })
            },
        )
    }

    /// 选了但用不了的密钥，写成“设置（标题）：原因”。
    pub fn unusable_secrets(&self, m: &Manifest, c: &Config) -> DbResult<Vec<String>> {
        let mut out = vec![];
        for (key, id) in used(m, c) {
            let s = &m.settings[key];
            if let Err(e) = self.check_secret(id, s.send_to.as_deref().unwrap_or_default())? {
                out.push(format!("{key}（{}）：{e}", s.title));
            }
        }
        Ok(out)
    }

    /// 取出密钥，准备发给 `site`。只给内置 actor 用；取出的值不能放进回复、错误信息或账本。
    pub(crate) fn credential(&self, id: &str, site: &str) -> RequestResult<SecretValue> {
        self.check_secret(id, site)
            .map_err(RequestError::failed)?
            .map_err(|e| RequestError::new(ErrorCode::Denied, e))?;
        let kept = self.read_kept().map_err(RequestError::failed)?;
        let gone = |why: &str| RequestError::failed(format!("{CANNOT_OPEN}{why}，请重新填 {id}"));
        let v = kept.values.get(id).ok_or_else(|| gone("值不见了"))?;
        self.open_value(id, site, v, false)
            .map_err(|t| {
                let m = format!(
                    "{CANNOT_OPEN}{t}。到“模型”页的“密钥”那里点“解锁”，或运行 wishledger secrets unlock"
                );
                RequestError::new(ErrorCode::Unavailable, m)
            })?
            .ok_or_else(|| gone("钥匙串里没有它的主密钥，或内容对不上"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        for (text, want) in [
            ("api.example.com", Some("api.example.com")),
            (" API.example.com. ", Some("api.example.com")),
            ("https://api.example.com/v1?x=1", Some("api.example.com")),
            ("api.example.com:443", Some("api.example.com")),
            ("127.0.0.1:8080", Some("127.0.0.1:8080")),
            ("http://127.0.0.1:8080/managed/", Some("127.0.0.1:8080")),
            ("http://example.com", Some("example.com:80")),
            ("https://u:p@example.com", None),
            ("", None),
            ("a b", None),
        ] {
            assert_eq!(site(text).as_deref(), want, "{text:?}");
        }
    }

    #[test]
    fn values_are_hidden() {
        let v = SecretValue("a+b/c=12345".into());
        assert_eq!(format!("{v:?}"), HIDDEN);
        let text = "x a+b/c=12345 y a%2Bb%2Fc%3D12345 z";
        assert!(v.is_in(text));
        assert_eq!(v.hide(text), format!("x {HIDDEN} y {HIDDEN} z"));
    }

    #[test]
    fn unusual_places_are_rejected() {
        let header = |h: &str, p: &str| SendAs::Header {
            header: h.into(),
            prefix: p.into(),
        };
        let query = |q: &str| SendAs::Query { query: q.into() };
        for ok in [
            header("Authorization", "Bearer "),
            header("X-Api-Key", ""),
            query("appid"),
        ] {
            assert!(ok.validate().is_ok(), "{ok:?}");
        }
        for bad in [
            header("Host", ""),
            header("proxy-authorization", ""),
            header("a b", ""),
            header("X-Key", "a\r\nb"),
            query(""),
            query("a&b"),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }
}
