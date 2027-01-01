// 一个应用自己的一页：它做什么、最近做了什么，和启用的各个步骤、权限、设置、版本、源码。

import { ApiError, run } from "/api.js";
import { menu, turnOff } from "/appbar.js";
import { action, block, button, confirm, empty, escape, exact, failure, field, fill, h, list as ul, message, refill, thenGo, toast, turns, u, untilNext } from "/dom.js";
import { recordInput } from "/contents.js";
import { replace } from "/moves.js";
import { guest, may, onlyThere } from "/guest.js";
import { needs } from "/phone.js";
import { filing } from "/files.js";
import { cannotDraw, failedRun, lastFailure } from "/fix.js";
import { IN_RECORDS, arrival } from "/saved.js";
import { sharePage } from "/share.js";
import { leaving, missing } from "/uninstall.js";
import { afterSeen } from "/approvals.js";
import { blind } from "/resources.js";
import { label, settingInput, usable } from "/inputs.js";
import { abilities, helpers, names as quoted, offered, sending } from "/permissions.js";
import { tile } from "/icons.js";
import { isPinned, pin } from "/look.js";
import { still } from "/view.js";
import { appStatus, flags, mailbox, saidOrDid, status, stepLine, tag, time, undoLimits } from "/words.js";

export const explain = (app) => `#/explain/${encodeURIComponent(app)}`;
/** 让模型接着改：许愿做的，在它旁边改；别的重新许一次愿。 */
const goOn = (info) => (info.madeBy ? `#/bench/${info.madeBy}` : `#/wish?app=${encodeURIComponent(info.app)}`);
export const opening = (app) => `#/open/${encodeURIComponent(app)}`;

/** 因为设置关着而不会发生的，下面的“什么时候运行”里有，这里不说。 */
const running = (a) => (a.triggers.some((t) => !t.includes("不运行")) ? a.triggers.filter((t) => !t.includes("不运行")) : a.triggers);
const when = (a) => h("span", {},
  a.triggers.length ? running(a).map((t) => t.replace(/（.*）$/, "")).join("、") : a.ui ? "打开就能用" : "没有定时",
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

/**
 * 一个应用的页面。`beside`：放在许愿旁边时，启用前的样子交给它放到前面去，这里不再放名称和样子，
 * 权限、设置、启用一样不少。
 */
export async function one(root, { id, beside }) {
  let seen;
  const begin = turns();
  async function draw(force) {
    // 正在填设置或等结果时不重画。先看的样子（.app-ui）里的按钮本来就不能点，不算在等
    const busy = () => root.querySelector("button:disabled:not([data-arming], .app-ui *), form[data-changed]:not(.app-ui *), section.settings :is(input, select):focus");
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
    const entries = info.active ? await run("timeline", { app: id, limit: 3, attention_first: false }) : [];
    // 正等用户同意时不换掉他在看的；变了，同意时会说
    const now = JSON.stringify([info, data, entries, info.pending ? null : review]);
    if (!turn.must() && now === seen) return;
    const [settings, versions, secrets, models] = [
      await run("settings", { app: id }),
      await run("versions", { app: id }),
      await run("secrets"),
      await run("models"),
    ];
    const mail = settings.some((s) => s.spec.type === "mailbox") && await run("mail_accounts");
    info.madeBy = versions.find((v) => v.version === (info.pending ?? info.active)?.version)?.wish;
    const look = info.next_step === "agree_and_enable" && await drawn(id);
    // 改样子的，和正在用的比着看；正在用的画不出来就只看新的
    // 会自己运行的：权限、预演还在后面，先给他看样子
    const early = info.pending && info.ui && !look && !review.one_step && !review.missing_settings.length && !views.has(id) && may("enable") && await drawn(id);
    if (look && info.active) look.now = await run("app_view", { app: id }).catch(() => undefined);
    const phone = await needs(info, review);
    await turn.free();
    // 取数据、画界面时可能又取了一次，或开始填了
    if (turn.late() || !turn.must() && busy()) return;
    turn.drawn();
    seen = now;
    // 设置里能选的密钥、邮箱
    for (const s of settings) {
      if (s.spec.type === "secret") s.choices = usable(s, secrets);
      if (s.spec.type === "mailbox") s.mail = mail;
      s.opens = review.optional?.find((g) => g.switch?.setting === s.key)?.title;
    }
    const redraw = () => draw(true);
    const ready = info.status !== "not_enabled_yet";
    const uses = info.next_step !== "add_model" && llmUses(info, models);
    // 没有启用成，但数据已经放回了：也要看得到、清得掉
    const going = (info.active || info.saved && data.exported_at == null) && leaving(info, data, () => forget(id), redraw);
    const [picture, can] = look ? firstLook(id, look) : [];
    const apart = !!beside;
    if (apart && info.pending) beside(looked(info, review, picture || early && unstarted(id, early)));
    const lost = refill(root,
      !apart && h("a", { class: "back", href: "#/apps" }, "应用"),
      !apart && h("header", { class: "app-head" },
        h("div", { class: "app-top" }, tile(info, "big"), h("div", {},
          h("h1", {}, u(info.name, "name"), " ", tag(["应用", "plain"])),
          h("p", { class: "meta" }, status(appStatus[info.status]), ready && when(info))),
        ready && more(info, redraw)),
        info.description && h("p", { class: "hint" }, u(info.description))),
      ready && h("div", { class: "buttons wide" }, controls(info, review, redraw)),
      info.bundled_update && newer(info, redraw),
      info.paused_reason && h("div", { class: "risk" }, h("strong", {}, "系统暂停了它："), u(info.paused_reason)),
      info.watch_problem && unwatched(info.watch_problem),
      info.failures > 0 && h("div", { class: "risk" },
        h("strong", {}, `连续失败 ${info.failures} 次。`), "最近一次：", failure(info.last_error ?? ""),
        h("div", {}, lastFailure(info.last_failure, info.last_failed_run, info.app))),
      info.reminders && reminders(info.reminders, info.status === "enabled"),
      phone,
      uses && uses.alert,
      !info.pending && review.together && bringBack(info, review, redraw),
      results.has(id) && executed(results.get(id), info, redraw),
      h("div", { class: "parted app-split" },
        ready && !info.pending && entries.length > 0 && lately(entries, id),
        h("div", { class: "parted app-does" }, info.pending && !may("enable") ? [waitingThere(info), abilities(review, info, redraw)]
          : info.pending ? (review.one_step ? together(info, review, settings, { look, can, picture: !apart && picture }, asks(info, models).length > 0, redraw)
          : steps(info, review, settings, !apart && early && unstarted(id, early), redraw))
          : [plans.has(id) && plan(plans.get(id), info, redraw), abilities(review, info, redraw, false)]),
        setup(info, review, settings, uses && uses.row, redraw),
        !apart && h("section", { class: "app-more", "aria-labelledby": "more" }, h("h2", { id: "more" }, "更多"),
          h("div", { class: "folds" },
            h("a", { class: "fold", href: explain(id) }, "让模型用大白话解释它"),
            h("details", { class: "inner", open: !!info.pending && !!info.active }, h("summary", {}, "版本和代码"),
              versionList(info, versions, redraw),
              source(info),
              h("p", { class: "hint" }, "应用 ID：", u(info.app, "id"))),
            going && going.rows),
          going && going.notes)));
    if (lost) toast("应用换了版本，没有保存的设置没有留下");
  }
  await draw(true);
  return { changed: () => draw(), title: "应用", stop: () => { results.delete(id); outdated.delete(id); } };
}

/** 会自己运行的应用，启用前先画的样子：它还没有运行过，有的内容要等运行以后才有。 */
const unstarted = (app, v) => [firstLook(app, v)[0], !v.error && h("p", { class: "hint" }, "还没有启用，也没有运行过；有的内容要运行以后才有。")];

/** 待启用的版本是什么样子：真的界面；没有、或现在还画不了的，说清楚为什么。再说它做什么、什么时候运行。 */
function looked(info, review, picture) {
  const later = { fill_settings: "先在下面填好设置", choose_provider: "先在下面选好由谁来做", add_model: "先在下面添加模型" }[info.next_step]
    ?? "先在下面看过权限、预演";
  const seen = views.get(info.app);
  return [
    picture || (!info.ui ? h("p", { class: "wish-none" }, "它没有界面，只在运行时做事。")
      : seen ? firstLook(info.app, seen)[0]
      : h("p", { class: "wish-none" }, `${later}，才画得出它的界面。`)),
    info.description && h("p", {}, u(info.description)),
    h("div", { class: "row" }, h("span", { class: "row-main" }, "什么时候运行"),
      h("span", { class: "row-value" }, review.triggers.length ? review.triggers.map((x) => h("p", {}, u(x))) : info.ui ? "打开就能用，自己不会运行" : "自己不会运行")),
  ];
}

/** 从别的设备来看、不能替它启用的：只说有这么一个版本。 */
const waitingThere = (info) => h("section", { class: "steps", "aria-labelledby": "steps" },
  h("h2", { id: "steps" }, info.active ? `有新版本，版本 ${info.pending.version}` : "还没启用"),
  h("p", { class: "warning" }, `${onlyThere("看过、启用")}。`),
  info.active && h("p", { class: "hint" }, `在那以前，继续用版本 ${info.active.version}。`),
  h("div", { class: "folds" }, h("a", { class: "fold", href: goOn(info) }, "让模型接着改")));

/** 它是附带的，程序里带的比正在用的新。 */
const newer = (info, redraw) => h("section", { class: "result app-newer", "aria-labelledby": "newer", needs: "update_bundled" },
  h("h2", { id: "newer" }, `附带的有新版（版本 ${info.bundled_update.version}）`),
  h("p", {}, info.bundled_update.changed
    ? "你改过它，更新会换成附带的，改过的地方就没有了；改过的版本还在，能换回。"
    : "先给你看改了什么、要不要更多权限，你同意才换。", "设置和保存的数据都留着。"),
  h("div", { class: "buttons" }, action("更新", async () => {
    await run("update_bundled", { app: info.app });
    await redraw();
  }, { "aria-label": `更新${escape(info.name)}` }, "正在检查…")));

/**
 * 按设置行事的按钮。设置改了还没保存就先不做：做的不会是用户以为的那样，做完换了一步，填的也没了。
 * 停用、收紧权限这类要马上能做的不用它，重画时填的留着（`refill`）。
 */
/** 它定好的提醒：会不会响，新版本还留不留。 */
const reminders = (r, on) => [
  h("p", { class: "hint" }, `它定了 ${r.count} 个提醒，`, !r.silent
    ? ["最近的：", time(r.next), " “", u(r.title), "”"]
    : on ? "现在不允许提醒，先留着；重新允许后，还没到的照常提醒" : "停用期间先留着，不会响；再启用后，还没到的照常提醒"),
  r.dropped_by_pending && h("div", { class: "risk" }, `新版本不再要“定时提醒你”这项权限，启用它以后，这 ${r.count} 个提醒会取消。`),
];

const acting = (text, f, ...more) => action(text, () => {
  const form = document.querySelector("section.settings form[data-changed]");
  if (!form) return f();
  const folded = document.querySelector("details:not([open]) section.settings form[data-changed]");
  if (folded) HTMLElement.prototype.closest.call(folded, "details").open = true;
  throw new ApiError("invalid", "设置改了还没保存，请先保存，再做这一步");
}, ...more);

/** 核心给的是整句“不会因新邮件运行：为什么”：前半当标题。 */
function unwatched(text) {
  const [what, ...why] = text.split("：");
  return h("div", { class: "risk" }, h("strong", {}, "现在", u(what)), h("p", {}, u(why.join("："))));
}

/** 应用用模型做的事。 */
const asks = (info, { uses }) => uses.filter((x) => x.app === info.app && x.key.includes("/"));

/** 能设的几样，一行一个：什么时候运行、设置、用的模型。正在启用时，前两样在那一步里。 */
function setup(info, review, settings, model, redraw) {
  const now = !info.pending;
  const fixed = now && [
    h("div", { class: "row" }, h("span", { class: "row-main" }, "什么时候运行"),
      h("span", { class: "row-value" }, review.triggers.length ? review.triggers.map((x) => h("p", {}, u(x))) : "自己不会运行")),
    settings.length > 0 && h("details", {}, h("summary", {}, "改设置",
      h("span", { class: "row-value" }, u(settings.map((s) => s.spec.title).join("、")))), settingsForm(info, settings, redraw, false, review.one_step)),
  ];
  return (fixed || model) && h("section", { class: "app-set", "aria-labelledby": "setup" }, h("h2", { id: "setup" }, "设置"),
    h("div", { class: "folds" }, fixed, model));
}

/** 应用用模型做什么，和现在各用哪套。`alert`：不解决它就做不成，放在页面上面。 */
function llmUses(info, models) {
  const { configs } = models;
  const mine = asks(info, models);
  if (mine.length === 0) return null;
  if (configs.length === 0) {
    return { alert: h("div", { class: "risk" }, h("strong", {}, "它要用模型，但还没有设置"),
      h("p", {}, "先", h("a", { href: "#/resources" }, "添加一个模型"), "，不然它一问就会失败。")) };
  }
  const name = (x) => u(configs.find((c) => c.id === x.config)?.title ?? "还没有模型", "name");
  const used = [...new Map(mine.map((x) => [x.config, x])).values()];
  const alert = [...new Map(mine.filter((x) => x.images).map((x) => [x.config, x])).values()].map((x) => blind(x, models));
  return { alert, row: h("details", {}, h("summary", {}, "用的模型", h("span", { class: "row-value" }, used.map((x, i) => [i > 0 && "、", name(x)]))),
    ul(mine.map((x) => [u(x.title), "：", name(x), !x.chosen && h("span", { class: "hint" }, "（没有单独选）")]), "plain"),
    h("p", {}, h("a", { href: "#/resources" }, "换模型或参数")),
    recordInput(info.app, info.records_input,
      ["平时只记大小，不记内容。打开后在", h("a", { href: `#/timeline?app=${encodeURIComponent(info.app)}` }, "动态"),
        "里看得到全文，可能有隐私；到", h("a", { href: "#/settings" }, "选的时间"), "就清理。密钥不会记。"])) };
}

function controls(info, review, redraw) {
  const app = info.app;
  const on = info.status === "enabled";
  return [
    info.ui && info.active && h("a", { class: on && !info.pending ? "button primary" : "button", href: opening(app) }, "打开"),
    on && info.triggers.length > 0 && acting("运行一次", () => trigger(app), { class: info.ui || info.pending ? undefined : "primary" }, waiting()),
    on && info.triggers.length > 0 && !info.pending && acting("先看看会做什么", () => preview(app, redraw), { needs: "preview" }, waiting()),
    // 差的那个一起启用：下面有，看过再点
    !on && (info.pending || !review.together) && acting("启用", async () => {
      await run("enable", { app });
      await redraw();
    }, { class: "primary", needs: "enable" }),
  ];
}

/** 差的能力由附带的应用来做：看过两边，一起启用。变了就重画，说明原因。 */
async function enableTogether(info, review, redraw) {
  const { app } = info;
  try {
    const r = await run("enable_together", { app, seen: review.together });
    outdated.delete(app);
    plans.delete(app);
    const done = r.helpers.map((x) => `“${x}”`).join("、");
    toast(r.app.next_step ? `${done}启用了，接着预演` : info.status === "enabled" && !info.pending ? `${done}启用了` : `${done}和“${info.name}”都启用了`);
  } catch (e) {
    if (e.code !== "stale") throw e;
    outdated.set(app, message(e));
  }
  await redraw();
  document.querySelector(":is(.steps, .bring-back) [role=alert]")?.scrollIntoView({ block: "center" });
}

const changedNote = (app) => outdated.has(app) && h("div", { class: "risk", role: "alert" }, u(outdated.get(app)));

/** “它要请……，还没有装”，放在两边的权限前面。 */
const why = (review) => {
  const all = offered(review);
  return all.length > 0 && h("p", {}, "它要用", quoted(all), "，", all.every((o) => o.installed) ? "现在没有启用" : "还没有装",
    "。两边的权限都在下面，看过后一起同意。");
};

/** 启用过的，后来没有应用来做它要的了。 */
const bringBack = (info, review, redraw) => {
  const all = offered(review);
  const on = info.status === "enabled";
  return h("section", { class: "bring-back" },
    changedNote(info.app),
    h("div", { class: "risk" }, h("strong", {}, "它现在有一部分做不成"),
      h("p", {}, "要用的", quoted(all), all.every((o) => o.installed) ? "停用了。" : "没有装。", "它自己的权限在下面。")),
    helpers(review),
    h("div", { class: "buttons" }, armed(acting(on ? `启用${quoted(all)}` : "两个一起启用", () => enableTogether(info, review, redraw), { class: "primary", needs: "enable_together" }, waiting()))));
};

/** 不常用的收在“⋯”里。 */
const more = (info, redraw) => {
  const { app } = info;
  return menu("更多", [
    [isPinned(app) ? "取消固定" : "固定到首页", "fasten", async () => {
      await pin(app, !isPinned(app));
      await redraw();
    }],
    ["它做过什么", "activity", `#/timeline?app=${encodeURIComponent(app)}`],
    ["让模型修改它", "edit", `#/wish?app=${encodeURIComponent(app)}`],
    ["它是怎么做的", "code", explain(app)],
    // 那台设备的页面里存不了文件
    !guest() && ["分享…", "file", sharePage(app)],
    info.status === "enabled" && may("disable") && ["停用", "stop", async () => {
      if (!await turnOff(app)) return;
      toast(`停用了。正在进行的运行也中止了，已经做完的不会退回${info.reminders ? "；它定的提醒先留着，不会响，再启用就恢复" : ""}`);
      await redraw();
    }],
    may("uninstall") && ["卸载…", "trash", async () => document.querySelector("[data-uninstall]")?.click(), "bad"],
  ].filter(Boolean));
};

/** 最近做了什么；点进去看细节，或撤销。 */
const lately = (entries, app) => h("section", { class: "app-did", "aria-labelledby": "lately" },
  h("div", { class: "heading" }, h("h2", { id: "lately" }, "最近做了什么"), h("a", { href: `#/timeline?app=${encodeURIComponent(app)}`, "aria-label": "它做过的全部" }, "全部")),
  h("ul", { class: "rows" }, entries.map((e) => h("li", {}, h("a", { class: "row", href: e.run_id ? `#/timeline?run=${e.run_id}` : "#/timeline" },
      h("span", { class: "row-main" }, h("strong", {}, e.kind === "preview" && [tag(["预演，没有真做", "off"]), " "], saidOrDid(e)),
        h("p", {}, time(e.time), e.undoable > 0 ? ["，", undoLimits(e) || "可以撤销"] : undoLimits(e) && ["，", undoLimits(e)], e.flags.filter((f) => f !== "first_seen").map((f) => [" ", tag(flags[f])]))))))));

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

/** 待启用版本的各个步骤：设置 → 权限 → 预演 → 计划。只展开当前这一步。`picture`：先看的样子。 */
function steps(info, review, settings, picture, redraw) {
  const at = info.next_step;
  const names = { fill_settings: "设置", choose_provider: "由谁来做", confirm_permissions: "权限", preview: "预演", confirm_plan: "计划" };
  // 计划只在刚预演后看得到，刷新过页面就要重新预演
  const p = plans.get(info.app);
  const now = at === "confirm_plan" && !p ? "preview" : at;
  // 上面已经有“让模型修”，不再放一个差不多的
  const broken = !!p?.error || !!views.get(info.app)?.its;
  if (!settings.length) delete names.fill_settings;
  if (!review.needs?.length || review.together) delete names.choose_provider;
  const ask = now === "confirm_permissions" ? sending(review, redraw) : null;
  const body = {
    fill_settings: () => fillSettings(info, review, settings, redraw),
    choose_provider: () => lacking(review, info, settings, redraw),
    confirm_permissions: () => [
      picture,
      changedNote(info.app),
      why(review),
      abilities(review, info, redraw),
      helpers(review),
      ask.element,
      review.together && h("p", { class: "hint" }, "先启用", quoted(offered(review)), "，再预演它；看过预演，它才会启用。"),
      h("div", { class: "buttons wide" }, review.together
        ? armed(acting(`同意，启用${quoted(offered(review))}`, async () => (await ask.ready()) && enableTogether(info, review, redraw), { class: "primary" }, waiting()))
        : acting("同意这些权限", async () => {
          if (!(await ask.ready())) return;
          await run("confirm_permissions", { app: info.app, digest: review.digest });
          outdated.delete(info.app);
          await redraw();
        }, { class: "primary" })),
    ],
    preview: () => [
      h("p", {}, info.ui && "先看一眼它的界面，启用后才能点。", "预演只看它打算做什么：移动文件、发通知、往网站提交内容等都不会真的做。",
        review.permissions.some((x) => x.startsWith("net.get")) && "网页会真的去读。",
        review.permissions.some((x) => x.startsWith("llm.ask")) && "模型会真的去问，可能花一点钱。"),
      p?.error && at === "preview" && [plan(p, info, redraw),
        settings.length > 0 && h("section", {}, h("h3", {}, "可能是设置填得不对，改了再预演"), settingsForm(info, settings, redraw))],
      h("div", { class: "buttons wide" }, acting(p ? "重新预演" : "开始预演",
        () => preview(info.app, redraw), { class: "primary" }, waiting())),
    ],
    confirm_plan: () => [plan(p, info, redraw)],
  }[now];
  const later = now === "preview" || now === "confirm_plan";
  return pending(info, names, now, body(), broken, redraw, later
    ? h("details", {}, h("summary", {}, p?.error ? "权限" : "权限和设置"), abilities(review, info, redraw), !p?.error && settingsForm(info, settings, redraw))
    : now !== "fill_settings" && first(info, settings, redraw));
}

const first = (info, settings, redraw) => settings.length > 0
  && h("details", {}, h("summary", {}, "先改设置"), settingsForm(info, settings, redraw));

/** 要请求的能力还没有应用来做：解决了才能往下走。 */
const lacking = (review, info, settings, redraw) => [
  h("p", {}, "它要用别的应用来做一部分事，但还差一样。解决了才能启用。"),
  abilities(review, info, redraw),
];

const fillSettings = (info, review, settings, redraw) => [
  // 不只是没填：选的文件夹换了位置等
  review.missing_settings.filter((x) => !settings.some((s) => x === `${s.key}（${s.spec.title}）`))
    .map((x) => h("p", { class: "error-text" }, u(x))),
  settingsForm(info, settings, redraw, true),
];

/** 只有界面的应用：设置 → 模型 → 权限和打开时的样子在一页里看，一步启用。 */
function together(info, review, settings, { look, can, picture }, needsModel, redraw) {
  const { app, next_step: at } = info;
  const names = { fill_settings: "设置", choose_provider: "由谁来做", add_model: "模型", agree_and_enable: "看一眼并启用" };
  if (!settings.length) delete names.fill_settings;
  if (!needsModel) delete names.add_model;
  if (!review.needs?.length || review.together) delete names.choose_provider;
  // 更新，而且权限没变
  const same = info.active && !review.needs_confirmation;
  const enable = async () => {
    try {
      if (review.together) return await enableTogether(info, review, redraw);
      const before = info.active?.version;
      const here = location.hash;
      const done = await run("agree_and_enable", { app, seen: review.one_step });
      outdated.delete(app);
      // 第一次启用就是为了用它：直接打开，返回时回到装它之前的地方
      if (!before && done.enabled && done.skipped.length === 0 && location.hash === here) {
        toast(`“${escape(info.name)}”启用了`);
        replace(opening(app));
        return await untilNext();
      }
      results.set(app, { ...done, before });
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
      changedNote(app),
      why(review),
      picture,
      abilities(review, info, redraw),
      same && h("p", {}, "权限和正在用的版本一样。"),
      helpers(review),
      can ? h("div", { class: "buttons wide" }, armed(acting(review.together ? "同意，一起启用" : same ? "启用" : "同意并启用", enable, { class: "primary" }, "正在启用…")))
        : look.its === false && h("div", { class: "buttons" }, action("再试一次", redraw)),
    ],
  }[at];
  return pending(info, names, at, body(), look && !can && look.its !== false, redraw, ["agree_and_enable", "choose_provider"].includes(at) && first(info, settings, redraw));
}

/** 出现后过一会儿才点得了，免得点到刚换出来的按钮。`data-arming`：不算在忙，页面照样可以重画。 */
export function armed(e) {
  const b = e.querySelector("button");
  const wait = () => afterSeen(() => {
    if (!b.isConnected) return;
    if (document.hidden) {
      document.addEventListener("visibilitychange", wait, { once: true });
      return;
    }
    b.disabled = false;
    b.removeAttribute("data-arming");
  });
  b.disabled = true;
  b.setAttribute("data-arming", "");
  wait();
  return e;
}

/** 待启用的版本：走到哪一步、这一步的内容、放弃。`broken`：里面已经有“让模型修”，不再放一个差不多的；`change`：先回去改的。 */
function pending(info, names, now, body, broken, redraw, change) {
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
    stepLine(order.map((s) => names[s]), done),
    info.active && h("p", { class: "hint" },
      `在你启用之前，继续用版本 ${info.active.version} 和原来的设置。`),
    info.arrival(),
    body,
    h("section", {}, h("h3", {}, "先不启用"), h("div", { class: "folds" }, change,
      !broken && h("a", { class: "fold", href: goOn(info) }, "让模型接着改"),
      action("放弃这个版本", discard, { class: "danger-outline" }))));
}

/** 正在用的值。 */
const shown = (s) => (s.spec.type === "mailbox" ? u(mailbox(s.active_value)) : u(s.active_value));

const checkbox = (label, control, hint) =>
  h("div", {}, h("label", { class: "check" }, control, h("span", {}, label)), hint && h("p", { class: "hint" }, hint));

function settingsForm(info, settings, redraw, required = false, oneStep) {
  if (settings.length === 0) return null;
  // 必填的在前
  const sorted = [...settings].sort((a, b) => Number(b.spec.required) - Number(a.spec.required));
  // 改回原样的不算改过
  const changed = () => (inputs.some(([, i]) => i.dirty()) ? form.setAttribute("data-changed", "") : form.removeAttribute("data-changed"));
  const inputs = sorted.map((s) => [s, settingInput(s, changed)]);
  const form = h("form", { needs: "set_settings", onsubmit: (e) => e.preventDefault() },
    inputs.map(([s, input]) => (s.spec.type === "switch" ? checkbox : field)(
      [u(s.spec.title), s.spec.required && h("span", { class: "required" }, "（必填）")], input.node,
      [label(s),
        s.opens && [" 打开着，它自己运行时也有“", u(s.opens), "”的权限；不开，就只在你操作时问你要。", info.active && "打开要再确认，关掉马上生效。"],
        info.active && s.value !== s.active_value
          ? h("span", {}, " 正在用的是：", s.spec.type === "switch" ? (s.active_value ? "开着" : "关着") : s.active_value ? shown(s) : "没填") : null])),
    h("div", { class: "buttons" }, action(required ? "保存，下一步" : "保存设置", async () => {
      const values = {};
      for (const [s, input] of inputs) {
        const value = await input.value();
        if (value !== (s.value ?? "") || input.touched?.()) values[s.key] = value;
      }
      await run("set_settings", { app: info.app, values });
      const closed = inputs.filter(([s]) => s.opens && s.active_value === "on" && values[s.key] === "");
      if (closed.length > 0) toast(`关掉了“${closed.map(([s]) => escape(s.spec.title)).join("”“")}”，马上生效`);
      // 等的时候又填了的，重画时留着
      for (const [s, input] of inputs) if (s.key in values) input.stored(values[s.key]);
      changed();
      await redraw();
    }, required ? { class: "primary", type: "submit" } : { type: "submit" })));
  const { version } = info.pending ?? info.active;
  return h("section", { class: "settings", "data-keep": `settings ${info.app} ${version}` }, form,
    info.active && !info.pending && may("set_settings") && h("p", { class: "hint" }, oneStep ? "改了之后要再看一眼、启用才生效。" : "改了之后要重新预演、看过计划才生效。"));
}

/** 写文件的：和原来哪里不同。太长显示不全的，另外列出要写的全部内容。 */
const written = ({ capability, args, preview: { detail, truncated } }) => detail && [
  capability === "net.send"
    ? h("details", { open: detail.length < 2000 }, h("summary", {}, "要发出去的全部内容"), block(detail, { max: 200 }))
    : h("details", { open: detail.length < 2000 }, h("summary", {}, "改动内容"), block(detail, { diff: true, max: 200 })),
  truncated && typeof args.content === "string"
    && h("details", {}, h("summary", {}, "改动太长，上面不完整；看要写的全部内容"), block(args.content, { max: 200 })),
];

/** 移动、复制文件的，按放到哪个文件夹分开。每个都写着从哪来；文件夹加名字就是到哪去。换了名字的两个名字都写。 */
const parts = (path) => { const i = path.lastIndexOf("/"); return [path.slice(0, i) || "/", path.slice(i + 1)]; };
const PUTS = { "fs.move": ["移动到", "移到"], "fs.copy": ["复制到", "复制到"] };
const isPut = (i) => Object.hasOwn(PUTS, i.capability) && typeof i.args.from === "string" && typeof i.args.to === "string"
  && i.preview.summary === `把 ${i.args.from} ${PUTS[i.capability][0]} ${i.args.to}` && !elsewhere(i);
const isTrashed = (i) => i.capability === "fs.trash" && i.preview.summary === `把 ${i.args.path} 移到回收站` && !elsewhere(i);
/** 能合在一起写的：放到文件夹里的、移到回收站的。别的应用代做的，要写明是谁，不合在一起。 */
const grouped = (items, app) => {
  const own = items.filter((i) => i.app_id === app);
  return { puts: own.filter(isPut), trashed: own.filter(isTrashed) };
};
const gathered = ({ puts, trashed }) => [
  Object.entries(PUTS).map(([capability, [, move]]) => moved(puts.filter((i) => i.capability === capability), { move })),
  thrown(trashed)];
/** 经过符号链接等，实际位置和写的不是一处。 */
const elsewhere = (i) => (Object.hasOwn(PUTS, i.capability) || i.capability === "fs.trash")
  && i.preview.resources.some((r, n) => !r.value.endsWith(String([i.args.from ?? i.args.path, i.args.to][n]).replace(/^~/, "")));
function moved(items, { move = "移到", old = "原来叫", most = items.length, heading = "h3" } = {}) {
  const to = new Map();
  for (const i of items) {
    const [folder] = parts(i.args.to);
    if (!to.has(folder)) to.set(folder, []);
    to.get(folder).push(i);
  }
  const rows = (some) => h("ul", { class: "rows" }, some.map((i) => {
    const [[from, was], [, name]] = [parts(i.args.from), parts(i.args.to)];
    return h("li", {}, h("p", {}, exact(name), " ", !i.undoable && tag(["不能撤销", "warn"])),
      h("p", { class: "hint" }, "从 ", exact(from), was !== name && [`，${old} `, exact(was)]));
  }));
  return [...to].map(([folder, all]) => h("section", { class: "moves" }, h(heading, {}, `${move} `, exact(folder), `，${all.length} 个`),
    rows(all.slice(0, most)),
    all.length > most && h("details", {}, h("summary", {}, `还有 ${all.length - most} 个`), rows(all.slice(most)))));
}

/** 移到回收站的：按原来在哪个文件夹分开。 */
function thrown(items) {
  const rows = (some) => h("ul", { class: "rows" }, some.map((i) => {
    const [folder, name] = parts(i.args.path);
    return h("li", {}, h("p", {}, exact(name), " ", !i.undoable && tag(["不能撤销", "warn"])), h("p", { class: "hint" }, "在 ", exact(folder)));
  }));
  return items.length > 0 && h("section", { class: "moves" }, h("h3", {}, `移到回收站，${items.length} 个`),
    h("p", { class: "hint" }, "不会真的删除：清空回收站之前都能拿回来，空间也要清空后才空出来。"), rows(items));
}

/** 撤销了的：移回去的按文件夹分开，和移的时候一样；别的照核心写的。`ops`：那次运行的操作；`heading`：小标题是第几级。 */
export function takenBack(done, ops, heading) {
  const back = new Map(ops.filter((o) => o.capability === "fs.move" && o.args).map((o) => [`把 ${o.args.to} 移回 ${o.args.from}`, o.args]));
  const others = done.filter((x) => !back.has(x));
  const moves = done.filter((x) => back.has(x)).map((x) => ({ args: { from: back.get(x).to, to: back.get(x).from }, undoable: true }));
  return [moved(moves, { move: "移回", old: "刚才叫", most: 5, heading }), others.length > 0 && ul(others.map((x) => exact(x)), "plain")];
}

/** 预演中没成的，核心写成“能力：原因”。 */
const CLASH = /^fs\.(move|copy)：.* 已存在$/s;

function plan(p, info, redraw) {
  const n = p.items.length;
  const own = grouped(p.items, p.app);
  const others = p.items.filter((i) => !own.puts.includes(i) && !own.trashed.includes(i));
  const clash = p.problems.filter((x) => CLASH.test(x));
  const files = filing(p.app);
  // 整个预演因它失败的，上面已经写了
  const problems = p.problems.filter((x) => !clash.includes(x) && !p.error?.includes(x.replace(/^\S+?：/, "")));
  const result = async () => {
    files.look();
    const r = await run("confirm_plan", { plan: p.id }).finally(files.stop);
    plans.delete(info.app);
    results.set(info.app, { ...r, items: p.items });
    await redraw();
  };
  const go = p.enables ? (n ? `执行这 ${n} 项并启用` : "启用") : `执行这 ${n} 项`;
  return h("section", { class: "plan", "aria-labelledby": "plan" },
    h("h2", { id: "plan" }, p.error ? "预演失败" : n ? `它打算做 ${n} 件事` : "现在没有要做的事"),
    p.error && h("div", { class: "risk" }, failure(p.error), h("p", {}, failedRun({ ...p, kind: "preview" }))),
    clash.length > 0 && h("div", { class: "risk" }, h("strong", {}, `有 ${clash.length} 次遇到同名的文件：不会覆盖，也没有放到那里`), ul(clash.map((x) => u(x.replace(/^\S+?：/, ""))), "plain")),
    gathered(own),
    others.length > 0 && h("ol", { class: "plain items" }, others.map((i) => h("li", {},
      i.app_id !== p.app && [u(i.app_id, "id"), " "], exact(i.preview.summary), " ",
      elsewhere(i) && ["（实际位置：", i.preview.resources.map((r, n) => [n > 0 && " → ", exact(r.value)]), "）"],
      !i.undoable && tag(["不能撤销", "warn"]), written(i)))),
    p.starts.length > 0 && h("div", { class: "risk" },
      h("strong", {}, "还会启动这些应用，它们会做什么没有预演："), u(p.starts.join("、"))),
    problems.length > 0 && [h("h3", {}, "预演中失败或被拒绝的"), ul(problems.map((x) => u(x)), "plain")],
    p.app_says && h("p", { class: "says" }, "应用说：", u(p.app_says)),
    views.has(p.app) && p.enables && firstLook(p.app, views.get(p.app))[0],
    !p.error && [
      h("p", { class: "hint" }, n ? "还没有执行。同意后只做上面列出的；期间变过的会跳过并告诉你。" : ""),
      h("div", { class: "buttons" },
        (p.enables || n > 0) && acting(go, result, { class: "primary", needs: "confirm_plan" }, waiting()),
        acting("重新预演", () => preview(info.app, redraw), { needs: "preview" }, waiting())),
      files.node]);
}

/** 打开时的样子，不能点；和画出来了没有。 */
const firstLook = (app, v) => {
  let look;
  let can = !v.error;
  try {
    look = v.its ? cannotDraw(app, v.error) : v.error ? h("div", { class: "risk" }, u(v.error)) : still(v);
  } catch (e) {
    look = cannotDraw(app, message(e));
    can = false;
  }
  if (can && v.now) {
    try {
      const old = still(v.now, false);
      return [h("div", { class: "view-pair" },
        h("section", {}, h("h3", {}, "现在的样子"), old), h("section", {}, h("h3", {}, "新的样子（启用后才能点）"), look)), can];
    } catch {
      // 旧的画不出来，只看新的
    }
  }
  return [h("section", {}, h("h3", {}, "打开时的样子（启用后才能点）"), look), can];
};

function executed(r, info, redraw) {
  const own = grouped((r.items ?? []).filter((i) => r.done.includes(i.preview.summary)), info.app);
  const others = r.done.filter((x) => ![...own.puts, ...own.trashed].some((i) => i.preview.summary === x));
  return h("section", { class: "result", role: "status" },
    h("h2", {}, r.enabled ? (r.done.length ? "做完了，应用已启用" : "应用已启用") : "做完了，但应用没有启用"),
    gathered(own),
    others.length > 0 && ul(others.map((x) => exact(x)), "plain"),
    skipped(r),
    r.enabled && h("div", { class: "buttons" }, info.ui && h("a", { class: "button primary", href: opening(info.app) }, "打开它"),
      r.before && r.before !== info.active?.version && action(`换回版本 ${r.before}`, async () => {
        await run("rollback", { app: info.app, version: r.before });
        results.delete(info.app);
        await redraw();
        toast(`换回版本 ${r.before} 了`);
      }, { needs: "rollback" })),
    h("p", {}, r.done.length > 0 && [h("a", { href: `#/timeline?run=${r.run_id}` }, "在“动态”里看，能撤销的在那里撤销"), " "],
      button("知道了", () => { results.delete(info.app); redraw(); }, { class: "link" })));
}

export const skipped = (r) => r.skipped.length > 0 && h("div", { class: "risk" },
  h("strong", {}, "没有做，请自己看一下"),
  ul(r.skipped.map((s) => [exact(s.summary), "：", u(s.reason)])));

function versionList(info, versions, redraw) {
  const back = (v) => acting("换回它", async () => {
    const yes = await confirm({
      title: `换回版本 ${v.version}？`,
      body: [h("p", {}, "启用过、而且权限没变的版本会马上生效；否则要重新看过才启用。"),
        h("p", {}, "应用保存的数据和已经做过的事都不会退回。")],
      ok: "换回",
    });
    if (!yes) return;
    await run("rollback", { app: info.app, version: v.version });
    await redraw();
  }, { class: "link", "aria-label": `换回版本 ${v.version}`, needs: "rollback" });
  return h("section", { class: "versions" }, h("h3", {}, "版本"),
    h("ul", { class: "rows" }, versions.map((v) => h("li", { class: "version" },
      h("span", {}, `版本 ${v.version}`), time(v.installed_at),
      h("span", {}, v.active && tag(["正在用", "on"]), v.pending && tag(["待启用", "new"]),
        v.wish && [" 来自", h("a", { href: `#/wish/${v.wish}` }, `许愿 ${v.wish}`)]),
      !v.active && !v.pending ? back(v) : h("span", {})))));
}

/** 清单、例子和代码，展开时才取；先只展开清单，它说了应用能做什么。 */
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
        const files = Object.entries(p.sources);
        const lines = files.reduce((n, [, s]) => n + s.replace(/\n$/, "").split("\n").length, 0);
        const part = (title, open, ...inside) => h("details", { open }, h("summary", {}, title), ...inside);
        fill(body,
          part("清单", true, block(JSON.stringify(p.manifest, null, 2), { lang: "json" })),
          p.examples.length > 0 && part(`例子，${p.examples.length} 个`, false,
            p.examples.map((x) => h("div", { class: "example" }, h("strong", {}, u(x.name)), example(x)))),
          part(`代码，${lines} 行`, false,
            files.map(([name, s]) => [h("h3", {}, u(`${name}.ts`)), block(s, { lang: "ts" })])));
      } catch (err) {
        loaded = false;
        fill(body, h("p", { class: "error-text" }, err.message));
      }
    },
  }, h("summary", {}, "看清单、例子和代码"), body);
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
