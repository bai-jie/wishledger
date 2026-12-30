//! 附带的“Word 读取”和“Excel 读取”：用代码造文件，交给它们读，核对读出的内容。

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

const WORD: (&str, &str) = ("docx-reader", "docx.text@1");
const EXCEL: (&str, &str) = ("xlsx-reader", "xlsx.cells@1");

/// 装上 `with` 这个应用，再让另一个应用读出这些文件交给它；`more` 是另外的参数。
/// 每个回复用 `each` 算出一小段，合在一起返回。
pub(super) fn run(with: (&str, &str), files: &[Vec<u8>], more: &str, each: &str) -> RunDetail {
    // 当作应用自己定的：回复原样记账，才看得到读出了什么
    let e = Env::with(|o| {
        o.contracts = Default::default();
        // 这里看读出了什么，不看多快：机器忙时，几个故意做坏的文件就会超过平时的上限
        o.limits.run_time = Duration::from_secs(600);
    });
    e.enable(sample(with.0));
    for (i, f) in files.iter().enumerate() {
        fs::write(e.dl(&format!("{i}.bin")), f).unwrap();
    }
    let body = format!(
        "if (!(await state.get({{ key: 'on' }})).value) {{ await state.set({{ key: 'on', value: true }}); return; }}
         const out = [];
         for (let i = 0; i < {}; i++) {{
           const {{ data }} = await fs.read_raw({{ path: `${{context.settings.folder}}/${{i}}.bin` }});
           const r = await request('{}', {{ file: data {more} }});
           out.push({each});
         }}
         return out.join();",
        files.len(),
        with.1
    );
    let manifest = json!({
        "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
        "permissions": {"fs.read_raw": [{"setting": "folder"}], with.1: true, "state": true},
    });
    let mut user = package("user", 1, manifest, &actor(&body));
    user.contracts = sample(with.0).contracts;
    e.install(user);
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
pub(super) fn read_with(with: (&str, &str), files: &[Vec<u8>], more: &str) -> Vec<Value> {
    let d = run(with, files, more, "''");
    let replies: Vec<_> = d
        .operations
        .iter()
        .filter(|o| o.capability == with.1)
        .map(|o| o.reply.clone().unwrap())
        .collect();
    assert_eq!(replies.len(), files.len());
    replies
}

fn read(files: &[Vec<u8>]) -> Vec<Value> {
    read_with(WORD, files, "")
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
         框外接着\n框里一\n框里二\n汉\n看得见\n☑☐☑\na/b"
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
        "1 处公式写成了一行，复杂的可能不准",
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
        // 跳过一层，那一层也算数过一个
        item(1, 2, "先写"),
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
            "第一条 总则\n1.1 范围\n1.2 期限\n①起\n②止\n不编号\n第二条 租金\n①先写\n2.2 金额\n没有编号\n\
             • 点\n  • 小点\n(a) 一\n(b) 二\n(z) 另起\n(aa) 再下一个\n第三条 x\n"
        ),
        "{s}"
    );
    assert!(s.ends_with("第十条 x\n第十一条 x\n第十二条 x"), "{s}");
}

/// LibreOffice、pandoc 存的文件里真的有的写法。
#[test]
fn word_files_made_by_other_programs() {
    let bullet = |id: u8, mark: &str, font: &str| {
        let more = format!("<w:rPr><w:rFonts w:ascii='{font}'/></w:rPr>");
        format!(
            "<w:abstractNum w:abstractNumId='{id}'>{}</w:abstractNum><w:num w:numId='{id}'><w:abstractNumId w:val='{id}'/></w:num>",
            level(0, "bullet", mark, &more)
        )
    };
    let numbering = w(
        "numbering",
        &[
            bullet(1, " ", ""),
            bullet(2, "☒", ""),
            bullet(3, "\u{f0a8}", "Wingdings"),
            bullet(4, "\u{f0b7}", "Symbol"),
            bullet(5, "\u{f020}", "Symbol"),
        ]
        .concat(),
    );
    let item = |list: u8, s: &str| {
        p(&format!(
            "<w:pPr><w:numPr><w:ilvl w:val='0'/><w:numId w:val='{list}'/></w:numPr></w:pPr>{}",
            t(s)
        ))
    };
    let x = |s: &str| format!("<m:r><m:rPr><m:sty m:val='p'/></m:rPr><m:t>{s}</m:t></m:r>");
    let root = format!(
        "<m:oMathPara><m:oMath>{}<m:f><m:fPr><m:type m:val='bar'/></m:fPr><m:num>{}<m:rad><m:radPr><m:degHide m:val='1'/></m:radPr><m:deg/><m:e><m:sSup><m:e>{}</m:e><m:sup>{}</m:sup></m:sSup>{}</m:e></m:rad></m:num><m:den>{}</m:den></m:f></m:oMath></m:oMathPara>",
        x("x="),
        x("-b±"),
        x("b"),
        x("2"),
        x("-4ac"),
        x("2a")
    );
    let sum = format!(
        "<m:oMath><m:nary><m:naryPr><m:chr m:val='∑'/></m:naryPr><m:sub>{}</m:sub><m:sup>{}</m:sup><m:e><m:d><m:e>{}</m:e></m:d></m:e></m:nary></m:oMath>",
        x("i=1"),
        x("n"),
        x("i")
    );
    let control = "<w:control r:id='c' w:name='CheckBox1'/>";
    let body = [
        item(1, "接着上一项"),
        item(2, "选了"),
        item(3, "没选"),
        item(4, "点"),
        item(5, "LibreOffice 写的空白"),
        p(&root),
        p(&sum),
        p("<m:oMath/>"),
        p(&format!("<w:r><w:pict><v:shape/>{control}</w:pict></w:r><w:r><w:object><v:shape/>{control}</w:object></w:r>")),
    ]
    .concat();
    let r = &read(&[docx(&body, &[("numbering", numbering)])])[0];
    assert_eq!(
        text(r),
        "  接着上一项\n☒ 选了\n☐ 没选\n• 点\n  LibreOffice 写的空白\nx=(-b±√(b^2-4ac))/(2a)\n∑_(i=1)^n (i)"
    );
    assert_eq!(
        r["skipped"],
        json!([
            "2 处公式写成了一行，复杂的可能不准",
            "2 个表单控件（勾选框等）"
        ])
    );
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
        "[注1] 后写的\n[注2] 先写的 footnote\n[尾注1] 先写的 endnote"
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
    let told = run(WORD, &files, "", js);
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

/// 一份 xlsx。`sheets` 是每张工作表的名字、在工作簿里另外的属性、内容；`book` 放在工作簿里的工作表列表前面。
fn xlsx(book: &str, sheets: &[(&str, &str, String)], strings: &str, styles: &str) -> Vec<u8> {
    let x = |root: &str, inside: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><{root} xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{inside}</{root}>"#
        )
    };
    let listed: String = sheets
        .iter()
        .enumerate()
        .map(|(i, (name, more, _))| {
            format!(
                r#"<sheet name="{name}" sheetId="{}" {more} r:id="s{i}"/>"#,
                i + 1
            )
        })
        .collect();
    let book = x("workbook", &format!("{book}<sheets>{listed}</sheets>"));
    let paths: Vec<_> = (0..sheets.len())
        .map(|i| format!("worksheets/s{i}.xml"))
        .collect();
    let ids: Vec<_> = (0..sheets.len()).map(|i| format!("s{i}")).collect();
    let mut to: Vec<_> = ids
        .iter()
        .zip(&paths)
        .map(|(id, p)| (id.as_str(), "worksheet", p.as_str()))
        .collect();
    // 位置可以从最上面写起
    to.extend([
        ("a", "sharedStrings", "/xl/strings.xml"),
        ("b", "styles", "styles.xml"),
    ]);
    let (rels, root) = (
        links(&to),
        links(&[("a", "officeDocument", "xl/workbook.xml")]),
    );
    let sheet_rels = links(&[("c", "comments", "../comments.xml")]);
    let (strings, styles) = (x("sst", strings), x("styleSheet", styles));
    let mut parts: Vec<(String, String)> = vec![
        ("_rels/.rels".into(), root),
        ("xl/workbook.xml".into(), book),
        ("xl/_rels/workbook.xml.rels".into(), rels),
        ("xl/strings.xml".into(), strings),
        ("xl/styles.xml".into(), styles),
        ("xl/worksheets/_rels/s0.xml.rels".into(), sheet_rels),
    ];
    for (path, (_, _, content)) in paths.iter().zip(sheets) {
        parts.push((format!("xl/{path}"), x("worksheet", content)));
    }
    let parts: Vec<_> = parts
        .iter()
        .map(|(n, c)| (n.as_str(), c.as_bytes()))
        .collect();
    zip(&parts)
}

#[test]
fn excel_cells_come_back_as_shown() {
    let formats = [
        ("0", "General"),
        ("14", ""),
        ("22", ""),
        ("10", ""),
        ("164", "yyyy&quot;年&quot;m&quot;月&quot;d&quot;日&quot;"),
        ("165", "[h]:mm:ss"),
        ("166", "h:mm AM/PM"),
        ("167", "[Red]&quot;day&quot; #,##0.00_);\\(#,##0.00\\)"),
        ("168", "[$-804]yyyy/m/d hh:mm"),
    ];
    let own: String = formats[4..]
        .iter()
        .map(|(id, code)| format!(r#"<numFmt numFmtId="{id}" formatCode="{code}"/>"#))
        .collect();
    let used: String = formats
        .iter()
        .map(|(id, _)| format!(r#"<xf numFmtId="{id}"/>"#))
        .collect();
    let styles = format!(
        r#"<numFmts>{own}</numFmts><cellStyleXfs><xf numFmtId="9"/></cellStyleXfs><cellXfs>{used}</cellXfs>"#
    );
    let strings = "<si><t>名称</t></si><si><r><t>两种</t></r><r><rPr/><t xml:space=\"preserve\"> 字体</t></r><rPh><t>zhu</t></rPh></si><si><t>第一行_x000D_\n第二行</t></si>";
    let n = |at: &str, style: u8, v: &str| format!(r#"<c r="{at}" s="{style}"><v>{v}</v></c>"#);
    let rows = [
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="s"><v>1</v></c><c r="D1" t="s"><v>2</v></c><c r="E1" s="1"/></row>"#.to_string(),
        format!("<row r='3' hidden='1'>{}{}{}</row>", n("A3", 0, "0.30000000000000004"), n("B3", 7, "-1234.5"), n("C3", 3, "0.125")),
        format!(
            "<row>{}{}{}{}{}{}</row>",
            n("A4", 1, "46037"), n("B4", 2, "46037.354166666664"), n("C4", 4, "59"), n("D4", 5, "1.5"), n("E4", 6, "0.75001157"), n("F4", 8, "46037.99999999")
        ),
        r#"<row r="5"><c t="b"><v>1</v></c><c t="e"><v>#N/A</v></c><c t="str"><f>A1&amp;"x"</f><v>名称x</v></c><c t="inlineStr"><is><t>直接写</t></is></c><c><f>1+1</f></c><c><f>1+2</f><v></v></c><c t="str"><f>""</f><v></v></c></row>"#.to_string(),
        "<row r='6'><c r='A6' s='1'/></row>".into(),
    ]
    .concat();
    let sheets = [
        (
            "甲 &amp; 乙",
            "",
            format!(
                "<cols><col min='2' max='3' hidden='1'/><col min='5' max='5' width='9'/><col min='6' max='16384' hidden='true'/></cols><sheetData>{rows}</sheetData><drawing r:id='d'/>"
            ),
        ),
        (
            "藏着的",
            r#"state="veryHidden""#,
            format!(
                "<sheetData><row r='2'>{}</row></sheetData>",
                n("B2", 1, "0")
            ),
        ),
    ];
    let files = [
        xlsx("", &sheets, strings, &styles),
        xlsx("<workbookPr date1904='1'/>", &sheets, strings, &styles),
    ];
    let r = &read_with(EXCEL, &files, "")[0];
    assert_eq!(r["problem"], Value::Null, "{r}");
    assert_eq!(
        r["sheets"],
        json!([
            {"name": "甲 & 乙", "hidden": false, "hidden_columns": ["B", "C", "F"], "rows": [
                {"row": 1, "cells": ["名称", "", "两种 字体", "第一行\n第二行"]},
                {"row": 3, "hidden": true, "cells": ["0.3", "-1234.5", "12.5%"]},
                {"row": 4, "cells": ["2026-01-15", "2026-01-15 08:30", "1900-02-28", "36:00", "18:00:01", "2026-01-16 00:00"]},
                {"row": 5, "cells": ["TRUE", "#N/A", "名称x", "直接写"]},
            ]},
            {"name": "藏着的", "hidden": true, "rows": [{"row": 2, "cells": ["", "0"]}]},
        ])
    );
    assert_eq!(
        r["skipped"],
        json!([
            "2 个公式没有存下结果",
            "1 张工作表里有图片、图表或文本框",
            "1 张工作表里有批注"
        ])
    );
    // 从 1904 年数起的，只读一张
    let more = ", sheet: '藏着的'";
    let r = &read_with(EXCEL, &files, more);
    assert_eq!(
        r[1]["sheets"][0]["rows"][0]["cells"],
        json!(["", "1904-01-01"])
    );
    assert_eq!(r[1]["sheets"].as_array().unwrap().len(), 1);
    let r = &read_with(EXCEL, &files[..1], ", sheet: '没有'")[0];
    assert_eq!(r["problem"], "没有叫“没有”的工作表，有：甲 & 乙、藏着的");
}

#[test]
fn excel_files_that_cannot_be_read_say_why() {
    let sheet = |rows: &str| [("一", "", format!("<sheetData>{rows}</sheetData>"))];
    // 每行最右边一格有字：格子不多，空格子很多
    let wide: String = (1..=300)
        .map(|i| format!("<row r='{i}'><c r='XFD{i}'><v>1</v></c></row>"))
        .collect();
    // 字不多，格子太多，一条消息放不下
    let long = "<row><c><v>1</v></c></row>".repeat(39_000);
    let cases = [
        (docx("", &[]), "这是 Word 文件"),
        (xlsx("", &sheet(&wide), "", ""), "内容太多"),
        (xlsx("", &sheet(&long), "", ""), "内容太多"),
        (zip(&[("a.txt", b"a")]), "里面没有工作簿"),
        (b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1".to_vec(), "旧格式"),
        (b"a,b\n1,2".to_vec(), "不是 Excel 文件"),
    ];
    let files: Vec<_> = cases.iter().map(|(f, _)| f.clone()).collect();
    for (r, (_, why)) in read_with(EXCEL, &files, "").iter().zip(&cases) {
        let problem = r["problem"].as_str().unwrap_or("读出来了");
        assert!(problem.contains(why), "{why}：{problem}");
        assert_eq!(r["sheets"], json!([]));
    }
}

/// 从头走一遍：看到新的 Word 文件，交给“Word 读取”，总结后通知。文件和读出的文字不进账本；
/// 要问你时，写明交出的是哪个文件。
#[test]
fn word_digest_reads_and_sums_up_without_recording_the_text() {
    use super::models::Fake;
    use crate::approver::Choice;
    let (f, e) = (Fake::new(), Env::with(can_answer));
    f.add(&e);
    e.enable(sample(WORD.0));
    let file = docx(&p(&t("zqrent 三千元")), &[]);
    fs::write(e.dl("租房.docx"), &file).unwrap();
    fs::write(e.dl("坏的.docx"), "zqbroken 不是 Word").unwrap();
    e.install(sample("word-digest"));
    e.run(Command::SetSettings {
        app: "word-digest".into(),
        values: [("folder".to_string(), "~/Downloads".to_string())].into(),
    });
    e.confirm_permissions("word-digest");
    f.says("租金三千元。");
    let plan = e.preview("word-digest");
    assert_eq!(plan.error, None);
    assert_eq!(
        plan.app_says.as_deref(),
        Some("坏的.docx\n不是 Word 文件（docx）\n\n租房.docx\n租金三千元。")
    );
    let sent = f.asked()[0].body.to_string();
    assert!(sent.contains("zqrent 三千元") && !sent.contains("zqbroken"));
    e.confirm(plan.id);
    let bodies: Vec<_> = plan
        .items
        .iter()
        .map(|i| i.args["body"].as_str().unwrap())
        .collect();
    assert_eq!(bodies, ["不是 Word 文件（docx）", "租金三千元。"]);

    e.run(Command::SetPermission {
        app: "word-digest".into(),
        of: WORD.1.into(),
        choice: Choice::Ask,
        seen: None,
        per_day: None,
        lasts: None,
        only_action: None,
        active: false,
    });
    let pending = std::thread::scope(|s| {
        let run = s.spawn(|| e.trigger("word-digest"));
        let p = wait_pending(&e);
        e.run(answer(&p, false));
        run.join().unwrap();
        p
    });
    // “坏的.docx”排在前面，里面是文字，照样当文字给你看
    assert!(pending.fields[0].decoded && pending.fields[0].binary.is_none());
    fs::remove_file(e.dl("坏的.docx")).unwrap();
    let pending = std::thread::scope(|s| {
        let run = s.spawn(|| e.trigger("word-digest"));
        let p = wait_pending(&e);
        e.run(answer(&p, false));
        run.join().unwrap();
        p
    });
    let b = pending.fields[0].binary.as_ref().unwrap();
    assert_eq!(b.bytes, file.len() as u64);
    assert!(
        b.what.contains("/Downloads/租房.docx 一模一样"),
        "{}",
        b.what
    );

    let mut disk = vec![];
    for f in fs::read_dir(&e.options.data_dir).unwrap() {
        let at = f.unwrap().path();
        if at.is_file() {
            disk.extend(fs::read(at).unwrap());
        }
    }
    let has = |s: &str| disk.windows(s.len()).any(|w| w == s.as_bytes());
    assert!(has(&b.sha256));
    let base64 = crate::builtin::edit::base64(&file);
    assert!(!has("zqrent") && !has("zqbroken") && !has(&base64[200..260]));
}

/// 应用不能引用别的文件，解压和 XML 的代码只好各放一份。
#[test]
fn both_readers_unpack_with_the_same_code() {
    let shared = |app: &str| {
        let main = sample(app).sources["main"].clone();
        let (shared, _) = main.split_once("// ---- 到这里为止相同 ----").unwrap();
        shared.to_string()
    };
    assert!(shared(WORD.0) == shared(EXCEL.0));
}
