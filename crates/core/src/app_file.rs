//! 应用文件：一份看得懂的 JSON，有两种。备份给自己留着，带上设置和它保存的数据，以后再装回来；
//! 分享是发给别人的，只有清单、代码、例子和用户勾选的设置。
//!
//! 文件里写的是哪种，谁都能改，所以只影响怎么说、怎么处理设置，不影响要过哪几步。
//! 装它和装新应用是同一条路，一步不少。带来的数据先放在 `brought_data` 表，
//! 用户同意启用之后才成为应用保存的数据；同意之前的预演和界面看得到它，但改不了。

use std::{collections::BTreeMap, fmt::Write};

use chrono::DateTime;
use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    bounds::{MAX_DEPTH, check_text_up_to},
    builtin::{Overlay, state::check_data},
    capability::{LLM, to_value},
    command::{CommandError, CommandErrorCode, CommandResult, InstallResult, ItemProblem},
    contract_file::ContractFile,
    core::Core,
    ledger::DbResult,
    manifest::{
        Config, Example, Manifest, Package, PermissionSpec, ScopeItem, SettingKind, check_setting,
    },
    picking::{self, WHAT},
    review::{about, trigger_texts, ui_texts},
    text::json_text,
    ui::look::{Color, Icon},
    uninstall::{AppData, data_of},
};

/// 应用文件的格式。改了就加 1，只认这一版。
const FORMAT: u32 = 3;
/// 应用文件最多多少字节：应用包和数据的上限加起来再宽一点。
pub const MAX_FILE: usize = 30 << 20;
/// 最多几个值（代码每行算一个）、几条数据：字节数不大，也可以很占内存。
const MAX_VALUES: usize = 1_000_000;
const MAX_ITEMS: usize = 100_000;
/// 用不了的设置最多列出几项。
const MAX_SKIPPED: usize = 20;
/// 装之前最多列出几项带来的设置。
const MAX_LISTED: usize = 100;

const ABOUT: &[&str] = &[
    "这是 wishledger 导出的一个应用。以后可以用它把应用装回来，也可以装到别的电脑上。",
    "里面有：清单（manifest）、代码（code）、例子（examples）、能力的约定（contracts，用到时才有）、设置（settings）、它保存的数据（data）。",
    "里面没有：密钥、选过的文件夹（left_out 列出了要重新填的设置）、同意过的权限、规则、选的模型、时间线。",
    "这是备份，设置和数据里可能有隐私，不要直接发给别人；要发给别人，用“分享”。",
];

const ABOUT_SHARED: &[&str] = &[
    "这是别人分享的一个 wishledger 应用。用 wishledger 打开它，先看清楚，再决定装不装。",
    "里面有：清单（manifest）、代码（code）、例子（examples）、能力的约定（contracts，用到时才有）、分享的人选了带上的设置（settings）。",
    "里面没有：密钥、选过的文件夹、保存的数据、没有选的设置。",
    "wishledger 没有检查过它，也不知道是谁写的。",
];

/// 应用文件是哪一种。由文件自己写，不可信。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// 给自己留的：带着设置和保存的数据
    Backup,
    /// 发给别人的：没有数据，设置只有选了的
    Share,
}

/// 应用文件的内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppFile {
    /// 格式版本，也说明这是应用文件
    pub wishledger_app: u32,
    pub kind: FileKind,
    /// 给人看的说明
    #[serde(default)]
    pub about: Vec<String>,
    /// 什么时候导出的，如 "2026-01-15T10:00:00+08:00"
    pub exported_at: String,
    pub manifest: Manifest,
    /// actor → 代码的每一行
    pub code: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub examples: Vec<Example>,
    /// 它实现的、要请求的能力的约定全文
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contracts: BTreeMap<String, ContractFile>,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// 备份里：填过但没有带上的设置，即密钥、文件夹
    #[serde(default)]
    pub left_out: Vec<String>,
    /// 它保存的数据
    #[serde(default)]
    pub data: BTreeMap<String, Value>,
}

/// 装应用文件的结果。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImportResult {
    pub installed: InstallResult,
    pub from_file: FromFile,
    /// 带来的数据，启用时才放回
    pub data: AppData,
}

/// 应用文件里有什么，装之前看。没有运行过里面的代码，也没有检查过。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileInfo {
    pub app: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub icon: Icon,
    pub color: Color,
    pub kind: FileKind,
    /// 文件里写的导出时间
    pub exported_at: i64,
    /// 清单里申请的，一项一行
    pub permissions: Vec<String>,
    pub triggers: Vec<String>,
    /// 带了哪几项设置的值
    pub settings: Vec<String>,
    pub data: AppData,
    /// 已经装着同一个 ID 的：它的名称。要先卸载才能装
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
}

/// 应用是由应用文件装的，还没有启用过。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FromFile {
    /// 文件里写着是哪种
    pub kind: FileKind,
    /// 文件里写的导出时间
    pub exported_at: i64,
    /// 原来填过、没有带来的设置：密钥、文件夹
    pub to_fill: Vec<String>,
    /// 文件里的设置用不了的，和为什么；最多列出一部分
    pub skipped: Vec<ItemProblem>,
    pub skipped_total: usize,
}

/// 装的时候一起带来的。
pub(crate) struct Brought {
    /// 没有带来的密钥、文件夹和用不了的，是默认值
    pub settings: BTreeMap<String, String>,
    data: BTreeMap<String, Value>,
    from_file: FromFile,
}

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

/// 读应用文件。解析之前先看个数和层数，免得很小的文件占满内存；内容由 `ImportApp` 检查。
pub fn read(file: &[u8]) -> Result<Value, String> {
    let text = std::str::from_utf8(file).map_err(|_| "这不是应用文件")?;
    check_file(text).map_err(|e| format!("应用文件太大：{e}"))?;
    serde_json::from_str(text).map_err(|e| format!("这不是应用文件，或文件不完整：{e}"))
}

/// 导出时也要合格，不然装不回来。
fn check_file(text: &str) -> Result<(), String> {
    if text.len() > MAX_FILE {
        return Err(format!("超过 {} MB", MAX_FILE >> 20));
    }
    check_text_up_to(text, MAX_DEPTH + 8, MAX_VALUES)
}

fn check_items(n: usize) -> Result<(), String> {
    match n > MAX_ITEMS {
        true => Err(format!("数据超过 {MAX_ITEMS} 条")),
        false => Ok(()),
    }
}

impl AppFile {
    pub fn parse(v: Value) -> Result<Self, String> {
        match v.get("wishledger_app").map(Value::as_u64) {
            Some(Some(n)) if n == u64::from(FORMAT) => {}
            Some(Some(n)) => {
                return Err(format!(
                    "这个应用文件的格式是 {n}，这个版本的 wishledger 只认 {FORMAT}"
                ));
            }
            _ => return Err("这不是 wishledger 导出的应用文件".into()),
        }
        let f: Self =
            serde_json::from_value(v).map_err(|e| format!("应用文件的内容不合格：{e}"))?;
        if f.kind == FileKind::Share && !f.data.is_empty() {
            return Err("应用文件的内容不合格：分享的文件里不该有保存的数据".into());
        }
        Ok(f)
    }

    /// 文件里写的导出时间，不晚于 `now`。
    fn time(&self, now: i64) -> Result<i64, String> {
        DateTime::parse_from_rfc3339(&self.exported_at)
            .map(|t| t.timestamp_millis().clamp(0, now))
            .map_err(|_| "应用文件里的导出时间不合格".into())
    }

    pub fn package(&self) -> Package {
        let source = |(k, v): (&String, &Vec<String>)| (k.clone(), v.join("\n"));
        Package {
            manifest: self.manifest.clone(),
            sources: self.code.iter().map(source).collect(),
            examples: self.examples.clone(),
            contracts: self.contracts.clone(),
        }
    }

    /// 起的文件名。桌面版、安卓版按这个扩展名认，改了要一起改。
    pub fn name(&self) -> String {
        let day = self.exported_at.get(..10).unwrap_or_default();
        format!("{}-{day}.wishledger", self.manifest.id)
    }

    /// 写进文件的样子：前面缩进好，数据一条一行。网页里的写法在 `saved.js`。
    pub fn to_text(&self) -> String {
        let mut head = to_value(self);
        head.as_object_mut().map(|o| o.shift_remove("data"));
        let mut out = serde_json::to_string_pretty(&head).expect("可序列化的数据");
        out.truncate(out.len() - "\n}".len());
        out += ",\n  \"data\": {";
        for (i, (k, v)) in self.data.iter().enumerate() {
            let comma = if i > 0 { "," } else { "" };
            let _ = write!(out, "{comma}\n    {}: {v}", json!(k));
        }
        out += if self.data.is_empty() { "}" } else { "\n  }" };
        out += "\n}\n";
        json_text(&out)
    }
}

/// 全部的键和值。`table`：`app_data` 或 `brought_data`。
fn values(tx: &Transaction, table: &str, app: &str) -> DbResult<BTreeMap<String, Value>> {
    tx.prepare(&format!("SELECT key, value FROM {table} WHERE app = ?1"))?
        .query_map([app], |r| {
            let text: String = r.get(1)?;
            Ok((r.get(0)?, crate::core::json_column(&text)?))
        })?
        .collect()
}

/// 用户同意启用了：带来的数据成为应用保存的。返回放回了多少，没有带来就是空。
pub(crate) fn put_back(tx: &Transaction, app: &str, now: i64) -> DbResult<Option<AppData>> {
    let data = data_of(tx, app)?;
    if data.exported_at.is_none() {
        return Ok(None);
    }
    tx.execute(
        "INSERT OR REPLACE INTO app_data(app, key, value, time)
         SELECT app, key, value, ?2 FROM brought_data WHERE app = ?1",
        params![app, now],
    )?;
    tx.execute("DELETE FROM brought_data WHERE app = ?1", [app])?;
    Ok(Some(data))
}

impl Brought {
    /// 和应用的记录一起写，在同一个事务里：不会留下没有应用的数据，让以后的同名应用捡到。
    pub(crate) fn save(&self, tx: &Transaction, app: &str) -> DbResult<()> {
        let mut insert =
            tx.prepare("INSERT INTO brought_data(app, key, value, time) VALUES(?1, ?2, ?3, ?4)")?;
        for (k, v) in &self.data {
            let at = self.from_file.exported_at;
            insert.execute(params![app, k, v.to_string(), at])?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO from_files(app, body) VALUES(?1, ?2)",
            params![app, to_value(&self.from_file).to_string()],
        )?;
        Ok(())
    }
}

/// 不随应用文件走的设置：能用哪个密钥，碰哪个文件夹、哪个邮箱，连哪台设备，要在这台机器上重新选。
fn stays(m: &Manifest, key: &str) -> bool {
    let kind = m.settings.get(key).map(|s| s.kind);
    matches!(
        kind,
        Some(SettingKind::Secret | SettingKind::Folder | SettingKind::Mailbox | SettingKind::Port)
    )
}

/// 清单里申请的权限，一项一行。范围照清单写，设置决定的只说是哪个设置；`fresh`：装上时设置都是默认的，把默认值也写出来。
pub(crate) fn asked_for(
    p: &Package,
    fresh: bool,
    contract: impl Fn(&str, &ContractFile) -> String,
) -> Vec<String> {
    let m = &p.manifest;
    let item = |i: &ScopeItem| match i {
        ScopeItem::Literal(s) => s.clone(),
        ScopeItem::Setting { setting } => {
            let spec = m.settings.get(setting);
            let title = spec.map_or(setting, |s| &s.title);
            match spec.and_then(|s| s.default.as_ref()) {
                Some(value) if fresh => format!("{value}（设置“{title}”，可以改）"),
                _ => format!("设置“{title}”决定的"),
            }
        }
        ScopeItem::Picked { .. } => WHAT.into(),
    };
    let lines = |(k, spec): (&String, &PermissionSpec)| -> Vec<String> {
        let what = match p.contracts.get(k) {
            Some(c) => contract(k, c),
            None => about(k).into(),
        };
        match spec {
            PermissionSpec::Switch(false) => vec![],
            PermissionSpec::Switch(true) => vec![format!("{k}（{what}）")],
            PermissionSpec::Scope(items) => {
                // 当场选的能读什么不一样，另写一行
                let (picked, items): (Vec<_>, Vec<_>) =
                    (items.iter()).partition(|i| matches!(i, ScopeItem::Picked { .. }));
                let items: Vec<_> = items.into_iter().map(item).collect();
                let rest = format!("{k}（{what}）：{}", items.join("、"));
                let picked =
                    (picked.first()).map(|i| format!("{k}（{}）：{}", picking::about(k), item(i)));
                (!items.is_empty())
                    .then_some(rest)
                    .into_iter()
                    .chain(picked)
                    .collect()
            }
        }
    };
    // 用模型不写在权限里，写了用途就有
    let uses: Vec<_> = m.llm_uses.values().map(|u| &*u.title).collect();
    let model = format!("{LLM}（{}）：{}", about(LLM), uses.join("、"));
    (m.permissions.iter().flat_map(lines))
        .chain((!uses.is_empty()).then_some(model))
        .collect()
}

/// 文件里的设置，用得了的和用不了的。
fn sort_settings(
    m: &Manifest,
    kind: FileKind,
    from: BTreeMap<String, String>,
) -> (BTreeMap<String, String>, Vec<ItemProblem>) {
    let (mut out, mut skipped) = (BTreeMap::new(), vec![]);
    // 备份：导出的人把有默认值的设置清空了，也照样是空的。分享：没有带的就是没有选，用默认值
    let given = |k: &String| kind == FileKind::Share || from.contains_key(k) || stays(m, k);
    let mut fallback = m.default_settings();
    fallback.retain(|k, _| given(k));
    for (k, v) in &from {
        let problem = match m.settings.get(k) {
            None => Some("清单里没有这个设置".to_string()),
            Some(_) if stays(m, k) => Some("密钥和文件夹要自己重新填".into()),
            Some(spec) => check_setting(k, spec, v).err(),
        };
        match problem {
            None if v.is_empty() => {
                fallback.remove(k);
            }
            None => {
                out.insert(k.clone(), v.clone());
            }
            Some(reason) => skipped.push(ItemProblem {
                summary: k.chars().take(100).collect(),
                reason,
            }),
        }
    }
    fallback.extend(out);
    (fallback, skipped)
}

impl Core {
    /// 做一个备份。什么也不改。
    pub fn export_app(&self, app: &str) -> CommandResult<AppFile> {
        let (p, settings) = self.to_export(app)?;
        let data = (self.store).tx(|tx| values(tx, data_of(tx, app)?.table(), app))?;
        let (left_out, settings): (BTreeMap<_, _>, BTreeMap<_, _>) =
            (settings.into_iter()).partition(|(k, _)| stays(&p.manifest, k));
        let left_out = left_out.into_keys().collect();
        self.pack(FileKind::Backup, p, settings, left_out, data)
    }

    /// 做一个发给别人的文件：没有保存的数据，设置只有 `chosen` 里的。什么也不改。
    pub fn share_app(&self, app: &str, chosen: &[String]) -> CommandResult<AppFile> {
        let (p, mut settings) = self.to_export(app)?;
        let mut out = BTreeMap::new();
        for k in chosen {
            if !p.manifest.settings.contains_key(k) {
                return Err(invalid(format!("没有设置 {k}")));
            }
            if stays(&p.manifest, k) {
                return Err(invalid(format!("设置 {k} 是密钥或文件夹，不能分享")));
            }
            // 选了但没有填：让收到的人也是空的，不用默认值
            out.insert(k.clone(), settings.remove(k).unwrap_or_default());
        }
        self.pack(FileKind::Share, p, out, vec![], BTreeMap::new())
    }

    /// 要导出的版本和它的设置：正在用的，没有就用待启用的。
    fn to_export(&self, app: &str) -> CommandResult<(Package, BTreeMap<String, String>)> {
        let a = self.known(app)?;
        let config: Config = match (&a.active, &a.pending) {
            (Some(c), _) => c.clone(),
            (None, Some(p)) => p.config.clone(),
            _ => {
                let m = "没有可以导出的版本";
                return Err(CommandError::new(CommandErrorCode::NotReady, m));
            }
        };
        let (p, _) = (self.package(app, config.version)?)
            .ok_or_else(|| CommandError::new(CommandErrorCode::NotFound, "没有这个版本"))?;
        Ok((p, config.settings))
    }

    fn pack(
        &self,
        kind: FileKind,
        p: Package,
        settings: BTreeMap<String, String>,
        left_out: Vec<String>,
        data: BTreeMap<String, Value>,
    ) -> CommandResult<AppFile> {
        let now = DateTime::from_timestamp_millis(self.now()).unwrap_or_default();
        let secs = chrono::SecondsFormat::Secs;
        // 时区说得出人在哪里，不发给别人
        let (about, exported_at) = match kind {
            FileKind::Backup => {
                let local = now.with_timezone(&chrono::Local);
                (ABOUT, local.to_rfc3339_opts(secs, false))
            }
            FileKind::Share => (ABOUT_SHARED, now.to_rfc3339_opts(secs, true)),
        };
        let lines = |s: &String| s.split('\n').map(String::from).collect();
        let f = AppFile {
            wishledger_app: FORMAT,
            kind,
            about: about.iter().map(|s| s.to_string()).collect(),
            exported_at,
            code: p
                .sources
                .iter()
                .map(|(k, s)| (k.clone(), lines(s)))
                .collect(),
            manifest: p.manifest,
            examples: p.examples,
            contracts: p.contracts,
            settings,
            left_out,
            data,
        };
        check_items(f.data.len())
            .and_then(|()| check_file(&f.to_text()))
            .map_err(|e| invalid(format!("没有导出，因为装不回来：{e}")))?;
        Ok(f)
    }

    /// 看应用文件里有什么：什么也不改，不运行里面的代码。
    pub fn inspect_app_file(&self, file: Value) -> CommandResult<FileInfo> {
        let f = AppFile::parse(file).map_err(invalid)?;
        let exported_at = f.time(self.now()).map_err(invalid)?;
        check_items(f.data.len()).map_err(invalid)?;
        let p = f.package();
        (p.validate()).map_err(|e| invalid(format!("应用文件里的应用不合格：{e}")))?;
        let m = &p.manifest;
        let installed = match self.app(&m.id)? {
            None => None,
            Some(a) => Some(self.app_info(a)?.name),
        };
        let mut triggers = trigger_texts(m, None);
        triggers.extend(ui_texts(m));
        let titled = |k: &String| match m.settings.get(k) {
            Some(s) => format!("{k}（{}）", s.title),
            None => k.clone(),
        };
        let (icon, color) = m.look();
        Ok(FileInfo {
            app: m.id.clone(),
            version: m.version,
            name: m.name.clone(),
            description: m.description.clone(),
            icon,
            color,
            kind: f.kind,
            exported_at,
            permissions: asked_for(&p, false, |_, c| format!("它自己说是：{}", c.title)),
            triggers,
            settings: f.settings.keys().take(MAX_LISTED).map(titled).collect(),
            data: AppData {
                items: f.data.len() as u64,
                bytes: (f.data.iter())
                    .map(|(k, v)| (k.len() + v.to_string().len()) as u64)
                    .sum(),
                exported_at: None,
            },
            installed,
        })
    }

    /// 装一个应用文件，成为待启用版本；不确认任何东西。
    pub(crate) fn import_app(&self, file: Value) -> CommandResult<ImportResult> {
        let f = AppFile::parse(file).map_err(invalid)?;
        let app = f.manifest.id.clone();
        self.check_not_installed(&app)?;
        let exported_at = f.time(self.now()).map_err(invalid)?;
        check_items(f.data.len())
            .and_then(|()| check_data(&f.data))
            .map_err(|e| invalid(format!("应用文件里的数据不合格：{e}")))?;
        let p = f.package();
        let checked = self.check(&p, &|| self.closing_reason())?;
        // 清单检查过了，才按它看设置
        let m = &p.manifest;
        let to_fill = (m.settings.iter())
            .filter(|(k, _)| stays(m, k) && f.left_out.contains(k))
            .map(|(k, s)| format!("{k}（{}）", s.title))
            .collect();
        let (settings, mut skipped) = sort_settings(m, f.kind, f.settings);
        m.effective_permissions(&settings, true)
            .map_err(|e| invalid(format!("应用文件里的设置和它的权限对不上：{e}")))?;
        let skipped_total = skipped.len();
        skipped.truncate(MAX_SKIPPED);
        let brought = Brought {
            settings,
            data: f.data,
            from_file: FromFile {
                kind: f.kind,
                exported_at,
                to_fill,
                skipped,
                skipped_total,
            },
        };
        let installed = self.install_with(p, checked, Some(&brought))?;
        Ok(ImportResult {
            installed,
            from_file: brought.from_file,
            data: self.app_data(&app)?,
        })
    }

    /// 由应用文件装的，还没启用过。
    pub(crate) fn came_from_file(&self, app: &str) -> DbResult<Option<FromFile>> {
        self.store.tx(|tx| {
            tx.query_row("SELECT body FROM from_files WHERE app = ?1", [app], |r| {
                crate::core::json_column(&r.get::<_, String>(0)?)
            })
            .optional()
        })
    }

    /// 装应用文件时不和装着的合并。
    pub(crate) fn check_not_installed(&self, app: &str) -> CommandResult<()> {
        match self.app(app)? {
            None => Ok(()),
            Some(_) => Err(invalid(format!(
                "应用 {app} 已经装着。要换成文件里的，先导出备份留着，再卸载它"
            ))),
        }
    }

    /// 启用之前给预演和界面看的：带来的数据，像已经放回了一样。
    pub(crate) fn brought_overlay(&self, app: &str) -> DbResult<Overlay> {
        let all = self.store.tx(|tx| values(tx, "brought_data", app))?;
        let all = all.into_iter().map(|(k, v)| ((app.to_string(), k), v));
        Ok(Overlay(std::sync::Mutex::new(all.collect())))
    }

    /// 标识带来的数据：看过之后删了几条，就要重新看。没有带来就是空。
    pub(crate) fn brought_mark(&self, app: &str) -> DbResult<Value> {
        self.store.tx(|tx| {
            let d = data_of(tx, app)?;
            let Some(at) = d.exported_at else {
                return Ok(Value::Null);
            };
            let cleared: i64 = tx.query_row(
                "SELECT COALESCE(MAX(cleared), 0) FROM removed WHERE app = ?1",
                [app],
                |r| r.get(0),
            )?;
            Ok(json!([at, d.items, d.bytes, cleared]))
        })
    }
}
