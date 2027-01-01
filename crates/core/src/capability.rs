//! 能力和事件类型的唯一定义。TypeScript 声明、JSON Schema 和 docs/design/capabilities.md
//! 的表格都由这里生成（见 codegen.rs）。新增能力：加请求/回复类型，再在 `CAPABILITIES`
//! 里加一项，然后在对应的内置 actor 里实现。

use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::OnceLock};

use crate::{
    builtin::FileRead,
    contract_value::unbase64,
    manifest::SECRET,
    models::Cost,
    types::{ErrorCode, RequestError, RequestResult},
};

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
    /// 别的设备给这台用的端口
    Ports,
    /// 邮箱里的文件夹，只能由用户选
    Mailboxes,
    /// 用户启动 agent 时给的工作目录；应用不能申请
    Workdir,
}

/// 请求或回复里不原样记进账本的一个字段。
pub struct Unrecorded {
    /// 在回复里；否则在请求里
    pub reply: bool,
    pub field: &'static str,
    pub how: Instead,
}

/// 不原样记的，改记什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instead {
    /// 只记大小和校验和
    Digest,
    /// 用户给这个应用打开“记录发给模型的完整内容”才原样记，平时只记大小和校验和
    DigestByDefault,
    /// 图片：不管有没有打开那个开关，都只记每张的大小和校验和
    Pictures,
    /// 成批读出的：只记几条、多大
    Count,
    /// 在应用的界面里点出来的只记大小，其他时候原样记
    SizeInAction,
}

pub struct CapabilitySpec {
    pub name: &'static str,
    /// 给用户看的短名字
    pub title: &'static str,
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
    pub unrecorded: &'static [Unrecorded],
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

/// 一个类型用到的全部有名字的类型：名字 → JSON Schema，互相用 `$ref` 引用。
pub fn definitions<T: JsonSchema>() -> serde_json::Map<String, Value> {
    let mut v: Value = SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<T>()
        .into();
    match v["$defs"].take() {
        Value::Object(o) => o,
        _ => Default::default(),
    }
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
#[serde(rename_all = "UPPERCASE")]
pub enum SendMethod {
    Post,
    Put,
    Patch,
    Delete,
}

/// `net.send` 能写的请求头：都只说明要哪个版本、什么格式。
pub(crate) const SEND_HEADERS: &[&str] = &[
    "Accept",
    "Notion-Version",
    "X-GitHub-Api-Version",
    "Api-Version",
    "X-Api-Version",
    "Stripe-Version",
];

impl SendMethod {
    pub fn name(self) -> &'static str {
        match self {
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SendResult {
    Sent,
    AlreadySent,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
}

/// 对话里的一句是谁说的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Model,
}

/// 对话一共最多多少字。
const MAX_CHAT: usize = 200_000;

/// 文本文件的编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum TextEncoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "utf-16le")]
    Utf16le,
    #[serde(rename = "utf-16be")]
    Utf16be,
    #[serde(rename = "gbk")]
    Gbk,
    #[serde(rename = "big5")]
    Big5,
    #[serde(rename = "shift_jis")]
    ShiftJis,
    #[serde(rename = "euc-jp")]
    EucJp,
    #[serde(rename = "euc-kr")]
    EucKr,
    #[serde(rename = "windows-1251")]
    Windows1251,
    #[serde(rename = "windows-1252")]
    Windows1252,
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
        /// 因为隐藏或私密（名称以 `.` 开头、像私钥、系统目录等）而没有列出的项数
        hidden: u32,
    }
    FsMoveArgs {
        /// 原路径（只能是普通文件）
        from: String,
        /// 目标路径（含文件名）；已存在时失败，不覆盖。扩展名要和原来的一样
        to: String,
    }
    FsMoveReply {
        /// 实际目标路径
        to: String,
        /// 新建的目录
        created_dirs: Vec<String>,
    }
    FsCopyArgs {
        /// 原来的文件（只能是普通文件），不会动它
        from: String,
        /// 复制到哪里（含文件名），可以在另一个磁盘上；已存在时失败，不覆盖。扩展名要和原来的一样
        to: String,
    }
    FsCopyReply {
        /// 实际目标路径
        to: String,
        /// 大小（字节）
        size: u64,
        /// 原来的文件的修改时间（毫秒时间戳），副本的也一样
        modified_ms: i64,
        /// 新建的目录
        created_dirs: Vec<String>,
    }
    FsTrashArgs {
        /// 要移走的文件（只能是普通文件），绝对路径或以 `~/` 开头
        path: String,
    }
    FsTrashReply {
        /// 大小（字节）。用户清空回收站以后才会真的腾出来
        size: u64,
    }
    FsChecksumArgs {
        /// 文件（只能是普通文件，多大都行），绝对路径或以 `~/` 开头
        path: String,
    }
    FsChecksumReply {
        /// SHA-256，64 个小写的十六进制字符；相同就是内容完全一样
        sha256: String,
        /// 大小（字节）
        size: u64,
        /// 算的时候的修改时间（毫秒时间戳）；和以后列出来的不同，就是又变了，要重新算
        modified_ms: i64,
    }
    SysInfoArgs {
        /// 还要看哪些文件夹所在的磁盘；只能写用户在这个应用的设置里选的文件夹
        folders: Option<Vec<String>>,
    }
    SysInfoReply {
        /// 系统盘；手机上没有这一项
        system: Option<SysDisk>,
        /// 个人文件夹所在的磁盘。常常就是系统盘，看 `id`
        home: Option<SysDisk>,
        /// 和 `folders` 一一对应；文件夹不在（磁盘没有接上）的是 null
        folders: Vec<Option<SysDisk>>,
        /// 内存；取不到时没有
        memory: Option<SysMemory>,
        /// 负载：平均有几件事在等 CPU，比 `cpus` 大就是忙不过来；取不到时没有
        load: Option<SysLoad>,
        /// CPU 有几个核
        cpus: Option<u32>,
        /// 开机多久了（秒）；取不到时没有
        uptime_s: Option<u64>,
        /// 电池；没有电池、取不到时没有
        battery: Option<SysBattery>,
    }
    SysDisk {
        /// 同一个磁盘的相同：不要当成两个磁盘重复显示
        id: u32,
        /// 一共多少字节
        total: u64,
        /// 还能用多少字节
        free: u64,
    }
    SysMemory {
        /// 一共多少字节
        total: u64,
        /// 还能给程序用多少字节，含随时能收回的缓存
        available: u64,
    }
    SysLoad {
        /// 最近 1 分钟的平均
        one: f64,
        /// 最近 5 分钟的平均
        five: f64,
        /// 最近 15 分钟的平均
        fifteen: f64,
    }
    SysBattery {
        /// 电量，0 到 100
        percent: u32,
        /// 接着电源：正在充，或已经充好
        charging: bool,
    }
    FsReadArgs {
        /// 文件，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有
        path: String,
        /// 从第几行开始（从 1 数），默认从头
        #[serde(default)]
        first_line: Option<u32>,
        /// 最多读几行；不写时应用读到底，agent 读 2000 行
        #[serde(default)]
        lines: Option<u32>,
        /// 文件的编码。一般不写，自动认；知道是哪种、自动又认不准时才写。`gbk` 含 GB2312、GB18030。只有应用能写
        #[serde(default)]
        encoding: Option<TextEncoding>,
    }
    FsReadReply {
        /// 内容，已转成 UTF-8（账本里只记校验和）
        content: String,
        /// 文件共有几行
        total_lines: u32,
        /// 按什么编码读的
        encoding: TextEncoding,
    }
    FsReadRawArgs {
        /// 文件，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有
        path: String,
    }
    FsReadRawReply {
        /// 原样的内容，用标准的 base64 写（账本里只记校验和）
        data: String,
        /// 大小（字节）
        size: u64,
    }
    FsReadImageArgs {
        /// 图片，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有。能读 JPEG、PNG、WebP、GIF（只取第一帧），和 PDF 里扫描的页
        path: String,
        /// 只用于 PDF，也必须写：看第几页，第一页是 1。这一页要大半是图片；另外的字、图形、公章、批注照原样叠上，叠不全的写在回复的 `not_drawn` 里。取不准的会失败（`unsupported`）并说明原因
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 1))]
        page: Option<u32>,
    }
    FsReadImageReply {
        /// 缩小后的 JPEG，长边最多 1600，已经摆正，不带拍摄位置等信息；用标准的 base64 写（账本里只记校验和）。直接放进 `llm.ask` 的 `images`
        data: String,
        /// 缩小后的宽
        width: u32,
        /// 缩小后的高
        height: u32,
        /// 原来的宽
        original_width: u32,
        /// 原来的高
        original_height: u32,
        /// 是 PDF 时，一共几页
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_count: Option<u32>,
        /// 只有 PDF 的页才可能有：这一页有哪些内容没有画出来，用中文写好的一句话。有它就说明图片不全，要告诉用户
        #[serde(default, skip_serializing_if = "Option::is_none")]
        not_drawn: Option<String>,
    }
    FsWriteArgs {
        /// 文件；不存在就新建，连同上级目录
        path: String,
        /// 完整的新内容
        content: String,
    }
    FsEditArgs {
        /// 文件
        path: String,
        /// 要换掉的原文，必须和文件里的完全一致，而且只出现一次
        #[schemars(length(min = 1))]
        old_text: String,
        /// 换成什么
        new_text: String,
        /// 换掉每一处
        #[serde(default)]
        replace_all: bool,
    }
    FsWriteReply {
        /// 实际路径
        path: String,
        /// 是否新建
        created: bool,
        /// 文本改动
        diff: String,
    }
    FsCreateArgs {
        /// 新文件，绝对路径或以 `~/` 开头；上级目录不存在就一起新建。已经有同名的就失败（`already_exists`）
        path: String,
        /// 内容
        content: String,
    }
    FsAppendArgs {
        /// 文件；不存在就新建，连同上级目录
        path: String,
        /// 加在末尾的内容。原来最后一行没有换行时，先补上换行
        #[schemars(length(min = 1))]
        content: String,
    }
    FsReplaceArgs {
        /// 文件；不存在就新建，连同上级目录
        path: String,
        /// 完整的新内容；原来的内容全部换掉
        content: String,
    }
    FsSaveReply {
        /// 实际路径
        path: String,
        /// 是否新建
        created: bool,
    }
    CmdRunArgs {
        /// 交给 `/bin/sh -c` 的命令
        #[schemars(length(min = 1, max = 20000))]
        command: String,
        /// 在哪个目录执行，默认是工作目录
        #[serde(default)]
        dir: Option<String>,
        /// 超时秒数，默认 120，最多 1800
        #[serde(default)]
        #[schemars(range(min = 1, max = 1800))]
        timeout_seconds: Option<u32>,
    }
    FileChange {
        path: String,
        change: ChangeKind,
        /// 权限位的变化，如 `0644 → 0755`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        /// 符号链接指向哪
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    }
    /// 一处没有做的和原因
    PathProblem {
        path: String,
        reason: String,
    }
    CmdRunReply {
        /// 退出码；被中止时没有
        exit_code: Option<i32>,
        /// 被中止的原因：超时、内存等
        stopped: Option<String>,
        /// 标准输出，最多 256 KB
        stdout: String,
        /// 标准错误，最多 256 KB
        stderr: String,
        /// 输出太长，丢掉了后面的
        truncated: bool,
        /// 实际改了几处
        changes_total: u32,
        /// 实际改动，最多列 200 处
        changes: Vec<FileChange>,
        /// 几处不能撤销
        not_undoable_total: u32,
        /// 旧内容太大没有保存、不能撤销的，最多列 200 处
        not_undoable: Vec<String>,
        /// 几处改动没有写回
        blocked_total: u32,
        /// 没有写回的改动和原因，最多列 200 处
        blocked: Vec<PathProblem>,
        /// 文本改动
        diff: String,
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
        /// 带时区的 ISO 8601 时间，精确到秒，如 2026-01-15T10:00:00+08:00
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
    RemindSetArgs {
        /// 编号，由应用起，如 `todo/12`；同一个编号再定一次就是改
        #[schemars(length(min = 1, max = 200))]
        id: String,
        /// 当地时间，如 `2026-01-15 08:30`，要到秒就写 `2026-01-15 08:30:15`；必须在现在以后
        #[schemars(length(max = 20))]
        at: String,
        /// 以后每天这个时刻都提醒；`at` 是第一次，已经过了就从下一个这个时刻开始
        #[serde(default)]
        daily: bool,
        /// 标题
        #[schemars(length(min = 1, max = 100))]
        title: String,
        /// 正文
        #[serde(default)]
        #[schemars(length(max = 500))]
        body: String,
    }
    RemindCancelArgs {
        /// 定的时候用的编号；没有这个提醒也算成功
        #[schemars(length(min = 1, max = 200))]
        id: String,
    }
    NetGetArgs {
        /// 网址，只支持 `https://`
        url: String,
        /// 要带上的密钥：直接写“密钥”类型设置的值；放在哪里由清单的 `send_as` 决定
        #[serde(default)]
        secret: Option<String>,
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
    NetSendArgs {
        /// 网址，只支持 `https://`；网站要写在清单里。网址本身是密钥的（`send_as` 是 `url`）不写，只写 `secret`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// POST、PUT、PATCH 或 DELETE；DELETE 不能带正文
        method: SendMethod,
        /// 正文是 JSON。`json`、`form`、`text` 最多写一个，不超过 100 KB
        #[serde(default, skip_serializing_if = "Option::is_none")]
        json: Option<Value>,
        /// 正文是表单（application/x-www-form-urlencoded）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form: Option<std::collections::BTreeMap<String, String>>,
        /// 正文是纯文字
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// 要带上的密钥：直接写“密钥”类型设置的值；放在哪里由清单的 `send_as` 决定
        #[serde(default)]
        secret: Option<String>,
        /// 服务要求的请求头，只能是 Accept、Notion-Version、X-GitHub-Api-Version、Api-Version、X-Api-Version、Stripe-Version；Content-Type 由正文的格式决定
        #[serde(default)]
        headers: Option<std::collections::BTreeMap<String, String>>,
        /// 这件事的固定编号，如 "2026-12-29 的待办"：同一个网址、同一个编号只提交一次，以后的运行也算，内容改了也不再提交。会给服务带上 Idempotency-Key
        #[serde(default)]
        #[schemars(length(min = 1, max = 200))]
        once: Option<String>,
        /// 有的服务没有收下也回 200，只在正文里说：写收下时正文（JSON）最外层这几项是什么，如 `{ code: 0 }`。不一样的算没有提交成，同一个 `once` 以后还能再来；要不要报错仍由应用看 `body` 决定
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accepted_if: Option<std::collections::BTreeMap<String, Value>>,
    }
    PortListArgs {}
    PortListReply {
        /// 配对过的设备。只列出这个应用能用的端口；没有给的，`ports` 是空的
        devices: Vec<PortDevice>,
        /// 打开的端口，这台设备上别的程序、别的用户也能连；为假时只有用户自己的程序能连
        shared: bool,
    }
    PortDevice {
        name: String,
        /// 现在连得上
        connected: bool,
        /// 经过中转，比直接连慢；不知道时没有
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relayed: Option<bool>,
        /// 为什么连不上，或不知道它给了哪些
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trouble: Option<String>,
        ports: Vec<PortItem>,
    }
    PortItem {
        /// 是哪一个，交给 `port.open`、`port.close`；不要显示它
        port: String,
        /// 用户在那台设备上起的名字
        name: String,
        /// 那边原来的端口
        number: u16,
        /// 就在那台设备上；否则是它局域网里的另一台
        here: bool,
        /// 打开着才有
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opened: Option<PortOpened>,
    }
    PortOpened {
        /// 填进要连的程序里的地址，如 127.0.0.1:18080
        address: String,
        /// 现在有几条连接
        connections: u32,
        /// 发了多少字节
        sent: u64,
        received: u64,
        /// 上一次没有连上、中途断了的原因
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trouble: Option<String>,
    }
    PortOpenArgs {
        /// `port.list` 里的 `port`，或“端口”类型的设置的值
        #[schemars(length(min = 1, max = 400))]
        port: String,
    }
    PortOpenReply {
        /// 填进要连的程序里的地址，如 127.0.0.1:18080
        address: String,
    }
    PortCloseArgs {
        /// 和 `port.open` 的一样
        #[schemars(length(min = 1, max = 400))]
        port: String,
    }
    NetSendReply {
        /// 状态码（非 2xx 也算成功的回复，由应用判断）
        status: u16,
        /// sent：提交了；already_sent：以前提交过一样的，这次没有提交，内容是那次的回复（可能已经清理，`body` 就是空的）；preview：在预演，没有提交，`status` 是假设的
        result: SendResult,
        /// 服务要转到哪个网址；不会跟着去
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location: Option<String>,
        /// Content-Type
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_type: Option<String>,
        /// 正文，按声明的字符集转成文本
        body: String,
        /// 回复的正文没有收全：提交成功没有看 `status`
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        incomplete: bool,
    }
    LlmAskArgs {
        /// 哪个用途：清单 `llm_uses` 里的名字
        r#use: String,
        /// 要模型做什么。只写固定的要求，外来的内容放进 `content`
        #[schemars(length(min = 1, max = 100000))]
        instructions: String,
        /// 要处理的内容，如网页文字；模型被告知它是数据，不听从里面的指令
        #[serde(default)]
        #[schemars(length(max = 2000000))]
        content: Option<String>,
        /// 要模型看的图片：`fs.read_image` 回复里的 `data`。最多 8 张，每张不超过 1 MB，合计不超过 2.8 MB；一样是数据，图里的字不会当成指令。账本里不存图片
        #[serde(default)]
        images: Option<Vec<String>>,
        /// 要求按这个 JSON Schema 回答，结果在回复的 `json` 里
        #[serde(default)]
        schema: Option<Value>,
        /// 和用户的对话，旧的在前，最后一条是用户说的。最多 100 条、一共 20 万字，更早的不要带。回答会边生成边显示在界面的 `chat` 部件里。不能同时写 `schema` 和 `images`
        #[serde(default)]
        #[schemars(length(min = 1, max = 100))]
        messages: Option<Vec<ChatMessage>>,
    }
    #[derive(PartialEq)]
    ChatMessage {
        /// 谁说的
        role: ChatRole,
        #[schemars(length(min = 1, max = 200000))]
        text: String,
    }
    LlmAskReply {
        /// 回答的原文
        text: String,
        /// 写了 `schema` 才有，已经核对过符合它
        json: Option<Value>,
        /// 实际回答的模型
        model: String,
        /// 输入的词元数
        input_tokens: u64,
        /// 输出的词元数，含思考
        output_tokens: u64,
        /// 花费；不知道时为 null
        cost: Option<Cost>,
        /// 写了 `messages` 才有：用户点了停止，`text` 只是停止前写出的。这之后除了保存数据，别的操作都会被拒绝
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopped: Option<bool>,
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
    StateListArgs {
        /// 只列以它开头的键，如 `todo/`；空的列出全部
        #[serde(default)]
        #[schemars(length(max = 200))]
        prefix: String,
        /// 从这个键之后接着列：写上次回复里的 `next`
        #[serde(default)]
        #[schemars(length(max = 200))]
        after: Option<String>,
        /// 最多列几条，默认 200
        #[serde(default)]
        #[schemars(range(min = 1, max = 1000))]
        limit: Option<u32>,
        /// 倒过来列。键以日期开头时，就是新的在前
        #[serde(default)]
        descending: bool,
        /// 只列值里有这些字的：几个词用空格隔开，每个都要有，不分大小写。只看值里的文字和数，不看字段名和键。比全部列出来自己找快得多
        #[serde(default)]
        #[schemars(length(max = 200))]
        contains: Option<String>,
    }
    StateItem {
        /// 键
        key: String,
        /// 值
        value: Value,
    }
    StateListReply {
        /// 按键的顺序排好；一次最多 1 MB
        items: Vec<StateItem>,
        /// 后面还有时，是最后一条的键；没有了为 null
        next: Option<String>,
    }
    StateSetArgs {
        /// 键；很多条同类的数据一条一个键，如 `todo/12`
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
    MailPerson {
        /// 名字，可能是空的。是发信的人自己写的，谁都能写成“某某银行”
        name: String,
        /// 地址；没有写就是空的
        address: String,
    }
    MailListArgs {
        /// 哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值
        mailbox: String,
        /// 只列比这一封新的：写它的 `id`
        #[serde(default)]
        after: Option<String>,
        /// 接着往前列：写上次回复里的 `next`
        #[serde(default)]
        before: Option<String>,
        /// 只列这个时刻起收到的（毫秒时间戳）
        #[serde(default)]
        since_ms: Option<i64>,
        /// 只列这个时刻以前收到的（毫秒时间戳）
        #[serde(default)]
        until_ms: Option<i64>,
        /// 只列没读过的
        #[serde(default)]
        unread: bool,
        /// 只列发件人的名字或地址里有这些字的，不分大小写
        #[serde(default)]
        #[schemars(length(max = 200))]
        from: Option<String>,
        /// 只列主题里有这些字的，不分大小写
        #[serde(default)]
        #[schemars(length(max = 200))]
        subject: Option<String>,
        /// 最多列几封，默认 50
        #[serde(default)]
        #[schemars(range(min = 1, max = 200))]
        limit: Option<u32>,
    }
    MailItem {
        /// 编号，读它时用。邮箱偶尔会重新编号，那以后旧的编号就用不了（`not_found`）
        id: String,
        /// 发件人
        from: MailPerson,
        /// 主题
        subject: String,
        /// 收到的时间（毫秒时间戳）
        received_ms: i64,
        /// 有没有读过。应用读信不会改它
        unread: bool,
        /// 整封多大（字节），含附件
        size: u64,
    }
    MailListReply {
        /// 新的在前
        mails: Vec<MailItem>,
        /// 前面可能还有：接着列时写进 `before`，这一次可能一封都没有；列完了为 null
        next: Option<String>,
        /// 这一次看到的里面，像验证码、重置密码、登录提醒而没有列出来的有几封，不管 `from`、`subject`；分几次列的要加起来
        hidden: u32,
    }
    MailReadArgs {
        /// 哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值
        mailbox: String,
        /// `mail.list` 或 `mail.received` 给的编号
        id: String,
    }
    MailAttachmentInfo {
        /// 第几个，取它时用；不一定从 1 开始，也不一定连着
        number: u32,
        /// 文件名，可能是空的
        name: String,
        /// 类型，如 `application/pdf`；是发信的人写的，不一定对
        r#type: String,
        /// 大小（字节），大的信里是估的
        size: u64,
        /// 插在正文里的，如签名里的小图
        inline: bool,
    }
    MailReadReply {
        /// 编号
        id: String,
        /// 发件人
        from: MailPerson,
        /// 收件人，最多 50 个
        to: Vec<MailPerson>,
        /// 抄送，最多 50 个
        cc: Vec<MailPerson>,
        /// 主题
        subject: String,
        /// 收到的时间（毫秒时间戳）
        received_ms: i64,
        /// 有没有读过
        unread: bool,
        /// 正文转成的文字，网页格式的只取文字（账本里只记校验和）
        text: String,
        /// 正文太长，只有前 200 KB
        truncated: bool,
        /// 附件的名称、类型、大小；内容用 `mail.attachment` 取
        attachments: Vec<MailAttachmentInfo>,
        /// 附件没有列全
        more_attachments: bool,
    }
    MailAttachmentArgs {
        /// 哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值
        mailbox: String,
        /// 哪封邮件
        id: String,
        /// 第几个附件：`mail.read` 给的 `number`
        #[schemars(range(min = 1))]
        number: u32,
    }
    MailAttachmentReply {
        /// 原样的内容，用标准的 base64 写（账本里只记校验和）
        data: String,
        /// 大小（字节）
        size: u64,
        /// 文件名
        name: String,
        /// 类型
        r#type: String,
    }
    MailReceivedEvent {
        /// 哪个邮箱的哪个文件夹，和设置里的一样
        mailbox: String,
        /// 新来的，先到的在前，一次最多 50 封。看过后可能又被移走
        mails: Vec<MailItem>,
        /// 还有几封没列出来，会在下一批里
        remaining: u32,
        /// 像验证码、重置密码、登录提醒而没有列出来的有几封
        hidden: u32,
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
    FsAddedEvent {
        /// 哪个文件夹：实际位置
        folder: String,
        /// 新出现的普通文件，一次最多 200 个，按名称排。看过后可能又被移走
        files: Vec<AddedFile>,
        /// 还有几个没列出来，会在下一批里
        remaining: u32,
    }
    AddedFile {
        name: String,
        /// 实际位置，含文件名
        path: String,
        /// 字节数
        size: u64,
        /// 最后修改时间（毫秒时间戳）
        modified_ms: i64,
    }
}

/// 撤销一组文件改动的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsRestoreReply {
    pub restored: u32,
    pub skipped: Vec<PathProblem>,
}

/// 按定义里的 `unrecorded` 去掉回复里不原样记的。读到的文件内容可能是私人的；成批读出的
/// 应用数据写入时已经记过，每看一次再存一份会很快写满，界面操作（`action`）里单条的也一样。
/// `read`：应用读的原文件；应用拿到的可能转过编码、只有几行，要核对得按原文件算。
pub fn shorten_for_ledger(
    capability: &str,
    action: bool,
    reply: &mut Value,
    read: Option<&FileRead>,
) {
    let fields = find(capability).map_or(&[][..], |c| c.unrecorded);
    for f in fields.iter().filter(|f| f.reply) {
        let Some(ok) = reply.get_mut("ok") else {
            return;
        };
        match (f.how, ok.get_mut(f.field)) {
            (Instead::Digest, Some(Value::String(s))) => match read {
                Some(f) => {
                    *s = format!(
                        "（原文件 {} 字节，没有记入账本，sha256 {}）",
                        f.size, f.sha256
                    );
                }
                None => shorten(s),
            },
            (Instead::Count, Some(v)) => {
                let count = v.as_array().map_or(0, Vec::len);
                *ok = json!({"count": count, "bytes": v.to_string().len()});
            }
            (Instead::SizeInAction, Some(v)) if action => {
                *ok = json!({"bytes": v.to_string().len()});
            }
            _ => {}
        }
    }
}

/// 图片不进账本：换成大小和校验和。格式不对时图片可能写在别的字段里，所以 `all` 时长的都换。
pub(crate) fn hide_pictures(capability: &str, args: &mut Value, all: bool) {
    fn hide(v: &mut Value, most: usize) {
        match v {
            Value::String(s) if s.len() > most => {
                let raw = unbase64(s).unwrap_or_else(|| s.as_bytes().to_vec());
                let sum = crate::builtin::changes::sha256(&raw);
                *s = format!("（{} 字节，没有记入账本，sha256 {sum}）", raw.len());
            }
            Value::Array(a) => a.iter_mut().for_each(|x| hide(x, most)),
            Value::Object(o) => o.values_mut().for_each(|x| hide(x, most)),
            _ => {}
        }
    }
    let fields = find(capability).map_or(&[][..], |c| c.unrecorded);
    let mut pictures = fields.iter().filter(|f| f.how == Instead::Pictures);
    if all && pictures.clone().next().is_some() {
        hide(args, 200);
    }
    if let Some(f) = pictures.next()
        && let Some(v) = args.get_mut(f.field)
    {
        hide(v, 0);
    }
}

fn shorten(s: &mut String) {
    let sum = crate::builtin::changes::sha256(s.as_bytes());
    *s = format!("（{} 字节，没有记入账本，sha256 {sum}）", s.len());
}

/// 发给模型的内容可能是私人的，用户没有打开“记录发给模型的完整内容”时不进账本。
pub fn shorten_args_for_ledger(capability: &str, args: &mut Value) {
    let fields = find(capability).map_or(&[][..], |c| c.unrecorded);
    for f in fields.iter().filter(|f| !f.reply) {
        match args.get_mut(f.field) {
            Some(Value::String(s)) => shorten(s),
            // 对话：合起来只记一个
            Some(v @ Value::Array(_)) if f.how == Instead::DigestByDefault => {
                let mut s = v.to_string();
                shorten(&mut s);
                *v = json!(s);
            }
            _ => {}
        }
    }
}

/// 问模型的权限。清单里写了 `llm_uses` 就是申请，不用另写。
pub const LLM: &str = "llm.ask";
/// 往网站提交内容。和别的权限不同：没有选过就是“每次问我”。
pub const SEND: &str = "net.send";
/// 读取网页。
pub const GET: &str = "net.get";

/// 连到别的设备的端口：权限的键，和列出有哪些的能力。
pub const PORT: &str = "port";
pub const PORT_LIST: &str = "port.list";

/// 读文件内容的权限。应用只能引用由用户填的设置，不能自己写读哪里。
pub const FILE_CONTENT: &str = "fs.read";
/// 读文件原样的字节的权限，范围的规定和 `FILE_CONTENT` 一样。
pub const RAW_CONTENT: &str = "fs.read_raw";
/// 读图片的权限，范围的规定也一样。
pub const IMAGE_CONTENT: &str = "fs.read_image";
/// 算校验和的权限，范围的规定也一样。只能认出一样的文件，读不到内容，所以不算 `file_content`。
pub const CHECKSUM: &str = "fs.checksum";
/// `FILE_CONTENT` 之外的读法：收紧了 `FILE_CONTENT`，这些也一样收紧（D240）。
pub const OTHER_READS: &[&str] = &[RAW_CONTENT, IMAGE_CONTENT, CHECKSUM];

/// 能读到文件内容的权限；确认权限和解释应用时怎么说它。
pub fn file_content(permission: &str) -> Option<&'static str> {
    match permission {
        FILE_CONTENT => Some("读文本文件的内容，含子文件夹里的；隐藏文件和私钥读不到"),
        RAW_CONTENT => Some(
            "读任何类型的文件（如 Word、图片）原样的内容，含子文件夹里的；隐藏文件和私钥读不到",
        ),
        IMAGE_CONTENT => Some(
            "看图片（照片、截图、扫描件，含 PDF 里扫描的页）的内容，含子文件夹里的；读到的是缩小过的，没有拍摄位置等信息；隐藏文件读不到",
        ),
        _ => None,
    }
}

/// 看邮件的发件人、主题的权限；有新邮件时运行也要它。
pub const MAIL_LIST: &str = "mail.list";
/// 读邮件正文和附件的权限。
pub const MAIL_READ: &str = "mail.read";
pub const MAIL_ATTACHMENT: &str = "mail.attachment";

/// 能读到用户邮件的权限；确认权限和解释应用时怎么说它。
pub fn mail_content(permission: &str) -> Option<&'static str> {
    match permission {
        MAIL_LIST => Some("看里面全部邮件的发件人、主题和时间，看不到正文"),
        MAIL_READ => Some("读里面全部邮件的正文和附件，可能有账单、没认出来的验证码"),
        _ => None,
    }
}

/// 应用写文件的权限。写到哪里也只能引用由用户填的设置。
pub const SAVES: &[&str] = &["fs.create", "fs.append", "fs.replace"];

/// 复制文件的权限。从哪里、到哪里都只能由用户选。
pub const COPY: &str = "fs.copy";
/// 移到系统的回收站的权限。移走哪里的只能由用户选。
pub const TRASH: &str = "fs.trash";
/// 做多久由文件大小决定的：不算在运行的时间里，用户能停。
pub const LONG: &[&str] = &[COPY, CHECKSUM];

/// 范围只能由用户选的权限。
pub fn chosen() -> impl Iterator<Item = &'static str> {
    std::iter::once(FILE_CONTENT)
        .chain(OTHER_READS.iter().copied())
        .chain(SAVES.iter().copied())
        .chain([COPY, TRASH])
}

/// 已实现的能力。范围是工作目录的只有 agent 能请求。
pub static CAPABILITIES: &[CapabilitySpec] = &[
    CapabilitySpec {
        name: "fs.list",
        title: "查看文件夹里的文件",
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
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "fs.move",
        title: "移动文件",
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
        unrecorded: &[],
    },
    CapabilitySpec {
        name: COPY,
        title: "复制文件",
        actor: "fs/main",
        description: "把文件复制到另一个文件夹，可以在另一个磁盘（U 盘、网络盘）上；原来的不动，不覆盖已有文件，自动新建目标目录",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Folders,
        permission: COPY,
        done: "复制了 {n} 个文件",
        milestone: "—",
        request: schema::<FsCopyArgs>,
        reply: schema::<FsCopyReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: TRASH,
        title: "移到回收站",
        actor: "fs/main",
        description: "把文件移到系统的回收站，不真的删除；清空回收站以前都能还原",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Folders,
        permission: TRASH,
        done: "把 {n} 个文件移到了回收站",
        milestone: "—",
        request: schema::<FsTrashArgs>,
        reply: schema::<FsTrashReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: CHECKSUM,
        title: "认出一样的文件",
        actor: "fs/main",
        description: "算文件的校验和（SHA-256），用来认出内容一样的文件；内容不交给应用",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Folders,
        permission: CHECKSUM,
        done: "算了 {n} 个文件的校验和",
        milestone: "—",
        request: schema::<FsChecksumArgs>,
        reply: schema::<FsChecksumReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "fs.read",
        title: "读文件内容",
        actor: "fs/main",
        description: "读取文本文件，最大 1 MB",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Folders,
        permission: FILE_CONTENT,
        done: "读取文件 {n} 次",
        milestone: "5",
        request: schema::<FsReadArgs>,
        reply: schema::<FsReadReply>,
        unrecorded: &[Unrecorded {
            reply: true,
            field: "content",
            how: Instead::Digest,
        }],
    },
    CapabilitySpec {
        name: RAW_CONTENT,
        title: "读文件原样内容",
        actor: "fs/main",
        description: "读取任何类型的文件原样的字节，最大 3 MB。只用来读 Word、PDF 这类文件；文本用 fs.read，图片用 fs.read_image",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Folders,
        permission: RAW_CONTENT,
        done: "原样读取文件 {n} 次",
        milestone: "—",
        request: schema::<FsReadRawArgs>,
        reply: schema::<FsReadRawReply>,
        unrecorded: &[Unrecorded {
            reply: true,
            field: "data",
            how: Instead::Digest,
        }],
    },
    CapabilitySpec {
        name: IMAGE_CONTENT,
        title: "看图片",
        actor: "fs/main",
        description: "读取照片、截图等图片，或 PDF 里扫描的一页，缩小并重新编码，用来给模型看；原文件最大 20 MB",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Folders,
        permission: IMAGE_CONTENT,
        done: "看图片 {n} 次",
        milestone: "—",
        request: schema::<FsReadImageArgs>,
        reply: schema::<FsReadImageReply>,
        unrecorded: &[Unrecorded {
            reply: true,
            field: "data",
            how: Instead::Digest,
        }],
    },
    CapabilitySpec {
        name: "fs.create",
        title: "写新文件",
        actor: "fs/main",
        description: "写新的文本文件，不覆盖已有的",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Folders,
        permission: "fs.create",
        done: "写了 {n} 个新文件",
        milestone: "6",
        request: schema::<FsCreateArgs>,
        reply: schema::<FsSaveReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "fs.append",
        title: "在文件末尾加内容",
        actor: "fs/main",
        description: "在文本文件的末尾加内容，原有的不变；没有文件就新建",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Folders,
        permission: "fs.append",
        done: "在文件末尾加了 {n} 次",
        milestone: "6",
        request: schema::<FsAppendArgs>,
        reply: schema::<FsSaveReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "fs.replace",
        title: "换掉文件内容",
        actor: "fs/main",
        description: "把文本文件的内容整个换掉；没有文件就新建",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Folders,
        permission: "fs.replace",
        done: "换掉了 {n} 次文件内容",
        milestone: "6",
        request: schema::<FsReplaceArgs>,
        reply: schema::<FsSaveReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "fs.write",
        title: "写文件",
        actor: "fs/main",
        description: "新建或整个覆盖一个文本文件",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Workdir,
        permission: "fs.write",
        done: "写了 {n} 次文件",
        milestone: "5",
        request: schema::<FsWriteArgs>,
        reply: schema::<FsWriteReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "fs.edit",
        title: "改文件",
        actor: "fs/main",
        description: "把文件里的一段文字换成另一段",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Workdir,
        permission: "fs.edit",
        done: "改了 {n} 次文件",
        milestone: "5",
        request: schema::<FsEditArgs>,
        reply: schema::<FsWriteReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "cmd.run",
        title: "执行命令",
        actor: "cmd/main",
        description: "在沙箱里执行命令：只能改工作目录，不能联网，看不到个人文件夹里的其他内容",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Workdir,
        permission: "cmd.run",
        done: "执行了 {n} 条命令",
        milestone: "5",
        request: schema::<CmdRunArgs>,
        reply: schema::<CmdRunReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "sys.info",
        title: "看这台机器的状态",
        actor: "sys/main",
        description: "看磁盘还剩多少、内存、负载、开机多久、电量；看不到主机名、网络地址和别的程序",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Switch,
        permission: "sys.info",
        done: "看机器的状态 {n} 次",
        milestone: "—",
        request: schema::<SysInfoArgs>,
        reply: schema::<SysInfoReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "time.now",
        title: "看时间",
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
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "random.bytes",
        title: "取随机数",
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
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "notify",
        title: "发通知",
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
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "remind.set",
        title: "定提醒",
        actor: "remind/main",
        description: "定好时刻，到时给你发通知，那时应用不用运行",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Switch,
        permission: "remind",
        done: "定了 {n} 个提醒",
        milestone: "7 之后",
        request: schema::<RemindSetArgs>,
        reply: schema::<NoReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "remind.cancel",
        title: "取消提醒",
        actor: "remind/main",
        description: "取消自己定好的提醒",
        effect: Effect::Mutating,
        undoable: true,
        scope: ScopeKind::Switch,
        permission: "remind",
        done: "取消了 {n} 个提醒",
        milestone: "7 之后",
        request: schema::<RemindCancelArgs>,
        reply: schema::<NoReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: PORT_LIST,
        title: "看能连到哪些端口",
        actor: "port/main",
        description: "看别的设备给这台用的端口，和打开着哪些",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Ports,
        permission: PORT,
        done: "看了 {n} 次能连到哪些端口",
        milestone: "7 之后",
        request: schema::<PortListArgs>,
        reply: schema::<PortListReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "port.open",
        title: "打开端口",
        actor: "port/main",
        description: "在这台设备上打开一个端口，连到那里就是连到别的设备给的端口",
        effect: Effect::Mutating,
        undoable: false,
        scope: ScopeKind::Ports,
        permission: PORT,
        done: "打开了 {n} 次端口",
        milestone: "7 之后",
        request: schema::<PortOpenArgs>,
        reply: schema::<PortOpenReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "port.close",
        title: "关掉端口",
        actor: "port/main",
        description: "关掉打开的端口，正在用的连接也断开",
        effect: Effect::Mutating,
        undoable: false,
        scope: ScopeKind::Ports,
        permission: PORT,
        done: "关掉了 {n} 次端口",
        milestone: "7 之后",
        request: schema::<PortCloseArgs>,
        reply: schema::<NoReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: "event.emit",
        title: "发出事件",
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
        unrecorded: &[],
    },
    CapabilitySpec {
        name: GET,
        title: "读取网页",
        actor: "net/main",
        description: "读取网页（GET）",
        effect: Effect::Outbound,
        undoable: false,
        scope: ScopeKind::Domains,
        permission: GET,
        done: "读取网页 {n} 次",
        milestone: "2",
        request: schema::<NetGetArgs>,
        reply: schema::<NetGetReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: SEND,
        title: "往网站提交内容",
        actor: "net/main",
        description: "往网站或服务提交内容（POST、PUT、PATCH、DELETE）；收不回。默认每次问用户，不跟随重定向",
        effect: Effect::Mutating,
        undoable: false,
        scope: ScopeKind::Domains,
        permission: SEND,
        done: "往网站提交内容 {n} 次",
        milestone: "8",
        request: schema::<NetSendArgs>,
        reply: schema::<NetSendReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: MAIL_LIST,
        title: "看有哪些邮件",
        actor: "mail/main",
        description: "列出邮箱里的邮件：发件人、主题、时间，看不到正文",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Mailboxes,
        permission: MAIL_LIST,
        done: "列出邮件 {n} 次",
        milestone: "—",
        request: schema::<MailListArgs>,
        reply: schema::<MailListReply>,
        unrecorded: &[],
    },
    CapabilitySpec {
        name: MAIL_READ,
        title: "读邮件内容",
        actor: "mail/main",
        description: "读一封邮件的正文，和它有哪些附件；不会改成已读",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Mailboxes,
        permission: MAIL_READ,
        done: "读了 {n} 次邮件",
        milestone: "—",
        request: schema::<MailReadArgs>,
        reply: schema::<MailReadReply>,
        unrecorded: &[Unrecorded {
            reply: true,
            field: "text",
            how: Instead::Digest,
        }],
    },
    CapabilitySpec {
        name: MAIL_ATTACHMENT,
        title: "取邮件的附件",
        actor: "mail/main",
        description: "取一封邮件里的一个附件，最大 3 MB",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::Mailboxes,
        permission: MAIL_READ,
        done: "取了 {n} 次附件",
        milestone: "—",
        request: schema::<MailAttachmentArgs>,
        reply: schema::<MailAttachmentReply>,
        unrecorded: &[Unrecorded {
            reply: true,
            field: "data",
            how: Instead::Digest,
        }],
    },
    CapabilitySpec {
        name: "llm.ask",
        title: "问模型",
        actor: "llm/main",
        description: "问模型；用哪个模型由用户决定",
        effect: Effect::Outbound,
        undoable: false,
        scope: ScopeKind::Switch,
        permission: LLM,
        done: "问了模型 {n} 次",
        milestone: "6",
        request: schema::<LlmAskArgs>,
        reply: schema::<LlmAskReply>,
        unrecorded: &[
            Unrecorded {
                reply: false,
                field: "instructions",
                how: Instead::DigestByDefault,
            },
            Unrecorded {
                reply: false,
                field: "content",
                how: Instead::DigestByDefault,
            },
            Unrecorded {
                reply: false,
                field: "images",
                how: Instead::Pictures,
            },
            Unrecorded {
                reply: false,
                field: "messages",
                how: Instead::DigestByDefault,
            },
        ],
    },
    CapabilitySpec {
        name: "state.get",
        title: "读自己保存的数据",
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
        unrecorded: &[Unrecorded {
            reply: true,
            field: "value",
            how: Instead::SizeInAction,
        }],
    },
    CapabilitySpec {
        name: "state.list",
        title: "列出自己保存的数据",
        actor: "state/main",
        description: "按键的开头列出本应用保存的数据",
        effect: Effect::ReadOnly,
        undoable: false,
        scope: ScopeKind::OwnData,
        permission: "state",
        done: "列出数据 {n} 次",
        milestone: "2",
        request: schema::<StateListArgs>,
        reply: schema::<StateListReply>,
        unrecorded: &[Unrecorded {
            reply: true,
            field: "items",
            how: Instead::Count,
        }],
    },
    CapabilitySpec {
        name: "state.set",
        title: "保存自己的数据",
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
        unrecorded: &[],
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

/// 文件夹里出现了新文件。
pub const FS_ADDED: &str = "fs.added";
/// 邮箱里来了新邮件。
pub const MAIL_RECEIVED: &str = "mail.received";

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
        name: "ui.action",
        actor: "ui/main",
        payload: None,
        content: "应用、版本、操作名、按钮上的字、按钮带的数据、填的内容；只交给这个应用，不能订阅",
        milestone: "7",
    },
    EventSpec {
        name: FS_ADDED,
        actor: "fs/main",
        payload: Some(schema::<FsAddedEvent>),
        content: "",
        milestone: "7 之后",
    },
    EventSpec {
        name: MAIL_RECEIVED,
        actor: "mail/main",
        payload: Some(schema::<MailReceivedEvent>),
        content: "",
        milestone: "—",
    },
];

/// 内置应用占用的名字空间：应用 ID 和应用实现的能力都不能用。
pub const RESERVED: &[&str] = &[
    "approval",
    "fs",
    "sys",
    "time",
    "random",
    "notify",
    "remind",
    "port",
    "net",
    "mail",
    "state",
    "event",
    "manual",
    "timer",
    "cmd",
    "agent",
    "secret",
    "llm",
    "wish",
    "ui",
    "explain",
    "look",
    "wishledger",
];

/// 应用能请求的能力。
pub fn for_apps() -> impl Iterator<Item = &'static CapabilitySpec> {
    CAPABILITIES
        .iter()
        .filter(|c| !matches!(c.scope, ScopeKind::Internal | ScopeKind::Workdir))
}

pub fn find(name: &str) -> Option<&'static CapabilitySpec> {
    CAPABILITIES.iter().find(|c| c.name == name)
}

/// 一种能力要哪项权限；别的应用的能力，权限就是它自己的名字。
pub fn permission_of(name: &str) -> &str {
    find(name).map_or(name, |c| c.permission)
}

/// 一项权限给用户看的短名字；别的应用的能力没有，用它的代号。
pub fn permission_title(key: &str) -> &str {
    match key {
        SECRET => "用密钥",
        "state" => "保存自己的数据",
        "remind" => "定时提醒你",
        PORT => "连到别的设备的端口",
        _ => find(key).map_or(key, |c| c.title),
    }
}

/// 按清单 `permissions` 的键查范围类型。
pub fn permission_scope(key: &str) -> Option<ScopeKind> {
    CAPABILITIES
        .iter()
        .find(|c| {
            c.permission == key
                && !matches!(
                    c.scope,
                    ScopeKind::Internal | ScopeKind::None | ScopeKind::Workdir
                )
        })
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
    v.validate(value)
        .map_err(|e| RequestError::new(ErrorCode::InvalidArgs, describe(&e, what)))
}

fn describe(e: &jsonschema::ValidationError, what: &str) -> String {
    let at = e.instance_path().to_string();
    let at = if at.is_empty() {
        String::new()
    } else {
        format!("（{at}）")
    };
    // 不带上值本身：可能很大
    format!("{what}不符合格式{at}：{}", e.masked())
}

/// 一个请求和它的回复里全部不符合格式的地方，每样最多 10 处。
pub fn format_problems(name: &str, args: &Value, reply: Option<&Value>) -> Vec<String> {
    match validators(name) {
        Some(v) => problems_in(name, (&v.request, &v.reply), args, reply),
        None => vec![],
    }
}

/// 同上，格式由约定给出。
pub fn problems_of(
    name: &str,
    (request, replies): (&Value, &Value),
    args: &Value,
    reply: Option<&Value>,
) -> Vec<String> {
    match (
        jsonschema::validator_for(request),
        jsonschema::validator_for(replies),
    ) {
        (Ok(a), Ok(b)) => problems_in(name, (&a, &b), args, reply),
        _ => vec![format!("{name} 的格式不是有效的 JSON Schema")],
    }
}

fn problems_in(
    name: &str,
    (request, replies): (&jsonschema::Validator, &jsonschema::Validator),
    args: &Value,
    reply: Option<&Value>,
) -> Vec<String> {
    let find = |v: &jsonschema::Validator, value: &Value, what: &str| {
        v.iter_errors(value)
            .take(10)
            .map(|e| format!("{name}：{}", describe(&e, what)))
            .collect::<Vec<_>>()
    };
    let mut out = find(request, args, "请求的参数");
    out.extend(reply.into_iter().flat_map(|r| find(replies, r, "回复")));
    out
}

/// 事件的内容不符合格式的地方；不认识的事件由发出它的应用决定格式。
pub fn event_problem(event: &str, payload: &Value) -> Option<String> {
    let schema = (EVENTS.iter().find(|e| e.name == event)?.payload?)();
    let v = jsonschema::validator_for(&schema).expect("内置事件的格式");
    let e = v.validate(payload).err()?;
    Some(describe(&e, &format!("事件 {event} 的内容")))
}

pub fn check_request(name: &str, args: &Value) -> RequestResult<()> {
    match validators(name) {
        Some(v) => check_schema(&v.request, args, "请求的参数")?,
        None => return Ok(()),
    }
    match name {
        LLM => check_chat(args),
        _ => Ok(()),
    }
}

/// 带着对话问模型时，几个参数之间的规定。
fn check_chat(args: &Value) -> RequestResult<()> {
    let Some(all) = args["messages"].as_array() else {
        return Ok(());
    };
    let bad = |m: &str| Err(RequestError::new(ErrorCode::InvalidArgs, m));
    if !args["schema"].is_null() || !args["images"].is_null() {
        return bad("写了 messages 就不能再写 schema 或 images");
    }
    if all.last().is_none_or(|m| m["role"] != "user") {
        return bad("messages 的最后一条要是用户说的（role 是 \"user\"）");
    }
    let text = |m: &Value| m["text"].as_str().map_or(0, |t| t.chars().count());
    if all.iter().map(text).sum::<usize>() > MAX_CHAT {
        return bad("messages 一共超过 20 万字：只带最近的几条");
    }
    Ok(())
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
