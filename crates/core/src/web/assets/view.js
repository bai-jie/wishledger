// 应用界面。外框（名称、状态、结果、可能发给谁）由系统画；框里的部件照应用的描述画，
// 种类固定，见 crates/core/src/ui/view.rs。应用的话都放在框里，或在前面写明是它说的。

import { run } from "/api.js";
import { action, button, empty, escape, fill, h, message, turns, u } from "/dom.js";
import { skipped } from "/apps.js";
import { cannotDraw, failedRun } from "/fix.js";
import { appStatus, appTitle, flags, notDone, status, tag } from "/words.js";

/** 列表先显示几条；两次自动重画至少隔多久。 */
const FIRST = 50;
const GAP = 2000;
/** 离上一下多久之内算同一次双击；连着勾几件事比这慢。 */
const DOUBLE = 350;
/** 夹在系统的话里的应用的字、角上的说明，最多多长、几条。 */
const LABEL = 40;
const SAYS = 100;
const LATE = 5;
/** 这几种错误是还没开始就拒绝了；其余的（断线、出错、找不到结果）不知道做没做。 */
const REFUSED = ["not_ready", "invalid", "stale"];

/**
 * 每个应用的操作排一队，按点的顺序做。离开这一页后排着的照样做，再回来还看得到、
 * 同一个操作不能重复点。`doing`：部件的名字 → 上面的字，最前面的是正在做的；`page`：正开着的那一页。
 */
const queues = new Map();
const queueOf = (id) => {
  if (!queues.has(id)) queues.set(id, { doing: new Map(), tail: Promise.resolve(), page: null });
  return queues.get(id);
};
let unsent = 0;
window.addEventListener("beforeunload", (e) => {
  // 关掉或刷新网页，还没发出去的就不会做了，让浏览器问一次
  if (unsent > 0) e.preventDefault();
});

const short = (s, n) => ([...s].length > n ? `${[...s].slice(0, n - 1).join("")}…` : s);
const line = (s, n) => u(short(s.split("\n")[0], n));

/** 用户已经离开那一页时，没做成的在角上说。大小有上限，挡不住整个页面，总能关掉。 */
function tellLater(...content) {
  let box = document.getElementById("late");
  if (!box) {
    box = h("div", { id: "late", role: "alert" }, button("知道了", () => box.remove(), { class: "link" }),
      h("ul", { tabindex: "0", "aria-label": "没有做成的操作" }));
    document.body.append(box);
  }
  const all = box.querySelector("ul");
  all.prepend(h("li", {}, content));
  if (all.children.length <= LATE) return;
  all.lastChild.remove();
  if (!box.querySelector(".hint")) box.append(h("p", { class: "hint" }, "更早的没有列出来，请看时间线。"));
}

/** 点得太快、没有算的一下，简短说一声。浮在页面上，不推动别的东西。 */
function tooFast() {
  document.getElementById("too-fast")?.remove();
  const box = h("div", { id: "too-fast", role: "status" }, "点得太快，这一下没有算。还要点的话，请再点一次。");
  document.body.append(box);
  setTimeout(() => box.remove(), 4000);
}

/** 只看、不能操作的一份，启用前看。 */
export const still = (view) => frame(painter({}).paint(view));

const frame = (content, name = "应用的界面") => h("section", { class: "app-ui", tabindex: "-1", "aria-label": name },
  h("p", { class: "app-ui-note" }, "以下内容由这个应用提供"),
  h("div", { class: "app-ui-body" }, content));

/** 把描述变成元素。填了一半的内容、展开的列表记在这里，重画时还在。 */
function painter({ act, busy = new Map() }) {
  const drafts = new Map();
  const opened = new Set();
  /** 正在画的部件在哪些列表的哪一条里 */
  let within = [];
  /** 元素 → 它是哪一条里的哪个部件 */
  const places = new WeakMap();
  /** 能获得焦点的元素 ↔ 它的名字，重画后按名字找回来 */
  let spots = new Map();

  const spot = (key, e) => {
    if (!spots.has(key)) spots.set(key, e);
    return e;
  };
  const place = (e, at, action, label, danger = false) => {
    places.set(e, { items: JSON.stringify(within), name: action.name, label, at, danger });
    return e;
  };
  const keyOf = (a) => JSON.stringify([a.name, a.data ?? null]);
  const each = (views, at) => views.map((v, i) => one(v, `${at}.${i}`));
  const text = (s, cls) => h("div", { class: `ui-text ${cls ?? ""}`, role: cls === "title" ? "heading" : undefined, "aria-level": cls === "title" ? "2" : undefined },
    s.split("\n").map((l) => h("p", {}, l)));

  function one(v, at) {
    switch (v.type) {
      case "column": return h("div", { class: "ui-column" }, each(v.children, at));
      case "row": return h("div", { class: "ui-row" }, each(v.children, at));
      case "card": return h("div", { class: "ui-card" }, v.title && text(v.title, "title"), each(v.children, at));
      case "text": return text(v.text, v.style);
      case "list": return items(v, at);
      case "button": return h("span", { class: "ui-button" }, spot(`b${keyOf(v.action)}`, place(button(v.label,
        () => act(v.action, {}, v.label, `b${keyOf(v.action)}`), { class: v.style, disabled: off(`b${keyOf(v.action)}`) }),
      at, v.action, v.label, v.style === "danger")));
      case "checkbox": return checkbox(v, at);
      case "form": return form(v, at);
      case "table": return table(v.columns, v.rows);
      case "chart": return chart(v);
      default: return h("p", { class: "error-text" }, "不认识的部件，请刷新页面");
    }
  }
  const off = (key) => !act || busy.has(key);

  function items(v, at) {
    if (v.items.length === 0) return h("p", { class: "ui-empty" }, v.empty);
    const all = opened.has(at) || v.items.length <= FIRST;
    const outer = within;
    const box = h("ul", { class: "ui-list" }, (all ? v.items : v.items.slice(0, FIRST)).map((i) => {
      within = [...outer, i.key];
      return h("li", { class: "ui-row" }, each(i.children, `${at}/${i.key}`));
    }));
    within = outer;
    if (all) return box;
    const more = button(`显示其余 ${v.items.length - FIRST} 条`, () => {
      opened.add(at);
      within = outer;
      const whole = items(v, at);
      within = [];
      wrap.replaceWith(whole);
      const next = whole.children[FIRST];
      next.setAttribute("tabindex", "-1");
      next.focus();
    }, { class: "link" });
    const wrap = h("div", { class: "ui-column" }, box, spot(`m${at}`, more));
    return wrap;
  }

  function checkbox(v, at) {
    const key = `b${keyOf(v.action)}`;
    const box = h("input", {
      type: "checkbox", checked: v.checked, disabled: off(key),
      onchange: () => act(v.action, { checked: String(box.checked) }, v.label, key),
    });
    return place(h("label", { class: "check ui-check" }, spot(key, box), h("span", {}, v.label)), at, v.action, v.label);
  }

  function form(v, at) {
    const key = `f${keyOf(v.action)}`;
    const typed = drafts.get(key) ?? drafts.set(key, new Map()).get(key);
    const inputs = v.fields.map((f) => {
      const keep = () => typed.set(f.name, input.value);
      const value = typed.get(f.name) ?? f.value ?? "";
      const props = { name: f.name, required: f.required, autocomplete: "off", disabled: !act };
      let input;
      if (f.kind === "select") {
        input = h("select", { ...props, onchange: keep },
          (!f.required || !f.value) && h("option", { value: "" }, f.required ? "请选择" : "（不选）"),
          f.options.map((o) => h("option", { value: o }, o)));
        input.value = value;
        // 填了一半时，选的那项没有了
        if (input.selectedIndex < 0) input.value = f.value ?? "";
      } else if (f.kind === "multiline") {
        input = h("textarea", { ...props, rows: "4", value, oninput: keep });
      } else {
        input = h("input", { ...props, type: f.kind, step: f.kind === "number" ? "any" : undefined, value, oninput: keep });
      }
      return [f, spot(`${key}/${f.name}`, input)];
    });
    const submit = (event) => {
      event.preventDefault();
      if (off(key)) return;
      act(v.action, Object.fromEntries(inputs.map(([f, i]) => [f.name, i.value])), v.submit, key);
    };
    return h("form", { class: "ui-form", onsubmit: submit },
      inputs.map(([f, i]) => h("label", { class: "field" },
        h("span", { class: "label" }, f.label, f.required && h("span", { class: "required" }, "（必填）")), i)),
      h("div", { class: "buttons" }, spot(key, place(h("button", { type: "submit", class: "primary", disabled: off(key) }, v.submit), at, v.action, v.submit))));
  }

  return {
    paint(view) {
      spots = new Map();
      return one(view, "0");
    },
    /** 焦点在哪，重画后放回去。 */
    remember() {
      const at = document.activeElement;
      const key = [...spots].find(([, e]) => e === at)?.[0];
      let range = null;
      try {
        range = key && [at.selectionStart, at.selectionEnd];
      } catch { /* 数字、日期没有光标位置 */ }
      return (elsewhere) => {
        if (!key) return;
        const e = spots.get(key);
        if (!e || e.disabled) return elsewhere?.focus({ preventScroll: true });
        e.focus({ preventScroll: true });
        if (range?.[0] != null) e.setSelectionRange(...range);
      };
    },
    /** 能点的元素是哪一条里的哪个部件。 */
    placeOf: (e) => places.get(e),
    disable(key) {
      if (spots.has(key)) spots.get(key).disabled = true;
    },
    /** 交上去的内容不再保留；其间又改过的留着。 */
    submitted(key, values) {
      const typed = drafts.get(key);
      for (const [k, v] of Object.entries(values)) if (typed?.get(k) === v) typed.delete(k);
    },
  };
}

function table(columns, rows) {
  return h("div", { class: "ui-table", tabindex: "0", role: "region", "aria-label": "表格" }, h("table", {},
    h("thead", {}, h("tr", {}, columns.map((c) => h("th", { scope: "col" }, c)))),
    h("tbody", {}, rows.map((r) => h("tr", {}, r.map((c) => h("td", { class: /^[-+¥$€]?[\d,. ]+%?$/.test(c) ? "number" : undefined }, c)))))));
}

const svg = (tag, props, text) => {
  const e = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(props)) e.setAttribute(k, v);
  if (text !== undefined) e.textContent = escape(text);
  return e;
};
const number = (n) => n.toLocaleString("zh-CN", { maximumFractionDigits: 6 });

/** 刻度：1、2、5 乘以 10 的几次方，包含 0。 */
function ticks(low, high) {
  const span = high - low || 1;
  if (!Number.isFinite(span)) return [low, high];
  const raw = span / 4;
  const power = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 5, 10].map((x) => x * power).find((x) => x >= raw) ?? raw;
  const out = [];
  for (let i = Math.floor(low / step); i <= Math.ceil(high / step) && out.length < 12; i++) out.push(i * step);
  return out;
}

/** 只有一组数的柱状图或折线图。每个点都能指着看，数字另有一张表。 */
function chart({ kind, title, points }) {
  const plot = h("div", { class: "ui-plot" });
  const top = points.reduce((a, b) => (b.value > a.value ? b : a), points[0]);
  const say = (p) => (p ? `${p.label}：${number(p.value)}` : "");
  const read = h("p", { class: "ui-readout" }, top && `最大 ${say(top)}`);
  const draw = (width) => {
    if (width < 80) return;
    const values = points.map((p) => p.value);
    const marks = ticks(Math.min(0, ...values), Math.max(0, ...values));
    const [low, high] = [marks[0], marks.at(-1)];
    const names = marks.map((t) => new Intl.NumberFormat("zh-CN", { notation: "compact", maximumSignificantDigits: 4 }).format(t));
    const left = Math.min(90, Math.max(...names.map((n) => n.length)) * 8 + 10);
    const [height, bottom, head] = [220, 194, 8];
    const slot = (width - left) / points.length;
    const x = (i) => left + slot * (i + 0.5);
    const y = (v) => bottom - ((v - low) / (high - low || 1)) * (bottom - head);
    const fit = Math.max(1, Math.ceil(points.length / Math.max(1, Math.floor((width - left) / 64))));
    const bar = Math.max(1, Math.min(36, slot - 2));
    const root = svg("svg", { viewBox: `0 0 ${width} ${height}`, width, height, role: "img", "aria-label": `${escape(title)}，共 ${points.length} 项` });
    marks.forEach((t, i) => root.append(
      svg("line", { x1: left, x2: width, y1: y(t), y2: y(t), class: t === 0 ? "base" : "grid" }),
      svg("text", { x: left - 6, y: y(t) + 4, "text-anchor": "end" }, names[i])));
    if (kind === "line") root.append(svg("polyline", { class: "stroke", points: points.map((p, i) => `${x(i)},${y(p.value)}`).join(" ") }));
    points.forEach((p, i) => {
      const [from, to] = [y(0), y(p.value)];
      const [t, size] = [Math.min(from, to), Math.abs(from - to)];
      const mark = kind === "bar"
        ? svg("path", { class: "mark", d: column(x(i) - bar / 2, bar, from, to, Math.min(4, bar / 2, size)) })
        : svg("circle", { class: points.length > 40 ? "mark dot far" : "mark dot", cx: x(i), cy: to, r: 4 });
      const area = svg("rect", { class: "area", x: left + slot * i, y: 0, width: slot, height: bottom });
      const on = (yes) => () => {
        mark.classList.toggle("on", yes);
        fill(read, yes ? say(p) : top && `最大 ${say(top)}`);
      };
      area.addEventListener("pointerenter", on(true));
      area.addEventListener("pointerleave", on(false));
      root.append(mark, area);
      if (i % fit === 0) root.append(svg("text", { x: x(i), y: 212, "text-anchor": "middle" }, short(p.label, Math.max(3, Math.floor((slot * fit) / 13)))));
    });
    plot.replaceChildren(root);
  };
  let last = 0;
  new ResizeObserver(([e]) => {
    const width = Math.floor(e.contentRect.width);
    if (width !== last) draw(last = width);
  }).observe(plot);
  return h("figure", { class: "ui-chart" }, h("figcaption", {}, title),
    points.length === 0 ? h("p", { class: "ui-empty" }, "还没有数据") : [read, plot,
      h("details", {}, h("summary", {}, "看数字"), table(["", "数值"], points.map((p) => [p.label, number(p.value)])))]);
}

/** 从基线长出来的柱子，只有末端是圆角。 */
function column(x, w, from, to, r) {
  const d = to < from ? 1 : -1;
  return `M${x},${from} V${to + d * r} Q${x},${to} ${x + r},${to} H${x + w - r} Q${x + w},${to} ${x + w},${to + d * r} V${from} Z`;
}

/**
 * 双击“删除”时，第一下做完、下面的移上来，第二下会删掉下一条。所以同一次双击的第二下，
 * 底下换成了别的东西就不算；危险的按钮，第二下一律不算。同一个按钮（下一页、加一）连点照常算，
 * 认的是在列表的哪一条里、哪个按钮，不看它带的数据。返回停止的函数。
 */
function guardDoubleClicks(root, placeOf) {
  const end = new AbortController();
  /** 上一次按下：什么时候、按在什么上面 */
  let last = { time: -Infinity, on: null };
  let before = last;
  const under = (e) => {
    const t = e.closest?.("button, a, summary, .ui-check");
    if (!t || !root.contains(t)) return null;
    return placeOf(t) ?? { items: "", name: t.tagName, label: t.textContent, at: "", danger: false };
  };
  const same = (a, b) => a && a.items === b.items && a.name === b.name && (a.label === b.label || (a.at !== "" && a.at === b.at));
  document.addEventListener("pointerdown", (e) => {
    before = last;
    last = { time: e.timeStamp, on: under(e.target) };
  }, { capture: true, signal: end.signal });
  root.addEventListener("click", (e) => {
    // detail 是连着点的第几下；键盘按的是 0
    if (e.detail < 2) return;
    const now = under(e.target);
    if (!now || (!now.danger && (same(before.on, now) || last.time - before.time > DOUBLE))) return;
    e.preventDefault();
    e.stopPropagation();
    tooFast();
  }, true);
  return () => end.abort();
}

export async function show(root, { id, reload }) {
  let info;
  try {
    info = await run("app_view", { app: id });
  } catch (e) {
    if (e.code !== "cannot_draw") throw e;
    const app = `#/app/${encodeURIComponent(id)}`;
    fill(root, h("a", { class: "back", href: "#/apps" }, "我的应用"),
      h("header", { class: "app-head" }, h("h1", {}, appTitle(id, id)), h("p", { class: "meta" }, h("a", { href: app }, "权限和设置"))),
      cannotDraw(id, message(e), button("再试一次", reload)));
    return { title: `应用“${escape(id)}”` };
  }
  let seen;
  let broken = false;
  let last = 0;
  let timer;
  let stopped = false;
  let composing = false;
  /** 正显示着的那一份；`info` 可能更新，但还没画出来 */
  let drawn;
  // 放在最后，贴着窗口底边：出现时不推动别的东西，接着点才不会点歪
  const result = h("div", { class: "ui-result", role: "status", tabindex: "-1" });
  const head = h("header", { class: "app-head" });
  const body = h("div", {});
  const foot = h("div", {});
  const queue = queueOf(id);
  const begin = turns();
  const paint = painter({ act, busy: queue.doing });
  const unguard = guardDoubleClicks(root, paint.placeOf);

  function draw(force) {
    const now = JSON.stringify(info);
    if (force || now !== seen) redraw(now);
  }

  function redraw(now) {
    const before = seen && drawn;
    seen = now;
    drawn = info;
    if (before?.enabled !== info.enabled || before?.name !== info.name) {
      fill(head, h("h1", {}, appTitle(info.name, info.app)),
        h("p", { class: "meta" }, status(appStatus[info.enabled ? "enabled" : "disabled"]),
          h("a", { href: `#/app/${encodeURIComponent(id)}` }, "权限和设置"),
          h("a", { href: `#/timeline?app=${encodeURIComponent(id)}` }, "它做过什么"),
          h("a", { href: `#/wish?app=${encodeURIComponent(id)}` }, "修改它")),
        !info.enabled && h("p", { class: "risk" }, "它没有在启用，现在只能看，不能操作。"));
    }
    const back = paint.remember();
    const y = window.scrollY;
    let box;
    try {
      box = frame(paint.paint(info.view), `应用“${info.name}”的界面`);
    } catch (e) {
      return cannot(message(e), true);
    }
    if (!info.enabled) box.querySelectorAll("button:not(.link), input, select, textarea").forEach((e) => { e.disabled = true; });
    fill(body, box);
    back(box);
    window.scrollTo(0, y);
    fill(foot, info.sends_to.length > 0 && h("p", { class: "hint" },
      "按它的权限，在这里填的内容可能会发给：", info.sends_to.map((x, i) => [i > 0 && "、", u(x)]), "。"));
  }

  /** 正在选日期、下拉框或用输入法时换掉元素会打断用户。 */
  const picking = () => composing || (body.contains(document.activeElement) && document.activeElement.matches("select, input[type=date]"));

  async function refresh(own) {
    clearTimeout(timer);
    last = Date.now();
    const turn = begin(own);
    try {
      const next = await run("app_view", { app: id });
      if (stopped || turn.late()) return;
      info = next;
      const was = broken;
      broken = false;
      if (!turn.must() && picking()) return later();
      draw(turn.must() || was);
      turn.drawn();
    } catch (e) {
      if (stopped || turn.late() || e.code === "offline" || e.code === "logged-out") return;
      cannot(message(e), e.code === "cannot_draw");
    }
  }

  /** `its`：是应用画不出来，不是断线、没有启用等。 */
  function cannot(why, its) {
    // 出错后不自动反复试
    broken = true;
    seen = undefined;
    const again = action("再试一次", () => refresh(true));
    fill(body, its ? cannotDraw(id, why, again)
      : empty("它的界面现在画不出来", h("div", { class: "error-text" }, u(why)), again));
  }

  function later() {
    clearTimeout(timer);
    if (stopped || broken || document.hidden) return;
    timer = setTimeout(() => refresh(false), Math.max(50, last + GAP - Date.now()));
  }

  const link = (run_id, text) => h("a", { href: `#/timeline?run=${run_id}` }, text);
  const it = (text) => h("span", {}, "它说：", line(text, SAYS));
  const tell = (kind, ...content) => fill(result, h("div", { class: `ui-told ${kind}` }, content,
    button("知道了", () => fill(result), { class: "link" })));
  /** 没有正常做完时怎么说。 */
  const failure = (e) => (e.input_error
    ? [h("strong", {}, `${notDone(e)}：`), it(e.input_error)]
    : [h("strong", {}, "出错了。"), h("span", {}, "错误信息（可能是它写的）：", line(e.error, SAYS))]);
  const unknown = (e) => [h("strong", {}, "不知道有没有做完："), h("span", {}, u(message(e)), "。"),
    h("a", { href: `#/timeline?app=${encodeURIComponent(id)}` }, "去时间线核对")];

  function done(d) {
    const e = d.entry;
    const undo = action("撤销", async () => {
      const r = await run("undo_run", { run: e.run_id });
      tell(r.done.length > 0 ? "" : "bad", h("strong", {}, r.done.length > 0 ? "已撤销。" : "没有撤销成。"), skipped(r));
      await refresh(true);
    }, { class: "link" }, "正在撤销…");
    if (e.input_error || e.error) {
      return tell("bad", failure(e), " ",
        e.did && [h("span", {}, "账本里有：", u(e.summary.replace(/^没有变化，/, ""))), " ", e.undoable > 0 && undo],
        link(e.run_id, e.did ? "看做了什么" : "看详情"), " ", failedRun(e));
    }
    tell("", h("strong", {}, "✓ 做好了"), " ", e.app_says && [it(e.app_says), " "],
      e.flags.filter((f) => f !== "first_seen").map((f) => tag(flags[f])),
      e.undoable > 0 && undo, link(e.run_id, "看做了什么"));
  }

  /** 正在做哪个，后面还排着几个。 */
  function working() {
    const [first, ...more] = queue.doing.values();
    fill(result, h("div", { class: "ui-told" }, h("p", {}, "正在处理“", line(first, LABEL), "”",
      more.length > 0 && `，后面还排着 ${more.length} 个`, "…如果停住了，看看",
      h("a", { href: "#/approvals" }, "有没有等你批准的请求"))));
  }

  /** 正开着的这一页怎么更新；离开后换成再打开的那一页，或没有。 */
  const page = {
    working, done, tell,
    async renew(back) {
      await refresh(true);
      // 按钮禁用时焦点会丢
      if (back && !stopped && document.activeElement === document.body) back(body.firstChild);
    },
  };

  /** 一次一个，按点的顺序；等着的时候别的还能点。 */
  function act(a, values, label, key) {
    if (queue.doing.has(key)) return;
    const back = paint.remember();
    queue.doing.set(key, label);
    paint.disable(key);
    const { version, name } = drawn;
    unsent++;
    const late = (...content) => tellLater("应用“", line(name, LABEL), "”（", u(id), "）里，它写着“", line(label, LABEL), "”的操作：", content);
    queue.tail = queue.tail.then(async () => {
      unsent--;
      const slow = setTimeout(() => queue.page?.working(), 700);
      try {
        const d = await run("app_act", { app: id, version, action: a.name, data: a.data ?? null, values, label });
        clearTimeout(slow);
        if (!d.entry.input_error && !d.entry.error) paint.submitted(key, values);
        if (queue.page) queue.page.done(d);
        else if (d.entry.input_error || d.entry.error) late(failure(d.entry), " ", link(d.entry.run_id, "看详情"));
      } catch (e) {
        clearTimeout(slow);
        const what = REFUSED.includes(e.code) ? [h("strong", {}, "没有做："), u(message(e))] : unknown(e);
        if (queue.page) queue.page.tell("bad", what);
        else late(what);
      } finally {
        queue.doing.delete(key);
        await queue.page?.renew(queue.page === page && back);
      }
    });
  }

  root.addEventListener("compositionstart", () => { composing = true; });
  root.addEventListener("compositionend", () => { composing = false; });
  const visible = () => !document.hidden && later();
  document.addEventListener("visibilitychange", visible);
  fill(root, h("a", { class: "back", href: "#/apps" }, "我的应用"), head, body, foot, result);
  queue.page = page;
  draw(true);
  if (queue.doing.size > 0) working();
  return {
    title: `应用“${escape(info.name)}”`,
    changed: later,
    stop: () => {
      stopped = true;
      if (queue.page === page) queue.page = null;
      unguard();
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", visible);
    },
  };
}
