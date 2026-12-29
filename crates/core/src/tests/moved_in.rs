//! agent 的命令从开始到写回，用户在每个时刻放进来、改过的文件都不能丢（D42）。
//! 用 `AT_MOMENT` 停在那一刻动手，不靠等多少毫秒。

use std::{cell::RefCell, rc::Rc};

use super::{
    write_back::{request, setup, start, tree},
    *,
};
use crate::core::AT_MOMENT;

/// 在这一刻做一次。返回做过没有。
fn at(name: &'static str, f: impl FnOnce() + 'static) -> Rc<RefCell<bool>> {
    let done = Rc::new(RefCell::new(false));
    let (d, mut f) = (done.clone(), Some(f));
    AT_MOMENT.set(Some(Box::new(move |now| {
        if now == name
            && let Some(f) = f.take()
        {
            f();
            *d.borrow_mut() = true;
        }
    })));
    done
}

fn cmd(e: &Env, command: &str) -> Value {
    let run = start(e.sys());
    let r = request(e.sys(), run, "cmd.run", json!({"command": command}));
    AT_MOMENT.set(None);
    r
}

fn proj(e: &Env) -> PathBuf {
    e.options.home.join("proj")
}

fn blocked(e: &Env, r: &Value) -> Vec<String> {
    let all = r["blocked"].as_array().unwrap().iter();
    let mut out: Vec<String> = all
        .map(|b| {
            let p = Path::new(b["path"].as_str().unwrap());
            p.strip_prefix(proj(e)).unwrap().display().to_string()
        })
        .collect();
    out.sort();
    out
}

fn put(root: &Path, files: &[(&str, &str)]) {
    for (f, text) in files {
        fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
        fs::write(root.join(f), text).unwrap();
    }
}

/// 用户把 `photos` 放进 `build`，换掉 `lib`，移走 `gone`，删掉 `del`，建了 `new`。
/// 命令分别在动手之前、做完以后、算好改动以后碰上。
#[test]
fn things_moved_in_survive_at_every_moment() {
    let all = ["build", "build/photos", "del", "gone", "lib", "new"];
    // 命令看得到的不一样：移走了的 `gone` 它没碰到
    let seen_first = ["build", "build/photos", "del", "lib", "new"];
    // 算好以后才动的，写到那一项时才发现；`build` 留着就说明里面还有东西
    let last = ["build", "del", "gone/f", "lib/a.c", "new"];
    for (moment, want) in [
        ("snapshot", &seen_first[..]),
        ("ran", &all[..]),
        ("scanned", &last[..]),
    ] {
        let e = Env::new();
        let (h, p) = (e.options.home.clone(), proj(&e));
        put(
            &p,
            &[
                ("build/old/x.o", "x"),
                ("lib/a.c", "old"),
                ("gone/f", "f"),
                ("del", "d"),
            ],
        );
        put(
            &h,
            &[
                ("photos/small", "mine"),
                ("photos/in/deep", "deep"),
                ("lib2/a.c", "my lib"),
            ],
        );
        let moved = at(moment, {
            let p = p.clone();
            move || {
                fs::rename(h.join("photos"), p.join("build/photos")).unwrap();
                fs::rename(p.join("lib"), h.join("lib-old")).unwrap();
                fs::rename(h.join("lib2"), p.join("lib")).unwrap();
                fs::rename(p.join("gone"), h.join("gone")).unwrap();
                fs::remove_file(p.join("del")).unwrap();
                put(&p, &[("new/mine", "mine")]);
            }
        });
        let r = cmd(
            &e,
            "rm -rf build; echo agent >> lib/a.c; echo x > lib/n; echo x >> gone/f; echo x >> del; \
             mkdir new; echo x > new/agent; echo ok > ok",
        );
        assert!(*moved.borrow(), "没有停在 {moment}");
        let read =
            |f: &str| fs::read_to_string(p.join(f)).unwrap_or_else(|x| panic!("{moment} {f}：{x}"));
        assert_eq!(read("build/photos/small"), "mine");
        assert_eq!(read("build/photos/in/deep"), "deep");
        assert_eq!(read("lib/a.c"), "my lib");
        assert_eq!(read("new/mine"), "mine");
        assert_eq!(read("ok"), "ok\n");
        assert!(!p.join("build/old").exists(), "命令自己的删除照做");
        assert!(!p.join("gone").exists() && !p.join("del").exists());
        assert_eq!(blocked(&e, &r), want, "{moment}：{r:#}");
    }
}

/// 命令删掉了它看得到、但开始之后才放进来的东西：留着，也要告诉用户没有删。
#[test]
fn deleting_something_just_moved_in_is_reported() {
    let e = Env::new();
    let p = proj(&e);
    put(&p, &[("build/old", "x")]);
    at("snapshot", {
        let p = p.clone();
        move || put(&p, &[("build/photos/small", "mine"), ("top", "mine")])
    });
    let r = cmd(&e, "rm -r build/photos top; echo x > own; rm own");
    assert_eq!(r["exit_code"], 0, "{r}");
    assert!(p.join("build/photos/small").exists() && p.join("top").exists());
    assert_eq!(blocked(&e, &r), ["build/photos", "top"]);
}

/// 写回到任何一步，用户都正好连着存了两遍文件（写好新的再换上去，编辑器多半这样存）：
/// 最后存的那一份一定还在，要么在原处，要么在旁边并且说了在哪。
#[test]
fn saving_at_every_step_of_writing_back_loses_nothing() {
    let mut first = 0;
    loop {
        let (root, p) = setup(false);
        let command = fs::read_to_string(root.path().join("home/command")).unwrap();
        let mut o = options(root.path());
        o.limits.command.free_disk = 0;
        let sys = System::open(o).unwrap();
        // 每个文件最后存的内容
        let saved: Rc<RefCell<BTreeMap<&str, String>>> = Rc::default();
        let mut step = 0;
        let (s, at) = (saved.clone(), p.clone());
        AT_MOMENT.set(Some(Box::new(move |now| {
            if now != "step" {
                return;
            }
            step += 1;
            // 连着两步各存一次：第二次存的，后面不会再存，丢了就看得出
            if step <= first || step > first + 2 {
                return;
            }
            for f in ["a", "b", "m", "d/x", "d/mine", "n/m/f"] {
                let text = format!("{f} 第 {step} 步存的");
                let temp = at.join(format!("editor-{step}"));
                fs::write(&temp, &text).unwrap();
                match fs::rename(&temp, at.join(f)) {
                    Ok(()) => drop(s.borrow_mut().insert(f, text)),
                    Err(_) => fs::remove_file(&temp).unwrap(),
                }
            }
        })));
        let run = start(&sys);
        let r = request(&sys, run, "cmd.run", json!({"command": command}));
        AT_MOMENT.set(None);
        if saved.borrow().is_empty() {
            assert!(first > 5, "{first}");
            return;
        }
        let have: Vec<String> = (tree(&p).keys())
            .filter_map(|f| fs::read_to_string(p.join(f)).ok())
            .collect();
        for (f, text) in saved.borrow().iter() {
            assert!(
                have.contains(text),
                "从第 {first} 步起，{f} 丢了 {text:?}：{have:?}\n{r:#}"
            );
        }
        for f in tree(&p).keys().filter(|f| f.contains("wishledger-tmp")) {
            assert!(
                r.to_string().contains(f.rsplit('/').next().unwrap()),
                "{f} 没有告诉用户"
            );
        }
        first += 1;
    }
}
