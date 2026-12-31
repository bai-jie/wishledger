//! 应用看图片：读用户文件夹里的，交给模型。模型是假的，图片是现做的。

use std::os::unix::fs::symlink;

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

use super::{
    files::{choose, reader},
    models::{Fake, config, info, save_config, set_use},
    trials::record,
    *,
};
use crate::{
    approver::{ASK_LLM, ASK_USER, Answer},
    builtin::{changes::sha256, edit::base64},
    contract_value::unbase64,
    unanswered::Unanswered,
};

/// 每张不一样，压缩后也有几千字节。
pub(super) fn photo(seed: u32) -> Vec<u8> {
    let i = RgbImage::from_fn(320, 240, |x, y| {
        let n = (x * 31 + y * 17 + x * y * seed) % 251;
        Rgb([n as u8, (n * seed % 256) as u8, 90])
    });
    let mut out = std::io::Cursor::new(vec![]);
    (DynamicImage::from(i).write_to(&mut out, ImageFormat::Png)).unwrap();
    out.into_inner()
}

/// 能看 `folder` 里的图片并问模型的应用；`extra` 是另外的权限。
fn viewer(id: &str, extra: Value, body: &str) -> Package {
    let mut permissions = json!({"fs.read_image": [{"setting": "folder"}], "state": true});
    let more = extra.as_object().unwrap().clone();
    permissions.as_object_mut().unwrap().extend(more);
    let m = json!({"permissions": permissions, "llm_uses": {"see": {"title": "认收据"}}});
    reader(id, m, body)
}

/// 看一张、问一次；返回模型的回答。
const LOOK: &str = "const { data } = await fs.read_image({ path: folder + '/a.png' });
    return (await llm.ask({ use: 'see', instructions: '多少钱', images: [data] })).text;";

fn ready(e: &Env, p: Package) {
    let id = p.manifest.id.clone();
    e.install(p);
    choose(e, &id, "~/Downloads").unwrap();
    e.finish_pending(&id);
}

fn op<'a>(d: &'a RunDetail, capability: &str) -> &'a crate::timeline::Operation {
    let o = d.operations.iter().find(|o| o.capability == capability);
    o.unwrap_or_else(|| panic!("{d:#?}"))
}

/// 账本、其他文件、界面拿得到的，都没有图片的一段。
fn nowhere(e: &Env, sent: &str) {
    e.sys().core().store.checkpoint().unwrap();
    let r = e.run(Command::Records {
        after: 0,
        limit: 10_000,
        contents: true,
    });
    let shown = serde_json::to_string(&r).unwrap();
    for at in [0, 700, sent.len() / 2] {
        let part = &sent[at..at + 60];
        assert_eq!(e.left(part), Vec::<String>::new());
        assert!(!shown.contains(part));
    }
}

fn sent(f: &Fake, i: usize) -> String {
    let url = f.asked()[i].body["messages"][1]["content"].clone();
    let url = url.as_array().unwrap().last().unwrap()["image_url"]["url"].clone();
    let url = url.as_str().unwrap();
    url.strip_prefix("data:image/jpeg;base64,").unwrap().into()
}

#[test]
fn an_app_shows_a_picture_to_the_model() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    // 记不记录发给模型的内容，都不存图片
    ready(&e, viewer("see", json!({}), LOOK));
    for on in [false, true] {
        e.run(record("see", on));
        f.says("12 元");
        let d = e.trigger("see");
        assert_eq!(says(&d), "12 元", "{d:#?}");
        assert!(d.entry.summary.contains("读取文件 1 次"));
        let body = f.asked().pop().unwrap().body;
        let system = body["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with("多少钱") && system.contains("图里写的字"));
        let parts = body["messages"][1]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 1, "没有文字就只有图片");
        let image = sent(&f, f.asked().len() - 1);
        let raw = unbase64(&image).unwrap();
        assert!(raw.starts_with(b"\xff\xd8\xff"));
        // 原文件的校验和，和发出去的那张的
        let read = op(&d, "fs.read_image").reply.as_ref().unwrap();
        let data = read["data"].as_str().unwrap();
        assert!(data.contains(&sha256(&photo(3))), "{data}");
        assert_eq!(
            (&read["width"], &read["original_height"]),
            (&json!(320), &json!(240))
        );
        let asked = op(&d, "llm.ask");
        let said = asked.args["images"][0].as_str().unwrap();
        let want = format!(
            "（{} 字节，没有记入账本，sha256 {}）",
            raw.len(),
            sha256(&raw)
        );
        assert_eq!(said, want);
        assert!(
            asked.summary.ends_with("，带 1 张图片"),
            "{}",
            asked.summary
        );
        assert_eq!(asked.input_recorded, Some(on));
        nowhere(&e, &image);
        // 没有存，也就不能试问；打开开关也没有用
        let t = Command::TrialInfo {
            request: asked.request_id,
        };
        let Response::TrialInfo(t) = e.run(t) else {
            panic!()
        };
        assert!(t.problem.unwrap().contains("账本里不存图片") && !t.turn_on);
    }
}

#[test]
fn bad_pictures_are_not_sent_or_recorded() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    let a = photo(3);
    fs::write(e.dl("a.png"), &a).unwrap();
    let extra = json!({"fs.read_raw": [{"setting": "folder"}]});
    ready(&e, viewer("see", extra,
        "const { data } = await fs.read_raw({ path: folder + '/a.png' });
         const ask = (images: any, more = {}) => tried(() => llm.ask({ use: 'see', instructions: '看', images, ...more } as any));
         return [await ask([data, 'AAEC']), await ask(data), await ask([data], { content: { deep: data } }), await ask(Array(9).fill(data)),
           await ask([], { other: data })].join('|');"
    ));
    let d = e.trigger("see");
    assert_eq!(d.entry.error, None);
    let said: Vec<_> = says(&d)
        .split('|')
        .map(|s| s.split('：').next().unwrap())
        .collect();
    assert_eq!(said, ["invalid_args"; 5], "{}", says(&d));
    assert!(says(&d).contains("第 2 张图片不能发") && says(&d).contains("最多发 8 张"));
    assert!(f.asked().is_empty());
    nowhere(&e, &base64(&a));
}

/// 范围、私密位置、合计都和读文本一样；坏的图片只影响自己。
#[test]
fn pictures_keep_the_limits_of_other_reads() {
    let e = Env::new();
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("别处")).unwrap();
    fs::create_dir_all(e.dl("in/夹")).unwrap();
    for p in [
        home.join("别处/s.png"),
        e.dl("in/.x.png"),
        e.dl("in/好.png"),
        e.dl("in/a.key"),
    ] {
        fs::write(p, photo(3)).unwrap();
    }
    symlink(home.join("别处/s.png"), e.dl("in/link.png")).unwrap();
    fs::write(e.dl("in/坏.jpg"), b"\xff\xd8\xff\xe0\0\x04ab").unwrap();
    e.file("in/字.png", "只是文字");
    let big = fs::File::create(e.dl("in/大.jpg")).unwrap();
    big.set_len((20 << 20) + 1).unwrap();
    let body = "const out = [];
        for (const p of ['~/别处/s.png', folder + '/link.png', folder + '/.x.png', folder + '/a.key', folder + '/夹', folder + '/没有.png', folder + '/大.jpg', folder + '/坏.jpg', folder + '/字.png', folder + '/好.png'])
          out.push((await tried(() => fs.read_image({ path: p }))).split('：')[0].slice(0, 14));
        out.push((await tried(() => fs.read({ path: folder + '/字.png' }))).slice(0, 6));
        return out.join();";
    let mut p = viewer("see", json!({}), body);
    p.manifest.id = "see".into();
    e.install(p);
    choose(&e, "see", "~/Downloads/in").unwrap();
    e.finish_pending("see");
    assert_eq!(
        says(&e.trigger("see")),
        "denied,denied,denied,denied,unsupported,not_found,limit_exceeded,unsupported,unsupported,{\"data\":\"/9j/4,denied"
    );
    // 合计按拿到的算
    let e = Env::with(|o| o.limits.file_bytes = 200_000);
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    let body = "let n = 0;
        for (;;) { const r = await tried(() => fs.read_image({ path: folder + '/a.png' })); if (!r.startsWith('{')) return n + r.split('：')[0]; n++; }";
    ready(&e, viewer("see", json!({}), body));
    let d = e.trigger("see");
    let n: u32 = says(&d)
        .strip_suffix("limit_exceeded")
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..30).contains(&n), "{n}");
}

/// 管读内容的规则和权限开关，也管看图片；反过来不影响。
#[test]
fn rules_about_reading_also_cover_pictures() {
    use super::switches::choose as set;
    use crate::approver::Choice;
    let e = Env::new();
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    e.file("a.txt", "好");
    let body = "return [await tried(() => fs.read({ path: folder + '/a.txt' })), await tried(() => fs.read_image({ path: folder + '/a.png' }))].map((s) => s.split('：')[0].slice(0, 7)).join();";
    let both = json!({"fs.read": [{"setting": "folder"}]});
    ready(&e, viewer("both", both, body));
    assert_eq!(says(&e.trigger("both")), "{\"conte,{\"data\"");
    let items = e.permissions("both").items;
    let text = items.iter().find(|i| i.key == "fs.read:@folder").unwrap();
    assert!(
        text.if_deny
            .concat()
            .contains("“看图片”在这个文件夹里也一样收紧")
    );
    set(&e, "both", "fs.read_image:@folder", Choice::Deny);
    assert_eq!(says(&e.trigger("both")), "{\"conte,denied");
    set(&e, "both", "fs.read_image:@folder", Choice::Allow);
    set(&e, "both", "fs.read:@folder", Choice::Deny);
    assert_eq!(says(&e.trigger("both")), "denied,denied");
    set(&e, "both", "fs.read:@folder", Choice::Allow);
    e.run(Command::AddRule {
        rule: serde_json::from_value(
            json!({"outcome": "deny", "capability": "fs.read", "folders": ["~/Downloads"]}),
        )
        .unwrap(),
    });
    assert_eq!(says(&e.trigger("both")), "denied,denied");

    // 确认权限时说清楚读什么、会发到哪里
    let r = e.permissions("both");
    let line = r
        .permissions
        .iter()
        .find(|p| p.starts_with("fs.read_image"));
    assert!(
        line.unwrap()
            .contains("看图片（照片、截图、扫描件，含 PDF 里扫描的页）")
    );
    // 范围只能由用户选
    let mut p = viewer("bad", json!({}), "");
    let spec = serde_json::from_value(json!(["~/Downloads"])).unwrap();
    p.manifest.permissions.insert("fs.read_image".into(), spec);
    let m = e.fail(Command::Install { package: p.into() }).message;
    assert!(m.contains("只能由用户选"), "{m}");
}

/// 待批准里看得到发几张、是哪几个文件、发给谁；原图不给界面。批准文字的，不算批准图片。
#[test]
fn approving_shows_which_pictures_are_sent() {
    let f = Fake::new();
    let e = Env::with(|o| o.can_answer = true);
    f.add(&e);
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    let body = "await llm.ask({ use: 'see', instructions: '说明', content: '文字' });
        const { data } = await fs.read_image({ path: folder + '/a.png' });
        const r = await llm.ask({ use: 'see', instructions: '说明', images: [data] });
        return r.text;";
    ready(&e, viewer("see", json!({}), body));
    let rule = |to: &str| Command::AddRule {
        rule: serde_json::from_value(
            json!({"outcome": {"ask": {"capability": to}}, "capability": "llm.ask"}),
        )
        .unwrap(),
    };
    // 模型不能替你看图片：直接问你
    f.says("{\"answer\": \"allow\", \"reason\": \"好\"}");
    e.run(rule(ASK_LLM));
    f.says("一");
    f.says("二");
    let yes = |p: &crate::asking::PendingApproval, whole_run| Command::Answer {
        id: p.id,
        digest: p.digest.clone(),
        allow: true,
        note: String::new(),
        whole_run,
        always: None,
        optional: None,
    };
    let d = std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("see"));
        let p = wait_pending(&e);
        assert_eq!(p.asked[0].answer, Answer::Unsure, "{p:#?}");
        assert!(p.summary.contains(&f.addr.to_string()) && p.summary.ends_with("，带 1 张图片"));
        let image = p.fields.iter().find_map(|f| f.binary.as_ref()).unwrap();
        let path = e.dl("a.png").display().to_string();
        assert!(
            image.what.contains(&format!("{path}（缩小后的图片）")),
            "{image:?}"
        );
        assert!(!p.truncated && p.whole_run.as_ref().unwrap().contains("包括发图片"));
        assert!(serde_json::to_string(&p).unwrap().len() < 4000);
        e.run(yes(&p, false));
        t.join().unwrap()
    });
    assert_eq!(says(&d), "二", "{d:#?}");

    // 文字的选了“这次运行里都允许”，发图片还要问
    e.run(rule(ASK_USER));
    f.says("一");
    f.says("二");
    let asks = f.asked().len();
    std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("see"));
        let p = wait_pending(&e);
        assert!(p.fields.is_empty() && !p.whole_run.as_ref().unwrap().contains("图片"));
        e.run(yes(&p, true));
        let p = loop {
            let next = wait_pending(&e);
            if next.id != p.id {
                break next;
            }
        };
        assert!(p.summary.contains("带 1 张图片"));
        e.run(yes(&p, true));
        assert_eq!(says(&t.join().unwrap()), "二");
    });
    assert!(f.asked().len() >= asks + 2);
}

/// 没等到答复的存着，里面也没有图片和没让记的文字；之后批准，照样发得出去。
#[test]
fn unanswered_questions_do_not_keep_the_picture() {
    let f = Fake::new();
    let e = Env::with(|o| {
        o.can_answer = true;
        o.reachable = Arc::new(|| false);
    });
    f.add(&e);
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    let ask = LOOK.replace(
        "'多少钱',",
        "'多少钱', content: ['悄悄', '话'].join('').repeat(2),",
    );
    ready(&e, viewer("see", json!({}), &ask));
    e.run(Command::AddRule {
        rule: serde_json::from_value(
            json!({"outcome": {"ask": {"capability": ASK_USER}}, "capability": "llm.ask"}),
        )
        .unwrap(),
    });
    e.trigger("see");
    let list = |e: &Env| -> Vec<Unanswered> {
        match e.run(Command::Unanswered {}) {
            Response::Unanswered(v) => v,
            r => panic!("{r:?}"),
        }
    };
    let x = list(&e).pop().unwrap();
    let all = serde_json::to_string(&x).unwrap();
    assert!(all.contains("a.png（缩小后的图片）"), "{all}");
    assert!(!all.contains("悄悄话") && e.left("悄悄话").is_empty());
    // 打开记录后文字存了，看得全，可以直接批准；图片还是不存
    e.run(record("see", true));
    e.trigger("see");
    let x = list(&e).pop().unwrap();
    f.says("好");
    let r = e.run(Command::Rerun {
        request: x.request.id,
        digest: x.request.digest.clone(),
        allow: true,
    });
    let Response::Triggered(d) = r else { panic!() };
    assert_eq!(says(&d), "好", "{d:#?}");
    nowhere(&e, &sent(&f, 0));
}

/// 看不了图片的模型：列表里说得出的不发；说不出的照发，对方拒绝时说清楚，不会去掉图片再问。
#[test]
fn models_that_cannot_see_are_pointed_out() {
    let (f, e) = (Fake::new(), Env::new());
    f.add(&e);
    fs::write(e.dl("a.png"), photo(3)).unwrap();
    ready(&e, viewer("see", json!({}), LOOK));
    let error = |status: u16, said: &str| {
        let n = f.asked().len();
        f.raw(status, json!({"error": {"message": said}}));
        let m = e.trigger("see").entry.error.unwrap();
        assert_eq!(f.asked().len(), n + 1, "只问一遍");
        m
    };
    let m = error(404, "No endpoints found that support image input");
    assert!(m.contains("这次带了 1 张图片，这个模型看不了图片"), "{m}");
    let m = error(400, "bad request");
    assert!(m.contains("也可能是因为这个模型看不了图片"), "{m}");
    let m = error(429, "slow down");
    assert!(!m.contains("图片"), "{m}");

    let uses = info(&e).uses;
    let mine = uses.iter().find(|u| u.key == "app:see/see").unwrap();
    assert!(mine.images && !uses[0].images);
    let service = info(&e).services[0].id.clone();
    let blind = save_config(&e, None, config(&service, "blind"));
    e.run(set_use("app:see", Some(&blind)));
    let n = f.asked().len();
    let m = e.trigger("see").entry.error.unwrap();
    assert!(m.contains("模型“blind”看不了图片，没有发给它"), "{m}");
    assert!(m.contains("给“认收据”换一个"), "{m}");
    assert_eq!(f.asked().len(), n);
}

/// 进行中的花费把图片算进去。
#[test]
fn pictures_count_towards_the_expected_cost() {
    use crate::{
        model_call::{Question, expected_input},
        picture::Picture,
    };
    let png = [base64(&photo(3))];
    let images = Picture::all(&png, &crate::core::Limits::default()).unwrap();
    let ask = |images| {
        let q = Question {
            dialog: None,
            what: "x",
            source: None,
            instructions: "看",
            content: None,
            images,
            messages: &[],
            untrusted: true,
            schema: None,
            fix: true,
            timeout: Duration::ZERO,
        };
        expected_input(&config("s", "m"), &q)
    };
    let more = ask(&images) - ask(&[]);
    assert!((103..200).contains(&more), "{more}");
}

/// 两页都是扫描的 PDF。
pub(super) fn scanned() -> Vec<u8> {
    scanned_with("")
}

/// `more` 写在第 1 页里。
fn scanned_with(more: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut table = String::from("xref\n0 7\n0000000000 65535 f \n");
    let content = b"600 0 0 450 0 0 cm /I Do";
    let page =
        |image| format!("<</Parent 2 0 R/Contents 4 0 R/Resources<</XObject<</I {image} 0 R>>>>>>");
    // 3 号是一页，4 号是指令，5 号是图片，6 号是另一页
    let raw = image::load_from_memory(&photo(5)).unwrap().into_rgb8();
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let stream = |dict: &str, data: &[u8]| {
        let head = format!("<<{dict}/Length {}>>stream\n", data.len());
        [head.as_bytes(), data, b"\nendstream"].concat()
    };
    let picture = "/Subtype/Image/Width 320/Height 240/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/FlateDecode";
    let objects = [
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Count 2/MediaBox[0 0 600 450]/Kids[3 0 R 6 0 R]>>".to_vec(),
        page(5).replacen("<<", &format!("<<{more}"), 1).into_bytes(),
        stream("", content),
        stream(picture, &packed),
        page(5).into_bytes(),
    ];
    for (i, o) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(o);
        out.extend(b"\nendobj\n");
    }
    let end = format!(
        "{table}trailer\n<</Size 7/Root 1 0 R>>\nstartxref\n{}\n%%EOF",
        out.len()
    );
    out.extend(end.bytes());
    out
}

/// 扫描的页走看图片那条路：要那项权限，发之前照样问，写明是第几页；图片不进账本。
/// 有没画出来的：应用拿得到说明，记进账本，发给模型前的询问里也写着。
#[test]
fn a_page_not_fully_drawn_says_so() {
    let f = Fake::new();
    let e = Env::with(|o| o.can_answer = true);
    f.add(&e);
    // 没写长什么样的批注
    let raw = scanned_with("/Annots[<</Subtype/Highlight/Rect[9 9 90 90]>>]");
    fs::write(e.dl("a.pdf"), raw).unwrap();
    let body =
        "const { data, not_drawn } = await fs.read_image({ path: folder + '/a.pdf', page: 1 });
        const whole = await fs.read_image({ path: folder + '/a.pdf', page: 2 });
        const r = await llm.ask({ use: 'see', instructions: '说明', images: [data] });
        return [r.text, not_drawn, whole.not_drawn].join('|');";
    ready(&e, viewer("see", json!({}), body));
    let rule = json!({"outcome": {"ask": {"capability": ASK_USER}}, "capability": "llm.ask"});
    e.run(Command::AddRule {
        rule: serde_json::from_value(rule).unwrap(),
    });
    f.says("好");
    let d = std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("see"));
        let p = wait_pending(&e);
        let image = p.fields.iter().find_map(|f| f.binary.as_ref()).unwrap();
        assert!(
            image
                .what
                .contains("a.pdf 第 1 页（缩小后的图片，有没画出来的）"),
            "{image:?}"
        );
        e.run(Command::Answer {
            id: p.id,
            digest: p.digest.clone(),
            allow: true,
            note: String::new(),
            whole_run: false,
            always: None,
            optional: None,
        });
        t.join().unwrap()
    });
    let said = says(&d);
    assert!(said.starts_with("好|这一页另有没画出来的内容："), "{said}");
    assert!(said.ends_with('|'), "{said}");
    let reply = op(&d, "fs.read_image").reply.as_ref().unwrap();
    assert!(
        reply["not_drawn"].as_str().unwrap().contains("批注"),
        "{reply}"
    );
}

#[test]
fn a_scanned_page_is_shown_to_the_model() {
    let f = Fake::new();
    let e = Env::with(|o| o.can_answer = true);
    f.add(&e);
    fs::write(e.dl("a.pdf"), scanned()).unwrap();
    let body = "const path = folder + '/a.pdf';
        const { data, page_count } = await fs.read_image({ path, page: 2 });
        const no = await tried(() => fs.read_image({ path, page: 3 }));
        const which = await tried(() => fs.read_image({ path }));
        const r = await llm.ask({ use: 'see', instructions: '说明', images: [data] });
        return [r.text, page_count, no, which].join('|');";
    ready(&e, viewer("see", json!({}), body));
    let rule = json!({"outcome": {"ask": {"capability": ASK_USER}}, "capability": "llm.ask"});
    e.run(Command::AddRule {
        rule: serde_json::from_value(rule).unwrap(),
    });
    f.says("好");
    let d = std::thread::scope(|s| {
        let t = s.spawn(|| e.trigger("see"));
        let p = wait_pending(&e);
        let image = p.fields.iter().find_map(|f| f.binary.as_ref()).unwrap();
        assert!(
            image.what.contains("a.pdf 第 2 页（缩小后的图片）"),
            "{image:?}"
        );
        e.run(Command::Answer {
            id: p.id,
            digest: p.digest.clone(),
            allow: true,
            note: String::new(),
            whole_run: false,
            always: None,
            optional: None,
        });
        t.join().unwrap()
    });
    let said = says(&d);
    assert!(said.starts_with("好|2|"), "{said}");
    assert!(
        said.contains("没有第 3 页") && said.contains("要写明看第几页"),
        "{said}"
    );
    assert!(op(&d, "fs.read_image").summary.ends_with("a.pdf 第 2 页"));
    nowhere(&e, &sent(&f, 0));

    // 能原样读 PDF 的，没有看图片的权限就看不了
    let extra = json!({"fs.read_raw": [{"setting": "folder"}]});
    let mut p = viewer(
        "raw",
        extra,
        "return await tried(() => fs.read_image({ path: folder + '/a.pdf', page: 1 }));",
    );
    p.manifest.permissions.remove("fs.read_image");
    ready(&e, p);
    assert!(
        says(&e.trigger("raw")).starts_with("denied"),
        "{:#?}",
        e.trigger("raw")
    );
}
