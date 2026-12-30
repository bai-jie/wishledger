//! 看懂一封信：信头、正文、有哪些附件。
//!
//! 信是别人写的，格式又杂，所以只在沙箱的子进程里解析（child.rs），做法和看图片一样。
//! 这一侧只定交过去、拿回来的是什么，再核对一遍长度。

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::MailError;
use crate::{
    builtin::edit::base64,
    helper::Helper,
    sandbox::{self, SandboxLimits, Stop, StoppedBy},
};

/// 主题、名字、附件名最多多少个字。
pub(super) const MAX_NAME: usize = 300;
/// 正文转成文字后最多多少字节，超过的不给。
pub(super) const MAX_TEXT: usize = 200_000;
/// 收件人、抄送各最多列这么多个。
pub(super) const MAX_PEOPLE: usize = 50;
/// 附件最多列这么多个。
pub(super) const MAX_ATTACHMENTS: usize = 100;
const MEMORY: usize = 256 << 20;
const TIME: Duration = Duration::from_secs(15);
/// 一批信头平常几毫秒就好。
const HEADS_TIME: Duration = Duration::from_secs(5);

/// 交给子进程的一件事。原样的内容都是 base64。
#[derive(Serialize, Deserialize)]
pub(crate) enum LetterJob {
    /// 一批信头
    Heads(Vec<String>),
    /// 一封信；`parts`：太大，只取了开头的，邮箱说它有哪几部分
    Letter {
        data: String,
        parts: Option<Vec<PartSpec>>,
    },
    /// 整封里的第几部分
    Attachment { data: String, number: u32 },
    /// 单独取来的一部分
    Part { data: String, encoding: String },
}

/// 邮箱说的一部分，最里面的一层。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PartSpec {
    /// 取它时怎么写，如 `2.1`
    pub path: String,
    /// 如 `application/pdf`
    pub kind: String,
    pub encoding: String,
    /// 编码以后多大
    pub size: u64,
    /// `Content-Type` 的参数
    pub params: Vec<(String, String)>,
    /// `Content-Disposition` 和它的参数
    pub disposition: Option<(String, Vec<(String, String)>)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Person {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    pub from: Person,
    pub subject: String,
    /// 信里写的时间，不可信
    pub date_ms: Option<i64>,
    /// 像验证码、重置密码这类，见 private.rs
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Attached {
    /// 是第几部分，从 1 开始；取它时用
    pub number: u32,
    pub name: String,
    pub kind: String,
    /// 解开后多大。只取了开头的信里是估的
    pub size: u64,
    /// 插在正文里的图片
    pub inline: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Letter {
    /// `sensitive` 连正文也看过了
    pub head: Head,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    pub text: String,
    pub truncated: bool,
    pub attachments: Vec<Attached>,
    /// 附件没有列全
    pub more_attachments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Taken {
    /// base64
    pub data: String,
    pub name: String,
    pub kind: String,
    /// 整封信像不像验证码这类；单独取来的部分看不出，填假
    pub sensitive: bool,
}

/// 能在哪里解析。
#[derive(Clone, Copy)]
pub(super) struct Reader<'a> {
    pub helper: Option<&'a Helper>,
    pub stop: Stop<'a>,
}

impl Reader<'_> {
    /// 看不懂的那几封，名字和主题都是空的。
    pub fn heads(self, raw: &[Vec<u8>]) -> Result<Vec<Head>, MailError> {
        match self.heads_at_once(raw) {
            // 分开再看：一封坏的不能让别的都列不出来
            Err(MailError::Unreadable(_)) if raw.len() > 1 => {
                let (a, b) = raw.split_at(raw.len() / 2);
                Ok([self.heads(a)?, self.heads(b)?].concat())
            }
            Err(MailError::Unreadable(_)) => Ok(vec![Head::default()]),
            r => r,
        }
    }

    fn heads_at_once(self, raw: &[Vec<u8>]) -> Result<Vec<Head>, MailError> {
        if raw.is_empty() {
            return Ok(vec![]);
        }
        let job = LetterJob::Heads(raw.iter().map(|b| base64(b)).collect());
        let out: Vec<Head> = self.ask(job, raw.len() * 8 * 1024, HEADS_TIME)?;
        match out.len() == raw.len() && out.iter().all(Head::fits) {
            true => Ok(out),
            false => Err(unclear()),
        }
    }

    pub fn letter(self, raw: &[u8], parts: Option<Vec<PartSpec>>) -> Result<Letter, MailError> {
        let data = base64(raw);
        let out: Letter = self.ask(LetterJob::Letter { data, parts }, 8 << 20, TIME)?;
        let fits = out.head.fits()
            && out.text.len() <= MAX_TEXT
            && out.to.len().max(out.cc.len()) <= MAX_PEOPLE
            && out.to.iter().chain(&out.cc).all(Person::fits)
            && out.attachments.len() <= MAX_ATTACHMENTS
            && (out.attachments.iter()).all(|a| short(&a.name) && short(&a.kind));
        fits.then_some(out).ok_or_else(unclear)
    }

    /// `most`：解开后最多多少字节。
    pub fn attachment(self, raw: &[u8], number: u32, most: u64) -> Result<Taken, MailError> {
        let data = base64(raw);
        let t = self.taken(LetterJob::Attachment { data, number }, most)?;
        t.ok_or_else(|| no_attachment(number))
    }

    pub fn part(self, raw: &[u8], encoding: &str, most: u64) -> Result<Taken, MailError> {
        let (data, encoding) = (base64(raw), encoding.into());
        self.taken(LetterJob::Part { data, encoding }, most)?
            .ok_or_else(unclear)
    }

    fn taken(self, job: LetterJob, most: u64) -> Result<Option<Taken>, MailError> {
        let Some(out) = self.ask::<Option<Taken>>(job, 32 << 20, TIME)? else {
            return Ok(None);
        };
        let bytes = out.data.len() as u64 / 4 * 3;
        if bytes > most + 3 {
            return Err(MailError::TooBig(format!(
                "附件超过 {} MB，读不了",
                most / 1_000_000
            )));
        }
        match short(&out.name) && short(&out.kind) {
            true => Ok(Some(out)),
            false => Err(unclear()),
        }
    }

    fn ask<T: for<'d> Deserialize<'d>>(
        self,
        job: LetterJob,
        most: usize,
        time: Duration,
    ) -> Result<T, MailError> {
        let limits = SandboxLimits {
            memory: MEMORY,
            message_bytes: most,
        };
        let out = sandbox::read_letter(self.helper, job, &limits, time, self.stop).map_err(
            |e| match e.by {
                StoppedBy::App => MailError::Unreadable(e.reason),
                StoppedBy::Limit => {
                    MailError::Unreadable("这封邮件读不了：看懂它用的内存或时间超过上限".into())
                }
                _ => match (self.stop)() {
                    Some(why) => MailError::Stopped(why),
                    None => MailError::Failed(format!("邮件没有读成：{}", e.reason)),
                },
            },
        )?;
        serde_json::from_value(out).map_err(|_| unclear())
    }
}

pub(super) fn no_attachment(number: u32) -> MailError {
    MailError::Gone(format!("这封邮件没有编号是 {number} 的附件"))
}

fn unclear() -> MailError {
    MailError::Unreadable("邮件没有读成：结果看不懂".into())
}

/// 截短时会多一个省略号。
fn short(s: &str) -> bool {
    s.chars().take(MAX_NAME + 2).count() <= MAX_NAME + 1
}

impl Person {
    fn fits(&self) -> bool {
        short(&self.name) && short(&self.address)
    }
}

impl Head {
    fn fits(&self) -> bool {
        self.from.fits() && short(&self.subject)
    }
}
