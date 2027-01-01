// 现在的外观：从核心拿来，套在页面上；还有固定、常用的应用。换外观的页面在 looks.js。
// 颜色由核心算好，这里只填进 CSS 变量，不会有别人写的样式。
// 分三档（docs/design/overview.md 的“外观”）：`FULL` 里的页面整套都用；别的只用底色、卡片和文字的颜色，对话框也是；
// 批准、拒绝、危险的按钮和各种提醒的颜色，还有救急的那一页，不变。

import { run } from "/api.js";
import { toast } from "/dom.js";
import { pace } from "/touch.js";

/** 整套外观都用的页面，背后有光。 */
const FULL = ["apps", "open", "wish", "sample", "timeline", "me", "look", "explain", "help", "place", "phone"];
/** 要看清再决定的：只用底色、卡片和文字的颜色，没有光和特效。不在 FULL 里的都这样，这里只是列出来，免得新加的页面忘了表态（有测试）。 */
export const CAREFUL = ["app", "approvals", "rules", "auto", "resources", "mail", "settings", "data", "share", "received", "give", "fix", "bench", "about", "there", "devices", "ports"];
export const dressed = (page, id) => FULL.includes(page) && !rescue(page, id);
/** 救急的那一页：连深浅和字号都是默认的。 */
const rescue = (page, id) => page === "look" && id === "default";

const plain = {
  mode: "system", accent: null, background: null, glow: null, effects: "soft", edge: "plain", material: "soft", clear: 50, radius: 20, font_size: 15, density: "normal",
  titles: "normal", lists: "joined", press: "shrink", motion: "normal",
  icons: "color", layout: "cards", columns: 0, sections: ["ask", "pinned", "all"], pinned: [], large: [], nav: ["apps", "wish", "timeline", "me"], bar: "float", selected: "fill",
};
/** 核心说的，见 looks/mod.rs 的 LookNow。没连上时用默认的。 */
let now = { look: plain, paint: { light: {}, dark: {}, adjusted: [] }, trying: null, apps: {}, choose: false };
let used = [];
/** 只在这个窗口里预览的：{look, paint, changes, saved}。 */
let draft;
let place = {};
/** 返回手势正露出的那一页。 */
let over;
/** 用户自己点了保留或换回去，不用再说换回去了。 */
let told = false;
/** 每次换外观加一：在那之前问到的状态是旧的，不能盖掉新的。 */
let turn = 0;
/** 试用到什么时候，按这个窗口的时钟。 */
let until = 0;
/** 听外观的 → 换了页面要不要也告诉它。 */
const listeners = new Map();

/** 现在的样子，预览的算在内。 */
export const look = () => ({ ...(draft ?? now).look, used });
export const inUse = () => now;
export const previewing = () => draft;
export const secondsLeft = () => Math.max(0, Math.ceil((until - performance.now()) / 1000));

/** 外观变了就调用 `f`；返回的函数用来取消。`pages`：只是换了页面也调用，每一页用的不一样多。 */
export function watch(f, pages = false) {
  listeners.set(f, pages);
  return () => listeners.delete(f);
}

/** 问状态之前拿一个，和回答一起交给 `hear`。 */
export const ask = () => turn;

/** 每次状态里带来的。问了以后又换过的就不管。 */
export function hear(status, asked = turn) {
  used = status.home?.used ?? used;
  if (status.look && asked === turn) take(status.look);
}

const signature = (l) => JSON.stringify({ ...l, trying: l.trying?.id });

/** 换成核心说的；和现在一样就不重画，返回 false。 */
function take(next) {
  const before = now;
  now = next;
  if (now.trying) until = performance.now() + now.trying.left_ms;
  if (signature(before) === signature(now)) return false;
  const back = before.trying && !now.trying && JSON.stringify(before.look) !== JSON.stringify(now.look);
  if (back && !told) toast("没有点“保留”，已经换回去了");
  told = false;
  apply();
  return true;
}

/** 执行一个会换外观的命令；回答里带着换过以后的。`done`：做完就不用再预览的那一份；等回答的时候又在看别的了，那一份要留着。 */
export async function change(command, args, done = draft) {
  told = true;
  turn += 1;
  try {
    const r = await run(command, args);
    turn += 1;
    const ends = done && draft === done;
    if (ends) draft = undefined;
    // 每 2 秒的状态可能先带来了新的，那时还在预览：这里仍要重画
    if (!take(r.now ?? r) && ends) apply();
    return r;
  } catch (e) {
    // 断线时不知道换了没有，以下一次问到的为准
    turn += 1;
    throw e;
  } finally {
    told = false;
  }
}

export const use = (d) => change("use_look", { look: d.look, saved: d.saved ?? null });
export const endTrying = (keep) => change(keep ? "keep_look" : "back_look", { id: now.trying.id });
export const reset = () => change("reset_look");

/** 只在这个窗口里换上；不写就是不看了。 */
export function preview(d) {
  draft = d;
  apply();
}

/** 换了页面。 */
export function enter(name, id) {
  place = { name, id };
  over = undefined;
  paint();
  for (const [f, pages] of listeners) if (pages) f();
}
/** 返回手势露出来的上一页，先照它的样子套上；不写就换回这一页的。页面还没有换，不告诉别处。 */
export function under(shown) {
  over = shown;
  paint();
}

function apply() {
  paint();
  for (const f of listeners.keys()) f();
}

function paint() {
  const root = document.documentElement;
  const { name, id } = over ?? place;
  let shown = draft ?? now;
  if (!draft && name === "open") shown = now.apps[id] ?? now;
  const all = rescue(name, id) ? plain : shown.look;
  root.dataset.theme = all.mode;
  root.style.setProperty("--font", `${all.font_size / 16}rem`);
  const on = dressed(name, id);
  // 不套用的页面本来就没有光，浓淡不用跟着换：换回来时光要接着原来的地方
  if (root.dataset.effects !== all.effects) root.dataset.effects = all.effects;
  dress(document.body, on ? shown : undefined);
  // 第二档和对话框用的；应用自己的外观不影响它们
  ground(rescue(name, id) ? { look: plain } : draft ?? now);
  document.body.dataset.level = on ? "full" : rescue(name, id) ? "plain" : "ground";
  pace(on ? all.motion : "normal");
}

const vars = {
  ground: { bg: "bg", surface: "surface", sunken: "sunken", line: "line", line_strong: "line-strong", ink: "ink", muted: "muted" },
  accent: { accent: "accent", ink: "accent-ink", soft: "accent-soft", picked: "picked-word", picked_icon: "picked-icon" },
};
const both = CSS.supports("color", "light-dark(#fff, #000)");
const pair = (light, dark) => (light && both ? `light-dark(${light}, ${dark})` : undefined);

/** 底色这一组写在 <html> 上，谁用由 app.css 定。 */
function ground({ look: l, paint }) {
  const root = document.documentElement;
  const [light, dark] = [paint?.light?.ground, paint?.dark?.ground];
  for (const [k, name] of Object.entries(vars.ground)) {
    const value = pair(light?.[k], dark?.[k]);
    if (value) root.style.setProperty(`--ground-${name}`, value);
    else root.style.removeProperty(`--ground-${name}`);
  }
  root.toggleAttribute("data-ground", !!light && both);
  root.dataset.mode = l.mode;
  root.style.setProperty("--ground-font", `${l.font_size / 16}rem`);
}

/** 把一份外观套在一个元素上；没有就去掉，回到默认的。 */
export function dress(e, shown) {
  const { look: l, paint } = shown ?? {};
  const put = (name, value) => (value ? e.style.setProperty(`--${name}`, value) : e.style.removeProperty(`--${name}`));
  const [light, dark] = [paint?.light ?? {}, paint?.dark ?? {}];
  for (const [part, names] of Object.entries(vars)) {
    for (const [k, name] of Object.entries(names)) put(name, pair(light[part]?.[k], dark[part]?.[k]));
  }
  // 主要的按钮：有主题色就用它，不然和字同色
  const [main, over] = light.accent ? ["accent", "accent-ink"] : light.ground ? ["ink", "bg"] : [];
  put("primary", main && both && `var(--${main})`);
  put("primary-ink", over && both && `var(--${over})`);
  put("faint", light.ground && both && "color-mix(in srgb, var(--muted) 62%, var(--bg))");
  for (const i of [0, 1, 2]) {
    // 只有一两种的，重复用
    const at = (t) => t.glow?.length > 0 && t.glow[i % t.glow.length];
    put(`glow-${i + 1}`, pair(at(light), at(dark)));
  }
  put("radius", l && `${l.radius}px`);
  // 疏密：全部间距一起乘（app.css 的 --s1 到 --s8）
  put("space", l && { compact: 0.75, normal: 1, roomy: 1.25 }[l.density]);
  put("clear", l && String(l.clear / 50));
  const data = {
    material: l?.material, titles: l?.titles, lists: l?.lists, feel: l?.press, bar: l?.bar, selected: l?.selected,
    edge: l?.edge, icons: l?.icons, density: l?.density, glow: l?.glow && (l.glow.length > 0 ? "own" : "none"),
  };
  for (const [k, v] of Object.entries(data)) {
    if (!v) delete e.dataset[k];
    // 一样的也写一遍，会叫醒听着它的（bar.js）
    else if (e.dataset[k] !== v) e.dataset[k] = v;
  }
}

export const isPinned = (app) => now.look.pinned.includes(app);
/** 固定哪些、什么顺序，马上生效：这是整理首页，不算换外观。 */
export const arrange = async (pinned) => {
  // 只换固定的，不打断正在预览的
  await change("pin_apps", { pinned }, null);
  if (draft) preview({ ...draft, look: { ...draft.look, pinned: now.look.pinned } });
};
export const pin = (app, on) => arrange([...now.look.pinned.filter((a) => a !== app), ...(on ? [app] : [])]);

/** 打开了一次：常用的排在前面。没记上也不要紧。 */
export const opened = (app) => run("opened", { app }).then((home) => { used = home.used; }, () => {});

/** 固定的在前，按用户排的；然后是常用的；没打开过的在最后。 */
export function sorted(apps) {
  const order = new Map([...new Set([...look().pinned, ...used])].map((id, i) => [id, i]));
  return apps.map((a, i) => [a, order.get(a.app) ?? order.size + i]).sort((x, y) => x[1] - y[1]).map(([a]) => a);
}
