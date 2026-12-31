//! 图片：应用读的照片、截图，和发给模型的图片。
//!
//! 图片是别人做的，解码的代码复杂，所以只在沙箱的子进程里解（child.rs）：有像素、内存、时间的上限，
//! 解崩了也只是这一张读不了。这一侧只看文件开头是什么格式、有多大。

mod child;
#[cfg(feature = "heic")]
mod heic;
mod overlay;
mod pdf;

use std::{
    sync::{Mutex, MutexGuard, TryLockError},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    builtin::{changes::sha256, edit::base64},
    contract_value::unbase64,
    core::Limits,
    helper::Helper,
    sandbox::{self, SandboxLimits, Stop, StoppedBy},
    types::{ErrorCode, RequestError, RequestResult},
};

pub(crate) use child::{codes as run_codes, run};

/// 能读的原文件多大。写成 base64 后要放得进发给子进程的一行。
pub(crate) const MAX_FILE: u64 = 20 << 20;
/// 给应用、模型看的，长边不超过这么多：一般的字还看得清，多数模型也会缩到差不多大。
pub(crate) const LONGEST: u32 = 1600;
/// 最多多少像素（宽乘高）：手机常见的最大约五千万。
const MAX_PIXELS: u64 = 64_000_000;
/// 解开以后最多占多少内存。先按图片自己说的大小算，超过就不解。
const MAX_DECODED: u64 = 256 << 20;
/// 解码一共能用的内存：渐进式 JPEG 解的时候要放两份多。
const MEMORY: usize = 768 << 20;
const TIME: Duration = Duration::from_secs(20);

/// 交给子进程的内容。
#[derive(Serialize, Deserialize)]
pub(crate) struct ShrinkJob {
    /// 整个文件，base64
    data: String,
    /// 是 PDF：第几页，从 1 开始
    page: Option<u32>,
    /// 缩小到长边不超过这么多
    longest: u32,
    /// 缩小后的文件最多多大
    most: u64,
}

/// 从这张照片里认二维码。
#[derive(Serialize, Deserialize)]
pub(crate) struct CodesJob {
    /// 整个文件，base64
    data: String,
}

/// 缩小后的图片：重新编码的 JPEG，没有拍摄位置等附带信息。
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Shrunk {
    pub data: String,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    /// 是 PDF：一共几页
    pub page_count: Option<u32>,
    #[serde(default)]
    pub missing: Missing,
}

/// 叠整页时，哪几样没有照原样画出来。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Missing {
    /// 有的字
    pub words: bool,
    /// 有的批注，文件里没写长什么样
    pub notes: bool,
    /// 有的图形，那里涂成了灰色
    pub boxes: bool,
}

impl Missing {
    /// 给应用和用户看的说明；都画出来了就没有。
    pub fn told(self) -> Option<String> {
        let all = [
            (self.words, "有的字没有画出来，因为文件里没带它们的字体"),
            (self.notes, "有的批注没有画出来，因为文件里没写它们长什么样"),
            (self.boxes, "有的图形画不准，那里涂成了灰色"),
        ];
        let all: Vec<_> = all.iter().filter(|x| x.0).map(|x| x.1).collect();
        (!all.is_empty()).then(|| format!("这一页另有没画出来的内容：{}", all.join("；")))
    }
}

/// 同时只解一张：几张大图一起解会占很多内存。
pub(crate) fn turn(stop: Stop) -> RequestResult<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    loop {
        match ONE.try_lock() {
            Ok(g) => return Ok(g),
            Err(TryLockError::Poisoned(g)) => return Ok(g.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        if let Some(why) = stop() {
            return Err(RequestError::new(ErrorCode::Denied, why));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 这个版本读不读得了 HEIC。
pub(crate) const HEIC: bool = cfg!(feature = "heic");

fn is_heic(raw: &[u8]) -> bool {
    let brand = raw.get(4..12).and_then(|b| b.strip_prefix(b"ftyp"));
    let all = [
        b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1",
    ];
    brand.is_some_and(|b| all.iter().any(|a| b == *a))
}

/// 读不了的格式是什么；能读的、认不出的都没有。
fn unreadable(raw: &[u8]) -> Option<&'static str> {
    let brand = raw.get(4..12).filter(|b| b.starts_with(b"ftyp"));
    Some(match brand.map(|b| &b[4..]) {
        Some(b"avif" | b"avis") => "AVIF",
        _ if is_heic(raw) => "HEIC（苹果手机默认的照片格式）",
        Some(_) => "视频，或别的格式",
        None if raw.starts_with(b"II*\0") || raw.starts_with(b"MM\0*") => "TIFF 或相机的 RAW",
        None if raw.starts_with(b"BM") => "BMP",
        None if raw.starts_with(b"%PDF-") => "PDF",
        None if raw.starts_with(b"\xff\x0a") || raw.starts_with(b"\0\0\0\x0cJXL ") => "JPEG XL",
        None => return None,
    })
}

fn readable(raw: &[u8]) -> bool {
    raw.starts_with(b"\xff\xd8\xff")
        || raw.starts_with(b"\x89PNG\r\n\x1a\n")
        || raw.starts_with(b"GIF8")
        || raw.starts_with(b"RIFF") && raw.get(8..12) == Some(b"WEBP")
        || HEIC && is_heic(raw)
}

/// 缩小一张图片，或 PDF 里扫描的第 `page` 页。`longest`：长边最多多少像素；`most`：缩小后最多多大。
pub(crate) fn shrink(
    helper: Option<&Helper>,
    raw: &[u8],
    page: Option<u32>,
    longest: u32,
    most: u64,
    stop: Stop,
) -> RequestResult<Shrunk> {
    let no = |m: String| RequestError::new(ErrorCode::Unsupported, m);
    const CAN: &str = match HEIC {
        true => "只能读 JPEG、PNG、WebP、GIF、HEIC",
        false => "只能读 JPEG、PNG、WebP、GIF",
    };
    let is_pdf = raw[..raw.len().min(1024)].windows(5).any(|w| w == b"%PDF-");
    if page.is_some() && !is_pdf {
        return Err(no("不是 PDF，不能写第几页（page）".into()));
    }
    if page.is_none() && !readable(raw) {
        return Err(no(match unreadable(raw) {
            Some("PDF") => {
                format!("它是 PDF：扫描成图片的页，要写明看第几页（page）；别的{CAN}")
            }
            Some(what) => format!("读不了这种图片：它是 {what}，{CAN}"),
            None => format!("不是图片，或格式认不出来；{CAN}"),
        }));
    }
    let job = ShrinkJob {
        data: base64(raw),
        page,
        longest,
        most,
    };
    let limits = SandboxLimits {
        memory: MEMORY,
        message_bytes: most as usize * 4 / 3 + 4096,
    };
    let out =
        sandbox::shrink_picture(helper, job, &limits, TIME, stop).map_err(|e| match e.by {
            StoppedBy::App => no(e.reason),
            StoppedBy::Limit => RequestError::new(
                ErrorCode::LimitExceeded,
                "这张图片读不了：解开它用的内存或时间超过上限，也可能是坏的",
            ),
            _ => RequestError::failed(format!("图片没有读成：{}", e.reason)),
        })?;
    let bad = || RequestError::failed("图片没有读成：结果看不懂");
    let out: Shrunk = serde_json::from_value(out).map_err(|_| bad())?;
    // 子进程的结果不可信：确实是一张没有附带信息的 JPEG，大小也对得上
    let p = Picture::read(&out.data, most).map_err(|_| bad())?;
    let same = (p.kind, p.width, p.height) == ("jpeg", out.width, out.height);
    let whole = page.is_some() || out.missing == Missing::default();
    match same && whole && page.is_some() == out.page_count.is_some() {
        true => Ok(out),
        false => Err(bad()),
    }
}

/// 照片里的二维码各写着什么。写的是别人给的，不可信。
pub(crate) fn codes(helper: Option<&Helper>, raw: &[u8], stop: Stop) -> RequestResult<Vec<String>> {
    let no = |m: &str| RequestError::new(ErrorCode::Unsupported, m);
    if raw.len() as u64 > MAX_FILE {
        return Err(no("照片超过 20 MB"));
    }
    if !readable(raw) {
        return Err(no("这张照片的格式读不了"));
    }
    let _turn = turn(stop)?;
    let job = CodesJob { data: base64(raw) };
    let limits = SandboxLimits {
        memory: MEMORY,
        message_bytes: 256 << 10,
    };
    let out = sandbox::read_codes(helper, job, &limits, TIME, stop)
        .map_err(|e| RequestError::failed(format!("照片没有读成：{}", e.reason)))?;
    serde_json::from_value(out).map_err(|_| RequestError::failed("照片没有读成：结果看不懂"))
}

/// 要发给模型的一张图片，已经核对过格式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// `jpeg` 或 `png`
    kind: &'static str,
    data: String,
    width: u32,
    height: u32,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

impl Picture {
    /// `most`：最多多少字节。只看开头的几段，不解码：对方自己会解。
    fn read(data: &str, most: u64) -> Result<Self, String> {
        if data.len() as u64 / 4 * 3 > most + 3 {
            return Err(format!("超过 {}", size(most)));
        }
        let raw = unbase64(data).ok_or("不是标准的 base64")?;
        if raw.len() as u64 > most {
            return Err(format!("超过 {}", size(most)));
        }
        let (kind, (width, height)) = match raw.first() {
            Some(0xff) => ("jpeg", jpeg_size(&raw)?),
            _ => ("png", png_size(&raw)?),
        };
        Ok(Self {
            kind,
            data: data.into(),
            width,
            height,
            bytes: raw.len() as u64,
            sha256: sha256(&raw),
        })
    }

    /// 应用要发的全部图片。
    pub fn all(images: &[String], limits: &Limits) -> RequestResult<Vec<Self>> {
        let bad = |m| RequestError::new(ErrorCode::InvalidArgs, m);
        let most = limits.pictures;
        if images.len() > most {
            let n = images.len();
            return Err(bad(format!(
                "一次最多发 {most} 张图片，这里有 {n} 张；分几次问"
            )));
        }
        let out = (images.iter().enumerate())
            .map(|(i, s)| {
                Self::read(s, limits.picture_bytes)
                    .map_err(|e| bad(format!("第 {} 张图片不能发：{e}", i + 1)))
            })
            .collect::<RequestResult<Vec<_>>>()?;
        let (total, most) = (out.iter().map(|p| p.bytes).sum(), limits.pictures_bytes);
        if u64::gt(&total, &most) {
            let most = size(most);
            return Err(bad(format!("图片一共超过 {most}；分几次问")));
        }
        Ok(out)
    }

    pub fn url(&self) -> String {
        format!("data:image/{};base64,{}", self.kind, self.data)
    }

    /// 大约算多少词元。各家算法不同，按常见的约 750 个像素一个。
    pub fn tokens(&self) -> u64 {
        (u64::from(self.width) * u64::from(self.height)).div_ceil(750)
    }
}

/// 1000 进位，和说明里写的一样。
fn size(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{} MB", n as f64 / 1e6),
        n => format!("{} KB", n / 1000),
    }
}

const NOT: &str = "不是 JPEG 或 PNG 图片，或者坏了；先用 fs.read_image 读";
const EXTRA: &str = "带着拍摄信息，里面可能有位置；先用 fs.read_image 读，会去掉";

fn number(b: &[u8]) -> u32 {
    b.iter().fold(0, |n, b| n << 8 | u32::from(*b))
}

fn sized(width: u32, height: u32) -> Result<(u32, u32), String> {
    match (1..=30_000).contains(&width) && (1..=30_000).contains(&height) {
        true => Ok((width, height)),
        false => Err(NOT.into()),
    }
}

/// 沿着各段走到图像数据为止，取出宽高。
fn jpeg_size(raw: &[u8]) -> Result<(u32, u32), String> {
    let mut rest = raw.strip_prefix(b"\xff\xd8").ok_or(NOT)?;
    let mut found = None;
    loop {
        let (Some(0xff), Some(&kind)) = (rest.first(), rest.get(1)) else {
            return Err(NOT.into());
        };
        // 段前面可以有多余的 0xff
        if kind == 0xff {
            rest = &rest[1..];
            continue;
        }
        let long = number(rest.get(2..4).ok_or(NOT)?) as usize;
        let body = rest.get(4..2 + long).ok_or(NOT)?;
        match kind {
            // Exif、XMP、IPTC 和注释
            0xe1 | 0xed | 0xfe => return Err(EXTRA.into()),
            0xda => return found.ok_or(NOT.into()),
            0xc4 | 0xc8 | 0xcc => {}
            0xc0..=0xcf => {
                let (h, w) = (body.get(1..3).ok_or(NOT)?, body.get(3..5).ok_or(NOT)?);
                found = Some(sized(number(w), number(h))?);
            }
            0xd0..=0xd9 | 0x00 | 0x01 => return Err(NOT.into()),
            _ => {}
        }
        rest = &rest[2 + long..];
    }
}

fn png_size(raw: &[u8]) -> Result<(u32, u32), String> {
    let mut rest = raw.strip_prefix(b"\x89PNG\r\n\x1a\n").ok_or(NOT)?;
    let mut found = None;
    loop {
        let long = number(rest.get(..4).ok_or(NOT)?) as usize;
        let end = long.checked_add(12).ok_or(NOT)?;
        let part = rest.get(4..end).ok_or(NOT)?;
        match &part[..4] {
            b"IHDR" => {
                let (w, h) = (part.get(4..8).ok_or(NOT)?, part.get(8..12).ok_or(NOT)?);
                found = Some(sized(number(w), number(h))?);
            }
            b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" => return Err(EXTRA.into()),
            b"IEND" => return found.ok_or(NOT.into()),
            _ if found.is_none() => return Err(NOT.into()),
            _ => {}
        }
        rest = &rest[end..];
    }
}

#[cfg(test)]
mod pdf_tests;
#[cfg(test)]
mod tests;
