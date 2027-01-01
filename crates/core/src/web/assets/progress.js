// 进度：许愿、解释、试问正做到哪一步。每秒问一次，只改变了的地方，不重画整页。
// 模型写到一半的话和别处一样转义。

import { colors } from "/code-colors.js";
import { append, block, colored, escape, fill, h, inlineOrBlock, verbatim, withSpaces, u } from "/dom.js";

/**
 * 每秒取一次；页面看不见时不取，回来马上取。返回停下的函数，它的 `now()` 是不等到下一秒，马上取。
 * `draw` 返回 false 就不再取。
 */
export function follow(get, draw) {
  let stopped = false;
  let timer;
  const again = (ms) => {
    clearTimeout(timer);
    if (!stopped) timer = setTimeout(step, ms);
  };
  async function step() {
    if (document.hidden) return;
    try {
      const p = await get();
      if (stopped) return;
      if ((await draw(p)) === false) stop();
      else again(1000);
    } catch {
      again(3000);
    }
  }
  const back = () => document.hidden || again(0);
  function stop() {
    stopped = true;
    clearTimeout(timer);
    document.removeEventListener("visibilitychange", back);
  }
  document.addEventListener("visibilitychange", back);
  step();
  return Object.assign(stop, { now: () => again(0) });
}

/** 用了多久，如“45 秒”“2 分 5 秒”。 */
export const spent = (ms) => {
  const s = Math.floor(ms / 1000);
  return s < 60 ? `${s} 秒` : `${Math.floor(s / 60)} 分 ${s % 60} 秒`;
};
/** 最快到最慢，如“40 秒到 2 分 5 秒”。 */
const between = (range) => [...new Set(range.map(spent))].join("到 ");
/** 数字太细没有意义，也免得一直跳。 */
const about = (n) => (n < 100 ? n : Math.floor(n / 100) * 100);

/** 一句话说问到哪里了。 */
export function doing(a) {
  const what = {
    queued: "还没有发出去，在等别的提问答完",
    waiting: "已经发出去，在等模型开始回答",
    thinking: `正在思考，已想了约 ${about(a.thinking_chars)} 字`,
    writing: `正在回答，已写约 ${about(a.chars)} 字`,
  }[a.stage];
  return `${a.again ? "格式不对，正在让它改：" : ""}${what}。${spent(a.ms)}`;
}

/** 只在变了时才改，免得打断选字和读屏。 */
export function set(node, text) {
  if (node.textContent !== text) fill(node, text);
}

const steps = {
  queued: ["准备发出去"],
  waiting: ["发出去，等模型开始"],
  external: ["模型正在写，写完才看得到"],
  thinking: ["想怎么做", (n) => `想了约 ${about(n)} 字`],
  message: ["写说明"],
  manifest: ["定下它叫什么、能做什么"],
  code: ["写代码", (n) => `第 ${n} 行`],
  examples: ["想几种情况来试", (n) => `第 ${n} 个`],
  types: ["检查代码"],
  try_examples: ["自己试用一遍"],
  prove: ["和旧代码对比，看是不是真的修好了"],
  guide: ["看说明"],
  read: ["看写到现在的样子"],
  plan: ["说打算"],
  edit: ["改要变的地方", (n) => `第 ${n} 处`],
};

/** 草样：照打算里说的几块画灰色的轮廓。名称是模型写的；种类固定，认不出的不画；什么也点不了。 */
const shapes = {
  number: (name) => [h("span", { class: "hint" }, name), h("i")],
  button: (name) => h("span", { class: "draft-press" }, name),
  list: (name) => [h("span", { class: "hint" }, name), h("i"), h("i"), h("i")],
  input: (name) => [h("span", { class: "hint" }, name), h("i")],
  chart: (name) => [h("span", { class: "hint" }, name), h("span", { class: "draft-bars" }, [40, 75, 55, 90, 60].map(() => h("i")))],
  calendar: (name) => [h("span", { class: "hint" }, name), h("span", { class: "draft-days" }, Array.from({ length: 14 }, () => h("i")))],
  text: (name) => h("span", {}, name),
};
export const sketched = (parts) => h("figure", { class: "wish-draft" },
  h("figcaption", {}, h("strong", {}, "草样"), " ", h("span", { class: "hint" }, "还不是真的，做好了换成真的界面")),
  parts.filter((p) => Object.hasOwn(shapes, p.kind)).map((p) => h("div", { class: `draft-${p.kind}` }, shapes[p.kind](u(p.name)))));

/** 模型写之前说的打算；`when`：写明现在做到哪里了；`brief`：还在做，少占几行。只是它说的，不是权限。 */
export const planned = (p, when, brief) => [
  h("p", {}, h("strong", {}, "打算"), " ", h("span", { class: "hint" }, `模型说的，${when}`)),
  h("p", {}, u(p.what)),
  p.when && h("p", {}, "什么时候运行：", u(p.when)),
  p.guesses.length > 0 && (brief ? h("p", {}, "它猜的：", p.guesses.map((g, i) => [i > 0 && "；", u(g)])) : [h("p", {}, "你没有说、它猜的："), h("ul", {}, p.guesses.map((g) => h("li", {}, u(g))))]),
];

/**
 * 检查时试过的，一种情况一行。名称是模型写的；勾是系统照真的结果打的。
 */
const tries = {
  passed: ["✓", "yes", ""],
  failed: ["×", "no", "没通过，正在改"],
  again: ["○", "again", "等着再试"],
};
export const triedNow = (all) => h("ul", { class: "rows tried" }, all.map((x) => {
  const [sign, cls, text] = tries[x.state];
  return h("li", { class: "row" }, h("span", { class: cls, role: "img", "aria-label": { passed: "通过", failed: "没通过", again: "还没试" }[x.state] }, sign),
    h("span", { class: "row-main" }, x.name === null ? "把每个按钮和表单都点一遍" : u(x.name)), text && h("span", { class: "hint" }, text));
}));

const nameOf = (s) => (s.kind === "queued" && s.ms > 2000 ? "还没有发出去，在等别的提问答完" : steps[s.kind][0]);

/**
 * `text` 是 `have` 去掉开头一些、又往后写了一些：返回去掉了多少；接不上则为 -1。
 * 找 `have` 的末尾和 `text` 的开头相同的最长一段（KMP）：不论内容怎么重复，比对次数都只随长度增长。
 */
export function dropped(have, text) {
  if (text.startsWith(have)) return 0;
  const back = new Int32Array(text.length);
  for (let i = 1, n = 0; i < text.length; i++) {
    while (n > 0 && text[i] !== text[n]) n = back[n - 1];
    if (text[i] === text[n]) n++;
    back[i] = n;
  }
  let n = 0;
  for (let i = 0; i < have.length; i++) {
    while (n > 0 && have[i] !== text[n]) n = back[n - 1];
    if (have[i] === text[n]) n++;
  }
  // 只碰巧有几个字相同的，是另一段
  return n < 20 ? -1 : have.length - n;
}

/** 去掉末尾的空格。不用正则：中间有很长一串空格时会很慢。 */
export function withoutEnd(s) {
  let n = s.length;
  while (s[n - 1] === " ") n--;
  return s.slice(0, n);
}

/** 去掉元素开头的几个字；后面选中的字还在。 */
function cutStart(e, length) {
  const walk = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
  let node = walk.nextNode();
  while (node && node.data.length < length) {
    length -= node.data.length;
    node = walk.nextNode();
  }
  const r = document.createRange();
  r.selectNodeContents(e);
  if (node) r.setEnd(node, length);
  r.deleteContents();
}

/**
 * 越写越长的多行文字：只往后加，不重画，选中的字和焦点都还在；原来就在底部才跟着滚。
 * 常驻进程只留最后一段，去掉了的这里也去掉，不管有没有换行。
 * `code`：是代码，写完一行就给那一行上色；代码从来不去掉开头。
 */
function growing(root, code = false) {
  let box;
  let have = "";
  /** 没写完的最后一行：元素（空行还没有）和到现在的字。 */
  let li;
  let line = "";

  /** 没写完时，末尾的空格先不画：后面接着写的话，它就不在行末了。 */
  const drawn = (s, whole) => (whole ? s : withoutEnd(s));

  function add(piece, whole, marks) {
    const was = drawn(line, false);
    line += piece;
    const now = drawn(line, whole);
    if (!li && (now || whole)) {
      li = h("li", {}, h("span"));
      append(box, li);
    }
    const more = now.slice(was.length);
    if (/^[+-]?$/.test(was)) {
      if (li) fill(li.firstChild, withSpaces(escape(now)));
    } else if (more) {
      // 前面垫一个字再去掉：接在字后面的一长串空格不是缩进，要标出来
      const [start, ...rest] = withSpaces(`.${escape(more)}`);
      append(li.firstChild, [start.slice(1), ...rest]);
    }
    if (!whole) return;
    if (marks) fill(li.firstChild, colored(line, marks[box.children.length - 1], withSpaces(escape(line))));
    [li, line] = [undefined, ""];
  }

  return (text) => {
    if (text === have) return;
    const from = box ? dropped(have, text) : -1;
    let bottom = true;
    if (from < 0) {
      [have, li, line] = ["", undefined, ""];
      box = verbatim([]);
      root(box);
    } else {
      bottom = box.scrollHeight - box.scrollTop - box.clientHeight < 8;
      if (from > 0) {
        const height = box.scrollHeight;
        const top = box.scrollTop;
        const gone = have.slice(0, from).split("\n");
        const part = gone.pop();
        for (const x of [...box.children].slice(0, gone.length)) x.remove();
        have = have.slice(from);
        // 剩下的第一行也要去掉开头；它可能就是没写完的那行
        if (part && box.firstChild) cutStart(box.firstChild.firstChild, escape(part).length);
        if (!have.includes("\n")) {
          line = have;
          if (!drawn(line, false)) {
            li?.remove();
            li = undefined;
          }
        }
        box.scrollTop = top - (height - box.scrollHeight);
      }
    }
    const all = text.slice(have.length).split("\n");
    const marks = code && all.length > 1 ? colors(text) : undefined;
    all.forEach((x, i) => add(x, i < all.length - 1, marks));
    have = text;
    box.setAttribute("aria-label", `内容，共 ${box.children.length} 行`);
    if (bottom) box.scrollTop = box.scrollHeight;
  };
}

/**
 * 它正在写的代码。只当文字：没有检查过，也没有运行过，这里没有能让它运行的东西。
 * 看着的时候才去取，每次只取新写的。
 */
export function codeNow() {
  const note = h("p", { class: "hint", role: "status" }, "正在取…");
  const why = h("div", {});
  const text = h("div", { class: "now-code" });
  const changes = h("div", {});
  const write = growing((box) => fill(text, box), true);
  let have = "";
  let mark = "";
  let next = 0;
  let compare = true;
  let blamed = "";
  return {
    node: h("div", { class: "code-now" }, note, why, text, changes),
    /** 接着要哪里的。 */
    ask: () => ({ mark, from: next, changes: compare }),
    update(p) {
      // 接不上的是晚到的，不要
      const c = p.code && (p.code.mark !== mark || p.code.from === next || p.code.from === 0) ? p.code : p.code && { ...p.code, text: "", next };
      const nth = p.before.length + 1;
      if (c && (c.mark !== mark || c.from === 0)) {
        if (c.mark !== mark) {
          compare = true;
          fill(changes);
        }
        [mark, have] = [c.mark, ""];
      }
      if (c) {
        have += c.text;
        next = c.next;
      }
      set(note, !c ? (p.steps.some((s) => s.kind === "external") ? "这次用外部命令写，写完才看得到代码。" : "还没有开始写。")
        : have === "" ? "还没有写到代码。"
        : `${nth > 1 ? `第 ${nth} 次写，` : ""}${!c.whole ? "正在写。" : p.steps.some((s) => s.kind === "edit") ? "已经改好的都在这里，还没有检查完。" : "代码写完了，还没有检查完。"}${c.cut ? "太长了，后面的不显示。" : ""}`);
      const blame = JSON.stringify(c?.why ?? []);
      if (blame !== blamed) {
        blamed = blame;
        fill(why, c?.why.length > 0 && h("details", { class: "code-why" }, h("summary", {}, `上一次为什么没通过：${c.why.length} 个问题`), block(c.why.join("\n"), { max: 40 })));
      }
      if (have) write(have);
      else if (text.firstChild) {
        fill(text);
        write("");
      }
      if (compare && c?.whole) {
        compare = false;
        const x = c.changes;
        fill(changes, x && [h("h2", {}, x.version === null ? "和它上一次写的比，改了哪几行" : `和版本 ${x.version} 比，改了哪几行`),
          x.diff ? block(x.diff, { diff: true, max: 200 }) : h("p", {}, "代码没有变。")]);
      }
    },
  };
}

/**
 * 许愿正在做的：每一步用了多久，模型的说明，想看的话还有它在想什么。
 * `stop`：觉得打算不对时停下来改的按钮。
 * `see`：去看它写的代码的按钮；用外部命令写的中途没有代码，就不显示。
 * 返回的 `node` 是一直要看得到的；`more` 是做到哪几步、它在想什么，放在后面。
 */
export function wishNow(see, stop) {
  const list = h("ol", { class: "now-steps" });
  const status = h("p", { class: "now-doing", role: "status" });
  // 每秒都变的不放进读屏会念的那一行
  const size = h("p", { class: "hint now-size" });
  const sum = h("summary", {});
  const total = h("p", { class: "hint" });
  const said = h("div", { class: "now-said" });
  const plan = h("div", { class: "now-planned" });
  const planBox = h("div", { class: "plan", hidden: true }, plan, stop);
  const look = h("div", { class: "now-look" });
  const tried = h("div", { class: "now-tried" });
  const thought = h("div", { class: "now-thought" });
  const think = growing((box) => fill(thought, h("p", { class: "hint" }, "只是它的草稿，做完就不留了。"), box));
  const thinking = h("details", { hidden: true }, h("summary", {}, "看它在想什么"), thought);
  // 说了打算以后，做到哪几步就不是要紧的了
  const all = h("details", { class: "now-all", open: true }, sum, list, total);
  let rows = [];
  let shown = {};

  /** 一行一步；还是那几步时只改字。 */
  function draw(all) {
    const keys = JSON.stringify(all.map((x) => x.key));
    if (keys !== shown.keys) {
      shown.keys = keys;
      rows = all.map((x) => [h("span", {}, x.name), h("span", { class: "hint" }), h("span", { class: "now-time" })]);
      fill(list, rows.map((r, i) => h("li", { class: i === rows.length - 1 ? "now-last" : undefined }, r)));
    }
    all.forEach((x, i) => {
      set(rows[i][1], x.size);
      set(rows[i][2], spent(x.ms));
    });
  }

  return {
    node: h("section", { class: "wish-now", "aria-label": "进度" }, h("div", { class: "orb" }, h("i")), status, size, planBox),
    more: h("div", { class: "now-more" }, all, said, thinking, see),
    /** 草样；没有说界面上有什么时是空的。 */
    look,
    /** 试过的；还没有试的时候是空的。 */
    tried,
    /** 要不要思考的内容：展开了才要。 */
    thinking: () => thinking.open,
    update(p) {
      const n = p.before.length;
      const last = p.steps.at(-1);
      const before = p.before.at(-1);
      const fixing = before?.unproven ? "，上一次没有证明修好了" : before?.problems > 0 ? `，改上一次检查出的 ${before.problems} 个问题` : "";
      set(status, `${n > 0 ? `第 ${n + 1} 次写${fixing}：` : "正在做："}${nameOf(last)}`);
      set(size, [last.size === null ? "" : steps[last.kind][1]?.(last.size) ?? "", `一共 ${spent(p.ms)}`].filter(Boolean).join("，"));
      set(sum, "做到哪几步了");
      draw([
        ...p.before.map((b, i) => ({ key: `before ${i}`, name: `第 ${i + 1} 次写`, size: b.unproven ? "通过了检查，但没有证明修好了" : `检查出 ${b.problems} 个问题`, ms: b.ms })),
        // 马上就有回音的，不值得占一行
        ...p.steps.filter((s) => s === last || s.kind !== "waiting" || s.ms > 3000)
          .map((s) => ({ key: s.kind + nameOf(s), name: nameOf(s), size: s.size === null ? "" : steps[s.kind][1]?.(s.size) ?? "", ms: s.ms })),
      ]);
      // 和命令行说的一样（`show.rs` 的 `recent_time`）
      const recent = !p.recent_ms ? "一般要几分钟。"
        : p.slower ? "这次写得比前几次都久，还在做。"
        : `这个模型前几次每次写了 ${between(p.recent_ms)}；需求复杂、没写对要再写时会更久。`;
      set(total, `${recent}可以离开这一页。`);
      const plans = JSON.stringify(p.plan);
      if (plans !== shown.plan) {
        shown.plan = plans;
        if (planBox.hidden && p.plan) all.open = false;
        planBox.hidden = !p.plan;
        fill(plan, p.plan && planned(p.plan, "还没有做", true));
        fill(look, p.plan?.sketch?.length > 0 && sketched(p.plan.sketch));
      }
      const tries = JSON.stringify(p.tried ?? []);
      if (tries !== shown.tries) {
        shown.tries = tries;
        fill(tried, p.tried?.length > 0 && triedNow(p.tried));
      }
      if (p.message !== shown.message) {
        shown.message = p.message;
        fill(said, p.message && [h("p", { class: "hint" }, "模型说（还没有做完，也没有检查）："), inlineOrBlock(p.message)]);
      }
      thinking.hidden = !p.steps.some((s) => s.kind === "thinking");
      if (see) see.hidden = p.steps.some((s) => s.kind === "external");
      if (p.thinking) think(p.thinking);
    },
  };
}
