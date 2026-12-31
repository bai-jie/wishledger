//! 界面的例子：从给定的数据开始，像用户那样一步步操作，核对每一步之后界面上有什么；
//! 走完再把每个按钮和表单各试一遍。应用的数据、时间、随机数在内存里模拟，不碰真实资源。

use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use chrono::{DateTime, FixedOffset, TimeDelta};
use serde_json::{Value, json};

use super::{
    READS,
    canvas::{self, Canvas, Looked, Played},
    draw, not_in_view,
    view::{
        Action, Field, FieldKind, Found, FoundKind, Placed, UiAction, View, are_options, is_date,
        is_time,
    },
};
use crate::{
    builtin::{state::Memory, time},
    capability::{
        self, PORT, PORT_LIST, PortDevice, PortListReply, PortOpenReply, PortOpened, to_value,
    },
    examples::{Tried, not_sent, unexpected, wrong_answer},
    helper::Helper,
    manifest::{
        Example, ExampleRequest, ExampleStep, Package, PermissionSpec, ScopeItem, SettingKind,
        Touch,
    },
    optional, picking,
    runs::{Context, PastRun},
    sandbox::{self, Budget, Export, Host, SandboxLimits, Stop, Stopped, StoppedBy},
    text::clip,
    types::{ErrorCode, Reply, RequestError, RequestResult},
};

/// 例子里没写 `now` 时的时间。
const NOW: &str = "2026-01-15T10:00:00+08:00";
/// 自动试的上限。
const MAX_TRIES: usize = 30;
const TRY_TIME: Duration = Duration::from_secs(10);

/// 跑例子所需的东西。
#[derive(Clone, Copy)]
pub(crate) struct Walker<'a> {
    pub package: &'a Package,
    pub code: &'a str,
    pub helper: Option<&'a Helper>,
    pub limits: &'a SandboxLimits,
    /// 一次运行最多发出几个请求
    pub requests: u32,
    /// 做一步最多多久
    pub time: Duration,
    /// 到这时全部要停下
    pub deadline: Instant,
    /// 全部例子一共最多多久，写进说明
    pub total: Duration,
    pub stop: Stop<'a>,
}

/// 模拟的数据、时间和随机数。
#[derive(Clone)]
pub(crate) struct World {
    data: Memory,
    now: DateTime<FixedOffset>,
    /// 取过几次随机数
    random: u64,
    /// 做过的操作，新的在前
    runs: Vec<PastRun>,
    /// 在画布上做过的
    played: Vec<Played>,
    /// 在搜什么
    search: Option<String>,
    /// 别的设备给的端口
    ports: Vec<PortDevice>,
}

impl World {
    pub fn new(e: Option<&Example>) -> Self {
        let now = e.and_then(|e| e.now.as_deref()).unwrap_or(NOW);
        Self {
            data: Memory::new(e.map(|e| e.data.clone()).unwrap_or_default()),
            now: DateTime::parse_from_rfc3339(now).expect("核对过格式"),
            random: 0,
            runs: vec![],
            played: vec![],
            search: None,
            ports: e.map(|e| ports_in(&e.ports)).unwrap_or_default(),
        }
    }

    /// 不写 `steps` 的例子。列出了读数据、看时间的回复的，没有列的也照着来，免得前后不一。
    pub fn of_requests(e: &Example) -> Self {
        let mut w = Self::new(Some(e));
        let mut known = |key: &Value, value: &Value| {
            if let Some(key) = key.as_str()
                && w.data.get(key).is_null()
            {
                // 太大的本来就存不下
                let _ = w.data.set(key, value.clone());
            }
        };
        for r in e.requests.iter() {
            let Reply::Ok(v) = &r.reply else { continue };
            match r.capability.as_str() {
                "state.get" => known(&r.args["key"], &v["value"]),
                "state.list" => {
                    for i in v["items"].as_array().into_iter().flatten() {
                        known(&i["key"], &i["value"]);
                    }
                }
                _ => {}
            }
        }
        let told = (e.requests.iter()).find_map(|r| match &r.reply {
            Reply::Ok(v) if r.capability == "time.now" => {
                DateTime::parse_from_rfc3339(v["iso"].as_str()?).ok()
            }
            _ => None,
        });
        if let (None, Some(t)) = (&e.now, told) {
            w.now = t;
        }
        w
    }

    /// 现在的 `Context`。
    fn seen(&self, context: &Context) -> Context {
        Context {
            runs: self.runs.iter().take(10).cloned().collect(),
            ..context.clone()
        }
    }

    /// 保存数据，只改内存里的。
    pub fn set(&mut self, args: &Value) -> RequestResult {
        let key = args["key"].as_str().unwrap_or_default();
        self.data.set(key, args["value"].clone())?;
        Ok(json!({}))
    }

    /// 打开、关掉一个端口；例子里没有写有哪些的为空。
    pub fn port(&mut self, capability: &str, args: &Value) -> Option<RequestResult> {
        if !["port.open", "port.close"].contains(&capability) || self.ports.is_empty() {
            return None;
        }
        let which = args["port"].as_str().unwrap_or_default();
        let mut all = self.ports.iter_mut().flat_map(|d| &mut d.ports);
        let Some(p) = all.find(|p| p.port == which) else {
            let m = "没有这个端口，或那台设备没有给你用";
            return Some(Err(RequestError::new(ErrorCode::NotFound, m)));
        };
        if capability == "port.close" {
            p.opened = None;
            return Some(Ok(json!({})));
        }
        let address = format!("127.0.0.1:{}", 10_000 + u32::from(p.number));
        p.opened.get_or_insert(PortOpened {
            address: address.clone(),
            connections: 0,
            sent: 0,
            received: 0,
            trouble: None,
        });
        Some(Ok(to_value(&PortOpenReply { address })))
    }

    /// 读数据、看时间、取随机数的回复；别的能力为空。
    pub fn read(&mut self, capability: &str, args: &Value) -> Option<RequestResult> {
        if !READS.contains(&capability) && capability != "random.bytes" {
            return None;
        }
        if let Err(e) = capability::check_request(capability, args) {
            return Some(Err(e));
        }
        Some(Ok(match capability {
            "state.get" => {
                json!({"value": self.data.get(args["key"].as_str().unwrap_or_default())})
            }
            "state.list" => {
                let page = capability::parse(args).and_then(|a| self.data.list(&a));
                return Some(page.map(|p| to_value(&p)));
            }
            "time.now" => to_value(&time::reply(&self.now)),
            PORT_LIST => to_value(&PortListReply {
                devices: self.ports.clone(),
                shared: false,
            }),
            "random.bytes" => {
                let n = args["length"].as_u64().unwrap_or_default();
                // 每次不同，但每回跑例子都一样
                self.random += 1;
                let x = self
                    .random
                    .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    .to_le_bytes();
                let bytes: Vec<u8> = (0..n as usize)
                    .map(|i| x[i % 8].wrapping_add((i / 8) as u8))
                    .collect();
                json!({"bytes": bytes})
            }
            _ => return None,
        }))
    }
}

/// 例子里写的设备和端口，没有写的几项补上平常的值。写错的不算。
fn ports_in(all: &[Value]) -> Vec<PortDevice> {
    let one = |d: &Value| {
        let mut d = d.clone();
        let o = d.as_object_mut()?;
        o.entry("connected").or_insert(json!(true));
        o.entry("ports").or_insert(json!([]));
        for p in o["ports"].as_array_mut()?.iter_mut() {
            p.as_object_mut()?.entry("here").or_insert(json!(true));
        }
        serde_json::from_value(d).ok()
    };
    all.iter().filter_map(one).collect()
}

struct Stage<'a> {
    stop: Stop<'a>,
    /// 清单里没有写 state、port 权限
    no_state: bool,
    no_port: bool,
    world: Mutex<World>,
    view: bool,
    /// 这一步交出去的，看得出当场选了哪些文件
    values: BTreeMap<String, String>,
    requests: AtomicU32,
    max_requests: u32,
    left: Mutex<Vec<ExampleRequest>>,
    problems: Mutex<Vec<String>>,
}

impl Stage<'_> {
    fn answer(&self, capability: &str, args: Value) -> RequestResult {
        if self.requests.fetch_add(1, Ordering::Relaxed) >= self.max_requests {
            return Err(RequestError::new(
                ErrorCode::LimitExceeded,
                self.too_many_requests(),
            ));
        }
        if self.view && !READS.contains(&capability) {
            let e = not_in_view(capability);
            self.problem(e.message.clone());
            return Err(e);
        }
        capability::check_request(capability, &args)?;
        if let Some(f) = picking::field(capability, &args)
            && self.values.get(f).is_none_or(String::is_empty)
        {
            let m = format!("字段 {} 没有选文件", clip(f, 100));
            if !self.values.contains_key(f) {
                self.problem(format!(
                    "{m}：path 要写 \"picked:字段名\"，字段是这一步提交的表单里的，kind 是 file"
                ));
            }
            return Err(RequestError::new(ErrorCode::NotFound, m));
        }
        // 数据、时间、随机数自动回答；例子里还是列了的，对得上就算发过
        let listed = |left: &mut Vec<ExampleRequest>| {
            (left.iter())
                .position(|r| r.asks(capability, &args))
                .map(|i| left.remove(i))
        };
        let mut w = self.world.lock().unwrap();
        if capability.starts_with("state.") && self.no_state {
            let m = format!("没有得到允许：{capability}（清单里没有写权限 state）");
            return Err(RequestError::new(ErrorCode::Denied, m));
        }
        if capability.starts_with("port.") && self.no_port {
            let m = format!("没有得到允许：{capability}（清单里没有写权限 port）");
            return Err(RequestError::new(ErrorCode::Denied, m));
        }
        if capability == "state.set" {
            listed(&mut self.left.lock().unwrap());
            return w.set(&args);
        }
        if let Some(r) = w.read(capability, &args) {
            return r;
        }
        if let Some(r) = w.port(capability, &args) {
            // 例子里写了打不开的，照例子的
            return match listed(&mut self.left.lock().unwrap()).map(|r| r.reply) {
                Some(Reply::Error(e)) => Err(e),
                _ => r,
            };
        }
        let mut left = self.left.lock().unwrap();
        if let Some(r) = listed(&mut left) {
            if let Some(p) = wrong_answer(capability, &args, &r.reply) {
                self.problem(p);
            }
            return r.reply.into_result();
        }
        let p = unexpected(&left, capability, &args);
        self.problem(p.clone());
        Err(RequestError::new(ErrorCode::Unavailable, p))
    }

    fn too_many_requests(&self) -> String {
        format!("请求超过 {} 个，已中止", self.max_requests)
    }

    fn problem(&self, p: String) {
        self.problems.lock().unwrap().push(clip(&p, 1000));
    }
}

impl Host for Stage<'_> {
    fn request(&self, capability: &str, args: Value, _reason: Option<String>) -> Reply {
        self.answer(capability, args).into()
    }
    fn log(&self, _line: &str) {}
    fn cancelled(&self) -> Option<Stopped> {
        let many = self.problems.lock().unwrap().len() >= 20;
        if !many && self.requests.load(Ordering::Relaxed) > self.max_requests {
            return Some(Stopped::new(StoppedBy::Limit, self.too_many_requests()));
        }
        let why = many.then(|| "不符的地方太多".into());
        let why = why.or_else(|| (self.stop)())?;
        Some(Stopped::new(StoppedBy::System, why))
    }
}

/// 画出来的界面。
struct Drawn {
    view: View,
    /// 每块画布试出来的，照 `View::canvases` 的顺序
    canvases: Vec<Looked>,
}

impl Drawn {
    fn text(&self) -> String {
        self.with_canvases(self.view.text())
    }
    fn text_without_options(&self) -> String {
        self.with_canvases(self.view.text_without_options())
    }
    fn with_canvases(&self, text: String) -> String {
        let drawn = self.canvases.iter().flat_map(|c| c.texts.iter().cloned());
        std::iter::once(text)
            .chain(drawn)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 做一次操作的结果。
struct Acted {
    result: Result<Value, Stopped>,
    /// 多出的请求
    problems: Vec<String>,
    /// 没有发出的请求
    left: Vec<ExampleRequest>,
}

impl Walker<'_> {
    /// 这一步最多还能跑多久；没有时间了为空。
    pub fn time_left(&self) -> Option<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        (!left.is_zero()).then(|| left.min(self.time))
    }

    pub fn too_long(&self) -> String {
        format!("例子一共跑了超过 {} 秒", self.total.as_secs_f64())
    }

    fn stage(&self, world: &World, act: Option<&UiAction>, left: &[ExampleRequest]) -> Stage<'_> {
        Stage {
            stop: self.stop,
            no_state: !self.package.manifest.permissions.contains_key("state"),
            no_port: !self.package.manifest.permissions.contains_key(PORT),
            world: Mutex::new(world.clone()),
            view: act.is_none(),
            values: act.map(|a| a.values.clone()).unwrap_or_default(),
            requests: AtomicU32::new(0),
            max_requests: self.requests,
            left: Mutex::new(left.to_vec()),
            problems: Mutex::default(),
        }
    }

    fn view(&self, world: &World, context: &Context) -> Result<Drawn, String> {
        let time = self.time_left().ok_or_else(|| self.too_long())?;
        let time = time.min(Duration::from_secs(5));
        let s = self.stage(world, None, &[]);
        let context = &Context {
            search: world.search.clone(),
            ..world.seen(context)
        };
        let v = draw(self.helper, self.code, context, &s, time, self.limits);
        if self.time_left().is_none() {
            return Err(self.too_long());
        }
        // 应用可能把错误接住了
        if let Some(p) = s.problems.into_inner().unwrap().pop() {
            return Err(p);
        }
        let view = v.map_err(|e| e.reason)?;
        if let Some(p) = view.unusable() {
            return Err(p);
        }
        let view = self.files(view)?;
        let mut canvases = vec![];
        for on in view.canvases() {
            canvases.push(self.canvas(world, &on, &[])?);
        }
        Ok(Drawn { view, canvases })
    }

    /// 试一块画布，在上面做这几下。
    fn canvas(&self, world: &World, on: &Placed, touches: &[Touch]) -> Result<Looked, String> {
        let time = self.time_left().ok_or_else(|| self.too_long())?;
        let time = time.min(Duration::from_secs(5));
        let now = world.now.timestamp_millis();
        let past = (world.played.iter())
            .filter(|p| p.name == on.name)
            .collect();
        let c = Canvas { on, past, now };
        let r = canvas::look(
            self.helper,
            self.code,
            &c,
            touches,
            time,
            self.limits,
            self.stop,
        );
        let at = format!("画布 {}", on.name);
        let r = r.map_err(|e| format!("{at} 出错：{}", clip(&e.reason, 1000)))?;
        match r.problems.is_empty() {
            true => Ok(r),
            false => Err(format!("{at}：{}", r.problems.join("；"))),
        }
    }

    /// 在画布上做这几下，它发出哪些操作。
    fn touched(
        &self,
        world: &mut World,
        view: &Drawn,
        touches: &[Touch],
    ) -> Result<Vec<Action>, String> {
        let all = view.view.canvases();
        let wanted = touches.iter().find_map(|t| t.name.as_deref());
        let found = match wanted {
            Some(n) => all.iter().find(|on| on.name == n),
            None => all.first(),
        };
        let Some(on) = found else {
            return Err(match wanted {
                Some(n) => format!("界面里没有画布 {}", clip(n, 40)),
                None => "界面里没有画布，不能写 canvas".into(),
            });
        };
        for t in touches {
            let what = [&t.tap, &t.drag, &t.key, &t.input];
            let n = what.iter().filter(|x| x.is_some()).count()
                + usize::from(t.wait.is_some())
                + usize::from(t.leave == Some(true));
            if n != 1 || t.drag.is_some() != t.to.is_some() {
                return Err(
                    "canvas 的每一项只写 tap、drag（和 to）、key、input、wait、leave: true 中的一样".into(),
                );
            }
        }
        let sends = self.canvas(world, on, touches)?.sends();
        world.played.push(Played {
            name: on.name.to_string(),
            data: on.data.clone(),
            touches: touches.to_vec(),
        });
        Ok(sends)
    }

    /// 例子不碰真的文件，只看有没有写权限。
    fn files(&self, v: View) -> Result<View, String> {
        let may = (self.package.manifest.permissions).contains_key(capability::IMAGE_CONTENT);
        if !may && !v.pictures().is_empty() {
            return Err(format!(
                "界面里有图片，但清单里没有写权限 {}，会显示不出来",
                capability::IMAGE_CONTENT
            ));
        }
        let picks = |photo: bool| {
            v.actions().iter().any(|f| {
                matches!(&f.kind, FoundKind::Form(all)
                    if all.iter().any(|x| x.kind == FieldKind::File && (x.photo || !photo)))
            })
        };
        let may = |s: &PermissionSpec| {
            matches!(s, PermissionSpec::Scope(all)
                if all.iter().any(|i| matches!(i, ScopeItem::Picked { .. })))
        };
        let all = &self.package.manifest.permissions;
        if picks(true) && !all.get(capability::IMAGE_CONTENT).is_some_and(may) {
            return Err(format!(
                "表单里有要照片的字段（photo），但清单里没有写能看它：\"{}\": [{{\"picked\": \"file\"}}]",
                capability::IMAGE_CONTENT
            ));
        }
        match picks(false) && !all.values().any(may) {
            false => Ok(v),
            true => Err(
                "表单里有选文件的字段，但清单里没有写能读它：fs.read（或 fs.read_raw、fs.read_image）的范围里写 {\"picked\": \"file\"}"
                    .into(),
            ),
        }
    }

    fn act(
        &self,
        world: &mut World,
        context: &Context,
        a: &UiAction,
        requests: &[ExampleRequest],
    ) -> Acted {
        let failed = |m: String| Acted {
            result: Err(Stopped::new(StoppedBy::System, m)),
            problems: vec![],
            left: vec![],
        };
        let Some(time) = self.time_left() else {
            return failed(self.too_long());
        };
        let s = self.stage(world, Some(a), requests);
        let args = vec![to_value(a), to_value(&world.seen(context))];
        let budget = Budget::new(time);
        let result = sandbox::run(
            self.helper,
            self.code,
            Export::Act,
            args,
            &s,
            &budget,
            self.limits,
        );
        if self.time_left().is_none() {
            return failed(self.too_long());
        }
        *world = s.world.into_inner().unwrap();
        if let Ok(v) = &result {
            let past = PastRun {
                at: world.now.format("%Y-%m-%d %H:%M").to_string(),
                says: v.as_str().unwrap_or_default().into(),
                failed: false,
            };
            world.runs.insert(0, past);
        }
        // 不同的操作不在同一刻
        world.now += TimeDelta::seconds(1);
        Acted {
            result,
            problems: s.problems.into_inner().unwrap(),
            left: s.left.into_inner().unwrap(),
        }
    }

    fn context(&self, e: Option<&Example>) -> Context {
        let mut settings = self.package.manifest.default_settings();
        // 用户打开界面时，必填的文件夹总是选过了；例子没有写的，先当作选了一个
        for (k, x) in &self.package.manifest.settings {
            if x.required && x.kind == SettingKind::Folder {
                settings
                    .entry(k.clone())
                    .or_insert_with(|| "~/选的文件夹".into());
            }
            if x.required && x.kind == SettingKind::Port {
                let first =
                    e.and_then(|e| e.ports.iter().find_map(|d| d["ports"][0]["port"].as_str()));
                settings
                    .entry(k.clone())
                    .or_insert_with(|| first.unwrap_or("选的端口").into());
            }
        }
        settings.extend(e.map(|e| e.settings.clone()).unwrap_or_default());
        Context {
            settings,
            next_run: None,
            runs: vec![],
            search: None,
        }
    }

    /// 分享来的放得进去：清单里写的表单现在就在，字段也对得上。
    fn receives(&self, v: &View) -> Result<(), String> {
        let ui = self.package.manifest.ui.as_ref();
        for r in ui.iter().flat_map(|u| &u.receives) {
            let form = v.actions().iter().find_map(|f| match f.kind {
                FoundKind::Form(all) if f.action.name == r.action => Some(all),
                _ => None,
            });
            let fields = form.ok_or_else(|| {
                format!(
                    "ui.receives 写了表单 {}，但界面里没有 action 是它的表单；没有数据时也要有，才能随时往里分享",
                    r.action
                )
            })?;
            let has = |name: &str, kinds: &[FieldKind]| {
                fields
                    .iter()
                    .any(|f| f.name == name && kinds.contains(&f.kind))
            };
            let words = (r.words())
                .find(|(_, name)| !has(name, &[FieldKind::Text, FieldKind::Multiline]))
                .map(|(what, name)| (what, name, "text 或 multiline"));
            let image = (r.image.iter())
                .find(|name| !has(name, &[FieldKind::File]))
                .map(|name| ("image", name.as_str(), "file"));
            if let Some((what, name, kind)) = words.or(image) {
                return Err(format!(
                    "ui.receives 的 {what} 写了字段 {name}，但表单 {} 里没有叫这个、kind 是 {kind} 的字段",
                    r.action
                ));
            }
        }
        Ok(())
    }

    /// 刚装好、什么数据都没有时，界面要画得出来，分享来的也放得进去。没有问题时返回空。
    pub fn first_open(&self) -> Option<Tried> {
        let e = self.package.examples.iter().find(|e| !e.steps.is_empty());
        let context = self.context(e);
        let mut world = World::new(e);
        world.data = Memory::default();
        let drawn = self.view(&world, &context);
        let p = drawn.and_then(|d| self.receives(&d.view)).err()?;
        let name = "自动检查：刚装好、没有数据时打开界面";
        Some(Tried::new(name, vec![clip(&p, 1000)]))
    }

    /// 走一遍例子。没有问题时再自动试一遍，有问题才多一项结果。
    pub fn example(&self, e: &Example) -> Vec<Tried> {
        let context = self.context(Some(e));
        let mut world = World::new(Some(e));
        let mut at = None;
        let view = match self.steps(e, &context, &mut world, &mut at) {
            Ok(view) => view,
            Err(problems) => {
                let tried = Tried::new(&e.name, problems);
                let (stopped, wants_input) = at.unzip();
                let wants_input = wants_input.unwrap_or(false);
                return vec![Tried {
                    stopped,
                    wants_input,
                    ..tried
                }];
            }
        };
        let mut out = vec![Tried::new(&e.name, vec![])];
        let problems = self.try_all(&view, &context, &world);
        if !problems.is_empty() {
            let name = format!("自动检查：接着“{}”，把每个按钮和表单各试一遍", e.name);
            out.push(Tried::new(name, problems));
        }
        out
    }

    /// `stopped`：没有走通时，如果是那一步的操作没有做完，原因原样放在这里，
    /// 另外说例子是不是写着那一步应当填得不对。
    fn steps(
        &self,
        e: &Example,
        context: &Context,
        world: &mut World,
        stopped: &mut Option<(Stopped, bool)>,
    ) -> Result<Drawn, Vec<String>> {
        let draw = |world: &World, at: &str| {
            self.view(world, context)
                .map_err(|p| vec![format!("{at}界面画不出来：{}", clip(&p, 1000))])
        };
        let mut view = draw(world, "一开始，")?;
        for (i, s) in e.steps.iter().enumerate() {
            let at = format!("第 {} 步：", i + 1);
            let mut problems = vec![];
            let wrong = |p: String| vec![format!("{at}{p}")];
            let mut acts = vec![];
            let mut stopped_early = false;
            let mut said = String::new();
            if !s.canvas.is_empty() {
                let sends = (self.touched(world, &view, &s.canvas)).map_err(wrong)?;
                if let Some(want) = &s.act
                    && sends != [want.clone()]
                {
                    let got = match sends.is_empty() {
                        true => "什么都没有发".into(),
                        false => json!(sends).to_string(),
                    };
                    let p = format!("画布应当发出 {}，实际是：{}", json!(want), clip(&got, 600));
                    return Err(wrong(p));
                }
                acts.extend(sends.into_iter().map(|a| UiAction {
                    name: a.name,
                    data: a.data,
                    values: BTreeMap::new(),
                }));
                if acts.is_empty() && (!s.requests.is_empty() || s.input_error.is_some()) {
                    return Err(wrong("画布什么操作都没有发出".into()));
                }
            } else if let Some(act) = &s.act {
                let a = match pick(&view.view, act, &s.values) {
                    // 打完一局才发的这种，几下点不出来，当作是画布发出的
                    Err(NotDone::Impossible(_))
                        if !view.canvases.is_empty() && s.values.is_empty() =>
                    {
                        Some(UiAction {
                            name: act.name.clone(),
                            data: act.data.clone(),
                            values: BTreeMap::new(),
                        })
                    }
                    // 例子要的就是填错了不收，网页已经不收了
                    Err(NotDone::Stopped(_)) if s.input_error.is_some() => {
                        stopped_early = true;
                        None
                    }
                    Err(NotDone::Stopped(p) | NotDone::Impossible(p)) => return Err(wrong(p)),
                    Ok(a) => Some(a),
                };
                acts.extend(a);
            }
            if let Some(words) = &s.search {
                if s.act.is_some() || !s.canvas.is_empty() {
                    return Err(wrong("写了 search，就不能再写 act、canvas".into()));
                }
                if !view.view.searches_all() {
                    return Err(wrong("界面里没有写 search_all 的 column，不能搜".into()));
                }
                world.search = super::searched(words);
                view = draw(world, &format!("{at}搜索时，"))?;
            }
            let many = acts.len();
            for (i, a) in acts.iter().enumerate() {
                if let Err(p) = super::view::check_action(
                    "画布发出的操作",
                    &Action {
                        name: a.name.clone(),
                        data: a.data.clone(),
                    },
                ) {
                    return Err(wrong(p));
                }
                // 画布一次发了几个时，请求和预期的错误算在最后一个上
                let last = i + 1 == many;
                let plain = ExampleStep::default();
                let s = if last { s } else { &plain };
                let before = world.clone();
                let done = self.act(world, context, a, &s.requests);
                let end = done.result.as_ref().err().cloned();
                said = (done.result.as_ref().ok())
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                *stopped = end.map(|e| (e, s.input_error.is_some()));
                problems = check_act(s, done);
                if !problems.is_empty() {
                    break;
                }
                if let Some(p) = self.without_optional(before, context, a, &s.requests) {
                    problems.push(p);
                    break;
                }
                *stopped = None;
                // 不在界面上了的画布就关了，再出现时从头来
                view = draw(world, &format!("{at}做完之后，"))?;
                let still: Vec<_> = view.view.canvases().iter().map(|c| c.name).collect();
                world.played.retain(|p| still.contains(&&*p.name));
            }
            if many == 0 && !s.canvas.is_empty() {
                view = draw(world, &format!("{at}做完之后，"))?;
            }
            if many > 0 || stopped_early || !s.canvas.is_empty() {
                // 做过了，下面只核对界面
            } else if !s.values.is_empty() || !s.requests.is_empty() || s.input_error.is_some() {
                problems.push("没有写 act，不能写 values、requests、input_error".into());
            }
            if problems.is_empty() {
                // 做完后说的那句也显示在界面上
                let text = [view.text(), said].join("\n");
                // 差几个空格看不出来，不算
                let tight = |t: &str| t.split_whitespace().collect::<String>();
                let all = tight(&text);
                for t in s.shows.iter().filter(|t| !all.contains(&tight(t))) {
                    problems.push(format!("界面上应当有“{t}”，但没有"));
                }
                // 如记账时可选的类别：没有这一类的账，它也在下拉框里
                let shown = view.text_without_options();
                // 提示里举例用的词（“如 午饭、门票”）刚好和删掉的那条同名，不算没删掉
                let data = data_of(e);
                let left = |t: &String| {
                    let mut lines = shown.lines().filter(|l| l.contains(t.as_str()));
                    match data.contains(t.as_str()) {
                        true => lines.any(|l| l == t || !self.written(l)),
                        false => lines.next().is_some() || shown.contains(t.as_str()),
                    }
                };
                for t in s.hides.iter().filter(|t| left(t)) {
                    problems.push(format!("界面上不应当有“{t}”，但还有"));
                }
                if !problems.is_empty() {
                    problems.push(format!(
                        "这时界面上的文字：{}",
                        clip(text.trim_end().replace('\n', " / ").as_str(), 600)
                    ));
                }
            }
            if !problems.is_empty() {
                return Err((problems.into_iter()).map(|p| format!("{at}{p}")).collect());
            }
        }
        Ok(view)
    }

    /// 这一步用到了用到时才要的权限：用户不给时再做一遍，不能卡住，做完界面还画得出来。
    /// 没做成而出错不算问题，由系统告诉用户。
    fn without_optional(
        &self,
        mut world: World,
        context: &Context,
        a: &UiAction,
        requests: &[ExampleRequest],
    ) -> Option<String> {
        let mut requests = requests.to_vec();
        let mut any = false;
        for r in &mut requests {
            let m = &self.package.manifest;
            if optional::asks_for(m, &context.settings, &r.capability, &r.args, false) {
                r.reply = Reply::Error(optional::denied(&r.capability));
                any = true;
            }
        }
        if !any {
            return None;
        }
        let at = "用户没有给用到时才要的权限（请求得到 denied）时，";
        let done = self.act(&mut world, context, a, &requests);
        if let Err(e) = &done.result
            && e.by == StoppedBy::Limit
        {
            return Some(format!("{at}没有停下来：{}", clip(&e.reason, 600)));
        }
        let p = self.view(&world, context).err()?;
        Some(format!("{at}界面画不出来：{}", clip(&p, 600)))
    }

    /// 界面上的这一行是代码里写好的，不是数据。
    fn written(&self, line: &str) -> bool {
        self.package.sources.values().any(|s| s.contains(line))
    }

    /// 从走完的样子开始，每个操作各在一份数据上试：不能出错，做完界面还画得出来。
    /// 应用说填得不对，或发了例子里没有回复的请求而失败，都不算错。
    fn try_all(&self, drawn: &Drawn, context: &Context, world: &World) -> Vec<String> {
        // 自动试的另有时限；到时候就停，不算问题
        let limited = Self {
            deadline: self.deadline.min(Instant::now() + TRY_TIME),
            ..*self
        };
        let mut seen = HashSet::new();
        let mut tries = vec![];
        for f in drawn.view.actions() {
            if !seen.insert(format!("{} {}", f.action.name, f.action.data)) {
                continue;
            }
            match f.kind {
                FoundKind::Form(fields) => {
                    for sample in [Sample::Good, Sample::Empty, Sample::Odd] {
                        tries.push((f.clone(), sample, fill(fields, sample, world)));
                    }
                }
                FoundKind::Chat { again } => {
                    let say = BTreeMap::from([("text".into(), "你好".into())]);
                    tries.push((f.clone(), Sample::Good, say));
                    if again {
                        tries.push((f.clone(), Sample::Empty, BTreeMap::new()));
                    }
                }
                _ => tries.push((f.clone(), Sample::Good, values_of(&f))),
            }
        }
        // 先让每个操作都试到一次
        tries.sort_by_key(|t| t.1 as u8);
        let mut problems = vec![];
        self.try_canvases(&limited, drawn, context, world, &mut problems);
        for (f, _, values) in tries.into_iter().take(MAX_TRIES) {
            if (self.stop)().is_some() || problems.len() >= 5 {
                break;
            }
            let shown = clip(&json!(values).to_string(), 300);
            let at = format!("点“{}”（{}，填 {shown}）", f.label, f.action.name);
            let mut world = world.clone();
            let a = UiAction {
                name: f.action.name.clone(),
                data: f.action.data.clone(),
                values,
            };
            let done = limited.act(&mut world, context, &a, &[]);
            if limited.time_left().is_none() {
                break;
            }
            match done.result {
                Err(e) if e.by != StoppedBy::Input && done.problems.is_empty() => {
                    problems.push(format!(
                        "{at} 出错：{}；填得不对时要抛出 InputError",
                        clip(&e.reason, 600)
                    ));
                    continue;
                }
                _ => {}
            }
            let drawn = limited.view(&world, context);
            if limited.time_left().is_none() {
                break;
            }
            if let Err(p) = drawn {
                problems.push(format!("{at} 之后界面画不出来：{}", clip(&p, 600)));
            }
        }
        problems
    }
}

/// 画布上自动试几下。
const MAX_TOUCHES: usize = 8;

impl Walker<'_> {
    /// 画布上能点的各点一下，再拖一个到最远的地方：发出的操作不能让应用出错。
    fn try_canvases(
        &self,
        limited: &Self,
        drawn: &Drawn,
        context: &Context,
        world: &World,
        problems: &mut Vec<String>,
    ) {
        for (on, l) in drawn.view.canvases().iter().zip(&drawn.canvases) {
            let name = on.name;
            let mut tries: Vec<Touch> = (l.taps.iter().take(MAX_TOUCHES))
                .map(|id| Touch {
                    tap: Some(id.clone()),
                    ..Default::default()
                })
                .collect();
            if let [a, b] = &l.far[..] {
                tries.push(Touch {
                    drag: Some(a.clone()),
                    to: Some(b.clone()),
                    ..Default::default()
                });
            }
            for t in tries {
                if (self.stop)().is_some() || limited.time_left().is_none() {
                    return;
                }
                let at = match (&t.tap, &t.drag) {
                    (Some(id), _) => format!("在画布 {name} 上点“{}”，再离开", clip(id, 60)),
                    (_, id) => format!(
                        "在画布 {name} 上拖“{}”，再离开",
                        clip(id.as_deref().unwrap_or_default(), 60)
                    ),
                };
                // 接着离开：那时发出的也要做得成
                let away = Touch {
                    leave: Some(true),
                    ..Default::default()
                };
                let sends = match limited.canvas(world, on, &[t, away]) {
                    Ok(l) => l.sends(),
                    Err(_) if limited.time_left().is_none() => return,
                    Err(p) => {
                        problems.push(format!("{at}：{p}"));
                        continue;
                    }
                };
                let mut world = world.clone();
                for a in sends {
                    let a = UiAction {
                        name: a.name,
                        data: a.data,
                        values: BTreeMap::new(),
                    };
                    let done = limited.act(&mut world, context, &a, &[]);
                    let failed = done.result.err().filter(|e| {
                        e.by != StoppedBy::Input
                            && done.problems.is_empty()
                            && limited.time_left().is_some()
                    });
                    if let Some(e) = failed {
                        let sent = clip(&json!({"name": a.name, "data": a.data}).to_string(), 200);
                        problems.push(format!("{at}，发出 {sent}，出错：{}", clip(&e.reason, 600)));
                    }
                }
            }
        }
    }
}

fn check_act(s: &ExampleStep, done: Acted) -> Vec<String> {
    let mut problems = done.problems;
    match (done.result, &s.input_error) {
        (Ok(_), None) => {}
        (Ok(_), Some(want)) => {
            problems.push(format!("应当说填得不对（{want}），但成功了"));
        }
        (Err(e), want) if e.by == StoppedBy::Input => match want {
            Some(want) if e.reason.contains(want.as_str()) => {}
            _ => problems.push(format!("应用说填得不对：{}", e.reason)),
        },
        // 已经说过的不再说一遍
        (Err(e), _) if (problems.iter()).any(|p| e.reason.starts_with(p.as_str())) => {}
        (Err(e), _) => problems.push(format!("操作失败：{}", e.reason)),
    }
    problems.extend(not_sent(&done.left, &problems));
    problems
}

/// 例子里给的数据：一开始保存着的、填的、别的能力回复的。
fn data_of(e: &Example) -> String {
    let steps = e.steps.iter().map(|s| json!([s.values, s.requests]));
    json!([e.data, steps.collect::<Vec<_>>()]).to_string()
}

/// 例子里的这一步在界面上做不了。
enum NotDone {
    /// 填得不对，网页在提交前就拦下来了，不会交给应用
    Stopped(String),
    /// 界面上没有这样的操作
    Impossible(String),
}

/// 在当时的界面里找到要做的操作，补齐没写的字段。
fn pick(view: &View, act: &Action, values: &BTreeMap<String, String>) -> Result<UiAction, NotDone> {
    let all = view.actions();
    let name = |a: &Action| match a.data.is_null() {
        true => a.name.clone(),
        false => format!("{} {}", a.name, a.data),
    };
    // 几个列表换先后用同一个操作时，看 key 是哪一个列表的
    let fits = |f: &&Found| match &f.kind {
        FoundKind::Order(keys) => moved(keys, values).is_some(),
        _ => true,
    };
    let same = || all.iter().filter(|f| f.action == act);
    let Some(f) = same().find(fits).or_else(|| same().next()) else {
        let mut have: Vec<_> = all.iter().map(|f| name(f.action)).collect();
        have.dedup();
        return Err(NotDone::Impossible(format!(
            "界面上没有操作 {}；有的是：{}",
            name(act),
            clip(&have.join("、"), 500)
        )));
    };
    let mut filled = values_of(f);
    match &f.kind {
        FoundKind::Form(fields) => {
            for (k, v) in values {
                let field = (fields.iter().find(|x| x.name == *k))
                    .ok_or_else(|| NotDone::Impossible(format!("这个表单里没有字段 {k}")))?;
                check_value(field, v).map_err(|e| match field.kind {
                    FieldKind::Number | FieldKind::Date | FieldKind::Time => NotDone::Stopped(e),
                    _ => NotDone::Impossible(e),
                })?;
                filled.insert(k.clone(), v.clone());
            }
            if let Some(x) = (fields.iter()).find(|x| x.required && filled[&x.name].is_empty()) {
                let p = format!("必填的字段 {} 没有填，提交不了", x.name);
                return Err(NotDone::Stopped(p));
            }
        }
        FoundKind::Chat { again } => {
            let said = values.get("text").map_or("", |t| t.trim());
            if values.keys().any(|k| k != "text") || (said.is_empty() && !again) {
                return Err(NotDone::Impossible(format!(
                    "在对话里说话，values 写 {{\"text\": \"说的话\"}}；最后一条是用户说的、还没有回答时，不写 values 就是点“再试一次”。这一步的操作是 {}",
                    name(act)
                )));
            }
            if !said.is_empty() {
                filled.insert("text".into(), said.into());
            }
        }
        FoundKind::Order(keys) if !values.is_empty() => {
            filled = moved(keys, values)
                .ok_or_else(|| NotDone::Impossible("换先后的 values 里，order 要是原来那些 key 换了一条的位置，一行一个；key 是挪动的那一条".into()))?;
        }
        _ if !values.is_empty() && *values != filled => {
            let p = format!("{} 不是表单，不用写 values", name(act));
            return Err(NotDone::Impossible(p));
        }
        _ => {}
    }
    Ok(UiAction {
        name: act.name.clone(),
        data: act.data.clone(),
        values: filled,
    })
}

/// 例子里写的新的先后。没写 `key` 就看出来是哪一条。
fn moved(keys: &[&str], values: &BTreeMap<String, String>) -> Option<BTreeMap<String, String>> {
    let order: Vec<&str> = values.get("order")?.split('\n').collect();
    let without = |all: &[&str], k: &str| -> Vec<String> {
        (all.iter().filter(|x| **x != k))
            .map(|x| x.to_string())
            .collect()
    };
    let one = |k: &&&str| order.contains(k) && without(keys, k) == without(&order, k);
    let key = match values.get("key") {
        Some(k) => keys.iter().filter(|x| *x == k).find(one)?,
        None => keys.iter().find(one)?,
    };
    if order.len() != keys.len() || values.keys().any(|k| k != "order" && k != "key") {
        return None;
    }
    Some(BTreeMap::from([
        ("key".into(), key.to_string()),
        ("order".into(), order.join("\n")),
    ]))
}

/// 用户什么都不改时交出去的内容。
fn values_of(f: &Found) -> BTreeMap<String, String> {
    match &f.kind {
        FoundKind::Button | FoundKind::Chat { .. } => BTreeMap::new(),
        // 最后一条挪到最前面
        FoundKind::Order(keys) => {
            let (last, rest) = keys.split_last().expect("至少两条");
            let order: Vec<_> = std::iter::once(last).chain(rest).copied().collect();
            BTreeMap::from([
                ("key".into(), last.to_string()),
                ("order".into(), order.join("\n")),
            ])
        }
        FoundKind::Checkbox { checked } => {
            BTreeMap::from([("checked".into(), (!checked).to_string())])
        }
        FoundKind::Form(fields) => fields
            .iter()
            .map(|x| (x.name.clone(), untouched(x)))
            .collect(),
    }
}

/// 没有动过的字段交出去的值。开关总有一个样子。
fn untouched(f: &Field) -> String {
    let empty = match f.kind {
        FieldKind::Toggle => "false",
        _ => "",
    };
    (f.value.clone().filter(|v| !v.is_empty())).unwrap_or_else(|| empty.into())
}

/// 网页上填不出来的值，例子里也不能写。
fn check_value(f: &Field, v: &str) -> Result<(), String> {
    let ok = v.is_empty()
        || match f.kind {
            FieldKind::Number => v.parse::<f64>().is_ok_and(|n| {
                f.min.is_none_or(|min| n >= min) && f.max.is_none_or(|max| n <= max)
            }),
            FieldKind::Time => is_time(v),
            FieldKind::Toggle => ["true", "false"].contains(&v),
            FieldKind::Multi => are_options(f.options.as_deref().unwrap_or_default(), v),
            FieldKind::Date => is_date(v),
            FieldKind::Select => f.options.iter().flatten().any(|o| o.label() == v),
            FieldKind::Text => !v.contains('\n'),
            // 只写文件名
            FieldKind::File => !v.contains(['\n', '/', '\\']),
            FieldKind::Multiline => true,
        };
    match ok {
        true => Ok(()),
        false => Err(format!("字段 {} 填不了 {v:?}", f.name)),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Sample {
    Good,
    Odd,
    Empty,
}

fn fill(fields: &[Field], how: Sample, world: &World) -> BTreeMap<String, String> {
    let one = |f: &Field| -> String {
        let filled = f.value.clone().filter(|v| !v.is_empty());
        let first = f.options.iter().flatten().next();
        match (how, f.kind) {
            (Sample::Good, _) if filled.is_some() => filled.unwrap_or_default(),
            (Sample::Empty, FieldKind::Toggle) => "false".into(),
            (_, FieldKind::Toggle) => "true".into(),
            (Sample::Empty, _) if !f.required => String::new(),
            (_, FieldKind::Select | FieldKind::Multi) => {
                first.map(|o| o.label().into()).unwrap_or_default()
            }
            (Sample::Odd, FieldKind::Time) => "23:59".into(),
            (_, FieldKind::Time) => "09:30".into(),
            // 填得进去的最小的数
            (Sample::Odd, FieldKind::Number) => f.min.unwrap_or(-1e300).to_string(),
            (Sample::Odd, FieldKind::Date) => "0001-02-03".into(),
            (Sample::Odd, FieldKind::File) => {
                "很长".repeat(90) + " <b>'\"\u{1F600}." + if f.photo { "jpg" } else { "txt" }
            }
            (Sample::Odd, _) => format!("<b>'\"\\{{}}\u{1F600}\u{202E}{}", "很长".repeat(500)),
            (Sample::Empty, FieldKind::Text | FieldKind::Multiline) => " ".into(),
            (_, FieldKind::Number) => (1.0_f64
                .max(f.min.unwrap_or(1.0))
                .min(f.max.unwrap_or(f64::MAX)))
            .to_string(),
            (_, FieldKind::Date) => world.now.format("%Y-%m-%d").to_string(),
            (_, FieldKind::File) if f.photo => "测试.jpg".into(),
            (_, FieldKind::File) => "测试.txt".into(),
            (_, FieldKind::Text | FieldKind::Multiline) => "测试".into(),
        }
    };
    fields.iter().map(|f| (f.name.clone(), one(f))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 例子里看到的时间，和真的运行时完全一样：不然应用拆 `iso` 时，例子通过、真的运行却出错。
    #[test]
    fn examples_tell_the_time_like_real_runs() {
        for ms in [0, 1_768_442_400_000, 1_790_000_000_000] {
            let real = to_value(&time::reply(&time::local(ms)));
            let iso = real["iso"].as_str().unwrap();
            assert!(!iso.contains('.'), "{iso}");
            let e: Example = serde_json::from_value(json!({"name": "例", "now": iso})).unwrap();
            for mut w in [World::new(Some(&e)), World::of_requests(&e)] {
                let told = w.read("time.now", &json!({})).unwrap().unwrap();
                assert_eq!(told, real);
            }
        }
    }
}
