//! 网页界面：在 127.0.0.1 上提供内嵌的前端，并把白名单里的用户命令交给 `System::execute`。
//!
//! 能用这个界面就能批准一切，所以：
//! - 只有拿到一次性口令的浏览器能登录。口令经数据目录里的 socket 或文件（都只有自己能读）得到，
//!   写在网址的 `#` 后面，不会发给服务器，用一次就作废。
//! - 登录后每个请求要同时带两样：HttpOnly 的 cookie，和放在本源存储里的令牌。cookie 不区分端口，
//!   同一台电脑上别的端口的网页服务收得到它；令牌按“地址 + 端口”隔离，它们拿不到。
//! - 核对 Host（防 DNS rebinding）和 Origin，只接受 JSON 的 POST（防 CSRF）。
//! - Linux 上直接拒绝其他用户的连接。
//! - 登录只在内存里，进程退出就作废：之后别的程序占用同一个端口，骗到的也没有用。
//!
//! 安卓版不监听端口（`Web::inside`）：app 自己转交页面的请求，别的程序够不着，所以没有登录。
//! 能用哪些命令、页面能做什么，规定是同一份。
//!
//! 别的设备打开的也是这个界面，请求从 `Web::call_from` 进来：路径要什么权限在 `path_needs`，
//! 每个用户命令的在 `devices.rs` 的 `need`；结果只给发起的那一台。
//!
//! 把关的在 gate.rs。别的设备来看这一台在 guest.rs，在这一台上打开别的设备在 there.rs，
//! 几十个文件合成一包在 pack.rs。

mod gate;
pub(crate) mod guest;
pub(crate) mod http;
mod pack;
#[cfg(test)]
mod showcase;
pub mod there;

use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{
        Arc, Condvar, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    app_file,
    builtin::edit::base64,
    bundled,
    capability::CAPABILITIES,
    command::{Command, CommandError, CommandErrorCode, CommandResult, Response},
    devices::{DeviceKey, Need, need},
    llm::{LlmConfig, LlmUse},
    picking,
    ports::own,
    sandbox::engine,
    system::System,
    text, ui, updates,
};
use gate::{Behind, Gate, Room};
use http::{Policy, Reply, Request};
use there::There;

const STATUS: &str = "/api/status";
const COMMAND: &str = "/api/command";
/// 上一个还没做完的命令怎样了
const JOB: &str = "/api/job";
/// 装一个附带的应用
const SAMPLE: &str = "/api/sample";
/// 装应用文件、装之前看里面有什么的接口：内容就是文件。
const IMPORT: &str = "/api/import";
const INSPECT: &str = "/api/inspect";
/// 第三方许可证清单，几百 KB
const LICENSES: &str = "/licenses.txt";
/// 带着当场选的文件的界面操作
const ACT: &str = "/api/act";
/// 在这一台上打开别的设备。只给自己的页面，别的设备不能经这一台再去别处
const THERE: &str = "/api/there";
/// 从拍的照片里认配对码。只给自己的页面
const SCAN: &str = "/api/scan";
/// 命令多久没做完就先回答“还在做”，由页面再来问。
const WAIT: Duration = Duration::from_millis(1500);
const MAX_JOBS: usize = 32;
/// 一台别的设备最多占几个，连同做完了还没来取的；不占这一台自己的。
const MAX_DEVICE_JOBS: usize = 16;
/// 做完的命令的结果留多久。
const KEEP_RESULT: Duration = Duration::from_secs(600);

/// 一个正在做、或做完了等人来取结果的命令。
struct Work {
    /// 别的设备发起的：是哪一台，这个命令要它有什么权限
    from: Option<(DeviceKey, Need)>,
    /// 什么时候做完的，和结果；没做完时没有
    done: Option<(Instant, Vec<u8>)>,
}

impl Work {
    fn is_from(&self, who: Option<&DeviceKey>) -> bool {
        self.from.as_ref().map(|(d, _)| d) == who
    }
}

#[derive(Default)]
struct Jobs {
    all: BTreeMap<u64, Work>,
}

impl Jobs {
    /// 给 `who` 的一个命令腾出位子；满了就不行。编号是挨着的，猜得到，所以各管各的。
    fn make_room(&mut self, who: Option<&DeviceKey>) -> bool {
        let kept = |w: &Work| (w.done.as_ref()).is_none_or(|(t, _)| t.elapsed() < KEEP_RESULT);
        self.all.retain(|_, w| kept(w));
        let own = |w: &&Work| w.is_from(who);
        if who.is_none() {
            let doing = self.all.values().filter(own).filter(|w| w.done.is_none());
            return doing.count() < MAX_JOBS;
        }
        // 没来取的结果可能很大：先丢最早的
        while self.all.values().filter(own).count() >= MAX_DEVICE_JOBS {
            let mut all = self.all.iter();
            let Some(oldest) = all
                .find(|(_, w)| own(w) && w.done.is_some())
                .map(|(id, _)| *id)
            else {
                return false;
            };
            self.all.remove(&oldest);
        }
        true
    }
}

pub struct Web {
    system: Arc<System>,
    address: SocketAddr,
    gate: Gate,
    /// 连得到别的设备时才有
    there: Option<Arc<There>>,
    jobs: Mutex<Jobs>,
    changed: Condvar,
    next_job: AtomicU64,
    connections: Arc<AtomicUsize>,
}

/// 打开界面用的。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Opening {
    /// 带一次性口令的网址
    pub url: String,
    /// 会跳转到这个网址的本机网页，只有自己能读。把它交给浏览器，口令就不会出现在
    /// 别的用户也看得到的进程参数里
    pub page: PathBuf,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn css(body: &'static str) -> (&'static str, &'static [u8]) {
    ("text/css; charset=utf-8", body.as_bytes())
}

fn js(body: &'static str) -> (&'static str, &'static [u8]) {
    ("text/javascript; charset=utf-8", body.as_bytes())
}

/// 前端资源，全部内嵌。
fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    macro_rules! file {
        ($name:literal) => {
            include_str!(concat!("assets/", $name))
        };
    }
    Some(match path {
        "/" => ("text/html; charset=utf-8", file!("index.html").as_bytes()),
        "/app.css" => css(file!("app.css")),
        "/shell.css" => css(file!("shell.css")),
        "/view.css" => css(file!("view.css")),
        "/effects.css" => css(file!("effects.css")),
        // 小样，怎么来的见 tests/sample_looks.rs
        "/sample-looks.json" => ("application/json", file!("sample-looks.json").as_bytes()),
        "/icon.svg" => ("image/svg+xml", file!("icon.svg").as_bytes()),
        "/main.js" => js(file!("main.js")),
        "/api.js" => js(file!("api.js")),
        "/guest.js" => js(file!("guest.js")),
        "/there.css" => css(file!("there.css")),
        "/devices.js" => js(file!("devices.js")),
        "/elsewhere.js" => js(file!("elsewhere.js")),
        "/ports.js" => js(file!("ports.js")),
        "/giving.js" => js(file!("giving.js")),
        "/helping.js" => js(file!("helping.js")),
        "/there.js" => js(file!("there.js")),
        "/dom.js" => js(file!("dom.js")),
        "/home.js" => js(file!("home.js")),
        "/about.js" => js(file!("about.js")),
        "/download.js" => js(file!("download.js")),
        "/phone-update.js" => js(file!("phone-update.js")),
        "/me.js" => js(file!("me.js")),
        "/place.js" => js(file!("place.js")),
        "/look.js" => js(file!("look.js")),
        "/looks.css" => css(file!("looks.css")),
        "/bench.css" => css(file!("bench.css")),
        "/workbench.js" => js(file!("workbench.js")),
        "/looks.js" => js(file!("looks.js")),
        "/nav.js" => js(file!("nav.js")),
        "/samples.js" => js(file!("samples.js")),
        "/appbar.js" => js(file!("appbar.js")),
        "/effects.js" => js(file!("effects.js")),
        "/icons.js" => js(file!("icons.js")),
        "/secret.js" => js(file!("secret.js")),
        "/inputs.js" => js(file!("inputs.js")),
        "/words.js" => js(file!("words.js")),
        "/apps.js" => js(file!("apps.js")),
        "/fix.js" => js(file!("fix.js")),
        "/view.js" => js(file!("view.js")),
        "/canvas.js" => js(file!("canvas.js")),
        "/sound.js" => js(file!("sound.js")),
        "/chat.js" => js(file!("chat.js")),
        "/rich.js" => js(file!("rich.js")),
        "/code-colors.js" => js(file!("code-colors.js")),
        http::WORKER => js(file!("canvas-worker.js")),
        "/canvas-prelude.js" => js(&CANVAS),
        "/engine.wasm" => ("application/wasm", engine::WASM),
        "/pictures.js" => js(file!("pictures.js")),
        "/qr.js" => js(file!("qr.js")),
        "/widgets.js" => js(file!("widgets.js")),
        "/files.js" => js(file!("files.js")),
        "/progress.js" => js(file!("progress.js")),
        "/wish.js" => js(file!("wish.js")),
        "/explain.js" => js(file!("explain.js")),
        "/timeline.js" => js(file!("timeline.js")),
        "/approvals.js" => js(file!("approvals.js")),
        "/asking.js" => js(file!("asking.js")),
        "/auto.js" => js(file!("auto.js")),
        "/rules.js" => js(file!("rules.js")),
        "/contents.js" => js(file!("contents.js")),
        "/trial.js" => js(file!("trial.js")),
        "/saved.js" => js(file!("saved.js")),
        "/share.js" => js(file!("share.js")),
        "/prefill.js" => js(file!("prefill.js")),
        "/give.js" => js(file!("give.js")),
        "/uninstall.js" => js(file!("uninstall.js")),
        "/resources.js" => js(file!("resources.js")),
        "/costs.js" => js(file!("costs.js")),
        "/mail.js" => js(file!("mail.js")),
        "/return.js" => js(file!("return.js")),
        "/settings.js" => js(file!("settings.js")),
        "/phone.js" => js(file!("phone.js")),
        "/moves.js" => js(file!("moves.js")),
        "/touch.js" => js(file!("touch.js")),
        "/motion.js" => js(file!("motion.js")),
        "/glass.js" => js(file!("glass.js")),
        "/bar.js" => js(file!("bar.js")),
        "/permissions.js" => js(file!("permissions.js")),
        "/characters.js" => js(&CHARACTERS),
        "/capabilities.js" => js(&NAMES),
        _ => return None,
    })
}

/// 内置能力的短名字：由能力的定义生成，前端不另写一份。
static NAMES: LazyLock<String> = LazyLock::new(|| {
    let all: BTreeMap<_, _> = (CAPABILITIES.iter()).map(|c| (c.name, c.title)).collect();
    format!("export const capabilities = {};\n", json!(all))
});

/// 画布的代码跑起来之前先执行的，和启用前检查时用的一样。
static CANVAS: LazyLock<String> = LazyLock::new(ui::canvas::prelude);

/// 哪些字符要显式写出来：由 text.rs 生成，前端不另写一份。
static CHARACTERS: LazyLock<String> = LazyLock::new(|| {
    let ranges = |f: fn(char) -> bool| {
        let mut out: Vec<(u32, u32)> = vec![];
        for c in ('\0'..=char::MAX).filter(|c| f(*c)).map(u32::from) {
            match out.last_mut() {
                Some((_, last)) if *last + 1 == c => *last = c,
                _ => out.push((c, c)),
            }
        }
        json!(out)
    };
    format!(
        "export const deceptive = {};\nexport const invisible = {};\n",
        ranges(text::is_deceptive),
        ranges(text::is_invisible)
    )
});

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

/// 界面能用哪些命令。新增的命令必须在这里表态。
fn check_allowed(c: &Command) -> CommandResult<()> {
    use Command::*;
    match c {
        Permissions { .. }
        | BundledApp { .. }
        | UpdateBundled { .. }
        | MuteBundled { .. }
        | SetPermission { .. }
        | SetThrough { .. }
        | SetOptional { .. }
        | Contract { .. }
        | Providers {}
        | CheckProvider { .. }
        | ChooseProvider { .. }
        | ConfirmPermissions { .. }
        | Preview { .. }
        | ConfirmPlan { .. }
        | AgreeAndEnable { .. }
        | EnableTogether { .. }
        | DiscardPending { .. }
        | Settings { .. }
        | SetSettings { .. }
        | Folders { .. }
        | Enable { .. }
        | Disable { .. }
        | CheckUninstall { .. }
        | Uninstall { .. }
        | UninstalledApps {}
        | AppData { .. }
        | ClearAppData { .. }
        | AppDataList { .. }
        | AppDataValue { .. }
        | RemoveAppData { .. }
        | ExportApp { .. }
        | ShareApp { .. }
        | Trigger { .. }
        | AppView { .. }
        | AppPicture { .. }
        | AppCanvas { .. }
        | Glance { .. }
        | AppAct { .. }
        | UndoRun { .. }
        | UndoRequest { .. }
        | Timeline { .. }
        | Run { .. }
        | Rules {}
        | AddRule { .. }
        | RemoveRule { .. }
        | AutoAllowed {}
        | AskInstead { .. }
        | EndWholeRun { .. }
        | Secrets {}
        | SetSecret { .. }
        | RemoveSecret { .. }
        | SecretStore {}
        | UnlockSecrets {}
        | MoveSecrets { .. }
        | MailAccounts {}
        | SetMailAccount { .. }
        | TryMailAccount { .. }
        | MailFolders { .. }
        | RemoveMailAccount { .. }
        | SetMailSensitive { .. }
        | Models {}
        | ModelUsage { .. }
        | ModelCalls { .. }
        | SetModelService { .. }
        | RemoveModelService { .. }
        | SetModelPrice { .. }
        | SetModelConfig { .. }
        | RemoveModelConfig { .. }
        | SetModelUse { .. }
        | ListModels { .. }
        | TryModel { .. }
        | TrialInfo { .. }
        | RunTrial { .. }
        | UseTrial { .. }
        | CancelTrials { .. }
        | Approvals {}
        | Answer { .. }
        | FillOptional { .. }
        | Unanswered {}
        | Rerun { .. }
        | Dismiss { .. }
        | LlmConfig { .. }
        | WishNotice {}
        | AcceptWishNotice { .. }
        | Wish { .. }
        | ReplyWish { .. }
        | MoreForWish { .. }
        | CancelWish { .. }
        | SayNext { .. }
        | UnsayNext { .. }
        | WishTalk { .. }
        | LookChanges { .. }
        | CheckFix { .. }
        | Fix { .. }
        | VersionChanges { .. }
        | WishStatus { .. }
        | WishProgress { .. }
        | ExplainProgress { .. }
        | ChatProgress { .. }
        | StopChat { .. }
        | FileProgress { .. }
        | StopFiles { .. }
        | TrialProgress { .. }
        | Wishes { .. }
        | Explanations { .. }
        | Explain { .. }
        | ExplanationCall { .. }
        | Package { .. }
        | Apps {}
        | Versions { .. }
        | Rollback { .. }
        | CheckRollback { .. }
        | Problems {}
        | Records { .. }
        | Home {}
        | Opened { .. }
        | Storage {}
        | DataPlace {}
        | DeleteUpgradeBackup {}
        | About {}
        | Licenses {}
        | CheckUpdates {}
        | SetDailyUpdates { .. }
        | SetContentRetention { .. }
        | SetRecordInput { .. }
        | WishCalls { .. }
        | CheckDeleteContents { .. }
        | DeleteContents { .. }
        | DeleteHistory { .. }
        | Look {}
        | PreviewLook { .. }
        | WishLook { .. }
        | CancelLookWish {}
        | UseLook { .. }
        | KeepLook { .. }
        | BackLook { .. }
        | ResetLook {}
        | SetAppLook { .. }
        | PinApps { .. }
        | Devices {}
        | RenameDevice { .. }
        | SetDeviceRights { .. }
        | RemoveDevice { .. }
        | NameThisDevice { .. }
        | SetLinking { .. }
        | SetIdentity { .. }
        | StartPairing {}
        | JoinDevice { .. }
        | Pairing {}
        | AcceptPairing { .. }
        | AcceptIntroduced { .. }
        | DeclineIntroduced { .. }
        | Giving {}
        | GiveSecrets { .. }
        | StopGiving { .. }
        | TakeSecrets { .. }
        | DeclineSecrets { .. }
        | ForgetGiven { .. }
        | StopPairing {}
        | Ports {}
        | AddPort { .. }
        | ChangePort { .. }
        | RemovePort { .. }
        | RevokePort { .. }
        | OpenPort { .. }
        | ClosePort { .. } => Ok(()),
        HelpOthers { .. } | StopHelping {} | HelpingNow {} => Ok(()),
        SetLlmConfig { what, config } => match config {
            Some(c) if !is_default_but_model(*what, c) => Err(invalid(
                "界面里只能换默认命令的模型和花费上限；换成别的程序要在终端里用 wishledger models external",
            )),
            _ => Ok(()),
        },
        // 内容大，另有接口
        ImportApp { .. } => Err(invalid("要用 /api/import")),
        InspectAppFile { .. } => Err(invalid("要用 /api/inspect")),
        // 装任意代码、开 agent 会话、冒充 agent 都不给
        Check { .. }
        | Install { .. }
        | StartAgent { .. }
        | AgentRequest { .. }
        | EndAgent { .. }
        | AgentWorkdirs {}
        | FindContracts { .. }
        | Types {} => Err(invalid("界面不提供这个命令")),
    }
}

/// 一个请求的内容最多多大。
fn most(path: &str) -> usize {
    match path {
        IMPORT | INSPECT => app_file::MAX_FILE,
        ACT | SCAN => picking::MAX_BODY,
        _ => http::MAX_BODY,
    }
}

/// 从别的设备来时，走这条路要有什么权限；没有写在这里的都不行。用户命令再各查各的。
fn path_needs(path: &str) -> Option<Need> {
    Some(match path {
        STATUS | COMMAND | ACT | JOB => Need::Operate,
        SAMPLE | INSPECT | IMPORT => Need::Approve,
        _ => return None,
    })
}

/// 和默认命令相比，只有模型和花费上限不同。它在沙箱外执行，不能让网页指定任意程序。
fn is_default_but_model(what: LlmUse, c: &LlmConfig) -> bool {
    let default = LlmConfig::default_for(what).command;
    let ok = |i: usize, v: &str| match i.checked_sub(1).map(|i| default[i].as_str()) {
        Some("--model") => {
            (1..=64).contains(&v.len())
                && v.starts_with(|c: char| c.is_ascii_alphanumeric())
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-[]".contains(c))
        }
        Some("--max-budget-usd") => {
            v.len() <= 5
                && v.chars().all(|c| c.is_ascii_digit() || c == '.')
                && v.parse().is_ok_and(|n: f64| (0.01..=5.0).contains(&n))
        }
        _ => false,
    };
    c.command.len() == default.len()
        && (c.command.iter().zip(&default).enumerate()).all(|(i, (a, b))| a == b || ok(i, a))
}

fn answer(r: &CommandResult) -> Vec<u8> {
    let v = match r {
        Ok(r) => json!({"ok": r}),
        Err(e) => json!({"error": e}),
    };
    v.to_string().into_bytes()
}

fn reply(body: Vec<u8>) -> Reply {
    Reply::new(200, "application/json", body)
}

fn error(e: CommandError) -> Reply {
    reply(answer(&Err(e)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    sample: String,
}
/// 一张照片，整个文件，base64。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Photo {
    data: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    job: u64,
}

fn body<T: DeserializeOwned>(body: &[u8]) -> CommandResult<T> {
    serde_json::from_slice(body).map_err(|e| invalid(format!("看不懂的命令：{e}")))
}

/// 页面要的一个文件，不含秘密。
pub struct Page {
    pub kind: &'static str,
    pub body: &'static [u8],
    /// 要一起给的头：CSP 等
    pub headers: Vec<(&'static str, Cow<'static, str>)>,
}

impl Page {
    /// 当成文字给出来；不是文字的（画布的引擎）写成 base64，第二项为真。
    pub fn text(&self) -> (Cow<'static, str>, bool) {
        as_text(self.body)
    }
}

fn as_text(body: &[u8]) -> (Cow<'_, str>, bool) {
    match std::str::from_utf8(body) {
        Ok(s) => (s.into(), false),
        Err(_) => (base64(body).into(), true),
    }
}

pub fn page(path: &str) -> Option<Page> {
    let (kind, body) = asset(path)?;
    Some(Page {
        kind,
        body,
        headers: Policy::of(path).headers(),
    })
}

impl Web {
    fn new(system: Arc<System>, address: SocketAddr, listens: bool) -> Arc<Self> {
        // cookie 不区分端口，名字带上端口，两个常驻进程才不会互相覆盖
        let cookie = format!("wishledger_{}", address.port());
        let gate = Gate::new(address.to_string(), Some(cookie));
        let there = listens.then(|| Arc::new(There::new(system.clone(), gate.origin())));
        Arc::new(Self {
            system,
            address,
            gate,
            there,
            jobs: Mutex::default(),
            changed: Condvar::new(),
            next_job: AtomicU64::new(1),
            connections: Arc::default(),
        })
    }

    /// 不监听：由同一个 app 里的外壳转交，见 [`Web::call`]。
    pub fn inside(system: Arc<System>) -> Arc<Self> {
        Self::new(system, (Ipv4Addr::UNSPECIFIED, 0).into(), false)
    }

    /// 外壳转交的一个请求，返回状态和 JSON。调用的人要保证它来自我们自己的页面。
    pub fn call(self: &Arc<Self>, path: &str, body: &[u8]) -> (u16, Cow<'static, [u8]>) {
        let r = self.sized_api(None, path, body);
        (r.status, r.body)
    }

    /// 别的设备发来的一个请求。和 [`Web::call`] 一样回答，但先看那台设备有没有权限。
    /// 调用的人要保证对方真的是 `device`：安全层核对过它有那把私钥。
    pub fn call_from(
        self: &Arc<Self>,
        device: &DeviceKey,
        path: &str,
        body: &[u8],
    ) -> (u16, Cow<'static, [u8]>) {
        let r = self.from_device(device, path, body);
        (r.status, r.body)
    }

    fn from_device(self: &Arc<Self>, device: &DeviceKey, path: &str, body: &[u8]) -> Reply {
        match self.may_ask(device, path) {
            Some(Ok(())) => self.sized_api(Some(device), path, body),
            Some(Err(e)) => error(e),
            None => Reply::text(404, "没有这个接口"),
        }
    }

    /// 认不认得这台设备。
    pub fn knows(&self, device: &DeviceKey) -> bool {
        self.system.knows_device(device)
    }

    /// 它走这条路，内容最多收多大：没有权限的，不用收大的。
    pub fn accepts_from(&self, device: &DeviceKey, path: &str) -> usize {
        match self.may_ask(device, path) {
            Some(Ok(())) => most(path),
            _ => http::MAX_BODY,
        }
    }

    /// 没有这条路时没有。
    fn may_ask(&self, device: &DeviceKey, path: &str) -> Option<CommandResult<()>> {
        Some(self.system.check_device(device, path_needs(path)?))
    }

    fn sized_api(self: &Arc<Self>, from: Option<&DeviceKey>, path: &str, body: &[u8]) -> Reply {
        match body.len() > most(path) {
            true => Reply::text(413, "内容太大"),
            false => self.api(from, path, body),
        }
    }

    /// 开始监听。端口由系统分配。
    pub fn start(system: Arc<System>) -> io::Result<Arc<Self>> {
        let listener = own::listen(Ipv4Addr::LOCALHOST, 0)?;
        let web = Self::new(system, listener.local_addr()?, true);
        gate::serve(vec![listener], &web, &web.connections);
        Ok(web)
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// 新的一次性口令。
    pub fn open(&self) -> io::Result<Opening> {
        let url = self.gate.url()?;
        let dir = &self.system.options().data_dir;
        let (page, new) = (dir.join("open.html"), dir.join("open.html.new"));
        let _ = std::fs::remove_file(&new);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        write!(
            f,
            "<!doctype html><meta charset=utf-8><meta name=referrer content=no-referrer>\
             <meta http-equiv=refresh content=\"0;url={url}\"><title>wishledger</title>\
             <p>正在打开 wishledger…"
        )?;
        drop(f);
        std::fs::rename(&new, &page)?;
        Ok(Opening { url, page })
    }

    /// 已经知道是谁发来的了：`from` 是别的设备，没有就是这一台自己的页面。
    fn api(self: &Arc<Self>, from: Option<&DeviceKey>, path: &str, content: &[u8]) -> Reply {
        match path {
            STATUS => match self.status(from) {
                Ok(v) => reply(v.to_string().into_bytes()),
                Err(e) => error(e),
            },
            COMMAND => match body::<Command>(content).and_then(|c| {
                check_allowed(&c)?;
                Ok(c)
            }) {
                Ok(c) => self.run(from, c),
                Err(e) => error(e),
            },
            // 带着当场选的文件的界面操作，别的命令不能这么大
            ACT => match body::<Command>(content) {
                Ok(c @ Command::AppAct { .. }) => self.run(from, c),
                Ok(_) => error(invalid("这里只收界面操作")),
                Err(e) => error(e),
            },
            SAMPLE => {
                let find = |s: Sample| bundled::found(&s.sample).ok_or(invalid("没有这个样例"));
                match body(content).and_then(find) {
                    Ok(p) => {
                        let package = Box::new(p.clone());
                        self.run(from, Command::Install { package })
                    }
                    Err(e) => error(e),
                }
            }
            INSPECT => match app_file::read(content) {
                Ok(file) => self.run(from, Command::InspectAppFile { file }),
                Err(e) => error(invalid(e)),
            },
            // 装应用文件：和装样例一样只到待启用，之后每一步都要用户确认
            IMPORT => match app_file::read(content) {
                Ok(file) => self.run(from, Command::ImportApp { file }),
                Err(e) => error(invalid(e)),
            },
            JOB => match body::<Job>(content) {
                Ok(j) => self.job(from, j.job, Duration::from_millis(300)),
                Err(e) => error(e),
            },
            THERE if from.is_none() => match &self.there {
                Some(t) => t.answer(content),
                None => error(invalid("这一台没有连着别的设备")),
            },
            SCAN if from.is_none() => {
                match body::<Photo>(content).and_then(|p| self.system.read_pairing_photo(&p.data)) {
                    Ok(code) => reply(json!({"ok": {"code": code}}).to_string().into_bytes()),
                    Err(e) => error(e),
                }
            }
            _ => Reply::text(404, "没有这个接口"),
        }
    }

    /// 页面每两秒来问一次：待批准的，账本有没有新记录，看着的文件夹、邮箱有没有新的问题。
    fn status(&self, from: Option<&DeviceKey>) -> CommandResult<Value> {
        let approvals = self.system.execute(Command::Approvals {})?;
        let Response::Approvals(approvals) = approvals else {
            return Err(invalid("内部错误"));
        };
        let Response::Home(home) = self.system.execute(Command::Home {})? else {
            return Err(invalid("内部错误"));
        };
        let mut now = json!({
            "approvals": approvals,
            "last_record": self.system.last_record()?,
            "watching": self.system.watch_state(),
            "samples": bundled::samples(),
            "look": self.system.look_now()?,
            "home": home,
            // 待批准的页面用来看出“实际位置”和写的是不是同一处
            "home_folder": self.system.home_folder(),
        });
        // 从别的设备来看的：页面收起它不能做的（guest.js）；这一台换了版本，页面要重新取
        if let Some(d) = from.and_then(|d| self.system.device(d)) {
            now["guest"] = json!({"rights": d.rights, "pages": pack::Pack::own().sum});
        }
        // 别的自己的设备上等着批准的。从别的设备来看时没有：不能经这一台再去第三台
        if from.is_none() {
            now["elsewhere"] = json!(self.system.waiting_elsewhere());
            now["introduced"] = json!(self.system.introduced_count());
            let (waiting, lost) = self.system.giving_count();
            now["giving"] = json!({"waiting": waiting, "lost": lost});
        }
        Ok(now)
    }

    /// 在另一个线程里执行。等审批可能要几分钟，不能一直占着浏览器有限的连接。
    fn run(self: &Arc<Self>, from: Option<&DeviceKey>, c: Command) -> Reply {
        let not_ready = |m: &str| error(CommandError::new(CommandErrorCode::NotReady, m));
        // 拿着它期间，退出会等
        let Some(busy) = self.system.begin() else {
            return not_ready("常驻进程正在退出，这个命令没有执行");
        };
        let id = self.next_job.fetch_add(1, Ordering::Relaxed);
        let device = from.copied();
        {
            let mut jobs = lock(&self.jobs);
            if !jobs.make_room(from) {
                return not_ready("正在进行的操作太多，等一些做完再试");
            }
            let from = device.map(|d| (d, need(&c)));
            jobs.all.insert(id, Work { from, done: None });
        }
        let web = self.clone();
        std::thread::spawn(move || {
            let _busy = busy;
            let run = std::panic::AssertUnwindSafe(|| match &device {
                Some(d) => web.system.execute_from(d, c),
                None => web.system.execute(c),
            });
            let r = std::panic::catch_unwind(run).unwrap_or_else(|_| {
                Err(CommandError::new(
                    CommandErrorCode::Internal,
                    "内部错误，命令可能没有做完",
                ))
            });
            let done = (Instant::now(), answer(&r));
            if let Some(w) = lock(&web.jobs).all.get_mut(&id) {
                w.done = Some(done);
            }
            web.changed.notify_all();
        });
        self.job(from, id, WAIT)
    }

    /// 等命令做完；没做完就回答编号。结果只给一次，只给发起的那一台。
    fn job(&self, who: Option<&DeviceKey>, id: u64, wait: Duration) -> Reply {
        let doing =
            |j: &mut Jobs| (j.all.get(&id)).is_some_and(|w| w.is_from(who) && w.done.is_none());
        let (mut jobs, _) = self
            .changed
            .wait_timeout_while(lock(&self.jobs), wait, doing)
            .unwrap_or_else(|e| e.into_inner());
        if doing(&mut jobs) {
            return reply(json!({"running": id}).to_string().into_bytes());
        }
        let found = (jobs.all.get(&id))
            .is_some_and(|w| w.is_from(who))
            .then(|| jobs.all.remove(&id));
        drop(jobs);
        let Some(Work {
            from,
            done: Some((_, body)),
        }) = found.flatten()
        else {
            return error(CommandError::new(
                CommandErrorCode::NotFound,
                "找不到这次操作的结果，请看时间线",
            ));
        };
        // 做的时候，可能移除了那台设备、收回了权限
        match from.map(|(d, need)| self.system.check_device(&d, need)) {
            Some(Err(e)) => error(e),
            _ => reply(body),
        }
    }
}

impl Behind for Web {
    const MOST: usize = 32;

    /// 只有登录后交来应用文件、当场选的文件的可以大。
    fn room(&self, r: &Request) -> Room {
        match most(&r.path) {
            most if most > http::MAX_BODY && self.gate.logged_in(r) => Room {
                most,
                time: Duration::from_secs(60),
                seat: None,
            },
            _ => Room::SMALL,
        }
    }

    fn handle(self: &Arc<Self>, r: &Request) -> Reply {
        if !self.gate.right_host(r) {
            return Reply::text(421, "地址不对");
        }
        match r.method.as_str() {
            // 页面本身没有秘密，数据都要登录后才能取
            "GET" | "HEAD" => {}
            "POST" => {
                return match self.gate.enter(r) {
                    Ok(()) => self.api(None, &r.path, &r.body),
                    Err(e) => e,
                };
            }
            _ => return Reply::text(405, "不支持"),
        }
        if r.path == LICENSES {
            return match updates::third_party() {
                Some(t) => Reply::new(200, "text/plain; charset=utf-8", t),
                None => Reply::text(404, "没有带清单"),
            };
        }
        if let Some(page) = self.there.as_ref().and_then(|t| t.page(&r.path)) {
            return page;
        }
        match asset(&r.path) {
            Some((kind, body)) => Reply {
                policy: Policy::of(&r.path),
                ..Reply::new(200, kind, body)
            },
            None => Reply::text(404, "没有这个页面"),
        }
    }
}

#[cfg(test)]
mod tests;
