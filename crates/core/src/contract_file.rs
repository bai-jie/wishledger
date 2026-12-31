//! 约定文件：一种能力的格式、意思和例子。应用包里带着用到的和实现的全文。
//!
//! 身份是内容：按 RFC 8785 写成唯一的 JSON（含说明和例子）再算 SHA-256，配对只看它；名字给人和模型看。
//! 程序附带的约定列表见 `Catalog`。

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, OnceLock},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    bounds::check_value,
    capability::{self, check_schema, to_value},
    manifest::{check_label, is_dotted},
};

/// 一份约定最大多少字节（写成唯一的 JSON 之后）。
pub const MAX_CONTRACT: usize = 64 << 10;
const MAX_NOTES: usize = 20;
const MAX_EXAMPLES: usize = 20;
/// 应用目录里放约定的文件夹。
pub const DIR: &str = "contracts";

/// 约定文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContractFile {
    /// 名字，如 `docx.text@1`；改了格式就换号
    pub id: String,
    /// 短名字，如“把 Word 变成文字”
    pub title: String,
    /// 给人看的说明，写格式里看不出的规定
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// 请求参数的 JSON Schema，每个字段都要有 title 和 description
    pub request: Value,
    /// 回复的 JSON Schema，每个字段都要有 title 和 description
    pub reply: Value,
    /// 安装实现它的应用时照着跑，回复要完全一样
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<ContractExample>,
    /// 没有唯一答案的能力（如看图识字）：例子的回复只核对格式
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any_answer: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContractExample {
    pub name: String,
    pub request: Value,
    pub reply: Value,
}

/// “名字.操作@数字”：应用实现的能力的名字，和事件、内置能力的区别就在号。
pub fn is_versioned(name: &str) -> bool {
    let Some((base, n)) = name.split_once('@') else {
        return false;
    };
    let number = !n.is_empty()
        && n.len() <= 4
        && !n.starts_with('0')
        && n.bytes().all(|b| b.is_ascii_digit());
    let ns = base.split('.').next().unwrap_or("");
    is_dotted(base) && number && !capability::RESERVED.contains(&ns)
}

/// 用来说明名字要怎样写。
pub const NAME_RULE: &str = "要写成“名字.操作@数字”，如 docx.text@1，且第一段不能是内置能力用的";

/// 按 ECMAScript 写数字：RFC 8785 要求这样。
fn number(f: f64) -> String {
    if f == 0.0 {
        return "0".into();
    }
    let text = format!("{:e}", f.abs());
    let (digits, exp) = text.split_once('e').unwrap_or((&text, "0"));
    let digits = digits.replace('.', "");
    let point = exp.parse::<i32>().unwrap_or_default() + 1;
    let len = digits.len() as i32;
    let zeros = |n: i32| "0".repeat(n.max(0) as usize);
    let out = if len <= point && point <= 21 {
        format!("{digits}{}", zeros(point - len))
    } else if 0 < point && point <= 21 {
        let (a, b) = digits.split_at(point as usize);
        format!("{a}.{b}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", zeros(-point))
    } else {
        let (a, b) = digits.split_at(1);
        let dot = if b.is_empty() { "" } else { "." };
        let sign = if point > 0 { "+" } else { "-" };
        format!("{a}{dot}{b}e{sign}{}", (point - 1).abs())
    };
    match f < 0.0 {
        true => format!("-{out}"),
        false => out,
    }
}

/// 唯一的写法（RFC 8785）。
pub fn canonical(v: &Value) -> String {
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Number(n) => out.push_str(&number(n.as_f64().unwrap_or_default())),
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(x, out);
                }
                out.push(']');
            }
            Value::Object(o) => {
                let mut all: Vec<_> = o.iter().collect();
                all.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                out.push('{');
                for (i, (k, x)) in all.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(k.as_str()).to_string());
                    out.push(':');
                    write(x, out);
                }
                out.push('}');
            }
            // serde_json 写文字、布尔和 null 的办法和标准一样
            v => out.push_str(&v.to_string()),
        }
    }
    let mut out = String::new();
    write(v, &mut out);
    out
}

/// 比 2^53 大的整数写不成唯一的 JSON。
fn exact_numbers(v: &Value) -> bool {
    const MAX: u64 = 1 << 53;
    match v {
        Value::Number(n) => match (n.as_u64(), n.as_i64()) {
            (Some(u), _) => u <= MAX,
            (_, Some(i)) => i.unsigned_abs() <= MAX,
            _ => true,
        },
        Value::Array(a) => a.iter().all(exact_numbers),
        Value::Object(o) => o.values().all(exact_numbers),
        _ => true,
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// 给人看的文字：要写，限长，没有控制字符。
fn text(what: &str, s: Option<&str>, max: usize) -> Result<(), String> {
    match s.map(str::trim) {
        None | Some("") => Err(format!("{what}没有写")),
        Some(s) => check_label(what, s, max),
    }
}

/// 每个字段都有说明；`contentEncoding` 和 `unrecorded` 只写在一定起作用的位置。
/// `marks`：从最外面只经过 `properties`、`items` 到得了这里。
fn check_format(s: &Value, at: &str, marks: bool) -> Result<(), String> {
    let Some(o) = s.as_object() else {
        return Ok(());
    };
    for k in ["contentEncoding", "unrecorded"] {
        let Some(v) = o.get(k) else {
            continue;
        };
        if !marks || at.is_empty() {
            return Err(format!("{at} 的 {k} 只能直接写在字段上"));
        }
        let good = match k {
            "unrecorded" => *v == true,
            _ => v == "base64" && o.get("type").is_some_and(|t| t == "string"),
        };
        if !good {
            return Err(format!(
                "{at} 的 {k} 写得不对：unrecorded 只能写 true，contentEncoding 只能给文字写 base64"
            ));
        }
    }
    if let Some(all) = o.get("properties").and_then(Value::as_object) {
        for (name, p) in all {
            check_label("字段的名字", name, 64)?;
            let at = match at.is_empty() {
                true => name.clone(),
                false => format!("{at}.{name}"),
            };
            text(&format!("字段 {at} 的 title"), p["title"].as_str(), 40)?;
            let what = format!("字段 {at} 的 description");
            text(&what, p["description"].as_str(), 300)?;
            check_format(p, &at, marks)?;
        }
    }
    let inside = |k: &str| match at.is_empty() {
        true => k.to_string(),
        false => format!("{at} 的 {k}"),
    };
    for (k, v) in o {
        match (k.as_str(), v) {
            ("items", v) => check_format(v, &inside("每一项"), marks)?,
            ("allOf" | "anyOf" | "oneOf" | "prefixItems", Value::Array(a)) => {
                for x in a {
                    check_format(x, &inside(k), false)?;
                }
            }
            (
                "$defs" | "definitions" | "patternProperties" | "dependentSchemas",
                Value::Object(m),
            ) => {
                for x in m.values() {
                    check_format(x, &inside(k), false)?;
                }
            }
            (
                "additionalProperties"
                | "unevaluatedProperties"
                | "unevaluatedItems"
                | "not"
                | "if"
                | "then"
                | "else"
                | "contains"
                | "propertyNames"
                | "contentSchema",
                v,
            ) => check_format(v, &inside(k), false)?,
            _ => {}
        }
    }
    Ok(())
}

impl ContractFile {
    /// 写成唯一的 JSON。
    pub fn canonical(&self) -> String {
        canonical(&to_value(self))
    }

    pub fn sha256(&self) -> String {
        hex(&Sha256::digest(self.canonical().as_bytes()))
    }

    /// 内容合不合格；`name` 是包里给它的名字。
    pub fn check(&self, name: &str) -> Result<(), String> {
        let wrong = |m: String| format!("约定 {name}：{m}");
        if !is_versioned(name) {
            return Err(format!("约定的名字 {name:?} 不合格：{NAME_RULE}"));
        }
        if self.id != name {
            return Err(wrong(format!("里面的 id 是 {:?}，和名字对不上", self.id)));
        }
        self.check_inside().map_err(wrong)
    }

    fn check_inside(&self) -> Result<(), String> {
        let all = to_value(self);
        check_value(&all)?;
        if !exact_numbers(&all) {
            return Err("里面有大于 2^53 的整数，不同的程序会读成不同的数".into());
        }
        if self.canonical().len() > MAX_CONTRACT {
            return Err(format!("超过 {} KB", MAX_CONTRACT >> 10));
        }
        text("title ", Some(&self.title), 40)?;
        if self.notes.len() > MAX_NOTES {
            return Err(format!("说明超过 {MAX_NOTES} 条"));
        }
        for n in &self.notes {
            text("说明", Some(n), 300)?;
        }
        if self.examples.len() > MAX_EXAMPLES {
            return Err(format!("例子超过 {MAX_EXAMPLES} 个"));
        }
        for (what, schema, reply) in [("请求", &self.request, false), ("回复", &self.reply, true)]
        {
            let bad = || format!("{what}的格式不是有效的 JSON Schema");
            if !(schema.is_object() || schema.is_boolean()) {
                return Err(bad());
            }
            let v = jsonschema::validator_for(schema).map_err(|_| bad())?;
            check_format(schema, "", true).map_err(|m| format!("{what}的格式里，{m}"))?;
            for e in &self.examples {
                text("例子的名字", Some(&e.name), 100)?;
                let value = if reply { &e.reply } else { &e.request };
                check_schema(&v, value, what)
                    .map_err(|m| format!("例子“{}”：{}", e.name, m.message))?;
            }
        }
        Ok(())
    }
}

/// 应用包里的一份约定，连同校验和、是不是 wishledger 定的。
#[derive(Debug, Clone, PartialEq)]
pub struct Agreed {
    pub file: ContractFile,
    pub sha256: String,
    /// 校验和在程序附带的列表里
    pub ours: bool,
    /// 名字和 wishledger 定的一份相同，内容不同
    pub clash: bool,
}

impl Agreed {
    /// 给用户看的短名字。应用自己定的要说明是它自己说的。
    pub fn title(&self) -> String {
        match self.ours {
            true => self.file.title.clone(),
            false => format!("它自己说是：{}", self.file.title),
        }
    }

    /// 谁定的。校验和证明不了别的作者是谁：有实现就写实现者 `app`，没有就写请求方。
    pub fn set_by(&self, app: &str) -> String {
        match self.ours {
            true => "wishledger".into(),
            false => format!("“{app}”这个应用自己"),
        }
    }

    /// “wishledger 定的”“‘记账’这个应用自己定的”。
    pub fn by(&self, app: &str) -> String {
        let space = if self.ours { " " } else { "" };
        format!("{}{space}定的", self.set_by(app))
    }
}

/// 名字 → 约定。
pub type Contracts = BTreeMap<String, Arc<Agreed>>;

/// 能力列表：约定，和实现它们的应用（现在还没有）。附带的和以后用户填网址的用同一种格式。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    pub format: u32,
    pub name: String,
    pub contracts: BTreeMap<String, Listed>,
    #[serde(default)]
    pub apps: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    pub file: String,
    pub sha256: String,
}

/// 程序附带的约定：谁都可以照着实现，不表示实现它的应用可信。已经公布的不能改，要改就换号。
#[derive(Debug, Clone, Default)]
pub struct Catalog(BTreeMap<String, Arc<Agreed>>);

/// 列表里 `file` 对应的内容。加一份约定：放进 `catalog/contracts/`，在这里和 `list.json` 各加一行。
const FILES: &[(&str, &str)] = &[
    (
        "contracts/docx.text@1.json",
        include_str!("../catalog/contracts/docx.text@1.json"),
    ),
    (
        "contracts/message.send@1.json",
        include_str!("../catalog/contracts/message.send@1.json"),
    ),
    (
        "contracts/pdf.text@1.json",
        include_str!("../catalog/contracts/pdf.text@1.json"),
    ),
    (
        "contracts/xlsx.cells@1.json",
        include_str!("../catalog/contracts/xlsx.cells@1.json"),
    ),
];

impl Catalog {
    pub fn new(list: &List, files: &[(&str, &str)]) -> Result<Self, String> {
        if list.format != 1 {
            return Err(format!("不认识的列表格式 {}", list.format));
        }
        let mut out = BTreeMap::new();
        for (name, l) in &list.contracts {
            let (_, text) = (files.iter())
                .find(|(f, _)| *f == l.file)
                .ok_or(format!("列表里的 {} 不在程序里", l.file))?;
            let file: ContractFile =
                serde_json::from_str(text).map_err(|e| format!("{} 格式不对：{e}", l.file))?;
            file.check(name)?;
            let sha256 = file.sha256();
            if sha256 != l.sha256 {
                return Err(format!("{name} 的内容变了（现在是 {sha256}），要改就换号"));
            }
            let one = Agreed {
                file,
                sha256,
                ours: true,
                clash: false,
            };
            out.insert(name.clone(), Arc::new(one));
        }
        Ok(Self(out))
    }

    /// 附带的。测试保证读得出来；万一读不出来，就当作没有：宁可多记账。
    pub fn bundled() -> &'static Arc<Self> {
        static ALL: OnceLock<Arc<Catalog>> = OnceLock::new();
        ALL.get_or_init(|| Arc::new(bundled().unwrap_or_default()))
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Agreed>> {
        self.0.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    /// 算出校验和，看是不是 wishledger 定的。
    pub fn agreed(&self, file: ContractFile) -> Arc<Agreed> {
        let sha256 = file.sha256();
        match self.0.get(&file.id) {
            Some(a) if a.sha256 == sha256 => a.clone(),
            other => Arc::new(Agreed {
                file,
                sha256,
                ours: false,
                clash: other.is_some(),
            }),
        }
    }

    pub fn all(&self, files: &BTreeMap<String, ContractFile>) -> Contracts {
        (files.iter())
            .map(|(k, f)| (k.clone(), self.agreed(f.clone())))
            .collect()
    }
}

fn bundled() -> Result<Catalog, String> {
    let list = include_str!("../catalog/list.json");
    let list = serde_json::from_str(list).map_err(|e| format!("附带的列表格式不对：{e}"))?;
    Catalog::new(&list, FILES)
}

/// 应用目录 `contracts/` 里的约定，每个文件一份，名字就是文件名。
pub fn read_dir(dir: &Path) -> Result<BTreeMap<String, ContractFile>, String> {
    let dir = dir.join(DIR);
    let mut out = BTreeMap::new();
    let all = match std::fs::read_dir(&dir) {
        Ok(all) => all,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("读不了 {}：{e}", dir.display())),
    };
    for f in all {
        let path = f
            .map_err(|e| format!("读不了 {}：{e}", dir.display()))?
            .path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let Some(name) = name.strip_suffix(".json") else {
            continue;
        };
        let wrong = |e: &dyn std::fmt::Display| format!("读不了 {}：{e}", path.display());
        let size = std::fs::metadata(&path).map_err(|e| wrong(&e))?.len();
        // 换行和缩进不算在约定的大小里
        if size > 4 * MAX_CONTRACT as u64 {
            return Err(wrong(&"太大"));
        }
        let text = std::fs::read_to_string(&path).map_err(|e| wrong(&e))?;
        let file =
            serde_json::from_str(&text).map_err(|e| format!("{} 格式不对：{e}", path.display()))?;
        out.insert(name.into(), file);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 附带的列表读得出来，内容没有变过，也没有多余的文件。
    #[test]
    fn bundled_contracts_are_unchanged() {
        let all = bundled().unwrap();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/contracts");
        let files = std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0);
        assert_eq!(all.0.len(), files);
        assert_eq!(FILES.len(), files);
    }

    #[test]
    fn numbers_follow_ecmascript() {
        // RFC 8785 附录 B 的一部分
        for (f, want) in [
            (0.0, "0"),
            (-0.0, "0"),
            (5e-324, "5e-324"),
            (-5e-324, "-5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (9007199254740992.0, "9007199254740992"),
            (295147905179352830000.0, "295147905179352830000"),
            (9.999999999999997e22, "9.999999999999997e+22"),
            (1e23, "1e+23"),
            (1e21, "1e+21"),
            (999999999999999900000.0, "999999999999999900000"),
            (0.000001, "0.000001"),
            (9.999999999999997e-7, "9.999999999999997e-7"),
            (333333333.33333325, "333333333.33333325"),
            (4.5, "4.5"),
            (100.0, "100"),
        ] {
            assert_eq!(number(f), want);
        }
    }

    #[test]
    fn canonical_json_is_unique() {
        // RFC 8785 第 3.2.2、3.2.3 节的例子
        let v: Value = serde_json::from_str(
            r#"{"numbers": [333333333.33333329, 1E30, 4.50, 2e-3, 0.000000000000000000000000001],
                "string": "\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/",
                "literals": [null, true, false]}"#,
        )
        .unwrap();
        assert_eq!(
            canonical(&v),
            "{\"literals\":[null,true,false],\"numbers\":[333333333.3333333,1e+30,4.5,0.002,1e-27],\
             \"string\":\"€$\\u000f\\nA'B\\\"\\\\\\\\\\\"/\"}"
        );
        // 按 UTF-16 排，不是按 UTF-8：U+1F600 在 U+FB33 前面
        let v = json!({"\u{fb33}": 1, "\u{1f600}": 2, "€": 3, "1": 4, "\r": 5});
        assert_eq!(
            canonical(&v),
            "{\"\\r\":5,\"1\":4,\"€\":3,\"\u{1f600}\":2,\"\u{fb33}\":1}"
        );
    }

    fn file(change: Value) -> ContractFile {
        let mut v = json!({
            "id": "a.b@1", "title": "测试", "notes": ["说明"],
            "request": {"type": "object", "properties": {
                "n": {"type": "integer", "title": "数", "description": "一个数"}}},
            "reply": {"type": "object"},
            "examples": [{"name": "一", "request": {"n": 1}, "reply": {}}],
        });
        for (k, x) in change.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn identity_is_the_whole_content() {
        let a = file(json!({}));
        a.check("a.b@1").unwrap();
        assert_eq!(a.sha256().len(), 64);
        // 键的顺序不算，说明、例子都算
        let again: ContractFile = serde_json::from_str(&a.canonical()).unwrap();
        assert_eq!(again.sha256(), a.sha256());
        for change in [
            json!({"title": "测试 "}),
            json!({"notes": []}),
            json!({"examples": []}),
            json!({"any_answer": true}),
        ] {
            assert_ne!(file(change).sha256(), a.sha256());
        }
    }

    #[test]
    fn bad_contracts_are_refused() {
        let field = |f: Value| json!({"request": {"type": "object", "properties": {"n": f}}, "examples": []});
        let good = json!({"type": "string", "title": "文件", "description": "内容", "contentEncoding": "base64", "unrecorded": true});
        file(field(good)).check("a.b@1").unwrap();
        for (change, want) in [
            (json!({"title": ""}), "没有写"),
            (json!({"title": "两\n行"}), "控制字符"),
            (json!({"id": "a.b@2"}), "对不上"),
            (json!({"request": {"type": "nothing"}}), "JSON Schema"),
            (json!({"request": 1}), "JSON Schema"),
            (
                field(json!({"type": "string", "title": "文件"})),
                "n 的 description没有写",
            ),
            (
                field(json!({"type": "string", "description": "内容"})),
                "n 的 title没有写",
            ),
            (field(json!(true)), "没有写"),
            (
                field(json!({"title": "一", "description": "二", "unrecorded": false})),
                "unrecorded",
            ),
            (
                field(json!({"title": "一", "description": "二", "contentEncoding": "base64"})),
                "contentEncoding",
            ),
            (
                field(
                    json!({"title": "一", "description": "二", "anyOf": [{"type": "string", "unrecorded": true}]}),
                ),
                "直接写在字段上",
            ),
            (json!({"reply": {"unrecorded": true}}), "直接写在字段上"),
            (
                json!({"examples": [{"name": "一", "request": {"n": "x"}, "reply": {}}]}),
                "例子“一”",
            ),
            (
                json!({"examples": [{"name": "一", "request": {"n": 9007199254740993u64}, "reply": {}}]}),
                "2^53",
            ),
            (
                json!({"notes": vec!["长".repeat(300); 20], "examples": (0..20).map(|i| json!({"name": i.to_string(), "request": {}, "reply": {"x": "长".repeat(1000)}})).collect::<Vec<_>>()}),
                "超过 64 KB",
            ),
        ] {
            let e = file(change.clone()).check("a.b@1").unwrap_err();
            assert!(e.contains(want), "{change} → {e}");
        }
        for name in [
            "a.b",
            "a.b@",
            "a.b@0",
            "a.b@01",
            "a.b@12345",
            "a@1",
            "fs.read@1",
            "a.b@x",
            "A.b@1",
            "a.b@1@2",
        ] {
            assert!(!is_versioned(name), "{name}");
        }
        assert!(is_versioned("docx.text@12"));
    }
}
