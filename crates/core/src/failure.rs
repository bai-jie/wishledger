//! 一次运行为什么失败：由账本里的记录推测，不问模型。
//! 不是代码的错时，让模型改代码只会白花钱，所以直接说原因和该做什么。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    approver::{ASK_USER, Answer, BasisKind},
    capability,
    core::Core,
    ledger::{DbResult, Record, RecordType},
    sandbox::StoppedBy,
    timeline::{EntryKind, Operation, OperationStatus, RunDetail, TimelineEntry},
    types::ErrorCode,
};

/// 失败原因。是推测，可能不准。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Failure {
    /// 多半是代码的错，可以让模型修
    pub code: bool,
    pub reason: String,
    /// 不是代码的错时，该做什么
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advice: Option<String>,
    /// 去哪里处理
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go: Option<Place>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// 这个应用的设置
    Settings,
    /// 模型服务和模型配置
    Models,
    Rules,
    /// 另一次运行
    Run(i64),
}

fn code(reason: impl Into<String>) -> Failure {
    Failure {
        code: true,
        reason: reason.into(),
        advice: None,
        go: None,
    }
}

fn other(reason: impl Into<String>, advice: impl Into<String>, go: Option<Place>) -> Failure {
    Failure {
        code: false,
        reason: reason.into(),
        advice: Some(advice.into()),
        go,
    }
}

const AGAIN: &str = "过一会儿再运行一次。";
const OURS: &str = "再运行一次；还是这样，就是 wishledger 自己的问题，改应用没有用。";

/// 不是应用自己抛出的错。
fn stopped(by: StoppedBy) -> Option<Failure> {
    Some(match by {
        StoppedBy::App | StoppedBy::Input => return None,
        StoppedBy::Exit => other("运行到一半时系统退出了。", "再运行一次就行。", None),
        StoppedBy::Disabled => other(
            "运行到一半时你停用了它。",
            "想让它做完，就重新启用，再运行一次。",
            None,
        ),
        StoppedBy::System => other("系统自己出了问题，不是应用的错。", OURS, None),
        StoppedBy::Limit => {
            code("它用的时间、内存或请求数超过了上限，多半是代码做得太多，或者停不下来。")
        }
    })
}

/// JS 引擎自己报的错：一定是代码没有处理好。
pub(crate) fn engine_error(e: &str) -> bool {
    let first = e.lines().next().unwrap_or_default();
    [
        "cannot read property",
        "cannot set property",
        "is not a function",
        "is not defined",
        "is not iterable",
        "not an object",
        "unexpected token",
        "Unexpected token",
        "invalid array index",
        "Maximum call stack",
    ]
    .iter()
    .any(|p| first.contains(p))
}

impl Core {
    /// 做完了的不说是代码的错：请求没做成可能是应用料到的，结果对不对只有用户知道。
    pub(crate) fn failure_of(&self, start: &Record, d: &RunDetail) -> DbResult<Option<Failure>> {
        let e: &TimelineEntry = &d.entry;
        let ours = matches!(
            e.kind,
            EntryKind::Run
                | EntryKind::Preview
                | EntryKind::Plan
                | EntryKind::Undo
                | EntryKind::Action
        );
        if e.erased || e.in_progress || !ours {
            return Ok(None);
        }
        let own = || d.operations.iter().filter(|o| Some(o.run_id) == e.run_id);
        let bad = |o: &&Operation| {
            matches!(
                o.status,
                OperationStatus::Denied
                    | OperationStatus::Failed
                    | OperationStatus::Unknown
                    | OperationStatus::NotExecuted
            )
        };
        let last = own().rfind(bad);
        let Some(error) = &e.error else {
            let f = last.map(|o| self.failed_request(start, o)).transpose()?;
            return Ok(f.filter(|f| !f.code));
        };
        if let Some(f) = d.stopped_by.and_then(stopped) {
            return Ok(Some(f));
        }
        // 执行计划和撤销不运行代码
        if matches!(e.kind, EntryKind::Plan | EntryKind::Undo) {
            return Ok(Some(match last {
                Some(o) => self.failed_request(start, o)?,
                None => other("没有做完。", OURS, None),
            }));
        }
        // 应用把请求的错误原样抛出，或包了一层
        let mut cause = own().filter(bad).filter(|o| {
            let m = o.error.as_deref().unwrap_or_default();
            let m = m.lines().next().unwrap_or_default();
            !m.is_empty() && error.contains(m)
        });
        if let Some(o) = cause.next_back() {
            return self.failed_request(start, o).map(Some);
        }
        if !engine_error(error) {
            // 应用自己抛的，而它读的网页没有正常返回
            let status = |o: &Operation| {
                let ok = o.capability == "net.get" && o.status == OperationStatus::Succeeded;
                let status = o.reply.as_ref()?["status"].as_u64()?;
                (ok && status >= 400).then_some(status)
            };
            if let Some(s) = own().filter_map(status).next_back() {
                let why = format!("它读的网站没有给出网页（HTTP {s}）。");
                return Ok(Some(match s {
                    404 | 410 => other(
                        why,
                        "多半是那个网页已经不在了：打开网址看看，再到设置里换成对的。",
                        Some(Place::Settings),
                    ),
                    401 | 403 => other(
                        why,
                        "网站不让看：需要登录或密钥，或不许程序读取。看看设置里的网址和密钥对不对。",
                        Some(Place::Settings),
                    ),
                    _ => other(why, "多半是网站暂时有问题。".to_string() + AGAIN, None),
                }));
            }
            if let Some(o) = last {
                let f = self.failed_request(start, o)?;
                if !f.code {
                    return Ok(Some(f));
                }
            }
        }
        Ok(Some(code("它的代码出错了，没有做完。")))
    }

    /// 一个请求为什么没有成功。
    fn failed_request(&self, start: &Record, o: &Operation) -> DbResult<Failure> {
        let what = match capability::find(&o.capability) {
            Some(c) => c.description,
            None => "请求别的应用",
        };
        let error = o.error.as_deref().unwrap_or_default();
        let model = o.capability == "llm.ask";
        let file = o.capability.starts_with("fs.");
        if matches!(
            o.status,
            OperationStatus::Unknown | OperationStatus::NotExecuted
        ) {
            return Ok(other(
                format!("“{what}”做到一半时系统退出了。"),
                "先看看它实际做了没有，再运行一次。",
                None,
            ));
        }
        if o.status == OperationStatus::Denied {
            return Ok(denied(what, o, error));
        }
        // 请求的错误由系统写
        if error.starts_with("账本出错") && capability::find(&o.capability).is_some() {
            return Ok(other("系统自己出了问题，不是应用的错。", OURS, None));
        }
        Ok(match o.code.unwrap_or(ErrorCode::Failed) {
            _ if capability::find(&o.capability).is_none()
                && o.code != Some(ErrorCode::InvalidArgs) =>
            {
                match self.run_of_request(o.request_id)? {
                    Some(run) => other(
                        "它请求的另一个应用没有做成。",
                        "要看的是那个应用的那次运行，改这个应用没有用。",
                        Some(Place::Run(run)),
                    ),
                    None => other(
                        "它要请求的能力，现在没有启用中的应用提供。",
                        "先安装、启用提供它的应用。",
                        None,
                    ),
                }
            }
            ErrorCode::InvalidArgs | ErrorCode::AlreadyExists | ErrorCode::Deadlock => {
                code(format!("它要{what}，但代码里的请求写得不对。"))
            }
            _ if model && error.starts_with("模型没有按要求的格式回答") => {
                code("模型没有按代码要求的格式回答；要求可能写得不清楚或太严。")
            }
            ErrorCode::Unavailable if model => other(
                "还没有给它设置能用的模型。",
                "先添加一个模型，或给它换一个。",
                Some(Place::Models),
            ),
            ErrorCode::LimitExceeded if model && error.contains("到了上限") => other(
                "模型服务用到了你设的上限。",
                "等到明天，或把上限调高。",
                Some(Place::Models),
            ),
            _ if model => other(
                "模型服务没有正常回答。",
                AGAIN.to_string()
                    + "一直这样，就看看模型服务的密钥、余额和模型名称，或换一个模型。",
                Some(Place::Models),
            ),
            ErrorCode::Network | ErrorCode::Timeout => other(
                "网断了，或者网站连不上。",
                AGAIN.to_string() + "一直这样，就看看设置里的网址对不对、网站还在不在。",
                None,
            ),
            // 要改的是用户的文件，改代码没有用
            ErrorCode::LimitExceeded
                if capability::SAVES.contains(&&*o.capability) && error.contains("1 MB") =>
            {
                other(
                    "它写的那个文件太大了，最多 1 MB。",
                    "把那个文件改名或移走，它可以从新的文件写起；或在设置里换一个文件夹。",
                    Some(Place::Settings),
                )
            }
            ErrorCode::Unsupported if capability::SAVES.contains(&&*o.capability) => other(
                format!("那个文件它改不了：{error}。"),
                "看看是不是你想让它写的那个；想让它写，就把原来的改名、移走，或按上面说的改好。",
                None,
            ),
            ErrorCode::NotFound if file && self.is_chosen(start, error) => other(
                "设置里选的文件夹不见了：可能改了名、移走了，或者所在的磁盘没有接上。",
                "把它放回去，或在设置里重新选。",
                Some(Place::Settings),
            ),
            ErrorCode::CrossDevice => other(
                "两个文件夹不在同一个磁盘上，不支持这样移动。",
                "在设置里换成同一个磁盘上的文件夹。",
                Some(Place::Settings),
            ),
            ErrorCode::Changed if file => {
                other("文件或文件夹在它做的时候变了。", "再运行一次就行。", None)
            }
            ErrorCode::Failed if file => other(
                "系统不让它读写这里，或者磁盘有问题。",
                "看看那个文件夹你自己能不能打开、磁盘满了没有。",
                None,
            ),
            _ => code(format!("它要{what}，没有成功，代码也没有处理好。")),
        })
    }

    /// 出错信息里说的正是设置里填的文件夹。
    fn is_chosen(&self, start: &Record, error: &str) -> bool {
        let settings = self.store.resolve(start, "/settings").unwrap_or_default();
        let home = self.home().display().to_string();
        let values = settings.as_object().into_iter().flat_map(|s| s.values());
        values.filter_map(|v| v.as_str()).any(|v| {
            let v = v.trim_end_matches('/');
            let full = match v.strip_prefix("~/") {
                Some(rest) => format!("{home}/{rest}"),
                None => v.to_string(),
            };
            full.starts_with('/')
                && [&full, v]
                    .iter()
                    .any(|p| error.contains(&format!("：{p} ")))
        })
    }

    fn run_of_request(&self, request: i64) -> DbResult<Option<i64>> {
        let r = self.store.records(
            "parent_id = ?1 AND type = 'run_start' ORDER BY id DESC LIMIT 1",
            [request],
        )?;
        Ok(r.first().map(|r| r.id))
    }

    /// 一次运行的失败原因；没有这次运行、没有失败时为空。
    pub(crate) fn failure_of_run(&self, run: i64) -> DbResult<Option<Failure>> {
        let start = self.store.record(run)?;
        let Some(start) = start.filter(|r| r.kind == RecordType::RunStart) else {
            return Ok(None);
        };
        Ok(self.run_detail(start.id)?.and_then(|d| d.failure))
    }
}

fn denied(what: &str, o: &Operation, error: &str) -> Failure {
    if let Some(a) = o.asked.last() {
        let again =
            "想让它做，就再运行一次并批准；不想让它做，就停用它，或用“修改它”说清楚不要做什么。";
        let who = match (a.capability == ASK_USER, a.answer) {
            (true, Answer::Deny) => format!("你拒绝了它“{what}”的请求。"),
            (true, _) => format!("它要“{what}”，等你批准，但没有等到答复。"),
            (false, _) => format!("审批时，模型没有同意它“{what}”。"),
        };
        let go = (a.capability != ASK_USER).then_some(Place::Rules);
        return other(who, again, go);
    }
    let Some(basis) = &o.basis_kind else {
        return other(format!("它要“{what}”，没有得到允许。"), OURS, None);
    };
    match basis {
        BasisKind::Rule => other(
            format!("你加的规则不让它“{what}”。"),
            "想让它做，就改规则；不想让它做，就停用它，或用“修改它”说清楚不要做什么。",
            Some(Place::Rules),
        ),
        _ if error.contains("应用已停用") => other(
            "运行到一半时你停用了它。",
            "想让它做完，就重新启用，再运行一次。",
            None,
        ),
        _ if o.basis.as_deref().is_some_and(|b| b.contains("换了位置")) => other(
            "设置里选的文件夹换了位置，和你确认时不一样。",
            "在设置里重新选。",
            Some(Place::Settings),
        ),
        _ if o
            .basis
            .as_deref()
            .is_some_and(|b| b.contains("设置里没有选这个密钥")) =>
        {
            code("它要用一个设置里没有的密钥。")
        }
        BasisKind::Permission => code(format!(
            "它要“{what}”，超出了你同意过的权限。可能是代码写错了，也可能是真的需要更多权限。"
        )),
        _ => code(format!("它要“{what}”，但那里应用不能碰。")),
    }
}
