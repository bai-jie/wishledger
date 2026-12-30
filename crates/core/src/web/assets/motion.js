// 一排格子上的水滴怎么动：按下就有反应，跟手，尾巴粘在后面，松手按速度甩到位，半路能抓住、掉头。
// 只算数，不碰样子；长度是 CSS 像素，时间是秒。

/**
 * 全部动作共用的数，只改这里。弹簧是 [每秒弧度, 阻尼]：`x` 按钮、卡片、水滴，会稍微过头；`sheet` 换页、弹出，不过头。
 * throw：松手后按速度多走几秒；stretch most taper：尾巴拖多长、最长多长、收多窄；wide tall：提起来时大多少；
 * edge power rim zoom spread：从边往里多宽在弯、最多弯多少、边上弯多少、中间放大几倍、红蓝比绿多弯少弯几成。
 */
export const LOOK = {
  sheet: [22, 1],
  x: [17, 0.68],
  lift: [24, 0.62],
  tail: [19, 0.46],
  throw: 0.11,
  stretch: 0.95,
  most: 52,
  taper: 0.5,
  wide: 0.16,
  tall: 0.28,
  edge: 15,
  power: 3.4,
  rim: 1.2,
  zoom: 1.09,
  spread: 0.2,
};

/** 外观里的“动作”：按钮、卡片用的弹簧。lively 过头约一成，和 Material 3 Expressive 差不多。 */
export const PACES = { calm: [26, 1], normal: LOOK.x, lively: [19, 0.6] };

const clamp = (x, a, b) => Math.min(b, Math.max(a, x));

/** 弹簧：[每秒弧度, 阻尼]。阻尼小于 1 会过头再回来。换目标时速度不断。 */
export function spring([speed, damping], at = 0) {
  return {
    at, to: at, v: 0, grip: 1,
    step(dt) {
      for (let left = dt; left > 0; left -= 1 / 240) {
        const d = Math.min(left, 1 / 240);
        this.v += (speed * speed * this.grip * (this.to - this.at) - 2 * damping * speed * this.v) * d;
        this.at += this.v * d;
      }
    },
    still(near) { return Math.abs(this.to - this.at) < near && Math.abs(this.v) < near * 20; },
    stop() { this.at = this.to; this.v = 0; },
  };
}

/** 把弹簧变成 CSS 的动作曲线：{ curve, ms }。`v`：开始时就有多快，每秒走完全程的几倍；再快也不冲过头。
    浏览器不认识就没有，用样式里写的。 */
export function easing(numbers, v = 0) {
  const s = spring(numbers);
  s.to = 1;
  s.v = clamp(v, -numbers[0], numbers[0]);
  const points = [0];
  while (points.length < 60 && !s.still(.004)) {
    s.step(1 / 60);
    points.push(s.at);
  }
  points[points.length - 1] = 1;
  const curve = `linear(${points.map((p) => p.toFixed(3)).join(", ")})`;
  return CSS.supports("animation-timing-function", curve) ? { curve, ms: Math.round((points.length - 1) * 1000 / 60) } : undefined;
}

/** 手指移开这么多才算拖，不然是点。 */
const SLIP = 10;

/** 水滴。先用 `layout` 说每格的中心在哪，再把手指交给 `grab`、`move`、`release`，每帧 `step` 一次。
    `onpass(i)`：手指或水滴到了另一格，适合轻轻震一下；`onpick(i, again)`：松手选了哪格，again 是原来就在这格；
    `calm()`：用户要少些动画时回答 true，就直接到位。 */
export function slider({ start = 0, look = LOOK, onpass = () => {}, onpick = () => {}, calm = () => false } = {}) {
  const x = spring(look.x), lift = spring(look.lift), tail = spring(look.tail);
  let places = [0], chosen = start, over = start, held = false, finger = 0, gap = 0, speed = 0;
  // 手指按在哪里、有没有拖开、拖得多快。选哪格只看手指：水滴赶过来的路上不算
  let from = 0, dragged = false, before = 0, hurry = 0;

  const near = (at) => places.reduce((best, p, i) => (Math.abs(p - at) < Math.abs(places[best] - at) ? i : best), 0);
  // 拉过头越来越紧
  const soft = (at) => {
    const a = places[0], b = places.at(-1), out = at < a ? at - a : at > b ? at - b : 0;
    return out ? (out < 0 ? a : b) + Math.sign(out) * 26 * (1 - Math.exp(-Math.abs(out) / 60)) : at;
  };
  const pass = (i) => { if (i !== over) { over = i; onpass(i); } };
  const stop = () => { for (const s of [x, lift, tail]) s.stop(); };

  return {
    /** 水滴的头在哪；提起来多少，0 到 1，会稍微过头；头比尾巴快多少，有正负，最多 look.most。 */
    get at() { return x.at; },
    get lift() { return lift.at; },
    get lag() { return clamp(x.at - tail.at, -look.most, look.most); },
    get held() { return held; },
    get chosen() { return chosen; },

    /** 每格中心，从小到大。大小变了再叫一次。 */
    layout(centres) {
      places = centres;
      chosen = Math.min(chosen, places.length - 1);
      if (held) return;
      x.to = places[chosen];
      x.stop();
      tail.to = x.at;
      tail.stop();
    },
    grab(at) {
      held = true;
      finger = from = before = at;
      dragged = false;
      hurry = 0;
      gap = x.at - soft(at);
      speed = x.v;
      lift.to = 1;
      lift.v = Math.max(lift.v, 9);
      pass(near(at));
    },
    move(at) {
      if (!held) return;
      finger = at;
      dragged ||= Math.abs(at - from) > SLIP;
    },
    /** 松手。cancelled：不算数，回到原来那格。 */
    release(cancelled = false) {
      if (!held) return;
      held = false;
      lift.to = 0;
      x.v = speed;
      const i = cancelled ? chosen : near(dragged ? soft(finger) + clamp(hurry, -1800, 1800) * look.throw : finger);
      const again = i === chosen;
      chosen = i;
      x.to = places[i];
      pass(i);
      if (!cancelled) onpick(i, again);
    },
    /** 不是手指选的（键盘、返回、地址变了）：滑过去，不叫 onpick。 */
    go(i) {
      if (held || i === chosen) return;
      chosen = over = i;
      x.to = places[i];
    },
    /** 走 dt 秒，回答还要不要接着画。 */
    step(dt) {
      if (held) {
        gap = calm() ? 0 : gap * Math.exp(-dt * 20);
        const was = x.at;
        x.at = soft(finger) + gap;
        x.v = 0;
        speed += ((x.at - was) / dt - speed) * (1 - Math.exp(-dt * 30));
        hurry += ((finger - before) / dt - hurry) * (1 - Math.exp(-dt * 30));
        before = finger;
        pass(near(x.at));
      } else {
        x.step(dt);
        speed = x.v;
      }
      tail.to = x.at;
      // 刚拉开时粘得住，拉远了才跟得快
      tail.grip = .4 + .6 * Math.min(1, Math.abs(x.at - tail.at) / 20);
      tail.step(dt);
      // 停下来时尾巴不甩到头尾两格外面去，不然会伸出底栏
      const inside = clamp(tail.at, places[0], places.at(-1));
      if (!held && inside !== tail.at) { tail.at = inside; tail.v = 0; }
      lift.step(dt);
      if (calm()) {
        tail.stop();
        lift.stop();
        if (!held) stop();
      }
      if (held) return true;
      if (!x.still(.05) || !lift.still(.002) || !tail.still(.05)) return true;
      stop();
      return false;
    },
  };
}

/** 把一个元素上的手指、鼠标交给水滴。`place(e)`：指针在水滴的坐标里是多少；`when(e)`：这一下归不归它；`run`：开始画，见 `ticker`。
    里面可以是真的链接：键盘和读屏照常用，点按由 onpick 处理。元素要有 touch-action: none。 */
export function hold(element, drop, { place, when, run }) {
  let pointer, done = -Infinity;
  const end = (cancelled) => (e) => {
    if (e.pointerId !== pointer) return;
    pointer = undefined;
    if (!cancelled) done = e.timeStamp;
    drop.release(cancelled);
    run();
  };
  element.addEventListener("pointerdown", (e) => {
    if (pointer !== undefined || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || !when(e)) return;
    pointer = e.pointerId;
    element.setPointerCapture(pointer);
    drop.grab(place(e));
    run();
  });
  element.addEventListener("pointermove", (e) => { if (e.pointerId === pointer) drop.move(place(e)); });
  element.addEventListener("pointerup", end(false));
  element.addEventListener("pointercancel", end(true));
  element.addEventListener("lostpointercapture", end(true));
  // 松手后跟着来的点击已经算过了；鼠标拖链接会变成拖放，也不要
  element.addEventListener("click", (e) => {
    // 程序点的（onpick 里）要放过去
    if (!e.isTrusted || e.timeStamp - done > 400) return;
    done = -Infinity;
    e.preventDefault();
    e.stopPropagation();
  }, true);
  element.addEventListener("dragstart", (e) => e.preventDefault());
}

/** 有东西在动时才每帧叫 `step(秒, now)`，它回答 false 就停；回来的函数用来开始。 */
export function ticker(step) {
  let running = false, last = 0;
  const frame = (now) => {
    const dt = last ? clamp((now - last) / 1000, .001, .05) : 1 / 60;
    last = now;
    if (step(dt, now)) requestAnimationFrame(frame);
    else { running = false; last = 0; }
  };
  return () => { if (!running) { running = true; requestAnimationFrame(frame); } };
}
