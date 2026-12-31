//! 网页界面的文件合成一包，一次给别的设备：几十个文件一个个取，经中转要来回很多次。
//!
//! 问 [`PATH`]，内容是手里已经有的那几包的校验和，一行一个。回答的第一行是现在这一包的；手里没有它，
//! 后面才接着压缩过的整包。两台版本一样时就用自己程序里带的，什么都不用传。
//!
//! 包里是 JSON：路径 → 类型和文字。不是文字的（画布的引擎，一兆多）只写校验和，用到时再取。
//! 没有列进来的文件照样能单独取。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};

use miniz_oxide::{deflate::compress_to_vec_zlib, inflate::decompress_to_vec_zlib_with_limit};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::asset;

pub(super) const PATH: &str = "/pages";
/// 解开以后最多多大。
const MOST: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct File {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 没有带上内容的，是哪一份
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sum: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Pack {
    pub sum: String,
    files: BTreeMap<String, File>,
}

pub(super) fn sum(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// 自己程序里的，和压缩好的。
static OWN: LazyLock<(Arc<Pack>, Vec<u8>)> = LazyLock::new(|| {
    let (mut files, mut seen) = (BTreeMap::new(), BTreeSet::new());
    let mut next = vec!["/"];
    while let Some(path) = next.pop() {
        let Some((kind, body)) = asset(path).filter(|_| seen.insert(path)) else {
            continue;
        };
        let text = std::str::from_utf8(body).ok();
        // 从首页开始，提到了哪些就是哪些
        next.extend(
            text.unwrap_or_default()
                .split('"')
                .filter(|s| s.starts_with('/')),
        );
        let file = File {
            kind: kind.into(),
            text: text.map(Into::into),
            sum: text.is_none().then(|| sum(body)),
        };
        files.insert(path.to_string(), file);
    }
    let json = serde_json::to_vec(&files).expect("都是文字");
    let sum = sum(&json);
    (
        Arc::new(Pack { sum, files }),
        compress_to_vec_zlib(&json, 6),
    )
});

impl Pack {
    pub fn own() -> &'static Arc<Pack> {
        &OWN.0
    }

    pub fn file(&self, path: &str) -> Option<&File> {
        self.files.get(path)
    }

    /// 问的时候说手里有哪几包。
    pub fn question(have: &[Arc<Pack>]) -> String {
        let all: Vec<_> = have.iter().map(|p| p.sum.as_str()).collect();
        all.join("\n")
    }

    /// 别的设备来问。
    pub fn answer(asked: &[u8]) -> Vec<u8> {
        let (own, packed) = &*OWN;
        let mut out = format!("{}\n", own.sum).into_bytes();
        if !asked
            .split(|b| *b == b'\n')
            .any(|l| l == own.sum.as_bytes())
        {
            out.extend(packed);
        }
        out
    }

    /// 对方的回答，不可信。`have`：问的时候说有的那几包。
    pub fn read(said: &[u8], have: &[Arc<Pack>]) -> Option<Arc<Pack>> {
        let at = said.iter().position(|b| *b == b'\n')?;
        let (is, packed) = (&said[..at], &said[at + 1..]);
        if packed.is_empty() {
            return have.iter().find(|p| p.sum.as_bytes() == is).cloned();
        }
        let json = decompress_to_vec_zlib_with_limit(packed, MOST).ok()?;
        let files = serde_json::from_slice(&json).ok()?;
        let sum = sum(&json);
        Some(Arc::new(Pack { sum, files }))
    }
}
