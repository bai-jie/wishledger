//! 还没写完的 JSON：模型边写边看写到了哪里。只用来显示进度，结果仍以写完后的检查为准。

use serde_json::Value;

use crate::bounds::check_text;

/// 嵌套再深就不看了。
const MAX_DEPTH: usize = 64;
/// 最外层最多记几个字段。
const MAX_FIELDS: usize = 16;

/// 最外层的一个字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// 文字写到第几行，数组写到第几项
    pub count: u64,
}

/// 逐段看进来的文字，记下最外层的对象写到了哪个字段。前面多写的话不算。
#[derive(Debug, Default)]
pub struct Scanner {
    /// 还没有关上的括号；空的而且 `begun`，表示写完了
    open: Vec<u8>,
    begun: bool,
    lost: bool,
    text: Option<Text>,
    escaped: bool,
    /// 接下来的文字是字段名
    want_name: bool,
    name: Vec<u8>,
    pub fields: Vec<Field>,
    /// 现在写的是哪个字段；重复的、太多的不记
    now: Option<usize>,
    /// 数组里正等着下一项
    want_item: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Text {
    Name,
    Value,
}

impl Scanner {
    pub fn push(&mut self, s: &str) {
        for b in s.bytes() {
            if self.lost || self.begun && self.open.is_empty() {
                return;
            }
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        if !self.begun {
            if b == b'{' {
                self.begun = true;
                self.want_name = true;
                self.open.push(b);
            }
            return;
        }
        let top = self.open.len() == 1;
        if let Some(t) = self.text {
            let own = top && t == Text::Name;
            if self.escaped {
                self.escaped = false;
                if b == b'n' && top && t == Text::Value {
                    self.count();
                }
            } else if b == b'\\' {
                self.escaped = true;
            } else if b == b'"' {
                self.text = None;
                if own {
                    self.named();
                }
                return;
            }
            // 名字里有转义的认不出来，也不需要认
            if own && self.name.len() < 64 {
                self.name.push(b);
            }
            return;
        }
        if self.want_item && !b.is_ascii_whitespace() && b != b']' {
            self.want_item = false;
            self.count();
        }
        match b {
            b'"' => {
                let name = self.want_name && self.open.last() == Some(&b'{');
                self.text = Some(if name { Text::Name } else { Text::Value });
                if top && !name {
                    self.count();
                }
                self.want_name = false;
            }
            b'{' | b'[' => {
                self.open.push(b);
                self.want_name = b == b'{';
                self.want_item = b == b'[' && top;
                self.lost = self.open.len() > MAX_DEPTH;
            }
            b'}' | b']' => {
                self.open.pop();
                self.want_name = false;
                self.want_item = false;
            }
            b',' => {
                self.want_name = self.open.last() == Some(&b'{');
                self.want_item = self.open.len() == 2 && self.open[1] == b'[';
            }
            _ => {}
        }
    }

    fn count(&mut self) {
        if let Some(f) = self.now.and_then(|i| self.fields.get_mut(i)) {
            f.count += 1;
        }
    }

    fn named(&mut self) {
        let name = String::from_utf8_lossy(&std::mem::take(&mut self.name)).into_owned();
        let known = self.fields.iter().any(|f| f.name == name);
        self.now = (!known && self.fields.len() < MAX_FIELDS).then_some(self.fields.len());
        if self.now.is_some() {
            self.fields.push(Field { name, count: 0 });
        }
    }
}

/// 把写到一半的 JSON 对象补完整：没写完的文字到此为止，没写完的字段名、数字去掉。
/// 值太多的不要：写完了也通不过检查，而边写边看每次都要重新解析。
pub fn complete(text: &str) -> Option<Value> {
    let text = &text[text.find('{')?..];
    let mut open: Vec<u8> = vec![];
    // 到这里为止是完整的，和那时没有关上的括号
    let mut safe = (0, 0);
    let mut string: Option<bool> = None;
    let (mut escaped, mut want_name) = (false, false);
    let mut end = text.len();
    for (i, b) in text.bytes().enumerate() {
        if let Some(name) = string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => {
                    string = None;
                    if !name {
                        safe = (i + 1, open.len());
                    }
                }
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => {
                string = Some(want_name);
                want_name = false;
            }
            b'{' | b'[' => {
                if open.len() >= MAX_DEPTH {
                    return None;
                }
                open.push(b);
                want_name = b == b'{';
                safe = (i + 1, open.len());
            }
            b'}' | b']' => {
                open.pop();
                want_name = false;
                safe = (i + 1, open.len());
                if open.is_empty() {
                    end = i + 1;
                    break;
                }
            }
            b',' => {
                want_name = open.last() == Some(&b'{');
                // 逗号前面的数字、true 之类写完了
                safe = (i, open.len());
            }
            _ => {}
        }
    }
    let mut out;
    if string == Some(false) {
        out = whole_escapes(&text[..end]).to_string();
        out.push('"');
    } else {
        out = text[..safe.0].to_string();
        open.truncate(safe.1);
    }
    for b in open.iter().rev() {
        out.push(if *b == b'{' { '}' } else { ']' });
    }
    check_text(&out, MAX_DEPTH).ok()?;
    serde_json::from_str(&out).ok()
}

/// 去掉末尾没写完的转义，如 `\`、`\u4f`，和只写了一半的表情。
fn whole_escapes(s: &str) -> &str {
    // 从末尾往前找最近的几个转义的开头：前面有偶数个反斜杠的才是
    let begins = |at: usize| {
        let before = s[..at].bytes().rev().take_while(|b| *b == b'\\').count();
        before.is_multiple_of(2)
    };
    let from = s.len().saturating_sub(12);
    let bytes = s.as_bytes();
    let mut at: Vec<usize> = (from..s.len())
        .filter(|i| bytes[*i] == b'\\' && begins(*i))
        .collect();
    let mut end = s.len();
    while let Some(i) = at.pop() {
        let e = &s[i..end];
        let half = e.len() == 6
            && e[2..].bytes().all(|b| b.is_ascii_hexdigit())
            && matches!(u16::from_str_radix(&e[2..], 16), Ok(0xd800..=0xdbff));
        let cut = e.len() < 2 || e.as_bytes()[1] == b'u' && e.len() < 6 || half;
        if !cut {
            break;
        }
        end = i;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ALL: &str = r#"好的：```json
{"outcome": "app", "message": "说\"明\"\n第二行 \ud83d\ude00\\", "manifest": {"id": "x", "source": [1, {"a": 2}]},
 "source": "a\nb\\n\nc", "examples": [{"name": "一", "n": [1, 2]}, {"name": "二"}, 3], "ok": true, "n": -1.5e3}
``` 就这些 {"no": 1}"#;

    #[test]
    fn follows_the_outer_fields() {
        let mut s = Scanner::default();
        // 怎样切段都一样
        for c in ALL.chars() {
            s.push(c.encode_utf8(&mut [0; 4]));
        }
        let got: Vec<_> = (s.fields.iter())
            .map(|f| (f.name.as_str(), f.count))
            .collect();
        assert_eq!(
            got,
            [
                ("outcome", 1),
                ("message", 2),
                ("manifest", 0),
                ("source", 3),
                ("examples", 3),
                ("ok", 0),
                ("n", 0)
            ]
        );
        let mut s = Scanner::default();
        s.push(r#"{"examples": [ "#);
        assert_eq!(s.fields[0].count, 0);
        s.push(r#"{"a": ["x", "y"]}, "#);
        assert_eq!(s.fields[0].count, 1);
        s.push(r#"["#);
        assert_eq!(s.fields[0].count, 2);
        s.push(&"[".repeat(10_000_000));
        assert!(s.open.len() <= MAX_DEPTH + 1);
    }

    /// 停在任何一个字上都能补成 JSON，已经写完的不会变。
    #[test]
    fn completes_any_prefix() {
        let whole: Value =
            serde_json::from_str(&ALL[ALL.find('{').unwrap()..ALL.find("\n```").unwrap()]).unwrap();
        let mut seen = 0;
        for (i, _) in ALL.char_indices().chain([(ALL.len(), ' ')]) {
            let part = &ALL[..i];
            let Some(v) = complete(part) else {
                assert!(!part.contains('{'), "{part}");
                continue;
            };
            let v = v.as_object().unwrap();
            assert!(v.len() >= seen, "{part}");
            seen = v.len();
            for (k, x) in v.iter().take(v.len().saturating_sub(1)) {
                assert_eq!(x, &whole[k], "{part}");
            }
            if let Some(m) = v.get("message").and_then(Value::as_str) {
                assert!(whole["message"].as_str().unwrap().starts_with(m), "{part}");
            }
        }
        assert_eq!(complete(ALL), Some(whole));
        assert_eq!(complete("没有"), None);
        assert_eq!(complete(r#"{"a": "\ud83d"#), Some(json!({"a": ""})));
        assert_eq!(complete(r#"{"a": "x\\"#), Some(json!({"a": "x\\"})));
        assert_eq!(complete(&"{\"a\":".repeat(1000)), None);
        // 很小的值很多：不变成占内存的对象
        let many = |n: usize| complete(&format!("{{\"a\": [{}", "0,".repeat(n)));
        assert!(many(1000).is_some());
        assert!(many(crate::bounds::MAX_VALUES + 1).is_none());
    }
}
