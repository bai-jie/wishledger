//! 进度：许愿、解释、试问正做到哪一步。只在内存里，不进账本，也不存盘，
//! 应用和 agent 拿不到。模型写到一半的话是不可信的，界面照样转义。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    core::Core,
    explain::{self, Said},
    ledger::DbResult,
    manifest::Package,
    model_stream::{AnswerProgress, Live},
    models::{Model, ModelParams, WISH},
    partial::complete,
    text::clip,
    wish::{Wish, WishStage, WishStatus},
};

/// 看前几次的用时。
const RECENT: i64 = 5;
/// 写出的词元数比这少的，多半是问了个问题或说做不到，不能当写应用的参考；0 是对方没有报告。
const SHORT: i64 = 1000;
const MAX_MESSAGE: usize = 4000;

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
    /// 思考的最后一段；要了才给
    pub thinking: Option<String>,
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

/// 正在进行的。
#[derive(Default)]
pub struct Board {
    wishes: Mutex<HashMap<i64, Tracker>>,
    explains: Mutex<HashMap<String, Explaining>>,
}

#[derive(Clone)]
struct Tracker {
    began: Instant,
    before: Vec<Attempt>,
    /// 现在写的这一次
    round: Round,
}

#[derive(Clone)]
struct Round {
    began: Instant,
    /// 没有表示用外部命令，或还没有准备好
    live: Option<Arc<Live>>,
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

    /// 类型检查完了，开始跑例子。
    pub(crate) fn wish_examples(&self, id: i64) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            t.round.examples = Some(Instant::now());
        }
    }

    /// 都通过了，开始核对是不是真的修好了。
    pub(crate) fn wish_prove(&self, id: i64) {
        if let Some(t) = lock(&self.wishes).get_mut(&id) {
            t.round.prove = Some(Instant::now());
        }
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
            t.round.live = Some(live.clone());
            t.round.recent_ms = recent;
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

    /// 没有在进行则为空。`thinking`：也要思考的内容。
    pub fn wish_progress(&self, id: i64, thinking: bool) -> Option<WishProgress> {
        let t = lock(&self.progress.wishes).get(&id).cloned()?;
        let now = Instant::now();
        let live = t.round.live.as_deref();
        let message = live.and_then(|l| {
            let v = complete(&l.text())?;
            let m = v["message"].as_str()?.trim();
            (!m.is_empty()).then(|| clip(m, MAX_MESSAGE))
        });
        let steps = steps(&t.round, now);
        Some(WishProgress {
            ms: ms(t.began, now),
            before: t.before,
            slower: slower(&steps, t.round.recent_ms),
            steps,
            recent_ms: t.round.recent_ms,
            message,
            thinking: live
                .filter(|_| thinking)
                .map(Live::thinking)
                .filter(|t| !t.is_empty()),
        })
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
                    "source" => StepKind::Code,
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
    all.extend(r.types.map(|t| (StepKind::Types, t, None)));
    all.extend(r.examples.map(|t| (StepKind::TryExamples, t, None)));
    all.extend(r.prove.map(|t| (StepKind::Prove, t, None)));
    let ends: Vec<_> = (all.iter().skip(1).map(|(_, t, _)| *t))
        .chain([now])
        .collect();
    (all.iter().zip(ends))
        .map(|((kind, from, size), to)| Step {
            kind: *kind,
            ms: ms(*from, to),
            size: *size,
        })
        .collect()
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
