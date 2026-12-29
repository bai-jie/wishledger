// 特效。每一样都说明一件事：背后的光在哪里，说明在哪一部分；展开和收起，说明从哪里来、回哪里去。
// 样子全在 effects.css，由 <html> 上的 data-effects（off、light、strong）统一开关；不支持的浏览器里就是没有。

import { h } from "/dom.js";
import { hue } from "/icons.js";

const light = h("div", { id: "light", "aria-hidden": "true" }, h("i"), h("i"), h("i"));
document.body.prepend(light);

const calm = matchMedia("(prefers-reduced-motion: reduce)");
const on = () => document.documentElement.dataset.effects !== "off" && !calm.matches;

/** 换到哪一页了：光移到那一部分的位置。`lit`：不是的话实底，没有光（看清楚再决定的、要读长文字的）。 */
export function at(page, lit) {
  document.body.dataset.page = page;
  document.body.toggleAttribute("data-lit", lit);
  if (page !== "open") light.className = "";
}
/** 打开着的应用是什么颜色，背后就是什么颜色的光。 */
export const colored = (look) => { light.className = hue(look.color); };
/** 正在等模型：光慢慢起伏，做完就停。 */
export const busy = (yes) => light.classList.toggle("busy", yes);

// 滚动时光先停住：一边漂一边滚，没有显卡的电脑画不过来
let settled;
document.addEventListener("scroll", () => {
  // 手机上状态栏下面的那条遮罩（shell.css）
  document.documentElement.toggleAttribute("data-scrolled", scrollY > 2);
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
  if (yes) sessionStorage.setItem(TIRED, "1");
  else sessionStorage.removeItem(TIRED);
  [count, spent] = [0, 0];
}
if (sessionStorage.getItem(TIRED)) dim(true);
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

/**
 * 换掉页面的内容。在首页和应用之间来去时，应用的图标从卡片变到顶上，再变回去；其他时候直接换。
 * 返回换好以后完成的 Promise。
 */
export async function swap(was, now, app, change) {
  const id = now === "apps" ? app : from;
  const between = [was, now].includes("apps") && [was, now].some((p) => ["open", "app"].includes(p)) && id;
  if (!between || !on() || document.hidden || !document.startViewTransition) return change();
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
