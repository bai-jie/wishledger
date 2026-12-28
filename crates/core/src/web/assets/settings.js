// 设置：内容保留多久，导出和删除，外部命令。

import { ApiError, onPhone, run, shell } from "/api.js";
import { deleting, keeping } from "/contents.js";
import { action, confirm, escape, exact, field, fill, h, toast, u, verbatim } from "/dom.js";
import * as phone from "/phone.js";

export async function show(root) {
  const { uses, configs } = await run("models");
  const now = (key) => {
    const { config } = uses.find((x) => x.key === key);
    const c = configs.find((x) => x.id === config);
    return h("p", {}, c ? ["现在没有用到：用的是模型配置 ", u(c.title, "name"), "。"] : "现在用的就是它。");
  };
  fill(root, h("h1", {}, "设置"), await phone.section(), await history(),
    // 手机上没有别的程序可以执行
    !onPhone() && h("section", {}, h("h2", {}, "外部命令"),
      h("p", { class: "lead" }, "许愿和“先问模型”的规则没有用模型配置时，才在本机执行这个程序，默认是你自己登录过的 claude，内容会发到云端。用哪个模型在",
        h("a", { href: "#/resources" }, "模型"), "页里选。"),
      await llm("wish", "许愿时用的", now), await llm("approval", "帮你审批时用的", now)));
  return { title: "设置" };
}

async function llm(use, title, now) {
  const box = h("div", { class: "llm-command" });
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
      next[model] = m.value.trim();
      next[budget] = b.value.trim();
      await run("set_llm_config", { use, config: { command: next } });
      toast("保存了");
      await draw();
    };
    const reset = async () => {
      await run("set_llm_config", { use, config: null });
      toast("恢复成默认的了");
      await draw();
    };
    fill(box, h("h3", {}, title), now(use),
      h("p", {}, "程序：", exact(command[0]), c.is_default ? "（默认）" : "（改过）"),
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

async function history() {
  const contents = h("input", { type: "checkbox", name: "contents" });
  const progress = h("p", { class: "hint", role: "status" });
  const save = async () => {
    const name = `wishledger-历史-${new Date().toISOString().slice(0, 10)}.jsonl`;
    const direct = onPhone();
    // 手机上先选好文件，读一段写一段
    if (direct && !(await shell("save", { name })).saved) return fill(progress, "没有导出。");
    const saved = async (what, args) => {
      if (!(await shell(what, args)).saved) throw new ApiError("internal", "写不进你选的文件，没有导出");
    };
    const parts = [];
    let [after, n] = [0, 0];
    try {
      for (;;) {
        // 带大块内容时一次少取一些
        const records = await run("records", { after, limit: contents.checked ? 20 : 500, contents: contents.checked });
        if (records.length === 0) break;
        const lines = records.map((r) => `${JSON.stringify(r)}\n`);
        if (direct) await saved("write", { text: lines.join("") });
        else parts.push(...lines);
        after = records.at(-1).id;
        n += records.length;
        fill(progress, `已读取 ${n} 条…`);
      }
      if (direct) await saved("end", { ok: true });
    } catch (e) {
      fill(progress);
      // 不留下半份
      if (direct) await shell("end", { ok: false }).catch(() => {});
      throw e;
    }
    if (!direct) {
      const url = URL.createObjectURL(new Blob(parts, { type: "application/x-ndjson" }));
      h("a", { href: url, download: name }).click();
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    }
    fill(progress, `导出了 ${n} 条记录。文件里可能有隐私，注意保管。`);
  };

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
  return h("section", {}, h("h2", {}, "历史和内容"),
    h("h3", {}, "内容保留多久"), await keeping(),
    h("h3", {}, "导出"), h("p", {}, "存成一个文件，每行一条 JSON 记录。"),
    h("label", { class: "check" }, contents, "连同网页正文、命令输出等大块内容（文件会大很多）"),
    h("div", { class: "buttons" }, action("导出", save, {}, "正在读取…")), progress,
    h("h3", {}, "删除内容，留下记录"),
    h("p", {}, "删掉参数、回复、日志、说过的话等，仍然知道什么时候、哪个应用做了哪种事、花了多少。只想删一次的，在时间线或许愿里展开它。"),
    await deleting(AGES),
    h("h3", {}, "连记录一起删除"), h("p", {}, "平时不需要：历史一直保留在本机。删了就查不到做过什么了。"),
    field("删除多久以前的", days),
    h("div", { class: "buttons" }, action("删除…", remove, { class: "danger-outline" })), outcome);
}
