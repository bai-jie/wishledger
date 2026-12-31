//! 复制文件（`builtin/copy.rs`）。磁盘是假的（`Fake`）：不用真的插拔，也不写满真的磁盘。

use std::{
    io,
    os::{
        fd::BorrowedFd,
        unix::fs::{MetadataExt, PermissionsExt, symlink},
    },
    sync::Condvar,
};

use super::*;
use crate::{
    approver::Outcome,
    builtin::disk::{Disks, Format, Space},
    core::{AT_MOMENT, CRASH_AT_STEP},
    failure::{CLOSING, HALTED},
    progress::FileProgress,
};

const GB: u64 = 1_000_000_000;

type Asked = Box<dyn FnMut(usize) + Send>;

/// 假的磁盘：几个文件夹各是一个磁盘的最上一层，别的都算系统盘。
#[derive(Default)]
pub(super) struct Fake {
    pub tops: Mutex<Vec<(PathBuf, Space)>>,
    pub format: Mutex<Format>,
    /// 每问一次还剩多少，先做这个
    pub asked: Mutex<Option<Asked>>,
    pub asks: AtomicUsize,
    /// 不算单独挂载的，如 btrfs 的子卷
    pub not_mounted: AtomicBool,
}

impl Fake {
    /// 接上一个磁盘。
    pub fn plug(&self, top: &Path, free: u64) {
        self.unplug(top);
        let space = Space { total: free, free };
        self.tops.lock().unwrap().push((top.into(), space));
    }
    pub fn unplug(&self, top: &Path) {
        self.tops.lock().unwrap().retain(|(p, _)| p != top);
    }
}

fn id(p: &Path) -> Option<(u64, u64)> {
    p.metadata().ok().map(|m| (m.dev(), m.ino()))
}

impl Disks for Fake {
    fn space(&self, dir: BorrowedFd) -> io::Result<Space> {
        let n = self.asks.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = &mut *self.asked.lock().unwrap() {
            f(n);
        }
        // 从这里往上走，先碰到哪个磁盘的最上一层
        let tops = self.tops.lock().unwrap().clone();
        let mut at = fs::File::from(dir.try_clone_to_owned()?);
        loop {
            use rustix::fs::{Mode, OFlags, fstat, openat};
            let s = fstat(&at)?;
            #[allow(clippy::unnecessary_cast)]
            let here = Some((s.st_dev as u64, s.st_ino as u64));
            if let Some((_, space)) = tops.iter().find(|(p, _)| id(p) == here) {
                return Ok(*space);
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let up = fs::File::from(openat(&at, "..", flags, Mode::empty())?);
            if fstat(&up)?.st_ino == s.st_ino {
                let (total, free) = (1000 * GB, 1000 * GB);
                return Ok(Space { total, free });
            }
            at = up;
        }
    }
    fn top(&self, dir: &Path) -> io::Result<PathBuf> {
        let tops = self.tops.lock().unwrap();
        let of = (tops.iter())
            .filter(|(p, _)| dir.starts_with(p))
            .max_by_key(|(p, _)| p.as_os_str().len());
        Ok(of.map_or("/".into(), |(p, _)| p.clone()))
    }
    fn mounted(&self, top: &Path) -> bool {
        !self.not_mounted.load(Ordering::Relaxed)
            && self.tops.lock().unwrap().iter().any(|(p, _)| p == top)
    }
    fn format(&self, _: BorrowedFd) -> Format {
        *self.format.lock().unwrap()
    }
    /// 测试里的文件都在同一个文件系统上，不关掉就看不出要占多少
    fn clones(&self) -> bool {
        false
    }
}

/// 从“原件”往“备份”复制的应用，`body` 里 `from`、`to` 是这两个文件夹。
fn copier(id: &str, body: &str) -> Package {
    let folder = |title: &str| json!({"title": title, "type": "folder", "required": true});
    let both = json!([{"setting": "from"}, {"setting": "to"}]);
    let m = json!({
        "settings": {"from": folder("从哪里"), "to": folder("到哪里")},
        "permissions": {"fs.copy": both, "fs.move": [{"setting": "to"}], "state": true},
    });
    let code = format!(
        "const {{ from, to }} = context.settings;
         const tried = async (f: () => Promise<any>) => {{ try {{ await f(); return '好'; }} catch (e) {{ return e.code; }} }};
         {body}"
    );
    package(id, 1, m, &actor(&code))
}

/// 启用时不做，触发时才做。
const LATER: &str = "if (!(await state.get({key: 'on'})).value) { await state.set({key: 'on', value: true}); return; }";

struct Two {
    e: Env,
    from: PathBuf,
    to: PathBuf,
    disks: Arc<Fake>,
}

fn choose(e: &Env, app: &str, from: &Path, to: &Path) {
    let text = |p: &Path| p.display().to_string();
    e.run(Command::SetSettings {
        app: app.into(),
        values: [("from".into(), text(from)), ("to".into(), text(to))].into(),
    });
}

impl Two {
    fn new() -> Self {
        Self::with(|_| {})
    }
    /// “备份”在另一个假的磁盘上。
    fn with(f: impl FnOnce(&mut SystemOptions)) -> Self {
        let disks = Arc::new(Fake::default());
        let e = Env::with(|o| {
            o.disks = disks.clone();
            f(o);
        });
        let home = e.options.home.clone();
        let (from, to) = (home.join("原件"), home.join("U盘/备份"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        disks.plug(&home.join("U盘"), 100 * GB);
        Self { e, from, to, disks }
    }
    fn install(&self, id: &str, body: &str) {
        self.e.install(copier(id, body));
        choose(&self.e, id, &self.from, &self.to);
    }
    /// 启用，再运行一次。
    fn run(&self, id: &str, body: &str) -> RunDetail {
        self.install(id, &format!("{LATER} {body}"));
        self.e.finish_pending(id);
        self.e.trigger(id)
    }
    /// 在预演、确认的计划里做；和测试在同一个线程，所以 `AT_MOMENT` 管得到。
    fn plan(&self, id: &str, body: &str) -> Plan {
        self.install(id, body);
        self.e.confirm_permissions(id);
        self.e.preview(id)
    }
    fn file(&self, name: &str, content: &str) {
        write_old(&self.from.join(name), content);
    }
    fn there(&self) -> Vec<String> {
        names_in(&self.to)
    }
    fn copy(&self, name: &str) -> String {
        fs::read_to_string(self.to.join(name)).unwrap()
    }
    fn progress(&self) -> Vec<FileProgress> {
        match self.e.run(Command::FileProgress { app: None }) {
            Response::FileProgress(p) => p,
            r => panic!("{r:?}"),
        }
    }
}

/// 复制文件的请求，各自出了什么错。
fn errors(d: &RunDetail) -> Vec<&str> {
    (d.operations.iter())
        .filter(|o| o.capability == "fs.copy")
        .map(|o| o.error.as_deref().unwrap_or_default())
        .collect()
}

pub(super) fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

pub(super) fn at(name: &'static str, f: impl FnOnce() + 'static) {
    let mut f = Some(f);
    AT_MOMENT.set(Some(Box::new(move |now| {
        if now == name
            && let Some(f) = f.take()
        {
            f();
        }
    })));
}

const ONE: &str =
    "return JSON.stringify(await fs.copy({ from: from + '/a.txt', to: to + '/a.txt' }));";

#[test]
fn a_copy_keeps_the_time_and_undo_deletes_it() {
    let t = Two::new();
    t.file("a.txt", "内容");
    fs::set_permissions(t.from.join("a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    // 应用说的话只记开头一段，临时文件夹的路径可能很长（Mac 上），所以去掉
    let d = t.run(
        "c",
        "const r = await fs.copy({ from: from + '/a.txt', to: to + '/新/子/a.txt' });
         return JSON.stringify(r).replaceAll(r.to.slice(0, -'/新/子/a.txt'.length), '');",
    );
    let to = t.to.join("新/子/a.txt");
    let want = json!({
        "to": "/新/子/a.txt", "size": 6, "modified_ms": T0 - 3_600_000,
        "created_dirs": ["/新", "/新/子"],
    });
    assert_eq!(serde_json::from_str::<Value>(says(&d)).unwrap(), want);
    let (old, new) = (t.from.join("a.txt"), to.metadata().unwrap());
    assert_eq!(
        new.modified().unwrap(),
        old.metadata().unwrap().modified().unwrap()
    );
    assert_eq!(new.permissions().mode() & 0o777, 0o640);
    assert_ne!(new.ino(), old.metadata().unwrap().ino());
    assert_eq!(names_in(&t.to.join("新/子")), ["a.txt"], "没有留下临时的");
    assert!(
        d.entry.summary.contains("复制了 1 个文件"),
        "{}",
        d.entry.summary
    );
    let u = t.e.undo(d.entry.run_id.unwrap());
    assert_eq!(u.done, ["删掉复制出来的 ~/U盘/备份/新/子/a.txt"]);
    assert_eq!(u.removed_dirs.len(), 2);
    assert_eq!(
        (t.there(), names_in(&t.from)),
        (vec![], vec!["a.txt".into()])
    );
}

/// 撤销只在两份还一模一样时删，不会删掉仅剩的一份。
#[test]
fn undo_never_deletes_the_only_copy() {
    let undo = |change: &dyn Fn(&Two)| {
        let t = Two::new();
        t.file("a.txt", "内容");
        let run = t.run("c", ONE).entry.run_id.unwrap();
        change(&t);
        let u = t.e.undo(run);
        AT_MOMENT.set(None);
        let why = u
            .skipped
            .first()
            .map_or(String::new(), |s| s.reason.clone());
        (t, why)
    };
    let (t, why) = undo(&|t| write_old(&t.to.join("a.txt"), "改过"));
    assert!(why.contains("不一样") && why.contains("没有删"), "{why}");
    assert_eq!(t.copy("a.txt"), "改过");
    let (t, why) = undo(&|t| fs::remove_file(t.from.join("a.txt")).unwrap());
    assert!(why.contains("仅剩的一份"), "{why}");
    assert_eq!(t.copy("a.txt"), "内容");
    // 原来的改过了：旧的内容只剩副本里有
    let (t, why) = undo(&|t| t.file("a.txt", "新的"));
    assert!(why.contains("不一样"), "{why}");
    assert_eq!(t.copy("a.txt"), "内容");
    // U 盘重新接上以后编号变了，内容还一样
    let (t, why) = undo(&|t| {
        fs::write(t.to.join("b.txt"), "内容").unwrap();
        fs::rename(t.to.join("b.txt"), t.to.join("a.txt")).unwrap();
    });
    assert_eq!((why.as_str(), t.there()), ("", vec![]));
    // 看完、正要删的时候换上来的
    let (t, why) = undo(&|t| {
        let to = t.to.clone();
        at("deleting", move || {
            fs::write(to.join("b.txt"), "别人的").unwrap();
            fs::rename(to.join("b.txt"), to.join("a.txt")).unwrap();
        });
    });
    assert!(why.contains("换成了别的文件"), "{why}");
    assert_eq!(
        (t.copy("a.txt"), t.there()),
        ("别人的".into(), vec!["a.txt".into()])
    );
    let (_, why) = undo(&|t| fs::remove_file(t.to.join("a.txt")).unwrap());
    assert!(why.contains("不存在"), "{why}");
}

#[test]
fn nothing_is_overwritten_and_only_plain_files_are_copied() {
    let t = Two::new();
    t.file("a.txt", "内容");
    t.file(".密.txt", "x");
    t.file("我的.key", "x");
    fs::create_dir(t.from.join("夹")).unwrap();
    symlink(t.from.join("a.txt"), t.from.join("链.txt")).unwrap();
    symlink(&t.from, t.to.join("通回去")).unwrap();
    fs::write(t.to.join("有了.txt"), "别人的").unwrap();
    t.e.file("外面.txt", "x");
    let d = t.run(
        "c",
        "const c = (a: string, b: string) => tried(() => fs.copy({ from: a, to: b }));
         return JSON.stringify([
           await c(from + '/a.txt', to + '/有了.txt'),
           await c(from + '/a.txt', from + '/a.txt'),
           await c(from + '/没有.txt', to + '/a.txt'),
           await c(from + '/链.txt', to + '/a.txt'),
           await c(from + '/夹', to + '/夹'),
           await c(from + '/a.txt', to + '/a.sh'),
           await c(from + '/a.txt', to + '/requirements.txt'),
           await c(from + '/.密.txt', to + '/密.txt'),
           await c(from + '/a.txt', to + '/.a.txt'),
           await c(from + '/我的.key', to + '/我的.key'),
           await c('~/Downloads/外面.txt', to + '/a.txt'),
           await c(from + '/a.txt', '~/Downloads/a.txt'),
           await c(from + '/a.txt', to + '/../a.txt'),
           await c(from + '/a.txt', to + '/通回去/a.txt'),
         ]);",
    );
    let want = [
        "already_exists",
        "invalid_args",
        "not_found",
        "unsupported",
        "unsupported",
        "denied",
        "denied",
        "denied",
        "denied",
        "denied",
        "denied",
        "denied",
        // 写了 `..`：看不出在哪里，不在范围里
        "denied",
        // 目标其实就是原来那个
        "invalid_args",
    ];
    assert_eq!(says(&d), json!(want).to_string());
    assert_eq!(t.there(), ["有了.txt", "通回去"]);
    assert_eq!(t.copy("有了.txt"), "别人的");
    // 写好了、正要换成正式的名字时，别人放了一个
    let t = Two::new();
    t.file("a.txt", "内容");
    let plan = t.plan("c", ONE);
    let to = t.to.clone();
    at("placing", move || {
        fs::write(to.join("a.txt"), "别人的").unwrap()
    });
    let r = t.e.confirm(plan.id);
    AT_MOMENT.set(None);
    assert!(
        r.done.is_empty() && r.skipped[0].reason.contains("已存在"),
        "{r:?}"
    );
    assert_eq!(
        (t.copy("a.txt"), t.there()),
        ("别人的".into(), vec!["a.txt".into()])
    );
}

/// 复制时原来的文件变了：不留下一半新一半旧的。
#[test]
fn a_file_that_changes_while_being_copied_is_not_copied() {
    let big = "x".repeat(3 << 20);
    type Change = fn(&Path, &str);
    let changes: [(&str, Change); 6] = [
        ("copying", |p, big| {
            fs::write(p, format!("{big}更长")).unwrap()
        }),
        ("copying", |p, _| fs::write(p, "短").unwrap()),
        ("copying", |p, big| {
            fs::write(p, big.replace('x', "y")).unwrap()
        }),
        // 整个换掉
        ("copying", |p, big| {
            fs::write(p.with_extension("new"), big).unwrap();
            fs::rename(p.with_extension("new"), p).unwrap();
        }),
        ("copied", |p, big| {
            fs::write(p, big.replace('x', "y")).unwrap()
        }),
        // 改了内容，又把时间改回去
        ("copied", |p, big| {
            let was = p.metadata().unwrap().modified().unwrap();
            fs::write(p, big.replace('x', "y")).unwrap();
            fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(was)
                .unwrap();
        }),
    ];
    for (i, (when, change)) in changes.into_iter().enumerate() {
        let t = Two::new();
        t.file("a.txt", &big);
        let plan = t.plan("c", ONE);
        let (p, text) = (t.from.join("a.txt"), big.clone());
        at(when, move || change(&p, &text));
        let r = t.e.confirm(plan.id);
        AT_MOMENT.set(None);
        assert!(r.done.is_empty(), "{i}");
        assert!(
            r.skipped[0].reason.contains("在复制的时候变了"),
            "{i} {r:?}"
        );
        assert_eq!(t.there(), Vec::<String>::new(), "{i}");
    }
}

/// 预演里要看得到前面的请求做了什么：先把旧的移开，再把新的复制到那里。
#[test]
fn a_plan_can_move_the_old_one_away_and_copy_the_new_one() {
    let t = Two::new();
    t.file("a.txt", "新的");
    fs::write(t.to.join("a.txt"), "旧的").unwrap();
    let plan = t.plan(
        "c",
        "await fs.move({ from: to + '/a.txt', to: to + '/以前的/a.txt' });
         await fs.copy({ from: from + '/a.txt', to: to + '/a.txt' });
         console.log(await tried(() => fs.copy({ from: from + '/a.txt', to: to + '/a.txt' })));
         console.log(await tried(() => fs.move({ from: to + '/a.txt', to: to + '/以前的/a.txt' })));",
    );
    assert_eq!(plan.items.len(), 2, "{plan:?}");
    assert_eq!(
        plan.problems.len(),
        2,
        "同一个地方不能放两次：{:?}",
        plan.problems
    );
    assert!(plan.items[1].undoable);
    let r = t.e.confirm(plan.id);
    assert_eq!((r.done.len(), r.skipped.len()), (2, 0), "{r:?}");
    assert_eq!(
        (t.copy("a.txt"), t.copy("以前的/a.txt")),
        ("新的".into(), "旧的".into())
    );
    t.e.undo(r.run_id);
    assert_eq!(
        (t.copy("a.txt"), t.there()),
        ("旧的".into(), vec!["a.txt".into()])
    );
}

#[test]
fn a_disk_is_never_filled_up() {
    let t = Two::new();
    let usb = t.e.options.home.join("U盘");
    for n in ["a", "b", "c"] {
        t.file(&format!("{n}.txt"), &"x".repeat(1_000_000));
    }
    let all = "const out = []; for (const n of ['a', 'b', 'c']) out.push(await tried(() => fs.copy({ from: `${from}/${n}.txt`, to: `${to}/${n}.txt` })));";
    // 要给别的程序留 16 MB：放得下两个，放不下三个；预演时就算得出来
    t.disks.plug(&usb, 18_500_000);
    let plan = t.plan("p", all);
    assert_eq!((plan.items.len(), plan.problems.len()), (2, 1));
    let why = &plan.problems[0];
    assert!(why.contains("放不下") && why.contains("差 500 KB"), "{why}");
    // 一点也放不下的，不会先写一半
    t.disks.plug(&usb, 16_000_000);
    let d = t.run("c", &format!("{all} return out.join();"));
    assert_eq!(says(&d), ["limit_exceeded"; 3].join(","));
    assert!(t.there().is_empty());
    // 复制的途中，别的程序把地方占了
    let t = Two::new();
    t.file("a.txt", &"x".repeat(4 << 20));
    let plan = t.plan("c", ONE);
    let (disks, usb) = (t.disks.clone(), t.e.options.home.join("U盘"));
    at("copying", move || disks.plug(&usb, 17_000_000));
    let r = t.e.confirm(plan.id);
    AT_MOMENT.set(None);
    assert!(r.skipped[0].reason.contains("放不下"), "{r:?}");
    assert!(t.there().is_empty());
    // 那个磁盘的格式放不了的
    let t = Two::new();
    t.file("a.txt", "x");
    let (small_files, plain_names) = (true, true);
    *t.disks.format.lock().unwrap() = Format {
        small_files,
        plain_names,
    };
    let d = t.run(
        "c",
        "return [await tried(() => fs.copy({ from: from + '/a.txt', to: to + '/10:30.txt' })),
                 await tried(() => fs.copy({ from: from + '/a.txt', to: to + '/a?/a.txt' })),
                 await tried(() => fs.copy({ from: from + '/a.txt', to: to + '/a.txt' }))].join();",
    );
    assert_eq!(says(&d), "unsupported,unsupported,好");
}

#[test]
fn how_much_can_be_copied_is_limited() {
    let t = Two::with(|o| {
        o.limits.copy_file_bytes = 1000;
        o.limits.copy_run_bytes = 2500;
    });
    for (n, size) in [("a", 1000), ("b", 1000), ("c", 1000), ("大", 1001)] {
        t.file(&format!("{n}.txt"), &"x".repeat(size));
    }
    let all = "const out = []; for (const n of ['大', 'a', 'b', 'c']) out.push(await tried(() => fs.copy({ from: `${from}/${n}.txt`, to: `${to}/${n}.txt` }))); return out.join();";
    let d = t.run("c", all);
    assert_eq!(says(&d), "limit_exceeded,好,好,limit_exceeded");
    // 计划里的也一起算
    let t2 = t.plan("p", &all.replace("${to}/", "${to}/又/"));
    assert_eq!((t2.items.len(), t2.problems.len()), (2, 2));
    assert!(
        t2.problems[1].contains("加起来超过 2 KB") || t2.problems[1].contains("加起来超过 3 KB")
    );
}

/// 磁盘没有接上：文件夹没有了，或只剩下空的，都不能写进这台机器里。
#[test]
fn a_disk_that_is_not_connected_is_noticed() {
    let t = Two::new();
    let usb = t.e.options.home.join("U盘");
    // 选的就是磁盘的最上一层
    let to = usb.clone();
    t.file("a.txt", "一");
    t.file("b.txt", "二");
    let body = format!(
        "{LATER} const out = []; for (const n of ['a', 'b']) out.push(await tried(() => fs.copy({{ from: `${{from}}/${{n}}.txt`, to: `${{to}}/${{n}}.txt` }}))); return out.join();"
    );
    t.e.install(copier("c", &body));
    choose(&t.e, "c", &t.from, &to);
    t.e.finish_pending("c");
    fs::remove_file(t.from.join("b.txt")).unwrap();
    assert_eq!(says(&t.e.trigger("c")), "好,not_found");
    t.file("b.txt", "二");
    // 拔掉了，挂载点还在
    let away = t.e.options.home.join("拔下来的");
    fs::rename(&usb, &away).unwrap();
    fs::create_dir(&usb).unwrap();
    t.disks.unplug(&usb);
    let d = t.e.trigger("c");
    assert_eq!(says(&d), "not_found,not_found");
    let why = errors(&d)[0];
    assert!(why.contains("所在的磁盘没有接上"), "{why}");
    assert!(names_in(&usb).is_empty());
    // 连挂载点也没有了
    fs::remove_dir(&usb).unwrap();
    assert_eq!(says(&t.e.trigger("c")), "not_found,not_found");
    assert!(!usb.exists(), "不会悄悄另建一个");
    // 接回来
    fs::rename(&away, &usb).unwrap();
    t.disks.plug(&usb, 100 * GB);
    assert_eq!(says(&t.e.trigger("c")), "already_exists,好");
    // 真的换了地方：重新启用就以现在的为准
    t.disks.unplug(&usb);
    fs::remove_file(usb.join("a.txt")).unwrap();
    assert_eq!(says(&t.e.trigger("c")), "not_found,not_found");
    t.e.run(Command::Disable { app: "c".into() });
    t.e.run(Command::Enable { app: "c".into() });
    assert_eq!(says(&t.e.trigger("c")), "好,already_exists");
    // 卸载后什么也不留
    let rows = |e: &Env| {
        let count = |tx: &rusqlite::Transaction| {
            tx.query_row("SELECT count(*) FROM copied_to", [], |r| r.get::<_, i64>(0))
        };
        e.sys().core().store.tx(count).unwrap()
    };
    assert_eq!(rows(&t.e), 1);
    super::uninstall::uninstall(&t.e, "c", true);
    assert_eq!(rows(&t.e), 0);
}

/// 等到 `n` 次问过还剩多少，卡在那里，直到放行。
struct Gate(Mutex<bool>, Condvar);

fn hold(disks: &Fake, from: usize) -> Arc<Gate> {
    let gate = Arc::new(Gate(Mutex::new(false), Condvar::new()));
    let g = gate.clone();
    let base = disks.asks.load(Ordering::SeqCst);
    *disks.asked.lock().unwrap() = Some(Box::new(move |n| {
        if n == base + from {
            let open = g.0.lock().unwrap();
            drop(g.1.wait_while(open, |open| !*open).unwrap());
        }
    }));
    gate
}

fn open(g: &Gate) {
    // 让“多久看一次要不要停”过去
    std::thread::sleep(Duration::from_millis(400));
    *g.0.lock().unwrap() = true;
    g.1.notify_all();
}

/// 复制得久，用户看得到做到哪里，能停；应用停用、系统退出也停。都不留下东西。
#[test]
fn a_long_copy_can_be_watched_and_stopped() {
    let body = format!(
        "{LATER} const out = [];
         for (const n of ['a', 'b']) out.push(await tried(() => fs.copy({{ from: `${{from}}/${{n}}.txt`, to: `${{to}}/${{n}}.txt` }})));
         await state.set({{ key: 'out', value: out }}); return out.join();"
    );
    let run = |stop: &dyn Fn(&Two, i64)| {
        let t = Two::with(|o| o.limits.run_time = Duration::from_secs(5));
        t.file("a.txt", "小");
        t.file("b.txt", &"x".repeat(5 << 20));
        t.install("c", &body);
        t.e.finish_pending("c");
        // a 预演、写之前各问一次；b 也是，之后每写 1 MB 问一次
        let gate = hold(&t.disks, 5);
        let d = std::thread::scope(|s| {
            let r = s.spawn(|| t.e.trigger("c"));
            let p = loop {
                if let [p] = &t.progress()[..]
                    && p.done >= 2 << 20
                {
                    break p.clone();
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            assert!(p.active && !p.stopping && p.path.ends_with("/原件/b.txt"));
            assert_eq!(
                (p.size, p.copies, p.copied, p.app.as_str()),
                (5 << 20, 1, 3, "c")
            );
            assert_eq!(t.there().len(), 2, "正在写临时的");
            // 正在写的，不会当成没写完的删掉
            t.e.sys().core().clear_unfinished().unwrap();
            assert_eq!(t.there().len(), 2);
            stop(&t, p.run);
            open(&gate);
            r.join().unwrap()
        });
        (t, d)
    };
    let (t, d) = run(&|t, run| {
        t.e.run(Command::StopFiles { run });
        assert!(t.progress()[0].stopping);
    });
    // 停止以后还能存自己的数据
    assert_eq!(says(&d), "好,denied");
    assert_eq!(errors(&d)[1], HALTED);
    assert_eq!((t.there(), t.progress()), (vec!["a.txt".into()], vec![]));
    let (t, d) = run(&|t, _| drop(t.e.run(Command::Disable { app: "c".into() })));
    assert!(d.entry.error.unwrap().contains("停用"));
    assert_eq!(t.there(), ["a.txt"]);
    let (t, d) = run(&|t, _| t.e.sys().core().close());
    assert_eq!(errors(&d)[1], CLOSING);
    assert_eq!(t.there(), ["a.txt"]);
    // 比运行的时间上限还久，也照样做完
    let (t, d) = run(&|_, _| std::thread::sleep(Duration::from_secs(5)));
    assert_eq!(
        (says(&d), t.there()),
        ("好,好", vec!["a.txt".into(), "b.txt".into()])
    );
}

/// 执行计划时也能停；后面的不做，应用也不启用。
#[test]
fn a_plan_can_be_stopped() {
    let t = Two::new();
    for n in ["a", "b", "c"] {
        t.file(&format!("{n}.txt"), "x");
    }
    let plan = t.plan("c", "for (const n of ['a', 'b', 'c']) await fs.copy({ from: `${from}/${n}.txt`, to: `${to}/${n}.txt` });");
    assert_eq!(plan.items.len(), 3);
    let gate = hold(&t.disks, 3);
    let r = std::thread::scope(|s| {
        let r = s.spawn(|| t.e.confirm(plan.id));
        while t
            .progress()
            .first()
            .is_none_or(|p| p.copies < 1 || !p.active)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        let run = t.progress()[0].run;
        t.e.run(Command::StopFiles { run });
        open(&gate);
        r.join().unwrap()
    });
    assert_eq!(t.there(), ["a.txt", "b.txt"], "太小，来不及停的那个做完了");
    assert_eq!((r.done.len(), r.skipped[0].reason.as_str()), (2, HALTED));
    assert!(!r.enabled && t.e.app("c").active.is_none());
}

/// 只能复制进自己不读的文件夹，或两边都让它读：不然就读到了用户没有选的（D330）。
/// 不许读的地方，也不许复制出去。
#[test]
fn copying_does_not_get_around_what_may_be_read() {
    let t = Two::new();
    t.file("a.txt", "x");
    let body = "return await tried(() => fs.copy({ from: from + '/a.txt', to: to + '/a.txt' }));";
    let reads = |id: &str, folders: Value| {
        let mut p = copier(id, &format!("{LATER} {body}"));
        let more: crate::manifest::PermissionSpec = serde_json::from_value(folders).unwrap();
        p.manifest.permissions.insert("fs.read".into(), more);
        t.e.install(p);
        choose(&t.e, id, &t.from, &t.to);
        t.e.finish_pending(id);
        t.e.trigger(id)
    };
    let d = reads("r", json!([{"setting": "to"}]));
    assert_eq!(says(&d), "denied");
    let f = t.e.sys().core().failure_of_run(d.entry.run_id.unwrap());
    assert!(f.unwrap().is_none(), "应用自己处理了，不算失败");
    assert!(errors(&d)[0].contains("复制进自己能读的"));
    assert_eq!(
        says(&reads(
            "both",
            json!([{"setting": "to"}, {"setting": "from"}])
        )),
        "好"
    );
    t.e.run(Command::AddRule {
        rule: serde_json::from_value(json!({
            "outcome": Outcome::Deny, "capability": "fs.read", "folders": [t.from],
        }))
        .unwrap(),
    });
    assert_eq!(says(&t.run("c", body)), "denied");
}

// ---------- 崩溃 ----------

/// 有定时 trigger 时预演用定时消息，于是计划为空。
const MANUAL: &str = "if ((message as any).source !== 'manual/main') return;";
const NEW: &str = "await fs.copy({ from: from + '/a.txt', to: to + '/新/a.txt' });";

fn crash_ready(root: &Path) -> (PathBuf, PathBuf) {
    let e = Env::with(|o| *o = options(root));
    let (from, to) = (e.options.home.join("原件"), e.options.home.join("备份"));
    fs::create_dir_all(&from).unwrap();
    fs::create_dir_all(&to).unwrap();
    write_old(&from.join("a.txt"), "内容");
    let mut p = copier("c", &format!("{MANUAL} {NEW}"));
    p.manifest.triggers =
        serde_json::from_value(json!([{"event": "timer", "every": "1h", "actor": "main"}]))
            .unwrap();
    e.install(p);
    choose(&e, "c", &from, &to);
    e.finish_pending("c");
    (from, to)
}

/// 运行应用 c，在第几步崩溃；`step` 100 以上是在撤销的途中。回收站的测试也用它。
pub(super) fn crash_child(s: &System, step: i64) {
    let run = Command::Trigger { app: "c".into() };
    if step < 100 {
        CRASH_AT_STEP.store(step, Ordering::SeqCst);
        s.execute(run).unwrap();
        return;
    }
    let Response::Triggered(d) = s.execute(run).unwrap() else {
        panic!()
    };
    CRASH_AT_STEP.store(step - 100, Ordering::SeqCst);
    let run = d.entry.run_id.unwrap();
    s.execute(Command::UndoRun { run }).unwrap();
}

/// 返回真的崩溃了没有：步数超出时会正常做完。
pub(super) fn crash_at(root: &Path, step: i64) -> bool {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["tests::crash_child", "--exact"])
        .env(CHILD, format!("{}|copy:{step}", root.display()))
        .output()
        .unwrap();
    use std::os::unix::process::ExitStatusExt;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let crashed = out.status.signal() == Some(6);
    assert!(crashed || out.status.success(), "{text}");
    crashed
}

pub(super) fn status(e: &Env, at: usize) -> (i64, OperationStatus) {
    let run = e.timeline()[at].run_id.unwrap();
    let Response::Run(d) = e.run(Command::Run { run }) else {
        panic!()
    };
    (run, d.operations[0].status)
}

fn unfinished(e: &Env) -> i64 {
    let count = |tx: &rusqlite::Transaction| {
        let sql = "SELECT count(*) FROM unfinished_copies";
        tx.query_row(sql, [], |r| r.get(0))
    };
    e.sys().core().store.tx(count).unwrap()
}

/// 每一步都可能崩溃：重新打开后要么没有做，要么完整，说得清是哪一种，也不留下临时的。
#[test]
fn a_crash_at_any_step_leaves_no_half_files() {
    let mut seen = std::collections::BTreeSet::new();
    for step in 0.. {
        assert!(step < 20);
        let root = tempfile::tempdir().unwrap();
        let (from, to) = crash_ready(root.path());
        if !crash_at(root.path(), step) {
            break;
        }
        let half = to.join("新").is_dir() && !to.join("新/a.txt").exists();
        let e = reopened(root.path());
        let (run, s) = status(&e, 0);
        assert_eq!(fs::read_to_string(from.join("a.txt")).unwrap(), "内容");
        if s == OperationStatus::Succeeded {
            assert_eq!(names_in(&to.join("新")), ["a.txt"], "{step}");
            assert_eq!(fs::read_to_string(to.join("新/a.txt")).unwrap(), "内容");
            e.undo(run);
        } else {
            assert_eq!(s, OperationStatus::NotExecuted, "{step}");
            assert!(half, "{step}");
        }
        assert!(names_in(&to).is_empty(), "{step}");
        assert_eq!(unfinished(&e), 0, "{step}");
        seen.insert(s == OperationStatus::Succeeded);
    }
    assert_eq!(seen.len(), 2, "两种都碰到过");
}

/// 撤销的每一步也是：要么副本还在，要么删了；原来的文件一直在。
#[test]
fn a_crash_at_any_step_of_undo_is_put_right() {
    let mut seen = std::collections::BTreeSet::new();
    for step in 100.. {
        assert!(step < 120);
        let root = tempfile::tempdir().unwrap();
        let (from, to) = crash_ready(root.path());
        if !crash_at(root.path(), step) {
            break;
        }
        let e = reopened(root.path());
        let (_, s) = status(&e, 0);
        assert_eq!(fs::read_to_string(from.join("a.txt")).unwrap(), "内容");
        let left = names_in(&to.join("新"));
        match s {
            OperationStatus::Succeeded => assert!(left.is_empty(), "{step} {left:?}"),
            OperationStatus::NotExecuted => {
                assert_eq!(left, ["a.txt"], "{step}");
                e.undo(status(&e, 1).0);
                assert!(names_in(&to).is_empty(), "{step}");
            }
            s => panic!("{step} {s:?}"),
        }
        seen.insert(s == OperationStatus::Succeeded);
    }
    assert_eq!(seen.len(), 2, "两种都碰到过");
}

/// 写到一半时磁盘拔掉、系统也崩溃了：等磁盘回来，再把没写完的删掉。
#[test]
fn what_is_left_on_an_unplugged_disk_is_cleaned_when_it_is_back() {
    // 刚建了临时的；写好了、记下了，还没有换成正式的名字
    for (step, want) in [
        (0, OperationStatus::NotExecuted),
        (2, OperationStatus::Unknown),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (_, to) = crash_ready(root.path());
        assert!(crash_at(root.path(), step));
        let temp = names_in(&to.join("新"));
        assert!(
            temp.len() == 1 && temp[0].starts_with(".wishledger-tmp-"),
            "{temp:?}"
        );
        let away = to.with_file_name("拔下来的");
        fs::rename(&to, &away).unwrap();
        let e = reopened(root.path());
        assert_eq!(status(&e, 0).1, want);
        // 每一分钟找一次；没有接上时记着
        e.sys().watch_files().unwrap();
        assert_eq!(unfinished(&e), 1);
        fs::rename(&away, &to).unwrap();
        fs::write(to.join("新/别的"), "x").unwrap();
        e.sys().core().clear_unfinished().unwrap();
        assert_eq!(names_in(&to.join("新")).len(), 2, "刚找过");
        e.sys().core().unfinished.look_again();
        e.sys().watch_files().unwrap();
        assert_eq!(
            (names_in(&to.join("新")), unfinished(&e)),
            (vec!["别的".into()], 0)
        );
    }
}

/// 出了错、临时的又删不掉（这里是文件夹改成了只读）：记着，以后再删。
#[test]
fn a_leftover_that_cannot_be_removed_now_is_removed_later() {
    if rustix::process::geteuid().is_root() {
        eprintln!("跳过：root 不受只读限制");
        return;
    }
    let t = Two::new();
    t.file("a.txt", "x");
    let plan = t.plan("c", ONE);
    let mode = |to: &Path, m| fs::set_permissions(to, fs::Permissions::from_mode(m)).unwrap();
    let to = t.to.clone();
    at("placing", move || mode(&to, 0o500));
    let r = t.e.confirm(plan.id);
    AT_MOMENT.set(None);
    mode(&t.to, 0o700);
    assert_eq!(
        (r.done.len(), t.there().len(), unfinished(&t.e)),
        (0, 1, 1),
        "{r:?}"
    );
    t.e.sys().core().clear_unfinished().unwrap();
    assert_eq!((t.there(), unfinished(&t.e)), (vec![], 0));
}
