//! 把几条密钥、连同要用它们的模型服务和配置，给自己的另一台设备一份（docs/design/devices.md 的“把密钥给自己的另一台”）。
//!
//! 给出去的收不回来，所以：
//! - 只由有密钥的那台上的用户主动给，没有来要的办法。收的那台上的用户也要同意，同意只对看到的这一份。
//! - 只在当面配对过的自己的设备之间（[`may_share`]），每一步两边各自现查。
//! - 值只在对方同意了这一份以后才取（[`Core::take_out`]），只在 [`VALUES`] 那一问里出现，只发一次。
//!   没听到答复就当作可能已经给到，连上后只问一句存好了没有。
//! - 发值以前先记下“可能给过”（[`hand_over`]），崩溃、断电也不会漏记。
//!
//! 给的一台：[`Core::give_secrets`] → [`Core::hear_agree`]（核对同意）→ [`Core::send_values`]。
//! 收的一台：[`Core::hear_offer`] → [`Core::take_secrets`] → [`Core::hear_values`]（核对，存下）。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use rusqlite::{Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{hello, introduce::was_introduced, not_ready, words::has_helped};
use crate::{
    builtin::changes::{hex, sha256},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    devices::{Device, DeviceKey, devices_in, tidy},
    ledger::{DbResult, NewRecord, RecordType, append},
    link::{
        ask::{Answer, Unanswered},
        links::Line,
    },
    models::{
        ModelConfig, ModelParams, ModelService, Price, add_config, add_service, check_given_config,
        check_given_service, configs_in, services_in, use_by_default,
    },
    news::SYSTEM,
    secrets::{GivenValue, SecretStore, SecretValue, check_title, site},
};

/// 要给什么，不含值。
pub(super) const OFFER: &str = "/give/offer";
/// 收的一台上的用户同意了哪几项。
pub(super) const AGREE: &str = "/give/agree";
/// 那几项的值。
pub(super) const VALUES: &str = "/give/values";
/// 没听到答复的那一份，存好了没有。
pub(super) const STATE: &str = "/give/state";

pub(super) const MOST: usize = 64 << 10;
/// 20 条最长的，每个字符都要转义时也放得下。
pub(super) const MOST_VALUES: usize = 192 << 10;
/// 一份最多几项：密钥、模型服务、模型配置加起来。
const ITEMS: usize = 20;
/// 多久以后作废。
const LASTS: Duration = Duration::from_secs(600);
/// 同意以后，等值来多久。
const WAITS: Duration = Duration::from_secs(60);
/// 送一句，连不上时试多久。
const TRIES: Duration = Duration::from_secs(20);
/// 没有说成，歇多久再试。
const PAUSE: Duration = Duration::from_millis(200);
/// 没听到答复的，多久去问一次。
const ASKS: Duration = Duration::from_secs(15);
/// 一台设备在 [`DAY`] 里最多为它弹几次通知；再多的只在页面上看得到。
const POPS: usize = 3;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// 模型服务每天的上限由收的一台自己定，这是先填上的。
const DAILY_COST: f64 = 1.0;
const DAILY_CALLS: u32 = 1000;
/// 写进校验和的开头：换了做法就换一个，两边对不上就不会给。
const PURPOSE: &[u8] = b"wishledger gives secrets 1\n";
/// 常见的模型服务。不在这里的，同意以前要在醒目处写明内容会发到哪里：给的一台可能被攻破了。
const USUAL: &[&str] = &[
    "openrouter.ai",
    "api.openai.com",
    "api.anthropic.com",
    "api.deepseek.com",
    "api.mistral.ai",
    "api.moonshot.cn",
    "api.siliconflow.cn",
    "api.groq.com",
    "api.x.ai",
    "ark.cn-beijing.volces.com",
    "dashscope.aliyuncs.com",
    "generativelanguage.googleapis.com",
    "open.bigmodel.cn",
];

// ---------- 两台之间说的 ----------

/// 单子。多了、少了字段的都不收：看不懂的不能让用户在不知道的情况下同意。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    /// 128 位随机数，十六进制
    id: String,
    secrets: Vec<ListSecret>,
    services: Vec<ListService>,
    configs: Vec<ListConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListSecret {
    title: String,
    site: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListService {
    title: String,
    base_url: String,
    /// `secrets` 里的第几条
    secret: Option<usize>,
    unit: String,
    prices: BTreeMap<String, Price>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListConfig {
    title: String,
    /// `services` 里的第几个
    service: usize,
    model: String,
    params: ModelParams,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Agree {
    id: String,
    sum: String,
    /// 要哪几条密钥
    secrets: Vec<usize>,
}

/// 唯一装着值的一句。用完抹掉。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Values {
    id: String,
    sum: String,
    values: Vec<(usize, SecretValue)>,
}

impl Drop for Values {
    fn drop(&mut self) {
        for (_, v) in &mut self.values {
            wipe(&mut std::mem::take(&mut v.0).into_bytes());
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Which {
    id: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    stored: bool,
}

/// 抹掉用完的值。编译器不会把它省掉；加密层、系统缓冲里的副本抹不到。
fn wipe(b: &mut [u8]) {
    b.fill(0);
    std::hint::black_box(b);
}

/// 这一份的校验和：谁给谁、原样的单子。两台都拿自己手上的算，不听对方说的。
fn checksum(from: &DeviceKey, to: &DeviceKey, list: &[u8]) -> String {
    sha256(&[PURPOSE, &from.0, &to.0, list].concat())
}

fn json_of(v: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(v).expect("能写成 JSON")
}

/// 听来的单子能不能给用户看：字整理好，别的照用户自己填时一样核对。
fn read_list(b: &[u8]) -> Option<List> {
    let mut l: List = serde_json::from_slice(b).ok()?;
    let n = l.secrets.len() + l.services.len() + l.configs.len();
    if n == 0 || n > ITEMS || l.id.len() != 32 || !l.id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for s in &mut l.secrets {
        if site(&s.site)? != s.site {
            return None;
        }
        s.title = tidy(&s.title, 100);
        if s.title.is_empty() || s.title.contains("://") {
            s.title = s.site.clone();
        }
    }
    for s in &mut l.services {
        let mut m = s.service(tidy(&s.title, 100), None, DAILY_COST, DAILY_CALLS);
        check_given_service(&mut m).ok()?;
        // 密钥只能发到登记的网站
        if let Some(i) = s.secret
            && l.secrets.get(i)?.site != m.site().ok()?
        {
            return None;
        }
        (s.title, s.base_url, s.unit) = (m.title, m.base_url, m.unit);
    }
    for c in &mut l.configs {
        l.services.get(c.service)?;
        let mut m = c.config(String::new());
        m.title = tidy(&m.title, 60);
        check_given_config(&mut m).ok()?;
        (c.title, c.model) = (m.title, m.model);
    }
    Some(l)
}

impl ListService {
    fn service(
        &self,
        title: String,
        secret: Option<String>,
        daily_cost: f64,
        daily_calls: u32,
    ) -> ModelService {
        ModelService {
            title,
            base_url: self.base_url.clone(),
            secret,
            unit: self.unit.clone(),
            daily_cost,
            daily_calls,
            prices: self.prices.clone(),
        }
    }
}

impl ListConfig {
    fn config(&self, service: String) -> ModelConfig {
        ModelConfig {
            title: self.title.clone(),
            service,
            model: self.model.clone(),
            params: self.params.clone(),
        }
    }
}

// ---------- 给用户看的、用户定的 ----------

/// 给别的设备密钥那几页要的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GivingInfo {
    /// 这一台能给的。整个网址都是密钥的、邮箱的授权码不能给
    pub secrets: Vec<CanGiveSecret>,
    pub services: Vec<CanGiveService>,
    pub configs: Vec<CanGiveConfig>,
    /// 自己的几台设备，能不能给
    pub to: Vec<CanGiveTo>,
    /// 这一台正在给的，和刚给完的
    pub giving: Vec<GivingTo>,
    /// 别的设备要给这一台、等用户同意的
    pub offered: Vec<Offered>,
    /// 给过、可能给过别的设备的，后给的在前
    pub given: Vec<Given>,
    /// 这一台的密钥存在哪里：同意以前要写明
    pub store: SecretStore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CanGiveSecret {
    pub id: String,
    pub title: String,
    pub site: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CanGiveService {
    pub id: String,
    pub title: String,
    pub base_url: String,
    /// 要连这条密钥一起给
    pub secret: Option<String>,
    /// 在这台电脑或本地网络里，另一台多半用不了
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CanGiveConfig {
    pub id: String,
    pub title: String,
    /// 要连这个模型服务一起给
    pub service: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CanGiveTo {
    pub device: DeviceKey,
    pub name: String,
    /// 不能给的原因
    pub why_not: Option<String>,
    /// 它帮忙连接，或帮过：从外面连得到，要另外勾一下才给
    pub exposed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GivingTo {
    pub device: DeviceKey,
    pub name: String,
    /// 给的几项叫什么
    pub titles: Vec<String>,
    pub now: GivingNow,
}

/// 给的一份到哪一步了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "is")]
pub enum GivingNow {
    /// 正在告诉那台
    Telling,
    /// 等那台上的用户同意；值还没有离开这一台
    Waiting {
        /// 还有多少秒作废
        seconds: u64,
    },
    /// 那台同意了，正在把值给它
    Sending,
    /// 那台说存好了
    Given,
    /// 没听到答复，可能已经给到
    Unknown,
    /// 那台说没有存下
    NotStored,
    /// 作废了，值没有离开这一台
    Void { why: String },
}

/// 别的设备要给这一台的一份。名称是那台上写的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Offered {
    pub device: DeviceKey,
    /// 在这一台上叫它什么
    pub name: String,
    /// 同意时交回来：只对这一份算数
    pub checksum: String,
    pub time: i64,
    /// 还有多少秒作废
    pub seconds: u64,
    /// 已经同意，正在等值来
    pub taking: bool,
    pub secrets: Vec<OfferedSecret>,
    pub services: Vec<OfferedService>,
    pub configs: Vec<OfferedConfig>,
    /// 这一台一套模型配置都没有：可以设成默认的
    pub can_be_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OfferedSecret {
    pub title: String,
    /// 只会发给它
    pub site: String,
    /// 这一台已经有的、可以换掉的几条
    pub same: Vec<SameSecret>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SameSecret {
    pub id: String,
    pub title: String,
    /// 现在哪些应用在用，写它们的名称
    pub apps: Vec<String>,
    /// 哪些模型服务在用
    pub services: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OfferedService {
    pub title: String,
    pub base_url: String,
    /// 内容会发到哪个网站
    pub site: String,
    /// 用 `secrets` 里的第几条
    pub secret: Option<usize>,
    pub unit: String,
    /// 填过几个模型的单价
    pub prices: usize,
    pub local: bool,
    /// 是常见的一家；不是的要在醒目处写明内容会发到那里
    pub usual: bool,
    /// 这一台已经有的、地址一样的
    pub same: Option<SameService>,
    /// 先填上的每天的上限，由收的一台自己定
    pub daily_cost: f64,
    pub daily_calls: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SameService {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OfferedConfig {
    pub title: String,
    /// `services` 里的第几个
    pub service: usize,
    pub model: String,
    pub params: ModelParams,
}

/// 给过、可能给过一台设备的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Given {
    pub device: DeviceKey,
    /// 在这一台上叫它什么
    pub name: String,
    /// 密钥库里的名字；那条可能已经删了
    pub secret: String,
    /// 给的时候的名称；用户删除内容以后没有
    pub title: Option<String>,
    pub site: String,
    pub time: i64,
    /// 那台说过存好了；否则只知道可能给到了
    pub stored: bool,
    /// 给过以后，这里换过值，或删了
    pub changed: bool,
    /// 那台移除了：要去那个网站换掉
    pub lost: bool,
}

/// 收下一条密钥。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeSecret {
    /// 单子里的第几条，从 0 起
    pub item: usize,
    /// 换掉这一条的值；没有就是新的一条
    #[serde(default)]
    pub replace: Option<String>,
    /// 新的一条叫什么
    #[serde(default)]
    pub title: String,
}

/// 收下一个模型服务。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeService {
    pub item: usize,
    /// 就用这一台已经有的这个，它的设置不变；没有就是新的一个
    #[serde(default)]
    pub existing: Option<String>,
    #[serde(default)]
    pub title: String,
    /// 24 小时内的上限，新的才看
    pub daily_cost: f64,
    pub daily_calls: u32,
}

/// 用户在收的一台上定的。没有写进来的就是不收。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Take {
    pub secrets: Vec<TakeSecret>,
    pub services: Vec<TakeService>,
    /// 单子里的第几套
    pub configs: Vec<usize>,
    /// 这一套设成默认的
    pub default: Option<usize>,
}

/// 用户在给的一台上选的，都是编号。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Picks {
    pub secrets: Vec<String>,
    pub services: Vec<String>,
    pub configs: Vec<String>,
}

// ---------- 内存里的 ----------

pub(super) struct Giving {
    state: Mutex<State>,
    changed: Condvar,
    /// 收的一台：存一份、说一份没有存，一次只做一件
    storing: Mutex<()>,
}

struct State {
    /// 给每台的一份，新的顶掉旧的
    out: HashMap<DeviceKey, Out>,
    /// 每台给来的一份
    inn: HashMap<DeviceKey, In>,
    popped: HashMap<DeviceKey, Vec<Instant>>,
    /// 没有要问“存好了没有”的：平时不用去查账本
    quiet: bool,
    next: Option<Instant>,
    waits: Duration,
}

impl Default for Giving {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                out: HashMap::new(),
                inn: HashMap::new(),
                popped: HashMap::new(),
                quiet: false,
                next: None,
                waits: WAITS,
            }),
            changed: Condvar::new(),
            storing: Mutex::default(),
        }
    }
}

#[derive(Clone)]
struct Out {
    id: String,
    /// 发给那台的原样的字节
    list: Vec<u8>,
    sum: String,
    until: Instant,
    /// 用户知道它从外面连得到，仍然要给
    exposed: bool,
    picks: Picks,
    /// 每条密钥的值换过没有，见 `value_mark`
    marks: Vec<Option<String>>,
    titles: Vec<String>,
    now: Now,
}

#[derive(Clone, PartialEq, Eq)]
enum Now {
    Telling,
    Waiting,
    Sending,
    Given,
    Unknown,
    NotStored,
    Void(String),
}

struct In {
    list: List,
    sum: String,
    until: Instant,
    time: i64,
    /// 用户同意了，在等值来
    take: Option<Take>,
    /// 存得怎样：要告诉用户的话，或为什么没有存下
    done: Option<Result<Option<String>, String>>,
}

impl Giving {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn storing(&self) -> MutexGuard<'_, ()> {
        self.storing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 移除了一台：给它的、它给的都作废。
    pub fn forget(&self, device: &DeviceKey) {
        let mut s = self.state();
        s.out.remove(device);
        s.inn.remove(device);
        s.popped.remove(device);
        drop(s);
        self.changed.notify_all();
    }

    /// 给那台的这一份到了哪一步；已经换成别的一份了就不管。
    fn set(&self, device: &DeviceKey, id: &str, now: Now) {
        if let Some(o) = self.state().out.get_mut(device).filter(|o| o.id == id) {
            o.now = now;
        }
    }

    #[cfg(test)]
    pub fn hurry(&self, waits: Duration) {
        self.state().waits = waits;
    }

    /// 都过了十分钟。
    #[cfg(test)]
    pub fn expire(&self) {
        let mut s = self.state();
        let now = Instant::now();
        s.out.values_mut().for_each(|o| o.until = now);
        s.inn.values_mut().for_each(|o| o.until = now);
    }

    /// 正在给它的一份：编号和校验和。
    #[cfg(test)]
    pub fn sent_to(&self, device: &DeviceKey) -> (String, String) {
        let s = self.state();
        (s.out[device].id.clone(), s.out[device].sum.clone())
    }

    /// 重新启动以后，内存里的都没有了。
    #[cfg(test)]
    pub fn forget_all(&self) {
        let mut s = self.state();
        s.out.clear();
        s.inn.clear();
        s.quiet = false;
    }

    /// 马上去问没听到答复的。
    #[cfg(test)]
    pub fn ask_now(&self) {
        self.state().next = None;
    }
}

// ---------- 账本里的 ----------

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}
fn stale(m: &str) -> CommandError {
    CommandError::new(CommandErrorCode::Stale, m)
}

const GONE: &str = "这一份已经不在了：过期了，或那台换了一份。请刷新再看";
const SOMEONE_ELSE: &str = "只能在自己的设备之间给";
const NOT_IN_PERSON: &str =
    "它是由别的设备介绍来的，没有当面配对过。先在两台上重新配对，再给它密钥";
const EXPOSED: &str =
    "它帮忙连接，从外面连得到，被攻破的话密钥会一起丢。确定要给的话，要另外勾一下";

/// 现在能不能和它互相给密钥：是我的设备，当面配对过。能的话，它是不是从外面连得到。
fn may_share(tx: &Transaction, who: &DeviceKey) -> DbResult<Result<(Device, bool), &'static str>> {
    let Some(d) = devices_in(tx)?.into_iter().find(|d| d.key == *who) else {
        return Ok(Err("不认得这台设备，可能已经移除"));
    };
    let key = who.to_string();
    Ok(match () {
        () if !d.mine => Err(SOMEONE_ELSE),
        () if was_introduced(tx, &key)? => Err(NOT_IN_PERSON),
        () => Ok((d, has_helped(tx, &key)?)),
    })
}

fn note(tx: &Transaction, now: i64, what: &str, payload: Value) -> DbResult<()> {
    let body = json!({
        "type": what, "source": "device", "depth": 0, "deliver_to": [], "payload": payload,
    });
    append(tx, now, NewRecord::new(RecordType::Event, body)).map(|_| ())
}

/// 记下就要把这几条给它了，从这时起就算可能给过。在发值以前。
fn hand_over(
    tx: &Transaction,
    now: i64,
    to: &Device,
    out: &Out,
    l: &List,
    which: &[usize],
) -> DbResult<()> {
    for i in which {
        let s = &l.secrets[*i];
        tx.execute(
            "INSERT OR REPLACE INTO given_secrets(gift, secret, device, name, title, site, time, stored, ask, changed)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 1, 0)",
            params![out.id, out.picks.secrets[*i], to.key.to_string(), to.name, s.title, s.site, now],
        )?;
    }
    let all: Vec<_> = (which.iter())
        .map(|i| json!({"id": out.picks.secrets[*i], "site": l.secrets[*i].site}))
        .collect();
    note(
        tx,
        now,
        "secrets.giving",
        json!({"device": to.key, "gift": out.id, "secrets": all}),
    )
}

/// 一条密钥换了值，或删了：给过的那份还是原来的值。
pub(crate) fn changed(tx: &Transaction, secret: &str) -> DbResult<()> {
    tx.prepare_cached("UPDATE given_secrets SET changed = 1 WHERE secret = ?1")?
        .execute([secret])
        .map(|_| ())
}

/// 用户移除了一台，或听说移除了：给过它的要去网站上换掉。和移除在同一个事务里。
pub(crate) fn lost(tx: &Transaction, now: i64, device: &str, name: &str) -> DbResult<()> {
    tx.execute(
        "UPDATE given_secrets SET lost = COALESCE(lost, ?2), name = ?3, ask = 0 WHERE device = ?1",
        params![device, now, name],
    )
    .map(|_| ())
}

/// 用户删除内容、历史：名称是用户写的，去掉。去哪个网站换、是哪台、什么时候留着，不然不知道该换哪些。
pub(crate) fn forget_titles(tx: &Transaction, before: Option<i64>) -> DbResult<()> {
    tx.execute(
        "UPDATE given_secrets SET title = '' WHERE ?1 IS NULL OR time < ?1",
        [before],
    )
    .map(|_| ())
}

impl Take {
    /// 单子还是那份，用户这样收行不行。存以前在同一个事务里再查一次。
    fn check(&self, tx: &Transaction, l: &List) -> DbResult<CommandResult<()>> {
        Ok(self.fits(l, &services_in(tx)?, &configs_in(tx)?))
    }

    fn fits(
        &self,
        l: &List,
        services: &BTreeMap<String, ModelService>,
        configs: &BTreeMap<String, ModelConfig>,
    ) -> CommandResult<()> {
        let once = |mut all: Vec<usize>, n: usize| {
            let many = all.len();
            all.sort_unstable();
            all.dedup();
            all.len() == many && all.last().is_none_or(|i| *i < n)
        };
        let secrets: Vec<_> = self.secrets.iter().map(|x| x.item).collect();
        let taken: Vec<_> = self.services.iter().map(|x| x.item).collect();
        if !once(secrets.clone(), l.secrets.len())
            || !once(taken.clone(), l.services.len())
            || !once(self.configs.clone(), l.configs.len())
        {
            return Err(invalid("选的和单子对不上，请刷新再看"));
        }
        if secrets.is_empty() && taken.is_empty() {
            return Err(invalid("一样都没有选"));
        }
        for t in self.secrets.iter().filter(|t| t.replace.is_none()) {
            if t.title.trim().is_empty() {
                return Err(invalid("新的密钥要起个名字"));
            }
        }
        for t in &self.services {
            let s = &l.services[t.item];
            if let Some(id) = &t.existing {
                if services.get(id).is_none_or(|x| x.base_url != s.base_url) {
                    return Err(stale("这一台的模型服务改过了，请刷新再看"));
                }
                continue;
            }
            if s.secret.is_some_and(|i| !secrets.contains(&i)) {
                return Err(invalid(format!("“{}”要连它的密钥一起收", s.title)));
            }
            check_given_service(&mut s.service(
                t.title.clone(),
                None,
                t.daily_cost,
                t.daily_calls,
            ))?;
            let same = |x: &ModelService| x.base_url == s.base_url && x.title == t.title.trim();
            if services.values().any(same) {
                return Err(invalid(format!(
                    "已经有一个叫“{}”的模型服务，换个名字",
                    t.title
                )));
            }
        }
        for i in &self.configs {
            if !taken.contains(&l.configs[*i].service) {
                return Err(invalid(format!(
                    "模型配置“{}”要连它的模型服务一起收",
                    l.configs[*i].title
                )));
            }
        }
        match self.default {
            Some(i) if !self.configs.contains(&i) => Err(invalid("默认的那套也要收下")),
            Some(_) if !configs.is_empty() => Err(stale(
                "这一台已经有模型配置了，不能直接设成默认，请刷新再看",
            )),
            _ => Ok(()),
        }
    }

    /// 存模型服务和配置。`secrets`：`self.secrets` 里各条存成了哪一条。返回新加的模型服务。
    fn write(&self, tx: &Transaction, l: &List, secrets: &[String]) -> DbResult<Vec<String>> {
        let (mut services, mut new) = (BTreeMap::new(), vec![]);
        for t in &self.services {
            let id = if let Some(id) = &t.existing {
                id.clone()
            } else {
                let s = &l.services[t.item];
                let at = (s.secret).and_then(|i| self.secrets.iter().position(|x| x.item == i));
                let secret = at.map(|at| secrets[at].clone());
                let mut m = s.service(t.title.clone(), secret, t.daily_cost, t.daily_calls);
                // `check` 里核对过了，这里只为把字整理成存的样子
                let _ = check_given_service(&mut m);
                let id = add_service(tx, &m)?;
                new.push(id.clone());
                id
            };
            services.insert(t.item, id);
        }
        for i in &self.configs {
            let c = &l.configs[*i];
            let id = add_config(tx, &c.config(services[&c.service].clone()))?;
            if self.default == Some(*i) {
                use_by_default(tx, &id)?;
            }
        }
        Ok(new)
    }
}

fn unique(all: &[String]) -> bool {
    all.iter().collect::<BTreeSet<_>>().len() == all.len()
}

/// 没有送到，或那台不收，给用户看的话。
fn not_told(r: &Result<Answer, Unanswered>) -> Option<String> {
    Some(match r {
        Ok(a) => match a.status {
            200 => return None,
            403 => {
                "那台不收：在它那里，这一台要是当面配对过的“我的设备”。在两台上重新配对就行".into()
            }
            429 => "那台正在收上一份，过一会儿再给".into(),
            _ => "那台看不懂，可能要先更新它的 wishledger".into(),
        },
        Err(e) => format!("没有送到：{}", e.why()),
    })
}

impl Core {
    // ---------- 给的一台 ----------

    /// 用户选的几样，写成单子。同样的设置写出来总是一样的字节：发值以前再写一遍，就知道改过没有。
    fn list_of(&self, id: &str, picks: &Picks) -> CommandResult<List> {
        let (specs, services, configs) = (
            self.secret_specs()?,
            self.model_services()?,
            self.model_configs()?,
        );
        let mails = self.mail_codes()?;
        let gone = || stale("选的里面有已经不在的，请刷新再看");
        let mut l = List {
            id: id.into(),
            secrets: vec![],
            services: vec![],
            configs: vec![],
        };
        for id in &picks.secrets {
            let s = specs.get(id).ok_or_else(gone)?;
            if s.address.is_some() || mails.contains_key(id) {
                return Err(invalid(format!(
                    "“{}”现在还不能给别的设备：整个网址都是密钥的、邮箱的授权码都不行",
                    s.title
                )));
            }
            l.secrets.push(ListSecret {
                title: s.title.clone(),
                site: s.send_to.clone(),
            });
        }
        for id in &picks.services {
            let s = services.get(id).ok_or_else(gone)?;
            let at = (s.secret.as_ref()).map(|x| picks.secrets.iter().position(|p| p == x));
            if at == Some(None) {
                return Err(invalid(format!("“{}”要连它的密钥一起给", s.title)));
            }
            l.services.push(ListService {
                title: s.title.clone(),
                base_url: s.base_url.clone(),
                secret: at.flatten(),
                unit: s.unit.clone(),
                prices: s.prices.clone(),
            });
        }
        for id in &picks.configs {
            let c = configs.get(id).ok_or_else(gone)?;
            let service = (picks.services.iter().position(|p| *p == c.service))
                .ok_or_else(|| invalid(format!("模型配置“{}”要连它的模型服务一起给", c.title)))?;
            l.configs.push(ListConfig {
                title: c.title.clone(),
                service,
                model: c.model.clone(),
                params: c.params.clone(),
            });
        }
        Ok(l)
    }

    fn marks(&self, secrets: &[String]) -> CommandResult<Vec<Option<String>>> {
        secrets.iter().map(|id| self.value_mark(id)).collect()
    }

    /// 用户在这一台上选好、确认了：告诉那台要给它什么，不含值。`exposed`：用户另外勾了“它从外面连得到，也给”。
    pub(crate) fn give_secrets(
        &self,
        device: &DeviceKey,
        picks: Picks,
        exposed: bool,
    ) -> CommandResult<()> {
        let n = picks.secrets.len() + picks.services.len() + picks.configs.len();
        if n == 0 {
            return Err(invalid("一样都没有选"));
        }
        if n > ITEMS {
            return Err(invalid(format!("一次最多给 {ITEMS} 项，分几次给")));
        }
        if ![&picks.secrets, &picks.services, &picks.configs]
            .into_iter()
            .all(|x| unique(x))
        {
            return Err(invalid("同一样选了两次"));
        }
        let Some(me) = self.my_key() else {
            return Err(not_ready("互联没有开着，先在“我的设备”里打开"));
        };
        self.link_to(device).map_err(not_ready)?;
        let (_, helps) = self
            .store
            .tx(|tx| may_share(tx, device))?
            .map_err(invalid)?;
        if helps && !exposed {
            return Err(invalid(EXPOSED));
        }
        let store = self.secret_store()?;
        if let Some(why) = store.trouble.filter(|_| !picks.secrets.is_empty()) {
            return Err(not_ready(format!("密钥现在打不开，先解锁：{why}")));
        }
        if let Some(id) = picks.secrets.iter().find(|id| store.lost.contains(id)) {
            return Err(not_ready(format!("密钥 {id} 打不开了，要重新填过才能给")));
        }
        let mut b = [0; 16];
        getrandom::fill(&mut b).map_err(|e| not_ready(format!("取不到随机数：{e}")))?;
        let id = hex(&b);
        // 先记下值现在的样子，再写单子：中间改了的，发的时候看得出
        let marks = self.marks(&picks.secrets)?;
        if marks.contains(&None) {
            return Err(not_ready("选的里面有值不见了的密钥，要重新填过才能给"));
        }
        let l = self.list_of(&id, &picks)?;
        let list = json_of(&l);
        if list.len() > MOST {
            return Err(invalid("内容太多，分几次给"));
        }
        let titles = (l.secrets.iter().map(|x| &x.title))
            .chain(l.services.iter().map(|x| &x.title))
            .chain(l.configs.iter().map(|x| &x.title));
        let out = Out {
            sum: checksum(&me, device, &list),
            until: Instant::now() + LASTS,
            exposed,
            marks,
            titles: titles.cloned().collect(),
            now: Now::Telling,
            id: id.clone(),
            list: list.clone(),
            picks,
        };
        {
            let mut s = self.linking.giving.state();
            if s.out.get(device).is_some_and(|o| o.now == Now::Sending) {
                return Err(not_ready("正在给它上一份，等一等再来"));
            }
            s.out.insert(*device, out);
        }
        let r = self.ask_line(device, OFFER, &list, true);
        let mut s = self.linking.giving.state();
        let Some(o) = s.out.get_mut(device).filter(|o| o.id == id) else {
            return Err(stale("这一份已经取消了"));
        };
        // 那台的用户可能已经同意了，走到了后面
        if o.now != Now::Telling {
            return Ok(());
        }
        if let Some(why) = not_told(&r) {
            s.out.remove(device);
            return Err(not_ready(format!("{why}。密钥没有离开这一台")));
        }
        o.now = Now::Waiting;
        Ok(())
    }

    /// 用户不给了。值已经在路上的来不及了。
    pub(crate) fn stop_giving(&self, device: &DeviceKey) -> CommandResult<()> {
        let mut s = self.linking.giving.state();
        if s.out.get(device).is_some_and(|o| o.now == Now::Sending) {
            return Err(not_ready("那台已经同意，正在给它，停不下来了"));
        }
        s.out.remove(device);
        Ok(())
    }

    /// 先打个招呼：留着的流可能早就断了，要问过才知道。招呼打几遍都一样，要紧的那一句不拿来试。
    fn meet(&self, who: &DeviceKey, end: Instant) -> Result<Arc<Line>, Unanswered> {
        loop {
            let line = self.link_to(who).map_err(Unanswered::NotDone)?;
            let own = self.hello_to(who).ok().flatten();
            let own = own.ok_or_else(|| Unanswered::NotDone("不认得这台设备了".into()))?;
            let r = match line.now().up {
                true => Some(line.ask(hello::PATH, &own)),
                false => line.reach(hello::PATH, &own),
            };
            let why = match r {
                Some(Ok(_)) => return Ok(line),
                Some(Err(e @ Unanswered::Refused(_))) => return Err(e),
                Some(Err(e)) => e.why(),
                None => "一直没有连上".into(),
            };
            if Instant::now() >= end || self.is_closing() {
                return Err(Unanswered::NotDone(why));
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// 送一句，没连着就先连上。只有肯定没有做的才再试；`repeats`：说几遍都一样的，不知道的也再试。
    fn ask_line(
        &self,
        who: &DeviceKey,
        path: &str,
        body: &[u8],
        repeats: bool,
    ) -> Result<Answer, Unanswered> {
        let end = Instant::now() + TRIES;
        loop {
            let r = self.meet(who, end)?.ask(path, body);
            let again = match &r {
                Err(Unanswered::NotDone(_)) => true,
                Err(Unanswered::Unknown(_)) => repeats,
                _ => false,
            };
            if !again || Instant::now() >= end {
                return r;
            }
            std::thread::sleep(PAUSE);
        }
    }

    /// **核对同意**：那台上的用户同意了。要是现在等着的这一份、单子和手上的一样、没有过期、
    /// 还是当面配对过的自己的设备、选的东西和值都没有改过。都对才取值，交给后台去发。
    pub(super) fn hear_agree(&self, who: &DeviceKey, body: &[u8]) -> Answer {
        let Ok(a) = serde_json::from_slice::<Agree>(body) else {
            return Answer::text(400, "看不懂");
        };
        let gone = || Answer::text(410, "这一份已经不给了");
        let out = {
            let mut s = self.linking.giving.state();
            let Some(o) = s.out.get_mut(who) else {
                return gone();
            };
            let waiting = matches!(o.now, Now::Telling | Now::Waiting);
            if o.id != a.id || o.sum != a.sum || !waiting {
                return gone();
            }
            if Instant::now() >= o.until {
                o.now = Now::Void("过了十分钟，那台没有同意".into());
                return gone();
            }
            // 编号只用这一次，成不成都不再认
            o.now = Now::Sending;
            o.clone()
        };
        let void = |why: String| self.linking.giving.set(who, &out.id, Now::Void(why));
        let sorted = a.secrets.is_sorted_by(|x, y| x < y);
        if !sorted
            || a.secrets
                .last()
                .is_some_and(|i| *i >= out.picks.secrets.len())
        {
            void("那台要的和单子对不上".into());
            return Answer::text(400, "要的和单子对不上");
        }
        if let Err(why) = self.still_same(who, &out) {
            void(why);
            return gone();
        }
        let v = match self.take_out(&out, &a.secrets) {
            Ok(v) => v,
            Err(why) => {
                void(why);
                return Answer::text(423, "那台的密钥打不开");
            }
        };
        let Some(core) = self.me.upgrade() else {
            return Answer::text(503, "正在退出");
        };
        let who = *who;
        std::thread::spawn(move || core.send_values(&who, &out, v));
        Answer::text(200, "就给")
    }

    /// 单子和手上的还一样，也还能给它。不行就说为什么。
    fn still_same(&self, who: &DeviceKey, out: &Out) -> Result<(), String> {
        let no = |e: CommandError| e.message;
        let may = self
            .store
            .tx(|tx| may_share(tx, who))
            .map_err(|e| no(e.into()))?;
        if may?.1 && !out.exposed {
            return Err("它刚开始帮忙连接，从外面连得到。还要给的话，重新选一次".into());
        }
        let same = self
            .list_of(&out.id, &out.picks)
            .is_ok_and(|l| json_of(&l) == out.list);
        if !same || self.marks(&out.picks.secrets).map_err(no)? != out.marks {
            return Err("等它同意的时候，要给的里面有改过的。还要给的话，重新选一次".into());
        }
        Ok(())
    }

    /// **取值**：只在那台的用户同意以后。取完再看一遍，中间换了的不给。
    fn take_out(&self, out: &Out, which: &[usize]) -> Result<Values, String> {
        let l: List = serde_json::from_slice(&out.list).map_err(|_| "单子坏了")?;
        let mut v = Values {
            id: out.id.clone(),
            sum: out.sum.clone(),
            values: vec![],
        };
        for i in which {
            let value = self.credential(&out.picks.secrets[*i], &l.secrets[*i].site);
            v.values.push((*i, value.map_err(|e| e.message)?));
        }
        match self.marks(&out.picks.secrets) {
            Ok(m) if m == out.marks => Ok(v),
            _ => Err("等它同意的时候，密钥换过了。还要给的话，重新选一次".into()),
        }
    }

    /// **发值**：连上以后先记下“可能给过”，马上再发；听到“存好了”才算给过。
    /// 肯定没有做的可以再发；不知道做了没有的绝不再发。
    fn send_values(&self, who: &DeviceKey, out: &Out, v: Values) {
        let which: Vec<_> = v.values.iter().map(|(i, _)| *i).collect();
        // 一次写好，免得变长时留下旧的副本
        let mut body = Vec::with_capacity(MOST_VALUES + 1024);
        serde_json::to_writer(&mut body, &v).expect("能写成 JSON");
        drop(v);
        let now = self.send_body(who, out, &which, &body);
        wipe(&mut body);
        self.linking.giving.set(who, &out.id, now);
    }

    fn send_body(&self, who: &DeviceKey, out: &Out, which: &[usize], body: &[u8]) -> Now {
        let (end, mut noted) = (Instant::now() + TRIES, false);
        let r = loop {
            let line = match self.meet(who, end) {
                Ok(line) => line,
                // 前面可能发出去了一半，不能说没有给过
                Err(_) if noted => return Now::Unknown,
                Err(_) => return Now::Void("那台断开了，没有给它".into()),
            };
            if !noted {
                match self.note_giving(who, out, which) {
                    Ok(true) => noted = true,
                    Ok(false) => return Now::Void("它已经不是能给的设备了".into()),
                    Err(e) => {
                        eprintln!("记不下给了哪些密钥，没有给：{e}");
                        return Now::Void("记不进账本，没有给".into());
                    }
                }
            }
            match line.ask(VALUES, body) {
                Err(Unanswered::NotDone(_)) if Instant::now() < end => std::thread::sleep(PAUSE),
                r => break r,
            }
        };
        let (now, stored) = match &r {
            Ok(a) if a.status == 200 => (Now::Given, true),
            // 它说没有存下，但值已经到过它手里
            Ok(_) => (Now::NotStored, false),
            // 留着，连上以后问一句
            Err(_) => return Now::Unknown,
        };
        let noted = self.store.tx(|tx| {
            let sql = "UPDATE given_secrets SET stored = ?2, ask = 0 WHERE gift = ?1";
            tx.execute(sql, params![out.id, stored])
        });
        if let Err(e) = noted {
            eprintln!("记不下那台存好了没有：{e}");
        }
        now
    }

    /// 就要给了：和记下来在同一个事务里再查一次，刚移除的不给。
    fn note_giving(&self, who: &DeviceKey, out: &Out, which: &[usize]) -> DbResult<bool> {
        let noted = self.store.tx(|tx| {
            let d = match may_share(tx, who)? {
                Ok((d, helps)) if !helps || out.exposed => d,
                _ => return Ok(false),
            };
            let l = serde_json::from_slice(&out.list).expect("自己写的");
            hand_over(tx, self.now(), &d, out, &l, which)?;
            Ok(true)
        })?;
        self.linking.giving.state().quiet = false;
        Ok(noted)
    }

    /// 没听到答复的，连上以后问一句存好了没有。那台没有存的，从此不收这一份。常驻进程每秒调用一次。
    pub(super) fn ask_stored(&self) -> DbResult<()> {
        let sending: BTreeSet<String> = {
            let mut s = self.linking.giving.state();
            if s.quiet || s.next.is_some_and(|t| t > Instant::now()) {
                return Ok(());
            }
            s.next = Some(Instant::now() + ASKS);
            // 先放下记号再查：查的时候新加的，下一次看得到
            s.quiet = true;
            (s.out.values().filter(|o| o.now == Now::Sending))
                .map(|o| o.id.clone())
                .collect()
        };
        let all: Vec<(String, String)> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT DISTINCT device, gift FROM given_secrets WHERE ask = 1")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })?;
        if !all.is_empty() {
            self.linking.giving.state().quiet = false;
        }
        for (device, gift) in all.into_iter().filter(|(_, g)| !sending.contains(g)) {
            let (Ok(who), Some(core)) = (device.parse::<DeviceKey>(), self.me.upgrade()) else {
                continue;
            };
            let Some(line) = self.link_to(&who).ok().filter(|l| l.now().up) else {
                continue;
            };
            std::thread::spawn(move || {
                let Ok(a) = line.ask(STATE, &json_of(&Which { id: gift.clone() })) else {
                    return;
                };
                let Ok(s) = serde_json::from_slice::<Stored>(&a.body) else {
                    return;
                };
                let noted = core.store.tx(|tx| {
                    tx.execute(
                        "UPDATE given_secrets SET stored = MAX(stored, ?2), ask = 0 WHERE gift = ?1",
                        params![gift, s.stored],
                    )
                });
                if let Err(e) = noted {
                    eprintln!("记不下那台存好了没有：{e}");
                }
                let now = if s.stored { Now::Given } else { Now::NotStored };
                core.linking.giving.set(&who, &gift, now);
            });
        }
        Ok(())
    }

    // ---------- 收的一台 ----------

    /// 那台说要给什么。只记在内存里、告诉用户；不含值，也什么都不存。
    pub(super) fn hear_offer(&self, who: &DeviceKey, body: &[u8]) -> Answer {
        let (Some(l), Some(me)) = (read_list(body), self.my_key()) else {
            return Answer::text(400, "看不懂");
        };
        let from = match self.store.tx(|tx| may_share(tx, who)) {
            Ok(Ok((d, _))) => d,
            Ok(Err(_)) => return Answer::text(403, "不收它给的"),
            Err(_) => return Answer::text(503, "现在收不了"),
        };
        if self.took(who, &l.id).unwrap_or(true) {
            return Answer::text(400, "这一份已经给过了");
        }
        let pop = {
            let mut s = self.linking.giving.state();
            if s.inn.get(who).is_some_and(|x| x.take.is_some()) {
                return Answer::text(429, "正在收上一份");
            }
            // 那台没听到答复，又说了一遍
            let sum = checksum(who, &me, body);
            if s.inn.get(who).is_some_and(|x| x.sum == sum) {
                return Answer::text(200, "等用户同意");
            }
            let new = In {
                sum,
                until: Instant::now() + LASTS,
                time: self.now(),
                list: l,
                take: None,
                done: None,
            };
            s.inn.insert(*who, new);
            let times = s.popped.entry(*who).or_default();
            times.retain(|t| t.elapsed() < DAY);
            let pop = times.len() < POPS;
            if pop {
                times.push(Instant::now());
            }
            pop
        };
        if pop {
            let title = format!("“{}”要给这一台密钥", from.name);
            let body = "十分钟内在这一台上看过、同意了才会给。不是你做的，就不要同意。";
            self.notify(SYSTEM, &title, body, &format!("devices/gift-{who}"));
        }
        Answer::text(200, "等用户同意")
    }

    /// 收过这一份没有。
    fn took(&self, who: &DeviceKey, gift: &str) -> DbResult<bool> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT 1 FROM taken_gifts WHERE gift = ?1 AND device = ?2")?
                .exists([gift, &who.to_string()])
        })
    }

    /// 用户在这一台上看过、定好了，刚点了同意。先确认存得进，才告诉那台；等到值来、存好了才返回。
    /// `sum`：页面上看的是哪一份。返回要告诉用户的话。
    pub(crate) fn take_secrets(
        &self,
        device: &DeviceKey,
        sum: &str,
        take: Take,
    ) -> CommandResult<Option<String>> {
        let (list, id) = {
            let s = self.linking.giving.state();
            let x = s
                .inn
                .get(device)
                .filter(|x| x.sum == sum && Instant::now() < x.until);
            let x = x.ok_or_else(|| stale(GONE))?;
            if x.take.is_some() {
                return Err(not_ready("已经同意了，正在等它给过来"));
            }
            (x.list.clone(), x.list.id.clone())
        };
        self.store.tx(|tx| match may_share(tx, device)? {
            Ok(_) => take.check(tx, &list),
            Err(why) => Ok(Err(invalid(why))),
        })??;
        self.check_secrets(&take, &list)?;
        let mut secrets: Vec<_> = take.secrets.iter().map(|x| x.item).collect();
        secrets.sort_unstable();
        // 存不进就停在这里，值不离开那一台
        if !secrets.is_empty() {
            self.ready_to_save()?;
        }
        {
            // 准备的时候可能等了很久
            let mut s = self.linking.giving.state();
            let x = s
                .inn
                .get_mut(device)
                .filter(|x| x.sum == sum && Instant::now() < x.until);
            let x = x.ok_or_else(|| stale(GONE))?;
            if x.take.is_some() {
                return Err(not_ready("已经同意了，正在等它给过来"));
            }
            x.take = Some(take);
        }
        let agree = Agree {
            id: id.clone(),
            sum: sum.into(),
            secrets,
        };
        let r = self.ask_line(device, AGREE, &json_of(&agree), false);
        // 不知道它听到没有的，也等：它可能正在给过来
        let (why, again) = match r {
            Ok(a) if a.status == 200 => return self.wait_for_values(device, &id),
            Err(Unanswered::Unknown(_)) => return self.wait_for_values(device, &id),
            Ok(a) if a.status == 423 => (
                "那台的密钥现在打不开，没有给过来。在那台上解锁，再重新给一次".to_string(),
                false,
            ),
            Ok(_) => (
                "那台已经不给这一份了：过期了、改过了，或取消了。要的话，在那台上重新给一次".into(),
                false,
            ),
            Err(e) => (
                format!("没有连上那台，没有给过来，可以再点一次：{}", e.why()),
                true,
            ),
        };
        let mut s = self.linking.giving.state();
        match s.inn.get_mut(device).filter(|x| x.list.id == id) {
            Some(x) if again => x.take = None,
            Some(_) => drop(s.inn.remove(device)),
            None => {}
        }
        Err(not_ready(why))
    }

    /// 换掉的那条换得了，新的那条起得了这个名字。值离开那一台以前就查好。
    fn check_secrets(&self, take: &Take, l: &List) -> CommandResult<()> {
        let specs = self.secret_specs()?;
        let mut replaced = BTreeSet::new();
        for t in &take.secrets {
            let site = &l.secrets[t.item].site;
            if let Some(id) = &t.replace {
                self.not_mail_code(id, "改")?;
                self.check_secret(id, site, false)?.map_err(invalid)?;
                if !replaced.insert(id) {
                    return Err(invalid("同一条密钥不能换成两个值"));
                }
                continue;
            }
            check_title(&t.title, site)?;
            let title = t.title.trim();
            if specs
                .values()
                .any(|s| s.title == title && s.send_to == *site)
            {
                let m = format!("已经有一条叫“{title}”的密钥，换个名字，或选换掉");
                return Err(invalid(m));
            }
        }
        Ok(())
    }

    /// 等值来、存好。等不到就作废，晚到的不收。
    fn wait_for_values(&self, device: &DeviceKey, id: &str) -> CommandResult<Option<String>> {
        let g = &self.linking.giving;
        let gone = || not_ready("没有收到，这一份作废了。要的话，在那台上重新给一次");
        let waits = g.state().waits;
        let end = Instant::now() + waits;
        let here = |s: &mut State| match s.inn.get_mut(device).filter(|x| x.list.id == id) {
            None => Some(Err(gone())),
            Some(x) => x.done.take().map(|r| r.map_err(not_ready)),
        };
        let mut s = g.state();
        let r = loop {
            if let Some(r) = here(&mut s) {
                break r;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || self.is_closing() {
                drop(s);
                // 正好在存的，等它存完
                let _one = g.storing();
                s = g.state();
                break here(&mut s).unwrap_or_else(|| Err(gone()));
            }
            let most = left.min(Duration::from_millis(500));
            let r = g.changed.wait_timeout(s, most);
            s = r.unwrap_or_else(PoisonError::into_inner).0;
        };
        if s.inn.get(device).is_some_and(|x| x.list.id == id) {
            s.inn.remove(device);
        }
        r
    }

    /// 值来了。用户同意过的、正在等的这一份才收，而且正好是同意的那几条。
    pub(super) fn hear_values(&self, who: &DeviceKey, mut body: Vec<u8>) -> Answer {
        let v = serde_json::from_slice::<Values>(&body);
        wipe(&mut body);
        let Ok(v) = v else {
            return Answer::text(400, "看不懂");
        };
        let g = &self.linking.giving;
        let _one = g.storing();
        let (list, take) = {
            let s = g.state();
            let x = (s.inn.get(who))
                .filter(|x| x.list.id == v.id && x.sum == v.sum && x.done.is_none());
            match x.and_then(|x| Some((x.list.clone(), x.take.clone()?))) {
                Some(x) => x,
                None => return Answer::text(410, "没有在等这一份"),
            }
        };
        let r = self.store_given(who, &list, &take, &v);
        drop(v);
        let ok = r.is_ok();
        if let Some(x) = g.state().inn.get_mut(who).filter(|x| x.list.id == list.id) {
            x.done = Some(r.map_err(|e| format!("没有存下，原来的都没有变：{}", e.message)));
        }
        g.changed.notify_all();
        match ok {
            true => Answer::text(200, "存好了"),
            false => Answer::text(409, "没有存下"),
        }
    }

    /// **存值**：值、登记、模型服务、配置、收据一起成，有一样不成都不留下。
    fn store_given(
        &self,
        who: &DeviceKey,
        l: &List,
        take: &Take,
        v: &Values,
    ) -> CommandResult<Option<String>> {
        let given: BTreeMap<_, _> = v.values.iter().map(|(i, v)| (*i, v)).collect();
        let wanted: BTreeSet<_> = take.secrets.iter().map(|x| x.item).collect();
        if given.len() != v.values.len() || !given.keys().copied().eq(wanted.iter().copied()) {
            return Err(invalid("给来的和同意的对不上"));
        }
        let all: Vec<_> = (take.secrets.iter())
            .map(|t| GivenValue {
                title: &t.title,
                site: &l.secrets[t.item].site,
                replace: t.replace.as_deref(),
                value: given[&t.item],
            })
            .collect();
        let mut new = vec![];
        let notice = self.save_given(&all, |tx, ids| {
            // 等的时候可能移除了它，或改了这一台的模型服务
            if let Err(why) = may_share(tx, who)? {
                return Ok(Err(invalid(why)));
            }
            if let Err(e) = take.check(tx, l)? {
                return Ok(Err(e));
            }
            new = take.write(tx, l, ids)?;
            let (now, device) = (self.now(), who.to_string());
            tx.execute(
                "INSERT INTO taken_gifts(gift, device, time) VALUES(?1, ?2, ?3)",
                params![l.id, device, now],
            )?;
            note(
                tx,
                now,
                "secrets.taken",
                json!({"device": who, "gift": l.id, "secrets": ids, "services": new}),
            )?;
            Ok(Ok(()))
        })?;
        for id in new {
            self.model_lists.lock().unwrap().remove(&id);
        }
        Ok(notice)
    }

    /// 那台没听到答复，来问存好了没有。没有存的从此不收：它会记着可能给过，晚到的值不能又存下。
    pub(super) fn hear_state(&self, who: &DeviceKey, body: &[u8]) -> Answer {
        let Ok(w) = serde_json::from_slice::<Which>(body) else {
            return Answer::text(400, "看不懂");
        };
        let g = &self.linking.giving;
        let _one = g.storing();
        let Ok(stored) = self.took(who, &w.id) else {
            return Answer::text(503, "查不了");
        };
        if !stored {
            let mut s = g.state();
            if s.inn.get(who).is_some_and(|x| x.list.id == w.id) {
                s.inn.remove(who);
            }
            g.changed.notify_all();
        }
        Answer::bytes(json_of(&Stored { stored }))
    }

    /// 用户不要那台给的这一份。
    pub(crate) fn decline_secrets(&self, device: &DeviceKey, sum: &str) -> CommandResult<()> {
        let mut s = self.linking.giving.state();
        match s.inn.get(device).filter(|x| x.sum == sum) {
            None => Err(stale(GONE)),
            Some(x) if x.take.is_some() => Err(not_ready("已经同意了，正在等它给过来")),
            Some(_) => {
                s.inn.remove(device);
                Ok(())
            }
        }
    }

    // ---------- 给用户看 ----------

    pub(crate) fn giving_info(&self) -> CommandResult<GivingInfo> {
        let secrets = self.list_secrets()?;
        let (services, configs) = (self.model_services()?, self.model_configs()?);
        let devices = self.devices()?;
        let to = self.store.tx(|tx| {
            (devices.iter().filter(|d| d.mine))
                .map(|d| {
                    let may = may_share(tx, &d.key)?;
                    Ok(CanGiveTo {
                        device: d.key,
                        name: d.name.clone(),
                        exposed: may.as_ref().is_ok_and(|(_, helps)| *helps),
                        why_not: may.err().map(Into::into),
                    })
                })
                .collect::<DbResult<Vec<_>>>()
        })?;
        let named = |key: &DeviceKey| {
            let d = devices.iter().find(|d| d.key == *key);
            d.map(|d| d.name.clone())
        };
        let mut apps = BTreeMap::new();
        for a in self.apps()? {
            let c = a.active.or(a.pending.map(|p| p.config));
            let p = c
                .map(|c| self.package(&a.app, c.version))
                .transpose()?
                .flatten();
            apps.insert(a.app.clone(), p.map_or(a.app, |(p, _)| p.manifest.name));
        }
        let (giving, mut offered) = {
            let mut s = self.linking.giving.state();
            let now = Instant::now();
            s.inn.retain(|_, x| x.take.is_some() || now < x.until);
            let giving: Vec<_> = (s.out.iter())
                .filter_map(|(key, o)| {
                    Some(GivingTo {
                        device: *key,
                        name: named(key)?,
                        titles: o.titles.clone(),
                        now: o.shown(now),
                    })
                })
                .collect();
            let offered: Vec<_> = (s.inn.iter())
                .filter_map(|(key, x)| {
                    let same = |i: usize| {
                        let l = &x.list;
                        // 同名、同一个网站的，和同一个地址的模型服务在用的
                        let used: Vec<_> = (l.services.iter())
                            .filter(|s| s.secret == Some(i))
                            .flat_map(|s| services.values().filter(|x| x.base_url == s.base_url))
                            .filter_map(|x| x.secret.clone())
                            .collect();
                        let g = &l.secrets[i];
                        (secrets.iter())
                            .filter(|s| s.spec.address.is_none() && s.mail.is_none())
                            .filter(|s| s.spec.send_to == g.site)
                            .filter(|s| s.spec.title == g.title || used.contains(&s.id))
                            .map(|s| SameSecret {
                                id: s.id.clone(),
                                title: s.spec.title.clone(),
                                apps: (s.used_by.iter())
                                    .map(|a| apps.get(a).unwrap_or(a).clone())
                                    .collect(),
                                services: s.services.clone(),
                            })
                            .collect()
                    };
                    Some(Offered {
                        device: *key,
                        name: named(key)?,
                        checksum: x.sum.clone(),
                        time: x.time,
                        seconds: x.until.saturating_duration_since(now).as_secs(),
                        taking: x.take.is_some(),
                        secrets: (x.list.secrets.iter().enumerate())
                            .map(|(i, s)| OfferedSecret {
                                title: s.title.clone(),
                                site: s.site.clone(),
                                same: same(i),
                            })
                            .collect(),
                        services: (x.list.services.iter())
                            .map(|s| s.shown(&services))
                            .collect(),
                        configs: (x.list.configs.iter())
                            .map(|c| OfferedConfig {
                                title: c.title.clone(),
                                service: c.service,
                                model: c.model.clone(),
                                params: c.params.clone(),
                            })
                            .collect(),
                        can_be_default: configs.is_empty(),
                    })
                })
                .collect();
            (giving, offered)
        };
        offered.sort_by_key(|x| x.time);
        Ok(GivingInfo {
            given: self.given(&devices)?,
            services: (services.iter())
                .map(|(id, s)| CanGiveService {
                    id: id.clone(),
                    title: s.title.clone(),
                    base_url: s.base_url.clone(),
                    secret: s.secret.clone(),
                    local: s.is_local(),
                })
                .collect(),
            configs: (configs.into_iter())
                .map(|(id, c)| CanGiveConfig {
                    id,
                    title: c.title,
                    service: c.service,
                    model: c.model,
                })
                .collect(),
            secrets: (secrets.into_iter())
                .filter(|s| s.spec.address.is_none() && s.mail.is_none() && !s.missing)
                .map(|s| CanGiveSecret {
                    id: s.id,
                    title: s.spec.title,
                    site: s.spec.send_to,
                })
                .collect(),
            to,
            giving,
            offered,
            store: self.secret_store()?,
        })
    }

    /// 给过的，同一台、同一条只写最近一次。
    fn given(&self, devices: &[Device]) -> DbResult<Vec<Given>> {
        let all: Vec<Given> = self.store.tx(|tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT device, name, secret, title, site, time, stored, changed, lost IS NOT NULL
                 FROM given_secrets ORDER BY time DESC, secret",
            )?;
            let mut rows = stmt.query([])?;
            let mut all = vec![];
            while let Some(r) = rows.next()? {
                let Ok(device) = r.get::<_, String>(0)?.parse() else {
                    continue;
                };
                all.push(Given {
                    device,
                    name: r.get(1)?,
                    secret: r.get(2)?,
                    title: Some(r.get(3)?).filter(|t: &String| !t.is_empty()),
                    site: r.get(4)?,
                    time: r.get(5)?,
                    stored: r.get(6)?,
                    changed: r.get(7)?,
                    lost: r.get(8)?,
                });
            }
            Ok(all)
        })?;
        let mut out: Vec<Given> = vec![];
        for mut g in all {
            if let Some(d) = devices.iter().find(|d| d.key == g.device) {
                g.name.clone_from(&d.name);
            }
            let same =
                |x: &&mut Given| (x.device, &x.secret, &x.site) == (g.device, &g.secret, &g.site);
            match out.iter_mut().find(same) {
                Some(x) => {
                    x.stored |= g.stored;
                    x.lost |= g.lost;
                }
                None => out.push(g),
            }
        }
        Ok(out)
    }

    /// 首页写的：几台要给这一台密钥，移除了的设备手里还有几条要换掉。
    pub(crate) fn giving_count(&self) -> DbResult<(usize, usize)> {
        let waiting = {
            let s = self.linking.giving.state();
            let now = Instant::now();
            (s.inn.values())
                .filter(|x| x.take.is_none() && now < x.until)
                .count()
        };
        let lost = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT COUNT(*) FROM (SELECT DISTINCT device, secret, site FROM given_secrets WHERE lost IS NOT NULL)",
            )?
            .query_row([], |r| r.get::<_, i64>(0))
        })?;
        Ok((waiting, lost as usize))
    }

    /// 用户去网站上换过了：不用再提醒。只有移除了的那台的才能点掉。
    pub(crate) fn forget_given(&self, device: &DeviceKey, secret: &str) -> CommandResult<()> {
        let n = self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM given_secrets WHERE device = ?1 AND secret = ?2 AND lost IS NOT NULL",
                params![device.to_string(), secret],
            )
        })?;
        match n {
            0 => Err(stale("已经点过了，请刷新再看")),
            _ => Ok(()),
        }
    }

    /// 移除了一台，给过它密钥的话提醒去换。
    pub(crate) fn notify_lost(&self, device: &DeviceKey, name: &str) -> DbResult<()> {
        let sites: Vec<String> = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT DISTINCT site FROM given_secrets WHERE device = ?1 AND lost IS NOT NULL ORDER BY site",
            )?
            .query_map([device.to_string()], |r| r.get(0))?
            .collect()
        })?;
        if sites.is_empty() {
            return Ok(());
        }
        let more = if sites.len() > 5 { "等" } else { "" };
        let title = format!("“{name}”手里还有你给的密钥");
        let body = format!(
            "移除不能把它们删掉。到这些网站换成新的：{}{more}",
            sites[..sites.len().min(5)].join("、")
        );
        self.notify(SYSTEM, &title, &body, "devices");
        Ok(())
    }
}

impl Out {
    fn shown(&self, now: Instant) -> GivingNow {
        match &self.now {
            Now::Telling => GivingNow::Telling,
            Now::Waiting if now >= self.until => GivingNow::Void {
                why: "过了十分钟，那台没有同意".into(),
            },
            Now::Waiting => GivingNow::Waiting {
                seconds: (self.until - now).as_secs(),
            },
            Now::Sending => GivingNow::Sending,
            Now::Given => GivingNow::Given,
            Now::Unknown => GivingNow::Unknown,
            Now::NotStored => GivingNow::NotStored,
            Now::Void(why) => GivingNow::Void { why: why.clone() },
        }
    }
}

impl ListService {
    fn shown(&self, all: &BTreeMap<String, ModelService>) -> OfferedService {
        let m = self.service(self.title.clone(), None, DAILY_COST, DAILY_CALLS);
        let site = m.site().unwrap_or_default();
        OfferedService {
            title: self.title.clone(),
            base_url: self.base_url.clone(),
            usual: USUAL.contains(&&*site),
            site,
            secret: self.secret,
            unit: self.unit.clone(),
            prices: self.prices.len(),
            local: m.is_local(),
            same: (all.iter())
                .find(|(_, s)| s.base_url == self.base_url)
                .map(|(id, s)| SameService {
                    id: id.clone(),
                    title: s.title.clone(),
                }),
            daily_cost: DAILY_COST,
            daily_calls: DAILY_CALLS,
        }
    }
}
