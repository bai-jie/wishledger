//! 数据目录和 `~` 在哪里。桌面版也用这个文件（`crates/desktop/src/main.rs`），两边才会算出同一个。

use std::path::{Path, PathBuf};

fn default_data_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/wishledger")
    } else {
        home.join(".local/share/wishledger")
    }
}

/// 参数里写的，没写就是默认的：数据目录、`~`。
pub fn places(data_dir: Option<&Path>, home: Option<&Path>) -> Result<(PathBuf, PathBuf), String> {
    let absolute = |p| std::path::absolute(p).map_err(|e| e.to_string());
    let home = match home {
        Some(h) => absolute(h)?,
        None => std::env::home_dir().ok_or("不知道个人文件夹在哪，请用 --home 指定")?,
    };
    if !home.is_dir() {
        return Err(format!("home {} 不是目录", home.display()));
    }
    let data = match data_dir {
        Some(d) => absolute(d)?,
        None => default_data_dir(&home),
    };
    Ok((data, home))
}
