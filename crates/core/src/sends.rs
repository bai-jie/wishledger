//! 往网站提交过什么（`net.send`）：同一件事不提交两次。
//!
//! 每次提交在连接之前先占一行，按 `key` 认是不是同一件事：
//! - 应用写了 `once`：同一个应用、方法、网址、编号，以后的运行也算；
//! - 没写：只在同一次运行里认，按内容和它是第几个相同的。没等到答复后重新运行、
//!   计划执行到一半中断后重新预演，都算原来的那一次（`sent_from`）。
//!
//! 提交成功的不再提交，直接给出那次的回复；不知道有没有成功的，再问过用户才能再来。
//! 行里只有校验和，没有内容，所以清除应用的数据、删除内容时留着，卸载时删掉。

use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use crate::{
    capability::{NetSendArgs, NetSendReply, SendResult, to_value},
    core::Core,
    ledger::DbResult,
    review::hash,
    types::{ErrorCode, RequestError, RequestResult},
};

const DAY: i64 = 86_400_000;
/// 没写 `once` 的只在重新运行时有用，而没等到答复的最多留 7 天。
const KEEP: i64 = 30 * DAY;
const ONCE: &str = "once:";

/// 一次运行里往网站提交的情况。它请求别的应用引起的运行共用。
#[derive(Default)]
pub(crate) struct InRun {
    /// 最初是哪一次：`event:编号` 或 `plan:编号`
    origin: String,
    /// 一样的内容到现在有几个
    same: Mutex<BTreeMap<String, u32>>,
    count: AtomicU32,
}

impl InRun {
    pub fn of(origin: String) -> Self {
        Self {
            origin,
            ..Self::default()
        }
    }

    fn nth(&self, what: &str) -> u32 {
        let mut same = self.same.lock().unwrap();
        let n = same.entry(what.into()).or_default();
        *n += 1;
        *n
    }
}

/// 以前有没有提交过。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Before {
    No,
    /// 提交成功了，是哪个请求
    Done(i64),
    /// 发出去过，不知道有没有成功
    Unknown(i64),
}

#[derive(Debug, Clone)]
pub(crate) struct Sending {
    pub key: String,
    pub before: Before,
}

/// 占住了没有。
pub(crate) enum Claim {
    /// 可以发了；带给服务的防重复编号
    Go(String),
    /// 刚刚已经提交过
    Done(i64),
    /// 刚刚有一次不知道有没有成功，或正在发
    Unknown,
    /// 24 小时内的次数用完了
    Full,
}

/// 提交的结局。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Outcome {
    /// 对方收下了
    Done(u16),
    /// 没有发出去，或对方明确没有收
    No,
}

/// 从状态码看对方收下了没有；看不出来的没有。
pub(crate) fn outcome_of(status: u16) -> Option<Outcome> {
    match status {
        // 对方出错时，可能已经做了一半
        408 | 500.. => None,
        // 换个地方重发才算数的转向，和对方不收的
        301 | 307 | 308 | 400.. => Some(Outcome::No),
        _ => Some(Outcome::Done(status)),
    }
}

/// 重新运行：新的事件算原来的那一次。
pub(crate) fn rerun(
    tx: &Transaction,
    event: i64,
    app: &str,
    origin: &str,
    now: i64,
) -> DbResult<()> {
    tx.execute(
        "INSERT OR REPLACE INTO sent_from(what, app, origin, time) VALUES(?1, ?2, ?3, ?4)",
        params![format!("event:{event}"), app, origin, now],
    )?;
    Ok(())
}

/// 执行到一半中断的计划：这个应用下一份计划算同一次。
pub(crate) fn plans_interrupted(tx: &Transaction, now: i64) -> DbResult<()> {
    tx.execute(
        "INSERT OR IGNORE INTO sent_from(what, app, origin, time)
         SELECT 'plan:' || p.app, p.app, 'plan:' || r.parent_id, ?1
         FROM plans p JOIN records r ON r.id = json_extract(p.body, '$.run_id')
         WHERE p.status = 'executing' AND r.parent_id IS NOT NULL",
        [now],
    )?;
    Ok(())
}

pub(crate) fn plan_done(tx: &Transaction, app: &str) -> DbResult<usize> {
    tx.execute(
        "DELETE FROM sent_from WHERE what = ?1",
        [format!("plan:{app}")],
    )
}

impl Core {
    fn origin_or(&self, what: String, own: String) -> DbResult<String> {
        let found = self.store.tx(|tx| {
            tx.prepare_cached("SELECT origin FROM sent_from WHERE what = ?1")?
                .query_row([what], |r| r.get(0))
                .optional()
        })?;
        Ok(found.unwrap_or(own))
    }

    pub(crate) fn origin_of_event(&self, event: i64) -> DbResult<String> {
        self.origin_or(format!("event:{event}"), format!("event:{event}"))
    }

    /// `command`：引起这次预演的命令。
    pub(crate) fn origin_of_plan(&self, app: &str, command: i64) -> DbResult<String> {
        self.origin_or(format!("plan:{app}"), format!("plan:{command}"))
    }

    /// 这个请求是哪件事，以前提交过没有。每个请求只能算一次。
    pub(crate) fn sending(
        &self,
        app: &str,
        a: &NetSendArgs,
        run: &InRun,
    ) -> RequestResult<Sending> {
        let url = url::Url::parse(&a.url).map_or_else(|_| a.url.clone(), |u| u.to_string());
        let s = match &a.once {
            Some(once) => {
                let what = json!([a.method, url, once]);
                self.sent_before(app, format!("{ONCE}{}", hash(&what)))
            }
            None => {
                let what = format!("{}:{}:", run.origin, hash(&to_value(a)));
                let n = run.nth(&format!("{app}:{what}"));
                self.sent_before_like(app, &what, n)
            }
        }
        .map_err(crate::broker::internal)?;
        if !matches!(s.before, Before::Done(_)) {
            let most = self.limits().sends;
            if run.count.fetch_add(1, Ordering::Relaxed) >= most {
                return Err(full(format!("一次运行最多往网站提交 {most} 次")));
            }
            let now = self.steady_now().map_err(crate::broker::internal)?;
            let tries = self.store.tx(|tx| tries(tx, app, now));
            if tries.map_err(crate::broker::internal)? >= self.limits().sends_per_day {
                return Err(self.too_many_sends());
            }
        }
        Ok(s)
    }

    pub(crate) fn too_many_sends(&self) -> RequestError {
        let most = self.limits().sends_per_day;
        full(format!("一个应用 24 小时内最多往网站提交 {most} 次"))
    }

    pub(crate) fn sent_before(&self, app: &str, key: String) -> DbResult<Sending> {
        let before = self.store.tx(|tx| row(tx, app, &key))?;
        Ok(Sending {
            before: before.map_or(Before::No, |r| r.before()),
            key,
        })
    }

    /// 没写 `once` 的：同一次里一样的内容，只要有一个不知道有没有成功，就先弄清它。
    fn sent_before_like(&self, app: &str, what: &str, n: u32) -> DbResult<Sending> {
        // `what` 以冒号结尾，后面是第几个
        let end = format!("{what}:");
        let unknown: Option<(String, i64)> = self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT key, request FROM sends
                 WHERE app = ?1 AND key >= ?2 AND key < ?3 AND state = 'unknown'",
            )?
            .query_row([app, what, &end], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
        })?;
        match unknown {
            Some((key, request)) => Ok(Sending {
                key,
                before: Before::Unknown(request),
            }),
            None => self.sent_before(app, format!("{what}{n}")),
        }
    }

    /// 连接之前占住。`again`：用户知道那一次不知道有没有成功，同意再来。
    pub(crate) fn claim_send(
        &self,
        app: &str,
        key: &str,
        request: i64,
        again: Option<i64>,
    ) -> DbResult<Claim> {
        let now = self.steady_now()?;
        let mut new = [0; 16];
        getrandom::fill(&mut new).map_err(|e| {
            rusqlite::Error::ToSqlConversionFailure(format!("取不到随机数：{e}").into())
        })?;
        let new: String = new.iter().map(|b| format!("{b:02x}")).collect();
        let most = self.limits().sends_per_day;
        self.store.tx(|tx| {
            let old = row(tx, app, key)?;
            // 同一次再来，编号不变，服务自己也认得出；对方明确没收的，算新的一次
            let service_key = match &old {
                Some(r) => match r.before() {
                    Before::Done(request) => return Ok(Claim::Done(request)),
                    Before::Unknown(x) if again != Some(x) => return Ok(Claim::Unknown),
                    Before::Unknown(_) => r.service_key.clone(),
                    Before::No => new,
                },
                None => new,
            };
            if tries(tx, app, now)? >= most {
                return Ok(Claim::Full);
            }
            tx.execute(
                "INSERT INTO sends(app, key, request, time, state, service_key)
                 VALUES(?1, ?2, ?3, ?4, 'unknown', ?5)
                 ON CONFLICT(app, key) DO UPDATE SET request = excluded.request, time = excluded.time,
                   tries = tries + 1, state = 'unknown', status = NULL, service_key = excluded.service_key",
                params![app, key, request, now, service_key],
            )?;
            Ok(Claim::Go(service_key))
        })
    }

    pub(crate) fn sent(&self, app: &str, key: &str, request: i64, o: Outcome) -> DbResult<()> {
        let (state, status) = match o {
            Outcome::Done(s) => ("done", Some(s)),
            Outcome::No => ("no", None),
        };
        self.store.tx(|tx| {
            tx.execute(
                "UPDATE sends SET state = ?4, status = ?5 WHERE app = ?1 AND key = ?2 AND request = ?3",
                params![app, key, request, state, status],
            )?;
            Ok(())
        })
    }

    /// 那次提交的回复。内容清理、删除了的，只剩状态码。
    pub(crate) fn sent_reply(&self, app: &str, request: i64) -> DbResult<NetSendReply> {
        let r = self
            .store
            .records(
                "request_id = ?1 AND type = 'reply' ORDER BY id DESC LIMIT 1",
                [request],
            )?
            .pop();
        let kept = r
            .and_then(|r| self.store.resolve(&r, "").ok())
            .and_then(|mut b| serde_json::from_value(b["reply"]["ok"].take()).ok());
        if let Some(r) = kept {
            return Ok(NetSendReply {
                result: SendResult::AlreadySent,
                ..r
            });
        }
        let status: Option<u16> = self.store.tx(|tx| {
            tx.query_row(
                "SELECT status FROM sends WHERE app = ?1 AND request = ?2",
                params![app, request],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten)
        })?;
        Ok(NetSendReply {
            status: status.unwrap_or(200),
            result: SendResult::AlreadySent,
            location: None,
            content_type: None,
            body: String::new(),
            incomplete: false,
        })
    }

    pub(crate) fn purge_sends(&self) -> DbResult<()> {
        let before = self.steady_now()? - KEEP;
        self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM sends WHERE time < ?1 AND substr(key, 1, length(?2)) <> ?2",
                params![before, ONCE],
            )?;
            tx.execute("DELETE FROM sent_from WHERE time < ?1", [before])?;
            Ok(())
        })
    }
}

fn full(m: String) -> RequestError {
    RequestError::new(ErrorCode::LimitExceeded, m)
}

struct Row {
    request: i64,
    state: String,
    service_key: String,
}

impl Row {
    fn before(&self) -> Before {
        match self.state.as_str() {
            "done" => Before::Done(self.request),
            "no" => Before::No,
            _ => Before::Unknown(self.request),
        }
    }
}

fn row(tx: &Transaction, app: &str, key: &str) -> DbResult<Option<Row>> {
    tx.prepare_cached("SELECT request, state, service_key FROM sends WHERE app = ?1 AND key = ?2")?
        .query_row([app, key], |r| {
            Ok(Row {
                request: r.get(0)?,
                state: r.get(1)?,
                service_key: r.get(2)?,
            })
        })
        .optional()
}

/// 24 小时内试过几次。
fn tries(tx: &Transaction, app: &str, now: i64) -> DbResult<u32> {
    tx.prepare_cached("SELECT COALESCE(SUM(tries), 0) FROM sends WHERE app = ?1 AND time > ?2")?
        .query_row(params![app, now - DAY], |r| r.get(0))
}

/// 已经提交过的，放进预演结果的 `data`。
pub(crate) fn already(data: &Value) -> bool {
    data["already_sent"] == true
}
/// 上次不知道有没有成功，这次要再来的是哪个请求。
pub(crate) fn again(data: &Value) -> Option<i64> {
    data["again"].as_i64()
}
