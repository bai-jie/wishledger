// 应用界面里的图片。应用只写是哪个文件，图由核心查过权限、重新编码后给（crates/core/src/ui/picture.rs）。
//
// 每张图先占好固定大小的位置，快看到时才取，所以页面不跳动。取过的只留在这一页的内存里，太多就放掉
// 离得远的。每次重画都再问一次核心还能不能看：权限关了、文件没了，这里也跟着没有。

import { fill, h } from "/dom.js";
import { appIcon, icon } from "/icons.js";

/** 同时取几张；一共留多少字节。 */
const AT_ONCE = 2;
const KEEP = 30_000_000;
/** 离看得见的地方多远就开始取。 */
const AHEAD = "400px";
/** 没有取到，多久以后再试。 */
const AGAIN = 5000;

/** 没有图时写的原因；还在取的不写。 */
export const WORDS = {
  later: "启用后才显示",
  not_allowed: "没有权限看",
  gone: "图片不在了",
  unreadable: "显示不了",
  failed: "没有取到",
};

/** 一张图的位置。`large`：要大图；`says`：没有图时写明原因，小的只有图标。 */
export function frame({ path, alt }, { large = false, says = true } = {}) {
  const e = h("span", { class: `ui-pic ${says ? "" : "tiny"}`, "data-state": "wait" });
  e.append(h("img", { alt, draggable: "false" }), h("span", { class: "ui-pic-says", role: "img", "aria-label": `${alt}，还没有显示出来` }));
  asked.set(e, { path, alt, large, says, key: keyOf({ path, large }) });
  return e;
}
const keyOf = ({ path, large }) => `${large ? "L" : "S"}${path}`;
/** 位置 → 要哪一张 */
const asked = new WeakMap();

function bytes(data) {
  const text = atob(data);
  const out = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) out[i] = text.charCodeAt(i);
  return out;
}

/**
 * `ask({ path, large, have })` 向核心取一张；没有就是启用前看，只画位置。`stale()`：界面已经重新画过，该刷新了。
 */
export function pictures(ask, stale = () => {}) {
  /** 键 → { url, size, mark, state, why, fresh 这次重画后问过了, busy, used } */
  const all = new Map();
  const near = new Set();
  const placed = new Set();
  /** 画布 → { list 要哪几张, changed 有变化时叫 }：它自己画，这里只管取 */
  const held = new Map();
  const wants = (e) => held.get(e)?.list ?? [asked.get(e)];
  let going = 0;
  let round = 0;
  let over = false;

  const watch = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) near[isIntersecting ? "add" : "delete"](target);
    next();
  }, { rootMargin: AHEAD });

  const of = (key) => all.get(key) ?? all.set(key, { state: "wait" }).get(key);

  function paint(e) {
    const { key, alt, says } = asked.get(e);
    const p = of(key);
    const img = e.querySelector("img");
    const why = e.querySelector(".ui-pic-says");
    if (p.url && img.getAttribute("src") !== p.url) {
      img.src = p.url;
      img.onload = () => behind(e, img);
      img.onerror = () => {
        if (img.getAttribute("src") !== of(key).url) return;
        drop(of(key), "unreadable");
        show(key);
      };
    }
    if (!p.url) {
      img.removeAttribute("src");
      e.querySelector("canvas")?.remove();
    }
    if (e.dataset.state === p.state && p.state !== "wait") return;
    e.dataset.state = p.state;
    const words = WORDS[p.state];
    why.setAttribute("aria-label", words ? `${alt}：${words}` : `${alt}，还没有显示出来`);
    fill(why, words && (says ? [appIcon("image"), h("b", {}, words), p.why && h("small", {}, p.why)] : appIcon("image")));
  }
  const show = (key) => {
    placed.forEach((e) => { if (asked.get(e).key === key) paint(e); });
    held.forEach(({ list, changed }) => { if (list.some((a) => a.key === key)) changed(); });
  };

  /** 单独的大图两边空着的地方：同一张图缩成十几个点再拉大，自然是糊的，不用滤镜。 */
  function behind(e, img) {
    if (!e.matches(".ui-image .ui-pic")) return;
    const c = e.querySelector("canvas") ?? h("canvas", { width: "16", height: "12", "aria-hidden": "true" });
    c.getContext("2d")?.drawImage(img, 0, 0, 16, 12);
    e.prepend(c);
  }

  function drop(p, state, why) {
    if (p.url) URL.revokeObjectURL(p.url);
    Object.assign(p, { url: undefined, mark: undefined, size: 0, state, why });
  }

  /** 放掉最久没用、现在看不到的。 */
  function makeRoom() {
    const needed = new Set([...near].flatMap(wants).map((a) => a.key));
    let total = [...all.values()].reduce((n, p) => n + (p.size ?? 0), 0);
    for (const [key, p] of [...all].sort((a, b) => a[1].used - b[1].used)) {
      if (total <= KEEP) return;
      if (!p.url || needed.has(key)) continue;
      total -= p.size;
      drop(p, "wait");
      p.fresh = false;
      show(key);
    }
  }

  async function load(key, { path, large }) {
    const p = of(key);
    p.busy = true;
    going++;
    const mine = round;
    let r;
    try {
      r = await ask({ path, large, have: p.mark ?? null });
    } catch (e) {
      if (e.code === "stale") {
        // 界面刚又画过一次；等新的画出来再取
        if (mine === round && !over) stale();
        r = null;
      } else {
        r = { state: "failed" };
      }
    }
    going--;
    p.busy = false;
    if (over) return;
    // 取的时候又重画过，就再问一次
    p.fresh = mine === round;
    p.used = performance.now();
    if (r?.state === "ready") {
      drop(p, "ready");
      const blob = new Blob([bytes(r.data)], { type: "image/jpeg" });
      Object.assign(p, { url: URL.createObjectURL(blob), size: blob.size, mark: r.mark });
      makeRoom();
    } else if (r?.state === "failed") {
      // 断线、太忙：已经有的先留着，过一会儿再试
      if (!p.url) drop(p, "failed");
      setTimeout(() => { p.fresh = false; next(); }, AGAIN);
    } else if (r && r.state !== "same") {
      drop(p, r.state, r.why);
    }
    show(key);
    next();
  }

  function next() {
    if (!ask || over) return;
    for (const e of near) {
      if (!e.isConnected) {
        forget(e);
        continue;
      }
      for (const a of wants(e)) {
        if (going >= AT_ONCE) return;
        const p = of(a.key);
        p.used = performance.now();
        if (!p.busy && !p.fresh) load(a.key, a);
      }
    }
  }

  function forget(e) {
    watch.unobserve(e);
    near.delete(e);
    placed.delete(e);
    held.delete(e);
  }

  return {
    /** 画布要的几张：`list` 每项写 `path`、`large`；可以再叫，换成新的。 */
    hold(e, list, changed) {
      const known = held.has(e);
      held.set(e, { list: list.map(({ path, large }) => ({ path, large, key: keyOf({ path, large }) })), changed });
      if (!known) watch.observe(e);
      next();
    },
    /** 现在有没有：`url`；没有时 `state` 是为什么。 */
    look(one) {
      if (!ask) return { state: "later" };
      const { state, url } = all.get(keyOf(one)) ?? { state: "wait" };
      return { state, url };
    },
    release: forget,
    /** 画完以后调用：记下新放进来的，去掉已经不在的。 */
    settle(root) {
      placed.forEach((e) => { if (!e.isConnected) forget(e); });
      for (const e of root.querySelectorAll(".ui-pic")) {
        if (placed.has(e) || !asked.has(e)) continue;
        placed.add(e);
        if (!ask) of(asked.get(e).key).state = "later";
        paint(e);
        watch.observe(e);
      }
    },
    /** 核心又画了一次：都再问一遍还能不能看。没变的不会重传。 */
    renew() {
      round++;
      all.forEach((p) => { p.fresh = false; });
      next();
    },
    stop() {
      over = true;
      watch.disconnect();
      all.forEach((p) => drop(p, "wait"));
    },
  };
}

/**
 * 看大图：盖住整个窗口，所以上面一直有系统写的一行说明是哪个应用的，图片画得再像系统的页面也认得出来。
 * `all`：能前后翻的几张。`settle`：把里面的位置交给 `pictures`。
 */
export function viewer(root, name, all, at, settle) {
  let i = at;
  const says = h("div", {});
  const place = h("div", { class: "ui-viewer-place" });
  const under = h("p", { class: "ui-viewer-says" });
  const button = (says_, picture, onclick, cls = "") => h("button", { type: "button", class: `ui-viewer-button ${cls}`, "aria-label": says_, onclick }, icon(picture));
  const back = button("上一张", "back", () => go(-1), "side left");
  const on = button("下一张", "next", () => go(1), "side right");
  const d = h("dialog", { class: "ui-viewer", "aria-label": "看大图" },
    h("header", {}, says, button("关闭", "close", () => d.close())), place, all.length > 1 && [back, on], under);

  function draw() {
    const v = all[i];
    fill(says, h("small", {}, "应用“", h("bdi", {}, name), "”提供的图片", all.length > 1 && `，第 ${i + 1} 张，共 ${all.length} 张`), h("strong", {}, v.alt));
    const e = frame(v, { large: true });
    e.addEventListener("click", () => { if (e.dataset.state === "ready") place.classList.toggle("zoomed"); });
    place.classList.remove("zoomed");
    fill(place, e);
    fill(under, v.caption);
    under.hidden = !v.caption;
    back.disabled = i === 0;
    on.disabled = i === all.length - 1;
    settle(d);
  }
  function go(step) {
    const to = i + step;
    if (to < 0 || to >= all.length) return;
    i = to;
    draw();
    if (document.activeElement === document.body) (step > 0 ? back : on).focus();
  }

  d.addEventListener("keydown", (e) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (step && !place.classList.contains("zoomed")) go(step);
    // 应用弹出的东西还在下面开着，这一下只关大图
    if (e.key === "Escape") e.stopPropagation();
  });
  // 左右划
  let from = null;
  place.addEventListener("pointerdown", (e) => { from = e.pointerType === "touch" && e.isPrimary ? [e.clientX, e.clientY] : null; });
  place.addEventListener("pointerup", (e) => {
    if (!from || place.classList.contains("zoomed")) return;
    const [x, y] = [e.clientX - from[0], e.clientY - from[1]];
    if (Math.abs(x) > 50 && Math.abs(x) > 2 * Math.abs(y)) go(x < 0 ? 1 : -1);
  });

  // 手机上按“返回”是关掉大图，不是离开这个应用
  history.pushState({ picture: true }, "");
  let returned = false;
  const left = () => {
    // 页面刚打开时，有的浏览器也会报一次，这时还没有离开
    if (history.state?.picture) return;
    returned = true;
    d.close();
  };
  window.addEventListener("popstate", left);
  d.addEventListener("close", () => {
    window.removeEventListener("popstate", left);
    if (!returned && d.isConnected && history.state?.picture) history.back();
    d.remove();
  });
  root.append(d);
  d.showModal();
  draw();
}
