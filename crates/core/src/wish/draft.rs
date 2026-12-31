//! 草稿：许愿时模型正在改的清单、代码和例子，每次改动后存进账本的
//! `wish_drafts` 表，中途被停掉也还在；做好了、内容删了、应用卸载了、许愿记录没了就一起删。
//! 只有三个固定的名字，不是真的文件。换一段时原文要恰好出现一次，系统不猜最像的地方。

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::prompt::{Outcome, Output};
use crate::{
    bounds::{MAX_DEPTH, MAX_DRAFT_FILE as MAX_FILE, MAX_DRAFTS, check_text},
    capability::to_value,
    ledger::DbResult,
    manifest::Package,
};

pub(crate) const MANIFEST: &str = "manifest.json";
pub(crate) const SOURCE: &str = "main.ts";
pub(crate) const EXAMPLES: &str = "examples.json";
pub(super) const FILES: [&str; 3] = [MANIFEST, SOURCE, EXAMPLES];

/// 出现了很多次时，数到这里为止。
const MANY: usize = 100;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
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

/// 存下来，盖掉这次许愿上一份。许愿记录没了、内容删了、应用卸载了的不存。
pub(super) fn save(tx: &Transaction, wish: i64, d: &Draft, steady: i64) -> DbResult<()> {
    let body = to_value(d).to_string();
    tx.execute(
        "INSERT OR REPLACE INTO wish_drafts(wish, time, body) VALUES(?1, ?2, ?3)",
        params![wish, steady, body],
    )?;
    forget_gone(tx)?;
    // 很久以前停下的不留；正在写的不算旧
    tx.execute(
        "DELETE FROM wish_drafts WHERE wish <> ?1 AND wish NOT IN (
           SELECT wish FROM wish_drafts ORDER BY wish = ?1 DESC, time DESC, wish DESC LIMIT ?2)
         AND NOT EXISTS(SELECT 1 FROM wishes
           WHERE id = wish AND json_extract(body, '$.status') = 'working')",
        params![wish, MAX_DRAFTS as i64],
    )?;
    Ok(())
}

/// 存着的不可信：太大、读不出来的当作没有。里面不管写了什么，仍要从头检查。
pub(super) fn load(tx: &Transaction, wish: i64) -> DbResult<Option<Draft>> {
    let body: Option<String> = tx
        .query_row(
            "SELECT body FROM wish_drafts WHERE wish = ?1",
            [wish],
            |r| r.get(0),
        )
        .optional()?;
    Ok(body
        .and_then(|b| serde_json::from_str(&b).ok())
        .filter(|d: &Draft| d.files.iter().all(|f| f.len() <= MAX_FILE)))
}

pub(super) fn remove(tx: &Transaction, wish: i64) -> DbResult<()> {
    tx.execute("DELETE FROM wish_drafts WHERE wish = ?1", [wish])?;
    Ok(())
}

/// 许愿记录没了、内容删了、应用卸载了的，草稿也不要。在改 `wishes` 的同一个事务里调用。
pub(crate) fn forget_gone(tx: &Transaction) -> DbResult<()> {
    tx.execute(
        "DELETE FROM wish_drafts WHERE NOT EXISTS(SELECT 1 FROM wishes
           WHERE id = wish AND NOT json_extract(wishes.body, '$.erased')
             AND json_extract(wishes.body, '$.uninstalled') IS NULL)",
        [],
    )?;
    Ok(())
}

/// 内容过了保留时间：写到一半的也是内容。
pub(crate) fn forget_before(tx: &Transaction, steady: i64) -> DbResult<()> {
    tx.execute("DELETE FROM wish_drafts WHERE time < ?1", [steady])?;
    Ok(())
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

    pub fn source(&self) -> &str {
        &self.files[1]
    }

    /// 写了多少，说给用户听。
    pub fn spoken(&self) -> String {
        let lines = self.source().lines().count();
        let examples = match serde_json::from_str(&self.files[2]) {
            Ok(Value::Array(all)) if !all.is_empty() => format!("、{} 个例子", all.len()),
            _ => String::new(),
        };
        let what = match (lines, examples.as_str()) {
            (0, "") => "清单".into(),
            _ => format!("代码 {lines} 行{examples}"),
        };
        format!("写到一半的还留着：{what}。没有装上，再试就从这里接着改")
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
}
