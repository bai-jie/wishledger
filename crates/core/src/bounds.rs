//! 外来 JSON 的统一上限：嵌套层数和值的个数。应用、agent 给的数据进来时都要查，
//! 这样之后不管包多少层、存进账本，都一定读得回来，也不会占太多内存。

use serde_json::Value;

/// 应用给的一个值最多嵌套几层。
pub const MAX_DEPTH: usize = 64;
/// 一条消息里最多有几个值。
pub const MAX_VALUES: usize = 200_000;
/// 许愿的草稿：一个文件（共三个）最多多少字节；应用包的检查另有更严的。
pub const MAX_DRAFT_FILE: usize = 256 << 10;
/// 没有做成的许愿最多留几份草稿，多了先去掉旧的。
pub const MAX_DRAFTS: usize = 20;

fn too_deep() -> String {
    format!("数据嵌套超过 {MAX_DEPTH} 层")
}
fn too_many(max: usize) -> String {
    format!("数据里的值超过 {max} 个")
}

/// 解析之前只看文字：不合格的不会变成占内存的对象。不检查是否是有效的 JSON。
/// `max_depth`：外面包了几层就在 `MAX_DEPTH` 上加几。
pub fn check_text(text: &str, max_depth: usize) -> Result<(), String> {
    check_text_up_to(text, max_depth, MAX_VALUES)
}

/// 同上，自己定最多几个值。
pub fn check_text_up_to(text: &str, max_depth: usize, max_values: usize) -> Result<(), String> {
    let (mut depth, mut values, mut in_string, mut escaped) = (0usize, 1usize, false, false);
    for b in text.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                values += 1;
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' => values += 1,
            _ => {}
        }
        if depth > max_depth {
            return Err(too_deep());
        }
        if values > max_values {
            return Err(too_many(max_values));
        }
    }
    Ok(())
}

/// 已经是对象的数据。
pub fn check_value(v: &Value) -> Result<(), String> {
    fn walk(v: &Value, depth: usize, left: &mut usize) -> Result<(), String> {
        if *left == 0 {
            return Err(too_many(MAX_VALUES));
        }
        *left -= 1;
        let children: Box<dyn Iterator<Item = &Value>> = match v {
            Value::Array(a) => Box::new(a.iter()),
            Value::Object(o) => Box::new(o.values()),
            _ => return Ok(()),
        };
        if depth == MAX_DEPTH {
            return Err(too_deep());
        }
        for c in children {
            walk(c, depth + 1, left)?;
        }
        Ok(())
    }
    walk(v, 0, &mut MAX_VALUES.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_checks_agree() {
        let nested = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        for (text, ok) in [
            (nested(MAX_DEPTH), true),
            (nested(MAX_DEPTH + 1), false),
            (format!("[{}0]", "0,".repeat(MAX_VALUES - 10)), true),
            (format!("[{}0]", "0,".repeat(MAX_VALUES)), false),
            (r#"{"a":"[[\"[[,,"}"#.replace("[[", &"[".repeat(100)), true),
        ] {
            assert_eq!(check_text(&text, MAX_DEPTH).is_ok(), ok);
            let v: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(check_value(&v).is_ok(), ok);
        }
    }
}
