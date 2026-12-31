//! 二维码：把一段文字编成黑白的格子。
//!
//! 怎么编交给 `qrcodegen`，这里定纠错的级别和最多多少字，再给两种画法：网页拿 [`Qr`] 画成 SVG
//! （`web/assets/qr.js`），终端用 [`Qr::terminal`] 的字符画。
//! 里面写的是什么由调用的地方管：别人扫了会照着做，要让用户看得到内容。

use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 最多多少字节。再多格子太密，隔着屏幕扫不出来。
pub const MAX_BYTES: usize = 1000;
/// 四边要留白几格：规范要求的，少了有的扫不出。
const QUIET: i32 = 4;
/// 到这么大为止用高一级的纠错；字再多就先让格子大一些，更好扫。
const ROOMY: u8 = 10;

/// 黑白的格子，不含四边的留白。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Qr {
    /// 一边几格
    pub size: usize,
    /// 从左到右、从上到下，1 是黑的，0 是白的
    pub cells: String,
}

impl Qr {
    /// 编一段文字，按 UTF-8。空的、太长的编不了，返回给用户看的原因。
    pub fn new(text: &str) -> Result<Self, String> {
        if text.is_empty() {
            return Err("二维码里没有内容".into());
        }
        if text.len() > MAX_BYTES {
            return Err(format!(
                "内容有 {} 字节，二维码最多 {MAX_BYTES} 字节（汉字一个算 3 字节）",
                text.len()
            ));
        }
        let parts = QrSegment::make_segments(text);
        let code = |level, most| {
            let most = Version::new(most);
            QrCode::encode_segments_advanced(&parts, level, Version::MIN, most, None, true)
        };
        let code = code(QrCodeEcc::Medium, ROOMY)
            .or_else(|_| code(QrCodeEcc::Low, Version::MAX.value()))
            .map_err(|_| "内容太长，编不成二维码")?;
        let n = code.size();
        let cells = (0..n * n).map(|i| {
            if code.get_module(i % n, i / n) {
                '1'
            } else {
                '0'
            }
        });
        Ok(Self {
            size: n as usize,
            cells: cells.collect(),
        })
    }

    /// 第几列、第几行是不是黑的；外面都是白的。
    fn dark(&self, x: i32, y: i32) -> bool {
        let n = self.size as i32;
        (0..n).contains(&x)
            && (0..n).contains(&y)
            && self.cells.as_bytes().get((y * n + x) as usize) == Some(&b'1')
    }

    /// 在终端里画：一个字符是上下两格，四边带着留白，每行以换行结尾。
    ///
    /// `color`：指定黑白两种颜色，终端是深是浅都扫得出。没有颜色时用终端自己的字色画白的格子，
    /// 只有深色的终端扫得出，调用的地方要另外给出文字。
    pub fn terminal(&self, color: bool) -> String {
        let n = self.size as i32;
        let mut out = String::new();
        for y in (-QUIET..n + QUIET).step_by(2) {
            let mut last = None;
            for x in -QUIET..n + QUIET {
                let two = (self.dark(x, y), self.dark(x, y + 1));
                if !color {
                    out.push(match two {
                        (false, false) => '█',
                        (false, true) => '▀',
                        (true, false) => '▄',
                        (true, true) => ' ',
                    });
                    continue;
                }
                if last.replace(two) != Some(two) {
                    // 256 色里固定的黑和白，不跟着终端的配色变
                    let of = |dark| if dark { 16 } else { 231 };
                    out += &format!("\x1b[38;5;{};48;5;{}m", of(two.0), of(two.1));
                }
                out.push('▀');
            }
            out += if color { "\x1b[0m\n" } else { "\n" };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真的解一遍：`dark` 说一个像素是不是黑的。
    fn read(side: usize, dark: impl Fn(usize, usize) -> bool) -> String {
        let shade = |x, y| if dark(x, y) { 0 } else { 255 };
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(side, side, shade);
        let found = image.detect_grids();
        assert_eq!(found.len(), 1, "认出了 {} 个", found.len());
        found[0].decode().unwrap().1
    }

    /// 一格画成几个像素。
    const DOT: usize = 4;

    fn samples() -> Vec<String> {
        vec![
            "https://example.com/a?b=1&c=%E4%BD%A0".into(),
            "WIFI:T:WPA;S:家里的\\;网络;P:p@ss\\:\"word\\\\;;".into(),
            "BEGIN:VCARD\nVERSION:3.0\nFN:王小明\nTEL:+86 138 0013 8000\nEND:VCARD".into(),
            "01234567890123456789".into(),
            "WISHLEDGER:PAIR:8F3A-22C1".into(),
            "a".into(),
            // 最长的：全是汉字，和全是不重复的字母数字
            "愿".repeat(MAX_BYTES / 3),
            (0..MAX_BYTES)
                .map(|i| char::from(b'a' + (i * 7 % 26) as u8))
                .collect(),
        ]
    }

    #[test]
    fn what_is_drawn_can_be_read_back() {
        for text in samples() {
            let q = Qr::new(&text).unwrap();
            assert_eq!(q.cells.len(), q.size * q.size);
            let side = (q.size + 2 * QUIET as usize) * DOT;
            let at = |i: usize| (i / DOT) as i32 - QUIET;
            assert_eq!(read(side, |x, y| q.dark(at(x), at(y))), text);
        }
    }

    /// 像终端那样照字符和颜色画出来，再解。
    #[test]
    fn a_terminal_shows_the_same() {
        let rgb = |n: &str| match n {
            "16" => true,
            "231" => false,
            n => panic!("没见过的颜色 {n}"),
        };
        for text in samples() {
            let q = Qr::new(&text).unwrap();
            for color in [true, false] {
                let mut rows: Vec<Vec<bool>> = vec![];
                for line in q.terminal(color).lines() {
                    let (mut upper, mut lower) = (vec![], vec![]);
                    let mut colors = None;
                    let mut rest = line;
                    while let Some(c) = rest.chars().next() {
                        if let Some(code) = rest.strip_prefix("\x1b[") {
                            let (code, after) = code.split_once('m').unwrap();
                            rest = after;
                            colors = match code.split(';').collect::<Vec<_>>()[..] {
                                ["0"] => None,
                                ["38", "5", ink, "48", "5", back] => Some((rgb(ink), rgb(back))),
                                _ => panic!("看不懂 {code}"),
                            };
                            continue;
                        }
                        rest = &rest[c.len_utf8()..];
                        // 没有颜色时，字是白的，底是黑的
                        let (ink, back) = colors.unwrap_or((false, true));
                        assert_eq!(colors.is_some(), color);
                        let (a, b) = match c {
                            '█' => (ink, ink),
                            '▀' => (ink, back),
                            '▄' => (back, ink),
                            ' ' => (back, back),
                            c => panic!("没见过的字 {c}"),
                        };
                        upper.push(a);
                        lower.push(b);
                    }
                    assert_eq!(colors, None, "一行画完要换回原来的颜色");
                    rows.extend([upper, lower]);
                }
                let wide = q.size + 2 * QUIET as usize;
                assert!(rows.iter().all(|r| r.len() == wide));
                let dark = |x: usize, y: usize| rows.get(y / DOT).is_some_and(|r| r[x / DOT]);
                assert_eq!(read(wide * DOT, dark), text, "颜色：{color}");
            }
        }
    }

    #[test]
    fn says_why_it_cannot() {
        assert!(Qr::new("").unwrap_err().contains("没有内容"));
        let long = Qr::new(&"愿".repeat(334)).unwrap_err();
        assert!(
            long.contains("1002 字节") && long.contains("最多 1000"),
            "{long}"
        );
    }

    /// 平常的内容格子不密：Wi-Fi、网址在手机上也看得清一格一格的。
    #[test]
    fn short_ones_stay_coarse() {
        for (text, most) in [
            ("https://example.com/hello", 29),
            ("WIFI:T:WPA;S:Home;P:correct horse;;", 33),
        ] {
            assert!(Qr::new(text).unwrap().size <= most, "{text}");
        }
        assert!(Qr::new(&"a".repeat(MAX_BYTES)).unwrap().size <= 109);
    }
}
