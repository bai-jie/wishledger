// 卸载应用、清除它保存的数据：先说清会怎样，再确认。还有应用已经卸载时显示什么。

import { run } from "/api.js";
import { action, confirm, empty, fill, h, list as ul, named, thenGo, toast, u } from "/dom.js";
import { guest } from "/guest.js";
import { IN_RECORDS, dataPage, exporting } from "/saved.js";
import { sharePage } from "/share.js";
import { size } from "/contents.js";
import { time } from "/words.js";

const encoded = (app) => encodeURIComponent(app);
const timeline = (app) => `#/timeline?app=${encoded(app)}`;

/** 名称后面注明已经卸载，用在选应用的地方。 */
export const goneOptions = (all) => all.map((a) =>
  h("option", { value: a.app }, `${a.name === a.app ? a.app : `${a.name}（${a.app}）`}，已卸载`));

/** 没有装着这个应用。卸载过的说明去哪里看它做过的事。 */
export async function missing(root, id) {
  const was = (await run("uninstalled_apps")).find((a) => a.app === id);
  fill(root, h("a", { class: "back", href: "#/apps" }, "应用"), was
    ? empty(["应用 ", named(was.name, id), " 已经卸载"],
      h("p", {}, time(was.time), " 卸载的。做过的事还在“动态”里，移动过的文件也仍能在那里撤销。"),
      h("p", {}, "再装它就是一个新应用：设置、权限和数据都从头来（装以前导出的备份会带上设置和数据），只有最近 24 小时的用量（写进记录的、问模型的）接着算。"),
      h("div", { class: "buttons" }, h("a", { class: "button", href: timeline(id) }, "它做过什么")))
    : empty("没有这个应用", h("p", {}, "可能还没安装。")));
}

export const amount = (d) => `${d.items} 条数据，约 ${size(d.bytes)}`;

const needed = (n) => [named(n.name, n.app), "：", [
  n.capabilities.length > 0 && ["会请求它的 ", u(n.capabilities.join("、"))],
  n.events.length > 0 && ["由它的事件 ", u(n.events.join("、")), " 启动"],
].filter(Boolean).map((x, i) => [i > 0 && "；", x])];

/** 会停掉和删掉的，一项一行。 */
const effects = (c) => [
  c.enabled && ["以后不再运行", c.triggers.length > 0 && ["（现在是", u(c.triggers.map((t) => t.replace(/（.*）$/, "")).join("、")), "）"]],
  c.running > 0 && `中止 ${c.running} 次正在进行的运行，已经做完的不会退回`,
  c.approvals > 0 && `取消 ${c.approvals} 个待批准的请求`,
  c.plans > 0 && `作废 ${c.plans} 份等着确认的计划`,
  c.wishes.length > 0 && `取消正在改它的许愿 ${c.wishes.join("、")}`,
  c.explaining && "正在解释它，说完了也看不到",
  `删掉它的代码（${c.versions} 个版本）、设置和选过的文件夹`,
  c.data.items > 0 ? h("strong", {}, `删掉它保存的 ${amount(c.data)}`) : "它没有保存数据",
  c.rules.length > 0 && `删掉只针对它的 ${c.rules.length} 条规则`,
  c.models > 0 && "忘掉给它单独选的模型",
].filter(Boolean);

/** `forget`：忘掉页面里留着的它的计划等。`doing`：按钮旁边说正在做什么。 */
async function uninstall(info, forget, doing) {
  const app = info.app;
  const c = await run("check_uninstall", { app });
  const contents = h("input", { type: "checkbox", name: "with-contents" });
  const file = exporting(app);
  const yes = await confirm({
    title: `卸载“${c.name}”？`,
    body: [
      ul(effects(c), "plain dots"),
      c.needed_by.length > 0 && h("div", { class: "risk" }, h("strong", {}, "这些应用用到它，卸载后会受影响"), ul(c.needed_by.map(needed))),
      h("p", {}, "留着：做过的事还在“动态”里，移动过的文件仍能撤销；密钥也不动。"),
      c.contents.records > 0 && h("div", {},
        h("label", { class: "check" }, contents, `记录里的内容也一起删（约 ${size(c.contents.bytes)}）`),
        h("p", { class: "hint" }, "做事时的参数、回复、日志、许愿时说过的话，也包括它保存过的数据。只留下什么时候做了哪种事。",
          c.contents.undoable > 0 && h("strong", {}, `有 ${c.contents.undoable} 项操作现在还能撤销，删了就不能了。`),
          c.contents.skipped_total > 0 && `有 ${c.contents.skipped_total} 处现在不能删，会留着。`)),
      h("p", {}, h("strong", {}, "不能恢复。"), "只是暂时不用的话，停用就行；以后可能还要的话，先", guest() && "到那台设备上", "导出备份，就能装回来。"),
      h("div", {}, file.button), file.said,
    ],
    ok: "卸载", danger: true,
  });
  if (!yes) return;
  fill(doing, "正在停下它、卸载…");
  await thenGo(async () => {
    const r = await run("uninstall", { app, digest: c.digest, contents: contents.checked });
    forget();
    const left = r.contents?.skipped_total ?? 0;
    toast(`卸载了。做过的事还在“动态”里。${left > 0 ? `有 ${left} 处内容没能删除。` : ""}`);
  }, () => "#/apps");
}

export async function clear(info, forget, redraw) {
  const app = info.app;
  const d = await run("app_data", { app });
  if (d.items > 0) {
    const yes = await confirm({
      title: `清除“${info.name}”保存的数据？`,
      body: [
        h("p", {}, `会清除 ${amount(d)}。它会像刚装上时一样，没有保存过东西；设置和权限不变。`),
        h("p", {}, "等着确认的计划会作废，要重新预演。"),
        h("p", {}, IN_RECORDS),
        h("p", {}, h("strong", {}, "不能恢复。"), "以前对这些数据的改动也不能再撤销。"),
      ],
      ok: "清除数据", danger: true,
    });
    if (!yes) return;
    const r = await run("clear_app_data", { app });
    forget();
    toast(`清除了 ${amount(r)}`);
  }
  await redraw();
}

/** 应用页最下面“更多”里的几行，和它们下面的说明。`data`：它保存的数据有多少。 */
export function leaving(info, data, forget, redraw) {
  const doing = h("span", {});
  const file = exporting(info.app);
  return {
    rows: [
      data.items > 0 && h("a", { class: "fold", href: dataPage(info.app) }, "它保存的数据", h("span", { class: "row-value" }, amount(data))),
      file.button,
      data.items > 0 && action("清除它保存的数据…", () => clear(info, forget, redraw), { class: "danger-outline", needs: "clear_app_data" }, ""),
      action("卸载…", () => {
        fill(doing, "正在看会删掉什么…");
        return uninstall(info, forget, doing);
      }, { class: "danger-outline", "data-uninstall": true, needs: "uninstall" }, doing),
    ],
    notes: [file.said, h("p", { class: "hint" }, data.items === 0 && "它没有保存数据。",
      !guest() && ["备份带着设置和数据，以后能装回来。给别人用就", h("a", { href: sharePage(info.app) }, "分享"), "，不带这些。"])],
  };
}
