//! `net.send`：往网站提交内容。收不回，所以：
//!
//! - 要发的东西只由参数决定（`Outgoing::new`），给用户看的全文和实际发出的是同一份；
//! - 清单写了限定的（limits.rs），就拿这一份去核对，超出的不发；
//! - 不跟随重定向：不把内容再发给别处；
//! - 连接之前先占住（sends.rs），开始写数据之后出的错都算“不知道有没有成功”。

use std::{
    collections::BTreeMap,
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::{Value, json};
use ureq::{
    Agent, Body,
    http::Response,
    unversioned::transport::{
        Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
    },
};
use url::Url;

use super::{Credential, NetActor, decode, items_now, names, network};
use crate::{
    approver::domain_matches,
    broker::internal,
    builtin::Cx,
    capability::{
        self, NetSendArgs, NetSendReply, SEND_HEADERS, SendMethod, SendResult, parse, to_value,
    },
    limits::{self, Sent},
    manifest::{ItemNow, Manifest, Scope},
    net_error,
    secrets::{SendAs, fixed_in, same_address, site, site_in, site_shown},
    send_items::{self, SendItems},
    sends::{Before, Claim, Outcome, again, outcome_of},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 用户要能看全，所以不大。
const MAX_BODY: usize = 100_000;
const MAX_URL: usize = 4000;
const MAX_HEADER: usize = 200;
const CONTENT_TYPE: &str = "Content-Type";
const ONCE: &str = "Idempotency-Key";

fn bad(m: impl Into<String>) -> RequestError {
    RequestError::new(ErrorCode::InvalidArgs, m)
}

/// 正文，由参数决定。
struct BodyOf {
    kind: Option<&'static str>,
    body: Option<String>,
    shown: String,
}

fn body_of(a: &NetSendArgs) -> RequestResult<BodyOf> {
    let (kind, body, shown) = match (&a.json, &a.form, &a.text) {
        (None, None, None) => (None, None, String::new()),
        (Some(v), None, None) => {
            let shown = serde_json::to_string_pretty(v).map_err(RequestError::failed)?;
            (Some("application/json"), Some(v.to_string()), shown)
        }
        (None, Some(f), None) => {
            let mut s = url::form_urlencoded::Serializer::new(String::new());
            s.extend_pairs(f);
            // 带引号，换行写成 \n：一项占一行，不会冒充另一项
            let lines: Vec<_> = (f.iter())
                .map(|(k, v)| format!("{} = {}", json!(k), json!(v)))
                .collect();
            let kind = "application/x-www-form-urlencoded";
            (Some(kind), Some(s.finish()), lines.join("\n"))
        }
        (None, None, Some(t)) => (
            Some("text/plain; charset=utf-8"),
            Some(t.clone()),
            t.clone(),
        ),
        _ => return Err(bad("json、form、text 只能写一个")),
    };
    Ok(BodyOf { kind, body, shown })
}

/// 把真正要发的正文逐项列出来，给用户批准时看。没有正文、只是文字的没有。
pub(crate) fn items_of(a: &NetSendArgs) -> Option<SendItems> {
    let b = body_of(a).ok()?;
    send_items::list(b.kind?, &b.body?)
}

/// 例子里写的提交，不合清单里写的限定的地方。`tapped`：是在界面上操作的那一步。
pub(crate) fn beyond_limits(
    m: &Manifest,
    settings: &BTreeMap<String, String>,
    a: &NetSendArgs,
    tapped: bool,
) -> Option<String> {
    let items = m.items(settings);
    let url = a.url.as_deref().and_then(|u| Url::parse(u).ok());
    let here = |d: &String| match (&url, d.split_once('@')) {
        (Some(u), None) => u.host_str().is_some_and(|h| domain_matches(d, h)),
        (None, Some((id, _))) => a.secret.as_deref() == Some(id),
        _ => false,
    };
    let touched: Vec<_> = (items.iter())
        .filter(|i| i.of.permission == capability::SEND)
        .filter(|i| matches!(&i.scope, Some(Scope::Domains(d)) if d.iter().any(here)))
        .collect();
    seen(a, tapped, |s| limits::fitting(&touched, s).err())
}

/// 要发出去的里面，哪些是清单没有写死的：那几处这一次写的是什么。没写限定的、说不清的没有。
pub(crate) fn words_of(a: &NetSendArgs, tapped: bool, items: &[&ItemNow]) -> Option<Vec<String>> {
    seen(a, tapped, |s| limits::varying(items, s))
}

/// 照参数看要发的那一份。
fn seen<T>(a: &NetSendArgs, tapped: bool, f: impl FnOnce(&Sent) -> Option<T>) -> Option<T> {
    let url = a.url.as_deref().and_then(|u| Url::parse(u).ok());
    let b = body_of(a).ok()?;
    let headers: Vec<_> = (a.headers.iter().flatten())
        .map(|(k, v)| {
            let known = SEND_HEADERS.iter().find(|h| h.eq_ignore_ascii_case(k));
            (known.map_or(&**k, |h| *h), &**v)
        })
        .collect();
    f(&Sent {
        tapped,
        method: a.method,
        url: url.as_ref(),
        headers,
        kind: b.kind,
        body: b.body.as_deref(),
    })
}

/// 发到哪里。
enum To {
    Url(Url),
    /// 网址本身是密钥：清单里固定的参数，和 `secrets::address_mark` 的写法
    Address {
        fixed: BTreeMap<String, String>,
        mark: String,
    },
}

/// 要发出去的全部内容，不含密钥。
struct Outgoing {
    method: SendMethod,
    to: To,
    host: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    /// 给用户看的正文：JSON 排好了版，表单一项一行，文字就是原文
    shown: String,
}

impl To {
    fn of(net: &NetActor, cx: &Cx, a: &NetSendArgs) -> RequestResult<(Self, String)> {
        let mark = match cx.app {
            Some(app) => (cx.core.address_of(app, a.secret.as_deref())).map_err(internal)?,
            None => None,
        };
        match (&a.url, mark) {
            (Some(url), None) => {
                let (url, host) = net.check_url(url)?;
                if url.as_str().len() > MAX_URL {
                    return Err(bad(format!("网址超过 {MAX_URL} 字节")));
                }
                Ok((Self::Url(url), host))
            }
            (None, Some(mark)) => {
                let host = site_in(&mark).to_string();
                let fixed = fixed_in(&mark);
                Ok((Self::Address { fixed, mark }, host))
            }
            (Some(_), Some(_)) => Err(bad(
                "这个密钥本身就是完整的网址，不要另外写 url，也不能加路径或参数",
            )),
            (None, None) => Err(bad("没有写 url；网址是密钥的，secret 写那项设置的值")),
        }
    }
}

impl Outgoing {
    /// 给人看的网址，密钥那种只有网站。
    fn shown_to(&self) -> String {
        match &self.to {
            To::Url(u) => u.to_string(),
            To::Address { mark, .. } => site_shown(mark, None),
        }
    }

    fn resource(&self) -> Resource {
        match &self.to {
            To::Url(_) => Resource::Domain(self.host.clone()),
            To::Address { mark, .. } => Resource::Address(mark.clone()),
        }
    }

    /// 要带上的密钥。
    fn key(&self, cx: &Cx, a: &NetSendArgs) -> RequestResult<Option<Credential>> {
        let Some(id) = a.secret.as_deref() else {
            return Ok(None);
        };
        let To::Address { fixed, mark } = &self.to else {
            return Credential::find(cx, id, &self.host).map(Some);
        };
        Ok(Some(Credential {
            value: cx.core.address(id, &self.host, mark)?,
            send_as: SendAs::Address { url: fixed.clone() },
            host: self.host.clone(),
        }))
    }

    fn new(net: &NetActor, cx: &Cx, a: &NetSendArgs) -> RequestResult<Self> {
        let (to, host) = To::of(net, cx, a)?;
        let BodyOf { kind, body, shown } = body_of(a)?;
        if body.as_ref().is_some_and(|b| b.len() > MAX_BODY) || shown.len() > 4 * MAX_BODY {
            let m = format!("要提交的内容超过 {} KB，分成几次", MAX_BODY / 1000);
            return Err(RequestError::new(ErrorCode::LimitExceeded, m));
        }
        if a.method == SendMethod::Delete && body.is_some() {
            return Err(bad("DELETE 不能带正文"));
        }
        let mut headers = BTreeMap::new();
        for (name, value) in a.headers.iter().flatten() {
            let known = SEND_HEADERS.iter().find(|h| h.eq_ignore_ascii_case(name));
            let Some(known) = known else {
                return Err(bad(format!(
                    "请求头 {name:?} 不能写，只能写 {}；密钥用 secret",
                    SEND_HEADERS.join("、")
                )));
            };
            let plain = |b: u8| b == b' ' || b.is_ascii_graphic();
            if value.is_empty() || value.len() > MAX_HEADER || !value.bytes().all(plain) {
                return Err(bad(format!("请求头 {known} 的值不合格")));
            }
            if headers.insert(*known, value.clone()).is_some() {
                return Err(bad(format!("请求头 {known} 写了两次")));
            }
        }
        let mut headers: Vec<_> = (headers.into_iter())
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        headers.extend(kind.map(|k| (CONTENT_TYPE.into(), k.into())));
        Ok(Self {
            method: a.method,
            to,
            host,
            headers,
            body,
            shown,
        })
    }

    /// 清单的哪几条“往网站提交”管得到它，合不合那几条的限定。
    fn fitting<'a>(&self, cx: &Cx, items: &'a [ItemNow]) -> RequestResult<Vec<&'a ItemNow>> {
        let here = |d: &String| match &self.to {
            To::Url(_) => domain_matches(d, &self.host),
            To::Address { mark, .. } => same_address(d, mark),
        };
        let touched: Vec<_> = (items.iter())
            .filter(|i| i.of.permission == capability::SEND)
            .filter(|i| matches!(&i.scope, Some(Scope::Domains(d)) if d.iter().any(here)))
            .collect();
        let kind = self.headers.iter().find(|(k, _)| k == CONTENT_TYPE);
        let headers = self.headers.iter().filter(|(k, _)| k != CONTENT_TYPE);
        let sent = Sent {
            tapped: cx.tapped,
            method: self.method,
            url: match &self.to {
                To::Url(u) => Some(u),
                To::Address { .. } => None,
            },
            headers: headers.map(|(k, v)| (&**k, &**v)).collect(),
            kind: kind.map(|(_, v)| &**v),
            body: self.body.as_deref(),
        };
        limits::fitting(&touched, &sent).map_err(bad)
    }

    /// 密钥放得进去，而且不和别的混在一起。
    fn check(&self, net: &NetActor, c: &Credential) -> RequestResult<()> {
        if let SendAs::Header { header, .. } = &c.send_as {
            let taken = self.headers.iter().map(|(k, _)| k.as_str());
            if (taken.chain([ONCE, CONTENT_TYPE])).any(|k| k.eq_ignore_ascii_case(header)) {
                return Err(bad(format!("请求头 {header} 要放密钥，不能另外写")));
            }
        }
        self.url(net, Some(c)).map(|_| ())
    }

    /// 实际发出的网址。
    fn url(&self, net: &NetActor, key: Option<&Credential>) -> RequestResult<Url> {
        match (&self.to, key) {
            (To::Url(u), Some(c)) => c.url(u),
            (To::Url(u), None) => Ok(u.clone()),
            (To::Address { fixed, .. }, Some(c)) => net.address_url(&c.value, &self.host, fixed),
            (To::Address { .. }, None) => Err(bad("没有写 secret")),
        }
    }

    /// 给用户逐字核对的全文。
    fn text(&self, a: &NetSendArgs, key: Option<&Credential>) -> String {
        let mut out = format!("{} {}\n", self.method.name(), self.shown_to());
        for (k, v) in &self.headers {
            out += &format!("{k}: {v}\n");
        }
        if let (Some(id), Some(c)) = (&a.secret, key) {
            out += &match &c.send_as {
                SendAs::Header { header, prefix } => format!("{header}: {prefix}（密钥 {id}）\n"),
                SendAs::Query { query } => format!("网址里另加 {query}=（密钥 {id}）\n"),
                // 上面写过了
                SendAs::Address { .. } => String::new(),
            };
        }
        if a.once.is_some() {
            out += &format!("{ONCE}: （防止重复的编号，发出时生成）\n");
        }
        match &self.body {
            Some(_) if self.shown.is_empty() => out += "\n（正文是空的）\n",
            Some(_) => out += &format!("\n{}\n", self.shown),
            None => out += "\n（没有正文）\n",
        }
        out
    }
}

/// 服务回了 2xx，正文里却说没有收下。没有写那一项的、看不懂的都当作收下了：宁可少发，不发两次。
fn refused(accepted_if: Option<&BTreeMap<String, Value>>, body: &str) -> bool {
    let alike = |a: &Value, b: &Value| match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    };
    let Some(want) = accepted_if else {
        return false;
    };
    let Ok(Value::Object(got)) = serde_json::from_str(body) else {
        return false;
    };
    (want.iter()).any(|(k, v)| got.get(k).is_some_and(|x| !alike(v, x)))
}

/// 记下有没有开始写请求。TLS 握手在里面一层，不算。
#[derive(Debug)]
struct Watch(Arc<AtomicBool>);

#[derive(Debug)]
struct Watched<T> {
    inner: T,
    began: Arc<AtomicBool>,
}

impl<In: Transport> Connector<In> for Watch {
    type Out = Watched<In>;
    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|inner| Watched {
            inner,
            began: self.0.clone(),
        }))
    }
}

impl<T: Transport> Transport for Watched<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, n: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.began.store(true, Ordering::SeqCst);
        self.inner.transmit_output(n, timeout)
    }
    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.inner.await_input(timeout)
    }
    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

const UNSURE: &str = "不知道有没有成功：先到那边看看有没有，不要直接再提交";

impl NetActor {
    pub(super) fn preview_send(&self, cx: &Cx, args: &Value) -> Preview {
        let a = match parse::<NetSendArgs>(args) {
            Ok(a) => a,
            Err(e) => return Preview::failed("往网站提交内容", e),
        };
        let out = match Outgoing::new(self, cx, &a) {
            Ok(o) => o,
            Err(e) => {
                let url = a.url.clone().unwrap_or_default();
                let summary = format!("{} {url}", a.method.name());
                // 不清楚发给哪里的，不在任何范围里
                let to = match To::of(self, cx, &a) {
                    Ok((To::Address { mark, .. }, _)) => Resource::Address(mark),
                    Ok((To::Url(_), host)) => Resource::Domain(host),
                    Err(_) => Resource::Domain(url),
                };
                return Preview::failed(summary, e).resources(vec![to]);
            }
        };
        let mut resources = vec![out.resource()];
        resources.extend(a.secret.clone().map(Resource::Secret));
        let mut summary = format!(
            "向 {} 提交内容：{} {}",
            out.host,
            out.method.name(),
            out.shown_to()
        );
        summary += &match &a.secret {
            Some(_) if matches!(out.to, To::Address { .. }) => String::new(),
            Some(id) => format!("，带上密钥 {id}"),
            None => "，不带密钥".into(),
        };
        let items = items_now(cx);
        let fitting = match (items.as_ref().map_err(Clone::clone)).and_then(|i| out.fitting(cx, i))
        {
            Ok(f) => f,
            Err(e) => return Preview::failed(summary, e).resources(resources),
        };
        let key = (out.key(cx, &a)).and_then(|c| match c {
            Some(c) => out.check(self, &c).map(|_| Some(c)),
            None => Ok(None),
        });
        let key = match key {
            Ok(k) => k,
            Err(e) => return Preview::failed(summary, e).resources(resources),
        };
        let Some(s) = cx.sending.filter(|s| !s.key.is_empty()) else {
            let e = RequestError::failed("不清楚以前提交过没有");
            return Preview::failed(summary, e).resources(resources);
        };
        if !matches!(s.before, Before::Done(_)) {
            match cx.core.run_full(cx.app_id, s, &fitting, cx.in_run) {
                Ok(None) => {}
                Ok(Some(why)) => {
                    let e = RequestError::new(ErrorCode::LimitExceeded, why);
                    return Preview::failed(summary, e).resources(resources);
                }
                Err(e) => return Preview::failed(summary, internal(e)).resources(resources),
            }
        }
        let mut reply = NetSendReply {
            status: 200,
            result: SendResult::Preview,
            location: None,
            content_type: None,
            body: String::new(),
            incomplete: false,
        };
        let mut data = json!({});
        match s.before {
            Before::No => {}
            Before::Done(request) => {
                summary += "（以前提交过一样的，不再提交）";
                data = json!({"already_sent": true});
                reply = match cx.core.sent_reply(cx.app_id, request) {
                    Ok(r) => r,
                    Err(e) => return Preview::failed(summary, internal(e)).resources(resources),
                };
            }
            Before::Unknown(request) => {
                summary += "（以前提交过一次，不知道有没有成功；再提交可能会重复）";
                data = json!({"again": request});
            }
        }
        let behavior = format!("net.send {} {}", out.method.name(), out.host);
        let mut check = json!({"key": s.key, "again": again(&data), "origin": s.origin,
            "within": names(&fitting)});
        // 网址是密钥的，编号也在里面：换了网址，以前批准的、计划好的都不算
        if let To::Address { mark, .. } = &out.to {
            check["address"] = json!(mark);
        }
        Preview {
            check,
            data,
            detail: out.text(&a, key.as_ref()),
            ..Preview::ok(summary, behavior, to_value(&reply)).resources(resources)
        }
    }

    pub(super) fn execute_send(&self, cx: &Cx, args: &Value, approved: &Preview) -> RequestResult {
        let a: NetSendArgs = parse(args)?;
        let mut out = Outgoing::new(self, cx, &a)?;
        if let To::Address { mark, .. } = &mut out.to {
            // 按批准时的来取，换过就取不到
            *mark = (approved.check["address"].as_str().unwrap_or_default()).into();
        }
        // 再核对一遍真正要发的
        let items = items_now(cx)?;
        let fitting = out.fitting(cx, &items)?;
        if json!(names(&fitting)) != approved.check["within"] {
            return Err(RequestError::new(
                ErrorCode::Changed,
                "和批准时不一样了，没有提交",
            ));
        }
        let key = out.key(cx, &a)?;
        let secret_to = matches!(out.to, To::Address { .. });
        let s = cx
            .sending
            .ok_or(RequestError::failed("不清楚以前提交过没有"))?;
        if let Some(why) = (cx.cancelled)() {
            return Err(RequestError::new(ErrorCode::Denied, why));
        }
        let (core, app, id) = (cx.core, cx.app_id, cx.request_id);
        let claim = core.claim_send(app, s, id, again(&approved.data), &fitting);
        let service_key = match claim.map_err(internal)? {
            Claim::Go(k) => a.once.is_some().then_some(k),
            Claim::Done(request) => {
                return core
                    .sent_reply(app, request)
                    .map(|r| to_value(&r))
                    .map_err(internal);
            }
            Claim::Full(why) => return Err(RequestError::new(ErrorCode::LimitExceeded, why)),
            Claim::Unknown => {
                let m = format!("刚刚有一次一样的正在提交，或{UNSURE}");
                return Err(RequestError::new(ErrorCode::Uncertain, m));
            }
        };
        let began = Arc::new(AtomicBool::new(false));
        let hide = |s: &str| {
            key.as_ref()
                .map_or_else(|| s.to_string(), |c| c.value.hide(s))
        };
        let sent = self.send(&out, key.as_ref(), service_key.as_deref(), &began);
        let mut res = match sent {
            Ok(r) => r,
            Err(e) => {
                let timed_out = matches!(e, ureq::Error::Timeout(_));
                let why = match timed_out {
                    true => "超时".to_string(),
                    // 只分类：细节里可能有网址
                    false if secret_to => "连接出错".into(),
                    false => hide(&net_error::explain(&e)),
                };
                if began.load(Ordering::SeqCst) {
                    let m = format!("往 {} 提交时没有等到回复（{why}），{UNSURE}", out.host);
                    return Err(RequestError::new(ErrorCode::Uncertain, m));
                }
                core.sent(app, &s.key, id, Outcome::No).map_err(internal)?;
                let m = format!("连不上 {}，没有提交：{why}", out.host);
                return Err(match timed_out {
                    true => RequestError::new(ErrorCode::Timeout, m),
                    false => network(m),
                });
            }
        };
        let status = res.status().as_u16();
        // 先记下结局再收正文：收正文可能很慢，也可能断
        if let Some(o) = outcome_of(status) {
            core.sent(app, &s.key, id, o).map_err(internal)?;
        }
        let header = |name: &str| res.headers().get(name).and_then(|v| v.to_str().ok());
        let content_type = header("content-type").map(hide);
        let location = header("location").filter(|_| (300..400).contains(&status) || status == 201);
        let location = location.map(|l| match secret_to {
            // 转到哪里也可能带着密钥，只说是哪个网站
            true => {
                let to = site(l).filter(|_| l.contains("://"));
                hide(&format!("https://{}/", to.unwrap_or(out.host.clone())))
            }
            false => hide(l),
        });
        let mut body = vec![];
        let max = self.policy.max_body;
        let read = (res.body_mut().as_reader())
            .take(max as u64 + 1)
            .read_to_end(&mut body);
        let incomplete = read.is_err() || body.len() > max;
        body.truncate(max);
        let body = decode(&body, content_type.as_deref());
        if (200..300).contains(&status) && refused(a.accepted_if.as_ref(), &body) {
            core.sent(app, &s.key, id, Outcome::No).map_err(internal)?;
        }
        Ok(to_value(&NetSendReply {
            status,
            result: SendResult::Sent,
            location,
            body: hide(&body),
            content_type,
            incomplete,
        }))
    }

    fn send(
        &self,
        out: &Outgoing,
        key: Option<&Credential>,
        service_key: Option<&str>,
        began: &Arc<AtomicBool>,
    ) -> Result<Response<Body>, ureq::Error> {
        // 每次新建：没有留着的连接，也就不会在旧连接上失败后自动重发
        let agent = Agent::with_parts(
            self.config(self.policy.timeout),
            DefaultConnector::default().chain(Watch(began.clone())),
            self.resolver(),
        );
        let url = (out.url(self, key)).map_err(|e| ureq::Error::Other(e.message.into()))?;
        let mut headers = out.headers.clone();
        headers.extend(service_key.map(|k| (ONCE.into(), k.into())));
        if let Some(Credential {
            send_as: SendAs::Header { header, prefix },
            value,
            ..
        }) = key
        {
            headers.push((header.clone(), format!("{prefix}{}", value.0)));
        }
        if out.method == SendMethod::Delete {
            let r = agent.delete(url.as_str());
            return headers.iter().fold(r, |r, (k, v)| r.header(k, v)).call();
        }
        let r = match out.method {
            SendMethod::Put => agent.put(url.as_str()),
            SendMethod::Patch => agent.patch(url.as_str()),
            _ => agent.post(url.as_str()),
        };
        let r = headers.iter().fold(r, |r, (k, v)| r.header(k, v));
        match &out.body {
            Some(b) => r.send(b.as_bytes()),
            None => r.send_empty(),
        }
    }
}
