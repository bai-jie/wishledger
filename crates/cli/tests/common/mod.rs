//! 在临时目录里准备 home、数据目录、工作目录，并开好一个 agent 会话。
#![allow(dead_code)]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Value, json};
use wishledger_core::{
    Command, Response, System, SystemOptions,
    agent::AgentSpec,
    approver::{Outcome, RuleSpec},
    command::ExecutionResult,
    timeline::RunDetail,
    types::Reply,
};

pub struct Env {
    pub root: tempfile::TempDir,
    pub system: Arc<System>,
    pub run: i64,
}

impl Env {
    pub fn new() -> Self {
        Self::with(|_| {}, true)
    }
    pub fn with(f: impl FnOnce(&mut SystemOptions), allow_commands: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        for d in ["home/.ssh", "home/.cargo/registry", "home/proj/sub"] {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        fs::write(base.join("home/.ssh/id_test"), "SECRET").unwrap();
        fs::write(base.join("home/.cargo/credentials.toml"), "SECRET").unwrap();
        fs::write(base.join("home/other.txt"), "SECRET").unwrap();
        let mut o = SystemOptions::new(base.join("home/data"), base.join("home"));
        o.helper = Some(env!("CARGO_BIN_EXE_wishledger").into());
        o.limits.command.free_disk = 0; // 临时目录可能是不大的内存盘
        f(&mut o);
        let system = Arc::new(System::open(o).unwrap());
        let agent = AgentSpec {
            workdir: "~/proj".into(),
            task: "测试任务".into(),
            conversation: "c1".into(),
            allow_commands,
            owner_pid: None,
        };
        let Response::AgentStarted(a) = system.execute(Command::StartAgent { agent }).unwrap()
        else {
            panic!()
        };
        Self {
            root,
            system,
            run: a.run_id,
        }
    }
    pub fn home(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap().join("home")
    }
    pub fn proj(&self, p: &str) -> PathBuf {
        self.home().join("proj").join(p)
    }
    pub fn read(&self, p: &str) -> Option<String> {
        fs::read_to_string(self.proj(p)).ok()
    }
    pub fn request(&self, capability: &str, args: Value) -> Reply {
        request(&self.system, self.run, capability, args)
    }
    pub fn cmd(&self, command: &str) -> Value {
        ok(self.request("cmd.run", json!({"command": command})))
    }
    /// 执行命令并返回标准输出。
    pub fn out(&self, command: &str) -> String {
        let r = self.cmd(command);
        r["stdout"].as_str().unwrap().to_string()
    }
    pub fn denied(&self, capability: &str, args: Value) -> String {
        match self.request(capability, args) {
            Reply::Error(e) => e.message,
            r => panic!("应当失败：{r:?}"),
        }
    }
    pub fn end(&self) {
        let c = Command::EndAgent {
            run: self.run,
            error: None,
            says: Some("好了".into()),
            log: String::new(),
        };
        self.system.execute(c).unwrap();
    }
    pub fn detail(&self) -> RunDetail {
        match self.system.execute(Command::Run { run: self.run }).unwrap() {
            Response::Run(d) => *d,
            r => panic!("{r:?}"),
        }
    }
    pub fn undo(&self) -> ExecutionResult {
        match self
            .system
            .execute(Command::UndoRun { run: self.run })
            .unwrap()
        {
            Response::Executed(r) => r,
            r => panic!("{r:?}"),
        }
    }
}

pub fn request(s: &System, run: i64, capability: &str, args: Value) -> Reply {
    let c = Command::AgentRequest {
        run,
        capability: capability.into(),
        args,
        reason: None,
    };
    match s.execute(c).unwrap() {
        Response::Reply(r) => r,
        r => panic!("{r:?}"),
    }
}

pub fn ok(r: Reply) -> Value {
    match r {
        Reply::Ok(v) => v,
        Reply::Error(e) => panic!("{}", e.message),
    }
}

pub fn paths(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let p = Path::new(c["path"].as_str().unwrap());
            let p: PathBuf = p
                .components()
                .skip_while(|c| c.as_os_str() != "proj")
                .collect();
            p.strip_prefix("proj").unwrap().display().to_string()
        })
        .collect()
}

pub fn running(mark: &str) -> bool {
    fs::read_dir("/proc").unwrap().flatten().any(|p| {
        fs::read(p.path().join("cmdline")).is_ok_and(|c| {
            String::from_utf8_lossy(&c).split('\0').collect::<Vec<_>>() == ["sleep", mark, ""]
        })
    })
}

pub fn rule(outcome: Outcome, capability: &str, folder: &str) -> RuleSpec {
    RuleSpec {
        outcome,
        app: None,
        capability: Some(capability.into()),
        folders: vec![folder.into()],
        domains: vec![],
        commands: vec![],
        note: String::new(),
    }
}
