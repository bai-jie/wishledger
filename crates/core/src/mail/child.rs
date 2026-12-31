//! 子进程里的一侧，已经放弃了系统权限：解析信件。
//!
//! 结构、编码由 mail-parser 解；它不管的在这里补：没写或写错字符编码的（中文信里很常见）、
//! 直接写在信头里的 GBK、网页里看不见的文字。解不好的地方尽量给出能看的，不报错。

use std::{borrow::Cow, panic::catch_unwind};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{BIG5, EUC_JP, EUC_KR, Encoding, GBK, SHIFT_JIS};
use mail_parser::{
    AddressList, Charset, Message, MessageParser, MessagePart, PartKind, PartRole,
    decoders::html::html_to_text,
};

use super::{
    letter::{
        Attached, Head, Letter, LetterJob, MAX_ATTACHMENTS, MAX_NAME, MAX_PEOPLE, MAX_TEXT,
        PartSpec, Person, Taken,
    },
    private,
};
use crate::{
    builtin::edit::base64,
    contract_value::unbase64,
    text::{clip, is_deceptive},
};

const BROKEN: &str = "这封邮件坏了，看不懂";
/// 记下的链接最多多少个，只用来认重置密码这类信。
const MAX_LINKS: usize = 200;

/// 返回 JSON 文字。
pub(crate) fn run(job: &LetterJob) -> Result<String, String> {
    let json = |v: Result<serde_json::Value, _>| match v {
        Ok(v) => Ok(v.to_string()),
        Err(_) => Err(BROKEN.to_string()),
    };
    let raw = |s: &String| unbase64(s).ok_or(BROKEN);
    match job {
        // 一封坏了不影响别的
        LetterJob::Heads(all) => json(serde_json::to_value(
            all.iter()
                .map(|h| careful(|| Ok(head(&open(&raw(h)?, true)?))).unwrap_or_default())
                .collect::<Vec<Head>>(),
        )),
        LetterJob::Letter { data, parts } => json(serde_json::to_value(careful(|| {
            letter(&raw(data)?, parts.as_deref())
        })?)),
        LetterJob::Attachment { data, number } => json(serde_json::to_value(careful(|| {
            attachment(&raw(data)?, *number)
        })?)),
        LetterJob::Part { data, encoding } => json(serde_json::to_value(careful(|| {
            let head = format!("Content-Transfer-Encoding: {encoding}\r\n\r\n");
            let whole = [head.as_bytes(), &raw(data)?].concat();
            let m = parser().parse_headers(&whole).ok_or(BROKEN)?;
            Ok(Taken {
                data: base64(&m.root().root_part().decoded()),
                name: String::new(),
                kind: String::new(),
                sensitive: false,
            })
        })?)),
    }
}

/// 解析的库遇到想不到的内容可能 panic。
fn careful<T>(f: impl FnOnce() -> Result<T, String> + std::panic::UnwindSafe) -> Result<T, String> {
    catch_unwind(f).unwrap_or(Err(BROKEN.into()))
}

fn parser() -> MessageParser {
    MessageParser::new()
        .max_depth(20)
        .max_parts(500)
        .max_encoded_nesting(1)
        .max_headers(4000)
        .max_header_size(256 * 1024)
        .max_header_values(10_000)
}

/// 信头不是 UTF-8 的先转好。
fn open(raw: &[u8], only_head: bool) -> Result<Message<'static>, String> {
    let end = [&b"\n\r\n"[..], b"\n\n"]
        .iter()
        .filter_map(|e| {
            raw.windows(e.len())
                .position(|w| w == *e)
                .map(|i| i + e.len())
        })
        .min()
        .unwrap_or(raw.len());
    let (head, body) = raw.split_at(end);
    let mut whole = readable(head).into_owned().into_bytes();
    whole.extend_from_slice(body);
    let p = parser();
    let m = match only_head {
        true => p.parse_headers(&whole).map(Message::into_owned),
        false => p.parse_owned(whole),
    };
    m.ok_or_else(|| BROKEN.into())
}

fn head(m: &Message) -> Head {
    let r = m.root();
    let from = r.from().or_else(|| r.sender());
    let from = from.map(|l| people(l, 1)).unwrap_or_default().pop();
    let from = from.unwrap_or_default();
    let subject = line(r.subject().unwrap_or_default(), MAX_NAME);
    Head {
        sensitive: private::by_subject(&subject, &from.address),
        date_ms: r
            .date()
            .filter(|d| d.is_valid())
            .map(|d| d.to_timestamp() * 1000),
        from,
        subject,
    }
}

fn people(l: AddressList, most: usize) -> Vec<Person> {
    l.mailboxes()
        .take(most)
        .map(|p| Person {
            name: line(p.name().unwrap_or_default(), MAX_NAME),
            address: line(p.address().unwrap_or_default(), MAX_NAME),
        })
        .collect()
}

fn letter(raw: &[u8], specs: Option<&[PartSpec]>) -> Result<Letter, String> {
    let m = open(raw, false)?;
    let r = m.root();
    let mut head = head(&m);
    let (mut text, links) = body(&m);
    head.sensitive |= private::by_text(&text, &links);
    let truncated = text.len() > MAX_TEXT;
    text.truncate(text.floor_char_boundary(MAX_TEXT));
    let leaves = leaves(&m);
    let used = |i: usize| leaves.get(i).is_some_and(is_body);
    let mut attachments: Vec<Attached> = match specs {
        None => (leaves.iter().enumerate())
            .filter(|(i, _)| !used(*i))
            .map(|(i, p)| Attached {
                number: i as u32 + 1,
                name: name_of(p, i),
                kind: kind_of(p),
                size: p.decoded_len() as u64,
                inline: p.is_inline(),
            })
            .take(MAX_ATTACHMENTS + 1)
            .collect(),
        Some(specs) => (specs.iter().enumerate())
            .filter(|(i, _)| !used(*i))
            .take(MAX_ATTACHMENTS + 1)
            .filter_map(|(i, s)| from_spec(s, i))
            .collect(),
    };
    let more_attachments = attachments.len() > MAX_ATTACHMENTS;
    attachments.truncate(MAX_ATTACHMENTS);
    Ok(Letter {
        head,
        to: r.to().map(|l| people(l, MAX_PEOPLE)).unwrap_or_default(),
        cc: r.cc().map(|l| people(l, MAX_PEOPLE)).unwrap_or_default(),
        text,
        truncated,
        attachments,
        more_attachments,
    })
}

/// 最里面的每一部分，按先后；转发进来的整封信算一部分。
fn leaves<'m>(m: &'m Message) -> Vec<MessagePart<'m>> {
    m.root().parts().filter(|p| !p.is_multipart()).collect()
}

fn is_body(p: &MessagePart) -> bool {
    use PartRole::{CopiedBody, HtmlBody, TextBody};
    matches!(p.role(), TextBody | HtmlBody | CopiedBody)
}

/// 没有这个编号的附件就没有。
fn attachment(raw: &[u8], number: u32) -> Result<Option<Taken>, String> {
    let m = open(raw, false)?;
    let (text, links) = body(&m);
    let i = (number as usize).wrapping_sub(1);
    let all = leaves(&m);
    let p = all.get(i).filter(|p| !is_body(p));
    Ok(p.map(|p| Taken {
        data: base64(&p.decoded()),
        name: name_of(p, i),
        kind: kind_of(p),
        sensitive: head(&m).sensitive || private::by_text(&text, &links),
    }))
}

fn kind_of(p: &MessagePart) -> String {
    let kind = p.content_type().map(|c| {
        let sub = c.subtype().unwrap_or("octet-stream");
        format!("{}/{sub}", c.ctype()).to_lowercase()
    });
    line(&kind.unwrap_or("application/octet-stream".into()), 100)
}

/// 附件叫什么：只留文件名能用的字。
fn name_of(p: &MessagePart, i: usize) -> String {
    let raw = p.raw_headers();
    let own = match std::str::from_utf8(raw) {
        Ok(_) => p.attachment_name().map(String::from),
        Err(_) => (parser().parse_headers(readable(raw).as_bytes()))
            .and_then(|m| m.attachment_name().map(String::from)),
    };
    let own = own.filter(|n| !n.trim().is_empty());
    let forwarded = || {
        let n = p.nested()?;
        Some(format!("{}.eml", n.subject().unwrap_or("转发的邮件")))
    };
    file_name(&own.or_else(forwarded).unwrap_or_default(), i, &kind_of(p))
}

fn file_name(name: &str, i: usize, kind: &str) -> String {
    let name = line(name, 4 * MAX_NAME).replace(['/', '\\', ':'], "_");
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        let end = match kind {
            "text/calendar" => ".ics",
            "application/pdf" => ".pdf",
            "image/jpeg" => ".jpg",
            "image/png" => ".png",
            "image/gif" => ".gif",
            "message/rfc822" => ".eml",
            _ => "",
        };
        return format!("附件{}{end}", i + 1);
    }
    // 太长时留着后缀
    let most = MAX_NAME - 100;
    if name.chars().count() <= most {
        return name.into();
    }
    let end = name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| e.len() <= 10);
    let short: String = name.chars().take(most).collect();
    end.map_or(short.clone(), |e| format!("{short}….{e}"))
}

/// 邮箱报的一部分。名字的写法和信头里一样，拼成信头再解。
fn from_spec(s: &PartSpec, i: usize) -> Option<Attached> {
    let field = |name: &str, value: &str, params: &[(String, String)]| {
        let mut out = format!("{name}: {}", token(value));
        for (k, v) in params.iter().take(50) {
            let v: String = v.chars().filter(|c| !c.is_control()).collect();
            let v = match k.ends_with('*') {
                // `filename*=UTF-8''…` 的值不能加引号
                true => token(&v),
                false => format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")),
            };
            out += &format!(";\r\n {}={v}", token(k));
        }
        out + "\r\n"
    };
    let mut block = field("Content-Type", &s.kind, &s.params);
    if let Some((d, params)) = &s.disposition {
        block += &field("Content-Disposition", d, params);
    }
    let m = parser().parse_headers(block.as_bytes())?;
    let kind = line(&token(&s.kind).to_lowercase(), 100);
    let base64 = s.encoding.eq_ignore_ascii_case("base64");
    Some(Attached {
        number: i as u32 + 1,
        name: file_name(m.attachment_name().unwrap_or_default(), i, &kind),
        kind,
        // 每 76 个字符另有换行
        size: if base64 { s.size / 78 * 57 } else { s.size },
        inline: (s.disposition.as_ref()).is_some_and(|d| d.0.eq_ignore_ascii_case("inline")),
    })
}

fn token(s: &str) -> String {
    (s.chars())
        .filter(|c| c.is_ascii_graphic() && !matches!(c, ';' | '"' | ','))
        .collect()
}

/// 正文转成的文字，和里面的链接。
fn body(m: &Message) -> (String, Vec<String>) {
    let r = m.root();
    let mut links = vec![];
    let mut html = String::new();
    for p in r.html_body().filter(|p| matches!(p.kind(), PartKind::Html)) {
        add(&mut html, &page(&text_of(&p), &mut links));
    }
    let mut plain = String::new();
    for p in r.text_body().filter(|p| matches!(p.kind(), PartKind::Text)) {
        let text = tidy(&text_of(&p));
        let written = text.split_whitespace().filter(|w| w.contains("://"));
        let room = MAX_LINKS.saturating_sub(links.len());
        links.extend(
            written
                .take(room)
                .map(|w| w.chars().take(2000).collect::<String>()),
        );
        add(&mut plain, &text);
    }
    // 有的信文字版只写一句“请用支持 HTML 的软件打开”
    let count = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
    let (a, b) = (count(&plain), count(&html));
    let hollow = a == 0 || a < 200 && b > a * 3;
    (if hollow && b > 0 { html } else { plain }, links)
}

fn add(to: &mut String, more: &str) {
    if !to.is_empty() && !more.is_empty() {
        to.push_str("\n\n");
    }
    to.push_str(more);
}

/// 一部分文字，转成 UTF-8。
fn text_of(p: &MessagePart) -> String {
    let raw = p.decoded();
    let named = p.content_type().and_then(|c| c.attribute("charset"));
    let named = named.map(String::from).or_else(|| match p.kind() {
        PartKind::Html => said_inside(&raw),
        _ => None,
    });
    decode(&raw, named.as_deref())
}

/// 网页自己写的编码。
fn said_inside(raw: &[u8]) -> Option<String> {
    let start = raw.get(..2048).unwrap_or(raw).to_ascii_lowercase();
    let start = String::from_utf8_lossy(&start).into_owned();
    let (_, after) = start.split_once("charset=")?;
    let after = after.trim_start_matches(['"', '\'', ' ']);
    let end = after.find(|c: char| !c.is_ascii_alphanumeric() && !"-_".contains(c));
    let name = &after[..end.unwrap_or(after.len())];
    (!name.is_empty()).then(|| name.into())
}

fn decode(raw: &[u8], named: Option<&str>) -> String {
    let utf8 = std::str::from_utf8(raw).ok();
    if let Some(s) = utf8 {
        // 写着 gb2312、其实是 UTF-8 的很常见；反过来碰巧全都合法的，只可能很短
        let wide = s.chars().filter(|c| !c.is_ascii()).take(4).count();
        if wide >= 4 || named.is_none() {
            return s.into();
        }
    }
    let Some(c) = named.and_then(|n| Charset::from_label(n.trim().as_bytes())) else {
        return guess(raw).into_owned();
    };
    let (s, bad) = c.decode_checked(raw);
    // “us-ascii”“iso-8859-1” 都按它解
    if c == Charset::Windows1252 && !raw.is_ascii() {
        // 什么字节都解得通，写错了也看不出：明明是东亚文字的，当作没写对
        let e = detect(raw, None);
        let (other, wrong) = e.decode_without_bom_handling(raw);
        return match EAST.contains(&e) && !wrong {
            true => other.into_owned(),
            false => s.into_owned(),
        };
    }
    if !bad {
        return s.into_owned();
    }
    // 坏了几个字的，还是照写的解，除非猜的坏得更少
    let count = |s: &str| s.matches('\u{fffd}').count();
    let guessed = guess(raw);
    match count(&s) <= count(&guessed) {
        true => s.into_owned(),
        false => guessed.into_owned(),
    }
}

const EAST: &[&Encoding] = &[GBK, BIG5, SHIFT_JIS, EUC_JP, EUC_KR];

fn detect(raw: &[u8], tld: Option<&[u8]>) -> &'static Encoding {
    let mut d = EncodingDetector::new(Iso2022JpDetection::Deny);
    d.feed(raw, true);
    d.guess(tld, Utf8Detection::Allow)
}

/// 没写编码时猜。先当是中文的。
fn guess(raw: &[u8]) -> Cow<'_, str> {
    detect(raw, Some(b"cn")).decode_without_bom_handling(raw).0
}

/// 信头应该只有 ASCII 或 UTF-8，有的直接写了 GBK。
fn readable(head: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(head) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => guess(head),
    }
}

/// 一行字：主题、名字。
fn line(s: &str, most: usize) -> String {
    let s: String = s.chars().take(4 * MAX_NAME + 1).collect();
    let s = tidy(&s).split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&s, most)
}

/// 去掉看不见的字和多余的空行。
fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut empty = 0;
    for l in s.split('\n') {
        let mut l2 = String::with_capacity(l.len());
        for c in l.chars() {
            match c {
                '\t' => l2.push('\t'),
                // 连接符：表情、一些文字里要用；广告信在空白里成串地放
                '\u{200c}' | '\u{200d}' => {
                    if l2.chars().next_back().is_some_and(|p| !p.is_whitespace()) {
                        l2.push(c);
                    }
                }
                '\u{ad}' | '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}'
                | '\u{ffa0}' => {}
                c if is_deceptive(c) => {}
                '\u{3000}' => l2.push(c),
                c if c.is_whitespace() => l2.push(' '),
                c => l2.push(c),
            }
        }
        let l2 = l2.trim_end_matches(|c: char| c.is_whitespace() || "\u{200c}\u{200d}".contains(c));
        if l2.is_empty() {
            empty += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if empty > 0 { "\n\n" } else { "\n" });
        }
        empty = 0;
        out.push_str(l2);
    }
    out
}

/// 网页转成文字。
fn page(html: &str, links: &mut Vec<String>) -> String {
    let count = |s: &str| s.chars().filter(|c| !c.is_whitespace()).take(1000).count();
    let seen = tidy(&html_to_text(&visible(html, links)));
    if count(&seen) < 20 {
        // 几乎都“看不见”：多半是我们没看懂它的样式
        let all = tidy(&html_to_text(html));
        if count(&all) > 200 {
            return all;
        }
    }
    seen
}

struct Tag<'a> {
    name: String,
    close: bool,
    /// 名字后面的部分
    rest: &'a str,
    /// 在整篇里从哪里到哪里
    from: usize,
    to: usize,
}

/// 从 `at` 往后的下一个标签。注释、脚本和样式里的不算。
fn next_tag(html: &str, mut at: usize) -> Option<Tag<'_>> {
    let b = html.as_bytes();
    loop {
        let from = at + b.get(at..)?.iter().position(|c| *c == b'<')?;
        let after = html.get(from + 1..)?;
        if let Some(c) = after.strip_prefix("!--") {
            at = html.len() - c.len() + c.find("-->")? + 3;
            continue;
        }
        let close = after.starts_with('/');
        let start = from + 1 + usize::from(close);
        let len = (b[start..].iter()).take_while(|c| c.is_ascii_alphanumeric() || **c == b':');
        let len = len.count();
        if len == 0 {
            at = from + 1;
            continue;
        }
        // 引号里的 `>` 不算结束
        let mut quote = 0u8;
        let end = b[start..].iter().position(|c| {
            match (quote, *c) {
                (0, b'"' | b'\'') => quote = *c,
                (0, b'>') => return true,
                (q, c) if q == c => quote = 0,
                _ => {}
            }
            false
        });
        // 引号没写完的，就近结束
        let end = end.or_else(|| b[start..].iter().position(|c| *c == b'>'))? + start;
        let name = html[start..start + len].to_ascii_lowercase();
        if !close && matches!(name.as_str(), "script" | "style") {
            let stop = format!("</{name}");
            let rest = &b[end..];
            at = end
                + (rest.windows(stop.len()))
                    .position(|w| w.eq_ignore_ascii_case(stop.as_bytes()))?;
            continue;
        }
        return Some(Tag {
            name,
            close,
            rest: &html[start + len..end],
            from,
            to: end + 1,
        });
    }
}

/// 标签里 `name` 的值。
fn attribute(rest: &str, name: &str) -> Option<String> {
    let b = rest.as_bytes();
    let mut at = 0;
    while at < b.len() {
        while b
            .get(at)
            .is_some_and(|c| c.is_ascii_whitespace() || *c == b'/')
        {
            at += 1;
        }
        let from = at;
        while b
            .get(at)
            .is_some_and(|c| !c.is_ascii_whitespace() && !b"=/".contains(c))
        {
            at += 1;
        }
        let found = b[from..at].eq_ignore_ascii_case(name.as_bytes());
        while b.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let mut value = "";
        if b.get(at) == Some(&b'=') {
            at += 1;
            while b.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            let quote = b.get(at).copied().filter(|c| b"\"'".contains(c));
            let from = at + usize::from(quote.is_some());
            let end = b
                .get(from..)
                .unwrap_or_default()
                .iter()
                .position(|c| match quote {
                    Some(q) => *c == q,
                    None => c.is_ascii_whitespace(),
                });
            let to = end.map_or(b.len(), |e| from + e);
            value = rest.get(from..to).unwrap_or_default();
            at = to + usize::from(quote.is_some());
        } else if from == at {
            at += 1;
        }
        if found {
            return Some(value.into());
        }
    }
    None
}

/// 没有结束标签的。
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
/// 又开一个同名的，前一个就算结束了。
const ONE_AT_A_TIME: &[&str] = &["p", "li", "tr", "td", "th", "dt", "dd", "option"];
/// 最多记多少层。
const MAX_OPEN: usize = 500;

/// 去掉写明不显示的部分，记下链接。只看标签自己的样式，写在别处的看不出。
fn visible(html: &str, links: &mut Vec<String>) -> String {
    // 正开着的：名字；写明不显示的，从哪里开始
    let mut open: Vec<(String, Option<usize>)> = vec![];
    let mut unseen: Vec<(usize, usize)> = vec![];
    let mut at = 0;
    while let Some(t) = next_tag(html, at) {
        at = t.to;
        let last = open.iter().rposition(|(n, _)| *n == t.name);
        let ends = match t.close {
            true => last,
            false => last.filter(|i| i + 1 == open.len() && ONE_AT_A_TIME.contains(&&*t.name)),
        };
        if let Some(i) = ends {
            // 里面没写结束的也一起结束。没有写结束的，藏着的部分到这里为止
            let end = if t.close { t.to } else { t.from };
            unseen.extend(open.drain(i..).filter_map(|(_, from)| Some((from?, end))));
        }
        if t.close || VOID.contains(&&*t.name) {
            continue;
        }
        if t.name == "a" && links.len() < MAX_LINKS {
            links.extend(attribute(t.rest, "href").map(|l| l.chars().take(2000).collect()));
        }
        if open.len() < MAX_OPEN {
            open.push((t.name, hidden(t.rest).then_some(t.from)));
        }
    }
    unseen.sort_unstable();
    let mut out = String::with_capacity(html.len());
    let mut kept = 0;
    for (from, to) in unseen {
        // 套在里面的已经去掉了
        if from >= kept {
            out.push_str(&html[kept..from]);
            // 前后的字不要粘在一起
            out.push(' ');
        }
        kept = kept.max(to);
    }
    out.push_str(&html[kept..]);
    out
}

fn hidden(rest: &str) -> bool {
    if attribute(rest, "hidden").is_some() {
        return true;
    }
    let Some(style) = attribute(rest, "style") else {
        return false;
    };
    let style: String = style.chars().filter(|c| !c.is_whitespace()).collect();
    style.to_ascii_lowercase().split(';').any(|one| {
        let Some((what, how)) = one.split_once(':') else {
            return false;
        };
        let how = how.trim_end_matches("!important");
        let zero = || {
            let n = how.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
            n.parse::<f64>().is_ok_and(|n| n == 0.0)
        };
        match what {
            "display" => how == "none",
            "visibility" => how == "hidden",
            "mso-hide" => how == "all",
            "font-size" | "opacity" => zero(),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests;
