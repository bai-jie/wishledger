//! 这是哪一版。桌面版也用这个文件（`crates/desktop/src/main.rs`）。

use std::sync::OnceLock;

/// 给人看的版本。打包时用环境变量 `WISHLEDGER_BUILD` 写进发布的名字，如 `dev-2026-12-29-071205-60f1008`：
/// 提交时间（UTC）和提交号，见 `packaging/dev_release.py`。没有就是自己编译的。
pub fn version() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        let build = option_env!("WISHLEDGER_BUILD").filter(|b| !b.is_empty());
        let number = env!("CARGO_PKG_VERSION");
        build.map_or(format!("{number}（自己编译的）"), |b| {
            format!("{number}（{b}）")
        })
    })
}
