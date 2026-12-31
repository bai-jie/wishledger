//! 边出边收模型的回答，和许愿、解释、试问的进度。模型服务是假的，照真实的流的样子发。

use super::explain::{explain, info as explained};
use super::models::{Fake, KEY, Part, delta, event, finish, info, reply, save_config, set_price};
use super::*;
use crate::{
    explain::ExplainAsk,
    model_stream::AnswerStage,
    models::Cost,
    progress::{CodeProgress, CodeSeen, StepKind, WishProgress},
    wish::{Wish, WishStatus},
};

fn say(s: &str) -> Part {
    delta(json!({"content": s}))
}

fn think(s: &str) -> Part {
    delta(json!({"content": "", "role": "assistant", "reasoning": s,
        "reasoning_details": [{"type": "reasoning.text", "text": s}]}))
}

fn with(first: u64, quiet: u64) -> (Fake, Env, String) {
    let e = Env::with(|o| {
        o.limits.model_first_time = Duration::from_millis(first);
        o.limits.model_quiet_time = Duration::from_millis(quiet);
    });
    let f = Fake::new();
    let c = f.add(&e);
    (f, e, c)
}

fn wait(what: &str, f: impl Fn() -> bool) {
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(std::time::Instant::now() < until, "等不到：{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 问一句；返回回答，或出错的说明。
fn ask(e: &Env, c: &str) -> Result<(String, Option<Cost>), String> {
    match e.sys().execute(Command::TryModel { config: c.into() }) {
        Ok(Response::ModelTried(t)) => Ok((t.answer, t.cost)),
        Ok(r) => panic!("{r:?}"),
        Err(e) => Err(e.message),
    }
}

#[test]
fn reads_what_services_really_send() {
    let (f, e, c) = with(20_000, 20_000);
    let usd = |n| Some(Cost::usd(n));
    // OpenRouter 的样子：先思考，保持连接的注释，最后给花费
    let mut all = vec![Part::Send(": OPENROUTER PROCESSING\n\n".into())];
    all.extend([think("想"), think("一想"), say("你"), say("好")]);
    all.extend(finish("stop", 0.02));
    f.streams(all);
    assert_eq!(ask(&e, &c), Ok(("你好".into(), usd(0.02))));
    let b = f.asked()[0].body.clone();
    assert_eq!(
        (&b["stream"], &b["stream_options"]["include_usage"]),
        (&json!(true), &json!(true))
    );

    // 切在字的中间、行的中间，用 \r\n 换行，data 后面没有空格
    let text: String = [say("你好"), say("呀")]
        .into_iter()
        .chain(finish("stop", 0.02))
        .map(|p| match p {
            Part::Send(t) => t.replace("data: ", "data:").replace('\n', "\r\n"),
            _ => unreachable!(),
        })
        .collect();
    f.streams(
        text.as_bytes()
            .chunks(7)
            .map(|b| Part::Bytes(b.to_vec()))
            .collect(),
    );
    assert_eq!(ask(&e, &c), Ok(("你好呀".into(), usd(0.02))));

    // 事件之间不空行；一个事件分成几行；最后没有换行，也没有 [DONE]
    let one = json!({"choices": [{"delta": {"content": "一"}}]});
    let last =
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"cost": 0.03}});
    let last = last.to_string();
    let (a, b) = last.split_at(last.find(",\"usage").unwrap() + 1);
    f.streams(vec![Part::Send(format!(
        "event: message\nid: 1\ndata: {one}\ndata: {one}\n\ndata: {a}\ndata: {b}"
    ))]);
    assert_eq!(ask(&e, &c), Ok(("一一".into(), usd(0.03))));

    // 每次都给到现在为止的用量：用最后的
    let counting = |s: &str, cost: f64| {
        event(json!({"choices": [{"delta": {"content": s}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "cost": cost}}))
    };
    let mut all = vec![counting("甲", 0.001), counting("乙", 0.002)];
    all.extend(finish("stop", 0.003));
    f.streams(all);
    assert_eq!(ask(&e, &c), Ok(("甲乙".into(), usd(0.003))));

    // 整个回答装在一个事件里
    f.streams(vec![event(reply("整个", "stop"))]);
    assert_eq!(ask(&e, &c), Ok(("整个".into(), usd(0.01))));
    // 不理会 stream，一次给全
    f.says("一次给全");
    assert_eq!(ask(&e, &c), Ok(("一次给全".into(), usd(0.01))));
    assert_eq!(info(&e).services[0].usage.failed, 0);
}

#[test]
fn falls_back_when_streaming_is_not_supported() {
    let (f, e, c) = with(20_000, 20_000);
    let no = |m: &str| f.raw(400, json!({"error": {"message": m}}));
    let bodies = || -> Vec<(bool, bool)> {
        let asked = std::mem::take(&mut *f.got.lock().unwrap());
        (asked.iter())
            .map(|g| {
                (
                    !g.body["stream"].is_null(),
                    !g.body["stream_options"].is_null(),
                )
            })
            .collect()
    };
    f.got.lock().unwrap().clear();
    no("Unrecognized request argument supplied: stream_options");
    f.says("一");
    assert_eq!(ask(&e, &c).unwrap().0, "一");
    assert_eq!(bodies(), [(true, true), (true, false)]);
    no("stream_options is not supported");
    no("Streaming is not supported by this model");
    f.says("二");
    assert_eq!(ask(&e, &c).unwrap().0, "二");
    assert_eq!(bodies(), [(true, true), (true, false), (false, false)]);
    // 和流式无关的，不白白再问
    no("the upstream provider rejected the request");
    let m = ask(&e, &c).unwrap_err();
    assert!(m.contains("upstream provider"), "{m}");
    assert_eq!(bodies().len(), 1);
}

#[test]
fn costs_stay_right_without_usage() {
    let (f, e, c) = with(20_000, 20_000);
    let bare = || {
        let done = json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
        vec![think("想想"), say("好的"), event(done)]
    };
    // 没有单价就不知道
    f.streams(bare());
    assert_eq!(ask(&e, &c), Ok(("好的".into(), None)));
    assert_eq!(info(&e).services[0].usage.unknown_cost, 1);
    // 有单价就按字数估算，思考也算：每天的上限才管得住
    let s = info(&e).services[0].id.clone();
    e.run(set_price(&s, "fast", Some((0.0, 1_000_000.0))));
    f.streams(bare());
    let cost = ask(&e, &c).unwrap().1.unwrap();
    assert!(cost.estimated && cost.amount == 4.0, "{cost:?}");
}

/// 说为什么停下，不带用量。
fn ends(why: &str) -> Part {
    event(json!({"choices": [{"delta": {}, "finish_reason": why}]}))
}

/// 答完了才能用：停在半路的不能当成完整的回答，不论是不是边出边发。
#[test]
fn only_finished_answers_count() {
    let (f, e, c) = with(20_000, 20_000);
    for why in ["stop", "end_turn", "STOP", "eos_token", "stop_sequence"] {
        let mut all = vec![say("好")];
        all.extend(finish(why, 0.01));
        f.streams(all);
        assert_eq!(ask(&e, &c).unwrap().0, "好", "{why}");
        f.raw(200, reply("好", why));
        assert_eq!(ask(&e, &c).unwrap().0, "好", "{why}");
    }
    for (why, want) in [
        ("insufficient_system_resource", "资源不足"),
        ("length", "没有写完"),
        ("max_tokens", "没有写完"),
        ("content_filter", "审查"),
        ("奇怪的原因", "奇怪的原因"),
    ] {
        let mut all = vec![say("写到一")];
        all.extend(finish(why, 0.01));
        f.streams(all);
        let m = ask(&e, &c).unwrap_err();
        assert!(m.contains(want), "{why}：{m}");
        f.raw(200, reply("写到一", why));
        let m = ask(&e, &c).unwrap_err();
        assert!(m.contains(want), "{why}：{m}");
    }
    // 只说发完了，没有说答完了
    f.streams(vec![say("写到"), Part::Send("data: [DONE]\n\n".into())]);
    let m = ask(&e, &c).unwrap_err();
    assert!(m.contains("没有说答完了"), "{m}");
    // 一次给全的收到了整个 JSON，没有写原因也算完整
    let mut whole = reply("好", "stop");
    whole["choices"][0]["finish_reason"] = Value::Null;
    f.raw(200, whole);
    assert_eq!(ask(&e, &c).unwrap().0, "好");
}

/// 每个字 1 美元，发出去的不要钱。
fn priced(e: &Env) {
    let s = info(e).services[0].service.clone();
    let id = info(e).services[0].id.clone();
    let s = crate::models::ModelService {
        daily_cost: 1000.0,
        ..s
    };
    super::models::save_service(e, Some(&id), s, None);
    e.run(set_price(&id, "fast", Some((0.0, 1_000_000.0))));
}

/// 到现在一共花了多少，和有几次不知道全部花费。
fn total(e: &Env) -> (f64, bool, u32) {
    let u = info(e).services[0].usage.clone();
    let c = u.costs.first();
    (
        c.map_or(0.0, |c| c.amount),
        c.is_some_and(|c| c.partial),
        u.unknown_cost,
    )
}

#[test]
fn empty_usage_is_estimated() {
    let zero = json!({"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0, "cost": 0});
    for usage in [json!({}), zero, json!({"prompt_tokens": 0})] {
        let (f, e, c) = with(20_000, 20_000);
        priced(&e);
        f.streams(vec![
            say("好的"),
            ends("stop"),
            event(json!({"choices": [], "usage": usage})),
            Part::Send("data: [DONE]\n\n".into()),
        ]);
        let cost = ask(&e, &c).unwrap().1.expect("估算出来");
        assert!(cost.estimated && !cost.partial, "{usage}：{cost:?}");
        assert_eq!(total(&e), (2.0, false, 0), "算进每天的上限");
    }
    // 先给过用量，最后又给了个空的：用前面的
    let (f, e, c) = with(20_000, 20_000);
    let used = json!({"choices": [{"delta": {"content": "好"}}], "usage": {"cost": 0.5}});
    f.streams(vec![
        event(used),
        ends("stop"),
        event(json!({"choices": [], "usage": {}})),
        Part::Send("data: [DONE]\n\n".into()),
    ]);
    assert_eq!(ask(&e, &c).unwrap().1, Some(Cost::usd(0.5)));
}

/// 只在开头报告过用量，那时还没有开始写：后来写的按字数估算，不能当成不要钱。
#[test]
fn usage_told_only_at_the_start_is_not_the_whole() {
    let told = |usage: Value| {
        let start = json!({"choices": [{"delta": {"content": ""}}], "usage": usage});
        vec![
            event(start),
            say("好的"),
            ends("stop"),
            Part::Send("data: [DONE]\n\n".into()),
        ]
    };
    let started = json!({"prompt_tokens": 7, "completion_tokens": 0});
    let zero = json!({"prompt_tokens": 7, "completion_tokens": 0, "cost": 0});
    for usage in [&started, &zero] {
        let (f, e, c) = with(20_000, 20_000);
        priced(&e);
        f.streams(told(usage.clone()));
        let cost = ask(&e, &c).unwrap().1.expect("估算出来");
        assert!(cost.estimated && !cost.partial, "{usage}：{cost:?}");
        assert_eq!(total(&e), (2.0, false, 0), "{usage}");
    }
    // 真的不要钱：单价是 0，或对方写完后说花费是 0，或没有单价可以核对
    let (f, e, c) = with(20_000, 20_000);
    let free = |cost: Option<Cost>| cost.is_some_and(|c| c.amount == 0.0 && !c.partial);
    f.streams(told(zero.clone()));
    assert!(free(ask(&e, &c).unwrap().1));
    f.streams(told(started.clone()));
    assert_eq!(ask(&e, &c).unwrap().1, None);
    priced(&e);
    let done = json!({"prompt_tokens": 7, "completion_tokens": 2, "cost": 0});
    f.streams(told(done));
    let cost = ask(&e, &c).unwrap().1;
    assert!(cost.as_ref().is_some_and(|c| !c.estimated) && free(cost));
    let id = info(&e).services[0].id.clone();
    e.run(set_price(&id, "fast", Some((0.0, 0.0))));
    f.streams(told(started));
    assert!(free(ask(&e, &c).unwrap().1));
    assert_eq!(total(&e).0, 0.0);
}

/// 写到一半断开：花费至少是已经收到的那些，不论是对方断的、不再等还是取消。
#[test]
fn broken_answers_cost_at_least_what_arrived() {
    let (f, e, c) = with(600, 600);
    priced(&e);
    f.streams(vec![think("想"), say("写到")]);
    assert!(ask(&e, &c).is_err());
    assert_eq!(total(&e), (3.0, true, 1));
    // 停在那里
    f.streams(vec![say("写到"), Part::Hold]);
    assert!(ask(&e, &c).unwrap_err().contains("写到一半"));
    assert_eq!(total(&e), (5.0, true, 2));
    // 什么也没有收到：不知道
    f.streams(vec![Part::Hold]);
    assert!(ask(&e, &c).is_err());
    assert_eq!(total(&e), (5.0, true, 3));

    let (f, e, _) = with(20_000, 20_000);
    priced(&e);
    f.streams(vec![think("想想"), Part::Hold]);
    let id = e.wish("跟我打招呼");
    wait("开始想", || {
        (e.wish_progress(id, false)).is_some_and(|p| p.steps.last().unwrap().size == Some(2))
    });
    e.run(Command::CancelWish { wish: id });
    e.sys().wait_idle();
    assert_eq!(total(&e), (2.0, true, 1));
}

/// 每次都报告到现在为止的花费，写到一半断开：只知道一部分。
#[test]
fn a_running_total_is_not_the_whole_cost() {
    let counting = || {
        event(json!({"choices": [{"delta": {"content": "甲"}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "cost": 0.25}}))
    };
    for rest in [
        vec![],
        vec![Part::Hold],
        vec![event(json!({"error": "忙"}))],
    ] {
        let (f, e, c) = with(600, 600);
        let mut all = vec![counting()];
        all.extend(rest);
        f.streams(all);
        assert!(ask(&e, &c).is_err());
        assert_eq!(total(&e), (0.25, true, 1));
    }
}

/// 已经说答完了，后面的花费只收到一半：回答照用，花费算不完整。
#[test]
fn a_torn_usage_does_not_lose_the_answer() {
    let torn = || Part::Send("data: {\"choices\": [], \"usage\": {\"prom".into());
    for (price, known) in [(false, None), (true, Some(2.0))] {
        for end in ["", "\n\n"] {
            let (f, e, c) = with(20_000, 20_000);
            if price {
                priced(&e);
            }
            f.streams(vec![
                say("好的"),
                ends("stop"),
                torn(),
                Part::Send(format!("{end}: \n")),
            ]);
            let (text, cost) = ask(&e, &c).unwrap();
            assert_eq!(text, "好的");
            assert_eq!(cost.as_ref().map(|c| c.amount), known);
            assert!(cost.is_none_or(|c| c.partial && c.estimated));
        }
    }
    let (f, e, c) = with(20_000, 20_000);
    let used = json!({"choices": [{"delta": {"content": "好"}}], "usage": {"cost": 0.5}});
    f.streams(vec![event(used), ends("stop"), torn()]);
    let (_, cost) = ask(&e, &c).unwrap();
    assert!(cost.is_some_and(|c| c.partial && c.amount == 0.5));
}

#[test]
fn blank_lines_do_not_outlast_the_total_time() {
    let e = Env::with(|o| o.limits.explain_time = Duration::from_millis(1500));
    let f = Fake::new();
    f.add(&e);
    e.install(package("m", 1, json!({}), &actor("")));
    f.streams(vec![
        Part::Send("\n".repeat(1 << 20)),
        say("字"),
        Part::Hold,
    ]);
    let start = std::time::Instant::now();
    let x = explain(&e, "m", ExplainAsk::Overview).unwrap();
    assert!(x.error.as_ref().unwrap().contains("没有答完"), "{x:?}");
    assert!(start.elapsed() < Duration::from_secs(5));
    wait("断开连接", || f.hung_up.load(Ordering::SeqCst) == 1);
}

#[test]
fn broken_streams_are_explained() {
    let (f, e, c) = with(20_000, 20_000);
    let failed = |parts: Vec<Part>, want: &str, unknown: bool| {
        let before = info(&e).services[0].usage.clone();
        f.streams(parts);
        let m = ask(&e, &c).unwrap_err();
        assert!(m.contains(want), "{want}：{m}");
        assert!(!m.contains(KEY), "{m}");
        let u = info(&e).services[0].usage.clone();
        assert_eq!(u.failed, before.failed + 1);
        assert_eq!(
            u.unknown_cost,
            before.unknown_cost + u32::from(unknown),
            "{want}"
        );
    };
    // 连接正常结束，但没有说答完
    failed(vec![say("写到")], "回答到一半，和模型服务的连接断了", true);
    failed(vec![], "连接断了", true);
    // 错误放在流里：开头就错、写到一半错；花费知道的照算
    let bad = json!({"code": 502, "message": format!("provider down {KEY}")});
    failed(
        vec![event(json!({"error": bad}))],
        "模型服务出错（502）：provider down （密钥）",
        true,
    );
    let mid = json!({"error": bad, "usage": {"cost": 0.05},
        "choices": [{"delta": {"content": ""}, "finish_reason": "error"}]});
    failed(
        vec![say("写到"), event(mid)],
        "回答到一半，模型服务出错（502）",
        false,
    );
    let costs = &info(&e).services[0].usage.costs;
    assert_eq!(costs[0].amount, 0.05);
    failed(
        vec![Part::Send(
            "event: error\ndata: {\"error\": \"忙\"}\n\n".into(),
        )],
        "模型服务出错：忙",
        true,
    );
    failed(
        vec![say("写"), Part::Send("data: {坏的\n\n".into())],
        "看不懂模型服务的回答",
        true,
    );
    // 和一次给全的一样，说明为什么没有可用的内容
    let mut all = vec![think("想"), say("写到一")];
    all.extend(finish("length", 0.01));
    failed(all, "超过了长度上限", false);
    let mut all = vec![think("想")];
    all.extend(finish("stop", 0.01));
    failed(all, "没有给出回答", false);
}

#[test]
fn endless_streams_are_stopped() {
    let (f, e, c) = with(20_000, 20_000);
    // 一行没有尽头
    f.streams(vec![
        Part::Send("data: ".to_string() + &"x".repeat(5 << 20)),
        Part::Hold,
    ]);
    assert!(ask(&e, &c).unwrap_err().contains("回答太大"));
    // 一个事件分成很多行
    let line = format!("data: {}\n", "[".repeat(1 << 20));
    f.streams(vec![Part::Send(line.repeat(6)), Part::Hold]);
    assert!(ask(&e, &c).unwrap_err().contains("回答太大"));
    // 每个事件不大，字太多
    let Part::Send(big) = say(&"字".repeat(1 << 20)) else {
        unreachable!()
    };
    f.streams(vec![Part::Send(big.repeat(3)), Part::Hold]);
    assert!(ask(&e, &c).unwrap_err().contains("回答太大"));
    wait("都断开了", || f.hung_up.load(Ordering::SeqCst) == 3);
}

#[test]
fn waits_while_it_writes_but_not_when_it_stalls() {
    let (f, e, c) = with(600, 600);
    // 一共比上限久得多，但一直在出字
    let mut all = vec![];
    for _ in 0..8 {
        all.extend([think("想"), Part::Wait(200)]);
    }
    all.push(say("好"));
    all.extend(finish("stop", 0.01));
    f.streams(all);
    assert_eq!(ask(&e, &c).unwrap().0, "好");

    let stalls = |parts: Vec<Part>, want: &str| {
        let gone = f.hung_up.load(Ordering::SeqCst);
        let start = std::time::Instant::now();
        f.streams(parts);
        let m = ask(&e, &c).unwrap_err();
        assert!(m.contains(want), "{want}：{m}");
        assert!(start.elapsed() < Duration::from_secs(5));
        wait("断开连接", || {
            f.hung_up.load(Ordering::SeqCst) == gone + 1
        });
    };
    stalls(vec![Part::Hold], "没有任何回音");
    stalls(vec![say("写到"), Part::Hold], "写到一半");
    // 出字以后，只发些空的不算动静
    let mut empty = vec![say("写到")];
    for _ in 0..50 {
        empty.extend([
            Part::Send(": 还在\n\n".into()),
            delta(json!({"content": ""})),
            Part::Wait(100),
        ]);
    }
    stalls(empty, "写到一半");
    // 还没出字时，保持连接的注释算：看不到思考的模型要想很久
    let mut slow = vec![];
    for _ in 0..8 {
        slow.extend([Part::Send(": 还在\n\n".into()), Part::Wait(200)]);
    }
    slow.push(say("好"));
    // 已经答完，花费一直不来：不算失败
    slow.push(event(
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ));
    slow.push(Part::Hold);
    f.streams(slow);
    assert_eq!(ask(&e, &c), Ok(("好".into(), None)));
}

#[test]
fn the_total_time_still_counts() {
    let e = Env::with(|o| o.limits.explain_time = Duration::from_millis(900));
    let f = Fake::new();
    f.add(&e);
    e.install(package("m", 1, json!({}), &actor("")));
    let mut all = vec![];
    for _ in 0..100 {
        all.extend([say("字"), Part::Wait(50)]);
    }
    f.streams(all);
    let x = explain(&e, "m", ExplainAsk::Overview).unwrap();
    assert!(x.error.as_ref().unwrap().contains("没有答完"), "{x:?}");
    wait("断开连接", || f.hung_up.load(Ordering::SeqCst) == 1);
    assert!(e.explain_progress("m").is_none());
}

/// 密钥分在几段里也要抹掉，进度里也看不到。
#[test]
fn the_key_is_hidden_across_chunks() {
    let (f, e, c) = with(20_000, 20_000);
    let mut all = vec![think(&KEY[..5]), think(&KEY[5..])];
    all.extend(KEY.chars().map(|c| say(&c.to_string())));
    all.extend([say("，还有 sk-"), say("mo"), say("别的 sk")]);
    all.extend(finish("stop", 0.01));
    f.streams(all);
    assert_eq!(ask(&e, &c).unwrap().0, "（密钥），还有 sk-mo别的 sk");
}

impl Env {
    fn wish_progress(&self, wish: i64, thinking: bool) -> Option<WishProgress> {
        let code = None;
        match self.run(Command::WishProgress {
            wish,
            thinking,
            code,
        }) {
            Response::WishProgress(p) => p.map(|p| *p),
            r => panic!("{r:?}"),
        }
    }
    /// 接着看代码；`seen` 是上次看到哪里。
    fn wish_code(&self, wish: i64, seen: Option<&CodeProgress>, changes: bool) -> CodeProgress {
        let (mark, from) = seen.map_or((String::new(), 0), |c| (c.mark.clone(), c.next));
        let code = Some(CodeSeen {
            mark,
            from,
            changes,
        });
        match self.run(Command::WishProgress {
            wish,
            thinking: false,
            code,
        }) {
            Response::WishProgress(Some(p)) => p.code.unwrap(),
            r => panic!("{r:?}"),
        }
    }
    fn explain_progress(&self, app: &str) -> Option<crate::progress::ExplainProgress> {
        match self.run(Command::ExplainProgress { app: app.into() }) {
            Response::ExplainProgress(p) => p.map(|p| *p),
            r => panic!("{r:?}"),
        }
    }
    /// 整份写的那条退路；用工具改草稿的进度见 `wish/agent.rs`。
    fn wish(&self, text: &str) -> i64 {
        self.sys().core().pretend_no_tools();
        let Response::WishNotice(n) = self.run(Command::WishNotice {}) else {
            panic!()
        };
        self.run(Command::AcceptWishNotice { to: n.to });
        match self.run(Command::Wish {
            text: text.into(),
            app: None,
        }) {
            Response::Wish(w) => w.id,
            r => panic!("{r:?}"),
        }
    }
    fn wished(&self, wish: i64) -> Wish {
        match self.run(Command::WishStatus { wish }) {
            Response::Wish(w) => *w,
            r => panic!("{r:?}"),
        }
    }
}

/// 一次许愿的回答；`good` 为假时第二个例子不对。
fn hello(good: bool) -> String {
    let example = |name: &str, body: &str| {
        json!({"name": name, "requests": [{"capability": "notify",
            "args": {"title": "好", "body": body}, "reply": {"ok": {"delivered": true}}}]})
    };
    json!({
        "outcome": "app", "message": "会打“招呼”\n每天一次",
        "manifest": {"id": "hello", "name": "打招呼",
            "triggers": [{"event": "manual", "actor": "main"}], "permissions": {"notify": true}},
        "source": actor("await notify({ title: '好', body: '你好' }); return '好';"),
        "examples": [example("一", "你好"), example("二", if good { "你好" } else { "不好" })]
    })
    .to_string()
}

#[test]
fn a_wish_shows_what_it_is_doing() {
    let (f, e, _) = with(20_000, 20_000);
    // 停在每一步，看进度
    let first = hello(false);
    let cut = |s: &str| first.find(s).unwrap() + s.len();
    let (a, b, c) = (cut("招呼"), cut("export"), cut("\"name\":\"一\""));
    let hold = || Part::Wait(1500);
    let mut all = vec![
        think("先想"),
        think("清楚"),
        hold(),
        say(&first[..a]),
        hold(),
    ];
    all.extend([
        say(&first[a..b]),
        hold(),
        say(&first[b..c]),
        hold(),
        say(&first[c..]),
    ]);
    all.extend(finish("stop", 0.01));
    f.streams(all);
    let id = e.wish("跟我打招呼");
    let at = |kind: StepKind| {
        wait(&format!("{kind:?}"), || {
            let p = e.wish_progress(id, false);
            p.is_some_and(|p| p.steps.last().unwrap().kind == kind)
        });
        e.wish_progress(id, true).unwrap()
    };
    let p = at(StepKind::Thinking);
    wait("想完", || {
        e.wish_progress(id, false)
            .unwrap()
            .steps
            .last()
            .unwrap()
            .size
            == Some(4)
    });
    assert_eq!((p.message, p.recent_ms, p.before.len()), (None, None, 0));
    // 以前写过 3 次；这一次只报告了 10 个词元，不算
    for ms in [1000, 2000, 900_000] {
        let sql = "INSERT INTO model_calls(time, use, service, config, model, input, output, unit, estimated, partial, ms, failed)
             SELECT time, use, service, config, model, 0, 0, unit, 0, 0, ?1, 0 FROM model_calls WHERE running";
        let n = e.sys().core().store.tx(|tx| tx.execute(sql, [ms]));
        assert_eq!(n.unwrap(), 1);
    }
    let p = at(StepKind::Message);
    assert_eq!(
        p.message.as_deref(),
        Some("会打“招呼"),
        "说明一出来就先显示"
    );
    assert_eq!(p.thinking.as_deref(), Some("先想清楚"));
    assert!(
        p.steps
            .iter()
            .find(|s| s.kind == StepKind::Thinking)
            .unwrap()
            .ms
            >= 1000
    );
    let p = at(StepKind::Code);
    assert_eq!(p.message.as_deref(), Some("会打“招呼”\n每天一次"));
    assert!(p.steps.last().unwrap().size >= Some(1));
    assert_eq!(
        e.wish_progress(id, false).unwrap().thinking,
        None,
        "要了才给"
    );
    // 代码也是要了才给，每次只给新写的
    assert_eq!(p.code, None);
    let begun = e.wish_code(id, None, true);
    assert!(begun.text.ends_with("export"), "{begun:?}");
    assert_eq!((begun.from, begun.whole, begun.cut), (0, false, false));
    assert_eq!((begun.why.len(), &begun.changes), (0, &None));
    assert_eq!(e.wish_code(id, Some(&begun), true).text, "");
    let p = at(StepKind::Examples);
    assert_eq!(p.steps.last().unwrap().size, Some(1));
    let rest = e.wish_code(id, Some(&begun), true);
    assert_eq!((rest.from, rest.whole), (begun.next, true));
    let source: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(begun.text + &rest.text, source["source"].as_str().unwrap());
    assert_eq!(rest.changes, None, "新应用第一次写，没有可比的");
    let kinds: Vec<_> = p.steps.iter().map(|s| s.kind).collect();
    use StepKind::*;
    assert_eq!(
        kinds,
        [Waiting, Thinking, Message, Manifest, Code, Examples]
    );

    // 例子不对，写第二次：知道上一次用了多久，也有了参考
    let second = hello(true);
    let half = second.find("\"examples\"").unwrap() + 11;
    let mut all = vec![say(&second[..half]), hold(), say(&second[half..])];
    all.extend(finish("stop", 0.01));
    f.streams(all);
    wait("第二次", || {
        e.wish_progress(id, false)
            .is_some_and(|p| p.before.len() == 1)
    });
    let p = e.wish_progress(id, false).unwrap();
    assert_eq!((p.before[0].problems, p.before[0].unproven), (1, false));
    assert!(p.before[0].ms >= 5000 && p.ms >= p.before[0].ms, "{p:?}");
    wait("参考时间", || {
        (e.wish_progress(id, false))
            .is_some_and(|p| p.recent_ms == Some((1000, 900_000)) && !p.slower)
    });
    // 从头写了：接不上原来的，重新给；说得出上一次为什么没通过、改了哪几行
    wait("第二次的代码", || {
        e.wish_code(id, Some(&rest), true).whole
    });
    let again = e.wish_code(id, Some(&rest), true);
    assert_ne!(again.mark, rest.mark);
    assert_eq!(again.from, 0);
    assert_eq!(again.text, source["source"].as_str().unwrap());
    assert!(
        again.why.len() == 1 && again.why[0].contains('二'),
        "{again:?}"
    );
    let changes = again.changes.unwrap();
    assert_eq!((changes.version, &*changes.diff), (None, ""));
    e.sys().wait_idle();
    let w = e.wished(id);
    assert_eq!(w.status, WishStatus::Installed, "{w:?}");
    assert_eq!(w.costs, [Cost::usd(0.02)]);
    // 做完就没有了；思考从来没有存下来
    assert_eq!(e.wish_progress(id, true), None);
    let Response::Records(all) = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    }) else {
        panic!()
    };
    let all = format!("{all:?}");
    assert!(!all.contains("先想") && !all.contains("wish_progress"));
}

/// 改应用时和要改的版本比；写得太长的分几次给，超过上限的不给。
#[test]
fn half_written_code_is_limited_and_compared() {
    let (f, e, _) = with(20_000, 20_000);
    let old = format!("{}\n// 旧的一行\n", actor(""));
    e.install(package("m", 1, json!({}), &old));
    let written = |source: &str| {
        let all = json!({"outcome": "app", "message": "好", "manifest": {}, "source": source});
        let all = all.to_string();
        // 停在下一个字段开头，这时代码已经写完
        vec![
            say(&(all[..all.len() - 1].to_string() + ", \"examples\": [")),
            Part::Hold,
        ]
    };
    let begin = |source: &str| {
        f.streams(written(source));
        let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
            panic!()
        };
        e.run(Command::AcceptWishNotice { to: n.to });
        e.sys().core().pretend_no_tools();
        let w = e.run(Command::Wish {
            text: "改一行".into(),
            app: Some("m".into()),
        });
        let Response::Wish(w) = w else { panic!() };
        wait("写完代码", || {
            (e.wish_progress(w.id, false))
                .is_some_and(|p| p.steps.last().is_some_and(|s| s.kind == StepKind::Examples))
        });
        w.id
    };
    let new = old.replace("旧的一行", "新的一行<b>");
    let id = begin(&new);
    let c = e.wish_code(id, None, true).changes.unwrap();
    assert_eq!(c.version, Some(1));
    assert!(
        c.diff.contains("-// 旧的一行") && c.diff.contains("+// 新的一行<b>"),
        "{c:?}"
    );
    assert_eq!(e.wish_code(id, None, false).changes, None);
    e.run(Command::CancelWish { wish: id });
    e.sys().wait_idle();
    assert_eq!(e.wish_progress(id, true), None);

    let long = "// 很长的一行\n".repeat(20_000);
    let id = begin(&long);
    let (mut got, mut seen) = (String::new(), None);
    loop {
        let c = e.wish_code(id, seen.as_ref(), true);
        assert!(c.text.len() <= 64 << 10 && c.cut && c.changes.is_none());
        if c.text.is_empty() {
            break;
        }
        got += &c.text;
        seen = Some(c);
    }
    assert!(got.len() > 255 << 10 && got.len() <= 256 << 10 && long.starts_with(&got));
    e.run(Command::CancelWish { wish: id });
    e.sys().wait_idle();
}

#[test]
fn cancelling_a_wish_hangs_up() {
    let (f, e, _) = with(20_000, 20_000);
    f.streams(vec![think("想"), Part::Hold]);
    let id = e.wish("跟我打招呼");
    wait("开始想", || {
        (e.wish_progress(id, false)).is_some_and(|p| p.steps.last().unwrap().size == Some(1))
    });
    let start = std::time::Instant::now();
    e.run(Command::CancelWish { wish: id });
    wait("断开连接", || f.hung_up.load(Ordering::SeqCst) == 1);
    e.sys().wait_idle();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(e.wished(id).status, WishStatus::Cancelled);
    assert_eq!(e.wish_progress(id, true), None);
    assert_eq!(info(&e).services[0].usage.unknown_cost, 1);
}

#[test]
fn an_explanation_appears_as_it_is_said() {
    let (f, e, _) = with(20_000, 20_000);
    e.install(package("m", 1, json!({}), &actor("")));
    let hold = || Part::Wait(1000);
    let mut all = vec![say("```json\n{\"summ"), hold()];
    all.extend([
        say("ary\": \"它什么"),
        hold(),
        say("也不做\", \"sections\": [{\"title\": \"一\", \"text\": \"开"),
        hold(),
    ]);
    all.push(say(
        "始\", \"lines\": [\"1\"]}], \"permissions\": [], \"warnings\": []}\n```",
    ));
    all.extend(finish("stop", 0.01));
    f.streams(all);
    std::thread::scope(|s| {
        let asking = s.spawn(|| explain(&e, "m", ExplainAsk::Overview));
        wait("开始写", || {
            (e.explain_progress("m")).is_some_and(|p| p.answer.stage == AnswerStage::Writing)
        });
        // 格式还没齐：只说写了多少字
        let p = e.explain_progress("m").unwrap();
        assert!(p.said.is_none() && p.answer.chars > 0, "{p:?}");
        assert_eq!(p.explanation, explained(&e, "m").explanations[0].id);
        let summary = |want: &str| {
            wait(want, || {
                let said = e.explain_progress("m").and_then(|p| p.said);
                said.is_some_and(|s| s.summary == want)
            });
        };
        summary("它什么");
        summary("它什么也不做");
        let said = e.explain_progress("m").unwrap().said.unwrap();
        assert_eq!(said.sections[0].text, "开");
        let x = asking.join().unwrap().unwrap();
        assert_eq!(x.said.unwrap().sections[0].text, "开始");
    });
    assert!(e.explain_progress("m").is_none());
}

#[test]
fn a_trial_shows_how_much_it_has_said() {
    let (f, e, c) = with(20_000, 20_000);
    let slow = save_config(
        &e,
        None,
        super::models::config(&info(&e).services[0].id, "slow"),
    );
    let (_, id) = super::trials::asked_once(&f, &e, "家务");
    let mut all = vec![think("想想"), say("一二"), Part::Wait(1000), say("三")];
    all.extend(finish("stop", 0.01));
    f.streams(all);
    let progress = || match e.run(Command::TrialProgress { request: id }) {
        Response::TrialProgress(p) => p,
        r => panic!("{r:?}"),
    };
    assert_ne!(slow, c);
    std::thread::scope(|s| {
        let asking = s.spawn(|| e.ask_again(super::trials::trial(&e, id, &slow)));
        wait("写了两个字", || {
            progress().first().is_some_and(|p| p.answer.chars == 2)
        });
        let p = progress().remove(0);
        assert_eq!((p.config.as_str(), &p.params), (slow.as_str(), &None));
        assert_eq!(p.answer.thinking_chars, 2);
        assert_eq!(asking.join().unwrap().text.as_deref(), Some("一二三"));
    });
    assert!(progress().is_empty());
}
