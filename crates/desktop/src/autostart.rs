//! 登录后自动启动：在用户的配置里写一个文件，桌面登录后照它启动。Linux 上是 XDG autostart，
//! Mac 上是 launchd 的 LaunchAgent：不用签名也能用，在系统设置的“登录项”里看得到、关得掉。
//! 默认没有；只有用户在托盘菜单、关窗口的询问框或命令行里打开才写。

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use crate::{
    notices::markup,
    places::{config_dir, quoted, this_program},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Autostart {
    Off,
    On,
    /// 打开着，但启动的是另一处的程序
    Other(PathBuf),
}

/// 文件是哪一种。
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Xdg,
    LaunchAgent,
}

/// 一个数据目录的开机启动。
pub struct Entry {
    kind: Kind,
    file: PathBuf,
    program: PathBuf,
    args: Vec<String>,
    /// 在桌面的设置里看到的名字
    name: String,
}

impl Entry {
    /// `other`：不是默认的数据目录时，是哪个和它的编号，各写各的文件。
    pub fn new(other: Option<(&str, u64)>, args: Vec<String>) -> Result<Self, String> {
        let program = this_program()?;
        if !cfg!(target_os = "macos") {
            let dir = config_dir()?.join("autostart");
            return Ok(Self::at(Kind::Xdg, &dir, program, other, args));
        }
        let home = std::env::home_dir().ok_or("不知道个人文件夹在哪")?;
        let dir = home.join("Library/LaunchAgents");
        Ok(Self::at(Kind::LaunchAgent, &dir, program, other, args))
    }

    fn at(
        kind: Kind,
        dir: &Path,
        program: PathBuf,
        other: Option<(&str, u64)>,
        args: Vec<String>,
    ) -> Self {
        let (start, end) = match kind {
            Kind::Xdg => ("wishledger-desktop", "desktop"),
            Kind::LaunchAgent => ("io.github.bai-jie.wishledger", "plist"),
        };
        let (file, name) = match other {
            None => (format!("{start}.{end}"), "wishledger".into()),
            Some((which, id)) => (
                format!("{start}-{id:016x}.{end}"),
                format!("wishledger（{which}）"),
            ),
        };
        Self {
            kind,
            file: dir.join(file),
            program,
            args,
            name,
        }
    }

    pub fn state(&self) -> Autostart {
        let Ok(text) = fs::read_to_string(&self.file) else {
            return Autostart::Off;
        };
        let program = match self.kind {
            Kind::Xdg => program_in(&text),
            Kind::LaunchAgent => program_in_agent(&text),
        };
        match program {
            None => Autostart::Off,
            Some(p) if p == self.program => Autostart::On,
            Some(p) => Autostart::Other(p),
        }
    }

    pub fn set(&self, on: bool) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("{}：{e}", self.file.display());
        if on {
            let text = self.text()?;
            return self.write(&text).map_err(failed);
        }
        match fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
            _ => Ok(()),
        }
    }

    /// 启动时调用：原来写的程序已经不在了（换了位置），就改成现在这个。
    /// 还在的不动，免得试用另一份时把平时用的换掉。
    pub fn correct(&self) -> Result<(), String> {
        match self.state() {
            Autostart::Other(p) if !p.is_file() => self.set(true),
            _ => Ok(()),
        }
    }

    fn text(&self) -> Result<String, String> {
        let program = self.program.to_str().ok_or("路径不是有效的文字")?;
        if self.kind == Kind::LaunchAgent {
            return self.agent(program);
        }
        let mut exec = quoted(program)?;
        for a in &self.args {
            exec.push(' ');
            exec += &quoted(a)?;
        }
        // 数据目录也在 `args` 里，名字里不会有要转义的
        Ok(format!(
            "[Desktop Entry]
Type=Application
Name={}
Comment=登录后在托盘里启动，按时运行应用
Exec={exec} --hidden
TryExec={program}
Icon=wishledger-desktop
Terminal=false
StartupNotify=false
X-GNOME-Autostart-enabled=true
X-KDE-autostart-after=panel
",
            self.name
        ))
    }

    fn agent(&self, program: &str) -> Result<String, String> {
        // 刚下载、还没移过地方的，系统从一个临时的位置运行它，下次就不在了
        if program.contains("/AppTranslocation/") {
            return Err("先把 wishledger.app 移到“应用程序”文件夹，重新打开再试".into());
        }
        let label = self.file.file_stem().unwrap_or_default().to_string_lossy();
        let mut args = String::new();
        let all = [program].into_iter().chain(self.args.iter().map(|a| &**a));
        for a in all.chain(["--hidden"]) {
            if a.chars().any(char::is_control) {
                return Err(format!("路径里有控制字符，不能设成开机启动：{a:?}"));
            }
            args += &format!("\t\t<string>{}</string>\n", markup(a));
        }
        // AbandonProcessGroup：桌面版退出后，常驻进程还要做完手头的运行，不能一起杀掉
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
{args}	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>AbandonProcessGroup</key>
	<true/>
</dict>
</plist>
"#
        ))
    }

    /// 先写好再换上：不会留下写了一半的。
    fn write(&self, text: &str) -> std::io::Result<()> {
        let dir = self.file.parent().expect("在 autostart 里");
        fs::create_dir_all(dir)?;
        // 结尾不对，桌面不认
        let new = self.file.with_extension("new");
        let done = fs::File::create(&new)
            .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
            .and_then(|()| fs::rename(&new, &self.file));
        if done.is_err() {
            let _ = fs::remove_file(&new);
        }
        done
    }
}

/// 文件里启动的是哪个程序；在桌面的设置里关掉了的不算。
fn program_in(text: &str) -> Option<PathBuf> {
    let mut program = None;
    let lines = text.lines().map(str::trim);
    let lines = lines.skip_while(|l| *l != "[Desktop Entry]").skip(1);
    for l in lines.take_while(|l| !l.starts_with('[')) {
        let Some((k, v)) = l.split_once('=') else {
            continue;
        };
        match (k.trim(), v.trim()) {
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => return None,
            ("TryExec", v) => program = Some(v.into()),
            _ => {}
        }
    }
    program
}

/// 我们写的 LaunchAgent 里启动的是哪个程序。在系统设置里关掉的，记在别处，这里看不出来。
fn program_in_agent(text: &str) -> Option<PathBuf> {
    if text.contains("<key>Disabled</key>") {
        return None;
    }
    let (_, rest) = text.split_once("<key>ProgramArguments</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    let (program, _) = rest.split_once("</string>")?;
    let program = (program.replace("&lt;", "<").replace("&gt;", ">"))
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    Some(program.replace("&amp;", "&").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(config: &Path, program: &Path) -> Entry {
        let dir = config.join("autostart");
        Entry::at(Kind::Xdg, &dir, program.into(), None, vec![])
    }

    #[test]
    fn a_launch_agent_is_written_and_read_back() {
        let d = tempfile::tempdir().unwrap();
        let program = d.path().join("a & <b>'s/wishledger-desktop");
        let args = |s: &str| vec!["--data-dir".to_string(), s.to_string()];
        let at = |program: &Path, other, args| {
            Entry::at(Kind::LaunchAgent, d.path(), program.into(), other, args)
        };
        let e = at(&program, None, vec![]);
        assert_eq!(e.state(), Autostart::Off);
        e.set(true).unwrap();
        assert_eq!(e.state(), Autostart::On);
        let text = fs::read_to_string(&e.file).unwrap();
        assert!(text.contains("<string>io.github.bai-jie.wishledger</string>"));
        assert!(text.contains(
            "a &amp; &lt;b&gt;&#39;s/wishledger-desktop</string>\n\t\t<string>--hidden<"
        ));
        // 换了位置，原来的不在了才改
        let moved = at(Path::new("/new"), None, vec![]);
        assert_eq!(moved.state(), Autostart::Other(program));
        moved.correct().unwrap();
        assert_eq!(moved.state(), Autostart::On);
        let other = at(Path::new("/new"), Some(("/d", 7)), args("/d"));
        assert_eq!(other.state(), Autostart::Off);
        other.set(true).unwrap();
        moved.set(false).unwrap();
        assert_eq!(moved.state(), Autostart::Off);
        assert_eq!(other.state(), Autostart::On);
        // 临时的位置不写
        let temporary = Path::new("/private/var/folders/x/AppTranslocation/y/wishledger-desktop");
        assert!(at(temporary, None, vec![]).set(true).is_err());
        assert_eq!(moved.state(), Autostart::Off);
    }

    #[test]
    fn turning_it_off_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let config = d.path().join("config");
        let e = entry(&config, Path::new("/opt/a b/wishledger-desktop"));
        assert_eq!(e.state(), Autostart::Off);
        e.set(false).unwrap();
        e.set(true).unwrap();
        assert_eq!(e.state(), Autostart::On);
        let text = fs::read_to_string(&e.file).unwrap();
        assert!(text.contains("\nExec=\"/opt/a b/wishledger-desktop\" --hidden\n"));
        e.set(true).unwrap();
        e.set(false).unwrap();
        assert_eq!(e.state(), Autostart::Off);
        let left = fs::read_dir(config.join("autostart")).unwrap().count();
        assert_eq!(left, 0);
    }

    #[test]
    fn only_a_missing_program_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let (old, new) = (d.path().join("old"), d.path().join("new"));
        fs::write(&old, "").unwrap();
        fs::write(&new, "").unwrap();
        entry(d.path(), &old).set(true).unwrap();
        let e = entry(d.path(), &new);
        e.correct().unwrap();
        assert_eq!(e.state(), Autostart::Other(old.clone()));
        fs::remove_file(&old).unwrap();
        e.correct().unwrap();
        assert_eq!(e.state(), Autostart::On);
        // 没有打开的，不会因此打开
        e.set(false).unwrap();
        e.correct().unwrap();
        assert_eq!(e.state(), Autostart::Off);
    }

    #[test]
    fn turned_off_in_the_desktop_settings_counts_as_off() {
        let d = tempfile::tempdir().unwrap();
        let e = entry(d.path(), Path::new("/a"));
        e.set(true).unwrap();
        let text = fs::read_to_string(&e.file).unwrap();
        for off in [
            text.replace("enabled=true", "enabled=false"),
            format!("{text}Hidden=true\n"),
            "乱写".into(),
        ] {
            fs::write(&e.file, off).unwrap();
            assert_eq!(e.state(), Autostart::Off);
            e.correct().unwrap();
            assert_eq!(e.state(), Autostart::Off);
        }
    }

    #[test]
    fn each_data_dir_has_its_own_file() {
        let d = tempfile::tempdir().unwrap();
        let args = |s: &str| vec!["--data-dir".to_string(), s.to_string()];
        let a = entry(d.path(), Path::new("/a"));
        let b = Entry::at(
            Kind::Xdg,
            &d.path().join("autostart"),
            "/a".into(),
            Some(("/d 1", 7)),
            args("/d 1"),
        );
        a.set(true).unwrap();
        assert_eq!(b.state(), Autostart::Off);
        b.set(true).unwrap();
        a.set(false).unwrap();
        assert_eq!(b.state(), Autostart::On);
        let text = fs::read_to_string(&b.file).unwrap();
        assert!(text.contains("Exec=\"/a\" \"--data-dir\" \"/d 1\" --hidden\n"));
        assert!(text.contains("Name=wishledger（/d 1）\n"));
        // 写不进命令的路径：不写，也不留下半个文件
        let bad = Entry::at(
            Kind::Xdg,
            &d.path().join("autostart"),
            "/a".into(),
            Some(("/$x", 8)),
            args("/$x"),
        );
        assert!(bad.set(true).is_err());
        assert!(!bad.file.exists());
    }
}
