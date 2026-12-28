//! 应用读取用户选定的文件夹：范围、私密位置、上限、选文件夹和权限说明。

use std::os::unix::fs::symlink;

use super::{models::Fake, *};

/// 能读 `folder` 设置、也能在下载文件夹里移动的应用。`body` 只在触发时跑。
fn reader(id: &str, extra: Value, body: &str) -> Package {
    let mut m = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {
            "fs.list": [{"setting": "folder"}], "fs.read": [{"setting": "folder"}],
            "fs.move": ["~/Downloads"], "state": true
        }
    });
    m.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let code = format!(
        "const folder = context.settings.folder;
         const tried = async (f: () => Promise<any>) => {{ try {{ return JSON.stringify(await f()); }} catch (e) {{ return e.code + '：' + e.message; }} }};
         if (!(await state.get({{key: 'on'}})).value) {{ await state.set({{key: 'on', value: true}}); return; }}
         {body}"
    );
    package(id, 1, m, &actor(&code))
}

fn choose(e: &Env, app: &str, folder: &str) -> Result<Response, CommandError> {
    e.sys().execute(Command::SetSettings {
        app: app.into(),
        values: [("folder".to_string(), folder.to_string())].into(),
    })
}

/// 装好、选好文件夹、启用，再运行一次。
fn read_in(e: &Env, id: &str, folder: &str, body: &str) -> RunDetail {
    e.install(reader(id, json!({}), body));
    choose(e, id, folder).unwrap();
    e.finish_pending(id);
    e.trigger(id)
}

#[test]
fn apps_read_the_folder_the_user_chose() {
    let e = Env::new();
    let long = "一行\n".repeat(3000);
    fs::create_dir_all(e.dl("子/深")).unwrap();
    e.file("a.md", "第一行\n特征私密\n第三行\n");
    e.file("子/深/长.txt", &long);
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "const a = await fs.read({ path: folder + '/a.md' });
         const part = await fs.read({ path: folder + '/a.md', first_line: 2, lines: 1 });
         const b = await fs.read({ path: folder + '/子/深/长.txt' });
         return [a.content.length, a.total_lines, part.content.length, b.content.length, b.total_lines].join();",
    );
    // 不写行数就读到底，不会悄悄少给
    assert_eq!(says(&d), "13,3,5,9000,3000");
    assert!(
        d.entry.summary.contains("读取文件 3 次"),
        "{}",
        d.entry.summary
    );
    assert!(d.entry.flags.contains(&Flag::FirstSeen));
    // 读到的内容不进账本
    let Response::Records(r) = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    }) else {
        panic!()
    };
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains("特征私密") && text.contains("没有记入账本"));
}

#[test]
fn reading_cannot_leave_the_chosen_folder() {
    let e = Env::new();
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("别处")).unwrap();
    fs::create_dir_all(e.dl("in")).unwrap();
    write_old(&home.join("别处/s.txt"), "秘密");
    write_old(&home.join("Downloads/out.txt"), "外面");
    symlink(home.join("别处/s.txt"), e.dl("in/file")).unwrap();
    symlink(home.join("别处"), e.dl("in/dir")).unwrap();
    symlink(e.dl("in/ok.txt"), e.dl("in/link")).unwrap();
    e.file("in/ok.txt", "好");
    let d = read_in(
        &e,
        "r",
        "~/Downloads/in",
        &format!(
            "const out = [];
             for (const p of ['~/别处/s.txt', '{}/别处/s.txt', folder + '/../out.txt', folder + '/file', folder + '/dir/s.txt', '/etc/hostname'])
               out.push((await tried(() => fs.read({{ path: p }}))).split('：')[0]);
             out.push((await tried(() => fs.list({{ dir: folder + '/dir' }}))).split('：')[0]);
             out.push((await fs.read({{ path: folder + '/link' }})).content);
             return out.join();",
            home.display()
        ),
    );
    assert_eq!(
        says(&d),
        "denied,denied,denied,denied,denied,denied,denied,好"
    );
}

/// 批准之后，路径上的目录被换成指到外面的符号链接。
#[test]
fn a_folder_swapped_after_approval_is_not_followed() {
    use crate::approver::ASK_USER;
    let e = Env::with(can_answer);
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("别处")).unwrap();
    fs::create_dir_all(e.dl("sub")).unwrap();
    write_old(&home.join("别处/a.txt"), "秘密");
    e.file("sub/a.txt", "好");
    e.install(reader(
        "r",
        json!({}),
        "return await tried(() => fs.read({ path: folder + '/sub/a.txt' }));",
    ));
    choose(&e, "r", "~/Downloads").unwrap();
    e.finish_pending("r");
    e.run(Command::AddRule {
        rule: serde_json::from_value(json!({
            "outcome": {"ask": {"capability": ASK_USER}}, "capability": "fs.read"
        }))
        .unwrap(),
    });
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("r"));
        let p = wait_pending(&e);
        fs::rename(e.dl("sub"), e.dl("old")).unwrap();
        symlink(home.join("别处"), e.dl("sub")).unwrap();
        e.run(Command::Answer {
            id: p.id,
            digest: p.digest,
            allow: true,
            note: String::new(),
        });
        let d = t.join().unwrap();
        assert!(says(&d).starts_with("changed："), "{}", says(&d));
    });
}

#[test]
fn private_places_stay_unreadable_inside_the_folder() {
    // 数据目录放在选定的文件夹里
    let e = Env::with(|o| o.data_dir = o.home.join("Downloads/wl-data"));
    for d in [".ssh", "项目/.git"] {
        fs::create_dir_all(e.dl(d)).unwrap();
    }
    for f in [
        ".env",
        ".ssh/config",
        "项目/.git/config",
        "id_ed25519",
        "证书.PEM",
        "密码.kdbx",
    ] {
        e.file(f, "特征私密");
    }
    fs::write(e.options.data_dir.join("secrets.json"), "{}").unwrap();
    symlink(e.dl(".env"), e.dl("看起来普通.txt")).unwrap();
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "const out = [];
         for (const p of ['.env', '.ssh/config', '项目/.git/config', 'id_ed25519', '证书.PEM', '密码.kdbx', '看起来普通.txt', 'wl-data/secrets.json'])
           out.push((await tried(() => fs.read({ path: folder + '/' + p }))).split('：')[0]);
         for (const p of ['.ssh', '项目/.git', 'wl-data'])
           out.push((await tried(() => fs.list({ dir: folder + '/' + p }))).split('：')[0]);
         // 不能先移出来或改名再读，也不能放进去
         for (const [from, to] of [['.env', 'env.txt'], ['.ssh/config', 'c.txt'], ['id_ed25519', 'k.txt'], ['证书.PEM', '.ssh/x']])
           out.push((await tried(() => fs.move({ from: folder + '/' + from, to: folder + '/' + to }))).split('：')[0]);
         // 照样可以整理
         out.push((await fs.move({ from: folder + '/证书.PEM', to: folder + '/证书/证书.PEM' })).created_dirs.length);
         return out.join();",
    );
    assert_eq!(says(&d), format!("{}1", "denied,".repeat(15)));
    let why = &d.operations.iter().find(|o| o.capability == "fs.read");
    let why = why.unwrap().error.clone().unwrap();
    assert!(why.contains("以 . 开头"), "{why}");
}

#[test]
fn reading_has_limits_and_clear_errors() {
    let e = Env::with(|o| o.limits.file_bytes = 2500);
    fs::create_dir(e.dl("folder")).unwrap();
    e.file("大.txt", &"x".repeat((1 << 20) + 1));
    fs::write(e.dl("gbk.txt"), b"\xc4\xe3\xba\xc3").unwrap();
    fs::write(e.dl("nul.txt"), b"a\0b").unwrap();
    e.file("k.txt", &"y".repeat(1000));
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "const out = [];
         for (const p of ['大.txt', 'gbk.txt', 'nul.txt', 'folder', '没有.txt', 'k.txt', 'k.txt', 'k.txt'])
           out.push(await tried(() => fs.read({ path: folder + '/' + p })));
         return out.map((x) => x.slice(0, 40)).join('\\n');",
    );
    let lines: Vec<_> = says(&d).lines().collect();
    for (i, want) in [
        "limit_exceeded：文件超过 1 MB",
        "unsupported：不是 UTF-8 文本文件",
        "unsupported：不是 UTF-8 文本文件",
        "unsupported：不是普通文件",
        "not_found：",
        "{\"content\"",
        "{\"content\"",
        "limit_exceeded：这次运行读到的文件内容超过",
    ]
    .iter()
    .enumerate()
    {
        assert!(lines[i].starts_with(want), "{i}：{lines:?}");
    }
}

#[test]
fn only_the_user_decides_which_folder() {
    let e = Env::new();
    let folder = json!({"title": "文件夹", "type": "folder", "required": true});
    let with = |k: &str, v: Value| {
        let mut f = folder.clone();
        f[k] = v;
        json!({"settings": {"f": f}, "permissions": {"fs.read": [{"setting": "f"}]}})
    };
    for m in [
        json!({"permissions": {"fs.read": ["~/Downloads"]}}),
        json!({"settings": {"f": folder}, "permissions": {"fs.read": [{"setting": "f"}, "~/x"]}}),
        with("default", json!("~/Downloads")),
        with("required", json!(false)),
        with("type", json!("text")),
    ] {
        let p = package("x", 1, m.clone(), &actor(""));
        let err = e.fail(Command::Check { package: p.into() });
        assert!(err.message.contains("只能由用户选"), "{m}：{}", err.message);
    }

    e.install(reader("r", json!({}), ""));
    assert_eq!(e.app("r").next_step, Some(NextStep::FillSettings));
    e.file("a.txt", "a");
    fs::create_dir(e.options.home.join(".ssh")).unwrap();
    for (folder, want) in [
        ("~/没有", "没有这个文件夹"),
        ("~/Downloads/a.txt", "不是文件夹"),
        ("~/.ssh", "以 . 开头"),
        ("/etc", "系统目录"),
        (e.options.data_dir.to_str().unwrap(), "自己的数据"),
    ] {
        let err = choose(&e, "r", folder).unwrap_err();
        assert!(err.message.contains(want), "{folder}：{}", err.message);
    }
    // 选整个个人文件夹可以，但要提醒
    choose(&e, "r", "~").unwrap();
    let Response::Permissions(r) = e.run(Command::Permissions { app: "r".into() }) else {
        panic!()
    };
    assert!(
        r.risks.iter().any(|x| x.contains("fs.read 的范围很大")),
        "{:?}",
        r.risks
    );
}

#[test]
fn folders_can_be_browsed() {
    let e = Env::new();
    let list = |f: Option<&str>| match e.run(Command::Folders {
        folder: f.map(Into::into),
    }) {
        Response::Folders(f) => f,
        r => panic!("{r:?}"),
    };
    for d in ["笔记/家里", ".config", "Library"] {
        fs::create_dir_all(e.options.home.join(d)).unwrap();
    }
    symlink("/etc", e.options.home.join("link")).unwrap();
    let top = list(None);
    assert_eq!((&*top.folder, top.more), ("~", false));
    assert_eq!(top.folders, ["Downloads", "笔记"]);
    let notes = list(Some("~/笔记"));
    assert_eq!(notes.folders, ["家里"]);
    assert_eq!(notes.parent.as_deref(), Some("~"));
    for f in ["~/../x", "x", "~/.config", "~/没有"] {
        let c = Command::Folders {
            folder: Some(f.into()),
        };
        assert_eq!(e.fail(c).code, CommandErrorCode::Invalid, "{f}");
    }
}

#[test]
fn what_leaves_the_computer_is_explained() {
    let e = Env::new();
    let review = |p: Package| e.install(p).review;
    let uses = json!({"llm_uses": {"sum": {"title": "总结"}}});
    let r = review(reader("asks", uses, ""));
    let content = "读到的文件内容会发给你选的模型服务";
    assert!(r.risks.iter().any(|x| x.contains(content)), "{:?}", r.risks);
    let line = r.permissions.iter().find(|x| x.starts_with("fs.read"));
    assert!(line.unwrap().contains("隐藏文件和私钥读不到"));

    let mut p = reader("sends", json!({}), "");
    p.manifest.permissions.insert(
        "net.get".into(),
        serde_json::from_value(json!(["a.example.com"])).unwrap(),
    );
    let r = review(p);
    assert!(
        (r.risks.iter()).any(|x| x.contains("读到的内容") && x.contains("a.example.com")),
        "{:?}",
        r.risks
    );

    // 自己不问模型，但能交给会问模型的应用
    let provides = json!({
        "llm_uses": {"sum": {"title": "总结"}},
        "provides": {"sum.up": {"actor": "main", "description": "总结", "request": {}, "reply": {}}}
    });
    let r = review(package("helper", 1, provides, &actor("return 1;")));
    assert!(r.risks.is_empty(), "{:?}", r.risks);
    let mut p = reader("asks-others", json!({}), "");
    p.manifest.permissions.insert(
        "sum.up".into(),
        serde_json::from_value(json!(true)).unwrap(),
    );
    let r = review(p);
    assert!(
        (r.risks.iter()).any(|x| x.contains("经这些应用发给模型服务") && x.contains("helper")),
        "{:?}",
        r.risks
    );
}

/// 样例走一遍：读笔记、问模型、通知；没变化时不再问。
#[test]
fn notes_digest_sample() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    fs::create_dir_all(e.dl("家里")).unwrap();
    e.file("周会.md", "周五前交报告");
    e.file("家里/装修.txt", "选了白色的漆");
    e.file(".草稿.md", "别看");
    fs::write(e.dl("旧编码.txt"), b"\xc4\xe3").unwrap();
    let f_time = fs::File::options()
        .write(true)
        .open(e.dl("旧编码.txt"))
        .unwrap();
    f_time
        .set_modified(std::time::UNIX_EPOCH + Duration::from_millis(T0 as u64 - 7_200_000))
        .unwrap();
    e.install(sample("notes-digest"));
    choose(&e, "notes-digest", "~/Downloads").unwrap();
    e.confirm_permissions("notes-digest");
    // 预演时真的读、真的问
    f.says("报告周五前要交。");
    let plan = e.preview("notes-digest");
    assert_eq!(plan.error, None);
    let sent = f.asked()[0].body.to_string();
    assert!(sent.contains("周五前交报告") && sent.contains("# 家里/装修.txt"));
    assert!(!sent.contains("别看"));
    assert!(plan.app_says.unwrap().contains("1 篇读不了"));
    e.confirm(plan.id);
    assert_eq!(e.note_titles(), ["笔记总结"]);
    let d = e.trigger("notes-digest");
    assert_eq!(says(&d), "笔记没有变，没有再总结");
    assert_eq!(f.asked().len(), 1);
}
