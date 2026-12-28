//! 数据目录和 `~` 在哪里，和写开机启动的文件时用的路径。
//! 桌面版也用这个文件（`crates/desktop/src/main.rs`），两边才会算出同一个。

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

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

/// 用户的配置放在哪里（开机启动的文件在里面），和 `--home` 无关。
pub fn config_dir() -> Result<PathBuf, String> {
    let set = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    set.filter(|p| p.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".config")))
        .ok_or("不知道个人文件夹在哪".into())
}

/// 正在运行的这个程序在哪里，写进开机启动里：更新之后也要还在。
pub fn this_program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("不知道自己在哪里：{e}"))?;
    if !exe.is_file() {
        return Err("程序文件被换掉了，请重新打开再试".into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    Ok(lasting(&exe, &path, Path::new("/nix/store")))
}

/// nix 更新后换一个目录，旧的迟早被清掉：改用 PATH 里指向它、又不在 `store` 里的那个链接。
fn lasting(exe: &Path, path: &OsStr, store: &Path) -> PathBuf {
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else {
        return exe.into();
    };
    if !exe.starts_with(store) {
        return exe.into();
    }
    // nixpkgs 把原来的程序改名叫 `.名字-wrapped`，外面包一层
    let name = name.to_string_lossy();
    let name = (name.strip_prefix('.'))
        .and_then(|n| n.strip_suffix("-wrapped"))
        .unwrap_or(&name);
    let own = dir.join(name);
    std::env::split_paths(path)
        .filter(|d| d.is_absolute() && !d.starts_with(store))
        .map(|d| d.join(name))
        .find(|p| {
            p.canonicalize()
                .is_ok_and(|p| p.starts_with(store) && p == own)
        })
        .unwrap_or(own)
}

/// 放进双引号里，写在启动命令中。开机启动的文件由好几种程序解释，
/// 转义的规则不完全一样，所以有特殊字符的干脆不接受。
pub fn quoted(s: &str) -> Result<String, String> {
    if let Some(c) = (s.chars()).find(|c| c.is_control() || "\"\\`$%".contains(*c)) {
        return Err(format!("路径里有 {c:?}，不能设成开机启动：{s:?}"));
    }
    Ok(format!("\"{s}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nix_program_is_found_through_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, bin) = (root.join("store"), root.join("store/abc/bin"));
        let profile = root.join("profile");
        for d in [&bin, &profile] {
            std::fs::create_dir_all(d).unwrap();
        }
        let (own, inner) = (bin.join("app"), bin.join(".app-wrapped"));
        for f in [&own, &inner] {
            std::fs::write(f, "").unwrap();
        }
        let path = std::env::join_paths([&bin, &profile]).unwrap();
        // 不在 profile 里（如 nix run）：只有它自己
        assert_eq!(lasting(&inner, &path, &store), own);
        std::os::unix::fs::symlink(&own, profile.join("app")).unwrap();
        assert_eq!(lasting(&inner, &path, &store), profile.join("app"));
        assert_eq!(lasting(&own, &path, &store), profile.join("app"));
        // 别的地方装的原样用
        assert_eq!(lasting(&own, &path, Path::new("/nix/store")), own);
    }

    #[test]
    fn odd_characters_are_refused_in_commands() {
        assert_eq!(quoted("/a b/程序").unwrap(), "\"/a b/程序\"");
        for bad in ["a\"b", "a\\b", "a`b", "$HOME", "%h", "a\nb"] {
            assert!(quoted(bad).is_err(), "{bad}");
        }
    }
}
