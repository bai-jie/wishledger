// 附带的应用：没装的列出来，点了就装；装着的有新版，点了装成待启用的版本。两种都要看过、同意才启用。

import { installSample, run } from "/api.js";
import { action, failed, h, message, thenGo, u } from "/dom.js";
import { may } from "/guest.js";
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

/** 装上新版，到它的页面看多要什么、改了什么；正在用的这时还没有换。 */
export const update = (a, props = {}) => action("更新", () => thenGo(() => run("update_bundled", { app: a.app }), () => `#/app/${encodeURIComponent(a.app)}`),
  { "aria-label": `更新${a.name}`, ...props }, "正在检查…");

/** `apps`：已经装了的，有新版才列。没有可列的、不能装的，就什么也没有。 */
export function samples(all, apps, title = "或者先装一个现成的") {
  if (!may("update_bundled")) return null;
  // 打开就能用的在前：不用先选文件夹、接模型
  const left = all.filter((s) => !apps.some((a) => a.app === s.id)).sort((a, b) => Number(b.ui) - Number(a.ui));
  const newer = apps.filter((a) => a.bundled_update);
  return left.length + newer.length > 0 && h("section", { class: "samples", "aria-labelledby": "samples" },
    h("h2", { id: "samples" }, title),
    h("p", { class: "hint" }, "装好后不会马上运行：先给你看它能做什么，你同意才启用。"),
    h("ul", { class: "rows" }, newer.map((a) => h("li", {}, h("div", { class: "row" }, tile(a),
      h("div", { class: "row-main" }, h("strong", {}, u(a.name)), h("p", {}, `有新版（版本 ${a.bundled_update.version}）`, a.bundled_update.changed && "，你改过它")),
      update(a)))), left.map((s) => h("li", {}, h("div", { class: "row" }, tile(s, "store"),
      h("div", { class: "row-main" }, h("strong", {}, s.name), h("p", {}, s.description)),
      action("安装", () => install(s),
        { "aria-label": `安装${s.name}` }, "正在检查…"))))));
}
