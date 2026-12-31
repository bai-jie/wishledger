//! 子进程里的一侧，已经放弃了系统权限。

use std::io::Cursor;

use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, Rgb, RgbImage,
    codecs::jpeg::JpegEncoder, imageops::FilterType, metadata::Orientation,
};

use super::{
    CodesJob, MAX_DECODED, MAX_PIXELS, MEMORY, Missing, ShrinkJob, Shrunk, overlay,
    pdf::{self, Kind, Page},
};
use crate::{builtin::edit::base64, contract_value::unbase64};

const BROKEN: &str = "这张图片坏了，解不开";

/// 返回 JSON 文字。
pub(crate) fn run(job: &ShrinkJob) -> Result<String, String> {
    // 解码的库遇到想不到的内容可能 panic
    let out = std::panic::catch_unwind(|| shrink(job)).unwrap_or(Err(BROKEN.into()))?;
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

/// 照片里的二维码各写着什么，返回 JSON 文字。
pub(crate) fn codes(job: &CodesJob) -> Result<String, String> {
    let out = std::panic::catch_unwind(|| read_codes(job)).unwrap_or(Err(BROKEN.into()))?;
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

/// 依次缩到长边这么多像素去找：手机照片原样大小时噪点多，反而认不出；离得远的码小，要大一些的。
const SIDES: [u32; 4] = [1200, 700, 2000, 3200];

fn read_codes(job: &CodesJob) -> Result<Vec<String>, String> {
    let raw = unbase64(&job.data).ok_or(BROKEN)?;
    // 转没转正都认得出，只有左右反了的认不出
    #[cfg(feature = "heic")]
    let heic = super::is_heic(&raw).then(|| super::heic::open(&raw, SIDES[3]));
    #[cfg(not(feature = "heic"))]
    let heic = None::<Result<(DynamicImage, ()), String>>;
    let (image, turned) = match heic {
        Some(opened) => (opened?.0, Orientation::NoTransforms),
        None => decode(&raw, image::guess_format(&raw).map_err(|_| BROKEN)?)?,
    };
    let mut image = DynamicImage::ImageRgb8(flat(image)).into_luma8();
    let mirrored = matches!(
        turned,
        Orientation::FlipHorizontal
            | Orientation::FlipVertical
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    if mirrored {
        image = image::imageops::flip_horizontal(&image);
    }
    let whole = image.width().max(image.height());
    let mut last = 0;
    for side in SIDES {
        let side = side.min(whole);
        if side == last {
            continue;
        }
        last = side;
        let to = |n: u32| (u64::from(n) * u64::from(side) / u64::from(whole)).max(1) as u32;
        let small = image::imageops::thumbnail(&image, to(image.width()), to(image.height()));
        let (w, h) = (small.width() as usize, small.height() as usize);
        let shade = |x: usize, y: usize| small.get_pixel(x as u32, y as u32).0[0];
        let mut found = rqrr::PreparedImage::prepare_from_greyscale(w, h, shade);
        let all: Vec<_> = (found.detect_grids().iter())
            .filter_map(|g| g.decode().ok())
            .map(|(_, text)| text)
            .collect();
        if !all.is_empty() {
            return Ok(all);
        }
    }
    Ok(vec![])
}

fn shrink(job: &ShrinkJob) -> Result<Shrunk, String> {
    let broken = |_| BROKEN.to_string();
    let raw = unbase64(&job.data).ok_or(BROKEN)?;
    let Some(n) = job.page else {
        #[cfg(feature = "heic")]
        if super::is_heic(&raw) {
            let (image, whole) = super::heic::open(&raw, job.longest)?;
            let mut out = finish(job, image, Orientation::NoTransforms, None, None)?;
            (out.original_width, out.original_height) = whole;
            return Ok(out);
        }
        let format = image::guess_format(&raw).map_err(broken)?;
        let (image, turned) = decode(&raw, format)?;
        return finish(job, image, turned, None, None);
    };
    let why = |e| format!("取不出第 {n} 页的图片：{e}");
    let p = match pdf::page(&raw, n).map_err(why)? {
        Page::Scan(p) => p,
        Page::Layers(l) => {
            let (pages, o) = (l.pages, overlay::draw(raw, n, l, job.longest).map_err(why)?);
            let mut out = finish(
                job,
                o.image.into(),
                Orientation::NoTransforms,
                None,
                Some(pages),
            )?;
            (out.original_width, out.original_height) = o.original;
            out.missing = o.missing;
            return Ok(out);
        }
    };
    let mut image = match p.image {
        Kind::Raw(i) => i,
        Kind::Jpeg(b) => decode(&b, ImageFormat::Jpeg)?.0,
    };
    if p.inverted {
        image.invert();
    }
    finish(job, image, p.turned, Some(p.shape), Some(p.pages))
}

/// 解开一张，和它自己写的该怎么转。
fn decode(raw: &[u8], format: ImageFormat) -> Result<(DynamicImage, Orientation), String> {
    let broken = |_| BROKEN.to_string();
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MEMORY as u64);
    reader.limits(limits);
    // 会动的只取第一帧
    let mut decoder = reader.into_decoder().map_err(broken)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(BROKEN.into());
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS || decoder.total_bytes() > MAX_DECODED {
        return Err(format!("这张图片太大：{width}×{height}，解开要用太多内存"));
    }
    let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    Ok((DynamicImage::from_decoder(decoder).map_err(broken)?, turned))
}

/// 缩小、转正、重新编码。`shape`：看起来宽是高的几倍，和像素不一样时（传真的点不是正方形）照它改。
fn finish(
    job: &ShrinkJob,
    mut image: DynamicImage,
    turned: Orientation,
    shape: Option<f64>,
    page_count: Option<u32>,
) -> Result<Shrunk, String> {
    let (width, height) = (image.width(), image.height());
    let (mut wide, mut high) = (f64::from(width), f64::from(height));
    let off = shape.map_or(1.0, |s| s / (wide / high));
    if !(0.2..=5.0).contains(&off) {
        return Err("这一页的图片拉得太长，取不准".into());
    }
    if !(0.98..=1.02).contains(&off) {
        wide *= off.max(1.0);
        high /= off.min(1.0);
    }
    let scale = (f64::from(job.longest) / wide.max(high)).min(1.0);
    let to = |n: f64| ((n * scale).round() as u32).max(1);
    let (w, h) = (to(wide), to(high));
    if (w, h) != (width, height) {
        // 缩得多时先粗略缩到两倍大：直接细缩要多用几倍内存
        if width > w * 4 && height > h * 2 {
            image = image.thumbnail_exact(w * 2, h * 2);
        }
        image = image.resize_exact(w, h, FilterType::CatmullRom);
    }
    let mut image = DynamicImage::ImageRgb8(flat(image));
    image.apply_orientation(turned);
    let (original_width, original_height) = match sideways(turned) {
        true => (height, width),
        false => (width, height),
    };
    for quality in [85, 70, 50, 30] {
        let mut out = vec![];
        (JpegEncoder::new_with_quality(&mut out, quality).encode_image(&image))
            .map_err(|_| "缩小后存不成图片")?;
        if out.len() as u64 <= job.most {
            return Ok(Shrunk {
                data: base64(&out),
                width: image.width(),
                height: image.height(),
                original_width,
                original_height,
                page_count,
                missing: Missing::default(),
            });
        }
    }
    Err("缩小后还是太大".into())
}

fn sideways(o: Orientation) -> bool {
    matches!(
        o,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// 透明的地方当成白的：JPEG 没有透明。
fn flat(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let image = image.into_rgba8();
    let mut out = RgbImage::new(image.width(), image.height());
    for (to, from) in out.pixels_mut().zip(image.pixels()) {
        let [r, g, b, a] = from.0.map(u32::from);
        *to = Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a) + 127) / 255) as u8));
    }
    out
}
