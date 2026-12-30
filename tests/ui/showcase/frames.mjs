// 在容器里运行，由 showcase.py --frames 启动：不用显卡时，停着占多少处理器，滚动、换页各要多久画一帧。
// 只能在同一台机器上比较：三种特效之间，或改之前和改之后。
import fs from "node:fs";
import { NAME, launch } from "/ui/browsers.mjs";

const [base, ...words] = process.argv.slice(2);
/** `slow=4`：处理器放慢到四分之一，更像手机 */
const slow = Number(words.find((w) => w.startsWith("slow="))?.slice(5) ?? 1);
const ids = words.filter((w) => !w.startsWith("slow="));
const all = (await (await fetch(`${base}/showcase/states.json`)).json()).flatMap((g) => g.states);
const states = (ids.length ? ids : ["home"]).map((id) => all.find((s) => s.id === id) ?? { id, page: "#/apps" });
const SIZES = { phone: { width: 390, height: 844 }, desktop: { width: 1200, height: 860 } };
/** 这个容器一共用了多少处理器时间（毫秒）。Chromium 画不过来时每帧的间隔看不出，要看这个。 */
const used = () => Number(/usage_usec (\d+)/.exec(fs.readFileSync("/sys/fs/cgroup/cpu.stat", "utf8"))?.[1]) / 1000;
const browser = await launch();
const page = await (await browser.createBrowserContext()).newPage();
if (slow > 1) await (await page.createCDPSession()).send("Emulation.setCPUThrottlingRate", { rate: slow });

/** 每帧滚一点，或换几次页，记下相邻两帧隔了多少毫秒。 */
async function measure(kind) {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const frames = [];
  let on = true;
  let step = () => {};
  let last;
  const tick = (t) => {
    if (last !== undefined) frames.push(t - last);
    last = t;
    step();
    if (on) requestAnimationFrame(tick);
  };
  if (kind === "scroll") {
    let by = 14;
    step = () => {
      const { scrollTop, scrollHeight, clientHeight } = document.scrollingElement;
      if (scrollTop + clientHeight >= scrollHeight - 2) by = -14;
      else if (scrollTop <= 0) by = 14;
      scrollBy(0, by);
    };
  }
  if (kind === "focus") document.querySelector(".ask-box :is(input, textarea)")?.focus();
  requestAnimationFrame(tick);
  if (kind === "switch") {
    for (const to of ["#/timeline", "#/me", "#/wish", "#/apps"]) {
      location.hash = to;
      await sleep(700);
    }
  } else await sleep(2500);
  on = false;
  document.activeElement?.blur();
  scrollTo(0, 0);
  frames.sort((a, b) => a - b);
  const at = (p) => Math.round(frames[Math.min(frames.length - 1, Math.floor(frames.length * p))]);
  return { mid: at(0.5), p95: at(0.95), max: at(1), fps: Math.round((1000 * frames.length) / frames.reduce((a, b) => a + b, 0)) };
}

console.log(`${NAME}：每帧毫秒数的 中位／95%／最长（每秒帧数，占几个核）`);
for (const { id: state, page: at } of states) {
  for (const [size, viewport] of Object.entries(SIZES)) {
    for (const effects of ["off", "soft", "strong"]) {
      await page.setViewport(viewport);
      await page.goto(`${base}/?state=${state}${at}`, { waitUntil: "domcontentloaded" });
      await page.waitForFunction(() => window.showcase?.done, { polling: 30, timeout: 15_000 });
      // 示意数据不多：重复几遍，才滚得动
      await page.evaluate((effects) => {
        document.documentElement.dataset.effects = effects;
        const list = document.querySelector(".page-apps .app-cards");
        const all = [...list?.children ?? []];
        while (list && document.documentElement.scrollHeight < innerHeight * 3) list.append(...all.map((e) => e.cloneNode(true)));
      }, effects);
      await new Promise((r) => setTimeout(r, 400));
      // 停着时不能数帧：数帧本身就要它每帧都画
      await new Promise((r) => setTimeout(r, 1500));
      const [quiet, since] = [used(), performance.now()];
      await new Promise((r) => setTimeout(r, 4000));
      const out = [`停着 占 ${((used() - quiet) / (performance.now() - since)).toFixed(2)} 个核 `];
      for (const [kind, name] of [["scroll", "滚动"], ["scroll", "再滚"], ["focus", "点进输入框"], ["switch", "换页"]]) {
        const [before, start] = [used(), performance.now()];
        const r = await page.evaluate(measure, kind);
        const cores = (used() - before) / (performance.now() - start);
        out.push(`${name} ${r.mid}/${r.p95}/${r.max}（${r.fps}，${cores.toFixed(1)}）`);
      }
      const tired = await page.evaluate(() => {
        const yes = document.documentElement.hasAttribute("data-tired");
        sessionStorage.clear();
        return yes;
      });
      console.log(`${state} ${size} ${effects}：${out.join("  ")}${tired ? "  画不过来，光自己关了" : ""}`);
    }
  }
}
await browser.close();
