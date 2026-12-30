// 手指：屏幕窄不窄、能不能动、把弹出的往下拖着关掉。

import { LOOK, PACES, easing } from "/motion.js";

const narrow = matchMedia("(max-width: 760px)");
const less = matchMedia("(prefers-reduced-motion: reduce)");
/** 按手机的样子排。 */
export const small = () => narrow.matches;
/** 系统和用户都没有要减少动态。 */
export const moving = () => document.documentElement.dataset.effects !== "off" && !less.matches;

/** 全部动作共用的两条曲线：--spring 稍微过头（按下、弹回），--sheet 不过头（换页、弹出）。 */
const curves = { spring: easing(LOOK.x), sheet: easing(LOOK.sheet) };
const put = (name, c) => {
  if (!c) return;
  document.documentElement.style.setProperty(`--${name}`, c.curve);
  document.documentElement.style.setProperty(`--${name}-ms`, `${c.ms}ms`);
};
for (const [name, c] of Object.entries(curves)) put(name, c);
let now = "normal";
/** 换成外观里选的弹性；换页、弹出不变，免得过头时露出边。 */
export function pace(name) {
  if (name === now || !PACES[name]) return;
  now = name;
  put("spring", easing(PACES[name]));
}

/** 换页、弹出用的时间和曲线，给 `animate`。 */
export const sheet = { duration: curves.sheet?.ms ?? 300, easing: curves.sheet?.curve ?? "cubic-bezier(.2, 0, 0, 1)" };

/** 同一条曲线，从松手时的速度接着动：`v` 是每秒走完剩下的几倍，往回走是负的。 */
export const flung = (v) => {
  const c = easing(LOOK.sheet, v);
  return c ? { duration: c.ms, easing: c.curve } : sheet;
};

/** 每个元素最近一次的 `glide`：半路又被抓住时，上一次的就不算了。 */
const gliding = new WeakMap();
/** 从现在的位置动到 `to`，照 `how`（不写就是换页那一条）。中途被停掉也算完。 */
export async function glide(e, to, how) {
  const a = moving() ? e.animate([{ transform: e.style.transform || "none" }, { transform: to }], { ...sheet, ...how }) : undefined;
  gliding.set(e, a);
  await a?.finished.catch(() => {});
  if (gliding.get(e) === a) e.style.transform = e.style.willChange = "";
}
/** 抓住一样可能还在动的（刚升起来、正弹回去）：停在现在的地方，返回往下了多少。 */
function grab(e) {
  const at = new DOMMatrix(getComputedStyle(e).transform).m42;
  gliding.delete(e);
  for (const a of e.getAnimations()) a.cancel();
  return at;
}

/** 手指移开这么多才算拖。只有这一段不跟着动，多走的马上跟上：手机忙时一整下快甩可能只送来一个事件，全扣掉就等于没动。 */
const SLIP = 8;

/** 手指有多快，像素每毫秒：只看最近一小会儿，停一下再松手就是 0。`time`：什么时候按下的。 */
function speed(time) {
  let [at, v] = [0, 0];
  const fade = (ms) => Math.exp(-ms / 30);
  return {
    move(to, now) {
      if (now > time) v += ((to - at) / (now - time) - v) * (1 - fade(now - time));
      [at, time] = [to, now];
    },
    at: (now) => v * fade(Math.max(0, now - time - 16)),
  };
}

/**
 * 从底部升起的，按住往下拖就关掉。`which(按在哪)` 返回那一块，没有就不管；里面往下滚过的先滚回去。
 * 只改位置，关不关由 `close(那一块, 照松手时的速度怎么走完)` 做。
 */
export function pull(box, which, close) {
  let hand;
  box.addEventListener("touchstart", (e) => {
    // 拖着时又放下一根手指：照旧跟着第一根
    if (e.touches.length > 1 && hand?.held) return;
    hand = undefined;
    const on = small() && e.touches.length === 1 && which(e.target);
    if (!on || e.target.closest("textarea, select, input:not([type=checkbox], [type=radio])")) return;
    for (let x = e.target; x && x !== on.parentElement; x = x.parentElement) if (x.scrollTop > 0) return;
    hand = { on, x: e.touches[0].clientX, y: e.touches[0].clientY, speed: speed(e.timeStamp), from: 0, down: 0, held: false };
  }, { passive: true });
  box.addEventListener("touchmove", (e) => {
    if (!hand) return;
    const down = e.touches[0].clientY - hand.y;
    const aside = Math.abs(e.touches[0].clientX - hand.x);
    if (!hand.held && (e.touches.length > 1 || down < -4 || aside > Math.max(SLIP, down))) {
      hand = undefined;
      return;
    }
    if (down > 0 && e.cancelable) e.preventDefault();
    hand.speed.move(down, e.timeStamp);
    if (!hand.held && down < SLIP) return;
    if (!hand.held) {
      // 从它现在的地方接着走，不会跳一下
      hand.from = grab(hand.on) - SLIP;
      // 拖着时自己是一层，不每一帧连着后面的页面重画一遍；放下就没有了
      hand.on.style.willChange = "transform";
      hand.held = true;
    }
    hand.down = Math.max(0, hand.from + down);
    hand.on.style.transform = `translateY(${hand.down}px)`;
  }, { passive: false });
  const end = (e) => {
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    const [v, tall] = [h.speed.at(e.timeStamp), h.on.offsetHeight];
    // 甩下去的，或拖过三分之一又没有往回收的
    if (e.type === "touchend" && (v > 0.5 && h.down > 24 || v > -0.3 && h.down > tall * 0.35)) close(h.on, flung(v * 1000 / Math.max(1, tall - h.down)));
    else glide(h.on, "none", flung(-v * 1000 / Math.max(1, h.down)));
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
    if (!e.isPrimary) return;
    slid = false;
    hand = e.button === 0 ? { x: e.clientX, y: e.clientY, speed: speed(e.timeStamp), held: false, by: 0 } : undefined;
  });
  box.addEventListener("pointermove", (e) => {
    if (!hand || !e.isPrimary) return;
    const x = e.clientX - hand.x;
    const y = Math.max(0, e.clientY - hand.y);
    if (!hand.held) {
      if (Math.max(Math.abs(x), y) < SLIP) return;
      hand.held = slid = true;
      hand.aside = Math.abs(x) >= y;
      hand.from = hand.aside ? Math.sign(x) * SLIP : SLIP;
      box.setPointerCapture(e.pointerId);
    }
    const far = hand.aside ? x : y;
    hand.by = far - hand.from;
    hand.speed.move(far, e.timeStamp);
    box.style.transform = hand.aside ? `translateX(${hand.by}px)` : `translateY(${Math.max(0, hand.by)}px)`;
  });
  const end = async (e) => {
    if (!e.isPrimary) return;
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    const v = h.speed.at(e.timeStamp);
    const fast = v * h.by > 0 && Math.abs(v) > 0.5;
    if (e.type === "pointerup" && (fast || Math.abs(h.by) > (h.aside ? 60 : 24)) && (h.aside || h.by > 0)) {
      await glide(box, h.aside ? `translateX(${Math.sign(h.by) * 110}vw)` : "translateY(200px)", flung(Math.abs(v) * 1000 / (h.aside ? innerWidth : 200)));
      close();
    } else glide(box, "none", flung(-v * 1000 / (h.by || 1)));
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

/** 正拿着一行。 */
let carrying = false;
/** 按多久算拿起来；之前手指动了，就是要滚动或往左滑。 */
const HOLD = 380;
/** 拿着的离屏幕上下边多近，页面就跟着滚。 */
const EDGE = 90;

/**
 * 拿起一行换位置：手指按住一会儿再拖，鼠标直接拖；按在 `.ui-grip` 上的不用等。`which(按在哪)` 返回那一行，
 * 没有就不管；`lift(行)` 拿起来了；`drop(行, 到第几个)` 放下了，没有换地方就没有第二个。Esc 放回去。
 */
export function carry(box, which, lift, drop) {
  let hand;
  let wait;
  /** 拖完跟来的点击不算。 */
  let moved = false;
  const middle = (r) => r.top + r.height / 2;

  function take() {
    const { on } = hand;
    const rows = [...on.parentElement.children];
    hand.spots = rows.map((e) => ({ e, top: e.offsetTop, height: e.offsetHeight }));
    hand.from = hand.to = rows.indexOf(on);
    hand.scroll = window.scrollY;
    hand.held = carrying = true;
    on.classList.add("carried");
    on.parentElement.classList.add("carrying");
    lift(on);
    follow();
  }

  /** 跟着手走，别的让开。 */
  function follow() {
    if (!hand?.held) return;
    if (!hand.on.isConnected) return end(false);
    const near = Math.min(hand.now - EDGE, 0) || Math.max(hand.now - (innerHeight - EDGE), 0);
    // 本来就在边上拿起来的，往那边拖才滚
    if (near && (hand.now - hand.y) * near > 0) window.scrollBy({ top: Math.sign(near) * Math.min(14, 2 + Math.abs(near) / 6), behavior: "instant" });
    const { spots, from, on } = hand;
    const mine = spots[from];
    const first = spots[0].top - mine.top;
    const last = spots.at(-1).top + spots.at(-1).height - mine.top - mine.height;
    const by = Math.min(last, Math.max(first, hand.now - hand.y + window.scrollY - hand.scroll));
    const at = middle(mine) + by;
    let to = from;
    spots.forEach((s, i) => {
      // 盖过那一行的一半就换
      const half = mine.height / 2;
      const away = i < from && at - half < middle(s) ? mine.height : i > from && at + half > middle(s) ? -mine.height : 0;
      if (away > 0) to = Math.min(to, i);
      if (away < 0) to = Math.max(to, i);
      if (i !== from) s.e.style.transform = away ? `translateY(${away}px)` : "";
    });
    hand.to = to;
    on.style.transform = `translateY(${by}px)`;
    requestAnimationFrame(follow);
  }

  async function end(done) {
    clearTimeout(wait);
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    moved = true;
    setTimeout(() => { moved = false; });
    const { on, spots, from } = h;
    const to = done ? h.to : from;
    const [mine, there] = [spots[from], spots[to]];
    if (!done) for (const s of spots) if (s.e !== on) s.e.style.transform = "";
    await glide(on, `translateY(${to > from ? there.top + there.height - mine.top - mine.height : there.top - mine.top}px)`, { duration: 160 });
    carrying = false;
    on.classList.remove("carried");
    on.parentElement?.classList.remove("carrying");
    for (const s of spots) s.e.style.transform = "";
    drop(on, to === from ? undefined : to);
  }

  const start = (e, x, y) => {
    if (carrying) return;
    clearTimeout(wait);
    const on = which(e.target);
    hand = on ? { on, x, y, now: y, grip: !!e.target.closest(".ui-grip") } : undefined;
  };
  box.addEventListener("touchstart", (e) => {
    if (e.touches.length > 1) return void end(false);
    start(e, e.touches[0].clientX, e.touches[0].clientY);
    if (hand && !hand.held && !hand.grip) wait = setTimeout(() => hand && take(), HOLD);
  }, { passive: true });
  box.addEventListener("touchmove", (e) => {
    if (!hand) return;
    const { clientX: x, clientY: y } = e.touches[0];
    if (hand.grip && !hand.held && Math.abs(y - hand.y) > 4) take();
    if (hand.held) {
      if (e.cancelable) e.preventDefault();
      hand.now = y;
    } else if (Math.hypot(x - hand.x, y - hand.y) > 8) {
      clearTimeout(wait);
      hand = undefined;
    }
  }, { passive: false });
  box.addEventListener("touchend", (e) => {
    if (hand?.held && e.cancelable) e.preventDefault();
    end(true);
  });
  box.addEventListener("touchcancel", () => end(false));
  // 按久了系统会弹出菜单、选中文字
  box.addEventListener("contextmenu", (e) => { if (hand && e.pointerType !== "mouse") e.preventDefault(); });

  box.addEventListener("pointerdown", (e) => { if (e.pointerType === "mouse" && e.button === 0) start(e, e.clientX, e.clientY); });
  box.addEventListener("dragstart", (e) => { if (e.target.closest?.(".moves")) e.preventDefault(); });
  const mouse = (f) => (e) => { if (hand && e.pointerType === "mouse") f(e); };
  // 拖到框外面、在外面松开也算
  const all = {
    pointermove: mouse((e) => {
      hand.now = e.clientY;
      if (!hand.held && Math.abs(e.clientY - hand.y) > 6) take();
    }),
    pointerup: mouse(() => end(true)),
    pointercancel: mouse(() => end(false)),
    keydown: (e) => {
      if (e.key !== "Escape" || !hand?.held) return;
      e.preventDefault();
      e.stopPropagation();
      end(false);
    },
  };
  for (const [type, f] of Object.entries(all)) document.addEventListener(type, f, true);
  box.addEventListener("click", (e) => {
    if (!moved || e.detail === 0) return;
    e.preventDefault();
    e.stopPropagation();
  }, true);
  return () => {
    end(false);
    for (const [type, f] of Object.entries(all)) document.removeEventListener(type, f, true);
  };
}

/**
 * 按住一行往左滑，露出 `.ui-swipe` 里的按钮。`row(按在哪)` 返回那一行，没有就不管；
 * 松手后由 `settle(那一行, 露出多宽)` 定下来。上下滚动照常归浏览器（样式里写了 touch-action: pan-y）。
 */
export function slide(box, row, settle) {
  let hand;
  const offset = (line) => new DOMMatrix(getComputedStyle(line).transform).m41;
  box.addEventListener("touchstart", (e) => {
    if (e.touches.length > 1 && hand?.held) return;
    const on = e.touches.length === 1 && row(e.target);
    const line = on && on.querySelector(".ui-line");
    hand = on ? { on, line, wide: line.querySelector(".ui-swipe").offsetWidth, x: e.touches[0].clientX, y: e.touches[0].clientY, speed: speed(e.timeStamp), from: offset(line), to: 0, held: false } : undefined;
  }, { passive: true });
  box.addEventListener("touchmove", (e) => {
    // 按久了，变成挪动这一行
    if (carrying) hand = undefined;
    if (!hand) return;
    const by = e.touches[0].clientX - hand.x;
    const down = Math.abs(e.touches[0].clientY - hand.y);
    if (!hand.held && (e.touches.length > 1 || down > 10)) {
      hand = undefined;
      return;
    }
    hand.speed.move(by, e.timeStamp);
    // 比往下拖的多一点，斜着滚动时不会滑开
    if (!hand.held && Math.abs(by) < 10) return;
    if (!hand.held) hand.from -= Math.sign(by) * 10;
    hand.held = true;
    hand.to = Math.min(0, Math.max(-hand.wide - 12, hand.from + by));
    hand.line.style.transition = "none";
    hand.line.style.transform = `translateX(${hand.to}px)`;
  }, { passive: true });
  const end = (e) => {
    const h = hand;
    hand = undefined;
    if (!h?.held) return;
    const v = h.speed.at(e.timeStamp);
    settle(h.on, e.type === "touchend" && (Math.abs(v) > 0.4 ? v < 0 : h.to < -h.wide / 2) ? h.wide : 0);
  };
  box.addEventListener("touchend", end);
  box.addEventListener("touchcancel", end);
}
