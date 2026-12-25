//! `random/main`：随机数。

use serde_json::Value;

use super::{BuiltinActor, Cx, Reconciled};
use crate::{
    capability::{RandomBytesArgs, RandomBytesReply, parse, to_value},
    types::{Preview, RequestError, RequestResult},
};

pub struct RandomActor;

impl BuiltinActor for RandomActor {
    fn id(&self) -> &'static str {
        "random/main"
    }
    fn preview(&self, _cx: &Cx, _capability: &str, _args: &Value) -> Preview {
        Preview::ok("取随机字节", "", Value::Null)
    }
    fn execute(
        &self,
        _cx: &Cx,
        _capability: &str,
        args: &Value,
        _approved: &Preview,
    ) -> RequestResult {
        let a: RandomBytesArgs = parse(args)?;
        let mut bytes = vec![0; a.length as usize];
        getrandom::fill(&mut bytes).map_err(RequestError::failed)?;
        Ok(to_value(&RandomBytesReply { bytes }))
    }
    fn reconcile(&self, _cx: &Cx, _capability: &str, _data: &Value) -> Reconciled {
        Reconciled::NotExecuted
    }
}
