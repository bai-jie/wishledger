//! `state/main`：应用自己的数据，按应用隔离。

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{BuiltinActor, Cx, Reconciled, brief};
use crate::{
    capability::{StateGetArgs, StateGetReply, StateSetArgs, parse, to_value},
    types::{ErrorCode, Preview, RequestError, RequestResult},
};

const MAX_VALUE: usize = 1 << 20;
const MAX_APP: i64 = 20 << 20;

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
                "SELECT COALESCE(SUM(LENGTH(value)), 0) FROM app_data WHERE app = ?1 AND key <> ?2",
                [&d.app, &d.key],
                |r| r.get(0),
            )?;
            if used + text.len() as i64 > MAX_APP {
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
        if capability == "state.get" {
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
                let mut p = Preview::ok(summary, format!("state.set {}", a.key), json!({}));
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
        if capability == "state.get" {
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
