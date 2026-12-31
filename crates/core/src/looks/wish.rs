//! 许愿换外观：模型只看正在改的那份外观、可选项和应用的名称，回答改哪几项。
//! 改完先给用户预览，不直接换上。模型的话不可信：能改什么由 `Look` 的类型和范围定。

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    bounds::{MAX_DEPTH, check_text, check_value},
    capability::to_value,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::{DbResult, NewRecord, RecordType},
    llm::{self, LlmConfig, LlmUse},
    model_call::Question,
    model_usage::{ByCommand, Source},
    models::{Chosen, Cost, WISH},
    text::clip,
    wish,
};

use super::{
    Look, LookFrom, Saved,
    paint::{Paint, paint},
    prompt, save, trim,
};

const MAX_TEXT: usize = 1000;
const MAX_SAID: usize = 1000;
const MAX_OUTPUT: usize = 200_000;
/// 等一次回答最多多久。
const TIME: Duration = Duration::from_secs(180);

/// 许愿之前要告诉用户的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookNotice {
    pub text: String,
    /// 发给谁；开始时要带上，换了要重新看。没有表示还没有设置模型
    pub to: Option<String>,
    /// 正在进行一次
    pub working: bool,
    /// 记录发给模型的完整内容
    pub records_input: bool,
}

/// 许愿的结果，还没有换上。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LookWish {
    pub id: i64,
    /// 改好的，也存着一份；什么都没改成时为空
    pub look: Option<Look>,
    pub paint: Option<Paint>,
    /// 和许愿时那份比，改了什么；由系统比较得出
    pub changes: Vec<String>,
    /// 模型给的不合格、没有采用的
    pub ignored: Vec<String>,
    /// 模型的说明
    pub said: Option<String>,
    /// 模型说做不到的部分
    pub cannot: Option<String>,
    pub to: String,
    pub model: Option<String>,
    pub cost: Option<Cost>,
    pub error: Option<String>,
}

/// 正在进行的那次；一次一个。
#[derive(Default)]
pub struct Wishing(Mutex<Option<Arc<AtomicBool>>>);

struct Turn<'a>(&'a Wishing, Arc<AtomicBool>);

impl Wishing {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<AtomicBool>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn start(&self) -> Option<Turn<'_>> {
        let mut now = self.lock();
        if now.is_some() {
            return None;
        }
        let flag = Arc::new(AtomicBool::new(false));
        *now = Some(flag.clone());
        Some(Turn(self, flag))
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.0.lock() = None;
    }
}

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}

/// 模型的一次回答。
#[derive(Default)]
struct Answer {
    output: Option<Value>,
    /// 记账用的原话
    raw: Value,
    model: Option<String>,
    cost: Option<Cost>,
    error: Option<String>,
}

/// 把模型给的几项放到 `base` 上：一项一项来，不合格的那项不采用。返回没采用的。
fn put(base: &Look, change: &Value, apps: &[String]) -> (Look, Vec<String>) {
    let mut look = base.clone();
    let mut ignored = vec![];
    let known = to_value(&Look::default());
    let mut unknown = 0;
    for (k, v) in change.as_object().into_iter().flatten() {
        let Some(default) = known.get(k) else {
            unknown += 1;
            continue;
        };
        let mut v = v.clone();
        if ["pinned", "large"].contains(&k.as_str()) {
            // 发给模型的是第几个，不是应用的 ID
            let number = |x: &Value| {
                let n = x.as_u64().or_else(|| x.as_str()?.trim().parse().ok())?;
                apps.get(usize::try_from(n).ok()?.checked_sub(1)?)
            };
            v = match v.as_array() {
                Some(all) => json!(all.iter().filter_map(number).collect::<Vec<_>>()),
                None => v,
            };
        }
        // 写 null 是恢复这一项的默认
        if v.is_null() {
            v = default.clone();
        }
        let mut all = to_value(&look);
        all[k] = v;
        match serde_json::from_value::<Look>(all) {
            Ok(l) if l.check().is_ok() => look = l,
            Ok(l) => ignored.extend(l.check().err()),
            Err(_) => ignored.push(format!("“{}”给的值不对", prompt::title(k))),
        }
    }
    if unknown > 0 {
        ignored.push(format!("有 {unknown} 项不是可以改的"));
    }
    (look, ignored)
}

impl Core {
    pub(crate) fn look_notice(&self) -> DbResult<LookNotice> {
        let n = self.wish_notice()?;
        Ok(LookNotice {
            text: match n.no_model {
                true => "还没有设置模型，不能用一句话换；下面的仍然可以自己选".into(),
                false => format!(
                    "你写的这句话、正在改的这份外观、可选的项目和你装着的应用的名称，会{}。\
                     不会发送：应用的说明和数据、设置、文件、历史。",
                    n.who
                ),
            },
            to: (!n.no_model).then_some(n.to),
            working: self.look_wishing.lock().is_some(),
            records_input: n.records_input,
        })
    }

    pub fn cancel_look_wish(&self) {
        if let Some(flag) = &*self.look_wishing.lock() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn record_look(&self, id: i64, step: &str, mut body: Value) -> DbResult<()> {
        body["step"] = json!(step);
        let r = NewRecord::new(RecordType::Look, body)
            .parent(id)
            .apart(&["/instructions", "/content"]);
        self.append(r).map(|_| ())
    }

    /// 问一次，等到有结果。模型没有答成也是一个结果，原因在 `error`。
    /// `from`：在哪份的基础上改，不写是现在用的。`to`：用户看到的是发给谁。
    pub fn wish_look(
        &self,
        id: i64,
        text: String,
        to: &str,
        from: Option<Look>,
    ) -> CommandResult<LookWish> {
        let invalid = |m: String| error(CommandErrorCode::Invalid, m);
        // 先登记：从这时起取消都有效
        let turn = self.look_wishing.start().ok_or_else(|| {
            let m = "正在按上一句改，等它做完或取消";
            error(CommandErrorCode::NotReady, m)
        })?;
        if text.trim().is_empty() {
            return Err(invalid("要写想换成什么样".into()));
        }
        if text.chars().count() > MAX_TEXT {
            return Err(invalid(format!("太长了，最多 {MAX_TEXT} 个字")));
        }
        // 核对的、发送的是同一份：期间换了模型也不会发到别处
        let chosen = self.model_for_system(LlmUse::Wish)?;
        let notice = self.look_notice()?;
        if notice.to.is_none() {
            return Err(error(CommandErrorCode::NotReady, notice.text));
        }
        if chosen.to() != to {
            return Err(error(
                CommandErrorCode::Stale,
                "许愿用的模型变了，没有发出去，请重新看一遍会发给谁",
            ));
        }
        let base = match from {
            Some(l) => self.checked_look(l)?,
            None => self.look_now()?.look,
        };
        let names = self.app_names()?;
        let apps: Vec<String> = names.keys().cloned().collect();
        let nonce = llm::nonce().map_err(|e| error(CommandErrorCode::Internal, e))?;
        let content = prompt::prompt(&text, &base, &names, &nonce);
        let mut send = json!({"to": to, "bytes": content.len()});
        if notice.records_input {
            send["instructions"] = json!(prompt::SYSTEM);
            send["content"] = json!(content);
        }
        self.record_look(id, "send", send)?;
        let stopped = || match turn.1.load(Ordering::Relaxed) {
            true => Some("你取消了".to_string()),
            false => self.closing_reason(),
        };
        let a = match &chosen {
            Chosen::Model(m) => {
                let q = Question {
                    dialog: None,
                    what: WISH,
                    source: Some(Source::Look(id)),
                    instructions: prompt::SYSTEM,
                    content: Some(&content),
                    images: &[],
                    messages: &[],
                    untrusted: false,
                    schema: Some(&prompt::output_schema()),
                    fix: false,
                    timeout: TIME,
                };
                match self.ask_model_live(m, &q, &stopped, None) {
                    Ok(a) => Answer {
                        output: a.json.or_else(|| find_json(&a.text)),
                        raw: json!(clip(&a.text, 100_000)),
                        model: Some(a.model),
                        cost: a.cost,
                        error: None,
                    },
                    Err(e) => Answer {
                        error: Some(e.error.message),
                        cost: e.cost,
                        ..Answer::default()
                    },
                }
            }
            Chosen::Command(c) => self.look_from_command(id, c.clone(), content, &stopped)?,
        };
        let mut reply = json!({"model": a.model, "cost": a.cost});
        match &a.error {
            Some(e) => reply["error"] = json!(e),
            None => reply["output"] = a.raw.clone(),
        }
        self.record_look(id, "reply", reply)?;
        let mut w = LookWish {
            id,
            look: None,
            paint: None,
            changes: vec![],
            ignored: vec![],
            said: None,
            cannot: None,
            to: to.into(),
            model: a.model,
            cost: a.cost,
            error: a.error,
        };
        if w.error.is_some() {
            return Ok(w);
        }
        let Some(o) = a.output.filter(|o| o.is_object() && check_value(o).is_ok()) else {
            w.error = Some("模型没有按要求的格式回答，什么都没有改，可以再试一次".into());
            return Ok(w);
        };
        let said = |k: &str| {
            let s = o[k].as_str().unwrap_or_default().trim();
            (!s.is_empty()).then(|| clip(s, MAX_SAID))
        };
        (w.said, w.cannot) = (said("message"), said("cannot"));
        let (look, ignored) = put(&base, &o["change"], &apps);
        w.ignored = ignored;
        // 等的时候可能卸载了应用
        let look = self.checked_look(look)?;
        w.changes = look.changes(&base, &names);
        if look == base {
            return Ok(w);
        }
        w.paint = Some(paint(&look));
        let entry = Saved {
            id,
            time: self.now(),
            used: None,
            from: LookFrom::Wish,
            text: Some(text),
            said: w.said.clone(),
            base,
            look: look.clone(),
            erased: false,
        };
        w.look = Some(look);
        self.store.tx(|tx| {
            save(tx, &entry)?;
            trim(tx)
        })?;
        Ok(w)
    }

    /// 用外部命令问。默认的命令把要求和格式写在参数里，换成这里的；用户自己的命令，要求写在前面。
    fn look_from_command(
        &self,
        id: i64,
        mut c: LlmConfig,
        content: String,
        stopped: &dyn Fn() -> Option<String>,
    ) -> DbResult<Answer> {
        let schema = prompt::output_schema().to_string();
        let mut swap = |from: &str, to: &str| {
            let all = c.command.iter_mut().filter(|a| *a == from);
            all.map(|a| *a = to.into()).count() > 0
        };
        let own = swap(wish::prompt::SYSTEM, prompt::SYSTEM);
        let own = swap(&wish::prompt::output_schema(false).to_string(), &schema) && own;
        let text = match own {
            true => content,
            false => format!(
                "{}\n\n{content}\n只输出一个 JSON，符合：{schema}",
                prompt::SYSTEM
            ),
        };
        let max = c.max_usd().filter(|m| *m > 0.0).map(Cost::usd);
        let mut used = ByCommand {
            model: None,
            cost_usd: None,
            max_usd: c.max_usd(),
            failed: true,
            stopped: false,
            began: Instant::now(),
        };
        let done = self
            .with_llm_place(|p| llm::call(&c, p, TIME, text, MAX_OUTPUT, stopped))
            .unwrap_or_else(|e| Err(e.into()));
        let (code, out, err) = match done {
            Ok(r) => r,
            Err(e) => {
                if e.started {
                    used.stopped = stopped().is_some();
                    self.note_command(WISH, Source::Look(id), used)?;
                }
                return Ok(Answer {
                    // 可能已经花了钱
                    cost: max.filter(|_| e.started),
                    error: Some(format!("外部命令：{}", e.reason)),
                    ..Answer::default()
                });
            }
        };
        let r = llm::unwrap(&out);
        let cost = r.cost_usd.map(Cost::usd).or(max);
        let failed = match &r.output {
            Err(e) if e.starts_with("出错") => Some(e.clone()),
            _ if code != Some(0) => Some(clip(err.lines().next().unwrap_or("没有说明原因"), 300)),
            _ => None,
        };
        used.model = r.model.clone();
        used.cost_usd = r.cost_usd;
        used.failed = failed.is_some();
        self.note_command(WISH, Source::Look(id), used)?;
        Ok(Answer {
            raw: match &r.output {
                Ok(v) if check_value(v).is_ok() => v.clone(),
                _ => json!(clip(&out, 100_000)),
            },
            output: r.output.ok(),
            model: r.model,
            cost,
            error: failed.map(|e| format!("外部命令失败：{e}")),
        })
    }
}

/// 前后多写了话，或包在 ``` 里。
fn find_json(text: &str) -> Option<Value> {
    let inner = text.get(text.find('{')?..=text.rfind('}')?)?;
    check_text(inner, MAX_DEPTH).ok()?;
    let v: Map<String, Value> = serde_json::from_str(inner).ok()?;
    Some(Value::Object(v))
}

/// 应用的名称，按发给模型的顺序。
pub(super) type Names = BTreeMap<String, String>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_options_are_left_out_one_by_one() {
        let apps = ["a".to_string(), "b".to_string()];
        let base = Look {
            font_size: 20,
            pinned: vec!["a".into()],
            ..Look::default()
        };
        let change = json!({
            "font_size": null, "radius": 99, "accent": "#ff8800", "mode": "purple",
            "pinned": [2, "1", 9, 0], "css": "x", "sections": ["ask"], "large": "all",
        });
        let (l, ignored) = put(&base, &change, &apps);
        let want = Look {
            accent: Some("#ff8800".to_string().try_into().unwrap()),
            pinned: vec!["b".into(), "a".into()],
            ..Look::default()
        };
        assert_eq!(l, want);
        assert_eq!(ignored.len(), 5, "{ignored:?}");
        assert!(!ignored.join("").contains("css"), "不照抄模型写的");
        assert_eq!(put(&base, &json!([1]), &apps).0, base);
    }
}
