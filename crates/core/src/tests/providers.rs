//! 选用：几个应用都能做同一件事时，由哪个来做。

use super::contracts::{UPPER, catalog, maker, upper, user};
use super::*;
use crate::{
    contract_file::ContractFile,
    providers::{Need, NeedState, ProviderCheck, Selection},
    secrets::SecretValue,
};

const LOWER: &str = "if (message.kind !== 'request') return; const { text } = message.args as any; return { text: text === 'ab' ? 'AB' : '第二个' };";

fn all(e: &Env) -> Vec<Selection> {
    match e.run(Command::Providers {}) {
        Response::Providers(all) => all,
        r => panic!("{r:?}"),
    }
}

fn check(e: &Env, c: &ContractFile, app: &str) -> ProviderCheck {
    let c = Command::CheckProvider {
        sha256: c.sha256(),
        app: app.into(),
    };
    match e.run(c) {
        Response::ProviderCheck(p) => *p,
        r => panic!("{r:?}"),
    }
}

fn choose(p: &ProviderCheck) -> Command {
    Command::ChooseProvider {
        sha256: p.sha256.clone(),
        app: p.to.app.clone(),
        seen: p.seen.clone(),
    }
}

/// 看过再选用。
pub(super) fn select(e: &Env, c: &ContractFile, app: &str) {
    e.run(choose(&check(e, c, app)));
}

/// 能联网的实现者。
fn online(id: &str, c: &ContractFile, body: &str) -> Package {
    let mut p = maker(id, 1, c, body);
    p.manifest.permissions.insert(
        "net.get".into(),
        serde_json::from_value(json!(["a.example.com"])).unwrap(),
    );
    p
}

#[test]
fn the_only_harmless_one_is_chosen_with_the_permissions() {
    let e = Env::new();
    let c = upper(json!({}));
    let r = e.install(user("a", 1, &c)).review;
    assert_eq!(r.needs[0].state, NeedState::Missing);
    assert_eq!(e.app("a").next_step, Some(NextStep::ChooseProvider));
    let confirm = Command::ConfirmPermissions {
        app: "a".into(),
        digest: r.digest.clone(),
    };
    assert_eq!(e.fail(confirm).code, CommandErrorCode::NotReady);
    // 装着但没有启用
    e.install(maker("maker", 1, &c, UPPER));
    let n = e.permissions("a").needs.remove(0);
    assert_eq!(n.state, NeedState::Enable);
    assert!(n.problem.unwrap().contains("“maker”还没有启用"));
    e.finish_pending("maker");
    let r = e.permissions("a");
    let n = &r.needs[0];
    assert!(n.state == NeedState::Ready && n.will_choose && n.problem.is_none());
    assert_eq!(n.by.as_ref().unwrap().app, "maker");
    assert_eq!(all(&e)[0].chosen, None, "还没有同意");
    e.confirm_permissions("a");
    assert_eq!(all(&e)[0].chosen.as_deref(), Some("maker"));
    // 选用以后标识不变，不用再看一遍
    assert!(!e.permissions("a").needs_confirmation);
    e.finish_pending("a");
    assert_eq!(says(&e.trigger("a")), "HI");
}

#[test]
fn changing_who_does_it_is_confirmed_once_for_everyone() {
    let e = Env::new();
    let c = upper(json!({}));
    e.enable(maker("one", 1, &c, UPPER));
    e.enable(user("a", 1, &c));
    e.enable(maker("two", 1, &c, LOWER));
    // 装了第二个，不自动换
    assert_eq!(says(&e.trigger("a")), "HI");
    // 正等着启用的：换了就要重新看
    e.install(user("b", 1, &c));
    e.confirm_permissions("b");
    let p = check(&e, &c, "two");
    assert_eq!(
        (p.from.as_deref(), &p.affected[..]),
        (Some("one"), &["a".to_string()][..])
    );
    e.run(choose(&p));
    assert_eq!(says(&e.trigger("a")), "第二个");
    assert!(!e.permissions("a").needs_confirmation, "换的时候同意过了");
    assert!(e.permissions("b").needs_confirmation);
    // 期间又变了
    let p = check(&e, &c, "one");
    e.enable(user("c", 1, &c));
    assert_eq!(e.fail(choose(&p)).code, CommandErrorCode::Stale);
    // 不实现它的不能选
    let c = Command::CheckProvider {
        sha256: c.sha256(),
        app: "a".into(),
    };
    assert_eq!(e.fail(c).code, CommandErrorCode::NotFound);
}

#[test]
fn nothing_is_swapped_in_when_the_chosen_one_is_gone() {
    let e = Env::new();
    let c = upper(json!({}));
    e.enable(maker("one", 1, &c, UPPER));
    e.enable(user("a", 1, &c));
    e.enable(maker("two", 1, &c, LOWER));
    assert_eq!(e.app("one").relied_on_by, ["a（text.upper@1）"]);
    e.run(Command::Disable { app: "one".into() });
    let d = e.trigger("a");
    assert!(says(&d).starts_with("unavailable：") && says(&d).contains("“one”已停用"));
    let Response::Problems(p) = e.run(Command::Problems {}) else {
        panic!()
    };
    assert!(
        p.iter()
            .any(|p| p.app.as_deref() == Some("a") && p.text.contains("已停用"))
    );
    // 停用以后就启用不了要用它的；启用回来就好了
    e.run(Command::Disable { app: "a".into() });
    let enable = |app: &str| Command::Enable { app: app.into() };
    assert_eq!(e.fail(enable("a")).code, CommandErrorCode::NotReady);
    e.run(enable("one"));
    e.run(enable("a"));
    assert_eq!(says(&e.trigger("a")), "HI");

    // 新版本不再实现：先说，启用后就没有选用的
    let other = upper(json!({"notes": ["换了"]}));
    let r = e.install(maker("one", 2, &other, UPPER)).review;
    assert!(
        r.risks
            .iter()
            .any(|r| r.contains("不再实现") && r.contains("a（text.upper@1）")),
        "{:?}",
        r.risks
    );
    e.finish_pending("one");
    assert!(says(&e.trigger("a")).contains("还没有选用"));
    // 正在用的不会自动选另一个
    let n = e.permissions("a").needs.remove(0);
    assert_eq!((n.state, n.will_choose), (NeedState::Choose, false));
    e.run(choose(&check(&e, &c, "two")));
    assert_eq!(says(&e.trigger("a")), "第二个");

    // 卸载
    let Response::UninstallCheck(u) = e.run(Command::CheckUninstall { app: "two".into() }) else {
        panic!()
    };
    assert_eq!(u.needed_by[0].app, "a");
    e.run(Command::Uninstall {
        app: "two".into(),
        digest: u.digest,
        contents: false,
    });
    assert!(all(&e).iter().all(|s| s.chosen.is_none()));
    assert!(says(&e.trigger("a")).contains("没有装能做它的应用"));
}

/// 选用对所有应用生效：确认 b 时，不能顺便替正在用的 a 选。
#[test]
fn confirming_one_app_does_not_choose_for_the_others() {
    let e = Env::new();
    let c = upper(json!({}));
    e.enable(maker("one", 1, &c, UPPER));
    e.enable(user("a", 1, &c));
    e.enable(online("web", &c, LOWER));
    let Response::UninstallCheck(u) = e.run(Command::CheckUninstall { app: "one".into() }) else {
        panic!()
    };
    e.run(Command::Uninstall {
        app: "one".into(),
        digest: u.digest,
        contents: false,
    });
    let r = e.install(user("b", 1, &c)).review;
    let n = &r.needs[0];
    assert_eq!((n.state, n.will_choose), (NeedState::Choose, false));
    let confirm = Command::ConfirmPermissions {
        app: "b".into(),
        digest: r.digest.clone(),
    };
    assert_eq!(e.fail(confirm).code, CommandErrorCode::NotReady);
    assert!(all(&e).iter().all(|s| s.chosen.is_none()));
    assert!(says(&e.trigger("a")).contains("还没有选用"));
    // 另外去选，会看到 a 也交给它
    let p = check(&e, &c, "web");
    assert_eq!(p.affected, ["a"]);
    e.run(choose(&p));
    e.finish_pending("b");
    assert_eq!(says(&e.trigger("a")), "第二个");
}

/// wishledger 定的，做它的应用有权限：不默认选用，选的时候写明多出来的“注意”。
#[test]
fn one_with_permissions_is_never_the_default() {
    let c = upper(json!({}));
    let ours = catalog(std::slice::from_ref(&c));
    let e = Env::with(move |o| o.contracts = ours);
    e.enable(online("web", &c, UPPER));
    let r = e.install(user("a", 1, &c)).review;
    assert_eq!(r.needs[0].state, NeedState::Choose);
    let p = check(&e, &c, "web");
    assert!(!p.to.harmless && p.to.powers.contains("读取网页"));
    // 新的路要说；不请求它的不算受影响
    assert!(p.affected.is_empty());
    e.run(choose(&p));
    e.finish_pending("a");
    e.enable(maker("local", 1, &c, UPPER));
    assert!(check(&e, &c, "local").risks.is_empty());
    e.run(choose(&check(&e, &c, "local")));
    let risks = check(&e, &c, "web").risks.join("\n");
    assert!(
        risks.contains("“a”：") && risks.contains("发到网上"),
        "{risks}"
    );
}

/// 附带的里有能做的，但它有权限、要填设置：说出是哪几个，不替用户装，也不一起启用。
#[test]
fn bundled_ones_with_permissions_are_named() {
    const SEND: &str = "message.send@1";
    let e = Env::new();
    let body = format!("return (await request('{SEND}', {{ text: '你好' }})).result;");
    let mut p = package("a", 1, json!({"permissions": {SEND: true}}), &actor(&body));
    p.contracts.clear();
    p.fill(crate::contract_file::Catalog::bundled());
    let r = e.install(p).review;
    let n = &r.needs[0];
    let names = |n: &Need| -> Vec<String> { n.makers.iter().map(|m| m.app.clone()).collect() };
    assert_eq!((n.state, &n.offer), (NeedState::Missing, &None));
    assert_eq!(names(n), ["to-discord", "to-feishu"]);
    let problem = n.problem.as_ref().unwrap();
    assert!(
        problem.contains("附带的“发到 Discord”、“发到飞书”能做，先装好一个并启用"),
        "{problem}"
    );
    assert_eq!(r.together, None);
    assert_eq!(e.app("a").next_step, Some(NextStep::ChooseProvider));

    // 装了一个：接着是启用它、选用它，不再说别的
    e.install(sample("to-discord"));
    let n = e.permissions("a").needs.remove(0);
    assert_eq!((n.state, names(&n).len()), (NeedState::Enable, 0));
    let secret = Command::SetSecret {
        id: None,
        title: "频道".into(),
        send_to: "discord.com".into(),
        value: Some(SecretValue(
            "https://discord.com/api/webhooks/1/abc".to_string(),
        )),
        address: true,
    };
    let Response::Secret(k) = e.run(secret) else {
        panic!()
    };
    e.run(Command::SetSettings {
        app: "to-discord".into(),
        values: [("webhook".to_string(), k.id)].into(),
    });
    e.finish_pending("to-discord");
    let n = e.permissions("a").needs.remove(0);
    assert_eq!((n.state, names(&n).len()), (NeedState::Choose, 0));
    super::select(&e, SEND, "to-discord");
    let n = e.permissions("a").needs.remove(0);
    assert_eq!((n.state, n.problem), (NeedState::Ready, None));

    // 别人写的、别的一份同名约定：附带的做不了，不提它们
    let mut other = upper(json!({}));
    other.id = SEND.into();
    let r = e.install(user("b", 1, &other)).review;
    assert_eq!(names(&r.needs[0]), [""; 0]);
}

/// 只算数据的应用不算中转；会存数据的照旧算。
#[test]
fn pure_apps_do_not_connect_others() {
    let e = Env::new();
    let c = upper(json!({}));
    let r = e.install(maker("pure", 1, &c, UPPER)).review;
    assert!(r.pure);
    e.finish_pending("pure");
    let asks = |id: &str, permission: &str, scope: Value| {
        let mut p = user(id, 1, &c);
        let scope = serde_json::from_value(scope).unwrap();
        p.manifest.permissions.insert(permission.into(), scope);
        p
    };
    e.enable(asks("web", "net.get", json!(["a.example.com"])));
    let r = e
        .install(asks("files", "fs.list", json!(["~/Downloads"])))
        .review;
    assert!(r.risks.is_empty(), "{:?}", r.risks);
    e.finish_pending("files");

    let mut keeps = maker("keeps", 1, &c, UPPER);
    let on = serde_json::from_value(json!(true)).unwrap();
    keeps.manifest.permissions.insert("state".into(), on);
    let r = e.install(keeps).review;
    assert!(!r.pure);
    e.finish_pending("keeps");
    assert!(e.permissions("files").risks.is_empty(), "没有选用它");
    let p = check(&e, &c, "keeps");
    assert!(
        p.risks.iter().any(|r| r.contains("发到网上")),
        "{:?}",
        p.risks
    );
    e.run(choose(&p));
    assert!(!e.permissions("files").risks.is_empty());
}

/// 不允许它请求的，缺实现也能启用。
#[test]
fn a_denied_permission_needs_nobody() {
    let e = Env::new();
    e.install(user("a", 1, &upper(json!({}))));
    e.run(Command::SetPermission {
        app: "a".into(),
        of: crate::manifest::PermissionItem::from("text.upper@1"),
        choice: crate::approver::Choice::Deny,
        seen: None,
        per_day: None,
        lasts: None,
        only_action: None,
        active: false,
    });
    assert!(e.permissions("a").needs[0].denied);
    e.finish_pending("a");
    assert!(says(&e.trigger("a")).starts_with("denied"));
}
