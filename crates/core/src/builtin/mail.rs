//! `mail/main`：应用能请求的三种读邮件的能力。登录、连接、看懂一封信都在 `mail/`，这里没有一处会改邮箱。
//!
//! 像验证码、重置密码的邮件默认不给：列出来时只给个数，直接读的拒绝。认不全，见 `mail/private.rs`。

use std::{cell::Cell, sync::atomic::Ordering};

use serde_json::Value;

use super::{
    BuiltinActor, Cx, FileRead, Reconciled,
    changes::sha256,
    edit::{MAX_RAW, too_much},
};
use crate::{
    capability::{
        MAIL_LIST, MAIL_READ, MailAttachmentArgs, MailAttachmentInfo, MailAttachmentReply,
        MailListArgs, MailListReply, MailReadArgs, MailReadReply, parse, to_value,
    },
    contract_value::unbase64,
    mail::{Mail, MailId, Place, Search},
    types::{ErrorCode, Preview, RequestError, RequestResult, Resource},
};

/// 没有写要几封时。
const USUAL: u32 = 50;

pub struct MailActor;

fn invalid(m: &str) -> RequestError {
    RequestError::new(ErrorCode::InvalidArgs, m)
}

fn place(mailbox: &str) -> RequestResult<Place> {
    let m = "mailbox 要写“邮箱”类型设置的值，如 context.settings.inbox";
    Place::read(mailbox).ok_or_else(|| invalid(m))
}

fn mail_id(id: &str) -> RequestResult<MailId> {
    let m = "id 要写 mail.list 或 mail.received 给的编号，原样写";
    MailId::read(id).ok_or_else(|| invalid(m))
}

/// 像验证码的不给。`mail.list` 里只有主题看不出来的，读了正文才知道。
fn private(cx: &Cx, sensitive: bool) -> RequestResult<()> {
    match sensitive && !gives_all(cx)? {
        true => Err(RequestError::new(
            ErrorCode::Denied,
            "这封邮件像是验证码、重置密码或登录提醒，默认不给应用看；用户可以在应用的权限里打开",
        )),
        false => Ok(()),
    }
}

fn gives_all(cx: &Cx) -> RequestResult<bool> {
    (cx.core.gives_sensitive(cx.app_id)).map_err(crate::broker::internal)
}

/// 读到的正文和附件，和读文件合起来算上限。
fn count(cx: &Cx, bytes: u64) -> RequestResult<()> {
    let most = cx.core.limits().file_bytes;
    match cx.file_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes > most {
        true => Err(too_much(cx)),
        false => Ok(()),
    }
}

fn list(cx: &Cx, a: &MailListArgs) -> RequestResult<MailListReply> {
    let place = place(&a.mailbox)?;
    let id = |s: &Option<String>| s.as_deref().map(mail_id).transpose();
    let low = |s: &Option<String>| {
        let s = s.as_deref().map(|s| s.trim().to_lowercase());
        s.filter(|s| !s.is_empty())
    };
    let (from, subject) = (low(&a.from), low(&a.subject));
    let gives_all = gives_all(cx)?;
    let hidden = Cell::new(0);
    let wanted = |m: &Mail| {
        let head = &m.head;
        let has = |text: &str, x: &Option<String>| {
            x.as_ref().is_none_or(|x| text.to_lowercase().contains(x))
        };
        let in_time = (!a.unread || m.unread) && a.until_ms.is_none_or(|t| m.received_ms < t);
        // 不给的有几封，不看应用写的发件人和主题：不然反复换着字去问，能猜出主题里的验证码
        if head.sensitive && !gives_all {
            hidden.set(hidden.get() + u32::from(in_time));
            return false;
        }
        in_time
            && (has(&head.from.name, &from) || has(&head.from.address, &from))
            && has(&head.subject, &subject)
    };
    let search = Search {
        after: id(&a.after)?,
        before: id(&a.before)?,
        since_ms: a.since_ms,
        wanted: &wanted,
        most: a.limit.unwrap_or(USUAL) as usize,
    };
    let found = cx.core.find_mails(&place, &search, cx.cancelled)?;
    Ok(MailListReply {
        mails: found.mails.into_iter().map(Mail::item).collect(),
        next: found.next.map(|id| id.to_string()),
        hidden: hidden.get(),
    })
}

fn read(cx: &Cx, a: &MailReadArgs) -> RequestResult<MailReadReply> {
    let (mail, letter) = (cx.core).read_mail(&place(&a.mailbox)?, mail_id(&a.id)?, cx.cancelled)?;
    private(cx, letter.head.sensitive)?;
    count(cx, letter.text.len() as u64)?;
    let m = mail.item();
    let files = letter.attachments.into_iter().map(|a| MailAttachmentInfo {
        number: a.number,
        name: a.name,
        r#type: a.kind,
        size: a.size,
        inline: a.inline,
    });
    Ok(MailReadReply {
        id: m.id,
        from: m.from,
        to: letter.to.into_iter().map(Into::into).collect(),
        cc: letter.cc.into_iter().map(Into::into).collect(),
        subject: m.subject,
        received_ms: m.received_ms,
        unread: m.unread,
        text: letter.text,
        truncated: letter.truncated,
        attachments: files.collect(),
        more_attachments: letter.more_attachments,
    })
}

fn attachment(cx: &Cx, a: &MailAttachmentArgs) -> RequestResult<MailAttachmentReply> {
    if cx.file_bytes.load(Ordering::Relaxed) > cx.core.limits().file_bytes {
        return Err(too_much(cx));
    }
    let (place, id) = (place(&a.mailbox)?, mail_id(&a.id)?);
    let (mail, t) = (cx.core).mail_attachment(&place, id, a.number, MAX_RAW, cx.cancelled)?;
    private(cx, mail.head.sensitive || t.sensitive)?;
    let raw = unbase64(&t.data).ok_or(RequestError::failed("读到的内容不完整"))?;
    let size = raw.len() as u64;
    if size > MAX_RAW {
        return Err(RequestError::new(ErrorCode::LimitExceeded, "附件超过 3 MB"));
    }
    count(cx, size)?;
    let _ = cx.read.set(FileRead {
        size,
        sha256: sha256(&raw),
        shrunk: None,
        partial: false,
    });
    Ok(MailAttachmentReply {
        data: t.data,
        size,
        name: t.name,
        r#type: t.kind,
    })
}

impl BuiltinActor for MailActor {
    fn id(&self) -> &'static str {
        "mail/main"
    }

    /// 不去连邮箱：有没有这封信，执行时才知道。
    fn preview(&self, _cx: &Cx, capability: &str, args: &Value) -> Preview {
        let mailbox = args["mailbox"].as_str().unwrap_or_default();
        let shown = Place::shown(mailbox);
        let summary = match capability {
            MAIL_LIST => format!("看 {shown}里有哪些邮件"),
            MAIL_READ => format!("读 {shown}里的一封邮件"),
            _ => format!("取 {shown}里一封邮件的附件"),
        };
        let behavior = format!("{capability} {mailbox}");
        let p = match place(mailbox) {
            Ok(_) => Preview::ok(summary, behavior, Value::Null),
            Err(e) => Preview::failed(summary, e),
        };
        p.resources(vec![Resource::Mailbox(mailbox.into())])
    }

    fn execute(&self, cx: &Cx, capability: &str, args: &Value, _: &Preview) -> RequestResult {
        match capability {
            MAIL_LIST => list(cx, &parse(args)?).map(|r| to_value(&r)),
            MAIL_READ => read(cx, &parse(args)?).map(|r| to_value(&r)),
            _ => attachment(cx, &parse(args)?).map(|r| to_value(&r)),
        }
    }

    fn reconcile(&self, _cx: &Cx, _capability: &str, _data: &Value) -> Reconciled {
        Reconciled::NotExecuted
    }
}
