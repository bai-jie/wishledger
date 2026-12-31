//! 当场选定：用户在界面里选了哪个文件，应用就只在那一次里读得到那一个。

use super::{
    optional::{Say, during},
    switches::choose,
    unanswered::only,
    *,
};
use crate::{
    approver::Choice,
    auto_allowed::{AutoWhat, Really},
    builtin::edit::base64,
    picking::PickedFile,
    types::Resource,
};

const READ: &str = "fs.read:picked:file";
const SECRET_TEXT: &str = "选中的内容-zq";

/// `a.name` 是要读的，用空格分开；读到的是内容或错误。
const CODE: &str = "const one = async (path: string): Promise<string> => {
    try {
      if (path === 'values') return (globalThis as any).given;
      if (path.startsWith('raw=')) return String((await fs.read_raw({ path: path.slice(4) })).size);
      if (path.startsWith('len=')) return String((await fs.read({ path: path.slice(4) })).content.length);
      if (path.startsWith('move=')) return (await fs.move({ from: path.slice(5), to: '~/Downloads/x' })).to;
      return (await fs.read({ path })).content;
    } catch (e: any) { return `${e.code}: ${e.message}`; } };
  const all = async (paths: string) => {
    const out: string[] = [];
    for (const p of paths.split(' ')) out.push(await one(p));
    return out.join('|'); };
  export async function view(): Promise<View> { return { type: 'form', action: { name: 'go' }, submit: '看', fields: [{ name: 'doc', label: '文件', kind: 'file' }] }; }
  export async function act(a: UiAction) { (globalThis as any).given = JSON.stringify(a.values); return await all(a.name); }
  export default async function main() { return await all('picked:doc'); }";

fn app(more: Value) -> Package {
    let mut m = json!({
        "ui": {"actor": "main"},
        "permissions": {"fs.read": [{"picked": "file"}], "fs.read_raw": [{"picked": "file"}], "fs.move": ["~/Downloads"]},
    });
    for (k, v) in more.as_object().unwrap() {
        m[k] = v.clone();
    }
    package("pick", 1, m, CODE)
}

fn ready(f: impl FnOnce(&mut SystemOptions)) -> Env {
    let e = Env::with(|o| {
        can_answer(o);
        f(o);
    });
    e.enable(app(json!({})));
    e
}

fn file(name: &str, content: &[u8]) -> PickedFile {
    PickedFile {
        name: name.into(),
        data: base64(content),
    }
}

/// 在 `doc` 里选了 `f`，然后点一下。
fn tap(what: &str, f: Option<PickedFile>) -> Command {
    Command::AppAct {
        app: "pick".into(),
        version: 1,
        action: what.into(),
        data: Value::Null,
        values: [("doc".into(), String::new())].into(),
        label: "看".into(),
        tap: Some("t-1".into()),
        picked: f.map(|f| ("doc".into(), f)).into_iter().collect(),
    }
}

fn click(e: &Env, what: &str, f: Option<PickedFile>) -> RunDetail {
    match e.run(tap(what, f)) {
        Response::Triggered(d) => *d,
        r => panic!("{r:?}"),
    }
}

/// 数据目录里哪些文件有这段文字。
fn left(e: &Env, text: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut dirs = vec![e.options.data_dir.clone()];
    while let Some(d) = dirs.pop() {
        for f in fs::read_dir(d).unwrap().flatten() {
            let p = f.path();
            match p.is_dir() {
                true => dirs.push(p),
                false => {
                    let all = fs::read(&p).unwrap_or_default();
                    if all.windows(text.len()).any(|w| w == text.as_bytes()) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

#[test]
fn only_the_picked_file_and_only_once() {
    let e = ready(|_| {});
    e.file("别的.txt", "没选的");
    let f = || {
        Some(file(
            "/home/u/私事/账单\u{202e}.txt",
            SECRET_TEXT.as_bytes(),
        ))
    };
    let d = click(&e, "values picked:doc raw=picked:doc", f());
    let size = SECRET_TEXT.len();
    // 只有文件名：没有路径，也没有会骗人的字符
    let want = format!("{{\"doc\":\"账单.txt\"}}|{SECRET_TEXT}|{size}");
    assert_eq!(says(&d), want);
    let o = &d.operations[0];
    assert_eq!(o.summary, "读取 你选的 账单.txt");

    // 别的文件、别的字段、别的能力都不行
    let all = |what: &str| -> Vec<String> {
        let d = click(&e, what, f());
        says(&d).split('|').map(str::to_string).collect()
    };
    let r = all("~/Downloads/别的.txt picked:other picked:/etc/hosts picked:doc");
    assert!(r[0].starts_with("denied: "), "{r:?}");
    assert!(r[1].starts_with("not_found: "), "{r:?}");
    assert!(r[2].starts_with("not_found: "), "{r:?}");
    assert_eq!(r[3], SECRET_TEXT);
    let r = all("move=picked:doc");
    assert!(
        !r[0].contains("Downloads/x") && r[0].contains(": "),
        "{r:?}"
    );

    // 下一次就没有了
    let d = click(&e, "picked:doc", None);
    assert!(says(&d).starts_with("not_found: "), "{}", says(&d));

    // 应用自己没有留下，内容就哪里都没有
    let e = ready(|_| {});
    let d = click(&e, "len=picked:doc raw=picked:doc", f());
    assert_eq!(says(&d), format!("{}|{size}", SECRET_TEXT.chars().count()));
    let Response::Records(r) = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    }) else {
        panic!()
    };
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains(SECRET_TEXT) && !text.contains(&base64(SECRET_TEXT.as_bytes())));
    assert!(text.contains(&crate::builtin::changes::sha256(SECRET_TEXT.as_bytes())));
    assert!(!text.contains("私事"), "路径也不记");
    assert_eq!(left(&e, SECRET_TEXT), Vec::<PathBuf>::new());
    assert_eq!(left(&e, "私事"), Vec::<PathBuf>::new());
}

/// 自己运行的、没有写 `tap` 的、预演的、别的应用请求的，正在做的那一下选了文件也不给。
#[test]
fn nobody_else_gets_it() {
    let e = ready(|_| {});
    let d = e.trigger("pick");
    assert!(says(&d).starts_with("denied: "), "{}", says(&d));
    let plan = e.preview("pick");
    assert!(
        !format!("{plan:?}").contains(SECRET_TEXT) && plan.error.is_none(),
        "{plan:?}"
    );
    let mut c = tap("picked:doc", Some(file("a.txt", b"x")));
    if let Command::AppAct { tap, .. } = &mut c {
        *tap = None;
    }
    assert_eq!(e.fail(c).code, CommandErrorCode::Invalid);

    // 选了文件的那一下还没做完，别的应用自己运行、别的应用的界面操作也读不到
    let mut other = app(json!({}));
    other.manifest.id = "other".into();
    e.enable(other);
    choose(&e, "pick", READ, Choice::Ask);
    std::thread::scope(|s| {
        let t = s.spawn(|| click(&e, "picked:doc", Some(file("a.txt", b"abc"))));
        let p = wait_pending(&e);
        assert_eq!(p.resources, [Resource::Picked("a.txt".into())]);
        assert!(says(&e.trigger("other")).starts_with("denied: "));
        let mut c = tap("picked:doc", None);
        if let Command::AppAct { app, .. } = &mut c {
            *app = "other".into();
        }
        let Response::Triggered(d) = e.run(c) else {
            panic!()
        };
        assert!(says(&d).starts_with("not_found: "), "{}", says(&d));
        e.run(answer(&p, true));
        assert_eq!(says(&t.join().unwrap()), "abc");
    });
}

/// 选了文件的那一下请求别的应用做事：那边也有同样的权限，仍然读不到。
#[test]
fn an_app_asked_to_help_cannot_read_it() {
    let e = Env::with(can_answer);
    let picked = json!([{"picked": "file"}]);
    let m = json!({"provides": {"other.look": {"actor": "main"}}, "ui": {"actor": "main"},
        "permissions": {"fs.read": picked}});
    let read = "try { return (await fs.read({ path: 'picked:doc' })).content; } catch (e: any) { return e.code; }";
    let source = format!(
        "export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
         export async function act() {{ {read} }}
         export default async function main(m: Message) {{
           const said = await (async () => {{ {read} }})();
           return {{ n: 1, said }}; }}"
    );
    e.enable(package("other", 1, m, &source));
    let m = json!({"permissions": {"other.look": true, "fs.read": picked}, "ui": {"actor": "main"}, "triggers": []});
    let source = format!(
        "export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
         export async function act() {{
           const mine = await (async () => {{ {read} }})();
           return mine + '|' + (await request('other.look@1' as any, {{ n: 1 }}) as any).said; }}"
    );
    e.enable(package("pick", 1, m, &source));
    select(&e, "other.look@1", "other");
    let d = click(&e, "go", Some(file("a.txt", b"abc")));
    assert_eq!(says(&d), "abc|denied");
}

#[test]
fn sizes_are_limited() {
    let e = ready(|_| {});
    let max = 1 << 20;
    let d = click(&e, "picked:doc", Some(file("a.txt", &vec![b'a'; max + 1])));
    assert!(says(&d).starts_with("limit_exceeded: "), "{}", says(&d));
    let d = click(&e, "raw=picked:doc", Some(file("a", &vec![b'a'; max + 1])));
    assert_eq!(says(&d), (max + 1).to_string());
    let d = click(&e, "raw=picked:doc", Some(file("a", &vec![0; 3_000_000])));
    assert_eq!(says(&d), "3000000");
    // 哪种读法都读不了这么大的，一开始就不收
    let r = e.fail(tap("picked:doc", Some(file("a", &vec![0; 3_000_001]))));
    assert!(r.message.contains("超过 3 MB"), "{r:?}");
}

/// 不知道文件在哪里，私密的只能从名称和内容看。错误里不写文件名，它会记账。
#[test]
fn keys_and_hidden_files_are_refused() {
    let e = ready(|_| {});
    let key = b"note\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n";
    for (name, content) in [
        (".env", &b"x"[..]),
        ("\u{200b}.env", b"x"),
        ("id_ed25519", b"x"),
        ("a.kdbx", b"x"),
        ("说明.txt", key),
        ("a.txt", b"PuTTY-User-Key-File-3: ssh-ed25519"),
    ] {
        let r = e.fail(tap("picked:doc", Some(file(name, content))));
        assert!(r.message.contains("应用不能读"), "{name} {r:?}");
        assert!(!r.message.contains(name), "{r:?}");
    }
    let d = click(&e, "values", Some(file("a/\u{202e}", b"x")));
    assert!(says(&d).contains("没有名字"), "{}", says(&d));
}

/// 清单里没有写的读法不行；没有写的应用根本收不到。
#[test]
fn the_manifest_has_to_say_so() {
    let e = Env::with(can_answer);
    e.enable(app(
        json!({"permissions": {"fs.read_raw": [{"picked": "file"}]}}),
    ));
    let d = click(&e, "picked:doc raw=picked:doc", Some(file("a.txt", b"abc")));
    assert!(says(&d).starts_with("denied: "), "{}", says(&d));
    assert!(says(&d).ends_with("|3"), "{}", says(&d));

    let e = Env::with(can_answer);
    let plain =
        "export async function view(): Promise<View> { return { type: 'text', text: 'x' }; }
        export async function act() {}";
    let m = json!({"ui": {"actor": "main"}, "triggers": [], "permissions": {"state": true}});
    e.enable(package("pick", 1, m, plain));
    let r = e.fail(tap("picked:doc", Some(file("a.txt", b"abc"))));
    assert!(r.message.contains("清单里没有写"), "{r:?}");

    let wrong = |m: Value| {
        let p = app(m);
        p.manifest.validate().unwrap_err()
    };
    let picked = json!([{"picked": "file"}]);
    for c in ["fs.list", "fs.move", "fs.create"] {
        let e = wrong(json!({"permissions": {c: picked}}));
        assert!(e.contains("只能读"), "{e}");
    }
    let e = wrong(json!({"permissions": {"fs.read": picked}, "ui": null}));
    assert!(e.contains("要有 ui"), "{e}");
    let e = wrong(json!({"optional": {"a": {"title": "看文件", "permissions": [READ]}}}));
    assert!(e.contains("不能写进 optional"), "{e}");
    // 只能选文件，不能指定是哪个
    let bad = json!({"permissions": {"fs.read": [{"picked": "~/a.txt"}]}});
    assert!(serde_json::from_value::<PermissionSpecs>(bad).is_err());
}

#[derive(serde::Deserialize)]
struct PermissionSpecs {
    #[allow(dead_code)]
    permissions: BTreeMap<String, crate::manifest::PermissionSpec>,
}

/// 权限开关照样管用；不靠手机的“所有文件”权限。
#[test]
fn the_switch_still_works() {
    let e = Env::with(|o| {
        can_answer(o);
        o.file_access = Arc::new(|| Err("没有文件权限".into()));
    });
    let picked = json!([{"picked": "file"}]);
    e.enable(app(
        json!({"permissions": {"fs.read": picked, "fs.read_raw": picked}}),
    ));
    let f = || Some(file("账单.txt", b"abc"));
    let r = e.permissions("pick");
    let i = r.items.iter().find(|i| i.key == READ).unwrap();
    assert!(
        i.scope.as_ref().unwrap().contains("只有选的那一次"),
        "{i:?}"
    );
    assert!(!i.about.contains("子文件夹"), "{i:?}");
    assert_eq!(i.choice, Choice::Allow);
    assert!(
        r.permissions
            .iter()
            .any(|p| p.contains("你在它的界面里选的"))
    );
    assert!(!r.permissions.iter().any(|p| p.starts_with("picked")));

    assert_eq!(says(&click(&e, "picked:doc", f())), "abc");
    choose(&e, "pick", READ, Choice::Ask);
    let (d, asked) = during(&e, tap("picked:doc", f()), &[Say::Once]);
    assert_eq!((says(&d), asked.len()), ("abc", 1));
    assert_eq!(asked[0].summary, "读取 你选的 账单.txt");
    assert!(!json!(asked).to_string().contains("abc"));
    choose(&e, "pick", READ, Choice::Deny);
    // 收紧了读内容，换一种读法也一样
    let d = click(&e, "picked:doc raw=picked:doc", f());
    assert_eq!(says(&d).matches("denied: ").count(), 2, "{}", says(&d));
}

#[test]
fn it_is_listed_as_allowed_without_asking() {
    let e = ready(|_| {});
    let Response::AutoAllowed(a) = e.run(Command::AutoAllowed {}) else {
        panic!()
    };
    let i = (a.apps.iter().flat_map(|a| &a.items))
        .find(|i| matches!(&i.what, AutoWhat::Permission { key, .. } if key == READ))
        .unwrap();
    assert_eq!(i.really, Really::Auto, "{i:?}");
}

/// 能读选的文件又能联网、问模型，启用前要提醒。
#[test]
fn the_ways_out_are_told() {
    let e = Env::with(can_answer);
    e.install(app(json!({
        "permissions": {"fs.read": [{"picked": "file"}], "net.send": ["a.example.com"]},
        "llm_uses": {"sum": {"title": "总结"}},
    })));
    let r = e.permissions("pick");
    let has = |t: &str| r.risks.iter().any(|x| x.contains(t));
    assert!(has("读到的内容可能发给 a.example.com"), "{:?}", r.risks);
    assert!(has("读到的文件内容会发给你选的模型服务"), "{:?}", r.risks);
}

/// 没等到答复：文件没有留着，不能重新运行，要重新选。
#[test]
fn a_missed_question_does_not_keep_the_file() {
    let e = ready(|o| o.reachable = Arc::new(|| false));
    choose(&e, "pick", READ, Choice::Ask);
    let d = click(
        &e,
        "picked:doc",
        Some(file("a.txt", SECRET_TEXT.as_bytes())),
    );
    assert!(says(&d).starts_with("denied: "), "{}", says(&d));
    let x = only(&e);
    assert!(x.blocked.as_ref().unwrap().contains("重新选"), "{x:?}");
    assert_eq!(left(&e, SECRET_TEXT), Vec::<PathBuf>::new());
}

#[test]
fn examples_pick_by_name() {
    let e = Env::with(can_answer);
    let check = |examples: Value| {
        let mut p = app(json!({}));
        p.examples = serde_json::from_value(examples).unwrap();
        match e.run(Command::Check { package: p.into() }) {
            Response::Checked(r) => json!(r).to_string(),
            r => panic!("{r:?}"),
        }
    };
    let read = |path: &str| {
        json!([{"capability": "fs.read", "args": {"path": path},
        "reply": {"ok": {"content": "正文", "total_lines": 1, "encoding": "utf-8"}}}])
    };
    let steps = |values: Value, path: &str| json!([{"name": "选", "steps": [{"act": {"name": "go"}, "values": values, "requests": read(path)}]}]);
    let r = check(json!([{"name": "自己", "requests": read("picked:doc")}]));
    assert!(r.contains("自己运行时一定读不到"), "{r}");
    let r = check(steps(json!({"doc": "/etc/a.txt"}), "picked:doc"));
    assert!(r.contains("填不了"), "{r}");
    let mut p = app(json!({"triggers": []}));
    p.sources.insert(
        "main".into(),
        "export async function view(): Promise<View> { return { type: 'form', action: { name: 'go' }, submit: '看', fields: [{ name: 'doc', label: '文件', kind: 'file', required: true }] }; }
         export async function act(a: UiAction) { return (await fs.read({ path: 'picked:doc' })).content; }".into(),
    );
    p.examples = serde_json::from_value(steps(json!({"doc": "账单.txt"}), "picked:doc")).unwrap();
    e.install(p.clone());
    // 清单里没有写，界面就用不了
    p.manifest.permissions.remove("fs.read");
    p.manifest.permissions.remove("fs.read_raw");
    let r = e.fail(Command::Install { package: p.into() });
    assert!(r.message.contains("{\"picked\": \"file\"}"), "{r:?}");
}

/// 要照片的字段：只能是 file，能看它的权限也要写；自动试的时候交的是图片的文件名。
#[test]
fn a_photo_is_a_picked_picture() {
    let e = Env::with(can_answer);
    let with = |permission: &str, field: &str| {
        let mut p = app(json!({"triggers": [], "permissions": {permission: [{"picked": "file"}]}}));
        p.sources.insert(
            "main".into(),
            format!(
                "export async function view(): Promise<View> {{ return {{ type: 'form', action: {{ name: 'go' }}, submit: '记', fields: [{{ name: 'bill', label: '收据', {field}, photo: true, required: true }}] }}; }}
                 export async function act(a: UiAction) {{ if (!a.values.bill.endsWith('.jpg')) throw new Error('不是图片：' + a.values.bill); return a.values.bill; }}"
            ),
        );
        Command::Install { package: p.into() }
    };
    let r = e.fail(with("fs.read_image", "kind: 'text'"));
    assert!(r.message.contains("photo 只能和 kind"), "{r:?}");
    let r = e.fail(with("fs.read", "kind: 'file'"));
    let want = "\"fs.read_image\": [{\"picked\": \"file\"}]";
    assert!(r.message.contains(want), "{r:?}");
    e.run(with("fs.read_image", "kind: 'file'"));
}
