//! 各家邮箱的服务器在哪里、授权码去哪里拿，用户加邮箱时自动填。
//!
//! 照各家的帮助页写，2026 年 12 月核对过域名都在。只是帮忙填，用户都能改；不在这里的自己填。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 一家邮箱。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MailServer {
    pub name: String,
    /// 地址 `@` 后面的 → 服务器。空的是企业邮箱，域名是各公司自己的
    pub domains: Vec<(String, String)>,
    /// 企业邮箱的服务器
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// 授权码怎么来
    pub help: String,
    /// 有就是加不了，和原因
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

pub const PORT: u16 = 993;

struct One {
    name: &'static str,
    domains: &'static [(&'static str, &'static str)],
    host: Option<&'static str>,
    help: &'static str,
}

const ALL: &[One] = &[
    One {
        name: "QQ 邮箱",
        domains: &[
            ("qq.com", "imap.qq.com"),
            ("foxmail.com", "imap.qq.com"),
            ("vip.qq.com", "imap.qq.com"),
        ],
        host: None,
        help: "在网页版 QQ 邮箱的设置里打开“IMAP/SMTP 服务”，会给你一个授权码。不要填 QQ 密码。",
    },
    One {
        name: "网易邮箱",
        domains: &[
            ("163.com", "imap.163.com"),
            ("126.com", "imap.126.com"),
            ("yeah.net", "imap.yeah.net"),
            ("vip.163.com", "imap.vip.163.com"),
            ("vip.126.com", "imap.vip.126.com"),
            ("188.com", "imap.188.com"),
        ],
        host: None,
        help: "在网页版的“设置 → POP3/SMTP/IMAP”里开启 IMAP/SMTP 服务，再新增一个授权码。不要填登录密码。",
    },
    One {
        name: "新浪邮箱",
        domains: &[
            ("sina.com", "imap.sina.com"),
            ("sina.cn", "imap.sina.cn"),
            ("vip.sina.com", "imap.vip.sina.com"),
            ("vip.sina.cn", "imap.vip.sina.cn"),
        ],
        host: None,
        help: "在网页版的“设置 → 更多设置 → 客户端 pop/imap/smtp”里打开 IMAP 和授权码，填生成的授权码。",
    },
    One {
        name: "搜狐邮箱",
        domains: &[
            ("sohu.com", "imap.sohu.com"),
            ("vip.sohu.com", "imap.vip.sohu.com"),
        ],
        host: None,
        help: WEB,
    },
    One {
        name: "运营商的邮箱",
        domains: &[
            ("139.com", "imap.139.com"),
            ("189.cn", "imap.189.cn"),
            ("wo.cn", "imap.wo.cn"),
            ("21cn.com", "imap.21cn.com"),
        ],
        host: None,
        help: WEB,
    },
    One {
        name: "阿里云邮箱",
        domains: &[("aliyun.com", "imap.aliyun.com")],
        host: None,
        help: WEB,
    },
    One {
        name: "88 邮箱",
        domains: &[("88.com", "imap.88.com")],
        host: None,
        help: WEB,
    },
    One {
        name: "Gmail",
        domains: &[
            ("gmail.com", "imap.gmail.com"),
            ("googlemail.com", "imap.gmail.com"),
        ],
        host: None,
        help: "先在 Google 账号里打开两步验证，再生成一个“应用专用密码”填在这里。不要填 Google 密码。",
    },
    One {
        name: "iCloud 邮箱",
        domains: &[("icloud.com", APPLE), ("me.com", APPLE), ("mac.com", APPLE)],
        host: None,
        help: "在 account.apple.com 的“登录与安全 → App 专用密码”里生成一个，填在这里。不要填 Apple 账户的密码。",
    },
    One {
        name: "Yahoo",
        domains: &[
            ("yahoo.com", "imap.mail.yahoo.com"),
            ("yahoo.co.jp", "imap.mail.yahoo.co.jp"),
            ("aol.com", "imap.aol.com"),
        ],
        host: None,
        help: APP,
    },
    One {
        name: "其他国外邮箱",
        domains: &[
            ("fastmail.com", "imap.fastmail.com"),
            ("fastmail.fm", "imap.fastmail.com"),
            ("zoho.com", "imap.zoho.com"),
            ("zoho.com.cn", "imap.zoho.com.cn"),
            ("yandex.com", "imap.yandex.com"),
            ("mail.ru", "imap.mail.ru"),
            ("gmx.com", "imap.gmx.com"),
            ("gmx.net", "imap.gmx.net"),
            ("web.de", "imap.web.de"),
            ("naver.com", "imap.naver.com"),
        ],
        host: None,
        help: APP,
    },
    One {
        name: "腾讯企业邮箱",
        domains: &[],
        host: Some("imap.exmail.qq.com"),
        help: "在网页版的“设置 → 收发信设置”里打开 IMAP。开了安全登录的，再到“设置 → 邮箱绑定”里生成客户端专用密码。",
    },
    One {
        name: "阿里企业邮箱",
        domains: &[],
        host: Some("imap.qiye.aliyun.com"),
        help: "管理员打开了“三方客户端安全密码”的，要在网页版的账号设置里生成一个填；没有打开的，填登录密码。",
    },
    One {
        name: "网易企业邮箱",
        domains: &[],
        host: Some("imap.qiye.163.com"),
        help: "在网页版的设置里打开 IMAP，填授权码（管理员没有要求时填登录密码）。",
    },
    One {
        name: "飞书邮箱",
        domains: &[],
        host: Some("imap.feishu.cn"),
        help: "在电脑版飞书的“设置 → 邮箱 → 第三方邮箱客户端登录”里生成专用密码。",
    },
];

const APPLE: &str = "imap.mail.me.com";
const WEB: &str = "在网页版的设置里打开 IMAP，填给其他软件用的授权码（有的叫客户端专用密码）。";
const APP: &str = "在网页版的账号安全设置里生成一个“应用专用密码”，填在这里。";

const MICROSOFT: &str = "微软的邮箱（Outlook、Hotmail）不再让其他软件用密码收信，加不了。可以在那边设一条规则，把邮件自动转发到另一个邮箱，再加那个邮箱。";
const PROTON: &str = "Proton 的邮件是加密存的，其他软件不能直接收，加不了。";

/// 加不了的。
const BLOCKED: &[(&str, &[&str], &str)] = &[
    (
        "Outlook",
        &[
            "outlook.com",
            "hotmail.com",
            "live.com",
            "live.cn",
            "msn.com",
            "outlook.jp",
            "outlook.kr",
            "outlook.fr",
            "outlook.de",
            "hotmail.co.jp",
            "hotmail.co.uk",
            "hotmail.fr",
            "hotmail.de",
        ],
        MICROSOFT,
    ),
    ("Proton", &["proton.me", "protonmail.com", "pm.me"], PROTON),
];

/// 给界面的一整张表。
pub fn all() -> Vec<MailServer> {
    let blocked = BLOCKED.iter().map(|(name, domains, why)| MailServer {
        name: (*name).into(),
        domains: (domains.iter())
            .map(|d| ((*d).into(), String::new()))
            .collect(),
        host: None,
        help: String::new(),
        blocked: Some((*why).into()),
    });
    let usual = ALL.iter().map(|o| MailServer {
        name: o.name.into(),
        domains: (o.domains.iter())
            .map(|(d, h)| ((*d).into(), (*h).into()))
            .collect(),
        host: o.host.map(Into::into),
        help: o.help.into(),
        blocked: None,
    });
    usual.chain(blocked).collect()
}

fn domain(address: &str) -> &str {
    address.rsplit_once('@').map_or("", |(_, d)| d)
}

/// 按地址知道的服务器。
pub fn host(address: &str) -> Option<&'static str> {
    let d = domain(address);
    let mut all = ALL.iter().flat_map(|o| o.domains);
    all.find(|(x, _)| *x == d).map(|(_, h)| *h)
}

/// 加不了的原因。
pub fn blocked(address: &str) -> Option<&'static str> {
    let d = domain(address);
    let mut all = BLOCKED.iter();
    all.find(|(_, domains, _)| domains.contains(&d))
        .map(|x| x.2)
}

/// 登录时用的名字，先试前面的。苹果的只要 `@` 前面的，不行再用整个地址。
pub fn names(address: &str, host: &str) -> Vec<String> {
    let short = address.split('@').next().filter(|_| host == APPLE);
    (short.into_iter().map(String::from))
        .chain([address.into()])
        .collect()
}

/// 邮箱地址写成统一的样子：小写。不像地址的没有。
pub fn address(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let (name, site) = s.split_once('@')?;
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-=&~".contains(&b))
        && is_host(site);
    ok.then_some(s)
}

/// 像不像一个域名。不收直接写的 IP。
pub fn is_host(s: &str) -> bool {
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    s.len() <= 253
        && s.contains('.')
        && s.split('.').all(label)
        && !s
            .rsplit('.')
            .next()
            .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_consistent() {
        let mut seen = std::collections::BTreeSet::new();
        for s in all() {
            assert_ne!(s.name, "");
            assert_eq!(s.blocked.is_some(), s.help.is_empty(), "{}", s.name);
            assert_eq!(s.domains.is_empty(), s.host.is_some(), "{}", s.name);
            for (d, h) in &s.domains {
                assert!(seen.insert(d.clone()), "{d} 写了两次");
                assert!(is_host(d), "{d}");
                assert_eq!(is_host(h), s.blocked.is_none(), "{d}");
            }
        }
        assert_eq!(host("me@foxmail.com"), Some("imap.qq.com"));
        assert_eq!(host("me@example.com"), None);
        assert!(blocked("me@hotmail.com").is_some());
        assert!(blocked("me@qq.com").is_none());
    }

    #[test]
    fn addresses_and_hosts() {
        assert_eq!(address(" Me.Too@QQ.com ").as_deref(), Some("me.too@qq.com"));
        for bad in [
            "",
            "me",
            "me@",
            "@qq.com",
            "me@qq",
            "a/b@qq.com",
            "a b@qq.com",
            "me@1.2.3.4",
            "我@qq.com",
            "a@b@c.com",
            "a@-b.com",
        ] {
            assert_eq!(address(bad), None, "{bad}");
        }
        assert!(is_host("imap.example.com"));
        for bad in [
            "localhost",
            "127.0.0.1",
            "a..b",
            "Example.com",
            "a.com:993",
            "[::1]",
        ] {
            assert!(!is_host(bad), "{bad}");
        }
        assert_eq!(names("me@icloud.com", APPLE), ["me", "me@icloud.com"]);
        assert_eq!(names("me@qq.com", "imap.qq.com"), ["me@qq.com"]);
    }
}
