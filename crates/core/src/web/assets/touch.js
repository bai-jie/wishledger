// 手指：屏幕窄不窄、能不能动、把弹出的往下拖着关掉。

const narrow = matchMedia("(max-width: 760px)");
const less = matchMedia("(prefers-reduced-motion: reduce)");
/** 按手机的样子排。 */
export const small = () => narrow.matches;
/** 系统和用户都没有要减少动态。 */
export const moving = () => document.documentElement.dataset.effects !== "off" && !less.matches;

/** 从现在的位置动到 `to`。中途被停掉也算完。 */
export async function glide(e, to, duration = 200) {
  if (moving()) {
    await e.animate([{ transform: e.style.transform || "none" }, { transform: to }], { duration, easing: "cubic-bezier(.2, 0, 0, 1)" })
      .finished.catch(() => {});
  }
  e.style.transform = "";
}

/**
 * 从底部升起的，按住往下拖就关掉。`sheet(按在哪)` 返回那一块，没有就不管；里面往下滚过的先滚回去。
 * 只改位置，关不关由 `close(那一块)` 做。
 */
export function pull(box, sheet, close) {
  let hand;
  box.addEventListener("touchstart", (e) => {
    hand = undefined;
    const on = small() && e.touches.length === 1 && sheet(e.target);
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
