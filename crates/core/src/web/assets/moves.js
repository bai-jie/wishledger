// 来回换页：该怎么动见 docs/interaction.md；手机上返回去哪里（规则见 docs/android.md），走到了第几页、往哪边走、每一页离开时的样子和滚到哪里；安卓的返回手势也在这里。
// 只决定往哪边，怎么动在 effects.js。

import { hears, onPhone, shell } from "/api.js";
import { h } from "/dom.js";
import { glow, unglow } from "/effects.js";
import { glide, moving, sheet, small } from "/touch.js";

const main = document.getElementById("main");
/** 返回时先放出离开时的样子，再换成新的。别的页面里可能有密钥、要批准的内容，不留。 */
const KEEP = ["apps", "open", "app", "wish", "timeline", "me", "look"];
/** 最多留几页的样子。 */
const MOST = 6;

/** 现在是第几页，从 0 数。 */
let at = 0;
let page;
/** 上一下点的是哪种链接：导航（side）、返回（back）。 */
let via;
let replacing = false;
/** 外壳直接叫来的，不是从现在这页走过去的。 */
let direct = false;
/** 第几页 → { y 滚到哪里, nodes 离开时的样子 } */
const left = new Map();
/**
 * 手机上走过的路，从“应用”到现在这页，返回只看它，不看浏览器的历史：底栏四页是平级的，
 * 除了“应用”都只在它上面一层；一页不会出现两次。别处是 undefined，照浏览器的习惯。
 */
let trail;

history.scrollRestoration = "manual";
const hash = () => (location.hash.length > 2 ? location.hash : "#/apps");

document.addEventListener("click", (e) => {
  const a = e.target.closest?.("a[href^='#']");
  // 在底栏上拖着松手，跟着来的那一下不算
  if (!a && e.target.id === "nav") return;
  via = !a ? undefined : a.closest("#nav") ? "side" : a.matches(".back, .app-bar > a") ? "back" : undefined;
  if (!via || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
  if (via === "side" && a.getAttribute("href") === hash()) {
    // 已经在这一页：滚到顶上，不多记一页
    e.preventDefault();
    window.scrollTo({ top: 0, behavior: moving() ? "smooth" : "instant" });
    return;
  }
  // 正是从那里来的：真的退回去，不在历史里再加一页
  if (via !== "back" || trail || at === 0 || history.state?.from !== a.getAttribute("href")) return;
  e.preventDefault();
  history.back();
}, true);

/** 换掉这一页，不能再退回来：这一步做完了，或它已经不在了。以前留的样子多半也不对了，不要。 */
export function replace(to) {
  for (const x of left.values()) x.nodes = undefined;
  // 正是从那里来的
  if (!trail && at > 0 && history.state?.from === to) return history.back();
  replacing = true;
  location.replace(to);
}

/** 外壳叫来的一页（点了通知）：返回时去它的上一层，不管现在在哪。 */
function come(to) {
  if (typeof to !== "string" || !/^[a-z]+([/?][\w.=-]{1,200})?$/.test(to)) return;
  for (const d of document.querySelectorAll("dialog[open]")) d.close();
  if (hash() === `#/${to}`) return;
  direct = true;
  location.hash = `#/${to}`;
}

const UNDER_ME = ["approvals", "rules", "resources", "settings", "place", "look", "phone", "help", "about", "auto"];
/** 一页的上一层，直接进到它时用。 */
function above(to) {
  const [path, query] = to.slice(2).split("?");
  const [name, ...rest] = path.split("/");
  const id = rest.join("/");
  if (name === "app" || name === "open" || name === "received") return "#/apps";
  if (["explain", "data", "share"].includes(name)) return `#/app/${id}`;
  if (name === "fix") return "#/timeline";
  if (["resources/secrets", "resources/costs"].includes(path)) return "#/me";
  if (id || query) return `#/${name}`;
  if (UNDER_ME.includes(name)) return "#/me";
  return name === "apps" ? undefined : "#/apps";
}
const FLOOR = /^#\/(apps|wish|timeline|me)$/;
let floor = "apps";
/** 底栏里亮着哪一项：在下一层时，是手势会露出来的那一页，或最近看过的那一页。 */
export function under(name, tab) {
  const known = trail?.findLast((x) => FLOOR.test(x))?.slice(2);
  floor = tab ? name : known ?? floor;
  return floor;
}
/** 来的那一页，正是 `page` 或它带着筛选的；不是就没有。左上角的返回回到用户离开时的样子。 */
export function before(page) {
  const from = trail ? trail.at(-2) : history.state?.from;
  return from === page || from?.startsWith(`${page}?`) && !from.includes("run=") ? from : undefined;
}
function wayTo(to) {
  const way = [to];
  for (let up = above(to); up; up = above(up)) way.unshift(up);
  return way;
}

/** 手机上：从现在这页到 `to`，新的一条路和往哪边动。 */
function step(to, tab, link) {
  const known = trail.lastIndexOf(to);
  // 收到的文件都是外面交来的
  if (direct || to === "#/received") return { how: "forward", way: wayTo(to) };
  if (link === "side") return { how: "side", way: wayTo(to) };
  if (known >= 0) return { how: "back", way: trail.slice(0, known + 1) };
  if (replacing) return { how: "forward", way: [...trail.slice(0, -1), to] };
  if (tab) return { how: link ?? "side", way: wayTo(to) };
  // 往上走，去的却不是来的那页：现在这页也不要了
  if (link === "back") return { how: "back", way: [...trail.slice(0, -1), to] };
  return { how: "forward", way: [...trail, to] };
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
  if (onPhone()) return walk(was, link, state, done);
  if (!was) {
    at = state.n ?? 0;
    history.replaceState({ ...state, n: at }, "");
    return { how: "none" };
  }
  if (state.n === at) return { how: "none" };
  if (state.n === undefined) {
    const how = replacing ? was.entered : link ?? (was.tab && now.tab ? "side" : "forward");
    const from = replacing ? history.state?.from : was.hash;
    if (!replacing) {
      keep(was, done);
      at += 1;
    }
    replacing = false;
    for (const n of [...left.keys()]) if (n >= at) left.delete(n);
    page.entered = how;
    history.replaceState({ n: at, how, from }, "");
    return { how: how ?? "none" };
  }
  keep(was, done);
  const back = state.n < at;
  const how = (back ? was.entered : page.entered) === "side" ? "side" : back ? "back" : "forward";
  at = state.n;
  return shown(how, back ? left.get(at) : undefined);
}

function walk(was, link, state, done) {
  const to = page.hash;
  if (!was) {
    // 系统收回内存以后重新打开的，接着原来的路
    trail = state.trail?.at(-1) === to ? state.trail : wayTo(to);
    at = trail.length - 1;
    return settle({ how: "none" });
  }
  const { how, way } = to === trail[at] ? { how: "none", way: trail } : step(to, page.tab, link);
  const same = (n) => trail[n] === way[n];
  // 退回来时才放出原来的样子；别的多半是刚做成了什么，那时的已经不对了
  const kept = how === "back" && (hand || link === "back" || returning) ? left.get(way.length - 1) : undefined;
  if (how !== "none") keep(was, done);
  for (const n of [...left.keys()]) if (n >= way.length - 1 || !same(n)) left.delete(n);
  trail = way;
  at = way.length - 1;
  return settle(shown(how, kept));

  function settle(answer) {
    replacing = direct = returning = false;
    history.replaceState({ trail }, "");
    tell();
    return answer;
  }
}

function shown(how, kept) {
  for (const e of kept?.nodes ?? []) e.inert = true;
  return { how: hand?.out ? "none" : how, y: kept?.y, nodes: kept?.nodes, out: hand?.out };
}

/** 记下离开的那一页滚到哪里、什么样子。 */
function keep(was, done) {
  const whole = done && small() && KEEP.includes(was.name);
  if (whole) for (const e of main.querySelectorAll("input[type=password]")) e.value = "";
  left.delete(at);
  left.set(at, { y: window.scrollY, nodes: whole ? [...main.children].filter((e) => !e.matches(".held-light")) : undefined });
  const full = [...left.values()].filter((x) => x.nodes);
  if (full.length > MOST) full[0].nodes = undefined;
}

// ---------- 安卓的返回 ----------

/** 开着的、返回时先关掉的那一层。 */
function layer() {
  const d = [...document.querySelectorAll("dialog[open]")].at(-1);
  if (d) return { on: d, close: () => { d.style.transform = ""; d.close(); } };
  const menu = document.querySelector("#main .menu[open]");
  if (menu) return { close: () => { menu.open = false; } };
  // 正在整理首页
  const done = document.querySelector("#main [data-done]");
  return done && { close: () => done.click() };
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

/** 正在退回上一页。 */
let returning = false;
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
  unglow();
  main.classList.remove("held");
  document.body.toggleAttribute("data-under", false);
  main.style.transformOrigin = main.style.clipPath = "";
}

/** 露出下面的上一页：离开时的样子，没有留就只有底色。 */
function hold() {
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
  // 上一页有底栏的，跟着它一起露出来
  document.body.toggleAttribute("data-under", FLOOR.test(trail[at - 1]));
  main.style.transformOrigin = `50% ${y + innerHeight / 2}px`;
  main.style.clipPath = `inset(${y}px 0 ${Math.max(0, main.offsetHeight - y - innerHeight)}px round 28px)`;
  hand = { on: main, behind, light, p: 0 };
}

const did = {
  start() {
    drop();
    if (!moving()) return;
    const up = layer();
    if (up) hand = up.on && { on: up.on, sheet: true, p: 0 };
    else if (at > 0 && small()) hold();
  },
  move({ progress }) {
    if (!hand || hand.out) return;
    // 先快后慢
    const p = 1 - (1 - Math.min(1, Math.max(0, Number(progress) || 0))) ** 2.5;
    hand.p = p;
    hand.on.style.transform = hand.sheet ? `translateY(${p * 56}px)`
      : `translateX(${p * innerWidth * 0.08}px) scale(${1 - p * 0.1})`;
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
    // 刚好没有上一页了，外壳还不知道：请它回到桌面，不能没有反应
    if (at === 0) {
      told = false;
      return void shell("back", { on: false, leave: true }).catch((e) => e.code || console.error(e));
    }
    const mine = hand;
    if (!mine || mine.p === 0) drop();
    else {
      // 接着做完，和点左上角的返回（effects.css 的 go-out、go-show）一样
      const same = { ...sheet, fill: "forwards" };
      const away = main.animate([{ transform: main.style.transform }, { transform: "translateX(100%) scale(.9)" }], same);
      mine.behind.animate([{ opacity: mine.behind.style.opacity }, { opacity: 1 }], same);
      mine.out = away.finished.catch(() => {});
      // 没有换成页就放回来
      setTimeout(() => hand === mine && drop(), 3000);
    }
    returning = true;
    location.replace(trail[at - 1]);
  },
};

/** 安卓版里才用。 */
export function listen() {
  if (!onPhone()) return;
  hears((e) => {
    if (e.open) come(e.open);
    else if (Object.hasOwn(did, e.back)) did[e.back](e);
  });
  new MutationObserver(tell).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["open", "data-done"] });
}
