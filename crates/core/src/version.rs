//! 这是哪一版、去哪里找新的。桌面版也用这个文件（`crates/desktop/src/main.rs`）。

use std::sync::OnceLock;

/// 发布的名字，如 `dev-2026-12-29-071205-60f1008`：提交时间（UTC）和提交号，见 `packaging/dev_release.py`。
/// 打包时用环境变量 `WISHLEDGER_BUILD` 写进来。没有就是自己编译的。
pub fn build() -> Option<&'static str> {
    option_env!("WISHLEDGER_BUILD").filter(|b| !b.is_empty())
}

/// 发布在哪个仓库，如 `someone/something`。由发布的工作流用 `WISHLEDGER_REPO` 写进来，源码里没有。
pub fn repo() -> Option<&'static str> {
    option_env!("WISHLEDGER_REPO").filter(|r| is_repo(r))
}

/// 给人看的版本。
pub fn version() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        let number = env!("CARGO_PKG_VERSION");
        build().map_or(format!("{number}（自己编译的）"), |b| {
            format!("{number}（{b}）")
        })
    })
}

fn is_repo(r: &str) -> bool {
    let part = |p: &str| {
        (1..=100).contains(&p.len())
            && !p.starts_with('.')
            && (p.bytes()).all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    };
    r.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// 是不是自动发的试用版的名字。外面来的名字都要先过这一关，才能拼进网址。
pub fn is_release(name: &str) -> bool {
    const LIKE: &str = "dev-0000-00-00-000000-xxxxxxx";
    name.len() == LIKE.len()
        && name.bytes().zip(LIKE.bytes()).all(|(c, like)| match like {
            b'0' => c.is_ascii_digit(),
            b'x' => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
            _ => c == like,
        })
}

/// 这一版的下载页，只由我们自己拼。
pub fn release_page(repo: &str, name: &str) -> Option<String> {
    (is_repo(repo) && is_release(name))
        .then(|| format!("https://github.com/{repo}/releases/tag/{name}"))
}

/// 一种安装包：给谁的，文件名在“版本号-发布名”前面、后面各加什么。
#[derive(Debug, PartialEq, Eq)]
pub struct Kind {
    pub id: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub before: &'static str,
    pub after: &'static str,
}
const fn kind(
    id: &'static str,
    (os, arch): (&'static str, &'static str),
    before: &'static str,
    after: &'static str,
) -> Kind {
    Kind {
        id,
        os,
        arch,
        before,
        after,
    }
}

/// 和打包时起的名字一致，`packaging/test_packaging.py` 核对（按这里的写法读，一行一种）。
/// 临时签名的（`-test`）不能装在旧的上面。
#[rustfmt::skip]
pub const KINDS: &[Kind] = &[
    kind("deb", ("linux", "x86_64"), "wishledger_", "_amd64.deb"),
    kind("tar", ("linux", "x86_64"), "wishledger-", "-linux-amd64.tar.gz"),
    kind("mac", ("macos", "aarch64"), "wishledger-", "-macos-arm64.zip"),
    kind("apk", ("android", "aarch64"), "wishledger-", "-android-arm64.apk"),
    kind("apk-test", ("android", "aarch64"), "wishledger-", "-android-arm64-test-signed.apk"),
    kind("apk", ("android", "x86_64"), "wishledger-", "-android-x86_64.apk"),
    kind("apk-test", ("android", "x86_64"), "wishledger-", "-android-x86_64-test-signed.apk"),
];

/// 给这台设备的几种。
pub fn our_kinds() -> impl Iterator<Item = &'static Kind> {
    use std::env::consts::{ARCH, OS};
    KINDS.iter().filter(|k| k.os == OS && k.arch == ARCH)
}

/// 一个安装包。三样都核对过才造得出来，所以文件名和网址里只有我们自己写的和核对过的字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    release: String,
    number: String,
    kind: &'static Kind,
}

impl Package {
    pub fn new(release: &str, number: &str, kind: &'static Kind) -> Option<Self> {
        let parts: Vec<&str> = number.split('.').collect();
        let is_number = parts.len() == 3
            && (parts.iter())
                .all(|p| (1..=5).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_digit()));
        (is_release(release) && is_number).then(|| Self {
            release: release.into(),
            number: number.into(),
            kind,
        })
    }

    pub fn file(&self) -> String {
        let Kind { before, after, .. } = self.kind;
        format!("{before}{}-{}{after}", self.number, self.release)
    }

    /// 直接下载的网址，只由我们自己拼。
    pub fn url(&self, repo: &str) -> Option<String> {
        is_repo(repo).then(|| {
            format!(
                "https://github.com/{repo}/releases/download/{}/{}",
                self.release,
                self.file()
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_only_from_our_own_addresses() {
        const NAME: &str = "dev-2026-12-29-071205-60f1008";
        let deb = &KINDS[0];
        let p = Package::new(NAME, "0.1.0", deb).unwrap();
        assert_eq!(
            p.url("someone/something").unwrap(),
            format!(
                "https://github.com/someone/something/releases/download/{NAME}/wishledger_0.1.0-{NAME}_amd64.deb"
            )
        );
        assert_eq!(p.url("someone/../x"), None);
        for bad in [
            "",
            "0.1",
            "0.1.0.0",
            "0.1.x",
            "0.1.",
            "../1.0",
            "0.1.123456",
        ] {
            assert_eq!(Package::new(NAME, bad, deb), None, "{bad}");
        }
        assert_eq!(Package::new("v1.0", "0.1.0", deb), None);
    }

    #[test]
    fn only_our_own_addresses() {
        let page = |name| release_page("someone/some.thing", name);
        assert_eq!(
            page("dev-2026-12-29-071205-60f1008").unwrap(),
            "https://github.com/someone/some.thing/releases/tag/dev-2026-12-29-071205-60f1008"
        );
        for bad in [
            "",
            "v1.0",
            "dev-2026-12-29-071205-60f100",
            "dev-2026-12-29-071205-60F1008",
            "dev-2026-12-29-071205-60f1008/",
            "dev-2026-12-29-07120x-60f1008",
            "dev-2026-12-29-071205-../../x",
            "dev-2026-12-29-0712０-60f1008",
        ] {
            assert_eq!(page(bad), None, "{bad}");
        }
        for bad in ["", "a", "a/b/c", "a/..", "a/b?x", "/b", "a/b#", "a b/c"] {
            assert_eq!(
                release_page(bad, "dev-2026-12-29-071205-60f1008"),
                None,
                "{bad}"
            );
        }
    }
}
