// 查布局约定（docs/design/interaction.md 的“布局”），在页面里运行，由 shots.mjs 调用。
// 返回 bad：算没通过的；look：只列出来，由人看要不要改。应用自己画的不查。
export function layout() {
  const root = [...document.querySelectorAll("dialog[open]")].at(-1) ?? document.body;
  const page = root === document.body;
  const base = parseFloat(getComputedStyle(document.body).fontSize);
  const ELSEWHERE = ".app-ui, .ui-layer, .ui-viewer, .sketch, .vh, .skip, svg, [aria-hidden=true]";
  const seen = (e) => {
    const r = e.getBoundingClientRect();
    return e.checkVisibility() && r.width > 1 && r.height > 1;
  };
  const ours = (e) => !e.closest(ELSEWHERE) && seen(e);
  const say = (e) => `“${e.textContent.trim().slice(0, 16)}”（${e.tagName.toLowerCase()}${e.className ? `.${String(e.className).split(" ")[0]}` : ""}）`;
  const bad = new Set();
  const look = new Set();

  // 1 字号、字重。等宽的（代码、路径、编号）不管
  // 外观选了“大而粗”的标题：页名 30，页名和段标题 700
  const large = document.body.dataset.titles === "large";
  const SIZES = [12, 13, 15, 18, 22, 24, 36, ...large ? [30] : []];
  const FIGURES = ".pair-number, .glance-value, .place-total, .figure";
  const texts = [];
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let n; (n = walk.nextNode());) {
    const e = n.parentElement;
    if (!n.data.trim() || e.closest("option, script, style") || !ours(e)) continue;
    const c = getComputedStyle(e);
    const size = Math.round((parseFloat(c.fontSize) / base) * 150) / 10;
    const text = { e, size, weight: +c.fontWeight, head: e.closest("h1, h2, h3, h4") };
    texts.push(text);
    if (c.fontFamily.includes("monospace")) continue;
    const allowed = SIZES.some((s) => Math.abs(s - size) < .15) || (Math.abs(size - 16) < .15 && e.closest(".app-bar"));
    if (!allowed) bad.add(`字号 ${size} 不在约定里：${say(e)}`);
    if (![400, 600].includes(text.weight) && !(large && text.weight === 700 && e.closest("h1, h2"))) bad.add(`字重 ${text.weight} 不在约定里：${say(e)}`);
  }

  // 2 一级比一级小，标题下的粗体不比标题大
  const heads = [...root.querySelectorAll("h1, h2, h3, h4")].filter(ours);
  const sizeOf = (e) => Math.round((parseFloat(getComputedStyle(e).fontSize) / base) * 150) / 10;
  const isDate = (e) => e.matches(".day > h2, .run section > h2");
  let title = null;
  for (const t of texts) {
    if (t.head) {
      if (/H[12]/.test(t.head.tagName) && !isDate(t.head)) title = t.head;
    } else if (title && t.weight >= 600 && t.size > sizeOf(title) + .1 && !t.e.closest(FIGURES)) bad.add(`${say(t.e)}比它上面的标题${say(title)}大`);
  }
  const smallest = (tag) => Math.min(...heads.filter((e) => e.tagName === tag && !isDate(e)).map(sizeOf));
  const largest = (tag) => Math.max(...heads.filter((e) => e.tagName === tag && !isDate(e)).map(sizeOf));
  if (largest("H2") >= smallest("H1") && !root.querySelector(".app-bar h1")) bad.add("段标题不比页名小");
  if (largest("H3") >= smallest("H2")) bad.add("组名不比段标题小");

  // 3 标题上面的空隙至少是下面的两倍，从卡片边量起
  const flow = (e) => seen(e) && !["absolute", "fixed"].includes(getComputedStyle(e).position);
  const beside = (e, way) => {
    for (let x = e[way]; x; x = x[way]) if (flow(x)) return x;
    return null;
  };
  const boxed = (e) => {
    const c = getComputedStyle(e);
    return c.boxShadow !== "none" || c.backgroundColor !== "rgba(0, 0, 0, 0)";
  };
  for (const e of heads) {
    if (e.tagName === "H1" || isDate(e)) continue;
    const row = e.closest(".heading") ?? e;
    let top = row;
    while (top !== root && !beside(top, "previousElementSibling") && !boxed(top)) top = top.parentElement;
    const before = top !== root && beside(top, "previousElementSibling");
    const after = beside(row, "nextElementSibling");
    if (!before || !after || before.matches("h1, h2, h3, .heading, .back, header, .now-steps")) continue;
    const here = row.getBoundingClientRect();
    // 并排的不算上下，在另一栏里的也不算
    const was = before.getBoundingClientRect();
    if (was.right <= here.left || was.left >= here.right) continue;
    if (before.getBoundingClientRect().bottom > here.top + 1 || after.getBoundingClientRect().top < here.bottom - 6) continue;
    const above = Math.round(here.top - before.getBoundingClientRect().bottom);
    const below = Math.round(after.getBoundingClientRect().top - here.bottom);
    if (above < below * 2 - 1) bad.add(`标题${say(e)}上面空 ${above}，下面空 ${below}`);
  }

  // 手机上能点的至少 48 高：看着小的，用伪元素撑大（句子里的链接除外）
  if (innerWidth <= 760) {
    for (const e of root.querySelectorAll("button, a.button, a.row, a.fold, .back, summary, select, input:not([type=checkbox], [type=radio], [type=range], [type=color], [type=hidden])")) {
      if (!ours(e) || e.closest("p, .hint, .action-note, .risk, .attention, .verbatim, .passages")) continue;
      const tall = Math.max(e.getBoundingClientRect().height, ...["::before", "::after"].map((p) => {
        const c = getComputedStyle(e, p);
        return c.content !== "none" && c.position === "absolute" ? parseFloat(c.height) || 0 : 0;
      }));
      if (tall < 47.5) bad.add(`能点的只有 ${Math.round(tall)} 高：${say(e)}`);
    }
  }

  // 4 标题标签不跳级；像标题的就是标题
  // 没打开、没有这个应用这类整页只有一句话的，没有页名
  let level = page && root.querySelector("h1") ? 0 : 1;
  for (const e of heads) {
    const n = +e.tagName[1];
    if (n > level + 1) bad.add(`标题${say(e)}从 h${level} 跳到 h${n}`);
    level = n;
  }
  for (const t of texts) {
    if (t.size > 15.2 && !t.head && !t.e.closest(`${FIGURES}, button, a, input, .brand, .icon, .sign, .tile`)) bad.add(`${say(t.e)}像标题，但不是标题标签`);
  }

  // 5 只列出：黑按钮、卡片套卡片、说明的长短
  const main = page ? root.querySelector("main") ?? root : root;
  const black = [...main.querySelectorAll(".primary, .approve")].filter(ours);
  if (black.length > 1) look.add(`有 ${black.length} 个黑按钮`);
  const CARDS = ".rows, .steps, .result, .card, .changes, .folds, .helper, .wish-now, .trial-answer";
  for (const e of main.querySelectorAll(CARDS)) {
    if (ours(e) && boxed(e) && e.parentElement.closest(CARDS) && boxed(e.parentElement.closest(CARDS))) look.add(`卡片里又有卡片：${e.className}`);
  }
  for (const e of main.querySelectorAll(".hint")) {
    if (ours(e) && e.getBoundingClientRect().height > parseFloat(getComputedStyle(e).lineHeight) * 2.5) look.add(`说明超过两行：${say(e)}`);
  }
  // 6 只列出：太长的页面
  const screens = document.documentElement.scrollHeight / innerHeight;
  if (page && screens > 2.5) look.add(`有 ${screens.toFixed(1)} 屏长`);
  return { bad: [...bad].slice(0, 8), look: [...look] };
}
