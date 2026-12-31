//! 应用包：清单、TypeScript 源码和例子；以及由“版本 + 设置”得出的实际权限。

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    bounds::check_value,
    builtin::fs::moved_to,
    capability::{self, FS_ADDED, MAIL_LIST, MAIL_RECEIVED, ScopeKind},
    contract_file::{self, Catalog, ContractFile, NAME_RULE, is_versioned},
    limits::{self, LimitSpec, LimitsNow},
    mail::Place,
    optional::{self, Group, OptionalSpec},
    picking::WHAT,
    ports,
    secrets::{self, SendAs},
    text::is_deceptive,
    types::Reply,
    ui::{
        look::{self, Color, Icon},
        view::Action,
    },
};

/// 给人看的文字：限长，不含会伪造显示的字符。
pub(crate) fn check_label(what: &str, s: &str, max: usize) -> Result<(), String> {
    if s.chars().count() > max {
        return Err(format!("{what}不能超过 {max} 个字"));
    }
    if s.chars().any(is_deceptive) {
        return Err(format!("{what}里不能有换行等控制字符"));
    }
    Ok(())
}

/// 清单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// 小写字母、数字和连字符
    pub id: String,
    /// 每次修改加 1
    #[schemars(range(min = 1))]
    pub version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    /// 用户可以改的设置；权限范围可以引用它们
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, SettingSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<Trigger>,
    /// 有自己的界面：actor 要导出 `view` 和 `act`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<UiSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub permissions: BTreeMap<String, PermissionSpec>,
    /// 一项权限只能做什么：往网站提交的写能提交什么，读取网页的写能读哪些地址。键写成
    /// "net.send:api.example.com"，由设置决定的写 "net.send:@设置名"。没有写的不限
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<String, LimitSpec>,
    /// 用到时才问用户要的权限，按功能一组一组写：名字 → 哪几条。没有写进来的，启用时就给
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub optional: BTreeMap<String, OptionalSpec>,
    /// 用模型做哪几种事：名字 → 说明。用户可以给每种选不同的模型
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub llm_uses: BTreeMap<String, LlmUseSpec>,
    /// 实现的能力，如 `docx.text@1`；包里要有它的约定
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provides: BTreeMap<String, Provided>,
}

/// 应用的界面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiSpec {
    pub actor: String,
    /// 手机上，别的 app 分享来的文字、网址、图片能放进它的哪张表单，一张写一项。用户选了这个应用，
    /// 系统就打开它的界面、替用户填好；用户自己提交以后应用才拿得到，所以不用权限
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receives: Vec<Receive>,
}

/// 一张表单能收分享来的什么，各放进哪个字段（写字段的 `name`）。`text`、`link`、`image` 至少写一样
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Receive {
    /// 哪张表单：它的 `action` 的 `name`
    pub action: String,
    /// 分享来的文字；也写了 `link` 时，是去掉那个网址以后的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 文字里的第一个网址
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// 标题，如网页的名字；有的 app 不给
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 一张图片，放进 `kind: "file"` 的字段
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// 最多几张表单能收分享来的。
const MAX_RECEIVES: usize = 5;

impl Receive {
    /// 要放进去的文字和字段。
    pub fn words(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("text", &self.text),
            ("link", &self.link),
            ("title", &self.title),
        ]
        .into_iter()
        .filter_map(|(what, f)| Some((what, f.as_deref()?)))
    }

    /// 格式；字段对不对得上，等界面画出来再看（`ui/walk.rs`）。
    fn check(&self) -> Result<(), String> {
        let all: Vec<_> = (self.words().map(|(_, f)| f))
            .chain(self.image.as_deref())
            .collect();
        if self.action.trim().is_empty() || all.iter().any(|f| f.trim().is_empty()) {
            return Err("ui.receives 里不能有空的名字".into());
        }
        if self.text.is_none() && self.link.is_none() && self.image.is_none() {
            return Err("ui.receives 的一项要写 text、link、image 里的至少一样".into());
        }
        match (1..all.len()).find(|i| all[..*i].contains(&all[*i])) {
            Some(i) => Err(format!("ui.receives 里，字段 {} 写了两次", all[i])),
            None => Ok(()),
        }
    }
}

/// 用模型做的一种事。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LlmUseSpec {
    /// 给用户看的说明，如“给笔记分类”
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingSpec {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(rename = "type", default)]
    pub kind: SettingKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// 必填：没填之前不能预演和启用
    #[serde(default)]
    pub required: bool,
    /// 只用于 secret：密钥只能发给这个网站，如 `api.example.com`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_to: Option<String>,
    /// 只用于 secret：密钥放在请求的哪里，按网站的接口文档写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_as: Option<SendAs>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    #[default]
    Text,
    /// 用在 net.get、net.send 的权限里时，范围是它的域名
    Url,
    Folder,
    /// 密钥，如 API key：值是密钥库里的名字，应用看不到密钥本身
    Secret,
    /// 开关：开着是 "on"，关着是空的
    Switch,
    /// 别的设备给这台用的一个端口，由用户选；值交给 port.open，不要显示
    Port,
    /// 用户加好的一个邮箱里的一个文件夹，如收件箱；必须是 required，只用在 mail.* 的权限和 mail.received 里
    Mailbox,
}

/// 开关开着时的值。
pub const ON: &str = "on";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    pub event: String,
    /// 只用于 timer：每天几点，如 "21:00"（本地时间）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<String>,
    /// 只用于 timer：间隔，如 "30m"、"1h"、"1d"，最短 1 分钟
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_missed: Option<IfMissed>,
    /// 只用于 fs.added：看哪个文件夹（不含子文件夹），如 {"setting": "folder"}；要和 fs.list 权限里的一项相同
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<ScopeItem>,
    /// 只用于 mail.received：看哪个邮箱的哪个文件夹，如 {"setting": "inbox"}；要和 mail.list 权限里的一项相同
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<ScopeItem>,
    /// 只用于 timer、fs.added、mail.received：一个 "type": "switch" 的设置，开着才定时、因新文件或新邮件运行；不写就是一直开着
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_if: Option<String>,
    pub actor: String,
}

impl Trigger {
    /// `only_if` 的开关开着，或没有写。
    pub fn is_on(&self, settings: &BTreeMap<String, String>) -> bool {
        (self.only_if.as_ref()).is_none_or(|k| settings.get(k).is_some_and(|v| !v.is_empty()))
    }

    /// 因新文件运行的：现在看哪个文件夹（设置里写的样子）。用户关着、还没填的返回 None。
    pub fn watches(&self, settings: &BTreeMap<String, String>) -> Option<String> {
        self.place(FS_ADDED, &self.folder, settings)
    }

    /// 因新邮件运行的：现在看哪个邮箱的哪个文件夹。用户关着、还没选的返回 None。
    pub fn watches_mail(&self, settings: &BTreeMap<String, String>) -> Option<String> {
        self.place(MAIL_RECEIVED, &self.mailbox, settings)
    }

    fn place(
        &self,
        event: &str,
        at: &Option<ScopeItem>,
        settings: &BTreeMap<String, String>,
    ) -> Option<String> {
        if self.event != event || !self.is_on(settings) {
            return None;
        }
        match at.as_ref()? {
            ScopeItem::Literal(f) => Some(f.clone()),
            ScopeItem::Setting { setting } => {
                settings.get(setting).filter(|v| !v.is_empty()).cloned()
            }
            ScopeItem::Picked { .. } => None,
        }
    }
}

/// 错过定时事件后怎么办。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IfMissed {
    /// 不管错过几次，只补一次
    #[default]
    RunOnce,
    /// 不补，只记账
    Skip,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PermissionSpec {
    Switch(bool),
    Scope(Vec<ScopeItem>),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ScopeItem {
    Literal(String),
    /// 引用一个设置的值
    Setting {
        setting: String,
    },
    /// 用户在应用界面里当场选的一个文件，只有那一次；只用于读文件内容的权限
    Picked {
        picked: PickedKind,
    },
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PickedKind {
    File,
}

/// 清单里的一条权限：哪项权限，范围里的哪一条。换了设置还是同一条。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionItem {
    pub permission: String,
    /// 没有范围的权限不写；问模型的是用途，密钥的是那个设置
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ScopeItem>,
}

/// 命令行里的写法：`notify`、`net.get:example.com`、`fs.list:@folder`（由设置 folder 决定的）、
/// `fs.read:picked:file`（当场选的文件）。
impl std::fmt::Display for PermissionItem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match &self.item {
            None => write!(f, "{}", self.permission),
            Some(ScopeItem::Literal(s)) => write!(f, "{}:{s}", self.permission),
            Some(ScopeItem::Setting { setting }) => write!(f, "{}:@{setting}", self.permission),
            Some(ScopeItem::Picked { .. }) => write!(f, "{}:{PICKED_FILE}", self.permission),
        }
    }
}

impl From<&str> for PermissionItem {
    fn from(s: &str) -> Self {
        let (permission, item) = match s.split_once(':') {
            None => (s, None),
            Some((p, i)) => (
                p,
                Some(match i.strip_prefix('@') {
                    Some(setting) => ScopeItem::Setting {
                        setting: setting.into(),
                    },
                    None if i == PICKED_FILE => ScopeItem::Picked {
                        picked: PickedKind::File,
                    },
                    None => ScopeItem::Literal(i.into()),
                }),
            ),
        };
        Self {
            permission: permission.into(),
            item,
        }
    }
}

/// 一条权限，和代入设置后现在管到哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemNow {
    pub of: PermissionItem,
    /// 决定范围的设置还没填时为空
    pub scope: Option<Scope>,
    /// 给人看的范围；没有范围的权限为空
    pub shown: Option<String>,
    /// 清单里写了只能提交什么、只能读哪些地址
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsNow>,
    /// 用到时才要的：清单的 `optional` 里的哪一组
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Group>,
}

impl ItemNow {
    /// 用到时才要的：在一组里，那一组的开关没有打开着。
    pub fn later(&self) -> bool {
        self.group.as_ref().is_some_and(|g| !g.on)
    }

    /// 只有用户操作时能用：用到时才要的，和清单写了只在操作时提交的。
    pub(crate) fn needs_tap(&self) -> bool {
        self.later() || self.limits.as_ref().is_some_and(LimitsNow::needs_tap)
    }
}

/// 应用实现的一种能力。格式和说明在应用包的约定里。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Provided {
    /// 由哪个 actor 处理
    pub actor: String,
}

/// 例子有两种写法。处理事件或请求的：给定输入、时间、保存着的数据和各请求的回复，actor 应该发出哪些请求。
/// 界面的：写 `steps`，从 `data` 开始像用户那样一步步操作，核对每一步之后界面上有什么。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub name: String,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// 交给 actor 的消息；默认是手动触发事件
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Value>,
    /// 预期发出的请求（不计顺序）和给它的回复。读数据、看时间、取随机数按 `data` 和 `now` 自动回答，
    /// 不用写。写了 `steps` 时写在每一步里
    #[serde(default)]
    pub requests: Vec<ExampleRequest>,
    /// 预期这次运行以失败结束，错误信息里要包含这段文字
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fails_with: Option<String>,
    /// 现在几点，如 "2026-01-15T10:00:00+08:00"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
    /// 一开始保存着的数据，键 → 值；不写就是什么都没有保存
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub data: BTreeMap<String, Value>,
    /// 用了 `port` 权限的：别的设备和它们给的端口，`port.list` 照它回答，格式一样，可以只写 name 和 ports 里的
    /// port、name、kind、number。打开、关掉也自动模拟，地址是 127.0.0.1 加上（10000 + number）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<Value>,
    /// 在界面上做的事
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<ExampleStep>,
}

/// 界面上的一步。读写数据、时间、随机数自动模拟，不用写。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExampleStep {
    /// 点哪个按钮、勾选框或提交哪个表单：和界面里写的 `action` 相同。不写就只看界面
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act: Option<Action>,
    /// 在写了 `search_all` 的地方搜这些字；之后几步也一直搜着，写 "" 就是不搜了
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    /// 在画布上做的，按顺序；它因此发出的操作会交给 `act`。同时写了上面的 `act`，发出的就要和它完全一样
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvas: Vec<Touch>,
    /// 表单里填的；没写的字段用原来的值。勾选框不用写
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    /// 这一步发出的其他请求（不含读写数据、时间和随机数）和给它的回复
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requests: Vec<ExampleRequest>,
    /// 做完之后界面上有这些文字
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shows: Vec<String>,
    /// 做完之后界面上没有这些文字
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hides: Vec<String>,
    /// 预期应用说填得不对（`InputError`），说明里要包含这段文字
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_error: Option<String>,
}

/// 在画布上做的一下，写一样，如 {"tap": "card/1"}、{"drag": "card/1", "to": "column/done"}、{"key": "ArrowLeft"}、
/// {"input": "买菜"}、{"wait": 500}、{"leave": true}。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Touch {
    /// 界面里有几块画布时，写是哪一块的 `name`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 点哪个图形
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// 拖哪个图形
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag: Option<String>,
    /// 拖到哪个图形的中间
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// 按一下哪个键
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// 在输入框里填好这些字，按回车
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// 按键、填字时，在哪个图形上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// 等多少毫秒
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u32>,
    /// 写 true：离开这一页或切到后台（收到 leave）；后面还有别的，就是又回来了
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExampleRequest {
    pub capability: String,
    pub args: Value,
    /// 不写就是做成了。回复里只写代码会用到的几项，其余的自动补上平常的值
    #[serde(default = "done")]
    pub reply: Reply,
}

fn done() -> Reply {
    Reply::Ok(serde_json::json!({}))
}

/// 两段文字除了 `skip` 的字符以外一样。`:`、`.`、`-` 在时刻和数里要紧，不在可以跳过的里面。
fn like(a: &serde_json::Value, b: &serde_json::Value, skip: impl Fn(char) -> bool) -> bool {
    let (Some(a), Some(b)) = (a.as_str(), b.as_str()) else {
        return a == b;
    };
    let rest = |s: &str| s.chars().filter(|c| !skip(*c)).collect::<String>();
    rest(a) == rest(b)
}

/// 两段对话说的一样，空白不计。
fn like_chat(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    let (Some(x), Some(y)) = (a.as_array(), b.as_array()) else {
        return a == b;
    };
    x.len() == y.len()
        && x.iter().zip(y).all(|(a, b)| {
            a["role"] == b["role"] && like(&a["text"], &b["text"], char::is_whitespace)
        })
}

/// 两个当地时刻（`2026-01-15 08:30`，可以带秒）差不到 10 秒。
fn close(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    let read = |v: &serde_json::Value| {
        let v = v.as_str()?;
        ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
            .iter()
            .find_map(|f| chrono::NaiveDateTime::parse_from_str(v, f).ok())
    };
    match (read(a), read(b)) {
        (Some(a), Some(b)) => (a - b).num_seconds().abs() < 10,
        _ => false,
    }
}

impl ExampleRequest {
    /// 列的就是这个请求。提醒的编号不核对：新加的那条键里有随机数，例子里写不出来；
    /// 时刻差几秒也算对：例子里每走一步，钟就走一秒。通知、提醒里的话不计标点和空格；
    /// 问模型时怎么要求的不核对：那是代码里写死的一大段，再抄一遍没有意思。
    pub(crate) fn asks(&self, capability: &str, args: &Value) -> bool {
        self.capability == capability && self.like(args) == *args
    }

    /// 例子里的参数，和 `got` 算作一样的几项换成 `got` 的。
    pub(crate) fn like(&self, got: &Value) -> Value {
        let mut a = self.args.clone();
        let (Some(o), Some(got)) = (a.as_object_mut(), got.as_object()) else {
            return a;
        };
        let mut take = |k: &str, same: &dyn Fn(&Value, &Value) -> bool| {
            let none = Value::Null;
            let (x, y) = (o.get(k).unwrap_or(&none), got.get(k).unwrap_or(&none));
            if !same(x, y) {
                return;
            }
            match got.get(k) {
                Some(v) => o.insert(k.into(), v.clone()),
                None => o.shift_remove(k),
            };
        };
        match self.capability.as_str() {
            "llm.ask" => {
                take("instructions", &|_, _| true);
                take("schema", &|_, _| true);
                take("content", &|a, b| like(a, b, char::is_whitespace));
                take("messages", &like_chat);
            }
            "notify" | "remind.set" | "remind.cancel" => {
                let mark =
                    |c: char| c.is_whitespace() || "，。、；：！？,;!?·•…—“”\"'（）()".contains(c);
                take("title", &|a, b| like(a, b, mark));
                take("body", &|a, b| like(a, b, mark));
                if self.capability != "notify" {
                    take("id", &|_, _| true);
                    take("at", &close);
                }
            }
            _ => {}
        }
        a
    }
}

/// 安装一个版本所需的全部内容，不依赖文件系统。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub manifest: Manifest,
    /// actor 名字 → TypeScript 源码
    pub sources: BTreeMap<String, String>,
    #[serde(default)]
    pub examples: Vec<Example>,
    /// 清单里写的、不是内置能力的那些的约定：名字 → 全文
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contracts: BTreeMap<String, ContractFile>,
}

impl Package {
    /// 读一个目录：manifest.json、<actor>.ts、examples.json（可选）、contracts/（用到时）。
    /// 目录里没有的约定只补 wishledger 定的，否则同一份源码在两台机器上会变成两个应用。
    pub fn read_dir(dir: &Path) -> Result<Self, String> {
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .map_err(|e| format!("读不了 {}：{e}", dir.join(name).display()))
        };
        let manifest: Manifest = serde_json::from_str(&read("manifest.json")?)
            .map_err(|e| format!("manifest.json 格式不对：{e}"))?;
        let mut sources = BTreeMap::new();
        for actor in manifest.actors() {
            if !is_name(&actor) {
                return Err(format!("actor 的名字 {actor:?} 不合格"));
            }
            sources.insert(actor.clone(), read(&format!("{actor}.ts"))?);
        }
        let examples = if dir.join("examples.json").exists() {
            serde_json::from_str(&read("examples.json")?)
                .map_err(|e| format!("examples.json 格式不对：{e}"))?
        } else {
            vec![]
        };
        let mut p = Self {
            contracts: contract_file::read_dir(dir)?,
            manifest,
            sources,
            examples,
        };
        p.fill(Catalog::bundled());
        if let Some(name) = p.manifest.needs().find(|n| !p.contracts.contains_key(*n)) {
            let dir = dir.display();
            return Err(format!(
                "缺少 {name} 的约定。运行 wishledger contracts add {dir} {name} 找一份放进来，或自己写在 {dir}/{}/{name}.json",
                contract_file::DIR
            ));
        }
        Ok(p)
    }
}

/// 整个应用包写成 JSON 最大多少字节，最多几个例子。
const MAX_PACKAGE: usize = 4 << 20;
const MAX_EXAMPLES: usize = 100;
/// 一个例子最多几步。
const MAX_STEPS: usize = 50;

impl Package {
    /// 包里没有、`from` 里有的约定，补进来。
    pub fn fill(&mut self, from: &Catalog) {
        for name in self.manifest.needs() {
            if !self.contracts.contains_key(name)
                && let Some(a) = from.get(name)
            {
                self.contracts.insert(name.clone(), a.file.clone());
            }
        }
    }

    /// 清单里的名字都有约定，约定都用得到、都合格。
    fn check_contracts(&self) -> Result<(), String> {
        for name in self.manifest.needs() {
            if !self.contracts.contains_key(name) {
                return Err(format!("应用包里缺少 {name} 的约定"));
            }
        }
        for (name, c) in &self.contracts {
            if !self.manifest.needs().any(|n| n == name) {
                return Err(format!("应用包里有清单没有用到的约定 {name:?}"));
            }
            c.check(name)?;
        }
        Ok(())
    }

    /// 清单、约定、例子和总大小；不看代码。
    pub fn validate(&self) -> Result<(), String> {
        self.manifest.validate()?;
        self.check_contracts()?;
        if self.examples.len() > MAX_EXAMPLES {
            return Err(format!("例子超过 {MAX_EXAMPLES} 个"));
        }
        for e in &self.examples {
            check_label("例子的名字", &e.name, 100)?;
            self.check_example(e)
                .map_err(|m| format!("例子“{}”：{m}", e.name))?;
            let requests = (e.requests.iter()).chain(e.steps.iter().flat_map(|s| &s.requests));
            let data = requests.flat_map(|r| match &r.reply {
                Reply::Ok(v) => vec![&r.args, v],
                Reply::Error(_) => vec![&r.args],
            });
            for v in data.chain(&e.message).chain(e.data.values()) {
                check_value(v).map_err(|m| format!("例子“{}”：{m}", e.name))?;
            }
        }
        if capability::to_value(self).to_string().len() > MAX_PACKAGE {
            return Err(format!("应用包超过 {} MB", MAX_PACKAGE >> 20));
        }
        Ok(())
    }

    /// 例子的两种写法不能混用。
    fn check_example(&self, e: &Example) -> Result<(), String> {
        let m = &self.manifest;
        if let Some(n) = &e.now
            && chrono::DateTime::parse_from_rfc3339(n).is_err()
        {
            return Err("now 要写成 \"2026-01-15T10:00:00+08:00\" 这样".into());
        }
        if e.steps.is_empty() {
            if m.triggers.is_empty() && m.provides.is_empty() {
                return Err("这个应用只有界面，例子要写 steps".into());
            }
            return Ok(());
        }
        if m.ui.is_none() {
            return Err("清单里没有写 ui，不能写 steps".into());
        }
        if e.message.is_some() || e.fails_with.is_some() || !e.requests.is_empty() {
            return Err(
                "写了 steps 就不能写 message、requests、fails_with；请求写在各步的 requests 里"
                    .into(),
            );
        }
        if e.steps.len() > MAX_STEPS {
            return Err(format!("超过 {MAX_STEPS} 步"));
        }
        Ok(())
    }
}

/// 应用实际使用的“版本 + 设置”。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Config {
    pub version: u32,
    pub settings: BTreeMap<String, String>,
}

/// 一项权限的实际范围（设置已代入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "items", rename_all = "snake_case")]
pub enum Scope {
    On,
    Folders(Vec<String>),
    Domains(Vec<String>),
    Events(Vec<String>),
    /// 哪台设备的哪个端口，写法见 `ports::refer`；`*` 是都可以
    Ports(Vec<String>),
    /// 密钥库里的名字
    Secrets(Vec<String>),
    /// 能用哪几种读法读当场选的文件，见 `PICKED`
    Picked(Vec<String>),
    /// 邮箱里的文件夹，写法见 `mail::Place`
    Mailboxes(Vec<String>),
}

/// 使用密钥的权限。清单里不用写：有“密钥”类型的设置就是申请，用户选了哪条就是哪条。
pub const SECRET: &str = "secret";

/// 读当场选的文件。实际权限里和 `fs.read` 等管的文件夹分开记，免得混在一起比；
/// 清单里写在 `fs.read` 等的范围里：`{"picked": "file"}`。
pub const PICKED: &str = "picked";
const PICKED_FILE: &str = "picked:file";

pub type Permissions = BTreeMap<String, Scope>;

pub(crate) fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// "a.b" 形式：至少两段，每段是合格的名字（允许下划线）。
pub(crate) fn is_dotted(s: &str) -> bool {
    s.contains('.') && s.len() <= 128 && s.split('.').all(|p| is_name(&p.replace('_', "-")))
}

pub fn parse_daily(s: &str) -> Option<(u32, u32)> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

pub fn parse_every(s: &str) -> Option<i64> {
    let unit = match s.chars().last()? {
        'm' => 60_000,
        'h' => 3_600_000,
        'd' => 86_400_000,
        _ => return None,
    };
    let n: i64 = s[..s.len() - 1].parse().ok()?;
    (1..=10_000).contains(&n).then_some(n * unit)
}

pub fn valid_domain(s: &str) -> bool {
    let host = s.strip_prefix("*.").unwrap_or(s);
    // 网址标准还允许 `$`、`(`、`;` 之类，正常的域名用不到，混进命令或说明里却有害
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    host.contains('.')
        && host.chars().all(plain)
        && url::Host::parse(host).is_ok_and(|h| matches!(h, url::Host::Domain(d) if d == host))
}

pub fn valid_folder(s: &str) -> bool {
    (s == "~" || s.starts_with("~/") || s.starts_with('/'))
        && !s.split('/').any(|p| p == "..")
        && !s.contains("//")
        && !s.chars().any(is_deceptive)
}

impl Manifest {
    /// 图标和颜色；没有写的按 ID 固定配一个。
    pub fn look(&self) -> (Icon, Color) {
        look::look(&self.id, self.icon, self.color)
    }

    /// 只有界面：不会自己运行，也不供别的应用请求，没有什么可预演的。
    /// 看过权限和打开时的样子后一步启用，不用分别确认权限、预演、确认计划。
    pub fn one_step(&self) -> bool {
        self.ui.is_some() && self.triggers.is_empty() && self.provides.is_empty()
    }

    /// 只算数据的应用：别的应用交给它的内容，它送不出去，也留不下。由清单判断，不能自称。
    pub fn is_pure(&self) -> bool {
        !self.provides.is_empty()
            && self.permissions.is_empty()
            && self.triggers.is_empty()
            && self.ui.is_none()
            && self.settings.is_empty()
            && self.llm_uses.is_empty()
    }

    /// 要有约定的名字：实现的，和要请求的不是内置的能力。
    pub fn needs(&self) -> impl Iterator<Item = &String> {
        let asked = self.permissions.keys().filter(|k| is_versioned(k));
        let both = asked.filter(|k| !self.provides.contains_key(*k));
        self.provides.keys().chain(both)
    }

    pub fn actors(&self) -> Vec<String> {
        let mut v: Vec<_> = self
            .triggers
            .iter()
            .map(|t| t.actor.clone())
            .chain(self.provides.values().map(|p| p.actor.clone()))
            .chain(self.ui.iter().map(|u| u.actor.clone()))
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// 网址是密钥的设置只能用在 `net.send` 的权限里，而且要用上。
    fn check_addresses(&self) -> Result<(), String> {
        let is = |k: &str| {
            let s = self.settings.get(k).and_then(|s| s.send_as.as_ref());
            s.is_some_and(SendAs::is_address)
        };
        let uses = |permission: &str, k: &str| match self.permissions.get(permission) {
            Some(PermissionSpec::Scope(items)) => {
                (items.iter()).any(|i| matches!(i, ScopeItem::Setting { setting } if setting == k))
            }
            _ => false,
        };
        for (k, s) in &self.settings {
            if is(k) && !uses(capability::SEND, k) {
                return Err(format!(
                    "设置 {k} 的网址是密钥，net.send 的权限里要写 {{\"setting\": \"{k}\"}}"
                ));
            }
            for p in self.permissions.keys() {
                if s.kind == SettingKind::Secret && uses(p, k) && !(is(k) && p == capability::SEND)
                {
                    return Err(format!(
                        "{p} 的范围不能用密钥 {k} 决定；整个网址是密钥的，send_as 写 {{\"url\": {{}}}}，只用在 net.send"
                    ));
                }
            }
        }
        Ok(())
    }

    /// 除类型以外的检查。
    pub fn validate(&self) -> Result<(), String> {
        if !is_name(&self.id) || capability::RESERVED.contains(&self.id.as_str()) {
            return Err(format!(
                "应用 ID {:?} 不合格：只能用小写字母、数字、连字符，且不能和内置应用重名",
                self.id
            ));
        }
        if self.version == 0 || self.name.trim().is_empty() {
            return Err("版本要从 1 开始，名称不能为空".into());
        }
        check_label("名称", &self.name, 40)?;
        check_label("说明", &self.description, 500)?;
        let actors = self.actors();
        if actors.len() != 1 {
            return Err("第一版一个应用只能有一个 actor，且要有 trigger、ui 或实现的能力".into());
        }
        for (key, s) in &self.settings {
            if !is_name(&key.replace('_', "-")) {
                return Err(format!("设置的名字 {key:?} 不合格"));
            }
            check_label("设置的标题", &s.title, 100)?;
            check_label("设置的说明", &s.description, 500)?;
            if let Some(d) = &s.default {
                check_setting(key, s, d)?;
            }
            if s.kind == SettingKind::Mailbox && (!s.required || s.default.is_some()) {
                return Err(format!(
                    "设置 {key} 是邮箱，要写 \"required\": true，不写 default：由用户选"
                ));
            }
            match (s.kind, &s.send_to, &s.send_as) {
                (SettingKind::Secret, Some(to), Some(how)) => {
                    // net.get、net.send 只能访问默认端口的域名
                    if !valid_domain(to) || to.starts_with("*.") {
                        return Err(format!(
                            "设置 {key} 的 send_to 要写一个域名，如 api.example.com"
                        ));
                    }
                    how.validate().map_err(|e| format!("设置 {key}：{e}"))?;
                    if s.default.is_some() {
                        return Err(format!("设置 {key} 是密钥，不能写默认值"));
                    }
                }
                (SettingKind::Secret, ..) => {
                    return Err(format!("设置 {key} 是密钥，要写 send_to 和 send_as"));
                }
                (_, None, None) => {}
                _ => {
                    return Err(format!(
                        "设置 {key} 的 send_to 和 send_as 只用于 \"type\": \"secret\""
                    ));
                }
            }
        }
        self.check_addresses()?;
        self.check_ports()?;
        self.check_receives()?;
        if self.llm_uses.len() > 20 {
            return Err("llm_uses 超过 20 项".into());
        }
        for (key, u) in &self.llm_uses {
            if !is_name(&key.replace('_', "-")) {
                return Err(format!(
                    "llm_uses 的名字 {key:?} 不合格：用小写字母、数字、下划线"
                ));
            }
            if u.title.trim().is_empty() {
                return Err(format!("llm_uses 的 {key} 没有写 title"));
            }
            check_label("llm_uses 的 title", &u.title, 40)?;
        }
        for t in &self.triggers {
            if t.event == FS_ADDED {
                self.check_watch(t)?;
            }
            if t.event == MAIL_RECEIVED {
                self.check_mail_watch(t)?;
            }
            for (there, what, of) in [
                (t.folder.is_some(), "folder", &[FS_ADDED][..]),
                (t.mailbox.is_some(), "mailbox", &[MAIL_RECEIVED]),
                (
                    t.only_if.is_some(),
                    "only_if",
                    &[FS_ADDED, MAIL_RECEIVED, "timer"],
                ),
            ] {
                if there && !of.contains(&&*t.event) {
                    return Err(format!("{} 事件不能写 {what}", t.event));
                }
            }
            self.check_only_if(t)?;
            if t.event == "timer" {
                match (&t.daily, &t.every) {
                    (Some(d), None) if parse_daily(d).is_some() => {}
                    (None, Some(e)) if parse_every(e).is_some() => {}
                    _ => {
                        return Err(
                            "定时要写 daily（如 \"21:00\"）或 every（如 \"1h\"）之一".into()
                        );
                    }
                }
            } else {
                if t.daily.is_some() || t.every.is_some() || t.if_missed.is_some() {
                    return Err(format!("{} 事件不能写定时参数", t.event));
                }
                if t.event != "manual" && !is_dotted(&t.event) {
                    return Err(format!("不认识的事件类型 {:?}", t.event));
                }
                if t.event == "ui.action" {
                    return Err("不能订阅 ui.action；清单里写 ui，由 act 处理".into());
                }
            }
        }
        for (i, t) in self.triggers.iter().enumerate() {
            if self.triggers[..i].contains(t) {
                return Err(format!("重复的 trigger：{}", t.event));
            }
            // 进度按时间记，同一个时间的两条会混在一起
            let same_time =
                |o: &&Trigger| o.event == "timer" && (&o.daily, &o.every) == (&t.daily, &t.every);
            if t.event == "timer"
                && (self.triggers[..i].iter().filter(same_time)).any(|o| o.only_if != t.only_if)
            {
                return Err("同一个时间的两条定时，only_if 要一样".into());
            }
            if t.event != "timer" && self.triggers[..i].iter().any(|o| o.event == t.event) {
                return Err(format!("同一个事件只能写一个 trigger：{}", t.event));
            }
        }
        for cap in self.provides.keys() {
            if !is_versioned(cap) {
                return Err(format!("实现的能力 {cap:?} 不合格：{NAME_RULE}"));
            }
        }
        for (key, spec) in &self.permissions {
            if key == SECRET {
                return Err("不用写权限 secret：有 \"type\": \"secret\" 的设置就行".into());
            }
            if key == capability::LLM {
                return Err("不用写权限 llm.ask：写了 llm_uses 就行".into());
            }
            if key == capability::SEND
                && let PermissionSpec::Scope(items) = spec
                && items
                    .iter()
                    .any(|i| matches!(i, ScopeItem::Literal(d) if d.starts_with("*.")))
            {
                return Err(format!("权限 {key} 要写明是哪个网站，不能用 *."));
            }
            if capability::chosen().any(|c| c == key) {
                self.check_chosen(key, spec)?;
            }
            if capability::permission_scope(key) == Some(ScopeKind::Mailboxes) {
                self.check_mailbox(key, spec)?;
            }
            match capability::permission_scope(key) {
                Some(ScopeKind::Switch | ScopeKind::OwnData) => {
                    if !matches!(spec, PermissionSpec::Switch(_)) {
                        return Err(format!("权限 {key} 只能写 true 或 false"));
                    }
                }
                Some(scope) => match spec {
                    PermissionSpec::Scope(items) if items.len() > 50 => {
                        return Err(format!("权限 {key} 的范围超过 50 项"));
                    }
                    PermissionSpec::Scope(items) if !items.is_empty() => {
                        for i in items {
                            match i {
                                ScopeItem::Setting { setting }
                                    if !self.settings.contains_key(setting) =>
                                {
                                    return Err(format!("权限 {key} 引用了不存在的设置 {setting}"));
                                }
                                ScopeItem::Setting { setting }
                                    if self.is_mailbox(setting)
                                        && scope != ScopeKind::Mailboxes =>
                                {
                                    return Err(format!(
                                        "设置 {setting} 是邮箱，只能用在 mail.* 的权限里"
                                    ));
                                }
                                ScopeItem::Picked { .. }
                                    if capability::file_content(key).is_none() =>
                                {
                                    return Err(format!(
                                        "权限 {key} 不能写 {{\"picked\": \"file\"}}：当场选的文件只能读"
                                    ));
                                }
                                ScopeItem::Picked { .. } if self.ui.is_none() => {
                                    return Err(format!(
                                        "权限 {key} 写了 {{\"picked\": \"file\"}}，要有 ui：文件是用户在界面里选的"
                                    ));
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => return Err(format!("权限 {key} 要写明范围列表")),
                },
                None => {
                    if !is_versioned(key) {
                        let ns = key.split('.').next().unwrap_or("");
                        let other = !capability::RESERVED.contains(&ns);
                        let hint = match other {
                            true => format!("；别的应用的能力{NAME_RULE}"),
                            false => String::new(),
                        };
                        return Err(format!("不认识的权限 {key:?}{hint}"));
                    }
                    if !matches!(spec, PermissionSpec::Switch(_)) {
                        return Err(format!("权限 {key} 只能写 true 或 false"));
                    }
                }
            }
        }
        limits::check(self)?;
        optional::check(self)?;
        // 用默认设置试算一次，尽早发现写错的范围
        self.effective_permissions(&self.default_settings(), true)?;
        Ok(())
    }

    /// 清单里写不出是哪台设备的哪个端口：只能是用户选的，或都可以。
    fn check_ports(&self) -> Result<(), String> {
        let is_port =
            |k: &String| (self.settings.get(k)).is_some_and(|s| s.kind == SettingKind::Port);
        for (key, spec) in &self.permissions {
            let PermissionSpec::Scope(items) = spec else {
                continue;
            };
            for i in items {
                let right = match i {
                    ScopeItem::Setting { setting } => is_port(setting) == (key == capability::PORT),
                    ScopeItem::Literal(l) => key != capability::PORT || l == ports::ANY,
                    ScopeItem::Picked { .. } => true,
                };
                if !right {
                    return Err(format!(
                        "权限 {key} 的范围不对：连到别的设备的端口用权限 port，范围写 {{\"setting\": …}}，\
                         引用一个 \"type\": \"port\" 的设置，或写 \"*\"，表示用户的设备给的都可以；\
                         这种设置也只能用在 port"
                    ));
                }
            }
        }
        let preset =
            |(_, s): &(&String, &SettingSpec)| s.kind == SettingKind::Port && s.default.is_some();
        match self.settings.iter().find(preset) {
            Some((k, _)) => Err(format!("设置 {k} 是端口，由用户选，不能写默认值")),
            None => Ok(()),
        }
    }

    /// 能收分享来的什么。
    fn check_receives(&self) -> Result<(), String> {
        let all = self.ui.as_ref().map_or(&[][..], |u| &u.receives);
        if all.len() > MAX_RECEIVES {
            return Err(format!("ui.receives 最多 {MAX_RECEIVES} 项"));
        }
        for (i, r) in all.iter().enumerate() {
            r.check()?;
            if all[..i].iter().any(|o| o.action == r.action) {
                return Err(format!("ui.receives 里，表单 {} 写了两项", r.action));
            }
            let read = |k: &str| {
                matches!(self.permissions.get(k), Some(PermissionSpec::Scope(items))
                    if items.iter().any(|i| matches!(i, ScopeItem::Picked { .. })))
            };
            if r.image.is_some()
                && !read(capability::IMAGE_CONTENT)
                && !read(capability::RAW_CONTENT)
            {
                return Err(format!(
                    "ui.receives 要收图片，权限里要写能看它：\"{}\": [{{\"picked\": \"file\"}}]",
                    capability::IMAGE_CONTENT
                ));
            }
        }
        Ok(())
    }

    /// 知道有哪些新文件，和列出这个文件夹看到的一样，所以要有 `fs.list` 的同一项权限。
    fn check_watch(&self, t: &Trigger) -> Result<(), String> {
        let folder = (t.folder.as_ref())
            .ok_or("fs.added 要写 folder：看哪个文件夹，如 {\"setting\": \"folder\"}")?;
        let may = self.permissions.get("fs.list");
        if !matches!(may, Some(PermissionSpec::Scope(items)) if items.contains(folder)) {
            return Err("fs.added 的 folder 要和 fs.list 权限里的一项相同".into());
        }
        Ok(())
    }

    fn is_mailbox(&self, setting: &str) -> bool {
        (self.settings.get(setting)).is_some_and(|s| s.kind == SettingKind::Mailbox)
    }

    /// 知道来了哪些邮件，和列出这个文件夹看到的一样，所以要有 `mail.list` 的同一项权限。
    fn check_mail_watch(&self, t: &Trigger) -> Result<(), String> {
        let at = (t.mailbox.as_ref())
            .ok_or("mail.received 要写 mailbox：看哪个邮箱，如 {\"setting\": \"inbox\"}")?;
        let may = self.permissions.get(MAIL_LIST);
        if !matches!(may, Some(PermissionSpec::Scope(items)) if items.contains(at)) {
            return Err("mail.received 的 mailbox 要和 mail.list 权限里的一项相同".into());
        }
        Ok(())
    }

    /// 看哪个邮箱只能由用户选：引用必填、没有默认值的“邮箱”设置。
    fn check_mailbox(&self, key: &str, spec: &PermissionSpec) -> Result<(), String> {
        let chosen =
            |i: &ScopeItem| matches!(i, ScopeItem::Setting { setting } if self.is_mailbox(setting));
        match spec {
            PermissionSpec::Scope(items) if !items.is_empty() && items.iter().all(chosen) => Ok(()),
            _ => Err(format!(
                "看哪个邮箱只能由用户选：权限 {key} 要写成 [{{\"setting\": \"设置名\"}}]，\
                 那个设置写 \"type\": \"mailbox\"、\"required\": true"
            )),
        }
    }

    fn check_only_if(&self, t: &Trigger) -> Result<(), String> {
        let switch = |k: &String| {
            (self.settings.get(k)).is_some_and(|s| s.kind == SettingKind::Switch && !s.required)
        };
        match &t.only_if {
            Some(k) if !switch(k) => Err(format!(
                "only_if 写的 {k} 要是一个 \"type\": \"switch\" 的设置，而且不是 required"
            )),
            _ => Ok(()),
        }
    }

    /// 范围只能由用户选：引用必填、没有默认值的文件夹设置。
    fn check_chosen(&self, key: &str, spec: &PermissionSpec) -> Result<(), String> {
        let chosen = |i: &ScopeItem| match i {
            ScopeItem::Literal(_) => false,
            // 能不能写在这项权限里，`validate` 另外看
            ScopeItem::Picked { .. } => true,
            ScopeItem::Setting { setting } => self.settings.get(setting).is_some_and(|s| {
                s.kind == SettingKind::Folder && s.required && s.default.is_none()
            }),
        };
        match spec {
            PermissionSpec::Scope(items) if !items.is_empty() && items.iter().all(chosen) => Ok(()),
            _ => Err(format!(
                "{}哪个文件夹只能由用户选：权限 {key} 要写成 [{{\"setting\": \"设置名\"}}]，\
                 那个设置写 \"type\": \"folder\"、\"required\": true，不写 default{}",
                match key {
                    _ if capability::file_content(key).is_some() => "读",
                    capability::COPY => "从哪个文件夹复制到",
                    capability::TRASH => "清理",
                    capability::CHECKSUM => "看",
                    _ => "写进",
                },
                match capability::file_content(key) {
                    Some(_) => "；只读用户在界面里当场选的一个文件，写 [{\"picked\": \"file\"}]",
                    None => "",
                }
            )),
        }
    }

    /// 决定应用读、写哪些文件夹的设置。
    pub fn chosen_folders(&self) -> Vec<&str> {
        let mut out: Vec<_> = capability::chosen()
            .filter_map(|c| match self.permissions.get(c) {
                Some(PermissionSpec::Scope(items)) => Some(items),
                _ => None,
            })
            .flatten()
            .filter_map(|i| match i {
                ScopeItem::Setting { setting } => Some(setting.as_str()),
                ScopeItem::Literal(_) | ScopeItem::Picked { .. } => None,
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// 选定的文件夹里，后来换成了指向别处的符号链接的：（文件夹，现在通到哪里）。
    pub fn moved_folders(
        &self,
        settings: &BTreeMap<String, String>,
        home: &Path,
    ) -> Vec<(String, String)> {
        (self.chosen_folders().into_iter())
            .filter_map(|k| {
                let folder = settings.get(k).filter(|v| !v.is_empty())?;
                Some((
                    folder.clone(),
                    moved_to(folder, home)?.display().to_string(),
                ))
            })
            .collect()
    }

    pub fn default_settings(&self) -> BTreeMap<String, String> {
        self.settings
            .iter()
            .filter_map(|(k, s)| Some((k.clone(), s.default.clone()?)))
            .collect()
    }

    /// 沿用旧版本的设置里仍有效的值，其余用默认值。读、写哪个文件夹只沿用用户
    /// 选过的：旧版本没有用它申请读写文件的话，那个值可能是默认值，也没说过会用来读写。
    pub fn carry_settings(
        &self,
        old: Option<(&Manifest, &BTreeMap<String, String>)>,
    ) -> BTreeMap<String, String> {
        let mut new = self.default_settings();
        let Some((old, values)) = old else {
            return new;
        };
        let (chosen, before) = (self.chosen_folders(), old.chosen_folders());
        for (k, v) in values {
            if chosen.contains(&k.as_str()) && !before.contains(&k.as_str()) {
                continue;
            }
            // 原来是别的类型的，也可能是默认值
            if self.is_mailbox(k) && !old.is_mailbox(k) {
                continue;
            }
            if let Some(s) = self.settings.get(k)
                && check_setting(k, s, v).is_ok()
            {
                new.insert(k.clone(), v.clone());
            }
        }
        new
    }

    pub fn missing_settings(&self, settings: &BTreeMap<String, String>) -> Vec<String> {
        // 只有用到时才要的权限用得着的，那时再填
        let later = optional::only_optional(self, settings);
        self.settings
            .iter()
            .filter(|(k, _)| !later.contains(*k))
            .filter(|(k, s)| s.required && settings.get(*k).is_none_or(|v| v.trim().is_empty()))
            .map(|(k, s)| format!("{k}（{}）", s.title))
            .collect()
    }

    /// 范围里的一条代入设置后的值；设置还没填、当场选的为空。
    fn scope_value(
        &self,
        key: &str,
        item: &ScopeItem,
        settings: &BTreeMap<String, String>,
    ) -> Result<Option<String>, String> {
        let kind = capability::permission_scope(key).ok_or("不认识的权限")?;
        let (value, setting) = match item {
            ScopeItem::Literal(s) => (s.clone(), None),
            ScopeItem::Picked { .. } => return Ok(None),
            ScopeItem::Setting { setting } => {
                match settings.get(setting).filter(|v| !v.is_empty()) {
                    Some(v) => (v.clone(), self.settings.get(setting)),
                    None => return Ok(None),
                }
            }
        };
        Ok(Some(match kind {
            ScopeKind::Domains => {
                if let Some(SettingSpec {
                    send_to: Some(site),
                    send_as: Some(SendAs::Address { url }),
                    ..
                }) = setting
                {
                    return Ok(Some(secrets::address_mark(&value, site, url, None)));
                }
                let v = match setting {
                    Some(s) if s.kind == SettingKind::Url => url::Url::parse(&value)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_string))
                        .ok_or(format!("{value:?} 不是有效的网址"))?,
                    _ => value,
                };
                if !valid_domain(&v) {
                    return Err(format!("{key} 的范围 {v:?} 不是有效的域名"));
                }
                v
            }
            ScopeKind::Ports if value != ports::ANY && ports::read(&value).is_none() => {
                return Err(format!("{key} 的范围 {value:?} 不是选好的端口"));
            }
            ScopeKind::Folders if !valid_folder(&value) => {
                return Err(format!(
                    "{key} 的范围 {value:?} 要写绝对路径或以 ~/ 开头，且不能含 ..、连续的 / 或控制字符"
                ));
            }
            ScopeKind::Mailboxes if Place::read(&value).is_none() => {
                return Err(format!("{key} 的范围 {value:?} 不是选好的邮箱"));
            }
            ScopeKind::Events
                if !value.starts_with(&format!("{}.", self.id)) || !is_dotted(&value) =>
            {
                return Err(format!(
                    "{key} 的范围 {value:?} 不合格：要写成“{}.名字”",
                    self.id
                ));
            }
            _ => value,
        }))
    }

    /// 清单里的每一条权限，和它现在的范围。
    pub fn items(&self, settings: &BTreeMap<String, String>) -> Vec<ItemNow> {
        let mut out: Vec<ItemNow> = vec![];
        let mut add = |permission: &str, item: Option<ScopeItem>, scope, shown| {
            let of = PermissionItem {
                permission: permission.into(),
                item,
            };
            if !out.iter().any(|i| i.of == of) {
                let limits = self.limits.get(&of.to_string());
                out.push(ItemNow {
                    group: optional::group_of(self, &of.to_string(), settings),
                    limits: limits.map(|l| l.now(&of, settings)),
                    of,
                    scope,
                    shown,
                });
            }
        };
        for (key, spec) in &self.permissions {
            match spec {
                PermissionSpec::Switch(false) => {}
                PermissionSpec::Switch(true) => add(key, None, Some(Scope::On), None),
                PermissionSpec::Scope(items) => {
                    let kind = capability::permission_scope(key);
                    for i in items {
                        if let ScopeItem::Picked { .. } = i {
                            let scope = Scope::Picked(vec![key.clone()]);
                            add(key, Some(i.clone()), Some(scope), Some(WHAT.into()));
                            continue;
                        }
                        let value = self.scope_value(key, i, settings).ok().flatten();
                        let scope = value.clone().map(|v| scope_of(kind, vec![v]));
                        let shown = value.map(|v| match kind {
                            Some(ScopeKind::Ports) => ports::shown(&v).to_string(),
                            Some(ScopeKind::Mailboxes) => Place::shown(&v),
                            _ => secrets::site_shown(&v, None),
                        });
                        add(key, Some(i.clone()), scope, shown);
                    }
                }
            }
        }
        for (key, u) in &self.llm_uses {
            let item = ScopeItem::Literal(key.clone());
            let title = Some(u.title.clone());
            add(capability::LLM, Some(item), Some(Scope::On), title);
        }
        for (key, s) in &self.settings {
            if s.kind == SettingKind::Secret {
                let id = settings.get(key).filter(|v| !v.is_empty());
                let scope = id.map(|id| Scope::Secrets(vec![id.clone()]));
                let item = ScopeItem::Setting {
                    setting: key.clone(),
                };
                add(SECRET, Some(item), scope, Some(s.title.clone()));
            }
        }
        out
    }

    /// 代入设置，得到实际权限。`lenient`：跳过还没填的设置；只有用到时才要的权限用得着的总是跳过。
    pub fn effective_permissions(
        &self,
        settings: &BTreeMap<String, String>,
        lenient: bool,
    ) -> Result<Permissions, String> {
        let mut out = BTreeMap::new();
        let later = optional::only_optional(self, settings);
        let mut picked = vec![];
        for (key, spec) in &self.permissions {
            let items = match spec {
                PermissionSpec::Switch(false) => continue,
                PermissionSpec::Switch(true) => {
                    out.insert(key.clone(), Scope::On);
                    continue;
                }
                PermissionSpec::Scope(items) => items,
            };
            let kind = capability::permission_scope(key).ok_or("不认识的权限")?;
            let mut list = vec![];
            for item in items {
                if let ScopeItem::Picked { .. } = item {
                    picked.push(key.clone());
                    continue;
                }
                let value = match (self.scope_value(key, item, settings)?, item) {
                    (Some(v), _) => v,
                    (None, ScopeItem::Setting { setting })
                        if !lenient && !later.contains(setting) =>
                    {
                        return Err(format!("设置 {setting} 还没有填"));
                    }
                    _ => continue,
                };
                if !list.contains(&value) {
                    list.push(value);
                }
            }
            out.insert(key.clone(), scope_of(Some(kind), list));
        }
        if !picked.is_empty() {
            picked.dedup();
            out.insert(PICKED.into(), Scope::Picked(picked));
        }
        if !self.llm_uses.is_empty() {
            out.insert(capability::LLM.into(), Scope::On);
        }
        let mut list: Vec<String> = vec![];
        for (key, s) in &self.settings {
            if s.kind == SettingKind::Secret
                && let Some(v) = settings
                    .get(key)
                    .filter(|v| !v.is_empty() && !list.contains(v))
            {
                list.push(v.clone());
            }
        }
        if !list.is_empty() {
            out.insert(SECRET.into(), Scope::Secrets(list));
        }
        Ok(out)
    }
}

fn scope_of(kind: Option<ScopeKind>, list: Vec<String>) -> Scope {
    match kind {
        Some(ScopeKind::Folders) => Scope::Folders(list),
        Some(ScopeKind::Domains) => Scope::Domains(list),
        Some(ScopeKind::Ports) => Scope::Ports(list),
        Some(ScopeKind::Mailboxes) => Scope::Mailboxes(list),
        _ => Scope::Events(list),
    }
}

pub fn check_setting(key: &str, spec: &SettingSpec, value: &str) -> Result<(), String> {
    if value.len() > 4000 {
        return Err(format!("设置 {key} 太长"));
    }
    if value.is_empty() {
        return Ok(());
    }
    match spec.kind {
        SettingKind::Text => Ok(()),
        SettingKind::Switch if value == ON => Ok(()),
        SettingKind::Switch => Err(format!("设置 {key} 是开关，要写 {ON}，或留空表示关着")),
        SettingKind::Secret => secrets::check_id(value).map_err(|e| format!("设置 {key}：{e}")),
        SettingKind::Port if ports::read(value).is_some() => Ok(()),
        SettingKind::Port => Err(format!("设置 {key} 要从别的设备给的端口里选")),
        SettingKind::Mailbox if Place::read(value).is_some() => Ok(()),
        SettingKind::Mailbox => Err(format!(
            "设置 {key} 要写加好的邮箱和里面的文件夹，如 me@example.com/INBOX"
        )),
        SettingKind::Folder if valid_folder(value) => Ok(()),
        SettingKind::Folder => Err(format!(
            "设置 {key} 要写绝对路径或以 ~/ 开头，且不能含 ..、连续的 / 或控制字符"
        )),
        SettingKind::Url => match url::Url::parse(value) {
            Ok(u) if u.scheme() == "https" && u.host_str().is_some_and(valid_domain) => Ok(()),
            _ => Err(format!("设置 {key} 要写 https:// 开头的网址")),
        },
    }
}

/// `~` 换成 home。
pub fn expand_home(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/") {
        // 以 / 开头的会被 join 当成绝对路径
        home.join(rest.trim_start_matches('/'))
    } else {
        PathBuf::from(path)
    }
}
