//! 应用写文件：范围、名称、撤销、预演和计划、批准，和“借道”提醒。

use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

/// 能在 `folder` 设置里写的应用。`body` 只在触发时跑。
fn writer(id: &str, body: &str) -> Package {
    let folder = json!([{"setting": "folder"}]);
    let m = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.create": folder, "fs.append": folder, "fs.replace": folder, "state": true}
    });
    let code = format!(
        "const folder = context.settings.folder;
         const tried = async (f: () => Promise<any>) => {{ try {{ return JSON.stringify(await f()); }} catch (e) {{ return e.code + '：' + e.message; }} }};
         {body}"
    );
    package(id, 1, m, &actor(&code))
}

const LATER: &str = "if (!(await state.get({key: 'on'})).value) { await state.set({key: 'on', value: true}); return; }";

fn choose(e: &Env, app: &str, folder: &str) {
    e.run(Command::SetSettings {
        app: app.into(),
        values: [("folder".to_string(), folder.to_string())].into(),
    });
}

/// 装好、选好文件夹、启用，再运行一次。
fn write_in(e: &Env, id: &str, folder: &str, body: &str) -> RunDetail {
    e.install(writer(id, &format!("{LATER} {body}")));
    choose(e, id, folder);
    e.finish_pending(id);
    e.trigger(id)
}

fn read(e: &Env, name: &str) -> String {
    fs::read_to_string(e.dl(name)).unwrap()
}

/// 目录里没有剩下临时文件等别的东西。
fn names(e: &Env) -> Vec<String> {
    names_in(&e.dl(""))
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

#[test]
fn apps_write_append_and_replace_and_it_can_be_undone() {
    let e = Env::new();
    e.file("旧.md", "第一行");
    e.file("换.csv", "旧内容私密\n");
    let mode = |f: &str| fs::metadata(e.dl(f)).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(e.dl("换.csv"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(e.dl(""), fs::Permissions::from_mode(0o700)).unwrap();
    let d = write_in(
        &e,
        "w",
        "~/Downloads",
        "const out = [
           await fs.create({ path: folder + '/新/子/a.txt', content: '一' }),
           await fs.append({ path: folder + '/旧.md', content: '第二行' }),
           await fs.append({ path: folder + '/旧.md', content: '第三行\\n' }),
           await fs.append({ path: folder + '/日记.log', content: '头一行\\n' }),
           await fs.replace({ path: folder + '/换.csv', content: '新内容\\n' }),
         ];
         return JSON.stringify(out.map((x) => [Object.keys(x).sort().join(), x.created]));",
    );
    // 应用拿不到旧内容
    let k = "created,path";
    let want = json!([[k, true], [k, false], [k, false], [k, true], [k, false]]);
    assert_eq!(says(&d), want.to_string());
    assert_eq!(read(&e, "旧.md"), "第一行\n第二行\n第三行\n");
    assert_eq!(read(&e, "新/子/a.txt"), "一");
    assert_eq!(read(&e, "换.csv"), "新内容\n");
    // 没有可执行权限，也不比所在的目录宽；已有的不变
    assert_eq!((mode("新/子/a.txt"), mode("新")), (0o600, 0o700));
    assert_eq!(mode("换.csv"), 0o600);
    assert_eq!(names(&e), ["换.csv", "新", "日记.log", "旧.md"]);
    // 用户看得到改了什么
    let diffs: Vec<_> = (d.operations.iter())
        .filter_map(|o| o.reply.as_ref()?["diff"].as_str())
        .collect();
    assert_eq!(diffs.len(), 5);
    assert!(diffs[1].contains("+第二行") && !diffs[1].contains("+第三行"));
    assert!(diffs[4].contains("-旧内容私密") && diffs[4].contains("+新内容"));
    let s = &d.entry.summary;
    assert!(
        s.contains("写了 1 个新文件") && s.contains("在文件末尾加了 3 次"),
        "{s}"
    );
    e.undo(d.entry.run_id.unwrap());
    assert_eq!(read(&e, "旧.md"), "第一行");
    assert_eq!(read(&e, "换.csv"), "旧内容私密\n");
    assert_eq!(names(&e), ["换.csv", "旧.md"]);
}

/// 在末尾加时，账本里不另存原来的内容；差别的上下文除外。
/// 手机的存储换不了整个文件：启用前就说，不用等到运行。
#[test]
fn a_device_that_cannot_swap_files_says_so_before_enabling() {
    for (swaps, times) in [(false, 1), (true, 0)] {
        let e = Env::with(|o| o.swaps_files = swaps);
        e.install(writer("w", ""));
        choose(&e, "w", "~/Downloads");
        let said = |e: &Env| {
            let r = e.permissions("w").risks;
            r.iter().filter(|r| r.contains("换掉整个文件")).count()
        };
        assert_eq!(said(&e), times);
        e.finish_pending("w");
        // 同意过以后不会因为这一条要重新同意
        assert_eq!(said(&e), times);
        assert!(!e.permissions("w").needs_confirmation);
    }
}

#[test]
fn appending_does_not_copy_the_old_content() {
    let e = Env::new();
    let old = format!("特征私密\n{}", "行\n".repeat(20));
    e.file("a.txt", &old);
    let body = "await fs.append({ path: folder + '/a.txt', content: '新' });";
    let d = write_in(&e, "w", "~/Downloads", body);
    let r = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    });
    assert!(!format!("{r:?}").contains("特征私密"));
    e.undo(d.entry.run_id.unwrap());
    assert_eq!(read(&e, "a.txt"), old);
}

#[test]
fn undo_leaves_files_changed_since_alone() {
    let e = Env::new();
    for f in ["加.txt", "换.txt"] {
        e.file(f, "旧\n");
    }
    let body = "await fs.create({ path: folder + '/新.txt', content: '一\\n' });
        await fs.append({ path: folder + '/加.txt', content: '二\\n' });
        await fs.replace({ path: folder + '/换.txt', content: '三\\n' });";
    let d = write_in(&e, "w", "~/Downloads", body);
    for f in ["新.txt", "加.txt", "换.txt"] {
        fs::write(e.dl(f), read(&e, f) + "用户写的\n").unwrap();
    }
    e.undo(d.entry.run_id.unwrap());
    assert_eq!(read(&e, "新.txt"), "一\n用户写的\n");
    assert_eq!(read(&e, "加.txt"), "旧\n二\n用户写的\n");
    assert_eq!(read(&e, "换.txt"), "三\n用户写的\n");
}

#[test]
fn only_safe_places_and_plain_text_can_be_written() {
    let e = Env::new();
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("别处")).unwrap();
    fs::create_dir_all(e.dl("in")).unwrap();
    write_old(&home.join("别处/s.txt"), "外面");
    symlink(home.join("别处/s.txt"), e.dl("in/link.txt")).unwrap();
    symlink(home.join("别处"), e.dl("in/dir")).unwrap();
    e.file("in/有.txt", "原来的");
    fs::write(e.dl("in/gbk.txt"), b"\xc4\xe3\xba\xc3").unwrap();
    fs::write(e.dl("in/run.txt"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(e.dl("in/run.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(e.dl("in/大.txt"), "x".repeat(1 << 20)).unwrap();
    let d = write_in(
        &e,
        "w",
        "~/Downloads/in",
        "const out = [];
         for (const p of ['~/别处/a.txt', folder + '/../a.txt', folder + '/link.txt', folder + '/dir/a.txt',
             folder + '/.a.txt', folder + '/.config/a.txt', folder + '/a.sh', folder + '/a', folder + '/a.desktop',
             folder + '/AGENTS.md', folder + '/gbk.txt', folder + '/run.txt', folder + '/大.txt'])
           for (const f of [fs.append, fs.replace])
             out.push((await tried(() => f({ path: p, content: 'x' }))).split('：')[0]);
         out.push((await tried(() => fs.create({ path: folder + '/有.txt', content: 'x' }))).split('：')[0]);
         return out.map((x) => x.startsWith('{') ? 'ok' : x).join();",
    );
    let mut want = vec!["denied"; 20];
    want.extend(["unsupported"; 4]);
    // 整个换掉可以，加不下了
    want.extend(["limit_exceeded", "ok", "already_exists"]);
    assert_eq!(says(&d).split(',').collect::<Vec<_>>(), want);
    assert_eq!(fs::read_to_string(home.join("别处/s.txt")).unwrap(), "外面");
    assert_eq!(fs::read_dir(home.join("别处")).unwrap().count(), 1);
    assert_eq!(read(&e, "in/有.txt"), "原来的");
    assert_eq!(read(&e, "in/run.txt"), "#!/bin/sh\n");
    assert_eq!(read(&e, "in/大.txt"), "x");
}

#[test]
fn where_to_write_is_chosen_by_the_user() {
    let e = Env::new();
    let folder =
        |extra: Value| json!({"title": "f", "type": "folder", "required": true, "default": extra});
    for c in crate::capability::SAVES {
        for m in [
            json!({"permissions": {*c: ["~/Downloads"]}}),
            json!({"permissions": {*c: true}}),
            json!({"settings": {"f": folder(json!("~/Downloads"))}, "permissions": {*c: [{"setting": "f"}]}}),
        ] {
            let p = package("w", 1, m, &actor(""));
            let x = e.fail(Command::Install { package: p.into() });
            assert!(
                x.message.contains("由用户选") || x.message.contains(c),
                "{x}"
            );
        }
    }
}

/// 预演只显示会写什么；确认之后才写。预演里先写的，后面看得到。
#[test]
fn a_plan_shows_the_changes_and_skips_files_changed_since() {
    let e = Env::new();
    e.file("a.md", "旧\n");
    e.file("b.md", "旧\n");
    let mut p = writer(
        "w",
        "await fs.append({ path: folder + '/a.md', content: '一\\n' });
         await fs.append({ path: folder + '/a.md', content: '二\\n' });
         await fs.create({ path: folder + '/新/c.txt', content: '三\\n' });
         console.log(await tried(() => fs.create({ path: folder + '/新/c.txt', content: '四\\n' })));
         await fs.replace({ path: folder + '/b.md', content: '五\\n' });
         return (await fs.read({ path: folder + '/a.md' })).content + (await fs.read({ path: folder + '/新/c.txt' })).content;",
    );
    p.manifest.permissions.insert(
        "fs.read".into(),
        serde_json::from_value(json!([{"setting": "folder"}])).unwrap(),
    );
    e.install(p);
    choose(&e, "w", "~/Downloads");
    e.confirm_permissions("w");
    let plan = e.preview("w");
    assert_eq!(plan.error, None);
    assert_eq!(plan.app_says.as_deref(), Some("旧\n一\n二\n三\n"));
    assert!(
        plan.problems.iter().any(|x| x.contains("同名")),
        "{:?}",
        plan.problems
    );
    assert_eq!(read(&e, "a.md"), "旧\n");
    assert_eq!(names(&e), ["a.md", "b.md"]);
    let details: Vec<_> = plan.items.iter().map(|i| &*i.preview.detail).collect();
    assert_eq!(details.len(), 4);
    assert!(details[1].contains(" 一") && details[1].contains("+二"));
    assert!(details[3].contains("-旧") && details[3].contains("+五"));
    // 其中一个文件变了：只跳过它
    e.file("b.md", "用户改的\n");
    let r = e.confirm(plan.id);
    assert_eq!(read(&e, "a.md"), "旧\n一\n二\n");
    assert_eq!(read(&e, "新/c.txt"), "三\n");
    assert_eq!(read(&e, "b.md"), "用户改的\n");
    e.undo(r.run_id);
    assert_eq!(names(&e), ["a.md", "b.md"]);
    assert_eq!(read(&e, "a.md"), "旧\n");
}

#[test]
fn the_user_sees_all_of_it_before_approving() {
    use crate::approver::ASK_USER;
    let e = Env::with(can_answer);
    e.file("a.md", "旧\n");
    e.install(writer(
        "w",
        &format!(
            "{LATER} return [
               await tried(() => fs.replace({{ path: folder + '/a.md', content: '新\\n' }})),
               await tried(() => fs.create({{ path: folder + '/b.md', content: '很长的一行\\n'.repeat(5000) }})),
             ].map((x) => x.split('：')[0]).join();"
        ),
    ));
    choose(&e, "w", "~/Downloads");
    e.finish_pending("w");
    e.run(Command::AddRule {
        rule: serde_json::from_value(json!({
            "outcome": {"ask": {"capability": ASK_USER}}, "capability": "fs.*"
        }))
        .unwrap(),
    });
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("w"));
        let p = wait_pending(&e);
        assert!(p.detail.contains("-旧") && p.detail.contains("+新") && !p.truncated);
        // 等答复时文件变了：批准的不是这个样子，不做
        e.file("a.md", "用户改的\n");
        e.run(answer(&p, true));
        let p = loop {
            let next = wait_pending(&e);
            if next.id != p.id {
                break next;
            }
        };
        assert!(p.truncated);
        e.fail(answer(&p, true));
        e.run(answer(&p, false));
        assert_eq!(says(&t.join().unwrap()), "changed,denied");
    });
    assert_eq!(read(&e, "a.md"), "用户改的\n");
    assert_eq!(names(&e), ["a.md"]);
}

/// 写进别的应用能读的文件夹，等于把数据交给它。
#[test]
fn writing_where_another_app_reads_is_pointed_out() {
    let e = Env::new();
    for d in ["笔记/日记", "别处"] {
        fs::create_dir_all(e.dl(d)).unwrap();
    }
    e.install(writer("w", ""));
    let out = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.read": [{"setting": "folder"}], "net.get": ["a.example.com"]}
    });
    e.install(package("out", 1, out, &actor("")));
    choose(&e, "w", "~/Downloads/笔记");
    let risks = |folder: &str| {
        choose(&e, "out", folder);
        e.permissions("w").risks.join("\n")
    };
    // 上级、下级都算；没有重叠的不算
    for f in ["~/Downloads/笔记/日记", "~/Downloads"] {
        assert!(risks(f).contains("发到网上：out"), "{f}");
    }
    assert_eq!(risks("~/Downloads/别处"), "");
}

/// 在 `folder` 里装一个等手动触发才写的应用，在 `point` 崩溃，再打开。
fn crashed(
    point: &str,
    body: &str,
    before: impl Fn(&Path),
    between: impl Fn(&Path),
) -> (Env, i64, PathBuf, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let e = Env::with(|o| *o = options(root.path()));
    // 有定时 trigger 时预演用定时消息，于是计划为空
    let mut p = writer(
        "w",
        &format!("if ((message as any).source !== 'manual/main') return; {body}"),
    );
    p.manifest.triggers =
        serde_json::from_value(json!([{"event": "timer", "every": "1h", "actor": "main"}]))
            .unwrap();
    e.install(p);
    choose(&e, "w", "~/Downloads");
    e.finish_pending("w");
    drop(e);
    let dir = root.path().join("home/Downloads");
    before(&dir);
    crash(root.path(), point);
    between(&dir);
    let e = reopened(root.path());
    let run = e.timeline().remove(0).run_id.unwrap();
    (e, run, dir, root)
}

fn status(e: &Env, run: i64) -> OperationStatus {
    let Response::Run(d) = e.run(Command::Run { run }) else {
        panic!()
    };
    d.operations[0].status
}

/// 崩溃之后，重新打开说得清写了没有，也能撤销。
#[test]
fn a_crash_while_writing_is_reconciled() {
    let body = "await fs.append({ path: folder + '/a.txt', content: '新的一行\\n' });";
    let old = |d: &Path| fs::write(d.join("a.txt"), "旧\n").unwrap();
    let tail = |d: &Path, s: &str| fs::write(d.join("a.txt"), format!("旧\n{s}")).unwrap();
    let text = |d: &Path| fs::read_to_string(d.join("a.txt")).unwrap();
    let (e, run, dir, _root) = crashed("after_execute", body, old, |_| {});
    assert_eq!(status(&e, run), OperationStatus::Succeeded);
    assert_eq!(text(&dir), "旧\n新的一行\n");
    e.undo(run);
    assert_eq!(text(&dir), "旧\n");
    // 没有写；只写了一半的，去掉那一半
    for half in ["", "新的"] {
        let (e, run, dir, _root) = crashed("after_start", body, old, |d| tail(d, half));
        assert_eq!(status(&e, run), OperationStatus::NotExecuted, "{half}");
        assert_eq!(text(&dir), "旧\n");
        assert_eq!(names_in(&dir), ["a.txt"]);
    }
    // 末尾是别人写的：不动，说不清
    let (e, run, dir, _root) = crashed("after_start", body, old, |d| tail(d, "别人"));
    assert_eq!(status(&e, run), OperationStatus::Unknown);
    assert_eq!(text(&dir), "旧\n别人");
    // 建好了目录、还没写文件
    let body = "await fs.create({ path: folder + '/新/子/a.txt', content: '一' });";
    let made = |d: &Path| fs::create_dir_all(d.join("新/子")).unwrap();
    let (e, run, dir, _root) = crashed("after_start", body, |_| {}, made);
    assert_eq!(status(&e, run), OperationStatus::NotExecuted);
    assert!(names_in(&dir).is_empty());
}

/// 先写成 `.txt` 再改名，或把别的文件改成 `.txt` 来写，都不行。
#[test]
fn renaming_cannot_get_around_the_types() {
    let e = Env::new();
    e.file("x.py", "print(1)\n");
    e.file("照片.JPEG", "图");
    let mut p = writer(
        "w",
        &format!(
            "{LATER} await fs.create({{ path: folder + '/a.txt', content: 'x' }});
             const out = [];
             for (const [a, b] of [['a.txt', 'a.sh'], ['a.txt', 'Makefile'], ['x.py', 'x.txt'],
                 ['a.txt', 'requirements.txt'], ['a.txt', '子/b.txt'], ['照片.JPEG', '照片.jpg']])
               out.push((await tried(() => fs.move({{ from: `${{folder}}/${{a}}`, to: `${{folder}}/${{b}}` }}))).split('：')[0].slice(0, 6));
             return out.join();"
        ),
    );
    let scope = serde_json::from_value(json!(["~/Downloads"])).unwrap();
    p.manifest.permissions.insert("fs.move".into(), scope);
    e.install(p);
    choose(&e, "w", "~/Downloads");
    e.finish_pending("w");
    let d = e.trigger("w");
    assert_eq!(says(&d), "denied,denied,denied,denied,{\"to\":,{\"to\":");
    assert_eq!(names(&e), ["x.py", "子", "照片.jpg"]);
}

/// 在末尾加、撤销都在原来的文件上：正开着它的程序接着写的不会丢，硬链接也还连着。
#[test]
fn appending_keeps_the_same_file() {
    use std::io::Write;
    let e = Env::new();
    e.file("x.log", "一\n");
    fs::hard_link(e.dl("x.log"), e.dl("也是.log")).unwrap();
    let mut other = fs::OpenOptions::new()
        .append(true)
        .open(e.dl("x.log"))
        .unwrap();
    let body = "await fs.append({ path: folder + '/x.log', content: '二\\n' });
        return await tried(() => fs.replace({ path: folder + '/x.log', content: '' }));";
    let d = write_in(&e, "w", "~/Downloads", body);
    assert!(says(&d).starts_with("denied"), "{}", says(&d));
    assert_eq!(read(&e, "也是.log"), "一\n二\n");
    e.undo(d.entry.run_id.unwrap());
    other.write_all("三\n".as_bytes()).unwrap();
    assert_eq!(read(&e, "x.log"), "一\n三\n");
    assert_eq!(read(&e, "也是.log"), "一\n三\n");
}

#[test]
fn files_the_user_protected_are_left_alone() {
    let e = Env::new();
    for f in ["只读.md", "两个名字.md"] {
        e.file(f, "旧\n");
    }
    fs::set_permissions(e.dl("只读.md"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::hard_link(e.dl("两个名字.md"), e.dl("另一个.md")).unwrap();
    let d = write_in(
        &e,
        "w",
        "~/Downloads",
        "return [
           await tried(() => fs.append({ path: folder + '/只读.md', content: 'x' })),
           await tried(() => fs.replace({ path: folder + '/只读.md', content: 'x' })),
           await tried(() => fs.replace({ path: folder + '/两个名字.md', content: 'x' })),
         ].join('\\n');",
    );
    let all: Vec<_> = says(&d).lines().collect();
    assert!(
        all.iter().all(|x| x.starts_with("unsupported：")),
        "{all:?}"
    );
    assert!(all[1].contains("只读") && all[2].contains("硬链接"));
    assert_eq!(read(&e, "只读.md"), "旧\n");
    assert_eq!(read(&e, "另一个.md"), "旧\n");
}

/// 整个换掉和撤销都保留权限位和扩展属性；用户后来收紧的权限不改回去。
#[test]
fn replacing_keeps_permissions_and_attributes() {
    let e = Env::new();
    e.file("a.md", "旧\n");
    let set = rustix::fs::XattrFlags::empty();
    // 有的文件系统不支持
    let tagged = rustix::fs::setxattr(e.dl("a.md"), "user.tag", b"red", set).is_ok();
    let tag = || {
        let mut v = [0u8; 16];
        let n = rustix::fs::getxattr(e.dl("a.md"), "user.tag", &mut v[..]);
        n.is_ok_and(|n| &v[..n] == b"red")
    };
    let mode = || fs::metadata(e.dl("a.md")).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(e.dl("a.md"), fs::Permissions::from_mode(0o664)).unwrap();
    let body = "await fs.replace({ path: folder + '/a.md', content: '新\\n' });";
    let d = write_in(&e, "w", "~/Downloads", body);
    assert_eq!(
        (read(&e, "a.md").as_str(), mode(), tag()),
        ("新\n", 0o664, tagged)
    );
    fs::set_permissions(e.dl("a.md"), fs::Permissions::from_mode(0o600)).unwrap();
    e.undo(d.entry.run_id.unwrap());
    assert_eq!(
        (read(&e, "a.md").as_str(), mode(), tag()),
        ("旧\n", 0o600, tagged)
    );
    assert_eq!(names(&e), ["a.md"]);
}

/// 选的文件夹改了名、没有接上：报错，不另建一个。
#[test]
fn a_missing_folder_is_not_created_again() {
    let e = Env::new();
    fs::create_dir(e.dl("笔记")).unwrap();
    let body = "await fs.append({ path: folder + '/子/a.md', content: 'x' });";
    e.install(writer("w", &format!("{LATER} {body}")));
    choose(&e, "w", "~/Downloads/笔记");
    e.finish_pending("w");
    fs::rename(e.dl("笔记"), e.dl("改名")).unwrap();
    let d = e.trigger("w");
    let f = d.failure.expect("失败了");
    assert!(!f.code && f.reason.contains("不见了"), "{f:?}");
    assert_eq!(names(&e), ["改名"]);
}

/// 文件写满了、是旧编码：不是代码的错。
#[test]
fn files_that_cannot_be_changed_are_not_blamed_on_the_code() {
    let e = Env::new();
    fs::write(e.dl("满.txt"), "x".repeat(1 << 20)).unwrap();
    fs::write(e.dl("旧编码.txt"), b"\xc4\xe3\xba\xc3").unwrap();
    for (id, name) in [("a", "满"), ("b", "旧编码")] {
        let body = format!("await fs.append({{ path: folder + '/{name}.txt', content: 'x' }});");
        let f = write_in(&e, id, "~/Downloads", &body).failure.unwrap();
        assert!(!f.code, "{f:?}");
    }
}

/// 计划里不留旧内容的副本，预演里写的总量也有上限。
#[test]
fn plans_are_bounded_and_do_not_keep_old_content() {
    let e = Env::with(|o| o.limits.run_bytes = 100_000);
    let old = format!("{}特征私密\n", "很长的旧内容\n".repeat(20));
    e.file("a.md", &old);
    let body = "await fs.append({ path: folder + '/a.md', content: '新\\n' });
        await fs.replace({ path: folder + '/a.md', content: '短\\n' });";
    e.install(writer("w", body));
    choose(&e, "w", "~/Downloads");
    e.confirm_permissions("w");
    let plan = e.preview("w");
    assert_eq!(plan.error, None);
    assert!(plan.items.iter().all(|i| i.preview.data.is_null()));
    let stored = || {
        let q = "SELECT body FROM plans";
        let body = e
            .sys()
            .core()
            .store
            .tx(|tx| tx.query_row(q, [], |r| r.get::<_, String>(0)));
        body.unwrap()
    };
    // 等着确认的要显示去掉了什么；做完就不留了
    assert!(stored().contains("特征私密"));
    e.confirm(plan.id);
    assert!(!stored().contains("特征私密"));
    assert_eq!(read(&e, "a.md"), "短\n");

    for i in 0..10 {
        e.file(&format!("{i}.txt"), &"行\n".repeat(5000));
    }
    let body = "for (let i = 0; i < 10; i++) await fs.append({ path: `${folder}/${i}.txt`, content: 'x' });";
    e.install(writer("many", body));
    choose(&e, "many", "~/Downloads");
    e.confirm_permissions("many");
    let error = e.preview("many").error.expect("超过上限");
    assert!(error.contains("预演里要写的内容"), "{error}");
}

/// 能让别的应用写文件的，也说明。
#[test]
fn making_another_app_write_is_pointed_out() {
    let e = Env::new();
    let mut p = writer("w", "");
    let c = super::contracts::upper(json!({}));
    p.manifest.provides = serde_json::from_value(json!({&c.id: {"actor": "main"}})).unwrap();
    p.contracts = [(c.id.clone(), c.clone())].into();
    // 照约定的例子做，不用真的写
    p.sources = [("main".into(), actor(super::contracts::UPPER))].into();
    e.install(p);
    let r = e.install(super::contracts::user("ask", 1, &c)).review;
    let has = |r: &PermissionReview, t: &str| r.risks.iter().any(|x| x.starts_with(t));
    assert!(has(&r, "它能让这些应用写文件：w"), "{:?}", r.risks);
    assert!(has(&e.permissions("w"), "这些应用能让它写文件：ask"));
}
