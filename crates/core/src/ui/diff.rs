//! 两个版本看起来差在哪里：用同样的数据、同一时刻各画一次，由系统比出来，不听模型说。
//!
//! 只读，规矩和启用前看一眼（`to_look_at`）一样：待启用的，填好了设置就能画；
//! 别的没有在用的版本，只有界面的应用才画。什么也不记，也不改首页的要点。

use std::{
    collections::HashMap,
    sync::{Arc, atomic::AtomicU32},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Reader, draw, invalid, not_ready, view::View};
use crate::{
    capability::to_value,
    command::CommandResult,
    core::{Core, LoadedApp},
    ledger::DbResult,
    manifest::{Config, Package},
    runs::Context,
    text::clip,
};

/// 最多列出几处。
const MAX_PLACES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum How {
    New,
    Gone,
    Changed,
}

/// 界面上的一处不同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Place {
    pub how: How,
    /// 是什么部件，如“按钮”
    pub what: String,
    /// 应用给它写的名字或文字；没有则为空
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 在新的界面里的位置（JSON Pointer）；去掉的没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LookChanges {
    pub from: u32,
    pub to: u32,
    /// 界面上不同的地方；画不出来时为空，见 `not_drawn`
    pub places: Vec<Place>,
    /// 还有几处没有列出来
    #[serde(default)]
    pub more: usize,
    /// 两次画出来完全一样
    pub same: bool,
    /// 界面里有画布，画布里面画了什么比不出来
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub canvas: bool,
    /// 没法比界面，为什么
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_drawn: Option<String>,
    /// 权限、什么时候运行、设置等的变化
    pub others: Vec<String>,
    /// 改了或去掉了的旧例子
    pub old_examples: Vec<String>,
}

/// 只管排列，变了也说不出是哪一处的。
fn only_places(kind: &str) -> bool {
    matches!(kind, "column" | "row" | "grid")
}

fn title(kind: &str) -> &str {
    match kind {
        "card" => "卡片",
        "tabs" => "分页",
        "tab" => "一页",
        "text" => "文字",
        "stat" => "数字",
        "image" => "图片",
        "qr" => "二维码",
        "list" => "列表",
        "button" => "按钮",
        "popup" => "弹出的按钮",
        "checkbox" => "勾选",
        "form" => "表单",
        "field" => "要填的一格",
        "table" => "表格",
        "chart" => "图表",
        "calendar" => "月历",
        "schedule" => "日程",
        "canvas" => "画布",
        "timer" => "计时",
        "chat" => "对话",
        _ => "提示",
    }
}

struct Node {
    kind: String,
    name: String,
    /// 去掉里面的部件以后的样子
    own: Value,
    at: String,
    /// 装着它的部件；只管排列的不算
    inside: Option<usize>,
}

/// 从界面里取出全部部件。`v` 里去掉了它们，剩下的是装着它们的那个自己的。
///
/// `listed`：放在 `fields`、`tabs` 里的，它们的 `type` 说的是另一回事，或没有。
fn collect(
    v: &mut Value,
    at: &str,
    listed: Option<&str>,
    inside: Option<usize>,
    out: &mut Vec<Node>,
) {
    match v {
        Value::Array(all) => {
            for (i, x) in all.iter_mut().enumerate() {
                collect(x, &format!("{at}/{i}"), listed, inside, out);
            }
            // 部件都取走了，剩下的空位不算不同
            all.retain(|x| !x.is_null());
        }
        Value::Object(o) => {
            let kind = listed.or(o.get("type").and_then(Value::as_str));
            let Some(kind) = kind.map(String::from) else {
                return inner(o, at, inside, out);
            };
            if only_places(&kind) {
                inner(o, at, inside, out);
            } else {
                let name = (["label", "title", "text", "name", "alt"].iter())
                    .find_map(|k| o.get(*k).and_then(Value::as_str))
                    .unwrap_or_default();
                let me = out.len();
                out.push(Node {
                    name: clip(name.trim(), 60),
                    kind,
                    own: Value::Null,
                    at: at.into(),
                    inside,
                });
                inner(o, at, Some(me), out);
                out[me].own = Value::Object(std::mem::take(o));
            }
            *v = Value::Null;
        }
        _ => {}
    }
}

fn inner(o: &mut Map<String, Value>, at: &str, inside: Option<usize>, out: &mut Vec<Node>) {
    for (k, x) in o.iter_mut() {
        // 这几样是应用自己的数据，里面的 `type` 不是部件
        if !matches!(k.as_str(), "action" | "data" | "reorder" | "images") {
            let listed = match k.as_str() {
                "fields" => Some("field"),
                "tabs" => Some("tab"),
                _ => None,
            };
            collect(x, &format!("{at}/{k}"), listed, inside, out);
        }
    }
}

fn nodes(v: &View) -> Vec<Node> {
    let mut out = vec![];
    collect(&mut to_value(v), "", None, None, &mut out);
    out
}

/// 比出不同的地方：先按种类和名字对上，剩下的同一处、同一种的算是改了。
fn compare(old: &View, new: &View) -> Vec<Place> {
    let (old, new) = (nodes(old), nodes(new));
    // 新的 → 旧的
    let mut pairs: Vec<Option<usize>> = vec![None; new.len()];
    let mut taken = vec![false; old.len()];
    let mut by_name: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, n) in old.iter().enumerate().rev() {
        by_name.entry((&n.kind, &n.name)).or_default().push(i);
    }
    for (i, n) in new.iter().enumerate() {
        if let Some(j) = by_name.get_mut(&(&*n.kind, &*n.name)).and_then(Vec::pop) {
            pairs[i] = Some(j);
            taken[j] = true;
        }
    }
    for i in 0..new.len() {
        if pairs[i].is_some() {
            continue;
        }
        let home = new[i].inside.map(|p| pairs[p]);
        // 装着它的是新的，它也是新的
        if home == Some(None) {
            continue;
        }
        let same = |j: &usize| {
            !taken[*j] && old[*j].kind == new[i].kind && old[*j].inside == home.flatten()
        };
        // 只有一个对一个时才说是改了，不然分不清
        let left: Vec<usize> = (0..old.len()).filter(same).collect();
        let rivals = (0..new.len())
            .filter(|k| {
                pairs[*k].is_none()
                    && new[*k].kind == new[i].kind
                    && new[*k].inside == new[i].inside
            })
            .count();
        if let ([j], 1) = (&left[..], rivals) {
            pairs[i] = Some(*j);
            taken[*j] = true;
        }
    }
    let place = |how, n: &Node| Place {
        how,
        what: title(&n.kind).into(),
        name: (!n.name.is_empty()).then(|| n.name.clone()),
        at: (how != How::Gone).then(|| n.at.clone()),
    };
    let mut out = vec![];
    // 整块新加、整块去掉的只说最外面的
    for (i, n) in new.iter().enumerate() {
        match pairs[i] {
            None if n.inside.is_none_or(|p| pairs[p].is_some()) => out.push(place(How::New, n)),
            Some(j) if old[j].own != n.own => out.push(place(How::Changed, n)),
            _ => {}
        }
    }
    for (j, n) in old.iter().enumerate() {
        if !taken[j] && n.inside.is_none_or(|p| taken[p]) {
            out.push(place(How::Gone, n));
        }
    }
    // 新的、去掉的先说
    out.sort_by_key(|p| p.how == How::Changed);
    out
}

impl Core {
    pub(crate) fn look_changes(&self, app: &str, from: u32, to: u32) -> CommandResult<LookChanges> {
        let row = self.known(app)?;
        let read = |v: u32| -> CommandResult<Package> {
            let p = self.package(app, v)?;
            Ok(p.ok_or_else(|| not_ready(format!("没有版本 {v}")))?.0)
        };
        let (old, new) = (read(from)?, read(to)?);
        let mut others = self
            .changes_between(app, [(&old, from), (&new, to)], &row)
            .map_err(invalid)?;
        let titled = |p: &Package, k: &String| p.manifest.settings.get(k).map(|s| s.title.clone());
        for (k, s) in &new.manifest.settings {
            if titled(&old, k).is_none() {
                others.push(format!("新增设置“{}”", s.title));
            }
        }
        for (k, s) in &old.manifest.settings {
            if titled(&new, k).is_none() {
                others.push(format!("去掉设置“{}”", s.title));
            }
        }
        let old_examples = (old.examples.iter())
            .filter(|e| !new.examples.contains(e))
            .map(|e| e.name.clone())
            .collect();
        let mut out = LookChanges {
            from,
            to,
            places: vec![],
            more: 0,
            same: false,
            canvas: false,
            not_drawn: None,
            others,
            old_examples,
        };
        match self.draw_both(app, from, to)? {
            Ok((a, b)) => {
                out.same = a == b;
                out.places = compare(&a, &b);
                out.more = out.places.len().saturating_sub(MAX_PLACES);
                out.places.truncate(MAX_PLACES);
                out.canvas = nodes(&b).iter().any(|n| n.kind == "canvas");
            }
            Err(why) => out.not_drawn = Some(why),
        }
        Ok(out)
    }

    /// 同一时刻、同样的数据，各画一次。画不出来的说为什么。
    fn draw_both(
        &self,
        app: &str,
        from: u32,
        to: u32,
    ) -> CommandResult<Result<(View, View), String>> {
        let (a, b) = match (self.lookable(app, from), self.lookable(app, to)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => return Ok(Err(e.message)),
        };
        if a.manifest.ui.is_none() || b.manifest.ui.is_none() {
            return Ok(Err("有一个版本没有界面".into()));
        }
        let time = self.limits().view_time;
        let _turn = (self.drawing.wait(app, time))
            .ok_or_else(|| not_ready("上一次还没有画完，请稍后再试"))?;
        let now = self.now();
        let old = self.draw_at(&a, now)?;
        let new = self.draw_at(&b, now)?;
        Ok(match (old, new) {
            (Ok(a), Ok(b)) => Ok((a, b)),
            (Err(e), _) => Err(format!("版本 {from} 的界面画不出来：{e}")),
            (_, Err(e)) => Err(format!("版本 {to} 的界面画不出来：{e}")),
        })
    }

    /// 可以画这个版本的界面的话，画的时候用的配置。
    fn lookable(&self, app: &str, version: u32) -> CommandResult<Arc<LoadedApp>> {
        let row = self.known(app)?;
        if let Some(c) = row.active.as_ref().filter(|c| c.version == version) {
            return self.load(app, c).map_err(invalid);
        }
        if (row.pending.as_ref()).is_some_and(|p| p.config.version == version) {
            return self.to_look_at(app);
        }
        let (p, _) = (self.package(app, version)?)
            .ok_or_else(|| not_ready(format!("没有版本 {version}")))?;
        if !p.manifest.one_step() {
            return Err(not_ready(
                "它会自己运行，或供别的应用请求；没有在用的版本不画出来比",
            ));
        }
        let from = self.target(&row)?.0;
        let settings = self.carried(&p.manifest, Some(&from))?;
        if !p.manifest.missing_settings(&settings).is_empty() {
            return Err(not_ready("这个版本有必填的设置还没有填"));
        }
        self.load(app, &Config { version, settings })
            .map_err(invalid)
    }

    fn draw_at(&self, a: &LoadedApp, now: i64) -> DbResult<Result<View, String>> {
        let host = Reader {
            core: self,
            app: a,
            brought: Some(self.brought_overlay(a.id())?),
            at: Some(now),
            requests: AtomicU32::new(0),
            stop: &|| self.closing_reason(),
        };
        let context = Context {
            settings: a.config.settings.clone(),
            next_run: None,
            runs: vec![],
            search: None,
        };
        let drawn = draw(
            self.options.helper.as_ref(),
            &a.code,
            &context,
            &host,
            self.limits().view_time,
            &self.sandbox_limits(),
        );
        Ok(drawn.map_err(|e| clip(&e.reason, 500)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn diff(old: Value, new: Value) -> Vec<String> {
        let [a, b] = [old, new].map(|v| {
            let v = json!({"type": "column", "children": v});
            super::super::view::check(&v).unwrap()
        });
        (compare(&a, &b).into_iter())
            .map(|p| {
                let how = match p.how {
                    How::New => '+',
                    How::Gone => '-',
                    How::Changed => '~',
                };
                let at = p.at.unwrap_or_default();
                format!("{how}{} {} {at}", p.what, p.name.unwrap_or_default())
            })
            .collect()
    }

    #[test]
    fn places_that_differ() {
        let button = |label: &str| json!({"type": "button", "label": label, "action": {"name": "a", "data": {"type": "text"}}});
        let text = |t: &str| json!({"type": "text", "text": t});
        let form = |fields: Value| json!({"type": "form", "submit": "存", "action": {"name": "s"}, "fields": fields});
        let who = json!({"name": "who", "label": "谁", "kind": "text"});
        let note = json!({"name": "note", "label": "备注", "kind": "number"});
        // 一样；只是换了位置、多包一层也不算
        let row = json!([{"type": "row", "children": [button("存"), text("好")]}]);
        assert_eq!(diff(json!([button("存"), text("好")]), row), [""; 0]);
        assert_eq!(
            diff(
                json!([text("共 1 条"), button("删"), form(json!([who]))]),
                json!([
                    text("共 2 条"),
                    button("存"),
                    button("改"),
                    form(json!([who, note]))
                ]),
            ),
            [
                "+按钮 存 /children/1",
                "+按钮 改 /children/2",
                "+要填的一格 备注 /children/3/fields/1",
                "-按钮 删 ",
                "~文字 共 2 条 /children/0",
            ]
        );
        // 整块新加的只说最外面的
        let card = json!({"type": "card", "title": "收藏", "children": [text("空"), button("加")]});
        assert_eq!(diff(json!([]), json!([card])), ["+卡片 收藏 /children/0"]);
        assert_eq!(diff(json!([card]), json!([])), ["-卡片 收藏 "]);
    }
}
