//! 模型把整份代码写进一个 JSON 文字里，偶尔漏了一个反斜杠，整个回答就读不出来。
//! 只补写错的符号，不猜内容；补好的照样要过全部检查，补错了也只是通不过。

use serde_json::Value;

use crate::bounds::{MAX_DEPTH, check_text};

/// 末尾最多补几个括号。缺得多的多半是没有写完。
const MAX_CLOSERS: usize = 3;

/// 读出一个 JSON 对象；补不好的为空。
pub(super) fn read(text: &str) -> Option<Value> {
    let from = text.find('{')?;
    let fixed = fix(&text[from..])?;
    check_text(&fixed, MAX_DEPTH + 8).ok()?;
    (serde_json::from_str(&fixed).ok()).filter(Value::is_object)
}

fn fix(text: &str) -> Option<String> {
    let all: Vec<char> = text.chars().collect();
    let next = |i: usize| all[i..].iter().find(|c| !c.is_whitespace()).copied();
    let mut out = String::with_capacity(text.len() + 16);
    // 还没有关的括号，记的是用什么关
    let mut open = vec![];
    let mut inside = false;
    let mut i = 0;
    while let Some(&c) = all.get(i) {
        i += 1;
        if !inside {
            match c {
                '"' => inside = true,
                '{' => open.push('}'),
                '[' => open.push(']'),
                '}' | ']' if open.pop() != Some(c) => return None,
                _ => {}
            }
            out.push(c);
            if open.is_empty() {
                // 写完 `message` 就收了尾，再接着写其余几项：并成一个
                if let Some(skip) = goes_on(&all[i..]) {
                    out.pop();
                    out.push(',');
                    open.push('}');
                    i += skip;
                    continue;
                }
                // 后面多出来的只能是括号和代码块的结尾
                let rest = &all[i..];
                let extra = |c: &char| c.is_whitespace() || "}]`".contains(*c);
                return rest.iter().all(extra).then_some(out);
            }
            continue;
        }
        match c {
            '\\' => match all.get(i) {
                Some(e) if "\"\\/bfnrtu".contains(*e) => {
                    out.extend([c, *e]);
                    i += 1;
                }
                // 代码里的反斜杠，如正则的 `\d`
                _ => out.push_str("\\\\"),
            },
            // 后面接不上的引号是文字里的
            '"' if next(i).is_none_or(|n| ",:}]".contains(n)) => {
                inside = false;
                out.push(c);
            }
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    let ended = !inside && text.trim_end().ends_with(['}', ']']);
    if !ended || open.len() > MAX_CLOSERS {
        return None;
    }
    out.extend(open.iter().rev());
    Some(out)
}

/// 对象关了以后又写下一项：`} , "manifest": …` 或 `} {"manifest": …`。返回要跳过几个字。
fn goes_on(rest: &[char]) -> Option<usize> {
    let after = |i: usize| i + rest[i..].iter().take_while(|c| c.is_whitespace()).count();
    let mut i = after(0);
    if rest.get(i) == Some(&',') {
        i = after(i + 1);
    }
    let brace = rest.get(i) == Some(&'{');
    let key = after(i + usize::from(brace));
    (rest.get(key) == Some(&'"')).then_some(key)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn small_slips_are_repaired() {
        let want = |source: &str| Some(json!({"source": source, "n": [1]}));
        for (text, source) in [
            (r#"{"source":"a","n":[1]}"#, "a"),
            // 代码里的引号漏了反斜杠
            (
                r#"{"source":"周${"一二三"[n]} \"b\"","n":[1]}"#,
                "周${\"一二三\"[n]} \"b\"",
            ),
            (r#"{"source":"/\d+\\s/","n":[1]}"#, r"/\d+\s/"),
            ("{\"source\":\"a\n\tb\",\"n\":[1]}", "a\n\tb"),
            // 末尾多了、少了括号
            ("好的：```json\n{\"source\":\"a\",\"n\":[1]}}\n```", "a"),
            (r#"{"n":[1],"source":"a""#, ""),
            (r#"{"source":"a","n":[1]"#, "a"),
            // 中途收了尾又接着写
            ("{\"source\":\"a\"}\n{\"n\":[1]}", "a"),
            ("{\"source\":\"a\"}\n,\n\"n\":[1]}\n]}", "a"),
        ] {
            let want = want(source).filter(|_| !source.is_empty());
            assert_eq!(read(text), want, "{text}");
        }
        // 没有写完的、括号错在中间的、不是对象的，不猜
        for text in [r#"{"source":"a"#, r#"{"n":[1},"b":2}"#, "[1]", "好", ""] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
