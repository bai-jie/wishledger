//! 当场选定：用户在应用界面的表单里选一个文件，应用只读得到这一个，而且只在那一次操作里。
//!
//! 选择框是系统的，文件由网页读出来，和那一下操作一起交给核心（`Command::AppAct` 的 `picked`）。
//! 应用拿到的是文件名和 `picked:字段名` 这样的编号，不是路径。内容只在内存里，跟着
//! `Approvals::tapped`：做完就丢，不进账本。所以选了之后那个文件换掉、改掉都不影响，
//! 预演、例子、自己运行的、重新运行的、别的应用请求的也都拿不到。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    builtin::edit,
    capability,
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_value::unbase64,
    manifest::{PICKED, Permissions, Scope},
    picture,
    text::is_deceptive,
};

/// 编号的开头，后面是表单里的字段名。真的路径以 `/` 或 `~` 开头，不会混。
pub const PREFIX: &str = "picked:";
/// 给用户看的范围。
pub const WHAT: &str = "你在它的界面里选的那个文件，只有选的那一次";
/// 一次选的文件一共最大多少，和看图片的上限一样。
pub const MAX_BYTES: u64 = picture::MAX_FILE;
/// 写成 JSON 最大多少：base64 大三分之一，另外还有填的内容。
pub const MAX_BODY: usize = MAX_BYTES as usize / 3 * 4 + (1 << 20);
const MAX_NAME: usize = 200;

/// 网页交来的一个文件。不写进账本，也不打印内容。
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PickedFile {
    pub name: String,
    /// base64
    pub data: String,
}

impl std::fmt::Debug for PickedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "PickedFile({} 字节的 base64)", self.data.len())
    }
}

/// 核对过的。
pub(crate) struct Pick {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// 字段名 → 选的文件。
pub(crate) type Picks = BTreeMap<String, Pick>;

/// 请求读的是当场选的哪一个。写和移动没有这种写法。
pub(crate) fn field<'a>(capability: &str, args: &'a Value) -> Option<&'a str> {
    capability::file_content(capability)?;
    args["path"].as_str()?.strip_prefix(PREFIX)
}

/// 给用户看：这种读法能对选的文件做什么。
pub(crate) fn about(permission: &str) -> &'static str {
    match permission {
        capability::RAW_CONTENT => "读你选的那个文件原样的内容，任何类型都行，最大 3 MB",
        capability::IMAGE_CONTENT => {
            "看你选的那张图片（含 PDF 里扫描的页），读到的是缩小过的，没有拍摄位置等信息"
        }
        _ => "读你选的那个文本文件的内容，最大 1 MB",
    }
}

/// 能不能用这种读法读当场选的文件。
pub(crate) fn allows(p: &Permissions, permission: &str) -> bool {
    matches!(p.get(PICKED), Some(Scope::Picked(k)) if k.iter().any(|k| k == permission))
}

/// 能选多大的：照最宽的那种读法。不能读当场选的文件时为空。
pub(crate) fn most(p: &Permissions) -> Option<u64> {
    let Some(Scope::Picked(all)) = p.get(PICKED) else {
        return None;
    };
    let max = |k: &String| match &**k {
        capability::IMAGE_CONTENT => MAX_BYTES,
        capability::RAW_CONTENT => edit::MAX_RAW,
        _ => edit::MAX_FILE,
    };
    all.iter().map(max).max()
}

/// 应用看到的名字：只有文件名，没有路径，也没有会骗人的字符。
fn plain_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = (last.chars().filter(|c| !is_deceptive(*c)))
        .take(MAX_NAME)
        .collect();
    match name.trim() {
        "" => "没有名字的文件".into(),
        n => n.into(),
    }
}

/// 核对交来的文件。`values`：表单里填的，选了文件的那几项换成核对过的文件名。
/// 错误信息会记账，里面不写文件名。
pub(crate) fn take(
    p: &Permissions,
    values: &mut BTreeMap<String, String>,
    files: BTreeMap<String, PickedFile>,
) -> CommandResult<Picks> {
    let bad = |m: &str| CommandError::new(CommandErrorCode::Invalid, m);
    if files.is_empty() {
        return Ok(Picks::new());
    }
    let Some(max) = most(p) else {
        return Err(bad("它的清单里没有写要读你选的文件，所以没有交给它"));
    };
    // 末尾补的 `=` 不算；先看大小再解开
    let size = |f: &PickedFile| f.data.trim_end_matches('=').len() as u64 * 3 / 4;
    let too_big = |n: u64| bad(&format!("选的文件超过 {} MB", n.div_ceil(1 << 20)));
    if files.values().any(|f| size(f) > max) {
        return Err(too_big(max));
    }
    if files.values().map(size).sum::<u64>() > MAX_BYTES {
        return Err(too_big(MAX_BYTES));
    }
    let mut out = Picks::new();
    for (field, f) in files {
        let Some(value) = values.get_mut(&field) else {
            return Err(bad("选的文件不属于这个表单"));
        };
        let bytes = unbase64(&f.data).ok_or(bad("选的文件没有读完整，请重新选"))?;
        let name = plain_name(&f.name);
        if let Some(why) = private(&name, &bytes) {
            return Err(bad(&format!("选的文件应用不能读：{why}")));
        }
        *value = name.clone();
        out.insert(field, Pick { name, bytes });
    }
    Ok(out)
}

/// 选择框不说文件在哪里，所以私密位置只能从名称和内容看出一部分。
fn private(name: &str, bytes: &[u8]) -> Option<&'static str> {
    use crate::builtin::fs::{HIDDEN, KEY, is_hidden, is_key_file};
    if is_hidden(name) {
        return Some(HIDDEN);
    }
    if is_key_file(name.as_ref()) {
        return Some(KEY);
    }
    let start = &bytes[..bytes.len().min(64 << 10)];
    let key = |l: &[u8]| {
        let l = l.trim_ascii();
        l.starts_with(b"-----BEGIN ")
            && (l.ends_with(b"PRIVATE KEY-----") || l.ends_with(b"PRIVATE KEY BLOCK-----"))
    };
    let putty = b"PuTTY-User-Key-File-";
    (start.split(|b| *b == b'\n').any(key) || start.starts_with(putty)).then_some("里面有私钥")
}
