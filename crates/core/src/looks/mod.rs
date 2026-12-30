//! 外观：wishledger 自己的界面长什么样。是一份数据，不是代码：每项有类型和范围，
//! 前端只拿到核心算好的颜色和数字。只有用户命令能换，应用和 agent 都不能。
//!
//! 换上之后先试用一分钟，没点“保留”就自动换回上一次保留的，由这里计时。
//! 存着的读不出来时当成默认的：不管怎样都要打得开、看得清。

pub mod color;
pub mod paint;
mod presets;
mod prompt;
pub mod wish;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::{DbResult, NewRecord, RecordType, append},
    manifest::is_name,
};

use color::Color;
use paint::{Paint, paint};

pub const RADIUS: std::ops::RangeInclusive<u8> = 0..=28;
pub const FONT_SIZE: std::ops::RangeInclusive<u8> = 13..=22;
pub const CLEAR: std::ops::RangeInclusive<u8> = 0..=100;
pub const MAX_COLUMNS: u8 = 4;
pub const MAX_GLOW: usize = 3;
pub const MAX_PINNED: usize = 12;
pub const MAX_LARGE: usize = 3;
/// 最多留几份。
const MAX_SAVED: usize = 30;
/// 试用多久没点“保留”就换回去（毫秒）。
pub const TRY_TIME: i64 = 60_000;
/// 设置表里记着现在用的是哪一份。
pub(crate) const NOW: &str = "look";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// 跟随系统
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Effects {
    /// 实底，不动
    Off,
    /// 淡淡的光和半透明，只在操作时动
    #[default]
    Soft,
    /// 光更亮，一直在动
    Strong,
}

/// 首页卡片的边。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    #[default]
    Plain,
    /// 按应用的颜色发光，深色时才明显
    Glow,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Roomy,
}

/// 卡片、按钮、底栏用什么做的。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Material {
    /// 白卡片加影子，稍微透一点
    #[default]
    Soft,
    /// 没有影子，靠深浅不同的色块分层；没选底色时，底色带一点主题色
    Tonal,
    /// 内容是实的，浮在上面的底栏和按钮是玻璃
    Glass,
}

/// 手机上底栏的样子。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Bar {
    /// 浮着的一条
    #[default]
    Float,
    /// 贴着底边，和屏幕一样宽
    Dock,
}

/// 选中的那一项。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Selected {
    /// 整格垫一块灰底
    #[default]
    Fill,
    /// 整格垫底，图标和字用主题色
    Tint,
    /// 只在图标后面垫一块主题色的浅底
    Pill,
}

/// 列表的各行。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Lists {
    /// 连成一片，中间一条细线
    #[default]
    Joined,
    /// 一行一块，隔开一点
    Apart,
}

/// 按下时怎么变。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Press {
    /// 缩小一点
    #[default]
    Shrink,
    /// 圆角变方，颜色变深
    Morph,
    /// 变大一点，亮起来
    Glow,
}

/// 动作的弹性。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    /// 直接到位，不回弹
    Calm,
    #[default]
    Normal,
    /// 回弹明显
    Lively,
}

/// 页名和段标题。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Titles {
    #[default]
    Normal,
    /// 更大更粗
    Large,
}

/// 首页上的应用怎么排。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// 常用的是卡片，能看到应用的摘要；其余一行一个
    #[default]
    Cards,
    /// 全部一行一个
    Rows,
    /// 全部只有图标和名称
    Icons,
}

/// 应用图标的颜色。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IconStyle {
    /// 各用各的颜色
    #[default]
    Color,
    Mono,
}

/// 首页的区块。待批准、出错之类的提示不在这里：它总在最上面。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    /// 找应用、许愿的输入框
    Ask,
    /// 常用的应用
    Pinned,
    /// 全部应用
    All,
    /// 最近的动态
    Recent,
}

/// 底栏（宽的窗口里是侧栏）的一项。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum NavItem {
    Apps,
    Wish,
    Timeline,
    Me,
}

/// 一份外观。没写的项用默认的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Look {
    pub mode: Mode,
    /// 主题色；没有就用默认的
    pub accent: Option<Color>,
    /// 底色
    pub background: Option<Color>,
    /// 背景光，最多 3 种；空的列表是不要背景光
    pub glow: Option<Vec<Color>>,
    pub effects: Effects,
    pub edge: Edge,
    pub material: Material,
    /// 半透明的地方有多透：0 是不透，50 是平常的样子（玻璃时照苹果的），100 是最透；最透时字也看得清
    #[schemars(range(min = 0, max = 100))]
    pub clear: u8,
    /// 卡片的圆角，0～28 像素
    #[schemars(range(min = 0, max = 28))]
    pub radius: u8,
    /// 正文的字号，13～22 像素，别的字跟着变
    #[schemars(range(min = 13, max = 22))]
    pub font_size: u8,
    pub density: Density,
    pub titles: Titles,
    pub lists: Lists,
    pub press: Press,
    pub motion: Motion,
    pub icons: IconStyle,
    pub layout: Layout,
    /// 首页的卡片分几列，0 是按宽度自动
    #[schemars(range(min = 0, max = 4))]
    pub columns: u8,
    /// 首页有哪些区块，从上到下；“全部应用”必须有
    pub sections: Vec<Section>,
    /// 固定在“常用”里的应用，按顺序；空的就按最近用过的
    pub pinned: Vec<String>,
    /// 卡片放大的应用
    pub large: Vec<String>,
    /// 底栏从左到右；四项都要有
    pub nav: Vec<NavItem>,
    pub bar: Bar,
    pub selected: Selected,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            accent: None,
            background: None,
            glow: None,
            effects: Effects::default(),
            edge: Edge::default(),
            material: Material::default(),
            clear: 50,
            radius: 20,
            font_size: 15,
            density: Density::default(),
            titles: Titles::default(),
            lists: Lists::default(),
            press: Press::default(),
            motion: Motion::default(),
            icons: IconStyle::default(),
            layout: Layout::default(),
            columns: 0,
            sections: vec![Section::Ask, Section::Pinned, Section::All],
            pinned: vec![],
            large: vec![],
            nav: vec![NavItem::Apps, NavItem::Wish, NavItem::Timeline, NavItem::Me],
            bar: Bar::default(),
            selected: Selected::default(),
        }
    }
}

impl Look {
    /// 固定了哪些应用不算。
    fn is_default(&self) -> bool {
        let plain = Self {
            pinned: vec![],
            ..self.clone()
        };
        plain == Self::default()
    }
}

fn repeats<T: Ord>(v: &[T]) -> bool {
    v.iter().collect::<BTreeSet<_>>().len() != v.len()
}

impl Look {
    /// 类型之外的范围。返回哪里不对。
    pub fn check(&self) -> Result<(), String> {
        let range = |what: &str, v: u8, r: std::ops::RangeInclusive<u8>| match r.contains(&v) {
            true => Ok(()),
            false => Err(format!("{what}要在 {} 到 {} 之间", r.start(), r.end())),
        };
        range("圆角", self.radius, RADIUS)?;
        range("透明程度", self.clear, CLEAR)?;
        range("字号", self.font_size, FONT_SIZE)?;
        range("首页的列数", self.columns, 0..=MAX_COLUMNS)?;
        if self.glow.as_ref().is_some_and(|g| g.len() > MAX_GLOW) {
            return Err(format!("背景光最多 {MAX_GLOW} 种颜色"));
        }
        if repeats(&self.sections) {
            return Err("首页的区块写重复了".into());
        }
        if !self.sections.contains(&Section::All) {
            return Err("首页不能去掉“全部应用”，否则有的应用会找不到".into());
        }
        for (what, max, apps) in [
            ("固定", MAX_PINNED, &self.pinned),
            ("放大", MAX_LARGE, &self.large),
        ] {
            if apps.len() > max {
                return Err(format!("最多{what} {max} 个应用"));
            }
            if repeats(apps) || !apps.iter().all(|a| is_name(a)) {
                return Err(format!("{what}的应用写得不对"));
            }
        }
        if repeats(&self.nav) || self.nav.len() != Self::default().nav.len() {
            return Err("底栏的四项都要有，各一次".into());
        }
        Ok(())
    }

    /// 从 `from` 换成这份改了什么，给用户看。`names`：应用的名称。
    pub fn changes(&self, from: &Self, names: &BTreeMap<String, String>) -> Vec<String> {
        let mut out = vec![];
        let mut say = |what: &str, a: String, b: String| {
            if a != b {
                out.push(format!("{what}：{a} → {b}"));
            }
        };
        let color = |c: &Option<Color>| c.map_or("默认".into(), |c| c.to_string());
        let glow = |g: &Option<Vec<Color>>| match g.as_deref() {
            None => "默认".into(),
            Some([]) => "没有".into(),
            Some(g) => join(g.iter()),
        };
        let columns = |n: u8| match n {
            0 => "自动".into(),
            n => format!("{n} 列"),
        };
        // 卸载了的不提
        let apps = |all: &[String], none: &str| match all {
            [] => none.into(),
            all => join(all.iter().filter_map(|a| names.get(a))),
        };
        say("深浅", word(from.mode).into(), word(self.mode).into());
        say("主题色", color(&from.accent), color(&self.accent));
        say("底色", color(&from.background), color(&self.background));
        say("背景光", glow(&from.glow), glow(&self.glow));
        say("特效", word(from.effects).into(), word(self.effects).into());
        say("卡片的边", word(from.edge).into(), word(self.edge).into());
        say(
            "材质",
            word(from.material).into(),
            word(self.material).into(),
        );
        say("透明程度", from.clear.to_string(), self.clear.to_string());
        say("圆角", from.radius.to_string(), self.radius.to_string());
        say(
            "字号",
            from.font_size.to_string(),
            self.font_size.to_string(),
        );
        say("疏密", word(from.density).into(), word(self.density).into());
        say("标题", word(from.titles).into(), word(self.titles).into());
        say("列表", word(from.lists).into(), word(self.lists).into());
        say("按下时", word(from.press).into(), word(self.press).into());
        say("动作", word(from.motion).into(), word(self.motion).into());
        say("图标", word(from.icons).into(), word(self.icons).into());
        say(
            "首页的应用",
            word(from.layout).into(),
            word(self.layout).into(),
        );
        say("首页分", columns(from.columns), columns(self.columns));
        let words = |v: &[Section]| join(v.iter().map(|s| word(*s)));
        say("首页的区块", words(&from.sections), words(&self.sections));
        let used = "按最近用过的";
        say(
            "固定的应用",
            apps(&from.pinned, used),
            apps(&self.pinned, used),
        );
        say(
            "放大的应用",
            apps(&from.large, "没有"),
            apps(&self.large, "没有"),
        );
        let words = |v: &[NavItem]| join(v.iter().map(|s| word(*s)));
        say("底栏", words(&from.nav), words(&self.nav));
        say("底栏的样子", word(from.bar).into(), word(self.bar).into());
        say(
            "选中的",
            word(from.selected).into(),
            word(self.selected).into(),
        );
        out
    }
}

fn join(all: impl Iterator<Item = impl Display>) -> String {
    all.map(|x| x.to_string()).collect::<Vec<_>>().join("、")
}

/// 各个选项给用户看的说法，前端也用它。
pub trait Word: Copy {
    fn word(self) -> &'static str;
}
pub fn word(w: impl Word) -> &'static str {
    w.word()
}
macro_rules! words {
    ($t:ident { $($v:ident $w:literal)* }) => {
        impl Word for $t {
            fn word(self) -> &'static str {
                match self { $(Self::$v => $w),* }
            }
        }
        impl $t {
            pub const ALL: &[Self] = &[$(Self::$v),*];
        }
    };
}
words!(Mode { System "跟随系统" Light "浅色" Dark "深色" });
words!(Effects { Off "关" Soft "淡" Strong "强" });
words!(Edge { Plain "普通" Glow "发光" });
words!(Material { Soft "白卡片" Tonal "色块" Glass "玻璃" });
words!(Bar { Float "浮着" Dock "贴着底边" });
words!(Selected { Fill "灰底" Tint "主题色的字" Pill "图标垫底" });
words!(Lists { Joined "连成一片" Apart "一行一块" });
words!(Press { Shrink "缩小" Morph "变方" Glow "亮起" });
words!(Motion { Calm "平稳" Normal "标准" Lively "活泼" });
words!(Titles { Normal "标准" Large "大而粗" });
words!(Density { Compact "紧凑" Normal "标准" Roomy "宽松" });
words!(IconStyle { Color "彩色" Mono "单色" });
words!(Layout { Cards "卡片" Rows "一行一个" Icons "图标" });
words!(Section { Ask "输入框" Pinned "常用" All "全部应用" Recent "最近的动态" });
words!(NavItem { Apps "应用" Wish "许愿" Timeline "动态" Me "我的" });

/// 一份外观是怎么来的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LookFrom {
    /// 用户自己调的
    Own,
    /// 现成的，它的名称
    Preset(String),
    /// 许愿得到的
    Wish,
}

/// 存着的一份。`id` 是那条用户命令在账本里的编号。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Saved {
    pub id: i64,
    /// 什么时候有的
    pub time: i64,
    /// 最近一次换上是什么时候；许愿得到、还没用过的为空
    pub used: Option<i64>,
    pub from: LookFrom,
    /// 用户说的话
    pub text: Option<String>,
    /// 模型说的话
    pub said: Option<String>,
    /// 改之前的
    pub base: Look,
    pub look: Look,
    /// 说过的话由用户删除了
    #[serde(default)]
    pub erased: bool,
}

/// 保存的外观，给用户看的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SavedLook {
    pub id: i64,
    pub time: i64,
    pub used: Option<i64>,
    pub from: LookFrom,
    pub text: Option<String>,
    pub said: Option<String>,
    /// 当时改了什么，由系统比较得出
    pub changes: Vec<String>,
    pub look: Look,
    pub paint: Paint,
    /// 现在用的就是它
    pub current: bool,
    pub erased: bool,
}

/// 一套现成的，已经放到现在的外观上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PresetLook {
    pub title: String,
    pub description: String,
    pub look: Look,
    pub paint: Paint,
}

/// 正在试用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Trying {
    pub id: i64,
    /// 再过多少毫秒自动换回去
    pub left_ms: i64,
}

/// 现在用的外观；每个页面都要用，所以很小。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookNow {
    pub look: Look,
    pub paint: Paint,
    pub trying: Option<Trying>,
    /// 单独调过的应用
    pub apps: BTreeMap<String, AppLookNow>,
    /// 还没有选过，也没有跳过
    pub choose: bool,
}

/// 用户给一个应用单独调的；没写的跟随整体。属于用户，不属于应用：更新后还在，卸载时一起删。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AppLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<Vec<Color>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<Effects>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub density: Option<Density>,
}

/// 一个应用的界面用的外观：整体的，加上单独调的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppLookNow {
    pub own: AppLook,
    pub look: Look,
    pub paint: Paint,
}

impl AppLook {
    pub fn on(&self, whole: &Look) -> Look {
        Look {
            accent: self.accent.or(whole.accent),
            glow: self.glow.clone().or_else(|| whole.glow.clone()),
            effects: self.effects.unwrap_or(whole.effects),
            radius: self.radius.unwrap_or(whole.radius),
            font_size: self.font_size.unwrap_or(whole.font_size),
            density: self.density.unwrap_or(whole.density),
            ..whole.clone()
        }
    }
}

/// “外观”页要的全部。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookInfo {
    pub now: LookNow,
    pub is_default: bool,
    /// 最近用过的在前
    pub saved: Vec<SavedLook>,
    pub presets: Vec<PresetLook>,
    pub wish: wish::LookNotice,
}

/// 一份还没换上的外观画出来是什么样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookPreview {
    pub look: Look,
    pub paint: Paint,
    /// 和现在用的比，改了什么
    pub changes: Vec<String>,
}

/// 现在用哪一份；都没有就是默认的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct State {
    /// 上一次保留的
    kept: Option<i64>,
    /// 正在试用的，和开始的时间
    trying: Option<(i64, i64)>,
    /// 换过、恢复过默认或跳过了选择
    #[serde(default)]
    asked: bool,
    /// 用默认的时候，固定哪些应用
    #[serde(default)]
    pinned: Vec<String>,
}

impl State {
    fn now(&self) -> Option<i64> {
        self.trying.map(|t| t.0).or(self.kept)
    }

    /// 现在用的；存着的读不出来时用默认的。
    fn look(&self, tx: &Transaction) -> DbResult<Look> {
        let text: Option<String> = match self.now() {
            None => None,
            Some(id) => tx
                .query_row("SELECT body FROM looks WHERE id = ?1", [id], |r| r.get(0))
                .optional()?,
        };
        let saved = text.and_then(|t| serde_json::from_str::<Saved>(&t).ok());
        let plain = Look {
            pinned: self.pinned.clone(),
            ..Look::default()
        };
        let mut all = saved.map(|s| s.look).into_iter().chain([plain]);
        Ok(all.find(|l| l.check().is_ok()).unwrap_or_default())
    }
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}

/// 读不出来的当成没有。
fn read_state(tx: &Transaction) -> DbResult<State> {
    let text: Option<String> = tx
        .query_row("SELECT value FROM config WHERE key = ?1", [NOW], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(text
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default())
}

fn write_state(tx: &Transaction, s: &State) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO config(key, value) VALUES(?1, ?2)",
        params![NOW, json!(s).to_string()],
    )?;
    Ok(())
}

/// 读出状态；试用到时间了就先换回去，记一笔。
fn settle(tx: &Transaction, now: i64) -> DbResult<State> {
    let mut s = read_state(tx)?;
    if let Some((id, since)) = s.trying
        // 系统时间往回调过的也算到时间了，不然可能要等很久
        && !(since..since + TRY_TIME).contains(&now)
    {
        s.trying = None;
        write_state(tx, &s)?;
        let r = NewRecord::new(RecordType::Look, json!({"step": "back", "id": id}));
        append(tx, now, r.parent(id))?;
    }
    Ok(s)
}

/// 全部存着的，最近用过的在前。坏了的跳过。
pub(crate) fn all_saved(tx: &Transaction) -> DbResult<Vec<Saved>> {
    let mut all: Vec<Saved> = tx
        .prepare("SELECT body FROM looks ORDER BY id DESC")?
        .query_map([], |r| r.get::<_, String>(0))?
        .filter_map(|t| t.map(|t| serde_json::from_str(&t).ok()).transpose())
        .collect::<DbResult<_>>()?;
    all.sort_by_key(|s| std::cmp::Reverse(s.used.unwrap_or(s.time)));
    Ok(all)
}

pub(crate) fn save(tx: &Transaction, s: &Saved) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO looks(id, body) VALUES(?1, ?2)",
        params![s.id, to_value(s).to_string()],
    )
    .map(|_| ())
}

/// 超过上限的从旧的删起；正在用的和要换回去的留着。
fn trim(tx: &Transaction) -> DbResult<()> {
    let s = read_state(tx)?;
    let keep = [s.kept, s.trying.map(|t| t.0)];
    for old in all_saved(tx)?.iter().skip(MAX_SAVED) {
        if !keep.contains(&Some(old.id)) {
            tx.execute("DELETE FROM looks WHERE id = ?1", [old.id])?;
        }
    }
    Ok(())
}

/// 单独调过的应用；坏了的当成跟随整体。
fn app_looks(tx: &Transaction) -> DbResult<Vec<(String, AppLook)>> {
    let all: Vec<(String, String)> = tx
        .prepare_cached("SELECT app, body FROM app_looks")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<DbResult<_>>()?;
    let read = |(app, t): (String, String)| {
        let own: AppLook = serde_json::from_str(&t).ok()?;
        let ok = own.on(&Look::default()).check().is_ok();
        ok.then_some((app, own))
    };
    Ok(all.into_iter().filter_map(read).collect())
}

pub(crate) fn exists(tx: &Transaction, id: i64) -> DbResult<bool> {
    tx.prepare_cached("SELECT 1 FROM looks WHERE id = ?1")?
        .exists([id])
}

/// 删除历史：这之前说的话也删掉。
pub(crate) fn forget_texts(tx: &Transaction, before: i64) -> DbResult<()> {
    for s in all_saved(tx)?.iter().filter(|s| s.time < before) {
        erase(tx, s.id, true)?;
    }
    Ok(())
}

/// 删掉说过的话，外观还在。返回删了多少字节，没有可删的返回 None。`really` 为否时只算。
pub(crate) fn erase(tx: &Transaction, id: i64, really: bool) -> DbResult<Option<u64>> {
    let text: Option<String> = tx
        .query_row("SELECT body FROM looks WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    let Some(mut s) = text.and_then(|t| serde_json::from_str::<Saved>(&t).ok()) else {
        return Ok(None);
    };
    let bytes = [&s.text, &s.said].into_iter().flatten().map(String::len);
    let bytes = bytes.sum::<usize>() as u64;
    if s.text.is_none() && s.said.is_none() {
        return Ok(None);
    }
    (s.text, s.said, s.erased) = (None, None, true);
    if really {
        save(tx, &s)?;
    }
    Ok(Some(bytes))
}

/// 应用卸载了：不再固定它，以后装的同名应用也不会自动固定。
pub(crate) fn forget_app(tx: &Transaction, app: &str) -> DbResult<()> {
    let mut state = read_state(tx)?;
    if state.pinned.iter().any(|a| a == app) {
        state.pinned.retain(|a| a != app);
        write_state(tx, &state)?;
    }
    for mut s in all_saved(tx)? {
        let mut found = false;
        for l in [&mut s.look, &mut s.base] {
            for apps in [&mut l.pinned, &mut l.large] {
                found |= apps.iter().any(|a| a == app);
                apps.retain(|a| a != app);
            }
        }
        if found {
            save(tx, &s)?;
        }
    }
    Ok(())
}

impl Core {
    /// 装着的应用的名称。
    pub(crate) fn app_names(&self) -> DbResult<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        for a in self.apps()? {
            let pending = a.pending.as_ref().map(|p| &p.config);
            let Some(config) = a.active.as_ref().or(pending) else {
                continue;
            };
            if let Some((p, _)) = self.package(&a.app, config.version)? {
                out.insert(a.app, p.manifest.name);
            }
        }
        Ok(out)
    }

    /// 常驻进程每秒调用一次：试用到时间就换回去。
    pub(crate) fn settle_look(&self) -> DbResult<()> {
        self.store.tx(|tx| settle(tx, self.now()).map(|_| ()))
    }

    pub fn look_now(&self) -> DbResult<LookNow> {
        let (look, trying, choose, own) = self.store.tx(|tx| {
            let now = self.now();
            let s = settle(tx, now)?;
            let trying = s.trying.map(|(id, since)| Trying {
                id,
                left_ms: since + TRY_TIME - now,
            });
            let choose = !s.asked && s.now().is_none();
            Ok((s.look(tx)?, trying, choose, app_looks(tx)?))
        })?;
        let of_app = |own: AppLook| {
            let look = own.on(&look);
            let paint = paint(&look);
            AppLookNow { own, look, paint }
        };
        Ok(LookNow {
            apps: (own.into_iter()).map(|(a, l)| (a, of_app(l))).collect(),
            paint: paint(&look),
            look,
            trying,
            choose,
        })
    }

    pub fn look_info(&self) -> CommandResult<LookInfo> {
        let now = self.look_now()?;
        let names = self.app_names()?;
        let (state, all) = self.store.tx(|tx| Ok((read_state(tx)?, all_saved(tx)?)))?;
        let saved = (all.into_iter())
            .map(|s| SavedLook {
                changes: s.look.changes(&s.base, &names),
                current: state.now() == Some(s.id),
                id: s.id,
                time: s.time,
                used: s.used,
                from: s.from,
                text: s.text,
                said: s.said,
                paint: paint(&s.look),
                look: s.look,
                erased: s.erased,
            })
            .collect();
        Ok(LookInfo {
            is_default: now.look.is_default(),
            presets: presets::on(&now.look),
            now,
            saved,
            wish: self.look_notice()?,
        })
    }

    /// 检查一份外观；没装的应用不固定。
    fn checked_look(&self, mut look: Look) -> CommandResult<Look> {
        look.check()
            .map_err(|m| error(CommandErrorCode::Invalid, m))?;
        let apps = self.apps()?;
        for all in [&mut look.pinned, &mut look.large] {
            all.retain(|p| apps.iter().any(|a| a.app == *p) && !self.is_leaving(p));
        }
        Ok(look)
    }

    pub fn preview_look(&self, look: Look) -> CommandResult<LookPreview> {
        let look = self.checked_look(look)?;
        let now = self.look_now()?;
        Ok(LookPreview {
            paint: paint(&look),
            changes: look.changes(&now.look, &self.app_names()?),
            look,
        })
    }

    /// 换上，开始试用。`saved`：是存着的哪一份；改过了就另存一份。
    pub fn use_look(&self, id: i64, look: Look, saved: Option<i64>) -> CommandResult<LookInfo> {
        let look = self.checked_look(look)?;
        self.store.tx(|tx| {
            let now = self.now();
            let mut state = settle(tx, now)?;
            let base = state.look(tx)?;
            // 同一份不重复存；带着话的只在用户就是选了它时才算同一份
            let old = (all_saved(tx)?.into_iter())
                .find(|s| s.look == look && (saved == Some(s.id) || s.from != LookFrom::Wish));
            let entry = match old {
                Some(s) => Saved {
                    used: Some(now),
                    ..s
                },
                None => Saved {
                    id,
                    time: now,
                    used: Some(now),
                    from: presets::named(&base, &look).map_or(LookFrom::Own, LookFrom::Preset),
                    text: None,
                    said: None,
                    base,
                    look,
                    erased: false,
                },
            };
            save(tx, &entry)?;
            (state.trying, state.asked) = (Some((entry.id, now)), true);
            write_state(tx, &state)?;
            trim(tx)
        })?;
        self.look_info()
    }

    /// 试用的留下（`keep`）或换回去。`id`：看到的是在试用哪一份。
    pub fn end_look_trying(&self, id: i64, keep: bool) -> CommandResult<LookInfo> {
        let done = self.store.tx(|tx| {
            let mut state = settle(tx, self.now())?;
            if state.trying.is_none_or(|t| t.0 != id) {
                return Ok(false);
            }
            if keep {
                state.kept = Some(id);
            }
            state.trying = None;
            write_state(tx, &state)?;
            Ok(true)
        })?;
        match done {
            true => self.look_info(),
            false => Err(error(
                CommandErrorCode::Stale,
                match keep {
                    true => "已经换回去了；还想用的话，在保存的外观里再换上",
                    false => "已经不在试用它了",
                },
            )),
        }
    }

    /// 恢复默认，立即生效；也用来跳过第一次的选择。固定的应用不变；存着的东西坏了也行。
    pub fn reset_look(&self) -> DbResult<()> {
        self.store.tx(|tx| {
            let state = State {
                asked: true,
                pinned: read_state(tx)?.look(tx)?.pinned,
                ..State::default()
            };
            write_state(tx, &state)
        })
    }

    /// 固定哪些应用，按顺序；立即生效。这是整理首页，不算换外观：存着的每一份都跟着改，
    /// 换来换去时固定的不变。
    pub fn pin_apps(&self, pinned: Vec<String>) -> CommandResult<LookNow> {
        let look = self.checked_look(Look {
            pinned,
            ..Look::default()
        })?;
        self.store.tx(|tx| {
            let mut state = read_state(tx)?;
            for mut s in all_saved(tx)? {
                s.look.pinned.clone_from(&look.pinned);
                s.base.pinned.clone_from(&look.pinned);
                save(tx, &s)?;
            }
            state.pinned = look.pinned;
            write_state(tx, &state)
        })?;
        Ok(self.look_now()?)
    }

    /// 给一个应用单独调，立即生效；都不写就是跟随整体。
    pub fn set_app_look(&self, app: &str, own: AppLook) -> CommandResult<LookNow> {
        self.known(app)?;
        (own.on(&Look::default()).check()).map_err(|m| error(CommandErrorCode::Invalid, m))?;
        self.store.tx(|tx| match own == AppLook::default() {
            true => tx.execute("DELETE FROM app_looks WHERE app = ?1", [app]),
            // 刚刚卸载了的不留下
            false => tx.execute(
                "INSERT OR REPLACE INTO app_looks(app, body)
                 SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM apps WHERE app = ?1)",
                params![app, to_value(&own).to_string()],
            ),
        })?;
        Ok(self.look_now()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 前端的选项和说法和这里的相同。
    #[test]
    fn the_page_offers_the_same_options() {
        fn same<T: Word + Serialize>(name: &str, all: &[T]) {
            let all: Vec<_> = (all.iter())
                .map(|w| format!("[{}, \"{}\"]", json!(w), word(*w)))
                .collect();
            let line = format!("  {name}: [{}],\n", all.join(", "));
            let js = include_str!("../web/assets/looks.js");
            assert!(js.contains(&line), "looks.js 里要有：{line}");
        }
        same("mode", Mode::ALL);
        same("effects", Effects::ALL);
        same("edge", Edge::ALL);
        same("material", Material::ALL);
        same("titles", Titles::ALL);
        same("lists", Lists::ALL);
        same("press", Press::ALL);
        same("motion", Motion::ALL);
        same("bar", Bar::ALL);
        same("selected", Selected::ALL);
        same("density", Density::ALL);
        same("icons", IconStyle::ALL);
        same("layout", Layout::ALL);
        same("sections", Section::ALL);
        same("nav", NavItem::ALL);
    }

    /// 打印展示页要的数据：改了现成的几套后照着更新 `85-looks.json`。
    #[test]
    #[ignore]
    fn print_presets() {
        println!("PRESETS{}", json!(presets::on(&Look::default())));
    }
}
