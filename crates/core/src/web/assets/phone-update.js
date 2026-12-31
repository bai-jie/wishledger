// 安卓版：下载新版本并请系统来装。用户在“关于”里点了才开始。

import { shell } from "/api.js";
import { action, exact, fill, h } from "/dom.js";

const mb = (n) => (n / 1024 ** 2).toFixed(1);

function bar({ got, total }) {
  if (!(total > 0)) return h("p", {}, `已下载 ${mb(got)} MB`);
  const part = Math.min(got / total, 1);
  const i = h("i");
  i.style.transform = `scaleX(${part})`;
  return [
    h("div", { class: "ui-progress about-progress", role: "progressbar", "aria-label": "下载", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": String(Math.round(part * 100)) }, i),
    h("p", {}, `已下载 ${mb(got)} MB，共 ${mb(total)} MB`),
  ];
}

/** 安卓版：到哪一步由外壳记着（`Update.kt`），离开这一页再回来还接得上。只告诉它是哪一版，网址由它自己去问核心。 */
export function onAndroid(r, page) {
  const box = h("div", { class: "about-package" });
  let timer;
  let shown;
  let state;
  const say = (what) => async () => draw(await shell("update", { do: what, name: r.name }));
  const note = h("div", {}, h("p", {}, "下完先核对和现在装着的是同一个签名，再由系统问你装不装。数据都留着。"),
    h("p", { class: "hint" }, "从 ", exact("github.com"), " 下载，有几十 MB，注意流量。"));
  const start = (text) => action(text, say("start"), { class: "primary" });
  const views = {
    none: () => [note, h("div", { class: "buttons" }, start("下载并安装"), page())],
    allow: () => [h("p", {}, "要先在系统里允许 wishledger 安装应用。它只用来装自己的新版本，每次系统都会再问你。允许后回到这里，会接着下载。"),
      h("div", { class: "buttons" }, action("去允许", say("allow"), { class: "primary" }), action("不装了", say("stop")))],
    downloading: (s) => [h("div", {}, bar(s)), h("div", { class: "buttons" }, action("取消", say("stop")))],
    checking: () => h("p", {}, "下好了，正在核对…"),
    installing: () => [h("p", {}, "核对过了，等你在系统的窗口里确认。装的时候 wishledger 会关掉，装好后再打开。"),
      h("div", { class: "buttons" }, action("取消", say("stop")))],
    ready: () => [h("p", {}, "下好了，也核对过了，还没有装。"),
      h("div", { class: "buttons" }, action("安装", say("install"), { class: "primary" }), action("删掉下载的", say("stop")))],
    failed: (s) => [h("p", { class: "error-text" }, s.why), note, h("div", { class: "buttons" }, start("重新下载"), page())],
  };
  function draw(s) {
    // 正在做的是另一版：在这里重新开始就会换掉它
    const now = s.name === r.name && views[s.state] ? s : { state: "none" };
    clearTimeout(timer);
    if (["downloading", "checking", "installing"].includes(now.state)) timer = setTimeout(look, 500);
    // 没有变就不重画，手指正按着的按钮还在
    const same = JSON.stringify(now);
    if (same === shown) return;
    shown = same;
    // 下载时只换进度，“取消”不动
    if (now.state === "downloading" && state === now.state) fill(box.firstChild, bar(now));
    else fill(box, views[now.state](now));
    state = now.state;
  }
  let live = false;
  async function look() {
    if (live && !box.isConnected) return document.removeEventListener("visibilitychange", back);
    live ||= box.isConnected;
    try {
      draw(await shell("update", { do: "look", name: r.name }));
    } catch (e) {
      if (!e.code) console.error(e);
      clearTimeout(timer);
      timer = setTimeout(look, 2000);
    }
  }
  // 从系统设置、安装的窗口回来
  const back = () => document.hidden || look();
  document.addEventListener("visibilitychange", back);
  draw({ state: "none" });
  setTimeout(look);
  return box;
}
