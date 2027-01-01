//! 现成的几套。每套只改其中几项，固定哪些应用不动。

use super::{
    Bar, Density, Edge, Effects, IconStyle, Layout, Lists, Look, Material, Mode, Motion,
    PresetLook, Press, Section, Selected, Titles, color::Color, paint::paint,
};

struct Preset {
    title: &'static str,
    description: &'static str,
    change: fn(&mut Look),
}

fn color(rgb: u32) -> Color {
    Color([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}

/// 换一身颜色：之前的颜色、材质和动作都换掉。
fn colors(l: &mut Look, mode: Mode, accent: u32, background: Option<u32>, glow: &[u32]) {
    let usual = Look::default();
    *l = Look {
        mode,
        accent: Some(color(accent)),
        background: background.map(color),
        glow: Some(glow.iter().copied().map(color).collect()),
        material: usual.material,
        clear: usual.clear,
        titles: usual.titles,
        lists: usual.lists,
        press: usual.press,
        motion: usual.motion,
        bar: usual.bar,
        selected: usual.selected,
        ..l.clone()
    };
}

const ALL: &[Preset] = &[
    Preset {
        title: "暖色大字",
        description: "米色的底，橙和粉的光，常用的放最上面",
        change: |l| {
            colors(
                l,
                Mode::System,
                0xb4501c,
                Some(0xfbf1e6),
                &[0xfed8b4, 0xfed5ca, 0xffe3a6],
            );
            (l.effects, l.edge, l.icons) = (Effects::Soft, Edge::Plain, IconStyle::Color);
            (l.font_size, l.radius) = (17, 26);
            l.sections.retain(|s| *s != Section::Pinned);
            l.sections.insert(0, Section::Pinned);
        },
    },
    Preset {
        title: "霓虹",
        description: "近黑的底，卡片的边发光，晚上用",
        change: |l| {
            colors(
                l,
                Mode::Dark,
                0xb98bff,
                Some(0x05030f),
                &[0x5d0187, 0x003c56, 0x70013b],
            );
            (l.effects, l.edge, l.icons) = (Effects::Strong, Edge::Glow, IconStyle::Color);
            (l.radius, l.layout) = (22, Layout::Cards);
        },
    },
    Preset {
        title: "黑白",
        description: "没有颜色和特效，方角，一行一个应用",
        change: |l| {
            colors(l, Mode::System, 0x000000, Some(0xffffff), &[]);
            (l.effects, l.edge, l.icons) = (Effects::Off, Edge::Plain, IconStyle::Mono);
            (l.radius, l.layout) = (4, Layout::Rows);
        },
    },
    Preset {
        title: "晴空",
        description: "冷白的底，蓝和青的光",
        change: |l| {
            colors(
                l,
                Mode::System,
                0x2563c4,
                Some(0xf1f6fc),
                &[0xb3ddff, 0xced6ff, 0xa4efe6],
            );
            (l.effects, l.edge, l.icons) = (Effects::Soft, Edge::Plain, IconStyle::Color);
        },
    },
    // 接近 iOS 27 的 Liquid Glass；依据在 docs/design/overview.md 的“现成的两套系统样子”
    Preset {
        title: "清透",
        description: "底栏和按钮像玻璃，标题大而粗，蓝色。接近苹果 Liquid Glass 的样子",
        change: |l| {
            colors(
                l,
                Mode::System,
                0x0068d0,
                None,
                &[0xc9deff, 0xc6ecf5, 0xd3f3e6],
            );
            (l.effects, l.edge, l.icons) = (Effects::Soft, Edge::Plain, IconStyle::Color);
            (l.material, l.clear, l.selected) = (Material::Glass, 50, Selected::Tint);
            (l.titles, l.press, l.radius) = (Titles::Large, Press::Glow, 26);
        },
    },
    // 接近 Material 3 Expressive；依据同上
    Preset {
        title: "柔彩",
        description: "从一种颜色调出整套，列表一行一块，按下会变形。接近 Material 3 Expressive 的样子",
        change: |l| {
            colors(l, Mode::System, 0x4c662b, None, &[]);
            (l.effects, l.edge, l.icons) = (Effects::Soft, Edge::Plain, IconStyle::Color);
            (l.material, l.lists, l.bar) = (Material::Tonal, Lists::Apart, Bar::Dock);
            (l.selected, l.press, l.motion) = (Selected::Pill, Press::Morph, Motion::Lively);
            (l.titles, l.radius) = (Titles::Large, 20);
        },
    },
    Preset {
        title: "大字",
        description: "只把字放大、排得松一些",
        change: |l| {
            (l.font_size, l.density) = (18, Density::Roomy);
        },
    },
    Preset {
        title: "紧凑",
        description: "一屏放得下更多",
        change: |l| {
            (l.font_size, l.density) = (14, Density::Compact);
        },
    },
];

/// 每一套放到 `now` 上是什么样。
pub(super) fn on(now: &Look) -> Vec<PresetLook> {
    (ALL.iter())
        .map(|p| {
            let mut look = now.clone();
            (p.change)(&mut look);
            PresetLook {
                title: p.title.into(),
                description: p.description.into(),
                paint: paint(&look),
                look,
            }
        })
        .collect()
}

/// `look` 正好是放到 `now` 上的哪一套。
pub(super) fn named(now: &Look, look: &Look) -> Option<String> {
    let mut all = on(now).into_iter();
    all.find(|p| p.look == *look).map(|p| p.title)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 现成的不该一上来就要调。
    #[test]
    fn presets_need_no_adjusting() {
        for p in on(&Look::default()) {
            p.look.check().unwrap();
            assert_eq!(p.paint.adjusted, [""; 0], "{}", p.title);
            assert_ne!(p.look, Look::default());
        }
    }
}
