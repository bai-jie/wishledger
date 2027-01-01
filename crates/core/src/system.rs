//! 打开系统，执行用户命令。

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use crate::{
    app_file::{Brought, put_back},
    approver::{
        BasisKind, Decision, ListedRule, Rule, RuleSpec, add_rule, covers, list_rules, moved_text,
    },
    asking::{AskedInRun, Said},
    broker::{Asker, Collector, PlanItem},
    builtin::{
        Cx,
        copy::forget_disks,
        fs::{at_home, private_place},
        remind::{REMIND, drop_reminders, hold_reminders},
    },
    bundled,
    capability::{self, COPY, FS_ADDED, FsRestoreReply, MAIL_RECEIVED, ManualEvent, to_value},
    checker, codegen,
    command::*,
    core::{
        AppRow, Core, LoadedApp, Pending, SystemOptions, find_app, json_column, package_hash,
        package_in, update_app,
    },
    devices::{self, DeviceKey, Sent},
    examples::{ExampleResult, Tried, Trying, run_examples},
    failure::{ASKER, HALTED},
    ledger::{DbResult, NewRecord, RecordType, append, field},
    link::{
        ask::Answers,
        links::{Line, Links},
    },
    linking::{
        Elsewhere,
        giving::{Picks, Take},
    },
    locks::Guard,
    mail::{self, forget_sensitive},
    manifest::{
        Config, Manifest, Package, PermissionSpec, ScopeItem, SettingKind, Trigger, check_setting,
        expand_home, valid_folder,
    },
    model_call::Question,
    news::{Notice, Waiting},
    optional::is_on,
    progress::FileWork,
    providers::{Need, forget_dropped, remember},
    review::{PermissionReview, reads_mail, trigger_texts},
    runs::{RunKind, RunStart, end_record},
    sandbox::{self, Stop},
    secrets,
    secrets::HIDDEN,
    sends::{self, Chosen},
    switches::apply_staged,
    switches::{chosen_lines, item_text},
    text::clip,
    timeline::{Operation, OperationStatus, RunDetail},
    types::{ErrorCode, Event, Message, Preview, Reply, RequestError, RequestResult},
    ui::{look::look, view::UiAction},
    uninstall::{STATE_SET, is_cleared, is_gone},
    updates,
    watching::Watched,
    wish::fix::FixRequest,
};

/// 整个系统。持有数据目录的写锁，丢弃时释放。
pub struct System {
    core: Arc<Core>,
    lock: File,
    last_purge: AtomicU64,
}

impl Drop for System {
    fn drop(&mut self) {
        // 只关闭文件不够：别的线程正在启动子进程时，子进程会短暂地拿着同一个锁
        let _ = rustix::fs::flock(&self.lock, rustix::fs::FlockOperation::Unlock);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("数据目录正被另一个 wishledger 进程使用")]
    Locked,
    #[error("{0}")]
    Other(String),
}

fn err(code: CommandErrorCode, m: impl Into<String>) -> CommandError {
    CommandError::new(code, m)
}
fn invalid(m: impl Into<String>) -> CommandError {
    err(CommandErrorCode::Invalid, m)
}
fn not_ready(m: impl Into<String>) -> CommandError {
    err(CommandErrorCode::NotReady, m)
}
fn not_found(m: impl Into<String>) -> CommandError {
    err(CommandErrorCode::NotFound, m)
}

/// 建好数据目录（0700）并拿到写锁。
fn lock_data_dir(options: &mut SystemOptions) -> Result<(File, (u64, u64)), OpenError> {
    let other = |what: &str, e: std::io::Error| OpenError::Other(format!("{what}：{e}"));
    let dir = &options.data_dir;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| other(&format!("建不了数据目录 {}", dir.display()), e))?;
    let dir = dir.canonicalize().map_err(|e| other("数据目录", e))?;
    let meta = dir.metadata().map_err(|e| other("数据目录", e))?;
    if meta.permissions().mode() & 0o077 != 0 {
        let used =
            dir.join("ledger.db").exists() || dir.read_dir().is_ok_and(|mut d| d.next().is_none());
        if !used {
            return Err(OpenError::Other(format!(
                "{} 里有别的文件，不能当数据目录",
                dir.display()
            )));
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| other("数据目录要设成只有自己能访问", e))?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))
        .map_err(|e| other("锁文件", e))?;
    match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(rustix::io::Errno::WOULDBLOCK) => return Err(OpenError::Locked),
        Err(e) => return Err(OpenError::Other(format!("锁文件：{e}"))),
    }
    options.data_dir = dir;
    Ok((file, (meta.dev(), meta.ino())))
}

impl System {
    pub fn open(mut options: SystemOptions) -> Result<Self, OpenError> {
        if !options.home.is_absolute() {
            return Err(OpenError::Other("home 要写绝对路径".into()));
        }
        let (lock, id) = lock_data_dir(&mut options)?;
        let fail = |e: rusqlite::Error| OpenError::Other(format!("打不开账本：{e}"));
        let core = Core::new(options, id).map_err(fail)?;
        core.check_clock().map_err(fail)?;
        core.recover().map_err(fail)?;
        core.settle_calls().map_err(fail)?;
        core.clean_secrets();
        Ok(Self {
            core,
            lock,
            last_purge: AtomicU64::new(0),
        })
    }

    #[cfg(test)]
    pub fn core(&self) -> &Core {
        &self.core
    }

    pub fn options(&self) -> &SystemOptions {
        &self.core.options
    }

    /// 常驻进程每秒调用一次：发出到期的定时事件，每小时清理一次过期内容、看看该不该检查更新。
    pub fn tick(&self) -> CommandResult<()> {
        self.core.check_clock()?;
        self.core.tick()?;
        self.core.tick_links()?;
        self.core.tick_ports();
        self.core.settle_look()?;
        self.core.end_orphan_agents()?;
        let hour = (self.core.now() / 3_600_000) as u64;
        if self.last_purge.swap(hour, Ordering::Relaxed) != hour {
            self.core.purge()?;
            self.core.check_updates_daily()?;
        }
        Ok(())
    }

    /// 有没有正在进行的运行和用户命令。刚 `tick` 过还为假，就是到点的都做完了。
    pub fn is_busy(&self) -> bool {
        self.core.is_busy()
    }

    /// 全部应用里最早的下一次定时。不能一直开着的平台（安卓）靠它让系统到点叫醒。
    pub fn next_timer(&self) -> CommandResult<Option<i64>> {
        Ok(self.core.next_timer()?)
    }

    /// 看各应用要看的文件夹里有没有新文件，清理没复制完的。常驻进程每两秒在单独的线程里调用一次：
    /// 网络盘断开时会卡很久，不能耽误定时。
    pub fn watch_files(&self) -> CommandResult<()> {
        self.core.clear_unfinished()?;
        Ok(self.core.watch_files()?)
    }

    /// 看各应用要看的邮箱里有没有新邮件，到时间的才去看。常驻进程隔几秒在单独的线程里调用一次。
    pub fn watch_mails(&self) -> CommandResult<()> {
        Ok(self.core.watch_mails()?)
    }

    /// 有没有该看还没看完的邮箱；手机休眠了，最早什么时候该叫醒再看。
    pub fn mail_turns(&self) -> (bool, Option<i64>) {
        self.core.mailboxes.turns(self.core.now())
    }

    /// 看着的文件夹、邮箱有没有新的问题：变了就是有。这些不记账，界面用它决定要不要刷新。
    pub fn watch_state(&self) -> String {
        self.core.watch_state()
    }

    /// 最后一条记录的编号；变了说明有新的历史，界面用它决定要不要刷新。
    pub fn last_record(&self) -> CommandResult<i64> {
        Ok(self
            .core
            .store
            .tx(|tx| tx.query_row("SELECT COALESCE(MAX(id), 0) FROM records", [], |r| r.get(0)))?)
    }

    /// `~` 是哪个文件夹。
    pub fn home_folder(&self) -> String {
        self.core.home().to_string_lossy().into_owned()
    }

    /// 现在用的外观。每个页面打开时都要，不必经过用户命令。
    pub fn look_now(&self) -> CommandResult<crate::looks::LookNow> {
        Ok(self.core.look_now()?)
    }

    /// 等后台的运行都结束。退出前要调用。
    pub fn wait_idle(&self) {
        self.core.wait_idle();
    }

    /// 不再接受常驻进程转来的命令，等已经开始的都做完。
    pub fn close(&self) {
        self.core.close();
        self.core.wait_idle();
    }

    /// 开始处理一个转来的命令；拿着返回值期间，退出会等它。正在退出时返回 None。
    pub(crate) fn begin(&self) -> Option<crate::core::Busy> {
        self.core.begin()
    }

    pub(crate) fn listen(&self) -> std::sync::mpsc::Receiver<Notice> {
        self.core.listeners.add()
    }
    pub(crate) fn waiting(&self) -> Vec<Waiting> {
        self.core.waiting()
    }
    pub(crate) fn waiting_ids(&self) -> Vec<i64> {
        self.core.waiting_ids()
    }
    /// 有几台别的设备介绍来的等用户同意。查不了就当没有，下次再查。
    pub(crate) fn introduced_count(&self) -> usize {
        self.core.introduced_count().unwrap_or_default()
    }

    /// 几台要给这一台密钥，移除了的设备手里还有几条要换掉。
    pub(crate) fn giving_count(&self) -> (usize, usize) {
        self.core.giving_count().unwrap_or_default()
    }

    /// 别的自己的设备上等着批准的。查不了就当没有，下次再查。
    pub(crate) fn waiting_elsewhere(&self) -> Vec<Elsewhere> {
        self.core.waiting_elsewhere().unwrap_or_default()
    }
    pub(crate) fn is_closing(&self) -> bool {
        self.core.is_closing()
    }

    /// 准备退出：不再接受命令，待批准的请求作废，agent 会话中止，再等其他运行和命令结束。
    pub fn shut_down(&self) {
        self.core.close();
        self.core.close_all_ports();
        self.core.stop_links();
        self.core.stop_answering();
        if let Err(e) = self.core.end_all_agents() {
            eprintln!("账本出错：{e}");
        }
        self.core.wait_idle();
    }

    pub fn execute(&self, command: Command) -> CommandResult {
        self.execute_for(None, command)
    }

    /// 执行从别的设备来的用户命令：它没有那样的权限就不做，做了的记下是哪一台。
    /// 只由 `Web::call_from` 调用，页面不能用的命令在那里已经拒绝。
    pub(crate) fn execute_from(&self, device: &DeviceKey, command: Command) -> CommandResult {
        let sent = Sent::new(device, &command);
        self.execute_for(Some(&sent), command)
    }

    /// 认不认得这台设备。
    pub(crate) fn knows_device(&self, device: &DeviceKey) -> bool {
        self.core.knows_device(device)
    }

    /// 和别的设备之间开着的流都登记在这里，移除一台时才断得开。
    pub fn streams(&self) -> &Arc<crate::link::streams::Streams> {
        &self.core.streams
    }

    /// 记下的这台设备；不认得、移除了的没有。不算它在线。
    pub(crate) fn device(&self, device: &DeviceKey) -> Option<devices::Device> {
        self.core.device(device).ok().flatten()
    }

    /// 别的设备来问时由 `answers` 答。常驻进程开始时调用一次；网络什么时候开着由核心管。
    pub(crate) fn serve_links(&self, answers: Arc<dyn Answers>) {
        self.core.serve_links(answers);
    }

    /// 和别的设备之间的。没有开着就没有；关了再开是新的一份，所以每次现拿。
    pub fn links(&self) -> Option<Arc<Links>> {
        self.core.links()
    }

    /// 和一台设备之间的线；没有的话说为什么。
    pub(crate) fn link_to(&self, device: &DeviceKey) -> Result<Arc<Line>, String> {
        self.core.link_to(device)
    }

    /// 只给测试：用这几条线，不管该不该开着。
    #[cfg(test)]
    pub(crate) fn use_links(&self, links: Arc<Links>) {
        self.core.use_links(links);
    }

    /// 打开着的端口正有连接，或刚用过：手机切到后台也要接着连着。
    pub fn ports_in_use(&self, within: std::time::Duration) -> bool {
        self.core.ports_in_use(within)
    }

    /// 手机上 app 打开、切到后台时调用：在后台时不连别的设备，免得费电。
    pub fn links_asleep(&self, asleep: bool) {
        self.core.links_asleep(asleep);
    }

    /// 照片里的配对码。只认出来，配不配对还是用户贴上再点。照片哪里都不留。
    pub(crate) fn read_pairing_photo(&self, photo: &str) -> CommandResult<String> {
        self.core.read_pairing_photo(photo)
    }

    /// 这台设备现在能不能做要这种权限的事。
    pub(crate) fn check_device(
        &self,
        device: &DeviceKey,
        need: devices::Need,
    ) -> CommandResult<()> {
        self.core.check_device(device, need)
    }

    fn execute_for(&self, sent: Option<&Sent>, command: Command) -> CommandResult {
        let c = &*self.core;
        // 先查，才能碰别的；要记账的，写记录时在同一个事务里再查一次
        if let Some(s) = sent {
            c.check_device(s.device, s.need)?;
        }
        if !command.is_change() {
            return self.perform(command, 0);
        }
        let import = matches!(command, Command::ImportApp { .. });
        let mut body = match &command {
            // 只留下是哪个应用；代码另存在版本表里，数据是用户的内容。文件很大，不先整个转换一遍
            Command::ImportApp { file } => {
                let m = &file["manifest"];
                let id = m["id"].as_str().unwrap_or_default();
                json!({"command": "import_app",
                    "package": {"id": clip(id, 100), "version": m["version"].as_u64()}})
            }
            c => to_value(c),
        };
        if let Command::Check { .. } | Command::Install { .. } = &command
            && let Some(p) = body.get_mut("package")
        {
            // 源码另存在版本表里
            let id = p["manifest"]["id"].as_str().unwrap_or_default();
            *p = json!({"id": clip(id, 100), "version": p["manifest"]["version"]});
        }
        match &command {
            // 键可能也是内容，如人名
            Command::RemoveAppData { keys, .. } => body["keys"] = json!(keys.len()),
            // 在事件的记录里
            Command::AppAct { .. } => {
                for k in ["action", "data", "values", "label", "tap"] {
                    body.as_object_mut().map(|o| o.shift_remove(k));
                }
            }
            Command::SetSecret {
                id,
                title,
                send_to,
                value,
                ..
            } => {
                if id.as_ref().is_some_and(|i| i.contains("://")) {
                    body["id"] = json!(HIDDEN);
                }
                if value.is_some() {
                    body["value"] = json!(HIDDEN);
                }
                // 完整的网址可能贴错了地方；存不进去，也不能留在账本里
                body["send_to"] = json!(secrets::site(send_to));
                if title.contains("://") {
                    body["title"] = json!(HIDDEN);
                }
            }
            Command::SetModelService { key: Some(_), .. } => body["key"] = json!(HIDDEN),
            Command::SetMailAccount { account, code } => {
                if code.is_some() {
                    body["code"] = json!(HIDDEN);
                }
                // 授权码可能填错了格子
                body["account"] = json!({"address": mail::servers::address(&account.address)});
            }
            // 名称里可能贴错了东西，和新建密钥时一样
            Command::TakeSecrets { secrets, .. } => {
                for (i, t) in secrets.iter().enumerate() {
                    if t.title.contains("://") {
                        body["secrets"][i]["title"] = json!(HIDDEN);
                    }
                }
            }
            // 里面有口令
            Command::JoinDevice { .. } => body["code"] = json!(HIDDEN),
            Command::SetSettings { app, values } => {
                for key in c.misplaced_secrets(app, values)? {
                    body["values"][key] = json!(HIDDEN);
                }
            }
            _ => {}
        }
        let running = RunningCommand::start(c, body, sent)?;
        let id = running.id;
        let r = self.perform(command, id);
        let body = match &r {
            Ok(_) => json!({"status": "succeeded"}),
            // 说明里可能有文件里的内容，如数据的键
            Err(_) if import => json!({"status": "failed", "error": "应用文件没有装上"}),
            Err(e) => json!({"status": "failed", "error": clip(&e.message, 1000)}),
        };
        c.append(NewRecord::new(RecordType::CommandResult, body).parent(id))?;
        r
    }

    /// `parent`：命令自己的记录。
    fn perform(&self, command: Command, parent: i64) -> CommandResult {
        let c = &*self.core;
        Ok(match command {
            Command::Check { package } => {
                let r = c.check(&package, &|| c.closing_reason())?;
                Response::Checked(CheckResult {
                    problems: r.problems,
                    examples: r.examples,
                    unused_permissions: r.unused_permissions,
                })
            }
            Command::Install { package } => Response::Installed(c.install(*package)?),
            Command::BundledApp { app } => Response::BundledApp(Box::new(
                bundled::info(&app).ok_or(invalid(format!("附带的应用里没有 {app}")))?,
            )),
            Command::UpdateBundled { app } => Response::Installed(c.update_bundled(&app)?),
            Command::MuteBundled { app } => {
                c.mute_bundled(&app)?;
                Response::Done
            }
            Command::Permissions { app, active: true } => {
                let a = c.known(&app)?;
                let config = a.active.ok_or(not_ready("还没有启用过任何版本"))?;
                Response::Permissions(c.review(&app, &config, None).map_err(invalid)?)
            }
            Command::Permissions { app, .. } => Response::Permissions(c.permissions(&app)?.0),
            Command::SetPermission {
                app,
                of,
                choice,
                seen,
                per_day,
                lasts,
                only_action,
                active,
            } => {
                let chosen = Chosen {
                    per_day,
                    lasts,
                    only_action,
                };
                c.set_permission(&app, &of, choice, seen.as_deref(), chosen, active)?;
                // 去掉的是卸载以后留下的：没有权限可列
                if c.app(&app)?.is_none() {
                    return Ok(Response::Done);
                }
                if active {
                    return self.perform(Command::Permissions { app, active }, parent);
                }
                Response::Permissions(c.permissions(&app)?.0)
            }
            Command::SetThrough { app, of, by, to } => {
                c.set_through(&app, &of, &by, to)?;
                Response::Done
            }
            Command::SetOptional { app, name, refuse } => {
                c.set_optional(&app, &name, refuse)?;
                Response::Permissions(c.permissions(&app)?.0)
            }
            Command::FindContracts { name } => Response::FoundContracts(c.find_contracts(&name)?),
            Command::Contract { capability, app } => {
                Response::Contract(Box::new(c.contract(&capability, app.as_deref())?))
            }
            Command::Providers {} => Response::Providers(c.list_providers()?),
            Command::CheckProvider { sha256, app } => {
                Response::ProviderCheck(Box::new(c.check_provider(&sha256, &app)?))
            }
            Command::ChooseProvider { sha256, app, seen } => {
                c.choose_provider(&sha256, &app, &seen)?;
                Response::Done
            }
            Command::ConfirmPermissions { app, digest } => {
                c.confirm_permissions(&app, &digest)?;
                Response::App(c.app_info(c.known(&app)?)?)
            }
            Command::Preview { app } => Response::Plan(c.preview_app(&app, parent)?),
            Command::ConfirmPlan { plan } => Response::Executed(c.confirm_plan(plan, parent)?),
            Command::AgreeAndEnable { app, seen } => {
                Response::Executed(c.agree_and_enable(&app, &seen, parent)?)
            }
            Command::EnableTogether { app, seen } => {
                let helpers = c.enable_together(&app, &seen, parent)?;
                Response::EnabledTogether(Box::new(EnabledTogether {
                    helpers,
                    app: c.app_info(c.known(&app)?)?,
                }))
            }
            Command::DiscardPending { app, version } => {
                c.discard(&app, version, parent)?;
                Response::Done
            }
            Command::Settings { app } => Response::Settings(c.settings(&app)?),
            Command::SetSettings { app, values } => {
                c.set_settings(&app, values)?;
                Response::App(c.app_info(c.known(&app)?)?)
            }
            Command::Folders { folder } => Response::Folders(c.list_folders(folder.as_deref())?),
            Command::Enable { app } => {
                c.enable(&app)?;
                Response::App(c.app_info(c.known(&app)?)?)
            }
            Command::Disable { app } => {
                c.known(&app)?;
                c.update_app(&app, |_, a| {
                    a.enabled = false;
                    c.count_stop(&app);
                    Ok(())
                })?;
                Response::App(c.app_info(c.known(&app)?)?)
            }
            Command::CheckUninstall { app } => {
                Response::UninstallCheck(Box::new(c.check_uninstall(&app)?))
            }
            Command::Uninstall {
                app,
                digest,
                contents,
            } => Response::Uninstalled {
                contents: c.uninstall(&app, &digest, contents, parent)?,
            },
            Command::UninstalledApps {} => Response::UninstalledApps(c.uninstalled_apps()?),
            Command::AppData { app } => {
                c.known(&app)?;
                Response::AppData(c.app_data(&app)?)
            }
            Command::ClearAppData { app } => {
                Response::AppDataCleared(c.clear_app_data(&app, None)?)
            }
            Command::AppDataList { app, after } => {
                Response::AppDataList(c.app_data_list(&app, after.as_deref())?)
            }
            Command::AppDataValue { app, key, from } => {
                Response::AppDataValue(c.app_data_value(&app, &key, from)?)
            }
            Command::RemoveAppData { app, keys } => {
                Response::AppDataCleared(c.clear_app_data(&app, Some(&keys))?)
            }
            Command::ExportApp { app } => Response::AppFile(Box::new(c.export_app(&app)?)),
            Command::ShareApp { app, settings } => {
                Response::AppFile(Box::new(c.share_app(&app, &settings)?))
            }
            Command::InspectAppFile { file } => {
                Response::AppFileInfo(Box::new(c.inspect_app_file(file)?))
            }
            Command::ImportApp { file } => Response::Imported(Box::new(c.import_app(file)?)),
            Command::Trigger { app } => Response::Triggered(Box::new(c.trigger(&app, parent)?)),
            Command::AppView {
                app,
                preview,
                search,
            } => Response::AppView(Box::new(c.app_view(&app, preview, search.as_deref())?)),
            Command::AppPicture {
                app,
                drawing,
                path,
                large,
                have,
            } => {
                Response::AppPicture(c.app_picture(&app, drawing, &path, large, have.as_deref())?)
            }
            Command::AppCanvas {
                app,
                version,
                preview,
            } => Response::AppCanvas(c.app_canvas(&app, version, preview)?),
            Command::Glance { app } => Response::Glance(c.fresh_glance(&app)?),
            Command::AppAct {
                app,
                version,
                action,
                data,
                values,
                label,
                tap,
                picked,
            } => {
                let a = UiAction {
                    name: action,
                    data,
                    values,
                };
                Response::Triggered(Box::new(c.app_act(
                    &app,
                    version,
                    a,
                    &label,
                    (tap, picked),
                    parent,
                )?))
            }
            Command::UndoRun { run } => Response::Executed(c.undo(run, None, parent)?),
            Command::UndoRequest { request } => {
                let r = c
                    .store
                    .record(request)?
                    .filter(|r| r.kind == RecordType::Request)
                    .ok_or(not_found("没有这个请求"))?;
                let run = r.run_id.unwrap_or_default();
                Response::Executed(c.undo(run, Some(request), parent)?)
            }
            Command::Timeline {
                app,
                before,
                limit,
                attention_first,
            } => Response::Timeline(c.timeline(
                app.as_deref(),
                before,
                limit.clamp(1, 500),
                attention_first,
            )?),
            Command::Run { run } => {
                let d = c.run_detail(run)?.ok_or(not_found("没有这次运行"))?;
                Response::Run(Box::new(d))
            }
            Command::Rules {} => Response::Rules(c.listed_rules()?),
            Command::AddRule { rule } => {
                rule.validate().map_err(invalid)?;
                let notice = c.rule_notice(&rule)?;
                let id = c.store.tx(|tx| add_rule(tx, &rule, None))?;
                Response::RuleAdded {
                    notice,
                    rule: Rule {
                        id,
                        spec: rule,
                        switch: None,
                        terms: None,
                        limits: None,
                        by: vec![],
                    },
                }
            }
            Command::AutoAllowed {} => Response::AutoAllowed(c.auto_allowed()?),
            Command::AskInstead { id } => {
                c.ask_instead(id)?;
                Response::Done
            }
            Command::EndWholeRun { request } => {
                c.end_whole_run(request)?;
                Response::Done
            }
            Command::RemoveRule { id } => {
                let rules = list_rules(&c.store)?;
                let rule = rules.into_iter().find(|r| r.id == id);
                let rule = rule.ok_or(not_found("没有这条规则"))?;
                // 放开要先看“注意”；编号不会重用，查过之后不会变成别的
                if let (Some(of), Some(app)) = (&rule.switch, &rule.spec.app)
                    && c.app(app)?.is_some()
                {
                    return Err(invalid(format!(
                        "规则 {id} 来自应用 {app} 的权限“{}”，要到它的权限里{}",
                        item_text(of),
                        match rule.by.is_empty() {
                            true => "改回“允许”",
                            false => "收回",
                        }
                    )));
                }
                c.store
                    .tx(|tx| tx.execute("DELETE FROM rules WHERE id = ?1", [id]))?;
                Response::Done
            }
            Command::Models {} => Response::Models(c.models_info()?),
            Command::ModelUsage { days } => Response::ModelUsage(c.model_usage_by_source(days)?),
            Command::ModelCalls { days, before } => {
                Response::ModelCalls(c.model_calls(days, before)?)
            }
            Command::SetModelService {
                id,
                service,
                key,
                change_unit,
            } => Response::ModelService(c.set_model_service(id, service, key, change_unit)?),
            Command::RemoveModelService { id } => {
                c.remove_model_service(&id)?;
                Response::Done
            }
            Command::SetModelPrice {
                service,
                model,
                price,
            } => {
                c.set_model_price(&service, &model, price)?;
                Response::Done
            }
            Command::SetModelConfig { id, config } => {
                let (id, notice) = c.set_model_config(id, config)?;
                Response::ModelConfig { id, notice }
            }
            Command::RemoveModelConfig { id, replace_with } => {
                c.remove_model_config(&id, replace_with.as_deref())?;
                Response::Done
            }
            Command::SetModelUse { what, config } => {
                c.set_model_use(&what, config.as_deref())?;
                Response::Done
            }
            Command::ListModels { service } => {
                let list = c.list_models(&service).map_err(|e| not_ready(e.message))?;
                Response::ModelList(list.to_vec())
            }
            Command::TryModel { config } => Response::ModelTried(c.try_model(&config)?),
            Command::TrialInfo { request } => Response::TrialInfo(Box::new(c.trial_info(request)?)),
            Command::RunTrial {
                request,
                config,
                params,
                digest,
            } => Response::Trial(Box::new(c.run_trial(request, &config, params, &digest)?)),
            Command::UseTrial { trial, digest } => {
                Response::TrialInfo(Box::new(c.use_trial(trial, &digest)?))
            }
            Command::CancelTrials { request } => Response::TrialsCancelled {
                count: c.cancel_trials(request),
            },
            Command::Secrets {} => Response::Secrets(c.list_secrets()?),
            Command::SetSecret {
                id,
                title,
                send_to,
                value,
                address,
            } => {
                if let Some(id) = &id {
                    c.not_mail_code(id, "改")?;
                }
                Response::Secret(c.set_secret(id, title, &send_to, value, address)?)
            }
            Command::MailAccounts {} => Response::MailAccounts(c.mail_accounts()?),
            Command::SetMailAccount { account, code } => {
                Response::MailAccount(c.set_mail_account(&account, code)?)
            }
            Command::TryMailAccount { address } => {
                Response::MailAccount(c.try_mail_account(&address)?)
            }
            Command::MailFolders { address } => Response::MailFolders(c.mail_folders(&address)?),
            Command::RemoveMailAccount { address } => {
                c.remove_mail_account(&address)?;
                Response::Done
            }
            Command::SetMailSensitive { app, on } => {
                c.set_mail_sensitive(&app, on)?;
                Response::Permissions(c.permissions(&app)?.0)
            }
            Command::SecretStore {} => Response::SecretStore(c.secret_store()?),
            Command::UnlockSecrets {} => {
                let store = c.unlock_secrets()?;
                // 这一台自己的私钥可能也在等
                c.settle_links();
                Response::SecretStore(store)
            }
            Command::MoveSecrets { to, leave_locked } => {
                Response::SecretStore(c.move_secrets(to, leave_locked)?)
            }
            Command::RemoveSecret { id } => {
                c.not_mail_code(&id, "删")?;
                c.remove_secret(&id)?;
                Response::Done
            }
            Command::Approvals {} => Response::Approvals(c.pending_approvals()),
            Command::Answer {
                id,
                digest,
                allow,
                note,
                whole_run,
                always,
                optional,
            } => {
                let said = Said {
                    allow,
                    note,
                    whole_run,
                    always,
                    optional,
                };
                match c.answer(id, &digest, said)? {
                    Some(notice) => Response::Answered { notice },
                    None => Response::Done,
                }
            }
            Command::FillOptional {
                id,
                digest,
                values,
                secrets,
            } => Response::Approvals(vec![c.fill_optional(id, &digest, values, secrets)?]),
            Command::Unanswered {} => Response::Unanswered(c.unanswered()?),
            Command::Rerun {
                request,
                digest,
                allow,
            } => Response::Triggered(Box::new(c.rerun(request, &digest, allow, parent)?)),
            Command::Dismiss { request } => {
                c.dismiss_unanswered(request)?;
                Response::Done
            }
            Command::LlmConfig { what } => Response::LlmConfig {
                what,
                is_default: c.config::<Value>(what.key())?.is_none(),
                config: c.llm_config(what)?,
            },
            Command::SetLlmConfig { what, config } => {
                if config.as_ref().is_some_and(|c| c.command.is_empty()) {
                    return Err(invalid("命令不能为空"));
                }
                c.prefer_command(what, config.is_some())?;
                c.set_config(what.key(), config.as_ref().map(to_value))?;
                Response::Done
            }
            Command::StartAgent { agent } => Response::AgentStarted(c.start_agent(agent, parent)?),
            Command::AgentRequest {
                run,
                capability,
                args,
                reason,
            } => Response::Reply(c.agent_request(run, &capability, args, reason)?),
            Command::AgentWorkdirs {} => Response::AgentWorkdirs(
                c.agent_workdirs()?
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            ),
            Command::EndAgent {
                run,
                error,
                says,
                log,
            } => {
                let result = match error {
                    Some(e) => Err(clip(&e, 4000)),
                    None => Ok(json!(says.map(|s| clip(&s, 100_000)))),
                };
                if !c.end_agent(run, result, clip(&log, 300_000))? {
                    return Err(not_found("没有这个进行中的 agent 会话"));
                }
                Response::Done
            }
            Command::WishNotice {} => Response::WishNotice(c.wish_notice()?),
            Command::AcceptWishNotice { to } => {
                c.accept_wish_notice(&to)?;
                Response::Done
            }
            Command::Wish { text, app } => {
                Response::Wish(Box::new(c.start_wish(parent, text, app)?))
            }
            Command::ReplyWish { wish, text } => {
                Response::Wish(Box::new(c.reply_wish(wish, text)?))
            }
            Command::MoreForWish { wish, times, text } => {
                Response::Wish(Box::new(c.more_for_wish(wish, times, text)?))
            }
            Command::SayNext { wish, text } => {
                Response::WishTalk(Box::new(c.say_next(parent, wish, text)?))
            }
            Command::UnsayNext { wish, said } => {
                Response::WishTalk(Box::new(c.unsay_next(wish, said)?))
            }
            Command::WishTalk { wish } => Response::WishTalk(Box::new(c.wish_talk(wish)?)),
            Command::LookChanges { app, from, to } => {
                Response::LookChanges(Box::new(c.look_changes(&app, from, to)?))
            }
            Command::CheckRollback { app, version } => {
                Response::RollbackCheck(c.check_rollback(&app, version)?)
            }
            Command::CancelWish { wish } => Response::Wish(Box::new(c.cancel_wish(wish)?)),
            Command::CheckFix { run } => Response::FixCheck(Box::new(c.check_fix(run)?)),
            Command::Fix {
                run,
                text,
                with,
                to,
                digest,
                anyway,
            } => {
                let q = FixRequest {
                    run,
                    text,
                    with,
                    to,
                    digest,
                    anyway,
                };
                Response::Wish(Box::new(c.start_fix(parent, q)?))
            }
            Command::VersionChanges { app, from, to } => Response::VersionChanges {
                diff: c.version_changes(&app, from, to)?,
            },
            Command::WishStatus { wish } => Response::Wish(Box::new(c.wish(wish)?)),
            Command::WishProgress {
                wish,
                thinking,
                code,
            } => {
                let p = c.wish_progress(wish, thinking, code.as_ref());
                Response::WishProgress(p.map(Box::new))
            }
            Command::ExplainProgress { app } => {
                Response::ExplainProgress(c.explain_progress(&app).map(Box::new))
            }
            Command::ChatProgress { app, request, from } => {
                Response::ChatProgress(c.chat_progress(&app, request, from).map(Box::new))
            }
            Command::StopChat { app, request } => {
                c.stop_chat(&app, request);
                Response::Done
            }
            Command::FileProgress { app } => {
                Response::FileProgress(c.file_progress(app.as_deref()))
            }
            Command::StopFiles { run } => {
                c.stop_files(run);
                Response::Done
            }
            Command::TrialProgress { request } => {
                Response::TrialProgress(c.trial_progress(request))
            }
            Command::Wishes { limit } => Response::Wishes(c.list_wishes(limit.clamp(1, 500))?),
            Command::Explanations { app } => {
                Response::Explanations(Box::new(c.explain_info(&app)?))
            }
            Command::Explain {
                app,
                version,
                to,
                ask,
            } => Response::Explanation(Box::new(c.explain(parent, &app, version, &to, ask)?)),
            Command::ExplanationCall { explanation } => {
                Response::WishCalls(c.explanation_calls(explanation)?)
            }
            Command::Package { app, version } => {
                let a = c.known(&app)?;
                let version = match version {
                    Some(v) => v,
                    None => c.target(&a)?.0.version,
                };
                let (p, _) = c
                    .package(&app, version)?
                    .ok_or(not_found(format!("没有版本 {version}")))?;
                Response::Package(Box::new(p))
            }
            Command::Apps {} => Response::Apps(
                c.apps()?
                    .into_iter()
                    .map(|a| c.app_info(a))
                    .collect::<CommandResult<_>>()?,
            ),
            Command::Versions { app } => Response::Versions(c.versions(&app)?),
            Command::Rollback { app, version } => {
                c.rollback(&app, version)?;
                Response::App(c.app_info(c.known(&app)?)?)
            }
            Command::Problems {} => Response::Problems(c.problems()?),
            Command::Records {
                after,
                limit,
                contents,
            } => {
                let mut v = c.store.records(
                    "id > ?1 ORDER BY id LIMIT ?2",
                    params![after, limit.min(10_000) as i64],
                )?;
                c.note_devices(&mut v)?;
                if contents {
                    for r in &mut v {
                        // 已清理的保留引用
                        if let Ok(b) = c.store.resolve(r, "") {
                            r.body = b;
                            r.refs.clear();
                        }
                    }
                }
                Response::Records(v)
            }
            Command::Home {} => Response::Home(c.home_page()?),
            Command::Opened { app } => Response::Home(c.note_opened(&app)?),
            Command::Storage {} => Response::Storage(c.storage()?),
            Command::DataPlace {} => Response::DataPlace(c.data_place()?),
            Command::DeleteUpgradeBackup {} => {
                crate::migrate::backup::remove(c.store.backup_dir())?;
                Response::Done
            }
            Command::About {} => Response::About(c.about()?),
            Command::Licenses {} => Response::Licenses(updates::licenses()),
            Command::CheckUpdates {} => Response::About(c.check_updates()?),
            Command::SetDailyUpdates { on } => Response::About(c.set_daily_updates(on)?),
            Command::SetContentRetention { days, max_mb } => {
                Response::Storage(c.set_retention(days, max_mb)?)
            }
            Command::SetRecordInput { app, on } => {
                if let Some(a) = &app {
                    c.known(a)?;
                }
                c.set_records_input(app.as_deref(), on)?;
                Response::Done
            }
            Command::WishCalls { wish } => Response::WishCalls(c.wish_calls(wish)?),
            Command::CheckDeleteContents { what } => {
                Response::ContentsToDelete(c.check_delete_contents(&what)?)
            }
            Command::DeleteContents { what } => {
                Response::ContentsDeleted(c.delete_contents(&what, parent)?)
            }
            Command::DeleteHistory { before } => {
                let records = c.store.delete_history(c.now(), before, parent)?;
                c.store.checkpoint()?;
                Response::HistoryDeleted { records }
            }
            Command::Look {} => Response::Look(Box::new(c.look_info()?)),
            Command::PreviewLook { look } => {
                Response::LookPreview(Box::new(c.preview_look(*look)?))
            }
            Command::WishLook { text, to, from } => Response::LookWish(Box::new(c.wish_look(
                parent,
                text,
                &to,
                from.map(|l| *l),
            )?)),
            Command::CancelLookWish {} => {
                c.cancel_look_wish();
                Response::Done
            }
            Command::UseLook { look, saved } => {
                Response::Look(Box::new(c.use_look(parent, *look, saved)?))
            }
            Command::KeepLook { id } => Response::Look(Box::new(c.end_look_trying(id, true)?)),
            Command::BackLook { id } => Response::Look(Box::new(c.end_look_trying(id, false)?)),
            Command::ResetLook {} => {
                c.reset_look()?;
                Response::Look(Box::new(c.look_info()?))
            }
            Command::PinApps { pinned } => Response::LookNow(Box::new(c.pin_apps(pinned)?)),
            Command::SetAppLook { app, look } => {
                Response::LookNow(Box::new(c.set_app_look(&app, look)?))
            }
            Command::Devices {} => Response::Devices(Box::new(c.devices_info()?)),
            Command::RenameDevice { device, name } => {
                c.rename_device(&device, &name)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::SetDeviceRights { device, rights } => {
                c.set_device_rights(&device, rights)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::RemoveDevice { device } => {
                c.remove_device(&device)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::NameThisDevice { name } => {
                c.name_this_device(&name)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::SetLinking { on } => {
                c.set_linking(on)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::SetIdentity { new } => {
                c.set_identity(new)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::StartPairing {} => Response::Pairing(Box::new(c.start_pairing()?)),
            Command::JoinDevice { code, mine } => {
                c.join_device(&code, mine)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::Pairing {} => Response::Pairing(Box::new(c.pairing_now()?)),
            Command::AcceptPairing {
                device,
                name,
                mine,
                rights,
            } => {
                c.accept_pairing(device, name, mine, rights)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::AcceptIntroduced { device, name } => {
                c.accept_introduced(device, name)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::DeclineIntroduced { device } => {
                c.decline_introduced(&device)?;
                Response::Devices(Box::new(c.devices_info()?))
            }
            Command::Giving {} => Response::Giving(Box::new(c.giving_info()?)),
            Command::GiveSecrets {
                device,
                secrets,
                services,
                configs,
                exposed,
            } => {
                let picks = Picks {
                    secrets,
                    services,
                    configs,
                };
                c.give_secrets(&device, picks, exposed)?;
                Response::Giving(Box::new(c.giving_info()?))
            }
            Command::StopGiving { device } => {
                c.stop_giving(&device)?;
                Response::Giving(Box::new(c.giving_info()?))
            }
            Command::TakeSecrets {
                device,
                checksum,
                secrets,
                services,
                configs,
                default,
            } => {
                let take = Take {
                    secrets,
                    services,
                    configs,
                    default,
                };
                let notice = c.take_secrets(&device, &checksum, take)?;
                Response::Taken { notice }
            }
            Command::DeclineSecrets { device, checksum } => {
                c.decline_secrets(&device, &checksum)?;
                Response::Giving(Box::new(c.giving_info()?))
            }
            Command::ForgetGiven { device, secret } => {
                c.forget_given(&device, &secret)?;
                Response::Giving(Box::new(c.giving_info()?))
            }
            Command::HelpOthers { address, port } => {
                Response::Helping(Box::new(c.help_others(&address, port)?))
            }
            Command::StopHelping {} => Response::Helping(Box::new(c.stop_helping()?)),
            Command::HelpingNow {} => Response::Helping(Box::new(c.helping_now()?)),
            Command::StopPairing {} => {
                c.stop_pairing();
                Response::Pairing(Box::new(c.pairing_now()?))
            }
            Command::Ports {} => Response::Ports(Box::new(c.ports_info()?)),
            Command::AddPort { port } => {
                c.add_port(port)?;
                Response::Ports(Box::new(c.ports_info()?))
            }
            Command::ChangePort { id, port } => {
                c.change_port(&id, port)?;
                Response::Ports(Box::new(c.ports_info()?))
            }
            Command::RemovePort { id } => {
                c.remove_port(&id)?;
                Response::Ports(Box::new(c.ports_info()?))
            }
            Command::RevokePort { id, device } => {
                c.revoke_port(&id, &device)?;
                Response::Ports(Box::new(c.ports_info()?))
            }
            Command::OpenPort { device, id } => {
                c.open_port(&device, &id, None)?;
                Response::Ports(Box::new(c.ports_info()?))
            }
            Command::ClosePort { device, id } => {
                c.close_port(&device, &id);
                Response::Ports(Box::new(c.ports_info()?))
            }
            Command::Types {} => Response::Types {
                typescript: codegen::typescript(),
                json_schema: codegen::json_schema(),
            },
        })
    }
}

/// 一条正在执行的用户命令：从写下记录，到写下结果。
struct RunningCommand<'a> {
    core: &'a Core,
    id: i64,
}

impl<'a> RunningCommand<'a> {
    /// `sent`：从别的设备来的，这时还有权限才写。
    fn start(core: &'a Core, body: Value, sent: Option<&Sent>) -> CommandResult<Self> {
        // 拿着锁写记录：删除内容时不会看到一条还没登记的
        let mut all = core.commands.lock().unwrap_or_else(|e| e.into_inner());
        let id = core.store.tx(|tx| {
            let now = core.now();
            if let Some(s) = sent
                && let Err(e) = devices::allowed(tx, now, s.device, s.need)?
            {
                return Ok(Err(e));
            }
            let id = append(tx, now, NewRecord::new(RecordType::Command, body))?;
            if let Some(s) = sent {
                devices::note(tx, id, s)?;
            }
            Ok(Ok(id))
        })??;
        all.insert(id);
        Ok(Self { core, id })
    }
}

impl Drop for RunningCommand<'_> {
    fn drop(&mut self) {
        let mut all = self.core.commands.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.id);
    }
}

/// 检查应用包的结果。
pub(crate) struct Checked {
    /// 去掉类型的代码
    pub code: String,
    pub problems: Vec<String>,
    pub unused_permissions: Vec<String>,
    /// 看不出有没有用到的权限
    pub unclear_permissions: Vec<String>,
    /// 类型检查自己出错，没有查成的原因
    pub crashed: Option<String>,
    pub examples: Vec<ExampleResult>,
}

impl Core {
    pub(crate) fn known(&self, app: &str) -> CommandResult<AppRow> {
        if self.is_leaving(app) {
            return Err(not_ready(format!("正在卸载应用 {app}")));
        }
        self.app(app)?
            .ok_or_else(|| not_found(format!("没有安装应用 {app}")))
    }

    fn listed_rules(&self) -> DbResult<Vec<ListedRule>> {
        let now = self.latest_now()?;
        let listed = |rule: Rule| ListedRule {
            expired: rule.expired(now),
            rule,
        };
        Ok((list_rules(&self.store)?.into_iter()).map(listed).collect())
    }

    /// 添加规则时要让用户知道的：内容会发给谁，规则现在有没有用。
    fn rule_notice(&self, rule: &RuleSpec) -> CommandResult<Option<String>> {
        let mut out: Vec<String> = rule.notice().into_iter().collect();
        if let Some(app) = &rule.app
            && app != crate::agent::AGENT
            && self.app(app)?.is_none()
        {
            out.push(format!("没有安装应用 {app}，这条规则现在不起作用"));
        }
        if let Some(c) = &rule.capability
            && !capability::CAPABILITIES.iter().any(|k| covers(c, k.name))
            && !self.apps()?.iter().any(|a| {
                let config = a.active.as_ref().or(a.pending.as_ref().map(|p| &p.config));
                config
                    .and_then(|x| self.load_with(&a.app, x, true).ok())
                    .is_some_and(|l| l.manifest.provides.keys().any(|k| covers(c, k)))
            })
        {
            out.push(format!("现在没有应用实现 {c}，这条规则不起作用"));
        }
        Ok((!out.is_empty()).then(|| out.join("；")))
    }

    /// 检查应用包：清单、语法、类型，再跑例子。`stop` 要求停下时杀掉正在做的，返回错误。
    pub(crate) fn check(&self, p: &Package, stop: Stop) -> CommandResult<Checked> {
        self.check_steps(p, stop, &|_| {})
    }

    /// `examples`：类型检查完，要跑例子了。
    pub(crate) fn check_steps(
        &self,
        p: &Package,
        stop: Stop,
        tell: &dyn Fn(Trying),
    ) -> CommandResult<Checked> {
        p.validate().map_err(invalid)?;
        let actors = p.manifest.actors();
        if p.sources.keys().ne(actors.iter()) {
            return Err(invalid(format!(
                "源码要正好包含这些 actor：{}",
                actors.join("、")
            )));
        }
        let helper = self.options.helper.as_ref();
        let limits = self.sandbox_limits();
        let mut code = BTreeMap::new();
        for (name, source) in &p.sources {
            let js = sandbox::strip_types(helper, name, source, &limits, stop).map_err(invalid)?;
            code.insert(name.clone(), js);
        }
        let types = match self.options.check_types {
            true => checker::check(helper, p, &p.sources[&actors[0]], stop).map_err(invalid)?,
            false => Default::default(),
        };
        let code = code.remove(&actors[0]).unwrap_or_default();
        // 类型不对也跑：两边的问题一次都说出来，不用改两遍
        let all = self.try_examples(p, &code, stop, tell).into_iter();
        let examples = all.map(|t| t.result).collect();
        // 例子可能没有跑完
        if let Some(reason) = stop() {
            return Err(not_ready(reason));
        }
        Ok(Checked {
            code,
            problems: types.problems,
            unused_permissions: types.unused_permissions,
            unclear_permissions: types.unclear_permissions,
            crashed: types.crashed,
            examples,
        })
    }

    /// 用应用包里的例子跑一遍代码。
    pub(crate) fn try_examples(
        &self,
        p: &Package,
        code: &str,
        stop: Stop,
        tell: &dyn Fn(Trying),
    ) -> Vec<Tried> {
        let helper = self.options.helper.as_ref();
        run_examples(p, code, helper, self.limits(), stop, tell)
    }

    pub(crate) fn install(&self, p: Package) -> CommandResult<InstallResult> {
        let checked = self.check(&p, &|| self.closing_reason())?;
        self.install_with(p, checked, None)
    }

    pub(crate) fn install_with(
        &self,
        p: Package,
        checked: Checked,
        brought: Option<&Brought>,
    ) -> CommandResult<InstallResult> {
        let id = p.manifest.id.clone();
        let unused_permissions = checked.unused_permissions.clone();
        let examples = self.install_checked(p, checked, brought, |_| Ok(()))?;
        Ok(InstallResult {
            examples,
            unused_permissions,
            review: self.permissions(&id)?.0,
        })
    }

    /// 成为待启用版本；不确认任何东西。返回例子的结果。
    /// `brought`：装的是应用文件，里面带来的设置和数据。
    /// `also`：和装上在同一个事务里做，系统中途退出时要么都有，要么都没有。
    pub(crate) fn install_checked(
        &self,
        p: Package,
        c: Checked,
        brought: Option<&Brought>,
        also: impl FnOnce(&Transaction) -> DbResult<()>,
    ) -> CommandResult<Vec<ExampleResult>> {
        if !c.problems.is_empty() {
            return Err(invalid(format!("代码有问题：\n{}", c.problems.join("\n"))));
        }
        let (code, examples) = (c.code, c.examples);
        if let Some(bad) = examples.iter().find(|e| !e.problems.is_empty()) {
            return Err(invalid(format!(
                "例子“{}”不通过：{}",
                bad.name,
                bad.problems.join("；")
            )));
        }
        let m = &p.manifest;
        let id = m.id.clone();
        let _one = self.installing.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_leaving(&id) {
            return Err(not_ready(format!("正在卸载应用 {id}，等它卸载完再装")));
        }
        if brought.is_some() {
            self.check_not_installed(&id)?;
        }
        let new = match self.package(&id, m.version)? {
            Some((old, _)) if old == p => false,
            Some(_) => {
                return Err(invalid(format!(
                    "版本 {} 已安装过且内容不同，修改后要把 version 加 1",
                    m.version
                )));
            }
            None => {
                let latest: Option<u32> = self.store.tx(|tx| {
                    tx.query_row(
                        "SELECT MAX(version) FROM versions WHERE app = ?1",
                        [&id],
                        |r| r.get(0),
                    )
                })?;
                if let Some(l) = latest.filter(|l| *l > m.version) {
                    return Err(invalid(format!("已有更新的版本 {l}；要用旧版本请换回")));
                }
                true
            }
        };
        let old = self.app(&id)?;
        let old = old.and_then(|a| a.pending.map(|p| p.config).or(a.active));
        let config = Config {
            version: m.version,
            settings: match brought {
                Some(b) => b.settings.clone(),
                None => self.carried(m, old.as_ref())?,
            },
        };
        let now = self.now();
        // 在一个事务里：只留下版本、没有应用的话，界面上看不到它，也换不了内容
        self.store.tx(|tx| {
            if new {
                add_version(tx, &p, &code, now)?;
                self.fault_point("installing");
            }
            tx.execute("INSERT OR IGNORE INTO apps(app) VALUES(?1)", [&id])?;
            if let Some(b) = brought {
                b.save(tx, &id)?;
            }
            update_app(tx, &id, |a| {
                a.pending = (a.active.as_ref() != Some(&config)).then_some(Pending {
                    config,
                    confirmed: None,
                    sends: vec![],
                });
                Ok(())
            })?;
            also(tx)
        })?;
        Ok(examples)
    }

    /// 换版本时沿用的设置。选定的文件夹要是现在读不了或换了位置，就让用户重选。
    pub(crate) fn carried(
        &self,
        new: &Manifest,
        old: Option<&Config>,
    ) -> CommandResult<BTreeMap<String, String>> {
        let before = match old {
            Some(c) => self.package(&new.id, c.version)?,
            None => None,
        };
        let mut out = new.carry_settings(
            (before.as_ref())
                .zip(old)
                .map(|((p, _), c)| (&p.manifest, &c.settings)),
        );
        for k in new.chosen_folders() {
            if let Some(v) = out.get(k)
                && !v.is_empty()
                && self.choose_folder(v).as_ref() != Ok(v)
            {
                out.remove(k);
            }
        }
        Ok(out)
    }

    /// 待启用的配置，没有则为正在用的。
    pub(crate) fn target(&self, a: &AppRow) -> CommandResult<(Config, bool)> {
        match (&a.pending, &a.active) {
            (Some(p), _) => Ok((p.config.clone(), true)),
            (None, Some(c)) => Ok((c.clone(), false)),
            _ => Err(not_ready("没有可用的版本，请重新安装")),
        }
    }

    pub(crate) fn permissions(
        &self,
        app: &str,
    ) -> CommandResult<(crate::review::PermissionReview, AppRow)> {
        let a = self.known(app)?;
        let (config, _) = self.target(&a)?;
        let confirmed = a.pending.as_ref().and_then(|p| p.confirmed.clone());
        let review = self
            .review(app, &config, confirmed.as_deref())
            .map_err(invalid)?;
        Ok((review, a))
    }

    fn confirm_permissions(&self, app: &str, digest: &str) -> CommandResult<()> {
        let (review, a) = self.permissions(app)?;
        if !review.missing_settings.is_empty() {
            return Err(missing(&review.missing_settings));
        }
        if a.pending.is_some() && review.one_step.is_some() {
            return Err(together());
        }
        if let Some(m) = lacking(&review.needs) {
            return Err(not_ready(m));
        }
        if review.digest != digest {
            return Err(err(
                CommandErrorCode::Stale,
                "权限和你看到的不一样了，请重新查看",
            ));
        }
        self.update_app(app, |tx, a| {
            if let Some(p) = &mut a.pending {
                p.confirmed = Some(digest.into());
                remember(tx, &review.needs)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// 可以预演或执行的配置：设置填好了，权限确认过了。
    pub(crate) fn ready(&self, app: &str) -> CommandResult<(Arc<LoadedApp>, bool)> {
        let (review, a) = self.permissions(app)?;
        if !review.missing_settings.is_empty() {
            return Err(missing(&review.missing_settings));
        }
        if let Some(m) = lacking(&review.needs) {
            return Err(not_ready(m));
        }
        if review.needs_confirmation {
            return Err(not_ready(
                "还没有确认权限，或确认之后又有了新的风险，请再看一遍",
            ));
        }
        let (config, pending) = self.target(&a)?;
        Ok((self.load(app, &config).map_err(invalid)?, pending))
    }

    /// 启用前看界面用的配置。只有界面的应用，权限和界面一起看，不用先确认。
    pub(crate) fn to_look_at(&self, app: &str) -> CommandResult<Arc<LoadedApp>> {
        let (review, a) = self.permissions(app)?;
        if review.one_step.is_none() {
            return Ok(self.ready(app)?.0);
        }
        if !review.missing_settings.is_empty() {
            return Err(missing(&review.missing_settings));
        }
        let (config, _) = self.target(&a)?;
        self.load(app, &config).map_err(invalid)
    }

    /// 它要用模型，但有的用途没有模型可用。
    pub(crate) fn lacks_model(&self, m: &Manifest) -> CommandResult<bool> {
        for what in m.llm_uses.keys() {
            if (self.model_for_app(&m.id, what)?).is_none_or(|x| x.service.is_none()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 只有界面的应用：用户看过权限和打开时的样子，一步启用。
    fn agree_and_enable(
        &self,
        app: &str,
        seen: &str,
        parent: i64,
    ) -> CommandResult<ExecutionResult> {
        // 在看应用状态之前记下，中途停用就不启用
        let stops = self.stops(app);
        let looked = |c: &Self| {
            let (review, a) = c.permissions(app)?;
            let Some(pending) = a.pending else {
                return Err(not_ready("没有待启用的版本"));
            };
            let Some(now) = &review.one_step else {
                return Err(not_ready(
                    "它会自己运行，或供别的应用请求，要先确认权限、预演，再确认计划",
                ));
            };
            if !review.missing_settings.is_empty() {
                return Err(missing(&review.missing_settings));
            }
            if let Some(m) = lacking(&review.needs) {
                return Err(not_ready(m));
            }
            if now != seen {
                return Err(err(
                    CommandErrorCode::Stale,
                    "版本、设置或权限和你看到的不一样了，没有启用，请重新看",
                ));
            }
            Ok((review, pending.config))
        };
        let (_, config) = looked(self)?;
        let seen_now = Seen {
            stops,
            package: self.package_hash(app, config.version)?,
        };
        let loaded = self.load(app, &config).map_err(invalid)?;
        if self.lacks_model(&loaded.manifest)? {
            return Err(not_ready("它要用模型，请先添加一个模型"));
        }
        self.check_file_access(&loaded.manifest)?;
        // 画不出来就没有看过
        self.app_view(app, true, None)?;
        let Ok(_guard) = self.locks.acquire(&loaded.actor_id(), self.new_chain()) else {
            return Err(not_ready("应用正忙"));
        };
        // 画界面、等它忙完要一会儿，期间可能又变了
        let (review, _) = looked(self)?;
        let body = agreed_body(&loaded, &review);
        let now = self.now();
        // 换上和记账是一件事：中途退出，要么都有，要么都没有
        let run = self.activate(app, &loaded, Some(&seen_now), |tx| {
            let id = record_enabled(tx, app, body, now, parent)?;
            remember(tx, &review.needs)?;
            self.fault_point("enabling");
            Ok(id)
        })?;
        self.fault_point("enabled");
        let run_id = run.ok_or(err(
            CommandErrorCode::Stale,
            "启用之前它被停用，或又换了版本、改了设置，没有启用，请重新看",
        ))?;
        Ok(ExecutionResult {
            run_id,
            done: vec![],
            skipped: vec![],
            removed_dirs: vec![],
            enabled: true,
        })
    }

    fn preview_app(&self, app: &str, parent: i64) -> CommandResult<Plan> {
        if self.permissions(app)?.0.one_step.is_some() && self.known(app)?.pending.is_some() {
            return Err(together());
        }
        let (loaded, enables) = self.ready(app)?;
        if let Some(r) = self.wrote_too_much(app)? {
            return Err(not_ready(r));
        }
        let mut collector = Arc::new(Collector::default());
        // 没有 trigger、都关着、只提供能力或只有界面的应用没什么可预演的
        let on = |t: &Trigger| t.is_on(&loaded.config.settings);
        let (run_id, result) = if !loaded.manifest.triggers.iter().any(on) {
            let body = Self::start_body(&loaded, RunKind::Preview);
            let id = self.append(NewRecord::new(RecordType::RunStart, body).parent(parent))?;
            self.end_run(id, &Ok(Value::Null), String::new())?;
            (id, Ok(Value::Null))
        } else {
            let chain = self.new_chain();
            let stops = self.stops(app);
            let Ok(_guard) = self.locks.acquire(&loaded.actor_id(), chain) else {
                return Err(not_ready("应用正忙"));
            };
            // 等的时候可能卸载了，也可能删了带来的数据
            self.known(app)?;
            collector = Arc::new(Collector {
                overlay: self.brought_overlay(app)?,
                ..Default::default()
            });
            let done = self.run_actor(RunStart {
                contract: None,
                app: loaded.clone(),
                kind: RunKind::Preview,
                message: self.preview_message(&loaded)?,
                parent,
                chain,
                depth: 0,
                preview: Some(collector.clone()),
                stops,
                askers: vec![],
                asked: Arc::new(AskedInRun::preview(self.origin_of_plan(app, parent)?)),
            })?;
            (done.id, done.result.map_err(|e| e.reason))
        };
        let mut plan = Plan {
            id: 0,
            app: app.into(),
            config: loaded.config.clone(),
            run_id,
            starts: vec![],
            items: std::mem::take(&mut collector.items.lock().unwrap()),
            problems: std::mem::take(&mut collector.problems.lock().unwrap()),
            app_says: result
                .as_ref()
                .ok()
                .and_then(|v| v.as_str().map(|s| clip(s, 1000))),
            error: result.err(),
            enables,
            ui: loaded.manifest.ui.is_some(),
        };
        for i in plan.items.iter().filter(|i| i.capability == "event.emit") {
            let event = i.args["type"].as_str().unwrap_or_default();
            plan.starts.extend(self.subscribers(event)?);
        }
        plan.starts.sort();
        plan.starts.dedup();
        let id = self.store.tx(|tx| {
            if find_app(tx, app)?.is_none() || is_gone(tx, app, run_id)? {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            // 预演途中，别的应用可能卸载了又装上，数据也可能清除了
            let others = plan.items.iter().map(|i| &i.app_id);
            for other in others.chain(&plan.starts).chain([&plan.app]) {
                if is_cleared(tx, other, run_id)? {
                    return Ok(Err(other.clone()));
                }
            }
            // 新计划取代旧的
            tx.execute(
                "DELETE FROM plans WHERE app = ?1 AND status <> 'executing'",
                [app],
            )?;
            tx.execute(
                "INSERT INTO plans(app, status, body) VALUES(?1, ?2, ?3)",
                params![
                    app,
                    if plan.error.is_some() {
                        "failed"
                    } else {
                        "ready"
                    },
                    to_value(&plan).to_string()
                ],
            )?;
            Ok(Ok(tx.last_insert_rowid()))
        })?;
        plan.id = id.map_err(|other| {
            let m = format!("预演的时候，应用 {other} 卸载了或清除了数据，请重新预演");
            err(CommandErrorCode::Stale, m)
        })?;
        Ok(plan)
    }

    /// 预演时交给 actor 的消息：像它的第一个 trigger 刚发生一样。
    fn preview_message(&self, a: &LoadedApp) -> CommandResult<Message> {
        let timer = !a.timers().is_empty();
        let now = self.now();
        let (event_type, payload, source) = if timer {
            let p = json!({"scheduled_ms": now, "actual_ms": now, "missed": 0});
            ("timer", p, "time/main")
        } else if let Some(there) = self.what_is_there(a)? {
            there
        } else {
            ("manual", json!({"app": a.id()}), "manual/main")
        };
        Ok(Message::Event {
            event_type: event_type.into(),
            payload,
            source: source.into(),
        })
    }

    /// 只由新文件、新邮件引起的应用，预演和手动运行时交给它的事件、内容和来源：现在有的当作刚来的。
    fn what_is_there(
        &self,
        a: &LoadedApp,
    ) -> CommandResult<Option<(&'static str, Value, &'static str)>> {
        if let Some(p) = self.files_there(a) {
            return Ok(Some((FS_ADDED, to_value(&p), "fs/main")));
        }
        match self.mails_there(a) {
            Some(Ok(p)) => Ok(Some((MAIL_RECEIVED, to_value(&p), "mail/main"))),
            Some(Err(e)) => Err(not_ready(format!("看不了它的邮箱：{e}"))),
            None => Ok(None),
        }
    }

    fn confirm_plan(&self, id: i64, parent: i64) -> CommandResult<ExecutionResult> {
        let row: Option<(String, String)> = self.store.tx(|tx| {
            tx.query_row("SELECT status, body FROM plans WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
        })?;
        let (status, body) = row.ok_or(not_found("没有这份计划，或它已被更新的预演取代"))?;
        match status.as_str() {
            "ready" => {}
            "failed" => return Err(not_ready("这次预演失败了，请解决后重新预演")),
            "interrupted" => return Err(not_ready("这份计划上次执行到一半中断了，请重新预演")),
            _ => return Err(not_ready("这份计划已经执行过了")),
        }
        let plan: Plan = json_column(&body)?;
        // 在看应用状态之前记下，执行中途停用就不再继续
        let stops = self.stops(&plan.app);
        let (loaded, enables) = self.ready(&plan.app)?;
        let package = self.package_hash(&plan.app, plan.config.version)?;
        if loaded.config != plan.config || enables != plan.enables {
            return Err(err(
                CommandErrorCode::Stale,
                "预演之后版本或设置变了，请重新预演",
            ));
        }
        if !enables && !self.is_enabled(&plan.app) {
            return Err(not_ready("应用已停用，请先启用"));
        }
        self.check_file_access(&loaded.manifest)?;
        // 里面可能有别的应用代做的部分：它们也不能同时在运行
        let mut actors: BTreeSet<_> = plan.items.iter().map(|i| i.actor_id.clone()).collect();
        actors.insert(loaded.actor_id());
        let _guards = self.hold(&actors)?;
        let claimed = self.store.tx(|tx| {
            tx.execute(
                "UPDATE plans SET status = 'executing' WHERE id = ?1 AND status = 'ready'",
                [id],
            )
        })?;
        if claimed == 0 {
            return Err(not_ready("这份计划已经执行过了"));
        }
        let mut body = Self::start_body(&loaded, RunKind::Plan);
        body["plan"] = json!(id);
        body["preview_run"] = json!(plan.run_id);
        let now = self.now();
        // 计划就是按带来的数据做的，所以先放回
        let run_id = self.store.tx(|tx| {
            if enables && let Some(d) = put_back(tx, &plan.app, now)? {
                body["brought"] = to_value(&d);
            }
            let start = NewRecord::new(RecordType::RunStart, body).parent(parent);
            append(tx, now, start)
        })?;
        self.fault_point("put_back");
        let mut result = ExecutionResult {
            run_id,
            done: vec![],
            skipped: vec![],
            removed_dirs: vec![],
            enabled: true,
        };
        // 整份计划算一次运行：上限一起算，点停止就都不做了
        let files = Arc::new(FileWork::default());
        let halted = || files.halted.load(Ordering::Relaxed);
        for item in &plan.items {
            let r = if halted() {
                Err(RequestError::new(ErrorCode::Denied, HALTED))
            } else if self.stops(&plan.app) == stops {
                self.execute_plan_item((run_id, plan.run_id), &loaded, item, stops, &files)
            } else {
                Err(RequestError::new(ErrorCode::Denied, "执行中途应用被停用"))
            };
            match r {
                Ok(_) => result.done.push(item.preview.summary.clone()),
                Err(e) => result.skipped.push(ItemProblem {
                    summary: item.preview.summary.clone(),
                    reason: e.message,
                }),
            }
        }
        self.end_run(run_id, &Ok(Value::Null), String::new())?;
        // 做完了就不留改动的内容：账本里有，按保留时间清理
        let mut plan = plan;
        for i in &mut plan.items {
            i.preview.detail.clear();
            i.preview.check = Value::Null;
        }
        self.store.tx(|tx| {
            tx.execute(
                "UPDATE plans SET status = 'done', body = ?2 WHERE id = ?1",
                params![id, to_value(&plan).to_string()],
            )?;
            sends::plan_done(tx, &plan.app)
        })?;
        // 执行时又停用、换了版本、改了设置的，新的没有启用；点了停止的也不启用，不然到点又接着做
        result.enabled = if enables && !halted() {
            let seen = Seen { stops, package };
            (self.activate(&plan.app, &loaded, Some(&seen), |_| Ok(()))?).is_some()
        } else {
            self.is_enabled(&plan.app)
        };
        Ok(result)
    }

    fn execute_plan_item(
        &self,
        runs: (i64, i64),
        main: &LoadedApp,
        item: &PlanItem,
        stops: u64,
        files: &Arc<FileWork>,
    ) -> RequestResult {
        if item.app_id == main.id() {
            return self.execute_item(runs, main, item, stops, &[], files);
        }
        let askers: Vec<_> = (item.askers.iter())
            .map(|by| Asker {
                by: by.clone(),
                args: Arc::default(),
                stops: match by.app_id == main.id() {
                    true => stops,
                    false => self.stops(&by.app_id),
                },
            })
            .collect();
        let stops = self.stops(&item.app_id);
        // 预演时经手的应用，现在要能照样运行；它们收紧了的由审批者查
        let gone = (item.askers.iter())
            .filter(|by| by.app_id != main.id())
            .find(|by| {
                self.load_enabled(&by.app_id)
                    .is_none_or(|a| a.config.version != by.app_version)
            });
        if let Some(by) = gone {
            let m = format!("{ASKER}{} 已停用或换了版本", by.app_id);
            return Err(RequestError::new(ErrorCode::Changed, m));
        }
        // 预演时由别的应用代做的部分，用它自己的权限
        let app = self
            .load_enabled(&item.app_id)
            .filter(|a| a.config.version == item.app_version)
            .ok_or(RequestError::new(
                ErrorCode::Changed,
                format!("应用 {} 已停用或换了版本", item.app_id),
            ))?;
        self.execute_item(runs, &app, item, stops, &askers, files)
    }

    /// 待启用的配置成为正在用的，在同一个事务里做 `then`。
    /// `seen`：和用户看过的不同就不启用，返回 None。
    fn activate<T>(
        &self,
        app: &str,
        loaded: &LoadedApp,
        seen: Option<&Seen>,
        then: impl FnOnce(&Transaction) -> DbResult<T>,
    ) -> CommandResult<Option<T>> {
        let places = self.watched(loaded);
        let done = self.update_app(app, |tx, a| {
            if let Some(seen) = seen
                && (seen.stops != self.stops(app)
                    || a.pending.as_ref().map(|p| &p.config) != Some(&loaded.config)
                    || seen.package != package_hash(tx, app, loaded.config.version)?)
            {
                return Ok(None);
            }
            self.activate_in(tx, a, loaded, &places)?;
            then(tx).map(Some)
        })?;
        if done.is_some() {
            self.start_watching(loaded);
        }
        Ok(done)
    }

    /// `places`：它看着的地方，在事务外面先找好。
    pub(crate) fn activate_in(
        &self,
        tx: &Transaction,
        a: &mut AppRow,
        loaded: &LoadedApp,
        places: &Watched,
    ) -> DbResult<()> {
        let app = loaded.id();
        let was_running = a.enabled && a.paused.is_none();
        let before = match &a.active {
            Some(c) => package_in(tx, app, c.version)?
                .map(|(p, _)| p.manifest.items(&c.settings))
                .unwrap_or_default(),
            None => vec![],
        };
        self.carry_optional(tx, loaded, before)?;
        forget_disks(tx, app)?;
        a.active = Some(loaded.config.clone());
        let staged = a.pending.take().filter(|p| p.config == loaded.config);
        apply_staged(tx, app, staged.map(|p| p.sends).unwrap_or_default())?;
        a.enabled = true;
        a.paused = None;
        a.failures = 0;
        a.last_error = None;
        a.last_failed_run = None;
        tx.execute(
            "INSERT OR IGNORE INTO used_versions(app, version) VALUES(?1, ?2)",
            params![app, loaded.config.version],
        )?;
        forget_dropped(tx, loaded)?;
        if !reads_mail(loaded) {
            forget_sensitive(tx, app)?;
        }
        if !loaded.permissions.contains_key(REMIND) {
            drop_reminders(tx, app, self.now())?;
        } else if !was_running {
            hold_reminders(tx, app, self.now())?;
        }
        tx.execute("DELETE FROM from_files WHERE app = ?1", [app])?;
        self.reset_timers(tx, app, &loaded.timers(), was_running)?;
        match was_running {
            true => self.reset_watches(tx, app, places),
            false => self.reset_watches(tx, app, &Watched::default()),
        }
    }

    /// 从没启用过的应用，放弃就是卸载：留下什么都会让以后装的同名应用沿用。
    fn discard(&self, app: &str, version: Option<u32>, by: i64) -> CommandResult<()> {
        // 先记下，之后又装了新版本就对不上
        let digest = self.uninstall_digest(app)?;
        let a = self.known(app)?;
        let Some(pending) = &a.pending else {
            return Err(not_ready("没有待启用的版本"));
        };
        if version.is_some_and(|v| v != pending.config.version) {
            return Err(err(
                CommandErrorCode::Stale,
                format!(
                    "待启用的已经换成版本 {}，没有放弃它，请刷新后重新看",
                    pending.config.version
                ),
            ));
        }
        if a.active.is_none() {
            self.uninstall(app, &digest, false, by)?;
            return Ok(());
        }
        self.update_app(app, |_, a| {
            a.pending = None;
            Ok(())
        })?;
        self.store.tx(|tx| {
            tx.execute(
                "DELETE FROM plans WHERE app = ?1 AND status <> 'executing'",
                [app],
            )
        })?;
        Ok(())
    }

    fn settings(&self, app: &str) -> CommandResult<Vec<SettingInfo>> {
        let a = self.known(app)?;
        let (config, _) = self.target(&a)?;
        let (p, _) = self
            .package(app, config.version)?
            .ok_or(not_found("没有这个版本"))?;
        Ok(p.manifest
            .settings
            .into_iter()
            .map(|(key, spec)| SettingInfo {
                value: config.settings.get(&key).cloned(),
                active_value: a
                    .active
                    .as_ref()
                    .and_then(|c| c.settings.get(&key).cloned()),
                key,
                spec,
            })
            .collect())
    }

    fn try_model(&self, id: &str) -> CommandResult<ModelTried> {
        let model = self.model(id)?.ok_or(not_found("没有这套模型配置"))?;
        let q = Question {
            dialog: None,
            what: "try",
            source: None,
            instructions: "用一句话介绍你自己。",
            content: None,
            images: &[],
            messages: &[],
            untrusted: true,
            schema: None,
            fix: true,
            timeout: Duration::from_secs(60),
        };
        let r = self
            .ask_model(&model, &q, &|| self.closing_reason())
            .map_err(|e| not_ready(e.error.message))?;
        Ok(ModelTried {
            answer: clip(&r.text, 500),
            model: r.model,
            ms: r.ms,
            cost: r.cost,
        })
    }

    /// 哪些“密钥”类型的设置填的不是密钥库里的名字：可能是密钥本身，不能记账。
    fn misplaced_secrets<'a>(
        &self,
        app: &str,
        values: &'a BTreeMap<String, String>,
    ) -> CommandResult<Vec<&'a str>> {
        let Some(a) = self.app(app)? else {
            return Ok(vec![]);
        };
        let version = self.target(&a)?.0.version;
        let Some((p, _)) = self.package(app, version)? else {
            return Ok(vec![]);
        };
        let mut out = vec![];
        for (k, v) in values {
            let is_secret =
                (p.manifest.settings.get(k)).is_some_and(|s| s.kind == SettingKind::Secret);
            if is_secret && !v.is_empty() && self.secret(v)?.is_none() {
                out.push(k.as_str());
            }
        }
        Ok(out)
    }

    fn set_settings(&self, app: &str, values: BTreeMap<String, String>) -> CommandResult<()> {
        let closing = self.closing(app, &values)?;
        let a = self.known(app)?;
        let (mut config, _) = self.target(&a)?;
        let (p, _) = self
            .package(app, config.version)?
            .ok_or(not_found("没有这个版本"))?;
        for (k, v) in values {
            let v = self.checked_setting(&p.manifest, &k, v)?;
            if v.is_empty() {
                config.settings.remove(&k);
            } else {
                config.settings.insert(k, v);
            }
        }
        p.manifest
            .effective_permissions(&config.settings, true)
            .map_err(invalid)?;
        // 关掉一组用到时才要的权限的开关，马上生效；同时改的别的设置照样要确认
        self.switch_off(app, &closing)?;
        self.update_app(app, |_, a| {
            let (confirmed, sends) = (a.pending.take())
                .map(|p| (p.confirmed, p.sends))
                .unwrap_or_default();
            a.pending = (a.active.as_ref() != Some(&config)).then_some(Pending {
                config,
                confirmed,
                sends,
            });
            Ok(())
        })?;
        Ok(())
    }

    /// 用户填的一项设置，核对过、要存的样子。
    pub(crate) fn checked_setting(
        &self,
        m: &Manifest,
        k: &str,
        v: String,
    ) -> CommandResult<String> {
        let spec = (m.settings.get(k)).ok_or_else(|| invalid(format!("没有设置 {k}")))?;
        check_setting(&format!("“{}”", spec.title), spec, &v).map_err(invalid)?;
        if spec.kind == SettingKind::Secret && !v.is_empty() {
            self.check_setting_secret(&v, spec)?.map_err(invalid)?;
        }
        if spec.kind == SettingKind::Port && !v.is_empty() {
            return self.named_port(&v).map_err(invalid);
        }
        if spec.kind == SettingKind::Mailbox && !v.is_empty() {
            self.check_mailbox(&v)?.map_err(invalid)?;
        }
        if !v.is_empty() && m.chosen_folders().contains(&k) {
            return self.choose_folder(&v).map_err(invalid);
        }
        Ok(v)
    }

    /// 这些设置里，正在用的版本开着、现在要关掉的 `optional` 的开关。
    fn closing(&self, app: &str, values: &BTreeMap<String, String>) -> CommandResult<Vec<String>> {
        let Some(c) = self.known(app)?.active else {
            return Ok(vec![]);
        };
        let Some((p, _)) = self.package(app, c.version)? else {
            return Ok(vec![]);
        };
        Ok((p.manifest.optional.values())
            .filter_map(|o| o.switch.clone())
            .filter(|k| is_on(&c.settings, k) && values.get(k).is_some_and(String::is_empty))
            .collect())
    }

    /// 用户选定的文件夹要存进设置的样子：实际位置，以后换成符号链接也不跟过去。
    fn choose_folder(&self, folder: &str) -> Result<String, String> {
        let real = self.check_readable(folder)?;
        (self.shown(&real))
            .filter(|f| valid_folder(f))
            .ok_or(format!("{folder} 的实际路径里有不能用的字符"))
    }

    fn shown(&self, real: &Path) -> Option<String> {
        at_home(real, self.home())
    }

    /// 用户选来给应用读的文件夹：要存在，而且不在私密位置里，免得到运行时才发现读不到。
    fn check_readable(&self, folder: &str) -> Result<PathBuf, String> {
        (self.options.file_access)()?;
        let real = expand_home(folder, self.home())
            .canonicalize()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound if folder.ends_with(' ') => {
                    format!("没有这个文件夹：{folder}（末尾有空格）")
                }
                std::io::ErrorKind::NotFound => format!("没有这个文件夹：{folder}"),
                _ => format!("打不开 {folder}：{e}"),
            })?;
        if !real.is_dir() {
            return Err(format!("{folder} 不是文件夹"));
        }
        let data = &self.options.data_dir;
        if real.starts_with(data.canonicalize().as_ref().unwrap_or(data)) {
            return Err("这是 wishledger 自己的数据，应用不能读".into());
        }
        match private_place(&real, self.home()) {
            Some(why) => Err(format!("应用读不到 {folder}：{why}")),
            None => Ok(real),
        }
    }

    /// 启用要用文件的应用之前：看不到文件时它会以为文件夹是空的。
    pub(crate) fn check_file_access(&self, m: &Manifest) -> CommandResult<()> {
        // 只读当场选的文件的，不靠这个权限
        let picks = |s: &PermissionSpec| {
            matches!(s, PermissionSpec::Scope(all)
                if all.iter().all(|i| matches!(i, ScopeItem::Picked { .. })))
        };
        let mut all = m.permissions.iter();
        match all.any(|(k, s)| k.starts_with("fs.") && !picks(s)) {
            true => (self.options.file_access)().map_err(not_ready),
            false => Ok(()),
        }
    }

    /// 给用户选文件夹用：一个文件夹里有哪些文件夹。不列私密位置和符号链接。
    fn list_folders(&self, folder: Option<&str>) -> CommandResult<FolderList> {
        const MAX: usize = 1000;
        let folder = folder.unwrap_or("~");
        if !valid_folder(folder) {
            return Err(invalid("文件夹要写绝对路径或以 ~/ 开头，且不能含 .."));
        }
        let real = self.check_readable(folder).map_err(invalid)?;
        let home = self.home().canonicalize().unwrap_or(self.home().into());
        let shown = self.shown(&real).ok_or(invalid("路径不是有效的 UTF-8"))?;
        let mut folders: Vec<String> = std::fs::read_dir(&real)
            .map_err(|e| invalid(format!("打不开 {folder}：{e}")))?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| private_place(&e.path(), &home).is_none())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| valid_folder(&format!("~/{n}")))
            .collect();
        // 系统目录里只有它能选，不经过 /run 就到
        const DISKS: &str = "/run/media";
        if real == Path::new("/") && Path::new(DISKS).is_dir() {
            folders.push(DISKS[1..].into());
        }
        folders.sort();
        let more = folders.len() > MAX;
        folders.truncate(MAX);
        Ok(FolderList {
            parent: (real.ancestors().skip(1))
                .find(|p| private_place(p, &home).is_none())
                .and_then(|p| self.shown(p)),
            folder: shown,
            folders,
            more,
        })
    }

    fn enable(&self, app: &str) -> CommandResult<()> {
        let a = self.known(app)?;
        let Some(config) = &a.active else {
            return Err(not_ready("还没有启用过：先走完启用前的步骤"));
        };
        if a.enabled && a.paused.is_none() {
            return Ok(());
        }
        let loaded = self.load(app, config).map_err(invalid)?;
        if let Some(m) = lacking(&self.needs(&loaded, false)?) {
            return Err(not_ready(m));
        }
        self.check_file_access(&loaded.manifest)?;
        self.update_app(app, |tx, a| self.enable_in(tx, a, &loaded))?;
        self.start_watching(&loaded);
        Ok(())
    }

    pub(crate) fn enable_in(
        &self,
        tx: &Transaction,
        a: &mut AppRow,
        loaded: &LoadedApp,
    ) -> DbResult<()> {
        a.enabled = true;
        a.paused = None;
        a.failures = 0;
        forget_disks(tx, loaded.id())?;
        // 停用期间的定时不算错过，出现的文件、来的邮件不算新的
        self.reset_watches(tx, loaded.id(), &Watched::default())?;
        hold_reminders(tx, loaded.id(), self.now())?;
        self.reset_timers(tx, loaded.id(), &loaded.timers(), false)
    }

    fn trigger(&self, app: &str, parent: i64) -> CommandResult<RunDetail> {
        let a = self.known(app)?;
        if !self.is_enabled(app) {
            return Err(not_ready(match a.paused {
                Some(r) => format!("应用已暂停（{r}），请先启用"),
                None => "应用没有启用".into(),
            }));
        }
        let loaded = self.load_enabled(app);
        if let Some(l) = &loaded
            && l.manifest.triggers.is_empty()
        {
            return Err(not_ready(match &l.manifest.ui {
                Some(_) => "这个应用要打开它的界面来用，不能手动触发",
                None => "这个应用只处理其他应用的请求，不能手动触发",
            }));
        }
        let mut event = Event {
            event_type: "manual".into(),
            payload: to_value(&ManualEvent { app: app.into() }),
            source: "manual/main".into(),
            target: Some(app.into()),
        };
        // 只会处理新文件、新邮件的：把现在有的交给它
        if let Some(l) = &loaded
            && let Some((event_type, payload, _)) = self.what_is_there(l)?
        {
            event.event_type = event_type.into();
            event.payload = payload;
        }
        self.publish_and_wait(event, parent, 0, |_, _| Ok(()))
    }

    /// 发出只交给一个应用的事件，等它处理完。`also` 见 `publish_with`。
    pub(crate) fn publish_and_wait(
        &self,
        event: Event,
        parent: i64,
        depth: u32,
        also: impl FnOnce(&rusqlite::Transaction, i64) -> DbResult<()>,
    ) -> CommandResult<RunDetail> {
        let published = self.publish_with(event, Some(parent), depth, also)?;
        // 只等这一次运行，不等它引起的其他应用
        for done in published.done {
            let _ = done.recv();
        }
        for r in self
            .store
            .records("parent_id = ?1 ORDER BY id", [published.id])?
        {
            match r.kind {
                RecordType::RunStart => {
                    let none = || err(CommandErrorCode::Internal, "找不到这次运行的结果");
                    return self.run_detail(r.id)?.ok_or_else(none);
                }
                RecordType::Skip => {
                    let reason = r.body["reason"].as_str().unwrap_or_default();
                    return Err(not_ready(format!("没有运行：{reason}")));
                }
                _ => {}
            }
        }
        if self.is_closing() {
            return Err(not_ready("系统正在退出，还没有运行；下次启动后会补上"));
        }
        Err(err(CommandErrorCode::Internal, "运行没有正常结束"))
    }

    /// 等这些 actor 都空下来，不让它们同时在运行。
    fn hold(&self, actors: &BTreeSet<String>) -> CommandResult<Vec<Guard<'_>>> {
        let stop = || self.closing_reason();
        self.locks
            .acquire_all(actors, self.new_chain(), &stop)
            .map_err(not_ready)
    }

    /// 一次运行，连同它请求引起的运行，是哪些应用的 actor 做的。执行计划时，
    /// 别的应用代做的部分没有自己的运行，只看得到它们的请求。
    fn actors_of(&self, run: i64) -> DbResult<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for id in self.run_tree(run)? {
            let of = "id = ?1 OR (run_id = ?1 AND type = 'request')";
            for r in self.store.records(of, [id])? {
                let actor = r.body["actor_id"].as_str();
                out.extend(actor.filter(|a| self.builtin(a).is_none()).map(Into::into));
            }
        }
        Ok(out)
    }

    fn undo(&self, run: i64, only: Option<i64>, parent: i64) -> CommandResult<ExecutionResult> {
        // 找到最外层的运行：撤销以它为单位
        let mut start = self
            .store
            .record(run)?
            .filter(|r| r.kind == RecordType::RunStart)
            .ok_or(not_found("没有这次运行"))?;
        while start.body["kind"] == json!(RunKind::Request) {
            let up = start
                .parent_id
                .map(|p| self.store.record(p))
                .transpose()?
                .flatten();
            let up = up
                .and_then(|q| q.run_id)
                .map(|r| self.store.record(r))
                .transpose()?;
            start = up.flatten().ok_or(not_found("引起它的运行已删除"))?;
        }
        if self.agent_running(start.id) {
            return Err(not_ready("agent 还在运行，结束后再撤销"));
        }
        let app = start.body["app_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        // 它请求的别的应用也改了东西，撤销时它们也不能同时在运行。
        // 等的时候它可能还在做，又请求了别的应用
        let mut actors = self.actors_of(start.id)?;
        let _guards = loop {
            let guards = self.hold(&actors)?;
            let now = self.actors_of(start.id)?;
            if now == actors {
                break guards;
            }
            actors = now;
        };
        // 拿到锁之后再看，避免同时撤销两次
        let all = self.operations(start.id)?;
        let mut ops: Vec<&Operation> = all
            .iter()
            .filter(|o| only.is_none_or(|id| o.request_id == id))
            .collect();
        if let Some(o) = ops.iter().find(|o| only.is_some() && o.undone_by.is_some()) {
            return Err(not_ready(format!("已经撤销过了：{}", o.summary)));
        }
        let undone = ops.iter().any(|o| o.undone_by.is_some());
        ops.retain(|o| o.undoable);
        if ops.is_empty() {
            return Err(not_ready(if undone {
                "已经撤销过了"
            } else {
                "没有可以撤销的操作"
            }));
        }
        ops.sort_by_key(|o| std::cmp::Reverse(o.request_id));
        let mut body = start.body.clone();
        for k in [
            "message",
            "action",
            "settings",
            "plan",
            "preview_run",
            "depth",
        ] {
            body.as_object_mut().map(|o| o.shift_remove(k));
        }
        body["kind"] = json!(RunKind::Undo);
        body["undo_of_run"] = json!(start.id);
        let run_id = self.append(NewRecord::new(RecordType::RunStart, body).parent(parent))?;
        let mut result = ExecutionResult {
            run_id,
            done: vec![],
            skipped: vec![],
            removed_dirs: vec![],
            // 现在装着的可能是卸载后重新装的
            enabled: self.is_enabled(&app) && !self.is_gone(&app, start.id)?,
        };
        for o in ops {
            match self.undo_one(run_id, o) {
                Ok((s, reply)) => {
                    result.done.push(s);
                    let r: Option<FsRestoreReply> = serde_json::from_value(reply).ok();
                    for p in r.into_iter().flat_map(|r| r.skipped) {
                        result.skipped.push(ItemProblem {
                            summary: p.path,
                            reason: p.reason,
                        });
                    }
                }
                Err(e) => result.skipped.push(ItemProblem {
                    summary: o.summary.clone(),
                    reason: e.message,
                }),
            }
        }
        // 这次运行自动新建、现在已空的目录
        let mut removed = vec![];
        if !result.done.is_empty() {
            let fs = &self.files;
            let dirs: Vec<String> = all
                .iter()
                .filter(|o| o.changes() && ["fs.move", COPY].contains(&&*o.capability))
                .filter_map(|o| o.reply.as_ref()?["created_dirs"].as_array())
                .flatten()
                .filter_map(|d| d.as_str().map(str::to_string))
                .collect();
            removed = fs.remove_empty_dirs(&dirs);
            result.removed_dirs = removed.iter().map(|d| fs.shown(d)).collect();
        }
        let summary = json!({"removed_dirs": removed});
        let body = json!({"status": "succeeded", "result": null, "details": summary});
        self.append(
            NewRecord::new(RecordType::RunEnd, body)
                .run(run_id)
                .parent(run_id),
        )?;
        Ok(result)
    }

    pub(crate) fn undo_one(&self, run_id: i64, o: &Operation) -> RequestResult<(String, Value)> {
        let spec = capability::find(&o.capability).ok_or(RequestError::failed("没有这种能力"))?;
        let actor = self
            .builtin(spec.actor)
            .ok_or(RequestError::failed("没有这个 actor"))?;
        let body = json!({
            "app_id": o.app_id,
            "actor_id": actor.id(),
            "capability": o.capability,
            "args": self
                .store
                .record(o.request_id)
                .ok()
                .flatten()
                .and_then(|r| self.store.resolve(&r, "/args").ok()),
            "undo_of": o.request_id,
        });
        let id = self
            .append(
                NewRecord::new(RecordType::Request, body)
                    .run(run_id)
                    .parent(o.request_id),
            )
            .map_err(RequestError::failed)?;
        // 记下请求之后再看：在这之后才清除的，写数据时会发现
        let cleared = o.capability == STATE_SET
            && self
                .store
                .tx(|tx| is_cleared(tx, &o.app_id, o.request_id))
                .map_err(RequestError::failed)?;
        let approve = |_: Preview| Ok(());
        let cx = Cx {
            chat: None,
            core: self,
            app_id: &o.app_id,
            app: None,
            request_id: id,
            depth: 0,
            overlay: None,
            approve: &approve,
            cancelled: &|| None,
            model_time: Duration::ZERO,
            file_bytes: &AtomicU64::new(0),
            run_id: 0,
            files: &Arc::default(),
            in_run: None,
            sending: None,
            read: &OnceLock::new(),
            picked: None,
            tapped: false,
            session: None,
            record_data: &|_| Ok(()),
        };
        let r = self
            .store
            .record(o.start.unwrap_or_default())
            .map_err(RequestError::failed)
            .and_then(|r| match cleared {
                true => Err(RequestError::failed("它保存的数据已经清除，不能再撤销")),
                false => Ok(r),
            })
            .and_then(|r| r.ok_or(RequestError::failed("没有“开始”记录")))
            .and_then(|r| self.store.resolve(&r, "/data"))
            .map_err(|e| {
                let m = format!("撤销所需的信息读不出，不能撤销：{}", e.message);
                RequestError::new(e.code, m)
            })
            .and_then(|data| actor.preview_undo(&cx, &o.capability, &data))
            .and_then(|p| {
                let d = Decision::new(true, BasisKind::UserCommand, None, "用户要求撤销");
                self.record_decision(run_id, id, &d, &p)?;
                self.record_start(run_id, id, &o.capability, &p)?;
                let v = actor.execute_undo(&cx, &o.capability, &p)?;
                self.fault_point("after_undo");
                Ok((p.summary, v))
            });
        let reply = match &r {
            Ok((_, v)) => Reply::Ok(v.clone()),
            Err(e) => Reply::Error(e.clone()),
        };
        self.append(
            NewRecord::new(RecordType::Reply, json!({"reply": reply}))
                .run(run_id)
                .request(id),
        )
        .map_err(RequestError::failed)?;
        r
    }

    pub(crate) fn app_info(&self, a: AppRow) -> CommandResult<AppInfo> {
        let config = a.pending.as_ref().map(|p| &p.config).or(a.active.as_ref());
        let manifest =
            |c: Option<&Config>| Some(self.package(&a.app, c?.version).ok()??.0.manifest);
        let (icon, color) = manifest(config).map_or_else(|| look(&a.app, None, None), |m| m.look());
        let (name, description) =
            manifest(config).map_or((a.app.clone(), String::new()), |m| (m.name, m.description));
        let used = a.active.as_ref().or(config);
        let (when, triggers, ui) = manifest(used).map_or((vec![], vec![], None), |m| {
            let when = used.map(|c| trigger_texts(&m, Some(&c.settings)));
            let mut on = m.triggers;
            on.retain(|t| used.is_some_and(|c| t.is_on(&c.settings)));
            (when.unwrap_or_default(), on, m.ui)
        });
        let asks_models = manifest(config).is_some_and(|m| !m.llm_uses.is_empty());
        let next_run = match a.enabled && a.paused.is_none() {
            true => self.next_run(&a.app, &triggers)?,
            false => None,
        };
        let reminders = match self.reminders(&a.app)? {
            None => None,
            Some((count, next, title)) => Some(Reminders {
                count,
                next,
                title,
                silent: self.reminders_silent(&a.app)?,
                dropped_by_pending: (manifest(a.pending.as_ref().map(|p| &p.config)))
                    .is_some_and(|m| !m.permissions.contains_key(REMIND)),
            }),
        };
        let watch_problem = match a.enabled && a.paused.is_none() {
            true => self.watch_problem(&a.app),
            false => None,
        };
        let next_step = match &a.pending {
            None => None,
            Some(p) => {
                let r = self
                    .review(&a.app, &p.config, p.confirmed.as_deref())
                    .map_err(invalid)?;
                let planned: Option<String> = self.store.tx(|tx| {
                    tx.query_row(
                        "SELECT body FROM plans WHERE app = ?1 AND status = 'ready' ORDER BY id DESC",
                        [&a.app],
                        |r| r.get(0),
                    )
                    .optional()
                })?;
                let planned = planned
                    .and_then(|t| serde_json::from_str::<Plan>(&t).ok())
                    .is_some_and(|x| x.config == p.config);
                let one_step = manifest(Some(&p.config)).filter(|_| r.one_step.is_some());
                Some(if !r.missing_settings.is_empty() {
                    NextStep::FillSettings
                } else if lacking(&r.needs).is_some() && r.together.is_none() {
                    NextStep::ChooseProvider
                } else if let Some(m) = one_step {
                    match self.lacks_model(&m)? {
                        true => NextStep::AddModel,
                        false => NextStep::AgreeAndEnable,
                    }
                } else if r.needs_confirmation || r.together.is_some() {
                    NextStep::ConfirmPermissions
                } else if planned {
                    NextStep::ConfirmPlan
                } else {
                    NextStep::Preview
                })
            }
        };
        let bundled_update = self.bundled_update(&a)?;
        let (glance, glance_stale) = self.glance(&a, ui.is_some() && a.active.is_some())?;
        Ok(AppInfo {
            name,
            description,
            icon,
            color,
            triggers: when,
            next_run,
            reminders,
            watch_problem,
            ui: ui.is_some(),
            receives: ui.map(|u| u.receives).unwrap_or_default(),
            glance,
            glance_stale,
            status: if a.active.is_none() {
                AppStatus::NotEnabledYet
            } else if a.paused.is_some() {
                AppStatus::Paused
            } else if a.enabled {
                AppStatus::Enabled
            } else {
                AppStatus::Disabled
            },
            paused_reason: a.paused,
            active: a.active,
            pending: a.pending.map(|p| p.config),
            failures: a.failures,
            last_error: a.last_error,
            last_failure: match a.last_failed_run {
                Some(run) if a.failures > 0 => self.failure_of_run(run)?,
                _ => None,
            },
            last_failed_run: a.last_failed_run,
            next_step,
            relied_on_by: self.relying_on(&a.app, &self.selections()?, None)?,
            asks_models,
            records_input: self.records_input(Some(&a.app))?,
            from_file: self.came_from_file(&a.app)?,
            bundled_update,
            app: a.app,
        })
    }

    fn versions(&self, app: &str) -> CommandResult<Vec<VersionInfo>> {
        let a = self.known(app)?;
        let rows: Vec<(u32, i64, String)> = self.store.tx(|tx| {
            tx.prepare(
                "SELECT version, time, package FROM versions WHERE app = ?1 ORDER BY version DESC",
            )?
            .query_map([app], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
        })?;
        rows.into_iter()
            .map(|(version, installed_at, package)| {
                let p: Package = json_column(&package)?;
                Ok(VersionInfo {
                    version,
                    installed_at,
                    active: a.active.as_ref().is_some_and(|c| c.version == version),
                    pending: a
                        .pending
                        .as_ref()
                        .is_some_and(|c| c.config.version == version),
                    wish: self.wish_of(app, version)?,
                    manifest: p.manifest,
                })
            })
            .collect()
    }

    /// 换回这个版本要用的配置，和不能马上生效的原因。`rollback` 和 `check_rollback` 都照它。
    fn rollback_to(&self, app: &str, version: u32) -> CommandResult<(Config, Option<String>)> {
        let a = self.known(app)?;
        // 一个都没启用过时，设置在待启用的那里；换回去的照样只是待启用
        let from = match (&a.active, &a.pending) {
            (Some(c), _) => c,
            (None, Some(p)) if p.config.version == version => {
                return Err(not_ready("待启用的就是这个版本"));
            }
            (None, Some(p)) => &p.config,
            (None, None) => return Err(not_ready("没有可用的版本，请重新安装")),
        };
        let (p, _) = self
            .package(app, version)?
            .ok_or(not_found(format!("没有版本 {version}")))?;
        let config = Config {
            version,
            settings: self.carried(&p.manifest, Some(from))?,
        };
        if a.active.as_ref() == Some(&config) {
            return Err(not_ready("正在用的就是这个版本"));
        }
        let review = self.review(app, &config, None).map_err(invalid)?;
        // 只有确实启用过的版本才能跳过预演
        let used: bool = self.store.tx(|tx| {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM used_versions WHERE app = ?1 AND version = ?2)",
                params![app, version],
                |r| r.get(0),
            )
        })?;
        let ready = review.missing_settings.is_empty()
            && lacking(&review.needs).is_none()
            && !review.needs.iter().any(|n| n.will_choose);
        let why = if a.active.is_none() || !used {
            Some("这个版本没有启用过，要像新版本一样确认")
        } else if review.needs_confirmation {
            Some("它的权限和正在用的不同，要重新确认")
        } else if !ready {
            Some("有的设置要重新填，或要另选由谁来做")
        } else if !a.enabled {
            Some("应用现在停用着，要确认后才启用")
        } else {
            None
        };
        Ok((config, why.map(String::from)))
    }

    fn rollback(&self, app: &str, version: u32) -> CommandResult<()> {
        let (config, why) = self.rollback_to(app, version)?;
        if why.is_none() {
            let loaded = self.load(app, &config).map_err(invalid)?;
            self.activate(app, &loaded, None, |_| Ok(()))?;
            return Ok(());
        }
        self.update_app(app, |_, a| {
            a.pending = Some(Pending {
                config,
                confirmed: None,
                sends: vec![],
            });
            Ok(())
        })?;
        Ok(())
    }

    fn check_rollback(&self, app: &str, version: u32) -> CommandResult<RollbackCheck> {
        let (_, why) = self.rollback_to(app, version)?;
        let now = self.known(app)?.active.map(|c| c.version);
        let (data, newer) = self.store.tx(|tx| {
            tx.query_row(
                "SELECT COUNT(*), COUNT(*) FILTER (WHERE time >= (SELECT time FROM versions
                   WHERE app = ?1 AND version = ?2)) FROM app_data WHERE app = ?1",
                params![app, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })?;
        Ok(RollbackCheck {
            version,
            at_once: why.is_none(),
            why,
            data,
            newer,
        })
    }

    fn problems(&self) -> CommandResult<Vec<Problem>> {
        let mut out = vec![];
        if let Some(why) = self.helping_problem()? {
            out.push(Problem {
                kind: ProblemKind::Stuck,
                app: None,
                text: format!("别的设备现在不能经这一台连接：{why}"),
                run_id: None,
                failure: None,
            });
        }
        for a in self.apps()? {
            let mut moved = vec![];
            for c in (a.active.iter()).chain(a.pending.as_ref().map(|p| &p.config)) {
                if let Some((p, _)) = self.package(&a.app, c.version)? {
                    moved.extend(p.manifest.moved_folders(&c.settings, self.home()));
                }
            }
            moved.sort();
            moved.dedup();
            // 换了位置的文件夹自然也看不了，只说一次
            if moved.is_empty()
                && self.runs(&a)
                && let Some(text) = self.watch_problem(&a.app)
            {
                out.push(Problem {
                    kind: ProblemKind::Stuck,
                    app: Some(a.app.clone()),
                    text,
                    run_id: None,
                    failure: None,
                });
            }
            out.extend(moved.into_iter().map(|(folder, now)| Problem {
                kind: ProblemKind::Stuck,
                app: Some(a.app.clone()),
                text: moved_text(&folder, &now),
                run_id: None,
                failure: None,
            }));
            if let Some(r) = &a.paused {
                out.push(Problem {
                    kind: ProblemKind::Stuck,
                    app: Some(a.app.clone()),
                    text: format!("已暂停：{r}"),
                    run_id: None,
                    failure: None,
                });
            }
            if self.runs(&a)
                && let Some(loaded) = self.load_enabled(&a.app)
                && let Some(text) = lacking(&self.needs(&loaded, false)?)
            {
                out.push(Problem {
                    kind: ProblemKind::Stuck,
                    app: Some(a.app.clone()),
                    text,
                    run_id: None,
                    failure: None,
                });
            }
            if a.failures > 0 {
                let e = a.last_error.as_deref().unwrap_or_default();
                let e = e.lines().next().unwrap_or_default();
                out.push(Problem {
                    kind: ProblemKind::Failing,
                    app: Some(a.app.clone()),
                    text: format!("连续失败 {} 次，最近一次：{e}", a.failures),
                    run_id: a.last_failed_run,
                    failure: match a.last_failed_run {
                        Some(run) => self.failure_of_run(run)?,
                        None => None,
                    },
                });
            }
        }
        for (app, n) in self.unanswered_count()? {
            out.push(Problem {
                kind: ProblemKind::Unanswered,
                app: Some(app),
                text: format!("有 {n} 个请求没等到你答复，可以在“待批准”里答复，让它重新运行一次"),
                run_id: None,
                failure: None,
            });
        }
        let week = self.now() - 7 * 86_400_000;
        for r in self.store.records(
            &format!(
                "type = 'reconcile' AND time >= ?1 AND {} = 'unknown' ORDER BY id",
                field("records", "$.status")
            ),
            [week],
        )? {
            let Some(run) = r.run_id else { continue };
            for o in self.operations(run)? {
                if Some(o.request_id) == r.request_id && o.status == OperationStatus::Unknown {
                    out.push(Problem {
                        kind: ProblemKind::Unknown,
                        app: Some(o.app_id),
                        text: format!("核对不出是否已执行：{}", o.summary),
                        run_id: Some(run),
                        failure: None,
                    });
                }
            }
        }
        // 同一种里保持原来的顺序
        out.sort_by_key(|p| p.kind);
        Ok(out)
    }
}

/// 用户看过、同意启用时记下的；之后变了就不启用。
struct Seen {
    /// 被停用过几次
    stops: u64,
    /// 应用包
    package: Option<String>,
}

/// 装上一个版本。
pub(crate) fn add_version(tx: &Transaction, p: &Package, code: &str, now: i64) -> DbResult<()> {
    let m = &p.manifest;
    tx.execute(
        "INSERT INTO versions(app, version, time, package, code) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![m.id, m.version, now, to_value(p).to_string(), code],
    )?;
    Ok(())
}

/// 一步启用的记录，写明同意了什么。
pub(crate) fn agreed_body(a: &LoadedApp, review: &PermissionReview) -> Value {
    let mut body = Core::start_body(a, RunKind::Enable);
    body["agreed"] = json!({"permissions": review.permissions, "risks": review.risks});
    let chosen = chosen_lines(review);
    if !chosen.is_empty() {
        body["agreed"]["switches"] = json!(chosen);
    }
    body
}

/// 记下一步启用；`put_back`：放回应用文件带来的数据。
pub(crate) fn record_enabled(
    tx: &Transaction,
    app: &str,
    mut body: Value,
    now: i64,
    parent: i64,
) -> DbResult<i64> {
    if let Some(d) = put_back(tx, app, now)? {
        body["brought"] = to_value(&d);
    }
    let start = NewRecord::new(RecordType::RunStart, body).parent(parent);
    let id = append(tx, now, start)?;
    append(tx, now, end_record(id, &Ok(Value::Null), String::new()))?;
    Ok(id)
}

fn together() -> CommandError {
    not_ready("这个应用只有界面，不用分步确认和预演：权限和打开时的样子一起看，看过后一步启用")
}

/// 要请求的能力还差什么。
fn lacking(needs: &[Need]) -> Option<String> {
    let all: Vec<_> = needs.iter().filter_map(|n| n.problem.clone()).collect();
    (!all.is_empty()).then(|| all.join("；"))
}

pub(crate) fn missing(settings: &[String]) -> CommandError {
    not_ready(format!("先填必填的设置：{}", settings.join("、")))
}
