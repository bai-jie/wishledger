//! 照着约定看一次请求实际交出、拿回的内容：哪些不记账，待批准时怎样给用户看。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    builtin::{changes::sha256, encoding},
    capability::check_schema,
    contract_file::Agreed,
};

/// 标准的 base64，末尾要补 `=`；有别的字符（如换行）就不算。
pub(crate) fn unbase64(s: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| {
        Some(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    };
    let b = s.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let end = b.iter().rposition(|c| *c != b'=').map_or(0, |i| i + 1);
    if b.len() - end > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(end / 4 * 3 + 2);
    for part in b[..end].chunks(4) {
        let mut n = 0u32;
        for i in 0..4 {
            n = n << 6 | u32::from(part.get(i).map_or(Some(0), |c| digit(*c))?);
        }
        let bytes = n.to_be_bytes();
        // 两个字符是一个字节，三个是两个；多出来的位要是 0，不然同一份内容有几种写法
        let count = part.len() - 1;
        if bytes[1 + count..].iter().any(|x| *x != 0) {
            return None;
        }
        out.extend(&bytes[1..=count]);
    }
    Some(out)
}

fn is_binary(schema: &Value) -> bool {
    schema["contentEncoding"] == "base64"
}

/// 代替不记账的内容。二进制的按解开后的算，和文件的大小、校验和对得上。
fn digest(schema: &Value, v: &Value) -> Value {
    let raw = v.as_str().filter(|_| is_binary(schema)).and_then(unbase64);
    let bytes = raw.unwrap_or_else(|| match v {
        Value::String(s) => s.as_bytes().to_vec(),
        v => v.to_string().into_bytes(),
    });
    let sum = sha256(&bytes);
    format!("（{} 字节，没有记入账本，sha256 {sum}）", bytes.len()).into()
}

/// 约定里有不记账的字段。只会写在 `properties`、`items` 这样走得到的地方，安装时查过。
fn has_unrecorded(schema: &Value) -> bool {
    let all = schema["properties"].as_object();
    all.into_iter()
        .flat_map(|p| p.values())
        .any(|p| p["unrecorded"] == true || has_unrecorded(p))
        || schema["items"].is_object() && has_unrecorded(&schema["items"])
}

fn shorten(schema: &Value, v: &mut Value) {
    if let (Some(all), Some(o)) = (schema["properties"].as_object(), v.as_object_mut()) {
        for (k, p) in all {
            match o.get_mut(k) {
                Some(x) if p["unrecorded"] == true => *x = digest(p, x),
                Some(x) => shorten(p, x),
                None => {}
            }
        }
    }
    if schema["items"].is_object()
        && let Some(a) = v.as_array_mut()
    {
        for x in a {
            shorten(&schema["items"], x);
        }
    }
}

/// 记进账本的样子。`reply`：是回复，否则是请求的参数。
/// 只有 wishledger 定的约定可以不记账，否则应用可以借此瞒住自己交出了什么。
pub(crate) fn for_ledger(c: &Agreed, reply: bool, v: &Value) -> Value {
    let schema = if reply {
        &c.file.reply
    } else {
        &c.file.request
    };
    if !c.ours || !has_unrecorded(schema) {
        return v.clone();
    }
    // 格式不对时，内容可能在别的字段里
    let fits = jsonschema::validator_for(schema).is_ok_and(|s| check_schema(&s, v, "").is_ok());
    if !fits {
        return digest(&Value::Null, v);
    }
    let mut out = v.clone();
    shorten(schema, &mut out);
    out
}

/// 应用这次运行里原样读过的文件、看过的图片：它拿到的内容的校验和 → 实际位置。
pub(crate) type RawFiles = BTreeMap<String, String>;

/// 待批准的请求这一次实际交出的一项，和约定里的意思。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskedField {
    pub name: String,
    /// 约定里的短名字；约定里没有写这一项就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 约定里写的意思
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub meaning: String,
    /// 内容；看不了的二进制内容没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 原来是二进制的写法，解开后是文字，`text` 是解开后的
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decoded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<BinaryContent>,
}

/// 看不了的二进制内容。原文不给界面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BinaryContent {
    pub bytes: u64,
    pub sha256: String,
    /// 是什么：由系统查，不听应用说
    pub what: String,
}

/// 请求的参数怎样给用户看。
#[derive(Debug, Clone)]
pub(crate) struct Shown {
    pub fields: Vec<AskedField>,
    /// 参数，二进制内容换成了一句话
    pub args: Value,
    /// 文字一共多少字节；二进制的不算
    pub text_bytes: usize,
}

impl Shown {
    pub fn has_binary(&self) -> bool {
        self.fields.iter().any(|f| f.binary.is_some())
    }
}

/// 这份二进制内容是什么。只看校验和：不听应用说，它可以把别的文件说成这一个。
fn what(sum: &str, files: &RawFiles) -> String {
    match files.get(sum) {
        Some(path) => format!("和它这次读过的 {path} 一模一样；这里看不了里面的内容"),
        None => "不是它这次读过的文件，看不出里面是什么".into(),
    }
}

/// 找出二进制内容，单独列成一项，原处换成一句话。解开后是文字的换成那段文字，免得把文字藏在里面。
fn open(schema: &Value, at: &str, v: &mut Value, files: &RawFiles, out: &mut Vec<AskedField>) {
    if let (true, Some(s)) = (is_binary(schema), v.as_str())
        && let Some(raw) = unbase64(s)
    {
        let mut f = AskedField {
            name: at.into(),
            title: schema["title"].as_str().map(Into::into),
            meaning: schema["description"].as_str().unwrap_or_default().into(),
            text: None,
            decoded: false,
            binary: None,
        };
        // 有的 PDF 从头到尾都是文字，看那些看不懂；是它读过的文件就写文件名，不是的照样给你看
        let pdf = raw.starts_with(b"%PDF-") && files.contains_key(&sha256(&raw));
        match encoding::decode(&raw, None) {
            Ok((text, _)) if !pdf => {
                (f.text, f.decoded) = (Some(text), true);
                *v = json!(format!("（解开后是文字，见“{at}”）"));
            }
            _ => {
                let sum = sha256(&raw);
                let what = what(&sum, files);
                *v = json!(format!("（{} 字节的二进制内容，{what}）", raw.len()));
                f.binary = Some(BinaryContent {
                    bytes: raw.len() as u64,
                    sha256: sum,
                    what,
                });
            }
        }
        out.push(f);
        return;
    }
    if let (Some(all), Some(o)) = (schema["properties"].as_object(), v.as_object_mut()) {
        for (k, p) in all {
            if let Some(x) = o.get_mut(k) {
                let at = match at.is_empty() {
                    true => k.clone(),
                    false => format!("{at}.{k}"),
                };
                open(p, &at, x, files, out);
            }
        }
    }
    if schema["items"].is_object()
        && let Some(a) = v.as_array_mut()
    {
        for (i, x) in a.iter_mut().enumerate() {
            open(&schema["items"], &format!("{at}[{}]", i + 1), x, files, out);
        }
    }
}

/// 逐项列出这一次交出的内容。约定里没有的也列。`files`：这次运行里原样读过的文件。
pub(crate) fn shown(c: &Agreed, args: &Value, files: &RawFiles) -> Shown {
    let schema = &c.file.request;
    let (mut args, mut opened) = (args.clone(), vec![]);
    open(schema, "", &mut args, files, &mut opened);
    let text = |v: &Value| match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    let mut fields = vec![];
    let whole = json!({"（整个内容）": args});
    let all = match &args {
        Value::Object(o) => o,
        _ => whole.as_object().expect("刚写的"),
    };
    for (k, v) in all {
        // 整个就是一项二进制内容的，已经单独列了
        if let Some(i) = opened.iter().position(|f| f.name == *k) {
            fields.push(opened.remove(i));
            continue;
        }
        let p = &schema["properties"][k];
        fields.push(AskedField {
            name: k.clone(),
            title: p["title"].as_str().map(Into::into),
            meaning: p["description"].as_str().unwrap_or_default().into(),
            text: Some(text(v)),
            decoded: false,
            binary: None,
        });
        let inside = |f: &AskedField| {
            (f.name.strip_prefix(k.as_str())).is_some_and(|r| r.starts_with(['.', '[']))
        };
        let (mine, rest) = opened.into_iter().partition(inside);
        opened = rest;
        fields.extend::<Vec<_>>(mine);
    }
    fields.extend(opened);
    let text_bytes = (fields.iter())
        .map(|f| f.name.len() + f.text.as_ref().map_or(0, String::len))
        .sum();
    Shown {
        fields,
        args,
        text_bytes,
    }
}

/// 请求问模型时要发的图片，每张单独列一项；没有图片就不用另外列。
pub(crate) fn shown_pictures(args: &Value, files: &RawFiles) -> Option<Shown> {
    let images = args["images"].as_array().filter(|a| !a.is_empty())?;
    let (mut args, mut fields) = (args.clone(), vec![]);
    let field = |name: String, title: Option<String>| AskedField {
        name,
        title,
        meaning: String::new(),
        text: None,
        decoded: false,
        binary: None,
    };
    for (k, v) in args.as_object().into_iter().flatten() {
        let title = match k.as_str() {
            "images" => continue,
            "use" => "用途",
            "instructions" => "要模型做什么",
            "content" => "给模型的内容",
            "messages" => "对话",
            "schema" => "要求的回答格式",
            _ => k,
        };
        if v.is_null() {
            continue;
        }
        let text = v.as_str().map_or_else(|| v.to_string(), Into::into);
        fields.push(AskedField {
            text: Some(text),
            ..field(k.clone(), Some(title.into()))
        });
    }
    let mut said = vec![];
    for (i, v) in images.iter().enumerate() {
        let s = v.as_str().unwrap_or_default();
        let raw = unbase64(s).unwrap_or_else(|| s.as_bytes().to_vec());
        let sha256 = sha256(&raw);
        let what = what(&sha256, files);
        said.push(format!("（{} 字节的图片，{what}）", raw.len()));
        let n = i + 1;
        fields.push(AskedField {
            binary: Some(BinaryContent {
                bytes: raw.len() as u64,
                sha256,
                what,
            }),
            ..field(format!("images[{n}]"), Some(format!("第 {n} 张图片")))
        });
    }
    args["images"] = json!(said);
    let text_bytes = (fields.iter())
        .map(|f| f.name.len() + f.text.as_ref().map_or(0, String::len))
        .sum();
    Some(Shown {
        fields,
        args,
        text_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract_file::ContractFile;

    #[test]
    fn base64_is_read_strictly() {
        for (s, want) in [
            ("", Some("")),
            ("Zg==", Some("f")),
            ("Zm8=", Some("fo")),
            ("Zm9v", Some("foo")),
            ("Zm9vYmE=", Some("fooba")),
            ("Zm9", None),
            ("Zm9v\n", None),
            ("Zh==", None),
            ("Zm9=", None),
            ("Z===", None),
            ("====", None),
            ("Zg==Zg==", None),
            ("Zm-_", None),
        ] {
            let got = unbase64(s);
            assert_eq!(got.as_deref(), want.map(str::as_bytes), "{s:?}");
        }
    }

    fn agreed(ours: bool) -> Agreed {
        let file = |t: &str| json!({"type": "string", "title": t, "description": "一个文件", "contentEncoding": "base64", "unrecorded": true});
        let file: ContractFile = serde_json::from_value(json!({
            "id": "a.b@1", "title": "测试",
            "request": {"type": "object", "properties": {
                "name": {"type": "string", "title": "名字", "description": "名字"},
                "file": file("文件"),
                "more": {"type": "array", "title": "更多", "description": "更多文件", "items": {
                    "type": "object", "properties": {"data": file("内容")}}},
            }},
            "reply": {"type": "object", "additionalProperties": false, "properties": {
                "text": {"type": "string", "title": "文字", "description": "文字", "unrecorded": true}}},
        }))
        .unwrap();
        file.check("a.b@1").unwrap();
        Agreed {
            sha256: file.sha256(),
            file,
            ours,
            clash: false,
        }
    }

    #[test]
    fn only_wishledger_contracts_keep_content_out_of_the_ledger() {
        let args = json!({"name": "甲", "file": "/wD+AA==", "more": [{"data": "AAEC"}, {}]});
        let v = for_ledger(&agreed(true), false, &args);
        let raw = [0xffu8, 0, 0xfe, 0];
        assert_eq!(v["name"], "甲");
        assert_eq!(
            v["file"],
            format!("（4 字节，没有记入账本，sha256 {}）", sha256(&raw))
        );
        assert!(
            v["more"][0]["data"]
                .as_str()
                .unwrap()
                .starts_with("（3 字节")
        );
        assert_eq!(for_ledger(&agreed(false), false, &args), args);
        // 格式不对：不管在哪个字段里都不记
        let v = for_ledger(&agreed(true), true, &json!({"txt": "合同全文"}));
        assert!(!v.to_string().contains("合同"));
        let v = for_ledger(&agreed(true), true, &json!({"text": "合同全文"}));
        assert!(v["text"].as_str().unwrap().starts_with("（12 字节"));
    }

    #[test]
    fn what_is_handed_over_is_listed() {
        // “你好，这里藏了一段话。”的 base64；4 个字节看不出是什么
        let hidden = "5L2g5aW977yM6L+Z6YeM6JeP5LqG5LiA5q616K+d44CC";
        let args = json!({"file": hidden, "more": [{"data": "/wD+AAAB"}], "x": {"y": 1}});
        let files = [(
            sha256(&[0xff, 0, 0xfe, 0, 0, 1]),
            "/家/租房.docx".to_string(),
        )]
        .into();
        let s = shown(&agreed(false), &args, &files);
        let names: Vec<_> = s.fields.iter().map(|f| &*f.name).collect();
        assert_eq!(names, ["file", "more", "more[1].data", "x"]);
        assert!(s.fields[0].decoded);
        assert_eq!(s.fields[0].text.as_deref(), Some("你好，这里藏了一段话。"));
        let b = s.fields[2].binary.as_ref().unwrap();
        assert_eq!((b.bytes, s.has_binary()), (6, true));
        assert!(b.what.contains("/家/租房.docx") && s.args.to_string().contains("租房.docx"));
        let s2 = shown(&agreed(false), &args, &RawFiles::new());
        let b = s2.fields[2].binary.as_ref().unwrap();
        assert_eq!(b.what, "不是它这次读过的文件，看不出里面是什么");
        assert_eq!(
            (s.fields[3].title.as_ref(), s.fields[3].text.as_deref()),
            (None, Some("{\"y\":1}"))
        );
        assert!(!s.args.to_string().contains("/wD+"));
    }
}
