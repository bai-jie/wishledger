//! 可选权限（清单的 `optional`）：只在用户操作时能要、能用，别的时候一律当作没有给。

use super::{models::Fake, switches::choose, ui::act, uninstall::uninstall, *};
use crate::{
    approver::{ASK_USER, Choice},
    asking::PendingApproval,
    auto_allowed::{AgreedHow, AutoWhat, Really},
    failure::Place,
    optional::{OptionalAnswer, OptionalChoice, OptionalNow},
    sends::Always,
    timeline::Operation,
};

pub(super) const LIST: &str = "fs.list:~/Downloads";
pub(super) const SEND: &str = "net.send:a.example.com";
/// 应用能看到的全部：没有给、不给、不是用户操作，都是同一句。
pub(super) const NO: &str = "denied: 没有得到允许：fs.list";

const TELL: &str = "const tell = async (f: () => Promise<any>): Promise<string> => {
    try { const r = await f(); return r.result ? `${r.result} ${r.status}` : 'ok'; }
    catch (e: any) { return `${e.code}: ${e.message}`; } };";

/// 按名字做一件事，返回得到了什么。
const DO: &str = "const one = (what: string): Promise<string> => tell(() => {
    if (what === 'list') return fs.list({ dir: '~/Downloads' });
    if (what === 'gone') return fs.list({ dir: '~/Downloads/没有这个' });
    if (what === 'read') return fs.read({ path: '~/Downloads/a' });
    if (what === 'other') return request('other.look@1' as any, { n: 1 });
    return net.send({ url: 'http://a.example.com/hook', method: 'POST', json: { what } });
  });
  const all = async (whats: string) => {
    const out: string[] = [];
    for (const w of whats.split(' ')) out.push(await one(w));
    return out.join('|');
  };";

pub(super) fn code() -> String {
    format!(
        "{TELL}\n{DO}
        export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act(a: UiAction) {{ return await all(a.name); }}
        export default async function main(m: Message) {{
          if ((m as any).source !== 'manual/quiet') return await all('list');
        }}"
    )
}

/// 两个功能：看下载文件夹，和提交到网站。`more` 盖住清单里的。
pub(super) fn app(version: u32, more: Value) -> Package {
    let mut m = json!({
        "ui": {"actor": "main"},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"fs.list": ["~/Downloads"], "net.send": ["a.example.com"], "state": true},
        "optional": {
            "look": {"title": "看下载的文件", "permissions": [LIST]},
            "post": {"title": "记到网站", "permissions": [SEND]},
        },
    });
    for (k, v) in more.as_object().unwrap() {
        m[k] = v.clone();
    }
    package("opt", version, m, &format!("/* {version} */ {}", code()))
}

pub(super) fn env(s: Option<&Site>, f: impl FnOnce(&mut SystemOptions)) -> Env {
    Env::with(|o| {
        can_answer(o);
        o.limits.run_time = Duration::from_secs(20);
        o.limits.failures_to_notify = 1;
        o.net.test_server = s.map(|s| s.addr);
        f(o);
    })
}

fn ready() -> Env {
    let e = env(None, |_| {});
    e.enable(app(1, json!({})));
    e
}

pub(super) fn tap(name: &str) -> Command {
    tap_on("opt", 1, name)
}

pub(super) fn tap_on(app: &str, version: u32, name: &str) -> Command {
    Command::AppAct {
        picked: Default::default(),
        app: app.into(),
        version,
        action: name.into(),
        data: Value::Null,
        values: Default::default(),
        label: name.into(),
        tap: Some("t-1".into()),
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Say {
    Give,
    Refuse,
    Once,
    No,
}
use Say::*;

pub(super) fn reply(p: &PendingApproval, say: Say) -> Command {
    let mut c = answer(p, matches!(say, Give | Once));
    if let Command::Answer { optional, .. } = &mut c {
        *optional = match say {
            Give => Some(OptionalAnswer::Give),
            Refuse => Some(OptionalAnswer::Refuse),
            _ => None,
        };
    }
    c
}

/// 做一件会问的事，依次这样答复；返回结果和问了哪些。多问的拒绝。
pub(super) fn during(e: &Env, c: Command, says_: &[Say]) -> (RunDetail, Vec<PendingApproval>) {
    std::thread::scope(|s| {
        let t = s.spawn(|| match e.run(c) {
            Response::Triggered(d) => *d,
            r => panic!("{r:?}"),
        });
        let mut seen: Vec<PendingApproval> = vec![];
        while !t.is_finished() {
            for p in pending(e) {
                if seen.iter().all(|x| x.id != p.id) {
                    e.run(reply(&p, says_.get(seen.len()).copied().unwrap_or(No)));
                    seen.push(p);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (t.join().unwrap(), seen)
    })
}

/// 点一下，得到什么，问了几次。
pub(super) fn click(e: &Env, name: &str, answers: &[Say]) -> (String, usize) {
    let (d, asked) = during(e, tap(name), answers);
    (says(&d).to_string(), asked.len())
}

pub(super) fn got(text: &str, asked: usize) -> (String, usize) {
    (text.into(), asked)
}

pub(super) fn group(e: &Env, name: &str) -> OptionalNow {
    let all = e.permissions("opt").optional;
    all.into_iter().find(|g| g.name == name).unwrap()
}

pub(super) fn set(e: &Env, name: &str, refuse: bool) {
    e.run(Command::SetOptional {
        app: "opt".into(),
        name: name.into(),
        refuse,
    });
}

fn listed(d: &RunDetail) -> &Operation {
    let o = d.operations.iter().find(|o| o.capability == "fs.list");
    o.unwrap_or_else(|| panic!("{d:#?}"))
}

#[test]
fn asks_when_used_and_remembers() {
    let s = site();
    let e = env(Some(&s), |_| {});
    e.enable(app(1, json!({})));
    let r = e.permissions("opt");
    assert_eq!(r.optional.len(), 2);
    assert_eq!(group(&e, "look").choice, None, "启用不等于给");
    let i = r.items.iter().find(|i| i.key == LIST).unwrap();
    assert_eq!(i.optional.as_deref(), Some("look"));

    let (d, asked) = during(&e, tap("list"), &[Give]);
    assert_eq!((says(&d), asked.len()), ("ok", 1));
    let p = &asked[0];
    let o = p.optional.as_ref().unwrap();
    assert_eq!(
        (o.name.as_str(), o.title.as_str()),
        ("look", "看下载的文件")
    );
    assert_eq!(o.items.len(), 1, "只有这一组");
    assert_eq!(o.items[0].key, LIST);
    assert_eq!(p.tap.as_deref(), Some("t-1"), "弹在点的那一页");
    assert!(p.whole_run.is_none() && p.send.is_none());
    assert_eq!(group(&e, "look").choice, Some(OptionalChoice::Given));
    assert!(group(&e, "look").since.is_some());

    // 给过了就不再问；没给的那一组还是要问
    assert_eq!(click(&e, "list list", &[]), got("ok|ok", 0));
    assert_eq!(group(&e, "post").choice, None, "一次只给那一组");
    let (_, asked) = during(&e, tap("post"), &[No]);
    assert_eq!(asked[0].optional.as_ref().unwrap().name, "post");
}

/// 没有写进清单的不能要，写在清单里但没写进 optional 的照旧。
#[test]
fn only_what_is_declared_can_be_asked_for() {
    let e = ready();
    let (said, asked) = click(&e, "read", &[Give]);
    assert!(said.starts_with("denied"), "{said}");
    assert_eq!(asked, 0);

    let bad = |more: Value, want: &str| {
        let r = e.fail(Command::Install {
            package: Box::new(app(2, more)),
        });
        assert!(r.message.contains(want), "{want}：{}", r.message);
    };
    let of =
        |permissions: Value| json!({"optional": {"x": {"title": "x", "permissions": permissions}}});
    bad(of(json!(["fs.read:~/Downloads"])), "没有这一条权限");
    bad(of(json!(["fs.list:~/Documents"])), "没有这一条权限");
    bad(of(json!([])), "没有写 permissions");
    bad(of(json!(["state"])), "不能写进 optional");
    bad(of(json!([LIST, LIST])), "只能属于一组");
    bad(
        json!({"optional": {"x": {"title": " ", "permissions": [LIST]}}}),
        "title",
    );
    let twice = json!({"a": {"title": "a", "permissions": [LIST]}, "b": {"title": "b", "permissions": [LIST]}});
    bad(json!({"optional": twice}), "只能属于一组");
    bad(json!({"ui": null}), "ui");
    let watching = json!([{"event": "fs.added", "folder": "~/Downloads", "actor": "main"}]);
    bad(json!({"triggers": watching}), "fs.added");
}

/// 定时（手动触发走的是同一条路）、有新文件：不弹，算没有得到允许；给过也一样。不算应用出错。
#[test]
fn it_is_never_open_in_the_background() {
    let e = ready();
    let ran = |e: &Env| {
        let all = e.records(RecordType::RunEnd);
        all.iter()
            .filter(|r| r.body.to_string().contains(NO))
            .count()
    };
    let other = json!({
        "permissions": {"fs.list": ["~/Downloads", "~/Documents"], "net.send": ["a.example.com"]},
        "triggers": [{"event": "fs.added", "folder": "~/Documents", "actor": "main"}],
    });
    let background = |given: bool| {
        let d = e.trigger("opt");
        assert_eq!(says(&d), NO, "给过：{given}");
        assert!(pending(&e).is_empty());
        let basis = listed(&d).basis.clone().unwrap();
        assert!(basis.contains("只在你操作时能用"), "{basis}");
        assert!(group(&e, "look").missed.is_some(), "记下来给用户看");
    };
    background(false);
    assert_eq!(click(&e, "list", &[Give]), got("ok", 1));
    background(true);
    let before = ran(&e);
    e.clock.fetch_add(3_700_000, Ordering::SeqCst);
    e.sys().tick().unwrap();
    e.sys().wait_idle();
    assert_eq!(ran(&e), before + 1, "定时来的");

    // 有新文件
    e.enable(app(2, other));
    let docs = e.dl("").parent().unwrap().join("Documents");
    fs::create_dir_all(&docs).unwrap();
    let pass = |ms: i64| {
        e.clock.fetch_add(ms, Ordering::SeqCst);
        e.sys().watch_files().unwrap();
        e.sys().wait_idle();
    };
    pass(61_000);
    pass(61_000);
    let before = ran(&e);
    fs::write(docs.join("new"), "x").unwrap();
    for _ in 0..3 {
        pass(61_000);
    }
    assert!(pending(&e).is_empty());
    assert_eq!(ran(&e), before + 1);
    assert_eq!(e.app("opt").failures, 0);
    // 只有点的那一次通知过要批准
    assert_eq!(e.note_titles().len(), 1, "{:?}", e.note_titles());
}

/// 因为没有给而失败，不算应用出错，不提议改代码；别的错照样算。
#[test]
fn lacking_it_is_not_the_apps_failure() {
    let e = env(None, |_| {});
    let mut p = app(1, json!({}));
    let main =
        "if ((m as any).source === 'manual/main') { await fs.list({ dir: '~/Downloads' }); } }";
    let source = format!(
        "export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act() {{ await fs.list({{ dir: '~/Downloads' }}); }}
        export default async function main(m: Message) {{ {main}"
    );
    p = package(
        "opt",
        1,
        serde_json::to_value(&p.manifest).unwrap(),
        &source,
    );
    e.enable(p);
    let d = e.trigger("opt");
    assert!(d.entry.error.as_deref().unwrap().contains("没有得到允许"));
    let f = d.failure.unwrap();
    assert!(!f.code, "{f:?}");
    assert!(f.reason.contains("只在你操作时能用"), "{f:?}");
    assert_eq!(f.go, Some(Place::Permissions("opt".into())));
    assert_eq!(e.app("opt").failures, 0);
    assert!(e.note_titles().is_empty(), "{:?}", e.note_titles());

    let (d, _) = during(&e, tap("x"), &[Refuse]);
    let f = d.failure.unwrap();
    assert!(!f.code && f.reason.contains("没有给它"), "{f:?}");
    assert_eq!(f.go, Some(Place::Permissions("opt".into())));
    set(&e, "look", false);
    let (d, _) = during(&e, tap("x"), &[No]);
    let f = d.failure.unwrap();
    assert!(!f.code && f.reason.contains("你拒绝了"), "{f:?}");
}

/// 别的应用请求引起的：用户点的是那个应用，不是这个。
#[test]
fn another_app_cannot_bring_it_up() {
    let e = env(None, |_| {});
    let mut p = provider(
        "other",
        "other.look",
        json!({"fs.list": ["~/Downloads"]}),
        "",
    );
    p = {
        let mut m = serde_json::to_value(&p.manifest).unwrap();
        m["ui"] = json!({"actor": "main"});
        m["optional"] = json!({"look": {"title": "看文件", "permissions": [LIST]}});
        let source = format!(
            "{TELL}
            export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
            export async function act() {{ return await tell(() => fs.list({{ dir: '~/Downloads' }})); }}
            export default async function main(m: Message) {{
              return {{ n: 1, said: await tell(() => fs.list({{ dir: '~/Downloads' }})) }}; }}"
        );
        package("other", 1, m, &source)
    };
    e.enable(p);
    let mut m =
        json!({"permissions": {"other.look": true}, "ui": {"actor": "main"}, "triggers": []});
    m["optional"] = json!({});
    let source = "export async function view(): Promise<View> { return { type: 'text', text: 'x' }; }
        export async function act() { return (await request('other.look@1' as any, { n: 1 }) as any).said; }";
    e.enable(package("user", 1, m, source));
    select(&e, "other.look@1", "other");
    let go = || during(&e, tap_on("user", 1, "go"), &[Give]);
    let (d, asked) = go();
    assert_eq!((says(&d), asked.len()), (NO, 0));
    // 在它自己的界面里给过也不行
    let (d, asked) = during(&e, tap_on("other", 1, "go"), &[Give]);
    assert_eq!((says(&d), asked.len()), ("ok", 1));
    let (d, asked) = go();
    assert_eq!((says(&d), asked.len()), (NO, 0));
}

/// 不是从界面里点的（没有带那一下的名字）也不弹。
#[test]
fn only_a_tap_counts() {
    let e = ready();
    let d = act(&e, "opt", "list", Value::Null, json!({})).unwrap();
    assert_eq!(says(&d), NO);
    assert!(pending(&e).is_empty());
}

/// “不给”记下来，不再弹；应用看不出是哪一种没有得到。
#[test]
fn refusing_is_remembered_and_looks_the_same() {
    let e = ready();
    assert_eq!(
        click(&e, "list list", &[Refuse]),
        got(&format!("{NO}|{NO}"), 1)
    );
    assert_eq!(group(&e, "look").choice, Some(OptionalChoice::Refused));
    assert_eq!(click(&e, "list", &[Give]), got(NO, 0));
    // 只拒绝这一次的，下次还问，说法一样
    set(&e, "look", false);
    assert_eq!(group(&e, "look").choice, None);
    assert_eq!(click(&e, "list", &[No]), got(NO, 1));
    assert_eq!(click(&e, "list", &[Once]), got("ok", 1));
    // 设置里、界面里都没有给没给
    set(&e, "look", true);
    assert_eq!(click(&e, "list", &[Give]), got(NO, 0));
}

/// 关掉卡就是没有答复：什么也没有记，下次还问；不留着等之后批准重新运行。
#[test]
fn no_answer_is_not_a_choice() {
    let e = env(None, |o| {
        o.limits.ask_user_time = Duration::from_millis(300)
    });
    e.enable(app(1, json!({})));
    let d = match e.run(tap("list")) {
        Response::Triggered(d) => *d,
        r => panic!("{r:?}"),
    };
    assert_eq!(says(&d), NO);
    assert_eq!(group(&e, "look").choice, None);
    assert!(super::unanswered::list(&e).is_empty());
    assert!(e.note_titles().iter().all(|t| !t.contains("没等到")));
}

/// “只这一次”管这次操作里的这一组。
#[test]
fn once_lasts_for_this_action() {
    let e = ready();
    assert_eq!(click(&e, "list list", &[Once]), got("ok|ok", 1));
    assert_eq!(group(&e, "look").choice, None);
    assert_eq!(click(&e, "list", &[Once]), got("ok", 1), "下次再问");
}

/// 在权限里收回马上生效，正在等批准的也作废。
#[test]
fn taking_it_back_works_at_once() {
    let s = site();
    s.pages.lock().unwrap().insert("/hook".into(), ok());
    let e = env(Some(&s), |_| {});
    e.enable(app(1, json!({})));
    assert_eq!(click(&e, "post", &[Give]), got("sent 200", 1));
    std::thread::scope(|t| {
        let t = t.spawn(|| e.run(tap("post")));
        let p = wait_pending(&e);
        assert!(p.optional.is_none(), "权限已经给了，只问这一份内容");
        set(&e, "post", true);
        // 也许已经不等了；还在等的，批准不生效
        let _ = e.sys().execute(answer(&p, true));
        let Response::Triggered(d) = t.join().unwrap() else {
            panic!()
        };
        assert!(says(&d).starts_with("denied"), "{}", says(&d));
    });
    assert_eq!(s.raw.lock().unwrap().len(), 1);
    assert_eq!(click(&e, "post", &[Give]).1, 0);
    // 权限里只能收回，没有给它的办法
    set(&e, "post", false);
    assert_eq!(group(&e, "post").choice, None);
    let none = Command::SetOptional {
        app: "opt".into(),
        name: "nope".into(),
        refuse: true,
    };
    assert_eq!(e.fail(none).code, CommandErrorCode::NotFound);
}

pub(super) fn ok() -> String {
    "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".into()
}

/// 往网站提交：一张卡上有权限和要发的全文；给了它，以后仍然每次问。
#[test]
fn sending_is_one_card_and_still_asked_each_time() {
    let s = site();
    s.pages.lock().unwrap().insert("/hook".into(), ok());
    let e = env(Some(&s), |_| {});
    e.enable(app(1, json!({})));
    let sent = || s.raw.lock().unwrap().len();

    let (d, asked) = during(&e, tap("hello again"), &[Once, Once]);
    assert_eq!(says(&d), "sent 200|sent 200");
    assert_eq!(
        (asked.len(), sent()),
        (2, 2),
        "只这一次的，第二份内容也要看过"
    );
    let p = &asked[0];
    assert!(p.optional.is_some() && p.detail.contains("hello"), "{p:#?}");
    assert!(p.items.is_some(), "逐项列出内容");
    assert!(
        p.send.is_none() && p.whole_run.is_none(),
        "不能顺便选“都允许”"
    );
    let next = &asked[1];
    assert!(next.optional.is_none() && next.detail.contains("again"));
    assert!(
        !next.send.as_ref().unwrap().always,
        "没有给它的，谈不上以后都允许"
    );
    assert_eq!(group(&e, "post").choice, None);

    // 不能一起选以后都允许、这次都允许，也不能一边批准一边不给
    std::thread::scope(|t| {
        let t = t.spawn(|| e.run(tap("x")));
        let p = wait_pending(&e);
        let with = |f: fn(&mut Command)| {
            let mut c = reply(&p, Give);
            f(&mut c);
            assert_eq!(e.fail(c).code, CommandErrorCode::Invalid);
        };
        with(|c| {
            if let Command::Answer { always, .. } = c {
                *always = Some(Always {
                    most: None,
                    lasts: None,
                    only_action: None,
                });
            }
        });
        with(|c| {
            if let Command::Answer { whole_run, .. } = c {
                *whole_run = true;
            }
        });
        with(|c| {
            if let Command::Answer { allow, .. } = c {
                *allow = false;
            }
        });
        with(|c| {
            if let Command::Answer { optional, .. } = c {
                *optional = Some(OptionalAnswer::Refuse);
            }
        });
        let mut stale = reply(&p, Give);
        if let Command::Answer { digest, .. } = &mut stale {
            *digest = "x".into();
        }
        assert_eq!(e.fail(stale).code, CommandErrorCode::Stale);
        assert_eq!((group(&e, "post").choice, sent()), (None, 2), "都没有记下");
        e.run(reply(&p, Give));
        t.join().unwrap();
    });
    assert_eq!(sent(), 3);
    assert_eq!(group(&e, "post").choice, Some(OptionalChoice::Given));

    let (_, asked) = during(&e, tap("y z"), &[Once, No]);
    assert_eq!((asked.len(), sent()), (2, 4), "给了仍是每次问");
    assert!(asked.iter().all(|p| p.optional.is_none()));
    assert!(asked[0].send.as_ref().unwrap().always);

    // 选过以后都允许的：用户操作时不问，自己运行时仍然不行；收回就又问
    choose(&e, "opt", SEND, Choice::Allow);
    assert_eq!(click(&e, "y", &[]), got("sent 200", 0));
    set(&e, "post", false);
    assert_eq!(click(&e, "y", &[No]).1, 1);
    assert_eq!(sent(), 5);
    let (d, _) = during(&e, tap("y"), &[Refuse]);
    assert!(says(&d).starts_with("denied"));
    assert_eq!(sent(), 5);
}

/// 更严的规则、开关照样有效；给了也不许的不弹。
#[test]
fn stricter_rules_still_hold() {
    let e = ready();
    ask_list(
        &e,
        Outcome::Ask {
            capability: ASK_USER.into(),
        },
    );
    // 一张卡，两样都问了
    let (d, asked) = during(&e, tap("list"), &[Give]);
    assert_eq!((says(&d), asked.len()), ("ok", 1));
    assert!(asked[0].basis.contains("规则"), "{}", asked[0].basis);
    let (_, asked) = during(&e, tap("list"), &[No]);
    assert!(asked[0].optional.is_none() && asked.len() == 1);
    set(&e, "look", false);
    ask_list(&e, Outcome::Deny);
    assert_eq!(click(&e, "list", &[Give]), got(NO, 0));
    assert_eq!(group(&e, "look").choice, None);
}

pub(super) fn ask_list(e: &Env, outcome: Outcome) {
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome,
            app: None,
            capability: Some("fs.list".into()),
            folders: vec![],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
}

/// 反正做不成的不弹，原因照样告诉应用。
#[test]
fn does_not_ask_for_what_would_fail() {
    let e = ready();
    let (said, asked) = click(&e, "gone", &[Give]);
    assert!(!said.starts_with("denied") && said != "ok", "{said}");
    assert_eq!(asked, 0);
}

/// 用到时才要的改成一启用就有：变大了，要列出来重新确认。反过来的算已经给了，但自己运行时不再能用。
#[test]
fn updates_that_move_it() {
    let e = ready();
    assert_eq!(click(&e, "list", &[Refuse]), got(NO, 1));
    let post = json!({"optional": {"post": {"title": "记到网站", "permissions": [SEND]}}});
    e.install(app(2, post.clone()));
    let r = e.permissions("opt");
    assert!(
        r.changes.iter().any(|c| c.contains("原来用到时才要")),
        "{:?}",
        r.changes
    );
    assert_eq!(r.optional.len(), 1);
    let active = || {
        let r = e.run(Command::Permissions {
            app: "opt".into(),
            active: true,
        });
        match r {
            Response::Permissions(r) => r,
            r => panic!("{r:?}"),
        }
    };
    assert!(
        active().optional.iter().any(|g| g.name == "look"),
        "没确认前不变"
    );
    assert_eq!(says(&e.trigger("opt")), NO);
    e.finish_pending("opt");
    assert_eq!(says(&e.trigger("opt")), "ok", "现在自己运行也能用");

    // 换回来：以前就有的算给了；忘掉了的“不给”不会回来
    e.install(app(3, json!({})));
    e.finish_pending("opt");
    assert_eq!(group(&e, "look").choice, Some(OptionalChoice::Given));
    assert_eq!(group(&e, "post").choice, None);
    let (d, asked) = during(&e, tap_on("opt", 3, "list"), &[]);
    assert_eq!((says(&d), asked.len()), ("ok", 0));
    assert_eq!(says(&e.trigger("opt")), NO);
}

/// 给的只是当时看到的范围；同一组里多了一条，也要重新问。
#[test]
fn a_changed_group_is_asked_again() {
    let e = ready();
    assert_eq!(click(&e, "list", &[Give]), got("ok", 1));
    let more = json!({
        "permissions": {"fs.list": ["~/Downloads"], "fs.move": ["~/Downloads"], "net.send": ["a.example.com"]},
        "optional": {"look": {"title": "看文件", "permissions": [LIST, "fs.move:~/Downloads"]}},
    });
    e.enable(app(2, more));
    assert_eq!(group(&e, "look").choice, None);
    let (d, asked) = during(&e, tap_on("opt", 2, "list"), &[Give]);
    assert_eq!((says(&d), asked.len()), ("ok", 1));
    assert_eq!(
        asked[0].optional.as_ref().unwrap().items.len(),
        2,
        "整组都列出来"
    );
    let (d, asked) = during(&e, tap_on("opt", 2, "list"), &[]);
    assert_eq!((says(&d), asked.len()), ("ok", 0));
}

/// 没填设置的不挡启用；别的组也用着的设置不能在卡上填，不弹：先去填。
#[test]
fn settings_come_first() {
    let s = site();
    s.pages.lock().unwrap().insert("/hook".into(), ok());
    let e = env(Some(&s), |_| {});
    let more = json!({
        "settings": {"to": {"title": "发到哪", "type": "url", "required": true}},
        "permissions": {"net.send": [{"setting": "to"}], "net.get": [{"setting": "to"}]},
        "optional": {
            "post": {"title": "记到网站", "permissions": ["net.send:@to"]},
            "see": {"title": "看网站", "permissions": ["net.get:@to"]},
        },
    });
    e.enable(app(1, more));
    assert_eq!(group(&e, "post").unset, ["发到哪"]);
    let (d, asked) = during(&e, tap("x"), &[Give]);
    assert!(says(&d).starts_with("denied: 没有得到允许"), "{}", says(&d));
    assert!(asked.is_empty());
    let f = d.failure.unwrap();
    assert!(!f.code && f.reason.contains("发到哪"), "{f:?}");
    assert_eq!(f.go, Some(Place::Settings));
    let to = |site: &str| {
        e.run(Command::SetSettings {
            app: "opt".into(),
            values: [("to".to_string(), format!("https://{site}/hook"))].into(),
        });
        e.finish_pending("opt");
    };
    to("a.example.com");
    assert_eq!(click(&e, "x", &[Give]), got("sent 200", 1));
    // 换了网站就要重新给
    to("b.example.com");
    assert_eq!(group(&e, "post").choice, None);
    to("a.example.com");
    let _ = group(&e, "post");
}

/// 预演时不问，写明没有做。
#[test]
fn previews_do_not_ask() {
    let e = env(None, |_| {});
    let mut m = serde_json::to_value(&app(1, json!({})).manifest).unwrap();
    m["permissions"]["notify"] = json!(true);
    let source = format!(
        "{TELL}
        export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act() {{}}
        export default async function main(_m: Message) {{
          await notify({{ title: '好', body: '' }}); await tell(() => fs.list({{ dir: '~/Downloads' }})); }}"
    );
    e.install(package("opt", 1, m, &source));
    e.confirm_permissions("opt");
    let p = e.preview("opt");
    assert!(pending(&e).is_empty());
    assert!(
        p.problems.iter().any(|x| x.contains("预演时没有给")),
        "{:?}",
        p.problems
    );
}

/// 卸载时一起忘掉。
#[test]
fn uninstalling_forgets_it() {
    let e = ready();
    assert_eq!(click(&e, "list", &[Give]), got("ok", 1));
    uninstall(&e, "opt", false);
    e.enable(app(1, json!({})));
    assert_eq!(group(&e, "look").choice, None);
}

/// 决定的依据里有应用写的功能名字：删除那次运行的内容时一起删，用户给没给还在。
#[test]
fn its_title_goes_with_the_contents() {
    let e = ready();
    during(&e, tap("list list"), &[Give]);
    e.trigger("opt");
    let left = || {
        let all = e.records(RecordType::Decision);
        let with = |r: &&Record| r.body.to_string().contains("看下载的文件");
        all.iter().filter(with).count()
    };
    assert!(left() >= 2);
    e.delete(super::contents::all());
    assert_eq!(left(), 0);
    assert_eq!(group(&e, "look").choice, Some(OptionalChoice::Given));
    let answers = e.records(RecordType::Command);
    let mut answers = answers.iter().filter(|r| r.body["command"] == "answer");
    assert!(
        answers.any(|r| r.body["optional"] == "give"),
        "怎么答的留着"
    );
}

/// 给了的在“自动同意”里列着，写明是哪一组；没给的不列。
#[test]
fn given_ones_are_listed_as_automatic() {
    let e = ready();
    let items = || match e.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => {
            let all = a.apps.into_iter().flat_map(|a| a.items);
            all.filter(|i| matches!(&i.what, AutoWhat::Permission { key, .. } if key == LIST))
                .collect::<Vec<_>>()
        }
        r => panic!("{r:?}"),
    };
    assert!(items().is_empty());
    assert_eq!(click(&e, "list", &[Give]), got("ok", 1));
    let all = items();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].really, all[0].how),
        (Really::Auto, AgreedHow::Approving)
    );
    assert!(all[0].since.is_some());
    let AutoWhat::Permission { optional, .. } = &all[0].what else {
        panic!()
    };
    assert_eq!(optional.as_ref().unwrap().name, "look");
    set(&e, "look", false);
    assert!(items().is_empty());
}

/// 问模型的按用途分：给了一个用途，别的用途还要问。
#[test]
fn each_use_of_a_model_is_its_own() {
    let (e, f) = (env(None, |_| {}), Fake::new());
    f.add(&e);
    let m = json!({
        "ui": {"actor": "main"}, "triggers": [],
        "llm_uses": {"sum": {"title": "总结"}, "tag": {"title": "起标签"}},
        "optional": {"sum": {"title": "总结", "permissions": ["llm.ask:sum"]}},
    });
    let source = format!(
        "{TELL}
        export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act(a: UiAction) {{
          return await tell(() => llm.ask({{ use: a.name, instructions: '好' }})); }}"
    );
    e.enable(package("opt", 1, m, &source));
    assert_eq!(click(&e, "tag", &[]).1, 0, "没写进 optional 的照旧");
    let (said, asked) = click(&e, "sum", &[No]);
    assert_eq!((said.as_str(), asked), ("denied: 没有得到允许：llm.ask", 1));
}

/// 例子：自己运行时写成得到了的不对；界面上的一步，系统另外试一遍没有给的。
#[test]
fn examples_are_tried_without_it() {
    let e = env(None, |_| {});
    let reply = json!({"entries": [], "skipped": 0, "hidden": 0});
    let request = |reply: Value| json!([{"capability": "fs.list", "args": {"dir": "~/Downloads"}, "reply": reply}]);
    let mut p = app(1, json!({}));
    let mut check = |examples: Value| {
        p.examples = serde_json::from_value(examples).unwrap();
        match e.run(Command::Check {
            package: Box::new(p.clone()),
        }) {
            Response::Checked(r) => json!(r).to_string(),
            r => panic!("{r:?}"),
        }
    };
    let own = |r: Value| json!([{"name": "自己运行", "requests": request(r)}]);
    let r = check(own(json!({"ok": reply})));
    assert!(r.contains("自己运行时一定得不到"), "{r}");
    let r = check(own(
        json!({"error": {"code": "denied", "message": "没有得到允许：fs.list"}}),
    ));
    assert!(!r.contains("自己运行时一定得不到"), "{r}");

    // 没有给时存了坏数据，之后画不出来
    let mut m = serde_json::to_value(&app(1, json!({})).manifest).unwrap();
    m["triggers"] = json!([]);
    let of = |bad: &str| {
        let source = format!(
            "export async function view(): Promise<View> {{
               if ((await state.get({{ key: 'bad' }})).value) throw new Error('坏了');
               return {{ type: 'button', label: '看', action: {{ name: 'list' }} }}; }}
             export async function act() {{
               try {{ await fs.list({{ dir: '~/Downloads' }}); }}
               catch (e: any) {{ if (e.code === 'denied') {{ {bad} }} }} }}"
        );
        let mut p = package("opt", 1, m.clone(), &source);
        p.examples = serde_json::from_value(json!([{"name": "点", "steps": [
            {"act": {"name": "list"}, "requests": request(json!({"ok": reply}))}]}]))
        .unwrap();
        e.sys().execute(Command::Install {
            package: Box::new(p),
        })
    };
    let r = of("await state.set({ key: 'bad', value: 1 });").unwrap_err();
    assert!(
        r.message.contains("用户没有给用到时才要的权限"),
        "{}",
        r.message
    );
    of("return;").unwrap();
}
