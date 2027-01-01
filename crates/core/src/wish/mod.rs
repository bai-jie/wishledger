//! 许愿：用户描述需求，模型生成清单、代码和例子；检查不通过就把问题交给模型改，次数和费用有上限；
//! 通过后安装为待启用版本。确认权限、预演、确认计划仍然都要用户自己来，这里一步也不代做。
//!
//! 模型的输出完全不可信：只当数据解析，和手写的应用走同样的检查，另加几条更严的（`review_output`）。
//! 在后台线程里进行，状态存在 `wishes` 表，每一步记进账本（记录类型 `wish`）。

mod agent;
pub(crate) mod draft;
pub mod fix;
mod guide;
pub(crate) mod prompt;
mod repair;
pub mod talk;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    agent::is_system_dir,
    bounds::check_value,
    capability::{SEND, ScopeKind, permission_scope, to_value},
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_file::Catalog,
    core::{Core, json_column},
    examples::ExampleResult,
    ledger::{DbResult, NewRecord, RecordType, append},
    llm::{self, LlmUse},
    manifest::{Example, Manifest, Package, PermissionSpec, ScopeItem},
    model_call::Question,
    model_usage::{ByCommand, Source},
    models::{Chosen, Cost, Model, USD, WISH, add_cost},
    news::SYSTEM,
    sandbox::Stop,
    system::Checked,
    text::clip,
};

use fix::{FixResult, WishFix};
use prompt::{Feedback, Outcome, Output};

const MAX_TEXT: usize = 10_000;
/// 模型一次最多写几个例子。
const MAX_EXAMPLES: usize = 20;
/// 一次许愿里用户最多说几次话。
const MAX_MESSAGES: usize = 20;
/// 外部命令的标准输出最多多少字节。
const MAX_OUTPUT: usize = 2 << 20;
/// 交还给模型的问题最多多少字。
const MAX_FEEDBACK: usize = 20_000;
/// 交还给模型的它自己的输出最多多少字；提示词一共最多多少字节。
const MAX_RETURNED: usize = 150_000;
const MAX_PROMPT: usize = 600_000;
/// 打算最多多长：做成什么样，其余每句，最多列几样猜的。
const MAX_PLAN_WHAT: usize = 300;
const MAX_PLAN_LINE: usize = 120;
const MAX_GUESSES: usize = 5;
const MAX_SKETCH: usize = 6;
const MAX_SKETCH_NAME: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WishStatus {
    /// 正在进行，看 `stage`
    Working,
    /// 模型有问题要问用户，用 `ReplyWish` 回答
    Question,
    /// 模型说做不到，原因在最后一条 `messages`
    Impossible,
    /// 出错，或一直没有通过检查；原因在 `error`
    Failed,
    Cancelled,
    /// 已安装为待启用版本，见 `result`
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WishStage {
    /// 等模型写
    Writing,
    /// 检查类型、跑例子
    Checking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    User,
    Llm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Message {
    pub by: Speaker,
    pub text: String,
    pub time: i64,
}

/// 模型写了一次，和检查结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WishCall {
    pub time: i64,
    /// 用的模型；对方没有说则为空
    pub model: Option<String>,
    /// 花费；不知道时为空
    pub cost: Option<Cost>,
    /// 对方的对话编号
    pub conversation: Option<String>,
    /// 检查出的问题；为空表示没有问题
    pub problems: Vec<String>,
}

/// 修改应用时，新版本和旧版本的例子的差别。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExampleChange {
    pub name: String,
    /// 没有表示是新增的
    pub before: Option<Example>,
    /// 没有表示去掉了
    pub after: Option<Example>,
    /// 用新代码跑旧例子的结果：不通过说明应用对同样的输入做法变了
    pub old_result: Option<ExampleResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WishResult {
    pub app: String,
    pub version: u32,
    pub examples: Vec<ExampleResult>,
    /// 改了或去掉了旧例子的排在前面，要单独给用户看
    pub example_changes: Vec<ExampleChange>,
    /// 修一次失败的运行时：怎样证明修好了，权限有没有变大
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<FixResult>,
}

/// 一次许愿。`id` 是那条用户命令在账本里的编号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Wish {
    pub id: i64,
    pub status: WishStatus,
    /// 只在进行中有
    pub stage: Option<WishStage>,
    /// 要修改的应用和它原来的版本；没有表示新做一个
    pub base: Option<WishBase>,
    /// 修的是哪次运行；没有表示不是在修
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<WishFix>,
    /// 用户和模型说过的话。模型的话只供参考，不是事实
    pub messages: Vec<Message>,
    pub calls: Vec<WishCall>,
    /// 总花费，每种单位一项。外部命令不知道花了多少时（超时、取消、没有报告）按命令里写的单次上限算
    pub costs: Vec<Cost>,
    pub result: Option<WishResult>,
    pub error: Option<String>,
    pub started: i64,
    pub updated: i64,
    /// 说过的话、检查结果等内容已由用户删除
    pub erased: bool,
    /// 它修改或做出来的应用后来卸载了；现在就算有同名的，也不是那一个
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uninstalled: bool,
    /// 不能再回答、不能接着做的原因，如应用换了版本。读的时候算出来，不存
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<String>,
    /// 停下时写到一半的还留着：一句话说写了多少，接着做用不用得上。读的时候算出来，不存
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
    /// 花到了上限，用户再给一份（`MoreForWish`）才能接着做。读的时候算出来，不存
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<WishOver>,
    /// 模型写之前说的打算，最后说的那一份。看一次许愿时从账本里读，不存；列出许愿时没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<WishPlan>,
}

/// 打算：模型写代码之前说的。只给用户看，不是权限，不作任何依据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WishPlan {
    /// 做成什么样
    pub what: String,
    /// 什么时候运行；没有说则为空
    pub when: String,
    /// 它猜的几样
    pub guesses: Vec<String>,
    /// 草样：界面上有哪几块，照次序；没有界面、没有说的是空的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sketch: Vec<SketchPart>,
}

/// 草样里的一块。只有种类和名称，由系统画成灰色的轮廓，不运行任何东西。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SketchPart {
    pub kind: SketchKind,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SketchKind {
    /// 大数字
    Number,
    Button,
    List,
    Input,
    Chart,
    Calendar,
    Text,
}

impl WishPlan {
    /// 模型写的，不可信，也可能还没写完：不是文字的不要，太长、太多的截短。什么也没说则为空。
    pub(crate) fn read(v: &Value) -> Option<Self> {
        let line = |v: &Value, max| {
            let words: Vec<_> = v.as_str().unwrap_or_default().split_whitespace().collect();
            clip(&words.join(" "), max)
        };
        let guesses = v["guesses"].as_array().map_or(&[][..], Vec::as_slice);
        let sketch = v["sketch"].as_array().map_or(&[][..], Vec::as_slice);
        // 认不出的种类跳过；正写到一半的那块也是
        let part = |p: &Value| {
            Some(SketchPart {
                kind: SketchKind::deserialize(&p["kind"]).ok()?,
                name: line(&p["name"], MAX_SKETCH_NAME),
            })
        };
        let p = Self {
            what: line(&v["what"], MAX_PLAN_WHAT),
            when: line(&v["when"], MAX_PLAN_LINE),
            guesses: (guesses.iter().map(|g| line(g, MAX_PLAN_LINE)))
                .filter(|g| !g.is_empty())
                .take(MAX_GUESSES)
                .collect(),
            sketch: sketch.iter().filter_map(part).take(MAX_SKETCH).collect(),
        };
        (!p.what.is_empty()).then_some(p)
    }
}

/// 一次许愿花到了上限。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WishOver {
    /// 已经花了多少，美元
    pub spent: f64,
    /// 再给一份是多少，美元
    pub add: f64,
    /// 已经给过几份。点的时候要带上：不一样就是别处已经点过，不再加
    pub times: u32,
}

impl Wish {
    /// 修一次运行，连同用户补充说明后接着来的，写得太多了。
    fn too_many(&self) -> Option<String> {
        let n = self.calls.len();
        (self.fix.is_some() && n >= fix::MAX_CALLS).then(|| {
            format!(
                "为这次运行已经写了 {n} 次还没有修好，不再接着花钱。可以换回以前能用的版本，\
                 或对这个应用重新许愿，换个说法讲清楚要什么"
            )
        })
    }

    fn spend(&mut self, c: Option<Cost>) {
        if let Some(c) = c.filter(|c| c.amount > 0.0) {
            add_cost(&mut self.costs, c);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WishBase {
    pub app: String,
    pub version: u32,
}

impl Wish {
    /// 只留下不是内容的：状态、时间、用的模型、花费、做出了哪个应用的哪个版本。
    pub(crate) fn without_contents(self) -> Self {
        Self {
            messages: vec![],
            calls: (self.calls.into_iter())
                .map(|c| WishCall {
                    conversation: None,
                    problems: vec![],
                    ..c
                })
                .collect(),
            result: self.result.map(|r| WishResult {
                examples: vec![],
                example_changes: vec![],
                fix: None,
                ..r
            }),
            fix: self.fix.map(|f| WishFix {
                digest: String::new(),
                ..f
            }),
            error: None,
            erased: true,
            ..self
        }
    }
}

/// 许愿之前要告诉用户的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WishNotice {
    pub text: String,
    /// 交给谁：模型服务的网站，或外部命令的程序。同意时要带上，换了要重新同意
    pub to: String,
    pub accepted: bool,
    /// 还不能许愿：没有设置模型，默认的外部命令也没有装
    pub no_model: bool,
    /// 记录发给模型的完整内容
    #[serde(default)]
    pub records_input: bool,
    /// 怎样交给它，如“发给模型服务……”
    #[serde(skip)]
    pub who: String,
}

const RUNNING: u8 = 0;
const CANCELLED: u8 = 1;
/// 正在安装或已经结束，不能再取消
const INSTALLING: u8 = 2;

/// 进行中的许愿。
#[derive(Default)]
pub struct Running(pub(crate) Mutex<HashMap<i64, Arc<AtomicU8>>>);

/// 设置表里记着用户同意过哪个程序。
pub(crate) const ACCEPTED: &str = "wish_accepted";

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}
fn invalid(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::Invalid, m)
}
fn not_ready(m: impl Into<String>) -> CommandError {
    error(CommandErrorCode::NotReady, m)
}

/// 一次写和检查之后怎样。
enum Next {
    Say(WishStatus, String),
    Ready(Box<Ready>),
    Fix(Feedback),
    /// 通过了检查，但没有证明修好了：请它再写一次，不行就用这个
    Unproven(Box<Ready>, Feedback),
}

/// 没有做成。
struct Quit {
    reason: String,
    /// 模型写过但没写对，算修过一次；系统退出、模型服务不回答等不算
    tried: bool,
}

impl From<String> for Quit {
    fn from(reason: String) -> Self {
        Self {
            reason,
            tried: false,
        }
    }
}

impl From<&str> for Quit {
    fn from(reason: &str) -> Self {
        reason.to_string().into()
    }
}

/// 通过了检查，可以安装。
struct Ready {
    package: Package,
    checked: Checked,
    example_changes: Vec<ExampleChange>,
    fix: Option<FixResult>,
    message: String,
}

impl Core {
    pub fn wish_notice(&self) -> DbResult<WishNotice> {
        self.wish_notice_for(&self.model_for_system(LlmUse::Wish)?)
    }

    fn wish_notice_for(&self, chosen: &Chosen) -> DbResult<WishNotice> {
        let to = chosen.to();
        let (who, no_model) = match chosen {
            Chosen::Model(m) => {
                let site = &to;
                let who = match &m.service {
                    Some(s) => format!("发给{}", s.spoken(site)),
                    None => "发给已经不在的模型服务".into(),
                };
                (who, false)
            }
            Chosen::Command(_) => {
                let program = &to;
                let found = self
                    .with_llm_place(|p| llm::find_program(program, &[], p).is_ok())
                    .unwrap_or(false);
                let own = self.config::<Value>(LlmUse::Wish.key())?.is_some();
                let who = format!("交给外部命令 {program}，通常会发到云端的模型，可能产生费用");
                (who, !own && !found)
            }
        };
        let accepted: Option<String> = self.config(ACCEPTED)?;
        Ok(WishNotice {
            text: format!(
                "许愿时，你写的需求会{who}；\
                 修改应用时还会发送它的清单、源码和例子。\
                 不会发送：设置里填的值、文件、历史记录、其他应用；只有让它修一次运行时，\
                 才会带上那次运行里的东西，每次都先列给你看。需求里请不要写密码等隐私。"
            ),
            who,
            accepted: accepted.as_ref() == Some(&to),
            to,
            no_model,
            records_input: self.records_input(None)?,
        })
    }

    pub fn accept_wish_notice(&self, to: &str) -> CommandResult<()> {
        if self.wish_notice()?.to != to {
            return Err(error(
                CommandErrorCode::Stale,
                "许愿用的模型变了，请重新看一遍说明",
            ));
        }
        self.set_config(ACCEPTED, Some(json!(to)))?;
        Ok(())
    }

    pub fn wish(&self, id: i64) -> CommandResult<Wish> {
        let mut w = self
            .find_wish(id)?
            .ok_or_else(|| error(CommandErrorCode::NotFound, "没有这次许愿"))?;
        self.look_again(&mut w);
        w.plan = self.plan_of(&w)?;
        Ok(w)
    }

    /// 账本里最后说的打算；内容删了就没有了。
    fn plan_of(&self, w: &Wish) -> DbResult<Option<WishPlan>> {
        let said = self.store.records(
            "parent_id = ?1 AND type = 'wish' AND json_extract(body, '$.step') = 'plan'
             ORDER BY id DESC LIMIT 1",
            [w.id],
        )?;
        Ok(said.first().and_then(|r| WishPlan::read(&r.body["plan"])))
    }

    /// 填上不存、每次现算的：接不接得下去、花到上限没有、草稿还在不在。
    fn look_again(&self, w: &mut Wish) {
        w.stuck = self.stuck(w);
        w.kept = self.kept(w);
        let stopped = !matches!(w.status, WishStatus::Working | WishStatus::Installed);
        let open = stopped && !w.erased && !w.uninstalled && w.stuck.is_none();
        w.over = open.then(|| self.over(w)).flatten();
    }

    /// 停下来的许愿为什么接不下去：发给模型也用不上，先说清楚，不白花钱。
    fn stuck(&self, w: &Wish) -> Option<String> {
        let done = matches!(w.status, WishStatus::Working | WishStatus::Installed);
        if done || w.erased || w.uninstalled {
            return None;
        }
        self.ended(w).or_else(|| self.same_base(w).err())
    }

    /// 再给钱也不接着做了：说得太多，或为一次运行写得太多。
    fn ended(&self, w: &Wish) -> Option<String> {
        let said = w.messages.iter().filter(|m| m.by == Speaker::User).count();
        if said >= MAX_MESSAGES {
            return Some("这次许愿说得太多了，请重新许愿".into());
        }
        w.too_many()
    }

    /// 用户只是再说一句，也不会再发给模型了。
    fn used_up(&self, w: &Wish) -> Option<String> {
        self.ended(w).or_else(|| self.spent_out(w))
    }

    /// 给过几份，和现在的上限（美元）。没有给过就是平常的上限。
    fn budget(&self, wish: i64) -> (u32, f64) {
        let usual = self.limits().wish_cost_usd;
        let given = self.store.tx(|tx| {
            tx.query_row(
                "SELECT times, most FROM wish_more WHERE wish = ?1",
                [wish],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        });
        // 读不出来就当没有给过，不多花
        given.ok().flatten().unwrap_or((0, usual))
    }

    fn over(&self, w: &Wish) -> Option<WishOver> {
        // 别的单位没法和美元比：靠次数，和模型服务自己的上限
        let spent = (w.costs.iter().find(|c| c.unit == USD)).map_or(0.0, |c| c.amount);
        let add = self.limits().wish_cost_usd;
        if spent < add {
            return None;
        }
        let (times, most) = self.budget(w.id);
        (spent >= most).then_some(WishOver { spent, add, times })
    }

    /// 花费到了这次许愿的上限，或为一次运行写得太多。
    fn spent_out(&self, w: &Wish) -> Option<String> {
        match self.over(w) {
            Some(o) => Some(format!(
                "这次许愿已经花了约 {:.2} 美元，到了上限。再给 {} 美元才能接着做，也可以重新许愿",
                o.spent, o.add
            )),
            None => w.too_many(),
        }
    }

    pub(crate) fn find_wish(&self, id: i64) -> DbResult<Option<Wish>> {
        self.store.tx(|tx| {
            tx.query_row("SELECT body FROM wishes WHERE id = ?1", [id], |r| {
                json_column(&r.get::<_, String>(0)?)
            })
            .optional()
        })
    }

    pub fn list_wishes(&self, limit: usize) -> DbResult<Vec<Wish>> {
        let mut all: Vec<Wish> = self.store.tx(|tx| {
            tx.prepare("SELECT body FROM wishes ORDER BY id DESC LIMIT ?1")?
                .query_map([limit as i64], |r| json_column(&r.get::<_, String>(0)?))?
                .collect()
        })?;
        for w in &mut all {
            self.look_again(w);
        }
        Ok(all)
    }

    /// 哪次许愿生成了这个版本。
    pub fn wish_of(&self, app: &str, version: u32) -> DbResult<Option<i64>> {
        self.store.tx(|tx| {
            tx.query_row(
                "SELECT id FROM wishes WHERE json_extract(body, '$.result.app') = ?1
                   AND json_extract(body, '$.result.version') = ?2
                   AND json_extract(body, '$.uninstalled') IS NULL",
                params![app, version],
                |r| r.get(0),
            )
            .optional()
        })
    }

    fn save_wish(&self, w: &mut Wish) -> DbResult<()> {
        self.save_wish_and(w, |_, _| Ok(()))
    }

    /// `also` 在同一个事务里做；给它的是现在的时间。
    fn save_wish_and(
        &self,
        w: &mut Wish,
        also: impl Fn(&Transaction, i64) -> DbResult<()>,
    ) -> DbResult<()> {
        self.progress.wish(w);
        w.updated = self.now();
        (w.stuck, w.kept, w.over, w.plan) = (None, None, None, None);
        self.store.tx(|tx| {
            also(tx, w.updated)?;
            put(tx, w)
        })
    }

    fn record_wish(&self, id: i64, step: &str, body: Value) -> DbResult<()> {
        self.append(record(id, step, body)).map(|_| ())
    }

    pub fn start_wish(&self, id: i64, text: String, app: Option<String>) -> CommandResult<Wish> {
        // 从看应用在不在，到存下这次许愿，中间不能卸载它
        let mut running = self.wishes.0.lock().unwrap();
        let base = match app {
            None => None,
            Some(app) => {
                let version = self.target(&self.known(&app)?)?.0.version;
                Some(WishBase { app, version })
            }
        };
        let w = self.new_wish(id, base);
        if text.trim().is_empty() {
            return Err(invalid("要写明想要什么"));
        }
        self.go_on(&mut running, w, text, None)
    }

    fn new_wish(&self, id: i64, base: Option<WishBase>) -> Wish {
        let now = self.now();
        Wish {
            id,
            status: WishStatus::Working,
            stage: None,
            base,
            fix: None,
            messages: vec![],
            calls: vec![],
            costs: vec![],
            result: None,
            error: None,
            started: now,
            updated: now,
            erased: false,
            uninstalled: false,
            stuck: None,
            kept: None,
            over: None,
            plan: None,
        }
    }

    pub fn reply_wish(&self, id: i64, text: String) -> CommandResult<Wish> {
        self.carry_on(id, text, None)
    }

    /// 用户点了“再给 1 美元，接着做”。`times`：他看到的已经给过几份，一样才加，点几次都只加一份。
    pub fn more_for_wish(&self, id: i64, times: u32, text: String) -> CommandResult<Wish> {
        self.carry_on(id, text, Some(times))
    }

    fn carry_on(&self, id: i64, text: String, more: Option<u32>) -> CommandResult<Wish> {
        // 拿着锁，两个答复不会都算数
        let mut running = self.wishes.0.lock().unwrap();
        let w = self.wish(id)?;
        if w.uninstalled {
            return Err(not_ready("那个应用已经卸载，接不下去了，请重新许愿"));
        }
        if let Some(b) = &w.base {
            self.known(&b.app)?;
        }
        if w.erased {
            return Err(not_ready("它的内容已由你删除，接不下去了，请重新许愿"));
        }
        match w.status {
            WishStatus::Working => return Err(not_ready("正在进行，做完才能再说")),
            WishStatus::Installed => {
                return Err(not_ready("已经做好了；想改的话对这个应用再许愿"));
            }
            WishStatus::Question if text.trim().is_empty() => {
                return Err(invalid("回答不能为空"));
            }
            _ => {}
        }
        if let Some(why) = w.stuck {
            return Err(not_ready(why));
        }
        match (&w.over, more) {
            (None, None) => {}
            (Some(o), Some(times)) if o.times == times => {}
            (Some(_), None) => return Err(not_ready(self.spent_out(&w).unwrap_or_default())),
            (_, Some(_)) => {
                return Err(error(
                    CommandErrorCode::Stale,
                    "没有再加：别处已经加过，或还没有花到上限。请重新看一遍",
                ));
            }
        }
        let more = more.and(w.over.clone());
        self.go_on(&mut running, w, text, more)
    }

    /// 加上用户说的话，在后台开始。`more`：用户刚点了再给一份；开始不了就不加。
    fn go_on(
        &self,
        running: &mut HashMap<i64, Arc<AtomicU8>>,
        mut w: Wish,
        text: String,
        more: Option<WishOver>,
    ) -> CommandResult<Wish> {
        if text.chars().count() > MAX_TEXT {
            return Err(invalid(format!("太长了，最多 {MAX_TEXT} 个字")));
        }
        let notice = self.wish_notice()?;
        if notice.no_model {
            return Err(not_ready("还没有设置模型：先添加模型服务和模型"));
        }
        if !notice.accepted {
            return Err(not_ready(
                "先看许愿的说明并同意：需求会发给模型，可能在云端",
            ));
        }
        if self.is_closing() {
            return Err(not_ready("系统正在退出"));
        }
        if running.len() >= self.limits().wishes {
            return Err(not_ready(format!(
                "已有 {} 次许愿正在进行，等它们做完或取消",
                running.len()
            )));
        }
        if !text.trim().is_empty() {
            w.messages.push(Message {
                by: Speaker::User,
                text,
                time: self.now(),
            });
        }
        w.status = WishStatus::Working;
        w.stage = Some(WishStage::Writing);
        w.error = None;
        let id = w.id;
        // 加了多少、账本里的一条、开始做，一起存：不会只加了没有开始，也不会加两次
        self.save_wish_and(&mut w, |tx, now| {
            let Some(o) = &more else { return Ok(()) };
            // 从现在花了的算起，最后一轮超出的不占这一份
            let most = o.spent + o.add;
            tx.execute(
                "INSERT OR REPLACE INTO wish_more(wish, times, most) VALUES(?1, ?2, ?3)",
                params![id, o.times + 1, most],
            )?;
            let body = json!({"added": o.add, "spent": o.spent, "most": most});
            append(tx, now, record(id, "more", body)).map(|_| ())
        })?;
        let flag = Arc::new(AtomicU8::new(RUNNING));
        running.insert(w.id, flag.clone());
        let started = w.clone();
        self.spawn(move |c| {
            // 不管怎样结束都要让出位置；只让出自己的，那里可能已经是用户补充说明后新的一轮
            struct Done<'a>(&'a Core, i64, &'a Arc<AtomicU8>);
            impl Drop for Done<'_> {
                fn drop(&mut self) {
                    let mut running = self.0.wishes.0.lock().unwrap_or_else(|e| e.into_inner());
                    if running.get(&self.1).is_some_and(|f| Arc::ptr_eq(f, self.2)) {
                        running.remove(&self.1);
                    }
                }
            }
            let done = Done(c, w.id, &flag);
            let tried = match c.work(&mut w, &flag) {
                Ok(()) => w.status == WishStatus::Impossible,
                Err(e) => {
                    w.status = WishStatus::Failed;
                    w.error = Some(e.reason);
                    e.tried
                }
            };
            // 从这里起不能再取消。拿着锁存最终状态并让出位置，中间插不进新的一轮
            let mut running = c.wishes.0.lock().unwrap_or_else(|e| e.into_inner());
            let last = flag.swap(INSTALLING, Ordering::Relaxed);
            if last == CANCELLED {
                w.status = WishStatus::Cancelled;
                w.error = None;
            } else if let Some(f) = w.fix.as_mut().filter(|_| tried) {
                f.tried = true;
            }
            w.stage = None;
            if w.status == WishStatus::Installed {
                // 装上的时候一起存好了；再存一次可能盖掉别人刚改的，如应用卸载了
                c.progress.wish(&w);
            } else {
                let end = json!({"status": w.status, "error": w.error});
                let saved = c
                    .record_wish(w.id, "end", end)
                    .and_then(|_| c.save_wish(&mut w));
                if let Err(e) = saved {
                    eprintln!("账本出错：{e}");
                }
            }
            running.remove(&w.id);
            if w.status == WishStatus::Installed {
                c.go_on_waiting(&mut running, &w);
            }
            drop(running);
            drop(done);
            let title = match w.status {
                WishStatus::Installed => "应用做好了，等你确认权限",
                WishStatus::Question => "许愿：有个问题要问你",
                WishStatus::Impossible => "许愿：做不到",
                WishStatus::Failed => "许愿没有成功",
                _ => return,
            };
            let said = w.messages.last().map(|m| format!("模型说：{}", m.text));
            let body = w.error.clone().or(said).unwrap_or_default();
            let page = format!("wish/{}", w.id);
            c.notify(SYSTEM, title, &clip(&body, 200), &page);
        });
        Ok(started)
    }

    pub fn cancel_wish(&self, id: i64) -> CommandResult<Wish> {
        let running = self.wishes.0.lock().unwrap();
        let mut w = self.wish(id)?;
        if let Some(flag) = running.get(&id) {
            let r = flag.compare_exchange(RUNNING, CANCELLED, Ordering::Relaxed, Ordering::Relaxed);
            return match r {
                Err(INSTALLING) => Err(not_ready(
                    "刚好做完了，请重新查看；不想要就放弃待启用的版本",
                )),
                // 后台很快会停下并记账
                _ => {
                    w.status = WishStatus::Cancelled;
                    w.stage = None;
                    Ok(w)
                }
            };
        }
        match w.status {
            WishStatus::Installed => {
                return Err(not_ready("已经做好了；不想要就放弃待启用的版本"));
            }
            WishStatus::Cancelled => return Ok(w),
            _ => {}
        }
        w.status = WishStatus::Cancelled;
        w.error = None;
        self.record_wish(id, "end", json!({"status": w.status}))?;
        self.save_wish(&mut w)?;
        Ok(w)
    }

    /// 上次退出时没做完的。
    pub(crate) fn interrupt_wishes(&self) -> DbResult<()> {
        let open: Vec<Wish> = self.store.tx(|tx| {
            tx.prepare("SELECT body FROM wishes WHERE json_extract(body, '$.status') = 'working'")?
                .query_map([], |r| json_column(&r.get::<_, String>(0)?))?
                .collect()
        })?;
        for mut w in open {
            w.status = WishStatus::Failed;
            w.stage = None;
            w.error = Some("系统中途退出，没有做完。你说的话都在，可以再试一次".into());
            self.record_wish(w.id, "end", json!({"status": w.status, "error": w.error}))?;
            self.save_wish(&mut w)?;
        }
        Ok(())
    }

    fn work(&self, w: &mut Wish, flag: &AtomicU8) -> Result<(), Quit> {
        // 通过了检查，只是没有证明修好了的
        let mut unproven = None;
        let ready = match (self.write(w, flag, &mut unproven), unproven) {
            (Ok(Some(r)), _) => r,
            (Err(q), Some(r)) if q.tried => r,
            (Ok(None), Some(r)) if w.status == WishStatus::Impossible => {
                w.messages.pop();
                r
            }
            (Ok(None), _) => return Ok(()),
            (Err(q), _) => return Err(q),
        };
        if flag
            .compare_exchange(RUNNING, INSTALLING, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return Err("你取消了这次许愿".into());
        }
        self.same_base(w)?;
        let m = &ready.package.manifest;
        let (app, version) = (m.id.clone(), m.version);
        let installed = json!({"app": app, "version": version});
        let mut done = w.clone();
        done.messages.push(self.llm_says(ready.message));
        done.result = Some(WishResult {
            app,
            version,
            examples: ready.checked.examples.clone(),
            example_changes: ready.example_changes,
            fix: ready.fix,
        });
        (done.status, done.stage) = (WishStatus::Installed, None);
        if let Some(f) = &mut done.fix {
            f.tried = true;
        }
        done.updated = self.now();
        // 和装上一起存：这时系统中途退出，也不会说没有做完、让用户再花一次钱
        self.install_checked(ready.package, ready.checked, None, |tx| {
            let end = json!({"status": done.status, "error": done.error});
            for (step, body) in [("installed", installed), ("end", end)] {
                append(tx, done.updated, record(done.id, step, body))?;
            }
            draft::remove(tx, done.id)?;
            put(tx, &done)
        })
        .map_err(|e| e.message)?;
        self.fault_point("wish_installed");
        *w = done;
        Ok(())
    }

    /// 写到通过检查为止；没有写应用，只说了话的返回空。
    fn write(
        &self,
        w: &mut Wish,
        flag: &AtomicU8,
        unproven: &mut Option<Box<Ready>>,
    ) -> Result<Option<Box<Ready>>, Quit> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let stopped = || {
            if flag.load(Ordering::Relaxed) == CANCELLED {
                Some("你取消了这次许愿".to_string())
            } else {
                self.closing_reason()
            }
        };
        let base = match &w.base {
            None => None,
            Some(b) => {
                let p = self.package(&b.app, b.version).map_err(db)?;
                Some(p.ok_or("要修改的版本不在了")?.0)
            }
        };
        let limits = self.limits();
        let mut feedback: Option<Feedback> = None;
        if self.by_tools(w).map_err(db)?
            && let Some(ended) = self.write_by_agent(w, base.as_ref(), &stopped)?
        {
            return Ok(ended);
        }
        // 整份写的退路。只有三种情况：修一次运行，用外部命令写，或模型用不了工具
        // （刚看出来的，已经花的算在一起）
        for n in 1..=limits.wish_calls {
            // 用户补充说明后接着来的，也从一开始数起
            if let Some(why) = self.spent_out(w) {
                return Err(wrong(why + &last_problems(&feedback)));
            }
            // 换了版本的话，写出来也装不上
            self.same_base(w)?;
            w.stage = Some(WishStage::Writing);
            self.save_wish(w).map_err(db)?;
            let r = match self.write_once(w, base.as_ref(), feedback.as_ref(), &stopped) {
                Ok(r) => r,
                // 这一轮还没有写过的不算
                Err(q) => {
                    return Err(Quit {
                        tried: q.tried && n > 1 && stopped().is_none(),
                        ..q
                    });
                }
            };
            let raw = match &r.output {
                Ok(v) => v.clone(),
                Err(e) => json!(r.text.as_ref().unwrap_or(e)),
            };
            w.stage = Some(WishStage::Checking);
            self.save_wish(w).map_err(db)?;
            let bad = |problems| {
                Next::Fix(Feedback {
                    output: clip(&raw.to_string(), MAX_RETURNED),
                    problems,
                })
            };
            let next = match r.output.and_then(parse::<Output>) {
                Err(e) => bad(vec![format!("输出的格式不对：{e}")]),
                Ok(o) => self.check_output(w, base.as_ref(), o, &raw, &stopped)?,
            };
            if let Some(reason) = stopped() {
                return Err(reason.into());
            }
            let f = match next {
                Next::Say(status, text) => {
                    self.say(w, status, text, unproven.is_none())?;
                    return Ok(None);
                }
                Next::Ready(ready) => return Ok(Some(ready)),
                // 只请它再写一次
                Next::Unproven(ready, _) if unproven.is_some() => return Ok(Some(ready)),
                Next::Unproven(ready, f) => {
                    *unproven = Some(ready);
                    f
                }
                Next::Fix(f) => f,
            };
            let body = json!({"problems": f.problems});
            self.record_wish(w.id, "check", body).map_err(db)?;
            if let Some(c) = w.calls.last_mut() {
                c.problems = f.problems.clone();
            }
            feedback = Some(f);
        }
        let last = last_problems(&feedback);
        Err(wrong(format!(
            "模型写了 {} 次都没有通过检查{last}",
            limits.wish_calls
        )))
    }

    /// 是不是用工具改草稿（`agent.rs`）；不是就每次交回整份。
    fn by_tools(&self, w: &Wish) -> DbResult<bool> {
        if w.fix.is_some() {
            return Ok(false);
        }
        Ok(match self.model_for_system(LlmUse::Wish)? {
            Chosen::Command(_) => false,
            Chosen::Model(m) => !self.lacks_tools(&m),
        })
    }

    /// 停下的许愿留着的草稿，说给用户听；没有留着则为空。
    fn kept(&self, w: &Wish) -> Option<String> {
        if w.status == WishStatus::Working || w.erased || w.uninstalled {
            return None;
        }
        let d = self.store.tx(|tx| draft::load(tx, w.id)).ok()??;
        if w.stuck.is_none() {
            return self.by_tools(w).ok()?.then(|| d.spoken());
        }
        let base = w.base.as_ref().filter(|_| self.same_base(w).is_err())?;
        Some(format!(
            "写到一半的是照版本 {} 改的，不会盖到现在的版本上，也没有装上",
            base.version
        ))
    }

    /// 写到一半的和别的大块内容一样，过了保留时间就清理。
    pub(crate) fn purge_drafts(&self, days: Option<u32>) -> DbResult<()> {
        let Some(days) = days else { return Ok(()) };
        let before = self.steady_now()? - days as i64 * 86_400_000;
        self.store.tx(|tx| draft::forget_before(tx, before))
    }

    /// 模型没有写应用，只说了话。`keep`：问不成时也留下它的话；有通过了检查的就不留，用那个。
    fn say(&self, w: &mut Wish, status: WishStatus, text: String, keep: bool) -> Result<(), Quit> {
        // 回答了也不能再发给模型，就不让用户白答
        if status == WishStatus::Question
            && let Some(why) = self.used_up(w)
        {
            if keep {
                w.messages.push(self.llm_says(text));
            }
            return Err(wrong(format!("模型还有问题要问，但{why}")));
        }
        w.messages.push(self.llm_says(text));
        w.status = status;
        Ok(())
    }

    fn llm_says(&self, text: String) -> Message {
        Message {
            by: Speaker::Llm,
            text,
            time: self.now(),
        }
    }

    /// 让模型写一次。命令本身失败（没登录、超时等）时直接结束，不再重试。
    fn write_once(
        &self,
        w: &mut Wish,
        base: Option<&Package>,
        feedback: Option<&Feedback>,
        stopped: &dyn Fn() -> Option<String>,
    ) -> Result<llm::Reply, Quit> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let chosen = self.model_for_system(LlmUse::Wish).map_err(db)?;
        // 排队等的时候可能换了
        let notice = self.wish_notice_for(&chosen).map_err(db)?;
        if !notice.accepted {
            return Err("许愿用的模型变了，要重新看说明并同意".into());
        }
        let failure = self.fix_material(w, &chosen)?;
        let (known, unavailable) = (&self.options.contracts, &self.options.unavailable());
        let nonce = &llm::nonce()?;
        let said = &w.messages;
        let text = prompt::prompt(
            said,
            base,
            failure.as_deref(),
            feedback,
            known,
            unavailable,
            nonce,
        );
        let schema = prompt::output_schema(w.fix.is_some());
        if text.len() > MAX_PROMPT {
            return Err("应用太大，不能交给模型修改".into());
        }
        let mut send = json!({
            "to": notice.to,
            "bytes": text.len(),
            "sent_app": w.base,
            "fixing": feedback.is_some(),
        });
        if let Some(f) = &w.fix {
            send["run"] = json!(f.run);
            send["with"] = json!(f.with);
        }
        if notice.records_input {
            let own = matches!(&chosen, Chosen::Command(c) if !c.command.iter().any(|a| a == prompt::SYSTEM));
            if !own {
                send["instructions"] = json!(prompt::SYSTEM);
            }
            send["content"] = json!(text);
        }
        self.record_wish(w.id, "send", send).map_err(db)?;
        let time = self.limits().wish_call_time;
        let config = match chosen {
            Chosen::Model(m) => return self.write_with_model(w, &m, &text, &schema, stopped),
            Chosen::Command(mut c) => {
                // 默认命令把格式写在参数里
                if w.fix.is_some() {
                    let usual = prompt::output_schema(false).to_string();
                    for a in c.command.iter_mut().filter(|a| **a == usual) {
                        *a = prompt::output_schema(true).to_string();
                    }
                }
                c
            }
        };
        self.progress.wish_external(w.id);
        let began = Instant::now();
        let done = self
            .with_llm_place(|p| llm::call(&config, p, time, text, MAX_OUTPUT, stopped))
            .unwrap_or_else(|e| Err(e.into()));
        let max_usd = config.max_usd().unwrap_or(0.0);
        let (code, out, err) = match done {
            Ok(r) => r,
            Err(e) => {
                // 可能已经花了钱
                let cost = (e.started && max_usd > 0.0).then(|| Cost::usd(max_usd));
                if e.started {
                    let used = ByCommand {
                        model: None,
                        cost_usd: None,
                        max_usd: config.max_usd(),
                        failed: true,
                        stopped: stopped().is_some(),
                        began,
                    };
                    self.note_command(WISH, Source::Wish(w.id), used)
                        .map_err(db)?;
                }
                let e = e.reason;
                self.record_wish(w.id, "reply", json!({"error": e, "counted": cost}))
                    .map_err(db)?;
                w.spend(cost);
                return Err(asked(format!("外部命令：{e}")));
            }
        };
        let r = llm::unwrap(&out);
        let call = WishCall {
            time: self.now(),
            model: r.model.clone(),
            cost: r.cost_usd.map(Cost::usd),
            conversation: r.conversation.clone(),
            problems: vec![],
        };
        let counted = Some(r.cost_usd.unwrap_or(max_usd)).filter(|c| *c > 0.0);
        let counted = counted.map(Cost::usd);
        let mut body = reply_body(&call, &counted);
        w.spend(counted);
        body["exit_code"] = json!(code);
        match &r.output {
            Ok(v) if check_value(v).is_ok() => body["output"] = v.clone(),
            _ => body["output"] = json!(clip(&out, 100_000)),
        }
        self.record_wish(w.id, "reply", body).map_err(db)?;
        let reported = r.output.as_ref().is_err_and(|e| e.starts_with("出错"));
        let used = ByCommand {
            model: call.model.clone(),
            cost_usd: r.cost_usd,
            max_usd: config.max_usd(),
            failed: reported || code != Some(0),
            stopped: false,
            began,
        };
        self.note_command(WISH, Source::Wish(w.id), used)
            .map_err(db)?;
        w.calls.push(call);
        if reported || code != Some(0) {
            let why = match &r.output {
                Err(e) if reported => e.clone(),
                _ => clip(err.lines().next().unwrap_or("没有说明原因"), 300),
            };
            return Err(asked(format!("外部命令失败：{why}")));
        }
        Ok(r)
    }

    /// 用模型配置写一次。
    fn write_with_model(
        &self,
        w: &mut Wish,
        model: &Model,
        text: &str,
        schema: &Value,
        stopped: &dyn Fn() -> Option<String>,
    ) -> Result<llm::Reply, Quit> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let q = Question {
            dialog: None,
            what: WISH,
            source: Some(Source::Wish(w.id)),
            instructions: prompt::SYSTEM,
            content: Some(text),
            images: &[],
            messages: &[],
            untrusted: false,
            schema: Some(schema),
            // 格式不对也当成没有通过检查，连同其他问题一起交还
            fix: false,
            timeout: self.limits().wish_call_time,
        };
        let live = self.wish_live(w.id, model).map_err(db)?;
        let a = match self.ask_model_live(model, &q, stopped, Some(live)) {
            Ok(mut a) => {
                a.json = a.json.or_else(|| repair::read(&a.text));
                a
            }
            Err(e) => {
                let m = e.error.message;
                self.record_wish(w.id, "reply", json!({"error": m, "counted": e.cost}))
                    .map_err(db)?;
                w.spend(e.cost);
                return Err(asked(m));
            }
        };
        let call = WishCall {
            time: self.now(),
            model: Some(a.model.clone()),
            cost: a.cost.clone(),
            conversation: a.conversation.clone(),
            problems: vec![],
        };
        let mut body = reply_body(&call, &a.cost);
        w.spend(a.cost);
        body["output"] = match &a.json {
            Some(v) if check_value(v).is_ok() => v.clone(),
            _ => json!(clip(&a.text, 100_000)),
        };
        self.record_wish(w.id, "reply", body).map_err(db)?;
        w.calls.push(call);
        Ok(llm::Reply {
            text: a.json.is_none().then_some(a.text),
            output: a.json.ok_or("不是一个 JSON".into()),
            model: Some(a.model),
            // 已经算过了
            cost_usd: None,
            conversation: a.conversation,
        })
    }

    /// 看过的版本到现在没有变。
    fn same_base(&self, w: &Wish) -> Result<(), String> {
        let Some(b) = &w.base else { return Ok(()) };
        let now = self
            .known(&b.app)
            .and_then(|a| self.target(&a))
            .map_err(|e| e.message)?;
        if now.0.version != b.version {
            return Err("许愿之后应用换了版本，请对现在的版本重新许愿".into());
        }
        Ok(())
    }

    /// `raw`：模型的输出，没通过时交还给它；空的表示它看得到草稿，不用给。
    fn check_output(
        &self,
        w: &Wish,
        base: Option<&Package>,
        o: Output,
        raw: &Value,
        stop: Stop,
    ) -> Result<Next, String> {
        let feedback = |problems: Vec<String>| {
            let output = match raw {
                Value::Null => String::new(),
                raw => clip(&raw.to_string(), MAX_RETURNED),
            };
            let mut left = MAX_FEEDBACK;
            let problems = problems
                .iter()
                .map(|p| clip(p, 4000))
                .take_while(|p| {
                    let fits = p.len() <= left;
                    left = left.saturating_sub(p.len());
                    fits
                })
                .collect();
            Feedback { output, problems }
        };
        let fix = |problems| Next::Fix(feedback(problems));
        let message = clip(o.message.trim(), 4000);
        if message.is_empty() {
            return Ok(fix(vec!["message 不能为空".into()]));
        }
        match o.outcome {
            Outcome::Question => return Ok(Next::Say(WishStatus::Question, message)),
            Outcome::Impossible => return Ok(Next::Say(WishStatus::Impossible, message)),
            Outcome::App => {}
        }
        let version = match &w.base {
            None => 1,
            Some(b) => self.latest_version(&b.app).map_err(|e| e.to_string())? + 1,
        };
        let no_example = o.no_example_reason.clone();
        let (package, changes) = match package(o, version, base, &self.options.contracts) {
            Ok(p) => p,
            Err(e) => return Ok(fix(e)),
        };
        let mut problems = review_output(&package, base);
        let id = &package.manifest.id;
        if base.is_none() && self.latest_version(id).map_err(|e| e.to_string())? > 0 {
            problems.push(format!("应用 ID {id} 已经用过了，换一个"));
        }
        let contracts = self.options.contracts.all(&package.contracts);
        for name in package
            .manifest
            .needs()
            .filter(|n| !contracts.contains_key(*n))
        {
            problems.push(format!(
                "没有 {name} 的约定：现在不能新定供别的应用请求的能力，也不能请求没有约定的能力"
            ));
        }
        problems.extend(self.unfit(&package.manifest)?);
        let checked =
            match self.check_steps(&package, stop, &|t| self.progress.wish_trying(w.id, t)) {
                Ok(c) => c,
                Err(e) => {
                    problems.push(e.message);
                    return Ok(fix(problems));
                }
            };
        problems.extend(checked.problems.iter().cloned());
        for p in &checked.unused_permissions {
            problems.push(format!("清单里有权限 {p}，但代码没有用到，去掉它"));
        }
        if !checked.unclear_permissions.is_empty() {
            problems.push(format!(
                "看不出这些权限有没有用到：{}。没用到就从清单里去掉；用到的要在代码里直接写出来，\
                 如 await fs.move(…)，不要用 globalThis、变量当能力名，也不要把 fs 这样的对象存进变量",
                checked.unclear_permissions.join("、")
            ));
        }
        for e in checked.examples.iter().filter(|e| !e.problems.is_empty()) {
            problems.push(format!(
                "例子“{}”不通过：\n{}",
                e.name,
                e.problems.join("\n")
            ));
        }
        if !problems.is_empty() {
            return Ok(fix(problems));
        }
        let (fixed, unproven) = match (&w.fix, base) {
            (Some(f), Some(base)) => {
                if fix::unchanged(base, &package) {
                    return Ok(fix(vec!["代码和清单都没有改，这个问题还会发生".into()]));
                }
                self.progress.wish_prove(w.id);
                let reason = no_example.as_deref();
                let (r, problem) = self.check_fixed(f, base, &package, &changes, reason, stop)?;
                (Some(r), problem)
            }
            _ => (None, None),
        };
        let example_changes = self.run_old_examples(&package, &checked.code, changes, stop);
        let message = match &checked.crashed {
            None => message,
            Some(_) => format!(
                "{message}\n（检查代码类型的程序这次自己出了错，所以只用例子检查过。用的时候请多留意结果。）"
            ),
        };
        let ready = Box::new(Ready {
            package,
            checked,
            example_changes,
            fix: fixed,
            message,
        });
        Ok(match unproven {
            None => Next::Ready(ready),
            Some(p) => Next::Unproven(ready, feedback(vec![p])),
        })
    }

    /// 装上之后沿用用户现在的设置，代入新权限不合格的地方。用户填的值不能交给模型。
    fn unfit(&self, new: &Manifest) -> Result<Vec<String>, String> {
        let old = self.app(&new.id).map_err(|e| e.to_string())?;
        let old = old.and_then(|a| a.pending.map(|p| p.config).or(a.active));
        let settings = (self.carried(new, old.as_ref())).map_err(|e| e.message)?;
        if new.effective_permissions(&settings, true).is_ok() {
            return Ok(vec![]);
        }
        let defaults = new.default_settings();
        let mut out = vec![];
        for (k, spec) in &new.permissions {
            let PermissionSpec::Scope(items) = spec else {
                continue;
            };
            for i in items {
                let one = Manifest {
                    permissions: [(k.clone(), PermissionSpec::Scope(vec![i.clone()]))].into(),
                    ..new.clone()
                };
                let Err(e) = one.effective_permissions(&settings, true) else {
                    continue;
                };
                out.push(match i {
                    ScopeItem::Setting { setting } if settings.get(setting) != defaults.get(setting) => format!(
                        "权限 {k} 的范围引用了设置 {setting}，但用户现在填的值不能当这种范围（值不给你看）。\
                         换一个新名字的设置，让用户重新填；或不要用它当范围"
                    ),
                    _ => e,
                });
            }
        }
        if out.is_empty() {
            out.push("代入用户现在的设置后，权限不合格".into());
        }
        Ok(out)
    }

    /// 改了和去掉的旧例子也用新代码跑一遍，让用户看到差别。
    fn run_old_examples(
        &self,
        p: &Package,
        code: &str,
        mut changes: Vec<ExampleChange>,
        stop: Stop,
    ) -> Vec<ExampleChange> {
        let old = Package {
            examples: changes.iter().filter_map(|c| c.before.clone()).collect(),
            ..p.clone()
        };
        // 界面的例子可能多出自动检查的结果，所以按名字找
        let results = self.try_examples(&old, code, stop, &|_| {});
        for c in changes.iter_mut().filter(|c| c.before.is_some()) {
            c.old_result = (results.iter())
                .find(|t| t.result.name == c.name)
                .map(|t| t.result.clone());
        }
        changes
    }

    /// 装过的最高版本；没装过是 0。
    fn latest_version(&self, app: &str) -> DbResult<u32> {
        self.store.tx(|tx| {
            tx.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM versions WHERE app = ?1",
                [app],
                |r| r.get(0),
            )
        })
    }
}

/// 模型写过，但没有写对。
fn wrong(reason: String) -> Quit {
    Quit {
        reason,
        tried: true,
    }
}

/// 模型或外部命令没有正常回答。
fn asked(reason: String) -> Quit {
    Quit {
        reason,
        tried: true,
    }
}

/// 账本里记一次回答用的，还没有内容。
fn reply_body(call: &WishCall, counted: &Option<Cost>) -> Value {
    let mut body = to_value(call);
    body.as_object_mut().map(|b| b.shift_remove("problems"));
    body["counted"] = json!(counted);
    body
}

fn put(tx: &Transaction, w: &Wish) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO wishes(id, body) VALUES(?1, ?2)",
        params![w.id, to_value(w).to_string()],
    )
    .map(|_| ())
}

/// 许愿 `id` 的一步。
fn record(id: i64, step: &str, mut body: Value) -> NewRecord {
    body["wish"] = json!(id);
    body["step"] = json!(step);
    // 发给模型的内容再短也分开存，到时一起清理
    NewRecord::new(RecordType::Wish, body)
        .parent(id)
        .apart(&["/instructions", "/content"])
}

fn last_problems(f: &Option<Feedback>) -> String {
    f.as_ref().map_or(String::new(), |f| {
        format!("。最后一次的问题：\n{}", clip(&f.problems.join("\n"), 3000))
    })
}

fn parse<T: DeserializeOwned>(v: Value) -> Result<T, String> {
    check_value(&v)?;
    serde_json::from_value(v).map_err(|e| e.to_string())
}

/// 把输出变成应用包，和旧例子合并。
fn package(
    o: Output,
    version: u32,
    base: Option<&Package>,
    known: &Catalog,
) -> Result<(Package, Vec<ExampleChange>), Vec<String>> {
    let mut problems = vec![];
    let mut manifest = o.manifest;
    if manifest.is_null() {
        return Err(vec![
            "只有 message，没有 manifest、source、examples：要和 message 写在同一个 JSON 对象里"
                .into(),
        ]);
    }
    if let Some(m) = manifest.as_object_mut() {
        m.insert("version".into(), json!(version));
    }
    let manifest: Option<Manifest> = serde_json::from_value(manifest)
        .map_err(|e| problems.push(format!("manifest 格式不对：{e}")))
        .ok();
    if o.examples.len() > MAX_EXAMPLES {
        problems.push(format!("例子太多，最多 {MAX_EXAMPLES} 个"));
    }
    let mut examples: Vec<Example> = vec![];
    for (i, e) in o.examples.into_iter().enumerate() {
        match serde_json::from_value::<Example>(e) {
            Ok(e) if examples.iter().any(|x| x.name == e.name) => {
                problems.push(format!("有两个例子都叫“{}”", e.name));
            }
            Ok(e) => examples.push(e),
            Err(e) => problems.push(format!("第 {} 个例子格式不对：{e}", i + 1)),
        }
    }
    let (Some(manifest), true) = (manifest, problems.is_empty()) else {
        return Err(problems);
    };
    let mut changes = vec![];
    if let Some(base) = base {
        let mut merged = vec![];
        for old in &base.examples {
            let new = examples
                .iter()
                .position(|e| e.name == old.name)
                .map(|i| examples.remove(i));
            let removed = new.is_none() && o.removed_examples.contains(&old.name);
            if !removed && new.as_ref().is_none_or(|n| n == old) {
                merged.push(old.clone());
                continue;
            }
            merged.extend(new.clone());
            changes.push(ExampleChange {
                name: old.name.clone(),
                before: Some(old.clone()),
                after: new,
                old_result: None,
            });
        }
        changes.extend(examples.iter().map(|e| ExampleChange {
            name: e.name.clone(),
            before: None,
            after: Some(e.clone()),
            old_result: None,
        }));
        merged.append(&mut examples);
        examples = merged;
    }
    // 原来的约定沿用，新用到的只有 wishledger 定的
    let mut contracts = base.map(|b| b.contracts.clone()).unwrap_or_default();
    contracts.retain(|k, _| manifest.needs().any(|n| n == k));
    for name in manifest.needs() {
        if let (false, Some(a)) = (contracts.contains_key(name), known.get(name)) {
            contracts.insert(name.clone(), a.file.clone());
        }
    }
    Ok((
        Package {
            manifest,
            sources: [("main".to_string(), o.source)].into(),
            examples,
            contracts,
        },
        changes,
    ))
}

/// 只对生成的应用要求的：身份、例子、范围不能太大。
fn review_output(p: &Package, base: Option<&Package>) -> Vec<String> {
    let mut out = vec![];
    let m = &p.manifest;
    if let Some(b) = base
        && b.manifest.id != m.id
    {
        out.push(format!("修改时 id 要保持 {}", b.manifest.id));
    }
    let need = if base.is_some() { 1 } else { 2 };
    if p.examples.len() < need {
        out.push(format!("至少要有 {need} 个例子"));
    }
    let acts = |e: &Example| {
        e.steps
            .iter()
            .any(|s| s.act.is_some() || !s.canvas.is_empty())
    };
    if p.examples.iter().all(|e| e.requests.is_empty() && !acts(e)) {
        out.push("至少要有一个例子会发出请求，或在界面上做一次操作".into());
    }
    // 还会定时运行的，界面多半只是看结果和“现在运行”，由系统自动试（examples.rs）
    if m.ui.is_some() && m.triggers.is_empty() && !p.examples.iter().any(acts) {
        out.push("只有界面的应用，至少要有一个例子写 steps，在界面上做一次操作".into());
    }
    let items = m.items(&m.default_settings());
    for i in items
        .iter()
        .filter(|i| i.of.permission == SEND && i.limits.is_none())
    {
        out.push(format!(
            "limits 里要写明 \"{}\" 只能提交什么：照真正要发的样子写 ways，和 per_run",
            i.of
        ));
    }
    for (key, spec) in &m.permissions {
        let (Some(ScopeKind::Folders), PermissionSpec::Scope(items)) =
            (permission_scope(key), spec)
        else {
            continue;
        };
        for i in items {
            let folder = |m: &Manifest| match i {
                ScopeItem::Literal(s) => Some(s.clone()),
                ScopeItem::Setting { setting } => m.settings.get(setting)?.default.clone(),
                ScopeItem::Picked { .. } => None,
            };
            let Some(f) = folder(m) else { continue };
            // 用户已经确认过的范围
            let before = base.is_some_and(|b| {
                b.manifest
                    .permissions
                    .get(key)
                    .is_some_and(|s| matches!(s, PermissionSpec::Scope(v) if v.contains(i)))
                    && folder(&b.manifest).as_ref() == Some(&f)
            });
            if !before && too_wide(&f) {
                out.push(format!(
                    "{key} 的范围 {f} 太大或含有敏感内容：不能是整个个人文件夹、其中的隐藏目录和 Library、系统目录"
                ));
            }
        }
    }
    out
}

fn too_wide(folder: &str) -> bool {
    let private = |p: &str| p.starts_with('.') || p.eq_ignore_ascii_case("library");
    let mut parts = folder.split('/').filter(|p| !p.is_empty() && *p != ".");
    match parts.next() {
        Some("~") => parts.next().is_none_or(private),
        // 根目录、`/home`、`/home/某人`
        first => {
            let path = format!("/{}", folder.trim_matches('/'));
            first.is_none()
                || is_system_dir(std::path::Path::new(&path))
                || matches!(first, Some("home" | "Users")) && parts.nth(1).is_none_or(private)
                || path.matches('/').count() < 2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_folders() {
        for f in [
            "~",
            "~/",
            "/",
            "//",
            "/home",
            "/home/a",
            "/home/a/.ssh",
            "~/.ssh",
            "~/.config/x",
            "~/Library/Mail",
            "/etc/x",
            "/run/x",
            "/data",
        ] {
            assert!(too_wide(f), "{f}");
        }
        for f in [
            "~/Downloads",
            "~/a/b",
            "/home/a/b",
            "/data/x",
            "/run/media/a/u",
        ] {
            assert!(!too_wide(f), "{f}");
        }
    }
}
