//! 附带的“PDF 读取”：用代码造文件，交给它读，核对读出的内容。

use super::office::read_with;
use super::*;

const PDF: (&str, &str) = ("pdf-reader", "pdf.text@1");

fn stream(more: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<<{more}/Length {}>>stream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

fn packed(more: &str, data: &[u8]) -> Vec<u8> {
    let z = miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
    stream(&format!("{more}/Filter/FlateDecode"), &z)
}

/// 照编号从 1 起把每一样写成文件，`more` 写在末尾的目录里。
fn file(objects: &[Vec<u8>], more: &str) -> Vec<u8> {
    let (mut out, mut at) = (b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec(), vec![]);
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(o);
        out.extend(b"\nendobj\n");
    }
    let (start, n) = (out.len(), objects.len() + 1);
    out.extend(format!("xref\n0 {n}\n0000000000 65535 f \n").bytes());
    out.extend(
        at.iter()
            .flat_map(|p| format!("{p:010} 00000 n \n").into_bytes()),
    );
    out.extend(
        format!("trailer\n<</Size {n}/Root 1 0 R{more}>>\nstartxref\n{start}\n%%EOF").bytes(),
    );
    out
}

/// 一页一个画法。编号：1 是根，2 是页的列表，3 是共用的资源，之后每页两个，再后面是 `others`，
/// 头一个的编号是 4 + 2 × 页数。
fn pdf_with(pages: &[&[u8]], resources: &str, others: Vec<Vec<u8>>, page: &str) -> Vec<Vec<u8>> {
    let kids: String = (0..pages.len())
        .map(|i| format!("{} 0 R ", 4 + 2 * i))
        .collect();
    let mut all = vec![
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        format!(
            "<</Type/Pages/Count {}/Kids[{kids}]/MediaBox[0 0 600 800]/Resources 3 0 R>>",
            pages.len()
        )
        .into(),
        format!("<<{resources}>>").into(),
    ];
    for (i, p) in pages.iter().enumerate() {
        all.push(
            format!(
                "<</Type/Page/Parent 2 0 R/Contents {} 0 R{page}>>",
                5 + 2 * i
            )
            .into(),
        );
        all.push(packed("", p));
    }
    all.extend(others);
    all
}

/// 只用一种不用嵌入的西文字体的。
const LATIN: &str =
    "/Font<</F<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>>>";

fn plain(pages: &[&[u8]]) -> Vec<u8> {
    file(&pdf_with(pages, LATIN, vec![], ""), "")
}

/// 用 `font` 这个字体、在 y 处写一串十六进制的字节。
fn at(font: &str, x: i32, y: i32, hex: &str) -> String {
    format!("BT /{font} 10 Tf {x} {y} Td <{hex}> Tj ET\n")
}

fn read(files: &[Vec<u8>]) -> Vec<Value> {
    read_with(PDF, files, "")
}

fn page(reply: &Value, n: usize) -> &str {
    assert_eq!(reply["problem"], Value::Null, "{reply}");
    reply["pages"][n]["text"].as_str().unwrap()
}

fn skipped(reply: &Value) -> String {
    let all = reply["skipped"].as_array().unwrap();
    let all: Vec<_> = all.iter().map(|s| s.as_str().unwrap()).collect();
    all.join("；")
}

#[test]
fn pdf_lines_follow_where_things_are_drawn() {
    let table = b"BT /F 10 Tf 1 0 0 1 50 700 Tm (Rent) Tj 1 0 0 1 50 685 Tm (Deposit) Tj ET
        BT /F 10 Tf 1 0 0 1 300 700 Tm (3000) Tj 1 0 0 1 300 685 Tm (6000) Tj ET
        BT /F 10 Tf 50 750 Td [(He) 20 (llo) -400 (wor) -10 (ld)] TJ ET
        BT /F 10 Tf 50 750 Td (Hello) Tj ET % same place twice, for bold";
    // 两栏各 8 行，先画右边的
    let mut two = String::new();
    for (x, side) in [(320, "right"), (50, "left")] {
        for i in 0..8 {
            two += &format!(
                "BT /F 10 Tf {x} {} Td ({side} line {i} goes on until the end of the column) Tj ET\n",
                700 - i * 12
            );
        }
    }
    // 旋转 90 度的一句；看不见的字；内联图片里碰巧像指令的字节
    let odd = b"BT /F 10 Tf 0 1 -1 0 500 100 Tm (Sideways) Tj ET BT /F 10 Tf 50 700 Td (caf\\351 \\200 \\(5\\)) Tj ET
        q 9 0 0 9 0 0 cm BI /W 8 /H 1 /BPC 8 /CS /G ID (no) Tj\xff EI Q
        BT /F 10 Tf 12 TL 50 600 Td (one) Tj T* (two) Tj (three) ' ET";
    let r = &read(&[plain(&[table, two.as_bytes(), odd, b""])])[0];
    assert_eq!(page(r, 0), "Hello world\n\nRent\t3000\nDeposit\t6000");
    let text = page(r, 1);
    assert!(text.starts_with("left line 0 goes on until the end of the column\nleft line 1"));
    assert!(text.find("left line 7").unwrap() < text.find("right line 0").unwrap());
    assert_eq!(page(r, 2), "café € (5)\n\none\ntwo\nthree\n\nSideways");
    assert_eq!((page(r, 3), &r["pages"][3]["problem"]), ("", &Value::Null));
    assert_eq!(r["page_count"], 4);
    assert_eq!(skipped(r), "1 张图片");

    let some = read_with(PDF, &[plain(&[b"", b"", odd])], ", first: 2, last: 2");
    assert_eq!(some[0]["pages"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&some[0]["pages"][0]["page"], &some[0]["page_count"]),
        (&json!(2), &json!(3))
    );
}

/// 中文字体的各种编码。认不出来的要直说，不给乱码。
#[test]
fn pdf_characters_are_decoded_or_said_to_be_unknown() {
    let font = |encoding: &str, order: &str, more: &str| {
        format!(
            "<</Type/Font/Subtype/Type0/BaseFont/X/Encoding{encoding}{more}/DescendantFonts[<</Subtype/CIDFontType2/BaseFont/X
              /CIDSystemInfo<</Registry(Adobe)/Ordering({order})/Supplement 0>>>>]>>"
        )
    };
    // 对照表里：单个的、连续的、列出来的、一个变两个的、部首、私有区的圆点
    let map = b"/CIDInit /ProcSet findresource begin begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange
        2 beginbfchar <0001> <79DF> <0002> <00660069> endbfchar
        3 beginbfrange <0010> <0012> <4E00> <0020> <0021> [<91D1> <2F24>] <0030> <0030> <F0B7> endbfrange endcmap";
    let fonts = [
        ("A", font("/Identity-H", "Identity", "/ToUnicode 6 0 R")),
        ("B", font("/GBK-EUC-H", "GB1", "")),
        ("C", font("/UniGB-UCS2-H", "GB1", "")),
        ("D", font("/Identity-H", "GB1", "")),
        ("E", font("/Identity-H", "Identity", "")),
        ("G", font("/UniGB-UTF16-V", "GB1", "")),
        ("H", font("/90ms-RKSJ-H", "Japan1", "")),
        (
            "S",
            "<</Type/Font/Subtype/Type3/FontMatrix[.001 0 0 .001 0 0]/Encoding<</Differences[1/eacute/uni79DF/ffi/afii10017/g77]>>>>".into(),
        ),
    ];
    let all: String = (fonts.iter()).map(|(n, f)| format!("/{n} {f}")).collect();
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
    let gbk = |s: &str| hex(&encoding_rs::GBK.encode(s).0);
    let ucs = |s: &str| {
        s.encode_utf16()
            .map(|c| format!("{c:04X}"))
            .collect::<String>()
    };
    let good = [
        at("A", 50, 700, "000100020010001100120020002100300001"),
        at("B", 50, 680, &gbk("租金 3000 元，镕喆壹貳")),
        at("C", 50, 660, &ucs("租金")),
        // Adobe-GB1：空格 1，“啊” 940，“一” 4162
        at("D", 50, 640, "03AC0001"),
        at("S", 50, 620, "01020304"),
        at("G", 500, 700, &ucs("竖着")),
    ]
    .concat();
    let build = |pages: &[&[u8]]| {
        let n = 4 + 2 * pages.len();
        let all = all.replace("6 0 R", &format!("{n} 0 R"));
        file(
            &pdf_with(pages, &format!("/Font<<{all}>>"), vec![packed("", map)], ""),
            "",
        )
    };
    let bad = at("E", 50, 700, "00010002");
    let few = at("A", 50, 700, "000100100011001200200021007700010001");
    let strange = [at("S", 50, 700, "0505"), at("H", 50, 600, "88EA")].concat();
    let r = &read(&[build(&[
        good.as_bytes(),
        bad.as_bytes(),
        few.as_bytes(),
        strange.as_bytes(),
    ])])[0];
    assert_eq!(
        page(r, 0),
        "租fi一丁丂金大•租\n\n租金 3000 元，镕喆壹貳\n\n租金\n\n啊\n\né租ffiА\n\n竖着"
    );
    assert_eq!(page(r, 1), "");
    assert_eq!(page(r, 2), "租一丁丂金大\u{fffd}租租");
    assert_eq!(page(r, 3), "");
    let said = skipped(r);
    assert!(said.contains("第 2、4 页：字的编码认不出来"), "{said}");
    assert!(said.contains("第 3 页有 1 个字认不出来"), "{said}");
}

/// 文件的各种写法：压缩成包的、目录坏了的、图层、表单、扫描件上看不见的字。
#[test]
fn pdf_files_made_by_other_programs() {
    let hello = b"BT /F 10 Tf 50 700 Td (Hello) Tj ET";
    let good = plain(&[hello]);
    // 目录指到别处；整个目录没了；长度写错
    let cut = |f: &[u8], what: &[u8]| f.windows(what.len()).position(|w| w == what).unwrap();
    let mut shifted = good.clone();
    shifted.splice(9..9, b"% one more line\n".iter().copied());
    let headless = good[..cut(&good, b"xref")].to_vec();
    let before = [b"junk before\n".to_vec(), good.clone()].concat();
    let mut objects = pdf_with(&[b""], LATIN, vec![], "");
    objects[4] = [&b"<</Length 3>>stream\n"[..], hello, b"\nendstream"].concat();
    let wrong_length = file(&objects, "");

    // 除了画法，都放进一个包里，目录也是压缩的，带按行预测
    let inner = [
        "<</Type/Catalog/Pages 2 0 R>>",
        "<</Type/Pages/Count 1/Kids[3 0 R]>>",
        &format!("<</Type/Page/Parent 2 0 R/Contents 5 0 R/Resources<<{LATIN}>>>>"),
    ];
    let (mut heads, mut bodies) = (String::new(), String::new());
    for (i, s) in inner.iter().enumerate() {
        heads += &format!("{} {} ", i + 1, bodies.len());
        bodies += &format!("{s} ");
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut places = vec![];
    for (n, o) in [
        (
            4,
            packed(
                &format!("/Type/ObjStm/N 3/First {}", heads.len()),
                format!("{heads}{bodies}").as_bytes(),
            ),
        ),
        (5, packed("", hello)),
    ] {
        places.push(out.len());
        out.extend(
            format!("{n} 0 obj\n")
                .bytes()
                .chain(o)
                .chain(*b"\nendobj\n"),
        );
    }
    let start = out.len();
    let rows = [
        (0, 0, 0),
        (2, 4, 0),
        (2, 4, 1),
        (2, 4, 2),
        (1, places[0], 0),
        (1, places[1], 0),
        (1, start, 0),
    ];
    let (mut table, mut last) = (vec![], [0u8; 4]);
    for (kind, at, i) in rows {
        let row = [kind, (at >> 8) as u8, at as u8, i];
        table.push(2);
        table.extend(row.iter().zip(last).map(|(a, b)| a.wrapping_sub(b)));
        last = row;
    }
    out.extend(b"6 0 obj\n");
    out.extend(packed(
        "/Type/XRef/Size 7/W[1 2 1]/Root 1 0 R/DecodeParms<</Predictor 12/Columns 4>>",
        &table,
    ));
    out.extend(format!("\nendobj\nstartxref\n{start}\n%%EOF").bytes());

    let replies = read(&[good, shifted, headless, before, wrong_length, out]);
    for (i, r) in replies.iter().enumerate() {
        assert_eq!(page(r, 0), "Hello", "第 {i} 个");
    }

    // 图层关着的、画在另一份画法里的、表单里填的、写明了文字的
    let drawn = b"/OC /Off BDC BT /F 10 Tf 50 500 Td (hidden layer) Tj ET EMC /X Do
        /Span <</ActualText <FEFF79DF>>> BDC BT /F 10 Tf 50 600 Td (xx) Tj ET EMC";
    let resources = format!("{LATIN}/Properties<</Off 6 0 R>>/XObject<</X 7 0 R>>");
    let filled = b"BT /F 10 Tf 2 2 Td (filled in) Tj ET";
    let others = vec![
        b"<</Type/OCG/Name(x)>>".to_vec(),
        packed(
            &format!("/Type/XObject/Subtype/Form/Matrix[1 0 0 1 0 100]/Resources<<{LATIN}>>"),
            b"BT /F 10 Tf 50 600 Td (Hello) Tj ET",
        ),
        packed(
            &format!("/Subtype/Form/BBox[0 0 90 12]/Resources<<{LATIN}>>"),
            filled,
        ),
    ];
    let annots = "/Annots[<</Subtype/Widget/Rect[50 400 140 412]/AP<</N 8 0 R>>>><</Subtype/Widget/F 2/Rect[50 300 140 312]/AP<</N 8 0 R>>>>]";
    let mut objects = pdf_with(&[drawn], &resources, others, annots);
    objects[0] =
        b"<</Type/Catalog/Pages 2 0 R/OCProperties<</OCGs[6 0 R]/D<</OFF[6 0 R]>>>>>>".to_vec();
    // 扫描后识别的：大图上盖着看不见的字
    let image = stream(
        "/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceGray",
        b"\0",
    );
    let scan = b"q 600 0 0 800 0 0 cm /X Do Q";
    let over = [&scan[..], b" BT 3 Tr /F 10 Tf 50 700 Td (recognized) Tj ET"].concat();
    let both = file(
        &pdf_with(
            &[&over, scan],
            &format!("{LATIN}/XObject<</X 8 0 R>>"),
            vec![image.clone()],
            "",
        ),
        "",
    );
    let r = read(&[file(&objects, ""), both]);
    assert_eq!(page(&r[0], 0), "Hello\n\n租\n\nfilled in");
    assert_eq!(page(&r[1], 0), "recognized");
    let said = skipped(&r[1]);
    assert!(
        said.contains("第 2 页：没有文字层，多半是扫描的图片"),
        "{said}"
    );
    assert!(said.contains("第 1 页的文字是看不见的文字层"), "{said}");
}

/// 整个读不了的都说明原因。坏文件和故意做坏的不能让它卡住，也不能用光内存。
#[test]
fn pdf_files_that_cannot_be_read_say_why() {
    let hello: &[u8] = b"BT /F 10 Tf 50 700 Td (Hello) Tj ET";
    let good = plain(&[hello]);
    let image = |page: &str| {
        pdf_with(
            &[b"q 600 0 0 800 0 0 cm /X Do Q"],
            &format!("/XObject<</X 6 0 R>>{page}"),
            vec![stream("/Subtype/Image/Width 1/Height 1", b"\0")],
            "",
        )
    };
    let shapes = "0 0 m 9 9 l S\n".repeat(50);
    // 一个压缩包里解出很多；几层压缩
    let spaces = vec![b' '; 40 << 20];
    let once = miniz_oxide::deflate::compress_to_vec_zlib(&spaces, 9);
    let twice = {
        let mut o = pdf_with(&[b""], LATIN, vec![], "");
        o[4] = stream(
            "/Filter[/FlateDecode/FlateDecode]",
            &miniz_oxide::deflate::compress_to_vec_zlib(&once, 9),
        );
        file(&o, "")
    };
    // 自己画自己，每层画很多次
    let nested = |body: &str| {
        let form = packed("/Subtype/Form/Resources 3 0 R", body.as_bytes());
        file(
            &pdf_with(&[body.as_bytes()], "/XObject<</X 6 0 R>>", vec![form], ""),
            "",
        )
    };
    // 页的列表指着自己
    let mut looped = pdf_with(&[hello], LATIN, vec![], "");
    looped[1] = b"<</Type/Pages/Count 1/Kids[2 0 R 2 0 R]>>".to_vec();
    let many_marks = "(aaaaaaaa) Tj ".repeat(900_000);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![], "文件是空的"),
        ("只是一段文字".into(), "不是 PDF 文件"),
        (b"PK\x03\x04....".to_vec(), "可能是 Word"),
        (
            file(
                &pdf_with(&[hello], LATIN, vec![b"<</Filter/Other/V 1>>".to_vec()], ""),
                "/Encrypt 6 0 R",
            ),
            "要用证书",
        ),
        (
            file(&pdf_with(&[hello], LATIN, vec![], ""), "/Encrypt 9 0 R"),
            "加密的参数不对",
        ),
        (good[..60].to_vec(), "找不到里面的页"),
        (file(&looped, ""), "找不到里面的页"),
        (file(&image(""), ""), "文字识别（OCR）"),
        (plain(&[shapes.as_bytes()]), "字可能画成了图形"),
        (plain(&[&spaces]), "解压后超过 16 MB"),
        (twice, "解压后超过 16 MB"),
        (nested(&"/X Do ".repeat(50)), "内容太复杂"),
        (
            plain(&[format!("BT /F 9 Tf {many_marks}").as_bytes()]),
            "内容太复杂",
        ),
    ];
    // 有几个很费时间，放在一次运行里，慢的机器上会超过一次运行的上限
    for cases in cases.chunks(3) {
        let files: Vec<_> = cases.iter().map(|(f, _)| f.clone()).collect();
        for (r, (_, why)) in read(&files).iter().zip(cases) {
            let problem = r["problem"].as_str().unwrap_or("读出来了");
            assert!(problem.contains(why), "{why}：{problem}");
            assert_eq!(r["pages"], json!([]));
        }
    }

    // 套得很深、数字很怪、断在半路的，都有回复就行，不管读出多少
    let mut odd: Vec<Vec<u8>> = [
        "[".repeat(100_000),
        "<<".repeat(100_000),
        "(".repeat(100_000),
        "q ".repeat(100_000),
        "1e9999 -.-5 +-3 9999999999999999999999999999 cm BT /F 1e30 Tf (a) Tj ET".into(),
        "BI ID ".repeat(20_000),
    ]
    .iter()
    .map(|s| plain(&[s.as_bytes()]))
    .collect();
    odd.push(nested("/X Do"));
    // 每隔一段改坏一个字节
    for i in (20..good.len()).step_by(37) {
        let mut f = good.clone();
        f[i] ^= 0x15;
        odd.push(f);
    }
    for r in read(&odd) {
        assert!(
            r["problem"].is_string() || r["page_count"].as_u64().unwrap() > 0,
            "{r}"
        );
    }
}

/// 夹着几个看不见的字的，要知道是哪一页。
#[test]
fn pdf_unseen_text_is_counted_page_by_page() {
    let some =
        b"BT /F 10 Tf 50 700 Td (Total 3000 yuan) Tj ET BT 3 Tr /F 10 Tf 50 600 Td (say 9) Tj ET";
    let r = &read(&[plain(&[b"BT /F 10 Tf 50 700 Td (Hello) Tj ET", some])])[0];
    assert_eq!(page(r, 1), "Total 3000 yuan\n\nsay 9");
    assert_eq!(
        (&r["pages"][0]["hidden"], &r["pages"][1]["hidden"]),
        (&json!(0), &json!(4))
    );
    assert_eq!(
        skipped(r),
        "第 2 页有看不见的字，也读了，可能是有人藏在里面的"
    );
}

/// 约定例子里的那份合同，用 qpdf 12 加密的：`--encrypt 用户密码 own 位数`，加 `--static-id --static-aes-iv`。
macro_rules! locked {
    ($($name:literal)*) => { [$(($name, include_bytes!(concat!("pdf/", $name, ".pdf")).to_vec())),*] };
}

#[test]
fn pdf_files_locked_without_a_password_are_read() {
    let open = locked!["rc4-40" "rc4-128" "aes-128" "aes-256" "aes-256-r5"];
    let files: Vec<_> = open.iter().map(|(_, f)| f.clone()).collect();
    for (r, (name, _)) in read(&files).iter().zip(&open) {
        assert_eq!(
            page(r, 0),
            "房屋租赁合同\n\n月租金\t3000 元\n\n租期一年。",
            "{name}"
        );
    }

    // 不许复制的、要密码的
    let shut = locked!["no-copy-128" "no-copy-256" "password-128" "password-256"];
    let mut cases: Vec<(String, Vec<u8>, &str)> = shut
        .into_iter()
        .map(|(n, f)| {
            (
                n.to_string(),
                f,
                if n.starts_with("no") {
                    "不许复制"
                } else {
                    "要密码"
                },
            )
        })
        .collect();
    // 加密的参数被改过的
    let get = |name: &str| open.iter().find(|(n, _)| *n == name).unwrap().1.clone();
    let change = |f: Vec<u8>, a: &str, b: &str| {
        let at = f.windows(a.len()).position(|w| w == a.as_bytes()).expect(a);
        [&f[..at], b.as_bytes(), &f[at + a.len()..]].concat()
    };
    for (name, a, b, why) in [
        ("aes-256-r5", "/V 5", "/V 9", "不认识"),
        ("aes-256-r5", "/R 5", "/R 7", "不认识"),
        ("aes-256-r5", "/R 5", "/R 6", "要密码"),
        ("aes-256-r5", "/StmF /StdCF", "/StmF /Other", "不认识"),
        ("aes-256-r5", "/Perms <", "/Perms <00", "参数不对"),
        ("aes-256-r5", "/UE <", "/UE <> /X <", "参数不对"),
        ("rc4-128", "/Length 128", "/Length 0", "参数不对"),
        ("rc4-128", "/Length 128", "/Length 99999999999", "参数不对"),
        ("rc4-128", "/O <", "/O <> /X <", "参数不对"),
        ("rc4-128", "/P ", "/P 1", "要密码"),
        ("rc4-128", "/ID [", "/ID 5 /X [", "要密码"),
        ("rc4-128", "/Encrypt 7 0 R", "/Encrypt 1 0 R", "要用证书"),
    ] {
        cases.push((format!("{name} {a} → {b}"), change(get(name), a, b), why));
    }
    // 里外写的权限不一样，照严的
    cases.push(("外面改成许可".into(), shut_copy(), "不许复制"));
    let files: Vec<_> = cases.iter().map(|(_, f, _)| f.clone()).collect();
    for (r, (name, _, why)) in read(&files).iter().zip(&cases) {
        let problem = r["problem"].as_str().unwrap_or("读出来了");
        assert!(problem.contains(why), "{name}，{why}：{problem}");
    }

    // 逐处改坏：都要有回复
    let mut odd = vec![];
    for (_, f) in &open {
        for i in (20..f.len()).step_by(41) {
            let mut f = f.clone();
            f[i] ^= 0x15;
            odd.push(f);
        }
    }
    for r in read(&odd) {
        assert!(
            r["problem"].is_string() || r["page_count"].as_u64().unwrap() > 0,
            "{r}"
        );
    }
}

/// 不许复制的 AES-256，把没有加密的那份权限改成全都许可。
fn shut_copy() -> Vec<u8> {
    let f = include_bytes!("pdf/no-copy-256.pdf");
    let at = f.windows(3).position(|w| w == b"/P ").unwrap();
    let end = at
        + 3
        + f[at + 3..]
            .iter()
            .position(|c| !b"-0123456789".contains(c))
            .unwrap();
    [&f[..at], b"/P -4", &f[end..]].concat()
}

/// 文件和读出的文字不进账本；要问你时，写明交出的是哪个文件，全是文字的 PDF 也一样。
#[test]
fn pdf_text_is_not_recorded_and_the_file_is_named() {
    use crate::approver::Choice;
    let e = Env::with(can_answer);
    e.enable(sample(PDF.0));
    let mut objects = pdf_with(&[b""], LATIN, vec![], "");
    objects[4] = stream("", b"BT /F 10 Tf 50 700 Td (zqrent 3000) Tj ET");
    let file: Vec<u8> = file(&objects, "")
        .into_iter()
        .filter(u8::is_ascii)
        .collect();
    fs::write(e.dl("租房.pdf"), &file).unwrap();
    let body =
        "const { data } = await fs.read_raw({ path: `${context.settings.folder}/租房.pdf` });
        const r = await request('pdf.text@1', { file: data });
        return `${r.pages.length} 页，${r.pages[0].text.length}`;";
    let mut user = package(
        "user",
        1,
        json!({
            "settings": {"folder": {"title": "文件夹", "type": "folder", "required": true}},
            "permissions": {"fs.read_raw": [{"setting": "folder"}], PDF.1: true},
        }),
        &actor(body),
    );
    user.contracts = sample(PDF.0).contracts;
    e.install(user);
    e.run(Command::SetSettings {
        app: "user".into(),
        values: [("folder".to_string(), "~/Downloads".to_string())].into(),
    });
    e.finish_pending("user");
    let d = e.trigger("user");
    assert_eq!(d.entry.error, None);
    assert_eq!(d.entry.app_says.as_deref(), Some("1 页，11"));
    e.run(Command::SetPermission {
        app: "user".into(),
        of: PDF.1.into(),
        choice: Choice::Ask,
        seen: None,
    });
    let pending = std::thread::scope(|s| {
        let run = s.spawn(|| e.trigger("user"));
        let p = wait_pending(&e);
        e.run(answer(&p, false));
        run.join().unwrap();
        p
    });
    let b = pending.fields[0].binary.as_ref().unwrap();
    assert!(
        b.what.contains("/Downloads/租房.pdf 一模一样"),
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
    assert!(has(&b.sha256) && !has("zqrent"));
    assert!(!has(&crate::builtin::edit::base64(&file)[200..260]));
}
