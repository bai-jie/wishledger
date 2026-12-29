// 随程序带的样例：没装的列出来，点了就装。

import { installSample } from "/api.js";
import { action, failed, h, message, thenGo } from "/dom.js";
import { tile } from "/icons.js";

/** 装一个；没装上就说清楚，可以接着再试。 */
async function install(s) {
  for (;;) {
    try {
      return await thenGo(() => installSample(s.id), () => `#/app/${encodeURIComponent(s.id)}`);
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

/** `apps`：已经装了的，不再列。都装了就什么也没有。 */
export function samples(all, apps, title = "或者先装一个现成的") {
  // 打开就能用的在前：不用先选文件夹、接模型
  const left = all.filter((s) => !apps.some((a) => a.app === s.id)).sort((a, b) => Number(b.ui) - Number(a.ui));
  return left.length > 0 && h("section", { class: "samples", "aria-labelledby": "samples" },
    h("h2", { id: "samples" }, title),
    h("p", { class: "hint" }, "装好后不会马上运行：先给你看它能做什么，你同意才启用。"),
    h("ul", { class: "rows" }, left.map((s) => h("li", {}, h("div", { class: "row" }, tile(s, "store"),
      h("div", { class: "row-main" }, h("strong", {}, s.name), h("p", {}, s.description)),
      action("安装", () => install(s),
        { "aria-label": `安装${s.name}` }, "正在检查…"))))));
}
