//! 记录发给模型的完整内容、内容保留多久、用户删除内容。

use super::models::{Fake, KEY};
use super::*;
use crate::{
    agent::AgentSpec,
    contents::{ContentScope, ContentsReport, StorageInfo, WishCallContent},
    wish::{Wish, WishStatus},
};

const DAY: i64 = 86_400_000;

/// 会问模型的应用；预演时不问。
pub fn asker(id: &str, content: &str) -> Package {
    package(
        id,
        1,
        json!({"llm_uses": {"sort": {"title": "给笔记分类"}}, "permissions": {"state": true}}),
        &actor(&format!(
            "if (!(await state.get({{key: 'on'}})).value) {{ await state.set({{key: 'on', value: true}}); return; }}
             const r = await llm.ask({{ use: 'sort', instructions: '分类说明', content: '{content}' }});
             console.log(r.text); return r.text;"
        )),
    )
}

/// 把 Downloads 里的文件移到子目录。
fn mover(id: &str) -> Package {
    package(
        id,
        1,
        json!({"permissions": {"fs.move": ["~/Downloads"], "fs.list": ["~/Downloads"]}}),
        &actor(
            "const l = await fs.list({ dir: '~/Downloads' });
             for (const f of l.entries) if (f.type === 'file')
               await fs.move({ from: '~/Downloads/' + f.name, to: '~/Downloads/归档/' + f.name }, { reason: '整理' + f.name });
             return '整理了' + l.entries.map(f => f.name).join();",
        ),
    )
}

pub fn delete(what: ContentScope) -> Command {
    Command::DeleteContents { what }
}
pub fn all() -> ContentScope {
    ContentScope::Many {
        app: None,
        before: None,
    }
}

impl Env {
    pub fn delete(&self, what: ContentScope) -> ContentsReport {
        let Response::ContentsToDelete(check) =
            self.run(Command::CheckDeleteContents { what: what.clone() })
        else {
            panic!()
        };
        match self.run(delete(what)) {
            Response::ContentsDeleted(r) => {
                assert_eq!(check, r, "先看到的和实际删的要一样");
                r
            }
            r => panic!("{r:?}"),
        }
    }
    pub fn detail(&self, run: i64) -> RunDetail {
        match self.run(Command::Run { run }) {
            Response::Run(d) => *d,
            r => panic!("{r:?}"),
        }
    }
    fn storage(&self, days: Option<u32>, max_mb: Option<u32>) -> StorageInfo {
        match self.run(Command::SetContentRetention { days, max_mb }) {
            Response::Storage(s) => s,
            r => panic!("{r:?}"),
        }
    }
    /// 数据目录里的哪个文件还有这段文字（密钥库除外）。
    pub fn left(&self, text: &str) -> Vec<String> {
        let mut out = vec![];
        let data = self.root.path().join("data");
        let mut dirs = vec![data.clone()];
        while let Some(d) = dirs.pop() {
            for f in fs::read_dir(d).unwrap() {
                let f = f.unwrap();
                let kind = f.file_type().unwrap();
                if kind.is_dir() {
                    dirs.push(f.path());
                } else if kind.is_file() && f.file_name() != "secrets.json" {
                    let bytes = fs::read(f.path()).unwrap();
                    if bytes.windows(text.len()).any(|w| w == text.as_bytes()) {
                        let p = f.path();
                        let p = p.strip_prefix(&data).unwrap();
                        out.push(p.display().to_string());
                    }
                }
            }
        }
        out
    }
}

#[test]
fn input_is_recorded_only_when_the_user_turns_it_on() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(asker("notes", "秘密笔记"));
    assert!(e.app("notes").asks_models && !e.app("notes").records_input);
    f.says("家务");
    let d = e.trigger("notes");
    let op = |d: &RunDetail| {
        let o = d.operations.iter().find(|o| o.capability == "llm.ask");
        o.unwrap().clone()
    };
    let o = op(&d);
    assert_eq!(
        (o.input_recorded, o.records_input),
        (Some(false), Some(false))
    );
    assert!(o.args["content"].as_str().unwrap().contains("没有记入账本"));
    assert_eq!(o.reply.unwrap()["text"], "家务");
    // 源码里有这几个字，所以只看账本
    let recorded = |e: &Env| {
        let c = Command::Records {
            after: 0,
            limit: 10_000,
            contents: true,
        };
        let Response::Records(r) = e.run(c) else {
            panic!()
        };
        serde_json::to_string(&r).unwrap().contains("秘密笔记")
    };
    assert!(!recorded(&e));

    let on = |app: &str, on| Command::SetRecordInput {
        app: Some(app.into()),
        on,
    };
    assert_eq!(e.fail(on("nobody", true)).code, CommandErrorCode::NotFound);
    e.run(on("notes", true));
    assert!(e.app("notes").records_input);
    // 打开以前的那一次，看得出现在已经打开
    let before = d.entry.run_id.unwrap();
    assert_eq!(op(&e.detail(before)).records_input, Some(true));
    f.says(&format!("工作 {KEY}"));
    let d = e.trigger("notes");
    let o = op(&d);
    assert_eq!((o.input_recorded, o.records_input), (Some(true), None));
    assert_eq!(
        (o.args["instructions"].as_str(), o.args["content"].as_str()),
        (Some("分类说明"), Some("秘密笔记"))
    );
    assert!(e.left(KEY).is_empty() && recorded(&e));

    // 再短也按时清理；回答留着
    e.days_pass(31);
    e.sys().tick().unwrap();
    let o = op(&e.detail(d.entry.run_id.unwrap()));
    assert!(o.args["content"].is_null());
    assert!(!recorded(&e));
    assert_eq!(o.purged, ["args.content", "args.instructions"]);
    assert!(o.reply.unwrap()["text"].as_str().unwrap().contains("工作"));

    e.run(on("notes", false));
    f.says("家务");
    assert_eq!(op(&e.trigger("notes")).input_recorded, Some(false));
}

#[test]
fn deleting_the_contents_of_a_run_leaves_what_happened() {
    let e = Env::new();
    e.enable(mover("mv"));
    e.file("机密合同.txt", "x");
    let d = e.trigger("mv");
    let run = d.entry.run_id.unwrap();
    assert_eq!(d.entry.undoable, 1);
    // 另一次运行提到同样的名字，但不在范围里
    let r = e.delete(ContentScope::Run(run));
    assert_eq!((r.runs, r.undoable, r.skipped_total), (1, 1, 0), "{r:?}");
    assert!(r.records > 4 && r.bytes > 200, "{r:?}");
    let after = e.detail(run);
    assert!(after.entry.erased && after.entry.app_says.is_none());
    assert_eq!(after.entry.summary, d.entry.summary);
    assert_eq!(after.entry.time, d.entry.time);
    assert_eq!(after.entry.undoable, 0);
    for (a, b) in after.operations.iter().zip(&d.operations) {
        assert!(a.erased && a.reason.is_none() && a.summary.contains("已由你删除"));
        assert_eq!((a.status, &a.basis), (b.status, &b.basis));
        assert_eq!(a.capability, b.capability);
    }
    assert_eq!(e.left("机密合同"), Vec::<String>::new());
    assert!(e.dl("归档/机密合同.txt").exists());

    // 记了账，不含内容；账本别的地方仍然改不了
    let log = e.records(RecordType::ContentsDeleted);
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].body["what"], json!({"run": run}));
    let x = e.fail(delete(ContentScope::Run(run)));
    assert!(x.message.contains("已经删除过"), "{x}");
    let x = e.fail(Command::UndoRun { run });
    assert!(x.message.contains("没有可以撤销"), "{x}");
    let store = &e.sys().core().store;
    let sneak = |sql: &str| {
        store.tx(|tx| {
            tx.execute("INSERT INTO flags(name) VALUES('deleting_contents')", [])?;
            tx.execute(sql, [])
        })
    };
    assert!(
        store
            .tx(|tx| tx.execute("UPDATE records SET body = '{}'", []))
            .is_err()
    );
    // 有标志也只能去掉东西：不能改值、加键、丢掉必须留的
    let d = run_code(&e, json!({}), "return '说的话';");
    let run = d.entry.run_id.unwrap();
    let id = store.records("run_id = ?1 AND type = 'run_end'", [run]);
    let id = id.unwrap()[0].id;
    let set =
        |body: &str| format!("UPDATE records SET body = '{body}', refs = NULL WHERE id = {id}");
    let erased = r#""erased":{"by":1,"bytes":2}"#;
    for sql in [
        set("{}"),
        set(r#"{"status":"succeeded"}"#),
        set(r#"{"status":"succeeded","erased":{"by":1}}"#),
        set(r#"{"status":"succeeded","erased":{"by":1,"bytes":2,"why":"x"}}"#),
        set(&format!(r#"{{"status":"failed",{erased}}}"#)),
        set(&format!("{{{erased}}}")),
        set(&format!(
            r#"{{"status":"succeeded","result":"别的话",{erased}}}"#
        )),
        set(&format!(
            r#"{{"status":"succeeded","新的键":null,{erased}}}"#
        )),
        set(&format!(
            r#"{{"status":"succeeded","result":{{}},{erased}}}"#
        )),
        format!(
            "{}; ",
            set(&format!(r#"{{"status":"succeeded",{erased}}}"#)).replace("refs", "time = 1, refs")
        ),
        "DELETE FROM records".into(),
    ] {
        assert!(sneak(&sql).is_err(), "{sql}");
    }
    assert!(
        sneak(&set(&format!(
            r#"{{"status":"succeeded","result":null,{erased}}}"#
        )))
        .is_ok()
    );
    // 删过的不能再动
    assert!(sneak(&set(&format!(r#"{{"status":"succeeded",{erased}}}"#))).is_err());
}

#[test]
fn undone_runs_and_single_requests() {
    let e = Env::new();
    e.enable(mover("mv"));
    e.file("甲文件.txt", "x");
    e.file("乙文件.txt", "x");
    let d = e.trigger("mv");
    let run = d.entry.run_id.unwrap();
    let move_of = |name: &str| {
        let o = d
            .operations
            .iter()
            .find(|o| o.capability == "fs.move" && o.args["from"].as_str().unwrap().contains(name));
        o.unwrap().request_id
    };
    let first = move_of("甲文件");
    let u = match e.run(Command::UndoRequest { request: first }) {
        Response::Executed(r) => r,
        r => panic!("{r:?}"),
    };
    // 撤销它的那个请求里有同样的路径，一起删
    let r = e.delete(ContentScope::Request(first));
    assert_eq!((r.runs, r.requests, r.undoable), (0, 2, 0), "{r:?}");
    let after = e.detail(run);
    let o = after.operations.iter().find(|o| o.request_id == first);
    let o = o.unwrap();
    assert!(o.erased && o.undone_by.is_some(), "{o:?}");
    assert!(!after.entry.erased);
    assert_eq!((after.entry.undoable, after.entry.undone), (1, 1));
    // 删运行时连同对它的撤销
    let r = e.delete(ContentScope::Run(run));
    assert_eq!((r.runs, r.undoable), (2, 1), "{r:?}");
    assert!(e.detail(u.run_id).entry.erased);
    assert!(e.left("甲文件").is_empty() && e.left("乙文件").is_empty());
}

#[test]
fn shared_contents_stay_while_another_record_uses_them() {
    let e = Env::new();
    let body =
        "await state.set({ key: 'v', value: '一样的内容'.repeat(1000) + context.settings.x });";
    for id in ["a", "b"] {
        e.enable(package(
            id,
            1,
            json!({"permissions": {"state": true}, "settings": {"x": {"title": "x"}}}),
            &actor(body),
        ));
    }
    let (a, b) = (e.trigger("a"), e.trigger("b"));
    let args =
        |d: &RunDetail| e.detail(d.entry.run_id.unwrap()).operations[0].args["value"].clone();
    assert!(args(&a).is_string());
    let r = e.delete(ContentScope::Many {
        app: Some("a".into()),
        before: None,
    });
    // a 的预演、执行计划和触发；预演的计划已经执行过了
    assert_eq!((r.runs, r.skipped_total), (3, 0), "{r:?}");
    assert!(args(&a).is_null());
    assert!(args(&b).as_str().unwrap().starts_with("一样的内容"));
}

#[test]
fn unfinished_things_are_kept() {
    let e = Env::new();
    // 等着确认的计划
    e.install(mover("mv"));
    e.confirm_permissions("mv");
    e.file("合同.txt", "x");
    let plan = e.preview("mv");
    let x = e.fail(delete(ContentScope::Run(plan.run_id)));
    assert!(x.message.contains("等着你确认"), "{x}");
    // 进行中的 agent 会话
    let dir = e.root.path().canonicalize().unwrap().join("home/proj");
    fs::create_dir(&dir).unwrap();
    let agent = AgentSpec {
        workdir: dir.display().to_string(),
        task: "机密任务".into(),
        conversation: "c".into(),
        allow_commands: false,
        owner_pid: None,
    };
    let Response::AgentStarted(a) = e.run(Command::StartAgent { agent }) else {
        panic!()
    };
    let x = e.fail(delete(ContentScope::Run(a.run_id)));
    assert!(x.message.contains("还在进行"), "{x}");
    let r = e.delete(all());
    assert_eq!((r.runs, r.skipped_total), (0, 2), "{r:?}");
    assert_eq!(e.detail(a.run_id).entry.task.as_deref(), Some("机密任务"));
    // 计划仍然能执行，执行后就能删
    let r = e.confirm(plan.id);
    assert_eq!(r.done.len(), 1, "{r:?}");
    e.run(Command::EndAgent {
        run: a.run_id,
        error: None,
        says: Some("做完了".into()),
        log: "机密日志".into(),
    });
    let r = e.delete(all());
    assert_eq!((r.runs, r.skipped_total), (3, 0), "{r:?}");
    for text in ["机密", "合同", "做完了"] {
        assert!(e.left(text).is_empty(), "{text} 还在 {:?}", e.left(text));
    }
    let d = e.detail(a.run_id);
    assert!(d.entry.erased && d.entry.task.is_none());
    assert!(matches!(d.entry.kind, EntryKind::Agent));
    // 计划已经执行过，一起删掉了
    assert!(
        e.fail(Command::ConfirmPlan { plan: plan.id })
            .message
            .contains("没有这份计划")
    );
}

#[test]
fn many_are_chosen_by_app_and_time() {
    let e = Env::new();
    for id in ["a", "b"] {
        e.enable(package(
            id,
            1,
            json!({}),
            &actor(&format!("return '{id}说的话';")),
        ));
    }
    let old = [e.trigger("a"), e.trigger("b")].map(|d| d.entry.run_id.unwrap());
    e.clock.store(T0 + DAY, Ordering::SeqCst);
    let new = e.trigger("a").entry.run_id.unwrap();
    let r = e.delete(ContentScope::Many {
        app: Some("a".into()),
        before: Some(T0 + DAY),
    });
    assert_eq!(r.runs, 3, "{r:?}");
    let says = |run: i64| e.detail(run).entry.app_says;
    assert_eq!(says(old[0]), None);
    assert_eq!(says(old[1]).as_deref(), Some("b说的话"));
    assert_eq!(says(new).as_deref(), Some("a说的话"));
}

#[test]
fn money_and_model_survive() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.enable(asker("notes", "笔记"));
    f.says("回答的话");
    let d = e.trigger("notes");
    let o = |d: &RunDetail| {
        d.operations
            .iter()
            .find(|o| o.capability == "llm.ask")
            .unwrap()
            .clone()
    };
    let id = o(&d).request_id;
    e.delete(ContentScope::Request(id));
    let d = e.detail(d.entry.run_id.unwrap());
    assert_eq!(
        o(&d).reply.unwrap(),
        json!({"model": "fast-0101", "input_tokens": 100, "output_tokens": 10,
            "cost": {"amount": 0.01, "unit": "美元", "estimated": false}})
    );
    let usage = &super::models::info(&e).services[0].usage;
    assert!((usage.costs[0].amount - 0.01).abs() < 1e-9);
    // 同一句话还在日志和应用说的话里：只删了这个请求的
    assert_eq!(d.entry.app_says.as_deref(), Some("回答的话"));
    e.delete(ContentScope::Run(d.entry.run_id.unwrap()));
    assert!(e.left("回答的话").is_empty());
}

#[test]
fn wishes_keep_their_input_and_can_be_erased() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
        panic!()
    };
    e.run(Command::AcceptWishNotice { to: n.to });
    e.sys().core().pretend_no_tools();
    e.run(Command::SetRecordInput {
        app: None,
        on: true,
    });
    let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
        panic!()
    };
    assert!(n.records_input);
    f.says(&json!({"outcome": "question", "message": "你想几点提醒？"}).to_string());
    let Response::Wish(w) = e.run(Command::Wish {
        text: "提醒我吃降压药".into(),
        app: None,
    }) else {
        panic!()
    };
    e.sys().wait_idle();
    let get = || -> Wish {
        match e.run(Command::WishStatus { wish: w.id }) {
            Response::Wish(w) => *w,
            r => panic!("{r:?}"),
        }
    };
    assert_eq!(get().status, WishStatus::Question);
    let calls = || -> Vec<WishCallContent> {
        match e.run(Command::WishCalls { wish: w.id }) {
            Response::WishCalls(c) => c,
            r => panic!("{r:?}"),
        }
    };
    let c = calls();
    assert_eq!(c.len(), 1);
    assert!(c[0].input_recorded && c[0].missing.is_none());
    assert!(c[0].content.as_ref().unwrap().contains("提醒我吃降压药"));
    assert!(c[0].instructions.as_ref().unwrap().contains("wishledger"));
    assert!(c[0].output.as_ref().unwrap().contains("你想几点提醒"));

    let r = e.delete(ContentScope::Wish(w.id));
    assert_eq!((r.wishes, r.runs), (1, 0), "{r:?}");
    let after = get();
    assert!(after.erased && after.messages.is_empty());
    assert!((after.costs[0].amount - 0.01).abs() < 1e-9);
    assert_eq!(after.calls.len(), 1);
    // 花费连同单位（用户填的）都留下
    let said = |r: &Record| r.body["step"] == "reply" && r.erased();
    let steps = e.records(RecordType::Wish);
    let paid = &steps.iter().find(|r| said(r)).unwrap().body;
    assert_eq!(
        (&paid["cost"]["unit"], &paid["counted"]["amount"]),
        (&json!("美元"), &json!(0.01))
    );
    assert!(e.left("降压药").is_empty() && e.left("你想几点提醒").is_empty());
    let c = calls();
    assert!(c[0].missing.as_ref().unwrap().contains("已由你删除") && c[0].output.is_none());
    let x = e.fail(Command::ReplyWish {
        wish: w.id,
        text: "八点".into(),
    });
    assert!(x.message.contains("已由你删除"), "{x}");
}

#[test]
fn the_user_chooses_how_long_contents_are_kept() {
    let e = Env::new();
    let body = "await state.set({ key: 'v', value: '旧'.repeat(3000) });";
    let run = run_code(&e, json!({}), body).entry.run_id.unwrap();
    let there = || e.detail(run).operations.iter().all(|o| o.purged.is_empty());
    let Response::Storage(s) = e.run(Command::Storage {}) else {
        panic!()
    };
    assert_eq!((s.days, s.max_mb), (Some(30), Some(200)));
    assert!(s.contents > 0 && s.bytes > 9000 && s.file_bytes > s.bytes);
    // 永不：多久都在
    e.storage(None, None);
    e.days_pass(100);
    e.sys().tick().unwrap();
    assert!(there());
    // 改短了马上清理，并且从文件里抹掉
    let s = e.storage(Some(7), Some(200));
    assert!(s.purged > 0 && s.contents == 0, "{s:?}");
    assert!(!there());
    assert!(e.left(&"旧".repeat(2000)).is_empty());
    for (days, max_mb) in [(Some(0), None), (None, Some(1))] {
        let c = Command::SetContentRetention { days, max_mb };
        assert_eq!(e.fail(c).code, CommandErrorCode::Invalid);
    }
}
