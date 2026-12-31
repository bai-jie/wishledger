//! `port/main`：连到别的设备给这台的端口。真正做事的是 ports/open.rs，那边给不给由那边说。

use std::time::Duration;

use serde_json::{Value, json};

use super::{BuiltinActor, Cx, Reconciled};
use crate::{
    capability::{
        PORT, PORT_LIST, PortCloseArgs, PortDevice, PortItem, PortListReply, PortOpenArgs,
        PortOpenReply, PortOpened, parse, to_value,
    },
    linking::LinkState,
    manifest::Scope,
    ports::{self, DevicePorts, OpenPort},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 列出来时最多等各台设备多久：画界面时也要用，等不到的先给上次问到的。
const WAIT: Duration = Duration::from_secs(1);

pub struct PortActor;

/// 应用能用哪些，按清单和设置。
fn granted<'a>(cx: &'a Cx) -> &'a [String] {
    match cx.app.and_then(|a| a.permissions.get(PORT)) {
        Some(Scope::Ports(p)) => p,
        _ => &[],
    }
}

fn opened(o: &OpenPort) -> PortOpened {
    PortOpened {
        address: o.address.clone(),
        connections: o.connections as u32,
        sent: o.sent,
        received: o.received,
        trouble: o.trouble.clone(),
    }
}

/// 应用看到的一台设备，只有它能用的端口。
fn seen(d: DevicePorts, may: &[String]) -> PortDevice {
    let (relayed, down) = match d.state {
        Some(LinkState::Up { relayed, .. }) => (relayed, None),
        Some(LinkState::Connecting) => (None, Some("正在连接".into())),
        Some(LinkState::Down { why } | LinkState::Refused { why }) => (None, Some(why)),
        None => (None, Some("现在没有和别的设备连着".into())),
    };
    let ports = (d.ports.into_iter()).map(|p| PortItem {
        port: ports::refer(&d.device, &p.id, &d.name, &p.name),
        name: p.name,
        number: p.port,
        here: p.here,
        opened: p.open.as_ref().map(opened),
    });
    PortDevice {
        ports: (ports.filter(|p| may.iter().any(|m| ports::covers(m, &p.port)))).collect(),
        connected: down.is_none(),
        relayed,
        trouble: down.or(d.trouble),
        name: d.name,
    }
}

impl PortActor {
    fn list(&self, cx: &Cx) -> RequestResult {
        let may = granted(cx);
        let info = cx.core.ports_there(WAIT).map_err(RequestError::failed)?;
        // 只许连一处的，不用知道还有哪些设备
        let all = info.into_iter().map(|d| seen(d, may));
        let any = may.iter().any(|m| m == ports::ANY);
        let reply = PortListReply {
            devices: all.filter(|d| any || !d.ports.is_empty()).collect(),
            shared: !ports::CHECKS_USER,
        };
        Ok(to_value(&reply))
    }
}

impl BuiltinActor for PortActor {
    fn id(&self) -> &'static str {
        "port/main"
    }

    fn preview(&self, cx: &Cx, capability: &str, args: &Value) -> Preview {
        if capability == PORT_LIST {
            let all = granted(cx).iter().cloned().map(Resource::Port).collect();
            return Preview::ok("看别的设备给这台用的端口", capability, Value::Null).resources(all);
        }
        let open = capability == "port.open";
        let what = if open { "打开端口" } else { "关掉端口" };
        let port = match args["port"].as_str() {
            Some(p) if ports::read(p).is_some() => p,
            _ => {
                let m = "port 要是 port.list 里的，或设置里选的";
                return Preview::failed(what, RequestError::new(ErrorCode::InvalidArgs, m));
            }
        };
        // 名字不用应用写的：那是给用户看的
        let bare = |p: &str| p.split('#').next().unwrap_or_default().to_string();
        let named = cx.core.named_port(port);
        let to = vec![Resource::Port(named.clone().unwrap_or_else(|_| bare(port)))];
        match named {
            Ok(n) if open => {
                let name = ports::shown(&n);
                let summary = format!("在这台设备上打开一个端口，连到“{name}”");
                let reply = PortOpenReply {
                    address: "127.0.0.1:10000".into(),
                };
                Preview::ok(summary, capability, to_value(&reply)).resources(to)
            }
            Err(why) if open => {
                let e = RequestError::new(ErrorCode::NotFound, why);
                Preview::failed(what, e).resources(to)
            }
            // 那边收回了的也关得掉
            n => {
                let name = n.map(|n| format!("：{}", ports::shown(&n)));
                let summary = format!("{what}{}", name.unwrap_or_default());
                Preview::ok(summary, capability, json!({})).resources(to)
            }
        }
    }

    fn execute(&self, cx: &Cx, capability: &str, args: &Value, _: &Preview) -> RequestResult {
        let find = |port: &str| {
            let bad = || RequestError::new(ErrorCode::InvalidArgs, "port 写得不对");
            ports::read(port)
                .map(|(d, id)| (d, id.to_string()))
                .ok_or_else(bad)
        };
        match capability {
            PORT_LIST => self.list(cx),
            "port.open" => {
                let (device, id) = find(&parse::<PortOpenArgs>(args)?.port)?;
                let o = cx.core.open_port(&device, &id, Some(cx.app_id));
                let address = o.map_err(|e| RequestError::failed(e.message))?.address;
                Ok(to_value(&PortOpenReply { address }))
            }
            _ => {
                let (device, id) = find(&parse::<PortCloseArgs>(args)?.port)?;
                cx.core.close_port(&device, &id);
                Ok(json!({}))
            }
        }
    }

    /// 重新启动以后都是关着的。
    fn reconcile(&self, _cx: &Cx, capability: &str, _data: &Value) -> Reconciled {
        match capability {
            "port.close" => Reconciled::Succeeded(json!({})),
            _ => Reconciled::NotExecuted,
        }
    }
}
