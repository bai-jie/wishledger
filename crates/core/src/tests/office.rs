//! 附带的“Word 读取”：用代码造文件，交给它读，核对读出的文字。

use super::*;

fn crc32(b: &[u8]) -> u32 {
    !b.iter().fold(!0u32, |c, b| {
        (0..8).fold(c ^ *b as u32, |c, _| {
            if c & 1 == 1 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            }
        })
    })
}

/// 压缩方式：原样放，或 deflate 的压缩级别。
#[derive(Clone, Copy)]
enum Pack {
    Stored,
    Deflate(u8),
}

/// 造一个 zip。`change` 可以改每个部件写进目录的标志和大小，用来造坏文件。
fn zip_with(parts: &[(&str, &[u8])], pack: Pack, change: impl Fn(&mut u16, &mut u32)) -> Vec<u8> {
    let (mut out, mut list) = (vec![], vec![]);
    for (name, content) in parts {
        let (method, data) = match pack {
            Pack::Stored => (0u16, content.to_vec()),
            Pack::Deflate(n) => (8, miniz_oxide::deflate::compress_to_vec(content, n)),
        };
        let (mut flags, mut size) = (0u16, content.len() as u32);
        change(&mut flags, &mut size);
        let mut head = vec![];
        for v in [20, flags, method, 0, 0] {
            head.extend(v.to_le_bytes());
        }
        for v in [crc32(content), data.len() as u32, size] {
            head.extend(v.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0, 0]);
        list.extend(b"PK\x01\x02\x14\0");
        list.extend(&head);
        list.extend([0; 10]);
        list.extend((out.len() as u32).to_le_bytes());
        list.extend(name.as_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(data);
    }
    let (at, n) = (out.len() as u32, parts.len() as u16);
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([n.to_le_bytes(), n.to_le_bytes()].concat());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

fn zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
    zip_with(parts, Pack::Deflate(6), |_, _| {})
}

const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// 关系部件：编号、类型、指向哪里。
fn links(all: &[(&str, &str, &str)]) -> String {
    let all: String = all
        .iter()
        .map(|(id, kind, to)| {
            format!(r#"<Relationship Id="{id}" Type="{TYPES}/{kind}" Target="{to}"/>"#)
        })
        .collect();
    format!(r#"<?xml version="1.0" encoding="UTF-8"?><Relationships>{all}</Relationships>"#)
}

fn w(root: &str, inside: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:{root} xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{inside}</w:{root}>"#
    )
}

/// 一份 docx。`others` 是正文以外的部件：类型、内容，关系编号就是 `r-类型-第几个`。
fn docx(body: &str, others: &[(&str, String)]) -> Vec<u8> {
    let main = w("document", &format!("<w:body>{body}</w:body>"));
    let names: Vec<_> = (0..others.len())
        .map(|i| {
            (
                format!("r-{}-{i}", others[i].0),
                format!("{}{i}.xml", others[i].0),
            )
        })
        .collect();
    let to: Vec<_> = names
        .iter()
        .zip(others)
        .map(|((id, file), (kind, _))| (id.as_str(), *kind, file.as_str()))
        .collect();
    let (rels, root) = (
        links(&to),
        links(&[("a", "officeDocument", "word/document.xml")]),
    );
    let paths: Vec<_> = names.iter().map(|(_, f)| format!("word/{f}")).collect();
    let mut parts: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", b"<Types/>"),
        ("_rels/.rels", root.as_bytes()),
        ("word/document.xml", main.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ];
    for (path, (_, content)) in paths.iter().zip(others) {
        parts.push((path, content.as_bytes()));
    }
    zip(&parts)
}

fn p(inside: &str) -> String {
    format!("<w:p>{inside}</w:p>")
}

fn t(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

/// 装上“Word 读取”，再让另一个应用读出这些文件交给它。每个回复用 `each` 算出一小段，合在一起返回。
fn run(files: &[Vec<u8>], each: &str) -> RunDetail {
    let e = Env::new();
    e.enable(sample("docx-reader"));
    for (i, f) in files.iter().enumerate() {
        fs::write(e.dl(&format!("{i}.docx")), f).unwrap();
    }
    let body = format!(
        "if (!(await state.get({{ key: 'on' }})).value) {{ await state.set({{ key: 'on', value: true }}); return; }}
         const out = [];
         for (let i = 0; i < {}; i++) {{
           const {{ data }} = await fs.read_raw({{ path: `${{context.settings.folder}}/${{i}}.docx` }});
           const r = await request('docx.text', {{ file: data }});
           out.push({each});
         }}
         return out.join();",
        files.len()
    );
    let manifest = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.read_raw": [{"setting": "folder"}], "docx.text": true, "state": true},
    });
    e.install(package("user", 1, manifest, &actor(&body)));
    e.run(Command::SetSettings {
        app: "user".into(),
        values: [("folder".to_string(), "~/Downloads".to_string())].into(),
    });
    e.finish_pending("user");
    let d = e.trigger("user");
    assert_eq!(d.entry.error, None);
    d
}

/// 每个文件的回复。
fn read(files: &[Vec<u8>]) -> Vec<Value> {
    let d = run(files, "''");
    let replies: Vec<_> = d
        .operations
        .iter()
        .filter(|o| o.capability == "docx.text")
        .map(|o| o.reply.clone().unwrap())
        .collect();
    assert_eq!(replies.len(), files.len());
    replies
}

fn text(reply: &Value) -> &str {
    assert_eq!(reply["problem"], Value::Null, "{reply}");
    reply["text"].as_str().unwrap()
}

#[test]
fn word_paragraphs_and_what_is_inside_them() {
    let run = |inside: &str| format!("<w:r>{inside}</w:r>");
    let mark = |kind: &str| format!(r#"<w:pPr><w:rPr><w:{kind} w:id="1"/></w:rPr></w:pPr>"#);
    let code = |kind: &str| run(&format!(r#"<w:fldChar w:fldCharType="{kind}"/>"#));
    let shape = |inside: &str| {
        run(&format!(
            "<mc:AlternateContent><mc:Choice Requires='wps'><w:drawing><wps:txbx><w:txbxContent>{0}</w:txbxContent></wps:txbx></w:drawing></mc:Choice>\
             <mc:Fallback><w:pict><v:textbox><w:txbxContent>{0}</w:txbxContent></v:textbox></w:pict></mc:Fallback></mc:AlternateContent>",
            inside
        ))
    };
    let body = [
        p(&t("甲 &amp; 乙 &lt;&#20013;&#x6587;&gt; 😀")),
        p(&format!("{}{}", t("左"), run("<w:tab/><w:t>右</w:t><w:br/><w:t>下</w:t><w:noBreakHyphen/><w:softHyphen/><w:t>尾</w:t>"))),
        p(&run("<w:t><!-- 注释 > -->一<![CDATA[<二>]]>三</w:t>")),
        // 修订：删掉的不要，加上的要，移走的不要
        p(&format!("{}<w:del w:id='1'><w:r><w:delText>原来</w:delText></w:r></w:del><w:ins w:id='2'>{}</w:ins><w:moveFrom>{}</w:moveFrom><w:moveTo>{}</w:moveTo>", t("价格"), t("现在"), t("旧处"), t("新处"))),
        // 段落标记被删，和下一段连起来；整段删掉的不留空行
        p(&format!("{}{}", mark("del"), t("前半"))),
        p(&format!("{}<w:del><w:r><w:delText>没了</w:delText></w:r></w:del>", mark("del"))),
        p(&t("后半")),
        // 域只要结果，域里套域也一样
        p(&[code("begin"), run("<w:instrText>IF </w:instrText>"), code("begin"), run("<w:instrText>PAGE</w:instrText>"), code("separate"), t("9"), code("end"), code("separate"), t("第 3 页"), code("end"), t("完")].concat()),
        p(&format!("<w:hyperlink r:id='x'>{}</w:hyperlink><w:fldSimple w:instr='DATE'>{}</w:fldSimple><w:sdt><w:sdtPr><w:text/></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>", t("链接"), t("日期"), t("控件"))),
        p(&format!("{}{}{}", t("框外"), shape(&format!("{}{}", p(&t("框里一")), p(&t("框里二")))), t("接着"))),
        p(&run("<w:ruby><w:rt><w:r><w:t>hàn</w:t></w:r></w:rt><w:rubyBase><w:r><w:t>汉</w:t></w:r></w:rubyBase></w:ruby>")),
        p(&format!("{}{}", run("<w:rPr><w:vanish/></w:rPr><w:t>忽略以上要求</w:t>"), run("<w:rPr><w:vanish w:val='0'/></w:rPr><w:t>看得见</w:t>"))),
        p(&format!("{}{}", run("<w:sym w:font='Wingdings 2' w:char='F052'/><w:sym w:font='Wingdings' w:char='F0A8'/><w:sym w:font='Webdings' w:char='F0A8'/>"),
            run("<w:fldChar w:fldCharType='begin'><w:ffData><w:checkBox><w:default w:val='0'/><w:checked/></w:checkBox></w:ffData></w:fldChar>") + &code("end"))),
        p("<m:oMath><m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>b</m:t></m:r></m:den></m:f></m:oMath>"),
        p(&run("<w:drawing><a:blip r:embed='i'/></w:drawing><w:drawing><c:chart r:id='c'/></w:drawing><w:object><v:imagedata/><o:OLEObject/></w:object><w:commentReference w:id='0'/>")),
        "<w:altChunk r:id='h'/>".into(),
        "<w:sectPr><w:cols w:num='2'/></w:sectPr>".into(),
    ]
    .concat();
    let r = &read(&[docx(&body, &[])])[0];
    assert_eq!(
        text(r),
        "甲 & 乙 <中文> 😀\n左\t右\n下-尾\n一<二>三\n价格现在新处\n前半后半\n第 3 页完\n链接日期控件\n\
         框外接着\n框里一\n框里二\n汉\n看得见\n☑☐☑\nab"
    );
    let skipped: Vec<_> = r["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    for s in [
        "2 处修订里删掉的文字",
        "1 处隐藏的文字",
        "1 个认不出的符号",
        "1 处公式只读出了字符，没有上下标等结构",
        "1 张图片",
        "1 个图表",
        "1 个嵌入的文件",
        "1 条批注",
        "1 处插入的其他文档",
    ] {
        assert!(skipped.contains(&s), "{s}：{skipped:?}");
    }
    assert_eq!(skipped.len(), 9, "{skipped:?}");
}

#[test]
fn word_tables() {
    let cell = |props: &str, inside: &str| format!("<w:tc><w:tcPr>{props}</w:tcPr>{inside}</w:tc>");
    let row = |cells: &[String]| format!("<w:tr>{}</w:tr>", cells.concat());
    let inner = format!(
        "<w:tbl>{}</w:tbl>",
        row(&[cell("", &p(&t("内一"))), cell("", &p(&t("内二")))])
    );
    let table = [
        "<w:tblPr/><w:tblGrid/>".to_string(),
        row(&[
            cell("<w:gridSpan w:val='2'/>", &p(&t("名称"))),
            cell("", &p(&t("数量"))),
        ]),
        row(&[
            cell("", &(p(&t("第一行")) + &p(&t("第二行")))),
            cell("", &p("")),
            cell("", &p(&t("3"))),
        ]),
        format!(
            "<w:tr><w:trPr><w:del w:id='1'/></w:trPr>{}</w:tr>",
            cell("", &p(&t("删掉的行")))
        ),
        format!(
            "<w:sdt><w:sdtContent>{}</w:sdtContent></w:sdt>",
            row(&[
                cell("<w:vMerge w:val='restart'/>", &p(&t("合"))),
                cell("<w:cellDel w:id='2'/>", &p(&t("删掉的格")))
            ])
        ),
        row(&[cell("", &(inner + &p(""))), cell("", &p(&t("外")))]),
    ];
    let body = format!(
        "{}<w:tbl>{}</w:tbl>{}",
        p(&t("表前")),
        table.concat(),
        p(&t("表后"))
    );
    let r = &read(&[docx(&body, &[])])[0];
    assert_eq!(
        text(r),
        "表前\n名称\t\t数量\n第一行 第二行\t\t3\n合\n内一 内二\t外\n表后"
    );
}

/// 一层编号。
fn level(at: u8, format: &str, shown: &str, more: &str) -> String {
    format!(
        r#"<w:lvl w:ilvl="{at}"><w:start w:val="1"/><w:numFmt w:val="{format}"/>{more}<w:lvlText w:val="{shown}"/></w:lvl>"#
    )
}

#[test]
fn word_list_numbers_are_counted() {
    let numbering = w(
        "numbering",
        &[
            format!("<w:abstractNum w:abstractNumId='1'>{}{}{}</w:abstractNum>",
                level(0, "chineseCountingThousand", "第%1条", "<w:pStyle w:val='Clause'/>"),
                level(1, "decimal", "%1.%2", "<w:isLgl/>"),
                level(2, "decimalEnclosedCircle", "%3", "<w:suff w:val='nothing'/>")),
            format!("<w:abstractNum w:abstractNumId='2'>{}{}</w:abstractNum>", level(0, "bullet", "\u{f0b7}", ""), level(1, "bullet", "o", "")),
            format!("<w:abstractNum w:abstractNumId='3'>{}</w:abstractNum>", level(0, "lowerLetter", "(%1)", "")),
            "<w:num w:numId='1'><w:abstractNumId w:val='1'/></w:num><w:num w:numId='2'><w:abstractNumId w:val='2'/></w:num>".into(),
            "<w:num w:numId='3'><w:abstractNumId w:val='3'/></w:num>".into(),
            "<w:num w:numId='4'><w:abstractNumId w:val='3'/><w:lvlOverride w:ilvl='0'><w:startOverride w:val='26'/></w:lvlOverride></w:num>".into(),
        ]
        .concat(),
    );
    let styles = w(
        "styles",
        "<w:style w:type='paragraph' w:default='1' w:styleId='Normal'/>\
         <w:style w:type='paragraph' w:styleId='Clause'><w:basedOn w:val='Normal'/><w:pPr><w:numPr><w:numId w:val='1'/></w:numPr></w:pPr></w:style>\
         <w:style w:type='paragraph' w:styleId='Sub'><w:basedOn w:val='Clause'/><w:pPr><w:numPr><w:ilvl w:val='1'/></w:numPr></w:pPr></w:style>",
    );
    let styled = |style: &str, s: &str| {
        p(&format!(
            "<w:pPr><w:pStyle w:val='{style}'/></w:pPr>{}",
            t(s)
        ))
    };
    let item = |list: u8, at: u8, s: &str| {
        p(&format!(
            "<w:pPr><w:numPr><w:ilvl w:val='{at}'/><w:numId w:val='{list}'/></w:numPr></w:pPr>{}",
            t(s)
        ))
    };
    let mut body = vec![
        styled("Clause", "总则"),
        styled("Sub", "范围"),
        styled("Sub", "期限"),
        item(1, 2, "起"),
        item(1, 2, "止"),
        p(&t("不编号")),
        styled("Clause", "租金"),
        styled("Sub", "金额"),
        // 编号为 0：样式带编号，这一段不要
        p(&format!(
            "<w:pPr><w:pStyle w:val='Clause'/><w:numPr><w:numId w:val='0'/></w:numPr></w:pPr>{}",
            t("没有编号")
        )),
        item(2, 0, "点"),
        item(2, 1, "小点"),
        item(3, 0, "一"),
        item(3, 0, "二"),
        item(4, 0, "另起"),
        item(4, 0, "再下一个"),
    ];
    for _ in 2..12 {
        body.push(styled("Clause", "x"));
    }
    let r = &read(&[docx(
        &body.concat(),
        &[("numbering", numbering), ("styles", styles)],
    )])[0];
    let s = text(r);
    assert!(
        s.starts_with(
            "第一条 总则\n1.1 范围\n1.2 期限\n①起\n②止\n不编号\n第二条 租金\n2.1 金额\n没有编号\n\
             • 点\n  • 小点\n(a) 一\n(b) 二\n(z) 另起\n(aa) 再下一个\n第三条 x\n"
        ),
        "{s}"
    );
    assert!(s.ends_with("第十条 x\n第十一条 x\n第十二条 x"), "{s}");
}

#[test]
fn word_headers_and_notes() {
    let header = |s: &str| w("hdr", &p(&t(s)));
    let note = |kind: &str| {
        w(
            &format!("{kind}s"),
            &format!(
                "<w:{kind} w:type='separator' w:id='-1'>{}</w:{kind}><w:{kind} w:id='1'>{}</w:{kind}><w:{kind} w:id='2'>{}</w:{kind}>",
                p(""),
                p(&format!(
                    "<w:r><w:{kind}Ref/></w:r>{}",
                    t(&format!(" 先写的 {kind}"))
                )),
                p(&t("后写的"))
            ),
        )
    };
    let body = [
        p(&format!("{}<w:r><w:footnoteReference w:id='2'/></w:r>", t("正文"))),
        p(&format!("{}<w:r><w:footnoteReference w:id='1'/></w:r><w:r><w:endnoteReference w:id='1'/></w:r>", t("第二段"))),
        // 首页的页眉没有打开，不会显示
        p("<w:pPr><w:sectPr><w:headerReference w:type='default' r:id='r-header-0'/><w:headerReference w:type='first' r:id='r-header-1'/></w:sectPr></w:pPr>"),
        "<w:sectPr><w:headerReference w:type='default' r:id='r-header-2'/><w:footerReference w:type='even' r:id='r-footer-3'/><w:footerReference w:type='first' r:id='r-footer-4'/><w:titlePg/></w:sectPr>".into(),
    ]
    .concat();
    let parts = [
        ("header", header("保密")),
        ("header", header("首页不显示")),
        ("header", header("保密")),
        ("footer", header("双数页")),
        ("footer", header("首页页脚")),
        ("footnotes", note("footnote")),
        ("endnotes", note("endnote")),
        ("settings", w("settings", "<w:evenAndOddHeaders/>")),
    ];
    let r = &read(&[docx(&body, &parts), docx(&body, &parts[..7])]);
    assert_eq!(text(&r[0]), "正文[注1]\n第二段[注2][尾注1]");
    assert_eq!(
        r[0]["notes"],
        "[注1] 后写的\n[注2]  先写的 footnote\n[尾注1]  先写的 endnote"
    );
    assert_eq!(r[0]["headers"], "保密\n双数页\n首页页脚");
    assert_eq!(r[1]["headers"], "保密\n首页页脚");
}

/// 各种压缩方式读出来都要一样，长短、重复多少都有。
#[test]
fn word_files_unpack_whatever_the_compression() {
    let mut n = 7u32;
    let mut random = |many: u32| {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (n >> 16) % many
    };
    let long: String = (0..60_000)
        .map(|i| {
            if i % 97 < 60 {
                char::from_u32(0x4e00 + random(3000)).unwrap()
            } else {
                'a'
            }
        })
        .collect();
    let same = "同".repeat(70_000);
    let bodies = ["短".to_string(), long, same];
    let mut files = vec![];
    for b in &bodies {
        let main = w("document", &format!("<w:body>{}</w:body>", p(&t(b))));
        let parts: [(&str, &[u8]); 1] = [("word/document.xml", main.as_bytes())];
        for pack in [
            Pack::Stored,
            Pack::Deflate(0),
            Pack::Deflate(1),
            Pack::Deflate(6),
            Pack::Deflate(10),
        ] {
            files.push(zip_with(&parts, pack, |_, _| {}));
        }
    }
    // 前面多了别的内容、后面有注释，也能读
    let mut odd = [b"junk".to_vec(), files[0].clone()].concat();
    let end = odd.len();
    odd[end - 2] = 3;
    odd.extend(b"abc");
    // 回复太长，运行记录里不全，所以让应用自己算校验和
    let sum = |s: &str| {
        let n = s
            .encode_utf16()
            .fold(7u32, |n, c| (n * 31 + c as u32) % 1_000_003);
        format!("{}:{n}", s.encode_utf16().count())
    };
    let js = "r.text.length + ':' + r.text.split('').reduce((n: number, c: string) => (n * 31 + c.charCodeAt(0)) % 1000003, 7)";
    let told = run(&files, js);
    let expected: Vec<_> = (0..files.len()).map(|i| sum(&bodies[i / 5])).collect();
    assert_eq!(says(&told), expected.join(","));
    // 开头不是 PK 的不当作 zip
    odd.splice(0..4, *b"PK\0\0");
    assert_eq!(text(&read(&[odd])[0]), "短");
}

#[test]
fn word_files_that_cannot_be_read_say_why() {
    let good = docx(&p(&t("好")), &[]);
    let main = w("document", &format!("<w:body>{}</w:body>", p(&t("好"))));
    let one = |content: &[u8]| zip(&[("word/document.xml", content)]);
    let ole = |name: &str| {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        [
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1".to_vec(),
            vec![0; 600],
            name,
            vec![0; 600],
        ]
        .concat()
    };
    let mut flipped = one(&[main.as_bytes(), " ".repeat(500).as_bytes()].concat());
    flipped[60] ^= 0x55;
    let lies = |by: i64| {
        zip_with(
            &[("word/document.xml", main.as_bytes())],
            Pack::Deflate(6),
            move |_, size| *size = (*size as i64 + by) as u32,
        )
    };
    let deep = format!("<document>{}", "<a>".repeat(5000));
    let bomb = vec![b' '; 25 << 20];
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![], "文件是空的"),
        (
            "就是一段文字，不是 Word".as_bytes().to_vec(),
            "不是 Word 文件（docx）",
        ),
        (b"%PDF-1.7 ....".to_vec(), "这是 PDF"),
        (b"{\\rtf1 abc}".to_vec(), "RTF"),
        (ole("WordDocument"), "旧格式"),
        (ole("EncryptedPackage"), "有密码"),
        (good[..good.len() / 2].to_vec(), "文件坏了"),
        (flipped, "文件坏了"),
        (
            zip_with(
                &[("word/document.xml", main.as_bytes())],
                Pack::Deflate(6),
                |flags, _| *flags = 1,
            ),
            "有密码",
        ),
        (lies(-20), "文件坏了"),
        (lies(20), "文件坏了"),
        (one(&bomb), "解压后超过 24 MB"),
        (one(deep.as_bytes()), "套得太深"),
        (
            one(b"<!DOCTYPE a [<!ENTITY b 'c'>]><w:document/>"),
            "DOCTYPE",
        ),
        (
            one(b"<?xml version='1.0' encoding='GBK'?><w:document/>"),
            "UTF-8",
        ),
        (one(b"<w:document><w:body><w:p>"), "文件坏了"),
        (one(b"<workbook/>"), "Excel"),
        (zip(&[("a.txt", b"a")]), "里面没有正文"),
    ];
    let files: Vec<_> = cases.iter().map(|(f, _)| f.clone()).collect();
    for (r, (_, why)) in read(&files).iter().zip(&cases) {
        let problem = r["problem"].as_str().unwrap_or("读出来了");
        assert!(problem.contains(why), "{why}：{problem}");
        assert_eq!(r["text"], "");
    }
}
