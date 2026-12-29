// 手指：屏幕窄不窄、能不能动、把弹出的往下拖着关掉。

import { LOOK, easing } from "/motion.js";

const narrow = matchMedia("(max-width: 760px)");
const less = matchMedia("(prefers-reduced-motion: reduce)");
/** 按手机的样子排。 */
export const small = () => narrow.matches;
/** 系统和用户都没有要减少动态。 */
export const moving = () => document.documentElement.dataset.effects !== "off" && !less.matches;

/** 全部动作共用的两条曲线：--spring 稍微过头（按下、弹回），--sheet 不过头（换页、弹出）。 */
const curves = { spring: easing(LOOK.x), sheet: easing(LOOK.sheet) };
for (const [name, c] of Object.entries(curves)) {
  if (!c) continue;
  document.documentElement.style.setProperty(`--${name}`, c.curve);
  document.documentElement.style.setProperty(`--${name}-ms`, `${c.ms}ms`);
}

/** 换页、弹出用的时间和曲线，给 `animate`。 */
export const sheet = { duration: curves.sheet?.ms ?? 300, easing: curves.sheet?.curve ?? "cubic-bezier(.2, 0, 0, 1)" };

/** 从现在的位置动到 `to`。中途被停掉也算完。 */
export async function glide(e, to, duration = sheet.duration) {
  if (moving()) {
    await e.animate([{ transform: e.style.transform || "none" }, { transform: to }], { ...sheet, duration })
      .finished.catch(() => {});
  }
  e.style.transform = "";
}

/**
 * 从底部升起的，按住往下拖就关掉。`which(按在哪)` 返回那一块，没有就不管；里面往下滚过的先滚回去。
 * 只改位置，关不关由 `close(那一块)` 做。
 */
export function pull(box, which, close) {
  let hand;
  box.addEventListener("touchstart", (e) => {
    hand = undefined;
    const on = small() && e.touches.length === 1 && which(e.target);
    if (!on || e.target.closest("textarea, select, input:not([type=checkbox], [type=radio])")) return;
    for (let x = e.target; x && x !== on.parentElement; x = x.parentElement) if (x.scrollTop > 0) return;
    hand = { on, x: e.touches[0].clientX, y: e.touches[0].clientY, time: e.timeStamp, down: 0, held: false };
  }, { passive: true });
  box.addEventListener("touchmove", (e) => {
    if (!hand) return;
    const down = e.touches[0].clientY - hand.y;
    const aside = Math.abs(e.touches[0].clientX - hand.x);
    if (!hand.held && (e.touches.length > 1 || down < -4 || aside > Math.max(8, down))) {
      hand = undefined;
      return;
    }
    if (down > 0 && e.cancelable) e.preventDefault();
    if (!hand.held && down < 8) return;
    hand.held = true;
    hand.down = Math.max(0, down);
    hand.on.style.transform = `translateY(${hand.down}px)`;
  }, { passive: false });
  const end = (e) => {
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    const fast = h.down > 40 && h.down / (e.timeStamp - h.time) > 0.5;
    if (e.type === "touchend" && (fast || h.down > h.on.offsetHeight * 0.35)) close(h.on);
    else glide(h.on, "none");
  };
  box.addEventListener("touchend", end);
  box.addEventListener("touchcancel", end);
}

/** 浮着的一小条：往左、往右或往下划就关掉，划一点放手会回来。 */
export function flick(box, close) {
  let hand;
  let slid = false;
  box.addEventListener("dragstart", (e) => e.preventDefault());
  box.addEventListener("pointerdown", (e) => {
    slid = false;
    hand = e.isPrimary && e.button === 0 ? { x: e.clientX, y: e.clientY, held: false, by: 0 } : undefined;
  });
  box.addEventListener("pointermove", (e) => {
    if (!hand) return;
    const x = e.clientX - hand.x;
    const y = Math.max(0, e.clientY - hand.y);
    if (!hand.held) {
      if (Math.max(Math.abs(x), y) < 8) return;
      hand.held = slid = true;
      hand.aside = Math.abs(x) >= y;
      box.setPointerCapture(e.pointerId);
    }
    hand.by = hand.aside ? x : y;
    box.style.transform = hand.aside ? `translateX(${x}px)` : `translateY(${y}px)`;
  });
  const end = async (e) => {
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    if (e.type === "pointerup" && Math.abs(h.by) > (h.aside ? 60 : 24)) {
      await glide(box, h.aside ? `translateX(${Math.sign(h.by) * 110}vw)` : "translateY(200px)");
      close();
    } else glide(box, "none");
  };
  box.addEventListener("pointerup", end);
  box.addEventListener("pointercancel", end);
  // 划完跟来的点击不算
  box.addEventListener("click", (e) => {
    if (!slid || e.detail === 0) return;
    e.preventDefault();
    e.stopPropagation();
  }, true);
}

/**
 * 按住一行往左滑，露出 `.ui-swipe` 里的按钮。`row(按在哪)` 返回那一行，没有就不管；
 * 松手后由 `settle(那一行, 露出多宽)` 定下来。上下滚动照常归浏览器（样式里写了 touch-action: pan-y）。
 */
export function slide(box, row, settle) {
  let hand;
  const offset = (line) => new DOMMatrix(getComputedStyle(line).transform).m41;
  box.addEventListener("touchstart", (e) => {
    const on = e.touches.length === 1 && row(e.target);
    const line = on && on.querySelector(".ui-line");
    hand = on ? { on, line, wide: line.querySelector(".ui-swipe").offsetWidth, x: e.touches[0].clientX, y: e.touches[0].clientY, time: e.timeStamp, from: offset(line), to: 0, held: false } : undefined;
  }, { passive: true });
  box.addEventListener("touchmove", (e) => {
    if (!hand) return;
    const by = e.touches[0].clientX - hand.x;
    const down = Math.abs(e.touches[0].clientY - hand.y);
    if (!hand.held && (e.touches.length > 1 || down > 10)) {
      hand = undefined;
      return;
    }
    if (!hand.held && Math.abs(by) < 10) return;
    hand.held = true;
    hand.to = Math.min(0, Math.max(-hand.wide - 12, hand.from + by));
    hand.line.style.transition = "none";
    hand.line.style.transform = `translateX(${hand.to}px)`;
  }, { passive: true });
  const end = (e) => {
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    const by = h.to - h.from;
    const fast = Math.abs(by) > 24 && Math.abs(by) / (e.timeStamp - h.time) > 0.4;
    settle(h.on, e.type === "touchend" && (fast ? by < 0 : h.to < -h.wide / 2) ? h.wide : 0);
  };
  box.addEventListener("touchend", end);
  box.addEventListener("touchcancel", end);
}
