// 特效。每一样都说明一件事：背后的光在哪里，说明在哪一部分；展开和收起，说明从哪里来、回哪里去。
// 样子全在 effects.css，由 <html> 上的 data-effects（off、light、strong）统一开关；不支持的浏览器里就是没有。

import { h } from "/dom.js";
import { turn } from "/bar.js";
import { hue } from "/icons.js";
import { moving as on, sheet, small } from "/touch.js";

const light = h("div", { id: "light", "aria-hidden": "true" }, h("i"), h("i"), h("i"));
document.body.prepend(light);

/** 现在这一页，和打开着的应用给光的颜色。 */
let here = {};
let own = "";
/** 返回手势正露出上一页。 */
let over = false;

/** 换到哪一页了：光移到那一部分的位置。`lit`：不是的话实底，没有光（看清楚再决定的、要读长文字的）。 */
export function at(page, lit, tab = false) {
  here = { page, lit, tab };
  over = false;
  if (page !== "open") light.className = own = "";
  // 平级的四页之间光移过去；进出下一层是另一页，一露出来就是它自己的样子
  const beside = tab && document.body.hasAttribute("data-tab") && ["side", undefined].includes(document.documentElement.dataset.go);
  if (document.body.dataset.page !== page && !beside) still();
  put(here);
}
function put({ page, lit, tab }) {
  document.body.dataset.page = page;
  // 底栏只在四个第一页有（shell.css）
  document.body.toggleAttribute("data-tab", tab);
  document.body.toggleAttribute("data-lit", lit);
}
const tone = (color) => {
  light.classList.remove(...[...light.classList].filter((c) => c.startsWith("hue-")));
  if (color) light.classList.add(color);
};
/** 打开着的应用是什么颜色，背后就是什么颜色的光。 */
export const colored = (look) => {
  own = hue(look.color);
  if (!over) tone(own);
};
/** 离开这一页时记下，手势露出它时用。 */
export const color = () => own;
/** 返回手势露出上一页：背后换成它的光；不写就换回这一页的。 */
export function under(shown) {
  still();
  over = !!shown;
  put(shown ?? here);
  tone(shown ? shown.color : own);
}
/** 换上的样子马上就是，不慢慢变过去：等这一次要换的都换好，刚开始变的直接变完。对话框照旧退下去。 */
function still() {
  // 不用一条管着全部元素的样式来关：那样整页要多算两遍样式，正好在手指刚开始拖的时候
  queueMicrotask(() => {
    for (const a of document.getAnimations()) if (a.transitionProperty && !a.effect.target.closest("dialog")) a.finish();
  });
}
/** 正在等模型：光慢慢起伏，做完就停。 */
export const busy = (yes) => light.classList.toggle("busy", yes);

// 滚动时光先停住：一边漂一边滚，没有显卡的电脑画不过来
let settled;
document.addEventListener("scroll", () => {
  // 手机上状态栏下面的那条遮罩（shell.css）
  if (!over) document.documentElement.toggleAttribute("data-scrolled", scrollY > 2);
  light.classList.add("scrolling");
  if (!watching && !tired() && on() && document.body.hasAttribute("data-lit")) watch();
  clearTimeout(settled);
  settled = setTimeout(() => light.classList.remove("scrolling"), 200);
}, { capture: true, passive: true });

// 还是画不过来（没有显卡，处理器也慢）：这次打开期间不画光。滚过的帧攒够了才算，免得偶尔忙一下就关掉
const ENOUGH = 80;
const SLOW = 24; // 毫秒；60 帧是 17
const TIRED = "wishledger-tired";
let watching = false;
let [count, spent] = [0, 0];
/** 因为画不过来，光关掉了。 */
export const tired = () => document.documentElement.hasAttribute("data-tired");
/** 关掉光，或再试一次。 */
export function dim(yes) {
  document.documentElement.toggleAttribute("data-tired", yes);
  try {
    if (yes) sessionStorage.setItem(TIRED, "1");
    else sessionStorage.removeItem(TIRED);
  } catch {
    // 不许存（开在别的设备的框里时可能这样）：刷新以后再看一次画不画得过来
  }
  [count, spent] = [0, 0];
}
const was = () => { try { return sessionStorage.getItem(TIRED); } catch { return null; } };
if (was()) dim(true);
function watch() {
  watching = true;
  let last;
  requestAnimationFrame(function frame(t) {
    if (!light.classList.contains("scrolling") || document.hidden || tired()) {
      watching = false;
      return;
    }
    if (last !== undefined) {
      count += 1;
      spent += Math.min(t - last, 100);
    }
    last = t;
    if (count >= ENOUGH) {
      if (spent / count > SLOW) dim(true);
      [count, spent] = [0, 0];
    }
    requestAnimationFrame(frame);
  });
}

// 看不见，或窗口不在前台时，一直在动的都停下来
const away = () => document.documentElement.toggleAttribute("data-away", document.hidden || !document.hasFocus());
document.addEventListener("visibilitychange", away);
for (const e of ["focus", "blur"]) addEventListener(e, away);
away();

let from;
/** 从首页点开的那张卡片。 */
document.addEventListener("click", (e) => { from = e.target.closest?.("[data-app]")?.dataset.app; }, true);

const NAME = "opened-app";
const mark = (e, name) => { if (e) e.style.viewTransitionName = name; };

/** 手机上：进下一页从右边推入，返回往右退，同级的淡入。动的时候按不到东西，免得点到还在移动的。 */
/** 一页里从上到下的几块，和它们的名字。 */
function blocks(box) {
  const page = box.matches(".page") ? box : box.querySelector(".page");
  const all = [...page?.children ?? []].flatMap((e) => (e.matches(".home-main, .home-side") ? [...e.children] : [e]));
  const seen = new Map();
  return new Map(all.map((e) => {
    const name = `${e.tagName}.${e.classList[0] ?? ""}.${e.getAttribute("aria-labelledby") ?? ""}`;
    seen.set(name, (seen.get(name) ?? 0) + 1);
    return [`${name} ${seen.get(name)}`, e];
  }));
}
/**
 * 把 `old` 里的一页换成重画过的，放在 `box` 里（多半就是同一个），位置不突然变：正在看中间时，看着的那块留在原处；
 * 在顶上时，变了位置的滑过去，新来的淡入。
 */
export function ease(old, box, change) {
  if (!old.isConnected || !on() || document.hidden) return change();
  const seen = (r) => r.height > 0 && r.bottom > 0 && r.top < innerHeight;
  const before = new Map([...blocks(old)].map(([k, e]) => [k, e.getBoundingClientRect()]).filter(([, r]) => seen(r)));
  change();
  const now = blocks(box);
  if (scrollY > 0) {
    const [k, r] = [...before].find(([k]) => now.has(k)) ?? [];
    if (k) scrollBy(0, now.get(k).getBoundingClientRect().top - r.top);
  }
  for (const [k, e] of now) {
    const [was, is] = [before.get(k), e.getBoundingClientRect()];
    if (!was && before.size > 0 && seen(is)) e.animate([{ opacity: 0 }, {}], sheet);
    else if (was && Math.abs(was.top - is.top) >= 1) e.animate([{ transform: `translateY(${was.top - is.top}px)` }, { transform: "none" }], sheet);
  }
}

let going;
/** 上一次换页动画什么时候放完的。 */
let ended = -Infinity;
/** 换页动画放完多少毫秒了；还在放是 0。 */
export const rested = () => (going ? 0 : performance.now() - ended);
async function slide(how, change) {
  const root = document.documentElement;
  await turn(true);
  root.dataset.go = how;
  light.classList.add("scrolling");
  if (!watching && !tired()) watch();
  const t = document.startViewTransition(change);
  going = t;
  t.ready.catch(() => {});
  t.finished.catch(() => {}).finally(() => {
    turn(false);
    if (going !== t) return;
    going = undefined;
    ended = performance.now();
    // 手势可能已经接着开始了
    if (root.dataset.go === how) delete root.dataset.go;
    light.classList.remove("scrolling");
  });
  await t.updateCallbackDone;
}

/**
 * 换掉页面的内容。`how`：往哪边（见 moves.js），none 是直接换。宽屏上只有在首页和应用之间来去时动：
 * 应用的图标从卡片变到顶上，再变回去。返回换好以后完成的 Promise。
 */
export async function swap({ how, was, now, app }, change) {
  if (how === "none" || document.hidden || !on() || !document.startViewTransition) return change();
  if (small()) return slide(how, change);
  const id = now === "apps" ? app : from;
  const between = [was, now].includes("apps") && [was, now].some((p) => ["open", "app"].includes(p)) && id;
  if (!between) return change();
  const find = () => document.querySelector(`main [data-app="${CSS.escape(id)}"] .tile, main .app-bar .tile, main .app-top .tile`);
  const before = find();
  mark(before, NAME);
  let after;
  const t = document.startViewTransition(() => {
    mark(before, "");
    change();
    after = find();
    mark(after, NAME);
  });
  // 中途又换页时会被跳过，不算出错
  t.finished.catch(() => {}).finally(() => mark(after, ""));
  t.ready.catch(() => {});
  await t.updateCallbackDone;
}
