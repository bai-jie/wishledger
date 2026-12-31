//! 有没有新的试用版。用户点了“检查更新”，或打开了“每天自动看一次”才联网。这里只看；用户再点了“下载”，
//! 电脑上由系统的浏览器下载，安卓上由外壳下载、核对，再交给系统安装（`Update.kt`）。
//!
//! 对方的回答不可信：限大小和时间，只认固定格式的发布名和本平台的安装包名，
//! 说明当纯文字，网址由我们自己拼（`version` 的 `release_page`、`Package::url`）。

use std::{
    io::Read,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ureq::{Agent, config::Config};

use crate::{
    command::{CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::{DbResult, FORMAT_VERSION},
    net_error,
    text::clip,
    version::{self, Kind, Package, is_release, release_page},
};

/// 问谁。界面上写明会连到它。
pub const HOST: &str = "api.github.com";
/// 平常几十 KB。
const MAX_BYTES: u64 = 2 << 20;
const TIME: Duration = Duration::from_secs(20);
/// 发布的地方只留最近 10 个。
const MOST: usize = 30;
const MOST_CHANGES: usize = 30;
const DAY_MS: i64 = 86_400_000;
/// 说明里，从这一行往后是改了什么（`packaging/dev_release.py` 写的）。
const CHANGES: &str = "**上一个版本以来的改动**";

const DAILY: &str = "updates_daily";
const SEEN: &str = "updates";

/// 自己是哪个发布、去哪里问。自己编译的没有。
#[derive(Debug, Clone)]
pub struct Channel {
    /// 发布的名字
    pub build: String,
    pub repo: String,
    /// 只有测试会换成别的
    pub api: String,
    /// 这一份是用哪种包装的（`version::Kind` 的 `id`），看不出来就没有
    pub installed: Option<&'static str>,
}

impl Channel {
    pub fn ours() -> Option<Self> {
        Some(Self {
            build: version::build().filter(|b| is_release(b))?.into(),
            repo: version::repo()?.into(),
            api: format!("https://{HOST}"),
            installed: std::env::current_exe()
                .ok()
                .and_then(|p| installed(&p, Path::new("/"))),
        })
    }
}

/// 这一份程序是用哪种包装的。只有 Linux 上有两种要分；`root` 只有测试会换。
fn installed(program: &Path, root: &Path) -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let bin = program.parent()?;
    if bin == root.join("usr/bin") {
        // 用 apt、dpkg 装的，系统里有它的清单
        let list = root.join("var/lib/dpkg/info/wishledger.list");
        return list.is_file().then_some("deb");
    }
    // 压缩包解开以后是 bin、share 两个目录；Nix 的也像这样，但只读，不能往里解
    let doc = "share/doc/wishledger/THIRD-PARTY-LICENSES.txt";
    (bin.ends_with("bin")
        && !bin.starts_with(root.join("nix"))
        && !bin.starts_with(root.join("usr"))
        && bin.parent()?.join(doc).is_file())
    .then_some("tar")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct About {
    pub version: String,
    /// 自动发布的试用版；不是就是自己编译的
    pub preview: bool,
    /// 数据格式号
    pub format: u32,
    /// 检查更新；自己编译的没有
    pub updates: Option<Updates>,
}

/// 编译在程序里的许可证。各安装包另有一份第三方的清单，见 `third_party`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Licenses {
    /// wishledger 自己的
    pub own: String,
    /// 类型检查器、中文编码表的
    pub built_in: String,
}

pub fn licenses() -> Licenses {
    Licenses {
        own: include_str!("../../../LICENSE").into(),
        built_in: crate::checker::LICENSES.into(),
    }
}

/// 安装包里的第三方清单（`packaging/licenses.py`），在程序旁边固定的地方；自己编译的没有。
/// 安卓的在 app 里面，由外壳直接给页面（`Page.kt`）。
pub fn third_party() -> Option<Vec<u8>> {
    let program = std::env::current_exe().ok()?;
    let at = match cfg!(target_os = "macos") {
        true => "Resources",
        false => "share/doc/wishledger",
    };
    let file = (program.parent()?.parent()?)
        .join(at)
        .join("THIRD-PARTY-LICENSES.txt");
    let ok = file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() < 8 << 20);
    ok.then(|| std::fs::read(file).ok()).flatten()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Updates {
    /// 会连到哪里
    pub host: String,
    /// 每天自动看一次
    pub daily: bool,
    /// 上次看成了是什么时候（毫秒时间戳）
    pub checked: Option<i64>,
    /// 之后又看过一次，没有看成
    pub failed: Option<String>,
    /// 比现在用的新的，最新的在前
    pub newer: Vec<NewRelease>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NewRelease {
    pub name: String,
    /// 下载页
    pub page: String,
    /// 给这台设备的安装包，可能还没有。看得出是怎么装的就只有那一种
    pub packages: Vec<NewPackage>,
    /// 比它的上一版改了什么，是发布时写的
    pub changes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NewPackage {
    /// 哪一种：`deb`、`tar`、`mac`、`apk`，或临时签名的 `apk-test`
    pub kind: String,
    /// 版本号，如 `0.1.0`
    pub number: String,
    pub file: String,
    /// 直接下载的网址
    pub url: String,
}

/// 记下的：上次看到了什么。换了版本后，已经不算新的在显示时去掉。
#[derive(Default, Serialize, Deserialize)]
struct Seen {
    /// 上次去看，不管成不成
    tried: i64,
    checked: Option<i64>,
    failed: Option<String>,
    releases: Vec<Found>,
}
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Found {
    name: String,
    files: Vec<String>,
    changes: Vec<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    state: Option<String>,
}

/// 名字里的提交时间，比较新旧用。同一时间的不算更新。
fn time_of(name: &str) -> &str {
    name.get("dev-".len().."dev-0000-00-00-000000".len())
        .unwrap_or_default()
}

/// 是这一版的、这几种里的哪个安装包。名字要和我们自己拼的一字不差。
fn package(file: &str, release: &str, kinds: &[&'static Kind]) -> Option<(&'static Kind, Package)> {
    kinds.iter().find_map(|k| {
        let number = (file.strip_prefix(k.before))
            .and_then(|f| f.strip_suffix(k.after))
            .and_then(|f| f.strip_suffix(release))
            .and_then(|f| f.strip_suffix('-'))?;
        let p = Package::new(release, number, k)?;
        (p.file() == file).then_some((*k, p))
    })
}

fn ours() -> Vec<&'static Kind> {
    version::our_kinds().collect()
}

/// 记下的几个文件名换成给界面的，先核对一遍。
fn packages(files: &[String], release: &str, c: &Channel) -> Vec<NewPackage> {
    (files.iter())
        .filter_map(|f| {
            let (kind, p) = package(f, release, &ours())?;
            let number = f.strip_prefix(kind.before)?.split('-').next()?;
            Some(NewPackage {
                kind: kind.id.into(),
                number: number.into(),
                file: p.file(),
                url: p.url(&c.repo)?,
            })
        })
        .filter(|p| c.installed.is_none_or(|i| i == p.kind))
        .collect()
}

fn changes(body: &str) -> Vec<String> {
    let body = body.replace("\r\n", "\n");
    let Some((_, after)) = body.split_once(CHANGES) else {
        return vec![];
    };
    (after.trim_start().lines())
        .map_while(|l| l.strip_prefix("- "))
        // 发布时为了不提醒到别人加的
        .map(|l| clip(l.replace('\u{200b}', "").trim(), 200))
        .filter(|l| !l.is_empty())
        .take(MOST_CHANGES)
        .collect()
}

/// 从回答里挑出比 `current` 新的，最新的在前。
fn read(body: &[u8], current: &str, kinds: &[&'static Kind]) -> Result<Vec<Found>, String> {
    let all: Vec<Release> =
        serde_json::from_slice(body).map_err(|_| "看不懂对方的回答".to_string())?;
    let mut out: Vec<Found> = (all.into_iter())
        .filter(|r| !r.draft && is_release(&r.tag_name) && time_of(&r.tag_name) > time_of(current))
        .map(|r| Found {
            files: (r.assets.into_iter())
                .filter(|a| a.state.as_deref().is_none_or(|s| s == "uploaded"))
                .map(|a| a.name)
                .filter(|f| package(f, &r.tag_name, kinds).is_some())
                .take(kinds.len())
                .collect(),
            changes: changes(r.body.as_deref().unwrap_or_default()),
            name: r.tag_name,
        })
        .collect();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out.dedup_by(|a, b| a.name == b.name);
    out.truncate(MOST);
    Ok(out)
}

/// 不带版本号、不带任何标识。
fn fetch(c: &Channel) -> Result<Vec<u8>, String> {
    let late = || format!("{HOST} 等了 {} 秒没有答完，稍后再试", TIME.as_secs());
    let until = Instant::now() + TIME;
    let mut url = format!("{}/repos/{}/releases?per_page={MOST}", c.api, c.repo);
    // 仓库改过名时会转到新的位置，只跟到同一个网站
    for _ in 0..3 {
        let config = Config::builder()
            .https_only(c.api.starts_with("https:"))
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(until.saturating_duration_since(Instant::now())))
            .user_agent("wishledger")
            .build();
        let sent = Agent::new_with_config(config)
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .call();
        let mut r = sent.map_err(|e| match e {
            ureq::Error::Timeout(_) => late(),
            e => format!("连不上 {HOST}：{}", net_error::explain(&e)),
        })?;
        let header = |n: &str| r.headers().get(n).and_then(|v| v.to_str().ok());
        match r.status().as_u16() {
            200 => {}
            301 | 302 | 307 | 308 => {
                let to = header("location").unwrap_or_default();
                if !to.starts_with(&format!("{}/", c.api)) {
                    return Err("发布的地方换了，要到新的地方下载".into());
                }
                url = to.into();
                continue;
            }
            404 => return Err("没有找到发布的版本，可能搬走了".into()),
            429 => return Err(LIMITED.into()),
            403 if header("x-ratelimit-remaining") == Some("0")
                || header("retry-after").is_some() =>
            {
                return Err(LIMITED.into());
            }
            s => return Err(format!("{HOST} 出错了（{s}），稍后再试")),
        }
        let mut body = vec![];
        let read = r
            .body_mut()
            .as_reader()
            .take(MAX_BYTES + 1)
            .read_to_end(&mut body);
        return match read {
            Ok(n) if n as u64 > MAX_BYTES => Err("对方的回答太大，没有看".into()),
            Ok(_) => Ok(body),
            Err(e) if net_error::timed_out(&e) => Err(late()),
            Err(_) => Err(format!("{HOST} 的回答没有收完，稍后再试")),
        };
    }
    Err("发布的地方一直在转，没有看成".into())
}

const LIMITED: &str = "这个网络一小时里问得太多，对方暂时不答，过一小时再试";

impl Core {
    pub fn about(&self) -> CommandResult<About> {
        let updates = match &self.options.updates {
            None => None,
            Some(c) => {
                let seen: Seen = self.config(SEEN)?.unwrap_or_default();
                Some(Updates {
                    host: HOST.into(),
                    daily: self.daily_updates()?,
                    checked: seen.checked,
                    failed: seen.failed,
                    newer: (seen.releases.into_iter())
                        .filter(|r| time_of(&r.name) > time_of(&c.build))
                        .filter_map(|r| {
                            Some(NewRelease {
                                page: release_page(&c.repo, &r.name)?,
                                packages: packages(&r.files, &r.name, c),
                                name: r.name,
                                changes: r.changes,
                            })
                        })
                        .collect(),
                })
            }
        };
        Ok(About {
            version: version::version().into(),
            preview: version::build().is_some(),
            format: FORMAT_VERSION,
            updates,
        })
    }

    fn daily_updates(&self) -> DbResult<bool> {
        Ok(self.config(DAILY)?.unwrap_or_default())
    }

    pub fn set_daily_updates(&self, on: bool) -> CommandResult<About> {
        self.channel()?;
        self.set_config(DAILY, on.then(|| json!(true)))?;
        self.about()
    }

    fn channel(&self) -> CommandResult<&Channel> {
        self.options.updates.as_ref().ok_or(CommandError::new(
            CommandErrorCode::NotReady,
            "这是自己编译的版本，不检查更新",
        ))
    }

    /// 现在去看一次。没有看成也记下，原因在返回的 `failed` 里；以前看到的还留着。
    pub fn check_updates(&self) -> CommandResult<About> {
        let c = self.channel()?;
        let got = fetch(c).and_then(|b| read(&b, &c.build, &ours()));
        let now = self.now();
        let mut seen: Seen = self.config(SEEN)?.unwrap_or_default();
        seen.tried = now;
        match got {
            Ok(releases) => {
                seen = Seen {
                    tried: now,
                    checked: Some(now),
                    failed: None,
                    releases,
                }
            }
            Err(e) => seen.failed = Some(e),
        }
        self.set_config(SEEN, Some(json!(seen)))?;
        self.about()
    }

    /// 打开了“每天自动看一次”，离上次又满一天了，就在后台看一次。常驻进程每小时调用一次。
    pub(crate) fn check_updates_daily(self: &Arc<Self>) -> DbResult<()> {
        if self.options.updates.is_none() || !self.daily_updates()? {
            return Ok(());
        }
        let seen: Seen = self.config(SEEN)?.unwrap_or_default();
        // 系统时间往回改过的也算满了
        if (self.now() - seen.tried).abs() < DAY_MS {
            return Ok(());
        }
        let core = self.clone();
        std::thread::spawn(move || {
            if let Err(e) = core.check_updates() {
                eprintln!("检查更新时出错：{e}");
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: &[&Kind] = &[&version::KINDS[0], &version::KINDS[1]];
    const NOW: &str = "dev-2026-12-29-071205-60f1008";
    const NEW: &str = "dev-2026-12-30-010000-aaaaaaa";

    fn found(v: serde_json::Value) -> Vec<Found> {
        read(v.to_string().as_bytes(), NOW, LINUX).unwrap()
    }

    #[test]
    fn only_newer_ones_with_known_names() {
        let r = found(json!([
            {"tag_name": NOW},
            {"tag_name": "dev-2026-12-28-235959-fffffff"},
            {"tag_name": "dev-2026-12-29-071205-ffffff0"},
            {"tag_name": "v9.0"},
            {"tag_name": "dev-2026-12-31-010000-../../x"},
            {"tag_name": "dev-2026-12-31-010000-bbbbbbb", "draft": true},
            {"tag_name": NEW},
            {"tag_name": "dev-2027-01-01-000000-0000000"},
        ]));
        let names: Vec<&str> = r.iter().map(|r| &*r.name).collect();
        assert_eq!(names, ["dev-2027-01-01-000000-0000000", NEW]);
        assert!(found(json!([])).is_empty());
        for bad in ["", "{}", "[{}]", "<html>"] {
            assert!(read(bad.as_bytes(), NOW, LINUX).is_err());
        }
    }

    #[test]
    fn only_our_packages() {
        let deb = format!("wishledger_0.1.0-{NEW}_amd64.deb");
        let tar = format!("wishledger-0.1.0-{NEW}-linux-amd64.tar.gz");
        let r = found(json!([{"tag_name": NEW, "assets": [
            {"name": deb, "state": "uploaded", "browser_download_url": "https://evil.example"},
            {"name": tar},
            {"name": format!("wishledger_0.2.0-{NEW}_amd64.deb"), "state": "starter"},
            {"name": format!("wishledger_0.1.0-{NOW}_amd64.deb")},
            {"name": format!("wishledger-0.1.0-{NEW}-android-arm64.apk")},
            {"name": format!("wishledger_x/../1-{NEW}_amd64.deb")},
            {"name": format!("wishledger_{NEW}_amd64.deb")},
        ]}]));
        assert_eq!(r[0].files, [deb, tar]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn knows_how_it_was_installed() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let put = |f: &str| {
            let f = root.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "").unwrap();
        };
        let how = |p: &str| installed(&root.join(p), root);
        for at in ["usr", "usr/local", "nix/store/x", "home/a/.local"] {
            put(&format!(
                "{at}/share/doc/wishledger/THIRD-PARTY-LICENSES.txt"
            ));
        }
        assert_eq!(how("home/a/.local/bin/wishledger"), Some("tar"));
        // 别的发行版也可能放在 /usr/bin
        assert_eq!(how("usr/bin/wishledger"), None);
        put("var/lib/dpkg/info/wishledger.list");
        assert_eq!(how("usr/bin/wishledger"), Some("deb"));
        for other in [
            "nix/store/x/bin/wishledger",
            "home/a/bin/wishledger",
            "home/a/project/target/debug/wishledger",
        ] {
            assert_eq!(how(other), None, "{other}");
        }
    }

    #[test]
    fn changes_are_the_last_list() {
        let long = "x".repeat(5000);
        let body = format!(
            "- **别的**：`a`\r\n\r\n{CHANGES}\r\n\r\n- one @\u{200b}me\r\n- {long}\r\n- <b>x</b>\r\n\r\n提交 1。\r\n- no"
        );
        let c = changes(&body);
        assert_eq!((c.len(), &*c[0], &*c[2]), (3, "one @me", "<b>x</b>"));
        assert!(c[1].len() < 300);
        assert!(changes("- a").is_empty());
        let many = format!("{CHANGES}\n\n{}", "- a\n".repeat(1000));
        assert_eq!(changes(&many).len(), MOST_CHANGES);
    }
}
