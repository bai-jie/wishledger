//! `fs/main` 的另一部分：复制文件，可以到另一个磁盘（U 盘、网络盘）上。
//!
//! 先在目标文件夹里用临时名字写，写完、落盘，再用不覆盖的改名换成正式的名字，所以不管在哪里
//! 断了，都没有半个文件叫那个名字。临时名字在写之前先记进 `unfinished_copies`：做到一半磁盘
//! 拔掉了、系统崩溃了，等那个磁盘回来再删（`Core::clear_unfinished`）。
//!
//! 撤销是删掉那份副本，只在它和原来的文件现在还一模一样时做（`check_same`），
//! 所以不会删掉仅剩的一份。

use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{File, FileTimes},
    io::{self, Read, Write},
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rusqlite::{OptionalExtension, Transaction, params};
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, Stat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Cx, Reconciled,
    changes::{TEMP, attributes, hex},
    disk::rename_new,
    fs::{
        Fingerprint, FsActor, error, file_type, fingerprint, io_error, parent, plan_places, split,
        text,
    },
    save::check_move,
};
use crate::{
    capability::{COPY, FsCopyArgs, FsCopyReply, FsRestoreReply, to_value},
    core::{Core, apply_step, moment},
    ledger::DbResult,
    text::size,
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 边复制边看要不要停，多久一次。
pub(super) const LOOK: Duration = Duration::from_millis(300);
/// 写了这么多就等它真的写进磁盘：进度才是真的，说停也才停得下来。
const FLUSH: u64 = if cfg!(test) { 1 << 20 } else { 64 << 20 };
/// 没写完的临时文件多久找一次、最多记多久。
const AGAIN: Duration = Duration::from_secs(60);
const FORGET_MS: i64 = 90 * 86_400_000;

/// 比 `Fingerprint` 多看状态改变的时间：改了内容又把修改时间改回去的也认得出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Stamp {
    #[serde(flatten)]
    pub file: Fingerprint,
    pub ctime_ns: i64,
}

#[allow(clippy::unnecessary_cast)] // 各平台的字段类型不同
pub(super) fn stamp(s: &Stat) -> Stamp {
    Stamp {
        file: fingerprint(s),
        ctime_ns: (s.st_ctime as i64)
            .saturating_mul(1_000_000_000)
            .saturating_add(s.st_ctime_nsec as i64),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopyData {
    from: String,
    to: String,
    /// 目标路径上预计要新建的文件夹
    create_dirs: Vec<String>,
    /// 写的时候用的名字，和 `to` 在同一个文件夹。撤销时副本先改成这个名字再删
    temp: String,
    /// 原来的文件
    file: Stamp,
    /// 写好的副本；还没写完时没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy: Option<Stamp>,
    /// 这是撤销
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    undo: bool,
}

fn copy_data(v: &Value) -> RequestResult<CopyData> {
    serde_json::from_value(v.clone()).map_err(RequestError::failed)
}

/// 别的机器上的 wishledger 可能也在往同一个网络盘写，所以名字要随机。
pub(super) fn temp_name() -> RequestResult<String> {
    let mut b = [0; 16];
    getrandom::fill(&mut b).map_err(RequestError::failed)?;
    Ok(format!("{TEMP}{}", hex(&b)))
}

pub(super) fn changed(m: impl Into<String>) -> RequestError {
    error(ErrorCode::Changed, m)
}

pub(super) fn errno(e: &io::Error) -> Errno {
    Errno::from_io_error(e).unwrap_or(Errno::IO)
}

/// 往目标写的时候出的错。
fn write_error(to: &Path, e: Errno) -> RequestError {
    let p = to.display();
    match e {
        Errno::NOSPC | Errno::DQUOT => error(
            ErrorCode::LimitExceeded,
            format!("放不下：{p} 所在的磁盘满了"),
        ),
        Errno::FBIG => error(
            ErrorCode::Unsupported,
            format!("复制：{p} 所在的磁盘放不下这么大的文件"),
        ),
        Errno::ROFS => error(
            ErrorCode::Failed,
            format!("复制：{p} 所在的磁盘是只读的，不能往里写"),
        ),
        e => io_error("复制", to, e),
    }
}

pub(super) fn stat_of(f: &File, path: &Path) -> RequestResult<Stamp> {
    rustix::fs::fstat(f)
        .map(|s| stamp(&s))
        .map_err(|e| io_error("读取", path, e))
}

/// 不再做下去的原因：系统要退出，用户点了停止，应用停用了，权限收紧了。
pub(super) fn going_on(cx: &Cx) -> RequestResult<()> {
    if let Some(why) = cx.core.closing_reason() {
        return Err(RequestError::failed(why));
    }
    match (cx.cancelled)() {
        Some(why) => Err(error(ErrorCode::Denied, why)),
        None => Ok(()),
    }
}

/// 让文件夹里的改动落盘。返回假：磁盘多半断开了。不支持这样做的文件系统不算。
pub(super) fn synced(dir: &OwnedFd) -> bool {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let r = rustix::fs::openat(dir, ".", flags, Mode::empty()).and_then(rustix::fs::fsync);
    !matches!(
        r,
        Err(Errno::IO | Errno::NODEV | Errno::NXIO | Errno::STALE | Errno::NOTCONN | Errno::NOENT)
    )
}

/// 建一个新文件来写；那里有东西就失败。
pub(super) fn create(dir: &OwnedFd, name: &OsStr, mode: Mode) -> Result<File, Errno> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name, flags, mode).map(File::from)
}

/// 同一个文件系统上两份共用一块地方：马上完成，也不占空间。做不到时什么也不留下。
#[cfg(any(target_os = "linux", target_os = "android"))]
fn clone_file(source: &File, dir: &OwnedFd, name: &OsStr, mode: Mode) -> Option<File> {
    let file = create(dir, name, mode).ok()?;
    match rustix::fs::ioctl_ficlone(&file, source) {
        Ok(()) => Some(file),
        Err(_) => {
            let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
            None
        }
    }
}
// Mac 的 APFS（没有在真的 Mac 上试过）
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn clone_file(source: &File, dir: &OwnedFd, name: &OsStr, mode: Mode) -> Option<File> {
    rustix::fs::fclonefileat(source, dir, name, rustix::fs::CloneFlags::empty()).ok()?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = rustix::fs::openat(dir, name, flags, Mode::empty())
        .and_then(|f| rustix::fs::fchmod(&f, mode).map(|_| File::from(f)));
    if file.is_err() {
        let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
    }
    file.ok()
}

/// 标签、来源等扩展属性尽量带上；很多磁盘放不了，带不上不算失败。
/// Mac 上“从网上下载的”标记不同：少了它，打开时系统就不再问，所以带不上就返回假。
fn carry_attributes(from: &File, to: &File) -> bool {
    let mac = cfg!(target_os = "macos");
    let Ok(names) = attributes(from) else {
        return !mac;
    };
    let mut buf = vec![0u8; 64 << 10];
    (names.iter().filter(|n| mac || n.starts_with(b"user."))).all(|name| {
        let r = rustix::fs::fgetxattr(from, &name[..], &mut buf[..]).and_then(|n| {
            rustix::fs::fsetxattr(to, &name[..], &buf[..n], rustix::fs::XattrFlags::empty())
        });
        r.is_ok() || name != b"com.apple.quarantine"
    })
}

/// 两个文件的内容一不一样。
fn same_bytes(a: &File, b: &File, stop: &dyn Fn() -> RequestResult<()>) -> RequestResult<bool> {
    let (mut a, mut b) = (a, b);
    let (mut x, mut y) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        stop()?;
        let wrong = |e| RequestError::failed(format!("比较内容时出错：{e}"));
        let n = read_full(&mut a, &mut x).map_err(wrong)?;
        let m = read_full(&mut b, &mut y).map_err(wrong)?;
        if x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// 读满，除非到了结尾。
fn read_full(f: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(got) => n += got,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn reply(d: &CopyData, created_dirs: Vec<String>) -> FsCopyReply {
    FsCopyReply {
        to: d.to.clone(),
        size: d.file.file.size,
        modified_ms: d.file.file.mtime_ns.div_euclid(1_000_000),
        created_dirs,
    }
}

/// 撤销做好了。
pub(super) fn restored() -> FsRestoreReply {
    FsRestoreReply {
        restored: 1,
        skipped: vec![],
    }
}

impl FsActor {
    pub(super) fn preview_copy(&self, cx: &Cx, args: &FsCopyArgs) -> Preview {
        let summary = format!("把 {} 复制到 {}", args.from, args.to);
        let mut resources = vec![];
        match self.plan_copy(cx, args, &mut resources) {
            Ok(d) => {
                let behavior = format!("{COPY} {} → {}", parent(&d.from), parent(&d.to));
                let reply = reply(&d, d.create_dirs.clone());
                let mut p = Preview::ok(summary, behavior, to_value(&reply));
                p.check = json!({"from": d.from, "to": d.to, "file": d.file.file});
                p.data = to_value(&d);
                p
            }
            Err(e) => Preview::failed(summary, e),
        }
        .resources(resources)
    }

    fn plan_copy(
        &self,
        cx: &Cx,
        args: &FsCopyArgs,
        resources: &mut Vec<Resource>,
    ) -> RequestResult<CopyData> {
        // 先填好两个资源，保证失败时审批看到的也是完整的
        let (from, to) = (
            self.one_end(&args.from, resources),
            self.one_end(&args.to, resources),
        );
        let ((from, from_missing), (to, to_missing)) = (from?, to?);
        check_move(&from, &to)?;
        if from == to {
            return Err(error(ErrorCode::InvalidArgs, "原路径和目标路径相同"));
        }
        self.check_chosen_exists(cx, COPY, &from)?;
        self.check_chosen_exists(cx, COPY, &to)?;
        self.check_connected(cx, &to)?;
        let (_, stat) = self.source(cx.overlay, "复制", &from, from_missing)?;
        if file_type(&stat) != FileType::RegularFile {
            return Err(error(
                ErrorCode::Unsupported,
                format!("{} 不是普通文件，只能复制文件", from.display()),
            ));
        }
        let (dir, create_dirs) = self.vacant(cx.overlay, "复制", &to, to_missing)?;
        let file = stamp(&stat);
        let bytes = file.file.size;
        let limits = cx.core.limits();
        let too_much = |m: String| Err(error(ErrorCode::LimitExceeded, m));
        if bytes > limits.copy_file_bytes {
            return too_much(format!(
                "{} 有 {}，一个文件最多复制 {}",
                from.display(),
                size(bytes),
                size(limits.copy_file_bytes)
            ));
        }
        if cx.files.copied.load(Ordering::Relaxed) + bytes > limits.copy_run_bytes {
            return too_much(format!(
                "这次运行复制的加起来超过 {}，剩下的下次再复制",
                size(limits.copy_run_bytes)
            ));
        }
        let format = self.disks.format(dir.as_fd());
        let names = std::iter::once(&to).map(PathBuf::as_path);
        for p in names.chain(create_dirs.iter().map(Path::new)) {
            if let Some(why) = format.refuses(p.file_name().unwrap_or_default(), bytes) {
                let m = format!("不能复制到 {}：{why}", p.display());
                return Err(error(ErrorCode::Unsupported, m));
            }
        }
        // 在同一个磁盘上可能克隆，不占地方；真的要写时会再看
        let on = rustix::fs::fstat(&dir).map_err(|e| io_error("读取", &to, e))?;
        if !self.disks.clones() || on.st_dev != stat.st_dev {
            let more = cx.files.planned.lock().unwrap();
            let more = more.get(&device(&on)).copied().unwrap_or(0);
            self.check_room(&dir, &to, bytes.saturating_add(more))?;
        }
        Ok(CopyData {
            from: text(&from)?,
            to: text(&to)?,
            create_dirs,
            temp: temp_name()?,
            file,
            copy: None,
            undo: false,
        })
    }

    /// 放得下吗：不要写满，要给别的程序留一点。
    fn check_room(&self, dir: &OwnedFd, to: &Path, bytes: u64) -> RequestResult<()> {
        let space =
            (self.disks.space(dir.as_fd())).map_err(|e| io_error("查看剩余空间", to, errno(&e)))?;
        // 有的网络盘说不出有多大
        if space.total == 0 || space.short_of(bytes) == 0 {
            return Ok(());
        }
        Err(error(
            ErrorCode::LimitExceeded,
            format!(
                "放不下：还要写 {}，{} 所在的磁盘只剩 {}，还要留 {} 给别的用，差 {}",
                size(bytes),
                parent(&to.to_string_lossy()),
                size(space.free),
                size(space.keep()),
                size(space.short_of(bytes)),
            ),
        ))
    }

    /// 以前往这里复制时它在另一个磁盘上，现在只剩下空的文件夹：磁盘没有接上，不能写进这台机器里。
    fn check_connected(&self, cx: &Cx, to: &Path) -> RequestResult<()> {
        for folder in self.chosen_around(cx, COPY, to) {
            let was = cx.core.disk_of(cx.app_id, &folder.to_string_lossy());
            if let Some(was) = was.map_err(RequestError::failed)?
                && let Ok(now) = self.disks.top(&folder)
                && Path::new(&was) != now
                && Path::new(&was).starts_with(&now)
            {
                return Err(error(
                    ErrorCode::NotFound,
                    format!("打开目录：{} 所在的磁盘没有接上", folder.display()),
                ));
            }
        }
        Ok(())
    }

    /// 预演里算是复制过了。
    pub(super) fn planned_copy(&self, cx: &Cx, preview: &Preview) {
        let Ok(d) = copy_data(&preview.data) else {
            return;
        };
        plan_places(cx.overlay, None, Some(&d.to));
        let bytes = d.file.file.size;
        cx.files.copied.fetch_add(bytes, Ordering::Relaxed);
        let near = (Path::new(&d.to).ancestors()).find_map(|p| rustix::fs::stat(p).ok());
        if let Some(s) = near {
            let mut all = cx.files.planned.lock().unwrap();
            *all.entry(device(&s)).or_default() += bytes;
        }
    }

    pub(super) fn execute_copy(&self, cx: &Cx, approved: &Preview) -> RequestResult {
        let mut d = copy_data(&approved.data)?;
        let (from, to) = (PathBuf::from(&d.from), PathBuf::from(&d.to));
        let (dir, name) = split(&from)?;
        let source = self.open_file(&self.open_dir(dir)?, name, &from)?;
        let now = stat_of(&source, &from)?;
        if now.file != d.file.file {
            let m = format!("{} 已被改过或换成了别的文件", from.display());
            return Err(changed(m));
        }
        d.file = now;
        let mut created = vec![];
        let r = self
            .open_or_create(split(&to)?.0, &d.create_dirs, &mut created)
            .and_then(|dir| self.copy_into(cx, &mut d, &source, &dir));
        if let Err(e) = r {
            self.remove_empty_dirs(&created);
            return Err(e);
        }
        cx.files.copies.fetch_add(1, Ordering::Relaxed);
        (cx.files.copied).fetch_add(d.file.file.size, Ordering::Relaxed);
        for folder in self.chosen_around(cx, COPY, &to) {
            if let Ok(top) = self.disks.top(&folder) {
                (cx.core)
                    .note_disk(cx.app_id, &text(&folder)?, &text(&top)?)
                    .map_err(RequestError::failed)?;
            }
        }
        Ok(to_value(&reply(&d, created)))
    }

    /// 在 `dir`（目标所在的文件夹）里写好，再换成正式的名字。没有做成就不留下东西。
    fn copy_into(
        &self,
        cx: &Cx,
        d: &mut CopyData,
        source: &File,
        dir: &OwnedFd,
    ) -> RequestResult<()> {
        let to = PathBuf::from(&d.to);
        let (folder, name) = split(&to)?;
        let place = text(folder)?;
        let temp = folder.join(&d.temp);
        let writing = (cx.core.start_unfinished(&temp)).map_err(RequestError::failed)?;
        let now = cx.core.progress.filing(
            (cx.run_id, cx.files),
            cx.app_id,
            COPY,
            (&d.from, d.file.file.size),
        );
        let r = self.write_copy(cx, d, source, dir, &now.done);
        now.end();
        let r = r.and_then(|copy| {
            d.copy = Some(copy.clone());
            (cx.record_data)(&to_value(d))?;
            // 先记下是谁放的：看着这个文件夹的应用由此知道它不是外面来的
            cx.core
                .note_placed(&place, &copy.file, cx.app_id, cx.request_id, cx.depth)
                .map_err(RequestError::failed)?;
            apply_step();
            moment("placing");
            rename_new(dir, d.temp.as_ref(), dir, name).map_err(|e| {
                let _ = cx.core.forget_placed(&place, &copy.file);
                write_error(&to, e)
            })
        });
        match r {
            Ok(()) => {
                apply_step();
                if !synced(dir) {
                    // 临时的名字还记着：磁盘回来以后，没有换成正式名字的会删掉
                    return Err(RequestError::failed(format!(
                        "复制到 {} 之后，磁盘没有回答，可能断开了；接好以后看看那里有没有",
                        to.display()
                    )));
                }
                writing.done().map_err(RequestError::failed)?;
                // 改名也会动状态时间，记下最后的样子，撤销时就不用再比内容
                if let Ok(s) = self.stat(dir, name, &to) {
                    d.copy = Some(stamp(&s));
                    (cx.record_data)(&to_value(d))?;
                }
                Ok(())
            }
            Err(e) => {
                if self.drop_temp(dir, d.temp.as_ref()) {
                    writing.done().map_err(RequestError::failed)?;
                }
                Err(e)
            }
        }
    }

    /// 写成临时文件并落盘，返回它写好时的样子。
    fn write_copy(
        &self,
        cx: &Cx,
        d: &CopyData,
        source: &File,
        dir: &OwnedFd,
        done: &AtomicU64,
    ) -> RequestResult<Stamp> {
        let (from, to, temp) = (Path::new(&d.from), Path::new(&d.to), OsStr::new(&d.temp));
        let bytes = d.file.file.size;
        let about = rustix::fs::fstat(source).map_err(|e| io_error("读取", from, e))?;
        // 不带 setuid 之类的
        let mode = Mode::from_raw_mode(about.st_mode & 0o777);
        let cloned = (self.disks.clones()).then(|| clone_file(source, dir, temp, mode));
        let file = match cloned.flatten() {
            Some(f) => {
                apply_step();
                f
            }
            None => {
                self.check_room(dir, to, bytes)?;
                let f = create(dir, temp, mode).map_err(|e| write_error(to, e))?;
                apply_step();
                self.pour(cx, (source, from), (&f, to), dir, bytes, done)?;
                f
            }
        };
        done.store(bytes, Ordering::Relaxed);
        moment("copied");
        // 有人边改边让我们复制：可能一半新一半旧
        if stat_of(source, from)? != d.file {
            let m = format!("{} 在复制的时候变了，没有复制", from.display());
            return Err(changed(m));
        }
        if !carry_attributes(source, &file) {
            return Err(error(
                ErrorCode::Unsupported,
                format!(
                    "{} 是从网上下载的，{} 所在的磁盘记不下这个标记，没有复制",
                    from.display(),
                    to.display()
                ),
            ));
        }
        // 有的网络盘不让改时间；不影响内容
        if let Ok(t) = source.metadata().and_then(|m| m.modified()) {
            let _ = file.set_times(FileTimes::new().set_modified(t));
        }
        (file.sync_all()).map_err(|e| write_error(to, errno(&e)))?;
        let copy = stat_of(&file, to)?;
        if copy.file.size != bytes {
            return Err(RequestError::failed(format!(
                "复制到 {} 的大小不对，没有留下",
                to.display()
            )));
        }
        apply_step();
        Ok(copy)
    }

    fn pour(
        &self,
        cx: &Cx,
        (mut source, from): (&File, &Path),
        (mut file, to): (&File, &Path),
        dir: &OwnedFd,
        bytes: u64,
        done: &AtomicU64,
    ) -> RequestResult<()> {
        let mut buf = vec![0; 1 << 20];
        let (mut n, mut flushed) = (0, 0);
        let mut looked = Instant::now();
        loop {
            if looked.elapsed() >= LOOK {
                going_on(cx)?;
                looked = Instant::now();
            }
            moment("copying");
            let got = match source.read(&mut buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => r.map_err(|e| io_error("读取", from, errno(&e)))?,
            };
            n += got as u64;
            // 变大了：不用再写，后面会说它变了
            if got == 0 || n > bytes {
                break;
            }
            let wrong = |e| write_error(to, errno(&e));
            file.write_all(&buf[..got]).map_err(wrong)?;
            done.store(n, Ordering::Relaxed);
            if n - flushed >= FLUSH {
                file.sync_data().map_err(wrong)?;
                flushed = n;
                // 别的程序也在往这里写
                self.check_room(dir, to, bytes - n)?;
            }
        }
        match n == bytes {
            true => Ok(()),
            false => Err(changed(format!(
                "{} 在复制的时候变了，没有复制",
                from.display()
            ))),
        }
    }

    /// 删掉没写完的。返回真：确实没有了。
    fn drop_temp(&self, dir: &OwnedFd, temp: &OsStr) -> bool {
        let r = rustix::fs::unlinkat(dir, temp, AtFlags::empty());
        matches!(r, Ok(()) | Err(Errno::NOENT)) && synced(dir)
    }

    /// 以前没写完、留在磁盘上的。返回真：找到并删掉了。
    fn drop_unfinished(&self, path: &Path) -> bool {
        let ours = |n: &OsStr| n.to_string_lossy().starts_with(TEMP);
        let Some((folder, name)) = split(path).ok().filter(|(_, n)| ours(n)) else {
            return false;
        };
        self.open_dir(folder).is_ok_and(|dir| {
            rustix::fs::unlinkat(&dir, name, AtFlags::empty()).is_ok() && synced(&dir)
        })
    }

    pub(super) fn preview_uncopy(&self, done: &Value) -> RequestResult<Preview> {
        let d = copy_data(done)?;
        if d.copy.is_none() {
            return Err(RequestError::failed("当时没有复制完"));
        }
        let undo = CopyData {
            temp: temp_name()?,
            undo: true,
            ..d
        };
        let what = format!("删掉复制出来的 {}", self.shown(&undo.to));
        let mut p = Preview::ok(what, "", Value::Null);
        p.resources = vec![Resource::Path(undo.to.clone())];
        p.data = to_value(&undo);
        Ok(p)
    }

    /// 副本和原来的文件现在还一模一样，才能删：有一边变过、不在了，它可能就是仅剩的一份。
    fn check_same(&self, cx: &Cx, d: &CopyData, copy: &File, now: &Stamp) -> RequestResult<()> {
        let from = Path::new(&d.from);
        let keep = |why: &str| changed(format!("{why}，{} 没有删", self.shown(&d.to)));
        let (dir, name) = split(from)?;
        let source = (self.open_dir(dir))
            .and_then(|dir| self.open_file(&dir, name, from))
            .map_err(|e| match e.code {
                ErrorCode::NotFound => keep("原来的文件已经不在，这可能是仅剩的一份"),
                _ => keep(&format!("看不了原来的文件（{}）", e.message)),
            })?;
        let was = stat_of(&source, from)?;
        // 刚复制好时记下的样子，两边都没有变
        if d.copy.as_ref() == Some(now) && was == d.file {
            return Ok(());
        }
        // U 盘重新接上以后编号会变，时间也可能差一点；也可能真的改过：看内容
        let stop = || going_on(cx);
        let same = was.file.size == now.file.size && same_bytes(&source, copy, &stop)?;
        let to = Path::new(&d.to);
        if !same || stat_of(&source, from)? != was || stat_of(copy, to)? != *now {
            return Err(keep("它和原来的文件已经不一样，后来有一边改过"));
        }
        Ok(())
    }

    pub(super) fn execute_uncopy(&self, cx: &Cx, undo: &Preview) -> RequestResult {
        let d = copy_data(&undo.data)?;
        let to = Path::new(&d.to);
        let (folder, name) = split(to)?;
        let temp = OsStr::new(&d.temp);
        let dir = self.open_dir(folder)?;
        let file = self.open_file(&dir, name, to)?;
        let now = stat_of(&file, to)?;
        self.check_same(cx, &d, &file, &now)?;
        apply_step();
        moment("deleting");
        // 先改成临时的名字，认准了再删：看完之后别人换上来的不能删掉
        rename_new(&dir, name, &dir, temp).map_err(|e| io_error("删除", to, e))?;
        apply_step();
        let it = rustix::fs::statat(&dir, temp, AtFlags::SYMLINK_NOFOLLOW);
        let gone = match it.map(|s| fingerprint(&s) == now.file) {
            Ok(true) => rustix::fs::unlinkat(&dir, temp, AtFlags::empty())
                .map_err(|e| io_error("删除", to, e)),
            _ => Err(changed(format!(
                "{} 刚刚被换成了别的文件，没有删",
                self.shown(&d.to)
            ))),
        };
        if let Err(e) = gone {
            rename_new(&dir, temp, &dir, name).map_err(|_| {
                let at = folder.join(temp);
                changed(format!("{}；它现在叫 {}", e.message, at.display()))
            })?;
            return Err(e);
        }
        apply_step();
        synced(&dir);
        Ok(to_value(&restored()))
    }

    /// 崩溃后看复制、撤销复制做到了哪一步，收拾没做完的。
    pub(super) fn reconcile_copy(&self, cx: &Cx, data: &Value) -> Reconciled {
        let Ok(d) = copy_data(data) else {
            return Reconciled::Unknown;
        };
        let (to, temp) = (Path::new(&d.to), OsStr::new(&d.temp));
        let Ok((folder, name)) = split(to) else {
            return Reconciled::Unknown;
        };
        let Ok(dir) = self.open_dir(folder) else {
            // 磁盘没有接上，或文件夹还没建。没写完的一定还没有正式的名字，留下的等磁盘回来再删
            if d.copy.is_none() {
                self.remove_empty_dirs(&d.create_dirs);
                return Reconciled::NotExecuted;
            }
            return Reconciled::Unknown;
        };
        let at = |n: &OsStr| {
            let s = rustix::fs::statat(&dir, n, AtFlags::SYMLINK_NOFOLLOW).ok()?;
            Some(fingerprint(&s))
        };
        let (half, there) = (at(temp), at(name));
        // 没有“不覆盖地改名”的文件系统上，中途是两个名字一个文件
        let both = half.is_some() && half == there;
        if d.undo {
            return match (&half, &there) {
                (None, None) => Reconciled::Succeeded(to_value(&restored())),
                (None, Some(_)) => Reconciled::NotExecuted,
                (Some(_), Some(_)) if both && self.drop_temp(&dir, temp) => Reconciled::NotExecuted,
                // 正要删时停下的：放回去，要删再撤销一次
                (Some(_), None) if rename_new(&dir, temp, &dir, name).is_ok() => {
                    synced(&dir);
                    Reconciled::NotExecuted
                }
                _ => Reconciled::Unknown,
            };
        }
        let forget = || {
            let _ = cx.core.forget_unfinished(&folder.join(temp));
        };
        // 编号在有的磁盘上重新接上后会变，所以不看
        let ours = |f: &Fingerprint| {
            (d.copy.as_ref())
                .is_some_and(|c| f.size == c.file.size && f.mtime_ns == c.file.mtime_ns)
        };
        if half.is_some() && !both {
            if self.drop_temp(&dir, temp) {
                forget();
            }
            self.remove_empty_dirs(&d.create_dirs);
            return Reconciled::NotExecuted;
        }
        match there {
            Some(f) if ours(&f) => {
                if self.drop_temp(&dir, temp) {
                    forget();
                }
                // 目录是谁建的已无法确定，按预计的算；撤销时只删空目录
                Reconciled::Succeeded(to_value(&reply(&d, d.create_dirs.clone())))
            }
            // 临时的也看不到：可能还没建，也可能磁盘没有接上，所以还记着它
            _ if d.copy.is_none() => {
                self.remove_empty_dirs(&d.create_dirs);
                Reconciled::NotExecuted
            }
            _ => Reconciled::Unknown,
        }
    }
}

#[allow(clippy::unnecessary_cast)]
fn device(s: &Stat) -> u64 {
    s.st_dev as u64
}

/// 正在写的临时文件，和上次找没写完的是什么时候。
#[derive(Default)]
pub(crate) struct Unfinished {
    active: Mutex<HashSet<PathBuf>>,
    looked: Mutex<Option<Instant>>,
}

#[cfg(test)]
impl Unfinished {
    /// 不等到下一次。
    pub fn look_again(&self) {
        *self.looked.lock().unwrap() = None;
    }
}

/// 拿着它的时候，这个临时文件正在写，不能当成没写完的删掉。
struct Writing<'a> {
    core: &'a Core,
    path: PathBuf,
}

impl Writing<'_> {
    /// 没有留下临时文件，不用再记着。
    fn done(self) -> DbResult<()> {
        self.core.forget_unfinished(&self.path)
    }
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        let active = &self.core.unfinished.active;
        (active.lock().unwrap_or_else(|e| e.into_inner())).remove(&self.path);
    }
}

impl Core {
    /// 要写临时文件了：先记下来，再写。
    fn start_unfinished(&self, path: &Path) -> DbResult<Writing<'_>> {
        let w = Writing {
            core: self,
            path: path.into(),
        };
        (self.unfinished.active.lock().unwrap()).insert(path.into());
        let now = self.steady_now()?;
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO unfinished_copies(path, time) VALUES(?1, ?2)",
                params![path.to_string_lossy(), now],
            )
        })?;
        Ok(w)
    }

    fn forget_unfinished(&self, path: &Path) -> DbResult<()> {
        self.store.tx(|tx| {
            let sql = "DELETE FROM unfinished_copies WHERE path = ?1";
            tx.execute(sql, [path.to_string_lossy()]).map(|_| ())
        })
    }

    /// 以前没写完、当时没能删掉的临时文件，现在找得到就删掉。找不到的可能是磁盘还没有接上，
    /// 留着以后再找。常驻进程在看新文件的线程里调用：断开的网络盘会卡很久。
    pub(crate) fn clear_unfinished(&self) -> DbResult<()> {
        {
            let mut looked = self.unfinished.looked.lock().unwrap();
            if looked.is_some_and(|t| t.elapsed() < AGAIN) {
                return Ok(());
            }
            *looked = Some(Instant::now());
        }
        let all: Vec<(String, i64)> = self.store.tx(|tx| {
            tx.prepare_cached("SELECT path, time FROM unfinished_copies ORDER BY time")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })?;
        for (path, time) in all {
            let path = Path::new(&path);
            if self.unfinished.active.lock().unwrap().contains(path) {
                continue;
            }
            if self.files.drop_unfinished(path) || self.steady_now()? - time > FORGET_MS {
                self.forget_unfinished(path)?;
            }
        }
        Ok(())
    }

    /// 上次往这个选定的文件夹里复制时，它所在的磁盘最上一层在哪里。
    fn disk_of(&self, app: &str, folder: &str) -> DbResult<Option<String>> {
        self.store.tx(|tx| {
            tx.prepare_cached("SELECT top FROM copied_to WHERE app = ?1 AND folder = ?2")?
                .query_row([app, folder], |r| r.get(0))
                .optional()
        })
    }

    fn note_disk(&self, app: &str, folder: &str, top: &str) -> DbResult<()> {
        if self.disk_of(app, folder)?.as_deref() == Some(top) {
            return Ok(());
        }
        self.store.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO copied_to(app, folder, top) VALUES(?1, ?2, ?3)",
                [app, folder, top],
            )
            .map(|_| ())
        })
    }
}

/// 重新启用、换了设置：文件夹现在在哪个磁盘上，以那时为准。
pub(crate) fn forget_disks(tx: &Transaction, app: &str) -> DbResult<()> {
    tx.execute("DELETE FROM copied_to WHERE app = ?1", [app])
        .map(|_| ())
}
