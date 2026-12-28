//! 现成的几套。每套只改其中几项，固定哪些应用不动。

use super::{
    Density, Edge, Effects, IconStyle, Layout, Look, Mode, PresetLook, Section, color::Color,
    paint::paint,
};

struct Preset {
    title: &'static str,
    description: &'static str,
    change: fn(&mut Look),
}

fn color(rgb: u32) -> Color {
    Color([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}

/// 换一身颜色：之前的颜色都换掉。
fn colors(l: &mut Look, mode: Mode, accent: u32, background: u32, glow: &[u32]) {
    l.mode = mode;
    l.accent = Some(color(accent));
    l.background = Some(color(background));
    l.glow = Some(glow.iter().copied().map(color).collect());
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
                0xfbf1e6,
                &[0xffc48a, 0xffc4b4, 0xffe09a],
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
                0x05030f,
                &[0xb517ff, 0x00a0dc, 0xff2d92],
            );
            (l.effects, l.edge, l.icons) = (Effects::Strong, Edge::Glow, IconStyle::Color);
            (l.radius, l.layout) = (22, Layout::Cards);
        },
    },
    Preset {
        title: "黑白",
        description: "没有颜色和特效，方角，一行一个应用",
        change: |l| {
            colors(l, Mode::System, 0x000000, 0xffffff, &[]);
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
                0xf1f6fc,
                &[0xb3ddff, 0xced6ff, 0xa4efe6],
            );
            (l.effects, l.edge, l.icons) = (Effects::Soft, Edge::Plain, IconStyle::Color);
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
