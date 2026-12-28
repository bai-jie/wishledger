// 在容器里运行，由 showcase.py --shots 启动：给每个状态截图，查脚本错误和横向溢出，拼成一张。
import fs from "node:fs";
import { createRequire } from "node:module";

const puppeteer = createRequire("/tools/")("puppeteer-core");
const [base, ...only] = process.argv.slice(2);
const SIZES = { desktop: { width: 1200, height: 860 }, phone: { width: 390, height: 844 } };
const PAGES = 4;

const groups = await (await fetch(`${base}/showcase/states.json`)).json();
const states = groups.flatMap((g) => g.states.map((s) => ({ ...s, group: g.id, groupTitle: g.title })))
  .filter((s) => only.length === 0 || only.includes(s.id) || only.includes(s.group));
const problems = [];
const browser = await puppeteer.launch({ executablePath: "/usr/bin/chromium", timeout: 120_000, args: ["--no-sandbox", "--disable-gpu"] });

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
  const page = await context.newPage();
  await (await page.createCDPSession()).send("Emulation.setFocusEmulationEnabled", { enabled: true });
  // 还有操作在排队的状态，离开时会问一次；不回答就一直等着
  page.on("dialog", (d) => d.accept());
  for (let job; (job = jobs.shift());) {
    const { s, size, viewport } = job;
    const say = (t) => problems.push(`${s.id}（${size}）：${t}`);
    try {
      await page.setViewport(viewport);
      await page.goto(`${base}/?state=${encodeURIComponent(s.id)}${s.page}`, { waitUntil: "domcontentloaded" });
      await page.waitForFunction(() => window.showcase?.done, { polling: 30, timeout: 15_000 });
      (await page.evaluate(() => window.showcase.problems)).forEach(say);
      (await page.evaluate(overflow)).forEach((t) => say(`横向溢出：${t}`));
      // 要整页时把窗口拉高，固定在底部的导航才不会盖在中间；有对话框时只看得到这一屏
      if (!(await page.$("dialog[open]"))) {
        const height = await page.evaluate(() => document.documentElement.scrollHeight);
        if (height > viewport.height) await page.setViewport({ ...viewport, height: Math.min(height, 8000) });
      }
      await page.screenshot({ path: `/out/${size}-${s.id}.png` });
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
  const html = `<!doctype html><meta charset=utf-8><style>
    body{margin:16px;font:13px/1.4 sans-serif;background:#ddd;width:${columns * (width + 12)}px}
    section{display:grid;grid-template-columns:repeat(${columns},${width}px);gap:12px}h2{margin:18px 0 8px}
    figure{margin:0}figure div{height:${height}px;overflow:hidden;background:#fff}img{width:100%;display:block}code{color:#555}</style>
    ${[...new Set(states.map((s) => s.groupTitle))].map((g) => `<h2>${escape(g)}</h2><section>${states.filter((s) => s.groupTitle === g).map(cell).join("")}</section>`).join("")}`;
  fs.writeFileSync(`/out/contact-${size}.html`, html);
  const page = await browser.newPage();
  await page.setViewport({ width: columns * (width + 12) + 32, height: 800 });
  await page.goto(`file:///out/contact-${size}.html`, { waitUntil: "load" });
  await page.screenshot({ path: `/out/contact-${size}.png`, fullPage: true });
  await page.close();
}
await browser.close();
console.log(`${states.length} 个状态，${Object.keys(SIZES).length} 种宽度。拼图是输出目录里的 contact-desktop.png 和 contact-phone.png`);
if (problems.length) console.log(`有 ${problems.length} 个问题：\n${problems.map((p) => `- ${p}`).join("\n")}`);
process.exit(problems.length ? 1 : 0);
