//! 接着说、排着的话、在旁边直接启用、比出改了什么、换回。

use super::*;
use crate::{
    command::{AppStatus, NextStep, RollbackCheck},
    tests::ui::{act_on, see},
    ui::diff::{How, LookChanges},
    wish::talk::Talk,
};

/// 记几条的小应用；`more` 是多出来的部件。
fn notes(permissions: Value, more: &str, examples: Value) -> Value {
    json!({
        "outcome": "app", "message": "改好了",
        "manifest": {"id": "notes", "name": "记几条", "triggers": [], "ui": {"actor": "main"},
            "permissions": permissions},
        "source": format!("export async function view(): Promise<View> {{
            const {{ items }} = await state.list({{}});
            return {{ type: 'column', children: [
              {{ type: 'text', text: `共 ${{items.length}} 条` }},
              {{ type: 'button', label: '加一条', action: {{ name: 'add' }} }}, {more} ] }}; }}
            export async function act(a: UiAction) {{ await state.set({{ key: 'a', value: 1 }}); }}"),
        "examples": examples,
    })
}

const SHOWN: &str = "一开始是空的";

fn plain(more: &str) -> Value {
    notes(json!({"state": true}), more, examples("共 0 条"))
}
fn examples(sees: &str) -> Value {
    json!([{"name": SHOWN, "steps": [{"shows": [sees]}]},
        {"name": "加一条", "steps": [{"act": {"name": "add"}, "shows": ["1 条"]}]}])
}
fn button(label: &str) -> String {
    format!("{{ type: 'button', label: '{label}', action: {{ name: 'x' }} }},")
}

impl Fake {
    fn talk(&self, c: Command) -> CommandResult<Talk> {
        self.e.sys().execute(c).map(|r| match r {
            Response::WishTalk(t) => *t,
            r => panic!("{r:?}"),
        })
    }
    fn see_talk(&self, wish: i64) -> Talk {
        self.talk(Command::WishTalk { wish }).unwrap()
    }
    fn next(&self, wish: i64, text: &str) -> CommandResult<Talk> {
        self.talk(Command::SayNext {
            wish,
            text: text.into(),
        })
    }
    /// 再说一句，等它做完。
    fn then(&self, wish: i64, text: &str) -> Talk {
        self.next(wish, text).unwrap();
        self.e.sys().wait_idle();
        self.see_talk(wish)
    }
    /// 做好并启用第一个版本。
    fn first(&self, output: Value) -> i64 {
        self.says(1, output);
        let w = self.wish("记几条", None);
        assert_eq!(w.status, WishStatus::Installed, "{w:?}");
        self.e.finish_pending("notes");
        w.id
    }
    /// 每次回答都等到有 `go` 才给。
    fn wait_for_go(&self) {
        self.command(
            r#"cd "$0"; n=$(($(cat n 2>/dev/null) + 1)); echo $n > n; cat > prompt$n;
            while [ ! -e go ]; do sleep 0.02; done; cat $n"#,
        );
        self.accept();
    }
    fn go(&self) {
        fs::write(self.dir.join("go"), "").unwrap();
        self.e.sys().wait_idle();
    }
    fn changes(&self, from: u32, to: u32) -> LookChanges {
        let app = "notes".into();
        match self.e.run(Command::LookChanges { app, from, to }) {
            Response::LookChanges(c) => *c,
            r => panic!("{r:?}"),
        }
    }
    fn check_back(&self, version: u32) -> RollbackCheck {
        let app = "notes".into();
        match self.e.run(Command::CheckRollback { app, version }) {
            Response::RollbackCheck(c) => c,
            r => panic!("{r:?}"),
        }
    }
    fn back(&self, version: u32) {
        let app = "notes".into();
        self.e.run(Command::Rollback { app, version });
    }
    fn waiting_rows(&self) -> i64 {
        let store = &self.e.sys().core().store;
        store
            .tx(|tx| tx.query_row("SELECT COUNT(*) FROM wish_waiting", [], |r| r.get(0)))
            .unwrap()
    }
}

fn texts(t: &Talk) -> Vec<&str> {
    t.waiting.iter().map(|w| &*w.text).collect()
}

#[test]
fn saying_more_makes_one_version_after_another() {
    let f = Fake::new(false);
    let id = f.first(plain(""));
    let t = f.see_talk(id);
    assert_eq!(
        (t.app.as_deref(), t.active, t.pending),
        (Some("notes"), Some(1), None)
    );
    assert_eq!((t.enable, t.look_first), (None, None));

    f.says(2, plain(&button("清空")));
    let t = f.then(id, "能清空");
    assert_eq!(t.wishes.len(), 2);
    let new = t.wishes[1].clone();
    assert_eq!(new.base.as_ref().unwrap().version, 1);
    assert_eq!((t.active, t.pending), (Some(1), Some(2)));
    assert!((t.costs[0].amount - 0.2).abs() < 1e-9);
    // 从哪一次看都是同一串
    assert_eq!(f.see_talk(new.id), t);

    // 没有启用也能接着说，照待启用的改
    f.says(3, plain(&(button("清空") + &button("导出"))));
    let t = f.then(new.id, "能导出");
    assert_eq!(t.wishes[2].base.as_ref().unwrap().version, 2);
    assert_eq!((t.active, t.pending), (Some(1), Some(3)));
    assert!(f.prompt(3).contains("清空"));
    // 做出来的只是待启用的：用着的没有变
    assert_eq!(f.e.app("notes").active.unwrap().version, 1);
    assert!(!format!("{:?}", see(&f.e, "notes").unwrap().view).contains("导出"));

    // 系统比出来的，和模型怎么说无关
    let c = f.changes(1, 3);
    let seen: Vec<_> = c
        .places
        .iter()
        .map(|p| (p.how, p.name.as_deref().unwrap()))
        .collect();
    assert_eq!(seen, [(How::New, "清空"), (How::New, "导出")]);
    assert_eq!(c.places[0].at.as_deref(), Some("/children/2"));
    assert!(!c.same && c.others.is_empty() && c.old_examples.is_empty());
    assert!(f.changes(1, 1).same);
    // 只读：什么也没有记
    let before = f.e.sys().last_record().unwrap();
    f.changes(2, 3);
    f.see_talk(id);
    assert_eq!(f.e.sys().last_record().unwrap(), before);

    // 核心说可以，才能在旁边启用；走的还是原来的那条命令
    let done = f.e.agree("notes", &t.enable.unwrap()).unwrap();
    assert!(done.enabled);
    assert_eq!(f.see_talk(id).active, Some(3));
}

/// 不满足任何一条，都要到启用页去。
#[test]
fn only_a_version_with_nothing_new_to_agree_to_is_enabled_beside() {
    let why = |f: &Fake, id: i64| {
        let t = f.see_talk(id);
        assert_eq!(t.enable, None);
        t.look_first.unwrap()
    };
    // 第一次启用
    let f = Fake::new(false);
    f.says(1, plain(""));
    let id = f.wish("记几条", None).id;
    assert!(why(&f, id).contains("第一次启用"));
    assert!(f.see_talk(id).asks_more.is_empty());
    f.e.finish_pending("notes");
    // 多要权限
    let more = json!({"state": true, "notify": true});
    f.says(2, notes(more, "", examples("共 0 条")));
    f.then(id, "提醒我");
    assert!(why(&f, id).contains("权限和正在用的版本不一样"));
    // 接着又改了一次别的：和正在用的比，还是多了
    let more = json!({"state": true, "notify": true});
    f.says(3, notes(more, &button("清空"), examples("共 0 条")));
    f.then(id, "能清空");
    assert!(why(&f, id).contains("权限和正在用的版本不一样"));
    assert!(
        f.changes(1, 3)
            .others
            .iter()
            .any(|x| x.contains("新增 notify"))
    );
    assert_eq!(f.see_talk(id).asks_more, ["发通知"]);
    f.e.finish_pending("notes");
    // 少了权限也要看
    f.says(4, plain(""));
    f.then(id, "不要提醒了");
    assert!(f.see_talk(id).asks_more.is_empty());
    assert!(why(&f, id).contains("权限和正在用的版本不一样"));
    f.e.finish_pending("notes");
    // 改了旧例子；再改一次时最近那次许愿没有动它，也要说
    let new = |sees: &str| {
        let mut v = plain("");
        v["source"] = json!(v["source"].as_str().unwrap().replace("共 $", "有 $"));
        v["examples"] = examples(sees);
        v
    };
    f.says(5, new("有 0 条"));
    f.then(id, "换个说法");
    assert!(why(&f, id).contains("旧例子"));
    f.says(6, new("有 0 条"));
    let t = f.then(id, "再来一次");
    let last = t.wishes.last().unwrap().result.clone().unwrap();
    assert!(last.example_changes.is_empty(), "{last:?}");
    assert!(why(&f, id).contains("旧例子"));
    assert_eq!(f.changes(4, 6).old_examples, [SHOWN]);
    f.e.finish_pending("notes");
    // 停用着
    f.says(7, new("有 0 条"));
    f.then(id, "再来");
    assert!(f.see_talk(id).enable.is_some());
    f.e.run(Command::Disable {
        app: "notes".into(),
    });
    assert!(why(&f, id).contains("没有启用"));
}

/// 会自己运行的：不在旁边启用；待启用的照样画出来比，多要的权限另外列出。
#[test]
fn apps_that_run_on_their_own_are_seen_but_not_enabled_beside() {
    let f = Fake::new(false);
    let timed = |more: &str| {
        let mut v = plain(more);
        v["manifest"]["triggers"] = json!([{"event": "timer", "every": "1h", "actor": "main"}]);
        let s = v["source"].as_str().unwrap().to_string();
        v["source"] = json!(s + "\n" + &actor(""));
        v
    };
    let id = f.first(timed(""));
    f.says(2, timed(&button("清空")));
    let t = f.then(id, "能清空");
    assert_eq!(t.enable, None);
    assert!(t.look_first.unwrap().contains("预演"));
    // 权限没有变，不用再确认，画得出来
    assert_eq!(f.changes(1, 2).places.len(), 1);
    // 多要了权限：没有确认也看得到样子，权限照样写明
    let mut more = timed(&button("清空"));
    more["manifest"]["permissions"]["notify"] = json!(true);
    f.says(3, more);
    f.then(id, "提醒我");
    let c = f.changes(1, 3);
    assert!(c.places.len() == 1 && !c.same);
    assert_eq!(c.not_drawn, None);
    assert!(c.others.iter().any(|x| x.contains("notify")));
    // 没有在用的旧版本也不画
    assert!(f.changes(2, 3).not_drawn.is_some());
}

#[test]
fn words_said_while_it_writes_wait_their_turn() {
    let f = Fake::new(false);
    let id = f.first(plain(""));
    f.wait_for_go();
    f.says(2, plain(&button("甲")));
    f.says(3, plain(&(button("甲") + &button("乙"))));
    f.says(4, plain(&(button("甲") + &button("乙") + &button("丙"))));
    f.next(id, "加甲").unwrap();
    assert!(f.next(id, " ").unwrap_err().message.contains("写明"));
    f.next(id, "加乙").unwrap();
    f.next(id, "不要的").unwrap();
    let t = f.next(id, "加丙").unwrap();
    assert_eq!(texts(&t), ["加乙", "不要的", "加丙"]);
    let gone = Command::UnsayNext {
        wish: id,
        said: t.waiting[1].id,
    };
    assert_eq!(texts(&f.talk(gone.clone()).unwrap()), ["加乙", "加丙"]);
    assert!(f.talk(gone).unwrap_err().message.contains("撤回"));
    f.next(id, "一").unwrap();
    f.next(id, "二").unwrap();
    let t = f.next(id, "三").unwrap();
    assert!(f.next(id, "四").unwrap_err().message.contains("排着"));
    for w in &t.waiting[2..] {
        let said = w.id;
        f.talk(Command::UnsayNext { wish: id, said }).unwrap();
    }
    f.go();
    let t = f.see_talk(id);
    assert!(t.waiting.is_empty());
    assert_eq!(f.waiting_rows(), 0);
    let bases: Vec<_> = t.wishes[1..]
        .iter()
        .map(|w| w.base.clone().unwrap().version)
        .collect();
    assert_eq!(bases, [1, 2, 3]);
    assert_eq!((t.active, t.pending), (Some(1), Some(4)));
    assert_eq!(f.calls(), 4);
}

/// 新做一个的时候也能先说：做好了再对它改。
#[test]
fn words_can_wait_for_an_app_that_is_not_made_yet() {
    let f = Fake::new(false);
    f.wait_for_go();
    f.says(1, plain(""));
    f.says(2, plain(&button("甲")));
    let id = f.start("记几条", None);
    f.next(id, "加甲").unwrap();
    f.go();
    let t = f.see_talk(id);
    assert_eq!((t.active, t.pending, t.wishes.len()), (None, Some(2), 2));
    assert_eq!(f.e.app("notes").status, AppStatus::NotEnabledYet);
}

/// 没有做好就停住，不拿排着的话去花钱；用户说接着做才做。
#[test]
fn waiting_words_stop_when_the_one_before_is_not_done() {
    let f = Fake::new(false);
    let id = f.first(plain(""));
    f.wait_for_go();
    f.says(2, json!({"outcome": "question", "message": "哪一种？"}));
    f.next(id, "加甲").unwrap();
    f.next(id, "加乙").unwrap();
    f.go();
    let t = f.see_talk(id);
    assert_eq!(t.wishes[1].status, WishStatus::Question);
    assert_eq!(texts(&t), ["加乙"]);
    assert_eq!(f.calls(), 2);
    for text in ["", "加丙"] {
        assert!(f.next(id, text).unwrap_err().message.contains("先回答"));
    }
    // 回答以后做好了，接着做排着的
    f.says(3, plain(&button("甲")));
    f.says(4, plain(&(button("甲") + &button("乙"))));
    let w = f.reply(t.wishes[1].id, "第一种");
    assert_eq!(w.status, WishStatus::Installed);
    let t = f.see_talk(id);
    assert_eq!((t.wishes.len(), t.pending), (3, Some(3)));

    // 取消了：排着的还在，不要那一次也能接着做
    fs::remove_file(f.dir.join("go")).unwrap();
    let on = f.next(id, "加丙").unwrap().wishes[3].id;
    f.next(id, "加丁").unwrap();
    f.e.run(Command::CancelWish { wish: on });
    f.e.sys().wait_idle();
    assert_eq!(texts(&f.see_talk(id)), ["加丁"]);
    let n = f.calls() + 1;
    f.says(n, plain(&button("丁")));
    fs::write(f.dir.join("go"), "").unwrap();
    let t = f.then(id, "");
    assert!(t.waiting.is_empty());
    assert_eq!(t.wishes.last().unwrap().status, WishStatus::Installed);
}

#[test]
fn going_back_to_a_version_never_enabled_asks_like_a_new_one() {
    let f = Fake::new(false);
    f.says(1, plain(""));
    let id = f.wish("记几条", None).id;
    f.says(2, plain(&button("甲")));
    f.then(id, "加甲");
    let c = f.check_back(1);
    assert!(!c.at_once && c.why.unwrap().contains("没有启用过"));
    let same = Command::Rollback {
        app: "notes".into(),
        version: 2,
    };
    assert!(f.e.fail(same).message.contains("待启用的就是"));
    let seen = f.e.permissions("notes").one_step.unwrap();
    f.back(1);
    let a = f.e.app("notes");
    assert_eq!((a.active, a.pending.unwrap().version), (None, 1));
    assert_eq!(a.next_step, Some(NextStep::AgreeAndEnable));
    assert!(!f.e.sys().core().is_enabled("notes"));
    // 看过的是另一版，不算
    assert!(f.e.agree("notes", &seen).is_err());
    f.e.finish_pending("notes");

    // 启用着的时候，换回做好了但没启用过的，也一样
    f.back(2);
    let a = f.e.app("notes");
    assert_eq!(
        (a.active.unwrap().version, a.pending.unwrap().version),
        (1, 2)
    );
    // 就算是这一串做的、权限没变，也按启用页的来：待启用的不是刚做好的那版时
    f.says(3, plain(&button("乙")));
    f.then(id, "改成乙");
    f.back(2);
    assert_eq!(f.see_talk(id).enable, None);
    // 接着说，照换回的那版改
    f.says(4, plain(&button("丙")));
    let t = f.then(id, "再来");
    assert_eq!(t.wishes.last().unwrap().base.as_ref().unwrap().version, 2);
    assert_eq!(t.pending, Some(4));
}

#[test]
fn going_back_to_a_used_version_leaves_the_data_alone() {
    let f = Fake::new(false);
    let id = f.first(plain(""));
    f.says(2, plain(&button("甲")));
    f.then(id, "加甲");
    f.e.finish_pending("notes");
    act_on(&f.e, "notes", 2, "add", Value::Null, json!({})).unwrap();
    let c = f.check_back(1);
    assert_eq!((c.at_once, c.data, c.newer, c.why), (true, 1, 1, None));
    f.back(1);
    let a = f.e.app("notes");
    assert_eq!((a.active.unwrap().version, a.pending), (1, None));
    assert!(see(&f.e, "notes").unwrap().view.text().contains("共 1 条"));
    let gone = Command::CheckRollback {
        app: "notes".into(),
        version: 9,
    };
    assert_eq!(f.e.fail(gone).code, CommandErrorCode::NotFound);
}

/// 会自己运行的，换回没启用过的版本要重新确认权限、预演。
#[test]
fn going_back_does_not_skip_the_steps_of_an_app_that_runs_alone() {
    let f = Fake::new(false);
    f.says(1, water(GOOD));
    let id = f.wish("提醒喝水", None).id;
    f.says(2, water(GOOD));
    f.then(id, "再写一次");
    f.e.confirm_permissions("drink-water");
    f.e.run(Command::Rollback {
        app: "drink-water".into(),
        version: 1,
    });
    let a = f.e.app("drink-water");
    assert_eq!(a.next_step, Some(NextStep::ConfirmPermissions));
    assert_eq!(a.status, AppStatus::NotEnabledYet);
}

#[test]
fn waiting_words_go_with_the_contents_and_the_app() {
    let f = Fake::new(false);
    let id = f.first(plain(""));
    f.wait_for_go();
    f.says(2, json!({"outcome": "question", "message": "？"}));
    let asked = f.next(id, "加甲").unwrap().wishes[1].id;
    f.next(asked, "秘密的话").unwrap();
    f.go();
    let said = |f: &Fake| {
        (f.e.records(RecordType::Command).iter())
            .filter(|r| r.body.to_string().contains("秘密的话"))
            .count()
    };
    assert_eq!((said(&f), f.waiting_rows()), (1, 1));
    // 删别的那次，动不到它
    let delete = |wish| Command::DeleteContents {
        what: crate::contents::ContentScope::Wish(wish),
    };
    f.e.run(delete(id));
    assert_eq!((said(&f), f.waiting_rows()), (1, 1));
    f.e.run(delete(asked));
    assert_eq!((said(&f), f.waiting_rows()), (0, 0));
    // 内容删了也能接着说；已经做成许愿的话，跟着自己那次删
    f.says(3, plain(&button("甲")));
    let t = f.then(id, "秘密的话");
    let last = t.wishes.last().unwrap();
    assert_eq!(last.status, WishStatus::Installed, "{last:?}");
    assert_eq!(said(&f), 1);
    f.e.run(delete(last.id));
    assert_eq!(said(&f), 0);
    // 卸载：排着的不会再做
    f.says(4, json!({"outcome": "question", "message": "？"}));
    fs::remove_file(f.dir.join("go")).unwrap();
    f.next(id, "加乙").unwrap();
    f.next(id, "加丙").unwrap();
    f.go();
    assert_eq!(f.waiting_rows(), 1);
    crate::tests::uninstall::uninstall(&f.e, "notes", false);
    assert_eq!(f.waiting_rows(), 0);
    assert!(f.next(id, "").unwrap_err().message.contains("卸载"));
    assert_eq!(f.see_talk(id).active, None);
}
