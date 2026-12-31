//! 共享状态和基本操作。运行在 runs.rs，请求的经过在 broker.rs，用户命令在 system.rs。

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    agent::Sessions,
    asking::Approvals,
    builtin::{
        self, BuiltinActor,
        copy::Unfinished,
        disk::{self, Disks},
        fs::FsActor,
        net::NetPolicy,
        trash,
    },
    capability,
    contract_file::{Agreed, Catalog, Contracts},
    devices::DeviceKind,
    helper::Helper,
    keyring::{self, Keyring, Keys, NoKeyring},
    ledger::{DbResult, NewRecord, RecordType, Store, append},
    linking::StartNetwork,
    locks::ActorLocks,
    mail::MailPolicy,
    manifest::{Config, Manifest, Package, Permissions, Trigger},
    migrate::told::Upgrading,
    news::SYSTEM,
    os_sandbox,
    providers::Selections,
    sends::{self, StagedSend},
    types::RequestResult,
    updates::Channel,
    wish::draft::Draft,
};

/// 各种上限。
#[derive(Debug, Clone)]
pub struct Limits {
    /// 一次运行的时长，不含等待审批
    pub run_time: Duration,
    pub memory: usize,
    pub requests: u32,
    /// 一个请求的参数或回复，应用的返回值
    pub message_bytes: usize,
    /// 一次运行最多发出几个事件
    pub events: u32,
    /// 一条权限 24 小时内自动往网站提交了这么多次，就通知用户一声；只通知，不拦
    pub many_sends: u32,
    /// 应用一次运行最多读多少字节的文件内容
    pub file_bytes: u64,
    /// 复制一个文件最多多少字节，一次运行一共最多多少
    pub copy_file_bytes: u64,
    pub copy_run_bytes: u64,
    /// 一次运行最多把几个文件移到回收站
    pub trash_files: u64,
    /// 一次运行最多给加起来多少字节的文件算校验和
    pub checksum_run_bytes: u64,
    /// 问一次模型最多带几张图片，每张和合计最多多少字节；写成 base64 后要放得进一条消息
    pub pictures: usize,
    pub picture_bytes: u64,
    pub pictures_bytes: u64,
    /// 一个应用最多有几个事件在排队
    pub queue: usize,
    /// 一次运行最多往账本里写多少字节
    pub run_bytes: u64,
    /// 一个应用 24 小时内最多往账本里写多少字节
    pub app_bytes: u64,
    /// 一次 agent 会话最多往账本里写多少字节
    pub agent_bytes: u64,
    pub chain_depth: u32,
    /// `rate_window` 内一个应用最多由事件启动几次
    pub runs_per_window: i64,
    pub rate_window: Duration,
    /// 检查一次应用，全部例子一共最多跑多久
    pub examples_time: Duration,
    /// 画一次界面的时长
    pub view_time: Duration,
    /// `rate_window` 内一个应用最多做几次界面操作；超过只拒绝，不暂停
    pub actions_per_window: i64,
    /// 一个应用最多有几次界面操作在排队
    pub actions_queue: usize,
    /// 连续失败几次后提醒
    pub failures_to_notify: u32,
    /// 用户没有选过时，内容保留多少天、一共最多多少 MB
    pub content_days: u32,
    pub content_mb: u32,
    /// 等用户答复多久，过后拒绝
    pub ask_user_time: Duration,
    /// 等模型答复多久，过后改问用户
    pub ask_llm_time: Duration,
    /// 应用问模型：等一次最多多久
    pub model_call_time: Duration,
    /// 问模型：发出去以后多久什么回音都没有，就不再等
    pub model_first_time: Duration,
    /// 问模型：开始出字以后，多久没有新的内容就不再等。一直在出字的不受限制，只看总时间
    pub model_quiet_time: Duration,
    /// 正在问的占着花费上限时，最多等它们多久；算在这次提问的等待时间里，也不超过它的一半
    pub model_queue_time: Duration,
    /// 一次运行里等模型一共最多多久；不算在 `run_time` 里
    pub model_run_time: Duration,
    /// 请求别的应用时，一次运行里一共最多等它们多久，见 `Run::app_ms`；不算在 `run_time` 里
    pub app_run_time: Duration,
    /// 许愿：用户说一次话，最多让模型写几次（第一次加改错）
    pub wish_calls: u32,
    /// 等模型写一次最多多久
    pub wish_call_time: Duration,
    /// 许愿用工具改草稿时，用户说一次话：最多问几轮；一共用几次工具；加起来最多多久，连检查一起算
    pub wish_rounds: u32,
    pub wish_tools: u32,
    pub wish_time: Duration,
    /// 一次许愿已经花了这么多就不再继续（美元；按外部命令自己报的算）
    pub wish_cost_usd: f64,
    /// 同时进行几次许愿
    pub wishes: usize,
    /// 解释应用：等一次回答最多多久，24 小时内最多问几次，同时几个应用
    pub explain_time: Duration,
    pub explain_calls: u32,
    pub explains: usize,
    /// 沙箱里的一条命令
    pub command: os_sandbox::Limits,
    /// 一条命令最多写回多少字节，按文件大小算（稀疏文件也是）
    pub changes_bytes: u64,
    /// 命令前后整理改动各最多花多久
    pub changes_time: Duration,
    /// 最多认得几台别的设备
    pub devices: usize,
    /// 最多几台由别的设备介绍、等用户同意；一台介绍来的最多占一半
    pub introductions: usize,
    /// 最多记几台移除过、不要的
    pub devices_gone: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            run_time: Duration::from_secs(60),
            memory: 64 << 20,
            requests: 5000,
            message_bytes: 4 << 20,
            events: 100,
            many_sends: 1000,
            file_bytes: 20 << 20,
            copy_file_bytes: 10_000_000_000,
            copy_run_bytes: 50_000_000_000,
            trash_files: 200,
            checksum_run_bytes: 100_000_000_000,
            pictures: 8,
            picture_bytes: 1_000_000,
            pictures_bytes: 2_800_000,
            queue: 100,
            run_bytes: 20 << 20,
            app_bytes: 100 << 20,
            agent_bytes: 500 << 20,
            chain_depth: 8,
            runs_per_window: 30,
            rate_window: Duration::from_secs(600),
            examples_time: Duration::from_secs(60),
            view_time: Duration::from_secs(5),
            actions_per_window: 600,
            actions_queue: 20,
            failures_to_notify: 3,
            content_days: 30,
            content_mb: 200,
            ask_user_time: Duration::from_secs(300),
            ask_llm_time: Duration::from_secs(60),
            model_call_time: Duration::from_secs(180),
            model_first_time: Duration::from_secs(300),
            model_quiet_time: Duration::from_secs(90),
            model_queue_time: Duration::from_secs(30),
            model_run_time: Duration::from_secs(600),
            app_run_time: Duration::from_secs(600),
            wish_calls: 4,
            wish_call_time: Duration::from_secs(600),
            wish_rounds: 20,
            wish_tools: 60,
            wish_time: Duration::from_secs(2400),
            wish_cost_usd: 1.0,
            wishes: 2,
            explain_time: Duration::from_secs(180),
            explain_calls: 200,
            explains: 2,
            command: os_sandbox::Limits {
                time: Duration::from_secs(1800),
                memory: 2 << 30,
                processes: 256,
                file_size: 1 << 30,
                output: 256 << 10,
                free_disk: 2 << 30,
            },
            changes_bytes: 4 << 30,
            changes_time: Duration::from_secs(120),
            devices: 50,
            introductions: 20,
            devices_gone: 1000,
        }
    }
}

/// 交给界面显示的通知。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Notification {
    /// 哪个应用发的；系统自己发的为 "wishledger"
    pub app: String,
    pub title: String,
    pub body: String,
}

/// 返回是否已交给系统。
pub type Notifier = Arc<dyn Fn(&Notification) -> bool + Send + Sync>;
/// 现在能不能碰用户的文件，不能时说明怎么办。安卓上没有权限时文件夹看起来是空的，不会报错，所以要另外问。
pub type FileAccess = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
/// 当前时间（毫秒时间戳）。
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_clock() -> Clock {
    let ahead = test_ahead();
    Arc::new(move || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64 + ahead)
    })
}

/// 手动试“到了下个月会怎样”用的：比真的时间快多少毫秒（环境变量里写几天）。发布的程序里没有。
#[cfg(any(test, debug_assertions))]
fn test_ahead() -> i64 {
    let set = std::env::var("WISHLEDGER_TEST_DAYS_AHEAD").ok();
    let days = set.and_then(|d| d.parse::<u16>().ok());
    i64::from(days.unwrap_or(0)) * 86_400_000
}
#[cfg(not(any(test, debug_assertions)))]
const fn test_ahead() -> i64 {
    0
}

#[derive(Clone)]
pub struct SystemOptions {
    pub data_dir: PathBuf,
    /// `~` 指哪里
    pub home: PathBuf,
    pub notifier: Notifier,
    pub clock: Clock,
    pub file_access: FileAccess,
    /// 用户的文件夹能不能一步换掉整个文件。不能时 `fs.replace` 做不成，见 `unavailable`
    pub swaps_files: bool,
    /// 磁盘的情况。测试里换成假的
    pub disks: Arc<dyn Disks>,
    /// 系统的回收站。默认是 `home` 里的；程序自己的 main 用 `trash::system()`
    pub trash: trash::Bin,
    /// `proc`、`sys` 在哪里。测试里换成假的
    pub system_root: PathBuf,
    pub limits: Limits,
    pub net: NetPolicy,
    pub mail: MailPolicy,
    /// 有人能答复待批准的请求：常驻进程，或在终端里
    pub can_answer: bool,
    /// 由外壳判断：现在问，用户能不能看到。不能就不等，存下来以后再答复。默认能
    pub reachable: Arc<dyn Fn() -> bool + Send + Sync>,
    /// 由外壳判断：系统现在让不让弹出通知。不让时到点的提醒照实记成没有弹出来。默认让
    pub may_pop: Arc<dyn Fn() -> bool + Send + Sync>,
    /// 沙箱的帮手程序：main 开头认得 `sandbox::HELPER` 和 `os_sandbox::HELPER` 的可执行文件，
    /// 一般就是自己（`Helper::current`）。没有它就不能运行应用、检查例子和执行命令
    pub helper: Option<Helper>,
    /// 检查应用时做类型检查（约 3 秒）。只有测试会关掉
    pub check_types: bool,
    /// wishledger 定的约定
    pub contracts: Arc<Catalog>,
    /// 用户的配置在哪里：里面写着登录后自动启动什么，不能让 agent 换掉
    pub config_dir: Option<PathBuf>,
    /// 主密钥存在哪个钥匙串里。默认没有；程序自己的 main 用 `keyring::system()`
    pub keyring: Arc<dyn Keyring>,
    /// 是平常用的那个数据目录，不是另外指定的
    pub usual: bool,
    /// 第一次存密钥时就试着用钥匙串。用户随时可以换
    pub keyring_first: bool,
    /// 等钥匙串多久
    pub keyring_wait: Duration,
    /// 打开时发现数据是旧格式的，正在升级，每到一步说一次：可能要一会儿，告诉用户
    pub upgrading: Arc<dyn Fn(&Upgrading) + Send + Sync>,
    /// 去哪里检查更新。自己编译的没有
    pub updates: Option<Channel>,
    /// 怎么开设备互联的网络；没有就是平常的那种，在单独的进程里。测试换成假的
    pub network: Option<StartNetwork>,
    /// 这台机器的记号（`linking::machine`），看得出数据是从另一台复制来的
    pub machine: Option<String>,
    /// 这一台默认叫什么、是什么设备；没有就看机器自己的
    pub device_name: Option<String>,
    pub device_kind: Option<DeviceKind>,
}

/// 这台设备上做不到的一种能力。
pub struct Unavailable {
    pub capability: &'static str,
    /// 启用前告诉用户
    pub why: &'static str,
    /// 许愿时告诉模型：为什么、改用什么
    pub instead: &'static str,
}

const NO_SWAP: Unavailable = Unavailable {
    capability: "fs.replace",
    why: "它要换掉整个文件，这部手机的存储做不到：做到那一步会失败，原来的文件不动。新建、在末尾加、移动不受影响",
    instead: "手机的存储换不了整个文件，一请求就失败。用户要“更新同一个文件”时，改成用 `fs.create` 每次写一个文件名带日期的新文件，或用 `fs.append` 在末尾加，并在 `message` 里说明为什么这样做；非要改同一个文件不可的，就是做不到",
};

const NO_TRASH: Unavailable = Unavailable {
    capability: capability::TRASH,
    why: "它要把文件移到回收站，这台设备上没有系统的回收站：做到那一步会失败，文件不会动",
    instead: "这台设备没有系统的回收站，也没有删除文件的能力，一请求就失败。用户要清理、删掉文件时，改成用 `fs.move` 把它们移进同一个文件夹里一个叫“待删除”的子文件夹，让用户自己删，并在 `message` 里说明为什么这样做",
};

impl SystemOptions {
    /// 这台设备上做不到的能力。以后又有做不到的，加在这里，启用前和许愿时就都会说。
    pub fn unavailable(&self) -> Vec<&'static Unavailable> {
        let no_trash = matches!(self.trash, trash::Bin::Missing);
        [(!self.swaps_files, &NO_SWAP), (no_trash, &NO_TRASH)]
            .into_iter()
            .filter_map(|(missing, x)| missing.then_some(x))
            .collect()
    }

    pub fn new(data_dir: impl Into<PathBuf>, home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self {
            data_dir: data_dir.into(),
            trash: trash::Bin::Folders(home.join(".local/share/Trash")),
            system_root: "/".into(),
            home,
            notifier: Arc::new(|_| false),
            clock: system_clock(),
            file_access: Arc::new(|| Ok(())),
            swaps_files: true,
            disks: Arc::new(disk::Real),
            limits: Limits::default(),
            net: NetPolicy::default(),
            mail: MailPolicy::default(),
            can_answer: false,
            reachable: Arc::new(|| true),
            may_pop: Arc::new(|| true),
            helper: None,
            check_types: true,
            contracts: Catalog::bundled().clone(),
            config_dir: crate::autostart::config_dir().ok(),
            keyring: Arc::new(NoKeyring),
            usual: false,
            keyring_first: false,
            keyring_wait: keyring::WAIT,
            upgrading: Arc::new(|_| {}),
            updates: Channel::ours(),
            network: None,
            machine: None,
            device_name: None,
            device_kind: None,
        }
    }
}

/// 一次运行所用的应用版本。升级不影响正在进行的运行。
#[derive(Debug, Clone)]
pub struct LoadedApp {
    pub manifest: Manifest,
    pub config: Config,
    pub permissions: Permissions,
    /// 去掉类型后的代码
    pub code: String,
    /// 清单里写的、不是内置能力的那些的约定
    pub contracts: Contracts,
    /// 每份约定选用了谁来做：算谁能把内容交给谁时用
    pub(crate) selected: Arc<Selections>,
}

impl LoadedApp {
    pub fn id(&self) -> &str {
        &self.manifest.id
    }
    /// 现在开着的定时。
    pub fn timers(&self) -> Vec<Trigger> {
        let on = |t: &&Trigger| t.event == "timer" && t.is_on(&self.config.settings);
        self.manifest.triggers.iter().filter(on).cloned().collect()
    }
    /// 实现的是不是这份约定，不看名字。
    pub fn implements(&self, sha256: &str) -> Option<&Arc<Agreed>> {
        (self.manifest.provides.keys())
            .filter_map(|k| self.contracts.get(k))
            .find(|a| a.sha256 == sha256)
    }
    /// 它有什么权限，一句话。
    pub fn powers(&self) -> String {
        let mut all: Vec<_> = (self.permissions.keys())
            .map(|k| self.permission_title(k))
            .collect();
        all.dedup();
        match all.is_empty() {
            true if self.manifest.is_pure() => {
                "没有任何权限：拿不到你的文件，不能联网，也留不下内容".into()
            }
            true => "没有任何权限".into(),
            false => format!("它的权限有 {}", all.join("、")),
        }
    }
    /// 实现的能力的约定。
    pub fn provided(&self) -> Vec<Arc<Agreed>> {
        let all = self.manifest.provides.keys();
        all.filter_map(|k| self.contracts.get(k)).cloned().collect()
    }
    /// 一项权限给用户看的短名字。
    pub fn permission_title(&self, key: &str) -> String {
        match self.contracts.get(key) {
            Some(c) => c.title(),
            None => capability::permission_title(key).into(),
        }
    }
    /// 第一版一个应用只有一个 actor。
    pub fn actor_id(&self) -> String {
        format!("{}/{}", self.manifest.id, self.manifest.actors()[0])
    }
}

/// 待启用的“版本 + 设置”。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pending {
    pub config: Config,
    /// 用户确认过的权限摘要
    pub confirmed: Option<String>,
    /// 用户为它选的“自动提交”，启用时才成为开关；放弃它、没有启用成，就什么也没有放开
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "sends::staged"
    )]
    pub sends: Vec<StagedSend>,
}

#[derive(Debug, Clone, Default)]
pub struct AppRow {
    pub app: String,
    pub enabled: bool,
    pub paused: Option<String>,
    pub active: Option<Config>,
    pub pending: Option<Pending>,
    pub failures: u32,
    pub last_error: Option<String>,
    /// 最近一次失败是哪次运行
    pub last_failed_run: Option<i64>,
}

/// 一个模型服务的模型列表。
pub type ModelList = Arc<Vec<crate::models::ListedModel>>;

pub struct Core {
    pub options: SystemOptions,
    pub store: Store,
    pub builtins: Vec<Box<dyn BuiltinActor>>,
    pub locks: ActorLocks,
    pub(crate) clock: Mutex<crate::clock::Watch>,
    pub(crate) approvals: Approvals,
    pub(crate) answering: AtomicBool,
    pub(crate) listeners: crate::news::Listeners,
    pub(crate) sessions: Sessions,
    pub(crate) wishes: crate::wish::Running,
    pub(crate) explaining: crate::explain::Running,
    pub(crate) look_wishing: crate::looks::wish::Wishing,
    /// 正在执行的用户命令（记录编号）：结果还没写进账本，删除内容时要绕开
    pub(crate) commands: Mutex<BTreeSet<i64>>,
    /// 许愿、解释正做到哪一步
    pub(crate) progress: crate::progress::Board,
    /// 正在进行的试问
    pub(crate) trials: Mutex<Vec<crate::trial::Running>>,
    /// 换用试过的一套，一次一个
    pub(crate) adopting: Mutex<()>,
    /// 改密钥时一次一个。可能要等钥匙串很久，只看的不等它
    pub(crate) secrets: Mutex<()>,
    /// 读写 secrets.json 的那一下
    pub(crate) secrets_file: Mutex<()>,
    /// 从钥匙串取到的主密钥
    pub(crate) keys: Keys,
    /// 各模型服务的模型列表，和取来的时间
    pub(crate) model_lists: Mutex<HashMap<String, (i64, RequestResult<ModelList>)>>,
    /// 用不了工具的模型，见 `wish/agent.rs`。重新启动后再试
    pub(crate) no_tools: Mutex<BTreeSet<String>>,
    /// 停下的许愿写到一半的草稿，接着做时从这里改。只在内存里
    pub(crate) wish_drafts: Mutex<HashMap<i64, Draft>>,
    next_chain: AtomicU64,
    /// 正在后台进行的运行数
    pub(crate) busy: Mutex<usize>,
    pub(crate) idle: Condvar,
    /// 不再接受用户命令
    closing: AtomicBool,
    /// 每个应用排队的事件；有这一项就有一个线程在处理
    pub(crate) queues: Mutex<HashMap<String, VecDeque<crate::runs::Delivery>>>,
    /// 正在画界面的应用：一个应用同时只画一次
    pub(crate) drawing: crate::ui::Drawing,
    /// 界面里的图片
    pub(crate) pictures: crate::ui::picture::Pictures,
    pub(crate) files: FsActor,
    /// 还没写完的复制
    pub(crate) unfinished: Unfinished,
    pub(crate) watching: crate::watching::Watching,
    pub(crate) mailboxes: crate::mail::Mailboxes,
    /// 每个应用被停用、暂停过几次：开始时记下，之后变了就说明中途被停过
    stops: Mutex<HashMap<String, u64>>,
    /// 正在卸载的应用：不算启用，也不能对它做别的
    pub(crate) leaving: Mutex<BTreeSet<String>>,
    /// 安装和卸载一次一个
    pub(crate) installing: Mutex<()>,
    /// 和别的设备之间开着的流
    pub(crate) streams: Arc<crate::link::streams::Streams>,
    pub(crate) linking: crate::linking::Linking,
    /// 端口转发里现在开着的
    pub(crate) ports: crate::ports::Ports,
    /// 在 `Arc` 之外拿到自己，用来开后台线程
    pub(crate) me: std::sync::Weak<Core>,
    #[cfg(test)]
    pub fault: Mutex<Option<&'static str>>,
}

/// 解析存着 JSON 的列。
pub fn json_column<T: serde::de::DeserializeOwned>(text: &str) -> DbResult<T> {
    serde_json::from_str(text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

const APP_COLUMNS: &str =
    "app, enabled, paused, active, pending, failures, last_error, last_failed_run";

fn app_row(r: &rusqlite::Row) -> DbResult<AppRow> {
    let json = |i| -> DbResult<Option<String>> { r.get(i) };
    Ok(AppRow {
        app: r.get(0)?,
        enabled: r.get(1)?,
        paused: r.get(2)?,
        active: json(3)?.map(|t| json_column(&t)).transpose()?,
        pending: json(4)?.map(|t| json_column(&t)).transpose()?,
        failures: r.get(5)?,
        last_error: r.get(6)?,
        last_failed_run: r.get(7)?,
    })
}

pub fn save_app(tx: &Transaction, a: &AppRow) -> DbResult<()> {
    let text = |v: Value| {
        if v.is_null() {
            None
        } else {
            Some(v.to_string())
        }
    };
    tx.execute(
        "INSERT OR REPLACE INTO apps(app, enabled, paused, active, pending, failures, last_error,
           last_failed_run)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            a.app,
            a.enabled,
            a.paused,
            text(json!(a.active)),
            text(json!(a.pending)),
            a.failures,
            a.last_error,
            a.last_failed_run
        ],
    )?;
    Ok(())
}

pub fn find_app(tx: &Transaction, id: &str) -> DbResult<Option<AppRow>> {
    tx.prepare_cached(&format!("SELECT {APP_COLUMNS} FROM apps WHERE app = ?1"))?
        .query_row([id], app_row)
        .optional()
}

pub(crate) fn app_rows(tx: &Transaction) -> DbResult<Vec<AppRow>> {
    tx.prepare_cached(&format!("SELECT {APP_COLUMNS} FROM apps ORDER BY app"))?
        .query_map([], app_row)?
        .collect()
}

/// 读出、修改、写回一个应用的状态。没有这个应用时出错，不新建：它可能刚刚卸载了。
pub fn update_app<T>(
    tx: &Transaction,
    id: &str,
    f: impl FnOnce(&mut AppRow) -> DbResult<T>,
) -> DbResult<T> {
    let mut a = find_app(tx, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let v = f(&mut a)?;
    save_app(tx, &a)?;
    Ok(v)
}

pub(crate) fn package_in(
    tx: &Transaction,
    app: &str,
    version: u32,
) -> DbResult<Option<(Package, String)>> {
    tx.query_row(
        "SELECT package, code FROM versions WHERE app = ?1 AND version = ?2",
        params![app, version],
        |r| Ok((json_column(&r.get::<_, String>(0)?)?, r.get(1)?)),
    )
    .optional()
}

pub fn package_hash(tx: &Transaction, app: &str, version: u32) -> DbResult<Option<String>> {
    let parts: Option<(String, String)> = tx
        .prepare_cached("SELECT package, code FROM versions WHERE app = ?1 AND version = ?2")?
        .query_row(params![app, version], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(parts.map(|p| crate::builtin::changes::sha256(json!(p).to_string().as_bytes())))
}

impl Core {
    pub fn new(options: SystemOptions, data_dir_id: (u64, u64)) -> DbResult<Arc<Self>> {
        let store = Store::open(&options.data_dir.join("ledger.db"), &*options.upgrading)?;
        let files = FsActor::new(&options, data_dir_id);
        let builtins = builtin::all(&options, files.clone());
        Ok(Arc::new_cyclic(|me| Self {
            store,
            builtins,
            approvals: Approvals::default(),
            answering: AtomicBool::new(options.can_answer),
            listeners: Default::default(),
            sessions: Sessions::default(),
            wishes: Default::default(),
            explaining: Default::default(),
            look_wishing: Default::default(),
            commands: Mutex::default(),
            progress: Default::default(),
            trials: Mutex::default(),
            adopting: Mutex::default(),
            secrets: Mutex::new(()),
            secrets_file: Mutex::new(()),
            keys: Keys::new(options.keyring.clone(), options.keyring_wait),
            model_lists: Mutex::default(),
            no_tools: Mutex::default(),
            wish_drafts: Mutex::default(),
            options,
            locks: ActorLocks::default(),
            clock: Mutex::default(),
            next_chain: AtomicU64::new(1),
            busy: Mutex::new(0),
            idle: Condvar::new(),
            closing: AtomicBool::new(false),
            queues: Mutex::default(),
            drawing: Default::default(),
            pictures: Default::default(),
            files,
            unfinished: Default::default(),
            watching: Default::default(),
            mailboxes: Default::default(),
            stops: Mutex::default(),
            leaving: Mutex::default(),
            installing: Mutex::default(),
            streams: Default::default(),
            ports: Default::default(),
            linking: Default::default(),
            me: me.clone(),
            #[cfg(test)]
            fault: Mutex::new(None),
        }))
    }

    pub fn now(&self) -> i64 {
        (self.options.clock)()
    }

    pub fn home(&self) -> &Path {
        &self.options.home
    }

    pub fn limits(&self) -> &Limits {
        &self.options.limits
    }

    pub fn append(&self, r: NewRecord) -> DbResult<i64> {
        self.store.append(self.now(), r)
    }

    pub fn new_chain(&self) -> u64 {
        self.next_chain.fetch_add(1, Ordering::Relaxed)
    }

    /// `page`：系统自己发的，点了打开网页界面的哪一页。
    pub fn notify(&self, app: &str, title: &str, body: &str, page: &str) -> bool {
        // 两边都要给
        let told = self.news_of_notice(app, title, body, page) | self.notify_here(app, title, body);
        told && self.may_pop()
    }

    /// 系统让不让弹出通知。
    pub(crate) fn may_pop(&self) -> bool {
        (self.options.may_pop)()
    }

    /// 只在常驻进程所在的地方通知，不推给桌面版。
    pub(crate) fn notify_here(&self, app: &str, title: &str, body: &str) -> bool {
        (self.options.notifier)(&Notification {
            app: app.into(),
            title: title.into(),
            body: body.into(),
        })
    }

    pub fn builtin(&self, id: &str) -> Option<&dyn BuiltinActor> {
        self.builtins.iter().find(|b| b.id() == id).map(|b| &**b)
    }

    /// 只在测试里有效的崩溃点。
    #[cfg(test)]
    pub fn fault_point(&self, name: &str) {
        if *self.fault.lock().unwrap() == Some(name) {
            std::process::abort();
        }
    }
    #[cfg(not(test))]
    pub fn fault_point(&self, _name: &str) {}

    pub fn app(&self, id: &str) -> DbResult<Option<AppRow>> {
        self.store.tx(|tx| find_app(tx, id))
    }

    /// 正在卸载。
    pub(crate) fn is_leaving(&self, app: &str) -> bool {
        let all = self.leaving.lock().unwrap_or_else(|e| e.into_inner());
        all.contains(app)
    }

    /// 能运行：启用中，没有暂停，也不是正在卸载。
    pub(crate) fn runs(&self, a: &AppRow) -> bool {
        a.enabled && a.paused.is_none() && !self.is_leaving(&a.app)
    }

    pub fn apps(&self) -> DbResult<Vec<AppRow>> {
        self.store.tx(app_rows)
    }

    /// 读出、修改、写回一个应用的状态。
    pub fn update_app<T>(
        &self,
        id: &str,
        f: impl FnOnce(&Transaction, &mut AppRow) -> DbResult<T>,
    ) -> DbResult<T> {
        self.store.tx(|tx| update_app(tx, id, |a| f(tx, a)))
    }

    /// 用户的设置，如询问模型用的命令。
    pub fn config<T: serde::de::DeserializeOwned>(&self, key: &str) -> DbResult<Option<T>> {
        let text: Option<String> = self.store.tx(|tx| {
            tx.query_row("SELECT value FROM config WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
        })?;
        text.map(|t| json_column(&t)).transpose()
    }

    pub fn set_config(&self, key: &str, value: Option<Value>) -> DbResult<()> {
        self.store.tx(|tx| {
            match value {
                Some(v) => tx.execute(
                    "INSERT OR REPLACE INTO config(key, value) VALUES(?1, ?2)",
                    [key, &v.to_string()],
                ),
                None => tx.execute("DELETE FROM config WHERE key = ?1", [key]),
            }
            .map(|_| ())
        })
    }

    pub fn package(&self, app: &str, version: u32) -> DbResult<Option<(Package, String)>> {
        self.store.tx(|tx| package_in(tx, app, version))
    }

    /// 安装着的这个版本的标识。应用可能换过：ID 和版本号相同，内容不一定相同。
    pub fn package_hash(&self, app: &str, version: u32) -> DbResult<Option<String>> {
        self.store.tx(|tx| package_hash(tx, app, version))
    }

    pub fn load(&self, app: &str, config: &Config) -> Result<Arc<LoadedApp>, String> {
        self.load_with(app, config, false)
    }

    /// `lenient`：还没填的设置先跳过。
    pub fn load_with(
        &self,
        app: &str,
        config: &Config,
        lenient: bool,
    ) -> Result<Arc<LoadedApp>, String> {
        let (package, code) = self
            .package(app, config.version)
            .map_err(|e| e.to_string())?
            .ok_or(format!("没有安装 {app} 的版本 {}", config.version))?;
        let permissions = package
            .manifest
            .effective_permissions(&config.settings, lenient)?;
        Ok(Arc::new(LoadedApp {
            permissions,
            contracts: self.options.contracts.all(&package.contracts),
            selected: Arc::new(self.selections().map_err(|e| e.to_string())?),
            manifest: package.manifest,
            config: config.clone(),
            code,
        }))
    }

    /// 启用中的应用；停用、暂停的返回 None。
    pub fn load_enabled(&self, app: &str) -> Option<Arc<LoadedApp>> {
        let a = self.app(app).ok()??;
        if !self.runs(&a) {
            return None;
        }
        self.load(app, a.active.as_ref()?).ok()
    }

    pub fn is_enabled(&self, app: &str) -> bool {
        self.app(app).ok().flatten().is_some_and(|a| self.runs(&a))
    }

    pub fn enabled_apps(&self) -> DbResult<Vec<Arc<LoadedApp>>> {
        Ok(self
            .apps()?
            .iter()
            .filter(|a| self.runs(a))
            .filter_map(|a| self.load(&a.app, a.active.as_ref()?).ok())
            .collect())
    }

    /// 被停用、暂停过几次。
    pub fn stops(&self, app: &str) -> u64 {
        self.stops.lock().unwrap().get(app).copied().unwrap_or(0)
    }

    /// 记下应用被停用或暂停了，正在进行的运行随后中止。要在改应用状态的事务里调用。
    pub(crate) fn count_stop(&self, app: &str) {
        *self.stops.lock().unwrap().entry(app.into()).or_default() += 1;
    }

    /// 最近 24 小时往账本里写得太多的原因。
    pub fn wrote_too_much(&self, app: &str) -> DbResult<Option<String>> {
        let limit = self.limits().app_bytes;
        let since = self.steady_now()? - 86_400_000;
        let n = self.store.app_bytes(app, since)?;
        Ok((n > limit).then(|| format!("24 小时内写进账本的内容超过 {} MB", limit >> 20)))
    }

    /// 由系统暂停应用并告诉用户。
    pub fn pause(&self, app: &str, reason: &str, parent: i64) -> DbResult<()> {
        let now = self.now();
        let newly = self.store.tx(|tx| match find_app(tx, app)? {
            Some(a) if a.paused.is_none() => update_app(tx, app, |a| {
                a.paused = Some(reason.into());
                self.count_stop(app);
                let body = json!({"app_id": app, "reason": reason});
                append(
                    tx,
                    now,
                    NewRecord::new(RecordType::Pause, body).parent(parent),
                )?;
                Ok(true)
            }),
            _ => Ok(false),
        })?;
        if newly {
            let page = format!("app/{app}");
            self.notify(SYSTEM, &format!("{app} 已暂停"), reason, &page);
        }
        Ok(())
    }

    /// 等正在进行的运行和用户命令都结束。
    pub fn wait_idle(&self) {
        let mut n = self.busy.lock().unwrap();
        while *n > 0 {
            n = self.idle.wait(n).unwrap();
        }
    }

    /// 有没有正在进行的运行和用户命令；等批准、等模型也算。
    pub(crate) fn is_busy(&self) -> bool {
        *self.busy.lock().unwrap() > 0
    }

    /// 之后不再接受用户命令；已经开始的由 `wait_idle` 等到做完。
    pub fn close(&self) {
        let _n = self.busy.lock().unwrap();
        self.closing.store(true, Ordering::Relaxed);
        self.keys.close();
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    /// 正在退出时，说明没有做完的原因。
    pub(crate) fn closing_reason(&self) -> Option<String> {
        self.is_closing().then(|| crate::failure::CLOSING.into())
    }

    /// 开始处理一个用户命令，持有期间计入 `wait_idle`。正在退出时返回 None。
    pub(crate) fn begin(&self) -> Option<Busy> {
        let mut n = self.busy.lock().unwrap();
        if self.closing.load(Ordering::Relaxed) {
            return None;
        }
        *n += 1;
        Some(Busy(self.me.upgrade()?))
    }

    /// 在后台线程里做事，计入 `wait_idle`。
    pub(crate) fn spawn(&self, f: impl FnOnce(&Core) + Send + 'static) {
        let core = self.me.upgrade().expect("Core 由 Arc 持有");
        *self.busy.lock().unwrap() += 1;
        let busy = Busy(core);
        std::thread::spawn(move || f(&busy.0));
    }
}

/// 写回途中的每一步，测试用它在第 N 步崩溃。
#[cfg(test)]
pub static CRASH_AT_STEP: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

#[cfg(test)]
type Moment = Box<dyn FnMut(&str)>;
#[cfg(test)]
thread_local! {
    /// 测试在这些时刻做点别的事，像用户正好在这时动了文件。只管本线程执行的命令。
    pub static AT_MOMENT: std::cell::RefCell<Option<Moment>> = const { std::cell::RefCell::new(None) };
}

/// 执行命令、写回途中，别人可能正好动了文件的时刻。
#[cfg(test)]
pub fn moment(name: &str) {
    AT_MOMENT.with_borrow_mut(|f| {
        if let Some(f) = f {
            f(name);
        }
    });
}
#[cfg(not(test))]
pub fn moment(_name: &str) {}

#[cfg(test)]
pub fn apply_step() {
    moment("step");
    if CRASH_AT_STEP.fetch_sub(1, Ordering::Relaxed) == 0 {
        std::process::abort();
    }
}
#[cfg(not(test))]
pub fn apply_step() {}

/// 有事在进行。
pub(crate) struct Busy(Arc<Core>);

impl Drop for Busy {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap() -= 1;
        self.0.idle.notify_all();
    }
}
