//! `wishledger agent`：把 claude 关进沙箱，内置工具全关，只给经过 broker 的 MCP 工具。
//! `wishledger mcp`：给其他 agent 用的 MCP server。

use std::{
    io::{IsTerminal, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use wishledger_core::{
    Command, Response, SystemOptions,
    agent::{self, AgentSpec, AgentStarted, new_conversation},
    builtin::cmd::remove_tree,
    llm::{Place, find_program},
    mcp,
    os_sandbox::{self, Bind, End, Forward, Limits, Spec},
    server,
    types::Reply,
};

use crate::{Client, UNEXPECTED, prompt, proxy::Proxy, show, terminal};

/// 隐藏子命令：沙箱里的 MCP 客户端启动它，把标准输入输出接到外面的 socket。
pub const BRIDGE: &str = "__mcp-bridge";

#[derive(clap::Args)]
pub struct AgentArgs {
    /// 工作目录：agent 只能读写这里
    workdir: PathBuf,
    /// 执行命令不逐条询问（仍在沙箱里：只能改工作目录、不能联网）
    #[arg(long)]
    allow_commands: bool,
    /// 用哪个模型，原样交给 claude
    #[arg(long)]
    model: Option<String>,
    /// 这次最多花多少美元，原样交给 claude
    #[arg(long)]
    max_budget_usd: Option<f64>,
    /// 交给它的任务
    #[arg(required = true)]
    task: Vec<String>,
}

#[derive(clap::Args)]
pub struct McpArgs {
    /// 工作目录
    workdir: PathBuf,
    /// 执行命令不逐条询问
    #[arg(long)]
    allow_commands: bool,
    /// 记进账本的任务说明
    #[arg(long, default_value = "（由 MCP 客户端决定）")]
    task: String,
    /// 记进账本的对话编号，方便以后对上
    #[arg(long)]
    conversation: Option<String>,
}

/// 一次 agent 会话。丢弃时一定结束它。
struct Session {
    client: Client,
    started: AgentStarted,
    ended: AtomicBool,
    _listening: Option<server::Listening>,
}

impl Session {
    fn start(client: Client, spec: AgentSpec) -> Result<Self, String> {
        // 没有常驻进程时，会话期间由自己接受其他命令，如在另一个终端里批准
        let listening = match &client {
            Client::Local(s) => server::listen(s.clone(), Default::default())
                .inspect_err(|e| eprintln!("会话期间不能同时用其他命令：{e}"))
                .ok(),
            Client::Remote(_) => None,
        };
        match client.run(Command::StartAgent { agent: spec })? {
            Response::AgentStarted(started) => Ok(Self {
                client,
                started,
                ended: AtomicBool::new(false),
                _listening: listening,
            }),
            _ => Err(UNEXPECTED.into()),
        }
    }

    fn call(&self, capability: &str, args: Value, reason: Option<String>) -> Result<Reply, String> {
        let c = Command::AgentRequest {
            run: self.started.run_id,
            capability: capability.into(),
            args,
            reason,
        };
        match self.client.run(c)? {
            Response::Reply(r) => Ok(r),
            _ => Err(UNEXPECTED.into()),
        }
    }

    fn end(&self, error: Option<String>, says: Option<String>, log: String) -> Result<(), String> {
        self.ended.store(true, Ordering::Relaxed);
        let c = Command::EndAgent {
            run: self.started.run_id,
            error,
            says,
            log,
        };
        self.client.run(c).map(|_| ())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.ended.load(Ordering::Relaxed) {
            let _ = self.end(Some("中途出错".into()), None, String::new());
        }
        if let Client::Local(s) = &self.client {
            s.close(); // 别的命令正做到一半的，等它做完
        }
    }
}

fn absolute(p: &Path) -> Result<String, String> {
    std::path::absolute(p)
        .map_err(|e| e.to_string())?
        .to_str()
        .map(str::to_string)
        .ok_or("工作目录的路径不是有效的 UTF-8".into())
}

/// 自己不能在工作目录里；常驻进程那一份由它自己检查。
fn check_own_program(o: &SystemOptions, workdir: &str) -> Result<(), String> {
    let Ok(workdir) = Path::new(workdir).canonicalize() else {
        return Ok(()); // 后面会报错
    };
    let me = o.helper.as_ref().map(|h| h.path().to_path_buf());
    // 用户敲的那个路径可能是工作目录里的符号链接
    let called = std::env::args().next().and_then(|a| {
        if a.contains('/') {
            return std::path::absolute(a).ok();
        }
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|d| d.join(&a))
            .find(|p| p.is_file())
    });
    me.iter()
        .chain(&called)
        .try_for_each(|p| agent::check_own_program(&workdir, p))?;
    // 常驻进程看到的配置可能不是同一处
    agent::check_autostart(&workdir, o.config_dir.as_deref())
}

pub fn mcp(mut o: SystemOptions, a: McpArgs) -> Result<(), String> {
    let workdir = absolute(&a.workdir)?;
    check_own_program(&o, &workdir)?;
    // 标准输入输出归 MCP 用，不能在这里询问用户
    o.can_answer = false;
    let s = Session::start(
        Client::connect(o)?,
        AgentSpec {
            workdir,
            task: a.task,
            conversation: a.conversation.map_or_else(new_conversation, Ok)?,
            allow_commands: a.allow_commands,
            owner_pid: Some(std::process::id()),
        },
    )?;
    let call = |c: &str, args, reason| s.call(c, args, reason);
    mcp::serve(std::io::stdin().lock(), std::io::stdout(), &call);
    s.end(None, None, String::new())
}

/// 把标准输入输出和 socket 接起来。
pub fn bridge(socket: Option<String>) -> ExitCode {
    let Some(s) = socket.and_then(|p| UnixStream::connect(p).ok()) else {
        return ExitCode::FAILURE;
    };
    let Ok(mut up) = s.try_clone() else {
        return ExitCode::FAILURE;
    };
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut up);
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    let mut s = s;
    let mut buf = [0; 16 * 1024];
    let mut out = std::io::stdout().lock();
    while let Ok(n) = s.read(&mut buf)
        && n > 0
    {
        if out.write_all(&buf[..n]).and_then(|_| out.flush()).is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// 放 socket 的临时目录，只有自己能进。
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, String> {
        let name = format!("wishledger-{}", new_conversation()?);
        let p = std::env::temp_dir().join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&p)
            .map_err(|e| format!("建不了临时目录：{e}"))?;
        Ok(Self(p))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

/// 找到 claude 的实际位置和（设备，inode）。`untrusted`（agent 这次和以前的工作目录）里的不用：
/// agent 能换掉它。
fn find_claude(untrusted: &[PathBuf]) -> Result<(PathBuf, (u64, u64)), String> {
    let place = Place {
        dir: Path::new("/"),
        untrusted,
    };
    let (found, _) = find_program("claude", &[], &place)
        .map_err(|e| format!("{e}（agent 要用已安装的 Claude Code）"))?;
    let real = found.canonicalize().map_err(|e| e.to_string())?;
    let meta = real.metadata().map_err(|e| e.to_string())?;
    let mut start = [0; 64];
    let n = std::fs::File::open(&real)
        .and_then(|mut f| f.read(&mut start))
        .unwrap_or(0);
    let line = start[..n].split(|b| *b == b'\n').next().unwrap_or(b"");
    if line.starts_with(b"#!") && line.windows(4).any(|w| w == b"node") {
        return Err("只支持原生安装的 claude（claude install），不支持 npm 装的版本".into());
    }
    Ok((real, (meta.dev(), meta.ino())))
}

/// claude 登录用的环境变量。只给访问令牌，不给刷新令牌：沙箱里刷新会让你自己的登录失效。
fn credentials() -> Result<Vec<(String, String)>, String> {
    let get = |k: &str| {
        std::env::var(k)
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| (k.to_string(), v))
    };
    let keys = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ];
    let mut out: Vec<_> = keys.iter().filter_map(|k| get(k)).collect();
    if out.is_empty() {
        let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| Some(std::env::home_dir()?.join(".claude")));
        let v: Value = dir
            .and_then(|d| std::fs::read_to_string(d.join(".credentials.json")).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let o = &v["claudeAiOauth"];
        let token = o["accessToken"]
            .as_str()
            .ok_or("claude 还没有登录：先单独运行 claude 登录，或设置 ANTHROPIC_API_KEY")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        if o["expiresAt"].as_i64().is_some_and(|t| t < now + 300_000) {
            return Err("claude 的登录快过期了：先单独运行一次 claude，让它更新登录".into());
        }
        out.push(("CLAUDE_CODE_OAUTH_TOKEN".into(), token.into()));
    }
    out.extend(
        ["ANTHROPIC_BASE_URL", "ANTHROPIC_MODEL"]
            .iter()
            .filter_map(|k| get(k)),
    );
    Ok(out)
}

/// `https://主机[:端口]/…` → `主机:端口`。
fn host_port(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?']).next()?.rsplit('@').next()?;
    let port = if scheme == "https" { 443 } else { 80 };
    Some(
        if host
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        {
            host.to_ascii_lowercase()
        } else {
            format!("{}:{port}", host.to_ascii_lowercase())
        },
    )
}

const PORT: u16 = 18080;
const INSIDE: &str = "/opt/wishledger";

const SYSTEM: &str = "你在 wishledger 里工作：只能通过 wishledger 提供的工具读写工作目录、执行命令，每一步都会记账。\
命令在沙箱里执行：不能联网，看不到工作目录以外的个人文件，改动在命令结束后写回。\
执行命令可能要等用户批准，被拒绝时换个办法或说明情况，不要反复重试。尽量在 reason 里用一句话说明为什么。";

/// 从 claude 的输出里收集到的。
#[derive(Default)]
struct Output {
    log: String,
    says: Option<String>,
    error: Option<String>,
}

fn show_line(line: &str, out: &Mutex<Output>, abort: &AtomicBool) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let mut o = out.lock().unwrap();
    match v["type"].as_str() {
        // 内置工具应当全关了；万一没有，马上停下
        Some("system") if v["subtype"] == "init" => {
            let extra: Vec<&str> = v["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|t| !t.starts_with("mcp__wishledger__"))
                .collect();
            if !extra.is_empty() {
                let e = format!("claude 还开着别的工具：{}", extra.join("、"));
                o.error = Some(e);
                abort.store(true, Ordering::Relaxed);
            }
        }
        Some("assistant") => {
            for c in v["message"]["content"].as_array().into_iter().flatten() {
                match c["type"].as_str() {
                    Some("text") => {
                        let t = c["text"].as_str().unwrap_or_default();
                        terminal::say(&format!("agent 说：{}", show::block(t)));
                        if o.log.len() < 256 << 10 {
                            o.log.push_str(t);
                            o.log.push('\n');
                        }
                    }
                    Some("tool_use") => {
                        let name = c["name"].as_str().unwrap_or_default();
                        let name = name.trim_start_matches("mcp__wishledger__");
                        let what = ["command", "path", "dir"]
                            .iter()
                            .find_map(|k| c["input"][k].as_str())
                            .unwrap_or_default();
                        let line = show::esc(&format!("{name} {what}"));
                        terminal::say(&format!("  agent 要用工具 → {line}"));
                    }
                    _ => {}
                }
            }
        }
        Some("result") => {
            let text = v["result"].as_str().map(str::to_string);
            if v["is_error"] == true || v["subtype"] != "success" {
                let why = text.or(v["subtype"].as_str().map(str::to_string));
                o.error.get_or_insert(why.unwrap_or_default());
            } else {
                o.says = text;
            }
        }
        _ => {}
    }
}

pub fn run(o: SystemOptions, a: AgentArgs) -> Result<(), String> {
    if !os_sandbox::SUPPORTED {
        return Err("这个系统上还不支持 agent：没有可用的沙箱".into());
    }
    let workdir = absolute(&a.workdir)?;
    check_own_program(&o, &workdir)?;
    let credentials = credentials()?;
    let helper = o.helper.clone().ok_or("找不到自己的可执行文件")?;
    let conversation = new_conversation()?;
    let task = a.task.join(" ");
    let home = o.home.clone();
    static STOP: AtomicBool = AtomicBool::new(false);
    ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed)).map_err(|e| e.to_string())?;
    let interactive = std::io::stdin().is_terminal();
    let client = Client::connect(o)?;
    let mut untrusted = client.agent_workdirs()?;
    untrusted.extend(Path::new(&workdir).canonicalize());
    let (claude, claude_id) = find_claude(&untrusted)?;
    let session = Session::start(
        client,
        AgentSpec {
            workdir,
            task: task.clone(),
            conversation: conversation.clone(),
            allow_commands: a.allow_commands,
            owner_pid: Some(std::process::id()),
        },
    )?;
    println!(
        "agent 会话 {}，工作目录 {}。这个目录的内容可能会发给 claude 所用的云端模型",
        session.started.run_id,
        show::esc(&session.started.workdir)
    );
    if !interactive && !a.allow_commands && matches!(session.client, Client::Local(_)) {
        println!("不在终端里，也没有常驻进程：需要询问你的命令都会被拒绝");
    }

    let temp = TempDir::new()?;
    let listen =
        |name: &str| server::bind(&temp.0.join(name)).map_err(|e| format!("建不了 socket：{e}"));
    let (tools, net) = (listen("mcp")?, listen("net")?);
    let proxy = Proxy {
        allowed: vec![
            credentials
                .iter()
                .find(|(k, _)| k == "ANTHROPIC_BASE_URL")
                .map_or(Some("api.anthropic.com:443".into()), |(_, u)| host_port(u))
                .ok_or("看不懂 ANTHROPIC_BASE_URL")?,
        ],
        upstream: ["HTTPS_PROXY", "https_proxy"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .map(|u| host_port(&u).ok_or("看不懂 HTTPS_PROXY"))
            .transpose()?,
    };
    std::thread::spawn(move || proxy.serve(net));

    let mcp_config = json!({"mcpServers": {"wishledger": {
        "type": "stdio",
        "command": format!("{INSIDE}/wishledger"),
        "args": [BRIDGE, format!("{INSIDE}/run/mcp")],
    }}});
    let mut argv: Vec<String> = [
        &format!("{INSIDE}/claude"),
        "-p",
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        &mcp_config.to_string(),
        "--setting-sources",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--permission-mode",
        "dontAsk",
        "--allowed-tools",
        "mcp__wishledger",
        "--output-format",
        "stream-json",
        "--verbose",
        "--session-id",
        &conversation,
        "--append-system-prompt",
        SYSTEM,
    ]
    .map(String::from)
    .into();
    if let Some(m) = a.model {
        argv.extend(["--model".into(), m]);
    }
    if let Some(m) = a.max_budget_usd {
        argv.extend(["--max-budget-usd".into(), m.to_string()]);
    }
    let limits = Limits {
        time: Duration::from_secs(24 * 3600),
        memory: 2 << 30,
        processes: 256,
        file_size: 256 << 20,
        output: 64 << 10,
        free_disk: 0,
    };
    let mut spec = Spec::new(argv, &home, limits);
    // `id`：启动之后被换掉就不用它
    let inside = |from: PathBuf, name: &str, id| Bind {
        from,
        to: Path::new(INSIDE).join(name),
        optional: false,
        id,
    };
    spec.binds.extend([
        inside(claude, "claude", Some(claude_id)),
        inside(helper.path().into(), "wishledger", helper.dev_ino()),
        inside(temp.0.clone(), "run", None),
    ]);
    if let Some(ca) = std::env::var_os("NODE_EXTRA_CA_CERTS").filter(|v| !v.is_empty()) {
        spec.binds.push(inside(ca.into(), "ca.pem", None));
        spec.env
            .insert("NODE_EXTRA_CA_CERTS".into(), format!("{INSIDE}/ca.pem"));
    }
    let local = format!("http://127.0.0.1:{PORT}");
    for (k, v) in [
        ("HTTPS_PROXY", local.as_str()),
        ("HTTP_PROXY", &local),
        ("DISABLE_AUTOUPDATER", "1"),
        ("DISABLE_TELEMETRY", "1"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        // 等审批可能很久，由我们自己的时限控制
        ("MCP_TOOL_TIMEOUT", "7200000"),
    ] {
        spec.env.insert(k.into(), v.into());
    }
    spec.env.extend(credentials);
    spec.stdin = task;
    spec.forward = Some(Forward {
        port: PORT,
        socket: Path::new(INSIDE).join("run/net"),
    });

    let out = Arc::new(Mutex::new(Output::default()));
    let abort = Arc::new(AtomicBool::new(false));
    let error = std::thread::scope(|s| {
        let session = &session;
        let accept = &tools;
        s.spawn(move || {
            // claude 只会连一次；结束时由下面的空连接叫醒
            while let Ok((c, _)) = accept.accept() {
                if let Ok(w) = c.try_clone() {
                    let mut first = std::io::BufReader::new(c);
                    match std::io::BufRead::fill_buf(&mut first) {
                        Ok(b) if !b.is_empty() => {}
                        _ => return,
                    }
                    let call = |c: &str, args, reason| session.call(c, args, reason);
                    mcp::serve(first, w, &call);
                }
            }
        });
        let (o2, a2) = (out.clone(), abort.clone());
        let on_line = Box::new(move |l: &str| show_line(l, &o2, &a2));
        let cancelled = || {
            if STOP.load(Ordering::Relaxed) {
                Some("用户中止".to_string())
            } else {
                abort
                    .load(Ordering::Relaxed)
                    .then(|| "工具不符合预期".into())
            }
        };
        let r = prompt::while_running(&session.client, Some(session.started.run_id), || {
            os_sandbox::run(&helper, &spec, &cancelled, Some(on_line))
        });
        let mut o = std::mem::take(&mut *out.lock().unwrap());
        match r {
            Err(e) => o.error = Some(e),
            Ok(f) => match f.end {
                End::Exit(0) if o.says.is_none() => {
                    o.error.get_or_insert("claude 没有给出结果".into());
                }
                End::Exit(0) => {}
                End::Exit(n) => {
                    let line = f.stderr.lines().next().unwrap_or_default().to_string();
                    o.error.get_or_insert(format!("claude 退出码 {n} {line}"));
                }
                End::Signal(n) => o.error = Some(format!("claude 被信号 {n} 结束")),
                End::Stopped(r) => {
                    o.error = Some(o.error.map_or(r.clone(), |e| format!("{r}：{e}")))
                }
            },
        }
        // 先结束会话再收线程：还在等的请求会立刻作废
        let ended = session.end(o.error.clone(), o.says, o.log);
        let _ = server::connect(&temp.0.join("mcp"));
        ended.map(|_| o.error)
    })?;
    let run = session.started.run_id;
    println!("\n看它做了什么：wishledger run {run}；全部撤销：wishledger undo {run}");
    match error {
        Some(e) => Err(format!("agent 没有正常结束：{e}")),
        None => Ok(()),
    }
}
