//! “询问”：请求 `approval/llm` 或 `approval/user` 判断，再由审批者作出决定。
//!
//! 在请求方自己的线程里等，不持有任何锁。待批准列表只在内存里；开始询问时先记账，
//! 所以系统中途退出后能把没有答复的请求作废（见 runs.rs 的 `recover`）。应用的请求另外存一份，
//! 没等到答复时，用户之后可以批准并重新运行一次（见 unanswered.rs）。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    approver::{
        ASK_LLM, ASK_USER, Answer, Approver, Asked, AskedBy, Basis, Choice, DecideRequest,
        Decision, RequestedContract, ToAsk, Verdict,
    },
    broker::Asker,
    builtin::{cmd::DEFAULT_SECONDS, net::send::items_of},
    capability::{self, CmdRunArgs, parse},
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_value::AskedField,
    core::Core,
    failure::CLOSED,
    filling::Draft,
    handed::{HandedOver, handed},
    ledger::{DbResult, NewRecord, RecordType},
    llm::{self, LlmConfig, LlmUse},
    manifest::{ItemNow, PermissionItem},
    model_usage::Source,
    models::{APPROVAL, Chosen},
    optional::{self, Closed, Group, OptionalAnswer, OptionalOffer},
    picking::Picks,
    secrets::site_shown,
    send_items::SendItems,
    sends::{self, Always, InRun, PerDay},
    switches::AutoSends,
    text::{clip, exact},
    types::{RequestError, RequestResult, Resource},
    unanswered::fingerprint,
};

/// 待批准：正在等用户答复的一个请求。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PendingApproval {
    /// 等于请求的编号
    pub id: i64,
    pub run_id: i64,
    pub app: String,
    pub capability: String,
    /// 别的应用实现的能力：约定说的，和交给谁
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<RequestedContract>,
    pub args: Value,
    pub summary: String,
    /// 别的应用实现的能力：照约定逐项列出这一次交出的。有它时 `args` 里的二进制内容换成了一句话
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<AskedField>,
    /// 应别的应用的请求往网站提交时：那个应用交出来的。要发出去的是 `detail`，以它为准
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed: Option<HandedOver>,
    /// 细节，如文件改动
    pub detail: String,
    /// 往网站提交 JSON、表单时：`detail` 里的正文逐项列出来
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<SendItems>,
    /// 实际涉及的位置：解析符号链接后的路径、域名等
    pub resources: Vec<Resource>,
    /// 要执行的命令；只有 cmd.run 有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<CommandView>,
    /// 内容太长，上面的不完整：只能拒绝，不能批准
    pub truncated: bool,
    /// 为什么要询问
    pub basis: String,
    /// 请求方说的原因，仅供参考
    pub reason: Option<String>,
    /// 用户交给 agent 的任务
    pub task: Option<String>,
    /// 问过的模型的答复，是解读不是事实
    pub asked: Vec<Asked>,
    /// 批准时可以说“这次运行里，这一条都允许”：这一条是什么。agent 没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_run: Option<String>,
    /// 往网站提交、能选“这次运行里都允许”时才有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send: Option<SendOffer>,
    /// 毫秒时间戳
    pub since: i64,
    /// 到时没有答复就拒绝（毫秒时间戳）
    pub expires: i64,
    /// 标识看到的这份内容，答复时要带上
    pub digest: String,
    /// 由哪些应用一层层请求出来的：第一个是引起它的，后面是经过的。没有就是 `app` 自己要做的
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub askers: Vec<String>,
    /// 用到时才要的权限还没有给：批准就是这一次操作里给它。整组是什么都在这里，和请求的内容一起看
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<OptionalOffer>,
    /// 用户刚在应用界面里点的那一下引起的：`AppAct` 给的名字。定时、后台来的没有。
    /// 只用来决定在哪里问，不影响怎么批准，所以不算进 `digest`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
}

/// 批准往网站提交时，除了“只这一次”还能怎样选；都只管这个应用、这条权限、这个网站，
/// 由别的应用请求出来的，也只管由同样几个应用请求的。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SendOffer {
    pub site: String,
    /// “这次运行里都允许”最多再自动提交几次，到了再问
    pub batch: u32,
    /// 能不能选“以后都允许”；有别的规则要求询问时不能
    pub always: bool,
    /// 选“以后都允许”的几样先填什么，和 24 小时内已经自动提交几次
    pub auto: AutoSends,
    /// 选“以后都允许”要知道的
    pub notes: Vec<String>,
    /// 清单写了只能提交什么的，每一种的全文
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub full: String,
    /// 允许过，为什么又问：次数用完了、期限到了、选的是只在他操作时
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<String>,
}

/// 让用户逐字核对的命令，和实际执行的完全一致。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CommandView {
    /// 原文
    pub text: String,
    /// 每行一项，全部都在；看不见的字符写成 `\t`、`\u{…}`
    pub lines: Vec<String>,
    /// 原文里有看不见的字符；这时 `lines` 里原有的反斜杠写成两个
    pub special: bool,
    /// 实际在哪个目录执行
    pub dir: String,
    /// 工作目录：命令能改的范围
    pub workdir: String,
    pub timeout_seconds: u32,
}

/// 用户的答复，见 `Command::Answer`。
pub struct Said {
    pub allow: bool,
    pub note: String,
    /// 这次运行里，这一条都允许
    pub whole_run: bool,
    /// 往网站提交的，以后都允许
    pub always: Option<Always>,
    /// 要权限的卡，以后给不给
    pub optional: Option<OptionalAnswer>,
}

/// 答复用到时才要的权限时，记下的理由。
const GAVE: &str = "给它，以后你操作时都有";
pub(crate) const REFUSED_IT: &str = "不给，以后也不问";

/// 请求的参数写成 JSON，连同要做什么的说明，超过它就不能批准：太长，用户核对不了。
pub(crate) const MAX_SHOWN: usize = 100_000;

fn command_view(q: &DecideRequest) -> Option<CommandView> {
    let workdir = q.workdir.as_ref().filter(|_| q.capability == "cmd.run")?;
    let a: CmdRunArgs = parse(&q.args).ok()?;
    let (lines, special) = exact(&a.command);
    let dir = q.preview.resources.iter().find_map(|r| match r {
        Resource::Path(p) => Some(p.clone()),
        _ => None,
    });
    Some(CommandView {
        lines,
        special,
        text: a.command,
        dir: dir?,
        workdir: workdir.to_string_lossy().into_owned(),
        timeout_seconds: a.timeout_seconds.unwrap_or(DEFAULT_SECONDS),
    })
}

#[derive(Default)]
struct State {
    /// 答复，和是不是“这次运行里，这一条都允许”
    pending: BTreeMap<i64, (PendingApproval, Option<(Asked, bool)>)>,
    /// 正在答复、要先存点什么的（给不给一组权限、填的设置）：存完之前不作废
    answering: BTreeSet<i64>,
}

/// 一次运行里问用户的情况。它请求别的应用引起的运行也共用这一份。
#[derive(Default)]
pub struct AskedInRun {
    /// 有一次没有等到答复：多半不在，后面的不再各等几分钟
    missed: AtomicBool,
    allowed: AllowedList,
    /// 引起最外层运行的事件，重新运行要用；预演、执行计划没有
    event: Option<i64>,
    /// 重新运行时，用户已经批准的那个请求（校验和，见 unanswered.rs），只用一次
    granted: Mutex<Option<String>>,
    /// 往网站提交了什么
    pub(crate) sends: InRun,
    /// 用到时才要的权限，用户说了只这一次的：应用和哪一组
    once: Mutex<BTreeSet<(String, String)>>,
    /// 刚在卡上填好设置的：这次操作还是照没填时跑的，不再问，要再点一次
    filled: Mutex<BTreeSet<(String, String)>>,
    /// 有请求因为用到时才要的权限没有做，而那时没有用户可以问
    pub(crate) lacked: AtomicBool,
}

type AllowedList = Arc<Mutex<Vec<Allowed>>>;

/// 用户说过这次运行里都允许的一条。
struct Allowed {
    /// 当时批准的那个请求
    request: i64,
    run: i64,
    since: i64,
    /// 是哪一条，给用户看
    what: String,
    /// 之后没有问就允许了几次、最近是什么时候
    used: (u32, Option<i64>),
    /// 当时的请求，用来看现在的规则下还算不算数
    q: DecideRequest,
    app: String,
    askers: Vec<AskedBy>,
    capability: String,
    /// 当时那个请求要发图片：批准只发文字的，不等于批准发图片
    pictures: bool,
    items: Vec<PermissionItem>,
    /// 当时要求询问的规则；又多了一条要问的，就还要问
    rules: BTreeSet<i64>,
    /// 往网站提交的：哪个网站，还能自动提交几次
    send: Option<(String, u32)>,
}

/// 往网站提交的，发给哪个网站；网址是密钥的是带编号的写法，换了网址就不一样。
fn site(q: &DecideRequest) -> Option<&str> {
    let mut r = q.preview.resources.iter();
    let found = r.find_map(|r| match r {
        Resource::Domain(d) | Resource::Address(d) => Some(&**d),
        _ => None,
    });
    found.filter(|_| q.capability == capability::SEND)
}

/// 批准过“这次运行里都允许”没有。
enum InBatch {
    Yes,
    No,
    /// 批准过，但次数用完了
    Spent,
}

impl AskedInRun {
    /// `origin`：重新运行时，原来是哪一次，见 sends.rs。
    pub(crate) fn of(event: i64, granted: Option<String>, origin: String) -> Self {
        Self {
            event: Some(event),
            granted: Mutex::new(granted),
            sends: InRun::of(origin),
            ..Self::default()
        }
    }

    pub(crate) fn preview(origin: String) -> Self {
        Self {
            sends: InRun::of(origin),
            ..Self::default()
        }
    }

    /// 真的在运行，不是预演、执行计划。
    pub(crate) fn is_real(&self) -> bool {
        self.event.is_some()
    }

    pub(crate) fn once(&self, app: &str, name: &str) {
        self.once.lock().unwrap().insert((app.into(), name.into()));
    }

    pub(crate) fn note_filled(&self, app: &str, name: &str) {
        (self.filled.lock().unwrap()).insert((app.into(), name.into()));
    }

    pub(crate) fn just_filled(&self, app: &str, name: &str) -> bool {
        (self.filled.lock().unwrap()).contains(&(app.into(), name.into()))
    }

    pub(crate) fn once_of(&self, app: &str) -> BTreeSet<String> {
        let all = self.once.lock().unwrap();
        let mine = all.iter().filter(|(a, _)| a == app);
        mine.map(|(_, name)| name.clone()).collect()
    }

    /// 这就是用户批准过的那个请求：用掉。
    fn take(&self, q: &DecideRequest, need: &ToAsk) -> bool {
        let mut g = self.granted.lock().unwrap();
        g.take_if(|g| *g == fingerprint(q, need)).is_some()
    }

    fn allow(
        &self,
        p: (&PendingApproval, i64),
        q: &DecideRequest,
        touched: &[&ItemNow],
        rules: &BTreeSet<i64>,
    ) {
        let (p, now) = p;
        self.allowed.lock().unwrap().push(Allowed {
            request: p.id,
            run: p.run_id,
            since: now,
            what: p.whole_run.clone().unwrap_or_default(),
            used: (0, None),
            q: DecideRequest {
                raw_files: Default::default(),
                handed: None,
                ..q.clone()
            },
            app: q.app_id.clone(),
            askers: q.askers.clone(),
            capability: q.capability.clone(),
            pictures: sends_pictures(q),
            items: touched.iter().map(|i| i.of.clone()).collect(),
            rules: rules.clone(),
            send: site(q).map(|s| (s.into(), sends::BATCH)),
        });
    }

    /// 往网站提交的，算用掉一次。
    fn allows(
        &self,
        q: &DecideRequest,
        touched: &[&ItemNow],
        rules: &BTreeSet<i64>,
        now: i64,
    ) -> InBatch {
        // 上次不知道有没有成功的，总要单独问
        if sends::again(&q.preview.data).is_some() {
            return InBatch::No;
        }
        let mut allowed = self.allowed.lock().unwrap();
        let same = allowed.iter_mut().filter(|a| {
            a.app == q.app_id
                && a.askers == q.askers
                && a.capability == q.capability
                && (a.pictures || !sends_pictures(q))
                && touched.iter().all(|i| a.items.contains(&i.of))
                && rules.is_subset(&a.rules)
                && a.send.as_ref().map(|(s, _)| &**s) == site(q)
        });
        let mut found = InBatch::No;
        for a in same {
            match &mut a.send {
                Some((_, 0)) => {
                    found = InBatch::Spent;
                    continue;
                }
                Some((_, left)) => *left -= 1,
                None => {}
            }
            a.used = (a.used.0 + 1, Some(now));
            return InBatch::Yes;
        }
        found
    }
}

/// 正在做的一次界面操作。
struct Tap {
    /// 界面给那一下起的名字
    name: String,
    /// 那一下当场选的文件
    picks: Arc<Picks>,
}

#[derive(Default)]
pub struct Approvals {
    state: Mutex<State>,
    /// 正在问用户的请求；批准时再查一遍规则
    questions: Mutex<BTreeMap<i64, DecideRequest>>,
    changed: Condvar,
    /// 还在进行的运行里，用户说过这次运行里都允许的；运行结束就没有了
    whole_runs: Mutex<Vec<Weak<Mutex<Vec<Allowed>>>>>,
    /// 正在做的界面操作，按引起它的事件
    taps: Mutex<BTreeMap<i64, Tap>>,
    /// 正在填设置的卡，填到了哪里：答复之前只在这里
    pub(crate) filling: Mutex<BTreeMap<i64, Draft>>,
}

/// 正在答复一个请求；丢掉就是答复完了，或没有答复成。
struct Answering<'a>(&'a Approvals, i64);

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().answering.remove(&self.1);
        self.0.changed.notify_all();
    }
}

/// 那次操作还没做完；丢掉就是做完了。
pub(crate) struct Tapped<'a>(&'a Approvals, i64);

impl Drop for Tapped<'_> {
    fn drop(&mut self) {
        self.0.taps.lock().unwrap().remove(&self.1);
    }
}

impl Approvals {
    /// 有人正在答复它时为空。
    fn answering(&self, id: i64) -> Option<Answering<'_>> {
        let new = self.state.lock().unwrap().answering.insert(id);
        new.then_some(Answering(self, id))
    }

    pub(crate) fn tapped(&self, event: i64, name: String, picks: Picks) -> Tapped<'_> {
        let picks = Arc::new(picks);
        (self.taps.lock().unwrap()).insert(event, Tap { name, picks });
        Tapped(self, event)
    }

    /// 这次运行是正在做的界面操作引起的。
    pub(crate) fn is_tapped(&self, a: &AskedInRun) -> bool {
        let taps = self.taps.lock().unwrap();
        a.event.is_some_and(|e| taps.contains_key(&e))
    }

    fn tap_name(&self, event: i64) -> Option<String> {
        Some(self.taps.lock().unwrap().get(&event)?.name.clone())
    }

    /// 那一下当场选的文件；已经做完了就没有。先用 `Broker::tapped` 看能不能给。
    pub(crate) fn picks(&self, a: &AskedInRun) -> Option<Arc<Picks>> {
        let taps = self.taps.lock().unwrap();
        Some(taps.get(&a.event?)?.picks.clone())
    }
}

/// 一次还在进行的“这次运行里都允许”。
pub(crate) struct WholeRun {
    pub request: i64,
    pub run: i64,
    pub app: String,
    pub what: String,
    pub since: i64,
    pub used: (u32, Option<i64>),
    /// 往网站提交的：还能自动提交几次
    pub left: Option<u32>,
    /// 同样的请求现在查规则的结果；要问的已经包括在用户答应过的里面时是允许
    pub now: Verdict,
}

fn sends_pictures(q: &DecideRequest) -> bool {
    let images = q.args["images"].as_array();
    q.capability == capability::LLM && images.is_some_and(|a| !a.is_empty())
}

/// 请求碰到的那几条权限，给用户看：移动文件（~/Downloads）。
fn about(q: &DecideRequest, touched: &[&ItemNow]) -> String {
    let title = match &q.contract {
        Some(c) => c.title(),
        None => capability::permission_title(capability::permission_of(&q.capability)).into(),
    };
    let shown: Vec<_> = (touched.iter())
        .filter_map(|i| i.shown.as_deref())
        .collect();
    let title = match sends_pictures(q) {
        true => format!("{title}，包括发图片"),
        false => title,
    };
    match shown.is_empty() {
        true => title,
        false => format!("{title}（{}）", shown.join("、")),
    }
}

/// `args`：没有换过的参数，按全部内容算，不是按显示出来的。
pub(crate) fn digest(p: &PendingApproval, args: &Value) -> String {
    let v = json!([
        p.id,
        p.app,
        p.capability,
        p.contract,
        args,
        p.fields,
        p.handed,
        p.summary,
        p.detail,
        p.items,
        p.basis,
        p.resources,
        p.command,
        p.truncated,
        p.whole_run,
        p.send,
        p.askers,
        p.optional
    ]);
    Sha256::digest(v.to_string().as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 等用户答复的结果。
enum End {
    /// 答复，和是不是“这次运行里，这一条都允许”
    Answered(Asked, bool),
    /// 没等到，和原因
    Missed(String),
    /// 不必再等的原因
    Cancelled(String),
}

/// 谁在请求，以及怎样算不必再等。
pub(crate) struct Asking<'a> {
    pub run_id: i64,
    pub request_id: i64,
    pub reason: Option<&'a str>,
    pub askers: &'a [Asker],
    /// 这次运行里问用户的情况；agent 没有
    pub in_run: Option<&'a AskedInRun>,
    /// 不必再等的原因：应用停用、agent 结束
    pub cancelled: &'a dyn Fn() -> Option<String>,
}

impl Core {
    pub(crate) fn approver(&self) -> Approver<'_> {
        Approver {
            store: &self.store,
            home: self.home(),
            // 看不了时间的，有期限的都当作到了
            now: self.latest_now().unwrap_or(i64::MAX),
        }
    }

    /// 询问，并得出决定；还有得到答复时，要求询问的是哪些规则。
    pub(crate) fn ask(
        &self,
        a: &Asking,
        q: &DecideRequest,
        mut need: ToAsk,
    ) -> RequestResult<(Decision, BTreeSet<i64>)> {
        if let Some(r) = a.in_run
            && r.take(q, &need)
        {
            let d = Decision {
                allowed: true,
                basis: need.basis,
                asked: vec![Asked {
                    capability: ASK_USER.into(),
                    answer: Answer::Allow,
                    reason: "上次没等到答复，你之后批准了，并让它重新运行一次".into(),
                    model: None,
                }],
            };
            return Ok((d, need.rules));
        }
        let mut asked = vec![];
        // 等待期间可能收紧了：更严格的结果有效
        let check = || self.approver().check(q).map_err(RequestError::failed);
        if need.capability == ASK_LLM {
            // 模型也看不了二进制内容
            asked.push(match q.shown().is_some_and(|s| s.has_binary()) {
                true => Asked {
                    capability: ASK_LLM.into(),
                    answer: Answer::Unsure,
                    reason: "里面有看不了的二进制内容，没有交给模型".into(),
                    model: None,
                },
                false => self.ask_llm(a, q, &need.basis, &need.note)?,
            });
            match check()? {
                Verdict::Final(d) if !d.allowed => {
                    return Ok((Decision { asked, ..d }, BTreeSet::new()));
                }
                Verdict::Ask(now) => need = now,
                Verdict::Final(_) => {}
            }
        }
        // 模型同意了，用户也选过“允许”：不再问他，所以也算次数
        if q.capability == capability::SEND
            && need.capability == ASK_LLM
            && (asked.last()).is_some_and(|x| x.answer == Answer::Allow)
        {
            let auto = self.auto_send(q, a.request_id);
            if let Err(why) = auto.map_err(RequestError::failed)? {
                need = ToAsk {
                    rules: need.rules,
                    ..ToAsk::user(why)
                };
            }
        }
        // 模型拒绝了就是拒绝；模型同意了而现在要问用户，或者模型没说清，再问用户
        let ask_user = asked.last().is_none_or(|x| match x.answer {
            Answer::Allow => need.capability == ASK_USER,
            Answer::Deny => false,
            Answer::Unsure | Answer::NoAnswer => true,
        });
        if ask_user {
            let id = a.request_id;
            (self.approvals.questions.lock().unwrap()).insert(id, q.clone());
            let answer = self.ask_user(a, q, &need, &asked, None);
            self.approvals.questions.lock().unwrap().remove(&id);
            asked.push(answer?);
        }
        let answer = asked.last().map(|x| x.answer);
        if ask_user && answer != Some(Answer::Deny) {
            match check()? {
                Verdict::Final(d) if !d.allowed => {
                    return Ok((Decision { asked, ..d }, BTreeSet::new()));
                }
                Verdict::Ask(now) => need.rules = now.rules,
                Verdict::Final(_) => {}
            }
        }
        let d = Decision {
            allowed: answer == Some(Answer::Allow),
            basis: need.basis,
            asked,
        };
        Ok((d, need.rules))
    }

    /// `to`：内容发给哪个网站或外部命令；问用户时没有。
    fn record_ask(
        &self,
        a: &Asking,
        capability: &str,
        basis: &Basis,
        to: Option<String>,
    ) -> RequestResult<()> {
        let mut body = json!({"capability": capability, "basis": basis});
        if let Some(to) = to {
            body["to"] = json!(to);
        }
        self.append(
            NewRecord::new(RecordType::Ask, body)
                .run(a.run_id)
                .request(a.request_id),
        )
        .map(|_| ())
        .map_err(RequestError::failed)
    }

    fn ask_llm(
        &self,
        a: &Asking,
        q: &DecideRequest,
        basis: &Basis,
        note: &str,
    ) -> RequestResult<Asked> {
        let cancelled = a.cancelled;
        let chosen = self
            .model_for_system(LlmUse::Approval)
            .map_err(RequestError::failed)?;
        self.record_ask(a, ASK_LLM, basis, Some(chosen.to()))?;
        let config = match chosen {
            Chosen::Model(m) => return Ok(llm::ask_model(self, &m, q, note, cancelled)),
            Chosen::Command(c) => c,
        };
        let timeout = self.limits().ask_llm_time;
        let (asked, used) = self
            .with_llm_place(|place| llm::ask(&config, place, timeout, q, note, cancelled))
            .map_err(RequestError::failed)?;
        if let Some(used) = used {
            self.note_command(APPROVAL, Source::Approval(q.request_id), used)
                .map_err(RequestError::failed)?;
        }
        Ok(asked)
    }

    /// 准备好执行外部命令的地方。
    pub(crate) fn with_llm_place<T>(&self, f: impl FnOnce(&llm::Place) -> T) -> Result<T, String> {
        let dir = self.options.data_dir.join("empty");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let untrusted = self.agent_workdirs().map_err(|e| e.to_string())?;
        Ok(f(&llm::Place {
            dir: &dir,
            untrusted: &untrusted,
        }))
    }

    /// 问用户填一组权限要用的设置、给不给它。应用的请求是照没填时写的，不显示，也不会做。
    pub(crate) fn ask_to_fill(
        &self,
        a: &Asking,
        q: &DecideRequest,
        g: &Group,
    ) -> RequestResult<Asked> {
        let no_answer = |reason: String| Asked {
            capability: ASK_USER.into(),
            answer: Answer::NoAnswer,
            reason,
            model: None,
        };
        let event = a.in_run.and_then(|r| r.event);
        if !self.can_answer() {
            return Ok(no_answer("没有人能答复：没有常驻进程，也不在终端里".into()));
        }
        if a.in_run.is_some_and(|r| r.missed.load(Ordering::Relaxed)) {
            return Ok(no_answer(
                "这次运行里已经有一次没等到你答复，没有再问".into(),
            ));
        }
        let draft = (self.start_filling(&q.app_id, &g.name)).map_err(RequestError::failed)?;
        let offer = (self.offer_draft(&q.app_id, g, &draft)).map_err(RequestError::failed)?;
        let limit = self.limits().ask_user_time;
        let now = self.now();
        let basis = optional::must_fill(&g.title, &draft.unset);
        let mut p = PendingApproval {
            id: a.request_id,
            run_id: a.run_id,
            app: q.app_id.clone(),
            capability: q.capability.clone(),
            contract: None,
            args: Value::Null,
            fields: vec![],
            handed: None,
            summary: format!("先填好设置，才能用“{}”", g.title),
            detail: String::new(),
            items: None,
            resources: vec![],
            command: None,
            truncated: false,
            basis: basis.shown(),
            reason: None,
            task: None,
            asked: vec![],
            whole_run: None,
            send: None,
            since: now,
            expires: now + limit.as_millis() as i64,
            digest: String::new(),
            askers: vec![],
            optional: Some(offer),
            tap: None,
        };
        p.digest = digest(&p, &p.args);
        p.tap = event.and_then(|e| self.approvals.tap_name(e));
        self.record_ask(a, ASK_USER, &basis, None)?;
        let id = a.request_id;
        (self.approvals.questions.lock().unwrap()).insert(id, q.clone());
        (self.approvals.filling.lock().unwrap()).insert(id, draft);
        (self.approvals.state.lock().unwrap().pending).insert(id, (p.clone(), None));
        let title = format!("等你批准（{} 秒内）", limit.as_secs());
        let body = format!("{}；到网页界面里填", clip(&p.summary, 200));
        self.notify_here(&q.app_id, &title, &body);
        // 设置没填时规则说不清是哪一组，只看用户有没有在别处选了不给
        let gone = || {
            let kept = self.optional_kept(&q.app_id).ok()?;
            let refused = kept.get(&g.name).is_some_and(|k| k.is_refused());
            refused.then(|| CLOSED.into())
        };
        let end = self.wait_for_answer(a, &gone, Instant::now() + limit);
        // 没有批准的，填过的什么都不留
        self.approvals.filling.lock().unwrap().remove(&id);
        self.approvals.questions.lock().unwrap().remove(&id);
        Ok(match end {
            End::Answered(answer, _) => answer,
            End::Missed(why) => {
                if let Some(r) = a.in_run {
                    r.missed.store(true, Ordering::Relaxed);
                }
                no_answer(why)
            }
            End::Cancelled(why) => no_answer(why),
        })
    }

    pub(crate) fn is_filling(&self, id: i64) -> bool {
        self.approvals.filling.lock().unwrap().contains_key(&id)
    }

    /// 正在等的这张卡，看到的是这一份才返回。
    pub(crate) fn asked_now(&self, id: i64, digest: &str) -> CommandResult<PendingApproval> {
        let s = self.approvals.state.lock().unwrap();
        match s.pending.get(&id) {
            Some((p, None)) if p.digest == digest => Ok(p.clone()),
            _ => Err(CommandError::new(
                CommandErrorCode::Stale,
                "这个请求已经答复过、过期了，或在别处改过了，请重新看",
            )),
        }
    }

    /// 换成重画过的那一份；中间被答复、在别处改过的不换。
    pub(crate) fn redraw_asked(
        &self,
        seen: &str,
        mut p: PendingApproval,
        draft: Draft,
    ) -> CommandResult<PendingApproval> {
        p.digest = digest(&p, &p.args);
        let mut s = self.approvals.state.lock().unwrap();
        match s.pending.get_mut(&p.id) {
            Some((old, None)) if old.digest == seen => *old = p.clone(),
            _ => {
                return Err(CommandError::new(
                    CommandErrorCode::Stale,
                    "这个请求已经答复过、过期了，或在别处改过了，请重新看",
                ));
            }
        }
        (self.approvals.filling.lock().unwrap()).insert(p.id, draft);
        Ok(p)
    }

    /// 等用户答复。没有人能答复时立刻返回。
    fn ask_user(
        &self,
        a: &Asking,
        q: &DecideRequest,
        need: &ToAsk,
        asked: &[Asked],
        group: Option<&Closed>,
    ) -> RequestResult<Asked> {
        let basis = &need.basis;
        let no_answer = |reason: String| Asked {
            capability: ASK_USER.into(),
            answer: Answer::NoAnswer,
            reason,
            model: None,
        };
        // 写文件看的是完整的 diff，其他的看参数，二进制内容写明大小和校验和就算完整；
        // 重定向到哪里只在 summary 里
        let shown = q.shown();
        let args = match &shown {
            Some(s) => s.text_bytes,
            None if q.preview.detail.is_empty() => q.args.to_string().len(),
            None => 0,
        };
        let truncated = q.preview.truncated || q.preview.summary.len() + args > MAX_SHOWN;
        let approver = self.approver();
        let touched = approver.touched(q);
        let limit = self.limits().ask_user_time;
        let now = self.now();
        let mut p = PendingApproval {
            id: a.request_id,
            run_id: a.run_id,
            app: q.app_id.clone(),
            capability: q.capability.clone(),
            contract: q.contract.clone(),
            args: (shown.as_ref()).map_or_else(|| q.args.clone(), |s| s.args.clone()),
            fields: shown.map(|s| s.fields).unwrap_or_default(),
            handed: handed(q, &touched),
            summary: q.preview.summary.clone(),
            detail: q.preview.detail.clone(),
            items: (q.capability == capability::SEND)
                .then(|| parse(&q.args).ok().and_then(|a| items_of(&a)))
                .flatten(),
            resources: q.preview.resources.clone(),
            command: command_view(q),
            truncated,
            basis: basis.shown(),
            reason: a.reason.map(|r| r.chars().take(500).collect()),
            task: q.task.clone(),
            asked: asked.to_vec(),
            whole_run: (a.in_run.is_some()
                && group.is_none()
                && !truncated
                && sends::again(&q.preview.data).is_none())
            .then(|| about(q, &touched)),
            send: None,
            since: now,
            expires: now + limit.as_millis() as i64,
            digest: String::new(),
            askers: a.askers.iter().map(|x| x.by.app_id.clone()).collect(),
            optional: None,
            tap: None,
        };
        if let Some(c) = group {
            p.optional = Some(
                self.offer_group(&q.app_id, &c.group)
                    .map_err(RequestError::failed)?,
            );
        }
        // 看不全的不能算在“都允许”里
        let in_batch = match a.in_run {
            Some(r) if !truncated && group.is_none() && self.can_answer() => {
                r.allows(q, &touched, &need.rules, now)
            }
            _ => InBatch::No,
        };
        if let InBatch::Spent = in_batch {
            p.basis = format!("这次运行里你允许的 {} 次已经用完，再问你一次", sends::BATCH);
        }
        if p.whole_run.is_some() && !matches!(in_batch, InBatch::Yes) {
            p.send = self
                .send_offer(q, &touched, need)
                .map_err(RequestError::failed)?;
            if let (InBatch::Spent, Some(s)) = (&in_batch, &mut p.send) {
                let n = sends::BATCH;
                s.again = Some(format!(
                    "这次运行里你允许自动提交的 {n} 次已经用完，所以又问你"
                ));
            }
        }
        p.digest = digest(&p, &q.args);
        let event = a.in_run.and_then(|r| r.event);
        // 只有用户操作时能做的，重新运行也做不成，不留着等他之后批准
        let later = event.filter(|_| !touched.iter().any(|i| i.needs_tap()));
        // 不等了。一次运行只存第一个：重新运行时，后面的会当场再问
        let not_waiting = |why: &str| {
            let missed = |r: &AskedInRun| r.missed.swap(true, Ordering::Relaxed);
            if let (false, Some(event)) = (a.in_run.is_some_and(missed), later) {
                self.keep_unanswered(event, q, need, &p, Some(why))
                    .map_err(RequestError::failed)?;
            }
            Ok(no_answer(why.into()))
        };
        if !self.can_answer() {
            return not_waiting("没有人能答复：没有常驻进程，也不在终端里");
        }
        if let Some(r) = a.in_run {
            if let InBatch::Yes = in_batch {
                if q.capability == capability::SEND {
                    self.note_auto(q, a.request_id)
                        .map_err(RequestError::failed)?;
                }
                return Ok(Asked {
                    capability: ASK_USER.into(),
                    answer: Answer::Allow,
                    reason: "你批准过，这次运行里这一条都允许".into(),
                    model: None,
                });
            }
            if r.missed.load(Ordering::Relaxed) {
                let why = "这次运行里已经有一次没等到你答复，没有再问";
                return Ok(no_answer(why.into()));
            }
        }
        // agent 不受影响：你多半就在旁边，也不能之后重新运行
        if event.is_some() && !(self.options.reachable)() {
            return not_waiting("现在问不到你");
        }
        self.record_ask(a, ASK_USER, basis, None)?;
        // 等的时候进程可能突然没了，所以先存下来
        if let Some(event) = later {
            self.keep_unanswered(event, q, need, &p, None)
                .map_err(RequestError::failed)?;
        }
        // 不存下来：没等到答复的，那一下已经过去了
        p.tap = event.and_then(|e| self.approvals.tap_name(e));
        let title = format!("等你批准（{} 秒内）", limit.as_secs());
        let by = match p.askers.first() {
            Some(a) => format!("（由应用 {a} 引起）"),
            None => String::new(),
        };
        let body = format!(
            "{}{by}；查看和答复：wishledger ui 或 wishledger approvals",
            clip(&p.summary, 200)
        );
        let mut s = self.approvals.state.lock().unwrap();
        s.pending.insert(a.request_id, (p.clone(), None));
        drop(s);
        // 桌面版自己看待批准列表，通知里不带内容
        self.notify_here(&q.app_id, &title, &body);
        let gone = || self.closed(q).map(|_| CLOSED.into());
        let end = self.wait_for_answer(a, &gone, Instant::now() + limit);
        // 没有另外存过的（agent 的），下面几处什么也不做
        match end {
            End::Answered(answer, whole_run) => {
                if whole_run && let Some(r) = a.in_run {
                    r.allow((&p, self.now()), q, &touched, &need.rules);
                    let mut all = self.approvals.whole_runs.lock().unwrap();
                    all.retain(|w| w.strong_count() > 0);
                    let mine = Arc::downgrade(&r.allowed);
                    if !all.iter().any(|w| w.ptr_eq(&mine)) {
                        all.push(mine);
                    }
                }
                self.settled(a.request_id, true)
                    .map_err(RequestError::failed)?;
                Ok(answer)
            }
            End::Missed(why) => {
                if let Some(r) = a.in_run {
                    r.missed.store(true, Ordering::Relaxed);
                }
                self.missed(a.request_id, &why)
                    .map_err(RequestError::failed)?;
                Ok(no_answer(why))
            }
            End::Cancelled(why) => {
                self.settled(a.request_id, false)
                    .map_err(RequestError::failed)?;
                Ok(no_answer(why))
            }
        }
    }

    /// 在一张卡上问两样：给不给这一组用到时才要的权限，和现在要做的这一件。
    /// `need`：给了以后本来还要问的。
    pub(crate) fn ask_for_group(
        &self,
        a: &Asking,
        q: &DecideRequest,
        c: &Closed,
        need: Option<ToAsk>,
    ) -> RequestResult<Asked> {
        let mut why = ToAsk::user("");
        why.basis = c.basis();
        if let Some(n) = need {
            // 只是“往网站提交要先问你”的不用再说一遍
            if n.basis.text != sends::ASKS {
                let more = format!("；{}", n.basis.shown());
                why.basis.detail.get_or_insert_default().push_str(&more);
            }
            why.rules = n.rules;
        }
        (self.approvals.questions.lock().unwrap()).insert(a.request_id, q.clone());
        let answer = self.ask_user(a, q, &why, &[], Some(c));
        self.approvals
            .questions
            .lock()
            .unwrap()
            .remove(&a.request_id);
        answer
    }

    /// 这一组都有什么，和权限页上写的一样。
    fn offer_group(&self, app: &str, g: &Group) -> Result<OptionalOffer, String> {
        let active = self.app(app).map_err(|e| e.to_string())?;
        let config = active.and_then(|a| a.active).ok_or("应用没有启用")?;
        let mut items = self.look_at(app, &config, None)?.review.items;
        items.retain(|e| e.optional.as_ref() == Some(&g.name));
        Ok(OptionalOffer {
            name: g.name.clone(),
            title: g.title.clone(),
            items,
            fill: vec![],
        })
    }

    /// 批准往网站提交时还能怎样选。
    fn send_offer(
        &self,
        q: &DecideRequest,
        touched: &[&ItemNow],
        need: &ToAsk,
    ) -> DbResult<Option<SendOffer>> {
        let Some(site) = site(q) else {
            return Ok(None);
        };
        let active = self.app(&q.app_id)?.and_then(|a| a.active);
        let looked = active.and_then(|c| self.look_at(&q.app_id, &c, None).ok());
        let entries = looked.map(|l| l.review.items).unwrap_or_default();
        let mut mine = (entries.into_iter())
            .filter(|e| e.of.permission == capability::SEND)
            .filter(|e| touched.iter().any(|i| i.of == e.of));
        let Some(e) = mine.next() else {
            return Ok(None);
        };
        let by = q.by();
        let own = e.choice;
        // 别的应用请求它提交的，和它自己要提交的分开选
        let (choice, auto, notes) = match e.auto {
            Some(auto) if by.is_empty() => (e.choice, auto, e.opens),
            _ => {
                let i = touched.iter().find(|i| i.of == e.of);
                let (choice, auto) = self.chosen_for(&q.app_id, i.copied(), &e.of, &by)?;
                (choice, auto, self.opens_for(&by, e.allows))
            }
        };
        let n = auto.used;
        let again = match choice {
            // 别的规则要求问的，不是因为这些
            _ if !need.rules.is_empty() => None,
            Choice::Allow if auto.terms.when.is_some() && !q.tapped => {
                Some("你选的是只在你操作它时直接提交，这一次不是，所以问你".into())
            }
            Choice::Allow if auto.terms.per_day.most.is_some_and(|most| n >= most) => Some(
                format!("24 小时内已经自动提交 {n} 次，到了你定的上限，所以又问你"),
            ),
            _ if auto.expired => Some("你允许它自动提交的期限到了，所以又问你".into()),
            Choice::Ask if !by.is_empty() && own == Choice::Allow => {
                Some("你允许过的是它自己要提交的，这一次是别的应用请求它提交的，所以问你".into())
            }
            _ => None,
        };
        Ok(Some(SendOffer {
            site: site_shown(site, Some(&self.secret_specs()?)),
            batch: (touched.iter())
                .filter_map(|i| i.limits.as_ref()?.per_run())
                .fold(sends::BATCH, u32::min),
            // 只给了这一次的，谈不上以后
            always: need.rules.is_empty() && !self.only_once(q)?,
            again,
            auto,
            notes,
            full: e.allows_full,
        }))
    }

    /// 靠的是只给了这一次的权限。
    fn only_once(&self, q: &DecideRequest) -> DbResult<bool> {
        let lasting = DecideRequest {
            once: BTreeSet::new(),
            ..q.clone()
        };
        Ok(self.approver().closed(&lasting)?.is_some())
    }

    /// `gone`：现在已经不允许了的原因。
    fn wait_for_answer(
        &self,
        a: &Asking,
        gone: &dyn Fn() -> Option<String>,
        until: Instant,
    ) -> End {
        let mut s = self.approvals.state.lock().unwrap();
        loop {
            if let Some((_, Some(_))) = s.pending.get(&a.request_id) {
                let (_, answer) = s.pending.remove(&a.request_id).expect("刚查过");
                let (answer, whole_run) = answer.expect("刚查过");
                return End::Answered(answer, whole_run);
            }
            let left = until.saturating_duration_since(Instant::now());
            let end = if left.is_zero() {
                let seconds = self.limits().ask_user_time.as_secs();
                Some(End::Missed(format!("{seconds} 秒内没有答复")))
            } else if !self.can_answer() {
                Some(End::Missed("系统正在退出，请求作废".into()))
            } else {
                // 查应用状态要读数据库，不能占着待批准列表的锁
                drop(s);
                let c = (a.cancelled)().or_else(gone);
                s = self.approvals.state.lock().unwrap();
                c.map(End::Cancelled)
            };
            if matches!(s.pending.get(&a.request_id), Some((_, None))) {
                let busy = s.answering.contains(&a.request_id);
                if let Some(end) = end.filter(|_| !busy) {
                    s.pending.remove(&a.request_id);
                    return end;
                }
                let wait = match busy {
                    true => Duration::from_millis(20),
                    false => left.min(Duration::from_millis(300)),
                };
                s = self.approvals.changed.wait_timeout(s, wait).unwrap().0;
            }
        }
    }

    /// 现在已经不允许了的，依据是什么；查不了时为空。
    fn closed(&self, q: &DecideRequest) -> Option<Basis> {
        match self.approver().check(q).ok()? {
            Verdict::Final(d) if !d.allowed => Some(d.basis),
            _ => None,
        }
    }

    pub fn pending_approvals(&self) -> Vec<PendingApproval> {
        let s = self.approvals.state.lock().unwrap();
        s.pending
            .values()
            .filter(|(_, answer)| answer.is_none())
            .map(|(p, _)| p.clone())
            .collect()
    }

    pub(crate) fn whole_runs(&self) -> DbResult<Vec<WholeRun>> {
        let all = self.approvals.whole_runs.lock().unwrap().clone();
        let mut out = vec![];
        for list in all.iter().filter_map(Weak::upgrade) {
            for a in list.lock().unwrap().iter() {
                let left = a.send.as_ref().map(|(_, left)| *left);
                // 用完了，接下来又会问
                if left == Some(0) {
                    continue;
                }
                // 网址换过了，也会再问
                if let Some((mark, _)) = &a.send
                    && !self.still_there(mark)?
                {
                    continue;
                }
                let now = match self.approver().check(&a.q)? {
                    Verdict::Ask(need) if need.rules.is_subset(&a.rules) => {
                        Verdict::Final(Decision {
                            allowed: true,
                            basis: need.basis,
                            asked: vec![],
                        })
                    }
                    v => v,
                };
                out.push(WholeRun {
                    request: a.request,
                    run: a.run,
                    app: a.app.clone(),
                    what: a.what.clone(),
                    since: a.since,
                    used: a.used,
                    left,
                    now,
                });
            }
        }
        Ok(out)
    }

    /// 收回一次“这次运行里都允许”：那次运行接下来又会问。
    pub(crate) fn end_whole_run(&self, request: i64) -> CommandResult<()> {
        let all = self.approvals.whole_runs.lock().unwrap().clone();
        let mut found = false;
        for list in all.iter().filter_map(Weak::upgrade) {
            list.lock().unwrap().retain(|a| {
                found |= a.request == request;
                a.request != request
            });
        }
        match found {
            true => Ok(()),
            false => Err(CommandError::new(
                CommandErrorCode::NotFound,
                "那次运行已经结束，或已经收回了",
            )),
        }
    }

    /// 正在等的请求的编号。
    pub(crate) fn waiting_ids(&self) -> Vec<i64> {
        let s = self.approvals.state.lock().unwrap();
        let waiting = s.pending.iter().filter(|(_, (_, answer))| answer.is_none());
        waiting.map(|(id, _)| *id).collect()
    }

    /// 用户的答复。必须对应看过的那份请求，而且只能答复一次。
    /// 返回要告诉用户的话，如密钥存成了明文。
    pub fn answer(&self, id: i64, digest: &str, said: Said) -> CommandResult<Option<String>> {
        let Said {
            allow,
            note,
            whole_run,
            always,
            optional,
        } = said;
        self.check_per_day(always.map(|a| PerDay { most: a.most }))?;
        let mut notice = None;
        let Some(_answering) = self.approvals.answering(id) else {
            return Err(CommandError::new(
                CommandErrorCode::Stale,
                "这个请求正在别处答复",
            ));
        };
        let q = self.approvals.questions.lock().unwrap().get(&id).cloned();
        if allow
            && !self.is_filling(id)
            && let Some(basis) = q.as_ref().and_then(|q| self.closed(q))
        {
            return Err(CommandError::new(
                CommandErrorCode::Stale,
                format!("已经不允许了，这次批准没有生效：{}", basis.shown()),
            ));
        }
        if let Some(always) = always {
            let waits = {
                let s = self.approvals.state.lock().unwrap();
                let p = s.pending.get(&id);
                let p = p.filter(|(p, answer)| answer.is_none() && p.digest == digest);
                p.map(|(p, _)| p.send.as_ref().is_some_and(|s| s.always))
            };
            // 不是正在等的、看到的不是这一份的，下面会报错
            if let Some(can) = waits {
                let q = (q.as_ref())
                    .filter(|_| allow && !whole_run && can)
                    .ok_or_else(|| {
                        CommandError::new(CommandErrorCode::Invalid, "这个请求不能选“以后都允许”")
                    })?;
                let approver = self.approver();
                let mut items = approver.touched(q);
                items.retain(|i| i.of.permission == capability::SEND);
                // 先改好再答复：应用接着提交的就不会又来问
                let site = site(q).unwrap_or_default();
                self.always_send(&q.app_id, &items, site, &q.by(), always)?;
            }
        }
        if let Some(o) = optional {
            let group = {
                let s = self.approvals.state.lock().unwrap();
                let p = s.pending.get(&id);
                let p = p.filter(|(p, answer)| answer.is_none() && p.digest == digest);
                p.map(|(p, _)| {
                    let o = p.optional.as_ref().filter(|_| !(allow && p.truncated));
                    o.map(|o| (o.name.clone(), !o.fill.is_empty()))
                })
            };
            // 不是正在等的、看到的不是这一份的，下面会报错
            if let Some(group) = group {
                let fits = allow == (o == OptionalAnswer::Give) && !whole_run && always.is_none();
                let (Some((name, fill)), Some(q), true) = (group, &q, fits) else {
                    return Err(CommandError::new(
                        CommandErrorCode::Invalid,
                        "这个请求不能这样答复：“给它”要和批准一起，“不给”要和拒绝一起",
                    ));
                };
                // 先存好再答复：应用接着做的就不会又来问
                match (fill, o) {
                    (true, OptionalAnswer::Give) => notice = self.save_filled(id, digest)?,
                    _ => self.answer_optional(&q.app_id, &name, &q.items, o)?,
                }
            }
        } else if allow && self.is_filling(id) {
            return Err(CommandError::new(
                CommandErrorCode::Invalid,
                "这张卡要填好设置、选“给它”",
            ));
        }
        let mut s = self.approvals.state.lock().unwrap();
        match s.pending.get_mut(&id) {
            Some((p, None)) if p.digest != digest => Err(CommandError::new(
                CommandErrorCode::Stale,
                "这个请求和你看到的不一样，请重新查看",
            )),
            Some((p, None)) if allow && p.truncated => Err(CommandError::new(
                CommandErrorCode::Invalid,
                "内容太长，没有显示完整，不能批准；拒绝它，让对方分成几次",
            )),
            Some((p, None)) if whole_run && (!allow || p.whole_run.is_none()) => {
                Err(CommandError::new(
                    CommandErrorCode::Invalid,
                    "这个请求不能选“这次运行里都允许”",
                ))
            }
            Some((_, answer @ None)) => {
                let note = match (whole_run, always) {
                    (true, _) => "这次运行里，这一条都允许".into(),
                    (_, Some(_)) => "以后都允许".into(),
                    _ if optional == Some(OptionalAnswer::Give) => GAVE.into(),
                    _ if optional == Some(OptionalAnswer::Refuse) => REFUSED_IT.into(),
                    _ => note.chars().take(1000).collect(),
                };
                let asked = Asked {
                    capability: ASK_USER.into(),
                    answer: if allow { Answer::Allow } else { Answer::Deny },
                    reason: note,
                    model: None,
                };
                *answer = Some((asked, whole_run));
                self.approvals.changed.notify_all();
                Ok(notice)
            }
            _ => {
                drop(s);
                let asked = self
                    .store
                    .records("request_id = ?1 AND type = 'ask' ORDER BY id LIMIT 1", [id])?;
                Err(if asked.is_empty() {
                    CommandError::new(CommandErrorCode::NotFound, "没有这个待批准的请求")
                } else {
                    CommandError::new(
                        CommandErrorCode::Stale,
                        "这个请求已经答复过、过期了，或已经不允许了，这次答复没有生效",
                    )
                })
            }
        }
    }

    pub fn llm_config(&self, what: LlmUse) -> crate::ledger::DbResult<LlmConfig> {
        Ok(self
            .config(what.key())?
            .unwrap_or_else(|| LlmConfig::default_for(what)))
    }

    pub fn can_answer(&self) -> bool {
        self.answering.load(Ordering::Relaxed)
    }

    /// 之后不再有人能答复：正在等的请求作废。
    pub fn stop_answering(&self) {
        self.answering.store(false, Ordering::Relaxed);
        self.approvals.changed.notify_all();
    }
}
