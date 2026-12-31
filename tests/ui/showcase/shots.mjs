// 在容器里运行，由 showcase.py --shots 启动：给每个状态截图，查脚本错误、横向溢出和布局约定，拼成一张。
import fs from "node:fs";
import { address } from "./data.js";
import { layout } from "./layout.mjs";
import { count, pressed } from "./press.mjs";
import { NAME, launch } from "/ui/browsers.mjs";

const [base, ...words] = process.argv.slice(2);
/** 不是编号，是换个样子截：深色，不要动和透明，大字，不拉高窗口、往下滚一点（看底栏透出后面的东西）；`wear=glass` 是全都换上 `look.glass` 那套外观 */
const LOOKS = ["dark", "simple", "large", "scroll"];
const look = new Set(words.filter((w) => LOOKS.includes(w)));
const wear = words.find((w) => w.startsWith("wear="));
const only = words.filter((w) => !LOOKS.includes(w) && w !== wear);
const SIZES = { desktop: { width: 1200, height: 860 }, phone: { width: 390, height: 844 } };
const FEATURES = [
  look.has("dark") && { name: "prefers-color-scheme", value: "dark" },
  look.has("simple") && { name: "prefers-reduced-motion", value: "reduce" },
].filter(Boolean);
const PAGES = 4;

const groups = await (await fetch(`${base}/showcase/states.json`)).json();
const states = groups.flatMap((g) => g.states.map((s) => ({ ...s, group: g.id, groupTitle: g.title })))
  .filter((s) => only.length === 0 || only.includes(s.id) || only.includes(s.group));
const problems = [];
const worth = [];
const browser = await launch();

/** 比页面宽的元素；自己能横向滚动的里面不算。 */
function overflow() {
  const wide = document.documentElement.clientWidth;
  const out = [];
  if (document.documentElement.scrollWidth > wide) out.push(`整页宽 ${document.documentElement.scrollWidth}`);
  for (const e of document.querySelectorAll("body *")) {
    const r = e.getBoundingClientRect();
    if (r.width === 0 || r.right <= wide + 1 || e.closest(".skip")) continue;
    let scrolls = false;
    for (let p = e.parentElement; p && p !== document.body; p = p.parentElement) {
      if (getComputedStyle(p).overflowX !== "visible") scrolls = true;
    }
    if (!scrolls) out.push(`${e.tagName.toLowerCase()}.${e.className} 到 ${Math.round(r.right)}`);
  }
  return out.slice(0, 3);
}

const jobs = Object.entries(SIZES).flatMap(([size, viewport]) => states.map((s) => ({ s, size, viewport })));
async function worker() {
  // 各用一个窗口：同一个窗口里只有最前的标签页算看得见，按钮要看得见才能点
  const context = await browser.createBrowserContext();
  const blank = await context.newPage();
  const page = await context.newPage();
  if (NAME === "chromium") await (await page.createCDPSession()).send("Emulation.setFocusEmulationEnabled", { enabled: true });
  // 还有操作在排队的状态，离开时会问一次；不回答就一直等着
  page.on("dialog", (d) => d.accept());
  for (let job; (job = jobs.shift());) {
    const { s, size, viewport } = job;
    const say = (t) => problems.push(`${s.id}（${size}）：${t}`);
    try {
      // 只截几个时，上一个可能是同一个状态的另一种宽度：网址一样就不会重新打开，底栏还会从原来的位置滑过来
      await page.goto("about:blank");
      await page.setViewport(viewport);
      if (FEATURES.length) await page.emulateMediaFeatures(FEATURES);
      await page.goto(`${base}${address(s, wear ? `&${wear}` : "")}`, { waitUntil: "domcontentloaded" });
      await page.waitForFunction(() => window.showcase?.done, { polling: 30, timeout: 15_000 });
      (await page.evaluate(() => window.showcase.problems)).forEach(say);
      await page.evaluate((simple, large) => {
        if (simple) document.documentElement.dataset.effects = "off";
        if (large) document.documentElement.style.setProperty("--font", "1.25rem");
      }, look.has("simple"), look.has("large"));
      (await page.evaluate(overflow)).forEach((t) => say(`横向溢出：${t}`));
      const { bad, look: listed } = await page.evaluate(layout);
      bad.forEach((t) => say(`布局：${t}`));
      worth.push(...listed.map((t) => `${s.id}（${size}）：${t}`));
      // 要整页时把窗口拉高，固定在底部的导航才不会盖在中间；有对话框、应用弹出东西时只看得到这一屏
      if (look.has("scroll")) {
        await page.evaluate(() => window.scrollTo(0, 230));
        await new Promise((r) => setTimeout(r, 400));
        // 没有显卡，滚一下就会认为画不过来，把玻璃关掉
        await page.evaluate(() => document.documentElement.removeAttribute("data-tired"));
        await new Promise((r) => setTimeout(r, 200));
      } else if (!(await page.$("dialog[open], .ui-layer")) && !(await page.evaluate(() => {
        // 贴着底边的那一块会跟着跑到很下面，拼图里就看不到了：只截这一屏
        const e = document.querySelector(".bench-side");
        return e && getComputedStyle(e).position === "fixed";
      }))) {
        const height = await page.evaluate(() => document.documentElement.scrollHeight);
        if (height > viewport.height) await page.setViewport({ ...viewport, height: Math.min(height, 8000) });
      }
      // 小样快看得到时才画；画不出来的只有图标，等一会儿就算了
      await page.waitForFunction(() => [...document.querySelectorAll(".sample-look")].every((e) => e.querySelector(".sample-frame") || e.getClientRects().length === 0), { polling: 50, timeout: 2000 }).catch(() => {});
      // 动画截最后的样子；一直在转的停不到最后，不管它
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => {
        for (const a of document.getAnimations()) try { a.finish(); } catch { /* 没有最后 */ }
        done();
      }))));
      await page.screenshot({ path: `/out/${size}-${s.id}.png` });
      if (size === "phone" && NAME === "chromium" && !look.has("large")) {
        (await pressed(page, blank)).forEach(say);
      }
    } catch (e) {
      say(e.message);
    }
  }
  await context.close();
}
await Promise.all(Array.from({ length: PAGES }, worker));

const escape = (t) => t.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);
for (const size of Object.keys(SIZES)) {
  const phone = size === "phone";
  const [columns, width, height] = phone ? [9, 200, 420] : [4, 480, 430];
  const cell = (s) => `<figure><div><img src="${size}-${s.id}.png"></div><figcaption>${escape(s.title)}<br><code>${s.id}</code></figcaption></figure>`;
  // 一张图最高能到 3 万多像素（Playwright 限制），放不下就分几张
  const sheets = [[]];
  let tall = 0;
  for (const g of [...new Set(states.map((s) => s.groupTitle))]) {
    const own = states.filter((s) => s.groupTitle === g);
    const need = Math.ceil(own.length / columns) * (height + 60) + 60;
    if (tall > 0 && tall + need > 28_000) {
      sheets.push([]);
      tall = 0;
    }
    tall += need;
    sheets.at(-1).push(`<h2>${escape(g)}</h2><section>${own.map(cell).join("")}</section>`);
  }
  for (const [n, sections] of sheets.entries()) {
    const name = `contact-${size}${n > 0 ? `-${n + 1}` : ""}`;
    fs.writeFileSync(`/out/${name}.html`, `<!doctype html><meta charset=utf-8><style>
    body{margin:16px;font:13px/1.4 sans-serif;background:#ddd;width:${columns * (width + 12)}px}
    section{display:grid;grid-template-columns:repeat(${columns},${width}px);gap:12px}h2{margin:18px 0 8px}
    figure{margin:0}figure div{height:${height}px;overflow:hidden;background:#fff}img{width:100%;display:block}code{color:#555}</style>
    ${sections.join("")}`);
    const page = await browser.newPage();
    await page.setViewport({ width: columns * (width + 12) + 32, height: 800 });
    await page.goto(`file:///out/${name}.html`, { waitUntil: "load" });
    await page.screenshot({ path: `/out/${name}.png`, fullPage: true });
    await page.close();
  }
}
await browser.close();
console.log(`${states.length} 个状态，${Object.keys(SIZES).length} 种宽度。拼图是输出目录里的 contact-desktop.png 和 contact-phone.png，放不下的在 -2、-3 里`);
if (worth.length) console.log(`看看要不要改的 ${worth.length} 处，不算没通过：\n${worth.map((p) => `- ${p}`).join("\n")}`);
if (problems.length) console.log(`有 ${problems.length} 个问题：\n${problems.map((p) => `- ${p}`).join("\n")}`);
if (count()) console.log(`按住试过 ${count()} 种`);
process.exit(problems.length ? 1 : 0);
