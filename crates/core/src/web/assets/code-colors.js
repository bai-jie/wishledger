// 代码的颜色：把 TypeScript、JavaScript、JSON 分成一个个词，说出哪一段是哪一类，由 dom.js 去画。
// 认的是原文，不是转义以后的；只给出位置，不碰文字。只认词，不懂语法：没写完、括号对不上、
// 分不清是正则还是除号的，从那里起都不上色。宁可没有颜色，不能把会执行的代码标成注释。

/** 全文太长、一行太长或一行里的词太多，就不上色。 */
const TEXT = 300_000;
const LINE = 4000;
const WORDS = 400;

const set = (s) => new Set(s.split(" "));
const KEYWORDS = set("abstract as async await break case catch class const continue debugger declare default delete do else enum export extends finally for function if implements import in infer instanceof interface is keyof let namespace new of private protected public readonly return satisfies static super switch this throw try type typeof var void while with yield");
/** 后面的斜杠是正则的开头。 */
const BEFORE_REGEX = set("case default delete do else extends in instanceof new return throw typeof void");
/** 有时是关键字，有时是变量名：后面的斜杠分不清。 */
const EITHER = set("await of yield");
const VALUES = set("true false null undefined NaN Infinity");
const TYPES = set("any bigint boolean never number object string symbol unknown");
const TEST = set("if while for with");
const PAIRS = { ")": "(", "]": "[", "}": "{" };

const SPACE = /\s+/y;
const BREAK = /[\n\r\u2028\u2029]/;
/** `\r` 和 `\u2028` 也算换行：后面的是会执行的代码，不是注释。 */
const LINE_COMMENT = /\/\/[^\n\r\u2028\u2029]*/y;
const WORD = /[#@]?[$_\p{ID_Start}][$\u200c\u200d\p{ID_Continue}]*/uy;
const NUMBER = /(?:0[xob][\da-f_]+|(?:\d[\d_]*(?:\.[\d_]*)?|\.\d[\d_]*)(?:e[+-]?\d[\d_]*)?)n?/iy;
/** 属性名后面的冒号，可能还有问号。 */
const COLON = /[ \t]{0,20}\??[ \t]{0,20}:/y;
const FLAGS = /[a-z]*/y;

/** 引号里的文字到哪里为止；没有结尾返回 -1。 */
function stringEnd(text, i) {
  const quote = text[i];
  for (i++; i < text.length; i++) {
    const c = text[i];
    if (c === quote) return i + 1;
    if (c === "\\") i += text.startsWith("\r\n", i + 1) ? 2 : 1;
    else if (c === "\n" || c === "\r") return -1;
  }
  return -1;
}

/** 模板里的一段文字，到反引号或 `${` 为止。 */
function templateEnd(text, i) {
  for (; i < text.length; i++) {
    const c = text[i];
    if (c === "`") return i + 1;
    if (c === "$" && text[i + 1] === "{") return i + 2;
    if (c === "\\") i++;
  }
  return -1;
}

function regexEnd(text, i) {
  let inside = false;
  for (i++; i < text.length && !BREAK.test(text[i]); i++) {
    const c = text[i];
    if (c === "\\") {
      i++;
      if (BREAK.test(text[i] ?? "\n")) return -1;
    } else if (c === "[") inside = true;
    else if (c === "]") inside = false;
    else if (c === "/" && !inside) {
      FLAGS.lastIndex = i + 1;
      return i + 1 + FLAGS.exec(text)[0].length;
    }
  }
  return -1;
}

/** 全文里的词：`[从哪里, 到哪里, 哪一类]`，按先后，不重叠。 */
function words(text) {
  const out = [];
  /** 还没有合上的括号：`{ is, from, test }`。`is` 是 `${` 的在模板里，`from` 是这个模板从第几个词开始；`test`：是 if、while 的条件 */
  const open = [];
  let at = 0;
  /** 前面的是一个值：后面的斜杠是除号。null：不懂语法就分不清，如 `}` 后面 */
  let value = false;
  /** 前一个、再前一个词；属性名写成 "x"，免得当成关键字 */
  let last = "";
  let before = "";
  /** 和前一个词之间换过行 */
  let broke = false;
  const match = (re, from = at) => {
    re.lastIndex = from;
    return re.exec(text)?.[0] ?? "";
  };
  const upTo = (end, kind) => {
    if (kind) out.push([at, end, kind]);
    at = end;
  };
  /** 从这里起认不准。写到一半的模板，前面的也不算 */
  const stop = () => {
    const t = open.find((o) => o.is === "${");
    if (t) out.length = t.from;
    return out;
  };
  const template = (from) => {
    const end = templateEnd(text, at + 1);
    if (end < 0) return false;
    upTo(end, "string");
    value = text[end - 1] === "`";
    if (!value) open.push({ is: "${", from });
    last = value ? "`" : "${";
    return true;
  };
  const isKey = (end) => ["", "{", ",", ";"].includes(last) && match(COLON, end) !== "";

  while (at < text.length) {
    const c = text[at];
    const next = text[at + 1];
    const space = match(SPACE);
    if (space) {
      broke ||= BREAK.test(space);
      at += space.length;
      continue;
    }
    if (c === "/" && next === "/") {
      upTo(at + match(LINE_COMMENT).length, "comment");
      continue;
    }
    if (c === "/" && next === "*") {
      const end = text.indexOf("*/", at + 2);
      if (end < 0) return stop();
      broke ||= BREAK.test(text.slice(at, end));
      upTo(end + 2, "comment");
      continue;
    }
    const was = last;
    const older = before;
    const newLine = broke;
    before = last;
    broke = false;

    const word = match(WORD);
    if (word) {
      const end = at + word.length;
      const name = was === "." || was === "?." || (word !== "default" && isKey(end));
      last = name ? "x" : word;
      value = !name && EITHER.has(word) ? null : name || !BEFORE_REGEX.has(word);
      upTo(end, name ? "name" : KEYWORDS.has(word) ? "keyword" : VALUES.has(word) ? "number"
        : TYPES.has(word) || /^\p{Lu}/u.test(word) ? "name" : undefined);
      continue;
    }
    const number = /[\d.]/.test(c) ? match(NUMBER) : "";
    if (number) {
      last = "0";
      value = true;
      upTo(at + number.length, "number");
      continue;
    }
    if (c === '"' || c === "'") {
      const end = stringEnd(text, at);
      if (end < 0) return stop();
      const name = isKey(end);
      last = c;
      value = true;
      upTo(end, name ? "name" : "string");
      continue;
    }
    if (c === "`") {
      if (!template(out.length)) return stop();
      continue;
    }
    if (c === "/") {
      // 换行以后的除号：前一行要是到此为止（如只写了类型），它就是正则的开头。`>` 可能是类型的结尾
      if (value === null || (value && newLine) || was === ">") return stop();
      const end = value ? at + 1 : regexEnd(text, at);
      if (end < 0) return stop();
      last = "/";
      upTo(end, value ? undefined : "string");
      value = !value;
      continue;
    }
    if ("([{".includes(c)) {
      open.push({ is: c, test: TEST.has(was) || (was === "await" && older === "for") });
      value = false;
    } else if (")]}".includes(c)) {
      const o = open.at(-1);
      if (c === "}" && o?.is === "${") {
        // 先不去掉：接下去没写完时，要知道模板从哪里开始
        if (templateEnd(text, at + 1) < 0) return stop();
        open.pop();
        template(o.from);
        continue;
      }
      if (o?.is !== PAIRS[c]) return stop();
      open.pop();
      value = c === "}" ? null : !o.test;
    } else if ((c === "+" || c === "-") && next === c) {
      // 接在值后面，还是值；写在前面，还不是。换了行的是下一个值的
      value &&= newLine ? false : value;
      last = c;
      at += 2;
      continue;
    } else if (c === "=" && next === ">") {
      last = "=>";
      value = false;
      at += 2;
      continue;
    } else if (c === "?" && next === "." && !/\d/.test(text[at + 2] ?? "")) {
      last = "?.";
      value = false;
      at += 2;
      continue;
    } else if (text.startsWith("...", at)) {
      last = "...";
      value = false;
      at += 3;
      continue;
    } else if ("+-*%=<>!&|^~?:;,.".includes(c)) {
      // 接在值后面的 `!` 是 TypeScript 的“一定有值”，后面的斜杠仍是除号
      value = c === "!" && !newLine && value;
    } else return stop();
    last = c;
    at++;
  }
  return open.some((o) => o.is === "${") ? stop() : out;
}

/** 每一行（按 `\n` 分）里要上色的：`[从第几个字, 到第几个字, 哪一类]`。太长的什么也没有。 */
export function colors(text) {
  const lines = [];
  if (text.length > TEXT) return lines;
  const all = words(text);
  let from = 0;
  let w = 0;
  for (let n = 0; from <= text.length && w < all.length; n++) {
    const nl = text.indexOf("\n", from);
    const end = nl < 0 ? text.length : nl;
    const here = [];
    for (; w < all.length && all[w][0] < end; w++) {
      const [a, b, kind] = all[w];
      here.push([Math.max(a, from) - from, Math.min(b, end) - from, kind]);
      // 跨行的，下一行接着
      if (b > end) break;
    }
    if (end - from <= LINE && here.length <= WORDS) lines[n] = here;
    from = end + 1;
  }
  return lines;
}

/**
 * 两个版本的改动里每一行的颜色。只看改动认不出一行在不在注释、模板里面，所以要两个版本的全文：
 * `sources(文件名)` 给 `[旧的, 新的]`；没有、或和全文对不上的行不上色。清单的每一行自己就认得准，不用全文。
 */
export function diffColors(diff, sources) {
  const lines = diff.split("\n");
  const out = [];
  let sides;
  /** 这一段还剩几行旧的、新的，接下来是第几行 */
  let left = [0, 0];
  let at = [0, 0];
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    if (left[0] <= 0 && left[1] <= 0) {
      const hunk = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(l);
      if (hunk) {
        at = [hunk[1] - 1, hunk[3] - 1];
        left = [Number(hunk[2] ?? 1), Number(hunk[4] ?? 1)];
      } else if (l.startsWith("--- ") && lines[i + 1]?.startsWith("+++ ")) {
        const name = l.slice(4);
        sides = name === "清单" ? "json" : sources(name)?.map((text) => ({ lines: text.split("\n"), colors: colors(text) }));
        i++;
      }
      continue;
    }
    if (l.startsWith("\\")) continue;
    const [old, now] = [!l.startsWith("+"), !l.startsWith("-")];
    const n = now ? 1 : 0;
    const text = l.slice(1);
    const here = sides === "json" ? colors(text)[0] : sides?.[n].lines[at[n]] === text ? sides[n].colors[at[n]] : undefined;
    out[i] = here?.map(([a, b, kind]) => [a + 1, b + 1, kind]);
    if (old) { at[0]++; left[0]--; }
    if (now) { at[1]++; left[1]--; }
  }
  return out;
}
