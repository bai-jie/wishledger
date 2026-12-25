//! 内容的校验和。

use std::fmt::Write;

use sha2::{Digest, Sha256};

pub fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub fn sha256(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}
