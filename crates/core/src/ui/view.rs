//! 界面描述的格式，和收到后的检查。种类固定，没有链接和网页代码；由前端照着画。
//! 图片只写是哪个文件，由核心查过权限再交给前端（picture.rs）。
//! TypeScript 声明和 JSON Schema 都由这里的类型生成（见 codegen.rs）。

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use super::look::{Color, Icon};
use crate::{
    capability::{ChatMessage, ChatRole},
    qr::{self, Qr},
    text::{clip, is_deceptive},
};

/// 整个界面写成 JSON 最多多少字节、嵌套几层、有几个部件。
pub const MAX_BYTES: usize = 1 << 20;
pub(super) const MAX_LEVELS: usize = 12;
const MAX_NODES: usize = 5000;
/// 全部的行、格子、点、选项等加起来：再多网页会卡住。
const MAX_PARTS: usize = 20_000;
pub(super) const MAX_ITEMS: usize = 500;
pub(super) const MAX_ROWS: usize = 500;
const MAX_COLUMNS: usize = 20;
pub(super) const MAX_POINTS: usize = 200;
const MAX_FIELDS: usize = 30;
/// 图上的数再大，算坐标时会溢出，画不出来。
const MAX_NUMBER: f64 = 1e15;
pub(super) const MAX_OPTIONS: usize = 200;
pub(super) const MAX_TABS: usize = 8;
/// 前后翻的分页最多几页，日历最多翻几个月。
pub(super) const MAX_PAGES: usize = 60;
const MAX_MONTHS: usize = 36;
/// 列表的一条最多几个常用操作。
const MAX_QUICK: usize = 3;
pub(super) const MAX_TAGS: usize = 6;
pub(super) const MAX_MINI: usize = 120;
/// 首页的要点里，小图最多几个数、最多几件事。
pub(super) const MAX_GLANCE_MINI: usize = 31;
pub(super) const MAX_TODOS: usize = 3;
pub(super) const MAX_ENTRIES: usize = 100;
/// 画布有几块，每块的 data 多大。
const MAX_CANVASES: usize = 4;
pub(super) const MAX_CANVAS_DATA: usize = 256 * 1024;
/// 一块画布能画几张图片。
pub(super) const MAX_CANVAS_IMAGES: usize = 12;
/// 画布最多能放大几倍。
pub(super) const MAX_ZOOM: f64 = 8.0;
/// 整个界面最多几个二维码：格子都在这一次给前端。
pub(super) const MAX_QRS: usize = 50;
/// 对话最多几条，每条多长。
pub(super) const MAX_SAYS: usize = 300;
pub(super) const MAX_SAY: usize = 50_000;
/// 全部加起来最多多少行。
pub(super) const MAX_SAY_LINES: usize = 15_000;
/// 整个界面的图片，同一张出现几次算几张。
pub(super) const MAX_PICTURES: usize = 200;
pub(super) const MAX_PATH: usize = 4096;
/// 图里最多几组数。
const MAX_SERIES: usize = 4;
pub(super) const MAX_TEXT: usize = 20_000;
/// 按钮、标题等短文字。
pub(super) const MAX_LABEL: usize = 40;
pub(super) const MAX_LINE: usize = 500;
/// 标签、日历格子里的字。
pub(super) const MAX_SHORT: usize = 12;
/// 操作名和操作带的数据。
pub const MAX_ACTION_NAME: usize = 64;
pub(super) const MAX_ACTION_DATA: usize = 10_000;

/// 点了之后交给 `act` 的内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Action {
    /// 操作名，由你自己起，如 "add"
    pub name: String,
    /// 带给 `act` 的数据，如这一条的编号
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

/// 用户的一次操作，`act` 的第一个参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UiAction {
    /// 操作名
    pub name: String,
    /// 部件里写的 `data`，没写是 null
    pub data: Value,
    /// 表单里填的，都是文字，没填的是空文字；开关是 "true" 或 "false"，多选的一行一个，选文件的是文件名；
    /// 勾选框是 `checked`："true" 或 "false"，勾选之后的样子；换先后是 `order` 和 `key`，见 `list` 的 `reorder`
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Title,
    Strong,
    Hint,
    /// 要读的长文，如文章、总结
    Article,
    /// 要抄到别处去的一小段，如地址、编号、命令：单独一行，旁边有复制
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    Primary,
    Danger,
    /// 整个应用最常做的事，如“记一笔”；最多一个，总是够得着
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StatStyle {
    /// 整个界面最要紧的那个数，放在最上面
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckStyle {
    /// 要做的事，勾了就划掉
    Task,
    /// 开关
    Switch,
}

/// 不带说明的小图，看个大概。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mini {
    pub kind: MiniKind,
    /// 从旧到新。`trend` 写原来的数；`days` 写做到了几成，0 到 1，不是次数、杯数：目标 8 杯喝了 6 杯写 0.75，超过目标写 1
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MiniKind {
    /// 走势，如价格、体重
    Trend,
    /// 每天做到了多少，0 到 1，如打卡
    Days,
}

/// 要点里的一件事，只能看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlanceTodo {
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

/// 应用现在最要紧的一条，如 { label: "这个月", value: "¥3,404" }。`mini` 和 `todos` 只能写一样。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Glance {
    /// 最多 10 个字，超过会截短
    pub label: String,
    /// 写好单位，超过 14 个字会截短
    pub value: String,
    /// 最多 31 个数，多了只画最后的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mini: Option<Mini>,
    /// 最前面的几件事，只显示前 3 件
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<GlanceTodo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Good,
    Bad,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tag {
    /// 最多 12 个字，超过会截短
    pub text: String,
    /// 是好事、坏事还是要留意；只是分类就不写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    pub label: String,
    pub children: Vec<View>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TabsStyle {
    /// 前后翻的，如一个月一页，从早到晚写；不写就是并列的几块
    Pages,
}

/// 一个选项：只有字就直接写文字；分类配上图标和颜色，更好认。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    untagged,
    expecting = "选项要写成文字，或 { label: \"吃饭\", icon: \"food\", color: \"orange\" }"
)]
pub enum Choice {
    Plain(String),
    Look(ChoiceLook),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChoiceLook {
    /// 显示的字，选了它 `values` 里就是这个
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

impl Choice {
    pub fn label(&self) -> &str {
        match self {
            Self::Plain(s) => s,
            Self::Look(c) => &c.label,
        }
    }
}

/// 对列表里一条常做的操作，如“明天再做”。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuickAction {
    /// 最多 12 个字，超过会截短
    pub label: String,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    /// 不能写 main
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<ButtonStyle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Bar,
    Line,
    /// 各占多少；数不能是负的
    Share,
    /// 每个点从低到高的一条，如血压；`series` 是低的和高的叫什么，如 ["低压", "高压"]
    Range,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Multiline,
    Number,
    /// 值是 "2026-12-27" 这样的文字
    Date,
    /// 值是 "21:30" 这样的文字
    Time,
    /// 从 `options` 里选一个
    Select,
    /// 从 `options` 里选几个，值是一行一个
    Multi,
    /// 开关，值是 "true" 或 "false"
    Toggle,
    /// 由用户当场选一个文件，值是文件名，没选是空文字
    File,
}

/// 表单里的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// 在 `values` 里的名字
    pub name: String,
    pub label: String,
    /// file 是由用户当场选一个文件，值是文件名；`act` 里用 `fs.read` 等读它，`path` 写 `picked:字段名`，那项权限写 `[{"picked": "file"}]`
    pub kind: FieldKind,
    /// 只用于 file：要的是一张照片。手机上用户可以当场拍，也可以从相册选；电脑上选一个图片文件。用 `fs.read_image` 读
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub photo: bool,
    /// 一开始填着的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// 只用于 select 和 multi，而且必须写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<Choice>>,
    /// 只用于 number；两个都写就有加减按钮
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// 怎么填，一句话
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    /// 每一条不同，而且不随位置变，如编号
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    /// 代替图标的缩略图，写法和 `image` 的 `path` 一样；要有 `title`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// 属于哪一类，同一类用同一种颜色；不写就是应用的颜色
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    /// 类别的名字，最多 12 个字，超过会截短。外面的 column 写了 `search`，就能按它筛
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// 右边突出的值，如金额
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// 对值的补充，如 "−¥100"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// 0 到 1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    /// 如每天有没有做到，最多 120 个数，多了只画最后的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mini: Option<Mini>,
    /// 直接放在这一行里的，如勾选框；和 `title` 至少写一样。
    /// 要做的事：写 `title`、`tags` 等，这里放一个 `"style": "task"` 的勾选框，它就在最前面
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<View>,
    /// 点这一行做的操作；和 `detail` 只能写一样
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// 点这一行弹出的内容：全部信息、改它的表单、删除按钮等
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detail: Vec<View>,
    /// 对这一条常做的操作，最多 3 个：手机上往左滑这一行就露出来，也总在弹出的内容里，`detail` 里不要重复写
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quick: Vec<QuickAction>,
}

/// 日程里的一件事。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// 每一件不同
    pub key: String,
    /// "09:30"
    pub start: String,
    /// 不写就是只有开始的时刻
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 属于哪一类，同一类用同一种颜色
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    /// 点它做的操作；和 `detail` 只能写一样
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// 点它弹出的内容
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detail: Vec<View>,
}

/// 日历里的一天。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Day {
    /// "2026-12-27"，在 `month` 里；写了 `from`、`to` 的，在它们之间
    pub date: String,
    /// 深浅，1 到 4
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    /// 正在看的那一天
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    /// 日期下面的几个字
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 点这一天做的操作；和 `detail` 只能写一样
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// 点这一天弹出的内容
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detail: Vec<View>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub label: String,
    /// 图里有几组数时，按 `series` 的顺序写成一列，如 [128, 82]
    pub value: Values,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Values {
    One(f64),
    Many(Vec<f64>),
}

impl Values {
    pub fn all(&self) -> &[f64] {
        match self {
            Self::One(v) => std::slice::from_ref(v),
            Self::Many(v) => v,
        }
    }
}

/// 一个部件。整个界面也是一个部件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum View {
    Column {
        /// 首页的应用卡片上显示的一条；只能写在最外面的 column 上
        #[serde(default, skip_serializing_if = "Option::is_none")]
        glance: Option<Glance>,
        /// 能搜索里面全部 `list` 的条目，条目写了 `category` 的还能按类别筛；在网页里筛，不运行应用。
        /// 只包住要搜的那几个列表，条目少时不显示
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        search: bool,
        /// 代替 `search`：存下的比界面上放得下的多时，也能搜到没显示出来的。用户在搜什么会交给 `view` 的
        /// `context.search`，这时里面只放找到的，如用 `state.list` 的 `contains` 找；整个界面最多一处。
        /// 里面还可以有写了 `search` 的，那里只剩按类别筛
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        search_all: bool,
        /// 界面开着时，到这个时刻再画一次，如倒计时结束、过了零点；是 `time.now` 那样的毫秒数，
        /// 只能写在最外面的 column 上。不会通知，也不运行 `act`；接连几次至少隔 10 秒
        #[serde(default, skip_serializing_if = "Option::is_none")]
        redraw_at: Option<i64>,
        children: Vec<View>,
    },
    Row {
        children: Vec<View>,
    },
    /// 按宽度自动分成几列
    Grid {
        children: Vec<View>,
    },
    Card {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<Icon>,
        /// 写了就能收起、展开；true 是一开始收着，这时要有 `title`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collapsed: Option<bool>,
        children: Vec<View>,
    },
    /// 分页，切换时不运行应用
    Tabs {
        tabs: Vec<Tab>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<TabsStyle>,
        /// 一开始看哪一页，写它的 `label`；不写就是第一页
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<String>,
    },
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<TextStyle>,
    },
    /// 突出的一个数或一句话
    Stat {
        label: String,
        /// 写好单位，如 "¥3,404.50"
        value: String,
        /// 补充的一句
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// 0 到 1，画成进度条
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<Icon>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<StatStyle>,
        /// 数字旁边的短评，如 "正常"
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<Tag>,
        /// 最近的走势，最多 120 个数
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mini: Option<Mini>,
    },
    /// 用户文件夹里的一张图片，点了看大的；`grid` 里全是它就是相册。要有权限 `fs.read_image`
    Image {
        /// 绝对路径或以 `~/` 开头，不能写网址
        path: String,
        /// 图里是什么，看不见图的人靠它
        alt: String,
        /// 图下面的话
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// 二维码，由系统画，给别的手机扫：连 Wi-Fi、打开网址、存名片。用户能展开看里面写了什么
    Qr {
        /// 扫出来的文字，最多 1000 字节（汉字一个算 3 字节）
        text: String,
        /// 扫了会怎样，如 "扫一扫，连家里的 Wi-Fi"
        label: String,
        /// 下面补充的一句，如 Wi-Fi 的名称
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// 系统编好的格子
        #[schemars(skip)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<Qr>,
    },
    List {
        /// 这一组的标题，如日期
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// 标题右边的话，如这一天的合计
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        items: Vec<ListItem>,
        /// 一条都没有时显示的话
        empty: String,
        /// 写了就能拖着换先后，排好后做这个操作：`values.order` 是全部条目新的先后，一行一个 `key`；
        /// `values.key` 是挪动的那一条。先后由应用自己存，存一份 `key` 的数组就够
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reorder: Option<Action>,
    },
    Button {
        label: String,
        action: Action,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<Icon>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<ButtonStyle>,
    },
    /// 一个按钮，点了弹出一块内容，如填一条新记录的表单；提交成功后自己关上。
    /// 里面和各处的 `detail` 里都不能再放 `popup`、`canvas`，列表不能写 `detail`、`quick`、`reorder`，按钮写进条目的 `children`
    Popup {
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<Icon>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<ButtonStyle>,
        children: Vec<View>,
    },
    Checkbox {
        label: String,
        checked: bool,
        action: Action,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<CheckStyle>,
    },
    Form {
        fields: Vec<Field>,
        /// 提交按钮上的字
        submit: String,
        action: Action,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Chart {
        kind: ChartKind,
        title: String,
        /// 有几组数时每组的名字，如 ["高压", "低压"]；柱状图和折线图能用
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        series: Vec<String>,
        /// 标出一段，如正常范围 [60, 140] 或一条线 [100, 100]；share 不能用
        #[serde(default, skip_serializing_if = "Option::is_none")]
        band: Option<Vec<f64>>,
        points: Vec<Point>,
    },
    /// 一个月的日历，或一周的日期条；`month` 和 `week` 只写一样
    Calendar {
        /// "2026-12"
        #[serde(default, skip_serializing_if = "Option::is_none")]
        month: Option<String>,
        /// 那一周里的任意一天，如 "2026-12-27"
        #[serde(default, skip_serializing_if = "Option::is_none")]
        week: Option<String>,
        /// 最早能翻到哪个月，如 "2026-07"；和 `month` 一起写，翻的时候不运行应用
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        /// 最晚能翻到哪个月；不写就是 `month`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        /// 只写有内容的那些天
        days: Vec<Day>,
    },
    /// 一天的时间轴，从早到晚按时刻排；是今天就标出现在
    Schedule {
        /// "2026-12-27"
        date: String,
        entries: Vec<Entry>,
        /// 一件都没有时显示的话
        empty: String,
    },
    /// 应用自己画的一块，见 `Canvas`。只在别的部件做不到时用，如拖着排、画图、小游戏。
    /// 不能放在 `popup` 和 `detail` 里
    Canvas {
        /// 用哪块画布：`main.ts` 里 `export const 名字: Canvas` 的名字
        name: String,
        /// 是什么，如 "看板"；看不见屏幕的人靠它，时间线里也写它
        label: String,
        /// 交给它显示的内容
        #[serde(default)]
        data: Value,
        /// 画布里要画的图片，最多 12 张：名字（字母、数字、下划线）→ 文件，写法和 `image` 的 `path` 一样，也要权限
        /// `fs.read_image`。画布的代码里用 `g.image(名字, …)` 画，只认名字
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        images: BTreeMap<String, String>,
        /// 用户能放大看，最多几倍（大于 1，最多 8）：地图、大图、平面图才写。两指、滚轮、键盘、还原都由系统做，
        /// 画布收到的位置已经换算好
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom: Option<f64>,
        /// 会发声（`env.sound`），小游戏等才写；系统会放一个静音的按钮
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sound: bool,
    },
    /// 和模型的对话：两边的话，和下面的输入框。模型的回答由系统边生成边显示、可以停止，不用应用管；
    /// `act` 里用 `llm.ask` 的 `messages` 问。整个界面最多一个，写在最后；不能放在 `popup` 和 `detail` 里
    Chat {
        /// 存着的对话，旧的在前，只给最近 100 条左右。模型的话里的粗体、列表、代码块会画出来
        messages: Vec<ChatMessage>,
        /// 用户说一句做的操作，说的话在 `values.text`。最后一条是用户说的、还没有回答时，
        /// 界面上有“再试一次”，做的是同一个操作，但没有 `values.text`：照存着的再问
        action: Action,
        /// 还没有说过话时显示的，如能聊什么
        empty: String,
        /// 系统填的：还有几条更早的没有显示
        #[schemars(skip)]
        #[serde(default, skip_serializing_if = "is_zero")]
        earlier: usize,
    },
    /// 自己走动的时间：只写 `to` 是倒计时，只写 `from` 是从那时起过了多久，都写还有进度。
    /// 都是 `time.now` 那样的毫秒数。到点不会运行应用，也不会通知
    Timer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<i64>,
        /// 停在这个时刻不走了
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paused_at: Option<i64>,
        /// 到点后显示的话
        #[serde(default, skip_serializing_if = "Option::is_none")]
        done: Option<String>,
    },
    /// 系统的说明：这里有没显示完的，或有一处用不了。应用写了算错，见 `fit.rs`
    #[schemars(skip)]
    Notice {
        /// 说的是应用的哪一个
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        text: String,
        /// 有东西用不了时，给写应用的看的
        #[serde(default, skip_serializing)]
        hint: Option<String>,
    },
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// 只用来一起生成声明。
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct UiTypes {
    view: View,
    action: UiAction,
}

/// 界面里的一块画布。
#[derive(Debug, Clone)]
pub struct Placed<'a> {
    pub name: &'a str,
    /// 交给它的内容
    pub data: &'a Value,
    /// 能画的图片的名字
    pub images: Vec<&'a str>,
    /// 能放大
    pub zoom: bool,
    /// 会发声
    pub sound: bool,
}

/// 核对应用返回的界面，太长、太多的先换成放得下的样子。出错时说明是哪一处，给写应用的人看。
pub fn check(v: &Value) -> Result<View, String> {
    let mut v = v.clone();
    super::fit::shorten_chat(&mut v)?;
    if v.to_string().len() > MAX_BYTES {
        return Err(format!("界面超过 {} MB", MAX_BYTES >> 20));
    }
    let mut w = Walk {
        nodes: 0,
        parts: 0,
        pictures: 0,
        canvases: BTreeSet::new(),
        forms: BTreeSet::new(),
        main: false,
        popped: false,
        searching: false,
        searched: false,
        chat: false,
    };
    let v = super::fit::fit(&v)?;
    w.node(&v, "界面", 1)?;
    serde_json::from_value(v).map_err(|e| format!("界面不合格：{e}"))
}

struct Walk {
    nodes: usize,
    parts: usize,
    pictures: usize,
    /// 已经有的画布
    canvases: BTreeSet<String>,
    /// 已经有的表单：操作名 + 数据
    forms: BTreeSet<String>,
    /// 已经有最常做的事
    main: bool,
    /// 正在看弹出的内容
    popped: bool,
    /// 在能搜索的 column 里
    searching: bool,
    /// 已经有能搜全部的 column
    searched: bool,
    /// 已经有对话
    chat: bool,
}

fn label(at: &str, what: &str, s: &str, max: usize) -> Result<(), String> {
    if s.trim().is_empty() {
        return Err(format!("{at} 的 {what} 是空的"));
    }
    line(at, what, s, max)
}

fn line(at: &str, what: &str, s: &str, max: usize) -> Result<(), String> {
    match s.chars().count() > max {
        true => Err(format!("{at} 的 {what} 超过 {max} 个字")),
        false => Ok(()),
    }
}

fn count(at: &str, what: &str, n: usize, max: usize) -> Result<(), String> {
    match n > max {
        true => Err(format!("{at} 有 {n} {what}，最多 {max}")),
        false => Ok(()),
    }
}

pub fn check_action(at: &str, a: &Action) -> Result<(), String> {
    label(at, "操作名", &a.name, MAX_ACTION_NAME)?;
    if a.name.chars().any(is_deceptive) {
        return Err(format!("{at} 的操作名里不能有换行等控制字符"));
    }
    if a.data.to_string().len() > MAX_ACTION_DATA {
        return Err(format!(
            "{at} 的操作带的 data 超过 {MAX_ACTION_DATA} 字节；只带编号，内容在 act 里再读"
        ));
    }
    Ok(())
}

pub fn is_date(s: &str) -> bool {
    s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn is_month(s: &str) -> bool {
    s.len() == 7 && is_date(&format!("{s}-01"))
}

/// 从公元 0 年起第几个月，只用在核对过的上。
fn month_no(s: &str) -> usize {
    let n = |s: &str| s.parse::<usize>().unwrap_or_default();
    n(&s[..4]) * 12 + n(&s[5..])
}

/// 日历画的是哪些天。
#[derive(Clone, Copy)]
enum Span<'a> {
    /// 从哪个月到哪个月
    Months(&'a String, &'a String),
    Week(Option<chrono::IsoWeek>),
}

/// 从周一算起的哪一周。
fn week_of(s: &str) -> Option<chrono::IsoWeek> {
    use chrono::Datelike;
    (chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()).map(|d| d.iso_week())
}

pub fn is_time(s: &str) -> bool {
    s.len() == 5 && chrono::NaiveTime::parse_from_str(s, "%H:%M").is_ok()
}

fn check_mini(at: &str, m: &Option<Mini>, max: usize) -> Result<(), String> {
    let Some(m) = m else { return Ok(()) };
    count(at, "个 mini 的数", m.values.len(), max)?;
    let fine = |v: &&f64| match m.kind {
        MiniKind::Trend => v.abs() <= MAX_NUMBER,
        MiniKind::Days => (0.0..=1.0).contains(*v),
    };
    match m.values.iter().find(|v| !fine(v)) {
        Some(v) => Err(format!(
            "{at} 的 mini 画不出 {v}：days 要在 0 到 1 之间，trend 不能太大"
        )),
        None => Ok(()),
    }
}

fn check_progress(at: &str, p: Option<f64>) -> Result<(), String> {
    match p {
        Some(p) if !(0.0..=1.0).contains(&p) => {
            Err(format!("{at} 的 progress 要在 0 到 1 之间，得到的是 {p}"))
        }
        _ => Ok(()),
    }
}

/// 一次点击只能做一件事。
fn one_way(at: &str, action: &Option<Action>, detail: bool) -> Result<(), String> {
    match action {
        Some(_) if detail => Err(format!("{at} 的 action 和 detail 只能写一样")),
        Some(a) => check_action(at, a),
        None => Ok(()),
    }
}

fn check_field(at: &str, f: &Field) -> Result<(), String> {
    label(at, "name", &f.name, MAX_ACTION_NAME)?;
    label(at, "label", &f.label, 100)?;
    let value = f.value.as_deref().unwrap_or_default();
    line(at, "value", value, MAX_TEXT)?;
    line(at, "hint", f.hint.as_deref().unwrap_or_default(), 200)?;
    if f.kind != FieldKind::Number && (f.min.is_some() || f.max.is_some()) {
        return Err(format!("{at} 不是 number，不能写 min、max"));
    }
    if let (Some(a), Some(b)) = (f.min, f.max)
        && a >= b
    {
        return Err(format!("{at} 的 min 要小于 max"));
    }
    if f.photo && f.kind != FieldKind::File {
        return Err(format!(
            "{at} 的 photo 只能和 kind: \"file\" 一起写：要的是照片"
        ));
    }
    if f.kind == FieldKind::File && !value.is_empty() {
        return Err(format!(
            "{at} 是 file，不能写 value：选哪个文件只能由用户决定"
        ));
    }
    match (f.kind, &f.options) {
        (FieldKind::Multi, Some(o)) if !o.is_empty() => {
            check_choices(at, o)?;
            for x in o.iter().map(Choice::label) {
                if x.contains('\n') {
                    return Err(format!("{at} 的选项里不能换行"));
                }
            }
            if !are_options(o, value) {
                return Err(format!("{at} 的 value 不在 options 里；多个的一行一个"));
            }
        }
        (FieldKind::Select, Some(o)) if !o.is_empty() => {
            check_choices(at, o)?;
            if !value.is_empty() && !o.iter().any(|x| x.label() == value) {
                return Err(format!("{at} 的 value 不在 options 里"));
            }
        }
        (FieldKind::Select | FieldKind::Multi, _) => {
            return Err(format!("{at} 是 select 或 multi，要写 options"));
        }
        (_, Some(_)) => return Err(format!("{at} 不是 select 或 multi，不能写 options")),
        (FieldKind::Time, _) if !value.is_empty() && !is_time(value) => {
            return Err(format!("{at} 的 value 要写成 \"21:30\" 这样，或不写"));
        }
        (FieldKind::Toggle, _) if !["", "true", "false"].contains(&value) => {
            return Err(format!("{at} 的 value 只能是 \"true\" 或 \"false\""));
        }
        (FieldKind::Number, _) if !value.is_empty() && value.parse::<f64>().is_err() => {
            return Err(format!("{at} 的 value 不是数字"));
        }
        (FieldKind::Date, _) if !value.is_empty() && !is_date(value) => {
            return Err(format!("{at} 的 value 要写成 \"2026-12-27\" 这样，或不写"));
        }
        _ => {}
    }
    Ok(())
}

fn check_choices(at: &str, all: &[Choice]) -> Result<(), String> {
    count(at, "个选项", all.len(), MAX_OPTIONS)?;
    all.iter()
        .try_for_each(|x| label(at, "选项", x.label(), 100))
}

/// 一行一个，都在选项里，没有重复。
pub fn are_options(options: &[Choice], value: &str) -> bool {
    let mut seen = BTreeSet::new();
    value.is_empty()
        || (value.split('\n')).all(|v| options.iter().any(|o| o.label() == v) && seen.insert(v))
}

/// 在哪里、它自己、原来写的。
type Each<T> = (String, T, Map<String, Value>);

/// 取出子部件，剩下的照格式解析。子部件另外逐个检查，出错才说得清是哪一个。
fn shallow<T: DeserializeOwned>(
    o: &Map<String, Value>,
    nested: &[&str],
    at: &str,
) -> Result<T, String> {
    let rest: Map<String, Value> = o
        .iter()
        .map(|(k, v)| {
            let v = match nested.contains(&k.as_str()) && v.is_array() {
                true => Value::Array(vec![]),
                false => v.clone(),
            };
            (k.clone(), v)
        })
        .collect();
    serde_json::from_value(rest.into()).map_err(|e| format!("{at} 不合格：{e}"))
}

fn array<'a>(o: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    o.get(key).and_then(Value::as_array).map_or(&[], |v| v)
}

impl Walk {
    fn picture(&mut self, at: &str, path: &str) -> Result<(), String> {
        if !(path.starts_with('/') || path.starts_with("~/")) {
            return Err(format!(
                "{at} 要写图片文件的绝对路径，或以 ~/ 开头；不能写网址、base64，得到的是 {:?}",
                clip(path, 60)
            ));
        }
        if path.len() > MAX_PATH || path.chars().any(char::is_control) {
            return Err(format!("{at} 的图片路径太长，或有控制字符"));
        }
        self.pictures += 1;
        match self.pictures > MAX_PICTURES {
            true => Err(format!(
                "界面里的图片超过 {MAX_PICTURES} 张；多的分页，或只放最近的"
            )),
            false => Ok(()),
        }
    }

    /// 又有 `n` 样要画的东西。
    fn parts(&mut self, n: usize) -> Result<(), String> {
        self.parts += n;
        match self.parts > MAX_PARTS {
            true => Err(format!(
                "界面里的内容太多：文字的行、表格的格子、图上的点等加起来超过 {MAX_PARTS}"
            )),
            false => Ok(()),
        }
    }

    fn nodes(&mut self, all: &[Value], at: &str, level: usize) -> Result<(), String> {
        for (i, v) in all.iter().enumerate() {
            self.node(v, &format!("{at}.children[{i}]"), level)?;
        }
        Ok(())
    }

    /// 弹出的内容。
    fn popped(&mut self, all: &[Value], at: &str, level: usize) -> Result<(), String> {
        if all.is_empty() {
            return Ok(());
        }
        if self.popped {
            return Err(format!(
                "{at}：弹出的内容里不能再弹出别的：列表的 detail、quick 都不能写，要点的按钮、要填的表单直接写进 children"
            ));
        }
        self.popped = true;
        for (i, v) in all.iter().enumerate() {
            self.node(v, &format!("{at}[{i}]"), level)?;
        }
        self.popped = false;
        Ok(())
    }

    fn style(&mut self, at: &str, s: Option<ButtonStyle>) -> Result<(), String> {
        if s != Some(ButtonStyle::Main) {
            return Ok(());
        }
        if self.popped || std::mem::replace(&mut self.main, true) {
            return Err(format!(
                "{at}：最常做的事（main）整个界面最多一个，也不能在弹出的内容里"
            ));
        }
        Ok(())
    }

    /// 列表的一条、日历的一天、分页的一页：一个个取出来，里面的部件另外检查。
    fn each<T: DeserializeOwned>(
        &self,
        o: &Map<String, Value>,
        key: &str,
        at: &str,
        how: &str,
    ) -> Result<Vec<Each<T>>, String> {
        let mut out = vec![];
        for (i, v) in array(o, key).iter().enumerate() {
            let at = format!("{at}.{key}[{i}]");
            let o = (v.as_object()).ok_or(format!("{at} 要写成 {how}"))?;
            out.push((
                at.clone(),
                shallow(o, &["children", "detail"], &at)?,
                o.clone(),
            ));
        }
        Ok(out)
    }

    fn node(&mut self, v: &Value, at: &str, level: usize) -> Result<(), String> {
        let Some(o) = v.as_object() else {
            return Err(format!(
                "{at} 不是部件：要写成 {{ type: \"text\", text: \"…\" }} 这样，得到的是 {}",
                clip(&v.to_string(), 60)
            ));
        };
        let kind = o.get("type").and_then(Value::as_str).unwrap_or("?");
        let at = &format!("{at}（{}）", clip(kind, 20));
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(format!("界面里的部件超过 {MAX_NODES} 个"));
        }
        if level > MAX_LEVELS {
            return Err(format!("{at} 嵌套超过 {MAX_LEVELS} 层"));
        }
        let nested = match kind {
            "list" => "items",
            "tabs" => "tabs",
            "calendar" => "days",
            "schedule" => "entries",
            _ => "children",
        };
        match shallow::<View>(o, &[nested], at)? {
            View::Column {
                glance,
                search,
                search_all,
                redraw_at,
                ..
            } => {
                if redraw_at.is_some() && self.nodes > 1 {
                    return Err(format!("{at} 的 redraw_at 只能写在最外面的 column 上"));
                }
                if search_all && std::mem::replace(&mut self.searched, true) {
                    return Err(format!("{at}：整个界面只能有一处 search_all"));
                }
                if let Some(g) = glance {
                    if self.nodes > 1 {
                        return Err(format!("{at} 的 glance 只能写在最外面的 column 上"));
                    }
                    label(at, "glance.label", &g.label, 10)?;
                    line(at, "glance.value", &g.value, MAX_LINE)?;
                    check_mini(at, &g.mini, MAX_GLANCE_MINI)?;
                    count(at, "件 glance.todos", g.todos.len(), MAX_TODOS)?;
                    for t in &g.todos {
                        line(at, "glance.todos", &t.text, MAX_LINE)?;
                    }
                    if g.mini.is_some() && !g.todos.is_empty() {
                        return Err(format!("{at} 的 glance 里 mini 和 todos 只能写一样"));
                    }
                }
                if search && search_all {
                    return Err(format!("{at} 的 search 和 search_all 只能写一样"));
                }
                // 能搜全部的里面可以有：那里只用来按类别筛
                if (search || search_all) && self.searching {
                    return Err(format!("{at}：写了 search 的 column 里面不能再有能搜索的"));
                }
                self.searching |= search;
                self.nodes(array(o, nested), at, level + 1)?;
                if search {
                    self.searching = false;
                }
            }
            View::Row { .. } | View::Grid { .. } => {
                self.nodes(array(o, nested), at, level + 1)?;
            }
            View::Card {
                title, collapsed, ..
            } => {
                let title = title.unwrap_or_default();
                line(at, "title", &title, 200)?;
                if collapsed.is_some() && title.trim().is_empty() {
                    return Err(format!(
                        "{at} 写了 collapsed，要有 title，不然收起后不知道是什么"
                    ));
                }
                self.nodes(array(o, nested), at, level + 1)?;
            }
            View::Tabs { style, start, .. } => {
                let tabs =
                    self.each::<Tab>(o, nested, at, "{ label: \"…\", children: [部件…] }")?;
                let most = match style {
                    Some(TabsStyle::Pages) => MAX_PAGES,
                    None => MAX_TABS,
                };
                // 按数据分页时可能刚好只有一页
                if tabs.is_empty() {
                    return Err(format!("{at} 至少要有一页"));
                }
                count(at, "页", tabs.len(), most)?;
                if let Some(x) = &start
                    && !tabs.iter().any(|(_, t, _)| t.label == *x)
                {
                    return Err(format!("{at} 的 start 要是其中一页的 label，没有 {x:?}"));
                }
                let mut names = BTreeSet::new();
                for (at, t, o) in &tabs {
                    label(at, "label", &t.label, MAX_LABEL)?;
                    if !names.insert(&t.label) {
                        return Err(format!("{at} 的 label 和前面的重复：{}", t.label));
                    }
                    self.nodes(array(o, "children"), at, level + 1)?;
                }
            }
            View::Stat {
                label: l,
                value,
                note,
                progress,
                tag,
                mini,
                ..
            } => {
                label(at, "label", &l, 100)?;
                label(at, "value", &value, 60)?;
                line(at, "note", &note.unwrap_or_default(), MAX_LINE)?;
                check_progress(at, progress)?;
                if let Some(t) = tag {
                    label(at, "tag", &t.text, MAX_SHORT)?;
                }
                check_mini(at, &mini, MAX_MINI)?;
                self.parts(mini.map_or(0, |m| m.values.len()))?;
            }
            View::Popup {
                label: l, style, ..
            } => {
                label(at, "label", &l, MAX_LABEL)?;
                self.style(at, style)?;
                let children = array(o, nested);
                if children.is_empty() {
                    return Err(format!("{at} 没有 children，点了什么都不出来"));
                }
                self.popped(children, at, level + 1)?;
            }
            View::Image { path, alt, caption } => {
                self.picture(at, &path)?;
                label(at, "alt", &alt, 200)?;
                line(at, "caption", &caption.unwrap_or_default(), 200)?;
            }
            View::Qr {
                text,
                label: says,
                note,
                ..
            } => {
                label(at, "text", &text, qr::MAX_BYTES)?;
                label(at, "label", &says, 100)?;
                line(at, "note", &note.unwrap_or_default(), MAX_LINE)?;
                self.parts(text.split('\n').count())?;
            }
            View::Text { text, .. } => {
                line(at, "text", &text, MAX_TEXT)?;
                self.parts(text.split('\n').count())?;
            }
            View::List {
                title,
                note,
                empty,
                reorder,
                ..
            } => {
                if let Some(a) = &reorder {
                    check_action(at, a)?;
                    if self.popped {
                        return Err(format!("{at}：弹出的内容里，列表不能写 reorder"));
                    }
                }
                line(at, "title", &title.unwrap_or_default(), 200)?;
                line(at, "note", &note.unwrap_or_default(), 200)?;
                line(at, "empty", &empty, MAX_LINE)?;
                count(at, "条", array(o, nested).len(), MAX_ITEMS)?;
                let mut keys = BTreeSet::new();
                let how = "{ key: \"…\", title: \"…\" }，或带 children";
                for (at, item, o) in self.each::<ListItem>(o, nested, at, how)? {
                    label(&at, "key", &item.key, 200)?;
                    if !keys.insert(item.key.clone()) {
                        return Err(format!("{at} 的 key 和前面的重复：{}", item.key));
                    }
                    if reorder.is_some() && item.key.contains('\n') {
                        return Err(format!("{at} 的 key 里有换行，列表就不能写 reorder"));
                    }
                    let (children, detail) = (array(&o, "children"), array(&o, "detail"));
                    let title = item.title.as_deref().unwrap_or_default();
                    line(&at, "title", title, MAX_LINE)?;
                    line(
                        &at,
                        "subtitle",
                        item.subtitle.as_deref().unwrap_or_default(),
                        MAX_LINE,
                    )?;
                    let small = item.value_note.as_deref().unwrap_or_default();
                    line(&at, "value_note", small, 60)?;
                    line(&at, "value", item.value.as_deref().unwrap_or_default(), 60)?;
                    if let Some(p) = &item.image {
                        self.picture(&at, p)?;
                        if title.trim().is_empty() || item.icon.is_some() {
                            return Err(format!("{at} 写了 image，要有 title，也不能再写 icon"));
                        }
                    }
                    if title.trim().is_empty() {
                        if item.action.is_some() {
                            return Err(format!("{at} 写了 action，要有 title，不然没有地方点"));
                        }
                        if children.is_empty() {
                            return Err(format!("{at} 的 title 和 children 至少写一样"));
                        }
                    }
                    check_progress(&at, item.progress)?;
                    check_mini(&at, &item.mini, MAX_MINI)?;
                    self.parts(item.mini.as_ref().map_or(0, |m| m.values.len()))?;
                    one_way(&at, &item.action, !detail.is_empty())?;
                    if let Some(c) = &item.category {
                        label(&at, "category", c, MAX_SHORT)?;
                    }
                    count(&at, "个 quick", item.quick.len(), MAX_QUICK)?;
                    for q in &item.quick {
                        label(&at, "quick 的 label", &q.label, MAX_SHORT)?;
                        check_action(&at, &q.action)?;
                        if q.style == Some(ButtonStyle::Main) {
                            return Err(format!("{at} 的 quick 不能写 main"));
                        }
                    }
                    self.parts(item.quick.len())?;
                    if !item.quick.is_empty() && self.popped {
                        return Err(format!(
                            "{at}：弹出的内容里，列表的 quick、detail 都不能写，把按钮直接写进 children"
                        ));
                    }
                    count(&at, "个标签", item.tags.len(), MAX_TAGS)?;
                    for t in &item.tags {
                        label(&at, "标签", &t.text, MAX_SHORT)?;
                    }
                    self.parts(1 + item.tags.len())?;
                    self.nodes(children, &at, level + 1)?;
                    self.popped(detail, &format!("{at}.detail"), level + 1)?;
                }
            }
            View::Calendar {
                month,
                week,
                from,
                to,
                ..
            } => {
                let days = self.each::<Day>(o, nested, at, "{ date: \"2026-12-27\", … }")?;
                let days_of = match (&month, &week) {
                    (Some(m), None) if is_month(m) => {
                        let (from, to) = (from.as_ref().unwrap_or(m), to.as_ref().unwrap_or(m));
                        if !is_month(from) || !is_month(to) || from > m || m > to {
                            return Err(format!(
                                "{at} 的 from、to 要写成 \"2026-07\" 这样，month 在它们之间"
                            ));
                        }
                        let months = month_no(to) - month_no(from) + 1;
                        count(at, "个月", months, MAX_MONTHS)?;
                        self.parts(42 * (months - 1))?;
                        Span::Months(from, to)
                    }
                    (None, Some(w)) if is_date(w) && from.is_none() && to.is_none() => {
                        Span::Week(week_of(w))
                    }
                    _ => {
                        return Err(format!(
                            "{at} 要写 month（如 \"2026-12\"）或 week（如 \"2026-12-27\"）中的一样，from、to 只能和 month 一起写"
                        ));
                    }
                };
                self.parts(42)?;
                let mut dates = BTreeSet::new();
                for (at, d, o) in &days {
                    let inside = match days_of {
                        Span::Months(from, to) => (d.date.get(..7))
                            .is_some_and(|m| from.as_str() <= m && m <= to.as_str()),
                        Span::Week(w) => week_of(&d.date) == w,
                    };
                    if !is_date(&d.date) || !inside {
                        return Err(format!(
                            "{at} 的 date 要写成 \"2026-12-01\" 这样，而且在这个月（或 from 到 to 之间）、这一周里"
                        ));
                    }
                    if !dates.insert(&d.date) {
                        return Err(format!("{at} 的 date 和前面的重复：{}", d.date));
                    }
                    if d.level.is_some_and(|l| !(1..=4).contains(&l)) {
                        return Err(format!("{at} 的 level 要在 1 到 4 之间，没有就不写"));
                    }
                    line(at, "text", d.text.as_deref().unwrap_or_default(), MAX_SHORT)?;
                    let detail = array(o, "detail");
                    one_way(at, &d.action, !detail.is_empty())?;
                    self.popped(detail, &format!("{at}.detail"), level + 1)?;
                }
            }
            View::Schedule { date, empty, .. } => {
                if !is_date(&date) {
                    return Err(format!("{at} 的 date 要写成 \"2026-12-27\" 这样"));
                }
                line(at, "empty", &empty, MAX_LINE)?;
                count(at, "件事", array(o, nested).len(), MAX_ENTRIES)?;
                let mut keys = BTreeSet::new();
                let how = "{ key: \"…\", start: \"09:30\", title: \"…\" }";
                for (at, e, o) in self.each::<Entry>(o, nested, at, how)? {
                    label(&at, "key", &e.key, 200)?;
                    label(&at, "title", &e.title, MAX_LINE)?;
                    line(&at, "note", e.note.as_deref().unwrap_or_default(), MAX_LINE)?;
                    if !is_time(&e.start) || e.end.as_deref().is_some_and(|x| !is_time(x)) {
                        return Err(format!("{at} 的 start 和 end 要写成 \"09:30\" 这样"));
                    }
                    if e.end.as_ref().is_some_and(|x| *x <= e.start) {
                        return Err(format!("{at} 的 end 要在 start 之后；过了半夜的写到 23:59"));
                    }
                    if !keys.insert(e.key.clone()) {
                        return Err(format!("{at} 的 key 和前面的重复：{}", e.key));
                    }
                    let detail = array(&o, "detail");
                    one_way(&at, &e.action, !detail.is_empty())?;
                    self.parts(1)?;
                    self.popped(detail, &format!("{at}.detail"), level + 1)?;
                }
            }
            View::Canvas {
                name,
                label: l,
                data,
                images,
                zoom,
                sound: _,
            } => {
                if zoom.is_some_and(|z| !(z > 1.0 && z <= MAX_ZOOM)) {
                    return Err(format!(
                        "{at} 的 zoom 要大于 1，最多 {MAX_ZOOM}；不能放大就不写"
                    ));
                }
                let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
                if name.is_empty()
                    || name.len() > 40
                    || !name.chars().all(plain)
                    || ["view", "act", "default"].contains(&name.as_str())
                {
                    return Err(format!(
                        "{at} 的 name 要写 main.ts 里 export const 的名字，得到的是 {:?}",
                        clip(&name, 40)
                    ));
                }
                label(at, "label", &l, MAX_LABEL)?;
                if self.popped {
                    return Err(format!("{at}：画布不能放在弹出的内容里"));
                }
                if data.to_string().len() > MAX_CANVAS_DATA {
                    return Err(format!(
                        "{at} 的 data 超过 {} KB；只给要显示的",
                        MAX_CANVAS_DATA / 1024
                    ));
                }
                if !self.canvases.insert(name.clone()) {
                    return Err(format!("{at} 的 name 和前面的重复：{name}"));
                }
                count(at, "块画布", self.canvases.len(), MAX_CANVASES)?;
                count(at, "张图片", images.len(), MAX_CANVAS_IMAGES)?;
                for (name, path) in &images {
                    if name.is_empty() || name.len() > 40 || !name.chars().all(plain) {
                        return Err(format!(
                            "{at} 的 images 里，名字只能用字母、数字、下划线，最长 40，得到的是 {:?}",
                            clip(name, 40)
                        ));
                    }
                    self.picture(&format!("{at} 的 images.{name}"), path)?;
                }
            }
            View::Notice { .. } => {}
            View::Chat {
                messages,
                action,
                empty,
                ..
            } => {
                check_action(at, &action)?;
                label(at, "empty", &empty, MAX_LINE)?;
                if self.popped {
                    return Err(format!("{at}：对话不能放在弹出的内容里"));
                }
                if std::mem::replace(&mut self.chat, true) {
                    return Err(format!("{at}：整个界面最多一个对话"));
                }
                count(at, "条", messages.len(), MAX_SAYS)?;
                for (i, m) in messages.iter().enumerate() {
                    label(&format!("{at}.messages[{i}]"), "text", &m.text, MAX_SAY)?;
                }
                let lines = messages.iter().map(|m| m.text.split('\n').count());
                self.parts(lines.sum())?;
            }
            View::Timer {
                label: l,
                from,
                to,
                paused_at,
                done,
            } => {
                line(at, "label", &l.unwrap_or_default(), 100)?;
                line(at, "done", &done.unwrap_or_default(), 100)?;
                // 前后各几千年，再远前端的日期会溢出
                let far =
                    |t: Option<i64>| t.is_some_and(|t| t.unsigned_abs() > 100_000_000_000_000);
                if far(from) || far(to) || far(paused_at) {
                    return Err(format!(
                        "{at} 的时刻不对：要写 time.now 的 unix_ms 那样的毫秒数"
                    ));
                }
                match (from, to) {
                    (None, None) => return Err(format!("{at} 的 from 和 to 至少写一样")),
                    (Some(a), Some(b)) if a >= b => {
                        return Err(format!("{at} 的 from 要在 to 之前"));
                    }
                    _ => {}
                }
            }
            View::Button {
                label: l,
                action,
                style,
                ..
            } => {
                label(at, "label", &l, MAX_LABEL)?;
                self.style(at, style)?;
                check_action(at, &action)?;
            }
            View::Checkbox {
                label: l, action, ..
            } => {
                label(at, "label", &l, MAX_LINE)?;
                check_action(at, &action)?;
            }
            View::Form {
                fields,
                submit,
                action,
            } => {
                label(at, "submit", &submit, MAX_LABEL)?;
                check_action(at, &action)?;
                count(at, "个字段", fields.len(), MAX_FIELDS)?;
                let options = fields
                    .iter()
                    .flat_map(|f| &f.options)
                    .map(Vec::len)
                    .sum::<usize>();
                self.parts(fields.len() + options)?;
                if fields.is_empty() {
                    return Err(format!("{at} 没有字段；不用填东西就写成按钮"));
                }
                let mut names = BTreeSet::new();
                for (i, f) in fields.iter().enumerate() {
                    let at = format!("{at}.fields[{i}]");
                    check_field(&at, f)?;
                    if !names.insert(&f.name) {
                        return Err(format!("{at} 的 name 和前面的重复：{}", f.name));
                    }
                }
                // 前端按这两样认表单，重画时才不会把填了一半的内容放错地方
                if !self
                    .forms
                    .insert(format!("{} {}", action.name, action.data))
                {
                    return Err(format!(
                        "{at} 和另一个表单的 action 完全相同；用不同的操作名或 data"
                    ));
                }
            }
            View::Table { columns, rows } => {
                count(at, "列", columns.len(), MAX_COLUMNS)?;
                count(at, "行", rows.len(), MAX_ROWS)?;
                self.parts((rows.len() + 1) * columns.len())?;
                if columns.is_empty() {
                    return Err(format!("{at} 没有写 columns"));
                }
                for c in &columns {
                    line(at, "列名", c, 100)?;
                }
                for (i, r) in rows.iter().enumerate() {
                    if r.len() != columns.len() {
                        return Err(format!(
                            "{at}.rows[{i}] 有 {} 格，应当和 columns 一样是 {} 格",
                            r.len(),
                            columns.len()
                        ));
                    }
                    for c in r {
                        line(at, "格子", c, 2000)?;
                    }
                }
            }
            View::Chart {
                kind,
                title,
                series,
                band,
                points,
            } => {
                label(at, "title", &title, 200)?;
                count(at, "个点", points.len(), MAX_POINTS)?;
                count(at, "组数", series.len(), MAX_SERIES)?;
                self.parts(points.len() * series.len().max(1))?;
                for s in &series {
                    label(at, "series 里的名字", s, 40)?;
                }
                if kind == ChartKind::Share && !(series.is_empty() && band.is_none()) {
                    return Err(format!("{at} 是 share，不能写 series 和 band"));
                }
                if kind == ChartKind::Range && series.len() != 2 {
                    return Err(format!("{at} 是 range，series 要写两个名字：低的和高的"));
                }
                let fine = |b: &[f64]| {
                    matches!(b, [low, high] if low <= high)
                        && b.iter().all(|x| x.abs() <= MAX_NUMBER)
                };
                if band.is_some_and(|b| !fine(&b)) {
                    return Err(format!("{at} 的 band 要写成 [小的, 大的]"));
                }
                for p in &points {
                    line(at, "点的 label", &p.label, 100)?;
                    let v = p.value.all();
                    if v.len() != series.len().max(1) {
                        return Err(format!(
                            "{at} 的点“{}”有 {} 个数；写了 series 就要和它一样多，没写就只能是一个数",
                            clip(&p.label, 40),
                            v.len()
                        ));
                    }
                    if let Some(x) = v.iter().find(|x| x.abs() > MAX_NUMBER) {
                        return Err(format!("{at} 的数太大，画不出来：{x}"));
                    }
                    if kind == ChartKind::Range && v[0] > v[1] {
                        return Err(format!("{at} 是 range，低的要写在前面：{v:?}"));
                    }
                    if kind == ChartKind::Share && v[0] < 0.0 {
                        return Err(format!("{at} 是 share，数不能是负的：{}", v[0]));
                    }
                }
            }
        }
        Ok(())
    }
}

/// 界面里能做的一个操作。
#[derive(Debug, Clone, PartialEq)]
pub struct Found<'a> {
    pub action: &'a Action,
    /// 按钮上的字
    pub label: &'a str,
    pub kind: FoundKind<'a>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FoundKind<'a> {
    Button,
    Checkbox {
        checked: bool,
    },
    Form(&'a [Field]),
    /// 对话里说一句；还没有回答时能再试一次
    Chat {
        again: bool,
    },
    /// 换先后：现在的先后
    Order(Vec<&'a str>),
}

impl View {
    fn visit<'a>(&'a self, f: &mut dyn FnMut(&'a View)) {
        f(self);
        match self {
            View::Column { children, .. }
            | View::Row { children }
            | View::Grid { children }
            | View::Popup { children, .. }
            | View::Card { children, .. } => children.iter().for_each(|c| c.visit(f)),
            View::Tabs { tabs, .. } => {
                (tabs.iter().flat_map(|t| &t.children)).for_each(|c| c.visit(f));
            }
            View::List { items, .. } => {
                (items
                    .iter()
                    .flat_map(|i| i.children.iter().chain(&i.detail)))
                .for_each(|c| c.visit(f));
            }
            View::Calendar { days, .. } => {
                (days.iter().flat_map(|d| &d.detail)).for_each(|c| c.visit(f));
            }
            View::Schedule { entries, .. } => {
                (entries.iter().flat_map(|e| &e.detail)).for_each(|c| c.visit(f));
            }
            _ => {}
        }
    }

    /// 有没有能搜到没显示出来的地方。
    pub fn searches_all(&self) -> bool {
        let mut found = false;
        self.visit(&mut |v| found |= matches!(v, View::Column { search_all, .. } if *search_all));
        found
    }

    /// 因为太长、太多而用不了的地方，给写应用的看。
    pub fn unusable(&self) -> Option<String> {
        let mut out = vec![];
        self.visit(&mut |v| {
            if let View::Notice {
                label,
                hint: Some(h),
                ..
            } = v
            {
                let l = label.as_deref().unwrap_or("列表的一条");
                out.push(format!("{}：{h}", clip(l, 40)));
            }
        });
        out.dedup();
        (!out.is_empty()).then(|| format!("界面上有用不了的：{}", clip(&out.join("；"), 1000)))
    }

    pub fn glance(&self) -> Option<&Glance> {
        match self {
            View::Column { glance, .. } => glance.as_ref(),
            _ => None,
        }
    }

    /// 里面的画布。
    pub fn canvases(&self) -> Vec<Placed<'_>> {
        let mut out = vec![];
        self.visit(&mut |v| {
            if let View::Canvas {
                name,
                data,
                images,
                zoom,
                sound,
                ..
            } = v
            {
                out.push(Placed {
                    name,
                    data,
                    images: images.keys().map(String::as_str).collect(),
                    zoom: zoom.is_some(),
                    sound: *sound,
                });
            }
        });
        out
    }

    /// 里面全部图片的路径，照应用写的，画布要画的也算。只有这些能取，见 `ui/picture.rs`。
    pub fn pictures(&self) -> BTreeSet<&str> {
        let mut out = BTreeSet::new();
        self.visit(&mut |v| match v {
            View::Image { path, .. } => {
                out.insert(path.as_str());
            }
            View::List { items, .. } => out.extend(items.iter().filter_map(|i| i.image.as_deref())),
            View::Canvas { images, .. } => out.extend(images.values().map(String::as_str)),
            _ => {}
        });
        out
    }

    /// 全部文字，一处一行，别的分页和点了才弹出的也算；例子用它核对。
    pub fn text(&self) -> String {
        self.words(true)
    }

    /// 不含可以选的选项：没有选它，它也在那里。
    pub fn text_without_options(&self) -> String {
        self.words(false)
    }

    fn words(&self, options: bool) -> String {
        let mut out: Vec<String> = vec![];
        self.visit(&mut |v| match v {
            View::Card { title, .. } => out.extend(title.clone()),
            View::Text { text, .. } => out.push(text.clone()),
            View::Image { alt, caption, .. } => {
                out.push(alt.clone());
                out.extend(caption.clone());
            }
            View::Qr {
                text, label, note, ..
            } => {
                out.push(label.clone());
                out.push(text.clone());
                out.extend(note.clone());
            }
            View::List {
                title,
                note,
                items,
                empty,
                ..
            } => {
                out.extend(title.iter().chain(note).cloned());
                if items.is_empty() {
                    out.push(empty.clone());
                }
                for i in items {
                    out.extend(i.title.clone());
                    out.extend(i.subtitle.clone());
                    out.extend(i.value.iter().chain(&i.value_note).cloned());
                    out.extend(i.tags.iter().map(|t| t.text.clone()));
                    out.extend(i.quick.iter().map(|q| q.label.clone()));
                }
            }
            View::Column {
                glance: Some(g), ..
            } => {
                out.push(format!("{} {}", g.label, g.value));
                out.extend(g.todos.iter().map(|t| t.text.clone()));
            }
            View::Tabs { tabs, .. } => out.extend(tabs.iter().map(|t| t.label.clone())),
            View::Stat {
                label,
                value,
                note,
                tag,
                ..
            } => {
                out.push(label.clone());
                out.push(value.clone());
                out.extend(note.clone());
                out.extend(tag.as_ref().map(|t| t.text.clone()));
            }
            View::Schedule { entries, empty, .. } => {
                if entries.is_empty() {
                    out.push(empty.clone());
                }
                for e in entries {
                    out.push(format!("{} {}", e.start, e.title));
                    out.extend(e.note.clone());
                }
            }
            View::Calendar { month, days, .. } => {
                out.extend(month.clone());
                for d in days {
                    out.push(format!(
                        "{} {}",
                        d.date,
                        d.text.as_deref().unwrap_or_default()
                    ));
                }
            }
            View::Chat {
                messages, empty, ..
            } => {
                if messages.is_empty() {
                    out.push(empty.clone());
                }
                out.extend(messages.iter().map(|m| m.text.clone()));
            }
            View::Timer { label, done, .. } => out.extend(label.iter().chain(done).cloned()),
            View::Button { label, .. }
            | View::Canvas { label, .. }
            | View::Popup { label, .. }
            | View::Checkbox { label, .. } => out.push(label.clone()),
            View::Form { fields, submit, .. } => {
                for f in fields {
                    out.push(f.label.clone());
                    out.extend(f.hint.clone());
                    out.extend(f.value.clone().filter(|_| f.kind != FieldKind::Toggle));
                    if options {
                        out.extend(f.options.iter().flatten().map(|o| o.label().into()));
                    }
                }
                out.push(submit.clone());
            }
            View::Table { columns, rows } => {
                out.push(columns.join(" "));
                out.extend(rows.iter().map(|r| r.join(" ")));
            }
            View::Chart {
                title,
                series,
                points,
                ..
            } => {
                out.push(title.clone());
                out.extend(series.iter().cloned());
                out.extend(points.iter().map(|p| {
                    let v: Vec<_> = p.value.all().iter().map(f64::to_string).collect();
                    format!("{} {}", p.label, v.join(" "))
                }));
            }
            _ => {}
        });
        out.join("\n")
    }

    /// 全部操作，按出现的顺序。
    pub fn actions(&self) -> Vec<Found<'_>> {
        let mut out = vec![];
        self.visit(&mut |v| {
            let mut found = |action, label, kind| {
                out.push(Found {
                    action,
                    label,
                    kind,
                })
            };
            match v {
                View::Button { label, action, .. } => found(action, label, FoundKind::Button),
                View::Checkbox {
                    label,
                    checked,
                    action,
                    ..
                } => found(action, label, FoundKind::Checkbox { checked: *checked }),
                View::Form {
                    fields,
                    submit,
                    action,
                } => found(action, submit, FoundKind::Form(fields)),
                View::Chat {
                    messages, action, ..
                } => {
                    let again = messages.last().is_some_and(|m| m.role == ChatRole::User);
                    found(action, "发送", FoundKind::Chat { again });
                }
                View::List { items, reorder, .. } => {
                    if let (Some(a), true) = (reorder, items.len() > 1) {
                        let keys = items.iter().map(|i| i.key.as_str()).collect();
                        found(a, "换先后", FoundKind::Order(keys));
                    }
                    for i in items {
                        if let (Some(a), Some(t)) = (&i.action, &i.title) {
                            found(a, t, FoundKind::Button);
                        }
                        for q in &i.quick {
                            found(&q.action, &q.label, FoundKind::Button);
                        }
                    }
                }
                View::Schedule { entries, .. } => {
                    for e in entries {
                        if let Some(a) = &e.action {
                            found(a, &e.title, FoundKind::Button);
                        }
                    }
                }
                View::Calendar { days, .. } => {
                    for d in days {
                        if let Some(a) = &d.action {
                            found(a, &d.date, FoundKind::Button);
                        }
                    }
                }
                _ => {}
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn problem(v: Value) -> String {
        check(&v).unwrap_err()
    }
    fn button() -> Value {
        json!({"type": "button", "label": "好", "action": {"name": "ok"}})
    }
    fn form(fields: Value) -> Value {
        json!({"type": "form", "submit": "好", "action": {"name": "f"}, "fields": fields})
    }

    #[test]
    fn accepts_every_component_and_finds_its_parts() {
        let v = json!({"type": "column", "children": [
            {"type": "card", "title": "标题", "children": [{"type": "text", "text": "字", "style": "hint"}]},
            {"type": "list", "empty": "没有", "items": [{"key": "1", "children": [
                {"type": "checkbox", "label": "买奶", "checked": true, "action": {"name": "done", "data": 1}},
                button()]}]},
            {"type": "list", "empty": "空的", "items": []},
            {"type": "row", "children": [form(json!([
                {"name": "a", "label": "甲", "kind": "number", "value": "1.5", "required": true},
                {"name": "b", "label": "乙", "kind": "select", "options": ["x", "y"]},
                {"name": "c", "label": "丙", "kind": "date", "value": "2026-12-27"},
            ]))]},
            {"type": "table", "columns": ["列", "二"], "rows": [["1", "2"]]},
            {"type": "chart", "kind": "bar", "title": "图", "points": [{"label": "一月", "value": -2}]},
            {"type": "chat", "empty": "聊吧", "action": {"name": "say"}, "messages": [
                {"role": "user", "text": "在吗"}, {"role": "model", "text": "在的"}]},
            {"type": "qr", "text": "WIFI:S:家;;", "label": "连 Wi-Fi", "note": "给客人"},
        ]});
        let v = check(&v).unwrap();
        let text = v.text();
        for t in [
            "标题",
            "字",
            "买奶",
            "在的",
            "空的",
            "甲",
            "列 二",
            "1 2",
            "一月 -2",
            "连 Wi-Fi",
            "WIFI:S:家;;",
            "给客人",
        ] {
            assert!(text.contains(t), "{t}：{text}");
        }
        assert!(!text.contains("没有"));
        let a = v.actions();
        assert_eq!(a.len(), 4);
        assert_eq!(a[0].action.data, json!(1));
        assert!(matches!(a[2].kind, FoundKind::Form(f) if f.len() == 3));
        assert!(matches!(a[3].kind, FoundKind::Chat { again: false }));
    }

    #[test]
    fn finds_quick_actions_and_labels_of_choices() {
        let v = json!({"type": "column", "search": true, "children": [
            {"type": "list", "empty": "", "items": [{"key": "1", "title": "交房租", "category": "家里",
                "quick": [{"label": "明天再做", "action": {"name": "tomorrow", "data": 1}}]}]},
            {"type": "tabs", "style": "pages", "start": "12 月", "tabs": [{"label": "12 月", "children": []}]},
            {"type": "calendar", "month": "2026-12", "from": "2026-10", "to": "2027-01",
                "days": [{"date": "2026-10-31"}, {"date": "2027-01-01"}]},
            form(json!([{"name": "k", "label": "类别", "kind": "select", "value": "吃饭",
                "options": [{"label": "吃饭", "icon": "food", "color": "orange"}, "其他"]}])),
        ]});
        let v = check(&v).unwrap();
        let a = v.actions();
        assert_eq!((a[0].label, &a[0].action.data), ("明天再做", &json!(1)));
        assert!(v.text().contains("明天再做"));
        assert!(!v.text_without_options().contains("其他"));
    }

    #[test]
    fn says_where_the_problem_is() {
        let column = |c: Value| json!({"type": "column", "children": c});
        for (v, want) in [
            (json!("字"), "界面 不是部件"),
            (
                json!({"type": "html", "html": "<b>"}),
                "unknown variant `html`",
            ),
            (
                json!({"type": "text", "text": "a", "href": "x"}),
                "unknown field `href`",
            ),
            (
                column(json!([button(), {"type": "text", "text": 5}])),
                "界面（column）.children[1]（text） 不合格",
            ),
            (column(json!([null])), "界面（column）.children[0] 不是部件"),
            (column(json!("x")), "界面（column） 不合格"),
            (
                json!({"type": "list", "empty": "", "items": [
                    {"key": "a", "title": "a"}, {"key": "a", "title": "b"}]}),
                "items[1] 的 key 和前面的重复",
            ),
            (
                json!({"type": "list", "empty": "", "items": [{"key": "a", "children": [{"type": "text"}]}]}),
                "items[0].children[0]（text） 不合格：missing field `text`",
            ),
            (
                json!({"type": "table", "columns": ["a"], "rows": [["1", "2"]]}),
                "rows[0] 有 2 格",
            ),
            (
                json!({"type": "column", "search": true, "children": [{"type": "column", "search": true, "children": []}]}),
                "不能再有能搜索的",
            ),
            (
                json!({"type": "tabs", "start": "三月", "tabs": [{"label": "一月", "children": []}, {"label": "二月", "children": []}]}),
                "start 要是其中一页的 label",
            ),
            (json!({"type": "tabs", "tabs": []}), "至少要有一页"),
            (
                json!({"type": "calendar", "month": "2026-12", "from": "2027-01", "days": []}),
                "month 在它们之间",
            ),
            (
                json!({"type": "calendar", "month": "2026-12", "from": "2020-01", "days": []}),
                "最多 36",
            ),
            (
                json!({"type": "calendar", "month": "2026-12", "from": "2026-11", "days": [{"date": "2026-10-31"}]}),
                "在这个月（或 from 到 to",
            ),
            (
                json!({"type": "list", "empty": "", "items": [{"key": "a", "title": "a", "quick": [
                    {"label": "好", "style": "main", "action": {"name": "x"}}]}]}),
                "quick 不能写 main",
            ),
            (
                form(
                    json!([{"name": "a", "label": "a", "kind": "select", "options": [{"name": "x"}]}]),
                ),
                "选项要写成文字",
            ),
            (form(json!([])), "没有字段"),
            (
                form(json!([{"name": "a", "label": "a", "kind": "select"}])),
                "要写 options",
            ),
            (
                form(json!([{"name": "a", "label": "a", "kind": "text", "options": []}])),
                "不能写 options",
            ),
            (
                form(json!([{"name": "a", "label": "a", "kind": "date", "value": "明天"}])),
                "2026-12-27",
            ),
            (
                form(json!([{"name": "a", "label": "a", "kind": "number", "value": "x"}])),
                "不是数字",
            ),
            (
                form(json!([{"name": "a", "label": "a", "kind": "password"}])),
                "unknown variant `password`",
            ),
            (
                column(json!([
                    form(json!([{"name": "a", "label": "a", "kind": "text"}])),
                    form(json!([{"name": "a", "label": "a", "kind": "text"}]))
                ])),
                "action 完全相同",
            ),
            (
                json!({"type": "button", "label": " ", "action": {"name": "a"}}),
                "label 是空的",
            ),
            (
                json!({"type": "button", "label": "a", "action": {"name": "a\u{202e}"}}),
                "控制字符",
            ),
        ] {
            let p = problem(v);
            assert!(p.contains(want), "{want}：{p}");
        }
    }

    #[test]
    fn finds_every_picture() {
        let image = |p: &str| json!({"type": "image", "path": p, "alt": p, "caption": "说明"});
        let v = check(&json!({"type": "tabs", "tabs": [
            {"label": "一", "children": [{"type": "grid", "children": [image("~/a"), image("~/b"), image("~/a")]}]},
            {"label": "二", "children": [{"type": "list", "empty": "", "items": [
                {"key": "1", "title": "午饭", "image": "~/c", "detail": [image("~/d")]}]}]},
        ]}))
        .unwrap();
        assert_eq!(
            v.pictures().into_iter().collect::<Vec<_>>(),
            ["~/a", "~/b", "~/c", "~/d"]
        );
        assert!(v.text().contains("~/d\n说明"));
    }

    #[test]
    fn sizes_are_limited() {
        let mut deep = json!({"type": "text", "text": "a"});
        for _ in 0..12 {
            deep = json!({"type": "row", "children": [deep]});
        }
        assert!(problem(deep).contains("嵌套超过 12 层"));
        let many = |n: usize, v: Value| json!({"type": "column", "children": vec![v; n]});
        let text = json!({"type": "text", "text": "a"});
        assert!(check(&many(4999, text.clone())).is_ok());
        assert!(problem(many(5000, text)).contains("超过 5000 个"));
        let long = |n: usize| json!({"type": "text", "text": "长".repeat(n)});
        assert!(check(&long(20_000)).is_ok());
        assert!(problem(many(30, long(20_000))).contains("超过 1 MB"));
        let table =
            json!({"type": "table", "columns": vec!["a"; 20], "rows": vec![vec![""; 20]; 500]});
        assert!(problem(many(2, table)).contains("内容太多"));
        assert!(
            problem(many(20, json!({"type": "text", "text": "\n".repeat(1500)})))
                .contains("内容太多")
        );
    }

    /// 新部件里不合格的写法，都要说清楚哪里不对。
    #[test]
    fn says_what_is_wrong_with_each_widget() {
        let act = json!({"name": "a"});
        let text = json!([{"type": "text", "text": "x"}]);
        let popup = json!({"type": "popup", "label": "开", "children": text});
        let main = json!({"type": "button", "label": "加", "style": "main", "action": act});
        let field =
            |f: Value| json!({"type": "form", "submit": "好", "action": act, "fields": [f]});
        let item = |i: Value| json!({"type": "list", "empty": "无", "items": [i]});
        let days = |d: Value| json!({"type": "calendar", "month": "2026-12", "days": [d]});
        let image = |path: &str| json!({"type": "image", "path": path, "alt": "收据"});
        let drawn = |name: &str, path: &str| json!({"type": "canvas", "name": "c", "label": "图", "images": {name: path}});
        let grow = |n: f64| json!({"type": "canvas", "name": "c", "label": "图", "zoom": n});
        let order = |i: Value| json!({"type": "list", "empty": "无", "items": [i], "reorder": act});
        let column = |c: Value| json!({"type": "column", "search_all": true, "children": [c]});
        let plain = json!({"type": "column", "search": true, "children": []});
        assert!(check(&column(plain)).is_ok(), "里面的只用来按类别筛");
        for (v, why) in [
            (order(json!({"key": "a\nb", "title": "t"})), "key 里有换行"),
            (
                json!({"type": "popup", "label": "开", "children": [order(json!({"key": "a", "title": "t"}))]}),
                "不能写 reorder",
            ),
            (
                column(column(json!({"type": "text", "text": "x"}))),
                "只能有一处",
            ),
            (
                json!({"type": "column", "search": true, "children": [column(json!({"type": "text", "text": "x"}))]}),
                "不能再有能搜索的",
            ),
            (
                json!({"type": "column", "search": true, "search_all": true, "children": []}),
                "只能写一样",
            ),
            (
                json!({"type": "row", "children": [{"type": "column", "redraw_at": 1, "children": []}]}),
                "最外面",
            ),
            (
                json!({"type": "qr", "text": " ", "label": "扫"}),
                "text 是空的",
            ),
            (json!({"type": "qr", "text": "a"}), "label"),
            (
                json!({"type": "qr", "text": "a", "label": "扫", "code": {"size": 1, "cells": "1"}}),
                "code 由系统填",
            ),
            (image("https://example.com/a.png"), "不能写网址"),
            (image("data:image/png;base64,AAAA"), "不能写网址"),
            (drawn("map", "https://example.com/a.png"), "不能写网址"),
            (drawn("地图", "~/a.png"), "字母、数字"),
            (grow(1.0), "大于 1"),
            (grow(9.0), "最多 8"),
            (image("收据/a.png"), "绝对路径"),
            (image("undefined"), "绝对路径"),
            (image("~/a\nb.png"), "控制字符"),
            (
                json!({"type": "image", "path": "~/a.png", "alt": " "}),
                "alt 是空的",
            ),
            (json!({"type": "image", "path": "~/a.png"}), "alt"),
            (
                item(json!({"key": "a", "image": "~/a.png", "children": text})),
                "要有 title",
            ),
            (
                item(json!({"key": "a", "image": "//x", "title": "t", "icon": "wallet"})),
                "不能再写 icon",
            ),
            (
                json!({"type": "grid", "children": [{"type": "column", "glance": {"label": "a", "value": "b"}, "children": []}]}),
                "只能写在最外面",
            ),
            (
                json!({"type": "column", "glance": {"label": "a", "value": "b", "mini": {"kind": "days", "values": [2]}}, "children": []}),
                "0 到 1",
            ),
            (
                json!({"type": "column", "glance": {"label": "a", "value": "b", "mini": {"kind": "trend", "values": [1]}, "todos": [{"text": "x"}]}, "children": []}),
                "只能写一样",
            ),
            (
                json!({"type": "tabs", "style": "pages", "tabs": []}),
                "至少要有一页",
            ),
            (
                json!({"type": "tabs", "tabs": [{"label": "一", "children": []}, {"label": "一", "children": []}]}),
                "重复",
            ),
            (
                json!({"type": "stat", "label": "a", "value": "b", "progress": 1.5}),
                "0 到 1",
            ),
            (
                json!({"type": "stat", "label": "a", "value": "b", "icon": "🍜"}),
                "wallet",
            ),
            (
                json!({"type": "card", "collapsed": true, "children": []}),
                "要有 title",
            ),
            (
                json!({"type": "popup", "label": "开", "children": []}),
                "没有 children",
            ),
            (
                json!({"type": "popup", "label": "开", "children": [popup]}),
                "不能再弹出",
            ),
            (
                json!({"type": "popup", "label": "开", "children": [main]}),
                "最多一个",
            ),
            (
                json!({"type": "column", "children": [main, main]}),
                "最多一个",
            ),
            (item(json!({"key": "a"})), "至少写一样"),
            (
                item(json!({"key": "a", "title": "x", "action": act, "detail": text})),
                "只能写一样",
            ),
            (
                item(json!({"key": "a", "title": "x", "detail": [popup]})),
                "不能再弹出",
            ),
            (
                field(json!({"name": "a", "label": "a", "kind": "time", "value": "9:30"})),
                "21:30",
            ),
            (
                field(json!({"name": "a", "label": "a", "kind": "toggle", "value": "是"})),
                "true",
            ),
            (
                field(json!({"name": "a", "label": "a", "kind": "multi"})),
                "要写 options",
            ),
            (
                field(
                    json!({"name": "a", "label": "a", "kind": "multi", "options": ["x", "y"], "value": "x\nx"}),
                ),
                "不在 options",
            ),
            (
                field(json!({"name": "a", "label": "a", "kind": "text", "min": 1})),
                "min、max",
            ),
            (
                field(json!({"name": "a", "label": "a", "kind": "number", "min": 2, "max": 1})),
                "min 要小于 max",
            ),
            (days(json!({"date": "2026-11-30"})), "在这个月"),
            (days(json!({"date": "2026-12-30", "level": 5})), "1 到 4"),
            (json!({"type": "calendar", "days": []}), "month"),
            (
                json!({"type": "calendar", "week": "2026-12-28", "days": [{"date": "2026-12-27"}]}),
                "这一周",
            ),
            (
                json!({"type": "schedule", "date": "2026-12-27", "empty": "无", "entries": [{"key": "a", "start": "9:30", "title": "x"}]}),
                "09:30",
            ),
            (
                json!({"type": "schedule", "date": "2026-12-27", "empty": "无", "entries": [{"key": "a", "start": "09:30", "end": "09:00", "title": "x"}]}),
                "start 之后",
            ),
            (json!({"type": "timer"}), "至少写一样"),
            (json!({"type": "timer", "from": 2, "to": 1}), "之前"),
            (
                json!({"type": "chart", "kind": "share", "title": "t", "points": [{"label": "a", "value": -1}]}),
                "不能是负的",
            ),
            (
                json!({"type": "chart", "kind": "line", "title": "t", "series": ["a", "b"], "points": [{"label": "a", "value": 1}]}),
                "一样多",
            ),
            (
                json!({"type": "chart", "kind": "range", "title": "t", "series": ["低", "高"], "points": [{"label": "a", "value": [2, 1]}]}),
                "低的要写在前面",
            ),
            (
                json!({"type": "chart", "kind": "line", "title": "t", "band": [2, 1], "points": []}),
                "band",
            ),
        ] {
            let e = check(&v).unwrap_err();
            assert!(e.contains(why), "{v}\n应该说到：{why}\n说的是：{e}");
        }
    }

    /// 弹出的、别的分页里的，核对例子时也看得到、点得到。
    #[test]
    fn finds_what_is_behind_a_tap() {
        let v = check(&json!({"type": "column", "glance": {"label": "还有", "value": "1 件"}, "children": [
            {"type": "tabs", "tabs": [
                {"label": "一", "children": []},
                {"label": "二", "children": [{"type": "list", "title": "今天", "empty": "无", "items": [
                    {"key": "a", "title": "行", "value": "¥1", "detail": [
                        {"type": "button", "label": "删", "action": {"name": "del"}}]},
                    {"key": "b", "title": "点我", "action": {"name": "go"}}]}]}]},
            {"type": "calendar", "week": "2026-12-28", "days": [{"date": "2027-01-03", "action": {"name": "day"}}]},
            {"type": "popup", "label": "加", "style": "main", "children": [
                {"type": "form", "submit": "好", "action": {"name": "add"}, "fields": [
                    {"name": "x", "label": "几点", "kind": "time"}]}]}]}))
        .unwrap();
        let mut names: Vec<_> = v.actions().iter().map(|f| f.action.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["add", "day", "del", "go"]);
        let text = v.text();
        for x in ["还有 1 件", "今天", "¥1", "删", "几点"] {
            assert!(text.contains(x), "{x} 不在\n{text}");
        }
    }
}
