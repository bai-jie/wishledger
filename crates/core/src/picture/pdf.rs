//! 从 PDF 里取出扫描的一页。也在放弃了系统权限的子进程里运行。
//!
//! 这一页看得见的东西就是一张图片时，直接取这张。另外还有字、图形、公章、批注的，由 `overlay.rs` 照原样叠好；
//! 它画不了哪些，由这里的 `Survey` 走一遍找出来：不能悄悄少一块，也不能露出被盖住的。认不准的一律当成不行。

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use image::{DynamicImage, GrayImage, RgbImage, metadata::Orientation};
use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_zlib_with_limit};

use super::{MAX_DECODED, MAX_PIXELS};

/// 和“PDF 读取”一样
const MAX_PAGES: usize = 5000;
const MAX_NODES: usize = 20_000;
/// 图片以外的，解压后合计最多多大
const MAX_UNPACKED: usize = 48 << 20;
/// 一页最多多少步画法指令
const MAX_STEPS: usize = 2_000_000;
/// 数组、字典、页面的目录最多套多少层
const MAX_DEPTH: usize = 50;
const MAX_FORMS: usize = 8;

const BROKEN: &str = "这个 PDF 坏了，或没有传完整";
const LOCKED: &str = "这个 PDF 加了密，看不了里面的图片";
const EXTRA: &str = "这一页在图片之外还有字、图形或批注，只给图片会漏掉，所以没有给";
const PIECES: &str = "这一页由几张图片拼成，取不出完整的一张";
const PART: &str = "这一页只露出图片的一部分，没有给";
const BLEND: &str = "这一页的图片是半透明的，或和别的叠在一起，取不准";
const COLOR: &str = "这一页的图片用的颜色不支持（如印刷用的 CMYK）";
/// 这几种叠加的方式都画得准
const BLENDS: [&[u8]; 15] = [
    b"Multiply",
    b"Screen",
    b"Overlay",
    b"Darken",
    b"Lighten",
    b"ColorDodge",
    b"ColorBurn",
    b"HardLight",
    b"SoftLight",
    b"Difference",
    b"Exclusion",
    b"Hue",
    b"Saturation",
    b"Color",
    b"Luminosity",
];
const JBIG2: &str = "这一页的图片是 JBIG2 格式，读不了";
const FAX: &str = "这一页的图片是传真用的 CCITT 格式，读不了";
const JPX: &str = "这一页的图片是 JPEG 2000 格式，读不了";
/// 取不出一张，但可以试着把整页叠起来的；别的（如颜色对不上、坏了）叠出来也不可靠
const TRY: [&str; 7] = [EXTRA, PIECES, PART, BLEND, JBIG2, FAX, JPX];
const LAYERS: &str = "这一页有能隐藏的图层，看不准哪些该显示";

type Res<T> = Result<T, String>;
type Dict = BTreeMap<Vec<u8>, Obj>;

fn no<T>(why: &str) -> Res<T> {
    Err(why.into())
}

#[derive(Debug, Clone)]
enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Arr(Vec<Obj>),
    Dict(Dict),
    /// 字典，和内容在文件里的哪一段
    Stream(Dict, usize, usize),
    Ref(u32),
    Word(Vec<u8>),
}

impl Obj {
    fn num(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn index(&self) -> Option<usize> {
        let n = self.num()?;
        ((0.0..4e9).contains(&n) && n.fract() == 0.0).then_some(n as usize)
    }
    fn name(&self) -> &[u8] {
        match self {
            Self::Name(n) => n,
            _ => b"",
        }
    }
    fn dict(&self) -> Option<&Dict> {
        match self {
            Self::Dict(d) | Self::Stream(d, ..) => Some(d),
            _ => None,
        }
    }
}

struct Lexer<'a> {
    b: &'a [u8],
    at: usize,
    /// 文件里才有 `3 0 R`，画法指令里没有
    refs: bool,
}

fn space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}
fn mark(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}
fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

impl<'a> Lexer<'a> {
    fn new(b: &'a [u8], at: usize, refs: bool) -> Self {
        Self { b, at, refs }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }
    fn skip(&mut self) {
        while let Some(c) = self.peek() {
            if c == b'%' {
                while self.peek().is_some_and(|c| c != 10 && c != 13) {
                    self.at += 1;
                }
            } else if space(c) {
                self.at += 1;
            } else {
                return;
            }
        }
    }
    /// 到头了返回空。
    fn next(&mut self) -> Res<Option<Obj>> {
        self.value(0)
    }
    fn must(&mut self) -> Res<Obj> {
        self.next()?.ok_or(BROKEN.into())
    }
    fn word(&mut self, w: &[u8]) -> Res<()> {
        match self.must()? {
            Obj::Word(x) if x == w => Ok(()),
            _ => no(BROKEN),
        }
    }
    fn number(&mut self) -> Res<usize> {
        self.must()?.index().ok_or(BROKEN.into())
    }

    fn value(&mut self, depth: usize) -> Res<Option<Obj>> {
        if depth > MAX_DEPTH {
            return no(BROKEN);
        }
        self.skip();
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        self.at += 1;
        Ok(Some(match c {
            b'/' => Obj::Name(self.name()),
            b'(' => Obj::Str(self.text()?),
            b'<' if self.peek() == Some(b'<') => {
                self.at += 1;
                Obj::Dict(self.pairs(depth)?)
            }
            b'<' => Obj::Str(self.hex_text()?),
            b'[' => {
                let mut all = vec![];
                loop {
                    self.skip();
                    if self.peek() == Some(b']') {
                        self.at += 1;
                        break Obj::Arr(all);
                    }
                    all.push(self.value(depth + 1)?.ok_or(BROKEN)?);
                }
            }
            b'{' | b'}' => Obj::Word(vec![c]),
            c if mark(c) => return no(BROKEN),
            _ => {
                let from = self.at - 1;
                while self.peek().is_some_and(|c| !space(c) && !mark(c)) {
                    self.at += 1;
                }
                self.plain(&self.b[from..self.at])
            }
        }))
    }

    /// 数、引用，或别的词。
    fn plain(&mut self, w: &[u8]) -> Obj {
        match w {
            b"null" => return Obj::Null,
            b"true" | b"false" => return Obj::Bool(w == b"true"),
            _ => {}
        }
        let number = |w: &[u8]| {
            let ok = w
                .iter()
                .all(|c| matches!(c, b'0'..=b'9' | b'.' | b'-' | b'+'));
            let s = std::str::from_utf8(w).ok().filter(|_| ok)?;
            s.parse::<f64>().ok()
        };
        let Some(n) = number(w) else {
            return Obj::Word(w.into());
        };
        let whole = w.iter().all(u8::is_ascii_digit);
        if self.refs && whole && n < 1e9 {
            let mut ahead = Lexer::new(self.b, self.at, false);
            if let (Ok(Some(Obj::Num(_))), Ok(Some(Obj::Word(r)))) = (ahead.next(), ahead.next())
                && r == b"R"
            {
                self.at = ahead.at;
                return Obj::Ref(n as u32);
            }
        }
        Obj::Num(n)
    }

    fn name(&mut self) -> Vec<u8> {
        let mut out = vec![];
        while let Some(c) = self.peek().filter(|c| !space(*c) && !mark(*c)) {
            self.at += 1;
            let two = self.b.get(self.at..self.at + 2);
            let code = two.and_then(|t| Some(hex(t[0])? << 4 | hex(t[1])?));
            match (c, code) {
                (b'#', Some(x)) => {
                    out.push(x);
                    self.at += 2;
                }
                _ => out.push(c),
            }
        }
        out
    }

    fn pairs(&mut self, depth: usize) -> Res<Dict> {
        let mut out = Dict::new();
        loop {
            self.skip();
            if self.b.get(self.at..self.at + 2) == Some(b">>") {
                self.at += 2;
                return Ok(out);
            }
            let Some(Obj::Name(k)) = self.value(depth + 1)? else {
                return no(BROKEN);
            };
            out.insert(k, self.value(depth + 1)?.ok_or(BROKEN)?);
        }
    }

    /// 转义不还原成原来的字，颜色表除外的地方只看有没有内容。
    fn text(&mut self) -> Res<Vec<u8>> {
        let (mut out, mut deep) = (vec![], 1);
        loop {
            let c = self.peek().ok_or(BROKEN)?;
            self.at += 1;
            match c {
                b'(' => deep += 1,
                b')' => {
                    deep -= 1;
                    if deep == 0 {
                        return Ok(out);
                    }
                }
                b'\\' => {
                    let c = self.peek().ok_or(BROKEN)?;
                    self.at += 1;
                    match c {
                        b'0'..=b'7' => {
                            let mut n = u32::from(c - b'0');
                            for _ in 0..2 {
                                let Some(d @ b'0'..=b'7') = self.peek() else {
                                    break;
                                };
                                n = n * 8 + u32::from(d - b'0');
                                self.at += 1;
                            }
                            out.push(n as u8);
                        }
                        13 => {
                            if self.peek() == Some(10) {
                                self.at += 1;
                            }
                        }
                        10 => {}
                        c => out.push(match c {
                            b'n' => 10,
                            b'r' => 13,
                            b't' => 9,
                            b'b' => 8,
                            b'f' => 12,
                            c => c,
                        }),
                    }
                    continue;
                }
                // 换行怎么写都算一个 \n
                13 => {
                    if self.peek() == Some(10) {
                        self.at += 1;
                    }
                    out.push(10);
                    continue;
                }
                _ => {}
            }
            out.push(c);
        }
    }

    fn hex_text(&mut self) -> Res<Vec<u8>> {
        let mut all = vec![];
        loop {
            let c = self.peek().ok_or(BROKEN)?;
            self.at += 1;
            match hex(c) {
                Some(d) => all.push(d),
                None if c == b'>' => break,
                None if space(c) => {}
                None => return no(BROKEN),
            }
        }
        let byte = |p: &[u8]| p[0] << 4 | p.get(1).copied().unwrap_or(0);
        Ok(all.chunks(2).map(byte).collect())
    }
}

fn unzip(b: &[u8], most: usize) -> Res<Vec<u8>> {
    match decompress_to_vec_zlib_with_limit(b, most) {
        Ok(v) => Ok(v),
        // 内容是全的，只是校验和不对：有的程序写错
        Err(e) if e.status == TINFLStatus::Adler32Mismatch => Ok(e.output),
        Err(e) if e.status == TINFLStatus::HasMoreOutput => no("这个 PDF 解压以后太大"),
        Err(_) => no(BROKEN),
    }
}

fn ascii85(b: &[u8]) -> Res<Vec<u8>> {
    let mut out = vec![];
    let (mut n, mut had) = (0u32, 0);
    for &c in b {
        match c {
            c if space(c) => {}
            b'~' => break,
            b'z' if had == 0 => out.extend([0; 4]),
            b'!'..=b'u' => {
                let next = n
                    .checked_mul(85)
                    .and_then(|n| n.checked_add((c - b'!').into()));
                n = next.ok_or(BROKEN)?;
                had += 1;
                if had == 5 {
                    out.extend(n.to_be_bytes());
                    (n, had) = (0, 0);
                }
            }
            _ => return no(BROKEN),
        }
    }
    if had == 1 {
        return no(BROKEN);
    }
    if had > 0 {
        for _ in had..5 {
            n = n
                .checked_mul(85)
                .and_then(|n| n.checked_add(84))
                .ok_or(BROKEN)?;
        }
        out.extend(&n.to_be_bytes()[..had - 1]);
    }
    Ok(out)
}

#[derive(Clone, Copy)]
enum Entry {
    Free,
    At(usize),
    /// 在哪个压缩起来的对象里，第几个
    In(u32, usize),
}

type Group = (Vec<u8>, usize);

struct Pdf<'a> {
    b: &'a [u8],
    table: HashMap<u32, Entry>,
    trailer: Dict,
    unpacked: Cell<usize>,
    depth: Cell<usize>,
    /// 解压过的一批对象，和第一个从哪里开始
    groups: RefCell<HashMap<u32, Rc<Group>>>,
}

fn find(b: &[u8], what: &[u8], from: usize) -> Option<usize> {
    let rest = b.get(from..)?;
    Some(from + rest.windows(what.len()).position(|w| w == what)?)
}

impl<'a> Pdf<'a> {
    fn open(b: &'a [u8]) -> Res<Self> {
        // 前面多了别的内容时，位置从 %PDF 算起
        let start = find(&b[..b.len().min(1024)], b"%PDF-", 0).ok_or(BROKEN)?;
        let b = &b[start..];
        let mut pdf = Self {
            b,
            table: HashMap::new(),
            trailer: Dict::new(),
            unpacked: Cell::new(0),
            depth: Cell::new(0),
            groups: RefCell::default(),
        };
        let tail = b.len().saturating_sub(2048);
        let word = b"startxref";
        let last = b[tail..].windows(word.len()).rposition(|w| w == word);
        let mut next = Lexer::new(b, tail + last.ok_or(BROKEN)? + word.len(), false).number()?;
        // 新的一段在前，先看到的算数
        for _ in 0..1000 {
            let d = pdf.section(next)?;
            let prev = d.get(&b"Prev"[..]).cloned();
            for (k, v) in d {
                pdf.trailer.entry(k).or_insert(v);
            }
            match prev {
                None => {
                    if pdf.trailer.contains_key(&b"Encrypt"[..]) {
                        return no(LOCKED);
                    }
                    return Ok(pdf);
                }
                Some(p) => next = p.index().ok_or(BROKEN)?,
            }
        }
        no(BROKEN)
    }

    fn note(&mut self, n: usize, e: Entry) -> Res<()> {
        if n > 10_000_000 || self.table.len() > 2_000_000 {
            return no(BROKEN);
        }
        self.table.entry(n as u32).or_insert(e);
        Ok(())
    }

    /// 读一段目录，返回它的 trailer。
    fn section(&mut self, at: usize) -> Res<Dict> {
        let b = self.b;
        if at >= b.len() {
            return no(BROKEN);
        }
        let mut x = Lexer::new(b, at, true);
        if !matches!(x.must()?, Obj::Word(w) if w == b"xref") {
            return self.packed_section(at);
        }
        let mut found = vec![];
        loop {
            let first = match x.must()? {
                Obj::Word(w) if w == b"trailer" => break,
                n => n.index().ok_or(BROKEN)?,
            };
            let count = x.number()?;
            for i in 0..count {
                let offset = x.number()?;
                x.number()?;
                match x.must()? {
                    Obj::Word(w) if w == b"n" => found.push((first + i, Entry::At(offset))),
                    Obj::Word(w) if w == b"f" => found.push((first + i, Entry::Free)),
                    _ => return no(BROKEN),
                }
            }
        }
        let Obj::Dict(d) = x.must()? else {
            return no(BROKEN);
        };
        // 混合的文件：这里写成没有的，可能在压缩的那段里，那一段先算
        if let Some(at) = d.get(&b"XRefStm"[..]).and_then(Obj::index) {
            self.packed_section(at)?;
        }
        for (n, e) in found {
            self.note(n, e)?;
        }
        Ok(d)
    }

    fn packed_section(&mut self, at: usize) -> Res<Dict> {
        let Obj::Stream(d, from, to) = self.object(at, None)? else {
            return no(BROKEN);
        };
        let data = self.unpack(&d, &self.b[from..to], MAX_UNPACKED)?;
        let numbers = |k: &[u8]| -> Res<Option<Vec<usize>>> {
            let Some(Obj::Arr(a)) = d.get(k) else {
                return Ok(None);
            };
            let all: Option<Vec<_>> = a.iter().map(Obj::index).collect();
            Ok(Some(all.ok_or(BROKEN)?))
        };
        let w = numbers(b"W")?.filter(|w| w.len() == 3 && w.iter().all(|n| *n <= 8));
        let w = w.ok_or(BROKEN)?;
        let size = d.get(&b"Size"[..]).and_then(Obj::index).ok_or(BROKEN)?;
        let index = numbers(b"Index")?.unwrap_or(vec![0, size]);
        let long = w.iter().sum::<usize>().max(1);
        let mut rows = data.chunks_exact(long);
        let big = |b: &[u8]| b.iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        for p in index.as_chunks::<2>().0 {
            for i in 0..p[1] {
                let Some(r) = rows.next() else {
                    return no(BROKEN);
                };
                let (kind, rest) = r.split_at(w[0]);
                let (a, c) = rest.split_at(w[1]);
                let e = match if w[0] == 0 { 1 } else { big(kind) } {
                    1 => Entry::At(big(a)),
                    2 => Entry::In(big(a) as u32, big(c)),
                    _ => Entry::Free,
                };
                self.note(p[0].saturating_add(i), e)?;
            }
        }
        Ok(d)
    }

    /// 文件里 `at` 处的对象。`want`：应该是几号，对不上就是目录错了。
    fn object(&self, at: usize, want: Option<u32>) -> Res<Obj> {
        let mut x = Lexer::new(self.b, at, true);
        let n = x.number()?;
        x.number()?;
        x.word(b"obj")?;
        if want.is_some_and(|w| w as usize != n) {
            return no(BROKEN);
        }
        let d = match x.must()? {
            Obj::Dict(d) => d,
            o => return Ok(o),
        };
        x.skip();
        if !self.b[x.at..].starts_with(b"stream") {
            return Ok(Obj::Dict(d));
        }
        let mut from = x.at + 6;
        if self.b.get(from) == Some(&13) {
            from += 1;
        }
        if self.b.get(from) == Some(&10) {
            from += 1;
        }
        let end = |to: &usize| {
            let rest = self.b.get(*to..(to + 32).min(self.b.len()));
            rest.is_some_and(|r| {
                let skip = r.iter().take_while(|c| space(**c)).count();
                r[skip..].starts_with(b"endstream")
            })
        };
        let long = d.get(&b"Length"[..]).map(|l| self.get(l)).transpose()?;
        let to = (long.and_then(|l| l.index())).and_then(|l| from.checked_add(l));
        // 长度写错了就自己找
        let to = match to.filter(end) {
            Some(to) => to,
            None => find(self.b, b"endstream", from).ok_or(BROKEN)?,
        };
        Ok(Obj::Stream(d, from, to))
    }

    /// 引用的话取出那个对象；没有的算 null。
    fn get(&self, o: &Obj) -> Res<Obj> {
        let mut o = o.clone();
        for _ in 0..20 {
            let Obj::Ref(n) = o else { return Ok(o) };
            if self.depth.get() > MAX_DEPTH {
                return no(BROKEN);
            }
            self.depth.set(self.depth.get() + 1);
            let r = match self.table.get(&n) {
                None | Some(Entry::Free) => Ok(Obj::Null),
                Some(Entry::At(at)) if *at < self.b.len() => self.object(*at, Some(n)),
                Some(Entry::At(_)) => no(BROKEN),
                Some(Entry::In(group, i)) => self.grouped(*group, *i, n),
            };
            self.depth.set(self.depth.get() - 1);
            o = r?;
        }
        no(BROKEN)
    }

    fn grouped(&self, group: u32, i: usize, want: u32) -> Res<Obj> {
        let known = self.groups.borrow().get(&group).cloned();
        let g = match known {
            Some(g) => g,
            None => {
                let Some(Entry::At(at)) = self.table.get(&group) else {
                    return no(BROKEN);
                };
                let Obj::Stream(d, from, to) = self.object(*at, Some(group))? else {
                    return no(BROKEN);
                };
                let data = self.unpack(&d, &self.b[from..to], MAX_UNPACKED)?;
                let first = self.at(&d, b"First")?.index().ok_or(BROKEN)?;
                let g = Rc::new((data, first));
                self.groups.borrow_mut().insert(group, g.clone());
                g
            }
        };
        let mut x = Lexer::new(&g.0, 0, false);
        for _ in 0..i {
            x.number()?;
            x.number()?;
        }
        if x.number()? != want as usize {
            return no(BROKEN);
        }
        let at = x.number()?.checked_add(g.1).ok_or(BROKEN)?;
        Lexer::new(&g.0, at.min(g.0.len()), true).must()
    }

    fn at(&self, d: &Dict, key: &[u8]) -> Res<Obj> {
        d.get(key).map_or(Ok(Obj::Null), |o| self.get(o))
    }
    fn dict(&self, d: &Dict, key: &[u8]) -> Res<Dict> {
        Ok(self.at(d, key)?.dict().cloned().unwrap_or_default())
    }
    /// 数组，每一项都取出来；单独一个的当成只有一项。
    fn list(&self, d: &Dict, key: &[u8]) -> Res<Vec<Obj>> {
        match self.at(d, key)? {
            Obj::Null => Ok(vec![]),
            Obj::Arr(a) => a.iter().map(|o| self.get(o)).collect(),
            o => Ok(vec![o]),
        }
    }
    fn numbers(&self, d: &Dict, key: &[u8]) -> Res<Vec<f64>> {
        let all = self.list(d, key)?;
        let all: Option<Vec<_>> = all.iter().map(Obj::num).collect();
        all.ok_or(BROKEN.into())
    }

    /// 怎么压缩的，和各自的参数。
    fn filters(&self, d: &Dict) -> Res<Vec<(Vec<u8>, Dict)>> {
        let names = self.list(d, b"Filter")?;
        let params = self.list(d, b"DecodeParms")?;
        let one = |(i, n): (usize, &Obj)| {
            let p = params.get(i).and_then(Obj::dict).cloned();
            (n.name().to_vec(), p.unwrap_or_default())
        };
        Ok(names.iter().enumerate().map(one).collect())
    }

    /// 解开画法指令、目录这些，算进合计里。
    fn unpack(&self, d: &Dict, data: &[u8], most: usize) -> Res<Vec<u8>> {
        let left = most.min(MAX_UNPACKED.saturating_sub(self.unpacked.get()));
        let out = self.undo(&self.filters(d)?, data, left)?;
        self.unpacked.set(self.unpacked.get() + out.len());
        Ok(out)
    }

    fn undo(&self, filters: &[(Vec<u8>, Dict)], data: &[u8], most: usize) -> Res<Vec<u8>> {
        let mut out = data.to_vec();
        for (name, p) in filters {
            out = match &name[..] {
                b"FlateDecode" | b"Fl" => self.unpredict(unzip(&out, most)?, p)?,
                b"ASCII85Decode" | b"A85" => ascii85(&out)?,
                b"JBIG2Decode" => return no(JBIG2),
                b"CCITTFaxDecode" | b"CCF" => return no(FAX),
                b"JPXDecode" => return no(JPX),
                _ => return no("这一页的内容用了不支持的压缩方式"),
            };
        }
        if out.len() > most {
            return no("这个 PDF 解压以后太大");
        }
        Ok(out)
    }

    /// 还原压缩前做的“只记和旁边差多少”。
    fn unpredict(&self, mut b: Vec<u8>, p: &Dict) -> Res<Vec<u8>> {
        let number = |k: &[u8], other| match self.at(p, k)? {
            Obj::Null => Ok(other),
            o => o.index().ok_or(BROKEN.to_string()),
        };
        let kind = number(b"Predictor", 1)?;
        if kind == 1 {
            return Ok(b);
        }
        let (colors, bits) = (number(b"Colors", 1)?, number(b"BitsPerComponent", 8)?);
        let columns = number(b"Columns", 1)?;
        if !(1..=4).contains(&colors) || !matches!(bits, 1 | 2 | 4 | 8) || columns > 100_000 {
            return no("这一页的图片的存法不支持");
        }
        let step = (colors * bits).div_ceil(8);
        let long = (columns * colors * bits).div_ceil(8).max(1);
        if kind == 2 {
            if bits != 8 {
                return no("这一页的图片的存法不支持");
            }
            for row in b.chunks_mut(long) {
                for i in step..row.len() {
                    row[i] = row[i].wrapping_add(row[i - step]);
                }
            }
            return Ok(b);
        }
        let mut last = vec![0; long];
        let (mut from, mut to) = (0, 0);
        while from + 1 < b.len() {
            let how = b[from];
            let n = long.min(b.len() - from - 1);
            b.copy_within(from + 1..from + 1 + n, to);
            let row = &mut b[to..to + n];
            for i in 0..n {
                let left = if i >= step { row[i - step] } else { 0 };
                let (up, corner) = (last[i], if i >= step { last[i - step] } else { 0 });
                let add = match how {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                    4 => {
                        let [a, u, c] = [left, up, corner].map(i32::from);
                        let (pa, pu, pc) = ((u - c).abs(), (a - c).abs(), (a + u - 2 * c).abs());
                        match () {
                            _ if pa <= pu && pa <= pc => left,
                            _ if pu <= pc => up,
                            _ => corner,
                        }
                    }
                    _ => return no(BROKEN),
                };
                row[i] = row[i].wrapping_add(add);
            }
            last[..n].copy_from_slice(row);
            (from, to) = (from + 1 + n, to + n);
        }
        b.truncate(to);
        Ok(b)
    }

    /// 第 `n` 页（从 1 开始），和一共几页。
    fn page(&self, n: usize) -> Res<(Dict, usize)> {
        const KEPT: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
        let root = self.dict(&self.trailer, b"Root")?;
        let top = root.get(&b"Pages"[..]).cloned().ok_or(BROKEN)?;
        let mut todo = vec![(top, Dict::new(), 0)];
        let (mut nodes, mut pages, mut found) = (0, 0, None);
        while let Some((o, from_above, depth)) = todo.pop() {
            nodes += 1;
            if nodes > MAX_NODES || pages > MAX_PAGES || depth > MAX_DEPTH {
                return Err(format!("这个 PDF 超过 {MAX_PAGES} 页，或目录坏了"));
            }
            let Obj::Dict(mut d) = self.get(&o)? else {
                return no(BROKEN);
            };
            for (k, v) in &from_above {
                d.entry(k.clone()).or_insert(v.clone());
            }
            if !d.contains_key(&b"Kids"[..]) {
                pages += 1;
                if pages == n {
                    found = Some(d);
                }
                continue;
            }
            let Obj::Arr(kids) = self.at(&d, b"Kids")? else {
                return no(BROKEN);
            };
            if todo.len() + kids.len() > MAX_NODES {
                return Err(format!("这个 PDF 超过 {MAX_PAGES} 页"));
            }
            d.retain(|k, _| KEPT.contains(&&k[..]));
            todo.extend(kids.into_iter().rev().map(|k| (k, d.clone(), depth + 1)));
        }
        match found {
            Some(d) => Ok((d, pages)),
            None if pages == 0 => no(BROKEN),
            None => Err(format!("这个 PDF 只有 {pages} 页，没有第 {n} 页")),
        }
    }

    /// 有没有默认不显示的图层。
    fn hides(&self) -> Res<bool> {
        let root = self.dict(&self.trailer, b"Root")?;
        let all = self.dict(&root, b"OCProperties")?;
        let d = self.dict(&all, b"D")?;
        let base = self.at(&d, b"BaseState")?;
        Ok(!self.list(&d, b"OFF")?.is_empty() || !matches!(base.name(), b"" | b"ON"))
    }
}

type Matrix = [f64; 6];
/// 左、下、右、上
type Area = [f64; 4];

fn times(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// 一块长方形画出来占的范围，和是不是横平竖直的。
fn placed(m: Matrix, [x0, y0, x1, y1]: Area) -> (Area, bool) {
    let p = |x, y| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let all = [p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1)];
    let least = |f: fn(&(f64, f64)) -> f64| all.iter().map(f).fold(f64::INFINITY, f64::min);
    let most = |f: fn(&(f64, f64)) -> f64| all.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
    let area = [least(|p| p.0), least(|p| p.1), most(|p| p.0), most(|p| p.1)];
    let size = m[..4].iter().fold(0.0, |n: f64, v| n.max(v.abs())) * 0.01;
    let straight = m[1].abs() <= size && m[2].abs() <= size;
    let across = m[0].abs() <= size && m[3].abs() <= size;
    (area, straight || across)
}

fn both(a: Area, b: Area) -> Area {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

/// `inner` 在不在 `outer` 里，差一点不算。
fn within(inner: Area, outer: Area) -> bool {
    let w = (inner[2] - inner[0]) * 0.02;
    let h = (inner[3] - inner[1]) * 0.02;
    inner[0] >= outer[0] - w
        && inner[1] >= outer[1] - h
        && inner[2] <= outer[2] + w
        && inner[3] <= outer[3] + h
}

#[derive(Clone)]
struct State {
    m: Matrix,
    /// 只画得到这里面；形状不是长方形的，说不准
    clip: Option<Area>,
    /// 字怎么画，3 是看不见
    text: i64,
    white: bool,
    blend: bool,
    mask: bool,
    faint: bool,
    // 下面几样只在 `Survey` 时用
    /// 最多画到哪里，形状不是长方形的取它的外框
    bound: Area,
    /// 填色、描边用的是图案等画不准的颜色
    odd_fill: bool,
    odd_stroke: bool,
    /// 当前的字体画不出来
    no_font: bool,
    isolated: bool,
    /// 叠加的方式画不准
    unsure: bool,
}

/// 叠整页时，画不了、画不准的。
#[derive(Default)]
pub(super) struct Survey {
    /// 图片一共占多大
    images: f64,
    /// 图片一共多少像素
    pixels: u64,
    /// 最大的一张：每个单位长多少像素
    dense: f64,
    biggest: f64,
    /// 有字画不出来
    pub words: bool,
    /// 有批注没有写长什么样
    pub notes: bool,
    /// 画不准、可能盖住别的东西的地方
    pub boxes: Vec<Area>,
    /// 没带在文件里、换成别的字体会画错字的
    pub blank: Vec<String>,
}

struct Placed {
    dict: Dict,
    from: usize,
    to: usize,
    resources: Dict,
    m: Matrix,
}

struct Reader<'p, 'a> {
    pdf: &'p Pdf<'a>,
    page: Area,
    hides: bool,
    steps: usize,
    /// 画图片以前，画过看得见的
    before: bool,
    /// 画过字，出错时说得准一些
    wrote: bool,
    image: Option<Placed>,
    survey: Option<Survey>,
}

fn size(a: Area) -> f64 {
    (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0)
}

impl Reader<'_, '_> {
    /// 这里画了东西；画不准的话记下来。
    fn mark(&mut self, s: &State, area: Area, odd: bool) {
        if let Some(v) = &mut self.survey
            && (odd || s.unsure || s.mask || s.blend && s.isolated)
        {
            let a = both(both(area, s.bound), self.page);
            if size(a) > 0.0 {
                v.boxes.push(a);
            }
        }
    }

    /// 选了一种字体，返回画不画得出来。
    fn font(&mut self, resources: &Dict, name: &[u8]) -> Res<bool> {
        let Some(v) = &mut self.survey else {
            return Ok(true);
        };
        let pdf = self.pdf;
        let font = pdf.dict(&pdf.dict(resources, b"Font")?, name)?;
        let kind = pdf.at(&font, b"Subtype")?;
        if kind.name() == b"Type3" {
            return Ok(true);
        }
        let composite = kind.name() == b"Type0";
        let own = match composite {
            true => (pdf.list(&font, b"DescendantFonts")?.first())
                .and_then(Obj::dict)
                .cloned()
                .unwrap_or_default(),
            false => font.clone(),
        };
        let about = pdf.dict(&own, b"FontDescriptor")?;
        if [&b"FontFile"[..], b"FontFile2", b"FontFile3"]
            .iter()
            .any(|k| about.contains_key(*k))
        {
            return Ok(true);
        }
        let base = pdf.at(&font, b"BaseFont")?;
        let base = String::from_utf8_lossy(base.name()).into_owned();
        // 没带字体的：普通的西文换成样子相近的，字不会错；符号字体、中文这些不行
        let symbols = pdf.at(&about, b"Flags")?.index().unwrap_or(0) & 4 != 0;
        let known = matches!(&base[..], "Symbol" | "ZapfDingbats");
        if !font.is_empty() && !composite && (known || !symbols) {
            return Ok(true);
        }
        v.blank.push(base);
        Ok(false)
    }

    /// 填色、描边的颜色画不画得准。
    fn odd_color(&self, resources: &Dict, name: Option<&Obj>) -> Res<bool> {
        let name = name.map(Obj::name).unwrap_or_default();
        if matches!(name, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") {
            return Ok(false);
        }
        let pdf = self.pdf;
        let o = pdf.at(&pdf.dict(resources, b"ColorSpace")?, name)?;
        let kind = match &o {
            Obj::Arr(a) => pdf.get(a.first().unwrap_or(&Obj::Null))?,
            o => o.clone(),
        };
        Ok(!matches!(
            kind.name(),
            b"DeviceGray"
                | b"DeviceRGB"
                | b"DeviceCMYK"
                | b"CalGray"
                | b"CalRGB"
                | b"Lab"
                | b"ICCBased"
                | b"Indexed"
                | b"Separation"
                | b"DeviceN"
        ))
    }

    /// 画了图片以外的东西。
    fn paint(&mut self, s: &State) -> Res<()> {
        if self.survey.is_some() {
            return Ok(());
        }
        if self.image.is_some() {
            return no(EXTRA);
        }
        self.before |= !s.white;
        Ok(())
    }

    fn run(&mut self, code: &[u8], resources: &Dict, start: State, depth: usize) -> Res<()> {
        let mut x = Lexer::new(code, 0, false);
        let mut s = start;
        let mut saved = vec![];
        let mut args: Vec<Obj> = vec![];
        // 正在画的线：几段，和只有一个长方形时是哪里
        let (mut parts, mut rect) = (0, None);
        let mut clipping = false;
        // 正在画的线占的范围
        let mut path: Option<Area> = None;
        let grow = |path: &mut Option<Area>, s: &State, a: Area| {
            let (a, _) = placed(s.m, a);
            let p = path.unwrap_or(a);
            *path = Some([
                p[0].min(a[0]),
                p[1].min(a[1]),
                p[2].max(a[2]),
                p[3].max(a[3]),
            ]);
        };
        let mut thick = 1.0f64;
        while let Some(o) = x.next()? {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                return no("这一页的内容太复杂");
            }
            let Obj::Word(op) = o else {
                args.push(o);
                if args.len() > 1000 {
                    return no(BROKEN);
                }
                continue;
            };
            let n: Vec<f64> = args.iter().filter_map(Obj::num).collect();
            let six = <[f64; 6]>::try_from(&n[..]);
            let four = <[f64; 4]>::try_from(&n[..]);
            match &op[..] {
                b"q" if saved.len() < 1000 => saved.push(s.clone()),
                b"q" => return no("这一页的内容太复杂"),
                b"Q" => s = saved.pop().unwrap_or(s),
                b"cm" => s.m = times(six.map_err(|_| BROKEN)?, s.m),
                b"re" => {
                    let [px, py, w, h] = four.map_err(|_| BROKEN)?;
                    let r = [
                        px.min(px + w),
                        py.min(py + h),
                        px.max(px + w),
                        py.max(py + h),
                    ];
                    rect = (parts == 0).then_some(r);
                    parts += 1;
                    grow(&mut path, &s, r);
                }
                b"m" | b"l" | b"c" | b"v" | b"y" => {
                    (parts, rect) = (parts + 1, None);
                    for p in n.as_chunks::<2>().0 {
                        grow(&mut path, &s, [p[0], p[1], p[0], p[1]]);
                    }
                }
                b"w" => thick = n.first().map_or(1.0, |n| n.abs()),
                b"W" | b"W*" => clipping = true,
                b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                    if op[0] != b'n' && parts > 0 {
                        let fill = matches!(op[0], b'f' | b'F');
                        self.paint(&State {
                            white: s.white && fill,
                            ..s.clone()
                        })?;
                        let fills = !matches!(op[0], b'S' | b's');
                        let odd = fills && s.odd_fill || !fill && s.odd_stroke;
                        let scale = s.m[..4].iter().fold(0.0, |n: f64, v| n.max(v.abs()));
                        let edge = if fill { 0.0 } else { thick.max(1.0) * scale };
                        let a = path.unwrap_or(self.page);
                        let a = [a[0] - edge, a[1] - edge, a[2] + edge, a[3] + edge];
                        self.mark(&s, a, odd);
                    }
                    if clipping {
                        s.clip = clipped(&s, rect);
                        s.bound = both(s.bound, path.unwrap_or(s.bound));
                    }
                    (parts, rect, clipping, path) = (0, None, false, None);
                }
                b"g" => (s.white, s.odd_fill) = (n == [1.0], false),
                b"rg" => (s.white, s.odd_fill) = (n == [1.0; 3], false),
                b"k" => (s.white, s.odd_fill) = (n == [0.0; 4], false),
                b"G" | b"RG" | b"K" => s.odd_stroke = false,
                b"cs" => {
                    (s.white, s.odd_fill) = (false, self.odd_color(resources, args.last())?);
                }
                b"CS" => s.odd_stroke = self.odd_color(resources, args.last())?,
                b"sc" | b"scn" => s.white = false,
                b"sh" => {
                    self.paint(&State {
                        white: false,
                        ..s.clone()
                    })?;
                    self.mark(&s, self.page, true);
                }
                b"Tf" => {
                    let name = args.first().map(Obj::name).unwrap_or_default();
                    s.no_font = !self.font(resources, name)?;
                }
                b"Tr" => s.text = n.first().map_or(0, |n| *n as i64),
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    let some = |o: &Obj| matches!(o, Obj::Str(t) if !t.is_empty());
                    let any = args.iter().any(|o| match o {
                        Obj::Arr(a) => a.iter().any(some),
                        o => some(o),
                    });
                    // 4 以上的还会拿字的形状去裁后面的
                    if any && s.text != 3 {
                        self.wrote = true;
                        self.paint(&s)?;
                        if let Some(v) = &mut self.survey {
                            if s.text >= 4 {
                                return no("这一页拿字的形状去裁别的内容，取不准");
                            }
                            v.words |= s.no_font || s.odd_fill || s.unsure || s.mask;
                        }
                        if s.text >= 4 {
                            s.clip = None;
                        }
                    }
                }
                b"gs" => self.look(&mut s, resources, args.last())?,
                b"BDC" if self.hides && args.first().is_some_and(|o| o.name() == b"OC") => {
                    return no(LAYERS);
                }
                b"BI" => return no(PIECES),
                b"Do" => {
                    let all = self.pdf.dict(resources, b"XObject")?;
                    let name = args.last().map(Obj::name).unwrap_or_default();
                    if let Obj::Stream(d, from, to) = self.pdf.at(&all, name)? {
                        self.draw(d, (from, to), resources, &s, depth)?;
                    }
                }
                _ => {}
            }
            args.clear();
        }
        Ok(())
    }

    /// `gs`：透明、叠加的方式。
    fn look(&self, s: &mut State, resources: &Dict, name: Option<&Obj>) -> Res<()> {
        let all = self.pdf.dict(resources, b"ExtGState")?;
        let d = self
            .pdf
            .dict(&all, name.map(Obj::name).unwrap_or_default())?;
        if let Some(how) = self.pdf.list(&d, b"BM")?.first() {
            s.blend = !matches!(how.name(), b"Normal" | b"Compatible");
            s.unsure |= s.blend && !BLENDS.contains(&how.name());
        }
        match self.pdf.at(&d, b"SMask")? {
            Obj::Null => {}
            o => s.mask = o.name() != b"None",
        }
        if let Some(a) = self.pdf.at(&d, b"ca")?.num() {
            s.faint = a < 1.0;
        }
        Ok(())
    }

    fn draw(
        &mut self,
        d: Dict,
        (from, to): (usize, usize),
        resources: &Dict,
        s: &State,
        depth: usize,
    ) -> Res<()> {
        if self.hides && d.contains_key(&b"OC"[..]) {
            return no(LAYERS);
        }
        let kind = self.pdf.at(&d, b"Subtype")?;
        if kind.name() == b"Form" {
            return self.form(&d, (from, to), resources, s, depth);
        }
        if kind.name() != b"Image" {
            return Ok(());
        }
        if self.survey.is_some() {
            return self.see(&d, s);
        }
        if self.image.is_some() {
            return no(PIECES);
        }
        if s.m.iter().any(|n| !n.is_finite()) {
            return no(BROKEN);
        }
        let (area, straight) = placed(s.m, [0.0, 0.0, 1.0, 1.0]);
        if s.blend || s.mask || s.faint {
            return no(BLEND);
        }
        if !within(area, s.clip.map_or([0.0; 4], |c| both(c, self.page))) {
            return no(PART);
        }
        // 前面画的，被整个盖住了才不要紧
        if self.before && !(straight && within(self.page, area)) {
            return no(EXTRA);
        }
        self.image = Some(Placed {
            dict: d,
            from,
            to,
            resources: resources.clone(),
            m: s.m,
        });
        Ok(())
    }

    /// 叠整页时的一张图片。
    fn see(&mut self, d: &Dict, s: &State) -> Res<()> {
        if s.m.iter().any(|n| !n.is_finite()) {
            return no(BROKEN);
        }
        let pdf = self.pdf;
        let side = |k: &[u8]| -> Res<u64> {
            let n = pdf.at(d, k)?.index().filter(|n| (1..=100_000).contains(n));
            Ok(n.ok_or(BROKEN)? as u64)
        };
        let (w, h) = (side(b"Width")?, side(b"Height")?);
        let stencil = matches!(pdf.at(d, b"ImageMask")?, Obj::Bool(true));
        let solid = !stencil
            && !(s.blend || s.mask || s.faint || s.unsure)
            && matches!(pdf.at(d, b"SMask")?, Obj::Null)
            && matches!(pdf.at(d, b"Mask")?, Obj::Null);
        let (area, straight) = placed(s.m, [0.0, 0.0, 1.0, 1.0]);
        let inside = within(self.page, s.clip.map_or([0.0; 4], |c| both(c, area)));
        let page = self.page;
        let shown = size(both(both(area, s.bound), page));
        let Some(v) = &mut self.survey else {
            return Ok(());
        };
        v.pixels += w * h;
        if v.pixels > MAX_PIXELS {
            return no("这一页的图片太大，解开要用太多内存");
        }
        if !stencil {
            v.images += shown;
            if shown > v.biggest {
                v.biggest = shown;
                v.dense = w as f64 / s.m[0].hypot(s.m[1]).max(1e-6);
            }
        }
        // 整页盖住了：前面画不出来的本来就看不见，比如垫在扫描图下面、给搜索用的字
        if solid && straight && inside {
            v.words = false;
            v.boxes.clear();
        }
        self.mark(s, area, stencil && s.odd_fill);
        Ok(())
    }

    fn form(
        &mut self,
        d: &Dict,
        (from, to): (usize, usize),
        resources: &Dict,
        s: &State,
        depth: usize,
    ) -> Res<()> {
        if depth >= MAX_FORMS {
            return no("这一页的内容太复杂");
        }
        let mut s = s.clone();
        let group = self.pdf.dict(d, b"Group")?;
        let is = |k: &[u8]| Ok::<_, String>(matches!(self.pdf.at(&group, k)?, Obj::Bool(true)));
        s.unsure |= is(b"K")? || s.blend && s.isolated;
        s.isolated |= is(b"I")?;
        if !group.is_empty() {
            // 整组一起叠上去，里面重新开始
            s.blend = false;
        }
        if let Ok(m) = <[f64; 6]>::try_from(self.pdf.numbers(d, b"Matrix")?) {
            s.m = times(m, s.m);
        }
        let area = <[f64; 4]>::try_from(self.pdf.numbers(d, b"BBox")?);
        let area = area.ok().map(ordered);
        s.clip = clipped(&s, area);
        s.bound = area.map_or(s.bound, |a| both(s.bound, placed(s.m, a).0));
        let own = match d.contains_key(&b"Resources"[..]) {
            true => &self.pdf.dict(d, b"Resources")?,
            false => resources,
        };
        let code = self.pdf.unpack(d, &self.pdf.b[from..to], MAX_UNPACKED)?;
        self.run(&code, own, s, depth + 1)
    }
}

fn ordered(a: Area) -> Area {
    [
        a[0].min(a[2]),
        a[1].min(a[3]),
        a[0].max(a[2]),
        a[1].max(a[3]),
    ]
}

fn clipped(s: &State, rect: Option<Area>) -> Option<Area> {
    let (area, straight) = placed(s.m, rect?);
    s.clip.filter(|_| straight).map(|c| both(c, area))
}

/// 页里的图片。
pub(super) struct Found {
    pub image: Kind,
    /// 黑白反过来存的
    pub inverted: bool,
    /// 怎么转才是正的；JPEG 自己写的拍摄方向不算，看 PDF 的程序也不管它
    pub turned: Orientation,
    /// 画出来的宽是高的几倍，转之前的
    pub shape: f64,
    pub pages: u32,
}

pub(super) enum Kind {
    Jpeg(Vec<u8>),
    Raw(DynamicImage),
}

pub(super) enum Page {
    /// 就是一张图片
    Scan(Found),
    /// 图片上还有别的，要整页叠起来
    Layers(Layers),
}

/// 要叠的一页，和其中画不了的。
pub(super) struct Layers {
    pub pages: u32,
    /// 页面上每个单位，扫描的图片有多少像素
    pub dense: f64,
    pub missing: Survey,
}

pub(super) fn page(raw: &[u8], n: u32) -> Res<Page> {
    let pdf = Pdf::open(raw)?;
    let (page, pages) = pdf.page(n as usize)?;
    let area = |k: &[u8]| -> Res<Option<Area>> {
        Ok(<[f64; 4]>::try_from(pdf.numbers(&page, k)?)
            .ok()
            .map(ordered))
    };
    let whole = area(b"MediaBox")?.ok_or(BROKEN)?;
    let shown = area(b"CropBox")?.map_or(whole, |c| both(c, whole));

    let mut code = vec![];
    for c in pdf.list(&page, b"Contents")? {
        if let Obj::Stream(d, from, to) = c {
            code.extend(pdf.unpack(&d, &pdf.b[from..to], MAX_UNPACKED)?);
            code.push(10);
        }
    }
    let pages = pages as u32;
    let mut r = Reader {
        pdf: &pdf,
        page: shown,
        hides: pdf.hides()?,
        steps: 0,
        before: false,
        wrote: false,
        image: None,
        survey: None,
    };
    let start = State {
        m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        clip: Some(shown),
        text: 0,
        white: false,
        blend: false,
        mask: false,
        faint: false,
        bound: shown,
        odd_fill: false,
        odd_stroke: false,
        no_font: false,
        isolated: false,
        unsure: false,
    };
    let resources = pdf.dict(&page, b"Resources")?;
    let why = match scan(&mut r, &page, &code, &resources, start.clone(), pages) {
        Ok(f) => return Ok(Page::Scan(f)),
        Err(e) if TRY.contains(&&*e) => e,
        Err(e) => return Err(e),
    };
    r.steps = 0;
    r.survey = Some(Survey::default());
    r.run(&code, &resources, start.clone(), 0)?;
    r.annotations(&page, &start)?;
    let missing = r.survey.take().unwrap_or_default();
    // 图片只占一小块的，是带插图的文件，不是扫描的
    if missing.images < size(shown) * 0.5 || missing.dense <= 0.0 {
        return Err(why);
    }
    if missing.boxes.iter().map(|b| size(*b)).sum::<f64>() > size(shown) * 0.25 {
        return no("这一页有大块画不准的内容，可能盖住了别的，所以没有给");
    }
    Ok(Page::Layers(Layers {
        pages,
        dense: missing.dense,
        missing,
    }))
}

/// 整页就是一张图片时，取出这张。
fn scan(
    r: &mut Reader,
    page: &Dict,
    code: &[u8],
    resources: &Dict,
    start: State,
    pages: u32,
) -> Res<Found> {
    let pdf = r.pdf;
    added(pdf, page)?;
    r.run(code, resources, start, 0)?;
    let Some(p) = r.image.take() else {
        return no(match (r.wrote, r.before) {
            (true, _) => "这一页是文字，不是扫描的图片；要读文字用 pdf.text@1",
            (_, true) => "这一页是画出来的图形，不是扫描的图片",
            _ => "这一页没有图片",
        });
    };
    let turn = pdf.at(page, b"Rotate")?.num().unwrap_or(0.0);
    let (turned, shape) = facing(p.m, turn)?;
    let (image, inverted) = pixels(pdf, &p)?;
    Ok(Found {
        image,
        inverted,
        turned,
        shape,
        pages,
    })
}

/// 看不看得见，和它的样子写在哪里。
fn look_of(pdf: &Pdf, d: &Dict) -> Res<(bool, Option<Obj>)> {
    let flags = pdf.at(d, b"F")?.index().unwrap_or(0);
    let r = pdf.numbers(d, b"Rect")?;
    let empty = r.len() != 4 || r[0] == r[2] || r[1] == r[3];
    let kind = pdf.at(d, b"Subtype")?;
    let look = match pdf.at(&pdf.dict(d, b"AP")?, b"N")? {
        o @ Obj::Stream(..) => Some(o),
        // 有几种样子，如勾没勾上
        Obj::Dict(all) => {
            let now = pdf.at(d, b"AS")?;
            let one = match pdf.at(&all, now.name())? {
                Obj::Null => pdf.at(&all, b"Off")?,
                o => o,
            };
            match one {
                o @ Obj::Stream(..) => Some(o),
                _ => return Ok((false, None)),
            }
        }
        _ => None,
    };
    let quiet = match kind.name() {
        b"Popup" => true,
        b"Link" => look.is_none(),
        // 没填的格子、看不见的签名
        b"Widget" => look.is_none() && matches!(pdf.at(d, b"V")?, Obj::Null | Obj::Dict(_)),
        _ => false,
    };
    // 2 是隐藏，32 是屏幕上不显示
    Ok((!quiet && flags & 34 == 0 && !empty, look))
}

impl Reader<'_, '_> {
    /// 叠整页时，另外加在页面上的那些。
    fn annotations(&mut self, page: &Dict, start: &State) -> Res<()> {
        let pdf = self.pdf;
        for a in pdf.list(page, b"Annots")? {
            let Some(d) = a.dict() else { continue };
            let (seen, look) = look_of(pdf, d)?;
            if !seen {
                continue;
            }
            if self.hides && d.contains_key(&b"OC"[..]) {
                return no(LAYERS);
            }
            let rect = <[f64; 4]>::try_from(pdf.numbers(d, b"Rect")?);
            let rect = ordered(rect.map_err(|_| BROKEN)?);
            let Some(Obj::Stream(form, from, to)) = look else {
                // 看 PDF 的程序会自己画；这几种画出来可能盖住下面的
                let kind = pdf.at(d, b"Subtype")?;
                let covers = matches!(
                    kind.name(),
                    b"Square" | b"Circle" | b"Polygon" | b"Stamp" | b"FreeText" | b"Redact"
                );
                self.mark(start, rect, covers);
                if let Some(v) = &mut self.survey {
                    v.notes = true;
                }
                continue;
            };
            let own = <[f64; 6]>::try_from(pdf.numbers(&form, b"Matrix")?).unwrap_or(start.m);
            let inner = <[f64; 4]>::try_from(pdf.numbers(&form, b"BBox")?);
            let (b, _) = placed(own, ordered(inner.map_err(|_| BROKEN)?));
            let (x, y) = (
                (rect[2] - rect[0]) / (b[2] - b[0]),
                (rect[3] - rect[1]) / (b[3] - b[1]),
            );
            if !x.is_finite() || !y.is_finite() {
                self.mark(start, rect, true);
                continue;
            }
            let mut s = start.clone();
            s.m = [x, 0.0, 0.0, y, rect[0] - x * b[0], rect[1] - y * b[1]];
            self.form(&form, (from, to), &Dict::new(), &s, 0)?;
        }
        Ok(())
    }
}

/// 另外加在页面上的：盖章、签名、批注、填的表单。
fn added(pdf: &Pdf, page: &Dict) -> Res<()> {
    for a in pdf.list(page, b"Annots")? {
        let Some(d) = a.dict() else { continue };
        if look_of(pdf, d)?.0 {
            return no(EXTRA);
        }
    }
    Ok(())
}

/// 图片在页面上朝哪边，和画出来的宽高比。
fn facing(m: Matrix, turn: f64) -> Res<(Orientation, f64)> {
    let (wide, high) = (m[0].hypot(m[1]), m[2].hypot(m[3]));
    // 两条边要差不多垂直
    let lean = (m[0] * m[2] + m[1] * m[3]) / (wide * high);
    if !(wide > 0.0 && high > 0.0 && lean.abs() < 0.17) {
        return no("这一页的图片是歪着变了形的，取不准");
    }
    // 屏幕上往右、往下各是图片的哪个方向；PDF 的纵坐标是朝上的
    let (mut right, mut down) = ((m[0], -m[1]), (-m[2], m[3]));
    let turns = turn / 90.0;
    if turns.fract() != 0.0 {
        return no(BROKEN);
    }
    for _ in 0..turns.rem_euclid(4.0) as u32 {
        (right, down) = ((-right.1, right.0), (-down.1, down.0));
    }
    let turned = match right.0.abs() >= right.1.abs() {
        true => match (right.0 > 0.0, down.1 > 0.0) {
            (true, true) => Orientation::NoTransforms,
            (true, false) => Orientation::FlipVertical,
            (false, true) => Orientation::FlipHorizontal,
            (false, false) => Orientation::Rotate180,
        },
        false => match (right.1 > 0.0, down.0 > 0.0) {
            (true, false) => Orientation::Rotate90,
            (true, true) => Orientation::Rotate90FlipH,
            (false, true) => Orientation::Rotate270,
            (false, false) => Orientation::Rotate270FlipH,
        },
    };
    Ok((turned, wide / high))
}

#[derive(Clone)]
enum Color {
    Gray,
    Rgb,
    /// 颜色表，每种颜色三个字节
    Table(Vec<u8>),
}

fn color(pdf: &Pdf, o: &Obj, resources: &Dict, depth: usize) -> Res<Color> {
    let o = pdf.get(o)?;
    match o.name() {
        b"DeviceGray" | b"G" | b"CalGray" => return Ok(Color::Gray),
        b"DeviceRGB" | b"RGB" | b"CalRGB" => return Ok(Color::Rgb),
        b"" => {}
        n if depth < 3 => {
            let named = pdf.dict(resources, b"ColorSpace")?;
            let o = named.get(n).ok_or(COLOR)?;
            return color(pdf, o, resources, depth + 1);
        }
        _ => return no(COLOR),
    }
    let Obj::Arr(a) = &o else { return no(COLOR) };
    let part = |i: usize| a.get(i).map_or(Ok(Obj::Null), |o| pdf.get(o));
    match part(0)?.name() {
        b"CalGray" | b"DeviceGray" => Ok(Color::Gray),
        b"CalRGB" | b"DeviceRGB" => Ok(Color::Rgb),
        b"ICCBased" => {
            let n = part(1)?.dict().map(|d| pdf.at(d, b"N")).transpose()?;
            match n.and_then(|n| n.index()) {
                Some(1) => Ok(Color::Gray),
                Some(3) => Ok(Color::Rgb),
                _ => no(COLOR),
            }
        }
        b"Indexed" | b"I" if depth < 3 => {
            let table = match part(3)? {
                Obj::Str(s) => s,
                Obj::Stream(d, from, to) => pdf.unpack(&d, &pdf.b[from..to], 1 << 20)?,
                _ => return no(BROKEN),
            };
            Ok(Color::Table(
                match color(pdf, &part(1)?, resources, depth + 1)? {
                    Color::Gray => table.iter().flat_map(|g| [*g; 3]).collect(),
                    Color::Rgb => table,
                    Color::Table(_) => return no(COLOR),
                },
            ))
        }
        _ => no(COLOR),
    }
}

/// 取出图片，和是不是黑白反过来的。
fn pixels(pdf: &Pdf, p: &Placed) -> Res<(Kind, bool)> {
    let d = &p.dict;
    if matches!(pdf.at(d, b"ImageMask")?, Obj::Bool(true)) {
        return no(BLEND);
    }
    if !matches!(pdf.at(d, b"SMask")?, Obj::Null) || !matches!(pdf.at(d, b"Mask")?, Obj::Null) {
        return no(BLEND);
    }
    let mut filters = pdf.filters(d)?;
    let data = &pdf.b[p.from..p.to];
    let jpeg = (filters.last()).is_some_and(|f| matches!(&f.0[..], b"DCTDecode" | b"DCT"));
    let last = jpeg.then(|| filters.pop()).flatten();
    // 先看认不认得这种存法，说得出更准的原因
    let most = MAX_DECODED as usize;
    if let Some((name, _)) = filters.last()
        && !matches!(
            &name[..],
            b"FlateDecode" | b"Fl" | b"ASCII85Decode" | b"A85"
        )
    {
        pdf.undo(&filters[filters.len() - 1..], b"", most)?;
    }
    let size = |k: &[u8], short: &[u8]| -> Res<u64> {
        let o = match pdf.at(d, k)? {
            Obj::Null => pdf.at(d, short)?,
            o => o,
        };
        let n = o.index().filter(|n| *n > 0).ok_or(BROKEN)?;
        Ok(n as u64)
    };
    let (w, h) = (size(b"Width", b"W")?, size(b"Height", b"H")?);
    if w > 100_000 || h > 100_000 || w * h > MAX_PIXELS {
        return Err(format!("这一页的图片太大：{w}×{h}，解开要用太多内存"));
    }
    let space = d.get(&b"ColorSpace"[..]).ok_or(COLOR)?;
    let space = color(pdf, space, &p.resources, 0)?;
    let each = if matches!(space, Color::Rgb) { 3 } else { 1 };
    let bits = match jpeg {
        true => 8,
        false => size(b"BitsPerComponent", b"BPC")?,
    };
    if !matches!(bits, 1 | 2 | 4 | 8) || each == 3 && bits != 8 {
        return no("这一页的图片的存法不支持");
    }
    let table = matches!(space, Color::Table(_));
    let top = if table {
        f64::from((1u32 << bits) - 1)
    } else {
        1.0
    };
    let decode = pdf.numbers(d, b"Decode")?;
    let inverted = match () {
        _ if decode.is_empty() || decode == [0.0, top].repeat(each) => false,
        _ if !table && decode == [1.0, 0.0].repeat(each) => true,
        _ => return no("这一页的图片的存法不支持"),
    };
    let data = pdf.undo(&filters, data, most)?;
    if let Some((_, params)) = last {
        let plain = pdf.at(&params, b"ColorTransform")?.num() == Some(0.0);
        let fits = jpeg_colors(&data) == Some(each) && !table && !(plain && each == 3);
        return match fits {
            true => Ok((Kind::Jpeg(data), inverted)),
            false => no(COLOR),
        };
    }

    let (w, h) = (w as usize, h as usize);
    let long = (w * each * bits as usize).div_ceil(8);
    if data.len() < long * h {
        return no("这一页的图片不完整");
    }
    let sample = |y: usize, x: usize| {
        let bits = bits as usize;
        let byte = data[y * long + x * bits / 8];
        let shift = 8 - bits - x * bits % 8;
        byte >> shift & (0xff >> (8 - bits)) as u8
    };
    let every = (0..h).flat_map(|y| (0..w).map(move |x| (y, x)));
    let (width, height) = (w as u32, h as u32);
    let image = match space {
        Color::Rgb => {
            let mut data = data;
            data.truncate(long * h);
            RgbImage::from_raw(width, height, data).map(DynamicImage::from)
        }
        Color::Gray => {
            let scale = 255 / ((1u32 << bits) - 1) as u8;
            let all = every.map(|(y, x)| sample(y, x) * scale).collect();
            GrayImage::from_raw(width, height, all).map(DynamicImage::from)
        }
        Color::Table(t) => {
            let mut all = Vec::with_capacity(w * h * 3);
            for (y, x) in every {
                let i = usize::from(sample(y, x)) * 3;
                all.extend(t.get(i..i + 3).ok_or(BROKEN)?);
            }
            RgbImage::from_raw(width, height, all).map(DynamicImage::from)
        }
    };
    Ok((Kind::Raw(image.ok_or(BROKEN)?), inverted))
}

/// JPEG 有几种颜色；三种但不是按常见的方式存的（YCbCr），返回空：解出来颜色会错。
fn jpeg_colors(b: &[u8]) -> Option<usize> {
    let mut at = 2;
    let mut adobe = None;
    loop {
        while b.get(at) == Some(&0xff) && b.get(at + 1) == Some(&0xff) {
            at += 1;
        }
        let kind = *b.get(at + 1).filter(|_| b[at] == 0xff)?;
        let long = usize::from(*b.get(at + 2)?) << 8 | usize::from(*b.get(at + 3)?);
        let body = b.get(at + 4..at + 2 + long)?;
        match kind {
            0xee if body.starts_with(b"Adobe") => adobe = body.get(11).copied(),
            0xda => return None,
            0xc4 | 0xc8 | 0xcc => {}
            0xc0..=0xcf => {
                let n = usize::from(*body.get(5)?);
                let named = body.get(6) == Some(&b'R') && body.get(9) == Some(&b'G');
                // Adobe 那段在前面；写着 0 的是没有转换过
                let odd = n == 3 && (adobe == Some(0) || adobe.is_none() && named);
                return (!odd).then_some(n);
            }
            _ => {}
        }
        at += 2 + long;
    }
}
