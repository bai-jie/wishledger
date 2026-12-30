// 画布：应用自己画的一块（crates/core/src/ui/canvas.rs）。应用的代码在 Worker 里的 WASM 引擎中跑，只交来
// “有哪些图形、怎么画”的单子；这里照单子画，动画、拖动、按下的样子也在这里算，当场就有反应。
//
// 单子不可信：图形的种类、画图的指令只认列出来的，数要是有限的，个数、长度都有上限，文字照样转义。
// 应用只能画在自己的框里；没有回应就拆掉；看不见时停着。它发出的操作和点按钮一样走 `act`，
// 而且要用户碰过才发得出去。

import { button, escape, feel, fill, h, u } from "/dom.js";
import { WORDS as WHY } from "/pictures.js";

const MAX = { nodes: 1000, commands: 20000, height: 4000, batch: 1048576, images: 300, text: 500, path: 20000, sends: 10 };
/** 一块画布最多多少个点；高的、清楚的屏幕上画得粗一点。 */
const PIXELS = 12e6;
/** 留着的图一共最多多少个点。 */
const KEPT = 12e6;
/** 图形画到自己框外的影子。 */
const PAD = 36;
/** 多久没有回应就拆掉；打开时可以久一些。 */
const PATIENCE = 1500;
const OPENING = 10000;
/** 用户碰一下，最多发出几个操作。 */
const CREDIT = 5;
const MEMORY = 64 << 20;
/** 画得比这大（屏幕上的点），就取大图；和 ui/picture.rs 的缩略图一样大。 */
const SMALL = 480;

const METHODS = new Set(["beginPath", "closePath", "moveTo", "lineTo", "quadraticCurveTo", "bezierCurveTo", "arc", "arcTo", "ellipse", "rect",
  "roundRect", "fill", "stroke", "clip", "fillRect", "strokeRect", "clearRect", "translate", "rotate", "scale", "setLineDash"]);
const NUMBERS = new Set(["lineWidth", "globalAlpha", "shadowBlur", "shadowOffsetX", "shadowOffsetY", "lineDashOffset"]);
const WORDS = { lineCap: ["butt", "round", "square"], lineJoin: ["bevel", "round", "miter"] };
const HUES = ["red", "orange", "amber", "green", "teal", "blue", "indigo", "purple", "pink", "brown", "gray"];
const COLORS = { bg: "--bg", surface: "--surface", sunken: "--sunken", ink: "--ink", muted: "--muted", faint: "--faint", line: "--line", accent: "--accent", accentInk: "--accent-ink", accentSoft: "--accent-soft", bad: "--bad", badSoft: "--bad-soft" };
const MOVES = ["x", "y", "w", "h", "scale", "rotate", "opacity"];
const EASE = {
  out: (t) => 1 - (1 - t) ** 3,
  linear: (t) => t,
  inout: (t) => (t < 0.5 ? 4 * t ** 3 : 1 - (-2 * t + 2) ** 3 / 2),
  spring: (t) => 1 - Math.exp(-6 * t) * Math.cos(9 * t) * (1 - t),
};

const num = (v, or = 0) => (typeof v === "number" && Number.isFinite(v) ? Math.max(-1e5, Math.min(1e5, v)) : or);
const within = (v, low, high) => Math.max(low, Math.min(high, v));
const said = (v, max) => escape(String(v ?? "").slice(0, max));
const isObject = (v) => v !== null && typeof v === "object" && !Array.isArray(v);

// ---------- 照指令画 ----------

function paint(g, v) {
  if (typeof v === "string") return v.slice(0, 100);
  const at = (a, n) => Array.from({ length: n }, (_, i) => num(a[i]));
  try {
    const p = Array.isArray(v?.linear) ? g.createLinearGradient(...at(v.linear, 4)) : g.createRadialGradient(...at(v.radial, 6));
    for (const [where, color] of v.stops.slice(0, 30)) p.addColorStop(within(num(where), 0, 1), String(color));
    return p;
  } catch {
    return "transparent";
  }
}

const breaks = new Map();
/** 按宽度分行：汉字哪里都能断，别的按词；最后一行放不下就省略。 */
function lines(g, text, width, max) {
  const key = `${g.font}|${width}|${max}|${text}`;
  const known = breaks.get(key);
  if (known) return known;
  const out = [];
  let line = "";
  const parts = text.match(/\n|[\u2e80-\uffff]|[^\S\n]+|[^\s\u2e80-\uffff]+/g) ?? [];
  for (const [i, part] of parts.entries()) {
    if (part !== "\n" && g.measureText(line + part).width <= width) {
      line += part;
      continue;
    }
    if (out.length === max - 1) {
      let rest = [...line, ...parts.slice(i).join("")].slice(0, 200);
      while (rest.length > 0 && g.measureText(`${rest.join("")}…`).width > width) rest = rest.slice(0, -1);
      // 一个字都放不下时（多半是钟面上的 12 这种），宁可超出一点也不能只剩省略号；长的仍要看得出没有写完
      const all = [...line, ...parts.slice(i).join("")];
      line = rest.length > 0 ? `${rest.join("")}…` : all.length > 4 ? `${all.slice(0, 4).join("")}…` : all.join("");
      break;
    }
    if (line) out.push(line.trimEnd());
    line = part.trimStart();
  }
  out.push(line);
  if (breaks.size > 3000) breaks.clear();
  breaks.set(key, out);
  return out;
}

function write(g, theme, [text, x, y, given]) {
  const o = isObject(given) ? given : {};
  const size = within(num(o.size, 15), 4, 200);
  const width = num(o.width);
  g.save();
  g.font = `${within(num(o.weight, 400), 100, 900)} ${size}px ${theme.font}`;
  g.fillStyle = typeof o.color === "string" ? o.color.slice(0, 100) : theme.ink;
  g.textAlign = ["center", "right"].includes(o.align) ? o.align : "left";
  g.textBaseline = o.middle ? "middle" : "top";
  const shown = said(text, MAX.text);
  const all = width > 0 ? lines(g, shown, width, within(num(o.lines, 1), 1, 50)) : [shown];
  // 给了 width 时，居中、靠右都是在 x 到 x+width 这一段里
  const left = num(x) + (width > 0 ? { left: 0, center: 0.5, right: 1 }[g.textAlign] * width : 0);
  const high = size * 1.4;
  const top = num(y) - (o.middle ? ((all.length - 1) * high) / 2 : 0);
  all.forEach((l, i) => g.fillText(l, left, top + i * high));
  g.restore();
}

function trace(g, [d, o]) {
  if (!isObject(o)) return;
  const p = new Path2D(String(d).slice(0, MAX.path));
  if (o.fill) {
    g.fillStyle = paint(g, o.fill);
    g.fill(p, "evenodd");
  }
  if (o.stroke) {
    g.strokeStyle = paint(g, o.stroke);
    g.lineWidth = num(o.width, 1);
    g.stroke(p);
  }
}

/** 一张图片。`shot`：{ img, state, enough(要多大) }；没有就由系统写明原因，应用不知道。 */
function place(g, theme, shot, [, x, y, w, high, given]) {
  const [left, top, wide, tall] = [num(x), num(y), num(w), num(high)];
  if (!shot || !(wide > 0 && tall > 0)) return;
  const m = g.getTransform();
  shot.enough(Math.max(wide * Math.hypot(m.a, m.b), tall * Math.hypot(m.c, m.d)));
  const { img, state } = shot;
  if (img) {
    const [a, b] = [img.naturalWidth, img.naturalHeight];
    const cover = isObject(given) && given.fit === "cover";
    const k = (cover ? Math.max : Math.min)(wide / a, tall / b);
    const [sw, sh] = [Math.min(a, wide / k), Math.min(b, tall / k)];
    const [dw, dh] = [sw * k, sh * k];
    g.drawImage(img, (a - sw) / 2, (b - sh) / 2, sw, sh, left + (wide - dw) / 2, top + (tall - dh) / 2, dw, dh);
    return;
  }
  g.save();
  g.fillStyle = theme.sunken;
  g.fillRect(left, top, wide, tall);
  const why = WHY[state];
  if (why) write(g, theme, wide > 80 && tall > 24 ? [why, left + 4, top + tall / 2, { width: wide - 8, align: "center", middle: true, size: 13, color: theme.muted }]
    : ["×", left, top + tall / 2, { width: wide, align: "center", middle: true, size: Math.min(20, tall), color: theme.muted }]);
  g.restore();
}

function perform(g, theme, commands, shots) {
  let depth = 0;
  for (const c of commands) {
    if (!Array.isArray(c)) continue;
    const [name, ...a] = c;
    if (name === "text") write(g, theme, a);
    else if (name === "path") trace(g, a);
    else if (name === "image") place(g, theme, shots.get(a[0]), a);
    else if (name === "save") {
      depth++;
      g.save();
    } else if (name === "restore") {
      if (depth > 0) {
        depth--;
        g.restore();
      }
    } else if (METHODS.has(name)) {
      const given = a.slice(0, 9).map((v) => (typeof v === "boolean" ? v : Array.isArray(v) ? v.slice(0, 8).map((n) => Math.abs(num(n))) : num(v)));
      try {
        g[name](...given);
      } catch {
        // 半径是负的之类，这一笔不画
      }
    } else if (name === "fillStyle=" || name === "strokeStyle=") g[name.slice(0, -1)] = paint(g, a[0]);
    else if (name === "shadowColor=") g.shadowColor = String(a[0]).slice(0, 100);
    else if (typeof name === "string" && name.endsWith("=")) {
      const key = name.slice(0, -1);
      if (NUMBERS.has(key)) g[key] = key === "shadowBlur" ? within(num(a[0]), 0, 60) : num(a[0]);
      else if (Object.hasOwn(WORDS, key) && WORDS[key].includes(a[0])) g[key] = a[0];
    }
  }
  while (depth-- > 0) g.restore();
}

/** 交给应用的外观：全是能直接用的颜色和数。 */
function themeAt(e, calm) {
  const probe = h("i", { hidden: true });
  const g = h("canvas", { width: "1", height: "1" }).getContext("2d", { willReadFrequently: true });
  e.append(probe);
  // light-dark()、color-mix() 画布不认，换算成 rgb
  const solid = (name) => {
    probe.style.color = `var(${name})`;
    g.clearRect(0, 0, 1, 1);
    g.fillStyle = "#000";
    g.fillStyle = getComputedStyle(probe).color;
    g.fillRect(0, 0, 1, 1);
    const [r, green, b, a] = g.getImageData(0, 0, 1, 1).data;
    return `rgba(${r},${green},${b},${+(a / 255).toFixed(3)})`;
  };
  const out = Object.fromEntries(Object.entries(COLORS).map(([k, v]) => [k, solid(v)]));
  out.hues = Object.fromEntries(HUES.map((k) => {
    probe.className = `hue-${k}`;
    return [k, { solid: solid("--hue"), soft: solid("--hue-soft"), ink: solid("--hue-ink") }];
  }));
  const css = getComputedStyle(e);
  probe.remove();
  const [r, green, b] = out.surface.match(/\d+/g).map(Number);
  return { ...out, dark: r + green + b < 382, reduced: calm, radius: parseFloat(css.getPropertyValue("--radius")) || 20, font: css.fontFamily };
}

// ---------- 一块画布 ----------

const file = async (path) => {
  const r = await fetch(path);
  if (!r.ok) throw new Error("现在取不到画布的引擎");
  return r;
};
/** 引擎和 prelude 只取一次。 */
let engine;
const load = () => (engine ??= Promise.all([
  file("/engine.wasm").then((r) => r.arrayBuffer()),
  file("/canvas-prelude.js").then((r) => r.text()),
]).catch((e) => {
  engine = undefined;
  throw e;
}));
/** 页面只许从这一个地方开 Worker。 */
const policy = globalThis.trustedTypes?.createPolicy("canvas", { createScriptURL: () => "/canvas-worker.js" });
const worker = () => new Worker(policy ? policy.createScriptURL("") : "/canvas-worker.js");

/**
 * 在 `box` 里打开。`code()` 取应用的代码；`send(name, data)`：用户做完了一件事，返回收没收下；
 * `ended(原因)`：拆掉了，已经不能用。
 */
function start(box, { name, data, images, code, theme, pictures, send, ended }) {
  const canvas = h("canvas", { "aria-hidden": "true" });
  const over = h("div", { class: "ui-canvas-over" });
  fill(box, canvas, over);
  const g = canvas.getContext("2d");
  const nodes = new Map();
  const controls = new Map();
  const downs = new Map();
  const pressing = new Set();
  let order = [];
  let [w, height, dpr] = [0, 200, 1];
  let running = null;
  let dead = false;
  let ready = false;
  /** 已经画过一次：之后新出现的才有动画 */
  let opened = false;
  let seen = true;
  let hidden = false;
  let frames = false;
  let dirty = true;
  let raf = 0;
  let last = 0;
  let events = [];
  let [seq, waiting, since] = [0, 0, 0];
  let credit = 0;
  let touchedAt = -Infinity;
  let followedAt = -Infinity;
  let kept = 0;
  let count = 0;
  /** 应用起的名字 → 图片。代码只知道名字；取到没有、多大，都不告诉它。 */
  const shots = new Map();
  const end = new AbortController();
  const listen = (e, type, f, more) => e.addEventListener(type, f, { signal: end.signal, ...more });

  const stop = (why) => {
    if (dead) return;
    dead = true;
    running?.terminate();
    cancelAnimationFrame(raf);
    clearInterval(watch);
    size.disconnect();
    view.disconnect();
    end.abort();
    pictures.release(box);
    if (why !== undefined) ended(why);
  };

  // ---- 和应用的代码说话 ----

  const envNow = () => ({ data, theme: { ...theme, font: undefined }, width: w, height, now: Date.now() });
  const flush = () => {
    if (!ready || waiting || events.length === 0) return;
    waiting = ++seq;
    since = performance.now();
    running.postMessage({ seq, events: JSON.stringify(events) });
    events = [];
  };
  /** 上一批还没答完就先攒着；移动只留最新的，帧的时间加起来。 */
  const tell = (e) => {
    if (dead) return;
    if (["move", "drag", "follow", "frame"].includes(e.type)) {
      const i = events.findIndex(([, x]) => x.type === e.type && x.id === e.id);
      if (i >= 0) {
        if (e.type === "frame") e.dt = Math.min(0.1, e.dt + events[i][1].dt);
        events.splice(i, 1);
      }
    }
    if (events.length < 200) events.push(["event", e]);
    flush();
  };
  const inform = (again = false) => {
    if (dead || !ready) return;
    const before = events.find(([what]) => what === "env");
    events = events.filter(([what]) => what !== "env");
    events.push(["env", envNow(), again || !!before?.[2]]);
    flush();
  };

  // ---- 图片 ----

  /** 向核心要用得着的几张，见 pictures.js；每次重画都会再问还能不能看。 */
  const ask = () => pictures.hold(box, [...shots.values()].filter((s) => s.used), arrived);
  function show(next) {
    for (const name of shots.keys()) if (!Object.hasOwn(next, name)) shots.delete(name);
    for (const [name, path] of Object.entries(next)) {
      if (shots.get(name)?.path === path) continue;
      const s = { path, large: false, used: false, state: "wait" };
      s.enough = (points) => {
        const large = s.large || points > SMALL;
        if (s.used && s.large === large) return;
        [s.used, s.large] = [true, large];
        // 正在画，画完再要
        queueMicrotask(() => !dead && shots.get(name) === s && (ask(), arrived()));
      };
      shots.set(name, s);
    }
    repaint(shots);
    ask();
  }
  function arrived() {
    const changed = new Set();
    for (const [name, s] of shots) {
      if (!s.used) continue;
      let now = pictures.look(s);
      // 大的还没到，先用小的
      if (s.large && now.state === "wait") now = { ...now, url: pictures.look({ ...s, large: false }).url };
      if (now.state !== s.state) changed.add(name);
      s.state = now.state;
      if (now.url === s.url) continue;
      s.url = now.url;
      if (!now.url) {
        s.img = null;
        changed.add(name);
        continue;
      }
      const img = new Image();
      const mine = () => !dead && shots.get(name) === s && s.url === now.url;
      img.onload = () => {
        if (!mine()) return;
        s.img = img;
        repaint(new Set([name]));
      };
      img.onerror = () => {
        if (!mine()) return;
        [s.img, s.state] = [null, "unreadable"];
        repaint(new Set([name]));
      };
      img.src = now.url;
    }
    if (changed.size > 0) repaint(changed);
  }
  /** 画着这几张的图形重新画。`names`：能用 has 查的。 */
  function repaint(names) {
    for (const n of nodes.values()) {
      if (!n.images?.some((x) => names.has(x))) continue;
      forget(n);
      access(n);
      dirty = true;
    }
    want();
  }
  /** 看不见的人也要知道图片没有出来。 */
  const lost = (n) => {
    const s = n.images?.map((x) => shots.get(x)).find((x) => WHY[x?.state]);
    return s ? `（${WHY[s.state].startsWith("图片") ? "" : "图片"}${WHY[s.state]}）` : "";
  };

  const drop = (id) => {
    const e = controls.get(id);
    controls.delete(id);
    (e?.localName === "input" ? e.form : e)?.remove();
  };

  function access(n) {
    const p = n.p;
    const kind = isObject(p.input) ? "input" : p.label ? (p.tap || p.drag || p.pointer ? "button" : "span") : null;
    let e = controls.get(n.id);
    if (e && e.localName !== kind) {
      drop(n.id);
      e = undefined;
    }
    if (!kind) return;
    if (!e) {
      e = h(kind, kind === "button" ? { type: "button" } : kind === "span" ? { role: "img" } : { class: "ui-canvas-input", maxlength: String(MAX.text) });
      controls.set(n.id, e);
      // 回车算不算提交由浏览器判断：选字时的不算，而手机键盘上写英文时一直像在选字
      over.append(kind === "input" ? h("form", { class: "ui-canvas-form" }, e) : e);
      if (kind === "button") {
        // 看不见屏幕的人和键盘用它；鼠标、手指点的是画布
        e.addEventListener("click", () => {
          touched();
          tell({ type: "tap", id: n.id, x: n.x + n.w / 2, y: n.y + n.h / 2 });
        });
        for (const type of ["keydown", "keyup"]) e.addEventListener(type, (x) => key(x, n.id));
      }
      if (kind === "input") {
        const say = (type) => tell({ type, id: n.id, value: e.value.slice(0, MAX.text) });
        e.addEventListener("input", () => {
          touched();
          say("input");
        });
        e.addEventListener("keydown", (x) => {
          x.stopPropagation();
          if (!x.isComposing && x.key === "Escape") tell({ type: "cancel", id: n.id });
        });
        e.form.addEventListener("submit", (x) => {
          x.preventDefault();
          touched();
          say("submit");
        });
        e.addEventListener("blur", () => !dead && e.isConnected && say("blur"));
      }
    }
    if (kind === "input") {
      const { value, placeholder, focus } = p.input;
      e.placeholder = said(placeholder, 100);
      if (typeof value === "string" && value !== n.value) {
        n.value = value;
        e.value = value.slice(0, MAX.text);
      }
      // 用户刚碰过才给焦点：不然一打开就弹出键盘
      if (focus && !n.focused && performance.now() - touchedAt < 1000) e.focus({ preventScroll: true });
      n.focused = true;
    }
    e.setAttribute("aria-label", said(p.label ?? p.input?.placeholder ?? "", 200) + lost(n));
    Object.assign(e.style, { left: `${n.to.x}px`, top: `${n.to.y}px`, width: `${Math.max(0, n.to.w)}px`, height: `${Math.max(0, n.to.h)}px` });
  }

  const forget = (n) => {
    if (!n.bitmap) return;
    kept -= n.bitmap.width * n.bitmap.height;
    n.bitmap = null;
  };
  const tween = (n, from, ms, curve, now) => {
    // 上一段还没走完的，这一段接着走：不然只变了高时，挪到一半的就停在那里
    for (const k in n.tween?.from) from[k] ??= n[k];
    n.tween = { from, ms: Math.min(20000, ms), ease: Object.hasOwn(EASE, curve) ? EASE[curve] : EASE.out, at: now };
    Object.assign(n, from);
  };

  function put(id, props, commands, now) {
    if (typeof id !== "string") throw new Error("图形的 id 不是文字");
    let n = nodes.get(id);
    const fresh = !n;
    if (fresh) {
      if (nodes.size >= MAX.nodes) throw new Error(`图形超过 ${MAX.nodes} 个`);
      n = { id, p: {}, to: {}, commands: [], press: 0, at: count++ };
      nodes.set(id, n);
    }
    if (isObject(props)) {
      const old = n.p;
      const p = props;
      n.p = p;
      const to = { x: num(p.x), y: num(p.y), w: num(p.w), h: num(p.h), scale: num(p.scale, 1), rotate: num(p.rotate), opacity: within(num(p.opacity, 1), 0, 1) };
      const moved = MOVES.filter((k) => fresh || to[k] !== n.to[k]);
      if (moved.includes("w") || moved.includes("h")) forget(n);
      n.to = to;
      const ms = theme.reduced ? 0 : num(p.ease, p.follow || frames ? 0 : 220);
      if (fresh) {
        Object.assign(n, to);
        if (ms > 0 && opened) tween(n, { scale: to.scale * 0.92, opacity: 0 }, ms, "out", now);
      } else if (p.follow) {
        // 手指正在动时，位置跟着手指；停下来才听应用的（它用键盘挪）
        const mine = now - followedAt < 300;
        for (const k of moved) if (!mine || k !== p.follow) n[k] = to[k];
        n.to[p.follow] = n[p.follow];
      } else if (!n.held && moved.length > 0) {
        if (ms > 0) tween(n, Object.fromEntries(moved.map((k) => [k, n[k]])), ms, p.curve, now);
        else {
          for (const k of [...moved, ...Object.keys(n.tween?.from ?? {})]) n[k] = to[k];
          n.tween = null;
        }
      }
      if (fresh || p.z !== old.z) order = null;
    }
    if (Array.isArray(commands)) {
      n.commands = commands;
      n.images = commands.filter((c) => c?.[0] === "image").map((c) => c[1]);
      // 字、影子、图片画起来慢，先画好留着
      n.heavy = commands.length > 12 || n.images.length > 0 || commands.some((c) => c?.[0] === "text" || c?.[0] === "shadowBlur=");
      forget(n);
    }
    if (isObject(props) || n.images?.length > 0) access(n);
    dirty = true;
  }

  function receive(text) {
    if (text.length > MAX.batch) throw new Error(`一次要画的超过 ${MAX.batch >> 10} KB`);
    const answer = JSON.parse(text);
    if (answer.done === undefined) throw new Error(answer.failed ?? answer.input_error ?? "没有结果");
    const b = answer.done;
    if (!isObject(b)) return;
    const now = performance.now();
    if (b.frames !== undefined) frames = b.frames === true;
    if (b.height !== undefined) {
      height = Math.round(within(num(b.height, height), 1, MAX.height));
      fit();
    }
    for (const id of b.remove) {
      const n = nodes.get(id);
      if (!n) continue;
      forget(n);
      nodes.delete(id);
      drop(id);
      order = null;
      dirty = true;
    }
    for (const [id, props, commands] of b.put) put(id, props, commands, now);
    let [total, pictured] = [0, 0];
    for (const n of nodes.values()) {
      total += n.commands.length;
      pictured += n.images?.length ?? 0;
    }
    if (pictured > MAX.images) throw new Error(`画的图片超过 ${MAX.images} 处`);
    if (total > MAX.commands) throw new Error(`画图的指令超过 ${MAX.commands} 条`);
    order ??= [...nodes.values()].sort((a, c) => num(a.p.z) - num(c.p.z) || a.at - c.at);
    // 放下的，去应用说的位置；没有换位置就滑回去
    for (const n of nodes.values()) {
      if (!n.settle || n.settle > waiting) continue;
      n.settle = 0;
      tween(n, { x: n.x, y: n.y }, theme.reduced ? 1 : 240, "out", now);
    }
    opened = true;
    for (const [what, given] of b.send.slice(0, MAX.sends)) {
      // 用户没有碰过，就不是用户做的
      if (credit <= 0) continue;
      credit--;
      if (!send(String(what), given)) inform(true);
    }
    want();
  }

  // ---- 每一帧 ----

  const paused = () => document.hidden || !seen;
  const want = () => {
    if (!raf && !dead && !paused()) raf = requestAnimationFrame(tick);
  };
  /** 又看得见了。 */
  const wake = () => {
    if (paused()) {
      hidden = true;
      return;
    }
    if (hidden) tell({ type: "resume" });
    hidden = false;
    last = 0;
    if (running) since = performance.now();
    want();
  };

  function tick(now) {
    raf = 0;
    const dt = last ? Math.min(0.05, (now - last) / 1000) : 1 / 60;
    let busy = frames;
    for (const n of nodes.values()) {
      if (!n.tween) continue;
      const { from, ms, ease, at } = n.tween;
      const t = within((now - at) / ms, 0, 1);
      for (const k in from) n[k] = t === 1 ? n.to[k] : from[k] + (n.to[k] - from[k]) * ease(t);
      if (t === 1) {
        n.tween = null;
        if (n.p.told) tell({ type: "arrived", id: n.id });
      }
      busy = true;
      dirty = true;
    }
    for (const n of pressing) {
      const to = +!!n.down;
      n.press = theme.reduced || Math.abs(to - n.press) < 0.02 ? to : n.press + (to - n.press) * (1 - Math.exp(-dt * 28));
      if (n.press === to) pressing.delete(n);
      busy = true;
      dirty = true;
    }
    if (frames) tell({ type: "frame", dt });
    for (const d of downs.values()) if (d.dragging && nudge(d, dt)) busy = true;
    if (dirty) {
      draw();
      // 测试和展示页靠它知道画好了
      if (opened) canvas.dataset.drawn = "";
      busy = true;
    }
    dirty = false;
    if (keep()) busy = true;
    last = busy ? now : 0;
    if (busy) want();
  }

  const scaled = (v) => Math.ceil((v + PAD * 2) * dpr);
  /** 没在变的先画好留成图，一帧只花几毫秒。返回还有没有没做的。 */
  function keep() {
    const began = performance.now();
    for (const n of order ?? []) {
      if (n.bitmap || !n.heavy || n.tween?.from.w !== undefined || n.tween?.from.h !== undefined) continue;
      const [a, b] = [scaled(n.w), scaled(n.h)];
      if (!(a > 0 && b > 0) || a * b > 2e6 || kept + a * b > KEPT) continue;
      if (performance.now() - began > 4) return true;
      const c = h("canvas", { width: String(a), height: String(b) });
      const x = c.getContext("2d");
      x.setTransform(dpr, 0, 0, dpr, PAD * dpr, PAD * dpr);
      perform(x, theme, n.commands, shots);
      n.bitmap = c;
      kept += a * b;
    }
    return false;
  }

  function draw() {
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, height);
    const all = order ?? [];
    for (const n of [...all.filter((x) => !x.held), ...all.filter((x) => x.held)]) {
      if (n.opacity <= 0 || n.x > w + PAD || n.y > height + PAD || n.x + n.w < -PAD || n.y + n.h < -PAD) continue;
      const lift = n.held && n.p.drag !== "now" ? 1 : 0;
      const scale = n.scale * (1 + 0.03 * lift) * (1 - Math.min(0.05, 3 / Math.max(20, n.w)) * n.press);
      g.save();
      g.globalAlpha = n.opacity * (1 - 0.12 * n.press);
      g.translate(n.x + n.w / 2, n.y + n.h / 2);
      g.rotate(n.rotate + 0.02 * lift);
      g.scale(scale, scale);
      g.translate(-n.w / 2, -n.h / 2);
      if (n.bitmap) g.drawImage(n.bitmap, -PAD, -PAD, n.bitmap.width / dpr, n.bitmap.height / dpr);
      else perform(g, theme, n.commands, shots);
      g.restore();
    }
  }

  // ---- 手指、鼠标、键盘 ----

  const touched = () => {
    credit = CREDIT;
    touchedAt = performance.now();
  };
  const where = (e) => {
    const r = canvas.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  const usable = (p) => p.tap || p.drag || p.pointer;
  const under = (x, y, which = usable) => (order ?? []).findLast((n) => which(n.p) && n.opacity > 0 && x >= n.x && x <= n.x + n.w && y >= n.y && y <= n.y + n.h);
  const middle = (n) => ({ id: n.id, x: n.x, y: n.y, cx: n.x + n.w / 2, cy: n.y + n.h / 2 });
  const press = (n, on) => {
    if (n.p.drag === "now" || !(n.p.tap || n.p.drag)) return;
    n.down = on;
    // 按下的那一帧就看得出来，不等组件
    if (on) n.press = Math.max(n.press, 0.5);
    pressing.add(n);
    want();
  };
  const grab = (d) => {
    d.dragging = true;
    clearTimeout(d.timer);
    d.n.tween = null;
    d.n.held = true;
    // 拿起来就不是按着了，不要半透明
    press(d.n, false);
    dirty = true;
    tell({ type: "grab", ...middle(d.n) });
    if (d.touch) feel("pick");
    want();
  };
  function follow(x, y) {
    for (const n of nodes.values()) {
      const axis = n.p.follow;
      if (axis !== "x" && axis !== "y") continue;
      n[axis] = axis === "x" ? within(x - n.w / 2, 0, Math.max(0, w - n.w)) : within(y - n.h / 2, 0, Math.max(0, height - n.h));
      n.to[axis] = n[axis];
      followedAt = performance.now();
      dirty = true;
      tell({ type: "follow", ...middle(n) });
      want();
    }
  }

  listen(canvas, "pointerdown", (e) => {
    if (e.button || dead) return;
    touched();
    const [x, y] = where(e);
    const n = under(x, y);
    follow(x, y);
    if (!n) return;
    const d = { n, x, y, dx: x - n.x, dy: y - n.y, touch: e.pointerType === "touch" };
    downs.set(e.pointerId, d);
    canvas.setPointerCapture(e.pointerId);
    if (n.p.pointer) tell({ type: "down", id: n.id, x, y, over: n.id });
    if (n.p.drag === "now") grab(d);
    // 手指要按住一下才拿起来，不然是在滚动页面
    else if (n.p.drag && d.touch) d.timer = setTimeout(() => downs.get(e.pointerId) === d && grab(d), 180);
    press(n, true);
  });
  // 玩着、拿着时，手指移动不滚动页面
  listen(canvas, "touchstart", (e) => {
    const [x, y] = where(e.changedTouches[0]);
    const holds = under(x, y, (p) => p.pointer || p.drag === "now") || [...nodes.values()].some((n) => n.p.follow);
    if (holds) e.preventDefault();
  }, { passive: false });
  listen(canvas, "touchmove", (e) => {
    if ([...downs.values()].some((d) => d.dragging)) e.preventDefault();
  }, { passive: false });
  listen(canvas, "contextmenu", (e) => downs.size > 0 && e.preventDefault());
  /** 拿着的跟着手指。 */
  function carry(d, x, y) {
    const { n } = d;
    if (n.p.axis !== "y") n.x = x - d.dx;
    if (n.p.axis !== "x") n.y = y - d.dy;
    if (n.p.inside) {
      n.x = within(n.x, 0, Math.max(0, w - n.w));
      n.y = within(n.y, 0, Math.max(0, height - n.h));
    }
    dirty = true;
    tell({ type: "drag", ...middle(n) });
    want();
  }
  /** 拖到屏幕上下边时，页面自己滚：手机上才拖得到下面几栏。 */
  function nudge(d, dt) {
    const edge = 90;
    const { clientX, clientY } = d.at ?? {};
    const by = clientY < edge ? clientY - edge : clientY > innerHeight - edge ? clientY - innerHeight + edge : 0;
    if (!by || d.n.p.inside || d.n.p.axis === "x") return false;
    const before = scrollY;
    scrollBy(0, by * dt * 9);
    if (scrollY === before) return false;
    carry(d, ...where({ clientX, clientY }));
    return true;
  }
  listen(canvas, "pointermove", (e) => {
    const [x, y] = where(e);
    const d = downs.get(e.pointerId);
    if (d) d.at = e;
    follow(x, y);
    if (!d) {
      const n = under(x, y);
      canvas.style.cursor = !n ? "" : n.p.drag ? "grab" : "pointer";
      return;
    }
    const { n } = d;
    const far = Math.hypot(x - d.x, y - d.y);
    if (n.p.drag && !d.dragging) {
      if (d.touch && far > 8) {
        clearTimeout(d.timer);
        press(n, false);
      } else if (!d.touch && far > 4) grab(d);
    }
    if (d.dragging) {
      canvas.style.cursor = "grabbing";
      carry(d, x, y);
    } else if (n.p.pointer) tell({ type: "move", id: n.id, x, y, over: under(x, y)?.id ?? null });
  });
  const up = (e) => {
    const d = downs.get(e.pointerId);
    if (!d) return;
    downs.delete(e.pointerId);
    clearTimeout(d.timer);
    const { n } = d;
    const [x, y] = where(e);
    const cancelled = e.type === "pointercancel";
    press(n, false);
    touched();
    if (d.dragging) {
      n.held = false;
      tell({ type: cancelled ? "back" : "drop", ...middle(n) });
      n.settle = events.length > 0 ? seq + 1 : seq;
    } else {
      if (n.p.pointer) tell({ type: "up", id: n.id, x, y, over: under(x, y)?.id ?? null });
      if (!cancelled && n.p.tap && Math.hypot(x - d.x, y - d.y) < 10) tell({ type: "tap", id: n.id, x, y });
    }
    canvas.style.cursor = "";
    dirty = true;
    want();
  };
  listen(canvas, "pointerup", up);
  listen(canvas, "pointercancel", up);
  function key(e, id = null) {
    if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey || ["Tab", "Escape", "Enter"].includes(e.key)) return;
    // 停在按钮上时，空格留给按钮
    if (e.key === " " && id) return;
    // 不然会滚动页面
    if (e.key.startsWith("Arrow") || e.key === " ") e.preventDefault();
    e.stopPropagation();
    if (e.type === "keydown") touched();
    tell({ type: "key", key: e.key, down: e.type === "keydown", repeat: e.repeat, id });
  }
  for (const type of ["keydown", "keyup"]) listen(box, type, (e) => e.target === box && key(e));

  // ---- 大小、看不看得见 ----

  function fit() {
    dpr = Math.min(3, devicePixelRatio || 1, Math.sqrt(PIXELS / Math.max(1, w * height)));
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(height * dpr);
    Object.assign(canvas.style, { width: `${w}px`, height: `${height}px` });
    for (const n of nodes.values()) forget(n);
    dirty = true;
  }
  const size = new ResizeObserver(([e]) => {
    const now = Math.round(e.contentRect.width);
    if (now < 1 || now === w) return;
    w = now;
    fit();
    inform();
    want();
  });
  const view = new IntersectionObserver(([e]) => {
    seen = e.isIntersecting;
    wake();
  });
  listen(document, "visibilitychange", wake);
  let beat = performance.now();
  const watch = setInterval(() => {
    const now = performance.now();
    // 页面自己停住的那段不算它的
    if (now - beat > 600) since += now - beat - 250;
    beat = now;
    // 离开了这一页
    if (!box.isConnected) return stop(null);
    if (waiting && !paused() && now - since > (ready ? PATIENCE : OPENING)) stop("它没有回应，已经停下");
  }, 250);

  // 取文件、取代码要多久不算它的
  waiting = ++seq;
  since = Infinity;
  Promise.all([load(), code()]).then(([[wasm, prelude], source]) => {
    if (dead) return;
    since = performance.now();
    running = worker();
    running.onerror = () => stop("画布的引擎打不开");
    running.onmessage = ({ data: m }) => {
      if (dead) return;
      try {
        receive(m.out);
      } catch (e) {
        stop(e.message);
        return;
      }
      waiting = 0;
      if (!ready) {
        ready = true;
        w = Math.round(box.clientWidth);
        fit();
        events = [["env", { ...envNow(), seed: crypto.getRandomValues(new Int32Array(1))[0] }, true]];
        size.observe(box);
        view.observe(box);
      }
      flush();
    };
    const job = { memory: MEMORY, message_bytes: MAX.batch, max_log: 0, max_log_line: 0, prelude, code: source, export: name, args: [] };
    running.postMessage({ seq, open: { wasm, job: JSON.stringify(job) } });
  }).catch((e) => stop(e.message));

  show(images);

  return {
    update(next, again, pictured) {
      if (JSON.stringify(pictured) !== JSON.stringify(images)) show(images = pictured);
      const changed = JSON.stringify(next) !== JSON.stringify(data);
      data = next;
      if (changed || again) inform(again);
    },
    restyle(next) {
      if (JSON.stringify(next) === JSON.stringify(theme)) return;
      theme = next;
      for (const n of nodes.values()) forget(n);
      dirty = true;
      inform();
      want();
    },
    stop,
  };
}

// ---------- 界面里的全部画布 ----------

/**
 * `code()` 取应用的代码；`act(a, {}, label, key)`：做一个操作；`enabled()`：现在能不能操作；
 * `busy`：还没做完的操作，按名字；`calm()`：要不要减少动态；`pictures`：取图片，见 pictures.js。
 */
export function canvases({ code, act, enabled = () => false, busy = new Map(), calm, pictures }) {
  /** 元素 → { v, key, live, asked 发过还没有收到结果, count } */
  const all = new Map();

  /** 放进页面、有了大小才打开：外观和宽度那时才知道。 */
  const waits = new ResizeObserver((sizes) => sizes.forEach(({ target: e, contentRect: r }) => {
    const one = all.get(e);
    if (!one || r.width < 1) return;
    waits.unobserve(e);
    if (!one.live) open(e, one);
  }));
  const open = (e, one) => {
    one.live = start(e, {
      name: one.v.name,
      data: one.v.data ?? null,
      images: one.v.images ?? {},
      pictures,
      code,
      theme: themeAt(e, calm()),
      send(name, data) {
        if (!act || !enabled()) return false;
        one.asked = true;
        act({ name, data }, {}, one.v.label, `${one.key}#${++one.count}`);
        return true;
      },
      ended(why) {
        one.live = null;
        // 离开了；再放回来时重新打开
        if (why === null) return waits.observe(e);
        return fill(e, h("div", { class: "ui-canvas-stopped", role: "status" }, h("strong", {}, "“", u(one.v.label), "”停下了"),
          h("p", {}, u(String(why).split("\n")[0].slice(0, 200))), button("重新打开", () => open(e, one))));
      },
    });
  };
  const restyle = () => all.forEach((one, e) => one.live?.restyle(themeAt(e, calm())));
  const queries = ["(prefers-color-scheme: dark)", "(prefers-reduced-motion: reduce)"].map((q) => matchMedia(q));
  queries.forEach((q) => q.addEventListener("change", restyle));

  return {
    /** 每次重画之后：打开新的，更新还在的，关掉没有了的。`list`：[元素, 部件, 名字] */
    settle(list) {
      const now = new Set(list.map(([e]) => e));
      for (const [e, one] of all) {
        if (now.has(e)) continue;
        one.live?.stop();
        waits.unobserve(e);
        all.delete(e);
      }
      for (const [e, v, key] of list) {
        // 启用前、停用后只能看
        e.inert = !act || !enabled();
        const one = all.get(e);
        if (!one) {
          const fresh = { v, key, live: null, asked: false, count: 0 };
          all.set(e, fresh);
          waits.observe(e);
          continue;
        }
        one.v = v;
        // 它发出的还没做完，数据还是旧的：等做完再给，不然刚拖过去的又跳回来
        if ([...busy.keys()].some((k) => k.startsWith(`${key}#`))) continue;
        one.live?.update(v.data ?? null, one.asked, v.images ?? {});
        one.asked = false;
      }
      restyle();
    },
    stop() {
      waits.disconnect();
      for (const one of all.values()) one.live?.stop();
      all.clear();
      queries.forEach((q) => q.removeEventListener("change", restyle));
    },
  };
}
