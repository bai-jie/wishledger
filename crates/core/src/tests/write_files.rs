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
         return out.join();",
    );
    let mut want = vec!["denied"; 20];
    want.extend(["unsupported"; 2]);
    want.extend(["denied"; 2]);
    // 整个换掉可以，加不下了
    want.push("limit_exceeded");
    assert_eq!(says(&d).split(',').collect::<Vec<_>>()[..25], want);
    assert!(says(&d).ends_with(",already_exists"), "{}", says(&d));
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

/// 写到一半崩溃：要么是旧的要么是新的，重新打开后说得清，也能撤销。
#[test]
fn a_crash_while_writing_is_reconciled() {
    for (point, text, status) in [
        ("after_start", "旧\n", OperationStatus::NotExecuted),
        ("after_execute", "旧\n新\n", OperationStatus::Succeeded),
    ] {
        let root = tempfile::tempdir().unwrap();
        let e = Env::with(|o| *o = options(root.path()));
        // 有定时 trigger 时预演用定时消息，于是计划为空
        let mut p = writer(
            "w",
            "if ((message as any).source !== 'manual/main') return;
             await fs.append({ path: folder + '/a.txt', content: '新\\n' });",
        );
        p.manifest.triggers =
            serde_json::from_value(json!([{"event": "timer", "every": "1h", "actor": "main"}]))
                .unwrap();
        e.install(p);
        choose(&e, "w", "~/Downloads");
        e.finish_pending("w");
        drop(e);
        let file = root.path().join("home/Downloads/a.txt");
        fs::write(&file, "旧\n").unwrap();
        crash(root.path(), point);
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        let e = reopened(root.path());
        let run = e.timeline().remove(0).run_id.unwrap();
        let Response::Run(d) = e.run(Command::Run { run }) else {
            panic!()
        };
        let o = d.operations.iter().find(|o| o.capability == "fs.append");
        assert_eq!(o.unwrap().status, status);
        if status == OperationStatus::Succeeded {
            e.undo(run);
            assert_eq!(fs::read_to_string(&file).unwrap(), "旧\n");
        }
        assert_eq!(names_in(file.parent().unwrap()), ["a.txt"]);
    }
}
