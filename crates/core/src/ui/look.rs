//! 应用的样子：图标和颜色。只能从这里选，应用不能给图片。
//!
//! 图标的线条在前端的 `icons.js`，颜色在 `app.css` 的 `.hue-…`；名字要对得上，由测试核对。
//! 不收盾牌、锁、钥匙、警告、对勾和 wishledger 自己的标志：它们会让人以为是系统在说话。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! names {
    ($(#[$doc:meta])* $name:ident { $($v:ident)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($v),* }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$v),*];
        }
    };
}

names! {
    /// 图标，选最像应用用途的
    Icon {
        Wallet Coins Chart Calculator Cart Tag Receipt
        Checklist Note Book Calendar Clock Hourglass Bell Repeat
        File Folder Download Box Image Camera Music Video Mic
        Globe News Mail Chat Link Search Translate Code Terminal
        Home Car Plane Pin Sun Rain Drop Leaf Paw
        Food Cup Heart Pill Sport Moon Scale
        Person People Gift Star Game Bulb Wrench Briefcase School
        Baby Bottle Meal Bath Bed Syringe Tooth Run Bike Bus Plant Smile Clothes Backpack
        Blocks Circles Diamond Hexagon Waves Petals
    }
}

names! {
    /// 图标的颜色
    Color { Red Orange Amber Green Teal Blue Indigo Purple Pink Brown Gray }
}

/// 没有选图标时用的：只是形状，不说明用途。
const SHAPES: [Icon; 6] = [
    Icon::Blocks,
    Icon::Circles,
    Icon::Diamond,
    Icon::Hexagon,
    Icon::Waves,
    Icon::Petals,
];

/// 清单里没有写的，按应用 ID 固定配一个：同一个应用在哪里、什么时候看都一样。
pub fn look(app: &str, icon: Option<Icon>, color: Option<Color>) -> (Icon, Color) {
    // FNV-1a
    let hash = app.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    let pick = |n: u32, len: usize| (n as usize) % len;
    (
        icon.unwrap_or(SHAPES[pick(hash >> 16, SHAPES.len())]),
        // 灰色看着像停用了，不自动配
        color.unwrap_or(Color::ALL[pick(hash & 0xffff, Color::ALL.len() - 1)]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(v: impl Serialize) -> String {
        serde_json::to_value(v).unwrap().as_str().unwrap().into()
    }

    /// 前端画得出每一个，也没有多出来的。
    #[test]
    fn the_page_knows_every_icon_and_color() {
        let js = include_str!("../web/assets/icons.js");
        let (_, rest) = js.split_once("export const appIcons = {").unwrap();
        let (list, _) = rest.split_once("\n};").unwrap();
        let drawn: Vec<_> = list
            .lines()
            .filter_map(|l| l.strip_prefix("  ")?.split_once(": "))
            .map(|(n, _)| n)
            .collect();
        let want: Vec<_> = Icon::ALL.iter().map(name).collect();
        assert_eq!(drawn, want);

        let css = include_str!("../web/assets/app.css");
        let hues: Vec<_> = css
            .lines()
            .filter_map(|l| l.trim().strip_prefix(".hue-")?.split_once(' '))
            .map(|(n, _)| n)
            .collect();
        let want: Vec<_> = Color::ALL.iter().map(name).collect();
        assert_eq!(hues, want);
    }

    /// 应用的主要按钮用它自己的颜色做底，上面的字（`--on-hue`）要够 4.5:1，深浅都算。
    #[test]
    fn text_on_an_apps_color_is_readable() {
        let css = include_str!("../web/assets/app.css");
        assert!(css.contains("--on-hue: light-dark(#fff, #101312)"));
        assert!(
            css.contains("--hue: light-dark(var(--own), color-mix(in srgb, var(--own) 60%, #fff))")
        );
        let rgb = |hex: &str| {
            [0, 2, 4].map(|i| f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()))
        };
        let light = |c: [f64; 3]| {
            let [r, g, b] = c.map(|x| {
                let x = x / 255.0;
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let owns: Vec<_> = css
            .lines()
            .filter_map(|l| l.strip_prefix(".hue-")?.split_once("--own: #"))
            .map(|(_, rest)| rgb(&rest[..6]))
            .collect();
        assert_eq!(owns.len(), Color::ALL.len());
        for own in owns {
            let white = 1.05 / (light(own) + 0.05);
            let dark = own.map(|x| x * 0.6 + 255.0 * 0.4);
            let black = (light(dark) + 0.05) / (light(rgb("101312")) + 0.05);
            assert!(
                white >= 4.5 && black >= 4.5,
                "{own:?}：{white:.2}、{black:.2}"
            );
        }
    }

    #[test]
    fn an_app_without_a_look_always_gets_the_same_one() {
        let a = look("tidy-downloads", None, None);
        assert_eq!(a, look("tidy-downloads", None, None));
        assert!(SHAPES.contains(&a.0) && a.1 != Color::Gray);
        assert_eq!(
            look("x", Some(Icon::Wallet), Some(Color::Gray)),
            (Icon::Wallet, Color::Gray)
        );
    }
}
