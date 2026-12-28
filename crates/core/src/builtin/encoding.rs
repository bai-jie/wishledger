//! 应用读文件时，认出常见的旧编码并转成 UTF-8。认不准就报错，不给乱码。
//!
//! 先由 chardetng 猜，再核对：整个文件都解得通、没有控制字符、像那种语言的文字、
//! 字几乎都在常用区、换成别的编码解释不通。规则和阈值用维基百科条目试出来，见 `docs/decisions.md` D131。

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{BIG5, EUC_JP, EUC_KR, Encoding, GBK, SHIFT_JIS, UTF_8};

use crate::{
    capability::TextEncoding,
    types::{ErrorCode, RequestError, RequestResult},
};

/// 转成 UTF-8 后的上限。一般最多变成 1.5 倍，西文和半角假名可能更多。
const MAX_TEXT: usize = 2 << 20;
/// 自动认的几种，都是一个字占两个字节的东亚编码。单字节的（西文、俄文）怎样都解得通，分不清，不认。
const GUESSED: [TextEncoding; 5] = [
    TextEncoding::Gbk,
    TextEncoding::Big5,
    TextEncoding::ShiftJis,
    TextEncoding::EucJp,
    TextEncoding::EucKr,
];
/// 常用区的字至少占这么多，才算像这种编码的文字。
const COMMON: f64 = 0.9;
/// 不到这么多个字时，另一种编码也勉强说得通就算认不准。
const SHORT: usize = 12;
/// 勉强说得通：常用区的字占这么多。
const POSSIBLE: f64 = 0.6;
/// 核对常用区时最多看多少个字。
const SAMPLE: usize = 20_000;

fn unsupported(m: impl Into<String>) -> RequestError {
    RequestError::new(ErrorCode::Unsupported, m)
}

/// 转成 UTF-8，不带开头的 BOM。`wanted`：应用指定的编码，不写就自动认。
pub fn decode(b: &[u8], wanted: Option<TextEncoding>) -> RequestResult<(String, TextEncoding)> {
    if b.starts_with(b"%PDF-") {
        return Err(unsupported("是 PDF，不是文本文件"));
    }
    let marked = Encoding::for_bom(b).and_then(|(e, _)| TextEncoding::of(e));
    let (text, encoding) = match (marked, wanted) {
        (Some(m), Some(w)) if m != w => {
            return Err(unsupported(format!(
                "文件开头标明是 {}，不是 {}",
                m.title(),
                w.title()
            )));
        }
        (_, Some(e)) => {
            let t = strict(b, e)
                .ok_or_else(|| unsupported(format!("不是 {} 编码的文本", e.title())))?;
            (t, e)
        }
        (Some(e), None) => {
            let t = strict(b, e)
                .filter(|t| e == TextEncoding::Utf8 || !strange(t))
                .ok_or_else(|| unsupported(format!("文件开头标明是 {}，内容却不是", e.title())))?;
            (t, e)
        }
        (None, None) => match std::str::from_utf8(b) {
            Ok(t) => (t.to_string(), TextEncoding::Utf8),
            Err(_) if b.contains(&0) => {
                return Err(unsupported("不是文本文件，或是没有标明的 UTF-16"));
            }
            Err(_) => guess(b).ok_or_else(|| {
                unsupported(
                    "不是 UTF-8 文本文件，也认不准是哪种编码；是文本的话，另存为 UTF-8 就能读",
                )
            })?,
        },
    };
    if text.contains('\0') {
        return Err(unsupported("不是文本文件"));
    }
    if text.len() > MAX_TEXT {
        return Err(RequestError::new(
            ErrorCode::LimitExceeded,
            format!("转成 UTF-8 后超过 {} MB", MAX_TEXT >> 20),
        ));
    }
    Ok((text, encoding))
}

/// 整个解码，有一处不对就算不是。
fn strict(b: &[u8], e: TextEncoding) -> Option<String> {
    let t = e
        .codec()
        .decode_without_bom_handling_and_without_replacement(b)?;
    Some(t.strip_prefix('\u{feff}').unwrap_or(&t).to_string())
}

fn guess(b: &[u8]) -> Option<(String, TextEncoding)> {
    let mut d = EncodingDetector::new(Iso2022JpDetection::Deny);
    d.feed(b, true);
    let found = TextEncoding::of(d.guess(None, Utf8Detection::Deny))?;
    if !GUESSED.contains(&found) {
        return None;
    }
    let (text, common) = plausible(b, found)?;
    let count = foreign(&text).take(SHORT).count();
    if count < 2 || common < COMMON {
        return None;
    }
    let chinese = matches!(found, TextEncoding::Gbk | TextEncoding::Big5);
    let ambiguous = GUESSED.iter().any(|&other| {
        // 字多了以后猜错的只有把韩文、日文的 EUC 当成中文
        let least = match other {
            _ if other == found => return false,
            _ if count < SHORT => POSSIBLE,
            TextEncoding::EucKr | TextEncoding::EucJp if chinese => COMMON,
            _ => return false,
        };
        plausible(b, other).is_some_and(|(_, common)| common >= least)
    });
    (!ambiguous).then_some((text, found))
}

/// 按这种编码解得通、像那种语言的文字时，给出文字和其中常用区的字占多少。
fn plausible(b: &[u8], e: TextEncoding) -> Option<(String, f64)> {
    let text = strict(b, e)?;
    if strange(&text) {
        return None;
    }
    let (mut all, mut kana, mut hangul, mut common) = (0, 0, 0, 0);
    for c in foreign(&text).take(SAMPLE) {
        all += 1;
        kana += usize::from(('\u{3041}'..='\u{30ff}').contains(&c));
        hangul += usize::from(('\u{ac00}'..='\u{d7a3}').contains(&c));
        common += usize::from(is_common(c, e));
    }
    let fits = match e {
        TextEncoding::ShiftJis | TextEncoding::EucJp => kana * 10 >= all,
        TextEncoding::EucKr => hangul * 2 >= all,
        _ => kana * 2 < all,
    };
    (fits && all > 0).then_some((text, common as f64 / all as f64))
}

fn foreign(t: &str) -> impl Iterator<Item = char> {
    t.chars().filter(|c| !c.is_ascii())
}

/// 文本里不会有的：控制字符、没有规定是什么字的位置。
fn strange(t: &str) -> bool {
    t.chars().any(|c| {
        c.is_control() && !"\t\n\r\u{c}".contains(c) || ('\u{e000}'..='\u{f8ff}').contains(&c)
    })
}

/// 是不是这种编码里常用的那一区（标点、字母、一级汉字、常用谚文）。
fn is_common(c: char, e: TextEncoding) -> bool {
    let mut buffer = [0; 4];
    let c: &str = c.encode_utf8(&mut buffer);
    let bytes = |e: &'static Encoding| match e.encode(c) {
        (b, _, false) if b.len() == 2 => Some((b[0], b[1])),
        _ => None,
    };
    let Some((lead, trail)) = bytes(e.codec()) else {
        return false;
    };
    match e {
        // 用 GBK 存的繁体字不在 GB2312 里，看它在 Big5 里常不常用
        TextEncoding::Gbk => {
            trail >= 0xA1 && matches!(lead, 0xA1..=0xA9 | 0xB0..=0xD7)
                || bytes(BIG5).is_some_and(|(lead, _)| matches!(lead, 0xA1..=0xC6))
        }
        TextEncoding::Big5 => matches!(lead, 0xA1..=0xC6),
        TextEncoding::ShiftJis => matches!(lead, 0x81..=0x84 | 0x88..=0x98),
        TextEncoding::EucJp => matches!(lead, 0xA1..=0xA8 | 0xB0..=0xCF),
        TextEncoding::EucKr => matches!(lead, 0xA1..=0xAC | 0xB0..=0xC8),
        _ => false,
    }
}

impl TextEncoding {
    const ALL: [(Self, &'static Encoding, &'static str); 10] = [
        (Self::Utf8, UTF_8, "UTF-8"),
        (Self::Utf16le, encoding_rs::UTF_16LE, "UTF-16LE"),
        (Self::Utf16be, encoding_rs::UTF_16BE, "UTF-16BE"),
        // 解码时和 GB18030 是同一张表
        (Self::Gbk, GBK, "GBK"),
        (Self::Big5, BIG5, "Big5"),
        (Self::ShiftJis, SHIFT_JIS, "Shift_JIS"),
        (Self::EucJp, EUC_JP, "EUC-JP"),
        (Self::EucKr, EUC_KR, "EUC-KR"),
        (Self::Windows1251, encoding_rs::WINDOWS_1251, "Windows-1251"),
        (Self::Windows1252, encoding_rs::WINDOWS_1252, "Windows-1252"),
    ];

    fn row(self) -> &'static (Self, &'static Encoding, &'static str) {
        // 每一种都在表里，测试里核对
        Self::ALL
            .iter()
            .find(|x| x.0 == self)
            .unwrap_or(&Self::ALL[0])
    }

    fn codec(self) -> &'static Encoding {
        self.row().1
    }

    pub fn title(self) -> &'static str {
        self.row().2
    }

    fn of(e: &'static Encoding) -> Option<Self> {
        Self::ALL.iter().find(|x| x.1 == e).map(|x| x.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HANS: &str = "明天上午和老李开会，把预算表再核对一遍，顺便问问仓库的钥匙在谁那里。";
    const HANT: &str = "明天上午和老李開會，把預算表再核對一遍，順便問問倉庫的鑰匙在誰那裡。";
    const JA: &str = "明日の午前中に会議があります。予算の表をもう一度確認してください。";
    const KO: &str = "내일 오전에 회의가 있습니다. 예산 표를 다시 한번 확인해 주세요.";
    const RU: &str = "Завтра утром совещание, проверьте ещё раз таблицу бюджета.";

    fn encode(t: &str, e: TextEncoding) -> Vec<u8> {
        match e {
            // encoding_rs 不编码成 UTF-16
            TextEncoding::Utf16le => t.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            TextEncoding::Utf16be => t.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => {
                let (b, _, lost) = e.codec().encode(t);
                assert!(!lost, "{t} 不能用 {} 写", e.title());
                b.into_owned()
            }
        }
    }

    fn why(b: &[u8], e: Option<TextEncoding>) -> String {
        let e = decode(b, e).unwrap_err();
        assert_eq!(e.code, ErrorCode::Unsupported);
        e.message
    }

    #[test]
    fn every_encoding_is_in_the_table() {
        let schema = crate::capability::schema_of::<TextEncoding>();
        let all: Vec<TextEncoding> = serde_json::from_value(schema["enum"].clone()).unwrap();
        assert_eq!(all.len(), TextEncoding::ALL.len());
        for e in all {
            assert_eq!(e.row().0, e);
        }
    }

    #[test]
    fn common_encodings_are_recognised() {
        use TextEncoding::*;
        for (t, e) in [
            (HANS, Gbk),
            (HANT, Gbk),
            (HANT, Big5),
            (JA, ShiftJis),
            (JA, EucJp),
            (KO, EucKr),
        ] {
            let csv = format!("a,b\r\n2024-01-02,35.5\r\n{t}\r\n");
            let b = encode(&csv, e);
            assert_eq!(decode(&b, None).unwrap(), (csv.clone(), e), "{}", e.title());
            assert_eq!(decode(&b, Some(e)).unwrap(), (csv, e));
        }
        // GB18030 里四个字节的字
        let mut b = encode(HANS, Gbk);
        b.extend(b"\x95\x32\x82\x36");
        let (t, e) = decode(&b, None).unwrap();
        assert_eq!((t, e), (format!("{HANS}\u{20000}"), Gbk));
    }

    #[test]
    fn marks_at_the_start_decide_and_are_removed() {
        use TextEncoding::*;
        for e in [Utf8, Utf16le, Utf16be] {
            let b = encode(&format!("\u{feff}{HANS}\n"), e);
            assert_eq!(decode(&b, None).unwrap(), (format!("{HANS}\n"), e));
            assert_eq!(decode(&b, Some(e)).unwrap(), (format!("{HANS}\n"), e));
            assert!(why(&b, Some(Gbk)).contains("标明是 UTF-"));
            // 截断在一个字中间
            let cut = b.len() - if e == Utf8 { 2 } else { 1 };
            assert!(why(&b[..cut], None).contains("内容却不是"));
        }
        let b = encode(HANS, Utf16le);
        assert!(why(&b[..], None).contains("UTF-16"));
        assert_eq!(decode(&b, Some(Utf16le)).unwrap().0, HANS);
        // UTF-32 的开头和 UTF-16 一样
        let utf32: Vec<u8> = "\u{feff}文字"
            .chars()
            .flat_map(|c| u32::from(c).to_le_bytes())
            .collect();
        why(&utf32, None);
        assert_eq!(decode(b"", None).unwrap(), (String::new(), Utf8));
        assert_eq!(decode(b"a,b\n", Some(Gbk)).unwrap().0, "a,b\n");
    }

    #[test]
    fn unsure_is_an_error_not_garbage() {
        use TextEncoding::*;
        // 太短，或单字节的编码
        for (t, e) in [("你好", Gbk), ("好", Gbk), (RU, Windows1251)] {
            let b = encode(t, e);
            assert!(why(&b, None).contains("认不准"), "{t}");
            assert_eq!(decode(&b, Some(e)).unwrap(), (t.to_string(), e));
        }
        let b = encode("Müller, café, 3 €", Windows1252);
        assert!(why(&b, None).contains("认不准"));
        // 有一处坏了就不算
        let mut b = encode(HANS, Gbk);
        b.push(0xFF);
        assert!(why(&b, None).contains("认不准"));
        assert!(why(&b, Some(Gbk)).contains("不是 GBK 编码"));
        assert!(why(&encode(HANS, Gbk), Some(Utf8)).contains("不是 UTF-8 编码"));
    }

    #[test]
    fn binary_files_are_not_text() {
        // 开头和其中一段，去掉零字节：最容易被当成文字的样子
        let png = b"\x89PNG\r\n\x1a\n\x0dIHDR\x04\xb0\x03\x20\x08\x06\xe4\xb5\xb7\x0a";
        let jpeg = b"\xff\xd8\xff\xe0\x10JFIF\x01\x01\x01H\xff\xdb\x43\x08\x06\x06\x07\x06\x05";
        let gzip = b"\x1f\x8b\x08\x08\xd2\xc4\xb1\xbe\x03notes\xcb\xc8\xe4\x02\xb7\xa9\xd6\xd0";
        let zip = b"PK\x03\x04\x14\x06\x08\x21\xb5\xd8\xc9\xbd[Content_Types].xml\xb4\x94\xc9\x4e";
        let ole = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1\x3e\x03\xfe\xff\x09\x06\x01\x01\x10\x02\xfe";
        for b in [&png[..], jpeg, gzip, zip, ole] {
            why(b, None);
        }
        assert!(why(b"%PDF-1.7\n%\xb5\xb5\xb5\xb5\n1 0 obj\n", None).contains("PDF"));
        assert!(why(b"%PDF-1.7\n", Some(TextEncoding::Gbk)).contains("PDF"));
        assert!(why(b"a\0b", None).contains("不是文本文件"));
        // 压缩过的数据像随机的
        let mut x = 88_172_645_463_325_252_u64;
        for len in [32, 100, 1000, 20_000] {
            for _ in 0..200 {
                let b: Vec<u8> = (0..len)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        (x as u8).max(1)
                    })
                    .collect();
                why(&b, None);
            }
        }
    }

    #[test]
    fn converted_text_has_a_limit() {
        // 半角假名一个字节变三个
        let b = vec![0xB1; 800 << 10];
        let e = decode(&b, Some(TextEncoding::ShiftJis)).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        let b = encode(&HANS.repeat(15_000), TextEncoding::Gbk);
        assert!(b.len() > 1 << 19 && decode(&b, None).is_ok());
    }
}
