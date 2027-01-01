//! 许愿平常的做法：小的循环。同一段对话里给模型几个工具，只能改内存里的草稿、运行本来就有的检查，
//! 检查结果接着给它，直到通过。新做一个应用时说明全部给它；修改时先给目录，用到再查。
//! 模型用不了工具、用外部命令写、修一次运行时，走 `mod.rs` 里整份写的退路。
//!
//! - 工具碰不到文件、网络、命令、设置的值、密钥、别的应用的数据；不认得的只回一句错误。
//! - 工具的参数、检查结果里的字都不可信：参数只当数据，结果包起来、限长再给它。
//! - 上限（`Limits`）都在每一轮之前查：轮数、工具次数、检查次数、花费、时间、发出和收回的总量。
//!   取消和退出马上停下。
//! - 草稿改过就存下来（一轮最多两次）：停下、退出、被系统停掉以后，用户都可以接着做。
//!   存着的只当数据，接着做时照样全部重新检查。
//! - 做好了由系统判断：最后一次改动以后检查全部通过。之后和整份写的一样，只做到待启用。
//! - 对话（连同要原样传回的思考内容）只在内存里，结束就丢。账本记每轮说了什么、调用了什么、结果。

use std::{collections::BTreeSet, sync::Arc, time::Instant};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{
    MAX_OUTPUT, MAX_PROMPT, Next, Quit, Ready, Wish, WishCall, WishPlan, WishStage, WishStatus,
    asked,
    draft::{self, Draft, SOURCE},
    guide::Guide,
    prompt, reply_body, wrong,
};
use crate::{
    bounds::{MAX_DEPTH, check_text},
    core::Core,
    llm::{self, LlmUse},
    manifest::Package,
    model_call::{Answered, Dialog, NO_TOOLS, Question, ToolCall},
    model_usage::Source,
    models::{Chosen, Model, WISH},
    sandbox::Stop,
    text::clip,
    types::ErrorCode,
};

/// 一轮里最多做几个工具，多的只回一句。
const MAX_CALLS: usize = 16;
/// 看一次文件最多给多少字。
const MAX_READ: usize = 20_000;
/// 连着几次对不上，就叫它改用 `write`；再连着这么多次就结束。
const MISSES: u32 = 3;
/// 中途连着几轮不用工具就结束。
const IDLE: u32 = 3;
/// 用户看的话最多多少字。
const MAX_MESSAGE: usize = 4000;

const LATE: &str = "做了太久，到了一次许愿的时间上限";
const CHANGED: &str = "许愿用的模型变了，请重新许愿";

/// 通过检查的应用；只说了话则为空。
type Done = Option<Box<Ready>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    file_path: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file_path: String,
    old_string: String,
    new_string: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    file_path: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Question,
    Impossible,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    kind: Kind,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Look {
    names: Vec<String>,
}

/// 参数不可信：先看文字，再当数据读。出错信息里没有它写的字。
fn args<T: DeserializeOwned>(c: &ToolCall) -> Result<T, String> {
    let text = match c.arguments.trim() {
        "" => "{}",
        t => t,
    };
    check_text(text, MAX_DEPTH)?;
    let v: Value = serde_json::from_str(text)
        .map_err(|e| format!("参数不是有效的 JSON（第 {} 行）", e.line()))?;
    serde_json::from_value(v).map_err(|_| "参数不对，照工具的说明写".into())
}

/// 用了一次工具之后。
enum Used {
    /// 告诉它的话，和有没有做成
    Said(String, bool),
    Done(Done),
}

fn no(why: impl Into<String>) -> Result<Used, Quit> {
    Ok(Used::Said(why.into(), false))
}
fn yes(what: impl Into<String>) -> Result<Used, Quit> {
    Ok(Used::Said(what.into(), true))
}

/// 一次许愿里的循环。
struct Loop<'a> {
    core: &'a Core,
    base: Option<&'a Package>,
    stop: Stop<'a>,
    draft: &'a mut Draft,
    /// 上次检查以后改过
    changed: bool,
    /// 上次存下以后改过
    unsaved: bool,
    nonce: String,
    guide: Option<Guide>,
    given: BTreeSet<String>,
    checks: u32,
    /// 用过几次工具
    used: u32,
    /// 上次检查出的问题，和一样的问题连着出现了几次
    problems: Vec<String>,
    same: u32,
    misses: u32,
}

impl Core {
    /// 用不了工具的模型：换了地址、换了模型就不是同一个。
    fn tool_key(m: &Model) -> String {
        let at = m.service.as_ref().map(|s| &s.base_url);
        json!([at, m.config.model]).to_string()
    }

    pub(super) fn lacks_tools(&self, m: &Model) -> bool {
        let all = self.no_tools.lock().unwrap_or_else(|e| e.into_inner());
        all.contains(&Self::tool_key(m))
    }

    /// 返回空：第一轮就看出模型用不了工具，改用整份写。没有做成的，草稿留着给下次接着改。
    pub(super) fn write_by_agent(
        &self,
        w: &mut Wish,
        base: Option<&Package>,
        stopped: Stop,
    ) -> Result<Option<Done>, Quit> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let kept = (self.store.tx(|tx| draft::load(tx, w.id))).map_err(db)?;
        let fresh = base.map(Draft::of).unwrap_or_default();
        let mut draft = kept.clone().unwrap_or_else(|| fresh.clone());
        (self.progress).wish_draft(w.id, draft.source(), kept.is_some());
        let done = self.rounds(w, base, (&mut draft, kept.is_some()), stopped);
        if matches!(done, Ok(None)) {
            self.progress.wish_whole(w.id);
        }
        // 做好了的，装上时一起删
        if !matches!(done, Ok(Some(Some(_)))) {
            match draft == fresh {
                true => self.store.tx(|tx| draft::remove(tx, w.id)),
                false => self.save_draft(w.id, &draft),
            }
            .map_err(db)?;
        }
        done
    }

    fn save_draft(&self, wish: i64, d: &Draft) -> rusqlite::Result<()> {
        let steady = self.steady_now()?;
        self.store.tx(|tx| draft::save(tx, wish, d, steady))
    }

    fn rounds(
        &self,
        w: &mut Wish,
        base: Option<&Package>,
        (draft, kept): (&mut Draft, bool),
        stopped: Stop,
    ) -> Result<Option<Done>, Quit> {
        let guide = base.is_some();
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let limits = self.limits();
        let until = Instant::now() + limits.wish_time;
        let stop = || stopped().or_else(|| (Instant::now() >= until).then(|| LATE.to_string()));
        // 到了时间上限算没有写对，取消和退出不算
        let halt = |l: &Loop| match (stopped(), stop()) {
            (Some(why), _) => Some(Quit::from(why)),
            (None, Some(late)) => Some(wrong(late + &l.last())),
            _ => None,
        };
        let Chosen::Model(model) = self.model_for_system(LlmUse::Wish).map_err(db)? else {
            return Ok(None);
        };
        let (known, unavailable) = (&self.options.contracts, self.options.unavailable());
        let mut l = Loop {
            core: self,
            base,
            stop: &stop,
            draft,
            // 留着的可以直接检查
            changed: kept,
            unsaved: false,
            nonce: llm::nonce()?,
            guide: guide.then(|| Guide::new(&prompt::contracts(base, known))),
            given: BTreeSet::new(),
            checks: 0,
            used: 0,
            problems: vec![],
            same: 0,
            misses: 0,
        };
        let rules = prompt::agent_rules(l.guide.as_ref(), base, known, &unavailable);
        let last = (w.calls.iter().rev()).find(|c| !c.problems.is_empty());
        let last = kept.then(|| last.map_or(&[][..], |c| &c.problems));
        let plan = self.plan_of(w).map_err(db)?;
        let needs = prompt::agent_needs(&w.messages, base, l.draft, last, plan.as_ref(), &l.nonce);
        let mut dialog = Dialog {
            tools: prompt::agent_tools(guide),
            messages: vec![
                json!({"role": "system", "content": rules}),
                json!({"role": "user", "content": needs}),
            ],
        };
        let (mut received, mut idle) = (0, 0);
        // 从哪一条起还没有发过
        let mut fresh = 0;
        for n in 1..=limits.wish_rounds {
            if let Some(why) = self.spent_out(w) {
                return Err(wrong(why + &l.last()));
            }
            if let Some(q) = halt(&l) {
                return Err(q);
            }
            self.same_base(w)?;
            // 对话里有它想的，不能中途交给别的模型
            let now = self.model_for_system(LlmUse::Wish).map_err(db)?;
            if now != Chosen::Model(model.clone()) {
                return Err(CHANGED.into());
            }
            let notice = self.wish_notice_for(&now).map_err(db)?;
            if !notice.accepted {
                return Err("许愿用的模型变了，要重新看说明并同意".into());
            }
            let size: usize = (dialog.messages.iter().chain([&dialog.tools]))
                .map(|m| m.to_string().len())
                .sum();
            if size > MAX_PROMPT {
                return Err(match n {
                    1 => "应用太大，不能交给模型修改".into(),
                    _ => wrong(format!("和模型的对话太长了{}", l.last())),
                });
            }
            if received > MAX_OUTPUT {
                return Err(wrong(format!("模型写得太多了{}", l.last())));
            }
            w.stage = Some(WishStage::Writing);
            self.save_wish(w).map_err(db)?;
            let mut send = json!({
                "to": notice.to, "bytes": size, "sent_app": w.base,
                "fixing": !l.problems.is_empty(), "round": n,
            });
            if notice.records_input {
                // 前面的已经记过；它自己说的记在回答里，思考的内容不记
                let new = (dialog.messages[fresh..].iter())
                    .filter(|m| m["role"] != "assistant")
                    .filter_map(|m| m["content"].as_str());
                match n {
                    1 => {
                        send["instructions"] = dialog.messages[0]["content"].clone();
                        send["content"] = json!(new.skip(1).collect::<Vec<_>>().join("\n\n"));
                    }
                    _ => send["content"] = json!(new.collect::<Vec<_>>().join("\n\n")),
                }
            }
            self.record_wish(w.id, "send", send).map_err(db)?;
            fresh = dialog.messages.len();
            let left = until.saturating_duration_since(Instant::now());
            let asked = self.ask_round(w, &model, &dialog, left.min(limits.wish_call_time), &stop);
            // 正等着模型时到了时限，要说是到了时限，不说是模型没有答完
            if let (Err(_), Some(q)) = (&asked, halt(&l)) {
                return Err(q);
            }
            let a = match asked? {
                Ok(a) => a,
                Err(Lacks) if n == 1 => {
                    self.remember_no_tools(&model);
                    return Ok(None);
                }
                Err(Lacks) => return Err(wrong(NO_TOOLS.into())),
            };
            if let Some(q) = halt(&l) {
                return Err(q);
            }
            let message = a.message.unwrap_or_default();
            received += message.to_string().len();
            if received > MAX_OUTPUT {
                return Err(wrong(format!("模型写得太多了{}", l.last())));
            }
            dialog.messages.push(message);
            if a.calls.is_empty() {
                if n == 1 {
                    self.remember_no_tools(&model);
                    return Ok(None);
                }
                idle += 1;
                if idle >= IDLE {
                    return Err(wrong(format!("模型不再用工具，没有做完{}", l.last())));
                }
                let text = "只写文字不算做完。用工具接着改；改好了就用 check，全部通过才算做好。";
                (dialog.messages).push(json!({"role": "user", "content": text}));
                continue;
            }
            idle = 0;
            let mut results = vec![];
            for (i, c) in a.calls.iter().enumerate() {
                if l.used >= limits.wish_tools {
                    return Err(wrong(format!(
                        "模型用了 {} 次工具还没有做好{}",
                        l.used,
                        l.last()
                    )));
                }
                l.used += 1;
                let used = match i < MAX_CALLS {
                    true => l.use_tool(w, c, &a.calls[i + 1..])?,
                    false => Used::Said(format!("没有做：一次最多调用 {MAX_CALLS} 个工具"), false),
                };
                if let Some(q) = halt(&l) {
                    return Err(q);
                }
                let (said, ok) = match used {
                    Used::Said(said, ok) => (said, ok),
                    Used::Done(done) => {
                        results.push(json!({"tool": name_of(c), "ok": true}));
                        self.record_wish(w.id, "tools", json!({"results": results}))
                            .map_err(db)?;
                        return Ok(Some(done));
                    }
                };
                // 要看的内容是草稿和我们自己的说明，不必再存一遍；检查出的问题另记一步
                let mut one = json!({"tool": name_of(c), "ok": ok});
                if !ok && c.name != "check" {
                    one["said"] = json!(said);
                }
                results.push(one);
                (dialog.messages)
                    .push(json!({"role": "tool", "tool_call_id": c.id, "content": said}));
            }
            l.save(w.id)?;
            self.record_wish(w.id, "tools", json!({"results": results}))
                .map_err(db)?;
            if l.checks >= limits.wish_calls {
                let n = l.checks;
                return Err(wrong(format!("检查了 {n} 次都没有通过{}", l.last())));
            }
            if l.same >= 2 {
                return Err(wrong(format!("同样的问题一直没有改好{}", l.last())));
            }
            if l.misses >= 2 * MISSES {
                return Err(wrong(format!("模型要换的文字一直对不上{}", l.last())));
            }
        }
        Err(wrong(format!(
            "问了模型 {} 轮还没有做好{}",
            limits.wish_rounds,
            l.last()
        )))
    }

    /// 测试用：当作现在这个模型用不了工具，走整份写的退路。
    #[cfg(test)]
    pub(crate) fn pretend_no_tools(&self) {
        if let Ok(Chosen::Model(m)) = self.model_for_system(LlmUse::Wish) {
            self.remember_no_tools(&m);
        }
    }

    fn remember_no_tools(&self, m: &Model) {
        let mut all = self.no_tools.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(Self::tool_key(m));
    }

    /// 问一轮，记账。请求出错就结束，不重试。
    fn ask_round(
        &self,
        w: &mut Wish,
        model: &Model,
        dialog: &Dialog,
        timeout: std::time::Duration,
        stop: Stop,
    ) -> Result<Result<Answered, Lacks>, Quit> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let q = Question {
            what: WISH,
            source: Some(Source::Wish(w.id)),
            instructions: "",
            content: None,
            images: &[],
            messages: &[],
            untrusted: false,
            schema: None,
            fix: false,
            timeout,
            dialog: Some(Arc::new(dialog.clone())),
        };
        let live = self.wish_live(w.id, model).map_err(db)?;
        let a = match self.ask_model_live(model, &q, stop, Some(live)) {
            Ok(a) => a,
            Err(e) => {
                let m = e.error.message;
                self.record_wish(w.id, "reply", json!({"error": m, "counted": e.cost}))
                    .map_err(db)?;
                w.spend(e.cost);
                let lacks = e.error.code == ErrorCode::Unsupported && m.starts_with(NO_TOOLS);
                return if lacks { Ok(Err(Lacks)) } else { Err(asked(m)) };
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
        w.spend(a.cost.clone());
        let calls: Vec<_> = (a.calls.iter())
            .map(|c| json!({"tool": name_of(c), "arguments": c.arguments}))
            .collect();
        body["output"] = json!({"text": a.text, "calls": calls});
        self.record_wish(w.id, "reply", body).map_err(db)?;
        w.calls.push(call);
        Ok(Ok(a))
    }
}

/// 用不了工具。
struct Lacks;

/// 记账用的名字：是模型写的，可能很长。
fn name_of(c: &ToolCall) -> String {
    clip(&c.name, 64)
}

impl Loop<'_> {
    /// 上次检查出的问题，接在没有做成的原因后面。
    fn last(&self) -> String {
        match self.problems.is_empty() {
            true => String::new(),
            false => {
                let all = clip(&self.problems.join("\n"), 3000);
                format!("。最后一次的问题：\n{all}")
            }
        }
    }

    fn fence(&self, text: &str) -> String {
        let mut out = String::new();
        prompt::fence(&mut out, &self.nonce, text);
        out
    }

    /// `rest`：同一轮里后面还要用的。
    fn use_tool(&mut self, w: &mut Wish, c: &ToolCall, rest: &[ToolCall]) -> Result<Used, Quit> {
        match c.name.as_str() {
            "read" => match args(c).and_then(|a| self.read(a)) {
                Ok(text) => yes(text),
                Err(e) => no(e),
            },
            "edit" => match args(c) {
                Ok(a) => self.edit(w.id, a),
                Err(e) => no(e),
            },
            "write" => match args(c) {
                Ok(Write { file_path, content }) => match self.draft.write(&file_path, content) {
                    Ok(()) => {
                        self.moved(w.id, &file_path);
                        yes(self.written(&file_path, "写好了。"))
                    }
                    Err(e) => no(e),
                },
                Err(e) => no(e),
            },
            "plan" => match args::<Value>(c).map(|v| WishPlan::read(&v)) {
                Ok(Some(p)) => {
                    (self.core.record_wish(w.id, "plan", json!({"plan": p})))
                        .map_err(|e| format!("账本出错：{e}"))?;
                    self.core.progress.wish_plan(w.id, p);
                    yes("记下了，用户看得到。不用等，接着写。")
                }
                Ok(None) => no("没有记下：what 不能为空。不用再说，接着写"),
                Err(e) => no(e),
            },
            "check" => match args(c) {
                Ok(Check { message }) => self.check(w, message, rest),
                Err(e) => no(e),
            },
            "reply" => match args(c) {
                Ok(Reply { kind, message }) => {
                    let message = clip(message.trim(), MAX_MESSAGE);
                    if message.is_empty() {
                        return no("message 不能为空");
                    }
                    let status = match kind {
                        Kind::Question => WishStatus::Question,
                        Kind::Impossible => WishStatus::Impossible,
                    };
                    self.core.say(w, status, message, true)?;
                    Ok(Used::Done(None))
                }
                Err(e) => no(e),
            },
            "guide" if self.guide.is_some() => {
                let look = args(c).and_then(|Look { names }| {
                    let g = self.guide.as_ref().ok_or("没有目录")?;
                    g.look(&names, &mut self.given)
                });
                match look {
                    Ok(text) => yes(text),
                    Err(e) => no(e),
                }
            }
            _ => no("没有这个工具"),
        }
    }

    fn read(&self, a: Read) -> Result<String, String> {
        let text = self.draft.read(&a.file_path)?;
        if text.is_empty() {
            return Ok("（空的）".into());
        }
        let from = a.offset.unwrap_or(1).max(1);
        let mut out = String::new();
        let mut left = MAX_READ;
        let mut more = None;
        let lines = text.lines().enumerate().skip(from - 1);
        for (i, l) in lines.take(a.limit.unwrap_or(usize::MAX)) {
            let one = format!("{:>5}\t{}\n", i + 1, clip(l, MAX_READ / 2));
            let n = one.chars().count();
            if n > left {
                more = Some(i + 1);
                break;
            }
            left -= n;
            out += &one;
        }
        let mut out = self.fence(&out);
        if let Some(n) = more {
            out += &format!("太长，只给到这里；后面的用 offset {n} 接着看。");
        }
        Ok(out)
    }

    /// 清单和例子写坏了马上说，不用等到检查。
    fn written(&self, file: &str, done: &str) -> String {
        match self.draft.unreadable(file) {
            None => done.into(),
            Some(e) => format!("{done}但现在读不出来：\n{}", self.fence(&e)),
        }
    }

    /// 草稿变了，看进度的人也要看到。
    fn moved(&mut self, wish: i64, file: &str) {
        (self.changed, self.unsaved, self.misses) = (true, true, 0);
        if file == SOURCE {
            (self.core.progress).wish_draft(wish, self.draft.source(), true);
        }
    }

    fn edit(&mut self, wish: i64, a: Edit) -> Result<Used, Quit> {
        match self.draft.edit(&a.file_path, &a.old_string, &a.new_string) {
            Ok(()) => {
                self.moved(wish, &a.file_path);
                yes(self.written(&a.file_path, "换好了。"))
            }
            Err(mut e) => {
                self.misses += 1;
                if self.misses >= MISSES {
                    e += "。连着几次都没有换成：先用 read 看现在的样子，或改用 write 写整个文件";
                }
                no(e)
            }
        }
    }

    /// 手机上随时会被停掉，所以不等停下：检查之前、每一轮之后存一次。
    fn save(&mut self, wish: i64) -> Result<(), Quit> {
        if std::mem::take(&mut self.unsaved) {
            (self.core.save_draft(wish, self.draft)).map_err(|e| format!("账本出错：{e}"))?;
        }
        Ok(())
    }

    fn check(&mut self, w: &mut Wish, message: String, rest: &[ToolCall]) -> Result<Used, Quit> {
        let db = |e: rusqlite::Error| format!("账本出错：{e}");
        let changes = |c: &ToolCall| c.name == "edit" || c.name == "write";
        if rest.iter().any(changes) {
            return no("没有检查：这一次后面还有改动，都改完再检查");
        }
        if message.trim().is_empty() {
            return no("没有检查：message 不能为空，要写给用户看的说明");
        }
        if !self.changed {
            return no(match self.checks {
                0 => "没有检查：草稿还没有改过",
                _ => "没有检查：上次检查以后草稿没有改过",
            });
        }
        let limits = self.core.limits();
        if self.checks >= limits.wish_calls {
            return no("没有检查：次数用完了");
        }
        // 读都读不出来的，不用进沙箱，也不算一次
        let output = match self.draft.output(self.base, message) {
            Ok(o) => o,
            Err(p) => return no(format!("没有检查：\n{}", self.fence(&p.join("\n")))),
        };
        self.checks += 1;
        self.changed = false;
        self.save(w.id)?;
        w.stage = Some(WishStage::Checking);
        self.core.save_wish(w).map_err(db)?;
        let next = (self.core).check_output(w, self.base, output, &Value::Null, self.stop)?;
        // 停下来的检查说明不了什么，由外面结束
        if (self.stop)().is_some() {
            return no("停下了");
        }
        let problems = match next {
            // 修一次运行时不走这里，所以没有“没有证明修好”的
            Next::Ready(r) | Next::Unproven(r, _) => return Ok(Used::Done(Some(r))),
            Next::Say(_, m) => vec![m],
            Next::Fix(f) => f.problems,
        };
        let body = json!({"problems": problems});
        self.core.record_wish(w.id, "check", body).map_err(db)?;
        if let Some(c) = w.calls.last_mut() {
            c.problems = problems.clone();
        }
        self.same = match problems == self.problems {
            true => self.same + 1,
            false => 0,
        };
        self.problems = problems;
        let mut said = format!(
            "没有通过。检查出的问题：\n{}只改这些问题，改好再检查。先判断是代码错了还是例子错了，以用户的需求为准。",
            self.fence(&self.problems.join("\n"))
        );
        if self.same > 0 {
            said += "这次的问题和上次一模一样：换个想法，或用 write 把那个文件整个重写。";
        }
        let left = limits.wish_calls.saturating_sub(self.checks);
        said += &format!("还能检查 {left} 次。");
        no(said)
    }
}
