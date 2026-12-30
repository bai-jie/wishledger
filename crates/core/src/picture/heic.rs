//! 解开 HEIC（苹果手机默认的照片格式）。开了 `heic` 才编译进来，也只在放弃了系统权限的子进程里运行。

use heifer::{Options, PreviewOptions, decode_preview_rgba8, read_info};
use image::{DynamicImage, RgbaImage};

use super::MAX_PIXELS;

/// 一共 928 MB 地址空间，留出原文件和重新编码要用的
const MEMORY: u64 = 300 << 20;

/// 已经摆正、转成 sRGB，并缩小到长边 `longest` 以内；和原来的宽高（也是摆正后的）。
pub(super) fn open(raw: &[u8], longest: u32) -> Result<(DynamicImage, (u32, u32)), String> {
    let cannot = "这张 HEIC 解不开：坏了，或是少见的种类（如只有连拍、没有主图的）";
    let options = (Options::new().with_max_pixels(MAX_PIXELS))
        .with_max_threads(1)
        .with_max_memory_bytes(MEMORY)
        // 颜色的说明看不懂时照原样，差一点颜色也比看不了好
        .with_fallback_to_coded_color(true);
    let info = read_info(raw).map_err(|_| cannot)?;
    let (w, h) = (info.width, info.height);
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("这张图片太大：{w}×{h}，解开要用太多内存"));
    }
    let small = PreviewOptions::new(longest, longest)
        .with_decode_options(options)
        .with_max_canvas_pixels(MAX_PIXELS);
    let i = decode_preview_rgba8(raw, &small).map_err(|_| cannot)?;
    let image = RgbaImage::from_raw(i.width, i.height, i.data).ok_or(cannot)?;
    // 有的读出来的宽高是转正以前的
    let turned = (w > h) != (i.width > i.height) && w != h && i.width != i.height;
    let whole = if turned { (h, w) } else { (w, h) };
    Ok((image.into(), whole))
}
