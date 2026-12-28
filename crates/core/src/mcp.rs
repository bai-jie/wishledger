//! MCP server：把 agent 的能力作为工具，一行一条 JSON-RPC。
//! 只有 `agent::CAPABILITIES` 里的能力；用户命令（批准、改规则等）一概没有。

use std::{
    io::{BufRead, Read, Write},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use serde_json::{Value, json};

use crate::{agent, capability, types::Reply};

/// 发出一个请求：能力、参数、原因。`Err` 是系统本身出错。
pub type Call<'a> = dyn Fn(&str, Value, Option<String>) -> Result<Reply, String> + Sync + 'a;

const MAX_LINE: u64 = 8 << 20;
/// 同时处理几个工具调用。
const MAX_CALLS: usize = 32;
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// 工具名：能力名里的点换成下划线。
pub fn tool_name(capability: &str) -> String {
    capability.replace('.', "_")
}

fn tools() -> Vec<Value> {
    agent::CAPABILITIES
        .iter()
        .filter_map(|c| capability::find(c))
        .map(|c| {
            let mut schema = (c.request)();
            if c.name == "fs.read"
                && let Some(p) = schema["properties"].as_object_mut()
            {
                // 只有应用能用
                p.remove("encoding");
            }
            schema["properties"]["reason"] = json!({
                "type": "string",
                "description": "为什么要做这个操作，用户审批时会看到"
            });
            json!({
                "name": tool_name(c.name),
                "description": format!(
                    "{}。只能用在工作目录里，路径可以写相对路径。{}",
                    c.description,
                    match c.name {
                        "fs.read" => "只能读 UTF-8 的。",
                        "cmd.run" => "要等用户批准；改动在命令结束后才写回，.git 的配置和钩子等位置不写回。每次都是新的环境，后台进程不会保留。",
                        "fs.write" | "fs.edit" => "不能改 .git 和编辑器、agent 的配置。",
                        _ => "",
                    }
                ),
                "inputSchema": schema,
            })
        })
        .collect()
}

/// 回复变成给 agent 看的文字。
fn text(capability: &str, v: &Value) -> String {
    match capability {
        "fs.read" => v["content"].as_str().unwrap_or_default().into(),
        "fs.write" | "fs.edit" => format!("已写入 {}", v["path"].as_str().unwrap_or_default()),
        "cmd.run" => {
            let mut out = match (v["exit_code"].as_i64(), v["stopped"].as_str()) {
                (Some(n), _) => format!("退出码 {n}\n"),
                (_, why) => format!("被中止：{}\n", why.unwrap_or("未知")),
            };
            for (k, name) in [("stdout", "标准输出"), ("stderr", "标准错误")] {
                if let Some(s) = v[k].as_str().filter(|s| !s.is_empty()) {
                    out += &format!("[{name}]\n{}\n", s.trim_end());
                }
            }
            if v["truncated"] == true {
                out += "（输出太长，后面的省略）\n";
            }
            let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
            let changes = list("changes");
            if !changes.is_empty() {
                out += &format!("[改动 {} 处]\n", v["changes_total"]);
                for c in changes.iter().take(50) {
                    let (kind, path) = (c["change"].as_str(), c["path"].as_str());
                    out += &format!("{} {}\n", kind.unwrap_or("?"), path.unwrap_or("?"));
                }
            }
            if let Some(n) = v["not_undoable_total"].as_u64().filter(|n| *n > 0) {
                out += &format!("（其中 {n} 处旧内容太大没有保存，不能撤销）\n");
            }
            let blocked = list("blocked");
            if !blocked.is_empty() {
                out += &format!("[没有写回 {} 处]\n", v["blocked_total"]);
                for b in blocked.iter().take(50) {
                    let (path, why) = (b["path"].as_str(), b["reason"].as_str());
                    out += &format!("{}：{}\n", path.unwrap_or("?"), why.unwrap_or("?"));
                }
            }
            out
        }
        _ => v.to_string(),
    }
}

fn call_tool(params: &Value, call: &Call) -> Result<Value, (i64, String)> {
    let name = params["name"].as_str().unwrap_or_default();
    let capability = agent::CAPABILITIES
        .iter()
        .find(|c| tool_name(c) == name)
        .ok_or((-32602, format!("没有工具 {name:?}")))?;
    let mut args = match &params["arguments"] {
        Value::Null => json!({}),
        a => a.clone(),
    };
    let reason = args
        .as_object_mut()
        .and_then(|a| a.remove("reason"))
        .and_then(|r| r.as_str().map(str::to_string));
    let (text, failed) = match call(capability, args, reason) {
        Ok(Reply::Ok(v)) => (text(capability, &v), false),
        Ok(Reply::Error(e)) => (e.message, true),
        Err(e) => return Err((-32603, e)),
    };
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
}

/// 处理到输入结束。工具调用各用一个线程，所以等审批时仍能处理别的消息。
pub fn serve(mut input: impl BufRead, output: impl Write + Send, call: &Call) {
    let output = Mutex::new(output);
    let running = &AtomicUsize::new(0);
    let send = |v: Value| {
        let mut o = output.lock().unwrap();
        let _ = writeln!(o, "{v}").and_then(|_| o.flush());
    };
    let error = |id: Value, code: i64, message: String| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}});
    std::thread::scope(|s| {
        let mut line = vec![];
        loop {
            line.clear();
            match input.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(n) if n > 0 && (n as u64) < MAX_LINE => {}
                _ => return,
            }
            if line.trim_ascii().is_empty() {
                continue;
            }
            let Ok(m) = serde_json::from_slice::<Value>(&line) else {
                send(error(Value::Null, -32700, "不是有效的 JSON".into()));
                continue;
            };
            // 没有 id 的是通知，不用回答
            let Some(id) = m.get("id").filter(|i| !i.is_null()).cloned() else {
                continue;
            };
            let params = m["params"].clone();
            let result = match m["method"].as_str().unwrap_or_default() {
                "initialize" => {
                    let asked = params["protocolVersion"].as_str().unwrap_or_default();
                    let version = VERSIONS.iter().find(|v| **v == asked);
                    json!({
                        "protocolVersion": version.unwrap_or(&VERSIONS[0]),
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "wishledger", "version": env!("CARGO_PKG_VERSION")},
                    })
                }
                "ping" => json!({}),
                "tools/list" => json!({"tools": tools()}),
                "tools/call" => {
                    let (send, error) = (&send, &error);
                    if running.fetch_add(1, Ordering::Relaxed) >= MAX_CALLS {
                        running.fetch_sub(1, Ordering::Relaxed);
                        send(error(
                            id,
                            -32000,
                            "同时进行的调用太多，等前面的结束再试".into(),
                        ));
                        continue;
                    }
                    s.spawn(move || {
                        let r = call_tool(&params, call);
                        running.fetch_sub(1, Ordering::Relaxed);
                        send(match r {
                            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
                            Err((code, e)) => error(id, code, e),
                        })
                    });
                    continue;
                }
                other => {
                    send(error(id, -32601, format!("不支持 {other:?}")));
                    continue;
                }
            };
            send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
    });
}
