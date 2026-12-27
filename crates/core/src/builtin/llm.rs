//! `llm/main`：替应用问模型。用哪个模型、什么参数由用户决定，应用只说是哪个用途。

use serde_json::Value;

use super::{BuiltinActor, Cx};
use crate::{
    capability::{LlmAskArgs, LlmAskReply, parse, to_value},
    model_call::Question,
    models::ModelConfig,
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

pub struct LlmActor;

struct Target {
    /// 用途的说明
    title: String,
    id: String,
    config: ModelConfig,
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
    let (id, config) = cx
        .core
        .model_for_app(cx.app_id, what)
        .map_err(RequestError::failed)?
        .ok_or(RequestError::new(
            ErrorCode::Unavailable,
            "还没有设置模型：先添加模型服务和模型",
        ))?;
    Ok(Target { title, id, config })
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
        let t = match find(cx, &a.r#use) {
            Ok(t) => t,
            Err(e) => return Preview::failed(format!("问模型（{}）", a.r#use), e),
        };
        let service = match cx.core.model_service(&t.config.service) {
            Ok(Some(s)) => s,
            _ => {
                let e = RequestError::new(ErrorCode::Unavailable, "模型配置里的模型服务不在了");
                return Preview::failed(format!("问模型（{}）", t.title), e);
            }
        };
        let site = service.site().unwrap_or_default();
        let summary = format!(
            "问模型（{}）：用“{}”，发给 {}（{site}）",
            t.title, t.config.title, service.title
        );
        let behavior = format!("llm.ask {} {}", a.r#use, t.config.service);
        // 用户按域名写的规则也管得到
        Preview::ok(summary, behavior, Value::Null).resources(vec![Resource::Domain(site)])
    }

    fn execute(&self, cx: &Cx, _c: &str, args: &Value, _approved: &Preview) -> RequestResult {
        let a: LlmAskArgs = parse(args)?;
        let t = find(cx, &a.r#use)?;
        let left = cx.core.limits().model_call_time.min(cx.model_time);
        if left.is_zero() {
            let s = cx.core.limits().model_run_time.as_secs();
            return Err(RequestError::new(
                ErrorCode::LimitExceeded,
                format!("这次运行等模型的时间超过了 {s} 秒"),
            ));
        }
        let what = format!("app:{}/{}", cx.app_id, a.r#use);
        let q = Question {
            what: &what,
            instructions: &a.instructions,
            content: a.content.as_deref(),
            untrusted: true,
            schema: a.schema.as_ref(),
            fix: true,
            timeout: left,
        };
        let r = cx.core.ask_model(&t.id, &t.config, &q, cx.cancelled)?;
        Ok(to_value(&LlmAskReply {
            text: r.text,
            json: r.json,
            model: r.model,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            cost_usd: r.cost_usd,
        }))
    }
}
