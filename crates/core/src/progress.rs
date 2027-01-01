//! 进度：许愿、解释、试问、应用里的对话、复制大文件正做到哪一步。只在内存里，不进账本，也不存盘，
//! 应用和 agent 拿不到。模型写到一半的话是不可信的，界面照样转义。

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    builtin::changes::diff,
    core::Core,
    examples::Trying,
    explain::{self, Said},
    ledger::DbResult,
    manifest::Package,
    model_stream::{AnswerProgress, Called, Live, Seen},
    models::{Model, ModelParams, WISH},
    partial::complete,
    text::clip,
    wish::{
        Wish, WishPlan, WishStage, WishStatus,
        draft::{EXAMPLES as EXAMPLES_FILE, MANIFEST as MANIFEST_FILE, SOURCE as SOURCE_FILE},
    },
};

/// 看前几次的用时。
const RECENT: i64 = 5;
/// 回答里写代码的字段，和它在应用包里的名字。
const SOURCE: &str = "source";
const MAIN: &str = "main";
/// 写出的词元数比这少的，多半是问了个问题或说做不到，不能当写应用的参考；0 是对方没有报告。
const SHORT: i64 = 1000;
const MAX_MESSAGE: usize = 4000;
/// 写到一半的代码：一次最多给多少字节，一共最多给多少。应用的代码最长也就这么多，再长的反正通不过检查。
const CODE_PIECE: usize = 64 << 10;
const MAX_CODE: usize = 256 << 10;
/// 上一次为什么没通过：最多给几条，每条多少字。
const MAX_WHY: usize = 20;
const MAX_WHY_TEXT: usize = 1000;
/// 逐条打勾：最多给几条，名称多少字。
const MAX_TRIED: usize = 40;
const MAX_TRIED_NAME: usize = 80;

/// 许愿写一次分成的几步，按发生的先后。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// 还没有发出去：刚要发，或在等别的提问答完
    Queued,
    /// 发出去了，还没有回音
    Waiting,
    /// 用外部命令写，写完才看得到
    External,
    /// 想怎么做；`size` 是已经想了多少字
    Thinking,
    /// 写说明
    Message,
    /// 写清单
    Manifest,
    /// 写代码；`size` 是写到第几行
    Code,
    /// 写例子；`size` 是写到第几个
    Examples,
    /// 检查类型
    Types,
    /// 跑例子
    TryExamples,
    /// 修一次运行时：用旧代码跑新例子，看是不是真的修好了
    Prove,
    /// 查说明
    Guide,
    /// 看写到现在的样子
    Read,
    /// 换掉一段；`size` 是第几处
    Edit,
    /// 说打算
    Plan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Step {
    pub kind: StepKind,
    /// 用了多少毫秒；最后一步还在进行
    pub ms: u64,
    pub size: Option<u64>,
}

/// 写完并检查过的一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Attempt {
    pub ms: u64,
    /// 检查出几个问题
    pub problems: usize,
    /// 修一次运行时：通过了检查，但没有证明修好了，所以请它再写一次
    pub unproven: bool,
}

/// 检查时试过的一种情况。通过没有由系统照真的结果写，模型说了不算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TriedNow {
    /// 例子的名称，模型写的；空的是系统自动试的每个按钮和表单
    pub name: Option<String>,
    pub state: TriedState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriedState {
    Passed,
    /// 没有通过，接着会改
    Failed,
    /// 改过了，还没有重新试到
    Again,
}

/// 一次许愿正做到哪一步。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WishProgress {
    /// 从用户说完话到现在多少毫秒
    pub ms: u64,
    /// 前几次没有写对的；现在是下一次，在改上一次的问题
    pub before: Vec<Attempt>,
    pub steps: Vec<Step>,
    /// 这个模型前几次许愿时写一次，最快和最慢各用了多少毫秒；写过的太少则为空
    pub recent_ms: Option<(u64, u64)>,
    /// 现在这一次写得已经比那几次都久；检查用的时间不算
    pub slower: bool,
    /// 模型写的说明，可能还没写完；还没有检查
    pub message: Option<String>,
    /// 模型说的打算，可能还没写完；只给用户看
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<WishPlan>,
    /// 最近一次检查里逐个试的；还没有检查过则为空
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<TriedNow>,
    /// 一共几个例子要试，不算自动试的
    #[serde(default)]
    pub to_try: usize,
    /// 思考的最后一段；要了才给
    pub thinking: Option<String>,
    /// 写到一半的代码；要了才给，用外部命令写的没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<CodeProgress>,
}

/// 上次看代码看到哪里，接着要后面的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CodeSeen {
    /// 上次的 `CodeProgress::mark`；第一次写空的
    #[serde(default)]
    pub mark: String,
    /// 上次的 `CodeProgress::next`
    #[serde(default)]
    pub from: usize,
    /// 代码写完了的话，也要和以前的比出改了哪几行
    #[serde(default)]
    pub changes: bool,
}

/// 模型写到一半的代码。没有检查过，也没有运行过，只当文字显示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CodeProgress {
    /// 是哪一遍写的；和上次的不同就是从头写了，前面的要换掉
    pub mark: String,
    /// `text` 从第几个字节开始
    pub from: usize,
    pub text: String,
    /// 下次从这里接着要
    pub next: usize,
    /// 代码写完了，在写别的或在检查
    pub whole: bool,
    /// 太长，后面的不给了
    pub cut: bool,
    /// 上一次为什么没有通过检查
    pub why: Vec<String>,
    /// 改了哪几行；写完了、要了、有可比的才有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<CodeChanges>,
}

/// 刚写完的代码和以前的比，由系统比出来。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CodeChanges {
    /// 和应用的哪个版本比；空的是和这次许愿里上一次写的比
    pub version: Option<u32>,
    /// 空的是一个字也没变
    pub diff: String,
}

/// 一次解释正做到哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExplainProgress {
    pub explanation: i64,
    pub answer: AnswerProgress,
    /// 已经说出来的，还没有核对；还看不出来时为空
    pub said: Option<Said>,
}

/// 一次试问正做到哪里。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrialProgress {
    pub config: String,
    /// 临时改的参数
    pub params: Option<ModelParams>,
    pub answer: AnswerProgress,
}

/// 一次对话的回答正写到哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChatProgress {
    /// 哪个请求；停止时用它
    pub request: i64,
    /// 在问的那套模型配置的名字
    pub model: String,
    /// 还没有得到允许：在等用户或模型审批
    pub asking: bool,
    /// 已经点了停止，正在断开
    pub stopping: bool,
    pub answer: AnswerProgress,
    /// `text` 从第几个字节开始；和要的不同时，前面的要换掉
    pub from: usize,
    /// 新写出来的，还没有写完
    pub text: String,
    /// 下次从这里接着要
    pub next: usize,
}

/// 一次运行里复制文件、算校验和做到哪里了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileProgress {
    /// 哪次运行；停止时用它
    pub run: i64,
    pub app: String,
    pub capability: String,
    /// 最近的一个文件
    pub path: String,
    pub size: u64,
    pub done: u64,
    /// 这个文件用了多少毫秒
    pub ms: u64,
    /// 还在做它；否则做完了，应用在做别的
    pub active: bool,
    /// 这次运行里已经复制好几个，一共多少字节
    pub copies: u64,
    pub copied: u64,
    /// 已经点了停止
    pub stopping: bool,
}

/// 一次运行（或执行一份计划）里对文件做的事：一共做了多少，用户有没有要它停。
#[derive(Default)]
pub struct FileWork {
    /// 见 `Run::halted`
    pub halted: Arc<AtomicBool>,
    /// 复制好几个，多少字节
    pub copies: AtomicU64,
    pub copied: AtomicU64,
    /// 算校验和读了多少字节
    pub summed: AtomicU64,
    /// 往回收站放了几个
    pub trashed: AtomicU64,
    /// 预演里算好要往每个磁盘（设备号）放多少字节
    pub planned: Mutex<HashMap<u64, u64>>,
}

/// 正在复制或正在读的一个文件。
pub(crate) struct FileNow {
    app: String,
    capability: String,
    path: String,
    size: u64,
    pub done: AtomicU64,
    began: Instant,
    /// 做完用了多少毫秒；0 是还在做
    took: AtomicU64,
}

impl FileNow {
    /// 做完了，或没有做成。
    pub fn end(&self) {
        let ms = self.began.elapsed().as_millis() as u64;
        self.took.store(ms.max(1), Ordering::Relaxed);
    }
}

type Filing = (Weak<FileWork>, Arc<FileNow>);

/// 正在进行的。
#[derive(Default)]
pub struct Board {
    /// 按运行的编号。运行结束后 `FileWork` 没有了，这一条也就不算了
    files: Mutex<HashMap<i64, Filing>>,
    wishes: Mutex<HashMap<i64, Tracker>>,
    explains: Mutex<HashMap<String, Explaining>>,
    /// 每个应用一次只做一件事，所以最多一个
    chats: Mutex<HashMap<String, Arc<Chat>>>,
}

/// 一次带着对话的提问，从送审到答完。
pub(crate) struct Chat {
    pub request: i64,
    model: String,
    allowed: AtomicBool,
    pub live: Arc<Live>,
    /// 这次运行的，见 `Run::halted`
    halted: Arc<AtomicBool>,
}

impl Chat {
    /// 得到允许，要问了。
    pub fn allow(&self) {
        self.allowed.store(true, Ordering::Relaxed);
    }

    pub fn halted(&self) -> bool {
        self.halted.load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
struct Tracker {
    began: Instant,
    before: Vec<Attempt>,
    /// 上一次写的代码，和为什么没通过
    last: Option<Arc<Last>>,
    /// 用工具改草稿时：草稿里的代码
    draft: Option<Arc<Now>>,
    /// 说过的打算
    plan: Option<WishPlan>,
    tried: Vec<TriedNow>,
    to_try: usize,
    /// 现在写的这一次
    round: Round,
}

/// 草稿里现在的代码。
struct Now {
    source: String,
    /// 换过几次；0 是还没有动过，不给看
    times: u32,
}

struct Last {
    source: Option<String>,
    why: Vec<String>,
}

#[derive(Clone)]
struct Round {
    began: Instant,
    /// 没有表示用外部命令，或还没有准备好
    live: Option<Arc<Live>>,
    /// 用工具改草稿时，要问好几轮：前几轮做过的
    past: Vec<Step>,
    /// 前几轮一共换了几处
    edits: u64,
    /// 这一轮开始时，草稿里的代码换过几次
    times: u32,
    external: bool,
    recent_ms: Option<(u64, u64)>,
    types: Option<Instant>,
    examples: Option<Instant>,
    prove: Option<Instant>,
}

struct Explaining {
    id: i64,
    live: Arc<Live>,
    package: Arc<Package>,
}

impl Round {
    fn new() -> Self {
        Self {
            began: Instant::now(),
            live: None,
            past: vec![],
            edits: 0,
            times: 0,
            external: false,
            recent_ms: None,
            types: None,
            examples: None,
            prove: None,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn ms(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_millis() as u64
}

impl Board {
    /// 许愿的状态变了：跟着换到下一步，做完就不再记着。
    pub(crate) fn wish(&self, w: &Wish) {
        let mut all = lock(&self.wishes);
        if w.status != WishStatus::Working {
            all.remove(&w.id);
            return;
        }
        let now = Instant::now();
        let t = all.entry(w.id).or_insert_with(|| Tracker {
            began: now,
            before: vec![],
            last: None,
            draft: None,
            plan: None,
            tried: vec![],
            to_try: 0,
            round: Round::new(),
        });
        match w.stage {
            Some(WishStage::Checking) => {
                t.round.types.get_or_insert(now);
            }
            // 检查过又开始写：上一次没有写对
            Some(WishStage::Writing) if t.round.types.is_some() => {
                t.before.push(Attempt {
                    ms: ms(t.round.began, now),
                    problems: w.calls.last().map_or(0, |c| c.problems.len()),
                    // 别的都没有问题才会走到证明这一步
                    unproven: t.round.prove.is_some(),
                });
                let why = w.calls.last().map_or(&[][..], |c| &c.problems);
                t.last = Some(Arc::new(Last {
                    source: match &t.draft {
                        Some(d) => Some(d.source.clone()),
                        None => t.round.live.as_deref().and_then(source_of),
                    },
                    why: (why.iter().take(MAX_WHY))
                        .map(|p| clip(p, MAX_WHY_TEXT))
                        .collect(),
                }));
                // 改了名称或去掉了的，这次没有试到
                t.tried.retain(|x| x.state != TriedState::Again);
                t.round = Round::new();
            }
            _ => {}
        }
    }

    /// 要用外部命令写了：写完才看得到。
    pub(crate) fn wish_external(&self, id: i64) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            t.round.external = true;
        }
    }

    /// 用工具改草稿：开始时，和每次改了代码以后，草稿里的代码。`seen`：可以给用户看了。
    pub(crate) fn wish_draft(&self, id: i64, source: &str, seen: bool) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            let times = t.draft.as_ref().map_or(0, |d| d.times) + u32::from(seen);
            t.draft = Some(Arc::new(Now {
                source: source.into(),
                times,
            }));
        }
    }

    /// 模型说了打算。
    pub(crate) fn wish_plan(&self, id: i64, plan: WishPlan) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            t.plan = Some(plan);
        }
    }

    /// 模型用不了工具，改为整份写，从头记起。
    pub(crate) fn wish_whole(&self, id: i64) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            t.draft = None;
            t.tried.clear();
            t.round = Round::new();
        }
    }

    /// 类型检查完了，开始跑例子；之后试完一个说一声。
    pub(crate) fn wish_trying(&self, id: i64, now: Trying) {
        let mut all = lock(&self.wishes);
        let Some(t) = all.get_mut(&id) else { return };
        let (name, passed) = match now {
            Trying::Start(all) => {
                t.round.examples = Some(Instant::now());
                t.to_try = all;
                // 代码改过，上次的不算数了
                for x in &mut t.tried {
                    x.state = TriedState::Again;
                }
                return;
            }
            Trying::Done { name, passed } => (Some(clip(name, MAX_TRIED_NAME)), passed),
            Trying::Buttons { passed } => (None, passed),
        };
        let state = match passed {
            true => TriedState::Passed,
            false => TriedState::Failed,
        };
        let again = |x: &&mut TriedNow| x.state == TriedState::Again && x.name == name;
        let room = t.tried.len() < MAX_TRIED;
        match t.tried.iter_mut().find(again) {
            Some(x) => x.state = state,
            None if room => t.tried.push(TriedNow { name, state }),
            None => {}
        }
    }

    /// 都通过了，开始核对是不是真的修好了。
    pub(crate) fn wish_prove(&self, id: i64) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            t.round.prove = Some(Instant::now());
        }
    }

    /// 开始一次带着对话的提问；丢掉返回值就不再记着。
    pub(crate) fn chatting(
        &self,
        app: &str,
        request: i64,
        model: String,
        halted: Arc<AtomicBool>,
    ) -> ChatGuard<'_> {
        let chat = Arc::new(Chat {
            request,
            model,
            allowed: AtomicBool::new(false),
            live: Arc::default(),
            halted,
        });
        lock(&self.chats).insert(app.into(), chat.clone());
        ChatGuard {
            board: self,
            app: app.into(),
            chat,
        }
    }

    /// 一次运行开始复制或读一个文件。
    pub(crate) fn filing(
        &self,
        (run, work): (i64, &Arc<FileWork>),
        app: &str,
        capability: &str,
        (path, size): (&str, u64),
    ) -> Arc<FileNow> {
        let now = Arc::new(FileNow {
            app: app.into(),
            capability: capability.into(),
            path: path.into(),
            size,
            done: AtomicU64::new(0),
            began: Instant::now(),
            took: AtomicU64::new(0),
        });
        let mut all = lock(&self.files);
        all.retain(|_, (w, _)| w.strong_count() > 0);
        all.insert(run, (Arc::downgrade(work), now.clone()));
        now
    }

    /// 开始解释；丢掉返回值就不再记着。
    pub(crate) fn explaining(&self, app: &str, id: i64, package: Package) -> ExplainGuard<'_> {
        let live = Arc::new(Live::default());
        let e = Explaining {
            id,
            live: live.clone(),
            package: package.into(),
        };
        lock(&self.explains).insert(app.into(), e);
        ExplainGuard {
            board: self,
            app: app.into(),
            live,
        }
    }
}

pub(crate) struct ChatGuard<'a> {
    board: &'a Board,
    app: String,
    pub chat: Arc<Chat>,
}

impl Drop for ChatGuard<'_> {
    fn drop(&mut self) {
        lock(&self.board.chats).remove(&self.app);
    }
}

pub(crate) struct ExplainGuard<'a> {
    board: &'a Board,
    app: String,
    pub live: Arc<Live>,
}

impl Drop for ExplainGuard<'_> {
    fn drop(&mut self) {
        lock(&self.board.explains).remove(&self.app);
    }
}

impl Core {
    /// 许愿要用这个模型写一次了。
    pub(crate) fn wish_live(&self, id: i64, m: &Model) -> DbResult<Arc<Live>> {
        let recent = self.recent_ms(m)?;
        let live = Arc::new(Live::default());
        if let Some(t) = lock(&self.progress.wishes).get_mut(&id) {
            if let Some(d) = &t.draft {
                // 一轮长短差很多，和以前的比不出什么
                if let Some(old) = &t.round.live {
                    let edits = old.seen().calls.iter().filter(|c| c.name == "edit").count();
                    t.round.past = steps(&t.round, Instant::now());
                    // 很快就有回音的不必留着
                    let wait = |k| matches!(k, StepKind::Queued | StepKind::Waiting);
                    t.round.past.retain(|s| !wait(s.kind) || s.ms > 3000);
                    t.round.edits += edits as u64;
                }
                t.round.times = d.times;
            } else {
                t.round.recent_ms = recent;
            }
            t.round.live = Some(live.clone());
        }
        Ok(live)
    }

    /// 这个模型前几次许愿时写一次多久。
    fn recent_ms(&self, m: &Model) -> DbResult<Option<(u64, u64)>> {
        let all: Vec<u64> = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT ms FROM model_calls WHERE use = ?1 AND service = ?2 AND model = ?3
                 AND NOT running AND NOT failed AND (output = 0 OR output >= ?5) ORDER BY time DESC LIMIT ?4",
            )?
            .query_map(
                params![WISH, m.config.service, m.config.model, RECENT, SHORT],
                |r| r.get::<_, i64>(0).map(|n| n.max(0) as u64),
            )?
            .collect()
        })?;
        Ok(range(&all))
    }

    /// 没有在进行则为空。`thinking`：也要思考的内容；`code`：也要写到一半的代码，从这里接着。
    pub fn wish_progress(
        &self,
        id: i64,
        thinking: bool,
        code: Option<&CodeSeen>,
    ) -> Option<WishProgress> {
        let t = lock(&self.progress.wishes).get(&id).cloned()?;
        let now = Instant::now();
        let live = t.round.live.as_deref();
        let message = live.and_then(|l| {
            let calls = l.seen().calls;
            let told = (calls.iter().rev()).find(|c| c.name == "check" || c.name == "reply");
            let v = complete(&told.map_or_else(|| l.text(), |c| c.arguments.clone()))?;
            let m = v["message"].as_str()?.trim();
            (!m.is_empty()).then(|| clip(m, MAX_MESSAGE))
        });
        // 正在说的也给，不等它说完
        let saying = live.and_then(|l| {
            let calls = l.seen().calls;
            let c = calls.iter().rev().find(|c| c.name == "plan")?;
            WishPlan::read(&complete(&c.arguments)?)
        });
        let plan = saying.or_else(|| t.plan.clone());
        let steps = steps(&t.round, now);
        let code = code.and_then(|seen| self.code_progress(id, &t, seen));
        Some(WishProgress {
            ms: ms(t.began, now),
            before: t.before,
            slower: slower(&steps, t.round.recent_ms),
            steps,
            recent_ms: t.round.recent_ms,
            message,
            plan,
            tried: t.tried,
            to_try: t.to_try,
            thinking: live
                .filter(|_| thinking)
                .map(Live::thinking)
                .filter(|t| !t.is_empty()),
            code,
        })
    }

    fn code_progress(&self, id: i64, t: &Tracker, seen: &CodeSeen) -> Option<CodeProgress> {
        let live = t.round.live.as_deref()?;
        let now = live.seen();
        let (source, mark, whole) = match &t.draft {
            Some(d) => match writing(&now).filter(|_| d.times == t.round.times) {
                // 换上以后就是下一次的，看的人接着看，不用重来
                Some((s, whole)) => (s, format!("{}.{}", d.times + 1, now.times), whole),
                None => {
                    let s = match d.times {
                        0 => String::new(),
                        _ => d.source.clone(),
                    };
                    (s, format!("{}.1", d.times), d.times > 0)
                }
            },
            None => (
                source_of(live).unwrap_or_default(),
                now.times.to_string(),
                // 后面又写了别的字段，代码就是写完了
                (now.fields.iter().position(|(f, _)| f.name == SOURCE))
                    .is_some_and(|i| i + 1 < now.fields.len()),
            ),
        };
        let mark = format!("{}.{mark}", t.before.len());
        let whole = whole || t.round.types.is_some();
        let all = upto(&source, MAX_CODE);
        let from = match seen.mark == mark && all.is_char_boundary(seen.from) {
            true => seen.from,
            false => 0,
        };
        let text = upto(&all[from..], CODE_PIECE);
        let cut = all.len() < source.len();
        let changes = (seen.changes && whole && !cut)
            .then(|| self.code_changes(id, t, &source))
            .flatten();
        Some(CodeProgress {
            mark,
            from,
            text: text.into(),
            next: from + text.len(),
            whole,
            cut,
            why: t.last.as_ref().map_or(vec![], |l| l.why.clone()),
            changes,
        })
    }

    /// 写过一次的和上一次比，看它怎样改问题；第一次写的和要改的版本比。
    fn code_changes(&self, id: i64, t: &Tracker, source: &str) -> Option<CodeChanges> {
        let (version, old) = match t.last.as_ref().and_then(|l| l.source.as_ref()) {
            Some(s) => (None, s.clone()),
            None => {
                let base = self.wish(id).ok()?.base?;
                let (mut p, _) = self.package(&base.app, base.version).ok()??;
                (Some(base.version), p.sources.remove(MAIN)?)
            }
        };
        let diff = match old == source {
            true => String::new(),
            false => diff("main.ts", Some(old.as_bytes()), Some(source.as_bytes())).0,
        };
        Some(CodeChanges { version, diff })
    }

    /// 这个应用正在进行的对话；没有则为空。`request`、`from`：上次看到哪个请求的哪里。
    pub fn chat_progress(
        &self,
        app: &str,
        request: Option<i64>,
        from: usize,
    ) -> Option<ChatProgress> {
        let c = lock(&self.progress.chats).get(app)?.clone();
        let all = c.live.text();
        let from = match request == Some(c.request) && all.is_char_boundary(from) {
            true => from,
            false => 0,
        };
        Some(ChatProgress {
            request: c.request,
            model: c.model.clone(),
            asking: !c.allowed.load(Ordering::Relaxed),
            stopping: c.halted(),
            answer: c.live.progress(),
            from,
            text: all[from..].into(),
            next: all.len(),
        })
    }

    /// 停止正在进行的对话。已经答完了就什么也不做，返回 false。
    pub fn stop_chat(&self, app: &str, request: i64) -> bool {
        let chats = lock(&self.progress.chats);
        let c = chats.get(app).filter(|c| c.request == request);
        c.inspect(|c| c.halted.store(true, Ordering::Relaxed))
            .is_some()
    }

    /// 正在复制、读大文件的运行；`app` 为空是全部应用的。
    pub fn file_progress(&self, app: Option<&str>) -> Vec<FileProgress> {
        let mut all: Vec<_> = (lock(&self.progress.files).iter())
            .filter(|(_, (_, now))| app.is_none_or(|a| a == now.app))
            .filter_map(|(run, (work, now))| {
                let work = work.upgrade()?;
                let took = now.took.load(Ordering::Relaxed);
                Some(FileProgress {
                    run: *run,
                    app: now.app.clone(),
                    capability: now.capability.clone(),
                    path: now.path.clone(),
                    size: now.size,
                    done: now.done.load(Ordering::Relaxed),
                    ms: match took {
                        0 => ms(now.began, Instant::now()),
                        ms => ms,
                    },
                    active: took == 0,
                    copies: work.copies.load(Ordering::Relaxed),
                    copied: work.copied.load(Ordering::Relaxed),
                    stopping: work.halted.load(Ordering::Relaxed),
                })
            })
            .collect();
        all.sort_by_key(|p| p.run);
        all
    }

    /// 停止一次运行里的复制：做到一半的那个不留下，后面的不再做。运行已经结束就什么也不做。
    pub fn stop_files(&self, run: i64) {
        let all = lock(&self.progress.files);
        if let Some(w) = all.get(&run).and_then(|(w, _)| w.upgrade()) {
            w.halted.store(true, Ordering::Relaxed);
        }
    }

    pub fn explain_progress(&self, app: &str) -> Option<ExplainProgress> {
        let (id, live, package) = {
            let all = lock(&self.progress.explains);
            let e = all.get(app)?;
            (e.id, e.live.clone(), e.package.clone())
        };
        let said = complete(&live.text())
            .filter(Value::is_object)
            .and_then(|v| explain::prompt::parse(&v.to_string(), &package))
            .map(|(said, _)| said);
        Some(ExplainProgress {
            explanation: id,
            answer: live.progress(),
            said,
        })
    }
}

/// 写到现在的代码。
fn source_of(live: &Live) -> Option<String> {
    match complete(&live.text())?[SOURCE].take() {
        Value::String(s) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// 正在用 `write` 写的代码，和写完了没有。
fn writing(now: &Seen) -> Option<(String, bool)> {
    let at = (now.calls.iter())
        .rposition(|c| c.name == "write" && file_of(c) == Some(StepKind::Code))?;
    let mut v = complete(&now.calls[at].arguments)?;
    match v["content"].take() {
        Value::String(s) if !s.is_empty() => Some((s, at + 1 < now.calls.len())),
        _ => None,
    }
}

/// 写到一半的参数里说的是哪个文件：只认草稿里的三个。
fn file_of(c: &Called) -> Option<StepKind> {
    let v = complete(&c.arguments)?;
    Some(match v["file_path"].as_str()? {
        MANIFEST_FILE => StepKind::Manifest,
        SOURCE_FILE => StepKind::Code,
        EXAMPLES_FILE => StepKind::Examples,
        _ => return None,
    })
}

/// 一次工具调用算哪一步。
fn step_of(c: &Called) -> Option<StepKind> {
    Some(match c.name.as_str() {
        "plan" => StepKind::Plan,
        "guide" => StepKind::Guide,
        "read" => StepKind::Read,
        "edit" => StepKind::Edit,
        "write" => file_of(c)?,
        "check" | "reply" => StepKind::Message,
        _ => return None,
    })
}

/// 开头最多这么多字节，不切开一个字。
fn upto(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

/// 最快和最慢的。只说发生过的，不推测这次要多久：同一个模型，简单的和难的需求能差几倍。
/// 不到 3 次就不说。
fn range(all: &[u64]) -> Option<(u64, u64)> {
    let all = Some(all).filter(|a| a.len() >= 3)?;
    Some((*all.iter().min()?, *all.iter().max()?))
}

/// 从发出去到写完，已经比前几次都久。
fn slower(steps: &[Step], recent: Option<(u64, u64)>) -> bool {
    use StepKind::*;
    let writing = (steps.iter())
        .filter(|s| !matches!(s.kind, Queued | Types | TryExamples | Prove))
        .map(|s| s.ms)
        .sum::<u64>();
    recent.is_some_and(|(_, most)| writing > most)
}

fn steps(r: &Round, now: Instant) -> Vec<Step> {
    let mut all: Vec<(StepKind, Instant, Option<u64>)> = vec![];
    match &r.live {
        None if r.external => all.push((StepKind::External, r.began, None)),
        None => all.push((StepKind::Queued, r.began, None)),
        Some(l) => {
            let s = l.seen();
            match s.began {
                None => all.push((StepKind::Queued, r.began, None)),
                Some(t) => all.push((StepKind::Waiting, t, None)),
            }
            if let Some(t) = s.thinking_from {
                all.push((StepKind::Thinking, t, Some(s.thinking.chars)));
            }
            for (f, t) in s.fields {
                let kind = match f.name.as_str() {
                    "manifest" => StepKind::Manifest,
                    SOURCE => StepKind::Code,
                    "examples" => StepKind::Examples,
                    _ => StepKind::Message,
                };
                let size = matches!(kind, StepKind::Code | StepKind::Examples).then_some(f.count);
                // 同一步的几个字段算一步；写完例子又写说明之类的，不再退回去
                if !all.iter().any(|(k, ..)| *k == kind) {
                    all.push((kind, t, size));
                }
            }
        }
    }
    if let Some(l) = &r.live {
        let mut edits = r.edits;
        for c in l.seen().calls {
            let Some(kind) = step_of(&c) else { continue };
            let size = match kind {
                StepKind::Edit => {
                    edits += 1;
                    Some(edits)
                }
                StepKind::Code => complete(&c.arguments)
                    .and_then(|v| Some(v["content"].as_str()?.lines().count() as u64)),
                _ => None,
            };
            // 接连几处算一步
            match all.last_mut().filter(|(k, ..)| *k == kind) {
                Some(last) => last.2 = size,
                None => all.push((kind, c.began, size)),
            }
        }
    }
    all.extend(r.types.map(|t| (StepKind::Types, t, None)));
    all.extend(r.examples.map(|t| (StepKind::TryExamples, t, None)));
    all.extend(r.prove.map(|t| (StepKind::Prove, t, None)));
    let ends: Vec<_> = (all.iter().skip(1).map(|(_, t, _)| *t))
        .chain([now])
        .collect();
    let now = (all.iter().zip(ends)).map(|((kind, from, size), to)| Step {
        kind: *kind,
        ms: ms(*from, to),
        size: *size,
    });
    (r.past.iter().cloned()).chain(now).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_happened_is_told() {
        assert_eq!(range(&[]), None);
        assert_eq!(range(&[30, 120]), None, "太少，说不准");
        assert_eq!(range(&[33, 35, 34, 34]), Some((33, 35)));
        // 特别久的那次也是真的用过
        assert_eq!(range(&[60, 900, 70]), Some((60, 900)));
    }

    #[test]
    fn only_writing_counts_as_slower() {
        let step = |kind, ms| Step {
            kind,
            ms,
            size: None,
        };
        let recent = Some((33_000, 35_000));
        let mut all = vec![
            step(StepKind::Queued, 30_000),
            step(StepKind::Waiting, 1000),
            step(StepKind::Thinking, 34_000),
        ];
        assert!(!slower(&all, recent));
        all.push(step(StepKind::Types, 9000));
        assert!(!slower(&all, recent), "等着和检查的时间不算");
        all.insert(3, step(StepKind::Code, 1));
        assert!(slower(&all, recent));
        assert!(!slower(&all, None));
    }
}
