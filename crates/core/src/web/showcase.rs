//! 展示页（`tests/ui/showcase.py`）的示意数据和真正的类型一致：字段多了、少了都不通过。
//! 写法见 `tests/ui/showcase/states/README.md`；`tests/ui/showcase/data.js` 里有同样的读法。

use std::{collections::BTreeMap, path::PathBuf};

use serde_json::{Map, Value, json};

use super::{CHARACTERS, NAMES};
use crate::{
    capability,
    command::{CommandErrorCode, Response},
    qr::Qr,
    timeline::{Operation, OperationStatus},
};

type Object = Map<String, Value>;

/// 和 `page.js` 里固定的时间相同：2026-12-27 14:30（北京时间）。
const NOW: i64 = 1_798_353_000_000;

/// 这个命令的回复是 `Response` 的哪一种。
fn result_of(command: &str) -> Option<&'static str> {
    Some(match command {
        "apps" => "apps",
        "home" | "opened" => "home",
        "confirm_permissions" | "set_settings" | "enable" | "disable" | "rollback" => "app",
        "install_sample" | "update_bundled" => "installed",
        "bundled_app" => "bundled_app",
        "enable_together" => "enabled_together",
        "permissions" | "set_permission" | "set_optional" => "permissions",
        "contract" => "contract",
        "providers" => "providers",
        "check_provider" => "provider_check",
        "settings" => "settings",
        "versions" => "versions",
        "folders" => "folders",
        "check_uninstall" => "uninstall_check",
        "uninstall" => "uninstalled",
        "uninstalled_apps" => "uninstalled_apps",
        "app_data" => "app_data",
        "clear_app_data" | "remove_app_data" => "app_data_cleared",
        "app_data_list" => "app_data_list",
        "app_data_value" => "app_data_value",
        "export_app" | "share_app" => "app_file",
        "inspect_app_file" => "app_file_info",
        "import_app" => "imported",
        "package" => "package",
        "preview" => "plan",
        "confirm_plan" | "agree_and_enable" | "undo_run" | "undo_request" => "executed",
        "app_view" => "app_view",
        "app_picture" => "app_picture",
        "app_canvas" => "app_canvas",
        "chat_progress" => "chat_progress",
        "stop_chat" | "stop_files" => "done",
        "file_progress" => "file_progress",
        "glance" => "glance",
        "trigger" | "app_act" | "rerun" => "triggered",
        "timeline" => "timeline",
        "run" => "run",
        "rules" => "rules",
        "add_rule" => "rule_added",
        "approvals" | "fill_optional" => "approvals",
        "unanswered" => "unanswered",
        "problems" => "problems",
        "models" => "models",
        "model_usage" => "model_usage",
        "model_calls" => "model_calls",
        "set_model_service" => "model_service",
        "set_model_config" => "model_config",
        "list_models" => "model_list",
        "try_model" => "model_tried",
        "trial_info" | "use_trial" => "trial_info",
        "run_trial" => "trial",
        "cancel_trials" => "trials_cancelled",
        "secrets" => "secrets",
        "set_secret" => "secret",
        "secret_store" | "unlock_secrets" | "move_secrets" => "secret_store",
        "mail_accounts" => "mail_accounts",
        "set_mail_account" | "try_mail_account" => "mail_account",
        "mail_folders" => "mail_folders",
        "llm_config" => "llm_config",
        "wish_notice" => "wish_notice",
        "check_fix" => "fix_check",
        "version_changes" => "version_changes",
        "fix" | "wish" | "reply_wish" | "more_for_wish" | "cancel_wish" | "wish_status" => "wish",
        "wishes" => "wishes",
        "say_next" | "unsay_next" | "wish_talk" => "wish_talk",
        "look_changes" => "look_changes",
        "check_rollback" => "rollback_check",
        "wish_progress" => "wish_progress",
        "explain_progress" => "explain_progress",
        "trial_progress" => "trial_progress",
        "wish_calls" => "wish_calls",
        "explanations" => "explanations",
        "explain" => "explanation",
        "explanation_call" => "wish_calls",
        "storage" | "set_content_retention" => "storage",
        "data_place" => "data_place",
        "about" | "check_updates" | "set_daily_updates" => "about",
        "licenses" => "licenses",
        "auto_allowed" => "auto_allowed",
        "check_delete_contents" => "contents_to_delete",
        "delete_contents" => "contents_deleted",
        "delete_history" => "history_deleted",
        "records" => "records",
        "look" | "use_look" | "keep_look" | "back_look" | "reset_look" => "look",
        "preview_look" => "look_preview",
        "wish_look" => "look_wish",
        "set_app_look" | "pin_apps" => "look_now",
        "devices" | "rename_device" | "set_device_rights" | "remove_device"
        | "name_this_device" | "set_linking" | "set_identity" | "join_device"
        | "accept_pairing" | "accept_introduced" | "decline_introduced" => "devices",
        "giving" | "give_secrets" | "stop_giving" | "decline_secrets" | "forget_given" => "giving",
        "take_secrets" => "taken",
        "ports" | "add_port" | "change_port" | "remove_port" | "revoke_port" | "open_port"
        | "close_port" => "ports",
        "help_others" | "stop_helping" | "helping_now" => "helping",
        "pairing" | "start_pairing" | "stop_pairing" => "pairing",
        "discard_pending"
        | "set_through"
        | "choose_provider"
        | "remove_rule"
        | "ask_instead"
        | "end_whole_run"
        | "answer"
        | "dismiss"
        | "set_llm_config"
        | "accept_wish_notice"
        | "remove_secret"
        | "remove_mail_account"
        | "remove_model_service"
        | "remove_model_config"
        | "set_model_use"
        | "set_model_price"
        | "set_record_input"
        | "delete_upgrade_backup"
        | "cancel_look_wish"
        | "mute_bundled" => "done",
        _ => return None,
    })
}

fn time(s: &str) -> Option<i64> {
    let s = s.strip_prefix('@')?;
    let unit = match s.chars().last()? {
        's' => 1_000,
        'm' => 60_000,
        'h' => 3_600_000,
        'd' => 86_400_000,
        _ => return None,
    };
    Some(NOW + s[..s.len() - 1].parse::<i64>().ok()? * unit)
}

/// 换掉 `$like` 和 `@时间`。
fn resolve(v: &Value, templates: &Object) -> Result<Value, String> {
    Ok(match v {
        Value::Array(a) => (a.iter().map(|x| resolve(x, templates))).collect::<Result<_, _>>()?,
        Value::String(s) => time(s).map_or_else(|| v.clone(), |t| json!(t)),
        Value::Object(o) => {
            let mut out = match o.get("$like") {
                Some(name) => {
                    let name = name.as_str().unwrap_or_default();
                    let t = templates.get(name).ok_or(format!("没有模板 {name}"))?;
                    let t = resolve(t, templates)?;
                    t.as_object().cloned().ok_or("模板不是对象")?
                }
                None => Object::new(),
            };
            for (k, x) in o.iter().filter(|(k, _)| *k != "$like") {
                out.insert(k.clone(), resolve(x, templates)?);
            }
            out.into()
        }
        _ => v.clone(),
    })
}

/// 第一处不同；数字只比大小，不管写成 1 还是 1.0。
fn difference(at: &str, want: &Value, have: &Value) -> Option<String> {
    match (want, have) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).collect();
            keys.into_iter().find_map(|k| match (a.get(k), b.get(k)) {
                (Some(x), Some(y)) => difference(&format!("{at}/{k}"), x, y),
                (Some(_), None) => Some(format!("{at} 少了 {k}")),
                _ => Some(format!("{at} 多了 {k}")),
            })
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => (a.iter().zip(b))
            .enumerate()
            .find_map(|(i, (x, y))| difference(&format!("{at}/{i}"), x, y)),
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => None,
        _ if want == have => None,
        _ => Some(format!("{at} 应当写成 {want}，不是 {have}")),
    }
}

/// 参数和回复里由能力决定的部分，`Operation` 的类型管不到。
fn check_operation(o: &Operation) -> Vec<String> {
    if o.erased || o.args.is_null() || o.status == OperationStatus::Denied {
        return vec![];
    }
    // 没有记录输入的，账本里只有大小和校验和
    if o.input_recorded == Some(false) {
        let reply = o
            .reply
            .as_ref()
            .map(|r| capability::check_reply(&o.capability, r));
        return (reply.into_iter().filter_map(Result::err))
            .map(|e| e.message)
            .collect();
    }
    let mut reply =
        (o.status == OperationStatus::Succeeded && o.omitted.is_empty() && o.purged.is_empty())
            .then_some(o.reply.clone())
            .flatten();
    // 账本里另加的，应用拿到的回复里没有
    if capability::SAVES.contains(&&*o.capability)
        && let Some(Value::Object(r)) = &mut reply
    {
        r.remove("diff");
    }
    capability::format_problems(&o.capability, &o.args, reply.as_ref())
}

/// 二维码的格子要是核心编的，截图才真的扫得出。
fn check_codes(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a.iter().flat_map(check_codes).collect(),
        Value::Object(o) => {
            let mut out: Vec<_> = o.values().flat_map(check_codes).collect();
            if o.get("type").is_some_and(|t| t == "qr") {
                let want = json!(Qr::new(o["text"].as_str().unwrap_or_default()).ok());
                if o.get("code") != Some(&want) {
                    out.push(format!("{} 的 code 应当是 {want}", o["text"]));
                }
            }
            out
        }
        _ => vec![],
    }
}

fn check(command: &str, data: &Value) -> Result<(), String> {
    if data == "$pending" {
        return Ok(());
    }
    if let Some(code) = data.get("$error") {
        let known = serde_json::from_value::<CommandErrorCode>(code.clone()).is_ok();
        // 后两种是前端自己的
        if !(known || code == "offline" || code == "logged-out")
            || !data["message"].is_string()
            || data.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err("$error 要写认识的代号，再写 message".into());
        }
        return Ok(());
    }
    match command {
        "last_record" => return data.as_i64().map(|_| ()).ok_or("要写一个整数".into()),
        // 从别的设备打开的，`Web::status` 里拼出来的
        "guest" => {
            let rights = ["operate", "approve"].map(|r| json!({"rights": r, "pages": "0"}));
            return rights
                .contains(data)
                .then_some(())
                .ok_or("写 {\"rights\": \"operate\" 或 \"approve\", \"pages\": \"0\"}".into());
        }
        // 有几台介绍来的等用户同意，也是
        "introduced" => return data.as_u64().map(|_| ()).ok_or("写一个数".into()),
        // 几台要给这一台密钥，几条要换掉，也是
        "giving_count" => {
            let ok = ["waiting", "lost"].iter().all(|k| data[k].is_u64());
            return ok
                .then_some(())
                .ok_or("写 {\"waiting\": 1, \"lost\": 0}".into());
        }
        // 别的自己的设备上等着批准的，`Web::status` 里拼出来的
        "elsewhere" => {
            let r: Vec<crate::linking::Elsewhere> =
                serde_json::from_value(data.clone()).map_err(|e| e.to_string())?;
            let d = difference("", &serde_json::to_value(&r).unwrap(), data);
            return d.map_or(Ok(()), Err);
        }
        // 打开别的设备时，外面那一页问的
        "there_look" => {
            let r: super::there::Look =
                serde_json::from_value(data.clone()).map_err(|e| e.to_string())?;
            let d = difference("", &serde_json::to_value(&r).unwrap(), data);
            return d.map_or(Ok(()), Err);
        }
        "there_open" => return data.as_str().map(|_| ()).ok_or("要写一个状态的编号".into()),
        // 安卓版的外壳给的，见 `android/` 里的 Shell.kt
        "phone_received" | "phone_photo" | "phone_photo-back" => return Ok(()),
        // 安装包里的许可证清单，一行一项；没写就是自己编译的
        "third_party" => return Ok(()),
        // 平时用真的（tests/sample_looks.rs），只有画不出来时才准备
        "sample_looks" => return Err("只能写 $error".into()),
        "phone_browse" => return Ok(()),
        // `desktop_window`：在桌面版的窗口里
        "desktop_window" | "phone_ask" | "phone_explained" | "phone_keep" | "phone_restart"
        | "phone_bars" | "phone_back" | "phone_feel" | "phone_ready" => {
            return data
                .is_null()
                .then_some(())
                .ok_or("没有内容，写 null".into());
        }
        "phone_status" => {
            let ok = data.as_object().is_some_and(|o| {
                let mut keys: Vec<_> = o.keys().map(String::as_str).collect();
                keys.sort();
                keys == [
                    "battery",
                    "exact",
                    "explained",
                    "failure",
                    "files",
                    "keep",
                    "local",
                    "maker",
                    "notifications",
                    "stopped",
                ] && o.iter().all(|(k, v)| match k.as_str() {
                    "maker" => v.is_string(),
                    "failure" => v.is_null() || v.is_string(),
                    _ => v.is_boolean(),
                })
            });
            return ok
                .then_some(())
                .ok_or("手机的状态有 maker、failure 和八个是否".into());
        }
        // 见 `Update.kt` 的 `said`
        "phone_update" => {
            let ok = data.as_object().is_some_and(|o| {
                let text = |k| o.get(k).is_some_and(|v| v.is_string());
                let number = |k| o.get(k).is_some_and(|v| v.is_u64());
                o.len() == 5
                    && ["state", "name", "why"].into_iter().all(text)
                    && ["got", "total"].into_iter().all(number)
            });
            return ok
                .then_some(())
                .ok_or("要有 state、name、why、got、total".into());
        }
        // 没有就是空的
        "phone_wallpaper" => {
            let ok = data.as_object().is_some_and(|o| {
                o.iter()
                    .all(|(k, v)| k == "color" && v.as_str().is_some_and(|c| c.starts_with('#')))
            });
            return ok.then_some(()).ok_or("壁纸的颜色只有 color".into());
        }
        // `Web::status` 里拼出来的
        "samples" => {
            let ok = data.as_array().is_some_and(|a| {
                a.iter().all(|s| {
                    let mut keys: Vec<_> = s.as_object().into_iter().flat_map(Map::keys).collect();
                    keys.sort();
                    keys == [
                        "color",
                        "description",
                        "helper",
                        "icon",
                        "id",
                        "name",
                        "shelf",
                        "usual",
                    ]
                })
            });
            return ok
                .then_some(())
                .ok_or("每个样例的字段见 bundled.rs 的 Sample".into());
        }
        _ => {}
    }
    let result =
        result_of(command).ok_or("不认识这个命令；新加的写进 web/showcase.rs 的 result_of")?;
    let have = match result {
        "done" => json!({"result": result}),
        _ => json!({"result": result, "data": data}),
    };
    if result == "done" && !data.is_null() {
        return Err("这个命令没有内容，写 null".into());
    }
    let r: Response = serde_json::from_value(have.clone()).map_err(|e| e.to_string())?;
    if let Some(d) = difference("", &serde_json::to_value(&r).unwrap(), &have) {
        return Err(d);
    }
    let problems: Vec<String> = match &r {
        Response::Run(d) | Response::Triggered(d) => {
            d.operations.iter().flat_map(check_operation).collect()
        }
        Response::AppView(_) => check_codes(data),
        _ => vec![],
    };
    problems.is_empty().then_some(()).ok_or(problems.join("；"))
}

#[test]
fn showcase_data_matches_the_types() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/showcase");
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    for f in std::fs::read_dir(dir.join("states")).unwrap() {
        let f = f.unwrap().path();
        if f.extension().is_some_and(|e| e == "json") {
            let text = std::fs::read_to_string(&f).unwrap();
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let v = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}：{e}"));
            groups.insert(name, v);
        }
    }
    let mut problems = vec![];
    let mut templates = Object::new();
    for (name, g) in &groups {
        for (k, v) in g["templates"].as_object().into_iter().flatten() {
            if templates.insert(k.clone(), v.clone()).is_some() {
                problems.push(format!("{name}：模板 {k} 重复"));
            }
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut checked = 0;
    let mut look = |at: String, answers: &Value| {
        for (key, data) in answers.as_object().into_iter().flatten() {
            let command = key.split(' ').next().unwrap_or_default();
            checked += 1;
            if let Err(e) = resolve(data, &templates).and_then(|v| check(command, &v)) {
                problems.push(format!("{at} 的 {key}：{e}"));
            }
        }
    };
    for (name, g) in &groups {
        look(name.clone(), &g["answers"]);
        for s in g["states"].as_array().expect(name) {
            let id = s["id"].as_str().expect(name);
            assert!(ids.insert(id), "状态 {id} 重复");
            assert!(
                s["title"].is_string() && s["page"].as_str().is_some_and(|p| p.starts_with("#/")),
                "{id}"
            );
            look(id.into(), &s["answers"]);
            for step in s["steps"].as_array().into_iter().flatten() {
                look(format!("{id} 的 steps"), &step["answers"]);
            }
        }
    }
    assert!(checked > 100, "没有读到示意数据");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// 展示页没有常驻进程可问，用的是一份副本。
#[test]
fn showcase_copies_are_current() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/showcase");
    for (name, now) in [
        ("characters.js", &*CHARACTERS),
        ("capabilities.js", &*NAMES),
    ] {
        let path = dir.join(name);
        if std::env::var_os("UPDATE_GENERATED").is_some() {
            std::fs::write(&path, now).unwrap();
        }
        assert!(
            std::fs::read_to_string(&path).unwrap_or_default() == *now,
            "{} 过期了，运行 UPDATE_GENERATED=1 cargo test -p wishledger-core showcase",
            path.display()
        );
    }
}

/// 展示页用自己的 `api.js`。少了一个名字，用到它的模块就载入不了，所有的状态都打不开。
#[test]
fn showcase_has_the_whole_api() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let exports = |path: &str| -> Vec<String> {
        let text = std::fs::read_to_string(dir.join(path)).unwrap();
        (text.lines().filter_map(|l| l.strip_prefix("export ")))
            .map(|l| {
                let l = l.strip_prefix("async ").unwrap_or(l);
                let name = l.split_once(' ').expect("后面是名字").1;
                name.split(|c: char| !c.is_alphanumeric())
                    .next()
                    .unwrap()
                    .into()
            })
            .collect()
    };
    let have = exports("../../tests/ui/showcase/api.js");
    let want = exports("src/web/assets/api.js");
    assert!(want.len() > 10);
    let lacking: Vec<_> = want.iter().filter(|n| !have.contains(n)).collect();
    assert!(
        lacking.is_empty(),
        "tests/ui/showcase/api.js 里没有：{lacking:?}"
    );
}
