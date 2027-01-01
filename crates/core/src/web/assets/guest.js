// 从别的设备来看、来操作这一台时（docs/design/devices.md 的“打开另一台的页面”）：它不能做的不给按钮，说明到哪里做，
// 不让人点了才知道不行。这里只管显示，能不能做由核心每次现查。
//
// 界面里写 `needs: "用户命令"`（dom.js 的 `h`），或先问 `may("用户命令")`。两份单子和 devices.rs 的 `need`
// 一样，哪些地方要写，都有测试（crates/core/src/tests/devices.rs）。

/** 只能操作、不能替它批准的，不能做。 */
const APPROVE = new Set(`
  answer fill_optional rerun dismiss accept_wish_notice
  update_bundled mute_bundled inspect_app_file import_app confirm_permissions preview confirm_plan agree_and_enable
  enable_together discard_pending enable disable rollback check_rollback check_uninstall uninstall
  set_permission set_through set_optional check_provider choose_provider add_rule remove_rule ask_instead end_whole_run
  set_settings folders
  set_secret remove_secret set_model_service remove_model_service set_model_price set_model_config
  remove_model_config set_model_use llm_config set_llm_config list_models try_model
  set_mail_account remove_mail_account try_mail_account mail_folders set_mail_sensitive
  trial_info trial_progress run_trial use_trial cancel_trials
  export_app share_app records
  clear_app_data remove_app_data check_delete_contents delete_contents delete_upgrade_backup set_content_retention
  set_record_input check_updates set_daily_updates devices
  ports add_port change_port remove_port revoke_port open_port close_port
`.trim().split(/\s+/));

/** 给了什么权限都不能从别的设备做。 */
const NEVER = new Set(`
  install check find_contracts types start_agent agent_request end_agent agent_workdirs
  rename_device set_device_rights remove_device name_this_device set_linking set_identity
  start_pairing join_device pairing accept_pairing stop_pairing accept_introduced decline_introduced
  giving give_secrets stop_giving take_secrets decline_secrets forget_given help_others stop_helping helping_now
  delete_history unlock_secrets move_secrets
`.trim().split(/\s+/));

/** 给了那台设备什么：operate 或 approve。就在这一台上打开的没有。 */
let rights;
/** 从别的设备来看的。 */
export const guest = () => rights !== undefined;

/** 每次问到状态时告诉它。返回能做的变了没有。 */
export function meet(status) {
  const before = rights;
  rights = status.guest?.rights;
  return rights !== before;
}

/** 这条用户命令，现在看着的人能不能做。 */
export const may = (command) => !guest() || (!NEVER.has(command) && (rights === "approve" || !APPROVE.has(command)));
/** 一样都不能做时写在那里的话：`what` 是“批准”“改”“删”。 */
export const onlyThere = (what) => `要到那台设备上${what}`;
