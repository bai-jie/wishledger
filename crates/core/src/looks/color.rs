//! 颜色：只有 `#rrggbb` 一种写法；调明暗在 OKLab 里做，色调看上去不变。

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

/// 一种颜色。读的时候只认 `#rrggbb`，所以写回去的一定也是，里面藏不了别的。
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub [u8; 3]);

impl TryFrom<String> for Color {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        let bad = || "颜色要写成 #rrggbb".to_string();
        let hex = s.strip_prefix('#').ok_or_else(bad)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let n = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
        Ok(Self([(n >> 16) as u8, (n >> 8) as u8, n as u8]))
    }
}

impl From<Color> for String {
    fn from(c: Color) -> Self {
        c.to_string()
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl std::fmt::Debug for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

impl JsonSchema for Color {
    fn schema_name() -> Cow<'static, str> {
        "Color".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "pattern": "^#[0-9a-fA-F]{6}$"})
    }
}

pub const WHITE: Color = Color([255; 3]);
pub const BLACK: Color = Color([0; 3]);

fn linear(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    match c <= 0.04045 {
        true => c / 12.92,
        false => ((c + 0.055) / 1.055).powf(2.4),
    }
}

fn encoded(c: f64) -> f64 {
    match c <= 0.003_130_8 {
        true => c * 12.92,
        false => 1.055 * c.powf(1.0 / 2.4) - 0.055,
    }
}

/// 明暗 0～1、浓淡、色调（弧度）。
#[derive(Debug, Clone, Copy)]
pub struct Lch {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

impl Color {
    /// 相对亮度（WCAG）。
    fn luminance(self) -> f64 {
        let [r, g, b] = self.0.map(linear);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// 对比度，1～21（WCAG）。
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// 上面盖一层 `top`，不透明度 `alpha`。
    pub fn under(self, top: Self, alpha: f64) -> Self {
        let mix = |i: usize| {
            let (a, b) = (f64::from(self.0[i]), f64::from(top.0[i]));
            (a + (b - a) * alpha).round() as u8
        };
        Self([mix(0), mix(1), mix(2)])
    }

    pub fn lch(self) -> Lch {
        let [r, g, b] = self.0.map(linear);
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_994_9 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        let a = 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s;
        let bb = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s;
        Lch {
            l: 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
            c: a.hypot(bb),
            h: bb.atan2(a),
        }
    }
}

impl Lch {
    /// 屏幕显示不出的就一点点变淡，明暗和色调不变。
    pub fn color(self) -> Color {
        let l = self.l.clamp(0.0, 1.0);
        let mut c = self.c.max(0.0);
        loop {
            let (a, b) = (c * self.h.cos(), c * self.h.sin());
            let x = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
            let y = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
            let z = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
            let rgb = [
                4.076_741_662_1 * x - 3.307_711_591_3 * y + 0.230_969_929_2 * z,
                -1.268_438_004_6 * x + 2.609_757_401_1 * y - 0.341_319_396_5 * z,
                -0.004_196_086_3 * x - 0.703_418_614_7 * y + 1.707_614_700_9 * z,
            ];
            if c < 0.002 || rgb.iter().all(|v| (-0.0005..=1.0005).contains(v)) {
                let byte = |v: f64| (encoded(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
                return Color(rgb.map(byte));
            }
            c *= 0.97;
        }
    }

    /// 一点点调亮（或调暗），直到 `ok`；到头了也不行就用到头的那个。
    pub fn until(mut self, lighter: bool, ok: impl Fn(Color) -> bool) -> Color {
        loop {
            let c = self.color();
            if ok(c) {
                return c;
            }
            self.l += if lighter { 0.01 } else { -0.01 };
            if !(0.0..=1.0).contains(&self.l) {
                return if lighter { WHITE } else { BLACK };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(s: &str) -> Color {
        Color::try_from(s.to_string()).unwrap()
    }

    #[test]
    fn only_six_digits() {
        assert_eq!(color("#Ff8000").to_string(), "#ff8000");
        for bad in [
            "",
            "red",
            "#fff",
            "ff8000",
            "#ff80000",
            "#+f8000",
            "#ff8000;",
            "#中文",
            "url(#ff8000)",
        ] {
            assert!(Color::try_from(bad.to_string()).is_err(), "{bad}");
        }
    }

    #[test]
    fn there_and_back() {
        for r in (0..=255).step_by(51) {
            for g in (0..=255).step_by(51) {
                for b in (0..=255).step_by(51) {
                    let c = Color([r, g, b]);
                    let d = c.lch().color();
                    let far = c.0.iter().zip(d.0).any(|(x, y)| x.abs_diff(y) > 1);
                    assert!(!far, "{c} {d}");
                }
            }
        }
    }

    #[test]
    fn contrast_as_defined() {
        assert!((WHITE.contrast(BLACK) - 21.0).abs() < 1e-9);
        assert!((color("#767676").contrast(WHITE) - 4.54).abs() < 0.01);
        assert_eq!(WHITE.under(BLACK, 0.5), Color([128; 3]));
    }
}
