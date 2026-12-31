//! 命令行界面：把参数变成 `Command`，再把 `Response` 显示出来。

mod agent;
mod android;
mod autostart;
mod contents;
mod contracts;
mod data;
mod desktop;
mod devices;
mod explain;
mod fix;
mod link_try;
mod looks;
mod mail;
mod models;
// 弹哪些通知，和桌面版同一份
#[allow(dead_code)]
#[path = "../../desktop/src/notices.rs"]
mod notices;
mod permissions;
mod places;
mod ports;
mod prompt;
mod providers;
mod proxy;
mod show;
mod terminal;
mod uninstall;
mod wish;

use std::{
    io::{IsTerminal, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{ExitCode, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use clap::{Parser, Subcommand};
use wishledger_core::{
    Command, CommandError, Notification, OpenError, Response, System, SystemOptions,
    approver::{ASK_LLM, ASK_USER, Outcome, RuleSpec},
    builtin::trash,
    command::{AppInfo, CommandErrorCode, NextStep, Plan},
    core_dump,
    helper::Helper,
    keyring, link,
    llm::{Place, find_program},
    manifest::Package,
    migrate::told::Stage,
    open_files, os_sandbox,
    review::PermissionReview,
    sandbox,
    secrets::{SecretPlace, SecretValue},
    server,
    web::Opening,
};

#[derive(Parser)]
#[command(
    name = "wishledger",
    version = wishledger_core::version::version(),
    about = "用一句话做出自己的小应用，看清它能做什么、做过什么、哪些能撤销。\n第一次用：运行 wishledger ui，在浏览器里跟着做",
    arg_required_else_help = true
)]
struct Args {
    /// 数据目录（账本、应用、设置）
    #[arg(long, env = "WISHLEDGER_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
    /// `~` 指哪里，默认是个人文件夹；试用时可以指到临时目录
    #[arg(long, env = "WISHLEDGER_HOME", global = true)]
    home: Option<PathBuf>,
    /// 输出 JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Sub,
}

#[derive(Subcommand)]
enum RelayAction {
    /// 打开，或换地址、端口。这个端口的 TCP 和 UDP 都要放行：VPS 在服务商的网页上，家里的在路由器上转发到这台
    On {
        /// 从外面看这台机器在哪里：公网 IP 或域名
        #[arg(long)]
        address: String,
        #[arg(long, default_value_t = wishledger_core::link::relay::PORT)]
        port: u16,
    },
    /// 关掉。已经直连着的不受影响
    Off,
    /// 开着没有、连着几台、今天转了多少
    Status,
}

#[derive(Subcommand)]
enum Sub {
    /// 在浏览器里打开界面。没有常驻进程时自己就是常驻进程，窗口要一直开着
    Ui {
        /// 只显示网址，不打开浏览器。网址只能用一次，两分钟内有效；拿到它就能批准一切
        #[arg(long)]
        no_open: bool,
    },
    /// 检查一个应用目录（清单、语法、例子），不安装；给的是应用文件时，只列出里面有什么
    Check { dir: PathBuf },
    /// 安装或升级一个应用目录；在终端里会接着引导完成确认
    Install {
        /// 应用目录，或应用文件：export-app 的备份、别人用 share 分享的
        dir: PathBuf,
    },
    /// 附带的应用有新版时（在 apps 里写着），装成待启用的版本；在终端里会接着引导完成确认
    Update { app: String },
    /// 接着做待启用版本的下一步：确认权限、预演、确认计划；只有界面的应用一步启用
    Next { app: String },
    /// 列出应用
    Apps {
        /// 改为列出卸载过的
        #[arg(long)]
        uninstalled: bool,
    },
    /// 查看权限；--confirm 确认；--set 收紧其中一条
    Permissions {
        app: String,
        #[arg(long)]
        confirm: bool,
        /// 改一条，马上生效：ask 每次问我，deny 不允许，allow 放回允许。哪一条见列出来的
        #[arg(long, num_args = 2, value_names = ["哪一条", "ask|deny|allow"], conflicts_with = "confirm")]
        set: Vec<String>,
        /// 放回允许时不再询问
        #[arg(long, requires = "set")]
        yes: bool,
        #[command(flatten)]
        auto: permissions::AutoArgs,
        /// 用到时才要的一组，马上生效：ask 收回，用到时再问；deny 不给，也不再问。给它要在它的界面里用到时给
        #[arg(long, num_args = 2, value_names = ["哪一组", "ask|deny"], conflicts_with_all = ["confirm", "set"])]
        optional: Vec<String>,
        /// 有待启用的版本时，看正在用的
        #[arg(long, conflicts_with_all = ["confirm", "set", "optional"])]
        active: bool,
    },
    /// 约定：看一种能力会交出去什么、拿回来什么、哪些不记账；给自己写的应用放一份
    Contracts {
        #[command(subcommand)]
        action: permissions::ContractAction,
    },
    /// 预演，得到计划
    Preview { app: String },
    /// 执行看过的计划（首次启用、升级时随后启用）
    Confirm { plan: i64 },
    /// 同意权限并启用一个只有界面的应用，或和它要用的附带应用一起启用。标识在 permissions 里，保证启用的就是看过的
    Agree { app: String, seen: String },
    /// 放弃待启用的版本和设置；从没启用过的应用就此卸载，不能恢复
    Discard(uninstall::DiscardArgs),
    /// 查看或修改设置：settings <应用> 名字=值 …
    Settings { app: String, values: Vec<String> },
    /// 启用（也用来恢复被暂停的应用）
    Enable { app: String },
    /// 别的应用实现的能力由谁来做：看，或选用另一个
    Providers {
        #[command(subcommand)]
        action: Option<providers::ProviderAction>,
    },
    /// 停用
    Disable { app: String },
    /// 卸载应用：先说明会怎样，再确认。做过的事仍在时间线里
    Uninstall(uninstall::UninstallArgs),
    /// 清除应用保存的数据，应用还在
    ClearData(uninstall::ClearArgs),
    /// 应用保存了哪些数据：列出、看内容、删掉几条
    Data {
        #[command(subcommand)]
        action: data::DataAction,
    },
    /// 把应用的代码、设置和它保存的数据备份成一个文件，以后用 install 装回来
    ExportApp(data::ExportArgs),
    /// 把应用做成一个可以发给别人的文件：不带保存的数据和设置
    Share(data::ShareArgs),
    /// 手动触发一次
    Trigger { app: String },
    /// 看应用的界面里有什么（JSON）。要操作就用网页界面
    View {
        app: String,
        /// 看待启用的版本；不是只有界面的应用，要先确认过权限
        #[arg(long)]
        preview: bool,
    },
    /// 撤销一次运行，或用 --request 只撤销一个操作
    Undo {
        #[arg(required_unless_present = "request")]
        run: Option<i64>,
        #[arg(long, conflicts_with = "run")]
        request: Option<i64>,
    },
    /// 时间线
    Timeline {
        #[arg(long)]
        app: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// 只看 id 小于它的运行
        #[arg(long)]
        before: Option<i64>,
        /// 严格按时间排，不把需要留意的排在前面
        #[arg(long)]
        by_time: bool,
    },
    /// 展开一次运行
    Run { run: i64 },
    /// 需要留意的事：暂停、连续失败、结果未知
    Problems,
    /// 查看、添加、删除规则
    Rules {
        #[command(subcommand)]
        action: Option<RuleAction>,
    },
    /// 帮忙连接：这台一直开着、从外面连得到（比如 VPS，或家里有公网地址的电脑），让我的其他设备经它找到对方
    Relay {
        #[command(subcommand)]
        action: RelayAction,
    },
    /// 我的设备：和另一台配对，看有哪些、各能做什么，移除
    Devices {
        #[command(subcommand)]
        action: Option<devices::DevicesAction>,
    },
    /// 端口转发：别的设备能连到这一台的哪里，打开别的设备给的
    Ports {
        #[command(subcommand)]
        action: Option<ports::PortsAction>,
    },
    /// 密钥库：查看、添加、修改、删除密钥。应用的设置里写它的名字，看不到值
    Secrets {
        #[command(subcommand)]
        action: Option<SecretAction>,
    },
    /// 应用能读的邮箱：查看、添加、删除。应用只能读，不能发、不能删
    Mail {
        #[command(subcommand)]
        action: Option<mail::MailAction>,
    },
    /// 模型：查看、添加、选择模型服务和模型配置
    Models {
        #[command(subcommand)]
        action: Option<models::ModelAction>,
    },
    /// 版本列表
    Versions { app: String },
    /// 两个版本的清单和代码差在哪里
    Changes { app: String, from: u32, to: u32 },
    /// 换回旧版本
    Rollback { app: String, version: u32 },
    /// 导出账本（每行一条 JSON 记录）
    Export {
        /// 把分开存的大块内容放回记录里
        #[arg(long)]
        contents: bool,
    },
    /// 内容：保留多久、现在占多少、要不要记发给模型的、删除内容但留下记录
    Contents {
        #[command(subcommand)]
        action: Option<contents::ContentsAction>,
    },
    /// 现在哪些情况不问你就会做，什么时候同意的、最近用过没有
    Auto {
        /// 把这条“先问模型”的规则改成先问你
        #[arg(long, value_name = "规则编号", conflicts_with = "end_run")]
        ask: Option<i64>,
        /// 收回一次“这次运行里都允许”
        #[arg(long, value_name = "请求编号")]
        end_run: Option<i64>,
    },
    /// 数据存在哪、占多大，卸载程序后会留下什么
    Place,
    /// 删除多少天之前的历史，连记录一起（不能恢复）
    DeleteHistory {
        #[arg(long)]
        days: u32,
    },
    /// 输出写应用用的 TypeScript 声明；加 --json 还有 JSON Schema
    Types,
    /// 正在等你批准的请求；在终端里会逐个询问
    Approvals,
    /// 批准一个请求。标识在 approvals 里，保证批准的就是看过的
    Approve {
        id: i64,
        digest: String,
        /// 这次运行里，这一条都允许，不再逐个问；只有应用的请求能选
        #[arg(long)]
        whole_run: bool,
    },
    /// 没等到你答复的请求：可以批准，并让应用重新运行一次
    Unanswered,
    /// 重新运行一次没等到答复的那次运行。请求的编号和标识在 unanswered 里
    Rerun {
        request: i64,
        digest: String,
        /// 批准这个请求：遇到完全相同的不再问，只算一次。不加就到时再问
        #[arg(long)]
        approve: bool,
    },
    /// 不允许一个没等到答复的请求，不重新运行
    Dismiss { request: i64 },
    /// 拒绝一个请求
    Reject {
        id: i64,
        digest: String,
        /// 写给对方看的话
        #[arg(default_value = "")]
        note: String,
    },
    /// 许愿：用一句话描述需求，由模型写出应用；做好后仍要你确认权限和计划才会启用
    Wish(wish::WishArgs),
    /// 让模型修一次失败或结果不对的运行：先说为什么失败、会发什么，同意才开始；做好后仍要确认才启用
    Fix(fix::FixArgs),
    /// 最近的许愿；写编号则展开一次
    Wishes { wish: Option<i64> },
    /// 让模型用大白话解释一个应用的代码，或回答关于它的问题
    Explain(explain::ExplainArgs),
    /// 外观：wishledger 自己的界面长什么样。看、换、恢复
    Look {
        #[command(subcommand)]
        action: Option<looks::LookAction>,
    },
    /// 查看一个应用的清单、源码和例子
    Source { app: String, version: Option<u32> },
    /// 内嵌的第三方程序的许可证
    Licenses,
    /// 让 claude 在一个工作目录里干活：只能用经过审批和记账的工具
    Agent(agent::AgentArgs),
    /// 在标准输入输出上提供 MCP server，给别的 agent 用；权限只有这个工作目录
    Mcp(agent::McpArgs),
    /// 常驻：按时运行应用，并为其他命令服务
    Serve {
        /// 不打印应用的通知：标准错误会进系统日志时用
        #[arg(long, hide = true)]
        no_notifications: bool,
    },
    /// 登录后自动启动常驻进程（systemd 用户服务）；不写 on 或 off 就看现在开着没有。桌面版在托盘菜单里设
    Autostart {
        switch: Option<autostart::Switch>,
        /// 只核对这个程序能不能设成登录后自动启动，桌面版用
        #[arg(long, hide = true, conflicts_with = "switch")]
        check: Option<PathBuf>,
    },
    /// 桌面版运行它，不是给人用的
    #[command(name = "__desktop", hide = true)]
    Desktop,
    /// 安卓版运行它，不是给人用的
    #[command(name = "__android", hide = true)]
    Android,
    /// 试设备互联；写法见 link_try.rs
    #[command(name = "__try-link", hide = true)]
    TryLink {
        #[command(subcommand)]
        end: link_try::End,
    },
}

#[derive(Subcommand)]
enum SecretAction {
    /// 添加一条。值在提示后输入（不显示），或从标准输入读；不要写在命令里
    Add {
        /// 只能发给哪个网站，如 api.example.com
        site: String,
        /// 名称，默认用网站
        #[arg(long, default_value = "")]
        title: String,
        /// 整个网址都是密钥，如 Discord、Slack 的 webhook：粘贴完整的网址
        #[arg(long)]
        address: bool,
    },
    /// 换成新的值；用它的应用不用重新确认。换的是网址时，以前选过的“允许”会失效
    Replace {
        id: String,
    },
    Remove {
        id: String,
    },
    /// 看密钥的值存在哪里：系统的钥匙串，还是明文的文件
    Where,
    /// 再向系统的钥匙串要一次（取消过解锁之后用）
    Unlock,
    /// 换一种存法，已有的也换过去。没有桌面的机器上用 file
    Move {
        to: MoveTo,
        /// 还没解锁的先加密着留下，不去问钥匙串；以后可以再换一次，或重新填
        #[arg(long)]
        leave_locked: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum MoveTo {
    /// 加密，主密钥放进系统的钥匙串
    Keyring,
    /// 明文，存在数据目录里，只有你的账号能读
    File,
}

#[derive(Subcommand)]
enum RuleAction {
    /// 添加规则。没写的条件表示不限；允许规则不能扩大清单的权限
    Add {
        #[arg(value_parser = ["allow", "deny", "ask-user", "ask-model"])]
        outcome: String,
        #[arg(long)]
        app: Option<String>,
        /// 能力，如 fs.move 或 fs.*
        #[arg(long)]
        capability: Option<String>,
        #[arg(long)]
        folder: Vec<String>,
        #[arg(long)]
        domain: Vec<String>,
        /// 只对 cmd.run：命令和它完全相同
        #[arg(long)]
        command: Vec<String>,
        /// 说明；询问模型时也是判断标准
        #[arg(long, default_value = "")]
        note: String,
    },
    Remove {
        id: i64,
    },
}

fn print_notification(n: &Notification) -> bool {
    let line = format!(
        "[通知] {}：{}：{}",
        show::esc(&n.app),
        show::esc(&n.title),
        show::esc(&n.body)
    );
    writeln!(std::io::stderr(), "{line}").is_ok()
}

fn options(args: &Args) -> Result<SystemOptions, String> {
    let (data, home) = places::places(args.data_dir.as_deref(), args.home.as_deref())?;
    // 只有平常用的那个数据目录才自动用钥匙串：试用和测试的不往里面放东西
    let (usual, own) =
        places::places(None, None).map_or((false, false), |(d, h)| (d == data, h == home));
    let mut o = SystemOptions::new(data, home);
    // 另外指定了 `~` 的，回收站也在那里面
    if own {
        o.trash = trash::system(&o.home);
    }
    o.keyring = keyring::system();
    o.usual = usual;
    o.keyring_first = usual;
    o.notifier = Arc::new(print_notification);
    o.upgrading = Arc::new(|u| {
        if u.stage == Stage::Backup {
            let again = if u.again {
                "上次没有做完，这次从头再来。"
            } else {
                ""
            };
            eprintln!(
                "正在把数据升级到新的格式。{again}可能要一会儿，请不要中断（中断了也不会坏，下次从头再来）…"
            );
        }
    });
    o.can_answer = std::io::stdin().is_terminal();
    o.machine = wishledger_core::linking::machine();
    o.helper = Some(Helper::current().map_err(|e| format!("打不开自己的可执行文件：{e}"))?);
    Ok(o)
}

/// 执行命令：自己打开数据目录，或交给正在运行的常驻进程。
#[derive(Clone)]
enum Client {
    Local(Arc<System>),
    Remote(Box<SystemOptions>),
}

impl Client {
    fn connect(o: SystemOptions) -> Result<Self, String> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match System::open(o.clone()) {
                Ok(s) => return Ok(Self::Local(Arc::new(s))),
                Err(OpenError::Other(e)) => return Err(e),
                Err(OpenError::Locked) => {}
            }
            if server::connect(&server::socket_path(&o.data_dir)).is_ok() {
                return Ok(Self::Remote(Box::new(o)));
            }
            // 另一个命令正在执行，等它结束
            if Instant::now() > until {
                return Err(OpenError::Locked.to_string());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn run(&self, c: Command) -> Result<Response, String> {
        let r: Result<Response, CommandError> = match self {
            Self::Local(s) => s.execute(c),
            Self::Remote(o) => server::send(&o.data_dir, &o.home, &c)
                .map_err(|e| format!("和常驻进程通信失败：{e}"))?,
        };
        r.map_err(|e| match e.code {
            CommandErrorCode::CannotDraw => format!(
                "{}\n让模型修：wishledger wish --app 应用，把上面的错误写进去",
                e.message
            ),
            CommandErrorCode::KeyringUnavailable => format!(
                "{}\n解锁后再试一次；不用钥匙串的话，先改成存明文：wishledger secrets move file --leave-locked",
                e.message
            ),
            _ => e.message,
        })
    }

    /// 执行可能要等审批的命令：在终端里，同时逐个询问待批准的请求。
    fn run_asking(&self, c: Command) -> Result<Response, String> {
        prompt::while_running(self, None, || self.run(c))
    }

    fn permissions(&self, app: &str) -> Result<PermissionReview, String> {
        match self.run(Command::Permissions {
            app: app.into(),
            active: false,
        })? {
            Response::Permissions(r) => Ok(r),
            _ => Err(UNEXPECTED.into()),
        }
    }

    fn app(&self, app: &str) -> Result<AppInfo, String> {
        match self.run(Command::Apps {})? {
            Response::Apps(a) => a
                .into_iter()
                .find(|a| a.app == app)
                .ok_or(format!("没有安装应用 {app}")),
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// 和附带的应用一起启用。
    fn together(&self, app: &str, seen: String) -> Result<Response, String> {
        self.run(Command::EnableTogether {
            app: app.into(),
            seen,
        })
    }

    fn agent_workdirs(&self) -> Result<Vec<PathBuf>, String> {
        match self.run(Command::AgentWorkdirs {})? {
            Response::AgentWorkdirs(d) => Ok(d.into_iter().map(PathBuf::from).collect()),
            _ => Err(UNEXPECTED.into()),
        }
    }

    fn preview(&self, app: &str) -> Result<Plan, String> {
        match self.run_asking(Command::Preview { app: app.into() })? {
            Response::Plan(p) => Ok(p),
            _ => Err(UNEXPECTED.into()),
        }
    }
}

const UNEXPECTED: &str = "常驻进程的回答不符合预期，可能版本不同，请重启它";

/// 引导完成待启用版本剩下的步骤。每一步都先显示再问。
fn guide(c: &Client, app: &str) -> Result<(), String> {
    if !std::io::stdin().is_terminal() {
        println!("{}", show::next_step(&c.app(app)?));
        return Ok(());
    }
    loop {
        let info = c.app(app)?;
        // 每个要点头的地方都先说明是文件里来的
        let from = (info.from_file.as_ref()).map_or(String::new(), data::from_file);
        match info.next_step {
            None => {
                let r = c.permissions(app)?;
                let Some(seen) = r.together.clone() else {
                    println!("{}", show::next_step(&info));
                    return Ok(());
                };
                let q = format!("它要用{}。一起启用吗？", providers::offered_names(&r));
                if !terminal::ask_yes(&show::review(&r), &q) {
                    println!("什么都没有做。以后可以运行 wishledger next {app} 继续");
                    return Ok(());
                }
                println!("{}", show::response(&c.together(app, seen)?));
                return Ok(());
            }
            Some(NextStep::FillSettings | NextStep::AddModel | NextStep::ChooseProvider) => {
                println!("{}", show::next_step(&info));
                return Ok(());
            }
            Some(NextStep::ConfirmPermissions) => {
                let r = c.permissions(app)?;
                let question = match &r.together {
                    Some(_) => format!("允许这些权限，并启用{}吗？", providers::offered_names(&r)),
                    None => "允许这些权限吗？".into(),
                };
                if !terminal::ask_yes(&(from.clone() + &show::review(&r)), &question) {
                    println!("没有确认。以后可以运行 wishledger next {app} 继续");
                    return Ok(());
                }
                if let Some(seen) = r.together {
                    c.together(app, seen)?;
                    continue;
                }
                c.run(Command::ConfirmPermissions {
                    app: app.into(),
                    digest: r.digest,
                })?;
            }
            Some(NextStep::AgreeAndEnable) => {
                let r = c.permissions(app)?;
                let seen = r.one_step.clone().ok_or(UNEXPECTED)?;
                let view = c.run(Command::AppView {
                    app: app.into(),
                    preview: true,
                    search: None,
                });
                let text = match view {
                    Ok(Response::AppView(v)) => from + &show::look(&v, &r),
                    Ok(_) => return Err(UNEXPECTED.into()),
                    Err(e) => {
                        let e = show::clean(&e);
                        println!("{}\n\n{e}", show::review(&r));
                        println!("没有启用。以后可以运行 wishledger next {app} 重新看");
                        return Ok(());
                    }
                };
                let question = match info.active.is_some() && !r.needs_confirmation {
                    _ if r.together.is_some() => {
                        let names = providers::offered_names(&r);
                        format!("同意这些权限，和{names}一起启用吗？")
                    }
                    true => "权限和正在用的版本一样。启用吗？".into(),
                    false => "同意这些权限并启用吗？".into(),
                };
                if !terminal::ask_yes(&text, &question) {
                    println!("没有启用。以后可以运行 wishledger next {app} 继续");
                    return Ok(());
                }
                if let Some(seen) = r.together {
                    c.together(app, seen)?;
                } else {
                    c.run(Command::AgreeAndEnable {
                        app: app.into(),
                        seen,
                    })?;
                }
                println!("{}", show::enabled(app));
                return Ok(());
            }
            Some(NextStep::Preview | NextStep::ConfirmPlan) => {
                let p = c.preview(app)?;
                let text = from + &show::plan(&p);
                if p.error.is_some() {
                    println!("{text}");
                }
                if p.error.is_some() || !terminal::ask_yes(&text, "执行这份计划并启用吗？")
                {
                    println!("没有启用。以后可以运行 wishledger next {app} 重新预演");
                    return Ok(());
                }
                let r = c.run_asking(Command::ConfirmPlan { plan: p.id })?;
                println!("{}", show::response(&r));
                return Ok(());
            }
        }
    }
}

/// 只有界面的应用不分步确认，告诉用户怎么做。
fn not_together(c: &Client, app: &str) -> Result<(), String> {
    let info = c.app(app)?;
    match info.next_step {
        Some(NextStep::AddModel | NextStep::AgreeAndEnable) => Err(format!(
            "它只有界面，不用分步确认和预演。{}",
            show::next_step(&info)
        )),
        _ => Ok(()),
    }
}

/// `ui`：打开界面；里面是要不要只显示网址。
fn serve(mut o: SystemOptions, ui: Option<bool>) -> Result<(), String> {
    o.can_answer = true;
    let system = match System::open(o.clone()) {
        Err(OpenError::Locked) if ui.is_some() => return ui_of_server(&o, ui == Some(true)),
        r => Arc::new(r.map_err(|e| e.to_string())?),
    };
    static STOP: AtomicBool = AtomicBool::new(false);
    ctrlc::set_handler(|| {
        // 第二次按下：不等运行结束
        if STOP.swap(true, Ordering::Relaxed) {
            std::process::exit(130);
        }
    })
    .map_err(|e| e.to_string())?;
    let dir = system.options().data_dir.display().to_string();
    server::serve(system.clone(), &STOP, |web| {
        eprintln!("常驻进程已启动，数据目录 {dir}；按 Ctrl-C 停止");
        if let Some(no_open) = ui {
            match server::open_ui(&system, web) {
                Ok(o) => {
                    let used = Client::Local(system.clone()).agent_workdirs();
                    show_ui(&o, no_open, used)
                }
                Err(e) => eprintln!("打不开界面：{e}"),
            }
        }
    })
    .map_err(|e| e.to_string())
}

/// 让正在运行的常驻进程打开界面。
fn ui_of_server(o: &SystemOptions, no_open: bool) -> Result<(), String> {
    let until = Instant::now() + Duration::from_secs(5);
    while server::connect(&server::socket_path(&o.data_dir)).is_err() {
        if Instant::now() > until {
            return Err(OpenError::Locked.to_string());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let opening = server::send_open_ui(&o.data_dir, &o.home).map_err(|e| e.to_string())?;
    let used = Client::Remote(Box::new(o.clone())).agent_workdirs();
    show_ui(&opening, no_open, used);
    Ok(())
}

/// `used`：agent 用过的工作目录，里面的程序不能用。
fn show_ui(o: &Opening, no_open: bool, used: Result<Vec<PathBuf>, String>) {
    if no_open {
        let _ = writeln!(std::io::stdout(), "{}", o.url);
        return;
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // 给它本机网页而不是网址：进程参数别的用户也看得到
    let opened = used.and_then(|used| {
        let place = Place {
            dir: std::path::Path::new("/"),
            untrusted: &used,
        };
        let (found, path) = find_program(program, &[], &place)?;
        open_files::as_user(&mut std::process::Command::new(found))
            .env("PATH", path)
            .arg(&o.page)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // 在这里按 Ctrl-C 不能连浏览器一起关掉
            .process_group(0)
            .spawn()
            .map_err(|e| format!("{program}：{e}"))
    });
    match opened {
        Ok(_) => eprintln!("正在打开浏览器"),
        Err(e) => eprintln!("打不开浏览器（{}）", show::esc(&e)),
    }
    // 不是终端就可能写进日志，不显示口令
    if std::io::stderr().is_terminal() {
        eprintln!(
            "没有反应的话，把这个网址贴到浏览器（只能用一次，两分钟内有效，不要给别人）：\n{}",
            o.url
        );
    } else {
        eprintln!("没有反应的话，在终端里运行 wishledger ui --no-open 得到网址");
    }
}

fn read_package(dir: &std::path::Path) -> Result<Box<Package>, String> {
    Package::read_dir(dir).map(Box::new)
}

fn export(c: &Client, contents: bool) -> Result<(), String> {
    let mut after = 0;
    let mut out = std::io::stdout().lock();
    loop {
        let c1 = Command::Records {
            after,
            limit: 500,
            contents,
        };
        let Response::Records(r) = c.run(c1)? else {
            return Err(UNEXPECTED.into());
        };
        let Some(last) = r.last() else { return Ok(()) };
        after = last.id;
        for r in &r {
            let line = serde_json::to_string(r).map_err(|e| e.to_string())?;
            if writeln!(out, "{}", show::json_text(&line)).is_err() {
                return Ok(());
            }
        }
    }
}

/// 不管怎样返回，都等引起的其他运行做完再退出。
struct Finish<'a>(&'a Client);

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        if let Client::Local(s) = self.0 {
            s.wait_idle();
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    if let Sub::TryLink { end } = args.command {
        return link_try::run(end);
    }
    let o = options(&args)?;
    let args = match args.command {
        Sub::Serve { no_notifications } => {
            let mut o = o;
            if no_notifications {
                o.notifier = Arc::new(|_| false);
            }
            return serve(o, None);
        }
        Sub::Autostart {
            check: Some(program),
            ..
        } => return autostart::check(o, &program),
        Sub::Autostart { switch, .. } => return autostart::run(o, switch),
        Sub::Desktop => return desktop::run(o),
        Sub::Android => return android::run(o),
        Sub::Ui { no_open } => return serve(o, Some(no_open)),
        Sub::Agent(a) => return agent::run(o, a),
        Sub::Mcp(a) => return agent::mcp(o, a),
        Sub::Licenses => {
            let _ = writeln!(std::io::stdout(), "{}", wishledger_core::checker::LICENSES);
            return Ok(());
        }
        _ => args,
    };
    let now = (o.clock)();
    let c = Client::connect(o)?;
    let _finish = Finish(&c);
    let guided = !args.json;
    // 只显示名字里有它的模型
    let mut find = None;
    let command = match args.command {
        Sub::Serve { .. }
        | Sub::Ui { .. }
        | Sub::Desktop
        | Sub::Android
        | Sub::Autostart { .. }
        | Sub::Agent(_)
        | Sub::Mcp(_)
        | Sub::Licenses
        | Sub::TryLink { .. } => unreachable!(),
        Sub::Wish(a) => return wish::run(&c, a, args.json),
        Sub::Fix(a) => return fix::run(&c, a, args.json),
        Sub::Changes { app, from, to } => Command::VersionChanges { app, from, to },
        Sub::Look { action } => return looks::run(&c, action, args.json),
        Sub::Explain(a) => return explain::run(&c, a, args.json),
        Sub::Wishes { wish: Some(wish) } => Command::WishStatus { wish },
        Sub::Wishes { wish: None } => Command::Wishes { limit: 30 },
        Sub::Source { app, version } => Command::Package { app, version },
        Sub::Approvals if guided && std::io::stdin().is_terminal() => {
            return prompt::answer_all(&c);
        }
        Sub::Approvals => Command::Approvals {},
        Sub::Approve {
            id,
            digest,
            whole_run,
        } => {
            if whole_run && !prompt::sure_of_whole_run(&c, id)? {
                return Ok(());
            }
            Command::Answer {
                id,
                digest,
                allow: true,
                note: String::new(),
                whole_run,
                always: None,
                optional: None,
            }
        }
        Sub::Reject { id, digest, note } => Command::Answer {
            id,
            digest,
            allow: false,
            note,
            whole_run: false,
            always: None,
            optional: None,
        },
        Sub::Unanswered => Command::Unanswered {},
        Sub::Rerun {
            request,
            digest,
            approve,
        } => Command::Rerun {
            request,
            digest,
            allow: approve,
        },
        Sub::Dismiss { request } => Command::Dismiss { request },
        Sub::Check { dir } if dir.is_file() => Command::InspectAppFile {
            file: data::read_file(&dir)?,
        },
        Sub::Check { dir } => Command::Check {
            package: read_package(&dir)?,
        },
        Sub::Install { dir } if dir.is_file() => {
            let file = data::read_file(&dir)?;
            let r = c.run(Command::ImportApp { file })?;
            if guided && let Response::Imported(i) = &r {
                println!("{}", show::response(&r));
                return guide(&c, &i.installed.review.app);
            }
            return print(&r, true);
        }
        Sub::Install { dir } => {
            let package = read_package(&dir)?;
            let app = package.manifest.id.clone();
            let r = c.run(Command::Install { package })?;
            if guided {
                println!("{}", show::response(&r));
                return guide(&c, &app);
            }
            return print(&r, true);
        }
        Sub::Update { app } => {
            let r = c.run(Command::UpdateBundled { app: app.clone() })?;
            if guided {
                println!("{}", show::response(&r));
                return guide(&c, &app);
            }
            return print(&r, true);
        }
        Sub::Next { app } => return guide(&c, &app),
        Sub::Apps { uninstalled: true } => Command::UninstalledApps {},
        Sub::Apps { .. } => Command::Apps {},
        Sub::Contracts {
            action: permissions::ContractAction::Show { capability, app },
        } => Command::Contract { capability, app },
        Sub::Contracts {
            action: permissions::ContractAction::Add { dir, name, pick },
        } => {
            let add = contracts::Add {
                dir: &dir,
                name: &name,
                pick: pick.as_deref(),
            };
            println!("{}", add.run(&c)?);
            return Ok(());
        }
        Sub::Permissions { app, optional, .. } if !optional.is_empty() => Command::SetOptional {
            app,
            refuse: permissions::refuse(&optional[1])?,
            name: optional[0].clone(),
        },
        Sub::Permissions {
            app,
            set,
            yes,
            auto,
            ..
        } if !set.is_empty() => {
            match permissions::set(&c, app, &set[0], &set[1], &auto, yes, args.json)? {
                Some(c) => c,
                None => return Ok(()),
            }
        }
        Sub::Permissions {
            app, active: true, ..
        } => Command::Permissions { app, active: true },
        Sub::Permissions {
            app,
            confirm: false,
            ..
        } => {
            let r = c.permissions(&app)?;
            let together = r.together.clone().filter(|_| guided);
            let names = providers::offered_names(&r);
            let look = r.one_step.is_some();
            let seen = (r.one_step.clone()).filter(|_| guided).filter(|_| {
                c.app(&app)
                    .is_ok_and(|a| a.next_step == Some(NextStep::AgreeAndEnable))
            });
            print(&Response::Permissions(r), args.json)?;
            if guided && let Some(f) = c.app(&app)?.from_file {
                println!("{}", show::clean(data::from_file(&f).trim_end()));
            }
            if let Some(seen) = together {
                let look = match look {
                    true => format!("（和打开时的样子：wishledger view {app} --preview）"),
                    false => String::new(),
                };
                println!(
                    "看过两边的权限{look}后，和{}一起启用：wishledger agree {app} {seen}",
                    show::clean(&names)
                );
            } else if let Some(seen) = seen {
                println!(
                    "看过打开时的样子（wishledger view {app} --preview）后，同意并启用：wishledger agree {app} {seen}"
                );
            }
            return Ok(());
        }
        Sub::Permissions { app, .. } => {
            not_together(&c, &app)?;
            let r = c.permissions(&app)?;
            if r.together.is_some() {
                return Err(format!(
                    "它要和{}一起启用，两边的权限都要看：运行 wishledger next {app}；或看 wishledger permissions {app}，再运行 wishledger agree {app} 标识",
                    providers::offered_names(&r)
                ));
            }
            if guided {
                println!("{}", show::review(&r));
            }
            Command::ConfirmPermissions {
                app,
                digest: r.digest,
            }
        }
        Sub::Preview { app } => {
            not_together(&c, &app)?;
            Command::Preview { app }
        }
        Sub::Agree { app, seen } => {
            // 两种标识不会相同；要一起启用的，只有这一种走得通
            if c.permissions(&app)?.together.is_some() {
                let r = c.together(&app, seen)?;
                if guided {
                    println!("{}", show::response(&r));
                    println!("{}", show::next_step(&c.app(&app)?));
                    return Ok(());
                }
                return print(&r, true);
            }
            let r = c.run(Command::AgreeAndEnable {
                app: app.clone(),
                seen,
            })?;
            if guided {
                println!("{}", show::enabled(&app));
                return Ok(());
            }
            return print(&r, true);
        }
        Sub::Confirm { plan } => Command::ConfirmPlan { plan },
        Sub::Discard(a) => match uninstall::discard(&c, a, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::Settings { app, values } if values.is_empty() => Command::Settings { app },
        Sub::Settings { app, values } => Command::SetSettings {
            app,
            values: values
                .iter()
                .map(|v| {
                    v.split_once('=')
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .ok_or(format!("{v:?} 要写成 名字=值"))
                })
                .collect::<Result<_, _>>()?,
        },
        Sub::Enable { app } => Command::Enable { app },
        Sub::Disable { app } => match providers::disable(&c, app, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::Providers { action: None } => Command::Providers {},
        Sub::Providers { action: Some(a) } => match providers::choose(&c, a, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::Uninstall(a) => match uninstall::uninstall(&c, a, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::ClearData(a) => match uninstall::clear(&c, a, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::Data { action } => match data::command(&c, action, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::ExportApp(a) => return data::export(&c, a, args.json),
        Sub::Share(a) => return data::share(&c, a, args.json),
        Sub::Trigger { app } => Command::Trigger { app },
        Sub::View { app, preview } => Command::AppView {
            app,
            preview,
            search: None,
        },
        Sub::Undo { run, request } => match (run, request) {
            (_, Some(request)) => Command::UndoRequest { request },
            (Some(run), None) => Command::UndoRun { run },
            (None, None) => return Err("要写运行的编号".into()),
        },
        Sub::Timeline {
            app,
            limit,
            before,
            by_time,
        } => Command::Timeline {
            app,
            before,
            limit,
            attention_first: !by_time,
        },
        Sub::Run { run } => Command::Run { run },
        Sub::Problems => Command::Problems {},
        Sub::Rules { action: None } => Command::Rules {},
        Sub::Rules {
            action: Some(RuleAction::Remove { id }),
        } => Command::RemoveRule { id },
        Sub::Rules {
            action:
                Some(RuleAction::Add {
                    outcome,
                    app,
                    capability,
                    folder,
                    domain,
                    command,
                    note,
                }),
        } => {
            let ask = |c: &str| Outcome::Ask {
                capability: c.into(),
            };
            let rule = RuleSpec {
                outcome: match outcome.as_str() {
                    "allow" => Outcome::Allow,
                    "ask-user" => ask(ASK_USER),
                    "ask-model" => ask(ASK_LLM),
                    _ => Outcome::Deny,
                },
                app,
                capability,
                folders: folder,
                domains: domain,
                commands: command,
                note,
            };
            if let Some(n) = rule.notice()
                && guided
                && std::io::stdin().is_terminal()
            {
                let text = format!("注意：{}", show::esc(&n));
                if !terminal::ask_yes(&text, "添加这条规则吗？") {
                    return Ok(());
                }
            }
            Command::AddRule { rule }
        }
        Sub::Relay { action } => match action {
            RelayAction::On { address, port } => Command::HelpOthers { address, port },
            RelayAction::Off => Command::StopHelping {},
            RelayAction::Status => Command::HelpingNow {},
        },
        Sub::Devices { action: None } => Command::Devices {},
        Sub::Devices { action: Some(a) } => match devices::command(&c, a)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::Ports { action: None } => Command::Ports {},
        Sub::Ports { action: Some(a) } => ports::command(&c, a)?,
        Sub::Secrets { action: None } => Command::Secrets {},
        Sub::Secrets {
            action:
                Some(SecretAction::Add {
                    site,
                    title,
                    address,
                }),
        } => Command::SetSecret {
            id: None,
            title,
            send_to: site,
            value: Some(SecretValue(terminal::ask_hidden("粘贴密钥（不会显示）：")?)),
            address,
        },
        Sub::Secrets {
            action: Some(SecretAction::Replace { id }),
        } => {
            let Response::Secrets(all) = c.run(Command::Secrets {})? else {
                return Err(UNEXPECTED.into());
            };
            let old = all.into_iter().find(|s| s.id == id).ok_or("没有这条密钥")?;
            Command::SetSecret {
                id: Some(id),
                title: old.spec.title,
                send_to: old.spec.send_to,
                value: Some(SecretValue(terminal::ask_hidden(
                    "粘贴新的密钥（不会显示）：",
                )?)),
                address: false,
            }
        }
        Sub::Secrets {
            action: Some(SecretAction::Remove { id }),
        } => Command::RemoveSecret { id },
        Sub::Secrets {
            action: Some(SecretAction::Where),
        } => Command::SecretStore {},
        Sub::Secrets {
            action: Some(SecretAction::Unlock),
        } => Command::UnlockSecrets {},
        Sub::Secrets {
            action: Some(SecretAction::Move { to, leave_locked }),
        } => Command::MoveSecrets {
            to: match to {
                MoveTo::Keyring => SecretPlace::Keyring,
                MoveTo::File => SecretPlace::File,
            },
            leave_locked,
        },
        Sub::Mail { action: None } => Command::MailAccounts {},
        Sub::Mail { action: Some(a) } => a.command(&c)?,
        Sub::Models { action: None } => Command::Models {},
        Sub::Models {
            action:
                Some(models::ModelAction::Compare {
                    request,
                    configs,
                    params,
                    yes,
                }),
        } if !configs.is_empty() => {
            return models::compare(&c, request, configs, params, yes, args.json);
        }
        Sub::Models { action: Some(a) } => {
            find = a.find().map(str::to_lowercase);
            a.command(&c)?
        }
        Sub::Versions { app } => Command::Versions { app },
        Sub::Rollback { app, version } => Command::Rollback { app, version },
        Sub::Export { contents } => return export(&c, contents),
        Sub::Contents { action: None } => Command::Storage {},
        Sub::Place => Command::DataPlace {},
        Sub::Auto { ask: Some(id), .. } => Command::AskInstead { id },
        Sub::Auto {
            end_run: Some(request),
            ..
        } => Command::EndWholeRun { request },
        Sub::Auto { .. } => Command::AutoAllowed {},
        Sub::Contents { action: Some(a) } => match contents::command(&c, a, now, args.json)? {
            Some(c) => c,
            None => return Ok(()),
        },
        Sub::DeleteHistory { days } => Command::DeleteHistory {
            before: now - i64::from(days) * 86_400_000,
        },
        Sub::Types => Command::Types {},
    };
    let mut r = c.run_asking(command)?;
    if let (Response::ModelList(l), Some(f)) = (&mut r, find) {
        l.retain(|m| m.id.to_lowercase().contains(&f));
    }
    // 先显示结果，再等引起的其他运行做完
    print(&r, args.json)?;
    if let Response::ModelConfig { id, .. } = &r
        && let Some(said) = models::fill_price(&c, id)
    {
        eprintln!("{said}");
    }
    Ok(())
}

fn print(r: &Response, json: bool) -> Result<(), String> {
    let text = if json {
        show::json_text(&serde_json::to_string_pretty(r).map_err(|e| e.to_string())?)
    } else {
        let text = show::response(r);
        if std::io::stdout().is_terminal() {
            show::fold(&text, terminal::width())
        } else {
            text
        }
    };
    // 输出给 head 之类时对方可能提前关闭
    let _ = writeln!(std::io::stdout(), "{text}");
    Ok(())
}

fn main() -> ExitCode {
    // 每个角色的内存里都可能有密钥或用户的内容
    let keep = std::env::var_os(core_dump::KEEP).is_some_and(|v| v == "1");
    if !keep && let Err(e) = core_dump::turn_off() {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    // 沙箱里的帮手角色，不解析其他参数，也不碰数据目录
    let mut raw = std::env::args().skip(1);
    match raw.next().as_deref() {
        Some(sandbox::HELPER) => sandbox::helper_main(),
        Some(os_sandbox::HELPER) => os_sandbox::helper_main(),
        Some(link::process::HELPER) => wishledger_link::main(),
        #[cfg(not(target_os = "android"))]
        Some(link::relay::HELPER) => wishledger_link::relay_main(),
        Some(agent::BRIDGE) => return agent::bridge(raw.next()),
        _ => {}
    }
    open_files::raise();
    if keep {
        eprintln!(
            "{}=1：崩溃时会按系统的设置留下核心转储，里面可能有密钥和你的内容，用完记得删",
            core_dump::KEEP
        );
    }
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", show::clean(&e));
            ExitCode::FAILURE
        }
    }
}
