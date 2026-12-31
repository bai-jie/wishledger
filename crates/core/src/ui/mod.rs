//! 应用界面：应用只描述界面上有什么（view.rs），由系统画出来。
//!
//! 画界面（`AppView`）是只读的：运行应用的 `view`，只能读自己的数据、时间和能连到哪些端口，不记账，
//! 也不等应用正在进行的运行。界面操作（`AppAct`）走平常的路：一个 `ui.action` 事件，
//! 一次运行，应用发出的请求照常送审、记账、可以撤销。点按钮不等于批准。

pub(crate) mod canvas;
pub mod diff;
mod fit;
pub(crate) mod glance;
pub mod look;
pub mod picture;
pub mod view;
pub(crate) mod walk;

use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};

use crate::{
    approver::{DecideRequest, Verdict},
    bounds::check_value,
    builtin::{Cx, Overlay, time},
    capability::{self, PORT_LIST, PortListReply, to_value},
    command::{AppView, CommandError, CommandErrorCode, CommandResult},
    core::{Core, LoadedApp},
    manifest::Scope,
    picking::{self, PickedFile},
    review::sends_to,
    runs::{Context, RunKind},
    sandbox::{self, Budget, Export, Host, SandboxLimits, Stop, Stopped, StoppedBy},
    text::{clip, is_deceptive},
    timeline::RunDetail,
    types::{ErrorCode, Event, Preview, Reply, RequestError, RequestResult},
    ui::view::{Action, UiAction, View},
};

/// 用户在应用的界面里做了一次操作。
pub const ACTION: &str = "ui.action";

/// `view` 里能用的能力。
pub(crate) const READS: &[&str] = &["state.get", "state.list", "time.now", PORT_LIST];

/// 一次操作带的内容。
const MAX_INPUT: usize = 256 * 1024;
const MAX_VALUES: usize = 50;

pub(crate) fn not_in_view(capability: &str) -> RequestError {
    let m = format!(
        "画界面（view）时只能用 {}，不能用 {}；要做别的事，放进 act",
        READS.join("、"),
        clip(capability, 100)
    );
    RequestError::new(ErrorCode::Denied, m)
}

/// 搜的字最多多长。
const MAX_SEARCH: usize = 100;

/// 用户在搜的字，去掉多余的空格；没有字就是没有在搜。
pub(crate) fn searched(words: &str) -> Option<String> {
    let all: Vec<_> = words.split_whitespace().collect();
    let s: String = all.join(" ").chars().take(MAX_SEARCH).collect();
    (!s.is_empty()).then_some(s)
}

/// 在沙箱里运行 `view`，得到检查过的界面。
pub(crate) fn draw(
    helper: Option<&crate::helper::Helper>,
    code: &str,
    context: &Context,
    host: &dyn Host,
    time: Duration,
    limits: &SandboxLimits,
) -> Result<View, Stopped> {
    let args = vec![to_value(context)];
    let budget = Budget::new(time);
    let v = sandbox::run(helper, code, Export::View, args, host, &budget, limits)?;
    view::check(&v).map_err(|e| Stopped::new(StoppedBy::App, e))
}

/// 正在画界面的应用。
#[derive(Default)]
pub struct Drawing {
    apps: Mutex<HashSet<String>>,
    changed: Condvar,
}

struct Turn<'a>(&'a Drawing, &'a str);

impl Drawing {
    /// 等这个应用的上一次画完；太久就算了。
    fn wait<'a>(&'a self, app: &'a str, time: Duration) -> Option<Turn<'a>> {
        let apps = self.apps.lock().unwrap();
        let (mut apps, late) = (self.changed)
            .wait_timeout_while(apps, time, |a| a.contains(app))
            .unwrap();
        (!late.timed_out() && apps.insert(app.into())).then(|| Turn(self, app))
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.apps.lock().unwrap().remove(self.1);
        self.0.changed.notify_all();
    }
}

/// 画界面时处理请求：只读，不记账，但仍要有权限、不违反用户的规则。
struct Reader<'a> {
    core: &'a Core,
    app: &'a LoadedApp,
    /// 启用前看的时候：应用文件带来的数据
    brought: Option<Overlay>,
    /// 比两个版本时：两次都当作这个时刻
    at: Option<i64>,
    requests: AtomicU32,
    stop: Stop<'a>,
}

impl Host for Reader<'_> {
    fn request(&self, capability: &str, args: Value, _reason: Option<String>) -> Reply {
        self.read(capability, &args).into()
    }
    // 不记账，也就没有地方放日志
    fn log(&self, _line: &str) {}
    fn cancelled(&self) -> Option<Stopped> {
        let max = self.core.limits().requests;
        (self.requests.load(Ordering::Relaxed) > max)
            .then(|| Stopped::new(StoppedBy::Limit, format!("请求超过 {max} 个，已中止")))
            .or_else(|| Some(Stopped::new(StoppedBy::System, (self.stop)()?)))
    }
}

impl Reader<'_> {
    fn read(&self, capability: &str, args: &Value) -> RequestResult {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let spec = READS
            .contains(&capability)
            .then(|| capability::find(capability))
            .flatten()
            .ok_or_else(|| not_in_view(capability))?;
        capability::check_request(capability, args)?;
        let core = self.core;
        // 还没有启用的，权限没有同意过：不让它知道有哪些设备
        if capability == PORT_LIST && self.brought.is_some() {
            return Ok(to_value(&PortListReply {
                devices: vec![],
                shared: false,
            }));
        }
        let actor = core
            .builtin(spec.actor)
            .ok_or(RequestError::failed("没有这个 actor"))?;
        let approve = |_: Preview| Ok(());
        let cx = Cx {
            chat: None,
            core,
            app_id: self.app.id(),
            app: Some(self.app),
            request_id: 0,
            depth: 0,
            overlay: self.brought.as_ref(),
            approve: &approve,
            cancelled: &|| None,
            model_time: Duration::ZERO,
            file_bytes: &AtomicU64::new(0),
            run_id: 0,
            files: &Arc::default(),
            in_run: None,
            sending: None,
            read: &OnceLock::new(),
            picked: None,
            tapped: false,
            session: None,
            record_data: &|_| Ok(()),
        };
        let preview = actor.preview(&cx, capability, args);
        let q = DecideRequest {
            request_id: 0,
            app_id: self.app.id().into(),
            app_version: self.app.config.version,
            actor_id: self.app.actor_id(),
            capability: capability.into(),
            args: args.clone(),
            preview: preview.clone(),
            permissions: self.app.permissions.clone(),
            task: None,
            ask_by_default: false,
            workdir: None,
            items: core.items_of(self.app).map_err(RequestError::failed)?,
            askers: vec![],
            contract: None,
            agreed: None,
            handed: None,
            tapped: false,
            live: true,
            once: Default::default(),
            raw_files: Default::default(),
        };
        // 要询问的也不行：没有记账，也不能为画界面打扰用户
        match core.approver().check(&q).map_err(RequestError::failed)? {
            Verdict::Final(d) if d.allowed => {}
            _ => {
                let m = format!("没有得到允许：{capability}");
                return Err(RequestError::new(ErrorCode::Denied, m));
            }
        }
        if let (Some(at), "time.now") = (self.at, capability) {
            return Ok(to_value(&time::reply(&time::local(at))));
        }
        actor.execute(&cx, capability, args, &preview)
    }
}

/// 是它自己画不出来，不是系统正忙。
fn by_app(e: &Stopped) -> bool {
    matches!(e.by, StoppedBy::App | StoppedBy::Input | StoppedBy::Limit)
}

fn not_ready(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::NotReady, m)
}
fn invalid(m: impl Into<String>) -> CommandError {
    CommandError::new(CommandErrorCode::Invalid, m)
}

impl Core {
    /// 界面用的是哪个版本。`preview`：待启用的，见 `to_look_at`。
    fn shown_version(&self, app: &str, preview: bool) -> CommandResult<Arc<LoadedApp>> {
        if preview {
            return self.to_look_at(app);
        }
        let row = self.known(app)?;
        let config = (row.active.as_ref()).ok_or(not_ready("这个应用还没有启用过"))?;
        self.load(app, config).map_err(invalid)
    }

    /// 画出应用的界面。`preview`：看待启用的版本，见 `to_look_at`；`search`：用户正在搜的字。
    pub(crate) fn app_view(
        &self,
        app: &str,
        preview: bool,
        search: Option<&str>,
    ) -> CommandResult<AppView> {
        let row = self.known(app)?;
        let loaded = self.shown_version(app, preview)?;
        if loaded.manifest.ui.is_none() {
            return Err(not_ready("这个应用没有自己的界面"));
        }
        let time = self.limits().view_time;
        let _turn =
            (self.drawing.wait(app, time)).ok_or(not_ready("上一次还没有画完，请稍后再试"))?;
        let host = Reader {
            core: self,
            app: &loaded,
            brought: match preview {
                true => Some(self.brought_overlay(app)?),
                false => None,
            },
            at: None,
            requests: AtomicU32::new(0),
            stop: &|| self.closing_reason(),
        };
        let search = search.and_then(searched);
        // 搜的时候画的只有找到的，首页的要点不照它改
        let mark = match preview || search.is_some() {
            true => None,
            false => Some(self.before_glance(app, &loaded.config)?),
        };
        let context = Context {
            settings: loaded.config.settings.clone(),
            next_run: match preview {
                true => None,
                false => self.next_run_shown(&loaded)?,
            },
            runs: match preview {
                true => vec![],
                false => self.past_runs(app)?,
            },
            search,
        };
        let drawn = draw(
            self.options.helper.as_ref(),
            &loaded.code,
            &context,
            &host,
            time,
            &self.sandbox_limits(),
        );
        if let Some(m) = &mark {
            match &drawn {
                Ok(v) => self.keep_glance(app, m, v.glance())?,
                Err(e) if by_app(e) => self.keep_glance(app, m, None)?,
                Err(_) => {}
            }
        }
        let view = drawn.map_err(|e| {
            let code = match by_app(&e) {
                true => CommandErrorCode::CannotDraw,
                false => CommandErrorCode::NotReady,
            };
            let m = format!("界面画不出来：{}", clip(&e.reason, 2000));
            CommandError::new(code, m)
        })?;
        let version = loaded.config.version;
        let drawing = match preview {
            // 还没启用，不给看用户的文件
            true => None,
            false => (self.pictures).remember(app, version, &view, self.now()),
        };
        let (icon, color) = loaded.manifest.look();
        Ok(AppView {
            app: app.into(),
            icon,
            color,
            name: loaded.manifest.name.clone(),
            version,
            drawing,
            enabled: !preview && row.enabled && row.paused.is_none(),
            reminds: !preview && self.reminders(app)?.is_some() && !self.reminders_silent(app)?,
            view,
            sends_to: self.may_send_to(&loaded)?,
            picks_up_to: picking::most(&loaded.permissions),
        })
    }

    /// 界面里填的内容可能会发给谁。只看权限，不看代码实际做什么。
    fn may_send_to(&self, a: &LoadedApp) -> CommandResult<Vec<String>> {
        let mut out = vec![];
        for (k, s) in &a.permissions {
            if let (true, Scope::Domains(d)) = (k.starts_with("net."), s) {
                out.extend(d.iter().map(|d| crate::secrets::site_in(d).to_string()));
            }
        }
        if !a.manifest.llm_uses.is_empty() {
            for what in a.manifest.llm_uses.keys() {
                out.push(match self.model_for_app(a.id(), what)? {
                    Some(m) => {
                        let title = m.service.map_or(m.config.service, |s| s.title);
                        format!("模型服务 {title}")
                    }
                    None => "你以后选的模型服务".into(),
                });
            }
        }
        for b in self.enabled_apps()? {
            if sends_to(a, &b, self.home()) {
                out.push(format!("应用 {}", b.manifest.name));
            }
        }
        let mut seen = HashSet::new();
        out.retain(|x| seen.insert(x.clone()));
        Ok(out)
    }

    /// 用户在界面里做一次操作，等运行结束。`tap`：那一下的名字和当场选的文件。
    pub(crate) fn app_act(
        &self,
        app: &str,
        version: u32,
        mut a: UiAction,
        label: &str,
        (tap, files): (Option<String>, BTreeMap<String, PickedFile>),
        parent: i64,
    ) -> CommandResult<RunDetail> {
        if tap.as_ref().is_some_and(|t| t.is_empty() || t.len() > 64) {
            return Err(invalid("tap 要有 1 到 64 个字节"));
        }
        let action = Action {
            name: a.name.clone(),
            data: a.data.clone(),
        };
        view::check_action("这个操作", &action).map_err(invalid)?;
        // 只有用户点的那一下带得来
        if !files.is_empty() && tap.is_none() {
            return Err(invalid("当场选的文件要和 tap 一起交"));
        }
        let input = to_value(&a);
        if a.values.len() > MAX_VALUES || input.to_string().len() > MAX_INPUT {
            let kb = MAX_INPUT / 1024;
            return Err(invalid(format!(
                "填的内容太多：最多 {MAX_VALUES} 项，一共 {kb} KB"
            )));
        }
        check_value(&input).map_err(invalid)?;
        let row = self.known(app)?;
        let Some(loaded) = self.load_enabled(app) else {
            return Err(not_ready(match row.paused {
                Some(r) => format!("应用已暂停（{r}），请先启用"),
                None => "应用没有启用，不能操作".into(),
            }));
        };
        if loaded.manifest.ui.is_none() {
            return Err(not_ready("这个应用没有自己的界面"));
        }
        if loaded.config.version != version {
            return Err(CommandError::new(
                CommandErrorCode::Stale,
                "应用已更新，界面可能变了，请看一眼再点",
            ));
        }
        // 下面几样都只拒绝这一次，不暂停应用：是用户自己点的
        let queued = (self.queues.lock().unwrap().get(app)).map_or(0, |q| q.len());
        if queued >= self.limits().actions_queue {
            return Err(not_ready("它还在忙前面的事，请等一等再点"));
        }
        let max = self.limits().actions_per_window;
        if self.recent_runs(app, RunKind::Action)? >= max {
            return Err(not_ready(format!(
                "{} 分钟内操作了 {max} 次，太多了，请过一会儿再点",
                self.limits().rate_window.as_secs() / 60
            )));
        }
        if let Some(r) = self.wrote_too_much(app)? {
            return Err(not_ready(format!("{r}，请过一会儿再点")));
        }
        let picks = picking::take(&loaded.permissions, &mut a.values, files)?;
        let label: String = clip(label, 100)
            .chars()
            .filter(|c| !is_deceptive(*c))
            .collect();
        let mut payload = json!({
            "app": app,
            "version": version,
            "action": a.name,
            "label": label,
            "data": a.data,
            "values": a.values,
        });
        if !picks.is_empty() {
            payload["picked"] = json!(true);
        }
        let event = Event {
            event_type: ACTION.into(),
            payload,
            source: "ui/main".into(),
            target: Some(app.into()),
        };
        let mut mine = None;
        // 还没开始运行就记下，它一问就对得上
        let r = self.publish_and_wait(event, parent, 0, |_, event| {
            mine = tap.map(|t| self.approvals.tapped(event, t, picks));
            Ok(())
        });
        drop(mine);
        r
    }
}
