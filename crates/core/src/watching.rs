//! 事件 `fs.added`：应用看着的文件夹里出现了新文件。看着邮箱的在 mail/watch.rs，开始、停下都经过这里。
//!
//! 不用系统的监视接口：每两秒看一次文件夹的修改时间，变了才列出一遍，和记下的“见过的”比。
//! 这样各系统、网络盘的做法一样，常驻进程没开、电脑睡着时出现的也不会漏。
//! 新文件和“见过了”在同一个事务里记账，所以不会重复，崩溃了也不会漏。

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Mutex,
};

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    approver::{DecideRequest, Verdict},
    builtin::{
        Cx,
        fs::{Fingerprint, Listing, resolve_scope},
    },
    capability::{AddedFile, EntryType, FS_ADDED, FsAddedEvent, FsListArgs, to_value},
    clock::ahead,
    core::{Core, LoadedApp, find_app},
    ledger::{DbResult, NewRecord, RecordType, append},
    mail,
    types::{Event, Preview, Resource},
};

/// 多久没有变化才算写完了。
const SETTLE_MS: i64 = 10_000;
/// 等别的也写完，最多多等这么久；两批之间也至少隔这么久，正常使用不会碰到运行频率的上限。
const BATCH_MS: i64 = 60_000;
/// 有还没写完的文件时，多久看一次。
const AGAIN_MS: i64 = 3_000;
/// 文件夹看起来没变，也多久列出一遍：直接写进已有文件的，文件夹的修改时间不变。
const RESCAN_MS: i64 = 60_000;
/// 一批最多几个。
const MAX_FILES: usize = 200;
/// 谁放的文件记多久。
const PLACED_MS: i64 = 86_400_000;

/// 下载中的临时文件的结尾；旁边有这样的文件时，原名的那个也还没写完。
const PARTIAL: &[&str] = &[
    ".crdownload",
    ".part",
    ".partial",
    ".download",
    ".opdownload",
    ".filepart",
    ".aria2",
    ".tmp",
];

/// 每个应用看着的文件夹现在怎样，只在内存里。
#[derive(Default)]
pub(crate) struct Watching(Mutex<HashMap<(String, String), Look>>);

#[derive(Default)]
struct Look {
    /// 看不了的原因
    problem: Option<String>,
    /// 上次列出时文件夹的样子和时间
    dir: Option<(Fingerprint, i64)>,
    /// 还不能交给应用的：样子，和从什么时候起没有变过
    pending: HashMap<String, (Fingerprint, i64)>,
    /// 上一批的时间
    sent: Option<i64>,
}

impl Watching {
    /// 看不了文件夹的原因。
    pub fn problem(&self, app: &str) -> Option<String> {
        let all = self.0.lock().unwrap();
        (all.iter())
            .filter(|((a, _), _)| a == app)
            .find_map(|(_, l)| l.problem.clone())
    }

    fn problems(&self) -> BTreeSet<(String, String, String)> {
        let all = self.0.lock().unwrap();
        (all.iter())
            .filter_map(|((a, f), l)| Some((a.clone(), f.clone(), l.problem.clone()?)))
            .collect()
    }
}

/// 不存文件名：只用来比较。
fn key(name: &str) -> String {
    let hash = Sha256::digest(name.as_bytes());
    hash.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn is_partial(name: &str, names: &HashSet<&str>) -> bool {
    let lower = name.to_lowercase();
    PARTIAL.iter().any(|p| lower.ends_with(p))
        // 编辑器打开着文档时的标记
        || name.starts_with("~$")
        || PARTIAL.iter().any(|p| names.contains(format!("{name}{p}").as_str()))
}

/// 写完了的普通文件。空的不算：浏览器会先占好名字，内容写在别处。
fn complete(l: &Listing) -> Vec<(AddedFile, &Fingerprint)> {
    let names: HashSet<&str> = l.items.iter().map(|(e, _)| e.name.as_str()).collect();
    (l.items.iter())
        .filter(|(e, _)| e.r#type == EntryType::File && e.size > 0 && !is_partial(&e.name, &names))
        .map(|(e, f)| {
            let file = AddedFile {
                name: e.name.clone(),
                path: String::new(),
                size: e.size,
                modified_ms: e.modified_ms,
            };
            (file, f)
        })
        .collect()
}

fn event(app: &LoadedApp, payload: FsAddedEvent) -> Event {
    Event {
        event_type: FS_ADDED.into(),
        payload: to_value(&payload),
        source: "fs/main".into(),
        target: Some(app.id().into()),
    }
}

/// 一批新文件。
fn batch(place: &str, files: Vec<AddedFile>, remaining: usize) -> FsAddedEvent {
    let path = |n: &str| std::path::Path::new(place).join(n).display().to_string();
    let files = files.into_iter().map(|f| AddedFile {
        path: path(&f.name),
        ..f
    });
    FsAddedEvent {
        folder: place.into(),
        files: files.collect(),
        remaining: remaining as u32,
    }
}

/// 见过的文件：名称的校验和 → （编号，修改时间）。
type Seen = HashMap<String, (i64, i64)>;

fn see(tx: &Transaction, watch: i64, name: &str, f: &Fingerprint) -> DbResult<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO watched_files(watch, name, ino, mtime) VALUES(?1, ?2, ?3, ?4)",
    )?
    .execute(params![watch, name, f.ino as i64, f.mtime_ns])?;
    Ok(())
}

/// 谁把它放到这里的。
struct Placed {
    app: String,
    request: i64,
    depth: u32,
}

/// 一个应用看着的地方。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Watched {
    /// 文件夹的实际位置
    pub folders: Vec<String>,
    /// 邮箱里的文件夹，设置里的写法
    pub mailbox: Option<String>,
}

/// 应用不再看任何地方；卸载时用。
pub(crate) fn forget_watches(tx: &Transaction, app: &str) -> DbResult<()> {
    keep_watches(tx, app, &[])?;
    mail::watch::forget_watches(tx, app)
}

fn keep_watches(tx: &Transaction, app: &str, places: &[String]) -> DbResult<()> {
    let gone = "SELECT id FROM watches WHERE app = ?1
         AND folder NOT IN (SELECT value FROM json_each(?2))";
    let keep = json!(places).to_string();
    tx.execute(
        &format!("DELETE FROM watched_files WHERE watch IN ({gone})"),
        params![app, keep],
    )?;
    tx.execute(
        &format!("DELETE FROM watches WHERE id IN ({gone})"),
        params![app, keep],
    )?;
    Ok(())
}

impl Core {
    /// 应用现在看着哪些地方。
    pub(crate) fn watched(&self, app: &LoadedApp) -> Watched {
        let all = &app.manifest.triggers;
        let folders = all.iter().filter_map(|t| t.watches(&app.config.settings));
        let real = |f: String| resolve_scope(&f, self.home()).display().to_string();
        Watched {
            folders: folders.map(real).collect(),
            mailbox: (all.iter()).find_map(|t| t.watches_mail(&app.config.settings)),
        }
    }

    /// 只留下 `keep` 里的进度，其他的以后从头开始。
    pub(crate) fn reset_watches(
        &self,
        tx: &Transaction,
        app: &str,
        keep: &Watched,
    ) -> DbResult<()> {
        self.watching.0.lock().unwrap().retain(|(a, _), _| a != app);
        keep_watches(tx, app, &keep.folders)?;
        self.reset_mail_watch(tx, app, keep.mailbox.as_deref())
    }

    /// 刚启用：现在有的文件、邮件都不算新的。看不了的，等能看的时候再开始。
    pub(crate) fn start_watching(&self, app: &LoadedApp) {
        let w = self.watched(app);
        // 出错时常驻进程很快会再试
        for place in w.folders {
            let _ = self.look_folder(app, &place);
        }
        if let Some(m) = w.mailbox {
            let _ = self.start_mail_watch(app, &m);
        }
    }

    pub(crate) fn watch_files(&self) -> DbResult<()> {
        for app in self.enabled_apps()? {
            for place in self.watched(&app).folders {
                self.look_folder(&app, &place)?;
            }
        }
        Ok(())
    }

    /// 应用看着的地方现在看不了，因此不会自动运行：是什么、为什么，整句。
    pub(crate) fn watch_problem(&self, app: &str) -> Option<String> {
        let files = self.watching.problem(app).map(|why| ("文件", why));
        let mails = self.mailboxes.problem(app).map(|why| ("邮件", why));
        let all: Vec<_> = (files.into_iter().chain(mails))
            .map(|(what, why)| format!("不会因新{what}运行：{why}"))
            .collect();
        (!all.is_empty()).then(|| all.join("；"))
    }

    /// 看不了的有哪些、为什么，合成一个数。它们不记账，界面靠它变没变知道要不要重画。
    pub(crate) fn watch_state(&self) -> String {
        let mut h = DefaultHasher::new();
        (self.watching.problems(), self.mailboxes.problems()).hash(&mut h);
        format!("{:x}", h.finish())
    }

    /// 记下应用或撤销（`app` 为空）要把一个文件放到哪里。没有应用在看文件夹时不用记。
    pub(crate) fn note_placed(
        &self,
        folder: &str,
        f: &Fingerprint,
        app: &str,
        request: i64,
        depth: u32,
    ) -> DbResult<()> {
        self.check_clock()?;
        self.store.tx(|tx| {
            let now = self.now() + ahead(tx)?;
            tx.execute(
                "DELETE FROM placed_files WHERE time NOT BETWEEN ?1 AND ?2",
                [now - PLACED_MS, now],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO placed_files(folder, ino, mtime, app, request, depth, time)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE EXISTS(SELECT 1 FROM watches)",
                params![folder, f.ino as i64, f.mtime_ns, app, request, depth, now],
            )?;
            Ok(())
        })
    }

    /// 应用把文件写成了 `new`。换掉或改了已有的（`old`）时，还算原来放它的那个应用放的；
    /// 不是应用放的不用记，不然外面刚来的文件会被当成应用自己的。
    pub(crate) fn note_written(
        &self,
        folder: &str,
        new: &Fingerprint,
        old: Option<&Fingerprint>,
        cx: &Cx,
    ) -> DbResult<()> {
        let Some(old) = old else {
            return self.note_placed(folder, new, cx.app_id, cx.request_id, cx.depth);
        };
        match self.placed(folder, old)? {
            Some(p) => self.note_placed(folder, new, &p.app, p.request, p.depth),
            None => Ok(()),
        }
    }

    pub(crate) fn forget_placed(&self, folder: &str, f: &Fingerprint) -> DbResult<()> {
        self.store.tx(|tx| {
            let sql = "DELETE FROM placed_files WHERE folder = ?1 AND ino = ?2";
            tx.execute(sql, params![folder, f.ino as i64]).map(|_| ())
        })
    }

    fn placed(&self, folder: &str, f: &Fingerprint) -> DbResult<Option<Placed>> {
        self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT app, request, depth FROM placed_files
                 WHERE folder = ?1 AND ino = ?2 AND mtime = ?3",
            )?
            .query_row(params![folder, f.ino as i64, f.mtime_ns], |r| {
                Ok(Placed {
                    app: r.get(0)?,
                    request: r.get(1)?,
                    depth: r.get(2)?,
                })
            })
            .optional()
        })
    }

    /// 知道有哪些新文件，等于列出了这个文件夹：权限和规则都按 `fs.list` 算。
    fn refused(&self, app: &LoadedApp, place: &str, real: Resource) -> DbResult<Option<String>> {
        let args = to_value(&FsListArgs { dir: place.into() });
        self.may_not_watch(app, "fs.list", args, real, ("这个文件夹", "新文件"))
    }

    /// 看一个地方有没有新的，按列出它的能力算：不让用它的，也不能看。
    /// 要先问的也不行：没有请求可以让用户批准。返回不行的原因。
    pub(crate) fn may_not_watch(
        &self,
        app: &LoadedApp,
        capability: &str,
        args: Value,
        what: Resource,
        (place, new): (&str, &str),
    ) -> DbResult<Option<String>> {
        let q = DecideRequest {
            request_id: 0,
            app_id: app.id().into(),
            app_version: app.config.version,
            actor_id: app.actor_id(),
            capability: capability.into(),
            args,
            preview: Preview::ok("", "", Value::Null).resources(vec![what]),
            permissions: app.permissions.clone(),
            task: None,
            ask_by_default: false,
            workdir: None,
            items: (app.manifest).items(&app.config.settings),
            askers: vec![],
            contract: None,
            agreed: None,
            handed: None,
            tapped: false,
            live: true,
            once: Default::default(),
            raw_files: Default::default(),
        };
        Ok(match self.approver().check(&q)? {
            Verdict::Final(d) if d.allowed => None,
            Verdict::Final(d) => Some(format!("不许它看{place}：{}", d.basis.shown())),
            Verdict::Ask(ask) => Some(format!(
                "看{place}要先问你，所以有{new}时不会自动运行：{}",
                ask.basis.shown()
            )),
        })
    }

    /// 只由新文件引起、没有定时的应用，预演和手动运行时：现在有的文件都当作刚出现的。
    pub(crate) fn files_there(&self, app: &LoadedApp) -> Option<FsAddedEvent> {
        let t = &app.manifest.triggers;
        if t.iter().any(|t| t.event != FS_ADDED) {
            return None;
        }
        let place = self.watched(app).folders.pop()?;
        let list = || -> Result<Listing, String> {
            let (real, _) = self.files.watchable(&place).map_err(|e| e.message)?;
            match self.refused(app, &place, real).map_err(|e| e.to_string())? {
                Some(why) => Err(why),
                None => (self.files.listing(&place, false)).map_err(|e| e.message),
            }
        };
        let mut files: Vec<_> = list()
            .map(|l| complete(&l).into_iter().map(|(f, _)| f).collect())
            .unwrap_or_default();
        let more = files.len().saturating_sub(MAX_FILES);
        files.truncate(MAX_FILES);
        Some(batch(&place, files, more))
    }

    /// 看一次一个文件夹。
    fn look_folder(&self, app: &LoadedApp, place: &str) -> DbResult<()> {
        let id = (app.id().to_string(), place.to_string());
        let mut look = (self.watching.0.lock().unwrap().remove(&id)).unwrap_or_default();
        let r = self.look_in(app, place, &mut look);
        self.watching.0.lock().unwrap().insert(id, look);
        r
    }

    fn look_in(&self, app: &LoadedApp, place: &str, look: &mut Look) -> DbResult<()> {
        let now = self.now();
        let (real, dir) = match self.files.watchable(place) {
            Ok(v) => v,
            Err(e) => {
                // 外接盘、网络盘不在：见过的留着，回来后接着比
                (look.problem, look.dir) = (Some(e.message), None);
                return Ok(());
            }
        };
        let idle = look.dir.as_ref().is_some_and(|(d, at)| {
            // 时钟倒退也当作该看了
            let since = (now - at).unsigned_abs() as i64;
            let wait = match look.pending.is_empty() {
                true => RESCAN_MS,
                false => AGAIN_MS,
            };
            *d == dir && since < wait
        });
        if idle {
            return Ok(());
        }
        let refused = self.refused(app, place, real)?;
        let list = match self.files.listing(place, false) {
            Ok(l) => l,
            Err(e) => {
                (look.problem, look.dir) = (Some(e.message), None);
                return Ok(());
            }
        };
        look.problem = refused.clone();
        look.dir = Some((list.dir.clone(), now));
        let watch: Option<(i64, i64)> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT id, dir FROM watches WHERE app = ?1 AND folder = ?2")?
                .query_row([app.id(), place], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
        })?;
        let Some((watch, old_dir)) = watch else {
            return self.first_look(app, place, &list, now);
        };
        let fresh = self.compare(app, place, &list, watch, old_dir)?;
        look.pending = (fresh.iter())
            .map(|(f, print, _)| {
                let since = match look.pending.get(&f.name) {
                    Some((old, since)) if old == *print && *since <= now => *since,
                    _ => now,
                };
                (f.name.clone(), ((*print).clone(), since))
            })
            .collect();
        let since = |f: &AddedFile| look.pending[&f.name].1;
        let (ready, writing): (Vec<_>, Vec<_>) =
            (fresh.into_iter()).partition(|(f, ..)| now - since(f) >= SETTLE_MS);
        let waited = ready.iter().map(|(f, ..)| now - since(f)).max();
        let full = ready.len() >= MAX_FILES;
        let enough = waited.is_some_and(|w| writing.is_empty() || full || w >= BATCH_MS);
        let soon = look
            .sent
            .is_some_and(|t| (0..BATCH_MS).contains(&(now - t)));
        if !enough || soon {
            return Ok(());
        }
        let remaining = ready.len().saturating_sub(MAX_FILES) + writing.len();
        let ready = ready.into_iter().take(MAX_FILES);
        let mut files = vec![];
        let mut seen = vec![];
        let mut cause: Option<Placed> = None;
        for (f, print, placed) in ready {
            look.pending.remove(&f.name);
            seen.push((key(&f.name), print));
            files.push(f);
            // 由别的应用放进来的，接在那条触发链后面，来回放就会到上限
            if let Some(p) = placed
                && cause.as_ref().is_none_or(|c| c.depth < p.depth)
            {
                cause = Some(p);
            }
        }
        look.sent = Some(now);
        self.send(
            app,
            watch,
            &seen,
            batch(place, files, remaining),
            cause,
            refused.is_some(),
        )
    }

    /// 第一次看：现在写完了的都算见过。
    fn first_look(&self, app: &LoadedApp, place: &str, l: &Listing, now: i64) -> DbResult<()> {
        let old = (complete(l).into_iter())
            // 可能正在写，写完再算
            .filter(|(f, _)| (now - f.modified_ms).abs() >= SETTLE_MS);
        self.store.tx(|tx| {
            let on = find_app(tx, app.id())?;
            if !on.is_some_and(|a| {
                a.enabled && a.paused.is_none() && a.active.as_ref() == Some(&app.config)
            }) {
                return Ok(());
            }
            tx.execute(
                "INSERT OR IGNORE INTO watches(app, folder, dir) VALUES(?1, ?2, ?3)",
                params![app.id(), place, l.dir.ino as i64],
            )?;
            if tx.changes() == 0 {
                return Ok(());
            }
            let watch = tx.last_insert_rowid();
            for (f, print) in old {
                see(tx, watch, &key(&f.name), print)?;
            }
            Ok(())
        })
    }

    /// 和见过的比，更新它们；返回没见过的，和是谁放的。
    fn compare<'a>(
        &self,
        app: &LoadedApp,
        place: &str,
        l: &'a Listing,
        watch: i64,
        old_dir: i64,
    ) -> DbResult<Vec<(AddedFile, &'a Fingerprint, Option<Placed>)>> {
        let seen: Seen = self.store.tx(|tx| {
            tx.prepare_cached("SELECT name, ino, mtime FROM watched_files WHERE watch = ?1")?
                .query_map([watch], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
                .collect()
        })?;
        let there: HashSet<String> = l.items.iter().map(|(e, _)| key(&e.name)).collect();
        // 换了一个目录，里面又是空的：多半是外接盘没有挂上，不能当作都删掉了
        let same = old_dir == l.dir.ino as i64;
        let trust = same || !l.items.is_empty();
        let gone: HashMap<(i64, i64), &String> = (seen.iter())
            .filter(|(k, _)| !there.contains(*k))
            .map(|(k, v)| (*v, k))
            .collect();
        let mut update = vec![];
        let mut fresh = vec![];
        for (f, print) in complete(l) {
            let k = key(&f.name);
            let id = (print.ino as i64, print.mtime_ns);
            match seen.get(&k) {
                Some(old) if *old == id => {}
                // 原地改过，或保存时换成了新的
                Some(_) => update.push((k, print)),
                // 在这个文件夹里改了名
                None if gone.contains_key(&id) => update.push((k, print)),
                None => match self.placed(place, print)? {
                    Some(p) if p.app.is_empty() || p.app == app.id() => update.push((k, print)),
                    p => fresh.push((f, print, p)),
                },
            }
        }
        let moved_dir = trust && !same;
        if moved_dir || !update.is_empty() || trust && !gone.is_empty() {
            self.store.tx(|tx| {
                // 途中停用、卸载了就没有这一行
                let there = "SELECT EXISTS(SELECT 1 FROM watches WHERE id = ?1)";
                if !tx.query_row(there, [watch], |r| r.get(0))? {
                    return Ok(());
                }
                if trust {
                    let sql = "DELETE FROM watched_files WHERE watch = ?1 AND name = ?2";
                    for k in gone.values() {
                        tx.prepare_cached(sql)?.execute(params![watch, k])?;
                    }
                    let sql = "UPDATE watches SET dir = ?2 WHERE id = ?1";
                    tx.execute(sql, [watch, l.dir.ino as i64])?;
                }
                for (k, print) in &update {
                    see(tx, watch, k, print)?;
                }
                Ok(())
            })?;
        }
        Ok(fresh)
    }

    /// 发出事件，同时记下这些文件见过了。`refused`：不让它看，只记账。
    fn send(
        &self,
        app: &LoadedApp,
        watch: i64,
        seen: &[(String, &Fingerprint)],
        payload: FsAddedEvent,
        cause: Option<Placed>,
        refused: bool,
    ) -> DbResult<()> {
        let mark = |tx: &Transaction| {
            // 途中停用、卸载、换了文件夹：这一批作废
            tx.query_row("SELECT 1 FROM watches WHERE id = ?1", [watch], |_| Ok(()))?;
            seen.iter().try_for_each(|(k, f)| see(tx, watch, k, f))
        };
        let r = match refused {
            // 不写是哪个文件夹：没有运行，用户删不到这条里的内容
            true => {
                let now = self.now();
                let mut body = to_value(&event(app, batch("", vec![], 0)));
                body["depth"] = json!(0);
                body["deliver_to"] = json!([]);
                let n = seen.len();
                let skip = json!({
                    "app_id": app.id(),
                    "reason": format!("有 {n} 个新文件，但规则不让它看这个文件夹，没有交给它"),
                });
                self.store.tx(|tx| {
                    mark(tx)?;
                    let id = append(tx, now, NewRecord::new(RecordType::Event, body))?;
                    append(tx, now, NewRecord::new(RecordType::Skip, skip).parent(id))?;
                    Ok(())
                })
            }
            false => {
                let (parent, depth) = match cause {
                    Some(p) => (Some(p.request), p.depth + 1),
                    None => (None, 0),
                };
                self.publish_with(event(app, payload), parent, depth, |tx, _| mark(tx))
                    .map(|_| ())
            }
        };
        match r {
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(()),
            r => r,
        }
    }
}
