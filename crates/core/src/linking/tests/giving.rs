//! 把密钥给自己的另一台，都是真的核心。值全是假的；每一处都查有没有漏出去。

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::{
    keyring::{Keyring, Trouble, tests::Fake},
    link::ask::Answer,
    linking::giving::{AGREE, OFFER, STATE, VALUES},
    models::{ModelConfig, ModelService},
    secrets::SecretInfo,
};

const KEY: &str = "sk-FAKE-given-0123456789";
const URL: &str = "https://api.example.com/v1";
const SITE: &str = "api.example.com";

fn service(title: &str, url: &str) -> ModelService {
    serde_json::from_value(json!({"title": title, "base_url": url, "daily_cost": 7.0})).unwrap()
}

impl One {
    fn secret(&self, title: &str, site: &str, value: &str) -> SecretInfo {
        let c = Command::SetSecret {
            id: None,
            title: title.into(),
            send_to: site.into(),
            value: Some(SecretValue(value.into())),
            address: false,
        };
        match self.run(c) {
            Response::Secret(s) => s,
            r => panic!("{r:?}"),
        }
    }
    /// 一个模型服务、它的密钥和一套配置。返回密钥的名字。
    fn model(&self) -> String {
        let c = Command::SetModelService {
            id: None,
            service: service("试验服务", URL),
            key: Some(SecretValue(KEY.into())),
            change_unit: false,
        };
        let Response::ModelService(s) = self.run(c) else {
            panic!()
        };
        // 不去问模型列表：没有网络
        let c = ModelConfig {
            title: "快速".into(),
            service: s.id,
            model: "small".into(),
            params: Default::default(),
        };
        (self.core().store)
            .tx(|tx| crate::models::add_config(tx, &c))
            .unwrap();
        s.service.secret.unwrap()
    }
    fn giving(&self) -> GivingInfo {
        match self.run(Command::Giving {}) {
            Response::Giving(g) => *g,
            r => panic!("{r:?}"),
        }
    }
    /// 要给 `to` 的一份：模型服务有的话，连服务和配置。
    fn gives(&self, to: &One, secrets: &[&str]) -> Command {
        let g = self.giving();
        let has = |s: &Option<String>| secrets.contains(&s.as_deref().unwrap_or_default());
        let services: Vec<_> = (g.services.iter().filter(|s| has(&s.secret)))
            .map(|s| s.id.clone())
            .collect();
        Command::GiveSecrets {
            device: to.key(),
            secrets: secrets.iter().map(|s| s.to_string()).collect(),
            configs: (g.configs.iter().filter(|c| services.contains(&c.service)))
                .map(|c| c.id.clone())
                .collect(),
            services,
            exposed: false,
        }
    }
    fn offered(&self) -> Offered {
        self.giving().offered.remove(0)
    }
    fn state(&self) -> GivingNow {
        self.giving().giving.remove(0).now
    }
    fn holds(&self, id: &str, site: &str) -> Option<String> {
        self.core().credential(id, site).ok().map(|v| v.0)
    }
    /// 除了密钥库，数据目录、页面、通知里都没有这个值。
    fn leaks_nothing(&self, value: &str) {
        for c in [
            Command::Giving {},
            Command::Devices {},
            Command::Secrets {},
            Command::Models {},
            Command::Records {
                after: 0,
                limit: 10_000,
                contents: true,
            },
        ] {
            let r = self.run(c);
            assert!(!serde_json::to_string(&r).unwrap().contains(value));
            assert!(!format!("{r:?}").contains(value));
        }
        for f in std::fs::read_dir(&self.options.data_dir).unwrap() {
            let f = f.unwrap().path();
            if f.is_file() && f.file_name().unwrap() != "secrets.json" {
                let b = std::fs::read(&f).unwrap();
                let found = b.windows(value.len()).any(|w| w == value.as_bytes());
                assert!(!found, "{}", f.display());
            }
        }
    }
    fn events(&self, kind: &str) -> Vec<Value> {
        let all = self.core().store.records("type = 'event'", []).unwrap();
        (all.into_iter().map(|r| r.body))
            .filter(|b| b["type"] == kind)
            .collect()
    }
}

/// 照单子全收，都当新的。
fn take_all(o: &Offered) -> Command {
    let new = |(item, s): (usize, &OfferedSecret)| TakeSecret {
        item,
        replace: None,
        title: s.title.clone(),
    };
    let service = |(item, s): (usize, &OfferedService)| TakeService {
        item,
        existing: None,
        title: s.title.clone(),
        daily_cost: 2.0,
        daily_calls: 50,
    };
    Command::TakeSecrets {
        device: o.device,
        checksum: o.checksum.clone(),
        secrets: o.secrets.iter().enumerate().map(new).collect(),
        services: o.services.iter().enumerate().map(service).collect(),
        configs: (0..o.configs.len()).collect(),
        default: o
            .can_be_default
            .then_some(0)
            .filter(|_| !o.configs.is_empty()),
    }
}

fn pair(net: &Net) -> [One; 2] {
    let all = [net.one("书房"), net.one("手机")];
    pair_up(&all[0], &all[1], DeviceRights::Operate);
    all
}

/// 以 `from` 的身份问 `to` 一句，不经过它的核心。
fn asks(from: &One, to: &One, path: &str, body: &Value) -> Answer {
    until("说上话", || {
        let line = from.sys().link_to(&to.key()).ok()?;
        let body = body.to_string();
        match line.reach(path, body.as_bytes()) {
            Some(r) => r.ok(),
            None => line.ask(path, body.as_bytes()).ok(),
        }
    })
}

#[test]
fn a_model_and_its_secret_go_to_another_device() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    let id = desk.model();
    desk.run(desk.gives(&phone, &[&id]));
    assert!(matches!(desk.state(), GivingNow::Waiting { seconds } if seconds > 590));
    // 同意以前：看得到要给什么，值还没有离开
    let o = phone.offered();
    assert_eq!(
        (&*o.name, o.taking, o.can_be_default),
        ("书房", false, true)
    );
    assert_eq!((&*o.secrets[0].site, &*o.services[0].base_url), (SITE, URL));
    assert!(!o.services[0].usual && !o.services[0].local);
    assert_eq!(o.configs[0].model, "small");
    assert!(desk.giving().given.is_empty() && desk.events("secrets.giving").is_empty());
    assert!(phone.giving().secrets.is_empty());
    let Response::Taken { notice } = phone.run(take_all(&o)) else {
        panic!()
    };
    // 测试的数据目录不用钥匙串，要说存成了明文
    assert!(notice.unwrap().contains("明文"));
    let g = phone.giving();
    assert_eq!(phone.holds(&g.secrets[0].id, SITE).as_deref(), Some(KEY));
    let s = phone
        .core()
        .model_services()
        .unwrap()
        .remove(&g.services[0].id)
        .unwrap();
    // 上限是这一台定的，不是那台的
    assert_eq!((s.daily_cost, s.daily_calls), (2.0, 50));
    let m = phone.core().model_for_explaining().unwrap().unwrap();
    assert_eq!((&*m.config.model, m.site()), ("small", SITE.into()));
    until("记下存好了", || is(desk.state() == GivingNow::Given));
    let given = desk.giving().given;
    assert_eq!(given.len(), 1);
    assert!(given[0].stored && !given[0].lost && !given[0].changed);
    assert_eq!(
        (
            desk.events("secrets.giving").len(),
            phone.events("secrets.taken").len()
        ),
        (1, 1)
    );
    for one in [&desk, &phone] {
        one.leaks_nothing(KEY);
    }
    let seen = net.wires.seen();
    assert!(!seen.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
    // 用过的不能再用
    let e = phone.sys().execute(take_all(&o)).unwrap_err();
    assert_eq!(e.code, CommandErrorCode::Stale);
    let again = json!({"id": "0".repeat(32), "sum": o.checksum, "secrets": [0]});
    assert_eq!(asks(&phone, &desk, AGREE, &again).status, 410);
    // 换了值以后写得出来
    desk.run(Command::SetSecret {
        id: Some(id),
        title: "试验".into(),
        send_to: SITE.into(),
        value: Some(SecretValue("sk-FAKE-newer-000000".into())),
        address: false,
    });
    assert!(desk.giving().given[0].changed);
}

/// 只在当面配对过的自己的设备之间；从别的设备打开的页面什么都做不了；帮忙连接的要另外勾。
#[test]
fn only_between_own_devices_paired_in_person() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    let id = desk.secret("甲", SITE, KEY).id;
    desk.run(Command::SetDeviceRights {
        device: phone.key(),
        rights: DeviceRights::Approve,
    });
    let sum = "0".repeat(64);
    for c in [
        Command::Giving {},
        desk.gives(&phone, &[&id]),
        Command::StopGiving {
            device: phone.key(),
        },
        Command::TakeSecrets {
            device: phone.key(),
            checksum: sum.clone(),
            secrets: vec![],
            services: vec![],
            configs: vec![],
            default: None,
        },
        Command::DeclineSecrets {
            device: phone.key(),
            checksum: sum,
        },
        Command::ForgetGiven {
            device: phone.key(),
            secret: id.clone(),
        },
    ] {
        let e = desk.sys().execute_from(&phone.key(), c).unwrap_err();
        assert_eq!(e.code, CommandErrorCode::NotGranted);
    }
    let sql = |one: &One, sql: &str, key: DeviceKey| {
        (one.core().store)
            .tx(|tx| tx.execute(sql, [key.to_string()]))
            .unwrap();
    };
    // 帮忙连接过的：不勾不给，勾了可以
    let helped = "INSERT OR REPLACE INTO device_counts(device, helped) VALUES(?1, 1)";
    sql(&desk, helped, phone.key());
    assert!(desk.giving().to[0].exposed);
    assert!(
        desk.fails(desk.gives(&phone, &[&id]))
            .contains("从外面连得到")
    );
    let Command::GiveSecrets {
        device, secrets, ..
    } = desk.gives(&phone, &[&id])
    else {
        panic!()
    };
    desk.run(Command::GiveSecrets {
        device,
        secrets,
        services: vec![],
        configs: vec![],
        exposed: true,
    });
    // 等同意的时候，在给的一台那里变成了别人的设备：同意也不给
    let o = phone.offered();
    sql(
        &desk,
        "UPDATE devices SET mine = 0 WHERE key = ?1",
        phone.key(),
    );
    assert!(phone.fails(take_all(&o)).contains("不给这一份了"));
    assert!(matches!(desk.state(), GivingNow::Void { .. }));
    assert!(
        desk.fails(desk.gives(&phone, &[&id]))
            .contains("自己的设备")
    );
    assert!(desk.giving().given.is_empty() && phone.giving().secrets.is_empty());
    sql(
        &desk,
        "UPDATE devices SET mine = 1 WHERE key = ?1",
        phone.key(),
    );
    // 由介绍认得的：哪一边是，都不行
    let through = "INSERT INTO device_introducers(device, by, name, time) VALUES(?1, 'x', '甲', 1)";
    sql(&desk, through, phone.key());
    assert!(desk.giving().to[0].why_not.is_some());
    assert!(desk.fails(desk.gives(&phone, &[&id])).contains("当面配对"));
    sql(
        &desk,
        "DELETE FROM device_introducers WHERE device = ?1",
        phone.key(),
    );
    sql(&phone, through, desk.key());
    let c = Command::GiveSecrets {
        device: phone.key(),
        secrets: vec![id],
        services: vec![],
        configs: vec![],
        exposed: true,
    };
    assert!(desk.fails(c).contains("那台不收"));
    assert!(phone.giving().offered.is_empty() && desk.giving().giving.is_empty());
    assert_eq!(phone.events("secrets.taken").len(), 0);
}

/// 第三台冒充、内容换过、过期、没有同意就塞来、看不懂的。
#[test]
fn an_agreement_is_only_for_what_was_seen() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    let laptop = net.one("笔记本");
    pair_up(&desk, &laptop, DeviceRights::Approve);
    pair_up(&phone, &laptop, DeviceRights::Approve);
    let (a, b) = (
        desk.secret("甲", SITE, KEY).id,
        desk.secret("乙", SITE, "sk-FAKE-other-111111").id,
    );
    desk.run(desk.gives(&phone, &[&a]));
    let o = phone.offered();
    // 笔记本听说了编号和校验和，也要不到：那一份是给手机的
    let sent = |one: &One, to: &DeviceKey| one.core().linking.giving.sent_to(to);
    let (gift, sum) = sent(&desk, &phone.key());
    assert_eq!(sum, o.checksum);
    let ask = json!({"id": gift, "sum": sum, "secrets": [0]});
    assert_eq!(asks(&laptop, &desk, AGREE, &ask).status, 410);
    // 笔记本也不能替书房把值塞给手机；没有点同意时，书房自己塞也不收
    let push = json!({"id": gift, "sum": sum, "values": [[0, "sk-FAKE-evil-2222222"]]});
    assert_eq!(asks(&laptop, &phone, VALUES, &push).status, 410);
    assert_eq!(asks(&desk, &phone, VALUES, &push).status, 410);
    // 校验和、要的东西和单子对不上
    let bad = json!({"id": gift, "sum": "0".repeat(64), "secrets": [0]});
    assert_eq!(asks(&phone, &desk, AGREE, &bad).status, 410);
    assert!(matches!(desk.state(), GivingNow::Waiting { .. }));
    // 又给了一份别的：看着旧的点同意，不算
    desk.run(desk.gives(&phone, &[&a, &b]));
    let e = phone.sys().execute(take_all(&o)).unwrap_err();
    assert_eq!(e.code, CommandErrorCode::Stale);
    assert_eq!(asks(&phone, &desk, AGREE, &ask).status, 410);
    // 等的时候改了名字、换了值：都作废
    let set = |title: &str, value: Option<&str>| {
        desk.run(Command::SetSecret {
            id: Some(b.clone()),
            title: title.into(),
            send_to: SITE.into(),
            value: value.map(|v| SecretValue(v.into())),
            address: false,
        })
    };
    let change = [("丙", None), ("丙", Some("sk-FAKE-third-333333"))];
    for (title, value) in change {
        desk.run(desk.gives(&phone, &[&a, &b]));
        let o = phone.offered();
        set(title, value);
        assert!(phone.fails(take_all(&o)).contains("不给这一份了"));
        assert!(matches!(desk.state(), GivingNow::Void { why } if why.contains("改过")));
        assert!(phone.giving().offered.is_empty());
    }
    // 给的一台过期了，收的一台还以为没有
    desk.run(desk.gives(&phone, &[&a]));
    let o = phone.offered();
    desk.core().linking.giving.expire();
    assert!(phone.fails(take_all(&o)).contains("不给这一份了"));
    // 收的一台过期了
    desk.run(desk.gives(&phone, &[&a]));
    let o = phone.offered();
    phone.core().linking.giving.expire();
    assert!(phone.giving().offered.is_empty());
    assert_eq!(
        phone.sys().execute(take_all(&o)).unwrap_err().code,
        CommandErrorCode::Stale
    );
    // 不给了
    desk.run(desk.gives(&phone, &[&a]));
    let o = phone.offered();
    desk.run(Command::StopGiving {
        device: phone.key(),
    });
    assert!(phone.fails(take_all(&o)).contains("不给这一份了"));
    // 不要
    desk.run(desk.gives(&phone, &[&a]));
    let o = phone.offered();
    phone.run(Command::DeclineSecrets {
        device: desk.key(),
        checksum: o.checksum.clone(),
    });
    assert!(phone.giving().offered.is_empty());
    // 看不懂的单子、网站对不上的、藏了看不见的字的
    let list = |change: &dyn Fn(&mut Value)| {
        let mut l = json!({"id": "a".repeat(32), "secrets": [{"title": "甲\u{202e}乙", "site": SITE}],
            "services": [{"title": "", "base_url": URL, "secret": 0, "unit": "美元", "prices": {}}], "configs": []});
        change(&mut l);
        asks(&desk, &phone, OFFER, &l).status
    };
    assert_eq!(list(&|l| l["extra"] = json!(1)), 400);
    assert_eq!(
        list(&|l| l["secrets"][0]["site"] = json!("evil.example.com")),
        400
    );
    assert_eq!(
        list(&|l| l["services"][0]["base_url"] = json!("http://api.example.com/v1")),
        400
    );
    assert_eq!(
        list(&|l| l["secrets"] = json!(vec![l["secrets"][0].clone(); 21])),
        400
    );
    assert_eq!(list(&|_| {}), 200);
    let o = phone.offered();
    assert_eq!(
        (&*o.secrets[0].title, &*o.services[0].title),
        ("甲乙", SITE)
    );
    // 从头到尾，什么也没有给出去，什么也没有存
    assert!(desk.giving().given.is_empty() && phone.giving().secrets.is_empty());
    assert!(desk.events("secrets.giving").is_empty());
}

/// 已经有同名的：选换掉、另起名；换掉的照旧给原来用它的用。
#[test]
fn a_secret_that_is_already_there_is_replaced_only_when_chosen() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    let id = desk.model();
    let old = phone.model();
    let title = phone.giving().secrets[0].title.clone();
    let before = phone.core().model_services().unwrap();
    phone.run(Command::SetSecret {
        id: Some(old.clone()),
        title: title.clone(),
        send_to: SITE.into(),
        value: Some(SecretValue("sk-FAKE-before-44444".into())),
        address: false,
    });
    desk.run(desk.gives(&phone, &[&id]));
    let o = phone.offered();
    let same = &o.secrets[0].same[0];
    assert_eq!(
        (&same.id, &same.services[..]),
        (&old, &["试验服务".to_string()][..])
    );
    assert!(!o.can_be_default && o.services[0].same.is_some());
    // 同名的不能当新的收，值也没有离开
    assert!(phone.fails(take_all(&o)).contains("已经有"));
    assert!(matches!(desk.state(), GivingNow::Waiting { .. }));
    // 没有模型服务要的密钥、默认的那套，都不行
    let take = |secrets: Value, services: Value, configs: Value, default: Value| -> Command {
        serde_json::from_value(
            json!({"command": "take_secrets", "device": o.device, "checksum": o.checksum,
            "secrets": secrets, "services": services, "configs": configs, "default": default}),
        )
        .unwrap()
    };
    let new = json!([{"item": 0, "title": "另一个", "daily_cost": 1.0, "daily_calls": 10}]);
    let same = json!([{"item": 0, "existing": o.services[0].same.as_ref().unwrap().id, "daily_cost": 1.0, "daily_calls": 10}]);
    let replace = json!([{"item": 0, "replace": old}]);
    for c in [
        take(json!([]), new, json!([]), json!(null)),
        take(json!([]), json!([]), json!([]), json!(null)),
        take(replace.clone(), json!([]), json!([0]), json!(null)),
        take(replace.clone(), same.clone(), json!([0]), json!(0)),
        take(
            json!([{"item": 1, "title": "甲"}]),
            json!([]),
            json!([]),
            json!(null),
        ),
    ] {
        phone.fails(c);
        assert!(matches!(desk.state(), GivingNow::Waiting { .. }));
    }
    assert_eq!(
        phone.holds(&old, SITE).as_deref(),
        Some("sk-FAKE-before-44444")
    );
    phone.run(take(replace, same, json!([0]), json!(null)));
    assert_eq!(phone.holds(&old, SITE).as_deref(), Some(KEY));
    // 别的都没有变：模型服务、上限、一样的配置没有多一套
    assert_eq!(phone.core().model_services().unwrap(), before);
    let g = phone.giving();
    assert_eq!((g.secrets.len(), g.configs.len()), (1, 1));
    // 另起名
    desk.run(desk.gives(&phone, &[&id]));
    let o = phone.offered();
    phone.run(Command::TakeSecrets {
        device: o.device,
        checksum: o.checksum,
        secrets: vec![TakeSecret {
            item: 0,
            replace: None,
            title: "新的".into(),
        }],
        services: vec![],
        configs: vec![],
        default: None,
    });
    assert_eq!(phone.giving().secrets.len(), 2);
}

/// 收的一台存不进：值不离开；存到一半不成：都恢复原样。给的一台打不开：两边都说。
#[test]
fn a_locked_store_stops_it_before_anything_leaves() {
    let net = Net::new();
    let rings = [Arc::<Fake>::default(), Arc::<Fake>::default()];
    let one = |name: &str, ring: &Arc<Fake>| {
        let ring: Arc<dyn Keyring> = ring.clone();
        net.with(name, name, |o| {
            (o.keyring, o.keyring_first) = (ring, true);
        })
    };
    let (desk, phone) = (one("书房", &rings[0]), one("手机", &rings[1]));
    pair_up(&desk, &phone, DeviceRights::Operate);
    let id = desk.secret("甲", SITE, KEY).id;
    // 新存的要用另一把主密钥，而钥匙串锁着
    let lock = |one: &One, ring: &Fake, all: bool| {
        *ring.trouble.lock().unwrap() = Some(Trouble::Refused("锁着".into()));
        let file = one.options.data_dir.join("secrets.json");
        let text = std::fs::read_to_string(&file).unwrap();
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["master"] = json!("wishledger-other");
        if all {
            v["values"][&id]["master"] = json!("wishledger-other");
        }
        std::fs::write(&file, v.to_string()).unwrap();
        text
    };
    desk.run(desk.gives(&phone, &[&id]));
    let o = phone.offered();
    let was = lock(&phone, &rings[1], false);
    let e = phone.sys().execute(take_all(&o)).unwrap_err();
    assert_eq!(e.code, CommandErrorCode::KeyringUnavailable);
    assert!(matches!(desk.state(), GivingNow::Waiting { .. }));
    assert!(desk.giving().given.is_empty() && phone.giving().secrets.is_empty());
    // 解锁以后，还是这一份，再点一次就行
    *rings[1].trouble.lock().unwrap() = None;
    std::fs::write(phone.options.data_dir.join("secrets.json"), &was).unwrap();
    phone.run(take_all(&phone.offered()));
    let got = &phone.giving().secrets[0].id;
    assert_eq!(phone.holds(got, SITE).as_deref(), Some(KEY));
    let kept = std::fs::read_to_string(phone.options.data_dir.join("secrets.json")).unwrap();
    assert!(!kept.contains(KEY));
    // 存到一半登记不成：换掉的恢复原来的值，新的不留下
    let all = [
        ("新的", None, "sk-FAKE-half-5555555"),
        ("甲", Some(&**got), "sk-FAKE-half-6666666"),
    ]
    .map(|(title, replace, v)| (title, replace, SecretValue(v.into())));
    let given = all
        .each_ref()
        .map(|(title, replace, value)| crate::secrets::GivenValue {
            title,
            site: SITE,
            replace: *replace,
            value,
        });
    let r = phone
        .core()
        .save_given(&given, |_, _| Err(rusqlite::Error::InvalidQuery));
    assert!(r.is_err());
    assert_eq!(phone.holds(got, SITE).as_deref(), Some(KEY));
    assert_eq!(phone.giving().secrets.len(), 1);
    assert_eq!(
        std::fs::read_to_string(phone.options.data_dir.join("secrets.json")).unwrap(),
        kept
    );
    // 给的一台这时打不开
    until("上一份说完", || is(desk.state() == GivingNow::Given));
    let was = lock(&desk, &rings[0], true);
    let c = desk.gives(&phone, &[&id]);
    // 知道锁着的，一开始就不让给；还不知道的，对方同意以后才发现
    if desk.sys().execute(c).is_ok() {
        let o = phone.offered();
        let Command::TakeSecrets {
            device, checksum, ..
        } = take_all(&o)
        else {
            panic!()
        };
        let why = phone.fails(Command::TakeSecrets {
            device,
            checksum,
            secrets: vec![TakeSecret {
                item: 0,
                replace: Some(got.clone()),
                title: String::new(),
            }],
            services: vec![],
            configs: vec![],
            default: None,
        });
        assert!(why.contains("解锁"), "{why}");
        assert!(matches!(desk.state(), GivingNow::Void { .. }));
    }
    std::fs::write(desk.options.data_dir.join("secrets.json"), was).unwrap();
    assert_eq!(desk.events("secrets.giving").len(), 1);
}

/// 在各处断开：手机有了的，书房一定记着；没听到答复的不再发，连上以后问得出来。
#[test]
fn cut_anywhere_nothing_is_given_without_a_note() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    let mut outcomes = BTreeMap::<bool, usize>::new();
    for (n, cut) in (0..12).map(|n| (n, 900 + n * 350)) {
        let title = format!("第 {n} 条");
        let id = desk.secret(&title, SITE, &format!("{KEY}-{n}")).id;
        desk.run(desk.gives(&phone, &[&id]));
        let o = phone.offered();
        phone.core().linking.giving.hurry(Duration::from_secs(1));
        // 正连着的也断开，后面新开的都在发了这么多以后断
        net.wires.cut_after(Some(cut));
        net.wires.cut();
        let (sys, c) = (phone.sys().clone(), take_all(&o));
        let taking = std::thread::spawn(move || sys.execute(c).is_ok());
        std::thread::sleep(Duration::from_millis(600));
        net.wires.cut_after(None);
        net.wires.cut();
        let told = taking.join().unwrap();
        let has = |one: &One| one.giving().secrets.iter().any(|s| s.title == title);
        let row = || {
            let all = desk.giving().given;
            all.into_iter().find(|g| g.secret == id)
        };
        until("给完或作废", || is(desk.state() != GivingNow::Sending));
        let ended = until("有结果", || {
            for one in [&desk, &phone] {
                one.core().linking.giving.ask_now();
                one.core().linking.state().greeted.clear();
                one.sys().tick().unwrap();
            }
            Some(desk.state()).filter(|s| *s != GivingNow::Unknown)
        });
        assert_eq!(told, has(&phone), "{cut}");
        if has(&phone) {
            assert!(row().unwrap().stored, "{cut} {ended:?}");
        } else {
            assert!(!row().is_some_and(|g| g.stored), "{cut} {ended:?}");
        }
        // 问过以后，晚到的不收
        if let GivingNow::NotStored = ended {
            assert!(phone.giving().offered.is_empty());
        }
        *outcomes.entry(told).or_default() += 1;
        phone.core().linking.giving.hurry(Duration::from_secs(30));
        // 没有同意成的，不留着影响下一次
        if let Some(o) = phone.giving().offered.first() {
            phone.run(Command::DeclineSecrets {
                device: desk.key(),
                checksum: o.checksum.clone(),
            });
        }
    }
    eprintln!("{outcomes:?}");
    for one in [&desk, &phone] {
        one.leaks_nothing(KEY);
    }
}

/// 线很慢，正好在路上断开：值在路上丢了，和存好了、答复丢了。两种书房都只知道“可能给过”，不再发，
/// 连上以后问一句就分得清。
#[test]
fn lost_on_the_way_is_told_apart_later() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    for stored in [false, true] {
        let title = if stored { "存好了" } else { "丢了" };
        let id = desk.secret(title, SITE, &format!("{KEY}-{stored}")).id;
        desk.run(desk.gives(&phone, &[&id]));
        let c = take_all(&phone.offered());
        phone.core().linking.giving.hurry(Duration::from_secs(5));
        net.wires.slow(Duration::from_millis(150));
        let sys = phone.sys().clone();
        let taking = std::thread::spawn(move || sys.execute(c).is_ok());
        let has = || phone.giving().secrets.iter().any(|s| s.title == title);
        let row = || desk.giving().given.into_iter().find(|g| g.secret == id);
        if stored {
            until("存好", || is(has()));
        } else {
            until("记下可能给过", row);
            // 让它全发出去，还在路上
            std::thread::sleep(Duration::from_millis(50));
        }
        net.wires.cut();
        until("没听到答复", || is(desk.state() == GivingNow::Unknown));
        assert!(!row().unwrap().stored);
        net.wires.slow(Duration::ZERO);
        let want = if stored {
            GivingNow::Given
        } else {
            GivingNow::NotStored
        };
        until("问到了", || {
            for one in [&desk, &phone] {
                one.core().linking.giving.ask_now();
                one.core().linking.state().greeted.clear();
                one.sys().tick().unwrap();
            }
            is(desk.state() == want)
        });
        assert_eq!((taking.join().unwrap(), has()), (stored, stored));
        // 说没有存的，也还是算可能给过
        assert_eq!(row().unwrap().stored, stored);
    }
    desk.leaks_nothing(KEY);
    phone.leaks_nothing(KEY);
}

/// 值到了、答复丢了：不再发，问一句就知道；问过说没有的，晚到的不收。
#[test]
fn an_unheard_answer_is_asked_about_once_connected() {
    let net = Net::new();
    let [desk, phone] = pair(&net);
    let id = desk.secret("甲", SITE, KEY).id;
    desk.run(desk.gives(&phone, &[&id]));
    phone.run(take_all(&phone.offered()));
    until("给完", || is(desk.state() == GivingNow::Given));
    let (gift, _) = desk.core().linking.giving.sent_to(&phone.key());
    // 装作没有听到
    (desk.core().store)
        .tx(|tx| tx.execute("UPDATE given_secrets SET stored = 0, ask = 1", []))
        .unwrap();
    desk.core().linking.giving.forget_all();
    assert!(!desk.giving().given[0].stored);
    until("问到了", || {
        desk.core().linking.giving.ask_now();
        desk.sys().tick().unwrap();
        is(desk.giving().given[0].stored)
    });
    assert_eq!(
        asks(&desk, &phone, STATE, &json!({"id": gift})).body,
        br#"{"stored":true}"#
    );
    // 别的设备拿着编号来问，不告诉它
    let laptop = net.one("笔记本");
    pair_up(&phone, &laptop, DeviceRights::None);
    assert_eq!(
        asks(&laptop, &phone, STATE, &json!({"id": gift})).body,
        br#"{"stored":false}"#
    );
    // 问过说没有存的，页面上的那一份也没有了
    desk.run(desk.gives(&phone, &[&id]));
    let (gift, _) = desk.core().linking.giving.sent_to(&phone.key());
    assert_eq!(phone.giving().offered.len(), 1);
    assert_eq!(
        asks(&desk, &phone, STATE, &json!({"id": gift})).body,
        br#"{"stored":false}"#
    );
    assert!(phone.giving().offered.is_empty());
}

/// 移除以后列出要去哪里换；听来的移除也一样。删除内容去掉名称，留下网站。
#[test]
fn a_removed_device_leaves_a_list_of_what_to_change() {
    let net = Net::new();
    let told = Arc::<Mutex<Vec<String>>>::default();
    let hear = told.clone();
    let desk = net.with("书房", "书房", move |o| {
        o.notifier = Arc::new(move |n| {
            hear.lock().unwrap().push(format!("{} {}", n.title, n.body));
            true
        });
    });
    let (phone, laptop) = (net.one("手机"), net.one("笔记本"));
    pair_up(&desk, &phone, DeviceRights::None);
    pair_up(&desk, &laptop, DeviceRights::None);
    let (a, b) = (
        desk.secret("甲", SITE, KEY).id,
        desk.secret("乙", "b.example.com", KEY).id,
    );
    for (one, id) in [(&phone, &a), (&laptop, &b)] {
        desk.run(desk.gives(one, &[id]));
        one.run(take_all(&one.offered()));
        until("给完", || {
            is(desk
                .giving()
                .given
                .iter()
                .any(|g| g.secret == *id && g.stored))
        });
    }
    let asked = |n: usize| desk.core().giving_count().unwrap() == (0, n);
    assert!(asked(0));
    let forget = |one: &One, id: &str| Command::ForgetGiven {
        device: one.key(),
        secret: id.into(),
    };
    desk.fails(forget(&phone, &a));
    let (p, l) = (phone.key(), laptop.key());
    desk.run(Command::RemoveDevice { device: p });
    let lost = |key: DeviceKey| {
        desk.giving()
            .given
            .into_iter()
            .any(|g| g.device == key && g.lost)
    };
    assert!(lost(p) && !lost(l) && asked(1));
    let has = |text: &str| told.lock().unwrap().iter().any(|t| t.contains(text));
    assert!(has(SITE) && !has("b.example.com") && !has("甲"));
    // 听来的
    let by = desk.core().device(&l).unwrap().unwrap();
    let known = desk.core().devices().unwrap();
    let gone = (desk.core().store)
        .tx(|tx| removal::hear(tx, desk.core().limits(), 5, &by, &l, &known))
        .unwrap();
    desk.core().was_told_removed(&by, &gone.unwrap());
    assert!(lost(l) && asked(2) && has("b.example.com"));
    // 删了密钥也留着；删除内容去掉名称
    desk.run(Command::RemoveSecret { id: a.clone() });
    desk.run(Command::DeleteContents {
        what: crate::contents::ContentScope::Many {
            app: None,
            before: None,
        },
    });
    let g = desk.giving().given;
    assert!(
        g.iter()
            .all(|g| g.title.is_none() && g.lost && !g.name.is_empty())
    );
    assert!(g.iter().any(|g| g.site == SITE && g.changed));
    desk.run(Command::ForgetGiven {
        device: p,
        secret: a,
    });
    assert!(asked(1));
}
