//! 子进程里的一侧，已经放弃了系统权限。

use std::io::Cursor;

use image::{
    DynamicImage, ImageDecoder, ImageReader, Limits, Rgb, RgbImage, codecs::jpeg::JpegEncoder,
    imageops::FilterType, metadata::Orientation,
};

use super::{LONGEST, MAX_DECODED, MAX_PIXELS, MEMORY, ShrinkJob, Shrunk};
use crate::{builtin::edit::base64, contract_value::unbase64};

const BROKEN: &str = "这张图片坏了，解不开";

/// 返回 JSON 文字。
pub(crate) fn run(job: &ShrinkJob) -> Result<String, String> {
    // 解码的库遇到想不到的内容可能 panic
    let out = std::panic::catch_unwind(|| shrink(job)).unwrap_or(Err(BROKEN.into()))?;
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

fn shrink(job: &ShrinkJob) -> Result<Shrunk, String> {
    let broken = |_| BROKEN.to_string();
    let raw = unbase64(&job.data).ok_or(BROKEN)?;
    let format = image::guess_format(&raw).map_err(broken)?;
    let mut reader = ImageReader::with_format(Cursor::new(&raw), format);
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
    let mut image = DynamicImage::from_decoder(decoder).map_err(broken)?;
    let longest = width.max(height);
    if longest > LONGEST {
        let to = |n: u32| {
            let n =
                (u64::from(n) * u64::from(LONGEST) + u64::from(longest) / 2) / u64::from(longest);
            (n as u32).max(1)
        };
        let (w, h) = (to(width), to(height));
        // 缩得多时先粗略缩到两倍大：直接细缩要多用几倍内存
        if width > w * 4 {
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
