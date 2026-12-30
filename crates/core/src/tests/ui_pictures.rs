//! 应用界面里的图片：只有应用有权读、这一次界面里写着的，才交给前端。图片是现做的。

use std::os::unix::fs::symlink;

use super::{
    files::choose,
    pictures::photo,
    ui::{see, show_ui},
    *,
};
use crate::{
    approver::{Choice, Outcome, RuleSpec},
    contract_value::unbase64,
    ui::picture::AppPicture,
};

const ITEM: &str = "fs.read_image:@folder";

/// 画出保存着的那些路径；点一下 `set` 就换。
const ALBUM: &str = "
export async function view(context: Context): Promise<View> {
  const paths: any = (await state.get({ key: 'paths' })).value ?? [];
  return { type: 'column', children: [
    { type: 'text', text: '共 ' + paths.length },
    { type: 'grid', children: paths.map((path: string) => ({ type: 'image', path, alt: '照片' })) },
  ] };
}
export async function act(a: UiAction): Promise<void> { await state.set({ key: 'paths', value: a.data }); }";

fn album(id: &str) -> Package {
    let m = json!({
        "triggers": [], "ui": {"actor": "main"},
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.read_image": [{"setting": "folder"}], "state": true},
    });
    package(id, 1, m, ALBUM)
}

fn ready(e: &Env, id: &str, folder: &str, paths: Value) {
    e.install(album(id));
    choose(e, id, folder).unwrap();
    e.finish_pending(id);
    super::ui::act(e, id, "set", paths, json!({})).unwrap();
}

fn command(app: &str, drawing: u64, path: &str, have: Option<String>) -> Command {
    Command::AppPicture {
        app: app.into(),
        drawing,
        path: path.into(),
        large: false,
        have,
    }
}

fn take(e: &Env, app: &str, drawing: u64, path: &str) -> CommandResult<AppPicture> {
    let r = e.sys().execute(command(app, drawing, path, None))?;
    let Response::AppPicture(p) = r else {
        panic!("{r:?}")
    };
    Ok(p)
}

fn drawing(e: &Env, app: &str) -> u64 {
    see(e, app).unwrap().drawing.unwrap()
}

fn is_ready(p: &AppPicture) -> bool {
    matches!(p, AppPicture::Ready { .. })
}

#[test]
fn a_picture_on_the_screen_is_shown() {
    let e = Env::new();
    let raw = photo(3);
    fs::write(e.dl("a.png"), &raw).unwrap();
    ready(&e, "a", "~/Downloads", json!(["~/Downloads/a.png"]));
    let d = drawing(&e, "a");
    let AppPicture::Ready {
        data, mark, width, ..
    } = take(&e, "a", d, "~/Downloads/a.png").unwrap()
    else {
        panic!()
    };
    assert_eq!(width, 320);
    let small = unbase64(&data).unwrap();
    assert!(small.starts_with(b"\xff\xd8\xff"));
    // 没有变就不重传；变了就是新的
    let again = || e.run(command("a", d, "~/Downloads/a.png", Some(mark.clone())));
    assert!(matches!(again(), Response::AppPicture(AppPicture::Same)));
    fs::write(e.dl("a.png"), photo(5)).unwrap();
    assert!(matches!(
        again(),
        Response::AppPicture(AppPicture::Ready { .. })
    ));
    // 一天只记一条，写着是哪个文件夹；图片不在账本和别的文件里
    let noted: Vec<_> = (e.records(RecordType::Command).into_iter())
        .filter(|r| r.body["command"] == "app_picture")
        .collect();
    assert_eq!(noted.len(), 1);
    assert!(
        noted[0].body["folder"]
            .as_str()
            .unwrap()
            .ends_with("Downloads")
    );
    e.sys().core().store.checkpoint().unwrap();
    for part in [&data[..80], &data[data.len() / 2..][..80]] {
        assert_eq!(e.left(part), Vec::<String>::new());
    }
    let hex: String = small[200..240].iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(e.left(&hex), Vec::<String>::new());
}

/// 不能借图片读到别的文件。
#[test]
fn only_pictures_the_app_may_read_and_shows() {
    let e = Env::new();
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("别处")).unwrap();
    fs::create_dir_all(e.dl("in/夹.jpg")).unwrap();
    for p in [
        home.join("别处/s.png"),
        e.dl("in/好.png"),
        e.dl("in/另.png"),
        e.dl("in/.x.png"),
        e.dl("out.png"),
    ] {
        fs::write(p, photo(3)).unwrap();
    }
    symlink(home.join("别处/s.png"), e.dl("in/link.png")).unwrap();
    symlink(home.join("别处"), e.dl("in/dir")).unwrap();
    let at = |p: &str| format!("~/Downloads/{p}");
    let denied = [
        "~/别处/s.png".to_string(),
        "~/别处/没有.png".into(),
        "/etc/passwd".into(),
        at("in/link.png"),
        at("in/dir/s.png"),
        at("in/../out.png"),
        at("in/.x.png"),
        at("out.png"),
    ];
    let mut all: Vec<_> = denied.to_vec();
    all.push(at("in/好.png"));
    ready(&e, "a", "~/Downloads/in", json!(all));
    ready(&e, "b", "~/Downloads/in", json!([at("in/另.png")]));
    let (a, b) = (drawing(&e, "a"), drawing(&e, "b"));
    for p in &denied {
        let got = take(&e, "a", a, p).unwrap();
        assert!(!is_ready(&got) && got != AppPicture::Gone, "{p}：{got:?}");
    }
    assert!(is_ready(&take(&e, "a", a, &at("in/好.png")).unwrap()));
    // 有权读，但这一次的界面里没有
    let no = take(&e, "a", a, &at("in/另.png")).unwrap_err();
    assert_eq!(no.code, CommandErrorCode::Invalid);
    // 换一种写法也不行；别的应用的编号、编出来的编号不行
    assert!(take(&e, "a", a, &at("in//好.png")).is_err());
    assert!(is_ready(&take(&e, "b", b, &at("in/另.png")).unwrap()));
    for d in [0, a + 1_000_000] {
        let no = take(&e, "a", d, &at("in/好.png")).unwrap_err();
        assert_eq!(no.code, CommandErrorCode::Stale);
    }
    // 画过之后被换成通到别处的链接
    fs::remove_file(e.dl("in/好.png")).unwrap();
    symlink(home.join("别处/s.png"), e.dl("in/好.png")).unwrap();
    assert!(!is_ready(&take(&e, "a", a, &at("in/好.png")).unwrap()));
}

/// 收紧以后马上不给，包括前端、内存里已经有的。
#[test]
fn a_closed_switch_hides_pictures() {
    let e = Env::new();
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    let path = "~/Downloads/a.png";
    ready(&e, "a", "~/Downloads", json!([path]));
    let d = drawing(&e, "a");
    let AppPicture::Ready { mark, .. } = take(&e, "a", d, path).unwrap() else {
        panic!()
    };
    let have = || match e.run(command("a", d, path, Some(mark.clone()))) {
        Response::AppPicture(p) => p,
        r => panic!("{r:?}"),
    };
    let set = |choice| {
        e.sys().execute(Command::SetPermission {
            app: "a".into(),
            of: ITEM.into(),
            choice,
            seen: None,
            per_day: None,
            lasts: None,
            only_action: None,
            active: false,
        })
    };
    for choice in [Choice::Ask, Choice::Deny] {
        set(choice).unwrap();
        assert!(matches!(have(), AppPicture::NotAllowed { .. }));
        let waiting = e.run(Command::Approvals {});
        assert!(matches!(waiting, Response::Approvals(w) if w.is_empty()));
    }
}

#[test]
fn rules_apply_to_pictures() {
    let e = Env::new();
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    ready(&e, "a", "~/Downloads", json!(["~/Downloads/a.png"]));
    let d = drawing(&e, "a");
    e.run(Command::AddRule {
        rule: RuleSpec {
            outcome: Outcome::Deny,
            app: None,
            capability: Some("fs.*".into()),
            folders: vec!["~/Downloads".into()],
            domains: vec![],
            commands: vec![],
            note: String::new(),
        },
    });
    let got = take(&e, "a", d, "~/Downloads/a.png").unwrap();
    assert!(matches!(got, AppPicture::NotAllowed { .. }), "{got:?}");
}

#[test]
fn bad_files_say_what_is_wrong() {
    let e = Env::new();
    e.file("s.svg", "<svg xmlns='http://www.w3.org/2000/svg'/>");
    e.file("假.png", "只是文字");
    fs::write(e.dl("坏.jpg"), b"\xff\xd8\xff\xe0\0\x04ab").unwrap();
    fs::write(e.dl("h.heic"), b"\0\0\0\x18ftypheic\0\0\0\0").unwrap();
    let big = fs::File::create(e.dl("大.jpg")).unwrap();
    big.set_len((20 << 20) + 1).unwrap();
    let names = ["s.svg", "假.png", "坏.jpg", "h.heic", "大.jpg", "没有.jpg"];
    let paths: Vec<_> = names.iter().map(|n| format!("~/Downloads/{n}")).collect();
    ready(&e, "a", "~/Downloads", json!(paths));
    let d = drawing(&e, "a");
    let got: Vec<_> = (paths.iter())
        .map(|p| match take(&e, "a", d, p).unwrap() {
            AppPicture::Unreadable { why } => why,
            AppPicture::Gone => "没了".into(),
            p => panic!("{p:?}"),
        })
        .collect();
    assert!(got[0].contains("只能读 JPEG"), "{got:?}");
    assert!(
        got[3].contains("HEIC") && got[4].contains("20 MB"),
        "{got:?}"
    );
    assert_eq!(got[5], "没了");
}

/// 启用前看样子时不给编号，也就取不到；没有图片的也没有编号。
#[test]
fn nothing_to_fetch_before_it_is_enabled() {
    let e = Env::new();
    // 装的时候还没选文件夹，自动检查也画得出来
    let body = "return { type: 'image', path: context.settings.folder + '/a.png', alt: 'a' };";
    let m = json!({"triggers": [], "ui": {"actor": "main"}, "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.read_image": [{"setting": "folder"}]}});
    let code = format!(
        "export async function view(context: Context): Promise<View> {{ {body} }} export async function act() {{}}"
    );
    e.install(package("p", 1, m, &code));
    choose(&e, "p", "~/Downloads").unwrap();
    let c = Command::AppView {
        app: "p".into(),
        preview: true,
        search: None,
    };
    let Response::AppView(v) = e.run(c) else {
        panic!()
    };
    assert_eq!(v.view.pictures().len(), 1);
    assert_eq!(v.drawing, None);
    show_ui(
        &e,
        "t",
        json!({"state": true}),
        "return { type: 'text', text: '没有图' };",
    );
    assert_eq!(see(&e, "t").unwrap().drawing, None);
}

/// 清单里没写权限的，检查应用时就说；真的画出来也取不到。
#[test]
fn a_picture_needs_the_permission() {
    let e = Env::new();
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    show_ui(
        &e,
        "n",
        json!({"state": true}),
        "return { type: 'image', path: '~/Downloads/a.png', alt: 'a' };",
    );
    let d = drawing(&e, "n");
    let got = take(&e, "n", d, "~/Downloads/a.png").unwrap();
    assert!(matches!(got, AppPicture::NotAllowed { .. }), "{got:?}");
    let code = "export async function view(): Promise<View> { return { type: 'image', path: '~/Downloads/a.png', alt: 'a' }; }
        export async function act() {}";
    let p = super::ui::ui_package("w", json!({}), code);
    let r = e.sys().execute(Command::Install { package: p.into() });
    let said = format!("{r:?}");
    assert!(said.contains("没有写权限 fs.read_image"), "{said}");
}

/// 取图的是系统，代码里没有请求，不能说这项权限没有用到；真没用到的仍要说。
#[test]
fn showing_a_picture_counts_as_using_the_permission() {
    let e = Env::with(|o| o.check_types = true);
    let unused = |view: &str| {
        let source = format!(
            "export const c: Canvas = {{ draw() {{}} }};
             export async function view(context: Context): Promise<View> {{ const path = context.settings.folder + '/a.png'; {view} }}\n\
             export async function act(): Promise<void> {{}}"
        );
        let m = json!({"triggers": [], "ui": {"actor": "main"}, "permissions": {"fs.read_image": [{"setting": "folder"}]},
            "settings": {"folder": {"title": "照片", "type": "folder", "required": true}}});
        match e.run(Command::Check {
            package: package("x", 1, m, &source).into(),
        }) {
            Response::Checked(c) => {
                assert!(c.problems.is_empty(), "{:?}", c.problems);
                c.unused_permissions
            }
            r => panic!("{r:?}"),
        }
    };
    assert!(unused("return { type: 'image', path, alt: '图' };").is_empty());
    assert!(
        unused(
            "return { type: 'list', empty: '', items: [{ key: 'a', title: '一', image: path }] };"
        )
        .is_empty()
    );
    assert!(
        unused("return { type: 'canvas', name: 'c', label: '图', images: { a: path } };")
            .is_empty()
    );
    assert_eq!(
        unused("return { type: 'text', text: 'image ' + path };"),
        ["fs.read_image"]
    );
}

const PINS: &str = "
export const map: Canvas = {
  draw(stage, env) {
    stage.height(200);
    stage.put('map', { x: 0, y: 0, w: env.width, h: 200, label: '地图' }, (g, w, h) => g.image('map', 0, 0, w, h));
  },
};
export async function view(context: Context): Promise<View> {
  const path = String((await state.get({ key: 'path' })).value ?? '~/Downloads/in/a.png');
  return { type: 'canvas', name: 'map', label: '地图', images: { map: path } };
}
export async function act(a: UiAction): Promise<void> { await state.set({ key: 'path', value: a.data }); }";

fn pins(id: &str, permissions: Value) -> Package {
    let m = json!({
        "triggers": [], "ui": {"actor": "main"}, "permissions": permissions,
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
    });
    package(id, 1, m, PINS)
}

/// 画布里的图片走同一条路：只能取这一次写着的，照样查权限、文件夹、开关。
#[test]
fn canvases_get_pictures_by_the_same_checks() {
    let e = Env::new();
    fs::create_dir_all(e.dl("in")).unwrap();
    for p in ["in/a.png", "in/另.png", "out.png"] {
        fs::write(e.dl(p), photo(3)).unwrap();
    }
    e.install(pins(
        "m",
        json!({"fs.read_image": [{"setting": "folder"}], "state": true}),
    ));
    choose(&e, "m", "~/Downloads/in").unwrap();
    e.finish_pending("m");
    let d = drawing(&e, "m");
    let path = "~/Downloads/in/a.png";
    assert!(is_ready(&take(&e, "m", d, path).unwrap()));
    // 在选的文件夹里，但画布没有写它；画布用的名字也不能当路径
    for other in ["~/Downloads/in/另.png", "map"] {
        let no = take(&e, "m", d, other).unwrap_err();
        assert_eq!(no.code, CommandErrorCode::Invalid);
    }
    // 写了文件夹外面的，画的时候也取不到
    super::ui::act(&e, "m", "set", json!("~/Downloads/out.png"), json!({})).unwrap();
    let now = drawing(&e, "m");
    let got = take(&e, "m", now, "~/Downloads/out.png").unwrap();
    assert!(matches!(got, AppPicture::NotAllowed { .. }), "{got:?}");
    // 收紧以后，以前那次画的也不给了
    e.run(Command::SetPermission {
        app: "m".into(),
        of: ITEM.into(),
        choice: Choice::Deny,
        seen: None,
        per_day: None,
        lasts: None,
        only_action: None,
        active: false,
    });
    let got = take(&e, "m", d, path).unwrap();
    assert!(matches!(got, AppPicture::NotAllowed { .. }), "{got:?}");
}

/// 启用前就说得出来的：没写权限、名字写错、没写 label、位置不是数、画得太多。
#[test]
fn wrong_canvas_pictures_are_told_before_enabling() {
    let e = Env::new();
    let may = json!({"fs.read_image": [{"setting": "folder"}], "state": true});
    let tell = |permissions: &Value, from: &str, to: &str| {
        let mut p = pins("m", permissions.clone());
        for source in p.sources.values_mut() {
            assert!(source.contains(from));
            *source = source.replace(from, to);
        }
        format!("{:?}", e.run(Command::Check { package: p.into() }))
    };
    let fine = tell(&may, "'map'", "'map'");
    assert!(!fine.contains("画布"), "{fine}");
    for (permissions, from, to, want) in [
        (json!({"state": true}), "'map'", "'map'", "没有写权限"),
        (
            may.clone(),
            "g.image('map'",
            "g.image('mop'",
            "没有叫“mop”的图片",
        ),
        (may.clone(), ", label: '地图' }, (g", " }, (g", "要写 label"),
        (may.clone(), "'map', 0, 0, w", "'map', NaN, 0, w", "不是数"),
        (
            may.clone(),
            "=> g.image('map', 0, 0, w, h)",
            "=> { for (let i = 0; i < 301; i++) g.image('map', 0, 0, w, h); }",
            "最多 300 处",
        ),
    ] {
        let got = tell(&permissions, from, to);
        assert!(got.contains(want), "{want}：{got}");
    }
}
