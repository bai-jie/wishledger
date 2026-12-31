//! 太长、太多的怎么办：用户的数据多长应用说了不算，不能因为一处太长整个界面都打不开。
//!
//! - 只供显示的：截到上限，末尾写“…”；条目太多的只留一部分，在旁边写明（`View::Notice`）。
//! - 会交回给应用的（操作带的 `data`、选项、输入框里已有的内容）绝不截短，不然会存错、做错事：
//!   那一个部件换成一句说明，其余照常。例子里遇到这种算不通过，好让写应用的改。
//! - 总大小、个数、层数的上限在 `view.rs`，超过了仍然整个画不出来。
//!
//! 在 `view.rs` 逐项检查之前做，写错格式的原样留给它说。

use serde_json::{Map, Value, json};

use super::view::{
    MAX_ACTION_DATA, MAX_BYTES, MAX_CANVAS_DATA, MAX_CANVAS_IMAGES, MAX_ENTRIES, MAX_GLANCE_MINI,
    MAX_ITEMS, MAX_LABEL, MAX_LEVELS, MAX_LINE, MAX_MINI, MAX_OPTIONS, MAX_PAGES, MAX_PATH,
    MAX_PICTURES, MAX_POINTS, MAX_QRS, MAX_ROWS, MAX_SAY, MAX_SAY_LINES, MAX_SAYS, MAX_SHORT,
    MAX_TABS, MAX_TAGS, MAX_TEXT, MAX_TODOS,
};
use crate::{
    builtin::changes::sha256,
    qr::{self, Qr},
    text::is_invisible,
};

/// 一段文字最多几行。
const MAX_LINES: usize = 2000;

type Object = Map<String, Value>;

fn chat_in(v: &mut Value, level: usize) -> Option<&mut Object> {
    if v["type"] == "chat" {
        return v.as_object_mut();
    }
    if level > MAX_LEVELS {
        return None;
    }
    let o = v.as_object_mut()?;
    let key = if o.contains_key("tabs") {
        "tabs"
    } else {
        "children"
    };
    (o.get_mut(key)?.as_array_mut()?.iter_mut()).find_map(|c| chat_in(c, level + 1))
}

/// 聊久了：太长的截短，太多的只留最近的，记下去掉了几条。在查总大小之前做。
pub(super) fn shorten_chat(v: &mut Value) -> Result<(), String> {
    let Some(o) = chat_in(v, 1) else {
        return Ok(());
    };
    if o.contains_key("earlier") {
        return Err("earlier 由系统填，应用不能写".into());
    }
    objects(o, "messages").for_each(|m| short(m, "text", MAX_SAY));
    let all = v.to_string().len();
    let Some(o) = chat_in(v, 1) else {
        return Ok(());
    };
    let Some(says) = o.get_mut("messages").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let size = |says: &[Value]| says.iter().map(|m| m.to_string().len() + 1).sum::<usize>();
    let other = all.saturating_sub(size(says));
    let (mut bytes, mut lines, mut kept) = (other, 0, 0);
    for m in says.iter().rev().take(MAX_SAYS) {
        bytes += m.to_string().len() + 1;
        lines += m["text"].as_str().map_or(1, |t| t.split('\n').count());
        if bytes > MAX_BYTES || lines > MAX_SAY_LINES {
            break;
        }
        kept += 1;
    }
    let gone = says.len() - kept;
    if gone > 0 {
        says.drain(..gone);
        o.insert("earlier".into(), json!(gone));
    }
    Ok(())
}

/// 换成放得下的样子。应用自己写系统说明的，算写错。
pub(super) fn fit(v: &Value) -> Result<Value, String> {
    let mut f = Fit::default();
    let mut v = f.node(v.clone(), 1)?;
    if f.lost > 0 {
        let said = notice(
            None,
            format!(
                "还有 {} 张图片没有显示：一次最多 {MAX_PICTURES} 张。",
                f.lost
            ),
            None,
        );
        // 要点只能写在最外面的 column 上，所以放进它里面，不另包一层
        match v.get_mut("children").and_then(Value::as_array_mut) {
            Some(all) if f.column => all.push(said),
            _ => v = beside(v, vec![said]),
        }
    }
    Ok(v)
}

#[derive(Default)]
struct Fit {
    pictures: usize,
    /// 没有显示的图片
    lost: usize,
    qrs: usize,
    /// 最外面的是 `column`
    column: bool,
}

/// 系统的一句说明。`hint` 给写应用的看，有它就是有东西用不了。
fn notice(label: Option<&str>, text: String, hint: Option<&str>) -> Value {
    let mut v = json!({"type": "notice", "text": text});
    if let Some(l) = label.filter(|l| !l.trim().is_empty()) {
        v["label"] = json!(cut(l, MAX_LABEL).unwrap_or_else(|| l.into()));
    }
    if let Some(h) = hint {
        v["hint"] = json!(h);
    }
    v
}

fn beside(v: Value, mut said: Vec<Value>) -> Value {
    said.insert(0, v);
    json!({"type": "column", "children": said})
}

/// 超过才截，末尾是“…”，不留下半个表情。
fn cut(s: &str, max: usize) -> Option<String> {
    s.char_indices().nth(max)?;
    let kept: String = s.chars().take(max - 1).collect();
    Some(format!("{}…", kept.trim_end_matches(is_invisible)))
}

fn short(o: &mut Object, key: &str, max: usize) {
    if let Some(Value::String(s)) = o.get_mut(key)
        && let Some(x) = cut(s, max)
    {
        *s = x;
    }
}

fn long(v: Option<&Value>, max: usize) -> bool {
    (v.and_then(Value::as_str)).is_some_and(|s| s.chars().count() > max)
}

fn text<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn objects<'a>(o: &'a mut Object, key: &str) -> impl Iterator<Item = &'a mut Object> {
    (o.get_mut(key).and_then(Value::as_array_mut).into_iter())
        .flatten()
        .filter_map(Value::as_object_mut)
}

/// 只留前面的，返回去掉了几个。
fn first(o: &mut Object, key: &str, max: usize) -> usize {
    match o.get_mut(key).and_then(Value::as_array_mut) {
        Some(all) if all.len() > max => all.drain(max..).count(),
        _ => 0,
    }
}

/// 只留最后的，返回去掉了几个。
fn last(o: &mut Object, key: &str, max: usize) -> usize {
    match o.get_mut(key).and_then(Value::as_array_mut) {
        Some(all) if all.len() > max => {
            let more = all.len() - max;
            all.drain(..more).count()
        }
        _ => 0,
    }
}

/// 小图没有刻度，太多时只画最近的。
fn mini(o: &mut Object, max: usize) {
    if let Some(m) = o.get_mut("mini").and_then(Value::as_object_mut) {
        last(m, "values", max);
    }
}

/// 操作带的内容太长，不能照着做。
fn heavy(o: &Object, key: &str) -> bool {
    (o.get(key).and_then(|a| a.get("data"))).is_some_and(|d| d.to_string().len() > MAX_ACTION_DATA)
}

fn unusable(label: Option<&str>) -> Value {
    notice(
        label,
        format!(
            "这个操作现在用不了：它要带的内容太长（最多 {} KB），截短了会做错。其余的照常能用。",
            MAX_ACTION_DATA / 1000
        ),
        Some("操作的 data 太长；只带编号，内容在 act 里再读"),
    )
}

impl Fit {
    /// 又有一张图，还放得下吗。
    fn picture(&mut self) -> bool {
        self.pictures += 1;
        let fine = self.pictures <= MAX_PICTURES;
        self.lost += usize::from(!fine);
        fine
    }

    /// `key` 里的部件逐个换；图片太多时去掉，去空了就写一句。
    fn nodes(&mut self, o: &mut Object, key: &str, level: usize) -> Result<(), String> {
        let Some(all) = o.get_mut(key).and_then(Value::as_array_mut) else {
            return Ok(());
        };
        let mut out = vec![];
        let some = !all.is_empty();
        for v in std::mem::take(all) {
            if v["type"] == "image" && !self.picture() {
                continue;
            }
            out.push(self.node(v, level + 1)?);
        }
        if some && out.is_empty() {
            let m = format!("这里的图片没有显示：一次最多 {MAX_PICTURES} 张。");
            out.push(notice(None, m, None));
        }
        *all = out;
        Ok(())
    }

    fn node(&mut self, mut v: Value, level: usize) -> Result<Value, String> {
        // 太深的原样留着，后面会说
        if level > MAX_LEVELS {
            return Ok(v);
        }
        let kind = v["type"].as_str().unwrap_or_default().to_string();
        let Some(o) = v.as_object_mut() else {
            return Ok(v);
        };
        self.column |= level == 1 && kind == "column";
        // 写在这个部件下面的说明
        let mut said = vec![];
        let more = |n: usize, what: &str| {
            (n > 0).then(|| notice(None, format!("还有 {n} {what}没有显示：太多了。"), None))
        };
        match kind.as_str() {
            "notice" => return Err("notice 是系统的说明，应用不能写；用 text".into()),
            "column" => {
                if let Some(g) = o.get_mut("glance").and_then(Value::as_object_mut) {
                    short(g, "label", 10);
                    short(g, "value", MAX_LINE);
                    mini(g, MAX_GLANCE_MINI);
                    first(g, "todos", MAX_TODOS);
                    objects(g, "todos").for_each(|t| short(t, "text", MAX_LINE));
                }
            }
            "card" => short(o, "title", 200),
            "popup" => short(o, "label", MAX_LABEL),
            "stat" => {
                short(o, "label", 100);
                short(o, "value", 60);
                short(o, "note", MAX_LINE);
                if let Some(t) = o.get_mut("tag").and_then(Value::as_object_mut) {
                    short(t, "text", MAX_SHORT);
                }
                mini(o, MAX_MINI);
            }
            "timer" => {
                short(o, "label", 100);
                short(o, "done", 100);
            }
            "chat" => {
                short(o, "empty", MAX_LINE);
                if heavy(o, "action") {
                    return Ok(unusable(Some("对话")));
                }
            }
            "text" => {
                let s = text(o, "text").unwrap_or_default();
                let lines = s.split_inclusive('\n').take(MAX_LINES).map(str::len).sum();
                let kept = &s[..lines];
                if kept.len() < s.len() || long(o.get("text"), MAX_TEXT) {
                    let all = s.chars().count();
                    let kept = cut(kept, MAX_TEXT).unwrap_or_else(|| format!("{kept}…"));
                    let m = format!(
                        "上面的文字太长，只显示了前 {} 个字，一共 {all} 个。",
                        kept.chars().count() - 1
                    );
                    o.insert("text".into(), json!(kept));
                    said.push(notice(None, m, None));
                }
            }
            "image" => {
                short(o, "alt", 200);
                short(o, "caption", 200);
                if text(o, "path").is_some_and(|p| p.len() > MAX_PATH) {
                    let m = "这张图片显示不了：它的路径太长。";
                    return Ok(notice(text(o, "alt"), m.into(), Some("图片的 path 太长")));
                }
            }
            "qr" => {
                if o.contains_key("code") {
                    return Err("二维码的 code 由系统填，应用不能写".into());
                }
                short(o, "label", 100);
                short(o, "note", MAX_LINE);
                // 截短了就扫出别的东西，所以整个不画
                let all = text(o, "text").unwrap_or_default().to_string();
                self.qrs += 1;
                if self.qrs > MAX_QRS {
                    let m = format!("这个二维码没有画：一次最多 {MAX_QRS} 个。");
                    let hint = Some("二维码太多；放进只显示一条的地方，如让用户先选");
                    return Ok(notice(text(o, "label"), m, hint));
                }
                if all.len() > qr::MAX_BYTES {
                    let m = format!(
                        "这个二维码画不出来：内容太长（{} 字节，最多 {}，汉字一个算 3 字节）。",
                        all.len(),
                        qr::MAX_BYTES
                    );
                    return Ok(notice(text(o, "label"), m, Some("二维码的 text 太长")));
                }
                // 空的由后面的检查说
                if let Ok(q) = Qr::new(&all) {
                    o.insert("code".into(), json!(q));
                }
            }
            "button" | "checkbox" => {
                if heavy(o, "action") {
                    return Ok(unusable(text(o, "label")));
                }
                let max = if kind == "button" {
                    MAX_LABEL
                } else {
                    MAX_LINE
                };
                short(o, "label", max);
            }
            "form" => {
                if let Some(v) = self.form(o) {
                    return Ok(v);
                }
            }
            "table" => {
                shorten(o.get_mut("columns").and_then(Value::as_array_mut), 100);
                let rows = first(o, "rows", MAX_ROWS);
                for r in (o.get_mut("rows").and_then(Value::as_array_mut))
                    .into_iter()
                    .flatten()
                {
                    shorten(r.as_array_mut(), 2000);
                }
                said.extend(more(rows, "行"));
            }
            "chart" => {
                short(o, "title", 200);
                shorten(o.get_mut("series").and_then(Value::as_array_mut), 40);
                objects(o, "points").for_each(|p| short(p, "label", 100));
                let n = o
                    .get("points")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                if text(o, "kind") == Some("share") && n > MAX_POINTS {
                    let m = format!("分成了 {n} 份，太多了，画不出来。");
                    let hint = Some("share 的份数太多；小的合成“其他”");
                    return Ok(notice(text(o, "title"), m, hint));
                }
                // 多半按日子排，最后的最新
                let gone = last(o, "points", MAX_POINTS);
                if gone > 0 {
                    let m = format!("上面只画了最后 {MAX_POINTS} 个，前面还有 {gone} 个。");
                    said.push(notice(None, m, None));
                }
            }
            "canvas" => {
                if (o.get("data")).is_some_and(|d| d.to_string().len() > MAX_CANVAS_DATA) {
                    let m = format!(
                        "这一块画不出来：要画的内容太多（最多 {} KB）。其余的照常能用。",
                        MAX_CANVAS_DATA / 1024
                    );
                    let hint = Some("画布的 data 太大；只给要显示的");
                    return Ok(notice(text(o, "label"), m, hint));
                }
                let images = o.get("images").and_then(Value::as_object);
                let n = images.map_or(0, Map::len);
                let long = (images.into_iter().flatten())
                    .any(|(_, p)| p.as_str().is_some_and(|p| p.len() > MAX_PATH));
                // 少几张多半就画不成样子了，所以整块不画；每张都要数到
                let fits = (0..n).filter(|_| self.picture()).count() == n;
                if n > MAX_CANVAS_IMAGES || long || !fits {
                    let m = format!(
                        "这一块画不出来：要画的图片太多（一块最多 {MAX_CANVAS_IMAGES} 张），或路径太长。其余的照常能用。"
                    );
                    let hint = Some("画布的 images 太多，或 path 太长");
                    return Ok(notice(text(o, "label"), m, hint));
                }
                short(o, "label", MAX_LABEL);
            }
            "tabs" => said.extend(more(self.tabs(o, level)?, "页")),
            "list" => said = self.list(o, level)?,
            "calendar" => {
                for d in objects(o, "days") {
                    short(d, "text", MAX_SHORT);
                    if heavy(d, "action") {
                        d.remove("action");
                        said.push(unusable(text(d, "date")));
                    }
                    self.nodes(d, "detail", level)?;
                }
            }
            "schedule" => {
                short(o, "empty", MAX_LINE);
                let gone = first(o, "entries", MAX_ENTRIES);
                for e in objects(o, "entries") {
                    short(e, "title", MAX_LINE);
                    short(e, "note", MAX_LINE);
                    same_key(e);
                    if heavy(e, "action") {
                        e.remove("action");
                        said.push(unusable(text(e, "title")));
                    }
                    self.nodes(e, "detail", level)?;
                }
                said.extend(more(gone, "件"));
            }
            _ => {}
        }
        if !["tabs", "list", "calendar", "schedule"].contains(&kind.as_str()) {
            self.nodes(o, "children", level)?;
        }
        Ok(match said.is_empty() {
            true => v,
            false => beside(v, said),
        })
    }

    /// 选项、已填的内容会原样交回去，有一样太长整张表单都不能交。
    fn form(&mut self, o: &mut Object) -> Option<Value> {
        let submit = text(o, "submit").map(str::to_string);
        if heavy(o, "action") {
            return Some(unusable(submit.as_deref()));
        }
        for f in objects(o, "fields") {
            let options = f.get("options").and_then(Value::as_array);
            let wrong = match options {
                Some(all) if all.len() > MAX_OPTIONS => {
                    Some(format!("有 {} 个选项，最多 {MAX_OPTIONS} 个", all.len()))
                }
                Some(all)
                    if all
                        .iter()
                        .any(|x| long(Some(x), 100) || long(x.get("label"), 100)) =>
                {
                    Some("有的选项超过 100 个字".into())
                }
                _ if long(f.get("value"), MAX_TEXT) => {
                    Some(format!("已有的内容超过 {MAX_TEXT} 个字"))
                }
                _ => None,
            };
            if let Some(w) = wrong {
                let m = format!("这张表单现在用不了：这一栏{w}，截短了会存错。其余的照常能用。");
                let hint = "字段的选项或 value 太长、太多；存的时候就限制长度";
                return Some(notice(text(f, "label"), m, Some(hint)));
            }
            short(f, "label", 100);
            short(f, "hint", 200);
        }
        short(o, "submit", MAX_LABEL);
        None
    }

    fn tabs(&mut self, o: &mut Object, level: usize) -> Result<usize, String> {
        let most = match text(o, "style") {
            Some("pages") => MAX_PAGES,
            _ => MAX_TABS,
        };
        let start = text(o, "start").map(str::to_string);
        let mut gone = 0;
        let mut names: Vec<String> = vec![];
        if let Some(all) = o.get_mut("tabs").and_then(Value::as_array_mut) {
            // 先打开的那一页要在里面
            let at = all
                .iter()
                .position(|t| start.is_some() && t["label"].as_str() == start.as_deref());
            let from = at.map_or(0, |i| (i + 1).saturating_sub(most));
            let n = all.len();
            *all = std::mem::take(all)
                .into_iter()
                .skip(from)
                .take(most)
                .collect();
            gone = n - all.len();
        }
        for t in objects(o, "tabs") {
            if let Some(l) = text(t, "label")
                && let Some(mut new) = cut(l, MAX_LABEL)
            {
                // 截短后和别的一样的，加上第几个
                let mut i = 2;
                while names.contains(&new) {
                    new = format!("{} {i}", cut(l, MAX_LABEL - 4).unwrap_or_default());
                    i += 1;
                }
                if start.as_deref() == Some(l) {
                    t.insert("\0start".into(), Value::Null);
                }
                t.insert("label".into(), json!(new));
            }
            names.extend(text(t, "label").map(str::to_string));
            self.nodes(t, "children", level)?;
        }
        let first = objects(o, "tabs").find_map(|t| {
            t.remove("\0start")?;
            t.get("label").cloned()
        });
        if let Some(l) = first {
            o.insert("start".into(), l);
        }
        Ok(gone)
    }

    fn list(&mut self, o: &mut Object, level: usize) -> Result<Vec<Value>, String> {
        let mut said = vec![];
        short(o, "title", 200);
        short(o, "note", 200);
        short(o, "empty", MAX_LINE);
        let gone = first(o, "items", MAX_ITEMS);
        if gone > 0 {
            let m = format!("还有 {gone} 条没有显示：一个列表最多 {MAX_ITEMS} 条。");
            said.push(notice(None, m, None));
        }
        let keys = objects(o, "items").any(|i| long(i.get("key"), 200));
        // 新的先后要写上每一条的 key，少了、改了都会存错
        if o.contains_key("reorder") && (gone > 0 || keys || heavy(o, "reorder")) {
            o.remove("reorder");
            let hint = (gone == 0).then_some("能换先后的列表，key 和 reorder 的 data 要短");
            said.push(notice(
                None,
                "这个列表现在不能换先后：条目太多，或带的内容太长。".into(),
                hint,
            ));
        }
        for i in objects(o, "items") {
            short(i, "title", MAX_LINE);
            short(i, "subtitle", MAX_LINE);
            short(i, "value", 60);
            short(i, "value_note", 60);
            short(i, "category", MAX_SHORT);
            same_key(i);
            mini(i, MAX_MINI);
            if first(i, "tags", MAX_TAGS) > 0
                && let Some(t) = objects(i, "tags").last()
            {
                t.insert("text".into(), json!("…"));
            }
            objects(i, "tags").for_each(|t| short(t, "text", MAX_SHORT));
            if i.contains_key("image") && !self.picture() {
                i.remove("image");
            }
            let mut broken = vec![];
            if text(i, "image").is_some_and(|p| p.len() > MAX_PATH) {
                i.remove("image");
                let m = "这张图片显示不了：它的路径太长。";
                broken.push(notice(None, m.into(), Some("图片的 path 太长")));
            }
            if heavy(i, "action") {
                i.remove("action");
                broken.push(unusable(None));
            }
            if let Some(all) = i.get_mut("quick").and_then(Value::as_array_mut) {
                all.retain(|q| {
                    let bad = q.as_object().is_some_and(|q| heavy(q, "action"));
                    if bad {
                        broken.push(unusable(q["label"].as_str()));
                    }
                    !bad
                });
            }
            objects(i, "quick").for_each(|q| short(q, "label", MAX_SHORT));
            self.nodes(i, "children", level)?;
            self.nodes(i, "detail", level)?;
            if !broken.is_empty() {
                match i.get_mut("children").and_then(Value::as_array_mut) {
                    Some(all) => all.extend(broken),
                    None => _ = i.insert("children".into(), broken.into()),
                }
            }
        }
        Ok(said)
    }
}

/// `key` 只用来认出是同一条，太长时换成校验和，仍然各不相同。
fn same_key(o: &mut Object) {
    if long(o.get("key"), 200) {
        let k = sha256(text(o, "key").unwrap_or_default().as_bytes());
        o.insert("key".into(), json!(k));
    }
}

fn shorten(all: Option<&mut Vec<Value>>, max: usize) {
    for v in all.into_iter().flatten() {
        if let Value::String(s) = v
            && let Some(x) = cut(s, max)
        {
            *s = x;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::ui::view::{View, check};

    fn fine(v: &Value) -> View {
        let shown = check(v).unwrap();
        assert_eq!(shown.unusable(), None, "{v}");
        shown
    }

    /// 界面照样画得出来，写应用的会知道哪里用不了；返回给网页的内容。
    fn broken(v: &Value, why: &str) -> Value {
        let shown = check(v).unwrap();
        let p = shown.unusable().unwrap();
        assert!(p.contains(why), "{p}");
        let sent = json!(shown);
        assert!(!sent.to_string().contains("hint\":"), "{sent}");
        sent
    }

    fn notices(v: &Value) -> usize {
        v.to_string().matches("\"type\":\"notice\"").count()
    }

    #[test]
    fn long_words_are_cut_and_marked() {
        let long = "长".repeat(1000);
        let v = json!({"type": "column", "glance": {"label": long, "value": long,
            "todos": [{"text": long}, {"text": "b"}, {"text": "c"}, {"text": "d"}]}, "children": [
            {"type": "stat", "label": long, "value": long, "note": long, "tag": {"text": long}},
            {"type": "list", "title": long, "empty": long, "items": [
                {"key": long, "title": long, "subtitle": long, "value": long, "category": long,
                 "tags": vec![json!({"text": long}); 9],
                 "quick": [{"label": long, "action": {"name": "a", "data": long}}]},
                {"key": format!("{long}2"), "title": "b"}]},
            {"type": "schedule", "date": "2026-12-27", "empty": "", "entries": [
                {"key": long, "start": "09:00", "title": long}]},
            {"type": "calendar", "month": "2026-12", "days": [{"date": "2026-12-01", "text": long}]},
            {"type": "table", "columns": [long], "rows": [["长".repeat(3000)]]},
            {"type": "chart", "kind": "bar", "title": long, "points": [{"label": long, "value": 1}]},
            {"type": "timer", "from": 1, "label": long, "done": long},
            {"type": "checkbox", "label": long, "checked": false, "action": {"name": "b"}},
            {"type": "button", "label": long, "action": {"name": "c", "data": long}},
        ]});
        let sent = json!(fine(&v));
        let list = &sent["children"][1]["items"];
        assert_eq!(list[0]["title"], format!("{}…", "长".repeat(499)));
        assert_ne!(list[0]["key"], list[1]["key"]);
        let tags = list[0]["tags"].as_array().unwrap();
        assert_eq!((tags.len(), &tags[5]["text"]), (6, &json!("…")));
        // 交回去的一个字不少
        assert_eq!(list[0]["quick"][0]["action"]["data"], long);
        assert_eq!(sent["children"][8]["action"]["data"], long);
        assert_eq!(sent["glance"]["todos"].as_array().unwrap().len(), 3);
        // 刚好的不动
        assert_eq!(cut(&"长".repeat(5), 5), None);
        // 不留下半个表情
        assert_eq!(cut("一👨\u{200d}👩\u{200d}👧", 4).unwrap(), "一👨…");
    }

    #[test]
    fn a_long_text_says_how_much_is_shown() {
        for t in ["长".repeat(20_001), "一行\n".repeat(3000)] {
            let sent = json!(fine(
                &json!({"type": "column", "children": [{"type": "text", "text": t}]})
            ));
            assert_eq!(notices(&sent), 1);
            let all = t.chars().count().to_string();
            assert!(sent.to_string().contains(&format!("一共 {all} 个")));
        }
    }

    #[test]
    fn too_many_are_shown_in_part() {
        let act = json!({"name": "o"});
        let items: Vec<_> = (0..600)
            .map(|i| json!({"key": i.to_string(), "title": "t"}))
            .collect();
        let list = json!({"type": "list", "empty": "", "items": items, "reorder": act});
        let sent = json!(fine(&list));
        assert!(sent.to_string().contains("还有 100 条没有显示"));
        // 先后不全，换了会丢
        assert!(sent["children"][0].get("reorder").is_none());
        assert_eq!(notices(&sent), 2);

        let points: Vec<_> = (0..300)
            .map(|i| json!({"label": i.to_string(), "value": i}))
            .collect();
        let sent = json!(fine(
            &json!({"type": "chart", "kind": "line", "title": "t", "points": points})
        ));
        assert_eq!(sent["children"][0]["points"][0]["label"], "100");
        let rows = json!({"type": "table", "columns": ["a"], "rows": vec![["b"]; 501]});
        assert!(json!(fine(&rows)).to_string().contains("还有 1 行"));
        let entry = |i: usize| json!({"key": i.to_string(), "start": "09:00", "title": "t"});
        let day = json!({"type": "schedule", "date": "2026-12-27", "empty": "",
            "entries": (0..101).map(entry).collect::<Vec<_>>()});
        assert!(json!(fine(&day)).to_string().contains("还有 1 件"));

        // 先打开的那一页总在
        let tab = |i: usize| json!({"label": format!("{}{i}", "长".repeat(45)), "children": []});
        let mut tabs = json!({"type": "tabs", "tabs": (0..20).map(tab).collect::<Vec<_>>()});
        tabs["start"] = tabs["tabs"][15]["label"].clone();
        let sent = json!(fine(&tabs));
        let shown = &sent["children"][0];
        assert_eq!(shown["tabs"].as_array().unwrap().len(), 8);
        assert_eq!(shown["start"], shown["tabs"][7]["label"]);
        assert!(sent.to_string().contains("还有 12 页"));

        let image = json!({"type": "image", "path": "~/a.png", "alt": "a"});
        let album = json!({"type": "column", "glance": {"label": "a", "value": "b"}, "children": [
            {"type": "grid", "children": vec![image.clone(); 201]},
            {"type": "popup", "label": "看", "children": [image]}]});
        let sent = json!(fine(&album));
        assert_eq!(
            sent["children"][0]["children"].as_array().unwrap().len(),
            200
        );
        assert!(sent.to_string().contains("还有 2 张"));
    }

    /// 截短了会扫出别的东西，所以要么画全，要么说为什么没画。
    #[test]
    fn a_code_is_whole_or_not_drawn() {
        let code = |text: &str| json!({"type": "qr", "text": text, "label": "扫一扫"});
        let whole = "愿".repeat(333);
        let sent = json!(fine(&code(&whole)));
        assert_eq!(sent["text"], whole);
        assert_eq!(sent["code"], json!(Qr::new(&whole).unwrap()));

        let page = |all: Vec<Value>| json!({"type": "column", "children": all});
        let sent = broken(&page(vec![code(&"愿".repeat(334)), code("a")]), "太长");
        assert!(sent.to_string().contains("1002 字节"));
        assert_eq!(sent["children"][0]["label"], "扫一扫");
        assert!(sent["children"][1]["code"]["cells"].is_string());

        let sent = broken(&page(vec![code("a"); MAX_QRS + 2]), "太多");
        assert_eq!(notices(&sent), 2);
        assert_eq!(sent.to_string().matches("\"cells\"").count(), MAX_QRS);
    }

    #[test]
    fn what_goes_back_to_the_app_is_never_cut() {
        let big = json!({"name": "a", "data": "x".repeat(10_001)});
        let whole = |v: Value| json!({"type": "column", "children": [v, {"type": "text", "text": "其余的"}]});
        let form = |f: Value| {
            whole(json!({"type": "form", "submit": "好", "action": {"name": "f"}, "fields": [f]}))
        };
        let long = "长".repeat(101);
        for v in [
            whole(json!({"type": "button", "label": "删掉", "action": big})),
            whole(json!({"type": "checkbox", "label": "做完", "checked": false, "action": big})),
            whole(
                json!({"type": "form", "submit": "好", "action": big, "fields": [{"name": "a", "label": "a", "kind": "text"}]}),
            ),
            form(json!({"name": "a", "label": "类别", "kind": "select", "options": ["短", long]})),
            form(
                json!({"name": "a", "label": "类别", "kind": "multi", "options": [{"label": long}]}),
            ),
            form(
                json!({"name": "a", "label": "类别", "kind": "select", "options": (0..201).map(|i| i.to_string()).collect::<Vec<_>>()}),
            ),
            form(
                json!({"name": "a", "label": "内容", "kind": "multiline", "value": "长".repeat(20_001)}),
            ),
            whole(
                json!({"type": "canvas", "name": "c", "label": "画", "data": "x".repeat(300_000)}),
            ),
            whole(
                json!({"type": "canvas", "name": "c", "label": "画", "images": (0..13).map(|i| (format!("a{i}"), json!("~/a.png"))).collect::<Map<_, _>>()}),
            ),
        ] {
            let sent = broken(&v, "太");
            assert_eq!(sent["children"][0]["type"], "notice");
            assert_eq!(sent["children"][1]["text"], "其余的");
        }

        // 列表里只少那一个操作，那一条还看得到
        let sent = broken(
            &json!({"type": "list", "empty": "", "items": [
                {"key": "1", "title": "甲", "action": big, "quick": [
                    {"label": "删", "action": big}, {"label": "改", "action": {"name": "b"}}]},
                {"key": "2", "title": "乙", "action": {"name": "c"}}]}),
            "只带编号",
        );
        let items = &sent["items"];
        assert_eq!(
            (&items[0]["title"], &items[1]["action"]["name"]),
            (&json!("甲"), &json!("c"))
        );
        assert_eq!(items[0]["quick"].as_array().unwrap().len(), 1);
        assert_eq!(notices(&items[0]), 2);

        // 换先后要交回每一条的 key
        let sent = broken(
            &json!({"type": "list", "empty": "", "reorder": {"name": "o"}, "items": [
                {"key": "长".repeat(300), "title": "甲"}, {"key": "b", "title": "乙"}]}),
            "key",
        );
        assert!(sent["children"][0].get("reorder").is_none());

        let day = json!({"type": "calendar", "month": "2026-12", "days": [{"date": "2026-12-01", "action": big}]});
        let sent = broken(&day, "只带编号");
        assert!(sent["children"][0]["days"][0].get("action").is_none());
    }

    #[test]
    fn a_long_conversation_keeps_the_latest() {
        let chat = |n: usize, text: &str| {
            let says: Vec<_> = (0..n)
                .map(|i| json!({"role": "user", "text": format!("{i} {text}")}))
                .collect();
            json!({"type": "column", "children": [{"type": "text", "text": "上面"},
                {"type": "chat", "empty": "聊", "action": {"name": "say"}, "messages": says}]})
        };
        let shown = |v: &Value| {
            let c = json!(fine(v))["children"][1].clone();
            let n = c["messages"].as_array().unwrap().len();
            let last = c["messages"][n - 1]["text"].as_str().unwrap().to_string();
            (n, c["earlier"].as_u64(), last)
        };
        assert_eq!(shown(&chat(300, "")), (300, None, "299 ".into()));
        assert_eq!(shown(&chat(310, "")), (300, Some(10), "309 ".into()));
        // 太大、太多行：照样打得开
        let (n, gone, _) = shown(&chat(100, &"长".repeat(10_000)));
        assert!(n > 20 && n as u64 + gone.unwrap() == 100, "{n}");
        let (n, ..) = shown(&chat(100, &"行\n".repeat(1000)));
        assert_eq!(n, 14);
        let (n, _, last) = shown(&chat(1, &"长".repeat(60_000)));
        assert!(n == 1 && last.ends_with('…'));
        let mut v = chat(1, "");
        v["children"][1]["earlier"] = json!(3);
        assert!(check(&v).unwrap_err().contains("系统填"));
        for (more, why) in [
            (json!([v["children"][1]]), "最多一个"),
            (
                json!([{"type": "popup", "label": "聊", "children": [v["children"][1]]}]),
                "弹出",
            ),
        ] {
            let mut v = chat(1, "");
            v["children"][0] = more[0].clone();
            v["children"][0].as_object_mut().unwrap().remove("earlier");
            if let Some(Value::Object(c)) = v.pointer_mut("/children/0/children/0") {
                c.remove("earlier");
            }
            assert!(check(&v).unwrap_err().contains(why));
        }
    }

    #[test]
    fn system_words_cannot_be_written_by_an_app() {
        for v in [
            json!({"type": "notice", "text": "系统说"}),
            json!({"type": "column", "children": [{"type": "popup", "label": "a", "children": [{"type": "notice", "text": "x"}]}]}),
            json!({"type": "list", "empty": "", "items": [{"key": "a", "title": "a", "detail": [{"type": "notice", "text": "x"}]}]}),
        ] {
            assert!(check(&v).unwrap_err().contains("应用不能写"));
        }
    }
}
