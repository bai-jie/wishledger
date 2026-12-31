//! `fs/main` 的另一部分：把文件移到系统的回收站，不真的删除。
//!
//! Linux 照 freedesktop 的规范（Trash specification 1.0）：和主目录的回收站在同一个磁盘上的放进
//! 那里，别的磁盘放进它自己最上一层的 `.Trash/$uid` 或 `.Trash-$uid`。先写好说明（`.trashinfo`：
//! 原来在哪里、什么时候移的）并落盘，再用不覆盖的改名移进去，所以不管断在哪里，文件不是在原处，
//! 就是在回收站里。Mac 交给系统的接口。
//! 放不进回收站就不做：绝不改成删除，也不移去别的地方。
//!
//! 撤销是放回原处，只在原处空着、回收站里的还是它（`find_thrown`）时做。

use std::{
    ffi::{OsStr, OsString},
    io::{Read, Write},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

use rustix::{
    fs::{Access, AtFlags, FileType, Mode, OFlags, Stat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Cx, Reconciled,
    changes::hex,
    copy::{changed, create, errno, restored, synced},
    disk::rename_new,
    fs::{
        Fingerprint, FsActor, WALK, error, file_type, fingerprint, io_error, parent, plan_places,
        resolve, split, stat_id, sync_dir, text,
    },
    time::local,
};
use crate::{
    capability::{FsTrashArgs, FsTrashReply, TRASH, to_value},
    core::{apply_step, moment},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 移一个文件，返回移到了哪里；移走了但系统没有说在哪里时是 `None`。
pub type Throw = dyn Fn(&Path) -> Result<Option<PathBuf>, String> + Send + Sync;

/// 系统的回收站。
#[derive(Clone)]
pub enum Bin {
    /// 照 freedesktop 的规范。这是主目录的那个，别的磁盘在它自己的最上一层找
    Folders(PathBuf),
    /// 由系统的接口移（Mac）
    System(Arc<Throw>),
    /// 没有（安卓）
    Missing,
}

/// 用户自己的回收站。只有程序自己的 main 用；测试的在假的主目录里（`SystemOptions::new`）。
pub fn system(home: &Path) -> Bin {
    if cfg!(target_os = "android") {
        return Bin::Missing;
    }
    #[cfg(target_os = "macos")]
    let bin = {
        let _ = home;
        Bin::System(Arc::new(throw_on_mac))
    };
    #[cfg(not(target_os = "macos"))]
    let bin = {
        let set = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let data = set.filter(|p| p.is_absolute());
        Bin::Folders(data.unwrap_or(home.join(".local/share")).join("Trash"))
    };
    bin
}

/// 同一个磁盘上的废纸篓由系统选；没有废纸篓的磁盘（有的网络盘）会失败，不会改成删除。
#[cfg(target_os = "macos")]
fn throw_on_mac(path: &Path) -> Result<Option<PathBuf>, String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    objc2::rc::autoreleasepool(|_| {
        let path = path.to_str().ok_or("路径不是有效的 UTF-8")?;
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), false);
        let mut to = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut to))
            .map_err(|e| e.localizedDescription().to_string())?;
        Ok((to.and_then(|u| u.path())).map(|p| PathBuf::from(p.to_string())))
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrashData {
    /// 原来在哪里
    from: String,
    file: Fingerprint,
    /// 在回收站里是哪一个；由系统的接口移的，移完才知道
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    /// 说明（`.trashinfo`）的内容；由系统的接口移的没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    info: Option<String>,
    /// 这是撤销
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    undo: bool,
}

fn trash_data(v: &Value) -> RequestResult<TrashData> {
    serde_json::from_value(v.clone()).map_err(RequestError::failed)
}

/// 照规范，这个文件该进哪个回收站。
struct Choice {
    dir: PathBuf,
    /// 在别的磁盘上：磁盘最上一层的文件夹。说明里的路径从这里算起
    top: Option<PathBuf>,
}

/// 打开了的回收站：放文件的，和放说明的（由系统的接口移的没有）。
struct Opened {
    files: OwnedFd,
    info: Option<OwnedFd>,
}

/// 按现在的身份看能不能写。安卓没有这个标志，也没有回收站，用不到。
#[cfg(not(target_os = "android"))]
const EFFECTIVE: AtFlags = AtFlags::EACCESS;
#[cfg(target_os = "android")]
const EFFECTIVE: AtFlags = AtFlags::empty();

/// 名字被占了，最多另起几次。
const TRIES: usize = 10;
/// 文件名最多 255 字节，说明的名字还要多出 `.trashinfo`。
const LONGEST: usize = 240;

/// 回收站里叫什么：就用原来的名字，被占了或太长就另起一个。
fn name_for(name: &str, again: bool) -> RequestResult<String> {
    if !again && name.len() <= LONGEST {
        return Ok(name.into());
    }
    let mut b = [0; 4];
    getrandom::fill(&mut b).map_err(RequestError::failed)?;
    let (stem, end) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 20 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let stem = &stem[..stem.floor_char_boundary(200)];
    Ok(format!("{stem}.{}{end}", hex(&b)))
}

fn info_name(name: &OsStr) -> String {
    format!("{}.trashinfo", name.to_string_lossy())
}

/// 说明里的路径：除了字母、数字和 `-._~/`，都写成 `%XX`。
fn escaped(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b.into());
            }
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn info_for(path: &str, now: i64) -> String {
    let when = local(now).format("%Y-%m-%dT%H:%M:%S");
    format!(
        "[Trash Info]\nPath={}\nDeletionDate={when}\n",
        escaped(path)
    )
}

/// 写好说明并落盘；那个名字有了就失败。
fn write_info(dir: &OwnedFd, name: &OsStr, content: &str) -> Result<(), Errno> {
    let mut f = create(dir, name, Mode::RUSR | Mode::WUSR)?;
    let r = f
        .write_all(content.as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| errno(&e));
    match r {
        Ok(()) if synced(dir) => Ok(()),
        r => {
            let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
            r.and(Err(Errno::IO))
        }
    }
}

/// 说明还是我们写的那份吗。
fn info_is(dir: &OwnedFd, name: &OsStr, content: &str) -> bool {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let Ok(f) = rustix::fs::openat(dir, name, flags, Mode::empty()) else {
        return false;
    };
    let mut now = vec![];
    let most = content.len() as u64 + 1;
    let r = std::fs::File::from(f).take(most).read_to_end(&mut now);
    r.is_ok() && now == content.as_bytes()
}

/// 文件已经不在回收站里了，把我们写的说明也去掉。
fn drop_info(bin: &Opened, name: &OsStr, d: &TrashData) {
    let (Some(dir), Some(content)) = (&bin.info, &d.info) else {
        return;
    };
    let info = info_name(name);
    if info_is(dir, info.as_ref(), content) {
        let _ = rustix::fs::unlinkat(dir, info, AtFlags::empty());
        synced(dir);
    }
}

fn there(dir: &OwnedFd, name: &OsStr) -> Result<Option<Stat>, Errno> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(s) => Ok(Some(s)),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 回收站里已经有叫这个名字的了。
fn taken(bin: &Opened, name: &str) -> bool {
    let used = |d: &OwnedFd, n: &str| !matches!(there(d, n.as_ref()), Ok(None));
    let info = info_name(name.as_ref());
    used(&bin.files, name) || bin.info.as_ref().is_some_and(|d| used(d, &info))
}

fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// `dir` 里叫这个名字的，是用户自己的文件夹；还没有的话，建得了一个。
fn usable(dir: &OwnedFd, name: &str) -> bool {
    match there(dir, name.as_ref()) {
        Ok(Some(s)) => file_type(&s) == FileType::Directory && s.st_uid == me(),
        Ok(None) => {
            let need = Access::WRITE_OK | Access::EXEC_OK;
            rustix::fs::accessat(dir, ".", need, EFFECTIVE).is_ok()
        }
        Err(_) => false,
    }
}

/// 打开 `dir` 里的一个文件夹，还没有就建一个只有自己能看的。
fn own_dir(dir: &OwnedFd, name: &OsStr, path: &Path) -> RequestResult<OwnedFd> {
    match rustix::fs::mkdirat(dir, name, Mode::RWXU) {
        Ok(()) => sync_dir(dir),
        Err(Errno::EXIST) => {}
        Err(e) => return Err(io_error("新建回收站", path, e)),
    }
    rustix::fs::openat(dir, name, WALK, Mode::empty()).map_err(|e| io_error("打开回收站", path, e))
}

fn reply(d: &TrashData) -> Value {
    to_value(&FsTrashReply { size: d.file.size })
}

fn no_trash() -> RequestError {
    let m = "这台设备上没有系统的回收站，文件没有动";
    error(ErrorCode::Unsupported, m)
}

impl FsActor {
    pub(super) fn preview_trash(&self, cx: &Cx, args: &FsTrashArgs) -> Preview {
        let summary = format!("把 {} 移到回收站", args.path);
        let mut resources = vec![];
        match self.plan_trash(cx, args, &mut resources) {
            Ok(d) => {
                let behavior = format!("{TRASH} {}", parent(&d.from));
                let mut p = Preview::ok(summary, behavior, reply(&d));
                p.check = json!({"from": d.from, "file": d.file});
                p.data = to_value(&d);
                p
            }
            Err(e) => Preview::failed(summary, e),
        }
        .resources(resources)
    }

    fn plan_trash(
        &self,
        cx: &Cx,
        args: &FsTrashArgs,
        resources: &mut Vec<Resource>,
    ) -> RequestResult<TrashData> {
        let (from, missing) = self.one_end(&args.path, resources)?;
        self.check_chosen_exists(cx, TRASH, &from)?;
        let (_, stat) = self.source(cx.overlay, "移到回收站", &from, missing)?;
        if file_type(&stat) != FileType::RegularFile {
            return Err(error(
                ErrorCode::Unsupported,
                format!("{} 不是普通文件，只能把文件移到回收站", from.display()),
            ));
        }
        let most = cx.core.limits().trash_files;
        if cx.files.trashed.load(Ordering::Relaxed) >= most {
            return Err(error(
                ErrorCode::LimitExceeded,
                format!("一次运行最多把 {most} 个文件移到回收站，剩下的下次再移"),
            ));
        }
        let mut d = TrashData {
            from: text(&from)?,
            file: fingerprint(&stat),
            to: None,
            info: None,
            undo: false,
        };
        match &self.trash {
            Bin::Folders(home) => {
                let c = self.choose_bin(home, &from)?;
                let name = text(Path::new(split(&from)?.1))?;
                let taken = (self.open_bin(&c.dir, true)).is_ok_and(|b| taken(&b, &name));
                d.to = Some(text(&c.dir.join("files").join(name_for(&name, taken)?))?);
                d.info = Some(self.info_of(cx, &c, &from)?);
            }
            Bin::System(_) => {}
            Bin::Missing => return Err(no_trash()),
        }
        Ok(d)
    }

    fn info_of(&self, cx: &Cx, c: &Choice, from: &Path) -> RequestResult<String> {
        let path = (c.top.as_ref())
            .and_then(|t| from.strip_prefix(t).ok())
            .unwrap_or(from);
        Ok(info_for(&text(path)?, cx.core.now()))
    }

    /// 该进哪个回收站。只看，不新建。
    fn choose_bin(&self, home: &Path, from: &Path) -> RequestResult<Choice> {
        let folder = split(from)?.0;
        let no = |why: &str| {
            let folder = folder.display();
            let m = format!("{folder} 所在的磁盘没有能用的回收站（{why}），文件没有动");
            error(ErrorCode::Unsupported, m)
        };
        let top = (self.disks.top(folder)).map_err(|e| no(&e.to_string()))?;
        // 用户可能把它链接到了别处
        if let Ok((dir, missing)) = resolve(home)
            && let Some(near) = dir.ancestors().nth(missing)
            && self.disks.top(near).is_ok_and(|t| t == top)
        {
            return Ok(Choice { dir, top: None });
        }
        // 不是挂载点的（btrfs 的子卷），文件管理器不会去那里找
        if !self.disks.mounted(&top) {
            return Err(no("它不是单独的磁盘，和主目录也不在一起"));
        }
        let dir = self.open_dir(&top)?;
        let me = me().to_string();
        // 管理员建好、大家共用的：要是真的文件夹，还要有粘滞位，不然别人能动里面的
        let shared = there(&dir, ".Trash".as_ref()).ok().flatten();
        let good = |s: &Stat| {
            file_type(s) == FileType::Directory
                && Mode::from_raw_mode(s.st_mode).contains(Mode::SVTX)
        };
        if shared.is_some_and(|s| good(&s))
            && let Ok(d) = rustix::fs::openat(&dir, ".Trash", WALK, Mode::empty())
            && usable(&d, &me)
        {
            let dir = top.join(".Trash").join(me);
            return Ok(Choice {
                dir,
                top: Some(top),
            });
        }
        let name = format!(".Trash-{me}");
        match usable(&dir, &name) {
            true => Ok(Choice {
                dir: top.join(name),
                top: Some(top),
            }),
            false => Err(no("不能在那里新建")),
        }
    }

    /// 打开已经有的回收站。`info`：照规范的，还有放说明的文件夹。
    fn open_bin(&self, dir: &Path, info: bool) -> RequestResult<Opened> {
        let bin = self.open_dir(dir)?;
        let open = |name: &str| {
            rustix::fs::openat(&bin, name, WALK, Mode::empty())
                .map_err(|e| io_error("打开回收站", &dir.join(name), e))
        };
        Ok(Opened {
            files: open("files")?,
            info: if info { Some(open("info")?) } else { None },
        })
    }

    /// 打开回收站，还没有就新建。
    fn make_bin(&self, c: &Choice) -> RequestResult<Opened> {
        let mut missing = vec![];
        let mut at = c.dir.as_path();
        // 别的磁盘只建最后一级：再上面的不见了，就是刚刚变了
        let most = if c.top.is_some() { 1 } else { usize::MAX };
        let mut dir = loop {
            match self.open_dir(at) {
                Ok(d) => break d,
                Err(e) if e.code == ErrorCode::NotFound && missing.len() < most => {
                    missing.push(at);
                    at = split(at)?.0;
                }
                Err(e) => return Err(e),
            }
        };
        for path in missing.iter().rev() {
            dir = own_dir(&dir, split(path)?.1, path)?;
        }
        // 看完之后可能被别人换掉
        if c.top.is_some() && self.check_dir(&dir, &c.dir)?.st_uid != me() {
            let m = format!("{} 不是你的回收站，文件没有动", c.dir.display());
            return Err(error(ErrorCode::Unsupported, m));
        }
        let open = |name: &str| own_dir(&dir, name.as_ref(), &c.dir.join(name));
        Ok(Opened {
            files: open("files")?,
            info: Some(open("info")?),
        })
    }

    /// 预演里算是移走了。
    pub(super) fn planned_trash(&self, cx: &Cx, preview: &Preview) {
        if let Ok(d) = trash_data(&preview.data) {
            plan_places(cx.overlay, Some(&d.from), None);
            cx.files.trashed.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn execute_trash(&self, cx: &Cx, approved: &Preview) -> RequestResult {
        let mut d = trash_data(&approved.data)?;
        let from = PathBuf::from(&d.from);
        let (folder, name) = split(&from)?;
        let dir = self.open_dir(folder)?;
        let before = self.stat(&dir, name, &from)?;
        if fingerprint(&before) != d.file {
            let m = format!("{} 已被改过或换成了别的文件", from.display());
            return Err(changed(m));
        }
        let to = match &self.trash {
            Bin::Folders(home) => {
                let to = self.throw(cx, &mut d, home, &dir, &before)?;
                apply_step();
                Some(to)
            }
            Bin::System(throw) => {
                moment("trashing");
                let to = throw(&from)
                    .map_err(|m| RequestError::failed(format!("移到回收站没有做成：{m}")))?;
                apply_step();
                d.to = to.map(|t| t.to_string_lossy().into_owned());
                (cx.record_data)(&to_value(&d))?;
                (d.to.as_deref()).and_then(|t| {
                    let (files, name) = split(Path::new(t)).ok()?;
                    // 系统可能不让看废纸篓里面，那就信它说的
                    Some((self.open_dir(files).ok()?, name.to_owned()))
                })
            }
            Bin::Missing => return Err(no_trash()),
        };
        cx.files.trashed.fetch_add(1, Ordering::Relaxed);
        if let Some((files, as_name)) = to {
            // 看完之后别人换上来的不能移走，放回去
            let now = there(&files, &as_name).ok().flatten();
            if now.is_some_and(|s| stat_id(&s) != stat_id(&before)) {
                let what = format!("{} 刚刚被换成了别的文件", from.display());
                return Err(match rename_new(&files, &as_name, &dir, name) {
                    Ok(()) => {
                        if let Ok(b) = self.bin_of(&d) {
                            drop_info(&b, &as_name, &d);
                        }
                        changed(format!("{what}，没有移"))
                    }
                    Err(_) => changed(format!("{what}，它现在在回收站里")),
                });
            }
            if !(synced(&files) & synced(&dir)) {
                return Err(RequestError::failed(format!(
                    "把 {} 移到回收站之后，磁盘没有回答，可能断开了；接好以后看看，它不是在原处，就是在回收站里",
                    from.display()
                )));
            }
        }
        Ok(reply(&d))
    }

    /// 照规范移进去。返回放文件的那个文件夹，和它在里面的名字。
    fn throw(
        &self,
        cx: &Cx,
        d: &mut TrashData,
        home: &Path,
        dir: &OwnedFd,
        before: &Stat,
    ) -> RequestResult<(OwnedFd, OsString)> {
        let from = PathBuf::from(&d.from);
        let name = split(&from)?.1;
        let c = self.choose_bin(home, &from)?;
        let bin = self.make_bin(&c)?;
        let on = rustix::fs::fstat(&bin.files).map_err(|e| io_error("打开回收站", &c.dir, e))?;
        if stat_id(&on).0 != stat_id(before).0 {
            let m = format!(
                "{} 和它的回收站不在同一个磁盘上，文件没有动",
                from.display()
            );
            return Err(error(ErrorCode::Unsupported, m));
        }
        let files = c.dir.join("files");
        let failed = |e| match e {
            Errno::NOSPC | Errno::DQUOT => {
                error(ErrorCode::Failed, "移到回收站：磁盘满了，文件没有动")
            }
            e => io_error("移到回收站", &from, e),
        };
        let old = text(Path::new(name))?;
        for again in 0..TRIES {
            let planned = PathBuf::from(d.to.as_deref().unwrap_or_default());
            let fits = again == 0
                && planned.parent() == Some(&files)
                && (planned.file_name()).is_some_and(|n| !taken(&bin, &n.to_string_lossy()));
            // 预演以后回收站换了地方，或名字被别的程序占了：换一个，先记下来再动
            if !fits {
                let another = name_for(&old, again > 0 || taken(&bin, &old))?;
                d.to = Some(text(&files.join(another))?);
                d.info = Some(self.info_of(cx, &c, &from)?);
                (cx.record_data)(&to_value(&*d))?;
            }
            let to = PathBuf::from(d.to.as_deref().unwrap_or_default());
            let as_name = split(&to)?.1;
            let (Some(infos), Some(content)) = (&bin.info, &d.info) else {
                return Err(RequestError::failed("没有写好说明"));
            };
            match write_info(infos, info_name(as_name).as_ref(), content) {
                Ok(()) => {}
                Err(Errno::EXIST) => continue,
                Err(e) => return Err(failed(e)),
            }
            apply_step();
            moment("trashing");
            match rename_new(dir, name, &bin.files, as_name) {
                Ok(()) => return Ok((bin.files, as_name.to_owned())),
                Err(e) => {
                    drop_info(&bin, as_name, d);
                    if e != Errno::EXIST {
                        return Err(failed(e));
                    }
                }
            }
        }
        Err(RequestError::failed("回收站里的名字一直被占用，文件没有动"))
    }

    /// 当时移进去的那个回收站。
    fn bin_of(&self, d: &TrashData) -> RequestResult<Opened> {
        let files = split(Path::new(d.to.as_deref().unwrap_or_default()))?.0;
        match d.info {
            Some(_) => self.open_bin(split(files)?.0, true),
            None => Ok(Opened {
                files: self.open_dir(files)?,
                info: None,
            }),
        }
    }

    /// 回收站里当时移进去的那个。没有了、换成了别的是 `None`。
    fn find_thrown(&self, d: &TrashData) -> RequestResult<Option<(Opened, Stat)>> {
        let to = Path::new(d.to.as_deref().unwrap_or_default());
        let name = split(to)?.1;
        let bin = match self.bin_of(d) {
            Err(e) if e.code == ErrorCode::NotFound => return Ok(None),
            r => r?,
        };
        let Some(s) = there(&bin.files, name).map_err(|e| io_error("打开回收站", to, e))?
        else {
            return Ok(None);
        };
        let now = fingerprint(&s);
        // 有的磁盘重新接上以后编号会变；说明还是我们写的那份，就还是它
        let noted = || {
            (bin.info.as_ref().zip(d.info.as_ref()))
                .is_some_and(|(dir, c)| info_is(dir, info_name(name).as_ref(), c))
        };
        let like =
            now.ino == d.file.ino || (now.size, now.mtime_ns) == (d.file.size, d.file.mtime_ns);
        let ours = now == d.file || like && noted();
        Ok((ours && file_type(&s) == FileType::RegularFile).then_some((bin, s)))
    }

    pub(super) fn preview_untrash(&self, done: &Value) -> RequestResult<Preview> {
        let d = trash_data(done)?;
        if d.to.is_none() {
            let m = "系统没有说它在回收站的哪里；请打开回收站，自己还原它";
            return Err(RequestError::failed(m));
        }
        let undo = TrashData { undo: true, ..d };
        let what = format!("把 {} 从回收站放回原处", self.shown(&undo.from));
        let mut p = Preview::ok(what, "", Value::Null);
        p.resources = vec![Resource::Path(undo.from.clone())];
        p.data = to_value(&undo);
        Ok(p)
    }

    pub(super) fn execute_untrash(&self, cx: &Cx, undo: &Preview) -> RequestResult {
        let d = trash_data(&undo.data)?;
        let (from, to) = (
            Path::new(&d.from),
            Path::new(d.to.as_deref().unwrap_or_default()),
        );
        let (folder, name) = split(from)?;
        let what = self.shown(&d.from);
        let dir = self.open_dir(folder).map_err(|e| match e.code {
            ErrorCode::NotFound => error(
                ErrorCode::NotFound,
                format!("{what} 原来所在的文件夹不见了，没有放回；它可能还在回收站里"),
            ),
            _ => e,
        })?;
        let found = (self.find_thrown(&d)).map_err(|e| {
            let m = format!("打不开回收站，{what} 没有放回；可以打开回收站，自己还原它");
            RequestError::new(e.code, format!("{m}（{}）", e.message))
        })?;
        let Some((bin, it)) = found else {
            return Err(error(
                ErrorCode::NotFound,
                format!("回收站里已经没有 {what} 了：可能清空过回收站，或有人把它拿出来了"),
            ));
        };
        let as_name = split(to)?.1;
        let (place, it) = (text(folder)?, (fingerprint(&it), stat_id(&it)));
        // 撤销放回来的，对谁都不算新文件
        (cx.core
            .note_placed(&place, &it.0, "", cx.request_id, cx.depth))
        .map_err(RequestError::failed)?;
        apply_step();
        moment("restoring");
        rename_new(&bin.files, as_name, &dir, name).map_err(|e| {
            let _ = cx.core.forget_placed(&place, &it.0);
            match e {
                Errno::EXIST => error(
                    ErrorCode::AlreadyExists,
                    format!("{what} 原来的位置上已经有别的了，没有放回；它还在回收站里"),
                ),
                e => io_error("从回收站放回", from, e),
            }
        })?;
        apply_step();
        if self
            .stat(&dir, name, from)
            .is_ok_and(|s| stat_id(&s) != it.1)
        {
            let _ = rename_new(&dir, name, &bin.files, as_name);
            let m = format!("回收站里的 {what} 刚刚被换成了别的文件，没有放回");
            return Err(changed(m));
        }
        drop_info(&bin, as_name, &d);
        synced(&dir);
        synced(&bin.files);
        Ok(to_value(&restored()))
    }

    /// 崩溃后看移走、放回做到了哪一步。文件不是在原处，就是在回收站里。
    pub(super) fn reconcile_trash(&self, data: &Value) -> Reconciled {
        let Ok(d) = trash_data(data) else {
            return Reconciled::Unknown;
        };
        let from = Path::new(&d.from);
        let back = split(from).ok().and_then(|(dir, name)| {
            let dir = self.open_dir(dir).ok()?;
            there(&dir, name).ok()
        });
        // 看不了原来的文件夹：说不清
        let Some(back) = back else {
            return Reconciled::Unknown;
        };
        let like = |s: &Stat| {
            let now = fingerprint(s);
            now.ino == d.file.ino || (now.size, now.mtime_ns) == (d.file.size, d.file.mtime_ns)
        };
        let back = back.filter(like);
        let done = |yes: bool| match yes {
            true if d.undo => Reconciled::Succeeded(to_value(&restored())),
            true => Reconciled::Succeeded(reply(&d)),
            false => Reconciled::NotExecuted,
        };
        let Some(to) = d.to.as_deref().map(Path::new) else {
            // 由系统的接口移的，还没来得及记下移到了哪里
            return match back {
                Some(_) => Reconciled::NotExecuted,
                None => Reconciled::Unknown,
            };
        };
        let (Ok(found), Ok((_, name))) = (self.find_thrown(&d), split(to)) else {
            return Reconciled::Unknown;
        };
        match (back, found) {
            // 没有“不覆盖地改名”的文件系统上，中途是两个名字一个文件：留原处的
            (Some(b), Some((bin, s))) if stat_id(&b) == stat_id(&s) => {
                if rustix::fs::unlinkat(&bin.files, name, AtFlags::empty()).is_err() {
                    return Reconciled::Unknown;
                }
                drop_info(&bin, name, &d);
                done(d.undo)
            }
            (_, Some(_)) => done(!d.undo),
            (Some(_), None) => {
                // 说明写好了、文件还没移，或文件放回了、说明还没去掉
                if let Ok(bin) = self.bin_of(&d)
                    && matches!(there(&bin.files, name), Ok(None))
                {
                    drop_info(&bin, name, &d);
                }
                done(d.undo)
            }
            (None, None) => Reconciled::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_follows_the_specification() {
        assert_eq!(
            escaped("/家/a b%.txt~"),
            "/%E5%AE%B6/a%20b%25.txt~",
            "照 URL 的写法，斜线不变"
        );
        let info = info_for("照片/1.jpg", 1_700_000_000_000);
        let lines: Vec<_> = info.lines().collect();
        assert_eq!(
            lines[..2],
            ["[Trash Info]", "Path=%E7%85%A7%E7%89%87/1.jpg"]
        );
        let date = lines[2].strip_prefix("DeletionDate=").unwrap();
        assert!(
            chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%dT%H:%M:%S").is_ok(),
            "{date}"
        );
    }

    #[test]
    fn another_name_keeps_the_ending_and_is_short_enough() {
        assert_eq!(name_for("a.txt", false).unwrap(), "a.txt");
        let other = name_for("a.txt", true).unwrap();
        assert!(other.starts_with("a.") && other.ends_with(".txt") && other != "a.txt");
        assert_ne!(other, name_for("a.txt", true).unwrap());
        let long = format!("{}.txt", "长".repeat(83));
        assert_eq!(long.len(), 253);
        let short = name_for(&long, false).unwrap();
        assert!(short.len() + ".trashinfo".len() <= 255 && short.ends_with(".txt"));
        assert!(name_for(".bashrc", true).unwrap().starts_with(".bashrc."));
    }

    /// 真的放进这台 Mac 的废纸篓，再拿回来。只在 GitHub 的一次性机器上跑（`mac.yml` 指名运行），
    /// 平时的 `cargo test` 不跑，免得碰用户的废纸篓。
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "会用到真的废纸篓"]
    fn the_real_trash_on_a_mac_can_give_it_back() {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_some(),
            "只在 GitHub 的机器上跑"
        );
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("wishledger 测试.txt");
        std::fs::write(&from, "内容").unwrap();
        let to = throw_on_mac(&from).unwrap().expect("系统说得出放在哪里");
        assert!(!from.exists());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "内容");
        std::fs::rename(&to, &from).unwrap();
        assert!(throw_on_mac(&dir.path().join("没有这个")).is_err());
    }
}
