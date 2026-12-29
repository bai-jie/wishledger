//! 扫描件都是现做的：把图片放进自己写的 PDF。

use image::{DynamicImage, GrayImage, ImageFormat, Luma, Rgb, RgbImage};
use miniz_oxide::deflate::compress_to_vec_zlib;

use super::{tests::*, *};

const PLAIN: &str = "/ColorSpace/DeviceRGB/BitsPerComponent 8";
/// 占满 600×800 的一页
const FULL: &str = "q 600 0 0 800 0 0 cm /I Do Q";

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<<{dict}/Length {}>>stream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

/// 对象从 1 开始编号，1 是 Catalog。
fn file(objects: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, o) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(o);
        out.extend(b"\nendobj\n");
    }
    let size = objects.len() + 1;
    let end = format!(
        "{table}trailer\n<</Size {size}/Root 1 0 R{trailer}>>\nstartxref\n{}\n%%EOF",
        out.len()
    );
    out.extend(end.bytes());
    out
}

struct Scan {
    image: Vec<u8>,
    content: String,
    page: String,
    resources: String,
    root: String,
    trailer: String,
    more: Vec<Vec<u8>>,
}

impl Scan {
    /// 5 号是图片，6 号起是 `more`。
    fn new(image: Vec<u8>) -> Self {
        Self {
            image,
            content: FULL.into(),
            page: String::new(),
            resources: "/XObject<</I 5 0 R>>".into(),
            root: String::new(),
            trailer: String::new(),
            more: vec![],
        }
    }
    fn file(&self) -> Vec<u8> {
        let mut all = vec![
            format!("<</Type/Catalog/Pages 2 0 R{}>>", self.root).into_bytes(),
            b"<</Type/Pages/Count 1/Kids[3 0 R]/MediaBox[0 0 600 800]>>".to_vec(),
            format!(
                "<</Type/Page/Parent 2 0 R/Contents 4 0 R/Resources<<{}>>{}>>",
                self.resources, self.page
            )
            .into_bytes(),
            stream(
                "/Filter/FlateDecode",
                &compress_to_vec_zlib(self.content.as_bytes(), 6),
            ),
            self.image.clone(),
        ];
        all.extend(self.more.clone());
        file(&all, &self.trailer)
    }
}

fn image(w: u32, h: u32, dict: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}{dict}");
    stream(&head, data)
}

fn jpeg(i: RgbImage) -> Vec<u8> {
    let (w, h) = i.dimensions();
    let data = super::tests::file(i, ImageFormat::Jpeg);
    image(w, h, &format!("{PLAIN}/Filter/DCTDecode"), &data)
}

/// 左上角是红的，600×800。
fn scan() -> Scan {
    Scan::new(jpeg(corner(600, 800)))
}

fn see(raw: &[u8], page: u32) -> Result<(Shrunk, RgbImage), String> {
    let helper = Helper::current().unwrap();
    let r = shrink(Some(&helper), raw, Some(page), LONGEST, 1_000_000, &|| None)
        .map_err(|e| e.message)?;
    let i = image::load_from_memory(&unbase64(&r.data).unwrap()).unwrap();
    Ok((r, i.into_rgb8()))
}

fn seen(s: &Scan) -> (Shrunk, RgbImage) {
    see(&s.file(), 1).unwrap()
}

fn refused(s: &Scan) -> String {
    see(&s.file(), 1).map(|_| ()).unwrap_err()
}

#[test]
fn a_scanned_page_is_its_picture() {
    let (r, i) = seen(&scan());
    assert_eq!((r.width, r.height, r.page_count), (600, 800, Some(1)));
    assert!(is_red(&i[(10, 10)]) && !is_red(&i[(500, 10)]) && !is_red(&i[(10, 700)]));
    // 只有一页；不是 PDF 的不能写第几页；PDF 要写第几页
    let raw = scan().file();
    assert!(see(&raw, 2).unwrap_err().contains("只有 1 页，没有第 2 页"));
    let png = super::tests::file(corner(9, 9), ImageFormat::Png);
    assert!(see(&png, 1).unwrap_err().contains("不是 PDF"));
    assert!(why(&raw).1.contains("要写明看第几页"));
    // 前面多了别的内容
    let late = [&b"junk\n"[..], &raw].concat();
    assert_eq!(see(&late, 1).unwrap().0.width, 600);
}

/// 怎么放、页面怎么转，出来都和看到的一样。
#[test]
fn it_is_turned_the_way_the_page_shows_it() {
    let places = [
        [600, 0, 0, 800, 0, 0],
        [-600, 0, 0, 800, 600, 0],
        [600, 0, 0, -800, 0, 800],
        [-600, 0, 0, -800, 600, 800],
        [0, 800, 600, 0, 0, 0],
        [0, 800, -600, 0, 600, 0],
        [0, -800, 600, 0, 0, 800],
        [0, -800, -600, 0, 600, 800],
    ];
    for m in places {
        for turn in [0, 90, 180, 270, -90] {
            let mut s = scan();
            // 横着放的，像素也是横的
            if m[0] == 0 {
                s.image = jpeg(corner(800, 600));
            }
            s.content = format!("q {} cm /I Do Q", m.map(|n| n.to_string()).join(" "));
            s.page = format!("/Rotate {turn}");
            let (r, i) = seen(&s);
            // 图片左上角附近的一点，在页面上、屏幕上是哪里
            let [a, b, c, d, e, f] = m.map(f64::from);
            let (u, v) = (0.1, 0.9);
            let (x, y) = ((a * u + c * v + e) / 600.0, (b * u + d * v + f) / 800.0);
            let (mut x, mut y) = (x, 1.0 - y);
            for _ in 0..(turn / 90i32).rem_euclid(4) {
                (x, y) = (1.0 - y, x);
            }
            let at = |x: f64, y: f64| {
                let of = |t: f64, n: u32| (t * f64::from(n)) as u32;
                i[(of(x, r.width), of(y, r.height))]
            };
            let sizes = if turn % 180 == 0 {
                (600, 800)
            } else {
                (800, 600)
            };
            assert_eq!((r.width, r.height), sizes, "{m:?} {turn}");
            assert!(is_red(&at(x, y)), "{m:?} {turn}");
            assert!(!is_red(&at(1.0 - x, 1.0 - y)), "{m:?} {turn}");
        }
    }
    // 看 PDF 的程序不管 JPEG 自己写的方向，这里也不管
    let raw = super::tests::file(corner(600, 800), ImageFormat::Jpeg);
    let odd = with_exif(&raw, 6, b"GPS");
    let (r, i) = seen(&Scan::new(image(
        600,
        800,
        &format!("{PLAIN}/Filter/DCTDecode"),
        &odd,
    )));
    assert_eq!((r.width, r.height), (600, 800));
    assert!(is_red(&i[(10, 10)]));
    // 摆正时转了几度的
    let mut s = scan();
    s.content = "q 599 21 -28 799 14 -10 cm /I Do Q".into();
    assert!(refused(&s).contains("露出图片的一部分"));
    s.content = "q 540 19 -25 720 40 30 cm /I Do Q".into();
    assert!(is_red(&seen(&s).1[(10, 10)]));
}

/// 不是 JPEG 的：黑白的、灰的、用颜色表的，压缩前处理过的，黑白反过来的。
#[test]
fn plain_pixels_are_read_too() {
    let zip = |d: &[u8]| compress_to_vec_zlib(d, 6);
    // 左半边黑、右半边白
    let is_half = |s: &Scan| {
        let (_, i) = seen(s);
        assert!(i[(2, 8)][0] < 60 && i[(13, 8)][0] > 200, "{:?}", s.content);
    };
    let square = |dict: &str, data: &[u8]| {
        let mut s = Scan::new(image(
            16,
            16,
            &format!("{dict}/Filter/FlateDecode"),
            &zip(data),
        ));
        s.content = "600 0 0 600 0 100 cm /I Do".into();
        s
    };
    let bits = [0u8, 0xff].repeat(16);
    is_half(&square("/ColorSpace/DeviceGray/BitsPerComponent 1", &bits));
    is_half(
        &square(
            "/ImageMask false/ColorSpace[/ICCBased 6 0 R]/BitsPerComponent 1",
            &bits,
        )
        .with(stream("/N 1", b"")),
    );
    let back = [0xffu8, 0].repeat(16);
    is_half(&square(
        "/ColorSpace/DeviceGray/BitsPerComponent 1/Decode[1 0]",
        &back,
    ));
    is_half(&square(
        "/ColorSpace[/Indexed/DeviceRGB 1<ffffff000000>]/BitsPerComponent 1",
        &back,
    ));
    let rgb: Vec<u8> = (0..256)
        .flat_map(|i| [if i % 16 < 8 { 0 } else { 255 }; 3])
        .collect();
    is_half(&square(PLAIN, &rgb));
    // PNG 的五种处理
    let mut rows = vec![];
    let mut last = vec![0u8; 48];
    for (y, row) in rgb.chunks(48).enumerate() {
        let how = y % 5;
        rows.push(how as u8);
        for i in 0..48 {
            let left = if i < 3 { 0 } else { row[i - 3] };
            let corner = if i < 3 { 0 } else { last[i - 3] };
            let p = i32::from(left) + i32::from(last[i]) - i32::from(corner);
            let near = |v: u8| (p - i32::from(v)).abs();
            let nearest = [left, last[i], corner].into_iter().min_by_key(|v| near(*v));
            rows.push(row[i].wrapping_sub(match how {
                0 => 0,
                1 => left,
                2 => last[i],
                3 => ((u16::from(left) + u16::from(last[i])) / 2) as u8,
                _ => nearest.unwrap(),
            }));
        }
        last = row.to_vec();
    }
    let p = "/DecodeParms<</Predictor 15/Colors 3/Columns 16>>";
    is_half(&square(&format!("{PLAIN}{p}"), &rows));
    // 差一行的不给
    let s = square("/ColorSpace/DeviceGray/BitsPerComponent 1", &bits[2..]);
    assert!(refused(&s).contains("图片不完整"));
    // 点不是正方形的（传真）：和页面上看到的一样宽窄
    let i = GrayImage::from_fn(400, 200, |x, _| Luma([if x < 200 { 0 } else { 255 }]));
    let mut s = Scan::new(image(
        400,
        200,
        "/ColorSpace/DeviceGray/BitsPerComponent 8/Filter/FlateDecode",
        &zip(&i),
    ));
    s.content = "600 0 0 600 0 100 cm /I Do".into();
    let (r, _) = seen(&s);
    assert_eq!((r.width, r.height), (400, 400));
    assert_eq!((r.original_width, r.original_height), (400, 200));
}

impl Scan {
    fn with(mut self, o: Vec<u8>) -> Self {
        self.more.push(o);
        self
    }
}

/// 看不见的字（识别出来的）、被整个盖住的，不要紧；其他只要会漏掉、看错，就不给。
#[test]
fn pages_with_more_than_the_picture_are_refused() {
    let with = |before: &str, after: &str| {
        let mut s = scan();
        s.content = format!("{before}\n{FULL}\n{after}");
        s
    };
    let hidden = "BT 3 Tr /F 12 Tf (hello \\) there) Tj [(a) 3 <4142>] TJ ET";
    for ok in [
        with("", hidden),
        with(hidden, ""),
        with("1 1 1 rg 0 0 600 800 re f", ""),
        with("BT /F 12 Tf (under) Tj ET 0 0 9 9 re f", ""),
        with("0 0 600 800 re W n", ""),
        with("% (comment\n/P <</MCID 0>> BDC", "EMC"),
    ] {
        seen(&ok);
    }
    for after in [
        "BT /F 12 Tf (page 1) Tj ET",
        // 涂掉的：原来的图片里还看得见，更不能给
        "0 g 100 100 200 50 re f",
        "1 g 100 100 200 50 re f",
        "10 10 m 90 90 l S",
        "/S sh",
    ] {
        let m = refused(&with("", after));
        assert!(m.contains("还有字、图形或批注"), "{after}：{m}");
    }
    let smaller = |before: &str| {
        let mut s = scan();
        s.content = format!("{before} q 300 0 0 400 0 0 cm /I Do Q");
        s
    };
    seen(&smaller("1 g 0 0 600 800 re f"));
    assert!(refused(&smaller("BT (title) Tj ET")).contains("还有字、图形或批注"));

    // 批注、盖章；链接、隐藏的不算
    let note = |kind: &str| {
        let mut s = scan();
        s.page = format!("/Annots[<</Subtype/{kind}/Rect[9 9 90 90]/AP<</N 5 0 R>>>>]");
        s
    };
    assert!(refused(&note("Stamp")).contains("还有字、图形或批注"));
    seen(&note("Link"));
    seen(&note("Stamp/F 2"));

    // 拼成的、裁掉的、半透明的
    let cases = [
        (with("", FULL), "几张图片拼成"),
        (with("", "BI /W 1 /H 1 ID x EI"), "几张图片拼成"),
        (with("0 0 300 800 re W n", ""), "露出图片的一部分"),
        (
            with("0 0 m 600 0 l 300 800 l h W n", ""),
            "露出图片的一部分",
        ),
        (with("BT 7 Tr (a) Tj ET", ""), "露出图片的一部分"),
        (with("/G gs", ""), "半透明"),
    ];
    for (mut s, want) in cases {
        s.resources += "/ExtGState<</G<</ca .5>>>>";
        let m = refused(&s);
        assert!(m.contains(want), "{want}：{m}");
    }
    let mut s = scan();
    s.page = "/CropBox[0 0 600 400]".into();
    assert!(refused(&s).contains("露出图片的一部分"));

    // 图层
    let mut s = with("/OC /L BDC", "EMC");
    seen(&s);
    s.root = "/OCProperties<</OCGs[6 0 R]/D<</OFF[6 0 R]>>>>".into();
    assert!(refused(&s.with(b"<</Type/OCG>>".to_vec())).contains("图层"));

    // 套了一层的一样看
    let form = |body: &str| {
        let mut s = scan();
        s.content = "q 2 0 0 2 0 0 cm /X Do Q".into();
        s.resources = "/XObject<</X 6 0 R>>".into();
        let dict = "/Subtype/Form/BBox[0 0 300 400]/Resources<</XObject<</I 5 0 R/X 6 0 R>>>>";
        s.with(stream(dict, body.as_bytes()))
    };
    let half = "q 300 0 0 400 0 0 cm /I Do Q";
    seen(&form(half));
    assert!(refused(&form(&format!("{half} (x) Tj"))).contains("还有字"));
    assert!(refused(&form(&"/X Do ".repeat(50))).contains("太复杂"));
}

#[test]
fn what_cannot_be_taken_out_says_why() {
    let as_is = |dict: &str| {
        let data = super::tests::file(corner(600, 800), ImageFormat::Jpeg);
        Scan::new(image(600, 800, dict, &data))
    };
    let dct = "/Filter/DCTDecode/BitsPerComponent 8/ColorSpace";
    for (dict, want) in [
        (
            "/ColorSpace/DeviceGray/BitsPerComponent 1/Filter/JBIG2Decode",
            "JBIG2",
        ),
        (
            "/ColorSpace/DeviceGray/BitsPerComponent 1/Filter[/CCITTFaxDecode]",
            "CCITT",
        ),
        ("/Filter/JPXDecode", "JPEG 2000"),
        (
            "/ColorSpace/DeviceGray/BitsPerComponent 1/Filter/Other",
            "不支持的压缩方式",
        ),
        ("/ImageMask true/BitsPerComponent 1", "半透明"),
        (&format!("{dct}/DeviceRGB/SMask 5 0 R"), "半透明"),
        (&format!("{dct}/DeviceCMYK"), "CMYK"),
        // 说的和里面的不一样
        (&format!("{dct}/DeviceGray"), "CMYK"),
        (
            &format!("{dct}/DeviceRGB/DecodeParms<</ColorTransform 0>>"),
            "CMYK",
        ),
        (
            &format!("{dct}/DeviceRGB/Decode[0 .5 0 1 0 1]"),
            "存法不支持",
        ),
        (&format!("{PLAIN}/Filter/FlateDecode"), "坏了"),
    ] {
        let m = refused(&as_is(dict));
        assert!(m.contains(want), "{dict}：{m}");
    }
    let huge = image(
        60_000,
        60_000,
        "/ColorSpace/DeviceGray/BitsPerComponent 1",
        b"",
    );
    assert!(refused(&Scan::new(huge)).contains("太大"));
    for (content, want) in [
        ("BT (words) Tj ET", "是文字，不是扫描的图片"),
        ("0 0 9 9 re f", "画出来的图形"),
        ("", "没有图片"),
    ] {
        let mut s = scan();
        s.content = content.into();
        assert!(refused(&s).contains(want));
    }
    let mut s = scan();
    s.trailer = "/Encrypt<</V 1>>".into();
    assert!(refused(&s).contains("加了密"));
    let raw = scan().file();
    for bad in [&raw[..raw.len() - 200], b"%PDF-1.7\nstartxref\n0"] {
        assert!(see(bad, 1).unwrap_err().contains("坏了"));
    }
    // 解出来很大的指令
    let mut s = scan();
    s.content = " ".repeat(60 << 20);
    assert!(refused(&s).contains("解压以后太大"));
    s.content = "q Q ".repeat(1_100_000);
    assert!(refused(&s).contains("太复杂"));
}

/// 新式的目录：对象压缩在一起，目录也是压缩的。以后加的一段算数。
#[test]
fn packed_and_updated_files_are_read() {
    let inner: [&str; 3] = [
        "<</Type/Catalog/Pages 2 0 R>>",
        "<</Type/Pages/Count 2/Kids[3 0 R 3 0 R]/MediaBox[0 0 600 800]>>",
        "<</Type/Page/Contents 4 0 R/Resources<</XObject<</I 5 0 R>>>>>>",
    ];
    let (mut head, mut body) = (String::new(), String::new());
    for (i, o) in inner.iter().enumerate() {
        head += &format!("{} {} ", i + 1, body.len());
        body += &format!("{o} ");
    }
    let zip = |b: &[u8]| compress_to_vec_zlib(b, 6);
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut rows = vec![[0u8, 0, 0, 0, 0, 0]];
    rows.extend((0..3).map(|i| [2, 0, 0, 0, 6, i]));
    let objects = [
        stream("", FULL.as_bytes()),
        jpeg(corner(600, 800)),
        stream(
            &format!("/Type/ObjStm/N 3/First {}/Filter/FlateDecode", head.len()),
            &zip(format!("{head}{body}").as_bytes()),
        ),
    ];
    for (i, o) in objects.iter().enumerate() {
        let at = (out.len() as u32).to_be_bytes();
        rows.push([1, at[0], at[1], at[2], at[3], 0]);
        out.extend(format!("{} 0 obj\n", i + 4).bytes());
        out.extend(o);
        out.extend(b"\nendobj\n");
    }
    let at = out.len();
    let table = stream(
        "/Type/XRef/Size 7/W[1 4 1]/Root 1 0 R/Filter/FlateDecode",
        &zip(&rows.concat()),
    );
    out.extend(b"7 0 obj\n");
    out.extend(table);
    out.extend(format!("\nendobj\nstartxref\n{at}\n%%EOF\n").bytes());
    let (r, i) = see(&out, 2).unwrap();
    assert_eq!(r.page_count, Some(2));
    assert!(is_red(&i[(10, 10)]));

    // 后来把图片换成了全蓝的
    let new = out.len();
    out.extend(b"5 0 obj\n");
    out.extend(jpeg(RgbImage::from_pixel(600, 800, Rgb([0, 0, 255]))));
    let table = out.len() + 8;
    let end = format!(
        "\nendobj\nxref\n5 1\n{new:010} 00000 n \ntrailer\n<</Size 7/Root 1 0 R/Prev {at}>>\nstartxref\n{table}\n%%EOF"
    );
    out.extend(end.bytes());
    assert!(!is_red(&see(&out, 1).unwrap().1[(10, 10)]));
}

/// 逐处改坏的：有结果就行，不能 panic、不能停不下来。
#[test]
fn damaged_files_end_quickly() {
    let i = DynamicImage::from(corner(8, 8)).into_rgb8();
    let mut s = Scan::new(image(
        8,
        8,
        &format!("{PLAIN}/Filter/FlateDecode"),
        &compress_to_vec_zlib(&i, 6),
    ));
    s.page = "/Rotate 90/CropBox[0 0 600 800]/Annots[]".into();
    let raw = s.file();
    assert!(pdf::page(&raw, 1).is_ok());
    let start = std::time::Instant::now();
    let mut seed = 7u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 8) as usize
    };
    for at in 0..raw.len() {
        let mut bad = raw.clone();
        for _ in 0..1 + at % 3 {
            let i = (at + next() % 40).min(raw.len() - 1);
            bad[i] = b"0123456789<>[]()/ R-.\xff\0"[next() % 23];
        }
        let _ = pdf::page(&bad, 1);
        let _ = pdf::page(&raw[..at], 1);
    }
    let deep = [
        b"%PDF-1.7\nxref 0 0 trailer ".to_vec(),
        b"[".repeat(1 << 20),
        b"\nstartxref 9".to_vec(),
    ];
    assert!(pdf::page(&deep.concat(), 1).is_err());
    assert!(start.elapsed() < Duration::from_secs(30));
}
