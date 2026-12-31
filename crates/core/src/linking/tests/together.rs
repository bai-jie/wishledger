//! 自己的设备互相介绍，都是真的核心。冒充、重放的由测试自己签名，从那一台的线上发出去。

use super::*;
use crate::link::{
    ask::Answer,
    word::{self, Act, Word},
};

/// 每台都过了一秒。
fn tick(all: &[&One]) {
    for one in all {
        one.sys().tick().unwrap();
    }
}

fn introduced(one: &One) -> Vec<Introduced> {
    one.info().introduced
}

/// 等到 `it` 上有一台等着同意。
fn meets(all: &[&One], it: &One) -> Introduced {
    until("介绍来的", || {
        tick(all);
        introduced(it).into_iter().next()
    })
}

fn agree(one: &One, x: &Introduced) {
    one.run(Command::AcceptIntroduced {
        device: x.key,
        name: x.name.clone(),
    });
}

/// 中间的一台和两台都当面配对过，两台互相还不认得。
fn three(net: &Net) -> [One; 3] {
    let all = [net.one("书房"), net.one("手机"), net.one("笔记本")];
    pair_up(&all[0], &all[1], DeviceRights::Operate);
    pair_up(&all[0], &all[2], DeviceRights::Operate);
    all
}

fn names(one: &One) -> Vec<String> {
    let mut all: Vec<_> = (one.info().devices.into_iter())
        .map(|d| d.device.name)
        .collect();
    all.sort();
    all
}

fn at() -> Address {
    Address {
        key: NetworkKey([7; 32]),
        ips: vec!["127.0.0.1:9".parse().unwrap()],
        relay: None,
    }
}

fn new_key() -> DeviceKey {
    Identity::generate().unwrap().1.key()
}

/// `from` 要跟 `to` 说的一句。
fn says(from: &One, to: &One, about: DeviceKey, number: i64, name: &str) -> Word {
    Word {
        from: from.key(),
        to: to.key(),
        about,
        number,
        time: 1,
        act: Act::Introduce {
            name: name.into(),
            kind: DeviceKind::Phone,
            at: at(),
        },
    }
}

/// 从 `from` 的线上交给 `to`，用 `signer` 的私钥签名。
fn send(from: &One, to: &One, signer: &One, w: &Word) -> Answer {
    let me = signer
        .core()
        .linking
        .state()
        .on
        .as_ref()
        .unwrap()
        .me
        .clone();
    let body = word::sign(&me, w);
    hand(from, to, &body)
}

fn hand(from: &One, to: &One, body: &[u8]) -> Answer {
    until("说上话", || {
        let line = from.sys().link_to(&to.key()).ok()?;
        match line.reach(words::PATH, body) {
            Some(r) => r.ok(),
            None => line.ask(words::PATH, body).ok(),
        }
    })
}

#[test]
fn two_own_devices_meet_without_a_code() {
    let net = Net::new();
    let [desk, phone, laptop] = three(&net);
    let all = [&desk, &phone, &laptop];
    let (at_phone, at_laptop) = (meets(&all, &phone), meets(&all, &laptop));
    assert_eq!(
        (
            &*at_phone.said,
            &*at_laptop.said,
            at_phone.key,
            at_laptop.key
        ),
        ("笔记本", "手机", laptop.key(), phone.key())
    );
    assert_eq!(at_phone.by, ["书房"]);
    assert!(!at_phone.same_name && at_phone.removed.is_none());
    // 两台上写着同样的数字
    assert!(at_phone.number.is_some());
    assert_eq!(at_phone.number, at_laptop.number);
    // 没有同意以前：不去连它，它来连也不认得
    assert!(phone.sys().link_to(&laptop.key()).is_err());
    assert_eq!(names(&phone), ["书房"]);
    // 从别的设备不能替它同意，给了什么权限都不行
    let device = desk.key();
    phone.run(Command::SetDeviceRights {
        device,
        rights: DeviceRights::Approve,
    });
    for c in [
        Command::AcceptIntroduced {
            device: laptop.key(),
            name: "笔记本".into(),
        },
        Command::DeclineIntroduced {
            device: laptop.key(),
        },
    ] {
        let e = phone.sys().execute_from(&device, c).unwrap_err();
        assert_eq!(e.code, CommandErrorCode::NotGranted);
    }
    assert_eq!(introduced(&phone).len(), 1);
    // 一边同意了还连不上：那边还当它是陌生人
    agree(&phone, &at_phone);
    let it = |one: &One, key| {
        let all = one.info().devices;
        all.into_iter().find(|d| d.device.key == key).unwrap()
    };
    let l = it(&phone, laptop.key());
    assert_eq!((l.device.rights, l.device.mine), (DeviceRights::None, true));
    let through = l.through.unwrap();
    assert_eq!(
        (through.by.as_str(), &through.number),
        ("书房", &at_phone.number)
    );
    until("被那边拒绝", || {
        phone.core().linking.state().greeted.clear();
        is(matches!(
            it(&phone, laptop.key()).state,
            Some(LinkState::Refused { .. })
        ))
    });
    assert_eq!(names(&laptop), ["书房"]);
    assert_eq!(it(&phone, laptop.key()).gives, None);
    // 两边都同意了
    agree(&laptop, &at_laptop);
    until("连上", || {
        tick(&all);
        laptop.core().linking.state().greeted.clear();
        phone.core().linking.state().greeted.clear();
        let up = |d: DeviceNow| matches!(d.state, Some(LinkState::Up { .. }));
        is(up(it(&phone, laptop.key())) && up(it(&laptop, phone.key())))
    });
    assert_eq!(it(&phone, laptop.key()).gives, Some(DeviceRights::None));
    // 说完了，不再说
    until("都说到了", || {
        tick(&all);
        let left = |one: &One| {
            one.core().store.tx(|tx| {
                tx.query_row("SELECT COUNT(*) FROM device_words", [], |r| {
                    r.get::<_, i64>(0)
                })
            })
        };
        is(all.iter().all(|one| left(one).unwrap() == 0))
    });
    assert!(all.iter().all(|one| introduced(one).is_empty()));
}

/// 听来的不往下说：手机和笔记本由书房介绍，笔记本再配对一台平板，只介绍给书房。
#[test]
fn what_was_heard_is_not_passed_on() {
    let net = Net::new();
    let [desk, phone, laptop] = three(&net);
    let pad = net.one("平板");
    let all = [&desk, &phone, &laptop, &pad];
    agree(&phone, &meets(&all, &phone));
    agree(&laptop, &meets(&all, &laptop));
    pair_up(&laptop, &pad, DeviceRights::None);
    let x = meets(&all, &desk);
    assert_eq!((x.key, &x.by[..]), (pad.key(), &["笔记本".to_string()][..]));
    assert_eq!(meets(&all, &pad).key, desk.key());
    agree(&desk, &x);
    for _ in 0..20 {
        tick(&all);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(introduced(&phone).is_empty());
    assert_eq!(introduced(&pad).len(), 1);
    // 别人的设备不告诉任何人，也不告诉它
    let friend = net.one("朋友");
    let answer = friend.join(&desk.code());
    let g = desk.guest();
    desk.run(Command::AcceptPairing {
        device: g.key,
        name: "朋友".into(),
        mine: false,
        rights: DeviceRights::None,
    });
    answer.recv_timeout(SOON).unwrap().unwrap();
    for _ in 0..20 {
        tick(&[&desk, &phone, &friend]);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(introduced(&phone).is_empty() && introduced(&friend).is_empty());
}

#[test]
fn a_forged_or_repeated_word_does_nothing() {
    let net = Net::new();
    let [desk, phone, laptop] = three(&net);
    let all = [&desk, &phone, &laptop];
    let (a, b) = (meets(&all, &phone), meets(&all, &laptop));
    agree(&phone, &a);
    agree(&laptop, &b);
    pair_up(&phone, &laptop, DeviceRights::None);
    let fake = new_key();
    let mine = says(&laptop, &phone, fake, 50, "我的手机");
    let gone = |one: &One| introduced(one).is_empty();
    // 冒名：写着书房说的，笔记本交来；书房说的，笔记本签的；说给别人的，拿来给手机
    let by_desk = says(&desk, &phone, fake, 50, "我的手机");
    let to_desk = says(&laptop, &desk, fake, 50, "我的手机");
    assert_eq!(send(&laptop, &phone, &desk, &by_desk).status, 400);
    assert_eq!(send(&laptop, &phone, &laptop, &by_desk).status, 400);
    assert_eq!(send(&laptop, &phone, &desk, &mine).status, 400);
    assert_eq!(send(&laptop, &phone, &laptop, &to_desk).status, 400);
    assert_eq!(hand(&laptop, &phone, b"{}").status, 400);
    assert!(gone(&phone));
    // 真是它说的才有；重名的写出来
    let good = Word {
        number: 60,
        ..says(&laptop, &phone, fake, 60, "书房")
    };
    assert_eq!(send(&laptop, &phone, &laptop, &good).status, 200);
    let x = introduced(&phone).remove(0);
    assert!(
        x.same_name && x.name != "书房" && x.by == ["笔记本"],
        "{x:?}"
    );
    // 用户不要：原样重放、晚到的旧的、再说一遍新的，都不再问
    phone.run(Command::DeclineIntroduced { device: fake });
    assert_eq!(send(&laptop, &phone, &laptop, &good).status, 200);
    let late = says(&laptop, &phone, new_key(), 55, "旧的");
    assert_eq!(send(&laptop, &phone, &laptop, &late).status, 200);
    let again = says(&laptop, &phone, fake, 61, "又来");
    assert_eq!(send(&laptop, &phone, &laptop, &again).status, 200);
    assert!(gone(&phone));
    let stale = |c| phone.sys().execute(c).unwrap_err().code;
    let c = Command::AcceptIntroduced {
        device: fake,
        name: "甲".into(),
    };
    assert_eq!(stale(c), CommandErrorCode::Stale);
    assert_eq!(names(&phone), ["书房", "笔记本"]);
}

/// 介绍它的那台移除了，没有同意的一起没有了；移除过的又被介绍，要写出来。
#[test]
fn removing_takes_back_what_it_introduced_and_is_remembered() {
    let net = Net::new();
    let [desk, phone, laptop] = three(&net);
    let all = [&desk, &phone, &laptop];
    let (a, b) = (meets(&all, &phone), meets(&all, &laptop));
    agree(&phone, &a);
    agree(&laptop, &b);
    pair_up(&phone, &laptop, DeviceRights::None);
    let fake = new_key();
    let w = says(&laptop, &phone, fake, 50, "平板");
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 200);
    assert_eq!(introduced(&phone).len(), 1);
    phone.run(Command::RemoveDevice {
        device: laptop.key(),
    });
    assert!(introduced(&phone).is_empty());
    let accept = Command::AcceptIntroduced {
        device: fake,
        name: "平板".into(),
    };
    let e = phone.sys().execute(accept).unwrap_err();
    assert_eq!(e.code, CommandErrorCode::Stale);
    // 移除了的再说什么都进不来
    let me = laptop
        .core()
        .linking
        .state()
        .on
        .as_ref()
        .unwrap()
        .me
        .clone();
    let body = word::sign(&me, &says(&laptop, &phone, fake, 51, "平板"));
    let line = laptop.sys().link_to(&phone.key()).unwrap();
    let r = line.reach(words::PATH, &body).map(|r| r.is_ok());
    assert_ne!(r, Some(true));
    assert_eq!(phone.core().hear_word(&laptop.key(), &body).status, 403);
    // 书房又介绍它：看得到移除过。没有用户同意不会回来
    let again = says(&desk, &phone, laptop.key(), 50, "笔记本");
    assert_eq!(send(&desk, &phone, &desk, &again).status, 200);
    let x = introduced(&phone).remove(0);
    assert!(x.removed.is_some(), "{x:?}");
    assert_eq!(names(&phone), ["书房"]);
}

#[test]
fn there_are_limits() {
    let net = Net::new();
    let small = |o: &mut SystemOptions| (o.limits.introductions, o.limits.devices_gone) = (4, 3);
    let (desk, laptop) = (net.one("书房"), net.one("笔记本"));
    let phone = net.with("手机", "手机", small);
    pair_up(&phone, &desk, DeviceRights::None);
    pair_up(&phone, &laptop, DeviceRights::None);
    let mut n = 100;
    let mut tell = |from: &One, about| {
        n += 1;
        send(from, &phone, from, &says(from, &phone, about, n, "平板")).status
    };
    // 一台最多占一半；满了的以后可以再说，编号不算用掉
    let (a, b, c) = (new_key(), new_key(), new_key());
    assert_eq!(
        [tell(&desk, a), tell(&desk, b), tell(&desk, c)],
        [200, 200, 429]
    );
    assert_eq!(
        [tell(&laptop, c), tell(&laptop, a), tell(&laptop, b)],
        [200, 200, 429]
    );
    let all = introduced(&phone);
    assert_eq!(all.len(), 3);
    let first = all.iter().find(|x| x.key == a).unwrap();
    assert_eq!(first.by, ["书房", "笔记本"]);
    // 不要的记满了：再也不收介绍，不会有“移除过却没有写出来”的
    for device in [a, b, c] {
        phone.run(Command::DeclineIntroduced { device });
    }
    assert_eq!(tell(&desk, new_key()), 200);
    assert!(introduced(&phone).is_empty());
    // 当面配对还可以，也不会让它重新开始收
    phone.run(Command::RemoveDevice { device: desk.key() });
    until("那边知道了", || {
        is(!phone.core().knows_device(&desk.key()))
    });
    pair_up(&phone, &desk, DeviceRights::None);
    assert_eq!(tell(&desk, new_key()), 200);
    assert!(introduced(&phone).is_empty());
}

/// 帮忙连接的那台不能介绍；说过一次就算，改口也不行。
#[test]
fn a_helping_device_cannot_introduce() {
    let net = Net::new();
    let (server, phone) = (net.one("服务器"), net.one("手机"));
    pair_up(&server, &phone, DeviceRights::None);
    let w = says(&server, &phone, new_key(), 50, "平板");
    assert_eq!(send(&server, &phone, &server, &w).status, 200);
    let key = server.key().to_string();
    phone.core().store.tx(|tx| words::helps(tx, &key)).unwrap();
    assert!(introduced(&phone).is_empty());
    let w = says(&server, &phone, new_key(), 51, "平板");
    assert_eq!(send(&server, &phone, &server, &w).status, 403);
    assert!(introduced(&phone).is_empty());
}

/// 不在线的，连上以后才听到；数据恢复成以前的，编号接得上。
#[test]
fn a_device_that_was_off_hears_later() {
    let net = Net::new();
    let (desk, mut phone, laptop) = (net.one("书房"), net.one("手机"), net.one("笔记本"));
    pair_up(&desk, &phone, DeviceRights::None);
    phone.stop();
    pair_up(&desk, &laptop, DeviceRights::None);
    // 手机听过书房更大的编号，书房自己却不记得了
    for _ in 0..10 {
        tick(&[&desk, &laptop]);
        std::thread::sleep(Duration::from_millis(10));
    }
    phone.start();
    until("打开", || is(phone.open()));
    let from = desk.key().to_string();
    let sql = "INSERT OR REPLACE INTO device_counts(device, heard) VALUES(?1, 900)";
    phone
        .core()
        .store
        .tx(|tx| tx.execute(sql, [&from]))
        .unwrap();
    let x = until("补告诉", || {
        phone.core().linking.state().greeted.clear();
        tick(&[&desk, &phone, &laptop]);
        introduced(&phone).into_iter().next()
    });
    assert_eq!(x.key, laptop.key());
}

/// 先同意的那台被拒过；另一台一同意，它马上就连上，不等下一次定时的问候。
#[test]
fn the_first_to_agree_connects_as_soon_as_the_other_does() {
    let net = Net::new();
    let [desk, phone, laptop] = three(&net);
    let all = [&desk, &phone, &laptop];
    let (a, b) = (meets(&all, &phone), meets(&all, &laptop));
    agree(&phone, &a);
    let state = || phone.sys().link_to(&laptop.key()).unwrap().now();
    until("被拒了", || is(state().refused));
    // 从这里起手机上没有人看，也不过时间
    agree(&laptop, &b);
    until("连上了", || is(state().up));
}

fn remove_word(from: &One, to: &One, about: DeviceKey, number: i64) -> Word {
    Word {
        act: Act::Remove {},
        ..says(from, to, about, number, "")
    }
}

fn remove(one: &One, device: DeviceKey) {
    one.run(Command::RemoveDevice { device });
}

/// 三台互相都认得。
fn friends(net: &Net) -> [One; 3] {
    let [desk, phone, laptop] = three(net);
    let all = [&desk, &phone, &laptop];
    let (a, b) = (meets(&all, &phone), meets(&all, &laptop));
    agree(&phone, &a);
    agree(&laptop, &b);
    [desk, phone, laptop]
}

fn removed_events(one: &One) -> Vec<serde_json::Value> {
    let all = one.core().store.records("type = 'event'", []).unwrap();
    let mut all: Vec<_> = all.into_iter().map(|r| r.body).collect();
    all.retain(|b| b["type"] == "device.removed");
    all
}

/// `from` 真的能操作 `to`。只看状态码不行：不认得、没有权限的回答也是 200，内容里才写着错误。
fn operates(from: &One, to: &One) -> bool {
    let Ok(line) = from.sys().link_to(&to.key()) else {
        return false;
    };
    let q = br#"{"command":"home"}"#;
    let r = line
        .reach("/api/command", q)
        .unwrap_or_else(|| line.ask("/api/command", q));
    r.is_ok_and(|a| a.status == 200 && a.body.starts_with(br#"{"ok""#))
}

/// 在书房移除笔记本：手机马上断开它、收回权限，写着是谁说的；重新配对一次又好了。
#[test]
fn removing_on_one_removes_everywhere() {
    let net = Net::new();
    let [desk, phone, laptop] = friends(&net);
    pair_up(&phone, &laptop, DeviceRights::None);
    let all = [&desk, &phone, &laptop];
    let (d, l) = (desk.key(), laptop.key());
    phone.run(Command::SetDeviceRights {
        device: l,
        rights: DeviceRights::Approve,
    });
    until("笔记本操作手机", || is(operates(&laptop, &phone)));
    // 笔记本介绍来、还没有同意的
    let w = says(&laptop, &phone, new_key(), 50, "平板");
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 200);
    remove(&desk, l);
    let told = until("告诉手机", || {
        tick(&[&desk, &phone]);
        phone.info().removed.into_iter().next()
    });
    assert_eq!(
        (told.key, &*told.name, &*told.by, told.by_key),
        (l, "笔记本", "书房", Some(d))
    );
    assert_eq!(names(&phone), ["书房"]);
    assert!(introduced(&phone).is_empty());
    // 账本里移除了就不行，不等断开
    assert!(!operates(&laptop, &phone));
    let events = removed_events(&phone);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["payload"]["by"], d.to_string());
    // 书房说到了就不再说；手机不往下说
    until("说到了", || {
        tick(&all);
        is(desk.info().untold.is_empty())
    });
    assert!(phone.info().untold.is_empty());
    // 被移除的以后说什么都不听
    let me = laptop
        .core()
        .linking
        .state()
        .on
        .as_ref()
        .unwrap()
        .me
        .clone();
    let body = word::sign(&me, &remove_word(&laptop, &phone, d, 60));
    assert_eq!(phone.core().hear_word(&l, &body).status, 403);
    assert_eq!(names(&phone), ["书房"]);
    // 又介绍它：写着是书房说移除过
    let again = says(&desk, &phone, l, 90, "笔记本");
    assert_eq!(send(&desk, &phone, &desk, &again).status, 200);
    let x = introduced(&phone).remove(0);
    assert_eq!(x.removed.unwrap().by.as_deref(), Some("书房"));
    // 用户重新配对：以前那句“移除”重放也没有用
    remove(&laptop, phone.key());
    pair_up(&phone, &laptop, DeviceRights::None);
    assert!(phone.info().removed.is_empty());
    let old = remove_word(&desk, &phone, l, 10);
    assert_eq!(send(&desk, &phone, &desk, &old).status, 200);
    assert_eq!(names(&phone), ["书房", "笔记本"]);
}

#[test]
fn a_forged_removal_does_nothing() {
    let net = Net::new();
    let [desk, phone, laptop] = friends(&net);
    let (d, l) = (desk.key(), laptop.key());
    // 笔记本冒充书房
    let w = remove_word(&desk, &phone, d, 50);
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 400);
    let w = remove_word(&desk, &phone, l, 50);
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 400);
    assert_eq!(send(&laptop, &phone, &desk, &w).status, 400);
    // 叫手机移除手机自己，不算
    let w = remove_word(&laptop, &phone, phone.key(), 50);
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 200);
    assert_eq!(names(&phone), ["书房", "笔记本"]);
    // 别人的设备说的不听
    phone
        .core()
        .store
        .tx(|tx| tx.execute("UPDATE devices SET mine = 0 WHERE name = '笔记本'", []))
        .unwrap();
    let w = remove_word(&laptop, &phone, d, 51);
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 403);
    assert_eq!(names(&phone), ["书房", "笔记本"]);
    assert!(removed_events(&phone).is_empty());
}

/// 两台互相说移除对方：都收紧，第三台听先到的那一句，之后不听被移除的那台。
#[test]
fn two_that_remove_each_other_are_both_cut() {
    let net = Net::new();
    let [desk, phone, laptop] = friends(&net);
    let (d, l) = (desk.key(), laptop.key());
    // 都先断着，各自移除，再一起连上
    remove(&desk, l);
    remove(&laptop, d);
    until("手机听到一句", || {
        tick(&[&desk, &phone, &laptop]);
        is(!phone.info().removed.is_empty())
    });
    for _ in 0..20 {
        tick(&[&desk, &phone, &laptop]);
        std::thread::sleep(Duration::from_millis(10));
    }
    let left = names(&phone);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(phone.info().removed.len(), 1);
    assert_eq!((names(&desk).len(), names(&laptop).len()), (1, 1));
    // 没有哪台多得了权限
    for one in [&desk, &laptop] {
        assert!(
            one.info()
                .devices
                .iter()
                .all(|x| x.device.key == phone.key())
        );
    }
}

/// 不在线的连上以后才知道；重新启动过也记得要说。别人的设备移除了谁也不告诉。
#[test]
fn a_device_that_was_off_hears_of_a_removal_later() {
    let net = Net::new();
    let [mut desk, mut phone, laptop] = friends(&net);
    let l = laptop.key();
    phone.stop();
    remove(&desk, l);
    assert_eq!(desk.info().untold, ["手机"]);
    desk.stop();
    desk.start();
    phone.start();
    until("打开", || is(phone.open() && desk.open()));
    assert_eq!(names(&phone), ["书房", "笔记本"]);
    until("补告诉", || {
        phone.core().linking.state().greeted.clear();
        tick(&[&desk, &phone]);
        is(names(&phone) == ["书房"] && desk.info().untold.is_empty())
    });
    let friend = net.one("朋友");
    let answer = friend.join(&desk.code());
    let g = desk.guest();
    desk.run(Command::AcceptPairing {
        device: g.key,
        name: "朋友".into(),
        mine: false,
        rights: DeviceRights::None,
    });
    answer.recv_timeout(SOON).unwrap().unwrap();
    remove(&desk, friend.key());
    assert!(desk.info().untold.is_empty());
}

/// 说移除了一堆不认得的：记的有数，不碰认得的，也不让用户自己的记录挤掉。
#[test]
fn strange_removals_are_capped() {
    let net = Net::new();
    let (desk, phone) = (net.one("书房"), net.one("手机"));
    pair_up(&desk, &phone, DeviceRights::None);
    until("说得上话", || is(desk.asks(phone.key()).is_ok()));
    let me = desk.core().linking.state().on.as_ref().unwrap().me.clone();
    for n in 0..150_u8 {
        let w = remove_word(&desk, &phone, DeviceKey([n; 32]), 100 + i64::from(n));
        let a = phone.core().hear_word(&desk.key(), &word::sign(&me, &w));
        assert_eq!(a.status, 200);
    }
    let sql = "SELECT COUNT(*) FROM devices_gone";
    let kept = phone
        .core()
        .store
        .tx(|tx| tx.query_row(sql, [], |r| r.get::<_, i64>(0)));
    assert_eq!(kept.unwrap(), 100);
    assert_eq!(names(&phone), ["书房"]);
    assert!(phone.info().removed.is_empty() && removed_events(&phone).is_empty());
}

/// 介绍还等着那边处理、说不进去的时候，移除照样马上告诉。
#[test]
fn a_waiting_introduction_does_not_hold_back_a_removal() {
    let net = Net::new();
    let phone = net.with("手机", "手机", |o| o.limits.introductions = 2);
    let (desk, laptop, pad) = (net.one("书房"), net.one("笔记本"), net.one("平板"));
    for one in [&phone, &laptop, &pad] {
        pair_up(&desk, one, DeviceRights::None);
    }
    let all = [&desk, &phone, &laptop, &pad];
    let words = |desk: &One| {
        let sql = "SELECT COUNT(*) FROM device_words WHERE device = ?1 AND number IS NOT NULL";
        let to = phone.key().to_string();
        let n = desk
            .core()
            .store
            .tx(|tx| tx.query_row(sql, [to], |r| r.get::<_, i64>(0)));
        n.unwrap()
    };
    until("一台说到了，另一台等着", || {
        tick(&all);
        is(introduced(&phone).len() == 1 && words(&desk) == 1)
    });
    let shown = introduced(&phone).remove(0).key;
    remove(&desk, shown);
    let start = Instant::now();
    until("收起来了，换成等着的那台", || {
        tick(&[&desk, &phone]);
        is(introduced(&phone).first().is_some_and(|x| x.key != shown))
    });
    assert!(start.elapsed() < Duration::from_secs(20));
    assert!(desk.info().untold.is_empty());
}

/// 由介绍认得的，用户同意过也不能再介绍别的；它说的移除照样算数。当面配对一次就能介绍了。
#[test]
fn an_introduced_device_cannot_introduce_until_paired_in_person() {
    let net = Net::new();
    let [_desk, phone, laptop] = friends(&net);
    let fake = new_key();
    // 以前留下的待同意项，这时也去掉
    let sql = "INSERT INTO device_introductions(device, by, name, kind, address, time)
        SELECT ?1, ?2, '旧的', '\"phone\"', address, 1 FROM device_links LIMIT 1";
    let old = [new_key().to_string(), laptop.key().to_string()];
    let put = phone.core().store.tx(|tx| tx.execute(sql, old));
    assert_eq!((put.unwrap(), introduced(&phone).len()), (1, 1));
    let w = says(&laptop, &phone, fake, 50, "平板");
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 403);
    assert!(introduced(&phone).is_empty());

    pair_up(&phone, &laptop, DeviceRights::None);
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 200);
    assert_eq!(introduced(&phone).remove(0).key, fake);

    // 另外三台：没有当面配对过，说移除照样听
    let net = Net::new();
    let [desk, phone, laptop] = friends(&net);
    let w = remove_word(&laptop, &phone, desk.key(), 50);
    assert_eq!(send(&laptop, &phone, &laptop, &w).status, 200);
    assert_eq!(names(&phone), ["笔记本"]);
}
