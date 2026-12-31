//! 说明书先给目录、用到再查：循环里的 `guide` 工具。只有我们自己写的说明、由程序生成的类型、
//! 和随程序附带的应用的代码；不联网，查不到用户的东西。

use std::{collections::BTreeSet, fmt::Write};

use super::prompt::{PERMISSIONS, RULES, samples_of, show_package, with_heic};
use crate::{
    bundled,
    capability::schema_of,
    codegen,
    contract_file::ContractFile,
    manifest::{Example, Manifest},
};

/// 一直给的几节，别的写进目录。
const ALWAYS: &[&str] = &["应用怎样工作", "规则", "例子"];

/// 目录：哪一节、什么时候要查、连着给哪些类型。
const SECTIONS: &[(&str, &str, &[&str])] = &[
    (
        "自己的界面",
        "应用有界面时必查：怎样写 view 和 act、存数据、用哪些部件、怎样好看；还有怎样用 llm.ask 问模型",
        &["ui", "llm"],
    ),
    (
        "读文件",
        "看文件夹里文本文件的内容；只看名称、大小、时间也在这里",
        &["fs"],
    ),
    ("写文件", "把结果存成用户文件夹里的文件", &["fs"]),
    (
        "复制、清理、找重复",
        "备份、移到回收站、找内容一样的文件",
        &["fs"],
    ),
    ("有新文件时运行", "“下载完就整理”这类", &["fs"]),
    (
        "当场选一个文件",
        "用户每次自己挑一个文件或拍一张照片来看",
        &["fs", "ui"],
    ),
    (
        "读 Word、Excel 和 PDF",
        "docx、xlsx、pdf 里的文字和表格",
        &["fs"],
    ),
    ("看图片", "让模型看照片、截图、扫描件", &["fs", "llm"]),
    ("在界面里显示图片", "相册、收据原图这类", &["fs", "ui"]),
    ("读邮件", "看收到的邮件，来了新邮件就运行", &["mail"]),
    ("到时刻提醒", "时刻由用户在界面里定的提醒", &["remind"]),
    ("看这台机器", "磁盘剩多少、内存、负载、电量", &["sys"]),
    ("连别的设备", "连到用户另一台设备上的端口", &["port"]),
    ("和模型对话", "一句接一句地聊", &["llm", "ui"]),
    (
        "从别的 app 分享进来",
        "手机上把网址、文字、图片分享给应用",
        &[],
    ),
    ("二维码", "让别的手机扫一下", &[]),
    ("画布", "拖动、绘画、小游戏、部件里没有的图", &["canvas"]),
    ("用密钥", "要 API key、访问令牌的接口", &["net"]),
    ("发消息到 Discord、飞书", "发到群里、频道里", &[]),
    (
        "往网站提交",
        "往网站写内容（POST 等）；怎样限定只提交什么、只读哪些地址；用到时才问的可选权限",
        &["net"],
    ),
];

/// 读网页太常用，也太短，不单独成一节。
const NET: (&str, &str) = ("读网页和接口", "net.get 的类型，和几个完整的样例");

const APP: &str = "应用 ";
/// 附带的应用，代码再长就不列：看一次就太贵了。
const MAX_APP: usize = 30_000;
/// 一次最多给多少字，全是我们自己写的。
const MAX_LOOK: usize = 60_000;

pub struct Guide {
    always: String,
    entries: Vec<Entry>,
    /// 类型的名字 → 声明
    types: Vec<(&'static str, String)>,
}

struct Entry {
    name: String,
    about: String,
    text: String,
    types: &'static [&'static str],
}

fn section(title: &str) -> Option<&'static str> {
    let from = RULES.find(&format!("## {title}\n"))?;
    let rest = &RULES[from..];
    let to = rest[3..].find("\n## ").map_or(rest.len(), |n| n + 4);
    Some(&rest[..to])
}

/// 从声明里拿走一段，到 `to` 为止；`with`：连它一起拿走。
fn cut(text: &mut String, from: &str, to: &str, with: bool) -> Option<String> {
    let a = text.find(from)?;
    let b = a + text[a..].find(to)? + if with { to.len() } else { 0 };
    Some(text.drain(a..b).collect())
}

impl Guide {
    pub fn new(contracts: &[&ContractFile]) -> Self {
        let mut all = codegen::typescript_with(contracts);
        let mut types = vec![];
        for name in ["fs", "sys", "remind", "port", "net", "mail", "llm"] {
            let head = format!("declare namespace {name} {{");
            // 声明到顶格的 } 为止
            types.extend(cut(&mut all, &head, "\n}\n", true).map(|t| (name, t)));
        }
        let canvas = include_str!("../ui/canvas_js/canvas.d.ts");
        let head = canvas.lines().next().unwrap_or_default();
        let after = "/** 写法：export async function view(";
        if let Some(t) = cut(&mut all, head, after, false) {
            types.push(("canvas", t));
        }
        if let Some(t) = cut(
            &mut all,
            "/** 用户填的内容不对时在 act 里抛出",
            after,
            false,
        ) {
            types.push(("ui", t));
        }
        let mut entries: Vec<_> = (SECTIONS.iter())
            .filter_map(|(title, about, types)| {
                Some(Entry {
                    name: (*title).into(),
                    about: (*about).into(),
                    text: with_heic(section(title)?),
                    types,
                })
            })
            .collect();
        entries.push(Entry {
            name: NET.0.into(),
            about: NET.1.into(),
            text: samples_of(&["page-watch", "page-digest"]),
            types: &["net"],
        });
        for p in bundled::packages().iter().filter(|p| !p.manifest.is_pure()) {
            let text = show_package(p);
            if text.chars().count() <= MAX_APP {
                entries.push(Entry {
                    name: format!("{APP}{}", p.manifest.name),
                    about: p.manifest.description.clone(),
                    text,
                    types: &[],
                });
            }
        }
        let mut always = String::new();
        for t in ALWAYS {
            always += section(t).unwrap_or_default();
            always.push('\n');
        }
        let _ = write!(
            always,
            "## 目录\n\n下面这些没有给全文。写之前先想好会用到哪几项，用 `guide` 一次查齐；没查过的不要凭印象写。用不到的不查。\n\n"
        );
        for e in entries.iter().filter(|e| !e.name.starts_with(APP)) {
            let _ = writeln!(always, "- {}：{}", e.name, e.about);
        }
        always += "\n附带的应用的完整代码，和要做的很像时可以查一个来参考，不要照搬用不上的：\n\n";
        for e in entries.iter().filter(|e| e.name.starts_with(APP)) {
            let _ = writeln!(always, "- {}：{}", e.name, e.about);
        }
        let _ = write!(
            always,
            "\n## 一直能用的能力和类型（main.ts 里可以直接用，不用 import）\n\n别的能力的类型和目录里的说明一起给。\n\n\
             ```ts\n{all}```\n\n{PERMISSIONS}\n\n\
             ## 清单的 JSON Schema\n\n{}\n\n## 例子的 JSON Schema\n\n{}\n\n",
            schema_of::<Manifest>(),
            schema_of::<Vec<Example>>(),
        );
        Self {
            always,
            entries,
            types,
        }
    }

    /// 一直给的那部分，和目录。
    pub fn always(&self) -> &str {
        &self.always
    }

    /// 查几项。`given` 是这次许愿里已经给过的，不再给一遍。
    pub fn look(&self, names: &[String], given: &mut BTreeSet<String>) -> Result<String, String> {
        let mut out = String::new();
        for n in names {
            let n = n.trim();
            let Some(e) = self.entries.iter().find(|e| e.name == n) else {
                return Err("目录里没有其中一项，这次都没有给。名字要照抄目录里的".into());
            };
            let mut parts = vec![(e.name.as_str(), e.text.clone())];
            for t in e.types {
                let text = self.types.iter().find(|(k, _)| k == t);
                parts.extend(text.map(|(k, t)| (*k, format!("相关的类型：\n\n```ts\n{t}```\n"))));
            }
            for (key, text) in parts {
                if given.contains(key) {
                    if key == e.name {
                        let _ = writeln!(out, "“{key}”前面给过了。\n");
                    }
                    continue;
                }
                if out.len() + text.len() > MAX_LOOK * 3 {
                    out += "后面的放不下，再查一次。\n";
                    return Ok(out);
                }
                given.insert(key.into());
                out += &text;
                out.push('\n');
            }
        }
        match out.is_empty() {
            true => Err("names 是空的".into()),
            false => Ok(out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::prompt::COMMON, *};
    use crate::contract_file::Catalog;

    fn guide() -> Guide {
        let known = Catalog::bundled();
        let all: Vec<_> = (known.names())
            .filter_map(|n| Some(&known.get(n)?.file))
            .collect();
        Guide::new(&all)
    }

    /// 规则里的每一节，要么一直给，要么在目录里。
    #[test]
    fn nothing_is_left_out() {
        let g = guide();
        let common = &RULES[RULES.find(COMMON).unwrap()..];
        for l in common.lines().filter_map(|l| l.strip_prefix("## ")) {
            let listed = SECTIONS.iter().any(|(t, ..)| *t == l);
            assert!(ALWAYS.contains(&l) != listed, "{l}");
        }
        assert_eq!(
            g.entries
                .iter()
                .filter(|e| !e.name.starts_with(APP))
                .count(),
            SECTIONS.len() + 1
        );
        // 目录里提到的类型都有，合起来和全文一样多
        for (.., types) in SECTIONS {
            for t in *types {
                assert!(g.types.iter().any(|(k, _)| k == t), "{t}");
            }
        }
        for (name, t) in &g.types {
            assert!(
                SECTIONS.iter().any(|(.., all)| all.contains(name)),
                "{name}"
            );
            assert!(!g.always.contains(t.lines().next().unwrap()), "{name}");
            assert_eq!(t.matches('{').count(), t.matches('}').count(), "{name}");
        }
        let types: usize = g.types.iter().map(|(_, t)| t.len()).sum();
        assert!(types > 20_000);
        for has in [
            "declare namespace state",
            "type Message",
            "type Actor",
            "type ViewFunction",
        ] {
            assert!(g.always.contains(has), "{has}");
        }
    }

    #[test]
    fn looking_gives_each_thing_once() {
        let g = guide();
        let mut given = BTreeSet::new();
        let names = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let a = g.look(&names(&["读文件", "写文件"]), &mut given).unwrap();
        assert!(a.contains("## 读文件") && a.contains("## 写文件"));
        assert_eq!(a.matches("declare namespace fs").count(), 1);
        let a = g.look(&names(&["看图片", "读文件"]), &mut given).unwrap();
        assert!(!a.contains("namespace fs") && a.contains("namespace llm"));
        assert!(a.contains("“读文件”前面给过了"));
        let a = g.look(&names(&["应用 待办"]), &mut given).unwrap();
        assert!(a.contains("export async function act"));
        // 用户的东西、路径都查不到
        for bad in ["", "/etc/passwd", "应用 我的"] {
            assert!(g.look(&names(&[bad]), &mut given).is_err());
        }
        assert!(g.look(&[], &mut given).is_err());
    }
}
