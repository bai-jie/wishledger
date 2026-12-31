// “我的”：待批准、规则、模型、花费、密钥、邮箱、外观、记录、帮助、关于的入口，和其中的帮助一页。

import { onPhone, run } from "/api.js";
import { fresh } from "/about.js";
import { h, fill, u } from "/dom.js";
import { count } from "/elsewhere.js";
import { may } from "/guest.js";
import { icon } from "/icons.js";
import { look } from "/look.js";
import { words } from "/looks.js";
import { lacking } from "/phone.js";
import { taken } from "/place.js";
import { total } from "/words.js";

export async function show(root, { shared }) {
  async function draw() {
    const [models, secrets, mail, rules, storage, place, about, usage] = await Promise.all([...["models", "secrets", "mail_accounts", "rules", "storage", "data_place", "about"].map((c) => run(c)), run("model_usage", { days: 1 })]);
    const devices = may("devices") ? await run("devices") : undefined;
    const n = shared.approvals.length + count(shared.elsewhere);
    const off = onPhone() ? await lacking() : 0;
    const main = models.uses.find((x) => x.key === "default")?.config;
    const { calls, costs } = usage.total;
    const lost = secrets.filter((s) => s.missing).length;
    const shut = mail.accounts.filter((a) => a.problem).length;
    const ill = models.services.filter((s) => s.problem).length;
    const row = (sign, title, href, value, kind) => h("li", {}, h("a", { class: "row", href },
      h("span", { class: "sign" }, icon(sign)), h("span", { class: "row-main" }, title),
      h("span", { class: `row-value ${kind ?? ""}` }, value), icon("next")));
    const group = (...rows) => h("ul", { class: "rows entries" }, rows);
    fill(root, h("h1", {}, "我的"),
      group(
        row("approve", "待批准", "#/approvals", n > 0 ? h("span", { class: "count" }, n) : "没有", n > 0 && "warn"),
        row("rules", "规则", "#/rules", rules.length > 0 ? `${rules.length} 条` : ""),
        row("auto", "自动同意", "#/auto", "")),
      group(
        row("model", "模型", "#/resources", ill > 0 ? "有服务用不了" : main ? u(models.configs.find((c) => c.id === main)?.title ?? "") : "还没有添加", ill > 0 || !main ? "warn" : ""),
        row("cost", "花费（24 小时内）", "#/resources/costs", calls === 0 ? "没有用过" : costs.length > 0 ? total(costs) : `问了 ${calls} 次，不知道花费`),
        row("key", "密钥", "#/resources/secrets", lost > 0 ? `${lost} 个用不了` : `${secrets.length} 个`, lost > 0 && "warn"),
        row("mail", "邮箱", "#/mail", shut > 0 ? `${shut} 个收不了` : mail.accounts.length > 0 ? `${mail.accounts.length} 个` : "没有加过", shut > 0 && "warn")),
      group(
        row("look", "外观", "#/look", words.mode.find(([v]) => v === look().mode)[1]),
        row("history", "记录", "#/settings", storage.days ? `内容留 ${storage.days} 天` : "内容一直留着"),
        row("folder", onPhone() ? "占用空间" : "数据在哪", "#/place", taken(place))),
      devices && group(row("devices", "我的设备", "#/devices", ...linked(devices))),
      onPhone() && group(row("bell", "在手机上：权限、保持运行", "#/phone", off > 0 ? `${off} 样没打开` : "", off > 0 && "warn")),
      group(row("help", "帮助", "#/help", ""), row("info", "关于", "#/about", fresh(about) ? "有新版本" : "", fresh(about) && "warn")));
  }
  await draw();
  return { title: "我的", changed: draw };
}

/** 其他设备现在怎样，和要不要提醒。 */
function linked({ devices, on, identity }) {
  if (identity !== "fine") return ["要你看一下", "warn"];
  if (devices.length === 0) return ["还没有加"];
  if (!on) return ["互联关着"];
  return [`${devices.filter((d) => d.state?.is === "up").length} 台在线，共 ${devices.length} 台`];
}

const answers = [
  ["它是做什么的？", ["用一句话说出你想要什么，模型把它写成一个小应用。应用能打开来填和点，也能到时间自己做事。"]],
  ["应用会不会乱动我的东西？", ["应用只能做你同意过的事。启用前会列出它能读哪里、写哪里、把内容发给谁；超出的一律不行。",
    "不放心的，可以在它的页面里把某一条改成“每次问我”，或在“我的 → 规则”里加规则。哪些不会先问你，在“我的 → 自动同意”里看。"]],
  ["做错了能撤销吗？", ["移动文件、改文件、保存数据都能撤销：在“动态”里点开那一次。提交到网站的内容、发给模型的内容、通知和别的网络请求，发出去就收不回来，撤销时会写明；启用前会标明“不能撤销”。"]],
  ["我的内容会发到哪里？", ["许愿时写的话、应用要模型处理的内容，会发给你自己添加的那个模型服务，可能产生费用。应用要联网时，只能连你同意过的网站。别的都只留在这台设备上。"]],
  onPhone() && ["怎么把别的 app 里的东西交给应用？", ["在那个 app 里点“分享”，再选 wishledger，文字、网址、图片都行。收得下的应用会打开，表单里替你填好；你看过、点了提交，它才拿得到。"]],
  ["怎么找到一个应用？", ["在首页上面的框里打几个字。常用的会自己排到前面；也可以点“整理”把它固定住。"]],
  ["后台是什么？", ["到时间自己做事的应用，要有一个程序一直开着，它就叫“后台”。它停了，定时的事就不做；再打开时会补上。", "在手机上，默认到点由系统叫醒它，做完就停；也可以让它一直开着：“我的 → 在手机上”。"]],
];

export async function help(root) {
  fill(root, h("h1", {}, "帮助"),
    h("div", { class: "rows help" }, answers.filter(Boolean).map(([q, a]) => h("details", {}, h("summary", {}, q), a.map((t) => h("p", {}, t))))));
  return { title: "帮助" };
}
