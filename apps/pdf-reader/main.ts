/** 一条数据流解压后最大多少字节，全部的合计最大多少 */
const MAX_STREAM = 16 * 1024 * 1024;
const MAX_TOTAL = 48 * 1024 * 1024;
/** 一共做多少步：画法指令、字、解压出的字节都算。在沙箱里试过，全用完约半分钟；故意做得很慢的，在
 * 运行时限之前就停下说明 */
const MAX_WORK = 15_000_000;
const MAX_PAGES = 5000;
/** 数组、字典最多套多少层；画法里套画法最多多少层 */
const MAX_DEPTH = 60;
const MAX_FORMS = 12;
/** 回复里的文字合计最多多少字节：一条消息最大 4 MB，留出写成 JSON 时多的 */
const MAX_TEXT = 3_500_000;
/** 一页里认不出的字超过这个比例，整页就不给 */
const MAX_UNKNOWN = 0.2;
const UNKNOWN = "\ufffd";

/** 整个文件读不了，说明是给用户看的 */
class Unreadable extends Error {}
/** 这一页，或这一条数据流读不了 */
class Damaged extends Error {}

let work = 0;
function spend(n: number): void {
  work += n;
  if (work > MAX_WORK) throw new Unreadable("内容太复杂，读到一半停下了。可以分成几份，或只读其中几页");
}

function decodeBase64(text: string): Uint8Array {
  const padding = text.endsWith("==") ? 2 : text.endsWith("=") ? 1 : 0;
  if (text.length % 4 !== 0) throw new Unreadable("文件没有传完整（base64 的长度不对）");
  const values = new Uint8Array(128).fill(255);
  for (let i = 0; i < 64; i++) values["ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".charCodeAt(i)] = i;
  values[61] = 0;
  const out = new Uint8Array((text.length / 4) * 3 - padding);
  for (let i = 0, at = 0; i < text.length; i += 4) {
    const a = values[text.charCodeAt(i) & 127], b = values[text.charCodeAt(i + 1) & 127];
    const c = values[text.charCodeAt(i + 2) & 127], d = values[text.charCodeAt(i + 3) & 127];
    if ((a | b | c | d) > 63) throw new Unreadable("文件没有传完整（不是 base64）");
    const n = (a << 18) | (b << 12) | (c << 6) | d;
    // 超出末尾的写入没有作用
    out[at++] = n >> 16;
    out[at++] = n >> 8;
    out[at++] = n;
  }
  return out;
}

// ---- 解压 ----

/** 一边写一边变大的字节 */
class Bytes {
  data: Uint8Array;
  size = 0;
  constructor(guess: number) {
    this.data = new Uint8Array(Math.min(MAX_STREAM, Math.max(256, guess)));
  }
  room(n: number): void {
    const need = this.size + n;
    if (need <= this.data.length) return;
    if (need > MAX_STREAM) throw new Unreadable(`内容太多：有一部分解压后超过 ${MAX_STREAM >> 20} MB`);
    const more = new Uint8Array(Math.min(MAX_STREAM, Math.max(need, this.data.length * 2)));
    more.set(this.data.subarray(0, this.size));
    this.data = more;
  }
  push(c: number): void {
    if (this.size === this.data.length) this.room(1);
    this.data[this.size++] = c;
  }
  done(): Uint8Array {
    return this.data.subarray(0, this.size);
  }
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
    if (left < 0) throw new Damaged();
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

/** 解压 zlib。不知道结果多大；坏在中间时给前面的，`complete` 为 false */
function inflate(input: Uint8Array): { data: Uint8Array; complete: boolean } {
  const out = new Bytes(input.length * 4);
  // 前两个字节是 zlib 的头，有的文件没有
  let at = input.length > 2 && (input[0] & 15) === 8 && ((input[0] << 8) | input[1]) % 31 === 0 ? 2 : 0;
  let buffer = 0;
  let have = 0;
  /** 至少留 n 位在 buffer 里；末尾之后当作 0，读过头才算错 */
  const fill = (n: number) => {
    while (have < n) {
      if (at >= input.length + 4) throw new Damaged();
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
    if (n === 0) throw new Damaged();
    buffer >>>= n;
    have -= n;
    return e >> 4;
  };
  try {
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
        const some = input.subarray(at, at + n);
        out.room(some.length);
        out.data.set(some, out.size);
        out.size += some.length;
        if (some.length < n) throw new Damaged();
        at += n;
        continue;
      }
      if (kind === 3) throw new Damaged();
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
          if ((s === 16 && i === 0) || i + n > total) throw new Damaged();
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
        if (used === 0) throw new Damaged();
        buffer >>>= used;
        have -= used;
        const s = e >> 4;
        if (s < 256) {
          if (out.size === out.data.length) out.room(1);
          out.data[out.size++] = s;
          continue;
        }
        if (s === 256) break;
        if (s > 285) throw new Damaged();
        const n = LENGTH_BASE[s - 257] + take(LENGTH_EXTRA[s - 257]);
        const d = symbol(distance);
        if (d > 29) throw new Damaged();
        const back = DISTANCE_BASE[d] + take(DISTANCE_EXTRA[d]);
        const pos = out.size;
        if (back > pos) throw new Damaged();
        out.room(n);
        const data = out.data;
        if (back >= n) data.copyWithin(pos, pos - back, pos - back + n);
        else for (let i = pos; i < pos + n; i++) data[i] = data[i - back];
        out.size += n;
      }
    }
  } catch (e) {
    if (!(e instanceof Damaged)) throw e;
    return { data: out.done(), complete: false };
  }
  return { data: out.done(), complete: true };
}

function lzw(input: Uint8Array, early: number): Uint8Array {
  const out = new Bytes(input.length * 3);
  // 每一项在结果里出现过的位置和长度，不另外存
  const from = new Int32Array(4097);
  const size = new Int32Array(4097);
  let count = 258, bits = 9, buffer = 0, have = 0, before = -1, beforeSize = 0;
  for (let at = 0;;) {
    while (have < bits) {
      if (at >= input.length) return out.done();
      buffer = ((buffer << 8) | input[at++]) & 0xffffff;
      have += 8;
    }
    const code = (buffer >> (have - bits)) & ((1 << bits) - 1);
    have -= bits;
    if (code === 257) return out.done();
    if (code === 256) {
      count = 258;
      bits = 9;
      before = -1;
      continue;
    }
    const start = out.size;
    let n = 1;
    if (code < 256) out.push(code);
    else {
      // 正好是这一步才加的那一项：上一项加上它自己的头一个字节
      const fresh = code === count && before >= 0;
      if (code >= count && !fresh) throw new Damaged();
      const src = fresh ? before : from[code];
      n = fresh ? beforeSize + 1 : size[code];
      out.room(n);
      for (let i = 0; i < n; i++) out.data[start + i] = out.data[src + i];
      out.size += n;
    }
    if (before >= 0 && count < 4096) {
      from[count] = before;
      size[count++] = beforeSize + 1;
    }
    before = start;
    beforeSize = n;
    bits = count + early >= 2048 ? 12 : count + early >= 1024 ? 11 : count + early >= 512 ? 10 : 9;
  }
}

function asciiHex(input: Uint8Array): Uint8Array {
  const out = new Bytes(input.length >> 1);
  let half = -1;
  for (const c of input) {
    if (c === 62) break;
    const v = hexDigit(c);
    if (v < 0) continue;
    if (half < 0) half = v;
    else {
      out.push((half << 4) | v);
      half = -1;
    }
  }
  if (half >= 0) out.push(half << 4);
  return out.done();
}

function ascii85(input: Uint8Array): Uint8Array {
  const out = new Bytes(input.length);
  let n = 0, count = 0;
  const flush = (bytes: number) => {
    for (let i = 0; i < bytes; i++) out.push(Math.floor(n / 2 ** (24 - 8 * i)) & 255);
    n = 0;
    count = 0;
  };
  for (const c of input) {
    if (c === 126) break;
    if (c === 122 && count === 0) flush(4);
    if (c < 33 || c > 117) continue;
    n = n * 85 + c - 33;
    if (++count === 5) flush(4);
  }
  if (count > 1) {
    const bytes = count - 1;
    for (; count < 5; count++) n = n * 85 + 84;
    flush(bytes);
  }
  return out.done();
}

function runLength(input: Uint8Array): Uint8Array {
  const out = new Bytes(input.length * 2);
  for (let at = 0; at < input.length;) {
    const n = input[at++];
    if (n === 128) break;
    if (n < 128) for (let i = 0; i <= n && at < input.length; i++) out.push(input[at++]);
    else if (at < input.length) {
      for (let i = 0; i < 257 - n; i++) out.push(input[at]);
      at++;
    }
  }
  return out.done();
}

/** 还原成按行预测之前的样子 */
function unpredict(b: Uint8Array, p: Dict): Uint8Array {
  const kind = num(p.get("Predictor"), 1);
  if (kind < 2) return b;
  const colors = num(p.get("Colors"), 1), depth = num(p.get("BitsPerComponent"), 8), columns = num(p.get("Columns"), 1);
  const pixel = Math.max(1, (colors * depth + 7) >> 3);
  const row = Math.ceil((colors * depth * columns) / 8);
  if (!(row > 0 && row < MAX_STREAM)) throw new Damaged();
  if (kind === 2) {
    if (depth === 8) for (let at = 0; at < b.length; at++) if (at % row >= pixel) b[at] += b[at - pixel];
    return b;
  }
  const rows = Math.ceil(b.length / (row + 1));
  const out = new Uint8Array(rows * row);
  for (let r = 0; r < rows; r++) {
    const from = r * (row + 1) + 1, to = r * row;
    const how = b[from - 1];
    for (let i = 0; i < row && from + i < b.length; i++) {
      const left = i >= pixel ? out[to + i - pixel] : 0;
      const up = r > 0 ? out[to + i - row] : 0;
      const corner = r > 0 && i >= pixel ? out[to + i - row - pixel] : 0;
      let add = 0;
      if (how === 1) add = left;
      else if (how === 2) add = up;
      else if (how === 3) add = (left + up) >> 1;
      else if (how === 4) {
        const e = left + up - corner;
        const a = Math.abs(e - left), c = Math.abs(e - up), d = Math.abs(e - corner);
        add = a <= c && a <= d ? left : c <= d ? up : corner;
      }
      out[to + i] = b[from + i] + add;
    }
  }
  return out;
}

// ---- PDF 里的值 ----

class Name {
  constructor(readonly name: string) {}
}
/** 关键字，如 obj、R、Tj */
class Word {
  constructor(readonly word: string) {}
}
class Ref {
  constructor(readonly n: number) {}
}
class Stream {
  /** `n`、`generation`：编号，解密要用；-1 是不用解密的 */
  constructor(readonly dict: Dict, readonly raw: Uint8Array, readonly n = -1, readonly generation = 0) {}
}
type Dict = Map<string, Value>;
type Value = null | boolean | number | Name | Word | Ref | Stream | Uint8Array | Value[] | Dict | undefined;

const num = (v: Value, other: number): number => (typeof v === "number" ? v : other);
const nameOf = (v: Value): string | undefined => (v instanceof Name ? v.name : undefined);
const isWord = (v: Value, w: string): boolean => v instanceof Word && v.word === w;

/** 每个字节是什么：1 空白，2 分隔符，0 其他 */
const KIND = new Uint8Array(256);
for (const c of [0, 9, 10, 12, 13, 32]) KIND[c] = 1;
for (const c of "()<>[]{}/%") KIND[c.charCodeAt(0)] = 2;

function hexDigit(c: number): number {
  return c >= 48 && c <= 57 ? c - 48 : c >= 65 && c <= 70 ? c - 55 : c >= 97 && c <= 102 ? c - 87 : -1;
}

const latin = (b: Uint8Array, from = 0, to = b.length): string => {
  let s = "";
  for (let i = from; i < to; i++) s += String.fromCharCode(b[i]);
  return s;
};

const WORDS = new Map<string, Word>();
const NAMES = new Map<string, Name>();

/** 从 `at` 起一个一个地读出值 */
class Lexer {
  constructor(readonly b: Uint8Array, public at = 0, readonly end = b.length) {}
  private skip(): void {
    const b = this.b;
    for (; this.at < this.end; this.at++) {
      const c = b[this.at];
      if (KIND[c] === 1) continue;
      if (c !== 37) return;
      while (this.at < this.end && b[this.at] !== 10 && b[this.at] !== 13) this.at++;
    }
  }
  /** 下一个值；读完了是 undefined */
  next(depth = 0): Value {
    this.skip();
    if (this.at >= this.end) return undefined;
    const b = this.b;
    const c = b[this.at];
    if ((c >= 48 && c <= 57) || c === 45 || c === 46 || c === 43) return this.number();
    if (c === 47) return this.name();
    if (c === 40) return this.string();
    if (c === 60) {
      if (b[this.at + 1] !== 60) return this.hex();
      this.at += 2;
      const all = this.list(">>", depth);
      const out: Dict = new Map();
      for (let i = 0; i + 1 < all.length; i += 2) {
        const k = all[i];
        if (k instanceof Name) out.set(k.name, all[i + 1]);
        else i--;
      }
      return out;
    }
    if (c === 91) {
      this.at++;
      return this.list("]", depth);
    }
    if (c === 62 && b[this.at + 1] === 62) {
      this.at += 2;
      return this.word(">>");
    }
    if (KIND[c] === 2) {
      this.at++;
      return this.word(String.fromCharCode(c));
    }
    const from = this.at;
    while (this.at < this.end && KIND[b[this.at]] === 0) this.at++;
    const w = latin(b, from, Math.min(this.at, from + 40));
    return w === "true" ? true : w === "false" ? false : w === "null" ? null : this.word(w);
  }
  private word(w: string): Word {
    let v = WORDS.get(w);
    if (!v) {
      v = new Word(w);
      if (WORDS.size < 5000) WORDS.set(w, v);
    }
    return v;
  }
  private list(end: string, depth: number): Value[] {
    if (depth > MAX_DEPTH) throw new Damaged();
    const out: Value[] = [];
    for (;;) {
      const v = this.next(depth + 1);
      if (v === undefined) return out;
      if (v instanceof Word) {
        if (v.word === end) return out;
        const n = out[out.length - 2];
        if (v.word === "R" && typeof n === "number") {
          out.length -= 2;
          out.push(new Ref(n));
        } else if (v.word === "endobj" || v.word === "stream") {
          // 没有写完的字典
          this.at -= v.word.length;
          return out;
        }
        continue;
      }
      out.push(v);
    }
  }
  private number(): number {
    const b = this.b;
    let sign = 1, n = 0, scale = 0;
    for (; this.at < this.end; this.at++) {
      const c = b[this.at];
      if (c >= 48 && c <= 57) {
        if (scale === 0) n = n * 10 + c - 48;
        else {
          n += (c - 48) * scale;
          scale /= 10;
        }
      } else if (c === 46 && scale === 0) scale = 0.1;
      else if (c === 45) sign = -1;
      else if (c !== 43) break;
    }
    // 数字后面直接连着字母的，跳过去，不然会停在原地
    return sign * n;
  }
  private name(): Name {
    const b = this.b;
    const from = ++this.at;
    let plain = true;
    while (this.at < this.end && KIND[b[this.at]] === 0) if (b[this.at++] === 35) plain = false;
    let s = latin(b, from, Math.min(this.at, from + 200));
    if (!plain) s = s.replace(/#([0-9a-fA-F]{2})/g, (_, h: string) => String.fromCharCode(parseInt(h, 16)));
    let v = NAMES.get(s);
    if (!v) {
      v = new Name(s);
      if (NAMES.size < 20000) NAMES.set(s, v);
    }
    return v;
  }
  private string(): Uint8Array {
    const b = this.b;
    const from = ++this.at;
    let open = 1, plain = true;
    for (; this.at < this.end; this.at++) {
      const c = b[this.at];
      if (c === 92) {
        plain = false;
        this.at++;
      } else if (c === 40) open++;
      else if (c === 41 && --open === 0) break;
    }
    const to = Math.min(this.at++, this.end);
    if (plain) return b.subarray(from, to);
    const out: number[] = [];
    for (let i = from; i < to; i++) {
      let c = b[i];
      if (c === 92) {
        c = b[++i];
        if (c >= 48 && c <= 55) {
          let n = c - 48;
          for (let k = 0; k < 2 && b[i + 1] >= 48 && b[i + 1] <= 55; k++) n = n * 8 + b[++i] - 48;
          c = n & 255;
        } else if (c === 13 || c === 10) {
          if (c === 13 && b[i + 1] === 10) i++;
          continue;
        } else c = c === 110 ? 10 : c === 114 ? 13 : c === 116 ? 9 : c === 98 ? 8 : c === 102 ? 12 : c;
      }
      out.push(c);
    }
    return Uint8Array.from(out);
  }
  private hex(): Uint8Array {
    const from = ++this.at;
    const end = this.b.indexOf(62, from);
    this.at = end < 0 ? this.end : end + 1;
    return asciiHex(this.b.subarray(from, end < 0 ? this.end : end));
  }
}

const find = (b: Uint8Array, text: string, from: number, to?: number): number => {
  if (to !== undefined) b = b.subarray(0, to);
  const first = text.charCodeAt(0);
  for (let i = b.indexOf(first, from); i >= 0 && i + text.length <= b.length; i = b.indexOf(first, i + 1)) {
    let k = 1;
    while (k < text.length && b[i + k] === text.charCodeAt(k)) k++;
    if (k === text.length) return i;
  }
  return -1;
};
const findLast = (b: Uint8Array, text: string): number => {
  for (let i = b.length - text.length; i >= 0; i--) {
    let k = 0;
    while (k < text.length && b[i + k] === text.charCodeAt(k)) k++;
    if (k === text.length) return i;
  }
  return -1;
};

// ---- 加密 ----

const rotate = (v: number, n: number) => (v << n) | (v >>> (32 - n));

function md5(b: Uint8Array): Uint8Array {
  const m = padded(b, 64, false);
  const h = [0x67452301, 0xefcdab89 | 0, 0x98badcfe | 0, 0x10325476];
  const turns = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
  for (let at = 0; at < m.length; at += 64) {
    let [a, b, c, d] = h;
    for (let i = 0; i < 64; i++) {
      const r = i >> 4;
      const f = r === 0 ? (b & c) | (~b & d) : r === 1 ? (d & b) | (~d & c) : r === 2 ? b ^ c ^ d : c ^ (b | ~d);
      const g = at + 4 * ((r === 0 ? i : r === 1 ? 5 * i + 1 : r === 2 ? 3 * i + 5 : 7 * i) & 15);
      const word = m[g] | (m[g + 1] << 8) | (m[g + 2] << 16) | (m[g + 3] << 24);
      const sum = (a + f + word + Math.floor(Math.abs(Math.sin(i + 1)) * 2 ** 32)) | 0;
      a = d;
      d = c;
      c = b;
      b = (b + rotate(sum, turns[r * 4 + (i & 3)])) | 0;
    }
    [a, b, c, d].forEach((v, i) => (h[i] = (h[i] + v) | 0));
  }
  return Uint8Array.from({ length: 16 }, (_, i) => h[i >> 2] >> (8 * (i & 3)));
}

/** 补到整块，末尾写上长度 */
function padded(b: Uint8Array, block: number, high: boolean): Uint8Array {
  const out = new Uint8Array(Math.ceil((b.length + 1 + block / 8) / block) * block);
  out.set(b);
  out[b.length] = 128;
  for (let i = 0, n = b.length * 8; i < 6; i++, n = Math.floor(n / 256)) out[high ? out.length - 1 - i : out.length - 8 + i] = n;
  return out;
}

/** SHA-2 用的常数是质数开方后的小数部分，算出来就不用写一大张表：64 位的分成高低两半，SHA-256 只用高的一半 */
let sha2: { high: Int32Array; low: Int32Array; start: Int32Array } | undefined;
function constants() {
  if (sha2) return sha2;
  const primes: bigint[] = [];
  for (let n = 2n; primes.length < 80; n++) if (primes.every((p) => n % p !== 0n)) primes.push(n);
  /** n 的 k 次方根，放大 2^64 倍，取小数部分 */
  const root = (n: bigint, k: bigint) => {
    const big = n << (64n * k);
    let low = 0n, high = 1n << 70n;
    while (high - low > 1n) {
      const mid = (low + high) >> 1n;
      if (mid ** k <= big) low = mid;
      else high = mid;
    }
    return [low >> 32n, low].map((n) => Number(n & 0xffffffffn) | 0);
  };
  const thirds = primes.map((p) => root(p, 3n));
  sha2 = {
    high: Int32Array.from(thirds, (r) => r[0]), low: Int32Array.from(thirds, (r) => r[1]),
    start: Int32Array.from(primes.slice(0, 16).flatMap((p) => root(p, 2n))),
  };
  return sha2;
}

function sha256(b: Uint8Array): Uint8Array {
  const { high, start } = constants();
  const m = padded(b, 64, true);
  const h = Int32Array.from({ length: 8 }, (_, i) => start[i * 2]);
  const w = new Int32Array(64);
  spend(m.length / 4);
  for (let at = 0; at < m.length; at += 64) {
    let [a, b, c, d, e, f, g, k] = h;
    for (let i = 0; i < 64; i++) {
      if (i < 16) w[i] = (m[at + i * 4] << 24) | (m[at + i * 4 + 1] << 16) | (m[at + i * 4 + 2] << 8) | m[at + i * 4 + 3];
      else {
        const x = w[i - 15], y = w[i - 2];
        w[i] = w[i - 16] + w[i - 7] + (rotate(x, 25) ^ rotate(x, 14) ^ (x >>> 3)) + (rotate(y, 15) ^ rotate(y, 13) ^ (y >>> 10));
      }
      const t = (k + (rotate(e, 26) ^ rotate(e, 21) ^ rotate(e, 7)) + ((e & f) ^ (~e & g)) + high[i] + w[i]) | 0;
      const u = ((rotate(a, 30) ^ rotate(a, 19) ^ rotate(a, 10)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
      k = g;
      g = f;
      f = e;
      e = (d + t) | 0;
      d = c;
      c = b;
      b = a;
      a = (t + u) | 0;
    }
    [a, b, c, d, e, f, g, k].forEach((v, i) => (h[i] += v));
  }
  return Uint8Array.from({ length: 32 }, (_, i) => h[i >> 2] >> (24 - 8 * (i & 3)));
}

/** SHA-512，或取 48 字节的 SHA-384。64 位的数分成高低两半：下标是偶数的是高的 */
function sha512(b: Uint8Array, size: number): Uint8Array {
  const { high, low, start } = constants();
  const m = padded(b, 128, true);
  const h = new Int32Array(16);
  if (size === 64) h.set(start.subarray(0, 16));
  else h.set(start.subarray(16, 32));
  const w = new Int32Array(160);
  const s = new Int32Array(16);
  spend(m.length / 2);
  for (let at = 0; at < m.length; at += 128) {
    s.set(h);
    for (let i = 0; i < 80; i++) {
      const o = i * 2;
      if (i < 16) for (let k = 0; k < 2; k++) w[o + k] = (m[at + i * 8 + k * 4] << 24) | (m[at + i * 8 + k * 4 + 1] << 16) | (m[at + i * 8 + k * 4 + 2] << 8) | m[at + i * 8 + k * 4 + 3];
      else {
        const xh = w[o - 30], xl = w[o - 29], yh = w[o - 4], yl = w[o - 3];
        const n = (w[o - 31] >>> 0) + (w[o - 13] >>> 0) + ((((xl >>> 1) | (xh << 31)) ^ ((xl >>> 8) | (xh << 24)) ^ ((xl >>> 7) | (xh << 25))) >>> 0) +
          ((((yl >>> 19) | (yh << 13)) ^ ((yh >>> 29) | (yl << 3)) ^ ((yl >>> 6) | (yh << 26))) >>> 0);
        w[o + 1] = n;
        w[o] = w[o - 32] + w[o - 14] + (((xh >>> 1) | (xl << 31)) ^ ((xh >>> 8) | (xl << 24)) ^ (xh >>> 7)) +
          (((yh >>> 19) | (yl << 13)) ^ ((yl >>> 29) | (yh << 3)) ^ (yh >>> 6)) + Math.floor(n / 2 ** 32);
      }
      const ah = s[0], al = s[1], bh = s[2], bl = s[3], ch = s[4], cl = s[5], eh = s[8], el = s[9];
      const t = (s[15] >>> 0) + ((((el >>> 14) | (eh << 18)) ^ ((el >>> 18) | (eh << 14)) ^ ((eh >>> 9) | (el << 23))) >>> 0) +
        (((el & s[11]) ^ (~el & s[13])) >>> 0) + (low[i] >>> 0) + (w[o + 1] >>> 0);
      const th = (s[14] + (((eh >>> 14) | (el << 18)) ^ ((eh >>> 18) | (el << 14)) ^ ((el >>> 9) | (eh << 23))) + ((eh & s[10]) ^ (~eh & s[12])) + high[i] + w[o] + Math.floor(t / 2 ** 32)) | 0;
      const tl = t | 0;
      const u = (((al >>> 28) | (ah << 4)) ^ ((ah >>> 2) | (al << 30)) ^ ((ah >>> 7) | (al << 25))) >>> 0;
      const v = u + (((al & bl) ^ (al & cl) ^ (bl & cl)) >>> 0) + (tl >>> 0);
      const vh = (((ah >>> 28) | (al << 4)) ^ ((al >>> 2) | (ah << 30)) ^ ((al >>> 7) | (ah << 25))) + ((ah & bh) ^ (ah & ch) ^ (bh & ch)) + th + Math.floor(v / 2 ** 32);
      s.copyWithin(2, 0, 14);
      const e = (s[9] >>> 0) + (tl >>> 0);
      s[8] = s[8] + th + Math.floor(e / 2 ** 32);
      s[9] = e;
      s[0] = vh;
      s[1] = v;
    }
    for (let i = 0; i < 16; i += 2) {
      const n = (h[i + 1] >>> 0) + (s[i + 1] >>> 0);
      h[i + 1] = n;
      h[i] = h[i] + s[i] + Math.floor(n / 2 ** 32);
    }
  }
  return Uint8Array.from({ length: size }, (_, i) => h[i >> 2] >> (24 - 8 * (i & 3)));
}

function rc4(key: Uint8Array, b: Uint8Array): Uint8Array {
  const s = Uint8Array.from({ length: 256 }, (_, i) => i);
  for (let i = 0, j = 0; i < 256; i++) {
    j = (j + s[i] + key[i % key.length]) & 255;
    [s[i], s[j]] = [s[j], s[i]];
  }
  spend(b.length / 4);
  const out = new Uint8Array(b.length);
  for (let k = 0, i = 0, j = 0; k < b.length; k++) {
    i = (i + 1) & 255;
    const x = s[i];
    j = (j + x) & 255;
    const y = s[j];
    s[i] = y;
    s[j] = x;
    out[k] = b[k] ^ s[(x + y) & 255];
  }
  return out;
}

/** AES 查的表：前 4 张加密用，后 4 张解密用 */
let aesTables: { box: Uint8Array; back: Uint8Array; t: Int32Array[] } | undefined;
function tables() {
  if (aesTables) return aesTables;
  const box = new Uint8Array(256), back = new Uint8Array(256);
  const power = new Uint8Array(256), log = new Uint8Array(256);
  for (let i = 0, x = 1; i < 255; i++) {
    power[i] = x;
    log[x] = i;
    x ^= (x << 1) ^ (x & 128 ? 0x11b : 0);
  }
  const times = (a: number, b: number) => (a && b ? power[(log[a] + log[b]) % 255] : 0);
  for (let i = 0; i < 256; i++) {
    const v = i < 2 ? i : power[(255 - log[i]) % 255];
    const all = v * 0x101;
    box[i] = v ^ (all >> 7) ^ (all >> 6) ^ (all >> 5) ^ (all >> 4) ^ 0x63;
    back[box[i]] = i;
  }
  const t = Array.from({ length: 8 }, () => new Int32Array(256));
  for (let i = 0; i < 256; i++) {
    const a = box[i], b = back[i];
    const go = (times(a, 2) << 24) | (a << 16) | (a << 8) | times(a, 3);
    const come = (times(b, 14) << 24) | (times(b, 9) << 16) | (times(b, 13) << 8) | times(b, 11);
    for (let k = 0; k < 4; k++) {
      t[k][i] = (go >>> (8 * k)) | (k ? go << (32 - 8 * k) : 0);
      t[4 + k][i] = (come >>> (8 * k)) | (k ? come << (32 - 8 * k) : 0);
    }
  }
  return (aesTables = { box, back, t });
}

/** AES 的 CBC，不管末尾补的 */
function aes(key: Uint8Array, iv: Uint8Array, b: Uint8Array, encrypt: boolean): Uint8Array {
  const { box, back, t } = tables();
  const n = key.length / 4, rounds = n + 6;
  const w = new Int32Array(4 * (rounds + 1));
  const word = (b: Uint8Array, at: number) => (b[at] << 24) | (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3];
  const mix = (v: number) => (box[v >>> 24] << 24) | (box[(v >>> 16) & 255] << 16) | (box[(v >>> 8) & 255] << 8) | box[v & 255];
  for (let i = 0, r = 1; i < w.length; i++) {
    let v = i < n ? word(key, i * 4) : w[i - 1];
    if (i >= n) {
      if (i % n === 0) {
        v = mix(rotate(v, 8)) ^ (r << 24);
        r = (r << 1) ^ (r & 128 ? 0x11b : 0);
      } else if (n > 6 && i % n === 4) v = mix(v);
      v ^= w[i - n];
    }
    w[i] = v;
  }
  let k = w;
  if (!encrypt) {
    // 解密时倒着用，中间的几轮先换算好
    k = new Int32Array(w.length);
    for (let r = 0; r <= rounds; r++) {
      for (let i = 0; i < 4; i++) {
        const v = w[4 * (rounds - r) + i];
        k[4 * r + i] = r === 0 || r === rounds ? v : t[4][box[v >>> 24]] ^ t[5][box[(v >>> 16) & 255]] ^ t[6][box[(v >>> 8) & 255]] ^ t[7][box[v & 255]];
      }
    }
  }
  const [t0, t1, t2, t3] = encrypt ? t : t.slice(4);
  const last = encrypt ? box : back;
  // 加密时每一行往左移，解密时往右
  const x = encrypt ? 1 : 3, y = 4 - x;
  const s = new Int32Array(4), o = new Int32Array(4), before = Int32Array.from([0, 4, 8, 12], (i) => word(iv, i));
  const size = b.length & ~15;
  const out = new Uint8Array(size);
  spend(size / 2);
  for (let at = 0; at < size; at += 16) {
    for (let i = 0; i < 4; i++) s[i] = word(b, at + i * 4) ^ (encrypt ? before[i] : 0) ^ k[i];
    let s0 = s[0], s1 = s[1], s2 = s[2], s3 = s[3];
    for (let r = 4; r < 4 * rounds; r += 4) {
      s[0] = s0;
      s[1] = s1;
      s[2] = s2;
      s[3] = s3;
      s0 = t0[s[0] >>> 24] ^ t1[(s[x] >>> 16) & 255] ^ t2[(s[2] >>> 8) & 255] ^ t3[s[y] & 255] ^ k[r];
      s1 = t0[s[1] >>> 24] ^ t1[(s[(1 + x) & 3] >>> 16) & 255] ^ t2[(s[3] >>> 8) & 255] ^ t3[s[(1 + y) & 3] & 255] ^ k[r + 1];
      s2 = t0[s[2] >>> 24] ^ t1[(s[(2 + x) & 3] >>> 16) & 255] ^ t2[(s[0] >>> 8) & 255] ^ t3[s[(2 + y) & 3] & 255] ^ k[r + 2];
      s3 = t0[s[3] >>> 24] ^ t1[(s[(3 + x) & 3] >>> 16) & 255] ^ t2[(s[1] >>> 8) & 255] ^ t3[s[(3 + y) & 3] & 255] ^ k[r + 3];
    }
    o[0] = s0;
    o[1] = s1;
    o[2] = s2;
    o[3] = s3;
    for (let i = 0; i < 4; i++) {
      const v = (last[o[i] >>> 24] << 24) | (last[(o[(i + x) & 3] >>> 16) & 255] << 16) | (last[(o[(i + 2) & 3] >>> 8) & 255] << 8) | last[o[(i + y) & 3] & 255];
      const done = v ^ k[4 * rounds + i] ^ (encrypt ? 0 : before[i]);
      before[i] = encrypt ? done : word(b, at + i * 4);
      out[at + i * 4] = done >> 24;
      out[at + i * 4 + 1] = done >> 16;
      out[at + i * 4 + 2] = done >> 8;
      out[at + i * 4 + 3] = done;
    }
  }
  return out;
}

const join = (...all: Uint8Array[]): Uint8Array => {
  const out = new Uint8Array(all.reduce((n, a) => n + a.length, 0));
  let at = 0;
  for (const a of all) {
    out.set(a, at);
    at += a.length;
  }
  return out;
};
const same = (a: Uint8Array, b: Uint8Array): boolean => a.length === b.length && a.every((v, i) => v === b[i]);

/** 密码不够 32 个字节时用来补的；空密码就是它 */
const FILLER = Uint8Array.from([
  40, 191, 78, 94, 78, 117, 138, 65, 100, 0, 78, 86, 255, 250, 1, 8, 46, 46, 0, 182, 208, 104, 62, 128, 47, 12, 169, 254, 100, 83, 105, 122,
]);
const NONE = new Uint8Array(0);
const ZERO = new Uint8Array(16);

type Cipher = "none" | "rc4" | "aes" | "aes256";

/** 打开不用密码的加密文件：不用密码就能算出密钥。要密码的、不许复制文字的，说明原因 */
class Lock {
  private key: Uint8Array;
  private filters = new Map<string, Cipher>();
  private usual: Cipher;
  private strings: Cipher;
  constructor(pdf: Pdf, readonly dict: Dict, id: Value) {
    const get = (k: string) => pdf.get(dict.get(k));
    const text = (k: string, size: number) => {
      const v = get(k);
      if (!(v instanceof Uint8Array) || v.length < size) throw new Unreadable("文件坏了：加密的参数不对");
      return v.subarray(0, size);
    };
    if (nameOf(get("Filter")) !== "Standard") throw new Unreadable("加密的方式不认识（可能要用证书打开），读不了");
    const v = num(get("V"), 0), r = num(get("R"), 0);
    const allowed = num(get("P"), 0) | 0;
    if (!([1, 2, 4, 5].includes(v) && [2, 3, 4, 5, 6].includes(r) && r >= 5 === (v === 5))) throw new Unreadable("加密的方式不认识，读不了");
    this.usual = this.strings = v === 5 ? "aes256" : "rc4";
    let bits = v === 1 ? 40 : num(get("Length"), 40);
    if (v >= 4) {
      for (const [k, f] of pdf.dict(get("CF")) ?? new Map<string, Value>()) {
        const how = nameOf(pdf.get(pdf.dict(f)?.get("CFM")));
        const known: Record<string, Cipher> = { None: "none", V2: "rc4", AESV2: "aes", AESV3: "aes256" };
        if (how !== undefined && Object.hasOwn(known, how)) this.filters.set(k, known[how]);
      }
      this.usual = this.filter(nameOf(get("StmF")));
      this.strings = this.filter(nameOf(get("StrF")));
      bits = 128;
    }
    if (bits < 40 || bits > 128 || bits % 8 !== 0) throw new Unreadable("文件坏了：加密的参数不对");
    const secret = new Unreadable("要密码才能打开，读不了；用能打开它的程序另存一份没有密码的就能读");
    let allows = (allowed & 16) !== 0;
    if (v === 5) {
      const u = text("U", 48);
      const hash = r === 5 ? sha256 : slow;
      if (!same(hash(u.subarray(32, 40)), u.subarray(0, 32))) throw secret;
      this.key = aes(hash(u.subarray(40, 48)), ZERO, text("UE", 32), false);
      // 权限另外加密存着一份，免得外面的被改过
      const p = aes(this.key, ZERO, text("Perms", 16), false);
      if (latin(p, 9, 12) !== "adb") throw new Unreadable("文件坏了：加密的参数不对");
      allows &&= (p[0] & 16) !== 0;
    } else {
      const first = Array.isArray(id) ? pdf.get(id[0]) : undefined;
      const mark = first instanceof Uint8Array ? first : NONE;
      const u = text("U", r === 2 ? 32 : 16);
      const plain = r >= 4 && get("EncryptMetadata") === false;
      let key = md5(join(FILLER, text("O", 32), Uint8Array.from([allowed, allowed >> 8, allowed >> 16, allowed >> 24]), mark, plain ? new Uint8Array(4).fill(255) : NONE));
      if (r >= 3) for (let i = 0; i < 50; i++) key = md5(key.subarray(0, bits / 8));
      this.key = key.subarray(0, r === 2 ? 5 : bits / 8);
      let check = r === 2 ? FILLER : md5(join(FILLER, mark));
      for (let i = 0; i < (r === 2 ? 1 : 20); i++) check = rc4(this.key.map((c) => c ^ i), check);
      if (!same(check, u)) throw secret;
    }
    if (!allows) throw new Unreadable("文件设了不许复制里面的文字，所以没有读");
  }
  private filter(name: string | undefined): Cipher {
    if (name === undefined || name === "Identity") return "none";
    const how = this.filters.get(name);
    if (how === undefined) throw new Unreadable("加密的方式不认识，读不了");
    return how;
  }
  private open(b: Uint8Array, how: Cipher, n: number, generation: number): Uint8Array {
    if (how === "none") return b;
    let key = this.key;
    if (how !== "aes256") {
      const salt = how === "aes" ? [0x73, 0x41, 0x6c, 0x54] : [];
      key = md5(join(key, Uint8Array.from([n, n >> 8, n >> 16, generation, generation >> 8, ...salt]))).subarray(0, Math.min(16, key.length + 5));
    }
    if (how === "rc4") return rc4(key, b);
    if (b.length < 32) return NONE;
    const out = aes(key, b.subarray(0, 16), b.subarray(16), false);
    const more = out[out.length - 1];
    return more >= 1 && more <= 16 ? out.subarray(0, out.length - more) : out;
  }
  /** `named`：这一条自己写明了用哪种 */
  stream(s: Stream, named: string | undefined): Uint8Array {
    if (s.n < 0) return s.raw;
    return this.open(s.raw, named === undefined ? this.usual : this.filter(named), s.n, s.generation);
  }
  /** 一样东西里的字符串 */
  values(v: Value, n: number, generation: number, depth = 0): Value {
    if (this.strings === "none" || depth > MAX_DEPTH) return v;
    if (v instanceof Uint8Array) return this.open(v, this.strings, n, generation);
    if (Array.isArray(v)) return v.map((x) => this.values(x, n, generation, depth + 1));
    if (v instanceof Map) for (const [k, x] of v) v.set(k, this.values(x, n, generation, depth + 1));
    else if (v instanceof Stream) this.values(v.dict, n, generation, depth + 1);
    return v;
  }
}

/** AES-256 新版（R6）从空密码算出的摘要：故意算很多遍，几乎不花工夫的只有 R5 */
function slow(salt: Uint8Array): Uint8Array {
  let k = sha256(salt);
  for (let i = 1; ; i++) {
    const many = new Uint8Array(k.length * 64);
    for (let at = 0; at < many.length; at += k.length) many.set(k, at);
    const e = aes(k.subarray(0, 16), k.subarray(16, 32), many, true);
    let sum = 0;
    for (let j = 0; j < 16; j++) sum += e[j];
    k = sum % 3 === 0 ? sha256(e) : sha512(e, sum % 3 === 1 ? 48 : 64);
    if (i >= 64 && e[e.length - 1] <= i - 32) return k.subarray(0, 32);
  }
}

// ---- 文件：按编号找到每一样东西 ----

interface Page {
  dict: Dict;
  resources: Dict;
  box: number[];
  rotate: number;
}

class Pdf {
  /** 编号 → 在文件里的位置；负数是在编号为 -n 的压缩包里 */
  private places = new Map<number, number>();
  private values = new Map<number, Value>();
  private opening = new Set<number>();
  private packs = new Map<number, Map<number, number> & { data?: Uint8Array }>();
  private streams = new Map<Stream, Uint8Array>();
  private rebuilt = false;
  private lock: Lock | undefined;
  private used = 0;
  /** 有数据流解压到一半就坏了 */
  damaged = false;
  trailer: Dict = new Map();
  constructor(private b: Uint8Array) {
    try {
      this.table();
    } catch (e) {
      if (e instanceof Unreadable) throw e;
      this.places.clear();
      this.trailer = new Map();
    }
    this.unlock();
    if (!(this.dict(this.trailer.get("Root"))?.has("Pages"))) this.rebuild();
  }
  private unlock(): void {
    this.lock = undefined;
    if (!this.trailer.has("Encrypt")) return;
    const how = this.dict(this.trailer.get("Encrypt"));
    if (!how) throw new Unreadable("文件坏了：加密的参数不对");
    this.lock = new Lock(this, how, this.get(this.trailer.get("ID")));
    // 解锁以前读过的，里面的字符串还没有解开
    this.values.clear();
  }
  /** 照文件末尾写的目录找 */
  private table(): void {
    const b = this.b;
    const at = findLast(b, "startxref");
    if (at < 0) throw new Damaged();
    const seen = new Set<number>();
    const todo = [new Lexer(b, at + 9).next()];
    while (todo.length > 0) {
      const from = todo.shift();
      if (typeof from !== "number" || seen.has(from)) continue;
      if (seen.size > 500) throw new Damaged();
      seen.add(from);
      const x = new Lexer(b, from);
      const first = x.next();
      let info: Dict;
      if (isWord(first, "xref")) info = this.plainTable(x);
      else {
        x.at = from;
        const s = this.object(x);
        if (!(s instanceof Stream)) throw new Damaged();
        this.packedTable(s);
        info = s.dict;
      }
      for (const [k, v] of info) if (!this.trailer.has(k)) this.trailer.set(k, v);
      todo.push(info.get("XRefStm"), info.get("Prev"));
    }
  }
  private plainTable(x: Lexer): Dict {
    for (;;) {
      const start = x.next();
      if (isWord(start, "trailer")) break;
      const count = x.next();
      if (typeof start !== "number" || typeof count !== "number") throw new Damaged();
      spend(count);
      for (let i = 0; i < count; i++) {
        const at = x.next();
        x.next();
        const how = x.next();
        if (typeof at !== "number" || !(how instanceof Word)) throw new Damaged();
        if (how.word === "n" && at > 0 && !this.places.has(start + i)) this.places.set(start + i, at);
      }
    }
    const info = x.next();
    if (!(info instanceof Map)) throw new Damaged();
    return info;
  }
  private packedTable(s: Stream): void {
    const data = this.data(s);
    const w = this.array(s.dict.get("W")).map((v) => num(v, 0));
    const width = w[0] + w[1] + w[2];
    if (!(width > 0 && width < 40)) throw new Damaged();
    const parts = this.array(s.dict.get("Index")).map((v) => num(v, 0));
    if (parts.length === 0) parts.push(0, num(s.dict.get("Size"), 0));
    let at = 0;
    const read = (n: number) => {
      let v = 0;
      for (let i = 0; i < n; i++) v = v * 256 + data[at++];
      return v;
    };
    for (let p = 0; p + 1 < parts.length; p += 2) {
      for (let n = parts[p]; n < parts[p] + parts[p + 1] && at + width <= data.length; n++) {
        const kind = w[0] === 0 ? 1 : read(w[0]);
        const where = read(w[1]);
        read(w[2]);
        if (this.places.has(n)) continue;
        if (kind === 1) this.places.set(n, where);
        else if (kind === 2) this.places.set(n, -where);
      }
    }
  }
  /** 目录坏了：从头到尾找“编号 0 obj” */
  private rebuild(): void {
    if (this.rebuilt) return;
    this.rebuilt = true;
    this.places.clear();
    this.values.clear();
    this.packs.clear();
    const b = this.b;
    const packs: number[] = [], tables: number[] = [];
    for (let at = find(b, "obj", 0); at >= 0; at = find(b, "obj", at + 3)) {
      let i = at - 1;
      const back = () => {
        while (i >= 0 && KIND[b[i]] === 1) i--;
        const to = i;
        while (i >= 0 && b[i] >= 48 && b[i] <= 57) i--;
        return i < to ? parseInt(latin(b, i + 1, to + 1), 10) : -1;
      };
      if (back() < 0) continue;
      const n = back();
      if (n < 0) continue;
      // 同一个编号以最后的为准
      this.places.set(n, i + 1);
      if (find(b, "/ObjStm", at, Math.min(b.length, at + 300)) >= 0) packs.push(n);
      else if (find(b, "/XRef", at, Math.min(b.length, at + 300)) >= 0) tables.push(n);
    }
    this.lock = undefined;
    for (let at = find(b, "trailer", 0); at >= 0; at = find(b, "trailer", at + 7)) {
      const info = new Lexer(b, at + 7).next();
      if (info instanceof Map) for (const [k, v] of info) this.trailer.set(k, v);
    }
    for (const n of tables) {
      const d = this.dict(new Ref(n));
      for (const k of ["Encrypt", "ID", "Root"]) if (d?.has(k) && !this.trailer.has(k)) this.trailer.set(k, d.get(k));
    }
    this.unlock();
    for (const n of packs) for (const [inner] of this.pack(n) ?? []) if (!this.places.has(inner)) this.places.set(inner, -n);
    for (const n of [...this.places.keys()]) {
      const v = this.get(new Ref(n));
      const d = v instanceof Stream ? v.dict : v;
      if (!(d instanceof Map)) continue;
      const type = nameOf(d.get("Type"));
      if (type === "Catalog" && !this.dict(this.trailer.get("Root"))?.has("Pages")) this.trailer.set("Root", d);
    }
  }
  /** 从“编号 0 obj”读起 */
  private object(x: Lexer, want?: number): Value {
    const n = x.next();
    const generation = num(x.next(), 0);
    if (typeof n !== "number" || !isWord(x.next(), "obj") || (want !== undefined && n !== want)) throw new Damaged();
    let v = x.next();
    // 加密的参数自己不加密
    if (this.lock && v !== this.lock.dict) v = this.lock.values(v, n, generation);
    if (!(v instanceof Map)) {
      // “5 0 R”单独作为一样东西
      if (typeof v === "number") {
        const at = x.at;
        x.next();
        if (isWord(x.next(), "R")) return new Ref(v);
        x.at = at;
      }
      return v;
    }
    const at = x.at;
    if (!isWord(x.next(), "stream")) {
      x.at = at;
      return v;
    }
    const b = this.b;
    let from = x.at;
    if (b[from] === 13) from++;
    if (b[from] === 10) from++;
    const length = this.get(v.get("Length"));
    let to = typeof length === "number" ? from + length : -1;
    if (to < from || to > b.length || !isWord(new Lexer(b, to).next(), "endstream")) {
      to = find(b, "endstream", from);
      spend(((to < 0 ? b.length : to) - from) / 8);
      if (to < 0) to = b.length;
      else if (b[to - 1] === 10) to -= b[to - 2] === 13 ? 2 : 1;
    }
    const kind = nameOf(v.get("Type"));
    return new Stream(v, b.subarray(from, Math.max(from, to)), kind === "XRef" ? -1 : n, generation);
  }
  private pack(n: number): (Map<number, number> & { data?: Uint8Array }) | undefined {
    const known = this.packs.get(n);
    if (known) return known;
    const s = this.get(new Ref(n));
    if (!(s instanceof Stream)) return undefined;
    const data = this.data(s);
    const first = num(this.get(s.dict.get("First")), 0);
    const list: Map<number, number> & { data?: Uint8Array } = new Map<number, number>();
    const x = new Lexer(data, 0, first);
    for (let i = num(this.get(s.dict.get("N")), 0); i > 0; i--) {
      const inner = x.next(), at = x.next();
      if (typeof inner !== "number" || typeof at !== "number") break;
      list.set(inner, first + at);
    }
    list.data = data;
    this.packs.set(n, list);
    return list;
  }
  /** 指向别处的，找到它；其余原样 */
  get(v: Value): Value {
    for (let i = 0; v instanceof Ref; i++) {
      if (i > 20) return null;
      v = this.find(v.n);
    }
    return v;
  }
  private find(n: number): Value {
    if (this.values.has(n)) return this.values.get(n);
    const at = this.places.get(n);
    // 自己指着自己的
    if (at === undefined || this.opening.has(n)) return null;
    this.opening.add(n);
    let v: Value = null;
    try {
      if (at < 0) {
        const pack = this.pack(-at);
        const inner = pack?.get(n);
        if (pack?.data && inner !== undefined) v = new Lexer(pack.data, inner).next();
      } else v = this.object(new Lexer(this.b, at), n);
    } catch (e) {
      if (e instanceof Unreadable) throw e;
      if (!this.rebuilt) {
        this.opening.delete(n);
        this.rebuild();
        return this.find(n);
      }
    } finally {
      this.opening.delete(n);
    }
    this.values.set(n, v);
    return v;
  }
  dict(v: Value): Dict | undefined {
    v = this.get(v);
    return v instanceof Map ? v : v instanceof Stream ? v.dict : undefined;
  }
  array(v: Value): Value[] {
    v = this.get(v);
    return Array.isArray(v) ? v.map((x) => this.get(x)) : [];
  }
  /** 解压好的内容。`keep`：还会再用 */
  data(s: Stream, keep = false): Uint8Array {
    const known = this.streams.get(s);
    if (known) return known;
    const one = this.get(s.dict.get("Filter") ?? s.dict.get("F"));
    const filters = Array.isArray(one) ? this.array(one) : one instanceof Name ? [one] : [];
    const how = this.get(s.dict.get("DecodeParms") ?? s.dict.get("DP"));
    if (filters.length > 8) throw new Damaged();
    const own = filters.findIndex((f) => nameOf(f) === "Crypt");
    const named = own < 0 ? undefined : nameOf(this.get(this.dict(Array.isArray(how) ? how[own] : how)?.get("Name"))) ?? "Identity";
    let b = this.lock ? this.lock.stream(s, named) : s.raw;
    filters.forEach((f, i) => {
      const p = this.dict(Array.isArray(how) ? how[i] : i === 0 ? how : undefined) ?? new Map();
      switch (nameOf(f)) {
        case "FlateDecode": case "Fl": {
          const r = inflate(b);
          if (!r.complete) this.damaged = true;
          b = unpredict(r.data, p);
          break;
        }
        case "LZWDecode": case "LZW": b = unpredict(lzw(b, num(this.get(p.get("EarlyChange")), 1)), p); break;
        case "ASCIIHexDecode": case "AHx": b = asciiHex(b); break;
        case "ASCII85Decode": case "A85": b = ascii85(b); break;
        case "RunLengthDecode": case "RL": b = runLength(b); break;
        case "Crypt": break;
        default: throw new Damaged();
      }
      this.used += b.length;
      if (this.used > MAX_TOTAL) throw new Unreadable(`内容太多：解压后超过 ${MAX_TOTAL >> 20} MB`);
      spend(b.length / 8);
    });
    if (keep && b.length < 1 << 20) this.streams.set(s, b);
    return b;
  }
  pages(): Page[] {
    const out: Page[] = [];
    const seen = new Set<Dict>();
    const walk = (v: Value, from: Page, depth: number) => {
      const d = this.dict(v);
      if (!d || seen.has(d) || depth > MAX_DEPTH) return;
      seen.add(d);
      const box = this.array(d.get("CropBox") ?? d.get("MediaBox")).map((x) => num(x, 0));
      const here: Page = {
        dict: d, resources: this.dict(d.get("Resources")) ?? from.resources,
        box: box.length === 4 ? box : from.box, rotate: num(this.get(d.get("Rotate")), from.rotate),
      };
      const kids = this.get(d.get("Kids"));
      if (!Array.isArray(kids)) {
        if (d.has("Contents") || nameOf(this.get(d.get("Type"))) !== "Pages") out.push(here);
        if (out.length > MAX_PAGES) throw new Unreadable(`超过 ${MAX_PAGES} 页，太多了，读不了`);
        return;
      }
      for (const k of kids) walk(k, here, depth + 1);
    };
    walk(this.dict(this.trailer.get("Root"))?.get("Pages"), { dict: new Map(), resources: new Map(), box: [0, 0, 612, 792], rotate: 0 }, 0);
    return out;
  }
}

// ---- 编码：从字节到文字 ----

/** GB 2312 的汉字，按它自己的顺序 */
const HANZI = "啊阿埃挨哎唉哀皑癌蔼矮艾碍爱隘鞍氨安俺按暗岸胺案肮昂盎凹敖熬翱袄傲奥懊澳芭捌扒叭吧笆八疤巴拔跋靶把耙坝霸罢爸白柏百摆佰败拜稗斑班搬扳般颁板版扮拌伴瓣半办绊邦帮梆榜膀绑棒磅蚌镑傍谤苞胞包褒剥薄雹保堡饱宝抱报暴豹鲍爆杯碑悲卑北辈背贝钡倍狈备惫焙被奔苯本笨崩绷甭泵蹦迸逼鼻比鄙笔彼碧蓖蔽毕毙毖币庇痹闭敝弊必辟壁臂避陛鞭边编贬扁便变卞辨辩辫遍标彪膘表鳖憋别瘪彬斌濒滨宾摈兵冰柄丙秉饼炳病并玻菠播拨钵波博勃搏铂箔伯帛舶脖膊渤泊驳捕卜哺补埠不布步簿部怖擦猜裁材才财睬踩采彩菜蔡餐参蚕残惭惨灿苍舱仓沧藏操糙槽曹草厕策侧册测层蹭插叉茬茶查碴搽察岔差诧拆柴豺搀掺蝉馋谗缠铲产阐颤昌猖场尝常长偿肠厂敞畅唱倡超抄钞朝嘲潮巢吵炒车扯撤掣彻澈郴臣辰尘晨忱沉陈趁衬撑称城橙成呈乘程惩澄诚承逞骋秤吃痴持匙池迟弛驰耻齿侈尺赤翅斥炽充冲虫崇宠抽酬畴踌稠愁筹仇绸瞅丑臭初出橱厨躇锄雏滁除楚础储矗搐触处揣川穿椽传船喘串疮窗幢床闯创吹炊捶锤垂春椿醇唇淳纯蠢戳绰疵茨磁雌辞慈瓷词此刺赐次聪葱囱匆从丛凑粗醋簇促蹿篡窜摧崔催脆瘁粹淬翠村存寸磋撮搓措挫错搭达答瘩打大呆歹傣戴带殆代贷袋待逮怠耽担丹单郸掸胆旦氮但惮淡诞弹蛋当挡党荡档刀捣蹈倒岛祷导到稻悼道盗德得的蹬灯登等瞪凳邓堤低滴迪敌笛狄涤翟嫡抵底地蒂第帝弟递缔颠掂滇碘点典靛垫电佃甸店惦奠淀殿碉叼雕凋刁掉吊钓调跌爹碟蝶迭谍叠丁盯叮钉顶鼎锭定订丢东冬董懂动栋侗恫冻洞兜抖斗陡豆逗痘都督毒犊独读堵睹赌杜镀肚度渡妒端短锻段断缎堆兑队对墩吨蹲敦顿囤钝盾遁掇哆多夺垛躲朵跺舵剁惰堕蛾峨鹅俄额讹娥恶厄扼遏鄂饿恩而儿耳尔饵洱二贰发罚筏伐乏阀法珐藩帆番翻樊矾钒繁凡烦反返范贩犯饭泛坊芳方肪房防妨仿访纺放菲非啡飞肥匪诽吠肺废沸费芬酚吩氛分纷坟焚汾粉奋份忿愤粪丰封枫蜂峰锋风疯烽逢冯缝讽奉凤佛否夫敷肤孵扶拂辐幅氟符伏俘服浮涪福袱弗甫抚辅俯釜斧脯腑府腐赴副覆赋复傅付阜父腹负富讣附妇缚咐噶嘎该改概钙盖溉干甘杆柑竿肝赶感秆敢赣冈刚钢缸肛纲岗港杠篙皋高膏羔糕搞镐稿告哥歌搁戈鸽胳疙割革葛格蛤阁隔铬个各给根跟耕更庚羹埂耿梗工攻功恭龚供躬公宫弓巩汞拱贡共钩勾沟苟狗垢构购够辜菇咕箍估沽孤姑鼓古蛊骨谷股故顾固雇刮瓜剐寡挂褂乖拐怪棺关官冠观管馆罐惯灌贯光广逛瑰规圭硅归龟闺轨鬼诡癸桂柜跪贵刽辊滚棍锅郭国果裹过哈骸孩海氦亥害骇酣憨邯韩含涵寒函喊罕翰撼捍旱憾悍焊汗汉夯杭航壕嚎豪毫郝好耗号浩呵喝荷菏核禾和何合盒貉阂河涸赫褐鹤贺嘿黑痕很狠恨哼亨横衡恒轰哄烘虹鸿洪宏弘红喉侯猴吼厚候后呼乎忽瑚壶葫胡蝴狐糊湖弧虎唬护互沪户花哗华猾滑画划化话槐徊怀淮坏欢环桓还缓换患唤痪豢焕涣宦幻荒慌黄磺蝗簧皇凰惶煌晃幌恍谎灰挥辉徽恢蛔回毁悔慧卉惠晦贿秽会烩汇讳诲绘荤昏婚魂浑混豁活伙火获或惑霍货祸击圾基机畸稽积箕肌饥迹激讥鸡姬绩缉吉极棘辑籍集及急疾汲即嫉级挤几脊己蓟技冀季伎祭剂悸济寄寂计记既忌际妓继纪嘉枷夹佳家加荚颊贾甲钾假稼价架驾嫁歼监坚尖笺间煎兼肩艰奸缄茧检柬碱硷拣捡简俭剪减荐槛鉴践贱见键箭件健舰剑饯渐溅涧建僵姜将浆江疆蒋桨奖讲匠酱降蕉椒礁焦胶交郊浇骄娇嚼搅铰矫侥脚狡角饺缴绞剿教酵轿较叫窖揭接皆秸街阶截劫节桔杰捷睫竭洁结解姐戒藉芥界借介疥诫届巾筋斤金今津襟紧锦仅谨进靳晋禁近烬浸尽劲荆兢茎睛晶鲸京惊精粳经井警景颈静境敬镜径痉靖竟竞净炯窘揪究纠玖韭久灸九酒厩救旧臼舅咎就疚鞠拘狙疽居驹菊局咀矩举沮聚拒据巨具距踞锯俱句惧炬剧捐鹃娟倦眷卷绢撅攫抉掘倔爵觉决诀绝均菌钧军君峻俊竣浚郡骏喀咖卡咯开揩楷凯慨刊堪勘坎砍看康慷糠扛抗亢炕考拷烤靠坷苛柯棵磕颗科壳咳可渴克刻客课肯啃垦恳坑吭空恐孔控抠口扣寇枯哭窟苦酷库裤夸垮挎跨胯块筷侩快宽款匡筐狂框矿眶旷况亏盔岿窥葵奎魁傀馈愧溃坤昆捆困括扩廓阔垃拉喇蜡腊辣啦莱来赖蓝婪栏拦篮阑兰澜谰揽览懒缆烂滥琅榔狼廊郎朗浪捞劳牢老佬姥酪烙涝勒乐雷镭蕾磊累儡垒擂肋类泪棱楞冷厘梨犁黎篱狸离漓理李里鲤礼莉荔吏栗丽厉励砾历利傈例俐痢立粒沥隶力璃哩俩联莲连镰廉怜涟帘敛脸链恋炼练粮凉梁粱良两辆量晾亮谅撩聊僚疗燎寥辽潦了撂镣廖料列裂烈劣猎琳林磷霖临邻鳞淋凛赁吝拎玲菱零龄铃伶羚凌灵陵岭领另令溜琉榴硫馏留刘瘤流柳六龙聋咙笼窿隆垄拢陇楼娄搂篓漏陋芦卢颅庐炉掳卤虏鲁麓碌露路赂鹿潞禄录陆戮驴吕铝侣旅履屡缕虑氯律率滤绿峦挛孪滦卵乱掠略抡轮伦仑沦纶论萝螺罗逻锣箩骡裸落洛骆络妈麻玛码蚂马骂嘛吗埋买麦卖迈脉瞒馒蛮满蔓曼慢漫谩芒茫盲氓忙莽猫茅锚毛矛铆卯茂冒帽貌贸么玫枚梅酶霉煤没眉媒镁每美昧寐妹媚门闷们萌蒙檬盟锰猛梦孟眯醚靡糜迷谜弥米秘觅泌蜜密幂棉眠绵冕免勉娩缅面苗描瞄藐秒渺庙妙蔑灭民抿皿敏悯闽明螟鸣铭名命谬摸摹蘑模膜磨摩魔抹末莫墨默沫漠寞陌谋牟某拇牡亩姆母墓暮幕募慕木目睦牧穆拿哪呐钠那娜纳氖乃奶耐奈南男难囊挠脑恼闹淖呢馁内嫩能妮霓倪泥尼拟你匿腻逆溺蔫拈年碾撵捻念娘酿鸟尿捏聂孽啮镊镍涅您柠狞凝宁拧泞牛扭钮纽脓浓农弄奴努怒女暖虐疟挪懦糯诺哦欧鸥殴藕呕偶沤啪趴爬帕怕琶拍排牌徘湃派攀潘盘磐盼畔判叛乓庞旁耪胖抛咆刨炮袍跑泡呸胚培裴赔陪配佩沛喷盆砰抨烹澎彭蓬棚硼篷膨朋鹏捧碰坯砒霹批披劈琵毗啤脾疲皮匹痞僻屁譬篇偏片骗飘漂瓢票撇瞥拼频贫品聘乒坪苹萍平凭瓶评屏坡泼颇婆破魄迫粕剖扑铺仆莆葡菩蒲埔朴圃普浦谱曝瀑期欺栖戚妻七凄漆柒沏其棋奇歧畦崎脐齐旗祈祁骑起岂乞企启契砌器气迄弃汽泣讫掐恰洽牵扦钎铅千迁签仟谦乾黔钱钳前潜遣浅谴堑嵌欠歉枪呛腔羌墙蔷强抢橇锹敲悄桥瞧乔侨巧鞘撬翘峭俏窍切茄且怯窃钦侵亲秦琴勤芹擒禽寝沁青轻氢倾卿清擎晴氰情顷请庆琼穷秋丘邱球求囚酋泅趋区蛆曲躯屈驱渠取娶龋趣去圈颧权醛泉全痊拳犬券劝缺炔瘸却鹊榷确雀裙群然燃冉染瓤壤攘嚷让饶扰绕惹热壬仁人忍韧任认刃妊纫扔仍日戎茸蓉荣融熔溶容绒冗揉柔肉茹蠕儒孺如辱乳汝入褥软阮蕊瑞锐闰润若弱撒洒萨腮鳃塞赛三叁伞散桑嗓丧搔骚扫嫂瑟色涩森僧莎砂杀刹沙纱傻啥煞筛晒珊苫杉山删煽衫闪陕擅赡膳善汕扇缮墒伤商赏晌上尚裳梢捎稍烧芍勺韶少哨邵绍奢赊蛇舌舍赦摄射慑涉社设砷申呻伸身深娠绅神沈审婶甚肾慎渗声生甥牲升绳省盛剩胜圣师失狮施湿诗尸虱十石拾时什食蚀实识史矢使屎驶始式示士世柿事拭誓逝势是嗜噬适仕侍释饰氏市恃室视试收手首守寿授售受瘦兽蔬枢梳殊抒输叔舒淑疏书赎孰熟薯暑曙署蜀黍鼠属术述树束戍竖墅庶数漱恕刷耍摔衰甩帅栓拴霜双爽谁水睡税吮瞬顺舜说硕朔烁斯撕嘶思私司丝死肆寺嗣四伺似饲巳松耸怂颂送宋讼诵搜艘擞嗽苏酥俗素速粟僳塑溯宿诉肃酸蒜算虽隋随绥髓碎岁穗遂隧祟孙损笋蓑梭唆缩琐索锁所塌他它她塔獭挞蹋踏胎苔抬台泰酞太态汰坍摊贪瘫滩坛檀痰潭谭谈坦毯袒碳探叹炭汤塘搪堂棠膛唐糖倘躺淌趟烫掏涛滔绦萄桃逃淘陶讨套特藤腾疼誊梯剔踢锑提题蹄啼体替嚏惕涕剃屉天添填田甜恬舔腆挑条迢眺跳贴铁帖厅听烃汀廷停亭庭挺艇通桐酮瞳同铜彤童桶捅筒统痛偷投头透凸秃突图徒途涂屠土吐兔湍团推颓腿蜕褪退吞屯臀拖托脱鸵陀驮驼椭妥拓唾挖哇蛙洼娃瓦袜歪外豌弯湾玩顽丸烷完碗挽晚皖惋宛婉万腕汪王亡枉网往旺望忘妄威巍微危韦违桅围唯惟为潍维苇萎委伟伪尾纬未蔚味畏胃喂魏位渭谓尉慰卫瘟温蚊文闻纹吻稳紊问嗡翁瓮挝蜗涡窝我斡卧握沃巫呜钨乌污诬屋无芜梧吾吴毋武五捂午舞伍侮坞戊雾晤物勿务悟误昔熙析西硒矽晰嘻吸锡牺稀息希悉膝夕惜熄烯溪汐犀檄袭席习媳喜铣洗系隙戏细瞎虾匣霞辖暇峡侠狭下厦夏吓掀锨先仙鲜纤咸贤衔舷闲涎弦嫌显险现献县腺馅羡宪陷限线相厢镶香箱襄湘乡翔祥详想响享项巷橡像向象萧硝霄削哮嚣销消宵淆晓小孝校肖啸笑效楔些歇蝎鞋协挟携邪斜胁谐写械卸蟹懈泄泻谢屑薪芯锌欣辛新忻心信衅星腥猩惺兴刑型形邢行醒幸杏性姓兄凶胸匈汹雄熊休修羞朽嗅锈秀袖绣墟戌需虚嘘须徐许蓄酗叙旭序畜恤絮婿绪续轩喧宣悬旋玄选癣眩绚靴薛学穴雪血勋熏循旬询寻驯巡殉汛训讯逊迅压押鸦鸭呀丫芽牙蚜崖衙涯雅哑亚讶焉咽阉烟淹盐严研蜒岩延言颜阎炎沿奄掩眼衍演艳堰燕厌砚雁唁彦焰宴谚验殃央鸯秧杨扬佯疡羊洋阳氧仰痒养样漾邀腰妖瑶摇尧遥窑谣姚咬舀药要耀椰噎耶爷野冶也页掖业叶曳腋夜液一壹医揖铱依伊衣颐夷遗移仪胰疑沂宜姨彝椅蚁倚已乙矣以艺抑易邑屹亿役臆逸肄疫亦裔意毅忆义益溢诣议谊译异翼翌绎茵荫因殷音阴姻吟银淫寅饮尹引隐印英樱婴鹰应缨莹萤营荧蝇迎赢盈影颖硬映哟拥佣臃痈庸雍踊蛹咏泳涌永恿勇用幽优悠忧尤由邮铀犹油游酉有友右佑釉诱又幼迂淤于盂榆虞愚舆余俞逾鱼愉渝渔隅予娱雨与屿禹宇语羽玉域芋郁吁遇喻峪御愈欲狱育誉浴寓裕预豫驭鸳渊冤元垣袁原援辕园员圆猿源缘远苑愿怨院曰约越跃钥岳粤月悦阅耘云郧匀陨允运蕴酝晕韵孕匝砸杂栽哉灾宰载再在咱攒暂赞赃脏葬遭糟凿藻枣早澡蚤躁噪造皂灶燥责择则泽贼怎增憎曾赠扎喳渣札轧铡闸眨栅榨咋乍炸诈摘斋宅窄债寨瞻毡詹粘沾盏斩辗崭展蘸栈占战站湛绽樟章彰漳张掌涨杖丈帐账仗胀瘴障招昭找沼赵照罩兆肇召遮折哲蛰辙者锗蔗这浙珍斟真甄砧臻贞针侦枕疹诊震振镇阵蒸挣睁征狰争怔整拯正政帧症郑证芝枝支吱蜘知肢脂汁之织职直植殖执值侄址指止趾只旨纸志挚掷至致置帜峙制智秩稚质炙痔滞治窒中盅忠钟衷终种肿重仲众舟周州洲诌粥轴肘帚咒皱宙昼骤珠株蛛朱猪诸诛逐竹烛煮拄瞩嘱主著柱助蛀贮铸筑住注祝驻抓爪拽专砖转撰赚篆桩庄装妆撞壮状椎锥追赘坠缀谆准捉拙卓桌琢茁酌啄着灼浊兹咨资姿滋淄孜紫仔籽滓子自渍字鬃棕踪宗综总纵邹走奏揍租足卒族祖诅阻组钻纂嘴醉最罪尊遵昨左佐柞做作坐座亍丌兀丐廿卅丕亘丞鬲孬噩丨禺丿匕乇夭爻卮氐囟胤馗毓睾鼗丶亟鼐乜乩亓芈孛啬嘏仄厍厝厣厥厮靥赝匚叵匦匮匾赜卦卣刂刈刎刭刳刿剀剌剞剡剜蒯剽劂劁劐劓冂罔亻仃仉仂仨仡仫仞伛仳伢佤仵伥伧伉伫佞佧攸佚佝佟佗伲伽佶佴侑侉侃侏佾佻侪佼侬侔俦俨俪俅俚俣俜俑俟俸倩偌俳倬倏倮倭俾倜倌倥倨偾偃偕偈偎偬偻傥傧傩傺僖儆僭僬僦僮儇儋仝氽佘佥俎龠汆籴兮巽黉馘冁夔勹匍訇匐凫夙兕亠兖亳衮袤亵脔裒禀嬴蠃羸冫冱冽冼凇冖冢冥讠讦讧讪讴讵讷诂诃诋诏诎诒诓诔诖诘诙诜诟诠诤诨诩诮诰诳诶诹诼诿谀谂谄谇谌谏谑谒谔谕谖谙谛谘谝谟谠谡谥谧谪谫谮谯谲谳谵谶卩卺阝阢阡阱阪阽阼陂陉陔陟陧陬陲陴隈隍隗隰邗邛邝邙邬邡邴邳邶邺邸邰郏郅邾郐郄郇郓郦郢郜郗郛郫郯郾鄄鄢鄞鄣鄱鄯鄹酃酆刍奂劢劬劭劾哿勐勖勰叟燮矍廴凵凼鬯厶弁畚巯坌垩垡塾墼壅壑圩圬圪圳圹圮圯坜圻坂坩垅坫垆坼坻坨坭坶坳垭垤垌垲埏垧垴垓垠埕埘埚埙埒垸埴埯埸埤埝堋堍埽埭堀堞堙塄堠塥塬墁墉墚墀馨鼙懿艹艽艿芏芊芨芄芎芑芗芙芫芸芾芰苈苊苣芘芷芮苋苌苁芩芴芡芪芟苄苎芤苡茉苷苤茏茇苜苴苒苘茌苻苓茑茚茆茔茕苠苕茜荑荛荜茈莒茼茴茱莛荞茯荏荇荃荟荀茗荠茭茺茳荦荥荨茛荩荬荪荭荮莰荸莳莴莠莪莓莜莅荼莶莩荽莸荻莘莞莨莺莼菁萁菥菘堇萘萋菝菽菖萜萸萑萆菔菟萏萃菸菹菪菅菀萦菰菡葜葑葚葙葳蒇蒈葺蒉葸萼葆葩葶蒌蒎萱葭蓁蓍蓐蓦蒽蓓蓊蒿蒺蓠蒡蒹蒴蒗蓥蓣蔌甍蔸蓰蔹蔟蔺蕖蔻蓿蓼蕙蕈蕨蕤蕞蕺瞢蕃蕲蕻薤薨薇薏蕹薮薜薅薹薷薰藓藁藜藿蘧蘅蘩蘖蘼廾弈夼奁耷奕奚奘匏尢尥尬尴扌扪抟抻拊拚拗拮挢拶挹捋捃掭揶捱捺掎掴捭掬掊捩掮掼揲揸揠揿揄揞揎摒揆掾摅摁搋搛搠搌搦搡摞撄摭撖摺撷撸撙撺擀擐擗擤擢攉攥攮弋忒甙弑卟叱叽叩叨叻吒吖吆呋呒呓呔呖呃吡呗呙吣吲咂咔呷呱呤咚咛咄呶呦咝哐咭哂咴哒咧咦哓哔呲咣哕咻咿哌哙哚哜咩咪咤哝哏哞唛哧唠哽唔哳唢唣唏唑唧唪啧喏喵啉啭啁啕唿啐唼唷啖啵啶啷唳唰啜喋嗒喃喱喹喈喁喟啾嗖喑啻嗟喽喾喔喙嗪嗷嗉嘟嗑嗫嗬嗔嗦嗝嗄嗯嗥嗲嗳嗌嗍嗨嗵嗤辔嘞嘈嘌嘁嘤嘣嗾嘀嘧嘭噘嘹噗嘬噍噢噙噜噌噔嚆噤噱噫噻噼嚅嚓嚯囔囗囝囡囵囫囹囿圄圊圉圜帏帙帔帑帱帻帼帷幄幔幛幞幡岌屺岍岐岖岈岘岙岑岚岜岵岢岽岬岫岱岣峁岷峄峒峤峋峥崂崃崧崦崮崤崞崆崛嵘崾崴崽嵬嵛嵯嵝嵫嵋嵊嵩嵴嶂嶙嶝豳嶷巅彳彷徂徇徉後徕徙徜徨徭徵徼衢彡犭犰犴犷犸狃狁狎狍狒狨狯狩狲狴狷猁狳猃狺狻猗猓猡猊猞猝猕猢猹猥猬猸猱獐獍獗獠獬獯獾舛夥飧夤夂饣饧饨饩饪饫饬饴饷饽馀馄馇馊馍馐馑馓馔馕庀庑庋庖庥庠庹庵庾庳赓廒廑廛廨廪膺忄忉忖忏怃忮怄忡忤忾怅怆忪忭忸怙怵怦怛怏怍怩怫怊怿怡恸恹恻恺恂恪恽悖悚悭悝悃悒悌悛惬悻悱惝惘惆惚悴愠愦愕愣惴愀愎愫慊慵憬憔憧憷懔懵忝隳闩闫闱闳闵闶闼闾阃阄阆阈阊阋阌阍阏阒阕阖阗阙阚丬爿戕氵汔汜汊沣沅沐沔沌汨汩汴汶沆沩泐泔沭泷泸泱泗沲泠泖泺泫泮沱泓泯泾洹洧洌浃浈洇洄洙洎洫浍洮洵洚浏浒浔洳涑浯涞涠浞涓涔浜浠浼浣渚淇淅淞渎涿淠渑淦淝淙渖涫渌涮渫湮湎湫溲湟溆湓湔渲渥湄滟溱溘滠漭滢溥溧溽溻溷滗溴滏溏滂溟潢潆潇漤漕滹漯漶潋潴漪漉漩澉澍澌潸潲潼潺濑濉澧澹澶濂濡濮濞濠濯瀚瀣瀛瀹瀵灏灞宀宄宕宓宥宸甯骞搴寤寮褰寰蹇謇辶迓迕迥迮迤迩迦迳迨逅逄逋逦逑逍逖逡逵逶逭逯遄遑遒遐遨遘遢遛暹遴遽邂邈邃邋彐彗彖彘尻咫屐屙孱屣屦羼弪弩弭艴弼鬻屮妁妃妍妩妪妣妗姊妫妞妤姒妲妯姗妾娅娆姝娈姣姘姹娌娉娲娴娑娣娓婀婧婊婕娼婢婵胬媪媛婷婺媾嫫媲嫒嫔媸嫠嫣嫱嫖嫦嫘嫜嬉嬗嬖嬲嬷孀尕尜孚孥孳孑孓孢驵驷驸驺驿驽骀骁骅骈骊骐骒骓骖骘骛骜骝骟骠骢骣骥骧纟纡纣纥纨纩纭纰纾绀绁绂绉绋绌绐绔绗绛绠绡绨绫绮绯绱绲缍绶绺绻绾缁缂缃缇缈缋缌缏缑缒缗缙缜缛缟缡缢缣缤缥缦缧缪缫缬缭缯缰缱缲缳缵幺畿巛甾邕玎玑玮玢玟珏珂珑玷玳珀珉珈珥珙顼琊珩珧珞玺珲琏琪瑛琦琥琨琰琮琬琛琚瑁瑜瑗瑕瑙瑷瑭瑾璜璎璀璁璇璋璞璨璩璐璧瓒璺韪韫韬杌杓杞杈杩枥枇杪杳枘枧杵枨枞枭枋杷杼柰栉柘栊柩枰栌柙枵柚枳柝栀柃枸柢栎柁柽栲栳桠桡桎桢桄桤梃栝桕桦桁桧桀栾桊桉栩梵梏桴桷梓桫棂楮棼椟椠棹椤棰椋椁楗棣椐楱椹楠楂楝榄楫榀榘楸椴槌榇榈槎榉楦楣楹榛榧榻榫榭槔榱槁槊槟榕槠榍槿樯槭樗樘橥槲橄樾檠橐橛樵檎橹樽樨橘橼檑檐檩檗檫猷獒殁殂殇殄殒殓殍殚殛殡殪轫轭轱轲轳轵轶轸轷轹轺轼轾辁辂辄辇辋辍辎辏辘辚軎戋戗戛戟戢戡戥戤戬臧瓯瓴瓿甏甑甓攴旮旯旰昊昙杲昃昕昀炅曷昝昴昱昶昵耆晟晔晁晏晖晡晗晷暄暌暧暝暾曛曜曦曩贲贳贶贻贽赀赅赆赈赉赇赍赕赙觇觊觋觌觎觏觐觑牮犟牝牦牯牾牿犄犋犍犏犒挈挲掰搿擘耄毪毳毽毵毹氅氇氆氍氕氘氙氚氡氩氤氪氲攵敕敫牍牒牖爰虢刖肟肜肓肼朊肽肱肫肭肴肷胧胨胩胪胛胂胄胙胍胗朐胝胫胱胴胭脍脎胲胼朕脒豚脶脞脬脘脲腈腌腓腴腙腚腱腠腩腼腽腭腧塍媵膈膂膑滕膣膪臌朦臊膻臁膦欤欷欹歃歆歙飑飒飓飕飙飚殳彀毂觳斐齑斓於旆旄旃旌旎旒旖炀炜炖炝炻烀炷炫炱烨烊焐焓焖焯焱煳煜煨煅煲煊煸煺熘熳熵熨熠燠燔燧燹爝爨灬焘煦熹戾戽扃扈扉礻祀祆祉祛祜祓祚祢祗祠祯祧祺禅禊禚禧禳忑忐怼恝恚恧恁恙恣悫愆愍慝憩憝懋懑戆肀聿沓泶淼矶矸砀砉砗砘砑斫砭砜砝砹砺砻砟砼砥砬砣砩硎硭硖硗砦硐硇硌硪碛碓碚碇碜碡碣碲碹碥磔磙磉磬磲礅磴礓礤礞礴龛黹黻黼盱眄眍盹眇眈眚眢眙眭眦眵眸睐睑睇睃睚睨睢睥睿瞍睽瞀瞌瞑瞟瞠瞰瞵瞽町畀畎畋畈畛畲畹疃罘罡罟詈罨罴罱罹羁罾盍盥蠲钅钆钇钋钊钌钍钏钐钔钗钕钚钛钜钣钤钫钪钭钬钯钰钲钴钶钷钸钹钺钼钽钿铄铈铉铊铋铌铍铎铐铑铒铕铖铗铙铘铛铞铟铠铢铤铥铧铨铪铩铫铮铯铳铴铵铷铹铼铽铿锃锂锆锇锉锊锍锎锏锒锓锔锕锖锘锛锝锞锟锢锪锫锩锬锱锲锴锶锷锸锼锾锿镂锵镄镅镆镉镌镎镏镒镓镔镖镗镘镙镛镞镟镝镡镢镤镥镦镧镨镩镪镫镬镯镱镲镳锺矧矬雉秕秭秣秫稆嵇稃稂稞稔稹稷穑黏馥穰皈皎皓皙皤瓞瓠甬鸠鸢鸨鸩鸪鸫鸬鸲鸱鸶鸸鸷鸹鸺鸾鹁鹂鹄鹆鹇鹈鹉鹋鹌鹎鹑鹕鹗鹚鹛鹜鹞鹣鹦鹧鹨鹩鹪鹫鹬鹱鹭鹳疒疔疖疠疝疬疣疳疴疸痄疱疰痃痂痖痍痣痨痦痤痫痧瘃痱痼痿瘐瘀瘅瘌瘗瘊瘥瘘瘕瘙瘛瘼瘢瘠癀瘭瘰瘿瘵癃瘾瘳癍癞癔癜癖癫癯翊竦穸穹窀窆窈窕窦窠窬窨窭窳衤衩衲衽衿袂袢裆袷袼裉裢裎裣裥裱褚裼裨裾裰褡褙褓褛褊褴褫褶襁襦襻疋胥皲皴矜耒耔耖耜耠耢耥耦耧耩耨耱耋耵聃聆聍聒聩聱覃顸颀颃颉颌颍颏颔颚颛颞颟颡颢颥颦虍虔虬虮虿虺虼虻蚨蚍蚋蚬蚝蚧蚣蚪蚓蚩蚶蛄蚵蛎蚰蚺蚱蚯蛉蛏蚴蛩蛱蛲蛭蛳蛐蜓蛞蛴蛟蛘蛑蜃蜇蛸蜈蜊蜍蜉蜣蜻蜞蜥蜮蜚蜾蝈蜴蜱蜩蜷蜿螂蜢蝽蝾蝻蝠蝰蝌蝮螋蝓蝣蝼蝤蝙蝥螓螯螨蟒蟆螈螅螭螗螃螫蟥螬螵螳蟋蟓螽蟑蟀蟊蟛蟪蟠蟮蠖蠓蟾蠊蠛蠡蠹蠼缶罂罄罅舐竺竽笈笃笄笕笊笫笏筇笸笪笙笮笱笠笥笤笳笾笞筘筚筅筵筌筝筠筮筻筢筲筱箐箦箧箸箬箝箨箅箪箜箢箫箴篑篁篌篝篚篥篦篪簌篾篼簏簖簋簟簪簦簸籁籀臾舁舂舄臬衄舡舢舣舭舯舨舫舸舻舳舴舾艄艉艋艏艚艟艨衾袅袈裘裟襞羝羟羧羯羰羲籼敉粑粝粜粞粢粲粼粽糁糇糌糍糈糅糗糨艮暨羿翎翕翥翡翦翩翮翳糸絷綦綮繇纛麸麴赳趄趔趑趱赧赭豇豉酊酐酎酏酤酢酡酰酩酯酽酾酲酴酹醌醅醐醍醑醢醣醪醭醮醯醵醴醺豕鹾趸跫踅蹙蹩趵趿趼趺跄跖跗跚跞跎跏跛跆跬跷跸跣跹跻跤踉跽踔踝踟踬踮踣踯踺蹀踹踵踽踱蹉蹁蹂蹑蹒蹊蹰蹶蹼蹯蹴躅躏躔躐躜躞豸貂貊貅貘貔斛觖觞觚觜觥觫觯訾謦靓雩雳雯霆霁霈霏霎霪霭霰霾龀龃龅龆龇龈龉龊龌黾鼋鼍隹隼隽雎雒瞿雠銎銮鋈錾鍪鏊鎏鐾鑫鱿鲂鲅鲆鲇鲈稣鲋鲎鲐鲑鲒鲔鲕鲚鲛鲞鲟鲠鲡鲢鲣鲥鲦鲧鲨鲩鲫鲭鲮鲰鲱鲲鲳鲴鲵鲶鲷鲺鲻鲼鲽鳄鳅鳆鳇鳊鳋鳌鳍鳎鳏鳐鳓鳔鳕鳗鳘鳙鳜鳝鳟鳢靼鞅鞑鞒鞔鞯鞫鞣鞲鞴骱骰骷鹘骶骺骼髁髀髅髂髋髌髑魅魃魇魉魈魍魑飨餍餮饕饔髟髡髦髯髫髻髭髹鬈鬏鬓鬟鬣麽麾縻麂麇麈麋麒鏖麝麟黛黜黝黠黟黢黩黧黥黪黯鼢鼬鼯鼹鼷鼽鼾齄";
/** GB 2312 第 1～9 区的符号；GBK 在第 8、9 区左边加的 */
const SYMBOLS = "　、。·ˉˇ¨〃々—～‖…‘’“”〔〕〈〉《》「」『』〖〗【】±×÷∶∧∨∑∏∪∩∈∷√⊥∥∠⌒⊙∫∮≡≌≈∽∝≠≮≯≤≥∞∵∴♂♀°′″℃＄¤￠￡‰§№☆★○●◎◇◆□■△▲※→←↑↓〓ⅰⅱⅲⅳⅴⅵⅶⅷⅸⅹ      ⒈⒉⒊⒋⒌⒍⒎⒏⒐⒑⒒⒓⒔⒕⒖⒗⒘⒙⒚⒛⑴⑵⑶⑷⑸⑹⑺⑻⑼⑽⑾⑿⒀⒁⒂⒃⒄⒅⒆⒇①②③④⑤⑥⑦⑧⑨⑩€ ㈠㈡㈢㈣㈤㈥㈦㈧㈨㈩  ⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩⅪⅫ  ！＂＃￥％＆＇（）＊＋，－．／０１２３４５６７８９：；＜＝＞？＠ＡＢＣＤＥＦＧＨＩＪＫＬＭＮＯＰＱＲＳＴＵＶＷＸＹＺ［＼］＾＿｀ａｂｃｄｅｆｇｈｉｊｋｌｍｎｏｐｑｒｓｔｕｖｗｘｙｚ｛｜｝￣ぁあぃいぅうぇえぉおかがきぎくぐけげこごさざしじすずせぜそぞただちぢっつづてでとどなにぬねのはばぱひびぴふぶぷへべぺほぼぽまみむめもゃやゅゆょよらりるれろゎわゐゑをん           ァアィイゥウェエォオカガキギクグケゲコゴサザシジスズセゼソゾタダチヂッツヅテデトドナニヌネノハバパヒビピフブプヘベペホボポマミムメモャヤュユョヨラリルレロヮワヰヱヲンヴヵヶ        ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩ        αβγδεζηθικλμνξοπρστυφχψω       ︵︶︹︺︿﹀︽︾﹁﹂﹃﹄  ︻︼︷︸︱ ︳︴         АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ               абвгдеёжзийклмнопрстуфхцчшщъыьэюя             āáǎàēéěèīíǐìōóǒòūúǔùǖǘǚǜüêɑ ńňǹɡ    ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦㄧㄨㄩ                        ─━│┃┄┅┆┇┈┉┊┋┌┍┎┏┐┑┒┓└┕┖┗┘┙┚┛├┝┞┟┠┡┢┣┤┥┦┧┨┩┪┫┬┭┮┯┰┱┲┳┴┵┶┷┸┹┺┻┼┽┾┿╀╁╂╃╄╅╆╇╈╉╊╋               ";
const MORE_SYMBOLS = "ˊˋ˙–―‥‵℅℉↖↗↘↙∕∟∣≒≦≧⊿═║╒╓╔╕╖╗╘╙╚╛╜╝╞╟╠╡╢╣╤╥╦╧╨╩╪╫╬╭╮╯╰╱╲╳▁▂▃▄▅▆▇ █▉▊▋▌▍▎▏▓▔▕▼▽◢◣◤◥☉⊕〒〝〞           〡〢〣〤〥〦〧〨〩㊣㎎㎏㎜㎝㎞㎡㏄㏎㏑㏒㏕︰￢￤ ℡㈱ ‐   ー゛゜ヽヾ〆ゝゞ﹉﹊﹋﹌﹍﹎﹏﹐﹑﹒﹔﹕﹖﹗﹙﹚﹛﹜﹝﹞﹟﹠﹡ ﹢﹣﹤﹥﹦﹨﹩﹪﹫〾⿰⿱⿲⿳⿴⿵⿶⿷⿸⿹⿺⿻〇          ";
/** Adobe-GB1 字符集开头的符号（814 起是半个字宽的），和汉字后面的繁体字。这两张从 Adobe 的 UniGB-UTF16-H、GBK-EUC-H 整理
 * 出来，Copyright 1990-2023 Adobe，BSD-3-Clause，全文在 crates/core/licenses/adobe-cmap/；GB 2312 和 GBK 的是照国家标准排的 */
const CID_START = "  !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~　、。·ˉˇ¨〃々—～‖…‘’“”〔〕〈〉《》「」『』〖〗【】±×÷∶∧∨∑∏∪∩∈∷√⊥∥∠⌒⊙∫∮≡≌≈∽∝≠≮≯≤≥∞∵∴♂♀°′″℃＄¤￠￡‰§№☆★○●◎◇◆□■△▲※→←↑↓〓⒈⒉⒊⒋⒌⒍⒎⒏⒐⒑⒒⒓⒔⒕⒖⒗⒘⒙⒚⒛⑴⑵⑶⑷⑸⑹⑺⑻⑼⑽⑾⑿⒀⒁⒂⒃⒄⒅⒆⒇①②③④⑤⑥⑦⑧⑨⑩㈠㈡㈢㈣㈤㈥㈦㈧㈨㈩ⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩⅪⅫ！＂＃￥％＆＇（）＊＋，－．／０１２３４５６７８９：；＜＝＞？＠ＡＢＣＤＥＦＧＨＩＪＫＬＭＮＯＰＱＲＳＴＵＶＷＸＹＺ［＼］＾＿｀ａｂｃｄｅｆｇｈｉｊｋｌｍｎｏｐｑｒｓｔｕｖｗｘｙｚ｛｜｝￣ぁあぃいぅうぇえぉおかがきぎくぐけげこごさざしじすずせぜそぞただちぢっつづてでとどなにぬねのはばぱひびぴふぶぷへべぺほぼぽまみむめもゃやゅゆょよらりるれろゎわゐゑをんァアィイゥウェエォオカガキギクグケゲコゴサザシジスズセゼソゾタダチヂッツヅテデトドナニヌネノハバパヒビピフブプヘベペホボポマミムメモャヤュユョヨラリルレロヮワヰヱヲンヴヵヶΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩαβγδεζηθικλμνξοπρστυφχψω︐︒︑︓︔︕︖︵︶︹︺︿﹀︽︾﹁﹂﹃﹄︗︘︻︼︷︸︱⁝︳︴АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюяāáǎàēéěèīíǐìōóǒòūúǔùǖǘǚǜüêɑḿńňǹɡㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ ㄨㄩㄧ─━│┃┄┅┆┇┈┉┊┋┌┍┎┏┐┑┒┓└┕┖┗┘┙┚┛├┝┞┟┠┡┢┣┤┥┦┧┨┩┪┫┬┭┮┯┰┱┲┳┴┵┶┷┸┹┺┻┼┽┾┿╀╁╂╃╄╅╆╇╈╉╊╋!\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~āáǎàēéěèīíǐìōóǒòūúǔùǖǘǚǜüêɑ ńňǹɡ";
const CID_MORE = "〇         ©™  皚藹礙愛骯襖壩罷擺敗頒辦絆幫綁鎊謗飽寶報鮑輩貝鋇狽備憊綳筆畢斃幣閉邊編貶變辯辮標鱉癟瀕濱賓擯餅撥鉢鉑駁補財參蠶殘慚慘燦蒼艙倉滄厠側測層詫攙摻蟬饞讒纏鏟産闡顫場嘗長償腸廠暢鈔車徹塵陳襯稱懲誠騁遲馳齒熾衝蟲寵疇躊籌綢醜鋤雛礎儲觸處傳瘡闖創錘純綽辭詞賜聰從叢躥竄錯達帶貸擔單鄲撣膽憚誕彈當擋黨蕩檔搗島禱導燈鄧敵滌遞締顛點墊電澱釣調諜釘頂錠訂東動棟凍鬥犢獨讀賭鍍鍛斷緞隊對噸頓鈍奪墮鵝額訛惡餓兒爾餌貳發罰閥礬釩煩範販飯訪紡飛誹廢費紛墳奮憤糞豐楓鋒風瘋馮縫諷鳳膚輻撫輔賦復負訃婦縛該鈣蓋幹趕贛岡剛鋼綱崗鎬擱鴿閣鉻個給龔鞏貢鈎溝構購蠱顧剮關觀館慣貫廣規歸龜閨軌詭櫃貴劊輥鍋國過駭韓漢號閡鶴賀轟鴻紅壺護滬嘩華畫劃話懷壞歡環還緩謊揮輝賄穢會燴匯諱誨繪葷渾獲貨禍擊機積饑譏鷄績緝極輯級擠幾薊劑濟計記際繼紀夾莢頰賈鉀價駕殲監堅箋間艱緘繭檢鹼揀撿簡儉薦檻鑒踐賤見鍵艦劍餞漸濺澗將漿蔣槳奬講醬膠澆驕嬌攪鉸矯僥餃繳絞轎較階節潔結誡緊錦僅謹進燼盡勁莖鯨驚經頸鏡徑痙競糾舊駒舉據鋸懼劇鵑絹覺訣絶鈞軍駿開凱顆殻課墾懇摳庫褲誇塊儈寬礦曠虧巋窺饋潰擴闊蠟臘萊來賴藍欄攔籃闌蘭瀾讕攬覽懶纜爛濫撈勞澇樂鐳壘類籬離灕裏鯉禮麗厲勵礫歷瀝隸倆聯蓮連鐮憐漣簾斂臉鏈戀煉練糧兩輛諒療遼鐐獵臨鄰鱗賃齡鈴靈嶺領餾劉龍聾嚨籠壟攏隴樓婁摟簍蘆盧顱廬爐擄滷虜魯賂録陸驢鋁屢縷慮濾緑巒攣孿灤亂掄輪倫侖淪綸論蘿羅邏鑼籮騾駱絡媽瑪碼螞馬駡嗎買麥賣邁瞞饅蠻滿謾錨鉚貿鎂門悶們錳夢謎彌覓綿緬廟滅憫閩鳴銘謬謀畝鈉納難撓腦惱鬧餒擬膩攆釀鳥聶嚙鑷鎳檸獰寧擰濘鈕紐膿濃農瘧諾歐鷗毆嘔漚盤龐賠噴鵬騙飄頻貧蘋憑評潑頗撲鋪僕樸譜臍齊騎豈啓氣訖牽釺鉛遷簽謙錢鉗淺譴塹槍嗆墻薔搶鍬橋喬僑翹竅竊欽親寢輕氫傾頃請慶瓊窮趨區軀驅齲顴權勸鵲確讓饒擾繞熱韌認紉榮絨軟鋭閏潤灑薩鰓賽傘喪騷掃澀殺紗篩曬閃陝贍繕傷賞燒紹賒捨攝懾設紳審嬸腎滲聲繩勝聖師獅濕詩時蝕實識駛勢適釋飾視試壽獸樞輸書贖屬術樹竪數帥雙誰順説碩爍絲飼鬆聳慫頌訟誦擻蘇訴肅雖隨綏歲孫損縮瑣鎖獺撻臺態攤貪癱灘壇譚談嘆湯燙濤縧討騰謄銻題體條貼鐵廳聽烴銅統頭圖塗團頽鴕馱駝橢窪襪彎灣頑萬網韋違圍爲濰維葦偉僞緯謂衛聞紋穩問撾蝸渦窩嗚鎢烏誣無蕪塢霧務誤錫犧襲習銑戲細蝦轄峽俠狹嚇鍁鮮纖賢銜閑顯險現獻縣餡憲綫鑲鄉詳響項蕭囂銷曉嘯協挾脅諧寫瀉謝鋅釁興銹綉須許緒續軒懸選癬絢學勛詢尋馴訓訊遜壓鴉鴨啞亞訝閹鹽嚴顔閻艷厭硯諺驗鴦楊揚瘍陽癢養樣堯謡藥爺頁業葉醫銥頤遺儀蟻藝億憶義詣議誼譯繹蔭陰銀飲隱櫻嬰鷹應纓瑩螢營熒蠅贏穎喲擁傭癰踴優憂郵鈾猶誘輿餘魚漁與嶼語鬱獄譽預馭鴛淵轅園員圓緣遠願約躍鑰閲雲鄖隕運藴醖暈雜載攢暫贊贜臟鑿棗竈責擇則澤賊贈軋鍘閘詐齋債氈盞斬輾嶄棧戰綻張漲帳賬脹趙蟄轍鍺這貞針偵診鎮陣幀癥鄭證織職執衹紙摯擲幟質滯鐘終種腫衆謅軸皺晝驟諸誅燭矚囑貯鑄築駐專磚轉賺樁莊裝妝壯狀錐贅墜綴諄準濁資漬綜總縱鄒詛組鑽嗇厙厴靨贋匭匱賾剄劌剴傴倀傖儕儂儔儼儷僨僂儻儐儺僉糴黌囅鳬褻臠訁訐訌訕謳詎訥詁訶詆詔詘詒誆誄詿詰詼詵詬詮諍諢詡誚誥誑誒諏諑諉諛諗諂誶諶諫謔謁諤諭諼諳諦諮諞謨讜謖謚謐謫謭譖譙譎讞譫讖陘鄺鄔鄴郟鄶鄆酈芻勱巰堊壙壢壠壚埡塏堖塒堝塤薌蕓藶莧萇蓯苧蘢蔦塋煢蕘蓽蕎薈薺犖滎蕁藎蕒蓀葒葤蒔萵薟蕕鶯蒓縈蕆蕢蔞驀蘺鎣蕷蘞藺蘄藪蘚奩尷捫摶撟摑摜撳攄攖擷擼攛嘰嘸囈嚦唄咼嚀噝噠嘵嗶噦噲嚌噥嘜嘮嗩嘖囀嘍嚳囁噯轡嚶嚕圇幃幬幘幗嶇峴嵐崬嶧嶠嶗崍嶸嶁巔徠獷獁獪猻獫玀獼飠餳飩餼飪飫飭飴餉餑餛餷餿饃饈饉饊饌饢廡賡懺憮慪愾悵愴懌慟懨惻愷惲慳愜憒閂閆闈閎閔閌闥閭閫鬮閬閾閶鬩閿閽閼闃闋闔闐闕闞灃潙瀧瀘濼涇浹湞澮瀏滸潯淶潿瀆澠瀋灧灄瀅潷瀠瀟瀲瀨灝騫邇逕邐屨弳嫵嫗嬀婭嬈孌媧嫻嬋嬡嬪嬙駔駟駙騶驛駑駘驍驊駢驪騏騍騅驂騭騖驁騮騸驃驄驏驥驤糹紆紂紇紈纊紜紕紓紺紲紱縐紼絀紿絝絎絳綆綃綈綾綺緋緔緄綞綬綹綣綰緇緙緗緹緲繢緦緶緱縋緡縉縝縟縞縭縊縑繽縹縵縲繆繅纈繚繒繮繾繰繯纘璣瑋瓏頊璽琿璉璦瓔瓚韙韞韜榪櫪梘棖樅梟櫛櫳櫨櫟檉椏橈楨榿樺檜欒欞櫝槧欏欖櫬櫚櫸檳櫧檣櫓櫞殤殞殮殫殯軔軛軲軻轤軹軼軫軤轢軺軾輊輇輅輒輦輞輟輜輳轆轔戔戧甌曇曄暉曖賁貰貺貽贄貲賅贐賑賚賕賫賧賻覘覬覡覿覦覯覲覷毿氌氬牘朧腖臚脛膾腡臏歟颮颯颶颼飆飈轂齏斕煬煒熗燁燜燾禰禎禪懟慤懣戇澩磯碭硨碸礪礱硤磽磧磣龕瞘睞瞼羆羈釒釓釔釙釗釕釷釧釤鍆釵釹鈈鈦鉅鈑鈐鈁鈧鈄鈥鈀鈺鉦鈷鈳鉕鈽鈸鉞鉬鉭鈿鑠鈰鉉鉈鉍鈮鈹鐸銬銠鉺銪鋮鋏鐃鋣鐺銱銦鎧銖鋌銩鏵銓鉿鎩銚錚銫銃鐋銨銣鐒錸鋱鏗鋥鋰鋯鋨銼鋝鋶鐦鐧鋃鋟鋦錒錆鍩錛鍀錁錕錮鍃錇錈錟錙鍥鍇鍶鍔鍤鎪鍰鎄鏤鏘鐨鎇鏌鎘鎸鎿鎦鎰鎵鑌鏢鏜鏝鏍鏞鏃鏇鏑鐔鐝鏷鑥鐓鑭鐠鑹鏹鐙鑊鐲鐿鑔鑣鍾穡鳩鳶鴇鴆鴣鶇鸕鴝鴟鷥鴯鷙鴰鵂鸞鵓鸝鵠鵒鷳鵜鵡鶓鵪鵯鶉鶘鶚鷀鶥鶩鷂鶼鸚鷓鷚鷯鷦鷲鷸鸌鷺鸛癤癘癧瘂癆癇癉瘞瘻癭癮癩癲竇窶襠褳襝襇褸襤皸耮耬聹聵頇頎頏頡頜潁頦頷顎顓顳顢顙顥顬顰蟣蠆蜆蠣蟶蛺蟯螄蠐蟈蠑螻蟎罌篤筧籩篳簀篋籜簞簫簣籪籟艤艫裊羥糲糶糝縶麩趲釅釃鹺躉蹌躒蹺蹕躚躋躓躑躡蹣躪躦觴觶靚靂霽靄齔齟齙齠齜齦齬齪齷黽黿鼉讎鑾鏨魷魴鮁鮃鮎鱸穌鮒鱟鮐鮭鮚鮪鮞鱭鮫鮝鱘鯁鱺鰱鰹鰣鰷鯀鯊鯇鯽鯖鯪鯫鯡鯤鯧鯝鯢鯰鯛鯴鯔鱝鰈鰐鰍鰒鰉鯿鰠鰲鰭鰨鰥鰩鰳鰾鱈鰻鰵鱅鱖鱔鱒鱧韃鞽韉鶻髏髖髕魘魎饗饜鬢黷黲襬闆錶彆蔔纔齣噹鼕噁髮複穀颳閤鬍迴彙穫飢傢薑儘捲剋睏纍曆瞭鹵囉黴濛懞矇瀰麵衊闢韆籤縴鞦麯囌颱檯罎糰係繫鹹嚮鬚葯禦籲髒隻緻製硃ⅰⅱⅲⅳⅴⅵⅶⅷⅸⅹˊˋ˙–―‥‵℅℉↖↗↘↙∕∟∣≒≦≧⊿═║╒╓╔╕╖╗╘╙╚╛╜╝╞╟╠╡╢╣╤╥╦╧╨╩╪╫╬╭╮╯╰╱╲╳▁▂▃▄▅▆▇█▉▊▋▌▍▎▏▓▔▕▼▽◢◣◤◥☉⊕〒〝〞〡〢〣〤〥〦〧〨〩㊣㎎㎏㎜㎝㎞㎡㏄㏎㏑㏒㏕︰￢￤℡㈱‐ー゛゜ヽヾ〆ゝゞ﹉﹊﹋﹌﹍﹎﹏﹐﹑﹒﹔﹕﹖﹗﹙﹚﹛﹜﹝﹞﹟﹠﹡﹢﹣﹤﹥﹦﹨﹩﹪﹫〾⿰⿱⿲⿳⿴⿵⿶⿷⿸⿹⿺⿻";

/** GBK 里 GB 2312 没有的汉字正好按 Unicode 的顺序排 */
let others: string[] | undefined;
const otherHanzi = (): string[] => {
  if (!others) {
    const known = new Uint8Array(0x9fa6);
    for (let i = 0; i < HANZI.length; i++) known[HANZI.charCodeAt(i)] = 1;
    others = [];
    for (let c = 0x4e00; c < 0x9fa6; c++) if (known[c] === 0) others.push(String.fromCharCode(c));
  }
  return others;
};

function gbk(code: number): string | undefined {
  if (code < 0x80) return code >= 32 ? String.fromCharCode(code) : undefined;
  const a = code >> 8, b = code & 255;
  if (b < 0x40 || b === 0x7f || b === 0xff) return undefined;
  // 跳过 0x7f
  const low = b - 0x40 - (b > 0x7f ? 1 : 0);
  if (a >= 0x81 && a <= 0xa0) return otherHanzi()[(a - 0x81) * 190 + low];
  if (a >= 0xa1 && a <= 0xa9 && b >= 0xa1) return real(SYMBOLS[(a - 0xa1) * 94 + b - 0xa1]);
  if ((a === 0xa8 || a === 0xa9) && b < 0xa1) return real(MORE_SYMBOLS[(a - 0xa8) * 97 + b - 0x40]);
  if (a >= 0xb0 && a <= 0xf7 && b >= 0xa1) {
    // 第 55 区最后空着 5 个
    const n = (a - 0xb0) * 94 + b - 0xa1;
    return n >= 3755 && n < 3760 ? undefined : HANZI[n < 3755 ? n : n - 5];
  }
  if (a >= 0xaa && a <= 0xfe && b < 0xa1) return otherHanzi()[32 * 190 + (a - 0xaa) * 96 + low];
  return undefined;
}

/** 表里的空格表示没有这个字 */
const real = (c: string | undefined) => (c === undefined || c === " " ? undefined : c);

/** Adobe-GB1 的编号 → 字：先是三张表，再是剩下的繁体字，按 Unicode 的顺序 */
let rest: string[] | undefined;
function gb1(cid: number): string | undefined {
  if (cid === 1 || cid === 7716) return " ";
  for (const table of [CID_START, HANZI, CID_MORE]) {
    if (cid < table.length) return real(table[cid]);
    cid -= table.length;
  }
  if (!rest) {
    const before = new Set(CID_MORE);
    rest = otherHanzi().filter((c) => !before.has(c));
  }
  return rest[cid];
}

/** 0x80～0x9f 在 Windows 西文编码里是什么 */
const CP1252 = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";
const MAC = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\0ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
/** Adobe 标准编码里和 ASCII 不同的 */
const STANDARD: Record<number, string> = { 0x27: "’", 0x60: "‘" };
[..."¡¢£⁄¥ƒ§¤'“«‹›ﬁﬂ"].forEach((c, i) => (STANDARD[0xa1 + i] = c));
Object.assign(STANDARD, { 0xb1: "–", 0xb2: "†", 0xb3: "‡", 0xb4: "·", 0xb6: "¶", 0xb7: "•", 0xb8: "‚", 0xb9: "„", 0xba: "”", 0xbb: "»", 0xbc: "…", 0xbd: "‰", 0xbf: "¿", 0xc1: "`", 0xc2: "´", 0xc3: "ˆ", 0xc4: "˜", 0xc5: "¯", 0xc6: "˘", 0xc7: "˙", 0xc8: "¨", 0xca: "˚", 0xcb: "¸", 0xcd: "˝", 0xce: "˛", 0xcf: "ˇ", 0xd0: "—", 0xe1: "Æ", 0xe3: "ª", 0xe8: "Ł", 0xe9: "Ø", 0xea: "Œ", 0xeb: "º", 0xf1: "æ", 0xf5: "ı", 0xf8: "ł", 0xf9: "ø", 0xfa: "œ", 0xfb: "ß" });

function simple(base: string | undefined, code: number): string | undefined {
  const ascii = code >= 32 && code < 127 ? String.fromCharCode(code) : undefined;
  const clean = (c: string | undefined) => (c === "\0" ? undefined : c);
  if (base === "MacRomanEncoding") return ascii ?? (code >= 128 ? clean(MAC[code - 128]) : undefined);
  if (base === "WinAnsiEncoding") return ascii ?? (code >= 160 ? String.fromCharCode(code) : code >= 128 ? clean(CP1252[code - 128]) : undefined);
  if (base === "StandardEncoding") return STANDARD[code] ?? ascii;
  return undefined;
}

/** 字形的名字 → 字。和 ASCII、希腊字母、数学符号有关的 */
const GLYPHS = new Map<string, string>();
for (const part of (
  "space   exclam ! quotedbl \" numbersign # dollar $ percent % ampersand & quotesingle ' parenleft ( parenright ) asterisk * plus + comma , hyphen - minus − period . slash / " +
  "zero 0 one 1 two 2 three 3 four 4 five 5 six 6 seven 7 eight 8 nine 9 colon : semicolon ; less < equal = greater > question ? at @ bracketleft [ backslash \\ bracketright ] " +
  "asciicircum ^ underscore _ grave ` braceleft { bar | braceright } asciitilde ~ quoteleft ‘ quoteright ’ quotedblleft “ quotedblright ” quotesinglbase ‚ quotedblbase „ " +
  "guillemotleft « guillemotright » guilsinglleft ‹ guilsinglright › endash – emdash — bullet • ellipsis … dagger † daggerdbl ‡ perthousand ‰ section § paragraph ¶ " +
  "copyright © registered ® trademark ™ degree ° cent ¢ sterling £ yen ¥ Euro € currency ¤ florin ƒ exclamdown ¡ questiondown ¿ periodcentered · middot · nbspace   sfthyphen - " +
  "ae æ AE Æ oe œ OE Œ oslash ø Oslash Ø lslash ł Lslash Ł eth ð Eth Ð thorn þ Thorn Þ germandbls ß dotlessi ı dotlessj ȷ ij ĳ IJ Ĳ dcroat đ Dcroat Đ hbar ħ Hbar Ħ " +
  "ordfeminine ª ordmasculine º onesuperior ¹ twosuperior ² threesuperior ³ onehalf ½ onequarter ¼ threequarters ¾ multiply × divide ÷ plusminus ± logicalnot ¬ brokenbar ¦ mu µ fraction ⁄ " +
  "ff ff fi fi fl fl ffi ffi ffl ffl ft ft st st acute ´ circumflex ˆ tilde ˜ macron ¯ breve ˘ dotaccent ˙ dieresis ¨ ring ˚ cedilla ¸ hungarumlaut ˝ ogonek ˛ caron ˇ " +
  "alpha α beta β gamma γ delta δ epsilon ϵ epsilon1 ε zeta ζ eta η theta θ theta1 ϑ iota ι kappa κ lambda λ nu ν xi ξ omicron ο pi π pi1 ϖ rho ρ rho1 ϱ sigma σ sigma1 ς tau τ upsilon υ phi ϕ phi1 φ chi χ psi ψ omega ω " +
  "Alpha Α Beta Β Gamma Γ Delta Δ Epsilon Ε Zeta Ζ Eta Η Theta Θ Iota Ι Kappa Κ Lambda Λ Mu Μ Nu Ν Xi Ξ Omicron Ο Pi Π Rho Ρ Sigma Σ Tau Τ Upsilon Υ Phi Φ Chi Χ Psi Ψ Omega Ω " +
  "infinity ∞ partialdiff ∂ summation ∑ summationdisplay ∑ summationtext ∑ product ∏ producttext ∏ productdisplay ∏ integral ∫ integraltext ∫ integraldisplay ∫ radical √ radicalbig √ approxequal ≈ notequal ≠ lessequal ≤ greaterequal ≥ " +
  "lozenge ◊ element ∈ owner ∋ union ∪ intersection ∩ logicaland ∧ logicalor ∨ arrowright → arrowleft ← arrowup ↑ arrowdown ↓ arrowboth ↔ arrowdblright ⇒ arrowdblleft ⇐ arrowdblboth ⇔ mapsto ↦ similar ∼ similarequal ≃ equivalence ≡ " +
  "proportional ∝ universal ∀ existential ∃ emptyset ∅ nabla ∇ gradient ∇ propersubset ⊂ propersuperset ⊃ reflexsubset ⊆ reflexsuperset ⊇ circleplus ⊕ circlemultiply ⊗ asteriskmath ∗ openbullet ◦ prime ′ dotmath ⋅ " +
  "angbracketleft ⟨ angbracketright ⟩ braceleftbig { bracerightbig } parenleftbig ( parenrightbig ) parenleftBig ( parenrightBig ) bracketleftbig [ bracketrightbig ] bardbl ∥ lscript ℓ aleph ℵ Ifraktur ℑ Rfraktur ℜ negationslash ̸ visiblespace ␣ " +
  "checkmark ✓ filledbox ■ square □ H18533 ■ follows ≻ precedes ≺ star ⋆ diamondmath ⋄ triangleright ▷ triangleleft ◁ perpendicular ⊥ latticetop ⊤ tie ⁀ commaaccent ̦"
).matchAll(/(\S+) (\S| )(\S*)/g)) GLYPHS.set(part[1], part[2] + part[3]);

const ACCENTS: Record<string, string> = {
  grave: "\u0300", acute: "\u0301", circumflex: "\u0302", tilde: "\u0303", macron: "\u0304", breve: "\u0306", dotaccent: "\u0307", dieresis: "\u0308",
  ring: "\u030a", hungarumlaut: "\u030b", caron: "\u030c", cedilla: "\u0327", ogonek: "\u0328", commaaccent: "\u0326",
};

function glyphText(name: string): string | undefined {
  const known = GLYPHS.get(name);
  if (known !== undefined) return known;
  if (/^[A-Za-z]$/.test(name)) return name;
  const dot = name.indexOf(".");
  if (dot > 0) return glyphText(name.slice(0, dot));
  if (name.includes("_") && name.length < 60) {
    const parts = name.split("_").map(glyphText);
    return parts.includes(undefined) ? undefined : parts.join("");
  }
  const u = /^(?:uni([0-9A-F]{4})|u([0-9A-F]{4,6}))$/.exec(name);
  if (u) return character(parseInt(u[1] ?? u[2], 16));
  const accent = /^([A-Za-z])([a-z]+)$/.exec(name);
  if (accent && Object.hasOwn(ACCENTS, accent[2])) return (accent[1] + ACCENTS[accent[2]]).normalize("NFC");
  const cyrillic = /^afii100(\d\d)$/.exec(name);
  if (cyrillic) {
    const n = parseInt(cyrillic[1], 10);
    if (n >= 17 && n <= 49) return n === 23 ? "Ё" : String.fromCharCode(0x410 + n - 17 - (n > 23 ? 1 : 0));
    if (n >= 65 && n <= 97) return n === 71 ? "ё" : String.fromCharCode(0x430 + n - 65 - (n > 71 ? 1 : 0));
  }
  return undefined;
}

const character = (n: number): string | undefined => (n > 0 && n <= 0x10ffff && !(n >= 0xd800 && n < 0xe000) ? String.fromCodePoint(n) : undefined);

/** Word 的项目符号常用的字体，把图形放在私有区里 */
const BULLETS: Record<string, string> = { "\uf0b7": "•", "\uf0a7": "▪", "\uf06c": "●", "\uf06e": "■", "\uf0d8": "➢", "\uf0fc": "✔", "\uf0fe": "☑", "\uf0a8": "□", "\uf075": "◆" };

/** 文件自己说的文字，不能用的当作不认识：私有区里的、控制字符、空的 */
function usable(s: string | undefined): string | undefined {
  if (s === undefined || s === "") return undefined;
  let out = "";
  for (const c of s) {
    const n = c.codePointAt(0)!;
    if (BULLETS[c]) out += BULLETS[c];
    else if (n === 9 || n === 10 || n === 13 || n === 0xa0) out += " ";
    else if (n === 0xad) out += "-";
    else if (n < 32 || (n >= 0x7f && n < 0xa0) || (n >= 0xd800 && n < 0xf900) || n === 0xfffd || n >= 0xf0000 || (n & 0xfffe) === 0xfffe) return undefined;
    // 看不见的格式字符不要，免得把字藏起来或倒过来显示
    else if ((n >= 0x200b && n <= 0x200f) || (n >= 0x202a && n <= 0x202e) || (n >= 0x2060 && n <= 0x206f) || n === 0xfeff || (n >= 0xe0000 && n < 0xe1000)) continue;
    // 部首和连字换成平常的字
    else if ((n >= 0x2e80 && n < 0x2fe0) || (n >= 0xf900 && n < 0xfb07) || (n >= 0xfe10 && n < 0xfe50)) out += c.normalize("NFKC");
    else out += c;
  }
  return out;
}

const utf16 = (b: Uint8Array): string => {
  let s = "";
  for (let i = 0; i + 1 < b.length; i += 2) s += String.fromCharCode((b[i] << 8) | b[i + 1]);
  return s;
};
const big = (b: Uint8Array): number => {
  let n = 0;
  for (const c of b) n = n * 256 + c;
  return n;
};

/** 文件里带的对照表：字节 → 文字，或字节 → 编号 */
class CMap {
  /** 每种长度的字节各有哪些范围 */
  spaces: { size: number; from: number; to: number }[] = [];
  private one = new Map<number, string | number>();
  private ranges: { from: number; to: number; base: string | number }[] = [];
  parent: string | undefined;
  constructor(data: Uint8Array) {
    const x = new Lexer(data);
    let before: Value;
    for (let v = x.next(); v !== undefined; before = v, v = x.next()) {
      spend(1);
      if (!(v instanceof Word)) continue;
      const kind = v.word;
      if (kind === "usecmap") this.parent = nameOf(before);
      if (!/^begin(codespace|bf|cid)(range|char)$/.test(kind)) continue;
      for (;;) {
        spend(1);
        const from = x.next();
        if (!(from instanceof Uint8Array)) break;
        const to = kind.endsWith("range") ? x.next() : from;
        if (!(to instanceof Uint8Array)) break;
        const a = big(from), b = big(to);
        if (kind === "begincodespacerange") {
          this.spaces.push({ size: from.length, from: a, to: b });
          continue;
        }
        const base = x.next();
        const text = (v: Value) => (v instanceof Uint8Array ? utf16(v) : v instanceof Name ? glyphText(v.name) ?? "" : typeof v === "number" ? v : "");
        if (Array.isArray(base)) base.forEach((v, i) => a + i <= b && this.one.set(a + i, text(v)));
        else if (a === b) this.one.set(a, text(base));
        else this.ranges.push({ from: a, to: b, base: text(base) });
        if (this.one.size + this.ranges.length > 100_000) throw new Damaged();
      }
    }
  }
  get(code: number): string | number | undefined {
    const one = this.one.get(code);
    if (one !== undefined) return one;
    spend(this.ranges.length / 8);
    const r = this.ranges.find((r) => code >= r.from && code <= r.to);
    if (!r) return undefined;
    const add = code - r.from;
    if (typeof r.base === "number") return r.base + add;
    if (r.base === "") return undefined;
    // 只有最后一个字往后数
    const last = r.base.length - 1;
    const pair = last > 0 && (r.base.charCodeAt(last) & 0xfc00) === 0xdc00;
    const keep = r.base.slice(0, pair ? last - 1 : last);
    return keep + (character(r.base.codePointAt(keep.length)! + add) ?? "");
  }
}

/** 嵌在文件里的 TrueType 字体自己带的对照表，倒过来：字形编号 → 字 */
function trueType(b: Uint8Array): Map<number, string> {
  const out = new Map<number, string>();
  const u16 = (at: number) => (b[at] << 8) | b[at + 1];
  const u32 = (at: number) => u16(at) * 65536 + u16(at + 2);
  const add = (glyph: number, code: number) => {
    const c = character(code);
    if (glyph > 0 && c !== undefined && !out.has(glyph)) out.set(glyph, c);
  };
  for (let i = 0, n = u16(4); i < n && 12 + i * 16 + 16 <= b.length; i++) {
    const at = 12 + i * 16;
    if (latin(b, at, at + 4) !== "cmap") continue;
    const base = u32(at + 8);
    for (let k = 0, m = u16(base + 2); k < m && k < 50; k++) {
      const platform = u16(base + 4 + k * 8), encoding = u16(base + 6 + k * 8);
      if (!(platform === 0 || (platform === 3 && (encoding === 1 || encoding === 10)))) continue;
      const t = base + u32(base + 8 + k * 8);
      if (u16(t) === 4) {
        const seg = u16(t + 6);
        for (let s = 0; s < seg && t + 16 + 3 * seg + s < b.length; s += 2) {
          const end = u16(t + 14 + s), start = u16(t + 16 + seg + s), delta = u16(t + 16 + 2 * seg + s);
          const offset = t + 16 + 3 * seg + s, range = u16(offset);
          spend(Math.max(0, end - start) + 1);
          for (let c = start; c <= end && c < 0xffff; c++) {
            const g = range === 0 ? c : u16(offset + range + (c - start) * 2);
            if (g !== 0) add((g + delta) & 0xffff, c);
          }
        }
      } else if (u16(t) === 12) {
        for (let g = 0, n = Math.min(u32(t + 12), 65536); g < n && t + 28 + g * 12 <= b.length; g++) {
          const start = u32(t + 16 + g * 12), end = Math.min(u32(t + 20 + g * 12), start + 65535), glyph = u32(t + 24 + g * 12);
          spend(Math.max(0, end - start) + 1);
          for (let c = start; c <= end; c++) add(glyph + c - start, c);
        }
      }
    }
  }
  return out;
}

/** CFF 字体自己带的编码：字节 → 字形的名字 */
function cffNames(b: Uint8Array): Map<number, string> {
  const out = new Map<number, string>();
  let at = b[2];
  const list = (): [number, number][] => {
    const n = (b[at] << 8) | b[at + 1];
    if (n === 0) {
      at += 2;
      return [];
    }
    const size = b[at + 2];
    const offset = (i: number) => big(b.subarray(at + 3 + i * size, at + 3 + (i + 1) * size));
    const base = at + 2 + (n + 1) * size;
    const all: [number, number][] = [];
    for (let i = 0; i < n; i++) all.push([base + offset(i), base + offset(i + 1)]);
    at = base + offset(n);
    return all;
  };
  list();
  const [top] = list();
  const strings = list();
  if (!top) return out;
  const dict = new Map<number, number>();
  const stack: number[] = [];
  for (let i = top[0]; i < top[1];) {
    const c = b[i++];
    if (c <= 21) {
      dict.set(c === 12 ? 1200 + b[i++] : c, stack[stack.length - 1] ?? 0);
      stack.length = 0;
    } else if (c === 28) {
      stack.push(((b[i] << 24) >> 16) | b[i + 1]);
      i += 2;
    } else if (c === 29) {
      stack.push((b[i] << 24) | (b[i + 1] << 16) | (b[i + 2] << 8) | b[i + 3]);
      i += 4;
    } else if (c === 30) while (i < top[1] && (b[i] & 15) !== 15 && b[i] >> 4 !== 15) i++, 0;
    else stack.push(c < 247 ? c - 139 : c < 251 ? (c - 247) * 256 + b[i++] + 108 : -(c - 251) * 256 - b[i++] - 108);
    if (c === 30) i++;
  }
  const names = dict.get(15) ?? 0, encoding = dict.get(16) ?? 0;
  // 0、1、2 是现成的，不带名字
  if (names < 3 || encoding < 2 || dict.has(1230)) return out;
  at = dict.get(17) ?? 0;
  const count = (b[at] << 8) | b[at + 1];
  const sids = [0];
  let p = names + 1;
  const format = b[names];
  while (sids.length < count && p < b.length) {
    const sid = (b[p] << 8) | b[p + 1];
    p += 2;
    let more = 0;
    if (format === 1) more = b[p++];
    else if (format === 2) {
      more = (b[p] << 8) | b[p + 1];
      p += 2;
    }
    for (let i = 0; i <= more && sids.length < count; i++) sids.push(sid + i);
  }
  const nameOfGlyph = (g: number): string | undefined => {
    const sid = sids[g];
    if (sid === undefined || sid === 0) return undefined;
    const s = strings[sid - 391];
    return sid < 391 ? CFF_NAMES[sid] : s && latin(b, s[0], Math.min(s[1], s[0] + 100));
  };
  const kind = b[encoding] & 127;
  let glyph = 1;
  for (let i = 0, n = b[encoding + 1]; i < n; i++) {
    const from = kind === 0 ? b[encoding + 2 + i] : b[encoding + 2 + i * 2];
    const more = kind === 0 ? 0 : b[encoding + 3 + i * 2];
    for (let k = 0; k <= more; k++) {
      const name = nameOfGlyph(glyph++);
      if (name !== undefined) out.set(from + k, name);
    }
  }
  return out;
}
/** CFF 里不用写出来的名字：开头 95 个是 ASCII 的顺序，后面只列常见的连字和标点 */
const CFF_NAMES: string[] = [".notdef"];
for (const w of (
  "space exclam quotedbl numbersign dollar percent ampersand quoteright parenleft parenright asterisk plus comma hyphen period slash zero one two three four five six seven eight nine colon semicolon less equal greater question at " +
  "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z bracketleft backslash bracketright asciicircum underscore quoteleft a b c d e f g h i j k l m n o p q r s t u v w x y z braceleft bar braceright asciitilde " +
  "exclamdown cent sterling fraction yen florin section currency quotesingle quotedblleft guillemotleft guilsinglleft guilsinglright fi fl endash dagger daggerdbl periodcentered paragraph bullet quotesinglbase quotedblbase quotedblright guillemotright " +
  "ellipsis perthousand questiondown grave acute circumflex tilde macron breve dotaccent dieresis ring cedilla hungarumlaut ogonek caron emdash AE ordfeminine Lslash Oslash OE ordmasculine ae dotlessi lslash oslash oe germandbls " +
  "onesuperior logicalnot mu trademark Eth onehalf plusminus Thorn onequarter divide brokenbar degree thorn threequarters twosuperior registered minus eth multiply threesuperior copyright " +
  "Aacute Acircumflex Adieresis Agrave Aring Atilde Ccedilla Eacute Ecircumflex Edieresis Egrave Iacute Icircumflex Idieresis Igrave Ntilde Oacute Ocircumflex Odieresis Ograve Otilde Scaron Uacute Ucircumflex Udieresis Ugrave Yacute Ydieresis Zcaron " +
  "aacute acircumflex adieresis agrave aring atilde ccedilla eacute ecircumflex edieresis egrave iacute icircumflex idieresis igrave ntilde oacute ocircumflex odieresis ograve otilde scaron uacute ucircumflex udieresis ugrave yacute ydieresis zcaron"
).split(" ")) CFF_NAMES.push(w);

interface Glyph {
  /** 认不出时没有 */
  text: string | undefined;
  /** 占多宽，以字号为 1 */
  width: number;
  space: boolean;
}

class Font {
  vertical = false;
  private unicode: CMap | undefined;
  private known = new Map<number, Glyph>();
  private widths = new Map<number, number>();
  private usual = 0.5;
  private composite = false;
  /** 字节怎么分成一个个字；`cid` 由编码算出编号 */
  private how = "";
  private codes: CMap | undefined;
  private collection = "";
  private embedded: Map<number, string> | undefined;
  private toGlyph: Uint8Array | undefined;
  private base: string | undefined;
  private names = new Map<number, string>();
  constructor(private pdf: Pdf, dict: Dict) {
    const to = pdf.get(dict.get("ToUnicode"));
    if (to instanceof Stream) this.unicode = this.map(to);
    if (nameOf(pdf.get(dict.get("Subtype"))) === "Type0") this.many(dict);
    else this.few(dict);
  }
  private map(s: Stream): CMap | undefined {
    try {
      return new CMap(this.pdf.data(s));
    } catch (e) {
      if (e instanceof Unreadable) throw e;
      return undefined;
    }
  }
  private file(d: Dict | undefined, key: string): Uint8Array | undefined {
    const s = this.pdf.get(d?.get(key));
    try {
      return s instanceof Stream ? this.pdf.data(s) : undefined;
    } catch (e) {
      if (e instanceof Unreadable) throw e;
      return undefined;
    }
  }
  /** 一个字两个字节或长短不一的 */
  private many(dict: Dict): void {
    const pdf = this.pdf;
    this.composite = true;
    this.usual = 1;
    const encoding = pdf.get(dict.get("Encoding"));
    if (encoding instanceof Stream) {
      this.codes = this.map(encoding);
      this.how = this.codes?.parent ?? nameOf(pdf.get(encoding.dict.get("UseCMap"))) ?? "";
      this.vertical = num(pdf.get(encoding.dict.get("WMode")), 0) === 1;
    } else this.how = nameOf(encoding) ?? "Identity-H";
    if (/-V$|^V$/.test(this.how)) this.vertical = true;
    const child = pdf.dict(pdf.array(dict.get("DescendantFonts"))[0]) ?? new Map();
    const info = pdf.get(pdf.dict(child.get("CIDSystemInfo"))?.get("Ordering"));
    this.collection = info instanceof Uint8Array ? latin(info) : "";
    this.usual = num(pdf.get(child.get("DW")), 1000) / 1000;
    const w = pdf.array(child.get("W"));
    for (let i = 0; i < w.length;) {
      const from = num(w[i], 0), second = w[i + 1];
      if (Array.isArray(second)) {
        second.forEach((x, k) => this.widths.set(from + k, num(pdf.get(x), 0) / 1000));
        i += 2;
      } else {
        const to = Math.min(num(second, 0), from + 65535);
        spend(Math.max(0, to - from));
        for (let c = from; c <= to; c++) this.widths.set(c, num(w[i + 2], 0) / 1000);
        i += 3;
      }
      if (this.widths.size > 100_000) throw new Damaged();
    }
    const program = this.unicode ? undefined : this.file(pdf.dict(child.get("FontDescriptor")), "FontFile2");
    if (program) {
      this.embedded = trueType(program);
      const map = pdf.get(child.get("CIDToGIDMap"));
      if (map instanceof Stream) this.toGlyph = pdf.data(map);
    }
  }
  /** 一个字一个字节的 */
  private few(dict: Dict): void {
    const pdf = this.pdf;
    const kind = nameOf(pdf.get(dict.get("Subtype")));
    const descriptor = pdf.dict(dict.get("FontDescriptor"));
    const encoding = pdf.get(dict.get("Encoding"));
    this.base = nameOf(encoding);
    // Type 3 的宽度用它自己的单位
    const scale = kind === "Type3" ? Math.abs(num(pdf.array(dict.get("FontMatrix"))[0], 0.001)) : 0.001;
    const first = num(pdf.get(dict.get("FirstChar")), 0);
    pdf.array(dict.get("Widths")).forEach((w, i) => i < 256 && this.widths.set(first + i, num(w, 0) * scale));
    this.usual = num(pdf.get(descriptor?.get("MissingWidth")), 500) * 0.001 || 0.5;
    const program = this.file(descriptor, "FontFile");
    const cff = this.file(descriptor, "FontFile3");
    if (encoding instanceof Map) this.base = nameOf(pdf.get(encoding.get("BaseEncoding")));
    if (this.base === undefined && program) {
      // Type 1 的编码写在开头没有加密的部分
      const text = latin(program, 0, Math.min(program.length, 20000)).split("eexec")[0];
      if (/\/Encoding\s+StandardEncoding/.test(text)) this.base = "StandardEncoding";
      for (const m of text.matchAll(/dup\s+(\d+)\s*\/([^\s/]+)\s+put/g)) this.names.set(Number(m[1]), m[2]);
    } else if (this.base === undefined && cff) {
      try {
        this.names = cffNames(cff);
      } catch {
        // 看不懂就当作不知道
      }
    }
    // 没有嵌进来、也没有写编码的，只有普通的西文字体能猜
    const name = nameOf(pdf.get(dict.get("BaseFont"))) ?? "";
    const symbolic = (num(pdf.get(descriptor?.get("Flags")), 0) & 4) !== 0 || /symbol|dingbat|wingding/i.test(name);
    const embedded = program || cff || descriptor?.has("FontFile2");
    if (this.base === undefined && this.names.size === 0 && kind !== "Type3" && !symbolic) {
      this.base = kind === "TrueType" ? "WinAnsiEncoding" : "StandardEncoding";
    }
    if (this.base === undefined && !embedded && /symbol/i.test(name)) this.names.set(183, "bullet");
    if (encoding instanceof Map) {
      let code = 0;
      for (const v of pdf.array(encoding.get("Differences"))) {
        if (typeof v === "number") code = v;
        else if (v instanceof Name) this.names.set(code++, v.name);
      }
    }
  }
  /** 依次给出每个字 */
  decode(b: Uint8Array, each: (g: Glyph) => void): void {
    for (let i = 0; i < b.length;) {
      let size = 1;
      if (this.composite) size = this.size(b, i);
      let code = 0;
      for (let k = 0; k < size; k++) code = code * 256 + (b[i + k] ?? 0);
      i += size;
      const key = size * 2 ** 32 + code;
      let g = this.known.get(key);
      if (!g) {
        g = this.glyph(code, size);
        this.known.set(key, g);
      }
      each(g);
    }
  }
  private size(b: Uint8Array, at: number): number {
    const spaces = this.codes?.spaces;
    if (spaces && spaces.length > 0) {
      for (let size = 1, code = 0; size <= 4; size++) {
        code = code * 256 + (b[at + size - 1] ?? 0);
        if (spaces.some((s) => s.size === size && code >= s.from && code <= s.to)) return size;
      }
      return spaces[0].size || 1;
    }
    if (this.how.startsWith("Identity") || this.how.includes("UCS2") || this.how === "") return 2;
    const c = b[at];
    if (this.how.includes("UTF16")) return (c & 0xfc) === 0xd8 ? 4 : 2;
    if (this.how.includes("UTF32")) return 4;
    if (c < 0x80 || c === 0xff) return 1;
    if (this.how.includes("RKSJ") && c >= 0xa0 && c < 0xe0) return 1;
    // GB 18030 的四个字节
    if (this.how.startsWith("GBK2K") && b[at + 1] >= 0x30 && b[at + 1] < 0x3a) return 4;
    return 2;
  }
  private glyph(code: number, size: number): Glyph {
    const said = this.unicode?.get(code);
    // 写明是空的：和旁边的字合成一个的，不算认不出
    let text = said === "" ? "" : typeof said === "string" ? usable(said) : undefined;
    let cid: number | undefined = code;
    if (!this.composite) {
      const name = this.names.get(code);
      // 名字认不出的不拿编码去猜
      text ??= usable(name === undefined ? simple(this.base, code) : glyphText(name));
    } else {
      let plain: string | undefined;
      if (this.how.startsWith("Uni")) {
        plain = size === 4 && !this.how.includes("UTF32") ? String.fromCharCode(Math.floor(code / 65536), code % 65536) : character(code);
      } else if (/^GB(K|K2K|Kp|pc)?-(EUC-)?[HV]$/.test(this.how) && size <= 2) plain = gbk(code);
      const mapped = this.codes?.get(code);
      if (typeof mapped === "number") cid = mapped;
      else if (this.codes && !this.how.startsWith("Identity")) cid = undefined;
      // 只有开头的符号会窄一些，汉字都用默认的宽度。GBK-EUC、GB-EUC 的西文是半个字宽的
      if (plain !== undefined) {
        const half = /^GBK?-EUC/.test(this.how) && size === 1;
        cid = this.collection !== "GB1" ? undefined : half ? (code === 32 ? 7716 : 813 + code - 32) : CID_START.indexOf(plain, 1);
      }
      else if (!this.how.startsWith("Identity") && typeof mapped !== "number") cid = undefined;
      if (plain === undefined && cid !== undefined && this.collection === "GB1") plain = gb1(cid);
      if (plain === undefined && cid !== undefined && this.embedded) {
        const g = this.toGlyph ? (this.toGlyph[cid * 2] << 8) | this.toGlyph[cid * 2 + 1] : cid;
        plain = this.embedded.get(g);
      }
      text ??= usable(plain);
    }
    let width = cid === undefined ? undefined : this.widths.get(cid);
    if (width === undefined) {
      width = this.usual;
      // 没有写宽度的标准字体，按字的大概宽窄
      if (this.widths.size === 0 && !this.composite && text) width = /^[ijl.,:;'|!ftI() ]$/.test(text) ? 0.28 : /^[A-Zmw]$/.test(text) ? 0.7 : 0.54;
    }
    return { text, width, space: code === 32 && size === 1 };
  }
}

// ---- 一页：每个字画在哪里 ----

type Matrix = [number, number, number, number, number, number];
const times = (a: Matrix, b: Matrix): Matrix => [
  a[0] * b[0] + a[1] * b[2], a[0] * b[1] + a[1] * b[3], a[2] * b[0] + a[3] * b[2], a[2] * b[1] + a[3] * b[3],
  a[4] * b[0] + a[5] * b[2] + b[4], a[4] * b[1] + a[5] * b[3] + b[5],
];

/** 一小段挨着的字。u 是沿着字的方向，v 是往上 */
interface Run {
  text: string;
  from: number;
  to: number;
  v: number;
  size: number;
}

interface State {
  ctm: Matrix;
  font: Font | undefined;
  size: number;
  char: number;
  word: number;
  scale: number;
  leading: number;
  rise: number;
  mode: number;
}

const CJK = /[\u2e80-\u9fff\uac00-\ud7ff\uf900-\ufaff\uff00-\uffef]/;

class PageReader {
  /** 方向（度）→ 那个方向的字 */
  groups = new Map<number, Run[]>();
  known = 0;
  unknown = 0;
  /** 写明没有文字的 */
  empty = 0;
  hidden = 0;
  images = 0;
  /** 最大的图片占了页面的多少 */
  covered = 0;
  drawn = 0;
  private last: Run | undefined;
  private lastAngle = 0;
  private fonts: Map<Dict, Font | undefined>;
  private area: number;
  constructor(private pdf: Pdf, private page: Page, private off: Set<Dict>, fonts: Map<Dict, Font | undefined>) {
    this.fonts = fonts;
    this.area = Math.abs((page.box[2] - page.box[0]) * (page.box[3] - page.box[1])) || 1;
  }
  read(): void {
    const contents = this.pdf.get(this.page.dict.get("Contents"));
    const parts = Array.isArray(contents) ? this.pdf.array(contents) : [contents];
    const all = parts.filter((p) => p instanceof Stream).map((p) => this.pdf.data(p));
    // 一条指令可能断在两条数据流中间，所以接起来
    let whole = all[0];
    if (all.length > 1) {
      const out = new Bytes(all.reduce((n, a) => n + a.length + 1, 0));
      for (const a of all) {
        out.room(a.length + 1);
        out.data.set(a, out.size);
        out.size += a.length;
        out.data[out.size++] = 10;
      }
      whole = out.done();
    }
    const start = (ctm: Matrix): State => ({ ctm, font: undefined, size: 0, char: 0, word: 0, scale: 1, leading: 0, rise: 0, mode: 0 });
    if (whole) this.run(whole, this.page.resources, start([1, 0, 0, 1, 0, 0]), 0);
    // 填好的表单、盖的章、批注上的字
    for (const v of this.pdf.array(this.page.dict.get("Annots"))) {
      const a = this.pdf.dict(v);
      // 2 是隐藏，32 是不显示
      if (!a || (num(this.pdf.get(a.get("F")), 0) & 34) !== 0 || nameOf(this.pdf.get(a.get("Subtype"))) === "Popup" || this.hides(a.get("OC"))) continue;
      let look = this.pdf.get(this.pdf.dict(a.get("AP"))?.get("N"));
      if (look instanceof Map) look = this.pdf.get(look.get(nameOf(this.pdf.get(a.get("AS"))) ?? ""));
      const rect = this.pdf.array(a.get("Rect")).map((x) => num(x, 0));
      if (!(look instanceof Stream) || rect.length < 4) continue;
      const box = this.pdf.array(look.dict.get("BBox")).map((x) => num(x, 0));
      const m = this.matrix(look.dict.get("Matrix"));
      const x = Math.min(rect[0], rect[2]), y = Math.min(rect[1], rect[3]);
      const corner = [(box[0] ?? 0) * m[0] + (box[1] ?? 0) * m[2] + m[4], (box[0] ?? 0) * m[1] + (box[1] ?? 0) * m[3] + m[5]];
      this.form(look, start([1, 0, 0, 1, x - corner[0], y - corner[1]]), 0);
    }
  }
  private matrix(v: Value): Matrix {
    const m = this.pdf.array(v).map((x) => num(x, 0));
    return m.length === 6 ? (m as Matrix) : [1, 0, 0, 1, 0, 0];
  }
  private hides(v: Value): boolean {
    const d = this.pdf.dict(v);
    if (!d) return false;
    if (this.off.has(d)) return true;
    const some = this.pdf.get(d.get("OCGs"));
    const all = Array.isArray(some) ? this.pdf.array(some) : [this.pdf.get(some)];
    return some !== undefined && all.length > 0 && all.every((x) => x instanceof Map && this.off.has(x));
  }
  private form(s: Stream, state: State, depth: number): void {
    if (depth > MAX_FORMS || this.hides(s.dict.get("OC"))) return;
    this.run(this.pdf.data(s, true), this.pdf.dict(s.dict.get("Resources")) ?? this.page.resources,
      { ...state, ctm: times(this.matrix(s.dict.get("Matrix")), state.ctm) }, depth + 1);
  }
  private run(b: Uint8Array, resources: Dict, state: State, depth: number): void {
    const pdf = this.pdf;
    const inside = (kind: string, name: Value) => pdf.get(pdf.dict(resources.get(kind))?.get(nameOf(name) ?? ""));
    spend(20 + b.length / 8);
    const x = new Lexer(b);
    const saved: State[] = [];
    let args: Value[] = [];
    let line: Matrix = [1, 0, 0, 1, 0, 0];
    let tm = line;
    /** 套着的标记：看不看得见，有没有另外写明的文字 */
    const marks: { hidden: boolean; said: string | undefined; used: boolean }[] = [];
    const n = (i: number) => num(args[i], 0);
    const move = (dx: number, dy: number) => (tm = line = times([1, 0, 0, 1, dx, dy], line));
    const advance = (d: number) => {
      tm = state.font?.vertical ? times([1, 0, 0, 1, 0, d], tm) : times([1, 0, 0, 1, d * state.scale, 0], tm);
    };
    const show = (s: Value) => {
      if (!(s instanceof Uint8Array) || !state.font) return;
      const font = state.font;
      const hidden = marks.some((m) => m.hidden);
      const said = marks.find((m) => m.said !== undefined);
      font.decode(s, (g) => {
        spend(3);
        const wide = font.vertical ? 1 : g.width;
        let text = g.text;
        if (said) {
          // 另外写明了文字的，整段只算一次，放在头一个字的位置
          text = said.used ? "" : said.said;
          said.used = true;
        }
        if (!hidden) this.put(text, wide, tm, state, font.vertical);
        const extra = state.char + (g.space ? state.word : 0);
        advance(font.vertical ? -(state.size + extra) : wide * state.size + extra);
      });
    };
    for (let v = x.next(); v !== undefined; v = x.next()) {
      if (!(v instanceof Word)) {
        if (args.length < 40) args.push(v);
        continue;
      }
      spend(2);
      switch (v.word) {
        case "q": if (saved.length < 500) saved.push({ ...state }); break;
        case "Q": state = saved.pop() ?? state; break;
        case "cm": state.ctm = times([n(0), n(1), n(2), n(3), n(4), n(5)], state.ctm); break;
        case "BT": tm = line = [1, 0, 0, 1, 0, 0]; break;
        case "Tf": {
          state.font = this.font(inside("Font", args[0]));
          state.size = n(1);
          break;
        }
        case "gs": {
          const f = pdf.array(pdf.dict(inside("ExtGState", args[0]))?.get("Font"));
          if (f.length === 2) {
            state.font = this.font(f[0]);
            state.size = num(f[1], 0);
          }
          break;
        }
        case "Tc": state.char = n(0); break;
        case "Tw": state.word = n(0); break;
        case "Tz": state.scale = n(0) / 100; break;
        case "TL": state.leading = n(0); break;
        case "Ts": state.rise = n(0); break;
        case "Tr": state.mode = n(0); break;
        case "Td": move(n(0), n(1)); break;
        case "TD": state.leading = -n(1); move(n(0), n(1)); break;
        case "Tm": tm = line = [n(0), n(1), n(2), n(3), n(4), n(5)]; break;
        case "T*": move(0, -state.leading); break;
        case "Tj": show(args[0]); break;
        case "'": move(0, -state.leading); show(args[0]); break;
        case "\"": state.word = n(0); state.char = n(1); move(0, -state.leading); show(args[2]); break;
        case "TJ":
          for (const one of Array.isArray(args[0]) ? args[0] : []) {
            if (typeof one === "number") advance((-one / 1000) * state.size);
            else show(one);
          }
          break;
        case "Do": {
          const o = inside("XObject", args[0]);
          if (!(o instanceof Stream) || marks.some((m) => m.hidden)) break;
          const kind = nameOf(pdf.get(o.dict.get("Subtype")));
          if (kind === "Form") this.form(o, state, depth);
          else if (kind === "Image" && !this.hides(o.dict.get("OC"))) this.image(state.ctm);
          break;
        }
        case "BI": this.image(state.ctm); this.inline(x); break;
        case "BMC": if (marks.length < 500) marks.push({ hidden: false, said: undefined, used: false }); break;
        case "BDC": {
          const p = args[1] instanceof Name ? inside("Properties", args[1]) : args[1];
          const d = pdf.dict(p);
          const said = pdf.get(d?.get("ActualText"));
          if (marks.length < 500) {
            marks.push({ hidden: nameOf(args[0]) === "OC" && this.hides(d), said: said instanceof Uint8Array ? usable(textString(said)) ?? "" : undefined, used: false });
          }
          break;
        }
        case "EMC": marks.pop(); break;
        case "f": case "F": case "f*": case "B": case "B*": case "S": case "s": case "b": case "b*": this.drawn++; break;
      }
      args = [];
    }
  }
  private font(v: Value): Font | undefined {
    const d = this.pdf.dict(v);
    if (!d) return undefined;
    if (!this.fonts.has(d)) this.fonts.set(d, new Font(this.pdf, d));
    return this.fonts.get(d);
  }
  private image(m: Matrix): void {
    this.images++;
    this.covered = Math.max(this.covered, Math.abs(m[0] * m[3] - m[1] * m[2]) / this.area);
  }
  /** 直接写在指令里的图片：跳到 EI */
  private inline(x: Lexer): void {
    for (let v = x.next(); v !== undefined && !isWord(v, "ID"); v = x.next()) spend(1);
    const b = x.b;
    for (let at = find(b, "EI", x.at); at >= 0; at = find(b, "EI", at + 2)) {
      spend(1);
      if (KIND[b[at - 1]] !== 1 || (at + 2 < b.length && KIND[b[at + 2]] !== 1)) continue;
      // 后面几个字节也得像指令，不然是图片里碰巧有的
      let ok = true;
      for (let i = at + 2; i < Math.min(at + 12, b.length); i++) if (b[i] > 126 || (b[i] < 32 && KIND[b[i]] !== 1)) ok = false;
      if (!ok) continue;
      x.at = at + 2;
      return;
    }
    x.at = x.end;
  }
  private put(text: string | undefined, width: number, tm: Matrix, state: State, vertical: boolean): void {
    if (text === "") {
      this.empty++;
      return;
    }
    const m = times(times([state.size * state.scale, 0, 0, state.size, 0, state.rise], tm), state.ctm);
    const size = Math.hypot(m[2], m[3]);
    if (!(size > 0.01 && size < 1e5) || !Number.isFinite(m[4] + m[5])) return;
    // 竖排的字往下走，等于转了 90 度的横排
    let dx = m[0], dy = m[1];
    if (vertical) [dx, dy] = [-m[2], -m[3]];
    const long = Math.hypot(dx, dy);
    if (!(long > 0)) return;
    const angle = Math.round((Math.atan2(dy, dx) * 180) / Math.PI);
    const cos = dx / long, sin = dy / long;
    const u = m[4] * cos + m[5] * sin, v = -m[4] * sin + m[5] * cos;
    if (text === undefined) {
      this.unknown++;
      text = UNKNOWN;
    } else if (text.trim() !== "") {
      this.known++;
      if (state.mode === 3 || state.mode === 7) this.hidden++;
    }
    const end = u + width * long;
    const last = this.last;
    if (last && this.lastAngle === angle && Math.abs(v - last.v) < size * 0.05 && Math.abs(size - last.size) < size * 0.05) {
      const gap = u - last.to;
      if (gap > -0.3 * size && gap < 0.05 * size) {
        last.text += text;
        last.to = Math.max(last.to, end);
        return;
      }
    }
    // 空格不单独成段，由间隔决定
    if (text.trim() === "") return;
    this.last = { text, from: u, to: end, v, size };
    this.lastAngle = angle;
    let group = this.groups.get(angle);
    if (!group) this.groups.set(angle, group = []);
    group.push(this.last);
  }
  /** 排成一行一行：先是正着的，再是别的方向的 */
  text(): string {
    const turn = (a: number) => (((a + this.page.rotate) % 360) + 360) % 360;
    return [...this.groups].sort((a, b) => turn(a[0]) - turn(b[0])).map(([, runs]) => arrange(runs)).filter((s) => s !== "").join("\n\n");
  }
}

/** PDF 的字符串：开头有标记的是 UTF-16 或 UTF-8，其余当作西文 */
function textString(b: Uint8Array): string {
  if (b[0] === 0xfe && b[1] === 0xff) return utf16(b.subarray(2));
  if (b[0] === 0xef && b[1] === 0xbb && b[2] === 0xbf) {
    try {
      return decodeURIComponent(latin(b, 3).replace(/[^A-Za-z0-9]/g, (c) => `%${c.charCodeAt(0).toString(16).padStart(2, "0")}`));
    } catch {
      return "";
    }
  }
  return [...b].map((c) => simple("WinAnsiEncoding", c) ?? "").join("");
}

// ---- 排版：从位置到一行一行的文字 ----

interface Row {
  /** 中间隔得远的各成一段 */
  parts: Run[];
  v: number;
  size: number;
}

function arrange(runs: Run[]): string {
  spend(runs.length * 10);
  runs.sort((a, b) => b.v - a.v || a.from - b.from);
  const rows: { runs: Run[]; v: number; size: number }[] = [];
  for (const r of runs) {
    const row = rows[rows.length - 1];
    if (row && row.v - r.v < 0.45 * Math.max(row.size, r.size)) {
      row.runs.push(r);
      if (r.size > row.size) {
        row.size = r.size;
        row.v = r.v;
      }
    } else rows.push({ runs: [r], v: r.v, size: r.size });
  }
  const lines: Row[] = rows.map(({ runs, v, size }) => {
    runs.sort((a, b) => a.from - b.from);
    const parts: Run[] = [];
    for (const r of runs) {
      const last = parts[parts.length - 1];
      // 描两遍当粗体的，只要一遍
      if (last && last.text.endsWith(r.text) && Math.abs(last.to - r.to) < 0.25 * r.size && r.from < last.to - 0.3 * (r.to - r.from)) continue;
      const gap = last ? r.from - last.to : 0;
      if (last && gap < r.size) {
        const wide = CJK.test(last.text.slice(-1)) || CJK.test(r.text[0]);
        const space = gap > (wide ? 0.5 : 0.15) * Math.min(r.size, last.size) && !/\s$/.test(last.text) && !/^\s/.test(r.text);
        last.text += (space ? " " : "") + r.text;
        last.to = Math.max(last.to, r.to);
        last.size = Math.max(last.size, r.size);
      } else parts.push({ ...r });
    }
    return { parts, v, size };
  });
  return write(columns(lines)).replace(/[ ]+$/gm, "").replace(/\n{3,}/g, "\n\n").trim();
}

function write(lines: (Row | undefined)[]): string {
  let out = "";
  let last: Row | undefined;
  for (const line of lines) {
    if (line === undefined) {
      out += "\n";
      last = undefined;
      continue;
    }
    if (last && last.v - line.v > 1.9 * Math.max(last.size, line.size)) out += "\n";
    out += line.parts.map((p) => p.text.replace(/\t/g, " ").trim()).join("\t") + "\n";
    last = line;
  }
  return out;
}

/** 分栏的一栏一栏读，表格的一行一行读：两边都是写满的长行才算分栏 */
function columns(lines: Row[], depth = 0): (Row | undefined)[] {
  const out: (Row | undefined)[] = [];
  for (let i = 0; i < lines.length;) {
    let from = -Infinity, to = Infinity, end = i;
    let left = 0, right = 0, best: { end: number; at: number } | undefined;
    // 从这一行往下，中间一直空着一条的
    for (; end < lines.length; end++) {
      spend(lines[end].parts.length);
      const gap = clear(lines[end], from, to);
      if (!gap) break;
      [from, to] = gap;
      if (to - from < 0.8 * lines[end].size) break;
      if (lines[end].parts[0].to <= from) left++;
      if (lines[end].parts[lines[end].parts.length - 1].from >= to) right++;
      if (left >= 5 && right >= 5 && Number.isFinite(from) && Number.isFinite(to)) best = { end: end + 1, at: (from + to) / 2 };
    }
    const split = best && depth < 4 ? apart(lines.slice(i, best.end), best.at) : undefined;
    if (best && split) {
      out.push(undefined, ...columns(split[0], depth + 1), undefined, ...columns(split[1], depth + 1), undefined);
      i = best.end;
    } else out.push(lines[i++]);
  }
  return out;
}

/** 这一行在 from～to 里空着的那一条；只有一边有字也算空着另一边 */
function clear(line: Row, from: number, to: number): [number, number] | undefined {
  let best: [number, number] | undefined;
  let before = -Infinity;
  for (let i = 0; i <= line.parts.length; i++) {
    const next = i < line.parts.length ? line.parts[i].from : Infinity;
    const a = Math.max(before, from), b = Math.min(next, to);
    // 还没有定下来时，先用两段中间的
    const inner = Number.isFinite(before) && Number.isFinite(next);
    if (b > a && (!best || (Number.isFinite(from) || Number.isFinite(to) ? b - a > best[1] - best[0] : inner))) best = [a, b];
    before = i < line.parts.length ? line.parts[i].to : before;
  }
  return best;
}

function apart(lines: Row[], at: number): [Row[], Row[]] | undefined {
  const side = (keep: (r: Run) => boolean) => lines.map((l) => ({ ...l, parts: l.parts.filter(keep) })).filter((l) => l.parts.length > 0);
  const both: [Row[], Row[]] = [side((r) => r.to <= at), side((r) => r.from >= at)];
  for (const rows of both) {
    const from = Math.min(...rows.map((l) => l.parts[0].from)), to = Math.max(...rows.map((l) => l.parts[l.parts.length - 1].to));
    const full = rows.filter((l) => l.parts.length === 1 && l.parts[0].to - l.parts[0].from > 0.7 * (to - from) && l.parts[0].to - l.parts[0].from > 12 * l.size);
    if (rows.length < 5 || full.length < rows.length * 0.5) return undefined;
  }
  return both;
}

// ---- 整份 ----

interface PageText {
  page: number;
  text: string;
  hidden: number;
  problem: string | null;
}

interface Reply {
  pages: PageText[];
  page_count: number;
  skipped: string[];
  problem: string | null;
}

const SCANNED = "没有文字层，多半是扫描的图片，读不出字";
const DRAWN = "没有文字层，字可能画成了图形，读不出";
const CODED = "字的编码认不出来，没有给出，免得是乱码";

function readFile(base64: string, first: number, last: number): Reply {
  const b = decodeBase64(base64);
  if (b.length === 0) throw new Unreadable("文件是空的");
  const start = find(b, "%PDF-", 0, Math.min(b.length, 1024));
  if (start < 0) {
    const head = [...b.subarray(0, 4)].join();
    const what = head === "80,75,3,4" ? "，可能是 Word、Excel 或压缩文件" : head === "208,207,17,224" ? "，可能是旧格式的 Office 文件" : "";
    throw new Unreadable(`不是 PDF 文件${what}`);
  }
  // 前面多了别的内容时，位置从 %PDF 算起
  const pdf = new Pdf(b.subarray(start));
  const pages = pdf.pages();
  if (pages.length === 0) throw new Unreadable("文件坏了，或没有传完整：找不到里面的页");
  if (first > pages.length) throw new Unreadable(`只有 ${pages.length} 页，没有第 ${first} 页`);
  // 默认不显示的图层不读，免得有人在里面藏话
  const off = new Set<Dict>();
  const root = pdf.dict(pdf.trailer.get("Root"));
  const layers = pdf.dict(pdf.dict(root?.get("OCProperties"))?.get("D"));
  for (const v of pdf.array(layers?.get("OFF"))) if (v instanceof Map) off.add(v);

  const out: PageText[] = [];
  const fonts = new Map<Dict, Font | undefined>();
  let size = 0, images = 0, unknown = 0;
  const recognized: number[] = [], unseen: number[] = [], pictures: number[] = [], partly: number[] = [], torn: number[] = [];
  for (let i = first; i <= Math.min(last, pages.length); i++) {
    const r = new PageReader(pdf, pages[i - 1], off, fonts);
    let problem: string | null = null;
    pdf.damaged = false;
    try {
      r.read();
    } catch (e) {
      if (!(e instanceof Damaged)) throw e;
      pdf.damaged = true;
    }
    let text = "";
    const all = r.known + r.unknown;
    if (r.unknown > all * MAX_UNKNOWN) problem = CODED;
    else if (all > 0) {
      text = r.text();
      if (r.unknown > 0) partly.push(i);
      unknown += r.unknown;
      if (r.hidden > r.known / 2) recognized.push(i);
      else if (r.hidden > 0) unseen.push(i);
      if (r.hidden <= r.known / 2 && r.covered > 0.5) pictures.push(i);
      if (pdf.damaged) torn.push(i);
    } else if (pdf.damaged) problem = "这一页的内容坏了，读不出";
    else if (r.empty > 0) problem = CODED;
    else if (r.images > 0) problem = SCANNED;
    else if (r.drawn > 20) problem = DRAWN;
    if (problem !== SCANNED) images += r.images;
    size += bytes(text);
    if (size > MAX_TEXT) throw new Unreadable("文字太多，一次交不出去；请分几次，每次只读一部分页");
    out.push({ page: i, text, hidden: problem === null ? r.hidden : 0, problem });
  }

  const skipped: string[] = [];
  const reasons = new Set(out.map((p) => p.problem));
  if (reasons.size === 1 && !reasons.has(null)) {
    const why = out[0].problem!;
    throw new Unreadable(why === SCANNED ? "整份都没有文字层，多半是扫描的图片，读不出字；可以用能看图片的应用交给模型看，或先用别的程序做文字识别（OCR）"
      : why === DRAWN ? "整份都没有文字层，字可能画成了图形，读不出" : why === CODED ? "字的编码认不出来，读出来会是乱码，所以没有给出" : "文件坏了，每一页都读不出");
  }
  for (const why of reasons) if (why !== null) skipped.push(`${which(out.filter((p) => p.problem === why).map((p) => p.page))}：${why}`);
  if (unknown > 0) skipped.push(`${which(partly)}有 ${unknown} 个字认不出来，写成了 ${UNKNOWN}`);
  if (torn.length > 0) skipped.push(`${which(torn)}的内容坏了一部分，可能不全`);
  if (recognized.length > 0) skipped.push(`${which(recognized)}的文字是看不见的文字层，多半是扫描后识别出来的，可能有错字`);
  if (unseen.length > 0) skipped.push(`${which(unseen)}有看不见的字，也读了，可能是有人藏在里面的`);
  if (pictures.length > 0) skipped.push(`${which(pictures)}有占了大半页的图片，图片里的字没有读`);
  if (images > 0) skipped.push(`${images} 张图片`);
  return { pages: out, page_count: pages.length, skipped, problem: null };
}

/** 第 1、3～5 页 */
function which(pages: number[]): string {
  const parts: string[] = [];
  for (let i = 0; i < pages.length;) {
    let k = i;
    while (pages[k + 1] === pages[k] + 1) k++;
    parts.push(k > i + 1 ? `${pages[i]}～${pages[k]}` : pages.slice(i, k + 1).join("、"));
    i = k + 1;
  }
  return `第 ${parts.length > 20 ? `${parts.slice(0, 20).join("、")} 等` : parts.join("、")} 页`;
}

/** 写成 JSON 后大约多少字节 */
function bytes(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    n += c < 0x80 ? (c < 32 || c === 34 || c === 92 ? 2 : 1) : c < 0x800 || (c >= 0xd800 && c < 0xe000) ? 2 : 3;
  }
  return n;
}

export default async function main(message: Message): Promise<Reply | undefined> {
  if (message.kind !== "request") return undefined;
  const { file, first, last } = message.args as { file: string; first?: number; last?: number };
  try {
    return readFile(file, first ?? 1, last ?? Infinity);
  } catch (e) {
    // 文件读不了不算这个应用出错，说清原因交回去
    if (e instanceof Unreadable) return { pages: [], page_count: 0, skipped: [], problem: e.message };
    if (e instanceof Damaged) return { pages: [], page_count: 0, skipped: [], problem: "文件坏了，或没有传完整" };
    throw e;
  }
}
