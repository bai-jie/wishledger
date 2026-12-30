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

#[cfg(test)]
mod tests {
    use super::*;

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
