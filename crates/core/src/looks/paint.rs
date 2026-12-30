//! 由外观里的几种颜色，算出浅色、深色时各处实际用的，保证字看得清。
//! 前端只把结果填进 CSS 变量，不自己算。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Effects, Look, Material, Mode,
    color::{BLACK, Color, Lch, WHITE},
};

/// 文字和底色至少要有的对比度（WCAG AA）。
pub const ENOUGH: f64 = 4.5;

/// 一种深浅下的颜色。没有的不用改，照 `app.css` 的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Tones {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground: Option<Ground>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<Accent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub glow: Vec<Color>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Ground {
    pub bg: Color,
    /// 卡片
    pub surface: Color,
    /// 凹下去的底，如代码
    pub sunken: Color,
    pub line: Color,
    pub line_strong: Color,
    /// 正文和次要的字，带一点底色的色调
    pub ink: Color,
    pub muted: Color,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Accent {
    pub accent: Color,
    /// 主题色上面的字
    pub ink: Color,
    /// 选中时的浅底
    pub soft: Color,
    /// 玻璃的底栏里，选中的那一项的字
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked: Option<Color>,
    /// 同上，图标
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_icon: Option<Color>,
}

/// 实际用的颜色，和为了看得清调了什么。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Paint {
    pub light: Tones,
    pub dark: Tones,
    /// 调过的，写给用户看
    pub adjusted: Vec<String>,
}

/// `app.css` 里这种深浅的颜色，由测试核对。
struct Base {
    dark: bool,
    bg: Color,
    surface: Color,
    sunken: Color,
    /// 直接写在底色上的字，都要看得清
    inks: [Color; 5],
    accent: Color,
    glow: [Color; 3],
}

const LIGHT: Base = Base {
    dark: false,
    bg: Color([0xf5, 0xf6, 0xf7]),
    surface: WHITE,
    sunken: Color([0xee, 0xf0, 0xf2]),
    // ink、muted、bad、warn、good
    inks: [
        Color([0x13, 0x14, 0x16]),
        Color([0x5f, 0x63, 0x6b]),
        Color([0xb0, 0x27, 0x1d]),
        Color([0x7a, 0x51, 0x00]),
        Color([0x0f, 0x6e, 0x53]),
    ],
    accent: Color([0x4f, 0x3f, 0xc4]),
    glow: [
        Color([0xcd, 0xc6, 0xff]),
        Color([0xc4, 0xd8, 0xff]),
        Color([0xff, 0xd6, 0xe4]),
    ],
};
const DARK: Base = Base {
    dark: true,
    bg: Color([0x0c, 0x0d, 0x0f]),
    surface: Color([0x17, 0x18, 0x1b]),
    sunken: Color([0x21, 0x23, 0x27]),
    inks: [
        Color([0xf1, 0xf2, 0xf4]),
        Color([0x9b, 0xa0, 0xa8]),
        Color([0xff, 0x9c, 0x8d]),
        Color([0xef, 0xc5, 0x67]),
        Color([0x5f, 0xd0, 0xa5]),
    ],
    accent: Color([0xb3, 0xa6, 0xff]),
    glow: [
        Color([0x2e, 0x25, 0x78]),
        Color([0x1b, 0x3a, 0x78]),
        Color([0x4d, 0x1d, 0x4c]),
    ],
};

/// 背景光最亮的地方盖在底色上的不透明度，同 `effects.css` 的 `--glow`（有测试）。
fn lit(effects: Effects) -> f64 {
    match effects {
        Effects::Strong => 0.85,
        Effects::Off | Effects::Soft => 0.5,
    }
}

/// 图标和底色至少要有的对比度（WCAG 的图形）。
const ICON_ENOUGH: f64 = 3.0;

/// 一片玻璃：后面的颜色先提鲜艳、改明暗，再盖一层底色。数和 `effects.css` 的“材质是玻璃”一样（有测试）。
struct Glass {
    /// 盖的底色有多实
    hold: f64,
    /// 依次：`brightness`、`contrast`、`brightness`
    tone: [f64; 3],
}

impl Glass {
    /// `hold`：照官方时、更透时各少多少；`cap`：深色时最亮到哪里。
    fn new(dark: bool, clear: u8, [to, past]: [f64; 2], cap: f64) -> Self {
        let clear = f64::from(clear) / 50.0;
        let more = (clear - 1.0).max(0.0);
        let hold = 1.0 - to * clear.min(1.0) - past * more;
        let steep = 2.333 - 0.333 * more;
        let tone = match dark {
            true => {
                let last = (cap - 0.152 * hold) / (1.0 - hold).max(0.001);
                [1.4 + 0.3 * more, 1.0, last.min(1.0)]
            }
            false => [0.5 + 0.5 / steep, steep, 1.0],
        };
        Self { hold, tone }
    }

    /// 底栏、顶上的圆按钮、菜单。
    fn small(dark: bool, clear: u8) -> Self {
        match dark {
            true => Self::new(dark, clear, [0.33, 0.27], 0.38),
            false => Self::new(dark, clear, [0.28, 0.15], 1.0),
        }
    }

    fn over(&self, behind: Color, pane: Color) -> Color {
        let [r, g, b] = behind.0.map(|x| f64::from(x) / 255.0);
        let gray = 0.213 * r + 0.715 * g + 0.072 * b;
        let [first, contrast, last] = self.tone;
        let seen = [r, g, b]
            .map(|x| (gray + (x - gray) * 1.5).clamp(0.0, 1.0))
            .map(|x| (x * first).clamp(0.0, 1.0))
            .map(|x| ((x - 0.5) * contrast + 0.5).clamp(0.0, 1.0))
            .map(|x| ((x * last).clamp(0.0, 1.0) * 255.0).round() as u8);
        Color(seen).under(pane, self.hold)
    }
}

/// 底栏后面可能有的颜色：红绿蓝各取六档。
fn behind() -> impl Iterator<Item = Color> {
    let steps = || (0..=255).step_by(51);
    steps().flat_map(move |r| steps().flat_map(move |g| steps().map(move |b| Color([r, g, b]))))
}

fn readable(on: Color, inks: &[Color]) -> bool {
    inks.iter().all(|i| i.contrast(on) >= ENOUGH)
}

/// 差得看得出来才说。
fn differs(a: Color, b: Color) -> bool {
    let (a, b) = (a.lch(), b.lch());
    let (dx, dy) = (
        a.c * a.h.cos() - b.c * b.h.cos(),
        a.c * a.h.sin() - b.c * b.h.sin(),
    );
    (a.l - b.l).hypot(dx.hypot(dy)) > 0.03
}

impl Base {
    /// 用户的底色在这种深浅下变成什么：色调不变，明暗收到这种深浅的范围里。
    fn ground(&self, wanted: Color) -> Ground {
        let w = wanted.lch();
        let at = |l: f64, c: f64| Lch { l, c, h: w.h };
        // 越往这个方向，字越清楚
        let lighter = !self.dark;
        let (l, c) = match self.dark {
            true => (w.l.clamp(0.08, 0.25), w.c.min(0.05)),
            false => (w.l.clamp(0.93, 1.0), w.c.min(0.06)),
        };
        // 要看清再决定的页面、对话框只换底色，链接还是默认的主题色
        let ok = |x: Color| readable(x, &self.inks) && self.accent.contrast(x) >= ENOUGH;
        let sunken = |l: f64| match self.dark {
            true => l + 0.075,
            false => l - 0.02,
        };
        // 凹下去的底最不清楚，它看得清别的就都看得清
        let mut l = l;
        while !ok(at(sunken(l), c).color()) && (0.02..0.99).contains(&l) {
            l += if lighter { 0.005 } else { -0.005 };
        }
        let sunken = at(sunken(l), c).color();
        let (bg, surface, line, strong) = match self.dark {
            true => (
                at(l, c),
                at(l + 0.04, c),
                at(l + 0.14, c),
                at(l + 0.36, c.min(0.03)),
            ),
            false => (
                at(l, c),
                at((l + 0.02).min(1.0), c * 0.35),
                at(l - 0.09, c),
                at(l - 0.33, c.min(0.03)),
            ),
        };
        Ground {
            ink: self.tinted(self.inks[0], 0.03, w, sunken),
            muted: self.tinted(self.inks[1], 0.045, w, sunken),
            bg: bg.color(),
            surface: surface.color(),
            sunken,
            line: line.color(),
            line_strong: strong.color(),
        }
    }

    /// 带一点 `hue` 的色调的字，在 `on` 上不比原来的差。
    fn tinted(&self, of: Color, c: f64, hue: Lch, on: Color) -> Color {
        let same = of.contrast(on).max(ENOUGH);
        let from = Lch {
            l: of.lch().l,
            c: hue.c.min(c),
            h: hue.h,
        };
        from.until(self.dark, |x| x.contrast(on) >= same)
    }

    /// 色块分层时的底：从主题色来，只留一点颜色。
    fn tonal(&self, accent: Color) -> Ground {
        let w = accent.lch();
        let from = Lch {
            l: if self.dark { 0.17 } else { 0.935 },
            c: (w.c * 0.2).min(0.02),
            h: w.h,
        };
        let ground = self.ground(from.color());
        let surface = Lch {
            l: if self.dark { 0.235 } else { 0.985 },
            c: from.c * 0.5,
            h: w.h,
        };
        // 没有影子，深色时卡片里的按钮、输入框全靠比卡片亮来分
        let sunken = match self.dark {
            true => Lch { l: 0.3, ..from }.color(),
            false => ground.sunken,
        };
        Ground {
            surface: surface.color(),
            sunken,
            ink: self.tinted(self.inks[0], 0.03, w, sunken),
            muted: self.tinted(self.inks[1], 0.045, w, sunken),
            ..ground
        }
    }

    fn accent(&self, wanted: Color, ground: Option<&Ground>, material: Material) -> Accent {
        let w = wanted.lch();
        // 色块分层时按钮、选中的都靠这块底，要看得出
        let (l, c) = match (material == Material::Tonal, self.dark) {
            (true, true) => (0.34, 0.07),
            (true, false) => (0.9, 0.06),
            (false, true) => (0.32, 0.06),
            (false, false) => (0.94, 0.035),
        };
        let (ink, muted) = ground.map_or((self.inks[0], self.inks[1]), |g| (g.ink, g.muted));
        let soft = Lch {
            l,
            c: w.c.min(c),
            h: w.h,
        }
        .until(!self.dark, |c| readable(c, &[ink, muted]));
        let on = match ground {
            Some(g) => [g.bg, g.surface, g.sunken, soft],
            None => [self.bg, self.surface, self.sunken, soft],
        };
        // 深色时从反过来的明暗找起：深的变浅的，黑的变白的
        let from = Lch {
            l: if self.dark { w.l.max(1.0 - w.l) } else { w.l },
            ..w
        };
        let accent = from.until(self.dark, |c| on.iter().all(|b| b.contrast(c) >= ENOUGH));
        // 白和近黑总有一个够清楚
        let ink = [WHITE, Color([0x10, 0x14, 0x12]), BLACK]
            .into_iter()
            .find(|i| i.contrast(accent) >= ENOUGH)
            .unwrap_or(WHITE);
        Accent {
            accent,
            ink,
            soft,
            picked: None,
            picked_icon: None,
        }
    }

    /// 玻璃上盖的底色：比卡片往字的颜色靠一点，放在卡片上才看得出。
    fn pane(&self, ground: Option<&Ground>) -> Color {
        let (surface, ink) = ground.map_or((self.surface, self.inks[0]), |g| (g.surface, g.ink));
        surface.under(ink, if self.dark { 0.07 } else { 0.05 })
    }

    /// 玻璃的底栏，后面是 `behind` 时是什么颜色；和选中的那格是什么颜色。
    fn bar(&self, ground: Option<&Ground>, clear: u8, behind: Color) -> [Color; 2] {
        let bar = Glass::small(self.dark, clear).over(behind, self.pane(ground));
        let gray = if self.dark { 82.0 } else { 41.0 };
        [bar, bar.under(Color([120, 120, 128]), gray / 255.0)]
    }

    /// 底栏里选中的字和图标：色调和主题色一样，只调明暗，后面不管什么颜色都刚好够清楚。
    fn pick(&self, accent: &mut Accent, ground: Option<&Ground>, clear: u8) {
        let cells = behind().map(|b| self.bar(ground, clear, b)[1]);
        // 离字最近的那种明暗够了，别的就都够
        let worst = cells.min_by(|a, b| {
            let far = |c: &Color| c.contrast(if self.dark { WHITE } else { BLACK });
            far(a).total_cmp(&far(b))
        });
        let worst = worst.expect("有很多种");
        let to = |enough| {
            let from = accent.accent;
            if from.contrast(worst) >= enough {
                return from;
            }
            from.lch().until(self.dark, |c| c.contrast(worst) >= enough)
        };
        (accent.picked, accent.picked_icon) = (Some(to(ENOUGH)), Some(to(ICON_ENOUGH)));
    }

    /// 直接写在底色上的字。
    fn inks(&self, ground: Option<&Ground>, accent: Option<&Accent>) -> [Color; 6] {
        let [ink, muted, bad, warn, good] = self.inks;
        let (ink, muted) = ground.map_or((ink, muted), |g| (g.ink, g.muted));
        [
            ink,
            muted,
            bad,
            warn,
            good,
            accent.map_or(self.accent, |a| a.accent),
        ]
    }

    fn tones(&self, look: &Look) -> Tones {
        let tonal = look.material == Material::Tonal;
        let glass = look.material == Material::Glass;
        let accent = (look.accent).or_else(|| (tonal || glass).then_some(self.accent));
        let ground = match look.background {
            Some(c) => Some(self.ground(c)),
            None => accent.filter(|_| tonal).map(|c| self.tonal(c)),
        };
        let on = ground.as_ref();
        let mut accent = accent.map(|c| self.accent(c, on, look.material));
        if let Some(a) = accent.as_mut().filter(|_| glass) {
            self.pick(a, on, look.clear);
        }
        let inks = self.inks(on, accent.as_ref());
        let bg = on.map_or(self.bg, |g| g.bg);
        // 默认的光配换过的颜色，也要核对
        let glow: &[Color] = match &look.glow {
            Some(g) => g,
            None if ground.is_some() || accent.is_some() || look.effects == Effects::Strong => {
                &self.glow
            }
            None => &[],
        };
        let at = lit(look.effects);
        let glow = glow
            .iter()
            .map(|c| (c.lch()).until(!self.dark, |c| readable(bg.under(c, at), &inks)));
        Tones {
            glow: glow.collect(),
            accent,
            ground,
        }
    }
}

/// 用户填的颜色在看得到的深浅里都用不了，才说调成了什么：
/// 跟随系统时只填了一种，另一种本来就要换算。
fn adjusted(look: &Look, light: &Tones, dark: &Tones) -> Vec<String> {
    let shown: Vec<_> = [("浅色", light, Mode::Light), ("深色", dark, Mode::Dark)]
        .into_iter()
        .filter(|x| look.mode == Mode::System || look.mode == x.2)
        .collect();
    let mut out = vec![];
    let mut say = |what: &str, wanted: Color, why: &str, used: &dyn Fn(&Tones) -> Option<Color>| {
        let used: Vec<_> = (shown.iter())
            .filter_map(|(mode, t, _)| Some((mode, used(t)?)))
            .collect();
        if used.iter().all(|(_, c)| differs(wanted, *c)) {
            let used: Vec<_> = (used.iter())
                .map(|(mode, c)| format!("{mode}时用 {c}"))
                .collect();
            out.push(format!("{what} {wanted} {why}，{}", used.join("，")));
        }
    };
    if let Some(c) = look.background {
        say("底色", c, "上面的字会看不清", &|t| {
            t.ground.as_ref().map(|g| g.bg)
        });
    }
    if let Some(c) = look.accent {
        say("主题色", c, "在底色上看不清", &|t| {
            t.accent.as_ref().map(|a| a.accent)
        });
    }
    for (i, c) in look.glow.iter().flatten().enumerate() {
        say("背景光", *c, "会让字看不清", &|t| {
            t.glow.get(i).copied()
        });
    }
    out
}

pub fn paint(look: &Look) -> Paint {
    let (light, dark) = (LIGHT.tones(look), DARK.tones(look));
    Paint {
        adjusted: adjusted(look, &light, &dark),
        light,
        dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不管填什么颜色，字都看得清。
    #[test]
    fn everything_stays_readable() {
        let css = include_str!("../web/assets/looks.css");
        for text in [
            "--fill-3: light-dark(#7676801f, #7676803d)",
            "--button-ink: color-mix(in srgb, var(--accent) 65%, var(--ink))",
        ] {
            assert!(css.contains(text), "{text}");
        }
        let steps: Vec<u8> = (0..=255).step_by(51).collect();
        let mut all = vec![];
        for r in &steps {
            for g in &steps {
                for b in &steps {
                    all.push(Color([*r, *g, *b]));
                }
            }
        }
        for (i, c) in all.iter().enumerate() {
            let other = all[(i * 37 + 11) % all.len()];
            let look = Look {
                accent: Some(*c),
                material: Material::ALL[i % 3],
                background: (i % 2 == 0 || Material::ALL[i % 3] != Material::Tonal)
                    .then_some(other),
                glow: Some(vec![*c, other]),
                effects: Effects::ALL[i % 3],
                ..Look::default()
            };
            let p = paint(&look);
            for (base, t) in [(LIGHT, &p.light), (DARK, &p.dark)] {
                let (g, a) = (t.ground.as_ref().unwrap(), t.accent.as_ref().unwrap());
                let inks = base.inks(Some(g), Some(a));
                for on in [g.bg, g.surface, g.sunken] {
                    assert!(readable(on, &inks), "{look:?} {on} {t:?}");
                }
                assert!(a.soft.contrast(a.accent) >= ENOUGH, "{t:?}");
                assert!(readable(a.soft, &inks[..2]), "{t:?}");
                assert!(a.ink.contrast(a.accent) >= ENOUGH, "{t:?}");
                // 玻璃时普通按钮的字和灰底（`looks.css`）
                let word = g.ink.under(a.accent, 0.65);
                let fill = if base.dark { 61.0 } else { 31.0 } / 255.0;
                let button = |on: Color| on.under(Color([118, 118, 128]), fill);
                for on in [g.bg, g.surface] {
                    let on = button(on);
                    assert!(word.contrast(on) >= ENOUGH, "{} {t:?}", word.contrast(on));
                }
                for light in &t.glow {
                    let on = g.bg.under(*light, lit(look.effects));
                    assert!(readable(on, &inks), "{look:?} {t:?}");
                    let on = button(on);
                    assert!(word.contrast(on) >= ENOUGH, "{} {t:?}", word.contrast(on));
                }
                assert_eq!(g.bg.lch().l < 0.5, base.dark, "{t:?}");
            }
        }
    }

    /// 代码的颜色写死在 `app.css` 里，不跟着外观变：在能选出来的每一种底色上，
    /// 和加减行、标出来的行、选中的行上，都要看得清。
    #[test]
    fn code_colors_are_readable_everywhere() {
        let css = include_str!("../web/assets/app.css");
        let pair = |name: &str| -> [Color; 2] {
            let start = format!("--{name}: light-dark(");
            let at = css.find(&start).unwrap_or_else(|| panic!("没有 {start}")) + start.len();
            let (pair, _) = css[at..].split_once(')').unwrap();
            let (a, b) = pair.split_once(", ").unwrap();
            [a, b].map(|c| Color::try_from(c.to_string()).unwrap())
        };
        let words = ["keyword", "string", "number", "comment", "name"];
        let inks = words.map(|w| pair(&format!("code-{w}")));
        let rows = ["add", "del", "warn-soft", "accent-soft", "sunken"].map(pair);
        let steps: Vec<u8> = (0..=255).step_by(51).collect();
        let all: Vec<Color> = (steps.iter())
            .flat_map(|r| steps.iter().map(move |g| (r, g)))
            .flat_map(|(r, g)| steps.iter().map(move |b| Color([*r, *g, *b])))
            .collect();
        for (i, base) in [LIGHT, DARK].into_iter().enumerate() {
            let inks = inks.map(|c| c[i]);
            let check = |on: Color, what: &str| {
                for (ink, word) in inks.iter().zip(words) {
                    let c = ink.contrast(on);
                    assert!(c >= ENOUGH, "{word} 在 {what} {on} 上只有 {c:.2}");
                }
            };
            for r in rows {
                check(r[i], "固定的底色");
            }
            for (n, c) in all.iter().enumerate() {
                let other = all[(n * 37 + 11) % all.len()];
                for material in Material::ALL {
                    let look = Look {
                        accent: Some(*c),
                        background: Some(other),
                        glow: Some(vec![*c]),
                        effects: Effects::Strong,
                        material: *material,
                        ..Look::default()
                    };
                    let t = base.tones(&look);
                    let (g, a) = (t.ground.unwrap(), t.accent.unwrap());
                    check(g.sunken, "代码的底色");
                    check(a.soft, "选中的行");
                    check(g.line, "指着的行");
                    // 应用界面里的代码块：直接画在光上，加一点文字色
                    let lit = g.bg.under(t.glow[0], lit(Effects::Strong));
                    check(lit.under(g.ink, 0.05), "应用界面");
                }
            }
        }
    }

    /// 玻璃（`effects.css` 的“材质是玻璃”）后面不管什么颜色，字也看得清；图标是图形，3:1 就够。
    #[test]
    fn glass_stays_readable_over_anything() {
        let css = include_str!("../web/assets/effects.css");
        // 照着 `Glass` 里的数
        for text in [
            "--hold: calc(1 - (.28 + .05 * var(--dim)) * var(--to) - (.15 + .12 * var(--dim)) * var(--past)); --cap: .38;",
            "--steep: calc(2.333 - .333 * var(--past));",
            "saturate(150%) brightness(calc((1.4 + .3 * var(--past)) * var(--dim) + (1 - var(--dim)) * (.5 + .5 / var(--steep)))) contrast(calc(var(--dim) + (1 - var(--dim)) * var(--steep)))",
            "brightness(max(1 - var(--dim), min(1, (var(--cap) - .152 * var(--hold)) / max(1 - var(--hold), .001))))",
            "--hold: calc(1 - (.28 + .05 * var(--dim)) * var(--to) - (.02 + .13 * var(--dim)) * var(--past)); --cap: .32;",
            "--hold: calc(1 - (.11 + .14 * var(--dim)) * var(--to) - (.07 + .08 * var(--dim)) * var(--past)); --cap: .25;",
            "--muted: color-mix(in srgb, var(--muted-plain) 40%, var(--ink)); --bad: color-mix(in srgb, var(--bad-plain) 60%, var(--ink)); --warn: color-mix(in srgb, var(--warn-plain) 70%, var(--ink));",
            "--pane-solid: light-dark(color-mix(in srgb, var(--surface) 95%, var(--ink)), color-mix(in srgb, var(--surface) 93%, var(--ink)))",
            "--pick: light-dark(#78788029, #78788052)",
        ] {
            assert!(css.contains(text), "{text}");
        }
        for (i, c) in behind().enumerate() {
            for clear in [0, 25, 50, 75, 100] {
                let look = Look {
                    accent: (i > 0).then_some(c),
                    background: (i % 3 == 0).then(|| behind().nth(i * 37 % 216).unwrap()),
                    material: Material::Glass,
                    clear,
                    ..Look::default()
                };
                let p = paint(&look);
                for (base, t) in [(LIGHT, &p.light), (DARK, &p.dark)] {
                    let (ground, a) = (t.ground.as_ref(), t.accent.as_ref().unwrap());
                    let ink = ground.map_or(base.inks[0], |g| g.ink);
                    let (word, icon) = (a.picked.unwrap(), a.picked_icon.unwrap());
                    for b in behind() {
                        let [bar, cell] = base.bar(ground, clear, b);
                        assert!(ink.contrast(bar) >= ENOUGH, "{look:?} {b}");
                        assert!(word.contrast(cell) >= ENOUGH, "{look:?} {b} {word}");
                        assert!(icon.contrast(cell) >= 3.0, "{look:?} {b} {icon}");
                    }
                }
            }
        }
        assert!(css.contains("calc(100% - 9% * var(--clear, 1))"));
        for base in [LIGHT, DARK] {
            let [ink, muted, bad, warn, good] = base.inks;
            let words = [
                ink,
                ink.under(muted, 0.4),
                ink.under(bad, 0.6),
                ink.under(warn, 0.7),
                ink.under(good, 0.7),
            ];
            for (clear, behind) in [0, 25, 50, 75, 100]
                .into_iter()
                .flat_map(|c| behind().map(move |b| (c, b)))
            {
                let (menu, sheet) = match base.dark {
                    true => ([0.33, 0.15], [0.25, 0.15]),
                    false => ([0.28, 0.02], [0.11, 0.07]),
                };
                for (hold, cap, inks) in [(menu, 0.32, &words[..3]), (sheet, 0.25, &words[..])] {
                    let on = Glass::new(base.dark, clear, hold, cap).over(behind, base.pane(None));
                    assert!(readable(on, inks), "{clear} {behind} {on} {cap}");
                }
            }
            // 直接写在光上的次要的字，深一些（`--muted-plain`）
            let muted = ink.under(muted, 0.7);
            for behind in [BLACK, WHITE] {
                assert!(readable(behind.under(base.bg, 0.82), &[ink, muted]));
            }
        }
    }

    /// 默认的颜色抄自 `app.css`，它们自己也要看得清。
    #[test]
    fn defaults_are_those_in_the_css() {
        let css = include_str!("../web/assets/app.css");
        let of = |name: &str| -> [Color; 2] {
            let start = format!("--{name}: light-dark(");
            let at = css.find(&start).unwrap_or_else(|| panic!("没有 {start}")) + start.len();
            let (pair, _) = css[at..].split_once(')').unwrap();
            let (a, b) = pair.split_once(", ").unwrap();
            [a, b].map(|c| Color::try_from(c.to_string()).unwrap())
        };
        for (i, base) in [LIGHT, DARK].into_iter().enumerate() {
            assert_eq!(of("bg")[i], base.bg);
            assert_eq!(of("surface")[i], base.surface);
            assert_eq!(of("sunken")[i], base.sunken);
            assert_eq!(of("accent")[i], base.accent);
            let inks = ["ink", "muted", "bad", "warn", "good"].map(|n| of(n)[i]);
            assert_eq!(inks, base.inks);
            let glow = ["glow-1", "glow-2", "glow-3"].map(|n| of(n)[i]);
            assert_eq!(glow, base.glow);
            for c in base.glow {
                let on = base.bg.under(c, lit(Effects::Soft));
                assert!(readable(on, &base.inks(None, None)), "{c}");
            }
        }
        let css = include_str!("../web/assets/effects.css");
        for line in [
            ":root { --glow: .5; }",
            ":root[data-effects=\"strong\"] { --glow: .85; }",
        ] {
            assert!(css.contains(line), "和 lit 不同：{line}");
        }
    }

    /// 不管底色是什么，批准、拒绝、危险的按钮和各种提醒看得清，它们自己的颜色不用变。
    #[test]
    fn decisions_stay_clear_on_any_ground() {
        let css = include_str!("../web/assets/app.css");
        let of = |name: &str, i: usize| {
            let start = format!("--{name}: light-dark(");
            let at = css.find(&start).unwrap_or_else(|| panic!("没有 {start}")) + start.len();
            let (pair, _) = css[at..].split_once(')').unwrap();
            let (a, b) = pair.split_once(", ").unwrap();
            Color::try_from([a, b][i].to_string()).unwrap()
        };
        // 每个外观都要这样：不只在第二档里，应用界面上的危险按钮也是
        let still = ".attention, .risk, .trouble, .approve, .reject, .danger, .asking-who, #late, #offline {";
        assert_eq!(
            css.matches(still).count(),
            2,
            "这些的颜色在哪里都重新写成默认的"
        );
        let steps: Vec<u8> = (0..=255).step_by(17).collect();
        for (i, base) in [LIGHT, DARK].into_iter().enumerate() {
            let c = |name: &str| of(name, i);
            // 按钮、提醒自己带着底，字在上面
            for (ink, on) in [
                ("primary-ink", "primary"),
                ("ink", "sunken"),
                ("surface", "bad"),
                ("bad", "bad-soft"),
                ("ink", "bad-soft"),
                ("warn", "warn-soft"),
                ("ink", "warn-soft"),
                ("muted", "warn-soft"),
                ("muted", "bad-soft"),
                ("accent", "accent-soft"),
                ("good", "good-soft"),
            ] {
                assert!(c(ink).contrast(c(on)) >= ENOUGH, "{ink} 在 {on} 上");
            }
            assert!(c("reject-edge").contrast(c("sunken")) >= 3.0);
            for r in &steps {
                for g in &steps {
                    for b in &steps {
                        let t = base.ground(Color([*r, *g, *b]));
                        for on in [t.bg, t.surface, t.sunken] {
                            for ink in ["bad", "warn", "good", "accent"] {
                                assert!(c(ink).contrast(on) >= ENOUGH, "{ink} 在 {on} 上");
                            }
                            for edge in ["primary", "bad", "reject-edge"] {
                                assert!(c(edge).contrast(on) >= 3.0, "{edge} 在 {on} 旁边");
                            }
                            // 出错、普通的字也写在底上
                            assert!(readable(on, &[t.ink, t.muted]), "{on}");
                        }
                        // 第二档的页面也显示代码：分享、收到的、让模型修
                        for on in [t.bg, t.surface, t.sunken, t.line] {
                            for word in ["keyword", "string", "number", "comment", "name"] {
                                let c = c(&format!("code-{word}")).contrast(on);
                                assert!(c >= ENOUGH, "代码的 {word} 在 {on} 上只有 {c:.2}");
                            }
                        }
                        // 标出来的原文，底是固定的
                        for on in ["warn-soft", "add", "del", "accent-soft"] {
                            assert!(t.ink.contrast(c(on)) >= ENOUGH, "字在 {on} 上");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn says_what_it_changed() {
        let color = |s: &str| Color::try_from(s.to_string()).unwrap();
        let mut look = Look {
            mode: Mode::Light,
            accent: Some(color("#1d5c4a")),
            background: Some(color("#fbf4ec")),
            ..Look::default()
        };
        let p = paint(&look);
        assert_eq!(p.adjusted, [""; 0], "本来就看得清的不动");
        assert_eq!(p.light.accent.unwrap().accent, color("#1d5c4a"));
        look.accent = Some(color("#ffee00"));
        let p = paint(&look);
        assert!(p.adjusted[0].starts_with("主题色 #ffee00 在底色上看不清，浅色时用 #"));
        // 深色时本来就看得清
        look.mode = Mode::Dark;
        look.background = None;
        assert_eq!(paint(&look).adjusted, [""; 0]);
        assert_eq!(paint(&Look::default()), Paint::default());
    }
}
