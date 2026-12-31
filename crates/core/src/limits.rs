//! 限定：清单的 `limits` 里写明一条权限只能做什么，超出的一律拒绝。往网站提交的在这里，
//! 读取网页的在 `get.rs`，用同一套写法和匹配。
//!
//! 提交的照真正要发的样子写，只看真正要发的那一份（`Sent`，由 `builtin/net/send.rs` 给出），正文从要发的字节重新解析
//! （重复的名字算不合格），不听应用怎么说。没写进来的字段、参数、请求头都不能有。
//! 是不是用户刚操作的（`Sent::tapped`）只由 broker 说。
//! 用户选“以后都允许”时，规则里连同代入设置后的限定一起记（`LimitsNow`），变了就不算
//! （`within`）。

mod get;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::Error as _};
use serde_json::{Map, Number, Value, json};
use url::Url;

use crate::{
    capability::{self, SEND_HEADERS, SendMethod, to_value},
    core::LoadedApp,
    manifest::{ItemNow, Manifest, PermissionItem, ScopeItem, SettingKind, check_label},
    send_items::{Tree, tree},
    text::{is_deceptive, is_invisible},
};

pub use get::GetLimits;
pub(crate) use get::reading;

/// 一条权限只能做什么：往网站提交的写 `ways`，读取网页的写 `paths`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum LimitSpec {
    Send(SendLimits),
    Get(GetLimits),
}

/// 自己看是哪一种，写错时才说得清是哪里错。
impl<'de> Deserialize<'de> for LimitSpec {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match (v.get("ways").is_some(), v.get("paths").is_some()) {
            (true, false) => serde_json::from_value(v).map(Self::Send),
            (false, true) => serde_json::from_value(v).map(Self::Get),
            _ => return Err(D::Error::custom(WHICH)),
        }
        .map_err(D::Error::custom)
    }
}

/// 应用能往这里提交什么。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendLimits {
    /// 不写就是它自己运行时也能提交
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// 几种提交，合乎一种就行
    pub ways: Vec<SendWay>,
    /// 一次运行最多提交几次
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_run: Option<u32>,
}

/// 什么时候才提交。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// 只在用户刚在它的界面里操作时。它自己运行、别的应用请求它、重新运行都不算
    Action,
}

/// 一种提交，照真正要发的样子写。值里可以写 {"setting": 设置名}、{"any": …}、{"each": …}、{"optional": …}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendWay {
    /// 应用怎么叫这件事，如“新增一页”
    pub title: String,
    pub method: SendMethod,
    /// 如 "/repos/{repo}/issues/*"：`{repo}` 是用户填的设置，`*` 是会变的一段。整个网址由一项设置决定时不写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 网址里的参数
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub query: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, Value>,
    /// 正文：`json`、`form`、`text` 只写一个，没有正文就都不写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Value>,
}

/// 代入设置以后的限定。没填的设置留着原来的写法，什么也合不上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LimitsNow {
    Send(SendNow),
    Get(GetLimits),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendNow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    pub ways: Vec<WayNow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_run: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WayNow {
    pub way: SendWay,
    /// 正好是用户填的这个网址
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// 真正要发出的一份。
pub(crate) struct Sent<'a> {
    /// 用户刚操作引起的，见 `Broker::tapped`
    pub tapped: bool,
    pub method: SendMethod,
    /// 整个网址是密钥的没有
    pub url: Option<&'a Url>,
    /// 不含 Content-Type
    pub headers: Vec<(&'a str, &'a str)>,
    pub kind: Option<&'a str>,
    pub body: Option<&'a str>,
}

pub(crate) const OVER: &str = "超出清单里写的限定";
const WHICH: &str = "往网站提交的要写 ways，读取网页的要写 paths";
const NOT_TAPPED: &str = "只在用户操作时提交，这一次不是用户刚操作的";
const MAX_WAYS: usize = 10;
const MAX_RUN: u32 = 1000;
/// 限定写成 JSON 最多多少字节，一层套一层最多几层。
const MAX_BYTES: usize = 50_000;
const DEPTH: u32 = 16;
/// 路径里会变的一段最多几个字。
const SEGMENT: usize = 100;
const NAME: usize = 100;
/// 比较大小时不会算错的整数。
const MAX_NUMBER: f64 = 1e15;
const MARKS: [&str; 4] = ["setting", "any", "each", "optional"];

/// 一处能是什么样。
#[derive(Debug, Clone, PartialEq)]
enum Shape {
    Fixed(Value),
    Setting(String),
    Text { title: String, max: Option<u32> },
    Number { title: String, max: Option<f64> },
    Boolean { title: String },
    OneOf { title: String, of: Vec<Value> },
    Each { of: Box<Shape>, max: u32 },
    Optional(Box<Shape>),
    List(Vec<Shape>),
    Map(BTreeMap<String, Shape>),
}

fn check_name(s: &str) -> Result<(), String> {
    match s.is_empty() || s.trim() != s || s.chars().count() > NAME || s.chars().any(is_invisible) {
        true => Err(format!("字段名 {s:?} 是空的、太长，或有看不见的字符")),
        false => Ok(()),
    }
}

fn scalar(v: &Value) -> Result<Value, String> {
    match v {
        Value::Array(_) | Value::Object(_) => {
            Err("any 的列表里只能写文字、数字、true、null".into())
        }
        Value::String(s) if s.chars().any(|c| c != '\n' && is_deceptive(c)) => {
            Err(format!("写死的 {s:?} 里有看不见的字符"))
        }
        v => Ok(v.clone()),
    }
}

impl Shape {
    fn of(v: &Value, depth: u32) -> Result<Self, String> {
        if depth > DEPTH {
            return Err(format!("一层套一层超过 {DEPTH} 层"));
        }
        let o = match v {
            Value::Array(all) => {
                let all = all.iter().map(|v| Self::inside(v, depth));
                return Ok(Self::List(all.collect::<Result<_, _>>()?));
            }
            Value::Object(o) => o,
            v => return Ok(Self::Fixed(scalar(v)?)),
        };
        let Some(mark) = MARKS.iter().find(|m| o.contains_key(**m)) else {
            let one = |(k, v): (&String, &Value)| {
                check_name(k)?;
                Ok((k.clone(), Self::of(v, depth + 1)?))
            };
            return Ok(Self::Map(o.iter().map(one).collect::<Result<_, String>>()?));
        };
        Self::marked(mark, o, depth)
    }

    /// 不能是“有时不发”的地方。
    fn inside(v: &Value, depth: u32) -> Result<Self, String> {
        match Self::of(v, depth + 1)? {
            Self::Optional(_) => Err("optional 只能写在对象的字段上".into()),
            s => Ok(s),
        }
    }

    fn marked(mark: &str, o: &Map<String, Value>, depth: u32) -> Result<Self, String> {
        let known: &[&str] = match mark {
            "any" => &["any", "title", "max"],
            "each" => &["each", "max"],
            _ => &[mark],
        };
        if let Some(k) = o.keys().find(|k| !known.contains(&k.as_str())) {
            return Err(format!("{{\"{mark}\": …}} 里不能有 {k:?}"));
        }
        let whole = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
        let max = o.get("max");
        let count = |least: u32| match max.map(whole) {
            None => Ok(None),
            Some(Some(n)) if n >= least => Ok(Some(n)),
            Some(_) => Err(format!("max 要写 {least} 以上的整数")),
        };
        let v = &o[mark];
        match mark {
            "setting" => {
                let s = v.as_str().ok_or("setting 要写设置的名字")?;
                return Ok(Self::Setting(s.into()));
            }
            "optional" => return Ok(Self::Optional(Box::new(Self::inside(v, depth)?))),
            "each" => {
                return Ok(Self::Each {
                    of: Box::new(Self::inside(v, depth)?),
                    max: count(1)?.ok_or("each 要写 max：最多几项")?,
                });
            }
            _ => {}
        }
        let title = o.get("title").and_then(Value::as_str).unwrap_or_default();
        check_title("any 的 title", title)?;
        let title = title.to_string();
        Ok(match v {
            Value::Array(all) => {
                if all.is_empty() || all.len() > 50 || max.is_some() {
                    return Err("any 的列表要有 1 到 50 项，不写 max".into());
                }
                let of = all.iter().map(scalar).collect::<Result<_, _>>()?;
                Self::OneOf { title, of }
            }
            _ => match v.as_str() {
                Some("text") => Self::Text {
                    title,
                    max: count(1)?,
                },
                Some("number") => {
                    let max = max.map(|m| {
                        (m.as_f64().filter(|m| (0.0..=MAX_NUMBER).contains(m)))
                            .ok_or("数字的 max 要从 0 起，不能太大")
                    });
                    Self::Number {
                        title,
                        max: max.transpose()?,
                    }
                }
                Some("boolean") if max.is_none() => Self::Boolean { title },
                _ => {
                    return Err(format!(
                        "不认识 {{\"any\": {v}}}：写 \"text\"、\"number\"、\"boolean\"，或列出可以是哪几个"
                    ));
                }
            },
        })
    }

    /// 里面用到的设置。
    fn settings<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Self::Setting(s) => out.push(s),
            Self::Each { of, .. } | Self::Optional(of) => of.settings(out),
            Self::List(all) => all.iter().for_each(|s| s.settings(out)),
            Self::Map(all) => all.values().for_each(|s| s.settings(out)),
            _ => {}
        }
    }

    /// 每次都一样。
    fn is_fixed(&self) -> bool {
        match self {
            Self::Fixed(_) => true,
            Self::List(all) => all.iter().all(Self::is_fixed),
            Self::Map(all) => all.values().all(Self::is_fixed),
            _ => false,
        }
    }

    /// 会变的几处这一次写的是什么，放进 `out`；先要 `fits` 过。
    /// 有没有、有几个本身就说明了什么的，说不清，没有。
    fn varying(&self, v: &Tree, out: &mut Vec<String>) -> Option<()> {
        if self.is_fixed() {
            return Some(());
        }
        match (self, v) {
            (Self::Optional(s), v) if !s.is_fixed() => s.varying(v, out),
            (Self::Each { of, .. }, Tree::List(all)) if !of.is_fixed() => {
                all.iter().try_for_each(|v| of.varying(v, out))
            }
            (Self::List(want), Tree::List(all)) => {
                (want.iter().zip(all)).try_for_each(|(s, v)| s.varying(v, out))
            }
            (Self::Map(want), Tree::Map(all)) => {
                (all.iter()).try_for_each(|(k, v)| want.get(k)?.varying(v, out))
            }
            (Self::Text { .. } | Self::OneOf { .. }, Tree::Text(s)) => {
                out.push(s.clone());
                Some(())
            }
            (Self::Number { .. } | Self::OneOf { .. }, Tree::Number(n)) => {
                out.push(n.to_string());
                Some(())
            }
            _ => None,
        }
    }

    /// 只有数字比 `old` 小，别的都一样。去掉、加上一个数字也算变了。
    fn within(&self, old: &Self) -> bool {
        fn less<T: PartialOrd>(new: &Option<T>, old: &Option<T>) -> bool {
            match (new, old) {
                (None, None) => true,
                (Some(n), Some(o)) => n <= o,
                _ => false,
            }
        }
        match (self, old) {
            (Self::Text { title: a, max: m }, Self::Text { title: b, max: n }) => {
                a == b && less(m, n)
            }
            (Self::Number { title: a, max: m }, Self::Number { title: b, max: n }) => {
                a == b && less(m, n)
            }
            (Self::Each { of: a, max: m }, Self::Each { of: b, max: n }) => m <= n && a.within(b),
            (Self::Optional(a), Self::Optional(b)) => a.within(b),
            (Self::List(a), Self::List(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.within(b))
            }
            (Self::Map(a), Self::Map(b)) => {
                a.len() == b.len()
                    && (a.iter().zip(b)).all(|((k, a), (l, b))| k == l && a.within(b))
            }
            (a, b) => a == b,
        }
    }

    /// `at`：在哪里，给写应用的人看。`flat`：表单、参数、请求头，值都是文字。
    /// 说明里不带要发的内容，它会进账本。
    fn fits(&self, v: &Tree, at: &str, flat: bool) -> Result<(), String> {
        let wrong = |what: String| Err(format!("{at} {what}"));
        match (self, v) {
            (Self::Fixed(want), v) => match same(want, v) {
                true => Ok(()),
                false => wrong("和写死的不一样".into()),
            },
            (Self::Setting(s), _) => wrong(format!("要用设置 {s}，它还没有填，或填的不能用")),
            (Self::Text { max, .. }, Tree::Text(s)) => match max {
                Some(m) if s.chars().count() > *m as usize => wrong(format!("超过 {m} 个字")),
                _ => Ok(()),
            },
            (Self::Text { .. }, _) => wrong("要是文字".into()),
            (Self::Number { max, .. }, v) => {
                let n = match v {
                    Tree::Number(n) => n.as_f64(),
                    Tree::Text(s) if flat => plain_number(s),
                    _ => None,
                };
                match (n, max) {
                    (None, _) => wrong("要是数字".into()),
                    (Some(n), Some(m)) if !(0.0..=*m).contains(&n) => {
                        wrong(format!("要在 0 到 {m} 之间"))
                    }
                    _ => Ok(()),
                }
            }
            (Self::Boolean { .. }, Tree::Bool(_)) => Ok(()),
            (Self::Boolean { .. }, Tree::Text(s)) if flat && (s == "true" || s == "false") => {
                Ok(())
            }
            (Self::Boolean { .. }, _) => wrong("要是 true 或 false".into()),
            (Self::OneOf { of, .. }, v) => match of.iter().any(|x| same(x, v)) {
                true => Ok(()),
                false => wrong("不是列出的那几个".into()),
            },
            (Self::Optional(s), v) => s.fits(v, at, flat),
            (Self::Each { of, max }, Tree::List(all)) => {
                if all.len() > *max as usize {
                    return wrong(format!("超过 {max} 项"));
                }
                (all.iter().enumerate())
                    .try_for_each(|(i, v)| of.fits(v, &format!("{at}[{i}]"), flat))
            }
            (Self::List(want), Tree::List(all)) => {
                if all.len() != want.len() {
                    return wrong(format!("要正好 {} 项", want.len()));
                }
                (want.iter().zip(all).enumerate())
                    .try_for_each(|(i, (s, v))| s.fits(v, &format!("{at}[{i}]"), flat))
            }
            (Self::Each { .. } | Self::List(_), _) => wrong("要是数组".into()),
            (Self::Map(want), Tree::Map(all)) => {
                // `tree` 已经保证没有重复的名字
                for (k, v) in all {
                    let name: String = k.chars().take(NAME).collect();
                    match want.get(k) {
                        Some(s) => s.fits(v, &format!("{at}.{name}"), flat)?,
                        None => return wrong(format!("里的 {name:?} 没有写进限定")),
                    }
                }
                let gone = (want.iter()).find(|(k, s)| {
                    !matches!(s, Self::Optional(_)) && !all.iter().any(|(x, _)| x == *k)
                });
                match gone {
                    Some((k, _)) => wrong(format!("里少了 {k:?}")),
                    None => Ok(()),
                }
            }
            (Self::Map(_), _) => wrong("要是对象".into()),
        }
    }
}

/// 1 和 1.0 是同一个数；不同的大整数不能因为舍入算成一样。
fn same_number(a: &Number, b: &Number) -> bool {
    let whole = |n: &Number| {
        n.as_i64()
            .map(i128::from)
            .or(n.as_u64().map(i128::from))
            .or_else(|| {
                let f = n.as_f64()?;
                (f.fract() == 0.0 && f.abs() <= MAX_NUMBER).then_some(f as i128)
            })
    };
    match (whole(a), whole(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a.as_f64() == b.as_f64(),
        _ => false,
    }
}

fn same(want: &Value, v: &Tree) -> bool {
    match (want, v) {
        (Value::Null, Tree::Null) => true,
        (Value::Bool(a), Tree::Bool(b)) => a == b,
        (Value::String(a), Tree::Text(b)) => a == b,
        (Value::Number(a), Tree::Number(b)) => same_number(a, b),
        _ => false,
    }
}

/// 表单里的数字：只认最平常的写法。
fn plain_number(s: &str) -> Option<f64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (a, b) = digits.split_once('.').unwrap_or((digits, "0"));
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (s.len() <= 20 && ok(a) && ok(b)).then(|| s.parse().ok())?
}

/// 应用起的名字会放进系统说的话里，不能有引号。
fn check_title(what: &str, s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        return Err(format!("{what} 没有写"));
    }
    if s.contains(['“', '”', '"', '〔', '〕']) || s.chars().any(is_invisible) {
        return Err(format!("{what} 里不能有引号和看不见的字符"));
    }
    check_label(what, s, 40)
}

/// 路径拆成一段一段，还原编码。网站可能会另外解释的一律不认：
/// 空的一段、`.` 和 `..`、编码过的斜杠、编码两次的、分号。
fn segments(path: &str) -> Result<Vec<String>, String> {
    let rest = path.strip_prefix('/').ok_or("路径要以 / 开头")?;
    let all: Vec<&str> = rest.split('/').collect();
    let last = all.len() - 1;
    (all.into_iter().enumerate())
        .map(|(i, s)| {
            let s = decode(s).ok_or("路径里有解不开的编码")?;
            let odd = |c: char| matches!(c, '/' | '\\' | '%' | ';' | '?' | '#') || is_invisible(c);
            if s.is_empty() && i != last || s == "." || s == ".." || s.chars().any(odd) {
                return Err(
                    "路径里不能有空的一段、.、..，和编码过的斜杠、分号等特殊字符".to_string(),
                );
            }
            Ok(s)
        })
        .collect()
}

fn decode(s: &str) -> Option<String> {
    let mut out = vec![];
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        out.push(match c {
            b'%' => {
                let hex = |c: Option<u8>| (c? as char).to_digit(16);
                (hex(b.next())? * 16 + hex(b.next())?) as u8
            }
            c => c,
        });
    }
    String::from_utf8(out).ok()
}

fn encode(s: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    s.bytes()
        .map(|b| match plain(b) {
            true => (b as char).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect()
}

/// 路径里写成 `{repo}` 的一段是哪个设置。
fn setting_in(segment: &str) -> Option<&str> {
    segment.strip_prefix('{')?.strip_suffix('}')
}

/// 路径写得对不对；用到的设置放进 `used`。
fn check_path<'a>(path: &'a str, used: &mut Vec<&'a str>) -> Result<(), String> {
    segments(path)?;
    for s in path.split('/') {
        match setting_in(s) {
            Some(x) => used.push(x),
            None if s != "*" && s.contains(['*', '{', '}']) => {
                return Err("* 和 {设置名} 要占整整一段".into());
            }
            None => {}
        }
    }
    Ok(())
}

/// 路径代入设置；没填的、放进去会变成别的路径的留着原来的写法。
fn path_now(path: &str, get: &dyn Fn(&str) -> Option<String>) -> String {
    let one = |s: &str| {
        let value = setting_in(s).and_then(get)?;
        let parts: Vec<_> = value.split('/').map(encode).collect();
        let path = parts.join("/");
        let ok = !parts.iter().any(String::is_empty);
        (ok && segments(&format!("/{path}")).is_ok()).then_some(path)
    };
    let all = path.split('/').map(|s| one(s).unwrap_or(s.into()));
    all.collect::<Vec<_>>().join("/")
}

fn fits_path(want: &str, got: &str) -> Result<(), String> {
    let got = segments(got)?;
    let want: Vec<&str> = want.strip_prefix('/').unwrap_or(want).split('/').collect();
    let changing = |s: &str| {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~:@".contains(&b);
        !s.is_empty() && s.len() <= SEGMENT && s.bytes().all(plain)
    };
    if let Some(x) = want.iter().find_map(|s| setting_in(s)) {
        return Err(format!("路径要用设置 {x}，它还没有填，或填的不能用"));
    }
    let one = |(want, got): (&&str, &String)| match *want {
        "*" => changing(got),
        w => decode(w).as_ref() == Some(got),
    };
    match want.len() == got.len() && want.iter().zip(&got).all(one) {
        true => Ok(()),
        false => Err("路径和写的不一样".into()),
    }
}

/// 网址里的参数。写了两次、可能被当成两个参数的不认。
fn query_of(url: &Url) -> Result<Tree, String> {
    let raw = url.query().unwrap_or_default();
    if raw.contains(';') || raw.split('&').any(|s| decode(s).is_none()) {
        return Err("网址里的参数有分号，或解不开".into());
    }
    let all: Vec<_> = (url.query_pairs())
        .map(|(k, v)| (k.into_owned(), Tree::Text(v.into_owned())))
        .collect();
    unique(all).ok_or("网址里的参数写了两次".into())
}

fn unique(mut all: Vec<(String, Tree)>) -> Option<Tree> {
    all.sort_by(|a, b| a.0.cmp(&b.0));
    let twice = all.windows(2).any(|w| w[0].0 == w[1].0);
    (!twice).then_some(Tree::Map(all))
}

/// 表单、参数、请求头这样一层的。
fn flat(all: &BTreeMap<String, Value>) -> Result<Shape, String> {
    let one = |(k, v): (&String, &Value)| {
        check_name(k)?;
        let s = Shape::of(v, 0).map_err(|e| format!("{k}：{e}"))?;
        let inner = match &s {
            Shape::Optional(s) => s,
            s => s,
        };
        let text = |v: &Value| v.is_string();
        let ok = match inner {
            Shape::Fixed(v) => text(v),
            Shape::OneOf { of, .. } => of.iter().all(text),
            Shape::Each { .. } | Shape::List(_) | Shape::Map(_) => false,
            _ => true,
        };
        match ok {
            true => Ok((k.clone(), s)),
            false => Err(format!("{k}：这里的值都是文字，写死的也要写成文字")),
        }
    };
    Ok(Shape::Map(
        all.iter().map(one).collect::<Result<_, String>>()?,
    ))
}

impl SendWay {
    /// 正文是哪一种、能是什么样。
    fn body(&self) -> Result<Option<(&'static str, Shape)>, String> {
        Ok(match (&self.json, &self.form, &self.text) {
            (None, None, None) => None,
            (Some(v), None, None) => Some(("json", Shape::inside(v, 0)?)),
            (None, Some(f), None) => Some(("form", flat(f)?)),
            (None, None, Some(v)) => {
                let s = Shape::inside(v, 0)?;
                if !matches!(
                    s,
                    Shape::Fixed(Value::String(_)) | Shape::Setting(_) | Shape::Text { .. }
                ) {
                    return Err("text 要写文字、一项设置，或会变的文字".into());
                }
                Some(("text", s))
            }
            _ => return Err("json、form、text 只能写一个".into()),
        })
    }

    /// 各处能是什么样：参数、请求头、正文。
    fn shapes(&self) -> Result<Vec<(&'static str, Shape)>, String> {
        let at = |what: &str, e: String| format!("{what} 的 {e}");
        let mut out = vec![
            ("query", flat(&self.query).map_err(|e| at("query", e))?),
            (
                "headers",
                flat(&self.headers).map_err(|e| at("headers", e))?,
            ),
        ];
        out.extend(self.body().map_err(|e| format!("正文：{e}"))?);
        Ok(out)
    }

    fn validate(&self, m: &Manifest, whole_url: bool, address: bool) -> Result<(), String> {
        check_title("title", &self.title)?;
        let shapes = self.shapes()?;
        for h in self.headers.keys() {
            if !SEND_HEADERS.contains(&h.as_str()) {
                return Err(format!(
                    "headers 里不能写 {h:?}，只能写 {}；Content-Type 和密钥不用写",
                    SEND_HEADERS.join("、")
                ));
            }
        }
        if self.method == SendMethod::Delete && shapes.len() > 2 {
            return Err("DELETE 不能带正文".into());
        }
        let mut used = vec![];
        shapes.iter().for_each(|(_, s)| s.settings(&mut used));
        match &self.path {
            Some(_) if address => {
                return Err("整个网址是密钥，不写 path".into());
            }
            None if !self.query.is_empty() => {
                return Err(
                    "没有写 path 时不写 query：就是设置里填的那个网址，另外的参数写在 send_as 里"
                        .into(),
                );
            }
            None if !whole_url => {
                return Err("要写 path，如 \"/v1/pages\"".into());
            }
            None => {}
            Some(p) => check_path(p, &mut used).map_err(|e| format!("path：{e}"))?,
        }
        used_settings(m, &used)
    }

    /// 代入设置。
    fn now(&self, get: &dyn Fn(&str) -> Option<String>) -> Self {
        let value = |v: &Value| fill(v, get);
        let map = |m: &BTreeMap<String, Value>| -> BTreeMap<_, _> {
            m.iter().map(|(k, v)| (k.clone(), value(v))).collect()
        };
        Self {
            title: self.title.clone(),
            method: self.method,
            path: self.path.as_ref().map(|p| path_now(p, get)),
            query: map(&self.query),
            headers: map(&self.headers),
            json: self.json.as_ref().map(value),
            form: self.form.as_ref().map(map),
            text: self.text.as_ref().map(value),
        }
    }
}

fn used_settings(m: &Manifest, used: &[&str]) -> Result<(), String> {
    for x in used {
        match m.settings.get(*x) {
            None => return Err(format!("引用了不存在的设置 {x}")),
            Some(s) if s.kind == SettingKind::Secret => {
                return Err(format!("不能用密钥 {x}：密钥用 secret 带上"));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn fill(v: &Value, get: &dyn Fn(&str) -> Option<String>) -> Value {
    match v {
        Value::Array(all) => all.iter().map(|v| fill(v, get)).collect(),
        Value::Object(o) => match o.get("setting").and_then(Value::as_str) {
            Some(s) => get(s).map_or_else(|| v.clone(), Value::String),
            None => {
                let one = |(k, v): (&String, &Value)| match k.as_str() {
                    // 不是样子的一部分，不能当成别的写法
                    "any" | "title" if o.contains_key("any") => (k.clone(), v.clone()),
                    _ => (k.clone(), fill(v, get)),
                };
                Value::Object(o.iter().map(one).collect())
            }
        },
        v => v.clone(),
    }
}

fn check_size(l: &impl Serialize) -> Result<(), String> {
    match to_value(l).to_string().len() > MAX_BYTES {
        true => Err(format!("写成 JSON 超过 {} KB", MAX_BYTES / 1000)),
        false => Ok(()),
    }
}

impl LimitSpec {
    fn validate(&self, m: &Manifest, of: &PermissionItem) -> Result<(), String> {
        match (self, of.permission.as_str()) {
            (Self::Send(l), capability::SEND) => l.validate(m, of),
            (Self::Get(l), capability::GET) => l.validate(m),
            _ => Err(WHICH.into()),
        }
    }

    pub(crate) fn now(
        &self,
        of: &PermissionItem,
        settings: &BTreeMap<String, String>,
    ) -> LimitsNow {
        let get = |k: &str| settings.get(k).filter(|v| !v.is_empty()).cloned();
        match self {
            Self::Send(l) => LimitsNow::Send(l.now(of, &get)),
            Self::Get(l) => LimitsNow::Get(l.now(&get)),
        }
    }

    /// 用到的设置。
    pub(crate) fn uses(&self) -> Vec<String> {
        let (paths, shapes): (Vec<&String>, Vec<Shape>) = match self {
            Self::Send(l) => {
                let shapes = l.ways.iter().flat_map(|w| w.shapes().unwrap_or_default());
                let paths = l.ways.iter().filter_map(|w| w.path.as_ref());
                (paths.collect(), shapes.map(|(_, s)| s).collect())
            }
            Self::Get(l) => (l.paths.iter().collect(), l.shape().into_iter().collect()),
        };
        let mut out: Vec<_> = (paths.iter())
            .flat_map(|p| p.split('/'))
            .filter_map(setting_in)
            .collect();
        shapes.iter().for_each(|s| s.settings(&mut out));
        out.into_iter().map(String::from).collect()
    }

    /// 一次运行最多提交几次。
    pub(crate) fn per_run(&self) -> Option<u32> {
        match self {
            Self::Send(l) => l.per_run,
            Self::Get(_) => None,
        }
    }
}

impl SendLimits {
    fn validate(&self, m: &Manifest, of: &PermissionItem) -> Result<(), String> {
        if self.when.is_some() && m.ui.is_none() {
            return Err("when 写了 \"action\"，就要有界面（ui）让用户操作".into());
        }
        if self.ways.is_empty() || self.ways.len() > MAX_WAYS {
            return Err(format!("ways 要有 1 到 {MAX_WAYS} 种"));
        }
        if self.per_run.is_some_and(|n| n == 0 || n > MAX_RUN) {
            return Err(format!("per_run 要写 1 到 {MAX_RUN}"));
        }
        check_size(self)?;
        let setting = match &of.item {
            Some(ScopeItem::Setting { setting }) => m.settings.get(setting),
            _ => None,
        };
        let address = setting.is_some_and(|s| s.kind == SettingKind::Secret);
        let url = setting.is_some_and(|s| s.kind == SettingKind::Url);
        for w in &self.ways {
            (w.validate(m, address || url, address)).map_err(|e| format!("“{}”：{e}", w.title))?;
        }
        Ok(())
    }

    fn now(&self, of: &PermissionItem, get: &dyn Fn(&str) -> Option<String>) -> SendNow {
        let url = match &of.item {
            Some(ScopeItem::Setting { setting }) => get(setting)
                .and_then(|v| Url::parse(&v).ok())
                .map(|u| plain_url(&u)),
            _ => None,
        };
        SendNow {
            when: self.when,
            ways: (self.ways.iter())
                .map(|w| WayNow {
                    way: w.now(get),
                    url: url.clone().filter(|_| w.path.is_none()),
                })
                .collect(),
            per_run: self.per_run,
        }
    }
}

fn plain_url(u: &Url) -> String {
    let mut u = u.clone();
    u.set_fragment(None);
    u.to_string()
}

impl LimitsNow {
    /// 不比 `old` 大。说不准的都不算。
    pub(crate) fn within(&self, old: &Self) -> bool {
        match (self, old) {
            (Self::Send(a), Self::Send(b)) => a.within(b),
            (Self::Get(a), Self::Get(b)) => a.within(b),
            _ => false,
        }
    }

    /// 一次运行最多提交几次。
    pub(crate) fn per_run(&self) -> Option<u32> {
        match self {
            Self::Send(l) => l.per_run,
            Self::Get(_) => None,
        }
    }

    /// 清单写了只在用户操作时提交：它自己运行时做不成，之后重新运行也不行。
    pub(crate) fn needs_tap(&self) -> bool {
        matches!(self, Self::Send(l) if l.when.is_some())
    }
}

impl SendNow {
    /// 只有数字比 `old` 小，或改成了只在用户操作时，别的都一样。
    fn within(&self, old: &Self) -> bool {
        let when = old.when.is_none() || self.when == old.when;
        let runs = match (self.per_run, old.per_run) {
            (None, None) => true,
            (Some(n), Some(o)) => n <= o,
            _ => false,
        };
        let one = |(new, old): (&WayNow, &WayNow)| {
            let (a, b) = (&new.way, &old.way);
            let heads = |w: &SendWay| (w.title.clone(), w.method, w.path.clone());
            heads(a) == heads(b)
                && new.url == old.url
                && match (a.shapes(), b.shapes()) {
                    (Ok(a), Ok(b)) => {
                        a.len() == b.len()
                            && (a.iter().zip(&b)).all(|((k, a), (l, b))| k == l && a.within(b))
                    }
                    _ => false,
                }
        };
        when && runs
            && self.ways.len() == old.ways.len()
            && self.ways.iter().zip(&old.ways).all(one)
    }

    /// 要发的这一份合不合。不合的说明按最像的那一种说。
    fn admit(&self, s: &Sent) -> Result<(), String> {
        match self.when {
            None => {}
            Some(When::Action) if s.tapped => {}
            Some(When::Action) => return Err(format!("{OVER}：{NOT_TAPPED}")),
        }
        let mut nearest = (0, "没有写能提交什么".to_string());
        for w in &self.ways {
            match w.admit(s) {
                Ok(()) => return Ok(()),
                Err((near, why)) if near > nearest.0 => {
                    nearest = (near, format!("（“{}”）{why}", w.way.title));
                }
                Err(_) => {}
            }
        }
        Err(format!("{OVER}{}", nearest.1))
    }
}

impl WayNow {
    fn admit(&self, s: &Sent) -> Result<(), (u32, String)> {
        let w = &self.way;
        if w.method != s.method {
            return Err((1, format!("只能用 {}", w.method.name())));
        }
        let place = |e: String| (2, e);
        match (&w.path, &self.url, s.url) {
            (Some(p), _, Some(u)) => fits_path(p, u.path()).map_err(place)?,
            (None, Some(want), Some(u)) if *want == plain_url(u) => {}
            // 整个网址是密钥：是哪一个由范围核对，应用加不了别的
            (None, None, None) => {}
            _ => return Err(place("网址和设置里填的不一样".into())),
        }
        let far = |e: String| (3, e);
        let shapes = w.shapes().map_err(far)?;
        let query = match s.url.filter(|_| w.path.is_some()) {
            Some(u) => query_of(u).map_err(far)?,
            None => Tree::Map(vec![]),
        };
        let text = |(k, v): &(&str, &str)| (k.to_string(), Tree::Text(v.to_string()));
        let headers = unique(s.headers.iter().map(text).collect());
        let headers = headers.ok_or_else(|| far("请求头写了两次".into()))?;
        for (what, shape) in &shapes {
            let done = match *what {
                "query" => shape.fits(&query, "query", true),
                "headers" => shape.fits(&headers, "headers", true),
                kind => fits_body(kind, shape, s),
            };
            done.map_err(far)?;
        }
        match (shapes.len(), s.body) {
            (2, Some(_)) => Err(far("不能带正文".into())),
            _ => Ok(()),
        }
    }
}

impl WayNow {
    /// 正文里会变的几处这一次写的是什么；先要 `admit` 过。网址、参数、请求头也会变的，说不清，没有。
    fn varying(&self, s: &Sent) -> Option<Vec<String>> {
        if (self.way.path.iter()).any(|p| p.split('/').any(|s| s == "*")) {
            return None;
        }
        let mut out = vec![];
        for (what, shape) in &self.way.shapes().ok()? {
            match *what {
                _ if shape.is_fixed() => {}
                "query" | "headers" => return None,
                "text" => shape.varying(&Tree::Text(s.body?.into()), &mut out)?,
                _ => shape.varying(&tree(s.kind?, s.body?)?.ok()?, &mut out)?,
            }
        }
        Some(out)
    }
}

/// 要发的这一份里，清单没有写死的几处写的是什么。没写限定的、说不清的没有。
pub(crate) fn varying(items: &[&ItemNow], s: &Sent) -> Option<Vec<String>> {
    let ways = items.iter().flat_map(|i| match &i.limits {
        Some(LimitsNow::Send(l)) => &l.ways[..],
        _ => &[],
    });
    ways.into_iter().find(|w| w.admit(s).is_ok())?.varying(s)
}

fn fits_body(kind: &str, shape: &Shape, s: &Sent) -> Result<(), String> {
    let (Some(got), Some(body)) = (s.kind, s.body) else {
        return Err(format!("要带正文（{kind}）"));
    };
    let want = match kind {
        "json" => "application/json",
        "form" => "application/x-www-form-urlencoded",
        _ => "text/plain; charset=utf-8",
    };
    if got != want {
        return Err(format!("正文要用 {kind}"));
    }
    match kind {
        "text" => shape.fits(&Tree::Text(body.into()), "text", false),
        _ => {
            let t = tree(got, body)
                .ok_or("正文解析不了")?
                .map_err(String::from)?;
            shape.fits(&t, kind, kind == "form")
        }
    }
}

/// 碰到的几条权限里，合得上的是哪几条。没写限定的什么都合。
pub(crate) fn fitting<'a>(items: &[&'a ItemNow], s: &Sent) -> Result<Vec<&'a ItemNow>, String> {
    let mut why = None;
    let mut out = vec![];
    for i in items {
        let fits = match &i.limits {
            None => Ok(()),
            Some(LimitsNow::Send(l)) => l.admit(s),
            Some(LimitsNow::Get(_)) => Err(OVER.into()),
        };
        match fits {
            Ok(()) => out.push(*i),
            Err(e) => why = why.or(Some(e)),
        }
    }
    match (out.is_empty(), why) {
        (true, Some(why)) => Err(why),
        _ => Ok(out),
    }
}

/// 给用户看的：能提交什么、能读哪些地址。话由系统拼，应用起的名字加引号。
pub(crate) struct Told {
    pub lines: Vec<String>,
    /// 每一种的全文，写死的都在
    pub full: String,
}

pub(crate) fn told(m: &Manifest, settings: &BTreeMap<String, String>, l: &LimitSpec) -> Told {
    let teller = Teller { m, settings };
    match l {
        LimitSpec::Send(l) => l.told(&teller),
        LimitSpec::Get(l) => l.told(&teller),
    }
}

/// 路径里的 `*` 是什么。
fn segment_text() -> String {
    format!("路径里的 *（最多 {SEGMENT} 个字母、数字）")
}

impl SendLimits {
    fn told(&self, teller: &Teller) -> Told {
        let mut lines = vec![];
        let mut full = vec![];
        if self.when.is_some() {
            lines.push("只在你操作时提交；它自己运行时提交不了。".into());
        }
        for w in &self.ways {
            let to = match &w.path {
                Some(p) => format!("{} {p}", w.method.name()),
                None => format!("{}，就是你填的那个网址", w.method.name()),
            };
            let shapes = w.shapes().unwrap_or_default();
            let all: Vec<_> = shapes.iter().map(|(_, s)| s).collect();
            let what = match teller.changes(w.path.as_slice(), &all) {
                None => "内容全部写死。".to_string(),
                Some(c) => format!("每次变的：{c}。其余写死。"),
            };
            let from = teller.filled(w.path.as_slice(), &all);
            lines.push(format!("它叫这件事“{}”：{to}。{what}{from}", w.title));
            full.push(teller.full(w, &to, &shapes));
        }
        lines.push(match self.per_run {
            Some(n) => format!("一次运行最多 {n} 次。"),
            None => "一次运行提交几次不限。".into(),
        });
        Told {
            lines,
            full: full.join("\n\n"),
        }
    }
}

/// 有限定的各条，和它的限定。
fn limited(a: &LoadedApp) -> Vec<(ItemNow, &LimitSpec)> {
    let items = a.manifest.items(&a.config.settings).into_iter();
    items
        .filter_map(|i| {
            let l = a.manifest.limits.get(&i.of.to_string())?;
            Some((i, l))
        })
        .collect()
}

fn place(i: &ItemNow) -> &str {
    i.shown.as_deref().unwrap_or("你填的网站")
}

/// 权限一行一行列出来时，有限定的各写一行。
pub(crate) fn lines(a: &LoadedApp) -> Vec<String> {
    let one = |(i, l): (ItemNow, &LimitSpec)| {
        let told = told(&a.manifest, &a.config.settings, l).lines.concat();
        match l {
            LimitSpec::Send(_) => format!("往 {} 只能提交这样的：{told}", place(&i)),
            LimitSpec::Get(_) => format!("读取 {} 时，{told}", place(&i)),
        }
    };
    limited(a).into_iter().map(one).collect()
}

/// 两个版本里都有的一条，能提交什么、能读哪里变了。`wider`：只要变大的，说不准的也算。
pub(crate) fn changed(old: &LoadedApp, new: &LoadedApp, wider: bool) -> Vec<String> {
    let before = old.manifest.items(&old.config.settings);
    let now = new.manifest.items(&new.config.settings);
    let mut out = vec![];
    for i in &now {
        let Some(old) = before.iter().find(|o| o.of == i.of) else {
            continue;
        };
        let (less, [send, get]) = match (&old.limits, &i.limits) {
            (a, b) if a == b => continue,
            (Some(_), None) => (
                false,
                [
                    "原来写明了只能提交什么，现在提交什么不限",
                    "原来写明了只能读哪些地址，现在这个网站上的都能读",
                ],
            ),
            (None, _) => (
                true,
                [
                    "原来提交什么不限，现在写明了只能提交什么",
                    "原来这个网站上的都能读，现在写明了只能读哪些地址",
                ],
            ),
            (Some(a), Some(b)) if b.within(a) => (true, ["能提交的比原来少", "能读的地址比原来少"]),
            _ => (
                false,
                [
                    "能提交什么和原来不一样了，看一看全文",
                    "能读哪些地址和原来不一样了",
                ],
            ),
        };
        if !(wider && less) {
            out.push(match i.of.permission.as_str() {
                capability::SEND => format!("往 {}：{send}", place(i)),
                _ => format!("读取 {}：{get}", place(i)),
            });
        }
    }
    out
}

struct Teller<'a> {
    m: &'a Manifest,
    settings: &'a BTreeMap<String, String>,
}

impl Teller<'_> {
    /// 每次会变的有哪些；都写死了就没有。
    fn changes(&self, paths: &[String], shapes: &[&Shape]) -> Option<String> {
        let mut out = vec![];
        if paths.iter().any(|p| p.split('/').any(|s| s == "*")) {
            out.push(segment_text());
        }
        shapes.iter().for_each(|s| self.changing(s, "", &mut out));
        (!out.is_empty()).then(|| out.join("、"))
    }

    /// 按用户填的哪几项设置；没有就是空的。
    fn filled(&self, paths: &[String], shapes: &[&Shape]) -> String {
        let mut used: Vec<_> = (paths.iter())
            .flat_map(|p| p.split('/'))
            .filter_map(setting_in)
            .collect();
        shapes.iter().for_each(|s| s.settings(&mut used));
        let mut seen = std::collections::BTreeSet::new();
        used.retain(|x| seen.insert(*x));
        let from: Vec<_> = used.into_iter().map(|x| self.setting(x)).collect();
        match from.is_empty() {
            true => String::new(),
            false => format!("按你填的：{}。", from.join("、")),
        }
    }

    /// 设置的标题是应用写的，值是用户填的。
    fn setting(&self, x: &str) -> String {
        let title = self.m.settings.get(x).map_or(x, |s| &s.title);
        let title = title.replace(['“', '”'], "'");
        match self.settings.get(x).filter(|v| !v.is_empty()) {
            Some(v) => {
                let v: String = v
                    .chars()
                    .map(|c| if is_deceptive(c) { ' ' } else { c })
                    .collect();
                let short: String = v.chars().take(60).collect();
                let more = if short.len() < v.len() { "…" } else { "" };
                format!("“{title}”（{short}{more}）")
            }
            None => format!("“{title}”（还没有填）"),
        }
    }

    fn one(&self, s: &Shape) -> Option<String> {
        let list = |of: &[Value]| {
            let each = of
                .iter()
                .map(|v| v.as_str().map_or(v.to_string(), |s| format!("“{s}”")));
            each.collect::<Vec<_>>().join("、")
        };
        Some(match s {
            Shape::Text { title, max } => match max {
                Some(n) => format!("“{title}”（最多 {n} 字）"),
                None => format!("“{title}”（文字，不限长短）"),
            },
            Shape::Number { title, max } => match max {
                Some(n) => format!("“{title}”（数字，0 到 {n}）"),
                None => format!("“{title}”（数字，不限大小）"),
            },
            Shape::Boolean { title } => format!("“{title}”（是或否）"),
            Shape::OneOf { title, of } => format!("“{title}”（只能是{}）", list(of)),
            _ => return None,
        })
    }

    fn changing(&self, s: &Shape, before: &str, out: &mut Vec<String>) {
        match s {
            Shape::Optional(s) => {
                let n = out.len();
                self.changing(s, before, out);
                if out.len() == n {
                    out.push(format!("{before}有的内容有时不发"));
                }
            }
            Shape::Each { of, max } => {
                let n = out.len();
                let each = format!("{before}最多 {max} 项里每一项的");
                self.changing(of, &each, out);
                if out.len() == n {
                    out.push(format!("{before}项数（最多 {max} 项）"));
                }
            }
            Shape::List(all) => all.iter().for_each(|s| self.changing(s, before, out)),
            Shape::Map(all) => all.values().for_each(|s| self.changing(s, before, out)),
            s => out.extend(self.one(s).map(|t| format!("{before}{t}"))),
        }
    }

    /// 写死的照 JSON 的写法（带引号），会变的写在〔〕里：两样混不到一起。
    fn full(&self, w: &SendWay, to: &str, shapes: &[(&str, Shape)]) -> String {
        let mut out = format!("“{}”\n{to}", w.title);
        for (what, s) in shapes {
            if matches!(s, Shape::Map(all) if all.is_empty())
                && matches!(*what, "query" | "headers")
            {
                continue;
            }
            let title = match *what {
                "query" => "网址里的参数",
                "headers" => "请求头",
                "form" => "表单",
                _ => "正文",
            };
            out += &format!("\n{title}：");
            self.write(s, 0, &mut out);
        }
        out
    }

    fn write(&self, s: &Shape, depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth + 1);
        let quoted = |s: &str| {
            let s: String = s
                .chars()
                .map(|c| {
                    if is_invisible(c) && c != '\n' {
                        '�'
                    } else {
                        c
                    }
                })
                .collect();
            json!(s).to_string()
        };
        match s {
            Shape::Fixed(Value::String(s)) => *out += &quoted(s),
            Shape::Fixed(v) => *out += &v.to_string(),
            Shape::Setting(x) => *out += &format!("〔按你填的：{}〕", self.setting(x)),
            Shape::Optional(s) => {
                *out += "〔有时不发〕";
                self.write(s, depth, out);
            }
            Shape::Each { of, max } => {
                *out += &format!("[〔最多 {max} 项，每一项〕");
                self.write(of, depth, out);
                out.push(']');
            }
            Shape::List(all) => {
                out.push('[');
                for s in all {
                    *out += &format!("\n{pad}");
                    self.write(s, depth + 1, out);
                }
                if !all.is_empty() {
                    *out += &format!("\n{}", "  ".repeat(depth));
                }
                out.push(']');
            }
            Shape::Map(all) => {
                out.push('{');
                for (k, s) in all {
                    *out += &format!("\n{pad}{}: ", quoted(k));
                    self.write(s, depth + 1, out);
                }
                if !all.is_empty() {
                    *out += &format!("\n{}", "  ".repeat(depth));
                }
                out.push('}');
            }
            s => *out += &format!("〔{}〕", self.one(s).unwrap_or_default()),
        }
    }
}

/// 清单里的限定写在哪几条权限上，都写对了没有。
pub(crate) fn check(m: &Manifest) -> Result<(), String> {
    if m.limits.is_empty() {
        return Ok(());
    }
    let items = m.items(&BTreeMap::new());
    for (key, l) in &m.limits {
        let of = (items.iter()).find(|i| i.of.to_string() == *key);
        let can = [capability::SEND, capability::GET];
        let Some(i) = of.filter(|i| can.contains(&&*i.of.permission)) else {
            return Err(format!(
                "limits 的 {key:?} 要是 net.send 或 net.get 权限里的一项，写成 \"net.send:网站\" 或 \"net.send:@设置名\""
            ));
        };
        (l.validate(m, &i.of)).map_err(|e| format!("limits 的 {key}：{e}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "limits_tests.rs"]
mod tests;
