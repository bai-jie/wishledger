//! 帮手程序：在子进程里建立沙箱的那个可执行文件，一般就是自己。
//!
//! 它启动时还没有沙箱，所以换掉它就等于逃逸。Linux 上启动时就打开自己的可执行文件，
//! 以后一直从这个 fd 执行：路径上的文件被换掉（如在工作目录里重新编译本项目）也不受影响。

use std::{
    fs::{File, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

#[derive(Debug, Clone)]
pub struct Helper(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    /// 固定住的文件；没有时按路径执行，每次先核对
    file: Option<File>,
    id: Option<Id>,
}

type Id = (u64, u64, u64, i64, i64);

fn id(m: &Metadata) -> Id {
    (m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec())
}

impl Helper {
    /// 正在运行的这个程序。
    pub fn current() -> io::Result<Self> {
        let path = std::env::current_exe()?;
        if cfg!(any(target_os = "linux", target_os = "android")) {
            // 打开的是内核正在执行的那个文件，不按名字找
            let file = File::open("/proc/self/exe")?;
            let id = Some(id(&file.metadata()?));
            return Ok(Self(Arc::new(Inner {
                path,
                file: Some(file),
                id,
            })));
        }
        Ok(Self::at(path))
    }

    /// 指定的文件（给测试和没有 `/proc` 的系统）。以后变了就不再执行。
    pub fn at(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let id = path.metadata().ok().map(|m| id(&m));
        Self(Arc::new(Inner {
            path,
            file: None,
            id,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// （设备，inode）：在沙箱里只读可见时，用来确认挂上的还是它。
    pub fn dev_ino(&self) -> Option<(u64, u64)> {
        self.0.id.map(|i| (i.0, i.1))
    }

    pub fn command(&self) -> io::Result<Command> {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let i = &*self.0;
        let mut c = match &i.file {
            // 子进程里也有这个 fd，执行成功时自动关闭
            Some(f) => Command::new(format!("/proc/self/fd/{}", f.as_raw_fd())),
            None => {
                if i.id.is_some() && i.path.metadata().ok().map(|m| id(&m)) != i.id {
                    return Err(io::Error::other("帮手程序被换掉了，请重新启动"));
                }
                Command::new(&i.path)
            }
        };
        c.arg0("wishledger");
        Ok(c)
    }
}

impl From<PathBuf> for Helper {
    fn from(p: PathBuf) -> Self {
        Self::at(p)
    }
}

impl From<&str> for Helper {
    fn from(p: &str) -> Self {
        Self::at(p)
    }
}
