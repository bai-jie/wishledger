//! 分享进来：清单里写哪张表单能收什么。放进去、让用户提交是网页的事，这里只查写得对不对、列不列得出来。

use super::*;

const FORMS: &str = "[
    { name: 'url', label: '网址', kind: 'text' }, { name: 'about', label: '备注', kind: 'multiline' },
    { name: 'day', label: '日期', kind: 'date' }, { name: 'pic', label: '图', kind: 'file' }]";

fn app(ui: Value, permissions: Value) -> Package {
    let ui = json!({"actor": "main", "receives": ui});
    let code = format!(
        "export async function view(): Promise<View> {{ return {{ type: 'popup', label: '存一个', children: [{{ type: 'form', action: {{ name: 'add', data: 1 }}, submit: '存', fields: {FORMS} }}] }}; }}
         export async function act(): Promise<void> {{}}"
    );
    package(
        "links",
        1,
        json!({"triggers": [], "ui": ui, "permissions": permissions}),
        &code,
    )
}

#[test]
fn a_manifest_says_which_form_takes_what() {
    let e = Env::with(can_answer);
    let picks = || json!({"fs.read_image": [{"picked": "file"}]});
    let add = |more: Value| {
        let mut r = json!({"action": "add"});
        for (k, v) in more.as_object().unwrap() {
            r[k] = v.clone();
        }
        r
    };
    for (ui, permissions, why) in [
        (json!([add(json!({}))]), json!({}), "至少一样"),
        (
            json!([add(json!({"title": "about"}))]),
            json!({}),
            "至少一样",
        ),
        (json!([add(json!({"text": " "}))]), json!({}), "空的名字"),
        (
            json!([add(json!({"text": "about", "link": "about"}))]),
            json!({}),
            "about 写了两次",
        ),
        (
            json!([add(json!({"text": "about"})), add(json!({"link": "url"}))]),
            json!({}),
            "表单 add 写了两项",
        ),
        (
            json!([add(json!({"image": "pic"}))]),
            json!({}),
            "fs.read_image",
        ),
        // 要等界面画出来才知道的
        (
            json!([{"action": "new", "text": "about"}]),
            picks(),
            "没有 action 是它的表单",
        ),
        (
            json!([add(json!({"text": "words"}))]),
            picks(),
            "没有叫这个",
        ),
        (
            json!([add(json!({"text": "day"}))]),
            picks(),
            "text 或 multiline",
        ),
        (
            json!([add(json!({"image": "url"}))]),
            picks(),
            "kind 是 file",
        ),
    ] {
        let r = e.fail(Command::Install {
            package: app(ui.clone(), permissions).into(),
        });
        assert!(r.message.contains(why), "{ui}：{r:?}");
    }

    let ui = json!([add(json!({"text": "about", "link": "url", "image": "pic"}))]);
    e.run(Command::Install {
        package: app(ui.clone(), picks()).into(),
    });
    assert_eq!(json!(e.app("links").receives), ui);
    let Response::Permissions(r) = e.run(Command::Permissions {
        app: "links".into(),
        active: false,
    }) else {
        panic!()
    };
    let says = "分享文字、网址、图片并选了它时：替你填进它的表单，你提交了才交给它";
    assert!(
        r.triggers.iter().any(|t| t.contains(says)),
        "{:?}",
        r.triggers
    );
}
