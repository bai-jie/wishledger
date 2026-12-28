//! 看约定：一种能力会交出去什么、拿回来什么、哪些不记进账本。
//!
//! 全部由能力的定义（capability.rs）拼出来，不问模型，也不另写一份。现在只有内置能力有约定。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    capability::{self, CapabilitySpec, Effect, Instead},
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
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
    /// 请求交给谁
    pub handled_by: String,
    /// 交出去的
    pub request: Vec<ContractField>,
    /// 拿回来的
    pub reply: Vec<ContractField>,
    pub notes: Vec<String>,
    /// 原始格式（JSON Schema）
    pub request_schema: Value,
    pub reply_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ContractField {
    pub name: String,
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
        _ => ("任意内容".into(), vec![]),
    }
}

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

impl Core {
    /// 内置能力的约定。`app`：对哪个应用来说。
    pub(crate) fn contract(&self, name: &str, app: Option<&str>) -> CommandResult<Contract> {
        let c = capability::find(name).ok_or_else(|| {
            CommandError::new(
                CommandErrorCode::NotFound,
                format!("{name} 不是内置能力；别的应用的能力还不能看约定"),
            )
        })?;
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
            handled_by: format!("wishledger 自己（{}）", c.actor),
            request: fields(&request, &|f| how(false, f)),
            reply: fields(&reply, &|f| how(true, f)),
            notes: notes(c),
            request_schema: request,
            reply_schema: reply,
        })
    }
}
