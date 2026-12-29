// 来回换页：走到了第几页、往哪边走、每一页离开时的样子和滚到哪里；安卓的返回手势也在这里。
// 只决定往哪边，怎么动在 effects.js。

import { hears, onPhone, shell } from "/api.js";
import { h } from "/dom.js";
import { glow } from "/effects.js";
import { glide, moving, small } from "/touch.js";

const main = document.getElementById("main");
/** 返回时先放出离开时的样子，再换成新的。别的页面里可能有密钥、要批准的内容，不留。 */
const KEEP = ["apps", "open", "app", "wish", "timeline", "me", "look"];
/** 位置不能动的：刚出现的按钮要过一会儿才能点。 */
export const STILL = ["approvals"];
/** 最多留几页的样子。 */
const MOST = 6;

let at = 0;
let page;
/** 上一下点的是哪种链接：导航（side）、返回（back）。 */
let via;
let replacing = false;
/** 第几页 → { y 滚到哪里, nodes 离开时的样子 } */
const left = new Map();

history.scrollRestoration = "manual";
const hash = () => (location.hash.length > 2 ? location.hash : "#/apps");

document.addEventListener("click", (e) => {
  const a = e.target.closest?.("a[href^='#']");
  // 在底栏上拖着松手，跟着来的那一下不算
  if (!a && e.target.id === "nav") return;
  via = !a ? undefined : a.closest("#nav") ? "side" : a.matches(".back, .app-bar > a") ? "back" : undefined;
  if (via !== "back" || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
  // 正是从那里来的：真的退回去，不在历史里再加一页
  if (at === 0 || history.state?.from !== a.getAttribute("href")) return;
  e.preventDefault();
  history.back();
}, true);

/** 换掉这一页，不能再退回来。多半是刚做成了什么，以前留的样子已经不对了，也不要。 */
export function replace(to) {
  for (const x of left.values()) x.nodes = undefined;
  replacing = true;
  location.replace(to);
}

/**
 * 到了一页。`now`：`name`，`tab` 是不是导航里的那几页；`done`：离开的那一页画完了。
 * 返回 `how`（forward、back、side、none）；退回来的还有当时的 `y` 和 `nodes`；`out`：手势还在把旧的移走，等它。
 */
export function arrive(now, done) {
  const link = via;
  via = undefined;
  const was = page;
  const state = history.state ?? {};
  page = { ...now, hash: hash(), entered: state.how };
  if (!was) {
    at = state.n ?? 0;
    history.replaceState({ ...state, n: at }, "");
    tell();
    return { how: "none" };
  }
  if (state.n === at) return { how: "none" };
  if (state.n === undefined) {
    const how = replacing ? was.entered : link ?? (was.tab && now.tab ? "side" : "forward");
    const from = replacing ? undefined : was.hash;
    if (!replacing) {
      keep(done);
      at += 1;
    }
    replacing = false;
    for (const n of [...left.keys()]) if (n >= at) left.delete(n);
    page.entered = how;
    history.replaceState({ n: at, how, from }, "");
    tell();
    return { how: how ?? "none" };
  }
  keep(done);
  const back = state.n < at;
  const how = (back ? was.entered : page.entered) === "side" ? "side" : back ? "back" : "forward";
  at = state.n;
  tell();
  const kept = back ? left.get(at) : undefined;
  for (const e of kept?.nodes ?? []) e.inert = true;
  return { how: hand?.out ? "none" : how, y: kept?.y, nodes: kept?.nodes, out: hand?.out };

  function keep(done) {
    const whole = done && small() && KEEP.includes(was.name);
    if (whole) for (const e of main.querySelectorAll("input[type=password]")) e.value = "";
    left.delete(at);
    left.set(at, { y: window.scrollY, nodes: whole ? [...main.children].filter((e) => !e.matches(".held-light")) : undefined });
    const full = [...left.values()].filter((x) => x.nodes);
    if (full.length > MOST) full[0].nodes = undefined;
  }
}

// ---------- 安卓的返回 ----------

/** 开着的、返回时先关掉的那一层。 */
function layer() {
  const d = [...document.querySelectorAll("dialog[open]")].at(-1);
  if (d) return { on: d, close: () => { d.style.transform = ""; d.close(); } };
  const sheet = document.querySelector("#main .ui-sheet");
  if (sheet) return { on: sheet, close: () => glide(sheet, "translateY(110%)", 160).then(() => sheet.querySelector(".ui-sheet-head button")?.click()) };
  const menu = document.querySelector("#main .menu[open]");
  return menu && { close: () => { menu.open = false; } };
}

let told;
/** 告诉外壳：返回由页面来做，还是照系统的回到桌面。 */
function tell() {
  if (!onPhone()) return;
  const on = at > 0 || !!layer();
  if (on === told) return;
  told = on;
  shell("back", { on }).catch(() => { told = undefined; });
}

/** 手指正拖着返回。`p`：到哪里了；`out`：松手了，正在移走。 */
let hand;

/** 放手：恢复原样。换上新的一页时也要调用。 */
export function drop() {
  if (!hand) return;
  const { on, behind, light } = hand;
  hand = undefined;
  if (on) {
    for (const a of on.getAnimations()) a.cancel();
    on.style.transform = "";
  }
  if (!behind) return;
  behind.remove();
  light.remove();
  main.classList.remove("held");
  main.style.transformOrigin = main.style.clipPath = "";
}

/** 露出下面的上一页：离开时的样子，没有留就只有底色。 */
function hold(edge) {
  const y = window.scrollY;
  const kept = left.get(at - 1);
  const inner = h("div", {}, kept?.nodes ?? []);
  inner.style.transform = `translateY(${-(kept?.y ?? 0)}px)`;
  const behind = h("div", { id: "behind", "aria-hidden": "true" }, inner);
  behind.inert = true;
  main.before(behind);
  const light = glow();
  light.style.top = `${y}px`;
  main.append(light);
  main.classList.add("held");
  main.style.transformOrigin = `50% ${y + innerHeight / 2}px`;
  main.style.clipPath = `inset(${y}px 0 ${Math.max(0, main.offsetHeight - y - innerHeight)}px round 28px)`;
  hand = { on: main, behind, light, edge, p: 0 };
}

const did = {
  start(e) {
    drop();
    if (!moving()) return;
    const up = layer();
    if (up) hand = up.on && { on: up.on, sheet: true, p: 0 };
    else if (at > 0 && small() && !STILL.includes(page.name)) hold(e.left ? 1 : -1);
  },
  move({ progress }) {
    if (!hand || hand.out) return;
    const p = Math.min(1, Math.max(0, Number(progress) || 0));
    hand.p = p;
    hand.on.style.transform = hand.sheet ? `translateY(${p * 56}px)`
      : `translateX(${hand.edge * p * innerWidth * 0.08}px) scale(${1 - p * 0.1})`;
    if (hand.behind) hand.behind.style.opacity = String(0.55 + p * 0.45);
  },
  async cancel() {
    const mine = hand;
    if (!mine || mine.out) return;
    await glide(mine.on, "none", 160);
    if (hand === mine && !mine.out) drop();
  },
  go() {
    if (hand?.out) return;
    const up = layer();
    if (up) {
      // 从拖到的地方接着往下
      hand = undefined;
      return up.close();
    }
    if (at === 0) return tell();
    const mine = hand;
    if (!mine || mine.p === 0) drop();
    else {
      const away = main.animate([{ transform: main.style.transform }, { transform: `translateX(${mine.edge * 100}%) scale(.9)` }],
        { duration: 200, easing: "cubic-bezier(.3, 0, .8, .4)", fill: "forwards" });
      mine.behind.style.opacity = "1";
      mine.out = away.finished.catch(() => {});
      // 没有换成页就放回来
      setTimeout(() => hand === mine && drop(), 3000);
    }
    history.back();
  },
};

/** 安卓版里才用。 */
export function listen() {
  if (!onPhone()) return;
  hears((e) => { if (Object.hasOwn(did, e.back)) did[e.back](e); });
  new MutationObserver(tell).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["open"] });
}
