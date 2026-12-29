// “我的”：待批准、规则、模型、花费、密钥、外观、记录、帮助的入口，和其中的外观、帮助两页。

import { onPhone, run } from "/api.js";
import { h, fill, u } from "/dom.js";
import { icon } from "/icons.js";
import { look, save } from "/look.js";
import { lacking } from "/phone.js";
import { costsOf } from "/resources.js";
import { total } from "/words.js";

export async function show(root, { shared }) {
  async function draw() {
    const [models, secrets, rules, storage] = await Promise.all([run("models"), run("secrets"), run("rules"), run("storage")]);
    const n = shared.approvals.length;
    const off = onPhone() ? await lacking() : 0;
    const main = models.uses.find((x) => x.key === "default")?.config;
    const { calls, costs } = costsOf(models.services);
    const lost = secrets.filter((s) => s.missing).length;
    const ill = models.services.filter((s) => s.problem).length;
    const row = (sign, title, href, value, kind) => h("li", {}, h("a", { class: "row", href },
      h("span", { class: "sign" }, icon(sign)), h("span", { class: "row-main" }, title),
      h("span", { class: `row-value ${kind ?? ""}` }, value), icon("next")));
    const group = (...rows) => h("ul", { class: "rows entries" }, rows);
    fill(root, h("h1", {}, "我的"),
      group(
        row("approve", "待批准", "#/approvals", n > 0 ? h("span", { class: "count" }, n) : "没有", n > 0 && "warn"),
        row("rules", "规则：哪些直接允许，哪些先问我", "#/rules", rules.length > 0 ? `${rules.length} 条` : "")),
      group(
        row("model", "模型", "#/resources", ill > 0 ? "有服务用不了" : main ? u(models.configs.find((c) => c.id === main)?.title ?? "") : "还没有添加", ill > 0 || !main ? "warn" : ""),
        row("cost", "花费（24 小时内）", "#/resources", calls === 0 ? "没有用过" : costs.length > 0 ? total(costs) : `问了 ${calls} 次，不知道花费`),
        row("key", "密钥", "#/resources", lost > 0 ? `${lost} 个用不了` : `${secrets.length} 个`, lost > 0 && "warn")),
      group(
        row("look", "外观", "#/look", themes.find(([v]) => v === look().theme)[1]),
        row("history", "记录：保留多久、导出、删除", "#/settings", storage.days ? `内容留 ${storage.days} 天` : "内容一直留着")),
      onPhone() && group(row("bell", "在手机上：权限、保持运行", "#/phone", off > 0 ? `${off} 样没打开` : "", off > 0 && "warn")),
      group(row("help", "帮助", "#/help", "")));
  }
  await draw();
  return { title: "我的", changed: draw };
}

const themes = [["system", "跟随系统"], ["light", "浅色"], ["dark", "深色"]];
const effects = [["off", "关", "只有底色和卡片"], ["light", "淡", "淡淡的光，底栏半透明"], ["strong", "强", "光会流动，卡片也半透明"]];

/** 外观。以后“说一句，换样子”也放在这里。 */
export async function appearance(root) {
  const pick = (title, name, options) => h("fieldset", { class: "choices" }, h("legend", {}, title),
    options.map(([value, text, hint]) => h("label", {},
      h("input", { type: "radio", name, value, checked: look()[name] === value, onchange: () => save({ [name]: value }) }),
      h("span", {}, text, hint && h("span", { class: "hint" }, hint)))));
  fill(root, h("h1", {}, "外观"),
    pick("颜色", "theme", themes),
    pick("光和透明的效果", "effects", effects),
    h("p", { class: "hint" }, "系统里设置了“减少动态效果”或“降低透明度”时，会跟着减少。看清楚再决定的页面（待批准、权限、密钥等）一直没有效果。"));
  return { title: "外观" };
}

const answers = [
  ["它是做什么的？", ["用一句话说出你想要什么，模型把它写成一个小应用。应用能打开来填和点，也能到时间自己做事。"]],
  ["应用会不会乱动我的东西？", ["应用只能做你同意过的事。启用前会列出它能读哪里、写哪里、把内容发给谁；超出的一律不行。",
    "不放心的，可以在它的页面里把某一条改成“每次问我”，或在“我的 → 规则”里加规则。"]],
  ["做错了能撤销吗？", ["移动文件、改文件、保存数据都能撤销：在“动态”里点开那一次。发出去的通知和网络请求收不回来，启用前会标明“不能撤销”。"]],
  ["我的内容会发到哪里？", ["许愿时写的话、应用要模型处理的内容，会发给你自己添加的那个模型服务，可能产生费用。应用要联网时，只能连你同意过的网站。别的都只留在这台设备上。"]],
  ["怎么找到一个应用？", ["在首页上面的框里打几个字。常用的会自己排到前面；也可以点“整理”把它固定住。"]],
  ["后台是什么？", ["到时间自己做事的应用，要有一个程序一直开着，它就叫“后台”。它停了，定时的事就不做；再打开时会补上。", "在手机上，默认到点由系统叫醒它，做完就停；也可以让它一直开着：“我的 → 在手机上”。"]],
];

export async function help(root) {
  fill(root, h("h1", {}, "帮助"),
    h("div", { class: "rows help" }, answers.map(([q, a]) => h("details", {}, h("summary", {}, q), a.map((t) => h("p", {}, t))))));
  return { title: "帮助" };
}
