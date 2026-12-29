// ---- 解压和 XML：和另一个读取应用里的相同，要一起改 ----

/** 一个部件解压后最大多少字节，全部读过的合计最大多少。压缩炸弹在解压之前就会被拦下 */
const MAX_PART = 24 * 1024 * 1024;
const MAX_TOTAL = 48 * 1024 * 1024;
/** XML 最多套多少层。Word 里表格套文本框，一次约十几层 */
const MAX_DEPTH = 256;

/** 整个文件读不了，说明是给用户看的 */
class Unreadable extends Error {}

const broken = (what: string) => new Unreadable(`文件坏了，或没有传完整（${what}）`);

/** base64 的文件。要哪一段才解哪一段，图片等用不到的不花时间 */
class Source {
  readonly size: number;
  constructor(private text: string) {
    const padding = text.endsWith("==") ? 2 : text.endsWith("=") ? 1 : 0;
    if (text.length % 4 !== 0) throw broken("base64 的长度不对");
    this.size = (text.length / 4) * 3 - padding;
  }
  slice(from: number, to: number): Uint8Array {
    if (!(from >= 0 && from <= to && to <= this.size)) throw broken("位置超出文件末尾");
    const first = Math.floor(from / 3);
    const last = Math.ceil(to / 3);
    const out = new Uint8Array((last - first) * 3);
    const text = this.text;
    for (let i = first * 4, at = 0; at < out.length; i += 4) {
      const n = (letter(text, i) << 18) | (letter(text, i + 1) << 12) | (letter(text, i + 2) << 6) | letter(text, i + 3);
      out[at++] = n >> 16;
      out[at++] = n >> 8;
      out[at++] = n;
    }
    return out.subarray(from - first * 3, to - first * 3);
  }
}

const LETTERS = new Uint8Array(128).fill(255);
for (let i = 0; i < 64; i++) LETTERS["ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".charCodeAt(i)] = i;

function letter(text: string, i: number): number {
  const c = text.charCodeAt(i);
  if (c === 61 && i >= text.length - 2) return 0;
  const n = c < 128 ? LETTERS[c] : 255;
  if (n === 255) throw broken("不是 base64");
  return n;
}

const u16 = (b: Uint8Array, at: number) => b[at] | (b[at + 1] << 8);
const u32 = (b: Uint8Array, at: number) => (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)) >>> 0;

interface Entry {
  method: number;
  encrypted: boolean;
  crc: number;
  packed: number;
  size: number;
  at: number;
}

/** zip 里的部件，按名字读 */
class Zip {
  private entries = new Map<string, Entry>();
  private used = 0;
  constructor(private file: Source) {
    // 目录在最后，后面可能还有最多 64 KB 的注释
    const start = Math.max(0, file.size - 65557);
    const tail = file.slice(start, file.size);
    let end = tail.length - 22;
    while (end >= 0 && u32(tail, end) !== 0x06054b50) end--;
    if (end < 0) throw broken("找不到 zip 的目录");
    const count = u16(tail, end + 10);
    const length = u32(tail, end + 12);
    const from = u32(tail, end + 16);
    if (count === 0xffff || length === 0xffffffff || from === 0xffffffff) throw new Unreadable("用了 ZIP64 格式，读不了");
    // 前面多了别的内容时，位置都要往后挪
    const shift = start + end - length - from;
    const list = file.slice(from + shift, from + shift + length);
    for (let at = 0, i = 0; i < count; i++) {
      if (at + 46 > list.length || u32(list, at) !== 0x02014b50) throw broken("zip 的目录不完整");
      const name = u16(list, at + 28);
      const entry = {
        method: u16(list, at + 10), encrypted: (u16(list, at + 8) & 1) === 1, crc: u32(list, at + 16),
        packed: u32(list, at + 20), size: u32(list, at + 24), at: u32(list, at + 42) + shift,
      };
      // 名字不分大小写；同名的以第一个为准
      const key = utf8(list, at + 46, at + 46 + name).replace(/^\/+/, "").toLowerCase();
      if (!this.entries.has(key)) this.entries.set(key, entry);
      at += 46 + name + u16(list, at + 30) + u16(list, at + 32);
    }
  }
  has(name: string): boolean {
    return this.entries.has(name.toLowerCase());
  }
  /** 没有这个部件时为 undefined */
  read(name: string): Uint8Array | undefined {
    const e = this.entries.get(name.toLowerCase());
    if (!e) return undefined;
    if (e.encrypted) throw new Unreadable("文件有密码，读不了");
    this.used += e.size;
    if (e.size > MAX_PART || this.used > MAX_TOTAL) {
      throw new Unreadable(`内容太多：解压后超过 ${(e.size > MAX_PART ? MAX_PART : MAX_TOTAL) >> 20} MB`);
    }
    const head = this.file.slice(e.at, e.at + 30);
    if (u32(head, 0) !== 0x04034b50) throw broken(`${name} 的位置不对`);
    const from = e.at + 30 + u16(head, 26) + u16(head, 28);
    const packed = this.file.slice(from, from + e.packed);
    if (e.method !== 0 && e.method !== 8) throw new Unreadable(`用了不认识的压缩方式 ${e.method}，读不了`);
    const out = e.method === 8 ? inflate(packed, e.size) : packed;
    if (out.length !== e.size || crc32(out) !== e.crc) throw broken(`${name} 的校验和不对`);
    return out;
  }
}

const CRC = new Int32Array(256).map((_, n) => {
  for (let i = 0; i < 8; i++) n = n & 1 ? (n >>> 1) ^ 0xedb88320 : n >>> 1;
  return n;
});

function crc32(b: Uint8Array): number {
  const table = CRC;
  let c = -1;
  for (let i = 0, n = b.length; i < n; i++) c = table[(c ^ b[i]) & 255] ^ (c >>> 8);
  return ~c >>> 0;
}

/** 按每个符号的编码长度做一张查找表：低 4 位是长度，其余是符号 */
function codes(lengths: Uint8Array): { table: Uint16Array; bits: number } {
  const counts = new Uint16Array(16);
  for (const n of lengths) counts[n]++;
  counts[0] = 0;
  let bits = 15;
  while (bits > 1 && counts[bits] === 0) bits--;
  const next = new Uint16Array(17);
  let left = 1;
  for (let n = 1; n <= 15; n++) {
    left = (left << 1) - counts[n];
    if (left < 0) throw broken("压缩的内容不对");
    next[n + 1] = (next[n] + counts[n]) << 1;
  }
  const table = new Uint16Array(1 << bits);
  for (let symbol = 0; symbol < lengths.length; symbol++) {
    const n = lengths[symbol];
    if (n === 0) continue;
    let code = next[n]++;
    let reversed = 0;
    for (let i = 0; i < n; i++, code >>= 1) reversed = (reversed << 1) | (code & 1);
    for (let i = reversed; i < table.length; i += 1 << n) table[i] = (symbol << 4) | n;
  }
  return { table, bits };
}

const LENGTH_BASE = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DISTANCE_BASE = [
  1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const ORDER = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/** 解压 deflate。结果必须正好 `size` 字节，多一个字节也不接着做 */
function inflate(input: Uint8Array, size: number): Uint8Array {
  const out = new Uint8Array(size);
  const bad = () => broken("压缩的内容不对");
  let at = 0;
  let pos = 0;
  let buffer = 0;
  let have = 0;
  /** 至少留 n 位在 buffer 里；末尾之后当作 0，读过头才算错 */
  const fill = (n: number) => {
    while (have < n) {
      if (at >= input.length + 4) throw bad();
      buffer |= (at < input.length ? input[at] : 0) << have;
      at++;
      have += 8;
    }
  };
  const take = (n: number) => {
    if (n === 0) return 0;
    fill(n);
    const v = buffer & ((1 << n) - 1);
    buffer >>>= n;
    have -= n;
    return v;
  };
  const symbol = (c: { table: Uint16Array; bits: number }) => {
    fill(c.bits);
    const e = c.table[buffer & (c.table.length - 1)];
    const n = e & 15;
    if (n === 0) throw bad();
    buffer >>>= n;
    have -= n;
    return e >> 4;
  };
  for (let last = 0; !last;) {
    last = take(1);
    const kind = take(2);
    if (kind === 0) {
      take(have & 7);
      const n = take(8) | (take(8) << 8);
      take(8);
      take(8);
      // buffer 里可能还有几个整字节
      at -= have >> 3;
      buffer = 0;
      have = 0;
      if (at + n > input.length || pos + n > size) throw bad();
      out.set(input.subarray(at, at + n), pos);
      at += n;
      pos += n;
      continue;
    }
    if (kind === 3) throw bad();
    let lengths = new Uint8Array(320);
    let literals = 288;
    if (kind === 1) {
      lengths.fill(8, 0, 144).fill(9, 144, 256).fill(7, 256, 280).fill(8, 280, 288).fill(5, 288, 320);
    } else {
      literals = take(5) + 257;
      const distances = take(5) + 1;
      const few = new Uint8Array(19);
      for (let i = 0, n = take(4) + 4; i < n; i++) few[ORDER[i]] = take(3);
      const how = codes(few);
      const total = literals + distances;
      for (let i = 0; i < total;) {
        const s = symbol(how);
        if (s < 16) {
          lengths[i++] = s;
          continue;
        }
        const n = s === 16 ? take(2) + 3 : s === 17 ? take(3) + 3 : take(7) + 11;
        if ((s === 16 && i === 0) || i + n > total) throw bad();
        lengths.fill(s === 16 ? lengths[i - 1] : 0, i, i + n);
        i += n;
      }
      lengths = lengths.subarray(0, total);
    }
    const literal = codes(lengths.subarray(0, literals));
    const distance = codes(lengths.subarray(literals));
    const table = literal.table;
    const mask = table.length - 1;
    for (;;) {
      // 最常走的一步，写开了快一些
      if (have < literal.bits) fill(literal.bits);
      const e = table[buffer & mask];
      const used = e & 15;
      if (used === 0) throw bad();
      buffer >>>= used;
      have -= used;
      const s = e >> 4;
      if (s < 256) {
        if (pos >= size) throw bad();
        out[pos++] = s;
        continue;
      }
      if (s === 256) break;
      if (s > 285) throw bad();
      const n = LENGTH_BASE[s - 257] + take(LENGTH_EXTRA[s - 257]);
      const d = symbol(distance);
      if (d > 29) throw bad();
      const back = DISTANCE_BASE[d] + take(DISTANCE_EXTRA[d]);
      if (back > pos || pos + n > size) throw bad();
      if (back >= n) out.copyWithin(pos, pos - back, pos - back + n);
      else for (let i = pos; i < pos + n; i++) out[i] = out[i - back];
      pos += n;
    }
  }
  if (pos !== size || at - (have >> 3) > input.length) throw bad();
  return out;
}

/** 解码一段 UTF-8；坏的字节变成 � */
function utf8(b: Uint8Array, from: number, to: number): string {
  let s = "";
  for (let i = from; i < to;) {
    const c = b[i++];
    if (c < 0x80) {
      s += String.fromCharCode(c);
      continue;
    }
    const more = c >= 0xf0 ? 3 : c >= 0xe0 ? 2 : 1;
    let n = c & (0x3f >> more);
    let ok = c >= 0xc2 && c < 0xf5 && i + more <= to;
    for (let k = 0; ok && k < more; k++) {
      ok = (b[i + k] & 0xc0) === 0x80;
      n = (n << 6) | (b[i + k] & 0x3f);
    }
    if (!ok || (n >= 0xd800 && n < 0xe000) || n > 0x10ffff) {
      s += "\ufffd";
      continue;
    }
    i += more;
    s += n < 0x10000 ? String.fromCharCode(n) : String.fromCodePoint(n);
  }
  return s;
}

const ENTITIES: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

/** 换掉 &amp; &#20013; 这些写法 */
function unescape(s: string): string {
  if (!s.includes("&")) return s;
  return s.replace(/&(#x[0-9a-fA-F]{1,6}|#[0-9]{1,7}|[a-z]{2,4});/g, (whole, e: string) => {
    if (e[0] !== "#") return ENTITIES[e] ?? whole;
    const n = e[1] === "x" ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
    return n > 0 && n <= 0x10ffff && !(n >= 0xd800 && n < 0xe000) ? String.fromCodePoint(n) : "\ufffd";
  });
}

const ATTRIBUTES = new Map<string, RegExp>();

/** 从头到尾走一遍 XML。名字都不带前缀：同一个意思在不同软件存的文件里前缀可能不同 */
class Xml {
  /** 现在的元素；`depth` 是它里面的层数 */
  name = "";
  depth = 0;
  private at = 0;
  private from = 0;
  private end = 0;
  private closing = false;
  private quotes = [-2, -2];
  constructor(private xml: Uint8Array) {
    const encoding = /^[^>]*encoding=["']([^"']*)/.exec(utf8(xml, 0, Math.min(xml.length, 200)))?.[1] ?? "utf-8";
    if (xml[0] >= 0xfe || !/^(utf-?8|us-ascii)$/i.test(encoding)) throw new Unreadable("里面的 XML 不是 UTF-8，读不了");
  }
  /** 走到下一个开头或结尾。`<a/>` 算一个开头加一个结尾；走完了返回空 */
  next(): "open" | "close" | undefined {
    const xml = this.xml;
    if (this.closing) {
      this.closing = false;
      this.depth--;
      return "close";
    }
    for (;;) {
      const at = xml.indexOf(60, this.at);
      if (at < 0) {
        if (this.depth !== 0) throw broken("XML 没有写完");
        return undefined;
      }
      const c = xml[at + 1];
      if (this.collected !== undefined && at > this.at) this.collected += unescape(utf8(xml, this.at, at));
      if (c === 33 || c === 63) {
        this.at = this.special(at, c);
        continue;
      }
      const end = this.tagEnd(at);
      this.at = end + 1;
      if (c === 47) {
        this.depth--;
        if (this.depth < 0) throw broken("XML 的结尾对不上");
        this.name = this.local(at + 2, end);
        return "close";
      }
      this.depth++;
      if (this.depth > MAX_DEPTH) throw new Unreadable("里面的 XML 套得太深，读不了");
      this.from = at + 1;
      this.end = end;
      this.closing = xml[end - 1] === 47;
      this.name = this.local(at + 1, end);
      return "open";
    }
  }
  /** 跳过现在这个元素里剩下的全部内容 */
  skip(): void {
    for (const depth = this.depth; this.depth >= depth;) this.next();
  }
  /** 依次走到现在这个元素的下一层的每个开头；`each` 里没有走完的会跳过 */
  children(each: (name: string) => void): void {
    const depth = this.depth;
    for (;;) {
      if (this.next() === "close") {
        if (this.depth < depth) return;
        continue;
      }
      each(this.name);
      while (this.depth > depth) this.next();
    }
  }
  /** 现在这个元素里的文字，走到它的结尾 */
  text(): string {
    const depth = this.depth;
    this.collected = "";
    while (this.depth >= depth) this.next();
    const out = this.collected;
    this.collected = undefined;
    return out;
  }
  /** 不为 undefined 时，走过的文字都接在后面 */
  private collected: string | undefined;
  attribute(name: string): string | undefined {
    if (this.tag === undefined || this.tagAt !== this.from) {
      this.tag = utf8(this.xml, this.from, this.end);
      this.tagAt = this.from;
    }
    let re = ATTRIBUTES.get(name);
    if (!re) ATTRIBUTES.set(name, re = new RegExp(`[\\s:]${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`));
    const m = re.exec(this.tag);
    return m ? unescape(m[1] ?? m[2]) : undefined;
  }
  /** 没有这个属性，或不是数字时为 undefined */
  number(name: string): number | undefined {
    const n = parseInt(this.attribute(name) ?? "", 10);
    return Number.isFinite(n) ? n : undefined;
  }
  /** 像 <w:b/>、<w:b w:val="0"/> 这样的开关 */
  on(): boolean {
    return !["0", "false", "off"].includes(this.attribute("val") ?? "1");
  }
  private tag: string | undefined;
  private tagAt = -1;
  private local(from: number, end: number): string {
    const xml = this.xml;
    let to = from;
    for (; to < end; to++) {
      const c = xml[to];
      if (c === 58) from = to + 1;
      else if (c <= 32 || c === 47) break;
    }
    return String.fromCharCode.apply(null, xml.subarray(from, to) as unknown as number[]);
  }
  /** 属性的值里可以直接写 >，所以要跳过引号里的 */
  private tagEnd(from: number): number {
    const xml = this.xml;
    let end = xml.indexOf(62, from);
    for (let at = from; end >= 0;) {
      const a = this.quote(0, 34, at);
      const b = this.quote(1, 39, at);
      const open = a < 0 ? b : b < 0 ? a : Math.min(a, b);
      if (open < 0 || open > end) return end;
      const close = xml.indexOf(xml[open], open + 1);
      if (close < 0) break;
      at = close + 1;
      if (close > end) end = xml.indexOf(62, at);
    }
    throw broken("XML 没有写完");
  }
  /** 下一个引号在哪里；记着上次找到的，不重复找 */
  private quote(which: 0 | 1, byte: number, from: number): number {
    const known = this.quotes[which];
    if (known === -1 || known >= from) return known;
    return (this.quotes[which] = this.xml.indexOf(byte, from));
  }
  /** 注释、声明、CDATA，返回它后面的位置 */
  private special(at: number, c: number): number {
    const xml = this.xml;
    const after = (a: number, b: number, c: number) => {
      for (let i = xml.indexOf(c, at); i >= 0; i = xml.indexOf(c, i + 1)) {
        if (i >= at + 4 && xml[i - 1] === b && (a === 0 || xml[i - 2] === a)) return i + 1;
      }
      throw broken("XML 没有写完");
    };
    if (c === 63) return after(0, 63, 62);
    if (xml[at + 2] === 45) return after(45, 45, 62);
    if (xml[at + 2] !== 91) throw new Unreadable("里面的 XML 带着 DOCTYPE，不读");
    const end = after(93, 93, 62);
    if (this.collected !== undefined) this.collected += utf8(xml, at + 9, end - 3);
    return end;
  }
}

/** 文件开头不是 zip 时，说清是什么 */
function notZip(file: Source, what: string, old: string): Unreadable | undefined {
  const head = file.slice(0, Math.min(8, file.size));
  const starts = (...bytes: number[]) => bytes.every((b, i) => head[i] === b);
  if (starts(0x50, 0x4b)) return undefined;
  if (file.size === 0) return new Unreadable("文件是空的");
  if (starts(0x25, 0x50, 0x44, 0x46)) return new Unreadable(`这是 PDF，不是 ${what}`);
  if (starts(0x7b, 0x5c, 0x72, 0x74, 0x66)) return new Unreadable(`这是 RTF 文件，不是 ${what}`);
  if (!starts(0xd0, 0xcf, 0x11, 0xe0)) return new Unreadable(`不是 ${what}`);
  // 旧格式和加了密码的都是这种容器，看里面有没有叫 EncryptedPackage 的一项
  const all = file.slice(0, file.size);
  const name = "EncryptedPackage";
  for (let at = all.indexOf(69); at >= 0; at = all.indexOf(69, at + 1)) {
    let i = 0;
    while (i < name.length && all[at + i * 2] === name.charCodeAt(i) && all[at + i * 2 + 1] === 0) i++;
    if (i === name.length) return new Unreadable("文件有密码，读不了");
  }
  return new Unreadable(`这是旧格式的${old}，读不了；另存为 ${what} 就能读`);
}

/** 一个部件的关系：编号 → 指向的部件和类型 */
function relations(zip: Zip, part: string): Map<string, { type: string; target: string }> {
  const slash = part.lastIndexOf("/") + 1;
  const xml = zip.read(`${part.slice(0, slash)}_rels/${part.slice(slash)}.rels`);
  const out = new Map<string, { type: string; target: string }>();
  if (!xml) return out;
  const x = new Xml(xml);
  while (x.next()) {
    if (x.name !== "Relationship" || x.attribute("TargetMode") === "External") continue;
    const target = x.attribute("Target");
    const id = x.attribute("Id");
    if (!target || !id || out.has(id)) continue;
    const path: string[] = [];
    for (const p of (target.startsWith("/") ? target : part.slice(0, slash) + target).split("/")) {
      if (p === "..") path.pop();
      else if (p !== "." && p !== "") path.push(p);
    }
    out.set(id, { type: (x.attribute("Type") ?? "").split("/").pop() ?? "", target: path.join("/") });
  }
  return out;
}

/** 某一类关系指向的第一个部件 */
const related = (r: Map<string, { type: string; target: string }>, type: string) =>
  [...r.values()].find((v) => v.type === type)?.target;

/** 回复里的文字合计最多多少字节：一条消息最大 4 MB，留出写成 JSON 时多的 */
const MAX_TEXT = 3_500_000;

/** 写成 JSON 后大约多少字节 */
function bytes(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    n += c < 0x80 ? (c === 10 || c === 9 || c === 34 || c === 92 ? 2 : 1) : c < 0x800 ? 2 : c >= 0xd800 && c < 0xe000 ? 2 : 3;
  }
  return n;
}

// ---- 到这里为止相同 ----

/** 一格的数字按什么显示。千位逗号、货币符号、小数位数不管，给原来的数 */
type Shown = "number" | "date" | "time" | "both" | "elapsed" | "percent";

/** Excel 自带的格式只存编号，不存写法 */
function builtin(id: number): Shown {
  if (id === 9 || id === 10) return "percent";
  if ((id >= 14 && id <= 17) || (id >= 27 && id <= 31) || id === 36 || (id >= 50 && id <= 58)) return "date";
  if ((id >= 18 && id <= 21) || (id >= 32 && id <= 35) || id === 45 || id === 47) return "time";
  return id === 22 ? "both" : id === 46 ? "elapsed" : "number";
}

/** 从格式的写法看是不是日期等，如 yyyy"年"m"月" */
function kindOf(code: string): Shown {
  if (/^[^"]*\[(h+|m+|s+)\]/i.test(code)) return "elapsed";
  // 只看第一段；引号里的、反斜杠后面的、方括号里的都是照抄的文字或颜色
  const s = code.replace(/"[^"]*"|\\.|_.|\*.|\[[^\]]*\]|General|G\/通用格式|AM\/PM|A\/P|上午\/下午/gi, "").split(";")[0].toLowerCase();
  const time = /[hs]/.test(s);
  const date = /[ydg]/.test(s) || (s.includes("m") && !time);
  if (date || time) return date && time ? "both" : date ? "date" : "time";
  return s.includes("%") ? "percent" : "number";
}

const two = (n: number) => String(n).padStart(2, "0");

/** Excel 的日期是从 1900 年（或 1904 年）数起的天数 */
function showNumber(raw: string, kind: Shown, from1904: boolean): string {
  const n = Number(raw);
  if (raw.trim() === "" || !Number.isFinite(n)) return raw;
  // 0.1 + 0.2 存成 0.30000000000000004，Excel 只显示 15 位
  const plain = (v: number) => String(Number(v.toPrecision(15)));
  if (kind === "number") return plain(n);
  if (kind === "percent") return `${plain(n * 100)}%`;
  const seconds = Math.round(n * 86400);
  // 到 9999 年底为止，之外的 Excel 也显示不了
  if (seconds < 0 || n >= 2958466) return plain(n);
  const rest = seconds % 86400;
  const clock = (hours: number) => `${two(hours)}:${two(Math.floor(rest / 60) % 60)}${rest % 60 === 0 ? "" : `:${two(rest % 60)}`}`;
  if (kind === "elapsed") return clock(Math.floor(seconds / 3600));
  if (kind === "time") return clock(Math.floor(rest / 3600));
  const day = kind === "date" ? Math.floor(n) : Math.floor(seconds / 86400);
  // 第 0 天不是日期，多半是引用了空格子的公式
  if (!from1904 && day === 0) return kind === "date" ? plain(n) : clock(Math.floor(rest / 3600));
  // Excel 以为 1900 年有 2 月 29 日，那之前的要多加一天
  const date = !from1904 && day === 60
    ? "1900-02-29"
    : new Date((day + (from1904 ? 1462 : day < 60 ? 1 : 0) - 25569) * 86400000).toISOString().slice(0, 10);
  return kind === "date" ? date : `${date} ${clock(Math.floor(rest / 3600))}`;
}

/** 每种单元格样式怎么显示数字，按编号排 */
function readStyles(xml: Uint8Array | undefined): Shown[] {
  const out: Shown[] = [];
  if (!xml) return out;
  const own = new Map<number, Shown>();
  const x = new Xml(xml);
  x.next();
  x.children((name) => {
    if (name === "numFmts") x.children(() => own.set(x.number("numFmtId") ?? -1, kindOf(x.attribute("formatCode") ?? "")));
    else if (name === "cellXfs") {
      x.children(() => {
        const id = x.number("numFmtId") ?? 0;
        out.push(own.get(id) ?? builtin(id));
      });
    }
  });
  return out;
}

/** 一段文字：<t>，或分成几种字体的 <r><t>。注音不要 */
function richText(x: Xml): string {
  let out = "";
  x.children((name) => {
    if (name === "t") out += x.text();
    else if (name === "r") x.children((n) => n === "t" && (out += x.text()));
  });
  // 不能写进 XML 的字符存成 _x000D_ 这样
  return out.replace(/_x([0-9A-Fa-f]{4})_/g, (_, hex: string) => String.fromCharCode(parseInt(hex, 16))).replace(/\r\n?/g, "\n").replace(/[\0-\x08\x0b-\x1f]/g, "");
}

function readStrings(xml: Uint8Array | undefined): string[] {
  const out: string[] = [];
  if (!xml) return out;
  const x = new Xml(xml);
  x.next();
  x.children((name) => name === "si" && out.push(richText(x)));
  return out;
}

/** "AB12" → 第几列，从 0 开始；看不懂时为 undefined */
function column(place: string): number | undefined {
  let n = 0;
  let i = 0;
  for (; i < place.length; i++) {
    const c = place.charCodeAt(i) - 64;
    if (c < 1 || c > 26) break;
    n = n * 26 + c;
  }
  return i > 0 && n <= 16384 ? n - 1 : undefined;
}

/** 第几列，从 1 开始 → "AB" */
function letters(n: number): string {
  let out = "";
  for (; n > 0; n = Math.floor((n - 1) / 26)) out = String.fromCharCode(65 + ((n - 1) % 26)) + out;
  return out;
}

interface Row {
  row: number;
  hidden?: true;
  cells: string[];
}

interface Sheet {
  name: string;
  hidden: boolean;
  hidden_columns?: string[];
  rows: Row[];
}

interface Reply {
  sheets: Sheet[];
  skipped: string[];
  problem: string | null;
}

/** 没读出来的东西：一种一句，`#` 换成个数 */
type Missing = "# 个公式没有存下结果" | "# 张工作表里有图片、图表或文本框" | "# 张工作表里有批注" | "# 张图表页或宏表";

/** 一条消息里最多 20 万个值，留一点余地 */
const MAX_VALUES = 190_000;

class Book {
  missing = new Map<Missing, number>();
  private size = 0;
  private values = 0;
  constructor(private strings: string[], private styles: Shown[], private from1904: boolean) {}

  miss(what: Missing): void {
    this.missing.set(what, (this.missing.get(what) ?? 0) + 1);
  }

  /** 只留有内容的行；每行从 A 列写起，末尾的空格子不写 */
  sheet(x: Xml): { hidden_columns?: string[]; rows: Row[] } {
    const out: Row[] = [];
    let last = 0;
    let width = 0;
    const ranges: [number, number][] = [];
    x.next();
    x.children((name) => {
      if (name === "drawing") this.miss("# 张工作表里有图片、图表或文本框");
      if (name === "cols") {
        x.children(() => {
          if (["1", "true"].includes(x.attribute("hidden") ?? "")) ranges.push([x.number("min") ?? 1, x.number("max") ?? 0]);
        });
      }
      if (name !== "sheetData") return;
      x.children((n) => {
        if (n !== "row") return;
        last = x.number("r") ?? last + 1;
        const hidden = ["1", "true"].includes(x.attribute("hidden") ?? "");
        const cells = this.cells(x);
        if (cells.length === 0) return;
        width = Math.max(width, cells.length);
        this.add(30, cells.length + 4);
        out.push(hidden ? { row: last, hidden, cells } : { row: last, cells });
      });
    });
    // 后面没有内容的列不说
    const columns: string[] = [];
    for (const [from, to] of ranges) {
      for (let i = Math.max(1, from); i <= Math.min(to, width); i++) columns.push(letters(i));
    }
    if (columns.length === 0) return { rows: out };
    this.add(columns.length * 6, columns.length + 1);
    return { hidden_columns: columns, rows: out };
  }

  private add(size: number, values: number): void {
    this.size += size;
    this.values += values;
    if (this.size > MAX_TEXT || this.values > MAX_VALUES) throw new Unreadable("内容太多，一次交不出去；可以只读一张工作表");
  }

  private cells(x: Xml): string[] {
    const cells: string[] = [];
    let at = -1;
    x.children((name) => {
      if (name !== "c") return;
      at = column(x.attribute("r") ?? "") ?? at + 1;
      const value = this.cell(x);
      if (value === "") return;
      this.add(bytes(value) + 3 * Math.max(1, at - cells.length + 1), 0);
      while (cells.length < at) cells.push("");
      cells[at] = value;
    });
    return cells;
  }

  private cell(x: Xml): string {
    const type = x.attribute("t") ?? "n";
    const style = x.number("s") ?? 0;
    let value: string | undefined;
    let formula = false;
    x.children((name) => {
      if (name === "v") value = x.text();
      else if (name === "is") value = richText(x);
      else if (name === "f") formula = true;
    });
    // 有的软件给没算过的公式写一个空的结果；结果真的是空文字时，类型是 str
    if (value === undefined || (value === "" && type === "n")) {
      if (formula) this.miss("# 个公式没有存下结果");
      return "";
    }
    switch (type) {
      case "s": return this.strings[Number(value)] ?? "";
      case "b": return value.trim() === "1" ? "TRUE" : "FALSE";
      case "n": return showNumber(value, this.styles[style] ?? "number", this.from1904);
      default: return value;
    }
  }
}

function readBook(base64: string, only: string | undefined): Reply {
  const source = new Source(base64);
  const wrong = notZip(source, "Excel 文件（xlsx）", " Excel 文件（xls）或其他 Office 文件");
  if (wrong) throw wrong;
  const zip = new Zip(source);
  const main = related(relations(zip, ""), "officeDocument") ?? "xl/workbook.xml";
  if (!zip.has(main)) throw new Unreadable("不是 Excel 文件（xlsx），或文件坏了：里面没有工作簿");
  if (main.endsWith(".bin")) throw new Unreadable("这是 xlsb 格式，读不了；另存为 xlsx 就能读");
  const links = relations(zip, main);
  const read = (type: string) => {
    const target = related(links, type);
    return target === undefined ? undefined : zip.read(target);
  };

  const listed: { name: string; hidden: boolean; id: string }[] = [];
  let from1904 = false;
  const x = new Xml(zip.read(main)!);
  x.next();
  if (x.name === "document") throw new Unreadable("这是 Word 文件，不是 Excel 文件");
  if (x.name === "presentation") throw new Unreadable("这是 PowerPoint 文件，不是 Excel 文件");
  if (x.name !== "workbook") throw new Unreadable("不是 Excel 文件（xlsx）");
  x.children((name) => {
    if (name === "workbookPr") from1904 = ["1", "true"].includes(x.attribute("date1904") ?? "");
    else if (name === "sheets") {
      x.children(() => listed.push({
        name: x.attribute("name") ?? "",
        hidden: (x.attribute("state") ?? "visible") !== "visible",
        id: x.attribute("id") ?? "",
      }));
    }
  });
  const wanted = only === undefined ? listed : listed.filter((s) => s.name === only);
  if (only !== undefined && wanted.length === 0) {
    throw new Unreadable(`没有叫“${only}”的工作表，有：${listed.map((s) => s.name).join("、")}`.slice(0, 500));
  }

  const book = new Book(readStrings(read("sharedStrings")), readStyles(read("styles")), from1904);
  const sheets: Sheet[] = [];
  for (const { name, hidden, id } of wanted) {
    const link = links.get(id);
    if (link && link.type !== "worksheet") {
      book.miss("# 张图表页或宏表");
      continue;
    }
    const xml = link && zip.read(link.target);
    if (!link || !xml) throw broken(`找不到工作表“${name}”`);
    sheets.push({ name, hidden, ...book.sheet(new Xml(xml)) });
    if (related(relations(zip, link.target), "comments") !== undefined) book.miss("# 张工作表里有批注");
  }
  return { sheets, skipped: [...book.missing].map(([what, n]) => what.replace("#", String(n))), problem: null };
}

export default async function main(message: Message): Promise<Reply | undefined> {
  if (message.kind !== "request") return undefined;
  const { file, sheet } = message.args as { file: string; sheet?: string };
  try {
    return readBook(file, sheet);
  } catch (e) {
    // 文件读不了不算这个应用出错，说清原因交回去
    if (e instanceof Unreadable) return { sheets: [], skipped: [], problem: e.message };
    throw e;
  }
}
