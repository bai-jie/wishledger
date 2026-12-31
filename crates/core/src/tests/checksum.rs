//! 算校验和（`builtin/checksum.rs`）。

use std::os::unix::fs::symlink;

use super::*;
use crate::{approver::Outcome, failure::HALTED, progress::FileProgress};

/// `sum(名字)` 算选定的文件夹里的一个文件；失败时返回错误码。
fn summer(id: &str, body: &str) -> Package {
    let own = json!([{"setting": "folder"}]);
    let m = json!({
        "settings": {"folder": {"title": "看哪里", "type": "folder", "required": true}},
        "permissions": {"fs.checksum": own},
    });
    let code = format!(
        "const {{ folder }} = context.settings;
         const of = async (path: string) => {{ try {{ return await fs.checksum({{ path }}); }} catch (e) {{ return e.code; }} }};
         const sum = (name: string) => of(`${{folder}}/${{name}}`);
         {body}"
    );
    package(id, 1, m, &actor(&code))
}

fn run(e: &Env, id: &str, body: &str) -> RunDetail {
    e.install(summer(id, body));
    e.run(Command::SetSettings {
        app: id.into(),
        values: [("folder".into(), "~/Downloads".into())].into(),
    });
    e.finish_pending(id);
    e.trigger(id)
}

#[test]
fn files_with_the_same_content_have_the_same_checksum() {
    let e = Env::new();
    e.file("a.txt", "abc");
    e.file("b.bin", "abc");
    // 比能读的 20 MB 大得多，内容全是 0
    let big = fs::File::create(e.dl("大.iso")).unwrap();
    big.set_len(30 << 20).unwrap();
    let d = run(
        &e,
        "c",
        "for (const n of ['a.txt', 'b.bin', '大.iso']) await sum(n);",
    );
    let all: Vec<_> = d
        .operations
        .iter()
        .map(|o| o.reply.clone().unwrap())
        .collect();
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(
        (&all[0]["sha256"], &all[0]["size"]),
        (&json!(abc), &json!(3))
    );
    assert_eq!(all[0]["sha256"], all[1]["sha256"]);
    assert_eq!(all[2]["size"], 30 << 20);
    let changed = e.dl("a.txt").metadata().unwrap().modified().unwrap();
    let ms = changed.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(all[0]["modified_ms"], ms.as_millis() as i64);
    let summary = &d.entry.summary;
    assert!(summary.contains("算了 3 个文件的校验和"), "{summary}");
}

#[test]
fn only_what_the_user_chose_is_looked_at() {
    let e = Env::new();
    e.file("a.txt", "x");
    e.file("我的.key", "x");
    e.file(".密.txt", "x");
    fs::create_dir(e.dl("夹")).unwrap();
    symlink(e.dl("a.txt"), e.dl("链.txt")).unwrap();
    fs::write(e.options.home.join("外面.txt"), "x").unwrap();
    let body = "return JSON.stringify([await sum('没有.txt'), await sum('夹'), await sum('链.txt'),
        await sum('我的.key'), await sum('.密.txt'), await of('~/外面.txt')]);";
    let want = json!([
        "not_found",
        "unsupported",
        "unsupported",
        "denied",
        "denied",
        "denied"
    ]);
    assert_eq!(says(&run(&e, "c", body)), want.to_string());
    // 不许读内容的地方，也不许这样试（D240）
    e.run(Command::AddRule {
        rule: serde_json::from_value(json!({
            "outcome": Outcome::Deny, "capability": "fs.read", "folders": [e.dl("")],
        }))
        .unwrap(),
    });
    assert_eq!(says(&run(&e, "d", "return await sum('a.txt');")), "denied");
}

#[test]
fn how_much_is_read_in_a_run_is_limited() {
    let e = Env::with(|o| o.limits.checksum_run_bytes = 2500);
    for n in ["a", "b", "c", "d"] {
        e.file(n, &"x".repeat(if n == "d" { 500 } else { 1000 }));
    }
    let d = run(
        &e,
        "c",
        "const out = []; for (const n of ['a', 'b', 'c', 'd']) { const r = await sum(n); out.push(typeof r === 'string' ? r : '好'); } return out.join();",
    );
    assert_eq!(says(&d), "好,好,limit_exceeded,好");
}

/// 大文件要算很久：看得到、能停。
#[test]
fn a_long_one_can_be_watched_and_stopped() {
    let e = Env::new();
    let big = fs::File::create(e.dl("大.iso")).unwrap();
    big.set_len(20_000_000_000).unwrap();
    e.install(summer(
        "c",
        "if ((message as any).source === 'manual/main') return await sum('大.iso');",
    ));
    e.run(Command::SetSettings {
        app: "c".into(),
        values: [("folder".into(), "~/Downloads".into())].into(),
    });
    e.confirm_permissions("c");
    let progress = || match e.run(Command::FileProgress { app: None }) {
        Response::FileProgress(p) => p,
        r => panic!("{r:?}"),
    };
    let is = |p: &FileProgress| p.active && p.capability == "fs.checksum" && p.done > 0;
    // 预演时真的会算；停了以后预演也就完了
    let plan = std::thread::scope(|s| {
        let r = s.spawn(|| e.preview("c"));
        let run = loop {
            match &progress()[..] {
                [p] if is(p) => break p.run,
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        e.run(Command::StopFiles { run });
        r.join().unwrap()
    });
    assert!(plan.problems.iter().any(|p| p.contains(HALTED)), "{plan:?}");
    assert!(progress().is_empty());
}
