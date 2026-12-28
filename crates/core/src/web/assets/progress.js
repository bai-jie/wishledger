// 进度：许愿、解释、试问正做到哪一步。每秒问一次，只改变了的地方，不重画整页。
// 模型写到一半的话和别处一样转义。

import { append, escape, fill, h, inlineOrBlock, verbatim, withSpaces } from "/dom.js";

/**
 * 每秒取一次；页面看不见时不取，回来马上取。返回停下的函数。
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
  return stop;
}

/** 用了多久，如“45 秒”“2 分 5 秒”。 */
export const spent = (ms) => {
  const s = Math.floor(ms / 1000);
  return s < 60 ? `${s} 秒` : `${Math.floor(s / 60)} 分 ${s % 60} 秒`;
};
/** 大约多久，如“40 秒”“2 分半”。 */
const roughly = (ms) => {
  if (ms < 85_000) return `${Math.max(10, Math.round(ms / 10_000) * 10)} 秒`;
  const half = Math.round(ms / 30_000);
  return `${Math.floor(half / 2)} 分${half % 2 ? "半" : "钟"}`;
};
/** 多半要多久，如“40 秒到 2 分钟”。 */
const between = (range) => [...new Set(range.map(roughly))].join("到 ");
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
  manifest: ["写清单"],
  code: ["写代码", (n) => `第 ${n} 行`],
  examples: ["写例子", (n) => `第 ${n} 个`],
  types: ["检查类型"],
  try_examples: ["跑例子"],
  prove: ["用旧代码跑新例子，看是不是真的修好了"],
};

const nameOf = (s) => (s.kind === "queued" && s.ms > 2000 ? "还没有发出去，在等别的提问答完" : steps[s.kind][0]);

/** `text` 是 `have` 去掉开头一些、又往后写了一些：返回去掉了多少；接不上则为 -1。 */
function dropped(have, text) {
  if (text.startsWith(have)) return 0;
  const start = text.slice(0, 20);
  let i = have.indexOf(start, 1);
  while (i >= 0 && !text.startsWith(have.slice(i))) i = have.indexOf(start, i + 1);
  return i;
}

/**
 * 越写越长的多行文字：只往后加，不重画，选中的字和焦点都还在；原来就在底部才跟着滚。
 * 常驻进程只留最后一段，去掉了的行这里也去掉。
 */
function growing(root) {
  let box;
  let have = "";
  /** 没写完的最后一行：元素（空行还没有）和到现在的字。 */
  let li;
  let line = "";

  /** 没写完时，末尾的空格先不画：后面接着写的话，它就不在行末了。 */
  const drawn = (s, whole) => (whole ? s : s.replace(/ +$/, ""));

  function add(piece, whole) {
    const was = drawn(line, false);
    line += piece;
    const now = drawn(line, whole);
    if (!li && (now || whole)) {
      li = h("li", {}, h("span"));
      append(box, li);
    }
    const more = now.slice(was.length);
    // 接在一起才看得出是一长串空格的，整行重画
    if (/^ {4}| $/.test(more)) fill(li.firstChild, withSpaces(escape(now)));
    else if (more) append(li.firstChild, withSpaces(escape(more)));
    if (whole) [li, line] = [undefined, ""];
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
      const lines = have.slice(0, from).split("\n").length - 1;
      if (lines > 0) {
        const height = box.scrollHeight;
        const top = box.scrollTop;
        for (const x of [...box.children].slice(0, lines)) x.remove();
        box.scrollTop = top - (height - box.scrollHeight);
      }
      have = have.slice(from);
    }
    const all = text.slice(have.length).split("\n");
    all.forEach((x, i) => add(x, i < all.length - 1));
    have = text;
    box.setAttribute("aria-label", `内容，共 ${box.children.length} 行`);
    if (bottom) box.scrollTop = box.scrollHeight;
  };
}

/** 许愿正在做的：每一步用了多久，模型的说明，想看的话还有它在想什么。 */
export function wishNow() {
  const list = h("ol", { class: "now-steps" });
  const status = h("p", { class: "now-doing", role: "status" });
  const total = h("p", { class: "hint" });
  const said = h("div", { class: "now-said" });
  const thought = h("div", { class: "now-thought" });
  const think = growing((box) => fill(thought, h("p", { class: "hint" }, "只是它的草稿，做完就不留了。"), box));
  const thinking = h("details", { hidden: true }, h("summary", {}, "看它在想什么"), thought);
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
    node: h("section", { class: "wish-now", "aria-label": "进度" }, status, list, total, said, thinking),
    /** 要不要思考的内容：展开了才要。 */
    thinking: () => thinking.open,
    update(p) {
      const n = p.before.length;
      const last = p.steps.at(-1);
      const before = p.before.at(-1);
      const fixing = before?.unproven ? "，上一次没有证明修好了" : before?.problems > 0 ? `，改上一次检查出的 ${before.problems} 个问题` : "";
      set(status, `${n > 0 ? `第 ${n + 1} 次写${fixing}：` : "正在做："}${nameOf(last)}`);
      draw([
        ...p.before.map((b, i) => ({ key: `before ${i}`, name: `第 ${i + 1} 次写`, size: b.unproven ? "通过了检查，但没有证明修好了" : `检查出 ${b.problems} 个问题`, ms: b.ms })),
        // 马上就有回音的，不值得占一行
        ...p.steps.filter((s) => s === last || s.kind !== "waiting" || s.ms > 3000)
          .map((s) => ({ key: s.kind + nameOf(s), name: nameOf(s), size: s.size === null ? "" : steps[s.kind][1]?.(s.size) ?? "", ms: s.ms })),
      ]);
      const usual = !p.usual_ms ? "一般要几分钟。"
        : p.steps.reduce((sum, s) => sum + s.ms, 0) > p.usual_ms[1] * 1.2 ? "比平时久一些，还在做。"
        : `这个模型以前写一次多半要 ${between(p.usual_ms)}，没写对会再写。`;
      set(total, `一共 ${spent(p.ms)}。${usual}可以离开这一页。`);
      if (p.message !== shown.message) {
        shown.message = p.message;
        fill(said, p.message && [h("p", { class: "hint" }, "模型说（还没有做完，也没有检查）："), inlineOrBlock(p.message)]);
      }
      thinking.hidden = !p.steps.some((s) => s.kind === "thinking");
      if (p.thinking) think(p.thinking);
    },
  };
}
