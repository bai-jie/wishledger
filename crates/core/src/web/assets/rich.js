// 模型的回答里的排版：标题、粗体、列表、代码块、引用、表格。只建元素、只放文本节点（见 dom.js），
// 没有链接和图片：地址照字写出来。写到一半的也画得出来，没有结尾的代码块算到最后。

import { colors } from "/code-colors.js";
import { append, colored, h } from "/dom.js";

/** 再长的一行不找里面的记号，照原样写。 */
const LONG = 4000;
/** 表格最多几列。 */
const COLUMNS = 20;

/** 一行里的：代码、粗体、斜体；链接和图片写成“字（地址）”。 */
function inline(s) {
  if (s.length > LONG) return [s];
  const out = [];
  let last = 0;
  for (const m of s.matchAll(/(`+)([^`]|[^`].*?[^`])\1(?!`)|\*\*(?=\S)(.+?\S|\S)\*\*|(?<![\w*])\*(?=[^\s*])([^*]*[^\s*])\*(?![\w*])|!?\[([^\]]*)\]\(([^()\s]*)\)/g)) {
    const [all, , code, strong, soft, says, where] = m;
    out.push(s.slice(last, m.index));
    if (code !== undefined) out.push(h("code", {}, code));
    else if (strong !== undefined) out.push(h("strong", {}, inline(strong)));
    else if (soft !== undefined) out.push(h("em", {}, soft));
    else out.push(says && says !== where ? `${says}（${where}）` : where);
    last = m.index + all.length;
  }
  out.push(s.slice(last));
  return out;
}

/** 最后一行的粗体还没写完：先当作写完了，免得星号一闪一闪。 */
function closed(s) {
  if ((s.match(/\*\*/g) ?? []).length % 2 === 0) return s;
  return /\*\*\s*$/.test(s) ? s.replace(/\*\*\s*$/, "") : `${s.trimEnd()}**`;
}

const cells = (l) => l.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
const ITEM = /^(\s*)([-*+•]|\d{1,3}[.)、])\s+(.*)$/;
const RULE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const FENCE = /^\s*(`{3,}|~{3,})\s*([\w+#.-]*)[^`]*$/;
/** 上色的几种语言。 */
const CODE = /^(ts|typescript|js|javascript|mjs|json)$/i;
const SPLIT = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;

/** `live`：还在写。`table(列名, 行)` 画表格。 */
export function rich(text, { live = false, table }) {
  const lines = text.replace(/\r/g, "").replaceAll("\t", "    ").split("\n");
  if (live) {
    const i = lines.length - 1;
    // 代码里的星号不动
    if (lines.filter((l) => FENCE.test(l)).length % 2 === 0) lines[i] = closed(lines[i]);
  }
  const out = [];
  let words = [];
  let list = null;
  const flush = () => {
    if (words.length > 0) out.push(h("p", {}, words.map((l, i) => [i > 0 && h("br"), inline(l)])));
    words = [];
    list = null;
  };
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    const fence = FENCE.exec(l);
    const item = !RULE.test(l) && ITEM.exec(l);
    if (fence) {
      flush();
      const end = lines.findIndex((x, n) => n > i && x.trim().startsWith(fence[1]) && /^[`~]+$/.test(x.trim()));
      const code = lines.slice(i + 1, end < 0 ? undefined : end);
      out.push(h("div", { class: "ui-code" }, fence[2] && h("small", {}, fence[2]), h("pre", { tabindex: "0" }, codeText(code, CODE.test(fence[2])))));
      i = end < 0 ? lines.length : end;
    } else if (l.trim() === "") {
      const kept = list;
      flush();
      // 列表的几条之间常空一行，还是同一个列表
      list = kept && ITEM.test(lines[i + 1] ?? "") ? kept : null;
    } else if (RULE.test(l)) {
      flush();
      out.push(h("hr"));
    } else if (/^\s{0,3}#{1,6}\s/.test(l)) {
      flush();
      out.push(h("p", { class: "head" }, inline(l.replace(/^\s*#+\s+/, "").replace(/\s+#+\s*$/, ""))));
    } else if (item) {
      const kept = list;
      flush();
      list = kept ?? h("ul", {});
      if (!kept) out.push(list);
      list.append(h("li", { class: `d${Math.min(3, Math.floor(item[1].length / 2))}` },
        h("i", {}, /\d/.test(item[2]) ? item[2] : "•"), h("span", {}, inline(item[3]))));
    } else if (list && /^\s{2,}/.test(l)) {
      append(list.lastChild.lastChild, [h("br"), inline(l.trim())]);
    } else if (/^\s{0,3}>/.test(l)) {
      const kept = !list && words.length === 0 && out.at(-1)?.nodeName === "BLOCKQUOTE" && /^\s{0,3}>/.test(lines[i - 1] ?? "") ? out.at(-1) : null;
      flush();
      const box = kept ?? h("blockquote", {});
      if (!kept) out.push(box);
      box.append(h("p", {}, inline(l.replace(/^\s*>\s?/, ""))));
    } else if (l.includes("|") && SPLIT.test(lines[i + 1] ?? "") && lines[i + 1].includes("-") && cells(l).length <= COLUMNS && cells(l).length === cells(lines[i + 1]).length) {
      flush();
      const columns = cells(l);
      const rows = [];
      for (i += 2; i < lines.length && lines[i].includes("|"); i++) {
        const r = cells(lines[i]);
        rows.push(columns.map((_, n) => r[n] ?? ""));
      }
      i--;
      out.push(table(columns.map(plain), rows.map((r) => r.map(plain))));
    } else {
      if (list) flush();
      words.push(l);
    }
  }
  flush();
  return out;
}

/** 一行一个文本节点：换行交给 `h` 会写成看得见的“\\n”。 */
function codeText(lines, color) {
  const marks = color ? colors(lines.join("\n")) : [];
  return lines.map((l, i) => [i > 0 && h("br"), colored(l, marks[i])]);
}
const plain = (s) => s.replace(/\*\*|`/g, "");
