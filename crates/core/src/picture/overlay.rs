//! 扫描的一页上另外还有字、图形、公章、批注时，照原样叠成一张。也在放弃了系统权限的子进程里运行。
//!
//! 画由 hayro 来，它遇到不认识的内容多半略过不说；所以先由 `pdf.rs` 走一遍，找出画不了、画不准的：
//! 可能盖住别的东西的涂成灰色，免得露出本来被盖住的；字和批注没画的，要告诉应用和用户。

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::{
        InterpreterSettings, InterpreterWarning,
        font::{FontData, FontQuery},
        util::TransformExt,
    },
    hayro_syntax::Pdf,
    kurbo::{Affine, Rect},
    render,
    vello_cpu::color::palette::css::WHITE,
};
use image::{Rgb, RgbImage};

use super::{Missing, pdf::Layers};

pub(super) struct Drawn {
    pub image: RgbImage,
    /// 按扫描的清晰度，整页有多大
    pub original: (u32, u32),
    pub missing: Missing,
}

const GRAY: Rgb<u8> = Rgb([150; 3]);

pub(super) fn draw(raw: Vec<u8>, n: u32, l: Layers, longest: u32) -> Result<Drawn, String> {
    let broken = "这一页叠不起来，文件可能坏了";
    let start = raw.windows(5).position(|w| w == b"%PDF-").ok_or(broken)?;
    let pdf = Pdf::new(raw[start..].to_vec()).map_err(|_| broken)?;
    drop(raw);
    let page = (pdf.pages().get(n as usize - 1)).filter(|_| pdf.pages().len() == l.pages as usize);
    let page = page.ok_or(broken)?;
    let (wide, high) = page.render_dimensions();
    let (wide, high) = (f64::from(wide), f64::from(high));
    if !(wide > 0.0 && high > 0.0 && (0.05..=20.0).contains(&(wide / high))) {
        return Err(broken.into());
    }
    let scale = l.dense.min(f64::from(longest) / wide.max(high));
    let pixels = |n: f64, scale: f64| (n * scale).round().clamp(1.0, 1e6) as u32;
    let (w, h) = (pixels(wide, scale), pixels(high, scale));

    let (words, lost) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (no_words, no_image) = (words.clone(), lost.clone());
    let blank = l.missing.blank;
    let settings = InterpreterSettings {
        // 没带字体的：西文换成样子相近的，别的留空，不画错字
        font_resolver: Arc::new(move |q| match q {
            FontQuery::Standard(s) => Some(s.get_font_data()),
            FontQuery::Fallback(f) => {
                let names = f.post_script_name.as_ref();
                let odd = f.character_collection.is_some()
                    || names.is_none_or(|n| blank.iter().any(|b| b.ends_with(&**n)));
                Some(match odd {
                    true => (Arc::new(empty_font()) as FontData, 0),
                    false => f.pick_standard_font().get_font_data(),
                })
            }
        }),
        warning_sink: Arc::new(move |w| match w {
            InterpreterWarning::UnsupportedFont => no_words.store(true, Relaxed),
            _ => no_image.store(true, Relaxed),
        }),
        ..Default::default()
    };
    let (x, y) = (f64::from(w) / wide, f64::from(h) / high);
    let size = PixmapSettings {
        // 多一点点，免得取整时少一行
        x_scale: ((f64::from(w) + 0.01) / wide) as f32,
        y_scale: ((f64::from(h) + 0.01) / high) as f32,
        bg_color: WHITE,
    };
    let cache = RenderCache::new();
    let drawn = render(page, &cache, &settings, &RenderSettings::default(), &size);
    if lost.load(Relaxed) {
        return Err("这一页有图片或批注解不开，没有给".into());
    }
    let (dw, dh) = (u32::from(drawn.width()), u32::from(drawn.height()));
    // 底是白的，所以没有透明的地方
    let rgb: Vec<u8> = (drawn.data().iter())
        .flat_map(|p| [p.r, p.g, p.b])
        .collect();
    let mut image = RgbImage::from_raw(dw, dh, rgb).ok_or(broken)?;

    let to = Affine::scale_non_uniform(x, y) * page.initial_transform(true).to_kurbo();
    for b in &l.missing.boxes {
        let r = to.transform_rect_bbox(Rect::new(b[0], b[1], b[2], b[3]));
        let side = |n: f64, most: u32| n.clamp(0.0, f64::from(most)) as u32;
        // 往外多涂一点，边上不露
        for y in side(r.y0.floor() - 2.0, dh)..side(r.y1.ceil() + 2.0, dh) {
            for x in side(r.x0.floor() - 2.0, dw)..side(r.x1.ceil() + 2.0, dw) {
                image.put_pixel(x, y, GRAY);
            }
        }
    }
    let whole = l.dense.max(scale);
    Ok(Drawn {
        image,
        original: (pixels(wide, whole), pixels(high, whole)),
        missing: Missing {
            words: l.missing.words || words.load(Relaxed),
            notes: l.missing.notes,
            boxes: !l.missing.boxes.is_empty(),
        },
    })
}

/// 一个字形都没有的 TrueType 字体。
fn empty_font() -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[..4].copy_from_slice(&[0, 1, 0, 0]);
    head[12..16].copy_from_slice(&[0x5f, 0x0f, 0x3c, 0xf5]);
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[..4].copy_from_slice(&[0, 1, 0, 0]);
    hhea[34..].copy_from_slice(&[0, 1]);
    let mut maxp = vec![0u8; 32];
    maxp[..6].copy_from_slice(&[0, 1, 0, 0, 0, 1]);
    let tables: [(&[u8; 4], Vec<u8>); 6] = [
        (b"glyf", vec![0; 4]),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", vec![0; 4]),
        (b"loca", vec![0; 4]),
        (b"maxp", maxp),
    ];
    let mut out = vec![0, 1, 0, 0, 0, 6, 0, 64, 0, 2, 0, 32];
    let mut body = vec![];
    for (name, data) in tables {
        out.extend(name);
        out.extend([0; 4]);
        out.extend((12 + 6 * 16 + body.len() as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        body.extend(&data);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    out.extend(body);
    out
}
