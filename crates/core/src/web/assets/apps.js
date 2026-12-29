// 我的应用：列表，和一个应用的详情（启用的各个步骤、权限、设置、版本、源码）。

import { ApiError, installSample, run } from "/api.js";
import {
  action, block, button, chooseFolder, confirm, empty, exact, failure, field, fill, h, list as ul, message, named, refill, thenGo,
  toast, turns, u,
} from "/dom.js";
import { recordInput } from "/contents.js";
import { cannotDraw, failedRun, lastFailure } from "/fix.js";
import { IN_RECORDS, arrival, importing } from "/saved.js";
import { leaving, missing } from "/uninstall.js";
import { ARM_MS } from "/approvals.js";
import { storing } from "/secret.js";
import { abilities } from "/permissions.js";
import { still } from "/view.js";
import { appStatus, appTitle, nextStep, status, tag, time } from "/words.js";

export const explain = (app) => `#/explain/${encodeURIComponent(app)}`;
const link = (app) => `#/app/${encodeURIComponent(app)}`;
const opening = (app) => `#/open/${encodeURIComponent(app)}`;

export async function list(root, { shared, reload }) {
  let seen;
  const begin = turns();
  // 选好的文件，重画之后还在
  const file = importing();
  async function draw() {
    const turn = begin();
    const [apps, problems] = [await run("apps"), await run("problems")];
    const now = JSON.stringify([apps, problems]);
    if (now === seen || turn.late()) return;
    const notice = apps.length === 0 && await run("wish_notice");
    if (turn.late() || root.querySelector("button:disabled")) return;
    seen = now;
    const samples = shared.samples.filter((s) => !apps.some((a) => a.app === s.id));
    fill(root, h("h1", {}, "我的应用"),
      problems.length > 0 && h("section", { class: "attention", "aria-labelledby": "problems" },
        h("h2", { id: "problems" }, "需要留意"),
        ul(problems.map((p) => [
          // 核对不出的那次运行，应用可能已经卸载
          h("a", { href: apps.some((a) => a.app === p.app) ? link(p.app) : `#/timeline?run=${p.run_id}` }, u(p.app)), "：", u(p.text), " ",
          lastFailure(p.failure, p.run_id, p.app),
        ]))),
      notice && (notice.no_model
        ? empty("还没有应用",
          h("p", {}, "用一句话说出你想要什么，模型就把它写成应用。先添加一个模型：要一个模型服务的接口地址和密钥。"),
          h("p", {}, "没有的话，也可以先装下面的样例看看怎么用。"),
          h("a", { class: "button primary", href: "#/resources" }, "添加模型"))
        : empty("还没有应用",
          h("p", {}, "用一句话说出你想要什么，让模型写出来；或者先装一个样例看看怎么用。"),
          h("a", { class: "button primary", href: "#/wish" }, "去许愿"))),
      apps.length > 0 && h("ul", { class: "rows apps" }, apps.map((a) => h("li", {}, row(a)))),
      samples.length > 0 && h("section", { class: "samples", "aria-labelledby": "samples" },
        h("h2", { id: "samples" }, "样例"),
        h("p", { class: "hint" }, "安装后不会马上运行：先给你看权限和它打算做什么，你同意才启用。"),
        h("ul", { class: "rows" }, samples.map((s) => h("li", {}, h("div", { class: "app-row" },
          h("div", { class: "app-main" }, h("strong", {}, s.name), h("p", {}, s.description)),
          action("安装", () => thenGo(() => installSample(s.id), () => link(s.id)), { "aria-label": `安装${s.name}` }, "正在检查代码、跑例子，要几秒…")))))), file);
  }
  const row = (a) => h("div", { class: "app-row" },
    h("div", { class: "app-main" },
      h("a", { class: "app-name", href: link(a.app) }, named(a.name, a.app)),
      a.description && h("p", {}, u(a.description)),
      h("p", { class: "meta" }, status(appStatus[a.status]), when(a),
        a.from_file && tag(["从应用文件装的", "plain"]),
        a.failures > 0 && h("span", { class: "error-text" }, `连续失败 ${a.failures} 次`))),
    a.next_step
      ? h("a", { class: "button primary", href: link(a.app) },
        a.active ? "新版本：" : "继续：", nextStep[a.next_step])
      : a.ui && a.active
        ? h("a", { class: "button primary", href: opening(a.app), "aria-label": `打开${a.name}` }, "打开")
      : a.status === "enabled"
        ? action("运行一次", () => trigger(a.app), { "aria-label": `运行一次${a.name}` }, waiting())
        : h("a", { class: "button", href: link(a.app) }, "查看"));
  await draw();
  return { changed: draw, title: "我的应用", reload };
}

const when = (a) => h("span", {},
  a.triggers.length ? a.triggers.map((t) => t.replace(/（.*）$/, "")).join("、") : a.ui ? "打开就能用" : "没有定时",
  a.next_run ? ["，下次 ", time(a.next_run)] : null);

const waiting = () => h("span", {}, "正在运行…如果停住了，看看",
  h("a", { href: "#/approvals" }, "有没有等你批准的请求"));

const trigger = (app) => thenGo(() => run("trigger", { app }),
  (d) => `#/timeline?app=${encodeURIComponent(app)}&run=${d.entry.run_id}`);

/** 刚预演出的计划和执行结果；只在这个页面里留着，刷新后重新预演。 */
const plans = new Map();
/** 预演时画出的界面；画不出来时是原因 */
const views = new Map();
const results = new Map();
/** 看的时候版本、设置或权限变了，没有启用：重画后说明原因 */
const outdated = new Map();
export const forget = (app) => [plans, views, results, outdated].forEach((m) => m.delete(app));

export async function one(root, { id }) {
  let seen;
  const begin = turns();
  async function draw(force) {
    // 正在填设置或等结果时不重画
    const busy = () => root.querySelector("button:disabled:not([data-arming]), form[data-changed], section.settings :is(input, select):focus");
    const find = async () => (await run("apps")).find((a) => a.app === id);
    const gone = () => {
      seen = undefined;
      forget(id);
      return missing(root, id);
    };
    // 但应用在别处卸载了还是要说
    if (force !== true && busy()) return (await find()) ? undefined : gone();
    const turn = begin(force === true);
    const info = await find();
    if (turn.late()) return;
    if (!info) return gone();
    const data = await run("app_data", { app: id });
    info.saved = data.items > 0;
    info.arrival = () => arrival(info, data);
    const review = await run("permissions", { app: id });
    // 正等用户同意时不换掉他在看的；变了，同意时会说
    const now = JSON.stringify([info, data, info.pending ? null : review]);
    if (!turn.must() && now === seen) return;
    const [settings, versions, secrets, models] = [
      await run("settings", { app: id }),
      await run("versions", { app: id }),
      await run("secrets"),
      await run("models"),
    ];
    const look = info.next_step === "agree_and_enable" && await drawn(id);
    // 取数据、画界面时可能又取了一次，或开始填了
    if (turn.late() || !turn.must() && busy()) return;
    turn.drawn();
    seen = now;
    // 设置里能选的密钥
    for (const s of settings) {
      if (s.spec.type === "secret") s.choices = secrets.filter((x) => x.send_to === s.spec.send_to);
    }
    const redraw = () => draw(true);
    const ready = info.status !== "not_enabled_yet";
    const lost = refill(root,
      h("a", { class: "back", href: "#/apps" }, "我的应用"),
      h("header", { class: "app-head" },
        h("h1", {}, appTitle(info.name, info.app)),
        info.description && h("p", {}, u(info.description)),
        h("p", { class: "meta" }, status(appStatus[info.status]),
          info.active && `版本 ${info.active.version}`, ready && when(info))),
      ready && h("div", { class: "buttons" }, controls(info, redraw)),
      info.paused_reason && h("div", { class: "risk" }, h("strong", {}, "系统暂停了它："), u(info.paused_reason)),
      info.watch_problem && h("div", { class: "risk" }, h("strong", {}, "现在不会因新文件运行："), u(info.watch_problem)),
      info.failures > 0 && h("div", { class: "risk" },
        h("strong", {}, `连续失败 ${info.failures} 次。`), "最近一次：", failure(info.last_error ?? ""),
        h("div", {}, lastFailure(info.last_failure, info.last_failed_run, info.app))),
      results.has(id) && executed(results.get(id), info, redraw),
      info.next_step !== "add_model" && llmUses(info, models),
      info.pending ? (review.one_step ? together(info, review, settings, look, asks(info, models).length > 0, redraw)
        : steps(info, review, settings, redraw))
        : [plans.has(id) && plan(plans.get(id), info, redraw), abilities(review, info, redraw), settingsForm(info, settings, redraw, false, review.one_step)],
      versionList(info, versions, redraw),
      info.pending && h("p", {}, "看不懂代码？", h("a", { href: explain(id) }, "让模型用大白话解释它")),
      source(info),
      // 没有启用成，但数据已经放回了：也要看得到、清得掉
      (info.active || info.saved && data.exported_at == null) && leaving(info, data, () => forget(id), redraw));
    if (lost) toast("应用换了版本，没有保存的设置没有留下");
  }
  await draw(true);
  return { changed: () => draw(), title: "应用", stop: () => { results.delete(id); outdated.delete(id); } };
}

/**
 * 按设置行事的按钮。设置改了还没保存就先不做：做的不会是用户以为的那样，做完换了一步，填的也没了。
 * 停用、收紧权限这类要马上能做的不用它，重画时填的留着（`refill`）。
 */
const acting = (text, f, ...more) => action(text, () => {
  const form = document.querySelector("section.settings form[data-changed]");
  if (!form) return f();
  const folded = document.querySelector("details:not([open]) section.settings form[data-changed]");
  if (folded) HTMLElement.prototype.closest.call(folded, "details").open = true;
  throw new ApiError("invalid", "设置改了还没保存，请先保存，再做这一步");
}, ...more);

/** 应用用模型做的事。 */
const asks = (info, { uses }) => uses.filter((x) => x.app === info.app && x.key.includes("/"));

/** 应用用模型做什么，和现在各用哪套。 */
function llmUses(info, models) {
  const { configs } = models;
  const mine = asks(info, models);
  if (mine.length === 0) return null;
  if (configs.length === 0) {
    return h("div", { class: "risk" }, h("strong", {}, "它要用模型，但还没有设置"),
      h("p", {}, "先", h("a", { href: "#/resources" }, "添加一个模型"), "，不然它一问就会失败。"));
  }
  const name = (x) => u(configs.find((c) => c.id === x.config)?.title ?? "还没有模型", "name");
  return h("section", { "aria-labelledby": "llm-uses" }, h("h2", { id: "llm-uses" }, "用的模型"),
    ul(mine.map((x) => [u(x.title), "：", name(x), !x.chosen && h("span", { class: "hint" }, "（没有单独选）")]), "plain"),
    h("p", {}, h("a", { href: "#/resources" }, "换模型或参数")),
    recordInput(info.app, info.records_input,
      ["平时只记大小，不记内容。打开后，在", h("a", { href: `#/timeline?app=${encodeURIComponent(info.app)}` }, "时间线"),
        "里展开一次运行就能看到它发出去的全文，可能有隐私；会按", h("a", { href: "#/settings" }, "设置"), "里选的时间清理。密钥不会记。"]));
}

function controls(info, redraw) {
  const app = info.app;
  const on = info.status === "enabled";
  return [
    info.ui && info.active && h("a", { class: "button primary", href: opening(app) }, "打开"),
    on && info.triggers.length > 0 && acting("运行一次", () => trigger(app), { class: info.ui ? undefined : "primary" }, waiting()),
    on && info.triggers.length > 0 && !info.pending && acting("先看看会做什么", () => preview(app, redraw), {}, waiting()),
    on ? action("停用", async () => {
      const using = info.relied_on_by ?? [];
      if (using.length > 0 && !await confirm({
        title: `停用“${info.name}”？`,
        body: [h("p", {}, "这些应用正在用它，停用后它们的请求会失败，不会自动换成别的应用："), ul(using.map((x) => u(x)), "plain dots")],
        ok: "停用",
      })) return;
      await run("disable", { app });
      await redraw();
    }, { title: "马上中止正在进行的运行；已经做完的不会退回" })
      : acting("启用", async () => {
        await run("enable", { app });
        await redraw();
      }, { class: "primary" }),
    h("a", { class: "button", href: `#/wish?app=${encodeURIComponent(app)}` }, "修改它"),
    h("a", { class: "button", href: `#/timeline?app=${encodeURIComponent(app)}` }, "它做过什么"),
    h("a", { class: "button", href: explain(app) }, "解释它"),
  ];
}

/** 启用前画一次界面；画不出来时是原因，`its` 表示是应用的错。 */
const drawn = (app) => run("app_view", { app, preview: true })
  .catch((e) => ({ error: message(e), its: e.code === "cannot_draw" }));

async function preview(app, redraw) {
  results.delete(app);
  const p = await run("preview", { app });
  views.delete(app);
  if (p.ui && p.enables && !p.error) {
    views.set(app, await drawn(app));
  }
  plans.set(app, p);
  await redraw();
}

/** 待启用版本的各个步骤：设置 → 权限 → 预演 → 计划。只展开当前这一步。 */
function steps(info, review, settings, redraw) {
  const at = info.next_step;
  const names = { fill_settings: "设置", choose_provider: "由谁来做", confirm_permissions: "权限", preview: "预演", confirm_plan: "计划" };
  // 计划只在刚预演后看得到，刷新过页面就要重新预演
  const p = plans.get(info.app);
  const now = at === "confirm_plan" && !p ? "preview" : at;
  // 上面已经有“让模型修”，不再放一个差不多的
  const broken = !!p?.error || !!views.get(info.app)?.its;
  if (!settings.length) delete names.fill_settings;
  if (!review.needs?.length) delete names.choose_provider;
  const body = {
    fill_settings: () => fillSettings(info, review, settings, redraw),
    choose_provider: () => lacking(review, info, settings, redraw),
    confirm_permissions: () => [
      abilities(review, info, redraw),
      h("div", { class: "buttons" }, acting("同意这些权限", async () => {
        await run("confirm_permissions", { app: info.app, digest: review.digest });
        await redraw();
      }, { class: "primary" })),
      settings.length > 0 && h("details", {}, h("summary", {}, "先改设置"), settingsForm(info, settings, redraw)),
    ],
    preview: () => [
      h("p", {}, info.ui && "先看一眼它的界面，启用后才能点。", "预演只看它打算做什么：移动文件、发通知等都不会真的做。",
        review.permissions.some((x) => x.startsWith("net.get")) && "网页会真的去读。",
        review.permissions.some((x) => x.startsWith("llm.ask")) && "模型会真的去问，可能花一点钱。"),
      p?.error && at === "preview" && plan(p, info, redraw),
      h("div", { class: "buttons" }, acting(p ? "重新预演" : "开始预演",
        () => preview(info.app, redraw), { class: "primary" }, waiting())),
      h("details", { open: !!p?.error && settings.length > 0 }, h("summary", {}, "权限和设置"), abilities(review, info, redraw), settingsForm(info, settings, redraw)),
    ],
    confirm_plan: () => [
      plan(p, info, redraw),
      h("details", {}, h("summary", {}, "权限和设置"), abilities(review, info, redraw), settingsForm(info, settings, redraw)),
    ],
  }[now];
  return pending(info, names, now, body(), broken, redraw);
}

/** 要请求的能力还没有应用来做：解决了才能往下走。 */
const lacking = (review, info, settings, redraw) => [
  h("p", {}, "它要用别的应用来做一部分事，但还差一样。解决了才能启用。"),
  abilities(review, info, redraw),
  settings.length > 0 && h("details", {}, h("summary", {}, "先改设置"), settingsForm(info, settings, redraw)),
];

const fillSettings = (info, review, settings, redraw) => [
  // 不只是没填：选的文件夹换了位置等
  review.missing_settings.filter((x) => !settings.some((s) => x === `${s.key}（${s.spec.title}）`))
    .map((x) => h("p", { class: "error-text" }, u(x))),
  settingsForm(info, settings, redraw, true),
];

/** 只有界面的应用：设置 → 模型 → 权限和打开时的样子在一页里看，一步启用。 */
function together(info, review, settings, look, needsModel, redraw) {
  const { app, next_step: at } = info;
  const names = { fill_settings: "设置", choose_provider: "由谁来做", add_model: "模型", agree_and_enable: "看一眼并启用" };
  if (!settings.length) delete names.fill_settings;
  if (!needsModel) delete names.add_model;
  if (!review.needs?.length) delete names.choose_provider;
  const [picture, can] = look ? firstLook(app, look) : [];
  // 更新，而且权限没变
  const same = info.active && !review.needs_confirmation;
  const enable = async () => {
    try {
      results.set(app, await run("agree_and_enable", { app, seen: review.one_step }));
      outdated.delete(app);
    } catch (e) {
      if (e.code !== "stale") throw e;
      outdated.set(app, message(e));
    }
    await redraw();
    // 按钮在最下面，说明在上面
    document.querySelector("section.steps [role=alert]")?.scrollIntoView({ block: "center" });
  };
  const body = {
    fill_settings: () => fillSettings(info, review, settings, redraw),
    choose_provider: () => lacking(review, info, settings, redraw),
    add_model: () => [
      h("p", {}, "它要用模型，但还没有模型可用。添加好后回到这里，看过权限和界面再启用。"),
      h("div", { class: "buttons" }, h("a", { class: "button primary", href: "#/resources" }, "添加模型")),
      abilities(review, info, redraw),
    ],
    agree_and_enable: () => [
      outdated.has(app) && h("div", { class: "risk", role: "alert" }, u(outdated.get(app))),
      abilities(review, info, redraw),
      same && h("p", {}, "权限和正在用的版本一样。"),
      picture,
      can ? h("div", { class: "buttons" }, armed(acting(same ? "启用" : "同意并启用", enable, { class: "primary" }, waiting())))
        : look.its === false && h("div", { class: "buttons" }, action("再试一次", redraw)),
      settings.length > 0 && h("details", {}, h("summary", {}, "先改设置"), settingsForm(info, settings, redraw)),
    ],
  }[at];
  return pending(info, names, at, body(), look && !can && look.its !== false, redraw);
}

/** 出现后过一会儿才点得了，免得点到刚换出来的按钮。`data-arming`：不算在忙，页面照样可以重画。 */
function armed(e) {
  const b = e.querySelector("button");
  const wait = () => setTimeout(() => {
    if (!b.isConnected) return;
    if (document.hidden) {
      document.addEventListener("visibilitychange", wait, { once: true });
      return;
    }
    b.disabled = false;
    b.removeAttribute("data-arming");
  }, ARM_MS);
  b.disabled = true;
  b.setAttribute("data-arming", "");
  wait();
  return e;
}

/** 待启用的版本：走到哪一步、这一步的内容、放弃。`broken`：里面已经有“让模型修”，不再放一个差不多的。 */
function pending(info, names, now, body, broken, redraw) {
  const order = Object.keys(names);
  const done = order.indexOf(now);
  const discard = async () => {
    const seen = { app: info.app, version: info.pending.version };
    const yes = await confirm({
      title: "放弃待启用的版本？",
      body: [h("p", {}, info.active
        ? "正在用的版本不受影响。放弃的版本仍留在版本列表里。"
        : `它从没启用过，放弃就是卸载：代码、设置${info.saved ? "、它的数据" : ""}和只针对它的规则都会删掉，不能恢复；正在改它的许愿也会取消。`,
        info.active && document.querySelector("section.settings form[data-changed]") && "改了还没保存的设置也不会留下。"),
        !info.active && info.saved && h("p", {}, IN_RECORDS)],
      ok: "放弃", danger: !info.active,
    });
    if (!yes) return;
    forget(info.app);
    if (!info.active) return thenGo(() => run("discard_pending", seen), () => "#/apps");
    await run("discard_pending", seen);
    await redraw();
  };
  return h("section", { class: "steps", "aria-labelledby": "steps" },
    h("h2", { id: "steps" }, info.active ? `启用版本 ${info.pending.version}` : "启用它"),
    info.active && h("p", { class: "hint" },
      `在你启用之前，继续用版本 ${info.active.version} 和原来的设置。`),
    order.length > 1 && h("ol", { class: "stepper" }, order.map((s, i) => h("li", {
      class: i < done ? "done" : i === done ? "now" : undefined, "aria-current": i === done ? "step" : undefined,
    }, names[s]))),
    info.arrival(),
    body,
    h("p", { class: "discard" }, !broken && ["不是你想要的？", h("a", { href: `#/wish?app=${encodeURIComponent(info.app)}` }, "让模型接着改"), "，或 "],
      action("放弃这个版本", discard, { class: "link" })));
}

const checkbox = (label, control, hint) =>
  h("div", {}, h("label", { class: "check" }, control, h("span", {}, label)), hint && h("p", { class: "hint" }, hint));

function settingsForm(info, settings, redraw, required = false, oneStep) {
  if (settings.length === 0) return null;
  // 必填的在前
  const sorted = [...settings].sort((a, b) => Number(b.spec.required) - Number(a.spec.required));
  // 改回原样的不算改过
  const changed = () => (inputs.some(([, i]) => i.dirty()) ? form.setAttribute("data-changed", "") : form.removeAttribute("data-changed"));
  const inputs = sorted.map((s) => {
    if (s.spec.type === "secret") return [s, secretInput(s, changed)];
    if (s.spec.type === "switch") {
      const box = h("input", { type: "checkbox", name: s.key, checked: s.value === "on", onchange: changed });
      return [s, { node: box, value: () => (box.checked ? "on" : ""), dirty: () => box.checked !== (s.value === "on") }];
    }
    // 重新选过的，即使是同一个名字也要交：那里可能换了位置。没动过就不交，免得外接盘不在时别的设置也存不了
    let touched = false;
    const props = {
      value: s.value ?? "", name: s.key, autocomplete: "off", spellcheck: "false",
      "aria-required": s.spec.required ? "true" : undefined,
      inputmode: s.spec.type === "url" ? "url" : undefined,
      placeholder: { url: "https://…", folder: "~/…" }[s.spec.type],
      oninput: () => {
        touched = true;
        changed();
      },
    };
    const input = h("input", props);
    // 名称末尾可以有空格，不能去掉
    if (s.spec.type !== "folder") return [s, { node: input, value: () => input.value, dirty: () => input.value !== (s.value ?? "") }];
    const pick = button("选择…", async () => {
      const chosen = await chooseFolder(`选择：${s.spec.title}`, input.value.trimStart(), (folder) => run("folders", { folder }));
      if (chosen === null) return;
      input.value = chosen;
      touched = true;
      changed();
    }, { "aria-label": `选择${s.spec.title}` });
    return [s, { node: h("div", { class: "folder" }, input, pick), value: () => input.value.trimStart(), touched: () => touched, dirty: () => touched }];
  });
  const form = h("form", { onsubmit: (e) => e.preventDefault() },
    inputs.map(([s, input]) => (s.spec.type === "switch" ? checkbox : field)(
      [u(s.spec.title), s.spec.required && h("span", { class: "required" }, "（必填）")], input.node,
      [s.spec.description && u(s.spec.description),
        s.spec.type === "secret" && [" 只会发给 ", u(s.spec.send_to), "；应用看不到密钥本身。"],
        info.active && s.value !== s.active_value
          ? h("span", {}, " 正在用的是：", s.spec.type === "switch" ? (s.active_value ? "开着" : "关着") : s.active_value ? u(s.active_value) : "没填") : null])),
    h("div", { class: "buttons" }, action(required ? "保存，下一步" : "保存设置", async () => {
      const values = {};
      for (const [s, input] of inputs) {
        const value = await input.value();
        if (value !== (s.value ?? "") || input.touched?.()) values[s.key] = value;
      }
      await run("set_settings", { app: info.app, values });
      form.removeAttribute("data-changed");
      await redraw();
    }, required ? { class: "primary", type: "submit" } : { type: "submit" })));
  const { version } = info.pending ?? info.active;
  return h("section", { class: "settings", "data-keep": `settings ${info.app} ${version}` }, !required && h("h2", {}, "设置"),
    info.active && !info.pending && h("p", { class: "hint" }, oneStep ? "改了之后要再看一眼、启用才生效。" : "改了之后要重新预演、看过计划才生效。"), form);
}

/** 密钥：选密钥库里已有的，或粘贴新的（保存时才存进去）。只传名字，不传值给应用。 */
function secretInput(s, changed) {
  const paste = h("input", {
    type: "password", autocomplete: "off", spellcheck: "false", placeholder: "粘贴到这里",
    "aria-label": `粘贴${s.spec.title}`, oninput: changed,
  });
  let have = s.value ?? "";
  const save = async () => {
    if (!paste.value.trim()) return have;
    const made = await storing("set_secret", { title: s.spec.title, send_to: s.spec.send_to, value: paste.value.trim() });
    // 后面的步骤失败再点一次时，不要又存一条
    paste.value = "";
    have = made.id;
    return have;
  };
  // 选的那条不见了也要列出来，不然看不出填过
  const lost = have && !s.choices.some((c) => c.id === have);
  if (s.choices.length === 0 && !lost) return { node: paste, value: save, dirty: () => paste.value !== "" };
  const pick = h("select", {
    "aria-label": s.spec.title,
    onchange: () => {
      changed();
      paste.hidden = pick.value !== "new";
    },
  },
    h("option", { value: "" }, "不用密钥"),
    lost && h("option", { value: have }, `${have}（用不了，请换一条）`),
    s.choices.map((c) => h("option", { value: c.id }, c.title === c.id ? c.id : `${c.title}（${c.id}）`)),
    h("option", { value: "new" }, "粘贴新的…"));
  pick.value = have || (s.spec.required ? "new" : "");
  paste.hidden = pick.value !== "new";
  const first = pick.value;
  return { dirty: () => pick.value !== first || paste.value !== "", node: h("div", { class: "secret" }, pick, paste), value: async () => (pick.value === "new" ? save() : pick.value) };
}

/** 写文件的：和原来哪里不同。太长显示不全的，另外列出要写的全部内容。 */
const written = ({ args, preview: { detail, truncated } }) => detail && [
  h("details", { open: detail.length < 2000 }, h("summary", {}, "改动内容"), block(detail, { diff: true, max: 200 })),
  truncated && typeof args.content === "string"
    && h("details", {}, h("summary", {}, "改动太长，上面不完整；看要写的全部内容"), block(args.content, { max: 200 })),
];

function plan(p, info, redraw) {
  const n = p.items.length;
  const result = async () => {
    const r = await run("confirm_plan", { plan: p.id });
    plans.delete(info.app);
    results.set(info.app, r);
    await redraw();
  };
  const go = p.enables ? (n ? `执行这 ${n} 项并启用` : "启用") : `执行这 ${n} 项`;
  return h("section", { class: "plan", "aria-labelledby": "plan" },
    h("h3", { id: "plan" }, p.error ? "预演失败" : n ? `它打算做 ${n} 件事` : "现在没有要做的事"),
    p.error && h("div", { class: "risk" }, failure(p.error), h("p", {}, failedRun({ ...p, kind: "preview" }))),
    n > 0 && h("ol", { class: "plain items" }, p.items.map((i) => h("li", {},
      i.app_id !== p.app && [u(i.app_id, "id"), " "], exact(i.preview.summary), " ",
      !i.undoable && tag(["不能撤销", "warn"]), written(i)))),
    p.starts.length > 0 && h("div", { class: "risk" },
      h("strong", {}, "还会启动这些应用，它们会做什么没有预演："), u(p.starts.join("、"))),
    p.problems.length > 0 && [h("h3", {}, "预演中失败或被拒绝的"), ul(p.problems.map((x) => u(x)), "plain")],
    p.app_says && h("p", { class: "says" }, "应用说：", u(p.app_says)),
    views.has(p.app) && p.enables && firstLook(p.app, views.get(p.app))[0],
    !p.error && [
      h("p", { class: "hint" }, n ? "还没有执行。同意后只做上面列出的；期间变过的会跳过并告诉你。" : ""),
      h("div", { class: "buttons" },
        (p.enables || n > 0) && acting(go, result, { class: "primary" }, waiting()),
        acting("重新预演", () => preview(info.app, redraw), {}, waiting()))]);
}

/** 打开时的样子，不能点；和画出来了没有。 */
const firstLook = (app, v) => {
  let look;
  let can = !v.error;
  try {
    look = v.its ? cannotDraw(app, v.error) : v.error ? h("div", { class: "risk" }, u(v.error)) : still(v.view);
  } catch (e) {
    look = cannotDraw(app, message(e));
    can = false;
  }
  return [[h("h3", {}, "打开时的样子（启用后才能点）"), look], can];
};

function executed(r, info, redraw) {
  return h("section", { class: "result", role: "status" },
    h("h2", {}, r.enabled ? (r.done.length ? "做完了，应用已启用" : "应用已启用") : "做完了，但应用没有启用"),
    r.done.length > 0 && ul(r.done.map((x) => exact(x)), "plain"),
    skipped(r),
    r.enabled && info.ui && h("div", { class: "buttons" }, h("a", { class: "button primary", href: opening(info.app) }, "打开它")),
    h("p", {}, r.done.length > 0 && [h("a", { href: `#/timeline?run=${r.run_id}` }, "在时间线里看，或撤销"), " "],
      button("知道了", () => { results.delete(info.app); redraw(); }, { class: "link" })));
}

export const skipped = (r) => r.skipped.length > 0 && h("div", { class: "risk" },
  h("strong", {}, "没有做，请自己看一下"),
  ul(r.skipped.map((s) => [exact(s.summary), "：", u(s.reason)])));

function versionList(info, versions, redraw) {
  const back = (v) => acting("回退到它", async () => {
    const yes = await confirm({
      title: `回退到版本 ${v.version}？`,
      body: [h("p", {}, "启用过、而且权限没变的版本会马上生效；否则要重新看过才启用。"),
        h("p", {}, "应用保存的数据和已经做过的事都不会退回。")],
      ok: "回退",
    });
    if (!yes) return;
    await run("rollback", { app: info.app, version: v.version });
    await redraw();
  }, { class: "link", "aria-label": `回退到版本 ${v.version}` });
  return h("section", { class: "versions" }, h("h2", {}, "版本"),
    h("ul", { class: "rows" }, versions.map((v) => h("li", { class: "version" },
      h("span", {}, `版本 ${v.version}`), time(v.installed_at),
      h("span", {}, v.active && tag(["正在用", "on"]), v.pending && tag(["待启用", "new"]),
        v.wish && [" 来自", h("a", { href: `#/wish/${v.wish}` }, `许愿 ${v.wish}`)]),
      info.active && !v.active && !v.pending ? back(v) : h("span", {})))));
}

/** 清单、源码和例子，展开时才取。 */
export function source({ app, active, pending }, version) {
  const body = h("div", {});
  let loaded = false;
  return h("details", {
    class: "source",
    "data-keep": `source ${app} ${version ?? (pending ?? active)?.version ?? ""}`,
    ontoggle: async (e) => {
      if (!e.target.open || loaded) return;
      loaded = true;
      fill(body, h("p", { class: "loading" }, "正在读取…"));
      try {
        const p = await run("package", { app, ...(version ? { version } : {}) });
        fill(body,
          Object.entries(p.sources).map(([name, s]) => [h("h3", {}, u(`${name}.ts`)), block(s)]),
          h("h3", {}, "清单"), block(JSON.stringify(p.manifest, null, 2)),
          p.examples.length > 0 && h("h3", {}, "例子"),
          p.examples.map((x) => h("div", { class: "example" }, h("strong", {}, u(x.name)), example(x))));
      } catch (err) {
        loaded = false;
        fill(body, h("p", { class: "error-text" }, err.message));
      }
    },
  }, h("summary", {}, "看代码、清单和例子"), body);
}

/** 界面例子的一步。 */
const step = (s, i, requests) => [
  `第 ${i + 1} 步：${s.act ? `操作 ${s.act.name}${s.act.data == null ? "" : ` ${JSON.stringify(s.act.data)}`}` : "看界面"}${
    Object.entries(s.values ?? {}).map(([k, v]) => `，${k} 填 ${JSON.stringify(v)}`).join("")}`,
  ...requests(s.requests ?? []),
  ...(s.shows ?? []).map((t) => `  界面上有“${t}”`),
  ...(s.hides ?? []).map((t) => `  界面上没有“${t}”`),
  ...(s.input_error ? [`  应用说填得不对：${s.input_error}`] : []),
];

/** 一个例子的内容：设置、事件、会发出的请求，或在界面上的各步。 */
export function example(e) {
  const requests = (all) => all.map((r) => `${r.capability} ${JSON.stringify(r.args)} → ${JSON.stringify(r.reply)}`);
  const lines = [
    ...Object.entries(e.settings ?? {}).map(([k, v]) => `设置 ${k} = ${v}`),
    ...(e.message ? [`收到 ${JSON.stringify(e.message)}`] : []),
    ...(e.now ? [`时间 ${e.now}`] : []),
    ...Object.entries(e.data ?? {}).map(([k, v]) => `已有数据 ${k} = ${JSON.stringify(v)}`),
    ...requests(e.requests ?? []),
    ...(e.steps ?? []).flatMap((s, i) => step(s, i, requests)),
    ...(e.fails_with ? [`应当失败：${e.fails_with}`] : []),
  ];
  return block(lines.join("\n") || "不发出请求");
}
