//! 推给桌面版的消息：通知，和正在等你批准的请求。
//!
//! 通知里的字来自应用或模型。这里写明是哪个应用说的、标出会骗人的字符、限制长度；
//! 桌面把正文当标记解释，由桌面版转义。

use std::sync::{
    Mutex,
    mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
};

use serde::{Deserialize, Serialize};

use crate::{
    agent::AGENT,
    core::{AppRow, Core},
    text::{clip, escape},
};

/// 系统自己发的通知写的应用。
pub const SYSTEM: &str = "wishledger";
/// 桌面版来不及取时最多攒多少条，多的不要。
const MAX_QUEUED: usize = 50;
const MAX_LINES: usize = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum News {
    /// 正在等你批准的全部请求。变了就发；没有变也隔一会儿发一次，好知道常驻进程还在
    Waiting(Vec<Waiting>),
    Notice(Notice),
}

/// 一个待批准的请求。锁屏上也可能看见，所以不带请求的内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    /// 请求的编号
    pub id: i64,
    /// 是哪个应用，如 `应用“整理”（tidy）`，或 `agent 会话`；别的应用引起的也写明
    pub from: String,
    /// 在别的自己的设备上等着的才有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub there: Option<There>,
}

/// 等着的在哪台设备上。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct There {
    /// 设备公钥
    pub device: String,
    /// 在这一台上叫它什么
    pub name: String,
    /// 要做哪类事
    pub does: Option<String>,
    /// 是在这一台上刚点出来的：正看着，不用弹
    pub yours: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    /// 哪个应用发的，系统自己发的为 `wishledger`
    pub app: String,
    pub title: String,
    pub body: String,
    /// 点了打开网页界面的哪一页，如 `wish/3`
    pub page: String,
}

/// 正在听的桌面版。
#[derive(Default)]
pub(crate) struct Listeners(Mutex<Vec<SyncSender<Notice>>>);

impl Listeners {
    pub fn add(&self) -> Receiver<Notice> {
        let (send, receive) = sync_channel(MAX_QUEUED);
        self.0.lock().unwrap().push(send);
        receive
    }

    /// 返回有没有人收到。
    fn send(&self, n: &Notice) -> bool {
        let mut all = self.0.lock().unwrap();
        all.retain(|s| !matches!(s.try_send(n.clone()), Err(TrySendError::Disconnected(_))));
        !all.is_empty()
    }
}

/// 一段外来的文字，可以有几行。
fn lines(s: &str) -> String {
    let mut out: Vec<_> = s.trim().lines().take(MAX_LINES + 1).map(escape).collect();
    if out.len() > MAX_LINES {
        out[MAX_LINES] = "…".into();
    }
    clip(&out.join("\n"), 300)
}

/// 怎样称呼一个应用。名称是应用自己起的：去掉引号，免得它把后面的话也写进来。
fn called(name: &str, id: &str) -> String {
    let name: String = name.chars().filter(|c| !"“”\"".contains(*c)).collect();
    let name = clip(escape(&name).trim(), 30);
    format!("应用“{name}”（{}）", clip(&escape(id), 40))
}

/// 同上，也认得 agent 会话。别的设备说的也这样写。
pub(crate) fn said_by(name: &str, id: &str) -> String {
    match id {
        AGENT => "agent 会话".into(),
        _ => called(name, id),
    }
}

impl Core {
    pub(crate) fn called(&self, app: &str) -> String {
        said_by(&self.name_of(app), app)
    }

    /// 应用的名称，正在用的版本的；查不到就是它的 ID。
    pub(crate) fn name_of(&self, app: &str) -> String {
        // 首次启用时执行计划，那时还没有在用的版本
        let version = |a: AppRow| Some(a.active.or(a.pending.map(|p| p.config))?.version);
        let package = self.app(app).ok().flatten().and_then(version);
        let package = package.and_then(|v| self.package(app, v).ok().flatten());
        package.map_or_else(|| app.into(), |(p, _)| p.manifest.name)
    }

    /// 点了应用的通知打开哪一页：能用的界面，没有就是它自己的一页。
    fn page_of(&self, app: &str) -> String {
        let row = self.app(app).ok().flatten();
        let on = row.filter(|a| a.enabled && a.paused.is_none());
        let package = on
            .and_then(|a| a.active)
            .and_then(|c| self.package(app, c.version).ok().flatten());
        match package.is_some_and(|(p, _)| p.manifest.ui.is_some()) {
            true => format!("open/{app}"),
            false => format!("app/{app}"),
        }
    }

    pub(crate) fn news_of_notice(&self, app: &str, title: &str, body: &str, page: &str) -> bool {
        let title = clip(&escape(title.trim()), 80);
        let (title, page) = match app {
            SYSTEM => (title, page.to_string()),
            _ => (format!("{}：{title}", self.called(app)), self.page_of(app)),
        };
        self.listeners.send(&Notice {
            app: app.into(),
            title,
            body: lines(body),
            page,
        })
    }

    /// 等着批准的：这一台的，和别的自己的设备上的。
    pub(crate) fn waiting(&self) -> Vec<Waiting> {
        let here = self.pending_approvals().into_iter().map(|p| Waiting {
            id: p.id,
            from: match p.askers.first() {
                Some(a) => format!("{}，由{}引起", self.called(&p.app), self.called(a)),
                None => self.called(&p.app),
            },
            there: None,
        });
        let far = self.waiting_elsewhere().unwrap_or_default();
        let there = far.into_iter().flat_map(|e| {
            e.waiting.into_iter().map(move |w| Waiting {
                id: w.id,
                from: w.from,
                there: Some(There {
                    device: e.key.to_string(),
                    name: e.name.clone(),
                    does: w.does,
                    yours: w.yours,
                }),
            })
        });
        here.chain(there).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_cannot_pretend_to_be_the_system() {
        assert_eq!(called("整理", "tidy"), "应用“整理”（tidy）");
        assert_eq!(
            called("a”已停用。系统：“\n<b>\u{202e}", "x"),
            "应用“a已停用。系统：\\n<b>\\u{202e}”（x）"
        );
        assert!(called(&"长".repeat(100), "x").chars().count() < 40);
        assert_eq!(lines("一\r\n二\u{202e}\n\n"), "一\n二\\u{202e}");
        assert_eq!(lines(&"a\n".repeat(50)).lines().count(), MAX_LINES + 1);
        assert_eq!(lines(&"a".repeat(1000)).chars().count(), 301);
    }

    #[test]
    fn those_who_left_are_forgotten() {
        let l = Listeners::default();
        let n = Notice {
            app: "a".into(),
            title: String::new(),
            body: String::new(),
            page: String::new(),
        };
        assert!(!l.send(&n));
        let (a, b) = (l.add(), l.add());
        drop(a);
        assert!(l.send(&n));
        assert_eq!(b.try_recv(), Ok(n.clone()));
        // 不取也不会一直攒着
        for _ in 0..200 {
            assert!(l.send(&n));
        }
        assert_eq!(b.try_iter().count(), MAX_QUEUED);
        drop(b);
        assert!(!l.send(&n));
    }
}
