//! `state/main`：应用自己的数据，按应用隔离。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{BuiltinActor, Cx, Reconciled, brief};
use crate::{
    bounds::check_value,
    capability::{
        StateGetArgs, StateGetReply, StateItem, StateListArgs, StateListReply, StateSetArgs,
        check_request, parse, to_value,
    },
    core::json_column,
    ledger::{DbResult, Store},
    types::{ErrorCode, Preview, RequestError, RequestResult},
    uninstall::is_cleared,
};

/// 一个值写成 JSON 最多多少字节。
const MAX_VALUE: usize = 1 << 20;
/// 一个应用保存的键和值加起来最多多少字节。
const MAX_APP: usize = 20 << 20;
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
    let store = &cx.core.store;
    store
        .tx(|tx| stored(tx, app, key))
        .map_err(RequestError::failed)
}

fn stored(tx: &Transaction, app: &str, key: &str) -> DbResult<Value> {
    let text: Option<String> = tx
        .query_row(
            "SELECT value FROM app_data WHERE app = ?1 AND key = ?2",
            [app, key],
            |r| r.get(0),
        )
        .optional()?;
    text.map_or(Ok(Value::Null), |t| json_column(&t))
}

/// 键在不在这一次要列的范围里。
fn wanted(a: &StateListArgs, k: &str) -> bool {
    k.starts_with(&a.prefix)
        && a.after.as_ref().is_none_or(|x| match a.descending {
            true => k < x.as_str(),
            false => k > x.as_str(),
        })
}

/// 要找的几个词，都是小写；没有就是全部都要。
fn words(a: &StateListArgs) -> Vec<String> {
    let s = a.contains.as_deref().unwrap_or_default().to_lowercase();
    s.split_whitespace().map(String::from).collect()
}

/// 这几个词，值里的文字和数里是不是都有。
fn says(v: &Value, words: &[String]) -> bool {
    fn within(v: &Value, word: &str) -> bool {
        match v {
            Value::String(s) => s.to_lowercase().contains(word),
            Value::Number(n) => n.to_string().contains(word),
            Value::Array(all) => all.iter().any(|v| within(v, word)),
            Value::Object(all) => all.values().any(|v| within(v, word)),
            _ => false,
        }
    }
    words.iter().all(|w| within(v, w))
}

/// 一页的键和值，以及还有时从哪里接着。
type Page = (Vec<(String, String)>, Option<String>);

/// 从头取到够一次的量。`stored` 已按要列的顺序排好、在范围里；`changed` 里的以它为准，
/// null 是删掉了。多看一条才知道后面还有没有，所以不会漏掉。
fn page<E>(
    a: &StateListArgs,
    stored: impl Iterator<Item = Result<(String, String), E>>,
    changed: &BTreeMap<String, Value>,
) -> Result<Page, E> {
    let limit = a.limit.unwrap_or(DEFAULT_ITEMS).clamp(1, MAX_ITEMS) as usize;
    let words = words(a);
    let mut stored = stored
        .filter(|r| !matches!(r, Ok((k, _)) if changed.contains_key(k)))
        // 读不出来的留着，让后面报错
        .filter(|r| match r {
            Ok((_, text)) if !words.is_empty() => {
                serde_json::from_str(text).is_ok_and(|v| says(&v, &words))
            }
            _ => true,
        })
        .peekable();
    let mut new: Vec<_> = (changed.iter())
        .filter(|(k, v)| !v.is_null() && wanted(a, k) && says(v, &words))
        .collect();
    if !a.descending {
        new.reverse();
    }
    let (mut out, mut bytes) = (vec![], 0);
    loop {
        let from_new = match (stored.peek(), new.last()) {
            (_, None) => false,
            (None, _) => true,
            (Some(Err(_)), _) => false,
            (Some(Ok((s, _))), Some((n, _))) => (*n < s) != a.descending,
        };
        let (key, text) = if from_new {
            let (k, v) = new.pop().expect("刚看过");
            (k.clone(), v.to_string())
        } else {
            match stored.next() {
                Some(r) => r?,
                None => return Ok((out, None)),
            }
        };
        bytes += key.len() + text.len();
        if out.len() == limit || (!out.is_empty() && bytes > MAX_LIST) {
            let next = out.last().map(|(k, _): &(String, String)| k.clone());
            return Ok((out, next));
        }
        out.push((key, text));
    }
}

fn list_reply((rows, next): Page) -> RequestResult<StateListReply> {
    let items = rows
        .into_iter()
        .map(|(key, text)| {
            let value = serde_json::from_str(&text).map_err(RequestError::failed)?;
            Ok(StateItem { key, value })
        })
        .collect::<RequestResult<_>>()?;
    Ok(StateListReply { items, next })
}

/// 按键的顺序列出，预演里改过的以改过的为准。
fn list(cx: &Cx, a: &StateListArgs) -> RequestResult<StateListReply> {
    let mut changed: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(o) = cx.overlay {
        for ((app, k), v) in o.0.lock().unwrap().iter() {
            if app == cx.app_id && wanted(a, k) {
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
    let rows = cx.core.store.tx(|tx| {
        let mut stmt = tx.prepare_cached(&format!(
            "SELECT key, value FROM app_data WHERE app = ?1 AND key >= ?2
             AND key < CAST(?3 AS TEXT) AND (?4 IS NULL OR key {compare} ?4)
             ORDER BY key {order}"
        ))?;
        let stored = stmt.query_map(params![cx.app_id, a.prefix, end, a.after], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        page(a, stored, &changed)
    });
    list_reply(rows.map_err(RequestError::failed)?)
}

/// 内存里的一份数据，给界面的例子用；上限和真的一样。
#[derive(Clone, Default)]
pub struct Memory {
    data: BTreeMap<String, Value>,
    bytes: usize,
}

impl Memory {
    pub fn new(data: BTreeMap<String, Value>) -> Self {
        let bytes = data.iter().map(|(k, v)| size(k, v)).sum();
        Self { data, bytes }
    }

    pub fn get(&self, key: &str) -> Value {
        self.data.get(key).cloned().unwrap_or_default()
    }

    pub fn list(&self, a: &StateListArgs) -> RequestResult<StateListReply> {
        let none = std::iter::empty::<RequestResult<_>>();
        list_reply(page(a, none, &self.data)?)
    }

    pub fn set(&mut self, key: &str, value: Value) -> RequestResult<()> {
        check_size(&value)?;
        let old = self.data.get(key).map_or(0, |v| size(key, v));
        if value.is_null() {
            self.bytes -= old;
            self.data.remove(key);
            return Ok(());
        }
        let bytes = self.bytes - old + size(key, &value);
        if bytes > MAX_APP {
            return Err(full());
        }
        self.bytes = bytes;
        self.data.insert(key.into(), value);
        Ok(())
    }
}

fn size(key: &str, value: &Value) -> usize {
    key.len() + value.to_string().len()
}

fn check_size(value: &Value) -> RequestResult<()> {
    match value.to_string().len() > MAX_VALUE {
        true => Err(RequestError::new(
            ErrorCode::LimitExceeded,
            "一个值不能超过 1 MB",
        )),
        false => Ok(()),
    }
}

fn full() -> RequestError {
    RequestError::new(ErrorCode::LimitExceeded, "应用保存的数据超过 20 MB")
}

/// 应用文件里的数据和应用自己存的一样要合格。
pub(crate) fn check_data(data: &BTreeMap<String, Value>) -> Result<(), String> {
    let mut all = 0;
    for (key, value) in data {
        let wrong = |m: String| format!("数据 {}：{m}", brief(&json!(key)));
        if value.is_null() {
            return Err(wrong("没有值".into()));
        }
        check_value(value).map_err(wrong)?;
        check_request("state.set", &json!({"key": key, "value": value}))
            .and_then(|()| check_size(value))
            .map_err(|e| wrong(e.message))?;
        all += size(key, value);
    }
    match all > MAX_APP {
        true => Err(full().message),
        false => Ok(()),
    }
}

/// 只有当前值等于 `old` 时才改成 `new`。`request`：要改的那个请求的编号。
/// 比较和写入在一个事务里：撤销、执行计划时，这个应用可能正在自己运行。
fn swap(store: &Store, now: i64, request: i64, d: &SetData) -> RequestResult<()> {
    let changed = |m: String| Ok(Err(RequestError::new(ErrorCode::Changed, m)));
    let done = store.tx(|tx| {
        if stored(tx, &d.app, &d.key)? != d.old {
            return changed(format!("数据 {} 之后又被改过", d.key));
        }
        // 数据在这之后清除过：不能再写回来
        if is_cleared(tx, &d.app, request)? {
            return changed("它保存的数据刚刚清除了".into());
        }
        if d.new.is_null() {
            tx.execute(
                "DELETE FROM app_data WHERE app = ?1 AND key = ?2",
                [&d.app, &d.key],
            )?;
            return Ok(Ok(()));
        }
        let text = d.new.to_string();
        let used: i64 = tx.query_row(
            "SELECT COALESCE(SUM(octet_length(key) + octet_length(value)), 0)
             FROM app_data WHERE app = ?1 AND key <> ?2",
            [&d.app, &d.key],
            |r| r.get(0),
        )?;
        if used as usize + d.key.len() + text.len() > MAX_APP {
            return Ok(Err(full()));
        }
        tx.execute(
            "INSERT OR REPLACE INTO app_data(app, key, value, time) VALUES(?1, ?2, ?3, ?4)",
            params![d.app, d.key, text, now],
        )?;
        Ok(Ok(()))
    });
    done.map_err(RequestError::failed)?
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
        if let Err(e) = check_size(&a.value) {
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

    fn planned(&self, cx: &Cx, capability: &str, args: &Value, _preview: &Preview) -> usize {
        if capability == "state.set"
            && let Some(o) = cx.overlay
        {
            let key = args["key"].as_str().unwrap_or_default().to_string();
            (o.0.lock().unwrap()).insert((cx.app_id.into(), key), args["value"].clone());
        }
        0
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
        swap(
            &cx.core.store,
            cx.core.now(),
            cx.request_id,
            &set_data(&approved.data)?,
        )?;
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
        swap(
            &cx.core.store,
            cx.core.now(),
            cx.request_id,
            &set_data(&undo.data)?,
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;

    type Data = BTreeMap<String, Value>;

    fn all(a: &StateListArgs, f: impl Fn(&StateListArgs) -> StateListReply) -> Vec<StateItem> {
        let (mut a, mut out) = (parse::<StateListArgs>(&to_value(a)).unwrap(), vec![]);
        for _ in 0..100 {
            let r = f(&a);
            out.extend(r.items);
            match r.next {
                Some(n) => a.after = Some(n),
                None => return out,
            }
        }
        panic!("列不完");
    }

    /// 几个同时从同一个旧值改起：只有一个改成，别的都知道又变了。
    #[test]
    fn only_one_swap_from_the_same_value_wins() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("ledger.db"), &|_| {}).unwrap();
        let mut old = Value::Null;
        for round in 0..20 {
            let start = std::sync::Barrier::new(8);
            let done: Vec<_> = std::thread::scope(|t| {
                let one = |i: i32| {
                    let d = SetData {
                        app: "a".into(),
                        key: "k".into(),
                        old: old.clone(),
                        new: json!([round, i]),
                    };
                    let (store, start) = (&store, &start);
                    t.spawn(move || {
                        start.wait();
                        (swap(store, 0, 1, &d), d.new)
                    })
                };
                let all: Vec<_> = (0..8).map(one).collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            let (won, lost): (Vec<_>, Vec<_>) = done.into_iter().partition(|(r, _)| r.is_ok());
            assert_eq!(won.len(), 1);
            assert!((lost.iter()).all(|(r, _)| r.as_ref().unwrap_err().code == ErrorCode::Changed));
            old = won[0].1.clone();
        }
    }

    /// 改动先记在旁边和直接写进去，一页页列出来都一样，一条不漏。
    #[test]
    fn paging_never_loses_an_item() {
        let big = |n: usize| Value::from("大".repeat(n / 3));
        let stored: Data = [
            ("a/1", json!(1)),
            ("a/2", big(MAX_VALUE - 2)),
            ("a/3", json!(3)),
            ("a/4", big(600_000)),
            ("a/5", big(600_000)),
            ("a/6", json!(6)),
            ("b", json!(7)),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into();
        assert!(size("a/2", &stored["a/2"]) > MAX_LIST, "一条就超过一次的量");
        let changed: Data = [
            ("a/0", big(MAX_VALUE - 2)),
            ("a/1", Value::Null),
            ("a/3", json!("改")),
            ("a/35", json!("新")),
            ("a/6", Value::Null),
            ("a/7", big(MAX_VALUE - 2)),
            ("c", json!(8)),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into();
        let mut after = Memory::new(stored.clone());
        for (k, v) in &changed {
            after.set(k, v.clone()).unwrap();
        }
        for prefix in ["", "a/"] {
            for descending in [false, true] {
                for limit in [1, 2, 3, 200] {
                    let a: StateListArgs =
                        parse(&json!({"prefix": prefix, "descending": descending, "limit": limit}))
                            .unwrap();
                    let beside = all(&a, |a| {
                        let mut rows: Vec<_> = (stored.iter())
                            .filter(|(k, _)| wanted(a, k))
                            .map(|(k, v)| RequestResult::Ok((k.clone(), v.to_string())))
                            .collect();
                        if a.descending {
                            rows.reverse();
                        }
                        list_reply(page(a, rows.into_iter(), &changed).unwrap()).unwrap()
                    });
                    let written = all(&a, |a| after.list(a).unwrap());
                    let mut want: Vec<_> = (after.data.iter())
                        .filter(|(k, _)| k.starts_with(prefix))
                        .collect();
                    if descending {
                        want.reverse();
                    }
                    for got in [beside, written] {
                        let got: Vec<_> = got.iter().map(|i| (&i.key, &i.value)).collect();
                        assert!(got == want, "{prefix} {descending} {limit}");
                    }
                }
            }
        }
    }
}
