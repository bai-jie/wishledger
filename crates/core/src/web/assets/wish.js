// 许愿：新建与修改、告知内容会发给谁、进度、回答提问、取消、结果。

import { ApiError, run } from "/api.js";
import { action, block, button, confirm, empty, field, fill, h, handIn, inlineOrBlock, list as ul, refill, segments, thenGo, toast, turns, u } from "/dom.js";
import { one as appPage, example, explain, opening, source } from "/apps.js";
import { deleteContents, ERASED, recordInput, size, unrecorded } from "/contents.js";
import { fromCosts } from "/costs.js";
import { carry as restyle } from "/looks.js";
import { codeNow, follow, planned, wishNow } from "/progress.js";
import { busy } from "/effects.js";
import { may } from "/guest.js";
import { names as quoted, offered } from "/permissions.js";
import { samples } from "/samples.js";
import { importing } from "/saved.js";
import { tile } from "/icons.js";
import { changesFrom, fixOf, fixResult } from "/fix.js";
import { replace } from "/moves.js";
import { still } from "/view.js";
import { permission, tag, time, total } from "/words.js";

const statuses = {
  working: ["正在做", "new"],
  question: ["等你回答", "warn"],
  impossible: ["做不到", "bad"],
  failed: ["没有成功", "bad"],
  cancelled: ["你取消了", "off"],
  installed: ["做好了", "on"],
};

/** 接不下去的，不再说在等你回答。 */
const states = (w) => {
  const why = w.uninstalled ? "应用已卸载" : w.stuck && w.status === "question" ? "接不下去了" : null;
  return [why && tag([why, "off"]), !(why && w.status === "question") && [" ", tag(statuses[w.status])]];
};

export const show = (root, page) => (page.id ? one(root, page) : start(root, page));

/** 内容会发给谁还没有同意过，现在看着的人又不能替那台设备同意（guest.js）。 */
const mustAskThere = (notice) => !notice.accepted && !may("accept_wish_notice");

/**
 * 还没同意过就先说明内容会发给谁。返回是否可以继续。
 * `shown`：页面上写的是发给谁；打开以后换过，就算以前同意过新的也再问一次。
 */
export async function agree(shown) {
  const n = await run("wish_notice");
  if (n.accepted && (shown === undefined || n.to === shown)) return true;
  if (mustAskThere(n)) throw new ApiError("not_granted", "内容会发给模型，要先在那台设备上许一次愿、同意一次");
  const yes = await confirm({
    title: "你写的内容会发给模型",
    body: [h("p", {}, u(n.text)), h("p", { class: "hint" }, "同意后不再问；换了模型服务会重新问。")],
    ok: "同意并继续",
  });
  if (yes && !n.accepted) await run("accept_wish_notice", { to: n.to });
  return yes;
}

let draft = null;
/** 把一句话带到修改这个应用的许愿里，由用户看过再发。 */
export function carry(app, text) {
  draft = { app, text };
  location.hash = `#/wish?app=${encodeURIComponent(app)}`;
}

/** 输入框跟着内容变高：长的话不用滚动也看得全。 */
function grow(box) {
  const fit = () => {
    if (box.style.height) return;
    while (box.scrollHeight > box.clientHeight && box.rows < 100) box.rows += 1;
  };
  box.addEventListener("input", fit);
  // 放进页面后、宽度变了（如手机横过来）再算；用户自己拖过高度就不管
  const least = box.rows;
  let width = 0;
  new ResizeObserver(() => {
    if (box.clientWidth === width) return;
    width = box.clientWidth;
    box.rows = least;
    fit();
  }).observe(box);
}

const examples = [
  "做个待办清单，能写截止日期，快到期的排在前面",
  "每天早上 9 点提醒我看日历",
  "下载文件夹里的 PDF 移到“文档”",
  "某个网页更新了就通知我",
];

async function start(root, { query, shared }) {
  const [apps, notice] = [await run("apps"), await run("wish_notice")];
  const text = h("textarea", {
    rows: "4", maxlength: "10000", name: "wish", "aria-describedby": "wish-hint", "aria-label": "你想要什么？",
    placeholder: "对什么做、什么时候做、做成什么样…",
  });
  const carried = draft?.app === query.get("app") ? draft.text : null;
  draft = null;
  if (carried) text.value = carried;
  grow(text);
  const target = h("select", { name: "app", "aria-label": "做新的，还是改已有的" },
    h("option", { value: "" }, "做一个新应用"),
    apps.map((a) => h("option", { value: a.app, selected: a.app === query.get("app") }, `修改：${a.name}（${a.app}）`)));
  const recent = h("section", {});
  let seen;
  const begin = turns();
  async function draw() {
    const turn = begin();
    const wishes = await run("wishes", { limit: 30 });
    const now = JSON.stringify(wishes);
    if (now === seen || turn.late()) return;
    seen = now;
    if (notice.no_model && wishes.length === 0) return;
    fill(recent, h("h2", {}, wishes.length ? "最近的许愿" : "试试这些"), wishes.length === 0
      ? ul(examples.map((x) => button(x, () => { text.value = x; text.focus(); }, { class: "example-wish" })), "rows")
      : h("ul", { class: "rows wishes" }, wishes.map((w) => h("li", {}, h("a", { href: `#/wish/${w.id}` },
        time(w.started),
        h("span", { class: "wish-text" }, w.erased ? ERASED : u((w.messages[0]?.text ?? "").slice(0, 100))),
        h("span", { class: "entry-tags" }, states(w)))))));
  }
  await draw();
  fill(root, h("h1", {}, "许愿"), notice.no_model ? empty("先设置一个模型",
    h("p", {}, "应用是由模型写的。填好一个模型的接口地址和密钥，试一句能用，就能开始许愿。"),
    h("a", { class: "button primary", href: "#/resources" }, "去添加模型")) :
    mustAskThere(notice) ? empty("先在那台设备上同意一次", h("p", {}, u(notice.text)),
      h("p", {}, "在那里许一次愿，它会问你。同意以后，从这里也能许愿。")) :
    h("form", { class: "wish-form", onsubmit: (e) => e.preventDefault() },
      h("div", { class: "wish-box" }, text, h("div", { class: "wish-tools" }, apps.length > 0 && target, action("许愿", async () => {
        if (!text.value.trim()) {
          text.focus();
          toast("先写下你想要什么");
          return;
        }
        if (!(await agree(notice.to))) return;
        await thenGo(() => run("wish", { text: text.value, app: target.value || null }), (w) => `#/wish/${w.id}`,
          // 从别的页带过来的表单，交了就没有用了
          query.get("app") ? replace : undefined);
      }, { class: "primary", type: "submit" }))),
      h("p", { class: "hint", id: "wish-hint" }, carried ? "这句话是替你带过来的，看看是不是你的意思，改好再点“许愿”。" : "不要写密码。做好后先给你看，同意了才启用。",
        "会交给 ", u(notice.to), "，可能产生费用，", h("a", { href: "#/resources" }, "换一个"), "。"),
      h("details", {}, h("summary", {}, "更多"),
        h("p", { class: "hint" }, "想换的是 wishledger 自己的样子？", button("到“外观”里说", () => restyle(text.value), { class: "link" })),
        recordInput(null, notice.records_input,
        "许愿和解释应用时，平时只记大小和模型写的，不记发出去的全文。打开后，在一次许愿的“每次发出去的和模型写的”、一次解释的“发出去的和模型写的”里能看到。"))),
    recent, !query.get("app") && samples(shared.samples, apps, "现成的应用"), !query.get("app") && importing());
  return { changed: draw, title: "许愿" };
}

async function one(root, { id }) {
  const wish = Number(id);
  const costs = fromCosts();
  const reply = h("textarea", { rows: "3", maxlength: "10000", name: "reply" });
  let now;
  let unfollow;
  let seen;
  let stopped = false;
  const views = three(() => unfollow?.now());
  /** 做好了还没启用的：权限、设置、启用放在标签下面，就是应用页的那些。启用以后也留着，看得到结果。 */
  const enable = h("div", { class: "wish-enable" });
  let page = null;
  /** 标签上写着试到第几个 */
  let counted = "";
  /** 正在用的样子，和是哪个版本的 */
  let using = {};
  /** 觉得打算不对，点了停下来改 */
  let rethink = false;
  const begin = turns();

  /** 正在做的时候跟着进度；做完了就重画。 */
  function watch(w) {
    if (unfollow) return;
    busy(true);
    views.reset();
    counted = "";
    const code = codeNow();
    fill(views.code, code.node, h("p", { class: "hint" }, "只当文字，还没有检查，也没有运行。清单（它叫什么、要哪些权限）做好以后才看得到。"));
    now = wishNow(null,
      action("不是这样，停下来改", async () => {
        await run("cancel_wish", { wish });
        rethink = true;
        await draw();
      }));
    const waiting = h("p", { class: "wish-none" }, "写完以后，系统会拿几种情况逐个试，试完一个这里多一行。");
    fill(views.tried, waiting, now.tried);
    const plain = h("p", { class: "wish-none" });
    fill(views.look, plain, now.look);
    views.label("tried", "试过的");
    unfollow = follow(() => run("wish_progress", { wish, thinking: now.thinking(), code: views.at() === "code" ? code.ask() : null }), async (p) => {
      if (!p) return draw();
      now.update(p);
      plain.hidden = !!p.plan?.sketch?.length;
      plain.textContent = p.plan && !w.base ? "按它说的，没有界面。做好以后，这里写明什么时候运行、会做什么。" : "做好、检查通过以后，这里就是它真正的样子。";
      const own = (p.tried ?? []).filter((x) => x.name !== null);
      waiting.hidden = !!p.tried?.length;
      const bad = p.tried?.some((x) => x.state === "failed");
      const count = `${own.filter((x) => x.state === "passed").length}/${Math.max(p.to_try ?? 0, own.length)}`;
      const key = p.tried?.length ? `${count} ${bad}` : "";
      if (key !== counted) {
        counted = key;
        views.label("tried", "试过的", key && h("b", {}, count, bad && h("i", { class: "no", role: "img", "aria-label": "，有没通过的" }, " ×")));
      }
      if (views.at() === "code") code.update(p);
    });
  }

  async function draw() {
    const turn = begin();
    const w = await run("wish_status", { wish });
    if (stopped || turn.late()) return;
    if (w.status === "working") {
      watch(w);
    } else {
      unfollow?.();
      unfollow = undefined;
      busy(false);
    }
    // 现在装着同名的，也不是它做的那个
    const here = w.result && !w.uninstalled;
    const review = here && (await run("permissions", { app: w.result.app }).catch(() => null));
    const made = here && (await run("apps")).find((a) => a.app === w.result.app);
    // 在原处从进度换成成品
    const shown = here && !w.erased;
    const fresh = shown && made?.pending?.version === w.result.version;
    const beside = shown && (fresh || page);
    const active = shown && !beside && made?.active?.version === w.result.version && made.active.version;
    if (active && using.version !== active) {
      using = { version: active, view: made.ui && await run("app_view", { app: made.app, preview: false }).catch(() => null) };
    }
    // 做好以后启用、停用、换了版本，这一页也跟着变
    const drawn = JSON.stringify([w.status, w.messages, w.calls, w.erased, w.uninstalled, w.stuck, w.kept, w.over, w.plan, review, !!beside,
      made && [made.name, made.status, made.active?.version, made.pending?.version]]);
    if (stopped || turn.late()) return;
    if (drawn === seen) return page?.changed();
    seen = drawn;
    // 出错的原因里说过为什么接不下去，就不再说一遍
    const told = w.stuck && w.error?.includes(w.stuck);
    const afresh = h("p", {}, h("a", { href: `#/wish${w.base ? `?app=${encodeURIComponent(w.base.app)}` : ""}` }, "重新许愿"));
    const talk = h("ol", { class: "talk" }, w.messages.map((m) => h("li", { class: m.by === "user" ? "mine" : undefined },
      h("span", { class: "who" }, m.by === "user" ? "你" : "模型"), h("div", { class: "bubble" }, inlineOrBlock(m.text)))));
    if (shown) {
      views.label("tried", "试过的");
      fill(views.tried, tried(w.result));
      views.later("code", `${w.result.app} ${w.result.version}`, () => {
        const all = source({ app: w.result.app }, w.result.version);
        all.open = true;
        return [changesFrom(w), all];
      });
      if (beside && !page) fill(views.look, h("p", { class: "loading" }, "正在画它的样子…"));
      if (!beside) fill(views.look, using.view && active ? still(using.view, false)
        : h("p", { class: "wish-none" }, active && !made.ui ? "它没有界面，只在运行时做事。" : active ? "界面现在画不出来。" : "现在用的不是这一版。"));
    }
    refill(root, costs ?? h("a", { class: "back", href: "#/wish" }, "许愿"),
      h("h1", {}, w.base ? ["修改 ", u(w.base.app)] : "做一个新应用", " ", states(w)),
      fixOf(w),
      w.uninstalled && h("p", { class: "erased" }, "这个应用后来卸载了", !["installed", "working"].includes(w.status) && "，接不下去了；还想要的话重新许愿", "。",
        h("a", { href: `#/timeline?app=${encodeURIComponent((w.result ?? w.base).app)}` }, "看它做过什么")),
      w.erased && h("p", { class: "erased" }, `${ERASED}。时间、模型、花费和做出了哪个应用还在。`),
      shown && [headline(w, made, beside), views.node, notes(w, review)],
      talk,
      beside && enable,
      w.status === "working" && [now.node, views.node, now.more, action("取消", async () => {
        await run("cancel_wish", { wish });
        await draw();
      })],
      w.plan && w.status !== "working" && (shown
        ? h("details", {}, h("summary", {}, "写之前说的打算"), h("div", { class: "plan" }, planned(w.plan, "写之前说的，做出来的不一定一样")))
        : h("div", { class: "plan" }, planned(w.plan, "写之前说的"))),
      w.error && h("div", { class: "risk" }, h("strong", {}, "没有做成"), inlineOrBlock(w.error),
        told ? afresh : !w.stuck && !w.over && h("p", {}, "再试一次不行的话，可以", h("a", { href: "#/resources" }, "换一个模型"), "。")),
      w.stuck && !told && h("div", { class: "risk" }, h("strong", {}, "接不下去了"), h("p", {}, u(w.stuck)), afresh),
      w.kept && h("p", { class: "hint" }, `${w.kept}。`),
      again(w),
      w.result && !shown && [headline(w, made), notes(w, review), !w.erased && w.result.examples.length > 0 && h("section", {}, h("h2", {}, "它在这些情况下试过"), tried(w.result))],
      extras(w, review, action("删除这次许愿的内容…", async () => {
        const also = here && "做出来的应用不受影响。";
        if (await deleteContents({ wish }, "删除这次许愿的内容？", also)) await draw();
      }, { class: "danger-outline" }, "正在看有哪些内容…")));
    if (rethink && w.status === "cancelled") reply.focus();
    if (beside && !page) {
      page = await appPage(enable, { id: w.result.app, beside: (x) => fill(views.look, x) });
      if (stopped) page.stop?.();
    }
  }

  function again(w) {
    const text = { question: ["你的回答", "回答"], failed: ["补充说明（可以不填）", "再试一次"],
      impossible: ["换个说法，或补充说明", "再试一次"], cancelled: [rethink ? "哪里不对，想改成什么样？" : "补充说明（可以不填）", "接着做"] }[w.status];
    if (!text || w.erased || w.uninstalled || w.stuck) return null;
    return h("form", { onsubmit: (e) => e.preventDefault() }, spent(w), field(text[0], reply),
      h("div", { class: "buttons" }, action(w.over ? giveMore(w.over) : text[1], async () => {
        if (!(await agree())) return;
        const clear = handIn(reply);
        if (w.over) await run("more_for_wish", { wish, times: w.over.times, text: reply.value });
        else await run("reply_wish", { wish, text: reply.value });
        clear();
        rethink = false;
        await draw();
      }, { class: "primary", type: "submit" })));
  }

  await draw();
  return { title: "许愿", changed: draw, stop: () => { stopped = true; unfollow?.(); page?.stop?.(); busy(false); } };
}

/** 花到了上限：已经花了多少，点了才会接着花；没有做成的原因里说过就不再说。旁边接着改的那一页也用。 */
export const spent = (w) => w.over && !w.error?.includes("美元，到了上限") && h("p", {}, `已经花了约 ${w.over.spent.toFixed(2)} 美元，到了上限，已经停下。再给一份才会接着花；到了又会停下来问你。`);
export const giveMore = (over) => `再给 ${over.add} 美元，接着做`;

/**
 * 从写到做好，同一块地方换着看三样。做好了不替用户换：他选了哪个就停在哪个。
 * 权限、设置、启用不放进来，在下面直接列出。`onpick`：换了一样。
 */
function three(onpick) {
  const words = { look: "样子", tried: "试过的", code: "代码" };
  let pick = "look";
  let made = "";
  let build;
  const all = Object.fromEntries(Object.entries(words).map(([k, t]) => [k, h("div", { class: `wish-${k}`, role: "group", "aria-label": t, hidden: k !== pick })]));
  const bar = segments("看哪一样", "wish-look", Object.entries(words), pick, (v) => {
    pick = v;
    for (const [k, e] of Object.entries(all)) e.hidden = k !== v;
    fillLater();
    onpick();
  });
  /** 代码要另取，选了才取。 */
  function fillLater() {
    if (pick !== "code" || !build) return;
    fill(all.code, build());
    build = null;
  }
  return {
    node: h("section", { class: "wish-views", "aria-label": "它的样子、试过的和代码" }, bar, Object.values(all)),
    ...all,
    at: () => pick,
    label(key, ...text) {
      fill(bar.querySelector(`[value=${key}] + span`), text);
    },
    later(key, what, f) {
      if (made === what) return;
      [made, build] = [what, f];
      fillLater();
    },
    reset() {
      [made, build] = ["", null];
    },
  };
}

/** 做出来的是哪个应用，这个版本现在怎样。`beside`：启用的那一步就在下面，不再叫用户去别处。 */
function headline(w, made, beside) {
  const { app, version } = w.result;
  const page = h("a", { class: "button", href: `#/app/${encodeURIComponent(app)}` }, "看它的页面");
  const active = made?.active?.version === version;
  const on = active && made.status === "enabled";
  return h("section", { class: "wish-result" },
    h("div", { class: "app-top" }, made && tile(made), h("div", {}, h("h2", {}, made ? u(made.name, "name") : u(app)),
      h("p", { class: "hint" }, u(app, "id"), ` 版本 ${version}`, !w.uninstalled && (on ? "，正在用" : active ? "，已停用" : beside ? "，还没有启用，先看看" : "，没有在用")))),
    fixResult(w.result),
    !w.uninstalled && (!beside || active) && h("div", { class: "buttons wide" },
      on && made.ui ? h("a", { class: "button primary", href: opening(app) }, "打开") : page,
      h("a", { class: "button", href: `#/bench/${w.id}` }, "在旁边接着改")));
}

/** 启用前要留意的：权限变了、旧例子改了。 */
function notes(w, review) {
  const r = w.result;
  const changed = r.example_changes.filter((c) => c.before);
  const current = review?.version === r.version;
  return [
    current && review.risks.length > 0 && h("div", { class: "risk" }, h("strong", {}, "注意"), ul(review.risks.map((x) => u(x)))),
    current && review.changes.length > 0 && h("div", { class: "changes" },
      h("strong", {}, "权限和运行时间变了"), ul(review.changes.map(permission))),
    current && w.base && review.changes.length === 0 && h("p", {}, "权限和运行时间没有变。"),
    changed.length > 0 && h("div", { class: "risk" },
      h("strong", {}, `它改了或去掉了 ${changed.length} 个旧例子，看看是不是你要的`),
      changed.map((c) => h("details", {}, h("summary", {}, c.after ? "改了：" : "去掉了：", u(c.name)),
        c.old_result && (c.old_result.problems.length
          ? [h("p", {}, "同样的情况，新版本的做法不同："), block(c.old_result.problems.join("\n"))]
          : h("p", {}, "旧例子其实仍然通过。")),
        h("p", {}, "原来"), example(c.before),
        c.after && [h("p", {}, "现在"), example(c.after)]))),
  ];
}

/** 试过的例子：名称是模型写的，通过没有是系统试出来的。 */
const tried = (r) => (r.examples.length === 0 ? h("p", { class: "wish-none" }, "它没有例子。")
  : h("ul", { class: "rows tried" }, r.examples.map((e) => h("li", { class: "row" },
    h("span", { class: e.problems.length ? "no" : "yes", "aria-hidden": "true" }, e.problems.length ? "×" : "✓"),
    h("span", { class: "row-main" }, u(e.name)), e.problems.length > 0 && tag(["不通过", "bad"])))));

/** 不常看的：解释、代码、写了几次、删除。 */
function extras(w, review, remove) {
  const r = !w.uninstalled && w.result;
  const all = [
    r && review?.version === r.version && h("a", { class: "fold", href: explain(r.app) }, "让模型用大白话解释它"),
    r && w.erased && source({ app: r.app }, r.version),
    r && !w.erased && h("a", { class: "fold", href: `#/bench/${w.id}` }, "在旁边接着改"),
    calls(w),
    w.status !== "working" && !w.erased && may("delete_contents") && remove,
  ].filter(Boolean);
  return all.length > 0 && h("section", { "aria-labelledby": "wish-more" }, h("h2", { id: "wish-more" }, "更多"), h("div", { class: "folds" }, all));
}

function calls(w) {
  if (w.calls.length === 0) return null;
  return h("details", {}, h("summary", {}, h("span", {}, `问了模型 ${w.calls.length} 次`, w.costs.length > 0 && ["，共", total(w.costs)])),
    h("ol", { class: "plain calls" }, w.calls.map((c) => h("li", {}, time(c.time), " ", u(c.model ?? "未知模型"),
      c.problems.length ? [`：检查出 ${c.problems.length} 个问题`, block(c.problems.join("\n"), { max: 20 })] : ""))),
    !w.erased && sent("看每次发出去的和模型写的", () => run("wish_calls", { wish: w.id })));
}

/** 每次发出去的和模型写的；点开才去取。 */
export function sent(title, read) {
  const box = h("div", {});
  const text = (name, value) => value && h("details", {}, h("summary", {}, name), block(value, { max: 40 }));
  const load = async () => {
    const all = await read();
    const on = all.some((c) => !c.input_recorded && !c.missing) && (await run("wish_notice")).records_input;
    fill(box, h("ol", { class: "plain calls" }, all.map((c) => h("li", {}, time(c.time), " 发给 ", u(c.to), `，${size(c.bytes)}`,
      c.missing ? h("p", { class: "hint" }, "看不到内容：", u(c.missing))
        : !c.input_recorded && unrecorded(null, "许愿和解释应用", on),
      text("固定的说明", c.instructions), text("发出去的内容", c.content), text("模型写的", c.output),
      c.error && h("p", { class: "error-text" }, u(c.error))))));
  };
  fill(box, action(title, load, { class: "link" }));
  return box;
}
