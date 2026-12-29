//! 显示不可信文字用的工具。核心返回原始数据，界面在显示时转义（约定见 command.rs 开头）。

/// 会改变显示效果、可能用来伪造内容的字符：控制字符、换行类、双向文字控制符和看不见的标记。
pub fn is_deceptive(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}')
}

/// JSON 输出：危险字符写成 `\\uXXXX`，解析出来还是原样。
pub fn json_text(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut units = [0; 2];
    for c in json.chars() {
        if c != '\n' && is_deceptive(c) {
            for u in c.encode_utf16(&mut units) {
                out += &format!("\\u{u:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 看不见或看不出和普通空格有区别的字符。`is_deceptive` 之外的多半没有恶意（如表情里的
/// 连接符），但在要逐字核对的地方必须标出来。
pub fn is_invisible(c: char) -> bool {
    is_deceptive(c)
        || c != ' ' && c.is_whitespace()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200c}' | '\u{200d}' | '\u{2800}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{e0100}'..='\u{e01ef}')
}

/// 比较名称用：不同写法、大小写、看不见的字符都算同一个。有的文件系统也这样认，
/// 如用 `id_rſa` 打开的就是 `id_rsa`。
pub fn same_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !is_invisible(*c)).collect();
    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
    nfkc.normalize(&nfkc.normalize(&s).to_lowercase())
        .into_owned()
}

/// 给人逐字核对的文字：每行一项，看不见的字符写成 `\t`、`\u{…}`。
/// 有这种字符时原有的反斜杠也写成两个，免得混淆；第二项说明是不是这样。
pub fn exact(s: &str) -> (Vec<String>, bool) {
    let special = s.chars().any(|c| c != '\n' && is_invisible(c));
    let line = |l: &str| {
        let mut out = String::with_capacity(l.len());
        for c in l.chars() {
            if is_invisible(c) {
                match c {
                    '\t' | '\r' => out.extend(c.escape_default()),
                    c => out.extend(c.escape_unicode()),
                }
            } else if special && c == '\\' {
                out.push_str("\\\\");
            } else {
                out.push(c);
            }
        }
        out
    };
    (s.split('\n').map(line).collect(), special)
}

/// 一个字段变成一行：换行显示成 `\n`，其他危险字符显示成 `\u{…}`。
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_deceptive(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// 最多留 `max` 个字符。
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_what_could_forge_output() {
        let s = "a\nb\r\x1b[2J\u{202e}c\u{2028}\u{85}图👩\u{200d}💻";
        let e = escape(s);
        assert_eq!(
            e,
            "a\\nb\\r\\u{1b}[2J\\u{202e}c\\u{2028}\\u{85}图👩\u{200d}💻"
        );
        let (lines, special) = exact("a\tb\\n\n图\u{200d}\u{a0}c");
        assert_eq!(lines, ["a\\tb\\\\n", "图\\u{200d}\\u{a0}c"]);
        assert!(special);
        let plain = "printf 'a\\n' > b";
        assert_eq!(exact(plain), (vec![plain.to_string()], false));
        assert_eq!(clip("一二三", 2), "一二…");
        assert_eq!(clip("一二", 2), "一二");
    }
}
