// 代替前端的 api.js：不连常驻进程，用示意数据回答；页面打开后照 `steps` 点到要看的样子。

import { find, load, resolve } from "/showcase/data.js";
import { photo } from "/showcase/photos.js";

const { problems, now } = window.showcase;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export class ApiError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

let shown;
let answers = {};
let asking = 0;
let forever = false;
/** 最近在应用界面里点的那一下的名字，见 `$tap` */
let tap;
const ready = (async () => {
  const id = new URLSearchParams(location.search).get("state");
  shown = find(await load(), id);
  if (!shown) throw new Error(`没有状态 ${id}`);
  answers = shown.answers;
})();
ready.then(steps).catch((e) => problems.push(e.message)).finally(() => { window.showcase.done = true; });
// 前端一开始就要知道是不是在安卓版里
await ready.catch(() => {});

/** 网址里的 `wear`：不管哪个状态，都换上这一套现成的，深浅、固定的应用不变。取壁纸颜色的只有色块才有，不换。 */
const wearing = new URLSearchParams(location.search).get("wear");
function wear(now) {
  const of = (part) => resolve({ $like: `${part}.${wearing}` }, shown.templates, 0);
  const [look, paint] = [of("look"), of("paint")];
  return { ...now, look: { ...look, mode: now.look.mode, pinned: now.look.pinned, large: now.look.large }, paint };
}

async function answer(command, args = {}) {
  await ready;
  if (command === "app_act") ({ tap } = args);
  // 量用时的脚本自己回答的（cost.mjs）
  const own = window.showcase.answer?.(command, args);
  if (own !== undefined) return own;
  // 先找写明了参数的，如 "run 101"
  const values = Object.values(args).filter((v) => ["string", "number"].includes(typeof v));
  const key = values.map((v) => `${command} ${v}`).find((k) => k in answers) ?? command;
  if (!(key in answers)) {
    problems.push(`没有准备这个命令的回复：${command} ${JSON.stringify(args)}`);
    throw new ApiError("internal", `展示页没有准备这个命令的回复：${command}`);
  }
  const v = resolve(answers[key], shown.templates, now);
  if (v === "$pending") {
    forever = true;
    await new Promise(() => {});
  }
  // 刚点的那一下引起的请求
  if (command === "approvals") return v.map((p) => (p.tap === "$tap" ? { ...p, tap } : p));
  // 图片现画，不放进仓库
  if (command === "app_picture" && v.state === "ready") return { ...v, ...(await photo(args.path, args.large)) };
  if (v?.$error) throw new ApiError(v.$error, v.message);
  if (command === "look" && wearing && !("phone_wallpaper" in answers)) return { ...v, now: wear(v.now) };
  return v;
}

const tracked = (f) => async (...args) => {
  asking += 1;
  try {
    return await f(...args);
  } finally {
    asking -= 1;
  }
};

/** 准备了 `phone_status` 的状态，就是在安卓版里看。 */
export const onPhone = () => "phone_status" in answers;
/** 准备了 `desktop_window` 的状态，就是在桌面版里看。 */
export const onDesktop = () => "desktop_window" in answers;
/** 准备了 `guest` 的状态，就是从别的设备打开的。 */
export const away = () => "guest" in answers;
export const shell = tracked((what, args) => answer(`phone_${what}`, args));
/** 现画的一张照片，当作拍的、选的。 */
const drawnPhoto = async (name) => {
  const { data } = await photo(name, true);
  return new File([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], name, { type: "image/jpeg" });
};
export const held = tracked(({ name }) => drawnPhoto(name));
/** 外壳说的话：展示页里只有步骤里的 `gesture`。 */
let hear = () => {};
export const hears = (f) => { hear = f; };
window.showcase.hear = (e) => hear(e);
/** 像手指从左边划过来那样；`end` 是 go（松手返回）或 cancel（放回去）。 */
async function gesture(end) {
  hear({ back: "start", left: true });
  for (let i = 1; i <= 30; i++) {
    hear({ back: "move", left: true, progress: i / 40 });
    await sleep(16);
  }
  await sleep(200);
  hear({ back: end });
}
export const login = async () => {};
export const run = tracked(answer);
export const scan = tracked(() => answer("scan"));
export const runWithFiles = run;
export const status = async () => ({
  ...("guest" in answers && { guest: await answer("guest") }),
  approvals: await answer("approvals"), elsewhere: "elsewhere" in answers ? await answer("elsewhere") : [], introduced: "introduced" in answers ? await answer("introduced") : 0, giving: "giving_count" in answers ? await answer("giving_count") : undefined, last_record: await answer("last_record"), samples: await answer("samples"), home: await answer("home"),
  look: (await answer("look")).now, home_folder: "/home/me",
});
/** 打开别的设备：外面那一页问的。框里放 `there_open` 写的那个状态。 */
export const there = tracked(async (what) => {
  if (what === "close") return {};
  if (what === "open") return { url: `/?state=${await answer("there_open")}#/apps` };
  return { device: await answer("there_look"), look: (await answer("look")).now };
});
/** 展示页里没有另一台可去。 */
export const openDevice = async () => {};
/** 第三方的许可证清单；没有准备的就是自己编译的。 */
export const thirdParty = tracked(async () => ("third_party" in answers ? answers.third_party.join("\n") : undefined));
/** 小样就用真的；要看画不出来时才准备回复。 */
export const sampleLooks = tracked(async () => ("sample_looks" in answers ? answer("sample_looks") : (await fetch("/sample-looks.json")).json()));
export const importApp = () => run("import_app");
export const inspectApp = () => run("inspect_app_file");
export const installSample = (sample) => run("install_sample", { sample });

/** 画布都画出来了，或停下了；框里的那一页也画完了。 */
const drawn = () => [...document.querySelectorAll(".ui-canvas")].every((e) => e.querySelector("canvas[data-drawn], .ui-canvas-stopped"))
  && [...document.querySelectorAll("iframe")].every((e) => e.contentWindow.showcase?.done);
/** 等到没有在问的，页面也画完了。 */
async function settled() {
  for (let quiet = 0; quiet < 3;) {
    await sleep(40);
    quiet = (asking === 0 && drawn()) || forever ? quiet + 1 : 0;
  }
  // “正在读取…”过一会儿才出现
  if (forever) await sleep(500);
}

const visible = (e) => e.getClientRects().length > 0;
function button(text, where) {
  const top = where ? document.querySelector(where) ?? document
    : [...document.querySelectorAll("dialog[open]")].at(-1) ?? document;
  const all = [...top.querySelectorAll("button, a, summary, input[type=checkbox], input[type=radio]")].filter(visible);
  const names = (e) => [e.getAttribute("aria-label"), e.textContent.trim(), e.closest("label")?.textContent.trim()].filter(Boolean);
  return all.find((e) => names(e).includes(text)) ?? all.find((e) => names(e).some((n) => n.includes(text)));
}

async function until(what, f) {
  for (let i = 0; i < 60; i++) {
    const found = f();
    if (found) return found;
    await sleep(50);
  }
  throw new Error(`这一步没有做成：${what}`);
}

async function steps() {
  await settled();
  for (const s of shown.state.steps ?? []) {
    if (s.answers) answers = { ...answers, ...s.answers };
    if (s.wide && innerWidth <= 760) continue;
    if (s.wait) await sleep(s.wait);
    if (s.go) location.hash = s.go;
    if (s.gesture) await gesture(s.gesture);
    if (s.receive) window.dispatchEvent(new CustomEvent("wishledger-file", { detail: s.receive }));
    if (s.click) {
      const b = await until(`点“${s.click}”`, () => {
        const e = button(s.click, s.in);
        return e && !e.disabled && e;
      });
      b.click();
    }
    if (s.fill) {
      const e = await until(`填 ${s.fill}`, () => [...document.querySelectorAll(`[name="${s.fill}"]`)].find(visible));
      e.value = s.text;
      e.dispatchEvent(new Event("input", { bubbles: true }));
      e.dispatchEvent(new Event("change", { bubbles: true }));
    }
    if (s.pick) {
      const e = await until(`选文件 ${s.pick}`, () => document.querySelector(`input[type=file][name="${s.pick}"]`));
      const given = new DataTransfer();
      given.items.add(s.size === undefined ? await drawnPhoto(s.name) : new File([new Uint8Array(s.size)], s.name));
      e.files = given.files;
      e.dispatchEvent(new Event("change", { bubbles: true }));
    }
    if (s.carry) {
      // 按久了拿起来，往下拖，不松手
      const e = await until(`拿起“${s.carry}”`, () => [...document.querySelectorAll(".ui-item.moves")].find((x) => visible(x) && x.textContent.includes(s.carry)));
      const on = e.querySelector(".names") ?? e;
      const { left, top, height } = e.getBoundingClientRect();
      const touch = (type, y) => {
        const touches = [new Touch({ identifier: 1, target: on, clientX: left + 90, clientY: y })];
        on.dispatchEvent(new TouchEvent(type, { bubbles: true, cancelable: true, changedTouches: touches, touches }));
      };
      touch("touchstart", top + height / 2);
      await sleep(500);
      touch("touchmove", top + height * 1.9);
      await sleep(300);
    }
    if (s.slide) {
      const e = await until(`往左滑“${s.slide}”`, () => [...document.querySelectorAll(".ui-item.slides")].find((x) => visible(x) && x.textContent.includes(s.slide)));
      const line = e.querySelector(".ui-line");
      const { right, top, height } = line.getBoundingClientRect();
      const touch = (type, x) => {
        const touches = [new Touch({ identifier: 1, target: line, clientX: x, clientY: top + height / 2 })];
        line.dispatchEvent(new TouchEvent(type, { bubbles: true, cancelable: true, changedTouches: touches, touches: type === "touchend" ? [] : touches }));
      };
      touch("touchstart", right - 20);
      for (const by of [12, 60, 160, 300]) touch("touchmove", right - 20 - by);
      touch("touchend", right - 320);
      await sleep(300);
    }
    await settled();
  }
}
