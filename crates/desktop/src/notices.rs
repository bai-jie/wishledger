//! 决定弹出哪些系统通知。通知里的字来自应用或模型：不能刷屏，也不能当标记解释。

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use crate::server::{Notice, Waiting};

/// 同一件事的通知用同一个，后来的换掉先前的。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    /// 一个待批准的请求，见 [`mark`]
    Waiting(String),
    /// 同时太多，剩下的合成一条
    MoreWaiting,
    /// 应用或系统发的，每条一个
    App(u64),
    /// 桌面版自己要说的
    Own(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Do {
    Show {
        key: Key,
        /// 都是原文，还没有转义
        title: String,
        body: String,
        /// 点了打开哪一页
        page: String,
        /// 一直留着，直到用户处理或收回
        stay: bool,
    },
    /// 换掉还显示着的那条的字，不再弹一次；用户已经关掉的不管
    Update {
        key: Key,
        title: String,
        body: String,
        page: String,
    },
    Close(Key),
}

/// 系统自己发的通知写的应用，和核心的 `news.rs` 一样；应用不能叫这个名字。
const SYSTEM: &str = "wishledger";

const WINDOW: Duration = Duration::from_secs(600);
/// 一个应用在 `WINDOW` 里最多弹几条。
const PER_APP: usize = 5;
/// 所有应用一共。系统自己的不算在里面，免得被应用挤掉。
const TOTAL: usize = 20;
/// 待批准的最多各弹几条。
const EACH: usize = 3;
/// 别的一台设备上的，在 `WINDOW` 里最多弹几个：它可能被攻破了。再多的只改总数，不出声。
const PER_DEVICE: usize = 20;

/// 认一个待批准的请求：这一台的是编号，别的设备上的前面有设备公钥。也是那一页网址的后半。
fn mark(w: &Waiting) -> String {
    match &w.there {
        Some(t) => format!("{}.{}", t.device, w.id),
        None => w.id.to_string(),
    }
}

#[derive(Default)]
pub struct Notices {
    shown: HashMap<String, VecDeque<(Instant, String)>>,
    /// 已经说过“太多了”的应用
    muted: HashMap<String, Instant>,
    waiting: Vec<String>,
    /// 每台别的设备上的，什么时候弹过
    far: HashMap<String, VecDeque<Instant>>,
    /// 合成的那条弹过，还没收回
    more: bool,
    next: u64,
}

impl Notices {
    /// 应用或系统发来一条。
    pub fn notice(&mut self, n: Notice, now: Instant) -> Option<Do> {
        let old = |t: &Instant| now.duration_since(*t) >= WINDOW;
        self.muted.retain(|_, t| !old(t));
        self.shown.retain(|_, all| {
            all.retain(|(t, _)| !old(t));
            !all.is_empty()
        });
        let system = n.app == SYSTEM;
        let apps = self.shown.iter().filter(|(app, _)| *app != SYSTEM);
        let total: usize = apps.map(|(_, all)| all.len()).sum();
        let mine = self.shown.entry(n.app.clone()).or_default();
        let text = format!("{}\n{}", n.title, n.body);
        if mine.iter().any(|(_, t)| *t == text) || self.muted.contains_key(&n.app) {
            return None;
        }
        self.next += 1;
        let key = Key::App(self.next);
        if mine.len() >= PER_APP || (!system && total >= TOTAL) {
            self.muted.insert(n.app.clone(), now);
            return Some(Do::Show {
                key,
                title: "通知太多，先不弹了".into(),
                body: format!("来自 {}。十分钟后恢复；时间线里都能看到。", n.app),
                page: match system {
                    true => "timeline".into(),
                    false => format!("timeline?app={}", n.app),
                },
                stay: false,
            });
        }
        mine.push_back((now, text));
        Some(Do::Show {
            key,
            title: n.title,
            body: n.body,
            page: n.page,
            stay: false,
        })
    }

    /// 待批准的变了。`looking`：用户正看着待批准那一页，新来的不用弹。
    pub fn waiting(&mut self, now: &[Waiting], looking: bool) -> Vec<Do> {
        let ids: Vec<_> = now.iter().map(mark).collect();
        if ids == self.waiting {
            return vec![];
        }
        let gone = self.waiting.iter().filter(|id| !ids.contains(id));
        let mut todo: Vec<_> = gone.map(|id| Do::Close(Key::Waiting(id.clone()))).collect();
        let old = std::mem::take(&mut self.waiting);
        let new: Vec<_> = (now.iter())
            .filter(|w| !old.contains(&mark(w)) && !looking && self.may_pop(w))
            .collect();
        let before = ids.len() - new.len();
        self.waiting = ids;
        let title = format!("一共有 {} 个请求等你批准", now.len());
        let body = "没有按时答复就算拒绝。".to_string();
        let page = "approvals".to_string();
        if now.is_empty() {
            todo.push(Do::Close(Key::MoreWaiting));
            self.more = false;
        } else if self.more && (looking || new.len() <= EACH.saturating_sub(before)) {
            todo.push(Do::Update {
                key: Key::MoreWaiting,
                title: title.clone(),
                body: body.clone(),
                page: page.clone(),
            });
        }
        if looking {
            return todo;
        }
        let each = EACH.saturating_sub(before).min(new.len());
        for w in &new[..each] {
            let late = "没有按时答复就算拒绝。";
            // 锁屏上也可能看见：不写要做什么。别的设备上的，写到要做哪类事为止
            let (title, body, page) = match &w.there {
                None => (
                    "有一个请求等你批准".into(),
                    format!("{}。{late}", w.from),
                    format!("approvals/{}", mark(w)),
                ),
                Some(t) => (
                    format!("“{}”上有一个请求等你批准", t.name),
                    match &t.does {
                        Some(does) => format!("{}：{does}。{late}", w.from),
                        None => format!("{}。{late}", w.from),
                    },
                    format!("there/{}", mark(w)),
                ),
            };
            todo.push(Do::Show {
                key: Key::Waiting(mark(w)),
                title,
                body,
                page,
                stay: true,
            });
        }
        if new.len() > each {
            self.more = true;
            todo.push(Do::Show {
                key: Key::MoreWaiting,
                title,
                body,
                page,
                stay: true,
            });
        }
        todo
    }

    /// 新来的一个要不要弹。这一台的都弹；在这一台上点出来的正看着，不弹。
    fn may_pop(&mut self, w: &Waiting) -> bool {
        let Some(t) = &w.there else { return true };
        if t.yours {
            return false;
        }
        let now = Instant::now();
        let popped = self.far.entry(t.device.clone()).or_default();
        popped.retain(|at| now.duration_since(*at) < WINDOW);
        let room = popped.len() < PER_DEVICE;
        if room {
            popped.push_back(now);
        }
        room
    }

    /// 常驻进程停了：等着的都作废了。
    pub fn ended(&mut self) -> Vec<Do> {
        self.waiting(&[], false)
    }
}

/// 正文按标记解释（KDE、GNOME 都是）时要转义，不然应用能写出链接和图片。
pub fn markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(app: &str, title: &str) -> Notice {
        Notice {
            app: app.into(),
            title: title.into(),
            body: "正文".into(),
            page: format!("app/{app}"),
        }
    }
    fn title(d: Option<Do>) -> Option<String> {
        match d? {
            Do::Show { title, .. } => Some(title),
            _ => None,
        }
    }
    fn w(ids: &[i64]) -> Vec<Waiting> {
        let one = |id: &i64| Waiting {
            id: *id,
            from: format!("应用“{id}”"),
            there: None,
        };
        ids.iter().map(one).collect()
    }
    fn at(id: i64) -> Key {
        Key::Waiting(id.to_string())
    }
    fn far(id: i64, yours: bool) -> Waiting {
        let there = crate::server::There {
            device: "k".into(),
            name: "书房电脑".into(),
            does: Some("移动文件".into()),
            yours,
        };
        Waiting {
            id,
            from: "应用“整理”（tidy）".into(),
            there: Some(there),
        }
    }
    fn keys(all: &[Do]) -> Vec<(bool, Key)> {
        let one = |d: &Do| match d {
            Do::Show { key, .. } => (true, key.clone()),
            Do::Update { key, .. } | Do::Close(key) => (false, key.clone()),
        };
        all.iter().map(one).collect()
    }

    #[test]
    fn the_same_thing_and_floods_are_not_shown() {
        let mut s = Notices::default();
        let t = Instant::now();
        assert_eq!(title(s.notice(n("a", "一"), t)).as_deref(), Some("一"));
        assert_eq!(s.notice(n("a", "一"), t), None);
        for i in 0..4 {
            assert!(title(s.notice(n("a", &i.to_string()), t)).is_some());
        }
        let full = title(s.notice(n("a", "再来"), t));
        assert_eq!(full.as_deref(), Some("通知太多，先不弹了"));
        assert_eq!(s.notice(n("a", "又来"), t), None);
        // 不影响别的应用，过后恢复
        assert!(s.notice(n("b", "一"), t).is_some());
        let later = t + Duration::from_secs(601);
        assert_eq!(title(s.notice(n("a", "一"), later)).as_deref(), Some("一"));
    }

    #[test]
    fn many_apps_together_are_limited_too() {
        let mut s = Notices::default();
        let t = Instant::now();
        let shown = (0..100)
            .filter(|i| {
                let app = format!("a{}", i % 25);
                title(s.notice(n(&app, &i.to_string()), t)).is_some_and(|t| !t.contains("太多"))
            })
            .count();
        assert_eq!(shown, TOTAL);
    }

    #[test]
    fn apps_cannot_crowd_out_the_system() {
        let mut s = Notices::default();
        let t = Instant::now();
        for i in 0..100 {
            s.notice(n(&format!("a{i}"), "x"), t);
        }
        for i in 0..PER_APP {
            let title = title(s.notice(n(SYSTEM, &format!("已暂停 {i}")), t));
            assert_eq!(title, Some(format!("已暂停 {i}")));
        }
        let Some(Do::Show { page, .. }) = s.notice(n(SYSTEM, "再一条"), t) else {
            panic!()
        };
        assert_eq!(page, "timeline");
        assert!(s.notice(n("b", "x"), t).is_some());
    }

    #[test]
    fn the_total_stays_right_without_showing_again() {
        let mut s = Notices::default();
        s.waiting(&w(&[1, 2, 3, 4, 5]), false);
        let all = s.waiting(&w(&[2, 3, 4, 5]), false);
        assert_eq!(all[0], Do::Close(at(1)));
        assert!(matches!(&all[1], Do::Update { title, .. } if title.contains("4 个")));
        assert_eq!(all.len(), 2);
        // 正看着那一页时也要改
        let all = s.waiting(&w(&[3, 4, 5, 6]), true);
        assert!(matches!(&all[1], Do::Update { title, .. } if title.contains("4 个")));
        // 又来了，没有位置单独弹：重新弹合成的那条
        let all = s.waiting(&w(&[3, 4, 5, 6, 7]), false);
        assert!(matches!(&all[..], [Do::Show { title, .. }] if title.contains("5 个")));
        s.waiting(&[], false);
        // 没有合成过就不用改
        s.waiting(&w(&[1, 2]), false);
        assert_eq!(s.waiting(&w(&[2]), false), [Do::Close(at(1))]);
    }

    #[test]
    fn each_request_is_told_once_and_taken_back() {
        let mut s = Notices::default();
        let first = s.waiting(&w(&[1]), false);
        let Do::Show { page, body, .. } = &first[0] else {
            panic!()
        };
        assert_eq!(page, "approvals/1");
        assert!(body.starts_with("应用“1”"));
        assert!(s.waiting(&w(&[1]), false).is_empty());
        assert_eq!(
            keys(&s.waiting(&w(&[2]), false)),
            [(false, at(1)), (true, at(2))]
        );
        // 一下来很多，合成一条
        let many = s.waiting(&w(&[2, 3, 4, 5, 6]), false);
        assert_eq!(
            keys(&many),
            [(true, at(3)), (true, at(4)), (true, Key::MoreWaiting)]
        );
        let end = keys(&s.ended());
        assert!(end.iter().all(|(show, _)| !show) && end.contains(&(false, Key::MoreWaiting)));
        // 正看着那一页
        assert!(s.waiting(&w(&[7]), true).is_empty());
        assert_eq!(keys(&s.waiting(&[], true))[0], (false, at(7)));
    }

    /// 编号相同也是两件事；写明是哪台，点开到那台的那一张。在一处答了，这里的收回。
    #[test]
    fn requests_on_other_devices_are_told_apart() {
        let mut s = Notices::default();
        s.waiting(&w(&[1]), false);
        let both = [w(&[1]).remove(0), far(1, false)];
        let all = s.waiting(&both, false);
        let [
            Do::Show {
                title, body, page, ..
            },
        ] = &all[..]
        else {
            panic!("{all:?}")
        };
        assert_eq!(title, "“书房电脑”上有一个请求等你批准");
        assert!(body.starts_with("应用“整理”（tidy）：移动文件。"), "{body}");
        assert_eq!(page, "there/k.1");
        let key = Key::Waiting("k.1".into());
        assert_eq!(s.waiting(&w(&[1]), false), [Do::Close(key)]);
        // 在这一台上点出来的，不弹
        assert!(
            s.waiting(&[w(&[1]).remove(0), far(2, true)], false)
                .is_empty()
        );
    }

    #[test]
    fn another_device_cannot_flood() {
        let mut s = Notices::default();
        let shows = |all: Vec<Do>| all.iter().any(|d| matches!(d, Do::Show { .. }));
        let popped = (1..100).filter(|i| shows(s.waiting(&[far(*i, false)], false)));
        assert_eq!(popped.count(), PER_DEVICE);
        assert!(shows(s.waiting(&w(&[7]), false)), "这一台的照样弹");
    }

    #[test]
    fn nothing_is_read_as_markup() {
        let evil = r#"<a href="x">点</a> &lt; <img src='y'>"#;
        let safe = markup(evil);
        assert!(!safe.contains(['<', '>', '"', '\'']));
        assert!(safe.contains("&amp;lt;"));
    }
}
