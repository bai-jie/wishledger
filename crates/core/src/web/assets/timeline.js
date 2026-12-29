// 时间线：一次运行一行，展开看每个操作的依据、改动、输出，和撤销。

import { run } from "/api.js";
import {
  action, block, button, confirm, empty, exact, failure, field, fill, h, inlineOrBlock, list as ul, message, named, turns, u,
} from "/dom.js";
import { skipped } from "/apps.js";
import { deleteContents, ERASED } from "/contents.js";
import { fixing } from "/fix.js";
import { tile } from "/icons.js";
import { trying } from "/trial.js";
import { goneOptions } from "/uninstall.js";
import {
  asked, basis, capability, encoding, flags, money, notDone, operationStatus, status, tag, time,
} from "/words.js";

const kinds = { plan: "执行计划", undo: "撤销" };
/** 用户在应用的界面里点了什么；按钮上的字是应用写的。 */
const clicked = (e) => e.kind === "action" && (e.action ? ["你点了“", u(e.action), "”"] : "你在它的界面里的操作");
const MAX = 500;

export async function show(root, { query }) {
  let app = query.get("app") || null;
  let sort = false;
  let limit = 30;
  let seen;
  const begin = turns();
  const rows = h("div", {});
  const news = h("div", { role: "status" });

  const [apps, gone] = [await run("apps"), await run("uninstalled_apps")];
  const names = new Map(apps.map((a) => [a.app, a.name]));
  for (const a of apps) looks.set(a.app, a);
  if (app && app !== "agent" && !names.has(app) && !gone.some((a) => a.app === app)) names.set(app, app);
  const filter = h("select", { name: "app", onchange: () => { app = filter.value || null; limit = 30; refresh(); } },
    h("option", { value: "" }, "全部应用"),
    [...names].map(([id, name]) => h("option", { value: id, selected: id === app }, name === id ? id : `${name}（${id}）`)),
    goneOptions(gone),
    h("option", { value: "agent" }, "agent 会话"));
  filter.value = app ?? "";
  const order = h("select", { name: "order", onchange: () => { sort = order.value === "attention"; refresh(); } },
    h("option", { value: "time" }, "新的在前"), h("option", { value: "attention" }, "要留意的在前"));

  /** 正在看一行的明细，或撤销的结果。 */
  const reading = () => rows.querySelector("[aria-expanded=true]");
  const hint = () => news.hasChildNodes() || fill(news, button("有新的记录，点这里刷新", () => refresh()));

  /** `auto`：不是用户要的，只是有了新的记录。 */
  async function refresh(auto = false) {
    const turn = begin(!auto);
    let entries;
    let problem;
    try {
      entries = await run("timeline", { app, limit, attention_first: sort });
    } catch (e) {
      problem = e;
    }
    if (turn.late()) return;
    const now = problem ? undefined : JSON.stringify([entries, limit]);
    if (now && now === seen) {
      turn.drawn();
      fill(news);
      return;
    }
    // 等的时候可能展开了一行
    if (!turn.must() && reading()) {
      hint();
      return;
    }
    turn.drawn();
    fill(news);
    seen = now;
    if (problem) {
      fill(rows, h("p", { class: "error-text" }, message(problem)));
      return;
    }
    const important = sort ? entries.filter((e) => e.flags.length > 0) : [];
    const rest = entries.slice(important.length);
    /** 按哪一天分开。 */
    const days = (items) => {
      const out = [];
      for (const e of items) {
        const title = dayOf(e.time);
        if (out.at(-1)?.[0] !== title) out.push([title, []]);
        out.at(-1)[1].push(e);
      }
      return out;
    };
    const group = (title, items) => items.length > 0 && [
      title && h("h2", {}, title), h("ul", { class: "rows timeline" }, items.map((e) => entryRow(e)))];
    fill(rows,
      entries.length === 0 && empty("还没有历史", h("p", {}, app ? "这个应用还没有运行过。" : "应用运行之后，做过的每件事都会记在这里。")),
      group("没做成、被拒绝或第一次出现的", important),
      sort ? group(important.length > 0 && "其他", rest) : days(rest).map(([title, items]) => group(title, items)),
      entries.length >= limit && (limit < MAX
        ? h("p", { class: "buttons" }, button("显示更早的", () => { limit = Math.min(MAX, limit * 3); refresh(); }))
        : h("p", { class: "hint" }, "更早的没有显示。可以在“我的 → 记录”里导出全部历史。")));
  }

  await refresh();
  const wanted = Number(query.get("run")) || null;
  const single = h("div", {});
  let found;
  if (wanted) {
    const row = rows.querySelector(`[data-run="${wanted}"]`);
    if (row) {
      row.querySelector("button").click();
      found = row;
    } else {
      const d = await run("run", { run: wanted }).catch(() => null);
      fill(single, h("h2", {}, `运行 ${wanted}`), d
        ? h("ul", { class: "rows timeline" }, entryRow(d.entry, d))
        : h("p", {}, "没有这次运行，可能历史已经删除。"));
    }
  }
  fill(root, h("h1", {}, "动态"),
    h("div", { class: "filters" }, field("应用", filter), field("顺序", order)), single, news, rows);
  return {
    title: "动态",
    focus: () => { found?.scrollIntoView({ block: "start" }); },
    // 正在看明细时不挪动页面，只提示有新的
    changed: () => (reading() ? hint() : refresh(true)),
  };
}

/** 应用的图标；只在画的时候查。 */
const looks = new Map();
const dayOf = (ms) => {
  const day = (t) => new Date(t).toDateString();
  const d = new Date(ms);
  if (day(ms) === day(Date.now())) return "今天";
  if (day(ms) === day(Date.now() - 86_400_000)) return "昨天";
  return `${d.getFullYear() === new Date().getFullYear() ? "" : `${d.getFullYear()} 年 `}${d.getMonth() + 1} 月 ${d.getDate()} 日`;
};

function entryRow(e, detail) {
  const id = `run-${e.run_id}`;
  const body = h("div", { class: "detail", id, hidden: true });
  const open = async () => {
    const show = body.hidden;
    body.hidden = !show;
    head.setAttribute("aria-expanded", String(show));
    if (!show || body.hasChildNodes()) return;
    fill(body, h("p", { class: "loading" }, "正在读取…"));
    try {
      fill(body, runDetail(detail ?? await run("run", { run: e.run_id }), renew, body, e.merged));
    } catch (err) {
      fill(body, h("p", { class: "error-text" }, message(err)));
    }
  };
  const inside = (e, says = !e.error && !e.input_error && e.app_says) => [
    tile(!e.uninstalled && looks.get(e.app_id) || { icon: e.kind === "agent" ? "terminal" : "blocks" }),
    h("span", { class: "entry" },
      h("span", { class: "entry-app" }, u(e.app_name, "name"), "，", time(e.time),
        e.requested_by && ["（应 ", u(e.requested_by), " 的请求）"]),
      h("span", { class: "entry-summary" }, clicked(e) && [h("b", {}, clicked(e)), "："], kinds[e.kind] && !e.summary.startsWith(kinds[e.kind]) && [h("b", {}, kinds[e.kind]), "："], u(e.summary),
        e.merged > 1 && `（这样的有 ${e.merged} 次${e.net_reads > 0 ? `，一共读取网页 ${e.net_reads} 次` : ""}）`),
      e.task && h("span", { class: "entry-more" }, "任务：", u(e.task.split("\n")[0].slice(0, 80))),
      e.input_error && h("span", { class: "entry-more" }, `${notDone(e)}，它说：`, u(e.input_error.slice(0, 200))),
      e.error && h("span", { class: "entry-more error-text" }, u(e.error.split("\n")[0].slice(0, 200))),
      says && says.trim() !== e.summary.trim() && h("span", { class: "entry-more" }, e.kind === "agent" ? "agent 说：" : "应用说：", u(says.split("\n")[0].slice(0, 100)))),
    h("span", { class: "entry-tags" }, e.flags.map((f) => tag(flags[f])),
      e.in_progress && tag(["进行中", "new"]),
      e.undone > 0 && tag([e.undoable > 0 ? `已撤销 ${e.undone}` : "已撤销", "off"]),
      e.erased && tag(["内容已删除", "off"]),
      e.uninstalled && tag(["应用已卸载", "off"])),
  ];
  const head = e.run_id
    ? h("button", { type: "button", class: "entry-head", "aria-expanded": "false", "aria-controls": id, onclick: open }, inside(e))
    : h("div", { class: "entry-head" }, inside(e));
  const renew = (entry) => {
    fill(head, inside(entry));
    if (undo) undo.hidden = entry.undoable === 0;
  };
  /** 先展开，看得到要撤销的是什么，再问要不要。 */
  const undo = e.run_id && button("撤销", async () => {
    if (body.hidden) await open();
    body.querySelector("[data-undo]")?.click();
  }, { class: "entry-undo", "aria-label": `撤销：${e.summary.slice(0, 40)}`, hidden: e.undoable === 0 });
  const row = h("li", { class: "entry-row", "data-run": e.run_id }, head, undo, body);
  if (detail) open();
  return row;
}

/** `renew`：撤销或删除内容之后更新这一行的标记。`merged`：这一行合并了几次运行。 */
function runDetail(d, renew, body, merged = 1) {
  const { entry: e, operations: ops } = d;
  const agent = e.kind === "agent";
  const result = h("div", {});
  const undo = (args, count) => async () => {
    const yes = await confirm({
      title: count > 1 ? `撤销这次运行的 ${count} 项操作？` : "撤销这项操作？",
      body: [h("p", {}, "会恢复成操作之前的样子。之后又被改过或移走的不会动，会列出来让你自己处理。"),
        h("p", {}, "已经发出的通知和网络请求收不回来。")],
      ok: "撤销",
    });
    if (!yes) return;
    const r = await run(args.request ? "undo_request" : "undo_run", args);
    const fresh = await run("run", { run: e.run_id });
    renew(fresh.entry);
    fill(body, undone(r, e), runDetail(fresh, renew, body));
  };
  const erase = (what, title, also) => async () => {
    if (!(await deleteContents(what, title, also))) return;
    const fresh = await run("run", { run: e.run_id });
    renew(fresh.entry);
    fill(body, runDetail(fresh, renew, body));
  };
  return h("div", {},
    result,
    e.erased && h("p", { class: "erased" }, `${ERASED}。发生过什么、结果和花费的记录还在。`),
    h("dl", { class: "facts" },
      fact("由什么引起", d.cause === "用户的命令" ? "你的操作" : e.kind === "action" ? [e.action && "在它的界面里，", clicked(e)] : u(d.cause)),
      e.task && fact("你交给它的任务", inlineOrBlock(e.task)),
      e.app_says && e.app_says.trim() !== e.summary.trim() && fact(agent ? "agent 说" : "应用说", inlineOrBlock(e.app_says)),
      e.input_error && fact(notDone(e), ["它说：", inlineOrBlock(e.input_error)]),
      e.error && fact("错误", failure(e.error))),
    fixing(d),
    e.undoable > 0 && h("div", { class: "buttons" },
      action(e.undoable > 1 ? `撤销全部 ${e.undoable} 项` : "撤销", undo({ run: e.run_id }, e.undoable), { "data-undo": true }, "正在撤销…")),
    ops.length === 0 ? h("p", { class: "hint" }, "没有发出任何请求。")
      : h("ol", { class: "operations" }, ops.map((o) => operation(o, e, undo, erase))),
    !agent && h("details", {}, h("summary", {}, "应用的编号和版本"), h("dl", { class: "facts" },
      fact("应用", named(e.app_name, e.app_id)), e.app_version && fact("版本", e.app_version))),
    d.logs && h("details", {}, h("summary", {}, agent ? "agent 说过的话" : "应用的日志"), block(d.logs, { max: 200 })),
    !e.erased && !e.in_progress && h("p", { class: "erase" }, action("删除这次运行的内容…",
      erase({ run: e.run_id }, "删除这次运行的内容？", merged > 1
        && `这一行是 ${merged} 次没有变化的运行，这里只删最近一次的；其余的在“我的 → 记录”里按应用和时间删。`),
      { class: "link" }, "正在看有哪些内容…")));
}

const fact = (name, value) => [h("dt", {}, name), h("dd", {}, value)];

function undone(r, e) {
  const still = h("p", {}, "应用还在启用中，下次运行可能又会这样做。",
    action("停用它", async () => {
      await run("disable", { app: e.app_id });
      fill(still, "应用停用了，不会再自己运行。");
    }, {}, "正在停用…"));
  return h("div", { class: "result", role: "status" },
    h("strong", {}, r.done.length > 0 ? `撤销了 ${r.done.length} 项` : "没有撤销成"),
    ul(r.done.map((x) => exact(x)), "plain"), skipped(r),
    r.removed_dirs.length > 0 && [h("p", {}, "顺便删掉了已经空了的文件夹："), ul(r.removed_dirs.map((x) => exact(x)), "plain")],
    r.enabled && still);
}

function operation(o, e, undo, erase) {
  const r = o.reply ?? {};
  const state = o.undone_by ? ["已撤销", "off"] : operationStatus[o.status];
  if (o.erased) {
    return h("li", {},
      h("div", { class: "operation-head" }, status(state), h("strong", {}, capability(o.capability)),
        o.app_id !== e.app_id && u(o.app_id, "id")),
      h("p", { class: "erased" }, ERASED),
      h("dl", { class: "facts" }, o.basis && fact("依据", basis(o.basis)),
        o.asked.map((a) => fact("询问", asked(a))), used(o), o.trials > 0 && fact("换模型试过", `${o.trials} 次`)));
  }
  // 顺利做完的，为什么允许收起来；没做成的要看得到
  const fine = o.status === "succeeded";
  const why = [o.basis && fact("依据", basis(o.basis)), o.asked.map((a) => fact("询问", asked(a))), o.reason && fact("它说的原因", u(o.reason))];
  const command = o.capability === "cmd.run" && typeof o.args?.command === "string" && o.args.command;
  return h("li", {},
    h("div", { class: "operation-head" }, status(state), h("strong", {}, capability(o.capability)),
      o.app_id !== e.app_id && u(o.app_id, "id")),
    o.contract && h("p", { class: "hint" }, o.contract.ours ? "wishledger 定的约定：" : "应用自己定的约定，它自己说是：",
      u(o.contract.title ?? "（内容已删除）"), o.contract.handled_by && ["，交给了 ", u(o.contract.handled_by)]),
    command ? block(command, { max: 40 }) : h("p", { class: "operation-summary" }, exact(o.summary)),
    o.error && h("div", { class: "error-text" }, inlineOrBlock(o.error)),
    h("dl", { class: "facts" },
      !fine && why, r.exit_code !== undefined && r.exit_code !== null && fact("退出码", String(r.exit_code)),
      r.stopped && fact("被中止", u(r.stopped)),
      ["fs.read", "fs.read_raw", "fs.read_image"].includes(o.capability) && read(r)),
    question(o),
    o.capability === "llm.ask" && o.status !== "in_progress" && trying(o),
    o.capability === "net.send" && submitted(o),
    changes(r),
    typeof r.diff === "string" && r.diff && h("details", { open: r.diff.length < 4000 }, h("summary", {}, "改动内容"), block(r.diff, { diff: true, max: 200 })),
    [["stdout", "标准输出"], ["stderr", "标准错误"]].map(([k, name]) => typeof r[k] === "string" && r[k]
      && h("details", { open: r[k].length < 1000 }, h("summary", {}, name), block(r[k], { max: 200 }))),
    r.truncated === true && h("p", { class: "hint" }, "输出太长，超过上限的部分没有保存。"),
    o.purged?.length > 0 && h("p", { class: "hint" }, "内容已按“我的 → 记录”里选的保留时间清理：", parts(o.purged), "。"),
    o.omitted?.length > 0 && h("p", { class: "hint" }, "太大，没有显示：", parts(o.omitted), "。导出的历史里有。"),
    o.undoable && e.undoable > 1 && action("只撤销这一项", undo({ request: o.request_id }, 1), { class: "link" }, "正在撤销…"),
    (fine || !e.in_progress) && h("details", {}, h("summary", {}, "细节"), fine && h("dl", { class: "facts" }, why),
      !e.in_progress && action("只删除这一项的内容…", erase({ request: o.request_id }, "删除这一项的内容？",
      [o.trials > 0 && "换模型试过的回答也一起删。", e.kind === "action"
        ? "你在界面里填的和点的是哪一项不会删，这次运行的日志、应用说的话和别的请求里可能也还有同样的内容；要一起删就删除整次运行的。"
        : "这次运行的日志、应用说的话和别的请求里可能还有同样的内容；要一起删就删除整次运行的。"]),
      { class: "link" }, "正在看有哪些内容…")));
}

const RESULTS = { sent: "提交了", already_sent: "以前提交过一样的，这次没有再提交", preview: "只预演，没有提交" };
/** 往网站提交：发出去的正文，和对方的回复。 */
function submitted(o) {
  const a = o.args ?? {};
  const r = o.reply;
  const body = a.text ?? (a.json === undefined ? a.form && Object.entries(a.form).map(([k, v]) => `${JSON.stringify(k)} = ${JSON.stringify(v)}`).join("\n") : JSON.stringify(a.json, null, 2));
  const text = (name, value) => typeof value === "string" && value
    && h("details", { open: value.length < 1000 }, h("summary", {}, name), block(value, { max: 200 }));
  return h("div", {},
    r && h("dl", { class: "facts" }, fact("结果", RESULTS[r.result] ?? "？"),
      r.result !== "preview" && fact("状态码", [String(r.status), r.status >= 400 && "，对方没有收下", r.location && ["，要转到 ", exact(r.location), "，没有跟着去"]])),
    text("提交的内容", body), text("对方的回复", r?.body),
    r?.incomplete && h("p", { class: "hint" }, "对方的回复没有收全。"));
}

const PARTS = {
  args: "请求的内容", reply: "回复", "reply.body": "网页正文", "reply.content": "文件内容", "reply.data": "文件内容", "reply.diff": "改动内容",
  "reply.stdout": "标准输出", "reply.stderr": "标准错误", "reply.text": "模型的回答", "args.instructions": "发给模型的要求",
};
const parts = (names) => u(names.map((n) => PARTS[n] ?? (n === "args.content" ? "发出去的内容" : n)).join("、"));

/** 读到的文件：内容不记，只有大小和校验和，文本还有编码，图片还有宽高。 */
const read = (r) => [r.original_width && fact("图片", `${r.original_width}×${r.original_height}，应用看到的是 ${r.width}×${r.height}`), r.encoding && fact("编码", encoding(r.encoding)), (r.content ?? r.data) && fact("内容", u(r.content ?? r.data))];

/** 用的模型、词元数和花费。 */
function used(o) {
  const r = o.capability === "llm.ask" && o.reply;
  return r && r.model && [fact("模型", [u(r.model), `，输入 ${r.input_tokens}、输出 ${r.output_tokens} 个词元`]),
    fact("花费", r.cost ? money(r.cost) : "不知道")];
}

/** 问模型：发出去的和它的回答。 */
function question(o) {
  if (o.capability !== "llm.ask") return null;
  const text = (name, value, open) => typeof value === "string" && value
    && h("details", { open }, h("summary", {}, name), block(value, { max: 200 }));
  const answer = o.reply?.text ?? (o.reply?.json ? JSON.stringify(o.reply.json, null, 2) : "");
  const images = Array.isArray(o.args?.images) ? o.args.images : [];
  return h("div", {}, h("dl", { class: "facts" }, used(o)),
    images.length > 0 && h("details", {}, h("summary", {}, `发给模型的图片：${images.length} 张`),
      h("p", { class: "hint" }, "历史里不存图片，只记大小和校验和，看得出是不是同一张。"), ul(images.map((x) => u(String(x))), "plain")),
    o.input_recorded
      ? [text("发给模型的要求", o.args?.instructions, false), text("发给模型的内容", o.args?.content, answer.length < 1000)]
      : o.input_recorded === false && h("p", { class: "hint" }, "没有记录发给模型的内容。", !o.uninstalled && ["要看的话，在",
        h("a", { href: `#/app/${encodeURIComponent(o.app_id)}` }, "应用页"), "打开“记录发给模型的完整内容”，之后的就会记。"]),
    text("模型的回答", answer, answer.length < 2000));
}

function changes(r) {
  const each = (key, f) => Array.isArray(r[key]) ? r[key].slice(0, 200).map(f) : [];
  const items = [
    ...each("changes", (c) => [{ created: "新建", deleted: "删除" }[c.change] ?? "修改", " ", exact(c.path ?? "?"),
      c.target && ["（符号链接 → ", u(c.target), "）"], c.mode && ["（权限 ", u(c.mode), "）"]]),
    ...each("blocked", (b) => [h("b", {}, "没有写回"), " ", exact(b.path ?? "?"), "：", u(b.reason ?? "?")]),
    ...each("skipped", (b) => typeof b === "object" && b && [h("b", {}, "没有恢复"), " ", exact(b.path ?? "?"), "：", u(b.reason ?? "?")]),
    ...each("not_undoable", (p) => [h("b", {}, "不能撤销"), " ", exact(p)]),
  ].filter(Boolean);
  const total = (r.changes_total ?? 0) + (r.blocked_total ?? 0) + (r.not_undoable_total ?? 0);
  return items.length > 0 && h("div", {}, ul(items, "plain"),
    total > items.length && h("p", { class: "hint" }, `共 ${total} 处，只列出一部分。`));
}
