//! `wishledger models`：模型服务、模型配置，和各用途用哪套。

use std::{
    fmt::Write,
    io::IsTerminal,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use clap::Subcommand;
use serde_json::{Map, Value, json};
use wishledger_core::{
    command::{Command, ModelTried, Response},
    llm::{LlmConfig, LlmUse},
    model_hints::HintKind,
    model_usage::{CallStatus, ModelCall, ModelCalls, ModelUsage, Spent, UsedFor},
    models::{
        self, COMMAND, ConfigInfo, Cost, ListedModel, ModelConfig, ModelParams, ModelsInfo, Price,
        ServiceInfo, USD, Usage,
    },
    secrets::SecretValue,
    trial::{Trial, TrialInfo},
};

use crate::{
    Client,
    show::{self, block, esc},
    terminal,
};

#[derive(clap::Args)]
pub struct Params {
    /// 思考强度，如 none、low、high；有哪些用 list 查看
    #[arg(long)]
    effort: Option<String>,
    /// 0 到 2：越低越稳定，越高越多变
    #[arg(long)]
    temperature: Option<f64>,
    /// 0 到 1，一般不用动
    #[arg(long)]
    top_p: Option<f64>,
    /// 其他参数，名字=JSON，可以写多次，如 --param seed=1
    #[arg(long = "param", value_name = "名字=值")]
    other: Vec<String>,
}

#[derive(Subcommand)]
pub enum ModelAction {
    /// 最近几天谁用了模型、花了多少
    Usage {
        /// 几天，最多 90
        #[arg(long, default_value_t = 1)]
        days: u32,
    },
    /// 添加模型服务：兼容 OpenAI 格式的接口地址，如 https://openrouter.ai/api/v1
    AddService {
        url: String,
        /// 名称，不写就用网站
        #[arg(long, default_value = "")]
        title: String,
        /// 用密钥库里已有的密钥
        #[arg(long, conflicts_with = "no_key")]
        secret: Option<String>,
        /// 不用密钥，如本机的模型
        #[arg(long)]
        no_key: bool,
        /// 花费单位。接口只报数字，不报单位，以这里填的为准
        #[arg(long, default_value = USD)]
        unit: String,
        /// 24 小时内最多花多少，单位是 --unit
        #[arg(long, default_value_t = 1.0)]
        daily_cost: f64,
        /// 24 小时内最多请求几次
        #[arg(long, default_value_t = 1000)]
        daily_calls: u32,
    },
    /// 修改模型服务的花费单位、花费和次数上限
    Limit {
        service: String,
        /// 换了单位，填过的单价要重新填；以前花的仍按原来的单位统计
        #[arg(long)]
        unit: Option<String>,
        #[arg(long)]
        daily_cost: Option<f64>,
        #[arg(long)]
        daily_calls: Option<u32>,
    },
    /// 填一个模型的单价（每百万词元多少，单位是模型服务的花费单位）：
    /// 对方不报告花费时用来估算。不写价格就是去掉
    Price {
        service: String,
        /// 模型在模型服务里的名字
        model: String,
        /// 输入
        #[arg(requires = "output")]
        input: Option<f64>,
        /// 输出，含思考
        output: Option<f64>,
    },
    /// 删除模型服务
    RemoveService { service: String },
    /// 列出模型服务有哪些模型；写几个字就只看含有它的
    List {
        service: String,
        #[arg(default_value = "")]
        find: String,
    },
    /// 添加一套模型配置；第一套就是默认的
    Add {
        service: String,
        model: String,
        /// 名称，如“快速”，不写就用模型的名字
        #[arg(long, default_value = "")]
        title: String,
        #[command(flatten)]
        params: Params,
    },
    /// 改一套模型配置的模型和参数；所有用它的用途都会变，没写的参数去掉
    Set {
        config: String,
        model: String,
        #[command(flatten)]
        params: Params,
    },
    /// 删除一套模型配置
    Remove {
        config: String,
        /// 还有用途在用它时，改用哪一套
        #[arg(long)]
        replace_with: Option<String>,
    },
    /// 选一个用途用哪套配置：default、wish、approval、explain、app:应用 或 app:应用/用途
    Use {
        what: String,
        /// 不写则跟着上一级；许愿和审批可以写 command，用外部命令
        config: Option<String>,
    },
    /// 真的问一句，看能不能用；会花一点钱
    Try { config: String },
    /// 试问：拿一次问模型时记下的同样的输入，换一到三套模型配置再问，和原来的回答比较。
    /// 只作比较，不重做应用后面的操作。不写模型配置就只看：原来的、以前试过的、有哪些可以选。
    /// 等回答时按 Ctrl-C 取消；已经发出去的，对方可能照样收费
    Compare {
        /// 请求编号，用 run <运行编号> 看
        request: i64,
        #[arg(num_args = 0..=3)]
        configs: Vec<String>,
        /// 临时改参数，那几套配置本身不变；没写的照配置
        #[command(flatten)]
        params: Params,
        /// 不再询问，直接发出去
        #[arg(long)]
        yes: bool,
    },
    /// 那个用途以后就用试过的一套；临时改过参数的会另存一套
    Adopt {
        /// 请求编号
        request: i64,
        /// 试问编号，用 compare <请求编号> 看
        trial: i64,
        /// 从本机换到云端时不再询问
        #[arg(long)]
        yes: bool,
    },
    /// 没有用模型配置时，审批（或许愿）改用哪个外部命令：external [--wish] -- 程序 参数 …；不写就只看
    External {
        /// 许愿用的，而不是审批时询问用的
        #[arg(long)]
        wish: bool,
        /// 恢复默认（本机的 claude）
        #[arg(long, conflicts_with = "command")]
        reset: bool,
        #[arg(last = true)]
        command: Vec<String>,
    },
}

fn params(p: Params) -> Result<ModelParams, String> {
    let mut other = Map::new();
    for s in p.other {
        let (k, v) = s.split_once('=').ok_or(format!("{s:?} 要写成 名字=值"))?;
        // 写 `true`、`1`、`{…}` 是 JSON，其余当文字
        let v = serde_json::from_str(v).unwrap_or(Value::String(v.into()));
        other.insert(k.into(), v);
    }
    Ok(ModelParams {
        effort: p.effort,
        temperature: p.temperature,
        top_p: p.top_p,
        other,
    })
}

/// 添加或修改模型配置之后：模型列表里有价格、又没有填过单价的，替用户填上，返回要说的话。
/// 只是方便估算：取不到列表、填不成都不算错。
pub fn fill_price(c: &Client, config: &str) -> Option<String> {
    let all = info(c).ok()?;
    let config = all.configs.into_iter().find(|x| x.id == config)?.config;
    let service = all.services.into_iter().find(|s| s.id == config.service)?;
    let model = config.model;
    if service.service.prices.contains_key(&model) {
        return None;
    }
    let service_id = service.id.clone();
    let Ok(Response::ModelList(list)) = c.run(Command::ListModels {
        service: service_id.clone(),
    }) else {
        return None;
    };
    let mut p = list.into_iter().find(|m| m.id == model)?.price?;
    // 列表里的是换算出来的，去掉多余的小数
    for n in [&mut p.input, &mut p.output] {
        *n = (*n * 1e6).round() / 1e6;
    }
    let set = Command::SetModelPrice {
        service: service_id,
        model: model.clone(),
        price: Some(p),
    };
    c.run(set).ok()?;
    Some(format!(
        "单价按模型列表填好了：{} 输入 {}、输出 {} {}（每百万词元），对方不报告花费时用来估算；\
         要改用 wishledger models price",
        esc(&model),
        p.input,
        p.output,
        esc(&service.service.unit)
    ))
}

fn info(c: &Client) -> Result<ModelsInfo, String> {
    match c.run(Command::Models {})? {
        Response::Models(m) => Ok(m),
        _ => Err(crate::UNEXPECTED.into()),
    }
}

impl ModelAction {
    pub fn command(self, c: &Client) -> Result<Command, String> {
        Ok(match self {
            Self::AddService {
                url,
                title,
                secret,
                no_key,
                unit,
                daily_cost,
                daily_calls,
            } => {
                let key = match secret.is_none() && !no_key {
                    true => Some(SecretValue(terminal::ask_hidden("粘贴密钥（不会显示）：")?)),
                    false => None,
                };
                Command::SetModelService {
                    id: None,
                    service: wishledger_core::models::ModelService {
                        title,
                        base_url: url,
                        secret,
                        unit,
                        daily_cost,
                        daily_calls,
                        prices: Default::default(),
                    },
                    key,
                    change_unit: false,
                }
            }
            Self::Limit {
                service,
                unit,
                daily_cost,
                daily_calls,
            } => {
                let all = info(c)?.services;
                let old = all.into_iter().find(|s| s.id == service);
                let mut s = old.ok_or("没有这个模型服务")?.service;
                let unit = match unit {
                    Some(u) => models::unit(&u).map_err(|e| e.to_string())?,
                    None => s.unit.clone(),
                };
                let change_unit = unit != s.unit;
                // 只换单位，上限的数字多半就不对了
                if change_unit && daily_cost.is_none() {
                    return Err("换单位时要写上新的 --daily-cost".into());
                }
                s.unit = unit;
                s.daily_cost = daily_cost.unwrap_or(s.daily_cost);
                s.daily_calls = daily_calls.unwrap_or(s.daily_calls);
                Command::SetModelService {
                    id: Some(service),
                    service: s,
                    key: None,
                    change_unit,
                }
            }
            Self::Price {
                service,
                model,
                input,
                output,
            } => Command::SetModelPrice {
                service,
                model,
                price: (input.zip(output)).map(|(input, output)| Price { input, output }),
            },
            Self::RemoveService { service } => Command::RemoveModelService { id: service },
            Self::External {
                wish,
                reset,
                command,
            } => {
                let what = match wish {
                    true => LlmUse::Wish,
                    false => LlmUse::Approval,
                };
                match !reset && command.is_empty() {
                    true => Command::LlmConfig { what },
                    false => Command::SetLlmConfig {
                        what,
                        config: (!reset).then_some(LlmConfig { command }),
                    },
                }
            }
            Self::Usage { days } => Command::ModelUsage { days },
            Self::List { service, .. } => Command::ListModels { service },
            Self::Add {
                service,
                model,
                title,
                params: p,
            } => Command::SetModelConfig {
                id: None,
                config: ModelConfig {
                    title,
                    service,
                    model,
                    params: params(p)?,
                },
            },
            Self::Set {
                config,
                model,
                params: p,
            } => {
                let all = info(c)?.configs;
                let old = all.into_iter().find(|c| c.id == config);
                let old = old.ok_or("没有这套模型配置")?.config;
                Command::SetModelConfig {
                    id: Some(config),
                    config: ModelConfig {
                        // 名称就是模型名的，跟着变
                        title: match old.title == old.model {
                            true => String::new(),
                            false => old.title,
                        },
                        service: old.service,
                        model,
                        params: params(p)?,
                    },
                }
            }
            Self::Remove {
                config,
                replace_with,
            } => Command::RemoveModelConfig {
                id: config,
                replace_with,
            },
            Self::Use { what, config } => Command::SetModelUse { what, config },
            Self::Try { config } => Command::TryModel { config },
            Self::Compare { request, .. } => Command::TrialInfo { request },
            Self::Adopt {
                request,
                trial,
                yes,
            } => adopt(c, request, trial, yes)?,
        })
    }

    /// 只看名字里有这些字的模型。
    pub fn find(&self) -> Option<&str> {
        match self {
            Self::List { find, .. } if !find.is_empty() => Some(find),
            _ => None,
        }
    }
}

/// `mark`：有估算时怎么说明。
pub fn cost(c: &Cost, mark: &str) -> String {
    let amount = match c.amount {
        a if c.partial => format!("至少 {a:.6}"),
        a if a > 0.0 && a < 0.001 => "不到 0.001".into(),
        a => format!("约 {a:.3}"),
    };
    let mark = match c.estimated {
        true => format!("（{mark}）"),
        false => String::new(),
    };
    format!("{amount} {}{mark}", esc(&c.unit))
}

/// 用来比较的花费：留两位有效数字，便宜的模型也比得出差别。
fn exact_cost(c: &Cost) -> String {
    let (mark, digits) = match c.amount > 0.0 {
        true => (
            "约 ",
            (1.0 - c.amount.log10().floor()).clamp(0.0, 12.0) as usize,
        ),
        false => ("", 0),
    };
    let mark = if c.partial { "至少 " } else { mark };
    let end = if c.estimated { "（估算）" } else { "" };
    format!("{mark}{:.digits$} {}{end}", c.amount, esc(&c.unit))
}

fn kind(k: UsedFor) -> &'static str {
    match k {
        UsedFor::App => "应用",
        UsedFor::Wish => "许愿",
        UsedFor::Look => "换外观",
        UsedFor::Explain => "解释应用",
        UsedFor::Approval => "审批",
        UsedFor::Trial => "换个模型试试",
        UsedFor::Try => "试一句",
    }
}

fn spent(s: &Spent) -> String {
    let mut out = format!("{} 次", s.calls);
    for (n, what) in [(s.failed, "失败"), (s.stopped, "停止")] {
        if n > 0 {
            let _ = write!(out, "，{what} {n} 次");
        }
    }
    for c in &s.costs {
        let _ = write!(out, "，{}", cost(c, "含估算"));
    }
    if s.unknown_cost > 0 {
        let _ = write!(out, "（{} 次不知道全部花费）", s.unknown_cost);
    }
    let _ = write!(
        out,
        "，输入 {}、输出 {} 词元",
        s.input_tokens, s.output_tokens
    );
    out
}

/// 谁用的，各多少。
pub fn used(u: &ModelUsage) -> String {
    if u.total.calls == 0 {
        return format!("最近 {} 天没有用过模型", u.days);
    }
    let mut out = format!("最近 {} 天一共 {}", u.days, spent(&u.total));
    for x in &u.used_by {
        let name = x.name.as_deref().map_or(kind(x.kind).into(), esc);
        let gone = if x.uninstalled { "（已卸载）" } else { "" };
        let _ = write!(out, "\n  {name}{gone}：{}", spent(&x.spent));
    }
    out
}

/// 每一次，一行一条。
pub fn calls(c: &ModelCalls) -> String {
    let one = |c: &ModelCall| {
        let status = match c.status {
            CallStatus::Running => "正在问",
            CallStatus::Done => "完成",
            CallStatus::Failed => "失败",
            CallStatus::Stopped => "停止了",
        };
        format!(
            "{}  {}  {}  {}  {status}",
            show::time(c.time),
            c.name.as_deref().map_or(kind(c.kind).into(), esc),
            c.model.as_deref().map_or("未知模型".into(), esc),
            (c.cost.as_ref()).map_or("不知道花费".into(), |c| cost(c, "估算")),
        )
    };
    c.calls.iter().map(one).collect::<Vec<_>>().join("\n")
}

fn usage(u: &Usage) -> String {
    if u.calls == 0 {
        return String::new();
    }
    let mut out = format!("；24 小时内 {} 次", u.calls);
    for c in &u.costs {
        let _ = write!(out, "，{}", cost(c, "含估算"));
    }
    if u.unknown_cost > 0 {
        let all = if u.costs.iter().any(|c| c.partial) {
            "全部"
        } else {
            ""
        };
        let _ = write!(out, "（{} 次不知道{all}花费）", u.unknown_cost);
    }
    if u.failed > 0 {
        let _ = write!(out, "，失败 {} 次", u.failed);
    }
    out
}

pub fn service(s: &ServiceInfo) -> String {
    let mut out = format!(
        "{}  {}，{}",
        esc(&s.id),
        esc(&s.service.title),
        esc(&s.service.base_url)
    );
    if s.local {
        out += "，在本机或本地网络";
    }
    let _ = write!(
        out,
        "；24 小时内最多 {} {}、{} 次{}",
        s.service.daily_cost,
        esc(&s.service.unit),
        s.service.daily_calls,
        usage(&s.usage)
    );
    for (model, p) in &s.service.prices {
        let _ = write!(
            out,
            "\n  单价（每百万词元）：{} 输入 {}、输出 {} {}",
            esc(model),
            p.input,
            p.output,
            esc(&s.service.unit)
        );
    }
    if let Some(p) = &s.problem {
        let _ = write!(out, "\n  用不了：{}", esc(p));
    }
    if let Some(n) = &s.notice {
        let _ = write!(out, "\n  注意：{}", esc(n));
    }
    out
}

fn config(c: &ConfigInfo) -> String {
    let p = &c.config.params;
    let mut out = format!(
        "{}  {}：{} 的 {}",
        esc(&c.id),
        esc(&c.config.title),
        esc(&c.config.service),
        esc(&c.config.model)
    );
    if let Some(e) = &p.effort {
        let _ = write!(out, "，思考强度 {}", esc(e));
    }
    if let Some(t) = p.temperature {
        let _ = write!(out, "，temperature {t}");
    }
    if let Some(t) = p.top_p {
        let _ = write!(out, "，top_p {t}");
    }
    for (k, v) in &p.other {
        let _ = write!(out, "，{} {}", esc(k), esc(&v.to_string()));
    }
    out + &usage(&c.usage)
}

pub fn all(m: &ModelsInfo) -> String {
    if m.services.is_empty() {
        return "还没有模型服务。添加：wishledger models add-service <接口地址>".into();
    }
    let mut out = String::from("模型服务\n");
    for s in &m.services {
        let _ = writeln!(out, "  {}", service(s).replace('\n', "\n  "));
    }
    out += "模型配置\n";
    if m.configs.is_empty() {
        out += "  还没有。先用 wishledger models list <模型服务> 看有哪些模型，再用 add 添加\n";
    }
    for c in &m.configs {
        let _ = writeln!(out, "  {}", config(c));
    }
    out += "用途\n";
    for u in &m.uses {
        let now = match u.config.as_deref() {
            None => "还没有模型".into(),
            Some(COMMAND) => "外部命令".into(),
            Some(c) => esc(c),
        };
        let own = match u.chosen {
            None if u.key != "default" => "（没有单独选）",
            _ => "",
        };
        let _ = writeln!(out, "  {}  {}：{now}{own}", esc(&u.key), esc(&u.title));
    }
    out
}

pub fn listed(m: &ListedModel) -> String {
    let mut out = esc(&m.id);
    if let Some(p) = m.price {
        let _ = write!(
            out,
            "  每百万词元 输入 {:.3}、输出 {:.3}",
            p.input, p.output
        );
    }
    if let Some(e) = m.efforts.as_ref().filter(|e| !e.is_empty()) {
        let _ = write!(out, "；思考强度 {}", esc(&e.join("、")));
    }
    match m.images {
        Some(true) => out += "；能看图片",
        Some(false) => out += "；看不了图片",
        None => {}
    }
    for h in &m.hints {
        let what = match h.kind {
            HintKind::Works => "我们试过，能写应用",
            HintKind::Poor => "我们试过，写不好",
            HintKind::Small => "可能写不下",
            HintKind::Expensive => "比较贵",
        };
        let _ = write!(out, "\n    {what}：{}", h.text);
    }
    out
}

pub fn tried(t: &ModelTried) -> String {
    let cost = (t.cost.as_ref()).map_or("花费不明".into(), |c| cost(c, "估算"));
    let seconds = t.ms as f64 / 1000.0;
    format!(
        "能用。{}，{seconds:.1} 秒，{cost}\n它说：{}",
        esc(&t.model),
        esc(&t.answer)
    )
}

/// 试问：先说明发给谁、大约多少，同意了才发；各套同时问，先答完的先显示。
pub fn compare(
    c: &Client,
    request: i64,
    configs: Vec<String>,
    changes: Params,
    yes: bool,
    json: bool,
) -> Result<(), String> {
    let i = match c.run(Command::TrialInfo { request })? {
        Response::TrialInfo(i) => i,
        _ => return Err(crate::UNEXPECTED.into()),
    };
    if let Some(p) = &i.problem {
        return Err(p.clone());
    }
    let all = info(c)?;
    let changes = params(changes)?;
    let changed = changes != ModelParams::default();
    let mut asks = vec![];
    let mut text = format!(
        "用请求 {request} 记下的同样的输入（约 {} 个词元）再问，只作比较：不重做应用后面的操作。发给：",
        i.tokens
    );
    for id in configs {
        let x =
            (all.configs.iter().find(|x| x.id == id)).ok_or(format!("没有这套模型配置：{id}"))?;
        let service = all.services.iter().find(|s| s.id == x.config.service);
        let _ = write!(
            text,
            "\n  {}：{}，模型 {}；",
            esc(&x.config.title),
            service.map_or(String::new(), |s| format!(
                "{}（{}）",
                esc(&s.service.title),
                esc(&s.service.base_url)
            )),
            esc(&x.config.model)
        );
        text += &match i.choices.iter().find(|y| y.config == id) {
            Some(y) if y.cost.is_some() => exact_cost(y.cost.as_ref().unwrap()),
            _ => "没有填单价，不知道要花多少".into(),
        };
        let mut p = x.config.params.clone();
        p.effort = changes.effort.clone().or(p.effort);
        p.temperature = changes.temperature.or(p.temperature);
        p.top_p = changes.top_p.or(p.top_p);
        p.other.extend(changes.other.clone());
        let choice = i.choices.iter().find(|y| y.config == id);
        let digest = choice.ok_or("模型配置里的模型服务不在了")?.digest.clone();
        asks.push((id, x.config.title.clone(), changed.then_some(p), digest));
    }
    text += "\n花费算进各个模型服务每天的上限。";
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(format!("{text}\n没有发出去：加上 --yes 才发"));
        }
        if !terminal::ask_yes(&show::clean(&text), "发出去吗？") {
            println!("没有发出去");
            return Ok(());
        }
    }
    if !json {
        println!("{}", show::clean(&answer(&i.original, true)));
    }
    cancel_on_ctrl_c(c, request)?;
    let (send, answers) = std::sync::mpsc::channel();
    let (mut done, mut failed) = (vec![], None);
    std::thread::scope(|s| {
        for (config, title, params, digest) in asks {
            let send = send.clone();
            s.spawn(move || {
                let r = c.run(Command::RunTrial {
                    request,
                    config,
                    params,
                    digest,
                });
                let _ = send.send((title, r));
            });
        }
        drop(send);
        // 一个失败不影响别的
        for (title, r) in answers {
            match r {
                Ok(Response::Trial(t)) if json => done.push(json!(t)),
                Ok(Response::Trial(t)) => println!("{}", show::clean(&answer(&t, false))),
                Ok(_) => failed = Some(crate::UNEXPECTED.to_string()),
                Err(e) => failed = Some(format!("{title}：{e}")),
            }
        }
    });
    if json {
        let text = serde_json::to_string_pretty(&done).map_err(|e| e.to_string())?;
        println!("{}", show::json_text(&text));
    }
    failed.map_or(Ok(()), Err)
}

/// 按一次 Ctrl-C 取消这个请求的试问，等它们停下；再按一次马上退出。
fn cancel_on_ctrl_c(c: &Client, request: i64) -> Result<(), String> {
    static STOP: AtomicBool = AtomicBool::new(false);
    let c = c.clone();
    ctrlc::set_handler(move || {
        if STOP.swap(true, Ordering::Relaxed) {
            std::process::exit(130);
        }
        eprintln!("正在停下；已经发出去的，对方可能照样收费。再按一次马上退出");
        let c = c.clone();
        // 刚好有还没登记的也要停，所以一直取消到程序结束
        std::thread::spawn(move || {
            loop {
                let _ = c.run(Command::CancelTrials { request });
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    })
    .map_err(|e| e.to_string())
}

fn adopt(c: &Client, request: i64, trial: i64, yes: bool) -> Result<Command, String> {
    let i = match c.run(Command::TrialInfo { request })? {
        Response::TrialInfo(i) => i,
        _ => return Err(crate::UNEXPECTED.into()),
    };
    let t = (i.trials.iter().find(|t| t.id == trial))
        .ok_or(format!("请求 {request} 最近的试问里没有 {trial}"))?;
    let a = (t.adopt.as_ref()).ok_or(
        "不能换用：没有答成、回答不符合要求的格式、内容已经删除，或那个用途、模型服务不在了",
    )?;
    if a.leaves_local && !yes {
        let text = format!(
            "现在这个用途的内容只留在本机或本地网络；换了之后会发给 {}",
            esc(&a.to)
        );
        if !std::io::stdin().is_terminal() {
            return Err(format!("{text}\n没有换：加上 --yes 才换"));
        }
        if !terminal::ask_yes(&text, "可以发出去吗？") {
            return Err("没有换".into());
        }
    }
    Ok(Command::UseTrial {
        trial,
        digest: a.digest.clone(),
    })
}

/// 试问前后都能看的：原来的回答、以前试过的、有哪些可以选。
pub fn trials(i: &TrialInfo) -> String {
    let mut out = answer(&i.original, true);
    for t in &i.trials {
        let _ = write!(out, "\n{}", answer(t, false));
    }
    if let Some(p) = &i.problem {
        let _ = write!(out, "\n现在不能试问：{}", esc(p));
        if i.turn_on {
            let app = esc(&i.app);
            let _ = write!(out, "\n打开：wishledger contents record on --app {app}");
        }
        return out;
    }
    let _ = write!(
        out,
        "\n可以用同样的输入（约 {} 个词元）再问：wishledger models compare {} <模型配置…>",
        i.tokens, i.request
    );
    for c in &i.choices {
        let cost = (c.cost.as_ref()).map_or("没有填单价".into(), exact_cost);
        let _ = write!(out, "\n  {}  {cost}", esc(&c.config));
    }
    if i.trials.iter().any(|t| t.adopt.is_some()) {
        let _ = write!(
            out,
            "\n以后就用试过的某一套：wishledger models adopt {} <试问编号>",
            i.request
        );
    }
    out
}

pub fn answer(t: &Trial, original: bool) -> String {
    let mut out = match (&t.with, original) {
        (_, true) => "原来的回答".into(),
        (Some(w), _) => {
            let mut s = format!("试问 {}：{}", t.id, esc(&w.title));
            if let Some(e) = &w.params.effort {
                let _ = write!(s, "，思考强度 {}", esc(e));
            }
            if let Some(n) = w.params.temperature {
                let _ = write!(s, "，temperature {n}");
            }
            if t.changed {
                s += "（临时改了参数）";
            }
            s
        }
        _ => format!("试问 {}", t.id),
    };
    if let Some(m) = &t.model {
        let _ = write!(out, "，{}", esc(m));
    }
    if let Some(s) = &t.service {
        let _ = write!(out, "，发给 {}", esc(s));
    }
    let money = (t.cost.as_ref()).map_or("花费不明".into(), exact_cost);
    let _ = write!(out, "；{:.1} 秒", t.ms as f64 / 1000.0);
    if t.input_tokens + t.output_tokens > 0 {
        let (i, o) = (t.input_tokens, t.output_tokens);
        let _ = write!(out, "，输入 {i}、输出 {o} 个词元");
    }
    let _ = write!(out, "，{money}");
    match t.format {
        Some(true) => out += "，符合要求的格式",
        Some(false) => out += "，不符合要求的格式",
        None => {}
    }
    if t.adopt.as_ref().is_some_and(|a| a.current) {
        out += "，现在用的";
    }
    match &t.error {
        // 说明里写了是没有答成，还是你取消了
        Some(e) => {
            let _ = write!(out, "\n  {}", esc(e));
        }
        None if t.failed => out += "\n  没有答成",
        None => {}
    }
    if let Some(s) = &t.text {
        out += &block(s);
    }
    if let Some(m) = &t.missing {
        let _ = write!(out, "\n  {}", esc(m));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_costs_can_be_compared() {
        for (amount, text) in [
            (0.0, "0 美元"),
            (0.0000314, "约 0.000031 美元"),
            (0.0123, "约 0.012 美元"),
            (1.25, "约 1.2 美元"),
            (340.4, "约 340 美元"),
        ] {
            assert_eq!(exact_cost(&Cost::usd(amount)), text);
        }
    }
}
