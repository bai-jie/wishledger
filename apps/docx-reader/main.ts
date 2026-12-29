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

// ---- 编号 ----

const repeat = (letters: string, n: number) => letters[(n - 1) % letters.length].repeat(Math.ceil(n / letters.length));
/** 连着的一组字符里的第 n 个，如 ① ② */
const nth = (first: number, count: number, n: number) => (n <= count ? String.fromCharCode(first + n - 1) : String(n));

function roman(n: number): string {
  if (n > 3999) return String(n);
  let out = "";
  const steps: [number, string][] = [
    [1000, "m"], [900, "cm"], [500, "d"], [400, "cd"], [100, "c"], [90, "xc"], [50, "l"], [40, "xl"], [10, "x"], [9, "ix"], [5, "v"], [4, "iv"], [1, "i"],
  ];
  for (const [value, letters] of steps) {
    for (; n >= value; n -= value) out += letters;
  }
  return out;
}

/** 十一、一百零二。`digits` 是零到九，`units` 是十、百、千 */
function chinese(n: number, digits: string, units: string): string {
  if (n > 9999) return String(n);
  let out = "";
  let zero = false;
  for (let i = 3; i >= 0; i--) {
    const d = Math.floor(n / 10 ** i) % 10;
    if (d === 0) {
      zero = out !== "";
      continue;
    }
    out += (zero ? digits[0] : "") + digits[d] + (i > 0 ? units[i - 1] : "");
    zero = false;
  }
  return digits[1] === "一" && n >= 10 && n < 20 ? out.slice(1) : out;
}

/** 按 Word 的编号格式写一个数；不认识的格式写成 1、2、3 */
function counted(n: number, format: string): string {
  if (format === "none") return "";
  if (n < 1) return String(n);
  switch (format) {
    case "decimalZero": return n < 10 ? `0${n}` : String(n);
    case "upperLetter": return repeat("ABCDEFGHIJKLMNOPQRSTUVWXYZ", n);
    case "lowerLetter": return repeat("abcdefghijklmnopqrstuvwxyz", n);
    case "upperRoman": return roman(n).toUpperCase();
    case "lowerRoman": return roman(n);
    case "chineseCounting":
    case "chineseCountingThousand":
    case "taiwaneseCounting":
    case "taiwaneseCountingThousand":
    case "japaneseCounting": return chinese(n, "零一二三四五六七八九", "十百千");
    case "chineseLegalSimplified": return chinese(n, "零壹贰叁肆伍陆柒捌玖", "拾佰仟");
    case "ideographLegalTraditional": return chinese(n, "零壹貳參肆伍陸柒捌玖", "拾佰仟");
    case "ideographDigital":
    case "japaneseDigitalTenThousand":
    case "taiwaneseDigital": return String(n).replace(/\d/g, (d) => "〇一二三四五六七八九"[+d]);
    case "ideographTraditional": return n <= 10 ? "甲乙丙丁戊己庚辛壬癸"[n - 1] : String(n);
    case "ideographZodiac": return n <= 12 ? "子丑寅卯辰巳午未申酉戌亥"[n - 1] : String(n);
    case "decimalEnclosedCircle":
    case "decimalEnclosedCircleChinese": return nth(0x2460, 20, n);
    case "decimalEnclosedParen": return nth(0x2474, 20, n);
    case "decimalEnclosedFullstop": return nth(0x2488, 20, n);
    case "ideographEnclosedCircle": return nth(0x3280, 10, n);
    case "decimalFullWidth":
    case "decimalFullWidth2": return String(n).replace(/\d/g, (d) => "０１２３４５６７８９"[+d]);
    default: return String(n);
  }
}

interface Level {
  start: number;
  format: string;
  text: string;
  legal: boolean;
  restart?: number;
  tight: boolean;
  style?: string;
  font?: string;
}

interface Style {
  basedOn?: string;
  list?: string;
  level?: number;
  hidden?: boolean;
}

function readLevel(x: Xml): Level {
  const level: Level = { start: 0, format: "decimal", text: "", legal: false, tight: false };
  const one = (name: string) => {
    const value = x.attribute("val") ?? "";
    if (name === "start") level.start = parseInt(value, 10) || 0;
    else if (name === "numFmt") level.format = value;
    else if (name === "lvlText") level.text = value;
    else if (name === "isLgl") level.legal = x.on();
    else if (name === "lvlRestart") level.restart = parseInt(value, 10) || 0;
    else if (name === "suff") level.tight = value === "nothing";
    else if (name === "pStyle") level.style = value;
    else if (name === "rPr") x.children((n) => n === "rFonts" && (level.font = x.attribute("ascii") ?? x.attribute("hAnsi")));
    // 新的格式写在 Choice 里，旧软件能懂的写在 Fallback 里
    else if (name === "AlternateContent") x.children((n) => n === "Fallback" && x.children(one));
  };
  x.children(one);
  return level;
}

/** 段落的编号。Word 存的是“用哪个列表的第几层”，显示的数字要自己数 */
class Numbering {
  private lists = new Map<string, { base: string; starts: Map<number, number>; levels: Map<number, Level> }>();
  private bases = new Map<string, { levels: Map<number, Level>; link?: string }>();
  private counts = new Map<string, number[]>();
  private started = new Set<string>();
  constructor(xml: Uint8Array | undefined, private styles: Styles) {
    if (!xml) return;
    const x = new Xml(xml);
    x.next();
    x.children((name) => {
      if (name === "abstractNum") {
        const base: { levels: Map<number, Level>; link?: string } = { levels: new Map() };
        this.bases.set(x.attribute("abstractNumId") ?? "", base);
        x.children((n) => {
          if (n === "lvl") base.levels.set(x.number("ilvl") ?? 0, readLevel(x));
          else if (n === "numStyleLink") base.link = x.attribute("val");
        });
      } else if (name === "num") {
        const list = { base: "", starts: new Map<number, number>(), levels: new Map<number, Level>() };
        this.lists.set(x.attribute("numId") ?? "", list);
        x.children((n) => {
          if (n === "abstractNumId") list.base = x.attribute("val") ?? "";
          if (n !== "lvlOverride") return;
          const at = x.number("ilvl") ?? 0;
          x.children((m) => {
            if (m === "startOverride") list.starts.set(at, x.number("val") ?? 0);
            else if (m === "lvl") list.levels.set(at, readLevel(x));
          });
        });
      }
    });
  }
  /** 这一段前面的编号，并往下数一个。没有编号时为空 */
  label(style: string | undefined, direct: { list?: string; level?: number }): string {
    const from = this.styles.list(style);
    const id = direct.list ?? from.list;
    const list = this.lists.get(id ?? "0");
    if (!list) return "";
    let key = list.base;
    let base = this.bases.get(key);
    if (base?.link !== undefined) {
      key = this.lists.get(this.styles.list(base.link).list ?? "")?.base ?? key;
      base = this.bases.get(key);
    }
    if (!base) return "";
    const levels = base.levels;
    const level = (i: number) => list.levels.get(i) ?? levels.get(i);
    let at = direct.level ?? from.level;
    if (at === undefined) at = [...levels].find(([, l]) => l.style !== undefined && l.style === style)?.[0] ?? 0;
    const own = level(at);
    if (!own) return "";
    const counts = this.counts.get(key) ?? [];
    this.counts.set(key, counts);
    // 跳过的上层也算数过一个：第二章下面直接写 2.1.1，再往后是 2.2
    for (let i = 0; i < at; i++) counts[i] ??= list.starts.get(i) ?? level(i)?.start ?? 1;
    const once = `${id}:${at}`;
    const restart = list.starts.get(at);
    if (restart !== undefined && !this.started.has(once)) counts[at] = restart;
    else counts[at] = counts[at] === undefined ? own.start : counts[at] + 1;
    this.started.add(once);
    // 下面的层重新数
    for (let i = at + 1; i < 9; i++) {
      if (at < (level(i)?.restart ?? i)) delete counts[i];
    }
    if (own.format === "bullet") {
      // 有的软件用空白的圆点接着写上一项
      const mark = own.text.replace(/[\s\uf020]+/g, "");
      if (mark === "") return own.text === "" ? "" : "  ".repeat(at + 1);
      const code = mark.charCodeAt(0).toString(16).toUpperCase().replace(/^F0/, "");
      const box = "☐☑☒✓✔✗✘".includes(mark) ? mark : BOXES[own.font ?? ""]?.[code];
      return `${"  ".repeat(at)}${box ?? "•"} `;
    }
    const text = own.text.replace(/%([1-9])/g, (_, d: string) => {
      const i = +d - 1;
      const l = level(i);
      return l ? counted(counts[i], own.legal && l.format !== "none" ? "decimal" : l.format) : "";
    });
    return text === "" || own.tight ? text : `${text} `;
  }
}

class Styles {
  private styles = new Map<string, Style>();
  private normal: string | undefined;
  constructor(xml: Uint8Array | undefined) {
    if (!xml) return;
    const x = new Xml(xml);
    x.next();
    x.children((name) => {
      if (name !== "style") return;
      const id = x.attribute("styleId") ?? "";
      const style: Style = {};
      this.styles.set(id, style);
      if (x.attribute("type") === "paragraph" && x.attribute("default") !== undefined && x.attribute("default") !== "0") this.normal = id;
      x.children((n) => {
        if (n === "basedOn") style.basedOn = x.attribute("val");
        else if (n === "rPr") x.children((m) => m === "vanish" && (style.hidden = x.on()));
        else if (n === "pPr") x.children((m) => m === "numPr" && Object.assign(style, readList(x)));
      });
    });
  }
  /** 从自己开始，一直找到最上面的样式 */
  private find<T>(id: string | undefined, get: (s: Style) => T | undefined): T | undefined {
    for (let i = 0, at = id; i < 20 && at !== undefined; i++) {
      const s = this.styles.get(at);
      if (!s) return undefined;
      const v = get(s);
      if (v !== undefined) return v;
      at = s.basedOn;
    }
    return undefined;
  }
  list(style: string | undefined): { list?: string; level?: number } {
    const id = style ?? this.normal;
    return { list: this.find(id, (s) => s.list), level: this.find(id, (s) => s.level) };
  }
  hidden(style: string | undefined): boolean {
    return this.find(style, (s) => s.hidden) ?? false;
  }
}

function readList(x: Xml): { list?: string; level?: number } {
  const out: { list?: string; level?: number } = {};
  x.children((name) => {
    if (name === "numId") out.list = x.attribute("val");
    else if (name === "ilvl") out.level = x.number("val");
  });
  return out;
}

// ---- 正文 ----

/** Wingdings 里常见的勾选框，合同和表单里用来表示选了哪项 */
const BOXES: Record<string, Record<string, string>> = {
  "Wingdings": { FE: "☑", FD: "☒", A8: "☐", "6F": "☐", FC: "✓", FB: "✗" },
  "Wingdings 2": { "52": "☑", "53": "☒", "54": "☒", A3: "☐", "2A": "☐", "50": "✓", "4F": "✗" },
};

/** 没读出来的东西：一种一句，`#` 换成个数 */
type Missing =
  | "# 张图片" | "# 个图表" | "# 个 SmartArt 图形" | "# 个嵌入的文件" | "# 处插入的其他文档" | "# 条批注" | "# 处修订里删掉的文字"
  | "# 处隐藏的文字" | "# 个认不出的符号" | "# 个表单控件（勾选框等）" | "# 处公式写成了一行，复杂的可能不准" | "# 处域没有写完，后面的文字可能没读出";

/** 一段正在读的内容：正文、一个单元格、一个文本框、一条脚注…… */
interface Story {
  lines: string[];
  /** 段落标记被删掉的段落，和下一段连在一起 */
  carry: string;
}

class Reader {
  missing = new Map<Missing, number>();
  /** 页眉页脚的关系编号，按出现的顺序 */
  headers: string[] = [];
  /** 引用过的脚注和尾注的编号，按出现的顺序 */
  notes = { footnote: [] as string[], endnote: [] as string[] };
  private fields: boolean[] = [];
  private line = "";
  private boxes: string[] = [];
  constructor(private styles: Styles, private numbering: Numbering, private evenPages: boolean) {}

  miss(what: Missing): void {
    this.missing.set(what, (this.missing.get(what) ?? 0) + 1);
  }

  /** 读一个部件里的一块，如 body、hdr、footnote */
  part(x: Xml): string {
    this.fields = [];
    const lines = this.story(x);
    if (this.fields.includes(false)) this.miss("# 处域没有写完，后面的文字可能没读出");
    return tidy(lines);
  }

  private story(x: Xml): string[] {
    const story: Story = { lines: [], carry: "" };
    x.children((name) => this.block(x, name, story));
    if (story.carry !== "") story.lines.push(story.carry);
    return story.lines;
  }

  private block(x: Xml, name: string, story: Story): void {
    const inside = () => x.children((n) => this.block(x, n, story));
    switch (name) {
      case "p": return this.paragraph(x, story);
      case "tbl": {
        const rows: string[] = [];
        x.children((n) => this.row(x, n, rows));
        story.lines.push(...rows);
        return;
      }
      case "sdt": return x.children((n) => n === "sdtContent" && inside());
      case "ins":
      case "moveTo":
      case "customXml": return inside();
      case "AlternateContent": return choose(x, (n) => this.block(x, n, story));
      case "altChunk": return this.miss("# 处插入的其他文档");
      case "sectPr": return this.section(x);
    }
  }

  private paragraph(x: Xml, story: Story): void {
    // 文本框里也有段落，读完要接着读外面的
    const outer = { line: this.line, boxes: this.boxes };
    this.line = "";
    this.boxes = [];
    let style: string | undefined;
    let list: { list?: string; level?: number } = {};
    let joined = false;
    x.children((name) => {
      if (name !== "pPr") return this.inline(x, name, this.styles.hidden(style));
      x.children((n) => {
        if (n === "pStyle") style = x.attribute("val");
        else if (n === "numPr") list = readList(x);
        else if (n === "sectPr") this.section(x);
        else if (n === "rPr") x.children((m) => (joined = joined || m === "del" || m === "moveFrom"));
      });
    });
    const text = story.carry + this.line;
    if (joined) {
      story.carry = text;
    } else {
      story.carry = "";
      story.lines.push(this.numbering.label(style, list) + text);
    }
    story.lines.push(...this.boxes);
    this.line = outer.line;
    this.boxes = outer.boxes;
  }

  /** 段落里的一项 */
  private inline(x: Xml, name: string, hidden: boolean): void {
    const inside = () => x.children((n) => this.inline(x, n, hidden));
    switch (name) {
      case "r": return this.run(x, hidden);
      case "ins":
      case "moveTo":
      case "hyperlink":
      case "smartTag":
      case "customXml":
      case "fldSimple":
      case "dir":
      case "bdo": return inside();
      case "sdt": return x.children((n) => n === "sdtContent" && inside());
      case "del": return this.deleted(x);
      case "AlternateContent": return choose(x, (n) => this.inline(x, n, hidden));
      case "oMath":
      case "oMathPara": return this.formula(x);
      case "subDoc": return this.miss("# 处插入的其他文档");
    }
  }

  private deleted(x: Xml): void {
    let any = false;
    const depth = x.depth;
    while (x.depth >= depth) any = (x.next() === "open" && x.name === "delText") || any;
    if (any) this.miss("# 处修订里删掉的文字");
  }

  private formula(x: Xml): void {
    const text = this.math(x);
    if (text === "") return;
    this.miss("# 处公式写成了一行，复杂的可能不准");
    this.add(text);
  }

  /** 公式里的一块写成一行，如 (a+b)/2、x^2、√(b+1) */
  private math(x: Xml): string {
    const what = x.name;
    /** 每一部分写成什么；e 可以有几个 */
    const parts: Record<string, string> = {};
    const several: string[] = [];
    const chars: Record<string, string | undefined> = {};
    let all = "";
    x.children((name) => {
      if (name === "del" || name === "moveFrom") {
        if (name === "del") this.deleted(x);
      } else if (name === "t") {
        all += x.text();
      } else if (name.endsWith("Pr")) {
        x.children((n) => (chars[n] = x.attribute("val") ?? ""));
      } else {
        const s = this.math(x);
        parts[name] = s;
        if (name === "e" || name === "mr") several.push(s);
        all += s;
      }
    });
    const one = (name: string) => {
      const s = parts[name] ?? "";
      return /^(\p{L}*|[\d.]+)$/u.test(s) ? s : `(${s})`;
    };
    const low = parts.sub ? `_${one("sub")}` : "";
    const high = parts.sup ? `^${one("sup")}` : "";
    switch (what) {
      case "f": return chars.type === "noBar" ? `(${parts.num ?? ""}; ${parts.den ?? ""})` : `${one("num")}/${one("den")}`;
      case "sSup":
      case "sSub":
      case "sSubSup": return one("e") + low + high;
      case "sPre": return low + high + one("e");
      case "rad": return `√${parts.deg ? `[${parts.deg}]` : ""}${one("e")}`;
      case "nary": return `${chars.chr ?? "∫"}${low}${high} ${parts.e ?? ""}`;
      case "limLow": return `${one("e")}_${one("lim")}`;
      case "limUpp": return `${one("e")}^${one("lim")}`;
      case "func": return `${parts.fName ?? ""} ${one("e")}`;
      case "d": return (chars.begChr ?? "(") + several.join(chars.sepChr ?? "|") + (chars.endChr ?? ")");
      case "mr": return several.join(", ");
      case "m": return `[${several.join("; ")}]`;
      case "eqArr": return several.join("; ");
      default: return all;
    }
  }

  /** 域的代码不要，只要显示的结果 */
  private add(text: string): void {
    if (!this.fields.includes(false)) this.line += text;
  }

  private run(x: Xml, hidden: boolean): void {
    let secret = hidden;
    let counted = false;
    x.children((name) => {
      if (name === "rPr") {
        let direct: boolean | undefined;
        x.children((n) => {
          if (n === "vanish") direct = x.on();
          else if (n === "rStyle") secret = secret || this.styles.hidden(x.attribute("val"));
        });
        secret = direct ?? secret;
      } else if (name === "fldChar") {
        this.field(x);
      } else if (!secret) {
        this.piece(x, name);
      } else if (name === "t" && !counted) {
        counted = true;
        this.miss("# 处隐藏的文字");
      }
    });
  }

  private piece(x: Xml, name: string): void {
    switch (name) {
      case "t": return this.add(x.text());
      case "tab":
      case "ptab": return this.add("\t");
      case "br":
      case "cr": return this.add("\n");
      case "noBreakHyphen": return this.add("-");
      case "sym": {
        const box = BOXES[x.attribute("font") ?? ""]?.[(x.attribute("char") ?? "").toUpperCase().replace(/^F0/, "")];
        return box ? this.add(box) : this.miss("# 个认不出的符号");
      }
      case "footnoteReference":
      case "endnoteReference": {
        const foot = name === "footnoteReference";
        const list = foot ? this.notes.footnote : this.notes.endnote;
        const id = x.attribute("id") ?? "";
        if (!list.includes(id)) list.push(id);
        return this.add(`[${foot ? "注" : "尾注"}${list.indexOf(id) + 1}]`);
      }
      case "commentReference": return this.miss("# 条批注");
      // 注音只留被注的字
      case "ruby": return x.children((n) => n === "rubyBase" && x.children((m) => this.inline(x, m, false)));
      case "AlternateContent": return choose(x, (n) => this.piece(x, n));
      case "drawing":
      case "pict": return x.children((n) => this.shape(x, n));
      // 里面的图片只是嵌入的文件的样子
      case "object": {
        let control = false;
        const depth = x.depth;
        while (x.depth >= depth) control = (x.next() === "open" && x.name === "control") || control;
        return this.miss(control ? "# 个表单控件（勾选框等）" : "# 个嵌入的文件");
      }
    }
  }

  private field(x: Xml): void {
    const type = x.attribute("fldCharType");
    if (type === "separate") {
      if (this.fields.length > 0) this.fields[this.fields.length - 1] = true;
    } else if (type === "end") {
      this.fields.pop();
    } else if (type === "begin") {
      // 旧式表单的勾选框和下拉框，选了什么只写在这里
      x.children((n) => n === "ffData" && x.children((kind) => {
        if (kind !== "checkBox" && kind !== "ddList") return;
        let value: number | undefined;
        let otherwise = 0;
        const entries: string[] = [];
        x.children((m) => {
          if (m === "checked") value = x.on() ? 1 : 0;
          else if (m === "result") value = x.number("val");
          else if (m === "default") otherwise = kind === "checkBox" ? +x.on() : x.number("val") ?? 0;
          else if (m === "listEntry") entries.push(x.attribute("val") ?? "");
        });
        this.add((kind === "checkBox" ? ["☐", "☑"] : entries)[value ?? otherwise] ?? "");
      }));
      this.fields.push(false);
    }
  }

  /** 图形里的一项：只要文本框里的文字，图片等数一下 */
  private shape(x: Xml, name: string): void {
    switch (name) {
      case "txbxContent": {
        const fields = this.fields;
        this.fields = [];
        this.boxes.push(...this.story(x));
        this.fields = fields;
        return;
      }
      case "AlternateContent": return choose(x, (n) => this.shape(x, n));
      case "blip":
      case "imagedata": return this.miss("# 张图片");
      case "chart": return this.miss("# 个图表");
      case "relIds": return this.miss("# 个 SmartArt 图形");
      case "control": return this.miss("# 个表单控件（勾选框等）");
      // 艺术字和水印
      case "textpath": {
        const text = x.attribute("string");
        if (text) this.boxes.push(text);
        return;
      }
    }
    x.children((n) => this.shape(x, n));
  }

  /** 表格的一行：单元格之间是制表符，合并的格子占几列就空几列 */
  private row(x: Xml, name: string, rows: string[]): void {
    const inside = () => x.children((n) => this.row(x, n, rows));
    if (name === "sdt") return x.children((n) => n === "sdtContent" && inside());
    if (name === "customXml") return inside();
    if (name !== "tr") return;
    const cells: string[] = [];
    let drop = false;
    const cell = (n: string) => {
      if (n === "trPr") {
        x.children((m) => {
          if (m === "del") this.miss("# 处修订里删掉的文字");
          else if (m === "hidden" && x.on()) this.miss("# 处隐藏的文字");
          else return;
          drop = true;
        });
      } else if (n === "sdt") {
        x.children((m) => m === "sdtContent" && x.children(cell));
      } else if (n === "customXml") {
        x.children(cell);
      } else if (n === "tc" && !drop) {
        const story: Story = { lines: [], carry: "" };
        let span = 1;
        let gone = false;
        x.children((m) => {
          if (m === "tcPr") {
            x.children((k) => {
              if (k === "gridSpan") span = Math.min(63, Math.max(1, x.number("val") ?? 1));
              else if (k === "cellDel") gone = true;
            });
          } else if (!gone) this.block(x, m, story);
        });
        if (gone) return this.miss("# 处修订里删掉的文字");
        cells.push([...story.lines, story.carry].join(" ").replace(/\s+/g, " ").trim() + "\t".repeat(span - 1));
      }
    };
    x.children(cell);
    if (!drop) rows.push(cells.join("\t"));
  }

  /** 一节的设置：只记下会显示的页眉页脚 */
  private section(x: Xml): void {
    const found: { type: string; id: string }[] = [];
    let first = false;
    x.children((name) => {
      if (name === "headerReference" || name === "footerReference") {
        found.push({ type: x.attribute("type") ?? "default", id: x.attribute("id") ?? "" });
      } else if (name === "titlePg") first = x.on();
    });
    for (const { type, id } of found) {
      if ((type === "first" && !first) || (type === "even" && !this.evenPages)) continue;
      if (!this.headers.includes(id)) this.headers.push(id);
    }
  }
}

/** 同一处内容的几种写法只取一种：新的写法在前面 */
function choose(x: Xml, each: (name: string) => void): void {
  let done = false;
  x.children((name) => {
    if (done || (name !== "Choice" && name !== "Fallback")) return;
    done = true;
    x.children(each);
  });
}

/** 去掉行尾的空白、多余的空行和不能显示的字符 */
function tidy(lines: string[]): string {
  return lines.join("\n").replace(/[\0-\x08\x0b-\x1f]/g, "").replace(/[ \t]+$/gm, "").replace(/\n{3,}/g, "\n\n").replace(/^\n+|\n+$/g, "");
}

interface Reply {
  text: string;
  headers: string;
  notes: string;
  skipped: string[];
  problem: string | null;
}

function readDocument(base64: string): Reply {
  const source = new Source(base64);
  const wrong = notZip(source, "Word 文件（docx）", " Word 文件（doc）或其他 Office 文件");
  if (wrong) throw wrong;
  const zip = new Zip(source);
  const main = related(relations(zip, ""), "officeDocument") ?? "word/document.xml";
  if (!zip.has(main)) throw new Unreadable("不是 Word 文件（docx），或文件坏了：里面没有正文");
  const links = relations(zip, main);
  const read = (type: string) => {
    const target = related(links, type);
    return target === undefined ? undefined : zip.read(target);
  };
  const styles = new Styles(read("styles"));
  const numbers = read("numbering");
  const settings = read("settings");
  let evenPages = false;
  if (settings) {
    const x = new Xml(settings);
    x.next();
    x.children((name) => name === "evenAndOddHeaders" && (evenPages = x.on()));
  }
  const reader = new Reader(styles, new Numbering(numbers, styles), evenPages);

  let text = "";
  const x = new Xml(zip.read(main)!);
  x.next();
  if (x.name === "workbook") throw new Unreadable("这是 Excel 文件，不是 Word 文件");
  if (x.name === "presentation") throw new Unreadable("这是 PowerPoint 文件，不是 Word 文件");
  if (x.name !== "document") throw new Unreadable("不是 Word 文件（docx）");
  x.children((name) => {
    if (name === "body") text = reader.part(x);
  });

  const headers: string[] = [];
  for (const id of reader.headers) {
    const target = links.get(id)?.target;
    const xml = target === undefined ? undefined : zip.read(target);
    if (!xml) continue;
    const h = new Xml(xml);
    h.next();
    const s = reader.part(h);
    if (s !== "" && !headers.includes(s)) headers.push(s);
  }

  const notes: string[] = [];
  for (const [kind, mark] of [["footnote", "注"], ["endnote", "尾注"]] as const) {
    const wanted = [...reader.notes[kind]];
    if (wanted.length === 0) continue;
    const xml = read(`${kind}s`);
    const found: string[] = [];
    if (xml) {
      const n = new Xml(xml);
      n.next();
      n.children((name) => {
        const at = name === kind ? wanted.indexOf(n.attribute("id") ?? "") : -1;
        if (at >= 0) found[at] = `[${mark}${at + 1}] ${reader.part(n).trimStart()}`;
      });
    }
    notes.push(...found.filter((s) => s !== undefined));
  }

  const reply = { text, headers: headers.join("\n"), notes: notes.join("\n"), skipped: [] as string[], problem: null };
  if (bytes(reply.text) + bytes(reply.headers) + bytes(reply.notes) > MAX_TEXT) throw new Unreadable("文字太多，一次交不出去");
  for (const [what, n] of reader.missing) reply.skipped.push(what.replace("#", String(n)));
  return reply;
}

export default async function main(message: Message): Promise<Reply | undefined> {
  if (message.kind !== "request") return undefined;
  const { file } = message.args as { file: string };
  try {
    return readDocument(file);
  } catch (e) {
    // 文件读不了不算这个应用出错，说清原因交回去
    if (e instanceof Unreadable) return { text: "", headers: "", notes: "", skipped: [], problem: e.message };
    throw e;
  }
}
