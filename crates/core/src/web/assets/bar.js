// 手机上的底栏：选中的那格是一滴玻璃，按下就有反应，能拖着走，拖到哪格松手就去哪页；往下看时底栏缩小。
// 链接还是真的，键盘和读屏照常用；减少动态、关掉特效时，就是普通的样子。只在四个第一页有。

import { feel } from "/dom.js";
import { tired } from "/effects.js";
import { canBend, droplet, pane } from "/glass.js";
import { LOOK, hold, slider, ticker } from "/motion.js";
import { moving, small } from "/touch.js";

const nav = document.getElementById("nav");
// 只有真的会模糊背景的，才敢把底栏调得更透
document.documentElement.toggleAttribute("data-bends", canBend);
const plain = matchMedia("(prefers-reduced-transparency: reduce), (prefers-contrast: more), (forced-colors: active)");
const row = () => nav.querySelector(".nav-main");
const links = () => [...row().querySelectorAll("a")];
let live = false;
/** 上次滚到哪里；换页时滚过去的不算。 */
let y = 0;
let size = "";
let water;
/** 抄过的那一排图标；`drawNav` 每次重画都是新的。 */
let copied;
let place = { w: 1, h: 1, y: 0, rowX: 0, rowY: 0 };

const drop = slider({ onpass: () => feel("pick"), onpick, calm: () => !moving() });
const run = ticker((dt) => {
  if (!live) return false;
  const more = drop.step(dt);
  draw();
  return more;
});

function onpick(i) {
  const a = links()[i];
  if (location.hash === a.getAttribute("href")) window.scrollTo({ top: 0, behavior: "smooth" });
  else a.click();
}

/** 正在放的换页动画有几个。 */
let turning = 0;
function draw() {
  water.bend(drop.held && !tired());
  water.draw({ x: drop.at, ...place, lag: drop.lag, lift: drop.lift });
}

/** 底栏重画了，或换了页面、样子：水滴放回选中的那格。 */
export function seat() {
  const ul = row();
  if (!ul) return;
  if (document.body.dataset.material === "glass") {
    // 和 effects.css 里顶上的圆按钮一样大
    pane("round", 44, 44);
    if (small()) pane("bar", ul.offsetWidth, ul.offsetHeight);
  }
  // 在下一层时底栏藏着，照上一页的样子备好：手势会把它露出来
  const { body } = document;
  // 选中的样子是图标后面垫一块时，没有水滴
  live = body.dataset.selected !== "pill" && small() && moving() && (body.hasAttribute("data-lit") || !body.hasAttribute("data-tab")) && !plain.matches;
  y = scrollY;
  // 从滚下去的一页换到短的一页，不会再有滚动来放大它
  if (y < 24) nav.removeAttribute("data-small");
  nav.toggleAttribute("data-drop", live);
  // 键盘弹出、打开着应用时整个收起来，量不到
  if (!live || ul.offsetWidth === 0) return;
  const all = links();
  water ??= droplet(nav);
  if (copied !== ul) water.renew(copied = ul);
  const at = all.findIndex((a) => a.hasAttribute("aria-current"));
  const [w, h] = [all[0].offsetWidth, all[0].offsetHeight];
  const bend = !tired();
  const round = Math.min(1, 2 * parseFloat(getComputedStyle(all[0]).borderRadius) / h) || 0;
  drop.go(Math.max(0, at));
  const now = [ul.offsetWidth, ul.offsetHeight, w, h, round, bend].join(" ");
  if (now !== size) {
    size = now;
    place = { w, h, y: ul.offsetHeight / 2, rowX: ul.offsetWidth / 2, rowY: ul.offsetHeight / 2 };
    water.size([w, h], [ul.offsetWidth, ul.offsetHeight], round, bend);
    drop.layout(all.map((a) => a.offsetLeft + w / 2));
  }
  draw();
  run();
}

hold(nav, drop, {
  when: (e) => live && !!e.target.closest?.(".nav-main"),
  // 底栏可能正缩小着
  place: (e) => { const r = row().getBoundingClientRect(); return (e.clientX - r.left) * row().offsetWidth / r.width; },
  run: () => { nav.removeAttribute("data-small"); run(); },
});

// 四个第一页之间换页的动画里，浏览器把底栏当成画，按在上面会落到它后面：照位置找回按的那格
document.addEventListener("click", (e) => {
  if (!e.isTrusted || document.documentElement.dataset.go !== "side" || nav.contains(e.target)) return;
  const on = (el) => { const r = el.getBoundingClientRect(); return e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom; };
  const a = row() && links().find(on);
  if (!a) return;
  e.preventDefault();
  // 别的也在这里听点击的不能再看到它：moves.js 会当成没按在底栏上，回“应用”就成了返回
  e.stopImmediatePropagation();
  a.click();
}, true);

addEventListener("scroll", () => {
  const far = scrollY - y;
  y = scrollY;
  if (!document.body.hasAttribute("data-tab")) return;
  if (!live || y < 24 || drop.held) nav.removeAttribute("data-small");
  else if (Math.abs(far) > 2) nav.toggleAttribute("data-small", far > 0);
}, { passive: true });
nav.addEventListener("focusin", (e) => { if (e.target.matches(":focus-visible")) nav.removeAttribute("data-small"); });

addEventListener("resize", seat);
for (const m of [plain, matchMedia("(prefers-reduced-motion: reduce)")]) m.addEventListener("change", seat);
/** 换页的动画开始以前叫，等它做完再开始；动画放完再叫一次 `false`。
    动画里浏览器把底栏当成一张画，弯折背景的那块不按形状裁，水滴会变成方的，所以动画里不弯。 */
export async function turn(yes) {
  turning += yes ? 1 : -1;
  await water?.flat(turning > 0);
}
new MutationObserver(seat).observe(document.body, { attributes: true, attributeFilter: ["data-lit", "data-page", "data-material", "data-bar", "data-selected"] });
new MutationObserver(seat).observe(document.documentElement, { attributes: true, attributeFilter: ["data-effects", "data-tired", "data-keyboard"] });
