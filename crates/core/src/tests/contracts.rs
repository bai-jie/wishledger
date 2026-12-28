//! 能力的约定：按内容配对，谁定的，用例子核对，换版本时列出不同。

use super::*;
use crate::{
    contract::{Contract, FoundContract},
    contract_file::{Catalog, List, Listed},
};

/// “把一句话变成大写”。
fn upper(change: Value) -> ContractFile {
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
fn catalog(all: &[ContractFile]) -> Arc<Catalog> {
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

const UPPER: &str = "if (message.kind !== 'request') return; const { text } = message.args as any; return { text: text.toUpperCase() };";

fn with(mut p: Package, all: &[&ContractFile]) -> Package {
    p.contracts = all.iter().map(|c| (c.id.clone(), (*c).clone())).collect();
    p
}

/// 实现它的应用。
fn maker(id: &str, version: u32, c: &ContractFile, body: &str) -> Package {
    let m = json!({"triggers": [], "provides": {&c.id: {"actor": "main"}}});
    with(package(id, version, m, &actor(body)), &[c])
}

/// 请求它的应用。
fn user(id: &str, version: u32, c: &ContractFile) -> Package {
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
    e.finish_pending("other");
    assert!(says(&e.trigger("other")).contains("没有启用中的应用实现"));
    e.enable(user("same", 1, &c));
    assert_eq!(says(&e.trigger("same")), "HI");
    // 同名不同内容的可以并存，各找各的
    e.enable(maker("maker2", 1, &other, UPPER));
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
    assert!(!good.own && good.set_by == "wishledger" && good.handled_by == "maker：没有任何权限");
    assert_eq!(good.request[0].title.as_deref(), Some("原文"));
    assert!(good.remarks[0].contains("1 个例子核对过"));
    let fake = contract(&e, Some("fake"), "text.upper@1");
    assert!(fake.own && fake.handled_by.contains("没有应用实现"));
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
