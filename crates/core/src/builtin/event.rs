//! `event/main`：代应用发出事件。

use serde_json::{Value, json};

use super::{BuiltinActor, Cx, Reconciled, brief};
use crate::{
    capability::{EventEmitArgs, parse},
    ledger::RecordType,
    types::{ErrorCode, Event, Preview, RequestError, RequestResult, Resource},
};

pub struct EventActor;

impl BuiltinActor for EventActor {
    fn id(&self) -> &'static str {
        "event/main"
    }
    fn preview(&self, cx: &Cx, _capability: &str, args: &Value) -> Preview {
        let a = match parse::<EventEmitArgs>(args) {
            Ok(a) => a,
            Err(e) => return Preview::failed("发出事件", e),
        };
        let summary = format!("发出事件 {}：{}", a.r#type, brief(&a.payload));
        let resources = vec![Resource::Event(a.r#type.clone())];
        // 前缀限制防止冒充定时、手动触发或别的应用
        if !a.r#type.starts_with(&format!("{}.", cx.app_id)) {
            let e = format!("应用只能发出以 {}. 开头的事件", cx.app_id);
            return Preview::failed(summary, RequestError::new(ErrorCode::InvalidArgs, e))
                .resources(resources);
        }
        // 确认计划时，会启动的应用必须和看到的一样
        let starts = match cx.core.subscribers(&a.r#type) {
            Ok(v) => v,
            Err(e) => {
                return Preview::failed(summary, RequestError::failed(e)).resources(resources);
            }
        };
        let summary = match starts.is_empty() {
            true => summary,
            false => format!("{summary}，会启动 {}", starts.join("、")),
        };
        let mut p = Preview::ok(summary, format!("event.emit {}", a.r#type), json!({}));
        p.check = json!({"starts": starts});
        p.data = json!({"request_id": cx.request_id});
        p.resources(resources)
    }
    fn execute(
        &self,
        cx: &Cx,
        _capability: &str,
        args: &Value,
        _approved: &Preview,
    ) -> RequestResult {
        let a: EventEmitArgs = parse(args)?;
        let event = Event {
            event_type: a.r#type,
            payload: a.payload,
            source: cx.app_id.to_string(),
            target: None,
        };
        cx.core
            .publish(event, Some(cx.request_id), cx.depth + 1)
            .map_err(RequestError::failed)?;
        Ok(json!({}))
    }
    fn reconcile(&self, cx: &Cx, _capability: &str, _data: &Value) -> Reconciled {
        match cx.core.store.records("parent_id = ?1", [cx.request_id]) {
            Ok(r) if r.iter().any(|r| r.kind == RecordType::Event) => {
                Reconciled::Succeeded(json!({}))
            }
            Ok(_) => Reconciled::NotExecuted,
            Err(_) => Reconciled::Unknown,
        }
    }
}
