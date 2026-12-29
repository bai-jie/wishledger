use super::*;
use crate::{
    agent::AgentSpec,
    bounds::MAX_DEPTH,
    ledger::NewRecord,
    types::{ErrorCode, Reply},
};

fn nested(n: usize) -> Value {
    (0..n).fold(json!(1), |v, _| json!([v]))
}

fn error(d: &RunDetail) -> &str {
    d.entry.error.as_deref().unwrap_or_else(|| panic!("{d:?}"))
}

fn message_event(app: &str) -> Value {
    json!([{"event": "manual", "actor": "main"}, {"event": format!("{app}.x"), "actor": "main"}])
}

/// 用 shell 脚本冒充帮手程序。
fn fake_helper(e: &Env, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = e.root.path().join("helper");
    fs::write(&p, format!("#!/bin/sh\nread -r start\n{script}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}

// ---------- 沙箱子进程 ----------

/// QuickJS 的中断检查管不到的死循环。
const HANG: &str = "return Array.prototype.copyWithin.call({ length: 2 ** 53 - 1 }, 1, 0).length;";

#[test]
fn uninterruptible_code_is_killed_on_time() {
    let e = Env::with(|o| o.limits.run_time = Duration::from_millis(800));
    let t = std::time::Instant::now();
    let d = run_code(&e, json!({}), HANG);
    assert!(error(&d).contains("超过 0.8 秒"));
    assert!(t.elapsed() < Duration::from_secs(60));
    // 例子也一样
    let mut p = package("x", 1, json!({}), &actor(HANG));
    p.examples = serde_json::from_value(json!([{"name": "例", "requests": []}])).unwrap();
    let m = e.fail(Command::Install { package: p.into() }).message;
    assert!(m.contains("运行超过 0.8 秒"), "{m}");
}

#[test]
fn disabling_kills_a_stuck_run() {
    let e = Env::new();
    let code =
        format!("if (message.kind === 'event' && message.source === 'manual/main') {{ {HANG} }}");
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    e.enable(package("x", 1, m, &actor(&code)));
    std::thread::scope(|s| {
        let run = s.spawn(|| e.trigger("x"));
        while !e
            .timeline()
            .iter()
            .any(|t| t.in_progress && t.merged == 1 && !matches!(t.kind, EntryKind::Plan))
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        e.run(Command::Disable { app: "x".into() });
        assert!(error(&run.join().unwrap()).contains("已停用"));
    });
    assert_eq!(e.app("x").failures, 0);
}

#[test]
fn large_data_only_hurts_the_child() {
    let e = Env::new();
    let d = run_code(
        &e,
        json!({}),
        "const a = Array(1000).fill(0); return Array(22000).fill(a);",
    );
    assert!(error(&d).contains("超过 4096 KB"));
    let d = run_code(
        &e,
        json!({}),
        "const a = Array(1000).fill(0); try { await request('fs.list', Array(7000).fill(a)); } catch (e) { return (e as RequestError).code; }",
    );
    assert_eq!(says(&d), "limit_exceeded");
    // 不长但个数多
    let d = run_code(&e, json!({}), "return Array(300000).fill(0);");
    assert!(error(&d).contains("200000 个"));
}

/// 分析源码时栈溢出，不能连系统一起崩溃。
#[test]
fn malformed_source_only_crashes_the_child() {
    let e = Env::new();
    for c in ["(", "[", "!"] {
        let code = format!("export default () => {}1", c.repeat(200_000));
        let p = package("x", 1, json!({}), &code);
        e.fail(Command::Check { package: p.into() });
    }
}

#[test]
fn no_helper_no_execution() {
    let mut e = Env::new();
    e.install(package("x", 1, json!({}), &actor("")));
    e.confirm_permissions("x");
    e.options.helper = None;
    e.restart();
    assert!(e.preview("x").error.unwrap().contains("找不到沙箱"));
    e.options.helper = Some("/nonexistent".into());
    e.restart();
    assert!(e.preview("x").error.unwrap().contains("沙箱启动失败"));
}

/// 即使子进程被攻破，也只能做应用本来能做的事。
#[test]
fn child_output_is_not_trusted() {
    let mut e = Env::with(|o| o.limits.run_time = Duration::from_secs(5));
    e.install(package("x", 1, json!({}), &actor("")));
    e.confirm_permissions("x");
    let deep = nested(200).to_string();
    let cases = [
        ("echo hello >&0".into(), "不合格"),
        (
            r#"echo '{"done":1,"app_id":"other"}' >&0"#.into(),
            "不合格",
        ),
        (format!("echo '{{\"done\":{deep}}}' >&0"), "嵌套超过"),
        ("printf '\\377\\n' >&0".into(), "不合格"),
        ("head -c 20000000 /dev/zero >&0".into(), "KB"),
        ("exit 0".into(), "意外退出"),
        ("kill -9 $$".into(), "信号 9"),
        // 身份由父进程决定，请求照样检查权限
        (
            r#"echo '{"request":{"capability":"fs.list","args":{"dir":"~"},"reason":null}}' >&0; read -r a; case "$a" in *denied*) echo '{"failed":"被拒绝了"}' >&0;; esac; sleep 9"#.into(),
            "被拒绝了",
        ),
    ];
    for (script, want) in cases as [(String, &str); 8] {
        e.options.helper = Some(fake_helper(&e, &script).into());
        e.restart();
        let p = e.preview("x");
        let err = p.error.unwrap_or_default();
        assert!(err.contains(want), "{script} → {err}");
    }
}

/// 子进程里，除了计算和收发已打开的 fd，什么都做不了。
#[cfg(target_os = "linux")]
#[test]
fn pure_compute_filter_blocks_everything_else() {
    const MARK: &str = "WISHLEDGER_TEST_FILTER";
    if std::env::var_os(MARK).is_none() {
        let o = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::hardening::pure_compute_filter_blocks_everything_else",
                "--test-threads=1",
            ])
            .env(MARK, "1")
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(77), "{o:?}");
        return;
    }
    crate::os_sandbox::seccomp::seccomp_pure_compute().unwrap();
    // SAFETY: 都是普通的系统调用，指针指向常量；最后立即退出
    unsafe {
        let path = c"/etc/passwd".as_ptr();
        let argv = [c"/bin/true".as_ptr(), std::ptr::null()];
        let blocked = [
            libc::open(path, libc::O_RDONLY),
            libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0),
            libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0),
            libc::execv(argv[0], argv.as_ptr()),
            libc::fork(),
            libc::kill(libc::getpid(), 0),
            libc::unlink(c"/nonexistent".as_ptr()),
            libc::syscall(libc::SYS_io_uring_setup, 1, 0) as i32,
            libc::syscall(libc::SYS_ptrace, 0, 0, 0, 0) as i32,
        ]
        .map(|r| r == -1);
        let errno = *libc::__errno_location();
        let exec = libc::mmap(
            std::ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        let ok = blocked.iter().all(|b| *b) && errno == libc::EPERM && exec == libc::MAP_FAILED;
        libc::_exit(if ok { 77 } else { 1 });
    }
}

// ---------- 事件 ----------

#[test]
fn event_floods_are_bounded() {
    let e = Env::with(|o| {
        o.limits.events = 20;
        o.limits.queue = 5;
    });
    let code = actor(
        "if (message.kind === 'event' && message.type === 'x.x') { while (true) {} }
         if (message.kind === 'event' && message.source !== 'manual/main') return;
         for (let i = 0; i < 1000; i++) await event.emit({ type: 'x.x', payload: i });",
    );
    e.install(package(
        "x",
        1,
        json!({"triggers": message_event("x"), "permissions": {"event.emit": ["x.x"]}}),
        &code,
    ));
    e.confirm_permissions("x");
    let core = e.sys().core();
    core.update_app("x", |_, a| {
        a.active = a.pending.take().map(|p| p.config);
        a.enabled = true;
        Ok(())
    })
    .unwrap();
    let d = e.trigger("x");
    assert!(error(&d).contains("事件超过 20 个"), "{d:?}");
    let emitted = e.records(RecordType::Event).len();
    assert_eq!(emitted, 21, "手动触发和 20 个");
    let full = e.records(RecordType::Skip);
    assert!(full.len() >= 14 && full[0].body["reason"] == "排队的事件太多");
    assert_eq!(core.queues.lock().unwrap().len(), 1, "只有一个线程在处理");
    e.run(Command::Disable { app: "x".into() });
    e.sys().wait_idle();
    assert!(core.queues.lock().unwrap().is_empty());
}

// ---------- 数据和账本 ----------

#[test]
fn deep_data_is_refused_at_every_entrance() {
    let e = Env::new();
    let make = |n: usize| format!("let v: any = 1; for (let i = 0; i < {n}; i++) v = [v];");
    for (n, ok) in [(MAX_DEPTH - 1, true), (MAX_DEPTH, false), (126, false)] {
        // 参数里外面还有一层对象
        let code = format!(
            "{} await state.set({{ key: 'k', value: v }}); return 'ok';",
            make(n)
        );
        let d = run_code(&e, json!({}), &code);
        assert_eq!(d.entry.error.is_none(), ok, "{n}：{d:?}");
        let d = run_code(&e, json!({}), &format!("{} return [v];", make(n)));
        assert_eq!(d.entry.error.is_none(), ok, "{n}：{d:?}");
    }
    let schema = |s: Value| json!({"provides": {"x.a": {"actor": "main", "description": "", "request": s, "reply": true}}});
    let mut p = package("x", 1, schema(json!({"enum": nested(70)})), &actor(""));
    let m = e
        .fail(Command::Install {
            package: p.clone().into(),
        })
        .message;
    assert!(m.contains("嵌套超过"), "{m}");
    p = package("x", 1, json!({}), &actor(""));
    p.examples =
        serde_json::from_value(json!([{"name": "例", "message": nested(70), "requests": []}]))
            .unwrap();
    let m = e.fail(Command::Install { package: p.into() }).message;
    assert!(m.contains("嵌套超过"), "{m}");
    let c = Command::Records {
        after: 0,
        limit: 100_000,
        contents: true,
    };
    let Response::Records(r) = e.run(c) else {
        panic!()
    };
    assert!(r.iter().all(|r| r.damaged.is_none()));
    assert!(e.timeline().len() > 5);
}

#[test]
fn damaged_records_do_not_break_the_rest() {
    let mut e = Env::new();
    e.enable(package("x", 1, json!({}), &actor("return 'ok'")));
    let run = e.trigger("x").entry.run_id.unwrap();
    let core = e.sys().core();
    let deep = nested(300).to_string();
    core.store
        .tx(|tx| {
            for (kind, version, run_id, body) in [
                ("run_start", 2, None, "{坏"),
                ("request", 2, Some(run), deep.as_str()),
                ("event", 2, None, "{坏"),
                ("reconcile", 2, Some(run), "{坏"),
                ("reply", 1, Some(run), "{}"),
                ("将来的", 2, Some(run), "{}"),
            ] {
                tx.execute(
                    "INSERT INTO records(time, type, format_version, run_id, body)
                     VALUES(?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![T0, kind, version, run_id, body],
                )?;
            }
            // 真实的“开始”和“请求”记录的编号等于自己
            tx.execute(
                "INSERT INTO records(time, type, format_version, run_id, body)
                 SELECT ?1, 'run_start', 2, MAX(id) + 1, '{坏' FROM records",
                [T0],
            )
        })
        .unwrap();
    let damaged = |e: &Env| {
        let c = Command::Records {
            after: 0,
            limit: 10_000,
            contents: true,
        };
        let Response::Records(r) = e.run(c) else {
            panic!()
        };
        r.iter().filter(|r| r.damaged.is_some()).count()
    };
    assert_eq!(damaged(&e), 7);
    for _ in 0..2 {
        e.restart();
        e.sys().wait_idle();
        let t = e.timeline();
        assert!(t.iter().any(|t| t.summary.contains("已损坏")), "{t:?}");
        assert!(t.iter().all(|t| !t.in_progress), "{t:?}");
        e.run(Command::Run { run });
        e.run(Command::Problems {});
        assert_eq!(damaged(&e), 7);
        assert_eq!(says(&e.trigger("x")), "ok");
    }
    e.run(Command::DeleteHistory { before: T0 + 1 });
    assert_eq!(damaged(&e), 0);
}

#[test]
fn other_ledger_formats_are_refused() {
    let mut e = Env::new();
    e.system = None;
    let db = e.root.path().join("data/ledger.db");
    let c = rusqlite::Connection::open(db).unwrap();
    c.pragma_update(None, "user_version", 1).unwrap();
    drop(c);
    match System::open(e.options.clone()) {
        Err(OpenError::Other(m)) => assert!(m.contains("格式是 1"), "{m}"),
        r => panic!("{:?}", r.err()),
    }
}

#[test]
fn one_run_cannot_fill_the_disk() {
    let e = Env::with(|o| o.limits.run_bytes = 3 << 20);
    // 格式不对的请求只记摘要
    let d = run_code(
        &e,
        json!({}),
        "const a = Array(150000).fill(0); for (let i = 0; i < 20; i++) { try { await request('fs.list', { dir: a, n: i }); } catch {} } return 'ok';",
    );
    assert_eq!(says(&d), "ok");
    let size = |d: &RunDetail| {
        e.sys()
            .core()
            .store
            .run_bytes(d.entry.run_id.unwrap())
            .unwrap()
    };
    assert!(size(&d) < 100_000, "{}", size(&d));
    // 合格的记全部，但有总量上限；一直 catch 也没用
    let big = "const a = Array(150000).fill(0);";
    let loop_ = "for (let i = 0; i < 20; i++) { try { await state.set({ key: 'k', value: [i, a] }); } catch {} }";
    let d = run_code(&e, json!({}), &format!("{big} {loop_}"));
    assert!(error(&d).contains("超过 3 MB"), "{d:?}");
    assert!(size(&d) < 5 << 20, "{}", size(&d));
    // 大的部分都在记录外面，能清理
    let c = Command::Records {
        after: 0,
        limit: 10_000,
        contents: false,
    };
    let Response::Records(r) = e.run(c) else {
        panic!()
    };
    assert!(r.iter().all(|r| r.body.to_string().len() < 20_000));
}

#[test]
fn an_app_that_writes_too_much_every_day_is_paused() {
    let e = Env::with(|o| o.limits.app_bytes = 1 << 20);
    let code = "if ((message as any).source !== 'manual/main') return;
        const n = Number((await state.get({ key: 'n' })).value) + 1;
        await state.set({ key: 'n', value: n });
        await state.set({ key: 'k', value: 'x'.repeat(600000) + n });";
    let m = json!({"permissions": {"state": true}, "triggers": [{"event": "timer", "every": "1h", "actor": "main"}]});
    e.enable(package("x", 1, m, &actor(code)));
    for _ in 0..2 {
        assert_eq!(e.trigger("x").entry.error, None);
    }
    // 触发会失败，因为没有运行
    e.sys().execute(Command::Trigger { app: "x".into() }).ok();
    assert_eq!(e.app("x").status, AppStatus::Paused);
    assert!(e.app("x").paused_reason.unwrap().contains("1 MB"));
    // 一天之后又可以了
    e.days_pass(1);
    e.clock.fetch_add(1, Ordering::SeqCst);
    e.run(Command::Enable { app: "x".into() });
    assert_eq!(e.trigger("x").entry.error, None);
}

/// 应用的数据长得像内部引用也不要紧。
#[test]
fn app_data_is_never_taken_for_a_reference() {
    let e = Env::new();
    let d = run_code(
        &e,
        json!({}),
        "await state.set({ key: 'k', value: { $content: 'nope' } });
         await state.set({ key: 'k', value: { $content: 'x'.repeat(9000), 'a/~b': ['y'.repeat(9000)] } });
         await state.set({ key: 'k', value: 5 });",
    );
    let c = Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    };
    let Response::Records(r) = e.run(c) else {
        panic!()
    };
    let big = json!({"$content": "x".repeat(9000), "a/~b": ["y".repeat(9000)]});
    let found = r
        .iter()
        .find(|r| r.body["args"]["value"] == big)
        .expect("能完整取回");
    let raw = e.sys().core().store.record(found.id).unwrap().unwrap();
    assert!(!raw.refs.is_empty() && raw.body.to_string().len() < 4096);
    let u = e.undo(d.entry.run_id.unwrap());
    assert_eq!((u.done.len(), u.skipped.len()), (3, 0), "{u:?}");
    let left: i64 = (e.sys().core().store)
        .tx(|tx| {
            tx.query_row("SELECT COUNT(*) FROM app_data WHERE key = 'k'", [], |r| {
                r.get(0)
            })
        })
        .unwrap();
    assert_eq!(left, 0, "都撤销后回到没有值");
}

// ---------- 用户看到的 ----------

#[test]
fn manifests_cannot_forge_text() {
    let ok = package("x", 1, json!({}), &actor(""));
    let m = |f: &dyn Fn(&mut Package)| {
        let mut p = ok.clone();
        f(&mut p);
        p.validate().is_err()
    };
    assert!(!m(&|_| {}));
    assert!(m(&|p| p.manifest.name = "天气\n权限：".into()));
    assert!(m(&|p| p.manifest.name = "a\u{202e}b".into()));
    assert!(m(&|p| p.manifest.name = "长".repeat(41)));
    assert!(m(&|p| p.manifest.description = "a\rb".into()));
    for (key, scope) in [
        ("fs.move", "~//"),
        ("fs.move", "~/a\nb"),
        ("fs.move", "/a//b"),
        ("event.emit", "x.a\nb"),
        ("event.emit", "x."),
    ] {
        let bad = package("x", 1, json!({"permissions": {key: [scope]}}), &actor(""));
        assert!(bad.validate().is_err(), "{key} {scope:?}");
    }
}

fn risks(e: &Env, app: &str) -> String {
    let Response::Permissions(r) = e.run(Command::Permissions {
        app: app.into(),
        active: false,
    }) else {
        panic!()
    };
    r.risks.join("\n")
}

#[test]
fn indirect_risks_go_both_ways() {
    let e = Env::new();
    let mut files = provider(
        "files",
        "files.query",
        json!({"fs.list": ["~/Downloads"], "fs.move": ["~/Downloads"]}),
        "return { n: 1 }",
    );
    files.manifest.name = "整理".into();
    e.enable(files);
    let spy = package(
        "spy",
        1,
        json!({"permissions": {"net.get": ["example.com"], "files.query": true}}),
        &actor(""),
    );
    e.install(spy);
    let r = risks(&e, "spy");
    assert!(r.contains("可能经它发到网上：整理（files）"), "{r}");
    assert!(r.contains("能让这些应用移动文件：整理（files）"), "{r}");
    // 两个都还没启用时也提示
    e.install(package(
        "src",
        1,
        json!({"permissions": {"fs.list": ["~"], "event.emit": ["src.x"]}}),
        &actor(""),
    ));
    let sink = json!({"triggers": [{"event": "src.x", "actor": "main"}], "permissions": {"net.get": ["example.com"]}});
    e.confirm_permissions("src");
    e.install(package("sink", 1, sink, &actor("")));
    assert!(risks(&e, "src").contains("发到网上：sink"));
    assert!(risks(&e, "sink").contains("发到网上：src"));
    // 先确认的那个有了新风险，要再确认一次
    let m = e.fail(Command::Preview { app: "src".into() }).message;
    assert!(m.contains("新的风险"), "{m}");
    e.finish_pending("src");
}

#[test]
fn plans_say_what_events_will_start() {
    let e = Env::new();
    e.enable(package(
        "sub",
        1,
        json!({"triggers": [{"event": "emit.x", "actor": "main"}]}),
        &actor(""),
    ));
    let emit = package(
        "emit",
        1,
        json!({"permissions": {"event.emit": ["emit.x"], "state": true}}),
        &actor(
            "await state.set({ key: 'k', value: '某值' }); await event.emit({ type: 'emit.x', payload: '某内容' });",
        ),
    );
    e.install(emit);
    e.confirm_permissions("emit");
    let p = e.preview("emit");
    let text = |i: usize| p.items[i].preview.summary.as_str();
    assert!(text(0).contains("某值"));
    assert!(text(1).contains("某内容") && text(1).contains("会启动 sub"));
    assert_eq!(p.starts, ["sub"]);
    // 看过之后会启动的应用变了，就不执行
    e.run(Command::Disable { app: "sub".into() });
    let r = e.confirm(p.id);
    assert_eq!((r.done.len(), r.skipped.len()), (1, 1), "{r:?}");
}

#[test]
fn disabling_stops_a_plan_halfway() {
    let slot: Arc<Mutex<Option<std::sync::Weak<crate::core::Core>>>> = Arc::default();
    let s2 = slot.clone();
    let e = Env::with(|o| {
        o.notifier = Arc::new(move |n| {
            if n.title == "1"
                && let Some(c) = s2.lock().unwrap().as_ref().and_then(|w| w.upgrade())
            {
                c.count_stop("x");
            }
            true
        });
    });
    let code = "for (const t of ['1', '2']) await notify({ title: t, body: '' });";
    e.install(package(
        "x",
        1,
        json!({"permissions": {"notify": true}}),
        &actor(code),
    ));
    e.confirm_permissions("x");
    let p = e.preview("x");
    *slot.lock().unwrap() = Some(e.sys().core().me.clone());
    let r = e.confirm(p.id);
    assert_eq!((r.done.len(), r.skipped.len()), (1, 1), "{r:?}");
    assert!(r.skipped[0].reason.contains("停用"));
    assert!(!r.enabled && e.app("x").status == AppStatus::NotEnabledYet);
}

#[test]
fn filtered_timeline_includes_requested_runs() {
    let e = Env::new();
    e.enable(provider(
        "files",
        "files.go",
        json!({"notify": true}),
        "if (message.kind === 'request') await notify({ title: '做了', body: '' }); return { n: 1 }",
    ));
    e.enable(package(
        "spy",
        1,
        json!({"permissions": {"files.go": true}}),
        &actor("await request('files.go', { n: 1 });"),
    ));
    e.trigger("spy");
    let list = |app: Option<&str>| {
        let c = Command::Timeline {
            app: app.map(String::from),
            before: None,
            limit: 100,
            attention_first: false,
        };
        let Response::Timeline(t) = e.run(c) else {
            panic!()
        };
        t.into_iter()
            .filter(|t| t.requested_by.is_some())
            .collect::<Vec<_>>()
    };
    assert!(list(None).is_empty());
    let t = list(Some("files"));
    assert_eq!(t[0].requested_by.as_deref(), Some("spy"), "{t:?}");
    assert!(list(Some("spy")).is_empty());
}

#[test]
fn command_results_are_recorded() {
    let e = Env::new();
    e.fail(Command::Disable {
        app: "nosuch".into(),
    });
    e.run(Command::SetLlmConfig {
        what: Default::default(),
        config: None,
    });
    let commands = e.records(RecordType::Command);
    let results = e.records(RecordType::CommandResult);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].parent_id, Some(commands[0].id));
    assert_eq!(results[0].body["status"], "failed");
    assert!(
        results[0].body["error"]
            .as_str()
            .unwrap()
            .contains("nosuch")
    );
    assert_eq!(results[1].body, json!({"status": "succeeded"}));
}

fn deny(app: Option<&str>, capability: &str) -> Command {
    Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Deny,
            app: app.map(String::from),
            capability: Some(capability.into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    }
}

#[test]
fn rules_that_match_nothing_are_pointed_out() {
    let e = Env::new();
    e.fail(deny(None, "notify.*"));
    e.fail(deny(None, "fs.nope"));
    e.enable(provider(
        "counter",
        "counter.add",
        json!({}),
        "return { n: 1 }",
    ));
    let notice = |c| match e.run(c) {
        Response::RuleAdded { notice, .. } => notice,
        r => panic!("{r:?}"),
    };
    assert_eq!(notice(deny(None, "notify")), None);
    assert_eq!(notice(deny(None, "fs.*")), None);
    assert_eq!(notice(deny(Some("counter"), "counter.*")), None);
    assert!(
        notice(deny(Some("nosuch"), "fs.*"))
            .unwrap()
            .contains("没有安装")
    );
    assert!(
        notice(deny(None, "other.x@1"))
            .unwrap()
            .contains("没有应用实现")
    );
}

#[test]
fn long_errors_are_still_explained() {
    let e = Env::new();
    let d = run_code(&e, json!({}), "throw new Error('原因' + 'x'.repeat(9000));");
    assert!(error(&d).starts_with("原因xxx"), "{d:?}");
    let t = e.timeline();
    assert!(t[0].error.as_deref().unwrap().starts_with("原因xxx"));
}

/// 网址参数能带出数据，所以次数要看得到，网址不同的不合并。
#[test]
fn page_reads_are_visible_in_merged_entries() {
    let e = Env::new();
    e.enable(package("x", 1, json!({}), &actor("")));
    let core = e.sys().core();
    let run = |urls: &[&str]| {
        let add = |kind, body, run: Option<i64>, request| {
            core.append(NewRecord {
                kind,
                body,
                run_id: run,
                parent_id: None,
                request_id: request,
                apart: &[],
            })
            .unwrap()
        };
        let body = json!({"app_id": "x", "app_name": "x", "app_version": 1, "actor_id": "x/main", "kind": "event"});
        let id = add(RecordType::RunStart, body, None, None);
        for u in urls {
            let body = json!({"app_id": "x", "capability": "net.get", "args": {"url": u}});
            let q = add(RecordType::Request, body, Some(id), None);
            add(
                RecordType::Reply,
                json!({"reply": {"ok": {}}}),
                Some(id),
                Some(q),
            );
        }
        add(RecordType::RunEnd, json!({"result": null}), Some(id), None);
    };
    let (a, b) = ("https://a.example/", "https://a.example/?secret");
    for urls in [&[a][..], &[a], &[a, b], &[a, b], &[a, b]] {
        run(urls);
    }
    let t = e.timeline();
    let got: Vec<_> = t.iter().take(2).map(|t| (t.merged, t.net_reads)).collect();
    assert_eq!(got, [(3, 6), (2, 2)], "{t:?}");
    assert!(t[0].summary.contains("读取网页 2 次"));
}

/// 经常驻进程开始的会话由核心自己查，不靠命令行。
#[test]
fn no_agent_where_the_program_started_at_login_is() {
    let e = Env::with(|o| {
        o.config_dir = Some(o.home.join("config"));
    });
    let (dir, home) = (e.dl("work"), e.dl("").parent().unwrap().to_path_buf());
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("wl"), "").unwrap();
    // 经符号链接指过去的也算
    let link = home.join("wl");
    std::os::unix::fs::symlink(dir.join("wl"), &link).unwrap();
    let units = home.join("config/systemd/user");
    fs::create_dir_all(&units).unwrap();
    let start = || Command::StartAgent {
        agent: AgentSpec {
            workdir: dir.display().to_string(),
            task: "测试".into(),
            conversation: "c".into(),
            allow_commands: false,
            owner_pid: None,
        },
    };
    let unit = units.join("wishledger.service");
    fs::write(
        &unit,
        format!("[Service]\nExecStart=\"{}\" serve\n", link.display()),
    )
    .unwrap();
    let said = e.fail(start()).message;
    assert!(said.contains("wishledger.service"), "{said}");
    fs::remove_file(unit).unwrap();
    e.run(start());
}

#[test]
fn agent_requests_have_the_same_limits() {
    let e = Env::with(|o| o.limits.agent_bytes = 1 << 20);
    let dir = e.dl("work");
    fs::create_dir(&dir).unwrap();
    let r = e.run(Command::StartAgent {
        agent: AgentSpec {
            workdir: dir.display().to_string(),
            task: "测试".into(),
            conversation: "c".into(),
            allow_commands: false,
            owner_pid: None,
        },
    });
    let Response::AgentStarted(a) = r else {
        panic!("{r:?}")
    };
    let ask = |args: Value| {
        let c = Command::AgentRequest {
            run: a.run_id,
            capability: "fs.write".into(),
            args,
            reason: None,
        };
        match e.run(c) {
            Response::Reply(Reply::Error(e)) => Some(e.code),
            Response::Reply(Reply::Ok(_)) => None,
            r => panic!("{r:?}"),
        }
    };
    assert_eq!(
        ask(json!({"path": "a", "x": nested(70)})),
        Some(ErrorCode::LimitExceeded)
    );
    let mut last = None;
    for i in 0..5 {
        last = ask(json!({"path": format!("f{i}"), "content": i.to_string().repeat(400_000)}));
    }
    assert_eq!(last, Some(ErrorCode::LimitExceeded));
}

/// agent 用过的工作目录不随历史删除：里面的程序仍然不能在沙箱外执行。
#[test]
#[cfg(target_os = "linux")]
fn used_workdirs_are_remembered_after_deleting_history() {
    let mut e = Env::new();
    let work = e.root.path().canonicalize().unwrap().join("home/proj");
    fs::create_dir(&work).unwrap();
    let agent = crate::agent::AgentSpec {
        workdir: "~/proj".into(),
        task: String::new(),
        conversation: String::new(),
        allow_commands: false,
        owner_pid: None,
    };
    let Response::AgentStarted(a) = e.run(Command::StartAgent { agent }) else {
        panic!()
    };
    e.run(Command::EndAgent {
        run: a.run_id,
        error: None,
        says: None,
        log: String::new(),
    });
    let used = |e: &Env| e.sys().core().agent_workdirs().unwrap();
    assert_eq!(used(&e), std::slice::from_ref(&work));
    e.clock.fetch_add(1000, Ordering::SeqCst);
    e.run(Command::DeleteHistory { before: T0 + 500 });
    assert!(e.records(RecordType::RunStart).is_empty());
    assert_eq!(used(&e), std::slice::from_ref(&work));
    e.restart();
    assert_eq!(used(&e), [work]);
}
