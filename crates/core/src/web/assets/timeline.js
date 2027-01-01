// 时间线：一次运行一行。手机上点一行进它自己的一页，宽屏在下面展开；层次怎么分见 docs/design/interaction.md。

import { run } from "/api.js";
import {
  action, block, button, confirm, empty, exact, failure, fill, h, inlineOrBlock, list as ul, message, named, toast, turns, u,
} from "/dom.js";
import { skipped, takenBack } from "/apps.js";
import { deleteContents, ERASED, unrecorded } from "/contents.js";
import { fromCosts } from "/costs.js";
import { fixing } from "/fix.js";
import { tile } from "/icons.js";
import { before } from "/moves.js";
import { small } from "/touch.js";
import { trying } from "/trial.js";
import { goneOptions } from "/uninstall.js";
import {
  asked, basis, capability, encoding, flags, money, notDone, onDevice, operationStatus, status, tag, time, undoLimits,
} from "/words.js";

const kinds = { plan: "执行计划", undo: "撤销" };
/** 用户在应用的界面里点了什么；按钮上的字是应用写的。 */
const clicked = (e) => e.kind === "action" && (e.action ? ["你点了“", u(e.action), "”"] : "你在它的界面里的操作");
const MAX = 500;
/** 应用说的话，标题里、一行里大约放得下几个字。 */
const SHORT = 40;
const ROW = 100;

export async function show(root, { query }) {
  if (query.get("run")) return one(root, Number(query.get("run")));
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
  const filter = h("select", { name: "app", "aria-label": "哪个应用", onchange: () => { app = filter.value || null; limit = 30; refresh(); } },
    h("option", { value: "" }, "全部应用"),
    [...names].map(([id, name]) => h("option", { value: id, selected: id === app }, name === id ? id : `${name}（${id}）`)),
    goneOptions(gone),
    h("option", { value: "agent" }, "agent 会话"));
  filter.value = app ?? "";
  const order = h("select", { name: "order", "aria-label": "顺序", onchange: () => { sort = order.value === "attention"; refresh(); } },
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
    await turn.free();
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
    const group = (title, items) => items.length > 0 && h("section", { class: "day" },
      title && h("h2", {}, title), h("ul", { class: "timeline" }, items.map((e) => entryRow(e, !sort))));
    fill(rows,
      entries.length === 0 && empty(app ? "还没有动态" : "这里会记下应用做过的每件事", h("p", {}, app ? "这个应用还没有运行过。" : "能撤销的，点一下就撤销。"),
        !app && h("a", { class: "button", href: "#/apps" }, "去看看应用")),
      group("没做成、被拒绝或第一次出现的", important),
      sort ? group(important.length > 0 && "其他", rest) : days(rest).map(([title, items]) => group(title, items)),
      entries.length >= limit && (limit < MAX
        ? h("p", { class: "buttons" }, button("显示更早的", () => { limit = Math.min(MAX, limit * 3); refresh(); }))
        : h("p", { class: "hint" }, "更早的没有显示。可以在“我的 → 记录”里导出全部历史。")));
  }

  let watch;
  /** 贴在顶上的日期才有底色，后面的字从下面过。放到页面上、内容变了时重新看。 */
  const sizes = new ResizeObserver(() => {
    watch?.disconnect();
    const heads = [...rows.querySelectorAll(".day > h2")];
    if (!heads[0]?.isConnected) return;
    const top = parseFloat(getComputedStyle(heads[0]).top) || 0;
    watch = new IntersectionObserver((seen) => seen.forEach((x) => x.target.toggleAttribute("data-stuck",
      x.intersectionRatio < 1 && x.boundingClientRect.top <= top + 1)), { rootMargin: `${-top - 1}px 0px 0px`, threshold: [0, 1] });
    heads.forEach((x) => watch.observe(x));
  });
  sizes.observe(rows);

  await refresh();
  fill(root, h("h1", {}, "动态"), h("div", { class: "filters" }, filter, order), news, rows);
  return {
    title: "动态",
    // 正在看明细时不挪动页面，只提示有新的；没有新的（如只改了设置）什么也不说
    changed: () => refresh(true),
    stop: () => { sizes.disconnect(); watch?.disconnect(); },
  };
}

/** 一次运行自己的一页。 */
async function one(root, id) {
  const costs = fromCosts();
  const from = before("#/timeline") ?? "#/timeline";
  const back = () => costs ?? h("a", { class: "back", href: from }, "动态");
  const top = h("header", { class: "run-top" });
  const body = h("div", {});
  let entry;
  async function draw() {
    for (const a of await run("apps")) looks.set(a.app, a);
    const d = await run("run", { run: id }).catch((e) => {
      if (e.code === "not_found") return null;
      throw e;
    });
    if (!d) {
      entry = undefined;
      return fill(root, back(), empty("没有这次运行", h("p", {}, "可能历史已经删除。")));
    }
    renew(d.entry);
    fill(body, runDetail(d, renew, body, 1, "h2"));
    fill(root, back(), top, body);
  }
  function renew(e) {
    entry = e;
    const { main, sub } = headline(e, true);
    // 应用和 agent 说的可能很长，标题只露开头，全文在下面
    const long = !clicked(e) && (e.task ?? e.app_says ?? "").length > SHORT;
    fill(top, picture(e), h("div", {}, h("h1", { class: long && "long" }, main), h("p", { class: "hint" },
      e.uninstalled || e.kind === "agent" ? u(e.app_name, "name") : h("a", { href: `#/app/${encodeURIComponent(e.app_id)}` }, u(e.app_name, "name")),
      "，", time(e.time), place(e), sub && ["，", sub]), h("div", { class: "entry-tags" }, tags(e))));
  }
  await draw();
  return { title: "动态", changed: () => entry?.in_progress && !body.querySelector("details[open]") && draw() };
}

/** 别的设备上做的，写明是哪一台。 */
const place = (e) => e.device && ["，", onDevice(e.device), "操作的"];
/** 应用的图标；只在画的时候查。 */
const looks = new Map();
export const dayOf = (ms) => {
  const day = (t) => new Date(t).toDateString();
  const d = new Date(ms);
  if (day(ms) === day(Date.now())) return "今天";
  if (day(ms) === day(Date.now() - 86_400_000)) return "昨天";
  return `${d.getFullYear() === new Date().getFullYear() ? "" : `${d.getFullYear()} 年 `}${d.getMonth() + 1} 月 ${d.getDate()} 日`;
};

const picture = (e) => tile(!e.uninstalled && looks.get(e.app_id) || { icon: e.kind === "agent" ? "terminal" : "blocks" });
const tags = (e) => [e.flags.map((f) => tag(flags[f])),
  e.in_progress && tag(["进行中", "new"]),
  e.undone > 0 && tag([e.undoable > 0 ? `已撤销 ${e.undone}` : e.lasting?.length > 0 ? "撤销了能撤的" : "已撤销", "off"]),
  e.erased && tag(["内容已删除", "off"]),
  e.uninstalled && tag(["应用已卸载", "off"])];

/**
 * 一次运行怎么说。`main`：用户认得的事，就是点了什么、应用说的结果；都没有才用系统记的。
 * `sub`：系统记的，没有放在 `main` 里时。应用和 agent 说的，前面都写明是它说的。`whole` 时不截短。
 */
function headline(e, whole) {
  const cut = (text, n) => u(text.split("\n")[0].slice(0, whole ? 300 : n));
  const says = !e.error && !e.input_error && e.app_says?.trim() && e.app_says.trim() !== e.summary.trim() && e.app_says;
  const merged = e.merged > 1 && `，这样的有 ${e.merged} 次${e.net_reads > 0 ? `，一共读取网页 ${e.net_reads} 次` : ""}`;
  const said = says && h("span", { class: "entry-more" }, e.kind === "agent" ? "agent 说：" : "应用说：", cut(says, 100));
  if (clicked(e)) return { main: clicked(e), says: said, sub: u(e.summary) };
  if (e.kind === "agent" && e.task) return { main: ["任务：", cut(e.task, 80)], says: said, sub: u(e.summary) };
  if (e.kind === "run" && says) return { main: [h("span", { class: "who" }, "应用说："), cut(says, 100)], sub: [u(e.summary), merged] };
  const kind = kinds[e.kind] && !e.summary.startsWith(kinds[e.kind]) && `${kinds[e.kind]}：`;
  const [, same, rest] = /^(没有变化)，(.+)$/.exec(e.summary) ?? [];
  return { main: [kind, same ? e.error ? "出错了" : same : u(e.summary)], says: said, sub: (rest || merged) && [rest && u(rest), rest ? merged : merged && merged.slice(1)] };
}

/** `today`：上面写着是哪一天，这里只写几点。 */
function entryRow(e, today) {
  const id = `run-${e.run_id}`;
  const body = h("div", { class: "detail", id, hidden: true });
  const when = (e) => {
    const t = time(e.time);
    if (today) t.textContent = t.textContent.split(" ").at(-1);
    return t;
  };
  const inside = (e) => {
    const { main, says, sub } = headline(e);
    return [picture(e), h("span", { class: "entry" },
      h("span", { class: "entry-summary" }, main), says,
      e.input_error && h("span", { class: "entry-more bad" }, `${notDone(e)}，它说：`, u(e.input_error.slice(0, 200))),
      e.error && h("span", { class: "entry-more bad" }, u(e.error.split("\n")[0].slice(0, 200))),
      h("span", { class: "entry-app" }, u(e.app_name, "name"), "，", when(e), e.requested_by && ["（应 ", u(e.requested_by), " 的请求）"], place(e), sub && ["，", sub]),
      undoLimits(e) && h("span", { class: "entry-more" }, undoLimits(e))),
    h("span", { class: "entry-tags" }, tags(e))];
  };
  const open = async () => {
    const show = body.hidden;
    body.hidden = !show;
    row.toggleAttribute("data-open", show);
    head.setAttribute("aria-expanded", String(show));
    // 展开以后里面有，“撤销”只留一个
    undo.hidden = show || now.undoable === 0;
    if (!show || body.hasChildNodes()) return;
    fill(body, h("p", { class: "loading" }, "正在读取…"));
    try {
      fill(body, runDetail(await run("run", { run: e.run_id }), renew, body, e.merged, "h3"));
    } catch (err) {
      fill(body, h("p", { class: "error-text" }, message(err)));
    }
  };
  let now = e;
  const head = !e.run_id ? h("div", { class: "entry-head" }, inside(e))
    : small() ? h("a", { class: "entry-head", href: `#/timeline?run=${e.run_id}` }, inside(e))
      : h("button", { type: "button", class: "entry-head", "aria-expanded": "false", "aria-controls": id, onclick: open }, inside(e));
  const renew = (entry) => {
    now = entry;
    fill(head, inside(entry));
    undo.hidden = !body.hidden || entry.undoable === 0;
  };
  const undo = h("span", { class: "entry-undo", hidden: !e.run_id || e.undoable === 0 }, action("撤销", async () => {
    const d = await run("run", { run: e.run_id });
    const did = await undoing(d, { run: e.run_id });
    if (!did) return;
    renew(did.fresh.entry);
    // 顺利的说一声就够了；有没恢复的，或它还会自己再做的，要停下来说
    const { r } = did;
    if (r.done.length > 0 && r.skipped.length === 0 && (!r.enabled || e.kind === "action")) toast([`撤销了 ${r.done.length} 项`, undoLimits(now)].filter(Boolean).join("，"));
    else await confirm({ title: undid(r), body: undone(r, now, d.operations), ok: "知道了", told: true });
  }, { "aria-label": `撤销：${e.summary.slice(0, 40)}` }, "正在撤销…"));
  const row = h("li", { class: "entry-row", "data-run": e.run_id }, head, undo, body);
  return row;
}

/** 列出几项，多的只说还有几项。 */
const FEW = 5;
const few = (all) => [ul(all.slice(0, FEW).map((o) => exact(o.summary)), "plain dots"), all.length > FEW && h("p", {}, `还有 ${all.length - FEW} 项。`)];

/** 先说清会撤销什么，同意了才做。返回结果，和撤销以后的这次运行。 */
async function undoing(d, args) {
  const all = d.operations.filter((o) => o.undoable && (!args.request || o.request_id === args.request));
  const lost = d.operations.filter((o) => o.lasting);
  const reads = d.operations.some((o) => o.capability === "net.get" && o.status === "succeeded");
  const yes = await confirm({
    title: all.length > 1 ? `撤销这次运行的 ${all.length} 项操作？` : "撤销这项操作？",
    body: [few(all),
      h("p", {}, "会恢复成操作之前的样子。之后又被改过或移走的不会动，会列出来让你自己处理。"),
      lost.length > 0 && h("div", { class: "risk" }, h("strong", {}, `${d.entry.lasting.join("、")}收不回，撤销后还在：`), few(lost)),
      reads && h("p", {}, "读网页时发出的请求也收不回。")],
    ok: "撤销",
  });
  if (!yes) return null;
  const r = await run(args.request ? "undo_request" : "undo_run", args);
  return { r, fresh: await run("run", { run: d.entry.run_id }) };
}

/**
 * 一次运行的内容：没做成的原因和能做的事，做了什么（一步一行），最下面是平时不看的。
 * `renew`：撤销或删除内容之后更新标题那里；`merged`：这一行合并了几次运行；`heading`：小标题是第几级。
 */
function runDetail(d, renew, body, merged, heading) {
  const { entry: e, operations: ops } = d;
  const agent = e.kind === "agent";
  const redraw = (fresh, ...first) => {
    renew(fresh.entry);
    fill(body, first, runDetail(fresh, renew, body, merged, heading));
  };
  const undo = (args) => async () => {
    const did = await undoing(d, args);
    if (did) redraw(did.fresh, undone(did.r, did.fresh.entry, ops, Number(heading.slice(1))));
  };
  const erase = (what, title, also) => async () => {
    if (await deleteContents(what, title, also)) redraw(await run("run", { run: e.run_id }));
  };
  const says = e.app_says && e.app_says.trim() !== e.summary.trim();
  // 标题里放不下的，在这里给全文；自己的一页标题更大，放得更少
  const whole = (text) => text.includes("\n") || text.length > (heading === "h2" ? SHORT : ROW);
  return h("div", { class: "run" },
    e.erased && h("p", { class: "erased" }, `${ERASED}。发生过什么、结果和花费的记录还在。`),
    (e.error || e.input_error) && h("div", { class: "trouble" },
      e.input_error && [h("strong", {}, `${notDone(e)}，它说：`), inlineOrBlock(e.input_error)],
      e.error && [h("strong", {}, "出错了"), failure(e.error)]),
    e.task && whole(e.task) && h("div", { class: "saying" }, h("small", {}, "你交给它的任务"), inlineOrBlock(e.task)),
    says && (agent || e.kind !== "run" || e.error || whole(e.app_says)) && h("div", { class: "saying" }, h("small", {}, agent ? "agent 说" : "应用说"), inlineOrBlock(e.app_says)),
    h("div", { class: "run-do" },
      e.undoable > 0 && action(e.undoable > 1 ? `撤销全部 ${e.undoable} 项` : "撤销", undo({ run: e.run_id }), {}, "正在撤销…"),
      fixing(d), undoLimits(e) && h("p", { class: "hint" }, undoLimits(e), "。")),
    h("section", {}, h(heading, {}, "做了什么"),
      ops.length === 0 ? h("p", { class: "hint" }, "没有发出任何请求。")
        : h("ol", { class: "operations" }, ops.map((o) => operation(o, e, undo, erase, ops.length === 1)))),
    h("details", { class: "run-more" }, h("summary", {}, "记录和编号"),
      h("dl", { class: "facts" },
        fact("由什么引起", [d.cause === "用户的命令" ? "你的操作" : e.kind === "action" ? [e.action && "在它的界面里，", clicked(e)] : u(d.cause), place(e)]),
        fact("第几次运行", String(e.run_id)),
        !agent && fact("应用", named(e.app_name, e.app_id)), !agent && e.app_version && fact("版本", e.app_version)),
      d.logs && [h("p", { class: "label" }, agent ? "agent 说过的话" : "应用的日志"), block(d.logs, { max: 200 })],
      !e.erased && !e.in_progress && h("p", { class: "erase" }, action("删除这次运行的内容…",
        erase({ run: e.run_id }, "删除这次运行的内容？", merged > 1
          && `这一行是 ${merged} 次没有变化的运行，这里只删最近一次的；其余的在“我的 → 记录”里按应用和时间删。`),
        { class: "link bad", needs: "delete_contents" }, "正在看有哪些内容…"))));
}

const fact = (name, value) => [h("dt", {}, name), h("dd", {}, value)];

const undid = (r) => (r.done.length > 0 ? `撤销了 ${r.done.length} 项` : "没有撤销成");

/** `level`：标题是第几级；放在对话框里的不写，对话框自己有。 */
function undone(r, e, ops, level) {
  const still = h("p", {}, "应用还在启用中，下次运行可能又会这样做。",
    action("停用它", async () => {
      await run("disable", { app: e.app_id });
      fill(still, "应用停用了，不会再自己运行。");
    }, { needs: "disable" }, "正在停用…"));
  return h("div", { class: "result", role: "status" },
    level && h(`h${level}`, {}, undid(r)), takenBack(r.done, ops, `h${(level ?? 2) + 1}`), skipped(r),
    r.removed_dirs.length > 0 && h("p", {}, "顺便删掉了已经空了的文件夹：", r.removed_dirs.map((x, i) => [i > 0 && "、", exact(x)])),
    r.done.length > 0 && undoLimits(e) && h("p", {}, undoLimits(e), "。"),
    r.enabled && still);
}

/** 一步：一行说做了什么，点开看细节。没做成的、只有一步的，一开始就开着。 */
function operation(o, e, undo, erase, only) {
  const r = o.reply ?? {};
  const fine = o.status === "succeeded";
  // 应用先看看文件夹在不在，常常接着就新建它
  const absent = o.capability === "fs.list" && o.code === "not_found";
  const state = o.undone_by ? ["已撤销", "off"] : absent ? ["没有这个文件夹", "off"] : operationStatus[o.status];
  const command = !o.erased && o.capability === "cmd.run" && typeof o.args?.command === "string" && o.args.command;
  const step = (...more) => h("li", {}, h("details", { class: "step", open: only || !(absent || ["succeeded", "in_progress"].includes(o.status)) },
    h("summary", {}, h("span", { class: "step-main" }, o.erased ? ERASED : exact(command ? command.split("\n")[0].slice(0, 120) : o.summary)),
      h("span", { class: "step-kind" }, capability(o.capability), r.not_drawn && "，没画全", o.app_id !== e.app_id && ["，", u(o.app_id, "id")]),
      (!fine || o.undone_by) && status(state)),
    h("div", { class: "step-more" }, more)));
  const why = [o.basis && fact("依据", basis(o.basis)), o.asked.map((a) => fact("询问", asked(a, o.answered_on)))];
  if (o.erased) return step(h("dl", { class: "facts" }, why, used(o), o.trials > 0 && fact("换模型试过", `${o.trials} 次`)));
  return step(
    o.error && !absent && h("div", { class: "error-text" }, inlineOrBlock(o.error)),
    o.contract && h("p", { class: "hint" }, o.contract.ours ? "wishledger 定的约定：" : "应用自己定的约定，它自己说是：",
      u(o.contract.title ?? "（内容已删除）"), o.contract.handled_by && ["，交给了 ", u(o.contract.handled_by)]),
    command && block(command, { max: 40 }),
    question(o),
    o.capability === "llm.ask" && o.status !== "in_progress" && trying(o),
    o.capability === "net.send" && submitted(o),
    changes(r),
    typeof r.diff === "string" && r.diff && part("改动内容", block(r.diff, { diff: true, max: 200 })),
    [["stdout", "标准输出"], ["stderr", "标准错误"]].map(([k, name]) => typeof r[k] === "string" && r[k] && part(name, block(r[k], { max: 200 }))),
    r.truncated === true && o.capability !== "mail.read" && h("p", { class: "hint" }, "输出太长，超过上限的部分没有保存。"),
    o.capability === "mail.list" && r.mails?.length > 0 && h("details", {}, h("summary", {}, `列出的 ${r.mails.length} 封`),
      ul(r.mails.map((m) => [u(sender(m.from)), "：", u(m.subject || "（没有主题）")]), "plain dots")),
    o.purged?.length > 0 && h("p", { class: "hint" }, "内容已按“我的 → 记录”里选的保留时间清理：", parts(o.purged), "。"),
    o.omitted?.length > 0 && h("p", { class: "hint" }, "太大，没有显示：", parts(o.omitted), "。导出的历史里有。"),
    h("dl", { class: "facts" }, r.exit_code !== undefined && r.exit_code !== null && fact("退出码", String(r.exit_code)),
      r.stopped && fact("被中止", u(r.stopped)),
      ["fs.read", "fs.read_raw", "fs.read_image"].includes(o.capability) && read(r),
      o.capability.startsWith("mail.") && mailed(r),
      why, o.reason && fact("它说的原因", u(o.reason))),
    h("div", { class: "buttons" },
      o.undoable && e.undoable > 1 && action("只撤销这一项", undo({ request: o.request_id }), { class: "link" }, "正在撤销…"),
      !e.in_progress && action("只删除这一项的内容…", erase({ request: o.request_id }, "删除这一项的内容？",
        [o.trials > 0 && "换模型试过的回答也一起删。", e.kind === "action"
          ? "你在界面里填的和点的是哪一项不会删，这次运行的日志、应用说的话和别的请求里可能也还有同样的内容；要一起删就删除整次运行的。"
          : "这次运行的日志、应用说的话和别的请求里可能还有同样的内容；要一起删就删除整次运行的。"]),
      { class: "link bad", needs: "delete_contents" }, "正在看有哪些内容…")));
}
/** 点开以后不再套着折起来的，长的由 `block` 自己截。 */
const part = (name, ...what) => h("div", { class: "part" }, h("p", { class: "label" }, name), what);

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
  args: "请求的内容", reply: "回复", "reply.body": "网页正文", "reply.content": "文件内容", "reply.data": "文件内容", "reply.diff": "改动内容", "reply.mails": "列出的邮件",
  "reply.stdout": "标准输出", "reply.stderr": "标准错误", "reply.text": "模型的回答", "args.instructions": "发给模型的要求",
};
const parts = (names) => u(names.map((n) => PARTS[n] ?? (n === "args.content" ? "发出去的内容" : n)).join("、"));

/** 读到的文件：内容不记，只有大小和校验和，文本还有编码，图片还有宽高。 */
const read = (r) => [r.original_width && fact("图片", `${r.original_width}×${r.original_height}，应用看到的是 ${r.width}×${r.height}`), r.not_drawn && fact("没画全", u(r.not_drawn)), r.encoding && fact("编码", encoding(r.encoding)), (r.content ?? r.data) && fact("内容", u(r.content ?? r.data))];

const sender = (p) => (p.name ? `${p.name}（${p.address}）` : p.address || "（没有写是谁）");
/** 读到的邮件：谁来的、主题、附件的名字；正文和附件的内容不记，只有校验和。 */
const mailed = (r) => [r.from && fact("发件人", u(sender(r.from))), typeof r.subject === "string" && fact("主题", u(r.subject || "（没有主题）")),
  typeof r.name === "string" && fact("附件", u(r.name || "（没有名字）")), (r.text ?? r.data) && fact("内容", u(r.text ?? r.data)),
  r.hidden > 0 && fact("没有给它看的", `${r.hidden} 封，像验证码、重置密码或登录提醒`)];

/** 用的模型、词元数和花费。 */
function used(o) {
  const r = o.capability === "llm.ask" && o.reply;
  return r && r.model && [fact("模型", [u(r.model), `，输入 ${r.input_tokens}、输出 ${r.output_tokens} 个词元`]),
    fact("花费", r.cost ? money(r.cost) : "不知道")];
}

/** 问模型：发出去的和它的回答。 */
function question(o) {
  if (o.capability !== "llm.ask") return null;
  const text = (name, value) => typeof value === "string" && value && part(name, block(value, { max: 60 }));
  const answer = o.reply?.text ?? (o.reply?.json ? JSON.stringify(o.reply.json, null, 2) : "");
  const images = Array.isArray(o.args?.images) ? o.args.images : [];
  return [text(o.reply?.stopped ? "模型的回答，你点了停止，只有写出的部分" : "模型的回答", answer),
    o.input_recorded
      ? [text("发给模型的要求", o.args?.instructions), text("发给模型的内容", o.args?.content),
        Array.isArray(o.args?.messages) && part(`发给模型的对话：${o.args.messages.length} 条，全部由应用给出`,
          o.args.messages.map((m) => [h("p", { class: "hint" }, m.role === "user" ? "用户说" : "模型说"), block(String(m.text), { max: 20 })]))]
      : o.input_recorded === false && (o.records_input === undefined ? h("p", { class: "hint" }, "没有记录发给模型的内容。")
        : unrecorded(o.app_id, ["“", u(looks.get(o.app_id)?.name ?? o.app_id, "name"), "”"], o.records_input)),
    images.length > 0 && part(`发给模型的图片：${images.length} 张`,
      h("p", { class: "hint" }, "历史里不存图片，只记大小和校验和，看得出是不是同一张。"), ul(images.map((x) => u(String(x))), "plain")),
    h("dl", { class: "facts" }, used(o))];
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
