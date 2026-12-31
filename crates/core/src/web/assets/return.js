// 从别的设备那一页（there.js）“后退”回来的。
//
// WebKit（桌面版也是）和 Firefox 里，框里的页面能让整个窗口后退，去的是这一台自己的页面，去哪一页、什么时候去由它挑：
// 叫你连点两下，第二下就可能落在“批准”上。所以这样回来的总是停在同一页，刚回来时点的也不算。

import { onPhone } from "/api.js";

const MARK = "wishledger-there";
/** 从那一页出来以后停在哪里。 */
export const BACK = "#/devices";
/** 刚回来时多久不收点按。 */
const DEAF_MS = 1000;

/** 那一页打开了。 */
export function left() {
  try {
    sessionStorage.setItem(MARK, "1");
  } catch {
    // 浏览器不许存：`back` 也读不到，那时当作是
  }
}

/** 是不是从那一页出来的；读不到就当作是。 */
function marked() {
  try {
    const yes = sessionStorage.getItem(MARK) !== null;
    sessionStorage.removeItem(MARK);
    return yes;
  } catch {
    return true;
  }
}

function deaf() {
  const until = performance.now() + DEAF_MS;
  const kinds = ["pointerdown", "pointerup", "mousedown", "mouseup", "touchstart", "touchend", "click", "keydown", "keyup", "submit"];
  const stop = (e) => {
    if (performance.now() >= until) return kinds.forEach((k) => window.removeEventListener(k, stop, true));
    e.preventDefault();
    e.stopImmediatePropagation();
  };
  for (const k of kinds) window.addEventListener(k, stop, { capture: true, passive: false });
}

/** `again`：页面还留着，没有重新装。 */
function back(again) {
  if (!marked()) return;
  if (!again && performance.getEntriesByType("navigation")[0]?.type !== "back_forward") return;
  deaf();
  if (again) location.hash = BACK;
  else history.replaceState(null, "", BACK);
}

/** 自己的页面一开始就调用，在读网址以前。 */
export function returned() {
  // 手机上别的设备开在另一个窗口里，退不到这里；那里也没有 sessionStorage
  if (onPhone()) return;
  back(false);
  window.addEventListener("pageshow", (e) => { if (e.persisted) back(true); });
}
