//! 由 capability.rs 生成：TypeScript 声明、JSON Schema、docs/design/capabilities.md 的表格。
//! 改了能力之后运行 `UPDATE_GENERATED=1 cargo test -p wishledger-core generated` 更新文件。

use std::fmt::Write;

use serde_json::{Value, json};

use crate::{
    capability::{
        CAPABILITIES, EVENTS, Effect, OTHER_CAPABILITIES, ScopeKind, definitions, for_apps,
        schema_of,
    },
    command::{Command, Response},
    contract_file::ContractFile,
    manifest::{Example, Manifest, Package},
    runs::{Context, PastRun},
    types::{ErrorCode, Message},
    ui::view::UiTypes,
};

/// 放进注释里的外来文字：不能提前结束注释。
fn comment(s: &str) -> String {
    s.replace(['\n', '\r'], " ").replace("*/", "* /")
}

/// 对象的键；不是标识符的加引号。
fn property(k: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    match k.chars().all(plain) && !k.starts_with(|c: char| c.is_ascii_digit()) && !k.is_empty() {
        true => k.into(),
        false => Value::from(k).to_string(),
    }
}

/// JSON Schema → TypeScript 类型。只处理我们自己用到的写法；约定里的先经过 `tidy`。
fn ts(s: &Value, indent: usize) -> String {
    let pad = "  ".repeat(indent + 1);
    let Some(o) = s.as_object() else {
        return "JsonValue".into();
    };
    if let Some(r) = o.get("$ref").and_then(Value::as_str) {
        return r.rsplit('/').next().unwrap_or_default().into();
    }
    if let Some(c) = o.get("const") {
        return c.to_string();
    }
    if let Some(e) = o.get("enum").and_then(Value::as_array) {
        return e
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
    }
    for k in ["oneOf", "anyOf"] {
        if let Some(v) = o.get(k).and_then(Value::as_array) {
            // 每种写法自己的说明放在它前面，如哪些部件不能放在哪里
            let one = |s: &Value| match (&s["description"], s["properties"].is_object()) {
                (Value::String(d), true) => format!("/** {} */ {}", comment(d), ts(s, indent)),
                _ => ts(s, indent),
            };
            return v.iter().map(one).collect::<Vec<_>>().join(" | ");
        }
    }
    let one = |t: &str| match t {
        "string" => "string".to_string(),
        "integer" | "number" => "number".into(),
        "boolean" => "boolean".into(),
        "null" => "null".into(),
        "array" => {
            let item = ts(o.get("items").unwrap_or(&Value::Null), indent);
            if item.contains(" | ") {
                format!("({item})[]")
            } else {
                format!("{item}[]")
            }
        }
        "object" => {
            let props = o.get("properties").and_then(Value::as_object);
            let Some(props) = props.filter(|p| !p.is_empty()) else {
                return match o.get("additionalProperties") {
                    Some(v) if v.is_object() => format!("Record<string, {}>", ts(v, indent)),
                    _ => "{}".into(),
                };
            };
            let required = o.get("required").and_then(Value::as_array);
            let mut out = String::from("{\n");
            for (k, v) in props {
                if let Some(d) = v["description"].as_str() {
                    let _ = writeln!(out, "{pad}/** {} */", comment(d));
                }
                let need = required.is_some_and(|r| r.iter().any(|x| x == k));
                let _ = writeln!(
                    out,
                    "{pad}{}{}: {};",
                    property(k),
                    if need { "" } else { "?" },
                    ts(v, indent + 1)
                );
            }
            out + &"  ".repeat(indent) + "}"
        }
        _ => "JsonValue".into(),
    };
    match o.get("type") {
        Some(Value::String(t)) => one(t),
        Some(Value::Array(t)) => {
            let t: Vec<_> = t.iter().filter_map(Value::as_str).map(one).collect();
            t.join(" | ")
        }
        _ => "JsonValue".into(),
    }
}

fn scope_text(s: ScopeKind) -> &'static str {
    match s {
        ScopeKind::Internal => "只有系统能请求",
        ScopeKind::None => "无需权限",
        ScopeKind::Switch => "开 / 关",
        ScopeKind::OwnData => "只限本应用的数据",
        ScopeKind::Folders => "目录",
        ScopeKind::Domains => "域名",
        ScopeKind::Events => "事件类型",
        ScopeKind::Ports => "哪台设备的哪个端口，由用户在设置里选；或都可以",
        ScopeKind::Mailboxes => "邮箱里的文件夹",
        ScopeKind::Workdir => "工作目录；只有 agent 能请求",
    }
}

/// 约定是外来的，写法不限：看不懂的部分改成任意内容，说明前面加上短名字。
fn tidy(s: &Value) -> Value {
    let Some(o) = s.as_object() else {
        return json!({});
    };
    let mut out = match s["description"].as_str() {
        Some(d) => match s["title"].as_str() {
            Some(t) => json!({"description": format!("{t}：{d}")}),
            None => json!({"description": d}),
        },
        None => json!({}),
    };
    let has = |k: &str| o.contains_key(k);
    if ["$ref", "allOf", "not", "if"].into_iter().any(has) {
        return out;
    }
    if let Some(c) = o.get("const") {
        if !c.is_object() && !c.is_array() {
            out["const"] = c.clone();
        }
        return out;
    }
    if let Some(e) = o.get("enum").and_then(Value::as_array) {
        if !e.is_empty() && !e.iter().any(|v| v.is_object() || v.is_array()) {
            out["enum"] = json!(e);
        }
        return out;
    }
    for k in ["oneOf", "anyOf"] {
        if let Some(all) = o.get(k).and_then(Value::as_array) {
            if !has("properties") && !has("items") {
                out[k] = all.iter().map(tidy).collect();
            }
            return out;
        }
    }
    let Some(t) = o.get("type") else {
        return out;
    };
    out["type"] = t.clone();
    if let Some(items) = o.get("items") {
        out["items"] = tidy(items);
    }
    if let Some(all) = o.get("properties").and_then(Value::as_object) {
        out["properties"] = all.iter().map(|(k, v)| (k.clone(), tidy(v))).collect();
        out["required"] = s["required"].clone();
    }
    // 只写了 object 的，里面什么都可以有
    let empty = out["properties"].as_object().is_none_or(|p| p.is_empty());
    if empty && s["additionalProperties"] != false {
        out["additionalProperties"] = tidy(&s["additionalProperties"]);
    }
    out
}

/// 别的应用实现的能力：名字 → 请求和回复的类型。
fn app_capabilities<'a>(all: impl IntoIterator<Item = &'a ContractFile>) -> String {
    let mut out = String::from(
        "/** 别的应用实现的能力：名字 → 请求和回复的格式，由应用包里的约定生成。\n \
         * 实现它的应用可以写成 AppCapabilities[\"名字.操作@1\"][\"reply\"] 标明返回什么 */\n\
         interface AppCapabilities {\n",
    );
    for c in all {
        let mut doc = comment(&c.title);
        for n in &c.notes {
            let _ = write!(doc, "\n   * - {}", comment(n));
        }
        let _ = writeln!(
            out,
            "  /** {doc} */\n  {}: {{\n    request: {};\n    reply: {};\n  }};",
            Value::from(c.id.as_str()),
            ts(&tidy(&c.request), 2),
            ts(&tidy(&c.reply), 2),
        );
    }
    out + "}\n"
}

/// 应用目录 `contracts/` 里的约定的声明，和 `wishledger.d.ts` 一起用。
pub fn typescript_contracts<'a>(all: impl IntoIterator<Item = &'a ContractFile>) -> String {
    format!(
        "// 由 wishledger contracts add 生成，不要手改。\n\n{}",
        app_capabilities(all)
    )
}

/// `settings`：设置的类型，不写就是任意的名字。
fn context_type(settings: Option<&str>) -> String {
    let past = ts(&schema_of::<PastRun>(), 1);
    let all = ts(&schema_of::<Context>(), 0).replace(&past, "PastRun");
    match settings {
        Some(s) => all.replace("Record<string, string>", s),
        None => all,
    }
}

/// 应用代码能用的全部东西，不含别的应用实现的能力。
pub fn typescript() -> String {
    typescript_with(&[])
}

/// 同上，加上能请求的别的应用实现的能力：许愿时还没有清单，先都给出来。
pub fn typescript_with(contracts: &[&ContractFile]) -> String {
    declarations(&context_type(None), true, contracts, &[])
}

/// 给一个应用的声明：设置的名字按它的清单写死，别的应用实现的能力按它带的约定写。
pub fn typescript_for(p: &Package) -> String {
    let m = &p.manifest;
    let settings: String = m
        .settings
        .iter()
        .map(|(k, s)| {
            // 有默认值的，用户也可能清空
            let need = if s.required { "" } else { "?" };
            format!("    {}{need}: string;\n", Value::from(k.as_str()))
        })
        .collect();
    let uses: Vec<_> = (m.llm_uses.keys())
        .map(|k| Value::from(k.as_str()).to_string())
        .collect();
    let uses = match uses.is_empty() {
        true => "never".into(),
        false => uses.join(" | "),
    };
    let context = context_type(Some(&format!("{{\n{settings}  }}")));
    let contracts: Vec<_> = p.contracts.values().collect();
    let provides: Vec<_> = m.provides.keys().collect();
    declarations(&context, m.ui.is_some(), &contracts, &provides)
        .replace("    use: string;", &format!("    use: {uses};"))
}

/// 界面的部件。注释也写进去：AI 照着它写界面。
fn ui_types() -> String {
    let mut out = String::from(
        "/** 用户填的内容不对时在 act 里抛出，如 throw new InputError(\"金额要大于 0\")：只提示用户，填的内容还在，不算运行失败。先检查，再开始做：已经做了的不会退回 */\n\
         declare class InputError extends Error {}\n\n",
    );
    for (name, s) in definitions::<UiTypes>() {
        if let Some(d) = s["description"].as_str() {
            let _ = writeln!(out, "/** {} */", d.replace('\n', " "));
        }
        let _ = writeln!(out, "type {name} = {};\n", ts(&s, 0));
    }
    out.push_str(include_str!("ui/canvas_js/canvas.d.ts"));
    out.push_str(
        "/** 写法：export async function view(context: Context): Promise<View> { ... }。描述现在的界面，打开和每次变化后都会调用。\n \
         * 只能用 state.get、state.list、time.now */\n\
         type ViewFunction = (context: Context) => Promise<View>;\n\n\
         /** 写法：export async function act(a: UiAction, context: Context): Promise<string | void> { ... }。处理用户的一次操作，\n \
         * 可以返回一句话告诉用户做了什么；之后会重新调用 view。\n \
         * 画布里自己记的（如游戏的进度）不用返回：只存了自己的数据时，不出提示 */\n\
         type ActFunction = (a: UiAction, context: Context) => Promise<string | void>;\n\n",
    );
    out
}

/// 交给 actor 的消息。知道它实现哪些能力时，每种的参数都有类型。
fn message(provides: &[&String]) -> String {
    let all = schema_of::<Message>();
    let mut out = vec![];
    for one in all["oneOf"].as_array().into_iter().flatten() {
        if provides.is_empty() || one["properties"]["kind"]["const"] != "request" {
            // 先看 `kind` 还是先看 `type`，都能写
            let request = "kind: \"request\";\n";
            out.push(ts(one, 0).replace(request, &format!("{request}  type?: undefined;\n")));
            continue;
        }
        for name in provides {
            let name = Value::from(name.as_str());
            out.push(format!(
                "{{\n  kind: \"request\";\n  type?: undefined;\n  capability: {name};\n  \
                 args: AppCapabilities[{name}][\"request\"];\n  /** 发出请求的应用 */\n  from: string;\n}}"
            ));
        }
    }
    out.join(" | ")
}

fn declarations(
    context: &str,
    ui: bool,
    contracts: &[&ContractFile],
    provides: &[&String],
) -> String {
    let mut out = String::from(
        "// 由 wishledger 生成，不要手改。应用的 actor 只能用这里声明的东西和标准 JavaScript 语法；\n\
         // 没有文件、网络、时钟（Date.now、new Date()）、随机数（Math.random）、定时器和模块加载。\n\
         // 请求失败时抛出 RequestError；每个请求都要 await。\n\n\
         type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };\n\n\
         /** 没有参数：什么都不写，或写 {} */\ntype NoArgs = Record<string, never>;\n\n         interface RequestOptions {\n  /** 为什么要做这个操作，写进账本给用户看 */\n  reason?: string;\n}\n\n",
    );
    let _ = writeln!(
        out,
        "type ErrorCode = {};\n",
        ts(&schema_of::<ErrorCode>(), 0)
    );
    out.push_str("declare class RequestError extends Error {\n  code: ErrorCode;\n}\n\n");
    let mut spaces: Vec<&str> = vec![];
    for c in for_apps() {
        let signature = |name: &str, indent| {
            let request = (c.request)();
            let args = if request["properties"]
                .as_object()
                .is_none_or(|p| p.is_empty())
            {
                "args?: NoArgs".to_string()
            } else {
                format!("args: {}", ts(&request, indent))
            };
            let reply = ts(&(c.reply)(), indent);
            format!("function {name}({args}, options?: RequestOptions): Promise<{reply}>;")
        };
        let doc = format!("/** {}。权限：{}。 */", c.description, scope_text(c.scope));
        match c.name.split_once('.') {
            None => {
                let _ = writeln!(out, "{doc}\ndeclare {}\n", signature(c.name, 0));
            }
            Some((space, _)) if !spaces.contains(&space) => {
                spaces.push(space);
                let _ = writeln!(out, "declare namespace {space} {{");
                for c in for_apps().filter(|c| c.name.starts_with(&format!("{space}."))) {
                    let request = (c.request)();
                    let none = request["properties"]
                        .as_object()
                        .is_none_or(|p| p.is_empty());
                    let args = if none {
                        "args?: NoArgs".into()
                    } else {
                        format!("args: {}", ts(&request, 1))
                    };
                    let _ = writeln!(
                        out,
                        "  /** {}。权限：{}。 */\n  function {}({args}, options?: RequestOptions): Promise<{}>;",
                        c.description,
                        scope_text(c.scope),
                        &c.name[space.len() + 1..],
                        ts(&(c.reply)(), 1)
                    );
                }
                out.push_str("}\n\n");
            }
            _ => {}
        }
    }
    out.push_str(&app_capabilities(contracts.iter().copied()));
    out.push('\n');
    out.push_str(
        "/** 请求别的应用实现的能力，如 request(\"expense.add@1\", {...})。名字写进清单的 permissions，包里要有它的约定。 */\n\
         declare function request<K extends keyof AppCapabilities>(capability: K, args: AppCapabilities[K][\"request\"], options?: RequestOptions): Promise<AppCapabilities[K][\"reply\"]>;\n\n\
         /** 写进这次运行的日志，方便排查。 */\n\
         declare const console: Record<\"log\" | \"info\" | \"warn\" | \"error\" | \"debug\", (...args: unknown[]) => void>;\n\n",
    );
    for e in EVENTS {
        if let Some(p) = e.payload {
            // fs.added → FsAdded
            let name: String = (e.name.split('.'))
                .map(|p| p[..1].to_ascii_uppercase() + &p[1..])
                .collect();
            let _ = writeln!(
                out,
                "/** 事件 {} 的内容 */\ntype {name}Payload = {};\n",
                e.name,
                ts(&p(), 0)
            );
        }
    }
    let _ = writeln!(
        out,
        "/** 交给 actor 的消息：事件，或其他应用的请求（返回值就是回复）。 */\ntype Message = {};\n",
        message(provides)
    );
    let _ = writeln!(
        out,
        "/** 应用以前的一次运行 */\ntype PastRun = {};\n\n\
         /** actor 的第二个参数 */\ntype Context = {context};\n",
        ts(&schema_of::<PastRun>(), 0)
    );
    if ui {
        out.push_str(&ui_types());
    }
    out.push_str(
        "/** 写法：export default async function (message: Message, context: Context) { ... }\n \
         * 处理事件时可以返回一句话，说明做了什么。 */\n\
         type Actor = (message: Message, context: Context) => Promise<unknown>;\n",
    );
    // 格式由应用自己写，用时要断言成对应的类型；从 JsonValue 不能直接断言
    out.replace("    json?: JsonValue;", "    json?: unknown;")
        .replace("\n  data: JsonValue;", "\n  data: any;")
}

pub fn json_schema() -> Value {
    let capabilities: serde_json::Map<String, Value> = CAPABILITIES
        .iter()
        .map(|c| {
            let v = json!({
                "description": c.description,
                "actor": c.actor,
                "permission": c.permission,
                "scope": scope_text(c.scope),
                "undoable": c.undoable,
                "request": (c.request)(),
                "reply": (c.reply)(),
            });
            (c.name.to_string(), v)
        })
        .collect();
    let events: serde_json::Map<String, Value> = EVENTS
        .iter()
        .filter_map(|e| Some((e.name.to_string(), (e.payload?)())))
        .collect();
    json!({
        "note": "由 wishledger 生成，不要手改",
        "capabilities": capabilities,
        "events": events,
        "manifest": schema_of::<Manifest>(),
        "examples": schema_of::<Vec<Example>>(),
        "command": schema_of::<Command>(),
        "response": schema_of::<Response>(),
    })
}

/// 用字段的说明拼出表格里的“请求 / 回复”。
fn fields(schema: &Value) -> String {
    let Some(p) = schema["properties"].as_object().filter(|p| !p.is_empty()) else {
        return "无".into();
    };
    p.iter()
        .map(|(k, v)| match v["description"].as_str() {
            Some(d) => format!("`{k}`：{d}"),
            None => format!("`{k}`"),
        })
        .collect::<Vec<_>>()
        .join("<br>")
}

pub fn capabilities_markdown() -> String {
    let mut out = String::from(
        "| 能力 | 实现它的 actor | 请求 | 回复 | 权限范围 | 可撤销 | 里程碑 |\n|---|---|---|---|---|---|---|\n",
    );
    for c in OTHER_CAPABILITIES {
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} | {} | {} | {} | {} |",
            c.name, c.actor, c.request, c.reply, c.scope, c.undoable, c.milestone
        );
    }
    for c in CAPABILITIES {
        let undo = match (c.effect, c.undoable) {
            (_, true) => "是",
            (Effect::ReadOnly, _) => "无需（只读）",
            _ => "否",
        };
        let _ = writeln!(
            out,
            "| `{}` | `{}` | {} | {} | {} | {undo} | {} |",
            c.name,
            c.actor,
            fields(&(c.request)()),
            fields(&(c.reply)()),
            scope_text(c.scope),
            c.milestone
        );
    }
    out
}

pub fn events_markdown() -> String {
    let mut out =
        String::from("| 事件类型 | 发出它的 actor | 内容 | 里程碑 |\n|---|---|---|---|\n");
    for e in EVENTS {
        let content = e.payload.map_or(e.content.to_string(), |p| fields(&p()));
        let actor = match e.actor.split_once('（') {
            Some((a, rest)) => format!("`{a}`（{rest}"),
            None => format!("`{}`", e.actor),
        };
        let _ = writeln!(
            out,
            "| `{}` | {actor} | {content} | {} |",
            e.name, e.milestone
        );
    }
    out
}

/// 替换文档里 `<!-- 生成:名字 -->` 和 `<!-- /生成 -->` 之间的内容。
pub fn replace_generated(doc: &str, name: &str, content: &str) -> Option<String> {
    let open = format!("<!-- 生成:{name} -->\n");
    let start = doc.find(&open)? + open.len();
    let end = start + doc[start..].find("<!-- /生成 -->")?;
    Some(format!("{}{content}{}", &doc[..start], &doc[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// 生成物没有过期。
    #[test]
    fn generated_files_are_current() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let doc_path = root.join("docs/design/capabilities.md");
        let doc = std::fs::read_to_string(&doc_path).unwrap();
        let doc = replace_generated(&doc, "能力", &capabilities_markdown()).expect("标记");
        let doc = replace_generated(&doc, "事件", &events_markdown()).expect("标记");
        let schema = serde_json::to_string_pretty(&json_schema()).unwrap() + "\n";
        for (path, want) in [
            (doc_path, doc),
            (root.join("apps/wishledger.d.ts"), typescript()),
            (root.join("apps/schema.json"), schema),
        ] {
            if std::env::var_os("UPDATE_GENERATED").is_some() {
                std::fs::write(&path, &want).unwrap();
            }
            let have = std::fs::read_to_string(&path).unwrap_or_default();
            let same = have.lines().zip(want.lines()).take_while(|(a, b)| a == b);
            assert!(
                have == want,
                "{} 从第 {} 行起过期了，运行 UPDATE_GENERATED=1 cargo test -p wishledger-core generated",
                path.display(),
                same.count() + 1
            );
        }
    }
}
