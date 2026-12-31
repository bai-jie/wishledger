// 规则：哪些请求允许、拒绝，或先问用户、问模型。

import { run } from "/api.js";
import { action, confirm, empty, exact, field, fill, h, toast, turns, u } from "/dom.js";
import { replace } from "/moves.js";
import { openAgain, setThrough, told } from "/permissions.js";
import { capabilities, choices, permissionTitle, tag, unset } from "/words.js";

const outcomes = {
  deny: ["拒绝", "bad", "deny"],
  user: ["先问我", "warn", { ask: { capability: "approval.ask_user" } }],
  llm: ["先问模型", "new", { ask: { capability: "approval.ask_llm" } }],
  allow: ["允许", "on", "allow"],
};
const kind = (o) => (typeof o === "string" ? o : o.ask.capability === "approval.ask_llm" ? "llm" : "user");

export function show(root, { id }) {
  return id === "add" ? adding(root) : overview(root);
}

async function overview(root) {
  const box = h("div", { class: "parted" });

  let seen;
  const begin = turns();
  async function draw() {
    const turn = begin();
    const all = await run("rules");
    const now = JSON.stringify(all);
    if (now === seen || turn.late()) return;
    seen = now;
    const rules = all.filter((r) => !r.switch);
    const switches = all.filter((r) => r.switch);
    fill(box, rules.length === 0 ? empty("还没有规则", h("p", {}, "没有规则时，应用只能做你在权限里同意过的事；agent 执行命令会逐条问你。"),
      h("a", { class: "button primary", href: "#/rules/add", needs: "add_rule" }, "添加规则"))
      : h("section", {}, h("div", { class: "heading" }, h("h2", {}, "你加的"), h("a", { href: "#/rules/add", "aria-label": "添加规则", needs: "add_rule" }, "添加")),
      h("ul", { class: "rows" }, rules.map((r) => h("li", { class: "rule" }, tag(outcomes[kind(r.outcome)]),
        h("div", {}, describe(r), h("p", { class: "hint" }, `规则 ${r.id}`, r.note && ["：", u(r.note)])),
        action("删除", async () => {
          const o = kind(r.outcome);
          const yes = await confirm({
            title: "删除这条规则？",
            body: [h("p", {}, describe(r)), h("p", {}, o === "allow"
              ? "以后这类请求按其他规则处理，可能又会来问你。"
              : "这条规则在保护你：删除后，这类请求只要在应用的权限之内就会直接执行。")],
            ok: "删除", danger: true,
          });
          if (!yes) return;
          await run("remove_rule", { id: r.id });
          await draw();
        }, { class: "link bad", "aria-label": `删除规则 ${r.id}`, needs: "remove_rule" })))),
      h("p", { class: "hint" }, "同时符合几条时，最严格的算数。")),
    switches.length > 0 && h("section", {}, h("h2", {}, "应用的权限里，你改过的"),
      h("ul", { class: "rows" }, switches.map((r) => h("li", { class: "rule" },
        tag(choices[{ deny: "deny", allow: r.expired ? "ask" : "allow" }[kind(r.outcome)] ?? "ask"]),
        h("div", {}, h("a", { href: `#/app/${encodeURIComponent(r.app)}` }, u(r.app, "name")), " ", item(r.switch),
          r.by && h("p", { class: "hint" }, "只管应用 ", r.by.map((x, i) => [i > 0 && " 经 ", x.id ? u(x.id, "name") : "（认不出）"]), " 请求的。"),
          r.per_day && told(r).map((x) => h("p", { class: "hint" }, x, "。"))),
        r.by ? action(r.expired ? "删除" : "收回", async () => {
          await setThrough({ ...r, of: r.switch });
          await draw();
        }, { class: "link", needs: "set_through", "aria-label": `${r.expired ? "删除" : "收回"}：${r.app} ${permissionTitle(r.switch.permission)}，${r.by.map((x) => x.id ?? "").join("、")} 请求的` })
        : unset(r.switch.permission) !== "allow" ? action(r.expired ? "删除" : "改回每次问我", async () => {
          await run("set_permission", { app: r.app, of: r.switch, choice: "ask" });
          await draw();
        }, { class: "link", "aria-label": `${r.expired ? "删除" : "改回每次问我"}：${r.app} ${permissionTitle(r.switch.permission)}`, needs: "set_permission" })
        : action("改回允许", async () => {
          await openAgain(r.app, r.switch);
          await draw();
        }, { class: "link", "aria-label": `改回允许：${r.app} ${permissionTitle(r.switch.permission)}`, needs: "set_permission" })))),
      h("p", { class: "hint" }, "也能在应用页的权限旁边改；卸载应用时会一起删掉。")));
  }

  await draw();
  fill(root, h("h1", {}, "规则"),
    h("p", { class: "lead" }, "对应用，规则只会让限制更严；对 agent，“允许”可以让它不再逐条问你。",
      h("a", { href: "#/auto" }, "看现在哪些不问你就会做")), box);
  return { title: "规则", changed: draw };
}

async function adding(root) {
  const apps = await run("apps");

  const outcome = h("select", { name: "outcome" }, Object.entries(outcomes).map(([k, [t]]) =>
    h("option", { value: k, selected: k === "user" }, t)));
  const app = h("select", { name: "app" }, h("option", { value: "" }, "所有应用和 agent"),
    apps.map((a) => h("option", { value: a.app }, `${a.name}（${a.app}）`)), h("option", { value: "agent" }, "agent"));
  // 应用和 agent 写文件是不同的能力，只拦一种就拦不住另一种
  const what = h("select", { name: "capability" }, h("option", { value: "" }, "做任何事"),
    h("option", { value: "fs.*" }, "所有文件操作（应用和 agent 的读、写、移动）"),
    Object.entries(names).filter(([k]) => !["time.now", "random.bytes", "state.get", "state.list", "state.set"].includes(k))
      .map(([k, t]) => h("option", { value: k }, `${t}（${k}）`)));
  const input = (name, placeholder) => h("input", { name, placeholder, autocomplete: "off", spellcheck: "false" });
  const folder = input("folder", "~/Documents");
  const domain = input("domain", "example.com");
  const note = input("note");
  const words = (i) => i.value.split(/[,，、\n]/).map((x) => x.trim()).filter(Boolean);

  const add = async () => {
    const rule = {
      outcome: outcomes[outcome.value][2], app: app.value || null, capability: what.value || null,
      folders: words(folder), domains: words(domain), note: note.value.trim(),
    };
    if (outcome.value === "llm" && !(await confirm({
      title: "这些请求的内容会发给模型",
      body: h("p", {}, "包括文件路径、网址、命令和文件改动，会交给你给审批选的模型，通常会发到云端。它可能判断错；拿不准或出错时会来问你。"),
      ok: "添加规则",
    }))) return;
    if (outcome.value === "allow" && app.value !== "" && app.value !== "agent") {
      toast("提示：允许规则不会扩大应用的权限");
    }
    const r = await run("add_rule", { rule });
    if (r.notice && outcome.value !== "llm") toast(r.notice);
    replace("#/rules");
  };

  fill(root, h("a", { class: "back", href: "#/rules" }, "规则"), h("h1", {}, "添加规则"),
    h("form", { class: "rule-form", needs: "add_rule", onsubmit: (e) => e.preventDefault() },
      field("当", app), field("想要", what), field("就", outcome),
      h("details", {}, h("summary", {}, "只在某些地方、说明（可以不填）"),
        h("div", { class: "more" },
          field("只在这些文件夹里", folder, "用逗号隔开几个。写绝对路径或以 ~/ 开头。"),
          field("只对这些网站", domain, "用逗号隔开几个。"),
          field("说明", note, "选“先问模型”时，它会照这里写的标准判断，例如“只允许和工作有关的”。"))),
      h("div", { class: "buttons" }, action("添加规则", add, { class: "primary", type: "submit" })),
      h("p", { class: "hint" }, "对应用，规则不会超出你同意过的权限。同时符合几条时，最严格的算数。")));
  return { title: "添加规则" };
}

/** 清单里的哪一条。 */
const item = ({ permission, item: x }) => [u(permissionTitle(permission)),
  typeof x === "string" ? ["：", exact(x)] : x && ["：设置“", u(x.setting), "”决定的"]];
/** 规则里要分得清是谁写的文件。 */
const names = Object.fromEntries(Object.entries(capabilities).map(([k, t]) => {
  const who = { "fs.create": "应用", "fs.append": "应用", "fs.replace": "应用", "fs.write": "agent ", "fs.edit": "agent " }[k];
  return [k, who ? who + t : t];
}));

export function describe(r) {
  const list = (items) => items.map((x, i) => [i > 0 && "、", exact(x)]);
  return [
    r.app ? u(r.app, "name") : "所有应用和 agent", " ",
    r.capability ? (names[r.capability] ?? (r.capability === "fs.*" ? "所有文件操作" : u(r.capability))) : "做任何事",
    r.folders?.length > 0 && ["，在 ", list(r.folders)],
    r.domains?.length > 0 && ["，对 ", list(r.domains)],
    r.commands?.length > 0 && ["，命令正好是 ", list(r.commands)],
  ];
}
