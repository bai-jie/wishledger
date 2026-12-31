//! 往网站提交过什么（`net.send`）：同一件事不提交两次。
//!
//! 每次提交在连接之前先占一行，按 `key` 认是不是同一件事：
//! - 应用写了 `once`：同一个应用、方法、网址、编号，以后的运行也算。编号是请求它的应用给的
//!   （见 `numbered_by`），还要是同一个应用给的；
//! - 没写：只在同一次运行里认，按内容和它是第几个相同的。没等到答复后重新运行、
//!   计划执行到一半中断后重新预演，都算原来的那一次（`sent_from`）。
//!
//! 提交成功的不再提交，直接给出那次的回复；不知道有没有成功的，再问过用户才能再来。
//!
//! 没有逐条问过用户的提交另外数次数（`auto_sends`），到了用户定的上限就回到每次都问；
//! 他选了不限就不问，特别多时通知他一声（`many_sends`）。“允许”按由谁请求出来的分开选，次数也分开数。
//! 清单写了一次运行最多几次的（`per_run`），不管问没问过都数（`run_sends`）：自动提交的在上面那个
//! 事务里先占一次，问过的在 `claim_send` 里占；同一次运行（`origin`）重新运行、重启以后接着数。
//! 行里只有校验和，没有内容，所以清除应用的数据、删除内容时留着，卸载时删掉。

use std::{collections::BTreeMap, sync::Mutex};

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    approver::{Approver, Choice, DecideRequest, Requester, requesters, rules_in},
    broker::Asker,
    capability::{self, NetSendArgs, NetSendReply, SendResult, to_value},
    core::{Core, LoadedApp},
    ledger::DbResult,
    limits::{self, LimitsNow, When},
    manifest::{ItemNow, PermissionItem},
    news::SYSTEM,
    review::hash,
    types::RequestResult,
};

const DAY: i64 = 86_400_000;
/// 没写 `once` 的只在重新运行时有用，而没等到答复的最多留 7 天。
const KEEP: i64 = 30 * DAY;
const ONCE: &str = "once:";

/// 选一次“这次运行里都允许”，最多自动提交几次；到了再问一次。
pub const BATCH: u32 = 20;
pub(crate) const ASKS: &str = "往网站提交内容收不回，每次都要问你";
/// 选过“允许”，这一次为什么还是要问。
pub(crate) const EXPIRED: &str = "你允许它自动提交的期限到了，先问你";
pub(crate) const ALONE: &str = "你选了只在你操作它时直接提交，这一次不是，先问你";
pub(crate) const FOR_OTHERS: &str =
    "你允许的是它自己要提交的，这一次是别的应用请求它提交的，先问你";

/// 用户选了“以后都允许”时，24 小时内最多自动提交几次；到了就每次都问。逐条批准的不算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PerDay {
    /// null 是不限；一定要写，免得漏写了就成了不限
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(required)]
    pub most: Option<u32>,
}

impl PerDay {
    /// 能填的最大的数，只防填错
    pub const MOST: u32 = 1_000_000;
}

impl Default for PerDay {
    fn default() -> Self {
        Self { most: Some(20) }
    }
}

/// 用户选了“以后都允许”时，自动提交多久；到了就回到每次都问。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Lasts {
    /// 一直，直到用户改
    Always,
    Day,
    Week,
    /// 30 天
    Month,
}

impl Lasts {
    /// 到什么时候为止（毫秒时间戳）；一直的没有。
    fn until(self, now: i64) -> Option<i64> {
        let days = match self {
            Self::Always => return None,
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
        };
        Some(now + days * DAY)
    }
}

/// 批准时选了“以后都允许”：自动提交到什么程度。没写的几项照以前选的，没有选过、已经到期的是默认。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Always {
    /// 24 小时内最多几次，null 是不限；一定要写，免得漏写了就成了不限
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(required)]
    pub most: Option<u32>,
    /// 多久；默认一直
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lasts: Option<Lasts>,
    /// 只在用户操作时直接提交，它自己运行时先问；默认都直接提交
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_action: Option<bool>,
}

/// 用户对自动提交选了什么，见 `Always`。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Chosen {
    pub per_day: Option<PerDay>,
    pub lasts: Option<Lasts>,
    pub only_action: Option<bool>,
}

impl From<Always> for Chosen {
    fn from(a: Always) -> Self {
        Self {
            per_day: Some(PerDay { most: a.most }),
            lasts: a.lasts,
            only_action: a.only_action,
        }
    }
}

/// 自动提交到什么程度，用户选“以后都允许”时定的。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Terms {
    /// 24 小时内最多几次
    pub per_day: PerDay,
    /// 期限从什么时候算起（毫秒时间戳）；有期限才有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// 到什么时候为止（毫秒时间戳）；没有就是一直
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// 用户选了只在他操作时直接提交，它自己运行时先问他
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
}

impl Terms {
    /// 期限到了没有。`now`：见 `Core::latest_now`。不知道从什么时候算起的，也当作到了。
    pub(crate) fn expired(self, now: i64) -> bool {
        (self.until).is_some_and(|t| t <= now || self.since.is_none())
    }

    /// 接着改的时候从哪里起：到期了的，期限重新算，别的照旧。
    pub(crate) fn live(self, now: i64) -> Self {
        let (since, until) = match self.expired(now) {
            true => (None, None),
            false => (self.since, self.until),
        };
        Self {
            since,
            until,
            ..self
        }
    }

    /// 改成用户选的，没选的不动。`now`：见 `Core::latest_now`。
    pub(crate) fn with(self, c: Chosen, now: i64) -> Self {
        let until = c.lasts.map(|l| l.until(now));
        Self {
            per_day: c.per_day.unwrap_or(self.per_day),
            since: until.map_or(self.since, |u| u.map(|_| now)),
            until: until.unwrap_or(self.until),
            when: match c.only_action {
                Some(only) => only.then_some(When::Action),
                None => self.when,
            },
        }
    }

    /// 期限没有变长，也没有放开什么时候才算。
    pub(crate) fn within(self, old: Self) -> bool {
        let until = |t: Self| t.until.unwrap_or(i64::MAX);
        until(self) <= until(old) && (old.when.is_none() || self.when == old.when)
    }
}

/// 时间改了回来，说明从 `from` 起看到的系统时间是错的：那时选的期限不知道该到什么时候，当作刚刚到期。
/// 为待启用的版本选的，当作没有选过。`now`：见 `Core::latest_now`。
pub(crate) fn end_doubted(tx: &Transaction, from: i64, now: i64) -> DbResult<()> {
    tx.execute(
        "UPDATE rules SET body = json_set(body, '$.since', ?2, '$.until', ?2)
         WHERE json_extract(body, '$.since') >= ?1",
        [from, now],
    )?;
    tx.execute(
        "UPDATE apps SET pending = json_set(pending, '$.sends', json('[]'))
         WHERE EXISTS(SELECT 1 FROM json_each(pending, '$.sends') s
                      WHERE json_extract(pending, s.fullkey || '.since') >= ?1)",
        [from],
    )?;
    Ok(())
}

/// 读出待启用的版本选好的。有认不出的那一项，当作没选过：启用后每次都问。
pub(crate) fn staged<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<StagedSend>, D::Error> {
    let all = Vec::<Value>::deserialize(d)?;
    let known = |v| serde_json::from_value(v).ok();
    Ok(all.into_iter().filter_map(known).collect())
}

/// 用户给待启用的版本选的“自动提交”。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedSend {
    pub of: PermissionItem,
    /// 选的时候看到的是哪些网站
    pub sites: Vec<String>,
    /// 期限从选的时候算起
    #[serde(flatten)]
    pub terms: Terms,
    /// 选的时候清单里写的限定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsNow>,
}

/// 一次运行里往网站提交的情况。它请求别的应用引起的运行共用。
#[derive(Default)]
pub(crate) struct InRun {
    /// 最初是哪一次：`event:编号` 或 `plan:编号`
    origin: String,
    /// 一样的内容到现在有几个；各条权限提交过几次
    same: Mutex<BTreeMap<String, u32>>,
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
    /// 算在哪一次运行里
    pub origin: String,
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
    /// 这次运行里的次数用完了
    Full(String),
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

    /// 这个请求是哪件事，以前提交过没有。每个请求只能算一次。`askers`：由谁请求出来的。
    pub(crate) fn sending(
        &self,
        from: &LoadedApp,
        a: &NetSendArgs,
        run: &InRun,
        askers: &[Asker],
    ) -> RequestResult<Sending> {
        let app = from.id();
        // 网址是密钥的，用它的编号代替：换了网址就是另一件事，又不会在这里留下网址
        let mark = self.address_of(from, a.secret.as_deref());
        let mark = mark.map_err(crate::broker::internal)?;
        let url = a.url.clone().unwrap_or_default();
        let url = url::Url::parse(&url).map_or(url, |u| u.to_string());
        let url = mark.clone().unwrap_or(url);
        let s = match &a.once {
            Some(once) => {
                let mut what = hash(&json!([a.method, url, once]));
                if let Some(giver) = numbered_by(askers, once) {
                    what = hash(&json!([what, giver]));
                }
                self.sent_before(app, format!("{ONCE}{what}"), run.origin.clone())
            }
            None => {
                // 普通网址的算法不能改：改了，以前的行就对不上，会不问就再交一次
                let what = match &mark {
                    Some(m) => hash(&json!([to_value(a), m])),
                    None => hash(&to_value(a)),
                };
                let what = format!("{}:{what}:", run.origin);
                let n = run.nth(&format!("{app}:{what}"));
                self.sent_before_like(app, &what, n, &run.origin)
            }
        }
        .map_err(crate::broker::internal)?;
        Ok(s)
    }

    /// 用户选了“允许”，这一次不问他：记下一次。次数用完了，或他刚刚改了，就要先问，返回原因。
    /// 查开关、数次数、记下在一个事务里，几个一起来也不会超过。
    pub(crate) fn auto_send(
        &self,
        q: &DecideRequest,
        request: i64,
    ) -> DbResult<Result<String, String>> {
        let now = self.steady_now()?;
        let latest = self.latest_now()?;
        let approver = self.approver();
        let items = items(&approver, q);
        let origin = q.preview.check["origin"].as_str().unwrap_or_default();
        let by = q.by();
        let (said, many) = self.store.tx(|tx| {
            let rules = rules_in(tx)?;
            let mut said = String::new();
            for i in &items {
                let mine: Vec<_> = (rules.iter())
                    .filter(|r| r.spec.app.as_ref() == Some(&q.app_id))
                    .filter(|r| r.switch.as_ref() == Some(&i.of) && r.covers(&by))
                    .collect();
                // 正好一条“允许”；还有一条收紧的，也算
                let [rule] = mine[..] else {
                    return Ok((Err(ASKS.into()), None));
                };
                if rule.choice() != Choice::Allow {
                    return Ok((Err(ASKS.into()), None));
                }
                if let Some(why) = rule.why_ask(i, latest, q.tapped, &by) {
                    return Ok((Err(why.into()), None));
                }
                if let Some(why) = run_full(tx, &q.app_id, origin, i, 0)? {
                    return Ok((Err(why), None));
                }
                let most = rule.terms.unwrap_or_default().per_day.most;
                let used = auto_sent(tx, &q.app_id, &i.of, Some(&by), now)?;
                if most.is_some_and(|most| used >= most) {
                    let whose = match by.is_empty() {
                        true => String::new(),
                        false => format!("应 {} 的请求", requesters(&by)),
                    };
                    let why =
                        format!("24 小时内已经{whose}自动提交 {used} 次，到了你定的上限，先问你");
                    return Ok((Err(why), None));
                }
                said = match most {
                    Some(n) => format!("（24 小时内第 {} 次，最多 {n} 次）", used + 1),
                    None => format!("（24 小时内第 {} 次，不限次数）", used + 1),
                };
            }
            if items.is_empty() {
                return Ok((Err(ASKS.into()), None));
            }
            for i in &items {
                note_run(tx, &q.app_id, origin, i, request, now)?;
            }
            let many = self.note(tx, q, &items, request, now)?;
            Ok((Ok(said), many))
        })?;
        self.tell_many(&q.app_id, many);
        Ok(said)
    }

    /// “这次运行里都允许”的也没有逐条问过，算在一起数。
    pub(crate) fn note_auto(&self, q: &DecideRequest, request: i64) -> DbResult<()> {
        let now = self.steady_now()?;
        let approver = self.approver();
        let items = items(&approver, q);
        let many = (self.store).tx(|tx| self.note(tx, q, &items, request, now))?;
        self.tell_many(&q.app_id, many);
        Ok(())
    }

    /// 记下一次。24 小时内特别多、这 24 小时里又还没有说过的，返回多少次：不分是谁请求的。
    fn note(
        &self,
        tx: &Transaction,
        q: &DecideRequest,
        items: &[&ItemNow],
        request: i64,
        now: i64,
    ) -> DbResult<Option<u32>> {
        let (app, by) = (&q.app_id, to_value(&q.by()).to_string());
        let mut used = 0;
        for i in items {
            tx.execute(
                "INSERT INTO auto_sends(app, item, time, request, asked_by) VALUES(?1, ?2, ?3, ?4, ?5)",
                params![app, i.of.to_string(), now, request, by],
            )?;
            used = used.max(auto_sent(tx, app, &i.of, None, now)?);
        }
        if used < self.limits().many_sends {
            return Ok(None);
        }
        let new = tx.execute(
            "INSERT INTO many_sends(app, time) VALUES(?1, ?2)
             ON CONFLICT(app) DO UPDATE SET time = excluded.time WHERE time <= ?3",
            params![app, now, now - DAY],
        )?;
        Ok((new > 0).then_some(used))
    }

    /// 只通知，不拦。
    fn tell_many(&self, app: &str, many: Option<u32>) {
        if let Some(n) = many {
            self.notify(
                SYSTEM,
                &format!("{}自动提交了很多次", self.called(app)),
                &format!(
                    "24 小时内已经往网站自动提交 {n} 次，没有停下来。不对的话，可以把它改回“每次问我”，或停用它"
                ),
                &format!("app/{app}"),
            );
        }
    }

    /// 24 小时内由 `by` 请求出来、自动提交了几次；`by` 空的是它自己要提交的。
    pub(crate) fn auto_sent(
        &self,
        app: &str,
        of: &PermissionItem,
        by: &[Requester],
    ) -> DbResult<u32> {
        let now = self.steady_now()?;
        self.store.tx(|tx| auto_sent(tx, app, of, Some(by), now))
    }

    /// 其中最近一次是什么时候；只查得到 24 小时内的。
    pub(crate) fn last_auto(
        &self,
        app: &str,
        of: &PermissionItem,
        by: &[Requester],
    ) -> DbResult<Option<i64>> {
        self.store.tx(|tx| {
            tx.prepare_cached(
                "SELECT max(time) FROM auto_sends WHERE app = ?1 AND item = ?2 AND asked_by = ?3",
            )?
            .query_row(
                params![app, of.to_string(), to_value(&by).to_string()],
                |r| r.get(0),
            )
        })
    }

    /// 再提交一次，会不会超过清单写的“一次运行最多几次”；会的话返回原因。
    /// `run`：这次运行里请求过几次也算，这样预演时、几个一起请求时就知道。
    pub(crate) fn run_full(
        &self,
        app: &str,
        s: &Sending,
        items: &[&ItemNow],
        run: Option<&InRun>,
    ) -> DbResult<Option<String>> {
        let asked: Vec<_> = (items.iter())
            .map(|i| run.map_or(0, |r| r.nth(&format!("{app} {}", i.of)) - 1))
            .collect();
        self.store.tx(|tx| {
            for (i, asked) in items.iter().zip(&asked) {
                if let Some(why) = run_full(tx, app, &s.origin, i, *asked)? {
                    return Ok(Some(why));
                }
            }
            Ok(None)
        })
    }

    pub(crate) fn sent_before(&self, app: &str, key: String, origin: String) -> DbResult<Sending> {
        let before = self.store.tx(|tx| row(tx, app, &key))?;
        Ok(Sending {
            before: before.map_or(Before::No, |r| r.before()),
            origin,
            key,
        })
    }

    /// 没写 `once` 的：同一次里一样的内容，只要有一个不知道有没有成功，就先弄清它。
    fn sent_before_like(&self, app: &str, what: &str, n: u32, origin: &str) -> DbResult<Sending> {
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
                origin: origin.into(),
                key,
                before: Before::Unknown(request),
            }),
            None => self.sent_before(app, format!("{what}{n}"), origin.into()),
        }
    }

    /// 连接之前占住。`again`：用户知道那一次不知道有没有成功，同意再来。`items`：算在哪几条权限上。
    pub(crate) fn claim_send(
        &self,
        app: &str,
        s: &Sending,
        request: i64,
        again: Option<i64>,
        items: &[&ItemNow],
    ) -> DbResult<Claim> {
        let key = &s.key;
        let now = self.steady_now()?;
        let mut new = [0; 16];
        getrandom::fill(&mut new).map_err(|e| {
            rusqlite::Error::ToSqlConversionFailure(format!("取不到随机数：{e}").into())
        })?;
        let new: String = new.iter().map(|b| format!("{b:02x}")).collect();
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
            // 自动提交的已经占过；占不下的，前面几条占的留着也不会多发
            for i in items {
                if !noted(tx, app, &s.origin, i, request)? {
                    if let Some(why) = run_full(tx, app, &s.origin, i, 0)? {
                        return Ok(Claim::Full(why));
                    }
                    note_run(tx, app, &s.origin, i, request, now)?;
                }
            }
            tx.execute(
                "INSERT INTO sends(app, key, request, time, state, service_key)
                 VALUES(?1, ?2, ?3, ?4, 'unknown', ?5)
                 ON CONFLICT(app, key) DO UPDATE SET request = excluded.request, time = excluded.time,
                   state = 'unknown', status = NULL, service_key = excluded.service_key",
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
            tx.execute("DELETE FROM run_sends WHERE time < ?1", [before])?;
            tx.execute(
                "DELETE FROM auto_sends WHERE time < ?1",
                [before + KEEP - DAY],
            )?;
            Ok(())
        })
    }
}

/// 清单写的一次运行最多几次，用完了的话返回原因。`asked`：这次运行里已经请求过几次。
fn run_full(
    tx: &Transaction,
    app: &str,
    origin: &str,
    i: &ItemNow,
    asked: u32,
) -> DbResult<Option<String>> {
    let Some(most) = i.limits.as_ref().and_then(LimitsNow::per_run) else {
        return Ok(None);
    };
    let used: u32 = tx
        .prepare_cached(
            "SELECT count(*) FROM run_sends WHERE app = ?1 AND origin = ?2 AND item = ?3",
        )?
        .query_row([app, origin, &i.of.to_string()], |r| r.get(0))?;
    Ok((used.max(asked) >= most)
        .then(|| format!("{}：一次运行最多提交 {most} 次，已经够了", limits::OVER)))
}

fn note_run(
    tx: &Transaction,
    app: &str,
    origin: &str,
    i: &ItemNow,
    request: i64,
    now: i64,
) -> DbResult<()> {
    if (i.limits.as_ref()).is_some_and(|l| l.per_run().is_some()) {
        tx.execute(
            "INSERT OR IGNORE INTO run_sends(app, origin, item, request, time)
             VALUES(?1, ?2, ?3, ?4, ?5)",
            params![app, origin, i.of.to_string(), request, now],
        )?;
    }
    Ok(())
}

fn noted(tx: &Transaction, app: &str, origin: &str, i: &ItemNow, request: i64) -> DbResult<bool> {
    tx.prepare_cached(
        "SELECT 1 FROM run_sends WHERE app = ?1 AND origin = ?2 AND item = ?3 AND request = ?4",
    )?
    .exists(params![app, origin, i.of.to_string(), request])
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

/// 请求碰到的是哪几条“往网站提交”的权限。
fn items<'a>(approver: &Approver, q: &'a DecideRequest) -> Vec<&'a ItemNow> {
    (approver.touched(q).into_iter())
        .filter(|i| i.of.permission == capability::SEND)
        .collect()
}

/// `by` 没有写的，不分是谁请求的。
fn auto_sent(
    tx: &Transaction,
    app: &str,
    of: &PermissionItem,
    by: Option<&[Requester]>,
    now: i64,
) -> DbResult<u32> {
    let by = by.map(|by| to_value(&by).to_string());
    tx.prepare_cached(
        "SELECT count(*) FROM auto_sends
         WHERE app = ?1 AND item = ?2 AND time > ?3 AND (?4 IS NULL OR asked_by = ?4)",
    )?
    .query_row(params![app, of.to_string(), now - DAY, by], |r| r.get(0))
}

/// `once` 是哪个应用给的编号：和请求方交出来的一项一字不差，就是它给的；它也是原样转交的，再往外找。
/// 编号只在给它的应用里不重复，所以要连同那个应用一起认。做的应用自己编的没有，照旧只认编号。
fn numbered_by<'a>(askers: &'a [Asker], once: &str) -> Option<&'a str> {
    (askers.iter().rev())
        .take_while(|a| holds(&a.args, once))
        .last()
        .map(|a| a.by.app_id.as_str())
}

fn holds(v: &Value, once: &str) -> bool {
    match v {
        Value::String(s) => s == once,
        Value::Number(n) => n.to_string() == once,
        Value::Array(all) => all.iter().any(|v| holds(v, once)),
        Value::Object(all) => all.values().any(|v| holds(v, once)),
        Value::Null | Value::Bool(_) => false,
    }
}

/// 已经提交过的，放进预演结果的 `data`。
pub(crate) fn already(data: &Value) -> bool {
    data["already_sent"] == true
}
/// 上次不知道有没有成功，这次要再来的是哪个请求。
pub(crate) fn again(data: &Value) -> Option<i64> {
    data["again"].as_i64()
}
