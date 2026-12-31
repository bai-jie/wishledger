//! 别的设备来看、来操作这一台：`link/` 的一问一答接到这里。只有两样：
//! - `/api/` 下面的，走 `Web::call_from`，在那里看那台设备有没有权限、记是哪一台；
//! - 页面的文件，一次一包（pack.rs）或单独一个。里面没有秘密，但也要能操作这一台才给。
//!
//! 对方是哪一台由安全层核对过。

use std::sync::Arc;

use super::{LICENSES, Web, http, pack, page};
use crate::{
    devices::{DeviceKey, Need},
    link::ask::{Answer, Answers},
    updates,
};

pub(crate) struct Guests(pub Arc<Web>);

impl Guests {
    fn file(&self, who: &DeviceKey, path: &str, body: &[u8]) -> Answer {
        if let Err(e) = self.0.system.check_device(who, Need::Operate) {
            return Answer::text(403, &e.message);
        }
        if path == pack::PATH {
            return Answer::bytes(pack::Pack::answer(body));
        }
        let (kind, body) = match path {
            LICENSES => ("text/plain; charset=utf-8", updates::third_party()),
            path => match page(path) {
                Some(p) => (p.kind, Some(p.body.into())),
                None => ("", None),
            },
        };
        match body {
            Some(body) => Answer {
                status: 200,
                kind: kind.into(),
                body,
            },
            None => Answer::text(404, "没有这个页面"),
        }
    }
}

impl Answers for Guests {
    fn knows(&self, who: &DeviceKey) -> bool {
        self.0.knows(who)
    }

    fn accepts(&self, who: &DeviceKey, path: &str) -> usize {
        match path.starts_with("/api/") {
            true => self.0.accepts_from(who, path),
            false => http::MAX_BODY,
        }
    }

    fn answer(&self, who: &DeviceKey, path: &str, body: Vec<u8>) -> Answer {
        if !path.starts_with("/api/") {
            return self.file(who, path, &body);
        }
        let r = self.0.from_device(who, path, &body);
        Answer {
            status: r.status,
            kind: r.content_type.into(),
            body: r.body.into(),
        }
    }
}
