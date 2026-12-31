//! 图片都是现做的。

use image::{
    DynamicImage, ExtendedColorType, GrayImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage,
};

use super::*;

pub(super) fn file(i: impl Into<DynamicImage>, f: ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    i.into().write_to(&mut out, f).unwrap();
    out.into_inner()
}

/// 左上角四分之一是红的，其余是蓝的。
pub(super) fn corner(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| match x < w / 2 && y < h / 2 {
        true => Rgb([255, 0, 0]),
        false => Rgb([0, 0, 255]),
    })
}

fn small(raw: &[u8]) -> RequestResult<(Shrunk, RgbImage)> {
    let helper = Helper::current().unwrap();
    let r = shrink(Some(&helper), raw, None, LONGEST, 1_000_000, &|| None)?;
    let jpeg = unbase64(&r.data).unwrap();
    let i = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).unwrap();
    assert_eq!((i.width(), i.height()), (r.width, r.height));
    Ok((r, i.into_rgb8()))
}

pub(super) fn why(raw: &[u8]) -> (ErrorCode, String) {
    let e = small(raw).unwrap_err();
    (e.code, e.message)
}

pub(super) fn is_red(p: &Rgb<u8>) -> bool {
    p[0] > 200 && p[2] < 60
}

/// 在 JPEG 开头放一段 Exif：方向，和另外的文字。
pub(super) fn with_exif(jpeg: &[u8], orientation: u8, more: &[u8]) -> Vec<u8> {
    let mut x = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    x.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
    x.extend(more);
    let mut out = b"\xff\xd8\xff\xe1".to_vec();
    out.extend((x.len() as u16 + 2).to_be_bytes());
    out.extend(x);
    out.extend(&jpeg[2..]);
    out
}

#[test]
fn every_format_becomes_a_small_jpeg() {
    for f in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
        let (r, i) = small(&file(corner(3200, 1800), f)).unwrap();
        let sizes = (r.width, r.height, r.original_width, r.original_height);
        assert_eq!(sizes, (1600, 900, 3200, 1800), "{f:?}");
        assert!(is_red(&i[(10, 10)]) && !is_red(&i[(1000, 10)]), "{f:?}");
        // 小的不放大
        let (r, _) = small(&file(corner(40, 30), f)).unwrap();
        assert_eq!((r.width, r.height), (40, 30));
    }
    // 细长的不会缩成 0
    let (r, _) = small(&file(corner(6000, 2), ImageFormat::Png)).unwrap();
    assert_eq!((r.width, r.height), (1600, 1));
    // 灰度、透明
    let (r, _) = small(&file(GrayImage::new(3000, 3000), ImageFormat::Png)).unwrap();
    assert_eq!((r.width, r.height), (1600, 1600));
    let clear = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
    let (_, i) = small(&file(clear, ImageFormat::Png)).unwrap();
    assert!(i.pixels().all(|p| p[0] > 250), "透明的当成白的");
}

#[test]
fn only_the_first_frame_of_a_gif_is_used() {
    use image::{Frame, codecs::gif::GifEncoder};
    let mut raw = vec![];
    {
        let mut g = GifEncoder::new(&mut raw);
        for c in [[255, 0, 0, 255], [0, 0, 255, 255]] {
            let f = RgbaImage::from_pixel(30, 20, Rgba(c));
            g.encode_frame(Frame::new(f)).unwrap();
        }
    }
    let (_, i) = small(&raw).unwrap();
    assert!(i.pixels().all(is_red));
}

/// 横着拍的照片摆正；位置等附带信息不留下。
#[test]
fn photos_are_turned_and_lose_their_metadata() {
    let jpeg = file(corner(400, 200), ImageFormat::Jpeg);
    let raw = with_exif(&jpeg, 6, b"GPS 31.2304N 121.4737E");
    let (r, i) = small(&raw).unwrap();
    let sizes = (r.width, r.height, r.original_width, r.original_height);
    assert_eq!(sizes, (200, 400, 200, 400));
    // 顺时针转 90 度，左上角到了右上角
    assert!(is_red(&i[(190, 10)]) && !is_red(&i[(10, 10)]) && !is_red(&i[(190, 390)]));
    let out = unbase64(&r.data).unwrap();
    for x in [&b"GPS"[..], b"Exif", b"121."] {
        assert!(!out.windows(x.len()).any(|w| w == x));
    }
    // 原样发给模型的不行，读过的可以
    let e = Picture::read(&base64(&raw), 1_000_000).unwrap_err();
    assert!(e.contains("可能有位置"), "{e}");
    assert!(Picture::read(&r.data, 1_000_000).is_ok());
}

#[test]
fn what_cannot_be_read_says_why() {
    let of = |kind: &[u8]| why(&[b"\0\0\0\x20ftyp", kind, &[0; 40]].concat());
    let (code, m) = of(b"heic");
    assert_eq!(code, ErrorCode::Unsupported);
    let told = if HEIC {
        "这张 HEIC 解不开"
    } else {
        "HEIC（苹果手机默认的照片格式），只能读"
    };
    assert!(m.contains(told), "{m}");
    assert!(of(b"avif").1.contains("AVIF") && of(b"isom").1.contains("视频"));
    assert!(why(b"%PDF-1.7 ...").1.contains("它是 PDF"));
    assert!(why(b"II*\0....").1.contains("TIFF"));
    for raw in [&b""[..], b"hello", b"<svg xmlns='x'/>"] {
        assert!(why(raw).1.contains("不是图片"));
    }
    // 开头对，后面是坏的
    let png = file(corner(300, 300), ImageFormat::Png);
    for raw in [
        &png[..60],
        b"\xff\xd8\xff\xe0\0\x04ab",
        b"GIF89a",
        b"RIFF\x10\0\0\0WEBPVP8 ",
    ] {
        let (code, m) = why(raw);
        assert_eq!(code, ErrorCode::Unsupported, "{m}");
        assert!(m.contains("坏了"), "{m}");
    }
}

/// 自己画的，用 libheif 存的：一整块的、颜色不减半的、切成 6 块又写着要转 90 度的。
const SAMPLES: [(&[u8], (u32, u32)); 3] = [
    (include_bytes!("samples/corner.heic"), (320, 240)),
    (include_bytes!("samples/full-chroma.heic"), (320, 240)),
    (include_bytes!("samples/tiles.heic"), (700, 1100)),
];

#[cfg(not(feature = "heic"))]
#[test]
fn without_heic_it_says_so() {
    for (raw, _) in SAMPLES {
        let (code, m) = why(raw);
        assert_eq!(code, ErrorCode::Unsupported);
        assert!(
            m.contains("它是 HEIC（苹果手机默认的照片格式），只能读 JPEG"),
            "{m}"
        );
    }
}

#[cfg(feature = "heic")]
#[test]
fn heic_photos_are_read_like_others() {
    let [a, b, tiles] = SAMPLES;
    for (raw, size) in [a, b] {
        let (r, i) = small(raw).unwrap();
        assert_eq!((r.width, r.height), size);
        assert_eq!((r.original_width, r.original_height), size);
        assert!(is_red(&i[(10, 10)]) && !is_red(&i[(300, 10)]) && !is_red(&i[(10, 230)]));
        assert!(i[(300, 230)][2] > 200, "{:?}", i[(300, 230)]);
    }
    // 转正了，左上角到了右上角；拍摄的机器、位置不留下
    let (r, i) = small(tiles.0).unwrap();
    assert_eq!((r.original_width, r.original_height), tiles.1);
    assert!(is_red(&i[(r.width - 10, 10)]) && !is_red(&i[(10, 10)]));
    let has = |b: &[u8]| b.windows(10).any(|w| w == b"WLTESTMAKE");
    assert!(has(tiles.0) && !has(&unbase64(&r.data).unwrap()));
    // 缩小
    let helper = Helper::current().unwrap();
    let r = shrink(Some(&helper), tiles.0, None, 200, 1_000_000, &|| None).unwrap();
    assert_eq!(
        (r.height, r.original_width, r.original_height),
        (200, 700, 1100)
    );
    assert!((126..=128).contains(&r.width), "{}", r.width);
}

/// 改坏、截断、说自己很大的：有结果就行，不能 panic、不能停不下来。
#[cfg(feature = "heic")]
#[test]
fn damaged_heic_ends_quickly() {
    let start = std::time::Instant::now();
    for (raw, _) in SAMPLES {
        for at in (0..raw.len()).step_by(3) {
            let mut bad = raw.to_vec();
            bad[at] = [0, 0xff, bad[at] ^ 0x10][at / 3 % 3];
            let _ = heic::open(&bad, 200);
            let _ = heic::open(&raw[..at], 200);
        }
        assert!(heic::open(&raw[..raw.len() / 2], 200).is_err());
        // `ispe` 里写着宽高
        let mut big = raw.to_vec();
        for at in 0..raw.len() - 16 {
            if &raw[at..at + 4] == b"ispe" {
                big[at + 8..at + 16].copy_from_slice(&[0, 0, 0xff, 0xff, 0, 0, 0xff, 0xff]);
            }
        }
        // 只有一整块的，按实际解出来的大小，不信它写的
        let r = heic::open(&big, 200);
        assert!(r.is_err() || r.unwrap().1 == (320, 240));
    }
    assert!(start.elapsed() < Duration::from_secs(60));
}

/// 很小的文件，说自己有很多像素。
#[test]
fn huge_pictures_are_refused_before_decoding() {
    let claims = |w: u32, h: u32, color: ExtendedColorType| {
        let mut out = vec![];
        let e = image::codecs::png::PngEncoder::new(&mut out);
        let bits = u64::from(color.bits_per_pixel());
        // 先写一张 1×1 的，再改开头的宽高
        image::ImageEncoder::write_image(e, &vec![0; bits as usize / 8], 1, 1, color).unwrap();
        out[16..20].copy_from_slice(&w.to_be_bytes());
        out[20..24].copy_from_slice(&h.to_be_bytes());
        let mut crc = !0u32;
        for b in &out[12..29] {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = crc >> 1 ^ (0xedb8_8320 * (crc & 1));
            }
        }
        out[29..33].copy_from_slice(&(!crc).to_be_bytes());
        out
    };
    for (w, h, c) in [
        (60_000, 60_000, ExtendedColorType::Rgb8),
        (6000, 6000, ExtendedColorType::Rgba16),
    ] {
        let m = why(&claims(w, h, c)).1;
        assert!(m.contains("太大") && m.contains(&w.to_string()), "{m}");
    }
}

/// 上限以内最大的，也解得开。
#[test]
fn the_largest_allowed_picture_fits() {
    let raw = file(RgbImage::new(8000, 8000), ImageFormat::Png);
    let (r, _) = small(&raw).unwrap();
    assert_eq!((r.width, r.original_width), (1600, 8000));
}

/// 解码时用光内存：子进程没了，只算这一张读不了，下一张照常。内存上限只在 Linux 上可靠。
#[cfg(target_os = "linux")]
#[test]
fn a_crash_only_loses_this_picture() {
    let raw = file(RgbImage::new(8000, 8000), ImageFormat::Png);
    let job = || ShrinkJob {
        data: base64(&raw),
        page: None,
        longest: LONGEST,
        most: 1_000_000,
    };
    let limits = |memory| SandboxLimits {
        memory,
        message_bytes: 2_000_000,
    };
    let helper = Helper::current().unwrap();
    let go = |memory, time| {
        sandbox::shrink_picture(Some(&helper), job(), &limits(memory), time, &|| None)
    };
    assert_eq!(go(0, TIME).unwrap_err().by, StoppedBy::Limit);
    let e = go(MEMORY, Duration::ZERO).unwrap_err();
    assert_eq!(e.by, StoppedBy::Limit);
    assert!(go(MEMORY, TIME).is_ok());
}

#[test]
fn only_real_pictures_go_to_the_model() {
    let limits = Limits::default();
    let png = base64(&file(corner(300, 200), ImageFormat::Png));
    let all = |v: &[&str]| {
        let v: Vec<_> = v.iter().map(|s| s.to_string()).collect();
        Picture::all(&v, &limits).map_err(|e| e.message)
    };
    let p = &all(&[&png]).unwrap()[0];
    assert_eq!((p.width, p.height, p.tokens()), (300, 200, 80));
    assert!(p.url().starts_with("data:image/png;base64,iVBOR"));
    let gif = base64(b"GIF89a...");
    for (v, want) in [
        (vec![&*png, "AAEC"], "第 2 张图片不能发：不是 JPEG 或 PNG"),
        (vec![&gif], "不是 JPEG 或 PNG"),
        (vec!["不是"], "不是标准的 base64"),
        (vec![&*png; 9], "一次最多发 8 张图片，这里有 9 张"),
    ] {
        let e = all(&v).unwrap_err();
        assert!(e.contains(want), "{e}");
    }
    // 每张、合计多大
    let mut big = unbase64(&png).unwrap();
    let long = |n: usize| [&(n as u32).to_be_bytes()[..], b"abCd", &vec![0; n + 4]].concat();
    big.splice(33..33, long(900_000));
    let big = base64(&big);
    assert!(all(&[&*big; 3]).is_ok());
    let e = all(&[&*big; 4]).unwrap_err();
    assert!(e.contains("一共超过 2.8 MB"), "{e}");
    let mut huge = unbase64(&png).unwrap();
    huge.splice(33..33, long(1_000_000));
    let e = all(&[&base64(&huge)]).unwrap_err();
    assert!(e.contains("超过 1 MB"), "{e}");
}

/// 像用手机拍的：斜着、近大远小、四周暗、有噪点，存成 JPEG。`far` 越大，二维码在照片里越小。
fn snapped(text: &str, w: u32, h: u32, far: f64, blur: f32) -> GrayImage {
    let qr = crate::qr::Qr::new(text).unwrap();
    let (side, cells) = (qr.size as f64, qr.cells.as_bytes());
    let mut seed = 7u32;
    let photo = GrayImage::from_fn(w, h, |x, y| {
        let long = f64::from(w.min(h));
        let (x, y) = (
            (f64::from(x) - f64::from(w) / 2.0) / long,
            (f64::from(y) - f64::from(h) / 2.0) / long,
        );
        let depth = 1.0 + 0.25 * x + 0.15 * y;
        let (sin, cos) = 0.2f64.sin_cos();
        let (u, v) = ((x * cos - y * sin) / depth, (x * sin + y * cos) / depth);
        let at = |n: f64| (n * far + 0.5) * (side + 8.0) - 4.0;
        let (u, v) = (at(u), at(v));
        let paper = (-4.0..side + 4.0).contains(&u) && (-4.0..side + 4.0).contains(&v);
        let inside = (0.0..side).contains(&u) && (0.0..side).contains(&v);
        let dark = inside && cells[v as usize * qr.size + u as usize] == b'1';
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = f64::from(seed >> 27) - 16.0;
        let light = 1.0 - 0.6 * (x * x + y * y);
        let shade = if dark {
            45.0
        } else if paper {
            215.0
        } else {
            90.0
        };
        image::Luma([(shade * light + noise).clamp(0.0, 255.0) as u8])
    });
    image::imageops::blur(&photo, blur)
}

fn read(raw: &[u8]) -> RequestResult<Vec<String>> {
    codes(Some(&Helper::current().unwrap()), raw, &|| None)
}

/// 配对码那么长的一串，从像手机拍的照片里认出来。
#[test]
fn codes_are_read_from_photos() {
    let text = format!("WISHLEDGER:PAIR:{}", "AFU4JULDQ5VH5EKJ".repeat(9));
    for (w, h, far, blur) in [
        (1500, 2000, 1.3, 1.0),
        (3000, 4000, 1.8, 2.5),
        (1200, 900, 1.2, 0.8),
    ] {
        let raw = file(snapped(&text, w, h, far, blur), ImageFormat::Jpeg);
        assert_eq!(read(&raw).unwrap(), [&*text], "{w}×{h}，{far}");
    }
    // 没有二维码、坏的、不是图片
    let none = file(corner(800, 600), ImageFormat::Jpeg);
    assert!(read(&none).unwrap().is_empty());
    assert!(read(&none[..200]).is_err());
    assert!(read(b"hello").is_err());
}
