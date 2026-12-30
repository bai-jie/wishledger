//! 应用读取用户选定的文件夹：范围、私密位置、上限、选文件夹和权限说明。

use std::os::unix::fs::symlink;

use super::{models::Fake, *};

/// 能读 `folder` 设置、也能在下载文件夹里移动的应用。`body` 只在触发时跑。
pub fn reader(id: &str, extra: Value, body: &str) -> Package {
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

pub fn choose(e: &Env, app: &str, folder: &str) -> Result<Response, CommandError> {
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
            whole_run: false,
            always: None,
            optional: None,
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
        "私钥.der",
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
         for (const p of ['.env', '.ssh/config', '项目/.git/config', 'id_ed25519', '证书.PEM', '密码.kdbx', '私钥.der', '看起来普通.txt', 'wl-data/secrets.json'])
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
    assert_eq!(says(&d), format!("{}1", "denied,".repeat(16)));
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
        "unsupported：不是 UTF-8 文本文件，也认不准是哪种编码",
        "unsupported：不是文本文件",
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
    let Response::Permissions(r) = e.run(Command::Permissions {
        app: "r".into(),
        active: false,
    }) else {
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
    ask_for(&mut p, "sum.up");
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

/// 大文件先看大小就拒绝，不去读内容。
#[test]
fn huge_files_are_refused_without_reading_them() {
    let e = Env::new();
    let f = fs::File::create(e.dl("稀疏.txt")).unwrap();
    f.set_len(200 << 30).unwrap(); // 读完要好多分钟
    let started = std::time::Instant::now();
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "return await tried(() => fs.read({ path: folder + '/稀疏.txt' }));",
    );
    assert_eq!(says(&d), "limit_exceeded：文件超过 1 MB");
    assert!(started.elapsed() < Duration::from_secs(30));
}

/// 旧版本的默认值不是用户选的，不能变成“读这个文件夹”。
#[test]
fn an_update_cannot_choose_the_folder_for_the_user() {
    let e = Env::new();
    let folder = json!({"title": "文件夹", "type": "folder", "required": true});
    let lists = |default: &str| {
        let mut f = folder.clone();
        f["default"] = json!(default);
        json!({"settings": {"folder": f}, "permissions": {"fs.list": [{"setting": "folder"}]}})
    };
    let reads = json!({"settings": {"folder": folder}, "permissions": {"fs.read": [{"setting": "folder"}]}});
    let new = |version: u32, m: &Value| package("r", version, m.clone(), &actor(""));
    let value = |e: &Env| {
        let a = e.app("r");
        let c = a.pending.or(a.active).unwrap();
        c.settings.get("folder").cloned()
    };
    e.enable(new(1, &lists("~/Downloads")));
    let r = e.install(new(2, &reads)).review;
    assert_eq!(value(&e), None);
    assert_eq!(r.missing_settings, ["folder（文件夹）"]);
    assert_eq!(e.app("r").next_step, Some(NextStep::FillSettings));
    // 用户选过的可以带到下一个版本
    fs::create_dir(e.dl("笔记")).unwrap();
    choose(&e, "r", "~/Downloads/笔记").unwrap();
    e.finish_pending("r");
    e.install(new(3, &reads));
    assert_eq!(value(&e).as_deref(), Some("~/Downloads/笔记"));
    // 除非已经读不了，或换了位置
    fs::rename(e.dl("笔记"), e.dl("旧")).unwrap();
    e.install(new(4, &reads));
    assert_eq!(value(&e), None);
    choose(&e, "r", "~/Downloads/旧").unwrap();
    fs::rename(e.dl("旧"), e.dl("更旧")).unwrap();
    symlink(e.options.home.join("Downloads"), e.dl("旧")).unwrap();
    e.install(new(5, &reads));
    assert_eq!(value(&e), None);
    // 中间隔了一个不读文件的版本，也要重选
    choose(&e, "r", "~/Downloads/更旧").unwrap();
    e.install(new(6, &lists("~")));
    e.install(new(7, &reads));
    assert_eq!(value(&e), None);
}

#[test]
fn hidden_and_private_files_are_not_listed() {
    let e = Env::new();
    for d in [".git", "图片", "证书.key"] {
        fs::create_dir_all(e.dl(d)).unwrap();
    }
    for f in [
        ".DS_Store",
        ".截图.png",
        "\u{200b}.藏.png",
        "server.key",
        "id_rſa",
        "照片.png",
    ] {
        e.file(f, "x");
    }
    let d = run_code(
        &e,
        json!({"fs.list": ["~/Downloads"]}),
        "const r = await fs.list({ dir: '~/Downloads' });
         return r.entries.map((x) => x.name).join() + ' ' + r.hidden + ' ' + r.skipped;",
    );
    assert_eq!(says(&d), "图片,照片.png,证书.key 6 0");
    // 列出来的文件夹都打得开
    let d = run_code(
        &e,
        json!({"fs.list": ["~/Downloads"]}),
        "return (await fs.list({ dir: '~/Downloads/证书.key' })).entries.length;",
    );
    assert_eq!(d.entry.error, None);

    // 样例不会因为它们失败
    e.install(sample("tidy-downloads"));
    e.confirm_permissions("tidy-downloads");
    let plan = e.preview("tidy-downloads");
    assert_eq!(plan.error, None);
    e.confirm(plan.id);
    assert!(e.dl("图片/照片.png").exists() && e.dl(".截图.png").exists());
    assert_eq!(e.app("tidy-downloads").failures, 0);
}

/// 数据目录不在隐藏位置时，也不列出来。
#[test]
fn the_data_dir_is_not_listed() {
    let e = Env::with(|o| o.data_dir = o.home.join("Downloads/wl-data"));
    let d = run_code(
        &e,
        json!({"fs.list": ["~/Downloads"]}),
        "const r = await fs.list({ dir: '~/Downloads' }); return r.entries.length + ' ' + r.hidden;",
    );
    assert_eq!(says(&d), "0 1");
}

/// 从错误看不出私密位置里有没有某个文件。
#[test]
fn errors_do_not_tell_what_exists_in_private_places() {
    let e = Env::with(|o| o.data_dir = o.home.join("Downloads/wl-data"));
    fs::create_dir_all(e.dl(".ssh")).unwrap();
    for f in [".env", ".ssh/config", "id_rsa", "有.pem", "a.txt"] {
        e.file(f, "x");
    }
    fs::write(e.options.data_dir.join("有"), "x").unwrap();
    symlink(e.dl(".ssh/config"), e.dl("链接有")).unwrap();
    symlink(e.dl(".ssh/nothing"), e.dl("链接无")).unwrap();
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "const out = [];
         const same = async (f: (p: string) => Promise<any>, a: string, b: string) => {
           const [x, y] = [await tried(() => f(folder + '/' + a)), await tried(() => f(folder + '/' + b))];
           out.push(x === y && x.startsWith('denied：') ? 'same' : x + ' / ' + y);
         };
         const read = (path: string) => fs.read({ path });
         await same(read, '.env', '.nothing');
         await same(read, '.ssh/config', '.ssh/nothing');
         await same(read, 'id_rsa', 'sub/id_rsa');
         await same(read, 'wl-data/有', 'wl-data/无');
         await same(read, '链接有', '链接无');
         await same((dir) => fs.list({ dir }), '.ssh', '.nothing');
         await same((dir) => fs.list({ dir }), 'id_rsa', 'sub/id_rsa');
         await same((dir) => fs.list({ dir }), '有.pem', '无.pem');
         await same((from) => fs.move({ from, to: folder + '/x' }), '.env', '.nothing');
         await same((to) => fs.move({ from: folder + '/a.txt', to }), '.env', '.nothing');
         return out.join();",
    );
    assert_eq!(says(&d), ["same"; 10].join(","));
}

/// 名称换一种写法也认得出，读和改名都一样。
#[test]
fn private_names_are_recognized_in_other_spellings() {
    let e = Env::new();
    let names = [
        "id_rſa",
        "ＩＤ_ＲＳＡ",
        "id_\u{200b}rsa",
        "证书.ＰＥＭ",
        "a.\u{212a}ey",
    ];
    for n in names {
        e.file(n, "x");
    }
    e.file("\u{200b}.env", "x");
    e.file("普通.txt", "x");
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        &format!(
            "const out = [];
             const names = {};
             for (const n of [...names, '\\u200b.env']) {{
               out.push((await tried(() => fs.read({{ path: folder + '/' + n }}))).split('：')[0]);
               out.push((await tried(() => fs.move({{ from: folder + '/' + n, to: folder + '/x.txt' }}))).split('：')[0]);
             }}
             out.push((await tried(() => fs.move({{ from: folder + '/普通.txt', to: folder + '/\\u200b.x' }}))).split('：')[0]);
             // 改成另一种写法仍算私钥。放进别的文件夹：在 Mac 上这两种写法是同一个文件
             out.push((await fs.move({{ from: folder + '/id_rſa', to: folder + '/钥匙/ID_RSA' }})).created_dirs.length);
             return out.join();",
            json!(names)
        ),
    );
    assert_eq!(says(&d), format!("{}1", "denied,".repeat(13)));
}

/// 选定的文件夹后来被换成指向别处的符号链接：拒绝，直到用户重新选。
#[test]
fn a_chosen_folder_that_moved_must_be_chosen_again() {
    let e = Env::new();
    let home = e.options.home.clone();
    for d in ["笔记", "别处"] {
        fs::create_dir(home.join(d)).unwrap();
        write_old(&home.join(d).join("a.txt"), d);
    }
    // 选的时候就是符号链接：记下的是实际位置
    symlink(home.join("笔记"), home.join("链接")).unwrap();
    e.install(reader(
        "r",
        json!({}),
        "return [await tried(() => fs.read({ path: folder + '/a.txt' })), await tried(() => fs.list({ dir: folder }))].join('\\n');",
    ));
    choose(&e, "r", "~/链接").unwrap();
    let settings = e.app("r").pending.unwrap().settings;
    assert_eq!(settings["folder"], "~/笔记");

    // 确认之前就换掉
    let swap = |to: &str| {
        let _ = fs::rename(home.join("笔记"), home.join("原来的笔记"));
        let _ = fs::remove_file(home.join("笔记"));
        symlink(home.join(to), home.join("笔记")).unwrap();
    };
    swap("别处");
    assert_eq!(e.app("r").next_step, Some(NextStep::FillSettings));
    fs::remove_file(home.join("笔记")).unwrap();
    fs::rename(home.join("原来的笔记"), home.join("笔记")).unwrap();
    e.finish_pending("r");
    assert!(says(&e.trigger("r")).contains("笔记"));

    swap("别处");
    let d = e.trigger("r");
    let result = says(&d);
    assert!(
        result.lines().all(|l| l.starts_with("denied：")),
        "{result}"
    );
    let basis = d.operations.iter().find(|o| o.capability == "fs.read");
    let basis = basis.unwrap().basis.clone().unwrap();
    assert!(
        basis.contains("~/笔记 现在通到") && basis.contains("重新选"),
        "{basis}"
    );
    let Response::Problems(p) = e.run(Command::Problems {}) else {
        panic!()
    };
    assert!(p.iter().any(|p| p.text.contains("重新选")), "{p:?}");

    // 重新选同一个名字：记下新的位置，权限要重新确认
    choose(&e, "r", "~/笔记").unwrap();
    assert_eq!(e.app("r").next_step, Some(NextStep::ConfirmPermissions));
    e.finish_pending("r");
    assert!(says(&e.trigger("r")).contains("别处"));
    let Response::Problems(p) = e.run(Command::Problems {}) else {
        panic!()
    };
    assert!(p.is_empty(), "{p:?}");
}

#[test]
fn wide_scopes_are_judged_by_the_real_place() {
    let e = Env::new();
    symlink(e.root.path(), e.options.home.join("小")).unwrap();
    let r = e.install(package(
        "x",
        1,
        json!({"permissions": {"fs.list": ["~/小"]}}),
        &actor(""),
    ));
    assert!(
        (r.review.risks.iter()).any(|x| x.contains("fs.list 的范围很大：~/小")),
        "{:?}",
        r.review.risks
    );
}

#[test]
fn a_folder_name_may_end_with_a_space() {
    let e = Env::new();
    fs::create_dir(e.dl("末尾 ")).unwrap();
    e.install(reader("r", json!({}), ""));
    choose(&e, "r", "~/Downloads/末尾 ").unwrap();
    let settings = e.app("r").pending.unwrap().settings;
    assert_eq!(settings["folder"], "~/Downloads/末尾 ");
    let err = choose(&e, "r", "~/Downloads ").unwrap_err();
    assert!(err.message.contains("末尾有空格"), "{}", err.message);
}

#[test]
fn removable_disks_are_not_system_places() {
    use crate::builtin::fs::private_place;
    let home = Path::new("/home/a");
    for p in [
        "/run/media/a/U盘/笔记",
        "/media/a/x",
        "/mnt/x",
        "/Volumes/x",
    ] {
        assert_eq!(private_place(Path::new(p), home), None, "{p}");
    }
    for p in ["/run", "/run/user/1000", "/run/mediax", "/private/etc"] {
        assert!(private_place(Path::new(p), home).is_some(), "{p}");
    }
    assert!(private_place(Path::new("/run/media/a/U盘/.x"), home).is_some());
}

/// 中间的应用自己不读也不发，但接上了会读的和会发的。不管哪个后装、后更新，确认时都看得到。
#[test]
fn content_passed_on_by_an_app_in_between_is_explained() {
    let provides = |capability: &str| json!({capability: {"actor": "main", "description": "测试", "request": {}, "reply": {}}});
    let app = |id: &str, version: u32, m: Value| package(id, version, m, &actor("return 1;"));
    // 甲：读文件，别的应用可以请求它
    let source = |version, reads: bool| {
        let mut p = reader("jia", json!({"provides": provides("notes.get")}), "");
        p.manifest.version = version;
        if !reads {
            p.manifest.permissions.remove("fs.read");
        }
        p
    };
    let middle = || {
        app(
            "yi",
            1,
            json!({"permissions": {"notes.get": true, "out.send": true}}),
        )
    };
    let sink = |version, how: Value| {
        let mut m = json!({"provides": provides("out.send")});
        m.as_object_mut()
            .unwrap()
            .extend(how.as_object().unwrap().clone());
        app("bing", version, m)
    };
    let net = || json!({"permissions": {"net.get": ["a.example.com"]}});
    let model = || json!({"llm_uses": {"sum": {"title": "总结"}}});
    let has = |r: &InstallResult, parts: &[&str]| {
        assert!(
            (r.review.risks.iter()).any(|x| parts.iter().all(|p| x.contains(p))),
            "{parts:?}：{:?}",
            r.review.risks
        );
    };
    let not_between = |r: &InstallResult| {
        let r = &r.review.risks;
        assert!(!r.iter().any(|x| x.contains("可能经过它")), "{r:?}");
    };
    for (how, text) in [(net(), "发到网上"), (model(), "发给模型服务")] {
        // 最后装中间的
        let e = Env::new();
        e.install(source(1, true));
        e.install(sink(1, how.clone()));
        has(
            &e.install(middle()),
            &["可能经过它", text, "jia 读到的", "交给 bing"],
        );

        // 丙更新后才会发：它的确认里写清经过谁
        let e = Env::new();
        e.install(source(1, true));
        e.install(sink(1, json!({})));
        not_between(&e.install(middle()));
        has(
            &e.install(sink(2, how.clone())),
            &["可能经它", text, "jia（经过 yi）"],
        );
        // 中间的那个也重新算
        let Response::Permissions(r) = e.run(Command::Permissions {
            app: "yi".into(),
            active: false,
        }) else {
            panic!()
        };
        assert!(r.risks.iter().any(|x| x.contains("jia 读到的")), "{r:?}");
        assert!(r.needs_confirmation);

        // 甲更新后才会读
        let e = Env::new();
        e.install(source(1, false));
        e.install(sink(1, how.clone()));
        not_between(&e.install(middle()));
        has(&e.install(source(2, true)), &[text, "bing（经过 yi）"]);
    }
    // 会读的本来就能直接交给会发的：不关旁边那个的事
    let e = Env::new();
    e.install(sink(1, model()));
    let mut p = reader("direct", json!({}), "");
    ask_for(&mut p, "out.send");
    e.install(p);
    let r = e.install(app("beside", 1, json!({"permissions": {"out.send": true}})));
    assert!(r.review.risks.is_empty(), "{:?}", r.review.risks);
}

/// 应用很多、互相都能请求时，确认权限也不能明显变慢。
#[test]
fn many_connected_apps_are_reviewed_quickly() {
    const N: usize = 40;
    let e = Env::new();
    for i in 0..N {
        let mut permissions: serde_json::Map<String, Value> = (0..N)
            .filter(|j| *j != i)
            .map(|j| (format!("a{j}.get"), json!(true)))
            .collect();
        let mut m = json!({"provides": {format!("a{i}.get"): {
            "actor": "main", "description": "测试", "request": {}, "reply": {}}}});
        // 一半会读，另一半会发；最后一个自己什么也不做
        if i % 2 == 0 {
            m["settings"] =
                json!({"folder": {"title": "文件夹", "type": "folder", "required": true}});
            permissions.insert("fs.read".into(), json!([{"setting": "folder"}]));
        } else if i < N - 1 {
            permissions.insert("net.get".into(), json!(["a.example.com"]));
            m["llm_uses"] = json!({"u": {"title": "用途"}});
        }
        m["permissions"] = permissions.into();
        e.install(package(&format!("a{i}"), 1, m, &actor("")));
    }
    let started = std::time::Instant::now();
    let app = format!("a{}", N - 1);
    let Response::Permissions(r) = e.run(Command::Permissions { app, active: false }) else {
        panic!()
    };
    let took = started.elapsed();
    eprintln!("{N} 个应用：{took:?}");
    let risks = r.risks.join("\n");
    assert!(risks.contains("可能经过它发到网上") && risks.contains("可能经过它发给模型服务"));
    assert!(took < Duration::from_secs(1), "{took:?}");
}

/// 认不出的文件也占一次运行能读的量：认编码一样花时间。
#[test]
fn unreadable_files_count_towards_the_limit() {
    let e = Env::with(|o| o.limits.file_bytes = 250);
    fs::write(e.dl("乱.txt"), [0xFF; 100]).unwrap();
    e.file("好.txt", "好");
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "const out = [];
         for (const [p, encoding] of [['乱'], ['乱', 'gbk'], ['好'], ['乱'], ['好'], ['乱']])
           out.push((await tried(() => fs.read({ path: `${folder}/${p}.txt`, encoding: encoding as any }))).split('：')[0].slice(0, 14));
         return out.join();",
    );
    assert_eq!(
        says(&d),
        "unsupported,unsupported,{\"content\":\"好\",unsupported,limit_exceeded,limit_exceeded"
    );
}

/// 旧编码的文件：自动认出来转成 UTF-8；账本里记原文件的大小和校验和。
#[test]
fn old_encodings_are_converted_for_apps() {
    use crate::builtin::changes::sha256;
    const TEXT: &str = "第一行：今天去银行交了水电费。\n第二行：明天记得给妈妈打电话。\n";
    // 读一遍半：按原文件大小算不超过，按转换后的算会超过
    let e = Env::with(|o| o.limits.file_bytes = 100);
    let (gbk, _, lost) = encoding_rs::GBK.encode(TEXT);
    assert!(!lost && gbk.len() * 3 / 2 < 95 && TEXT.len() * 3 / 2 > 100);
    fs::write(e.dl("旧.csv"), &gbk).unwrap();
    fs::write(e.dl("短.txt"), b"\xc4\xe3\xba\xc3").unwrap();
    let d = read_in(
        &e,
        "r",
        "~/Downloads",
        "const a = await fs.read({ path: folder + '/旧.csv' });
         const b = await fs.read({ path: folder + '/旧.csv', first_line: 2, lines: 1 });
         const c = await fs.read({ path: folder + '/短.txt', encoding: 'gbk' });
         const wrong = await tried(() => fs.read({ path: folder + '/旧.csv', encoding: 'utf-8' }));
         return [a.content, a.encoding, b.content, b.total_lines, c.content, wrong].join('|');",
    );
    assert_eq!(
        says(&d),
        format!(
            "{TEXT}|gbk|第二行：明天记得给妈妈打电话。\n|2|你好|unsupported：不是 UTF-8 编码的文本"
        )
    );
    let reads = |i: usize| {
        let o = d.operations.iter().filter(|o| o.capability == "fs.read");
        o.clone().nth(i).unwrap().reply.clone().unwrap()
    };
    let note = format!(
        "（原文件 {} 字节，没有记入账本，sha256 {}）",
        gbk.len(),
        sha256(&gbk)
    );
    for i in [0, 1] {
        assert_eq!(reads(i)["content"], note);
        assert_eq!(reads(i)["encoding"], "gbk");
    }
    assert_eq!(fs::read(e.dl("旧.csv")).unwrap(), *gbk);
    // 编码、大小和校验和也是内容，跟着删
    e.delete(super::contents::all());
    let d = e.detail(d.entry.run_id.unwrap());
    let left = serde_json::to_string(&d.operations).unwrap();
    assert!(
        !left.contains(&sha256(&gbk)) && !left.contains("gbk"),
        "{left}"
    );
}

/// 安卓上没有文件权限时，文件夹看起来是空的：哪一步都不能当成真的空。
#[test]
fn without_file_access_nothing_pretends_the_folder_is_empty() {
    const WHY: &str = "没有文件权限";
    let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let a = allowed.clone();
    let e = Env::with(|o| {
        o.file_access = Arc::new(move || match a.load(Ordering::SeqCst) {
            true => Ok(()),
            false => Err(WHY.into()),
        })
    });
    let allow = |yes| allowed.store(yes, Ordering::SeqCst);
    e.install(reader(
        "r",
        json!({}),
        "return (await fs.list({ dir: folder })).entries.length;",
    ));
    // 选文件夹
    assert_eq!(choose(&e, "r", "~/Downloads").unwrap_err().message, WHY);
    let list = Command::Folders { folder: None };
    assert_eq!(e.sys().execute(list).unwrap_err().message, WHY);
    allow(true);
    choose(&e, "r", "~/Downloads").unwrap();
    e.confirm_permissions("r");
    let plan = e.preview("r");
    // 执行计划，也就是启用
    allow(false);
    let c = Command::ConfirmPlan { plan: plan.id };
    assert_eq!(e.sys().execute(c).unwrap_err().message, WHY);
    allow(true);
    e.confirm(plan.id);
    assert_eq!(says(&e.trigger("r")), "0");
    // 运行和预演
    allow(false);
    let d = e.trigger("r");
    assert!(
        d.entry.error.as_deref().is_some_and(|m| m.contains(WHY)),
        "{d:?}"
    );
    let plan = e.preview("r");
    assert!(plan.error.is_some_and(|m| m.contains(WHY)));
    // 停用后再启用
    e.run(Command::Disable { app: "r".into() });
    let c = Command::Enable { app: "r".into() };
    assert_eq!(e.sys().execute(c).unwrap_err().message, WHY);
}

/// 移动的范围比选的文件夹大：不能把没选的文件移进来再读，移出去、里面移动照旧。
#[test]
fn files_cannot_be_moved_into_the_folder_to_be_read() {
    let e = Env::new();
    for d in ["笔记", "笔记/子"] {
        fs::create_dir_all(e.dl(d)).unwrap();
    }
    e.file("税.txt", "秘密");
    e.file("笔记/a.txt", "a");
    e.file("笔记/b.txt", "b");
    let d = read_in(
        &e,
        "r",
        "~/Downloads/笔记",
        "const mv = (from: string, to: string) => tried(() => fs.move({ from: '~/Downloads/' + from, to: '~/Downloads/' + to }));
         return [await mv('税.txt', '笔记/税.txt'), await mv('税.txt', '笔记/新/税.txt'),
           (await mv('笔记/a.txt', '笔记/子/a.txt')).slice(0, 1), (await mv('笔记/b.txt', 'b.txt')).slice(0, 1),
           await mv('b.txt', '笔记/b.txt'), (await mv('税.txt', '2.txt')).slice(0, 1)].join('|');",
    );
    let said = says(&d);
    let parts: Vec<_> = said.split('|').collect();
    for i in [0, 1, 4] {
        assert!(
            parts[i].starts_with("denied") && parts[i].contains("移进自己能读的文件夹"),
            "{said}"
        );
    }
    assert_eq!([parts[2], parts[3], parts[5]], ["{"; 3], "{said}");
    assert!(!e.dl("笔记/税.txt").exists() && e.dl("2.txt").exists() && e.dl("b.txt").exists());

    // 撤销它自己做的移动不受影响
    let out = (d.operations.iter())
        .find(|o| o.args["to"] == "~/Downloads/b.txt")
        .unwrap();
    e.run(Command::UndoRequest {
        request: out.request_id,
    });
    assert!(e.dl("笔记/b.txt").exists());
}

/// 计划里的也一样：预演后才收窄了能读的文件夹，那一项不做。
#[test]
fn a_plan_does_not_move_files_into_the_folder_either() {
    let e = Env::new();
    fs::create_dir_all(e.dl("笔记")).unwrap();
    e.file("税.txt", "秘密");
    let code =
        "return await fs.move({ from: '~/Downloads/税.txt', to: '~/Downloads/笔记/税.txt' });";
    e.install(reader("r", json!({}), code));
    choose(&e, "r", "~/Downloads/笔记").unwrap();
    e.finish_pending("r");
    // 上面首次运行只记了标记；这次才移动
    let plan = e.preview("r");
    assert!(plan.items.iter().all(|i| i.capability != "fs.move"));
    assert!(
        plan.problems
            .iter()
            .any(|p| p.contains("移进自己能读的文件夹")),
        "{plan:?}"
    );
}

/// 两个应用合伙时拦不住：确认任何一个的权限时都要提醒。
#[test]
fn another_app_that_can_feed_the_folder_is_explained() {
    let mover = |id: &str, folder: &str| {
        let m = json!({"permissions": {"fs.move": [folder]}});
        package(id, 1, m, &actor(""))
    };
    let only_reads = |id: &str| {
        let mut p = reader(id, json!({}), "");
        p.manifest.permissions.remove("fs.move");
        p
    };
    let risks = |e: &Env, app: &str| match e.run(Command::Permissions {
        app: app.into(),
        active: false,
    }) {
        Response::Permissions(r) => r.risks.join("\n"),
        r => panic!("{r:?}"),
    };
    let e = Env::new();
    for d in ["笔记/深", "别处"] {
        fs::create_dir_all(e.dl(d)).unwrap();
    }
    e.install(only_reads("du"));
    choose(&e, "du", "~/Downloads/笔记").unwrap();
    e.install(mover("wai", "~/Downloads"));
    assert!(risks(&e, "wai").contains("移进这些应用读的文件夹，它们就读得到了：du"));
    assert!(risks(&e, "du").contains("移进它读的文件夹，它就读得到了：wai"));

    // 只在选的文件夹里面、或完全在别处移动的，不提醒
    for (n, folder) in [
        "~/Downloads/笔记",
        "~/Downloads/笔记/深",
        "~/Downloads/别处",
    ]
    .iter()
    .enumerate()
    {
        let e = Env::new();
        for d in ["笔记/深", "别处"] {
            fs::create_dir_all(e.dl(d)).unwrap();
        }
        e.install(only_reads("du"));
        choose(&e, "du", "~/Downloads/笔记").unwrap();
        e.install(mover("yi", folder));
        let all = risks(&e, "yi") + &risks(&e, "du");
        assert!(!all.contains("读得到了"), "{n} {all}");
    }
}

/// 能原样读 `folder` 设置的应用；`extra` 是另外的权限。
fn raw_reader(id: &str, extra: Value, body: &str) -> Package {
    let mut permissions = json!({"fs.read_raw": [{"setting": "folder"}]});
    let more = extra.as_object().unwrap().clone();
    permissions.as_object_mut().unwrap().extend(more);
    let mut p = reader(id, json!({"permissions": permissions}), body);
    let state = serde_json::from_value(json!(true)).unwrap();
    p.manifest.permissions.insert("state".into(), state);
    p
}

fn raw_in(e: &Env, id: &str, folder: &str, body: &str) -> RunDetail {
    e.install(raw_reader(id, json!({}), body));
    choose(e, id, folder).unwrap();
    e.finish_pending(id);
    e.trigger(id)
}

#[test]
fn raw_bytes_come_back_unchanged_and_are_not_recorded() {
    let e = Env::new();
    let bytes: Vec<u8> = (0..=255).collect();
    fs::write(e.dl("a.bin"), &bytes).unwrap();
    fs::write(e.dl("空.bin"), b"").unwrap();
    fs::write(e.dl("两.bin"), b"\xff\0").unwrap();
    let d = raw_in(
        &e,
        "r",
        "~/Downloads",
        "const a = await fs.read_raw({ path: folder + '/a.bin' });
         const b = await fs.read_raw({ path: folder + '/空.bin' });
         const c = await fs.read_raw({ path: folder + '/两.bin' });
         return [a.data.slice(0, 8), a.data.slice(-4), a.data.length, a.size, b.data, b.size, c.data].join();",
    );
    assert_eq!(says(&d), "AAECAwQF,/w==,344,256,,0,/wA=");
    let said = &d.entry.summary;
    assert!(said.contains("读取文件 3 次"), "{said}");
    let o = d.operations.iter().find(|o| o.capability == "fs.read_raw");
    let reply = o.unwrap().reply.as_ref().unwrap();
    let sum = crate::builtin::changes::sha256(&bytes);
    let told = reply["data"].as_str().unwrap();
    assert!(told.contains("256 字节") && told.contains(&sum), "{told}");
    let r = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    });
    let text = serde_json::to_string(&r).unwrap();
    // 应用自己说的话里只有开头几个
    assert!(!text.contains("AAECAwQFBgcICQ"));
}

#[test]
fn raw_reads_keep_the_limits_of_text_reads() {
    let e = Env::new();
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("别处")).unwrap();
    fs::create_dir_all(e.dl("in/夹")).unwrap();
    write_old(&home.join("别处/s.txt"), "秘密");
    symlink(home.join("别处/s.txt"), e.dl("in/link")).unwrap();
    e.file("in/id_rsa", "钥匙");
    e.file("in/.env", "口令");
    fs::write(e.dl("in/正好"), vec![1; 3_000_000]).unwrap();
    fs::write(e.dl("in/太大"), vec![1; 3_000_001]).unwrap();
    let d = raw_in(
        &e,
        "r",
        "~/Downloads/in",
        "const out = [];
         for (const p of ['~/别处/s.txt', folder + '/link', folder + '/id_rsa', folder + '/.env', folder + '/夹', folder + '/没有', folder + '/太大'])
           out.push((await tried(() => fs.read_raw({ path: p }))).split('：')[0]);
         out.push((await fs.read_raw({ path: folder + '/正好' })).data.length);
         return out.join();",
    );
    assert_eq!(
        says(&d),
        "denied,denied,denied,denied,unsupported,not_found,limit_exceeded,4000000"
    );
    // 一次运行合计 20 MB，两种读法一起算；超过之后都读不了
    let e = Env::with(|o| o.limits.file_bytes = 5 << 20);
    fs::write(e.dl("大"), vec![b'a'; 3_000_000]).unwrap();
    e.file("小.txt", "好");
    e.install(raw_reader(
        "r",
        json!({"fs.read": [{"setting": "folder"}]}),
        "const out = [];
         for (const p of ['大', '大']) out.push((await tried(() => fs.read_raw({ path: folder + '/' + p }))).slice(0, 14));
         out.push((await tried(() => fs.read({ path: folder + '/小.txt' }))).split('：')[0]);
         return out.join();",
    ));
    choose(&e, "r", "~/Downloads").unwrap();
    e.finish_pending("r");
    assert_eq!(
        says(&e.trigger("r")),
        "{\"data\":\"YWFhY,limit_exceeded,limit_exceeded"
    );
}

#[test]
fn raw_reads_need_their_own_permission() {
    let e = Env::new();
    e.file("a.txt", "好");
    // 只有 fs.read 的读不了原样的，反过来也一样
    let one = "return [await tried(() => fs.read({ path: folder + '/a.txt' })), await tried(() => fs.read_raw({ path: folder + '/a.txt' }))].map((s) => s.split('：')[0].slice(0, 7)).join();";
    assert_eq!(
        says(&read_in(&e, "text", "~/Downloads", one)),
        "{\"conte,denied"
    );
    assert_eq!(
        says(&raw_in(&e, "raw", "~/Downloads", one)),
        "denied,{\"data\""
    );
    // 范围一样只能由用户选
    for spec in [json!(["~/Downloads"]), json!(true)] {
        let mut p = raw_reader("bad", json!({}), "");
        let spec = serde_json::from_value(spec).unwrap();
        p.manifest.permissions.insert("fs.read_raw".into(), spec);
        let m = e.fail(Command::Install { package: p.into() }).message;
        assert!(m.contains("只能由用户选"), "{m}");
    }
    // 权限写明读的是任何文件；能联网时说内容可能发出去
    let mut p = raw_reader("web", json!({"net.get": ["example.com"]}), "");
    p.manifest.name = "带网".into();
    e.install(p);
    choose(&e, "web", "~/Downloads").unwrap();
    let r = e.permissions("web");
    assert!(
        (r.permissions.iter())
            .any(|x| x.starts_with("fs.read_raw") && x.contains("任何类型的文件")),
        "{:?}",
        r.permissions
    );
    assert!(
        r.risks.iter().any(|x| x.contains("既能读文件内容又能联网")),
        "{:?}",
        r.risks
    );
}

#[test]
fn rules_about_reading_also_cover_raw_reads() {
    let e = Env::new();
    e.file("a.txt", "好");
    e.file("b.txt", "好");
    let both = "return [await tried(() => fs.read_raw({ path: folder + '/a.txt' }))].map((s) => s.split('：')[0].slice(0, 7)).join();";
    assert_eq!(says(&raw_in(&e, "raw", "~/Downloads", both)), "{\"data\"");
    let deny = |capability: &str| {
        e.run(Command::AddRule {
            rule: serde_json::from_value(json!({
                "outcome": "deny", "capability": capability, "folders": ["~/Downloads"]
            }))
            .unwrap(),
        })
    };
    // 别的能力的规则不相干
    deny("fs.move");
    assert_eq!(says(&e.trigger("raw")), "{\"data\"");
    deny("fs.read");
    assert_eq!(says(&e.trigger("raw")), "denied");
}

/// 两种读法各算各的：只许原样读的，和给另一种读法选了的文件夹，都不能靠移动文件读到。
#[test]
fn raw_reads_do_not_open_a_way_around_the_chosen_folder() {
    let e = Env::new();
    for d in ["甲", "乙"] {
        fs::create_dir_all(e.dl(d)).unwrap();
    }
    e.file("税.txt", "秘密");
    e.file("甲/a.txt", "a");
    let moves = json!({"fs.move": ["~/Downloads"]});
    let into = "return (await tried(() => fs.move({ from: '~/Downloads/FROM', to: '~/Downloads/乙/x.txt' }))).slice(0, 80);";
    e.install(raw_reader("raw", moves, &into.replace("FROM", "税.txt")));
    choose(&e, "raw", "~/Downloads/乙").unwrap();
    e.finish_pending("raw");
    let said = says(&e.trigger("raw")).to_string();
    assert!(said.contains("移进自己能读的文件夹"), "{said}");
    // 别的应用替它移，拦不住，但会提醒
    let m = json!({"permissions": {"fs.move": ["~/Downloads"]}});
    e.install(package("wai", 1, m, &actor("")));
    let risks = |app: &str| e.permissions(app).risks.join("\n");
    assert!(risks("wai").contains("它们就读得到了：raw"));
    assert!(risks("raw").contains("它就读得到了：wai"));

    // 甲许读文本，乙许原样读：甲里的移到乙，就能原样读了
    let both = json!({
        "settings": {
            "folder": {"title": "甲", "type": "folder", "required": true},
            "raw": {"title": "乙", "type": "folder", "required": true},
        },
        "permissions": {
            "fs.read": [{"setting": "folder"}], "fs.read_raw": [{"setting": "raw"}],
            "fs.move": ["~/Downloads"],
        },
    });
    e.install(package("both", 1, both, &actor(&format!(
        "const tried = async (f: () => Promise<any>) => {{ try {{ return JSON.stringify(await f()); }} catch (e: any) {{ return e.code + '：' + e.message; }} }};\n{}",
        into.replace("FROM", "甲/a.txt")
    ))));
    let values = [("folder", "~/Downloads/甲"), ("raw", "~/Downloads/乙")]
        .map(|(k, v)| (k.to_string(), v.to_string()));
    e.run(Command::SetSettings {
        app: "both".into(),
        values: values.into(),
    });
    e.finish_pending("both");
    let said = says(&e.trigger("both")).to_string();
    assert!(said.contains("移进自己能读的文件夹"), "{said}");
    assert!(e.dl("甲/a.txt").exists() && e.dl("税.txt").exists());
}

/// 收紧“读文件内容”，同一个文件夹里原样读也收紧；反过来不影响。
#[test]
fn tightening_text_reads_also_tightens_raw_reads() {
    use super::switches::choose as set;
    use crate::approver::Choice;
    let e = Env::new();
    e.file("a.txt", "好");
    let code = "return [await tried(() => fs.read({ path: folder + '/a.txt' })), await tried(() => fs.read_raw({ path: folder + '/a.txt' }))].map((s) => s.split('：')[0].slice(0, 7)).join();";
    let extra = json!({"fs.read": [{"setting": "folder"}]});
    e.install(raw_reader("r", extra, code));
    choose(&e, "r", "~/Downloads").unwrap();
    e.finish_pending("r");
    let (text, raw) = ("fs.read:@folder", "fs.read_raw:@folder");
    let of = |key: &str| {
        let mut all = e.permissions("r").items.into_iter();
        all.find(|i| i.key == key).unwrap()
    };
    assert!(of(text).if_deny.concat().contains("读文件原样内容"));
    set(&e, "r", raw, Choice::Deny);
    assert_eq!(says(&e.trigger("r")), "{\"conte,denied");
    assert!(of(text).stricter.is_empty());
    set(&e, "r", raw, Choice::Allow);
    set(&e, "r", text, Choice::Deny);
    assert_eq!(says(&e.trigger("r")), "denied,denied");
    let why = &of(raw).stricter;
    assert!(
        why.len() == 1 && why[0].text.contains("读文件内容"),
        "{why:?}"
    );
    set(&e, "r", text, Choice::Allow);
    assert_eq!(says(&e.trigger("r")), "{\"conte,{\"data\"");
}

/// 整理类应用先看目标文件夹在不在：不在不算没做成。别的失败照样要标出来。
#[test]
fn looking_for_a_missing_folder_is_not_a_failure() {
    let e = Env::new();
    e.file("a.md", "x");
    let look = "const r = await tried(() => fs.list({ dir: folder + '/图片' }));
         await fs.move({ from: folder + '/a.md', to: folder + '/图片/a.md' });
         return r;";
    e.install(reader("tidy", json!({}), look));
    choose(&e, "tidy", "~/Downloads").unwrap();
    e.finish_pending("tidy");
    let plan = e.preview("tidy");
    assert_eq!((plan.items.len(), plan.problems.len()), (1, 0), "{plan:?}");
    let d = e.trigger("tidy");
    assert!(says(&d).starts_with("not_found"), "{}", says(&d));
    assert!(!d.entry.flags.contains(&Flag::RequestFailed));
    assert!(!d.entry.summary.contains("失败"), "{}", d.entry.summary);
    let looked = (d.operations.iter()).find(|o| o.capability == "fs.list");
    assert_eq!(
        looked.unwrap().code,
        Some(crate::types::ErrorCode::NotFound)
    );

    let bad = "return await tried(() => fs.move({ from: folder + '/没有', to: folder + '/b' }));";
    let d = read_in(&e, "bad", "~/Downloads", bad);
    assert!(d.entry.flags.contains(&Flag::RequestFailed));
    assert!(d.entry.summary.contains("1 个请求失败"));
}
