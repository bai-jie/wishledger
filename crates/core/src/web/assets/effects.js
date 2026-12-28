// 特效。每一样都说明一件事：背后的光在哪里，说明在哪一部分；展开和收起，说明从哪里来、回哪里去。
// 样子全在 effects.css，由 <html> 上的 data-effects（off、light、strong）统一开关；不支持的浏览器里就是没有。

import { h } from "/dom.js";
import { hue } from "/icons.js";

const light = h("div", { id: "light", "aria-hidden": "true" }, h("i"), h("i"), h("i"));
document.body.prepend(light);

const calm = matchMedia("(prefers-reduced-motion: reduce)");
const on = () => document.documentElement.dataset.effects !== "off" && !calm.matches;

/** 看清楚再决定的页面，和要读长文字的页面：实底，没有光。 */
const lit = ["apps", "wish", "timeline", "me", "open"];

/** 换到哪一页了：光移到那一部分的位置。 */
export function at(page) {
  document.body.dataset.page = page;
  document.body.toggleAttribute("data-lit", lit.includes(page));
  if (page !== "open") light.className = "";
}
/** 打开着的应用是什么颜色，背后就是什么颜色的光。 */
export const colored = (look) => { light.className = hue(look.color); };
/** 正在等模型：光慢慢起伏，做完就停。 */
export const busy = (yes) => light.classList.toggle("busy", yes);

// 看不见时停下来
document.addEventListener("visibilitychange", () => light.classList.toggle("paused", document.hidden));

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
