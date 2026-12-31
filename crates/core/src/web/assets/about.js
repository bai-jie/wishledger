// 关于：版本、检查更新、许可证。

import { ApiError, onDesktop, onPhone, run, shell, thirdParty } from "/api.js";
import { action, block, button, copy, exact, fill, h, message, u } from "/dom.js";
import { guest, onlyThere } from "/guest.js";
import { icon } from "/icons.js";
import { time } from "/words.js";

/** 有这台设备能装的新版本：最新的那一个。 */
export const fresh = (a) => a.updates?.newer.find((r) => r.files.length > 0);

/** 桌面版的外壳认得它（那边的 `pages.rs`），网址由外壳自己拼。 */
const RELEASE = "desktop://localhost/open-release?";

/** 用系统的浏览器打开下载页。 */
function toPage(r) {
  const text = "打开下载页";
  if (onPhone()) {
    return action(text, async () => {
      if (!(await shell("browse", { page: r.page })).opened) throw new ApiError("internal", "打不开浏览器");
    }, { class: "primary" });
  }
  if (onDesktop()) return h("a", { class: "button primary", href: `${RELEASE}${r.name}` }, text);
  return h("a", { class: "button primary", href: r.page, target: "_blank", rel: "noopener noreferrer" }, text);
}

/** 新版本：能装哪个、改了什么。隔了几版的，每一版改了什么都列出来。 */
function news(a) {
  const { newer } = a.updates;
  if (newer.length === 0) return null;
  const top = fresh(a);
  const all = newer.filter((r) => r.changes.length > 0);
  return h("div", { class: "card about-new" },
    top ? [h("h3", {}, "有新版本"), h("p", {}, exact(top.name)),
      h("p", {}, "给这台设备的：", top.files.map((f, i) => [i > 0 && "，或 ", exact(f)])),
      top.files.some((f) => f.endsWith("-test-signed.apk"))
        && h("p", { class: "error-text" }, "这个包是临时签名的，要先卸载现在的才能装，数据会清空。")]
      : [h("h3", {}, "有新版本，但没有这台设备能装的"), h("p", {}, exact(newer[0].name))],
    guest() ? h("p", {}, `${onlyThere("更新")}。`) : h("div", { class: "buttons" }, toPage(top ?? newer[0])),
    all.length > 0 && h("details", {}, h("summary", {}, "改了什么"),
      all.map((r) => h("div", { class: "about-changes" }, h("p", { class: "hint" }, exact(r.name)),
        h("ul", {}, r.changes.map((c) => h("li", {}, u(c))))))));
}

const said = ({ checked, failed, newer }) => [
  failed && h("p", { class: "error-text" }, "没有看成：", failed),
  checked ? h("p", {}, !failed && newer.length === 0 && "没有更新的版本。", "上次看是", " ", time(checked), "。") : !failed && h("p", {}, "还没有看过。"),
];

function updates(a, redraw) {
  const title = h("h2", {}, "检查更新");
  if (!a.updates) return h("section", {}, title, h("p", {}, "自己编译的版本，不检查更新。"));
  const box = h("input", { type: "checkbox", role: "switch", name: "daily-updates", checked: a.updates.daily, needs: "set_daily_updates" });
  const note = h("span", { role: "status" });
  box.addEventListener("change", async () => {
    box.disabled = true;
    fill(note);
    try {
      await run("set_daily_updates", { on: box.checked });
    } catch (e) {
      box.checked = !box.checked;
      fill(note, h("span", { class: "error-text" }, message(e)));
    }
    box.disabled = false;
  });
  return h("section", {}, title, news(a), h("div", { role: "status" }, said(a.updates)),
    h("div", { class: "buttons" }, action("检查更新", async () => redraw(await run("check_updates")), { needs: "check_updates" }, "正在看…")),
    h("label", { class: "check" }, "每天自动看一次", box), note,
    h("p", { class: "hint" }, "会连到 ", exact(a.updates.host), "，它看得到你的 IP 地址，不带版本号。不会自己下载或安装。"));
}

export async function show(root, { id }) {
  if (id === "licenses") return licenses(root);
  const own = (await run("licenses")).own;
  const draw = (a) => {
    const version = exact(a.version);
    const row = (name, ...value) => h("li", { class: "row" }, h("span", { class: "row-main" }, name), h("span", { class: "row-value" }, value));
    fill(root, h("h1", {}, "关于"),
      h("div", { class: "about-head" }, h("img", { src: "/icon.svg", alt: "", width: "64", height: "64" }),
        h("div", {}, h("h2", {}, "wishledger"), h("p", {}, version)),
        button("复制版本", () => copy(a.version, version))),
      h("ul", { class: "rows" },
        row("来源", a.preview ? "自动发布的试用版" : "自己编译的"),
        row("数据格式", String(a.format))),
      updates(a, draw),
      h("section", {}, h("h2", {}, "许可证"),
        h("div", { class: "rows help" }, h("details", {}, h("summary", {}, "wishledger：MIT"), block(own))),
        h("ul", { class: "rows entries" }, h("li", {}, h("a", { class: "row", href: "#/about/licenses" },
          h("span", { class: "row-main" }, "用到的开源软件"), icon("next"))))));
  };
  draw(await run("about"));
  return { title: "关于" };
}

const LINE = `\n\n${"=".repeat(80)}\n`;

/** 清单的格式见 `packaging/licenses.py`：先是一项一项的名字、许可证、来源，后面是原文，每份前面写着是谁的。 */
export function parse(text) {
  const [head, ...parts] = text.split(LINE);
  const items = [];
  for (const l of head.split("\n\n").slice(1).join("\n\n").split("\n")) {
    if (!l.startsWith("    ")) items.push({ name: l, about: [], texts: [] });
    else items.at(-1)?.about.push(l.trim());
  }
  const known = new Map(items.map((i) => [i.name, i]));
  let last;
  for (const p of parts) {
    const at = p.indexOf("\n\n");
    const who = p.slice(0, Math.max(at, 0)).split("、").map((n) => known.get(n));
    if (at > 0 && who.every(Boolean)) {
      last = { text: p.slice(at + 2) };
      for (const i of who) i.texts.push(last);
    } else if (last) last.text += LINE + p; // 原文里正好有这样一行
  }
  return items.filter((i) => i.name);
}

/** 点开才画原文：全部有一万多行。 */
function item(name, about, texts) {
  const d = h("details", {}, h("summary", {}, u(name), about[0] && h("span", { class: "hint" }, " ", u(about[0]))));
  d.addEventListener("toggle", () => {
    if (!d.open || d.children.length > 1) return;
    d.append(...about.slice(1).map((l) => h("p", {}, exact(l))), ...texts.map((t) => block(t, { max: 60 })));
  });
  return d;
}

async function licenses(root) {
  const [{ built_in }, text] = await Promise.all([run("licenses"), thirdParty()]);
  const all = text === undefined ? [] : parse(text);
  fill(root, h("a", { class: "back", href: "#/about" }, "关于"), h("h1", {}, "用到的开源软件"),
    text === undefined
      ? h("p", {}, "这是自己编译的，没有带完整的清单，只列出编译在程序里的。安装包里的有；也可以用源码里的 ", exact("packaging/licenses.py"), " 做一份。")
      : h("p", {}, `一共 ${all.length} 项，点开看许可证的原文。`),
    h("div", { class: "rows help" }, item("类型检查器和中文编码表", [], [built_in]), all.map((i) => item(i.name, i.about, i.texts.map((t) => t.text)))));
  return { title: "用到的开源软件" };
}
