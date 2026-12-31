//! 移到回收站（`builtin/trash.rs`）。主目录和磁盘都是假的（`copy::Fake`），绝不碰真的回收站。

use std::{
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    sync::atomic::Ordering,
};

use super::{
    copy::{Fake, at, crash_at, names_in, status},
    *,
};
use crate::{builtin::trash::Bin, core::AT_MOMENT};

/// 把选定的文件夹里的文件移到回收站的应用。`body` 里 `folder` 是那个文件夹，`trash(名字)` 移一个。
fn cleaner(id: &str, body: &str) -> Package {
    let own = json!([{"setting": "folder"}]);
    let m = json!({
        "settings": {"folder": {"title": "清理哪里", "type": "folder", "required": true}},
        "permissions": {"fs.trash": own, "fs.move": own, "state": true},
    });
    let code = format!(
        "const {{ folder }} = context.settings;
         const tried = async (f: () => Promise<any>) => {{ try {{ await f(); return '好'; }} catch (e) {{ return e.code; }} }};
         const trash = (name: string) => tried(() => fs.trash({{ path: `${{folder}}/${{name}}` }}));
         {body}"
    );
    package(id, 1, m, &actor(&code))
}

struct T {
    e: Env,
    disks: Arc<Fake>,
    folder: PathBuf,
    usb: PathBuf,
}

impl T {
    /// 要清理的文件夹和主目录在同一个磁盘上。
    fn new() -> Self {
        Self::with("下载", |_| {})
    }
    /// 在另一个假的磁盘上。
    fn on_usb() -> Self {
        Self::with("U盘/下载", |_| {})
    }
    fn with(folder: &str, f: impl FnOnce(&mut SystemOptions)) -> Self {
        let disks = Arc::new(Fake::default());
        let e = Env::with(|o| {
            o.disks = disks.clone();
            f(o);
        });
        let home = e.options.home.clone();
        let (folder, usb) = (home.join(folder), home.join("U盘"));
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&usb).unwrap();
        disks.plug(&usb, 1 << 40);
        Self {
            e,
            disks,
            folder,
            usb,
        }
    }
    fn file(&self, name: &str, content: &str) {
        let p = self.folder.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        write_old(&p, content);
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.folder.join(name)).unwrap()
    }
    fn install(&self, body: &str) {
        self.e.install(cleaner("c", body));
        self.e.run(Command::SetSettings {
            app: "c".into(),
            values: [("folder".into(), self.folder.display().to_string())].into(),
        });
    }
    /// 启用，再运行一次。
    fn run(&self, body: &str) -> RunDetail {
        self.install(&format!(
            "if (!(await state.get({{key: 'on'}})).value) {{ await state.set({{key: 'on', value: true}}); return; }} {body}"
        ));
        self.e.finish_pending("c");
        self.e.trigger("c")
    }
    fn plan(&self, body: &str) -> Plan {
        self.install(body);
        self.e.confirm_permissions("c");
        self.e.preview("c")
    }
    /// 主目录的回收站。
    fn bin(&self) -> PathBuf {
        self.e.options.home.join(".local/share/Trash")
    }
}

fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// 回收站里有哪些文件；每个都有说明，没有多出来的说明。
fn inside(bin: &Path) -> Vec<String> {
    if !bin.exists() {
        return vec![];
    }
    let files = names_in(&bin.join("files"));
    let mut infos: Vec<_> = (files.iter()).map(|f| format!("{f}.trashinfo")).collect();
    infos.sort();
    assert_eq!(names_in(&bin.join("info")), infos);
    files
}

fn errors(d: &RunDetail) -> Vec<&str> {
    (d.operations.iter())
        .filter(|o| o.capability == "fs.trash")
        .map(|o| o.error.as_deref().unwrap_or_default())
        .collect()
}

#[test]
fn a_file_in_the_trash_can_be_put_back() {
    let t = T::new();
    t.file("旧 1%.txt", "内容");
    t.file("子/旧 1%.txt", "另一个");
    let was = t.folder.join("旧 1%.txt").metadata().unwrap();
    let d = t.run("return [await trash('旧 1%.txt'), await trash('子/旧 1%.txt')].join();");
    assert_eq!(says(&d), "好,好");
    let summary = &d.entry.summary;
    assert!(summary.contains("把 2 个文件移到了回收站"), "{summary}");
    assert_eq!(names_in(&t.folder), ["子"]);
    // 同名的另起一个名字
    let files = inside(&t.bin());
    assert_eq!(files.len(), 2);
    assert!(files.contains(&"旧 1%.txt".into()) && files.iter().all(|f| f.ends_with(".txt")));
    let info = fs::read_to_string(t.bin().join("info/旧 1%.txt.trashinfo")).unwrap();
    let path = format!(
        "[Trash Info]\nPath={}/%E4%B8%8B%E8%BD%BD/%E6%97%A7%201%25.txt\nDeletionDate=",
        t.e.options.home.display()
    );
    assert!(info.starts_with(&path), "{info}");
    let mode = t.bin().metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "别人看不到");
    let u = t.e.undo(d.entry.run_id.unwrap());
    assert_eq!(u.done.len(), 2);
    assert!(
        u.done
            .contains(&"把 ~/下载/旧 1%.txt 从回收站放回原处".into())
    );
    assert_eq!(
        (t.read("旧 1%.txt"), t.read("子/旧 1%.txt")),
        ("内容".into(), "另一个".into())
    );
    let now = t.folder.join("旧 1%.txt").metadata().unwrap();
    assert_eq!(
        (now.ino(), now.modified().unwrap()),
        (was.ino(), was.modified().unwrap())
    );
    assert!(inside(&t.bin()).is_empty());
}

#[test]
fn names_that_are_taken_in_the_trash_are_left_alone() {
    let t = T::new();
    for n in ["a.txt", "b.txt", "c.txt"] {
        t.file(n, n);
    }
    let (files, info) = (t.bin().join("files"), t.bin().join("info"));
    fs::create_dir_all(&files).unwrap();
    fs::create_dir_all(&info).unwrap();
    // 两样都有的，只有说明的，只有文件的
    fs::write(files.join("a.txt"), "别人的").unwrap();
    fs::write(info.join("a.txt.trashinfo"), "别人的").unwrap();
    fs::write(info.join("b.txt.trashinfo"), "别人的").unwrap();
    fs::write(files.join("c.txt"), "别人的").unwrap();
    let d =
        t.run("return [await trash('a.txt'), await trash('b.txt'), await trash('c.txt')].join();");
    assert_eq!(says(&d), "好,好,好");
    assert_eq!((names_in(&files).len(), names_in(&info).len()), (5, 5));
    assert_eq!(t.e.undo(d.entry.run_id.unwrap()).done.len(), 3);
    for n in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(t.read(n), n);
    }
    assert_eq!(names_in(&files), ["a.txt", "c.txt"]);
    assert_eq!(names_in(&info), ["a.txt.trashinfo", "b.txt.trashinfo"]);
    assert_eq!(
        fs::read_to_string(info.join("b.txt.trashinfo")).unwrap(),
        "别人的"
    );
}

#[test]
fn another_disk_has_its_own_trash() {
    let t = T::on_usb();
    t.file("a.txt", "内容");
    let d = t.run("return await trash('a.txt');");
    assert_eq!(says(&d), "好");
    let bin = t.usb.join(format!(".Trash-{}", me()));
    assert_eq!(inside(&bin), ["a.txt"]);
    assert_eq!(bin.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    let info = fs::read_to_string(bin.join("info/a.txt.trashinfo")).unwrap();
    // 从磁盘的最上一层算起：换一个地方挂载也对
    assert!(info.contains("\nPath=%E4%B8%8B%E8%BD%BD/a.txt\n"), "{info}");
    assert!(!t.bin().exists(), "没有放进主目录的");
    // 磁盘拔掉了：说清楚，接回来再撤销
    let away = t.usb.with_file_name("拔下来的");
    fs::rename(&t.usb, &away).unwrap();
    let run = d.entry.run_id.unwrap();
    let why = t.e.undo(run).skipped[0].reason.clone();
    assert!(why.contains("文件夹不见了"), "{why}");
    fs::rename(&away, &t.usb).unwrap();
    assert_eq!(t.e.undo(run).done.len(), 1);
    assert_eq!((t.read("a.txt").as_str(), inside(&bin).len()), ("内容", 0));
}

/// 照规范：大家共用的 `.Trash` 要是真的文件夹、有粘滞位，才用里面自己的那个。
#[test]
fn a_shared_trash_is_used_only_when_it_is_safe() {
    type Set = fn(&Path);
    fn dir(p: &Path, mode: u32) {
        fs::create_dir(p).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }
    let cases: [(Set, bool); 4] = [
        (|u| dir(&u.join(".Trash"), 0o1777), true),
        (|u| dir(&u.join(".Trash"), 0o777), false),
        (
            |u| {
                dir(&u.join("别处"), 0o1777);
                symlink(u.join("别处"), u.join(".Trash")).unwrap();
            },
            false,
        ),
        (|u| fs::write(u.join(".Trash"), "").unwrap(), false),
    ];
    for (n, (set, shared)) in cases.into_iter().enumerate() {
        let t = T::on_usb();
        t.file("a.txt", "内容");
        set(&t.usb);
        let d = t.run("return await trash('a.txt');");
        assert_eq!(says(&d), "好", "{n}");
        let (all, own) = (
            t.usb.join(format!(".Trash/{}", me())),
            t.usb.join(format!(".Trash-{}", me())),
        );
        let (used, other) = if shared { (all, own) } else { (own, all) };
        assert_eq!(inside(&used), ["a.txt"], "{n}");
        assert!(!other.exists(), "{n}");
        assert_eq!(t.e.undo(d.entry.run_id.unwrap()).done.len(), 1, "{n}");
        assert_eq!(t.read("a.txt"), "内容");
    }
}

/// 放不进回收站就不做，绝不改成删除，也不放到别处。
#[test]
fn without_a_usable_trash_nothing_is_done() {
    let refused = |set: &dyn Fn(&T)| {
        let t = T::on_usb();
        t.file("a.txt", "内容");
        set(&t);
        let d = t.run("return await trash('a.txt');");
        assert_eq!(says(&d), "unsupported");
        assert_eq!(t.read("a.txt"), "内容");
        assert!(!t.bin().exists());
        let why = errors(&d)[0].to_string();
        assert!(why.contains("文件没有动"), "{why}");
        t
    };
    // 自己的那个其实是别处的链接
    let t = refused(&|t| {
        fs::create_dir(t.usb.join("别处")).unwrap();
        symlink(t.usb.join("别处"), t.usb.join(format!(".Trash-{}", me()))).unwrap();
    });
    assert!(names_in(&t.usb.join("别处")).is_empty());
    // 不是单独挂载的磁盘（如 btrfs 的子卷），文件管理器不会去那里找
    refused(&|t| t.disks.not_mounted.store(true, Ordering::Relaxed));
    // 最上一层不能写
    let t = refused(&|t| {
        fs::set_permissions(&t.usb, fs::Permissions::from_mode(0o555)).unwrap();
    });
    fs::set_permissions(&t.usb, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_device_without_a_trash_says_so_before_enabling() {
    let t = T::with("下载", |o| o.trash = Bin::Missing);
    t.file("a.txt", "内容");
    t.install("return await trash('a.txt');");
    let risks = t.e.permissions("c").risks;
    assert!(
        risks.iter().any(|r| r.contains("没有系统的回收站")),
        "{risks:?}"
    );
    t.e.finish_pending("c");
    let d = t.e.trigger("c");
    assert_eq!((says(&d), t.read("a.txt")), ("unsupported", "内容".into()));
    let t = T::new();
    t.install("");
    let risks = t.e.permissions("c").risks;
    assert!(
        !risks.iter().any(|r| r.contains("没有系统的回收站")),
        "{risks:?}"
    );
}

#[test]
fn only_plain_files_that_are_not_private_are_moved() {
    let t = T::new();
    t.file("a.txt", "内容");
    t.file(".密.txt", "x");
    t.file("我的.key", "x");
    t.file("夹/里面.txt", "x");
    symlink(t.folder.join("a.txt"), t.folder.join("链.txt")).unwrap();
    t.e.file("外面.txt", "x");
    let before = names_in(&t.folder);
    let d = t.run(
        "return JSON.stringify([
           await trash('没有.txt'), await trash('夹'), await trash('链.txt'),
           await trash('.密.txt'), await trash('我的.key'), await trash('../Downloads/外面.txt'),
           await tried(() => fs.trash({ path: '~/Downloads/外面.txt' })),
         ]);",
    );
    let want = [
        "not_found",
        "unsupported",
        "unsupported",
        "denied",
        "denied",
        "denied",
        "denied",
    ];
    assert_eq!(says(&d), json!(want).to_string());
    assert_eq!(names_in(&t.folder), before);
    assert!(t.e.dl("外面.txt").exists() && !t.bin().exists());
}

#[test]
fn a_run_moves_only_so_many() {
    let t = T::with("下载", |o| o.limits.trash_files = 2);
    for n in ["a", "b", "c"] {
        t.file(&format!("{n}.txt"), n);
    }
    let all = "const out = []; for (const n of ['a', 'b', 'c']) out.push(await trash(n + '.txt')); return out.join();";
    let plan = t.plan(all);
    assert_eq!((plan.items.len(), plan.problems.len()), (2, 1));
    t.e.confirm(plan.id);
    for n in ["a", "b"] {
        t.file(&format!("{n}.txt"), "又有了");
    }
    let d = t.e.trigger("c");
    assert_eq!(says(&d), "好,好,limit_exceeded");
    assert!(errors(&d)[2].contains("最多把 2 个文件"));
    // 下一次运行重新算
    let again = t.e.trigger("c");
    assert_eq!(says(&again), "not_found,not_found,好");
}

/// 计划里写明会移走哪些；移走以后，那个位置是空的。
#[test]
fn a_plan_knows_what_was_moved_away() {
    let t = T::new();
    t.file("a.txt", "旧的");
    t.file("b.txt", "新的");
    let plan = t.plan(
        "await trash('a.txt');
         await fs.move({ from: folder + '/b.txt', to: folder + '/a.txt' });
         await trash('b.txt');",
    );
    let items: Vec<_> = plan.items.iter().map(|i| &i.preview.summary[..]).collect();
    assert_eq!(items.len(), 2);
    assert!(items[0].contains("/下载/a.txt 移到回收站"), "{}", items[0]);
    assert_eq!(plan.problems.len(), 1);
    assert_eq!(t.read("a.txt"), "旧的", "预演什么也不动");
    assert!(!t.bin().exists());
    assert_eq!(t.e.confirm(plan.id).done.len(), 2);
    assert_eq!(names_in(&t.folder), ["a.txt"]);
    assert_eq!(
        (t.read("a.txt"), inside(&t.bin())),
        ("新的".into(), vec!["a.txt".into()])
    );
}

/// 核对过之后别人换上来的，不移走。
#[test]
fn a_file_swapped_at_the_last_moment_is_put_back() {
    let t = T::new();
    t.file("a.txt", "内容");
    let plan = t.plan("await fs.trash({ path: folder + '/a.txt' });");
    let folder = t.folder.clone();
    at("trashing", move || {
        fs::write(folder.join("b.txt"), "别人的").unwrap();
        fs::rename(folder.join("b.txt"), folder.join("a.txt")).unwrap();
    });
    let r = t.e.confirm(plan.id);
    AT_MOMENT.set(None);
    let why = &r.skipped[0].reason;
    assert!(
        why.contains("换成了别的文件") && why.contains("没有移"),
        "{why}"
    );
    assert_eq!(
        (t.read("a.txt"), inside(&t.bin()).len()),
        ("别人的".into(), 0)
    );
}

#[test]
fn undo_never_overwrites_and_says_what_is_missing() {
    let undo = |change: &dyn Fn(&T, &Path, &Path)| {
        let t = T::new();
        t.file("a.txt", "内容");
        let run = t.run("await trash('a.txt');").entry.run_id.unwrap();
        let (file, info) = (
            t.bin().join("files/a.txt"),
            t.bin().join("info/a.txt.trashinfo"),
        );
        change(&t, &file, &info);
        let u = t.e.undo(run);
        AT_MOMENT.set(None);
        let why = u
            .skipped
            .first()
            .map_or(String::new(), |s| s.reason.clone());
        (t, why)
    };
    // 清空了；连回收站也没有了；清空以后又移进来一个同名的
    let (t, why) = undo(&|_, file, info| {
        fs::remove_file(file).unwrap();
        fs::remove_file(info).unwrap();
    });
    assert!(why.contains("已经没有 ~/下载/a.txt 了"), "{why}");
    assert!(names_in(&t.folder).is_empty());
    let (_, why) = undo(&|t, _, _| fs::remove_dir_all(t.bin()).unwrap());
    assert!(why.contains("已经没有"), "{why}");
    let (t, why) = undo(&|_, file, info| {
        fs::remove_file(file).unwrap();
        fs::write(file, "别人的").unwrap();
        fs::write(info, "[Trash Info]\nPath=/x\n").unwrap();
    });
    assert!(why.contains("已经没有"), "{why}");
    assert_eq!(inside(&t.bin()), ["a.txt"], "别人的不动");
    // 原处又有了一个；正要放回时有了一个
    let (t, why) = undo(&|t, _, _| t.file("a.txt", "新的"));
    assert!(
        why.contains("已经有别的了") && why.contains("还在回收站里"),
        "{why}"
    );
    assert_eq!(
        (t.read("a.txt"), inside(&t.bin()).len()),
        ("新的".into(), 1)
    );
    let (t, why) = undo(&|t, _, _| {
        let to = t.folder.join("a.txt");
        at("restoring", move || fs::write(to, "刚有的").unwrap());
    });
    assert!(why.contains("已经有别的了"), "{why}");
    assert_eq!(
        (t.read("a.txt"), inside(&t.bin()).len()),
        ("刚有的".into(), 1)
    );
    // 原来的文件夹没有了
    let (t, why) = undo(&|t, _, _| fs::remove_dir(&t.folder).unwrap());
    assert!(why.contains("文件夹不见了"), "{why}");
    assert_eq!(inside(&t.bin()).len(), 1);
    // U 盘重新接上以后编号变了，说明还是那一份
    let (t, why) = undo(&|_, file, _| {
        let new = file.with_file_name("b");
        write_old(&new, "内容");
        fs::rename(new, file).unwrap();
    });
    assert_eq!((why.as_str(), t.read("a.txt")), ("", "内容".into()));
    assert!(inside(&t.bin()).is_empty());
}

/// Mac 由系统的接口移，这里是假的：移进一个文件夹，叫什么由它定。
#[test]
fn the_system_may_do_the_moving() {
    let with = |answer: fn(&Path, &Path) -> Result<Option<PathBuf>, String>| {
        let t = T::with("下载", |o| {
            let bin = o.home.join("废纸篓");
            fs::create_dir(&bin).unwrap();
            o.trash = Bin::System(Arc::new(move |p| answer(p, &bin.join("a 10.30.txt"))));
        });
        t.file("a.txt", "内容");
        let d = t.run("return await trash('a.txt');");
        (t, d)
    };
    let (t, d) = with(|p, to| {
        fs::rename(p, to).unwrap();
        Ok(Some(to.into()))
    });
    assert_eq!((says(&d), names_in(&t.folder).len()), ("好", 0));
    assert!(!t.bin().exists());
    assert_eq!(t.e.undo(d.entry.run_id.unwrap()).done.len(), 1);
    assert_eq!(t.read("a.txt"), "内容");
    // 移走了，但没有说在哪里：撤销时说清楚
    let (t, d) = with(|p, to| {
        fs::rename(p, to).unwrap();
        Ok(None)
    });
    assert_eq!(says(&d), "好");
    let u = t.e.undo(d.entry.run_id.unwrap());
    assert!(
        u.skipped[0].reason.contains("自己还原"),
        "{:?}",
        u.skipped[0]
    );
    let (t, d) = with(|_, _| Err("这个磁盘没有废纸篓".into()));
    assert_eq!((says(&d), t.read("a.txt")), ("failed", "内容".into()));
    assert!(errors(&d)[0].contains("这个磁盘没有废纸篓"));
}

fn crash_ready(root: &Path) -> (PathBuf, PathBuf) {
    let e = Env::with(|o| *o = options(root));
    let folder = e.options.home.join("下载");
    fs::create_dir(&folder).unwrap();
    write_old(&folder.join("a.txt"), "内容");
    let mut p = cleaner(
        "c",
        "if ((message as any).source !== 'manual/main') return; await fs.trash({ path: folder + '/a.txt' });",
    );
    p.manifest.triggers =
        serde_json::from_value(json!([{"event": "timer", "every": "1h", "actor": "main"}]))
            .unwrap();
    e.install(p);
    e.run(Command::SetSettings {
        app: "c".into(),
        values: [("folder".into(), folder.display().to_string())].into(),
    });
    e.finish_pending("c");
    (folder, e.options.home.join(".local/share/Trash"))
}

/// 每一步都可能崩溃：重新打开后，文件不是在原处，就是在回收站里（有说明），说得清是哪一种，
/// 也不留下多余的说明。撤销也是。
#[test]
fn a_crash_at_any_step_never_loses_the_file() {
    for undoing in [false, true] {
        let mut seen = std::collections::BTreeSet::new();
        for step in 0.. {
            assert!(step < 20);
            let root = tempfile::tempdir().unwrap();
            let (folder, bin) = crash_ready(root.path());
            if !crash_at(root.path(), if undoing { 100 + step } else { step }) {
                break;
            }
            let e = reopened(root.path());
            let (run, s) = status(&e, 0);
            let there = |moved: bool| {
                let (at, other) = (names_in(&folder), inside(&bin));
                let (one, none) = if moved { (other, at) } else { (at, other) };
                assert_eq!((one.len(), none.len()), (1, 0), "{undoing} {step} {s:?}");
            };
            match s {
                OperationStatus::Succeeded => there(!undoing),
                OperationStatus::NotExecuted => there(undoing),
                s => panic!("{undoing} {step} {s:?}"),
            }
            // 还在回收站里的，这时能放回来
            if undoing != (s == OperationStatus::Succeeded) {
                let run = if undoing { status(&e, 1).0 } else { run };
                assert_eq!(e.undo(run).done.len(), 1, "{undoing} {step}");
            }
            there(false);
            assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "内容");
            seen.insert(s == OperationStatus::Succeeded);
        }
        assert_eq!(seen.len(), 2, "两种都碰到过：{undoing}");
    }
}
