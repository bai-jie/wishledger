//! 能力的约定：按内容配对，谁定的，用例子核对，换版本时列出不同。

use super::*;
use crate::{
    contract::{Contract, FoundContract},
    contract_file::{Catalog, List, Listed},
};

/// “把一句话变成大写”。
pub(super) fn upper(change: Value) -> ContractFile {
    let mut v = json!({
        "id": "text.upper@1", "title": "变成大写", "notes": ["只管英文字母"],
        "request": {"type": "object", "additionalProperties": false, "required": ["text"], "properties": {
            "text": {"type": "string", "title": "原文", "description": "要变的文字"}}},
        "reply": {"type": "object", "additionalProperties": false, "required": ["text"], "properties": {
            "text": {"type": "string", "title": "结果", "description": "变好的文字"}}},
        "examples": [{"name": "一个词", "request": {"text": "ab"}, "reply": {"text": "AB"}}],
    });
    for (k, x) in change.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// 当作 wishledger 定的。
pub(super) fn catalog(all: &[ContractFile]) -> Arc<Catalog> {
    let texts: Vec<_> = (all.iter())
        .map(|f| (f.id.clone(), f.canonical()))
        .collect();
    let list = List {
        format: 1,
        contracts: (all.iter())
            .map(|f| {
                let one = Listed {
                    file: f.id.clone(),
                    sha256: f.sha256(),
                };
                (f.id.clone(), one)
            })
            .collect(),
        ..Default::default()
    };
    let files: Vec<_> = texts.iter().map(|(a, b)| (&**a, &**b)).collect();
    Arc::new(Catalog::new(&list, &files).unwrap())
}

pub(super) const UPPER: &str = "if (message.kind !== 'request') return; const { text } = message.args as any; return { text: text.toUpperCase() };";

pub(super) fn with(mut p: Package, all: &[&ContractFile]) -> Package {
    p.contracts = all.iter().map(|c| (c.id.clone(), (*c).clone())).collect();
    p
}

/// 实现它的应用。
pub(super) fn maker(id: &str, version: u32, c: &ContractFile, body: &str) -> Package {
    let m = json!({"triggers": [], "provides": {&c.id: {"actor": "main"}}});
    with(package(id, version, m, &actor(body)), &[c])
}

/// 请求它的应用。
pub(super) fn user(id: &str, version: u32, c: &ContractFile) -> Package {
    let body = format!(
        "try {{ return (await request('{}', {{ text: 'hi' }})).text; }} catch (e) {{ return (e as RequestError).code + '：' + (e as RequestError).message; }}",
        c.id
    );
    let m = json!({"permissions": {&c.id: true}});
    with(package(id, version, m, &actor(&body)), &[c])
}

fn contract(e: &Env, app: Option<&str>, name: &str) -> Contract {
    let c = Command::Contract {
        capability: name.into(),
        app: app.map(Into::into),
    };
    match e.run(c) {
        Response::Contract(c) => *c,
        r => panic!("{r:?}"),
    }
}

#[test]
fn a_package_carries_exactly_the_contracts_it_uses() {
    let e = Env::new();
    let c = upper(json!({}));
    let bad = |p: Package, want: &str| {
        let m = e.fail(Command::Check { package: p.into() }).message;
        assert!(m.contains(want), "{want}：{m}");
    };
    bad(with(user("a", 1, &c), &[]), "缺少 text.upper@1 的约定");
    let mut p = user("a", 1, &c);
    p.manifest.permissions.clear();
    bad(p, "没有用到的约定");
    let mut p = user("a", 1, &c);
    p.contracts.get_mut("text.upper@1").unwrap().id = "text.upper@2".into();
    bad(p, "对不上");
    bad(user("a", 1, &upper(json!({"title": ""}))), "没有写");
}

#[test]
fn apps_are_paired_by_content_not_by_name() {
    let e = Env::new();
    let (c, other) = (upper(json!({})), upper(json!({"notes": ["改了一个字"]})));
    e.enable(maker("maker", 1, &c, UPPER));
    let r = e.install(user("other", 1, &other)).review;
    assert!(
        (r.risks.iter()).any(|r| r.contains("“maker”实现的是另一份同名的，不能用")),
        "{:?}",
        r.risks
    );
    assert_eq!(e.app("other").next_step, Some(NextStep::ChooseProvider));
    e.enable(user("same", 1, &c));
    assert_eq!(says(&e.trigger("same")), "HI");
    // 同名不同内容的可以并存，各找各的
    e.enable(maker("maker2", 1, &other, UPPER));
    e.finish_pending("other");
    assert_eq!(says(&e.trigger("other")), "HI");
    // 规则按名字管，都管得到
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Deny,
            app: None,
            capability: Some("text.upper@*".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    for app in ["same", "other"] {
        assert!(says(&e.trigger(app)).starts_with("denied"));
    }
}

#[test]
fn who_set_a_contract_is_decided_by_its_checksum() {
    let c = upper(json!({}));
    let fake = upper(json!({"notes": []}));
    let ours = catalog(std::slice::from_ref(&c));
    let e = Env::with(move |o| o.contracts = ours);
    e.enable(maker("maker", 1, &c, UPPER));
    let r = e.install(user("good", 1, &c)).review;
    assert!(
        r.permissions[0].contains("变成大写；wishledger 定的，交给“maker”，没有任何权限"),
        "{:?}",
        r.permissions
    );
    assert!(!r.risks.iter().any(|r| r.contains("同名")));
    let r = e.install(user("fake", 1, &fake)).review;
    assert!(
        r.permissions[0].contains("它自己说是：变成大写；“fake”这个应用自己定的"),
        "{:?}",
        r.permissions
    );
    assert!(
        r.risks
            .iter()
            .any(|r| r.contains("不是 wishledger 定的那份"))
    );
    assert_eq!(r.items[0].title, "它自己说是：变成大写");
    assert_eq!(r.items[0].contracts, ["text.upper@1"]);

    let good = contract(&e, Some("good"), "text.upper@1");
    assert!(
        !good.own
            && good.set_by == "wishledger"
            && good.handled_by.starts_with("maker：没有任何权限")
    );
    assert_eq!(good.request[0].title.as_deref(), Some("原文"));
    assert!(good.remarks[0].contains("1 个例子核对过"));
    let fake = contract(&e, Some("fake"), "text.upper@1");
    assert!(fake.own && fake.handled_by.contains("没有选用的应用来做"));
    assert!(fake.remarks[0].contains("只是同名"));
    // 不写应用，看 wishledger 定的
    assert_eq!(contract(&e, None, "text.upper@1").sha256, good.sha256);
    let missing = Command::Contract {
        capability: "a.b@1".into(),
        app: None,
    };
    assert_eq!(e.fail(missing).code, CommandErrorCode::NotFound);

    let c = Command::FindContracts {
        name: "text.upper@1".into(),
    };
    let Response::FoundContracts(all) = e.run(c) else {
        panic!()
    };
    let short = |f: &FoundContract| (f.ours, f.implemented_by.len(), f.used_by.len());
    assert_eq!(
        all.iter().map(short).collect::<Vec<_>>(),
        [(true, 1, 1), (false, 0, 1)]
    );
}

#[test]
fn replies_are_checked_with_the_examples_in_the_contract() {
    let e = Env::new();
    let c = upper(json!({}));
    let fails = |p: Package, want: &str| {
        let m = e.fail(Command::Install { package: p.into() }).message;
        assert!(m.contains(want), "{want}：{m}");
    };
    fails(
        maker("m", 1, &c, "return { text: 'ab' };"),
        "回复和约定 text.upper@1 的例子不一样",
    );
    fails(maker("m", 1, &c, "return { txt: 1 };"), "回复不符合格式");
    // 没有唯一答案的只核对格式
    let any = upper(json!({"any_answer": true}));
    let r = e.install(maker("m", 1, &any, "return { text: '随便' };"));
    assert_eq!(r.examples[0].name, "约定 text.upper@1 的例子“一个词”");
    assert!(contract(&e, Some("m"), "text.upper@1").remarks[0].contains("只核对了格式"));
    fails(maker("m2", 1, &any, "return 1;"), "回复不符合格式");

    // 要联网的：照约定的例子会多出请求，要在自己的例子里模拟
    let net =
        "const r = await net.get({ url: 'https://a.example.com/' }); return { text: r.body };";
    let mut p = maker("n", 1, &c, net);
    p.manifest.permissions.insert(
        "net.get".into(),
        serde_json::from_value(json!(["a.example.com"])).unwrap(),
    );
    fails(p.clone(), "多出的请求：net.get");
    let example = |body: &str| -> Example {
        serde_json::from_value(json!({"name": "模拟",
            "message": {"kind": "request", "capability": "text.upper@1", "args": {"text": "ab"}, "from": "x"},
            "requests": [{"capability": "net.get", "args": {"url": "https://a.example.com/"},
                "reply": {"ok": {"status": 200, "url": "https://a.example.com/", "content_type": null, "body": body}}}]}))
        .unwrap()
    };
    p.examples = vec![example("ab")];
    fails(p.clone(), "应当是 {\"text\":\"AB\"}");
    p.examples = vec![example("AB")];
    e.install(p);
}

#[test]
fn a_changed_contract_is_listed_item_by_item() {
    let e = Env::new();
    let c = upper(json!({}));
    e.enable(maker("maker", 1, &c, UPPER));
    e.enable(user("a", 1, &c));
    let mut request = to_value(&c.request);
    request["properties"]["lang"] =
        json!({"type": "string", "title": "语言", "description": "哪种语言"});
    request["properties"]["text"]["description"] = json!("任何文字");
    let new = upper(json!({"request": request, "notes": []}));
    let r = e.install(user("a", 2, &new)).review;
    let changes = r.changes.join("\n");
    for want in [
        "text.upper@1 的约定变了：请求多了“语言”：哪种语言",
        "请求里“原文”的说明从“要变的文字”改成“任何文字”",
        "去掉说明“只管英文字母”",
    ] {
        assert!(changes.contains(want), "{want}：{changes}");
    }
    assert!(r.needs_confirmation);
    // 换了号
    let two = upper(json!({"id": "text.upper@2", "title": "大写"}));
    let r = e.install(user("a", 3, &two)).review;
    let changes = r.changes.join("\n");
    assert!(
        changes.contains("text.upper@1 换成了 text.upper@2：名字从“变成大写”改成“大写”"),
        "{changes}"
    );
    // 说明没变、别的变了，也说一句
    let mut request = to_value(&c.request);
    request["properties"]["text"]["maxLength"] = json!(5);
    let r = e
        .install(user("a", 4, &upper(json!({"request": request}))))
        .review;
    assert!(r.changes.join("\n").contains("格式有别的变化"));
}

use crate::capability::to_value;

#[test]
fn the_ledger_says_which_contract_and_who_did_it() {
    let e = Env::new();
    let c = upper(json!({}));
    e.enable(maker("maker", 1, &c, UPPER));
    e.enable(user("a", 1, &c));
    let d = e.trigger("a");
    let o = &d.operations[0];
    let r = o.contract.as_ref().unwrap();
    assert_eq!((r.ours, r.handled_by.as_deref()), (false, Some("maker")));
    assert_eq!(
        (r.title.as_deref(), &r.sha256),
        (Some("变成大写"), &c.sha256())
    );
    let run = d.entry.run_id.unwrap();
    let what = crate::contents::ContentScope::Run(run);
    e.run(Command::DeleteContents { what });
    let Response::Run(d) = e.run(Command::Run { run }) else {
        panic!()
    };
    let r = d.operations[0].contract.as_ref().unwrap();
    // 名字、校验和、谁定的、由谁实现都留着
    assert_eq!((r.title.as_deref(), &r.sha256), (None, &c.sha256()));
    assert_eq!(r.handled_by.as_deref(), Some("maker"));
}

#[test]
fn types_come_from_the_contract() {
    let e = Env::with(|o| o.check_types = true);
    let c = upper(json!({}));
    let check = |body: &str| {
        let m = json!({"permissions": {"text.upper@1": true}});
        let p = with(package("a", 1, m, &actor(body)), &[&c]);
        match e.run(Command::Check { package: p.into() }) {
            Response::Checked(r) => r.problems.join("\n"),
            r => panic!("{r:?}"),
        }
    };
    assert_eq!(
        check("const r = await request('text.upper@1', { text: 'a' }); return r.text.length + '';"),
        ""
    );
    assert!(check("await request('text.upper@1', { txt: 'a' });").contains("txt"));
    assert!(check("return (await request('text.upper@1', { text: 'a' })).body;").contains("body"));
    assert!(check("await request('text.lower@1', { text: 'a' });").contains("text.lower@1"));
    // 实现者：参数有类型
    let typed = "if (message.kind !== 'request') return; const reply: AppCapabilities['text.upper@1']['reply'] = { text: message.args.text.toUpperCase() }; return reply;";
    let p = maker("m", 1, &c, typed);
    let Response::Checked(r) = e.run(Command::Check { package: p.into() }) else {
        panic!()
    };
    assert!(
        r.problems.is_empty() && r.examples[0].problems.is_empty(),
        "{r:?}"
    );
}

/// 约定是外来的：说明里有注释结尾、字段名怪、写法复杂，生成的声明也要对。
#[test]
fn strange_contracts_still_give_valid_types() {
    let e = Env::with(|o| o.check_types = true);
    let field = |s: Value| {
        let mut s = s;
        s["title"] = json!("名 */ let x: = 1;");
        s["description"] = json!("说明 */ }");
        s
    };
    let c = upper(json!({
        "title": "怪 */ declare", "examples": [],
        "request": {"type": "object", "properties": {
            "a-b \"c": field(json!({"$ref": "#/$defs/x"})),
            "2": field(json!({"allOf": [{"type": "string"}]})),
            "d": field(json!({"type": "array"})),
            "e": field(json!({"enum": ["*/", {"x": 1}]})),
            "f": field(json!({"type": "object"})),
            "g": field(json!({"anyOf": [{"type": "string"}, {"type": "null"}]})),
        }, "$defs": {"x": {"type": "string"}}},
        "reply": true,
    }));
    let m = json!({"permissions": {"text.upper@1": true}});
    let body = "await request('text.upper@1', { 'a-b \"c': 'x', '2': 'y', d: [1], e: 'z', f: { any: 1 }, g: null });";
    let p = with(package("a", 1, m, &actor(body)), &[&c]);
    let Response::Checked(r) = e.run(Command::Check { package: p.into() }) else {
        panic!()
    };
    assert!(r.problems.is_empty(), "{:?}", r.problems);
}

#[test]
fn a_folder_without_the_contract_says_how_to_get_it() {
    let dir = tempfile::tempdir().unwrap();
    let c = upper(json!({}));
    let p = user("a", 1, &c);
    let write = |name: &str, v: String| {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, v).unwrap();
    };
    write("manifest.json", to_value(&p.manifest).to_string());
    write("main.ts", p.sources["main"].clone());
    let m = Package::read_dir(dir.path()).unwrap_err();
    assert!(
        m.contains("缺少 text.upper@1 的约定") && m.contains("contracts add"),
        "{m}"
    );
    write(
        "contracts/text.upper@1.json",
        serde_json::to_string_pretty(&c).unwrap(),
    );
    write("contracts/types.d.ts", "随便".into());
    assert_eq!(Package::read_dir(dir.path()).unwrap(), p);
    // 只补 wishledger 定的
    let mut p2 = with(p, &[]);
    p2.fill(&catalog(std::slice::from_ref(&c)));
    assert_eq!(p2.contracts["text.upper@1"], c);
}

/// 把内容交给别人处理的能力：`file` 是二进制的，`note` 是文字，`text` 是拿回来的。
fn secret_text(id: &str) -> ContractFile {
    let field = |t: &str, more: Value| {
        let mut v = json!({"type": "string", "title": t, "description": format!("{t}的内容")});
        for (k, x) in more.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    serde_json::from_value(json!({
        "id": id, "title": "读出文字",
        "request": {"type": "object", "additionalProperties": false, "properties": {
            "file": field("文件", json!({"contentEncoding": "base64", "unrecorded": true})),
            "note": field("备注", json!({}))}},
        "reply": {"type": "object", "additionalProperties": false, "required": ["text"], "properties": {
            "text": field("文字", json!({"unrecorded": true}))}},
    }))
    .unwrap()
}

/// 数据目录里的全部文件，包括数据库的日志。
fn on_disk(e: &Env) -> Vec<u8> {
    let mut out = vec![];
    for f in fs::read_dir(&e.options.data_dir).unwrap() {
        let p = f.unwrap().path();
        if p.is_file() {
            out.extend(fs::read(p).unwrap());
        }
    }
    out
}

fn has(all: &[u8], text: &str) -> bool {
    all.windows(text.len()).any(|w| w == text.as_bytes())
}

#[test]
fn unrecorded_fields_never_reach_the_ledger() {
    let c = secret_text("doc.text@1");
    let own = secret_text("own.text@1");
    let ours = catalog(std::slice::from_ref(&c));
    let e = Env::with(move |o| o.contracts = ours);
    // base64 的“zqfile-contract”
    let file = "enFmaWxlLWNvbnRyYWN0";
    let body = "if (message.kind !== 'request') return; const a = message.args as any; if (a.note === 'bad') return { txt: 'zq' + 'reply-wrong' }; return { text: 'zq' + 'reply-' + a.file };";
    e.enable(maker("maker", 1, &c, body));
    e.enable(maker("own-maker", 1, &own, body));
    let ask = |app: &str, c: &ContractFile| {
        let body = format!(
            "if (!(await state.get({{key: 'on'}})).value) {{ await state.set({{key: 'on', value: true}}); return; }}
             // 分开写：源码也在数据目录里
             const file = 'enFmaWxl' + 'LWNvbnRyYWN0';
             const r = await request('{0}', {{ file, note: 'zqnote' }});
             let n = 0;
             for (const a of [{{ file, note: 'bad' }}, {{ file, other: 'zq' + 'other' }}]) {{
               try {{ await request('{0}', a as any); }} catch {{ n++; }}
             }}
             return r.text.length + ' ' + n;",
            c.id
        );
        let m = json!({"permissions": {&c.id: true, "state": true}});
        e.enable(with(package(app, 1, m, &actor(&body)), &[c]));
        e.trigger(app)
    };
    let d = ask("user", &c);
    assert_eq!(says(&d), "28 2");
    let sum = crate::builtin::changes::sha256(b"zqfile-contract");
    let want = format!("（15 字节，没有记入账本，sha256 {sum}）");
    let asked: Vec<_> = (d.operations.iter())
        .filter(|o| o.capability == "doc.text@1")
        .collect();
    assert_eq!(asked[0].args["file"], want);
    assert_eq!(asked[0].args["note"], "zqnote");
    let all = on_disk(&e);
    assert!(has(&all, "zqnote") && has(&all, &sum));
    for text in [file, "zqfile-", "zqreply-", "zqother"] {
        assert!(!has(&all, text), "{text}");
    }
    // 自带的约定标了也照样记
    ask("own-user", &own);
    assert!(has(&on_disk(&e), "zqreply-enFm"));
    let c = contract(&e, Some("own-user"), "own.text@1");
    let how = c.request[0].unrecorded.as_ref().unwrap();
    assert!(how.contains("照样原样记"));
}

#[test]
fn what_is_handed_over_is_shown_before_approval() {
    use crate::approver::Choice;
    let c = secret_text("doc.text@1");
    let e = Env::with(can_answer);
    e.enable(maker(
        "maker",
        1,
        &c,
        "if (message.kind !== 'request') return; return { text: 'ok' };",
    ));
    let ask = |app: &str, file: &str, note: &str| {
        let body = format!(
            "if (!(await state.get({{key: 'on'}})).value) {{ await state.set({{key: 'on', value: true}}); return; }}
             await request('doc.text@1', {{ file: {file}, note: {note} }});"
        );
        let m = json!({"permissions": {"doc.text@1": true, "state": true}});
        e.enable(with(package(app, 1, m, &actor(&body)), &[&c]));
        e.run(Command::SetPermission {
            app: app.into(),
            of: "doc.text@1".into(),
            choice: Choice::Ask,
            seen: None,
            per_day: None,
            lasts: None,
            only_action: None,
            active: false,
        });
        std::thread::scope(|s| {
            let run = s.spawn(|| e.trigger(app));
            let p = wait_pending(&e);
            e.run(answer(&p, false));
            run.join().unwrap();
            p
        })
    };
    // 很大的二进制内容写明大小和校验和，照样可以批准，原文不给界面
    let p = ask("big", "'AAEC'.repeat(50000)", "'x'");
    assert!(!p.truncated);
    assert_eq!(p.fields[0].binary.as_ref().unwrap().bytes, 150_000);
    assert_eq!(p.fields[0].title.as_deref(), Some("文件"));
    assert_eq!(p.fields[1].text.as_deref(), Some("x"));
    assert!(!to_value(&p).to_string().contains("AAECAAEC"));
    assert_eq!(
        p.contract.unwrap().handled_by.as_deref(),
        Some("maker：没有任何权限：拿不到你的文件，不能联网，也留不下内容")
    );
    // 解开是文字的，当文字显示
    let p = ask(
        "hidden",
        "'5L2g5aW977yM6L+Z6YeM6JeP5LqG5LiA5q616K+d44CC'",
        "'x'",
    );
    assert_eq!(p.fields[0].text.as_deref(), Some("你好，这里藏了一段话。"));
    // 文字太长只能拒绝
    assert!(ask("long", "'AAEC'", "'字'.repeat(40000)").truncated);
}

#[test]
fn time_spent_in_another_app_is_not_charged() {
    let busy = "if (message.kind !== 'request') return; const end = 60; let n = 0; for (let i = 0; i < end; i++) { for (let j = 0; j < 100000; j++) n += j; await time.now(); } return { text: 'ok' };";
    let c = secret_text("doc.text@1");
    let env = |app_run_time| {
        let e = Env::with(move |o| {
            o.limits.run_time = Duration::from_secs(20);
            o.limits.app_run_time = app_run_time;
        });
        e.enable(maker("maker", 1, &c, busy));
        let body = "if (!(await state.get({key: 'on'})).value) { await state.set({key: 'on', value: true}); return; }
            try { for (let i = 0; i < 2; i++) await request('doc.text@1', {}); return 'ok'; } catch (e) { return (e as RequestError).code + '：' + (e as RequestError).message; }";
        let m = json!({"permissions": {"doc.text@1": true, "state": true}});
        e.enable(with(package("user", 1, m, &actor(body)), &[&c]));
        e
    };
    let d = env(Duration::from_secs(600)).trigger("user");
    assert_eq!(says(&d), "ok");
    // 另设的上限到了，就不再请求
    let d = env(Duration::from_millis(1)).trigger("user");
    assert!(
        says(&d).starts_with("limit_exceeded：这次运行等别的应用已经超过"),
        "{}",
        says(&d)
    );
}

/// 没等到答复的请求也要存下来，等用户之后批准。
#[test]
fn a_late_answer_follows_the_contract_too() {
    use crate::{approver::Choice, unanswered::Unanswered};
    let c = secret_text("doc.text@1");
    let own = secret_text("own.text@1");
    let ours = catalog(std::slice::from_ref(&c));
    let e = Env::with(move |o| {
        can_answer(o);
        o.reachable = Arc::new(|| false);
        o.contracts = ours;
    });
    let reply = "if (message.kind !== 'request') return; return { text: 'ok' };";
    e.enable(maker("maker", 1, &c, reply));
    e.enable(maker("own-maker", 1, &own, reply));
    let miss = |app: &str, c: &ContractFile| -> Unanswered {
        // 分开写：源码也在数据目录里
        let body = format!(
            "if ((message as any).source !== 'manual/main') return;
             await request('{}', {{ file: 'enFmaWxl' + 'LWNvbnRyYWN0', note: 'zqnote' }});",
            c.id
        );
        let m = json!({"permissions": {&c.id: true}});
        e.enable(with(package(app, 1, m, &actor(&body)), &[c]));
        super::switches::choose(&e, app, &c.id, Choice::Ask);
        e.trigger(app);
        late(&e).into_iter().find(|x| x.app == app).unwrap()
    };
    fn late(e: &Env) -> Vec<Unanswered> {
        match e.run(Command::Unanswered {}) {
            Response::Unanswered(v) => v,
            r => panic!("{r:?}"),
        }
    }
    let rerun = |x: &Unanswered| Command::Rerun {
        request: x.request.id,
        digest: x.request.digest.clone(),
        allow: true,
    };
    // 约定写明不记账的：不存，所以只能重新运行、到时再问
    let x = miss("user", &c);
    assert!(x.ask_again.as_ref().unwrap().contains("不记账"), "{x:?}");
    let file = x.request.fields[0].text.as_ref().unwrap();
    assert!(file.contains("没有记入账本"), "{file}");
    assert_eq!(x.request.fields[1].text.as_deref(), Some("zqnote"));
    let all = on_disk(&e);
    assert!(has(&all, "zqnote"));
    for text in ["enFmaWxlLWNvbnRyYWN0", "zqfile-"] {
        assert!(!has(&all, text), "{text}");
    }
    assert_eq!(e.fail(rerun(&x)).code, CommandErrorCode::Invalid);

    // 应用自己的约定照样存，可以批准；它换了版本、换了应用来做就再问，哪怕名称、权限都一样
    let mut x = miss("own-user", &own);
    assert_eq!(x.ask_again, None);
    let mut asked_again = |id: &str, version: u32| {
        let by = x.request.contract.clone().unwrap();
        e.run(rerun(&x));
        let y = late(&e).into_iter().find(|x| x.app == "own-user").unwrap();
        assert_ne!(y.request.id, x.request.id);
        let now = y.request.contract.clone().unwrap();
        assert_eq!(
            (now.by_app.as_deref(), now.by_version),
            (Some(id), Some(version))
        );
        assert_eq!(now.handled_by, by.handled_by);
        x = y;
    };
    e.enable(maker("own-maker", 2, &own, reply));
    asked_again("own-maker", 2);
    let mut other = maker("other", 1, &own, reply);
    other.manifest.name = "own-maker".into();
    e.enable(other);
    super::providers::select(&e, &own, "other");
    asked_again("other", 1);
    let y = x;
    let Response::Triggered(d) = e.run(rerun(&y)) else {
        panic!()
    };
    assert_eq!(d.operations[0].status, OperationStatus::Succeeded, "{d:#?}");
}
