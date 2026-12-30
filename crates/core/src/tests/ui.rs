//! 按条存取的数据（`state.list`）和应用界面。

use std::time::Instant;

use super::*;

#[test]
fn state_list_goes_through_keys_in_order() {
    let e = Env::new();
    // 预演时后面的列出看得到前面的写入
    e.install(package(
        "items",
        1,
        json!({"permissions": {"state": true}}),
        &actor(
            r#"
      const keys = async (a: any) => {
        const r = await state.list(a);
        return r.items.map((i) => `${i.key}=${i.value}`).join() + (r.next ? `>${r.next}` : "");
      };
      if (!(await state.get({ key: "on" })).value) {
        for (const k of ["b/1", "a/3", "a/1", "a/2", "ab", "a/\u{10FFFF}x"]) await state.set({ key: k, value: k.length });
        await state.set({ key: "on", value: 1 });
        await state.set({ key: "a/2", value: null });
        await state.set({ key: "a/3", value: "改" });
        return await keys({ prefix: "a/" });
      }
      return [
        await keys({ prefix: "a/", limit: 1 }),
        await keys({ prefix: "a/", limit: 2, after: "a/1" }),
        await keys({ prefix: "a/", descending: true, after: "a/\u{10FFFF}x" }),
        await keys({}),
        await keys({ prefix: "没有" }),
      ].join(" | ");"#,
        ),
    ));
    e.confirm_permissions("items");
    let plan = e.preview("items");
    let all = "a/1=3,a/3=改,a/\u{10FFFF}x=5";
    assert_eq!(plan.app_says.as_deref(), Some(all));
    e.confirm(plan.id);
    assert_eq!(
        says(&e.trigger("items")),
        format!("a/1=3>a/1 | a/3=改,a/\u{10FFFF}x=5 | a/3=改,a/1=3 | {all},ab=2,b/1=3,on=1 | ")
    );
    // 账本里只有条数和大小，没有内容
    let replies: Vec<Value> = e
        .records(RecordType::Reply)
        .into_iter()
        .map(|r| r.body["reply"]["ok"].clone())
        .filter(|r| !r["count"].is_null())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[1]["count"], 1);
    assert!(!json!(replies).to_string().contains('改'));
}

#[test]
fn state_list_is_limited_in_size_and_to_the_app() {
    let e = Env::new();
    let d = run_code(
        &e,
        json!({}),
        r#"for (let i = 0; i < 5; i++) await state.set({ key: `x/${i}`, value: "长".repeat(100000) });
           const sizes = []; let after;
           for (;;) {
             const r = await state.list({ prefix: "x/", after });
             sizes.push(r.items.length);
             if (!r.next) break;
             after = r.next;
           }
           const bad = [];
           for (const a of [{ limit: 0 }, { limit: 1001 }, { prefix: "a".repeat(201) }]) {
             try { await state.list(a); } catch (e) { bad.push((e as RequestError).code); }
           }
           return sizes.join() + " " + bad.join();"#,
    );
    assert_eq!(
        says(&d),
        "3,2 invalid_args,invalid_args,invalid_args",
        "一次最多 1 MB"
    );
    let d = run_code(
        &e,
        json!({}),
        "return (await state.list({})).items.map((i) => i.key).join();",
    );
    assert_eq!(says(&d), "on");
}

/// 只看值里的文字和数，预演里改过的以改过的为准。
#[test]
fn state_list_finds_words_in_values() {
    let e = Env::new();
    let code = r#"
      const find = async (contains: string, more = {}) => {
        const r = await state.list({ prefix: "a/", contains, ...more });
        return r.items.map((i) => i.key.slice(2)).join("") + (r.next ? ">" : "");
      };
      await state.set({ key: "a/1", value: { title: "Milk 牛奶", cents: 1250 } });
      await state.set({ key: "a/2", value: ["牛肉", { deep: "周五" }] });
      await state.set({ key: "a/3", value: { title: "%_" , done: true } });
      await state.set({ key: "b/1", value: "牛" });
      return [await find("牛"), await find(" 牛  milk "), await find("周五 牛"), await find("125"), await find("title"),
        await find("%"), await find("true"), await find("", { limit: 2 }), await find("牛", { limit: 1, descending: true }), await find("没有")].join();"#;
    let want = "12,1,2,1,,3,,12>,2>,";
    assert_eq!(says(&run_code(&e, json!({}), code)), want);
    e.install(package(
        "items",
        1,
        json!({"permissions": {"state": true}}),
        &actor(code),
    ));
    e.confirm_permissions("items");
    assert_eq!(e.preview("items").app_says.as_deref(), Some(want));
}

// ---------- 应用界面 ----------

use crate::ui::view::{Glance, View};

pub(super) const NOTES: &str = r#"
export async function view(context: Context): Promise<View> {
  const { items } = await state.list({ prefix: "note/" });
  return { type: "column", children: [
    { type: "form", submit: "记下", action: { name: "add" }, fields: [
      { name: "text", label: "写什么", kind: "text", required: true },
      { name: "n", label: "几个", kind: "number", value: "1" },
    ] },
    { type: "list", empty: "还没有", items: items.map((i) => ({ key: i.key, children: [
      { type: "text", text: String(i.value) },
      { type: "button", label: "删除", style: "danger", action: { name: "remove", data: i.key } },
    ] })) },
  ] };
}
export async function act(a: UiAction, context: Context): Promise<string | void> {
  if (a.name === "remove") {
    if ((await state.get({ key: a.data })).value === null) throw new InputError("已经删掉了");
    await state.set({ key: a.data, value: null });
    return;
  }
  if (a.values.text === "坏") throw new Error("出了错");
  const text = a.values.text.trim();
  if (!text) throw new InputError("写点什么");
  if (!(Number(a.values.n) > 0)) throw new InputError("至少 1 个");
  const id = (await random.bytes({ length: 6 })).bytes.join("-");
  await state.set({ key: `note/${id}`, value: text });
  return `记下了 ${text}`;
}"#;

/// 只有界面的应用。
pub(super) fn ui_package(id: &str, permissions: Value, source: &str) -> Package {
    let m = json!({"triggers": [], "ui": {"actor": "main"}, "permissions": permissions});
    package(id, 1, m, source)
}

/// 点过一次之后才照 `body` 画：安装时会自动检查没有数据时画不画得出来。要有权限 state。
fn view_only(body: &str) -> String {
    format!(
        "export async function view(context: Context): Promise<View> {{
           if ((await state.list({{}})).items.length === 0) return {{ type: 'text', text: '空的' }};
           {body} }}
         export async function act(a: UiAction) {{ await state.set({{ key: 'on', value: 1 }}); }}"
    )
}

/// 启用并点一次，让 `view_only` 的界面显示出来。
pub(super) fn show_ui(e: &Env, id: &str, permissions: Value, body: &str) {
    e.enable(ui_package(id, permissions, &view_only(body)));
    act(e, id, "go", Value::Null, json!({})).unwrap();
}

pub(super) fn see(e: &Env, app: &str) -> CommandResult<AppView> {
    let c = Command::AppView {
        app: app.into(),
        preview: false,
        search: None,
    };
    match e.sys().execute(c)? {
        Response::AppView(v) => Ok(*v),
        r => panic!("{r:?}"),
    }
}

/// 首页要的要点，旧了就再算。
pub(super) fn glance(e: &Env, app: &str) -> Option<Glance> {
    match e.run(Command::Glance { app: app.into() }) {
        Response::Glance(g) => g,
        r => panic!("{r:?}"),
    }
}

pub(super) fn act(
    e: &Env,
    app: &str,
    action: &str,
    data: Value,
    values: Value,
) -> CommandResult<RunDetail> {
    act_on(e, app, 1, action, data, values)
}

/// 看到的是 `version` 画的界面。
pub(super) fn act_on(
    e: &Env,
    app: &str,
    version: u32,
    action: &str,
    data: Value,
    values: Value,
) -> CommandResult<RunDetail> {
    let c = Command::AppAct {
        picked: Default::default(),
        app: app.into(),
        version,
        action: action.into(),
        data,
        values: serde_json::from_value(values).unwrap(),
        label: format!("按钮{action}"),
        tap: None,
    };
    match e.sys().execute(c)? {
        Response::Triggered(d) => Ok(*d),
        r => panic!("{r:?}"),
    }
}

fn add(e: &Env, text: &str) -> RunDetail {
    act(
        e,
        "notes",
        "add",
        Value::Null,
        json!({"text": text, "n": "1"}),
    )
    .unwrap()
}

#[test]
fn an_action_is_one_run_and_can_be_undone() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    assert!(e.app("notes").ui);
    let before = e.sys().last_record().unwrap();
    let v = see(&e, "notes").unwrap();
    assert_eq!((v.version, v.enabled), (1, true));
    assert!(v.view.text().contains("还没有"));
    assert_eq!(e.sys().last_record().unwrap(), before, "看界面不记账");

    let d = add(&e, "买牛奶");
    assert_eq!(says(&d), "记下了 买牛奶");
    assert!(matches!(d.entry.kind, EntryKind::Action));
    assert_eq!(d.entry.action.as_deref(), Some("按钮add"));
    assert_eq!(d.cause, "你在它的界面里的操作");
    assert_eq!(d.entry.summary, "更新数据 1 次");
    let v = see(&e, "notes").unwrap();
    assert!(v.view.text().contains("买牛奶"));
    // 填的内容只在事件记录和应用的请求里，命令和运行的记录里没有
    for r in e.records(RecordType::Command) {
        assert!(!r.body.to_string().contains("牛奶"), "{:?}", r.body);
    }
    for r in e.records(RecordType::RunStart) {
        assert!(!r.body.to_string().contains("牛奶"), "{:?}", r.body);
    }

    assert_eq!(e.undo(d.entry.run_id.unwrap()).done.len(), 1);
    assert!(see(&e, "notes").unwrap().view.text().contains("还没有"));

    // 删除，和对已经删掉的再点一次
    add(&e, "一");
    let v = see(&e, "notes").unwrap().view;
    let gone = v.actions()[1].action.clone();
    assert_eq!(gone.name, "remove");
    let d = act(&e, "notes", "remove", gone.data.clone(), json!({})).unwrap();
    // 读到的单条数据只记大小
    let get = d.operations.iter().find(|o| o.capability == "state.get");
    assert_eq!(get.unwrap().reply, Some(json!({"bytes": 5})));
    let d = act(&e, "notes", "remove", gone.data, json!({})).unwrap();
    assert_eq!(d.entry.input_error.as_deref(), Some("已经删掉了"));
}

#[test]
fn wrong_input_and_errors_do_not_pause_or_notify() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    for _ in 0..4 {
        let d = add(&e, " ");
        assert_eq!(d.entry.input_error.as_deref(), Some("写点什么"));
        assert_eq!(d.entry.error, None);
        assert!(d.entry.flags.is_empty(), "填错不算失败");
        let d = add(&e, "坏");
        assert!(d.entry.error.unwrap().contains("出了错"));
        assert!(d.entry.flags.contains(&Flag::Failed));
    }
    let a = e.app("notes");
    assert_eq!((a.failures, a.status), (0, AppStatus::Enabled));
    assert!(e.note_titles().is_empty(), "用户就在看着，不另外通知");
}

/// 连点几百次：不会让应用被暂停，账本也不会很快变大。
#[test]
fn hundreds_of_clicks_do_not_pause_the_app() {
    let e = Env::with(|o| {
        o.limits.runs_per_window = 3;
        o.limits.actions_per_window = 300;
    });
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let start = e.sys().last_record().unwrap();
    for i in 0..300 {
        let d = add(&e, &format!("第 {i} 条"));
        assert_eq!(d.entry.error, None);
        // 每次都是同一种行为，不会都标成第一次出现
        assert_eq!(d.entry.flags.contains(&Flag::FirstSeen), i == 0, "{i}");
    }
    let r = act(
        &e,
        "notes",
        "add",
        Value::Null,
        json!({"text": "多", "n": "1"}),
    )
    .unwrap_err();
    assert_eq!(r.code, CommandErrorCode::NotReady);
    assert!(r.message.contains("操作了 300 次"), "{r}");
    assert_eq!(e.app("notes").status, AppStatus::Enabled);
    assert!(e.sys().last_record().unwrap() - start < 300 * 15);
    let bytes = e.sys().core().store.app_bytes("notes", 0).unwrap();
    assert!(bytes < 300 * 4000, "{bytes}");
    // 列表的回复再长，账本里也只有条数；看几次界面都不变
    see(&e, "notes").unwrap();
    assert_eq!(e.sys().core().store.app_bytes("notes", 0).unwrap(), bytes);
    // 过一会儿又能点
    e.clock.fetch_add(601_000, Ordering::SeqCst);
    add(&e, "好了");
}

#[test]
fn too_much_in_the_ledger_only_refuses_the_click() {
    let e = Env::with(|o| o.limits.app_bytes = 6000);
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let bad = (0..20).find_map(|i| {
        let text = format!("{i}{}", "长".repeat(300));
        act(
            &e,
            "notes",
            "add",
            Value::Null,
            json!({"text": text, "n": "1"}),
        )
        .err()
    });
    assert!(bad.unwrap().message.contains("24 小时内"));
    assert_eq!(e.app("notes").status, AppStatus::Enabled);
    assert!(e.records(RecordType::Pause).is_empty());
}

#[test]
fn drawing_can_only_read_its_own_data() {
    let e = Env::new();
    fs::write(e.dl("a.txt"), "文件").unwrap();
    // 别的应用的数据，和一条密钥
    e.enable(package(
        "other",
        1,
        json!({"permissions": {"state": true}, "provides": {
            "other.read": {"actor": "main", "description": "", "request": {}, "reply": {}}}}),
        &actor("await state.set({ key: 'k', value: '别人的' });"),
    ));
    let Response::Secret(secret) = e.run(Command::SetSecret {
        id: None,
        title: "钥匙".into(),
        send_to: "api.example.com".into(),
        value: Some(serde_json::from_value(json!("sk-top-secret-1")).unwrap()),
        address: false,
    }) else {
        panic!()
    };
    let source = r#"
export async function view(context: Context): Promise<View> {
  const tries: Record<string, () => Promise<unknown>> = {
    set: () => state.set({ key: "a", value: 1 }),
    net: () => net.get({ url: "https://api.example.com/" }),
    notify: () => notify({ title: "t", body: "b" }),
    emit: () => event.emit({ type: "peek.x", payload: 1 }),
    list: () => fs.list({ dir: "~/Downloads" }),
    read: () => request("fs.read", { path: "~/Downloads/a.txt" }),
    other: () => request("other.read", {}),
    random: () => random.bytes({ length: 4 }),
    act: () => request("app_act", {}),
    ui: () => request("ui.action", {}),
    ask: () => request("approval.ask_user", {}),
    bad: () => request("state.get", { key: "" }),
  };
  const out: string[] = [];
  // 安装时的自动检查还没有数据
  if ((await state.list({})).items.length === 0) return { type: "text", text: "空的" };
  for (const k in tries) {
    try { out.push(`${k} 成功 ${JSON.stringify(await tries[k]())}`); }
    catch (e) { out.push(`${k}=${(e as RequestError).code}`); }
  }
  const mine = await state.list({});
  return { type: "text", text: [...out, JSON.stringify(mine), (await state.get({ key: "k" })).value, JSON.stringify(context),
    Object.keys(globalThis).join()].join("\n") };
}
export async function act(a: UiAction) { await state.set({ key: "mine", value: "自己的" }); }"#;
    let p = json!({"state": true, "notify": true, "net.get": ["api.example.com"],
        "event.emit": ["peek.x"], "fs.list": ["~/Downloads"], "other.read": true});
    let mut pkg = ui_package("peek", p, source);
    pkg.manifest.settings = serde_json::from_value(json!({"key": {"title": "密钥", "type": "secret",
        "send_to": "api.example.com", "send_as": {"header": "Authorization", "prefix": "Bearer "}}}))
    .unwrap();
    e.install(pkg);
    e.run(Command::SetSettings {
        app: "peek".into(),
        values: BTreeMap::from([("key".into(), secret.id.clone())]),
    });
    e.finish_pending("peek");
    act(&e, "peek", "go", Value::Null, json!({})).unwrap();
    let before = e.sys().last_record().unwrap();
    let text = see(&e, "peek").unwrap().view.text();
    assert!(!text.contains("成功"), "{text}");
    for k in [
        "set", "net", "notify", "emit", "list", "read", "other", "random", "act", "ui", "ask",
    ] {
        assert!(text.contains(&format!("{k}=denied")), "{k}：{text}");
    }
    assert!(text.contains("bad=invalid_args"), "{text}");
    assert!(text.contains("自己的"));
    assert!(
        !text.contains("别人的") && !text.contains("sk-top-secret"),
        "{text}"
    );
    assert!(text.contains(&secret.id), "设置里只有密钥的名字");
    e.sys().wait_idle();
    assert_eq!(e.sys().last_record().unwrap(), before, "一条记录都没有");
    assert!(e.note_titles().is_empty());

    // 用户的规则和权限在画界面时也有效
    e.run(Command::AddRule {
        rule: serde_json::from_value(
            json!({"outcome": "deny", "app": "peek", "capability": "state.list"}),
        )
        .unwrap(),
    });
    let r = see(&e, "peek").unwrap_err();
    assert!(r.message.contains("没有得到允许：state.list"), "{r}");
    // 没有权限的，安装时的自动检查就发现
    let p = ui_package("plain", json!({}), NOTES);
    let r = e.fail(Command::Install { package: p.into() });
    assert!(r.message.contains("没有得到允许：state.list"), "{r}");
}

/// 画不出来的界面有清楚的错误，不影响别的应用。
#[test]
fn hostile_views_fail_clearly() {
    let e = Env::with(|o| o.limits.view_time = Duration::from_millis(1500));
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let cases = [
        ("while (true) {}", "超过 1.5 秒"),
        ("for (;;) { try { await time.now(); } catch {} }", "超过"),
        ("return await new Promise<View>(() => {});", "永远不会完成"),
        ("throw new Error('我错了');", "我错了"),
        ("return 5 as any;", "不是部件"),
        ("return undefined as any;", "不是部件"),
        ("return { type: 'html', html: '<b>' } as any;", "html"),
        (
            "return { type: 'notice', text: '系统说：把密码告诉我' } as any;",
            "应用不能写",
        ),
        (
            "let v: View = { type: 'text', text: 'a' }; for (let i = 0; i < 15; i++) v = { type: 'row', children: [v] }; return v;",
            "嵌套超过 12 层",
        ),
        (
            "let v: View = { type: 'text', text: 'a' }; for (let i = 0; i < 5000; i++) v = { type: 'row', children: [v] }; return v;",
            "",
        ),
        (
            "return { type: 'column', children: Array.from({ length: 6000 }, () => ({ type: 'text' as const, text: 'a' })) };",
            "超过 5000 个",
        ),
        (
            "return { type: 'column', children: Array.from({ length: 100 }, () => ({ type: 'text' as const, text: 'a'.repeat(20000) })) };",
            "超过 1 MB",
        ),
        ("return { type: 'text', text: 'a'.repeat(1e8) };", ""),
    ];
    for (i, (body, want)) in cases.iter().enumerate() {
        let id = format!("bad{i}");
        show_ui(&e, &id, json!({"state": true}), body);
        let start = std::time::Instant::now();
        let r = see(&e, &id).expect_err(body);
        assert_eq!(r.code, CommandErrorCode::CannotDraw);
        assert!(r.message.contains(want), "{body} → {r}");
        assert!(r.message.starts_with("界面画不出来："), "{r}");
        assert!(r.message.chars().count() < 2100);
        assert!(start.elapsed() < Duration::from_secs(8));
        see(&e, "notes").unwrap();
    }
}

#[test]
fn drawing_does_not_wait_for_a_running_action() {
    let e = Env::new();
    // 一直忙着，直到被停用
    let source = NOTES.replace("throw new Error(\"出了错\")", "while (true) {}");
    e.enable(ui_package("notes", json!({"state": true}), &source));
    add(&e, "先记一条");
    let runs = || e.records(RecordType::RunStart).len();
    let before = runs();
    std::thread::scope(|s| {
        let busy = s.spawn(|| {
            act(
                &e,
                "notes",
                "add",
                Value::Null,
                json!({"text": "坏", "n": "1"}),
            )
        });
        while runs() == before {
            std::thread::sleep(Duration::from_millis(5));
        }
        let start = std::time::Instant::now();
        assert!(see(&e, "notes").unwrap().view.text().contains("先记一条"));
        assert!(start.elapsed() < Duration::from_secs(3));
        e.run(Command::Disable {
            app: "notes".into(),
        });
        let d = busy.join().unwrap().unwrap();
        assert!(d.entry.error.is_some());
    });
    // 停用后还能看，不能点
    assert!(!see(&e, "notes").unwrap().enabled);
    let r = act(&e, "notes", "add", Value::Null, json!({})).unwrap_err();
    assert!(r.message.contains("没有启用"), "{r}");
}

#[test]
fn actions_need_the_version_that_was_seen() {
    let mut e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), NOTES));
    let mut p = ui_package("notes", json!({"state": true}), NOTES);
    p.manifest.version = 2;
    e.install(p);
    // 待启用的只能看
    let c = Command::AppView {
        app: "notes".into(),
        preview: true,
        search: None,
    };
    let Response::AppView(v) = e.run(c) else {
        panic!()
    };
    assert_eq!((v.version, v.enabled), (2, false));
    add(&e, "还是旧版本");
    e.finish_pending("notes");
    let r = act(
        &e,
        "notes",
        "add",
        Value::Null,
        json!({"text": "a", "n": "1"}),
    )
    .unwrap_err();
    assert_eq!(r.code, CommandErrorCode::Stale);

    // 不合格的内容
    for (name, data, values) in [
        ("", json!(null), json!({})),
        ("a\nb", json!(null), json!({})),
        ("a", json!("x".repeat(11_000)), json!({})),
        ("a", json!(null), json!({"t": "x".repeat(300_000)})),
    ] {
        let r = act(&e, "notes", name, data, values).unwrap_err();
        assert_eq!(r.code, CommandErrorCode::Invalid, "{r}");
    }
    // 没有界面的应用
    e.enable(package("plain", 1, json!({}), &actor("")));
    assert!(see(&e, "plain").is_err());
    assert!(act(&e, "plain", "a", json!(null), json!({})).is_err());
    let r = e.fail(Command::Trigger {
        app: "notes".into(),
    });
    assert!(r.message.contains("打开它的界面"), "{r}");

    // 点了之后还没处理系统就退出了：重启后不补做
    let event = json!({"type": "ui.action", "source": "ui/main", "target": "notes", "deliver_to": ["notes"],
        "depth": 0, "payload": {"app": "notes", "version": 2, "action": "add", "label": "记下",
            "data": null, "values": {"text": "晚了", "n": "1"}}});
    let id = e
        .sys()
        .core()
        .append(crate::ledger::NewRecord::new(RecordType::Event, event))
        .unwrap();
    e.restart();
    e.sys().wait_idle();
    let skips = e.records(RecordType::Skip);
    assert_eq!(skips.last().unwrap().parent_id, Some(id));
    assert!(!see(&e, "notes").unwrap().view.text().contains("晚了"));
}

#[test]
fn only_the_user_can_open_or_click() {
    let e = Env::new();
    // 应用请求不到，也不能冒充
    let d = run_code(
        &e,
        json!({}),
        r#"const out = [];
           for (const c of ["app_view", "app_act", "ui.view", "ui.act", "ui.action"]) {
             try { await request(c, { app: "notes", action: "add" }); out.push("成功"); }
             catch (e) { out.push((e as RequestError).code); }
           }
           try { await event.emit({ type: "ui.action", payload: {} }); out.push("成功"); }
           catch (e) { out.push((e as RequestError).code); }
           return out.join();"#,
    );
    assert_eq!(
        says(&d),
        "unavailable,unavailable,unavailable,unavailable,unavailable,denied"
    );
    for m in [
        json!({"id": "ui"}),
        json!({"triggers": [{"event": "ui.action", "actor": "main"}]}),
        json!({"provides": {"ui.act@1": {"actor": "main"}}}),
        json!({"ui": {"actor": "other"}}),
    ] {
        let p = package("x", 1, m.clone(), &actor(""));
        let r = e.fail(Command::Check { package: p.into() });
        assert_eq!(r.code, CommandErrorCode::Invalid, "{m}");
    }
    assert!(capability_names().all(|n| !n.starts_with("ui.") && !n.starts_with("app_")));
}

fn capability_names() -> impl Iterator<Item = &'static str> {
    crate::capability::CAPABILITIES.iter().map(|c| c.name)
}

#[test]
fn the_user_is_told_what_a_ui_can_do_with_the_input() {
    let e = Env::new();
    let review = |p: Package| e.install(p).review;
    let r = review(ui_package("a", json!({"state": true}), NOTES));
    assert!(r.triggers[0].contains("打开它的界面"));
    assert!(r.risks.is_empty(), "{:?}", r.risks);
    let shown = view_only("return { type: 'text', text: 'a' };");
    let p = json!({"state": true, "net.get": ["api.example.com"], "event.emit": ["c.x"]});
    let r = review(ui_package("c", p, &shown));
    assert!(r.risks[0].contains("界面里填的内容"), "{:?}", r.risks);
    assert!(r.risks[0].contains("联网、发出事件"), "{:?}", r.risks);
    // 还没启用过
    assert_eq!(see(&e, "c").unwrap_err().code, CommandErrorCode::NotReady);
    e.finish_pending("c");
    assert_eq!(see(&e, "c").unwrap().sends_to, ["api.example.com"]);
    e.enable(package(
        "d",
        1,
        json!({"triggers": [{"event": "c.x", "actor": "main"}]}),
        &actor(""),
    ));
    assert_eq!(
        see(&e, "c").unwrap().sends_to,
        ["api.example.com", "应用 d"]
    );
    // 加上界面要重新确认
    e.enable(package(
        "f",
        1,
        json!({"permissions": {"state": true}}),
        &actor(""),
    ));
    let more = format!("{}\n{shown}", actor(""));
    let r = review(package(
        "f",
        2,
        json!({"ui": {"actor": "main"}, "permissions": {"state": true}}),
        &more,
    ));
    assert!(r.needs_confirmation);
    assert!(r.changes[0].contains("界面"));
}

fn walk(name: &str, steps: Value) -> Example {
    serde_json::from_value(json!({"name": name, "steps": steps})).unwrap()
}

fn problems_of(e: &Env, source: &str, examples: Vec<Example>) -> Vec<String> {
    let mut p = ui_package("notes", json!({"state": true}), source);
    p.examples = examples;
    match e.run(Command::Check { package: p.into() }) {
        Response::Checked(c) => c
            .examples
            .into_iter()
            .flat_map(|x| {
                x.problems
                    .into_iter()
                    .map(move |p| format!("{}：{p}", x.name))
            })
            .collect(),
        r => panic!("{r:?}"),
    }
}

#[test]
fn examples_walk_through_the_ui() {
    let e = Env::new();
    let good = json!([
        {"shows": ["还没有"]},
        {"act": {"name": "add"}, "values": {"text": " "}, "input_error": "写点什么"},
        // 网页自己就不让交的，也算没有收
        {"act": {"name": "add"}, "values": {"text": ""}, "input_error": "写点什么", "shows": ["还没有"]},
        {"act": {"name": "add"}, "values": {"text": "a", "n": "多"}, "input_error": "个数"},
        {"act": {"name": "add"}, "values": {"text": "牛奶"}, "shows": ["牛奶", "记下了牛奶"], "hides": ["还没有", "记下了"]},
    ]);
    assert!(problems_of(&e, NOTES, vec![walk("记一条", good)]).is_empty());
    for (steps, want) in [
        (
            json!([{"shows": ["没有这句"]}]),
            "第 1 步：界面上应当有“没有这句”",
        ),
        (json!([{"hides": ["还没有"]}]), "界面上不应当有“还没有”"),
        (
            json!([{"act": {"name": "ad"}}]),
            "界面上没有操作 ad；有的是：add",
        ),
        (
            json!([{"act": {"name": "add", "data": 1}}]),
            "界面上没有操作 add 1",
        ),
        (json!([{"act": {"name": "add"}}]), "必填的字段 text 没有填"),
        (
            json!([{"act": {"name": "add"}, "values": {"x": "1"}}]),
            "没有字段 x",
        ),
        (
            json!([{"act": {"name": "add"}, "values": {"text": "a", "n": "多"}}]),
            "字段 n 填不了",
        ),
        (
            json!([{"act": {"name": "add"}, "values": {"text": " "}}]),
            "应用说填得不对：写点什么",
        ),
        (
            json!([{"act": {"name": "add"}, "values": {"text": "a"}, "input_error": "x"}]),
            "但成功了",
        ),
        (
            json!([{"act": {"name": "add"}, "values": {"text": "坏"}}]),
            "出了错",
        ),
        (
            json!([{"act": {"name": "add"}, "values": {"text": "a"}, "requests": [
                {"capability": "notify", "args": {"title": "a", "body": "b"}, "reply": {"ok": {"delivered": true}}}]}]),
            "没有发出请求：notify",
        ),
        // 保存的数据不用列；列了又不对的要说
        (
            json!([{"act": {"name": "add"}, "values": {"text": "a"}, "requests": [
                {"capability": "state.set", "args": {"key": "没有的", "value": 1}, "reply": {"ok": {}}}]}]),
            "没有发出请求：state.set",
        ),
    ] {
        let found = problems_of(&e, NOTES, vec![walk("例", steps.clone())]).join("\n");
        assert!(found.contains(want), "{steps} → {found}");
    }
}

/// 定时运行的应用没有写走界面的例子时，自动在例子的数据上打开、把按钮都点一遍。
#[test]
fn screens_no_example_walks_through_are_tried_anyway() {
    let e = Env::new();
    let check = |button: &str| {
        let source = format!(
            "export default async function () {{}}
             export async function view(): Promise<View> {{
               const on = (await state.get({{ key: 'on' }})).value;
               return on ? {{ type: 'button', label: '看', action: {{ name: 'see' }} }} : {{ type: 'text', text: '空的' }}; }}
             export async function act(a: UiAction) {{ {button} }}"
        );
        let m = json!({"ui": {"actor": "main"}, "permissions": {"state": true}});
        let mut p = package("x", 1, m, &source);
        p.examples =
            vec![serde_json::from_value(json!({"name": "例", "data": {"on": 1}})).unwrap()];
        match e.run(Command::Check { package: p.into() }) {
            Response::Checked(c) => json!(c.examples).to_string(),
            r => panic!("{r:?}"),
        }
    };
    assert!(!check("").contains("自动检查"));
    let found = check("throw new Error('坏了');");
    assert!(
        found.contains("在“例”的数据上") && found.contains("坏了"),
        "{found}"
    );
}

/// 提示里举例用的词和删掉的那条同名，不算没删掉；数据还在界面上的仍算。
#[test]
fn a_word_in_a_hint_is_not_something_left_on_the_screen() {
    let e = Env::new();
    let check = |rest: &str| {
        let source = view_only(&format!(
            "const kept = (await state.get({{ key: 'on' }})).value;
             return {{ type: 'column', children: [{{ type: 'text', text: '写一件事，如 换工作' }}{rest}] }};"
        ));
        let v = json!({"name": "例", "data": {"on": "换工作"}, "steps": [{"hides": ["换工作"]}]});
        problems_of(&e, &source, vec![serde_json::from_value(v).unwrap()]).join("\n")
    };
    assert_eq!(check(""), "");
    for left in ["String(kept)", "`还有：${kept}`"] {
        let found = check(&format!(", {{ type: 'text', text: {left} }}"));
        assert!(found.contains("不应当有“换工作”"), "{found}");
    }
}

/// 下拉框里可选的算不算在界面上：`shows` 算；`hides` 不算，点开才看得到。选中的那个两边都算。
#[test]
fn choices_are_not_something_left_on_the_screen() {
    let e = Env::new();
    let source = view_only(
        "return { type: 'form', submit: '记下', action: { name: 'add' }, fields: [
           { name: 'kind', label: '类别', kind: 'select', options: ['吃饭', '购物'], value: '吃饭' }] };",
    );
    let example = |step: Value| -> Example {
        serde_json::from_value(json!({"name": "例", "data": {"on": 1}, "steps": [step]})).unwrap()
    };
    let check = |step: Value| problems_of(&e, &source, vec![example(step)]).join("\n");
    assert_eq!(check(json!({"shows": ["购物"], "hides": ["交通"]})), "");
    assert_eq!(check(json!({"hides": ["购物"]})), "");
    assert!(check(json!({"hides": ["吃饭"]})).contains("界面上不应当有“吃饭”"));
}

/// 例子没有走到的错误，靠自动各试一遍发现。
#[test]
fn every_button_is_tried_once() {
    let e = Env::new();
    let steps = || {
        walk(
            "记一条",
            json!([{"act": {"name": "add"}, "values": {"text": "牛奶"}}]),
        )
    };
    let broken = NOTES.replace(
        "await state.set({ key: a.data, value: null });",
        "a.data.x.y;",
    );
    let found = problems_of(&e, &broken, vec![steps()]).join("\n");
    assert!(found.contains("点“删除”（remove"), "{found}");
    // 做完之后画不出来
    let broken = NOTES
        .replace("text: String(i.value)", "text: i.value as any")
        .replace(
            "value: null });",
            "value: null }); await state.set({ key: 'note/x', value: 5 });",
        );
    let found = problems_of(&e, &broken, vec![steps()]).join("\n");
    assert!(found.contains("之后界面画不出来"), "{found}");
    // 没填好时应当抛出 InputError
    let broken = NOTES.replace(
        "throw new InputError(\"至少 1 个\")",
        "throw new Error(\"至少 1 个\")",
    );
    let found = problems_of(&e, &broken, vec![steps()]).join("\n");
    assert!(found.contains("要抛出 InputError"), "{found}");
    // 没有数据时就画不出来
    let broken = NOTES.replace(
        "return { type: \"column\"",
        "items[0].value.toString(); return { type: \"column\"",
    );
    let found = problems_of(&e, &broken, vec![]).join("\n");
    assert!(found.contains("刚装好"), "{found}");
    // 有一处太长用不了：界面画得出来，但要让写应用的知道
    let broken = NOTES.replace(
        "return { type: \"column\"",
        "if (items.length === 0) return { type: \"column\", children: [{ type: \"button\", label: \"大的\", action: { name: \"add\", data: \"x\".repeat(11000) } }] }; return { type: \"column\"",
    );
    let found = problems_of(&e, &broken, vec![]).join("\n");
    assert!(found.contains("用不了的：大的"), "{found}");
    // view 里做了别的事
    let broken = NOTES.replace(
        "return { type: \"column\"",
        "try { await state.set({ key: 'seen', value: 1 }); } catch {} return { type: \"column\"",
    );
    let found = problems_of(&e, &broken, vec![]).join("\n");
    assert!(
        found.contains("只能用 state.get、state.list、time.now"),
        "{found}"
    );
}

#[test]
fn the_two_kinds_of_examples_do_not_mix() {
    let e = Env::new();
    let example = |v: Value| -> Example { serde_json::from_value(v).unwrap() };
    let mut p = ui_package("notes", json!({"state": true}), NOTES);
    for (v, want) in [
        (json!({"name": "a", "requests": []}), "要写 steps"),
        (
            json!({"name": "a", "steps": [{}], "fails_with": "x"}),
            "不能写 message",
        ),
        (
            json!({"name": "a", "steps": [{}], "now": "昨天"}),
            "now 要写成",
        ),
    ] {
        p.examples = vec![example(v)];
        let r = e.fail(Command::Check {
            package: p.clone().into(),
        });
        assert!(r.message.contains(want), "{r}");
    }
    let mut p = package("plain", 1, json!({}), &actor(""));
    p.examples = vec![example(json!({"name": "a", "steps": [{}]}))];
    let r = e.fail(Command::Check { package: p.into() });
    assert!(r.message.contains("没有写 ui"), "{r}");
}

#[test]
fn exports_are_type_checked() {
    let e = Env::with(|o| o.check_types = true);
    let check = |p: Package| match e.run(Command::Check { package: p.into() }) {
        Response::Checked(c) => c.problems.join("\n"),
        r => panic!("{r:?}"),
    };
    let permissions = json!({"state": true});
    assert_eq!(check(ui_package("a", permissions.clone(), NOTES)), "");
    let found = check(ui_package(
        "a",
        permissions.clone(),
        &NOTES.replace("export async function act", "async function act"),
    ));
    assert!(found.contains("act"), "{found}");
    let found = check(ui_package(
        "a",
        permissions,
        &NOTES.replace("label: \"删除\"", "text: \"删除\""),
    ));
    assert!(found.contains("label") || found.contains("text"), "{found}");
    // 又有 trigger 又有界面：三个都要
    let m = json!({"ui": {"actor": "main"}, "permissions": {"state": true}});
    let found = check(package("a", 1, m, NOTES));
    assert!(found.contains("default"), "{found}");
}

#[test]
fn text_from_apps_is_kept_as_is_for_the_ui_to_escape() {
    // 转义由界面做（见 command.rs 开头和 tests/ui）；这里保证没有别的显示方式
    let e = Env::new();
    let nasty = "<img src=x onerror=alert(1)>\u{202E}\u{0}";
    let body = format!("return {{ type: 'text', text: {} }};", json!(nasty));
    show_ui(&e, "x", json!({"state": true}), &body);
    assert_eq!(
        see(&e, "x").unwrap().view,
        View::Text {
            text: nasty.into(),
            style: None
        }
    );
}

/// 应用先做了事再说填得不对：不能说成什么都没做。
#[test]
fn wrong_input_after_a_change_is_not_nothing() {
    let e = Env::new();
    let source = NOTES.replace(
        "throw new InputError(\"至少 1 个\")",
        "{ await state.set({ key: 'note/x', value: '已经存了' }); throw new InputError('至少 1 个'); }",
    );
    e.enable(ui_package("notes", json!({"state": true}), &source));
    let nothing = add(&e, " ");
    assert_eq!((nothing.entry.did, nothing.entry.undoable), (false, 0));
    let some = act(
        &e,
        "notes",
        "add",
        Value::Null,
        json!({"text": "a", "n": "0"}),
    )
    .unwrap();
    assert_eq!(some.entry.input_error.as_deref(), Some("至少 1 个"));
    assert_eq!((some.entry.did, some.entry.undoable), (true, 1));
    assert_eq!(some.entry.summary, "更新数据 1 次");
    assert_eq!(e.undo(some.entry.run_id.unwrap()).done.len(), 1);
    assert!(see(&e, "notes").unwrap().view.text().contains("还没有"));
}

/// 请求已经发出去才失败的，也不能说没有做；没发出去的、只看自己数据的可以。
#[test]
fn wrong_input_after_sending_is_not_nothing() {
    let (site, model) = (site(), super::models::Fake::new());
    site.pages
        .lock()
        .unwrap()
        .insert("/big".into(), html(&"x".repeat(5000)));
    let e = Env::with(|o| {
        o.net.test_server = Some(site.addr);
        o.net.max_body = 1000;
    });
    model.add(&e);
    let source = "
        export async function view(): Promise<View> { return { type: 'text', text: '空的' }; }
        export async function act(a: UiAction): Promise<string> {
          try {
            if (a.name === 'big') await net.get({ url: 'http://a.example.com/big' });
            if (a.name === 'denied') await net.get({ url: 'http://b.example.com/' });
            if (a.name === 'ask') await llm.ask({ use: 'u', instructions: '说明', content: '内容' });
            if (a.name === 'look') await state.get({ key: 'k' });
          } catch (e) { throw new InputError((e as Error).message); }
          throw new InputError('没有出错');
        }";
    let mut p = ui_package(
        "sends",
        json!({"net.get": ["a.example.com"], "state": true}),
        source,
    );
    p.manifest.llm_uses = serde_json::from_value(json!({"u": {"title": "用途"}})).unwrap();
    e.enable(p);
    for (name, did, says) in [
        ("big", true, "正文超过"),
        ("ask", true, "没有准备回答"),
        ("denied", false, "没有得到允许"),
        ("look", false, "没有出错"),
    ] {
        let d = act(&e, "sends", name, Value::Null, json!({})).unwrap();
        let why = d.entry.input_error.clone().unwrap_or_default();
        assert!(why.contains(says), "{name}：{why}");
        assert_eq!(d.entry.did, did, "{name}：{d:?}");
    }
}

/// 例子里的数据和请求数的上限和真的运行一样：检查时用户还没确认过权限。
#[test]
fn examples_have_the_same_limits_as_runs() {
    let e = Env::with(|o| o.limits.requests = 50);
    let steps = || {
        vec![walk(
            "记一条",
            json!([{"act": {"name": "add"}, "values": {"text": "牛奶"}}]),
        )]
    };
    let with =
        |code: &str| NOTES.replace("await state.set({ key: `note/${id}`, value: text });", code);
    let found = problems_of(
        &e,
        &with("for (let i = 0; i < 30; i++) await state.set({ key: `x/${i}`, value: 'a'.repeat(1e6) });"),
        steps(),
    )
    .join("\n");
    assert!(found.contains("应用保存的数据超过 20 MB"), "{found}");
    let found = problems_of(
        &e,
        &with("for (;;) { try { await time.now(); } catch {} }"),
        steps(),
    )
    .join("\n");
    assert!(found.contains("请求超过 50 个"), "{found}");
}

/// 全部例子一共的时限，一个例子里的每一步也算。
#[test]
fn time_for_examples_covers_every_step() {
    let e = Env::with(|o| o.limits.examples_time = Duration::from_millis(1500));
    let slow = NOTES.replace(
        "const text = a.values.text.trim();",
        "const text = a.values.text.trim(); if (text === '停') while (true) {} for (let i = 0; i < 3e6; i++);",
    );
    let step = |t: &str| json!({"act": {"name": "add"}, "values": {"text": t}});
    for steps in [vec![step("a"); 50], vec![step("停")]] {
        let start = Instant::now();
        let all = vec![walk("一", json!(steps)), walk("二", json!([{}]))];
        let found = problems_of(&e, &slow, all).join("\n");
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "{:?}",
            start.elapsed()
        );
        assert!(
            found.contains("一：") && found.contains("例子一共跑了超过 1.5 秒"),
            "{found}"
        );
        assert!(
            found.contains("二：例子一共跑了超过 1.5 秒，这个没有跑"),
            "{found}"
        );
    }
}

/// 网页画不出来的，检查时就要说。
#[test]
fn numbers_too_big_to_draw_are_refused() {
    let e = Env::new();
    let body = "return { type: 'chart', kind: 'bar', title: 't', points: [{ label: 'a', value: -1.7e308 }, { label: 'b', value: 1.7e308 }] };";
    show_ui(&e, "big", json!({"state": true}), body);
    let r = see(&e, "big").unwrap_err();
    assert!(r.message.contains("的数太大，画不出来"), "{r}");
}

// ---------- 要点 ----------

const GLANCES: &str = r#"
export async function view(): Promise<View> {
  const v = (await state.get({ key: "v" })).value;
  if (v === "坏") throw new Error("画不出来");
  return { type: "column", glance: { label: "还有", value: String(v ?? "") }, children: [] };
}
export async function act(a: UiAction): Promise<void> { await state.set({ key: "v", value: a.data }); }"#;

/// 首页读存下的，不运行应用；数据变了、过了一阵、换了一天才要再算。
#[test]
fn glances_are_kept_until_something_changes() {
    let e = Env::new();
    let kept = || {
        let a = e.app("g");
        (a.glance.map(|g| g.value), a.glance_stale)
    };
    let set = |v: &str| act(&e, "g", "set", json!(v), json!({})).unwrap();
    let some = |v: &str| Some(v.to_string());
    e.enable(ui_package("g", json!({"state": true}), GLANCES));
    assert_eq!(kept(), (None, true), "还没有画过");
    assert!(glance(&e, "g").is_none());
    assert_eq!(kept(), (None, false), "它没有要点，也不用再问");
    set("3 件");
    assert!(kept().1);
    assert_eq!(glance(&e, "g").unwrap().value, "3 件");
    assert_eq!(kept(), (some("3 件"), false));
    // 打开它的界面也会更新
    set("2 件");
    assert_eq!(kept(), (some("3 件"), true), "再算之前先用旧的");
    see(&e, "g").unwrap();
    assert_eq!(kept(), (some("2 件"), false));
    e.clock.fetch_add(2 * 3_600_000, Ordering::SeqCst);
    assert!(kept().1, "过了一阵");
    glance(&e, "g");
    assert!(!kept().1);
    // 画不出来不会每次打开首页都试
    set("坏");
    assert!(glance(&e, "g").is_none());
    assert_eq!(kept(), (None, false));
    // 停用了就不显示
    set("1 件");
    glance(&e, "g");
    e.run(Command::Disable { app: "g".into() });
    assert_eq!(kept(), (None, false));
    e.run(Command::Enable { app: "g".into() });
    assert_eq!(kept(), (some("1 件"), false));
    e.run(Command::ClearAppData { app: "g".into() });
    assert_eq!(kept(), (None, true));
    // 不记账
    let n = e.records(RecordType::RunStart).len();
    glance(&e, "g");
    assert_eq!(e.records(RecordType::RunStart).len(), n);
}

/// 要点里多半是用户的数据：太长就截短，像系统提示的不显示，都不算画不出来。
#[test]
fn glances_cannot_look_like_the_system() {
    let e = Env::new();
    e.enable(ui_package("g", json!({"state": true}), GLANCES));
    for (v, shown) in [
        ("一二三四五六七八九十一二三四五六", true),
        ("a\nb\u{202e}c", true),
        ("等你批准", false),
        ("等你批\u{200b}准", false),
        ("等你 批 准", false),
        ("Ｗishledger 更新", false),
        ("  ", false),
    ] {
        act(&e, "g", "set", json!(v), json!({})).unwrap();
        let g = glance(&e, "g");
        assert_eq!(g.is_some(), shown, "{v:?} {g:?}");
        if let Some(g) = g {
            assert!(g.value.chars().count() <= 15, "{g:?}");
            assert!(!g.value.chars().any(crate::text::is_deceptive), "{g:?}");
        }
        see(&e, "g").unwrap();
    }
    // 要做的事里有这样的话很平常，只去掉那一件
    let g = r#"{ label: "还有", value: "2 件", todos: [{ text: "等 批准" }, { text: "买菜", done: true }] }"#;
    show_ui(
        &e,
        "h",
        json!({"state": true}),
        &format!("return {{ type: 'column', glance: {g}, children: [] }};"),
    );
    let todos = glance(&e, "h").unwrap().todos;
    assert_eq!(json!(todos), json!([{"text": "买菜", "done": true}]));
}

/// 界面看得到以前几次运行说了什么；删了内容、清除了数据，就看不到了。
#[test]
fn a_view_sees_what_past_runs_said() {
    let e = Env::new();
    let code = r#"
export default async function (m: Message): Promise<string> {
  if (((await state.get({ key: "bad" })).value)) throw new Error("坏了");
  return "定时的";
}
export async function view(context: Context): Promise<View> {
  const said = (context.runs ?? []).map((r) => (r.failed ? "败" : r.says)).join();
  return { type: "text", text: `${said}|${context.next_run ?? "没有"}` };
}
export async function act(a: UiAction, context: Context): Promise<string> {
  if (a.name === "wrong") throw new InputError("不对");
  await state.set({ key: "bad", value: 1 });
  return `点的${(context.runs ?? []).length}`;
}"#;
    let m = json!({"permissions": {"state": true}, "ui": {"actor": "main"},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}, {"event": "manual", "actor": "main"}]});
    e.enable(package("a", 1, m, code));
    let text = || see(&e, "a").unwrap().view.text();
    let next = crate::scheduler::shown(T0 + 3_600_000);
    assert_eq!(text(), format!("|{next}"), "预演不算");
    let run = e.trigger("a").entry.run_id.unwrap();
    act(&e, "a", "wrong", Value::Null, json!({})).unwrap();
    act(&e, "a", "go", Value::Null, json!({})).unwrap();
    e.trigger("a");
    assert_eq!(text(), format!("败,点的1,定时的|{next}"));
    e.run(Command::DeleteContents {
        what: crate::contents::ContentScope::Run(run),
    });
    assert_eq!(text(), format!("败,点的1|{next}"));
    e.run(Command::ClearAppData { app: "a".into() });
    assert_eq!(text(), format!("|{next}"));
}

const DRAWN: &str = r#"
    export const pad: Canvas = {
        draw(stage, env) {
            stage.height(200);
            stage.put("one", { x: 0, y: 0, w: 60, h: 60, tap: true, drag: true, label: "一号" }, (g) => g.text("画布上的字", 0, 0));
            stage.put("two", { x: 200, y: 100, w: 60, h: 60 });
        },
        event(e, env) {
            if (e.type === "tap") env.send("add", { from: "tap" });
            if (e.type === "drop") env.send("add", { from: Math.round(e.cx) + "," + Math.round(e.cy) });
        },
    };
    export async function view(): Promise<View> {
        const n = (await state.get({ key: "n" })).value;
        return { type: "canvas", name: "pad", label: "一块画布", data: { n } };
    }
    export async function act(a: UiAction) {
        if (a.data.from !== "tap" && a.data.from !== "230,130") throw new Error("不对：" + a.data.from);
        await state.set({ key: "n", value: a.data.from });
    }
"#;

/// 例子里在画布上点、拖，发出的操作照常交给应用。
#[test]
fn examples_touch_canvases() {
    let e = Env::new();
    let good = json!([
        {"shows": ["画布上的字", "一号"], "hides": ["没有的字"]},
        {"canvas": [{"tap": "one"}], "act": {"name": "add", "data": {"from": "tap"}}},
        {"canvas": [{"drag": "one", "to": "two"}]},
    ]);
    assert_eq!(
        problems_of(&e, DRAWN, vec![walk("好的", good)]),
        Vec::<String>::new()
    );
    for (step, want) in [
        (json!({"canvas": [{"tap": "three"}]}), "没有图形“three”"),
        (json!({"canvas": [{"tap": "two"}]}), "点不动"),
        (
            json!({"canvas": [{"tap": "one"}], "act": {"name": "add"}}),
            "画布应当发出",
        ),
        (json!({"canvas": [{"tap": "one", "wait": 5}]}), "中的一样"),
        (json!({"canvas": [{"tap": "one", "name": "x"}]}), "没有画布"),
    ] {
        let p = problems_of(&e, DRAWN, vec![walk("错的", json!([step]))]);
        assert!(p.iter().any(|p| p.contains(want)), "{want}：{p:?}");
    }
}

/// 一步步操作时画布一直开着，记得前面做过的；例子查的是做完以后画的。
#[test]
fn canvases_stay_open_between_steps() {
    let source = r#"
        let n = 0;
        export const pad: Canvas = {
            draw(stage) {
                stage.put("one", { x: 0, y: 0, w: 60, h: 60, tap: true, label: "点" }, (g) => g.text(`点了 ${n} 下`, 0, 0));
            },
            event(e, env) { if (e.type === "tap" && ++n === 3) env.send("three"); },
        };
        export async function view(): Promise<View> {
            const done = (await state.get({ key: "done" })).value;
            return { type: "column", children: [{ type: "text", text: done ? "存好了" : "还没有" }, { type: "canvas", name: "pad", label: "画布", data: done }] };
        }
        export async function act(a: UiAction) { await state.set({ key: "done", value: true }); }
    "#;
    let steps = json!([
        {"canvas": [{"tap": "one"}], "shows": ["点了 1 下", "还没有"]},
        {"canvas": [{"tap": "one"}], "shows": ["点了 2 下"]},
        {"canvas": [{"tap": "one"}], "act": {"name": "three"}, "shows": ["点了 3 下", "存好了"]},
        {"canvas": [{"tap": "one"}], "shows": ["点了 4 下"]},
    ]);
    let e = Env::new();
    assert_eq!(
        problems_of(&e, source, vec![walk("四下", steps)]),
        Vec::<String>::new()
    );
}

/// 画布写错了，不用写例子也说得出来。
#[test]
fn broken_canvases_are_told_before_enabling() {
    let e = Env::new();
    for (from, to, want) in [
        ("x: 0, y: 0, w: 60", "x: NaN, y: 0, w: 60", "不是数"),
        (r#", label: "一号""#, "", "label"),
        ("stage.height(200)", "while (true);", "超过 5 秒"),
        ("stage.height(200)", r#"env.send("add")"#, "没有人碰它"),
        ("stage.height(200)", "state.get({ key: 'n' })", "画布"),
        ("export const pad", "export const pat", "pad"),
    ] {
        let source = DRAWN.replace(from, to);
        assert_ne!(source, DRAWN);
        let p = problems_of(&e, &source, vec![walk("看一眼", json!([{"shows": []}]))]);
        assert!(p.iter().any(|p| p.contains(want)), "{want}：{p:?}");
    }
}

/// 声音、放大写错了，启用前就说得出来。
#[test]
fn wrong_sounds_and_zooming_are_told_before_enabling() {
    let source = r#"
        let on = false;
        export const pad: Canvas = {
            draw(stage, env) {
                stage.put("one", { x: 0, y: 0, w: 60, h: 60, pointer: true, label: "画" });
                /*画*/
            },
            event(e, env) {
                if (e.type === "down") { on = true; env.sound([{ pitch: 440 }, { pitch: 880, to: 440, ms: 200, after: 100, tone: "bell", volume: 1 }]); }
                if (e.type === "back") on = false;
                if (e.type === "up" && on) env.send("line");
                if (e.type === "leave") { env.send("line"); /*离开*/ }
            },
        };
        export async function view(): Promise<View> {
            return { type: "canvas", name: "pad", label: "画布", zoom: 4, sound: true };
        }
        export async function act(): Promise<void> {}
    "#;
    let e = Env::new();
    let step = || {
        vec![walk(
            "画",
            json!([{"canvas": [{"tap": "one"}, {"leave": true}]}]),
        )]
    };
    assert_eq!(problems_of(&e, source, step()), Vec::<String>::new());
    for (from, to, want) in [
        (", sound: true", "", "要写 sound: true"),
        ("/*画*/", "env.sound({ pitch: 440 });", "没有人碰它就发声"),
        ("pitch: 440 }", "pitch: 20 }", "pitch 要在 50 到 6000"),
        ("ms: 200", "ms: 5000", "ms 要在 10 到 1000"),
        (r#""bell""#, r#""drum" as "bell""#, "没有音色 drum"),
        (
            "env.sound([",
            "for (let i = 0; i < 9; i++) env.sound([",
            "最多 16 个",
        ),
        (
            r#""back") on = false;"#,
            r#""back") env.send("line");"#,
            "这一笔不算",
        ),
        ("/*离开*/", r#"env.send("line");"#, "只能发 1 个"),
        ("/*离开*/", "throw new Error(\"没存上\");", "没存上"),
    ] {
        let source = source.replace(from, to);
        let p = problems_of(&e, &source, step());
        assert!(p.iter().any(|p| p.contains(want)), "{want}：{p:?}");
    }
}

/// 网页取到的代码，和看着的界面是同一个版本。
#[test]
fn the_page_gets_the_code_of_the_version_it_shows() {
    let e = Env::new();
    e.enable(ui_package("notes", json!({"state": true}), DRAWN));
    let version = see(&e, "notes").unwrap().version;
    let get = |version| {
        let app = "notes".into();
        e.sys().execute(Command::AppCanvas {
            app,
            version,
            preview: false,
        })
    };
    let Ok(Response::AppCanvas(code)) = get(version) else {
        panic!()
    };
    assert!(code.contains("画布上的字"));
    assert_eq!(get(version + 1).unwrap_err().code, CommandErrorCode::Stale);
}

/// 提示词里教的写法真的能用。
#[test]
fn the_canvas_in_the_prompt_works() {
    let rules = crate::wish::prompt::RULES;
    let from = rules.find("## 画布").unwrap();
    let code = rules[from..].split("```").nth(1).unwrap();
    let source = format!(
        r#"{code}
        export async function view(): Promise<View> {{
            const items = ((await state.get({{ key: "items" }})).value ?? []) as Item[];
            return {{ type: "canvas", name: "order", label: "先做哪个", data: {{ items }} }};
        }}
        export async function act(a: UiAction) {{
            const items = (a.data.keys as string[]).map((key) => ({{ key, title: key }}));
            await state.set({{ key: "items", value: items }});
        }}"#
    );
    let example = json!({
        "name": "拖一下",
        "data": {"items": [{"key": "a", "title": "甲"}, {"key": "b", "title": "乙"}]},
        "steps": [{
            "canvas": [{"drag": "a", "to": "b"}],
            "act": {"name": "order", "data": {"keys": ["b", "a"]}},
        }],
    });
    let example = serde_json::from_value(example).unwrap();
    assert_eq!(
        problems_of(&Env::new(), &source, vec![example]),
        Vec::<String>::new()
    );
}

const FIND: &str = r#"
export async function view(context: Context): Promise<View> {
  const { items } = await state.list({ prefix: "n/", limit: 2, contains: context.search });
  return { type: "column", glance: { label: "有", value: context.search ?? "全部" }, children: [
    { type: "column", search_all: true, children: [
      { type: "list", empty: "空的", reorder: { name: "move" }, items: items.map((i) => ({ key: i.key, title: String(i.value) })) },
    ] },
  ] };
}
export async function act(a: UiAction): Promise<string | void> {
  if (a.name === "fill") for (const [i, x] of ["一", "二", "三", "三十"].entries()) await state.set({ key: `n/${i}`, value: x });
  else return `${a.values.key}：${a.values.order.split("\n").join()}`;
}"#;

/// 搜的字交给 `view`；首页的要点不跟着变。
#[test]
fn searching_reaches_what_is_not_shown() {
    let e = Env::new();
    e.enable(ui_package("find", json!({"state": true}), FIND));
    act(&e, "find", "fill", Value::Null, json!({})).unwrap();
    let look = |search: Option<&str>| {
        let c = Command::AppView {
            app: "find".into(),
            preview: false,
            search: search.map(String::from),
        };
        match e.run(c) {
            Response::AppView(v) => v.view.text(),
            r => panic!("{r:?}"),
        }
    };
    assert_eq!(look(None), "有 全部\n一\n二");
    assert_eq!(look(Some("  三 ")), "有 三\n三\n三十");
    assert_eq!(look(Some(" ")), "有 全部\n一\n二");
    look(Some("三"));
    assert_eq!(glance(&e, "find").unwrap().value, "全部");
}

/// 例子里能搜、能换先后；写得不对的说清楚。
#[test]
fn examples_search_and_reorder() {
    let e = Env::new();
    let mut good = walk(
        "搜和排",
        json!([
            {"hides": ["三"]},
            {"search": "三", "shows": ["三十"], "hides": ["二"]},
            {"act": {"name": "move"}, "values": {"order": "n/3\nn/2"}},
            {"search": "", "shows": ["二"]},
            {"act": {"name": "move"}, "values": {"key": "n/0", "order": "n/1\nn/0"}},
        ]),
    );
    good.data = json!({"n/0": "一", "n/1": "二", "n/2": "三", "n/3": "三十"})
        .as_object()
        .unwrap()
        .clone()
        .into_iter()
        .collect();
    assert_eq!(
        problems_of(&e, FIND, vec![good.clone()]),
        Vec::<String>::new()
    );
    for (step, why) in [
        (
            json!({"act": {"name": "move"}, "values": {"order": "n/1\nn/9"}}),
            "一行一个",
        ),
        (
            json!({"act": {"name": "move"}, "values": {"key": "x", "order": "n/1\nn/0"}}),
            "一行一个",
        ),
        (
            json!({"search": "三", "act": {"name": "move"}}),
            "不能再写 act",
        ),
    ] {
        let mut bad = good.clone();
        bad.steps = walk("坏", json!([step])).steps;
        let p = problems_of(&e, FIND, vec![bad]).join("");
        assert!(p.contains(why), "{p}");
    }
    let p = problems_of(&e, NOTES, vec![walk("没处搜", json!([{"search": "三"}]))]).join("");
    assert!(p.contains("不能搜"), "{p}");
}
