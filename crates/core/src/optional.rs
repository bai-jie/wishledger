//! 可选权限：清单的 `optional`，用到时才问用户要，按功能一组一组给。
//!
//! - 只有用户刚在应用界面里点的那一下（`Approvals::tapped`）能让系统来问，给了的也只在那时有效。
//!   定时、有新文件、别的应用请求引起的，一律当作没有给。
//! - 给的是看到的那些：以后范围、限定变了（只是数字变小除外），就当没有给过。
//! - 写了 `switch` 的，那个开关打开着，这一组就按必需的算：自己运行时也有。打开要像改设置一样确认，
//!   关掉马上生效（见 `Approver::closed`、`Core::switch_off`）。
//! - 这一组要用、还没填的设置可以在卡上填，和给权限一起存（见 filling.rs）。
//! - 应用只知道“没有得到允许”，和别的拒绝一样；没有办法问给了没有。
//!
//! 查的时候见 `Approver::closed`，问在 asking.rs，这里是格式、存下来的和给用户看的。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    approver::{Basis, BasisKind},
    builtin::remind::REMIND,
    capability::{self, FS_ADDED, MAIL_LIST, MAIL_RECEIVED},
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_file::is_versioned,
    core::{Core, LoadedApp, find_app, json_column},
    ledger::DbResult,
    limits::LimitsNow,
    manifest::{
        Config, ItemNow, Manifest, ON, SECRET, Scope, ScopeItem, SettingKind, SettingSpec,
        Trigger, check_label, is_name,
    },
    switches::PermissionEntry,
    types::{ErrorCode, RequestError},
};

/// 一组用到时才要的权限，对应一个功能。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OptionalSpec {
    /// 这个功能叫什么，如“导出到 Notion”
    pub title: String,
    /// `permissions` 里的哪几条，写成 "net.send:api.notion.com"、"secret:@设置名"、"llm.ask:用途"
    pub permissions: Vec<String>,
    /// 它自己运行时也要用的：一个 "type": "switch" 的设置，用户打开了，这一组就和启用时给的一样
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<String>,
}

/// 一条权限属于哪一组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub title: String,
    /// 决定它自己运行时有没有的开关
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<String>,
    /// 开关打开着：按必需的算
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on: bool,
}

/// 开关现在开着没有。
pub(crate) fn is_on(settings: &BTreeMap<String, String>, switch: &str) -> bool {
    settings.get(switch).is_some_and(|v| v == ON)
}

/// 用户对一组选了什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptionalChoice {
    /// 给了，只在用户操作时有效
    Given,
    /// 不给，也不再问
    Refused,
}

/// 给的时候看到的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    scope: Option<Scope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limits: Option<LimitsNow>,
}

/// 存下来的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choice: Option<OptionalChoice>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    items: BTreeMap<String, Seen>,
    /// 什么时候选的（毫秒时间戳）
    #[serde(default)]
    since: i64,
    /// 它自己运行时要用、没有得到，最近一次是什么时候
    #[serde(default, skip_serializing_if = "Option::is_none")]
    missed: Option<i64>,
}

/// 一组现在怎么样，给用户看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OptionalNow {
    pub name: String,
    /// 应用写的
    pub title: String,
    /// 是哪几条：`PermissionEntry::key`
    pub items: Vec<String>,
    /// 没有就是用到时问；给过、但后来变了的也是
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<OptionalChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// 它自己运行时要用、没有得到，最近一次是什么时候
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<i64>,
    /// 要先填的设置
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
    /// 它自己运行时也要用的，由这个开关决定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<SwitchNow>,
}

/// 决定一组权限在它自己运行时有没有的开关。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SwitchNow {
    /// 设置的名字
    pub setting: String,
    /// 应用写的
    pub title: String,
    pub on: bool,
}

/// 问用户要一组权限时给他看的，和请求的内容在同一张卡上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OptionalOffer {
    pub name: String,
    pub title: String,
    /// 这一组的全部，不只是这次用到的
    pub items: Vec<PermissionEntry>,
    /// 要先填的设置。有的话这张卡只问填什么、给不给：应用刚才的请求是照没填时写的，不会做
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fill: Vec<FillField>,
}

/// 卡上要填的一项设置，和现在填了什么。答复之前只在内存里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FillField {
    pub key: String,
    pub spec: SettingSpec,
    /// 密钥的只有名字
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// 刚在卡上填的新密钥，批准时才存
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_secret: bool,
}

/// 用户怎样答复一张要权限的卡。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptionalAnswer {
    /// 给它，以后操作时都有
    Give,
    /// 不给，以后也不问
    Refuse,
}

/// 为什么现在不能用这一组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// 不是用户刚点的
    NotTapped,
    Refused,
    /// 可以问
    NotGiven,
}

/// 请求要用、现在不能用的一组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Closed {
    pub group: Group,
    pub why: Why,
}

fn quoted(title: &str) -> String {
    format!("“{}”", title.replace(['“', '”'], "'"))
}

/// 决定的依据里这样写。这一句删除内容后仍然留着，应用写的名字放在 `detail` 里。
pub(crate) const MUST_FILL: &str = "用到时才要的权限，要先填好设置";
pub(crate) const ONLY_TAPPED: &str = "用到时才要的权限，只在你操作时能用";
pub(crate) const FILLED: &str = "刚填好设置、给了权限，这一次没有做";
pub(crate) const REFUSED: &str = "用到时才要的权限，你没有给它";
pub(crate) const NOT_GIVEN: &str = "用到时才要的权限还没有给，先问你";

fn basis(text: &str, detail: String) -> Basis {
    Basis {
        kind: BasisKind::Optional,
        rule_id: None,
        text: text.into(),
        detail: Some(detail),
    }
}

impl Closed {
    pub fn basis(&self) -> Basis {
        let text = match self.why {
            Why::NotTapped => ONLY_TAPPED,
            Why::Refused => REFUSED,
            Why::NotGiven => NOT_GIVEN,
        };
        basis(text, quoted(&self.group.title))
    }
}

pub(crate) fn just_filled(title: &str) -> Basis {
    basis(FILLED, quoted(title))
}

pub(crate) fn must_fill(title: &str, unset: &[String]) -> Basis {
    let unset: Vec<_> = unset.iter().map(|t| quoted(t)).collect();
    basis(
        MUST_FILL,
        format!("{}要用{}", quoted(title), unset.join("、")),
    )
}

/// 清单里的各条属于哪一组。
pub(crate) fn group_of(
    m: &Manifest,
    key: &str,
    settings: &BTreeMap<String, String>,
) -> Option<Group> {
    (m.optional.iter())
        .find(|(_, o)| o.permissions.iter().any(|p| p == key))
        .map(|(name, o)| Group {
            name: name.clone(),
            title: o.title.clone(),
            switch: o.switch.clone(),
            on: o.switch.as_ref().is_some_and(|s| is_on(settings, s)),
        })
}

/// 这个请求要不要靠用到时才要的权限，只看清单和开关。`sure`：说不准的不算。
pub(crate) fn asks_for(
    m: &Manifest,
    settings: &BTreeMap<String, String>,
    capability: &str,
    args: &Value,
    sure: bool,
) -> bool {
    let key = capability::permission_of(capability);
    let items = m.items(settings);
    let mut mine = (items.iter()).filter(|i| {
        i.of.permission == key
            && match &i.of.item {
                Some(ScopeItem::Literal(what)) if key == capability::LLM => args["use"] == **what,
                _ => true,
            }
    });
    let optional = ItemNow::later;
    match sure {
        true => mine.clone().next().is_some() && mine.all(optional),
        false => mine.any(optional),
    }
}

/// 没有给时应用得到的，和真的一样。
pub(crate) fn denied(capability: &str) -> RequestError {
    RequestError::new(ErrorCode::Denied, format!("没有得到允许：{capability}"))
}

const MOST: usize = 20;

pub(crate) fn check(m: &Manifest) -> Result<(), String> {
    if m.optional.is_empty() {
        return Ok(());
    }
    if m.ui.is_none() {
        return Err("optional 只在用户操作界面时有用；没有写 ui 的应用不能写 optional".into());
    }
    if m.optional.len() > MOST {
        return Err(format!("optional 超过 {MOST} 组"));
    }
    let items = m.items(&BTreeMap::new());
    let mut seen = BTreeSet::new();
    let mut switches = BTreeSet::new();
    for (name, o) in &m.optional {
        if let Some(k) = &o.switch {
            let fits = (m.settings.get(k)).is_some_and(|s| {
                s.kind == SettingKind::Switch && !s.required && s.default.is_none()
            });
            if !fits {
                return Err(format!(
                    "optional 的 {name} 的 switch 写的 {k} 要是一个 \"type\": \"switch\" 的设置，不写 required 和 default：一开始是关着的，由用户打开"
                ));
            }
            // 一个开关只管一组：打开它时看到的就是全部
            if !switches.insert(k) {
                return Err(format!("开关 {k} 在 optional 里写了两次，只能管一组"));
            }
            let alone = m.triggers.iter().any(|t| t.event != "manual");
            if !alone && m.provides.is_empty() {
                return Err(format!(
                    "optional 的 {name} 写了 switch，但它不会自己运行：没有别的 trigger，也没有 provides"
                ));
            }
        }
        if !is_name(&name.replace('_', "-")) {
            return Err(format!(
                "optional 的名字 {name:?} 不合格：用小写字母、数字、下划线"
            ));
        }
        if o.title.trim().is_empty() {
            return Err(format!("optional 的 {name} 没有写 title"));
        }
        check_label("optional 的 title", &o.title, 40)?;
        if o.permissions.is_empty() {
            return Err(format!("optional 的 {name} 没有写 permissions"));
        }
        for p in &o.permissions {
            let Some(i) = items.iter().find(|i| i.of.to_string() == *p) else {
                let all: Vec<_> = items.iter().map(|i| i.of.to_string()).collect();
                return Err(format!(
                    "optional 的 {name} 写了 {p:?}，但清单里没有这一条权限；有的是 {}",
                    all.join("、")
                ));
            };
            let key = &i.of.permission;
            // 提醒定好以后由系统到时发出，那时用户没有在操作
            if ["state", REMIND].contains(&&**key) || is_versioned(key) {
                return Err(format!("{key} 不能写进 optional"));
            }
            if let Some(ScopeItem::Picked { .. }) = i.of.item {
                return Err(format!(
                    "{p} 不能写进 optional：用户选了文件就算给了，不会另外问"
                ));
            }
            if !seen.insert(p) {
                return Err(format!("{p} 在 optional 里写了两次，只能属于一组"));
            }
            let watched = |t: &Trigger| match &*t.event {
                FS_ADDED => key == "fs.list" && t.folder == i.of.item,
                MAIL_RECEIVED => key == MAIL_LIST && t.mailbox == i.of.item,
                _ => false,
            };
            if let Some(t) = m.triggers.iter().find(|t| watched(t)) {
                return Err(format!("{p} 是 {} 要用的，不能写进 optional", t.event));
            }
        }
    }
    // 密钥只能发给一个网站：那里只有用到时才去，密钥就也是用到时才要
    for (key, s) in &m.settings {
        let secret = format!("{SECRET}:@{key}");
        let (Some(site), false) = (&s.send_to, seen.contains(&secret)) else {
            continue;
        };
        let reaches = |i: &&ItemNow| match &i.of.item {
            _ if !i.of.permission.starts_with("net.") => false,
            Some(ScopeItem::Literal(d)) => crate::approver::domain_matches(d, site),
            Some(ScopeItem::Setting { setting }) => {
                // 网址由用户填的，说不准是不是那里
                setting == key || m.settings.get(setting).is_some_and(|x| x.send_to.is_none())
            }
            Some(ScopeItem::Picked { .. }) | None => false,
        };
        let mut all = items.iter().filter(reaches).peekable();
        if all.peek().is_some() && all.all(|i| i.group.is_some()) {
            return Err(format!(
                "密钥 {key} 只发给 {site}，去那里的权限都写进了 optional：{secret:?} 也要写进同一组"
            ));
        }
    }
    Ok(())
}

/// 这些设置只有用到时才要的权限用得着：没填也能启用。开关打开着的那几组不算。
pub(crate) fn only_optional(m: &Manifest, settings: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut mine = BTreeSet::new();
    let mut others = BTreeSet::new();
    for i in m.items(settings) {
        let used = settings_of(m, &i);
        match i.later() {
            true => mine.extend(used),
            false => others.extend(used),
        }
    }
    for t in &m.triggers {
        others.extend(t.only_if.clone());
        if let Some(ScopeItem::Setting { setting }) = &t.folder {
            others.insert(setting.clone());
        }
    }
    mine.retain(|k| !others.contains(k));
    mine
}

/// 一条权限用到哪些设置：决定范围的，和限定里的。
fn settings_of(m: &Manifest, i: &ItemNow) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(ScopeItem::Setting { setting }) = &i.of.item {
        out.insert(setting.clone());
    }
    if let Some(l) = m.limits.get(&i.of.to_string()) {
        out.extend(l.uses());
    }
    out
}

/// 这一组还有哪些设置没填。
pub(crate) fn unset_keys(
    m: &Manifest,
    settings: &BTreeMap<String, String>,
    name: &str,
) -> Vec<String> {
    let mut keys = BTreeSet::new();
    for i in m.items(settings) {
        if i.group.as_ref().is_some_and(|g| g.name == name) {
            keys.extend(settings_of(m, &i));
        }
    }
    let empty = |k: &String| settings.get(k).is_none_or(|v| v.trim().is_empty());
    keys.into_iter().filter(empty).collect()
}

/// 它们给用户看的标题。
pub(crate) fn unset(m: &Manifest, settings: &BTreeMap<String, String>, name: &str) -> Vec<String> {
    (unset_keys(m, settings, name).into_iter())
        .map(|k| m.settings.get(&k).map_or(k.clone(), |s| s.title.clone()))
        .collect()
}

impl Kept {
    /// 现在的这一组，是不是还在给的时候看到的里面。
    fn covers(&self, now: &[&ItemNow]) -> bool {
        self.choice == Some(OptionalChoice::Given)
            && !now.is_empty()
            && now.iter().all(|i| {
                (self.items.get(&i.of.to_string())).is_some_and(|s| {
                    s.scope == i.scope && s.scope.is_some() && within(&i.limits, &s.limits)
                })
            })
    }

    pub fn is_refused(&self) -> bool {
        self.choice == Some(OptionalChoice::Refused)
    }

    pub fn choice_for(&self, now: &[&ItemNow]) -> Option<OptionalChoice> {
        match self.choice {
            Some(OptionalChoice::Given) if !self.covers(now) => None,
            c => c,
        }
    }
}

fn within(now: &Option<LimitsNow>, then: &Option<LimitsNow>) -> bool {
    match (now, then) {
        (None, None) => true,
        (Some(now), Some(then)) => now.within(then),
        _ => false,
    }
}

fn given(items: &[&ItemNow], now: i64) -> Kept {
    let seen = |i: &&ItemNow| {
        let seen = Seen {
            scope: i.scope.clone(),
            limits: i.limits.clone(),
        };
        (i.of.to_string(), seen)
    };
    Kept {
        choice: Some(OptionalChoice::Given),
        items: items.iter().map(seen).collect(),
        since: now,
        missed: None,
    }
}

pub(crate) fn kept_in(tx: &Transaction, app: &str) -> DbResult<BTreeMap<String, Kept>> {
    tx.prepare_cached("SELECT name, body FROM optional WHERE app = ?1")?
        .query_map([app], |r| {
            let body: String = r.get(1)?;
            Ok((r.get(0)?, json_column(&body)?))
        })?
        .collect()
}

fn save(tx: &Transaction, app: &str, name: &str, k: &Kept) -> DbResult<()> {
    let body = capability::to_value(k).to_string();
    tx.execute(
        "INSERT OR REPLACE INTO optional(app, name, body) VALUES(?1, ?2, ?3)",
        params![app, name, body],
    )?;
    Ok(())
}

fn forget(tx: &Transaction, app: &str, name: &str) -> DbResult<()> {
    tx.execute(
        "DELETE FROM optional WHERE app = ?1 AND name = ?2",
        params![app, name],
    )?;
    Ok(())
}

pub(crate) fn of_group<'a>(items: &'a [ItemNow], name: &str) -> Vec<&'a ItemNow> {
    let mine = |i: &&ItemNow| i.group.as_ref().is_some_and(|g| g.name == name);
    items.iter().filter(mine).collect()
}

/// 记下给了这一组，`items` 是现在的全部。
pub(crate) fn give(
    tx: &Transaction,
    app: &str,
    name: &str,
    items: &[ItemNow],
    time: i64,
) -> DbResult<()> {
    let missed = kept_in(tx, app)?.remove(name).and_then(|k| k.missed);
    let k = Kept {
        missed,
        ..given(&of_group(items, name), time)
    };
    save(tx, app, name, &k)
}

/// 启用一个版本时：清单里没有了的忘掉；以前一启用就有、现在改成用到时才要的，算已经给了。
pub(crate) fn carry(
    tx: &Transaction,
    app: &str,
    before: &[ItemNow],
    now: &[ItemNow],
    time: i64,
) -> DbResult<()> {
    let names: BTreeSet<_> = (now.iter())
        .filter_map(|i| Some(i.group.as_ref()?.name.clone()))
        .collect();
    let mut kept = kept_in(tx, app)?;
    // 确认了打开开关，以前的“不给”就不算了；以后关掉，用到时重新问
    for g in now.iter().filter_map(|i| i.group.as_ref()) {
        if let Some(k) = kept.get_mut(&g.name)
            && g.on
            && k.choice == Some(OptionalChoice::Refused)
        {
            k.choice = None;
            save(tx, app, &g.name, k)?;
        }
    }
    for name in kept.keys().filter(|n| !names.contains(*n)) {
        forget(tx, app, name)?;
    }
    for name in names.iter().filter(|n| !kept.contains_key(*n)) {
        let mine = of_group(now, name);
        let had = |i: &&ItemNow| {
            before.iter().any(|b| {
                b.of == i.of
                    && b.group.is_none()
                    && b.scope.is_some()
                    && b.scope == i.scope
                    && within(&i.limits, &b.limits)
            })
        };
        if mine.iter().all(had) {
            save(tx, app, name, &given(&mine, time))?;
        }
    }
    Ok(())
}

fn title_of(m: &Manifest, setting: &str) -> String {
    (m.settings.get(setting)).map_or(setting.into(), |s| s.title.clone())
}

/// 两个版本里都有的权限，以前用到时才要，现在一启用就有：它自己运行时也能用了。
pub(crate) fn now_required(old: &LoadedApp, new: &LoadedApp) -> Vec<String> {
    let before = old.manifest.items(&old.config.settings);
    (new.manifest.items(&new.config.settings).iter())
        .filter(|i| !i.later())
        .filter(|i| before.iter().any(|b| b.of == i.of && b.later()))
        .map(|i| {
            let title = capability::permission_title(&i.of.permission);
            let shown = i.shown.as_ref().map(|s| format!("（{s}）"));
            let when = match i.group.as_ref().and_then(|g| g.switch.as_ref()) {
                Some(k) => format!("打开{}以后就有", quoted(&title_of(&new.manifest, k))),
                None => "现在启用了就有".into(),
            };
            format!(
                "“{title}”{}原来用到时才要，{when}，它自己运行时也能用",
                shown.unwrap_or_default()
            )
        })
        .collect()
}

/// 权限一行一行列出来时，每一组一行。
pub(crate) fn lines(a: &LoadedApp) -> Vec<String> {
    let items = a.manifest.items(&a.config.settings);
    let one = |(name, o): (&String, &OptionalSpec)| {
        let what: Vec<_> = (of_group(&items, name).iter())
            .map(|i| {
                let shown = i.shown.as_ref().map(|s| format!("（{s}）"));
                let title = capability::permission_title(&i.of.permission);
                format!("{title}{}", shown.unwrap_or_default())
            })
            .collect();
        let when = match &o.switch {
            Some(k) if is_on(&a.config.settings, k) => {
                format!(
                    "{}开着，它自己运行时也有",
                    quoted(&title_of(&a.manifest, k))
                )
            }
            _ => "用到时才要，那时再问你".into(),
        };
        format!("{when}：{}要{}", quoted(&o.title), what.join("、"))
    };
    a.manifest.optional.iter().map(one).collect()
}

impl Core {
    pub(crate) fn optional_kept(&self, app: &str) -> DbResult<BTreeMap<String, Kept>> {
        self.store.tx(|tx| kept_in(tx, app))
    }

    /// 各组现在怎么样。
    pub(crate) fn optional_now(
        &self,
        a: &LoadedApp,
        items: &[ItemNow],
    ) -> DbResult<Vec<OptionalNow>> {
        if a.manifest.optional.is_empty() {
            return Ok(vec![]);
        }
        let kept = self.optional_kept(a.id())?;
        let one = |(name, o): (&String, &OptionalSpec)| {
            let mine = of_group(items, name);
            let k = kept.get(name);
            let choice = k.and_then(|k| k.choice_for(&mine));
            OptionalNow {
                name: name.clone(),
                title: o.title.clone(),
                items: mine.iter().map(|i| i.of.to_string()).collect(),
                since: k.filter(|_| choice.is_some()).map(|k| k.since),
                missed: k.and_then(|k| k.missed),
                unset: unset(&a.manifest, &a.config.settings, name),
                switch: o.switch.as_ref().map(|k| SwitchNow {
                    setting: k.clone(),
                    title: title_of(&a.manifest, k),
                    on: is_on(&a.config.settings, k),
                }),
                choice,
            }
        };
        Ok(a.manifest.optional.iter().map(one).collect())
    }

    /// 它自己运行时要用、没有得到：同一组只留最近一次。
    pub(crate) fn note_missed(&self, app: &str, name: &str) -> DbResult<()> {
        let now = self.now();
        self.store.tx(|tx| {
            // 刚刚卸载了的不留
            if find_app(tx, app)?.is_none() {
                return Ok(());
            }
            let mut k = kept_in(tx, app)?.remove(name).unwrap_or_default();
            k.missed = Some(now);
            save(tx, app, name, &k)
        })
    }

    /// 记下用户的答复。`seen`：他看到的那一组；现在在用的版本里不是这样了就不记。
    pub(crate) fn answer_optional(
        &self,
        app: &str,
        name: &str,
        seen: &[ItemNow],
        answer: OptionalAnswer,
    ) -> CommandResult<()> {
        let stale = || {
            CommandError::new(
                CommandErrorCode::Stale,
                "它的设置或要的权限刚刚变了，没有改，请重新看",
            )
        };
        let row = self.known(app)?;
        let config = row.active.as_ref().ok_or_else(stale)?;
        let invalid = |m| CommandError::new(CommandErrorCode::Invalid, m);
        let loaded = self.load_with(app, config, true).map_err(invalid)?;
        let items = self.items_of(&loaded)?;
        let mine = of_group(&items, name);
        if mine.is_empty() || !mine.iter().copied().eq(of_group(seen, name)) {
            return Err(stale());
        }
        let now = self.now();
        let done = self.store.tx(|tx| {
            if find_app(tx, app)?.is_none_or(|a| a.active != row.active) {
                return Ok(false);
            }
            let old = kept_in(tx, app)?.remove(name).unwrap_or_default();
            let k = match answer {
                OptionalAnswer::Give => given(&mine, now),
                OptionalAnswer::Refuse => Kept {
                    choice: Some(OptionalChoice::Refused),
                    since: now,
                    ..Default::default()
                },
            };
            save(
                tx,
                app,
                name,
                &Kept {
                    missed: old.missed,
                    ..k
                },
            )?;
            Ok(true)
        })?;
        match done {
            true => Ok(()),
            false => Err(stale()),
        }
    }

    /// 在权限那里改：收回给过的，改成不给，或改回用到时再问。这里不能给：要在用到时看着内容给。
    /// 有开关、开着的，一起关掉。
    pub(crate) fn set_optional(&self, app: &str, name: &str, refuse: bool) -> CommandResult<()> {
        let row = self.known(app)?;
        let configs = [row.active.as_ref(), row.pending.as_ref().map(|p| &p.config)];
        let has = |c: &&Config| {
            (self.package(app, c.version).ok().flatten())
                .is_some_and(|(p, _)| p.manifest.optional.contains_key(name))
        };
        if !configs.into_iter().flatten().any(|c| has(&c)) {
            return Err(CommandError::new(
                CommandErrorCode::NotFound,
                "它没有这一组用到时才要的权限",
            ));
        }
        let now = self.now();
        let keys: Vec<_> = (configs.into_iter().flatten())
            .filter_map(|c| self.package(app, c.version).ok().flatten())
            .filter_map(|(p, _)| p.manifest.optional.get(name)?.switch.clone())
            .collect();
        self.switch_off(app, &keys)?;
        Ok(self.store.tx(|tx| {
            if find_app(tx, app)?.is_none() {
                return Ok(());
            }
            let old = kept_in(tx, app)?.remove(name).unwrap_or_default();
            let k = Kept {
                choice: refuse.then_some(OptionalChoice::Refused),
                since: now,
                missed: old.missed,
                ..Default::default()
            };
            save(tx, app, name, &k)
        })?)
    }

    /// 关掉这几个开关：正在用的和待启用的都关，马上生效，不用确认，只会变少。
    /// 靠它定时、看新文件和新邮件的也停了；再打开要重新确认。
    pub(crate) fn switch_off(&self, app: &str, keys: &[String]) -> CommandResult<()> {
        let row = self.known(app)?;
        let less = |c: &Config| {
            let mut c = c.clone();
            keys.iter().for_each(|k| {
                c.settings.remove(k);
            });
            c
        };
        let active = row.active.as_ref().map(less);
        let pending = row.pending.as_ref().map(|p| less(&p.config));
        if active == row.active && pending.as_ref() == row.pending.as_ref().map(|p| &p.config) {
            return Ok(());
        }
        let loaded = match &active {
            Some(c) => {
                let invalid = |m| CommandError::new(CommandErrorCode::Invalid, m);
                Some(self.load_with(app, c, true).map_err(invalid)?)
            }
            None => None,
        };
        let places = loaded.as_ref().map(|l| self.watched(l));
        let done = self.update_app(app, |tx, a| {
            let was = a.pending.as_ref().map(|p| &p.config);
            if a.active != row.active || was != row.pending.as_ref().map(|p| &p.config) {
                return Ok(false);
            }
            let changed = a.active != active;
            a.active = active.clone();
            if let (Some(p), Some(c)) = (&mut a.pending, pending) {
                p.config = c;
            }
            if a.pending.as_ref().map(|p| &p.config) == a.active.as_ref() {
                a.pending = None;
            }
            if let (Some(l), Some(places), true) = (&loaded, &places, changed) {
                self.reset_timers(tx, app, &l.timers(), true)?;
                self.reset_watches(tx, app, places)?;
            }
            Ok(true)
        })?;
        if !done {
            return Err(CommandError::new(
                CommandErrorCode::Stale,
                "刚刚在别处改过了，没有改，请重新看",
            ));
        }
        if let Some(l) = loaded.filter(|_| self.is_enabled(app)) {
            self.start_watching(&l);
        }
        Ok(())
    }
}
