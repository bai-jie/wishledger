//! 账本和其他持久化数据（SQLite）。记录只追加；大块内容放在 `contents` 表，可以单独清理。
//! 例外只有用户的两种操作：删除历史（整条记录），和删除内容（`contents.rs`，记录还在，
//! `body` 里只剩不是内容的部分和 `erased` 标记）。都要先插标志，触发器才放行。
//! 记录的 `refs` 列记着 `body` 的哪个位置（JSON Pointer）被拿出去了，那里留 null；
//! 引用不放在 `body` 里，所以应用的数据写成什么样都不会被当成引用。

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    contents::{KEEP, LLM_USED, forget_rest, keeps, waiting_plans},
    devices::OnDevice,
    migrate::told::Upgrading,
    types::{ErrorCode, RequestError, RequestResult},
};

/// 记录格式的版本，也是整个数据库的（`user_version`）。改了任何一种存下来的格式就加 1，
/// 并在 `migrate/` 里写怎么从上一版升上来（没有要改的也写）；别处只认这一版。
/// 12：规则的 `switch`（权限开关），计划里每一项的 `askers`。
/// 13：`secrets.json` 写明怎么存，值可以是加密的。
/// 14：应用保存的数据最后改的时间，`brought_data` 表（应用文件带来的数据）。
/// 15：清单里 trigger 的 `folder`、`only_if`，设置的类型 `switch`。
/// 16：`timers` 多一列。
/// 17：应用包的 `contracts`，清单的 `provides` 只剩 `actor`，请求记的 `contract`、`provider`。
/// 19：外观单独存，首页的固定、深浅、特效并进去。
/// 20：`from_files` 多记应用文件是哪种（分享、备份）。
/// 21：例子的步骤里可以有 `canvas`。
/// 24：规则的 `per_day`，`auto_sends` 等往网站提交的几张表。
/// 25：打开旧数据时会升级；设置表里记着升级前的备份。密钥可以是完整的网址，`apps` 的 `pending` 里有为它选的自动提交。
/// 又有 `llm.ask` 的 `messages`、`stopped`，部件 `chat`。
/// 外观多了材质、透明程度、底栏的样子等几项。清单和“允许”的规则可以有 `limits`。
/// 26：“允许”的规则、为待启用的版本选的自动提交可以有 `until`、`when`；清单和规则的限定可以有 `when`，
/// 清单里读取网页的也可以有限定。
/// 27：往网站提交的“允许”可以有 `by`（只管由谁请求出来的），`auto_sends` 多记它；
/// `sends` 里请求方给的编号，键连同请求方一起算。
pub const FORMAT_VERSION: u32 = 27;
/// 一个值写成 JSON 超过这个长度就与记录分开存。
const INLINE_LIMIT: usize = 4096;
/// 最多往里拆几层：第一层是记录自己的字段，更里面的如 `/reply/ok/diff`。
const SPLIT_DEPTH: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordType {
    Event,
    Request,
    /// 开始询问模型或用户
    Ask,
    Decision,
    Start,
    Reply,
    /// 崩溃后的核对结果
    Reconcile,
    /// 用户拿一次问模型的输入，换模型或参数再问的结果；不属于那次运行做的事
    Trial,
    RunStart,
    RunEnd,
    /// 有事件但没有启动运行，及其原因
    Skip,
    /// 应用被系统暂停
    Pause,
    /// 用户的操作
    Command,
    /// 用户的操作成功还是失败
    CommandResult,
    /// 许愿的一步：发给模型、它的输出、检查结果、安装、结束
    Wish,
    /// 解释应用的一步：发给模型、它的回答
    Explain,
    /// 改外观的一步：发给模型、它的回答、试用到时间自动换回去
    Look,
    ContentPurged,
    /// 用户删除了一些记录里的内容，记录还在
    ContentsDeleted,
    HistoryDeleted,
    /// 认不出类型的坏记录，只在读取时出现
    Unreadable,
}

impl RecordType {
    fn name(self) -> String {
        serde_json::to_value(self)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Record {
    pub id: i64,
    /// 毫秒时间戳
    pub time: i64,
    #[serde(rename = "type")]
    pub kind: RecordType,
    pub format_version: u32,
    /// 属于哪次运行（等于该运行 run_start 记录的 id）
    pub run_id: Option<i64>,
    /// 由哪条记录引起
    pub parent_id: Option<i64>,
    /// 同一个请求的多条记录共用（等于 request 记录的 id）
    pub request_id: Option<i64>,
    pub body: Value,
    /// 与记录分开存的部分：在 `body` 里的位置（JSON Pointer，那里是 null）→ 内容
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub refs: BTreeMap<String, ContentRef>,
    /// 读不出内容的原因；有值时 `body` 是 null
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damaged: Option<String>,
    /// 用户命令是在哪台别的设备上做的；不在记录里，导出时才填
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<OnDevice>,
}

/// 内容被用户删除之后，界面和错误信息里的说法。
pub const ERASED: &str = "内容已由你删除";

impl Record {
    /// 内容已由用户删除：`body` 里有 `erased`，写着那条用户命令的编号和删了多少字节。
    /// `body` 的第一层都是系统写的，应用的数据不会在那里。
    pub fn erased(&self) -> bool {
        self.body.get("erased").is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContentRef {
    pub hash: String,
    /// 字节数
    pub size: u64,
}

/// 要追加的记录。`request` 和 `run_start` 的 request_id / run_id 就是自己的 id。
pub struct NewRecord {
    pub kind: RecordType,
    pub run_id: Option<i64>,
    pub parent_id: Option<i64>,
    pub request_id: Option<i64>,
    pub body: Value,
    /// 多小都与记录分开存的位置（JSON Pointer），这样会按时清理。
    /// 它们是因为用户打开了记录开关才多记的，不算进运行和应用的写入量上限
    pub apart: &'static [&'static str],
}

impl NewRecord {
    pub fn new(kind: RecordType, body: Value) -> Self {
        Self {
            kind,
            run_id: None,
            parent_id: None,
            request_id: None,
            body,
            apart: &[],
        }
    }
    pub fn apart(mut self, at: &'static [&'static str]) -> Self {
        self.apart = at;
        self
    }
    pub fn run(mut self, id: i64) -> Self {
        self.run_id = Some(id);
        self
    }
    pub fn parent(mut self, id: impl Into<Option<i64>>) -> Self {
        self.parent_id = id.into();
        self
    }
    /// 属于某个请求；`parent_id` 也指向它。
    pub fn request(mut self, id: i64) -> Self {
        self.request_id = Some(id);
        self.parent_id = Some(id);
        self
    }
}

pub type DbResult<T> = rusqlite::Result<T>;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS records(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  time INTEGER NOT NULL,
  type TEXT NOT NULL,
  format_version INTEGER NOT NULL,
  run_id INTEGER, parent_id INTEGER, request_id INTEGER,
  body TEXT NOT NULL, refs TEXT);
CREATE TABLE IF NOT EXISTS run_bytes(
  run_id INTEGER PRIMARY KEY, app TEXT NOT NULL, time INTEGER NOT NULL, bytes INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS run_bytes_app ON run_bytes(app, time);
CREATE INDEX IF NOT EXISTS records_run ON records(run_id);
CREATE INDEX IF NOT EXISTS records_parent ON records(parent_id);
CREATE INDEX IF NOT EXISTS records_request ON records(request_id);
CREATE INDEX IF NOT EXISTS records_type ON records(type, id);
CREATE TABLE IF NOT EXISTS flags(name TEXT PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS records_no_delete BEFORE DELETE ON records
  WHEN NOT EXISTS(SELECT 1 FROM flags WHERE name = 'deleting_history')
  BEGIN SELECT RAISE(ABORT, '账本只追加，不能删除'); END;
CREATE TABLE IF NOT EXISTS contents(
  hash TEXT PRIMARY KEY, time INTEGER NOT NULL, size INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS seen_behaviors(
  app TEXT NOT NULL, behavior TEXT NOT NULL, run_id INTEGER NOT NULL, PRIMARY KEY(app, behavior));
CREATE INDEX IF NOT EXISTS seen_run ON seen_behaviors(run_id);
CREATE TABLE IF NOT EXISTS versions(
  app TEXT NOT NULL, version INTEGER NOT NULL, time INTEGER NOT NULL,
  package TEXT NOT NULL, code TEXT NOT NULL, PRIMARY KEY(app, version));
CREATE TABLE IF NOT EXISTS used_versions(app TEXT NOT NULL, version INTEGER NOT NULL, PRIMARY KEY(app, version));
CREATE TABLE IF NOT EXISTS apps(
  app TEXT PRIMARY KEY, enabled INTEGER NOT NULL DEFAULT 0, paused TEXT,
  active TEXT, pending TEXT, failures INTEGER NOT NULL DEFAULT 0, last_error TEXT,
  last_failed_run INTEGER);
-- 一份约定（校验和）选用由哪个应用来做，见 providers.rs
CREATE TABLE IF NOT EXISTS selected(contract TEXT PRIMARY KEY, app TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS plans(
  id INTEGER PRIMARY KEY AUTOINCREMENT, app TEXT NOT NULL, status TEXT NOT NULL, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS rules(id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS wishes(id INTEGER PRIMARY KEY, body TEXT NOT NULL);
-- 接着说的一串，见 wish/talk.rs：`talk` 是第一次的编号，自成一串的没有。排着的话开始做以后就删掉，
-- `id` 是说它的那条命令，`wish` 是对着哪次说的
CREATE TABLE IF NOT EXISTS wish_talks(wish INTEGER PRIMARY KEY, talk INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS wish_talk ON wish_talks(talk);
CREATE TABLE IF NOT EXISTS wish_waiting(
  id INTEGER PRIMARY KEY, talk INTEGER NOT NULL, wish INTEGER NOT NULL, time INTEGER NOT NULL, text TEXT NOT NULL);
-- 没有做成的许愿写到一半的，见 wish/draft.rs；`time` 是“计时”。花到上限后用户又给过几份、现在的上限（美元）
CREATE TABLE IF NOT EXISTS wish_drafts(wish INTEGER PRIMARY KEY, time INTEGER NOT NULL, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS wish_more(wish INTEGER PRIMARY KEY, times INTEGER NOT NULL, most REAL NOT NULL);
CREATE TABLE IF NOT EXISTS explanations(
  id INTEGER PRIMARY KEY, app TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS looks(id INTEGER PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS app_looks(app TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS explanations_app ON explanations(app, version);
CREATE TABLE IF NOT EXISTS secrets(id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_services(id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_configs(id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_uses(id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_calls(
  time INTEGER NOT NULL, use TEXT NOT NULL, service TEXT NOT NULL, config TEXT NOT NULL, model TEXT NOT NULL,
  input INTEGER NOT NULL, output INTEGER NOT NULL, cost REAL, unit TEXT NOT NULL,
  estimated INTEGER NOT NULL, partial INTEGER NOT NULL,
  ms INTEGER NOT NULL, failed INTEGER NOT NULL,
  -- 正在问，和估算它要花多少
  running INTEGER NOT NULL DEFAULT 0, expected REAL NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS model_calls_time ON model_calls(time);
-- 每次提问是为了哪条记录，见 model_usage.rs。`call` 是 model_calls 的 rowid，`time` 也要一样才算；`at` 是系统时间
CREATE TABLE IF NOT EXISTS model_call_links(
  call INTEGER PRIMARY KEY, time INTEGER NOT NULL, at INTEGER NOT NULL,
  kind TEXT NOT NULL, record INTEGER NOT NULL, stopped INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS config(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS agent_workdirs(path TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS timers(
  app TEXT NOT NULL, timer TEXT NOT NULL, last INTEGER NOT NULL,
  -- 系统时间往回改之前处理到哪里
  was INTEGER, PRIMARY KEY(app, timer));
-- 应用定好的提醒，见 builtin/remind.rs。`daily` 是每天的几点；`request` 是定它的请求；
-- `held`：到了时刻却因为停用（stopped）或不允许（refused）没有发，等恢复后一起说
CREATE TABLE IF NOT EXISTS reminders(
  app TEXT NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL, daily TEXT, title TEXT NOT NULL, body TEXT NOT NULL,
  request INTEGER NOT NULL, held TEXT, PRIMARY KEY(app, id));
CREATE INDEX IF NOT EXISTS reminders_at ON reminders(at);
-- 因新文件运行的应用在看哪些文件夹（实际位置），和已经见过的文件，见 watching.rs
CREATE TABLE IF NOT EXISTS watches(
  id INTEGER PRIMARY KEY AUTOINCREMENT, app TEXT NOT NULL, folder TEXT NOT NULL, dir INTEGER NOT NULL,
  UNIQUE(app, folder));
CREATE TABLE IF NOT EXISTS watched_files(
  watch INTEGER NOT NULL, name TEXT NOT NULL, ino INTEGER NOT NULL, mtime INTEGER NOT NULL,
  PRIMARY KEY(watch, name)) WITHOUT ROWID;
-- 应用和撤销移动到哪里的哪个文件：看到它时知道不是外面来的。app 为空是撤销
CREATE TABLE IF NOT EXISTS placed_files(
  folder TEXT NOT NULL, ino INTEGER NOT NULL, mtime INTEGER NOT NULL, app TEXT NOT NULL,
  request INTEGER NOT NULL, depth INTEGER NOT NULL, time INTEGER NOT NULL,
  PRIMARY KEY(folder, ino)) WITHOUT ROWID;
-- 正在写、还没换成正式名字的副本，见 builtin/copy.rs。写完就去掉；留在断开的磁盘上的，等它回来再删
CREATE TABLE IF NOT EXISTS unfinished_copies(path TEXT PRIMARY KEY, time INTEGER NOT NULL);
-- 应用往选定的文件夹里复制时，它所在的磁盘最上一层在哪里：以后认得出磁盘没有接上
CREATE TABLE IF NOT EXISTS copied_to(
  app TEXT NOT NULL, folder TEXT NOT NULL, top TEXT NOT NULL, PRIMARY KEY(app, folder)) WITHOUT ROWID;
-- 用户加的邮箱，授权码在密钥库里，见 mail/accounts.rs
CREATE TABLE IF NOT EXISTS mail_accounts(address TEXT PRIMARY KEY, body TEXT NOT NULL);
-- 因新邮件运行的应用在看哪里、看到了哪一封，见 mail/watch.rs
CREATE TABLE IF NOT EXISTS mail_watches(
  app TEXT NOT NULL, mailbox TEXT NOT NULL, validity INTEGER NOT NULL, uid INTEGER NOT NULL,
  since INTEGER NOT NULL, PRIMARY KEY(app, mailbox)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS app_data(
  app TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, time INTEGER NOT NULL, PRIMARY KEY(app, key));
-- 应用文件带来、还没启用的数据，time 是导出的时间，见 app_file.rs
CREATE TABLE IF NOT EXISTS brought_data(
  app TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, time INTEGER NOT NULL, PRIMARY KEY(app, key));
-- 由应用文件装的、还没启用过的应用，见 app_file.rs 的 FromFile
CREATE TABLE IF NOT EXISTS from_files(app TEXT PRIMARY KEY, body TEXT NOT NULL);
-- 应用的要点，见 ui/glance.rs。`changes` 随它的数据变，画的途中变了就不存
CREATE TABLE IF NOT EXISTS glances(
  app TEXT PRIMARY KEY, changes INTEGER NOT NULL, fresh INTEGER NOT NULL DEFAULT 0,
  time INTEGER NOT NULL DEFAULT 0, config TEXT NOT NULL DEFAULT '', body TEXT);
CREATE TRIGGER IF NOT EXISTS glance_insert AFTER INSERT ON app_data
  BEGIN UPDATE glances SET fresh = 0, changes = changes + 1 WHERE app = NEW.app; END;
CREATE TRIGGER IF NOT EXISTS glance_update AFTER UPDATE ON app_data
  BEGIN UPDATE glances SET fresh = 0, changes = changes + 1 WHERE app = NEW.app; END;
CREATE TRIGGER IF NOT EXISTS glance_delete AFTER DELETE ON app_data
  BEGIN UPDATE glances SET fresh = 0, changes = changes + 1 WHERE app = OLD.app; END;
-- 常用程度，和最近一次打开的时间，见 home.rs
CREATE TABLE IF NOT EXISTS opened(app TEXT PRIMARY KEY, score REAL NOT NULL, last INTEGER NOT NULL);
-- 到哪条记录为止属于已经卸载的那个应用、它保存的数据清除到哪条记录（0 是没有过），见 uninstall.rs
CREATE TABLE IF NOT EXISTS removed(
  app TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', time INTEGER NOT NULL DEFAULT 0,
  uninstalled INTEGER NOT NULL DEFAULT 0, cleared INTEGER NOT NULL DEFAULT 0);
-- 没等到答复的请求，见 unanswered.rs。`why` 为空是还在等；`rerun` 是批准后重新运行的事件
CREATE TABLE IF NOT EXISTS unanswered(
  request_id INTEGER PRIMARY KEY, event INTEGER NOT NULL, apps TEXT NOT NULL, fingerprint TEXT NOT NULL,
  until INTEGER NOT NULL, partial INTEGER NOT NULL, why TEXT, rerun INTEGER, view TEXT NOT NULL);
-- 往网站提交过什么，见 sends.rs。只有校验和，没有内容。`state`：unknown（不知道有没有成功）、done、no（没有提交成，可以再来）
CREATE TABLE IF NOT EXISTS sends(
  app TEXT NOT NULL, key TEXT NOT NULL, request INTEGER NOT NULL, time INTEGER NOT NULL,
  state TEXT NOT NULL, status INTEGER, service_key TEXT NOT NULL,
  PRIMARY KEY(app, key)) WITHOUT ROWID;
-- 没有逐条问过用户的提交，一次一行；`item` 是哪条权限，`asked_by` 是由谁请求出来的（JSON，见
-- approver.rs 的 Requester）。只留 24 小时，用来数次数
CREATE TABLE IF NOT EXISTS auto_sends(
  app TEXT NOT NULL, item TEXT NOT NULL, time INTEGER NOT NULL, request INTEGER NOT NULL, asked_by TEXT NOT NULL DEFAULT '[]');
CREATE INDEX IF NOT EXISTS auto_sends_by_time ON auto_sends(app, item, time);
-- 清单写了一次运行最多提交几次的，一次一行；`origin` 是哪一次运行，和 `sends` 一样只留 30 天
CREATE TABLE IF NOT EXISTS run_sends(
  app TEXT NOT NULL, origin TEXT NOT NULL, item TEXT NOT NULL, request INTEGER NOT NULL,
  time INTEGER NOT NULL, PRIMARY KEY(app, origin, item, request)) WITHOUT ROWID;
-- 用到时才要的权限，用户对每一组选了什么（见 optional.rs）
CREATE TABLE IF NOT EXISTS optional(
  app TEXT NOT NULL, name TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(app, name));
-- 上次通知用户“自动提交得很多”是什么时候
CREATE TABLE IF NOT EXISTS many_sends(app TEXT PRIMARY KEY, time INTEGER NOT NULL);
-- 重新运行的事件、中断了的计划，原来是哪一次
CREATE TABLE IF NOT EXISTS sent_from(
  what TEXT PRIMARY KEY, app TEXT NOT NULL, origin TEXT NOT NULL, time INTEGER NOT NULL);
-- 附带的应用有新版，用户说这一版（内容的校验和）不再提醒，见 bundled_updates.rs
CREATE TABLE IF NOT EXISTS muted_updates(app TEXT PRIMARY KEY, digest TEXT NOT NULL);
-- 认得的别的设备，见 devices.rs。`key` 是设备公钥；`said` 是它自己报的名字；`removed` 是什么时候移除的，
-- 只为以前的记录留着名字
CREATE TABLE IF NOT EXISTS devices(
  key TEXT PRIMARY KEY, name TEXT NOT NULL, said TEXT NOT NULL, kind TEXT NOT NULL, mine INTEGER NOT NULL,
  rights TEXT NOT NULL, paired INTEGER NOT NULL, seen INTEGER NOT NULL, removed INTEGER);
-- 认得的设备在网络上的哪里（`link::network::Address`），和它让这一台做什么；它还没有说过时没有
CREATE TABLE IF NOT EXISTS device_links(device TEXT PRIMARY KEY, address TEXT NOT NULL, gives TEXT);
-- 要跟自己的设备说、还没有说到的，见 linking/words.rs：跟 `device` 说 `about` 的 `act`，`number` 是第几句，还没有说过时没有
CREATE TABLE IF NOT EXISTS device_words(
  device TEXT NOT NULL, about TEXT NOT NULL, act TEXT NOT NULL, number INTEGER, PRIMARY KEY(device, about)) WITHOUT ROWID;
-- 跟一台设备说到、听它说到第几句，移除了也留着；`helped`：当面配对以后它帮忙连接过，不能介绍
CREATE TABLE IF NOT EXISTS device_counts(
  device TEXT PRIMARY KEY, said INTEGER NOT NULL DEFAULT 0, heard INTEGER NOT NULL DEFAULT 0,
  helped INTEGER NOT NULL DEFAULT 0);
-- 别的自己的设备介绍来、等用户同意的，见 linking/introduce.rs；`name` 是它自己报的名字
CREATE TABLE IF NOT EXISTS device_introductions(
  device TEXT NOT NULL, by TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL, address TEXT NOT NULL,
  time INTEGER NOT NULL, PRIMARY KEY(device, by)) WITHOUT ROWID;
-- 认得的设备里由介绍来的：谁介绍的（`name` 是那时叫它什么）、什么时候同意的。没有的都是当面配对的
CREATE TABLE IF NOT EXISTS device_introducers(
  device TEXT PRIMARY KEY, by TEXT NOT NULL, name TEXT NOT NULL, time INTEGER NOT NULL);
-- 用户移除过（removed）、不同意认得（declined）、别的自己的设备说移除了（told）的。`devices` 里移除了的不一定还在。
-- `by`、`by_name` 是哪台说的，`name` 是那时叫它什么，只有 told 才有
CREATE TABLE IF NOT EXISTS devices_gone(
  device TEXT PRIMARY KEY, time INTEGER NOT NULL, how TEXT NOT NULL,
  by TEXT NOT NULL DEFAULT '', by_name TEXT NOT NULL DEFAULT '', name TEXT NOT NULL DEFAULT '');
-- 给过、可能给过别的自己的设备的密钥，见 linking/giving.rs。`gift` 是哪一次，`name` 是那台叫什么，`title` 是给的时候的名称，
-- `stored`：那台说存好了；`ask`：没听到答复，连上了要问；`changed`：给过以后这里换过值；`lost`：什么时候移除了那台
CREATE TABLE IF NOT EXISTS given_secrets(
  gift TEXT NOT NULL, secret TEXT NOT NULL, device TEXT NOT NULL, name TEXT NOT NULL, title TEXT NOT NULL,
  site TEXT NOT NULL, time INTEGER NOT NULL, stored INTEGER NOT NULL, ask INTEGER NOT NULL, changed INTEGER NOT NULL,
  lost INTEGER, PRIMARY KEY(gift, secret)) WITHOUT ROWID;
-- 收下了别的自己的设备给的哪一份
CREATE TABLE IF NOT EXISTS taken_gifts(gift TEXT PRIMARY KEY, device TEXT NOT NULL, time INTEGER NOT NULL);
-- 端口转发，见 ports/。别的设备能连到这一台的哪里（host 为空是这台电脑），给了哪几台、什么时候给的、最近一次连过来
CREATE TABLE IF NOT EXISTS ports(
  id TEXT PRIMARY KEY, name TEXT NOT NULL, host TEXT, port INTEGER NOT NULL, time INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS port_devices(
  port TEXT NOT NULL, device TEXT NOT NULL, time INTEGER NOT NULL, used INTEGER, PRIMARY KEY(port, device)) WITHOUT ROWID;
-- 别的设备的一条，在这一台上打开时用哪个端口
CREATE TABLE IF NOT EXISTS port_numbers(
  device TEXT NOT NULL, port TEXT NOT NULL, number INTEGER NOT NULL, PRIMARY KEY(device, port)) WITHOUT ROWID;
-- 我的设备里帮忙连接的：在哪里、只认哪张证书（`linking::helping::Offer`）
CREATE TABLE IF NOT EXISTS device_helps(device TEXT PRIMARY KEY, offer TEXT NOT NULL);
-- 这一台帮忙中转了多少字节，day 是从 1970 年起的第几天；不记是谁和谁
CREATE TABLE IF NOT EXISTS relay_days(day INTEGER PRIMARY KEY, bytes INTEGER NOT NULL);
-- 从别的设备来的用户命令：记录的编号，和是哪一台；`request` 是它答复的请求
CREATE TABLE IF NOT EXISTS device_commands(
  command INTEGER PRIMARY KEY, device TEXT NOT NULL, request INTEGER);
CREATE INDEX IF NOT EXISTS device_commands_device ON device_commands(device);
CREATE INDEX IF NOT EXISTS device_commands_request ON device_commands(request) WHERE request IS NOT NULL;
"#;

/// 不许改记录。例外是用户删除内容（有标志时）：只能去掉东西，不能新增键、改值，
/// 必须留下的字段（`KEEP`）也要和原来一样；多出的只有 `erased`。
fn no_update_trigger() -> String {
    let path = |p: &str| format!("${}", p.replace('/', "."));
    let must: Vec<_> = (KEEP.iter())
        .flat_map(|(kind, at)| at.iter().map(move |p| json!([kind, path(p)])))
        .collect();
    let used: Vec<_> = LLM_USED.iter().map(|p| path(p)).collect();
    let llm = is_llm_request("OLD.request_id");
    format!(
        r#"
CREATE TRIGGER IF NOT EXISTS records_no_update BEFORE UPDATE ON records
  WHEN NOT (EXISTS(SELECT 1 FROM flags WHERE name = 'deleting_contents')
    AND NEW.id = OLD.id AND NEW.time = OLD.time AND NEW.type = OLD.type
    AND NEW.format_version = OLD.format_version AND NEW.run_id IS OLD.run_id
    AND NEW.parent_id IS OLD.parent_id AND NEW.request_id IS OLD.request_id
    AND NEW.refs IS NULL AND json_valid(NEW.body)
    AND json_type(NEW.body, '$.erased.by') IS 'integer'
    AND json_type(NEW.body, '$.erased.bytes') IS 'integer'
    AND NOT EXISTS(SELECT 1 FROM json_tree(NEW.body) n
      WHERE n.fullkey NOT IN ('$', '$.erased', '$.erased.by', '$.erased.bytes') AND NOT EXISTS(
        SELECT 1 FROM json_tree(CASE WHEN json_valid(OLD.body) THEN OLD.body ELSE '{{}}' END) o
        WHERE o.fullkey = n.fullkey
          AND (n.type = 'null' OR o.type = n.type AND o.atom IS n.atom)))
    AND CASE WHEN json_valid(OLD.body) THEN
      json_type(OLD.body, '$.erased') IS NULL
      AND NOT EXISTS(SELECT 1 FROM json_each('{must}') k
        WHERE json_extract(k.value, '$[0]') = OLD.type
          AND json_extract(OLD.body, json_extract(k.value, '$[1]'))
            IS NOT json_extract(NEW.body, json_extract(k.value, '$[1]')))
      AND (OLD.type <> 'request' OR json_type(OLD.body, '$.bad_args') IS NOT NULL
        OR json_extract(OLD.body, '$.capability') IS json_extract(NEW.body, '$.capability'))
      AND (json_type(OLD.body, '$.reply.ok') IS NULL) = (json_type(NEW.body, '$.reply.ok') IS NULL)
      AND (OLD.type <> 'reply' OR NOT {llm} OR NOT EXISTS(SELECT 1 FROM json_each('{used}') k
        WHERE json_extract(OLD.body, k.value) IS NOT json_extract(NEW.body, k.value)))
      ELSE 1 END)
  BEGIN SELECT RAISE(ABORT, '账本只追加，不能修改'); END;"#,
        must = json!(must),
        used = json!(used),
    )
}

/// SQL 条件：编号为 `id` 的请求是不是问模型的。
pub(crate) fn is_llm_request(id: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM records q WHERE q.id = {id} AND q.type = 'request' AND {} = 'llm.ask')",
        field("q", "$.capability")
    )
}

/// SQL 条件：这条 `records` 是还有应用没处理的事件。
pub(crate) const WAITING_EVENT: &str = "type = 'event' AND CASE WHEN json_valid(body)
    THEN json_array_length(body, '$.deliver_to') ELSE 1 END > (
    SELECT COUNT(*) FROM records c WHERE c.parent_id = records.id
    AND c.type IN ('run_start', 'skip'))";

/// 还用得着、不能清理的内容（哈希）：没结束的运行和引起它们的事件、
/// 正在被撤销的运行、还没处理的事件里的。
fn in_use(tx: &Transaction) -> DbResult<HashSet<String>> {
    let sql = format!(
        "WITH RECURSIVE open(id, parent, undoing) AS (
           SELECT s.id, s.parent_id, {} FROM records s WHERE s.type = 'run_start' AND NOT EXISTS(
             SELECT 1 FROM records e WHERE e.run_id = s.id AND e.type = 'run_end')),
         used(id) AS (
           SELECT id FROM open UNION SELECT undoing FROM open WHERE undoing IS NOT NULL UNION
           SELECT s.id FROM used CROSS JOIN records q ON q.run_id = used.id AND q.type = 'request'
             CROSS JOIN records s ON s.parent_id = q.id AND s.type = 'run_start')
         SELECT refs FROM records WHERE refs IS NOT NULL AND (
           run_id IN (SELECT id FROM used) OR id IN (SELECT parent FROM open) OR {WAITING_EVENT})",
        field("s", "$.undo_of_run")
    );
    let mut out = HashSet::new();
    each_ref(tx, &sql, |hash| {
        out.insert(hash);
    })?;
    Ok(out)
}

/// `sql` 取出一些记录的 `refs`，逐个说出里面的哈希。
fn each_ref(tx: &Transaction, sql: &str, mut f: impl FnMut(String)) -> DbResult<()> {
    let mut stmt = tx.prepare_cached(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let refs: BTreeMap<String, ContentRef> =
            serde_json::from_str(&r.get::<_, String>(0)?).unwrap_or_default();
        refs.into_values().for_each(|c| f(c.hash));
    }
    Ok(())
}

/// 这些内容里，删掉没有记录在用的：同样的内容只存一份，别的记录可能还在用。
/// 只把记录读一遍；逐份去记录里找，历史长了要几分钟，这期间别的都要等。
pub(crate) fn delete_unused(tx: &Transaction, mut hashes: HashSet<String>) -> DbResult<()> {
    if hashes.is_empty() {
        return Ok(());
    }
    each_ref(
        tx,
        "SELECT refs FROM records WHERE refs IS NOT NULL",
        |hash| {
            hashes.remove(&hash);
        },
    )?;
    for h in hashes {
        tx.prepare_cached("DELETE FROM contents WHERE hash = ?1")?
            .execute([h])?;
    }
    Ok(())
}

pub struct Store {
    conn: Mutex<Connection>,
    backup_dir: PathBuf,
}

/// 坏的记录也返回，只是没有内容：一条坏记录不能让整个历史看不了。
pub(crate) fn from_row(r: &Row) -> DbResult<Record> {
    let kind: String = r.get(2)?;
    let format_version = r.get(3)?;
    let parse = || -> Result<(RecordType, Value, BTreeMap<String, ContentRef>), String> {
        if format_version != FORMAT_VERSION {
            return Err(format!("不认识的记录格式 {format_version}"));
        }
        let text = |i| r.get::<_, Option<String>>(i).map_err(|e| e.to_string());
        let json = |e: serde_json::Error| e.to_string();
        Ok((
            serde_json::from_value(json!(kind)).map_err(json)?,
            serde_json::from_str(&text(7)?.unwrap_or_default()).map_err(json)?,
            match text(8)? {
                Some(t) => serde_json::from_str(&t).map_err(json)?,
                None => BTreeMap::new(),
            },
        ))
    };
    let ((kind, body, refs), damaged) = match parse() {
        Ok(v) => (v, None),
        Err(e) => {
            let kind = serde_json::from_value(json!(kind)).unwrap_or(RecordType::Unreadable);
            ((kind, Value::Null, BTreeMap::new()), Some(e))
        }
    };
    Ok(Record {
        id: r.get(0)?,
        time: r.get(1)?,
        kind,
        format_version,
        run_id: r.get(4)?,
        parent_id: r.get(5)?,
        request_id: r.get(6)?,
        body,
        refs,
        damaged,
        device: None,
    })
}

pub(crate) const COLUMNS: &str =
    "id, time, type, format_version, run_id, parent_id, request_id, body, refs";

/// SQL 里取记录 `table` 的 `body` 中的一项；坏记录得到 NULL，不会让查询失败。
pub fn field(table: &str, path: &str) -> String {
    format!("(CASE WHEN json_valid({table}.body) THEN json_extract({table}.body, '{path}') END)")
}

/// 时间线上单独成行的记录。查一个应用的要同时写上它和 `app_id`，才用得上 `records_app` 索引。
pub(crate) const LISTED: &str = "type IN ('run_start', 'skip', 'pause')";

/// SQL 里取记录 `table` 是哪个应用的。
pub(crate) fn app_id(table: &str) -> String {
    field(table, "$.app_id")
}

/// 用户同意了什么的命令，见 auto_allowed.rs。照这样写才用得上 `records_agreed` 索引。
pub(crate) fn agreed_commands(table: &str) -> String {
    let (command, always) = (field(table, "$.command"), field(table, "$.always"));
    format!(
        "type = 'command' AND ({command} IN ('add_rule', 'set_permission', 'confirm_permissions') \
         OR {always} IS NOT NULL)"
    )
}

/// 换成了哪个版本、哪些设置：执行计划，和一步启用。照这样写才用得上 `records_activated` 索引。
pub(crate) fn activations(table: &str) -> String {
    format!(
        "type = 'run_start' AND {} IN ('plan', 'enable')",
        field(table, "$.kind")
    )
}

/// SQL 里判断 `body` 中有没有这一项（null 也算有）。
pub fn has_field(table: &str, path: &str) -> String {
    format!(
        "(CASE WHEN json_valid({table}.body) THEN json_type({table}.body, '{path}') END IS NOT NULL)"
    )
}

/// `at` 和要留在记录里的位置（`contents::keeps`）的关系：正好是其中一个；在其中一个的上层。
fn relation(keep: &[&str], at: &str) -> (bool, bool) {
    let (mut exact, mut above) = (false, false);
    for k in keep {
        let (mut want, mut have) = (k.split('/'), at.split('/'));
        let matches = have
            .by_ref()
            .all(|h| want.next().is_some_and(|w| w == "*" || w == h));
        match want.next() {
            _ if !matches => {}
            None => exact = true,
            Some(_) => above = true,
        }
    }
    (exact, above)
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// 一个值里的每一项和它的位置；不是对象、数组就没有。
fn children<'a>(v: &'a Value, at: &str) -> Vec<(String, &'a Value)> {
    match v {
        Value::Object(o) => (o.iter())
            .map(|(k, v)| (format!("{at}/{}", escape(k)), v))
            .collect(),
        Value::Array(a) => (a.iter().enumerate())
            .map(|(i, v)| (format!("{at}/{i}"), v))
            .collect(),
        _ => vec![],
    }
}

/// 超过上限的值拿出来，原处留 null。`keep` 里的总是留在记录里：清理、删除内容之后还要看，
/// 所以它们的上层不会整个拿出来，只拿旁边的内容。
fn split(
    v: Value,
    at: &str,
    depth: usize,
    keep: &[&str],
    out: &mut Vec<(String, String)>,
) -> Value {
    let (exact, above) = relation(keep, at);
    if exact {
        return v;
    }
    if !(depth == 0 || above && (v.is_object() || v.is_array())) {
        return split_free(v, at, depth, out);
    }
    let mut v = match v {
        Value::Object(o) => (o.into_iter())
            .map(|(k, v)| {
                let at = format!("{at}/{}", escape(&k));
                (k, split(v, &at, depth + 1, keep, out))
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(a) => (a.into_iter().enumerate())
            .map(|(i, v)| split(v, &format!("{at}/{i}"), depth + 1, keep, out))
            .collect(),
        v => v,
    };
    // 每一项都不大，加起来还是大：从最大的内容开始拿
    while depth > 0 && v.to_string().len() > INLINE_LIMIT {
        let mut largest = (SMALL, String::new());
        largest_free(&v, at, keep, &mut largest);
        let (_, path) = largest;
        let Some(slot) = v
            .pointer_mut(&path[at.len().min(path.len())..])
            .filter(|_| !path.is_empty())
        else {
            break;
        };
        // 里面已经拿出去的先放回来，一处只拿一次
        let inside = format!("{path}/");
        out.retain(|(p, text)| {
            let back = p.strip_prefix(&path).filter(|_| p.starts_with(&inside));
            if let Some(slot) = back.and_then(|rest| slot.pointer_mut(rest)) {
                *slot = serde_json::from_str(text).unwrap_or_default();
            }
            back.is_none()
        });
        out.push((path, slot.take().to_string()));
    }
    v
}

/// 比这还小的不值得单独存：引用自己也要占地方。
const SMALL: usize = 100;

fn largest_free(v: &Value, at: &str, keep: &[&str], best: &mut (usize, String)) {
    for (at, v) in children(v, at) {
        let (exact, above) = relation(keep, &at);
        if exact {
            continue;
        }
        if above && (v.is_object() || v.is_array()) {
            largest_free(v, &at, keep, best);
            continue;
        }
        let size = v.to_string().len();
        if size > best.0 {
            *best = (size, at);
        }
    }
}

/// 里面没有必须留的：尽量只拿最里面的那一块，让记录里留下能直接看的部分。
fn split_free(v: Value, at: &str, depth: usize, out: &mut Vec<(String, String)>) -> Value {
    let text = v.to_string();
    if text.len() <= INLINE_LIMIT {
        return v;
    }
    if let Value::Object(o) = v
        && depth <= SPLIT_DEPTH
        && o.len() <= 50
        && o.keys().all(|k| k.len() <= 100)
    {
        let before = out.len();
        let rest: serde_json::Map<String, Value> = (o.into_iter())
            .map(|(k, v)| {
                let v = split_free(v, &format!("{at}/{}", escape(&k)), depth + 1, out);
                (k, v)
            })
            .collect();
        let rest = Value::Object(rest);
        if rest.to_string().len() <= INLINE_LIMIT {
            return rest;
        }
        out.truncate(before);
    }
    out.push((at.into(), text));
    Value::Null
}

/// 追加一条记录。同时累计所属的运行写了多少字节（同样的内容只算一次）。
pub fn append(tx: &Transaction, time: i64, r: NewRecord) -> DbResult<i64> {
    let next: i64 = tx.query_row(
        "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0) + 1",
        [],
        |r| r.get(0),
    )?;
    let run_id = if r.kind == RecordType::RunStart {
        Some(next)
    } else {
        r.run_id
    };
    let request_id = if r.kind == RecordType::Request {
        Some(next)
    } else {
        r.request_id
    };
    let app = (r.kind == RecordType::RunStart)
        .then(|| r.body["app_id"].as_str().unwrap_or_default().to_string());
    let mut parts = vec![];
    let mut body = r.body;
    for at in r.apart {
        if let Some(v) = body.pointer_mut(at).filter(|v| !v.is_null()) {
            parts.push((at.to_string(), v.take().to_string()));
        }
    }
    let free = parts.len();
    let llm = match (r.kind, request_id) {
        (RecordType::Reply, Some(q)) => tx
            .prepare_cached(&format!("SELECT {}", is_llm_request("?1")))?
            .query_row([q], |r| r.get(0))?,
        _ => false,
    };
    let keep = keeps(&r.kind.name(), &body, llm);
    let body = split(body, "", 0, &keep, &mut parts).to_string();
    let mut bytes = body.len();
    let mut refs = BTreeMap::new();
    let steady = time + crate::clock::ahead(tx)?;
    for (i, (at, text)) in parts.into_iter().enumerate() {
        let hash = crate::builtin::changes::sha256(text.as_bytes());
        let size = text.len() as u64;
        let known = tx
            .prepare_cached("UPDATE contents SET time = ?2 WHERE hash = ?1")?
            .execute(params![hash, steady])?;
        if known == 0 {
            tx.prepare_cached(
                "INSERT INTO contents(hash, time, size, data) VALUES(?1, ?2, ?3, ?4)",
            )?
            .execute(params![hash, steady, size as i64, text])?;
            if i >= free {
                bytes += text.len();
            }
        }
        refs.insert(at, ContentRef { hash, size });
    }
    let refs = (!refs.is_empty()).then(|| json!(refs).to_string());
    bytes += refs.as_ref().map_or(0, String::len);
    tx.prepare_cached(
        "INSERT INTO records(id, time, type, format_version, run_id, parent_id, request_id, body, refs)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        next,
        time,
        r.kind.name(),
        FORMAT_VERSION,
        run_id,
        r.parent_id,
        request_id,
        body,
        refs
    ])?;
    if let Some(app) = app {
        tx.prepare_cached(
            "INSERT INTO run_bytes(run_id, app, time, bytes) VALUES(?1, ?2, ?3, ?4)",
        )?
        .execute(params![next, app, steady, bytes as i64])?;
    } else if let Some(run) = run_id {
        tx.prepare_cached("UPDATE run_bytes SET bytes = bytes + ?2 WHERE run_id = ?1")?
            .execute(params![run, bytes as i64])?;
    }
    Ok(next)
}

/// 建好全部的表、索引和触发器，已经有的不动，并写上格式。新的数据和刚升级的都用它。
pub(crate) fn build(tx: &Transaction) -> DbResult<()> {
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(&no_update_trigger())?;
    tx.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS records_app ON records({}, id) WHERE {LISTED}",
        app_id("records").replace("records.", "")
    ))?;
    for (name, on, which) in [
        ("agreed", "id".into(), agreed_commands("records")),
        ("activated", app_id("records"), activations("records")),
    ] {
        tx.execute_batch(
            &format!("CREATE INDEX IF NOT EXISTS records_{name} ON records({on}) WHERE {which}")
                .replace("records.", ""),
        )?;
    }
    tx.pragma_update(None, "user_version", FORMAT_VERSION)
}

/// 打不开、升级不了时给用户看的话。
pub(crate) fn refused(why: impl Into<String>) -> rusqlite::Error {
    let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISMATCH);
    rusqlite::Error::SqliteFailure(code, Some(why.into()))
}

impl Store {
    /// 旧格式的先升级；要升级时每到一步调用一次 `upgrading`。
    pub fn open(path: &Path, upgrading: &dyn Fn(&Upgrading)) -> DbResult<Self> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // “开始”记录必须先落盘再执行
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "fullfsync", "ON")?;
        // 删掉的内容用 0 盖住，不留在文件里
        conn.pragma_update(None, "secure_delete", "ON")?;
        let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let used: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'records')",
            [],
            |r| r.get(0),
        )?;
        if used && version != FORMAT_VERSION {
            crate::migrate::run(&mut conn, path, version, upgrading)?;
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        build(&tx)?;
        tx.execute("DELETE FROM flags", [])?;
        tx.commit()?;
        Ok(Self {
            conn: Mutex::new(conn),
            backup_dir: crate::migrate::backup::dir(path),
        })
    }

    /// 升级前的备份放在哪个文件夹，不一定有。
    pub(crate) fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    /// 在一个事务里执行。不要在里面等待任何东西。前面可能要排队：判断有没有到期用的时间在 `f` 里取，
    /// 不然会比先做完的那个存下的还早。
    pub fn tx<T>(&self, f: impl FnOnce(&Transaction) -> DbResult<T>) -> DbResult<T> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        let v = f(&tx)?;
        tx.commit()?;
        Ok(v)
    }

    /// `f` 里执行的 SQL（去掉重复的），和 SQLite 打算怎么找。
    #[cfg(test)]
    pub fn plans<T>(&self, f: impl FnOnce() -> T) -> (T, Vec<(String, Vec<String>)>) {
        use rusqlite::trace::{TraceEvent, TraceEventCodes};
        let seen = std::sync::Arc::new(Mutex::new(std::collections::BTreeSet::new()));
        let add = seen.clone();
        let note = move |e: TraceEvent<'_>| {
            if let TraceEvent::Stmt(s, _) = e {
                add.lock().unwrap().insert(s.sql().to_string());
            }
        };
        let codes = TraceEventCodes::SQLITE_TRACE_STMT;
        (self.conn.lock().unwrap().trace_v2(codes, Some(note))).unwrap();
        let out = f();
        let mut conn = self.conn.lock().unwrap();
        conn.trace_v2(codes, None::<fn(TraceEvent<'_>)>).unwrap();
        let all = std::mem::take(&mut *seen.lock().unwrap());
        let plan = |sql: String| {
            let mut s = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let (mut rows, mut out) = (s.raw_query(), vec![]);
            while let Some(r) = rows.next().unwrap() {
                out.push(r.get(3).unwrap());
            }
            drop(rows);
            (sql, out)
        };
        let all = all.into_iter().filter(|s| s.contains("records"));
        (out, all.map(plan).collect())
    }

    pub fn append(&self, time: i64, r: NewRecord) -> DbResult<i64> {
        self.tx(|tx| append(tx, time, r))
    }

    /// 按条件查记录；`filter` 是写死在代码里的 SQL 条件。
    pub fn records(&self, filter: &str, args: impl rusqlite::Params) -> DbResult<Vec<Record>> {
        self.tx(|tx| {
            tx.prepare_cached(&format!("SELECT {COLUMNS} FROM records WHERE {filter}"))?
                .query_map(args, from_row)?
                .collect()
        })
    }

    pub fn record(&self, id: i64) -> DbResult<Option<Record>> {
        Ok(self.records("id = ?1", [id])?.pop())
    }

    /// `body` 里 `at`（JSON Pointer，空表示全部）那一项的完整内容；已清理或删除的报错。
    pub fn resolve(&self, r: &Record, at: &str) -> RequestResult {
        if let Some(e) = &r.damaged {
            return Err(RequestError::failed(format!("记录已损坏：{e}")));
        }
        let v = r.body.pointer(at).cloned();
        if v.is_none() && r.erased() {
            return Err(RequestError::new(ErrorCode::NotFound, ERASED));
        }
        let mut v = v.unwrap_or_default();
        for (p, c) in &r.refs {
            let Some(rest) = p
                .strip_prefix(at)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
            else {
                continue;
            };
            let text: String = self
                .tx(|tx| {
                    tx.prepare_cached("SELECT data FROM contents WHERE hash = ?1")?
                        .query_row([&c.hash], |r| r.get(0))
                        .optional()
                })
                .map_err(RequestError::failed)?
                .ok_or(RequestError::new(ErrorCode::NotFound, "内容已清理"))?;
            if let Some(slot) = v.pointer_mut(rest) {
                *slot = serde_json::from_str(&text).map_err(RequestError::failed)?;
            }
        }
        Ok(v)
    }

    /// 一次运行往账本里写了多少字节。
    pub fn run_bytes(&self, run: i64) -> DbResult<u64> {
        self.sum_bytes("run_id = ?1", [run])
    }

    /// 一个应用从 `since` 到 `now` 开始的运行一共写了多少。
    pub fn app_bytes(&self, app: &str, since: i64) -> DbResult<u64> {
        self.sum_bytes("app = ?1 AND time >= ?2", params![app, since])
    }

    fn sum_bytes(&self, filter: &str, args: impl rusqlite::Params) -> DbResult<u64> {
        self.tx(|tx| {
            tx.prepare_cached(&format!(
                "SELECT COALESCE(SUM(bytes), 0) FROM run_bytes WHERE {filter}"
            ))?
            .query_row(args, |r| r.get::<_, i64>(0))
            .map(|n| n as u64)
        })
    }

    /// 清理过期或超出总量的内容，并记账。返回清理的数量。进行中的运行用到的留着。
    /// `sure`：过没过期以什么时间为准，见 `clock.rs`。
    pub fn purge(&self, now: i64, steady: i64, max_age_ms: i64, max_bytes: i64) -> DbResult<usize> {
        self.tx(|tx| {
            let mut stmt =
                tx.prepare("SELECT hash, time, size FROM contents ORDER BY time DESC")?;
            let rows: Vec<(String, i64, i64)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<DbResult<_>>()?;
            // 只用来算最近一天的量
            tx.execute(
                "DELETE FROM run_bytes WHERE time < ?1",
                [steady - 7 * 86_400_000],
            )?;
            // 没有要清理的，就不用为找出还用得着的翻一遍历史
            let oldest = steady.saturating_sub(max_age_ms);
            let all = (rows.iter()).fold(0i64, |n, (.., size)| n.saturating_add(*size));
            if all <= max_bytes && rows.last().is_none_or(|(_, time, _)| *time >= oldest) {
                return Ok(0);
            }
            let used = in_use(tx)?;
            // 只累计留下来的：一份放不下，不连累比它旧但放得下的
            let mut total: i64 = (rows.iter())
                .filter(|(hash, ..)| used.contains(hash))
                .map(|(.., size)| size)
                .sum();
            let (mut gone, mut bytes) = (0, 0);
            for (hash, time, size) in rows {
                if used.contains(&hash) {
                    continue;
                }
                if time < oldest || total.saturating_add(size) > max_bytes {
                    tx.execute("DELETE FROM contents WHERE hash = ?1", [&hash])?;
                    gone += 1;
                    bytes += size;
                } else {
                    total += size;
                }
            }
            if gone > 0 {
                // 不记哈希：短的内容可以靠猜核对出来
                append(
                    tx,
                    now,
                    NewRecord::new(
                        RecordType::ContentPurged,
                        json!({"note": "内容已清理，用到它们的操作不能再撤销",
                            "count": gone, "bytes": bytes}),
                    ),
                )?;
            }
            Ok(gone)
        })
    }

    /// 用户删除了东西之后调用，抹掉别处旧的那一份：把 WAL 里的写回数据库并清空它；升级前的备份里
    /// 不知道哪里还有，整份删掉，删不掉就出错。
    pub fn checkpoint(&self) -> DbResult<()> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy != 0 {
            eprintln!("账本正忙，刚删除的内容稍后才会从磁盘上抹掉");
        }
        crate::migrate::backup::remove(&self.backup_dir)
            .map_err(|e| refused(format!("已经从账本里删掉了，但{e}")))
    }

    /// 分开存的内容：几份、多少字节；以及整个账本文件的大小。
    pub fn size(&self) -> DbResult<(u64, u64, u64)> {
        self.tx(|tx| {
            tx.query_row(
                "SELECT COUNT(*), COALESCE(SUM(size), 0),
                   (SELECT page_count FROM pragma_page_count) * (SELECT page_size FROM pragma_page_size)
                 FROM contents",
                [],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64)),
            )
        })
    }

    /// 用户手动删除某个时间之前的历史（“只追加”的例外）。
    /// 跨越这个时间点的运行整个保留。试问可以在运行结束很久以后，它跟着那次运行走，
    /// 不影响从哪里分开。
    pub fn delete_history(&self, now: i64, before: i64, parent: i64) -> DbResult<usize> {
        self.tx(|tx| {
            let cut: Option<i64> = tx.query_row(
                "SELECT MIN(MIN(COALESCE(run_id, id), id)) FROM records
                 WHERE time >= ?1 AND type <> 'trial'",
                [before],
                |r| r.get(0),
            )?;
            // 还没结束的运行也保留
            let open: Option<i64> = tx.query_row(
                "SELECT MIN(id) FROM records s WHERE type = 'run_start' AND NOT EXISTS(
                   SELECT 1 FROM records e WHERE e.run_id = s.id AND e.type = 'run_end')",
                [],
                |r| r.get(0),
            )?;
            // 还没处理的事件也是：删了，重启后就不会补上
            let waiting: Option<i64> = tx.query_row(
                &format!("SELECT MIN(id) FROM records WHERE {WAITING_EVENT}"),
                [],
                |r| r.get(0),
            )?;
            let cut = [cut, open, waiting].into_iter().flatten().min();
            let mut cut = cut.unwrap_or(i64::MAX);
            // 跨越这里的运行整个保留，比如发出那个事件的
            while let Some(run) = tx.query_row(
                "SELECT MIN(run_id) FROM records WHERE id >= ?1 AND type <> 'trial'",
                [cut],
                |r| r.get::<_, Option<i64>>(0),
            )? && run < cut
            {
                cut = run;
            }
            let plans = waiting_plans(tx, now)?;
            tx.execute("INSERT INTO flags(name) VALUES('deleting_history')", [])?;
            let n = tx.execute(
                "DELETE FROM records WHERE id < ?1 AND time < ?2 AND type <> 'trial'",
                params![cut, before],
            )?;
            let n = n + tx.execute(
                "DELETE FROM records WHERE type = 'trial' AND NOT EXISTS(
                   SELECT 1 FROM records q WHERE q.id = records.request_id)",
                [],
            )?;
            tx.execute("DELETE FROM flags", [])?;
            crate::ui::glance::forget(tx, None)?;
            tx.execute(
                "DELETE FROM wishes WHERE json_extract(body, '$.updated') < ?1
                   AND json_extract(body, '$.status') <> 'working'",
                [before],
            )?;
            crate::wish::talk::forget_before(tx, before)?;
            crate::wish::draft::forget_gone(tx)?;
            tx.execute(
                "DELETE FROM wish_more WHERE NOT EXISTS(SELECT 1 FROM wishes WHERE id = wish_more.wish)",
                [],
            )?;
            tx.execute(
                // 账本里还留着它的回答时也留着，否则界面上看不到、也删不到
                "DELETE FROM explanations WHERE json_extract(body, '$.ended') < ?1
                   AND json_extract(body, '$.status') <> 'working'
                   AND NOT EXISTS(SELECT 1 FROM records
                     WHERE type = 'explain' AND parent_id = explanations.id)",
                [before],
            )?;
            // 外观是设置，留着；说过的话跟着历史走
            crate::looks::forget_texts(tx, before)?;
            crate::linking::giving::forget_titles(tx, Some(before))?;
            let all = tx
                .prepare("SELECT hash FROM contents")?
                .query_map([], |r| r.get(0))?
                .collect::<DbResult<_>>()?;
            delete_unused(tx, all)?;
            // 等着确认的计划留着，其他的跟着它的预演走
            for (_, p) in plans.iter().filter(|(_, p)| !p.waiting) {
                tx.execute(
                    "DELETE FROM plans WHERE id = ?1 AND NOT EXISTS(
                       SELECT 1 FROM records WHERE id = json_extract(plans.body, '$.run_id'))",
                    [p.id],
                )?;
            }
            forget_rest(tx)?;
            crate::devices::forget(tx)?;
            // 卸载前的记录都不在了，也就不用再分清
            tx.execute(
                "DELETE FROM removed WHERE uninstalled < (SELECT MIN(id) FROM records)
                   AND cleared < (SELECT MIN(id) FROM records)",
                [],
            )?;
            append(
                tx,
                now,
                NewRecord::new(
                    RecordType::HistoryDeleted,
                    json!({"before": before, "deleted": n}),
                )
                .parent(parent),
            )?;
            Ok(n)
        })
    }
}
