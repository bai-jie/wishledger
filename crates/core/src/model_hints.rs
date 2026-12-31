//! 模型列表里哪些能写应用：帮不熟悉的人选。只写真的试过的，和从列表里算得出的；
//! 以后试过新的，加进 `TRIED` 就行。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::ListedModel;

/// 用真实的许愿试过的模型。
struct Tried {
    /// 列表里的名字，要完全一样：换一家服务，名字和价格都可能不同
    id: &'static str,
    works: bool,
    text: &'static str,
}

const TRIED: &[Tried] = &[Tried {
    id: "deepseek/deepseek-v4.1-flash",
    works: true,
    text: "2026 年 12 月 28 日试过二十多个需求，多数能写成。做一个应用约 0.001～0.008 美元，几十秒到四分钟",
}];

/// 许愿写一次大约发出去和写出多少词元，和一般至少要留多少地方；按实测的取整。
const WISH_INPUT: u64 = 15_000;
const WISH_OUTPUT: u64 = 10_000;
/// 写一次估计超过这么多就算贵：一次许愿最多写 4 次。单位是列表里的，一般是美元。
const EXPENSIVE: f64 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HintKind {
    /// 我们试过，能写应用
    Works,
    /// 我们试过，写不好
    Poor,
    /// 可能写不下
    Small,
    /// 比较贵
    Expensive,
}

/// 选模型时的提示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelHint {
    pub kind: HintKind,
    pub text: String,
}

pub fn of(m: &ListedModel) -> Vec<ModelHint> {
    let mut out = vec![];
    let mut add = |kind, text: String| out.push(ModelHint { kind, text });
    if let Some(t) = TRIED.iter().find(|t| t.id == m.id) {
        let kind = if t.works {
            HintKind::Works
        } else {
            HintKind::Poor
        };
        add(kind, t.text.into());
    }
    if let Some(n) = m.context.filter(|n| *n < WISH_INPUT + WISH_OUTPUT) {
        add(
            HintKind::Small,
            format!(
                "它一次最多处理 {n} 个词元，许愿写一次大约要 {} 个",
                WISH_INPUT + WISH_OUTPUT
            ),
        );
    } else if let Some(n) = m.max_output.filter(|n| *n < WISH_OUTPUT) {
        add(
            HintKind::Small,
            format!("它一次最多写 {n} 个词元，许愿写一次常要 {WISH_OUTPUT} 个左右"),
        );
    }
    let cost = m.price.map_or(0.0, |p| p.of(WISH_INPUT, WISH_OUTPUT));
    if cost >= EXPENSIVE {
        add(
            HintKind::Expensive,
            format!("按列表里的价格，许愿写一次约 {cost:.2}，写错了要再写几次"),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Price;

    fn model(id: &str, context: u64, max_output: u64, price: (f64, f64)) -> ListedModel {
        ListedModel {
            id: id.into(),
            name: None,
            params: None,
            efforts: None,
            price: Some(Price {
                input: price.0,
                output: price.1,
            }),
            context: Some(context),
            max_output: Some(max_output),
            images: None,
            hints: vec![],
            cached: None,
        }
    }

    #[test]
    fn hints_say_only_what_is_known() {
        let kinds = |m: &ListedModel| of(m).iter().map(|h| h.kind).collect::<Vec<_>>();
        let m = model(TRIED[0].id, 160_000, 32_000, (0.1, 0.4));
        assert_eq!(kinds(&m), [HintKind::Works]);
        // 名字像也不算试过
        let m = model("deepseek-v4.1-flash", 160_000, 32_000, (0.1, 0.4));
        assert_eq!(kinds(&m), []);
        let m = model("a", 8192, 4096, (15.0, 75.0));
        assert_eq!(kinds(&m), [HintKind::Small, HintKind::Expensive]);
        let m = model("a", 100_000, 4096, (0.0, 0.0));
        assert_eq!(kinds(&m), [HintKind::Small]);
        let m = ListedModel {
            price: None,
            context: None,
            max_output: None,
            ..m
        };
        assert_eq!(kinds(&m), []);
    }
}
