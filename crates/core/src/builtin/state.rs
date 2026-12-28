//! `state/main`：应用自己的数据，按应用隔离。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{BuiltinActor, Cx, Reconciled, brief};
use crate::{
    capability::{
        StateGetArgs, StateGetReply, StateItem, StateListArgs, StateListReply, StateSetArgs, parse,
        to_value,
    },
    types::{ErrorCode, Preview, RequestError, RequestResult},
};

/// 一个值写成 JSON 最多多少字节。
pub const MAX_VALUE: usize = 1 << 20;
const MAX_APP: i64 = 20 << 20;
/// `state.list` 一次最多列多少条、多少字节；不写时列多少条。
const MAX_ITEMS: u32 = 1000;
const MAX_LIST: usize = 1 << 20;
const DEFAULT_ITEMS: u32 = 200;

pub struct StateActor;

/// 不存在和 null 同义。
#[derive(Serialize, Deserialize)]
struct SetData {
    app: String,
    key: String,
    old: Value,
    new: Value,
}

fn read(cx: &Cx, app: &str, key: &str) -> RequestResult {
    if let Some(o) = cx.overlay
        && let Some(v) = o.0.lock().unwrap().get(&(app.to_string(), key.to_string()))
    {
        return Ok(v.clone());
    }
    let text: Option<String> = cx
        .core
        .store
        .tx(|tx| {
            tx.query_row(
                "SELECT value FROM app_data WHERE app = ?1 AND key = ?2",
                [app, key],
                |r| r.get(0),
            )
            .optional()
        })
        .map_err(RequestError::failed)?;
    text.map_or(Ok(Value::Null), |t| {
        serde_json::from_str(&t).map_err(RequestError::failed)
    })
}

/// 按键的顺序列出，预演里改过的以改过的为准。
fn list(cx: &Cx, a: &StateListArgs) -> RequestResult<StateListReply> {
    let limit = a.limit.unwrap_or(DEFAULT_ITEMS).clamp(1, MAX_ITEMS) as usize;
    let wanted = |k: &str| {
        k.starts_with(&a.prefix)
            && a.after.as_ref().is_none_or(|x| match a.descending {
                true => k < x.as_str(),
                false => k > x.as_str(),
            })
    };
    let mut changed: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(o) = cx.overlay {
        for ((app, k), v) in o.0.lock().unwrap().iter() {
            if app == cx.app_id && wanted(k) {
                changed.insert(k.clone(), v.clone());
            }
        }
    }
    // 键按字节排序。0xFF 比任何字符都大，正好是这个开头的键的末尾
    let mut end = a.prefix.clone().into_bytes();
    end.push(0xFF);
    let (compare, order) = match a.descending {
        true => ("<", "DESC"),
        false => (">", "ASC"),
    };
    let take = limit + 1 + changed.len();
    let (mut rows, complete): (Vec<(String, Option<String>)>, bool) = cx
        .core
        .store
        .tx(|tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT key, value FROM app_data WHERE app = ?1 AND key >= ?2
                 AND key < CAST(?3 AS TEXT) AND (?4 IS NULL OR key {compare} ?4)
                 ORDER BY key {order} LIMIT ?5"
            ))?;
            let mut rows = stmt.query(params![cx.app_id, a.prefix, end, a.after, take as i64])?;
            let (mut out, mut bytes) = (vec![], 0);
            while let Some(r) = rows.next()? {
                let (k, v): (String, String) = (r.get(0)?, r.get(1)?);
                if !changed.contains_key(&k) {
                    bytes += k.len() + v.len();
                }
                out.push((k, Some(v)));
                // 已经够装满一次的，不再往下读
                if bytes > MAX_LIST {
                    return Ok((out, false));
                }
            }
            let complete = out.len() < take;
            Ok((out, complete))
        })
        .map_err(RequestError::failed)?;
    // 没有读完时，更后面的改动不能提前列出来
    let last = rows.last().map(|r| r.0.clone());
    rows.retain(|(k, _)| !changed.contains_key(k));
    for (k, v) in &changed {
        let reached = last.as_ref().is_some_and(|l| match a.descending {
            true => k >= l,
            false => k <= l,
        });
        if !v.is_null() && (complete || reached) {
            rows.push((k.clone(), None));
        }
    }
    rows.sort_by(|x, y| match a.descending {
        true => y.0.cmp(&x.0),
        false => x.0.cmp(&y.0),
    });
    let (mut items, mut bytes, mut next) = (vec![], 0, None);
    for (key, text) in rows {
        let text = text.unwrap_or_else(|| changed[&key].to_string());
        bytes += key.len() + text.len();
        if items.len() == limit || (!items.is_empty() && bytes > MAX_LIST) {
            next = items.last().map(|i: &StateItem| i.key.clone());
            break;
        }
        let value = serde_json::from_str(&text).map_err(RequestError::failed)?;
        items.push(StateItem { key, value });
    }
    Ok(StateListReply { items, next })
}

/// 在内存里的数据上做同样的事，给界面的例子用。
pub fn list_in(data: &BTreeMap<String, Value>, a: &StateListArgs) -> StateListReply {
    let limit = a.limit.unwrap_or(DEFAULT_ITEMS).clamp(1, MAX_ITEMS) as usize;
    let mut found: Vec<_> = data
        .iter()
        .filter(|(k, _)| k.starts_with(&a.prefix))
        .collect();
    if a.descending {
        found.reverse();
    }
    let (mut items, mut bytes, mut next) = (vec![], 0, None);
    for (k, v) in found {
        if a.after.as_ref().is_some_and(|x| match a.descending {
            true => k >= x,
            false => k <= x,
        }) {
            continue;
        }
        bytes += k.len() + v.to_string().len();
        if items.len() == limit || (!items.is_empty() && bytes > MAX_LIST) {
            next = items.last().map(|i: &StateItem| i.key.clone());
            break;
        }
        items.push(StateItem {
            key: k.clone(),
            value: v.clone(),
        });
    }
    StateListReply { items, next }
}

/// 只有当前值等于 `old` 时才改成 `new`。
fn swap(cx: &Cx, d: &SetData) -> RequestResult<()> {
    if read(cx, &d.app, &d.key)? != d.old {
        return Err(RequestError::new(
            ErrorCode::Changed,
            format!("数据 {} 之后又被改过", d.key),
        ));
    }
    let full = cx
        .core
        .store
        .tx(|tx| {
            if d.new.is_null() {
                tx.execute(
                    "DELETE FROM app_data WHERE app = ?1 AND key = ?2",
                    [&d.app, &d.key],
                )?;
                return Ok(false);
            }
            let text = d.new.to_string();
            let used: i64 = tx.query_row(
                "SELECT COALESCE(SUM(octet_length(key) + octet_length(value)), 0)
                 FROM app_data WHERE app = ?1 AND key <> ?2",
                [&d.app, &d.key],
                |r| r.get(0),
            )?;
            if used + (d.key.len() + text.len()) as i64 > MAX_APP {
                return Ok(true);
            }
            tx.execute(
                "INSERT OR REPLACE INTO app_data(app, key, value) VALUES(?1, ?2, ?3)",
                params![d.app, d.key, text],
            )?;
            Ok(false)
        })
        .map_err(RequestError::failed)?;
    if full {
        return Err(RequestError::new(
            ErrorCode::LimitExceeded,
            "应用保存的数据超过 20 MB",
        ));
    }
    Ok(())
}

fn set_data(v: &Value) -> RequestResult<SetData> {
    serde_json::from_value(v.clone()).map_err(RequestError::failed)
}

impl BuiltinActor for StateActor {
    fn id(&self) -> &'static str {
        "state/main"
    }

    fn preview(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        if capability != "state.set" {
            return Preview::ok("读取本应用的数据", "", Value::Null);
        }
        let a = match parse::<StateSetArgs>(args) {
            Ok(a) => a,
            Err(e) => return Preview::failed("保存数据", e),
        };
        let summary = match &a.value {
            Value::Null => format!("删除数据 {}", a.key),
            v => format!("保存数据 {}：{}", a.key, brief(v)),
        };
        if a.value.to_string().len() > MAX_VALUE {
            let e = RequestError::new(ErrorCode::LimitExceeded, "一个值不能超过 1 MB");
            return Preview::failed(summary, e);
        }
        match read(cx, cx.app_id, &a.key) {
            Ok(old) => {
                // 一条数据一个键：不能把每个新的键都当成第一次出现的行为
                let mut p = Preview::ok(summary, "state.set", json!({}));
                p.data = to_value(&SetData {
                    app: cx.app_id.into(),
                    key: a.key,
                    old,
                    new: a.value,
                });
                p.check = p.data.clone();
                p
            }
            Err(e) => Preview::failed(summary, e),
        }
    }

    fn execute(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        approved: &Preview,
    ) -> RequestResult {
        if capability == "state.get" {
            let a: StateGetArgs = parse(args)?;
            let value = read(cx, cx.app_id, &a.key)?;
            return Ok(to_value(&StateGetReply { value }));
        }
        if capability == "state.list" {
            return Ok(to_value(&list(cx, &parse(args)?)?));
        }
        swap(cx, &set_data(&approved.data)?)?;
        Ok(json!({}))
    }

    fn preview_undo(&self, _cx: &Cx, _capability: &str, done: &Value) -> RequestResult<Preview> {
        let d = set_data(done)?;
        let mut p = Preview::ok(format!("恢复数据 {}", d.key), "", json!({}));
        p.data = to_value(&SetData {
            app: d.app,
            key: d.key,
            old: d.new,
            new: d.old,
        });
        Ok(p)
    }

    fn execute_undo(&self, cx: &Cx, _capability: &str, undo: &Preview) -> RequestResult {
        swap(cx, &set_data(&undo.data)?)?;
        Ok(json!({}))
    }

    fn reconcile(&self, cx: &Cx, capability: &str, data: &Value) -> Reconciled {
        if capability != "state.set" {
            return Reconciled::NotExecuted;
        }
        let Ok(d) = set_data(data) else {
            return Reconciled::Unknown;
        };
        match read(cx, &d.app, &d.key) {
            Ok(v) if v == d.new => Reconciled::Succeeded(json!({})),
            Ok(v) if v == d.old => Reconciled::NotExecuted,
            _ => Reconciled::Unknown,
        }
    }
}
