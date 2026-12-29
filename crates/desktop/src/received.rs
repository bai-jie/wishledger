//! 用户用 wishledger 打开的文件（双击、拖到图标上、写在命令后面）：读出来交给网页，由它先显示里面有什么。
//! 这里不看内容对不对，更不会装。

use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, Instant},
};

use serde::Serialize;

/// 和核心的 `app_file.rs` 的 `MAX_FILE` 相同。
const MAX_FILE: u64 = 30 << 20;
/// 给了网页之后多久登录失效，就当它没有看到，登录后再给一次。
const AGAIN: Duration = Duration::from_secs(30);

/// 网页刚加载完时可能还没开始听，没接到的过一会儿再给，最多这么多次。
const TRIES: u32 = 20;
pub const RETRY: Duration = Duration::from_millis(500);

/// 给网页的，见 `main.js` 的 `wishledger-file`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Got {
    name: String,
    #[serde(flatten)]
    content: Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Content {
    Text(String),
    Error(String),
}

/// 可能很慢（如网络上的文件夹），不要在总管的线程里读。
pub fn read(path: &Path) -> Got {
    let name = path.file_name().unwrap_or(path.as_os_str());
    Got {
        name: name.to_string_lossy().into(),
        content: match text(path) {
            Ok(t) => Content::Text(t),
            Err(e) => Content::Error(e),
        },
    }
}

fn text(path: &Path) -> Result<String, String> {
    const BIG: &str = "文件太大，不是应用文件";
    let bad = |e| format!("读不了：{e}");
    // 是管道、设备时，打开和读都可能一直等
    let f = (OpenOptions::new().read(true))
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(bad)?;
    let m = f.metadata().map_err(bad)?;
    if !m.is_file() {
        return Err("这不是文件".into());
    }
    if m.len() > MAX_FILE {
        return Err(BIG.into());
    }
    let mut all = vec![];
    f.take(MAX_FILE + 1).read_to_end(&mut all).map_err(bad)?;
    if all.len() as u64 > MAX_FILE {
        return Err(BIG.into());
    }
    String::from_utf8(all).map_err(|_| "这不是应用文件".into())
}

impl Got {
    /// 在网页里运行的一句，结果是网页接到了没有。内容写成 JSON，只会是一段文字。
    pub fn script(&self) -> String {
        let detail = serde_json::to_string(self).expect("是文字");
        format!(
            "!window.dispatchEvent(new CustomEvent(\"wishledger-file\", {{ cancelable: true, detail: {detail} }}))"
        )
    }
}

/// 还没有给网页的，和刚给过的。只留最后一个。
#[derive(Default)]
pub struct Received {
    waiting: Option<Got>,
    given: Option<(Got, Instant)>,
    missed: u32,
}

impl Received {
    pub fn add(&mut self, g: Got) {
        self.waiting = Some(g);
        self.missed = 0;
    }

    /// 网页能收了：拿走要给的。
    pub fn take(&mut self) -> Option<Got> {
        let g = self.waiting.take()?;
        self.given = Some((g.clone(), Instant::now()));
        Some(g)
    }

    /// 网页说登录失效了：刚给的可能没有看到，登录后再给。
    pub fn lost(&mut self) {
        if let Some((g, at)) = self.given.take()
            && at.elapsed() < AGAIN
        {
            self.waiting.get_or_insert(g);
        }
    }

    /// 网页没有接到。返回要不要过一会儿再给。
    pub fn missed(&mut self) -> bool {
        self.missed += 1;
        self.lost();
        self.missed < TRIES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_plain_files_of_text() {
        let d = tempfile::tempdir().unwrap();
        let at = |n: &str| d.path().join(n);
        std::fs::write(at("甲.wishledger"), "{\"a\": \"</script>\\u202e\"}").unwrap();
        let g = read(&at("甲.wishledger"));
        assert_eq!(g.name, "甲.wishledger");
        assert!(matches!(&g.content, Content::Text(t) if t.starts_with("{\"a\"")));
        std::fs::write(at("bad"), [0xff, 0xfe]).unwrap();
        let big = std::fs::File::create(at("big")).unwrap();
        big.set_len(MAX_FILE + 1).unwrap();
        // 没有人写的管道：不能一直等
        let pipe = std::ffi::CString::new(at("pipe").to_str().unwrap()).unwrap();
        // SAFETY: 路径以 0 结尾
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        for (n, why) in [
            ("bad", "不是应用文件"),
            ("big", "太大"),
            ("pipe", "不是文件"),
            ("", "不是文件"),
            ("none", "读不了"),
        ] {
            let g = read(&at(n));
            assert!(
                matches!(&g.content, Content::Error(e) if e.contains(why)),
                "{g:?}"
            );
        }
    }

    /// 文件的名字和内容都不能变成要运行的代码。
    #[test]
    fn nothing_in_a_file_runs() {
        let evil = "\"}}));alert(1);//\n\u{2028}'`${1}";
        let g = Got {
            name: evil.into(),
            content: Content::Text(evil.into()),
        };
        let s = g.script();
        let (_, detail) = s.split_once("detail: ").unwrap();
        let detail = detail.strip_suffix(" }))").unwrap();
        let back: serde_json::Value = serde_json::from_str(detail).unwrap();
        assert_eq!((&back["name"], &back["text"]), (&evil.into(), &evil.into()));
    }

    #[test]
    fn is_given_again_when_the_page_was_logged_out() {
        let g = |n: &str| Got {
            name: n.into(),
            content: Content::Error(String::new()),
        };
        let mut r = Received::default();
        assert_eq!(r.take(), None);
        r.lost();
        assert_eq!(r.take(), None);
        r.add(g("a"));
        r.add(g("b"));
        assert_eq!(r.take(), Some(g("b")));
        assert_eq!(r.take(), None);
        r.lost();
        assert_eq!(r.take(), Some(g("b")));
        // 这时又打开了别的：看新的
        r.add(g("c"));
        r.lost();
        assert_eq!(r.take(), Some(g("c")));
    }

    #[test]
    fn is_given_again_until_the_page_listens() {
        let g = |n: &str| Got {
            name: n.into(),
            content: Content::Error(String::new()),
        };
        let mut r = Received::default();
        r.add(g("a"));
        for n in 1..=TRIES {
            assert_eq!(r.take(), Some(g("a")));
            assert_eq!(r.missed(), n < TRIES);
        }
        // 新打开的重新数
        r.add(g("b"));
        assert_eq!(r.take(), Some(g("b")));
        assert!(r.missed());
    }
}
