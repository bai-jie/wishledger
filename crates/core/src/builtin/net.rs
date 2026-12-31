//! `net/main`：网络。`net.get` 读取（只有 GET），`net.send` 提交（在 `send.rs`）。
//!
//! 读取时，重定向自己逐跳处理：每一跳都先照清单写的限定核对（limits/get.rs），域名再重新送审；
//! 域名解析后先检查 IP，连接用的就是检查过的那个 IP。
//!
//! 带密钥时：`url` 里始终没有密钥，只在发出前放进去，而且只发给它登记的网站；
//! 回复和错误信息在返回前抹掉密钥。

pub(crate) mod send;

use std::{
    collections::BTreeMap,
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use ureq::{
    Agent,
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};
use url::Url;

use super::{BuiltinActor, Cx};
use crate::{
    broker::internal,
    capability::{NetGetArgs, NetGetReply, SEND, parse, to_value},
    limits,
    manifest::{ItemNow, SettingKind},
    net_error,
    secrets::{SecretValue, SendAs},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone)]
pub struct NetPolicy {
    pub max_body: usize,
    pub timeout: Duration,
    /// 只在测试和调试版里有：允许 http 和本机地址，并把所有域名指到这里。发布的程序里没有。
    #[cfg(any(test, debug_assertions))]
    pub test_server: Option<std::net::SocketAddr>,
}

impl Default for NetPolicy {
    fn default() -> Self {
        Self {
            max_body: 2 << 20,
            timeout: Duration::from_secs(20),
            #[cfg(any(test, debug_assertions))]
            test_server: test_server(),
        }
    }
}

/// 界面的端到端测试（tests/ui）用它把应用要去的网站换成本机的假网站。只认本机的地址。
#[cfg(any(test, debug_assertions))]
fn test_server() -> Option<std::net::SocketAddr> {
    let set = std::env::var("WISHLEDGER_TEST_SITE").ok()?;
    let addr: std::net::SocketAddr = set.parse().ok()?;
    addr.ip().is_loopback().then_some(addr)
}

pub struct NetActor {
    policy: NetPolicy,
}

/// 这次请求要带上的密钥。
struct Credential {
    value: SecretValue,
    send_as: SendAs,
    /// 只能发给它
    host: String,
}

impl Credential {
    fn find(cx: &Cx, id: &str, host: &str) -> RequestResult<Self> {
        let app = cx.app.ok_or(RequestError::failed("不知道是哪个应用"))?;
        let send_as = (app.manifest.settings.iter())
            .find(|(k, s)| {
                s.kind == SettingKind::Secret
                    && !s.send_as.as_ref().is_some_and(SendAs::is_address)
                    && app.config.settings.get(*k).is_some_and(|v| v == id)
            })
            .and_then(|(_, s)| s.send_as.clone())
            .ok_or_else(|| {
                if matches!(cx.core.address_of(app, Some(id)), Ok(Some(_))) {
                    let m = "这个密钥本身就是完整的网址，只能用在 net.send 里，而且不要另外写 url";
                    return RequestError::new(ErrorCode::InvalidArgs, m);
                }
                let m = "secret 要写“密钥”类型设置的值，如 context.settings.api_key";
                RequestError::new(ErrorCode::InvalidArgs, m)
            })?;
        Ok(Self {
            value: cx.core.credential(id, host)?,
            send_as,
            host: host.into(),
        })
    }

    /// 实际发出的网址。应用自己写了同名参数时不发，免得不清楚用的是哪个。
    fn url(&self, url: &Url) -> RequestResult<Url> {
        let mut url = url.clone();
        if let SendAs::Query { query } = &self.send_as {
            if url.query_pairs().any(|(k, _)| k == query.as_str()) {
                return Err(RequestError::new(
                    ErrorCode::InvalidArgs,
                    format!("网址里不要写参数 {query}，系统会把密钥放进去"),
                ));
            }
            url.query_pairs_mut().append_pair(query, &self.value.0);
        }
        Ok(url)
    }
}

fn network(m: impl Into<String>) -> RequestError {
    RequestError::new(ErrorCode::Network, m)
}

/// 只允许公网地址。
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b)) // 运营商内网
        || (a == 198 && (18..20).contains(&b)) // 测试用；一些代理软件的 fake-ip
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let embedded = |hi: u16, lo: u16| {
        let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
        is_public_v4(Ipv4Addr::new(a, b, c, d))
    };
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return embedded(s[6], s[7]); // NAT64
    }
    if s[0] == 0x2002 {
        return embedded(s[1], s[2]); // 6to4
    }
    // 全球单播里再去掉 Teredo 等特殊用途和文档用地址
    (s[0] & 0xe000) == 0x2000
        && !(s[0] == 0x2001 && s[1] < 0x200)
        && !(s[0] == 0x2001 && s[1] == 0xdb8)
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

#[derive(Debug)]
struct CheckedResolver {
    inner: DefaultResolver,
    #[cfg(any(test, debug_assertions))]
    test_server: Option<std::net::SocketAddr>,
}

impl Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        #[cfg(any(test, debug_assertions))]
        if let Some(addr) = self.test_server {
            let mut out = self.empty();
            out.push(addr);
            return Ok(out);
        }
        let addrs = self.inner.resolve(uri, config, timeout)?;
        // ureq 只会连接这里返回的地址，不会再解析一次
        match addrs.iter().find(|a| !is_public(a.ip())) {
            Some(bad) => Err(ureq::Error::Other(
                format!(
                    "{} 解析到非公网地址 {}，拒绝连接（如果开了代理软件的 fake-ip 模式，请关掉或排除这个域名）",
                    uri.host().unwrap_or(""),
                    bad.ip()
                )
                .into(),
            )),
            None => Ok(addrs),
        }
    }
}

/// 查一个域名的地址，有一个不是公网的就不行。不是网页的连接（邮箱）用。
pub(crate) fn public_addrs(
    host: &str,
    port: u16,
    time: Duration,
) -> Result<Vec<std::net::SocketAddr>, String> {
    let uri: Uri =
        (format!("https://{host}:{port}").parse()).map_err(|_| "服务器地址写得不对".to_string())?;
    let resolver = CheckedResolver {
        inner: DefaultResolver::default(),
        #[cfg(any(test, debug_assertions))]
        test_server: None,
    };
    let timeout = NextTimeout {
        after: time.into(),
        reason: ureq::Timeout::Resolve,
        ..NextTimeout::default()
    };
    let found = resolver.resolve(&uri, &Config::default(), timeout);
    found
        .map(|a| a.to_vec())
        .map_err(|e| net_error::explain(&e))
}

impl NetActor {
    pub fn new(options: &crate::core::SystemOptions) -> Self {
        Self {
            policy: options.net.clone(),
        }
    }

    #[cfg(any(test, debug_assertions))]
    fn testing(&self) -> bool {
        self.policy.test_server.is_some()
    }
    #[cfg(not(any(test, debug_assertions)))]
    fn testing(&self) -> bool {
        false
    }

    /// 不用代理、不自动跟随重定向。
    fn config(&self, time: Duration) -> Config {
        Config::builder()
            .proxy(None)
            .https_only(!self.testing())
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(time))
            .user_agent("wishledger")
            .build()
    }

    fn resolver(&self) -> CheckedResolver {
        CheckedResolver {
            inner: DefaultResolver::default(),
            #[cfg(any(test, debug_assertions))]
            test_server: self.policy.test_server,
        }
    }

    /// 从密钥库取出来的网址，加上清单里固定的参数。出错时只说不行，不说是哪里：里面就是密钥。
    fn address_url(
        &self,
        value: &SecretValue,
        site: &str,
        fixed: &BTreeMap<String, String>,
    ) -> RequestResult<Url> {
        let bad = || {
            RequestError::new(
                ErrorCode::Denied,
                format!("存着的 {site} 的网址用不了，请重新填"),
            )
        };
        let mut u = Url::parse(&value.0).map_err(|_| bad())?;
        if self.testing() {
            u.set_scheme("http").map_err(|_| bad())?;
        }
        let (mut u, host) = self.check_url(u.as_str()).map_err(|_| bad())?;
        if host != site {
            return Err(bad());
        }
        // 用户的网址里已经有同名的，换成清单写的：给他看过的是这一个
        if u.query_pairs().any(|(k, _)| fixed.contains_key(&*k)) {
            let left: Vec<(String, String)> = (u.query_pairs())
                .filter(|(k, _)| !fixed.contains_key(&**k))
                .map(|(k, v)| (k.into(), v.into()))
                .collect();
            u.set_query(None);
            if !left.is_empty() {
                u.query_pairs_mut().extend_pairs(left);
            }
        }
        if !fixed.is_empty() {
            u.query_pairs_mut().extend_pairs(fixed);
        }
        Ok(u)
    }

    fn check_url(&self, url: &str) -> RequestResult<(Url, String)> {
        let bad = |m: &str| RequestError::new(ErrorCode::InvalidArgs, format!("{m}：{url}"));
        let mut u = Url::parse(url).map_err(|_| bad("不是有效的网址"))?;
        let host = match u.host() {
            Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_string(),
            _ => return Err(bad("网址里要写域名，不能直接写 IP")),
        };
        if !self.testing() && (u.scheme() != "https" || u.port_or_known_default() != Some(443)) {
            return Err(bad("只支持 https:// 和默认端口"));
        }
        if !u.username().is_empty() || u.password().is_some() {
            return Err(bad("网址里不能带用户名和密码"));
        }
        u.set_fragment(None);
        Ok((u, host))
    }

    fn get(&self, cx: &Cx, a: &NetGetArgs) -> RequestResult<NetGetReply> {
        let (url, host) = self.check_url(&a.url)?;
        let Some(id) = &a.secret else {
            return self.fetch(cx, url, None);
        };
        let c = Credential::find(cx, id, &host)?;
        match self.fetch(cx, url, Some(&c)) {
            Ok(r) => Ok(NetGetReply {
                status: r.status,
                url: c.value.hide(&r.url),
                content_type: r.content_type.map(|t| c.value.hide(&t)),
                body: c.value.hide(&r.body),
            }),
            Err(e) => Err(RequestError::new(e.code, c.value.hide(&e.message))),
        }
    }

    fn fetch(&self, cx: &Cx, mut url: Url, key: Option<&Credential>) -> RequestResult<NetGetReply> {
        let deadline = Instant::now() + self.policy.timeout;
        for hop in 0.. {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RequestError::new(ErrorCode::Timeout, "读取超时"));
            }
            let agent = Agent::with_parts(
                self.config(left),
                DefaultConnector::default(),
                self.resolver(),
            );
            let c =
                key.filter(|c| url.host_str().map(|h| h.trim_end_matches('.')) == Some(&*c.host));
            let request = match c {
                None => agent.get(url.as_str()),
                Some(c) => {
                    let r = agent.get(c.url(&url)?.as_str());
                    match &c.send_as {
                        SendAs::Header { header, prefix } => {
                            r.header(header, format!("{prefix}{}", c.value.0))
                        }
                        SendAs::Query { .. } | SendAs::Address { .. } => r,
                    }
                }
            };
            let mut res = request.call().map_err(|e| match e {
                ureq::Error::Timeout(_) => RequestError::new(ErrorCode::Timeout, "读取超时"),
                e => network(format!("读取 {url} 失败：{}", net_error::explain(&e))),
            })?;
            let status = res.status().as_u16();
            let header = |name: &str| {
                res.headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            };
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = header("location")
            {
                if hop >= MAX_REDIRECTS {
                    return Err(network(format!("重定向超过 {MAX_REDIRECTS} 次")));
                }
                let next = url
                    .join(&location)
                    .map_err(|_| network(format!("重定向到无效的网址 {location:?}")))?;
                let (next, host) = self.check_url(next.as_str())?;
                // 经过几次重定向也一样：前一个网站可能把密钥告诉了后一个
                if key.is_some_and(|c| c.value.is_in(next.as_str())) {
                    let from = url.host_str().unwrap_or_default();
                    return Err(network(format!("{from} 想在重定向里带上密钥，没有跟随")));
                }
                let hide = |s: String| key.map_or(s.clone(), |c| c.value.hide(&s));
                let within = within_limits(cx, &next).map_err(|e| {
                    let to: String = format!("{host}{}", next.path()).chars().take(200).collect();
                    RequestError::new(e.code, hide(format!("重定向到 {to}，{}", e.message)))
                })?;
                let step = Preview {
                    check: within,
                    resources: vec![Resource::Domain(host.clone())],
                    ..Preview::ok(hide(format!("从 {url} 重定向到 {next}")), "", Value::Null)
                };
                (cx.approve)(step).map_err(|e| {
                    RequestError::new(e.code, format!("重定向到 {host}，没有得到允许"))
                })?;
                url = next;
                continue;
            }
            let content_type = header("content-type");
            let mut body = vec![];
            res.body_mut()
                .as_reader()
                .take(self.policy.max_body as u64 + 1)
                .read_to_end(&mut body)
                .map_err(|e| match net_error::timed_out(&e) {
                    true => RequestError::new(ErrorCode::Timeout, "读取超时"),
                    false => network(format!("读取正文失败：{e}")),
                })?;
            if body.len() > self.policy.max_body {
                return Err(RequestError::new(
                    ErrorCode::LimitExceeded,
                    format!("正文超过 {} KB", self.policy.max_body / 1024),
                ));
            }
            return Ok(NetGetReply {
                status,
                url: url.to_string(),
                body: decode(&body, content_type.as_deref()),
                content_type,
            });
        }
        unreachable!()
    }
}

/// 清单的各条权限；agent 没有。
fn items_now(cx: &Cx) -> RequestResult<Vec<ItemNow>> {
    let items = cx.app.map(|a| cx.core.items_of(a)).transpose();
    Ok(items.map_err(internal)?.unwrap_or_default())
}

fn names(items: &[&ItemNow]) -> Vec<String> {
    items.iter().map(|i| i.of.to_string()).collect()
}

/// 要读的网址合得上清单的哪几条，放进 `Preview::check`，查权限时只算这几条；超出限定的返回为什么。
fn within_limits(cx: &Cx, url: &Url) -> RequestResult<Value> {
    let items = items_now(cx)?;
    let all = limits::reading(&items, url);
    let all = all.map_err(|e| RequestError::new(ErrorCode::InvalidArgs, e))?;
    Ok(json!({"within": names(&all)}))
}

/// 按 HTTP 头或开头的 `<meta charset>` 解码，默认 UTF-8。
fn decode(body: &[u8], content_type: Option<&str>) -> String {
    let head = String::from_utf8_lossy(&body[..body.len().min(1024)]).to_ascii_lowercase();
    let label = [content_type.map(str::to_ascii_lowercase), Some(head)]
        .into_iter()
        .flatten()
        .find_map(|s| {
            let rest = &s[s.find("charset=")? + 8..];
            let rest = rest.trim_start_matches(['"', '\'', ' ']);
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "-_".contains(c)));
            Some(rest[..end.unwrap_or(rest.len())].to_string())
        });
    let encoding = label
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

impl BuiltinActor for NetActor {
    fn id(&self) -> &'static str {
        "net/main"
    }
    fn preview(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        if capability == SEND {
            return self.preview_send(cx, args);
        }
        let a = match parse::<NetGetArgs>(args) {
            Ok(a) => a,
            Err(e) => return Preview::failed("读取网页", e),
        };
        let mut summary = format!("读取 {}", a.url);
        if let Some(id) = &a.secret {
            summary += &format!("，带上密钥 {id}");
        }
        match self.check_url(&a.url) {
            Ok((url, host)) => {
                let mut resources = vec![Resource::Domain(host.clone())];
                resources.extend(a.secret.clone().map(Resource::Secret));
                let ready = (a.secret.as_deref()).map_or(Ok(()), |id| {
                    Credential::find(cx, id, &host)?.url(&url).map(|_| ())
                });
                match ready.and_then(|_| within_limits(cx, &url)) {
                    Ok(check) => Preview {
                        check,
                        ..Preview::ok(summary, format!("net.get {host}"), Value::Null)
                    },
                    Err(e) => Preview::failed(summary, e),
                }
                .resources(resources)
            }
            Err(e) => Preview::failed(summary, e).resources(vec![Resource::Domain(a.url)]),
        }
    }
    fn execute(
        &self,
        cx: &Cx,
        capability: &str,
        args: &Value,
        approved: &Preview,
    ) -> RequestResult {
        if capability == SEND {
            return self.execute_send(cx, args, approved);
        }
        let a: NetGetArgs = parse(args)?;
        self.get(cx, &a).map(|r| to_value(&r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "198.18.0.5",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:0:1::",
            "2001:db8::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "93.184.216.34",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn rejects_unusual_urls() {
        let a = NetActor {
            policy: NetPolicy::default(),
        };
        for u in [
            "http://example.com/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://2130706433/",
            "https://example.com:8443/",
            "https://u:p@example.com/",
            "file:///etc/passwd",
        ] {
            assert!(a.check_url(u).is_err(), "{u}");
        }
        assert_eq!(
            a.check_url("https://EXAMPLE.com./x#y").unwrap().1,
            "example.com"
        );
    }

    #[test]
    fn resolver_refuses_loopback() {
        // 真的走一遍连接路径：localhost 解析到回环地址
        let agent = Agent::with_parts(
            Config::builder().proxy(None).build(),
            DefaultConnector::default(),
            CheckedResolver {
                inner: DefaultResolver::default(),
                test_server: None,
            },
        );
        let e = agent.get("http://localhost:1/").call().unwrap_err();
        assert!(e.to_string().contains("非公网地址"), "{e}");
    }

    #[test]
    fn decodes_charsets() {
        let (gbk, _, _) = encoding_rs::GBK.encode("中文");
        assert_eq!(decode(&gbk, Some("text/html; charset=GBK")), "中文");
        let mut page = b"<meta charset=\"gb2312\">".to_vec();
        page.extend_from_slice(&gbk);
        assert!(decode(&page, Some("text/html")).ends_with("中文"));
    }
}
