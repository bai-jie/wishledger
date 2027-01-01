// 来回换页：该怎么动见 docs/design/interaction.md；手机上返回去哪里（规则见 docs/design/android.md），走到了第几页、往哪边走、每一页离开时的样子和滚到哪里；安卓的返回手势也在这里。
// 只决定往哪边，怎么动在 effects.js。

import { hears, onPhone, shell } from "/api.js";
import { h } from "/dom.js";
import { turn } from "/bar.js";
import { color } from "/effects.js";
import { glide, moving, sheet, small } from "/touch.js";

const main = document.getElementById("main");
const root = document.documentElement;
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
/** 第几页 → { y 滚到哪里, nodes 离开时的样子, room 那时的屏幕, unseen 那时在屏幕外面的, color 它给光的颜色 } */
const left = new Map();
const forget = (x) => { x.nodes = x.unseen = undefined; };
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
  left.forEach(forget);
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

const UNDER_ME = ["approvals", "rules", "resources", "mail", "settings", "place", "look", "phone", "help", "about", "auto"];
/** 一页的上一层，直接进到它时用。 */
function above(to) {
  const [path, query] = to.slice(2).split("?");
  const [name, ...rest] = path.split("/");
  const id = rest.join("/");
  if (name === "app" || name === "open" || name === "received" || name === "give") return "#/apps";
  if (["explain", "data", "share"].includes(name)) return `#/app/${id}`;
  if (name === "fix") return "#/timeline";
  if (name === "sample" || name === "bench") return "#/wish";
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

/** 手机上：从现在这页到 `to`，新的一条路和往哪边动；`up`：退回到路上已有的一页。 */
function step(to, tab, link, was) {
  const known = trail.lastIndexOf(to);
  // 收到的都是外面交来的
  if (direct || to === "#/received" || to === "#/give") return { how: "forward", way: wayTo(to) };
  if (link === "side") return { how: "side", way: wayTo(to) };
  // 底栏四页平级，回“应用”也是到旁边的一页
  if (known >= 0) return { how: tab && was.tab ? "side" : "back", way: trail.slice(0, known + 1), up: true };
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
  const { how, way, up } = to === trail[at] ? { how: "none", way: trail } : step(to, page.tab, link, was);
  const same = (n) => trail[n] === way[n];
  // 退回来时才放出原来的样子；别的多半是刚做成了什么，那时的已经不对了
  const kept = up && (hand || link === "back" || returning) ? left.get(way.length - 1) : undefined;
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

const room = () => `${innerWidth} ${innerHeight}`;
/** 离屏幕这么远，连影子也看不到。 */
const FAR = 100;
/** `box` 里在屏幕外面的几块，各自多宽、多高；比屏幕还高的，往它里面找。 */
function unseen(box, found = []) {
  for (const e of box.children) {
    const r = e.getBoundingClientRect();
    if (r.bottom < -FAR || r.top > innerHeight + FAR) found.push([e, r.width, r.height]);
    else if (r.height > innerHeight && !e.matches("table, svg")) unseen(e, found);
  }
  return found;
}
/** 记下离开的那一页滚到哪里、什么样子。 */
function keep(was, done) {
  const whole = done && small() && KEEP.includes(was.name);
  if (whole) for (const e of main.querySelectorAll("input[type=password]")) e.value = "";
  left.delete(at);
  // 正用手势离开的，不会再露出来
  left.set(at, { y: window.scrollY, nodes: whole ? [...main.children] : undefined, room: room(), unseen: whole && trail && !hand ? unseen(main) : undefined, color: color() });
  const full = [...left.values()].filter((x) => x.nodes);
  if (full.length > MOST) forget(full[0]);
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
/** 手指正拖着返回。`p`：到哪里了；`sheet`：拖的是对话框；`turning`：换页动画，`pull`：其中被拖着的画，`moving`：动它的；`out`：松手了，正在移走。 */
let hand;
/** 上一次还在移走，手指又来拖了：等上一页换好，再从这里接着。 */
let next;

/** 等着手势做完的。 */
const waits = [];
/** 手指正拖着返回、正在移走时等着：这时换掉页面的内容，拖着的画就没了。`out`：带来这一页的那一次，不等它。 */
export async function free(out) {
  while (hand && !hand.sheet && (!hand.out || hand.out !== out)) await new Promise((done) => { waits.push(done); });
}

/** 放手：恢复原样。换上新的一页时也要调用（`away`）：这一页就不用再放回去。 */
export function drop(away = false) {
  const mine = hand;
  hand = undefined;
  for (const done of waits.splice(0)) done();
  if (next && mine?.out) queueMicrotask(again);
  if (!mine) return;
  if (mine.sheet) {
    for (const a of mine.sheet.getAnimations()) a.cancel();
    mine.sheet.style.transform = "";
    return;
  }
  if (mine.beside) {
    mine.behind.remove();
    main.classList.remove("beside");
    main.style.transformOrigin = "";
    for (const a of mine.moving) a.cancel();
    return;
  }
  if (mine.behind) {
    mine.behind.remove();
    main.classList.remove("held");
    main.style.containIntrinsicBlockSize = "";
    wear();
    if (!away) {
      root.toggleAttribute("data-scrolled", mine.y > 2);
      if (window.scrollY !== mine.y) window.scrollTo(0, mine.y);
    }
  }
  if (root.dataset.go === "hold") delete root.dataset.go;
  mine.turning.skipTransition();
  // 停在那里的，不取消就会接着动下一次换页的画
  for (const a of mine.moving) a.cancel();
}

/**
 * 露出下面的上一页。被拖走的是这一页的一张画（浏览器的换页动画），页面本身马上换成上一页离开时的样子：
 * 颜色、光、圆角、字号、深浅都是它自己的，没有留样子的就只有它的底色和光。
 */
function hold() {
  if (page.tab) return aside();
  if (!document.startViewTransition) return;
  const to = trail[at - 1];
  const kept = left.get(at - 1);
  const mine = { p: 0, moving: [] };
  hand = mine;
  root.dataset.go = "hold";
  turn(true);
  mine.turning = document.startViewTransition(() => {
    if (hand !== mine) return;
    mine.y = window.scrollY;
    const tall = main.offsetHeight;
    mine.behind = lay(kept);
    // 藏起来的不排版，高度照旧，页面才不会滚走
    main.style.containIntrinsicBlockSize = `${tall}px`;
    main.classList.add("held");
    wear(to, kept?.color);
    root.toggleAttribute("data-scrolled", kept?.y > 2);
  });
  mine.turning.ready.then(() => hand === mine && !mine.out && follow(mine), () => {});
  mine.turning.finished.catch(() => {}).finally(() => {
    turn(false);
    // 转了屏幕之类，浏览器自己停下的
    if (hand === mine && !mine.out) drop();
  });
}
/** 在这一页后面放上离开时留下的样子。它只是一张不动的画：屏幕外面的只留着位置（effects.css），不为它们算样式、排版。 */
function lay(kept) {
  for (const [e, wide, tall] of kept?.unseen ?? []) {
    // 转过屏幕，那时量的就不对了
    e.toggleAttribute("data-unseen", kept.room === room());
    e.style.setProperty("--wide", `${wide}px`);
    e.style.setProperty("--tall", `${tall}px`);
  }
  const inner = h("div", {}, kept?.nodes ?? []);
  inner.style.transform = `translateY(${-(kept?.y ?? 0)}px)`;
  const behind = h("div", { id: "behind", "aria-hidden": "true" }, inner);
  behind.inert = true;
  main.before(behind);
  return behind;
}

/** 从许愿、动态、“我的”回“应用”，它们平级：不是盖在上面的一层，所以原地换内容，光和底栏都不动。 */
function aside() {
  const middle = window.scrollY + innerHeight / 2;
  const mine = { p: 0, beside: true, behind: lay(left.get(at - 1)) };
  hand = mine;
  for (const e of [main, mine.behind]) e.classList.add("beside");
  main.style.transformOrigin = `50% ${middle}px`;
  // 照安卓的 Full screen surfaces：先淡出，再淡入。同时淡的话，慢慢拖时两页的字叠在一起；只让两头碰着一点，中间不会全空
  mine.moving = [
    main.animate([{ opacity: 1, transform: "none" }, { opacity: 1, offset: 0.15 }, { opacity: 0, offset: 0.32 }, { opacity: 0, transform: "scale(.9)" }], { duration: 1000, fill: "both" }),
    mine.behind.animate([{ opacity: 0, transform: "scale(1.1)" }, { opacity: 0, offset: 0.27 }, { opacity: 1, offset: 0.45 }, { opacity: 1, transform: "none" }], { duration: 1000, fill: "both" }),
  ];
  for (const a of mine.moving) a.pause();
}
/** 从拖到的地方放到头（`to` 是 1）或放回去（0），`ms` 毫秒。 */
function finish(mine, to, ms) {
  // 已经在头上了：再放会从另一头重来
  if (mine.p === to) return Promise.resolve();
  for (const a of mine.moving) {
    a.playbackRate = (to - mine.p) * 1000 / ms;
    a.play();
  }
  return Promise.all(mine.moving.map((a) => a.finished)).catch(() => {});
}

/** 被拖走的那张画，拖到 `p` 时在哪里。 */
const pulled = (p) => `translateX(${p * innerWidth * 0.08}px) scale(${1 - p * 0.1})`;
function picture(mine, frames, options) {
  const a = root.animate(frames, { pseudoElement: "::view-transition-old(root)", fill: "both", ...options });
  mine.moving.push(a);
  return a;
}
/** 画准备好时手指已经走了一段：用这么多毫秒追上去，不一下子跳过去。 */
const CATCH = 100;
/** 停在手指拖到的地方。 */
function follow(mine) {
  if (hand !== mine || mine.out) return;
  mine.pull ??= picture(mine, [{ transform: "none" }, { transform: pulled(1) }], { duration: 1000 });
  mine.since ??= performance.now();
  const k = Math.min(1, (performance.now() - mine.since) / CATCH);
  mine.pull.pause();
  mine.pull.currentTime = mine.p * (1 - (1 - k) ** 2) * 1000;
  if (k === 1) return;
  cancelAnimationFrame(mine.chase);
  mine.chase = requestAnimationFrame(() => follow(mine));
}
/** 那张画现在在哪里。 */
const place = (mine) => pulled((mine.pull?.currentTime ?? 0) / 1000);

const did = {
  start() {
    if (hand?.out) {
      for (const a of hand.moving) a.finish();
      next = { progress: 0 };
      return;
    }
    drop();
    if (!moving()) return;
    const up = layer();
    if (up) hand = up.on && { sheet: up.on, p: 0 };
    else if (at > 0 && small()) hold();
  },
  move({ progress }) {
    if (next) next.progress = progress;
    if (!hand || hand.out) return;
    const raw = Math.min(1, Math.max(0, Number(progress) || 0));
    if (hand.beside) {
      hand.p = raw;
      for (const a of hand.moving) a.currentTime = raw * 1000;
      return;
    }
    // 先快后慢
    const p = 1 - (1 - raw) ** 2.5;
    hand.p = p;
    if (hand.sheet) hand.sheet.style.transform = `translateY(${p * 56}px)`;
    else if (hand.pull) follow(hand);
  },
  async cancel() {
    const mine = hand;
    next = undefined;
    if (!mine || mine.out) return;
    if (mine.sheet) await glide(mine.sheet, "none", { duration: 160 });
    else if (mine.beside) await finish(mine, 0, 160);
    else if (mine.pull) await picture(mine, [{ transform: place(mine) }, { transform: "none" }], { ...sheet, duration: 160 }).finished.catch(() => {});
    if (hand === mine && !mine.out) drop();
  },
  go() {
    if (next) next.go = true;
    if (hand?.out) return;
    const up = layer();
    if (up) {
      // 从拖到的地方接着往下；拖着页面时才弹出来的，页面先放回去
      if (hand?.sheet) hand = undefined;
      else drop();
      return up.close();
    }
    // 刚好没有上一页了，外壳还不知道：请它回到桌面，不能没有反应
    if (at === 0) {
      told = false;
      return void shell("back", { on: false, leave: true }).catch((e) => e.code || console.error(e));
    }
    const mine = hand;
    if (!mine || mine.p === 0) drop();
    else if (mine.beside) {
      // 甩得再快也看得到换过去
      mine.out = finish(mine, 1, Math.max(200, sheet.duration * (1 - mine.p)));
      setTimeout(() => hand === mine && drop(), 3000);
    } else {
      // 接着做完，和点左上角的返回（effects.css 的 go-out）一样。甩得快时，画可能还没准备好
      const away = () => picture(mine, [{ transform: place(mine) }, { transform: "translateX(100%) scale(.9)" }], next ? { duration: 1 } : sheet).finished;
      mine.out = mine.turning.ready.then(() => Promise.race([away(), mine.turning.finished])).catch(() => {});
      // 没有换成页就放回来
      setTimeout(() => hand === mine && drop(), 3000);
    }
    returning = true;
    const to = trail[at - 1];
    if (!mine?.out) return location.replace(to);
    // 先让它动起来再去画上一页，不然松手时会顿一下
    requestAnimationFrame(() => setTimeout(() => location.replace(to)));
  },
};

/** 上一页换好了：接着等在后面的那一次。 */
function again() {
  if (!next) return;
  const { progress, go } = next;
  next = undefined;
  did.start();
  did.move({ progress });
  if (go) did.go();
}

/** 让页面看着是 `to` 那一页（`color`：它给光的颜色）；不写就换回现在这页。 */
let wear;
/** 安卓版里才用。 */
export function listen(as) {
  wear = as;
  if (!onPhone()) return;
  hears((e) => {
    if (e.open) come(e.open);
    else if (Object.hasOwn(did, e.back)) did[e.back](e);
  });
  new MutationObserver(tell).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["open", "data-done"] });
}
