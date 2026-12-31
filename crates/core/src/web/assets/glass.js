// 玻璃：把后面的东西弯一点、放大一点，边上有光；还有会拉长、收窄的水滴。
// 只管样子，不管怎么动；样子在 effects.css。平时和滚动时不弯，只有正碰着时才弯：弯折很费，滚动时会掉帧。

import { SVG } from "/icons.js";
import { LOOK } from "/motion.js";

const clamp = (x, a, b) => Math.min(b, Math.max(a, x));
const px = (n) => n.toFixed(2);

function svg(tag, attributes = {}, ...children) {
  const e = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attributes)) e.setAttribute(k, v);
  e.append(...children);
  return e;
}
const div = (name) => { const e = document.createElement("div"); e.className = name; return e; };

/** 能不能弯折背景。只有 Chromium 会（安卓 WebView 是）；别的引擎认得写法却画不出来，只能看是谁。 */
export const canBend = /Chrom(e|ium)\//.test(navigator.userAgent);

let defs;
const define = (e) => {
  if (!defs) document.body.append(defs = svg("svg", { class: "glass-defs", width: 0, height: 0, "aria-hidden": "true" }));
  defs.append(e);
};

/** 一片镜片。`name` 在一页里不能重复；edge：从边往里多宽在弯，power：最多弯多少，rim：边上弯多少，
    zoom：中间放大几倍，spread：红蓝比绿少弯、多弯几成，blur：模糊。 */
export function lens(name, { edge, power, rim, zoom = 1, spread = 0, blur = 0 }) {
  // 红绿蓝各弯各的，再拼起来，边上才有彩边；不要彩边就只弯一遍，省很多
  const by = spread ? { r: 1 - spread, g: 1, b: 1 + spread } : { g: 1 }, only = { r: "1 0 0 0 0  0 0 0 0 0  0 0 0 0 0", g: "0 0 0 0 0  0 1 0 0 0  0 0 0 0 0", b: "0 0 0 0 0  0 0 0 0 0  0 0 1 0 0" };
  const maps = Object.keys(by).map((c) => svg("feImage", { result: `map-${c}`, preserveAspectRatio: "none", x: 0, y: 0 }));
  const shifts = Object.keys(by).map((c) => svg("feDisplacementMap", { in: "SourceGraphic", in2: `map-${c}`, xChannelSelector: "R", yChannelSelector: "G", result: `all-${c}` }));
  const filter = svg("filter", { id: `glass-${name}`, primitiveUnits: "userSpaceOnUse", "color-interpolation-filters": "sRGB", x: 0, y: 0 },
    ...maps, ...shifts,
    ...!spread ? [] : [...Object.entries(only).map(([c, values]) => svg("feColorMatrix", { in: `all-${c}`, values: `${values}  0 0 0 1 0`, result: c })),
    svg("feBlend", { in: "r", in2: "g", mode: "screen", result: "rg" }), svg("feBlend", { in: "rg", in2: "b", mode: "screen" })]);
  if (canBend) define(filter);
  let size = "", most = 0, strong = 1, urls = [];

  const scale = () => { for (const s of shifts) s.setAttribute("scale", strong * most); };
  /* 位移图：红是横着挪，绿是竖着挪，中间值不动。图比元素细一倍，弯得才顺。 */
  function paint(w, h, more) {
    const k = 2, c = document.createElement("canvas"), r = Math.min(w, h) / 2;
    c.width = w * k;
    c.height = h * k;
    const g = c.getContext("2d"), image = g.createImageData(c.width, c.height), data = image.data;
    // 图里的 1 等于挪这么多像素
    const inner = 1 - 1 / zoom, unit = (power + rim) * (1 + spread) + w / 2 * inner;
    most = unit * 2 * 128 / 127;
    for (let j = 0, at = 0; j < c.height; j++) for (let i = 0; i < c.width; i++, at += 4) {
      const x = (i + .5) / k - w / 2, y = (j + .5) / k - h / 2;
      const dx = x - clamp(x, r - w / 2, w / 2 - r), dy = y - clamp(y, r - h / 2, h / 2 - r), l = Math.hypot(dx, dy) || 1;
      const t = clamp(1 + (l - r) / edge, 0, 1), z = inner * (1 - t * t * (3 - 2 * t));
      const b = more * (power * 6.75 * t * t * (1 - t) + rim * t * t);
      data[at] = 128 + 127 * (-dx / l * b - x * z) / unit;
      data[at + 1] = 128 + 127 * (-dy / l * b - y * z) / unit;
      data[at + 2] = 128;
      data[at + 3] = 255;
    }
    g.putImageData(image, 0, 0);
    return new Promise((done) => { c.toBlob(done); });
  }
  return {
    /** 元素本来多大（不算 transform）。变了要重做位移图，别每帧叫；拉伸用 transform。 */
    async size(w, h) {
      w = Math.round(w);
      h = Math.round(h);
      const now = `${w} ${h}`;
      if (!canBend || size === now) return;
      size = now;
      // 正式界面的策略不许 data:，许 blob:
      const blobs = await Promise.all(Object.values(by).map((more) => paint(w, h, more)));
      if (size !== now) return;
      const old = urls;
      urls = blobs.map((b) => URL.createObjectURL(b));
      for (const e of [filter, ...maps]) { e.setAttribute("width", w); e.setAttribute("height", h); }
      maps.forEach((m, i) => m.setAttribute("href", urls[i]));
      scale();
      for (const u of old) URL.revokeObjectURL(u);
    },
    /** 弯多少，0 到 1，可以每帧叫。 */
    strength(n) {
      n = Math.round(n * 20) / 20;
      if (n !== strong) { strong = n; scale(); }
    },
    /** 用在元素上；bend 是 false 或引擎不会弯，就只有模糊。 */
    on(element, bend = true) {
      const soft = blur ? `blur(${blur}px)` : "";
      element.style.backdropFilter = (bend && canBend ? `${soft} url(#glass-${name})` : soft).trim() || "none";
    },
  };
}

const panes = {};
/** 一片平时就弯着的玻璃，大小是 w、h：只有边上弯，不分红绿蓝，比水滴省。准备好了 <html> 上有 data-pane-…，
    样式里用 url(#glass-名字)（effects.css 的“材质是玻璃”）。 */
export function pane(name, w, h) {
  if (!canBend || !w || !h) return;
  panes[name] ??= lens(name, { edge: Math.min(20, h / 2.5), power: 12, rim: 10 });
  panes[name].size(w, h).then(() => document.documentElement.setAttribute(`data-pane-${name}`, ""));
}

/** 水滴的边，一圈点，中心是原点；lean 从 -1 到 1，让一头收窄；round：角多圆，1 是半圆。 */
function outline(w, h, lean, round) {
  const r = Math.min(w, h) / 2 * round, flat = w / 2 - r, tall = h / 2 - r, points = [];
  for (let i = 0; i < 64; i++) {
    const a = (i + .5) / 64 * 2 * Math.PI, c = Math.cos(a), x = Math.sign(c) * flat + c * r;
    points.push([x, (Math.sign(Math.sin(a)) * tall + Math.sin(a) * r) * (1 - Math.abs(lean) * (1 - Math.sign(lean) * x / (w / 2)) / 2)]);
  }
  return points;
}

/** 把元素的中心放到 (x, y)，再缩放。w、h 是元素本来的大小。 */
export const put = (e, [w, h], x, y, sx = 1, sy = 1) => { e.style.transform = `translate(${x - w / 2}px, ${y - h / 2}px) scale(${sx}, ${sy})`; };

/** 浮在一条玻璃上的水滴。元素依次加到 `parent` 末尾，所以那条玻璃和图标要先放好；`parent` 自己不能有
    backdrop-filter、filter、opacity、clip-path、mask，不然水滴看不到后面。`marks` 是那排图标：会抄一份选中的颜色
    （CSS 里的 .glass-lit），只在水滴里露出来，抄的那份不给读屏。先叫 `renew`，再叫 `size`。 */
export function droplet(parent, look = LOOK) {
  const shade = div("glass-shade"), drop = div("glass-drop"), lit = div("glass-lit"), pick = div("glass-pick");
  const dark = svg("path", { class: "dark" }), line = svg("path", { class: "line" });
  const rim = svg("svg", { class: "glass-rim", "aria-hidden": "true" }, dark, line);
  lit.setAttribute("aria-hidden", "true");
  lit.inert = true;
  define(svg("linearGradient", { id: "glass-light", x1: 0, y1: 0, x2: .35, y2: 1 },
    ...[[0, .95], [.45, .3], [.6, .3], [1, .85]].map(([offset, o]) => svg("stop", { offset, "stop-color": "#fff", "stop-opacity": o }))));
  const glass = lens("drop", { ...look, blur: 0 });
  let size = [1, 1], row = [1, 1], bent = false, round = 1, bending = false, warm = false, raised = 0;
  /** 不许弯：正在换页。 */
  let level = false;
  let laid = "", said;
  /** 不写在 `lit` 上：抄的那份图标都在里面，会一起重算样式。 */
  const lifted = (n) => {
    if (n !== said) for (const e of [drop, shade, rim, pick]) e.style.setProperty("--lift", n);
    said = n;
  };
  let bentTill = -Infinity;
  const flatten = () => {
    if (drop.style.backdropFilter) bentTill = performance.now();
    drop.style.backdropFilter = "";
  };
  /** 第一次弯折、画边和影子要准备很久，慢的机器上半秒多，第一下点底栏时画面会停住。
      所以先悄悄画两帧，淡得看不出来。正在换页就过一会儿再来。 */
  function ready() {
    if (warm) return;
    warm = true;
    setTimeout(() => {
      warm = !level;
      if (level) return ready();
      if (bending || raised > 0) return;
      glass.strength(.05);
      glass.on(drop);
      lifted(.01);
      requestAnimationFrame(() => requestAnimationFrame(() => {
        if (bending) return;
        flatten();
        lifted(raised);
      }));
    }, 300);
  }
  return {
    /** 图标换了：重新放上（`parent` 可能清空过），再抄一份。 */
    renew(now) {
      const copy = now.cloneNode(true);
      for (const e of [copy, ...copy.querySelectorAll("[id], [name]")]) { e.removeAttribute("id"); e.removeAttribute("name"); }
      lit.replaceChildren(pick, copy);
      parent.append(lit, shade, drop, rim);
    },
    /** 水滴、整排图标本来多大：[宽, 高]；`curve`：角多圆；`bend`：以后会不会弯背景。 */
    size(own, whole, curve, bend) {
      size = own;
      row = whole;
      round = curve;
      for (const [e, [w, h]] of [[drop, own], [shade, own], [lit, whole]]) { e.style.width = `${w}px`; e.style.height = `${h}px`; }
      if (bend) glass.size(...own).then(ready);
    },
    /** 要不要弯折，下一次 `draw` 时生效。 */
    bend(on) { bent = on; },
    /** 压平，不许弯。刚刚还弯着的话，等屏幕上画过一次不弯的；`flat(false)` 放开。 */
    async flat(yes = true) {
      level = yes;
      if (!yes) return;
      bending = false;
      flatten();
      if (performance.now() - bentTill < 100) await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    },
    /** 画一帧。x y：没拉长时的中心；w h：没拉长时多大；lag、lift 从 slider 来；
        rowX rowY rowScale：整排图标的中心和横向缩放。 */
    draw({ x, y, w, h, lag, lift, rowX, rowY, rowScale = 1 }) {
      // 头在手指下，尾巴落在后面；拉长了就变细，往尾巴那头收窄
      const on = clamp(lift, 0, 1), far = Math.abs(lag) / look.most, long = 1 + Math.abs(lag) * look.stretch / size[0];
      const wide = w * (1 + look.wide * lift) * long, tall = h * (1 + look.tall * lift) / (1 + .42 * (long - 1));
      const cx = x - lag * look.stretch / 2 * w / size[0], lean = lag / look.most * look.taper, sx = wide / size[0], sy = tall / size[1];
      put(drop, size, cx, y, sx, sy);
      put(shade, size, cx, y, sx * (1 - .1 * far), sy * (1 - look.taper / 2 * far));
      const whole = [...row, rowX, rowY, rowScale].join(" ");
      if (whole !== laid) put(lit, row, rowX, rowY, rowScale);
      laid = whole;
      const edge = outline(wide, tall, lean, round);
      drop.style.clipPath = `polygon(${edge.map(([a, b]) => `${px(a / sx + size[0] / 2)}px ${px(b / sy + size[1] / 2)}px`)})`;
      lit.style.clipPath = `polygon(${edge.map(([a, b]) => `${px((cx + a - rowX) / rowScale + row[0] / 2)}px ${px(y + b - rowY + row[1] / 2)}px`)})`;
      rim.style.transform = `translate(${cx}px, ${y}px)`;
      raised = +on.toFixed(3);
      // 没提起来时看不到边
      if (raised > 0 || !line.hasAttribute("d")) {
        const path = (by) => `M${outline(wide - by * 2, tall - by * 2, lean, round).map(([a, b]) => `${px(a)} ${px(b)}`).join("L")}Z`;
        dark.setAttribute("d", path(1.2));
        line.setAttribute("d", path(.9));
      }
      lifted(raised);
      const now = bent && !level && on > .02;
      if (now) glass.strength(on);
      if (now !== bending) {
        bending = now;
        if (now) glass.on(drop);
        else flatten();
      }
    },
  };
}
