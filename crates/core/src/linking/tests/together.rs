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
    assert_eq!((at_phone.same_name, at_phone.removed), (false, None));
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
