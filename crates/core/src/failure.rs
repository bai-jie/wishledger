//! 一次运行为什么失败：由账本里的记录推测，不问模型。
//! 不是代码的错时，让模型改代码只会白花钱，所以直接说原因和该做什么。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    approver::{ASK_USER, Answer, Asked, BasisKind},
    asking::REFUSED_IT,
    builtin::fs::{BRINGS_IN, COPIES_IN},
    capability,
    core::Core,
    ledger::{DbResult, Record, RecordType},
    optional::{FILLED, MUST_FILL, REFUSED},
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// 这个应用的设置
    Settings,
    /// 模型服务和模型配置
    Models,
    Rules,
    /// 这个应用的权限（权限开关）
    Permissions(String),
    /// 没等到答复的请求
    Approvals,
    /// 另一次运行
    Run(i64),
}

/// 请求了清单没写的、别的应用实现的能力。
pub(crate) const NOT_IN_MANIFEST: &str = "清单里没有写它";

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

/// 停用的是请求它的应用时，错误信息里这样写，后面是应用的编号。
pub(crate) const ASKER: &str = "请求它的应用 ";
/// 请求已经允许、还没做完时又收紧了：给应用的错误信息里这样写。
pub(crate) const WITHDRAWN: &str = "做到一半时不再允许";
/// 系统退出时，没有做完的说的原因。
pub(crate) const CLOSING: &str = "系统正在退出";
/// 正在等用户答复时又收紧了，不再等：答复的理由里这样写。
pub(crate) const CLOSED: &str = "等你答复时改成了不允许";
const AGAIN: &str = "过一会儿再运行一次。";
const OURS: &str = "再运行一次；还是这样，就是 wishledger 自己的问题，改应用没有用。";

/// 系统写的话里，请求它的是哪个应用。
fn asker_in(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once(ASKER)?;
    rest.split_once(' ').map(|(app, _)| app)
}

/// 被用户收紧的权限、规则，或审批挡住的。
fn blocked(o: &Operation) -> bool {
    o.status == OperationStatus::Denied
        && (!o.asked.is_empty()
            || matches!(
                o.basis_kind,
                Some(BasisKind::Rule | BasisKind::Switch | BasisKind::Optional)
            )
            || o.error.as_deref().is_some_and(|e| e.contains(WITHDRAWN)))
}

/// 应用停用了，运行中止。停用的可能是请求它的那个应用，看系统写的错误信息。
fn disabled(error: &str) -> Failure {
    match asker_in(error) {
        Some(app) => other(
            format!("运行到一半时，请求它的应用 {app} 停用或卸载了。"),
            format!("想让它做完，就启用 {app}，再运行一次 {app}。"),
            None,
        ),
        None => other(
            "运行到一半时你停用了它。",
            "想让它做完，就重新启用，再运行一次。",
            None,
        ),
    }
}

/// 用户在对话里点了停止之后，不再做的操作这样写原因。
pub(crate) const HALTED: &str = "你点了停止";

fn halted() -> Failure {
    other("你点了停止，后面的没有做。", "想接着做，就再说一次。", None)
}

/// 不是应用自己抛出的错。
fn stopped(by: StoppedBy, error: &str) -> Option<Failure> {
    Some(match by {
        StoppedBy::App | StoppedBy::Input => return None,
        StoppedBy::Exit => other("运行到一半时系统退出了。", "再运行一次就行。", None),
        StoppedBy::Disabled => disabled(error),
        StoppedBy::User => halted(),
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
        let mut found = self.find_failure(start, d)?;
        if let Some(f) = found.as_mut().filter(|f| !f.code)
            && let Some(event) = start.parent_id
            && self.has_unanswered(event, &d.entry.app_id)?
        {
            f.advice = Some(
                "想让它做，就到“待批准”里答复，它会重新运行一次；不想让它做，就在那里选“不允许”。"
                    .into(),
            );
            f.go = Some(Place::Approvals);
        }
        Ok(found)
    }

    fn find_failure(&self, start: &Record, d: &RunDetail) -> DbResult<Option<Failure>> {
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
        if let Some(f) = d.stopped_by.and_then(|by| stopped(by, error)) {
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
        let cause = (cause.next_back())
            .map(|o| self.failed_request(start, o))
            .transpose()?;
        // 被你挡住的先说：应用没料到，后面才抛出别的错，看起来像代码写错了
        if cause.as_ref().is_none_or(|f| f.code)
            && let Some(o) = own().rfind(|o| blocked(o))
        {
            return self.failed_request(start, o).map(Some);
        }
        if cause.is_some() {
            return Ok(cause);
        }
        if !engine_error(error) {
            // 应用自己抛的，而它读的网页没有正常返回
            let status = |o: &Operation| {
                let sent = o.capability == capability::SEND;
                let ok =
                    (sent || o.capability == "net.get") && o.status == OperationStatus::Succeeded;
                let status = o.reply.as_ref()?["status"].as_u64()?;
                (ok && status >= 400).then_some((status, sent))
            };
            if let Some((s, sent)) = own().filter_map(status).next_back() {
                let why = match sent {
                    true => format!("它往网站提交的，网站没有收下（HTTP {s}）。"),
                    false => format!("它读的网站没有给出网页（HTTP {s}）。"),
                };
                return Ok(Some(match s {
                    404 | 410 => other(
                        why,
                        "多半是那个网页已经不在了：打开网址看看，再到设置里换成对的。",
                        Some(Place::Settings),
                    ),
                    400 | 422 if sent => code(format!("{why}多半是提交的格式不合它的要求。")),
                    500.. if sent => other(
                        why,
                        "可能已经收下了一部分：先到那个网站上看看有没有，再运行一次。",
                        None,
                    ),
                    401 | 403 => other(
                        why,
                        match sent {
                            true => {
                                "网站不许：密钥不对，或密钥没有写那里的权限。看看设置里的网址和密钥对不对。"
                            }
                            false => {
                                "网站不让看：需要登录或密钥，或不许程序读取。看看设置里的网址和密钥对不对。"
                            }
                        },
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
        if o.capability == capability::SEND && o.status == OperationStatus::Unknown {
            return Ok(other(
                "它往网站提交了内容，但没有等到回复，不知道有没有成功。",
                "先到那个网站上看看有没有。没有的话再运行一次：它再提交同样的内容时，会先问你。",
                None,
            ));
        }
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
        if error == CLOSING {
            return Ok(other("运行到一半时系统退出了。", "再运行一次就行。", None));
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
                    None if o.code == Some(ErrorCode::Timeout) => other(
                        "它请求的另一个应用一直在忙，没有等到。",
                        "先看看那个应用在做什么，是不是在等你批准；做完了再运行一次。",
                        None,
                    ),
                    None if error.contains(NOT_IN_MANIFEST) => {
                        code(format!("它请求 {}，但清单里没有写。", o.capability))
                    }
                    None if o.code == Some(ErrorCode::Denied) => other(
                        format!("你不允许它请求 {}。", o.capability),
                        "想让它做，就到权限那里改回来。",
                        Some(Place::Permissions(o.app_id.clone())),
                    ),
                    None => other(
                        "它要请求的能力，现在没有应用来做。",
                        "到它的权限那里，选用一个能做的应用；没有就先装一个。",
                        Some(Place::Permissions(o.app_id.clone())),
                    ),
                }
            }
            ErrorCode::InvalidArgs | ErrorCode::AlreadyExists | ErrorCode::Deadlock => {
                code(format!("它要{what}，但代码里的请求写得不对。"))
            }
            _ if error.contains(crate::secrets::CANNOT_OPEN) => other(
                "它要用的密钥现在打不开，不是应用的错。",
                "到“我的 → 密钥”解锁，或重新填。",
                Some(Place::Models),
            ),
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
            ErrorCode::LimitExceeded
                if o.capability == capability::COPY && error.starts_with("放不下") =>
            {
                other(
                    format!("{error}。"),
                    "清出一些地方再运行一次，或在设置里换一个磁盘上的文件夹。",
                    Some(Place::Settings),
                )
            }
            ErrorCode::LimitExceeded if o.capability == capability::COPY => other(
                format!("{error}。"),
                "这么大的文件要自己复制；是加起来太多的话，再运行一次。",
                None,
            ),
            ErrorCode::Unsupported if o.capability == capability::COPY => other(
                format!("那个文件复制不过去：{error}。"),
                "改个名字，或在设置里换一个磁盘上的文件夹。",
                Some(Place::Settings),
            ),
            ErrorCode::LimitExceeded
                if [capability::TRASH, capability::CHECKSUM].contains(&&*o.capability) =>
            {
                other(format!("{error}。"), "再运行一次，它会接着做剩下的。", None)
            }
            ErrorCode::Unsupported if o.capability == capability::TRASH => other(
                format!("那个文件移不到回收站：{error}。"),
                "不要它的话自己删掉，或在设置里换一个文件夹。",
                Some(Place::Settings),
            ),
            ErrorCode::NotFound if file && self.is_chosen(start, error) => other(
                "设置里选的文件夹不见了：可能改了名、移走了，或者所在的磁盘没有接上。",
                "把它放回去，或在设置里重新选。",
                Some(Place::Settings),
            ),
            ErrorCode::CrossDevice => other(
                "两个文件夹不在同一个磁盘上，不能这样移动。",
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

    /// 失败是因为有请求没等到答复，或用到时才要的权限没有给。调用者已看过那个请求还留着
    /// （`has_unanswered`），或真的有没给的（`AskedInRun::lacked`）。
    pub(crate) fn failed_unanswered(&self, run: i64) -> DbResult<bool> {
        let Some(d) = self.run_detail(run)? else {
            return Ok(false);
        };
        let error = d.entry.error.as_deref().unwrap_or_default();
        let silent = |o: &Operation| {
            o.status == OperationStatus::Denied
                && (o.basis_kind == Some(BasisKind::Optional)
                    || (o.asked.last())
                        .is_some_and(|a| a.answer == Answer::NoAnswer && a.reason != CLOSED))
        };
        let first = |o: &Operation| {
            let e = o.error.as_deref().unwrap_or_default();
            e.lines().next().unwrap_or_default().to_string()
        };
        let quoted = (d.operations.iter().filter(|o| silent(o)))
            .any(|o| !first(o).is_empty() && error.contains(&first(o)));
        // 应用换了说法，或没料到会被挡住、接着出了别的错：最后没做成的就是它
        let last = d.operations.iter().rfind(|o| {
            !matches!(
                o.status,
                OperationStatus::Succeeded | OperationStatus::InProgress
            )
        });
        Ok(quoted || d.failure.is_some_and(|f| !f.code) && last.is_some_and(silent))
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

/// 问过，对方同意了，或没等到答复就收紧了：不允许是因为别的原因。
pub(crate) fn allowed(a: &Asked) -> bool {
    a.answer == Answer::Allow || (a.answer == Answer::NoAnswer && a.reason == CLOSED)
}

/// 用到时才要的权限没有给：不是出错，也不用改代码。
fn lacking(what: &str, o: &Operation, basis: &str) -> Failure {
    let settings = Some(Place::Settings);
    let permissions = Some(Place::Permissions(o.app_id.clone()));
    let refused = |a: &Asked| a.answer == Answer::Deny && a.reason == REFUSED_IT;
    let again = "想让它做，就再点一次，那时会问你。";
    match o.asked.last() {
        _ if basis.starts_with(FILLED) => other(
            "填好了，也给了它这个权限。这一次没有做。",
            "再点一次，就照新的设置做。",
            None,
        ),
        None if basis.starts_with(MUST_FILL) => other(
            format!("没有做：{basis}。"),
            "到它的设置里填好，再点一次。",
            settings,
        ),
        Some(a) if refused(a) => other(
            "没有做：你没有给它这个权限。",
            "以后不会再问你。改主意了，就到它的权限里改回来。",
            permissions,
        ),
        Some(a) if a.answer == Answer::Deny => other(
            format!("你拒绝了它“{what}”的请求，这个权限也没有给。"),
            again,
            None,
        ),
        Some(a) if !allowed(a) => other(
            format!("没有做：要先给它“{what}”的权限，等你答复，没有等到。"),
            again,
            None,
        ),
        _ if basis.starts_with(REFUSED) => other(
            "没有做：你没有给它这个权限。",
            "改主意了，就到它的权限里改回来，再点一次。",
            permissions,
        ),
        _ => other(
            format!("没有做：{basis}。"),
            "在它的界面里点到这个功能时，会问你给不给；它自己运行时用不了。",
            permissions,
        ),
    }
}

fn denied(what: &str, o: &Operation, error: &str) -> Failure {
    let basis = o.basis.as_deref().unwrap_or_default();
    if error == HALTED {
        return halted();
    }
    if error.contains(WITHDRAWN) {
        return other(
            format!("它正要“{what}”时，你收紧了它的权限或规则，没有做完。"),
            "想让它做，就再运行一次；设成了“不允许”的，要先改回来。",
            Some(Place::Permissions(o.app_id.clone())),
        );
    }
    if o.basis_kind == Some(BasisKind::Optional) {
        return lacking(what, o, basis);
    }
    if o.basis_kind == Some(BasisKind::Switch) && o.asked.last().is_none_or(allowed) {
        let app = asker_in(basis).unwrap_or(&o.app_id);
        return other(
            format!("{basis}。"),
            "想让它做，就到权限那里改回来；不想让它做，就停用它，或用“修改它”说清楚不要做什么。",
            Some(Place::Permissions(app.into())),
        );
    }
    if let Some(a) = o.asked.last().filter(|a| !allowed(a)) {
        let again =
            "想让它做，就再运行一次并批准；不想让它做，就停用它，或用“修改它”说清楚不要做什么。";
        let who = match (a.capability == ASK_USER, a.answer) {
            (true, Answer::Deny) => format!("你拒绝了它“{what}”的请求。"),
            (true, _) => format!("它要“{what}”，等你批准，但没有等到答复。"),
            (false, _) => format!("审批时，模型没有同意它“{what}”。"),
        };
        let go = match (&o.basis_kind, a.capability == ASK_USER) {
            (Some(BasisKind::Switch), _) => Some(Place::Permissions(o.app_id.clone())),
            (_, false) => Some(Place::Rules),
            _ => None,
        };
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
        _ if error.contains("应用已停用") || error.contains(ASKER) => disabled(error),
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
        _ if error.contains(BRINGS_IN) => {
            code("它要把别处的文件移进它能读的文件夹。不许这样做：不然它就能读到你没有选的文件。")
        }
        _ if error.contains(COPIES_IN) => {
            code("它要把别处的文件复制进它能读的文件夹。不许这样做：不然它就能读到你没有选的文件。")
        }
        BasisKind::Permission => code(format!(
            "它要“{what}”，超出了你同意过的权限。可能是代码写错了，也可能是真的需要更多权限。"
        )),
        _ => code(format!("它要“{what}”，但那里应用不能碰。")),
    }
}
