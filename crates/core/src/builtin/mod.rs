//! 内置 actor。每个负责一种资源的预演、执行、核对和撤销。
//! 新增一个：实现 `BuiltinActor`，在 `all()` 里登记，在 capability.rs 里定义能力。

pub mod changes;
pub mod checksum;
pub mod cmd;
pub mod copy;
pub mod disk;
pub mod edit;
pub mod encoding;
pub mod event;
pub mod fs;
pub mod llm;
pub mod mail;
pub mod net;
pub mod notify;
pub mod port;
pub mod random;
pub mod remind;
pub mod repository;
pub mod save;
pub mod snapshot;
pub mod state;
pub mod sys;
pub mod time;
pub mod trash;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, atomic::AtomicU64},
    time::Duration,
};

use serde_json::Value;

use crate::{
    agent::Session,
    core::{Core, LoadedApp},
    picking::Picks,
    progress::{Chat, FileWork},
    sandbox::Stop,
    sends::{InRun, Sending},
    text::clip,
    types::{ErrorCode, Preview, RequestError, RequestResult},
};

/// 数据的开头部分，放进给人看的一句话里。
pub(crate) fn brief(v: &Value) -> String {
    clip(&v.to_string(), 100)
}

/// 预演期间的临时状态：预演里的写入对同一次预演后面的读取可见。
#[derive(Default)]
pub struct Overlay(pub Mutex<HashMap<(String, String), Value>>);

/// 应用读到的原文件：转成 UTF-8、取出几行之前的。
pub struct FileRead {
    pub size: u64,
    pub sha256: String,
    /// 应用拿到的是缩小后的图片时，那张的校验和
    pub shrunk: Option<String>,
    /// 这张图片上有没画出来的
    pub partial: bool,
}

/// 内置 actor 处理一个请求时能用到的东西。
pub struct Cx<'a> {
    pub core: &'a Core,
    pub app_id: &'a str,
    /// 发出请求的应用；撤销和核对时没有
    pub app: Option<&'a LoadedApp>,
    pub request_id: i64,
    /// 触发链的长度
    pub depth: u32,
    /// 预演时有值
    pub overlay: Option<&'a Overlay>,
    /// 执行中遇到新的资源（如重定向到别的域名）时再次送审。`summary` 写明这一步具体要做什么，
    /// 用户和模型看到的就是它，里面不能有密钥
    pub approve: &'a dyn Fn(Preview) -> RequestResult<()>,
    /// 界面上看着的一次对话：边答边显示，用户能停止
    pub(crate) chat: Option<&'a Chat>,
    /// 不必再等的原因，如应用停用
    pub cancelled: Stop<'a>,
    /// 这次运行还能等模型多久
    pub model_time: Duration,
    /// 这次运行读到的文件内容有多少字节
    pub file_bytes: &'a AtomicU64,
    /// 哪次运行；核对、撤销、画界面时是 0
    pub run_id: i64,
    /// 这次运行里复制了多少、往回收站放了几个
    pub files: &'a Arc<FileWork>,
    /// 这次运行里往网站提交的情况；执行计划时没有
    pub(crate) in_run: Option<&'a InRun>,
    /// 往网站提交时：是哪件事，以前提交过没有
    pub(crate) sending: Option<&'a Sending>,
    /// 应用读了哪个文件，由 `fs.read`、`fs.read_raw`、`fs.read_image`、`mail.attachment` 填，记账时用
    pub read: &'a OnceLock<FileRead>,
    /// 引起这次运行的那一下当场选的文件；不是用户刚点的、别的应用请求的没有
    pub(crate) picked: Option<Arc<Picks>>,
    /// 用户刚点的那一下引起的，而且是它自己请求的。只有 broker 查过才是真，别处一律填假
    pub(crate) tapped: bool,
    /// 由 agent 发出时有值
    pub session: Option<&'a Session>,
    /// 执行中才知道撤销需要什么时，再记一条“开始”；以最后一条为准
    pub record_data: &'a dyn Fn(&Value) -> RequestResult<()>,
}

/// 崩溃后只有“开始”没有“回复”的请求，核对出的实际情况。
#[derive(Debug, Clone, PartialEq)]
pub enum Reconciled {
    /// 其实已完成；附上推断的回复
    Succeeded(Value),
    NotExecuted,
    Unknown,
}

pub trait BuiltinActor: Send + Sync {
    fn id(&self) -> &'static str;
    /// 会发生什么。不能有任何副作用；涉及的资源必须填全，审批只看它。
    fn preview(&self, cx: &Cx, capability: &str, args: &Value) -> Preview;
    /// 预演里算是做过了：让同一次预演后面的请求看得到，写进 `Cx::overlay`。
    /// 返回为此在内存里放了多少字节（请求的参数另外算过）。
    fn planned(&self, _cx: &Cx, _capability: &str, _args: &Value, _preview: &Preview) -> usize {
        0
    }
    /// 按批准过的预演结果执行；现状和预演不同时必须失败。
    fn execute(&self, cx: &Cx, capability: &str, args: &Value, approved: &Preview)
    -> RequestResult;
    /// 撤销的预演：给出反向操作的 `data`。
    fn preview_undo(&self, _cx: &Cx, _capability: &str, _done: &Value) -> RequestResult<Preview> {
        Err(RequestError::new(
            ErrorCode::Unsupported,
            "这种操作无法撤销",
        ))
    }
    fn execute_undo(&self, _cx: &Cx, _capability: &str, _undo: &Preview) -> RequestResult {
        Err(RequestError::new(
            ErrorCode::Unsupported,
            "这种操作无法撤销",
        ))
    }
    /// `data` 是“开始”记录里的 `Preview::data`（执行和撤销都一样）。
    fn reconcile(&self, _cx: &Cx, _capability: &str, _data: &Value) -> Reconciled {
        Reconciled::Unknown
    }
}

pub fn all(
    core_options: &crate::core::SystemOptions,
    fs: fs::FsActor,
) -> Vec<Box<dyn BuiltinActor>> {
    vec![
        Box::new(fs.clone()),
        Box::new(cmd::CmdActor {
            fs,
            staging: core_options.data_dir.join("staging"),
            helper: core_options.helper.clone(),
        }),
        Box::new(time::TimeActor),
        Box::new(sys::SysActor),
        Box::new(random::RandomActor),
        Box::new(notify::NotifyActor),
        Box::new(remind::RemindActor),
        Box::new(port::PortActor),
        Box::new(event::EventActor),
        Box::new(state::StateActor),
        Box::new(net::NetActor::new(core_options)),
        Box::new(mail::MailActor),
        Box::new(llm::LlmActor),
    ]
}
