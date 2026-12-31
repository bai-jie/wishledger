// “现成的应用”：随程序附带的，每个配一张小样，点开看介绍和要的权限，再装。都要看过、同意才启用。
// 分成几类、谁在前由核心定（bundled.rs）；装着的有新版，也在这里说。

import { installSample, run, sampleLooks } from "/api.js";
import { action, empty, failed, fill, h, list as ul, message, thenGo, u } from "/dom.js";
import { hue, icon, tile } from "/icons.js";
import { before, replace } from "/moves.js";
import { placeOf } from "/nav.js";
import { board, svg } from "/widgets.js";
import { permission, tag } from "/words.js";

/** 不展开时放几个。 */
const FIRST = 4;
const page = (app) => `#/app/${encodeURIComponent(app)}`;
const about = (id) => `#/sample/${encodeURIComponent(id)}`;

// ---------- 小样 ----------

/** 用画布画的应用，照它的样子画一张，不用开它的引擎。 */
const DRAWN = {
  board() {
    const lanes = [["要做", "orange", ["订回家的票", "给花换盆", "整理照片"]], ["在做", "blue", ["写年终总结", "学做红烧肉"]], ["做完", "green", ["换空调滤网"]]];
    return svg("svg", { class: "sample-drawing", viewBox: "0 0 340 340" }, ...lanes.flatMap(([name, color, cards], i) => {
      const x = 10 + i * 109;
      return [svg("rect", { class: "lane", x, y: 12, width: 102, height: 340, rx: 14 }),
        svg("circle", { class: `hue-${color}`, cx: x + 15, cy: 34, r: 4.5 }), svg("text", { x: x + 26, y: 39 }, name),
        ...cards.flatMap((title, n) => [svg("rect", { class: "paper", x: x + 6, y: 54 + n * 54, width: 90, height: 46, rx: 11 }),
          svg("rect", { class: `hue-${color}`, x: x + 12, y: 66 + n * 54, width: 3.5, height: 22, rx: 1.75 }),
          svg("text", { class: "fine", x: x + 21, y: 81 + n * 54 }, title)])];
    }));
  },
  breakout() {
    const gone = [28, 29, 34, 35, 36, 37, 38];
    const bricks = Array.from({ length: 40 }, (_, i) => i).filter((i) => !gone.includes(i));
    return svg("svg", { class: "sample-drawing", viewBox: "0 0 340 340" },
      svg("defs", {}, svg("linearGradient", { id: "sample-bricks", gradientUnits: "userSpaceOnUse", x1: 0, x2: 340, y1: 0, y2: 0 },
        ...["indigo", "purple", "pink"].map((color, i) => svg("stop", { class: `hue-${color}`, offset: i / 2 })))),
      svg("text", { class: "score", x: 14, y: 40 }, "580"), svg("text", { class: "fine", x: 326, y: 38, "text-anchor": "end" }, "第 2 关"),
      svg("g", { fill: "url(#sample-bricks)" }, ...bricks.map((i) => svg("rect", { x: 12 + (i % 8) * 40, y: 60 + Math.floor(i / 8) * 25, width: 36, height: 19, rx: 6 }))),
      svg("path", { class: "trail", d: "M196 262 L216 226 L224 231 Z" }), svg("circle", { class: "ball", cx: 221, cy: 226, r: 7.5 }),
      svg("rect", { class: "hue-indigo", x: 150, y: 288, width: 78, height: 12, rx: 6 }));
  },
};

/** 核心画好的（tests/sample_looks.rs），只取一次。 */
let looks;
/** 画过的，再要时照着复制一份：来回翻页不会先空着。 */
const made = new Map();
const kept = new WeakMap();
/** Safari 没有 requestIdleCallback。 */
const idle = (f) => (window.requestIdleCallback ?? setTimeout)(f);
/** 快要看得到时才画，一次画一个，不耽误滚动。 */
const near = new IntersectionObserver((all) => {
  for (const { target, isIntersecting } of all) {
    if (!isIntersecting) continue;
    near.unobserve(target);
    idle(() => paint(target, kept.get(target)));
  }
}, { rootMargin: "1500px" });

const waiting = [];
/** 放进来时看不到的先不排版（shell.css），空闲了再一个个排好：换页不卡，往下滚也不卡。 */
function settle(box) {
  if (waiting.push(box) > 1) return;
  idle(function next() {
    waiting[0].classList.add("ready");
    waiting.shift();
    if (waiting.length > 0) idle(next);
  });
}

async function paint(box, s) {
  try {
    let drawing = DRAWN[s.id]?.();
    if (!drawing) {
      looks ??= sampleLooks();
      const view = (await looks)[s.id];
      if (!view) return;
      const b = board({ act: () => {}, still: true });
      b.draw({ app: s.id, name: s.name, icon: s.icon, color: s.color, view });
      drawing = b.root;
    }
    const frame = h("span", { class: "sample-frame" }, drawing);
    made.set(s.id, frame);
    fill(box, frame);
    settle(box);
  } catch (e) {
    // 只剩图标，下次再试
    looks = undefined;
    if (!e.code) console.error(e);
  }
}

/** 小样：照应用自己的界面缩小画的，颜色跟着外观。只能看，读屏的跳过；画不出来就只有图标。 */
export function small(s, cls = "") {
  const have = made.get(s.id);
  const box = h("span", { class: `sample-look ${cls} ${hue(s.color)}`, "aria-hidden": "true", inert: true }, have ? have.cloneNode(true) : tile(s, "big"));
  if (have) settle(box);
  else if (!s.helper) {
    kept.set(box, s);
    near.observe(box);
  }
  return box;
}

// ---------- 列出来 ----------

/** 装上新版，到它的页面看多要什么、改了什么；正在用的这时还没有换。 */
export const update = (a, props = {}) => action("更新", () => thenGo(() => run("update_bundled", { app: a.app }), () => page(a.app)),
  { "aria-label": `更新${a.name}`, ...props }, "正在检查…");

/** 展开着的，回来时照样展开。 */
let opened = false;

/** `apps`：已经装了的。先放有新版的和常用的，其余展开了再看。 */
export function samples(all, apps, title) {
  const mine = new Map(apps.map((a) => [a.app, a]));
  const card = (s) => {
    const a = mine.get(s.id);
    return h("a", { class: `app-card sample ${hue(s.color)}`, href: !a ? about(s.id) : a.bundled_update ? page(a.app) : placeOf(a) },
      small(s), a && tag(a.bundled_update ? ["有新版", "new"] : ["已安装", "plain"]),
      h("span", { class: "sample-about" }, h("span", { class: "app-card-head" }, tile(s, "small"), h("strong", {}, a ? u(a.name) : s.name)),
        h("span", { class: "hint" }, s.description)));
  };
  const line = (s) => h("a", { class: "row", href: mine.has(s.id) ? placeOf(mine.get(s.id)) : about(s.id) }, tile(s),
    h("span", { class: "row-main" }, h("strong", {}, s.name, mine.has(s.id) && [" ", tag(["已安装", "plain"])]), h("p", {}, s.description)), icon("next"));
  const cards = (some) => ul(some.map(card), "app-cards");
  const rank = (s) => (mine.get(s.id)?.bundled_update ? 0 : mine.has(s.id) ? 3 : s.usual ? 1 : 2);
  const first = all.filter((s) => !s.helper).sort((a, b) => rank(a) - rank(b)).slice(0, FIRST);
  const rest = all.filter((s) => !first.includes(s));
  return all.length > 0 && h("section", { class: "samples", "aria-labelledby": "samples" },
    h("h2", { id: "samples" }, title),
    h("p", { class: "hint" }, "装好后不会马上运行：先给你看它能做什么，你同意才启用。"),
    cards(first),
    rest.length > 0 && h("details", { open: opened, ontoggle: (e) => { opened = e.target.open; } }, h("summary", {}, `还有 ${rest.length} 个`),
      [...new Set(rest.map((s) => s.shelf))].map((shelf) => {
        const some = rest.filter((s) => s.shelf === shelf);
        const helpers = some.every((s) => s.helper);
        return h("section", {}, h("h3", {}, shelf),
          helpers && h("p", { class: "hint" }, "自己打开没有东西看。做的应用要读这些文件时，会和它一起启用，不用先装。"),
          helpers ? ul(some.map(line), "rows") : cards(some));
      })));
}

// ---------- 装之前看一个 ----------

/** 装一个；没装上就说清楚，可以接着再试。 */
async function install(s) {
  for (;;) {
    try {
      return await thenGo(() => installSample(s.app), () => page(s.app), replace);
    } catch (e) {
      if (e.code === "logged-out") throw e;
      const again = await failed({
        title: `“${s.name}”没有装上`,
        say: e.code === "offline" ? ["后台刚才没有回应，它停了会自己重新启动。等几秒再试。"]
          : ["装之前要先检查它的代码，这一步出错了。这是 wishledger 的问题，不是你点错了；什么都没有改动。",
            "再试一次。还不行的话，多半要等新版本修好。"],
        detail: e.code === "offline" ? undefined : message(e),
      });
      if (!again) return undefined;
    }
  }
}

export async function one(root, { id }) {
  // 从首页搜到的，回首页
  const [back, from] = before("#/apps") ? ["#/apps", "应用"] : ["#/wish", "许愿"];
  const have = (await run("apps")).find((a) => a.app === id);
  if (have) {
    replace(placeOf(have));
    return { title: have.name };
  }
  let s;
  try {
    s = await run("bundled_app", { app: id });
  } catch (e) {
    if (e.code !== "invalid") throw e;
    fill(root, h("a", { class: "back", href: back }, from), empty("没有这个现成的应用", h("a", { class: "button", href: "#/wish" }, "看看有哪些")));
    return { title: "现成的应用" };
  }
  const part = (name, title, items, none) => h("section", { "aria-labelledby": name }, h("h2", { id: name }, title),
    items.length > 0 ? ul(items, "rows lines-list") : h("p", { class: "hint" }, none));
  fill(root, h("a", { class: "back", href: back }, from),
    h("header", { class: "app-head" }, h("div", { class: "app-top" }, tile(s, "big"), h("div", {}, h("h1", {}, s.name), h("p", { class: "meta" }, "现成的，还没安装"))),
      h("p", { class: "hint" }, s.description)),
    h("div", { class: "sample-start" }, h("div", { class: "buttons wide" }, action("安装", () => install(s), { class: s.helper ? "" : "primary" }, "正在检查…")),
      h("p", { class: "hint" }, s.helper ? "给别的应用用的，自己打开没有东西看。做的应用要用到它时会一起启用，不用先装。" : "装好后不会马上运行：先给你看它能做什么，你同意才启用。")),
    !s.helper && small({ ...s, id: s.app }, "large"),
    part("wants", "它要的权限", s.permissions.map(permission), "什么都不要：只处理别的应用交给它的内容，自己不读文件，也不联网。"),
    part("when", "什么时候运行", s.triggers.map((t) => u(t)), "别的应用请求它时。"),
    s.settings.length > 0 && part("first", "启用前要填的", s.settings.map((x) => u(x))));
  return { title: s.name };
}
