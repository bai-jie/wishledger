//! 在这一台上打开别的设备的页面。做法见 docs/design/devices.md 的“打开另一台的页面”。
//!
//! [`Far`] 从那台设备取文件、转交请求，浏览器、桌面版和安卓版共用。安卓版没有端口，由外壳另开一个窗口，
//! 每一问都说是哪一台（[`Windows`]）。下面两样只给浏览器和桌面版：
//! - 外层 `/there/设备公钥`（[`There::page`]）：这一台自己的页面，上面一条写着在操作哪一台，下面一个框。
//! - 框里是那台设备自己的页面，每台另开一个只听本机的端口（[`Door`]）。
//!
//! **那台设备当作不可信的**：可能是别人的，也可能被攻破了。所以：
//! - 它的页面是另一个来源，碰不到外层和这一台自己的页面。写 `localhost`、不写 `127.0.0.1`，还是另一个站点：
//!   cookie 不分端口，用同一个名字的话，它的脚本读得到、改得了本机别的网页服务的。
//! - 管安全的头都由这一台写（`http.rs` 的 `Policy`）。沙箱不许它换掉外层、开新窗口、弹窗、下载；
//!   外层的 CSP 写死这一个端口，它也不能把框带去别处，冒充另一台。
//! - 从它那里只收三样：状态、内容类型、内容，前两样只认列出来的。
//! - 它的脚本能问的只有它自己那一台：这扇门后面没有别的。

use std::{
    borrow::Cow,
    collections::HashMap,
    io,
    sync::{Arc, Mutex, atomic::AtomicUsize},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    asset, body, error,
    gate::{self, Behind, Gate, Room},
    http::{self, Policy, Reply, Request},
    invalid, lock,
    pack::{self, Pack},
    reply,
};
use crate::{
    command::{CommandError, CommandErrorCode, CommandResult},
    devices::{Device, DeviceKey, DeviceKind},
    link::{
        ask::{LARGEST, Unanswered},
        links::Line,
        listen::Seat,
    },
    linking::LinkState,
    system::System,
};

/// 外层的网址，后面接设备公钥。
const OUTER: &str = "/there/";
/// 同时收几个大的（当场选的文件等）。
const LARGE: usize = 2;

const TEXT: &str = "text/plain; charset=utf-8";
/// 收哪些内容类型。别的都当成文字：不会被当成网页、脚本，也不会变成下载。
const KINDS: [&str; 10] = [
    "text/html; charset=utf-8",
    "text/css; charset=utf-8",
    "text/javascript; charset=utf-8",
    "application/json",
    "application/wasm",
    "image/svg+xml",
    "image/png",
    "image/jpeg",
    "image/webp",
    TEXT,
];

fn kind(said: &str) -> &'static str {
    let of = |s: &str| s.split(';').next().unwrap_or_default().trim().to_string();
    let said = of(said);
    (KINDS.into_iter())
        .find(|k| of(k).eq_ignore_ascii_case(&said))
        .unwrap_or(TEXT)
}

/// 收哪些状态。401 是这一台自己用的：说登录失效了。
fn status(said: u16) -> u16 {
    match said {
        200 | 400 | 403..=405 | 413 | 415 | 429 | 500 | 503 => said,
        _ => 502,
    }
}

/// 没有问到时，怎么跟页面说。
fn offline(e: &Unanswered) -> Reply {
    let message = match e {
        Unanswered::NotDone(why) => format!("和那台设备断开了，没有做：{why}"),
        Unanswered::Refused(_) => e.to_string(),
        Unanswered::Unknown(why) => format!(
            "等答复时和那台设备断开了（{why}），不知道做了没有。连上后先看“动态”，再决定要不要重做"
        ),
    };
    let e = json!({"error": {"code": "offline", "message": message}});
    reply(e.to_string().into_bytes())
}

/// 一台别的设备，从这一台去看、去操作。
pub struct Far {
    system: Arc<System>,
    key: DeviceKey,
    /// 它的页面；还没有取到时没有
    pages: Mutex<Option<Arc<Pack>>>,
    /// 连上了，但它不让看：它说的原因
    refused: Mutex<Option<String>>,
    /// 包里只有校验和的文件，取过的
    files: Mutex<HashMap<String, Arc<[u8]>>>,
    /// 正在取页面
    fetching: Arc<AtomicUsize>,
}

/// 最上面一条要写的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
pub struct Look {
    pub name: String,
    pub kind: DeviceKind,
    pub mine: bool,
    /// 最后一次在线（毫秒时间戳）
    pub seen: i64,
    pub state: LinkState,
}

impl Far {
    fn new(system: Arc<System>, key: DeviceKey) -> Arc<Self> {
        Arc::new(Self {
            system,
            key,
            pages: Mutex::default(),
            refused: Mutex::default(),
            files: Mutex::default(),
            fetching: Arc::default(),
        })
    }

    /// 每次都现查：在这一台上移除了它，马上就不能用。
    fn device(&self) -> CommandResult<Device> {
        self.system.device(&self.key).ok_or_else(|| {
            let m = "不认得那台设备，可能已经在这一台上移除了";
            CommandError::new(CommandErrorCode::UnknownDevice, m)
        })
    }

    /// 和它之间的线，每次现拿：网络关了再开，就是另一条。没有的话说为什么。
    fn line(&self) -> Result<Arc<Line>, Unanswered> {
        self.system.link_to(&self.key).map_err(Unanswered::NotDone)
    }

    /// 看它的页面换了没有，断着就试着连一次。同时只有一处在做，别处马上返回。
    fn refresh(&self) {
        let Some(_only) = Seat::take(&self.fetching, 1).filter(|_| self.device().is_ok()) else {
            return;
        };
        let old = lock(&self.pages).clone();
        let have: Vec<_> = old.into_iter().chain([Pack::own().clone()]).collect();
        let question = Pack::question(&have);
        let Ok(line) = self.line() else { return };
        let said = match line.now().up {
            true => line.ask(pack::PATH, question.as_bytes()),
            false => match line.reach(pack::PATH, question.as_bytes()) {
                Some(r) => r,
                None => return,
            },
        };
        let Ok(a) = said else { return };
        let pages = (a.status == 200).then(|| Pack::read(&a.body, &have));
        *lock(&self.refused) = match &pages {
            Some(Some(_)) => None,
            Some(None) => Some("它给的页面看不懂，两台的版本可能差得太多".into()),
            None => Some(crate::text::clip(&String::from_utf8_lossy(&a.body), 300)),
        };
        if let Some(new) = pages.flatten() {
            self.system.knows_device(&self.key);
            let mut old = lock(&self.pages);
            if old.as_ref().is_none_or(|o| o.sum != new.sum) {
                lock(&self.files).clear();
                *old = Some(new);
            }
        }
    }

    /// 现在怎样。没有连着就在后台试着连，下次来看就知道。
    pub fn look(self: &Arc<Self>) -> CommandResult<Look> {
        let d = self.device()?;
        let line = self.system.link_to(&self.key);
        let now = line.as_ref().map(|l| LinkState::of(l));
        let now = now.unwrap_or_else(|why| LinkState::Down { why: why.clone() });
        let up = matches!(now, LinkState::Up { .. });
        let refused = lock(&self.refused).clone();
        let ready = lock(&self.pages).is_some();
        if !up || !ready || refused.is_some() {
            let me = self.clone();
            std::thread::spawn(move || me.refresh());
        }
        let state = match (now, refused) {
            (LinkState::Up { .. }, Some(why)) => LinkState::Refused { why },
            (LinkState::Up { .. }, None) if !ready => LinkState::Connecting,
            (now, _) => now,
        };
        Ok(Look {
            name: d.name,
            kind: d.kind,
            mine: d.mine,
            seen: d.seen,
            state,
        })
    }

    /// 它的页面发来的一个请求，转交给它。
    pub fn call(&self, path: &str, content: &[u8]) -> Reply {
        if !path.starts_with("/api/") {
            return Reply::text(404, "没有这个接口");
        }
        if let Err(e) = self.device() {
            return error(e);
        }
        match self.line().and_then(|l| l.ask(path, content)) {
            Ok(a) => {
                self.system.knows_device(&self.key);
                Reply::new(status(a.status), kind(&a.kind), a.body)
            }
            Err(e) => offline(&e),
        }
    }

    /// 它的页面要的一个文件。首页每次都先看换了没有，别的按那时的一包给。
    pub fn file(&self, path: &str) -> Reply {
        if let Err(e) = self.device() {
            return Reply::new(403, TEXT, e.message.into_bytes());
        }
        if path == "/" {
            self.refresh();
        }
        let pages = lock(&self.pages).clone();
        let known = pages.as_ref().and_then(|p| p.file(path));
        if let Some(text) = known.and_then(|f| f.text.clone()) {
            let kind = kind(&known.expect("有").kind);
            return Reply::new(200, kind, text.into_bytes());
        }
        let Some(want) = known.and_then(|f| f.sum.as_ref()) else {
            return self.fetch(path);
        };
        if let Some((kind, body)) = asset(path).filter(|(_, b)| pack::sum(b) == *want) {
            return Reply::new(200, kind, body);
        }
        if let Some(body) = lock(&self.files).get(want) {
            return Reply::new(200, kind(&known.expect("有").kind), body.to_vec());
        }
        let r = self.fetch(path);
        if r.status == 200 && pack::sum(&r.body) == *want {
            lock(&self.files).insert(want.clone(), r.body.as_ref().into());
        }
        r
    }

    /// 单独取一个文件。
    fn fetch(&self, path: &str) -> Reply {
        match self.line().and_then(|l| l.ask(path, b"")) {
            Ok(a) => Reply::new(status(a.status), kind(&a.kind), a.body),
            Err(e) => Reply::new(503, TEXT, format!("取不到：{e}").into_bytes()),
        }
    }
}

/// 给安卓版的外壳用的：别的设备开在另一个窗口里，不经端口。
///
/// 是哪一台由外壳按窗口说，不信页面写的；页面能问的只有 `/api/` 下面的，和它自己的文件。
pub struct Windows {
    system: Arc<System>,
    fars: Mutex<HashMap<DeviceKey, Window>>,
}

#[derive(Clone)]
struct Window {
    far: Arc<Far>,
    /// 正在转交的
    asking: Arc<AtomicUsize>,
}

/// 给那个窗口的回答。
pub struct Given {
    pub status: u16,
    pub kind: &'static str,
    pub headers: Vec<(&'static str, Cow<'static, str>)>,
    pub body: Cow<'static, [u8]>,
}

impl Given {
    /// 当成文字给出来；不是文字的写成 base64，第二项为真。
    pub fn text(&self) -> (Cow<'_, str>, bool) {
        super::as_text(&self.body)
    }
}

impl From<Reply> for Given {
    fn from(r: Reply) -> Self {
        Self {
            status: r.status,
            kind: r.content_type,
            headers: r.policy.headers(),
            body: r.body,
        }
    }
}

/// 一台同时转交几个：它的脚本可以一直问，不能把这一台的线程占满。
const ASKING: usize = 32;

impl Windows {
    pub fn new(system: Arc<System>) -> Self {
        Self {
            system,
            fars: Mutex::default(),
        }
    }

    /// 认不认得它由 [`Far`] 每一问现查。
    fn window(&self, key: &DeviceKey) -> Window {
        let new = || Window {
            far: Far::new(self.system.clone(), *key),
            asking: Arc::default(),
        };
        (lock(&self.fars).entry(*key).or_insert_with(new)).clone()
    }

    /// 页面要的一个文件。
    pub fn file(&self, key: &DeviceKey, path: &str) -> Given {
        let reply = self.with(key, |far| far.file(path));
        let policy = match path == http::WORKER {
            true => Policy::Worker,
            false => Policy::Alone,
        };
        Reply { policy, ..reply }.into()
    }

    /// 页面的一个请求。
    pub fn call(&self, key: &DeviceKey, path: &str, content: &[u8]) -> Given {
        match content.len() > LARGEST {
            true => Reply::text(413, "内容太大").into(),
            false => self.with(key, |far| far.call(path, content)).into(),
        }
    }

    fn with(&self, key: &DeviceKey, ask: impl FnOnce(&Far) -> Reply) -> Reply {
        let w = self.window(key);
        match Seat::take(&w.asking, ASKING) {
            Some(_seat) => ask(&w.far),
            None => Reply::text(429, "同时问得太多"),
        }
    }

    /// 最上面一条要写的：`{"ok": Look}` 或 `{"error": …}`。
    pub fn look(&self, key: &DeviceKey) -> String {
        match self.window(key).far.look() {
            Ok(look) => json!({"ok": look}).to_string(),
            Err(e) => json!({"error": e}).to_string(),
        }
    }
}

/// 这一台打开着的别的设备。
pub(super) struct There {
    system: Arc<System>,
    /// 这一台自己的页面是哪个来源：只有它能把那边的页面放进框里
    around: String,
    doors: Mutex<HashMap<DeviceKey, Arc<Door>>>,
}

/// 自己的页面来问的。
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Ask {
    /// 要一个带一次性口令的网址，放进框里
    Open(DeviceKey),
    Look(DeviceKey),
    /// 不看了：框里的登录作废
    Close(DeviceKey),
}

impl There {
    pub fn new(system: Arc<System>, around: String) -> Self {
        Self {
            system,
            around,
            doors: Mutex::default(),
        }
    }

    /// 给那台设备的门；没有就开一扇，一直留着。
    fn door(&self, key: &DeviceKey) -> CommandResult<Arc<Door>> {
        let mut doors = lock(&self.doors);
        if let Some(d) = doors.get(key) {
            return Ok(d.clone());
        }
        let far = Far::new(self.system.clone(), *key);
        far.device()?;
        let door = Door::open(far, self.around.clone()).map_err(|e| {
            let m = format!("开不了给那台设备的端口：{e}");
            CommandError::new(CommandErrorCode::Internal, m)
        })?;
        doors.insert(*key, door.clone());
        Ok(door)
    }

    /// 外层的那一页；不是它管的网址就没有。和别的页面一样谁都能取，里面没有秘密。
    pub fn page(&self, path: &str) -> Option<Reply> {
        let key = path.strip_prefix(OUTER)?.parse().ok()?;
        // 开不了的，由页面里的脚本再问一次，说为什么
        let inside = match self.door(&key) {
            Ok(d) => d.gate.origin(),
            Err(_) => "'none'".into(),
        };
        let html = include_str!("assets/there.html").as_bytes();
        Some(Reply {
            policy: Policy::Around(inside),
            ..Reply::new(200, KINDS[0], html)
        })
    }

    pub fn answer(&self, content: &[u8]) -> Reply {
        let r = body::<Ask>(content).and_then(|a| match a {
            Ask::Open(key) => {
                let door = self.door(&key)?;
                door.far.device()?;
                let url = door.gate.url().map_err(|e| invalid(e.to_string()))?;
                Ok(json!({"url": url}))
            }
            Ask::Look(key) => {
                let look = self.door(&key)?.far.look()?;
                Ok(json!({"device": look, "look": self.system.look_now()?}))
            }
            Ask::Close(key) => {
                if let Some(d) = lock(&self.doors).get(&key) {
                    d.gate.shut();
                }
                Ok(json!({}))
            }
        });
        match r {
            Ok(v) => reply(json!({"ok": v}).to_string().into_bytes()),
            Err(e) => error(e),
        }
    }
}

/// 给一台设备的页面开的端口。
struct Door {
    gate: Gate,
    far: Arc<Far>,
    around: String,
    large: Arc<AtomicUsize>,
}

impl Door {
    fn open(far: Arc<Far>, around: String) -> io::Result<Arc<Self>> {
        let (listeners, port) = gate::bind_localhost()?;
        let door = Arc::new(Self {
            // 框和外层不是同一个站点，`SameSite=Strict` 的 cookie 带不来，所以只用令牌
            gate: Gate::new(format!("localhost:{port}"), None),
            far,
            around,
            large: Arc::default(),
        });
        gate::serve(listeners, &door, &Arc::default());
        Ok(door)
    }

    /// 只有外层的框，和框里的页面自己，才能来取。
    fn may_get(r: &Request) -> bool {
        // 不许它留下 Service Worker：以后别的设备正好用到这个端口，会被它接管
        if r.has("service-worker") {
            return false;
        }
        match r.header("sec-fetch-dest") {
            // 直接在标签页里打开的：没有最上面那一条，看不出在操作哪一台
            Some("document" | "serviceworker") => false,
            Some("iframe") => r.path == "/",
            _ => r
                .header("sec-fetch-site")
                .is_none_or(|s| s == "same-origin"),
        }
    }
}

impl Behind for Door {
    const MOST: usize = 16;

    /// 登录过的可以交大的来，行不行由那台设备看。
    fn room(&self, r: &Request) -> Room {
        let length = r.header("content-length").and_then(|n| n.parse().ok());
        let large = length.is_some_and(|n: usize| n > http::MAX_BODY);
        match (large && self.gate.logged_in(r)).then(|| Seat::take(&self.large, LARGE)) {
            Some(Some(seat)) => Room {
                most: LARGEST,
                time: Duration::from_secs(60),
                seat: Some(seat),
            },
            _ => Room::SMALL,
        }
    }

    fn handle(self: &Arc<Self>, r: &Request) -> Reply {
        if !self.gate.right_host(r) {
            return Reply::text(421, "地址不对");
        }
        let reply = match r.method.as_str() {
            "GET" | "HEAD" if Self::may_get(r) => self.far.file(&r.path),
            "GET" | "HEAD" => Reply::text(403, "这一页要从 wishledger 里打开"),
            "POST" => match self.gate.enter(r) {
                Ok(()) => self.far.call(&r.path, &r.body),
                Err(e) => e,
            },
            _ => Reply::text(405, "不支持"),
        };
        let policy = match r.path == http::WORKER {
            true => Policy::Worker,
            false => Policy::Inside(self.around.clone()),
        };
        Reply { policy, ..reply }
    }
}

#[cfg(test)]
mod tests;
