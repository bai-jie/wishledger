// 建页面元素。所有文字都只用文本节点，并且默认转义：界面上任何字段都可能来自应用、
// 文件名、网页、模型或 agent（约定见 crates/core/src/command.rs 开头）。

import { deceptive, invisible } from "/characters.js";
import { colors } from "/code-colors.js";
import { may, onlyThere } from "/guest.js";
import { moving, pull, small } from "/touch.js";

const within = (ranges, c) => {
  let lo = 0;
  let hi = ranges.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (c < ranges[mid][0]) hi = mid - 1;
    else if (c > ranges[mid][1]) lo = mid + 1;
    else return true;
  }
  return false;
};

const code = (c) =>
  ({ "\n": "\\n", "\r": "\\r", "\t": "\\t" })[c] ?? `\\u{${c.codePointAt(0).toString(16)}}`;

/** 一个字段变成一行：控制字符、双向控制符等写成看得见的样子。 */
export function escape(text) {
  let out = "";
  for (const c of String(text)) out += within(deceptive, c.codePointAt(0)) ? code(c) : c;
  return out;
}

/** 外来的文字，替用户放进输入框：换行统一，去掉控制字符、双向控制符这些看不见的。 */
export const plain = (text) => [...text.replace(/\r\n?|[\u2028\u2029]/g, "\n")]
  .filter((c) => c === "\n" || c === "\t" || !within(deceptive, c.codePointAt(0))).join("");

/** 给人逐字核对的文字，和 text.rs 的 exact 相同：每行一项，以及有没有看不见的字符。 */
export function exactLines(text) {
  const special = [...text].some((c) => c !== "\n" && within(invisible, c.codePointAt(0)));
  const lines = text.split("\n").map((l) => {
    let out = "";
    for (const c of l) {
      if (within(invisible, c.codePointAt(0))) out += code(c);
      else out += special && c === "\\" ? "\\\\" : c;
    }
    return out;
  });
  return { lines, special };
}

/**
 * 建一个元素。`onclick` 之类是函数，其余是属性；子项是元素、文字或数组，文字会转义。
 * `needs`：它是用来做哪个用户命令的。从别的设备来看、又不能做的（guest.js）：整张表单和输入框只能看，别的不显示。
 */
export function h(tag, props, ...children) {
  const { needs, ...all } = props ?? {};
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(all)) {
    if (v === undefined || v === null || v === false) continue;
    if (typeof v === "function") e.addEventListener(k.slice(2), v);
    else if (k === "value") e.value = v;
    else e.setAttribute(k, v === true ? "" : escape(v));
  }
  append(e, children);
  if (needs && !may(needs)) lock(e, tag);
  return e;
}
const inputs = ["input", "select", "textarea"];
function lock(e, tag) {
  if (inputs.includes(tag)) return e.setAttribute("disabled", "");
  if (tag !== "form") return e.setAttribute("hidden", "");
  const all = (which) => Element.prototype.querySelectorAll.call(e, which);
  for (const x of all(inputs.join())) x.setAttribute("disabled", "");
  for (const x of all("button")) x.setAttribute("hidden", "");
  add.call(e, h("p", { class: "hint" }, `${onlyThere("改")}。`));
}

// 表单里的字段名会盖住表单自己的方法（有个字段叫 append，form.append 就成了那个输入框），
// 字段名又由应用起，所以用原型上的方法。
const add = Element.prototype.append;
const clear = Element.prototype.replaceChildren;

export function append(e, children) {
  for (const c of [children].flat(Infinity)) {
    if (c === undefined || c === null || c === false) continue;
    add.call(e, c instanceof Node ? c : document.createTextNode(escape(c)));
  }
  return e;
}

export function fill(e, ...children) {
  clear.call(e);
  return append(e, children);
}

/** 正按着的，和从什么时候开始按；正在用输入法的输入框。 */
let pressed;
let composing;
/** 等着用户松手的。 */
let held = [];
const letGo = () => setTimeout(() => {
  pressed = undefined;
  for (const go of held.splice(0)) go();
});
for (const [name, f] of Object.entries({
  pointerdown: (e) => { if (e.button === 0) pressed = Date.now(); },
  pointerup: letGo,
  pointercancel: letGo,
  // 用空格键点按钮，松开才算
  keydown: (e) => { if (e.key === " " && !e.repeat && e.target.matches?.("button, summary, [type=checkbox]")) pressed = Date.now(); },
  keyup: letGo,
  compositionstart: (e) => { composing = e.target; },
  compositionend: () => { composing = undefined; },
})) document.addEventListener(name, f, true);
/** 按下去还没松开时换掉元素，这一下就没有反应；正在用输入法时，没选好的字就没了。按太久的不等。 */
const handsOn = () => (pressed && Date.now() - pressed < 3000) || (composing?.isConnected && document.activeElement === composing);
/** 等正按着的松开，按太久的不等。 */
const released = () => (pressed ? new Promise((go) => {
  held.push(go);
  setTimeout(go, Math.max(0, pressed + 3000 - Date.now()));
}) : undefined);
let put = false;
/** 上次问过以后，有没有因为用户正按着而没有画的：要再画一次。 */
export function putOff() {
  const was = put;
  put = false;
  return was;
}

/**
 * 一页可能同时有几次在取数据，回来的先后不一定。每次取之前要一个号，取完发现已经有更晚的一次（`late`）
 * 就不画：旧的回答不会盖掉新的。用户正按着、正在用输入法时也不画，过一会儿再来。`must`：用户刚做了什么，一定要画；被更晚的一次取代了，就由那一次来画。
 * 一定要画的，画之前 `await free()`：他可能已经按着下一个了，等他松手再换掉，那一下才有反应。
 */
export function turns() {
  let last = 0;
  let owed = false;
  return (must = false) => {
    const mine = ++last;
    owed ||= must;
    const late = () => {
      if (mine !== last) return true;
      if (owed || !handsOn()) return false;
      put = true;
      return true;
    };
    return { late, free: () => (owed ? released() : undefined), must: () => owed, drawn: () => { owed = false; } };
  };
}

const titleOf = (details) => details.querySelector("summary")?.textContent.replace(/\d+/g, "#");

/**
 * 重画一整页，用户正在用的留下。写了 `data-keep` 的，里面的表单改了还没保存、或它是展开着的，
 * 就原样搬到新的一页里同名的位置；名字里带上版本之类的，换了就不搬。别的展开着的照样展开。
 * 返回填过的有没有搬不过去的。`data-keep` 不写在表单上：见上面，字段名会盖住它的方法。
 */
export function refill(root, ...children) {
  const focus = document.activeElement;
  // 刚点进去还没填的，换成新的以后也让他接着填
  const place = root.contains(focus) && focus.getAttribute("name") && focus.closest("[data-keep]")?.dataset.keep;
  const changed = (e) => e.querySelector("form[data-changed]");
  const keep = [...root.querySelectorAll("[data-keep]")].filter((e) => changed(e) || e.open);
  const opened = new Set([...root.querySelectorAll("details[open]")].map(titleOf));
  fill(root, ...children);
  let lost = false;
  for (const old of keep) {
    const now = [...root.querySelectorAll("[data-keep]")].find((e) => e.dataset.keep === old.dataset.keep);
    if (now) now.replaceWith(old);
    else lost ||= !!changed(old);
    for (let e = now && old.closest("details"); e; e = e.parentElement.closest("details")) e.open = true;
    if (now && old.contains(focus)) focus.focus({ preventScroll: true });
  }
  for (const e of root.querySelectorAll("details:not([open])")) if (opened.has(titleOf(e))) e.open = true;
  // 原样放回的输入框，接着能打字
  if (root.contains(focus)) {
    if (document.activeElement !== focus) focus.focus({ preventScroll: true });
  } else if (place) {
    const now = [...root.querySelectorAll("[data-keep]")].find((e) => e.dataset.keep === place);
    now?.querySelector(`[name="${CSS.escape(focus.getAttribute("name"))}"]`)?.focus({ preventScroll: true });
  }
  return lost;
}

/** 同一块地方换着看几样：一排里选一个。`ways`：值和上面的字；`pick`：现在选的；`choose`：选了哪个。 */
export const segments = (label, name, ways, pick, choose) => h("div", { class: "segments", role: "radiogroup", "aria-label": label },
  ways.map(([v, text]) => h("label", {}, h("input", { type: "radio", name, value: v, checked: v === pick, onchange: () => choose(v) }), h("span", {}, text))));

/** 夹在系统的话中间的外来文字：隔离文字方向，免得把旁边的字挪位。 */
export const u = (text, cls) => h("bdi", { class: cls }, text);

/** 名称由应用自己写，编号才认得准，所以两个都显示。 */
export const named = (name, id) =>
  name && name !== id ? [u(name, "name"), " ", u(id, "id")] : u(id, "name");

/** 夹在中间的一长串空格会把后面的字挤远，标出来；平常的缩进不标。 */
export function withSpaces(line) {
  let before = "";
  return line.split(/( {4,}| +$)/).map((part, i) => {
    const indent = /^[+-]?$/.test(before) && part.length < 24;
    before += part;
    return i % 2 && !indent ? h("span", { class: "spaces", title: `${part.length} 个空格` }, part) : part;
  });
}

/** 路径、命令等要看准的一行文字。 */
export const exact = (text) => h("bdi", { class: "exact" }, withSpaces(escape(text)));

/**
 * 给一行转义好的字上色，字一个也不变。`marks` 是 code-colors.js 按原文 `raw` 给的位置；
 * `parts` 是这一行已经分成的几段，标出来的空格照旧。
 */
export function colored(raw, marks, parts = [escape(raw)]) {
  if (!marks?.length) return parts;
  let at = 0;
  let to = 0;
  const upTo = (n) => {
    to += escape(raw.slice(at, n)).length;
    at = n;
    return to;
  };
  const places = marks.map(([a, b, kind]) => [upTo(a), upTo(b), kind]);
  let here = 0;
  return parts.flatMap((part) => {
    const start = here;
    here += typeof part === "string" ? part.length : part.textContent.length;
    if (typeof part !== "string") return [part];
    const out = [];
    let done = start;
    while (places.length > 0 && places[0][0] < here) {
      const [a, b, kind] = places[0];
      const [from, end] = [Math.max(a, done), Math.min(b, here)];
      out.push(part.slice(done - start, from - start), h("span", { class: `code-${kind}` }, part.slice(from - start, end - start)));
      done = end;
      if (b > here) break;
      places.shift();
    }
    out.push(part.slice(done - start));
    return out;
  });
}

/**
 * 多行外来内容：每行单独一个元素，带行号，折行的部分看得出仍属于同一行。
 * `lang`：是代码（"ts"、"json"），上色；也可以是一个函数，由它给出各行的颜色。要用户批准的内容不上色。
 */
export function block(text, { diff = false, max = Infinity, lang } = {}) {
  const lines = String(text).replace(/\n$/, "").split("\n");
  const shown = lines.slice(0, max);
  const marks = typeof lang === "function" ? lang(String(text)) : lang && colors(String(text));
  const box = verbatim(shown.map(escape), diff, marks && ((parts, i) => colored(shown[i], marks[i], parts)));
  if (lines.length > max) {
    const more = h("button", {
      type: "button", class: "link",
      onclick: () => wrap.replaceWith(block(text, { diff, lang })),
    }, `共 ${lines.length} 行，全部显示`);
    const wrap = h("div", {}, box, more);
    return wrap;
  }
  return box;
}

/** 已经转义好的各行。`paint(分好的几段, 第几行)`：上色。 */
export function verbatim(lines, diff = false, paint = (parts) => parts) {
  // 开头的“--- 文件”“+++ 文件”不是改动
  const head = diff && lines[0]?.startsWith("--- ") && lines[1]?.startsWith("+++ ") ? 2 : 0;
  const kind = (l, i) => {
    if (!diff) return undefined;
    if (i < head) return "hunk";
    if (l.startsWith("+")) return "added";
    if (l.startsWith("-")) return "removed";
    return l.startsWith("@@") ? "hunk" : undefined;
  };
  return h("ol", { class: "verbatim", tabindex: "0", "aria-label": `内容，共 ${lines.length} 行` },
    lines.map((l, i) => h("li", { class: kind(l, i) }, h("span", {}, paint(withSpaces(l), i)))));
}

/** 已经转义好的各行，太长就先放开头，写明还有多少没显示。 */
export function clipped(lines, diff = false) {
  const LINES = 12, CHARS = 300;
  const size = (all) => all.reduce((n, l) => n + l.length, 0);
  const total = size(lines);
  // 只多一点就不收
  if (lines.length <= LINES + 4 && total <= CHARS * 1.5) return verbatim(lines, diff);
  const head = [];
  let room = CHARS;
  for (const l of lines.slice(0, LINES)) {
    if (room <= 0) break;
    head.push(l.length > room ? [...l].slice(0, room).join("") : l);
    room -= l.length;
  }
  const wrap = h("div", { class: "clipped" }, verbatim(head, diff),
    h("p", { class: "warning" }, "上面只是开头，还有 ", lines.length > head.length && `${lines.length - head.length} 行、`,
      `${(total - size(head)).toLocaleString("zh-CN")} 个字没有显示。`,
      button(`看全部${lines.length > 1 ? ` ${lines.length} 行` : ""}`, () => {
        const all = verbatim(lines, diff);
        wrap.replaceWith(all);
        all.focus({ preventScroll: true });
      }, { class: "link" })));
  return wrap;
}

/** 外来的话：只有一行就接在后面；多行的每行一段，左边有竖线，看得出从哪到哪都是对方说的。 */
export const inlineOrBlock = (text) => {
  const lines = String(text).trimEnd().split("\n");
  return lines.length > 1 ? h("div", { class: "prose" }, lines.map((l) => h("p", {}, l))) : u(lines[0]);
};

/** 应用出错的说明：后面跟着的调用栈是给开发者看的，收起来。 */
export const failure = (text) => {
  const [, what, stack] = /^([^]*?)\n+(\s*at [^]*)$/.exec(String(text)) ?? [null, text];
  return stack ? h("div", {}, inlineOrBlock(what), h("details", {}, h("summary", {}, "出错的位置"), block(stack, { max: 20 }))) : inlineOrBlock(what);
};

/**
 * 保存时，用户可能还在接着填：等结果之前先调用它，存好以后只清掉没再动过的。
 * 返回的函数：清掉交了的，说出后来有没有又填。
 */
export function handIn(...inputs) {
  const sent = inputs.map((i) => i.value);
  return () => {
    const more = inputs.filter((i, n) => i.value !== sent[n]);
    for (const i of inputs) if (!more.includes(i)) i.value = "";
    return more.length > 0;
  };
}

export function button(text, onclick, props = {}) {
  return h("button", { type: "button", onclick, ...props }, text);
}

/** 执行时按钮不可用，出错显示在按钮旁边。`waiting` 是执行较久时的说明。 */
export function action(text, f, props = {}, waiting = "正在执行…") {
  const note = h("span", { class: "action-note", role: "status" });
  const b = button(text, async (event) => {
    if (b.disabled || event.detail > 1) return;
    b.disabled = true;
    b.setAttribute("aria-busy", "true");
    fill(note);
    const timer = setTimeout(() => fill(note, waiting), 400);
    try {
      await f();
      clearTimeout(timer);
      fill(note);
    } catch (e) {
      clearTimeout(timer);
      fill(note, h("span", { class: "error-text" }, message(e)));
      feel("error");
    } finally {
      b.disabled = false;
      b.removeAttribute("aria-busy");
    }
  }, props);
  return h("span", { class: "action", needs: props.needs }, b, note);
}

export const message = (e) => {
  if (!e.code) console.error(e);
  return e.code ? e.message : "界面出错了，请刷新页面";
};

/** 弹出后这么久才能点，免得连点两下时第二下正好点在刚升起来的按钮上；不靠动画计时。 */
const RISE_MS = 350;
/** 对话框共用的：点遮罩、手机上往下拖，都等于取消；刚升起来时点的不算。`d` 每次 `showModal` 之前调用。 */
export function dismissable(d) {
  const since = performance.now();
  d.addEventListener("click", (e) => {
    const r = d.getBoundingClientRect();
    const outside = e.target === d && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom);
    if (small() && e.detail > 0 && performance.now() - since < RISE_MS) {
      e.preventDefault();
      e.stopPropagation();
    } else if (outside && e.detail > 0) d.close();
  }, true);
  pull(d, () => d, (_, how) => {
    // 从松手的地方，照松手时的速度接着往下
    if (moving()) [d.style.transitionDuration, d.style.transitionTimingFunction] = [`${how.duration}ms`, how.easing];
    d.style.transform = "";
    d.close();
  });
}
/** 关掉了的，等它退下去再拿掉；这时还看得见，但已经点不到。 */
export async function sink(d) {
  d.inert = true;
  await Promise.allSettled(d.getAnimations().map((a) => a.finished));
  d.remove();
}
/** 弹出对话框，关掉后调用 `closed`。手机上从底部升起。 */
export function raise(d, closed) {
  d.addEventListener("close", () => {
    closed?.();
    sink(d);
  });
  dismissable(d);
  document.body.append(d);
  d.showModal();
}

/** 说给手指听（phone.js）：done 做好了，error 没做成。 */
export const feel = (kind) => document.dispatchEvent(new CustomEvent("feel", { detail: kind }));

/** 要用户再确认一次的对话框。`body` 说清后果；返回是否同意。`told`：已经做完了，只是告诉他，没有“取消”。 */
export function confirm({ title, body, ok, danger = false, check, ready = () => true, told }) {
  return new Promise((resolve) => {
    const agreed = check && h("input", { type: "checkbox", onchange: () => { yes.disabled = !agreed.checked; } });
    const yes = button(ok, () => { if (ready()) d.close("yes"); }, { class: danger ? "danger" : "primary", disabled: !!check, autofocus: !!told });
    const d = h("dialog", { "aria-labelledby": "dialog-title" },
      h("h2", { id: "dialog-title" }, title),
      h("div", { class: "dialog-body" }, body),
      check && h("label", { class: "check" }, agreed, check),
      h("div", { class: "buttons" }, !told && button("取消", () => d.close(), { autofocus: true }), yes));
    raise(d, () => resolve(d.returnValue === "yes"));
  });
}

/** 一件事没做成，用户正等着它：弹出来说清楚怎么了、现在怎样、能做什么。原来的错误信息收着，能抄下来。返回要不要再试。 */
export function failed({ title, say, detail }) {
  feel("error");
  return new Promise((resolve) => {
    const d = h("dialog", { "aria-labelledby": "failed-title" },
      h("h2", { id: "failed-title" }, title),
      h("div", { class: "dialog-body" }, say.map((x) => h("p", {}, x)),
        detail && h("details", {}, h("summary", {}, "错误信息"), block(detail))),
      h("div", { class: "buttons" }, button("先不管", () => d.close()), button("再试一次", () => d.close("yes"), { class: "primary", autofocus: true })));
    raise(d, () => resolve(d.returnValue === "yes"));
  });
}

/** 一层层点进去选一个文件夹；返回选中的路径，取消则为 null。`list(folder)` 取一层。 */
export function chooseFolder(title, start, list) {
  return new Promise((resolve) => {
    let here;
    const where = h("div", { class: "folder-here", role: "status" });
    const rows = h("ul", { class: "folders" });
    const yes = button("选这个文件夹", () => d.close("yes"), { class: "primary", disabled: true });
    const open = async (folder) => {
      yes.disabled = true;
      let problem;
      try {
        here = await list(folder);
      } catch (e) {
        problem = h("p", { class: "error-text" }, message(e));
        // 原来填的打不开：从头选
        here ??= await list(null).catch(() => undefined);
      }
      fill(where, problem, here && ["现在在：", exact(here.folder)]);
      if (!here) return;
      yes.disabled = false;
      const row = (text, to) => h("li", {}, button(text, () => open(to), { class: "link" }));
      fill(rows,
        here.parent && row("↑ 上一级", here.parent),
        here.folders.map((n) => row(exact(n), `${here.folder.replace(/\/$/, "")}/${n}`)),
        here.folders.length === 0 && h("li", { class: "hint" }, "里面没有别的文件夹。"),
        here.more && h("li", { class: "hint" }, "太多，没有列全；可以直接填写路径。"));
      rows.scrollTop = 0;
    };
    const d = h("dialog", { "aria-labelledby": "folder-title" },
      h("h2", { id: "folder-title" }, title),
      where, rows,
      h("p", { class: "hint" }, "隐藏的文件夹和系统文件夹不列出来，应用也读不到。"),
      h("div", { class: "buttons" }, button("取消", () => d.close()), yes));
    raise(d, () => resolve(d.returnValue === "yes" && here ? here.folder : null));
    open(start || null);
  });
}

export const list = (items, cls) => h("ul", { class: cls }, items.map((i) => h("li", {}, i)));

export const field = (label, control, hint) =>
  h("label", { class: "field" }, h("span", { class: "label" }, label), control,
    hint && h("span", { class: "hint" }, hint));

export const empty = (title, ...rest) => h("div", { class: "empty" }, h("h2", {}, title), rest);

/** 做完一件事后跳到结果，`jump`：怎么跳，做完就不该再退回来的用 moves.js 的 `replace`；其间用户去过别的页面就不打扰（又回来了也一样），免得他正要点的东西被换掉。 */
export async function thenGo(f, where, jump = (to) => { location.hash = to; }) {
  let stayed = true;
  const left = () => { stayed = false; };
  addEventListener("hashchange", left);
  try {
    const to = where(await f());
    if (!stayed || to === location.hash) return;
    jump(to);
  } finally {
    removeEventListener("hashchange", left);
  }
  await untilNext();
}

/** 等新的一页换上来：其间按钮一直转着，不变回能点的样子。一直没换上就不等了。 */
export const untilNext = () => new Promise((done) => setTimeout(done, 3000));

/** 复制一段字；不能复制时选中 `shown`。`say`：怎么告诉用户。 */
export async function copy(text, shown, say = toast) {
  try {
    await navigator.clipboard.writeText(text);
    say("复制了");
  } catch {
    getSelection().selectAllChildren(shown);
    say("没能复制。已经选中了，请自己按复制的快捷键");
  }
}

/** 让浏览器存成文件。 */
export function download(name, parts, type) {
  const url = URL.createObjectURL(new Blob(parts, { type }));
  h("a", { href: url, download: name }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

let timer;
/** 页面底部的简短提示。 */
export function toast(text) {
  const box = document.getElementById("notice");
  clearTimeout(timer);
  // 和应用里做完一步的那一行（view.js）在同一个地方：后来的整条换掉先来的；要用户说知道了的不能换，让到它上面
  document.querySelector(".ui-result > .brief")?.remove();
  const told = document.querySelector(".ui-result > .ui-told");
  box.style.bottom = told ? `${Math.max(0, innerHeight - told.getBoundingClientRect().top) + 8}px` : "";
  fill(box, h("p", {}, text));
  feel("done");
  timer = setTimeout(() => fill(box), 6000);
}
/** 同一个地方要说别的了。 */
export function hush() {
  clearTimeout(timer);
  fill(document.getElementById("notice"));
}
