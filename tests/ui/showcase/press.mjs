// 逐个按住展示页里能按的东西，看按下的底色有没有画到自己、或所在卡片的圆角外面。由 shots.mjs 在手机宽度时调用，只在 Chromium 里：别的浏览器不能模拟手指。
// 样子相同、在卡片里的位置也相同的，全部状态里只按一次。

import fs from "node:fs";

/** 能按的，和它们的“样子”。 */
function find() {
  const PRESS = "button, a, summary, label.check, .choices label, .ui-check";
  const name = (e) => `${e.tagName}.${String(e.className?.baseVal ?? e.className)}`;
  const round = (e) => parseFloat(getComputedStyle(e).borderTopLeftRadius) > 0;
  window.pressable = [...document.querySelectorAll(PRESS)].filter((e) => {
    const r = e.getBoundingClientRect();
    if (!e.checkVisibility({ visibilityProperty: true, opacityProperty: true }) || e.disabled || e.closest("[inert]") || r.width < 4 || r.height < 4) return false;
    // 底栏的水滴自己动，图按下只缩小
    if (e.matches("#nav a, .ui-look, .look-preset")) return false;
    const top = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    return !!top && e.contains(top);
  });
  return pressable.map((e) => {
    let card = e.parentElement;
    while (card !== document.body && !round(card)) card = card.parentElement;
    const [r, c] = [e, card].map((x) => x.getBoundingClientRect());
    return [name(e), name(e.parentElement), name(card), r.top - c.top < 8, c.bottom - r.bottom < 8, Math.round(r.width / c.width * 5)].join(" ");
  });
}

/** 四个角各多圆：左上、右上、左下、右下。外观里“一行一块”的头尾两行，上下的角不一样。 */
const corners = (e) => {
  const [r, css] = [e.getBoundingClientRect(), getComputedStyle(e)];
  return ["TopLeft", "TopRight", "BottomLeft", "BottomRight"].map((c) => Math.min(parseFloat(css[`border${c}Radius`]) || 0, r.width / 2, r.height / 2));
};

/** 按住第 i 个；回答截哪一块、底色最多能到哪里。 */
function press(i) {
  const e = pressable[i];
  const shape = (x) => {
    const r = x.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height, r: corners(x) };
  };
  const word = `“${(e.innerText || e.ariaLabel || "").trim().replace(/\s+/g, " ").slice(0, 16)}”（${e.tagName.toLowerCase()}.${String(e.className).split(" ")[0]}）`;
  let card = e.parentElement;
  while (card !== document.body && !(parseFloat(getComputedStyle(card).borderTopLeftRadius) > 0)) card = card.parentElement;
  const within = [];
  const own = shape(e);
  if (Math.max(...own.r) > 0) within.push(own);
  if (card !== document.body) within.push(shape(card));
  else if (within.length === 0) within.push(own);
  const all = within.at(-1);
  const x = Math.max(0, Math.floor(all.x) - 20), y = Math.max(0, Math.floor(all.y) - 20);
  return { word, within, round: Math.max(...own.r) > 0, clip: { x, y, width: Math.min(innerWidth, Math.ceil(all.x + all.w) + 20) - x, height: Math.min(innerHeight, Math.ceil(all.y + all.h) + 20) - y } };
}
function touch(i, type) {
  const e = pressable[i];
  const r = e.getBoundingClientRect();
  const t = new Touch({ identifier: 1, target: e, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2 });
  e.dispatchEvent(new TouchEvent(type, { bubbles: true, cancelable: true, touches: type === "touchstart" ? [t] : [], changedTouches: [t] }));
}
const settle = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => {
  for (const a of document.getAnimations()) try { a.finish(); } catch { a.pause(); }
  requestAnimationFrame(() => requestAnimationFrame(done));
})));

/** 两张图里变了的点，有几个在形状外面（留 2 像素给边上的过渡）。在一个空页面里运行。 */
async function compare(before, after, clip, within) {
  const read = async (data) => {
    const b = await createImageBitmap(new Blob([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], { type: "image/png" }));
    const g = new OffscreenCanvas(b.width, b.height).getContext("2d");
    g.drawImage(b, 0, 0);
    return g.getImageData(0, 0, b.width, b.height);
  };
  const [a, z] = [await read(before), await read(after)];
  let [changed, out, where] = [0, 0, ""];
  for (let i = 0; i < a.data.length; i += 4) {
    if (Math.max(...[0, 1, 2].map((k) => Math.abs(a.data[i + k] - z.data[i + k]))) < 8) continue;
    changed += 1;
    const x = clip.x + (i / 4) % a.width + .5, y = clip.y + Math.floor(i / 4 / a.width) + .5;
    const inside = within.every((s) => {
      const cx = x - s.x - s.w / 2, cy = y - s.y - s.h / 2, r = s.r[(cy > 0 ? 2 : 0) + (cx > 0 ? 1 : 0)];
      const dx = Math.abs(cx) - (s.w / 2 - r), dy = Math.abs(cy) - (s.h / 2 - r);
      return Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) <= r + 2;
    });
    if (!inside) { out += 1; where ||= `${Math.round(x)}, ${Math.round(y)}`; }
  }
  return { changed, out, where };
}

const done = new Set();
/** `blank`：一个空页面，用来比图。回答没通过的。 */
export async function pressed(page, blank) {
  const bad = [];
  await page.evaluate(async () => {
    document.documentElement.toggleAttribute("data-phone", true);
    // 焦点框会跟着按钮一起缩，不是底色
    document.activeElement?.blur();
    // 提示会盖住下面的；打开别的设备时的外层没有提示
    document.getElementById("notice")?.replaceChildren();
    if (!window.pressing) (await import("/phone.js")).press();
    window.pressing = true;
  });
  await page.evaluate(`window.corners = ${corners}`);
  await page.evaluate(settle);
  const kinds = await page.evaluate(find);
  for (const [i, kind] of kinds.entries()) {
    if (done.has(kind)) continue;
    done.add(kind);
    // 页面自己可能正好在变（按钮过一会儿才能点），连着三次都这样才算
    for (let again = 2; again >= 0; again--) {
      // 悬浮的按钮停下来会自己挪开，每次都重新量；截图时也不能变窗口的大小，它贴着窗口底边
      const { word, within, round, clip } = await page.evaluate(press, i);
      if (clip.width < 1 || clip.height < 1) break;
      // 量的是窗口里的位置，截图要的是整页里的
      const [left, top] = await page.evaluate(() => [scrollX, scrollY]);
      const shot = () => page.screenshot({ clip: { ...clip, x: clip.x + left, y: clip.y + top }, encoding: "base64", captureBeyondViewport: false });
      const before = await shot();
      await page.evaluate(touch, i, "touchstart");
      await page.evaluate(settle);
      const after = await shot();
      // 外观里按下会变方的，照变了以后的形状
      const now = await page.evaluate((i) => corners(pressable[i]), i);
      if (round) within[0].r = within[0].r.map((r, k) => Math.min(r, now[k]));
      await page.evaluate(touch, i, "touchcancel");
      await new Promise((r) => setTimeout(r, 110));
      await page.evaluate(settle);
      const { changed, out, where } = await blank.evaluate(compare, before, after, clip, within);
      // 圆角画歪一点、按钮自己的影子变小，不算
      if (changed && out <= 12) break;
      // 页面重画过，按的已经是旧的：留给下一个有它的状态
      if (!await page.evaluate((i) => pressable[i].isConnected, i)) { done.delete(kind); break; }
      if (again) continue;
      bad.push(changed ? `按下的底色超出形状 ${out} 个点，如 ${where}：${word}` : `按下没有变化：${word}`);
      for (const [n, d] of [["1", before], ["2", after]]) fs.writeFileSync(`/out/press-${done.size}-${n}.png`, d, "base64");
    }
  }
  return bad;
}
export const count = () => done.size;
