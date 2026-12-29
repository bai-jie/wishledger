// 在容器里运行，由 looks.py 启动：启用做出来的应用，照例子操作几下，截图，新旧并排拼成一张。
import fs from "node:fs";
import { launch } from "/ui/browsers.mjs";

const sides = JSON.parse(fs.readFileSync(0, "utf8"));
const LOOKS = [["phone", 390, "light"], ["phone-dark", 390, "dark"], ["desktop", 1200, "light"]];
const NEXT = ["同意这些权限", "开始预演", "启用", "同意并启用"];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const problems = [];
const browser = await launch();

/** 走完启用前的各步，只有界面的应用不会要别的。 */
async function enable(page, app) {
  await page.evaluate((app) => { location.hash = `#/app/${app}`; }, app);
  for (let i = 0; i < 300; i++) {
    if (await page.evaluate(async (app) => (await (await import("/api.js")).run("apps")).some((a) => a.app === app && a.status === "enabled"), app)) return true;
    await page.evaluate((next) => [...document.querySelectorAll("#main button")].find((b) => (next.includes(b.innerText.trim()) || /^执行这 \d+ 项并启用$/.test(b.innerText.trim())) && !b.disabled)?.click(), NEXT);
    await sleep(200);
  }
  return false;
}

/** 照例子操作。例子里点的那一条可能不存在，填错的也会被拒绝，都不要紧。 */
const act = (page, app, steps) => page.evaluate(async (app, steps) => {
  const { run } = await import("/api.js");
  const { version } = await run("app_view", { app });
  let done = 0;
  for (const s of steps) {
    try {
      const r = await run("app_act", { app, version, action: s.act.name, data: s.act.data ?? null, values: s.values ?? {}, label: s.act.name });
      if (!r.entry.error && !r.entry.input_error) done++;
    } catch { /* 看下一步 */ }
  }
  return done;
}, app, steps);

// 网址里的口令很快过期，先都登录
for (const side of sides) {
  side.page = await (await browser.createBrowserContext()).newPage();
  await side.page.goto(side.url, { waitUntil: "load" });
  await side.page.waitForSelector("#main");
}
await sleep(1000);
for (const side of sides) {
  const { page } = side;
  await page.bringToFront();
  for (const [i, m] of side.made.entries()) {
    if (!m.app) continue;
    const say = (t) => problems.push(`${side.name}，${m.wish}：${t}`);
    try {
      if (!(await enable(page, m.app))) {
        say(`没有启用：${await page.$eval("#main", (e) => e.innerText.slice(0, 300).replace(/\n/g, " "))}`);
        continue;
      }
      m.done = await act(page, m.app, m.steps);
      for (const [look, width, scheme] of LOOKS) {
        await page.setViewport({ width, height: 844 });
        await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: scheme }, { name: "prefers-reduced-motion", value: "reduce" }]);
        await page.evaluate((app) => { location.hash = "#/apps"; setTimeout(() => { location.hash = `#/open/${app}`; }, 100); }, m.app);
        await sleep(400);
        await page.waitForSelector(".app-ui", { timeout: 15_000 });
        await sleep(400);
        await page.screenshot({ path: `/out/${side.name}-${i}-${look}.png` });
      }
    } catch (e) {
      say(e.message);
    }
  }
}

const escape = (t) => String(t).replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);
const pictures = (side, i) => LOOKS.map(([look, width]) => {
  const file = `${side.name}-${i}-${look}.png`;
  return fs.existsSync(`/out/${file}`) ? `<img src="${file}" class="${width > 500 ? "wide" : ""}">` : "";
}).join("");
const rows = sides[0].made.map((m, i) => `<h2>${escape(m.wish)}</h2><section>${sides.map((s) =>
  `<div><p>${s.name === "old" ? "旧" : "新"}：写了 ${s.made[i].calls} 次，做成 ${s.made[i].done ?? 0} 步${s.made[i].app ? "" : `，没做出来：${escape(s.made[i].error)}`}</p>${pictures(s, i)}</div>`).join("")}</section>`);
fs.writeFileSync("/out/looks.html", `<!doctype html><meta charset=utf-8><style>
  body{margin:16px;font:15px/1.5 sans-serif;background:#ddd;width:2040px}section{display:grid;grid-template-columns:1fr 1fr;gap:24px}
  h2{margin:26px 0 4px}p{margin:0 0 6px}img{width:235px;margin-right:8px;vertical-align:top}img.wide{width:500px}</style>${rows.join("")}`);
const page = await browser.newPage();
await page.setViewport({ width: 2072, height: 900 });
await page.goto("file:///out/looks.html", { waitUntil: "load" });
await page.screenshot({ path: "/out/looks.png", fullPage: true });
await browser.close();
if (problems.length) console.log(`有 ${problems.length} 个问题：\n${problems.map((p) => `- ${p}`).join("\n")}`);
process.exit(problems.length ? 1 : 0);
