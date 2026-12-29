//! 登录后自动启动：在用户的配置里写一个文件，桌面登录后照它启动。Linux 上是 XDG autostart，
//! Mac 上是 launchd 的 LaunchAgent：不用签名也能用，在系统设置的“登录项”里看得到、关得掉。
//! 默认没有；只有用户在托盘菜单、关窗口的询问框或命令行里打开才写。

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use crate::notices::markup;

#[path = "../../core/src/autostart.rs"]
#[allow(dead_code)]
mod shared;
use shared::{LAUNCH_AGENT, config_dir, launch_arguments, quoted, this_program};

#[derive(Debug, Clone, PartialEq)]
pub enum Autostart {
    Off,
    On,
    /// 打开着，但启动的是另一处的程序
    Other(PathBuf),
    /// 不是我们写的文件（如桌面的设置里加的），不去动它
    Foreign,
}

/// 我们写的文件里有这个。
const MARK: &str = "X-Wishledger-Autostart";

/// 文件是哪一种。
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Xdg,
    LaunchAgent,
}

/// 一个数据目录的登录后自动启动。
pub struct Entry {
    kind: Kind,
    file: PathBuf,
    program: PathBuf,
    args: Vec<String>,
    /// 不是默认的数据目录时，是哪个
    other: Option<String>,
}

impl Entry {
    /// `other`：不是默认的数据目录时，是哪个和它的编号，各写各的文件。
    pub fn new(other: Option<(&str, u64)>, args: Vec<String>) -> Result<Self, String> {
        let program = this_program()?;
        let (kind, dir) = match cfg!(target_os = "macos") {
            true => (Kind::LaunchAgent, "LaunchAgents"),
            false => (Kind::Xdg, "autostart"),
        };
        Ok(Self::at(
            kind,
            &config_dir()?.join(dir),
            program,
            other,
            args,
        ))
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
            Kind::LaunchAgent => (LAUNCH_AGENT, "plist"),
        };
        let file = match other {
            None => format!("{start}.{end}"),
            Some((_, id)) => format!("{start}-{id:016x}.{end}"),
        };
        Self {
            kind,
            file: dir.join(file),
            program,
            args,
            other: other.map(|(which, _)| which.into()),
        }
    }

    /// 登录后启动的程序，打开之前要由 `wishledger` 核对。
    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn state(&self) -> Autostart {
        let f = self.parse(&fs::read_to_string(&self.file).unwrap_or_default());
        match f.program {
            _ if !f.starts => Autostart::Off,
            Some(p) if f.ours && p == self.program => Autostart::On,
            Some(p) if f.ours => Autostart::Other(p),
            _ => Autostart::Foreign,
        }
    }

    fn parse(&self, text: &str) -> Parsed {
        match self.kind {
            Kind::Xdg => parse(text),
            Kind::LaunchAgent => parse_agent(text),
        }
    }

    /// 打开之前要核对过 `program` 能不能自动运行。
    pub fn set(&self, on: bool) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("{}：{e}", self.file.display());
        match fs::read(&self.file) {
            Ok(t) if !self.parse(&String::from_utf8_lossy(&t)).ours => {
                return Err(format!(
                    "{} 不是 wishledger 写的，没有动它。不要它了就自己删掉再试",
                    self.file.display()
                ));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e)),
            _ => {}
        }
        if on {
            let text = self.text()?;
            return self.write(&text).map_err(failed);
        }
        match fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
            _ => Ok(()),
        }
    }

    /// 原来写的程序已经不在了（换了位置），该改成现在这个。
    /// 还在的不动，免得试用另一份时把平时用的换掉。
    pub fn is_outdated(&self) -> bool {
        matches!(self.state(), Autostart::Other(p) if !p.is_file())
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
        let name = match &self.other {
            None => "wishledger".into(),
            // 是解开链接之后的，和 `args` 里的可能不同，也要查有没有特殊字符
            Some(which) => format!("wishledger（{}）", quoted(which)?.trim_matches('"')),
        };
        Ok(format!(
            "[Desktop Entry]
Type=Application
Name={name}
Comment=登录后在托盘里启动，按时运行应用
Exec={exec} --hidden
TryExec={program}
Icon=wishledger-desktop
Terminal=false
StartupNotify=false
X-GNOME-Autostart-enabled=true
X-KDE-autostart-after=panel
{MARK}=true
"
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
<!-- {MARK} -->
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

#[derive(Default)]
struct Parsed {
    ours: bool,
    /// 登录后会启动：有命令，也没有在桌面的设置里关掉
    starts: bool,
    program: Option<PathBuf>,
}

fn parse(text: &str) -> Parsed {
    let (mut f, mut off) = (Parsed::default(), false);
    let lines = text.lines().map(str::trim);
    let lines = lines.skip_while(|l| *l != "[Desktop Entry]").skip(1);
    for l in lines.take_while(|l| !l.starts_with('[')) {
        let Some((k, v)) = l.split_once('=') else {
            continue;
        };
        match (k.trim(), v.trim()) {
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => off = true,
            ("Exec", _) => f.starts = true,
            ("TryExec", v) => f.program = Some(v.into()),
            (MARK, _) => f.ours = true,
            _ => {}
        }
    }
    f.starts &= !off;
    f
}

/// 在系统设置里关掉的，记在别处，这里看不出来。
fn parse_agent(text: &str) -> Parsed {
    Parsed {
        ours: text.contains(MARK),
        starts: text.contains("<key>Program") && !text.contains("<key>Disabled</key>"),
        program: launch_arguments(text).first().map(PathBuf::from),
    }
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
        assert!(text.contains("<string>io.github.wishledger.wishledger</string>"));
        assert!(text.contains(
            "a &amp; &lt;b&gt;&#39;s/wishledger-desktop</string>\n\t\t<string>--hidden<"
        ));
        // 换了位置，原来的不在了才改
        let moved = at(Path::new("/new"), None, vec![]);
        assert_eq!(moved.state(), Autostart::Other(program));
        assert!(moved.is_outdated());
        moved.set(true).unwrap();
        assert_eq!(moved.state(), Autostart::On);
        let other = at(Path::new("/new"), Some(("/d", 7)), args("/d"));
        assert_eq!(other.state(), Autostart::Off);
        other.set(true).unwrap();
        moved.set(false).unwrap();
        assert_eq!(moved.state(), Autostart::Off);
        assert_eq!(other.state(), Autostart::On);
        // 别的程序写的不动
        let foreign = text.replace(MARK, "");
        fs::write(&e.file, &foreign).unwrap();
        assert_eq!(e.state(), Autostart::Foreign);
        assert!(e.set(true).is_err() && e.set(false).is_err());
        assert_eq!(fs::read_to_string(&e.file).unwrap(), foreign);
        fs::remove_file(&e.file).unwrap();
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
        assert_eq!(e.state(), Autostart::Other(old.clone()));
        assert!(!e.is_outdated());
        fs::remove_file(&old).unwrap();
        assert!(e.is_outdated());
        e.set(true).unwrap();
        assert!(e.state() == Autostart::On && !e.is_outdated());
        // 没有打开的，不会因此打开
        e.set(false).unwrap();
        assert!(!e.is_outdated());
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
        ] {
            fs::write(&e.file, off).unwrap();
            assert!(e.state() == Autostart::Off && !e.is_outdated());
            e.set(true).unwrap();
            assert_eq!(e.state(), Autostart::On);
        }
    }

    #[test]
    fn files_written_by_others_are_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let e = entry(d.path(), Path::new("/a"));
        fs::create_dir(d.path().join("autostart")).unwrap();
        // 桌面的设置里加的，是安装的那份 .desktop 的副本
        let copy = include_str!("../wishledger-desktop.desktop");
        for (text, state) in [
            (copy.to_string(), Autostart::Foreign),
            (format!("{copy}Hidden=true\n"), Autostart::Off),
            ("乱写".into(), Autostart::Off),
        ] {
            fs::write(&e.file, &text).unwrap();
            assert_eq!(e.state(), state);
            assert!(e.set(true).is_err() && e.set(false).is_err());
            assert_eq!(fs::read_to_string(&e.file).unwrap(), text);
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
        // 和经符号链接指到的目录名里有换行的
        for (which, arg) in [("/$x", "/$x"), ("/a\nHidden=true", "/link")] {
            let bad = Entry::at(
                Kind::Xdg,
                &d.path().join("autostart"),
                "/a".into(),
                Some((which, 8)),
                args(arg),
            );
            assert!(bad.set(true).is_err());
            assert!(!bad.file.exists());
        }
    }
}
