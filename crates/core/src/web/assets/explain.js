// 解释应用：系统确认的事实、模型的说法和代码对照着看，也能接着问。
// 模型的话只在这里显示，不出现在确认权限和批准的地方。

import { run } from "/api.js";
import { action, block, button, empty, exact, fill, h, inlineOrBlock, list as ul, message, toast, u } from "/dom.js";
import { deleteContents } from "/contents.js";
import { doing, follow, set } from "/progress.js";
import { failedRun } from "/fix.js";
import { may } from "/guest.js";
import { risks, tightened } from "/permissions.js";
import { permissionParts, tag, time, total } from "/words.js";
import { carry, sent } from "/wish.js";

const undoWords = { nothing: ["只是看", "plain"], yes: ["能撤销", "on"], no: ["不能撤销", "warn"], depends: ["不一定能撤销", "warn"] };

const suggestions = (manifest) => [
  "它会不会删除或改动我的文件？",
  "它会把什么发到网上？",
  manifest.triggers?.length > 0 ? "我想改成每周只运行一次，该怎么说？"
    : manifest.ui && "我想在它的界面里多显示一点东西，该怎么说？",
].filter(Boolean);

/** 换了版本要整页重来，写到一半的问题留到重来以后。 */
let kept = null;

/** 全部取到才返回：中间出错或变了，屏幕上的仍是原来完整的一份。 */
const load = async (app) => ({
  info: await run("explanations", { app }),
  review: await run("permissions", { app }),
  recent: await run("timeline", { app, limit: 3, attention_first: false }),
});

export async function show(root, { id: app, reload }) {
  // 屏幕上画的就是这一份；发出去的 `to` 和版本也取自它，对不上时由核心拒绝
  let { info, review, recent } = await load(app);
  const p = await run("package", { app, version: info.version });
  const facts = h("section", { class: "facts-known", "aria-labelledby": "facts-title" });
  const version = h("p", { class: "meta" });
  const code = codePane(p.sources, () => drawPicked());
  const says = h("section", { class: "says-model", "aria-labelledby": "says-title" });
  const talk = h("div", { class: "answers" });
  const question = h("textarea", { rows: "2", maxlength: "2000", name: "question", "aria-labelledby": "ask-title", placeholder: "如：它会不会删除我的文件？" });
  if (kept?.app === app) question.value = kept.text;
  kept = null;
  const about = h("p", { class: "hint", role: "status" });
  let seen = [];
  let turn = 0;

  const lines = (ranges) => ranges.map((r) => code.name(r)).join("、");
  /** 点了标出对应的代码。 */
  const see = (ranges) => ranges.length > 0
    && button(lines(ranges), (e) => code.mark(ranges, e.currentTarget), { class: "link lines", "aria-label": `在代码里标出${lines(ranges)}` });
  /** 一段解释：点哪里都行，正在选字时不算。 */
  const passage = (title, text, ranges) => h("li", {
    class: ranges.length ? "passage" : undefined,
    onclick: (e) => {
      if (ranges.length && !e.target.closest("button") && getSelection().isCollapsed) code.mark(ranges, e.currentTarget.querySelector("button"));
    },
  }, title && h("strong", {}, title), " ", see(ranges), h("div", {}, inlineOrBlock(text)));

  /** 最近一次；没有答成而以前有答成的，就显示以前的，`again` 是这一次。 */
  const of = (test) => {
    const all = info.explanations.filter(test);
    const last = all.at(-1);
    const good = all.filter((x) => x.status === "done").at(-1);
    return last && last.status !== "done" && good ? { shown: good, again: last } : { shown: last };
  };
  const shown = ({ shown: x, again }) => x && [
    again && (again.status === "working"
      ? [h("p", { class: "hint" }, "正在重新问模型，下面是上一次的。"), waiting()]
      : h("div", { class: "risk" }, h("strong", {}, "这次没有答成，下面是上一次的"), inlineOrBlock(again.error ?? ""))),
    byline(x), answer(x)];
  const kind = (x) => (typeof x.ask === "string" ? x.ask : "question");

  const now = saying(app);

  /** 返回有没有发出去：看过之后换了模型服务或版本就没有，换成现在的给用户重新看。 */
  async function ask(what) {
    (what.question ? talk : says).append(now.node);
    now.start();
    try {
      await run("explain", { app, version: info.version, to: info.to, ask: what });
    } catch (e) {
      now.stop();
      if (e.code !== "stale") throw e;
      toast(message(e));
      await draw(true);
      return false;
    }
    now.stop();
    await draw(true);
    return true;
  }

  function byline(x) {
    return h("p", { class: "meta" }, time(x.started), x.model && h("span", {}, u(x.model)), x.cost && h("span", {}, "花费", total([x.cost])));
  }

  /** 不是这一页发出去的，如刷新过：跟着进度，说完了重画。 */
  function waiting() {
    now.start(() => draw(true));
    return now.node;
  }

  /** 模型说的一次，连同系统核对出的问题。 */
  function answer(x) {
    if (x.status === "working") return waiting();
    const s = x.said;
    return [
      x.error && h("div", { class: "risk" }, h("strong", {}, "没有答成"), inlineOrBlock(x.error)),
      x.problems.length > 0 && h("div", { class: "risk" }, h("strong", {}, x.plain ? "格式不对" : "系统核对过，这些对不上"), ul(x.problems.map((t) => u(t)))),
      s?.warnings.length > 0 && h("div", { class: "risk" },
        h("strong", {}, "它提醒：代码里有想影响解释的文字"), ul(s.warnings.map((t) => u(t)))),
      s?.summary && h("div", { class: "summary" }, inlineOrBlock(s.summary)),
      s?.sections.length > 0 && h("ol", { class: "passages rows" }, s.sections.map((p) => passage(u(p.title), p.text, p.lines))),
      s?.permissions.length > 0 && h("details", {}, h("summary", {}, `它拿这些权限做什么（${s.permissions.length} 样）`),
        h("ul", { class: "passages" }, s.permissions.map((p) => passage(u(p.name, "id"), p.text, p.lines)))),
      x.plain && block(x.plain, { max: 60 }),
      s?.change && h("div", { class: "changes" }, h("strong", {}, "想改的话，可以这样说"), h("p", {}, u(s.change)),
        h("p", {}, button("带到许愿里", () => carry(app, s.change)), h("span", { class: "hint" }, " 带过去后由你看过再发。"))),
      x.status !== "working" && sent(`看发出去的和模型写的`, () => run("explanation_call", { explanation: x.id })),
    ];
  }

  function drawSays() {
    const overview = of((x) => kind(x) === "overview");
    const changes = of((x) => kind(x) === "changes" && x.from === info.from);
    const can = info.to !== null;
    const start = (what, text, props) => can && action(text, () => ask(what), props, "正在问模型…");
    // 会发给谁、可能花钱：紧挨着要发出去的按钮，只写一处
    const notice = h("p", { class: "hint to-whom" }, u(info.notice), " ", h("a", { href: "#/resources" }, "换一个"));
    const working = (overview.again ?? overview.shown)?.status === "working";
    // 还没有一份完整的解释：按钮就在这里；有了以后，再问一次的在“更多”里
    const good = overview.shown?.status === "done";
    fill(says,
      h("h2", { id: "says-title" }, "模型的说法 ", tag(["可能有错，以上面的为准", "warn"])),
      !can && h("div", {}, h("p", {}, u(info.notice)), h("p", { class: "buttons" }, h("a", { class: "button primary", href: "#/resources" }, "去设置模型"))),
      overview.shown ? shown(overview) : can && h("p", {}, "用大白话说说它做什么、一步步怎么做。点了才会发出去。"),
      can && !good && [notice, !working && h("div", { class: "buttons" }, start("overview", overview.shown ? "重新解释" : "解释这个应用", { class: "primary" }))],
      changes.shown && h("section", { class: "says-changes" }, h("h2", {}, `和版本 ${info.from} 比改了哪里`), shown(changes)));
    fill(whom, can && (good ? notice : h("p", { class: "hint" }, "你问的话也发给上面写的模型服务，可能产生费用。")));
    fill(rest, can && good && !working && start("overview", "重新解释"),
      can && info.from !== null && start("changes", changes.shown ? "重新比较" : `只说和版本 ${info.from} 比改了哪里`),
      info.explanations.length > 0 && may("delete_contents") && action("删除这些解释…", async () => {
        if (await deleteContents({ explanations: { app, version: info.version } }, "删除对这个版本的解释？", "问过的问题也一起删。应用不受影响。")) await draw(true);
      }, { class: "danger-outline" }, "正在看有哪些内容…"));
    restBox.hidden = !rest.firstChild;
    fill(again, can && rest.querySelector("button:not(.danger-outline)") && "再问一次也会发给上面写的模型服务，可能产生费用。");
    const asked = info.explanations.filter((x) => kind(x) === "question");
    fill(talk, asked.map((x) => {
      const q = x.ask.question;
      return h("article", { class: "answer" },
        h("h3", {}, "你问", q.lines && ["（", see([q.lines]), "）"], "：", inlineOrBlock(q.text)), byline(x), answer(x));
    }));
    form.hidden = !can;
  }

  function drawPicked() {
    const r = code.picked();
    fill(about, r ? ["问的是", code.name(r), "。", button("不限这几行", () => code.pick(null), { class: "link" })]
      : "也可以先在代码里点一行，再点另一行，选中一段来问。");
  }

  const send = action("问", async () => {
    if (!question.value.trim()) {
      question.focus();
      toast("先写下你想问什么");
      return;
    }
    const asked = { text: question.value, lines: code.picked() };
    if (!(await ask({ question: asked }))) return;
    // 边说边显示，没说完时可能已经在写下一个问题、选别的行了：只清掉问过的
    if (question.value === asked.text) question.value = "";
    if (JSON.stringify(code.picked()) === JSON.stringify(asked.lines)) code.pick(null);
    talk.lastElementChild?.scrollIntoView({ block: "nearest" });
  }, { class: "primary", type: "submit" }, "正在问模型…");
  code.onask = () => {
    if (!question.value.trim()) question.value = "这几行在做什么？";
    form.scrollIntoView({ block: "nearest" });
    send.querySelector("button").focus({ preventScroll: true });
  };
  const whom = h("div", {});
  const rest = h("div", { class: "folds" });
  const again = h("p", { class: "hint" });
  const restBox = h("section", { "aria-labelledby": "explain-more" }, h("h2", { id: "explain-more" }, "更多"), rest, again);
  const form = h("form", { class: "ask", "aria-labelledby": "ask-title", onsubmit: (e) => e.preventDefault() },
    h("h2", { id: "ask-title" }, "接着问"), question, about, whom,
    h("div", { class: "buttons" }, send,
      button("拿这句话去改应用", () => {
        if (question.value.trim()) carry(app, question.value.trim());
        else question.focus();
      })),
    ul(suggestions(p.manifest).map((t) => button(t, () => { question.value = t; question.focus(); }, { class: "link" })), "plain"));

  async function draw(force) {
    // 正在等结果时不动，做完自己会重画
    const busy = () => force !== true && root.querySelector("button:disabled");
    if (busy()) return;
    const mine = ++turn;
    const now = await load(app);
    if (mine !== turn || busy()) return;
    if (now.info.version !== p.manifest.version) {
      kept = { app, text: question.value };
      reload();
      return;
    }
    ({ info, review, recent } = now);
    drawChanged();
  }

  /** 只重画变了的：设置变了、又运行了，“系统确认的”也跟着变。 */
  function drawChanged() {
    const now = [[info.permissions, info.usage, review, recent], info.pending, [info.to, info.notice, info.explanations]]
      .map((x) => JSON.stringify(x));
    if (now[0] !== seen[0]) drawFacts(facts, app, info, review, recent, see);
    if (now[1] !== seen[1]) fill(version, h("span", {}, "应用 ID：", u(info.app, "id")), h("span", {}, `版本 ${info.version}`), info.pending && tag(["还没有启用", "new"]));
    if (now[2] !== seen[2]) drawSays();
    seen = now;
  }

  fill(root,
    h("a", { class: "back", href: `#/app/${encodeURIComponent(app)}` }, u(info.name)),
    h("header", { class: "app-head" }, h("h1", {}, "解释：", u(info.name)), version),
    h("div", { class: "explain" },
      h("div", { class: "explain-text" }, facts, says, talk, form, restBox),
      code.node));
  drawPicked();
  drawChanged();
  return { title: "解释应用", changed: () => draw(), stop: now.stop };
}

/** 模型正在说的：说出一段显示一段。还没有核对，所以不标出代码。 */
function saying(app) {
  const status = h("p", { class: "hint", role: "status" }, "正在问模型…");
  const size = h("p", { class: "hint" });
  const said = h("div", { class: "answers" });
  let unfollow;
  let shown;
  function draw(p) {
    set(status, { queued: "在等别的提问答完…", waiting: "已经发出去，在等模型开始…", thinking: "模型正在思考…", writing: "模型正在说，还没有核对…" }[p.answer.stage]);
    set(size, doing(p.answer));
    const s = JSON.stringify(p.said);
    if (s === shown) return;
    shown = s;
    fill(said, p.said && [
      p.said.summary && h("div", { class: "summary" }, inlineOrBlock(p.said.summary)),
      p.said.sections.length > 0 && h("ol", { class: "passages" }, p.said.sections.map((x) => h("li", {}, h("strong", {}, u(x.title)), h("div", {}, inlineOrBlock(x.text))))),
    ]);
  }
  const node = h("div", { class: "saying" }, status, size, said);
  const stop = () => {
    unfollow?.();
    unfollow = undefined;
    node.remove();
  };
  return {
    node,
    stop,
    /** `done`：说完了做什么；没有写的由发出去的一方等结果。 */
    start(done) {
      if (unfollow) return;
      shown = undefined;
      fill(said);
      fill(size);
      unfollow = follow(() => run("explain_progress", { app }), async (p) => {
        if (p) return draw(p);
        if (!done) return undefined;
        stop();
        await done();
        return false;
      });
    },
  };
}

/** 从清单、代码、设置和账本得出的，不靠模型。 */
function drawFacts(box, app, info, review, recent, see) {
  const known = (line) => info.permissions.find((f) => line.startsWith(`${f.name}（`));
  const asks = info.permissions.some((f) => f.name === "llm.ask");
  // 要用密钥但还没有选的，权限里还没有
  const more = info.permissions.filter((f) => !review.permissions.some((line) => line.startsWith(`${f.name}（`)));
  /** 一条权限：做什么、在哪里、代码里写到它的地方；右边写能不能撤销。 */
  const one = (what, f, where) => h("li", { class: "row" },
    h("span", { class: "row-main" }, h("strong", {}, what),
      where && h("p", {}, where),
      f?.undo === "depends" && h("p", {}, "能不能撤销，看那个应用做了什么。"),
      f?.lines.length > 0 && h("p", {}, "代码里写到它的：", see(f.lines))),
    f && tag(undoWords[f.undo]));
  fill(box,
    h("h2", { id: "facts-title" }, "系统确认的"),
    risks(review),
    review.missing_settings.length > 0 && h("div", { class: "risk" }, h("strong", {}, "还不能用，先填好设置"), ul(review.missing_settings.map((x) => u(x)))),
    h("ul", { class: "rows" },
      review.permissions.length + more.length === 0 && h("li", { class: "row" }, "没有申请任何权限。"),
      review.permissions.map((line) => {
        const { what, scope } = permissionParts(line);
        return one(u(what), known(line), scope && exact(scope));
      }),
      more.map((f) => one(u(f.description), f, "设置里还没有选")),
      h("li", { class: "row" }, h("span", { class: "row-main" }, h("strong", {}, "什么时候运行"),
        review.triggers.length ? review.triggers.map((x) => h("p", {}, u(x))) : h("p", {}, "自己不会运行。"))),
      h("li", { class: "row" }, h("span", { class: "row-main" }, h("strong", {}, "最近实际做过什么"),
        recent.length === 0 ? h("p", {}, "还没有运行过。") : recent.map((e) => h("p", {}, time(e.time), " ", exact(e.summary), " ", failedRun(e)))),
      recent.length > 0 && h("a", { class: "button quiet", href: `#/timeline?app=${encodeURIComponent(app)}` }, "看全部"))),
    h("p", { class: "hint" }, "从清单、设置和账本得出。",
      asks && (info.usage.calls === 0 ? "最近 24 小时没有问过模型。"
        : [`它最近 24 小时问过模型 ${info.usage.calls} 次`, info.usage.costs.length > 0 && ["，", total(info.usage.costs)], info.usage_from_before && "，包括上次卸载之前的", "。"])),
    tightened(review).length > 0 && [h("p", {}, "其中你收紧了：", h("a", { href: `#/app/${encodeURIComponent(app)}` }, "去改")), ul(tightened(review), "plain dots")]);
}

/** 代码：能标出几行，也能选中一段。鼠标点一行再点另一行；键盘用上下键移动、空格选、Shift 加上下键扩大。 */
function codePane(sources, onpick) {
  const files = Object.keys(sources);
  const boxes = new Map();
  let selected = null;
  let at = null;
  let from = null;

  const bar = h("div", { class: "picked", role: "status", hidden: true });
  const back = h("div", { class: "picked back-to-text", hidden: true }, button("回到刚才的解释", () => {
    from?.scrollIntoView({ block: "center" });
    from?.focus({ preventScroll: true });
  }, { class: "link" }));
  const pane = {
    name(r) {
      const n = r.from === r.to ? `第 ${r.from} 行` : `第 ${r.from}–${r.to} 行`;
      return files.length > 1 ? `${r.file} ${n}` : n;
    },
    picked: () => selected,
    pick(r) {
      selected = r;
      if (r) back.hidden = true;
      for (const [file, box] of boxes) {
        [...box.children].forEach((l, i) => l.setAttribute("aria-selected", String(!!r && r.file === file && i + 1 >= r.from && i + 1 <= r.to)));
      }
      bar.hidden = !r;
      if (r) {
        fill(bar, h("span", {}, "选中了", pane.name(r)), button("问这几行", () => pane.onask(), { class: "primary" }),
          button("取消", () => pane.pick(null), { class: "link" }));
      }
      onpick();
    },
    mark(ranges, source) {
      let first;
      for (const [file, box] of boxes) {
        [...box.children].forEach((l, i) => {
          const on = ranges.some((r) => r.file === file && i + 1 >= r.from && i + 1 <= r.to);
          l.classList.toggle("marked", on);
          if (on) first ??= l;
        });
      }
      from = source;
      open(true);
      back.hidden = false;
      first?.scrollIntoView({ block: "center" });
    },
    onask: () => {},
  };

  /** 点一行：没有选过就从这行开始，只选了一行就扩大到这行，否则重新选。 */
  const tap = (file, n) => {
    const one = selected?.file === file && selected.from === selected.to;
    if (one && selected.from === n) pane.pick(null);
    else if (one) pane.pick({ file, from: Math.min(n, selected.from), to: Math.max(n, selected.from) });
    else pane.pick({ file, from: n, to: n });
  };

  files.forEach((file, f) => {
    // 一直用 block 显示，和别处的代码一样转义
    const box = block(sources[file], { lang: "ts" });
    boxes.set(file, box);
    box.setAttribute("role", "listbox");
    box.setAttribute("aria-multiselectable", "true");
    box.setAttribute("aria-label", `${file}.ts，共 ${box.children.length} 行。上下键移动，空格选中，Shift 加上下键扩大`);
    [...box.children].forEach((l, i) => {
      l.id = `code-${f}-${i + 1}`;
      l.setAttribute("role", "option");
      l.setAttribute("aria-selected", "false");
    });
    const line = (node) => {
      const l = (node instanceof Element ? node : node?.parentElement)?.closest("li");
      return l && box.contains(l) ? [...box.children].indexOf(l) + 1 : 0;
    };
    const active = (n) => {
      box.querySelector(".at")?.classList.remove("at");
      at = { file, n };
      const l = box.children[n - 1];
      l.classList.add("at");
      box.setAttribute("aria-activedescendant", l.id);
      l.scrollIntoView({ block: "nearest" });
    };
    box.addEventListener("click", (e) => {
      const s = getSelection();
      const [a, b] = [line(s.anchorNode), line(s.focusNode)];
      if (!s.isCollapsed && a && b) {
        // 拖着选了字：按行算
        pane.pick({ file, from: Math.min(a, b), to: Math.max(a, b) });
        return;
      }
      const n = line(e.target);
      if (n) tap(file, n);
    });
    box.addEventListener("keydown", (e) => {
      const last = box.children.length;
      const n = at?.file === file ? at.n : 0;
      const to = { ArrowDown: Math.min(last, n + 1), ArrowUp: Math.max(1, n - 1), Home: 1, End: last }[e.key];
      if (to) {
        e.preventDefault();
        active(to);
        if (e.shiftKey) {
          const start = selected?.file === file ? (selected.from === n ? selected.to : selected.from) : n || to;
          pane.pick({ file, from: Math.min(start, to), to: Math.max(start, to) });
        }
      } else if ((e.key === " " || e.key === "Enter") && n) {
        e.preventDefault();
        tap(file, n);
      } else if (e.key === "Escape" && selected) {
        pane.pick(null);
      }
    });
  });
  // 窄屏上代码在最下面，先收起来；点了行号会展开。宽屏一直在右边（app.css）
  const lines = [...boxes.values()].reduce((n, b) => n + b.children.length, 0);
  const toggle = button(`看代码，${lines} 行`, () => open(!pane.node.classList.contains("shown")), { class: "code-toggle", "aria-expanded": "false" });
  const open = (yes) => {
    pane.node.classList.toggle("shown", yes);
    toggle.setAttribute("aria-expanded", String(yes));
    fill(toggle, yes ? "收起代码" : `看代码，${lines} 行`);
  };
  pane.node = h("section", { class: "explain-code", "aria-labelledby": "code-title" },
    h("h2", { id: "code-title" }, "代码"), files.length > 0 && toggle,
    files.length === 0 ? empty("没有代码") : files.map((f) => [files.length > 1 && h("h3", {}, u(`${f}.ts`)), boxes.get(f)]), back, bar);
  return pane;
}
