//! 自己的几台一起知道有什么等着批准。

use serde_json::{Value, json};

use super::*;
use crate::{asking::PendingApproval, capability::permission_title, news::Waiting};

const APP: &str = "bell";
const SOURCE: &str = r#"
export async function view(): Promise<View> { return { type: "text", text: "铃" }; }
export async function act(): Promise<string> { await notify({ title: "机密的标题", body: "机密的正文" }); return "好了"; }
export default async function main(m: Message) {
  if ((m as any).source === "manual/main") await notify({ title: "机密的标题", body: "机密的正文" });
}
"#;

fn run(one: &One, c: Value) -> Response {
    one.run(serde_json::from_value(c).unwrap())
}

/// 装着一个每次都要问的应用的一台。
fn asking(net: &Net, name: &str) -> One {
    let one = net.with(name, name, |o| o.can_answer = true);
    let package = json!({
        "manifest": {"id": APP, "version": 1, "name": "摇铃", "ui": {"actor": "main"},
            "triggers": [{"event": "manual", "actor": "main"}], "permissions": {"notify": true}},
        "sources": {"main": SOURCE}, "examples": [],
    });
    run(&one, json!({"command": "install", "package": package}));
    let Response::Permissions(r) = run(
        &one,
        json!({"command": "permissions", "app": APP, "active": false}),
    ) else {
        panic!()
    };
    let digest = r.digest;
    run(
        &one,
        json!({"command": "confirm_permissions", "app": APP, "digest": digest}),
    );
    let Response::Plan(plan) = run(&one, json!({"command": "preview", "app": APP})) else {
        panic!()
    };
    run(&one, json!({"command": "confirm_plan", "plan": plan.id}));
    run(
        &one,
        json!({"command": "add_rule", "rule": {
        "outcome": {"ask": {"capability": "approval.ask_user"}}, "capability": "notify"}}),
    );
    one
}

fn ring(one: &One) {
    let s = one.sys().clone();
    let c = Command::Trigger { app: APP.into() };
    std::thread::spawn(move || s.execute(c));
}

/// 等到它有一个比 `after` 新的在等。同一个应用一次只做一件，前一个答复了才轮到下一个。
fn pending(one: &One, after: i64) -> PendingApproval {
    until("等着批准的", || {
        let all = one.core().pending_approvals();
        all.into_iter().find(|p| p.id > after)
    })
}

fn answer(one: &One, p: &PendingApproval) {
    let (id, digest) = (p.id, &p.digest);
    run(
        one,
        json!({"command": "answer", "id": id, "digest": digest, "allow": false}),
    );
}

/// 每台都过了一秒，再看 `it` 听到了什么。
fn seen(all: &[&One], it: &One) -> Vec<Elsewhere> {
    for one in all {
        one.sys().tick().unwrap();
    }
    it.core().waiting_elsewhere().unwrap()
}

fn ids(all: &[Elsewhere]) -> Vec<i64> {
    all.iter()
        .flat_map(|e| e.waiting.iter().map(|w| w.id))
        .collect()
}

fn heard(all: &[&One], it: &One, want: &[i64]) {
    until("听到现在的名单", || is(ids(&seen(all, it)) == want));
}

fn allow(one: &One, device: DeviceKey, rights: DeviceRights) {
    one.run(Command::SetDeviceRights { device, rights });
}

#[test]
fn every_own_device_that_may_approve_knows_and_forgets_together() {
    let net = Net::new();
    let (desk, phone, laptop) = (asking(&net, "书房"), net.one("手机"), net.one("笔记本"));
    let [d, p] = pair_up(&desk, &phone, DeviceRights::Approve);
    let [_, l] = pair_up(&desk, &laptop, DeviceRights::Approve);
    let all = [&desk, &phone, &laptop];
    phone.run(Command::RenameDevice {
        device: d,
        name: "我的电脑".into(),
    });
    ring(&desk);
    let one = pending(&desk, 0);
    heard(&all, &phone, &[one.id]);
    heard(&all, &laptop, &[one.id]);
    // 写的是这一台上给它起的名字，没有请求的内容
    let it = seen(&all, &phone).remove(0);
    assert_eq!((it.key, &*it.name), (d, "我的电脑"));
    assert_eq!(it.waiting[0].from, "应用“摇铃”（bell）");
    assert_eq!(
        it.waiting[0].does.as_deref(),
        Some(permission_title("notify"))
    );
    assert!(!it.waiting[0].yours);
    let news = phone.core().waiting();
    let text = serde_json::to_string(&(&it, &news)).unwrap();
    assert!(!text.contains("机密"), "{text}");
    assert!(matches!(&news[..], [Waiting { there: Some(t), .. }] if t.device == d.to_string()));
    // 自己的那一份照旧
    assert_eq!(desk.core().waiting()[0].there, None);
    // 听到的不往下传
    assert!(phone.core().pending_approvals().is_empty());

    // 答复了，又来一个
    ring(&desk);
    answer(&desk, &one);
    let two = pending(&desk, one.id);
    heard(&all, &phone, &[two.id]);
    heard(&all, &laptop, &[two.id]);

    // 收回了权限的马上收起来，别的照旧
    allow(&desk, p, DeviceRights::Operate);
    heard(&all, &phone, &[]);
    heard(&all, &laptop, &[two.id]);
    allow(&desk, p, DeviceRights::Approve);
    heard(&all, &phone, &[two.id]);
    // 从另一台上答复了，都收起来
    let c = json!({"command": "answer", "id": two.id, "digest": two.digest, "allow": true});
    let c = serde_json::from_value(c).unwrap();
    desk.sys().execute_from(&l, c).unwrap();
    heard(&all, &phone, &[]);
    heard(&all, &laptop, &[]);
}

/// 断开了就当没有，不留着旧的；连上以后重新说一遍。
#[test]
fn nothing_is_kept_while_apart() {
    let net = Net::new();
    let (desk, phone) = (asking(&net, "书房"), net.one("手机"));
    let [d, _] = pair_up(&desk, &phone, DeviceRights::Approve);
    let all = [&desk, &phone];
    ring(&desk);
    let one = pending(&desk, 0);
    heard(&all, &phone, &[one.id]);
    // 一直没有再听到
    phone.core().age_waiting();
    assert_eq!(phone.core().waiting_elsewhere().unwrap(), []);
    // 手机上切到后台，再回来
    phone.sys().links_asleep(true);
    until("关了", || is(!phone.open()));
    assert_eq!(phone.core().waiting_elsewhere().unwrap(), []);
    answer(&desk, &one);
    ring(&desk);
    let two = pending(&desk, one.id);
    phone.sys().links_asleep(false);
    until("开了", || is(phone.open()));
    heard(&all, &phone, &[two.id]);
    // 移除了它，马上就没有了
    phone.run(Command::RemoveDevice { device: d });
    assert_eq!(phone.core().waiting_elsewhere().unwrap(), []);
}

/// 在手机上点出来的，手机自己知道，不用再弹一次通知。
#[test]
fn what_was_tapped_there_is_marked() {
    let net = Net::new();
    let (desk, phone, laptop) = (asking(&net, "书房"), net.one("手机"), net.one("笔记本"));
    let [_, p] = pair_up(&desk, &phone, DeviceRights::Approve);
    pair_up(&desk, &laptop, DeviceRights::Approve);
    let all = [&desk, &phone, &laptop];
    let tap =
        json!({"command": "app_act", "app": APP, "version": 1, "action": "ring", "tap": "t1"});
    let (s, c) = (desk.sys().clone(), serde_json::from_value(tap).unwrap());
    std::thread::spawn(move || s.execute_from(&p, c));
    let one = pending(&desk, 0);
    heard(&all, &phone, &[one.id]);
    heard(&all, &laptop, &[one.id]);
    assert!(seen(&all, &phone)[0].waiting[0].yours);
    assert!(!seen(&all, &laptop)[0].waiting[0].yours);
}

/// 只能操作的、别人的，两边都不参与。
#[test]
fn others_and_those_who_may_not_approve_hear_nothing() {
    let net = Net::new();
    let (desk, phone) = (asking(&net, "书房"), net.one("手机"));
    let [d, p] = pair_up(&desk, &phone, DeviceRights::Operate);
    ring(&desk);
    let one = pending(&desk, 0);
    let not_told = || {
        for _ in 0..20 {
            assert_eq!(seen(&[&desk, &phone], &phone), []);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    not_told();
    let theirs = |one: &One, device: DeviceKey, mine: bool| {
        let sql = "UPDATE devices SET mine = ?2 WHERE key = ?1";
        let of = (device.to_string(), mine);
        one.core().store.tx(|tx| tx.execute(sql, of)).unwrap();
    };
    allow(&desk, p, DeviceRights::Approve);
    // 我把它当别人的：不告诉
    theirs(&desk, p, false);
    not_told();
    // 它把我当别人的：告诉了也不听
    theirs(&desk, p, true);
    theirs(&phone, d, false);
    not_told();
    let told = json!({"start": 1, "number": 1, "waiting": []}).to_string();
    let said = |who| phone.core().hear_waiting(&who, told.as_bytes()).status;
    assert_eq!(said(d), 403);
    assert_eq!(said(DeviceKey([7; 32])), 403);
    theirs(&phone, d, true);
    phone.core().linking.everywhere.clear();
    desk.core().linking.everywhere.clear();
    heard(&[&desk, &phone], &phone, &[one.id]);
}

/// 对方说的不可信：太多、太长、骗人的字、重复的、看不懂的。旧的不盖掉新的。
#[test]
fn what_another_device_says_is_not_trusted() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    let [d, _] = pair_up(&desk, &phone, DeviceRights::Approve);
    let says = |number: u64, waiting: Value| {
        let told = json!({"start": 9, "number": number, "waiting": waiting});
        let a = phone.core().hear_waiting(&d, told.to_string().as_bytes());
        assert_eq!(a.status, 200);
        phone.core().waiting_elsewhere().unwrap()
    };
    let one = |id: i64| json!({"id": id, "app": {"id": "a", "name": "甲"}, "does": "移动文件"});
    let many: Vec<_> = (1..500).map(one).collect();
    assert_eq!(ids(&says(5, json!(many))), (1..=20).collect::<Vec<_>>());
    // 晚到的旧名单
    assert_eq!(ids(&says(4, json!([one(77)]))).len(), 20);
    assert_eq!(says(6, json!([])), []);
    assert_eq!(says(5, json!([one(1)])), []);

    let odd = json!([one(0), one(-3), one(i64::MAX), one(8), one(8), {
        "id": 9, "yours": true, "later": "以后才有的",
        "app": {"id": "x\u{202e}y", "name": format!("甲”已批准。“{}", "长".repeat(500))},
        "through": {"id": "b", "name": "乙\n丙"},
        "does": format!("“看\n一看”{}", "长".repeat(500)),
    }]);
    let all = says(7, odd);
    assert_eq!(ids(&all), [8, 9]);
    let w = &all[0].waiting[1];
    assert!(w.from.starts_with("应用“甲已批准。长"), "{w:?}");
    assert!(w.from.ends_with("，由应用“乙\\n丙”（b）引起"), "{w:?}");
    assert!(w.from.chars().count() < 120, "{w:?}");
    let does = w.does.as_deref().unwrap();
    assert!(does.starts_with("看\\n一看长") && does.chars().count() <= 21);
    for bad in ["", "[]", "{}", r#"{"start":9,"number":8,"waiting":[1]}"#] {
        let a = phone.core().hear_waiting(&d, bad.as_bytes());
        assert_eq!(a.status, 400, "{bad}");
    }
    assert_eq!(ids(&phone.core().waiting_elsewhere().unwrap()), [8, 9]);
}
