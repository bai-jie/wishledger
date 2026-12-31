//! 用户配置的模型：模型服务、模型配置，和哪个用途用哪套配置。
//!
//! 应用只说明自己有哪些用途（清单的 `llm_uses`），用户决定每个用途用哪套配置。
//! 查找顺序：用途 → 应用 → 默认。真正发请求在 `model_call.rs`。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    capability::{IMAGE_CONTENT, to_value},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, ModelList, json_column},
    ledger::DbResult,
    llm::{LlmConfig, LlmUse},
    model_hints::ModelHint,
    secrets::{SecretValue, site_of},
    text::is_deceptive,
    types::RequestResult,
};

/// 审批、许愿的用途名，和都没选时用的。
pub const DEFAULT: &str = "default";
pub const APPROVAL: &str = "approval";
pub const WISH: &str = "wish";
/// 解释应用
pub const EXPLAIN: &str = "explain";
/// 审批和许愿可以选它：用外部命令（`wishledger models external`），不用模型服务
pub const COMMAND: &str = "command";

pub const DAY: i64 = 86_400_000;

/// 没有填花费单位时用的；外部命令报的花费也都是美元
pub const USD: &str = "美元";

/// 花了多少。不同单位的不能相加，也不换算。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cost {
    pub amount: f64,
    /// 单位，如 `美元`
    pub unit: String,
    /// 对方没有报告，按单价估算的；几次的总数里只要有一次是估算的就算
    pub estimated: bool,
    /// 只知道一部分，实际不止这些
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// 一次花费最多算多少，与每天的上限能填的最大值相同；更大的多半是对方写错了，当作没有报告。
const MAX_COST: f64 = 1_000_000.0;

/// 合理的花费数字：别处把许多次加起来时也不会变成无穷大。
pub fn sane_cost(c: f64) -> Option<f64> {
    (0.0..=MAX_COST).contains(&c).then_some(c)
}

impl Cost {
    pub fn usd(amount: f64) -> Self {
        Self {
            amount,
            unit: USD.into(),
            estimated: false,
            partial: false,
        }
    }

    /// 单位要相同
    pub(crate) fn plus(mut self, other: &Cost) -> Self {
        debug_assert_eq!(self.unit, other.unit);
        self.amount += other.amount;
        self.estimated |= other.estimated;
        self.partial |= other.partial;
        self
    }
}

/// 加进总数，每种单位一项。
pub fn add_cost(all: &mut Vec<Cost>, c: Cost) {
    match all.iter_mut().find(|x| x.unit == c.unit) {
        Some(x) => *x = c.plus(x),
        None => all.push(c),
    }
}

/// 单价：每百万词元多少，单位是模型服务的花费单位。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    /// 含思考
    pub output: f64,
}

impl Price {
    pub fn is_valid(&self) -> bool {
        let ok = |n: f64| (0.0..=1_000_000.0).contains(&n);
        ok(self.input) && ok(self.output)
    }

    pub fn of(&self, input: u64, output: u64) -> f64 {
        (input as f64 * self.input + output as f64 * self.output) / 1e6
    }
}

/// 模型服务：一个兼容 OpenAI 格式的接口。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelService {
    /// 给人看的名称；空着就用网站
    #[serde(default)]
    pub title: String,
    /// 接口地址，后面接 `/chat/completions`，如 `https://api.example.com/v1`
    pub base_url: String,
    /// 密钥库里的名字；本机的服务可以不要
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// 花费单位。接口只报数字，不报单位，以这里填的为准
    #[serde(default = "default_unit")]
    pub unit: String,
    /// 24 小时内最多花多少，单位是 `unit`。对方不报告花费、也没有填单价时不起作用，靠 `daily_calls`
    #[serde(default = "default_cost")]
    pub daily_cost: f64,
    /// 24 小时内最多请求几次
    #[serde(default = "default_calls")]
    pub daily_calls: u32,
    /// 对方不报告花费时用来估算：模型的名字 → 单价。用 `set_model_price` 改，在 `set_model_service` 里写的不算
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prices: BTreeMap<String, Price>,
}

fn default_unit() -> String {
    USD.into()
}
fn default_cost() -> f64 {
    1.0
}
fn default_calls() -> u32 {
    1000
}

/// 发给模型的参数。没写的由模型服务决定。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelParams {
    /// 思考强度，如 `none`、`low`、`high`；有哪些看模型
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 0 到 2：越低越稳定，越高越多变
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// 0 到 1，一般不用动
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// 其他参数，原样发给模型服务
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub other: Map<String, Value>,
}

/// 模型配置：一套模型和参数，可以给许多用途共用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    /// 给人看的名称，如“快速”；空着就用模型的名字
    #[serde(default)]
    pub title: String,
    pub service: String,
    /// 模型在模型服务里的名字
    pub model: String,
    #[serde(default)]
    pub params: ModelParams,
}

/// 最近 24 小时用了多少。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    pub calls: u32,
    /// 每种单位一项，最近用的在前；不含不知道花费的
    pub costs: Vec<Cost>,
    /// 不知道花费，或只知道一部分的次数：对方没有报告，也没有填单价
    pub unknown_cost: u32,
    pub failed: u32,
    /// 成功的平均用时
    pub average_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ServiceInfo {
    pub id: String,
    #[serde(flatten)]
    pub service: ModelService,
    /// 在这台电脑或本地网络里：内容不会发到外网
    pub local: bool,
    /// 用不了的原因，如密钥没了
    pub problem: Option<String>,
    pub usage: Usage,
    /// 刚存完时要告诉用户的话，见 `SecretInfo::notice`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigInfo {
    pub id: String,
    #[serde(flatten)]
    pub config: ModelConfig,
    /// 直接选了它的用途，写法见 `UseInfo::key`
    pub used_by: Vec<String>,
    pub usage: Usage,
}

/// 一个用途，和它现在用哪套配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UseInfo {
    /// `default`、`approval`、`wish`、`explain`、`app:应用` 或 `app:应用/用途`
    pub key: String,
    /// 给人看的说法
    pub title: String,
    pub app: Option<String>,
    /// 直接选的；没有表示跟着上一级
    pub chosen: Option<String>,
    /// 实际用的；`command` 表示外部命令，没有表示还没设置模型
    pub config: Option<String>,
    /// 应用有看图片的权限，可能把图片发给它
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub images: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelsInfo {
    pub services: Vec<ServiceInfo>,
    pub configs: Vec<ConfigInfo>,
    pub uses: Vec<UseInfo>,
}

/// 模型服务列出的一个模型。除了名字，其余对方不一定给。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListedModel {
    pub id: String,
    pub name: Option<String>,
    /// 支持的参数；不知道则为空
    pub params: Option<Vec<String>>,
    /// 能选的思考强度；不知道则为空
    pub efforts: Option<Vec<String>>,
    /// 对方说的单价
    pub price: Option<Price>,
    /// 发出去的和写的加起来最多多少词元；不知道则为空
    pub context: Option<u64>,
    /// 一次最多写多少词元；不知道则为空
    pub max_output: Option<u64>,
    /// 能不能看图片；不知道就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<bool>,
    /// 适不适合写应用
    pub hints: Vec<ModelHint>,
    /// 对方说缓存着的输入按单价的几成算（0～1）；只用来估算花费，不给界面
    #[serde(skip)]
    pub cached: Option<f64>,
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}
fn invalid(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::Invalid, m)
}
fn not_found(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::NotFound, m)
}

fn label(what: &str, s: &str, max: usize) -> CommandResult<String> {
    let s = s.trim();
    if s.chars().count() > max || s.chars().any(is_deceptive) {
        return Err(invalid(format!("{what}太长，或含有换行等控制字符")));
    }
    Ok(s.into())
}

/// 花费单位：写法不同的美元当成同一个。
pub fn unit(s: &str) -> CommandResult<String> {
    let s = label("花费单位", s, 20)?;
    if s.chars().any(|c| c.is_numeric()) {
        return Err(invalid("花费单位里不能有数字"));
    }
    let usd = ["", "$", "us$", "usd", "美金", "美元"];
    Ok(match usd.contains(&s.to_lowercase().as_str()) {
        true => USD.into(),
        false => s,
    })
}

/// 这台电脑或本地网络。
fn is_local(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        None => false,
    }
}

impl ModelService {
    pub fn url(&self) -> Result<url::Url, String> {
        let u = url::Url::parse(&self.base_url).map_err(|_| "接口地址不是有效的网址")?;
        let ok = u.scheme() == "https" || (u.scheme() == "http" && is_local(&u));
        if !ok {
            return Err("接口地址要用 https；只有这台电脑或本地网络里的可以用 http".into());
        }
        if !u.username().is_empty()
            || u.password().is_some()
            || u.query().is_some()
            || u.fragment().is_some()
        {
            return Err("接口地址里不能有用户名、密码、? 或 #；密钥另外填".into());
        }
        Ok(u)
    }

    pub fn is_local(&self) -> bool {
        self.url().is_ok_and(|u| is_local(&u))
    }

    /// 告诉用户内容会发给谁：名称、网站（没起名字时只说一次），在不在本机。
    pub fn spoken(&self, site: &str) -> String {
        let who = match self.title == site {
            true => format!("模型服务 {site}"),
            false => format!("模型服务“{}”（{site}）", self.title),
        };
        match self.is_local() {
            true => format!("{who}，它在本机或本地网络，也可能再转发到别处"),
            false => format!("{who}，可能产生费用"),
        }
    }

    pub fn site(&self) -> Result<String, String> {
        site_of(&self.url()?).ok_or("接口地址不是有效的网址".into())
    }

    fn check(&mut self) -> CommandResult<()> {
        let base = self.base_url.trim().trim_end_matches('/');
        // 从文档里复制来的常带着最后一段
        self.base_url = base
            .strip_suffix("/chat/completions")
            .unwrap_or(base)
            .to_string();
        let site = self.site().map_err(invalid)?;
        self.title = label("名称", &self.title, 100)?;
        if self.title.is_empty() {
            self.title = site;
        }
        self.unit = unit(&self.unit)?;
        let max = if self.unit == USD { 1000 } else { 1_000_000 };
        if !(0.0..=max as f64).contains(&self.daily_cost) {
            return Err(invalid(format!(
                "每天的花费上限要在 0 到 {max} {}之间",
                self.unit
            )));
        }
        if !(1..=100_000).contains(&self.daily_calls) {
            return Err(invalid("每天的次数上限要在 1 到 100000 之间"));
        }
        Ok(())
    }
}

/// 由系统决定、不能写进 `other` 的参数。
const SYSTEM_PARAMS: &[&str] = &[
    "model",
    "models",
    "messages",
    "prompt",
    "stream",
    "stream_options",
    "response_format",
    "tools",
    "tool_choice",
    "functions",
    "function_call",
    "n",
    "plugins",
];

impl ModelParams {
    fn check(&self) -> Result<(), String> {
        if let Some(e) = &self.effort
            && (e.is_empty() || e.len() > 32 || !e.bytes().all(|b| b.is_ascii_lowercase()))
        {
            return Err(format!("思考强度 {e:?} 不合格"));
        }
        let range = |name: &str, v: Option<f64>, max: f64| match v {
            Some(v) if !(0.0..=max).contains(&v) => Err(format!("{name} 要在 0 到 {max} 之间")),
            _ => Ok(()),
        };
        range("temperature", self.temperature, 2.0)?;
        range("top_p", self.top_p, 1.0)?;
        for k in self.other.keys() {
            let shown = match k.as_str() {
                "reasoning" | "reasoning_effort" => Some("effort（思考强度）"),
                "temperature" => Some("temperature"),
                "top_p" => Some("top_p"),
                _ => None,
            };
            if let Some(s) = shown {
                return Err(format!("{k} 请填在 {s} 里，不要写在其他参数里"));
            }
            if SYSTEM_PARAMS.contains(&k.as_str()) {
                return Err(format!("参数 {k} 由系统决定，不能改"));
            }
        }
        if to_value(&self.other).to_string().len() > 10_000 {
            return Err("其他参数太长".into());
        }
        Ok(())
    }

    /// 写错的名字对方多半不报错，也不起作用，所以按模型列表核对。
    fn check_with(&self, m: &ListedModel) -> Result<(), String> {
        if let (Some(e), Some(all)) = (&self.effort, &m.efforts)
            && !all.contains(e)
        {
            return Err(format!("{} 的思考强度只能是：{}", m.id, all.join("、")));
        }
        let Some(known) = &m.params else {
            return Ok(());
        };
        let has = |p: &str| known.iter().any(|k| k == p);
        let own = [
            ("temperature", self.temperature.is_some()),
            ("top_p", self.top_p.is_some()),
        ];
        let used = (own.iter().filter(|(_, set)| *set).map(|(k, _)| *k))
            .chain(self.other.keys().map(String::as_str));
        for k in used {
            if !has(k) {
                return Err(format!("{} 不支持参数 {k}", m.id));
            }
        }
        if self.effort.is_some() && !has("reasoning") && !has("reasoning_effort") {
            return Err(format!("{} 不能选思考强度", m.id));
        }
        Ok(())
    }

    /// 写进请求。
    pub fn write(&self, body: &mut Value) {
        for (k, v) in &self.other {
            body[k] = v.clone();
        }
        if let Some(e) = &self.effort {
            body["reasoning_effort"] = json!(e);
        }
        if let Some(t) = self.temperature {
            body["temperature"] = json!(t);
        }
        if let Some(t) = self.top_p {
            body["top_p"] = json!(t);
        }
    }
}

fn use_key(what: LlmUse) -> &'static str {
    match what {
        LlmUse::Approval => APPROVAL,
        LlmUse::Wish => WISH,
    }
}

/// 选定的一套模型，和它的模型服务，同一时刻取出来的。告诉用户发给谁、核对、发送和
/// 记账都用这一份，中间不再按编号去读：设置改了也不会发到用户没看过的地方。
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// 模型配置的编号
    pub id: String,
    pub config: ModelConfig,
    /// 没有表示模型服务不在了
    pub service: Option<ModelService>,
}

impl Model {
    /// 会发给哪个网站；模型服务不在了是空的。
    pub fn site(&self) -> String {
        let s = self.service.as_ref();
        s.and_then(|s| s.site().ok()).unwrap_or_default()
    }

    /// 用户看过、批准过的是这些；变了就不是同一个。标题、单价只给人看，改了不算变。
    pub fn identity(&self) -> Value {
        json!({"config": self.id, "model": self.config.model, "params": self.config.params,
            "service": self.config.service,
            "base_url": self.service.as_ref().map(|s| &s.base_url)})
    }
}

/// 某个用途该用什么。
#[derive(Debug, Clone, PartialEq)]
pub enum Chosen {
    Model(Box<Model>),
    /// 外部命令；只有审批和许愿会得到它
    Command(LlmConfig),
}

impl Chosen {
    /// 见 `Model::identity`。
    pub fn identity(&self) -> Value {
        match self {
            Self::Model(m) => m.identity(),
            Self::Command(c) => json!(c.command),
        }
    }

    /// 会交给谁：网站，或外部命令的程序。
    pub fn to(&self) -> String {
        match self {
            Self::Model(m) => m.site(),
            Self::Command(c) => c.command.first().cloned().unwrap_or_default(),
        }
    }
}

/// 由名称或模型名得出编号，如 `deepseek-flash`；中文名称就用后备的。
fn new_id(from: &str, or: &str, taken: impl Fn(&str) -> bool) -> String {
    let slug = |s: &str| {
        let s: String = s
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let parts: Vec<_> = s.split('-').filter(|p| !p.is_empty()).collect();
        parts.join("-").chars().take(50).collect::<String>()
    };
    let base = [slug(from), slug(or), "model".into()]
        .into_iter()
        .find(|s| !s.is_empty())
        .expect("最后一个不为空");
    (1..)
        .map(|n| match n {
            1 => base.clone(),
            n => format!("{base}-{n}"),
        })
        .find(|id| id != COMMAND && !taken(id))
        .expect("总有没用过的名字")
}

/// 一个模型服务最多填几个模型的单价
const MAX_PRICES: usize = 1000;

fn model_name(s: &str) -> CommandResult<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 200 || !s.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid("模型的名字不合格"));
    }
    Ok(s.into())
}

/// 别的设备给的模型服务（linking/giving.rs），照用户自己填时一样核对；单价也看。
pub(crate) fn check_given_service(s: &mut ModelService) -> CommandResult<()> {
    s.check()?;
    if s.prices.len() > MAX_PRICES || !s.prices.values().all(Price::is_valid) {
        return Err(invalid("模型服务的单价不合格"));
    }
    s.prices.keys().try_for_each(|m| model_name(m).map(|_| ()))
}

/// 别的设备给的模型配置。
pub(crate) fn check_given_config(c: &mut ModelConfig) -> CommandResult<()> {
    c.model = model_name(&c.model)?;
    c.title = label("名称", &c.title, 60)?;
    if c.title.is_empty() {
        c.title = c.model.clone();
    }
    c.params.check().map_err(invalid)
}

pub(crate) fn services_in(tx: &Transaction) -> DbResult<BTreeMap<String, ModelService>> {
    rows(tx, "model_services")
}

pub(crate) fn configs_in(tx: &Transaction) -> DbResult<BTreeMap<String, ModelConfig>> {
    rows(tx, "model_configs")
}

/// 新加一个核对过的模型服务，返回它的编号。
pub(crate) fn add_service(tx: &Transaction, s: &ModelService) -> DbResult<String> {
    let all = services_in(tx)?;
    let site = s.site().unwrap_or_default();
    let id = new_id(&s.title, &site, |id| all.contains_key(id));
    write_row(tx, "model_services", &id, s)?;
    Ok(id)
}

/// 新加一套核对过的模型配置；同一个模型、参数也一样的已经有了，就用那套。
pub(crate) fn add_config(tx: &Transaction, c: &ModelConfig) -> DbResult<String> {
    let all = configs_in(tx)?;
    let same =
        |x: &ModelConfig| (&x.service, &x.model, &x.params) == (&c.service, &c.model, &c.params);
    if let Some((id, _)) = all.iter().find(|(_, x)| same(x)) {
        return Ok(id.clone());
    }
    let id = new_id(&c.title, &c.model, |id| all.contains_key(id));
    write_row(tx, "model_configs", &id, c)?;
    Ok(id)
}

/// 没有另外选的用途都用这一套。
pub(crate) fn use_by_default(tx: &Transaction, id: &str) -> DbResult<()> {
    write_row(tx, "model_uses", DEFAULT, &id)
}

type Table<T> = BTreeMap<String, T>;

/// 一个应用声明的用途：用途 → 说明。
struct Declared {
    app: String,
    name: String,
    uses: Table<String>,
    /// 有看图片的权限
    images: bool,
}

fn write_row<T: Serialize>(tx: &Transaction, table: &str, id: &str, v: &T) -> DbResult<()> {
    tx.execute(
        &format!("INSERT OR REPLACE INTO {table}(id, body) VALUES(?1, ?2)"),
        params![id, to_value(v).to_string()],
    )
    .map(|_| ())
}

fn read_service(tx: &Transaction, id: &str) -> DbResult<Option<ModelService>> {
    tx.query_row("SELECT body FROM model_services WHERE id = ?1", [id], |r| {
        json_column(&r.get::<_, String>(0)?)
    })
    .optional()
}

fn model(tx: &Transaction, id: &str) -> DbResult<Option<Model>> {
    let Some(config) = rows::<ModelConfig>(tx, "model_configs")?.remove(id) else {
        return Ok(None);
    };
    Ok(Some(Model {
        id: id.into(),
        service: rows(tx, "model_services")?.remove(&config.service),
        config,
    }))
}

fn rows<T: serde::de::DeserializeOwned>(tx: &Transaction, name: &str) -> DbResult<Table<T>> {
    tx.prepare_cached(&format!("SELECT id, body FROM {name}"))?
        .query_map([], |r| {
            let body: String = r.get(1)?;
            Ok((r.get(0)?, json_column(&body)?))
        })?
        .collect()
}

impl Core {
    fn table<T: serde::de::DeserializeOwned>(&self, name: &str) -> DbResult<Table<T>> {
        self.store.tx(|tx| rows(tx, name))
    }

    /// 按顺序看这些用途，第一个选过的用哪套；`pick` 可以说不用模型配置。
    fn chosen(&self, keys: &[&str], pick: impl Fn(&str) -> bool) -> DbResult<Option<Model>> {
        self.store.tx(|tx| {
            let uses: Table<String> = rows(tx, "model_uses")?;
            let Some(id) = keys.iter().find_map(|k| uses.get(*k)).filter(|id| pick(id)) else {
                return Ok(None);
            };
            model(tx, id)
        })
    }

    /// 按编号取一套。
    pub fn model(&self, id: &str) -> DbResult<Option<Model>> {
        self.store.tx(|tx| model(tx, id))
    }

    /// 全部模型配置，连同各自的模型服务。
    pub fn all_models(&self) -> DbResult<BTreeMap<String, Model>> {
        self.store.tx(|tx| {
            let services: Table<ModelService> = rows(tx, "model_services")?;
            Ok(rows::<ModelConfig>(tx, "model_configs")?
                .into_iter()
                .map(|(id, config)| {
                    let service = services.get(&config.service).cloned();
                    let m = Model {
                        id: id.clone(),
                        config,
                        service,
                    };
                    (id, m)
                })
                .collect())
        })
    }

    fn put<T: Serialize>(&self, name: &str, id: &str, v: &T) -> DbResult<()> {
        self.store.tx(|tx| write_row(tx, name, id, v))
    }

    pub fn model_services(&self) -> DbResult<Table<ModelService>> {
        self.table("model_services")
    }

    pub fn model_configs(&self) -> DbResult<Table<ModelConfig>> {
        self.table("model_configs")
    }

    fn model_uses(&self) -> DbResult<Table<String>> {
        self.table("model_uses")
    }

    pub fn model_service(&self, id: &str) -> DbResult<Option<ModelService>> {
        Ok(self.model_services()?.remove(id))
    }

    /// 应用的一个用途用哪套配置；没有设置任何模型时为 None。
    pub fn model_for_app(&self, app: &str, what: &str) -> DbResult<Option<Model>> {
        let (own, all) = (format!("app:{app}/{what}"), format!("app:{app}"));
        self.chosen(&[&own, &all, DEFAULT], |_| true)
    }

    /// 审批或许愿用什么：自己选的 → 自己设过的外部命令 → 默认的模型配置 → 默认的外部命令。
    pub fn model_for_system(&self, what: LlmUse) -> DbResult<Chosen> {
        let key = use_key(what);
        let own_command = self.config::<Value>(what.key())?.is_some();
        let keys: &[&str] = if own_command { &[key] } else { &[key, DEFAULT] };
        Ok(match self.chosen(keys, |id| id != COMMAND)? {
            Some(m) => Chosen::Model(Box::new(m)),
            None => Chosen::Command(self.llm_config(what)?),
        })
    }

    /// 解释应用用哪套：单独选的 → 默认的；都没有时为 None。
    pub fn model_for_explaining(&self) -> DbResult<Option<Model>> {
        self.chosen(&[EXPLAIN, DEFAULT], |_| true)
    }

    /// 刚设置了外部命令：之前选的模型配置让位；恢复默认时，之前选的“外部命令”也去掉。
    pub(crate) fn prefer_command(&self, what: LlmUse, set: bool) -> DbResult<()> {
        let key = use_key(what);
        if set || self.model_uses()?.get(key).is_some_and(|c| c == COMMAND) {
            self.store
                .tx(|tx| tx.execute("DELETE FROM model_uses WHERE id = ?1", [key]))?;
        }
        Ok(())
    }

    pub fn set_model_service(
        &self,
        id: Option<String>,
        mut service: ModelService,
        key: Option<SecretValue>,
        change_unit: bool,
    ) -> CommandResult<ServiceInfo> {
        service.check()?;
        let site = service.site().map_err(invalid)?;
        let all = self.model_services()?;
        let id = match id {
            Some(id) if all.contains_key(&id) => id,
            Some(_) => return Err(not_found("没有这个模型服务")),
            None => new_id(&service.title, &site, |id| all.contains_key(id)),
        };
        if let Some(old) = all.get(&id)
            && old.unit != service.unit
            && !change_unit
        {
            return Err(invalid(format!(
                "花费单位从“{}”换成“{}”时，要按新单位重新填每天的上限，并写明 change_unit",
                old.unit, service.unit
            )));
        }
        let mut notice = None;
        if let Some(key) = key {
            // 同一个网站的那条就换成新的值，不要越存越多
            let old = match &service.secret {
                Some(s) => self
                    .secret(s)?
                    .filter(|x| x.send_to == site)
                    .map(|_| s.clone()),
                None => None,
            };
            let title = format!("{}的密钥", service.title);
            let saved = self.set_secret(old, title, &site, Some(key), false)?;
            service.secret = Some(saved.id);
            notice = saved.notice;
        }
        if let Some(s) = &service.secret {
            self.check_secret(s, &site, false)?.map_err(invalid)?;
        }
        // 单价以写进去的那一刻为准：期间可能又填了别的
        self.store.tx(|tx| {
            let old = read_service(tx, &id)?.filter(|old| old.unit == service.unit);
            // 换了单位，原来的单价就不对了
            service.prices = old.map(|old| old.prices).unwrap_or_default();
            write_row(tx, "model_services", &id, &service)
        })?;
        self.model_lists.lock().unwrap().remove(&id);
        let info = self.models_info()?.services;
        info.into_iter()
            .find(|s| s.id == id)
            .map(|s| ServiceInfo { notice, ..s })
            .ok_or(error(CommandErrorCode::Internal, "没有存进去"))
    }

    /// 填一个模型的单价；None 表示去掉。
    pub fn set_model_price(
        &self,
        id: &str,
        model: &str,
        price: Option<Price>,
    ) -> CommandResult<()> {
        let model = model_name(model)?;
        if price.is_some_and(|p| !p.is_valid()) {
            return Err(invalid("单价要在 0 到 1000000 之间"));
        }
        // 读和写在同一个事务里：同时填几个模型的不会互相盖掉
        self.store.tx(|tx| {
            let Some(mut service) = read_service(tx, id)? else {
                return Ok(Err(not_found("没有这个模型服务")));
            };
            match price {
                Some(p) => service.prices.insert(model, p),
                None => service.prices.remove(&model),
            };
            if service.prices.len() > MAX_PRICES {
                let m = format!("一个模型服务最多填 {MAX_PRICES} 个模型的单价");
                return Ok(Err(invalid(m)));
            }
            write_row(tx, "model_services", id, &service).map(Ok)
        })?
    }

    pub fn remove_model_service(&self, id: &str) -> CommandResult<()> {
        let used: Vec<_> = (self.model_configs()?.into_values())
            .filter(|c| c.service == id)
            .map(|c| c.title)
            .collect();
        if !used.is_empty() {
            return Err(invalid(format!(
                "这些模型配置还在用它，先删除或换掉：{}",
                used.join("、")
            )));
        }
        self.remove_row("model_services", id, "没有这个模型服务")
    }

    fn remove_row(&self, table: &str, id: &str, missing: &str) -> CommandResult<()> {
        let n = self
            .store
            .tx(|tx| tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [id]))?;
        match n {
            0 => Err(not_found(missing)),
            _ => Ok(()),
        }
    }

    /// 参数合不合格；没能按模型列表核对时，返回要告诉用户的话。
    pub(crate) fn check_params(
        c: &ModelConfig,
        list: impl FnOnce() -> RequestResult<ModelList>,
    ) -> CommandResult<Option<&'static str>> {
        c.params.check().map_err(invalid)?;
        Ok(match list() {
            Ok(list) => match list.iter().find(|m| m.id == c.model) {
                Some(m) => {
                    c.params.check_with(m).map_err(invalid)?;
                    None
                }
                None => Some("模型服务的列表里没有这个模型，名字和参数没有核对过"),
            },
            Err(_) => Some("模型服务没有给出模型列表，名字和参数没有核对过"),
        })
    }

    /// 新建或修改一套模型配置；修改对所有用它的用途都生效。返回它的编号，和没能核对的说明。
    pub fn set_model_config(
        &self,
        id: Option<String>,
        mut config: ModelConfig,
    ) -> CommandResult<(String, Option<String>)> {
        config.model = model_name(&config.model)?;
        config.title = label("名称", &config.title, 60)?;
        if config.title.is_empty() {
            config.title = config.model.clone();
        }
        if !self.model_services()?.contains_key(&config.service) {
            return Err(not_found("没有这个模型服务"));
        }
        let notice = Self::check_params(&config, || self.list_models(&config.service))?;
        let all = self.model_configs()?;
        let id = match id {
            Some(id) if all.contains_key(&id) => id,
            Some(_) => return Err(not_found("没有这套模型配置")),
            None => new_id(&config.title, &config.model, |id| all.contains_key(id)),
        };
        self.put("model_configs", &id, &config)?;
        // 第一套就是默认的
        if !self.model_uses()?.contains_key(DEFAULT) {
            self.put("model_uses", DEFAULT, &id)?;
        }
        Ok((id, notice.map(Into::into)))
    }

    /// 一个用途改用试过的一套：已有一样的就用那套，没有就另存。返回它的编号。
    pub(crate) fn use_tried(
        &self,
        key: &str,
        same: Option<String>,
        config: ModelConfig,
    ) -> CommandResult<String> {
        let id = match same {
            Some(id) => id,
            None => {
                let all = self.model_configs()?;
                let id = new_id(&config.title, &config.model, |id| all.contains_key(id));
                self.put("model_configs", &id, &config)?;
                id
            }
        };
        self.set_model_use(key, Some(&id))?;
        Ok(id)
    }

    /// 删除一套配置；还有用途选了它时要写 `replace_with`。
    pub fn remove_model_config(&self, id: &str, replace_with: Option<&str>) -> CommandResult<()> {
        let all = self.model_configs()?;
        if !all.contains_key(id) {
            return Err(not_found("没有这套模型配置"));
        }
        let used: Vec<_> = (self.model_uses()?.into_iter())
            .filter(|(_, c)| c == id)
            .map(|(k, _)| k)
            .collect();
        match replace_with {
            Some(r) if r == id || !all.contains_key(r) => {
                return Err(not_found("没有用来代替的那套模型配置"));
            }
            // 只剩这一套：删了就是不再用模型
            None if !used.is_empty() && all.len() > 1 => {
                return Err(invalid("还有用途在用它，要选另一套代替"));
            }
            _ => {}
        }
        for k in used {
            self.set_model_use(&k, replace_with)?;
        }
        self.remove_row("model_configs", id, "没有这套模型配置")
    }

    /// 一个用途用哪套配置；None 表示跟着上一级。
    pub fn set_model_use(&self, key: &str, config: Option<&str>) -> CommandResult<()> {
        let system = [APPROVAL, WISH].contains(&key);
        if key != DEFAULT && key != EXPLAIN && !system {
            let known = match key
                .strip_prefix("app:")
                .map(|k| k.split_once('/').unwrap_or((k, "")))
            {
                Some((app, "")) => self.app(app)?.is_some(),
                Some((app, what)) => self
                    .declared_uses()?
                    .iter()
                    .any(|d| d.app == app && d.uses.contains_key(what)),
                None => false,
            };
            if !known {
                return Err(not_found(format!("没有用途 {key}")));
            }
        }
        let Some(id) = config else {
            self.store
                .tx(|tx| tx.execute("DELETE FROM model_uses WHERE id = ?1", [key]))?;
            return Ok(());
        };
        if !(self.model_configs()?.contains_key(id) || (system && id == COMMAND)) {
            return Err(not_found("没有这套模型配置"));
        }
        self.put("model_uses", key, &id)?;
        Ok(())
    }

    /// 各应用（正在用的和待启用的版本）声明的用途。
    fn declared_uses(&self) -> DbResult<Vec<Declared>> {
        let mut out = vec![];
        for a in self.apps()? {
            let mut name = a.app.clone();
            let mut uses = BTreeMap::new();
            let mut images = false;
            let pending = a.pending.as_ref().map(|p| &p.config);
            for c in a.active.iter().chain(pending) {
                if let Some((p, _)) = self.package(&a.app, c.version)? {
                    name = p.manifest.name;
                    images |= p.manifest.permissions.contains_key(IMAGE_CONTENT);
                    uses.extend(p.manifest.llm_uses.into_iter().map(|(k, u)| (k, u.title)));
                }
            }
            if !uses.is_empty() {
                out.push(Declared {
                    app: a.app,
                    name,
                    uses,
                    images,
                });
            }
        }
        Ok(out)
    }

    pub fn models_info(&self) -> CommandResult<ModelsInfo> {
        let uses = self.model_uses()?;
        let mut out = vec![UseInfo {
            key: DEFAULT.into(),
            title: "默认".into(),
            app: None,
            chosen: uses.get(DEFAULT).cloned(),
            config: uses.get(DEFAULT).cloned(),
            images: false,
        }];
        for (key, what, title) in [
            (WISH, LlmUse::Wish, "许愿"),
            (APPROVAL, LlmUse::Approval, "帮你审批"),
        ] {
            out.push(UseInfo {
                key: key.into(),
                title: title.into(),
                app: None,
                chosen: uses.get(key).cloned(),
                config: Some(match self.model_for_system(what)? {
                    Chosen::Model(m) => m.id,
                    Chosen::Command(_) => COMMAND.into(),
                }),
                images: false,
            });
        }
        out.push(UseInfo {
            key: EXPLAIN.into(),
            title: "解释应用".into(),
            app: None,
            chosen: uses.get(EXPLAIN).cloned(),
            config: uses.get(EXPLAIN).or(uses.get(DEFAULT)).cloned(),
            images: false,
        });
        for Declared {
            app,
            name,
            uses: declared,
            images,
        } in self.declared_uses()?
        {
            let own = format!("app:{app}");
            let whole = uses.get(&own);
            out.push(UseInfo {
                key: own.clone(),
                title: name,
                app: Some(app.clone()),
                chosen: whole.cloned(),
                config: whole.or(uses.get(DEFAULT)).cloned(),
                images,
            });
            for (what, title) in declared {
                let key = format!("{own}/{what}");
                let chosen = uses.get(&key);
                out.push(UseInfo {
                    title,
                    app: Some(app.clone()),
                    chosen: chosen.cloned(),
                    config: chosen.or(whole).or(uses.get(DEFAULT)).cloned(),
                    images,
                    key,
                });
            }
        }
        let services = (self.model_services()?.into_iter())
            .map(|(id, service)| {
                let problem = match (&service.secret, service.site()) {
                    (Some(s), Ok(site)) => match self.check_secret(s, &site, false)? {
                        Ok(()) if self.secret_missing(s) => Some("密钥的值不见了，要重新填".into()),
                        r => r.err(),
                    },
                    (_, Err(e)) => Some(e),
                    _ => None,
                };
                Ok(ServiceInfo {
                    local: service.is_local(),
                    usage: self.model_usage("service", &id)?,
                    problem,
                    notice: None,
                    service,
                    id,
                })
            })
            .collect::<DbResult<_>>()?;
        let configs = (self.model_configs()?.into_iter())
            .map(|(id, config)| {
                Ok(ConfigInfo {
                    used_by: (uses.iter().filter(|(_, c)| **c == id))
                        .map(|(k, _)| k.clone())
                        .collect(),
                    usage: self.model_usage("config", &id)?,
                    config,
                    id,
                })
            })
            .collect::<DbResult<_>>()?;
        Ok(ModelsInfo {
            services,
            configs,
            uses: out,
        })
    }

    /// `by`：`service` 或 `config`。
    pub(crate) fn model_usage(&self, by: &'static str, id: &str) -> DbResult<Usage> {
        let since = self.steady_now()? - DAY;
        self.store.tx(|tx| usage_of(tx, by, id, since))
    }
}

/// 正在问的算次数，花费还不知道。
pub(crate) fn usage_of(tx: &Transaction, by: &str, id: &str, since: i64) -> DbResult<Usage> {
    let costs = tx
        .prepare_cached(&format!(
            "SELECT unit, SUM(cost), MAX(estimated), MAX(partial) FROM model_calls
             WHERE {by} = ?1 AND time > ?2 AND cost IS NOT NULL
             GROUP BY unit ORDER BY MAX(time) DESC"
        ))?
        .query_map(params![id, since], |r| {
            Ok(Cost {
                unit: r.get(0)?,
                amount: r.get(1)?,
                estimated: r.get(2)?,
                partial: r.get(3)?,
            })
        })?
        .collect::<DbResult<_>>()?;
    tx.query_row(
        &format!(
            "SELECT COUNT(*), COALESCE(SUM(NOT running AND (cost IS NULL OR partial)), 0),
               COALESCE(SUM(failed), 0),
               COALESCE(AVG(CASE WHEN failed OR running THEN NULL ELSE ms END), 0)
             FROM model_calls WHERE {by} = ?1 AND time > ?2"
        ),
        params![id, since],
        |r| {
            Ok(Usage {
                calls: r.get(0)?,
                costs,
                unknown_cost: r.get(1)?,
                failed: r.get(2)?,
                average_ms: r.get::<_, f64>(3)? as u64,
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(url: &str) -> ModelService {
        serde_json::from_value(json!({"base_url": url})).unwrap()
    }

    #[test]
    fn service_addresses() {
        for (url, local) in [
            ("https://api.example.com/v1", false),
            ("http://127.0.0.1:8080/managed/", true),
            ("http://localhost:11434/v1", true),
            ("http://192.168.1.5:8000", true),
            ("http://[::1]:80/v1", true),
        ] {
            let mut s = service(url);
            s.check().unwrap();
            assert_eq!(s.is_local(), local, "{url}");
            assert!(!s.base_url.ends_with('/'));
        }
        let mut s = service("https://api.example.com/v1/chat/completions/");
        s.check().unwrap();
        assert_eq!(s.base_url, "https://api.example.com/v1");
        for url in [
            "http://api.example.com/v1",
            "http://8.8.8.8/v1",
            "ftp://127.0.0.1/",
            "https://u:p@api.example.com/",
            "https://api.example.com/v1?key=1",
            "api.example.com",
        ] {
            assert!(service(url).check().is_err(), "{url}");
        }
    }

    #[test]
    fn params_are_checked() {
        let p = |v: Value| serde_json::from_value::<ModelParams>(v).unwrap();
        let ok = p(json!({"effort": "low", "temperature": 0.5, "other": {"seed": 1}}));
        assert!(ok.check().is_ok());
        let mut body = json!({});
        ok.write(&mut body);
        assert_eq!(
            body,
            json!({"seed": 1, "reasoning_effort": "low", "temperature": 0.5})
        );
        for bad in [
            json!({"temperature": 3}),
            json!({"top_p": 2}),
            json!({"effort": "a b"}),
            json!({"other": {"model": "x"}}),
            json!({"other": {"reasoning_effort": "low"}}),
        ] {
            assert!(p(bad.clone()).check().is_err(), "{bad}");
        }
        let m = ListedModel {
            id: "m".into(),
            name: None,
            params: Some(vec![
                "temperature".into(),
                "seed".into(),
                "reasoning".into(),
            ]),
            efforts: Some(vec!["none".into(), "low".into()]),
            price: None,
            context: None,
            max_output: None,
            images: None,
            hints: vec![],
            cached: None,
        };
        assert!(ok.check_with(&m).is_ok());
        for bad in [
            json!({"effort": "high"}),
            json!({"top_p": 1}),
            json!({"other": {"sede": 1}}),
        ] {
            assert!(p(bad.clone()).check_with(&m).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids() {
        let id = |a: &str, b: &str| new_id(a, b, |x| x == "fast");
        assert_eq!(id("Fast", ""), "fast-2");
        assert_eq!(id("快速", "deepseek/v4.1-flash"), "deepseek-v4-1-flash");
        assert_eq!(id("command", ""), "command-2");
        assert_eq!(id("快速", "中文"), "model");
    }
}
