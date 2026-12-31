//! 应用经能力 `port.*` 打开端口：要有权限，只碰得到同意过的那一条，不许了就关掉。

use std::net::TcpStream;

use serde_json::{Value, json};

use super::tests::{One, Two, add, dial, echo, ended, info, says, spec, two};
use crate::{Command, Response, linking::tests::until, ports::refer};

fn run(one: &One, c: Value) -> Result<Response, String> {
    let c: Command = serde_json::from_value(c).unwrap();
    one.sys().execute(c).map_err(|e| e.message)
}

const SOURCE: &str = r#"
export async function view(c: Context): Promise<View> {
  const { devices } = await port.list({});
  return { type: "text", text: JSON.stringify(devices) };
}
export async function act(a: UiAction, c: Context): Promise<string> {
  const which = a.data ?? c.settings.pc!;
  if (a.name === "close") { await port.close({ port: which }); return "关了"; }
  return (await port.open({ port: which })).address;
}
"#;

/// 装一个应用，`scope` 是 `port` 权限的范围，填好设置，启用。
fn install(one: &One, id: &str, scope: Value, pc: Option<&str>) {
    let settings = match pc {
        Some(_) => json!({"pc": {"title": "连哪一个", "type": "port", "required": true}}),
        None => json!({}),
    };
    let package = json!({
        "manifest": {"id": id, "version": 1, "name": id, "ui": {"actor": "main"},
            "settings": settings, "permissions": {"port": scope}},
        "sources": {"main": SOURCE}, "examples": [],
    });
    run(one, json!({"command": "install", "package": package})).unwrap();
    if let Some(pc) = pc {
        let values = json!({"pc": pc});
        run(
            one,
            json!({"command": "set_settings", "app": id, "values": values}),
        )
        .unwrap();
    }
    agree(one, id);
}

fn agree(one: &One, id: &str) {
    let r = run(
        one,
        json!({"command": "permissions", "app": id, "active": false}),
    );
    let Ok(Response::Permissions(r)) = r else {
        panic!("{r:?}")
    };
    let seen = r.one_step.unwrap();
    run(
        one,
        json!({"command": "agree_and_enable", "app": id, "seen": seen}),
    )
    .unwrap();
}

/// 界面上点一下：返回它说的，或为什么没有做成。
fn act(one: &One, app: &str, action: &str, data: Option<&str>) -> Result<String, String> {
    let c = json!({"command": "app_act", "app": app, "version": 1, "action": action, "data": data, "label": "点", "tap": "t"});
    let v = match run(one, c)? {
        Response::Triggered(r) => crate::capability::to_value(&*r),
        r => panic!("{r:?}"),
    };
    match &v["entry"]["error"] {
        Value::Null => Ok(v["entry"]["app_says"].as_str().unwrap_or_default().into()),
        e => Err(e.to_string()),
    }
}

/// 它的界面上看到的。
fn seen(one: &One, app: &str) -> String {
    match run(one, json!({"command": "app_view", "app": app})).unwrap() {
        Response::AppView(v) => crate::capability::to_value(&v.view)["text"]
            .as_str()
            .unwrap()
            .into(),
        r => panic!("{r:?}"),
    }
}

/// 两条给了手机的，和它们在权限里的写法。
fn given(t: &Two) -> [String; 2] {
    ["一", "二"].map(|name| {
        let id = add(&t.desk, spec(name, echo(), &[t.p]));
        refer(&t.d, &id, "", "")
    })
}

#[test]
fn an_app_reaches_only_the_port_the_user_chose() {
    let t = two();
    let [one, two] = given(&t);
    install(&t.phone, "one-tap", json!([{"setting": "pc"}]), Some(&one));
    // 名字由系统写上，不照应用或别处写的
    let r = run(
        &t.phone,
        json!({"command": "permissions", "app": "one-tap", "active": true}),
    );
    let Ok(Response::Permissions(r)) = r else {
        panic!("{r:?}")
    };
    let said = r.permissions.join("\n");
    assert!(said.contains("书房：一") && !said.contains("二"), "{said}");

    let at = act(&t.phone, "one-tap", "open", None).unwrap();
    let mut s = dial(&at);
    assert!(says(&mut s, b"hello"));
    let shown = seen(&t.phone, "one-tap");
    assert!(
        shown.contains(&at) && shown.contains("一") && !shown.contains("二"),
        "{shown}"
    );
    // 不管名字写成什么，没有选的那一条打不开、关不掉
    for no in [two.clone(), format!("{two}#书房：一")] {
        for a in ["open", "close"] {
            let e = act(&t.phone, "one-tap", a, Some(&no)).unwrap_err();
            assert!(e.contains("没有得到允许") || e.contains("超出"), "{e}");
        }
    }
    let e = act(&t.phone, "one-tap", "open", Some("*")).unwrap_err();
    assert!(e.contains("没有得到允许"), "{e}");

    act(&t.phone, "one-tap", "close", None).unwrap();
    ended(&mut s);
    assert!(TcpStream::connect(&at).is_err());
}

#[test]
fn what_an_app_opened_closes_when_it_may_not_any_more() {
    let t = two();
    let [one, _] = given(&t);
    install(&t.phone, "all", json!(["*"]), None);
    let of = json!({"permission": "port", "item": "*"});
    let stops = [
        json!({"command": "disable", "app": "all"}),
        json!({"command": "set_permission", "app": "all", "of": of, "choice": "deny"}),
    ];
    for stop in stops {
        let at = act(&t.phone, "all", "open", Some(&one)).unwrap();
        let mut s = dial(&at);
        assert!(says(&mut s, b"hello"));
        t.phone.core().tick_ports();
        assert!(says(&mut s, b"hello"));
        run(&t.phone, stop.clone()).unwrap();
        t.phone.core().tick_ports();
        ended(&mut s);
        assert!(TcpStream::connect(&at).is_err(), "{stop}");
        if stop["command"] == "disable" {
            run(&t.phone, json!({"command": "enable", "app": "all"})).unwrap();
        }
    }
    // 收紧以后，界面里也看不到有哪些设备
    let v = run(&t.phone, json!({"command": "app_view", "app": "all"}));
    assert!(v.is_err(), "{v:?}");

    // 用户自己打开的不受影响
    let id = one.split('/').nth(1).unwrap().to_string();
    let c = Command::OpenPort { device: t.d, id };
    info(&t.phone, c);
    t.phone.core().tick_ports();
    let open = |i: super::PortsInfo| {
        i.devices
            .iter()
            .any(|d| d.ports.iter().any(|p| p.open.is_some()))
    };
    assert!(open(info(&t.phone, Command::Ports {})));
}

/// 还没有同意权限的，看它的界面时不告诉它有哪些设备。
#[test]
fn an_app_not_yet_enabled_learns_nothing() {
    let t = two();
    given(&t);
    let package = json!({
        "manifest": {"id": "new", "version": 1, "name": "new", "ui": {"actor": "main"}, "permissions": {"port": ["*"]}},
        "sources": {"main": SOURCE}, "examples": [],
    });
    run(&t.phone, json!({"command": "install", "package": package})).unwrap();
    let v = run(
        &t.phone,
        json!({"command": "app_view", "app": "new", "preview": true}),
    )
    .unwrap();
    let Response::AppView(v) = v else { panic!() };
    assert_eq!(crate::capability::to_value(&v.view)["text"], "[]");
}

#[test]
fn a_manifest_cannot_name_a_port_itself() {
    let t = two();
    let [one, _] = given(&t);
    let bad = |permissions: Value, settings: Value| {
        let package = json!({
            "manifest": {"id": "bad", "version": 1, "name": "bad", "ui": {"actor": "main"},
                "permissions": permissions, "settings": settings},
            "sources": {"main": SOURCE}, "examples": [],
        });
        let r = run(&t.phone, json!({"command": "install", "package": package}));
        assert!(r.is_err(), "{r:?}");
    };
    let set = json!({"pc": {"title": "a", "type": "port"}, "t": {"title": "a", "type": "text"}});
    bad(json!({"port": [one]}), json!({}));
    bad(json!({"port": [{"setting": "t"}]}), set.clone());
    bad(json!({"event.emit": [{"setting": "pc"}]}), set);
    let preset = json!({"pc": {"title": "a", "type": "port", "default": one}});
    bad(json!({"port": [{"setting": "pc"}]}), preset);
    // 设置里也只能选真的有的
    install(&t.phone, "ok", json!([{"setting": "pc"}]), Some(&one));
    for v in [
        "随便",
        "*",
        &refer(&t.d, "0123456789abcdef", "书房", "一"),
        &refer(&t.p, "1", "", ""),
    ] {
        let c = json!({"command": "set_settings", "app": "ok", "values": {"pc": v}});
        assert!(run(&t.phone, c).is_err(), "{v}");
    }
}

/// “自动同意”那一页列得出每台设备能连到哪里，在那里收回马上断。
#[test]
fn it_is_listed_with_what_happens_without_asking() {
    let t = two();
    let id = add(&t.desk, spec("回声", echo(), &[t.p]));
    let auto = || match t.desk.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => a.ports,
        r => panic!("{r:?}"),
    };
    let all = auto();
    assert_eq!(all.len(), 1);
    assert!(all[0].since.is_some() && all[0].used.last.is_none());
    let v = crate::capability::to_value(&all[0].what);
    assert_eq!(
        (&v["kind"], &v["id"], &v["device"]["name"]),
        (&json!("port"), &json!(id), &json!("手机"))
    );
    let mut s = dial(&super::tests::open(&t.phone, t.d, &id));
    assert!(says(&mut s, b"x"));
    let now = until("记下用过", || {
        auto().pop().filter(|i| i.used.last.is_some())
    });
    assert_eq!(crate::capability::to_value(&now.what)["connections"], 1);
    t.desk.run(Command::RevokePort { id, device: t.p });
    ended(&mut s);
    assert!(auto().is_empty());
}
