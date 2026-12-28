//! `notify/main`：通知。怎么显示由界面提供的 `Notifier` 决定。

use serde_json::Value;

use super::{BuiltinActor, Cx};
use crate::{
    capability::{NotifyArgs, NotifyReply, parse, to_value},
    types::{Preview, RequestResult},
};

pub struct NotifyActor;

impl BuiltinActor for NotifyActor {
    fn id(&self) -> &'static str {
        "notify/main"
    }
    fn preview(&self, _cx: &Cx, _capability: &str, args: &Value) -> Preview {
        match parse::<NotifyArgs>(args) {
            Ok(a) => Preview::ok(
                format!("通知“{}”：{}", a.title, a.body),
                "notify",
                to_value(&NotifyReply { delivered: true }),
            ),
            Err(e) => Preview::failed("通知", e),
        }
    }
    fn execute(
        &self,
        cx: &Cx,
        _capability: &str,
        args: &Value,
        _approved: &Preview,
    ) -> RequestResult {
        let a: NotifyArgs = parse(args)?;
        let delivered = cx.core.notify(cx.app_id, &a.title, &a.body, "");
        Ok(to_value(&NotifyReply { delivered }))
    }
}
