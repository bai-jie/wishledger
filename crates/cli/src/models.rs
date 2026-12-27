//! `wishledger models`：模型服务、模型配置，和各用途用哪套。

use std::fmt::Write;

use clap::Subcommand;
use serde_json::{Map, Value};
use wishledger_core::{
    command::{Command, ModelTried, Response},
    models::{
        COMMAND, ConfigInfo, ListedModel, ModelConfig, ModelParams, ModelsInfo, ServiceInfo, Usage,
    },
    secrets::SecretValue,
};

use crate::{Client, show::esc, terminal};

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
        /// 24 小时内最多花多少美元
        #[arg(long, default_value_t = 1.0)]
        daily_cost: f64,
        /// 24 小时内最多请求几次
        #[arg(long, default_value_t = 1000)]
        daily_calls: u32,
    },
    /// 修改模型服务的花费和次数上限
    Limit {
        service: String,
        #[arg(long)]
        daily_cost: Option<f64>,
        #[arg(long)]
        daily_calls: Option<u32>,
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
    /// 选一个用途用哪套配置：default、wish、approval、app:应用 或 app:应用/用途
    Use {
        what: String,
        /// 不写则跟着上一级；许愿和审批可以写 command，用外部命令
        config: Option<String>,
    },
    /// 真的问一句，看能不能用；会花一点钱
    Try { config: String },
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
                        daily_cost_usd: daily_cost,
                        daily_calls,
                    },
                    key,
                }
            }
            Self::Limit {
                service,
                daily_cost,
                daily_calls,
            } => {
                let all = info(c)?.services;
                let old = all.into_iter().find(|s| s.id == service);
                let mut s = old.ok_or("没有这个模型服务")?.service;
                s.daily_cost_usd = daily_cost.unwrap_or(s.daily_cost_usd);
                s.daily_calls = daily_calls.unwrap_or(s.daily_calls);
                Command::SetModelService {
                    id: Some(service),
                    service: s,
                    key: None,
                }
            }
            Self::RemoveService { service } => Command::RemoveModelService { id: service },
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

fn usage(u: &Usage) -> String {
    if u.calls == 0 {
        return String::new();
    }
    let cost = match u.cost_usd {
        c if c > 0.0 && c < 0.001 => "不到 0.001".into(),
        c => format!("约 {c:.3}"),
    };
    let mut out = format!("；24 小时内 {} 次，{cost} 美元", u.calls);
    if u.unknown_cost > 0 {
        let _ = write!(out, "（{} 次不知道花费）", u.unknown_cost);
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
        "；24 小时内最多 {} 美元、{} 次{}",
        s.service.daily_cost_usd,
        s.service.daily_calls,
        usage(&s.usage)
    );
    if let Some(p) = &s.problem {
        let _ = write!(out, "\n  用不了：{}", esc(p));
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
    if let Some((i, o)) = m.price {
        let _ = write!(out, "  每百万词元 输入 {i:.3}、输出 {o:.3} 美元");
    }
    if let Some(e) = m.efforts.as_ref().filter(|e| !e.is_empty()) {
        let _ = write!(out, "；思考强度 {}", esc(&e.join("、")));
    }
    out
}

pub fn tried(t: &ModelTried) -> String {
    let cost = match t.cost_usd {
        Some(c) => format!("{c:.6} 美元"),
        None => "花费不明".into(),
    };
    let seconds = t.ms as f64 / 1000.0;
    format!(
        "能用。{}，{seconds:.1} 秒，{cost}\n它说：{}",
        esc(&t.model),
        esc(&t.answer)
    )
}
