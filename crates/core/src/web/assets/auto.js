// 自动同意：现在哪些情况不问用户就会做，什么时候同意的、最近用过没有，一个按钮收回。
// 哪些会自动做由核心按真正的判断算，这里只显示。收回都是收紧，马上生效，不用再确认。

import { run } from "/api.js";
import { action, empty, exact, fill, h, toast, turns, u } from "/dom.js";
import { icon } from "/icons.js";
import { requestedBy, setThrough, told as how } from "/permissions.js";
import { describe } from "/rules.js";
import { status, time } from "/words.js";

const hows = {
  enabling: "启用时同意的", permission: "你在权限里改回“允许”的", rule: "你加的规则", approving: "你批准时选的", starting: "你启动 agent 时选的", listed: "你写在端口转发里的",
};

// 往网站提交的默认就是每次问，谈不上“改回”
const since = (i) => [i.what.kind === "send" && i.how === "permission" ? "你在权限里改成“允许”的" : hows[i.how], i.since ? ["，", time(i.since)] : "，不知道是什么时候"];
const used = ({ how: agreed, used: { last, day, partial } }) => (agreed === "listed" ? last ? ["最近一次连过来 ", time(last)] : "还没有用过" : last
  ? ["最近一次 ", time(last), `，24 小时内${partial ? "至少" : ""} ${day} 次`]
  : partial ? "最近没有用过" : "还没有用过");

/** 是什么；怎样收回：按钮上的字、做什么、做完说什么。 */
function told({ what: w }, app) {
  if (w.kind === "rule") {
    const id = w.rule.id;
    const title = [describe(w.rule), h("span", { class: "hint" }, `（规则 ${id}）`)];
    return w.rule.outcome === "allow"
      ? [title, "收回", () => run("remove_rule", { id }), "收回了，马上生效"]
      : [title, "改成先问我", () => run("ask_instead", { id }), "改好了，以后先问你"];
  }
  if (w.kind === "files") {
    return [["在它的工作目录里读、写文件", w.dirs.length > 0 && ["，现在是 ", w.dirs.map((d, i) => [i > 0 && "、", exact(d)])]]];
  }
  if (w.kind === "commands") return [["agent 在 ", exact(w.dir), " 里执行任何命令", w.task && h("p", { class: "hint" }, "你给它的任务：", u(w.task))]];
  if (w.kind === "whole_run") {
    return [[h("a", { href: `#/timeline?app=${encodeURIComponent(w.app)}&run=${w.run}` }, u(w.name)), "：", u(w.about), w.left !== undefined && `，最多再 ${w.left} 次`],
      "收回", () => run("end_whole_run", { request: w.request }), "收回了，这次运行接下来会问你"];
  }
  if (w.kind === "send") {
    // 批准时为别的应用选的，只管它们请求出来的
    const others = w.by?.length > 0;
    return [[app !== w.app && [h("a", { href: `#/app/${encodeURIComponent(w.app)}` }, u(w.name)), " "],
      others && ["应", requestedBy(w.who), "的请求，"], "往 ", exact(w.site), " 提交内容",
      w.can_send?.length > 0 && h("details", { class: "inner" }, h("summary", {}, "能提交什么"), w.can_send.map((x) => h("p", { class: "hint" }, u(x)))),
      how(w.auto).map((x) => h("p", { class: "hint" }, x, "。"))],
    others ? "收回" : "改回每次问我",
    () => (others ? setThrough(w) : run("set_permission", { app: w.app, of: w.of, choice: "ask" })),
    others ? "收回了，以后每次问你" : "改好了，以后每次问你"];
  }
  if (w.kind === "port") {
    return [["“", h("a", { href: "#/ports" }, u(w.device.name)), "”能连到 ", exact(w.to), "，就是“", u(w.name), "”", w.connections > 0 && `。现在有 ${w.connections} 条连接`],
      "收回", () => run("revoke_port", { id: w.id, device: w.device.key }), "收回了，正连着的也断开了"];
  }
  if (w.optional) {
    return [[u(w.title), w.scope && ["：", exact(w.scope)], h("p", { class: "hint" }, "用到时给的，只在你操作时有效，用于“", u(w.optional.title), "”。")],
      "收回", () => run("set_optional", { app, name: w.optional.name }), "收回了，用到时再问你"];
  }
  const ask = w.choices.includes("ask");
  return [[u(w.title), w.scope && ["：", exact(w.scope)]], ask ? "改回每次问我" : "改成不允许",
    () => run("set_permission", { app, of: w.of, choice: ask ? "ask" : "deny" }), ask ? "改好了，以后每次问你" : "改好了，以后不允许"];
}

/** 其实还会问的、不会做的放最后。 */
const really = (items) => [...items].sort((a, b) => ["ask", "deny"].includes(a.really) - ["ask", "deny"].includes(b.really));

const list = (items, redraw, app) => h("ul", { class: "rows" }, really(items).map((i) => {
  const [title, text, undo, done] = told(i, app);
  const name = [i.what.key ?? i.what.rule?.id ?? (i.what.kind === "port" ? i.what.name : i.what.request), ...(i.what.who ?? [])].join("，");
  return h("li", { class: "auto" },
    h("div", {}, h("p", {}, title),
      i.why && h("p", {}, status([u(i.why), i.really === "model" ? "new" : "warn"])),
      (i.partly ?? []).map((x) => h("p", { class: "hint" }, "其中一部分：", u(x))),
      h("p", { class: "hint" }, since(i)), h("p", { class: "hint" }, used(i)),
      i.fixed && h("p", { class: "hint" }, "不能在这里收回：", u(i.fixed), "。",
        ["files", "commands"].includes(i.what.kind) && h("a", { href: "#/rules/add" }, "去加规则"))),
    !i.fixed && action(text, async () => {
      await undo();
      toast(done);
      await redraw();
    }, { class: "link", "aria-label": `${text}：${name}`, needs: "set_permission" }));
}));

const part = (title, items, redraw, { before, after } = {}) => items.length > 0
  && h("section", {}, h("h2", {}, title), before && h("p", { class: "hint" }, before), list(items, redraw), after && h("p", { class: "hint" }, after));

const straight = (a) => a.items.filter((i) => ["auto", "model"].includes(i.really)).length;

function all(a, redraw) {
  const nothing = [a.sends, a.agent, a.ports, a.model, a.running, a.apps].every((x) => x.length === 0);
  return [
    h("h1", {}, "自动同意"),
    h("p", { class: "lead" }, "下面这些不会先问你。收回马上生效。"),
    nothing && empty("没有不问你就会做的", h("p", {}, "启用了应用，或批准时选了“以后都允许”，就会出现在这里。")),
    part("往网站提交", a.sends, redraw, { before: "内容不会先给你看，发出去的收不回。" }),
    part("agent", a.agent, redraw),
    part("别的设备能连到的端口", a.ports, redraw, { before: "它们连过来不会先问你，连上以后做什么，wishledger 看不到。" }),
    part("交给模型决定的", a.model, redraw, { before: ["由 ", u(a.decider ?? ""), " 替你决定，它可能判断错；拿不准时才问你。"] }),
    part("只在正在进行的运行里", a.running, redraw, { after: "运行一结束就不算了。" }),
    a.apps.length > 0 && h("section", {}, h("h2", {}, "应用"),
      h("ul", { class: "rows entries" }, a.apps.map((x) => h("li", {}, h("a", { class: "row", href: `#/auto/${encodeURIComponent(x.app)}` },
        h("span", { class: "row-main" }, u(x.name)), h("span", { class: "row-value" }, `${straight(x)} 条`), icon("next"))))),
      h("p", { class: "hint" }, "启用时你看过、同意过的权限。")),
  ];
}

function one(a, id, redraw) {
  const x = a.apps.find((x) => x.app === id);
  // 它自己提交的，和别的应用应它的请求提交的
  const at = (w) => (w.by ?? []).findIndex((x) => x.id === id);
  const sends = a.sends.filter(({ what: w }) => w.app === id || at(w) >= 0);
  const called = ({ what: w }) => (w.app === id ? w.name : w.who[at(w)]);
  const page = h("a", { href: `#/app/${encodeURIComponent(id)}` }, "它的页面");
  if (!x && sends.length === 0) return [h("h1", {}, "自动同意"), empty("它没有不问你就会做的", h("p", {}, "没有启用，或者都收紧了。去看", page, "。"))];
  return [
    h("h1", {}, u(x?.name ?? called(sends[0]))),
    h("p", { class: "lead" }, "它做这些不会先问你。改了马上生效，想放回“允许”去", page, "。"),
    h("section", {}, list([...sends, ...(x?.items ?? [])], redraw, id),
      x?.tightened > 0 && h("p", { class: "hint" }, `另有 ${x.tightened} 条你收紧了，不在这里。`)),
  ];
}

export async function show(root, { id }) {
  let seen;
  const begin = turns();
  async function draw() {
    const turn = begin();
    const a = await run("auto_allowed");
    const now = JSON.stringify(a);
    if (now === seen || turn.late()) return;
    seen = now;
    fill(root, id ? one(a, id, draw) : all(a, draw));
  }
  await draw();
  return { title: "自动同意", changed: draw };
}
