// 应用保存的数据：看有哪些、看内容、删掉几条；导出应用，装应用文件。

import { importApp, onPhone, run } from "/api.js";
import { store } from "/phone.js";
import { forget } from "/apps.js";
import { deceptive } from "/characters.js";
import { action, block, button, confirm, download, exact, field, fill, h, list as ul, message, thenGo, toast, u } from "/dom.js";
import { size } from "/contents.js";
import { tile } from "/icons.js";
import { amount, clear } from "/uninstall.js";
import { time } from "/words.js";

const link = (page, app) => `#/${page}/${encodeURIComponent(app)}`;
export const dataPage = (app) => link("data", app);

/** 会让人看错的字符写成 \u，读回来还是原样。 */
const risky = new RegExp(`[${deceptive.map(([a, b]) => `\\u{${a.toString(16)}}-\\u{${b.toString(16)}}`).join("")}]`, "gu");
const plain = (json) => json.replace(risky, (c) => c === "\n" ? c
  : c.split("").map((x) => `\\u${x.charCodeAt(0).toString(16).padStart(4, "0")}`).join(""));

/** 应用文件的样子，和 app_file.rs 的 to_text 相同：前面缩进好，数据一条一行。 */
function fileText({ data, ...head }) {
  const all = Object.entries(data).map(([k, v]) => `\n    ${JSON.stringify(k)}: ${JSON.stringify(v)}`);
  return plain(`${JSON.stringify(head, null, 2).slice(0, -2)},\n  "data": {${all.join(",")}${all.length ? "\n  " : ""}}\n}\n`);
}

/** “导出应用”按钮。存成文件后在旁边说明里面有什么。 */
export function exporting(app) {
  const said = h("p", { class: "hint", role: "status" });
  const save = async () => {
    fill(said);
    const f = await run("export_app", { app });
    const name = `${app}-${f.exported_at.slice(0, 10)}.wishledger-app.json`;
    if (!onPhone()) download(name, [fileText(f)], "application/json");
    else if (!(await store(name, fileText(f)))) return fill(said, "没有导出。");
    fill(said, `导出了代码、设置和 ${Object.keys(f.data).length} 条数据，以后在“许愿”页最下面装回来。`,
      f.left_out.length > 0 && ["没有带上这些设置（密钥、文件夹），装回来时重新填：", u(f.left_out.join("、")), "。"],
      "里面可能有隐私，注意保管。");
  };
  return { button: action("导出应用", save, {}, "正在读取…"), said };
}

const MAX_FILE = 30 << 20;
/** 现成的应用下面：选一个应用文件，装成待启用的。 */
export function importing() {
  const file = h("input", { type: "file", name: "app-file", accept: ".json,application/json" });
  const install = () => thenGo(async () => {
    const [f] = file.files;
    if (!f) throw Object.assign(new Error("先选一个文件"), { code: "invalid" });
    if (f.size > MAX_FILE) throw Object.assign(new Error("文件太大，不是应用文件"), { code: "invalid" });
    const r = await importApp(f);
    file.value = "";
    return r.installed.review.app;
  }, (app) => link("app", app));
  return h("details", { class: "importing", "data-keep": "app-file" }, h("summary", {}, "装回导出的应用"),
    h("p", { class: "hint" }, "选以前导出的应用文件。和装新应用一样，先给你看权限和它打算做什么，你同意才启用；里面的数据也是启用时才放回。别人给的文件，要像陌生的应用一样看清楚。"),
    h("form", { onsubmit: (e) => e.preventDefault() }, field("应用文件", file),
      h("div", { class: "buttons" }, action("安装", install, { type: "submit" }, "正在检查代码、跑例子，要几秒…"))));
}

/** 从没启用过的应用：应用文件带来了什么，哪些没有用上。 */
export function arrival(info, data) {
  const r = info.from_file;
  if (!r) return null;
  const see = h("a", { href: dataPage(info.app) }, "看看有哪些，或删掉不要的");
  return h("div", { class: "changes" }, h("strong", {}, "装的是应用文件"),
    h("p", {}, "文件里写着 ", time(r.exported_at), " 导出。别人给的文件，要像陌生的应用一样看清楚。"),
    data.items > 0 && (data.exported_at != null
      ? h("p", {}, `带来了 ${amount(data)}。启用时才放回；预演和打开时的样子用的就是它。`, see)
      : h("p", {}, `带来的数据已经放回（${amount(data)}），但上次没有启用成。`, see)),
    r.to_fill.length > 0 && h("p", {}, "这些设置没有带来，现在是空的或默认值，请重新填：", u(r.to_fill.join("、")), "。"),
    r.skipped.length > 0 && [h("p", {}, "文件里的这些设置用不了："),
      ul([...r.skipped.map((s) => [u(s.summary), "：", u(s.reason)]),
        r.skipped_total > r.skipped.length && `……一共 ${r.skipped_total} 项`].filter(Boolean), "plain dots")]);
}

/** 删掉保存的数据，不会动账本。 */
export const IN_RECORDS = "它运行或预演过的话，“动态”里还有这些数据的内容，要删就去“我的 → 记录”里按应用删除。";

/** 一条数据的内容，点开才取，长的一段段取。 */
function content(app, item) {
  const box = h("div", { class: "content" });
  let [text, now] = ["", item];
  const more = async (from) => {
    const v = await run("app_data_value", { app, key: item.key, from });
    if (from > 0 && (v.item.time !== now.time || v.item.bytes !== now.bytes)) return more(0);
    now = v.item;
    text = from > 0 ? text + v.text : v.text;
    fill(box, v.is_text && h("p", { class: "hint" }, "是一段文字："), block(text, { max: 200 }),
      v.next !== null && action("后面还有，接着看", () => more(v.next), { class: "link" }));
  };
  more(0).catch((e) => fill(box, h("p", { class: "error-text" }, message(e))));
  return box;
}

/** 一个应用保存的全部数据。 */
export async function show(root, { id: app, reload }) {
  const info = (await run("apps")).find((a) => a.app === app);
  let seen = JSON.stringify(await run("app_data", { app }));
  let page = await run("app_data_list", { app });
  const { all } = page;
  const chosen = new Set();
  const rows = h("ul", { class: "rows data" });
  const [bar, more, news] = [h("div", { class: "buttons" }), h("div", {}), h("div", { role: "status" })];

  const remove = async () => {
    const keys = [...chosen];
    const yes = await confirm({
      title: `删掉这 ${keys.length} 条数据？`,
      body: [
        h("ul", { class: "plain dots" }, keys.slice(0, 10).map((k) => h("li", {}, exact(k))), keys.length > 10 && h("li", {}, "……")),
        h("p", {}, "应用可能少了它们就不正常：不确定的话，先导出应用。"),
        all.exported_at == null && h("p", {}, "以前对它的数据的改动都不能再撤销，包括没有选的那些。"),
        h("p", {}, IN_RECORDS),
        h("p", {}, "等着确认的计划会作废，要重新预演。", h("strong", {}, "不能恢复。")),
      ],
      ok: "删掉", danger: true,
    });
    if (!yes) return;
    const r = await run("remove_app_data", { app, keys });
    forget(app);
    toast(`删掉了 ${amount(r)}`);
    await reload();
  };
  const tools = () => fill(bar,
    action(chosen.size > 0 ? `删掉选中的 ${chosen.size} 条…` : "删掉选中的…", remove, { class: "danger-outline", disabled: chosen.size === 0 }),
    action("全部清除…", () => clear({ app, name: info?.name ?? app }, () => forget(app), reload), { class: "danger-outline" }, ""));

  const row = (i) => {
    const box = h("div", {});
    const open = button("看内容", () => {
      const shown = open.getAttribute("aria-expanded") === "true";
      open.setAttribute("aria-expanded", String(!shown));
      fill(open, shown ? "看内容" : "收起");
      fill(box, !shown && content(app, i));
    }, { class: "link", "aria-expanded": "false", "aria-label": `看 ${i.key} 的内容` });
    const pick = h("input", {
      type: "checkbox", name: "key",
      onchange: () => {
        chosen[pick.checked ? "add" : "delete"](i.key);
        tools();
      },
    });
    return h("li", {}, h("div", { class: "data-row" }, h("label", { class: "check" }, pick, exact(i.key)),
      h("span", { class: "meta" }, size(i.bytes)), all.exported_at == null && h("span", { class: "meta" }, time(i.time)), open), box);
  };
  const draw = () => {
    for (const i of page.items) rows.append(row(i));
    fill(more, page.next !== null && action("再列出一些", async () => {
      page = await run("app_data_list", { app, after: page.next });
      draw();
    }));
  };
  const file = exporting(app);
  tools();
  draw();
  fill(root, h("a", { class: "back", href: link("app", app) }, "回到应用"),
    h("header", { class: "app-head" }, h("div", { class: "app-top" }, tile(info, "big"), h("h1", {}, u(info?.name ?? app, "name"), " 保存的数据"))),
    news,
    all.items === 0 ? h("p", {}, "它没有保存数据。") : [
      h("p", { class: "lead" }, all.exported_at != null
        ? [`应用文件带来了 ${amount(all)}，`, time(all.exported_at), " 导出的。还没有放回，启用时才放。"]
        : `一共 ${amount(all)}。名字和内容都是应用自己存的。`),
      rows, more, bar],
    h("div", { class: "buttons" }, file.button), file.said);
  return {
    title: "应用保存的数据",
    // 应用在运行时会一直变：正在看，不自动重画
    changed: async () => {
      const now = JSON.stringify(await run("app_data", { app }));
      if (now === seen) return;
      seen = now;
      fill(news, h("p", {}, "它保存的数据变了。", button("重新列出", reload, { class: "link" })));
    },
  };
}
