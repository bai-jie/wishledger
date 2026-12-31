//! 消息和账本里共用的数据类型。全部是可序列化的纯数据，不依赖 JS 引擎。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::text::clip;

/// 失败回复的错误类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 没有得到允许
    Denied,
    /// 参数不符合能力的格式
    InvalidArgs,
    NotFound,
    AlreadyExists,
    /// 执行前发现现状和预演时不同
    Changed,
    /// 跨文件系统移动
    CrossDevice,
    Unsupported,
    /// 没有应用实现这种能力，或实现它的应用已停用
    Unavailable,
    Deadlock,
    LimitExceeded,
    Network,
    Timeout,
    /// 往网站提交时，发出去了却没有等到回复：不知道有没有成功，不要自己再试
    Uncertain,
    Failed,
}

/// 失败的回复：错误类型和说明。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{message}")]
pub struct RequestError {
    pub code: ErrorCode,
    pub message: String,
}

impl RequestError {
    /// 说明会截短：里面可能带着请求方给的内容。
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: clip(&message.into(), 1000),
        }
    }
    pub fn failed(message: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::Failed, message.to_string())
    }
}

pub type RequestResult<T = Value> = Result<T, RequestError>;

/// 回复：`{"ok": 内容}` 或 `{"error": {code, message}}`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok(Value),
    Error(RequestError),
}

impl From<RequestResult> for Reply {
    fn from(r: RequestResult) -> Self {
        match r {
            Ok(v) => Reply::Ok(v),
            Err(e) => Reply::Error(e),
        }
    }
}

impl Reply {
    pub fn into_result(self) -> RequestResult {
        match self {
            Reply::Ok(v) => Ok(v),
            Reply::Error(e) => Err(e),
        }
    }
}

/// 请求涉及的资源，用来和权限范围、规则比对。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Resource {
    /// 解析符号链接后的实际路径
    Path(String),
    Domain(String),
    /// 网址本身是密钥的一个地址，写法见 `secrets::address_mark`；里面没有网址
    Address(String),
    /// 事件类型
    Event(String),
    /// 哪台设备的哪个端口，写法见 `ports::refer`
    Port(String),
    /// 用到的密钥在密钥库里的名字
    Secret(String),
    /// 用户刚在应用界面里选的文件：只有文件名，不知道在哪里；没有选、已经用不了的是空文字
    Picked(String),
    /// 一个邮箱里的一个文件夹，写法见 `mail::Place`
    Mailbox(String),
}

/// 预演结果：如果执行，会发生什么。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Preview {
    /// 给人看的一句话
    pub summary: String,
    pub resources: Vec<Resource>,
    /// 预计的回复；失败表示现在执行一定会失败
    pub outcome: Reply,
    /// 确认计划时必须和预演时一致的现状
    pub check: Value,
    /// 执行、撤销和崩溃后核对所需的信息，只有实现能力的 actor 理解
    pub data: Value,
    /// 行为的粗略归类，用来发现“第一次出现的行为”
    pub behavior: String,
    /// 审批时给人看的细节，如文件改动
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// `detail` 不完整，看它批准不了
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl Preview {
    pub fn ok(summary: impl Into<String>, behavior: impl Into<String>, reply: Value) -> Self {
        Self {
            summary: summary.into(),
            resources: vec![],
            outcome: Reply::Ok(reply),
            check: Value::Null,
            data: Value::Null,
            behavior: behavior.into(),
            detail: String::new(),
            truncated: false,
        }
    }
    pub fn failed(summary: impl Into<String>, error: RequestError) -> Self {
        Self {
            outcome: Reply::Error(error),
            ..Self::ok(summary, "", Value::Null)
        }
    }
    pub fn resources(mut self, r: Vec<Resource>) -> Self {
        self.resources = r;
        self
    }
}

/// 事件。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
    /// 发出它的 actor
    pub source: String,
    /// 只交给这个应用（定时、手动触发）；为空则交给所有订阅者
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub target: Option<String>,
}

/// 交给应用的 actor 处理的消息：事件，或别的应用发来的请求。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    Event {
        #[serde(rename = "type")]
        event_type: String,
        payload: Value,
        /// 发出事件的 actor
        source: String,
    },
    Request {
        capability: String,
        args: Value,
        /// 发出请求的应用
        from: String,
    },
}
