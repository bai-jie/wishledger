//! 读取网页的限定：能读哪些路径、带哪些参数。
//!
//! 不只看第一个网址：重定向的每一跳都照目标网站自己的那几条核对，见 `builtin/net.rs`。
//! 目标网站没有写限定的，照旧只看权限。密钥由系统放进网址，不在这里的参数里。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::{OVER, Shape, Teller, Told, check_path, check_size, fill, fits_path, flat};
use super::{path_now, query_of, used_settings};
use crate::{
    approver::domain_matches,
    capability,
    manifest::{ItemNow, Manifest, Scope},
};

const MAX_PATHS: usize = 20;

/// 应用能读这个网站的哪些地址。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetLimits {
    /// 能读的路径，合乎一条就行：如 "/repos/{repo}/releases"、"/users/*"，和提交的 `path` 是一样的写法
    pub paths: Vec<String>,
    /// 网址里的参数，几条路径共用：值的写法和提交的一样，有的路径不带的写 {"optional": …}。没写的参数不能带
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub query: BTreeMap<String, Value>,
}

impl GetLimits {
    pub(super) fn shape(&self) -> Result<Shape, String> {
        flat(&self.query).map_err(|e| format!("query 的 {e}"))
    }

    pub(super) fn validate(&self, m: &Manifest) -> Result<(), String> {
        if self.paths.is_empty() || self.paths.len() > MAX_PATHS {
            return Err(format!("paths 要有 1 到 {MAX_PATHS} 条"));
        }
        check_size(self)?;
        let mut used = vec![];
        for p in &self.paths {
            check_path(p, &mut used).map_err(|e| format!("{p:?}：{e}"))?;
        }
        let query = self.shape()?;
        query.settings(&mut used);
        used_settings(m, &used)
    }

    /// 代入设置。
    pub(super) fn now(&self, get: &dyn Fn(&str) -> Option<String>) -> Self {
        let query = self.query.iter().map(|(k, v)| (k.clone(), fill(v, get)));
        Self {
            paths: self.paths.iter().map(|p| path_now(p, get)).collect(),
            query: query.collect(),
        }
    }

    /// 路径没有多，参数一样或只是数字变小。
    pub(super) fn within(&self, old: &Self) -> bool {
        self.paths.iter().all(|p| old.paths.contains(p))
            && matches!((self.shape(), old.shape()), (Ok(new), Ok(old)) if new.within(&old))
    }

    fn admit(&self, url: &Url) -> Result<(), String> {
        let mut why = None;
        let fits = self.paths.iter().any(|p| {
            let r = fits_path(p, url.path());
            r.map_err(|e| _ = why.get_or_insert(e)).is_ok()
        });
        if !fits {
            return Err(why.unwrap_or_default());
        }
        self.shape()?.fits(&query_of(url)?, "query", true)
    }

    pub(super) fn told(&self, teller: &Teller) -> Told {
        let query = self.shape().unwrap_or(Shape::Map(BTreeMap::new()));
        let bare = self.query.is_empty();
        let what = match teller.changes(&self.paths, &[&query]) {
            None if bare => "不能带参数。".to_string(),
            None => "参数全部写死。".into(),
            Some(c) if bare => format!("每次变的：{c}。不能带参数。"),
            Some(c) => format!("每次变的：{c}。其余写死。"),
        };
        let from = teller.filled(&self.paths, &[&query]);
        let mut full = String::new();
        if !bare {
            full = format!("GET {}\n网址里的参数：", self.paths.join("\nGET "));
            teller.write(&query, 0, &mut full);
        }
        Told {
            lines: vec![format!(
                "只能读这些地址：{}。{what}{from}",
                self.paths.join("、")
            )],
            full,
        }
    }
}

/// 读这个网址要靠的是哪几条“读取网页”：网站对，而且合得上那一条的限定，没写限定的都合。
/// 网站对、却一条也合不上的，返回为什么。
pub(crate) fn reading<'a>(items: &'a [ItemNow], url: &Url) -> Result<Vec<&'a ItemNow>, String> {
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    let here = |i: &&ItemNow| {
        i.of.permission == capability::GET
            && matches!(&i.scope, Some(Scope::Domains(d)) if d.iter().any(|d| domain_matches(d, host)))
    };
    let mut why = None;
    let mut out = vec![];
    for i in items.iter().filter(here) {
        let fits = match &i.limits {
            None => Ok(()),
            Some(super::LimitsNow::Get(l)) => l.admit(url),
            Some(super::LimitsNow::Send(_)) => Err("写错了".into()),
        };
        match fits {
            Ok(()) => out.push(i),
            Err(e) => why = why.or(Some(e)),
        }
    }
    match (out.is_empty(), why) {
        (true, Some(why)) => Err(format!("{OVER}：{why}")),
        _ => Ok(out),
    }
}
