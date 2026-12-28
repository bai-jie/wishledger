//! `time/main`：时间。定时事件见 scheduler.rs。

use chrono::{DateTime, Datelike, Local, SecondsFormat, TimeZone, Timelike};
use serde_json::Value;

use super::{BuiltinActor, Cx, Reconciled};
use crate::{
    capability::{LocalTime, TimeNowReply, to_value},
    types::{Preview, RequestResult},
};

pub struct TimeActor;

pub fn local(ms: i64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Local::now)
}

/// `time.now` 的回复；例子里模拟的也是它，两边一样。要毫秒有 `unix_ms`。
pub fn reply<Tz: TimeZone<Offset: std::fmt::Display>>(t: &DateTime<Tz>) -> TimeNowReply {
    TimeNowReply {
        unix_ms: t.timestamp_millis(),
        iso: t.to_rfc3339_opts(SecondsFormat::Secs, false),
        local: LocalTime {
            year: t.year(),
            month: t.month(),
            day: t.day(),
            hour: t.hour(),
            minute: t.minute(),
            second: t.second(),
            weekday: t.weekday().number_from_monday(),
        },
    }
}

impl BuiltinActor for TimeActor {
    fn id(&self) -> &'static str {
        "time/main"
    }
    fn preview(&self, _cx: &Cx, _capability: &str, _args: &Value) -> Preview {
        Preview::ok("读取当前时间", "", Value::Null)
    }
    fn execute(
        &self,
        cx: &Cx,
        _capability: &str,
        _args: &Value,
        _approved: &Preview,
    ) -> RequestResult {
        Ok(to_value(&reply(&local(cx.core.now()))))
    }
    fn reconcile(&self, _cx: &Cx, _capability: &str, _data: &Value) -> Reconciled {
        Reconciled::NotExecuted
    }
}
