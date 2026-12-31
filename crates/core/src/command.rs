//! 用户的全部操作。命令行、网页界面和 MCP 都只通过 `System::execute(Command)`。
//! 扩展：在 `Command` 和 `Response` 各加一项，再在 system.rs 的 `perform` 里处理。
//!
//! 约定：**这里返回的都是原始数据，由界面在显示时转义。** 名称、摘要、错误信息、日志等
//! 都可能带有应用、文件名、网页、agent、模型给的内容。每个字段单独转义
//! （`text::escape`，网页界面还要转义 HTML），一个字段只占一行；多行内容逐行加前缀，
//! 让人一眼看出不是系统说的。通知（`Notification`）同样如此。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    agent::{AgentSpec, AgentStarted},
    app_file::{AppFile, FileInfo, FromFile, ImportResult},
    approver::{Choice, ListedRule, Requester, Rule, RuleSpec},
    asking::PendingApproval,
    auto_allowed::AutoAllowed,
    broker::PlanItem,
    bundled::BundledInfo,
    bundled_updates::BundledUpdate,
    contents::{ContentScope, ContentsReport, StorageInfo, WishCallContent},
    contract::{Contract, FoundContract},
    data_place::DataPlace,
    devices::{DeviceKey, DeviceRights},
    examples::ExampleResult,
    explain::{ExplainAsk, ExplainInfo, Explanation},
    failure::Failure,
    home::Home,
    ledger::Record,
    linking::{DevicesInfo, GivingInfo, HelpingNow, PairingNow, TakeSecret, TakeService},
    llm::{LlmConfig, LlmUse},
    looks::{AppLook, Look, LookInfo, LookNow, LookPreview, wish::LookWish},
    mail::accounts::{MailAccounts, MailInfo, MailSettings},
    manifest::{Config, Manifest, Package, PermissionItem, Receive, SettingSpec},
    model_usage::{CallCursor, ModelCalls, ModelUsage},
    models::{
        Cost, ListedModel, ModelConfig, ModelParams, ModelService, ModelsInfo, Price, ServiceInfo,
    },
    optional::OptionalAnswer,
    picking::PickedFile,
    ports::{PortSpec, PortsInfo},
    progress::{
        ChatProgress, CodeSeen, ExplainProgress, FileProgress, TrialProgress, WishProgress,
    },
    providers::{ProviderCheck, Selection},
    review::PermissionReview,
    secrets::{SecretInfo, SecretPlace, SecretStore, SecretValue},
    sends::{Always, Lasts, PerDay},
    timeline::{RunDetail, TimelineEntry},
    trial::{Trial, TrialInfo},
    types::Reply,
    ui::{
        diff::LookChanges,
        look::{Color, Icon},
        picture::AppPicture,
        view::{Glance, View},
    },
    unanswered::Unanswered,
    uninstall::{AppData, AppDataList, AppDataValue, UninstallCheck, UninstalledApp},
    updates::{About, Licenses},
    wish::{Wish, WishNotice, fix::FixCheck, talk::Talk},
};

/// 用户命令。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// 检查应用包（清单、语法、例子），不安装
    Check {
        package: Box<Package>,
    },
    /// 安装一个版本，成为待启用版本；例子不通过则拒绝
    Install {
        package: Box<Package>,
    },
    /// 附带的一个应用，装之前看它是什么、要什么
    BundledApp {
        app: String,
    },
    /// 附带的应用有新版（`AppInfo::bundled_update`）：装成待启用的版本，正在用的不变
    UpdateBundled {
        app: String,
    },
    /// 附带的这一版不再在首页提醒
    MuteBundled {
        app: String,
    },
    /// 查看待启用（没有则为正在用的）版本的权限
    Permissions {
        app: String,
        /// 有待启用的版本时，也看正在用的
        #[serde(default)]
        active: bool,
    },
    /// 收紧一条权限，或放回“允许”。马上生效，对正在用的版本也是
    SetPermission {
        app: String,
        of: PermissionItem,
        choice: Choice,
        /// 放回“允许”时要带上看到的那一条的 `seen`
        #[serde(default)]
        seen: Option<String>,
        /// 往网站提交的选“允许”时：最多自动提交几次。不写就照现在的，没有选过就是 20 次
        #[serde(default)]
        per_day: Option<PerDay>,
        /// 往网站提交的选“允许”时：自动提交多久，从现在算起。不写就照现在的；没有选过、已经到期的是一直
        #[serde(default)]
        lasts: Option<Lasts>,
        /// 往网站提交的选“允许”时：只在用户操作它时直接提交，它自己运行时先问。不写就照现在的，没有选过是不分
        #[serde(default)]
        only_action: Option<bool>,
        /// 往网站提交的选“允许”时：只改正在用的版本。不写时，有待启用的版本就只为它选，启用时才生效
        #[serde(default)]
        active: bool,
    },
    /// 你在批准时选过：别的应用请求 `app` 时，以后都直接提交。改次数、期限，或收回（以后每次问）。马上生效。
    /// 这里不能给，要在批准的时候看着内容给
    SetThrough {
        app: String,
        of: PermissionItem,
        /// 由谁请求出来的，照权限里列的写
        by: Vec<Requester>,
        /// 改成怎样，没写的几样照旧；不写就是收回
        #[serde(default)]
        to: Option<Always>,
    },
    /// 一组用到时才要的权限：收回给过的，改回用到时再问；`refuse` 是不给，也不再问。马上生效。
    /// 这里不能给，要在用到时看着内容给
    SetOptional {
        app: String,
        name: String,
        #[serde(default)]
        refuse: bool,
    },
    /// 看约定：交出去什么、拿回来什么、哪些不记账
    Contract {
        capability: String,
        /// 对哪个应用来说：问模型记不记内容，每个应用可以不同；别的应用实现的能力，看它带的那一份
        #[serde(default)]
        app: Option<String>,
    },
    /// 按名字找约定的全文：wishledger 定的，和装着的应用带着的
    FindContracts {
        name: String,
    },
    /// 别的应用实现的能力，各由谁来做
    Providers {},
    /// 一份约定改由另一个应用来做会怎样；什么也不改
    CheckProvider {
        /// 约定的校验和
        sha256: String,
        app: String,
    },
    /// 选用：以后请求这份约定的都交给它
    ChooseProvider {
        sha256: String,
        app: String,
        /// 看到的那份 `ProviderCheck` 的标识；期间变了就不做
        seen: String,
    },
    /// 确认看过的权限
    ConfirmPermissions {
        app: String,
        digest: String,
    },
    /// 预演待启用（没有则为正在用的）版本，得到计划
    Preview {
        app: String,
    },
    /// 执行看过的计划；如果是待启用版本，随后启用它
    ConfirmPlan {
        plan: i64,
    },
    /// 看过权限和打开时的样子（`AppView` 的 `preview`）后，同意并启用待启用的版本。
    /// 只用于只有界面的应用，其他的要预演
    AgreeAndEnable {
        app: String,
        /// 看到的那份权限的 `one_step`；之后版本、设置或权限变了则报错
        seen: String,
    },
    /// 它要请求的能力没有应用来做、附带的应用能做时：看过两边的权限后，装好并启用附带的，
    /// 选用它们来做，再启用它自己。要先预演的只确认权限，之后照常预演。要么都做成，要么都没做
    EnableTogether {
        app: String,
        /// 看到的那份权限的 `together`；之后任何一边变了则报错
        seen: String,
    },
    /// 放弃待启用的版本和设置；从没启用过的应用就此卸载
    DiscardPending {
        app: String,
        /// 看到的是哪个版本；写了就核对，期间换成了别的则报错
        #[serde(default)]
        version: Option<u32>,
    },
    Settings {
        app: String,
    },
    /// 改设置：产生新的待启用配置，需要重新预演
    SetSettings {
        app: String,
        values: BTreeMap<String, String>,
    },
    /// 选文件夹用：一个文件夹里有哪些文件夹；不写就从个人文件夹开始
    Folders {
        #[serde(default)]
        folder: Option<String>,
    },
    Enable {
        app: String,
    },
    Disable {
        app: String,
    },
    /// 卸载一个应用会怎样；什么也不改
    CheckUninstall {
        app: String,
    },
    /// 卸载应用：删掉它的全部版本、设置和保存的数据，不能恢复。做过的事仍在时间线里
    Uninstall {
        app: String,
        /// 看到的那份 `UninstallCheck` 的标识；期间变了就不做
        digest: String,
        /// 运行、许愿、解释的内容也一起删，留下记录
        #[serde(default)]
        contents: bool,
    },
    /// 卸载过、现在没有装着的应用，时间线里还有它们做过的事
    UninstalledApps {},
    /// 应用保存了多少数据
    AppData {
        app: String,
    },
    /// 清除应用保存的数据，应用还在；不能恢复
    ClearAppData {
        app: String,
    },
    /// 应用保存了哪些数据，按键排，一页一页列；不带内容
    AppDataList {
        app: String,
        /// 从这个键之后接着列
        #[serde(default)]
        after: Option<String>,
    },
    /// 一条数据的内容，长的分段
    AppDataValue {
        app: String,
        key: String,
        /// 上一段的 `next`
        #[serde(default)]
        from: usize,
    },
    /// 只删这几条数据；和清除数据一样不能恢复，以前对它的数据的改动也都不能再撤销
    RemoveAppData {
        app: String,
        keys: Vec<String>,
    },
    /// 把应用的代码、设置和它保存的数据导出成应用文件，给自己备份
    ExportApp {
        app: String,
    },
    /// 做一个发给别人的应用文件：只有清单、代码、例子和选了的设置，没有保存的数据
    ShareApp {
        app: String,
        /// 带上哪几项设置现在的值；密钥、文件夹不能带
        #[serde(default)]
        settings: Vec<String>,
    },
    /// 看应用文件里有什么，不装，也不运行里面的代码
    InspectAppFile {
        /// `AppFile`，由核心检查
        file: Value,
    },
    /// 装应用文件，成为待启用版本；带来的数据启用时才放回。同一个应用装着时拒绝
    ImportApp {
        /// `AppFile`，由核心检查
        file: Value,
    },
    /// 手动触发，等运行结束
    Trigger {
        app: String,
    },
    /// 画出应用的界面。只读，不记账
    AppView {
        app: String,
        /// 看待启用的版本（要预演的应用，权限要确认过）；默认看正在用的
        #[serde(default)]
        preview: bool,
        /// 用户在写了 `search_all` 的地方搜的字，交给应用
        #[serde(default)]
        search: Option<String>,
    },
    /// 取界面里的一张图片，见 `ui/picture.rs`。应用拿不到它
    AppPicture {
        app: String,
        /// `AppView` 给的编号
        drawing: u64,
        /// 照界面里写的
        path: String,
        /// 点开看的大图；默认是缩略图
        #[serde(default)]
        large: bool,
        /// 已经有的那张的 `mark`
        #[serde(default)]
        have: Option<String>,
    },
    /// 应用的代码，画布在界面里跑它，见 `ui/canvas.rs`
    AppCanvas {
        app: String,
        /// `AppView` 给的版本；已经换了就报错
        version: u32,
        #[serde(default)]
        preview: bool,
    },
    /// 应用现在的要点；存下的旧了才画一次界面。首页先用 `Apps` 里存下的，再对 `glance_stale` 的用它
    Glance {
        app: String,
    },
    /// 在应用的界面里做一次操作，等运行结束。不等于批准：应用发出的请求照常送审
    AppAct {
        app: String,
        /// 看到的界面是哪个版本画的；已经换了就报错
        version: u32,
        /// 操作名
        action: String,
        #[serde(default)]
        data: Value,
        /// 表单里填的
        #[serde(default)]
        values: BTreeMap<String, String>,
        /// 按钮上的字，写进时间线
        #[serde(default)]
        label: String,
        /// 界面给这一下起的名字；它引起的待批准请求带着它（`PendingApproval::tap`），界面好在原处问。
        /// 只在内存里，不给应用看
        #[serde(default)]
        tap: Option<String>,
        /// 表单里当场选的文件，字段名 → 文件；`values` 里也要有那一项。要写 `tap`。只在内存里，见 `picking.rs`
        #[serde(default, skip_serializing)]
        picked: BTreeMap<String, PickedFile>,
    },
    /// 撤销一次运行里所有可撤销的操作
    UndoRun {
        run: i64,
    },
    /// 只撤销一个操作
    UndoRequest {
        request: i64,
    },
    Timeline {
        #[serde(default)]
        app: Option<String>,
        /// 只要 id 小于它的
        #[serde(default)]
        before: Option<i64>,
        #[serde(default = "default_limit")]
        limit: usize,
        /// 失败、被拒绝、第一次出现的行为排在前面
        #[serde(default = "yes")]
        attention_first: bool,
    },
    Run {
        run: i64,
    },
    Rules {},
    AddRule {
        rule: RuleSpec,
    },
    RemoveRule {
        id: i64,
    },
    /// 现在哪些情况不问用户就会做
    AutoAllowed {},
    /// 把一条“先问模型”的规则改成先问用户。编号会变
    AskInstead {
        id: i64,
    },
    /// 收回一次“这次运行里都允许”。`request`：当时批准的那个请求
    EndWholeRun {
        request: i64,
    },
    /// 密钥库里有哪些密钥，不含值
    Secrets {},
    /// 新建密钥（不写 `id`），或修改已有的
    SetSecret {
        #[serde(default)]
        id: Option<String>,
        /// 名称；空着就用网站
        #[serde(default)]
        title: String,
        /// 只能发给哪个网站
        send_to: String,
        /// 不写则保持原来的。记账时去掉
        #[serde(default)]
        value: Option<SecretValue>,
        /// 新建时：值是完整的网址，网址本身就是密钥，如 webhook。已有的不能改
        #[serde(default)]
        address: bool,
    },
    RemoveSecret {
        id: String,
    },
    /// 密钥的值现在存在哪里
    SecretStore {},
    /// 再向系统的钥匙串要一次主密钥，可能弹窗
    UnlockSecrets {},
    /// 换一种存法，已有的也换过去
    MoveSecrets {
        to: SecretPlace,
        /// 打不开的先加密着留下，不等解锁。不写时，有一条要等解锁就什么也不改
        #[serde(default)]
        leave_locked: bool,
    },
    /// 用户加的邮箱，不含授权码
    MailAccounts {},
    /// 加一个邮箱，或改已有的。会真的登录一次，登录得了才存
    SetMailAccount {
        account: MailSettings,
        /// 授权码；已有的邮箱不写就用原来的。记账时去掉
        #[serde(default)]
        code: Option<SecretValue>,
    },
    /// 用存着的授权码再登录一次；以前登录不了的，登录得了就接着用
    TryMailAccount {
        address: String,
    },
    /// 这个邮箱里有哪些文件夹，要登录一次
    MailFolders {
        address: String,
    },
    /// 不再用这个邮箱，授权码一起删掉；邮箱里的邮件不受影响
    RemoveMailAccount {
        address: String,
    },
    /// 让不让一个应用看像验证码、重置密码的邮件。默认不让，马上生效
    SetMailSensitive {
        app: String,
        on: bool,
    },
    /// 模型服务、模型配置，和各用途用哪套
    Models {},
    /// 最近几天谁用了模型、花了多少
    ModelUsage {
        days: u32,
    },
    /// 最近几天每一次问模型，新的在前，一次取一段；没有内容
    ModelCalls {
        days: u32,
        /// 从上一段的 `next` 往更早取
        #[serde(default)]
        before: Option<CallCursor>,
    },
    /// 新建模型服务（不写 `id`），或修改已有的
    SetModelService {
        #[serde(default)]
        id: Option<String>,
        service: ModelService,
        /// 填了就存进密钥库给它用。记账时去掉
        #[serde(default)]
        key: Option<SecretValue>,
        /// 要换花费单位，每天的上限已经按新单位填过。不写的话，单位变了就不接受
        #[serde(default)]
        change_unit: bool,
    },
    RemoveModelService {
        id: String,
    },
    /// 填一个模型的单价，对方不报告花费时用来估算；不写 `price` 就是去掉
    SetModelPrice {
        service: String,
        /// 模型在模型服务里的名字
        model: String,
        #[serde(default)]
        price: Option<Price>,
    },
    /// 新建模型配置（不写 `id`），或修改已有的：所有用它的用途都会变
    SetModelConfig {
        #[serde(default)]
        id: Option<String>,
        config: ModelConfig,
    },
    RemoveModelConfig {
        id: String,
        /// 还有用途在用它时，改用哪一套
        #[serde(default)]
        replace_with: Option<String>,
    },
    /// 一个用途（`default`、`approval`、`wish`、`explain`、`app:应用`、`app:应用/用途`）用哪套配置
    SetModelUse {
        #[serde(rename = "use")]
        what: String,
        /// 不写则跟着上一级；审批和许愿可以写 `command`，用外部命令
        #[serde(default)]
        config: Option<String>,
    },
    /// 模型服务有哪些模型
    ListModels {
        service: String,
    },
    /// 用一套配置真的问一句，看能不能用；会花一点钱
    TryModel {
        config: String,
    },
    /// 一次问模型能不能换个模型试问：会发给谁、大约多少词元和花费，和已经有的回答
    TrialInfo {
        request: i64,
    },
    /// 试问：用一套配置把当时发出去的原样再问一次，只用来比较；会花钱
    RunTrial {
        request: i64,
        config: String,
        /// 临时换掉那套配置的参数，不存下来
        #[serde(default)]
        params: Option<ModelParams>,
        /// 看到的那份配置和模型服务（`TrialChoice` 里的），改过就不发
        digest: String,
    },
    /// 那个用途以后就用试过的这一套；已有一样的配置就用它，没有就另存一套
    UseTrial {
        trial: i64,
        /// 看到的那份（`Trial::adopt` 里的），改过就不换
        digest: String,
    },
    /// 不再等这个请求正在进行的试问
    CancelTrials {
        request: i64,
    },
    /// 待批准：正在等用户答复的请求
    Approvals {},
    /// 答复一个待批准的请求。`digest` 是看到的那份的标识；过期、重复或内容不同都会报错
    Answer {
        id: i64,
        digest: String,
        allow: bool,
        /// 写给请求方看的话，也会记账
        #[serde(default)]
        note: String,
        /// 批准时：这次运行里，这一条都允许。只有应用的请求能选
        #[serde(default)]
        whole_run: bool,
        /// 批准往网站提交时：以后都允许。就是把这一条的权限开关改成“允许”
        #[serde(default)]
        always: Option<Always>,
        /// 问的是用到时才要的权限时：“给它”和批准一起用，“不给”和拒绝一起用；不写就只算这一次
        #[serde(default)]
        optional: Option<OptionalAnswer>,
    },
    /// 在要权限的卡上填设置：只能填卡上列出的几项。什么都不存，返回照新的范围重画的那张卡，
    /// 标识也换了；选了“给它”才一起存。这条命令不记账；`secrets`（刚填的新密钥）也不在回复里
    FillOptional {
        id: i64,
        digest: String,
        #[serde(default)]
        values: BTreeMap<String, String>,
        #[serde(default)]
        secrets: BTreeMap<String, SecretValue>,
    },
    /// 没等到答复的请求
    Unanswered {},
    /// 重新运行一次没等到答复的那次运行，等它结束。`request` 是请求的编号，`digest` 是看到的那份的标识
    Rerun {
        request: i64,
        digest: String,
        /// 批准这个请求：遇到完全相同的不再问，只算一次。否则到时再问
        allow: bool,
    },
    /// 不允许一个没等到答复的请求：从列表里去掉，不重新运行
    Dismiss {
        request: i64,
    },
    /// 审批和许愿不用模型配置时，使用模型的外部命令是什么
    LlmConfig {
        #[serde(default, rename = "use")]
        what: LlmUse,
    },
    /// 改成用这个外部命令；为空则恢复默认
    SetLlmConfig {
        #[serde(default, rename = "use")]
        what: LlmUse,
        config: Option<LlmConfig>,
    },
    /// 对一个工作目录启动 agent 会话
    StartAgent {
        agent: AgentSpec,
    },
    /// agent 发出的一个请求，照常审批和记账
    AgentRequest {
        run: i64,
        capability: String,
        args: Value,
        #[serde(default)]
        reason: Option<String>,
    },
    /// agent 会话结束
    EndAgent {
        run: i64,
        /// 出错原因；没有表示正常结束
        #[serde(default)]
        error: Option<String>,
        /// agent 自己的说法，仅供参考
        #[serde(default)]
        says: Option<String>,
        /// 对话里 agent 说过的话
        #[serde(default)]
        log: String,
    },
    /// agent 用过的全部工作目录：里面的程序可能被它换过，不要在沙箱外执行
    AgentWorkdirs {},
    /// 许愿之前要告诉用户的：内容会发给谁。没有同意过就不能许愿
    WishNotice {},
    /// 用户看过说明并同意。`to` 和说明里的相同
    AcceptWishNotice {
        to: String,
    },
    /// 许愿：生成一个应用；写了 `app` 则是修改它。马上返回，在后台进行，用 `WishStatus` 看进度。
    /// 做好后安装为待启用版本，其余步骤仍要用户逐一确认
    Wish {
        text: String,
        #[serde(default)]
        app: Option<String>,
    },
    /// 回答许愿中的提问；失败、做不到或取消之后，用来补充说明再试（可以为空）
    ReplyWish {
        wish: i64,
        #[serde(default)]
        text: String,
    },
    /// 花到了上限的许愿：用户再给一份，接着做。`times` 是 `over` 里的，别处已经加过就不再加；
    /// `text` 是补充说明，可以为空
    MoreForWish {
        wish: i64,
        times: u32,
        #[serde(default)]
        text: String,
    },
    CancelWish {
        wish: i64,
    },
    /// 接着 `wish` 再说一句：正在写就先排着，做好了就对应用现在的版本再许一次愿。
    /// 做好后同样只是待启用版本。`text` 为空：把停住的、排着的接着做
    SayNext {
        wish: i64,
        #[serde(default)]
        text: String,
    },
    /// 撤回还排着的一句；`said` 是它的 `id`
    UnsayNext {
        wish: i64,
        said: i64,
    },
    /// 和这次许愿一串的全部，以及做出来的应用现在怎样
    WishTalk {
        wish: i64,
    },
    /// 两个版本看起来差在哪里：用同样的数据、同一时刻各画一次来比，另有权限、设置和例子。
    /// 只读，也不能看还没有确认过权限、不能一步启用的版本的界面
    LookChanges {
        app: String,
        from: u32,
        to: u32,
    },
    /// 让模型修一次运行之前要告诉用户的：为什么失败，会把什么发给谁。什么也不改
    CheckFix {
        run: i64,
    },
    /// 让模型修：对那次运行的应用许愿，带上选好的材料。和许愿一样在后台进行，
    /// 做好后是待启用版本
    Fix {
        run: i64,
        /// 用户的说明；没有失败的运行必须写哪里不对
        #[serde(default)]
        text: String,
        /// 带上哪些材料（`FixCheck` 里的 id）
        #[serde(default)]
        with: Vec<String>,
        /// 看到的是发给谁
        to: String,
        /// 看到的那份 `FixCheck` 的标识
        digest: String,
        /// 知道多半不是代码的错，还是要改
        #[serde(default)]
        anyway: bool,
    },
    /// 两个版本的清单和代码差在哪里
    VersionChanges {
        app: String,
        from: u32,
        to: u32,
    },
    /// 一次许愿的进度和结果
    WishStatus {
        wish: i64,
    },
    /// 许愿正做到哪一步；没有在进行则为空。`thinking`：也要思考的内容
    WishProgress {
        wish: i64,
        #[serde(default)]
        thinking: bool,
        /// 也要写到一半的代码，从这里接着
        #[serde(default)]
        code: Option<CodeSeen>,
    },
    /// 正在进行的解释说到哪里了；没有在进行则为空
    ExplainProgress {
        app: String,
    },
    /// 应用里的对话，模型的回答正写到哪里；没有在进行则为空。
    /// `request`、`from`：上次拿到的 `request` 和 `next`，只给后面新写的
    ChatProgress {
        app: String,
        #[serde(default)]
        request: Option<i64>,
        #[serde(default)]
        from: usize,
    },
    /// 停止应用里正在进行的一次回答。已经答完了就什么也不做
    StopChat {
        app: String,
        request: i64,
    },
    /// 正在复制、算校验和的运行做到哪里了。`app`：只看这个应用的
    FileProgress {
        #[serde(default)]
        app: Option<String>,
    },
    /// 停止一次运行里的复制：做到一半的那个不留下，后面的不再做，已经做完的不动
    StopFiles {
        run: i64,
    },
    /// 一次提问正在进行的试问
    TrialProgress {
        request: i64,
    },
    /// 最近的许愿，新的在前
    Wishes {
        #[serde(default = "default_limit")]
        limit: usize,
    },
    /// 一个应用的解释，和开始之前要告诉用户的：会发给谁
    Explanations {
        app: String,
    },
    /// 让模型解释应用，或回答关于它的问题；等到有结果，会花一点钱。
    /// `version`、`to` 和看到的相同，不同则报错
    Explain {
        app: String,
        version: u32,
        to: String,
        ask: ExplainAsk,
    },
    /// 一次解释里发给模型的内容和它的回答
    ExplanationCall {
        explanation: i64,
    },
    /// 一个版本的清单、源码和例子；不写版本则为待启用（没有则为正在用的）
    Package {
        app: String,
        #[serde(default)]
        version: Option<u32>,
    },
    Apps {},
    Versions {
        app: String,
    },
    /// 换回旧版本。权限和正在用的相同则立即生效，否则要重新确认和预演
    Rollback {
        app: String,
        version: u32,
    },
    /// 换回这个版本会怎样：会不会马上生效，数据会不会变。什么也不改
    CheckRollback {
        app: String,
        version: u32,
    },
    /// 需要用户留意的事：暂停、连续失败、结果未知
    Problems {},
    /// 原始账本记录，用来导出
    Records {
        #[serde(default)]
        after: i64,
        #[serde(default = "default_limit")]
        limit: usize,
        /// 把分开存的大块内容放回记录里
        #[serde(default)]
        contents: bool,
    },
    /// 首页上哪些应用常用
    Home {},
    /// 用户打开了一个应用：常用的排在前面。不记账
    Opened {
        app: String,
    },
    /// 内容保留多久、现在占了多少
    Storage {},
    /// 数据存在哪、占多大，和不在那里的还有什么
    DataPlace {},
    /// 现在就删掉升级数据之前的备份
    DeleteUpgradeBackup {},
    /// 这是哪一版、有没有新的（上次看到的，不联网）
    About {},
    /// 编译在程序里的许可证
    Licenses {},
    /// 现在联网看一次有没有新的试用版。只看，不下载
    CheckUpdates {},
    /// 要不要每天自动看一次
    SetDailyUpdates {
        on: bool,
    },
    /// 大块内容多少天后自动清理、一共最多多少 MB；不写表示不按它清理。马上按新的清理一次
    SetContentRetention {
        #[serde(default)]
        days: Option<u32>,
        #[serde(default)]
        max_mb: Option<u32>,
    },
    /// 记不记发给模型的完整内容。写了 `app` 是这个应用问模型时的，不写是许愿和解释应用的
    SetRecordInput {
        #[serde(default)]
        app: Option<String>,
        on: bool,
    },
    /// 一次许愿里，每次发给模型的内容和它的回答
    WishCalls {
        wish: i64,
    },
    /// 如果删除这些内容，会删掉多少、哪些操作不能再撤销；什么也不改
    CheckDeleteContents {
        what: ContentScope,
    },
    /// 删除内容，但留下“发生过这件事”的记录
    DeleteContents {
        what: ContentScope,
    },
    /// 删除某个时间（毫秒时间戳）之前的历史，连记录一起
    DeleteHistory {
        before: i64,
    },
    /// wishledger 自己的外观：现在用的、存着的、现成的
    Look {},
    /// 一份外观画出来是什么样，不合格就报错；什么也不改
    PreviewLook {
        look: Box<Look>,
    },
    /// 用一句话换外观：问一次模型，等到有结果，会花一点钱。得到的先给用户预览，不换上
    WishLook {
        text: String,
        /// 看到的是发给谁
        to: String,
        /// 在哪份的基础上改；不写是现在用的
        #[serde(default)]
        from: Option<Box<Look>>,
    },
    /// 不再等 `WishLook` 的回答
    CancelLookWish {},
    /// 换上一份外观，开始试用：一分钟内没有 `KeepLook` 就自动换回上一次保留的
    UseLook {
        look: Box<Look>,
        /// 是保存的哪一份；改过就不写
        #[serde(default)]
        saved: Option<i64>,
    },
    /// 保留正在试用的
    KeepLook {
        id: i64,
    },
    /// 不要正在试用的，换回去
    BackLook {
        id: i64,
    },
    /// 恢复默认的外观，立即生效，不用试用；第一次打开时跳过选择也用它
    ResetLook {},
    /// 固定哪些应用，按顺序，立即生效；以前存着的外观也跟着改
    PinApps {
        pinned: Vec<String>,
    },
    /// 给一个应用的界面单独调，立即生效；没写的项跟随整体，都不写就是恢复跟随
    SetAppLook {
        app: String,
        look: AppLook,
    },
    /// “我的设备”：这一台叫什么，认得的别的设备各怎样，见 devices.rs、linking/
    Devices {},
    /// 给这一台起个名字，配对时别的设备看到它
    NameThisDevice {
        name: String,
    },
    /// 打开、关掉“和我的其他设备连接”
    SetLinking {
        on: bool,
    },
    /// 数据是从另一台机器复制来的，或这一台的私钥打不开了。
    /// `new`：换一份新的，都要重新配对；否则接着用，原来那台不再用了
    SetIdentity {
        new: bool,
    },
    /// 显示一个配对码，等另一台来扫
    StartPairing {},
    /// 扫了、贴了另一台的配对码。那台上同意了才返回，可能要几分钟；进度用 `Pairing` 看
    JoinDevice {
        code: SecretValue,
        /// 是我的设备；否则是别人的
        mine: bool,
    },
    /// 配对到哪一步了
    Pairing {},
    /// 同意和扫了码的那台配对。都是用户看过、选过的
    AcceptPairing {
        device: DeviceKey,
        name: String,
        mine: bool,
        rights: DeviceRights,
    },
    /// 同意认得别的自己的设备介绍来的一台，用户核对过数字。什么权限都不给
    AcceptIntroduced {
        device: DeviceKey,
        name: String,
    },
    /// 不要介绍来的这一台，以后也不再问
    DeclineIntroduced {
        device: DeviceKey,
    },
    /// 把密钥给自己的另一台：能给什么、给谁，别的设备要给什么，给过哪些，见 linking/giving.rs
    Giving {},
    /// 用户在这一台上选好、确认了，要把这些给一台自己的设备。都是编号；那台上同意以后值才离开这一台
    GiveSecrets {
        device: DeviceKey,
        #[serde(default)]
        secrets: Vec<String>,
        /// 模型服务，要连它的密钥一起给
        #[serde(default)]
        services: Vec<String>,
        /// 模型配置，要连它的模型服务一起给
        #[serde(default)]
        configs: Vec<String>,
        /// 它帮忙连接、从外面连得到，用户另外勾了也给
        #[serde(default)]
        exposed: bool,
    },
    /// 那台还没有同意，不给了
    StopGiving {
        device: DeviceKey,
    },
    /// 同意收下一台给的。没写的就是不收。存好了才返回，可能要一分钟
    TakeSecrets {
        device: DeviceKey,
        /// 看的是哪一份，见 `Offered::checksum`
        checksum: String,
        #[serde(default)]
        secrets: Vec<TakeSecret>,
        #[serde(default)]
        services: Vec<TakeService>,
        /// 单子里的第几套模型配置，从 0 起
        #[serde(default)]
        configs: Vec<usize>,
        /// 这一套设成默认的；这一台一套都没有时才行
        #[serde(default)]
        default: Option<usize>,
    },
    /// 不收一台给的
    DeclineSecrets {
        device: DeviceKey,
        checksum: String,
    },
    /// 移除了的一台手里的这条，用户已经去网站上换过了，不用再提醒
    ForgetGiven {
        device: DeviceKey,
        secret: String,
    },
    /// 停下配对，也就是不同意
    StopPairing {},
    /// 打开“帮忙连接”，或换地址、端口：这一台有公网地址，我的其他设备经它找到对方
    HelpOthers {
        /// 公网 IP 或域名
        address: String,
        /// TCP 和 UDP 都用它
        port: u16,
    },
    /// 不再帮忙连接。已经直连着的不受影响
    StopHelping {},
    /// 帮忙连接现在怎样
    HelpingNow {},
    /// 给一台设备改个名字
    RenameDevice {
        device: DeviceKey,
        name: String,
    },
    /// 改一台设备在这一台上能做什么，马上生效
    SetDeviceRights {
        device: DeviceKey,
        rights: DeviceRights,
    },
    /// 移除一台设备：马上不再认得它，再要用得重新配对。它做过的事还在
    RemoveDevice {
        device: DeviceKey,
    },
    /// 端口转发：别的设备能连到这一台的哪里，这一台能连到别的设备的哪里，见 ports/
    Ports {},
    /// 让几台设备能连到一个地址的一个端口
    AddPort {
        port: PortSpec,
    },
    /// 改一条；不再许的，正连着的马上断开
    ChangePort {
        id: String,
        port: PortSpec,
    },
    RemovePort {
        id: String,
    },
    /// 一条不再给一台设备用，它正连着的马上断开
    RevokePort {
        id: String,
        device: DeviceKey,
    },
    /// 在这一台上打开别的设备给的一条，之后连这一台的那个端口就是连它
    OpenPort {
        device: DeviceKey,
        id: String,
    },
    /// 关掉，正开着的连接也断开
    ClosePort {
        device: DeviceKey,
        id: String,
    },
    /// 应用作者和 AI 用的类型声明
    Types {},
}

fn default_limit() -> usize {
    30
}
fn yes() -> bool {
    true
}

impl Command {
    /// 会改变状态的命令要记账。
    pub fn is_change(&self) -> bool {
        use Command::*;
        matches!(
            self,
            Install { .. }
                | UpdateBundled { .. }
                | MuteBundled { .. }
                | SetPermission { .. }
                | SetThrough { .. }
                | SetOptional { .. }
                | ChooseProvider { .. }
                | ConfirmPermissions { .. }
                | Preview { .. }
                | ConfirmPlan { .. }
                | AgreeAndEnable { .. }
                | EnableTogether { .. }
                | DiscardPending { .. }
                | SetSettings { .. }
                | Enable { .. }
                | Disable { .. }
                | Uninstall { .. }
                | ClearAppData { .. }
                | RemoveAppData { .. }
                | ImportApp { .. }
                | Trigger { .. }
                | AppAct { .. }
                | UndoRun { .. }
                | UndoRequest { .. }
                | AddRule { .. }
                | RemoveRule { .. }
                | AskInstead { .. }
                | EndWholeRun { .. }
                | StopChat { .. }
                | StopFiles { .. }
                | SetSecret { .. }
                | SetMailAccount { .. }
                | TryMailAccount { .. }
                | RemoveMailAccount { .. }
                | SetMailSensitive { .. }
                | SetModelService { .. }
                | RemoveModelService { .. }
                | SetModelPrice { .. }
                | SetModelConfig { .. }
                | RemoveModelConfig { .. }
                | SetModelUse { .. }
                | TryModel { .. }
                | RunTrial { .. }
                | UseTrial { .. }
                | RemoveSecret { .. }
                | MoveSecrets { .. }
                | Answer { .. }
                | Rerun { .. }
                | Dismiss { .. }
                | SetLlmConfig { .. }
                | StartAgent { .. }
                | AcceptWishNotice { .. }
                | Wish { .. }
                | ReplyWish { .. }
                | MoreForWish { .. }
                | CancelWish { .. }
                | SayNext { .. }
                | UnsayNext { .. }
                | Fix { .. }
                | Explain { .. }
                | Rollback { .. }
                | SetContentRetention { .. }
                | SetDailyUpdates { .. }
                | SetRecordInput { .. }
                | DeleteUpgradeBackup {}
                | DeleteContents { .. }
                | DeleteHistory { .. }
                | WishLook { .. }
                | UseLook { .. }
                | KeepLook { .. }
                | BackLook { .. }
                | ResetLook {}
                | SetAppLook { .. }
                | PinApps { .. }
                | RenameDevice { .. }
                | SetDeviceRights { .. }
                | RemoveDevice { .. }
                | NameThisDevice { .. }
                | SetLinking { .. }
                | SetIdentity { .. }
                | JoinDevice { .. }
                | AcceptPairing { .. }
                | AcceptIntroduced { .. }
                | DeclineIntroduced { .. }
                | GiveSecrets { .. }
                | StopGiving { .. }
                | TakeSecrets { .. }
                | DeclineSecrets { .. }
                | ForgetGiven { .. }
                | AddPort { .. }
                | ChangePort { .. }
                | RemovePort { .. }
                | RevokePort { .. }
                | OpenPort { .. }
                | ClosePort { .. }
                | HelpOthers { .. }
                | StopHelping {}
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppStatus {
    Enabled,
    Disabled,
    Paused,
    /// 装了但从没启用过
    NotEnabledYet,
}

/// 应用定好、还会响的提醒。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reminders {
    pub count: u32,
    /// 最近的一个是什么时候（毫秒时间戳）
    pub next: i64,
    /// 最近的一个的标题，应用写的
    pub title: String,
    /// 停用了，或不允许它提醒：先留着，到时刻不响
    pub silent: bool,
    /// 待启用的版本不再要这项权限：启用后都取消
    pub dropped_by_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppInfo {
    pub app: String,
    pub name: String,
    pub description: String,
    /// 清单里选的，没有选就是按 ID 配的
    pub icon: Icon,
    pub color: Color,
    pub status: AppStatus,
    pub paused_reason: Option<String>,
    pub active: Option<Config>,
    pub pending: Option<Config>,
    /// 什么时候运行：正在用的（没有则为待启用的）版本
    pub triggers: Vec<String>,
    /// 有自己的界面：同一个版本
    pub ui: bool,
    /// 它的界面能收别的 app 分享来的什么：同一个版本
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receives: Vec<Receive>,
    /// 应用上次说的最要紧的一条，不可信；没有启用、还没有画过就没有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glance: Option<Glance>,
    /// 数据变了、过了一阵，该用 `Command::Glance` 再算
    #[serde(default)]
    pub glance_stale: bool,
    /// 下一次定时（毫秒时间戳）；没有启用或没有定时则为空
    pub next_run: Option<i64>,
    /// 它定好的提醒
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reminders: Option<Reminders>,
    /// 要看有没有新文件，但看不了文件夹的原因
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_problem: Option<String>,
    /// 连续失败次数
    pub failures: u32,
    pub last_error: Option<String>,
    /// 最近一次失败的原因，和是哪次运行
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<Failure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failed_run: Option<i64>,
    /// 用户接下来该做什么；没有则为空
    pub next_step: Option<NextStep>,
    /// 选用了它来做、正在用着它的应用和能力：停用它，这些就做不成
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relied_on_by: Vec<String>,
    /// 它会问模型（清单里有用途）
    #[serde(default)]
    pub asks_models: bool,
    /// 记录它发给模型的完整内容
    #[serde(default)]
    pub records_input: bool,
    /// 由应用文件装的，还没启用过；可能是别人给的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_file: Option<FromFile>,
    /// 它是附带的，程序里带的比正在用的新
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundled_update: Option<BundledUpdate>,
}

/// 一起启用做了什么。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EnabledTogether {
    /// 一起启用的附带应用的名称
    pub helpers: Vec<String>,
    /// 它自己：启用了，或还差哪一步
    pub app: AppInfo,
}

/// 待启用的版本还差哪一步。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NextStep {
    FillSettings,
    /// 它要请求的能力还没有应用来做：选用一个，或先启用、安装
    ChooseProvider,
    ConfirmPermissions,
    Preview,
    ConfirmPlan,
    /// 只有界面的应用：它要用模型，但还没有模型可用
    AddModel,
    /// 只有界面的应用：看过权限和打开时的样子，一步启用
    AgreeAndEnable,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SettingInfo {
    pub key: String,
    pub spec: SettingSpec,
    /// 待启用（没有则为正在用的）值
    pub value: Option<String>,
    pub active_value: Option<String>,
}

/// 选文件夹时看到的一层。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FolderList {
    /// 现在在哪里；个人文件夹写成 `~`
    pub folder: String,
    /// 上一级；已经是最上面时没有
    pub parent: Option<String>,
    /// 里面的文件夹的名称，不含隐藏的和应用读不到的
    pub folders: Vec<String>,
    /// 太多，没有列全
    pub more: bool,
}

/// 计划：预演得到、等用户确认的操作列表。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    #[serde(default)]
    pub id: i64,
    pub app: String,
    pub config: Config,
    /// 预演的那次运行
    pub run_id: i64,
    pub items: Vec<PlanItem>,
    /// 其中的事件会启动哪些应用；它们会做什么没有预演
    #[serde(default)]
    pub starts: Vec<String>,
    /// 预演中失败或被拒绝的请求，执行时不会有它们
    pub problems: Vec<String>,
    pub app_says: Option<String>,
    /// 预演本身失败：不能确认
    pub error: Option<String>,
    /// 确认后会启用这个版本
    pub enables: bool,
    /// 有自己的界面，可以先看一眼
    pub ui: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemProblem {
    pub summary: String,
    pub reason: String,
}

/// 执行计划或撤销的结果。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExecutionResult {
    pub run_id: i64,
    pub done: Vec<String>,
    /// 没做的和原因
    pub skipped: Vec<ItemProblem>,
    pub removed_dirs: Vec<String>,
    /// 应用现在是否启用
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InstallResult {
    pub examples: Vec<ExampleResult>,
    /// 清单里写了、代码里没有用到的权限
    #[serde(default)]
    pub unused_permissions: Vec<String>,
    pub review: PermissionReview,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CheckResult {
    /// 类型错误、漏写 `await` 等；有问题时不再跑例子
    pub problems: Vec<String>,
    pub examples: Vec<ExampleResult>,
    /// 清单里写了、代码里没有用到的权限
    pub unused_permissions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct VersionInfo {
    pub version: u32,
    pub installed_at: i64,
    pub active: bool,
    pub pending: bool,
    /// 由哪次许愿生成；手写的没有
    #[serde(default)]
    pub wish: Option<i64>,
    pub manifest: Manifest,
}

/// 换回一个版本会怎样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RollbackCheck {
    pub version: u32,
    /// 换回后马上就在用；否则成为待启用的版本，要照新版本那样确认
    pub at_once: bool,
    /// 为什么不能马上用
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// 应用存着几条数据：换回不会动它们
    pub data: u32,
    /// 其中几条是现在的版本装上以后存的或改的，旧版本可能不认得
    pub newer: u32,
}

/// 应用的界面，和画它外框所需的信息。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppView {
    pub app: String,
    pub name: String,
    pub icon: Icon,
    pub color: Color,
    pub version: u32,
    /// 取图片时说明是哪一次画的；没有图片、还没启用时为空
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawing: Option<u64>,
    /// 现在能不能操作
    pub enabled: bool,
    /// 定好了还会响的提醒
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reminds: bool,
    pub view: View,
    /// 在界面里填的内容可能会发给谁
    pub sends_to: Vec<String>,
    /// 表单里当场选的文件最大多少字节；读不了选的文件时为空
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picks_up_to: Option<u64>,
}

/// 试问一句的结果。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModelTried {
    pub answer: String,
    pub model: String,
    pub ms: u64,
    /// 不知道时为空
    pub cost: Option<Cost>,
}

/// 问题的种类，要紧的在前。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// 应用停了，或有一部分现在做不成
    Stuck,
    /// 连续失败
    Failing,
    /// 核对不出是否已执行
    Unknown,
    /// 有请求没等到答复
    Unanswered,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Problem {
    pub kind: ProblemKind,
    /// 哪个应用的；没有的是这一台帮忙连接的事
    pub app: Option<String>,
    pub text: String,
    pub run_id: Option<i64>,
    /// 连续失败的，最近一次的原因
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
}

/// 命令的结果。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "result", content = "data", rename_all = "snake_case")]
pub enum Response {
    Done,
    /// 答复好了，还有一句要告诉用户的，如密钥存成了明文
    Answered {
        notice: String,
    },
    Checked(CheckResult),
    Installed(InstallResult),
    Permissions(PermissionReview),
    Contract(Box<Contract>),
    FoundContracts(Vec<FoundContract>),
    Providers(Vec<Selection>),
    ProviderCheck(Box<ProviderCheck>),
    Plan(Plan),
    Executed(ExecutionResult),
    Settings(Vec<SettingInfo>),
    Folders(FolderList),
    UninstallCheck(Box<UninstallCheck>),
    Uninstalled {
        /// 一起删掉的内容；没有选就为空
        contents: Option<ContentsReport>,
    },
    UninstalledApps(Vec<UninstalledApp>),
    AppData(AppData),
    /// 清除了多少
    AppDataCleared(AppData),
    AppDataList(AppDataList),
    AppDataValue(AppDataValue),
    AppFile(Box<AppFile>),
    AppFileInfo(Box<FileInfo>),
    BundledApp(Box<BundledInfo>),
    Imported(Box<ImportResult>),
    Triggered(Box<RunDetail>),
    AppView(Box<AppView>),
    AppPicture(AppPicture),
    AppCanvas(String),
    Glance(Option<Glance>),
    Timeline(Vec<TimelineEntry>),
    Run(Box<RunDetail>),
    Approvals(Vec<PendingApproval>),
    Unanswered(Vec<Unanswered>),
    Models(ModelsInfo),
    ModelUsage(ModelUsage),
    ModelCalls(ModelCalls),
    ModelService(ServiceInfo),
    ModelConfig {
        id: String,
        /// 要让用户知道的，如没能核对参数
        notice: Option<String>,
    },
    ModelList(Vec<ListedModel>),
    ModelTried(ModelTried),
    TrialInfo(Box<TrialInfo>),
    Trial(Box<Trial>),
    TrialsCancelled {
        count: usize,
    },
    Secrets(Vec<SecretInfo>),
    Secret(SecretInfo),
    SecretStore(SecretStore),
    MailAccounts(MailAccounts),
    MailAccount(MailInfo),
    MailFolders(Vec<String>),
    WishNotice(WishNotice),
    Wish(Box<Wish>),
    Wishes(Vec<Wish>),
    WishTalk(Box<Talk>),
    LookChanges(Box<LookChanges>),
    RollbackCheck(RollbackCheck),
    WishProgress(Option<Box<WishProgress>>),
    ExplainProgress(Option<Box<ExplainProgress>>),
    ChatProgress(Option<Box<ChatProgress>>),
    FileProgress(Vec<FileProgress>),
    TrialProgress(Vec<TrialProgress>),
    FixCheck(Box<FixCheck>),
    VersionChanges {
        /// 统一格式的差异；没有不同则为空
        diff: String,
    },
    Explanations(Box<ExplainInfo>),
    Explanation(Box<Explanation>),
    Package(Box<Package>),
    LlmConfig {
        #[serde(rename = "use")]
        what: LlmUse,
        config: LlmConfig,
        is_default: bool,
    },
    AgentStarted(AgentStarted),
    AgentWorkdirs(Vec<String>),
    /// 对 agent 的请求的回复
    Reply(Reply),
    Rules(Vec<ListedRule>),
    RuleAdded {
        rule: Rule,
        /// 要让用户知道的后果，如内容会发给云端
        notice: Option<String>,
    },
    Apps(Vec<AppInfo>),
    App(AppInfo),
    EnabledTogether(Box<EnabledTogether>),
    Versions(Vec<VersionInfo>),
    Problems(Vec<Problem>),
    Records(Vec<Record>),
    Home(Home),
    Storage(StorageInfo),
    DataPlace(DataPlace),
    About(About),
    Licenses(Licenses),
    AutoAllowed(AutoAllowed),
    WishCalls(Vec<WishCallContent>),
    /// 会删掉的，什么也没有改
    ContentsToDelete(ContentsReport),
    ContentsDeleted(ContentsReport),
    HistoryDeleted {
        records: usize,
    },
    Look(Box<LookInfo>),
    LookPreview(Box<LookPreview>),
    LookWish(Box<LookWish>),
    LookNow(Box<LookNow>),
    Devices(Box<DevicesInfo>),
    Giving(Box<GivingInfo>),
    /// 收下了；`notice`：要告诉用户的，如存成了明文
    Taken {
        notice: Option<String>,
    },
    Pairing(Box<PairingNow>),
    Ports(Box<PortsInfo>),
    Helping(Box<HelpingNow>),
    Types {
        typescript: String,
        json_schema: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandErrorCode {
    NotFound,
    /// 命令的内容不合格
    Invalid,
    /// 当前状态下不能这样做，如没确认权限就预演
    NotReady,
    /// 看过之后又变了，要重新看
    Stale,
    /// 应用的代码画不出它的界面
    CannotDraw,
    /// 钥匙串锁着、没有回应等，密钥没有存。可以解锁后再试，或改成存明文
    KeyringUnavailable,
    /// 从别的设备来的：这台没有给它那样的权限，或这件事只能在这一台上做
    NotGranted,
    /// 从别的设备来的：不认得那台，可能已经移除
    UnknownDevice,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{message}")]
pub struct CommandError {
    pub code: CommandErrorCode,
    pub message: String,
}

impl CommandError {
    pub fn new(code: CommandErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<rusqlite::Error> for CommandError {
    fn from(e: rusqlite::Error) -> Self {
        // 见 `core::update_app`
        if e == rusqlite::Error::QueryReturnedNoRows {
            let m = "它已经不在了，可能刚刚卸载或删除";
            return Self::new(CommandErrorCode::NotFound, m);
        }
        Self::new(CommandErrorCode::Internal, format!("账本出错：{e}"))
    }
}

pub type CommandResult<T = Response> = Result<T, CommandError>;
