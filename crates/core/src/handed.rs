//! 应别的应用的请求往网站提交时：那个应用交出来了什么，要发出去的是不是就是这些。
//!
//! 只帮用户在批准卡上看懂。发出去的、批准的只看真正要发的那一份，这里说什么都不影响。

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    approver::DecideRequest,
    asking::MAX_SHOWN,
    builtin::net::send::words_of,
    capability::{NetSendArgs, parse},
    contract_file::Agreed,
    contract_value::{self, AskedField, RawFiles, for_ledger},
    manifest::ItemNow,
};

/// 直接请求它的应用，和照哪份约定交出来的参数。
#[derive(Debug, Clone)]
pub(crate) struct Handed {
    pub from: String,
    pub agreed: Arc<Agreed>,
    pub args: Arc<Value>,
}

/// 应别的应用的请求往网站提交时，那个应用交出来的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HandedOver {
    /// 直接请求它的应用；前面还有谁见 `askers`
    pub from: String,
    /// 约定是 wishledger 定的；否则每一项叫什么，是应用自己定的说法
    pub ours: bool,
    /// 照约定的先后逐项列出来
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<AskedField>,
    /// 太长，没有列：一共多少字节
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub too_long: Option<usize>,
    /// 要发出去的正文里会变的只有一处，正好是这些按先后排在一起（编号本来就不发）；
    /// 其余在清单里写死了。不是这样的、说不清的，都以 `detail` 为准
    pub same: bool,
}

impl Handed {
    fn shown(&self, args: &Value) -> HandedOver {
        let mut s = contract_value::shown(&self.agreed, args, &RawFiles::new());
        s.fields.sort_by_key(|f| {
            let top = f.name.split(['.', '[']).next().unwrap_or_default();
            self.names().position(|k| k == top).unwrap_or(usize::MAX)
        });
        for b in s.fields.iter_mut().filter_map(|f| f.binary.as_mut()) {
            // 那个应用读过哪些文件，这里不知道
            b.what = "看不出里面是什么".into();
        }
        let too_long = (s.text_bytes > MAX_SHOWN).then_some(s.text_bytes);
        HandedOver {
            from: self.from.clone(),
            ours: self.agreed.ours,
            fields: if too_long.is_some() { vec![] } else { s.fields },
            too_long,
            same: false,
        }
    }

    /// 先存下来、之后再给用户看的：约定里写明不记账的换掉。不用换的没有。
    fn kept(&self) -> Option<HandedOver> {
        let args = for_ledger(&self.agreed, false, &self.args);
        (args != *self.args).then(|| self.shown(&args))
    }

    /// 约定里写的各项，照写的先后。
    fn names(&self) -> impl Iterator<Item = &str> {
        let all = self.agreed.file.request["properties"].as_object();
        all.into_iter().flat_map(|p| p.keys().map(String::as_str))
    }

    /// 要发出去的就是交出来的这些。
    fn is_sent(&self, a: &NetSendArgs, tapped: bool, touched: &[&ItemNow]) -> bool {
        let Some(all) = self.args.as_object() else {
            return false;
        };
        if all.keys().any(|k| !self.names().any(|n| n == k)) {
            return false;
        }
        let given = self.names().filter_map(|n| all.get(n));
        // 编号不发出去
        let parts = given.filter(|v| v.as_str().is_none() || v.as_str() != a.once.as_deref());
        match words_of(a, tapped, touched).as_deref() {
            Some([one]) => is_all(parts, one),
            _ => false,
        }
    }
}

/// 给用户看的。`touched`：碰到的是哪几条权限，看哪些是清单里写死的。
pub(crate) fn handed(q: &DecideRequest, touched: &[&ItemNow]) -> Option<HandedOver> {
    let h = q.handed.as_ref()?;
    let mut out = h.shown(&h.args);
    let plain = |f: &AskedField| f.binary.is_none() && !f.decoded;
    out.same = out.too_long.is_none()
        && out.fields.iter().all(plain)
        && parse::<NetSendArgs>(&q.args).is_ok_and(|a| h.is_sent(&a, q.tapped, touched));
    Some(out)
}

/// 没等到答复、先存下来时要换成的，见 `Handed::kept`。
pub(crate) fn for_later(q: &DecideRequest) -> Option<HandedOver> {
    q.handed.as_ref()?.kept()
}

/// `sent` 正好是这几项按先后排在一起，中间最多隔两个空格或换行。
/// 只认文字和数字：里面还有名字的，名字也是内容，要逐项列出来才看得清。
fn is_all<'a>(parts: impl Iterator<Item = &'a Value>, sent: &str) -> bool {
    let mut rest = sent;
    for (i, v) in parts.filter(|v| !v.is_null()).enumerate() {
        let part = match v {
            Value::String(s) => s.clone(),
            Value::Number(_) => v.to_string(),
            _ => return false,
        };
        let Some(at) = rest.find(&*part) else {
            return false;
        };
        let gap = &rest[..at];
        if gap.len() > 2 || i == 0 && at > 0 || gap.contains(|c| c != ' ' && c != '\n') {
            return false;
        }
        rest = &rest[at + part.len()..];
    }
    rest.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract_file::ContractFile;
    use serde_json::json;

    #[test]
    fn all_of_it_and_nothing_else() {
        let is = |parts: Value, sent: &str| is_all(parts.as_array().unwrap().iter(), sent);
        let m = json!(["提醒", "开播了\n快来"]);
        for sent in [
            "提醒\n开播了\n快来",
            "提醒\n\n开播了\n快来",
            "提醒 开播了\n快来",
        ] {
            assert!(is(m.clone(), sent), "{sent:?}");
        }
        for sent in [
            "提醒\n开播了\n快来！",
            "提醒：开播了\n快来",
            " 提醒\n开播了\n快来",
            "提醒\n\n\n开播了\n快来",
            "提醒\u{200b}开播了\n快来",
            "提醒\n开播了\n快来\n",
            "提醒\n开播了 快来",
            "开播了\n快来\n提醒",
            "开播了\n快来",
            "提醒",
            "",
        ] {
            assert!(!is(m.clone(), sent), "{sent:?}");
        }
        assert!(is(json!(["开播", "开播了"]), "开播\n开播了"));
        assert!(is(json!([12, null, "本"]), "12 本"));
        for odd in [json!([["甲"]]), json!([{"乙": "甲"}]), json!([true])] {
            assert!(!is(odd, "甲"));
        }
    }

    #[test]
    fn what_is_not_recorded_is_not_kept() {
        let file: ContractFile = serde_json::from_value(json!({
            "id": "a.b@1", "title": "测试", "reply": {},
            "request": {"type": "object", "properties": {
                "to": {"type": "string", "title": "给谁", "description": "给谁"},
                "note": {"type": "string", "title": "内容", "description": "内容", "unrecorded": true}}},
        }))
        .unwrap();
        let handed = |ours: bool, args: Value| Handed {
            from: "a".into(),
            agreed: Arc::new(Agreed {
                sha256: file.sha256(),
                file: file.clone(),
                ours,
                clash: false,
            }),
            args: Arc::new(args),
        };
        let all = json!({"note": "机密", "to": "乙"});
        let shown = handed(true, all.clone()).shown(&all);
        let names: Vec<_> = shown.fields.iter().map(|f| &*f.name).collect();
        assert_eq!(names, ["to", "note"], "照约定的先后");
        let kept = handed(true, all.clone()).kept().unwrap();
        assert!(!json!(kept).to_string().contains("机密"));
        assert_eq!(kept.fields[0].text.as_deref(), Some("乙"));
        // 应用自己定的不能瞒；没有要换的不用换
        assert_eq!(handed(false, all).kept(), None);
        assert_eq!(handed(true, json!({"to": "乙"})).kept(), None);

        let long = json!({"note": "长".repeat(MAX_SHOWN)});
        let shown = handed(true, long.clone()).shown(&long);
        assert!(shown.too_long.unwrap() > MAX_SHOWN && shown.fields.is_empty());
    }
}
