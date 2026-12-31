//! `llm/main`：替应用问模型。用哪个模型、什么参数由用户决定，应用只说是哪个用途。

use serde_json::{Value, json};

use super::{BuiltinActor, Cx};
use crate::{
    capability::{LlmAskArgs, LlmAskReply, parse, to_value},
    failure::HALTED,
    model_call::{Question, cannot_see},
    model_usage::Source,
    models::Model,
    picture::Picture,
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

pub struct LlmActor;

struct Target {
    /// 用途的说明
    title: String,
    model: Model,
}

fn find(cx: &Cx, what: &str) -> RequestResult<Target> {
    let app = cx.app.ok_or(RequestError::failed("不知道是哪个应用"))?;
    let title = match app.manifest.llm_uses.get(what) {
        Some(u) => u.title.clone(),
        None => {
            return Err(RequestError::new(
                ErrorCode::InvalidArgs,
                format!("清单的 llm_uses 里没有用途 {what:?}"),
            ));
        }
    };
    let model = cx
        .core
        .model_for_app(cx.app_id, what)
        .map_err(RequestError::failed)?
        .ok_or(RequestError::new(
            ErrorCode::Unavailable,
            "还没有设置模型：先添加模型服务和模型",
        ))?;
    Ok(Target { title, model })
}

/// 会发给谁。
fn describe(t: &Target, what: &str, pictures: &[Picture]) -> Preview {
    let Some(service) = &t.model.service else {
        let e = RequestError::new(ErrorCode::Unavailable, "模型配置里的模型服务不在了");
        return Preview::failed(format!("问模型（{}）", t.title), e);
    };
    let (site, config) = (t.model.site(), &t.model.config);
    let with = match pictures.len() {
        0 => String::new(),
        n => format!("，带 {n} 张图片"),
    };
    let summary = format!(
        "问模型（{}）：用“{}”，发给 {}（{site}）{with}",
        t.title, config.title, service.title
    );
    let mut behavior = format!("llm.ask {what} {}", config.service);
    if !pictures.is_empty() {
        behavior += " images";
    }
    // 用户按域名写的规则也管得到
    let mut p = Preview::ok(summary, behavior, Value::Null).resources(vec![Resource::Domain(site)]);
    // 批准的是这几张：执行前再核对一遍
    let sums: Vec<_> = pictures.iter().map(|p| &p.sha256).collect();
    p.data = json!({"model": t.model.identity(), "images": sums});
    p
}

impl BuiltinActor for LlmActor {
    fn id(&self) -> &'static str {
        "llm/main"
    }

    fn preview(&self, cx: &Cx, _capability: &str, args: &Value) -> Preview {
        let a = match parse::<LlmAskArgs>(args) {
            Ok(a) => a,
            Err(e) => return Preview::failed("问模型", e),
        };
        let pictures = Picture::all(a.images.as_deref().unwrap_or_default(), cx.core.limits());
        match find(cx, &a.r#use).and_then(|t| Ok((t, pictures?))) {
            Ok((t, pictures)) => describe(&t, &a.r#use, &pictures),
            Err(e) => Preview::failed(format!("问模型（{}）", a.r#use), e),
        }
    }

    fn execute(&self, cx: &Cx, _c: &str, args: &Value, approved: &Preview) -> RequestResult {
        let a: LlmAskArgs = parse(args)?;
        let t = find(cx, &a.r#use)?;
        let pictures = Picture::all(a.images.as_deref().unwrap_or_default(), cx.core.limits())?;
        // 等批准的时候可能换了模型、参数或地址：批准的是原来那个
        if describe(&t, &a.r#use, &pictures).data != approved.data {
            let m = "用的模型或模型服务刚刚变了，和批准的不同，没有发送";
            return Err(RequestError::new(ErrorCode::Changed, m));
        }
        let left = cx.core.limits().model_call_time.min(cx.model_time);
        if left.is_zero() {
            let s = cx.core.limits().model_run_time.as_secs();
            return Err(RequestError::new(
                ErrorCode::LimitExceeded,
                format!("这次运行等模型的时间超过了 {s} 秒"),
            ));
        }
        if !pictures.is_empty() && cx.core.sees_pictures(&t.model, cx.cancelled) == Some(false) {
            let m = format!(
                "{}；在“模型”里给“{}”换一个能看图片的",
                cannot_see(&t.model.config.model),
                t.title
            );
            return Err(RequestError::new(ErrorCode::Unavailable, m));
        }
        let what = format!("app:{}/{}", cx.app_id, a.r#use);
        let q = Question {
            dialog: None,
            what: &what,
            source: Some(Source::Request(cx.request_id)),
            instructions: &a.instructions,
            content: a.content.as_deref(),
            images: &pictures,
            messages: a.messages.as_deref().unwrap_or_default(),
            untrusted: true,
            schema: a.schema.as_ref(),
            fix: true,
            timeout: left,
        };
        let live = cx.chat.map(|c| c.live.clone());
        let r = (cx.core).ask_model_live(&t.model, &q, cx.cancelled, live);
        let halted = cx.chat.filter(|c| c.halted());
        if let (Some(c), Err(e)) = (halted, &r)
            && e.error.message == HALTED
        {
            let text = c.live.text();
            if text.trim().is_empty() {
                return Err(e.error.clone());
            }
            return Ok(to_value(&LlmAskReply {
                text,
                json: None,
                model: t.model.config.model.clone(),
                input_tokens: e.tokens.0,
                output_tokens: e.tokens.1,
                cost: e.cost.clone(),
                stopped: Some(true),
            }));
        }
        let r = r?;
        Ok(to_value(&LlmAskReply {
            text: r.text,
            json: r.json,
            model: r.model,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            cost: r.cost,
            // 刚好答完时才点的，后面的操作也不做，所以也要告诉应用
            stopped: a.messages.is_some().then_some(halted.is_some()),
        }))
    }
}
