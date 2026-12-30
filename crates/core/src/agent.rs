//! 接入 coding agent：一次 agent 会话是内置应用 `agent` 的一次运行。
//! agent 发出的每个请求都走 broker；它的权限只有用户给的那个工作目录。

use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    broker::Run,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, LoadedApp},
    ledger::{DbResult, NewRecord, RecordType, append},
    llm::is_inside,
    manifest::{Config, Manifest, Permissions, Scope, Trigger, expand_home},
    runs::RunKind,
    sandbox::{Budget, Host, Stopped, StoppedBy},
    types::{ErrorCode, Reply, RequestError},
};

/// 内置应用的 ID。
pub const AGENT: &str = "agent";

/// agent 能用的能力，范围都是工作目录。
pub const CAPABILITIES: &[&str] = &["fs.list", "fs.read", "fs.write", "fs.edit", "cmd.run"];

/// 新的会话编号（UUID 第 4 版）。
pub fn new_conversation() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h = crate::builtin::changes::hex(&b);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

/// 启动 agent 的要求。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentSpec {
    /// 工作目录，绝对路径或以 `~/` 开头
    pub workdir: String,
    pub task: String,
    /// 哪次对话：agent 自己的会话编号
    #[serde(default)]
    pub conversation: String,
    /// 执行命令不用逐条询问用户（仍然在沙箱里，仍受用户的规则限制）
    #[serde(default)]
    pub allow_commands: bool,
    /// 这个进程退出后，会话自动结束
    #[serde(default)]
    pub owner_pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentStarted {
    pub run_id: i64,
    /// 实际路径
    pub workdir: String,
}

/// 进行中的 agent 会话。
pub struct Session {
    pub workdir: PathBuf,
    workdir_id: (u64, u64),
    pub task: String,
    pub allow_commands: bool,
    owner: Option<u32>,
    ended: AtomicBool,
    /// 正在处理的请求数
    busy: Mutex<usize>,
    idle: Condvar,
    /// 正在执行命令并写回工作目录
    pub writing: Mutex<()>,
}

impl Session {
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// 工作目录还是启动时的那个。
    pub fn check_workdir(&self) -> Result<(), String> {
        let id = self.workdir.symlink_metadata().map(|m| (m.dev(), m.ino()));
        if id.is_ok_and(|i| i == self.workdir_id) {
            Ok(())
        } else {
            Err("工作目录被移走或换掉了".into())
        }
    }
}

#[derive(Default)]
pub struct Sessions(Mutex<HashMap<i64, Arc<Run>>>);

/// 一次进行中的会话，给用户看。
pub(crate) struct Going {
    pub run: i64,
    pub workdir: PathBuf,
    pub task: String,
    pub allow_commands: bool,
}

impl Core {
    pub(crate) fn sessions_now(&self) -> Vec<Going> {
        let all = self.sessions.0.lock().unwrap();
        let mut out: Vec<_> = (all.values())
            .filter_map(|r| Some((r.id, r.session.as_ref()?)))
            .filter(|(_, s)| !s.ended())
            .map(|(run, s)| Going {
                run,
                workdir: s.workdir.clone(),
                task: s.task.clone(),
                allow_commands: s.allow_commands,
            })
            .collect();
        out.sort_by_key(|s| s.run);
        out
    }
}

fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

/// 系统目录。
const SYSTEM_DIRS: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/nix",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/var/lib",
    "/var/run",
    "/Library",
    "/System",
    "/Applications",
];

pub fn is_system_dir(p: &Path) -> bool {
    // U 盘挂载在 /run/media 里，和 /media、/mnt、/Volumes 一样
    SYSTEM_DIRS.iter().any(|s| p.starts_with(s)) && !p.starts_with("/run/media")
}

/// 找出工作目录的实际位置；范围太大或含有系统文件、密钥的地方不行。
fn check_workdir(path: &str, home: &Path, data: &Path) -> CommandResult<PathBuf> {
    let p = expand_home(path, home);
    if !p.is_absolute() {
        return Err(invalid("工作目录要写绝对路径或以 ~/ 开头"));
    }
    let real = p
        .canonicalize()
        .map_err(|e| invalid(format!("工作目录 {path}：{e}")))?;
    if !real.is_dir() || real.to_str().is_none() {
        return Err(invalid(format!("{path} 不是目录，或路径不是有效的 UTF-8")));
    }
    let home = home.canonicalize().unwrap_or(home.into());
    if home.starts_with(&real) {
        return Err(invalid("工作目录不能是整个个人文件夹或它的上级"));
    }
    if real.starts_with(data) || data.starts_with(&real) {
        return Err(invalid("工作目录不能和系统自己的数据目录重叠"));
    }
    if let Ok(rest) = real.strip_prefix(&home) {
        let first = rest.components().next();
        if first.is_some_and(|c| c.as_os_str().as_encoded_bytes().starts_with(b"."))
            || rest.starts_with("Library")
        {
            return Err(invalid(
                "个人文件夹里的隐藏目录常有密钥和设置，不能当工作目录",
            ));
        }
    } else {
        if is_system_dir(&real) {
            return Err(invalid("系统目录不能当工作目录"));
        }
    }
    if real.components().count() < 3 && real != Path::new("/work") {
        return Err(invalid("工作目录范围太大"));
    }
    Ok(real)
}

/// wishledger 自己的程序不能在工作目录里：agent 能换掉它，用户下次运行就在沙箱外执行 agent 的程序。
/// `workdir` 要是实际位置。
pub fn check_own_program(workdir: &Path, program: &Path) -> Result<(), String> {
    if !is_inside(program, &[workdir.into()]) {
        return Ok(());
    }
    let p = program.display();
    Err(format!(
        "wishledger 自己的程序在这个工作目录里（{p}），agent 能换掉它，你下次运行就会执行 agent 写的程序。\
         请先把它复制到别处，以后都用那一份（常驻进程也是），如：mkdir -p ~/.local/bin && cp {p} ~/.local/bin/"
    ))
}

/// 登录后自动启动的程序也不能在工作目录里：agent 换掉后，下次登录就在沙箱外运行。
/// `config`：用户的配置在哪里。
pub fn check_autostart(workdir: &Path, config: Option<&Path>) -> Result<(), String> {
    let dirs = [workdir.into()];
    let all = config.map(crate::autostart::programs).unwrap_or_default();
    match all.iter().find(|(_, p)| is_inside(p, &dirs)) {
        None => Ok(()),
        Some((file, p)) => Err(format!(
            "登录后自动启动的程序在这个工作目录里（{}），agent 能换掉它，下次登录就会执行 agent 写的程序。\
             请先关掉自动启动，或改成别处的程序；写在 {}",
            p.display(),
            file.display()
        )),
    }
}

pub(crate) fn app(workdir: &str) -> LoadedApp {
    let permissions: Permissions = CAPABILITIES
        .iter()
        .map(|c| (c.to_string(), Scope::Folders(vec![workdir.into()])))
        .collect();
    LoadedApp {
        manifest: Manifest {
            id: AGENT.into(),
            version: 1,
            name: "agent".into(),
            description: String::new(),
            icon: None,
            color: None,
            settings: Default::default(),
            triggers: vec![Trigger {
                event: "manual".into(),
                daily: None,
                every: None,
                if_missed: None,
                folder: None,
                mailbox: None,
                only_if: None,
                actor: "main".into(),
            }],
            ui: None,
            permissions: Default::default(),
            limits: Default::default(),
            optional: Default::default(),
            llm_uses: Default::default(),
            provides: Default::default(),
        },
        config: Config {
            version: 1,
            settings: Default::default(),
        },
        permissions,
        code: String::new(),
        contracts: Default::default(),
        selected: Default::default(),
    }
}

impl Core {
    pub fn start_agent(&self, spec: AgentSpec, parent: i64) -> CommandResult<AgentStarted> {
        if spec.task.len() > 100_000 || spec.conversation.len() > 200 {
            return Err(invalid("任务或对话编号太长"));
        }
        let workdir = check_workdir(&spec.workdir, self.home(), &self.options.data_dir)?;
        let meta = workdir
            .symlink_metadata()
            .map_err(|e| invalid(format!("工作目录：{e}")))?;
        if let Some(h) = &self.options.helper {
            check_own_program(&workdir, h.path()).map_err(invalid)?;
        }
        check_autostart(&workdir, self.options.config_dir.as_deref()).map_err(invalid)?;
        let shown = workdir.to_string_lossy().into_owned();
        let app = Arc::new(app(&shown));
        let mut body = Self::start_body(&app, RunKind::Agent);
        body["workdir"] = json!(shown);
        body["task"] = json!(spec.task);
        body["conversation"] = json!(spec.conversation);
        body["allow_commands"] = json!(spec.allow_commands);
        let now = self.now();
        let id = self.store.tx(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO agent_workdirs(path) VALUES(?1)",
                [&shown],
            )?;
            append(
                tx,
                now,
                NewRecord::new(RecordType::RunStart, body).parent(parent),
            )
        })?;
        let session = Arc::new(Session {
            workdir,
            workdir_id: (meta.dev(), meta.ino()),
            task: spec.task,
            allow_commands: spec.allow_commands,
            owner: spec.owner_pid,
            ended: AtomicBool::new(false),
            busy: Mutex::new(0),
            idle: Condvar::new(),
            writing: Mutex::new(()),
        });
        let run = Run {
            core: self.me.upgrade().expect("Core 由 Arc 持有"),
            id,
            chain: self.new_chain(),
            depth: 0,
            app,
            preview: None,
            // 会话本身不限时；每条命令各有上限
            budget: Budget::new(Duration::from_secs(365 * 86400)),
            requests: AtomicU32::new(0),
            model_ms: AtomicU64::new(0),
            app_ms: AtomicU64::new(0),
            idle_ms: AtomicU64::new(0),
            file_bytes: AtomicU64::new(0),
            raw_files: Default::default(),
            events: AtomicU32::new(0),
            stops: 0,
            askers: vec![],
            asked: Arc::default(),
            logs: Mutex::default(),
            session: Some(session),
            action: false,
            halted: Arc::default(),
            unanswered: AtomicBool::new(false),
        };
        self.sessions.0.lock().unwrap().insert(id, Arc::new(run));
        Ok(AgentStarted {
            run_id: id,
            workdir: shown,
        })
    }

    /// 处理 agent 的一个请求。参数里的相对路径相对于工作目录。
    pub fn agent_request(
        &self,
        run: i64,
        capability: &str,
        mut args: Value,
        reason: Option<String>,
    ) -> CommandResult<Reply> {
        let run = self
            .sessions
            .0
            .lock()
            .unwrap()
            .get(&run)
            .cloned()
            .ok_or_else(|| {
                CommandError::new(CommandErrorCode::NotFound, "没有这个进行中的 agent 会话")
            })?;
        let session = run.session.as_ref().expect("会话都有");
        *session.busy.lock().unwrap() += 1;
        struct Done<'a>(&'a Session);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                *self.0.busy.lock().unwrap() -= 1;
                self.0.idle.notify_all();
            }
        }
        let _done = Done(session);
        if session.ended() {
            let e = RequestError::new(ErrorCode::Denied, "agent 会话已结束");
            return Ok(Reply::Error(e));
        }
        for key in ["path", "dir"] {
            if let Some(p) = args[key].as_str()
                && !p.starts_with('/')
                && p != "~"
                && !p.starts_with("~/")
            {
                args[key] = json!(session.workdir.join(p).components().collect::<PathBuf>());
            }
        }
        Ok(run.request(capability, args, reason))
    }

    /// 结束会话：等着答复的请求作废，正在执行的命令中止，再记账。
    pub fn end_agent(&self, id: i64, result: Result<Value, String>, log: String) -> DbResult<bool> {
        let run = self.sessions.0.lock().unwrap().get(&id).cloned();
        let Some(session) = run.and_then(|r| r.session.clone()) else {
            return Ok(false);
        };
        if session.ended.swap(true, Ordering::Relaxed) {
            return Ok(false);
        }
        let mut busy = session.busy.lock().unwrap();
        while *busy > 0 {
            busy = session.idle.wait(busy).unwrap();
        }
        drop(busy);
        self.sessions.0.lock().unwrap().remove(&id);
        self.end_run(
            id,
            &result.map_err(|e| Stopped::new(StoppedBy::App, e)),
            log,
        )?;
        Ok(true)
    }

    /// agent 用过的全部工作目录：里面的东西都可能是它写的。单独存着，删除历史不影响。
    pub fn agent_workdirs(&self) -> DbResult<Vec<PathBuf>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT path FROM agent_workdirs ORDER BY path")?
                .query_map([], |r| r.get::<_, String>(0).map(PathBuf::from))?
                .collect()
        })
    }

    pub fn agent_running(&self, run: i64) -> bool {
        self.sessions.0.lock().unwrap().contains_key(&run)
    }

    /// 启动它的进程已经不在了的会话要结束。
    pub fn end_orphan_agents(&self) -> DbResult<()> {
        let gone: Vec<i64> = self
            .sessions
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|r| {
                let pid = r.session.as_ref().and_then(|s| s.owner);
                pid.and_then(|p| rustix::process::Pid::from_raw(p as i32))
                    .is_some_and(|p| {
                        rustix::process::test_kill_process(p) == Err(rustix::io::Errno::SRCH)
                    })
            })
            .map(|r| r.id)
            .collect();
        for id in gone {
            self.end_agent(id, Err("启动它的进程中途退出".into()), String::new())?;
        }
        Ok(())
    }

    pub fn end_all_agents(&self) -> DbResult<()> {
        let all: Vec<i64> = self.sessions.0.lock().unwrap().keys().copied().collect();
        for id in all {
            self.end_agent(id, Err("系统退出，会话中止".into()), String::new())?;
        }
        Ok(())
    }
}
