// 设置：内容保留多久，导出和删除，外部命令。

import { onPhone, run } from "/api.js";
import { deleting, keeping } from "/contents.js";
import { action, confirm, download, escape, exact, field, fill, h, toast, u, verbatim } from "/dom.js";
import { guest, may } from "/guest.js";
import { icon } from "/icons.js";
import { create } from "/phone.js";

export function show(root, { id }) {
  if (id === "erase") return sub(root, "删除内容，留下记录", async () => [
    h("p", { class: "lead" }, "删掉参数、回复、日志、说过的话等，仍然知道什么时候、哪个应用做了哪种事、花了多少。只想删一次的，在“动态”或许愿里点开它。"),
    h("form", { needs: "delete_contents", onsubmit: (e) => e.preventDefault() }, await deleting(AGES))]);
  if (id === "history") return sub(root, "连记录一起删除", async () => removing());
  if (id === "command" && !onPhone() && may("llm_config")) return sub(root, "外部命令", commands);
  return overview(root);
}

async function overview(root) {
  const to = (name, about, path, bad) => h("li", {}, h("a", { class: "row", href: `#/settings/${path}` },
    h("span", { class: "row-main" }, h("strong", { class: bad ? "bad" : undefined }, name), h("p", {}, about)), icon("next")));
  fill(root, h("h1", {}, "记录"),
    h("section", {}, h("h2", {}, "内容保留多久"), await keeping()),
    // 那台设备的页面里存不了文件
    !guest() && exporting(),
    // 手机上没有别的程序可以执行
    !onPhone() && may("llm_config") && h("section", {}, h("h2", {}, "外部命令"),
      h("ul", { class: "rows whole" }, to("本机的程序", await handedTo(), "command"))),
    h("section", { needs: "delete_contents" }, h("h2", {}, "删除"),
      h("ul", { class: "rows" },
        to("删除内容，留下记录", "仍然知道什么时候、哪个应用做了哪种事", "erase", true),
        may("delete_history") && to("连记录一起删除", "删了就查不到做过什么", "history", true))));
  return { title: "记录" };
}

/** 内容交给这个程序以后会去哪里：只有 claude 说得准。 */
const beyond = (program) => (program === "claude" ? "内容会发到云端" : "内容通常会发到云端");

/** 没有用模型配置时，两样各交给哪个程序，和内容会去哪里。 */
async function handedTo() {
  const [wish, approval] = (await Promise.all(["wish", "approval"].map((use) => run("llm_config", { use })))).map((c) => c.config.command[0]);
  if (wish === approval) return ["没有用模型配置时，许愿和帮你审批交给 ", exact(wish), `，${beyond(wish)}。`];
  return ["没有用模型配置时，许愿交给 ", exact(wish), "，帮你审批交给 ", exact(approval), "。内容通常会发到云端。"];
}

/** 下一层的一页。 */
async function sub(root, name, content) {
  fill(root, h("a", { class: "back", href: "#/settings" }, "记录"), h("h1", {}, name), await content());
  return { title: name };
}

async function commands() {
  const { uses, configs } = await run("models");
  const now = (key) => {
    const { config } = uses.find((x) => x.key === key);
    const c = configs.find((x) => x.id === config);
    return h("p", {}, c ? ["现在没有用到：用的是模型配置 ", u(c.title, "name"), "。"] : "现在用的就是它。");
  };
  return [h("p", { class: "lead" }, "许愿和“先问模型”的规则没有用模型配置时，才在本机执行这里的程序。默认是你自己登录过的 claude，内容会发到云端。用哪个模型在",
    h("a", { href: "#/resources" }, "模型"), "页里选。"),
  await llm("wish", "许愿时用的", now), await llm("approval", "帮你审批时用的", now)];
}

async function llm(use, title, now) {
  const box = h("section", { class: "llm-command" });
  async function draw() {
    const c = await run("llm_config", { use });
    const { command } = c.config;
    const at = (name) => command.indexOf(name) + 1;
    const [model, budget] = [at("--model"), at("--max-budget-usd")];
    // 只有默认的命令能在这里改
    const known = command[0] === "claude" && model > 0 && budget > 0;
    const m = h("input", { name: "model", value: command[model] ?? "", autocomplete: "off", spellcheck: "false" });
    const b = h("input", { name: "budget", value: command[budget] ?? "", inputmode: "decimal", autocomplete: "off" });
    const save = async () => {
      const next = [...command];
      const sent = [m.value, b.value];
      next[model] = m.value.trim();
      next[budget] = b.value.trim();
      await run("set_llm_config", { use, config: { command: next } });
      toast("保存了");
      // 等的时候又改了：留着接着改
      if (sent.join("\n") !== [m.value, b.value].join("\n")) command.splice(0, command.length, ...next);
      else await draw();
    };
    const reset = async () => {
      await run("set_llm_config", { use, config: null });
      toast("恢复成默认的了");
      await draw();
    };
    fill(box, h("h2", {}, title), now(use),
      h("p", {}, "程序：", exact(command[0]), c.is_default ? "（默认）" : "（改过）", `。${beyond(command[0])}。`),
      known ? h("form", { class: "inline", onsubmit: (e) => e.preventDefault() },
        field("模型", m), field("每次最多花（美元）", b),
        h("div", { class: "buttons" }, action("保存", save, { type: "submit" }),
          !c.is_default && action("恢复默认", reset, { class: "link" })))
        : [h("p", { class: "hint" }, "这是你在终端里设置的程序，也要在终端里改（wishledger models external）。"),
          action("恢复默认", reset)],
      h("details", {}, h("summary", {}, "完整的命令"), verbatim(command.map(escape))));
  }
  await draw();
  return box;
}

const AGES = [[365, "一年前"], [180, "半年前"], [90, "三个月前"], [30, "一个月前"], [7, "一周前"], [0, "现在（全部）"]];

function exporting() {
  const contents = h("input", { type: "checkbox", name: "contents" });
  const progress = h("p", { class: "hint", role: "status" });
  const save = async () => {
    const name = `wishledger-历史-${new Date().toISOString().slice(0, 10)}.jsonl`;
    // 手机上先选好文件，读一段写一段
    const file = onPhone() ? await create(name) : null;
    if (file === undefined) return fill(progress, "没有导出。");
    const parts = [];
    let [after, n] = [0, 0];
    try {
      for (;;) {
        // 带大块内容时一次少取一些
        const records = await run("records", { after, limit: contents.checked ? 20 : 500, contents: contents.checked });
        if (records.length === 0) break;
        const lines = records.map((r) => `${JSON.stringify(r)}\n`);
        if (file) await file.write(lines.join(""));
        else parts.push(...lines);
        after = records.at(-1).id;
        n += records.length;
        fill(progress, `已读取 ${n} 条…`);
      }
      await file?.end();
    } catch (e) {
      fill(progress);
      // 不留下半份
      await file?.drop();
      throw e;
    }
    if (!file) download(name, parts, "application/x-ndjson");
    fill(progress, `导出了 ${n} 条记录。文件里可能有隐私，注意保管。`);
  };

  return h("section", {}, h("h2", {}, "导出"),
    h("label", { class: "check" }, contents, "连同网页正文、命令输出等大块内容（文件会大很多）"),
    h("div", { class: "buttons" }, action("导出", save, {}, "正在读取…")), progress,
    h("p", { class: "hint" }, "存成一个文件，每行一条 JSON 记录。里面可能有隐私。"));
}

function removing() {
  const days = h("select", { name: "days" },
    AGES.map(([d, t]) => h("option", { value: d }, t)));
  const outcome = h("p", { role: "status" });
  const remove = async () => {
    const text = days.selectedOptions[0].textContent;
    const before = Date.now() - Number(days.value) * 86_400_000;
    const yes = await confirm({
      title: days.value === "0" ? "永久删除全部历史？" : `永久删除${text.replace(/前$/, "以前")}的历史？`,
      body: [h("p", {}, "删除之后："), h("ul", {},
        h("li", {}, "不能恢复，也不能再查到这段时间应用做过什么；"),
        h("li", {}, "那时做过的操作不能再撤销；"),
        h("li", {}, "那时的许愿和对话也一起删掉。")),
      h("p", {}, "已安装的应用、设置和规则不受影响，你的文件也不会动。")],
      check: "我知道这些历史找不回来了", ok: "永久删除", danger: true,
    });
    if (!yes) return;
    const r = await run("delete_history", { before });
    fill(outcome, `删除了 ${r.records} 条记录。`);
  };
  return [h("p", { class: "lead" }, "平时不需要：历史一直保留在本机。删了就查不到做过什么了，也不能恢复。"),
    h("form", { needs: "delete_history", onsubmit: (e) => e.preventDefault() }, field("删除多久以前的", days),
      h("div", { class: "buttons" }, action("删除…", remove, { class: "danger-outline" })), outcome)];
}
