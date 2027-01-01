// 许愿：新建与修改、告知内容会发给谁、进度、回答提问、取消、结果。

import { ApiError, run } from "/api.js";
import { action, block, button, confirm, empty, field, fill, h, handIn, inlineOrBlock, list as ul, refill, thenGo, toast, turns, u } from "/dom.js";
import { example, explain, opening, source } from "/apps.js";
import { deleteContents, ERASED, recordInput, size, unrecorded } from "/contents.js";
import { fromCosts } from "/costs.js";
import { carry as restyle } from "/looks.js";
import { follow, planned, wishNow } from "/progress.js";
import { busy } from "/effects.js";
import { may } from "/guest.js";
import { names as quoted, offered } from "/permissions.js";
import { samples } from "/samples.js";
import { importing } from "/saved.js";
import { tile } from "/icons.js";
import { changesFrom, fixOf, fixResult } from "/fix.js";
import { replace } from "/moves.js";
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
  let watched = false;
  /** 觉得打算不对，点了停下来改 */
  let rethink = false;
  const begin = turns();

  /** 正在做的时候跟着进度；做完了就重画。 */
  function watch() {
    if (unfollow) return;
    busy(true);
    now = wishNow(h("a", { class: "see-code", href: `#/bench/${wish}?look=code` }, "看它写的代码"),
      action("不是这样，停下来改", async () => {
        await run("cancel_wish", { wish });
        rethink = true;
        await draw();
      }));
    unfollow = follow(() => run("wish_progress", { wish, thinking: now.thinking() }), async (p) => {
      if (p) now.update(p);
      else await draw();
    });
  }

  async function draw() {
    const turn = begin();
    const w = await run("wish_status", { wish });
    if (stopped || turn.late()) return;
    if (w.status === "working") {
      watch();
      watched = true;
    } else {
      unfollow?.();
      unfollow = undefined;
      busy(false);
    }
    // 现在装着同名的，也不是它做的那个
    const here = w.result && !w.uninstalled;
    const review = here && (await run("permissions", { app: w.result.app }).catch(() => null));
    const made = here && (await run("apps")).find((a) => a.app === w.result.app);
    // 正看着时做好了、有界面可看的，换到旁边接着改的那一页；以后再来看这一页的留在这里
    if (watched && w.status === "installed" && made?.ui) return replace(`#/bench/${wish}`);
    // 做好以后启用、停用、换了版本，这一页也跟着变
    const drawn = JSON.stringify([w.status, w.messages, w.calls, w.erased, w.uninstalled, w.stuck, w.kept, w.over, w.plan, review,
      made && [made.name, made.status, made.active?.version, made.pending?.version]]);
    if (stopped || turn.late() || drawn === seen) return;
    seen = drawn;
    // 出错的原因里说过为什么接不下去，就不再说一遍
    const told = w.stuck && w.error?.includes(w.stuck);
    const afresh = h("p", {}, h("a", { href: `#/wish${w.base ? `?app=${encodeURIComponent(w.base.app)}` : ""}` }, "重新许愿"));
    refill(root, costs ?? h("a", { class: "back", href: "#/wish" }, "许愿"),
      h("h1", {}, w.base ? ["修改 ", u(w.base.app)] : "做一个新应用", " ", states(w)),
      fixOf(w),
      w.uninstalled && h("p", { class: "erased" }, "这个应用后来卸载了", !["installed", "working"].includes(w.status) && "，接不下去了；还想要的话重新许愿", "。",
        h("a", { href: `#/timeline?app=${encodeURIComponent((w.result ?? w.base).app)}` }, "看它做过什么")),
      w.erased && h("p", { class: "erased" }, `${ERASED}。时间、模型、花费和做出了哪个应用还在。`),
      h("ol", { class: "talk" }, w.messages.map((m) => h("li", { class: m.by === "user" ? "mine" : undefined },
        h("span", { class: "who" }, m.by === "user" ? "你" : "模型"), h("div", { class: "bubble" }, inlineOrBlock(m.text))))),
      w.status === "working" && [now.node, action("取消", async () => {
        await run("cancel_wish", { wish });
        await draw();
      })],
      w.plan && w.status !== "working" && h("div", { class: "plan" }, planned(w.plan, w.status === "installed" ? "写之前说的，做出来的不一定一样" : "写之前说的")),
      w.error && h("div", { class: "risk" }, h("strong", {}, "没有做成"), inlineOrBlock(w.error),
        told ? afresh : !w.stuck && !w.over && h("p", {}, "再试一次不行的话，可以", h("a", { href: "#/resources" }, "换一个模型"), "。")),
      w.stuck && !told && h("div", { class: "risk" }, h("strong", {}, "接不下去了"), h("p", {}, u(w.stuck)), afresh),
      w.kept && h("p", { class: "hint" }, `${w.kept}。`),
      again(w),
      w.result && result(w, review, made),
      extras(w, review, action("删除这次许愿的内容…", async () => {
        const also = here && "做出来的应用不受影响。";
        if (await deleteContents({ wish }, "删除这次许愿的内容？", also)) await draw();
      }, { class: "danger-outline" }, "正在看有哪些内容…")));
    if (rethink && w.status === "cancelled") reply.focus();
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
  return { title: "许愿", changed: draw, stop: () => { stopped = true; unfollow?.(); busy(false); } };
}

/** 花到了上限：已经花了多少，点了才会接着花；没有做成的原因里说过就不再说。旁边接着改的那一页也用。 */
export const spent = (w) => w.over && !w.error?.includes("美元，到了上限") && h("p", {}, `已经花了约 ${w.over.spent.toFixed(2)} 美元，到了上限，已经停下。再给一份才会接着花；到了又会停下来问你。`);
export const giveMore = (over) => `再给 ${over.add} 美元，接着做`;

/** 做出来的那个版本现在怎样，和接下来去哪里。没有要看过才能启用的，就不再叫用户去看权限。 */
function standing({ app, version }, made, together) {
  const page = (text, props) => h("a", { ...props, href: `#/app/${encodeURIComponent(app)}` }, text);
  if (made?.active?.version === version) {
    const on = made.status === "enabled";
    return [on ? "，正在用" : "，已停用", on && made.ui ? h("a", { class: "button primary", href: opening(app) }, "打开") : page("看它的页面", { class: "button" })];
  }
  if (made && made.pending?.version !== version) return ["，没有在用", page("看它的页面", { class: "button" })];
  return ["，还没有启用", page(together ? "去看权限和界面" : "去看权限和计划", { class: "button primary" })];
}

function result(w, review, made) {
  const r = w.result;
  const changed = r.example_changes.filter((c) => c.before);
  const current = review?.version === r.version;
  const [state, next] = standing(r, made, current && review.one_step);
  return [h("section", { class: "wish-result" },
    h("h2", {}, "做出来的应用"),
    fixResult(r),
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
    !w.erased && !w.uninstalled && changesFrom(w),
    h("div", { class: "result made" },
      h("div", { class: "app-top" }, made && tile(made), h("div", {}, h("strong", {}, made ? u(made.name, "name") : u(r.app)),
        h("p", { class: "hint" }, u(r.app, "id"), ` 版本 ${r.version}`, !w.uninstalled && state))),
      current && review.together && h("p", {}, "它要用", quoted(offered(review)), "（wishledger 附带的），下一步看过权限，一起启用。"),
      current && review.needs?.filter((n) => n.makers?.length > 0).map((n) => h("p", {}, "“", u(n.title), "”要由别的应用来做，还没有装。wishledger 附带的", quoted(n.makers), n.makers.length > 1 && "都", "能做，下一步带你去装。")),
      !w.uninstalled && h("div", { class: "buttons wide" }, next,
      h("a", { class: "button", href: `#/bench/${w.id}` }, "在旁边接着改")))),
  !w.erased && r.examples.length > 0 && h("section", {}, h("h2", {}, "它在这些情况下试过"),
    h("ul", { class: "rows tried" }, r.examples.map((e) => h("li", { class: "row" },
      h("span", { class: e.problems.length ? "no" : "yes", "aria-hidden": "true" }, e.problems.length ? "×" : "✓"),
      h("span", { class: "row-main" }, u(e.name)), e.problems.length > 0 && tag(["不通过", "bad"])))))];
}

/** 不常看的：解释、代码、写了几次、删除。 */
function extras(w, review, remove) {
  const r = !w.uninstalled && w.result;
  const all = [
    r && review?.version === r.version && h("a", { class: "fold", href: explain(r.app) }, "让模型用大白话解释它"),
    r && source({ app: r.app }, r.version),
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
