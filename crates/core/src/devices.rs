//! 别的设备：认得哪些、各给了什么，从它们来的请求能做什么，账本里记是哪一台。见 docs/design/devices.md。
//!
//! 从别的设备来的请求只走 `Web::call_from`，用户命令都经过 [`System::execute_from`]。能不能做每次现查：
//! - [`need`]：每个用户命令要有什么权限。没有通配，新加的命令不写明编译不过；拿不准的归更严的。
//! - [`allowed`]：那台设备现在有没有。和写下命令的记录在同一个事务里，移除、收回权限马上有效。
//!
//! 对方是不是那台设备由安全层核对，这里只看设备公钥。

use std::{borrow::Cow, collections::BTreeMap};

use rusqlite::{OptionalExtension, Row, Transaction, params, types::Type};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::{
    approver::{ASK_USER, Asked},
    bundled,
    capability::to_value,
    command::{Command, CommandError, CommandErrorCode, CommandResult},
    core::Core,
    ledger::{DbResult, Record, RecordType, field},
    link::pair::Card,
    linking, ports,
    text::{is_deceptive, same_name},
};

/// 设备公钥（Ed25519），就是一台设备的编号。写成 64 个十六进制的字。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DeviceKey(pub [u8; 32]);

impl std::fmt::Display for DeviceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl std::fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "DeviceKey({self})")
    }
}

impl std::str::FromStr for DeviceKey {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || "设备公钥要写成 64 个十六进制的字".to_string();
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let mut out = [0; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
        }
        Ok(Self(out))
    }
}

impl TryFrom<String> for DeviceKey {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}

impl From<DeviceKey> for String {
    fn from(k: DeviceKey) -> Self {
        k.to_string()
    }
}

impl JsonSchema for DeviceKey {
    fn schema_name() -> Cow<'static, str> {
        "DeviceKey".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "pattern": "^[0-9a-fA-F]{64}$"})
    }
}

/// 是什么设备。只用来显示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Phone,
    Computer,
    Server,
}

impl DeviceKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Phone => "手机",
            Self::Computer => "电脑",
            Self::Server => "服务器",
        }
    }
}

/// 在这一台上给了一台设备什么；后一种包括前一种。它给不给我们，是它那边的事。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRights {
    /// 只知道有这台设备、在不在线
    None,
    Operate,
    Approve,
}

impl DeviceRights {
    pub fn title(self) -> &'static str {
        match self {
            Self::None => "没有给权限",
            Self::Operate => "能操作这一台",
            Self::Approve => "能操作这一台，也能替它批准",
        }
    }
}

/// 认得的一台设备。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Device {
    pub key: DeviceKey,
    /// 用户确认过的名字
    pub name: String,
    /// 它自己报的名字，不可信；去掉了看不见的字，太长的截短了
    pub said: String,
    pub kind: DeviceKind,
    /// 我的设备；否则是别人的
    pub mine: bool,
    pub rights: DeviceRights,
    /// 什么时候配对的（毫秒时间戳）
    pub paired: i64,
    /// 最后一次在线
    pub seen: i64,
}

/// 用户在配对时确认过的。
#[derive(Debug, Clone)]
pub struct NewDevice {
    pub key: DeviceKey,
    pub name: String,
    pub said: String,
    pub kind: DeviceKind,
    pub mine: bool,
    pub rights: DeviceRights,
}

/// 在哪台别的设备上做的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnDevice {
    pub key: DeviceKey,
    /// 它现在的名字；移除了的是那时的
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

/// 一件事从别的设备来时，那台设备要有什么权限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Operate,
    Approve,
    /// 给了什么都不行，只能在这一台上做
    Never,
}

/// 每个用户命令从别的设备来时要有什么权限。
///
/// 只看不改的归“能操作”，页面才打得开，也看得到有什么等着批准。例外是整份拿走的，
/// 和批准、改设置那几步开头要看的。
pub fn need(c: &Command) -> Need {
    use Command::*;
    match c {
        // 看和用应用。按钮引起的请求照常送审，那张卡片要用 `Answer` 答复
        Apps {}
        | AppView { .. }
        | AppPicture { .. }
        | AppCanvas { .. }
        | Glance { .. }
        | AppAct { .. }
        | Trigger { .. }
        | ChatProgress { .. }
        | StopChat { .. }
        | FileProgress { .. }
        | StopFiles { .. }
        | Home {}
        | Opened { .. }
        | Problems {}
        | Permissions { .. }
        | Contract { .. }
        | Providers {}
        | Settings { .. }
        | Versions { .. }
        | VersionChanges { .. }
        | Package { .. }
        | BundledApp { .. }
        | AppData { .. }
        | AppDataList { .. }
        | AppDataValue { .. }
        // 看动态，撤销做过的
        | Timeline { .. }
        | Run { .. }
        | UndoRun { .. }
        | UndoRequest { .. }
        | UninstalledApps {}
        | Approvals {}
        | Unanswered {}
        // 许愿、让模型修、解释：做好的只是待启用的版本
        | WishNotice {}
        | Wish { .. }
        | ReplyWish { .. }
        | MoreForWish { .. }
        | CancelWish { .. }
        | SayNext { .. }
        | UnsayNext { .. }
        | WishTalk { .. }
        | LookChanges { .. }
        | CheckFix { .. }
        | Fix { .. }
        | WishStatus { .. }
        | WishProgress { .. }
        | WishCalls { .. }
        | Wishes { .. }
        | Explanations { .. }
        | Explain { .. }
        | ExplainProgress { .. }
        | ExplanationCall { .. }
        // 换外观
        | Look {}
        | PreviewLook { .. }
        | WishLook { .. }
        | CancelLookWish {}
        | UseLook { .. }
        | KeepLook { .. }
        | BackLook { .. }
        | ResetLook {}
        | PinApps { .. }
        | SetAppLook { .. }
        // “我的”里那几页，只看。密钥只有名称和网站
        | Rules {}
        | AutoAllowed {}
        | Secrets {}
        // 邮箱只有地址、服务器、谁在用、收不了的原因
        | MailAccounts {}
        | SecretStore {}
        | Models {}
        | ModelUsage { .. }
        | ModelCalls { .. }
        | Storage {}
        | DataPlace {}
        | About {}
        | Licenses {} => Need::Operate,

        // 批准
        Answer { .. }
        | FillOptional { .. }
        | Rerun { .. }
        | Dismiss { .. }
        | AcceptWishNotice { .. }
        // 装上、启用、停用、换版本、卸载，和其中每一步
        | UpdateBundled { .. }
        | MuteBundled { .. }
        | InspectAppFile { .. }
        | ImportApp { .. }
        | ConfirmPermissions { .. }
        | Preview { .. }
        | ConfirmPlan { .. }
        | AgreeAndEnable { .. }
        | EnableTogether { .. }
        | DiscardPending { .. }
        | Enable { .. }
        | Disable { .. }
        | Rollback { .. }
        | CheckRollback { .. }
        | CheckUninstall { .. }
        | Uninstall { .. }
        // 权限、规则、由谁来做、应用的设置；选文件夹时看得到这台电脑里的文件夹
        | SetPermission { .. }
        | SetThrough { .. }
        | SetOptional { .. }
        | CheckProvider { .. }
        | ChooseProvider { .. }
        | AddRule { .. }
        | RemoveRule { .. }
        | AskInstead { .. }
        | EndWholeRun { .. }
        | SetSettings { .. }
        | Folders { .. }
        // 密钥和模型。外部命令的参数里可能写着密钥，看也不行
        | LlmConfig { .. }
        | SetSecret { .. }
        | RemoveSecret { .. }
        // 邮箱：授权码和密钥一样。试登录会用掉次数，试多了那边会锁账号；文件夹名看得出私事
        | SetMailAccount { .. }
        | RemoveMailAccount { .. }
        | TryMailAccount { .. }
        | MailFolders { .. }
        | SetMailSensitive { .. }
        | SetModelService { .. }
        | RemoveModelService { .. }
        | SetModelPrice { .. }
        | SetModelConfig { .. }
        | RemoveModelConfig { .. }
        | SetModelUse { .. }
        | SetLlmConfig { .. }
        | ListModels { .. }
        | TryModel { .. }
        | TrialInfo { .. }
        | TrialProgress { .. }
        | RunTrial { .. }
        | UseTrial { .. }
        | CancelTrials { .. }
        // 一次拿走一整份
        | ExportApp { .. }
        | ShareApp { .. }
        | Records { .. }
        // 删了不能恢复的，和记录、更新的设置
        | ClearAppData { .. }
        | RemoveAppData { .. }
        | CheckDeleteContents { .. }
        | DeleteContents { .. }
        | DeleteUpgradeBackup {}
        | SetContentRetention { .. }
        | SetRecordInput { .. }
        | CheckUpdates {}
        | SetDailyUpdates { .. }
        | Devices {}
        // 端口转发：别的设备能连到哪里，和这一台连到别的设备
        | Ports {}
        | AddPort { .. }
        | ChangePort { .. }
        | RemovePort { .. }
        | RevokePort { .. }
        | OpenPort { .. }
        | ClosePort { .. } => Need::Approve,

        // 附带的应用（页面的 `/api/sample`），和更新附带的一样；别的代码不能这样装
        Install { package } if bundled::packages().contains(package) => Need::Approve,
        Install { .. }
        | Check { .. }
        | FindContracts { .. }
        | Types {}
        | StartAgent { .. }
        | AgentRequest { .. }
        | EndAgent { .. }
        | AgentWorkdirs {}
        // 能替自己或别的设备加权限
        | RenameDevice { .. }
        | SetDeviceRights { .. }
        | RemoveDevice { .. }
        | NameThisDevice { .. }
        | SetLinking { .. }
        | SetIdentity { .. }
        // 配对要有人在这一台面前
        | StartPairing {}
        | JoinDevice { .. }
        | Pairing {}
        | AcceptPairing { .. }
        | AcceptIntroduced { .. }
        | DeclineIntroduced { .. }
        // 密钥只能由坐在那一台面前的人给、收，也不让别的设备看给过谁
        | Giving {}
        | GiveSecrets { .. }
        | StopGiving { .. }
        | TakeSecrets { .. }
        | DeclineSecrets { .. }
        | ForgetGiven { .. }
        | StopPairing {}
        // 让这一台在公网上开端口，也看得到别的设备什么时候连着
        | HelpOthers { .. }
        | StopHelping {}
        | HelpingNow {}
        // 连同“这台设备做过什么”一起删掉
        | DeleteHistory { .. }
        // 会在这一台上弹出钥匙串的窗口，或改成存明文
        | UnlockSecrets {}
        | MoveSecrets { .. } => Need::Never,
    }
}

/// 名字最多多少个字。
const MAX_NAME: usize = 40;
/// 在线时多久记一次。
const SEEN_EVERY: i64 = 60_000;

fn error(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}

/// 从别的设备来的一个用户命令。
pub(crate) struct Sent<'a> {
    pub device: &'a DeviceKey,
    pub need: Need,
    /// 答复的是哪个待批准的请求
    pub answers: Option<i64>,
}

impl<'a> Sent<'a> {
    pub fn new(device: &'a DeviceKey, c: &Command) -> Self {
        Self {
            device,
            need: need(c),
            answers: match c {
                Command::Answer { id, .. } => Some(*id),
                _ => None,
            },
        }
    }
}

/// 这台设备现在能不能做，不能时说为什么。认得的，顺便记下它在线。
pub(crate) fn allowed(
    tx: &Transaction,
    now: i64,
    device: &DeviceKey,
    need: Need,
) -> DbResult<CommandResult<()>> {
    let Some(rights) = met(tx, now, device)? else {
        let m = "那台设备不认得你现在用的这台，可能已经移除。要用的话，重新配对";
        return Ok(Err(error(CommandErrorCode::UnknownDevice, m)));
    };
    let why = match (need, rights) {
        (Need::Operate, DeviceRights::Operate | DeviceRights::Approve)
        | (Need::Approve, DeviceRights::Approve) => return Ok(Ok(())),
        (_, DeviceRights::None) => {
            "那台设备没有让你现在用的这台操作它。要用的话，到那台设备上的“我的设备”里改"
        }
        (Need::Approve, DeviceRights::Operate) => {
            "你现在用的这台只能操作那台设备，不能替它批准、启用或改设置。请到那台设备上做，或在它的“我的设备”里改"
        }
        (Need::Never, DeviceRights::Operate | DeviceRights::Approve) => {
            "这件事只能在那台设备上做，不能从别的设备做"
        }
    };
    Ok(Err(error(CommandErrorCode::NotGranted, why)))
}

/// 给了这台设备什么；不认得、移除了的没有。
fn met(tx: &Transaction, now: i64, device: &DeviceKey) -> DbResult<Option<DeviceRights>> {
    let key = device.to_string();
    let found: Option<(DeviceRights, i64)> = tx
        .prepare_cached("SELECT rights, seen FROM devices WHERE key = ?1 AND removed IS NULL")?
        .query_row([&key], |r| Ok((read(r, 0)?, r.get(1)?)))
        .optional()?;
    let Some((rights, seen)) = found else {
        return Ok(None);
    };
    // 系统时间往回改过也要写，不然一直显示以后的时间
    if (now - seen).abs() >= SEEN_EVERY {
        tx.execute(
            "UPDATE devices SET seen = ?2 WHERE key = ?1",
            params![key, now],
        )?;
    }
    Ok(Some(rights))
}

/// 记下这条用户命令是从哪台设备来的。
pub(crate) fn note(tx: &Transaction, command: i64, s: &Sent) -> DbResult<()> {
    tx.prepare_cached("INSERT INTO device_commands(command, device, request) VALUES(?1, ?2, ?3)")?
        .execute(params![command, s.device.to_string(), s.answers])
        .map(|_| ())
}

/// 存下来的代号，和交给界面的一样。
fn code<T: Serialize>(v: T) -> String {
    to_value(&v).as_str().unwrap_or_default().into()
}

fn read<T: DeserializeOwned>(r: &Row, i: usize) -> DbResult<T> {
    let text: String = r.get(i)?;
    serde_json::from_value(json!(text))
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, Type::Text, Box::new(e)))
}

const DEVICES: &str = "SELECT key, name, said, kind, mine, rights, paired, seen FROM devices
    WHERE removed IS NULL";

fn device(r: &Row) -> DbResult<Device> {
    Ok(Device {
        key: read(r, 0)?,
        name: r.get(1)?,
        said: r.get(2)?,
        kind: read(r, 3)?,
        mine: r.get(4)?,
        rights: read(r, 5)?,
        paired: r.get(6)?,
        seen: r.get(7)?,
    })
}

/// 认得的设备，先配对的在前。
pub(crate) fn devices_in(tx: &Transaction) -> DbResult<Vec<Device>> {
    tx.prepare_cached(&format!("{DEVICES} ORDER BY paired, key"))?
        .query_map([], device)?
        .collect()
}

/// 已经移除的，没有记录提到它了就不留。
fn forget_removed(tx: &Transaction) -> DbResult<()> {
    tx.execute(
        "DELETE FROM devices WHERE removed IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM device_commands WHERE device = devices.key)",
        [],
    )
    .map(|_| ())
}

/// 不再认得一台，收回给它的。断开它要等提交以后，见 [`Core::after_drop`]。
pub(crate) fn drop_in(tx: &Transaction, now: i64, key: &str) -> DbResult<()> {
    tx.execute(
        "UPDATE devices SET removed = ?2, rights = ?3, said = '' WHERE key = ?1",
        params![key, now, code(DeviceRights::None)],
    )?;
    ports::list::forget_device(tx, key)?;
    forget_removed(tx)?;
    linking::removed(tx, key)
}

/// 删除历史之后：不在了的用户命令，也不用再记是哪台做的。
pub(crate) fn forget(tx: &Transaction) -> DbResult<()> {
    tx.execute(
        "DELETE FROM device_commands
         WHERE NOT EXISTS(SELECT 1 FROM records WHERE records.id = device_commands.command)",
        [],
    )?;
    forget_removed(tx)
}

/// 对方自己报的名字里能显示的部分。
pub(crate) fn tidy(said: &str, max: usize) -> String {
    let shown: String = said.chars().filter(|c| !is_deceptive(*c)).collect();
    let words: Vec<_> = shown.split_whitespace().collect();
    let cut: String = words.join(" ").chars().take(max).collect();
    cut.trim().into()
}

/// 一台设备自己报的名字里能显示的部分；可能一个字也不剩。
pub(crate) fn tidy_name(said: &str) -> String {
    tidy(said, MAX_NAME)
}

/// 用户给这一台自己起的名字。
pub(crate) fn own_name(name: &str) -> CommandResult<String> {
    check_name(&[], &DeviceKey([0; 32]), name)
}

/// 用户起的名字能不能用。`all`：认得的设备；和 `key` 自己的一样不算重名。
fn check_name(all: &[Device], key: &DeviceKey, name: &str) -> CommandResult<String> {
    let bad = |m: String| Err(error(CommandErrorCode::Invalid, m));
    let name = name.trim();
    let same = same_name(name);
    if same.trim().is_empty() {
        return bad("要给这台设备起个名字".into());
    }
    if name.chars().count() > MAX_NAME {
        return bad(format!("名字太长，最多 {MAX_NAME} 个字"));
    }
    if name.chars().any(is_deceptive) {
        return bad("名字里有换行或看不见的控制字符，请去掉".into());
    }
    if (all.iter()).any(|d| d.key != *key && same_name(&d.name) == same) {
        return bad(format!(
            "已经有一台设备叫“{name}”。换个名字；要是同一台重新装过，就先移除旧的"
        ));
    }
    Ok(name.into())
}

impl Core {
    /// 认得的设备，先配对的在前。
    pub fn devices(&self) -> DbResult<Vec<Device>> {
        self.store.tx(devices_in)
    }

    /// 记下的这一台；不认得、移除了的没有。
    pub(crate) fn device(&self, key: &DeviceKey) -> DbResult<Option<Device>> {
        self.store.tx(|tx| {
            tx.prepare_cached(&format!("{DEVICES} AND key = ?1"))?
                .query_row([key.to_string()], device)
                .optional()
        })
    }

    /// 认不认得这台设备，认得就记下它在线；出错当作不认得。
    pub(crate) fn knows_device(&self, device: &DeviceKey) -> bool {
        let met = self.store.tx(|tx| met(tx, self.now(), device));
        met.is_ok_and(|rights| rights.is_some())
    }

    /// 见 [`allowed`]。
    pub(crate) fn check_device(&self, device: &DeviceKey, need: Need) -> CommandResult<()> {
        self.store.tx(|tx| allowed(tx, self.now(), device, need))?
    }

    /// 配对时先填上的名字，用户可以改：对方自己报的，和别的重名就加个数。
    pub fn suggest_device_name(
        &self,
        key: &DeviceKey,
        said: &str,
        kind: DeviceKind,
    ) -> DbResult<String> {
        let all = self.devices()?;
        let base = match tidy(said, MAX_NAME - 4) {
            s if check_name(&[], key, &s).is_err() => kind.title().into(),
            s => s,
        };
        let names = (2..1000).map(|n| format!("{base} {n}"));
        Ok(std::iter::once(base.clone())
            .chain(names)
            .find(|n| check_name(&all, key, n).is_ok())
            .unwrap_or(base))
    }

    /// 配对好了，用户也确认了。由确认配对的那条用户命令调用，它会记账。已经认得的换成新的；
    /// 以前移除过的，旧的记录又对得上它。
    pub fn add_device(&self, d: NewDevice) -> CommandResult<Device> {
        self.add(d, false)
    }

    /// 同意了别的设备介绍来的一台；介绍已经不在了就不行。
    pub(crate) fn add_introduced(&self, d: NewDevice) -> CommandResult<Device> {
        self.add(d, true)
    }

    fn add(&self, d: NewDevice, through: bool) -> CommandResult<Device> {
        let (most, mut less) = (self.limits().devices, false);
        let helps = self.relay_port()?.is_some();
        let added = self.store.tx(|tx| {
            let all = devices_in(tx)?;
            if all.iter().filter(|x| x.key != d.key).count() >= most {
                let m = format!("最多认得 {most} 台设备，先移除不用的");
                return Ok(Err(error(CommandErrorCode::NotReady, m)));
            }
            let name = match check_name(&all, &d.key, &d.name) {
                Ok(n) => n,
                Err(e) => return Ok(Err(e)),
            };
            let now = self.now();
            if let Err(e) = linking::added(tx, self.limits(), now, &d, through, helps, &all)? {
                return Ok(Err(e));
            }
            less = all.iter().any(|x| x.key == d.key && x.rights > d.rights);
            if less && d.rights == DeviceRights::None {
                ports::list::take_back(tx, &d.key.to_string())?;
            }
            let device = Device {
                key: d.key,
                name,
                said: tidy(&d.said, MAX_NAME),
                kind: d.kind,
                mine: d.mine,
                rights: d.rights,
                paired: now,
                seen: now,
            };
            tx.execute(
                "INSERT OR REPLACE INTO devices(key, name, said, kind, mine, rights, paired, seen)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![
                    device.key.to_string(),
                    device.name,
                    device.said,
                    code(device.kind),
                    device.mine,
                    code(device.rights),
                    now
                ],
            )?;
            Ok(Ok(device))
        })??;
        self.words_changed();
        if less {
            self.streams.cut_from(&added.key);
            self.recheck_ports();
        }
        Ok(added)
    }

    /// 认得的一台说了自己现在的名字、是什么设备。用户确认过的名字不变。
    pub(crate) fn device_says(&self, key: &DeviceKey, who: &Card) -> DbResult<()> {
        let (said, kind) = (tidy_name(&who.name), code(who.kind));
        self.store.tx(|tx| {
            tx.prepare_cached(
                "UPDATE devices SET said = ?2, kind = ?3
                 WHERE key = ?1 AND removed IS NULL AND (said <> ?2 OR kind <> ?3)",
            )?
            .execute([key.to_string(), said, kind])
            .map(|_| ())
        })
    }

    /// 改一台认得的设备，返回改好以后全部的。
    fn change_device(
        &self,
        device: &DeviceKey,
        f: impl FnOnce(&Transaction, &str, &[Device]) -> DbResult<CommandResult<()>>,
    ) -> CommandResult<Vec<Device>> {
        self.store.tx(|tx| {
            let all = devices_in(tx)?;
            if all.iter().all(|d| d.key != *device) {
                let m = "不认得这台设备，可能已经移除";
                return Ok(Err(error(CommandErrorCode::NotFound, m)));
            }
            match f(tx, &device.to_string(), &all)? {
                Ok(()) => devices_in(tx).map(Ok),
                Err(e) => Ok(Err(e)),
            }
        })?
    }

    pub(crate) fn rename_device(
        &self,
        device: &DeviceKey,
        name: &str,
    ) -> CommandResult<Vec<Device>> {
        self.change_device(device, |tx, key, all| {
            let name = match check_name(all, device, name) {
                Ok(n) => n,
                Err(e) => return Ok(Err(e)),
            };
            tx.execute("UPDATE devices SET name = ?2 WHERE key = ?1", [key, &name])?;
            Ok(Ok(()))
        })
    }

    pub(crate) fn set_device_rights(
        &self,
        device: &DeviceKey,
        rights: DeviceRights,
    ) -> CommandResult<Vec<Device>> {
        let mut less = false;
        let left = self.change_device(device, |tx, key, all| {
            less = all.iter().any(|d| d.key == *device && d.rights > rights);
            let sql = "UPDATE devices SET rights = ?2 WHERE key = ?1";
            tx.execute(sql, [key, &code(rights)])?;
            // 说了什么都不给，能连到的端口也不给；只是从能批准改成能操作的，留着
            if less && rights == DeviceRights::None {
                ports::list::take_back(tx, key)?;
            }
            Ok(Ok(()))
        })?;
        // 收回了的，写进账本以后才断：它马上重新连来，查到的已经是新的
        if less {
            self.streams.cut_from(device);
            self.recheck_ports();
        }
        Ok(left)
    }

    /// 用户移除了一台。
    pub(crate) fn remove_device(&self, device: &DeviceKey) -> CommandResult<Vec<Device>> {
        self.drop_device(device, true)
    }

    /// 马上不再认得，和它之间的流也断开。有记录提到它的，留下名字给那些记录用。
    /// `chosen`：用户不要它了；否则是这一台换了身份，都要重新配对。
    pub(crate) fn drop_device(
        &self,
        device: &DeviceKey,
        chosen: bool,
    ) -> CommandResult<Vec<Device>> {
        let mut name = None;
        let left = self.change_device(device, |tx, key, all| {
            drop_in(tx, self.now(), key)?;
            if chosen {
                name = all
                    .iter()
                    .find(|d| d.key == *device)
                    .map(|d| d.name.clone());
                let name = name.as_deref().unwrap_or_default();
                linking::giving::lost(tx, self.now(), key, name)?;
                let most = self.limits().devices_gone;
                linking::note_gone(tx, most, self.now(), key, "removed")?;
                linking::tell_removed(tx, key, all)?;
            }
            Ok(Ok(()))
        })?;
        self.after_drop(device)?;
        if let Some(name) = name {
            self.notify_lost(device, &name)?;
        }
        Ok(left)
    }

    /// 账本里已经移除了：断开它，忘掉怎么连它。
    pub(crate) fn after_drop(&self, device: &DeviceKey) -> CommandResult<()> {
        self.streams.cut(device);
        self.words_changed();
        self.recheck_ports();
        self.forget_ports(device);
        self.forget_link(device)?;
        Ok(())
    }

    /// 引起一次运行的用户命令是在哪台别的设备上做的。`parent`：那条命令，或它发出的事件。
    pub(crate) fn device_behind(&self, parent: Option<i64>) -> DbResult<Option<OnDevice>> {
        let Some(parent) = parent else {
            return Ok(None);
        };
        self.on_device(
            "c.command IN (?1, (SELECT parent_id FROM records WHERE id = ?1 AND type = 'event'))",
            parent,
        )
    }

    /// 一次运行是从哪台别的设备上点出来的。
    pub(crate) fn run_from(&self, run: i64) -> DbResult<Option<DeviceKey>> {
        let parent = self.store.tx(|tx| {
            tx.prepare_cached("SELECT parent_id FROM records WHERE id = ?1")?
                .query_row([run], |r| r.get(0))
                .optional()
        })?;
        Ok(self.device_behind(parent.flatten())?.map(|d| d.key))
    }

    /// 问过用户的请求，是在哪台别的设备上答复的。没有答复成的不算。
    pub(crate) fn answered_on(&self, request: i64, asked: &[Asked]) -> DbResult<Option<OnDevice>> {
        if asked.iter().all(|a| a.capability != ASK_USER) {
            return Ok(None);
        }
        let done = format!(
            "c.request = ?1 AND EXISTS(SELECT 1 FROM records r WHERE r.parent_id = c.command
               AND r.type = 'command_result' AND {} = 'succeeded')",
            field("r", "$.status")
        );
        self.on_device(&done, request)
    }

    fn on_device(&self, filter: &str, id: i64) -> DbResult<Option<OnDevice>> {
        self.store.tx(|tx| {
            tx.prepare_cached(&format!("{ON_DEVICE} WHERE {filter}"))?
                .query_row([id], on_device)
                .optional()
        })
    }

    /// 给导出的记录写上：从别的设备来的用户命令各是哪一台。
    pub(crate) fn note_devices(&self, records: &mut [Record]) -> DbResult<()> {
        let (Some(first), Some(last)) = (records.first(), records.last()) else {
            return Ok(());
        };
        let of: BTreeMap<i64, OnDevice> = self.store.tx(|tx| {
            tx.prepare_cached(&format!("{ON_DEVICE} WHERE c.command BETWEEN ?1 AND ?2"))?
                .query_map([first.id, last.id], |r| Ok((r.get(3)?, on_device(r)?)))?
                .collect()
        })?;
        for r in records.iter_mut().filter(|r| r.kind == RecordType::Command) {
            r.device = of.get(&r.id).cloned();
        }
        Ok(())
    }
}

const ON_DEVICE: &str = "SELECT d.key, d.name, d.removed IS NOT NULL, c.command
    FROM device_commands c CROSS JOIN devices d ON d.key = c.device";

fn on_device(r: &Row) -> DbResult<OnDevice> {
    Ok(OnDevice {
        key: read(r, 0)?,
        name: r.get(1)?,
        removed: r.get(2)?,
    })
}
