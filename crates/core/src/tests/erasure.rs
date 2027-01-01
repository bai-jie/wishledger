//! 删除内容之后，数据目录的每个文件、时间线、导出的历史里都找不到原文。
//!
//! 每个可能存下内容的位置放一段独特的文字（`mark`），删除后搜字节。新加了会存内容的地方，
//! 就在 `World::new` 里再放一处：给 `STEPS` 加一个请求，或多执行一条命令。

use super::{
    contents::{all, delete},
    devices::{PHONE, new},
    models::Fake,
    *,
};
use crate::{
    agent::AgentSpec,
    approver::{ASK_USER, Choice},
    contents::ContentScope,
    devices::{DeviceRights, NewDevice},
    explain::ExplainAsk,
    ledger::NewRecord,
    mail::fake::FakeMail,
    manifest::PermissionItem,
    secrets::SecretValue,
};

const MARK: &str = "zqmark-";

/// 只在这一处出现的文字。开头说明它归谁：`req-`（一个请求）、`run-`、`wish-`、`explain-`、`cmd-`（用户的命令）。
fn mark(place: &str) -> String {
    format!("{MARK}{place}-0")
}
/// 超过 4 KB，会和记录分开存。
fn big(place: &str) -> String {
    mark(place).repeat(400)
}

/// 应用照着网页里写的去请求，这样文字不会出现在（不会删的）源码里。
const FOLLOW: &str = "
    const p = JSON.parse((await net.get({ url: 'http://a.example.com/todo' })).body);
    for (const [c, args, reason] of p.todo) try { await request(c, args, { reason }); } catch {}
    if (p.log) console.log(p.log);
    if (p.error) throw new Error(p.error);
    return p.says;";

/// 各种请求：能力、参数、理由、应有的结果。
fn steps() -> Vec<(&'static str, Value, String, OperationStatus)> {
    use OperationStatus::*;
    let url = |s: String| json!({"url": s});
    vec![
        (
            "net.get",
            url(format!("http://a.example.com/page?q={}", mark("req-url"))),
            String::new(),
            Succeeded,
        ),
        (
            "net.get",
            url(format!("http://{}.example.com/", mark("req-host"))),
            String::new(),
            Denied,
        ),
        (
            "net.get",
            json!({"url": 1, "x": mark("req-bad-args")}),
            String::new(),
            Failed,
        ),
        (
            "net.send",
            json!({"url": "http://a.example.com/sent", "method": "POST", "once": mark("req-once"),
                "json": {"x": mark("req-send") + &big("req-send-big")}}),
            String::new(),
            Succeeded,
        ),
        (
            "net.send",
            json!({"url": format!("http://a.example.com/sent?q={}", mark("req-send-url")), "method": "POST", "text": 1}),
            String::new(),
            Failed,
        ),
        (
            "fs.list",
            json!({"dir": format!("~/Downloads/{}", mark("req-list"))}),
            mark("req-reason"),
            Failed,
        ),
        (
            "fs.list",
            json!({"dir": format!("~/{}", mark("req-outside"))}),
            String::new(),
            Denied,
        ),
        (
            "fs.move",
            json!({"from": "~/Downloads/a.txt", "to": format!("~/Downloads/{}/a.txt", mark("req-folder"))}),
            String::new(),
            Succeeded,
        ),
        (
            "state.set",
            json!({"key": "k", "value": mark("req-state")}),
            String::new(),
            Succeeded,
        ),
        (
            "state.set",
            json!({"key": "k", "value": big("req-state-big")}),
            String::new(),
            Succeeded,
        ),
        (
            "state.set",
            json!({"key": "k", "value": ""}),
            String::new(),
            Succeeded,
        ),
        (
            "state.list",
            json!({"prefix": mark("req-prefix")}),
            String::new(),
            Succeeded,
        ),
        (
            "event.emit",
            json!({"type": "aa.done", "payload": {"x": mark("run-event")}}),
            String::new(),
            Succeeded,
        ),
        (
            "event.emit",
            json!({"type": "aa.done", "payload": {"x": big("run-event-big")}}),
            String::new(),
            Succeeded,
        ),
        (
            "event.emit",
            json!({"type": format!("aa.{}", mark("req-event-type")), "payload": {}}),
            String::new(),
            Denied,
        ),
        (
            "bb.echo@1",
            json!({"x": mark("req-other")}),
            String::new(),
            Succeeded,
        ),
        (
            "bb.echo@1",
            json!({"x": big("req-other-big")}),
            String::new(),
            Succeeded,
        ),
        (
            "llm.ask",
            json!({"use": "u", "instructions": mark("req-ask"), "content": big("req-ask-big")}),
            String::new(),
            Succeeded,
        ),
        (
            "llm.ask",
            json!({"use": "u", "instructions": "说明", "content": mark("req-ask-short")}),
            String::new(),
            Succeeded,
        ),
        (
            "llm.ask",
            json!({"use": "u", "instructions": "说明", "messages": [
                {"role": "user", "text": mark("req-chat-user")}, {"role": "model", "text": big("req-chat-model")},
                {"role": "user", "text": "接着说"}]}),
            String::new(),
            Succeeded,
        ),
        (
            "llm.ask",
            json!({"use": "u", "instructions": "说明", "images": [big("req-image"), mark("req-image-short")]}),
            String::new(),
            Failed,
        ),
        (
            "llm.ask",
            json!({"use": "u", "instructions": "说明", "images": big("req-image-bad")}),
            String::new(),
            Failed,
        ),
        (
            "fs.read_image",
            json!({"path": format!("~/Downloads/{}.png", mark("req-image-path"))}),
            String::new(),
            Denied,
        ),
        (
            "aa.none",
            json!({"x": mark("req-unknown")}),
            String::new(),
            Failed,
        ),
        (
            Box::leak(format!("zz.{}", mark("req-name")).into_boxed_str()),
            json!({}),
            String::new(),
            Failed,
        ),
    ]
}

struct World {
    e: Env,
    site: Site,
    /// 做了 `steps` 的那次运行
    run: i64,
    /// 失败的那次
    failed: i64,
    wish: i64,
    /// 为换外观许的愿：做成的、失败的
    looks: Vec<i64>,
}

impl World {
    fn new() -> Self {
        let (site, f) = (site(), Fake::new());
        let here = Arc::new(AtomicBool::new(true));
        let h = here.clone();
        let mail = FakeMail::start();
        let e = Env::with(|o| {
            o.net.test_server = Some(site.addr);
            o.mail.test_server = Some(mail.addr);
            o.can_answer = true;
            o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
        });
        f.add(&e);
        e.run(Command::SetRecordInput {
            app: None,
            on: true,
        });
        let mut w = World {
            e,
            site,
            run: 0,
            failed: 0,
            wish: 0,
            looks: vec![],
        };
        w.page("/page", &(mark("req-page") + &big("req-page-big")));
        w.page(
            "/sent",
            &(mark("req-send-reply") + &big("req-send-reply-big")),
        );
        w.apps();
        w.steps(&f);
        w.failing();
        w.asking();
        w.missing(&here);
        w.agent();
        w.reading();
        w.writing();
        w.clicking();
        w.watching();
        w.mailing(&mail);
        w.wishing(&f);
        w.fixing(&f);
        w.explaining(&f);
        w.looking(&f);
        w.commands();
        w.e.sys().wait_idle();
        w.backing_up();
        w
    }

    /// 升级前的备份：里面什么都还在。
    fn backing_up(&self) {
        let data = &self.e.options.data_dir;
        let to = data.join("before-upgrade");
        fs::create_dir(&to).unwrap();
        let c = rusqlite::Connection::open(data.join("ledger.db")).unwrap();
        let to = to.join("ledger-24.db");
        c.execute("VACUUM INTO ?1", [to.to_str().unwrap()]).unwrap();
        assert!(!self.e.left(MARK).is_empty());
    }

    fn page(&self, path: &str, body: &str) {
        self.site
            .pages
            .lock()
            .unwrap()
            .insert(path.into(), html(body));
    }
    fn todo(&self, v: Value) {
        self.page("/todo", &v.to_string());
    }

    /// 三个应用：`aa` 照网页做，`bb` 应它的请求，`ss` 收它的事件。预演和执行计划里也有内容。
    fn apps(&self) {
        let e = &self.e;
        let provides = json!({"bb.echo": {"actor": "main", "description": "照样返回",
            "request": {"type": "object"}, "reply": {"type": "object"}}});
        e.enable(package("bb", 1, json!({"provides": provides}), &actor(
            "if (message.kind === 'request') { console.log(JSON.stringify(message)); return message.args; }",
        )));
        e.enable(package(
            "ss",
            1,
            json!({"triggers": [{"event": "aa.done", "actor": "main"}]}),
            &actor("console.log(JSON.stringify(message)); return JSON.stringify(message);"),
        ));
        e.file("plan.txt", "x");
        self.todo(json!({"todo": [
            ["fs.move", {"from": "~/Downloads/plan.txt", "to": format!("~/Downloads/{}/p.txt", mark("req-plan"))}, ""],
            ["state.set", {"key": "k", "value": big("req-plan-big")}, ""],
            ["state.set", {"key": "k", "value": ""}, ""],
        ], "says": mark("run-plan-says")}));
        let m = json!({
            "llm_uses": {"u": {"title": "用途"}},
            "settings": {"x": {"title": "x"}},
            "permissions": {"net.get": ["a.example.com"], "net.send": ["a.example.com"], "fs.move": ["~/Downloads"], "fs.list": ["~/Downloads"],
                "state": true, "event.emit": ["aa.done"], "bb.echo": true},
        });
        e.enable(package("aa", 1, m, &actor(FOLLOW)));
        super::switches::choose(e, "aa", "net.send:a.example.com", Choice::Allow);
        e.run(Command::SetRecordInput {
            app: Some("aa".into()),
            on: true,
        });
    }

    fn steps(&mut self, f: &Fake) {
        self.e.file("a.txt", "x");
        f.says(&mark("req-answer"));
        f.says(&big("req-answer-big"));
        f.says(&mark("req-chat-answer"));
        let all = steps();
        let todo: Vec<_> = all.iter().map(|(c, a, r, _)| json!([c, a, r])).collect();
        self.todo(
            json!({"todo": todo, "log": mark("run-log") + &big("run-log-big"),
            "says": mark("run-says") + &big("run-says-big")}),
        );
        let d = self.e.trigger("aa");
        self.run = d.entry.run_id.unwrap();
        let own = d.operations.iter().filter(|o| o.run_id == self.run).skip(1);
        for (o, (c, _, _, status)) in own.zip(&all) {
            assert_eq!((o.capability.as_str(), o.status), (*c, *status), "{o:?}");
        }
        assert_eq!(d.operations.len(), all.len() + 1);
        // 试问：回答和出错信息里也有内容
        let asked = (d.operations.iter()).find(|o| o.capability == "llm.ask");
        f.says(&mark("req-trial"));
        f.says(&big("req-trial-big"));
        f.raw(500, json!({"error": {"message": mark("req-trial-error")}}));
        let config = super::models::info(&self.e).configs[0].id.clone();
        for _ in 0..3 {
            let id = asked.unwrap().request_id;
            self.e.run(super::trials::trial(&self.e, id, &config));
        }
        // 撤销，再撤销一次：出错信息里有路径
        let moved = d
            .operations
            .iter()
            .find(|o| o.capability == "fs.move")
            .unwrap();
        let undo = Command::UndoRequest {
            request: moved.request_id,
        };
        self.e.run(undo.clone());
        let x = self.e.fail(undo);
        assert!(x.message.contains(&mark("req-folder")), "{x}");
    }

    /// “最近一次失败”是同一句话。
    fn failing(&mut self) {
        self.todo(json!({"todo": [], "error": mark("run-error") + &big("run-error-big")}));
        let d = self.e.trigger("aa");
        assert!(d.entry.error.unwrap().contains(MARK));
        self.failed = d.entry.run_id.unwrap();
        assert!(self.e.app("aa").last_error.unwrap().contains(MARK));
    }

    /// 答复一次，再答复一次（不生效）。
    fn asking(&self) {
        let e = &self.e;
        e.file("ask.txt", "x");
        ask_rule(e, ASK_USER, "");
        self.todo(json!({"todo": [["fs.move",
            {"from": "~/Downloads/ask.txt", "to": format!("~/Downloads/{}.txt", mark("req-asked"))}, ""]]}));
        std::thread::scope(|s| {
            let t = s.spawn(|| e.trigger("aa"));
            let p = wait_pending(e);
            let say = |allow, note: String| Command::Answer {
                id: p.id,
                digest: p.digest.clone(),
                allow,
                note,
                whole_run: false,
                always: None,
                optional: None,
            };
            e.run(say(false, mark("req-note") + &big("req-note-big")));
            e.fail(say(true, mark("req-late-note")));
            assert!(t.join().unwrap().entry.error.is_none());
        });
    }

    /// 没等到答复的，另外存着一份。
    fn missing(&self, here: &AtomicBool) {
        let e = &self.e;
        self.todo(json!({"todo": [["fs.move",
            {"from": "~/Downloads/ask.txt", "to": format!("~/Downloads/{}.txt", mark("req-missed"))},
            mark("req-missed-reason")]]}));
        here.store(false, Ordering::SeqCst);
        e.trigger("aa");
        here.store(true, Ordering::SeqCst);
        let Response::Unanswered(v) = e.run(Command::Unanswered {}) else {
            panic!()
        };
        assert!(format!("{v:?}").contains(&mark("req-missed-reason")));
        assert_eq!(v.len(), 1);
    }

    fn agent(&self) {
        let e = &self.e;
        let dir = e.root.path().canonicalize().unwrap().join("home/proj");
        fs::create_dir(&dir).unwrap();
        let agent = AgentSpec {
            workdir: dir.display().to_string(),
            task: mark("run-task") + &big("run-task-big"),
            conversation: mark("run-conversation"),
            allow_commands: false,
            owner_pid: None,
        };
        let Response::AgentStarted(a) = e.run(Command::StartAgent { agent }) else {
            panic!()
        };
        let ask = |capability: &str, args: Value| {
            let c = Command::AgentRequest {
                run: a.run_id,
                capability: capability.into(),
                args,
                reason: None,
            };
            let Response::Reply(r) = e.run(c) else {
                panic!()
            };
            r.into_result()
        };
        ask(
            "fs.write",
            json!({"path": "f", "content": mark("req-write") + &big("req-write-big")}),
        )
        .unwrap();
        ask("fs.write", json!({"path": "f", "content": "换掉"})).unwrap();
        ask("fs.read", json!({"path": format!("/{}", mark("req-read"))})).unwrap_err();
        e.run(Command::EndAgent {
            run: a.run_id,
            error: None,
            says: Some(mark("run-agent-says")),
            log: mark("run-agent-log") + &big("run-agent-log-big"),
        });
    }

    /// 读选定的文件夹：选的、读到和列出的、碰不到的、换了位置的。
    fn reading(&self) {
        let e = &self.e;
        let home = e.options.home.clone();
        let chosen = mark("cmd-chosen");
        let dir = home.join(&chosen);
        fs::create_dir(&dir).unwrap();
        let hidden = format!(".{}", mark("req-hidden"));
        // 文件里写着接着读哪几个：碰不到的，和看名称像私钥的
        let next = format!("{hidden}\n{}.key\n", mark("req-private"));
        fs::write(dir.join(mark("req-file")), next).unwrap();
        fs::write(dir.join(&hidden), mark("req-secret")).unwrap();
        fs::write(dir.join(format!("{}.pdf", mark("req-listed"))), "x").unwrap();
        fs::write(dir.join("b.txt"), mark("req-content")).unwrap();
        // 转过编码的也一样不记
        let old = format!(
            "{}：今天去银行交了水电费，明天给妈妈打电话。",
            mark("req-gbk")
        );
        fs::write(dir.join("c.txt"), encoding_rs::GBK.encode(&old).0).unwrap();
        let folder = json!({"title": "文件夹", "type": "folder", "required": true});
        let provides = |c: &str| json!({c: {"actor": "main", "description": "测试", "request": {}, "reply": {}}});
        let body = "const { folder } = context.settings;
            for (const x of (await fs.list({ dir: folder })).entries) {
              if (x.name.endsWith('.pdf')) continue;
              const { content } = await fs.read({ path: `${folder}/${x.name}` });
              if (!x.name.endsWith('.txt')) for (const n of content.trim().split('\\n'))
                try { await fs.read({ path: `${folder}/${n}` }); } catch {}
            }";
        e.install(package(
            "rr",
            1,
            json!({"settings": {"folder": folder}, "provides": provides("rr.get"),
                "permissions": {"fs.list": [{"setting": "folder"}], "fs.read": [{"setting": "folder"}]}}),
            &actor(body),
        ));
        let choose = |folder: &str| {
            e.run(Command::SetSettings {
                app: "rr".into(),
                values: [("folder".to_string(), folder.to_string())].into(),
            });
        };
        choose(&format!("~/{chosen}"));
        e.finish_pending("rr");
        let d = e.trigger("rr");
        assert_eq!(d.entry.error, None);
        let list = &d.operations[0];
        assert_eq!(list.reply.as_ref().unwrap()["hidden"], 1, "{list:?}");
        // 换了位置：依据里有新旧两处
        let real = home.join("实际");
        fs::rename(&dir, &real).unwrap();
        let swap = |place: &str| {
            let _ = fs::remove_file(&dir);
            let to = home.join(mark(place));
            fs::create_dir(&to).unwrap();
            std::os::unix::fs::symlink(to, &dir).unwrap();
        };
        swap("req-moved");
        let d = e.trigger("rr");
        let basis = d.operations[0].basis.clone().unwrap();
        assert!(
            basis.contains("换了位置") && basis.contains(&mark("req-moved")),
            "{basis}"
        );
        swap("cmd-moved");
        let x = e.fail(Command::Preview { app: "rr".into() });
        assert!(x.message.contains(&mark("cmd-moved")), "{x}");
        // 收紧了的权限：依据里有它现在管到哪里
        let closed = mark("cmd-closed");
        fs::create_dir(home.join(&closed)).unwrap();
        choose(&format!("~/{closed}"));
        e.finish_pending("rr");
        super::switches::choose(e, "rr", "fs.list:@folder", Choice::Deny);
        let basis = e.trigger("rr").operations[0].basis.clone().unwrap();
        assert!(basis.contains(&closed), "{basis}");
        super::switches::choose(e, "rr", "fs.list:@folder", Choice::Allow);
        // 设置不是内容，会一直在；换成别的才看得出账本里还有没有
        choose("~/实际");
        e.finish_pending("rr");
        // 经别的应用送出去的提醒每次现算，不存下来
        e.install(package(
            "nn",
            1,
            json!({"provides": provides("nn.send"),
            "permissions": {"net.get": ["a.example.com"]}}),
            &actor(""),
        ));
        e.finish_pending("nn");
        let m = json!({"permissions": {"rr.get": true, "nn.send": true}});
        let r = e.install(package("mm", 1, m, &actor(""))).review;
        assert!(r.risks.iter().any(|x| x.contains("可能经过它")), "{r:?}");
        e.confirm_permissions("mm");
        assert!(e.left("可能经过它").is_empty());
    }

    /// 文件夹里出现了新文件：事件里有文件名。
    fn watching(&self) {
        let e = &self.e;
        let folder = "~/Downloads/新";
        fs::create_dir(e.dl("新")).unwrap();
        let m = json!({
            "permissions": {"fs.list": [folder]},
            "triggers": [{"event": "fs.added", "folder": folder, "actor": "main"}],
        });
        e.enable(package("vv", 1, m, &actor("return '好';")));
        for n in 0..40 {
            e.file(&format!("新/{}{n}.txt", mark("run-added")), "x");
        }
        for _ in 0..2 {
            e.clock.fetch_add(11_000, Ordering::SeqCst);
            e.sys().watch_files().unwrap();
            e.sys().wait_idle();
        }
        // 手动运行时，把现有的都交给它
        e.trigger("vv");
    }

    /// 来了新邮件：发件人、主题、附件的名字，和照信里写的去找的。
    fn mailing(&self, mail: &FakeMail) {
        let e = &self.e;
        super::mail::add(e);
        let inbox = json!([{"setting": "inbox"}]);
        let body = "const mailbox = context.settings.inbox;
            for (const m of (message as any).payload.mails) {
              const [subject, other] = (await mail.read({ mailbox, id: m.id })).text.trim().split(' ');
              await mail.list({ mailbox, subject });
              try { await mail.list({ mailbox: other }); } catch {}
            }
            return '好';";
        e.install(package(
            "yy",
            1,
            json!({"settings": {"inbox": {"title": "邮箱", "type": "mailbox", "required": true}},
                "permissions": {"mail.list": inbox, "mail.read": inbox},
                "triggers": [{"event": "mail.received", "mailbox": inbox[0], "actor": "main"}]}),
            &actor(body),
        ));
        super::mail::choose(e, "yy", "me@example.com/INBOX");
        e.finish_pending("yy");
        super::mail::pass(e, 0);
        let m = |what: &str| mark(&format!("req-mail-{what}"));
        let raw = format!(
            "From: {0} <{0}@example.org>\r\nSubject: {1}\r\nContent-Type: multipart/mixed; boundary=xx\r\n\r\n\
             --xx\r\nContent-Type: text/plain\r\n\r\n{2} me@example.com/{3} {4}\r\n\
             --xx\r\nContent-Disposition: attachment; filename={5}\r\n\r\nx\r\n--xx--\r\n",
            mark("run-mail-from"),
            mark("run-mail-subject"),
            m("asked"),
            m("other"),
            m("text"),
            m("name"),
        );
        mail.deliver(raw, e.clock.load(Ordering::SeqCst));
        super::mail::pass(e, 300_000);
    }

    /// 应用写文件：写的内容，和换掉、加在后面的旧内容。写什么从文件里读，免得留在源码里。
    fn writing(&self) {
        let e = &self.e;
        let dir = e.options.home.join("写");
        fs::create_dir(&dir).unwrap();
        for f in ["append", "replace"] {
            fs::write(dir.join(format!("{f}.txt")), mark(&format!("req-old-{f}"))).unwrap();
        }
        let at = |f: String| format!("~/写/{f}.txt");
        let todo = json!([
            ["fs.create", {"path": at(mark("req-new-path")), "content": mark("req-new") + &big("req-new-big")}],
            ["fs.append", {"path": at("append".into()), "content": mark("req-append")}],
            ["fs.replace", {"path": at("replace".into()), "content": mark("req-replace")}],
            ["fs.copy", {"from": at("append".into()), "to": at(mark("req-copy"))}],
            ["fs.checksum", {"path": at(mark("req-copy"))}],
            ["fs.trash", {"path": at(mark("req-new-path"))}],
        ]);
        fs::write(dir.join("todo.txt"), todo.to_string()).unwrap();
        let folder = json!([{"setting": "folder"}]);
        let body = "if ((message as any).source !== 'manual/main') return;
            const { content } = await fs.read({ path: context.settings.folder + '/todo.txt' });
            for (const [c, args] of JSON.parse(content)) await request(c, args);";
        e.install(package(
            "ww",
            1,
            json!({"settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
                "triggers": [{"event": "timer", "every": "30d", "actor": "main"}],
                "permissions": {"fs.read": folder, "fs.create": folder, "fs.append": folder, "fs.replace": folder, "fs.copy": folder, "fs.checksum": folder, "fs.trash": folder}}),
            &actor(body),
        ));
        e.run(Command::SetSettings {
            app: "ww".into(),
            values: [("folder".to_string(), "~/写".to_string())].into(),
        });
        e.finish_pending("ww");
        let d = e.trigger("ww");
        assert_eq!(d.entry.error, None);
        assert_eq!(d.operations.len(), 7);
        assert!(d.operations.iter().all(|o| o.error.is_none()), "{d:?}");
    }

    /// 在应用界面里操作：做成、填错、出错、版本不对，和换了版本就没有处理的。
    fn clicking(&self) {
        let e = &self.e;
        let source = "
            export async function view(): Promise<View> {
              const { value } = await state.get({ key: 'glance' });
              return { type: 'column', glance: { label: '要点', value: value ?? '' }, children: [] };
            }
            export async function act(a: UiAction): Promise<string> {
              const { key, how, says } = a.data;
              await state.set({ key, value: a.values });
              await state.get({ key });
              await state.list({ prefix: key });
              await state.set({ key, value: null });
              console.log(JSON.stringify(a));
              if (how === 'wrong') throw new InputError(says);
              if (how === 'error') throw new Error(says);
              return says;
            }";
        let m = json!({"triggers": [], "ui": {"actor": "main"},
            "permissions": {"state": true, "fs.read": [{"picked": "file"}]}});
        e.enable(package("uu", 1, m, source));
        // 要点存下后数据又没有了：还没有再算，存着的就是删掉的内容
        let store = &e.sys().core().store;
        let value = json!(mark("run-g")).to_string();
        let put = "INSERT INTO app_data VALUES('uu', 'glance', ?1, 0)";
        store.tx(|tx| tx.execute(put, [value])).unwrap();
        assert!(super::ui::glance(e, "uu").unwrap().value.contains(MARK));
        let drop = "DELETE FROM app_data WHERE app = 'uu'";
        store.tx(|tx| tx.execute(drop, [])).unwrap();
        assert!(e.app("uu").glance.is_some() && e.app("uu").glance_stale);
        for how in ["ok", "wrong", "error", "refused"] {
            let m = |what: &str| mark(&format!("run-act-{how}-{what}"));
            // 比分开存的上限大，比 data 的上限小
            let long = m("long").repeat(200);
            let c = Command::AppAct {
                // 选的文件：文件名会记，内容不记
                picked: [(
                    "doc".into(),
                    crate::picking::PickedFile {
                        name: m("file"),
                        data: crate::builtin::edit::base64(m("content").as_bytes()),
                    },
                )]
                .into(),
                app: "uu".into(),
                version: if how == "refused" { 9 } else { 1 },
                action: m("name"),
                data: json!({"how": how, "key": m("key"), "says": m("says") + &long}),
                values: [
                    (m("field"), m("value")),
                    ("doc".into(), String::new()),
                    ("x".into(), big(&format!("run-act-{how}-big"))),
                ]
                .into(),
                label: m("label"),
                tap: Some(m("tap")),
            };
            if how == "refused" {
                assert!(!e.fail(c).message.contains(MARK));
                continue;
            }
            let Response::Triggered(d) = e.run(c) else {
                panic!()
            };
            assert_eq!(d.operations.len(), 4);
            assert_eq!(d.entry.input_error.is_some(), how == "wrong");
            assert_eq!(d.entry.error.is_some(), how == "error");
        }
        let payload =
            json!({"app": "uu", "action": "a", "values": {"x": mark("cmd-skipped-click")}});
        let event = json!({"type": "ui.action", "source": "ui/main", "target": "uu", "depth": 0,
            "deliver_to": ["uu"], "payload": payload});
        let core = e.sys().core();
        let id = core
            .append(NewRecord::new(RecordType::Event, event))
            .unwrap();
        let skip = json!({"app_id": "uu", "reason": "应用已更新"});
        core.append(NewRecord::new(RecordType::Skip, skip).parent(id))
            .unwrap();
        // 发过的提醒
        let rung = json!({"app_id": "uu", "reminder": 1, "late": false, "refused": null,
            "title": mark("cmd-rung-title"), "body": mark("cmd-rung-body")});
        core.append(NewRecord::new(RecordType::Skip, rung)).unwrap();
        // 界面里显示过哪个文件夹的图片
        let shown = json!({"command": "app_picture", "app": "uu", "folder": mark("cmd-picture")});
        let id = core
            .append(NewRecord::new(RecordType::Command, shown))
            .unwrap();
        let done = json!({"status": "succeeded"});
        core.append(NewRecord::new(RecordType::CommandResult, done).parent(id))
            .unwrap();
    }

    fn wishing(&mut self, f: &Fake) {
        let e = &self.e;
        let Response::WishNotice(n) = e.run(Command::WishNotice {}) else {
            panic!()
        };
        e.run(Command::AcceptWishNotice { to: n.to });
        e.sys().core().pretend_no_tools();
        f.says(&json!({"outcome": "question", "message": mark("wish-question")}).to_string());
        f.says(&json!({"outcome": "impossible", "message": mark("wish-impossible")}).to_string());
        let text = mark("wish-text") + &big("wish-text-big");
        let Response::Wish(w) = e.run(Command::Wish { text, app: None }) else {
            panic!()
        };
        self.wish = w.id;
        e.sys().wait_idle();
        e.run(Command::ReplyWish {
            wish: w.id,
            text: mark("wish-reply"),
        });
        e.sys().wait_idle();
        assert_eq!(f.asked().len(), 8);
        // 已经结束的不能再答复：命令里的话也算
        let r = Command::ReplyWish {
            wish: w.id,
            text: "再试".repeat(6000) + &mark("wish-late"),
        };
        assert!(e.fail(r).message.contains("太长"));
        // 接着说的：没有应用可改，不做；另放一句还排着的
        let next = Command::SayNext {
            wish: w.id,
            text: mark("wish-next-refused"),
        };
        assert!(e.fail(next).message.contains("还没有做出应用"));
        let store = &e.sys().core().store;
        let waiting =
            "INSERT INTO wish_waiting(id, talk, wish, time, text) VALUES(-1, ?1, ?1, 0, ?2)";
        store
            .tx(|tx| tx.execute(waiting, rusqlite::params![w.id, mark("wish-waiting")]))
            .unwrap();
        // 写之前说的打算
        let plan = json!({"what": mark("wish-plan"), "when": "", "guesses": [mark("wish-guess")],
            "sketch": [{"kind": "list", "name": mark("wish-sketch")}]});
        let said = json!({"wish": w.id, "step": "plan", "plan": plan});
        (e.sys().core())
            .append(NewRecord::new(RecordType::Wish, said).parent(w.id))
            .unwrap();
        // 写到一半的草稿
        let body = json!({"files": [mark("wish-draft"), big("wish-draft-big"), ""]});
        let draft = "INSERT INTO wish_drafts(wish, time, body) VALUES(?1, ?2, ?3)";
        store
            .tx(|tx| tx.execute(draft, rusqlite::params![w.id, T0, body.to_string()]))
            .unwrap();
    }

    /// 让模型修失败的那次，和界面里出错的那次操作：带上能带的全部材料，说一句话。
    fn fixing(&self, f: &Fake) {
        let act = (self.runs().into_iter()).find(|r| {
            let e = self.e.detail(*r).entry;
            matches!(e.kind, EntryKind::Action) && e.error.is_some()
        });
        let runs = [
            (self.failed, "run-fix", &["run-error"][..]),
            (
                act.unwrap(),
                "run-act-fix",
                &["run-act-error-value", "run-act-error-label"],
            ),
        ];
        for (run, name, sends) in runs {
            let [question, text] = ["question", "text"].map(|x| mark(&format!("{name}-{x}")));
            let Response::FixCheck(c) = self.e.run(Command::CheckFix { run }) else {
                panic!()
            };
            f.says(&json!({"outcome": "question", "message": question}).to_string());
            self.e.run(Command::Fix {
                run,
                text: text.clone(),
                with: c.parts.iter().map(|p| p.id.clone()).collect(),
                to: c.to,
                digest: c.digest,
                anyway: false,
            });
            self.e.sys().wait_idle();
            let sent = f.asked().last().unwrap().body.to_string();
            assert!(sent.contains(&text));
            for x in sends {
                assert!(sent.contains(&mark(x)), "{x}");
            }
        }
    }

    /// 按格式回答的、没按格式的、失败的，和没有发出去的。
    fn explaining(&self, f: &Fake) {
        let ask = |text: String| ExplainAsk::Question { text, lines: None };
        f.says(
            &json!({"summary": mark("explain-summary"), "change": mark("explain-change"),
                "sections": [{"title": "段", "text": big("explain-section-big"), "lines": ["99"]}],
                "permissions": [{"name": mark("explain-permission"), "text": ""}],
                "warnings": [mark("explain-warning")]})
            .to_string(),
        );
        f.says(&(mark("explain-plain") + &big("explain-plain-big")));
        let asked = mark("explain-question") + &"长".repeat(1900);
        super::explain::explain(&self.e, "aa", ask(asked)).unwrap();
        super::explain::explain(&self.e, "aa", ExplainAsk::Overview).unwrap();
        f.raw(400, json!({"error": {"message": mark("explain-error")}}));
        let x = super::explain::explain(&self.e, "aa", ask(mark("explain-failed"))).unwrap();
        assert!(x.error.unwrap().contains(MARK));
        let long = "长".repeat(3000) + &mark("explain-refused");
        let x = super::explain::explain(&self.e, "aa", ask(long)).unwrap_err();
        assert!(x.message.contains("太长"), "{x}");
    }

    /// 用一句话换外观：做成并换上的、失败的，和没有发出去的。
    fn looking(&mut self, f: &Fake) {
        let e = &self.e;
        let to = e.look().wish.to.unwrap();
        let wish = |text: String| {
            let (to, from) = (to.clone(), None);
            match e.sys().execute(Command::WishLook { text, to, from }) {
                Ok(Response::LookWish(w)) => Ok(*w),
                Ok(r) => panic!("{r:?}"),
                Err(x) => Err(x),
            }
        };
        let answer = json!({"change": {"font_size": 18, "mode": mark("look-value")},
            "message": mark("look-said"), "cannot": mark("look-cannot")});
        f.says(&answer.to_string());
        let done = wish(mark("look-text")).unwrap();
        let look = Box::new(done.look.unwrap());
        let saved = Some(done.id);
        e.run(Command::UseLook { look, saved });
        e.run(Command::KeepLook { id: done.id });
        f.raw(400, json!({"error": {"message": mark("look-error")}}));
        let failed = wish(mark("look-failed")).unwrap();
        assert!(failed.error.unwrap().contains(MARK));
        let x = wish("长".repeat(3000) + &mark("cmd-look")).unwrap_err();
        assert!(x.message.contains("太长"), "{x}");
        self.looks = vec![done.id, failed.id];
    }

    /// 只留在用户命令里的，和因此出错的说明里的。
    fn commands(&self) {
        let e = &self.e;
        let settings = |x: String| Command::SetSettings {
            app: "aa".into(),
            values: [("x".to_string(), x)].into(),
        };
        e.run(settings(mark("cmd-setting")));
        e.run(Command::DiscardPending {
            app: "aa".into(),
            version: None,
        });
        let rule = RuleSpec {
            outcome: Outcome::Deny,
            app: Some("nobody".into()),
            capability: None,
            folders: vec![format!("~/{}", mark("cmd-rule"))],
            domains: vec![],
            commands: vec![],
            note: mark("cmd-rule-note"),
        };
        let Response::RuleAdded { rule, .. } = e.run(Command::AddRule { rule }) else {
            panic!()
        };
        e.run(Command::RemoveRule { id: rule.id });
        let secret = Command::SetSecret {
            id: None,
            title: mark("cmd-secret"),
            send_to: "example.com".into(),
            value: Some(SecretValue("v".repeat(20))),
            address: false,
        };
        let Response::Secret(s) = e.run(secret) else {
            panic!()
        };
        e.run(Command::RemoveSecret { id: s.id });
        // 整个网址都是密钥的：存进去的，和贴错了的
        for (value, ok) in [
            (format!("https://example.com/{}", mark("address")), true),
            (format!("http://example.com/{}", mark("address-bad")), false),
        ] {
            let made = e.sys().execute(Command::SetSecret {
                id: None,
                title: mark("cmd-address"),
                send_to: value.clone(),
                value: Some(SecretValue(value)),
                address: true,
            });
            assert_eq!(made.is_ok(), ok);
            if let Ok(Response::Secret(s)) = made {
                e.run(Command::RemoveSecret { id: s.id });
            }
        }
        e.fail(Command::SetPermission {
            app: "aa".into(),
            of: PermissionItem::from(format!("fs.list:~/{}", mark("cmd-switch")).as_str()),
            choice: Choice::Deny,
            seen: None,
            per_day: None,
            lasts: None,
            only_action: None,
            active: false,
        });
        e.fail(Command::SetOptional {
            app: "aa".into(),
            name: mark("cmd-optional"),
            refuse: true,
        });
        let one = |k: &str, v: &str| [(mark(k), mark(v))].into();
        e.fail(Command::FillOptional {
            id: 1,
            digest: mark("cmd-fill-digest"),
            values: one("cmd-fill-key", "cmd-fill-value"),
            secrets: [(mark("cmd-fill-secret"), SecretValue(mark("cmd-fill-new")))].into(),
        });
        e.fail(Command::Trigger {
            app: mark("cmd-app") + " 不是名字",
        });
        // 没启动成功的 agent 会话
        let agent = AgentSpec {
            workdir: format!("/{}", mark("agent-workdir")),
            task: mark("agent-task") + &big("agent-task-big"),
            conversation: String::new(),
            allow_commands: false,
            owner_pid: None,
        };
        e.fail(Command::StartAgent { agent });
        let scopes = |app: String| {
            let of = ContentScope::Explanations {
                app: app.clone(),
                version: None,
            };
            let many = ContentScope::Many {
                app: Some(app),
                before: None,
            };
            [of, many]
        };
        let bad_names = [mark("cmd-what") + " 不是名字", big("cmd-what-big")];
        for what in bad_names.into_iter().flat_map(scopes) {
            let x = e.fail(Command::CheckDeleteContents { what: what.clone() });
            assert!(!x.message.contains(MARK), "{x}");
            e.fail(delete(what));
        }
        let mut bad = package("cc", 1, json!({}), &actor(""));
        bad.manifest.id = mark("cmd-package") + " 不是名字";
        e.fail(Command::Install {
            package: bad.into(),
        });
        e.fail(Command::SetLlmConfig {
            what: Default::default(),
            config: Some(crate::llm::LlmConfig { command: vec![] }),
        });
        // 设备：改过的名字、改不成的，和它自己报的。现在的名字是设置，不是内容；移除后因为做过事，还留着
        let device = PHONE;
        let pair = NewDevice {
            said: mark("cmd-device-said"),
            ..new(device, "手机", DeviceRights::Operate)
        };
        e.sys().core().add_device(pair).unwrap();
        // 它介绍来的一台自己报的名字，移除它时一起没有
        let sql = "INSERT INTO device_introductions(device, by, name, kind, address, time) VALUES('x', ?1, ?2, '\"phone\"', '{}', 0)";
        (e.sys().core().store)
            .tx(|tx| tx.execute(sql, [device.to_string(), mark("cmd-device-introduced")]))
            .unwrap();
        // 给过别的设备的密钥叫什么，用户写的；去哪个网站换要留着
        let sql = "INSERT INTO given_secrets VALUES('g', 's', 'd', '手机', ?1, 'api.example.com', 0, 1, 0, 0, NULL)";
        (e.sys().core().store)
            .tx(|tx| tx.execute(sql, [mark("cmd-given-title")]))
            .unwrap();
        let rename = |name: String| Command::RenameDevice { device, name };
        e.run(rename(mark("cmd-device-name")));
        e.fail(rename(big("cmd-device-long")));
        e.run(rename("手机".into()));
        let c = Command::Trigger { app: "bb".into() };
        e.sys().execute_from(&device, c).unwrap();
        e.run(Command::RemoveDevice { device });
    }

    /// 文件、界面和导出里还有哪几处的文字。
    fn left(&self) -> BTreeMap<String, String> {
        let e = &self.e;
        let mut text = String::new();
        for f in e.left(MARK) {
            text +=
                &String::from_utf8_lossy(&fs::read(e.root.path().join("data").join(f)).unwrap());
        }
        let from_files = text.len();
        let mut show = |c: Command| {
            let r = e.run(c);
            text += &serde_json::to_string(&r).unwrap();
            r
        };
        show(Command::Records {
            after: 0,
            limit: 10_000,
            contents: true,
        });
        for app in [None, Some("aa"), Some("bb"), Some("ss"), Some("agent")] {
            let c = Command::Timeline {
                app: app.map(Into::into),
                before: None,
                limit: 500,
                attention_first: false,
            };
            let Response::Timeline(t) = show(c) else {
                panic!()
            };
            for run in t.iter().filter_map(|t| t.run_id) {
                let Response::Run(d) = show(Command::Run { run }) else {
                    panic!()
                };
                for o in d.operations.iter().filter(|o| o.trials > 0) {
                    show(Command::TrialInfo {
                        request: o.request_id,
                    });
                }
            }
        }
        if let Response::Wishes(all) = show(Command::Wishes { limit: 500 }) {
            for w in all {
                show(Command::WishCalls { wish: w.id });
            }
        }
        let installed = e.sys().core().apps().unwrap();
        for app in installed.into_iter().map(|a| a.app) {
            let Response::Explanations(i) = show(Command::Explanations { app }) else {
                panic!()
            };
            for x in i.explanations {
                show(Command::ExplanationCall { explanation: x.id });
            }
        }
        show(Command::Look {});
        show(Command::Apps {});
        show(Command::Problems {});
        let mut out = BTreeMap::new();
        for (at, _) in text.match_indices(MARK) {
            let place: String = text[at + MARK.len()..]
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            let near = |back: usize| {
                (at.saturating_sub(back)..at)
                    .find(|i| text.is_char_boundary(*i))
                    .unwrap_or(at)
            };
            let whence = if at < from_files { "文件" } else { "界面" };
            out.entry(place.trim_end_matches('-').to_string())
                .or_insert_with(|| format!("{whence}：{}", &text[near(200)..at]));
        }
        out
    }

    /// 只剩这些开头的。（长的文字在文件里会断开，只看得到前半个名字。）
    fn assert_only(&self, allowed: &[&str]) {
        let left: Vec<_> = self
            .left()
            .into_iter()
            .filter(|(p, _)| {
                !allowed
                    .iter()
                    .any(|a| p.starts_with(a) || a.starts_with(p.as_str()))
            })
            .collect();
        assert!(left.is_empty(), "{left:#?}");
    }

    fn runs(&self) -> Vec<i64> {
        self.e
            .records(RecordType::RunStart)
            .iter()
            .map(|r| r.id)
            .collect()
    }
}

#[test]
fn nothing_is_left_after_deleting_everything() {
    let w = World::new();
    // 先确认每一处真的放进去了
    let before = w.left();
    for place in [
        "req-url",
        "req-host",
        "req-bad-args",
        "req-list",
        "req-reason",
        "req-outside",
        "req-folder",
        "req-state",
        "req-state-big",
        "req-prefix",
        "req-event-type",
        "req-other",
        "req-other-big",
        "req-ask",
        "req-ask-big",
        "req-ask-short",
        "req-unknown",
        "req-name",
        "req-page",
        "req-page-big",
        "req-answer",
        "req-answer-big",
        "req-trial",
        "req-trial-big",
        "req-trial-error",
        "req-plan",
        "req-plan-big",
        "req-asked",
        "req-note",
        "req-note-big",
        "req-late-note",
        "req-write",
        "req-write-big",
        "req-read",
        "req-file",
        "req-listed",
        "req-private",
        "req-moved",
        "cmd-chosen",
        "cmd-moved",
        "cmd-closed",
        "cmd-switch",
        "cmd-optional",
        "run-event",
        "run-event-big",
        "run-plan-says",
        "run-log",
        "run-log-big",
        "run-says",
        "run-says-big",
        "run-error",
        "run-error-big",
        "run-act-ok-name",
        "run-act-ok-key",
        "run-act-ok-says",
        "run-act-ok-long",
        "run-act-ok-field",
        "run-act-ok-value",
        "run-act-ok-big",
        "run-act-ok-label",
        "run-act-wrong-name",
        "run-act-wrong-says",
        "run-act-wrong-long",
        "run-act-wrong-value",
        "run-act-wrong-label",
        "run-act-error-name",
        "run-act-error-says",
        "run-act-error-long",
        "run-act-error-value",
        "run-act-error-label",
        "run-act-fix-question",
        "run-act-fix-text",
        "cmd-skipped-click",
        "cmd-picture",
        "run-g",
        "run-added",
        "run-mail-from",
        "run-mail-subject",
        "req-mail-asked",
        "req-mail-other",
        "req-mail-name",
        "run-task",
        "run-task-big",
        "run-conversation",
        "run-agent-says",
        "run-agent-log",
        "run-agent-log-big",
        "run-fix-question",
        "run-fix-text",
        "wish-question",
        "wish-impossible",
        "wish-text",
        "wish-text-big",
        "wish-reply",
        "wish-late",
        "explain-question",
        "explain-summary",
        "explain-change",
        "explain-section-big",
        "explain-permission",
        "explain-warning",
        "explain-plain",
        "explain-plain-big",
        "explain-error",
        "explain-failed",
        "explain-refused",
        "look-text",
        "look-value",
        "look-said",
        "look-cannot",
        "look-error",
        "look-failed",
        "cmd-look",
        "cmd-setting",
        "cmd-rule",
        "cmd-rule-note",
        "cmd-secret",
        "cmd-address",
        "cmd-app",
        "cmd-package",
        "cmd-what",
        "cmd-what-big",
        "cmd-device-name",
        "cmd-device-long",
        "agent-workdir",
        "agent-task",
        "agent-task-big",
    ] {
        assert!(before.contains_key(place), "没有放进 {place}");
    }
    // 读到的内容从来不记
    for place in ["req-content", "req-gbk", "req-secret", "req-mail-text"] {
        assert!(!before.contains_key(place), "记下了 {place}");
    }
    // 还没开始就拒绝的，填的内容不记
    assert!(!before.keys().any(|k| k.starts_with("run-act-refused")));
    let r = w.e.delete(all());
    assert_eq!((r.skipped_total, r.requested), (0, 0), "{r:?}");
    w.assert_only(&[]);
    // 留下的仍然看得懂
    let d = w.e.detail(w.run);
    let basis = |c: &str, s| {
        d.operations
            .iter()
            .find(|o| o.capability == c && o.status == s)
            .unwrap()
            .basis
            .clone()
    };
    assert_eq!(
        basis("net.get", OperationStatus::Denied).as_deref(),
        Some("超出清单的 net.get 权限")
    );
    let moved = (w.runs().into_iter().flat_map(|r| w.e.detail(r).operations))
        .filter_map(|o| o.basis)
        .find(|b| b.contains("换了位置"));
    assert!(moved.unwrap().ends_with("重新选"));
    let list = |d: &RunDetail| {
        let list = d.operations.iter().find(|o| o.capability == "state.list");
        list.unwrap().reply.clone().unwrap()
    };
    assert_eq!(list(&d), json!({"count": 0, "bytes": 2}));
    let clicks: Vec<_> = (w.runs().into_iter())
        .map(|r| w.e.detail(r))
        .filter(|d| matches!(d.entry.kind, EntryKind::Action))
        .collect();
    assert_eq!(clicks.len(), 3);
    for d in &clicks {
        assert_eq!(
            (list(d)["count"].as_i64(), &d.entry.action),
            (Some(1), &None)
        );
    }
    // 看得出哪次是填错
    let wrong: Vec<_> = clicks
        .iter()
        .map(|d| d.entry.input_error.as_deref())
        .collect();
    assert_eq!(wrong, [None, Some("（内容已由你删除）"), None]);
    assert_eq!(w.e.delete(all()).records, 0);
    assert!(
        w.e.fail(delete(ContentScope::Run(w.run)))
            .message
            .contains("已经删除过")
    );
}

#[test]
fn nothing_is_left_after_deleting_one_by_one() {
    // 逐次运行
    let w = World::new();
    for run in w.runs() {
        let c = delete(ContentScope::Run(run));
        if let Err(x) = w.e.sys().execute(c) {
            assert!(x.message.contains("已经删除过"), "{x}");
        }
    }
    w.assert_only(&["wish-", "explain-", "look-", "cmd-", "agent-"]);
    for id in &w.looks {
        assert_eq!(w.e.delete(ContentScope::Look(*id)).looks, 1);
        let x = w.e.fail(delete(ContentScope::Look(*id)));
        assert!(x.message.contains("已经删除过"), "{x}");
    }
    let look = w.e.look();
    assert_eq!(look.now.look.font_size, 18, "外观是设置，还在");
    assert!(look.saved[0].erased && look.saved[0].text.is_none());
    let x = w.e.fail(delete(ContentScope::Look(1)));
    assert_eq!(x.code, CommandErrorCode::NotFound);
    w.assert_only(&["wish-", "explain-", "cmd-", "agent-"]);
    w.e.delete(ContentScope::Wish(w.wish));
    w.assert_only(&["explain-", "cmd-", "agent-"]);
    let of = |version| ContentScope::Explanations {
        app: "aa".into(),
        version,
    };
    assert_eq!(w.e.delete(of(Some(1))).explanations, 3);
    w.assert_only(&["cmd-", "agent-"]);
    let x = w.e.fail(delete(of(None)));
    assert!(x.message.contains("已经删除过"), "{x}");

    // 逐个请求
    let w = World::new();
    for q in w.e.records(RecordType::Request) {
        let c = delete(ContentScope::Request(q.id));
        if let Err(x) = w.e.sys().execute(c) {
            assert!(x.message.contains("已经删除过"), "{x}");
        }
    }
    w.assert_only(&["run-", "wish-", "explain-", "look-", "cmd-", "agent-"]);

    // 逐个应用
    let w = World::new();
    for app in ["ss", "bb", "aa", "rr", "uu", "vv", "ww", "yy", "agent"] {
        w.e.delete(ContentScope::Many {
            app: Some(app.into()),
            before: None,
        });
    }
    w.assert_only(&["wish-", "look-", "cmd-"]);
    let left = w.left();
    assert!(
        !left.contains_key("cmd-setting"),
        "命令里写了应用的也算它的"
    );
    assert!(!left.contains_key("cmd-skipped-click"));
}

#[test]
fn nothing_is_left_after_deleting_history() {
    let w = World::new();
    let now = w.e.clock.fetch_add(1000, Ordering::SeqCst);
    w.e.run(Command::DeleteHistory { before: now + 500 });
    assert!(w.runs().is_empty());
    w.assert_only(&[]);
    assert_eq!(w.e.look().now.look.font_size, 18, "外观是设置，还在");
}

/// `explanations` 表里没有了、账本里还有的：模型的回答一样要找得到、删得掉。
#[test]
fn answers_left_only_in_the_ledger_are_deleted_too() {
    use super::explain::{explain, info};
    let of = |version| ContentScope::Explanations {
        app: "aa".into(),
        version,
    };
    let by_app = ContentScope::Many {
        app: Some("aa".into()),
        before: None,
    };
    let answers = |e: &Env| e.records(RecordType::Explain).len();
    for scope in [of(Some(1)), of(None), by_app] {
        let (f, e) = (Fake::new(), Env::new());
        f.add(&e);
        e.install(package("aa", 1, json!({}), &actor("")));
        e.install(package("bb", 1, json!({}), &actor("")));
        for (app, text) in [("aa", "short"), ("aa", "long"), ("bb", "other")] {
            let text = match text {
                "long" => big("explain-long"),
                t => mark(&format!("explain-{t}")),
            };
            f.says(&json!({"summary": text}).to_string());
            explain(&e, app, ExplainAsk::Overview).unwrap();
        }
        let store = &e.sys().core().store;
        let drop_rows = "DELETE FROM explanations WHERE app = 'aa'";
        store.tx(|tx| tx.execute(drop_rows, [])).unwrap();
        assert!(!e.left("explain-short").is_empty());
        let r = e.delete(scope.clone());
        assert_eq!(r.explanations, 2, "{scope:?} {r:?}");
        assert!(e.left("explain-short").is_empty() && e.left("explain-long").is_empty());
        assert!(!e.left("explain-other").is_empty());
        // 再删一次，不会又数一遍
        if let Ok(Response::ContentsDeleted(r)) = e.sys().execute(delete(scope)) {
            assert_eq!(r.explanations, 0);
        }
    }

    // 删历史时，因为还有没结束的运行，账本里没有删的，界面上也还在
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.install(package("aa", 1, json!({}), &actor("")));
    let start = NewRecord::new(RecordType::RunStart, json!({"app_id": "x"}));
    e.sys().core().store.append(T0, start).unwrap();
    f.says(&json!({"summary": mark("explain-kept")}).to_string());
    explain(&e, "aa", ExplainAsk::Overview).unwrap();
    e.clock.fetch_add(1000, Ordering::SeqCst);
    e.run(Command::DeleteHistory { before: T0 + 500 });
    assert_eq!((answers(&e), info(&e, "aa").explanations.len()), (2, 1));
    assert_eq!(e.delete(of(None)).explanations, 1);
    assert!(e.left("explain-kept").is_empty());

    // 命令已经删了、回答还在的
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    e.install(package("aa", 1, json!({}), &actor("")));
    f.says(&json!({"summary": mark("explain-late")}).to_string());
    let x = explain(&e, "aa", ExplainAsk::Overview).unwrap();
    let store = &e.sys().core().store;
    (store.tx(|tx| {
        tx.execute("INSERT INTO flags(name) VALUES('deleting_history')", [])?;
        tx.execute("DELETE FROM records WHERE id = ?1", [x.id])?;
        tx.execute("DELETE FROM flags", [])
    }))
    .unwrap();
    e.delete(of(Some(1)));
    assert!(e.left("explain-late").is_empty());
}

/// `aa` 请求 `bb` 移动文件。
fn asks_other(e: &Env) -> RunDetail {
    e.file("机密.txt", "x");
    let provides = json!({"bb.tidy": {"actor": "main", "description": "整理",
        "request": {"type": "object"}, "reply": {"type": "object"}}});
    let code = "if (message.kind !== 'request') return;
        for (const f of (await fs.list({ dir: '~/Downloads' })).entries) if (f.type === 'file')
          await fs.move({ from: '~/Downloads/' + f.name, to: '~/Downloads/子目录/' + f.name });
        return { said: '机密的回复' };";
    let permissions = json!({"fs.move": ["~/Downloads"], "fs.list": ["~/Downloads"]});
    e.enable(package(
        "bb",
        1,
        json!({"provides": provides, "permissions": permissions}),
        &actor(code),
    ));
    let ask = "if ((await state.get({ key: 'on' })).value) await request('bb.tidy', {});
        else await state.set({ key: 'on', value: 1 });";
    e.enable(package(
        "aa",
        1,
        json!({"permissions": {"bb.tidy": true, "state": true}}),
        &actor(ask),
    ));
    e.trigger("aa")
}

#[test]
fn undoing_covers_what_other_apps_did() {
    let e = Env::new();
    let d = asks_other(&e);
    let run = d.entry.run_id.unwrap();
    let theirs = d
        .operations
        .iter()
        .find(|o| o.app_id == "bb")
        .unwrap()
        .run_id;
    // `aa` 正在被撤销：`bb` 的也不能删
    let store = &e.sys().core().store;
    let body = json!({"app_id": "aa", "actor_id": "aa/main", "kind": "undo", "undo_of_run": run});
    let undoing = store
        .append(T0, NewRecord::new(RecordType::RunStart, body).parent(run))
        .unwrap();
    let x = e.fail(delete(ContentScope::Run(theirs)));
    assert!(x.message.contains("正在撤销"), "{x}");
    let end = NewRecord::new(RecordType::RunEnd, json!({"status": "succeeded"}));
    store.append(T0, end.run(undoing).parent(undoing)).unwrap();

    let undo = e.undo(run);
    assert_eq!(undo.removed_dirs.len(), 1);
    let r = e.delete(ContentScope::Many {
        app: Some("bb".into()),
        before: None,
    });
    assert_eq!((r.undoable, r.requested), (0, 1), "{r:?}");
    assert!(e.left("机密.txt").is_empty() && e.left("home/Downloads/子目录").is_empty());
    // 对方的回复记录里还有，删之前说明过
    assert!(!e.left("机密的回复").is_empty());
    let d = e.detail(run);
    assert!(!d.entry.erased && d.operations.iter().any(|o| o.undone_by.is_some()));
    // 先删撤销它的运行，也不会以为还能撤销
    let e = Env::new();
    let run = asks_other(&e).entry.run_id.unwrap();
    let undo = e.undo(run).run_id;
    e.delete(ContentScope::Run(undo));
    let r = e.delete(ContentScope::Run(run));
    assert_eq!((r.undoable, r.requested), (0, 0), "{r:?}");
}

#[test]
fn a_running_command_can_still_write_contents() {
    let e = Env::new();
    e.install(package("x", 1, json!({}), &actor("return '说的话';")));
    e.confirm_permissions("x");
    let run = e.preview("x").run_id;
    // 预演结束了，计划还没存下
    let core = e.sys().core();
    let command = core.store.record(run).unwrap().unwrap().parent_id.unwrap();
    core.store
        .tx(|tx| tx.execute("DELETE FROM plans", []))
        .unwrap();
    core.commands.lock().unwrap().insert(command);
    let x = e.fail(delete(ContentScope::Run(run)));
    assert!(x.message.contains("还在进行"), "{x}");
    assert_eq!(e.delete(all()).skipped_total, 1);
    core.commands.lock().unwrap().clear();
    assert_eq!(e.delete(ContentScope::Run(run)).runs, 1);
}

#[test]
fn the_last_error_of_a_kept_run_stays() {
    let e = Env::new();
    let body = "if (message.source === 'manual/main' && !(await state.get({ key: 'on' })).value) {
          await state.set({ key: 'on', value: 1 }); return; }
        throw new Error('坏在这里' + (await time.now()).unix_ms);";
    e.enable(package(
        "x",
        1,
        json!({"permissions": {"state": true}}),
        &actor(body),
    ));
    let first = e.trigger("x").entry.run_id.unwrap();
    e.clock.fetch_add(1, Ordering::SeqCst);
    let second = e.trigger("x").entry.run_id.unwrap();
    let last = || e.app("x").last_error.unwrap();
    e.delete(ContentScope::Run(first));
    assert!(last().contains("坏在这里"));
    e.delete(ContentScope::Run(second));
    assert_eq!(last(), "（内容已由你删除）");
    assert_eq!(e.app("x").failures, 2);
}

#[test]
fn old_plans_go_with_the_history_but_waiting_ones_stay() {
    let e = Env::new();
    for id in ["done", "waits"] {
        e.file("a.txt", "x");
        let p = package(
            id,
            1,
            json!({"permissions": {"fs.move": ["~/Downloads"]}}),
            &actor(&format!(
                "await fs.move({{ from: '~/Downloads/a.txt', to: '~/Downloads/{id}.txt' }});"
            )),
        );
        match id {
            "done" => e.enable(p),
            _ => drop(e.install(p)),
        }
    }
    e.confirm_permissions("waits");
    let plan = e.preview("waits");
    e.clock.store(T0 + 1000, Ordering::SeqCst);
    e.run(Command::DeleteHistory { before: T0 + 1000 });
    let count = || -> i64 {
        let store = &e.sys().core().store;
        store
            .tx(|tx| tx.query_row("SELECT COUNT(*) FROM plans", [], |r| r.get(0)))
            .unwrap()
    };
    assert_eq!(count(), 1);
    assert_eq!(e.delete(all()).skipped_total, 1);
    let r = e.confirm(plan.id);
    assert_eq!(r.done.len(), 1, "{r:?}");
    e.delete(ContentScope::Run(r.run_id));
    assert_eq!(count(), 0);
}

#[test]
fn purging_keeps_what_fits_and_what_is_in_use() {
    let e = Env::new();
    let store = &e.sys().core().store;
    let text = |c: char, n: usize| json!({"app_id": "x", "logs": c.to_string().repeat(n)});
    let add = |time, r: NewRecord| store.append(T0 + time, r).unwrap();
    let ended = |time, c, n| {
        let run = add(
            time,
            NewRecord::new(RecordType::RunStart, json!({"app_id": "x"})),
        );
        add(
            time,
            NewRecord::new(RecordType::RunEnd, text(c, n)).run(run),
        );
    };
    let left = || {
        let found = |c: &char| !e.left(&c.to_string().repeat(200)).is_empty();
        ['1', '2', '3', '4']
            .into_iter()
            .filter(found)
            .collect::<String>()
    };
    let run = add(
        0,
        NewRecord::new(RecordType::RunStart, json!({"app_id": "x"})),
    );
    add(
        0,
        NewRecord::new(RecordType::Reply, text('1', 6000)).run(run),
    );
    ended(1, '2', 6000);
    ended(2, '3', 50_000);
    ended(3, '4', 6000);
    // 放不下的那份清理掉，比它旧的还放得下；没结束的运行用到的不动
    assert_eq!(store.purge(T0 + 10, T0 + 10, i64::MAX, 20_000).unwrap(), 1);
    store.checkpoint().unwrap();
    assert_eq!(left(), "124");
    let log = &e.records(RecordType::ContentPurged)[0].body;
    assert_eq!((log["count"].as_i64(), log.get("hashes")), (Some(1), None));
    assert!(log["bytes"].as_i64().unwrap() >= 50_000);
    assert_eq!(store.purge(T0 + 10, T0 + 10, 0, i64::MAX).unwrap(), 2);
    store.checkpoint().unwrap();
    assert_eq!(left(), "1");
    add(
        5,
        NewRecord::new(RecordType::RunEnd, json!({"status": "succeeded"})).run(run),
    );
    assert_eq!(store.purge(T0 + 10, T0 + 10, 0, i64::MAX).unwrap(), 1);
}

#[test]
fn recorded_input_does_not_count_towards_the_limits() {
    let f = Fake::new();
    let e = Env::with(|o| o.limits.run_bytes = 30_000);
    f.add(&e);
    // 每次内容不同，否则只存一份
    let body = "if (!(await state.get({ key: 'on' })).value) { await state.set({ key: 'on', value: 1 }); return; }
        for (let i = 0; i < 4; i++) await llm.ask({ use: 'u', instructions: '说明', content: String(i).repeat(20000) });";
    e.enable(package(
        "x",
        1,
        json!({"llm_uses": {"u": {"title": "用途"}}, "permissions": {"state": true}}),
        &actor(body),
    ));
    e.run(Command::SetRecordInput {
        app: Some("x".into()),
        on: true,
    });
    for _ in 0..4 {
        f.says("好");
    }
    let d = e.trigger("x");
    assert_eq!(d.entry.error, None);
    let run = d.entry.run_id.unwrap();
    assert!(e.sys().core().store.run_bytes(run).unwrap() < 10_000);
    let recorded = |o: &crate::timeline::Operation| {
        o.input_recorded == Some(true) && o.args["content"].is_string()
    };
    assert_eq!(
        e.detail(run)
            .operations
            .iter()
            .filter(|o| recorded(o))
            .count(),
        4
    );
}

/// 一种记录：内容放在 `at`，`keep` 是清理、删除之后都要在的，和原来一样。
struct Shape {
    kind: RecordType,
    body: Value,
    at: &'static [&'static str],
    keep: &'static [&'static str],
}

fn shapes() -> Vec<Shape> {
    use RecordType::*;
    let shape = |kind, body, at, keep| Shape {
        kind,
        body,
        at,
        keep,
    };
    let basis = json!({"kind": "user", "rule_id": 3, "text": "说明".repeat(30)});
    vec![
        shape(
            Event,
            json!({"type": "aa.done", "source": "aa/main", "depth": 1, "deliver_to": []}),
            &["/payload"],
            &["/type", "/source", "/depth", "/deliver_to"],
        ),
        shape(
            RunStart,
            json!({"app_id": "aa", "app_name": "甲", "app_version": 1, "kind": "run", "depth": 0}),
            &["/task", "/message"],
            &["/app_id", "/app_name", "/app_version", "/kind", "/depth"],
        ),
        shape(
            RunEnd,
            json!({"status": "failed", "stopped_by": "app"}),
            &["/logs", "/error", "/says"],
            &["/status", "/stopped_by"],
        ),
        shape(
            Event,
            json!({"type": "ui.action", "source": "ui/main", "target": "aa", "depth": 0,
                "deliver_to": [], "payload": {"app": "aa", "version": 1}}),
            &["/payload/values", "/payload/data", "/payload/label"],
            &["/type", "/source", "/target", "/depth", "/deliver_to"],
        ),
        shape(
            RunStart,
            json!({"app_id": "aa", "app_name": "甲", "app_version": 1, "kind": "action", "depth": 0, "action": {}}),
            &["/action/name", "/action/label"],
            &["/app_id", "/app_name", "/app_version", "/kind", "/depth"],
        ),
        shape(
            RunStart,
            json!({"app_id": "aa", "app_name": "甲", "app_version": 1, "kind": "enable", "depth": 0, "agreed": {}}),
            &["/agreed/permissions", "/agreed/risks"],
            &["/app_id", "/app_name", "/app_version", "/kind", "/depth"],
        ),
        shape(
            RunEnd,
            json!({"status": "succeeded", "stopped_by": "input"}),
            &["/input_error", "/logs"],
            &["/status", "/stopped_by"],
        ),
        shape(
            Request,
            json!({"app_id": "aa", "app_version": 1, "actor_id": "main", "capability": "fs.move"}),
            &["/args", "/reason"],
            &["/app_id", "/app_version", "/actor_id", "/capability"],
        ),
        shape(
            Ask,
            json!({"capability": "fs.move", "to": "router.example.com", "basis": basis}),
            &["/basis/detail", "/args"],
            &[
                "/capability",
                "/to",
                "/basis/kind",
                "/basis/rule_id",
                "/basis/text",
            ],
        ),
        shape(
            Decision,
            json!({"allowed": true, "basis": basis, "asked": [
                {"capability": "llm", "answer": "unsure", "model": "m1"},
                {"capability": "user", "answer": "allow", "model": null}]}),
            &["/basis/detail", "/asked/0/reason", "/asked/1/reason"],
            &[
                "/allowed",
                "/basis/kind",
                "/basis/rule_id",
                "/basis/text",
                "/asked/0/capability",
                "/asked/0/answer",
                "/asked/0/model",
                "/asked/1/capability",
                "/asked/1/answer",
            ],
        ),
        shape(
            Start,
            json!({"capability": "fs.move"}),
            &["/info"],
            &["/capability"],
        ),
        shape(
            Reply,
            json!({"preview": false, "reply": {"ok": {}}}),
            &["/reply/ok/x", "/reply/ok/y", "/undo"],
            &["/preview"],
        ),
        shape(
            Reply,
            json!({"preview": false, "reply": {"error": {"code": "failed"}}}),
            &["/reply/error/message", "/undo"],
            &["/preview", "/reply/error/code"],
        ),
        shape(
            Reconcile,
            json!({"status": "done", "note": "核对过", "reply": {"error": {"code": "failed"}}}),
            &["/reply/error/message", "/undo"],
            &["/status", "/note", "/reply/error/code"],
        ),
        // 试问答成的
        shape(
            Trial,
            json!({"config": "quick", "changed": true, "service": "路由", "ms": 5, "model": "m1",
                "input_tokens": 12, "output_tokens": 34, "cost": {"amount": 0.25, "unit": "USD"},
                "format": true, "with": {}}),
            &["/text", "/with/title", "/x"],
            &[
                "/service",
                "/ms",
                "/model",
                "/input_tokens",
                "/output_tokens",
                "/cost",
                "/format",
            ],
        ),
        // 没有答成的
        shape(
            Trial,
            json!({"config": "quick", "changed": false, "service": "路由", "ms": 5, "model": "m1",
                "cost": null, "format": false, "error": {"code": "failed"}, "with": {}}),
            &["/error/message", "/with/params"],
            &["/service", "/ms", "/model", "/format", "/error/code"],
        ),
        shape(
            Skip,
            json!({"app_id": "aa", "reason": "停用了"}),
            &["/x"],
            &["/app_id", "/reason"],
        ),
        shape(
            Pause,
            json!({"app_id": "aa", "reason": "太多次"}),
            &["/x"],
            &["/app_id", "/reason"],
        ),
        shape(
            Command,
            json!({"command": "install", "app": "aa", "version": 2, "package": {"id": "aa", "version": 2},
                "agent": {"allow_commands": true}, "what": {"many": {"app": "aa", "before": 5}}}),
            &["/package/files", "/agent/task", "/text"],
            &[
                "/command",
                "/app",
                "/version",
                "/package/id",
                "/package/version",
                "/agent/allow_commands",
                "/what/many/app",
                "/what/many/before",
            ],
        ),
        shape(
            Command,
            json!({"command": "explain", "app": "aa", "version": 2, "ask": {}}),
            &["/ask/question", "/to"],
            &["/command", "/app", "/version"],
        ),
        shape(
            Command,
            json!({"command": "delete_contents", "what": {"explanations": {"app": "aa", "version": 2}}}),
            &["/x"],
            &[
                "/command",
                "/what/explanations/app",
                "/what/explanations/version",
            ],
        ),
        // 发给模型的：以前的问答在 content 里
        shape(
            Explain,
            json!({"step": "send", "app": "aa", "version": 2, "from": 1, "to": "router.example.com",
                "bytes": 9000}),
            &["/content", "/instructions"],
            &["/step", "/app", "/version", "/from", "/to", "/bytes"],
        ),
        shape(
            Explain,
            json!({"step": "reply", "app": "aa", "version": 2, "model": "m1",
                "cost": {"amount": 0.5, "unit": "USD"}}),
            &["/output", "/error"],
            &["/step", "/app", "/version", "/model", "/cost"],
        ),
        shape(
            Command,
            json!({"command": "delete_contents", "what": {"look": 7}}),
            &["/x"],
            &["/command", "/what/look"],
        ),
        shape(
            Look,
            json!({"step": "reply", "to": "router.example.com", "bytes": 9, "model": "m1",
                "cost": {"amount": 0.5, "unit": "USD"}}),
            &["/output", "/error", "/content", "/instructions"],
            &["/step", "/to", "/bytes", "/model", "/cost"],
        ),
        shape(
            CommandResult,
            json!({"status": "failed"}),
            &["/error"],
            &["/status"],
        ),
        shape(
            Wish,
            json!({"wish": 7, "step": "reply", "model": "m1", "cost": {"amount": 0.5, "unit": "USD"},
                "run": 5, "with": ["error", "op:6"]}),
            &["/output", "/error", "/content"],
            &["/wish", "/step", "/model", "/cost", "/run", "/with"],
        ),
        shape(
            ContentPurged,
            json!({"note": "清理了", "count": 1, "bytes": 2}),
            &["/x"],
            &["/note", "/count", "/bytes"],
        ),
        shape(
            ContentsDeleted,
            json!({"what": {"run": 1}, "runs": 1, "requests": 2, "wishes": 0, "explanations": 1, "looks": 1, "records": 3, "bytes": 4, "skipped": 0}),
            &["/x"],
            &[
                "/what",
                "/runs",
                "/requests",
                "/wishes",
                "/explanations",
                "/looks",
                "/records",
                "/bytes",
                "/skipped",
            ],
        ),
        shape(
            HistoryDeleted,
            json!({"before": 1, "deleted": 2}),
            &["/x"],
            &["/before", "/deleted"],
        ),
    ]
}

/// 在 `at` 放上内容，再往里套 `depth` 层。
fn put(body: &mut Value, at: &str, content: Value, depth: usize) {
    let content = (0..depth).fold(content, |v, i| match i % 2 {
        0 => json!({"a/b~": v, "n": i}),
        _ => json!([v, i]),
    });
    let (up, key) = at.rsplit_once('/').unwrap();
    let up = body.pointer_mut(up).unwrap();
    up[key] = content;
}

/// 内容的大小在分开存的上限附近时，每种记录都一样：放回去和原来相同，清理后该留的还在，
/// 删除后一点内容也找不到。
#[test]
fn every_record_keeps_what_it_must_at_any_size() {
    let e = Env::new();
    let store = &e.sys().core().store;
    let llm = Shape {
        kind: RecordType::Reply,
        body: json!({"preview": false, "reply": {"ok": {"model": "m1", "input_tokens": 12,
            "output_tokens": 34, "cost": {"amount": 0.25, "unit": "USD"}}}}),
        at: &["/reply/ok/text", "/reply/ok/data", "/undo"],
        keep: &[
            "/preview",
            "/reply/ok/model",
            "/reply/ok/input_tokens",
            "/reply/ok/output_tokens",
            "/reply/ok/cost",
        ],
    };
    let list = Shape {
        kind: RecordType::Reply,
        body: json!({"preview": false, "reply": {"ok": {"count": 3, "bytes": 45}}}),
        at: &["/undo"],
        keep: &["/preview", "/reply/ok/count", "/reply/ok/bytes"],
    };
    let mut shapes = shapes();
    shapes.extend([llm, list]);
    let last = shapes.len() - 1;
    let mut want = BTreeMap::new();
    store
        .tx(|tx| {
            let add = |r: NewRecord| crate::ledger::append(tx, T0, r);
            let run = add(NewRecord::new(RecordType::RunStart, json!({"app_id": "x"})))?;
            let ask = |c: &str| {
                let body = json!({"app_id": "x", "capability": c, "args": {}});
                add(NewRecord::new(RecordType::Request, body).run(run))
            };
            let (other, asked, listed) = (ask("net.get")?, ask("llm.ask")?, ask("state.list")?);
            add(NewRecord::new(RecordType::RunEnd, json!({"status": "succeeded"})).run(run))?;
            // 一个大小：全部放在一处；分在几处；很多小的加起来
            for size in (3900..=4200).step_by(20).chain((4041..4100).step_by(4)) {
                for (i, s) in shapes.iter().enumerate() {
                    for (way, depth) in [(0, 0), (0, 1), (0, 4), (1, 0), (1, 2), (2, 0)] {
                        let mut body = s.body.clone();
                        let text = |n: usize| {
                            let mut t = MARK.repeat(n / MARK.len());
                            t += &"x".repeat(n % MARK.len());
                            t
                        };
                        match way {
                            0 => put(
                                &mut body,
                                s.at[(size / 4) % s.at.len()],
                                json!(text(size)),
                                depth,
                            ),
                            1 => {
                                for at in s.at {
                                    put(&mut body, at, json!(text(size / s.at.len())), depth);
                                }
                            }
                            _ => {
                                let many: Vec<_> = (0..size / 50).map(|_| text(47)).collect();
                                put(&mut body, s.at[0], json!(many), depth);
                            }
                        }
                        let mut r = NewRecord::new(s.kind, body.clone());
                        r.request_id = (s.kind == RecordType::Reply).then_some(match last - i {
                            0 => listed,
                            1 => asked,
                            _ => other,
                        });
                        let id = add(r)?;
                        if s.kind == RecordType::RunStart {
                            // 没结束的运行不能删
                            add(NewRecord::new(
                                RecordType::RunEnd,
                                json!({"status": "succeeded"}),
                            )
                            .run(id))?;
                        }
                        want.insert(id, (i, format!("{size} {way} {depth}"), body));
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    let all_records = || store.records("id > 0", []).unwrap();
    let check = |when: &str| {
        let mut seen = 0;
        for r in all_records() {
            let Some((i, how, body)) = want.get(&r.id) else {
                continue;
            };
            seen += 1;
            let s = &shapes[*i];
            for at in s.keep {
                assert_eq!(
                    r.body.pointer(at),
                    body.pointer(at),
                    "{when}：{:?} {how} {at}",
                    s.kind
                );
            }
        }
        assert_eq!(seen, want.len());
    };
    check("写入后");
    for r in all_records() {
        if let Some((i, how, body)) = want.get(&r.id) {
            assert_eq!(&store.resolve(&r, "").unwrap(), body, "{i} {how}");
            // 用户同意了什么，总是留在记录里，不会被清理
            if body["kind"] == "enable" {
                assert!(r.refs.is_empty(), "{i} {how}");
                continue;
            }
            // 每一块都不超过上限时，加上别的字段可以稍大一点
            assert!(r.body.to_string().len() < 5000, "{i} {how}：没有分开存");
            let big = how[..4].parse::<usize>().unwrap() > 4096 && how.contains(" 0 ");
            assert!(!big || !r.refs.is_empty(), "{i} {how}：没有分开存");
        }
    }
    assert!(store.purge(T0 + 10, T0 + 10, 0, i64::MAX).unwrap() > 50);
    check("清理后");
    let preview = e.run(Command::CheckDeleteContents { what: all() });
    let r = e.delete(all());
    assert_eq!(r.skipped_total, 0, "{r:?}");
    let Response::ContentsToDelete(p) = preview else {
        panic!()
    };
    assert_eq!(p.skipped_total, 0, "{p:?}");
    check("删除后");
    let left: std::collections::BTreeSet<String> = (all_records().iter())
        .filter(|r| r.body.to_string().contains(MARK))
        .map(|r| format!("{:?} {:?}", r.kind, want.get(&r.id).map(|w| &w.1)))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(e.left(MARK), Vec::<String>::new());
}

/// 账本不让改的记录说明是哪一条，别的照样删。
#[test]
fn one_bad_record_does_not_stop_the_rest() {
    let w = World::new();
    let store = &w.e.sys().core().store;
    let start = &w.e.records(RecordType::RunStart)[0];
    let sql = format!(
        "CREATE TRIGGER stuck BEFORE UPDATE ON records WHEN OLD.id = {}
         BEGIN SELECT RAISE(ABORT, '不行'); END",
        start.id
    );
    store.tx(|tx| tx.execute_batch(&sql)).unwrap();
    let Response::ContentsToDelete(p) = w.e.run(Command::CheckDeleteContents { what: all() })
    else {
        panic!()
    };
    let r = w.e.delete(all());
    for r in [&p, &r] {
        assert_eq!(r.skipped_total, 1, "{r:?}");
        assert!(
            r.skipped[0].summary.contains(&start.id.to_string()),
            "{r:?}"
        );
        assert!(r.records > 50, "{r:?}");
    }
    w.assert_only(&[]);
}

/// 卸载时选了内容也一起删：保存的数据、源码、计划、记录里的，都找不到。
#[test]
fn nothing_is_left_after_uninstalling_with_the_contents() {
    let w = World::new();
    let e = &w.e;
    let kept = json!([["state.set", {"key": mark("req-kept"), "value": big("req-kept")}, ""]]);
    w.todo(json!({"todo": kept}));
    e.trigger("aa");
    e.preview("aa");
    // 一步启用时同意的权限，记在账本里
    let view =
        "export async function view(): Promise<View> { return { type: 'text', text: '空的' }; }
        export async function act() {}";
    let site = format!("{}.example.com", mark("run-agreed"));
    let m = json!({"triggers": [], "ui": {"actor": "main"}, "permissions": {"net.get": [site]}});
    e.enable(package("oo", 1, m, view));
    let agreed = e.records(RecordType::RunStart).pop().unwrap().body["agreed"].to_string();
    assert!(agreed.contains(&site), "{agreed}");
    // 装好还没有启用，先选了启用后自动提交到哪里
    let site = format!("{}.example.com", mark("staged-site"));
    let m = json!({"triggers": [{"event": "timer", "every": "1h", "actor": "main"}], "permissions": {"net.send": [site]}});
    e.install(package("pp", 1, m, &actor("")));
    super::switches::choose(e, "pp", &format!("net.send:{site}"), Choice::Allow);
    let staged = e.sys().core().app("pp").unwrap().unwrap().pending.unwrap();
    assert_eq!(staged.sends[0].sites, [site]);
    let left = w.left();
    assert!(
        left.contains_key("req-kept")
            && left.contains_key("run-agreed")
            && left.contains_key("staged-site")
    );
    let Response::AppDataCleared(d) = e.run(Command::ClearAppData { app: "aa".into() }) else {
        panic!()
    };
    assert!(d.items > 0 && d.bytes > 4000);
    for a in e.sys().core().apps().unwrap() {
        super::uninstall::uninstall(e, &a.app, true);
    }
    // 装应用文件带来的，启用过和没有启用就放弃的，都一样
    for enabled in [true, false] {
        let mut m = json!({"id": "ff", "version": 1, "name": "ff", "ui": {"actor": "main"}});
        m["permissions"] = json!({"state": true});
        m["settings"] = json!({"s": {"title": "设置"}});
        let file = json!({"wishledger_app": 3, "kind": "backup", "exported_at": "2026-01-01T00:00:00Z",
            "about": [mark("file-about")], "manifest": m, "code": {"main": [view]},
            "settings": {"s": mark("file-setting"), mark("file-unknown"): "x"},
            "data": {mark("file-key"): big("file-data"), mark("file-removed"): mark("file-value")}});
        e.run(Command::ImportApp { file });
        let left = w.left();
        assert!(left.contains_key("file-data") && !left.contains_key("file-about"));
        if enabled {
            e.finish_pending("ff");
        }
        let c = Command::RemoveAppData {
            app: "ff".into(),
            keys: vec![mark("file-removed")],
        };
        e.run(c);
        let left = w.left();
        assert!(!left.contains_key("file-removed") && !left.contains_key("file-value"));
        super::uninstall::uninstall(e, "ff", true);
    }
    // agent 会话不是应用的，卸载不管
    w.e.delete(ContentScope::Many {
        app: Some("agent".into()),
        before: None,
    });
    w.assert_only(&["wish-", "look-", "cmd-"]);
}
