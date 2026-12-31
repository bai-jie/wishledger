//! `fs/main` 的另一部分：算文件的校验和（SHA-256），用来认出内容一样的文件。
//!
//! 一段一段地读，多大的文件都行，内容不交给应用。边算边变了的算失败：那样的校验和不属于任何
//! 一份完整的内容，拿它认“一样的文件”会认错。

use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use rustix::fs::FileType;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    Cx,
    changes::hex,
    copy::{LOOK, changed, errno, going_on, stat_of},
    fs::{FsActor, error, file_type, fingerprint, io_error, parent, split, text},
};
use crate::{
    capability::{CHECKSUM, FsChecksumArgs, FsChecksumReply, to_value},
    core::moment,
    text::size,
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

fn too_much(most: u64) -> RequestError {
    error(
        ErrorCode::LimitExceeded,
        format!(
            "这次运行算过校验和的文件加起来超过 {}，剩下的下次再算",
            size(most)
        ),
    )
}

impl FsActor {
    pub(super) fn preview_checksum(&self, cx: &Cx, args: &FsChecksumArgs) -> Preview {
        let summary = format!("算 {} 的校验和", args.path);
        let mut resources = vec![];
        match self.plan_checksum(cx, args, &mut resources) {
            Ok(real) => {
                let behavior = format!("{CHECKSUM} {}", parent(&real));
                let mut p = Preview::ok(summary, behavior, Value::Null);
                p.data = Value::String(real);
                p
            }
            Err(e) => Preview::failed(summary, e),
        }
        .resources(resources)
    }

    fn plan_checksum(
        &self,
        cx: &Cx,
        args: &FsChecksumArgs,
        resources: &mut Vec<Resource>,
    ) -> RequestResult<String> {
        let (path, missing) = self.one_end(&args.path, resources)?;
        let (_, stat) = self.source(cx.overlay, "算校验和", &path, missing)?;
        // 链接和它指向的不是两份文件，所以不跟着走
        if file_type(&stat) != FileType::RegularFile {
            let m = format!("{} 不是普通文件，算不了校验和", path.display());
            return Err(error(ErrorCode::Unsupported, m));
        }
        let most = cx.core.limits().checksum_run_bytes;
        let so_far = cx.files.summed.load(Ordering::Relaxed);
        if so_far.saturating_add(fingerprint(&stat).size) > most {
            return Err(too_much(most));
        }
        text(&path)
    }

    pub(super) fn execute_checksum(&self, cx: &Cx, real: &str) -> RequestResult {
        let path = Path::new(real);
        let (dir, name) = split(path)?;
        let file = self.open_file(&self.open_dir(dir)?, name, path)?;
        let was = stat_of(&file, path)?;
        let bytes = was.file.size;
        let most = cx.core.limits().checksum_run_bytes;
        if cx.files.summed.fetch_add(bytes, Ordering::Relaxed) + bytes > most {
            cx.files.summed.fetch_sub(bytes, Ordering::Relaxed);
            return Err(too_much(most));
        }
        let now =
            cx.core
                .progress
                .filing((cx.run_id, cx.files), cx.app_id, CHECKSUM, (real, bytes));
        let sum = sum(cx, &file, path, bytes, &now.done);
        now.end();
        let sha256 = sum?;
        if stat_of(&file, path)? != was {
            return Err(moved(path));
        }
        Ok(to_value(&FsChecksumReply {
            sha256,
            size: bytes,
            modified_ms: was.file.mtime_ns.div_euclid(1_000_000),
        }))
    }
}

fn moved(path: &Path) -> RequestError {
    changed(format!("{} 在算校验和的时候变了", path.display()))
}

fn sum(
    cx: &Cx,
    mut file: &File,
    path: &Path,
    bytes: u64,
    done: &AtomicU64,
) -> RequestResult<String> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    let mut n = 0;
    let mut looked = Instant::now();
    loop {
        if looked.elapsed() >= LOOK {
            going_on(cx)?;
            looked = Instant::now();
        }
        moment("summing");
        let got = match file.read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            r => r.map_err(|e| io_error("读取", path, errno(&e)))?,
        };
        n += got as u64;
        if got == 0 || n > bytes {
            break;
        }
        hash.update(&buf[..got]);
        done.store(n, Ordering::Relaxed);
    }
    match n == bytes {
        true => Ok(hex(&hash.finalize())),
        false => Err(moved(path)),
    }
}
