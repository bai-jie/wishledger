// 安卓版才有的：文件权限、在后台按时运行要用户打开的几样。外壳那一头在 android/ 里。

import { ApiError, held, onPhone, shell } from "/api.js";
import { action, confirm, exact, fill, h, message, toast } from "/dom.js";
import { watch } from "/look.js";

/** 这些厂家在系统设置里另有自启动、后台限制，应用问不到，也不能替用户打开。 */
const STRICT = /xiaomi|redmi|poco|huawei|honor|oppo|realme|oneplus|vivo|iqoo|meizu|samsung/i;
/** 系统的省电任务最短隔这么久。 */
const SHORT = 15;

/** 系统从壁纸取的颜色，`#rrggbb`；取不到，或给的不是这个样子，就是 undefined。看不看得清由核心算（looks/paint.rs）。 */
export async function wallpaper() {
  const { color } = (await shell("wallpaper")) ?? {};
  return typeof color === "string" && /^#[0-9a-f]{6}$/i.test(color) ? color.toLowerCase() : undefined;
}

/** 打开系统的设置页或权限框。 */
const ask = (what) => async () => {
  await shell("ask", { what });
};

const steps = {
  files: ["读写文件", "没有它，文件夹看起来都是空的，应用会以为没有文件，所以 wishledger 直接报错。", "去打开“所有文件访问权限”"],
  local: ["附近的设备", "没有它，连不上同一个 Wi-Fi 下你的其他设备，也用不了家里电脑上的模型。", "允许访问附近的设备"],
  notifications: ["通知", "应用要你批准、有话说时才能告诉你。没有它，请求当时等不到答复，要等你下次打开再处理。", "允许通知"],
  exact: ["准点", "没有它，手机会把定时推迟，可能晚几分钟到一小时以上。", "去打开“闹钟和提醒”"],
  battery: ["不受电池优化限制", "没有它，手机放着不用时应用不能联网，还会推迟。", "去打开"],
};

function step(name, state) {
  const [title, why, text] = steps[name];
  return h("li", {}, h("strong", {}, title), state[name] ? "：已打开" : ["。", why,
    h("div", { class: "buttons" }, action(text, ask(name)))]);
}

function keep(state, redraw) {
  const box = h("input", { type: "checkbox", role: "switch", name: "keep-running", checked: state.keep });
  const note = h("span", { class: "hint", role: "status" });
  box.addEventListener("change", async () => {
    box.disabled = true;
    try {
      await shell("keep", { on: box.checked });
      toast(box.checked ? "会一直运行，通知栏里有一条" : "不再一直运行，到点由系统叫醒");
      await redraw();
    } catch (e) {
      box.checked = !box.checked;
      fill(note, h("span", { class: "error-text" }, message(e)));
    }
    box.disabled = false;
  });
  return h("div", { class: "phone-keep" }, h("label", { class: "check" }, h("strong", {}, "保持运行"), box), note,
    h("p", { class: "hint" }, "一直在后台开着，通知栏里有一条“wishledger 正在运行”，会多用一些电。应用隔几分钟就要运行，或不看着手机时也要和你的其他设备连着（在那边操作这台手机，它们等你批准时在这里弹通知），才需要打开；不打开时，到点由系统叫醒，做完就退出，离开界面就和其他设备断开。"),
    state.stopped && h("p", { class: "error-text" }, "你上次在系统里停掉了它，所以没有再自己开着。还想要就重新打开。"));
}

const maker = (state) => STRICT.test(state.maker)
  && h("p", { class: "hint" }, "这个牌子的手机可能还会自己停掉后台的应用：在系统设置里搜“自启动”“后台”或“省电”，允许 wishledger。每个型号的位置不同，wishledger 看不到打开了没有。");

/** 第一屏画好了：外壳收起启动画面。以后手指按下、做完一件事都有回应。 */
export function settle() {
  if (!onPhone()) return;
  matchBars();
  document.documentElement.toggleAttribute("data-phone", true);
  press();
  touch();
  shell("ready").catch((e) => e.code || console.error(e));
}

/** 自己有圆角的，按下时照自己的形状变色；没有的：占满一行的由所在的卡片画，别的（一个词）变淡。 */
const own = (e) => parseFloat(getComputedStyle(e).borderTopLeftRadius) > 0;
/** 底色画在上面的那张卡片：最近的、有圆角的上一层。 */
function cardOf(e) {
  do e = e.parentElement; while (e && e !== document.body && !own(e));
  return e === document.body ? undefined : e;
}
/** 离卡片的上下边这么近（像素），就是第一行、最后一行：一直画到边上。 */
const NEAR = 8;
let holding;
function mark(e) {
  if (own(e)) return e.setAttribute("data-press", "");
  const card = cardOf(e);
  const [r, c] = [e, card ?? document.getElementById("main")].map((x) => x.getBoundingClientRect());
  if (getComputedStyle(e).display === "inline" || r.width < c.width * 0.6) return e.setAttribute("data-press", "word");
  e.setAttribute("data-press", card ? "row" : "bare");
  if (!card) return;
  unhold();
  const top = r.top - c.top < NEAR ? 0 : r.top - c.top;
  const bottom = c.bottom - r.bottom < NEAR ? c.height : r.bottom - c.top;
  card.style.setProperty("--press-top", `${top}px`);
  card.style.setProperty("--press-height", `${bottom - top}px`);
  card.setAttribute("data-pressed", "");
  holding = { card, by: e };
}
function unhold() {
  if (!holding) return;
  const { card } = holding;
  holding = undefined;
  card.removeAttribute("data-pressed");
  for (const v of ["--press-top", "--press-height"]) card.style.removeProperty(v);
}

/** 按下马上变色，不等浏览器认出这不是在滚动；手指一滚就算了。批准这些按钮不变大小，只变色。样子在 app.css。 */
export function press() {
  let on;
  let from;
  const off = () => {
    const e = on;
    on = undefined;
    // 点得很快也看得见
    if (e) setTimeout(() => {
      if (e === on) return;
      e.removeAttribute("data-press");
      if (holding?.by === e) unhold();
    }, 90);
  };
  document.addEventListener("touchstart", (e) => {
    off();
    if (e.touches.length !== 1) return;
    const t = e.target.closest("button, a, summary, label.check, .choices label, .ui-check");
    if (!t || t.disabled || t.closest("[inert]")) return;
    from = e.touches[0];
    on = t;
    mark(t);
  }, { passive: true, capture: true });
  document.addEventListener("touchmove", (e) => {
    if (on && Math.hypot(e.touches[0].clientX - from.clientX, e.touches[0].clientY - from.clientY) > 8) off();
  }, { passive: true, capture: true });
  for (const type of ["touchend", "touchcancel"]) document.addEventListener(type, off, { passive: true, capture: true });
}

/** 轻轻震一下，种类固定，震不震、多重由系统设置决定：开关、选中、长按、做好了、没做成。 */
function touch() {
  const feel = (kind) => shell("feel", { kind }).catch((e) => e.code || console.error(e));
  document.addEventListener("feel", (e) => feel(e.detail));
  document.addEventListener("change", (e) => {
    if (e.target.matches("input[type=checkbox]")) feel(e.target.checked ? "on" : "off");
    else if (e.target.matches("input[type=radio], select")) feel("pick");
  }, true);
}

/** 页面的底色变了就告诉外壳：状态栏的字和图标要跟着换深浅。 */
function matchBars() {
  const dot = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  let said;
  const tell = () => {
    // 画一个点再读出来：不管颜色怎么写都认得
    dot.fillStyle = getComputedStyle(document.body).backgroundColor;
    dot.fillRect(0, 0, 1, 1);
    const [red, green, blue] = dot.getImageData(0, 0, 1, 1).data;
    const back = { red, green, blue, dark: red * 0.299 + green * 0.587 + blue * 0.114 < 128 };
    if (said === (said = JSON.stringify(back))) return;
    shell("bars", back).catch((e) => e.code || console.error(e));
  };
  // 等到画这一页时再读：那时本来就要算样式，不为它多算一遍
  let due;
  const soon = () => {
    cancelAnimationFrame(due);
    due = requestAnimationFrame(tell);
  };
  watch(soon, true);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", soon);
  tell();
}

/** 从系统设置回来后重画。`draw(状态)` 返回内容。 */
async function live(draw) {
  const box = h("div", { class: "parted" });
  const redraw = async () => fill(box, draw(await shell("status"), redraw));
  await redraw();
  const back = () => {
    if (document.hidden) return;
    if (!box.isConnected) return document.removeEventListener("visibilitychange", back);
    redraw().catch((e) => e.code || console.error(e));
  };
  document.addEventListener("visibilitychange", back);
  return box;
}

/** 断线提示：核心停了。外壳正在重新启动它，或不再试了，那时写原因。 */
export function down() {
  const box = h("div", {});
  let shown;
  const look = async () => {
    const { failure } = await shell("status");
    if (failure === shown) return;
    shown = failure;
    fill(box, h("strong", {}, "后台停了。"), " 现在看到的可能已经过时。", failure === null ? "正在重新启动…" : [
      "它重新启动了几次都不行，过一会儿会再试。原因：", exact(failure),
      h("div", { class: "buttons" }, action("重新启动", async () => { await shell("restart"); await look(); }))]);
  };
  const again = async () => {
    await look().catch((e) => e.code || console.error(e));
    // 恢复了，提示就去掉了
    setTimeout(() => box.isConnected && again(), 1000);
  };
  again();
  return box;
}

const LATE = "手机为了省电会推迟提醒，可能晚几分钟到一小时以上。";

/** 定了提醒，通知却没打开。应用自己的界面里、应用页上都一直看得到。 */
const unheard = () => h("div", { class: "risk", role: "status" }, h("strong", {}, "通知没打开，它的提醒不会弹出。"),
  h("div", { class: "buttons" }, action("允许通知", ask("notifications"))));

/** “我的设备”里：系统不许连同一个 Wi-Fi 下的机器时才有。不在手机上就没有。 */
export const reaching = () => (onPhone() ? live((state) => !state.local && h("div", { class: "attention", role: "status" },
  h("strong", {}, "手机还没有允许 wishledger 访问附近的设备"),
  h("p", {}, "不允许的话，同一个 Wi-Fi 下的电脑连不上这部手机，手机也连不上它们，配对会一直等不到。别的功能不受影响。"),
  h("p", {}, "不小心拒绝了也能再点；系统不再问时，会打开 wishledger 的设置页，在“权限 → 附近的设备”里选“允许”。"),
  h("div", { class: "buttons" }, action(steps.local[2], ask("local"))))) : null);

/** 应用自己的界面上面：它定了提醒，用户却看不到时才有。不在手机上就没有。 */
export const hearing = () => (onPhone() ? live((state) => !state.notifications && unheard()) : null);

/** 用户刚让一个应用定了提醒：通知没打开就说明一次再请求。只问一次，不管答了什么。 */
export async function firstReminder() {
  if (!onPhone()) return;
  const state = await shell("status");
  if (state.notifications || state.explained) return;
  await shell("explained");
  const yes = await confirm({
    title: "允许 wishledger 发通知吗？", ok: "允许通知",
    body: [h("p", {}, "提醒定好了，但不允许通知就看不到提醒。"), !state.exact && h("p", { class: "hint" }, LATE, "想准时，可以在“我的”里的“在手机上”打开“准点”。")],
  });
  if (yes) await shell("ask", { what: "notifications" });
}

/** 应用页上：这个应用在手机上还缺什么；什么都不缺就没有。 */
export function needs(info, review) {
  if (!onPhone()) return null;
  const timed = info.triggers.some((t) => /^每[天隔]/.test(t));
  const often = info.triggers.some((t) => Number(/^每隔 (\d+) 分钟/.exec(t)?.[1]) < SHORT);
  const exact = often || info.triggers.some((t) => t.startsWith("每天"));
  // 只读当场选的文件，用不着
  const files = review.items.some((i) => i.of.permission.startsWith("fs.") && !i.of.item?.picked);
  const enabled = info.status === "enabled";
  const reminds = enabled && info.reminders && !info.reminders.silent;
  return live((state, redraw) => {
    const lacks = files && !state.files;
    const late = enabled && timed && [
      "notifications", exact && "exact", "battery",
    ].filter((n) => n && !state[n]);
    const unkept = enabled && often && !state.keep;
    // 只有提醒的：不联网，用不着不受电池优化限制
    const remindLate = reminds && !timed && !state.exact;
    return [
      reminds && !state.notifications && unheard(),
      remindLate && h("section", { "aria-labelledby": "in-time" }, h("h2", { id: "in-time" }, "让提醒准时"),
        h("p", {}, LATE, "想准时，打开“闹钟和提醒”；不打开也会提醒，晚了会写明原定时间。"),
        h("div", { class: "buttons" }, action(steps.exact[2], ask("exact"))), maker(state)),
      lacks && h("div", { class: "risk" }, h("strong", {}, "它要用你的文件，但 wishledger 还没有权限"),
        h("ul", {}, step("files", state))),
      (late?.length > 0 || unkept) && h("section", { "aria-labelledby": "on-time" },
        h("h2", { id: "on-time" }, "让它按时运行"),
        h("p", {}, often ? "它隔几分钟就要运行一次，手机平时不让应用这样做。" : "手机为了省电会推迟后台的应用。", "想让它准时，按顺序打开："),
        h("ol", { class: "phone-steps" }, late.map((n) => step(n, state))),
        often && keep(state, redraw), maker(state)),
    ];
  });
}

/** “我的”里的一页。 */
export async function show(root) {
  fill(root, h("h1", {}, "在手机上"), await live((state, redraw) => [
    h("ul", { class: "rows" }, Object.entries(steps).map(([n, [title, why]]) => h("li", { class: "row" },
      h("span", { class: "row-main" }, h("strong", {}, title), !state[n] && h("span", { class: "hint" }, why)),
      state[n] ? h("span", { class: "row-value" }, "已打开") : action("打开", ask(n), { "aria-label": `打开“${title}”` })))),
    h("div", { class: "rows" }, keep(state, redraw)), maker(state)]));
  return { title: "在手机上" };
}

/** 还有几样没打开。 */
export async function lacking() {
  const state = await shell("status");
  // 不是谁都用得到的不催：要用的那一页自己会说
  return Object.keys(steps).filter((n) => n !== "local" && !state[n]).length;
}

/** 让用户选好存到哪里，建一个文件，之后一段段写。没有选就没有返回。 */
export async function create(name) {
  if (!(await shell("save", { name })).saved) return undefined;
  const tell = async (what, args) => {
    if (!(await shell(what, args)).saved) throw new ApiError("internal", "写不进你选的文件，没有导出");
  };
  return {
    write: (text) => tell("write", { text }),
    end: () => tell("end", { ok: true }),
    // 不留下半份
    drop: () => shell("end", { ok: false }).catch(() => {}),
  };
}

/** 打开系统的分享面板，把文件交给用户选的 app。 */
export async function hand(name, text) {
  if (!(await shell("share", { name, text })).shared) throw new ApiError("internal", "打不开分享面板，可以先存成文件");
}

/** 相机、相册开着多久都等。 */
const PATIENT = 86_400_000;
/** 记着填了一半的字，最多这么多：系统替外壳留着的地方很小。 */
const PLACE = 60_000;

/**
 * 用系统的相机拍一张（`camera`），或从相册选一张（`album`）；没有拍、没有选就是 undefined。
 * `place`：放回哪里。开着相机时系统可能收回我们的内存，那时这里等不到了，回来以后见 `photoBack`。
 */
export async function photo(from, place) {
  let kept = JSON.stringify(place);
  if (kept.length > PLACE) kept = JSON.stringify({ ...place, values: {} });
  const got = await shell("photo", { from, place: kept }, PATIENT);
  if (got.error !== undefined) throw new ApiError("invalid", got.error);
  return got.id === undefined ? undefined : held(got);
}

/** 开着相机时界面被收回过：原来在填哪里、填了什么，和拍好的照片或没有拍成的原因，要等相机关了才有。没有就是 undefined。 */
export async function photoBack() {
  const { place, error, ...got } = await shell("photo-back", {}, PATIENT);
  if (place === undefined) return undefined;
  const { app, form, field, values, pairing } = JSON.parse(place);
  if (pairing) {
    const file = got.id === undefined ? undefined : await held(got).catch((e) => ({ problem: message(e) }));
    return { pairing: { file: file?.problem ? undefined : file, problem: error ?? file?.problem } };
  }
  const back = { app, form, values, files: new Map() };
  try {
    if (error !== undefined) throw new ApiError("invalid", error);
    if (got.id !== undefined) back.files.set(field, await held(got));
  } catch (e) {
    back.problem = { field, says: message(e) };
  }
  return back;
}

/** 别的 app 交来、还没有看的：应用文件，或给应用收的 `{ shared }`（见 give.js 的 `read`）；没有就是 undefined。 */
export async function received() {
  const { name, text, error, shared } = await shell("received");
  if (shared) {
    if (shared.id === undefined) return { shared };
    return { shared: await held(shared).then((file) => ({ ...shared, file }), (e) => ({ error: message(e) })) };
  }
  if (name === undefined) return undefined;
  return error === undefined ? { name, file: new Blob([text]) } : { name, error };
}

/** 存一整个文件；返回有没有存。 */
export async function store(name, text) {
  const file = await create(name);
  if (!file) return false;
  try {
    await file.write(text);
    await file.end();
  } catch (e) {
    await file.drop();
    throw e;
  }
  return true;
}
