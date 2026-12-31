//! `fs/main`：文件。
//!
//! 路径先解析成不含符号链接的实际路径，审批看的是它；执行时从 `/` 逐级用
//! O_NOFOLLOW 打开，所以批准之后路径上任何一级被换成符号链接都会失败。

use std::{
    ffi::OsStr,
    io,
    os::fd::OwnedFd,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use rustix::{
    fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Stat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{BuiltinActor, Cx, Overlay, Reconciled, disk::Disks, save::check_move, trash::Bin};
use crate::{
    agent::is_system_dir,
    capability::{
        CHECKSUM, COPY, EntryType, FsEntry, FsListArgs, FsListReply, FsMoveArgs, FsMoveReply,
        SAVES, TRASH, file_content, parse, to_value,
    },
    core::{FileAccess, LoadedApp, SystemOptions},
    manifest::{Permissions, Scope, expand_home},
    picking,
    text::{is_invisible, same_name},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

#[derive(Clone)]
pub struct FsActor {
    pub home: PathBuf,
    /// 数据目录的 (设备, inode)：任何经过它的路径都拒绝
    pub data_dir: (u64, u64),
    pub access: FileAccess,
    pub(super) disks: Arc<dyn Disks>,
    pub(super) trash: Bin,
}

/// 认出“还是那个文件，而且没被改过”。不含设备号：btrfs、外接盘、网络盘重新挂载后会变。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Fingerprint {
    pub ino: u64,
    pub size: u64,
    pub mtime_ns: i64,
}

/// 一个目录里能列出的东西。
pub(crate) struct Listing {
    /// 列出之前目录的样子：再有变化就和它不同
    pub dir: Fingerprint,
    pub items: Vec<(FsEntry, Fingerprint)>,
    skipped: u32,
    hidden: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MoveData {
    from: String,
    to: String,
    /// 目标路径上预计要新建的目录
    create_dirs: Vec<String>,
    file: Fingerprint,
}

pub(super) fn error(code: ErrorCode, m: impl Into<String>) -> RequestError {
    RequestError::new(code, m)
}

pub(super) fn io_error(what: &str, path: &Path, e: Errno) -> RequestError {
    let p = path.display();
    match e {
        Errno::NOENT => error(ErrorCode::NotFound, format!("{what}：{p} 不存在")),
        Errno::EXIST => error(ErrorCode::AlreadyExists, format!("{what}：{p} 已存在")),
        Errno::LOOP | Errno::NOTDIR => error(
            ErrorCode::Changed,
            format!("{what}：{p} 不是目录，或路径上有一级变成了符号链接"),
        ),
        Errno::XDEV => error(
            ErrorCode::CrossDevice,
            format!("{what}：{p} 在另一个文件系统上，不支持跨文件系统移动"),
        ),
        Errno::INVAL | Errno::NOSYS | Errno::NOTSUP => error(
            ErrorCode::Unsupported,
            format!("{what}：{p} 所在的文件系统不支持“不覆盖地移动”"),
        ),
        e => error(
            ErrorCode::Failed,
            format!("{what}：{p}：{}", io::Error::from(e)),
        ),
    }
}

#[allow(clippy::unnecessary_cast)] // 各平台的字段类型不同
pub(super) fn stat_id(s: &Stat) -> (u64, u64) {
    (s.st_dev as u64, s.st_ino as u64)
}

#[allow(clippy::unnecessary_cast)]
pub(super) fn fingerprint(s: &Stat) -> Fingerprint {
    Fingerprint {
        ino: s.st_ino as u64,
        size: s.st_size as u64,
        mtime_ns: mtime_ns(s),
    }
}

#[allow(clippy::unnecessary_cast)]
pub(super) fn mtime_ns(s: &Stat) -> i64 {
    (s.st_mtime as i64)
        .saturating_mul(1_000_000_000)
        .saturating_add(s.st_mtime_nsec as i64)
}

pub(super) fn file_type(s: &Stat) -> FileType {
    FileType::from_raw_mode(s.st_mode)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) const WALK: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
// macOS 没有 O_PATH（未在 Mac 上验证）
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(super) const WALK: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// 把用户或应用写的路径变成绝对路径，不碰文件系统。
pub(super) fn absolute(path: &str, home: &Path) -> RequestResult<PathBuf> {
    let p = expand_home(path, home);
    if !p.is_absolute() || p.components().any(|c| c == Component::ParentDir) {
        return Err(error(
            ErrorCode::InvalidArgs,
            format!("路径 {path:?} 要写绝对路径或以 ~/ 开头，且不能含 .."),
        ));
    }
    if path.contains('\0') {
        return Err(error(ErrorCode::InvalidArgs, "路径里有空字符"));
    }
    // 重新拼一次，去掉多余的 `/` 和 `.`
    Ok(p.components().collect())
}

/// 解析符号链接；末尾不存在的部分原样保留。返回（实际路径，其中不存在的级数）。
pub(super) fn resolve(path: &Path) -> io::Result<(PathBuf, usize)> {
    let mut existing = path.to_path_buf();
    let mut missing = vec![];
    loop {
        match std::fs::symlink_metadata(&existing) {
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let Some(name) = existing.file_name() else {
                    return Err(e);
                };
                missing.push(name.to_os_string());
                existing.pop();
            }
            Err(e) => return Err(e),
        }
    }
    // 悬空的符号链接在这里报错
    let mut real = existing.canonicalize()?;
    let n = missing.len();
    real.extend(missing.into_iter().rev());
    Ok((real, n))
}

/// 这个路径会通到哪里。和 `resolve` 不同，解析不了（如符号链接指向不存在的位置）时也给出
/// 答案，让审批照样能判断；能打开的话两者相同。
pub(super) fn aimed(path: &str, home: &Path) -> PathBuf {
    let path = expand_home(path, home);
    if !path.is_absolute() {
        return path;
    }
    let mut left: Vec<_> = path.iter().rev().map(OsStr::to_os_string).collect();
    let mut at = PathBuf::new();
    let mut links = 0;
    while let Some(part) = left.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        // `/` 会让它从头开始
        at.push(part);
        if links < 40
            && let Ok(target) = std::fs::read_link(&at)
        {
            links += 1;
            at.pop();
            left.extend(target.iter().rev().map(OsStr::to_os_string));
        }
    }
    at
}

/// 权限范围和规则里的目录：展开 `~` 并解析符号链接，尽力而为。
pub fn resolve_scope(folder: &str, home: &Path) -> PathBuf {
    let p = expand_home(folder, home);
    resolve(&p).map(|r| r.0).unwrap_or(p)
}

/// 用户选定的文件夹。设置里存的就是选的时候的实际位置，所以不再解析符号链接。
pub fn chosen_place(folder: &str, home: &Path) -> PathBuf {
    expand_home(folder, &home.canonicalize().unwrap_or(home.into()))
}

/// 给用户看的位置：个人文件夹里的写成 `~/…`。`real` 是实际路径，不是有效的 UTF-8 时返回 None。
pub fn at_home(real: &Path, home: &Path) -> Option<String> {
    match real.strip_prefix(home.canonicalize().unwrap_or(home.into())) {
        Ok(rest) if rest.as_os_str().is_empty() => Some("~".into()),
        Ok(rest) => Some(format!("~/{}", rest.to_str()?)),
        Err(_) => real.to_str().map(str::to_string),
    }
}

/// 选定的文件夹后来被换成了指向别处的符号链接：现在通到哪里。
pub fn moved_to(folder: &str, home: &Path) -> Option<PathBuf> {
    let now = aimed(folder, home);
    (now != chosen_place(folder, home)).then_some(now)
}

pub(super) fn text(p: &Path) -> RequestResult<String> {
    p.to_str()
        .map(str::to_string)
        .ok_or(error(ErrorCode::Unsupported, "路径不是有效的 UTF-8"))
}

/// 在哪个文件夹里，给人看。
pub(super) fn parent(p: &str) -> String {
    let p = Path::new(p).parent();
    p.map(|p| p.display().to_string()).unwrap_or_default()
}

/// 预演里动过的位置放在 `Overlay` 的这一栏，不会和应用的 ID 相同：值是现在有没有东西。
fn place_key(real: &Path) -> (String, String) {
    ("\0fs:at".into(), real.to_string_lossy().into_owned())
}

/// 预演里前面的请求动过这里的话，现在有没有东西。
fn planned_at(planned: Option<&Overlay>, real: &Path) -> Option<bool> {
    let o = planned?.0.lock().unwrap();
    o.get(&place_key(real))?.as_bool()
}

/// 预演里算是做过了：`from` 腾空了，`to` 有了文件。
pub(super) fn plan_places(planned: Option<&Overlay>, from: Option<&str>, to: Option<&str>) {
    let Some(o) = planned else { return };
    let mut o = o.0.lock().unwrap();
    for (p, there) in [(from, false), (to, true)] {
        if let Some(p) = p {
            o.insert(place_key(Path::new(p)), Value::Bool(there));
        }
    }
}

pub(super) fn split(p: &Path) -> RequestResult<(&Path, &OsStr)> {
    match (p.parent(), p.file_name()) {
        (Some(d), Some(n)) => Ok((d, n)),
        _ => Err(error(ErrorCode::InvalidArgs, "路径里没有文件名")),
    }
}

/// 应用不能列出、读取、移动进出的位置（“私密位置”），和原因。`real` 是实际路径。
/// 范围是用户定的，但选一个大文件夹时很难想到里面有这些。
pub fn private_place(real: &Path, home: &Path) -> Option<&'static str> {
    private_in(real, &home.canonicalize().unwrap_or(home.into()))
}

/// `home` 也是实际路径。
fn private_in(real: &Path, home: &Path) -> Option<&'static str> {
    let inside = real.strip_prefix(home);
    let hidden = |c: Component| match c {
        Component::Normal(n) => is_hidden(&n.to_string_lossy()),
        _ => false,
    };
    if inside.clone().unwrap_or(real).components().any(hidden) {
        return Some(HIDDEN);
    }
    match inside {
        Ok(p) if p.starts_with("Library") => Some("资源库里是系统和其他程序的数据"),
        Ok(_) => None,
        // macOS 上 /etc、/var 其实在 /private 里
        Err(_) => (is_system_dir(real)
            || real
                .strip_prefix("/private")
                .is_ok_and(|p| is_system_dir(&Path::new("/").join(p))))
        .then_some("这是系统目录"),
    }
}

/// 应用能读内容的文件夹，都是用户选的，每种读法（`capability::file_content`）一份：
/// 只选给一种读法的文件夹，不能靠移动文件让另一种也读到。
pub fn readable(p: &Permissions) -> impl Iterator<Item = &[String]> {
    p.iter()
        // 校验和也算：能试出是不是某份已知的内容
        .filter(|(k, _)| file_content(k).is_some() || *k == CHECKSUM)
        .filter_map(|(_, s)| match s {
            Scope::Folders(f) => Some(&f[..]),
            _ => None,
        })
}

/// 把 `from` 放到 `to`，会不会让能读 `readable` 的应用读到用户没有选的文件（D330）。
/// 都是实际路径。凡是能把已有文件换个地方放的能力，都要先问它。
pub fn brings_in(readable: &[String], from: &Path, to: &Path, home: &Path) -> bool {
    // 有的文件系统不分大小写：像在里面就算在里面，不像在里面就算在外面
    let loose = |p: &Path| -> Vec<String> {
        (p.components())
            .map(|c| same_name(&c.as_os_str().to_string_lossy()))
            .collect()
    };
    let places: Vec<_> = readable.iter().map(|f| chosen_place(f, home)).collect();
    let to = loose(to);
    places.iter().any(|p| to.starts_with(&loose(p))) && !places.iter().any(|p| from.starts_with(p))
}

/// 有的文件系统会忽略名字里看不见的字符。
pub(crate) fn is_hidden(name: &str) -> bool {
    name.chars().find(|c| !is_invisible(*c)) == Some('.')
}

pub(crate) const HIDDEN: &str = "名称以 . 开头的文件和文件夹常有密钥和设置";
pub(crate) const KEY: &str = "看名称像私钥或密码库";

/// 看名称像私钥或密码库。
pub(crate) fn is_key_file(path: &Path) -> bool {
    let name = same_name(&path.file_name().unwrap_or_default().to_string_lossy());
    let end = name.rsplit_once('.').map_or("", |(_, e)| e);
    ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"].contains(&name.as_str())
        || [
            "pem", "der", "key", "ppk", "p12", "pfx", "jks", "keystore", "kdbx", "keychain", "gpg",
            "asc",
        ]
        .contains(&end)
}

/// 应用和用户都看得到，不能带具体的路径。
pub const BRINGS_IN: &str = "不能把别处的文件移进自己能读的文件夹：那样就能读到用户没有选的文件；先移到别处，或让用户选包含两边的文件夹";
pub const COPIES_IN: &str = "不能把别处的文件复制进自己能读的文件夹：那样就能读到用户没有选的文件；复制到别处，或让用户选包含两边的文件夹";

fn data_dir_error() -> RequestError {
    error(ErrorCode::Denied, "系统自己的数据目录不能访问")
}

impl FsActor {
    pub fn new(options: &SystemOptions, data_dir: (u64, u64)) -> Self {
        Self {
            home: options.home.clone(),
            data_dir,
            access: options.file_access.clone(),
            disks: options.disks.clone(),
            trash: options.trash.clone(),
        }
    }

    /// 应用能列出的文件夹，和它现在的样子；和请求 `fs.list` 的检查一样。
    pub(crate) fn watchable(&self, place: &str) -> RequestResult<(Resource, Fingerprint)> {
        // 没有权限时看起来是空的，以后给了权限，里面的会全当成新文件
        self.check_access()?;
        let p = self.preview_list(&FsListArgs { dir: place.into() });
        self.keep_private(None, "fs.list", &p.resources)?;
        p.outcome.into_result()?;
        let real = p.data.as_str().unwrap_or_default();
        let path = Path::new(real);
        let dir = self.check_dir(&self.open_dir(path)?, path)?;
        Ok((Resource::Path(real.into()), fingerprint(&dir)))
    }

    fn check_access(&self) -> RequestResult<()> {
        (self.access)().map_err(|m| error(ErrorCode::Failed, m))
    }

    /// 实际位置怎么写给用户看。
    pub(crate) fn shown(&self, real: &str) -> String {
        at_home(Path::new(real), &self.home).unwrap_or(real.into())
    }

    /// 只看位置，不看文件在不在：不然从错误就能试出私密位置里有什么。
    fn keep_private(
        &self,
        app: Option<&LoadedApp>,
        capability: &str,
        resources: &[Resource],
    ) -> RequestResult<()> {
        let paths: Vec<&Path> = (resources.iter())
            .filter_map(|r| match r {
                Resource::Path(p) => Some(Path::new(p)),
                _ => None,
            })
            .collect();
        let deny = |why: &str| error(ErrorCode::Denied, format!("应用碰不到这里：{why}"));
        for p in &paths {
            if let Some(why) = private_place(p, &self.home) {
                return Err(deny(why));
            }
            let ours = |p: &Path| rustix::fs::stat(p).is_ok_and(|s| stat_id(&s) == self.data_dir);
            if p.ancestors().any(ours) {
                return Err(data_dir_error());
            }
        }
        match (capability, paths.as_slice()) {
            ("fs.read" | "fs.read_raw" | "fs.read_image" | CHECKSUM, [p]) if is_key_file(p) => {
                Err(deny(KEY))
            }
            // 真是文件夹的可以列；是文件和不存在的，报同样的错
            ("fs.list", [p]) if is_key_file(p) && !p.is_dir() => Err(deny(KEY)),
            // 可以整理它们，但不能改了名再读
            ("fs.move", [from, to]) if is_key_file(from) && !is_key_file(to) => Err(deny(KEY)),
            // 多一份就多一个地方会泄漏
            (COPY, paths) if paths.iter().any(|p| is_key_file(p)) => Err(deny(KEY)),
            (TRASH, [p]) if is_key_file(p) => Err(deny(KEY)),
            ("fs.move" | COPY, [from, to])
                if app.is_some_and(|a| {
                    readable(&a.permissions).any(|r| brings_in(r, from, to, &self.home))
                }) =>
            {
                let why = if capability == COPY {
                    COPIES_IN
                } else {
                    BRINGS_IN
                };
                Err(error(ErrorCode::Denied, why))
            }
            _ => Ok(()),
        }
    }

    pub(super) fn check_dir(&self, fd: &OwnedFd, path: &Path) -> RequestResult<Stat> {
        let s = rustix::fs::fstat(fd).map_err(|e| io_error("读取", path, e))?;
        if stat_id(&s) == self.data_dir {
            return Err(data_dir_error());
        }
        Ok(s)
    }

    /// 从 `/` 逐级打开一个不含符号链接的目录路径。
    pub(super) fn open_dir(&self, path: &Path) -> RequestResult<OwnedFd> {
        let mut fd = rustix::fs::openat(CWD, "/", WALK, Mode::empty())
            .map_err(|e| io_error("打开", path, e))?;
        self.check_dir(&fd, path)?;
        for c in path.components() {
            if let Component::Normal(name) = c {
                fd = rustix::fs::openat(&fd, name, WALK, Mode::empty())
                    .map_err(|e| io_error("打开目录", path, e))?;
                self.check_dir(&fd, path)?;
            }
        }
        Ok(fd)
    }

    pub(super) fn stat(&self, dir: &OwnedFd, name: &OsStr, path: &Path) -> RequestResult<Stat> {
        rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| io_error("读取", path, e))
    }

    fn resolve_dir(&self, dir: &str) -> RequestResult<PathBuf> {
        let p = absolute(dir, &self.home)?;
        match resolve(&p) {
            Ok((real, 0)) => Ok(real),
            Ok((real, _)) => Err(io_error("打开目录", &real, Errno::NOENT)),
            Err(e) => Err(error(
                ErrorCode::Failed,
                format!("解析路径 {}：{e}", p.display()),
            )),
        }
    }

    fn preview_list(&self, args: &FsListArgs) -> Preview {
        let summary = format!("列出 {}", args.dir);
        match self.resolve_dir(&args.dir).and_then(|p| Ok((text(&p)?, p))) {
            Ok((real, path)) => {
                let resources = vec![Resource::Path(real.clone())];
                match self.open_dir(&path) {
                    Ok(_) => {
                        let mut p = Preview::ok(summary, format!("fs.list {real}"), Value::Null);
                        p.data = Value::String(real);
                        p
                    }
                    Err(e) => Preview::failed(summary, e),
                }
                .resources(resources)
            }
            Err(e) => Preview::failed(summary, e).resources(vec![Resource::Path(
                aimed(&args.dir, &self.home).to_string_lossy().into(),
            )]),
        }
    }

    fn list(&self, real: &str, all: bool) -> RequestResult<FsListReply> {
        let l = self.listing(real, all)?;
        Ok(FsListReply {
            entries: l.items.into_iter().map(|(e, _)| e).collect(),
            skipped: l.skipped,
            hidden: l.hidden,
        })
    }

    /// `all`：隐藏的和私密的也列出来。应用碰不到它们，列出来只会让它白白失败。
    pub(crate) fn listing(&self, real: &str, all: bool) -> RequestResult<Listing> {
        let path = Path::new(real);
        let home = self.home.canonicalize().unwrap_or(self.home.clone());
        let fail = |e| io_error("列出", path, e);
        let walk = self.open_dir(path)?;
        let dir = fingerprint(&self.check_dir(&walk, path)?);
        let fd = rustix::fs::openat(
            &walk,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(fail)?;
        let mut items: Vec<(FsEntry, Fingerprint)> = vec![];
        let (mut skipped, mut hidden) = (0, 0);
        for item in Dir::read_from(&fd).map_err(fail)? {
            let item = item.map_err(fail)?;
            let name = item.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let Ok(utf8) = name.to_str() else {
                skipped += 1;
                continue;
            };
            let place = path.join(utf8);
            if !all && private_in(&place, &home).is_some() {
                hidden += 1;
                continue;
            }
            if items.len() >= 20_000 {
                return Err(error(ErrorCode::LimitExceeded, "目录里超过 20000 项"));
            }
            let s = match rustix::fs::statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) => s,
                Err(Errno::NOENT) => continue, // 刚被删掉
                Err(e) => return Err(fail(e)),
            };
            let key = file_type(&s) != FileType::Directory && is_key_file(&place);
            if !all && (key || stat_id(&s) == self.data_dir) {
                hidden += 1;
                continue;
            }
            let entry = FsEntry {
                name: utf8.into(),
                r#type: match file_type(&s) {
                    FileType::RegularFile => EntryType::File,
                    FileType::Directory => EntryType::Directory,
                    FileType::Symlink => EntryType::Symlink,
                    _ => EntryType::Other,
                },
                size: fingerprint(&s).size,
                modified_ms: mtime_ns(&s).div_euclid(1_000_000),
            };
            items.push((entry, fingerprint(&s)));
        }
        items.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        Ok(Listing {
            dir,
            items,
            skipped,
            hidden,
        })
    }

    fn preview_move(&self, planned: Option<&Overlay>, args: &FsMoveArgs) -> Preview {
        let summary = format!("把 {} 移动到 {}", args.from, args.to);
        let mut resources = vec![];
        let r = self.plan_move(planned, args, &mut resources);
        match r {
            Ok(d) => {
                let behavior = format!("fs.move {} → {}", parent(&d.from), parent(&d.to));
                let reply = FsMoveReply {
                    to: d.to.clone(),
                    created_dirs: d.create_dirs.clone(),
                };
                let mut p = Preview::ok(summary, behavior, to_value(&reply));
                p.check = serde_json::json!({"from": d.from, "to": d.to, "file": d.file});
                p.data = to_value(&d);
                p
            }
            Err(e) => Preview::failed(summary, e),
        }
        .resources(resources)
    }

    /// 一头的实际路径，和它所在的文件夹有几级还不存在。先填好资源：失败时审批看到的也要完整。
    /// 要动的是最后一级本身，不跟随它。
    pub(super) fn one_end(
        &self,
        path: &str,
        resources: &mut Vec<Resource>,
    ) -> RequestResult<(PathBuf, usize)> {
        let lexical = absolute(path, &self.home);
        let r = lexical.clone().and_then(|p| {
            let (dir, name) = split(&p)?;
            let (dir, missing) = resolve(dir).map_err(|e| {
                error(
                    ErrorCode::NotFound,
                    format!("解析路径 {}：{e}", p.display()),
                )
            })?;
            Ok((dir.join(name), missing))
        });
        let shown = match (&r, &lexical) {
            (Ok((p, _)), _) => p.clone(),
            (_, Ok(p)) => p.parent().map_or(p.clone(), |d| {
                aimed(&d.to_string_lossy(), &self.home).join(p.file_name().unwrap_or_default())
            }),
            _ => aimed(path, &self.home),
        };
        resources.push(Resource::Path(shown.to_string_lossy().into_owned()));
        r
    }

    /// 要动的那个文件现在的样子，和它所在的文件夹。
    pub(super) fn source(
        &self,
        planned: Option<&Overlay>,
        what: &str,
        from: &Path,
        missing: usize,
    ) -> RequestResult<(OwnedFd, Stat)> {
        if missing > 0 || planned_at(planned, from) == Some(false) {
            return Err(io_error(what, from, Errno::NOENT));
        }
        let (dir, name) = split(from)?;
        let dir = self.open_dir(dir)?;
        let stat = self.stat(&dir, name, from)?;
        Ok((dir, stat))
    }

    /// 目标要空着。返回它所在的文件夹里已经有的那一级，和要新建的。
    pub(super) fn vacant(
        &self,
        planned: Option<&Overlay>,
        what: &str,
        to: &Path,
        missing: usize,
    ) -> RequestResult<(OwnedFd, Vec<String>)> {
        let (dir, name) = split(to)?;
        let mut existing = dir;
        let mut create_dirs = vec![];
        for _ in 0..missing {
            create_dirs.insert(0, text(existing)?);
            existing = existing.parent().unwrap_or(Path::new("/"));
        }
        let dir = self.open_dir(existing)?;
        let taken = match planned_at(planned, to) {
            Some(there) => there,
            None if missing > 0 => false,
            None => match self.stat(&dir, name, to) {
                Ok(_) => true,
                Err(e) if e.code == ErrorCode::NotFound => false,
                Err(e) => return Err(e),
            },
        };
        match taken {
            true => Err(io_error(what, to, Errno::EXIST)),
            false => Ok((dir, create_dirs)),
        }
    }

    fn plan_move(
        &self,
        planned: Option<&Overlay>,
        args: &FsMoveArgs,
        resources: &mut Vec<Resource>,
    ) -> RequestResult<MoveData> {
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
        let (_, stat) = self.source(planned, "移动", &from, from_missing)?;
        if file_type(&stat) != FileType::RegularFile {
            return Err(error(
                ErrorCode::Unsupported,
                format!("{} 不是普通文件，第一版只支持移动文件", from.display()),
            ));
        }
        let (to_fd, create_dirs) = self.vacant(planned, "移动", &to, to_missing)?;
        if stat_id(&self.check_dir(&to_fd, &to)?).0 != stat_id(&stat).0 {
            return Err(io_error("移动", &to, Errno::XDEV));
        }
        Ok(MoveData {
            from: text(&from)?,
            to: text(&to)?,
            create_dirs,
            file: fingerprint(&stat),
        })
    }

    /// 真正移动。`create`：允许新建目标目录。
    fn do_move(&self, d: &MoveData, create: bool) -> RequestResult<Vec<String>> {
        let (from, to) = (Path::new(&d.from), Path::new(&d.to));
        let (from_dir, from_name) = split(from)?;
        let (to_dir, to_name) = split(to)?;
        let from_fd = self.open_dir(from_dir)?;
        let before = self.stat(&from_fd, from_name, from)?;
        if fingerprint(&before) != d.file {
            return Err(error(
                ErrorCode::Changed,
                format!("{} 已被改过或换成了别的文件", from.display()),
            ));
        }
        let mut created = vec![];
        let r = self
            .open_or_create(
                to_dir,
                if create { &d.create_dirs } else { &[] },
                &mut created,
            )
            .and_then(|to_fd| {
                rustix::fs::renameat_with(
                    &from_fd,
                    from_name,
                    &to_fd,
                    to_name,
                    RenameFlags::NOREPLACE,
                )
                .map_err(|e| io_error("移动", if e == Errno::NOENT { from } else { to }, e))?;
                // 核对：目标处确实是批准的那个文件
                let now = self.stat(&to_fd, to_name, to)?;
                if stat_id(&now) != stat_id(&before) {
                    return Err(error(
                        ErrorCode::Changed,
                        format!("移动时 {} 被换成了别的文件，请检查 {}", d.from, d.to),
                    ));
                }
                for fd in [&from_fd, &to_fd] {
                    sync_dir(fd);
                }
                Ok(())
            });
        if let Err(e) = r {
            self.remove_empty_dirs(&created);
            return Err(e);
        }
        Ok(created)
    }

    /// 先记下要把哪个文件放到哪里，再移动：看着那个文件夹的应用由此知道它是谁放的。
    fn placing<T>(
        &self,
        cx: &Cx,
        by: &str,
        d: &MoveData,
        f: impl FnOnce() -> RequestResult<T>,
    ) -> RequestResult<T> {
        let (folder, _) = split(Path::new(&d.to))?;
        let folder = text(folder)?;
        cx.core
            .note_placed(&folder, &d.file, by, cx.request_id, cx.depth)
            .map_err(RequestError::failed)?;
        let r = f();
        if r.is_err() {
            let _ = cx.core.forget_placed(&folder, &d.file);
        }
        r
    }

    /// 写文件时的 `placing`，见 `Writer::keep`。
    pub(super) fn noting(
        &self,
        cx: &Cx,
    ) -> impl Fn(&Path, &Stat, Option<&Stat>) -> RequestResult<()> {
        |path, new, old| {
            let (folder, _) = split(path)?;
            let old = old.map(fingerprint);
            cx.core
                .note_written(&text(folder)?, &fingerprint(new), old.as_ref(), cx)
                .map_err(RequestError::failed)
        }
    }

    pub(super) fn open_or_create(
        &self,
        dir: &Path,
        allowed: &[String],
        created: &mut Vec<String>,
    ) -> RequestResult<OwnedFd> {
        let Some(first) = allowed.first() else {
            return self.open_dir(dir);
        };
        let base = Path::new(first).parent().unwrap_or(Path::new("/"));
        let mut fd = self.open_dir(base)?;
        for d in allowed {
            let path = Path::new(d);
            let (_, name) = split(path)?;
            match rustix::fs::mkdirat(&fd, name, Mode::from_raw_mode(0o777)) {
                Ok(()) => {
                    created.push(d.clone());
                    sync_dir(&fd);
                }
                Err(Errno::EXIST) => {} // 同一份计划里前一步刚建好；下面仍不跟随符号链接
                Err(e) => return Err(io_error("新建目录", path, e)),
            }
            fd = rustix::fs::openat(&fd, name, WALK, Mode::empty())
                .map_err(|e| io_error("打开目录", path, e))?;
            self.check_dir(&fd, path)?;
        }
        Ok(fd)
    }

    /// 删除空目录，返回实际删掉的。非空的保留。
    pub fn remove_empty_dirs(&self, dirs: &[String]) -> Vec<String> {
        let mut dirs = dirs.to_vec();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
        dirs.dedup();
        dirs.retain(|d| {
            let path = Path::new(d);
            split(path).is_ok_and(|(parent, name)| {
                self.open_dir(parent)
                    .is_ok_and(|fd| rustix::fs::unlinkat(&fd, name, AtFlags::REMOVEDIR).is_ok())
            })
        });
        dirs
    }

    fn is_file(&self, path: &str, want: &Fingerprint) -> Option<bool> {
        let path = Path::new(path);
        let (dir, name) = split(path).ok()?;
        match self.open_dir(dir).and_then(|fd| self.stat(&fd, name, path)) {
            // 崩溃之后可能被改过内容，仍是那个文件
            Ok(s) => Some(fingerprint(&s).ino == want.ino),
            Err(e) if e.code == ErrorCode::NotFound => Some(false),
            Err(_) => None,
        }
    }
}

/// 尽力让目录项落盘（O_PATH 打开的不能直接 fsync）。
pub(super) fn sync_dir(fd: &OwnedFd) {
    if let Ok(f) = rustix::fs::openat(
        fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        let _ = rustix::fs::fsync(&f);
    }
}

fn move_data(v: &Value) -> RequestResult<MoveData> {
    serde_json::from_value(v.clone()).map_err(RequestError::failed)
}

impl BuiltinActor for FsActor {
    fn id(&self) -> &'static str {
        "fs/main"
    }

    fn preview(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        let bad = |e| Preview::failed(capability, e);
        // 内容是随着那一下交来的，不碰文件系统，也不用文件权限；agent 没有这种写法
        if let (Some(f), None) = (picking::field(capability, args), cx.session) {
            return super::edit::preview_picked(cx, capability, f, args);
        }
        let p = match capability {
            "fs.read" | "fs.read_raw" | "fs.read_image" | "fs.write" | "fs.edit" => {
                self.preview_file(cx, capability, args)
            }
            c if SAVES.contains(&c) => self.preview_save(cx, capability, args),
            "fs.list" => parse(args).map_or_else(bad, |a| self.preview_list(&a)),
            COPY => parse(args).map_or_else(bad, |a| self.preview_copy(cx, &a)),
            TRASH => parse(args).map_or_else(bad, |a| self.preview_trash(cx, &a)),
            CHECKSUM => parse(args).map_or_else(bad, |a| self.preview_checksum(cx, &a)),
            _ => parse(args).map_or_else(bad, |a| self.preview_move(cx.overlay, &a)),
        };
        // 不管看到了什么：没有权限时，有的也会说成没有
        if let Err(e) = self.check_access() {
            return Preview::failed(p.summary, e).resources(p.resources);
        }
        // agent 的范围是用户给的工作目录，另有规定
        if cx.session.is_some() {
            return p;
        }
        match self.keep_private(cx.app, capability, &p.resources) {
            Ok(()) => p,
            Err(e) => Preview::failed(p.summary, e).resources(p.resources),
        }
    }

    fn planned(&self, cx: &Cx, capability: &str, args: &Value, preview: &Preview) -> usize {
        match capability {
            c if SAVES.contains(&c) => return self.planned_save(cx, capability, args, preview),
            "fs.move" => {
                if let Ok(d) = move_data(&preview.data) {
                    plan_places(cx.overlay, Some(&d.from), Some(&d.to));
                }
            }
            COPY => self.planned_copy(cx, preview),
            TRASH => self.planned_trash(cx, preview),
            _ => {}
        }
        0
    }

    fn execute(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        approved: &Preview,
    ) -> RequestResult {
        // 等批准的时候权限可能收回了；当场选的不靠它
        if cx.session.is_some() || picking::field(capability, args).is_none() {
            self.check_access()?;
        }
        match capability {
            "fs.read_raw" => self.read_raw(cx, approved.data.as_str().unwrap_or_default()),
            "fs.read_image" => {
                self.read_image(cx, args, approved.data.as_str().unwrap_or_default())
            }
            "fs.read" | "fs.write" | "fs.edit" => self.execute_file(cx, capability, args, approved),
            c if SAVES.contains(&c) => self.execute_save(cx, capability, args, approved),
            "fs.list" => self
                .list(
                    approved.data.as_str().unwrap_or_default(),
                    cx.session.is_some(),
                )
                .map(|r| to_value(&r)),
            COPY => self.execute_copy(cx, approved),
            TRASH => self.execute_trash(cx, approved),
            CHECKSUM => self.execute_checksum(cx, approved.data.as_str().unwrap_or_default()),
            _ => {
                let d = move_data(&approved.data)?;
                let created_dirs = self.placing(cx, cx.app_id, &d, || self.do_move(&d, true))?;
                Ok(to_value(&FsMoveReply {
                    to: d.to,
                    created_dirs,
                }))
            }
        }
    }

    fn preview_undo(&self, _cx: &Cx, capability: &str, done: &Value) -> RequestResult<Preview> {
        self.check_access()?;
        if capability == COPY {
            return self.preview_uncopy(done);
        }
        if capability == TRASH {
            return self.preview_untrash(done);
        }
        if capability != "fs.move" {
            return self.preview_restore(done);
        }
        let d = move_data(done)?;
        let undo = MoveData {
            from: d.to,
            to: d.from,
            create_dirs: vec![],
            file: d.file,
        };
        let what = format!(
            "把 {} 移回 {}",
            self.shown(&undo.from),
            self.shown(&undo.to)
        );
        let mut p = Preview::ok(what, "", Value::Null);
        p.resources = vec![
            Resource::Path(undo.from.clone()),
            Resource::Path(undo.to.clone()),
        ];
        p.data = to_value(&undo);
        Ok(p)
    }

    fn execute_undo(&self, cx: &Cx, capability: &str, undo: &Preview) -> RequestResult {
        if capability == COPY {
            return self.execute_uncopy(cx, undo);
        }
        if capability == TRASH {
            return self.execute_untrash(cx, undo);
        }
        if capability != "fs.move" {
            return self.execute_restore(cx, undo, SAVES.contains(&capability));
        }
        let d = move_data(&undo.data)?;
        // 撤销放回来的，对谁都不算新文件
        self.placing(cx, "", &d, || self.do_move(&d, false))?;
        Ok(to_value(&FsMoveReply {
            to: d.to,
            created_dirs: vec![],
        }))
    }

    fn reconcile(&self, cx: &Cx, capability: &str, data: &Value) -> Reconciled {
        match capability {
            "fs.list" | CHECKSUM => return Reconciled::NotExecuted,
            COPY => return self.reconcile_copy(cx, data),
            TRASH => return self.reconcile_trash(data),
            _ => {}
        }
        if SAVES.contains(&capability) {
            self.drop_partial(cx, data);
        }
        if capability != "fs.move" {
            return self.reconcile_file(cx.request_id, capability, data);
        }
        let Ok(d) = move_data(data) else {
            return Reconciled::Unknown;
        };
        match (self.is_file(&d.from, &d.file), self.is_file(&d.to, &d.file)) {
            (Some(false), Some(true)) => Reconciled::Succeeded(to_value(&FsMoveReply {
                to: d.to,
                // 目录是谁建的已无法确定，按预计的算；撤销时只删空目录
                created_dirs: d.create_dirs,
            })),
            (Some(true), Some(false)) => {
                // 目录可能建好了但还没移动：清掉空的
                self.remove_empty_dirs(&d.create_dirs);
                Reconciled::NotExecuted
            }
            _ => Reconciled::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn setup() -> (tempfile::TempDir, FsActor) {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("dl")).unwrap();
        fs::create_dir_all(t.path().join("data/sub")).unwrap();
        let home = t.path().canonicalize().unwrap();
        let s = rustix::fs::stat(t.path().join("data")).unwrap();
        let actor = FsActor {
            home,
            data_dir: stat_id(&s),
            access: Arc::new(|| Ok(())),
            trash: Bin::Missing,
            disks: Arc::new(crate::builtin::disk::Real),
        };
        (t, actor)
    }

    fn preview(a: &FsActor, from: &str, to: &str) -> Preview {
        let args = FsMoveArgs {
            from: from.into(),
            to: to.into(),
        };
        a.preview_move(None, &args)
    }

    fn code(p: &Preview) -> ErrorCode {
        match &p.outcome {
            Reply::Error(e) => e.code,
            r => panic!("应当失败：{r:?}"),
        }
    }
    use crate::types::Reply;

    #[test]
    fn moves_without_overwriting() {
        let (t, a) = setup();
        fs::write(t.path().join("dl/a"), "a").unwrap();
        let p = preview(&a, "~/dl/a", "~/dl/x/y/a");
        let d = move_data(&p.data).unwrap();
        assert_eq!(a.do_move(&d, true).unwrap().len(), 2);
        assert!(t.path().join("dl/x/y/a").exists());
        // 预演之后目标才出现：仍不覆盖
        fs::write(t.path().join("dl/b"), "b").unwrap();
        let d = move_data(&preview(&a, "~/dl/b", "~/dl/c").data).unwrap();
        fs::write(t.path().join("dl/c"), "c").unwrap();
        assert_eq!(
            a.do_move(&d, true).unwrap_err().code,
            ErrorCode::AlreadyExists
        );
        assert_eq!(fs::read_to_string(t.path().join("dl/c")).unwrap(), "c");
        assert_eq!(
            code(&preview(&a, "~/dl/b", "~/dl/c")),
            ErrorCode::AlreadyExists
        );
    }

    #[test]
    fn resolves_symlinks_for_approval() {
        let (t, a) = setup();
        fs::create_dir(t.path().join("secret")).unwrap();
        fs::write(t.path().join("dl/a"), "a").unwrap();
        symlink(t.path().join("secret"), t.path().join("dl/link")).unwrap();
        let p = preview(&a, "~/dl/a", "~/dl/link/a");
        let real = a.home.join("secret/a").display().to_string();
        assert!(p.resources.contains(&Resource::Path(real)));
        // 符号链接本身和目录都不移动
        assert_eq!(
            code(&preview(&a, "~/dl/link", "~/dl/z")),
            ErrorCode::Unsupported
        );
        assert_eq!(
            code(&preview(&a, "~/dl/../secret/a", "~/dl/z")),
            ErrorCode::InvalidArgs
        );
    }

    #[test]
    fn swapped_directory_after_approval_fails() {
        let (t, a) = setup();
        let p = |s: &str| t.path().join(s);
        fs::create_dir(p("secret")).unwrap();
        fs::create_dir(p("dl/out")).unwrap();
        fs::write(p("dl/a"), "a").unwrap();
        let d = move_data(&preview(&a, "~/dl/a", "~/dl/out/a").data).unwrap();
        let new = move_data(&preview(&a, "~/dl/a", "~/dl/new/a").data).unwrap();
        fs::remove_dir(p("dl/out")).unwrap();
        symlink(p("secret"), p("dl/out")).unwrap();
        symlink(p("secret"), p("dl/new")).unwrap();
        assert_eq!(a.do_move(&d, true).unwrap_err().code, ErrorCode::Changed);
        assert_eq!(a.do_move(&new, true).unwrap_err().code, ErrorCode::Changed);
        assert!(p("dl/a").exists() && !p("secret/a").exists());
    }

    #[test]
    fn replaced_or_edited_file_fails() {
        let (t, a) = setup();
        fs::write(t.path().join("dl/a"), "a").unwrap();
        let d = move_data(&preview(&a, "~/dl/a", "~/dl/n/b").data).unwrap();
        fs::write(t.path().join("dl/a"), "longer").unwrap();
        assert_eq!(a.do_move(&d, true).unwrap_err().code, ErrorCode::Changed);
        assert!(!t.path().join("dl/n").exists());
    }

    /// 重启或重新挂载后设备号可能变，不能因此撤销不了。
    #[test]
    fn stored_data_does_not_depend_on_device_number() {
        let (t, a) = setup();
        fs::write(t.path().join("dl/a"), "a").unwrap();
        let p = preview(&a, "~/dl/a", "~/dl/b");
        assert!(p.data["file"]["dev"].is_null() && p.check["file"]["dev"].is_null());
        let mut data = p.data.clone();
        data["file"]["dev"] = serde_json::json!(12345); // 更早的记录里有
        let d = move_data(&data).unwrap();
        a.do_move(&d, true).unwrap();
        assert_eq!(
            (a.is_file(&d.from, &d.file), a.is_file(&d.to, &d.file)),
            (Some(false), Some(true))
        );
    }

    #[test]
    fn data_dir_is_never_accessible() {
        let (t, a) = setup();
        fs::write(t.path().join("dl/a"), "a").unwrap();
        fs::write(t.path().join("data/sub/f"), "f").unwrap();
        symlink(t.path().join("data/sub"), t.path().join("dl/s")).unwrap();
        for dir in ["~/data", "~/data/sub", "~/dl/s"] {
            assert_eq!(
                code(&a.preview_list(&FsListArgs { dir: dir.into() })),
                ErrorCode::Denied
            );
        }
        assert_eq!(code(&preview(&a, "~/dl/a", "~/data/a")), ErrorCode::Denied);
        assert_eq!(code(&preview(&a, "~/dl/s/f", "~/dl/f")), ErrorCode::Denied);
        assert_eq!(
            code(&preview(&a, "~/dl/a", "~/data/new/a")),
            ErrorCode::Denied
        );
    }

    #[test]
    fn cross_device_is_reported() {
        let (t, a) = setup();
        let shm = Path::new("/dev/shm");
        let same = |p: &Path| rustix::fs::stat(p).map(|s| s.st_dev).ok();
        if !shm.is_dir() || same(shm) == same(t.path()) {
            eprintln!("跳过：没有另一个文件系统");
            return;
        }
        let other = tempfile::tempdir_in(shm).unwrap();
        fs::write(t.path().join("dl/a"), "a").unwrap();
        let to = other.path().join("a").display().to_string();
        assert_eq!(code(&preview(&a, "~/dl/a", &to)), ErrorCode::CrossDevice);
    }
}
