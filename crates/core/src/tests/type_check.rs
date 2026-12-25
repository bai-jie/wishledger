//! 类型检查。

use super::*;

/// 检查一段代码，返回问题。
fn problems(e: &Env, permissions: Value, body: &str) -> (Vec<String>, Vec<String>) {
    let m = json!({"permissions": permissions,
        "settings": {"url": {"title": "网址", "required": true}, "from": {"title": "从"}}});
    let p = package("x", 1, m, &actor(body));
    match e.run(Command::Check { package: p.into() }) {
        Response::Checked(c) => (c.problems, c.unused_permissions),
        r => panic!("{r:?}"),
    }
}

#[test]
fn type_errors_and_lost_promises_are_found() {
    let e = Env::with(|o| o.check_types = true);
    // 一次检查许多行，省时间；每行应有的问题
    let cases = [
        ("notify({ title: '', body: '' });", "漏写了 await"),
        ("void notify({ title: '', body: '' });", "漏写了 await"),
        ("const p = notify({ title: '', body: '' });", "漏写了 await"),
        ("const g = `${state.get({ key: 'a' })}`;", "漏写了 await"),
        ("if (state.get({ key: 'a' })) return;", "漏写了 await"),
        ("if (!state.get({ key: 'a' })) return;", "漏写了 await"),
        ("[1].map((n) => later(n));", "漏写了 await"),
        ("[1].forEach(async (n) => { await later(n); });", "for…of"),
        ("[1].filter(async (n) => (await later(n)) > 0);", "for…of"),
        ("later(1).then((x) => x);", "漏写了 await"),
        ("console.log(later(1));", "漏写了 await"),
        ("const v = state.get({ key: 'a' }).value;", "TS2339"),
        ("await fs.copy({ from: 'a', to: 'b' });", "TS2339"),
        ("const n: number = 'x';", "TS2322"),
        ("context.settings.from.length;", "TS18048"),
        ("context.settings.typo;", "TS2339"),
        ("await fetch('https://example.com');", "TS2304"),
        ("Date.now();", "没有时钟"),
        ("new Date();", "没有时钟"),
        ("Math.random();", "没有随机数"),
        ("new Intl.NumberFormat();", "没有 Intl"),
        ("const z: number = 'y'; // @ts-ignore", "跳过类型检查"),
    ];
    let mut body = String::from("const later = async (n: number) => n;\n");
    for (code, _) in cases {
        body += &format!("{{ {code}\n}}\n");
    }
    let (found, _) = problems(&e, json!({"notify": true, "state": true}), &body);
    for (i, (code, want)) in cases.iter().enumerate() {
        let line = format!("main.ts:{}:", 2 + i * 2);
        assert!(
            found
                .iter()
                .any(|p| p.starts_with(&line) && p.contains(want)),
            "{code}：{found:#?}"
        );
    }

    // 正确的写法不误报
    let (found, unused) = problems(
        &e,
        json!({"net.get": [{"setting": "url"}], "notify": true}),
        "const later = async (n: number) => n;
         const all = Promise.all([1, 2].map(later));
         const [a] = await all;
         const page = await net.get({ url: context.settings.url });
         const old = new Date(page.body).toISOString() + (context.settings.from ?? '') + a;
         if (message.kind === 'event') await request('expense.add', { old });
         return later(1);",
    );
    assert_eq!(found, ["用到了 expense.add，但清单里没有这项权限"]);
    assert!(unused.is_empty());
    let (found, unused) = problems(
        &e,
        json!({"notify": true, "state": true}),
        "await state.get({ key: 'a' });",
    );
    assert!(found.is_empty(), "{found:?}");
    assert_eq!(unused, ["notify"]);
    // 默认导出不是 actor；安装时也检查
    let p = package("x", 1, json!({}), "export default 1;");
    let e = e.fail(Command::Install { package: p.into() });
    assert!(e.message.contains("不能当 actor"), "{e}");
}

#[test]
fn hostile_source_only_hurts_the_checker() {
    let e = Env::with(|o| o.check_types = true);
    // 没有尽头的类型运算、很深的嵌套
    for source in [
        "type L<N extends number, A extends 0[] = []> = A['length'] extends N ? A : L<N, [...A, 0]>;
         export default async (): Promise<L<100000>> => [] as never;".to_string(),
        format!(
            "export default async () => {}1{};",
            "[".repeat(20_000),
            "]".repeat(20_000)
        ),
    ] {
        let p = package("x", 1, json!({}), &source);
        let r = e.sys().execute(Command::Check { package: p.into() });
        assert!(
            !matches!(&r, Ok(Response::Checked(c)) if c.problems.is_empty()),
            "{r:?}"
        );
    }
    for s in ["tidy-downloads", "page-watch"] {
        let r = e.install(sample(s));
        assert!(r.unused_permissions.is_empty());
    }
}
