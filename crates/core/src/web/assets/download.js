// 下载新版本，用户在“关于”里点了才开始。电脑上交给系统的浏览器，安卓上见 `phone-update.js`。

import { ApiError, onDesktop, onPhone, shell } from "/api.js";
import { action, exact, h } from "/dom.js";
import { onAndroid } from "/phone-update.js";

/** 桌面版的外壳认得这两个（那边的 `pages.rs`），网址由外壳自己拼。 */
const DESKTOP = "desktop://localhost/";

/** 用系统的浏览器打开下载页。 */
function toPage(r, main) {
  const text = "打开下载页";
  const props = { class: main ? "button primary" : "button" };
  if (onPhone()) {
    return action(text, async () => {
      if (!(await shell("browse", { page: r.page })).opened) throw new ApiError("internal", "打不开浏览器");
    }, { class: main ? "primary" : "" });
  }
  if (onDesktop()) return h("a", { ...props, href: `${DESKTOP}open-release?${r.name}` }, text);
  return h("a", { ...props, href: r.page, target: "_blank", rel: "noopener noreferrer" }, text);
}

/** 用系统的浏览器下载这一个包。 */
function toFile(r, p, text, main) {
  const props = { class: main ? "button primary" : "button" };
  if (onDesktop()) return h("a", { ...props, href: `${DESKTOP}download?${r.name}&${p.kind}&${p.number}` }, text);
  return h("a", { ...props, href: p.url, target: "_blank", rel: "noopener noreferrer" }, text);
}

const KINDS = {
  deb: { end: ".deb", who: "Ubuntu、Debian 用。以前是用 apt 或双击 .deb 装的，选它", how: (f) => ["，在那个文件夹里运行 ", exact(`sudo apt install ./${f}`)] },
  tar: { end: ".tar.gz", who: "别的 Linux 用。以前是解开压缩包装的，选它", how: (f) => ["，解开到原来的地方，换掉旧的。装在 ", exact("~/.local"), " 的运行 ", exact(`tar -xzf ${f} -C ~/.local --strip-components=1`)] },
  mac: { end: ".zip", how: () => "，解压，把 wishledger.app 移到“应用程序”，换掉旧的。它没有签名，第一次打开会被拦下：到“系统设置 → 隐私与安全性”里点“仍要打开”" },
};

function onComputer(r) {
  const known = r.packages.filter((p) => KINDS[p.kind]);
  const both = known.length > 1;
  return [
    both && h("p", {}, "看不出现在这一份是怎么装的，有两种可以选："),
    known.map((p) => {
      const { end, who, how } = KINDS[p.kind];
      return h("div", { class: "about-package" }, both && h("p", {}, h("strong", {}, end), "：", who, "。"),
        h("p", {}, "下完后", how(p.file), "。"),
        both && h("div", { class: "buttons" }, toFile(r, p, `下载 ${end}`)));
    }),
    h("p", {}, "装好后退出 wishledger，再打开就是新的。"),
    h("p", { class: "hint" }, "用浏览器从 ", exact("github.com"), " 下载。打不开就是这一版已经删了，再检查一次更新。"),
    h("div", { class: "buttons" }, !both && toFile(r, known[0], "下载", true), toPage(r)),
  ];
}

/** 怎么拿到这一版：给这台设备的包，和下载页。没有包时只有下载页。 */
export function get(r) {
  if (r.packages.length === 0) return h("div", { class: "buttons" }, toPage(r, true));
  if (r.packages.some((p) => KINDS[p.kind])) return onComputer(r);
  if (r.packages.some((p) => p.kind === "apk")) return onAndroid(r, () => toPage(r));
  return [h("p", { class: "error-text" }, "这个包是临时签名的，要先卸载现在的才能装，数据会清空。所以不能在这里直接装。"),
    h("div", { class: "buttons" }, toPage(r, true))];
}
