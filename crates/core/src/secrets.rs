//! 密钥库：用户存的密钥，如 API key。
//!
//! 名称和能发往的网站在账本数据库的 `secrets` 表里，值单独放在数据目录的 `secrets.json`
//! （只有自己能读）：能用系统的钥匙串时是加密的，主密钥在钥匙串里（`keyring.rs`）。
//! 应用、审批、账本和界面都只看得到名字；没有“读取密钥”的能力，只有内置 actor 在发出请求时用 `Core::credential` 取值，而且先核对网站。

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt,
    fs::File,
    io::{self, ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ureq::http::HeaderName;
use url::Url;

use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, LoadedApp, json_column},
    keyring::{MasterKey, Trouble},
    ledger::DbResult,
    linking::giving,
    manifest::{Config, ItemNow, Manifest, Scope, SettingKind, SettingSpec},
    optional::{carry, only_optional},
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
    pub(crate) fn check(&self) -> Result<(), String> {
        // 太短的会把回复里不相干的字也抹掉
        if !(8..=4096).contains(&self.0.len()) {
            return Err("密钥的长度要在 8 到 4096 个字符之间".into());
        }
        if !self.0.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("密钥里只能有英文字母、数字和符号，不能有空格或换行".into());
        }
        Ok(())
    }

    /// 值本身是一个网址：里面哪一段是密钥说不准，所以网站后面的都算。
    fn address(&self) -> Option<Url> {
        (Url::parse(&self.0).ok())
            .filter(|u| matches!(u.scheme(), "https" | "http") && u.has_host())
    }

    /// 可能出现在文字里的写法：原样，和放进网址时的写法。
    pub(crate) fn forms(&self) -> [String; 2] {
        let encoded = url::form_urlencoded::byte_serialize(self.0.as_bytes()).collect();
        [self.0.clone(), encoded]
    }

    pub fn is_in(&self, text: &str) -> bool {
        match self.address() {
            Some(u) => !pieces_in(&self.0, &u, text).is_empty(),
            None => self.forms().iter().any(|f| text.contains(f)),
        }
    }

    /// 抹掉文字里的密钥。对方改写过的（如编码、截短）认不出来。
    pub fn hide(&self, text: &str) -> String {
        if let Some(u) = self.address() {
            let (mut out, mut at) = (String::new(), 0);
            for (from, to) in pieces_in(&self.0, &u, text) {
                out += &text[at..from];
                out += HIDDEN;
                at = to;
            }
            return out + &text[at..];
        }
        self.forms()
            .iter()
            .fold(text.to_string(), |t, f| t.replace(f, HIDDEN))
    }

    /// 抹掉一个 JSON 里每段文字中的密钥。
    pub fn hide_in(&self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.hide(s),
            Value::Array(a) => a.iter_mut().for_each(|v| self.hide_in(v)),
            Value::Object(o) => o.values_mut().for_each(|v| self.hide_in(v)),
            _ => {}
        }
    }
}

/// 网址的每一段（两个 `/`、`?`、`&`、`=` 之间）从头起每这么多个字节切一块，加上末尾的一块；文字里出现一块，就把它所在的一整串都抹掉。
///
/// 切开、不交叠，而且一抹就抹一整串，是为了不能拿来猜：有的网站会把应用提交的内容原样送回来，
/// 如果知道前几个字节、猜对下一个就会被抹掉，应用可以一个一个字节地问出整个网址。
/// 这样每一块都要一次猜对。代价是网站从一段的中间截出来的、不到两块长的，可能认不出。
const PIECE: usize = 8;

/// 短的段整段一样才抹，再短的只在整个路径里认。
const SHORT_PIECE: usize = 6;

/// 网址里网站后面的部分：路径和参数。
fn after_site(u: &Url) -> &str {
    &u[url::Position::BeforePath..url::Position::AfterQuery]
}

/// 认得出一段的那几块，小写。
fn pieces_of(segment: &[u8]) -> Vec<Vec<u8>> {
    let word = segment.iter().all(u8::is_ascii_lowercase);
    let all = match segment.len() {
        n if n < SHORT_PIECE || n < PIECE && word => vec![],
        n if n <= PIECE => vec![segment],
        n => (segment.windows(PIECE).step_by(PIECE))
            .chain([&segment[n - PIECE..]])
            .collect(),
    };
    all.iter().map(|p| p.to_ascii_lowercase()).collect()
}

/// 文字里哪几段和这个网址的路径、参数有一样的，从前往后，不重叠。不分大小写。
fn pieces_in(raw: &str, u: &Url, text: &str) -> Vec<(usize, usize)> {
    let raw = raw.split_once("://").map_or(raw, |(_, r)| r);
    let raw = raw.find(['/', '?']).map_or("", |i| &raw[i..]);
    let (mut whole, mut pieces) = (BTreeSet::new(), HashSet::new());
    for s in [raw, after_site(u)] {
        let encoded: String = url::form_urlencoded::byte_serialize(s.as_bytes()).collect();
        for w in [
            percent_decode(s),
            s.into(),
            encoded.into(),
            s.replace('/', "\\/").into(),
            s.replace('&', "&amp;").into(),
            s.replace('&', "\\u0026").into(),
        ] {
            whole.insert(w.to_ascii_lowercase());
        }
        for segment in s.split(['/', '?', '&', '=']) {
            pieces.extend(pieces_of(segment.as_bytes()));
            pieces.extend(pieces_of(&percent_decode(segment)));
        }
    }
    let lower = text.to_ascii_lowercase();
    let lower = lower.as_bytes();
    // 一整串：网址的一段里常见的字
    let same_word = |b: &&u8| b.is_ascii_alphanumeric() || b"-_.~%+".contains(b);
    let mut found = vec![];
    for n in SHORT_PIECE..=PIECE {
        let hits = lower.windows(n).enumerate();
        for (i, _) in hits.filter(|(_, w)| pieces.contains(*w)) {
            let before = lower[..i].iter().rev().take_while(same_word);
            let after = lower[i + n..].iter().take_while(same_word);
            found.push((i - before.count(), i + n + after.count()));
        }
    }
    for w in whole.iter().filter(|w| w.len() > 1) {
        let hits = lower.windows(w.len()).enumerate();
        found.extend(hits.filter(|(_, x)| x == w).map(|(i, _)| (i, i + w.len())));
    }
    found.sort_unstable();
    let mut out: Vec<(usize, usize)> = vec![];
    for (from, to) in found {
        // 不从一个字的中间切开
        let (from, to) = (text.floor_char_boundary(from), text.ceil_char_boundary(to));
        match out.last_mut() {
            Some((_, end)) if *end >= from => *end = to.max(*end),
            _ => out.push((from, to)),
        }
    }
    out
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let two = (b.get(i + 1..i + 3)).and_then(|h| std::str::from_utf8(h).ok());
        match two.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(x) if b[i] == b'%' => {
                out.push(x);
                i += 3;
            }
            _ => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    out
}

/// 用户填的完整网址能不能当密钥存。原因里不带填的内容：它就是密钥。
fn check_address(v: &SecretValue, site: &str) -> Result<(), String> {
    let u = Url::parse(&v.0).ok().filter(|u| u.has_host());
    let Some(u) = u else {
        return Err("这不是完整的网址，要从 https:// 开始粘贴".into());
    };
    if u.scheme() != "https" {
        return Err("网址要以 https:// 开头".into());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("网址里不能带用户名和密码".into());
    }
    if site_of(&u).as_deref() != Some(site) {
        return Err(format!("这个网址不是 {site} 的，请看看是不是贴错了"));
    }
    if after_site(&u).len() < PIECE + 1 {
        return Err("这个网址太短了，没有复制全".into());
    }
    Ok(())
}

/// 网址是密钥的一个地址，在范围、规则、资源里的写法：`密钥的名字@网站?固定的参数#编号`。
/// 网址换了，编号就变；清单里算不出编号，就没有那一段。
pub(crate) fn address_mark(
    id: &str,
    site: &str,
    fixed: &BTreeMap<String, String>,
    number: Option<&str>,
) -> String {
    let mut out = format!("{id}@{site}");
    if !fixed.is_empty() {
        let mut s = url::form_urlencoded::Serializer::new(String::new());
        s.extend_pairs(fixed);
        out += &format!("?{}", s.finish());
    }
    if let Some(n) = number {
        out += &format!("#{n}");
    }
    out
}

fn without_number(mark: &str) -> &str {
    mark.split_once('#').map_or(mark, |(m, _)| m)
}

/// 是不是同一个设置决定的同一个地址，不管网址换过没有。
pub(crate) fn same_address(a: &str, b: &str) -> bool {
    a.contains('@') && without_number(a) == without_number(b)
}

/// 范围里的一条是哪个网站。普通的域名就是它自己。
pub fn site_in(scope: &str) -> &str {
    let s = scope.split_once('@').map_or(scope, |(_, s)| s);
    s.split(['?', '#']).next().unwrap_or(s)
}

/// 清单里固定的网址参数。
pub(crate) fn fixed_in(mark: &str) -> BTreeMap<String, String> {
    let q = without_number(mark).split_once('?').map_or("", |(_, q)| q);
    url::form_urlencoded::parse(q.as_bytes())
        .into_owned()
        .collect()
}

/// 范围里的一条，给人看的写法。普通的域名就是它自己。
pub(crate) fn site_shown(scope: &str, secrets: Option<&BTreeMap<String, SecretSpec>>) -> String {
    let Some((id, _)) = scope.split_once('@') else {
        return scope.into();
    };
    let title = secrets.and_then(|s| s.get(id)).map_or(id, |s| &s.title);
    let fixed: Vec<_> = (fixed_in(scope).iter())
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let more = match fixed.is_empty() {
        true => String::new(),
        false => format!("，发送时另加 {}", fixed.join("、")),
    };
    format!("{}（完整网址是密钥：{title}{more}）", site_in(scope))
}

/// 换一次网址就换一个；随机的，看不出网址。
fn new_number() -> CommandResult<String> {
    let mut b = [0; 8];
    getrandom::fill(&mut b).map_err(|e| failed(format!("取不到随机数：{e}")))?;
    Ok(crate::builtin::changes::hex(&b))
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
    /// 整个网址都是密钥，如 Discord、Slack 的 webhook。只用于 `net.send`，请求里不写 `url`
    Address {
        /// 发送时另加的固定网址参数，如 `{"wait": "true"}`，没有就写 `{}`；会给用户看，不能放密钥
        url: BTreeMap<String, String>,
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

fn check_query_name(name: &str) -> Result<(), String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    match name.is_empty() || name.len() > 64 || !name.chars().all(ok) {
        true => Err(format!("网址参数的名字 {name:?} 不合格")),
        false => Ok(()),
    }
}

impl SendAs {
    pub fn is_address(&self) -> bool {
        matches!(self, Self::Address { .. })
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Query { query } => check_query_name(query)?,
            Self::Address { url } => {
                if url.len() > 5 {
                    return Err("固定的网址参数最多 5 个".into());
                }
                for (name, value) in url {
                    check_query_name(name)?;
                    if value.len() > 100 || !value.bytes().all(|b| b.is_ascii_graphic()) {
                        return Err(format!("网址参数 {name} 的值不合格"));
                    }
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
    /// 有就是整个网址都是密钥。随机的编号，换了网址就变：以前同意的只对那时的网址算
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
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
    /// 是哪个邮箱的授权码；只能在邮箱那里改、那里删
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<String>,
    /// 值不见了，要重新填
    pub missing: bool,
    /// 刚存完时要告诉用户的话：用不了钥匙串，存成了明文
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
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
    /// 有加密的，但现在取不到主密钥的原因；还在等用户解锁也算
    pub trouble: Option<String>,
    /// 打不开的那几条：钥匙串里没有它的主密钥，或内容对不上。用过一次才知道
    pub lost: Vec<String>,
    /// 改成存明文后，还加密着的那几条（不含 `lost`）
    pub sealed: Vec<String>,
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
    /// 主密钥在钥匙串里的名字。换成明文后也留着，换回来时接着用。
    /// 从不删它：别处（复制的数据目录、备份）可能还在用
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

/// 这一台自己的私钥（linking/own.rs）放在这一格。`valid_id` 不许有 `@`，也不登记在单子上：
/// 哪条密钥都不会叫这个名字，`credential` 取不到它。
const OWN: &str = "@device";

/// 取 [`OWN`] 的结果。
pub(crate) enum OwnValue {
    Some(SecretValue),
    /// 还没有存过
    None,
    /// 钥匙串里没有它的主密钥了，或内容对不上
    Lost,
}

/// 每个值绑在哪个网站上；不该在的没有。
fn site_for<'a>(id: &str, specs: &'a BTreeMap<String, SecretSpec>) -> Option<&'a str> {
    match id {
        OWN => Some(""),
        id => specs.get(id).map(|s| s.send_to.as_str()),
    }
}

/// 加密的值和它绑在一起：名字和网站改了、两条对调了，都解不开。
fn bound(id: &str, site: &str) -> String {
    format!("{id}\n{site}")
}

/// 取不出值的错误都这样开头，`failure.rs` 靠它认出不是应用的错。
pub(crate) const CANNOT_OPEN: &str = "密钥打不开：";

/// 刚在卡上填、还没有存的一条，只在内存里。
#[derive(Clone)]
pub(crate) struct DraftSecret {
    pub spec: SecretSpec,
    pub value: SecretValue,
}

/// 别的设备给的一条。
pub(crate) struct GivenValue<'a> {
    pub title: &'a str,
    pub site: &'a str,
    /// 换掉这一条的值；没有就是新的一条
    pub replace: Option<&'a str>,
    pub value: &'a SecretValue,
}

fn plainly(why: &str) -> String {
    format!("密钥存成了明文，只有你的账号能读。没有用系统的钥匙串：{why}")
}

fn register(tx: &Transaction, id: &str, spec: &SecretSpec) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO secrets(id, body) VALUES(?1, ?2)",
        params![id, to_value(spec).to_string()],
    )
    .map(|_| ())
}

/// 新的一条能不能叫这个名字。
pub(crate) fn check_title(title: &str, send_to: &str) -> CommandResult<()> {
    new_spec(title, send_to).map(|_| ())
}

/// 一条新密钥的登记：核对名称和网站。
fn new_spec(title: &str, send_to: &str) -> CommandResult<SecretSpec> {
    let title = title.trim().to_string();
    let site = site(send_to).ok_or(invalid("网站要写成 api.example.com 的样子"))?;
    if title.chars().count() > 100 || title.chars().any(is_deceptive) {
        return Err(invalid("密钥的名称太长，或含有换行等控制字符"));
    }
    if title.contains("://") {
        return Err(invalid("名称里不要写网址，网址填在密钥那一栏"));
    }
    let title = if title.is_empty() {
        site.clone()
    } else {
        title
    };
    Ok(SecretSpec {
        title,
        send_to: site,
        address: None,
    })
}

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
    let m = format!("{CANNOT_OPEN}{t}");
    CommandError::new(CommandErrorCode::KeyringUnavailable, m)
}

fn not_saved(t: Trouble) -> CommandError {
    let m = format!("系统的钥匙串用不了，没有改动：{t}");
    CommandError::new(CommandErrorCode::KeyringUnavailable, m)
}

/// 不跟着符号链接走，免得抹掉别的文件。
fn existing(path: &Path) -> io::Result<File> {
    File::options()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// 抹成零：里面可能有明文。
fn blank(mut f: File) -> io::Result<()> {
    f.write_all(&vec![0; f.metadata()?.len() as usize])?;
    f.sync_all()
}

fn wipe(path: &Path) -> io::Result<()> {
    let _ = existing(path).and_then(blank);
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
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

fn unseal(key: &MasterKey, id: &str, site: &str, sealed: &str) -> Option<SecretValue> {
    let b = crate::builtin::changes::unhex(sealed)?;
    key.open(&bound(id, site), &b).map(SecretValue)
}

fn all_in(tx: &Transaction) -> DbResult<Vec<(String, SecretSpec)>> {
    tx.prepare_cached("SELECT id, body FROM secrets ORDER BY id")?
        .query_map([], |r| {
            let body: String = r.get(1)?;
            Ok((r.get(0)?, json_column(&body)?))
        })?
        .collect()
}

impl Core {
    fn secrets_file_path(&self) -> PathBuf {
        self.options.data_dir.join("secrets.json")
    }

    fn read_kept(&self) -> Result<Kept, String> {
        let _io = self.secrets_file.lock().unwrap();
        match std::fs::read(self.secrets_file_path()) {
            // 出错时不带上内容
            Ok(b) => serde_json::from_slice(&b).map_err(|_| "secrets.json 的格式坏了".into()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Kept::default()),
            Err(e) => Err(format!("读不了 secrets.json：{e}")),
        }
    }

    /// 密钥文件里提到的主密钥的名字：钥匙串里应该有它们。不去问钥匙串。
    pub(crate) fn master_keys(&self) -> BTreeSet<String> {
        let kept = self.read_kept().unwrap_or_default();
        let used = kept.values.into_values().filter_map(|v| match v {
            KeptValue::Sealed { master, .. } => Some(master),
            KeptValue::Plain(_) => None,
        });
        used.chain(kept.master).collect()
    }

    /// 先写好新文件再换过去，中途退出不会丢掉已有的。换下来的旧文件、没写成的新文件都抹掉。
    fn write_kept(&self, kept: &Kept) -> CommandResult<()> {
        let _io = self.secrets_file.lock().unwrap();
        let file = self.secrets_file_path();
        let new = file.with_extension("json.new");
        let write = || {
            wipe(&new)?;
            let mut out = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            out.write_all(&serde_json::to_vec(kept)?)?;
            out.sync_all()?;
            let old = existing(&file);
            std::fs::rename(&new, &file)?;
            File::open(&self.options.data_dir)?.sync_all()?;
            Ok(old.ok())
        };
        match write() {
            Ok(old) => {
                let _ = old.map(blank);
                Ok(())
            }
            Err(e) => {
                let e: io::Error = e;
                let _ = wipe(&new);
                Err(failed(format!("存不了密钥：{e}")))
            }
        }
    }

    /// 启动时清掉没做完的改动留下的：写到一半的文件，和存了值却没登记的。都可能是明文。
    pub(crate) fn clean_secrets(&self) {
        let _one = self.secrets.lock().unwrap();
        let _ = wipe(&self.secrets_file_path().with_extension("json.new"));
        let (Ok(mut kept), Ok(specs)) = (self.read_kept(), self.secret_specs()) else {
            return;
        };
        let n = kept.values.len();
        kept.values.retain(|id, _| site_for(id, &specs).is_some());
        if kept.values.len() < n {
            let _ = self.write_kept(&kept);
        }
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
                        Err(Trouble::Missing(m) | Trouble::NoDesktop(m)) => m,
                        // 有钥匙串，只是这次没成：不能不问用户就存明文
                        Err(t) => return Err(not_saved(t)),
                    },
                    false => "数据目录不是默认的那个，没有自动用".into(),
                };
                kept.place = Some(SecretPlace::File);
                kept.why = Some(why);
                Ok(None)
            }
        }
    }

    /// 要拿着 `secrets` 的锁。返回要告诉用户的话。
    fn save_value(
        &self,
        id: &str,
        site: &str,
        value: SecretValue,
    ) -> CommandResult<Option<String>> {
        let mut kept = self.read_kept().map_err(failed)?;
        let v = match self.prepare(&mut kept)? {
            None => KeptValue::Plain(value),
            Some((master, key)) => seal(&master, &key, id, site, &value)?,
        };
        kept.values.insert(id.into(), v);
        self.write_kept(&kept)?;
        Ok(kept.why.as_deref().map(plainly))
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
        Ok(key.and_then(|k| unseal(&k, id, site, sealed)))
    }

    /// 存这一台自己的私钥。只给 linking/own.rs 用。
    pub(crate) fn save_own_value(&self, v: SecretValue) -> CommandResult<()> {
        let _one = self.secrets.lock().unwrap();
        self.save_value(OWN, "", v).map(|_| ())
    }

    /// 取这一台自己的私钥。只给 linking/own.rs 用。
    pub(crate) fn own_value(&self, user: bool) -> CommandResult<OwnValue> {
        let kept = self.read_kept().map_err(failed)?;
        let Some(v) = kept.values.get(OWN) else {
            return Ok(OwnValue::None);
        };
        let v = self.open_value(OWN, "", v, user).map_err(not_open)?;
        Ok(v.map_or(OwnValue::Lost, OwnValue::Some))
    }

    /// 只看已经知道的，不去问钥匙串。
    pub fn secret_store(&self) -> CommandResult<SecretStore> {
        let kept = self.read_kept().map_err(failed)?;
        let specs = self.secret_specs()?;
        let (mut waiting, mut lost, mut sealed) = (false, vec![], vec![]);
        for (id, v) in &kept.values {
            let (KeptValue::Sealed { master, sealed: s }, Some(site)) = (v, site_for(id, &specs))
            else {
                continue;
            };
            let key = self.keys.peek(master);
            // 已经取到的就能用，别的弹窗还没有答复也不要紧
            waiting |= !matches!(key, Some(Some(_)));
            // 这一台自己的私钥不列在单子上
            if id == OWN {
                continue;
            }
            match key {
                Some(k) if k.as_ref().and_then(|k| unseal(k, id, site, s)).is_none() => {
                    lost.push(id.clone());
                }
                _ if kept.place == Some(SecretPlace::File) => sealed.push(id.clone()),
                _ => {}
            }
        }
        Ok(SecretStore {
            place: kept.place,
            why: kept.why,
            trouble: waiting
                .then(|| self.keys.trouble().map(|t| t.to_string()))
                .flatten(),
            lost,
            sealed,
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

    /// 换一种存法，已有的也换过去。主密钥不在了的原样留着，等找回来或用户重新填；
    /// `leave_locked` 时，还没取到主密钥的也留着，不去问钥匙串。
    pub fn move_secrets(&self, to: SecretPlace, leave_locked: bool) -> CommandResult<SecretStore> {
        let one = self.secrets.lock().unwrap();
        self.move_kept(to, leave_locked).map_err(|e| match e.code {
            // 就是要用钥匙串，不用提议改成明文
            CommandErrorCode::KeyringUnavailable if to == SecretPlace::Keyring => {
                CommandError::new(CommandErrorCode::NotReady, e.message)
            }
            _ => e,
        })?;
        drop(one);
        self.secret_store()
    }

    fn move_kept(&self, to: SecretPlace, leave_locked: bool) -> CommandResult<()> {
        let mut kept = self.read_kept().map_err(failed)?;
        let specs = self.secret_specs()?;
        // 没有登记的是没做完的改动留下的，可能是明文
        kept.values.retain(|id, _| site_for(id, &specs).is_some());
        // 先全部解开：有一条要等解锁就什么也不改
        let mut open = vec![];
        for (id, v) in &kept.values {
            let site = site_for(id, &specs).expect("刚去掉了没有的");
            if let KeptValue::Sealed { master, .. } = v
                && leave_locked
                && self.keys.peek(master).flatten().is_none()
            {
                continue;
            }
            if let Some(value) = self.open_value(id, site, v, true).map_err(not_open)? {
                open.push((id.clone(), site, value));
            }
        }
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
        self.write_kept(&kept)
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
        self.store.tx(all_in)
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
        let mut mails = self.mail_codes()?;
        Ok(self
            .all_secrets()?
            .into_iter()
            .map(|(id, spec)| SecretInfo {
                mail: mails.remove(&id),
                services: (services.values())
                    .filter(|s| s.secret.as_ref() == Some(&id))
                    .map(|s| s.title.clone())
                    .collect(),
                used_by: users.remove(&id).unwrap_or_default(),
                missing: !values.contains_key(&id),
                notice: None,
                id,
                spec,
            })
            .collect())
    }

    /// 新建（`id` 为空）或修改一条密钥。不写值表示保持原来的。
    /// 已有的不能换网站：只发给登记的那个，中途退出也不会让新值配上旧网站。
    /// `address`：值是完整的网址；只在新建时看，已有的不能换成另一种。
    pub fn set_secret(
        &self,
        id: Option<String>,
        title: String,
        send_to: &str,
        value: Option<SecretValue>,
        address: bool,
    ) -> CommandResult<SecretInfo> {
        let mut spec = new_spec(&title, send_to)?;
        // 从起名字到登记完，中间不能有别的改动
        let _one = self.secrets.lock().unwrap();
        let is_new = id.is_none();
        let id = match id {
            Some(id) => {
                let old = self.secret(&id)?.ok_or(CommandError::new(
                    CommandErrorCode::NotFound,
                    "没有这条密钥",
                ))?;
                if old.send_to != spec.send_to {
                    return Err(invalid(format!(
                        "这条密钥只能发给 {}，不能换网站；请新建一条",
                        old.send_to
                    )));
                }
                spec.address = old.address;
                id
            }
            None if value.is_none() => return Err(invalid("没有填密钥")),
            None => self.free_id(&spec.send_to, &[])?,
        };
        if let Some(v) = &value {
            v.check().map_err(invalid)?;
            // 新建的看用户选的，已有的照原来的
            if spec.address.is_some() || is_new && address {
                check_address(v, &spec.send_to).map_err(invalid)?;
                spec.address = Some(new_number()?);
            }
        }
        // 先换编号再换网址：中途退出、存不进去，以前同意的也已经不算了，不会发到新网址去
        if spec.address.is_some() && !is_new {
            self.store.tx(|tx| register(tx, &id, &spec))?;
        }
        let new_value = value.is_some();
        let notice = match value {
            Some(v) => self.save_value(&id, &spec.send_to, v)?,
            None => None,
        };
        self.store.tx(|tx| {
            if new_value {
                giving::changed(tx, &id)?;
            }
            register(tx, &id, &spec)
        })?;
        let all = self.list_secrets()?;
        all.into_iter()
            .find(|s| s.id == id)
            .map(|s| SecretInfo { notice, ..s })
            .ok_or(CommandError::new(CommandErrorCode::Internal, "没有存进去"))
    }

    /// 还没有用过的名字。
    fn free_id(&self, site: &str, taken: &[&String]) -> CommandResult<String> {
        let have = self.all_secrets()?;
        let base: String = site
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(60)
            .collect();
        let base = base.trim_matches('-');
        Ok((1..)
            .map(|n| match n {
                1 => base.to_string(),
                n => format!("{base}-{n}"),
            })
            .find(|id| have.iter().all(|(h, _)| h != id) && !taken.contains(&id))
            .expect("总有没用过的名字"))
    }

    /// 在卡上填的一条新密钥：核对好、起好名字，还没有存。
    pub(crate) fn draft_secret(
        &self,
        s: &SettingSpec,
        value: SecretValue,
        taken: &[&String],
    ) -> CommandResult<(String, DraftSecret)> {
        let mut spec = new_spec(&s.title, s.send_to.as_deref().unwrap_or_default())?;
        value.check().map_err(invalid)?;
        if s.send_as.as_ref().is_some_and(SendAs::is_address) {
            check_address(&value, &spec.send_to).map_err(invalid)?;
            spec.address = Some(new_number()?);
        }
        let id = self.free_id(&spec.send_to, taken)?;
        Ok((id, DraftSecret { spec, value }))
    }

    /// 存几条的值，`then` 在同一个事务里登记它们。`then` 说不行（那时不能已经改了什么）、出错，
    /// 值就都恢复成原来的。要拿着 `secrets` 的锁。返回做成了没有，和要告诉用户的话。
    fn save_values(
        &self,
        values: &[(&str, &str, &SecretValue)],
        then: impl FnOnce(&Transaction) -> DbResult<bool>,
    ) -> CommandResult<(bool, Option<String>)> {
        if values.is_empty() {
            return Ok((self.store.tx(then)?, None));
        }
        let mut kept = self.read_kept().map_err(failed)?;
        let key = self.prepare(&mut kept)?;
        let mut old = vec![];
        for (id, site, value) in values {
            let v = match &key {
                None => KeptValue::Plain((*value).clone()),
                Some((master, key)) => seal(master, key, id, site, value)?,
            };
            old.push((*id, kept.values.insert((*id).into(), v)));
        }
        self.write_kept(&kept)?;
        let done = self.store.tx(then);
        if !matches!(done, Ok(true)) {
            for (id, was) in old {
                match was {
                    Some(v) => kept.values.insert(id.into(), v),
                    None => kept.values.remove(id),
                };
            }
            self.write_kept(&kept)?;
        }
        Ok((done?, kept.why.as_deref().map(plainly)))
    }

    /// 存卡上填的新密钥，`then` 在登记它们的同一个事务里；`then` 说不行，就都不留下。
    /// 返回做成了没有，和要告诉用户的话。
    pub(crate) fn save_drafts(
        &self,
        drafts: &BTreeMap<String, DraftSecret>,
        then: impl FnOnce(&Transaction) -> DbResult<bool>,
    ) -> CommandResult<(bool, Option<String>)> {
        let _one = self.secrets.lock().unwrap();
        // 起好的名字，等的时候可能被别处用了
        for id in drafts.keys() {
            if self.secret(id)?.is_some() {
                return Ok((false, None));
            }
        }
        let values: Vec<_> = (drafts.iter())
            .map(|(id, d)| (id.as_str(), d.spec.send_to.as_str(), &d.value))
            .collect();
        self.save_values(&values, |tx| {
            if !then(tx)? {
                return Ok(false);
            }
            for (id, d) in drafts {
                register(tx, id, &d.spec)?;
            }
            Ok(true)
        })
    }

    /// 存别的设备给的几条（linking/giving.rs）。`then` 在登记它们的同一个事务里，拿到各条的名字；
    /// 它说不行时不能已经改了什么。有一样不成就都不留下，换掉的恢复原来的值。返回要告诉用户的话。
    pub(crate) fn save_given(
        &self,
        all: &[GivenValue],
        then: impl FnOnce(&Transaction, &[String]) -> DbResult<CommandResult<()>>,
    ) -> CommandResult<Option<String>> {
        let _one = self.secrets.lock().unwrap();
        let (mut ids, mut specs) = (vec![], vec![]);
        for g in all {
            g.value.check().map_err(invalid)?;
            let spec = new_spec(g.title, g.site)?;
            if let Some(id) = g.replace {
                self.not_mail_code(id, "改")?;
                self.check_secret(id, &spec.send_to, false)?
                    .map_err(invalid)?;
                ids.push(id.to_string());
            } else {
                let id = self.free_id(&spec.send_to, &ids.iter().collect::<Vec<_>>())?;
                ids.push(id);
            }
            specs.push(spec);
        }
        let values: Vec<_> = (all.iter().zip(&ids).zip(&specs))
            .map(|((g, id), s)| (id.as_str(), s.send_to.as_str(), g.value))
            .collect();
        let mut why = Ok(());
        let (_, notice) = self.save_values(&values, |tx| {
            why = then(tx, &ids)?;
            if why.is_err() {
                return Ok(false);
            }
            for ((g, id), spec) in all.iter().zip(&ids).zip(&specs) {
                match g.replace {
                    Some(id) => giving::changed(tx, id)?,
                    None => register(tx, id, spec)?,
                }
            }
            Ok(true)
        })?;
        why.map(|()| notice)
    }

    /// 现在存不存得进新的密钥，不行就说为什么；会弹窗、会等。返回要告诉用户的话。
    /// 让别的设备把值交过来以前先看。
    pub(crate) fn ready_to_save(&self) -> CommandResult<Option<String>> {
        let _one = self.secrets.lock().unwrap();
        let mut kept = self.read_kept().map_err(failed)?;
        self.prepare(&mut kept)?;
        self.write_kept(&kept)?;
        Ok(kept.why.as_deref().map(plainly))
    }

    /// 一条的值换过没有，比这个就知道，不用打开它；换一种存法也算换过。只在内存里比，不写到别处。
    pub(crate) fn value_mark(&self, id: &str) -> CommandResult<Option<String>> {
        let kept = self.read_kept().map_err(failed)?;
        let Some(v) = kept.values.get(id) else {
            return Ok(None);
        };
        let mut b = serde_json::to_vec(v).map_err(|_| failed("看不了密钥".into()))?;
        let mark = crate::builtin::changes::sha256(&b);
        b.fill(0);
        Ok(Some(mark))
    }

    /// 先删值再删登记：中途失败时还看得到它，可以再删一次。
    pub fn remove_secret(&self, id: &str) -> CommandResult<()> {
        let _one = self.secrets.lock().unwrap();
        if self.secret(id)?.is_none() {
            return Err(CommandError::new(
                CommandErrorCode::NotFound,
                "没有这条密钥",
            ));
        }
        let mut kept = self.read_kept().map_err(failed)?;
        kept.values.remove(id);
        self.write_kept(&kept)?;
        self.store.tx(|tx| {
            giving::changed(tx, id)?;
            tx.execute("DELETE FROM secrets WHERE id = ?1", [id])
        })?;
        Ok(())
    }

    /// 登记过，但值不见了。
    pub fn secret_missing(&self, id: &str) -> bool {
        self.read_kept().is_ok_and(|k| !k.values.contains_key(id))
    }

    /// 这条密钥能不能发给这个网站；不能时是原因。`address`：要的是不是完整的网址。
    pub fn check_secret(
        &self,
        id: &str,
        send_to: &str,
        address: bool,
    ) -> DbResult<Result<(), String>> {
        check_id(id).map_or_else(
            |e| Ok(Err(e)),
            |()| {
                Ok(match self.secret(id)? {
                    None => Err(format!("密钥库里没有 {id}")),
                    Some(s) if s.send_to != send_to => Err(format!(
                        "密钥 {id} 只能发给 {}，不能发给 {send_to}",
                        s.send_to
                    )),
                    Some(s) if s.address.is_some() != address => Err(match address {
                        true => format!("密钥 {id} 不是完整的网址，请另外新建一条"),
                        false => format!("密钥 {id} 是完整的网址，不能当别的密钥用"),
                    }),
                    Some(_) => Ok(()),
                })
            },
        )
    }

    /// 设置里选的密钥，合不合这项设置。
    pub(crate) fn check_setting_secret(
        &self,
        id: &str,
        s: &SettingSpec,
    ) -> DbResult<Result<(), String>> {
        let address = s.send_as.as_ref().is_some_and(SendAs::is_address);
        self.check_secret(id, s.send_to.as_deref().unwrap_or_default(), address)
    }

    /// 清单里的每一条权限，和它现在的范围；网址是密钥的带上现在的编号。
    pub(crate) fn items_of(&self, a: &LoadedApp) -> DbResult<Vec<ItemNow>> {
        let mut items = a.manifest.items(&a.config.settings);
        let secret = |i: &ItemNow| matches!(&i.scope, Some(Scope::Domains(d)) if d.iter().any(|d| d.contains('@')));
        if items.iter().any(secret) {
            number(&mut items, &self.secret_specs()?);
        }
        Ok(items)
    }

    /// 启用一个版本时，`before` 是换下来的那一版：见 `optional::carry`。
    pub(crate) fn carry_optional(
        &self,
        tx: &Transaction,
        a: &LoadedApp,
        mut before: Vec<ItemNow>,
    ) -> DbResult<()> {
        let mut now = a.manifest.items(&a.config.settings);
        let specs = all_in(tx)?.into_iter().collect();
        number(&mut before, &specs);
        number(&mut now, &specs);
        carry(tx, a.id(), &before, &now, self.now())
    }

    /// 批准时的写法 `mark` 现在还是不是它：普通的网站总是，网址是密钥的要没有换过。
    pub(crate) fn still_there(&self, mark: &str) -> DbResult<bool> {
        let Some((id, _)) = mark.split_once('@') else {
            return Ok(true);
        };
        let now = self.secret(id)?.and_then(|s| s.address);
        Ok(now.as_deref() == mark.split_once('#').map(|(_, n)| n))
    }

    /// 应用要用的是网址本身是密钥的设置时：现在的写法，带编号。
    pub(crate) fn address_of(&self, a: &LoadedApp, id: Option<&str>) -> DbResult<Option<String>> {
        let found = id.and_then(|id| {
            a.manifest
                .settings
                .iter()
                .find_map(|(k, s)| match (&s.send_to, &s.send_as) {
                    (Some(site), Some(SendAs::Address { url }))
                        if a.config.settings.get(k).is_some_and(|v| v == id) =>
                    {
                        Some((id, site, url))
                    }
                    _ => None,
                })
        });
        let Some((id, site, url)) = found else {
            return Ok(None);
        };
        let number = self.secret(id)?.and_then(|s| s.address);
        Ok(Some(address_mark(id, site, url, number.as_deref())))
    }

    /// 取出网址，准备往那里发；`mark` 是批准时的写法。网址后来换过的不给。
    pub(crate) fn address(&self, id: &str, site: &str, mark: &str) -> RequestResult<SecretValue> {
        let v = self.credential_of(id, site, true)?;
        // 换网址时先换编号，所以取到值以后再看编号：对得上，值就是那时的
        let now = self.secret(id).map_err(RequestError::failed)?;
        let now = now.and_then(|s| s.address);
        match mark.split_once('#').map(|(_, n)| n) {
            Some(n) if now.as_deref() == Some(n) => Ok(v),
            _ => Err(RequestError::new(
                ErrorCode::Denied,
                "网址刚刚换过，以前同意的不算了，没有提交",
            )),
        }
    }

    /// 选了但用不了的密钥，写成“设置（标题）：原因”。
    pub fn unusable_secrets(&self, m: &Manifest, c: &Config) -> DbResult<Vec<String>> {
        let mut out = vec![];
        let later = only_optional(m, &c.settings);
        for (key, id) in used(m, c).filter(|(k, _)| !later.contains(*k)) {
            let s = &m.settings[key];
            if let Err(e) = self.check_setting_secret(id, s)? {
                out.push(format!("{key}（{}）：{e}", s.title));
            }
        }
        Ok(out)
    }

    /// 取出密钥，准备发给 `site`。只给内置 actor 用；取出的值不能放进回复、错误信息或账本。
    pub(crate) fn credential(&self, id: &str, site: &str) -> RequestResult<SecretValue> {
        self.credential_of(id, site, false)
    }

    fn credential_of(&self, id: &str, site: &str, address: bool) -> RequestResult<SecretValue> {
        self.check_secret(id, site, address)
            .map_err(RequestError::failed)?
            .map_err(|e| RequestError::new(ErrorCode::Denied, e))?;
        let kept = self.read_kept().map_err(RequestError::failed)?;
        let gone = |why: &str| RequestError::failed(format!("{CANNOT_OPEN}{why}，请重新填 {id}"));
        let v = kept.values.get(id).ok_or_else(|| gone("值不见了"))?;
        self.open_value(id, site, v, false)
            .map_err(|t| {
                let m = format!(
                    "{CANNOT_OPEN}{t}。到“我的 → 密钥”点“解锁”，或运行 wishledger secrets unlock"
                );
                RequestError::new(ErrorCode::Unavailable, m)
            })?
            .ok_or_else(|| gone("钥匙串里没有它的主密钥，或内容对不上"))
    }
}

/// 给网址是密钥的那几条加上现在的编号。
pub(crate) fn number(items: &mut [ItemNow], secrets: &BTreeMap<String, SecretSpec>) {
    let domains = items.iter_mut().filter_map(|i| match &mut i.scope {
        Some(Scope::Domains(d)) => Some(d),
        _ => None,
    });
    for d in domains.flatten() {
        let now = d.split_once('@').and_then(|(id, _)| secrets.get(id));
        if let Some(n) = now.and_then(|s| s.address.as_ref()) {
            *d = format!("{}#{n}", without_number(d));
        }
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

    /// 网址是密钥：换了写法、截短了的也抹掉，网站留着。
    #[test]
    fn addresses_are_hidden_in_pieces() {
        let v = SecretValue(
            "https://Hooks.example.com/api/hooks/9081726354/Zq7-tok_EN%2Bx9Kfw?k=aa&z=Pq81mmNo4"
                .into(),
        );
        for shown in [
            v.0.as_str(),
            "hooks.example.com/api/hooks/9081726354/Zq7-tok_EN%2Bx9Kfw?k=aa&z=Pq81mmNo4",
            "/API/HOOKS/9081726354/ZQ7-TOK_EN%2BX9KFW",
            "Zq7-tok_EN+x9Kfw",
            "%2Fapi%2Fhooks%2F9081726354%2FZq7-tok_EN",
            r"\/api\/hooks\/9081726354\/Zq7-tok_EN%2Bx9Kfw",
            "?k=aa&amp;z=Pq81mmNo4",
            "9081726354",
            "只剩一段：q7-tok_EN%2Bx9Kfw?k",
            "截短了：/hooks/9081726354/Zq7-tok_",
        ] {
            let hidden = v.hide(shown);
            for piece in ["908172", "Zq7-", "tok_", "x9Kf", "Pq81", "ZQ7-", "mmNo"] {
                assert!(!hidden.contains(piece), "{shown} → {hidden}");
            }
            assert!(v.is_in(shown) && hidden.contains(HIDDEN), "{hidden}");
        }
        let plain = "你好 https://hooks.example.com/ 没有别的 ok";
        assert_eq!(v.hide(plain), plain);
        assert_eq!(v.hide("前9081726354后"), format!("前{HIDDEN}后"));
        let short = SecretValue("https://a.example.com/h/Ab1x".into());
        assert_eq!(short.hide("在 /h/ab1x 里"), format!("在 {HIDDEN} 里"));
    }

    /// 网站把提交的内容原样送回来时，应用不能靠“猜对了就被抹掉”一个字节一个字节地问出网址。
    #[test]
    fn guessing_bit_by_bit_says_nothing() {
        const TOKEN: &str = "Zq7tokENx9KfwQm2Lr8Ts";
        let v = SecretValue(format!(
            "https://a.example.com/api/webhooks/9081726354/{TOKEN}"
        ));
        // 已经知道前几个，再猜一个：不是正好猜满一块的，猜对和猜错看起来一样
        for known in 0..TOKEN.len() - 1 {
            if (known + 1) % PIECE == 0 {
                continue;
            }
            for before in ["", "/", "/api/webhooks/9081726354/"] {
                for skip in 0..=known {
                    let shape = |last: &str| {
                        let guess = format!("{before}{}{last}", &TOKEN[skip..known]);
                        v.hide(&guess)
                            .replace(&guess, "没有抹")
                            .replace(&format!("{}{last}", &TOKEN[skip..known]), "没有抹")
                    };
                    assert_eq!(shape(&TOKEN[known..=known]), shape("~"), "{known} {skip}");
                }
            }
        }
    }

    #[test]
    fn marks_do_not_mix_up() {
        let wait = BTreeMap::from([("wait".to_string(), "a@b#c".to_string())]);
        let m = address_mark("my-hook", "a.example.com", &wait, Some("12ab"));
        assert_eq!(
            (site_in(&m), site_in("a.example.com")),
            ("a.example.com", "a.example.com")
        );
        assert!(same_address(
            &m,
            &address_mark("my-hook", "a.example.com", &wait, None)
        ));
        assert!(!same_address(
            &m,
            &address_mark("my-hook", "a.example.com", &BTreeMap::new(), None)
        ));
        assert!(!same_address("a.example.com", "a.example.com"));
        assert_eq!(
            site_shown(&m, None),
            "a.example.com（完整网址是密钥：my-hook，发送时另加 wait=a@b#c）"
        );
    }

    #[test]
    fn wrong_addresses_are_not_echoed() {
        let check = |v: &str| check_address(&SecretValue(v.into()), "a.example.com");
        assert!(check("https://a.example.com/hooks/abc").is_ok());
        for bad in [
            "hooks-abcdef",
            "a.example.com/hooks/abc",
            "http://a.example.com/hooks/abc",
            "https://b.example.com/hooks/abc",
            "https://u:p@a.example.com/hooks/abc",
            "https://a.example.com:8443/hooks/abc",
            "https://a.example.com/x",
            "mailto:hooks-abc",
        ] {
            let e = check(bad).unwrap_err();
            assert!(!e.contains("hooks") && !e.contains("b.example"), "{e}");
        }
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
