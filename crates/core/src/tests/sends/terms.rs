//! 选“以后都允许”时另外选的：到什么时候，和只在用户操作时。

use super::*;
use crate::{limits::When, sends::Lasts, tests::optional::tap_on};

const D: i64 = 86_400_000;

/// 有界面，也会自己运行；都是提交一条。
fn both(version: u32, limits: Option<Value>) -> Package {
    let mut m = json!({"ui": {"actor": "main"},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "permissions": {"net.send": ["a.example.com"]}});
    if let Some(l) = limits {
        m["limits"] = json!({KEY: l});
    }
    let code = format!(
        "{TELL}
        const go = async (text: string) => (await tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: {{ to: 'me', text }} }}))).trim();
        export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act() {{ return await go('点的'); }}
        export default async function main(m: Message) {{ if ((m as any).source === 'manual/main') return await go('自己'); }}"
    );
    package("post", version, m, &code)
}

/// 写着只能提交什么；`when` 也写上。
fn declared(when: Value) -> Option<Value> {
    let mut l = json!({"ways": [{"title": "记一条", "method": "POST", "path": "/hook",
        "json": {"to": "me", "text": {"any": "text", "title": "内容", "max": 5}}}]});
    if !when.is_null() {
        l["when"] = when;
    }
    Some(l)
}

fn ready() -> (Site, Env) {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    (s, e)
}

/// 它自己运行，依次照 `ways` 批准，后面的都拒绝；返回说了什么，问了哪些。
fn alone(e: &Env, ways: &[(bool, Option<Always>)]) -> (String, Vec<PendingApproval>) {
    let (d, asked) = run_and_agree(e, "post", ways);
    (says(&d).into(), asked)
}

/// 用户在它的界面里点了一下。
fn tapped(e: &Env, ways: &[(bool, Option<Always>)]) -> (String, Vec<PendingApproval>) {
    act_with(e, Some("t-1"), ways)
}

/// `with`：带不带那一下的名字。命令行里做的没有。
fn act_with(
    e: &Env,
    with: Option<&str>,
    ways: &[(bool, Option<Always>)],
) -> (String, Vec<PendingApproval>) {
    let r = e.sys().core().app("post").unwrap().unwrap();
    let mut c = tap_on("post", r.active.unwrap().version, "go");
    if let Command::AppAct { tap, .. } = &mut c {
        *tap = with.map(Into::into);
    }
    let run = || match e.run(c) {
        Response::Triggered(d) => *d,
        r => panic!("{r:?}"),
    };
    let (d, asked) = agree_during(e, run, ways);
    (says(&d).into(), asked)
}

fn choosing(lasts: Option<Lasts>, only_action: Option<bool>) -> (bool, Option<Always>) {
    let a = Always {
        most: None,
        lasts,
        only_action,
    };
    (false, Some(a))
}

/// 在权限里改。
fn set(e: &Env, choice: Choice, lasts: Option<Lasts>, only_action: Option<bool>) {
    let c = look(e);
    e.run(Command::SetPermission {
        app: "post".into(),
        of: KEY.into(),
        choice,
        seen: c.seen,
        per_day: None,
        lasts,
        only_action,
        active: false,
    });
}

fn look(e: &Env) -> crate::switches::PermissionEntry {
    let items = e.permissions("post").items;
    items.into_iter().find(|i| i.key == KEY).unwrap()
}

fn listed(e: &Env) -> Vec<crate::approver::ListedRule> {
    match e.run(Command::Rules {}) {
        Response::Rules(r) => r,
        r => panic!("{r:?}"),
    }
}

/// 现在是不是不问就提交：选着什么、期限到什么时候、到了没有，和它自己运行时问了几次。
fn now(e: &Env) -> (Choice, Option<i64>, bool, usize) {
    let i = look(e);
    let a = i.auto.unwrap();
    let asked = alone(e, &[]).1.len();
    (i.choice, a.terms.until, a.expired, asked)
}

fn again(p: &PendingApproval) -> &str {
    let s = p.send.as_ref().unwrap();
    s.again.as_deref().unwrap_or_default()
}

fn auto_listed(e: &Env) -> Vec<crate::auto_allowed::AutoItem> {
    match e.run(Command::AutoAllowed {}) {
        Response::AutoAllowed(a) => a.sends,
        r => panic!("{r:?}"),
    }
}

/// 到期就回到每次问：不通知，也不删；权限里看得出是到期了，再选一次重新算。
#[test]
fn it_ends_when_the_user_said() {
    let (s, e) = ready();
    e.enable(both(1, None));
    let (said, asked) = alone(&e, &[choosing(Some(Lasts::Week), None)]);
    assert_eq!((&*said, asked.len()), ("sent 200", 1));
    let week = Some(T0 + 7 * D);
    assert_eq!(now(&e), (Choice::Allow, week, false, 0));
    e.days_pass(6);
    e.clock.fetch_add(D - 1, Ordering::SeqCst);
    assert_eq!(now(&e), (Choice::Allow, week, false, 0));
    assert_eq!((auto_listed(&e).len(), listed(&e)[0].expired), (1, false));
    let (notes, sent) = (e.notes.lock().unwrap().len(), hits(&s));

    e.clock.fetch_add(1, Ordering::SeqCst);
    assert_eq!((look(&e).choice, auto_listed(&e).len()), (Choice::Ask, 0));
    assert_eq!(e.notes.lock().unwrap().len(), notes, "不通知");
    let (said, asked) = alone(&e, &[]);
    assert!(said.starts_with("denied") && hits(&s) == sent, "{said}");
    assert!(asked[0].basis.contains("期限到了"), "{}", asked[0].basis);
    assert_eq!(again(&asked[0]), "你允许它自动提交的期限到了，所以又问你");
    let offered = &asked[0].send.as_ref().unwrap().auto;
    assert_eq!((offered.terms.until, offered.expired), (week, true));
    assert_eq!(now(&e), (Choice::Ask, week, true, 1));
    assert!(listed(&e).len() == 1 && listed(&e)[0].expired, "记录还在");

    // 批准一次不会接着算；再选一次，没说多久就是一直
    assert_eq!(alone(&e, &[ONCE]).0, "sent 200");
    assert_eq!(now(&e), (Choice::Ask, week, true, 1));
    set(&e, Choice::Allow, None, None);
    assert_eq!(now(&e), (Choice::Allow, None, false, 0));
    // 改成一天、一个月；没说的不动
    let now_ = e.clock.load(Ordering::SeqCst);
    for (lasts, days) in [(Lasts::Month, 30), (Lasts::Day, 1)] {
        set(&e, Choice::Allow, Some(lasts), None);
        assert_eq!(look(&e).auto.unwrap().terms.until, Some(now_ + days * D));
    }
    e.clock.fetch_add(D / 2, Ordering::SeqCst);
    set(&e, Choice::Allow, None, Some(true));
    let a = look(&e).auto.unwrap().terms;
    assert_eq!((a.until, a.when), (Some(now_ + D), Some(When::Action)));
    // 到期以后选“每次问我”：连记着的也去掉
    e.days_pass(1);
    assert_eq!(look(&e).choice, Choice::Ask);
    set(&e, Choice::Ask, None, None);
    assert!(listed(&e).is_empty() && !look(&e).auto.unwrap().expired);
}

/// 往回改系统时间不能让它变长；关机很久再打开也按写的日子到期。
#[test]
fn changing_the_clock_does_not_make_it_longer() {
    let (_s, mut e) = ready();
    e.enable(both(1, None));
    alone(&e, &[choosing(Some(Lasts::Day), None)]);
    let end = Some(T0 + D);
    assert_eq!(now(&e), (Choice::Allow, end, false, 0));
    // 往回改了一年，再过一天
    e.clock.fetch_sub(365 * D, Ordering::SeqCst);
    assert_eq!(now(&e), (Choice::Allow, end, false, 0));
    e.restart();
    e.days_pass(1);
    assert_eq!(now(&e), (Choice::Ask, end, true, 1));
    // 这时再选，从计时算起，不从改过的时间算
    set(&e, Choice::Allow, Some(Lasts::Day), None);
    let end = Some(T0 + 2 * D);
    assert_eq!(now(&e), (Choice::Allow, end, false, 0));
    // 改回来，三天没有开机：计时还不敢确定，也当作到期了
    e.clock.store(T0 + 5 * D, Ordering::SeqCst);
    e.restart();
    assert!(e.sys().core().steady_now().unwrap() < T0 + 2 * D);
    assert_eq!(now(&e), (Choice::Ask, end, true, 1));
}

/// 几天没有开过：计时过一天才跟上，这时选的照样从现在算起，不会少几天，更不会选完就到期。
#[test]
fn choosing_after_some_days_off_counts_from_now() {
    let (_s, mut e) = ready();
    e.enable(both(1, None));
    e.clock.fetch_add(3 * D, Ordering::SeqCst);
    e.restart();
    // 在批准的卡片上选
    alone(&e, &[choosing(Some(Lasts::Day), None)]);
    assert!(e.sys().core().steady_now().unwrap() < T0 + D);
    let end = Some(T0 + 4 * D);
    assert_eq!(now(&e), (Choice::Allow, end, false, 0));
    e.clock.fetch_add(D - 1, Ordering::SeqCst);
    assert_eq!(now(&e), (Choice::Allow, end, false, 0));
    e.clock.fetch_add(1, Ordering::SeqCst);
    assert_eq!(now(&e), (Choice::Ask, end, true, 1));
    assert_eq!(e.sys().core().steady_now().unwrap(), T0 + 4 * D);
    // 又几天没有开，在权限里选；计时跟上了，也还是选的那么久
    e.clock.fetch_add(5 * D, Ordering::SeqCst);
    e.restart();
    set(&e, Choice::Allow, Some(Lasts::Week), None);
    let end = Some(T0 + 16 * D);
    e.days_pass(6);
    assert_eq!(now(&e), (Choice::Allow, end, false, 0));
    e.days_pass(1);
    assert_eq!(now(&e), (Choice::Ask, end, true, 1));
}

/// 系统时间错成很久以后，那时选的不知道该到什么时候：时间改回来就到期，真到了那一天也不会又算数。
/// 以前选的照旧。
#[test]
fn what_was_chosen_at_a_wrong_time_ends_once_it_is_right_again() {
    for stopped in [false, true] {
        let (_s, mut e) = ready();
        e.enable(both(1, None));
        let wrong = |e: &mut Env, choose: bool, back: i64| {
            e.clock.fetch_add(40 * D, Ordering::SeqCst);
            assert_eq!(look(e).choice, Choice::Ask);
            if choose {
                set(e, Choice::Allow, Some(Lasts::Week), None);
                e.clock.fetch_add(D / 2, Ordering::SeqCst);
                assert_eq!(now(e), (Choice::Allow, Some(T0 + 47 * D), false, 0));
            }
            e.sys().wait_idle();
            if stopped {
                e.system = None;
            }
            e.clock.store(back, Ordering::SeqCst);
            if stopped {
                e.system = Some(Arc::new(System::open(e.options.clone()).unwrap()));
            }
        };
        set(&e, Choice::Allow, Some(Lasts::Week), None);
        wrong(&mut e, false, T0);
        assert_eq!(now(&e), (Choice::Allow, Some(T0 + 7 * D), false, 0));
        let right = T0 + D / 2 + 1000;
        wrong(&mut e, true, right);
        assert_eq!(now(&e), (Choice::Ask, Some(right), true, 1));
        e.days_pass(41);
        assert_eq!(now(&e), (Choice::Ask, Some(right), true, 1));
    }
    // 为待启用的版本选的：当作没有选过
    let (_s, e) = ready();
    e.install(both(1, None));
    e.clock.fetch_add(40 * D, Ordering::SeqCst);
    set(&e, Choice::Allow, Some(Lasts::Week), None);
    assert_eq!(look(&e).choice, Choice::Allow);
    e.clock.store(T0 + 1000, Ordering::SeqCst);
    let a = look(&e);
    assert_eq!((a.choice, a.auto.unwrap().expired), (Choice::Ask, false));
    e.finish_pending("post");
    assert_eq!((look(&e).choice, listed(&e).len()), (Choice::Ask, 0));
}

/// 查过、记下“开始”以后，发出去之前正好到期：不发。
#[test]
fn it_can_end_just_before_sending() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    // 从哪条记录起，一有“开始”就当作过了一天
    let from = Arc::new(AtomicI64::new(i64::MAX));
    let e = online(&s, |o| {
        let (from, old, db) = (from.clone(), o.clock.clone(), o.data_dir.join("ledger.db"));
        o.clock = Arc::new(move || {
            let from = from.load(Ordering::SeqCst);
            let started = || -> bool {
                let sql = "SELECT EXISTS(SELECT 1 FROM records WHERE type = 'start' AND id > ?1)";
                let c = rusqlite::Connection::open(&db).unwrap();
                c.query_row(sql, [from], |r| r.get(0)).unwrap()
            };
            old() + if from < i64::MAX && started() { D } else { 0 }
        });
    });
    e.enable(both(1, None));
    alone(&e, &[choosing(Some(Lasts::Day), None)]);
    assert_eq!((alone(&e, &[]).1.len(), hits(&s)), (0, 2));
    let last = e.records(RecordType::Start).last().unwrap().id;
    from.store(last, Ordering::SeqCst);
    let (said, asked) = alone(&e, &[]);
    assert!(said.starts_with("denied") && asked.is_empty(), "{said}");
    assert_eq!(hits(&s), 2);
}

/// 用户选了只在他操作时直接提交：点的不问，它自己运行、“运行一次”、命令行里做的照样先问。
#[test]
fn directly_only_when_the_user_acts() {
    let (s, e) = ready();
    e.enable(both(1, None));
    let auto = look(&e).auto.unwrap();
    assert!(auto.alone && auto.can_limit);
    let (said, asked) = tapped(&e, &[choosing(None, Some(true))]);
    assert_eq!((&*said, asked.len()), ("sent 200", 1));
    assert!(asked[0].send.as_ref().unwrap().auto.can_limit);
    for _ in 0..2 {
        let (said, asked) = tapped(&e, &[]);
        assert_eq!((&*said, asked.len()), ("sent 200", 0));
    }
    let i = auto_listed(&e).remove(0);
    assert_eq!(i.really, Really::Auto, "{i:?}");
    let AutoWhat::Send { auto, .. } = &i.what else {
        panic!()
    };
    assert_eq!(auto.terms.when, Some(When::Action));

    let sent = hits(&s);
    let (said, asked) = alone(&e, &[]);
    assert!(said.starts_with("denied"), "{said}");
    assert!(asked[0].basis.contains("只在你操作它时直接提交"));
    assert!(again(&asked[0]).starts_with("你选的是只在你操作它时直接提交"));
    let (said, asked) = act_with(&e, None, &[]);
    assert!(said.starts_with("denied") && asked.len() == 1, "{said}");
    assert_eq!(hits(&s), sent);
    // 批准这一次、换别的几样，都不会放开它
    assert_eq!(alone(&e, &[ONCE]).0, "sent 200");
    set(&e, Choice::Allow, Some(Lasts::Week), None);
    assert_eq!(alone(&e, &[]).1.len(), 1);
    assert_eq!(alone(&e, &[choosing(None, None)]).0, "sent 200");
    assert_eq!(alone(&e, &[]).1.len(), 1);
    // 用户说不分了
    set(&e, Choice::Allow, None, Some(false));
    assert_eq!(alone(&e, &[]).1.len(), 0);
    assert_eq!(look(&e).choice, Choice::Allow);
}

/// 没有界面的、只由用户操作的，没有什么可分。
#[test]
fn nothing_to_tell_apart() {
    let (_s, e) = ready();
    let mut p = both(1, None);
    p.manifest.ui = None;
    e.enable(p);
    let auto = look(&e).auto.unwrap();
    assert!(auto.alone && !auto.can_limit);
    let mut p = both(2, None);
    p.manifest.triggers = vec![];
    e.enable(p);
    let auto = look(&e).auto.unwrap();
    assert!(!auto.alone && !auto.can_limit);
}

/// 用户点的是别的应用，由那个应用请求它：不算用户在操作它。
#[test]
fn a_tap_in_another_app_does_not_count() {
    let (s, e) = ready();
    let post = |version, limits: Option<Value>| {
        let mut m = json!({"ui": {"actor": "main"}, "permissions": {"net.send": ["a.example.com"]},
            "provides": {"post.send": {"actor": "main", "description": "代发", "request": {"type": "object"}, "reply": {}}}});
        if let Some(l) = limits {
            m["limits"] = json!({KEY: l});
        }
        let code = format!(
            "{TELL}
            export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
            export async function act() {{ return ''; }}
            export default async function main(m: Message) {{
                if (m.kind === 'request') return tell(() => net.send({{ url: 'http://a.example.com/hook', method: 'POST', json: {{ to: 'me', text: '代发' }} }}));
            }}"
        );
        package("post", version, m, &code)
    };
    e.enable(post(1, None));
    let m = json!({"ui": {"actor": "main"}, "permissions": {"post.send": true}});
    e.enable(package(
        "asker",
        1,
        m,
        "export default async function main() {}
        export async function view(): Promise<View> { return { type: 'text', text: 'x' }; }
        export async function act() {
            try { return String(await request('post.send@1', {})); } catch (e: any) { return e.code + e.message; }
        }",
    ));
    let tap = |ways: &[(bool, Option<Always>)]| {
        let run = || match e.run(tap_on("asker", 1, "go")) {
            Response::Triggered(d) => *d,
            r => panic!("{r:?}"),
        };
        let (d, asked) = agree_during(&e, run, ways);
        (says(&d).to_string(), asked.len())
    };
    // 它自己不会运行，没有什么可分
    let auto = look(&e).auto.unwrap();
    assert!(!auto.alone && !auto.can_limit);
    set(&e, Choice::Allow, None, None);
    let (said, asked) = tap(&[]);
    assert!(said.contains("没有得到允许") && asked == 1, "{said}");
    assert_eq!(hits(&s), 0);
    let (_, asked) = tap(&[choosing(None, None)]);
    assert_eq!(asked, 1);
    let (said, asked) = tap(&[]);
    assert!(said.contains("sent 200") && asked == 0, "{said}");
    assert_eq!(hits(&s), 2);

    e.enable(post(2, declared(json!("action"))));
    let (said, asked) = tap(&[ONCE]);
    assert!(said.contains("超出清单里写的限定") && asked == 0, "{said}");
    assert_eq!(hits(&s), 2);
}

/// 清单写了只在用户操作时：它自己运行、“运行一次”、命令行里做的一律拒绝，不拿去问；用户选了“允许”也一样。
#[test]
fn declared_to_be_only_when_the_user_acts() {
    let (s, e) = ready();
    e.enable(both(1, declared(json!("action"))));
    let i = look(&e);
    assert!(
        i.allows[1].starts_with("只在你操作时提交；它自己运行时提交不了"),
        "{i:?}"
    );
    let auto = i.auto.unwrap();
    assert!(!auto.alone && !auto.can_limit);
    let refused = || {
        for (said, asked) in [alone(&e, &[ONCE]), act_with(&e, None, &[ONCE])] {
            assert!(
                said.starts_with("invalid_args: 超出清单里写的限定"),
                "{said}"
            );
            assert!(
                said.contains("不是用户刚操作的") && asked.is_empty(),
                "{said}"
            );
        }
    };
    refused();
    assert_eq!(hits(&s), 0);
    let (said, asked) = tapped(&e, &[choosing(None, None)]);
    assert_eq!((&*said, asked.len()), ("sent 200", 1));
    let told = &asked[0].send.as_ref().unwrap().notes;
    assert!(
        told.iter().any(|n| n.starts_with("只在你操作时提交")),
        "{told:?}"
    );
    refused();
    assert_eq!(tapped(&e, &[]).1.len(), 0);
    assert_eq!(hits(&s), 2);
    let i = auto_listed(&e).remove(0);
    assert_eq!(i.really, Really::Auto, "{i:?}");

    // 去掉它是变大：要重新选；加上它是变小，选过的还算
    e.enable(both(2, declared(Value::Null)));
    assert_eq!(look(&e).choice, Choice::Ask);
    set(&e, Choice::Allow, None, None);
    assert_eq!(alone(&e, &[]).0, "sent 200");
    e.enable(both(3, declared(json!("action"))));
    assert_eq!(look(&e).choice, Choice::Allow);
    refused();
}

/// 没等到答复的，只有用户操作时能做的不留着：之后重新运行也做不成。用户自己选的那种照样留。
#[test]
fn what_needs_the_user_is_not_kept_for_later() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let here = Arc::new(AtomicBool::new(true));
    let h = here.clone();
    let e = online(&s, |o| {
        o.reachable = Arc::new(move || h.load(Ordering::SeqCst));
    });
    let kept = || super::super::unanswered::list(&e).len();
    e.enable(both(1, declared(json!("action"))));
    here.store(false, Ordering::SeqCst);
    assert!(tapped(&e, &[]).0.starts_with("denied"));
    assert_eq!(kept(), 0);
    here.store(true, Ordering::SeqCst);
    e.enable(both(2, None));
    set(&e, Choice::Allow, None, Some(true));
    here.store(false, Ordering::SeqCst);
    assert!(alone(&e, &[]).0.starts_with("denied"));
    assert_eq!(kept(), 1);
}

/// 放宽了期限、不分什么时候了，以前同意的别的网站不跟着变宽。
#[test]
fn loosening_is_only_for_the_site_that_was_seen() {
    let s = site();
    page(&s, "/hook", &answer("200 OK", ""));
    let e = online(&s, |_| {});
    let m = json!({"ui": {"actor": "main"},
        "triggers": [{"event": "timer", "every": "1h", "actor": "main"}],
        "settings": {"to": {"title": "地址", "type": "url", "required": true}},
        "permissions": {"net.send": [{"setting": "to"}]}});
    let code = format!(
        "{TELL} export async function view(): Promise<View> {{ return {{ type: 'text', text: 'x' }}; }}
        export async function act() {{}}
        export default async function main(m: Message, context: Context) {{ if ((m as any).source === 'manual/main')
          return (await tell(() => net.send({{ url: context.settings.to.replace('https', 'http'), method: 'POST' }}))).trim(); }}"
    );
    e.install(package("post", 1, m, &code));
    let to = |site: &str| {
        e.run(Command::SetSettings {
            app: "post".into(),
            values: [("to".to_string(), format!("https://{site}.example.com/hook"))].into(),
        });
        e.finish_pending("post");
    };
    let sites = || listed(&e)[0].rule.spec.domains.join(" ");
    let agree = |lasts, only| {
        let (said, asked) = alone(&e, &[choosing(lasts, only)]);
        assert_eq!((&*said, asked.len()), ("sent 200", 1));
        sites()
    };
    to("a");
    let a = "a.example.com";
    assert_eq!(agree(Some(Lasts::Week), Some(true)), a);
    to("b");
    assert_eq!(agree(Some(Lasts::Day), None), "a.example.com b.example.com");
    to("c");
    assert_eq!(agree(Some(Lasts::Month), None), "c.example.com");
    to("d");
    assert_eq!(agree(None, Some(false)), "d.example.com");
    // 到期了的也不跟着
    e.days_pass(31);
    to("e");
    assert_eq!(agree(Some(Lasts::Always), None), "e.example.com");
}

/// 存着的认不出：当没有选过，每次问。别的规则照样有用，列得出来，也能改回去。
#[test]
fn what_is_not_understood_was_never_agreed_to() {
    for (what, value) in [
        ("when", "'alone'"),
        ("until", "'soon'"),
        ("until", "1.5"),
        ("since", "null"),
        ("since", "'then'"),
        ("per_day", "3"),
        ("per_day", "json('{\"most\":-1}')"),
        ("limits", "json('{\"paths\":3}')"),
    ] {
        let (s, mut e) = ready();
        e.enable(both(1, None));
        set(&e, Choice::Allow, Some(Lasts::Week), Some(true));
        assert_eq!(tapped(&e, &[]).1.len(), 0);
        change(
            &mut e,
            &format!("UPDATE rules SET body = json_set(body, '$.{what}', {value})"),
        );
        assert_eq!(look(&e).choice, Choice::Ask, "{what} {value}");
        assert_eq!(
            (tapped(&e, &[]).1.len(), hits(&s)),
            (1, 1),
            "{what} {value}"
        );
        assert!(auto_listed(&e).is_empty());
        assert_eq!(listed(&e).len(), 1);
        set(&e, Choice::Allow, None, Some(false));
        assert_eq!(alone(&e, &[]).1.len(), 0);
    }
    // 为待启用的版本选的：那一项不算，应用照样能启用
    let (_s, mut e) = ready();
    e.install(both(1, None));
    set(&e, Choice::Allow, Some(Lasts::Week), Some(true));
    let a = look(&e).auto.unwrap().terms;
    assert_eq!((a.until, a.when), (Some(T0 + 7 * D), Some(When::Action)));
    change(
        &mut e,
        "UPDATE apps SET pending = json_set(pending, '$.sends[0].when', 'alone')",
    );
    assert_eq!(look(&e).choice, Choice::Ask);
    e.finish_pending("post");
    assert_eq!((look(&e).choice, listed(&e).len()), (Choice::Ask, 0));
}

fn change(e: &mut Env, sql: &str) {
    e.sys().wait_idle();
    let c = rusqlite::Connection::open(e.options.data_dir.join("ledger.db")).unwrap();
    assert_eq!(c.execute(sql, []).unwrap(), 1);
    drop(c);
    e.restart();
}

/// 启用前选的期限从选的时候算起；只有往网站提交的选“允许”时有这几样。
#[test]
fn choosing_before_enabling_counts_from_then() {
    let (_s, e) = ready();
    e.install(both(1, None));
    set(&e, Choice::Allow, Some(Lasts::Day), None);
    e.days_pass(1);
    let a = look(&e);
    assert_eq!((a.choice, a.auto.unwrap().expired), (Choice::Ask, true));
    e.finish_pending("post");
    assert_eq!(now(&e), (Choice::Ask, Some(T0 + D), true, 1));
    for (lasts, only_action) in [(Some(Lasts::Day), None), (None, Some(false))] {
        let c = Command::SetPermission {
            app: "post".into(),
            of: KEY.into(),
            choice: Choice::Deny,
            seen: None,
            per_day: None,
            lasts,
            only_action,
            active: false,
        };
        assert!(e.fail(c).message.contains("才有次数、期限"));
    }
}
