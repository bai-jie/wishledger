// 随程序带的样例：没装的列出来，点了就装。

import { installSample } from "/api.js";
import { action, h, thenGo } from "/dom.js";
import { tile } from "/icons.js";

/** `apps`：已经装了的，不再列。都装了就什么也没有。 */
export function samples(all, apps, title = "或者先装一个现成的") {
  const left = all.filter((s) => !apps.some((a) => a.app === s.id));
  return left.length > 0 && h("section", { class: "samples", "aria-labelledby": "samples" },
    h("h2", { id: "samples" }, title),
    h("p", { class: "hint" }, "装好后不会马上运行：先给你看它能做什么，你同意才启用。"),
    h("ul", { class: "rows" }, left.map((s) => h("li", {}, h("div", { class: "row" }, tile(s),
      h("div", { class: "row-main" }, h("strong", {}, s.name), h("p", {}, s.description)),
      action("安装", () => thenGo(() => installSample(s.id), () => `#/app/${encodeURIComponent(s.id)}`),
        { "aria-label": `安装${s.name}` }, "正在检查，要几秒…"))))));
}
