//! 窗口能去哪里，和常驻进程不在时窗口里显示什么。

use tauri::Url;

use crate::notices::markup;

/// 桌面版自己的页面，不经常驻进程。没有脚本，按钮是链接，由 `check` 认出来。
pub const SCHEME: &str = "desktop";
pub const OWN: &str = "desktop://localhost/";

#[derive(Debug, PartialEq)]
pub enum Go {
    Yes,
    No,
    Retry,
    Quit,
}

/// 窗口只能停在常驻进程给的地址（`origin`）和桌面版自己的页面上。
/// 界面里没有通向别处的链接，所以别的一律不去，也不交给浏览器。
pub fn check(url: &Url, origin: Option<&str>) -> Go {
    if url.scheme() == SCHEME && url.host_str() == Some("localhost") {
        return match url.path() {
            "/" => Go::Yes,
            "/retry" => Go::Retry,
            "/quit" => Go::Quit,
            _ => Go::No,
        };
    }
    // 下载也先当作去一个新网址
    if may_save(url, origin) {
        return Go::Yes;
    }
    let same = origin.is_some_and(|o| url.origin().ascii_serialization() == o);
    match same && url.scheme() == "http" && url.path() == "/" && url.query().is_none() {
        true => Go::Yes,
        false => Go::No,
    }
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

pub enum State<'a> {
    Starting,
    Stopped { own: bool, reason: &'a str },
    Quitting,
}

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
        State::Quitting => "<h1>正在退出…</h1><p>等正在进行的运行做完。</p>".into(),
        State::Stopped { own: true, reason } => format!(
            "<h1>常驻进程停了</h1><p>应用现在不会定时运行。已经做过的都在账本里，不会丢；\
             没有写完的字可能要重新写。</p>{}{}",
            said(reason),
            retry("重新启动")
        ),
        State::Stopped { own: false, reason } => format!(
            "<h1>在别处运行的常驻进程停了</h1><p>它是你在终端或别的程序里启动的。应用现在不会定时运行。\
             可以在那边重新启动它，再点下面的按钮；那边没有的话，会在这里启动一个。</p>{}{}",
            said(reason),
            retry("重新连接")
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
text-decoration:none}a.main{background:#1d5c4a;border-color:#1d5c4a;color:#fff}";

#[cfg(test)]
mod tests {
    use super::*;

    const O: &str = "http://127.0.0.1:4000";

    #[test]
    fn stays_where_it_belongs() {
        let go = |u: &str| check(&u.parse().unwrap(), Some(O));
        assert_eq!(go("http://127.0.0.1:4000/#/apps"), Go::Yes);
        assert_eq!(go("http://127.0.0.1:4000/#code=ab/approvals/1"), Go::Yes);
        assert_eq!(go("blob:http://127.0.0.1:4000/1-2"), Go::Yes);
        assert_eq!(go("blob:https://example.com/1-2"), Go::No);
        assert_eq!(go(OWN), Go::Yes);
        assert_eq!(go("desktop://localhost/retry"), Go::Retry);
        assert_eq!(go("desktop://localhost/quit"), Go::Quit);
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
        ] {
            assert_eq!(go(u), Go::No, "{u}");
            assert_eq!(check(&u.parse().unwrap(), None), Go::No, "{u}");
        }
        let save = |u: &str| may_save(&u.parse().unwrap(), Some(O));
        assert!(save("blob:http://127.0.0.1:4000/1-2"));
        assert!(!save("blob:http://127.0.0.1:40001/1-2") && !save("http://127.0.0.1:4000/x"));
        assert!(!may_save(
            &"blob:http://127.0.0.1:4000/1".parse().unwrap(),
            None
        ));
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
    fn shows_the_reason_as_text() {
        let s = State::Stopped {
            own: true,
            reason: "<script>x</script>\u{1b}[2J",
        };
        let p = page(&s);
        assert!(p.contains("&lt;script&gt;x") && !p.contains("<script") && !p.contains('\u{1b}'));
        assert!(p.contains("desktop://localhost/retry"));
    }
}
