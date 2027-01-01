// 打开另一台设备（docs/design/devices.md 的“打开另一台的页面”）：上面一条由这一台画，下面的框里是那一台自己的页面。
//
// 框里的不可信：它在另一个来源，碰不到这一层。这里也从不听它说话（没有 message 监听），
// 上面写的都是这一台自己知道的：你给它起的名字、怎么连着的、断开的原因。

import { there } from "/api.js";
import { button, empty, fill, h, message, u } from "/dom.js";
import { enter, hear } from "/look.js";
import { BACK, left } from "/return.js";
import { time } from "/words.js";

const device = location.pathname.split("/").at(-1);
const bar = document.getElementById("there");
const main = document.getElementById("main");
const how = h("span", { class: "there-how", role: "status" });
const more = h("div", { class: "there-more", role: "status" });
const who = h("span", { class: "there-who" });

/** 打开以后先到哪一张待批准的卡：由自己的页面带来，只收数字（api.js 的 `openDevice`）。 */
const [, ask] = /^#ask-(\d{1,15})$/.exec(location.hash) ?? [];

let frame;
/** 上次写的，一样就不重画，免得屏幕阅读器一直念。 */
let told = "";

const name = (d) => ["“", h("strong", {}, u(d.name)), "”"];

/** 怎么连着的。来回的时间四舍五入，不然每次都在跳。 */
function route({ relayed, round_trip: ms }) {
  const way = relayed === null ? "已连上" : relayed ? "经中转" : "直连";
  return ms === null || ms < 5 ? way : `${way}，来回 ${ms < 100 ? Math.round(ms / 10) * 10 : Math.round(ms / 50) * 50} 毫秒`;
}

const words = { connecting: "正在连接…", down: "连不上，正在再试", refused: "它不让这一台操作" };
const todo = (d) => h("p", {}, "最后一次在线：", time(d.seen), "。看看它是不是开着、连着网、运行着 wishledger；睡着了也连不上。会一直再试。");

function draw(d) {
  const { is, why } = d.state;
  // 不让看了：框也收掉，看过的内容不留在屏幕上
  if (is === "refused") frame = undefined;
  const now = JSON.stringify([d.name, d.state, !!frame, is === "down" && Math.floor(Date.now() / 60_000)]);
  if (now === told) return;
  told = now;
  document.title = `正在操作“${d.name}”`;
  fill(who, frame ? "正在操作" : "打开", name(d));
  how.classList.toggle("lost", is === "down" || is === "refused");
  fill(how, words[is] ?? route(d.state));
  fill(more, frame && is === "down" && [h("p", {}, "下面还是断开以前的样子，现在点什么都不会做。原因：", why, "。"), todo(d)]);
  if (frame) return;
  if (is === "down") fill(main, h("div", { class: "page" }, empty(["连不上", name(d)], h("p", {}, why), todo(d))));
  else if (is === "refused") fill(main, h("div", { class: "page" }, empty([name(d), "不让这一台操作"], h("p", {}, why))));
  else fill(main, h("div", { class: "page" }, h("p", { class: "loading", role: "status" }, "正在连接", name(d), "…")));
}

async function open(d) {
  const { url } = await there("open", device);
  frame = h("iframe", {
    title: `${d.name} 的页面`, src: ask ? `${url}/approvals/${ask}` : url,
    // 没有写的都不行：换掉这一层、开新窗口、弹窗、下载、全屏。和核心给它写的头一样（http.rs 的 SANDBOX）
    sandbox: "allow-scripts allow-same-origin allow-forms", allow: "clipboard-write",
  });
  frame.addEventListener("load", () => frame.focus(), { once: true });
  fill(main, frame);
}

/** 不用再问了：框也收起来，免得还能点。`tab` 是窗口的标题。 */
function end(tab, title, ...say) {
  document.title = tab;
  frame = undefined;
  fill(more);
  fill(how);
  fill(main, h("div", { class: "page" }, empty(title, say)));
}

let quick = 0;
async function look() {
  let wait = 2000;
  try {
    const { device: d, look: own } = await there("look", device);
    hear({ look: own });
    if (d.state.is === "up" && !frame) await open(d);
    draw(d);
    // 刚开始连的时候多问几次，连上了马上就看得到
    if (d.state.is === "connecting" && quick < 40) wait = 50 * ++quick;
    if (d.state.is === "refused") wait = 10_000;
  } catch (e) {
    if (e.code === "logged-out") {
      // 桌面版看到这个标题，就自己换一个新的网址，和 main.js 的 `loggedOut` 一样
      return end("需要重新打开", "请重新打开界面", h("p", {}, "为了安全，后台每次启动后都要重新打开一次。"),
        h("p", {}, "在终端里运行："), h("pre", { class: "command" }, "wishledger ui"), h("p", {}, "桌面版会自动重新打开。"));
    }
    if (e.code === "unknown_device") return end("打不开那台设备", "打不开那台设备", h("p", {}, message(e)));
    told = "";
    how.classList.add("lost");
    fill(how, e.code === "offline" ? "连不上这一台的后台" : message(e));
  }
  setTimeout(look, wait);
}

fill(bar, h("div", { class: "there-line" }, who, how, button("关掉", async () => {
  await there("close", device).catch(() => {});
  location.replace(`/${BACK}`);
})), more);
// 桌面版的外壳要看这一台自己的某一页（如点了通知），或交来一个应用文件：回到自己的页面。
// 文件不在这里接，外壳等那边打开了会再给一次
window.addEventListener("hashchange", () => {
  if (location.hash.startsWith("#/")) location.replace(`/${location.hash}`);
});
window.addEventListener("wishledger-file", () => location.replace(`/${BACK}`));
left();
enter("there");
look();
