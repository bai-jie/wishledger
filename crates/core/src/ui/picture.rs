//! 应用界面里的图片。应用只写是哪个文件，拿不到内容；前端照它画的时候再来取。
//!
//! 每次取都要：是这个应用刚画过的界面里写着的那个路径；应用有权限 `fs.read_image`，
//! 解析后的位置在用户选的文件夹里，不是私密位置，用户没有收紧。和应用自己请求时查的一样，只是不问用户。
//! 前端拿到的总是在子进程里重新编码过的 JPEG。取过的只在内存里留一会儿，不写进磁盘和账本。

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, OnceLock, atomic::AtomicU64},
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::view::View;
use crate::{
    approver::{DecideRequest, Verdict},
    builtin::{Cx, changes::sha256, fs::chosen_place, time},
    capability::IMAGE_CONTENT,
    command::{CommandError, CommandErrorCode, CommandResult},
    core::{Core, LoadedApp},
    ledger::{NewRecord, RecordType, append},
    manifest::Scope,
    picture,
    types::{ErrorCode, Preview, RequestError},
};

/// 每个应用记住最近几次画的：同一个应用可能开着几个窗口。
const DRAWINGS: usize = 8;
/// 缩略图、大图的长边，和各最多多少字节。
const SMALL: (u32, u64) = (480, 100_000);
const LARGE: (u32, u64) = (picture::LONGEST, 1_000_000);
/// 内存里一共留多少、留多久。
const KEEP_BYTES: usize = 24 << 20;
const KEEP_TIME: Duration = Duration::from_secs(600);
/// 前面排着的加上自己这张，最多等多久。
const WAIT: Duration = Duration::from_secs(40);

/// 取界面里一张图片的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AppPicture {
    Ready {
        /// JPEG，base64
        data: String,
        width: u32,
        height: u32,
        /// 下次带上它，没有变就不用再传一遍
        mark: String,
    },
    /// 和 `have` 那次的一样，现在也还能看
    Same,
    /// 应用没有权限，或用户收紧了
    NotAllowed { why: String },
    /// 文件不在了
    Gone,
    /// 不是图片、坏了、太大、格式不支持
    Unreadable { why: String },
}

struct Drawn {
    id: u64,
    version: u32,
    paths: HashSet<String>,
}

struct Kept {
    mark: String,
    used: Instant,
    picture: Arc<picture::Shrunk>,
}

#[derive(Default)]
pub(crate) struct Pictures {
    /// 应用 → 最近画的界面里写着哪些图片
    drawn: Mutex<HashMap<String, VecDeque<Drawn>>>,
    kept: Mutex<Vec<Kept>>,
    /// 应用、文件夹 → 上次记账是哪一天
    noted: Mutex<BTreeMap<(String, String), String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Pictures {
    /// 界面里没有图片时为空。`now`：编号从它算起，重新启动后不会和以前的相同。
    pub fn remember(&self, app: &str, version: u32, view: &View, now: i64) -> Option<u64> {
        let paths: HashSet<_> = view.pictures().into_iter().map(str::to_string).collect();
        if paths.is_empty() {
            return None;
        }
        let mut all = lock(&self.drawn);
        let mine = all.entry(app.into()).or_default();
        let last = mine.back().map_or(0, |d| d.id);
        let id = (last + 1).max(now.max(0) as u64);
        mine.push_back(Drawn { id, version, paths });
        if mine.len() > DRAWINGS {
            mine.pop_front();
        }
        Some(id)
    }

    pub fn forget(&self, app: &str) {
        lock(&self.drawn).remove(app);
        lock(&self.noted).retain(|(a, _), _| a != app);
    }

    fn find(&self, mark: &str) -> Option<Arc<picture::Shrunk>> {
        let mut kept = lock(&self.kept);
        kept.retain(|k| k.used.elapsed() < KEEP_TIME);
        let k = kept.iter_mut().find(|k| k.mark == mark)?;
        k.used = Instant::now();
        Some(k.picture.clone())
    }

    fn keep(&self, mark: &str, picture: Arc<picture::Shrunk>) {
        let mut kept = lock(&self.kept);
        kept.push(Kept {
            mark: mark.into(),
            used: Instant::now(),
            picture,
        });
        // 最久没用的先去掉
        kept.sort_by_key(|k| std::cmp::Reverse(k.used));
        let mut total = 0;
        kept.retain(|k| {
            total += k.picture.data.len();
            total <= KEEP_BYTES
        });
    }
}

/// 认出是不是同一个文件、有没有变过；换了大小也算另一张。
fn mark(real: &str, longest: u32) -> std::io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(real)?;
    let (at, changed) = ((m.mtime(), m.mtime_nsec()), (m.ctime(), m.ctime_nsec()));
    let all = format!(
        "{longest} {} {} {} {at:?} {changed:?} {real}",
        m.dev(),
        m.ino(),
        m.len()
    );
    Ok(sha256(all.as_bytes()))
}

fn unreadable(e: RequestError) -> AppPicture {
    match e.code {
        ErrorCode::NotFound => AppPicture::Gone,
        ErrorCode::Denied => AppPicture::NotAllowed { why: e.message },
        _ => AppPicture::Unreadable { why: e.message },
    }
}

impl Core {
    /// `drawing`：`app_view` 给的编号。`have`：前端已经有的那张的 `mark`。
    pub(crate) fn app_picture(
        &self,
        app: &str,
        drawing: u64,
        path: &str,
        large: bool,
        have: Option<&str>,
    ) -> CommandResult<AppPicture> {
        let stale = || CommandError::new(CommandErrorCode::Stale, "界面已经重新画过了");
        let config = self.known(app)?.active.ok_or_else(stale)?;
        {
            let all = lock(&self.pictures.drawn);
            let mut mine = all.get(app).into_iter().flatten();
            let d = mine
                .find(|d| d.id == drawing && d.version == config.version)
                .ok_or_else(stale)?;
            if !d.paths.contains(path) {
                let m = "这一次画的界面里没有这张图片";
                return Err(CommandError::new(CommandErrorCode::Invalid, m));
            }
        }
        let loaded = (self.load(app, &config))
            .map_err(|e| CommandError::new(CommandErrorCode::Invalid, e))?;
        let until = Instant::now() + WAIT;
        let stop = || {
            (self.closing_reason())
                .or_else(|| (Instant::now() > until).then(|| "前面的图片太多，没有轮到".into()))
        };
        let (count, read) = (AtomicU64::new(0), OnceLock::new());
        let cx = Cx {
            chat: None,
            core: self,
            app_id: app,
            app: Some(&loaded),
            request_id: 0,
            depth: 0,
            in_run: None,
            sending: None,
            overlay: None,
            approve: &|_| Ok(()),
            cancelled: &stop,
            model_time: Duration::ZERO,
            file_bytes: &count,
            run_id: 0,
            files: &Arc::default(),
            read: &read,
            picked: None,
            tapped: false,
            session: None,
            record_data: &|_| Ok(()),
        };
        let real = match self.may_show(&loaded, &cx, path)? {
            Ok(real) => real,
            Err(no) => return Ok(no),
        };
        let (longest, most) = if large { LARGE } else { SMALL };
        let Ok(mark) = mark(&real, longest) else {
            return Ok(AppPicture::Gone);
        };
        if have == Some(&mark) {
            return Ok(AppPicture::Same);
        }
        let picture = match self.pictures.find(&mark) {
            Some(p) => p,
            None => match self.files.shrunk(&cx, &real, None, longest, most) {
                Ok((_, _, p)) => {
                    let p = Arc::new(p);
                    self.pictures.keep(&mark, p.clone());
                    p
                }
                // 没有轮到不是这张图片的错
                Err(_) if stop().is_some() => {
                    let m = stop().unwrap_or_default();
                    return Err(CommandError::new(CommandErrorCode::NotReady, m));
                }
                Err(e) => return Ok(unreadable(e)),
            },
        };
        // 排队、解码要一会儿，其间可能收紧了
        if let Err(no) = self.may_show(&loaded, &cx, path)? {
            return Ok(no);
        }
        self.note_shown(&loaded, &real)?;
        Ok(AppPicture::Ready {
            data: picture.data.clone(),
            width: picture.width,
            height: picture.height,
            mark,
        })
    }

    /// 现在能不能给用户看；能就返回实际路径。
    fn may_show(
        &self,
        a: &LoadedApp,
        cx: &Cx,
        path: &str,
    ) -> CommandResult<Result<String, AppPicture>> {
        let args = json!({ "path": path });
        let actor = (self.builtin("fs/main")).ok_or(CommandError::new(
            CommandErrorCode::Internal,
            "没有 fs/main",
        ))?;
        let preview: Preview = actor.preview(cx, IMAGE_CONTENT, &args);
        let q = DecideRequest {
            request_id: 0,
            app_id: a.id().into(),
            app_version: a.config.version,
            actor_id: a.actor_id(),
            capability: IMAGE_CONTENT.into(),
            args,
            preview: preview.clone(),
            permissions: a.permissions.clone(),
            task: None,
            ask_by_default: false,
            workdir: None,
            items: a.manifest.items(&a.config.settings),
            askers: vec![],
            contract: None,
            agreed: None,
            handed: None,
            tapped: false,
            live: true,
            once: Default::default(),
            raw_files: Default::default(),
        };
        // 先看准不准，再说文件在不在
        let no = |why: &str| Ok(Err(AppPicture::NotAllowed { why: why.into() }));
        match self.approver().check(&q)? {
            Verdict::Final(d) if d.allowed => {}
            Verdict::Final(_) => return no("它没有权限看这张图片"),
            Verdict::Ask(_) => return no("你选了每次先问，界面里就不显示"),
        }
        Ok(match preview.outcome.into_result() {
            Ok(_) => Ok(preview.data.as_str().unwrap_or_default().to_string()),
            Err(e) => Err(unreadable(e)),
        })
    }

    /// 应用拿不到内容，所以不算它读了文件。每个应用、每个选定的文件夹一天记一条，
    /// 和用户的命令放在一起：能查到看过哪里的，又不会每次打开都记几十条。
    fn note_shown(&self, a: &LoadedApp, real: &str) -> CommandResult<()> {
        let Some(Scope::Folders(folders)) = a.permissions.get(IMAGE_CONTENT) else {
            return Ok(());
        };
        let inside = |f: &&String| Path::new(real).starts_with(chosen_place(f, self.home()));
        let Some(folder) = folders.iter().find(inside) else {
            return Ok(());
        };
        let day = time::local(self.now()).format("%F").to_string();
        let key = (a.id().to_string(), folder.clone());
        let mut noted = lock(&self.pictures.noted);
        if noted.get(&key) == Some(&day) {
            return Ok(());
        }
        let body = json!({"command": "app_picture", "app": a.id(), "folder": folder});
        let done: Value = json!({"status": "succeeded"});
        let now = self.now();
        self.store.tx(|tx| {
            let id = append(tx, now, NewRecord::new(RecordType::Command, body))?;
            append(
                tx,
                now,
                NewRecord::new(RecordType::CommandResult, done).parent(id),
            )
        })?;
        noted.insert(key, day);
        Ok(())
    }
}
