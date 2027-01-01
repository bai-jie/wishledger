// 别的自己的设备上等着批准的（docs/design/devices.md 的“各台一起知道有什么等着批准”）。
// 这里只说有、带你过去：看内容、批准都在那台设备自己的页面上，这一台不替它画，也不替它答复。

import { onPhone, openDevice } from "/api.js";
import { h, u } from "/dom.js";
import { icon } from "/icons.js";
import { replace } from "/moves.js";

/** 那台设备上的那一张卡。`there/公钥.编号` 和系统通知里的一样（notices.rs）。 */
const place = (d, w) => `#/there/${d.key}.${w.id}`;
/** 一共几个。 */
export const count = (elsewhere) => elsewhere.reduce((n, d) => n + d.waiting.length, 0);
/** 写的字、打开哪里变了没有。 */
export const mark = (elsewhere) => JSON.stringify(elsewhere);

const what = (w) => [u(w.from), w.does && ["：", u(w.does)]];

/** 首页上“要你处理的”：一台一条。 */
export const needs = (elsewhere) => elsewhere.map((d) => ({
  ask: true, sign: "devices", name: `“${d.name}”`, count: d.waiting.length, text: what(d.waiting[0]), href: place(d, d.waiting[0]), go: "去看看",
}));

/** “待批准”那一页最下面的一栏；没有就是空的。 */
export const section = (elsewhere) => elsewhere.length > 0 && [
  h("h2", { id: "elsewhere" }, "别的设备上的"),
  h("p", { class: "hint" }, "点开是那台设备自己的页面，在那里看内容、答复。"),
  h("ul", { class: "rows" }, elsewhere.flatMap((d) => d.waiting.map((w) => h("li", {}, h("a", { class: "row need", href: place(d, w) },
    h("span", { class: "tile" }, icon("devices")),
    h("span", { class: "row-main" }, h("strong", {}, "“", u(d.name), "”"), h("p", {}, what(w))),
    h("span", { class: "button primary", "aria-hidden": "true" }, "去看看")))))),
];

/** 点了通知或上面的一条：打开那台设备的那一张卡。返回时停在“待批准”，不会又被带过去。 */
export async function show(root, { id, reload }) {
  const [, device, ask] = /^([0-9a-f]{64})\.(\d{1,15})$/.exec(id ?? "") ?? [];
  if (onPhone()) {
    // 那台设备开在另一个窗口里，这一页还在下面
    if (device) await openDevice(device, ask);
    replace("#/approvals");
  } else {
    history.replaceState(history.state, "", "#/approvals");
    if (device) openDevice(device, ask);
    else reload();
  }
  root.append(h("p", { class: "loading", role: "status" }, "正在打开那台设备…"));
}
