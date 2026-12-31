// 打开应用时顶上的那一条：返回、名称、“⋯”。由系统画，应用画不到这里来。

import { run } from "/api.js";
import { button, confirm, h, list as ul, toast, u } from "/dom.js";
import { may } from "/guest.js";
import { icon, tile } from "/icons.js";
import { isPinned, pin } from "/look.js";
import { appStatus, status, tag } from "/words.js";

const at = (page, app) => `#/${page}/${encodeURIComponent(app)}`;

/** 停用；别的应用正在用它时先问。返回停了没有。 */
export async function turnOff(app) {
  const info = (await run("apps")).find((a) => a.app === app);
  const using = info?.relied_on_by ?? [];
  if (using.length > 0 && !await confirm({
    title: `停用“${info.name}”？`,
    body: [h("p", {}, "这些应用正在用它，停用后它们的请求会失败，不会自动换成别的应用："), ul(using.map((x) => u(x)), "plain dots")],
    ok: "停用",
  })) return false;
  await run("disable", { app });
  return true;
}

/** `info`：`app`、`name`、`icon`、`color`、`enabled`。`again`：重画这一条；`disabled`：停用以后。 */
export function appBar(info, { again, disabled }) {
  const { app } = info;
  return h("header", { class: "app-bar" },
    h("a", { class: "button round", href: "#/apps", "aria-label": "回到全部应用" }, icon("back")),
    // 名称由应用自己起，可以叫“系统设置”：标明这是个应用
    h("h1", {}, tile(info, "small"), u(info.name, "name"), tag(["应用", "plain"]),
      !info.enabled && status(appStatus.disabled)),
    menu("更多", [
      [isPinned(app) ? "取消固定" : "固定到首页", "fasten", async () => {
        await pin(app, !isPinned(app));
        again();
      }],
      ["它做过什么", "activity", `#/timeline?app=${encodeURIComponent(app)}`],
      ["让模型修改它", "edit", `#/wish?app=${encodeURIComponent(app)}`],
      ["只调它的样子", "look", at("look/app", app)],
      ["权限和设置", "rules", at("app", app)],
      ["它是怎么做的", "code", at("explain", app)],
      info.enabled && may("disable") && ["停用", "stop", async () => {
        if (!await turnOff(app)) return;
        toast("停用了。在“权限和设置”里可以再启用");
        await disabled();
      }],
      may("uninstall") && ["卸载…", "trash", at("app", app), "bad"],
    ].filter(Boolean)));
}

/** 点开的菜单。用 details：没有脚本也能开合，键盘和读屏都认得。 */
export function menu(label, items) {
  const close = () => { box.open = false; };
  const box = h("details", { class: "menu" },
    h("summary", { class: "button round", "aria-label": label }, icon("more")),
    h("div", { class: "menu-items" }, items.map(([text, sign, to, kind]) => (typeof to === "string"
      ? h("a", { class: kind, href: to, onclick: close }, icon(sign), text)
      : button([icon(sign), text], async () => {
        close();
        box.querySelector("summary").focus();
        try {
          await to();
        } catch (e) {
          toast(e.message);
        }
      })))));
  box.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !box.open) return;
    close();
    box.querySelector("summary").focus();
  });
  // 点别处就收起来；页面换掉以后不再听
  const away = (e) => {
    if (!box.isConnected) return document.removeEventListener("pointerdown", away);
    if (box.open && !box.contains(e.target)) close();
  };
  box.addEventListener("toggle", () => box.open && document.addEventListener("pointerdown", away));
  return box;
}
