// 导航：手机上是底部浮着的四个，宽屏在左边，另有固定的应用。

import { h, fill, u } from "/dom.js";
import { guest } from "/guest.js";
import { icon, tile } from "/icons.js";
import { look } from "/look.js";

/** 哪一页算在哪一项下面。 */
const under = {
  apps: "apps", app: "apps", open: "apps", explain: "apps", data: "apps",
  wish: "wish", sample: "wish", bench: "wish",
  timeline: "timeline", fix: "timeline",
  me: "me", approvals: "me", there: "me", rules: "me", auto: "me", resources: "me", mail: "me", settings: "me", place: "me", devices: "me", ports: "me", look: "me", phone: "me", help: "me", about: "me",
};
export const partOf = (page) => under[page] ?? "apps";

const items = [["apps", "应用", "apps"], ["wish", "许愿", "wish"], ["timeline", "动态", "activity"], ["me", "我的", "me"]];

/** 实心的那份，只在清透的底栏里显示（effects.css）。 */
const full = (sign) => { const e = icon(`${sign}-full`); e.classList.add("full"); return e; };

/** 打开应用最短的路：有界面的打开界面，还差一步的去补上，其余看它自己的一页。 */
export const placeOf = (a) => `#/${a.ui && a.active && !a.next_step ? "open" : "app"}/${encodeURIComponent(a.app)}`;

/** 现在画着的是照什么画的。 */
let drawn;
/** 画导航；和现在的一样就不画，返回 false。 */
export function drawNav(nav, { page, approvals, wishes, online, apps }) {
  const { nav: order, pinned: chosen } = look();
  const at = partOf(page.name);
  const pinned = chosen.map((id) => apps.find((a) => a.app === id)).filter(Boolean);
  const on = at === "apps" && pinned.find((a) => a.app === page.id)?.app;
  const now = JSON.stringify([at, page.name === "approvals", on, approvals, wishes, online, order, pinned]);
  if (now === drawn) return false;
  drawn = now;
  const focused = nav.contains(document.activeElement) && document.activeElement.getAttribute("href");
  const counts = { me: [approvals, `，${approvals} 个请求等你批准`], wish: [wishes, `，${wishes} 个问题等你回答`] };
  const sorted = [...items].sort(([a], [b]) => order.indexOf(a) - order.indexOf(b));
  fill(nav,
    h("p", { class: "brand" }, "wishledger"),
    h("ul", { class: "nav-main" }, sorted.map(([name, text, sign]) => {
      const [count, label] = counts[name] ?? [0];
      return h("li", {}, h("a", { href: `#/${name}`, "aria-current": at === name ? "page" : undefined },
        icon(sign), full(sign), h("span", {}, text), count > 0 && [h("span", { class: "count", "aria-hidden": "true" }, count), h("span", { class: "vh" }, label)]));
    })),
    approvals > 0 && h("a", { class: "nav-ask", href: "#/approvals", "aria-current": page.name === "approvals" ? "page" : undefined },
      icon("approve"), h("span", {}, "待批准"), h("span", { class: "count" }, approvals)),
    pinned.length > 0 && h("div", { class: "nav-pinned" }, h("p", {}, "固定的应用"),
      h("ul", {}, pinned.map((a) => h("li", {}, h("a", { href: placeOf(a), "aria-current": on === a.app ? "page" : undefined },
        tile(a, "small"), u(a.name)))))),
    // 从别的设备来看的，最上面一条写着连没连上
    !guest() && h("p", { class: `connection ${online ? "" : "lost"}`, role: "status" }, online ? "后台在运行" : "连不上后台"));
  if (focused) nav.querySelector(`a[href="${CSS.escape(focused)}"]`)?.focus();
  return true;
}
