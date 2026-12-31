//! 事件 `mail.received`：应用看着的邮箱文件夹里来了新邮件。
//!
//! 隔几分钟去看一次，不用 IDLE：有的邮箱不支持，有的几分钟就断。看到了哪里按邮箱给的编号（UID）记，
//! 和事件在同一个事务里写进账本，所以不漏不重。刚启用、邮箱重新编过号时没有编号可比，按收到的时间找。
//! 同一个邮箱的几个应用一起看，只登录一次。看不成就隔得越来越久；不让登录的见 accounts.rs。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::json;

use super::{
    BATCH, MOST_SEEN, Mail, MailError, MailResult, Mailboxes, Place, Search,
    conn::Wait,
    imap::{Found, Imap},
};
use crate::{
    capability::{MAIL_LIST, MAIL_RECEIVED, MailReceivedEvent, to_value},
    core::{Core, LoadedApp, find_app},
    ledger::{DbResult, NewRecord, RecordType, append},
    sandbox::Stop,
    types::{Event, Resource},
};

/// 还有没交完的，隔这么久再交下一批，不会碰到运行频率的上限；第一次没看成，也隔这么久再试。
const SOON_MS: i64 = 60_000;
/// 一直看不成时，最多隔多久试一次。
const SLOW_MS: i64 = 900_000;
/// 手机休眠时最多隔这么久叫醒一次。
const WAKE_MS: i64 = 900_000;
/// 预演和手动运行时，把最近的几封当作刚到的。
const SAMPLE: usize = 5;

/// 各个邮箱看得怎样，只在内存里。
#[derive(Default)]
pub(crate) struct Watching {
    /// 地址 → 上次看的情况；没有就是该看了
    accounts: HashMap<String, Turn>,
    /// 正看着时又说要马上再看的
    again: HashSet<String>,
    /// （应用，它看的文件夹）→ 只和这一处有关的问题
    places: HashMap<(String, String), Option<String>>,
    /// 正在看
    looking: bool,
}

struct Turn {
    at: i64,
    /// 隔多久再看
    wait: i64,
    /// 连着几次没看成
    failed: u32,
    problem: Option<String>,
}

impl Turn {
    /// 时钟倒退也当作该看了。
    fn due(&self, now: i64) -> bool {
        now.abs_diff(self.at) >= self.wait as u64
    }
}

/// 一个应用看着的一处。
struct Watch {
    app: Arc<LoadedApp>,
    /// 设置里的写法
    mailbox: String,
    place: Place,
}

/// 看到了哪里：编号比 `uid` 大的是新的。`validity` 是 0：还没有看过，`since` 以后收到的是新的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    validity: u32,
    uid: u32,
    since: i64,
}

/// 看了一处。
#[derive(Default)]
struct Looked {
    /// 后面还有
    more: bool,
    /// 规则不让它看
    refused: Option<String>,
}

/// 应用不再看任何邮箱；卸载时用。
pub(crate) fn forget_watches(tx: &Transaction, app: &str) -> DbResult<()> {
    keep_watch(tx, app, None)
}

fn keep_watch(tx: &Transaction, app: &str, mailbox: Option<&str>) -> DbResult<()> {
    let sql = "DELETE FROM mail_watches WHERE app = ?1 AND mailbox IS NOT ?2";
    tx.execute(sql, params![app, mailbox]).map(|_| ())
}

/// 删了一个邮箱：以后又加回来，从那时开始看。
pub(super) fn forget_account(tx: &Transaction, address: &str) -> DbResult<()> {
    let sql = "DELETE FROM mail_watches WHERE substr(mailbox, 1, length(?1) + 1) = ?1 || '/'";
    tx.execute(sql, [address]).map(|_| ())
}

fn address_in(mailbox: &str) -> &str {
    mailbox.split_once('/').map_or(mailbox, |(a, _)| a)
}

impl Mailboxes {
    /// 应用看着的邮箱看不了的原因。
    pub(crate) fn problem(&self, app: &str) -> Option<String> {
        let w = self.watching.lock().unwrap();
        let mut mine = w.places.iter().filter(|((a, _), _)| a == app);
        mine.find_map(|((_, m), own)| {
            let shared = w
                .accounts
                .get(address_in(m))
                .and_then(|t| t.problem.as_ref());
            own.as_ref().or(shared).cloned()
        })
    }

    /// 现在有哪些问题：在哪里、为什么。
    pub(crate) fn problems(&self) -> BTreeSet<(String, String)> {
        let w = self.watching.lock().unwrap();
        let shared = w.accounts.iter().map(|(a, t)| (a.clone(), &t.problem));
        let own = w.places.iter().map(|((a, m), p)| (format!("{a} {m}"), p));
        (shared.chain(own))
            .filter_map(|(at, p)| Some((at, p.clone()?)))
            .collect()
    }

    /// 改了授权码、刚开始看：不等到下一次。
    pub(super) fn look_soon(&self, address: &str) {
        let mut w = self.watching.lock().unwrap();
        w.accounts.remove(address);
        w.again.insert(address.into());
    }

    /// 有没有该看还没看完的；最早什么时候该叫醒手机再看。
    pub(crate) fn turns(&self, now: i64) -> (bool, Option<i64>) {
        let w = self.watching.lock().unwrap();
        let busy = w.looking || !w.again.is_empty() || w.accounts.values().any(|t| t.due(now));
        let next = w.accounts.values().map(|t| t.at + t.wait.max(WAKE_MS));
        (busy, next.min())
    }

    /// 没有应用看着的邮箱，忘掉。
    fn keep_only(&self, watched: &BTreeMap<String, Vec<Watch>>) {
        let mut w = self.watching.lock().unwrap();
        w.accounts.retain(|a, _| watched.contains_key(a));
        w.again.retain(|a| watched.contains_key(a));
    }

    fn due(&self, address: &str, now: i64) -> bool {
        let w = self.watching.lock().unwrap();
        w.accounts.get(address).is_none_or(|t| t.due(now))
    }

    /// 看完了一个邮箱；`more` 是还有没交完的。
    fn looked(&self, address: &str, now: i64, every: i64, r: Result<bool, MailError>) {
        let mut w = self.watching.lock().unwrap();
        // 看的时候改过授权码：刚才的不算
        if w.again.remove(address) {
            return;
        }
        let before = w.accounts.get(address).map_or(0, |t| t.failed);
        let turn = match r {
            Ok(more) => Turn {
                at: now,
                wait: if more { SOON_MS.min(every) } else { every },
                failed: 0,
                problem: None,
            },
            Err(e) => {
                let failed = before + 1;
                // 断一下网是常有的，再试还不行才说
                let say = failed > 1 || matches!(e, MailError::Login(_));
                let wait = match (&e, failed) {
                    (MailError::Offline(_), 1) => SOON_MS.min(every),
                    // 连不上就没有打扰到邮箱，网好了要尽快看到
                    (MailError::Offline(_), _) => every,
                    _ => (every * i64::from(failed.min(100))).min(SLOW_MS.max(every)),
                };
                let problem = say.then(|| e.to_string());
                Turn {
                    at: now,
                    wait,
                    failed,
                    problem,
                }
            }
        };
        w.accounts.insert(address.into(), turn);
    }

    fn set_problem(&self, w: &Watch, problem: Option<String>) {
        let key = (w.app.id().to_string(), w.mailbox.clone());
        self.watching.lock().unwrap().places.insert(key, problem);
    }
}

impl Core {
    /// 启用着的应用看着的，按邮箱分好。
    fn mail_watches(&self) -> DbResult<BTreeMap<String, Vec<Watch>>> {
        let mut all: BTreeMap<String, Vec<Watch>> = BTreeMap::new();
        for app in self.enabled_apps()? {
            if let Some(mailbox) = self.watched(&app).mailbox
                && let Some(place) = Place::read(&mailbox)
            {
                let w = Watch {
                    app,
                    mailbox,
                    place,
                };
                all.entry(w.place.address.clone()).or_default().push(w);
            }
        }
        Ok(all)
    }

    /// 到时间的各看一次。常驻进程隔几秒在单独的线程里调用一次。
    pub(crate) fn watch_mails(&self) -> DbResult<()> {
        self.mailboxes.close_idle();
        let all = self.mail_watches()?;
        self.mailboxes.keep_only(&all);
        for (address, watches) in &all {
            if self.mailboxes.due(address, self.now()) {
                self.mailboxes.watching.lock().unwrap().looking = true;
                let r = self.look_account(address, watches);
                self.mailboxes.watching.lock().unwrap().looking = false;
                r?;
            }
        }
        Ok(())
    }

    /// 只留下看着 `keep` 的进度，别的以后从头开始。
    pub(crate) fn reset_mail_watch(
        &self,
        tx: &Transaction,
        app: &str,
        keep: Option<&str>,
    ) -> DbResult<()> {
        let mut w = self.mailboxes.watching.lock().unwrap();
        w.places.retain(|(a, _), _| a != app);
        keep_watch(tx, app, keep)
    }

    /// 刚启用：从现在起收到的才算新的。
    pub(crate) fn start_mail_watch(&self, app: &LoadedApp, mailbox: &str) -> DbResult<()> {
        self.store.tx(|tx| {
            let on = find_app(tx, app.id())?;
            if !on.is_some_and(|a| {
                a.enabled && a.paused.is_none() && a.active.as_ref() == Some(&app.config)
            }) {
                return Ok(());
            }
            // 邮箱记的时间只到秒：同一秒里来的也算新的
            let since = self.now() / 1000 * 1000;
            tx.execute(
                "INSERT OR IGNORE INTO mail_watches(app, mailbox, validity, uid, since)
                 VALUES(?1, ?2, 0, 0, ?3)",
                params![app.id(), mailbox, since],
            )?;
            // 早就在看的不用急
            if tx.changes() > 0 {
                self.mailboxes.look_soon(address_in(mailbox));
            }
            Ok(())
        })
    }

    fn mail_seen(&self, w: &Watch) -> DbResult<Option<Seen>> {
        self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT validity, uid, since FROM mail_watches WHERE app = ?1 AND mailbox = ?2",
            )?
            .query_row([w.app.id(), &w.mailbox], |r| {
                Ok(Seen {
                    validity: r.get(0)?,
                    uid: r.get(1)?,
                    since: r.get(2)?,
                })
            })
            .optional()
        })
    }

    fn look_account(&self, address: &str, all: &[Watch]) -> DbResult<()> {
        self.mailboxes
            .watching
            .lock()
            .unwrap()
            .again
            .remove(address);
        let mut more = false;
        let mut failed = None;
        for w in all {
            if self.is_closing() {
                return Ok(());
            }
            match self.look_mailbox(w)? {
                Ok(l) => {
                    more |= l.more;
                    self.mailboxes.set_problem(w, l.refused);
                }
                // 整个邮箱都用不了，不用再看别的文件夹
                Err(e @ (MailError::Offline(_) | MailError::Login(_) | MailError::Busy(_))) => {
                    self.mailboxes.set_problem(w, None);
                    failed = Some(e);
                    break;
                }
                Err(MailError::Stopped(_)) => {}
                Err(e) => self.mailboxes.set_problem(w, Some(e.to_string())),
            }
        }
        // 没轮到的也要登记，不然它们的页面上看不到原因
        for w in all.iter().filter(|_| failed.is_some()) {
            let key = (w.app.id().to_string(), w.mailbox.clone());
            let mut now = self.mailboxes.watching.lock().unwrap();
            now.places.entry(key).or_default();
        }
        let every = self.options.mail.every.as_millis() as i64;
        let r = failed.map_or(Ok(more), Err);
        self.mailboxes.looked(address, self.now(), every, r);
        Ok(())
    }

    /// 看一个应用看着的那个文件夹，有新的就交给它。
    fn look_mailbox(&self, w: &Watch) -> DbResult<MailResult<Looked>> {
        let app = w.app.id();
        let seen = match self.mail_seen(w)? {
            Some(s) => s,
            // 启用的那一下没有记成，或邮箱删了又加回来
            None => {
                self.start_mail_watch(&w.app, &w.mailbox)?;
                match self.mail_seen(w)? {
                    Some(s) => s,
                    None => return Ok(Ok(Looked::default())),
                }
            }
        };
        let refused = self.mail_refused(&w.app, &w.mailbox)?;
        let stops = self.stops(app);
        let stop = || {
            let off = || (self.stops(app) != stops).then(|| "应用停用了".to_string());
            self.closing_reason().or_else(off)
        };
        let fresh = match self.fresh_mails(&w.place, seen, &stop) {
            Ok(f) => f,
            Err(e) => return Ok(Err(e)),
        };
        let looked = Looked {
            more: fresh.left > 0,
            refused,
        };
        let mark = |tx: &Transaction| {
            let n = tx.execute(
                "UPDATE mail_watches SET validity = ?3, uid = ?4, since = ?5
                 WHERE app = ?1 AND mailbox = ?2 AND validity = ?6 AND uid = ?7 AND since = ?8",
                params![
                    app,
                    w.mailbox,
                    fresh.now.validity,
                    fresh.now.uid,
                    fresh.now.since,
                    seen.validity,
                    seen.uid,
                    seen.since
                ],
            )?;
            // 途中停用、卸载、换了邮箱：这一批作废
            match n {
                0 => Err(rusqlite::Error::QueryReturnedNoRows),
                _ => Ok(()),
            }
        };
        let done = match (fresh.mails.len(), &looked.refused) {
            (0, _) if fresh.now == seen => Ok(()),
            (0, _) => self.store.tx(mark),
            (n, Some(_)) => {
                let now = self.now();
                let mut body = to_value(&event(app, &w.mailbox, vec![], 0, 0));
                body["depth"] = json!(0);
                body["deliver_to"] = json!([]);
                let skip = json!({
                    "app_id": app,
                    "reason": format!("有 {n} 封新邮件，但规则不让它看这个邮箱，没有交给它"),
                });
                self.store.tx(|tx| {
                    mark(tx)?;
                    let id = append(tx, now, NewRecord::new(RecordType::Event, body))?;
                    append(tx, now, NewRecord::new(RecordType::Skip, skip).parent(id))?;
                    Ok(())
                })
            }
            _ => {
                let raw: Vec<_> = fresh.mails.iter().map(|f| f.raw.clone()).collect();
                let heads = match self.mail_reader(&stop).heads(&raw) {
                    Ok(h) => h,
                    Err(e) => return Ok(Err(e)),
                };
                let gives_all = self.gives_sensitive(app)?;
                let all = fresh.mails.iter().zip(heads);
                let (mails, kept): (Vec<_>, Vec<_>) = all
                    .map(|(f, h)| Mail::new(fresh.now.validity, f, h))
                    .partition(|m| gives_all || !m.head.sensitive);
                match mails.is_empty() {
                    // 全是验证码这类：没有可交给它的
                    true => self.store.tx(mark),
                    false => {
                        let e = event(app, &w.mailbox, mails, fresh.left, kept.len());
                        self.publish_with(e, None, 0, |tx, _| mark(tx)).map(|_| ())
                    }
                }
            }
        };
        match done {
            Ok(()) => Ok(Ok(looked)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(Ok(Looked::default())),
            Err(e) => Err(e),
        }
    }

    /// 知道来了哪些邮件，等于列出了这个文件夹：权限和规则都按 `mail.list` 算。
    fn mail_refused(&self, app: &LoadedApp, mailbox: &str) -> DbResult<Option<String>> {
        let args = json!({"mailbox": mailbox});
        let what = Resource::Mailbox(mailbox.into());
        self.may_not_watch(app, MAIL_LIST, args, what, ("这个邮箱", "新邮件"))
    }

    /// 比看到的更新的，先到的在前，最多一批。
    fn fresh_mails(&self, place: &Place, seen: Seen, stop: Stop) -> MailResult<Fresh> {
        let wait = self.mail_wait(stop);
        self.in_folder(place, wait, |imap, now| {
            let same = seen.validity == now.validity;
            let nothing = |now| Fresh {
                mails: vec![],
                now,
                left: 0,
            };
            if same && now.next == seen.uid.checked_add(1) {
                return Ok(nothing(seen));
            }
            let first = match same {
                true => imap.after(seen.uid, now.count, wait)?,
                false => since(imap, now.count, seen.since, wait)?,
            };
            if first > now.count {
                if same {
                    return Ok(nothing(seen));
                }
                // 现在有的都算看过
                let last = match now.count {
                    0 => now.next.unwrap_or(1) - 1,
                    n => imap.uids(&[n], wait)?.first().map_or(0, |(_, uid)| *uid),
                };
                return Ok(nothing(Seen {
                    validity: now.validity,
                    uid: last,
                    since: seen.since,
                }));
            }
            let to = now.count.min(first + BATCH - 1);
            let mut mails = imap.heads(first, to, wait)?;
            mails.retain(|f| !same || f.uid > seen.uid);
            let Some(last) = mails.iter().map(|f| f.uid).max() else {
                return Err(MailError::Failed("邮箱说有新邮件，却没有给出来".into()));
            };
            // 编号重新排过时靠它接着找；邮箱的时间可能比这里快
            let newest = mails.iter().map(|f| f.received_ms + 1).max().unwrap_or(0);
            Ok(Fresh {
                mails,
                now: Seen {
                    validity: now.validity,
                    uid: last,
                    since: seen.since.max(newest.min(self.now())),
                },
                left: now.count - to,
            })
        })
    }

    /// 只由新邮件引起的应用，预演和手动运行时：把最近的几封当作刚到的。
    pub(crate) fn mails_there(&self, app: &LoadedApp) -> Option<MailResult<MailReceivedEvent>> {
        let t = &app.manifest.triggers;
        if t.iter().any(|t| t.event != MAIL_RECEIVED) {
            return None;
        }
        let mailbox = self.watched(app).mailbox?;
        let place = Place::read(&mailbox)?;
        let find = || -> MailResult<MailReceivedEvent> {
            let failed = |e: rusqlite::Error| MailError::Failed(format!("账本出错：{e}"));
            if self.mail_refused(app, &mailbox).map_err(failed)?.is_some() {
                return Ok(received(&mailbox, vec![], 0, 0));
            }
            let gives_all = self.gives_sensitive(app.id()).map_err(failed)?;
            let hidden = std::cell::Cell::new(0);
            let wanted = |m: &Mail| {
                let ok = gives_all || !m.head.sensitive;
                hidden.set(hidden.get() + usize::from(!ok));
                ok
            };
            let search = Search {
                after: None,
                before: None,
                since_ms: None,
                wanted: &wanted,
                most: SAMPLE,
            };
            let mut mails = self
                .find_mails(&place, &search, &|| self.closing_reason())?
                .mails;
            // 和真的来了新邮件时一样，先到的在前
            mails.reverse();
            Ok(received(&mailbox, mails, 0, hidden.get()))
        };
        Some(find())
    }
}

struct Fresh {
    mails: Vec<Found>,
    now: Seen,
    /// 这一批以后还有几封
    left: u32,
}

/// 从后往前找，`t` 以后收到的第一封排第几；没有就是 `count + 1`。
fn since(imap: &mut Imap, count: u32, t: i64, wait: Wait) -> MailResult<u32> {
    let mut first = count + 1;
    let mut to = count;
    while to > 0 && count - to < MOST_SEEN {
        let from = to.saturating_sub(BATCH - 1).max(1);
        let found = imap.heads(from, to, wait)?;
        let new = found.iter().filter(|f| f.received_ms >= t).map(|f| f.at);
        let Some(at) = new.min() else { break };
        first = at;
        if at > from {
            break;
        }
        to = from - 1;
    }
    Ok(first)
}

fn received(mailbox: &str, mails: Vec<Mail>, left: u32, hidden: usize) -> MailReceivedEvent {
    MailReceivedEvent {
        mailbox: mailbox.into(),
        mails: mails.into_iter().map(Mail::item).collect(),
        remaining: left,
        hidden: hidden as u32,
    }
}

fn event(app: &str, mailbox: &str, mails: Vec<Mail>, left: u32, hidden: usize) -> Event {
    // 没有交出去的，不写是哪个邮箱：没有运行，用户删不到这条里的内容
    let mailbox = if mails.is_empty() { "" } else { mailbox };
    Event {
        event_type: MAIL_RECEIVED.into(),
        payload: to_value(&received(mailbox, mails, left, hidden)),
        source: "mail/main".into(),
        target: Some(app.into()),
    }
}
