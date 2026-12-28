//! 边出边收模型的回答（SSE），和“正在出的回答”。
//!
//! 对方不可信：总字节数、一个事件的长度、事件个数、文字长度都有上限。
//! 收完后拼成和一次给全的回答同样的 JSON，后面的处理不分两种。
//! 正在出的只在内存里，不进账本，也不存盘。

use std::{
    io::{self, Read},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::Agent;

use crate::{
    bounds::{MAX_DEPTH, check_text},
    partial::{Field, Scanner},
    secrets::SecretValue,
};

/// 连同外面包的那些，一次最多收多少字节。一个字一个事件时，几百字节才有一个字。
const MAX_BYTES: usize = 128 << 20;
/// 一次给全的回答，和流里的一个事件，最多多少字节。
pub const MAX_BODY: usize = 16 << 20;
const MAX_EVENT: usize = 4 << 20;
const MAX_EVENTS: usize = 1_000_000;
/// 思考和回答一共最多多少字节。
const MAX_TEXT: usize = 8 << 20;
/// 思考的内容只留最后这么多字节，给用户看。
const KEEP_THINKING: usize = 24 << 10;
/// 已经说答完了，再等花费多久。
const ENDING: Duration = Duration::from_secs(10);

// ---------- 连接 ----------

/// 多久没有动静就不再等。
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// 发出去以后，对方什么也没有回
    pub first: Duration,
    /// 开始出字以后，没有新的内容
    pub quiet: Duration,
}

/// 一次提问用的连接。收回答的线程记下动静，等着的线程看有没有太久没动静，随时能断开。
pub struct Line {
    patience: Patience,
    /// 边收边记，给用户看进度的
    pub live: Option<Arc<Live>>,
    state: Mutex<LineState>,
}

struct LineState {
    agent: Option<Agent>,
    /// 不要了，之后也不能再连
    cut: bool,
    stage: Stage,
    /// 上次有动静的时候
    last: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Waiting,
    Writing,
    Ending,
}

/// 等得太久了。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Overdue {
    /// 一直没有回音
    Silent(Duration),
    /// 写到一半不写了
    Stalled(Duration),
    /// 已经答完，只差花费；断开就行
    Ending,
}

impl Line {
    pub fn new(patience: Patience, live: Option<Arc<Live>>) -> Self {
        Self {
            patience,
            live,
            state: Mutex::new(LineState {
                agent: None,
                cut: false,
                stage: Stage::Idle,
                last: Instant::now(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LineState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 开始用一个连接；已经不要了就返回 false。
    pub fn open(&self, agent: &Agent) -> bool {
        let mut s = self.lock();
        s.agent = Some(agent.clone());
        (s.stage, s.last) = (Stage::Waiting, Instant::now());
        !s.cut
    }

    /// 这一遍收完了。
    pub fn close(&self) {
        let mut s = self.lock();
        (s.agent, s.stage) = (None, Stage::Idle);
    }

    /// 马上断开，以后也不再连。
    pub fn cut(&self) {
        self.lock().cut = true;
        self.hang_up();
    }

    /// 收到了东西。开始出字以后只有新的内容才算，免得对方只发些空的就一直占着。
    fn heard(&self, stage: Stage) {
        let mut s = self.lock();
        if stage != Stage::Waiting || s.stage == Stage::Waiting {
            (s.stage, s.last) = (stage, Instant::now());
        }
    }

    /// 断开现在这个连接，以后还能再连。
    pub fn hang_up(&self) {
        let agent = self.lock().agent.take();
        if let Some(a) = agent {
            a.shutdown();
        }
    }

    pub fn overdue(&self) -> Option<Overdue> {
        let s = self.lock();
        let (limit, what) = match s.stage {
            Stage::Idle => return None,
            Stage::Waiting => (self.patience.first, Overdue::Silent(self.patience.first)),
            Stage::Writing => (self.patience.quiet, Overdue::Stalled(self.patience.quiet)),
            Stage::Ending => (ENDING.min(self.patience.quiet), Overdue::Ending),
        };
        (s.last.elapsed() >= limit).then_some(what)
    }
}

// ---------- 正在出的回答 ----------

/// 数字数，也估算词元数：汉字约一字一个，其余约四字节一个。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Count {
    pub chars: u64,
    wide: u64,
    rest: u64,
}

impl Count {
    pub fn of(s: &str) -> Self {
        let mut c = Self::default();
        c.add(s);
        c
    }
    pub fn add(&mut self, s: &str) {
        for n in s.chars().map(char::len_utf8) {
            self.chars += 1;
            match n > 2 {
                true => self.wide += 1,
                false => self.rest += n as u64,
            }
        }
    }
    pub fn tokens(&self) -> u64 {
        self.wide + self.rest.div_ceil(4)
    }
}

/// 模型正在出的回答，边收边记。
#[derive(Default)]
pub struct Live(Mutex<LiveState>);

#[derive(Default, Clone)]
pub struct Seen {
    /// 什么时候发出去的；还在排队则为空
    pub began: Option<Instant>,
    /// 格式不对，正在让它改
    pub again: bool,
    pub thinking_from: Option<Instant>,
    pub thinking: Count,
    pub text_from: Option<Instant>,
    pub text: Count,
    /// 最外层的字段，和各自什么时候开始写的
    pub fields: Vec<(Field, Instant)>,
}

#[derive(Default)]
struct LiveState {
    seen: Seen,
    scanner: Scanner,
    starts: Vec<Instant>,
    /// 思考的最后一段
    thinking: String,
    text: String,
}

impl Live {
    fn lock(&self) -> std::sync::MutexGuard<'_, LiveState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 要发一遍了，从头记起。
    pub fn begin(&self, again: bool) {
        *self.lock() = LiveState {
            seen: Seen {
                began: Some(Instant::now()),
                again,
                ..Default::default()
            },
            ..Default::default()
        };
    }

    fn think(&self, s: &str) {
        let mut l = self.lock();
        l.seen.thinking_from.get_or_insert_with(Instant::now);
        l.seen.thinking.add(s);
        l.thinking.push_str(s);
        if l.thinking.len() > 2 * KEEP_THINKING {
            let at = l.thinking.len() - KEEP_THINKING;
            let at = (at..).find(|i| l.thinking.is_char_boundary(*i));
            l.thinking.drain(..at.unwrap_or(0));
        }
    }

    pub fn say(&self, s: &str) {
        if s.is_empty() {
            return;
        }
        let mut l = self.lock();
        let now = Instant::now();
        l.seen.text_from.get_or_insert(now);
        l.seen.text.add(s);
        l.text.push_str(s);
        l.scanner.push(s);
        let n = l.scanner.fields.len();
        l.starts.resize(n, now);
    }

    pub fn seen(&self) -> Seen {
        let l = self.lock();
        let fields = l.scanner.fields.iter().cloned();
        Seen {
            fields: fields.zip(l.starts.iter().copied()).collect(),
            ..l.seen.clone()
        }
    }

    /// 到现在为止的回答。
    pub fn text(&self) -> String {
        self.lock().text.clone()
    }

    /// 思考的最后一段。
    pub fn thinking(&self) -> String {
        self.lock().thinking.clone()
    }
}

/// 模型正在做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnswerStage {
    /// 还没有发出去：等别的提问答完
    Queued,
    /// 发出去了，还没有回音
    Waiting,
    Thinking,
    Writing,
}

/// 正在出的回答到哪里了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AnswerProgress {
    pub stage: AnswerStage,
    /// 从发出去到现在多少毫秒
    pub ms: u64,
    pub thinking_chars: u64,
    pub chars: u64,
    /// 上一遍的格式不对，正在让它改
    pub again: bool,
}

impl Live {
    pub fn progress(&self) -> AnswerProgress {
        let s = self.lock().seen.clone();
        AnswerProgress {
            stage: match (s.began, s.thinking_from, s.text_from) {
                (None, ..) => AnswerStage::Queued,
                (_, _, Some(_)) => AnswerStage::Writing,
                (_, Some(_), _) => AnswerStage::Thinking,
                _ => AnswerStage::Waiting,
            },
            ms: s.began.map_or(0, |t| t.elapsed().as_millis() as u64),
            thinking_chars: s.thinking.chars,
            chars: s.text.chars,
            again: s.again,
        }
    }
}

// ---------- 收 ----------

/// 抹掉分成几段送来的密钥：末尾像是密钥开头的先留着，等后面的到了再说。
struct Hider {
    forms: Vec<String>,
    held: String,
}

impl Hider {
    fn new(key: Option<&SecretValue>) -> Self {
        Self {
            forms: key.map_or(vec![], |k| k.forms().into()),
            held: String::new(),
        }
    }

    fn push(&mut self, s: &str) -> String {
        self.held.push_str(s);
        for f in &self.forms {
            if self.held.contains(f) {
                self.held = self.held.replace(f, crate::secrets::HIDDEN);
            }
        }
        // 密钥只有 ASCII 字符，切在它的开头不会切开别的字
        let keep = (self.forms.iter())
            .filter_map(|f| {
                (1..f.len().min(self.held.len() + 1))
                    .rev()
                    .find(|n| self.held.ends_with(&f[..*n]))
            })
            .max()
            .unwrap_or(0);
        let rest = self.held.split_off(self.held.len() - keep);
        std::mem::replace(&mut self.held, rest)
    }

    fn end(&mut self) -> String {
        std::mem::take(&mut self.held)
    }
}

pub enum Reply {
    /// 一次给全的，或出错的说明；密钥还没有抹掉
    Whole(String),
    Streamed(Streamed),
}

/// 边出边收到的，拼成了一次给全的样子。
pub struct Streamed {
    pub value: Value,
    pub thinking: Count,
    /// 没有收完整的原因
    pub problem: Option<Problem>,
}

pub enum Problem {
    /// 对方在流里说出错了；可能带着 HTTP 状态码
    Said(Option<u16>, String),
    TooBig,
    Garbled,
    /// 连接断了，或超时
    Broken(Option<io::Error>),
}

#[derive(Default)]
struct Answer {
    id: Option<String>,
    model: Option<String>,
    text: String,
    thinking: Count,
    bytes: usize,
    finish: Option<String>,
    usage: Option<Value>,
    done: bool,
}

/// 读完一个回答。返回错误表示一次给全的没有读完。
pub fn read(
    r: &mut dyn Read,
    streaming: bool,
    key: Option<&SecretValue>,
    line: &Line,
) -> Result<Reply, Problem> {
    let mut chunk = vec![0; 16 << 10];
    let mut held: Vec<u8> = vec![];
    // 先看是不是流：对方可能不支持，照样一次给全；也可能没有写明类型
    let mut ended = false;
    while !ended && !(streaming && is_stream(&held) == Some(true)) {
        let n = read_some(r, &mut chunk).map_err(|e| Problem::Broken(Some(e)))?;
        line.heard(Stage::Waiting);
        held.extend(&chunk[..n]);
        ended = n == 0;
        if held.len() > MAX_BODY {
            return Err(Problem::TooBig);
        }
    }
    if streaming && held.iter().all(u8::is_ascii_whitespace) {
        return Err(Problem::Broken(None));
    }
    if !streaming || is_stream(&held) != Some(true) {
        return Ok(Reply::Whole(String::from_utf8_lossy(&held).into_owned()));
    }
    let mut s = Stream {
        a: Answer::default(),
        hide: (Hider::new(key), Hider::new(key)),
        event: String::new(),
        events: 0,
        line,
    };
    let mut problem = None;
    let mut total = held.len();
    // 前面这么多字节里没有换行
    let mut searched = 0;
    loop {
        while let Some(n) = held[searched..].iter().position(|b| *b == b'\n') {
            let l: Vec<u8> = held.drain(..=searched + n).collect();
            searched = 0;
            problem = s.line(String::from_utf8_lossy(&l).trim_end()).err();
            if problem.is_some() || s.a.done {
                break;
            }
        }
        if problem.is_some() || s.a.done {
            break;
        }
        searched = held.len();
        if held.len() > MAX_EVENT || total > MAX_BYTES {
            problem = Some(Problem::TooBig);
            break;
        }
        if ended {
            // 最后一行可能没有换行
            let l = String::from_utf8_lossy(&held).into_owned();
            problem = (s.line(l.trim_end())).and_then(|()| s.line("")).err();
            if problem.is_none() && !s.a.complete() {
                problem = Some(Problem::Broken(None));
            }
            break;
        }
        match read_some(r, &mut chunk) {
            Ok(n) => {
                line.heard(Stage::Waiting);
                held.extend(&chunk[..n]);
                total += n;
                ended = n == 0;
            }
            // 已经答完的，断了也不要紧
            Err(_) if s.a.complete() => break,
            Err(e) => {
                problem = Some(Problem::Broken(Some(e)));
                break;
            }
        }
    }
    s.flush();
    let hide = |t: String| key.map_or(t.clone(), |k| k.hide(&t));
    if let Some(Problem::Said(_, m)) = &mut problem {
        *m = hide(std::mem::take(m));
    }
    let a = s.a;
    Ok(Reply::Streamed(Streamed {
        value: json!({
            "id": a.id.map(hide),
            "model": a.model.map(hide),
            "choices": [{"message": {"content": a.text}, "finish_reason": a.finish}],
            "usage": a.usage,
        }),
        thinking: a.thinking,
        problem,
    }))
}

fn read_some(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match r.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// 开头像不像 SSE；还看不出来则为空。
fn is_stream(held: &[u8]) -> Option<bool> {
    let held = held.strip_prefix(b"\xef\xbb\xbf").unwrap_or(held);
    let from = held.iter().position(|b| !b.is_ascii_whitespace())?;
    let held = &held[from..];
    let mut could = false;
    for start in [&b":"[..], b"data:", b"event:", b"id:", b"retry:"] {
        if held.starts_with(start) {
            return Some(true);
        }
        could |= start.starts_with(held);
    }
    (!could).then_some(false)
}

struct Stream<'a> {
    a: Answer,
    /// 回答的和思考的
    hide: (Hider, Hider),
    /// 一个事件分成几行的 `data`
    event: String,
    events: usize,
    line: &'a Line,
}

impl Stream<'_> {
    fn line(&mut self, l: &str) -> Result<(), Problem> {
        if l.trim().is_empty() {
            let event = std::mem::take(&mut self.event);
            return match event.is_empty() {
                true => Ok(()),
                false => self.event(&event, true),
            };
        }
        // 冒号开头的是注释，用来保持连接；别的字段用不着
        let Some(data) = l.trim_start_matches('\u{feff}').strip_prefix("data:") else {
            return Ok(());
        };
        let data = data.strip_prefix(' ').unwrap_or(data);
        // 有的服务两个事件之间不空行，所以一行就完整的马上处理
        if self.event.is_empty() {
            return self.event(data, false);
        }
        if self.event.len() + data.len() > MAX_EVENT {
            return Err(Problem::TooBig);
        }
        self.event.push('\n');
        self.event.push_str(data);
        Ok(())
    }

    /// 处理一个事件；看不懂的，`last` 为 false 时留着等下一行。
    fn event(&mut self, data: &str, last: bool) -> Result<(), Problem> {
        self.events += 1;
        if self.events > MAX_EVENTS {
            return Err(Problem::TooBig);
        }
        if data.trim() == "[DONE]" {
            self.a.done = true;
            return Ok(());
        }
        let v: Option<Value> = (check_text(data, MAX_DEPTH + 8).ok())
            .and_then(|()| serde_json::from_str(data).ok())
            .filter(Value::is_object);
        let Some(v) = v else {
            if last {
                return Err(Problem::Garbled);
            }
            self.event = data.into();
            return Ok(());
        };
        self.take(v)
    }

    fn take(&mut self, mut v: Value) -> Result<(), Problem> {
        let word = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        self.a.id = self.a.id.take().or_else(|| word(&v["id"]));
        self.a.model = self.a.model.take().or_else(|| word(&v["model"]));
        // 多数在最后才给，也有的每次都给到现在为止的
        if v["usage"].is_object() {
            self.a.usage = Some(v["usage"].take());
        }
        if !v["error"].is_null() {
            let e = &v["error"];
            let m = e["message"].as_str().or(e.as_str()).unwrap_or_default();
            let code = &e["code"];
            let code = (code.as_u64()).or_else(|| code.as_str()?.parse().ok());
            let code = code.and_then(|c| u16::try_from(c).ok());
            return Err(Problem::Said(code, m.into()));
        }
        let all = v["choices"].as_array().into_iter().flatten();
        let Some(c) = (all.into_iter()).find(|c| c["index"].as_u64().unwrap_or(0) == 0) else {
            return Ok(());
        };
        let d = &c["delta"];
        // 各家放思考的地方不同；同一段常常在几个地方各写一遍，只取一个
        let thought = ["reasoning_content", "reasoning"].map(|k| d[k].as_str().unwrap_or_default());
        let thought = match thought.iter().find(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => text_of(&d["reasoning_details"]).unwrap_or_default(),
        };
        let mut text = text_of(&d["content"]).unwrap_or_default();
        // 把一次给全的回答装在一个事件里的
        if self.a.text.is_empty() && text.is_empty() {
            text = text_of(&c["message"]["content"]).unwrap_or_default();
        }
        // 看不到内容的思考（只给加密的）、调用工具等，也是动静
        let other = |k: &str| match &d[k] {
            Value::Array(a) => !a.is_empty(),
            Value::String(s) => !s.is_empty(),
            _ => false,
        };
        if !thought.is_empty() || !text.is_empty() || other("reasoning_details") || other("refusal")
        {
            self.line.heard(Stage::Writing);
        }
        self.a.bytes += thought.len() + text.len();
        if self.a.bytes > MAX_TEXT {
            return Err(Problem::TooBig);
        }
        if !thought.is_empty() {
            self.a.thinking.add(&thought);
            let thought = self.hide.1.push(&thought);
            self.think(&thought);
        }
        let text = self.hide.0.push(&text);
        self.say(&text);
        if let Some(why) = word(&c["finish_reason"]) {
            if why == "error" {
                return Err(Problem::Said(None, String::new()));
            }
            self.a.finish = Some(why);
            self.line.heard(Stage::Ending);
        }
        Ok(())
    }

    fn think(&self, s: &str) {
        if let Some(l) = self.line.live.as_ref().filter(|_| !s.is_empty()) {
            l.think(s);
        }
    }

    fn say(&mut self, s: &str) {
        self.a.text.push_str(s);
        if let Some(l) = &self.line.live {
            l.say(s);
        }
    }

    /// 留着的不是密钥，补上。
    fn flush(&mut self) {
        let (text, thought) = (self.hide.0.end(), self.hide.1.end());
        self.think(&thought);
        self.say(&text);
    }
}

impl Answer {
    /// 对方说过答完了：之后断开也不要紧。
    fn complete(&self) -> bool {
        self.done || self.finish.is_some()
    }
}

/// 内容可能是文字，也可能分成几部分。
pub fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<String>(),
        ),
        _ => None,
    }
}
