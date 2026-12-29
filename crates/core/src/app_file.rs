//! 应用文件：把应用的代码、设置和它保存的数据导出成一份看得懂的 JSON，以后再装回来。
//!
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
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult, InstallResult, ItemProblem},
    contract_file::ContractFile,
    core::Core,
    ledger::DbResult,
    manifest::{Config, Example, Manifest, Package, SettingKind, check_setting},
    text::json_text,
    uninstall::{AppData, data_of},
};

/// 应用文件的格式。改了就加 1，只认这一版。
const FORMAT: u32 = 2;
/// 应用文件最多多少字节：应用包和数据的上限加起来再宽一点。
pub const MAX_FILE: usize = 30 << 20;
/// 最多几个值（代码每行算一个）、几条数据：字节数不大，也可以很占内存。
const MAX_VALUES: usize = 1_000_000;
const MAX_ITEMS: usize = 100_000;
/// 用不了的设置最多列出几项。
const MAX_SKIPPED: usize = 20;

const ABOUT: &[&str] = &[
    "这是 wishledger 导出的一个应用。以后可以用它把应用装回来，也可以装到别的电脑上。",
    "里面有：清单（manifest）、代码（code）、例子（examples）、能力的约定（contracts，用到时才有）、设置（settings）、它保存的数据（data）。",
    "里面没有：密钥、选过的文件夹（left_out 列出了要重新填的设置）、同意过的权限、规则、选的模型、时间线。",
    "设置和数据里可能有隐私，交给别人之前先看一遍。",
];

/// 应用文件的内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppFile {
    /// 格式版本，也说明这是应用文件
    pub wishledger_app: u32,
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
    /// 填过但没有带上的设置：密钥、文件夹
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

/// 应用是由应用文件装的，还没有启用过。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FromFile {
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
        serde_json::from_value(v).map_err(|e| format!("应用文件的内容不合格：{e}"))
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

/// 不随应用文件走的设置：能用哪个密钥、碰哪个文件夹，要在这台机器上重新选。
fn stays(m: &Manifest, key: &str) -> bool {
    let kind = m.settings.get(key).map(|s| s.kind);
    matches!(kind, Some(SettingKind::Secret | SettingKind::Folder))
}

/// 文件里的设置，用得了的和用不了的。
fn sort_settings(
    m: &Manifest,
    from: BTreeMap<String, String>,
) -> (BTreeMap<String, String>, Vec<ItemProblem>) {
    let (mut out, mut skipped) = (BTreeMap::new(), vec![]);
    // 导出的人把有默认值的设置清空了，也照样是空的
    let given = |k: &String| from.contains_key(k) || stays(m, k);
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
    /// 什么也不改。
    pub fn export_app(&self, app: &str) -> CommandResult<AppFile> {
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
        let data = (self.store).tx(|tx| values(tx, data_of(tx, app)?.table(), app))?;
        let (left_out, settings): (BTreeMap<_, _>, BTreeMap<_, _>) =
            (config.settings.into_iter()).partition(|(k, _)| stays(&p.manifest, k));
        let lines = |s: &String| s.split('\n').map(String::from).collect();
        let f = AppFile {
            wishledger_app: FORMAT,
            about: ABOUT.iter().map(|s| s.to_string()).collect(),
            exported_at: DateTime::from_timestamp_millis(self.now())
                .unwrap_or_default()
                .with_timezone(&chrono::Local)
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            code: p
                .sources
                .iter()
                .map(|(k, s)| (k.clone(), lines(s)))
                .collect(),
            manifest: p.manifest,
            examples: p.examples,
            contracts: p.contracts,
            settings,
            left_out: left_out.into_keys().collect(),
            data,
        };
        check_items(f.data.len())
            .and_then(|()| check_file(&f.to_text()))
            .map_err(|e| invalid(format!("没有导出，因为装不回来：{e}")))?;
        Ok(f)
    }

    /// 装一个应用文件，成为待启用版本；不确认任何东西。
    pub(crate) fn import_app(&self, file: Value) -> CommandResult<ImportResult> {
        let f = AppFile::parse(file).map_err(invalid)?;
        let app = f.manifest.id.clone();
        self.check_not_installed(&app)?;
        let exported_at = DateTime::parse_from_rfc3339(&f.exported_at)
            .map_err(|_| invalid("应用文件里的导出时间不合格"))?
            .timestamp_millis()
            .clamp(0, self.now());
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
        let (settings, mut skipped) = sort_settings(m, f.settings);
        m.effective_permissions(&settings, true)
            .map_err(|e| invalid(format!("应用文件里的设置和它的权限对不上：{e}")))?;
        let skipped_total = skipped.len();
        skipped.truncate(MAX_SKIPPED);
        let brought = Brought {
            settings,
            data: f.data,
            from_file: FromFile {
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
                "应用 {app} 已经装着。要换成文件里的，先把现在的导出留着，再卸载它"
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
