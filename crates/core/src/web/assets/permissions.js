// 应用的权限：每一条可以单独收紧，和看约定。启用前的各步、应用页、规则页共用。
// 收紧马上生效，不再问一次；放回“允许”先说清楚会放开什么。

import { run } from "/api.js";
import { block, button, confirm, exact, fill, h, list as ul, message, toast, u } from "/dom.js";
import { choices, permission, tag } from "/words.js";

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** “读取网页：example.com”。 */
const named = (e) => [u(e.title), e.scope ? ["：", exact(e.scope)] : e.unset ? h("span", { class: "hint" }, "（设置还没有填）") : null];

const other = (e) => e.other_scope && h("p", { class: "hint" }, "正在用的和待启用的版本里，这一条管的地方不一样，另一处是：", exact(e.other_scope));

/** 改一条；返回新的权限，没有改就是 null。`e` 是看着的那一条，没有时由核心核对。 */
async function set(app, of, choice, e) {
  if (choice === "allow" && e && e.choice !== "allow") {
    const yes = await confirm({
      title: "放回“允许”？",
      body: [
        h("p", {}, named(e), "，现在是“", choices[e.choice][0], "”。放回以后，它能直接做，不再问你。"),
        other(e),
        e.opens?.length > 0 && h("div", { class: "risk" }, h("strong", {}, "注意，放回以后可能会"), ul(e.opens.map((x) => u(x)))),
      ],
      ok: "放回“允许”",
    });
    if (!yes) return null;
  }
  return run("set_permission", { app, of, choice, ...(e?.seen ? { seen: e.seen } : {}) });
}

/** 规则页的“改回允许”：先找到它现在是哪一条，好说清楚会放开什么。 */
export async function openAgain(app, of) {
  for (const active of [false, true]) {
    const r = await run("permissions", { app, active }).catch(() => null);
    const e = r?.items.find((x) => same(x.of, of));
    if (e) return set(app, of, "allow", e);
  }
  return set(app, of, "allow");
}

/** 每一条权限和它的三档。`changed` 收到改过以后的权限。 */
function entries(r, changed) {
  if (r.items.length === 0) return h("p", {}, "没有申请任何权限。");
  let before;
  return h("ul", { class: "rows permissions" }, r.items.map((e) => {
    const first = before !== e.of.permission;
    before = e.of.permission;
    const problem = h("p", { class: "error-text", role: "alert" });
    const pick = e.choices.length > 0 && h("select", {
      "aria-label": `${e.title}${e.scope ? `：${e.scope}` : ""}`, name: e.key, class: e.choice,
      onchange: async () => {
        pick.disabled = true;
        fill(problem);
        try {
          const now = await set(r.app, e.of, pick.value, e);
          if (now) return await changed(now, e.key);
          pick.value = e.choice;
        } catch (x) {
          // 看的时候变了：换成新的，再选一次
          if (x.code === "stale") {
            toast(message(x));
            return await changed(null, e.key);
          }
          pick.value = e.choice;
          fill(problem, message(x));
        } finally {
          pick.disabled = false;
        }
        pick.focus();
      },
    }, e.choices.map((c) => h("option", { value: c, selected: c === e.choice }, choices[c][0])));
    const notes = { ask: e.if_ask, deny: e.if_deny }[e.choice] ?? [];
    return h("li", { class: "permission" },
      h("div", {},
        h("p", {}, named(e), " ", e.added && tag(["新版本多要的", "new"])),
        first && h("p", { class: "hint" }, u(e.about), " ", u(e.of.permission, "id"), " ",
          e.contracts?.length > 0 && button("看约定", () => contract(e.contracts, r.app), { class: "link", "aria-label": `看约定：${e.title}` })),
        e.fixed && h("p", { class: "hint" }, "不能单独关：", u(e.fixed)),
        other(e),
        (e.stricter ?? []).map((s) => h("p", { class: "hint" }, s.rule ? h("a", { href: "#/rules" }, u(s.text)) : u(s.text))),
        notes.map((n) => h("p", { class: "hint" }, u(n))),
        problem),
      pick || tag(choices.allow));
  }));
}

/** “注意”：按清单算；因为收紧了，现在走不通的写明。 */
export const risks = (r) => [
  r.risks.length > 0 && h("div", { class: "risk", role: "note" }, h("strong", {}, "注意"),
    ul(r.risks.map((x) => {
      const c = r.closed?.find((c) => c.risk === x);
      return [u(x), c && h("strong", {}, "（", u(c.why), "）")];
    })),
    r.left?.length > 0 && [h("p", {}, "收紧以后还会："), ul(r.left.map((x) => u(x)))]),
];

/** 收紧了哪些，一行一条。 */
export const tightened = (r) => r.items.filter((e) => e.choice !== "allow").map((e) => [named(e), " ", tag(choices[e.choice])]);

/** 展开着“正在用的版本”的应用：改过以后重画时照样展开。 */
const opened = new Set();

/** 它能做什么，每一条都能收紧。`redraw` 重画整页。 */
export function abilities(r, info, redraw) {
  const part = (title, items, empty) => (items.length > 0 || empty) && [
    h("h3", {}, title), items.length ? ul(items, "plain dots") : h("p", {}, empty)];
  const both = info.active && info.pending;
  const changed = async (now, at) => {
    // 设置改了还没保存：只换这一块，不丢掉填的
    if (document.querySelector("form[data-changed]")) {
      section.replaceWith(abilities(now ?? await run("permissions", { app: info.app }), info, redraw));
    } else await redraw();
    if (at) [...document.querySelectorAll("li.permission select")].find((x) => x.name === at)?.focus();
  };
  const using = h("div", {});
  const section = h("section", { class: "abilities" },
    h("h2", {}, "它能做什么"),
    risks(r),
    r.unmatched?.length > 0 && h("div", { class: "risk" },
      h("strong", {}, "你收紧过的，和现在对不上，请看一下"), ul(r.unmatched.map((x) => u(x)))),
    r.changes.length > 0 && h("div", { class: "changes" },
      h("strong", {}, "和正在用的版本相比"), ul(r.changes.map(permission))),
    h("h3", {}, "允许它做的"),
    r.items.some((e) => e.choices.length > 0) && h("p", { class: "hint" }, "每一条都可以单独收紧，选了马上生效",
      both && `，正在用的版本 ${info.active.version} 里有同一条的也一样`, "。"),
    entries(r, changed),
    both && h("details", {
      open: opened.has(info.app),
      ontoggle: async (event) => {
        if (!event.target.open) return opened.delete(info.app);
        opened.add(info.app);
        try {
          fill(using, entries(await run("permissions", { app: info.app, active: true }), (_, at) => changed(null, at)));
        } catch (e) {
          fill(using, h("p", { class: "error-text" }, message(e)));
        }
      },
    }, h("summary", {}, `正在用的版本 ${info.active.version} 的权限`), using),
    part("什么时候运行", r.triggers.map((x) => u(x)), "自己不会运行。"),
    part("供其他应用请求的", r.provides.map((x) => u(x))),
    h("p", { class: "hint" }, "超出这些的请求都会被拒绝，并记在“动态”里。"));
  return section;
}

const fields = (all) => (all.length === 0 ? h("p", {}, "没有。")
  : h("ul", { class: "plain contract-fields" }, all.map((f) => h("li", {},
    u(f.name, "id"), "（", u(f.kind), f.optional && "，可以没有", "）", u(f.description),
    f.unrecorded && h("p", { class: "hint" }, u(f.unrecorded)),
    f.fields?.length > 0 && fields(f.fields)))));

/** 看约定。系统的定义里来的，不是应用说的。`app`：问模型时记不记内容，每个应用可以不同。 */
export async function contract(names, app) {
  const body = h("div", { class: "dialog-body" }, h("p", { class: "loading" }, "正在读取…"));
  const d = h("dialog", { "aria-labelledby": "contract-title" },
    h("h2", { id: "contract-title" }, "约定"), body,
    h("div", { class: "buttons" }, button("关闭", () => d.close(), { autofocus: true })));
  d.addEventListener("close", () => d.remove());
  document.body.append(d);
  d.showModal();
  try {
    const all = [];
    for (const capability of names) all.push(await run("contract", { capability, ...(app ? { app } : {}) }));
    fill(body, all.map((c) => h("section", {},
      h("h3", {}, u(c.title), " ", u(c.capability, "id")),
      h("p", {}, u(c.description)),
      h("dl", { class: "facts" }, h("dt", {}, "谁定的"), h("dd", {}, u(c.set_by)), h("dt", {}, "交给谁"), h("dd", {}, u(c.handled_by))),
      h("h4", {}, "交出去的"), fields(c.request),
      h("h4", {}, "拿回来的"), fields(c.reply),
      c.notes.map((n) => h("p", {}, u(n))),
      h("details", {}, h("summary", {}, "原始格式（JSON Schema）"),
        h("p", {}, "请求"), block(JSON.stringify(c.request_schema, null, 2)),
        h("p", {}, "回复"), block(JSON.stringify(c.reply_schema, null, 2))))));
  } catch (e) {
    fill(body, h("p", { class: "error-text" }, message(e)));
  }
}
