// 应用界面里的部件：把描述（crates/core/src/ui/view.rs）变成元素。种类固定，应用只能选。
//
// 重画时先照描述做一棵新的，再和旧的逐个对上（morph）：对得上的留旧元素，只改不同的地方，
// 所以焦点、滚动位置、填了一半的都不丢。处理函数因此不能引用自己建的元素，要用 event.currentTarget。

import { canvases } from "/canvas.js";
import { chats } from "/chat.js";
import { size } from "/contents.js";
import { copy, dismissable, escape, feel, fill, h, message, sink, u } from "/dom.js";
import { SVG, appIcon, hue, icon, tile } from "/icons.js";
import { frame, pictures, viewer } from "/pictures.js";
import { drawQr } from "/qr.js";
import { carry, slide } from "/touch.js";

/** 列表先显示几条。 */
const FIRST = 50;
/** 下面还有别的时，长的列表先显示几条，免得把下面的推得太远。 */
const BRIEF_LIST = 8;
/** 单选项不多、都短时，摊开成一排。 */
const CHIPS = 6;
const CHIP_TEXT = 26;
/** 数最多有这么多种时，才给加减按钮。 */
const STEPS = 100;
/** 要读的文字有这么长，才带“复制”。 */
const COPIED = 30;
/** 带图标的选项更好认，再多几个也摊开。 */
const PICTURED = 24;
/** 快速输入里，第一项之外最多再带几样。 */
const EXTRAS = 3;
/** 能搜索的列表，一共有这么多条才显示搜索框。 */
const SEARCH = 8;
/** 用键盘、按钮连着挪几下，停多久才交给应用。 */
const SETTLED = 700;
/** 核心只看搜索的字的前面这么多。 */
const WORDS = 100;
/** 环形图最多分几块，其余并成“其他”。 */
const SLICES = 6;
const SLICE_COLORS = ["orange", "blue", "purple", "teal", "pink", "amber", "green"];

const short = (s, n) => ([...s].length > n ? `${[...s].slice(0, n - 1).join("")}…` : s);
const number = (n) => n.toLocaleString("zh-CN", { maximumFractionDigits: 6 });
/** 数和后面的单位连在一起，不在“31”和“日”之间断开。 */
const tied = (s) => s.replace(/(\d) (?=\p{Script=Han})/gu, "$1\u00a0");
/** 列表右边的字短到该放在一行里：日期、金额。汉字算两格。 */
const brief = (s = "") => [...s].reduce((n, c) => n + (c > "\u2e7f" ? 2 : 1), 0) <= 20;
/** 只占一行的地方，换行写成空格。 */
const oneLine = (s) => s.replace(/\s*\n\s*/g, " ");
const pad = (n) => String(n).padStart(2, "0");
/** 用户不想要动态效果。 */
export const calm = () => matchMedia("(prefers-reduced-motion: reduce)").matches || document.documentElement.dataset.effects === "off";

// ---------- 元素和重画 ----------

/** 元素 → { on 处理函数, key 是哪个部件, same 内容相同就不用重画, spot 焦点的名字, place 防双击用, start 放进页面后做 } */
const notes = new WeakMap();
const noteOf = (e) => notes.get(e) ?? {};
export const note = (e, more) => {
  notes.set(e, { ...notes.get(e), ...more });
  return e;
};
const forward = (event) => noteOf(event.currentTarget).on?.[event.type]?.(event);

/** 和 `h` 一样，但处理函数可以在重画时换掉。 */
export function el(tag, props = {}, ...children) {
  const plain = {};
  const on = {};
  for (const [k, v] of Object.entries(props ?? {})) {
    if (typeof v === "function") on[k.slice(2)] = v;
    else plain[k] = v;
  }
  const e = h(tag, plain, children);
  if (Object.keys(on).length > 0) listen(e, on);
  return e;
}
function listen(e, on) {
  note(e, { on });
  for (const type of Object.keys(on)) e.addEventListener(type, forward);
}

const alike = (a, b) => a.nodeName === b.nodeName && (a.nodeType !== 1
  || (noteOf(a).key === noteOf(b).key && a.classList[0] === b.classList[0] && a.type === b.type));

/** 让 `old` 变得和 `now` 一样，尽量留着旧的元素。 */
function morph(old, now) {
  if (old.nodeType !== 1) {
    if (old.data !== now.data) old.data = now.data;
    return;
  }
  const [was, is] = [noteOf(old), noteOf(now)];
  if (is.same !== undefined && is.same === was.same) return;
  if (is.same !== undefined) {
    // 图：整个换掉，不重放出现时的动画
    old.replaceWith(note(now, { calm: true }));
    return;
  }
  notes.set(old, { ...is, seen: was.seen });
  if (is.on) listen(old, is.on);
  for (const { name } of [...old.attributes]) {
    if (!now.hasAttribute(name) && name !== "open" && name !== "style") old.removeAttribute(name);
  }
  for (const { name, value } of now.attributes) {
    if (name !== "open" && name !== "style" && old.getAttribute(name) !== value) old.setAttribute(name, value);
  }
  // 不能用 style 属性（CSP），经 CSSOM 可以
  if (old.style.cssText !== now.style.cssText) old.style.cssText = now.style.cssText;
  // 画布里面的由它自己管
  if (is.canvas) return;
  const changed = is.pulse && old.textContent !== now.textContent;
  morphChildren(old, now);
  if (changed && !calm()) old.animate([{ opacity: 0.2, transform: "translateY(5px)" }, { opacity: 1, transform: "none" }], { duration: 260, easing: "ease-out" });
  if (now.matches("input, select, textarea")) {
    if (old.checked !== now.checked) old.checked = now.checked;
    if (old.value !== now.value) old.value = now.value;
  }
}

export function morphChildren(old, now) {
  const rest = [...old.childNodes];
  const pairs = [...now.childNodes].map((n) => {
    const i = rest.findIndex((o) => alike(o, n));
    return [n, i < 0 ? null : rest.splice(i, 1)[0]];
  });
  // 先去掉不要的，留下的就不用挪；挪动会丢焦点
  rest.forEach((o) => o.remove());
  let at = old.firstChild;
  for (const [n, o] of pairs) {
    if (!o) {
      if (n.nodeType === 1 && n.matches(".ui-item")) n.classList.add("fresh");
      at ? at.before(n) : Element.prototype.append.call(old, n);
    } else {
      if (o === at) at = at.nextSibling;
      else at.before(o);
      morph(o, n);
    }
  }
}

const inputs = "button, input, select, textarea, summary, [tabindex]";
const find = (root, key) => [...root.querySelectorAll(inputs)].find((e) => noteOf(e).spot === key);

// ---------- 小的部分 ----------

export const svg = (tag, props, ...children) => {
  const e = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(props)) if (v !== undefined) e.setAttribute(k, v);
  for (const c of children.filter(Boolean)) e.append(typeof c === "string" ? document.createTextNode(escape(c)) : c);
  return e;
};
const styled = (e, props) => {
  for (const [k, v] of Object.entries(props)) e.style.setProperty(k, v);
  return e;
};
const glyph = (name, color) => name && tile({ icon: name, color }, "small");

const progress = (value, label) => value !== undefined && h("div", {
  class: "ui-progress", role: "progressbar", "aria-label": label, "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": String(Math.round(value * 100)),
}, styled(h("i"), { transform: `scaleX(${value})` }));

/** 金额的小数部分写小一点。 */
function figure(value) {
  const [, whole, part, unit] = /^([^]*\d)(\.\d+)(\D*)$/.exec(value) ?? [];
  return whole ? [whole, h("small", {}, part), unit] : value;
}

/** 不带说明的小图。首页的卡片也用。 */
export function mini({ kind, values }) {
  if (kind === "days") {
    return h("div", { class: "ui-cells", "aria-hidden": "true" }, values.map((v) => styled(h("i"), { "--p": `${Math.round(v * 100)}%` })));
  }
  const [low, high] = [Math.min(...values), Math.max(...values)];
  const at = values.map((v, i) => `${values.length > 1 ? (i / (values.length - 1)) * 100 : 50},${27 - ((v - low) / (high - low || 1)) * 24}`);
  return svg("svg", { class: "ui-mini", viewBox: "0 0 100 30", preserveAspectRatio: "none", "aria-hidden": "true" },
    svg("polygon", { class: "under", points: `0,30 ${at.join(" ")} 100,30` }),
    svg("polyline", { points: at.join(" "), pathLength: 1 }));
}

const text = (s, style) => h("div", { class: `ui-text ${style ?? ""}`, role: style === "title" ? "heading" : undefined, "aria-level": style === "title" ? "3" : undefined },
  s.split("\n").map((l) => h("p", {}, l)));

/** 要读的长文，和要抄到别处的一小段，可以复制。只复制这一段，和看到的一样；应用不知道，也不能读写剪贴板。 */
const passage = (s, style) => {
  const words = text(s, style);
  if (style === "article" && [...s].length < COPIED) return words;
  return h("div", { class: `ui-passage ${style}` }, words, el("button", { type: "button", class: "ui-press", onclick: (e) => {
    const b = e.currentTarget;
    // 面板盖着页面底部的提示，所以写在按钮上
    copy(s.split("\n").map(escape).join("\n"), b.previousElementSibling, (t) => {
      const says = b.firstElementChild;
      fill(says, t);
      setTimeout(() => fill(says, "复制"), 3000);
    });
  } }, h("span", { role: "status" }, "复制")));
};

/** 二维码。里面写的能展开看：扫了会照着做，不能只听应用怎么说。 */
const qr = ({ text: inside, label, note: more, code }) => note(h("figure", { class: "ui-qr" },
  note(drawQr(code, label), { same: inside }),
  h("figcaption", {}, h("strong", {}, label), more && h("span", {}, more)),
  h("details", {}, h("summary", {}, "看里面写了什么"), text(inside))), { key: `qr ${label}` });

export const table = (columns, rows) => h("div", { class: "ui-table", tabindex: "0", role: "region", "aria-label": "表格" }, h("table", {},
  h("thead", {}, h("tr", {}, columns.map((c) => h("th", { scope: "col" }, c)))),
  h("tbody", {}, rows.map((r) => h("tr", {}, r.map((c) => h("td", { class: /^[-+−]?[¥$€]?[\d,. ]+ ?(%|\p{Script=Han}{0,2})$/u.test(c) ? "number" : undefined }, c)))))));

// ---------- 图 ----------

/** 刻度：1、2、5 乘以 10 的几次方。 */
function ticks(low, high) {
  const span = high - low || 1;
  if (!Number.isFinite(span)) return [low, high];
  const raw = span / 3;
  const power = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 5, 10].map((x) => x * power).find((x) => x >= raw) ?? raw;
  const out = [];
  for (let i = Math.floor(low / step); i <= Math.ceil(high / step) && out.length < 12; i++) out.push(i * step);
  return out;
}

/** 没有内容时：图标、第一句、其余的话。占大块还是小小一行，由 `roomy` 定。 */
export function blank(words, picture) {
  const [, first, rest] = words.match(/^(.*?(?:[。！？!?\n]|[，：](?=点)|$))([^]*)$/);
  return h("div", { class: "ui-empty" }, h("span", { class: "tile" }, picture),
    h("p", {}, h("strong", {}, first.trim().replace(/[。，：]$/, "")), rest.trim() && h("span", {}, rest.trim())));
}

/** 这一页除了数字和日期就只有一处空着的：画大些，最常做的事也放到这里，不再悬浮。返回放在哪里。 */
function roomy(page) {
  const all = page.querySelectorAll(".ui-empty");
  if (all.length !== 1 || all[0].closest(".ui-card, .ui-chart") || page.querySelector(".ui-list, .ui-schedule, .ui-table, .ui-form, .ui-chart, .ui-timer, .ui-image, .ui-album, .ui-canvas")) return null;
  all[0].classList.add("large");
  return all[0];
}

/** 选项写成一样的样子：只有字的没有图标。 */
const choice = (o) => (typeof o === "string" ? { label: o } : o);
/** 放进快速输入里也说得清的：不用解释，不填也行。 */
const brisk = (f) => ["text", "date", "time", "select"].includes(f.kind) && !f.hint && (!f.required || !!f.value);

/** 这一条里能搜到的字。 */
const wordsOf = (i) => [i.title, i.subtitle, i.value, i.value_note, i.category, ...(i.tags ?? []).map((t) => t.text), ...(i.children ?? []).flatMap((c) => [c.label, c.text])]
  .filter(Boolean).join("\n").toLowerCase();
const listed = (v) => (v.type === "list" ? v.items : [...(v.children ?? []), ...(v.tabs ?? []).flatMap((t) => t.children)].flatMap(listed));
/** 只留下 `fits` 的条目。合计对不上了，不显示；空了的一组去掉；收起的打开。 */
function sift(v, fits) {
  if (v.type === "list") {
    const items = v.items.filter(fits);
    // 只看得到一部分，不能换先后
    return items.length > 0 ? { ...v, items, note: undefined, reorder: undefined } : null;
  }
  if (v.type === "tabs") return { ...v, tabs: v.tabs.map((t) => ({ ...t, children: t.children.map((c) => sift(c, fits)).filter(Boolean) })) };
  if (!v.children || listed(v).length === 0) return v;
  const children = v.children.map((c) => sift(c, fits)).filter(Boolean);
  return children.some((c) => listed(c).length > 0) ? { ...v, children, collapsed: undefined } : null;
}

/** 从 `v` 到那张表单，中间的每一层；没有就是 undefined。`is`：看它的操作认是不是。 */
function wayTo(v, is) {
  if (v.type === "form") return is(v.action) ? [v] : undefined;
  for (const x of [...(v.children ?? []), ...(v.tabs ?? []), ...(v.items ?? []), ...(v.days ?? []), ...(v.entries ?? []), ...(v.detail ?? [])]) {
    const rest = wayTo(x, is);
    if (rest) return [v, ...rest];
  }
  return undefined;
}

/** 里面有没有自己能按类别筛的。 */
const hasFinder = (v) => [...(v.children ?? []), ...(v.tabs ?? []).flatMap((t) => t.children)].some((c) => c.search || hasFinder(c));

const valuesOf = (p) => [p.value].flat();
let gradients = 0;

function chart(v) {
  const e = v.kind === "share" ? share(v) : plot(v);
  return note(e, { same: JSON.stringify(v) });
}

function shell(v, readout, picture, columns, rows) {
  return h("figure", { class: `ui-chart ${v.kind}` }, h("figcaption", {}, v.title),
    v.points.length === 0 ? blank("还没有数据", appIcon("chart")) : [readout, picture,
      h("details", {}, h("summary", {}, "看数字"), table(columns, rows))]);
}

/** 各占多少：一圈细环，旁边写清楚。 */
function share(v) {
  const all = v.points.map((p) => ({ label: p.label, value: valuesOf(p)[0] })).filter((p) => p.value > 0);
  all.sort((a, b) => b.value - a.value);
  const shown = all.length > SLICES ? all.slice(0, SLICES - 1) : all;
  const others = all.slice(shown.length).reduce((n, p) => n + p.value, 0);
  if (others > 0) shown.push({ label: "其他", value: others, color: "gray" });
  const total = shown.reduce((n, p) => n + p.value, 0);
  let from = 0;
  const ring = svg("svg", { viewBox: "0 0 120 120", "aria-hidden": "true" });
  const legend = shown.map((p, i) => {
    const part = p.value / total;
    const color = hue(p.color ?? SLICE_COLORS[i % SLICE_COLORS.length]);
    const gap = shown.length > 1 ? Math.min(0.012, part / 3) : 0;
    ring.append(svg("circle", {
      class: `slice ${color}`, cx: 60, cy: 60, r: 50, pathLength: 1, transform: "rotate(-90 60 60)",
      "stroke-dasharray": `${part - gap} 1`, "stroke-dashoffset": -from,
    }));
    from += part;
    return h("li", { class: color }, h("i"), h("span", {}, p.label), h("b", {}, number(p.value)), h("small", {}, `${Math.round(part * 100)}%`));
  });
  return shell(v, null, h("div", { class: "ui-share" }, total > 0 && ring, h("ul", {}, legend)),
    ["", "数值"], v.points.map((p) => [p.label, number(valuesOf(p)[0])]));
}

/** 柱状图、折线图、高低图。每个点都能指着看，数字另有一张表。 */
function plot(v) {
  const { kind, points, band } = v;
  const names = v.series ?? [];
  const groups = Math.max(1, names.length);
  const box = h("div", { class: "ui-plot" });
  const say = (p) => (names.length > 0 ? `${p.label}：${names.map((n, i) => `${n} ${number(valuesOf(p)[i])}`).join("，")}` : `${p.label}：${number(valuesOf(p)[0])}`);
  // 按时间排的，最要紧的多半是最后一个
  const still = points.length > 0 ? say(points.at(-1)) : "";
  const read = h("p", { class: "ui-readout" }, still);
  const legend = names.length > 1 && kind !== "range" && h("ul", { class: "ui-legend" }, names.map((n, i) => h("li", { class: `s${i}` }, h("i"), n)));
  const draw = (width, first) => {
    const numbers = [...points.flatMap(valuesOf), ...(band ?? [])];
    const grounded = kind === "bar" ? [0] : [];
    let marks = ticks(Math.min(...numbers, ...grounded), Math.max(...numbers, ...grounded));
    if (marks.length < 2) marks = [marks[0], marks[0] + 1];
    const [low, high] = [marks[0], marks.at(-1)];
    const says = marks.map((t) => new Intl.NumberFormat("zh-CN", { notation: "compact", maximumSignificantDigits: 4 }).format(t));
    const right = Math.min(80, Math.max(...says.map((n) => n.length)) * 7 + 8);
    const [height, bottom, head] = [168, 144, 8];
    const room = width - right;
    const slot = room / points.length;
    const x = (i) => slot * (i + 0.5);
    const y = (n) => bottom - ((n - low) / (high - low || 1)) * (bottom - head);
    const root = svg("svg", { class: first ? "first" : "", viewBox: `0 0 ${width} ${height}`, width, height, role: "img", "aria-label": `${escape(v.title)}，共 ${points.length} 项` });
    marks.forEach((t, i) => root.append(
      svg("line", { x1: 0, x2: room, y1: y(t), y2: y(t), class: "grid" }),
      svg("text", { x: width, y: y(t) + 4, "text-anchor": "end" }, says[i])));
    if (band) root.append(svg("rect", { class: band[0] === band[1] ? "band at" : "band", x: 0, width: room, y: y(band[1]), height: Math.max(1, y(band[0]) - y(band[1])) }));
    if (kind === "line") {
      const path = (g) => points.map((p, i) => `${x(i)},${y(valuesOf(p)[g])}`).join(" ");
      const id = `ui-fade-${++gradients}`;
      root.append(svg("defs", {}, svg("linearGradient", { id, x1: 0, x2: 0, y1: 0, y2: 1 }, svg("stop", { offset: 0, class: "from" }), svg("stop", { offset: 1, class: "to" }))));
      root.append(svg("polygon", { class: "under", fill: `url(#${id})`, points: `${x(0)},${bottom} ${path(0)} ${x(points.length - 1)},${bottom}` }));
      for (let g = groups - 1; g >= 0; g--) root.append(svg("polyline", { class: `stroke s${g}`, points: path(g), pathLength: g === 0 ? 1 : undefined }));
    }
    const fit = Math.max(1, Math.ceil(points.length / Math.max(1, Math.floor(room / 58))));
    const thick = Math.max(1, Math.min(kind === "range" ? 9 : 26, (slot * 0.62) / (kind === "bar" ? groups : 1)));
    points.forEach((p, i) => {
      const n = valuesOf(p);
      const group = svg("g", { class: i === points.length - 1 ? "point last" : "point" });
      if (kind === "bar") {
        n.forEach((one, g) => {
          const size = Math.abs(y(0) - y(one));
          group.append(svg("path", { class: `mark s${g}`, d: column(x(i) - (thick * groups) / 2 + thick * g, Math.max(1, thick - (groups > 1 ? 1.5 : 0)), y(0), y(one), Math.min(5, thick / 2, size)) }));
        });
      } else if (kind === "range") {
        group.append(svg("rect", { class: "mark", x: x(i) - thick / 2, width: thick, y: y(n[1]) - thick / 2, height: y(n[0]) - y(n[1]) + thick, rx: thick / 2 }));
      } else {
        const last = i === points.length - 1;
        group.append(svg("circle", { class: last ? "mark dot" : "mark dot far", cx: x(i), cy: y(n[0]), r: 4 }));
      }
      const area = svg("rect", { class: "area", x: slot * i, y: 0, width: slot, height: bottom });
      const on = (yes) => () => {
        group.classList.toggle("on", yes);
        fill(read, yes ? say(p) : still);
      };
      area.addEventListener("pointerenter", on(true));
      area.addEventListener("pointerleave", on(false));
      root.append(group, area);
      if ((points.length - 1 - i) % fit === 0) root.append(svg("text", { x: x(i), y: 162, "text-anchor": "middle" }, short(p.label, Math.max(3, Math.floor((slot * fit) / 12)))));
    });
    box.replaceChildren(root);
  };
  // 放进页面才知道多宽
  note(box, { start: (first) => {
    let last = 0;
    new ResizeObserver(([e]) => {
      const width = Math.floor(e.contentRect.width);
      if (width === last || width < 80) return;
      draw(width, first && last === 0);
      last = width;
    }).observe(box);
  } });
  return shell(v, h("div", { class: "ui-read" }, read, legend), box, ["", ...(names.length > 0 ? names : ["数值"])], points.map((p) => [p.label, ...valuesOf(p).map(number)]));
}

/** 从基线长出来的柱子，只有末端是圆角。 */
function column(x, w, from, to, r) {
  const d = to < from ? 1 : -1;
  return `M${x},${from} V${to + d * r} Q${x},${to} ${x + r},${to} H${x + w - r} Q${x + w},${to} ${x + w},${to + d * r} V${from} Z`;
}

// ---------- 自己走动的时间 ----------

/** 圆环一圈多长：半径 104。 */
const ROUND = 2 * Math.PI * 104;
const clock = (ms) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  const [d, hour, m] = [Math.floor(s / 86400), Math.floor(s / 3600) % 24, Math.floor(s / 60) % 60];
  const rest = `${pad(m)}:${pad(s % 60)}`;
  if (d > 0) return `${d} 天 ${pad(hour)}:${rest}`;
  return hour > 0 ? `${hour}:${rest}` : rest;
};

function timer(v) {
  const ring = v.from !== undefined && v.to !== undefined;
  const e = h("div", { class: ring ? "ui-timer ring" : "ui-timer", role: "timer" },
    ring && svg("svg", { viewBox: "0 0 220 220", "aria-hidden": "true" },
      svg("circle", { class: "track", cx: 110, cy: 110, r: 104 }),
      svg("circle", { class: "run", cx: 110, cy: 110, r: 104, transform: "rotate(-90 110 110)", "stroke-dasharray": ROUND })),
    h("div", {}, h("strong", {}, ""), v.label && h("span", {}, v.label)));
  return note(e, { same: JSON.stringify(v), timer: v });
}

function tick(e) {
  const { timer: v, now: line } = noteOf(e);
  if (line) {
    e.hidden = line() === null;
    e.style.setProperty("--from", line() ?? "0");
  }
  if (!v) return;
  const now = v.paused_at ?? Date.now();
  const over = v.to !== undefined && now >= v.to;
  // 倒计时往上取整，开始时看到的是整数
  const says = v.to !== undefined ? clock(v.to - now + 999) : clock(now - v.from);
  const big = e.querySelector("strong");
  const text = over && v.done ? v.done : over ? "00:00" : says;
  if (big.textContent !== escape(text)) fill(big, text);
  e.classList.toggle("over", over);
  e.classList.toggle("words", over && !!v.done);
  e.classList.toggle("paused", v.paused_at !== undefined);
  const run = e.querySelector(".run");
  if (run) run.style.strokeDashoffset = `${ROUND * Math.min(1, Math.max(0, (now - v.from) / (v.to - v.from)))}`;
}

let ticking;
/** 页面上有会走的时间就每秒更新，没有了就停。 */
function keepTicking() {
  if (ticking) return;
  ticking = setInterval(() => {
    const all = document.querySelectorAll(".ui-timer, .ui-schedule .now");
    if (all.length === 0) {
      clearInterval(ticking);
      ticking = undefined;
    }
    all.forEach(tick);
  }, 1000);
}

// ---------- 日历 ----------

/** 自己就占一大块的部件。 */
const BLOCKS = ["stat", "card", "grid", "tabs", "list", "table", "chart", "calendar", "schedule", "timer", "image", "qr", "canvas", "chat"];
const WEEK = ["一", "二", "三", "四", "五", "六", "日"];
const dateOf = (s) => new Date(`${s}T12:00:00`);
const nameOf = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const later = (d, n) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + n, 12);
/** 离今天近的说“今天”，不写日期。 */
const near = (s) => {
  const d = dateOf(s);
  const word = ["昨天", "今天", "明天", "后天"][Math.round((d - dateOf(nameOf(new Date()))) / 86400000) + 1];
  return word ?? `${d.getMonth() + 1} 月 ${d.getDate()} 日`;
};
const monday = (d) => later(d, -((d.getDay() + 6) % 7));

// ---------- 一块界面 ----------

/**
 * 应用的框：上面写明是应用提供的，部件、悬浮按钮和弹出的内容都在框里面。
 * `act(action, values, label, key, { files, from })` 做一次操作，没有就是只看；`files` 是当场选的文件，`from` 是对话、画布引起的；`enabled()` 现在能不能操作；
 * `look(字, 不等)` 在写了 search_all 的地方搜的字变了，没有就不能搜；这一份 `info` 是搜什么画的在 `info.search`；
 * `still` 只是小样，不会动；`photo(from, place)` 在手机上拍一张、从相册选一张，见 phone.js；`chat` 问和停止正在写的回答，见 chat.js；`onsheet(放结果的地方)`：面板弹出了，关上时是 null；`picture` 向核心取一张图，`stale` 图已经换了一批，见 pictures.js；`busy` 正在做的，键是部件的名字。`info` 是命令 `app_view` 的结果。
 */
export function board({ act, enabled = () => !!act, busy = new Map(), picture, stale, code, look, photo, chat, still, marked, onsheet = () => {} }) {
  const pics = pictures(picture, stale);
  const drawn = canvases({ code, act, enabled, busy, calm, pictures: pics });
  const drafts = new Map();
  /** 表单里当场选的文件：哪个表单 → 字段名 → 文件。只在这里，点了提交才读 */
  const given = new Map();
  /** 刚选的没有收，为什么：哪一栏 → 一句话 */
  const refused = new Map();
  /** 照片 → 小图的地址 */
  const thumbs = new Map();
  /** 相机、相册开着 */
  let snapping = false;
  /** 正要露出来的那张表单，和它外面的每一层 */
  let seeking = new Set();
  const opened = new Set();
  const tabs = new Map();
  const folds = new Map();
  /** 在哪一处搜什么、只看哪一类 */
  const finds = new Map();
  /** 哪一条滑开着，露出多宽 */
  let slid = null;
  /** 用户排的先后：哪个列表 → { order 全部的 key, id 挪动的, action, label, sent 交给应用了 }。应用画出新的以前先照它画 */
  const orders = new Map();
  /** 正拿着一条，先不重画 */
  let carrying = false;
  /** 点开了哪一条的“往上移、往下移” */
  let nudging = null;
  /** 在能搜全部的 column 里，那里的词由外面管 */
  let around = false;
  /** 弹出了哪一个；画的时候找到它，内容放在 `sheet` */
  let up = null;
  let sheet = null;
  /** 能弹出的每一个 → 画它里面的 */
  const lifts = new Map();
  let sheetForms = new Set();
  let inSheet = false;
  let floating = null;
  /** 悬浮的按钮：缩成只有图标、往左挪了多少、完全让开 */
  let pose = { small: false, left: 0, away: false };
  /** 正在往下看：只留图标。和“为了让开才缩成图标”分开记，不然让开过一次就再也不带字了 */
  let down = false;
  let scrolledTo = null;
  let settling = 0;
  /** 正在画的部件在哪些列表的哪一条里 */
  let within = [];
  let info = null;
  let first = true;

  const body = h("div", { class: "app-ui-body" });
  const over = h("div", { class: "app-ui-over" });
  /** 弹出的面板，每次弹出是新的一个；`told` 里放结果，见 view.js */
  let dialog = null;
  const told = h("div", { class: "ui-sheet-told" });
  const spoken = h("p", { class: "vh", role: "status" });
  const root = h("section", { class: "app-ui", tabindex: "-1" },
    h("p", { class: "app-ui-note guard" }, "以下内容由这个应用提供"), body, over, spoken);
  slide(body, (e) => e.closest(".ui-item.slides"), (row, width) => {
    slid = width > 0 ? { key: noteOf(row).slide, width } : null;
    again();
  });
  const settled = carry(body, (e) => {
    if (slid || e.closest("input, textarea, select, .ui-check, .ui-more, .ui-swipe, .ui-nudge")) return null;
    const row = e.closest(".ui-item.moves");
    return row && !row.closest("[inert]") ? row : null;
  }, () => {
    carrying = true;
    feel("hold");
  }, (row, to) => {
    carrying = false;
    if (to === undefined) return again();
    feel("pick");
    noteOf(row).move(to);
  });
  // 有一条滑开着时，点别处只是合上
  root.addEventListener("click", (e) => {
    if (!slid || e.target.closest(".ui-swipe")) return;
    e.stopPropagation();
    e.preventDefault();
    slid = null;
    again();
  }, true);

  // 名字里带上在哪一条，同样的部件不会认错
  const keyOf = (a) => JSON.stringify([a.name, a.data ?? null]);
  const local = (...what) => JSON.stringify([within, ...what]);
  const place = (e, at, action, label, danger = false) =>
    note(e, { place: { items: JSON.stringify(within), name: action.name, label, at, danger } });
  const off = (key) => !act || !enabled() || busy.has(key);
  const talk = chats({ api: chat, act, off, busy, again: () => again(), root, keyOf, place });
  /** 正在画的下面还有没有别的；列表用来决定先显示几条。 */
  let above = false;
  const each = (views, at) => {
    const outer = above;
    // 下面只剩一两个按钮、一句话的不算
    const last = views.findLastIndex((v) => !["button", "popup", "text", "notice"].includes(v.type));
    try {
      return views.map((v, i) => {
        above = outer || i < last;
        return one(v, `${at}.${i}`);
      });
    } finally {
      above = outer;
    }
  };
  const inside = (key, f) => {
    const outer = within;
    within = [...outer, key];
    try {
      return f();
    } finally {
      within = outer;
    }
  };

  function one(v, at) {
    const e = widget(v, at);
    if (marked?.(v)) e.classList.add("fresh-part");
    const { key } = noteOf(e);
    return note(e, { key: key ?? v.type });
  }

  /** 整页只有一两句短话和一两个按钮：没有内容，或等着开始。和空着的列表一样画成一大块，不是顶上小小一行。 */
  function bare(v) {
    const kids = v.type === "column" && !v.search && !v.search_all ? v.children : [];
    const says = kids.filter((c) => c.type === "text" && c.style !== "article");
    const rest = kids.filter((c) => !says.includes(c));
    const words = says.map((c) => c.text).join("\n");
    if (![1, 2].includes(says.length) || words.length > 160 || ![1, 2].includes(rest.length) || rest.some((c) => !["button", "popup"].includes(c.type) || c.style === "danger")) return null;
    const e = blank(words, appIcon(info.icon));
    e.append(...each(rest, "0"));
    return note(h("div", { class: "ui-column" }, e), { key: "column" });
  }

  function widget(v, at) {
    switch (v.type) {
      case "column": return v.search || v.search_all ? finder(v, at) : h("div", { class: "ui-column" }, each(v.children, at));
      case "row": return h("div", { class: "ui-row" }, each(v.children, at));
      case "grid": return v.children.length > 0 && v.children.every((c) => c.type === "image") ? album(v) : h("div", { class: v.children.every((c) => ["stat", "button", "popup", "text", "checkbox"].includes(c.type)) ? "ui-grid" : "ui-grid wide" }, each(v.children, at));
      case "card": return card(v, at);
      case "tabs": return pages(v, at);
      case "text": return ["article", "copy"].includes(v.style) ? passage(v.text, v.style) : text(v.text, v.style);
      case "stat": return stat(v);
      case "list": return items(v, at);
      case "notice": return h("div", { class: "ui-notice", role: "note" }, icon("help"), h("p", {}, v.label && h("strong", {}, u(v.label)), h("span", {}, v.text)));
      case "button": return press(v, at);
      case "popup": return popup(v, at);
      case "checkbox": return checkbox(v, at);
      case "form": return form(v, at);
      case "table": return note(table(v.columns, v.rows), { same: JSON.stringify(v) });
      case "chart": return chart(v);
      case "calendar": return calendar(v, at);
      case "schedule": return schedule(v, at);
      case "canvas": return note(h("div", { class: "ui-canvas", role: "group", tabindex: "0", "aria-label": v.label }), { key: `canvas ${v.name}`, canvas: v });
      case "timer": return timer(v);
      case "chat": return talk.draw(v, at);
      case "image": return image(v);
      case "qr": return qr(v);
      default: return h("p", { class: "error-text" }, "不认识的部件，请刷新页面");
    }
  }

  // ---------- 搜索 ----------

  /** 放得下的都在这里：直接筛，不运行应用。写了 search_all 的由应用找，这里只管问和说找到几条。 */
  function finder(v, at) {
    const key = local("search", at);
    const all = listed(v);
    const far = v.search_all;
    const now = finds.get(key) ?? { words: "", kind: "" };
    const set = (more) => finds.set(key, { ...now, ...finds.get(key), ...more });
    const kinds = new Map(all.filter((i) => i.category).map((i) => [i.category, i]));
    const kind = kinds.has(now.kind) ? now.kind : "";
    const words = now.words.toLowerCase().split(/\s+/).filter(Boolean);
    const inner = () => {
      const outer = around;
      around ||= far;
      try {
        return each(found ? v.children.map((c) => sift(c, fits)).filter(Boolean) : v.children, at);
      } finally {
        around = outer;
      }
    };
    const found = (words.length > 0 && !far) || kind;
    const fits = (i) => (!kind || i.category === kind) && (far || words.every((w) => wordsOf(i).includes(w)));
    if ((far && !look) || (around && kinds.size < 2) || (all.length < SEARCH && !now.words && !kind)) return h("div", { class: "ui-column" }, inner());
    // 应用画的是不是正在搜的这些
    const asked = [...now.words.split(/\s+/).filter(Boolean).join(" ")].slice(0, WORDS).join("");
    const waits = far && asked.trim() !== (info.search ?? "").trim();
    const typed = (e) => { set({ words: e.currentTarget.value }); if (far) look(e.currentTarget.value, !e.currentTarget.value); again(); };
    const picks = kinds.size > 1 && !(far && hasFinder(v));
    const pill_ = (name, i) => note(el("button", { type: "button", "aria-pressed": String(kind === name), onclick: () => { set({ kind: name }); again(); } }, i && glyph(i.icon, i.color), name || "全部"), { spot: `${key}/${name}`, key: name });
    const clear = () => {
      finds.delete(key);
      if (far) look("", true);
      again();
      find(root, key)?.focus();
    };
    return h("div", { class: "ui-column" }, note(h("div", { class: "ui-find", role: "search" },
      !around && h("label", {}, icon("search"), note(el("input", {
        type: "search", name: "ui-search", "aria-label": "搜索", placeholder: "搜索", autocomplete: "off", enterkeyhint: "search", value: now.words,
        // 拼音还没选好字时先不筛
        oninput: (e) => { if (e.isComposing) set({ words: e.currentTarget.value }); else typed(e); },
        oncompositionend: typed,
      }), { spot: key }), now.words && el("button", { type: "button", class: "ui-more", "aria-label": "清空搜索", onclick: clear }, icon("close"))),
      picks && h("div", { class: "ui-pills", role: "group", "aria-label": "只看哪一类" }, pill_(""), [...kinds].map(([name, i]) => pill_(name, i))),
      h("p", { class: "ui-found", role: "status" }, waits ? "正在找…" : (found || words.length > 0) && (all.some(fits) ? `找到 ${all.filter(fits).length} 条` : "没有找到"))), { key }),
    inner());
  }

  // ---------- 图片 ----------

  /** 同一张就留着原来的位置，不重新取。 */
  const pic = (v, how) => note(frame(v, how), { key: v.path, same: JSON.stringify([v.path, v.alt, how]) });
  /** 点了看大的；`all` 是能前后翻的几张。 */
  const view = (v, all, spot, content, cls = "") => note(el("button", {
    type: "button", class: `ui-look ${cls}`, "aria-label": `看大图：${v.alt}`, "aria-haspopup": "dialog",
    onclick: () => viewer(root, info.name ?? "", all, Math.max(0, all.indexOf(v)), pics.settle),
  }, content), { spot });

  function image(v) {
    return note(h("figure", { class: "ui-image" }, view(v, [v], local("image", v.path), pic(v, { large: true })), v.caption && h("figcaption", {}, v.caption)), { key: `i${v.path}` });
  }

  /** 相册：一样大的方格。 */
  function album({ children: all }) {
    return h("div", { class: "ui-album" }, all.map((v) => note(h("figure", {}, view(v, all, local("album", v.path), pic(v, {})), v.caption && h("figcaption", {}, v.caption)), { key: v.path })));
  }

  const pill = (t) => h("span", { class: `ui-tag ${t.tone ?? ""}` }, t.text);

  function stat(v) {
    const main = v.style === "main";
    return h("div", { class: `ui-stat ${main ? "main" : ""}` }, h("span", { class: "name" }, !main && glyph(v.icon, info.color), v.label),
      h("div", { class: "figure" }, note(h("strong", {}, figure(v.value)), { pulse: true }), v.tag && pill(v.tag)),
      v.note && h("span", { class: "more" }, v.note),
      v.mini?.values.length > 1 && mini(v.mini), progress(v.progress, v.label));
  }

  function card(v, at) {
    const title = v.title && h("span", { class: "ui-title", role: v.collapsed === undefined ? "heading" : undefined, "aria-level": v.collapsed === undefined ? "3" : undefined }, glyph(v.icon, info.color), v.title);
    if (v.collapsed === undefined) return h("div", { class: "ui-card" }, title, each(v.children, at));
    const key = local("card", v.title);
    if (seeking.has(v)) folds.set(key, true);
    const shown = folds.get(key) ?? !v.collapsed;
    return note(h("div", { class: "ui-card folds" },
      note(el("button", { type: "button", class: "ui-fold", "aria-expanded": String(shown), onclick: () => { folds.set(key, !shown); again(); } }, title, icon("next")), { spot: key }),
      shown && each(v.children, at)), { key });
  }

  /** 前后翻的一排：上一个、现在是哪个、下一个。到头了的按钮还在，焦点不会丢。 */
  function turner(key, says, now, count, go) {
    const by = (step, name, picture) => {
      const end = now + step < 0 || now + step >= count;
      return note(el("button", { type: "button", class: "ui-more", "aria-label": name, "aria-disabled": String(end), onclick: () => !end && go(now + step) }, icon(picture)), { spot: `${key}${step}` });
    };
    return h("div", { class: "ui-turn" }, count > 1 && by(-1, "前一个", "back"), h("strong", { class: "ui-title", "aria-live": "polite" }, says), count > 1 && by(1, "后一个", "next"));
  }

  function pages(v, at) {
    const key = local("tabs", v.tabs.map((t) => t.label));
    const sought = v.tabs.find((t) => seeking.has(t));
    if (sought) tabs.set(key, sought.label);
    const now = Math.max(0, v.tabs.findIndex((t) => t.label === (tabs.get(key) ?? v.start)));
    if (v.style === "pages") {
      const { label, children } = v.tabs[now];
      return note(h("div", { class: "ui-tabs" }, turner(key, label, now, v.tabs.length, (i) => { tabs.set(key, v.tabs[i].label); again(); }),
        note(h("div", { class: "ui-column", role: "group", "aria-label": label }, each(children, `${at}/${now}`)), { key: label })), { key });
    }
    const go = (i, focus) => {
      tabs.set(key, v.tabs[i].label);
      again();
      if (focus) find(root, `${key}${i}`)?.focus();
    };
    const move = (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (step) go((now + step + v.tabs.length) % v.tabs.length, true);
    };
    return note(h("div", { class: "ui-tabs" },
      el("div", { class: "ui-pills", role: "tablist", onkeydown: move }, v.tabs.map((t, i) =>
        note(el("button", { type: "button", role: "tab", "aria-selected": String(i === now), tabindex: i === now ? "0" : "-1", onclick: () => go(i) }, t.label), { spot: `${key}${i}`, key: t.label }))),
      note(h("div", { class: "ui-column", role: "tabpanel", "aria-label": v.tabs[now].label }, each(v.tabs[now].children, `${at}/${now}`)), { key: v.tabs[now].label })), { key });
  }

  /** 按钮里的图标和字；最常做的事悬浮着，没有图标就是加号。 */
  const face = (v) => [v.icon ? appIcon(v.icon) : v.style === "main" && icon("plus"), h("span", {}, v.label)];

  function press(v, at) {
    const key = `b${keyOf(v.action)}`;
    const e = note(place(el("button", { type: "button", class: `ui-press ${v.style ?? ""}`, disabled: off(key), onclick: () => act(v.action, {}, v.label, key) }, face(v)),
      at, v.action, v.label, v.style === "danger"), { spot: key, key: `${key}${v.label}` });
    return floats(v, e);
  }

  function popup(v, at) {
    const key = local("popup", v.label);
    lift(v, key, v.label, () => each(v.children, at));
    const e = note(el("button", { type: "button", class: `ui-press ${v.style ?? ""}`, "aria-haspopup": "dialog", onclick: () => open(key) }, face(v)), { spot: key, key });
    return floats(v, e);
  }

  /** 最常做的事挪到右下角悬浮着，不留在原来的地方。 */
  function floats(v, e) {
    if (v.style !== "main") return e;
    // 只留图标时字的宽度是 0，WebKit 就当作没有字
    e.setAttribute("aria-label", escape(v.label));
    floating = e;
    return h("span", { hidden: true });
  }

  /** 画到了能弹出的一个：正弹出着就画里面的，不然等点了再画。`of` 是描述里的哪一样。 */
  function lift(of, key, title, content) {
    if (lifts.has(key)) return;
    if (seeking.has(of)) up = key;
    const here = [within, above, around];
    const draw = () => {
      const outer = [within, above, around];
      [within, above, around] = here;
      inSheet = true;
      sheet = { title, content: content() };
      inSheet = false;
      [within, above, around] = outer;
    };
    lifts.set(key, draw);
    if (up === key) draw();
  }

  /** 一条的右边。 */
  function aside({ value, value_note }, pulse = false) {
    return h("span", { class: brief(value) && brief(value_note) ? "v short" : "v" }, value && note(h("b", {}, tied(value)), { pulse }), value_note && h("small", {}, tied(value_note)));
  }

  /** 一条前面的缩略图或图标。这一条自己点了有别的事时，缩略图不另外点。`all`：列表里能前后翻的。 */
  function mark(i, all) {
    if (!i.image) return i.icon && tile({ icon: i.icon, color: i.color ?? info.color });
    const v = all?.find((x) => x.path === i.image) ?? { path: i.image, alt: i.title };
    const small = pic(v, { says: false });
    return !all || i.action || i.detail?.length > 0 ? h("span", { class: "ui-look small" }, small) : view(v, all, local("image"), small, "small");
  }

  /** 对一条常做的操作：弹出的内容里和滑开后各有一个。做了就收起来。 */
  function handy(q, at, slides) {
    const key = `b${keyOf(q.action)}`;
    return note(place(el("button", {
      type: "button", class: slides ? q.style ?? "" : `ui-press ${q.style ?? ""}`, tabindex: slides ? "-1" : undefined, disabled: off(key),
      onclick: () => {
        act(q.action, {}, q.label, key);
        slid = null;
        if (!slides) close();
        again();
      },
    }, q.icon && appIcon(q.icon), h("span", {}, q.label)), at, q.action, q.label, q.style === "danger"), { spot: slides ? `s${key}` : key, key });
  }

  // ---------- 换先后 ----------

  const orderKey = (v, at) => `o${local("order", at, keyOf(v.reorder))}`;
  /** 照用户刚排的；应用那边的条目变了就不照了。 */
  function arranged(v, key) {
    const want = orders.get(key)?.order;
    if (want?.length !== v.items.length) return v.items;
    const known = new Map(v.items.map((i) => [i.key, i]));
    const all = want.map((k) => known.get(k));
    return all.every(Boolean) ? all : v.items;
  }

  /** 把第 `from` 条挪到第 `to` 条的地方。`soon`：可能还要接着挪，等一下再交给应用。 */
  function move(v, key, all, from, to, soon) {
    if (to < 0 || to >= all.length || !act || !enabled()) return again();
    const order = all.map((i) => i.key);
    order.splice(to, 0, ...order.splice(from, 1));
    const i = all[from];
    const name = short(i.title ?? i.children?.find((c) => c.label)?.label ?? "这一条", 20);
    clearTimeout(orders.get(key)?.timer);
    const mine = { order, id: i.key, action: v.reorder, label: `挪动：${name}` };
    orders.set(key, mine);
    again();
    fill(spoken, `${name}，现在是第 ${to + 1} 个，共 ${all.length} 个`);
    if (soon) mine.timer = setTimeout(() => send(key), SETTLED);
    else send(key);
  }
  function send(key) {
    const o = orders.get(key);
    if (!o || o.sent) return;
    clearTimeout(o.timer);
    if (busy.has(key)) {
      o.timer = setTimeout(() => send(key), 200);
      return;
    }
    o.sent = true;
    act(o.action, { key: o.id, order: o.order.join("\n") }, o.label, key);
  }

  /** 一条的把手：拖它，或用方向键、点开后的两个按钮挪。手机上看不见，读屏找得到。 */
  function grip(i, n, count, shift) {
    const spot = local("grip");
    const name = i.title ?? "这一条";
    const go = (to, from) => {
      if (to < 0 || to >= count) return;
      shift(to, true);
      // 元素挪了地方会丢焦点
      find(root, from)?.focus();
    };
    const by = (step, says, picture) => {
      const mine = `${spot}${step}`;
      const stop = n + step < 0 || n + step >= count;
      return note(place(el("button", { type: "button", class: "ui-more", "aria-label": says, "aria-disabled": String(stop), onclick: () => go(n + step, mine) }, icon(picture)), says, { name: spot }, says), { spot: mine });
    };
    return {
      handle: note(place(el("button", {
        type: "button", class: "ui-grip", "aria-label": `挪动“${name}”`, title: "拖着换先后，也可以用上下方向键", "aria-expanded": String(nudging === spot),
        onclick: () => { nudging = nudging === spot ? null : spot; again(); },
        onkeydown: (e) => {
          const step = { ArrowUp: -1, ArrowDown: 1 }[e.key];
          if (!step) return;
          e.preventDefault();
          go(n + step, spot);
        },
      }, icon("grip")), "", { name: spot }, "挪动"), { spot }),
      nudge: nudging === spot && h("div", { class: "ui-nudge", role: "group", "aria-label": `挪动“${name}”` }, by(-1, "往上移", "up"), by(1, "往下移", "down")),
    };
  }

  function row(i, at, all, hold) {
    const says = [i.title && h("span", { class: "t" }, i.title), i.subtitle && h("span", { class: "s" }, oneLine(i.subtitle)),
      i.tags?.length > 0 && h("span", { class: "tags" }, i.tags.map(pill))];
    const main = i.title !== undefined && [
      mark(i, all),
      h("span", { class: "names" }, says),
      i.mini?.kind === "trend" && i.mini.values.length > 1 && mini(i.mini),
      (i.value || i.value_note) && aside(i, true)];
    const detail = i.detail?.length > 0;
    const quick = i.quick?.length > 0;
    const kids = i.children ?? [];
    // 要做的事：勾选框在最前面，勾了划掉标题
    const task = main && kids[0]?.type === "checkbox" && kids[0].style === "task";
    const key = local("item");
    if (detail || quick) {
      lift(i, key, i.title ?? kids.find((c) => c.type === "checkbox")?.label ?? "更多", () => [
        i.title !== undefined && h("div", { class: "ui-row head" }, mark(i), h("span", { class: "names" }, i.subtitle && h("span", { class: "s" }, oneLine(i.subtitle))), i.value && aside({ value: i.value })),
        each(i.detail ?? [], `${at}/detail`),
        quick && h("div", { class: "ui-row" }, i.quick.map((q) => handy(q, at)))]);
    }
    const act_ = i.action && `b${keyOf(i.action)}`;
    let hit = main && h("div", { class: "ui-hit" }, main);
    if (main && detail) hit = note(el("button", { type: "button", class: "ui-hit", "aria-haspopup": "dialog", onclick: () => open(key) }, main), { spot: key });
    if (main && act_) hit = note(place(el("button", { type: "button", class: "ui-hit", disabled: off(act_), onclick: () => act(i.action, {}, i.title, act_) }, main), at, i.action, i.title), { spot: act_ });
    const more = (quick || !main) && !(main && detail) && (quick || detail)
      && note(el("button", { type: "button", class: "ui-more", "aria-label": "更多", "aria-haspopup": "dialog", onclick: () => open(key) }, icon("more")), { spot: key });
    const every = each(kids, at);
    // 系统的说明单独占一行，不和按钮挤在一起
    const [told, drawn] = [true, false].map((x) => every.filter((e, n) => (kids[n].type === "notice") === x));
    const held = hold && grip(i, hold.n, hold.count, hold.shift);
    const line = h("div", { class: ["ui-line", main && "titled", task && "task"].filter(Boolean).join(" ") }, task && drawn.shift(), hit, drawn, more, held?.nudge, held?.handle,
      // 同样的操作在“更多”或点开后也有，读屏和键盘用那里的
      quick && h("div", { class: "ui-swipe", "aria-hidden": "true" }, i.quick.map((q) => handy(q, at, true))));
    if (slid?.key === key) styled(line, { transform: `translateX(${-slid.width}px)` });
    return note(h("li", { class: ["ui-item", quick && "slides", hold && "moves", task && !i.icon && i.color && hue(i.color)].filter(Boolean).join(" ") }, line, told,
      progress(i.progress, i.title ?? ""), i.mini?.kind === "days" && mini(i.mini)), { slide: key, move: hold?.shift });
  }

  function items(v, at) {
    const head = (v.title || v.note) && h("div", { class: "ui-head" }, h("span", {}, v.title), v.note && h("span", {}, v.note));
    if (v.items.length === 0) return h("div", { class: "ui-group" }, head, blank(v.empty, appIcon(info.icon)));
    const key = local("list", at);
    const order = v.reorder && v.items.length > 1 && !inSheet && act && enabled() && orderKey(v, at);
    const sorted = order ? arranged(v, order) : v.items;
    const hold = (n) => order && { n, count: sorted.length, shift: (to, soon) => move(v, order, sorted, n, to, soon) };
    const images = sorted.filter((i) => i.image).map((i) => ({ path: i.image, alt: i.title, caption: i.subtitle }));
    // 只多出几条就不收；能拖着排的、正在搜的也不收
    const most = above && !order && !info.search && v.items.length > BRIEF_LIST + 4 ? BRIEF_LIST : FIRST;
    if (v.items.some((i) => seeking.has(i))) opened.add(key);
    const all = opened.has(key) || v.items.length <= most;
    return h("div", { class: "ui-group" }, head,
      h("ul", { class: "ui-list" }, (all ? sorted : sorted.slice(0, most)).map((i, n) => inside(i.key, () => note(row(i, `${at}/`, images, hold(n)), { key: i.key })))),
      !all && note(el("button", { type: "button", class: "link", onclick: (e) => {
        const list = e.currentTarget.previousElementSibling;
        opened.add(key);
        again();
        const next = list.children[most];
        next?.setAttribute("tabindex", "-1");
        next?.focus();
      } }, `还有 ${v.items.length - most} 条，全部显示`), { spot: key }));
  }

  function checkbox(v, at) {
    const key = `b${keyOf(v.action)}`;
    const box = note(el("input", {
      type: "checkbox", role: v.style === "switch" ? "switch" : undefined, disabled: off(key),
      // 正在做的先照用户点的画
      checked: busy.has(key) ? !v.checked : v.checked,
      onchange: (e) => act(v.action, { checked: String(e.currentTarget.checked) }, v.label, key),
    }), { spot: key });
    return note(place(h("label", { class: `ui-check ${v.style ?? ""}` }, box, h("span", {}, v.label)), at, v.action, v.label), { key: `${key}` });
  }

  // ---------- 表单 ----------

  function form(v, at) {
    const key = `f${keyOf(v.action)}`;
    if (inSheet) sheetForms.add(key);
    const fields = v.fields.map((f) => (f.options ? { ...f, looks: f.options.map(choice), options: f.options.map((o) => choice(o).label) } : f));
    const typed = drafts.get(key) ?? drafts.set(key, new Map()).get(key);
    const files = given.get(key) ?? given.set(key, new Map()).get(key);
    const valueOf = (f) => {
      const kept = typed.get(f.name);
      // 填了一半时，选的那项没有了
      const gone = kept !== undefined && f.options && !kept.split("\n").every((x) => x === "" || f.options.includes(x));
      return (gone ? undefined : kept) ?? (f.value || (f.kind === "toggle" ? "false" : ""));
    };
    const spotOf = (f) => `${key}/${f.name}`;
    const submit = (event) => {
      event.preventDefault();
      if (off(key)) return;
      // 手机上照片那一栏是两个按钮，浏览器不会替我们查有没有填
      const lacks = photo && fields.find((f) => f.photo && f.required && !(typed.get(f.name) && files.has(f.name)));
      if (lacks) {
        refused.set(spotOf(lacks), "还没有照片，先拍一张，或选一张。");
        again();
        return find(root, `${spotOf(lacks)}/camera`)?.focus();
      }
      act(v.action, Object.fromEntries(fields.map((f) => [f.name, valueOf(f)])), v.submit, key, { files: new Map([...files].filter(([name]) => typed.get(name))) });
    };
    const [lead, ...rest] = fields;
    // 填一两样就能交的画成一行；日期、类别这些附在下面，不改也行
    const quick = !inSheet && !lead.hint && (lead.kind === "text" || (lead.kind === "number" && rest.length > 0 && lead.max === undefined))
      && rest.length <= EXTRAS && rest.every(brisk);
    // 每一项都要填，就在上面说一次，不一项项标；开关总有个值，不算
    const asked = fields.filter((f) => f.kind !== "toggle");
    const every = !quick && asked.length > 1 && asked.every((f) => f.required);
    return note(el("form", { class: `ui-form ${quick ? "quick" : ""} ${quick && rest.length > 0 ? "with" : ""}`, onsubmit: submit },
      every && note(h("p", { class: "hint" }, "每一项都要填"), { key: "every" }),
      fields.map((f) => (quick && f !== lead ? extra : field)(f, spotOf(f), valueOf(f), (x, draw) => {
        typed.set(f.name, x);
        if (draw) again();
      }, quick, {
        every, files, first: f === fields.find((x) => x.kind === "file"),
        // 系统收回过内存的话，回来放回这里。选的文件没有了，不能当作还选着
        place: () => ({ app: info.app, form: v.action, field: f.name, values: Object.fromEntries([...typed].filter(([name]) => !files.has(name))) }),
      })),
      note(place(h("button", { type: "submit", class: "ui-press primary", disabled: off(key) }, h("span", {}, v.submit)), at, v.action, v.submit), { spot: key })), { key });
  }

  /** 快速输入里附带的一样。日期、时间是一个小按钮，点了用系统的选择器。 */
  function extra(f, spot, value, set) {
    if (f.kind !== "date" && f.kind !== "time") return field(f, spot, value, set, true);
    const off_ = !act || !enabled();
    return note(h("div", { class: `ui-pick ${value ? "on" : ""}` },
      h("label", {}, appIcon(f.kind === "date" ? "calendar" : "clock"), h("span", { class: "label" }, f.label),
        note(el("input", {
          type: f.kind, name: `field-${f.name}`, required: f.required, disabled: off_, value,
          oninput: (e) => set(e.currentTarget.value, true),
          onclick: (e) => { try { e.currentTarget.showPicker(); } catch { /* 有的浏览器自己会弹 */ } },
        }), { spot }), h("b", { "aria-hidden": "true" }, value ? (f.kind === "date" ? near(value) : value) : f.label)),
      value && !f.required && el("button", { type: "button", class: "ui-more", disabled: off_, "aria-label": `不填${f.label}`, onclick: () => { set("", true); find(root, spot)?.focus(); } }, icon("close"))), { key: f.name });
  }

  function field(f, spot, value, set, quick, said) {
    const label = h("span", { class: "label" }, f.label, f.required && !quick && !said?.every && h("span", { class: "required" }, "（必填）"));
    const hint = f.hint && h("span", { class: "hint" }, f.hint);
    // 字段名由应用起，会盖住表单自己的方法和属性（有个字段叫 remove，form.remove 就成了那个输入框）：加上前缀
    const props = { name: `field-${f.name}`, required: f.required, autocomplete: "off", disabled: !act || !enabled() };
    const keep = (e) => set(e.currentTarget.value);
    const wrap = (control, cls = "") => note(h("label", { class: `ui-field ${cls}` }, label, control, hint), { key: f.name });
    const pictured = f.looks?.some((o) => o.icon) && f.options.length <= PICTURED;
    const flat = f.options && f.options.length <= CHIPS && f.options.join("").length <= CHIP_TEXT;
    if (f.kind === "toggle") {
      return wrap(note(el("input", { ...props, required: false, type: "checkbox", role: "switch", checked: value === "true", onchange: (e) => set(String(e.currentTarget.checked)) }), { spot }), "toggle");
    }
    if (f.kind === "file") return note(h("div", { class: "ui-field" }, label, fileInput(f, props, spot, value, set, said, hint)), { key: f.name });
    if (f.kind === "multi" || (f.kind === "select" && (pictured || (flat && f.required)))) {
      const multi = f.kind === "multi";
      const chosen = value.split("\n");
      const looks = new Map(pictured ? f.looks.map((o) => [o.label, glyph(o.icon, o.color)]) : []);
      const pick = (o) => (e) => set(multi ? f.options.filter((x) => (x === o ? e.currentTarget.checked : chosen.includes(x))).join("\n") : o, true);
      return note(h("fieldset", { class: "ui-field" }, h("legend", {}, label), h("div", { class: "ui-chips" }, [...(multi || f.required ? [] : [""]), ...f.options].map((o) =>
        note(h("label", {}, note(el("input", { ...props, type: multi ? "checkbox" : "radio", required: multi ? false : f.required, value: o, checked: chosen.includes(o), onchange: pick(o) }), { spot: `${spot}/${o}` }), h("span", {}, looks.get(o), o || "不选")), { key: o }))), hint), { key: f.name });
    }
    if (f.kind === "select") {
      const input = el("select", { ...props, onchange: keep },
        (!f.required || !f.value) && h("option", { value: "" }, f.required ? "请选择" : "（不选）"),
        f.options.map((o) => note(h("option", { value: o }, o), { key: o })));
      input.value = value;
      return wrap(note(input, { spot }));
    }
    if (f.kind === "multiline") return wrap(note(el("textarea", { ...props, rows: "3", value, oninput: keep }), { spot }));
    const input = note(el("input", {
      ...props, type: f.kind, step: f.kind === "number" ? "any" : undefined, min: f.min, max: f.max, value, oninput: keep,
      placeholder: quick ? f.label : undefined, inputmode: f.kind === "number" ? "decimal" : undefined,
    }), { spot });
    // 加减按钮只给几下就能点到的整数
    const whole = [f.min, f.max].every(Number.isInteger) && (value === "" || Number.isInteger(Number(value)));
    if (f.kind !== "number" || !whole || f.max - f.min > STEPS) return wrap(input);
    const step = (by) => () => set(String(Math.min(f.max, Math.max(f.min, (Number(value) || (value === "" ? f.min - by : 0)) + by))), true);
    const by = (n, name, says) => note(el("button", { type: "button", class: "ui-more", disabled: props.disabled, "aria-label": `${f.label}${says}`, onclick: step(n) }, name), { spot: `${spot}${n}` });
    return wrap(h("span", { class: "ui-stepper" }, by(-1, "−", "减一"), input, by(1, "＋", "加一")));
  }

  /**
   * 选一个文件：选择框是系统的，应用不能指定、不能预选，也看不到路径。
   * 要照片的，手机上是两个按钮，用系统的相机和相册；电脑上仍是选文件。
   */
  function fileInput(f, props, spot, value, set, { files, first, place }, hint) {
    const got = value && files.get(f.name);
    const most = info.picks_up_to ?? 0;
    const snaps = f.photo && photo;
    const take = (file) => {
      const fits = file.size <= most;
      if (fits) files.set(f.name, file);
      if (fits) refused.delete(spot);
      else refused.set(spot, `这个文件超过 ${size(most)}，它读不了，没有选上。`);
      set(fits ? file.name : "", true);
    };
    const pick = (e) => {
      const [file] = e.currentTarget.files;
      // 不清掉的话，再选同一个文件不会有动静
      e.currentTarget.value = "";
      if (file) take(file);
    };
    const snap = (from) => async () => {
      if (snapping) return;
      snapping = true;
      try {
        const file = await photo(from, place());
        if (file) take(file);
      } catch (e) {
        refused.set(spot, message(e));
        again();
      } finally {
        snapping = false;
      }
    };
    const drop = () => {
      files.delete(f.name);
      set("", true);
      find(root, snaps ? `${spot}/camera` : spot)?.focus();
    };
    const face = got && f.photo ? thumb(got) : appIcon(f.photo ? "image" : "file");
    const says = [h("b", {}, got ? u(got.name) : f.photo ? "选一张照片…" : "选一个文件…"), got && h("small", {}, size(got.size))];
    const shoot = (from, name, picture) => note(el("button", {
      type: "button", class: "ui-press", disabled: props.disabled, "aria-label": `${f.label}：${name}`, onclick: snap(from),
    }, appIcon(picture), h("span", {}, name)), { spot: `${spot}/${from}`, key: from });
    return [
      snaps && !got ? note(h("div", { class: "ui-snap" }, shoot("camera", "拍照", "camera"), shoot("album", "选照片", "image")), { key: "snap" })
        : note(h("div", { class: `ui-file ${got ? "on" : ""}` },
          snaps ? h("div", { class: "ui-file-is" }, face, says)
            : h("label", {}, note(el("input", { ...props, type: "file", accept: f.photo ? "image/*" : undefined, required: f.required && !got, "aria-label": got ? `${f.label}，选了 ${escape(got.name)}` : f.label, onchange: pick }), { spot }), face, says),
          got && note(el("button", { type: "button", class: "ui-more", disabled: props.disabled, "aria-label": `不选${f.label}`, onclick: drop }, icon("close")), { spot: `${spot}/x` })), { key: "file" }),
      refused.has(spot) && !got && h("span", { class: "hint bad", role: "alert" }, refused.get(spot)),
      hint,
      // 一个表单里说一遍就够了
      first && h("span", { class: "hint" }, `只有你${snaps ? "拍的、选的这一张" : "选的"}会交给它，最大 ${size(most)}。读过的内容它可能会留着。`),
    ];
  }

  /** 选好的照片的小图，看得出拍的是哪一张；浏览器画不出来的只有图标。 */
  function thumb(file) {
    if (!thumbs.has(file)) thumbs.set(file, URL.createObjectURL(file));
    const src = thumbs.get(file);
    if (!src) return appIcon("image");
    const broken = () => {
      URL.revokeObjectURL(src);
      thumbs.set(file, null);
      again();
    };
    return note(el("img", { class: "ui-thumb", src, alt: "", draggable: "false", onerror: broken }), { key: src });
  }
  /** 不要了的照片，小图也放掉。 */
  function sweep(all = false) {
    const kept = new Set(all ? [] : [...given.values()].flatMap((m) => [...m.values()]));
    for (const [file, url] of thumbs) {
      if (kept.has(file)) continue;
      if (url) URL.revokeObjectURL(url);
      thumbs.delete(file);
    }
  }

  // ---------- 日历 ----------

  /** 能翻的月都在一次给的内容里，翻的时候不运行应用。 */
  function calendar(all, at) {
    const monthAt = (n) => `${Math.floor(n / 12)}-${pad((n % 12) + 1)}`;
    const no = (m) => Number(m.slice(0, 4)) * 12 + Number(m.slice(5)) - 1;
    const turn = local("calendar", all.month);
    const sought = all.days.find((d) => seeking.has(d));
    if (sought) tabs.set(turn, sought.date.slice(0, 7));
    const [from, to] = all.month ? [no(all.from ?? all.month), no(all.to ?? all.month)] : [];
    const at_ = all.month && Math.min(to, Math.max(from, no(tabs.get(turn) ?? all.month)));
    const v = all.month ? { ...all, month: monthAt(at_) } : all;
    const known = new Map(v.days.map((d) => [d.date, d]));
    const today = nameOf(new Date());
    const start = monday(dateOf(v.week ?? `${v.month}-01`));
    const count = v.week ? 7 : Math.ceil(((dateOf(`${v.month}-01`) - start) / 86400000 + new Date(...v.month.split("-").map(Number), 0).getDate()) / 7) * 7;
    const cells = Array.from({ length: count }, (_, i) => {
      const date = later(start, i);
      const name = nameOf(date);
      if (!v.week && !name.startsWith(v.month)) return note(h("span", { class: "out" }), { key: name });
      const d = known.get(name) ?? {};
      const says = [h("b", {}, String(date.getDate())), d.text && h("small", {}, d.text)];
      const cls = ["ui-day", d.level && `l${d.level}`, d.selected && "on", name === today && "today"].filter(Boolean).join(" ");
      const props = { class: cls, "aria-label": `${date.getMonth() + 1} 月 ${date.getDate()} 日${name === today ? "，今天" : ""}${d.text ? `，${escape(d.text)}` : ""}${d.level ? `，深浅 ${d.level}` : ""}`, "aria-current": d.selected ? "date" : undefined };
      return inside(name, () => {
        if (d.detail?.length > 0) {
          const key = local("day");
          lift(d, key, `${date.getMonth() + 1} 月 ${date.getDate()} 日`, () => each(d.detail, `${at}/${name}`));
          return note(el("button", { ...props, type: "button", "aria-haspopup": "dialog", onclick: () => open(key) }, says), { spot: key, key: name });
        }
        if (d.action) {
          const key = `b${keyOf(d.action)}`;
          return note(place(el("button", { ...props, type: "button", disabled: off(key), onclick: () => act(d.action, {}, name, key) }, says), `${at}/day`, d.action, name), { spot: key, key: name });
        }
        return note(h("span", props, says), { key: name });
      });
    });
    const [year, month] = (v.month ?? "").split("-").map(Number);
    return h("div", { class: v.week ? "ui-calendar week" : "ui-calendar" }, v.month && turner(turn, `${year} 年 ${month} 月`, at_ - from, to - from + 1, (i) => { tabs.set(turn, monthAt(from + i)); again(); }),
      h("div", { class: "days" }, WEEK.map((w) => h("span", { class: "w", "aria-hidden": "true" }, w)), cells));
  }

  /** 一天的时间轴：同时的几件并排。单位是小时的几分之几，多高由样子定（--hour）。 */
  function schedule(v, at) {
    if (v.entries.length === 0) return blank(v.empty, appIcon("calendar"));
    const minute = (s) => Number(s.slice(0, 2)) * 60 + Number(s.slice(3));
    const all = v.entries.map((e) => ({ e, from: minute(e.start), to: Math.max(minute(e.end ?? e.start), minute(e.start) + 40) }))
      .sort((a, b) => a.from - b.from || b.to - a.to);
    const begin = Math.floor(all[0].from / 60);
    const end = Math.max(begin + 2, Math.ceil(Math.max(...all.map((x) => x.to)) / 60));
    const hours = (m) => String((m - begin * 60) / 60);
    // 一起重叠的算一组，组里各占一列
    let group = [];
    let until = -1;
    const share = () => group.forEach((x) => { x.columns = Math.max(...group.map((g) => g.column)) + 1; });
    for (const x of all) {
      if (x.from >= until) {
        share();
        group = [];
      }
      const taken = new Set(group.filter((g) => g.to > x.from).map((g) => g.column));
      x.column = [...Array(all.length).keys()].find((c) => !taken.has(c));
      group.push(x);
      until = Math.max(until, x.to);
    }
    share();
    const lines = Array.from({ length: end - begin + 1 }, (_, i) => styled(h("span", { class: "hour", "aria-hidden": "true" }, `${begin + i}:00`), { "--from": String(i) }));
    const now = v.date === nameOf(new Date()) && note(h("i", { class: "now", "aria-hidden": "true" }), { now: () => {
      const d = new Date();
      const at = d.getHours() * 60 + d.getMinutes();
      return at < begin * 60 || at > end * 60 ? null : hours(at);
    } });
    return styled(h("div", { class: "ui-schedule" }, lines, all.map(({ e, from, to, column, columns }) => inside(e.key, () => {
      const when = `${e.start}${e.end ? ` 到 ${e.end}` : ""}${e.note ? `，${e.note}` : ""}`;
      const says = [h("b", {}, e.title), h("small", {}, when)];
      const props = { class: `entry ${hue(e.color ?? info.color)}` };
      const put = (x) => styled(x, { "--from": hours(from), "--long": String((to - from) / 60), "--column": String(column), "--columns": String(columns) });
      if (e.detail?.length > 0) {
        const key = local("entry");
        lift(e, key, e.title, () => [text(when, "hint"), each(e.detail, `${at}/detail`)]);
        return note(put(el("button", { ...props, type: "button", "aria-haspopup": "dialog", onclick: () => open(key) }, says)), { spot: key, key: e.key });
      }
      if (e.action) {
        const key = `b${keyOf(e.action)}`;
        return note(place(put(el("button", { ...props, type: "button", disabled: off(key), onclick: () => act(e.action, {}, e.title, key) }, says)), at, e.action, e.title), { spot: key, key: e.key });
      }
      return note(put(h("div", props, says)), { key: e.key });
    })), now), { "--hours": String(end - begin) });
  }

  // ---------- 弹出 ----------

  function open(key) {
    if (!lifts.has(key)) return;
    up = key;
    sheet = null;
    sheetForms = new Set();
    lifts.get(key)();
    if (dialog) leave();
    // 别处都没有变，只放上弹出的这一块：很长的列表重画一遍，点了要等一下才升起来
    const box = paintSheet();
    if (leaving) leaving.before(box);
    else over.append(box);
    ready(box);
    // 手机上自动进输入框会马上弹出键盘，挡住别的字段
    const field = matchMedia("(pointer: fine)").matches && box.querySelector(".ui-field input:not([type=radio], [type=checkbox], [type=file]), .ui-field textarea");
    (field || box).focus({ preventScroll: true });
  }

  /** 退下去的那一个：重画时留着它，动完再去掉。 */
  let leaving = null;
  const LEFT = { key: "leaving", same: "leaving" };
  function leave() {
    leaving?.remove();
    const d = leaving = note(dialog, LEFT);
    dialog = null;
    onsheet(null);
    if (d.open) d.close();
    sink(d).then(() => { if (leaving === d) leaving = null; });
  }
  function close() {
    if (!dialog) return;
    const key = up;
    up = sheet = null;
    sheetForms = new Set();
    leave();
    find(root, key)?.focus({ preventScroll: true });
  }

  function paintSheet() {
    if (!sheet) return null;
    return note(h("dialog", { class: "ui-sheet", tabindex: "-1", "aria-label": sheet.title }, h("div", { class: "ui-sheet-head" },
        h("div", {}, h("small", {}, "应用“", h("bdi", {}, info.name ?? ""), "”"), h("strong", {}, sheet.title)),
        note(el("button", { type: "button", class: "ui-more", "aria-label": "关闭", onclick: close }, icon("close")), { spot: "close" })),
      h("div", { class: "ui-column" }, sheet.content), note(h("div", { class: "ui-sheet-told" }), { same: "" })), { key: up });
  }

  // ---------- 悬浮的按钮不挡东西 ----------

  const posed = (e) => {
    e.className = `ui-float ${pose.small ? "small" : ""} ${pose.away ? "away" : ""}`;
    return styled(e, { transform: pose.left ? `translateX(${-pose.left}px)` : "" });
  };
  const overlaps = (a, b) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
  /** `box` 盖着 `e`，剩下的地方点不准。 */
  const blocks = (box, e) => overlaps(box, e)
    && Math.max(box.left - e.left, e.right - box.right) < Math.min(44, e.width)
    && Math.max(box.top - e.top, e.bottom - box.bottom) < Math.min(24, e.height);

  /** 停下来以后找个不碍事的地方：原样、只有图标、挪到中间、挪到左边。 */
  function settle() {
    const float = over.querySelector(".ui-float");
    const label = float?.querySelector("span");
    if (!label || !root.isConnected) return;
    const { left, right, width } = over.getBoundingClientRect();
    const { bottom, height } = float.getBoundingClientRect();
    const [margin, small] = [18, 52];
    const icon_ = float.querySelector(".icon").getBoundingClientRect().width;
    const full = Math.min(label.scrollWidth, width * 0.6) + icon_ + 47;
    const at = (wide, moved) => ({ left: right - margin - moved - wide, right: right - margin - moved, top: bottom - height, bottom });
    const places = [...(down ? [] : [{ small: false, left: 0, box: at(full, 0) }]),
      ...[0, (width - small) / 2 - margin, width - small - 2 * margin].map((moved) => ({ small: true, left: Math.round(moved), box: at(small, moved) }))]
      .filter((p) => p.box.left >= left);
    const near = [...body.querySelectorAll(inputs)].map((e) => [e, e.getBoundingClientRect()]).filter(([, r]) => r.width > 0 && r.bottom > bottom - height && r.top < bottom);
    // 键盘正停在上面的，一点都不能盖
    const focus = near.find(([e]) => e === document.activeElement && e.matches(":focus-visible"))?.[1];
    const free = places.filter((p) => !focus || !overlaps(p.box, focus));
    const best = free.find((p) => !near.some(([, r]) => blocks(p.box, r))) ?? free[0];
    pose = best ? { small: best.small, left: best.left, away: false } : { ...pose, away: true };
    posed(float);
  }
  const soon = (wait = 120) => {
    clearTimeout(settling);
    settling = setTimeout(settle, wait);
  };
  function onScroll() {
    if (!root.isConnected) return document.removeEventListener("scroll", onScroll, true);
    if (!floating) return;
    const { top } = root.getBoundingClientRect();
    // 从最远到过的地方算起，往回一点就算，慢慢滚也一样
    scrolledTo = scrolledTo === null ? top : down ? Math.min(scrolledTo, top) : Math.max(scrolledTo, top);
    if (Math.abs(top - scrolledTo) > 6) {
      down = !down;
      scrolledTo = top;
      pose = { small: down, left: 0, away: false };
      const float = over.querySelector(".ui-float");
      if (float) posed(float);
    }
    soon();
  }
  body.addEventListener("focusin", (e) => {
    const float = over.querySelector(".ui-float");
    if (!float || !e.target.matches(":focus-visible")) return;
    // 先滚开；滚不动的（已经到底、东西太高）再由按钮让
    if (overlaps(float.getBoundingClientRect(), e.target.getBoundingClientRect())) e.target.scrollIntoView({ block: "center" });
    soon(0);
  });
  body.addEventListener("focusout", () => soon());
  new ResizeObserver(() => soon()).observe(root);

  function again() {
    // 放下以后会再画
    if (carrying) return;
    sheet = null;
    floating = null;
    sheetForms = new Set();
    lifts.clear();
    const now = h("div", {}, bare(info.view) ?? one(info.view, "0"));
    const space = roomy(now);
    if (space && floating) {
      space.append(floating);
      floating = null;
    }
    // 弹出它的那一条没有了
    if (!sheet) up = null;
    if (dialog && noteOf(dialog).key !== up) leave();
    const layers = h("div", {}, floating && posed(h("div", {}, floating)), paintSheet(), leaving && note(h("dialog", { class: "ui-sheet" }), LEFT));
    if (first) {
      fill(body, ...now.childNodes);
      fill(over, ...layers.childNodes);
    } else {
      morphChildren(body, now);
      morphChildren(over, layers);
    }
    root.classList.toggle("floats", !!floating);
    if (floating && !still) {
      document.addEventListener("scroll", onScroll, { capture: true, passive: true });
      soon();
    }
    // 大块的够多，宽屏上才分成两栏
    root.classList.toggle("wide", info.view.type === "column" && info.view.children.filter((v) => BLOCKS.includes(v.type)).length >= 3 && !root.querySelector(".ui-chat"));
    ready(root);
    talk.settle();
    drawn.settle([...root.querySelectorAll(".ui-canvas")].map((e) => [e, noteOf(e).canvas, noteOf(e).key]));
    sweep();
    first = false;
  }

  /** `box` 里刚放上的：面板升起来，图表、图片、计时开始。 */
  function ready(box) {
    const shown = over.querySelector("dialog.ui-sheet:not([inert])");
    if (shown && shown !== dialog) {
      dialog = shown;
      shown.querySelector(".ui-sheet-told").replaceWith(note(told, { same: "" }));
      // 点遮罩、往下拖、按返回或 Esc
      shown.addEventListener("close", () => shown === dialog && close());
      dismissable(shown);
      shown.showModal();
      onsheet(told);
    }
    box.querySelectorAll(".ui-plot").forEach((e) => {
      const { start, started } = noteOf(e);
      if (!start || started) return;
      note(e, { started: true });
      start(first && !still && !calm() && !document.querySelector("#main[data-again]"));
    });
    pics.settle(box);
    const moving = box.querySelectorAll(".ui-timer, .ui-schedule .now");
    moving.forEach(tick);
    if (moving.length > 0) keepTicking();
  }

  return {
    root,
    draw(next) {
      info = next;
      // 应用做完了，以它画的为准
      for (const [key, o] of orders) if (o.sent && !busy.has(key)) orders.delete(key);
      root.className = `app-ui ${next.color ? hue(next.color) : ""}`;
      root.setAttribute("aria-label", next.name ? `应用“${escape(next.name)}”的界面` : "应用的界面");
      again();
    },
    /** 换成别的内容（如画不出来的说明），以后从头画。 */
    reset() {
      first = true;
    },
    /** 核心又画了一次，图片都再问一遍还能不能看。 */
    renew: pics.renew,
    /** 不再显示了：放掉图片。 */
    stop() {
      settled();
      for (const key of orders.keys()) send(key);
      pics.stop();
      talk.stop();
      drawn.stop();
      sweep(true);
    },
    /**
     * 替用户放进一张表单，打开它所在的地方；他自己看过、改过再交。没有这张表单就什么都不放，返回 false。
     * 放不进去的（没有这一栏、不是那一种、文件太大）不放。
     */
    bring({ form, action, values = {}, files = new Map(), problem }) {
      const way = wayTo(info.view, (a) => (form ? keyOf(a) === keyOf(form) : a.name === action));
      if (!way) return false;
      const key = `f${keyOf(way.at(-1).action)}`;
      const typed = drafts.get(key) ?? drafts.set(key, new Map()).get(key);
      const picked = given.get(key) ?? given.set(key, new Map()).get(key);
      for (const f of way.at(-1).fields) {
        const file = files.get(f.name);
        const words = values[f.name];
        if (f.kind !== "file" && typeof words === "string") typed.set(f.name, f.kind === "text" ? words.replace(/\s*\n\s*/g, " ") : words);
        if (f.kind !== "file" || !file) continue;
        if (file.size > (info.picks_up_to ?? 0)) {
          refused.set(`${key}/${f.name}`, `这个文件超过 ${size(info.picks_up_to ?? 0)}，它读不了，没有选上。`);
          continue;
        }
        picked.set(f.name, file);
        typed.set(f.name, file.name);
      }
      const about = problem && way.at(-1).fields.find((f) => f.name === problem.field);
      if (about) refused.set(`${key}/${about.name}`, problem.says);
      seeking = new Set(way);
      again();
      seeking = new Set();
      find(root, key)?.closest("form")?.scrollIntoView({ block: "center" });
      return true;
    },
    /** 焦点在哪，重画后放回去。 */
    remember() {
      const key = noteOf(document.activeElement ?? document.body).spot;
      return () => {
        if (!key || document.activeElement !== document.body) return;
        const e = find(root, key);
        (e && !e.disabled ? e : root).focus({ preventScroll: true });
      };
    },
    /** 能点的元素是哪一条里的哪个部件。 */
    placeOf: (e) => noteOf(e).place,
    disable(key) {
      const e = find(root, key);
      if (e) e.disabled = true;
    },
    /** 对话里没有回答成，为什么。 */
    unanswered: talk.failed,
    /** 做成了：交上去的内容不再保留，其间又改过的留着；弹出来填的关上。 */
    submitted(key, values, files) {
      const typed = drafts.get(key);
      const picked = given.get(key);
      for (const [k, v] of Object.entries(values)) {
        if (typed?.get(k) !== v || picked?.get(k) !== files.get(k)) continue;
        typed.delete(k);
        picked?.delete(k);
      }
      if (sheetForms.has(key) && !(typed?.size > 0)) up = null;
    },
  };
}
