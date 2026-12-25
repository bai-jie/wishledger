//! 能力和事件类型的唯一定义。TypeScript 声明、JSON Schema 和 docs/capabilities.md
//! 的表格都由这里生成（见 codegen.rs）。新增能力：加请求/回复类型，再在 `CAPABILITIES`
//! 里加一项，然后在对应的内置 actor 里实现。

use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::HashMap, sync::OnceLock};

use crate::types::{ErrorCode, RequestError, RequestResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// 只读：预演时真的执行
    ReadOnly,
    /// 对外请求但不改变本机状态：预演时也真的执行，发出后收不回
    Outbound,
    /// 会改变外部状态：预演时只返回预计结果
    Mutating,
}

/// 权限范围写什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// 只有系统自己能请求，应用不能申请
    Internal,
    /// 无需权限
    None,
    /// 开 / 关
    Switch,
    /// 只限本应用的数据，开 / 关
    OwnData,
    Folders,
    Domains,
    Events,
}

pub struct CapabilitySpec {
    pub name: &'static str,
    /// 实现它的 actor
    pub actor: &'static str,
    pub description: &'static str,
    pub effect: Effect,
    pub undoable: bool,
    pub scope: ScopeKind,
    /// 清单 `permissions` 里的键
    pub permission: &'static str,
    /// 时间线里的汇总说法，`{n}` 是次数
    pub done: &'static str,
    pub milestone: &'static str,
    pub request: fn() -> Value,
    pub reply: fn() -> Value,
}

fn schema<T: JsonSchema>() -> Value {
    let mut v: Value = SchemaSettings::draft2020_12()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>()
        .into();
    if let Some(o) = v.as_object_mut() {
        o.remove("$schema");
        o.remove("title");
    }
    v
}

/// 任意数据类型的 JSON Schema，给生成物用。
pub fn schema_of<T: JsonSchema>() -> Value {
    schema::<T>()
}

macro_rules! types {
    ($($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident : $t:ty),* $(,)? })*) => {$(
        $(#[$m])*
        #[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($(#[$fm])* pub $f: $t),* }
    )*};
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntryType {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

types! {
    NoArgs {}
    NoReply {}
    FsListArgs {
        /// 目录，绝对路径或以 `~/` 开头
        dir: String,
    }
    FsEntry {
        /// 名称
        name: String,
        /// 类型
        r#type: EntryType,
        /// 大小（字节）
        size: u64,
        /// 修改时间（毫秒时间戳）
        modified_ms: i64,
    }
    FsListReply {
        /// 每一项的名称、类型、大小、修改时间
        entries: Vec<FsEntry>,
        /// 名称不是有效 UTF-8 而没有列出的项数
        skipped: u32,
    }
    FsMoveArgs {
        /// 原路径（只能是普通文件）
        from: String,
        /// 目标路径（含文件名）；已存在时失败，不覆盖
        to: String,
    }
    FsMoveReply {
        /// 实际目标路径
        to: String,
        /// 新建的目录
        created_dirs: Vec<String>,
    }
    LocalTime {
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        /// 1（周一）到 7（周日）
        weekday: u32,
    }
    TimeNowReply {
        /// 毫秒时间戳
        unix_ms: i64,
        /// 带时区的 ISO 8601 时间
        iso: String,
        /// 本地时间的各部分
        local: LocalTime,
    }
    RandomBytesArgs {
        /// 字节数（1～1024）
        #[schemars(range(min = 1, max = 1024))]
        length: u32,
    }
    RandomBytesReply {
        /// 随机字节（每项 0～255）
        bytes: Vec<u8>,
    }
    NotifyArgs {
        /// 标题
        #[schemars(length(max = 200))]
        title: String,
        /// 正文
        #[schemars(length(max = 4000))]
        body: String,
    }
    NotifyReply {
        /// 是否已交给系统
        delivered: bool,
    }
    NetGetArgs {
        /// 网址，只支持 `https://`
        url: String,
    }
    NetGetReply {
        /// 状态码（非 2xx 也算成功的回复，由应用判断）
        status: u16,
        /// 重定向后的最终网址
        url: String,
        /// Content-Type
        content_type: Option<String>,
        /// 正文，按声明的字符集转成文本
        body: String,
    }
    StateGetArgs {
        /// 键
        #[schemars(length(min = 1, max = 200))]
        key: String,
    }
    StateGetReply {
        /// 值，没有时为 null
        value: Value,
    }
    StateSetArgs {
        /// 键
        #[schemars(length(min = 1, max = 200))]
        key: String,
        /// 值，任意 JSON；null 表示删除
        value: Value,
    }
    EventEmitArgs {
        /// 事件类型，必须以“应用 ID.”开头
        r#type: String,
        /// 内容，任意 JSON
        payload: Value,
    }
    ManualEvent {
        /// 用户手动触发了哪个应用
        app: String,
    }
    TimerEvent {
        /// 预定时间（毫秒时间戳）
        scheduled_ms: i64,
        /// 实际时间（毫秒时间戳）
        actual_ms: i64,
        /// 之前错过、合并到这一次的次数
        missed: u32,
    }
}

/// 已实现的能力。
pub static CAPABILITIES: &[CapabilitySpec] = &[
    CapabilitySpec {
        name: "fs.list",
        actor: "fs/main",
        description: "列出目录里的文件",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Folders,
        permission: "fs.list",
        done: "列出目录 {n} 次",
        milestone: "1",
        request: schema::<FsListArgs>,
        reply: schema::<FsListReply>,
    },
    CapabilitySpec {
        name: "fs.move",
        actor: "fs/main",
        description: "移动或重命名文件，不覆盖已有文件，自动新建目标目录",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Folders,
        permission: "fs.move",
        done: "移动了 {n} 个文件",
        milestone: "1",
        request: schema::<FsMoveArgs>,
        reply: schema::<FsMoveReply>,
    },
    CapabilitySpec {
        name: "time.now",
        actor: "time/main",
        description: "当前时间",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::None,
        permission: "time.now",
        done: "读取时间 {n} 次",
        milestone: "1",
        request: schema::<NoArgs>,
        reply: schema::<TimeNowReply>,
    },
    CapabilitySpec {
        name: "random.bytes",
        actor: "random/main",
        description: "随机字节",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::None,
        permission: "random.bytes",
        done: "取随机数 {n} 次",
        milestone: "1",
        request: schema::<RandomBytesArgs>,
        reply: schema::<RandomBytesReply>,
    },
    CapabilitySpec {
        name: "notify",
        actor: "notify/main",
        description: "给用户发通知",
        effect: Effect::Mutating,
        undoable: false,
        scope: ScopeKind::Switch,
        permission: "notify",
        done: "发了 {n} 条通知",
        milestone: "1",
        request: schema::<NotifyArgs>,
        reply: schema::<NotifyReply>,
    },
    CapabilitySpec {
        name: "event.emit",
        actor: "event/main",
        description: "发出事件，启动订阅了它的应用",
        effect: Effect::Mutating,
        undoable: false,
        scope: ScopeKind::Events,
        permission: "event.emit",
        done: "发出 {n} 个事件",
        milestone: "2",
        request: schema::<EventEmitArgs>,
        reply: schema::<NoReply>,
    },
    CapabilitySpec {
        name: "net.get",
        actor: "net/main",
        description: "读取网页（GET）",
        effect: Effect::Outbound,
        undoable: false,
        scope: ScopeKind::Domains,
        permission: "net.get",
        done: "读取网页 {n} 次",
        milestone: "2",
        request: schema::<NetGetArgs>,
        reply: schema::<NetGetReply>,
    },
    CapabilitySpec {
        name: "state.get",
        actor: "state/main",
        description: "读本应用保存的数据",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::OwnData,
        permission: "state",
        done: "读取数据 {n} 次",
        milestone: "2",
        request: schema::<StateGetArgs>,
        reply: schema::<StateGetReply>,
    },
    CapabilitySpec {
        name: "state.set",
        actor: "state/main",
        description: "保存本应用的数据（保留旧值以便撤销）",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::OwnData,
        permission: "state",
        done: "更新数据 {n} 次",
        milestone: "2",
        request: schema::<StateSetArgs>,
        reply: schema::<NoReply>,
    },
];

/// 审批相关或尚未实现的能力：只出现在文档里，应用不能请求。
pub struct OtherCapability {
    pub name: &'static str,
    pub actor: &'static str,
    pub request: &'static str,
    pub reply: &'static str,
    pub scope: &'static str,
    pub undoable: &'static str,
    pub milestone: &'static str,
}

pub static OTHER_CAPABILITIES: &[OtherCapability] = &[
    OtherCapability {
        name: "approval.decide",
        actor: "approval/main",
        request: "待审批的请求及其预演结果",
        reply: "允许 / 拒绝，依据",
        scope: "只有 broker 能请求",
        undoable: "无需",
        milestone: "1",
    },
    OtherCapability {
        name: "approval.ask_llm",
        actor: "approval/llm",
        request: "同上",
        reply: "允许 / 拒绝 / 拿不准，理由、模型",
        scope: "只有 `approval/main` 能请求",
        undoable: "无需",
        milestone: "5",
    },
    OtherCapability {
        name: "approval.ask_user",
        actor: "approval/user",
        request: "同上",
        reply: "允许 / 拒绝 / 没有答复，说明",
        scope: "只有 `approval/main` 能请求",
        undoable: "无需",
        milestone: "5",
    },
];

pub struct EventSpec {
    pub name: &'static str,
    pub actor: &'static str,
    pub payload: Option<fn() -> Value>,
    pub content: &'static str,
    pub milestone: &'static str,
}

pub static EVENTS: &[EventSpec] = &[
    EventSpec {
        name: "manual",
        actor: "manual/main",
        payload: Some(schema::<ManualEvent>),
        content: "",
        milestone: "1",
    },
    EventSpec {
        name: "timer",
        actor: "time/main",
        payload: Some(schema::<TimerEvent>),
        content: "",
        milestone: "2",
    },
    EventSpec {
        name: "<应用 ID>.<名字>",
        actor: "event/main（代应用发出）",
        payload: None,
        content: "由应用决定，任意 JSON",
        milestone: "2",
    },
    EventSpec {
        name: "fs.added",
        actor: "fs/main",
        payload: None,
        content: "新文件的路径",
        milestone: "以后（未实现）",
    },
];

/// 内置应用占用的名字空间：应用 ID 和应用实现的能力都不能用。
pub const RESERVED: &[&str] = &[
    "approval",
    "fs",
    "time",
    "random",
    "notify",
    "net",
    "state",
    "event",
    "manual",
    "timer",
    "wishledger",
];

/// 应用能请求的能力。
pub fn for_apps() -> impl Iterator<Item = &'static CapabilitySpec> {
    CAPABILITIES
        .iter()
        .filter(|c| c.scope != ScopeKind::Internal)
}

pub fn find(name: &str) -> Option<&'static CapabilitySpec> {
    CAPABILITIES.iter().find(|c| c.name == name)
}

/// 按清单 `permissions` 的键查范围类型。
pub fn permission_scope(key: &str) -> Option<ScopeKind> {
    CAPABILITIES
        .iter()
        .find(|c| c.permission == key && !matches!(c.scope, ScopeKind::Internal | ScopeKind::None))
        .map(|c| c.scope)
}

struct Validators {
    request: jsonschema::Validator,
    reply: jsonschema::Validator,
}

fn validators(name: &str) -> Option<&'static Validators> {
    static CACHE: OnceLock<HashMap<&'static str, Validators>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            CAPABILITIES
                .iter()
                .map(|c| {
                    let make = |s: Value| jsonschema::validator_for(&s).expect("内置能力的格式");
                    let v = Validators {
                        request: make((c.request)()),
                        reply: make((c.reply)()),
                    };
                    (c.name, v)
                })
                .collect()
        })
        .get(name)
}

pub fn check_schema(v: &jsonschema::Validator, value: &Value, what: &str) -> RequestResult<()> {
    v.validate(value).map_err(|e| {
        let at = e.instance_path().to_string();
        let at = if at.is_empty() {
            String::new()
        } else {
            format!("（{at}）")
        };
        // 不带上值本身：可能很大
        let e = e.masked();
        RequestError::new(ErrorCode::InvalidArgs, format!("{what}不符合格式{at}：{e}"))
    })
}

pub fn check_request(name: &str, args: &Value) -> RequestResult<()> {
    match validators(name) {
        Some(v) => check_schema(&v.request, args, "请求的参数"),
        None => Ok(()),
    }
}

pub fn check_reply(name: &str, reply: &Value) -> RequestResult<()> {
    match validators(name) {
        Some(v) => check_schema(&v.reply, reply, "回复"),
        None => Ok(()),
    }
}

pub fn parse<T: DeserializeOwned>(args: &Value) -> RequestResult<T> {
    serde_json::from_value(args.clone()).map_err(|e| {
        RequestError::new(ErrorCode::InvalidArgs, format!("请求的参数不符合格式：{e}"))
    })
}

pub fn to_value<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).expect("可序列化的数据")
}
