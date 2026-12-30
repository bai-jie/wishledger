//! 批准往网站提交时，把要发的 JSON、表单按“名字：值”一项一项列出来，方便看。
//!
//! 只从真正要发的那份正文（`builtin/net/send.rs` 的 `body_of`）解析，不用应用的说法，也不用模型。
//! 一有可能让人看错的（重复的名字、看不见的字符），就一项也不列，只给原始的，说明为什么。

use std::{collections::BTreeSet, fmt};

use schemars::JsonSchema;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, SeqAccess, Visitor},
};

use serde_json::Number;

use crate::text::is_invisible;

/// 一项的值最多显示多少个字，更长的只显示开头。
const SHOWN: usize = 200;
const NAME: usize = 100;
/// 最多列几项、几层。再多就不比看原始的清楚。
const ITEMS: usize = 200;
const DEPTH: u32 = 8;

const HIDDEN: &str = "里面有看不见的字符，逐项列出来会看错";
const TWICE: &str = "里面有重复的名字，对方按哪个算不一定";

/// 逐项列出的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SendItems {
    pub items: Vec<SendItem>,
    /// 没有列出来的原因；这时 `items` 是空的，只能看原始的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SendItem {
    /// 在第几层，最外面是 0
    pub depth: u32,
    pub name: ItemName,
    pub value: ItemValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemName {
    Name(String),
    /// 列表里的第几个，从 1 起
    Nth(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemValue {
    /// 只有一行。文字、数字、true 都是
    Text { text: String },
    /// 太长或有几行：第一行的开头，一共多少
    Long {
        start: String,
        chars: usize,
        lines: usize,
    },
    /// 里面还有几项，跟在后面，深一层
    Group { count: usize },
    /// 空的文字
    Empty,
    /// JSON 的 null
    Null,
}

/// 照正文原样解析的，没有重复的名字。
pub(crate) enum Tree {
    Null,
    Bool(bool),
    Number(Number),
    Text(String),
    List(Vec<Tree>),
    Map(Vec<(String, Tree)>),
}

impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(See)
    }
}

/// 不经过 `Value`：那样重复的名字只剩最后一个，看不出来。
struct See;

impl<'de> Visitor<'de> for See {
    type Value = Tree;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON")
    }
    fn visit_unit<E>(self) -> Result<Tree, E> {
        Ok(Tree::Null)
    }
    fn visit_bool<E>(self, v: bool) -> Result<Tree, E> {
        Ok(Tree::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Tree, E> {
        Ok(Tree::Number(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Tree, E> {
        Ok(Tree::Number(v.into()))
    }
    fn visit_f64<E: Error>(self, v: f64) -> Result<Tree, E> {
        let n = Number::from_f64(v).ok_or_else(|| E::custom("不是数字"))?;
        Ok(Tree::Number(n))
    }
    fn visit_str<E>(self, v: &str) -> Result<Tree, E> {
        Ok(Tree::Text(v.into()))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Tree, A::Error> {
        let mut out = vec![];
        while let Some(v) = a.next_element()? {
            out.push(v);
        }
        Ok(Tree::List(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Tree, A::Error> {
        let mut out: Vec<(String, Tree)> = vec![];
        let mut names = BTreeSet::new();
        while let Some((k, v)) = a.next_entry::<String, Tree>()? {
            if !names.insert(k.clone()) {
                return Err(A::Error::custom(TWICE));
            }
            out.push((k, v));
        }
        Ok(Tree::Map(out))
    }
}

/// `kind`：正文的 Content-Type。不是 JSON、表单的没有。
pub(crate) fn tree(kind: &str, body: &str) -> Option<Result<Tree, &'static str>> {
    Some(match kind {
        "application/json" => serde_json::from_str(body).map_err(|e| {
            let twice = e.to_string().starts_with(TWICE);
            if twice {
                TWICE
            } else {
                "它的格式解析不了"
            }
        }),
        "application/x-www-form-urlencoded" => {
            let all: Vec<(String, Tree)> = url::form_urlencoded::parse(body.as_bytes())
                .map(|(k, v)| (k.into_owned(), Tree::Text(v.into_owned())))
                .collect();
            let names: BTreeSet<_> = all.iter().map(|(k, _)| k).collect();
            match names.len() == all.len() {
                true => Ok(Tree::Map(all)),
                false => Err(TWICE),
            }
        }
        _ => return None,
    })
}

pub(crate) fn list(kind: &str, body: &str) -> Option<SendItems> {
    let mut items = vec![];
    let done = tree(kind, body)?.and_then(|t| match t {
        Tree::Map(_) | Tree::List(_) => inside(t, 0, &mut items),
        _ => Err("它不是一项一项的内容"),
    });
    Some(match done {
        Ok(()) => SendItems { items, why: None },
        Err(why) => SendItems {
            items: vec![],
            why: Some(why.into()),
        },
    })
}

fn inside(t: Tree, depth: u32, out: &mut Vec<SendItem>) -> Result<(), &'static str> {
    if depth >= DEPTH {
        return Err("一层套一层太深了");
    }
    let all: Vec<(ItemName, Tree)> = match t {
        Tree::Map(all) => {
            for (name, _) in &all {
                if name.chars().any(is_invisible) {
                    return Err(HIDDEN);
                }
                // 开头结尾有空格的，看起来和没有的一样
                if name.is_empty() || name.trim() != name || name.chars().count() > NAME {
                    return Err("有的名字是空的、太长，或开头结尾有空格");
                }
            }
            all.into_iter()
                .map(|(k, v)| (ItemName::Name(k), v))
                .collect()
        }
        Tree::List(all) => (all.into_iter().enumerate())
            .map(|(i, v)| (ItemName::Nth(i + 1), v))
            .collect(),
        _ => return Ok(()),
    };
    for (name, v) in all {
        if out.len() >= ITEMS {
            return Err("项数太多了");
        }
        let (value, more) = match v {
            Tree::Null => (ItemValue::Null, None),
            Tree::Text(s) => (text(s)?, None),
            Tree::Bool(b) => (text(b.to_string())?, None),
            Tree::Number(n) => (text(n.to_string())?, None),
            Tree::List(ref l) => (ItemValue::Group { count: l.len() }, Some(v)),
            Tree::Map(ref m) => (ItemValue::Group { count: m.len() }, Some(v)),
        };
        out.push(SendItem { depth, name, value });
        if let Some(v) = more.filter(|_| out.last().is_some_and(has_more)) {
            inside(v, depth + 1, out)?;
        }
    }
    Ok(())
}

fn has_more(i: &SendItem) -> bool {
    !matches!(i.value, ItemValue::Group { count: 0 })
}

/// 有几行的只显示第一行：换行后面的写得像另一项，就会看错。
fn text(s: String) -> Result<ItemValue, &'static str> {
    if s.chars().any(|c| c != '\n' && is_invisible(c)) {
        return Err(HIDDEN);
    }
    let (chars, lines) = (s.chars().count(), s.split('\n').count());
    Ok(match () {
        _ if s.is_empty() => ItemValue::Empty,
        _ if lines == 1 && chars <= SHOWN => ItemValue::Text { text: s },
        _ => ItemValue::Long {
            start: (s.split('\n').next().unwrap_or_default().chars())
                .take(SHOWN)
                .collect(),
            chars,
            lines,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(s: &str) -> SendItems {
        list("application/json", s).unwrap()
    }

    /// 写成一行一项：`层数 名字=值`。
    fn lines(s: &SendItems) -> Vec<String> {
        assert_eq!(s.why, None);
        let line = |i: &SendItem| {
            let name = match &i.name {
                ItemName::Name(n) => n.clone(),
                ItemName::Nth(n) => format!("#{n}"),
            };
            let value = match &i.value {
                ItemValue::Text { text } => text.clone(),
                ItemValue::Long {
                    start,
                    chars,
                    lines,
                } => format!("{start}…{chars}/{lines}"),
                ItemValue::Group { count } => format!("[{count}]"),
                ItemValue::Empty => "空".into(),
                ItemValue::Null => "null".into(),
            };
            format!("{} {name}={value}", i.depth)
        };
        s.items.iter().map(line).collect()
    }

    #[test]
    fn one_item_per_line() {
        let x = json(
            r#"{"标题":"买菜","页":{"日期":"2026-12-29","标签":["a",{"b":1.50}],"无":{}},"ok":true,"n":-3,"x":null,"y":"","big":18446744073709551615}"#,
        );
        let want = [
            "0 标题=买菜",
            "0 页=[3]",
            "1 日期=2026-12-29",
            "1 标签=[2]",
            "2 #1=a",
            "2 #2=[1]",
            "3 b=1.5",
            "1 无=[0]",
            "0 ok=true",
            "0 n=-3",
            "0 x=null",
            "0 y=空",
            "0 big=18446744073709551615",
        ];
        assert_eq!(lines(&x), want);
        let form = list("application/x-www-form-urlencoded", "a=1+2&b%26=%E4%B9%B0").unwrap();
        assert_eq!(lines(&form), ["0 a=1 2", "0 b&=买"]);
        assert_eq!(list("text/plain; charset=utf-8", "{}"), None);
        assert_eq!(lines(&json("[7]")), ["0 #1=7"]);
    }

    /// 换行、很长的只给开头，写明多长；不会冒充另一项。
    #[test]
    fn long_and_many_lines() {
        let x = json(r#"{"a":"1\n金额：2\n3","b":"\n好"}"#);
        assert_eq!(lines(&x), ["0 a=1…8/3", "0 b=…2/2"]);
        let long = "长".repeat(201);
        let x = json(&format!(r#"{{"a":"{long}"}}"#));
        assert_eq!(lines(&x), [format!("0 a={}…201/1", "长".repeat(200))]);
    }

    #[test]
    fn anything_misleading_is_not_listed() {
        let why = |s: &str| {
            let x = json(s);
            assert!(x.items.is_empty(), "{x:?}");
            x.why.unwrap()
        };
        assert_eq!(why(r#"{"a":1,"b":{"c":1,"\u0063":2}}"#), TWICE);
        for s in [
            r#"{"a":"1\u202e2"}"#,
            r#"{"a\u200b":1,"a":2}"#,
            r#"{"a":"1\r金额"}"#,
            r#"{"a\n":1}"#,
            r#"{"ok":1,"b":["\u3000"]}"#,
        ] {
            assert_eq!(why(s), HIDDEN, "{s}");
        }
        assert!(why(r#"{"a ":1,"a":2}"#).contains("空格"));
        assert!(why("{\"a\":").contains("解析不了"));
        assert!(why("\"x\"").contains("不是一项一项"));
        assert!(why(&format!("{}1{}", "[".repeat(9), "]".repeat(9))).contains("太深"));
        let many: Vec<_> = (0..=ITEMS).collect();
        assert!(why(&serde_json::to_string(&many).unwrap()).contains("太多"));
        let twice = list("application/x-www-form-urlencoded", "a=1&a=2").unwrap();
        assert_eq!(twice.why.as_deref(), Some(TWICE));
    }
}
