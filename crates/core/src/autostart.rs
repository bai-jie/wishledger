//! 登录后自动启动：命令行和桌面版写文件时共用的部分，和 agent 会话开始前的核对。
//! 桌面版也用这个文件（`crates/desktop/src/main.rs`），所以只用标准库和 libc。
//!
//! 写进去的程序以后在沙箱外自动运行，不能放在别人或 agent 能写的地方。

use std::{
    ffi::OsStr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// 用户的配置放在哪里（自动启动的文件在里面），和 `--home` 无关。
pub fn config_dir() -> Result<PathBuf, String> {
    let set = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    set.filter(|p| p.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".config")))
        .ok_or("不知道个人文件夹在哪".into())
}

/// 正在运行的这个程序在哪里：更新之后也要还在。
pub fn this_program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("不知道自己在哪里：{e}"))?;
    if !exe.is_file() {
        return Err("程序文件被换掉了，请重新打开再试".into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    Ok(lasting(&exe, &path, Path::new(STORE)))
}

const STORE: &str = "/nix/store";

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
        .find(|p| p.canonicalize().is_ok_and(|p| p == own))
        .unwrap_or(own)
}

/// 放进双引号里，写在启动命令中。这些文件由好几种程序解释，
/// 转义的规则不完全一样，所以有特殊字符的干脆不接受。
pub fn quoted(s: &str) -> Result<String, String> {
    if let Some(c) = (s.chars()).find(|c| c.is_control() || "\"\\`$%".contains(*c)) {
        return Err(format!("路径里有 {c:?}，不能设成登录后自动启动：{s:?}"));
    }
    Ok(format!("\"{s}\""))
}

/// 别的用户换得掉它就不行：它自己和每一级目录，按写法和按实际位置都查。
pub fn check_place(program: &Path) -> Result<(), String> {
    let real = program
        .canonicalize()
        .map_err(|e| format!("{}：{e}", program.display()))?;
    // SAFETY: 没有参数，不会失败
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    for p in program.ancestors().chain(real.ancestors()) {
        // 组能写，但组里只有 nix 自己的构建用户
        if p == Path::new(STORE) {
            continue;
        }
        let m = p
            .symlink_metadata()
            .map_err(|e| format!("{}：{e}", p.display()))?;
        // 在用户 namespace 里，系统的文件看起来属于 nobody
        let owner = [0, uid, 65534].contains(&m.uid());
        let group = m.mode() & 0o020 != 0 && ![0, gid].contains(&m.gid());
        // 符号链接的权限位不起作用
        let writable = !m.is_symlink() && (group || m.mode() & 0o002 != 0);
        if !owner || writable {
            return Err(format!(
                "{} 在别的用户也能写的地方（{}），可能被换掉，不能设成登录后自动启动。请先装到固定的地方，如 ~/.local/bin/",
                program.display(),
                p.display()
            ));
        }
    }
    Ok(())
}

/// 现在设了登录后启动哪些程序：（哪个文件写的，程序）。不管是不是我们写的。
pub fn programs(config: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut all = vec![];
    for (dir, end) in [("autostart", ".desktop"), ("systemd/user", ".service")] {
        let Ok(files) = std::fs::read_dir(config.join(dir)) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if !name.starts_with("wishledger") || !name.ends_with(end) {
                continue;
            }
            let text = std::fs::read(f.path()).unwrap_or_default();
            for l in String::from_utf8_lossy(&text).lines() {
                let Some((key, value)) = l.split_once('=') else {
                    continue;
                };
                let found = match key.trim() {
                    "TryExec" => vec![value.trim().into()],
                    "Exec" | "ExecStart" => commands(value),
                    _ => continue,
                };
                all.extend(found.into_iter().map(|p| (f.path(), p)));
            }
        }
    }
    all
}

/// 启动命令里写了绝对路径的程序；数据目录和 `~` 不算。
fn commands(line: &str) -> Vec<PathBuf> {
    let mut words = vec![String::new()];
    let (mut quote, mut chars) = (false, line.trim().chars());
    while let Some(c) = chars.next() {
        let word = words.last_mut().expect("至少一个");
        match c {
            '"' => quote = !quote,
            '\\' => word.extend(chars.next()),
            c if c.is_whitespace() && !quote => words.push(String::new()),
            c => word.push(c),
        }
    }
    let mut found = vec![];
    let mut before = "";
    for w in &words {
        // systemd 的命令前面可以有这些字符
        let p = w.trim_start_matches(['@', '-', ':', '+', '!']);
        if p.starts_with('/') && !["--data-dir", "--home"].contains(&before) {
            found.push(p.into());
        }
        before = w;
    }
    found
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
        assert_eq!(lasting(&own, &path, Path::new(STORE)), own);
    }

    #[test]
    fn odd_characters_are_refused_in_commands() {
        assert_eq!(quoted("/a b/程序").unwrap(), "\"/a b/程序\"");
        for bad in ["a\"b", "a\\b", "a`b", "$HOME", "%h", "a\nb"] {
            assert!(quoted(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn places_others_can_write_are_refused() {
        // 临时目录谁都能写：清理后别人能建出同名的
        let t = tempfile::tempdir_in("/tmp").unwrap();
        let p = t.path().join("wishledger");
        std::fs::write(&p, "").unwrap();
        assert!(check_place(&p).unwrap_err().contains("/tmp"));
        assert!(check_place(&t.path().join("没有")).is_err());
        assert_eq!(check_place(Path::new("/proc/version")), Ok(()));
    }

    #[test]
    fn finds_what_starts_at_login() {
        let t = tempfile::tempdir().unwrap();
        let write = |f: &str, text: &str| {
            let f = t.path().join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        };
        assert!(programs(t.path()).is_empty());
        write(
            "autostart/wishledger-desktop.desktop",
            "[Desktop Entry]\nExec=\"/a b/d\" \"--data-dir\" \"/data\" --wishledger /w --hidden\nTryExec=/a b/d\n",
        );
        write(
            "systemd/user/wishledger-1.service",
            "[Service]\nExecStart=-\"/s\" --home /h serve\n",
        );
        write("autostart/other.desktop", "Exec=/x\n");
        let mut found: Vec<_> = (programs(t.path()).into_iter())
            .map(|(_, p)| p.display().to_string())
            .collect();
        found.sort();
        found.dedup();
        assert_eq!(found, ["/a b/d", "/s", "/w"]);
    }
}
