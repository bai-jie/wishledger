//! 窗口能去哪里，和常驻进程不在时窗口里显示什么。

use std::path::{Path, PathBuf};

use tauri::Url;

use crate::{
    notices::markup,
    version::{Package, is_release, our_kinds},
};

/// 说明页，不经常驻进程。没有脚本，按钮是链接，由 `check` 认出来。
pub const SCHEME: &str = "desktop";
pub const OWN: &str = "desktop://localhost/";

#[derive(Debug, PartialEq)]
pub enum Go {
    Yes,
    No,
    Retry,
    Quit,
    /// 打开数据目录
    Folder,
    /// 用浏览器打开这一版的下载页
    Release(String),
    /// 用浏览器下载这个安装包
    Download(Package),
}

fn is_from(url: &Url, origin: Option<&str>) -> bool {
    url.scheme() == "http" && origin.is_some_and(|o| url.origin().ascii_serialization() == o)
}

/// 窗口里是不是开着别的设备。上面一条是常驻进程自己的，下面的框里是那台设备的页面，不可信
/// （docs/devices.md 的“打开另一台的页面”）。
pub fn is_there(url: &Url, origin: Option<&str>) -> bool {
    let key = url.path().strip_prefix("/there/");
    is_from(url, origin)
        && key.is_some_and(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// 窗口只能停在常驻进程给的地址（`origin`）和说明页上。
/// 别的一律不去；交给浏览器的只有我们自己的下载页。
///
/// 框里的页面要去哪里也会问到这里，分不出是谁要去。`there` 是 `is_there`：开着别的设备时，
/// 我们自己的页面上没有要外壳做事的按钮，要的只会是那台设备。
pub fn check(url: &Url, origin: Option<&str>, there: bool) -> Go {
    if url.scheme() == SCHEME && url.host_str() == Some("localhost") {
        return match url.path() {
            "/" => Go::Yes,
            _ if there => Go::No,
            "/retry" => Go::Retry,
            "/quit" => Go::Quit,
            // 界面里的按钮。只说“打开”，打开哪个由总管决定；说明页上没有它
            "/open-data" if origin.is_some() && url.query().is_none() => Go::Folder,
            // 只说是哪一版，网址由我们自己拼
            "/open-release" if origin.is_some() => match url.query() {
                Some(name) if is_release(name) => Go::Release(name.into()),
                _ => Go::No,
            },
            // 只说是哪一版、哪一种、版本号，文件名和网址由我们自己拼
            "/download" if origin.is_some() => match package(url) {
                Some(p) => Go::Download(p),
                None => Go::No,
            },
            _ => Go::No,
        };
    }
    // 下载也先当作去一个新网址
    if may_save(url, origin) {
        return Go::Yes;
    }
    // 那台设备的页面在本机另一个端口上。是哪一个，由外层的 CSP 写死
    let inside = there && url.scheme() == "http" && url.host_str() == Some("localhost");
    let page = url.path() == "/" && (is_from(url, origin) || inside && url.port().is_some());
    match url.query().is_none() && (page || is_there(url, origin)) {
        true => Go::Yes,
        false => Go::No,
    }
}

fn package(url: &Url) -> Option<Package> {
    let [release, kind, number] = (url.query()?.split('&').collect::<Vec<_>>())
        .try_into()
        .ok()?;
    Package::new(release, number, our_kinds().find(|k| k.id == kind)?)
}

/// 导出的历史：界面自己生成的内容才能存成文件。
pub fn may_save(url: &Url, origin: Option<&str>) -> bool {
    url.scheme() == "blob"
        && origin.is_some_and(|o| url.as_str().starts_with(&format!("blob:{o}/")))
}

/// 常驻进程给的网址。只认本机的。
pub fn origin(url: &str) -> Option<(Url, String)> {
    let u: Url = url.parse().ok()?;
    let ok = u.scheme() == "http"
        && u.host_str() == Some("127.0.0.1")
        && u.port().is_some()
        && u.path() == "/"
        && u.fragment().is_some_and(|f| f.starts_with("code="));
    let o = u.origin().ascii_serialization();
    ok.then_some((u, o))
}

/// 登录后直接去哪一页：接在口令后面。
pub fn with_page(mut url: Url, page: &str) -> Url {
    if let Some(code) = url.fragment().map(str::to_string)
        && !page.is_empty()
    {
        url.set_fragment(Some(&format!("{code}/{page}")));
    }
    url
}

/// 现在在哪一页，重新登录后好回来。
pub fn page_of(url: &Url) -> String {
    let f = url.fragment().unwrap_or_default();
    f.strip_prefix('/').unwrap_or_default().to_string()
}

/// 用户要看的那一页：界面登录好之前先记着，常驻进程重启后再回到原来的。
#[derive(Default)]
pub struct Place {
    want: String,
    /// 界面登录好了
    ready: bool,
}

impl Place {
    /// 要打开这一页，空的是留在原来那一页。返回现在就要去的。
    pub fn open(&mut self, page: Option<String>) -> Option<String> {
        let page = page.filter(|p| !p.is_empty())?;
        if self.ready {
            return Some(page);
        }
        self.want = page;
        None
    }
    /// 正要登录，要直接去的那一页。登录好之前还记着，又断了也不会忘。
    pub fn log_in(&mut self) -> String {
        self.ready = false;
        self.want.clone()
    }
    /// 登录好了。返回要去的那一页，登录的时候可能又换了；已经在那一页时再去一次没有影响。
    pub fn loaded(&mut self) -> Option<String> {
        self.ready = true;
        Some(std::mem::take(&mut self.want)).filter(|p| !p.is_empty())
    }
    /// 界面没有了。`at` 是当时的网址。
    pub fn left(&mut self, at: Option<&Url>) {
        if self.ready
            && let Some(u) = at
        {
            self.want = page_of(u);
        }
        self.ready = false;
    }
}

/// 窗口标题：没有托盘和通知时，在任务栏里也看得见。
pub fn title(waiting: usize) -> String {
    match waiting {
        0 => "wishledger".into(),
        n => format!("（{n} 个待批准）wishledger"),
    }
}

/// 导出的文件存到哪里。默认的是“下载”文件夹；没有那个文件夹就存到个人文件夹，再没有就不存。
pub fn save_to(default: &Path, downloads: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    if downloads.is_some_and(|d| d.is_dir() && default.parent() == Some(d)) {
        return Some(default.to_path_buf());
    }
    let home = home.filter(|h| h.is_dir())?;
    let (stem, end) = (default.file_stem()?, default.extension());
    (0..1000)
        .map(|n| {
            let mut name = stem.to_os_string();
            if n > 0 {
                name.push(format!(" ({n})"));
            }
            if let Some(end) = end {
                name.push(".");
                name.push(end);
            }
            home.join(name)
        })
        .find(|p| p.symlink_metadata().is_err())
}

pub enum State<'a> {
    Starting,
    /// 数据是旧格式的，正在换成新的
    Upgrading,
    Stopped {
        own: bool,
        reason: &'a str,
    },
    /// 自己启动的还在运行，只是给不了网址
    NoAddress {
        reason: &'a str,
    },
    Quitting,
}

/// 在别处启动的连不上了：它可能停了，也可能还在运行，不能说应用不运行了。
pub const LOST: &str = "连不上在别处运行的常驻进程";
pub const NO_ADDRESS: &str = "打不开界面";

/// 界面不在时显示的一页。
pub fn page(s: &State) -> String {
    let retry = |text: &str| {
        format!(
            "<p class=buttons><a class=main href=\"{OWN}retry\">{text}</a> <a href=\"{OWN}quit\">退出</a></p>"
        )
    };
    let said = |reason: &str| match reason {
        "" => String::new(),
        r => {
            let clean: String = (r.chars())
                .filter(|c| *c == '\n' || !c.is_control())
                .collect();
            format!("<p>它最后说：</p><pre><bdi>{}</bdi></pre>", markup(&clean))
        }
    };
    let body = match s {
        State::Starting => "<h1>正在启动…</h1>".into(),
        State::Upgrading => {
            "<h1>正在升级数据…</h1><p>数据要换成新的格式，可能要一会儿，请不要关掉。\
             换之前会先备份；中途停了也不要紧，下次打开会从头再来。</p>"
                .into()
        }
        State::Quitting => "<h1>正在退出…</h1><p>等正在进行的运行做完。</p>".into(),
        State::Stopped { own: true, reason } => format!(
            "<h1>常驻进程停了</h1><p>应用现在不会定时运行。已经做过的都在账本里，不会丢；\
             没有写完的字可能要重新写。</p>{}{}",
            said(reason),
            retry("重新启动")
        ),
        State::Stopped { own: false, reason } => format!(
            "<h1>{LOST}</h1><p>它可能停了，也可能还在运行；还在运行的话，应用照常定时运行。\
             它是在终端或别的程序里启动的，或者是刚退出的桌面版留下的，还在做完手头的运行。\
             在那边看过后再点下面的按钮；它已经停了的话，会在这里启动一个。</p>{}{}",
            said(reason),
            retry("重新连接")
        ),
        State::NoAddress { reason } => format!(
            "<h1>{NO_ADDRESS}</h1><p>常驻进程还在运行，应用照常定时运行，只是它没有给出界面的网址。\
             重新启动会先停掉它，等你批准的请求会作废。</p>{}{}",
            said(reason),
            retry("重新启动")
        ),
    };
    format!(
        "<!doctype html><html lang=zh-CN><meta charset=utf-8><title>wishledger</title>\
         <meta name=color-scheme content=\"light dark\"><style>{STYLE}</style><main>{body}</main></html>"
    )
}

/// 只有样式，不许别的。
pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";

const STYLE: &str = "body{font:16px/1.7 system-ui,sans-serif;margin:0;background:light-dark(#f5f7f6,#151918);\
color:light-dark(#111,#eee)}main{max-width:36em;margin:18vh auto 0;padding:0 24px}h1{font-size:24px}\
pre{white-space:pre-wrap;overflow-wrap:anywhere;border-left:3px solid #888;padding-left:12px;max-height:30vh;\
overflow:auto}a{display:inline-block;padding:6px 16px;border:1px solid #888;border-radius:6px;color:inherit;\
text-decoration:none}a.main{background:#4f3fc4;border-color:#4f3fc4;color:#fff}";

#[cfg(test)]
mod tests {
    use super::*;

    const O: &str = "http://127.0.0.1:4000";

    #[test]
    fn stays_where_it_belongs() {
        let go = |u: &str| check(&u.parse().unwrap(), Some(O), false);
        assert_eq!(go("http://127.0.0.1:4000/#/apps"), Go::Yes);
        assert_eq!(go("http://127.0.0.1:4000/#code=ab/approvals/1"), Go::Yes);
        assert_eq!(go("blob:http://127.0.0.1:4000/1-2"), Go::Yes);
        assert_eq!(go("blob:https://example.com/1-2"), Go::No);
        assert_eq!(go(OWN), Go::Yes);
        assert_eq!(go("desktop://localhost/retry"), Go::Retry);
        assert_eq!(go("desktop://localhost/quit"), Go::Quit);
        let folder = "desktop://localhost/open-data";
        assert_eq!(go(folder), Go::Folder);
        let name = "dev-2026-12-29-071205-60f1008";
        let release = format!("desktop://localhost/open-release?{name}");
        assert_eq!(go(&release), Go::Release(name.into()));
        for bad in [
            "",
            "?",
            "?https://example.com",
            "?dev-2026-12-29-071205-60f1008&x",
        ] {
            assert_eq!(
                go(&format!("desktop://localhost/open-release{bad}")),
                Go::No
            );
        }
        if let Some(k) = our_kinds().next() {
            let at = format!("desktop://localhost/download?{name}&{}", k.id);
            let p = Package::new(name, "0.1.0", k).unwrap();
            assert_eq!(go(&format!("{at}&0.1.0")), Go::Download(p));
            for bad in ["", "&", "&0.1.0&x", "&../../x", "&https://example.com"] {
                assert_eq!(go(&format!("{at}{bad}")), Go::No, "{bad}");
            }
        }
        for bad in ["", "?https://example.com/a.deb", "?x&deb&0.1.0"] {
            assert_eq!(go(&format!("desktop://localhost/download{bad}")), Go::No);
        }
        let other = format!("desktop://localhost/download?{name}&apk&0.1.0");
        assert_eq!(go(&other), Go::No);
        assert_eq!(check(&folder.parse().unwrap(), None, false), Go::No);
        for u in [
            "http://127.0.0.1:4001/",
            "https://127.0.0.1:4000/",
            "http://localhost:4000/",
            "http://127.0.0.1:4000/api/status",
            "http://127.0.0.1:4000/?x",
            "http://127.0.0.1:4000@example.com/",
            "https://example.com/",
            "file:///etc/passwd",
            "data:text/html,x",
            "javascript:alert(1)",
            "about:blank",
            "tauri://localhost/",
            "ipc://localhost/x",
            "desktop://other/",
            "desktop://localhost/x",
            "desktop://localhost/open-data/etc",
            "desktop://localhost/open-data?/etc",
        ] {
            assert_eq!(go(u), Go::No, "{u}");
            assert_eq!(check(&u.parse().unwrap(), None, false), Go::No, "{u}");
        }
        let save = |u: &str| may_save(&u.parse().unwrap(), Some(O));
        assert!(save("blob:http://127.0.0.1:4000/1-2"));
        assert!(!save("blob:http://127.0.0.1:40001/1-2") && !save("http://127.0.0.1:4000/x"));
        assert!(!may_save(
            &"blob:http://127.0.0.1:4000/1".parse().unwrap(),
            None
        ));
    }

    /// 开着别的设备时，它的页面指使不动外壳，也不能把窗口带去别处。
    #[test]
    fn another_device_cannot_use_the_shell() {
        let key = "ab".repeat(32);
        let outer = format!("{O}/there/{key}");
        let there = |u: &str| is_there(&u.parse().unwrap(), Some(O));
        assert!(there(&outer) && there(&format!("{outer}#/apps")));
        for u in [
            &format!("{O}/"),
            &format!("{O}/there/"),
            &format!("{outer}ab"),
            &format!("{O}/there/{}", "zz".repeat(32)),
            &format!("http://localhost:4000/there/{key}"),
        ] {
            assert!(!there(u), "{u}");
        }
        assert!(!is_there(&outer.parse().unwrap(), None));

        let go = |u: &str, there| check(&u.parse().unwrap(), Some(O), there);
        let frame = "http://localhost:5000/#code=ab";
        for there in [false, true] {
            assert_eq!(go(&outer, there), Go::Yes);
            // 关掉：回到自己的页面；常驻进程停了：说明页
            assert_eq!(go(&format!("{O}/#/me"), there), Go::Yes);
            assert_eq!(go(OWN, there), Go::Yes);
            for u in [
                &format!("{outer}?x"),
                "http://localhost/",
                "http://localhost:5000/x",
                "https://localhost:5000/",
                "http://localhost:5000@example.com/",
                "blob:http://localhost:5000/1-2",
                "https://example.com/",
            ] {
                assert_eq!(go(u, there), Go::No, "{u}");
            }
        }
        assert_eq!(go(frame, true), Go::Yes);
        assert_eq!(go(frame, false), Go::No);
        for what in [
            "retry",
            "quit",
            "open-data",
            "open-release?dev-2026-12-29-071205-60f1008",
            // 这台设备有安装包可下的才认
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            "download?dev-2026-12-29-071205-60f1008&deb&0.1.0",
        ] {
            let u = format!("{OWN}{what}");
            assert_eq!(go(&u, true), Go::No, "{u}");
            assert_ne!(go(&u, false), Go::No, "{u}");
        }
    }

    #[test]
    fn takes_only_local_addresses() {
        let (u, o) = origin("http://127.0.0.1:4000/#code=ab").unwrap();
        assert_eq!(o, O);
        let go = with_page(u.clone(), "wish/3");
        assert_eq!(go.as_str(), "http://127.0.0.1:4000/#code=ab/wish/3");
        assert_eq!(with_page(u.clone(), ""), u);
        let at = "http://127.0.0.1:4000/#/timeline?run=3".parse().unwrap();
        assert_eq!(page_of(&at), "timeline?run=3");
        assert_eq!(page_of(&u), "");
        for bad in [
            "http://example.com:4000/#code=ab",
            "http://127.0.0.1:4000/",
            "https://127.0.0.1:4000/#code=ab",
            "http://127.0.0.1:4000/x#code=ab",
            "x",
        ] {
            assert_eq!(origin(bad), None, "{bad}");
        }
    }

    #[test]
    fn goes_back_to_the_page_after_a_restart() {
        let at: Url = "http://127.0.0.1:4000/#/wish/3".parse().unwrap();
        let mut p = Place::default();
        assert_eq!(p.log_in(), "");
        assert_eq!(p.loaded(), None);
        p.left(Some(&at));
        // 显示着说明页时再停一次，记着的还在
        p.left(Some(&OWN.parse().unwrap()));
        // 点“常驻进程停了”的通知，没有说要去哪一页
        assert_eq!(p.open(Some(String::new())), None);
        assert_eq!(p.open(None), None);
        assert_eq!(p.log_in(), "wish/3");
        // 还没登录好又停了
        p.left(Some(&OWN.parse().unwrap()));
        assert_eq!(p.log_in(), "wish/3");
        // 登录的时候点了别的通知
        assert_eq!(p.open(Some("approvals/1".into())), None);
        assert_eq!(p.loaded().as_deref(), Some("approvals/1"));
        assert_eq!(p.open(Some("app/a".into())).as_deref(), Some("app/a"));
    }

    #[test]
    fn saves_at_home_without_a_downloads_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (home, downloads) = (dir.path().join("h"), dir.path().join("h/d"));
        std::fs::create_dir_all(&downloads).unwrap();
        let to = |default: &str, d: Option<&Path>| save_to(Path::new(default), d, Some(&home));
        let good = downloads.join("a.jsonl");
        assert_eq!(to(good.to_str().unwrap(), Some(&downloads)), Some(good));
        // 没有设置时，默认的是当前目录；设置了但不存在的也不行
        assert_eq!(to("/somewhere/a.jsonl", None), Some(home.join("a.jsonl")));
        std::fs::write(home.join("a.jsonl"), "").unwrap();
        let gone = home.join("gone");
        let default = gone.join("a.jsonl");
        let next = Some(home.join("a (1).jsonl"));
        assert_eq!(to(default.to_str().unwrap(), Some(&gone)), next);
        assert_eq!(save_to(Path::new("/x/a"), None, None), None);
    }

    #[test]
    fn shows_the_reason_as_text() {
        let s = State::Stopped {
            own: true,
            reason: "<script>x</script>\u{1b}[2J",
        };
        let p = page(&s);
        assert!(p.contains("&lt;script&gt;x") && !p.contains("<script") && !p.contains('\u{1b}'));
        assert!(p.contains("desktop://localhost/retry"));
        assert!(p.contains("不会定时运行"));
        // 不一定停了的，不说它停了
        let reason = "x";
        let p = page(&State::Stopped { own: false, reason });
        assert!(p.contains(LOST) && !p.contains("停了</h1>") && !p.contains("不会定时运行"));
        let p = page(&State::NoAddress { reason });
        assert!(p.contains("照常定时运行") && p.contains("重新启动"));
    }
}
