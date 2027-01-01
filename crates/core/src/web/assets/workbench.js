// 在应用旁边接着改：左边说话（手机上是从下面拉出来的一块），右边是应用。
//
// 说一句就是对现在的版本再许一次愿（核心的 wish/talk.rs）。右边只读地画，用的是用户存着的数据。
// 直接“启用”只在核心给了 `enable` 时才有，走的仍是 `agree_and_enable`；别的一律把原来的启用页（apps.js 的 `one`）
// 整个放在右边，一样也不少。改了什么由系统比出来，模型怎么说另写。
// 正在写的代码也放在右边（progress.js 的 `codeNow`），点了才取，只当文字，写好就换成应用。

import { run } from "/api.js";
import { armed, one as appPage, opening } from "/apps.js";
import { action, button, confirm, escape, fill, h, handIn, inlineOrBlock, message, raise, refill, toast, turns, u } from "/dom.js";
import { ERASED } from "/contents.js";
import { fixResult, linesBetween } from "/fix.js";
import { may } from "/guest.js";
import { icon, tile } from "/icons.js";
import { codeNow, follow, wishNow } from "/progress.js";
import { glide, pull, small } from "/touch.js";
import { still } from "/view.js";
import { agree, giveMore, spent } from "/wish.js";
import { permission, tag, time, total } from "/words.js";

const ended = { question: ["等你回答", "warn"], impossible: ["做不到", "bad"], failed: ["没有成功", "bad"], cancelled: ["你取消了", "off"] };
const quoted = (all) => all.map((x) => `“${x}”`).join("");
const how = { new: "多了", gone: "少了", changed: "变了：" };

/** 按核心给的位置在界面里找到那个部件；表单的一栏、分页的一页自己不是部件，标在装着它的上面。 */
function marksOn(view, places) {
  const marks = new Map();
  for (const p of places) {
    let on = view;
    let at = null;
    for (const key of p.at?.split("/").slice(1) ?? []) {
      on = on?.[key];
      if (on && typeof on === "object" && typeof on.type === "string" && on.type !== "column") at = on;
    }
    if (at) marks.set(at, true);
  }
  return marks;
}

export async function show(root, { id, query }) {
  const from = Number(id);
  const say = h("textarea", { rows: "1", maxlength: "10000", name: "say", "aria-label": "还想改什么" });
  say.addEventListener("input", () => {
    say.rows = 1;
    while (say.scrollHeight > say.clientHeight && say.rows < 6) say.rows += 1;
  });
  const flow = h("div", { class: "bench-flow" });
  const form = h("div", { class: "bench-say" });
  const foot = h("div", { class: "bench-foot" });
  const fold = h("button", { type: "button", class: "bench-fold", onclick: () => folded(!side.hasAttribute("data-down")) });
  const side = h("section", { class: "bench-side", "aria-label": "接着说" }, fold, flow, form);
  const top = h("div", { class: "bench-top" });
  const body = h("div", { class: "bench-body" });
  const stage = h("section", { class: "bench-stage", "aria-label": "应用" }, top, body);
  const head = h("header", { class: "bench-head" });
  fill(root, head, h("div", { class: "bench" }, side, stage));

  let talk;
  let apps = [];
  /** 右边看哪一样：new、now、lines，正在写时还有 code */
  let pick = query.get("look") === "code" ? "code" : "new";
  /** 右边现在放着什么，没变就不重画 */
  let shown;
  /** 放在右边的启用页 */
  let page = null;
  let compared = { key: null };
  let working = null;
  let stopped = false;
  let seen;
  const begin = turns();

  /** 手机上收起说话的一块，看整个应用。 */
  function folded(down) {
    side.toggleAttribute("data-down", down);
    fill(fold, down ? "接着说" : "收起");
    fold.setAttribute("aria-expanded", String(!down));
  }
  folded(pick === "code" && small());
  pull(side, () => (side.hasAttribute("data-down") ? null : side), (box) => {
    folded(true);
    glide(box, "none");
  });
  // 说话的一块盖着多高，应用就在下面让出多高
  const tall = new ResizeObserver(() => root.style.setProperty("--panel", `${side.offsetHeight}px`));
  tall.observe(side);
  const narrow = matchMedia("(max-width: 760px)");
  const place = () => (small() ? side : stage).append(foot);
  narrow.addEventListener("change", place);
  place();

  const last = () => talk.wishes.at(-1);
  /** 最近做出来的一次。 */
  const made = () => talk.wishes.findLast((w) => w.result && !w.uninstalled);
  const name = () => u(apps.find((a) => a.app === talk.app)?.name ?? talk.app ?? "", "name");
  const busy = () => last().status === "working";

  /** 正在写的那次的进度；换成了下一次就重新跟。 */
  function watch() {
    const w = last();
    if (working?.id === w.id && w.status === "working") return;
    working?.stop();
    working = null;
    if (w.status !== "working") return;
    const now = wishNow(button("看它写的代码", () => look("code"), { class: "link see-code" }),
      action("不是这样，停下来改", async () => {
        await run("cancel_wish", { wish: w.id });
        await draw(true);
        say.focus();
      }));
    const code = codeNow();
    const stop = follow(() => run("wish_progress", { wish: w.id, thinking: now.thinking(), code: pick === "code" ? code.ask() : null }), async (p) => {
      if (!p) return draw();
      now.update(p);
      if (pick === "code") code.update(p);
    });
    working = { id: w.id, node: now.node, code: code.node, stop };
  }

  async function draw(must = false) {
    const turn = begin(must === true);
    const next = await run("wish_talk", { wish: from });
    const all = await run("apps");
    if (stopped || turn.late()) return;
    [talk, apps] = [next, all];
    watch();
    const m = made();
    // 和这一版的上一版比；上一版是没有启用过的也行
    const key = m?.base && [m.result.app, m.base.version, m.result.version, talk.pending, talk.active].join(" ");
    if (key && compared.key !== key) {
      const r = await run("look_changes", { app: m.result.app, from: m.base.version, to: m.result.version })
        .catch((e) => ({ error: message(e) }));
      compared = { key, version: m.result.version, ...r };
    }
    await turn.free();
    if (stopped || turn.late()) return;
    turn.drawn();
    const now = JSON.stringify([talk, compared, apps.find((a) => a.app === talk.app)]);
    if (must !== true && now === seen) return page?.changed();
    seen = now;
    const app = apps.find((a) => a.app === talk.app);
    fill(head, h("a", { class: "back", href: "#/wish" }, "许愿"),
      h("h1", {}, talk.app ? name() : "做一个新应用"),
      h("p", { class: "hint" }, talk.costs.length > 0 && ["一共花了 ", total(talk.costs), "，"],
        h("a", { href: `#/wish/${last().id}` }, "看这一次的全部")));
    const near = flow.scrollHeight - flow.scrollTop - flow.clientHeight < 60;
    refill(flow, talk.wishes.map((w) => turnOf(w, w === m)), queue());
    if (near) flow.scrollTop = flow.scrollHeight;
    talking();
    await right(app);
  }

  /** 一次许愿：你说的、怎么样了。 */
  function turnOf(w, newest) {
    return [
      w.erased && h("p", { class: "hint" }, ERASED),
      w.messages.filter((m) => m.by === "user" || !w.result && m !== w.messages.at(-1)).map((m) => (m.by === "user"
        ? h("div", { class: "bench-me" }, inlineOrBlock(m.text))
        : h("div", { class: "bench-said" }, h("small", {}, "模型说"), inlineOrBlock(m.text)))),
      w.status === "working" && working && [working.node, action("取消", async () => {
        await run("cancel_wish", { wish: w.id });
        await draw(true);
      })],
      w.result && (newest ? card(w) : h("p", { class: "hint" }, `做出了版本 ${w.result.version}`)),
      w.result && newest && asking(w),
      ended[w.status] && (w === last() ? stuck(w) : h("p", { class: "hint" }, ended[w.status][0])),
    ];
  }

  /** 停在这里的一次：为什么，接下来能做什么。 */
  function stuck(w) {
    const said = w.messages.at(-1);
    return h("div", { class: "bench-box" },
      h("div", { class: "bench-line" }, h("strong", {}, { question: "先问你一句", cancelled: "停下了" }[w.status] ?? "这次没有做成"), tag(ended[w.status])),
      said?.by === "llm" && h("div", { class: "bench-said" }, h("small", {}, "模型说"), inlineOrBlock(said.text)),
      w.error && inlineOrBlock(w.error),
      w.stuck && h("p", { class: "hint" }, u(w.stuck)),
      w.kept && h("p", { class: "hint" }, `${w.kept}。`),
      spent(w),
      w.status !== "question" && !w.stuck && !w.erased && !w.uninstalled && h("div", { class: "buttons" }, action(w.over ? giveMore(w.over) : "再试一次", async () => {
        if (!(await agree())) return;
        if (w.over) await run("more_for_wish", { wish: w.id, times: w.over.times, text: "" });
        else await run("reply_wish", { wish: w.id, text: "" });
        await draw(true);
      })));
  }

  /** 做好的那一版：系统比出来改了什么，模型说的另写。 */
  function card(w) {
    const r = w.result;
    const on = { [talk.active]: ["正在用", "on"], [talk.pending]: talk.enable ? ["还没启用", "new"] : ["要你确认", "warn"] }[r.version];
    const c = compared.version === r.version ? compared : null;
    const said = !w.erased && w.messages.at(-1);
    return h("div", { class: "bench-box" },
      h("div", { class: "bench-line" }, h("strong", {}, w.base ? `版本 ${r.version} 改好了` : `版本 ${r.version} 做好了`), on && tag(on)),
      c && differences(c, w),
      fixResult(r),
      said?.by === "llm" && h("div", { class: "bench-said" }, h("small", {}, "模型说"), inlineOrBlock(said.text)),
      !busy() && h("div", { class: "buttons" },
        w.base && button("换回以前的…", () => choose(r.app), { needs: "rollback" }),
        w.base && button("看改了哪几行", () => look("lines"))));
  }

  /** 多要了权限的：替用户写好一句话，由他改了再发。 */
  function asking(w) {
    if (!less() || talk.pending !== w.result.version) return null;
    const names = quoted(talk.asks_more);
    return h("div", { class: "bench-box" },
      h("strong", {}, "不想多给权限？"),
      h("p", {}, "它比正在用的版本多要了", u(names), "。可以让它换个做法，或换回以前的。"),
      h("div", { class: "buttons" }, less()));
  }

  function less() {
    const more = talk.asks_more ?? [];
    if (more.length === 0 || busy()) return null;
    return button(more.length > 1 ? "改成不用这些权限的做法" : "改成不用这项权限的做法", () => {
      const words = `不要用${quoted(more)}的权限，换一种做法；做不到的部分先不做。`;
      if (!say.value.includes(words)) say.value = [say.value.trimEnd(), words].filter(Boolean).join("\n");
      folded(false);
      say.dispatchEvent(new Event("input", { bubbles: true }));
      say.focus();
    });
  }

  function differences(c, w) {
    if (c.error) return h("p", { class: "error-text" }, u(c.error));
    const signs = { new: "+", gone: "−", changed: "~" };
    const line = (sign, ...what) => h("li", {}, h("span", { "aria-hidden": "true", class: `sign-${{ "+": "new", "−": "gone" }[sign] ?? "same"}` }, sign), h("span", {}, what));
    return [
      h("ul", { class: "bench-changes", "aria-label": `和版本 ${c.from} 比` },
        c.places.map((p) => line(signs[p.how], how[p.how], u(p.what), p.name && ["“", u(p.name), "”"])),
        c.more > 0 && line("~", `还有 ${c.more} 处`),
        c.places.length === 0 && !c.not_drawn && line(c.same ? "=" : "~", c.same ? "打开时看起来一样" : "只有排列变了"),
        c.others.map((x) => line("~", permission(x))),
        c.others.length === 0 && line("=", "权限、设置和运行时间没有变"),
        line("=", "你存的数据没有动")),
      c.canvas && h("p", { class: "hint" }, "画布里面画了什么，系统比不出来，请自己看一眼。"),
      c.not_drawn && h("p", { class: "hint" }, "界面没有比：", u(c.not_drawn)),
      c.old_examples.length > 0 && h("div", { class: "risk" },
        h("strong", {}, `它改了或去掉了 ${c.old_examples.length} 个旧例子`), h("p", {}, u(c.old_examples.join("、")), "。"),
        h("a", { href: `#/wish/${w.id}` }, "看改成了什么")),
    ];
  }

  /** 写的时候说的，还排着。 */
  function queue() {
    if (talk.waiting.length === 0) return null;
    const idle = !busy() && last().status !== "question";
    return h("div", { class: "bench-box" },
      h("div", { class: "bench-line" }, h("strong", {}, busy() ? "写完接着做" : "先停着，没有做"), h("span", { class: "hint" }, `${talk.waiting.length} 句`)),
      h("ul", { class: "bench-queue" }, talk.waiting.map((x) => h("li", {}, h("span", {}, u(x.text)),
        action("撤回", async () => {
          await run("unsay_next", { wish: from, said: x.id });
          await draw(true);
        }, { class: "link", "aria-label": `撤回：${escape(x.text)}` })))),
      idle && talk.app && !last().uninstalled && h("div", { class: "buttons" }, action("接着做", async () => {
        if (!(await agree())) return;
        await run("say_next", { wish: last().id, text: "" });
        await draw(true);
      })));
  }

  /** 输入框。同一个节点一直用着，写到一半的不会丢。 */
  function talking() {
    const w = last();
    const reply = ["question", "failed", "impossible", "cancelled"].includes(w.status) && !w.stuck && !w.over && !w.erased;
    if (w.uninstalled || !reply && !busy() && !talk.app) {
      return fill(form, h("p", { class: "hint" }, w.uninstalled ? "这个应用已经卸载，接不下去了。" : w.over ? "点上面的按钮接着做，或者" : "接不下去了。", h("a", { href: "#/wish" }, "重新许愿")));
    }
    say.placeholder = busy() ? "想到什么先说，写完接着做" : w.status === "question" ? "你的回答" : "还想改什么";
    if (form.contains(say)) return;
    const send = action(icon("up"), async () => {
      if (!say.value.trim()) return say.focus();
      if (!(await agree())) return;
      // 等的时候可能变了：按现在的来
      const now = last();
      const answer = ["question", "failed", "impossible", "cancelled"].includes(now.status) && !now.stuck && !now.over && !now.erased;
      const clear = handIn(say);
      await run(answer ? "reply_wish" : "say_next", { wish: now.id, text: say.value });
      clear();
      say.rows = 1;
      await draw(true);
      flow.scrollTop = flow.scrollHeight;
    }, { type: "submit", class: "round", "aria-label": "说给模型" }, "正在交给模型…");
    fill(form, h("form", { onsubmit: (e) => e.preventDefault() }, say, send),
      h("p", { class: "hint" }, "会交给模型，可能产生费用。做好后先给你看，点了才启用。"));
  }

  function look(what) {
    pick = what;
    right(apps.find((a) => a.app === talk.app)).catch((e) => fill(body, h("p", { class: "error-text" }, message(e))));
    if (small()) folded(true);
    if (what === "code") working?.stop.now();
  }

  /** 右边：新的、正在用的、改了哪几行；要确认的是原来的启用页。 */
  async function right(app) {
    const m = made();
    const fresh = !!app && talk.pending !== null;
    // 不能在旁边启用的，整个换成启用页
    const asks = fresh && !talk.enable;
    const lines = !!m?.base && m.result.app === app?.app;
    if (pick === "code" && !busy()) {
      // 写好了，或停下了：换成应用，手机上把说话的一块放出来
      pick = "new";
      if (small()) folded(false);
    }
    if (pick === "lines" && !lines || pick === "now" && !(fresh && talk.active !== null)) pick = "new";
    const mode = [app?.app, app?.ui, pick, asks, talk.pending, talk.active, talk.enable, m?.result.version, compared.key, pick === "code" && last().id].join(" ");
    drawTop(app, { fresh, asks, lines });
    drawFoot(app, asks);
    if (mode === shown) return page?.changed();
    shown = mode;
    page?.stop?.();
    page = null;
    if (pick === "code") return fill(body, working.code);
    if (!app) return fill(body, h("p", { class: "bench-none" }, last().uninstalled ? "应用已经卸载。" : "做好了，在这里先给你看。"));
    if (pick === "lines") {
      return fill(body, h("p", { class: "hint" }, `版本 ${m.result.version} 和版本 ${m.base.version} 比。由系统比出来的。`),
        await linesBetween(app.app, m.base.version, m.result.version));
    }
    if (pick === "new" && asks) {
      const box = h("div", { class: "bench-page" });
      fill(body, box);
      // 要看清了再决定：说话的一块先让开
      if (small()) folded(true);
      page = await appPage(box, { id: app.app });
      if (stopped || shown !== mode) page.stop?.();
      return;
    }
    const preview = pick === "new" && fresh;
    if (!(preview || talk.active !== null) || !app.ui) return fill(body, h("p", { class: "bench-none" }, "它没有界面，只在运行时做事。"));
    try {
      const view = await run("app_view", { app: app.app, preview });
      if (shown !== mode) return;
      const marks = preview && compared.version === view.version ? marksOn(view.view, compared.places ?? []) : null;
      fill(body, still(view, preview, marks && ((v) => marks.has(v))));
    } catch (e) {
      if (shown !== mode) return;
      fill(body, h("div", { class: "risk" }, h("strong", {}, "界面画不出来"), h("p", {}, u(message(e)))));
      if (preview) fill(foot);
    }
  }

  function drawTop(app, { fresh, asks, lines }) {
    const code = busy() && ["code", "写的代码"];
    if (!app && !code) return fill(top);
    const ways = !app ? [["new", "样子"], code] : [
      ["new", asks ? "启用它" : fresh ? `版本 ${talk.pending}，新的` : "正在用的"],
      fresh && talk.active !== null && ["now", `版本 ${talk.active}，正在用`],
      lines && ["lines", "改了哪几行"],
      code,
    ].filter(Boolean);
    // 手机上四样放不下长的
    const brief = ways.length > 3 && small();
    if (brief) [ways[0][1], ways[1][1]] = [asks ? "启用它" : "新的", "正在用的"];
    fill(top, [h("div", { class: "bench-line" }, app && tile(app), h("div", {}, h("strong", {}, app ? name() : "新应用"),
      h("p", { class: "hint" }, pick === "code" ? "写到一半的代码，只当文字" : !app ? "还在写" : pick === "lines" ? "只看，不会改" : fresh && !asks && pick === "new" ? "用的是你存着的数据，这里点不了" : asks && pick === "new" ? "看过、同意了才启用" : "只看；要用就打开它"))),
    ways.length > 1 && h("div", { class: "segments", role: "radiogroup", "aria-label": "看哪一样" }, ways.map(([v, text]) => h("label", {},
      h("input", { type: "radio", name: "bench-look", value: v, checked: v === pick, onchange: () => look(v) }), h("span", {}, text))))]);
  }

  function drawFoot(app, asks) {
    if (pick === "code") return fill(foot, h("p", {}, "还没有检查，也没有运行。通过检查才换成应用给你看。"));
    if (!app || asks && pick !== "new") return fill(foot, asks && talk.look_first && h("p", {}, u(talk.look_first), "。"));
    // 手机上说话的一块收着，在露出来的一条上也放一个
    if (asks) {
      const b = less();
      return fill(foot, b && h("div", { class: "bench-down" }, b));
    }
    if (talk.pending === null) {
      return fill(foot, talk.active !== null && [h("p", {}, `正在用版本 ${talk.active}`), app.ui && app.status === "enabled" && h("a", { class: "button", href: opening(app.app) }, "打开")]);
    }
    if (!may("agree_and_enable")) return fill(foot, h("p", {}, "要在那台设备上启用。"));
    const { pending, active, enable } = talk;
    fill(foot, h("p", {}, h("strong", {}, "权限没有变。"), `启用前，继续用版本 ${active}。`),
      pick === "new" && armed(action(`启用版本 ${pending}`, async () => {
        await run("agree_and_enable", { app: app.app, seen: enable });
        toast(`版本 ${pending} 启用了`);
        await draw(true);
      }, { class: "primary", needs: "agree_and_enable" }, "正在启用…")));
  }

  /** 换回哪一版：先列出来，选了再说清会怎样。 */
  async function choose(app) {
    const all = await run("versions", { app });
    const words = new Map(talk.wishes.filter((w) => w.result).map((w) => [w.result.version, w.messages.findLast((x) => x.by === "user")?.text]));
    const d = h("dialog", { "aria-labelledby": "back-title" }, h("h2", { id: "back-title" }, "换回哪一版"),
      h("ul", { class: "bench-versions" }, all.map((v) => {
        const now = v.version === (talk.pending ?? talk.active);
        return h("li", {}, h("span", { class: "bench-number", "aria-hidden": "true" }, v.version),
          h("div", {}, h("strong", {}, u((words.get(v.version) ?? `版本 ${v.version}`).slice(0, 60))), h("p", { class: "hint" }, time(v.installed_at))),
          v.active && tag(["正在用", "on"]), v.pending && tag(["待启用", "new"]),
          !now && button("换回", () => { d.close(); back(app, v).catch((e) => toast(message(e))); }, { "aria-label": `换回版本 ${v.version}` }));
      })),
      h("div", { class: "buttons" }, button("先不换", () => d.close(), { autofocus: true })));
    raise(d);
  }

  async function back(app, v) {
    if (v.active) {
      // 正在用的没有动过：不要待启用的就是了
      const yes = await confirm({ title: `不要版本 ${talk.pending}，继续用版本 ${v.version}？`,
        body: h("p", {}, "不要的那一版还在版本列表里，以后也能换回去。"), ok: "继续用它" });
      if (!yes) return;
      await run("discard_pending", { app, version: talk.pending });
    } else {
      const c = await run("check_rollback", { app, version: v.version });
      const yes = await confirm({ title: `换回版本 ${v.version}？`, body: [
        h("p", {}, c.at_once ? "它启用过，权限也没有变：换了马上就用。" : [u(c.why), "。现在用的不受影响，直到你启用它。"]),
        h("p", {}, c.data === 0 ? "只换应用，它没有存着数据。"
          : [`只换应用，你存的 ${c.data} 条数据都留着。`, c.newer > 0 && `其中 ${c.newer} 条是现在的版本装上以后存的或改的，旧版本可能认不全。`])],
      ok: `换回版本 ${v.version}` });
      if (!yes) return;
      await run("rollback", { app, version: v.version });
      if (c.at_once) toast(`换回版本 ${v.version} 了`);
    }
    pick = "new";
    await draw(true);
  }

  await draw(true);
  // 放进页面、有了高度以后，先看最近说的
  const settle = new ResizeObserver(() => {
    if (flow.clientHeight === 0) return;
    flow.scrollTop = flow.scrollHeight;
    settle.disconnect();
  });
  settle.observe(flow);
  return {
    title: "接着改",
    changed: () => draw(),
    stop: () => {
      stopped = true;
      working?.stop();
      page?.stop?.();
      tall.disconnect();
      settle.disconnect();
      narrow.removeEventListener("change", place);
    },
  };
}
