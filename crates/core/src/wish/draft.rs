//! 草稿：许愿时模型正在改的清单、代码和例子，只在内存里，这次许愿结束就丢掉。
//! 只有三个固定的名字，不是真的文件。换一段时原文要恰好出现一次，系统不猜最像的地方。

use serde::Deserialize;
use serde_json::{Value, json};

use super::prompt::{Outcome, Output};
use crate::{
    bounds::{MAX_DEPTH, check_text},
    capability::to_value,
    manifest::Package,
};

pub(super) const MANIFEST: &str = "manifest.json";
pub(super) const SOURCE: &str = "main.ts";
pub(super) const EXAMPLES: &str = "examples.json";
pub(super) const FILES: [&str; 3] = [MANIFEST, SOURCE, EXAMPLES];

/// 草稿里的一个文件最多多少字节；应用包的检查另有更严的。
const MAX_FILE: usize = 256 << 10;
/// 出现了很多次时，数到这里为止。
const MANY: usize = 100;

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Draft {
    /// 和 `FILES` 一一对应
    files: [String; 3],
}

/// 没有换成的原因，说给模型听；里面没有模型写的字。
type Refused = String;

fn no_file() -> Refused {
    format!("没有这个文件，只有 {}", FILES.join("、"))
}

fn too_long() -> Refused {
    format!("太长了，一个文件最多 {} KB", MAX_FILE >> 10)
}

/// 一项占一行，好让模型照抄一小段。
fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

impl Draft {
    pub fn of(p: &Package) -> Self {
        let mut m = to_value(&p.manifest);
        // 版本由系统定
        m.as_object_mut().map(|m| m.shift_remove("version"));
        Self {
            files: [
                pretty(&m),
                p.sources.values().next().cloned().unwrap_or_default(),
                pretty(&to_value(&p.examples)),
            ],
        }
    }

    /// 整份写的一次回答，以后接着换。
    pub fn of_output(o: &Output) -> Self {
        let mut m = o.manifest.clone();
        m.as_object_mut().map(|m| m.shift_remove("version"));
        Self {
            files: [pretty(&m), o.source.clone(), pretty(&json!(o.examples))],
        }
    }

    fn at(name: &str) -> Result<usize, Refused> {
        FILES.iter().position(|f| *f == name).ok_or_else(no_file)
    }

    pub fn read(&self, name: &str) -> Result<&str, Refused> {
        Ok(&self.files[Self::at(name)?])
    }

    pub fn write(&mut self, name: &str, content: String) -> Result<(), Refused> {
        let at = Self::at(name)?;
        if content.len() > MAX_FILE {
            return Err(too_long());
        }
        self.files[at] = content;
        Ok(())
    }

    pub fn edit(&mut self, name: &str, old: &str, new: &str) -> Result<(), Refused> {
        let text = &mut self.files[Self::at(name)?];
        if old.is_empty() {
            return Err("old_string 不能是空的；要写整个文件就写全文".into());
        }
        if old == new {
            return Err("old_string 和 new_string 一样，没有东西要换".into());
        }
        let at = match times(text, old) {
            (Some(at), 1) => at,
            (_, 0) => {
                return Err(
                    "没有换：old_string 在文件里出现了 0 次。要和文件里一字不差，包括空格和换行"
                        .into(),
                );
            }
            (_, n) => {
                let more = if n >= MANY { "至少 " } else { "" };
                return Err(format!(
                    "没有换：old_string 在文件里出现了 {more}{n} 次，要恰好一次。多带几行前后的内容"
                ));
            }
        };
        if text.len() - old.len() + new.len() > MAX_FILE {
            return Err(too_long());
        }
        text.replace_range(at..at + old.len(), new);
        Ok(())
    }

    /// 清单、例子现在读不出来的原因；能读就为空。
    pub fn unreadable(&self, name: &str) -> Option<String> {
        let text = self.read(name).ok()?;
        match name {
            SOURCE => text.trim().is_empty().then(|| format!("{SOURCE} 还是空的")),
            _ => json_of(name, text).err(),
        }
    }

    /// 变成和整份写时一样的输出，走同样的检查。`base` 里有、草稿里没有的例子就是去掉了。
    pub fn output(&self, base: Option<&Package>, message: String) -> Result<Output, Vec<String>> {
        let mut problems: Vec<_> = FILES.iter().filter_map(|f| self.unreadable(f)).collect();
        let [manifest, source, examples] = &self.files;
        let read = |name, text| json_of(name, text).unwrap_or(Value::Null);
        let manifest = read(MANIFEST, manifest);
        let examples = match read(EXAMPLES, examples) {
            Value::Array(all) => all,
            _ if !problems.is_empty() => vec![],
            _ => {
                problems.push(format!("{EXAMPLES} 要是一个 JSON 数组"));
                vec![]
            }
        };
        if problems.is_empty() && !manifest.is_object() {
            problems.push(format!("{MANIFEST} 要是一个 JSON 对象"));
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        let kept = |name: &str| examples.iter().any(|e| e["name"] == name);
        let removed_examples = (base.iter())
            .flat_map(|b| &b.examples)
            .filter(|e| !kept(&e.name))
            .map(|e| e.name.clone())
            .collect();
        Ok(Output {
            outcome: Outcome::App,
            message,
            manifest,
            source: source.clone(),
            examples,
            removed_examples,
            no_example_reason: None,
            model: None,
        })
    }
}

fn json_of(name: &str, text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Err(format!("{name} 还是空的"));
    }
    check_text(text, MAX_DEPTH).map_err(|e| format!("{name}：{e}"))?;
    serde_json::from_str(text).map_err(|e| format!("{name} 不是有效的 JSON：{e}"))
}

/// 第一次出现在哪里，一共几次。交叠着的也算：`aa` 在 `aaa` 里是两次。
fn times(text: &str, what: &str) -> (Option<usize>, usize) {
    let first = text.find(what);
    let step = what.chars().next().map_or(1, char::len_utf8);
    let (mut n, mut from) = (0, first);
    while let Some(at) = from {
        n += 1;
        if n == MANY {
            break;
        }
        let next = at + step;
        from = text[next..].find(what).map(|i| next + i);
    }
    (first, n)
}

/// 只交回要换的几段时，模型的一次回答。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pieces {
    outcome: Outcome,
    message: String,
    #[serde(default)]
    edits: Vec<Piece>,
}

/// 换一段（`old_string`、`new_string`），或写整个文件（`content`）。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Piece {
    file_path: String,
    #[serde(default)]
    old_string: Option<String>,
    #[serde(default)]
    new_string: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

impl Pieces {
    /// 按先后换。有一处换不成，就一处都不换。第二项是一共几处、几处没有换成。
    pub fn apply(
        self,
        draft: &mut Draft,
        base: Option<&Package>,
    ) -> (Result<Output, Vec<String>>, (usize, usize)) {
        let Self {
            outcome,
            message,
            edits,
        } = self;
        let all = edits.len();
        if outcome != Outcome::App {
            let said = Output {
                outcome,
                message,
                manifest: Value::Null,
                source: String::new(),
                examples: vec![],
                removed_examples: vec![],
                no_example_reason: None,
                model: None,
            };
            return (Ok(said), (all, 0));
        }
        if edits.is_empty() {
            return (Err(vec!["edits 是空的，什么也没有改".into()]), (0, 0));
        }
        let mut new = draft.clone();
        let mut problems = vec![];
        for (i, e) in edits.into_iter().enumerate() {
            let r = match (e.old_string, e.new_string, e.content) {
                (Some(old), Some(text), None) => new.edit(&e.file_path, &old, &text),
                (None, None, Some(text)) => new.write(&e.file_path, text),
                _ => Err("写 old_string 和 new_string，或只写 content".into()),
            };
            if let Err(why) = r {
                problems.push(format!("edits 的第 {} 处：{why}", i + 1));
            }
        }
        if !problems.is_empty() {
            let missed = problems.len();
            problems.push("这次的几处都没有换，草稿还是原来那样".into());
            return (Err(problems), (all, missed));
        }
        *draft = new;
        (draft.output(base, message), (all, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(source: &str) -> Draft {
        let mut d = Draft::default();
        d.write(SOURCE, source.into()).unwrap();
        d
    }

    #[test]
    fn a_piece_is_replaced_only_when_it_is_there_once() {
        let mut d = draft("let a = 1;\nlet b = 1;\n");
        d.edit(SOURCE, "a = 1", "a = $1\\n").unwrap();
        assert_eq!(d.read(SOURCE).unwrap(), "let a = $1\\n;\nlet b = 1;\n");
        for (old, new, want) in [
            ("let", "var", "2 次"),
            ("let  b", "x", "0 次"),
            ("let b = 1; ", "x", "0 次"),
            ("", "x", "不能是空的"),
            ("let b", "let b", "一样"),
        ] {
            let before = d.clone();
            let e = d.edit(SOURCE, old, new).unwrap_err();
            assert!(e.contains(want), "{e}");
            assert_eq!(d, before);
        }
        // 交叠着的也不止一次
        for (text, old, n) in [("aaa", "aa", 2), ("哈哈哈", "哈哈", 2), ("abab", "ab", 2)] {
            let e = draft(text).edit(SOURCE, old, "x").unwrap_err();
            assert!(e.contains(&format!("{n} 次")), "{e}");
        }
        let e = draft(&"a".repeat(5000)).edit(SOURCE, "a", "x").unwrap_err();
        assert!(e.contains("至少 100 次"), "{e}");
    }

    #[test]
    fn there_are_only_three_files_of_limited_size() {
        let mut d = Draft::default();
        for name in [
            "",
            "/etc/passwd",
            "../main.ts",
            "./main.ts",
            "MAIN.TS",
            "main.ts\0",
        ] {
            assert_eq!(d.read(name), Err(no_file()));
            assert_eq!(d.write(name, "x".into()), Err(no_file()));
            assert_eq!(d.edit(name, "a", "b"), Err(no_file()));
        }
        assert_eq!(d.write(SOURCE, "a".repeat(MAX_FILE + 1)), Err(too_long()));
        d.write(SOURCE, format!("!{}", "a".repeat(MAX_FILE - 1)))
            .unwrap();
        assert_eq!(d.edit(SOURCE, "!", "!!"), Err(too_long()));
    }

    #[test]
    fn unreadable_drafts_say_where() {
        let mut d = Draft::default();
        let p = d.output(None, "好".into()).unwrap_err();
        assert_eq!(p.len(), 3, "{p:?}");
        d.write(SOURCE, "x".into()).unwrap();
        d.write(MANIFEST, "{\n \"id\": \"a\",\n}".into()).unwrap();
        d.write(EXAMPLES, "{}".into()).unwrap();
        let p = d.output(None, "好".into()).unwrap_err();
        assert!(p.len() == 1 && p[0].contains("line 3"), "{p:?}");
        d.write(MANIFEST, "[]".into()).unwrap();
        let p = d.output(None, "好".into()).unwrap_err();
        assert!(p.iter().any(|p| p.contains("数组")), "{p:?}");
        d.write(EXAMPLES, "[]".into()).unwrap();
        let p = d.output(None, "好".into()).unwrap_err();
        assert!(p[0].contains("对象"), "{p:?}");
        // 太深的不会先变成对象
        d.write(EXAMPLES, "[".repeat(5000)).unwrap();
        assert!(d.unreadable(EXAMPLES).unwrap().contains("嵌套"));
    }

    #[test]
    fn pieces_are_all_or_nothing() {
        let pieces = |edits: Value| -> Pieces {
            serde_json::from_value(json!({"outcome": "app", "message": "改了", "edits": edits}))
                .unwrap()
        };
        let mut d = draft("a b");
        d.write(MANIFEST, "{}".into()).unwrap();
        d.write(EXAMPLES, "[]".into()).unwrap();
        let before = d.clone();
        let one = json!({"file_path": SOURCE, "old_string": "a", "new_string": "c"});
        let (r, n) = pieces(json!([one, one])).apply(&mut d, None);
        assert!(r.unwrap_err()[0].contains("第 2 处"));
        assert_eq!((n, &d), ((2, 1), &before));
        // 后面的照着前面换过的
        let two = json!({"file_path": SOURCE, "old_string": "c b", "new_string": "d"});
        let (r, n) = pieces(json!([one, two])).apply(&mut d, None);
        assert_eq!((r.unwrap().source.as_str(), n), ("d", (2, 0)));
        let both =
            json!({"file_path": SOURCE, "old_string": "d", "new_string": "e", "content": "f"});
        assert!(pieces(json!([both])).apply(&mut d, None).0.is_err());
        assert!(pieces(json!([])).apply(&mut d, None).0.is_err());
        let whole = json!({"file_path": SOURCE, "content": "f"});
        assert!(pieces(json!([whole])).apply(&mut d, None).0.is_ok());
        assert_eq!(d.read(SOURCE).unwrap(), "f");
    }
}
