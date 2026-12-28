//! 界面描述的格式，和收到后的检查。种类固定，没有链接、图片和网页代码；由前端照着画。
//! TypeScript 声明和 JSON Schema 都由这里的类型生成（见 codegen.rs）。

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::text::{clip, is_deceptive};

/// 整个界面写成 JSON 最多多少字节、嵌套几层、有几个部件。
pub const MAX_BYTES: usize = 1 << 20;
const MAX_LEVELS: usize = 12;
const MAX_NODES: usize = 5000;
/// 全部的行、格子、点、选项等加起来：再多网页会卡住。
const MAX_PARTS: usize = 20_000;
const MAX_ITEMS: usize = 500;
const MAX_ROWS: usize = 500;
const MAX_COLUMNS: usize = 20;
const MAX_POINTS: usize = 200;
const MAX_FIELDS: usize = 30;
/// 图上的数再大，算坐标时会溢出，画不出来。
const MAX_NUMBER: f64 = 1e15;
const MAX_OPTIONS: usize = 200;
const MAX_TEXT: usize = 20_000;
/// 按钮、标题等短文字。
const MAX_LABEL: usize = 40;
const MAX_LINE: usize = 500;
/// 操作名和操作带的数据。
pub const MAX_ACTION_NAME: usize = 64;
const MAX_ACTION_DATA: usize = 10_000;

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
    /// 表单里填的，都是文字，没填的是空文字；勾选框是 `checked`："true" 或 "false"，勾选之后的样子
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Title,
    Strong,
    Hint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    Primary,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Bar,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Multiline,
    Number,
    /// 值是 "2026-12-27" 这样的文字
    Date,
    /// 从 `options` 里选一个
    Select,
}

/// 表单里的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// 在 `values` 里的名字
    pub name: String,
    pub label: String,
    pub kind: FieldKind,
    /// 一开始填着的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// 只用于 select，而且必须写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    /// 每一条不同，而且不随位置变，如编号
    pub key: String,
    /// 排成一行
    pub children: Vec<View>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub label: String,
    pub value: f64,
}

/// 一个部件。整个界面也是一个部件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum View {
    Column {
        children: Vec<View>,
    },
    Row {
        children: Vec<View>,
    },
    Card {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        children: Vec<View>,
    },
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<TextStyle>,
    },
    List {
        items: Vec<ListItem>,
        /// 一条都没有时显示的话
        empty: String,
    },
    Button {
        label: String,
        action: Action,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<ButtonStyle>,
    },
    Checkbox {
        label: String,
        checked: bool,
        action: Action,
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
        points: Vec<Point>,
    },
}

/// 只用来一起生成声明。
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct UiTypes {
    view: View,
    action: UiAction,
}

/// 核对应用返回的界面。出错时说明是哪一处，给写应用的人看。
pub fn check(v: &Value) -> Result<View, String> {
    if v.to_string().len() > MAX_BYTES {
        return Err(format!("界面超过 {} MB", MAX_BYTES >> 20));
    }
    let mut w = Walk {
        nodes: 0,
        parts: 0,
        forms: BTreeSet::new(),
    };
    w.node(v, "界面", 1)?;
    serde_json::from_value(v.clone()).map_err(|e| format!("界面不合格：{e}"))
}

struct Walk {
    nodes: usize,
    parts: usize,
    /// 已经有的表单：操作名 + 数据
    forms: BTreeSet<String>,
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

fn check_field(at: &str, f: &Field) -> Result<(), String> {
    label(at, "name", &f.name, MAX_ACTION_NAME)?;
    label(at, "label", &f.label, 100)?;
    let value = f.value.as_deref().unwrap_or_default();
    line(at, "value", value, MAX_TEXT)?;
    match (f.kind, &f.options) {
        (FieldKind::Select, Some(o)) if !o.is_empty() => {
            count(at, "个选项", o.len(), MAX_OPTIONS)?;
            for x in o {
                label(at, "选项", x, 100)?;
            }
            if !value.is_empty() && !o.iter().any(|x| x == value) {
                return Err(format!("{at} 的 value 不在 options 里"));
            }
        }
        (FieldKind::Select, _) => return Err(format!("{at} 是 select，要写 options")),
        (_, Some(_)) => return Err(format!("{at} 不是 select，不能写 options")),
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

/// 取出子部件，剩下的照格式解析。子部件另外逐个检查，出错才说得清是哪一个。
fn shallow<T: DeserializeOwned>(
    o: &Map<String, Value>,
    nested: &str,
    at: &str,
) -> Result<T, String> {
    let rest: Map<String, Value> = o
        .iter()
        .map(|(k, v)| {
            let v = match k == nested && v.is_array() {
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
            _ => "children",
        };
        match shallow::<View>(o, nested, at)? {
            View::Column { .. } | View::Row { .. } => {
                self.nodes(array(o, nested), at, level + 1)?;
            }
            View::Card { title, .. } => {
                if let Some(t) = title {
                    line(at, "title", &t, 200)?;
                }
                self.nodes(array(o, nested), at, level + 1)?;
            }
            View::Text { text, .. } => {
                line(at, "text", &text, MAX_TEXT)?;
                self.parts(text.split('\n').count())?;
            }
            View::List { empty, .. } => {
                line(at, "empty", &empty, MAX_LINE)?;
                let items = array(o, nested);
                count(at, "条", items.len(), MAX_ITEMS)?;
                let mut keys = BTreeSet::new();
                for (i, v) in items.iter().enumerate() {
                    let at = format!("{at}.items[{i}]");
                    let o = v
                        .as_object()
                        .ok_or(format!("{at} 要写成 {{ key: \"…\", children: [部件…] }}"))?;
                    let item: ListItem = shallow(o, "children", &at)?;
                    label(&at, "key", &item.key, 200)?;
                    if !keys.insert(item.key.clone()) {
                        return Err(format!("{at} 的 key 和前面的重复：{}", item.key));
                    }
                    self.nodes(array(o, "children"), &at, level + 1)?;
                }
            }
            View::Button {
                label: l, action, ..
            } => {
                label(at, "label", &l, MAX_LABEL)?;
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
            View::Chart { title, points, .. } => {
                label(at, "title", &title, 200)?;
                count(at, "个点", points.len(), MAX_POINTS)?;
                self.parts(points.len())?;
                for p in &points {
                    line(at, "点的 label", &p.label, 100)?;
                    if p.value.abs() > MAX_NUMBER {
                        return Err(format!("{at} 的数太大，画不出来：{}", p.value));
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
    Checkbox { checked: bool },
    Form(&'a [Field]),
}

impl View {
    fn visit<'a>(&'a self, f: &mut dyn FnMut(&'a View)) {
        f(self);
        match self {
            View::Column { children } | View::Row { children } | View::Card { children, .. } => {
                children.iter().for_each(|c| c.visit(f));
            }
            View::List { items, .. } => {
                (items.iter().flat_map(|i| &i.children)).for_each(|c| c.visit(f));
            }
            _ => {}
        }
    }

    /// 显示出来的全部文字，一处一行；例子用它核对。
    pub fn text(&self) -> String {
        self.words(true)
    }

    /// 不含下拉框里可选的，那要点开才看得到。
    pub fn text_without_options(&self) -> String {
        self.words(false)
    }

    fn words(&self, options: bool) -> String {
        let mut out: Vec<String> = vec![];
        self.visit(&mut |v| match v {
            View::Card { title, .. } => out.extend(title.clone()),
            View::Text { text, .. } => out.push(text.clone()),
            View::List { items, empty } if items.is_empty() => out.push(empty.clone()),
            View::Button { label, .. } | View::Checkbox { label, .. } => out.push(label.clone()),
            View::Form { fields, submit, .. } => {
                for f in fields {
                    out.push(f.label.clone());
                    out.extend(f.value.clone());
                    if options {
                        out.extend(f.options.iter().flatten().cloned());
                    }
                }
                out.push(submit.clone());
            }
            View::Table { columns, rows } => {
                out.push(columns.join(" "));
                out.extend(rows.iter().map(|r| r.join(" ")));
            }
            View::Chart { title, points, .. } => {
                out.push(title.clone());
                out.extend(points.iter().map(|p| format!("{} {}", p.label, p.value)));
            }
            _ => {}
        });
        out.join("\n")
    }

    /// 全部操作，按出现的顺序。
    pub fn actions(&self) -> Vec<Found<'_>> {
        let mut out = vec![];
        self.visit(&mut |v| {
            let (action, label, kind) = match v {
                View::Button { label, action, .. } => (action, label, FoundKind::Button),
                View::Checkbox {
                    label,
                    checked,
                    action,
                } => (action, label, FoundKind::Checkbox { checked: *checked }),
                View::Form {
                    fields,
                    submit,
                    action,
                } => (action, submit, FoundKind::Form(fields)),
                _ => return,
            };
            out.push(Found {
                action,
                label,
                kind,
            });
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
        ]});
        let v = check(&v).unwrap();
        let text = v.text();
        for t in [
            "标题",
            "字",
            "买奶",
            "空的",
            "甲",
            "列 二",
            "1 2",
            "一月 -2",
        ] {
            assert!(text.contains(t), "{t}：{text}");
        }
        assert!(!text.contains("没有"));
        let a = v.actions();
        assert_eq!(a.len(), 3);
        assert_eq!(a[0].action.data, json!(1));
        assert!(matches!(a[2].kind, FoundKind::Form(f) if f.len() == 3));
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
                    {"key": "a", "children": []}, {"key": "a", "children": []}]}),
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
        assert!(problem(long(20_001)).contains("超过 20000 个字"));
        assert!(problem(many(30, long(20_000))).contains("超过 1 MB"));
        let items: Vec<_> = (0..501)
            .map(|i| json!({"key": i.to_string(), "children": []}))
            .collect();
        assert!(problem(json!({"type": "list", "empty": "", "items": items})).contains("501 条"));
        let table =
            json!({"type": "table", "columns": vec!["a"; 20], "rows": vec![vec![""; 20]; 500]});
        assert!(problem(many(2, table)).contains("内容太多"));
        assert!(
            problem(many(20, json!({"type": "text", "text": "\n".repeat(1500)})))
                .contains("内容太多")
        );
        let label = json!({"type": "button", "label": "字".repeat(41), "action": {"name": "a"}});
        assert!(problem(label).contains("超过 40 个字"));
        let data = json!({"type": "button", "label": "a", "action": {"name": "a", "data": "x".repeat(10_000)}});
        assert!(problem(data).contains("data 超过"));
    }
}
