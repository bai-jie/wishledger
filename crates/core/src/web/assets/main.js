// 导航：登录、每两秒问一次状态、按网址显示页面。

import { login, run, status } from "/api.js";
import { button, empty, fill, h, message } from "/dom.js";
import * as apps from "/apps.js";
import * as approvals from "/approvals.js";
import * as explain from "/explain.js";
import * as fix from "/fix.js";
import * as resources from "/resources.js";
import * as saved from "/saved.js";
import * as rules from "/rules.js";
import * as settings from "/settings.js";
import * as timeline from "/timeline.js";
import * as view from "/view.js";
import * as wish from "/wish.js";

const pages = [
  ["apps", "应用", apps.list],
  ["app", null, apps.one],
  ["open", null, view.show],
  ["data", null, saved.show],
  ["explain", null, explain.show],
  ["wish", "许愿", wish.show],
  ["fix", null, fix.one],
  ["timeline", "时间线", timeline.show],
  ["approvals", "待批准", approvals.show],
  ["rules", "规则", rules.show],
  ["resources", "模型", resources.show],
  ["settings", "设置", settings.show],
];

const nav = document.getElementById("nav");
const main = document.getElementById("main");

/** 页面共用的：最近一次状态。 */
const shared = { approvals: [], last_record: 0, samples: [], online: true };
let current = {};
let wishes = 0;

function drawNav() {
  const n = shared.approvals.length;
  const counts = { approvals: [n, `${n} 个请求等你批准`], wish: [wishes, `${wishes} 个问题等你回答`] };
  const at = { app: "apps", open: "apps", explain: "apps", data: "apps", fix: "timeline" }[current.name] ?? current.name;
  const focused = nav.contains(document.activeElement) && document.activeElement.getAttribute("href");
  fill(nav,
    h("p", { class: "brand" }, "wishledger"),
    h("ul", {}, pages.filter(([, text]) => text).map(([name, text]) => {
      const [count, label] = counts[name] ?? [0];
      return h("li", {}, h("a", { href: `#/${name}`, "aria-current": at === name ? "page" : undefined },
        text, count > 0 && h("span", { class: "count", "aria-label": label }, count)));
    })),
    h("p", { class: `connection ${shared.online ? "" : "lost"}`, role: "status" },
      shared.online ? "常驻进程在运行" : "连不上常驻进程"));
  if (focused) nav.querySelector(`a[href="${CSS.escape(focused)}"]`)?.focus();
  document.title = `${n > 0 ? `（${n} 个待批准）` : ""}${current.title ?? "wishledger"}`;
}

function parse() {
  const [path, query] = location.hash.replace(/^#\/?/, "").split("?");
  const [name, ...rest] = path.split("/");
  const page = pages.find(([p]) => p === name) ?? pages[0];
  let id;
  try {
    id = rest.length ? decodeURIComponent(rest.join("/")) : undefined;
  } catch {
    id = undefined;
  }
  return { page, id, query: new URLSearchParams(query) };
}

async function show(focus = true) {
  const { page: [name, text, f], id, query } = parse();
  const root = h("div", { class: `page page-${name}` });
  const here = { name, title: text ?? "应用", root };
  current.stop?.();
  current = here;
  drawNav();
  const slow = setTimeout(() => {
    if (current === here) fill(main, h("p", { class: "loading", role: "status" }, "正在读取…"));
  }, 250);
  try {
    const page = await f(root, { id, query, shared, reload: () => current === here && show(false) });
    if (current !== here) {
      page?.stop?.();
      return;
    }
    Object.assign(here, page);
    drawNav();
    fill(main, root);
  } catch (e) {
    if (current !== here) return;
    if (e.code === "logged-out") return loggedOut();
    // 应用不在了：应用页会说明
    if (e.code === "not_found" && ["open", "explain", "data"].includes(name)) return location.replace(`#/app/${encodeURIComponent(id)}`);
    fill(main, h("div", { class: "page" }, empty("这一页没有打开",
      h("p", {}, message(e)), button("再试一次", () => show()))));
  } finally {
    clearTimeout(slow);
  }
  if (focus) {
    window.scrollTo(0, 0);
    if (!here.focus?.()) main.focus({ preventScroll: true });
  }
}

let ended = false;
/** 有变化而页面还没有跟着重画（正在画，或取数据出错了）：下次再试。 */
let behind = false;
/** 正在跟着变化重画的页面。 */
let drawing;
/** 数过等你回答的许愿了。 */
let counted = false;
function loggedOut() {
  ended = true;
  current.stop?.();
  current = { title: "需要重新打开" };
  drawNav();
  nav.hidden = true;
  document.getElementById("offline")?.remove();
  fill(main, h("div", { class: "page" }, empty("请重新打开界面",
    h("p", {}, "为了安全，每次启动常驻进程后都要重新打开一次；链接也只能用一次。"),
    h("p", {}, "在终端里运行："), h("pre", { class: "command" }, "wishledger ui"),
    h("p", {}, "桌面版会自动重新打开；没有的话，点一下托盘里的图标。"))));
}

function online(yes) {
  if (shared.online === yes) return;
  shared.online = yes;
  drawNav();
  document.body.classList.toggle("offline", !yes);
  document.getElementById("offline")?.remove();
  if (!yes) {
    document.body.append(h("div", { id: "offline", role: "alert" },
      h("strong", {}, "连不上常驻进程。"),
      " 现在看到的可能已经过时。它如果停了，请在终端里运行 wishledger ui 重新打开（桌面版不用）；暂时断开会自动恢复。"));
  }
  // 刚断开时多半取不到数据；恢复后 poll 会再来一次
  Promise.resolve(current.changed?.(shared)).catch((e) => e.code || console.error(e));
}

/** 不让 `poll` 等它：重画可能很慢，这期间也要马上看到新的待批准。 */
async function redraw(page) {
  drawing = page;
  behind = false;
  try {
    await page.changed?.(shared);
  } catch (e) {
    behind = true;
    if (e.code === "logged-out") loggedOut();
    else if (e.code === "offline") online(false);
    else if (e.code !== "not_ready") console.error(e);
  } finally {
    if (drawing === page) drawing = undefined;
  }
}

async function poll() {
  if (ended) return;
  try {
    const s = await status();
    const news = s.last_record !== shared.last_record || !shared.online;
    const asked = JSON.stringify(s.approvals.map((a) => a.digest));
    const other = asked !== JSON.stringify(shared.approvals.map((a) => a.digest));
    Object.assign(shared, s);
    behind ||= news || other;
    online(true);
    if (news || !counted) {
      const w = await run("wishes", { limit: 10 });
      wishes = w.filter((x) => x.status === "question" && !x.uninstalled && !x.stuck).length;
    }
    if (news || other || !counted) drawNav();
    counted = true;
    if (behind && drawing !== current) redraw(current);
  } catch (e) {
    if (e.code === "logged-out") return loggedOut();
    if (e.code === "offline") online(false);
    // 正在退出：下次就连不上了
    else if (e.code !== "not_ready") console.error(e);
  }
  setTimeout(poll, shared.online ? 2000 : 1500);
}

async function start() {
  let ready = false;
  window.addEventListener("hashchange", () => {
    // 又用新的链接打开了同一个标签页
    if (location.hash.startsWith("#code=")) location.reload();
    // 还没登录完时只换了网址，登录完就显示那一页
    else if (ready && !ended) show();
  });
  try {
    await login();
    Object.assign(shared, await status());
  } catch (e) {
    if (e.code === "logged-out") return loggedOut();
    online(false);
  }
  ready = true;
  await show();
  poll();
}

start();
