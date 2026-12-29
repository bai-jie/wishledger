//! 看约定：一种能力会交出去什么、拿回来什么、哪些不记进账本。
//!
//! 内置能力的由定义（capability.rs）拼出来，别的应用的由应用包里的约定文件拼出来，
//! 不问模型，也不另写一份。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    capability::{self, CapabilitySpec, Effect, Instead},
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_file::{Agreed, ContractExample, ContractFile, Contracts, is_versioned},
    core::{Core, LoadedApp},
    providers::NeedState,
};

/// 一种能力的约定，给用户看的样子。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Contract {
    pub capability: String,
    /// 短名字
    pub title: String,
    pub description: String,
    /// 谁定的
    pub set_by: String,
    /// 是应用自己定的：名字、说明等都是它自己说的，不能当成系统说的
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// 请求交给谁
    pub handled_by: String,
    /// 交出去的
    pub request: Vec<ContractField>,
    /// 拿回来的
    pub reply: Vec<ContractField>,
    /// 约定里写的说明
    pub notes: Vec<String>,
    /// 系统说的：结果核对过没有、哪些没有写明
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remarks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<ContractExample>,
    /// 约定的校验和；内置能力没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// 原始格式（JSON Schema）
    pub request_schema: Value,
    pub reply_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ContractField {
    pub name: String,
    /// 短名字
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub description: String,
    /// 是什么：文字、数字等
    pub kind: String,
    /// 可以没有
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// 不原样记进账本时，改记什么
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrecorded: Option<String>,
    /// 里面的各项
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ContractField>,
}

/// 找到的一份约定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FoundContract {
    pub sha256: String,
    /// 是 wishledger 定的
    pub ours: bool,
    /// 实现它的应用
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implemented_by: Vec<String>,
    /// 要请求它的应用
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
    pub file: ContractFile,
}

/// 一个值是什么，和里面的各项。`null` 表示可以没有。
fn describe(s: &Value) -> (String, Vec<ContractField>) {
    if let Some(all) = s["enum"].as_array() {
        let all: Vec<_> = all.iter().filter_map(Value::as_str).collect();
        return (format!("{} 之一", all.join("、")), vec![]);
    }
    if let Some(all) = s["anyOf"].as_array().or(s["oneOf"].as_array()) {
        let mut real = all.iter().filter(|x| x["type"] != "null");
        return match (real.next(), real.next()) {
            (Some(one), None) => describe(one),
            _ => ("几种之一，见原始格式".into(), vec![]),
        };
    }
    let kind = match &s["type"] {
        Value::Array(a) => a.iter().find(|t| *t != "null").and_then(Value::as_str),
        t => t.as_str(),
    };
    match kind {
        Some("string") if s["contentEncoding"] == "base64" => ("文件等二进制内容".into(), vec![]),
        Some("string") => ("文字".into(), vec![]),
        Some("integer" | "number") => ("数字".into(), vec![]),
        Some("boolean") => ("是或否".into(), vec![]),
        Some("array") => {
            let (one, fields) = describe(&s["items"]);
            match fields.is_empty() {
                true => (format!("一组{one}"), fields),
                false => ("一组，每项有".into(), fields),
            }
        }
        Some("object") => ("一份，里面有".into(), fields(s, &|_| None)),
        _ if s["properties"].is_object() => ("一份，里面有".into(), fields(s, &|_| None)),
        _ if s
            .as_object()
            .is_some_and(|o| o.keys().any(|k| COMPLEX.contains(&k.as_str()))) =>
        {
            ("格式复杂，见原始格式".into(), vec![])
        }
        _ => ("任意内容".into(), vec![]),
    }
}

/// 有这些就拼不出白话。
const COMPLEX: &[&str] = &["$ref", "allOf", "not", "if", "const", "dependentSchemas"];

fn fields(schema: &Value, unrecorded: &dyn Fn(&str) -> Option<String>) -> Vec<ContractField> {
    let required = schema["required"].as_array();
    (schema["properties"].as_object().into_iter().flatten())
        .map(|(name, s)| {
            let (kind, fields) = describe(s);
            let null = s["type"]
                .as_array()
                .is_some_and(|a| a.contains(&"null".into()))
                || (s["anyOf"].as_array()).is_some_and(|a| a.iter().any(|x| x["type"] == "null"));
            ContractField {
                name: name.clone(),
                title: s["title"].as_str().map(Into::into),
                description: s["description"].as_str().unwrap_or_default().into(),
                kind,
                optional: null || !required.is_some_and(|r| r.contains(&name.as_str().into())),
                unrecorded: unrecorded(name),
                fields,
            }
        })
        .collect()
}

fn notes(c: &CapabilitySpec) -> Vec<String> {
    let undo = match c.undoable {
        true => "做了以后能撤销。",
        false => "做了以后不能撤销。",
    };
    vec![match c.effect {
        Effect::ReadOnly => "只是看，不改动什么。预演时会真的去看。".into(),
        Effect::Outbound => "会发到这台电脑外面，发出去就收不回来。预演时也会真的发。".into(),
        Effect::Mutating => format!("{undo}预演时不会真的做，只列进计划。"),
    }]
}

/// 约定文件标了不记账的字段。
fn marked(schema: &Value, ours: bool) -> Vec<ContractField> {
    fn mark(schema: &Value, all: &mut [ContractField], text: &str) {
        for f in all {
            let mut s = &schema["properties"][&f.name];
            if s["unrecorded"] == true {
                f.unrecorded = Some(text.into());
            }
            while s["items"].is_object() {
                s = &s["items"];
            }
            mark(s, &mut f.fields, text);
        }
    }
    let mut root = schema;
    while root["items"].is_object() {
        root = &root["items"];
    }
    let mut out = fields(root, &|_| None);
    let text = match ours {
        true => "不记账，只记大小和校验和",
        // 否则应用可以借此瞒住自己交出了什么
        false => "它说不用记账，但只有 wishledger 定的约定可以这样，所以照样原样记",
    };
    mark(root, &mut out, text);
    out
}

/// 格式允许写明的字段以外的内容。
fn open_ended(schema: &Value) -> bool {
    schema["type"] != "object" || schema["additionalProperties"] != false
}

/// 看不见字段的，写出整个是什么。
fn whole(schema: &Value) -> Vec<ContractField> {
    let (kind, _) = describe(schema);
    vec![ContractField {
        name: "（整个内容）".into(),
        title: None,
        description: schema["description"].as_str().unwrap_or_default().into(),
        kind,
        optional: false,
        unrecorded: None,
        fields: vec![],
    }]
}

fn shown(schema: &Value, ours: bool) -> Vec<ContractField> {
    let all = marked(schema, ours);
    let nothing = schema["type"] == "object" && schema["additionalProperties"] == false;
    match all.is_empty() && !nothing {
        true => whole(schema),
        false => all,
    }
}

/// 一份约定文件换成另一份，逐项列出不同。
pub(crate) fn difference(old: &Agreed, new: &Agreed) -> Vec<String> {
    let (a, b) = (&old.file, &new.file);
    let mut out = vec![];
    if old.ours != new.ours {
        let by = |x: &Agreed| if x.ours { "wishledger" } else { "应用自己" };
        out.push(format!("从 {} 定的，换成了 {} 定的", by(old), by(new)));
    }
    if a.title != b.title {
        out.push(format!("名字从“{}”改成“{}”", a.title, b.title));
    }
    for (what, x, y) in [
        ("请求", &a.request, &b.request),
        ("回复", &a.reply, &b.reply),
    ] {
        let (mut before, mut after) = (vec![], vec![]);
        flat(&marked(x, old.ours), "", &mut before);
        flat(&marked(y, new.ours), "", &mut after);
        let find = |all: &[(String, ContractField)], at: &str| {
            all.iter().find(|(p, _)| p == at).map(|(_, f)| f.clone())
        };
        let count = out.len();
        for (at, f) in &after {
            let name = f.title.as_deref().unwrap_or(at);
            let Some(o) = find(&before, at) else {
                out.push(format!("{what}多了“{name}”：{}", f.description));
                continue;
            };
            if o.title != f.title {
                let was = o.title.as_deref().unwrap_or(at);
                out.push(format!("{what}里“{was}”改叫“{name}”"));
            }
            if o.description != f.description {
                let (a, b) = (&o.description, &f.description);
                out.push(format!("{what}里“{name}”的说明从“{a}”改成“{b}”"));
            }
            if o.kind != f.kind {
                out.push(format!("{what}里“{name}”从{}改成{}", o.kind, f.kind));
            }
            if o.optional != f.optional {
                let now = if f.optional {
                    "可以没有"
                } else {
                    "一定要有"
                };
                out.push(format!("{what}里“{name}”现在{now}"));
            }
            if o.unrecorded != f.unrecorded {
                let now = f.unrecorded.as_deref().unwrap_or("原样记账");
                out.push(format!("{what}里“{name}”现在{now}"));
            }
        }
        for (at, f) in before.iter().filter(|(p, _)| find(&after, p).is_none()) {
            out.push(format!(
                "{what}不再有“{}”",
                f.title.as_deref().unwrap_or(at)
            ));
        }
        if x != y && out.len() == count {
            out.push(format!("{what}的格式有别的变化，见原始格式"));
        }
    }
    out.extend((b.notes.iter().filter(|n| !a.notes.contains(n))).map(|n| format!("多了说明“{n}”")));
    out.extend((a.notes.iter().filter(|n| !b.notes.contains(n))).map(|n| format!("去掉说明“{n}”")));
    if a.examples != b.examples || a.any_answer != b.any_answer {
        out.push("例子变了".into());
    }
    out
}

fn flat(all: &[ContractField], at: &str, out: &mut Vec<(String, ContractField)>) {
    for f in all {
        let at = match at.is_empty() {
            true => f.name.clone(),
            false => format!("{at}.{}", f.name),
        };
        flat(&f.fields, &at, out);
        out.push((at, f.clone()));
    }
}

/// 换了版本，用到和实现的约定有哪些不同：同名的换了内容，或换了号。
pub(crate) fn changes(old: &Contracts, new: &Contracts) -> Vec<String> {
    let base = |n: &str| n.split('@').next().unwrap_or_default().to_string();
    let mut out = vec![];
    for (name, c) in new {
        let same = old.get(name);
        // 号换了的：和去掉了的那一份比
        let before = same.or_else(|| {
            let mut gone = (old.iter())
                .filter(|(k, _)| !new.contains_key(*k) && base(k) == base(name))
                .map(|(_, c)| c);
            gone.next_back()
        });
        let Some(o) = before.filter(|o| o.sha256 != c.sha256) else {
            continue;
        };
        let from = match same {
            Some(_) => format!("{name} 的约定变了"),
            None => format!("{} 换成了 {name}", o.file.id),
        };
        out.extend(difference(o, c).into_iter().map(|d| format!("{from}：{d}")));
    }
    out
}

/// 结果核对过没有。
fn checked(c: &ContractFile) -> String {
    match (c.examples.len(), c.any_answer) {
        (0, _) => "约定里没有例子，所以安装时没有核对过它的结果。".into(),
        (n, true) => {
            format!("安装时照约定的 {n} 个例子跑过，但这种能力没有唯一的答案，只核对了格式。")
        }
        (n, false) => format!("安装时照约定的 {n} 个例子核对过，回复一样。"),
    }
}

impl Core {
    /// 叫这个名字的约定，内容不同的分开列；wishledger 定的在最前。
    pub(crate) fn find_contracts(&self, name: &str) -> CommandResult<Vec<FoundContract>> {
        let one = |c: &Agreed| FoundContract {
            sha256: c.sha256.clone(),
            ours: c.ours,
            implemented_by: vec![],
            used_by: vec![],
            file: c.file.clone(),
        };
        let mut out: Vec<_> = (self.options.contracts.get(name).iter())
            .map(|c| one(c))
            .collect();
        for row in self.apps()? {
            for config in row.pending.iter().map(|p| &p.config).chain(&row.active) {
                let Ok(a) = self.load_with(&row.app, config, true) else {
                    continue;
                };
                let Some(c) = a.contracts.get(name) else {
                    continue;
                };
                let i = (out.iter().position(|f| f.sha256 == c.sha256)).unwrap_or_else(|| {
                    out.push(one(c));
                    out.len() - 1
                });
                let list = match a.manifest.provides.contains_key(name) {
                    true => &mut out[i].implemented_by,
                    false => &mut out[i].used_by,
                };
                let app = format!("{}（{}）", a.manifest.name, a.id());
                if !list.contains(&app) {
                    list.push(app);
                }
            }
        }
        Ok(out)
    }

    /// 别的应用实现的能力。名字指 `app` 包里的那一份；不写 `app` 只找 wishledger 定的。
    fn app_contract(&self, name: &str, app: Option<&str>) -> CommandResult<Contract> {
        let missing = |m: String| CommandError::new(CommandErrorCode::NotFound, m);
        if !is_versioned(name) {
            return Err(missing(format!("没有能力 {name}")));
        }
        let Some(app) = app else {
            let c = self.options.contracts.get(name).ok_or_else(|| {
                missing(format!("{name} 不是 wishledger 定的，要写明看哪个应用的"))
            })?;
            return Ok(self.show_contract(c, None));
        };
        let row = self.known(app)?;
        let (mut found, configs) = (None, row.pending.iter().map(|p| &p.config));
        for config in configs.chain(&row.active) {
            let a = self.load_with(app, config, true);
            let a = a.map_err(|m| CommandError::new(CommandErrorCode::Invalid, m))?;
            if let Some(c) = a.contracts.get(name) {
                found = Some((c.clone(), a));
                break;
            }
        }
        let (c, a) = found.ok_or_else(|| missing(format!("应用 {app} 没有用到 {name}")))?;
        Ok(self.show_contract(&c, Some(&a)))
    }

    fn show_contract(&self, c: &Agreed, app: Option<&LoadedApp>) -> Contract {
        let f = &c.file;
        let by = match app {
            Some(a) if a.implements(&c.sha256).is_some() => {
                Some((a.manifest.name.clone(), a.powers()))
            }
            // 还没有确认权限的，写确认以后会交给谁
            Some(a) => (self.needs(a, true).unwrap_or_default().into_iter())
                .find(|n| n.sha256 == c.sha256 && n.state == NeedState::Ready)
                .and_then(|n| n.by)
                .map(|by| (by.name, by.powers)),
            None => (self.provider(&c.sha256).ok().flatten())
                .map(|p| (p.manifest.name.clone(), p.powers())),
        };
        let own_name = app.map(|a| a.manifest.name.clone()).unwrap_or_default();
        let mut remarks = vec![];
        if c.clash {
            remarks.push(format!("它不是 wishledger 定的那份 {}，只是同名。", f.id));
        }
        if by.is_some() {
            remarks.push(checked(f));
        }
        for (what, s) in [("交出去", &f.request), ("拿回来", &f.reply)] {
            if open_ended(s) {
                remarks.push(format!("“{what}”的格式没有限死，可能还有上面没写的内容。"));
            }
        }
        remarks.push("约定写的是它该做什么，不保证它真的这样做；管住它的是它的权限。".into());
        Contract {
            capability: f.id.clone(),
            title: f.title.clone(),
            description: String::new(),
            set_by: c.set_by(by.as_ref().map_or(&own_name, |b| &b.0)),
            own: !c.ours,
            handled_by: match by {
                Some((name, powers)) => format!("{name}：{powers}"),
                None => "现在没有选用的应用来做".into(),
            },
            request: shown(&f.request, c.ours),
            reply: shown(&f.reply, c.ours),
            notes: f.notes.clone(),
            remarks,
            examples: f.examples.clone(),
            sha256: Some(c.sha256.clone()),
            request_schema: f.request.clone(),
            reply_schema: f.reply.clone(),
        }
    }

    /// `app`：对哪个应用来说。
    pub(crate) fn contract(&self, name: &str, app: Option<&str>) -> CommandResult<Contract> {
        let Some(c) = capability::find(name) else {
            return self.app_contract(name, app);
        };
        let recorded = self.records_input(app)?;
        let how = |reply: bool, field: &str| {
            let u = (c.unrecorded.iter()).find(|u| u.reply == reply && u.field == field)?;
            Some(match u.how {
                Instead::Digest => "不记账，只记大小和校验和".to_string(),
                Instead::DigestByDefault if app.is_some() && recorded => {
                    "你打开了这个应用的记录，会原样记账".into()
                }
                Instead::DigestByDefault if app.is_none() => {
                    "看每个应用的记录开关：关着时只记大小和校验和，打开了就原样记账".into()
                }
                Instead::DigestByDefault => {
                    "不记账，只记大小和校验和；可以为这个应用打开完整的记录".into()
                }
                Instead::Pictures => "不记账，只记每张的大小和校验和；打开记录也不存图片".into(),
                Instead::Count => "不记账，只记几条、多大".into(),
                Instead::SizeInAction => "在应用的界面里点出来的，不记账，只记大小".into(),
            })
        };
        let (request, reply) = ((c.request)(), (c.reply)());
        Ok(Contract {
            capability: c.name.into(),
            title: c.title.into(),
            description: c.description.into(),
            set_by: "wishledger".into(),
            own: false,
            remarks: vec![],
            examples: vec![],
            sha256: None,
            handled_by: format!("wishledger 自己（{}）", c.actor),
            request: fields(&request, &|f| how(false, f)),
            reply: fields(&reply, &|f| how(true, f)),
            notes: notes(c),
            request_schema: request,
            reply_schema: reply,
        })
    }
}
