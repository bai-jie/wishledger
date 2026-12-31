//! 磁盘：还能放多少、最上一层在哪里、放不了什么。复制、回收站、`sys.info` 用。
//! 测试里换成假的（`Disks`），不用真的插拔磁盘，也碰不到真的回收站。

use std::{
    ffi::OsStr,
    io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
};

use rustix::{
    fs::{AtFlags, RenameFlags},
    io::Errno,
};

/// 一个磁盘（文件系统）多大、还能放多少，字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    /// 不是管理员的人还能用的
    pub free: u64,
}

impl Space {
    /// 写东西时总要给别的程序留下的：百分之一，最少 16 MB、最多 1 GB。
    pub fn keep(&self) -> u64 {
        (self.total / 100).clamp(16_000_000, 1_000_000_000)
    }

    /// 再放 `size` 还差多少；放得下是 0。
    pub fn short_of(&self, size: u64) -> u64 {
        size.saturating_add(self.keep()).saturating_sub(self.free)
    }
}

/// 有的磁盘格式放不了的东西。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Format {
    /// FAT32：一个文件要小于 4 GB
    pub small_files: bool,
    /// FAT32、exFAT：文件名里不能有 Windows 不许的符号
    pub plain_names: bool,
}

/// FAT32 放得下的最大的文件。
const FAT_MOST: u64 = u32::MAX as u64;

impl Format {
    /// 放不了这个文件的原因。
    pub fn refuses(&self, name: &OsStr, size: u64) -> Option<&'static str> {
        if self.small_files && size > FAT_MOST {
            return Some("那个磁盘的格式（FAT32）放不下 4 GB 以上的文件");
        }
        let name = name.to_string_lossy();
        let odd = |c: char| c.is_control() || "\\/:*?\"<>|".contains(c);
        (self.plain_names && (name.contains(odd) || name.ends_with([' ', '.']))).then_some(
            "那个磁盘的格式（FAT32、exFAT）不许文件名里有 : ? * \" < > | \\ 或用空格、句点结尾",
        )
    }
}

pub trait Disks: Send + Sync {
    /// 这个文件夹（已经打开）所在的磁盘还能放多少。
    fn space(&self, dir: BorrowedFd) -> io::Result<Space>;
    /// 这个文件夹所在的磁盘最上一层的文件夹。`dir` 是实际路径。
    fn top(&self, dir: &Path) -> io::Result<PathBuf>;
    fn format(&self, dir: BorrowedFd) -> Format;
    /// `top` 是挂载点：文件管理器把它当成单独的磁盘。btrfs 的子卷也自成一个文件系统，但不是。
    fn mounted(&self, top: &Path) -> bool;
    /// 同一个磁盘上可以克隆：两份共用一块地方，马上完成。
    fn clones(&self) -> bool {
        true
    }
}

/// 真的磁盘。
pub struct Real;

impl Disks for Real {
    fn space(&self, dir: BorrowedFd) -> io::Result<Space> {
        let s = rustix::fs::fstatvfs(dir)?;
        Ok(Space {
            total: s.f_blocks.saturating_mul(s.f_frsize),
            free: s.f_bavail.saturating_mul(s.f_frsize),
        })
    }

    fn top(&self, dir: &Path) -> io::Result<PathBuf> {
        let dev = dir.symlink_metadata()?.dev();
        let same = |p: &&Path| p.symlink_metadata().is_ok_and(|m| m.dev() == dev);
        Ok(dir
            .ancestors()
            .take_while(same)
            .last()
            .unwrap_or(dir)
            .into())
    }

    fn mounted(&self, top: &Path) -> bool {
        // 没有这个文件的系统（Mac）由系统自己找回收站，不会问到这里
        std::fs::read("/proc/self/mountinfo")
            .is_ok_and(|all| mount_points(&all).any(|p| p == top.as_os_str().as_bytes()))
    }

    fn format(&self, dir: BorrowedFd) -> Format {
        let Ok(s) = rustix::fs::fstatfs(dir) else {
            return Format::default();
        };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let (fat, exfat) = {
            #[allow(clippy::unnecessary_cast)] // 各平台的字段类型不同
            let kind = s.f_type as i64 & 0xffff_ffff;
            (kind == 0x4d44, kind == 0x2011_bab0)
        };
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let (fat, exfat) = {
            let name: Vec<u8> = (s.f_fstypename.iter())
                .map(|c| *c as u8)
                .take_while(|c| *c != 0)
                .collect();
            (name == b"msdos", name == b"exfat")
        };
        Format {
            small_files: fat,
            plain_names: fat || exfat,
        }
    }
}

/// `/proc/self/mountinfo` 里的挂载点：每行第五项，空格、换行等写成 `\040` 这样。
fn mount_points(all: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let fields = |line: &[u8]| line.split(|b| *b == b' ').nth(4).map(<[u8]>::to_vec);
    (all.split(|b| *b == b'\n')).filter_map(fields).map(|p| {
        let (mut out, mut at) = (vec![], 0);
        while at < p.len() {
            let code = (p[at] == b'\\')
                .then(|| p.get(at + 1..at + 4))
                .flatten()
                .and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
            out.push(code.unwrap_or(p[at]));
            at += if code.is_some() { 4 } else { 1 };
        }
        out
    })
}

/// 改名，绝不覆盖：那里有东西就失败（`EXIST`）。有的文件系统（NFS、有些 FUSE）没有这种改名，
/// 就先加上新名字（硬链接，也不会覆盖），再去掉旧的：中途停下是两个名字，内容还是那一份。
pub(super) fn rename_new(
    from_dir: impl AsFd,
    from: &OsStr,
    to_dir: impl AsFd,
    to: &OsStr,
) -> Result<(), Errno> {
    let (from_dir, to_dir) = (from_dir.as_fd(), to_dir.as_fd());
    match rustix::fs::renameat_with(from_dir, from, to_dir, to, RenameFlags::NOREPLACE) {
        Err(e @ (Errno::INVAL | Errno::NOSYS | Errno::NOTSUP)) => {
            link_over(from_dir, from, to_dir, to, e)
        }
        r => r,
    }
}

/// `why`：改名为什么不行，连硬链接也没有时还是它。
fn link_over(
    from_dir: BorrowedFd,
    from: &OsStr,
    to_dir: BorrowedFd,
    to: &OsStr,
    why: Errno,
) -> Result<(), Errno> {
    let same = || {
        let id = |d: BorrowedFd, n: &OsStr| {
            let s = rustix::fs::statat(d, n, AtFlags::SYMLINK_NOFOLLOW).ok()?;
            Some((s.st_dev, s.st_ino))
        };
        id(from_dir, from).is_some_and(|a| id(to_dir, to) == Some(a))
    };
    match rustix::fs::linkat(from_dir, from, to_dir, to, AtFlags::empty()) {
        Ok(()) => {}
        // 网络盘可能已经做了，只是没有听到回答
        Err(Errno::EXIST) if same() => {}
        Err(e @ (Errno::EXIST | Errno::NOENT | Errno::XDEV | Errno::NOSPC)) => return Err(e),
        Err(_) => return Err(why),
    }
    rustix::fs::unlinkat(from_dir, from, AtFlags::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn something_is_always_left_for_others() {
        let s = |total, free| Space { total, free };
        // 小磁盘留 16 MB，大的留百分之一，最多 1 GB
        assert_eq!(s(100_000_000, 50_000_000).keep(), 16_000_000);
        assert_eq!(s(16_000_000_000, 0).keep(), 160_000_000);
        assert_eq!(s(4_000_000_000_000, 0).keep(), 1_000_000_000);
        let d = s(16_000_000_000, 1_000_000_000);
        assert_eq!(d.short_of(840_000_000), 0);
        assert_eq!(d.short_of(841_000_000), 1_000_000);
        assert!(d.short_of(u64::MAX) > 0);
    }

    #[test]
    fn some_disks_cannot_hold_everything() {
        let fat = Format {
            small_files: true,
            plain_names: true,
        };
        let no = |f: Format, n: &str, size| f.refuses(OsStr::new(n), size).is_some();
        assert!(!no(fat, "照片 1.jpg", FAT_MOST));
        assert!(no(fat, "a.mp4", FAT_MOST + 1));
        for n in ["10:30.jpg", "a?", "a.", "a ", "a\nb"] {
            assert!(no(fat, n, 1) && !no(Format::default(), n, u64::MAX), "{n}");
        }
    }

    #[test]
    fn a_name_that_is_taken_is_never_overwritten() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        let dir = fs::File::open(t.path()).unwrap();
        let names = (OsStr::new("a"), OsStr::new("b"));
        type How = fn(&fs::File, (&OsStr, &OsStr)) -> Result<(), Errno>;
        let ways: [How; 2] = [
            |d, (a, b)| rename_new(d, a, d, b),
            // 没有“不覆盖地改名”的文件系统走的路
            |d, (a, b)| link_over(d.as_fd(), a, d.as_fd(), b, Errno::INVAL),
        ];
        for how in ways {
            fs::write(p("a"), "新").unwrap();
            fs::write(p("b"), "旧").unwrap();
            assert_eq!(how(&dir, names), Err(Errno::EXIST));
            assert_eq!(fs::read_to_string(p("b")).unwrap(), "旧");
            fs::remove_file(p("b")).unwrap();
            assert_eq!(how(&dir, names), Ok(()));
            assert!(!p("a").exists());
            assert_eq!(fs::read_to_string(p("b")).unwrap(), "新");
            fs::remove_file(p("b")).unwrap();
        }
        // 上次加上了新名字、还没去掉旧的
        fs::write(p("a"), "新").unwrap();
        fs::hard_link(p("a"), p("b")).unwrap();
        assert_eq!(ways[1](&dir, names), Ok(()));
        assert!(!p("a").exists() && p("b").exists());
    }

    #[test]
    fn mount_points_with_spaces_are_read() {
        let all = b"22 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
            40 22 8:17 / /media/u/\\346\\210\\221\\040U\\134 rw shared:2 - vfat /dev/sdb1 rw\n";
        let all: Vec<_> = mount_points(all).collect();
        assert_eq!(all, [b"/".to_vec(), "/media/u/我 U\\".as_bytes().to_vec()]);
        assert!(!Real.mounted(Path::new("/没有这个")));
        #[cfg(target_os = "linux")]
        assert!(Real.mounted(Path::new("/")));
    }

    #[test]
    fn the_top_of_a_disk_is_where_the_device_changes() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().canonicalize().unwrap();
        let top = Real.top(&dir).unwrap();
        assert!(dir.starts_with(&top));
        let dev = |p: &Path| p.metadata().unwrap().dev();
        assert_eq!(dev(&top), dev(&dir));
        assert!(top.parent().is_none_or(|p| dev(p) != dev(&dir)));
    }
}
