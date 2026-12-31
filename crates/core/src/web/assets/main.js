// 导航：登录、每两秒问一次状态、按网址显示页面。

import { away, login, onPhone, run, status } from "/api.js";
import { button, empty, fill, h, message, putOff } from "/dom.js";
import { seat } from "/bar.js";
import * as moves from "/moves.js";
import { small } from "/touch.js";
import * as effects from "/effects.js";
import * as about from "/about.js";
import * as apps from "/apps.js";
import * as approvals from "/approvals.js";
import * as devices from "/devices.js";
import * as ports from "/ports.js";
import * as elsewhere from "/elsewhere.js";
import * as explain from "/explain.js";
import * as fix from "/fix.js";
import * as give from "/give.js";
import { may, meet } from "/guest.js";
import * as home from "/home.js";
import { ask, dressed, enter, hear, look, under, watch } from "/look.js";
import * as looks from "/looks.js";
import * as mail from "/mail.js";
import * as auto from "/auto.js";
import * as me from "/me.js";
import { drawNav as draw } from "/nav.js";
import * as phone from "/phone.js";
import * as prefill from "/prefill.js";
import * as resources from "/resources.js";
import { returned } from "/return.js";
import * as samples from "/samples.js";
import * as saved from "/saved.js";
import * as rules from "/rules.js";
import * as settings from "/settings.js";
import * as place from "/place.js";
import * as share from "/share.js";
import * as timeline from "/timeline.js";
import * as view from "/view.js";
import * as wish from "/wish.js";
import * as workbench from "/workbench.js";

/** 名字、标题（页面自己还可以换）、画它的函数。 */
const pages = [
  ["apps", "应用", home.show],
  ["app", null, apps.one],
  ["open", null, view.show],
  ["data", null, saved.show],
  ["share", null, share.show],
  ["received", "收到的应用", share.received],
  ["give", "交给哪个应用", give.show],
  ["explain", null, explain.show],
  ["wish", "许愿", wish.show],
  ["bench", "接着改", workbench.show],
  ["sample", "现成的应用", samples.one],
  ["fix", null, fix.one],
  ["timeline", "动态", timeline.show],
  ["approvals", "待批准", approvals.show],
  ["there", "待批准", elsewhere.show],
  ["rules", "规则", rules.show],
  ["auto", "自动同意", auto.show],
  ["me", "我的", me.show],
  ["devices", "我的设备", devices.show],
  ["ports", "端口转发", ports.show],
  ["look", "外观", looks.show],
  ["phone", "在手机上", phone.show],
  ["help", "帮助", me.help],
  ["about", "关于", about.show],
  ["resources", "模型", resources.show],
  ["mail", "邮箱", mail.show],
  ["settings", "记录", settings.show],
  ["place", "数据在哪", place.show],
];

const nav = document.getElementById("nav");
const main = document.getElementById("main");

/** 页面共用的：最近一次状态。 */
const shared = { approvals: [], elsewhere: [], last_record: 0, samples: [], online: true, apps: [] };
/** 从“我的”点进去的。 */
const inMe = ["approvals", "there", "rules", "auto", "resources", "mail", "settings", "place", "devices", "ports", "look", "phone", "help", "about"];
let current = {};
let wishes = 0;

function drawNav() {
  const n = shared.approvals.length + elsewhere.count(shared.elsewhere);
  const { name, id, tab } = current;
  if (draw(nav, { page: { name: small() && name ? moves.under(name, tab) : name, id }, approvals: n, wishes, online: shared.online, apps: shared.apps })) seat();
  document.title = `${n > 0 ? `（${n} 个待批准）` : ""}${current.title ?? "wishledger"}`;
}

function parse(to = location.hash) {
  const [path, query] = to.replace(/^#\/?/, "").split("?");
  const [name, ...rest] = path.split("/");
  const page = pages.find(([p]) => p === name) ?? pages[0];
  let id;
  try {
    id = rest.length ? decodeURIComponent(rest.join("/")) : undefined;
  } catch {
    id = undefined;
  }
  // 导航里的那几页，不是它们下面的
  const tab = ["apps", "wish", "timeline", "me"].includes(page[0]) && !id && !query;
  return { page, id, query: new URLSearchParams(query), tab };
}

/** 还没读完时先放的：手机上是几块空的，别处写着正在读取。 */
const waiting = () => h("div", { class: "page waiting" }, h("p", { class: "loading", role: "status" }, "正在读取…"),
  [0, 1, 2].map(() => h("p", { class: "blank", "aria-hidden": "true" })));

async function show(focus = true) {
  const { page: [name, text, f], id, query, tab } = parse();
  const root = h("div", { class: `page page-${name}` });
  const here = { name, id, tab, title: text ?? "应用", root };
  const was = current.name;
  const go = focus ? moves.arrive({ name, tab }, current.done) : { how: "none" };
  let { how } = go;
  current.stop?.();
  current = here;
  drawNav();
  // 退回来的，图表不再从头画一遍
  main.toggleAttribute("data-again", !!go.nodes);
  const up = () => inMe.includes(name) && h("div", { class: "up" },
    name === "auto" && id ? h("a", { class: "back", href: "#/auto" }, "自动同意")
    : name === "ports" && id ? h("a", { class: "back", href: "#/ports" }, "端口转发")
    : name === "ports" || name === "devices" && id ? h("a", { class: "back", href: "#/devices" }, "我的设备") : h("a", { class: "back", href: "#/me" }, "我的"));
  /** 放上去，滚到 `y`；第一次放时才动。 */
  const put = async (y, ...content) => {
    await go.out;
    await moves.free(go.out);
    if (current !== here) return;
    const first = how;
    how = "none";
    await effects.swap({ how: first, was, now: name, app: id }, () => {
      if (current !== here) return;
      // 离开时的样子，手势露出来时在后面，不然已经放上来了
      const old = document.getElementById("behind") ?? main;
      const change = () => {
        moves.drop(y !== undefined);
        enter(name, id);
        effects.at(name, dressed(name, id), tab);
        fill(main, content);
        if (y !== undefined) window.scrollTo(0, y);
      };
      // 换掉它：变了的平滑让开，不跳
      if (go.nodes && first === "none" && content[0] !== go.nodes) effects.ease(old, main, change);
      else change();
    });
  };
  try {
    // 有的页面不用等
    const drawing = Promise.resolve(f(root, { id, query, shared, reload: () => current === here && show(false) }));
    let drawn = false;
    drawing.then(() => { drawn = true; }, () => {});
    let early = go.nodes;
    if (!early && focus && await Promise.race([drawing.then(() => false), new Promise((r) => setTimeout(r, small() ? 100 : 250, true))])) {
      early = [up(), waiting()];
    }
    // 手势还在把旧的移走：等它的时候多半已经画好了，那就只换一次
    await go.out;
    if (drawn) early = undefined;
    if (early) await put(go.y ?? 0, early);
    const page = await drawing;
    if (current !== here) {
      page?.stop?.();
      return;
    }
    Object.assign(here, page);
    drawNav();
    // 先放的那一份可能已经滚过
    await put(!focus ? undefined : early && go.nodes ? window.scrollY : go.y ?? 0, up(), root);
    if (current !== here) return;
    here.done = true;
    here.shown?.();
  } catch (e) {
    if (current !== here) return;
    if (e.code === "logged-out") return loggedOut();
    // 应用不在了：应用页会说明
    if (e.code === "not_found" && ["open", "explain", "data", "share"].includes(name)) return moves.replace(`#/app/${encodeURIComponent(id)}`);
    await put(focus ? 0 : undefined, h("div", { class: "page" }, empty("这一页没有打开",
      h("p", {}, message(e)), button("再试一次", () => show()))));
    if (current !== here) return;
    if (e.code === "offline") {
      // 恢复以后自己再打开，不用等用户点
      online(false);
      here.changed = () => show(false);
    }
  }
  if (focus && (go.y !== undefined || !here.focus?.())) main.focus({ preventScroll: true });
}

let ended = false;
/** 有变化而页面还没有跟着重画（正在画，或取数据出错了）：下次再试。 */
let behind = false;
/** 正在跟着变化重画的页面。 */
let drawing;
/** 数过等你回答的许愿了。 */
let counted = false;

/** 不能再看了：清掉看过的，只留一句话。`tab` 是窗口的标题。 */
function only(tab, title, ...say) {
  moves.drop();
  current.stop?.();
  current = { title: tab };
  enter("logged-out");
  effects.at("logged-out", false);
  drawNav();
  nav.hidden = true;
  document.getElementById("offline")?.remove();
  fill(main, h("div", { class: "page" }, empty(title, say)));
}

function loggedOut() {
  ended = true;
  // 桌面版看到这个标题，就自己换一个新的网址（那边的 `shell.rs`）
  const tab = "需要重新打开";
  if (away()) return only(tab, "请重新打开这台设备", h("p", {}, "太久没有动，登录失效了。点最上面一条里的“关掉”，再打开一次。"));
  only(tab, "请重新打开界面",
    h("p", {}, "为了安全，后台每次启动后都要重新打开一次；链接也只能用一次。"),
    h("p", {}, "在终端里运行："), h("pre", { class: "command" }, "wishledger ui"),
    h("p", {}, "桌面版会自动重新打开；没有的话，点一下托盘里的图标。"));
}

/** 从别的设备来看，而这台不让看了：接着问，又让看了就重新打开。 */
let barred = false;
const bars = (e) => ["not_granted", "unknown_device"].includes(e.code);
function bar(e) {
  if (!barred) only("不能操作这台设备", "不能操作这台设备了", h("p", {}, message(e)));
  barred = true;
}

/** 从别的设备打开着的时候，这台设备换了新版：页面就是旧的了。 */
let made;
function renewed({ guest }) {
  const before = made;
  made = guest?.pages;
  return before !== undefined && made !== before;
}

function online(yes) {
  if (shared.online === yes) return;
  shared.online = yes;
  drawNav();
  document.body.classList.toggle("offline", !yes);
  document.getElementById("offline")?.remove();
  // 从别的设备来看的，最上面一条会说
  if (!yes && !away()) {
    document.body.append(h("div", { id: "offline", role: "alert" },
      onPhone() ? phone.down() : [h("strong", {}, "连不上后台。"),
        " 现在看到的可能已经过时。它如果停了，请在终端里运行 wishledger ui 重新打开（桌面版不用）；暂时断开会自动恢复。"]));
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
    // 应用在取数据的途中卸载了：下次就会说它不在了
    else if (!["not_ready", "not_found"].includes(e.code)) console.error(e);
  } finally {
    if (drawing === page) drawing = undefined;
  }
}

async function poll() {
  if (ended) return;
  try {
    const before = ask();
    const s = await status();
    if (barred || renewed(s)) return location.reload();
    if (meet(s)) show(false);
    const news = s.last_record !== shared.last_record || s.watching !== shared.watching || !shared.online;
    const asked = JSON.stringify(s.approvals.map((a) => a.digest));
    const other = asked !== JSON.stringify(shared.approvals.map((a) => a.digest))
      || elsewhere.mark(s.elsewhere ?? []) !== elsewhere.mark(shared.elsewhere) || s.introduced !== shared.introduced
      || JSON.stringify(s.giving) !== JSON.stringify(shared.giving);
    Object.assign(shared, s);
    hear(s, before);
    behind ||= putOff() || news || other;
    online(true);
    if (news || !counted) {
      const w = await run("wishes", { limit: 10 });
      wishes = w.filter((x) => x.status === "question" && !x.uninstalled && !x.stuck).length;
    }
    // 左边固定的应用要有名称和图标
    if ((news || !counted) && look().pinned.length > 0 && current.name !== "apps") shared.apps = await run("apps");
    if (news || other || !counted) drawNav();
    counted = true;
    if (behind && drawing !== current) redraw(current);
  } catch (e) {
    if (e.code === "logged-out") return loggedOut();
    if (e.code === "offline") online(false);
    else if (bars(e)) bar(e);
    // 正在退出：下次就连不上了
    else if (e.code !== "not_ready") console.error(e);
  }
  setTimeout(poll, shared.online ? 2000 : 1500);
}

// 底栏的顺序、固定的应用会跟着外观变
watch(async () => {
  looks.bar();
  if (ended) return;
  // 别的窗口固定了刚装的
  if (look().pinned.some((id) => !shared.apps.some((a) => a.app === id))) shared.apps = await run("apps").catch(() => shared.apps);
  drawNav();
});

/** 外面交来的：应用文件，或分享来的 `{ shared }`。还没登录完时先留着，登录完就看它。 */
let early;
async function start() {
  // 返回手势露出的上一页，照它自己的样子
  moves.listen((to, color) => {
    if (!to) return under(), effects.under();
    const { page: [name], id, tab } = parse(to);
    under({ name, id });
    effects.under({ page: name, lit: dressed(name, id), tab, color });
  });
  let ready = false;
  const got = (it) => {
    if (ended) return;
    if (!ready) early = it;
    else if (it.shared) give.take(it.shared);
    else share.take(it);
  };
  // 桌面版的外壳给的：{name, text} 或 {name, error}。用 `preventDefault` 告诉它接到了，没接到的它会再给
  window.addEventListener("wishledger-file", (e) => {
    e.preventDefault();
    const { name, text, error } = e.detail;
    got(error === undefined ? { name, file: new Blob([text]) } : { name, error });
  });
  const ask = async () => {
    const it = await phone.received().catch((e) => void (e.code || console.error(e)));
    if (it) got(it);
  };
  window.addEventListener("wishledger-received", ask);
  share.dropping(() => ready && !ended && !barred && may("import_app"));
  window.addEventListener("hashchange", () => {
    // 又用新的链接打开了同一个标签页
    if (location.hash.startsWith("#code=")) location.reload();
    // 还没登录完时只换了网址，登录完就显示那一页
    else if (ready && !ended && !barred) show();
  });
  try {
    await login();
    Object.assign(shared, await status());
    renewed(shared);
    meet(shared);
    hear(shared);
  } catch (e) {
    if (e.code === "logged-out") return loggedOut();
    online(false);
  }
  if (onPhone()) await ask();
  // 开着相机时系统收回过界面：照片交回来以后，回到原来那张表单接着填
  if (onPhone()) phone.photoBack().then((back) => {
    if (!back || ended) return;
    if (back.pairing) {
      devices.hold(back.pairing);
      if (location.hash !== "#/devices/add") location.hash = "#/devices/add";
      else show();
      return;
    }
    prefill.put(back.app, back);
    const at = `#/open/${encodeURIComponent(back.app)}`;
    // 别的 app 刚交来的先看
    if (location.hash !== at && !early) location.hash = at;
  }).catch((e) => void (e.code || console.error(e)));
  if (early?.shared) history.replaceState(null, "", await give.hold(early.shared));
  else if (early) {
    share.hold(early);
    history.replaceState(null, "", "#/received");
  }
  ready = true;
  await show();
  phone.settle();
  poll();
}

returned();
start();
