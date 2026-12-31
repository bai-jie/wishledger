//! 26 → 27。

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ledger::DbResult;

/// `auto_sends` 多记是由谁请求出来的：以前不分，都算应用自己的，次数只会多算。
/// 规则不改：没有写 `by` 的“允许”从此只管应用自己要提交的，别的应用请求它提交时又会先问。
/// 请求方给的编号，`sends` 的键连同请求方一起算了，旧的跟着换，不然升级后同一件事会再提交一次。
pub(super) fn up(tx: &Transaction) -> DbResult<()> {
    tx.execute_batch(
        "ALTER TABLE auto_sends ADD COLUMN asked_by TEXT NOT NULL DEFAULT '[]';
         -- 键记在计划里：去掉，重新预演就有新的
         DELETE FROM plans WHERE status = 'ready' AND EXISTS(
           SELECT 1 FROM json_each(plans.body, '$.items') i
           WHERE json_array_length(i.value, '$.askers') > 0
             AND substr(json_extract(i.value, '$.preview.check.key'), 1, 5) = 'once:');",
    )?;
    let sends: Vec<(String, String, i64)> = tx
        .prepare("SELECT app, key, request FROM sends WHERE substr(key, 1, 5) = 'once:'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<DbResult<_>>()?;
    for (app, key, request) in sends {
        if let Some(giver) = numbered_by(tx, request)? {
            let new = format!("once:{}", hash(&json!([key[5..], giver])));
            tx.execute(
                "UPDATE sends SET key = ?3 WHERE app = ?1 AND key = ?2",
                params![app, key, new],
            )?;
        }
    }
    Ok(())
}

/// 那次提交的编号是哪个请求方给的。应用自己编的没有；内容删了的、执行计划时提交的查不到，
/// 键就不换，再请求时会先问用户。
fn numbered_by(tx: &Transaction, request: i64) -> DbResult<Option<String>> {
    let read = |body: String| serde_json::from_str::<Value>(&body).unwrap_or_default();
    let sent = tx
        .query_row(
            "SELECT body, run_id FROM records WHERE id = ?1 AND type = 'request'",
            [request],
            |r| Ok((read(r.get(0)?), r.get(1)?)),
        )
        .optional()?;
    let Some((sent, mut run)): Option<(Value, Option<i64>)> = sent else {
        return Ok(None);
    };
    let Some(once) = sent["args"]["once"].as_str() else {
        return Ok(None);
    };
    let mut giver = None;
    // 一层层往外：应谁的请求运行的，那次请求又是在哪次运行里
    while let Some(id) = run {
        let asked = tx
            .query_row(
                "SELECT s.body, r.run_id FROM records s LEFT JOIN records r ON r.id = s.parent_id
                 WHERE s.id = ?1 AND s.type = 'run_start'",
                [id],
                |r| Ok((read(r.get(0)?), r.get(1)?)),
            )
            .optional()?;
        let Some((body, outer)): Option<(Value, Option<i64>)> = asked else {
            break;
        };
        let m = &body["message"];
        if body["kind"] != "request" || !holds(&m["args"], once) {
            break;
        }
        giver = m["from"].as_str().map(str::to_string);
        run = outer.filter(|o| *o < id);
    }
    Ok(giver)
}

fn holds(v: &Value, once: &str) -> bool {
    match v {
        Value::String(s) => s == once,
        Value::Number(n) => n.to_string() == once,
        Value::Array(all) => all.iter().any(|v| holds(v, once)),
        Value::Object(all) => all.values().any(|v| holds(v, once)),
        Value::Null | Value::Bool(_) => false,
    }
}

fn hash(v: &Value) -> String {
    (Sha256::digest(v.to_string().as_bytes()).iter().take(16))
        .map(|b| format!("{b:02x}"))
        .collect()
}
