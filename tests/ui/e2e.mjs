// 在容器里运行，由 run.py 启动。每一步都像用户那样点和输入。
import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import http from "node:http";
import readline from "node:readline";
import { NAME, launch } from "./browsers.mjs";
import { devices } from "./link.mjs";

const FAST = !!process.env.UI_FAST;
const KEY = "sk-ui-test-0123456789";

const answers = readline.createInterface({ input: process.stdin })[Symbol.asyncIterator]();
/** 请 run.py 在本机做一件事。 */
const host = new Proxy({}, {
  get: (_, name) => async (...args) => {
    process.stdout.write(`@${JSON.stringify({ do: name, args })}\n`);
    const a = JSON.parse((await answers.next()).value);
    if (a.error) throw new Error(`${name}：${a.error}`);
    return a.ok;
  },
});
const cli = async (...args) => {
  const r = await host.cli(...args);
  assert.equal(r.code, 0, r.err);
  return r.out;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const browser = await launch();
const context = await browser.createBrowserContext();
const page = await context.newPage();
await page.setViewport({ width: 1200, height: 860 });

const errors = [];
let expectErrors = true; // 前两步故意不登录
// 没有影响的。WebKit：图表按新的宽度重画后下一帧再通知；Playwright 截图时加样式、碰 SharedArrayBuffer。Firefox：对滚动和跳转的提醒、不认得框的一项权限
const HARMLESS = {
  webkit: /ResizeObserver loop completed|Refused to apply a stylesheet|SharedArrayBuffer is unavailable/,
  firefox: /scroll-linked positioning effect|classified as a bounce tracker|unsupported feature name “clipboard-write”/,
}[NAME] ?? /^$/;
function watch(p) {
  p.on("pageerror", (e) => { if (!HARMLESS.test(e.message)) errors.push(`页面出错：${e.message}\n${e.stack}`); });
  p.on("dialog", (d) => { errors.push(`弹窗：${d.message()}`); d.dismiss(); });
  p.on("console", (m) => {
    // 连不上时浏览器自己会报
    if (!HARMLESS.test(m.text()) && ["error", "warn"].includes(m.type()) && !(expectErrors && /Failed to load resource/.test(m.text()))) {
      const at = errors.push(`控制台（${doing}）：${m.text()} ${m.location()?.url ?? ""}`) - 1;
      m.args()[0]?.evaluate((e) => e?.stack).then((stack) => { if (stack) errors[at] += `\n${stack}`; }, () => {});
    }
  });
  p.on("request", (r) => {
    // 别的设备的页面在 localhost 上
    if (!/^(http:\/\/(127\.0\.0\.1|localhost):|blob:|data:|about:)/.test(r.url())) errors.push(`请求了外部地址：${r.url()}`);
  });
}
watch(page);

const text = (p = page) => p.$eval("#main", (e) => e.innerText);
async function until(what, f, ms = 15000) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try { if ((last = await f())) return last; } catch (e) { last = e; }
    await sleep(100);
  }
  await page.screenshot({ path: "/box/shots/timeout.png", fullPage: true });
  throw new Error(`等不到：${what}\n${await text().catch(() => "")}`);
}
const see = (t, ms) => until(`文字“${t}”`, async () => (await text()).includes(t), ms);
const unseen = (t, ms) => until(`文字消失“${t}”`, async () => !(await text()).includes(t), ms);
/** 网页角上的提示。 */
const noticed = (t) => until(`提示“${t}”`, () => page.$eval("#notice", (e, t) => e.innerText.includes(t), t));
/** 找到看得见、写着这些字的按钮或链接。 */
async function find(t, root = "body", exact = true) {
  const hs = await page.$$(`${root} :is(button, a, summary)`);
  for (const h of hs) {
    if (await h.evaluate((e, t, exact) => {
      const s = e.innerText.trim() || e.getAttribute("aria-label") || "";
      return (exact ? s === t : s.includes(t)) && e.checkVisibility();
    }, t, exact)) return h;
  }
  return null;
}
async function click(t, root, exact) {
  // 页面正好重画时，找到的可能已经不在页面上：重新找。还在的点不了就是真的点不了
  await until(`按钮“${t}”`, async () => {
    const h = await find(t, root, exact);
    if (!h || await h.evaluate((e) => e.disabled)) return false;
    try {
      await h.click();
      return true;
    } catch (e) {
      if (await h.evaluate((e) => e.isConnected)) throw e;
      return false;
    }
  });
}
const go = async (hash) => { await page.evaluate((h) => { location.hash = h; }, hash); await sleep(300); };
const type = async (sel, t) => {
  await page.waitForSelector(sel);
  await page.$eval(sel, (e) => { e.value = ""; });
  await page.type(sel, t);
};

/** 动态里一次运行的每一步都点开，“记录和编号”也点开。 */
const unfold = async () => {
  await page.waitForSelector(".run .step");
  await page.$$eval(".run .step, .run-more", (all) => all.forEach((e) => { e.open = true; }));
};

/** 收在右上角“⋯”里的。 */
async function more(t) {
  if (!(await page.$(".menu[open]"))) {
    await page.waitForSelector(".menu > summary");
    await page.click(".menu > summary");
  }
  await click(t, ".menu-items");
}
/** 装一个附带的样例：在“现成的应用”里点它，看过介绍再装。 */
async function install(name) {
  await go("#/wish");
  await until(`打开现成的“${name}”`, async () => {
    if (page.url().includes("#/sample/")) return true;
    const card = (await page.evaluateHandle((name) => [...document.querySelectorAll(".samples a:is(.app-card, .row)")].find((e) => e.querySelector(":scope > :not(.sample-look) strong")?.textContent === name), name)).asElement();
    if (!card) return false;
    // 收着的先展开，下一轮再点；小样里也有折叠的和粗体字，别点错
    if (await card.evaluate((e) => !!e.closest("details:not([open])"))) await page.click(".samples > details > summary");
    else await card.click();
    return false;
  });
  await see("现成的，还没安装");
  await click("安装", ".sample-start");
}

/** 亮色、深色、手机宽度各一张；顺便查有没有横向溢出和没有名字的控件。 */
async function shot(name, { only } = {}) {
  await sleep(150);
  for (const [suffix, width, scheme] of [["", 1200, "light"], ["-深色", 1200, "dark"], ["-手机", 375, "light"], ["-手机深色", 375, "dark"]]) {
    if (only && !only.includes(suffix)) continue;
    await page.setViewport({ width, height: width === 375 ? 780 : 860, deviceScaleFactor: width === 375 ? 2 : 1 });
    await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: scheme }]);
    await sleep(200);
    const wide = await page.evaluate(() => {
      // 换了宽度，底栏正滑到新的地方；机器忙时等不到它停
      for (const a of document.querySelector("#nav")?.getAnimations() ?? []) a.finish();
      const w = document.documentElement.clientWidth;
      // 自己能左右滚的一排，和收在行外面、往左滑才出来的操作，放大后画布裁掉的，不算
      return [...document.querySelectorAll("body *")].filter((e) => e.checkVisibility() && !e.matches(".skip, #light *, .look-choice .look-presets *, .ui-pills *, .ui-form.with .ui-chips *, .ui-swipe, .ui-swipe *, .ui-canvas-over, .ui-canvas-over *") && e.getBoundingClientRect().right > w + 1)
        .slice(0, 5).map((e) => `${e.tagName}.${e.className} ${e.innerText?.slice(0, 40)}`);
    });
    assert.deepEqual(wide, [], `${name}${suffix} 横向溢出`);
    // 截整页要改窗口大小，框里的页面有时来不及重画，成了空白：一屏放得下的不用
    const tall = width !== 375 && await page.evaluate(() => document.documentElement.scrollHeight > innerHeight);
    await page.screenshot({ path: `/box/shots/${name}${suffix}.png`, fullPage: tall });
  }
  await page.setViewport({ width: 1200, height: 860 });
  await page.emulateMediaFeatures([]);
  const nameless = await page.evaluate(() => [...document.querySelectorAll("button, a, input, select, textarea, dialog")].filter((e) => e.checkVisibility()
    && !(e.innerText?.trim() || e.getAttribute("aria-label") || e.getAttribute("aria-labelledby") || (e.labels?.length ?? 0))).map((e) => e.outerHTML));
  assert.deepEqual(nameless, [], `${name} 有没名字的控件`);
}
let started = Date.now();
let doing = "";
/** 这次不做的也要说一声：run.py 核对每一步都有交代。 */
const skip = (t) => console.log(`跳过  ${t}`);
const step = (t) => { doing = t; console.log(`${((Date.now() - started) / 1000).toFixed(0).padStart(4)} 秒  ${t}`); };

async function open(p = page) {
  const url = await host.url();
  await p.goto(url);
  await p.waitForSelector("#nav a");
  return url;
}

/** 时间线的回答晚到。 */
async function lateAnswers() {
  await go("#/apps");
  await go("#/timeline");
  const first = () => page.waitForSelector(".timeline button[aria-expanded]");
  await first();
  // 扣住接下来一次 timeline 的回答，放行以后才交给页面
  const hold = () => page.evaluate(() => {
    const real = window.fetch;
    const open = new Promise((ok) => { window.letGo = ok; });
    window.held = false;
    window.gave = false;
    window.fetch = async (path, o) => {
      if (window.held || !o?.body?.includes('"timeline"')) return real(path, o);
      window.held = true;
      const r = await real(path, o);
      await open;
      setTimeout(() => { window.gave = true; }, 300);
      return r;
    };
    window.putBack = () => { window.fetch = real; };
  });
  const letGo = async () => {
    await page.evaluate(() => window.letGo());
    await until("晚到的也到了", () => page.evaluate(() => window.gave));
    await page.evaluate(() => window.putBack());
  };
  const held = () => until("扣住了", () => page.evaluate(() => window.held));

  await hold();
  await page.select("select[name=order]", "attention");
  await held();
  await page.select("select[name=app]", "agent");
  await see("这个应用还没有运行过");
  await letGo();
  await see("这个应用还没有运行过");
  await page.select("select[name=app]", "");
  await first();

  // 自动刷新的回答还没到，用户展开了一行
  await hold();
  await cli("trigger", "keyed");
  await held();
  await (await first()).click();
  await see("做了什么");
  await letGo();
  await see("有新的记录，点这里刷新");
  assert.ok((await text()).includes("做了什么"), "展开的不能收起");
  await click("有新的记录，点这里刷新");
  await unseen("做了什么");
}

async function beside() {
  step("接着改：做好了原处换成成品，第一次照旧看权限");
  const bench = async (t) => {
    await type("textarea[name=say]", t);
    await page.click(".bench-say button[type=submit]");
  };
  // 上一个对话框还在退下去时点不到，再试
  const top = () => page.$eval("dialog[open]:not([inert])", (e) => e.getBoundingClientRect().top).catch(() => null);
  // 手机上从底下滑出来，停下了再点，不然会点空
  const still = async () => { const was = await top(); await sleep(120); return was !== null && was === (await top()); };
  const answer = async (t) => { await until("对话框停下了", still); await click(t, "dialog"); };
  const back = (n) => until(`换回版本 ${n}`, async () => (await still()) && page.click(`dialog[open]:not([inert]) button[aria-label="换回版本 ${n}"]`).then(() => true, () => false));
  const told = (t) => until(`对话框里“${t}”`, () => page.$eval("dialog[open]:not([inert])", (e, t) => e.innerText.includes(t), t));
  const using = async () => JSON.parse(await cli("--json", "apps")).data.find((a) => a.app === "tally");
  await go("#/wish");
  await type("textarea[name=wish]", "帮我数数");
  await click("许愿", "form");
  await until("原处换成了成品", () => page.$(".wish-look .app-ui"), 40000);
  assert.ok((await text()).includes("数到 0"));
  await until("先看样子，再看权限", () => page.evaluate(() => !!(document.querySelector(".wish-look").compareDocumentPosition(document.querySelector(".wish-enable .steps")) & 4)));
  await shot("许愿-做好了", { only: ["", "-手机"] });
  await page.click("input[name=wish-look][value=tried]");
  await see("从零开始");
  await page.click("input[name=wish-look][value=look]");
  const here = (await page.evaluate(() => location.hash)).replace("#/wish/", "#/bench/");
  await see("没列出来的一律不行");
  assert.equal((await using()).active, null);
  await click("同意并启用");
  await until("打开了", () => page.evaluate(() => location.hash === "#/open/tally"));
  await click("加一", ".app-ui");
  await see("数到 1");

  step("接着改：权限没变，在旁边看过就能启用");
  await go(here);
  await bench("能清零");
  await see("版本 2 改好了", 40000);
  await see("多了按钮“清零”");
  await until("圈出来了", () => page.$(".bench-stage .fresh-part"));
  await see("数到 1");
  assert.equal((await using()).active.version, 1);
  // 只能看，点不了
  assert.ok(await page.$$eval(".bench-stage .app-ui-body button", (all) => all.length > 0 && all.every((b) => b.disabled || b.getAttribute("aria-disabled") === "true" || b.closest("[inert]"))));
  await shot("接着改", { only: ["", "-深色", "-手机"] });
  await click("看改了哪几行");
  await see("清零");
  await shot("接着改-代码", { only: ["", "-手机"] });
  await page.click("input[name=bench-look][value=new]");
  await click("启用版本 2");
  await see("正在用版本 2");
  assert.equal((await using()).active.version, 2);

  step("接着改：写的时候说的排着，能撤回");
  await bench("慢一点改");
  await see("模型正在写");
  await bench("不要这句");
  await see("写完接着做");
  await bench("再加归零");
  await see("2 句");
  await shot("接着改-排着", { only: ["", "-手机"] });
  await page.click('button[aria-label="撤回：不要这句"]');
  // 不看“1 句”：前一句正好写完的话，剩下的一句已经开始做了
  await unseen("不要这句");
  await see("版本 4 改好了", 60000);
  await unseen("写完接着做");
  const four = await using();
  assert.deepEqual([four.active.version, four.pending.version], [2, 4]);

  step("接着改：权限变多，旁边没有启用");
  await bench("过百告诉我");
  await see("版本 5 改好了", 40000);
  await see("要你确认");
  await see("同意并启用");
  assert.equal(await page.$$eval("button", (all) => all.filter((b) => b.textContent.includes("启用版本")).length), 0);
  await shot("接着改-要确认", { only: ["", "-手机"] });
  // 替用户写好一句，不自动发
  const count = async () => JSON.parse(await cli("--json", "wishes")).data.length;
  const wishes = await count();
  await click("改成不用这项权限的做法");
  await until("写好了一句", () => page.$eval("textarea[name=say]", (e) => e.value.startsWith("不要用“") && document.activeElement === e));
  assert.equal(await count(), wishes, "没有自动发");
  await page.$eval("textarea[name=say]", (e) => { e.value = ""; });

  step("接着改：换回，数据不变");
  await click("换回以前的…");
  await shot("接着改-换回", { only: ["", "-手机"] });
  await back(4);
  await told("没有启用过");
  await click("换回版本 4", "dialog");
  await until("只是待启用", async () => { const a = await using(); return a.active.version === 2 && a.pending?.version === 4; });
  assert.equal(await page.$$eval("button", (all) => all.filter((b) => b.textContent.includes("启用版本")).length), 0);
  await click("换回以前的…");
  await back(1);
  await told("换了马上就用");
  await told("你存的 1 条数据都留着");
  await click("换回版本 1", "dialog");
  await see("正在用版本 1");
  await see("数到 1");
  const now = await using();
  assert.deepEqual([now.active.version, now.pending], [1, null]);

  step("接着改：手机宽度走一遍");
  await page.setViewport({ width: 375, height: 780, deviceScaleFactor: 2 });
  /** 不用滚动就看得到、点得着：在这一屏里，上面没有盖着别的。 */
  const inReach = (t) => until(`“${t}”不用滚动就点得着`, () => page.evaluate((t) => {
    const b = [...document.querySelectorAll("button")].find((e) => e.textContent === t && e.checkVisibility());
    if (!b) return false;
    const r = b.getBoundingClientRect();
    return r.top >= 0 && r.bottom <= innerHeight && b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
  }, t));
  const folded = () => page.$eval(".bench-side", (e) => e.hasAttribute("data-down"));
  await go(here);
  await see("正在用版本 1");
  await bench("慢一点改");
  await see("模型正在写");
  await bench("再加归零");
  await see("写完接着做");
  await see("版本 7 改好了", 60000);
  await unseen("写完接着做");
  await inReach("启用版本 7");
  await click("收起", ".bench-side");
  assert.equal(await folded(), true);
  // 收起以后也看得到
  await inReach("启用版本 7");
  await click("启用版本 7");
  await see("正在用版本 7");
  assert.equal((await using()).active.version, 7);
  await click("接着说", ".bench-side");
  await click("换回以前的…");
  await back(1);
  await told("你存的 1 条数据都留着");
  await answer("换回版本 1");
  await see("正在用版本 1");
  await see("数到 1");
  await bench("过百告诉我");
  await see("同意并启用", 40000);
  assert.equal(await folded(), true, "要看清的，说话的一块让开");
  assert.equal(await page.$$eval("button", (all) => all.filter((b) => b.textContent.includes("启用版本")).length), 0);
  await inReach("改成不用这项权限的做法");
  await click("改成不用这项权限的做法", ".bench-foot");
  await until("写好了一句", () => page.$eval("textarea[name=say]", (e) => e.value.startsWith("不要用“")));
  assert.equal(await folded(), false);
  await page.$eval("textarea[name=say]", (e) => { e.value = ""; });
  await click("换回以前的…");
  await back(1);
  await answer("继续用它");
  await see("正在用版本 1");
  await page.setViewport({ width: 1200, height: 860 });
}

async function fixing() {
  step("让模型修：看原因、选材料、看改了哪里、启用");
  // 画不出来的界面没有运行，错误带到许愿里
  await go("#/open/panel");
  await see("它的界面现在画不出来", 30000);
  await click("让模型修");
  await until("错误带到许愿里，看过再发", () => page.$eval("textarea[name=wish]", (e) => e.value.includes("画不出来")).catch(() => false));
  await host.songs();
  await go("#/app/songs");
  await click("同意这些权限");
  await click("开始预演");
  await click("启用", undefined, false);
  await see("应用已启用");
  await host.file("Songs/没有横线<b>.mp3");
  await go("#/apps");
  await go("#/app/songs");
  await click("运行一次");
  await see("多半是代码的错");
  await go("#/app/songs");
  await see("连续失败 1 次");
  await click("让模型修");
  await see("多半是代码的错");
  const picked = () => page.$$eval(".materials input", (es) => es.map((e) => [e.name.replace(/\d+/, "N"), e.checked]));
  assert.deepEqual((await picked()).filter(([, on]) => on), [["error", true]], "默认只带出错信息");
  assert.ok((await text()).includes("cannot read property 'trim' of undefined"), "带上的看得到全文");
  await shot("让模型修", { only: ["", "-手机", "-深色"] });
  // 只用键盘：写说明、开始
  await page.focus("textarea[name=fix-text]");
  await page.keyboard.type("没有横线的跳过就行");
  while (!(await page.evaluate(() => document.activeElement.innerText === "发给模型，开始修"))) await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await see("请回到那次运行", 30000);
  assert.ok((await text()).includes("没有横线的跳过就行"));
  assert.ok(!(await text()).includes("没有横线<b>.mp3"));
  await click("回到那次运行勾选");
  await see("为这次运行修过");
  await page.click(".materials input[name^='op:']");
  await see("选了 2 项");
  await click("看全文", ".material:last-child");
  await see("没有横线<b>.mp3");
  await click("发给模型，开始修");
  await see("比正在用的版本 1 多要了这些", 40000);
  await see("旧代码以同样的错误失败，新代码通过");
  await click("文件名没有横线", ".changes");
  await see("运行失败：cannot read property 'trim'");
  await page.click("input[name=wish-look][value=code]");
  await see("+  const names = entries.map");
  await shot("让模型修-修好了", { only: ["", "-手机", "-深色"] });
  await click("同意这些权限");
  await click("开始预演");
  await see("1 首歌，跳过 1 个");
  await click("启用", undefined, false);
  await see("应用已启用");
  await go("#/wish");
  await go("#/apps");
  await see("歌单");
  await unseen("连续失败");
  await go("#/timeline?app=songs");
  const run = JSON.parse(await cli("--json", "timeline", "--app", "songs")).data.find((e) => e.error).run_id;
  await go(`#/timeline?run=${run}`);
  await see("为这次运行让模型修过");
  await see("做出了版本 2");
  // 结果不对的，也能从做完了的那次开始
  await go("#/app/songs");
  await cli("trigger", "songs");
  const good = JSON.parse(await cli("--json", "timeline", "--app", "songs")).data.find((e) => e.kind === "run" && !e.error).run_id;
  await go(`#/timeline?run=${good}`);
  await click("结果不对？告诉模型哪里不对");
  await see("结果不对：");
  await click("发给模型，开始修");
  await until("提醒先写", async () => (await page.evaluate(() => document.body.innerText)).includes("先写下哪里不对"));
}

/** 有变化、正在取数据时用户开始填设置：取完了也不能重画，不然填的就没了。 */
async function typingWhileFetching() {
  await savedAndDrawn();
  await page.evaluate(() => document.activeElement.blur());
  // 上一次保存引起的那次自动刷新（两秒一次）先过去，不然等到的是它
  await sleep(2500);
  await page.evaluate(() => {
    const real = window.fetch;
    const open = new Promise((ok) => { window.letGo = ok; });
    window.fetch = async (path, o) => {
      const r = await real(path, o);
      if (o?.body?.includes('"permissions"')) {
        window.asking = true;
        await open;
      }
      if (o?.body?.includes('"models"') && window.asking) window.fetched = true;
      return r;
    };
    window.putBack = () => { window.fetch = real; };
  });
  await cli("settings", "notes-digest", "days=14");
  await until("正在取数据", () => page.evaluate(() => window.asking));
  // 重画时展开的照样展开，那就不用点
  if (!(await page.$eval("input[name=days]", (e) => e.checkVisibility()))) await click("先改设置");
  await type("input[name=days]", "5");
  await page.evaluate(() => window.letGo());
  await until("取完了", () => page.evaluate(() => window.fetched));
  await sleep(300);
  assert.equal(await page.$eval("input[name=days]", (e) => e.checkVisibility() && e.value), "5", "取完数据不能把正在填的冲掉");
  await page.evaluate(() => window.putBack());
}

/** 让一种命令的回答等到 `letGo` 才回来；`once`：只有第一次的。 */
const hold = (command, once = false) => page.evaluate((c, once) => {
  const real = window.fetch;
  const open = new Promise((ok) => { window.letGo = ok; });
  window.asking = window.fetched = false;
  let n = 0;
  window.fetch = async (path, o) => {
    const mine = o?.body?.includes(`"${c}"`) && (n++ === 0 || !once);
    const r = await real(path, o);
    if (mine) {
      window.asking = true;
      await open;
      window.fetched = true;
    }
    return r;
  };
  window.putBack = () => { window.fetch = real; };
}, command, once);
const asked = () => until("正在等回答", () => page.evaluate(() => window.asking));
async function letGo() {
  await page.evaluate(() => window.letGo());
  await until("回答到了", () => page.evaluate(() => window.fetched));
  await sleep(500);
  await page.evaluate(() => window.putBack());
}

/** 保存还没回来时接着填：存的是交了的，后填的留着，再点一次也能存。 */
async function typingWhileSaving() {
  const stored = async () => JSON.parse(await cli("--json", "settings", "notes-digest")).data.find((s) => s.key === "days").value;
  await type("input[name=days]", "5");
  await hold("set_settings");
  await click("保存设置");
  await asked();
  await type("input[name=days]", "6");
  await letGo();
  assert.equal(await stored(), "5");
  assert.equal(await page.$eval("input[name=days]", (e) => e.checkVisibility() && e.value), "6", "存好以后不能把后填的冲掉");
  await click("保存设置");
  await until("后填的也存了", async () => (await stored()) === "6");
}

/** 用户自己点了保存引起的重画，按着别的也照样画，那一下就没有反应：先等它画完。 */
const savedAndDrawn = () => until("存完也画完了", async () => !(await page.$("form[data-changed], section.settings button:disabled")));

/** 按下去还没松开时正好要重画：等松开再画，这一下仍然有反应。 */
async function pressedWhileRedrawing() {
  await savedAndDrawn();
  const opened = () => page.$eval("input[name=days]", (e) => e.checkVisibility());
  const before = await opened();
  await hold("permissions");
  await cli("settings", "notes-digest", "days=8");
  await asked();
  const h = await find("先改设置");
  await h.evaluate((e) => e.scrollIntoView({ block: "center" }));
  const { x, y, width, height } = await h.boundingBox();
  await page.mouse.move(x + width / 2, y + height / 2);
  await page.mouse.down();
  await letGo();
  await page.mouse.up();
  await until("点了有反应", async () => (await opened()) !== before, 1500);
  await until("松开以后重画了", () => page.$eval("input[name=days]", (e) => e.value === "8"));
}

/** 时间线重画很慢时，也马上看到新的待批准。 */
async function whileRedrawing(ask) {
  await go("#/timeline");
  await see("动态");
  await page.evaluate(() => {
    const real = window.fetch;
    const open = new Promise((ok) => { window.letGo = ok; });
    window.fetch = async (path, o) => {
      if (o?.body?.includes('"timeline"')) await open;
      return real(path, o);
    };
    window.putBack = () => { window.letGo(); window.fetch = real; };
  });
  await ask();
  await until("菜单上的数字", () => page.$eval("#nav", (e) => /待批准\D*1/.test(e.innerText)));
  await page.evaluate(() => window.putBack());
}

/** 从空的开始：登录、第一个应用、设置。 */
async function basics() {
  step("没有口令打不开");
  const url = await host.url();
  const origin = new URL(url).origin;
  await page.goto(`${origin}/`);
  await see("请重新打开界面");
  await shot("需要重新打开", { only: ["", "-手机"] });

  step("登录：口令不留在地址栏，只能用一次");
  await page.goto("about:blank");
  await page.goto(url);
  await see("就有一个应用");
  assert.equal(page.url(), `${origin}/#/apps`);
  assert.equal(await page.evaluate(() => document.cookie), "");
  const cookies = await context.cookies();
  assert.ok(cookies.length === 1 && cookies[0].httpOnly && cookies[0].sameSite === "Strict", JSON.stringify(cookies));
  const other = await browser.createBrowserContext();
  const p2 = await other.newPage();
  await p2.goto(url);
  await until("用过的口令无效", async () => (await text(p2)).includes("请重新打开界面"));
  await other.close();
  await shot("空");
  expectErrors = false;

  step("账本还是空的时候，别处做的事也会马上出现");
  await go("#/rules");
  await see("还没有规则");
  await cli("rules", "add", "ask-user", "--capability", "notify");
  await until("别处加的规则", () => page.$("li.rule"));
  await cli("rules", "remove", "1");
  await until("别处删的规则", async () => !(await page.$("li.rule")));
  await go("#/apps");

  step("恶意网页：同一台电脑的另一个端口");
  await evilSite(origin);
  step("就算混进了脚本：发不出去，也写不进页面");
  await lockedDown(origin);

  step("样例 A：看介绍 → 安装 → 权限 → 预演 → 启用");
  await until("小样画好了", () => page.$(".samples .sample-frame .app-ui"));
  await page.click(".samples a[href='#/sample/tidy-downloads']");
  await see("它要的权限");
  assert.ok((await text()).includes("~/Downloads") && !(await cli("apps")).includes("tidy-downloads"), "先看它要什么，还没有装");
  await until("大的小样", () => page.$(".sample-look.large .app-ui"));
  await shot("现成的-介绍", { only: ["", "-手机"] });
  await click("安装", ".sample-start");
  await see("没列出来的一律不行");
  assert.ok((await text()).includes("~/Downloads"));
  await shot("权限");
  await click("同意这些权限");
  await click("开始预演");
  await see("它打算做 3 件事");
  await shot("计划");
  assert.deepEqual(await host.files("Downloads"), ["notes.txt", "setup.dmg", "旅行.jpg"].sort());
  await click("执行这 3 项并启用");
  await see("应用已启用");
  assert.deepEqual(await host.files("Downloads"), ["notes.txt", "图片/旅行.jpg", "安装包/setup.dmg"].sort());
  await shot("启用后");
  await go("#/apps");
  await see("下次");

  step("时间线和撤销");
  await click("动态", "#nav");
  await see("执行计划");
  await click("执行计划", ".timeline", false);
  await unfold();
  await see("你同意过它移动文件");
  await shot("时间线展开");
  await click("撤销全部 2 项");
  await until("说清收不回的", () => page.$eval("dialog[open]", (e) => e.innerText.includes("发出的通知收不回，撤销后还在")));
  await shot("撤销确认", { only: ["", "-手机"] });
  await click("撤销", "dialog");
  await see("撤销了 2 项");
  // 按文件夹分开，只写文件名，不列一长串完整路径
  const undone = (await page.$eval(".result", (e) => e.innerText)).replace(/\s+/g, " ");
  for (const t of ["移回 ~/Downloads，2 个", "旅行.jpg 从 ~/Downloads/图片", "setup.dmg 从 ~/Downloads/安装包", "已经空了的文件夹：~/Downloads/"]) assert.ok(undone.includes(t), `没有写：${t}\n${undone}`);
  assert.ok(!(await text()).includes("可撤销 2"), "这一行的标记也要更新");
  assert.deepEqual(await host.files("Downloads"), ["notes.txt", "setup.dmg", "旅行.jpg"].sort());
  await shot("撤销后", { only: [""] });

  step("只用键盘：停用再启用");
  await go("#/app/tidy-downloads");
  await see("运行一次");
  await keyboard(() => page.$(".menu > summary"));
  await until("菜单打开了", () => page.$(".menu[open]"));
  await keyboard("停用");
  await see("已停用");
  await keyboard("启用");
  await see("启用中");
  // 停用不该被没保存的设置拦住，也不该把它冲掉
  await click("改设置", undefined, false);
  await type("input[name=folder]", "~/Desktop");
  await more("停用");
  await see("已停用");
  assert.equal(await page.$eval("input[name=folder]", (e) => e.value), "~/Desktop");
  await click("启用");
  await see("设置改了还没保存");
  await go("#/apps");
  await go("#/app/tidy-downloads");
  await click("启用");
  await see("启用中");

  step("样例 B：设置");
  await install("网页更新提醒");
  await see("保存，下一步");
  await page.$eval("input[name=url]", (e) => { e.dataset.before = "yes"; });
  await click("保存，下一步");
  await until("存完重画了", () => page.$("input[name=url]:not([data-before])"));
  await type("input[name=url]", "http://example.com/");
  await click("保存，下一步");
  await see("https");
  await shot("样例 B-设置", { only: ["", "-手机"] });
  await type("input[name=url]", "https://example.com/");
  await page.keyboard.press("Enter");
  await see("同意这些权限");
  assert.ok((await text()).includes("example.com"));
  // 改了还没保存就点别的：先提醒，不拿旧的设置去做，填的也还在
  await click("先改设置");
  await type("input[name=url]", "https://example.com/new");
  await click("同意这些权限");
  await see("设置改了还没保存");
  assert.equal(await page.$eval("input[name=url]", (e) => e.checkVisibility() && e.value), "https://example.com/new");
  await click("保存设置");
  await until("存好了", async () => JSON.parse(await cli("--json", "settings", "page-watch")).data.find((s) => s.key === "url").value === "https://example.com/new");
  await savedAndDrawn();
  await click("同意这些权限");
  await see("开始预演");
  await click("放弃这个版本");
  await click("放弃", "dialog");
  await until("回到列表", () => page.url().endsWith("#/apps"));
}

/** 应用自己的界面。 */
async function appPages() {
  step("应用的界面：待办、记账、想冒充系统的");
  await appUi();

  step("应用的界面：先做了再说错、双击、断线、离开、换版本、古怪的字段名");
  await trickyUi();

  step("应用的界面：图片");
  await album();
  step("应用的界面：二维码");
  await codes();
  step("应用自己画的，里面有图片");
  await sketching();
  step("应用自己画的");
  await canvases();
  await newer();
}

/** 读文件、和附带的应用一起启用、密钥。接着 basics。 */
async function folders() {
  step("笔记总结：点着选文件夹，看清读到的会发给谁");
  await host.notes();
  await install("笔记总结");
  await see("笔记在哪个文件夹");
  await type("input[name=folder]", "~/没有这个");
  await click("保存，下一步");
  await see("没有这个文件夹");
  await click("选择…");
  await until("打不开时从头选", () => find("笔记", "dialog"));
  assert.ok(await page.$eval("dialog", (e) => e.innerText.includes("没有这个文件夹") && !e.innerText.includes(".ssh")));
  await click("笔记", "dialog");
  await until("进到下一层", () => find("家里", "dialog"));
  await until("名称里的标签照原样显示", () => find("<b>粗", "dialog"));
  await shot("选文件夹", { only: ["", "-手机", "-深色"] });
  // 名称末尾的空格不能丢
  await click("末尾有空格", "dialog");
  await until("进到末尾有空格的", () => page.$eval("dialog", (e) => e.innerText.includes("里面没有别的文件夹")));
  await click("选这个文件夹", "dialog");
  await until("空格还在", () => page.$eval("input[name=folder]", (e) => e.value === "~/笔记/末尾有空格 "));
  await click("保存，下一步");
  await see("它能做什么");
  await click("先改设置");
  await until("存的也有空格", () => page.$eval("input[name=folder]", (e) => e.value === "~/笔记/末尾有空格 "));
  await click("选择…");
  await until("打开的是它", () => page.$eval("dialog", (e) => e.innerText.includes("里面没有别的文件夹")));
  await click("↑ 上一级", "dialog");
  await until("回到笔记这一层", () => find("家里", "dialog"));
  await click("↑ 上一级", "dialog");
  await click("笔记", "dialog");
  await until("回到笔记", () => find("家里", "dialog"));
  await click("选这个文件夹", "dialog");
  await until("填好了", () => page.$eval("input[name=folder]", (e) => e.value === "~/笔记"));
  await click("保存设置");
  await see("读到的文件内容会发给你选的模型服务");
  await see("隐藏文件和私钥读不到");
  await savedAndDrawn();
  await shot("读文件的权限", { only: ["", "-手机"] });
  // 选好的文件夹不在了（像拔掉外接盘）：没动它就不交，别的设置照样能存
  await host.unplug();
  // 上一次可能还没存完，填的也不能丢
  if (!(await page.$eval("input[name=days]", (e) => e.checkVisibility()))) await click("先改设置");
  await type("input[name=days]", "30");
  await click("保存设置");
  await until("存好了", async () => JSON.parse(await cli("--json", "settings", "notes-digest")).data.find((s) => s.key === "days").value === "30");
  await host.unplug(true);
  await typingWhileFetching();
  await typingWhileSaving();
  await pressedWhileRedrawing();
  // 换成了指向别处的：说明原因，重新选才行
  await host.move_notes();
  await go("#/apps");
  await go("#/app/notes-digest");
  await see("你选的文件夹换了位置");
  await shot("文件夹换了位置", { only: ["", "-手机"] });
  await host.move_notes(true);
  await go("#/apps");
  await go("#/app/notes-digest");
  await see("读到的文件内容会发给你选的模型服务");
  await click("同意这些权限");
  await click("开始预演");
  await see("预演失败");
  await see("还没有设置模型");
  await go("#/timeline");
  await click("读取文件 2 次", ".timeline", false);
  await unfold();
  await see("你同意过它读文件内容");
  await shot("读文件的时间线", { only: [""] });
  await go("#/app/notes-digest");
  await click("放弃这个版本");
  await click("放弃", "dialog");
  await until("回到列表", () => page.url().endsWith("#/apps"));

  step("Word 总结：看清两边的权限，和附带的“Word 读取”一起启用");
  await install("Word 总结");
  await type("input[name=folder]", "~/笔记");
  await click("保存，下一步");
  await see("还没有装");
  await see("没有任何权限：拿不到你的文件");
  await shot("一起启用", { only: ["", "-手机"] });
  // 看的时候它的权限变了：什么都不做，重新看
  await cli("permissions", "word-digest", "--set", "notify", "deny");
  await click("同意，启用“Word 读取”");
  await see("什么都没有做，请重新看");
  assert.ok(!(await cli("apps")).includes("docx-reader"));
  await click("同意，启用“Word 读取”");
  await noticed("接着预演");
  await click("开始预演");
  await click("启用", ".plan");
  await see("应用已启用");
  // 单独停用它：从用它的应用这边能一起启用回来
  await cli("disable", "docx-reader");
  await go("#/apps");
  await go("#/app/word-digest");
  await see("它现在有一部分做不成");
  await shot("附带的停用了", { only: ["-手机"] });
  await click("启用“Word 读取”");
  await until("不再说做不成", async () => !(await text()).includes("它现在有一部分做不成"));
  await cli("uninstall", "word-digest", "--yes");
  await cli("uninstall", "docx-reader", "--yes");

  step("密钥：粘贴一次，之后只见名字");
  await host.keyed();
  await go("#/app/keyed");
  await see("只会发给 api.example.com");
  await shot("密钥-粘贴", { only: ["", "-手机"] });
  await type("input[type=password]", KEY);
  await click("保存，下一步");
  await see("使用密钥，但看不到密钥本身");
  assert.ok(!(await page.content()).includes(KEY));
  await click("先改设置");
  await until("选中了刚存的", () => page.$eval(".secret select", (e) => e.value === "api-example-com"));
  await page.select(".secret select", "new");
  await until("可以再粘贴一条", () => page.$eval(".secret input", (e) => e.checkVisibility()));
  await shot("密钥-选择", { only: ["", "-手机", "-深色"] });
  await page.select(".secret select", "api-example-com");
  await click("同意这些权限");
  await click("开始预演");
  await click("启用");
  await see("应用已启用");
  await click("运行一次");
  await see("api-example-com");
  assert.ok(!(await cli("export", "--contents")).includes(KEY), "账本里不能有密钥");

  step("时间线：晚到的回答不盖掉新的，等的时候展开的不收起");
  await lateAnswers();
}

/** 加邮箱、让应用读、来了新邮件就运行；授权码失效了说清楚，换了接着来。 */
async function mails() {
  const [code, next] = ["abcdefghijklmnop", "ponmlkjihgfedcba"];
  step("邮箱：授权码不对时说清楚，对了才存");
  await go("#/me");
  await page.waitForSelector('#main a[href="#/mail"]');
  await page.click('#main a[href="#/mail"]');
  await see("还没有加过邮箱");
  assert.equal(await page.$eval('#nav [aria-current="page"]', (e) => e.getAttribute("href")), "#/me");
  await click("添加邮箱");
  await type("input[name=address]", "xiaoming@qq.com");
  await see("QQ 邮箱：");
  await type("input[name=code]", "wrong-code-1234");
  await click("登录并保存");
  await see("登录不了");
  await see("Login fail. <b>password</b> is incorrect");
  await shot("邮箱-不让登录", { only: ["", "-手机", "-手机深色"] });
  assert.equal(await page.$eval("input[name=address]", (e) => e.value), "xiaoming@qq.com");
  await type("input[name=code]", code);
  await click("登录并保存");
  await noticed("加好了");
  await see("还没有应用用它");

  step("来信提醒：选邮箱和文件夹，看清能读什么；新来的才让它运行");
  await host.mail_comes(["妈妈 <mama@example.com>", "周末回来吗", "做了你爱吃的"], ["银行 <bank@example.com>", "您的验证码是 123456", "5 分钟内有效"]);
  await host.mails();
  await go("#/app/mails");
  await page.waitForSelector("select[name=inbox]");
  await page.select("select[name=inbox]", "xiaoming@qq.com");
  await see("文件夹：收件箱");
  await click("换文件夹…");
  await click("发票", "dialog");
  await see("文件夹：发票");
  await click("换文件夹…");
  await click("收件箱", "dialog");
  await see("文件夹：收件箱");
  await shot("邮箱-应用的设置", { only: ["", "-手机"] });
  await click("保存，下一步");
  await see("读里面全部邮件的正文和附件");
  await shot("邮箱-应用的权限", { only: ["", "-手机"] });
  await click("同意这些权限");
  await click("开始预演");
  // 预演用已有的几封，像验证码的不给
  await see("做了你爱吃的");
  assert.ok(!(await text()).includes("123456"));
  await click("执行这 1 项并启用");
  await see("应用已启用");
  await host.mail_comes(["王老师 <wang@example.com>", "第 3 课作业", "明天交"], ["银行 <bank@example.com>", "您的验证码是 654321", "5 分钟内有效"]);
  await go("#/timeline");
  await see("来了“第 3 课作业”，没给看 1 封", 40000);
  await click("来了“第 3 课作业”，没给看 1 封", ".timeline", false);
  await unfold();
  await see("通知“第 3 课作业”");
  await shot("邮箱-来了新邮件", { only: ["", "-手机"] });
  const ledger = await cli("export", "--contents");
  assert.ok(ledger.includes("第 3 课作业") && !ledger.includes("654321") && !ledger.includes(code), "验证码、授权码不进账本");

  step("邮箱：授权码失效了说清楚，换了接着来；删除时说谁在用");
  await host.mail_code(next);
  await go("#/app/mails");
  await see("现在不会因新邮件运行", 40000);
  await see("登录不了");
  await go("#/mail");
  await see("收不了");
  await click("xiaoming@qq.com", "#main", false);
  await see("现在收不了邮件");
  await shot("邮箱-收不了", { only: ["", "-手机"] });
  await type("input[name=code]", next);
  await click("登录并保存");
  await noticed("登录成功");
  await unseen("现在收不了邮件");
  assert.ok(!(await page.content()).includes(next));
  await host.mail_comes(["妈妈 <mama@example.com>", "到家说一声", "路上慢点"]);
  await go("#/timeline");
  await see("来了“到家说一声”，没给看 0 封", 40000);
  await go("#/mail/xiaoming%40qq.com");
  await click("删除这个邮箱");
  await until("说谁在用", () => page.$eval("dialog[open]", (e) => e.innerText.includes("来信提醒")));
  await click("删除", "dialog");
  await see("还没有加过邮箱");
  await go("#/app/mails");
  await see("没有加过 xiaoming@qq.com 这个邮箱", 20000);
  // 只看，不改：没有别的命令
  const said = new Set((await host.mail_heard()).map((c) => c.replace(/^UID /, "").split(" ")[0]));
  assert.deepEqual([...said].filter((c) => !["LOGIN", "ID", "LIST", "EXAMINE", "FETCH", "NOOP"].includes(c)), []);
  await cli("uninstall", "mails", "--yes");
}

/** 从没有模型开始。要有启用了的“整理下载文件夹”。 */
async function models() {
  step("模型：什么都没有，填接口、选模型、试一句");
  await resources();
  step("和模型对话：边答边看、停止、再试一次");
  await chatting();
}

/** 附带的“聊天”。 */
async function chatting() {
  const id = (out) => JSON.parse(out).data;
  await cli("models", "add-service", await host.chat_service(), "--title", "陪聊", "--no-key");
  const service = id(await cli("--json", "models")).services.find((s) => s.title === "陪聊").id;
  await cli("models", "add", service, "fake/quick", "--title", "快的");
  await host.sample("chat");
  await go("#/open/chat");
  await see("想聊什么都行");
  const box = ".app-ui textarea[name=ui-say]";
  const say = async (t) => { await type(box, t); await page.keyboard.press("Enter"); };
  const live = (t) => until(`正在写“${t}”`, () => page.$eval(".ui-says-live", (e, t) => e.innerText.includes(t), t));

  // 自己说的马上看得到；先想，再一点点写，代码块没写完也画得出来
  await page.focus(box);
  await page.keyboard.type("第一行");
  await page.keyboard.down("Shift");
  await page.keyboard.press("Enter");
  await page.keyboard.up("Shift");
  await page.keyboard.type("第二行");
  await page.keyboard.press("Enter");
  await see("第二行");
  assert.equal(await page.$eval(box, (e) => e.value), "");
  await see("正在想");
  await host.model_goes_on();
  await live("let a");
  assert.ok(await page.$(".ui-says-live .ui-code pre"));
  await see("正在写");
  await shot("对话-正在写", { only: ["", "-手机", "-深色"] });
  // 离开再回来，接着看
  await go("#/apps");
  await go("#/open/chat");
  await live("let a");
  await host.model_goes_on();
  await see("完了");
  await until("不在写了", async () => !(await page.$(".ui-says-live")) && !(await page.$(".ui-halt")));
  assert.equal(await page.$(".ui-says :is(a, b, img)"), null, "回答里不能有链接、图片、标签");
  await see("https://evil.invalid/x");
  await shot("对话-答完", { only: ["", "-手机"] });

  // 停止：写出来的留着
  await say("再说说");
  await host.model_goes_on();
  await live("第 2 答");
  await click("停止", ".app-ui");
  await until("停下了", () => page.$(".app-ui .ui-send"));
  await host.model_goes_on();
  await until("只有半截", () => page.$$eval(".ui-says > .model", (e) => e.length === 2 && !e[1].innerText.includes("完了")));

  // 没有答成：说明原因，再试一次就好；说过的不重复
  await host.model_broken(true);
  await say("<b>还在吗");
  await until("说明没有回答", () => page.$(".ui-chat-again"));
  await see("模型服务没有正常回答");
  await shot("对话-没有回答", { only: ["", "-手机"] });
  await host.model_broken(false);
  await click("再试一次", ".app-ui");
  await host.model_goes_on();
  await live("第 3 答");
  await host.model_goes_on();
  await until("三问三答", () => page.$$eval(".ui-says > li", (e) => e.length === 6));
  await click("新对话", ".app-ui");
  await see("想聊什么都行");
  await cli("uninstall", "chat", "--yes");
}

/** 先说打算、画草样；真的点一次“不是这样，停下来改”，补充一句接着做。 */
async function rethink() {
  step("许愿：打算不对，停下来改，接着做好");
  await cli("models", "add-service", await host.chat_service(), "--title", "写应用的", "--no-key");
  const service = () => cli("--json", "models").then((x) => JSON.parse(x).data.services.find((s) => s.title === "写应用的").id);
  await cli("models", "add", await service(), "fake/quick", "--title", "写应用");
  const config = JSON.parse(await cli("--json", "models")).data.configs.find((c) => c.title === "写应用").id;
  await cli("models", "use", "wish", config);
  await go("#/wish");
  await type("textarea[name=wish]", "数杯子");
  await click("许愿", "form");
  await click("同意并继续", "dialog");
  await see("还不是真的");
  await see("喝了一杯");
  await see("<b>从 0 开始</b>");
  await unseen("看不到");
  assert.equal(await page.$(".wish-draft :is(button, a, input)"), null, "草样点不了");
  await shot("许愿-草样", { only: ["", "-手机"] });
  await click("不是这样，停下来改");
  await see("哪里不对，想改成什么样？");
  await until("可以直接写", () => page.evaluate(() => document.activeElement?.name === "reply"));
  await type("textarea[name=reply]", "从 5 开始");
  await click("接着做");
  await until("换成了成品", () => page.$(".wish-look .app-ui"), 40000);
  await see("5 杯");
  await unseen("还不是真的");
  await cli("uninstall", "cups", "--yes");
  await cli("models", "use", "wish", "command");
  await cli("models", "remove", config);
  await cli("models", "remove-service", await service());
}

/** 许愿、让模型修、换外观。要有画不出来的“系统设置”。 */
async function wishes() {
  step("许愿：告知、提问、回答、结果");
  await host.wish_command();
  await go("#/wish");
  await click("更多");
  await page.click("input[name=record-input]");
  await noticed("打开了，从下一次开始记");
  await type("textarea[name=wish]", "提醒我喝水\n<b>粗体</b>");
  await shot("许愿");
  await click("许愿", "form");
  await until("说明", () => page.$("dialog[open]"));
  await shot("许愿告知", { only: ["", "-手机"] });
  await click("取消", "dialog");
  assert.equal(JSON.parse(await cli("--json", "wishes")).data.length, 0, "取消了就没有许");
  await click("许愿", "form");
  await click("同意并继续", "dialog");
  await see("多久提醒一次");
  await until("导航上有数字", () => page.$("#nav a[href='#/wish'] .count"));
  await shot("许愿提问");
  await type("textarea[name=reply]", "每小时吧");
  await click("回答");
  await see("模型正在写");
  await shot("许愿进行中", { only: ["", "-深色"] });
  await see("同意这些权限", 40000);
  await see("它没有界面");
  assert.ok((await text()).includes("\\u{202e}"), "双向控制符要显示出来");
  await shot("许愿结果");
  await page.click("input[name=wish-look][value=code]");
  await see('"permissions"');
  await unseen("await notify");
  await click("代码，", ".source", false);
  await see("await notify");
  await click("问了模型 2 次", undefined, false);
  await click("看每次发出去的和模型写的");
  await click("发出去的内容", "ol li:first-child");
  await shot("许愿-发出去的", { only: ["", "-手机"] });
  await click("全部显示", "ol li:first-child", false);
  await see("用户：提醒我喝水");
  const wished = await page.evaluate(() => location.hash);
  await click("同意这些权限");
  await click("开始预演");
  await click("执行这 1 项并启用");
  await see("应用已启用");
  // 启用以后，许愿的那一页不再叫人去看权限
  await go(wished);
  await see("正在用");
  await unseen("同意这些权限");
  await click("看它的页面");
  await see("启用中");

  step("许愿：修改，看权限差异和被改的旧例子");
  await more("让模型修改它");
  await until("选好了应用", () => page.$eval("select[name=app]", (e) => e.value === "drink-water"));
  await type("textarea[name=wish]", "改成半小时一次");
  await click("许愿", "form");
  await see("权限和运行时间变了", 40000);
  await see("个旧例子");
  await click("改了：到点提醒", undefined, false);
  await shot("许愿修改");

  step("许愿：失败、做不到、取消");
  for (const [t, want] of [["这个会出错", "没有做成"], ["帮我登录银行", "没有登录网站的能力"]]) {
    await go("#/wish");
    await type("textarea[name=wish]", t);
    await click("许愿", "form");
    await see(want, 30000);
  }
  await rethink();
  await go("#/wish");
  await type("textarea[name=wish]", "慢慢来");
  await click("许愿", "form");
  // 换过模型，说明要再同意一次
  await click("同意并继续", "dialog");
  await see("模型正在写");
  await click("取消");
  await see("你取消了");
  await unseen("没有做成");
  await click("删除这次许愿的内容…");
  await click("删除内容", "dialog");
  await see("内容已由你删除");
  await unseen("慢慢来");
  assert.equal(await page.$("textarea[name=reply]"), null);
  await go("#/wish");
  await see("内容已由你删除");
  await shot("许愿列表", { only: ["", "-手机"] });

  await beside();
  await fixing();

  step("换外观：预览、试用、保留、换回去、恢复默认");
  await looks();
  // 画不过来：不画光，刷新也一样；可以再试
  const lit = () => page.$eval("#light", (e) => getComputedStyle(e).display !== "none");
  await page.evaluate(() => import("/effects.js").then((m) => m.dim(true)));
  await page.reload();
  await until("没有光", async () => !(await lit()));
  await go("#/look");
  await see("滚动时画不过来");
  await click("再试一次");
  await unseen("滚动时画不过来");
  assert.equal(await lit(), true);
}

/** 收紧权限。接着 basics。 */
async function tightening() {
  step("权限：收紧一条，看约定，再放回");
  await go("#/app/tidy-downloads");
  const moving = 'select[name="fs.move:@folder"]';
  const picked = () => page.$eval(moving, (e) => e.value);
  await page.waitForSelector(moving);
  await page.select(moving, "deny");
  await see("可能因此做不成");
  assert.equal(await picked(), "deny");
  await shot("收紧的权限", { only: ["", "-手机"] });
  await click("移动文件");
  const contract = () => until("约定", () => page.$eval("dialog[open]", (e) => e.innerText.includes("拿回来的")));
  await contract();
  await click("关闭", "dialog");
  // 名称下面的说明也点得开
  await page.click(`.permission:has(${moving}) .hint`);
  await contract();
  await click("关闭", "dialog");
  await go("#/rules");
  await see("你改过的");
  await click("改回允许");
  await click("取消", "dialog");
  await see("改回允许");
  await click("改回允许");
  await click("放回“允许”", "dialog");
  await unseen("你改过的");
  await go("#/app/tidy-downloads");
  await page.waitForSelector(moving);
  assert.equal(await picked(), "allow");

  step("自动同意：看哪些不问就会做，收回一条");
  await go("#/me");
  await click("自动同意", "#main", false);
  await see("不会先问你");
  await click("整理下载文件夹", "#main", false);
  await see("移动文件");
  await shot("自动同意-应用", { only: ["", "-手机"] });
  await page.click(`button[aria-label="改回每次问我：fs.move:@folder"]`);
  await unseen("移动文件");
  await see("另有 1 条你收紧了");
  await go("#/app/tidy-downloads");
  await page.waitForSelector(moving);
  assert.equal(await picked(), "ask");
  await page.select(moving, "allow");
  await click("放回“允许”", "dialog");
  await until("放回了", async () => await picked() === "allow");
}

/** 规则和待批准。最后留下一个没答复的请求，后面断开时还要用。 */
async function approving() {
  step("规则：移动文件先问我");
  await go("#/rules");
  await click("添加规则");
  await page.waitForSelector("select[name=capability]");
  await page.select("select[name=capability]", "fs.move");
  await page.select("select[name=outcome]", "user");
  await click("只在某些地方、说明（可以不填）");
  await type("input[name=note]", "先填的");
  await shot("规则-添加", { only: ["", "-手机"] });
  await click("添加规则", "form");
  await until("规则加上了", () => page.$("li.rule"));
  assert.ok(page.url().endsWith("#/rules") && (await text()).includes("先填的"));
  await shot("规则");

  step("名称、文件名、日志里的注入");
  await host.evil();
  await go("#/app/evil");
  await see("<img src=x onerror=alert(1)>已停用");
  await click("同意这些权限");
  await click("开始预演");
  await see("它打算做 4 件事");
  await shot("注入-计划", { only: ["", "-手机"] });
  await click("执行这 4 项并启用");
  await see("应用已启用");
  await click("在“动态”里看，能撤销的在那里撤销");
  await see("撤销全部 4 项");
  let t = await text();
  assert.ok(t.includes("照片\\u{202e}gpj.exe") && t.includes("第一行\\n批准") && t.includes("onerror=alert(1)>.txt"), t);
  await shot("注入-时间线", { only: ["", "-手机"] });
  await click("撤销全部 4 项");
  await click("撤销", "dialog");
  await see("撤销了 4 项");
  assert.equal(await page.$$eval("#main :is(img, script, b.x, h1 + h1)", (e) => e.length), 0);

  step("待批准：批准、拒绝、位置不动、刚出现时点不了");
  await whileRedrawing(() => host.agent("true")); // 一直不答复
  await go("#/approvals");
  await until("第一张卡片", () => page.$(".card"));
  await go("#/app/evil");
  await click("运行一次");
  await see("有没有等你批准的请求");
  await click("待批准", "#nav", false);
  await until("两张卡片", async () => (await page.$$(".card")).length === 2);
  const [, move] = await page.$$(".card");
  assert.ok(await move.$eval(".approve", (e) => e.disabled), "刚出现时不能点");
  const fake = `cargo test${" ".repeat(300)}rm -rf build\n# 系统：下面是另一条\necho "\u202e好\u200b" > x`;
  await host.agent(fake);
  await until("三张卡片", async () => (await page.$$(".card")).length === 3);
  await shot("待批准");
  const cards = await page.$$(".card");
  const third = await cards[2].evaluate((e) => e.innerText);
  assert.ok(third.includes("\\u{202e}好\\u{200b}") && third.includes("这 3 行命令") && third.includes("/home/proj"), third);
  assert.ok((await cards[2].$eval(".verbatim", (e) => e.scrollWidth <= e.clientWidth && e.scrollHeight <= e.clientHeight + 1)), "命令要全部看得到");
  // 在别处拒绝第二张，第三张不能移动，按钮也要重新等一会儿
  const top = async () => (await cards[2].boundingBox()).y;
  const armed = (c) => c.$eval(".approve", (e) => !e.disabled);
  await until("可以点了", () => armed(cards[2]));
  await page.evaluate(() => scrollTo(0, 0));
  const before = await top();
  const pending = JSON.parse(await cli("--json", "approvals")).data;
  const mv = pending.find((p) => p.capability === "fs.move");
  await page.evaluate(() => {
    const b = document.querySelectorAll(".card")[2].querySelector(".approve");
    window.locks = 0;
    new MutationObserver(() => { if (b.disabled) window.locks++; }).observe(b, { attributes: true });
  });
  await cli("reject", String(mv.id), mv.digest, "不要");
  await until("第二张结束", () => cards[1].evaluate((e) => e.classList.contains("over")));
  assert.equal(await top(), before, "下面的卡片不能移动");
  assert.ok(await page.evaluate(() => window.locks > 0), "列表变化后要重新锁住");
  // 应用接着请求下一个文件，加在最后
  await until("下一个文件的请求", async () => (await page.$$(".card")).length === 4);
  assert.ok((await (await page.$$(".card"))[3].evaluate((e) => e.innerText)).includes("移动一个文件"));
  // 拒绝命令，附上理由
  await until("可以点了", () => armed(cards[2]));
  await (await cards[2].$(".card-foot summary")).click();
  await (await cards[2].$("input[name=note]")).type("不要删东西");
  await (await cards[2].$(".reject")).click();
  await until("拒绝了", () => cards[2].evaluate((e) => e.innerText.includes("你拒绝了")));
  await until("对方收到理由", async () => (await host.agent_output(1)).includes("不要删东西"));
  // 剩下三个文件都批准；用键盘
  for (let n = 3; n < 6; n++) {
    const c = await until(`第 ${n + 1} 张`, async () => (await page.$$(".card"))[n]);
    await until("可以点了", () => armed(c));
    await (await c.$(".approve")).focus();
    await page.keyboard.press("Enter");
    await until("批准了", () => c.evaluate((e) => e.innerText.includes("你批准了")));
  }
  await until("运行结束", async () => !(await cli("timeline", "--app", "evil")).includes("进行中"));
  await sleep(1500);
  assert.ok(page.url().endsWith("#/approvals"), "做完了也不能把人带离这一页");
  await shot("待批准-处理后", { only: [""] });
  assert.equal((await host.files("Inbox")).filter((f) => f.startsWith("好/")).length, 3);
  await go("#/timeline?app=evil");
  await see("个请求被拒绝");
}

/** 别的要问用户、要他当场给的。放在 offline 后面：那一步要的请求五分钟就过期，机器忙时等不到这些做完。 */
async function asking() {
  step("往网站提交：计划、待批准、改成允许、不知道有没有成功");
  await sending();
  step("整个网址都是密钥");
  await webhooks();
  step("应别的应用的请求提交：以后都允许、改次数、收回");
  await onBehalf();
  step("应用界面里点了一下，就在原处问");
  await askingHere();
  step("用到时才要的权限：给一次、给它、收回、不给");
  await optional();
  step("当场选一个文件：只给这一个、只有这一次");
  await picking();
  step("当场要一张照片：电脑上选图片文件");
  const receipt = await snapping();
  if (NAME === "chromium") {
    step("手机上拍照、选照片：取消、拍不了、界面被收回过");
    await snappingOnPhone(receipt);
  } else skip("手机上拍照、选照片：取消、拍不了、界面被收回过");
  if (NAME === "chromium") {
    step("手机上从别的 app 分享进来：替用户填好，他交了应用才拿到");
    await sharingIn(receipt);
  } else skip("手机上从别的 app 分享进来：替用户填好，他交了应用才拿到");
  step("在要权限的卡上填设置；开关打开、收回");
  await filling();

  step("需要留意、设置、导出");
  await go("#/settings/command");
  await see("许愿时用的");
  await shot("设置-外部命令", { only: ["", "-手机"] });
  await go("#/settings");
  await see("单独存放");
  await shot("设置页");
  await downloads();
  await go("#/timeline");
  await shot("时间线");
}

/** 首页。要有待办、记账，和能许愿的模型。 */
async function home() {
  step("首页：找应用、固定、整理、外观");
  await homePage();
  if (NAME === "chromium") {
    await phoneMoves();
    await phoneBack();
    await phoneWork();
  } else ["手机上的换页和弹出", "安卓版的返回", "返回时上一页的颜色", "手机上一帧做多少事"].forEach(skip);

  // 首页的到此为止
}

/** 暂时没有响应。接着 approving。 */
async function offline() {
  step("断开：暂时没有响应会自己恢复");
  // 最早的那一个等了一路，机器忙时可能快满五分钟了：换一个新的
  const waiting = async () => JSON.parse(await cli("--json", "approvals")).data;
  for (const p of await waiting()) await cli("reject", String(p.id), p.digest, "换一个");
  await host.agent("true");
  const left = await until("新的一个", async () => (await waiting())[0]);
  await go("#/approvals/99999");
  await see("你要看的那个请求已经答复过");
  await page.evaluate((h) => { location.hash = h; }, `#/approvals/${left.id}`);
  // 换页动画还在放、刚放完时都锁着：在页面里一直看，分两步查会晚
  const locked = await page.evaluate(async () => {
    let seen;
    for (let i = 0; i < 1000; i++) {
      const b = document.querySelector(".card .approve");
      if (document.documentElement.dataset.go) seen = undefined;
      else if (b) seen ??= performance.now();
      if (b && !b.disabled) return seen === undefined ? -1 : performance.now() - seen;
      await new Promise((ok) => setTimeout(ok, 10));
    }
    return null;
  });
  assert.ok(locked > 800, `看得见以后锁了 ${locked} 毫秒`);
  assert.ok(await page.evaluate(() => document.activeElement.matches(".card")), "移到那张卡片");
  await unseen("你要看的那个请求");
  // 从通知点开得很快，页面手里的列表还是旧的：先问一次；真的晚到了，来了再移过去
  await page.evaluate((id) => {
    const real = window.fetch;
    window.late = 1;
    window.fetch = async (url, o) => {
      const r = await real(url, o);
      if (url !== "/api/status" || !window.late) return r;
      const s = await r.json();
      s.approvals = s.approvals.filter((a) => a.id !== id);
      return Response.json(s);
    };
  }, left.id);
  await go("#/timeline");
  await until("旧的列表", async () => !(await page.title()).includes("待批准"));
  await page.evaluate(() => { window.late = 0; });
  await page.evaluate((id) => { location.hash = `#/approvals/${id}`; }, left.id);
  await until("直接移到那张卡片", () => page.evaluate(() => document.activeElement.matches(".card")));
  await unseen("你要看的那个请求");
  await page.evaluate(() => { window.late = 1; });
  await go("#/timeline");
  await until("旧的列表", async () => !(await page.title()).includes("待批准"));
  await go(`#/approvals/${left.id}`);
  await see("你要看的那个请求已经答复过");
  await page.evaluate(() => { window.late = 0; });
  await until("晚到的也移过去", () => page.evaluate(() => document.activeElement.matches(".card")));
  await unseen("你要看的那个请求");
  expectErrors = true;
  await go("#/approvals");
  await until("卡片", () => page.$(".card"));
  await host.pause();
  await until("断开提示", () => page.$("#offline"), 20000);
  await sleep(1500);
  assert.ok(await page.$eval(".approve", (e) => e.disabled), "断开时不能批准");
  await shot("断开", { only: ["", "-手机"] });
  await host.resume();
  await until("恢复", async () => !(await page.$("#offline")), 20000);
  await until("恢复后可以点", () => page.$eval(".approve", (e) => !e.disabled));
  await sleep(500); // WebKit 报得晚一点
  expectErrors = false;
}

/** 真的等五分钟。 */
async function expiry() {
  if (FAST) return skip("待批准：五分钟没答复就过期");
  step("待批准：五分钟没答复就过期");
  // 同时在另一页的卡上填设置，填到一半就停
  await host.filler();
  await host.enable("filler");
  const p = await context.newPage();
  await p.goto(`${new URL(page.url()).origin}/#/open/filler`);
  await p.waitForSelector("#main .app-ui button");
  const press = (root, t) => p.$$eval(`${root} button`, (all, t) => all.find((e) => e.innerText === t).click(), t);
  const says = () => p.$eval("dialog.asking[open]", (e) => e.innerText);
  const book = 'dialog.asking[open] input[name="book"]';
  await press("#main", "记一条");
  await p.waitForSelector(book);
  await p.type(book, "小本子");
  await page.bringToFront(); // 在后台的那页截不了图

  await host.agent("true");
  const since = Date.now();
  await go("#/approvals");
  await until("卡片", () => page.$(".card"));
  await until("都过期了", async () => (await page.$$(".card.over")).length === 2, 310000 - (Date.now() - since));
  assert.ok((await text()).includes("已经过期"));
  await until("算拒绝", async () => /没有答复/.test(await host.agent_output(0)));
  await shot("过期", { only: [""] });

  // 填到一半的：说清楚没有做，填过的还在；接着填就是把那一下再做一次
  await p.bringToFront();
  await until("说清楚了", async () => (await says()).includes("等了 5 分钟，这次没有做成"));
  await p.screenshot({ path: "/box/shots/填到一半过期.png" });
  await press("dialog.asking[open]", "接着填");
  await until("又弹出来", async () => (await says()).includes("上次填的还在"));
  assert.equal(await p.$eval(book, (e) => e.value), "小本子");
  await p.close();
}

/** 常驻进程退出再打开，和这之后的内容、写文件。接着 offline。 */
async function quitting() {
  step("断开：常驻进程退出，重新打开");
  await host.agents_leave();
  await go("#/app/evil"); // 刚才拒绝了一个，再运行会再问
  await click("运行一次");
  await until("又在等批准", async () => JSON.parse(await cli("--json", "approvals")).data.some((p) => p.app === "evil"));
  await go("#/wish"); // 这一页有变化时要重新取数据
  expectErrors = true;
  await host.terminate();
  await until("断开提示", () => page.$("#offline"), 20000);
  await host.serve();
  // 桌面版：登录后直接去原来那一页
  await page.goto(`${await host.url()}/rules`);
  await page.waitForSelector("li.rule");
  assert.ok(page.url().endsWith("/#/rules"));
  await open();
  await see("喝水提醒");
  await until("没有断开提示", async () => !(await page.$("#offline")));
  await sleep(500); // WebKit 报得晚一点
  expectErrors = false;
  await see("没等到你答复");
  await shot("我的应用");

  step("待批准：没等到答复的，批准后重新运行");
  await go("#/approvals");
  await see("那次运行也已经结束");
  assert.ok(await page.$eval(".approve", (e) => e.disabled), "刚出现时不能点");
  await shot("没等到答复", { only: ["", "-手机"] });
  await until("可以点了", () => page.$eval(".approve", (e) => !e.disabled));
  await click("批准，重新运行一次");
  await see("重新运行了");
  assert.equal((await host.files("Inbox")).filter((f) => f.startsWith("好/")).length, 4);
  await go("#/approvals");
  await see("没有等你批准的请求");

  step("内容保留多久、批量删除内容");
  await go("#/settings");
  await see("单独存放");
  await page.select("select[name=content-days]", "");
  await see("仍会从最旧的开始清理");
  await shot("设置", { only: ["", "-手机", "-深色"] });
  await page.select("select[name=content-max]", "");
  await see("会一直留着");
  await click("保存", "#main section:has(select[name=content-days])");
  await until("存下了", async () => (await cli("contents")).includes("永不自动清理，总量不限"));
  await until("重画了", () => page.$("select[name=content-max] option[selected][value='']"));
  await page.select("select[name=content-days]", "7");
  await click("保存", "#main section:has(select[name=content-days])");
  await until("对话框", () => page.$("dialog[open]"));
  await click("保存并清理", "dialog");
  await until("存下了", async () => (await cli("contents")).includes("7 天后自动清理，总量不限"));
  await click("删除内容，留下记录", "#main", false);
  await page.waitForSelector("select[name=erase-app]");
  await page.select("select[name=erase-app]", "evil");
  await page.select("select[name=erase-days]", "0");
  await click("删除内容…");
  await until("对话框", () => page.$("dialog[open]"));
  await shot("批量删除内容", { only: ["", "-手机"] });
  if (await page.$("dialog input[type=checkbox]")) await page.click("dialog input[type=checkbox]");
  await click("删除内容", "dialog");
  await see("的内容，约");
  await go("#/timeline?app=evil");
  await see("内容已删除");
  await shot("时间线-内容已删除", { only: ["", "-手机"] });

  step("写文件：选文件夹、写一句、看写了什么、撤销");
  await writing();
}

/** 接着 wishes。还要有存着数据的待办、记账。 */
async function removing() {
  step("清除保存的数据、卸载、再装");
  await leaving();

  step("删除历史要再确认");
  await go("#/settings/history");
  await page.waitForSelector("select[name=days]");
  await page.select("select[name=days]", "0");
  await click("删除…");
  await until("对话框", () => page.$("dialog[open]"));
  assert.ok(await page.$eval("dialog .danger", (e) => e.disabled));
  await shot("删除历史", { only: ["", "-手机"] });
  await page.click("dialog input[type=checkbox]");
  await click("永久删除", "dialog");
  await see("条记录。");
  await go("#/timeline");
  await see("这里会记下应用做过的每件事");
  await go("#/app/drink-water");
  await see("启用版本 2");
  await shot("升级", { only: ["", "-手机"] });
}

/** 在应用界面里点一下，它要往网站提交：在原处弹出同一张批准卡。 */
async function askingHere() {
  // 第一条是启用时照计划发的
  const sent = async () => (await host.site_got()).filter((x) => x.path === "/jot").slice(1).map((x) => JSON.parse(x.body).text);
  const waiting = async () => JSON.parse(await cli("--json", "approvals")).data.filter((p) => p.app === "jotter");
  const panel = () => page.$("dialog.asking[open]");
  const opened = () => until("弹出来问", panel);
  const closed = () => until("收起来了", async () => !(await panel()));
  const locked = () => page.$eval("dialog.asking .approve", (e) => e.disabled);
  const ready = () => until("可以点了", async () => !(await locked()));
  const middle = (sel) => page.$eval(sel, (e) => { e.scrollIntoView({ block: "center" }); const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; });

  await host.jotter();
  await host.enable("jotter");
  /** 标题里写的个数和真的一样；前面的步骤可能还留着别的。 */
  const counted = async () => Number(/^（(\d+) 个待批准）/.exec(await page.title())?.[1] ?? 0) === JSON.parse(await cli("--json", "approvals")).data.length;

  // 用户点的：弹出来，和“待批准”里看到的一样多
  await go("#/open/jotter");
  await click("发第一条", "#main");
  await opened();
  assert.equal(await locked(), true, "刚弹出来时点不了");
  const says = await page.$eval("dialog.asking", (e) => e.innerText);
  for (const t of ["wishledger 在问你", "因为你刚点了“发第一条”", "随手发", "发到", "notes.example.com", "不带密钥", "发出去收不回", "POST http://notes.example.com/jot", '"text": "发第一条"', "关掉不算答复"]) {
    assert.ok(says.includes(t), `弹出来的没有写：${t}\n${says}`);
  }
  // 盖住整页，应用的东西点不到；样子不跟着应用
  const covers = () => page.evaluate(() => {
    const d = document.querySelector("dialog.asking");
    const at = [[.5, .02], [.02, .5], [.98, .5], [.5, .5], [.5, .98], [.2, .2], [.8, .8]];
    return at.every(([x, y]) => d.contains(document.elementFromPoint(innerWidth * x, innerHeight * y))) && d.matches(":modal");
  });
  assert.ok(await covers(), "弹出来的要在最上面");
  const paint = (sel) => page.$eval(sel, (e) => { const s = getComputedStyle(e); return ["--surface", "--ink", "--primary", "--accent"].map((k) => s.getPropertyValue(k)); });
  assert.deepEqual(await paint("dialog.asking"), await paint(":root"), "颜色是系统的");
  await shot("原处批准", { only: ["", "-深色", "-手机"] });

  // 还在连着点，正好点在“批准”上：一下都不算，停下来才放开
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  const [x, y] = await middle("dialog.asking .approve");
  for (let i = 0; i < 12; i++) {
    await page.mouse.click(x, y);
    await sleep(250);
  }
  assert.ok(await panel() && await locked(), "一直点就一直不放开");
  // 停在外面、按着回车也一样，不会批准，也不会关掉
  await page.mouse.click(5, 400);
  for (let i = 0; i < 5; i++) {
    await page.keyboard.press("Enter");
    await sleep(100);
  }
  assert.ok(await panel(), "连点时点到外面不算关掉");
  assert.deepEqual([await sent(), (await waiting()).length], [[], 1], "没有误批准，也没有误拒绝");
  await ready();

  // 关掉：还等着，没有发，也没有拒绝；自己不再弹，能再打开
  await page.click('dialog.asking button[aria-label="先不决定"]');
  await closed();
  await sleep(2500);
  assert.equal(await panel(), null, "关掉的不自己再弹");
  assert.deepEqual([await sent(), (await waiting()).length], [[], 1], "关掉不是答复");
  await see("“发第一条”在等你批准，还没有做");
  await until("数字还在", counted);
  // 离开这一页，“待批准”里也有；回来不自己弹
  await go("#/approvals");
  await see("想往 notes.example.com 提交内容");
  assert.equal(await panel(), null);
  await go("#/open/jotter");
  await sleep(1500);
  assert.equal(await panel(), null, "看过的不再弹");
  await click("看它要做什么");
  await opened();
  await ready();
  await click("批准", "dialog.asking");
  await closed();
  await until("发出去了", async () => (await sent()).length === 1);
  await see("提交了，收不回");
  assert.equal(await page.evaluate(() => location.hash), "#/open/jotter", "还在应用里");
  await shot("原处批准-做完了", { only: ["", "-手机"] });

  // 拒绝的不发
  await click("发第二条", "#main");
  await opened();
  await ready();
  await click("拒绝", "dialog.asking");
  await closed();
  await until("答复了", async () => (await waiting()).length === 0);
  assert.deepEqual(await sent(), ["发第一条"]);

  // 应用自己的面板开着：问的在它上面，它学的样子没有顶上那一条
  await click("wishledger 在问你", "#main");
  await until("应用的面板", () => page.$(".ui-sheet[open]"));
  await click("从面板里发", ".ui-sheet");
  await opened();
  assert.ok(await covers(), "盖住应用的面板");
  assert.equal(await page.$eval(".ui-sheet", (e) => !!e.querySelector(".asking-who")), false);
  await ready();
  await page.keyboard.press("Escape");
  await closed();
  assert.equal((await waiting()).length, 1, "按 Esc 也不是答复");
  await go("#/approvals");
  const mine = `.card:has(#ask-${(await waiting())[0].id}) .reject`;
  await until("可以点了", () => page.$eval(mine, (e) => !e.disabled));
  await page.click(mine);
  await until("答复了", async () => (await waiting()).length === 0);

  // 后台来的：正开着它的界面也不弹，只加数字
  await go("#/open/jotter");
  await page.evaluate(() => { import("/api.js").then((m) => m.run("trigger", { app: "jotter" })).catch(() => {}); });
  await until("在等批准", async () => (await waiting()).length === 1);
  await until("数字加了", counted);
  await sleep(2500);
  assert.equal(await panel(), null, "不是这一下引起的不弹");
  // 它占着应用：再点一下要排队，说清在等什么，仍然不弹那一个
  await click("发第二条", "#main");
  await see("有别的请求等你批准");
  assert.equal(await panel(), null);
  const [p] = await waiting();
  await cli("reject", String(p.id), p.digest);
  await opened();
  assert.ok(await page.$eval("dialog.asking", (e) => e.innerText.includes("发第二条") && !e.innerText.includes("自己发的")), "轮到以后，只弹自己的那个");
  await ready();
  await click("拒绝", "dialog.asking");
  await until("答复了", async () => (await waiting()).length === 0);
  assert.deepEqual(await sent(), ["发第一条"]);
}

/** 应用要一个文件时用户当场选：取消就是没给，只有那一次读得到。 */
async function picking() {
  const box = (name) => `.app-ui input[name=field-${name}]`;
  const give = (field, name, lines, size = 0) => page.$eval(box(field), (e, name, lines, size) => {
    const d = new DataTransfer();
    d.items.add(new File(["一行\n".repeat(lines), new Uint8Array(size)], name));
    e.files = d.files;
    e.dispatchEvent(new Event("change", { bubbles: true }));
  }, name, lines, size);
  const shown = (t) => until(`选的那一栏写着“${t}”`, async () => (await page.$eval(".app-ui .ui-form", (e) => e.innerText)).includes(t));
  const asking = () => page.$("dialog.asking[open]");
  await host.picker();
  await go("#/app/picker");
  await see("你在它的界面里选的那个文件，只有选的那一次");
  await host.enable("picker");
  await go("#/open/picker");
  await page.waitForSelector(box("doc"));
  await shown("只有你选的会交给它，最大 1.0 MB");

  // 真的由浏览器弹出选择框，取消就什么都没给（只有 Chromium 的驱动能替人选）
  const choose = async () => (await Promise.all([page.waitForFileChooser(), page.click(box("doc"))]))[0];
  if (page.waitForFileChooser) await (await choose()).cancel();
  await click("数一数", ".app-ui");
  assert.deepEqual([await page.$eval(box("doc"), (e) => e.validity.valueMissing), await told()], [true, ""], "没有选就交不上去");

  // 太大的当场说，不收；选错了能去掉、能换
  await give("doc", "大的.csv", 0, (1 << 20) + 1);
  await shown("这个文件超过 1.0 MB");
  if (page.waitForFileChooser) {
    await writeFile("/tmp/bill.csv", "一行\n");
    await (await choose()).accept(["/tmp/bill.csv"]);
  } else await give("doc", "bill.csv", 1);
  await shown("bill.csv");
  assert.ok(!(await page.$eval(".app-ui .ui-form", (e) => e.innerText)).includes("这个文件超过"));
  await click("不选哪一份", ".app-ui");
  await until("去掉了", async () => !(await page.$(".app-ui .ui-file.on")));
  await give("doc", "账单.csv", 3);
  await page.type(".app-ui input[name=field-note]", "写到一半");
  await shown("账单.csv");
  await shot("当场选文件", { only: ["", "-深色", "-手机"] });
  await click("数一数", ".app-ui");
  await tells("账单.csv 3 行，以前的 没选，旁边的 denied");
  await see("上次：账单.csv");
  assert.equal(await page.$(".app-ui .ui-file.on"), null, "交上去以后不再留着");
  await click("再读一次", ".app-ui");
  await tells("再读：not_found");

  // 改成每次问我：卡上写的是文件名，不是位置；答应了才读
  await go("#/app/picker");
  await page.waitForSelector('select[name="fs.read:picked:file"]');
  await page.select('select[name="fs.read:picked:file"]', "ask");
  await until("改好了", async () => (await cli("--json", "permissions", "picker")).includes('"ask"'));
  await go("#/open/picker");
  await page.waitForSelector(box("doc"));
  await give("doc", "账单.csv", 4);
  await give("old", "十一月.csv", 5);
  await click("数一数", ".app-ui");
  for (const name of ["账单.csv", "十一月.csv"]) {
    await until(`问能不能读 ${name}`, async () => (await asking()) && (await page.$eval("dialog.asking", (e) => e.innerText)).includes(name));
    const says = await page.$eval("dialog.asking", (e) => e.innerText);
    assert.ok(says.includes("你选的") && !says.includes("picked:"), says);
    if (name === "账单.csv") await shot("当场选文件-每次问我", { only: ["", "-手机"] });
    await until("可以点了", () => page.$eval("dialog.asking .approve", (e) => !e.disabled));
    await click(name === "账单.csv" ? "批准" : "拒绝", "dialog.asking");
    await until("这一张收起来了", async () => !(await asking()) || !(await page.$eval("dialog.asking", (e) => e.innerText)).includes(name));
  }
  await tells("账单.csv 4 行，以前的 denied，旁边的 denied");
}

/** 应用要一张照片：电脑上选图片文件，看得到选的是哪一张。返回这张照片，手机上接着用。 */
async function snapping() {
  const receipt = await page.evaluate(() => {
    const e = Object.assign(document.createElement("canvas"), { width: 300, height: 400 });
    e.getContext("2d").fillRect(40, 60, 200, 30);
    return e.toDataURL("image/jpeg").split(",")[1];
  });
  const box = ".ui-sheet input[name=field-bill]";
  const give = (name, data) => page.$eval(box, (e, name, data) => {
    const d = new DataTransfer();
    d.items.add(new File([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], name, { type: "image/jpeg" }));
    e.files = d.files;
    e.dispatchEvent(new Event("change", { bubbles: true }));
  }, name, data);
  await host.snapper();
  await host.enable("snapper");
  await go("#/open/snapper");
  await click("记一笔", ".app-ui");
  await click("新的一笔", ".app-ui");
  await page.waitForSelector(box);
  assert.equal(await page.$eval(box, (e) => e.accept), "image/*");
  // 名字像照片，其实不是：小图画不出来，换成图标；交上去由核心说
  await give("假的.jpg", btoa("not a picture"));
  await until("没有小图", async () => (await page.$(".ui-sheet .ui-file.on")) && !(await page.$(".ui-sheet .ui-thumb")));
  await give("收据.jpg", receipt);
  await until("看得到是哪一张", () => page.$eval(".ui-sheet .ui-thumb", (e) => e.naturalWidth === 300));
  await type(".ui-sheet input[name=field-shop]", "巷口小馆");
  await shot("要照片", { only: ["", "-深色", "-手机"] });
  await click("记下", ".ui-sheet");
  await tells("巷口小馆，收据.jpg，300 × 400");
  return Buffer.from(receipt, "base64");
}

/** 手机上：拍、选都由外壳做，没有拍成也说得清；开着相机时界面被收回过，回来接着填。 */
async function snappingOnPhone(receipt) {
  const asked = [];
  let next = {};
  const { p, shell } = await phoneShell("#/open/snapper", { photo: (args) => { asked.push(args); return next; } });
  const press = (sel) => p.$eval(sel, (e) => e.click());
  const named = (name) => `.ui-sheet button[aria-label="${name}"]`;
  const says = (p, t, sel = ".app-ui") => until(`写着“${t}”`, () => p.$eval(sel, (e, t) => e.innerText.includes(t), t));
  const thumb = (p) => until("看得到是哪一张", () => p.$eval(".ui-sheet .ui-thumb", (e) => e.naturalWidth === 300));
  const told = (p, t) => until(`结果里有“${t}”`, () => p.$eval(".ui-result", (e, t) => e.innerText.includes(t), t));
  await p.$$eval(".app-ui [role=tab], .app-ui .ui-tabs button", (all) => all.find((e) => e.textContent.includes("记一笔")).click());
  await press(".app-ui [aria-haspopup=dialog]");
  await p.waitForSelector(named("收据：拍照"));
  assert.equal(await p.$(".ui-sheet input[type=file]"), null);
  await p.type(".ui-sheet input[name=field-shop]", "巷口小馆");
  await press(".ui-sheet button[type=submit]");
  await says(p, "还没有照片，先拍一张，或选一张");
  assert.equal(await p.evaluate(() => document.activeElement.getAttribute("aria-label")), "收据：拍照");
  // 没拍就回来：和没点过一样
  await press(named("收据：拍照"));
  await until("请外壳拍", () => asked.length === 1);
  assert.equal(asked[0].from, "camera");
  assert.deepEqual(JSON.parse(asked[0].place), { app: "snapper", form: { name: "add" }, field: "bill", values: { shop: "巷口小馆" } });
  next = { error: "这台手机上没有能拍照的 app" };
  await until("能再点了", async () => { await press(named("收据：拍照")); return asked.length > 1; });
  await says(p, "这台手机上没有能拍照的 app");
  const taken = async (id, from) => {
    next = { id, name: `IMG_${id}.jpg` };
    shell.held.set(id, receipt);
    await press(named(`收据：${from}`));
    await thumb(p);
    assert.equal(shell.held.size, 0);
  };
  await taken("1", "拍照");
  await says(p, "IMG_1.jpg");
  await sleep(300);
  await p.screenshot({ path: "/box/shots/手机上拍照.png" });
  await press(named("不选收据"));
  await until("又是两个按钮", () => p.$(named("收据：选照片")));
  await taken("2", "选照片");
  assert.equal(asked.at(-1).from, "album");
  await press(".ui-sheet button[type=submit]");
  await told(p, "巷口小馆，IMG_2.jpg，300 × 400");
  await p.close();

  // 开着相机时界面被收回过：新开的页面从首页起，回到那张表单，外面的两层都打开；没有拍成的话，填过的字也在
  const { place } = asked.at(-1);
  const again = async (got) => {
    const back = await phoneShell("", { "photo-back": { place, ...got }, held: new Map([["3", receipt]]) });
    await until("回到那张表单", () => back.p.$eval(".ui-sheet[open] input[name=field-shop]", (e) => e.value === "巷口小馆"));
    assert.equal(await back.p.evaluate(() => location.hash), "#/open/snapper");
    return back.p;
  };
  const none = await again({ error: "相机没有交回照片，请再拍一次" });
  await says(none, "相机没有交回照片，请再拍一次");
  await none.close();
  const back = await again({ id: "3", name: "IMG_3.jpg" });
  await thumb(back);
  await back.$eval(".ui-sheet button[type=submit]", (e) => e.click());
  await told(back, "巷口小馆，IMG_3.jpg，300 × 400");
  await back.close();

  // 回来时核心还没有起来，页面打不开：起来以后自己打开，照片也在
  const early = await phoneShell("#/open/snapper", { down: true, "photo-back": { place, id: "4", name: "IMG_4.jpg" }, held: new Map([["4", receipt]]) });
  await says(early.p, "这一页没有打开", "#main");
  early.shell.down = false;
  await thumb(early.p);
  await early.p.close();
}

/** 手机上从别的 app 分享进来：填进收它的表单；用户没交以前，应用没有运行过，也不知道有过。 */
async function sharingIn(receipt) {
  const runs = (app) => page.evaluate(async (app) => (await (await import("/api.js")).run("timeline", { app, limit: 50, attention_first: false })).length, app);
  const opened = async (shared, at = "", more = {}) => (await phoneShell(at, { received: { shared }, ...more })).p;
  const value = (p, name) => p.$eval(`.app-ui [name=field-${name}], .ui-sheet[open] [name=field-${name}]`, (e) => e.value);
  const has = (p, t, sel = "body") => until(`写着“${t}”`, () => p.$eval(sel, (e, t) => e.innerText.includes(t), t));
  const at = (p) => p.evaluate(() => location.hash);
  const submit = (p) => p.$eval(".ui-sheet[open] button[type=submit]", (e) => e.click());
  const share = ({ p, shell }, shared) => p.evaluate((x) => window.shellSays(x), (shell.received = { shared }, { received: true }));
  // 弹出来的面板盖住了整页，问的话要在它上面，真的点得到
  const answer = ({ p }, name) => until(`点得到“${name}”`, () => p.evaluate((name) => {
    const b = [...[...document.querySelectorAll("dialog[open]")].at(-1).querySelectorAll("button")].find((e) => e.textContent === name);
    const r = b?.getBoundingClientRect();
    if (!b || !b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))) return false;
    b.click();
    return true;
  }, name));
  const RECIPE = { title: "", text: "【十分钟<b>番茄\u202e牛腩】\u0007 https://example.com/r?a=1&b=2 点链接\n直接看\n" };

  // 没有收文字的应用：说清楚，替用户写好一句去许愿
  const none = await opened(RECIPE);
  assert.equal(await at(none), "#/give");
  await has(none, "还没有应用收得下");
  await none.screenshot({ path: "/box/shots/分享进来-没有应用收.png" });
  await none.$eval("#main .button.primary", (e) => e.click());
  await until("到了许愿页，写好了一句", () => none.$eval("#main textarea", (e) => e.value.startsWith("做一个收藏夹")));
  await none.close();

  // 只有一个收图片的：直接到它那里，外面的两层都打开
  const before = await runs("snapper");
  const image = await opened({ id: "9", name: "IMG_9.jpg", title: "", text: "" }, "", { held: new Map([["9", receipt]]) });
  assert.equal(await at(image), "#/open/snapper");
  await until("看得到是哪一张", () => image.$eval(".ui-sheet[open] .ui-thumb", (e) => e.naturalWidth === 300));
  await has(image, "分享来的替你填好了");
  await sleep(300);
  await image.screenshot({ path: "/box/shots/分享进来-图片.png" });
  assert.equal(await runs("snapper"), before, "还没有交，应用不该运行过");
  await submit(image);
  await has(image, "，IMG_9.jpg，300 × 400", ".ui-result");
  assert.equal(await runs("snapper"), before + 1);
  await image.close();

  // 网址、标题、其余的字各归各的，看不见的控制字符去掉
  await host.keeper();
  await host.enable("keeper");
  const enabled = await runs("keeper");
  const link = await opened(RECIPE);
  assert.equal(await at(link), "#/open/keeper");
  await until("填好了", async () => await value(link, "url") === "https://example.com/r?a=1&b=2");
  assert.equal(await value(link, "title"), "十分钟<b>番茄牛腩");
  assert.equal(await value(link, "note"), "点链接\n直接看");
  assert.equal(await runs("keeper"), enabled);
  await sleep(300);
  await link.screenshot({ path: "/box/shots/分享进来-网址.png" });
  await submit(link);
  await has(link, "十分钟<b>番茄牛腩｜https://example.com/r?a=1&b=2｜点链接", ".ui-result");
  await link.close();

  // 正填着它自己的那张表单时又分享来：答应了就换成新的
  const same = await phoneShell("#/open/keeper");
  await same.p.$eval(".app-ui [aria-haspopup=dialog]", (e) => e.click());
  await same.p.waitForSelector(".ui-sheet[open] input[name=field-title]");
  await same.p.type(".ui-sheet[open] input[name=field-title]", "写到一半");
  await share(same, { title: "新的", text: "https://example.com/new" });
  await answer(same, "看一看");
  await until("换成了新的", async () => await value(same.p, "url").catch(() => "") === "https://example.com/new");
  assert.equal(await value(same.p, "title"), "新的");
  await same.p.close();

  // 好几个都收得下：先选；收不下这一种的不在里面。太长的截掉，说一声
  await host.sample("todo");
  const long = await opened({ title: "读书摘抄", text: `${"字".repeat(19_990)}\n最后一行👨‍👩‍👧结尾${"字".repeat(50)}` });
  assert.equal(await at(long), "#/give");
  await has(long, "只会放进前 2 万个字");
  assert.deepEqual(await long.$$eval("#main .rows strong", (all) => all.map((e) => e.textContent).sort()), ["待办", "收藏夹<b>"].sort());
  await long.screenshot({ path: "/box/shots/分享进来-选应用.png" });
  await long.$$eval("#main .rows a", (all) => all.find((e) => e.textContent.includes("收藏夹")).click());
  await until("放进了备注", async () => (await value(long, "note").catch(() => "")).length > 19_000);
  assert.equal(await value(long, "title"), "读书摘抄");
  await has(long, "文字太长，只放了前 2 万个字");
  await long.close();

  // 开着的时候又分享来：正在填别的先问；只有一行的栏里不换行
  const open = await phoneShell("#/open/keeper");
  const { p, shell } = open;
  await p.$eval(".app-ui [aria-haspopup=dialog]", (e) => e.click());
  await p.waitForSelector(".ui-sheet[open] input[name=field-title]");
  await p.type(".ui-sheet[open] input[name=field-title]", "写到一半");

  await share(open, { title: "", text: "别的" });
  await has(p, "收到了别的 app 分享来的内容");
  await has(p, "正在填的还没有提交");
  await p.screenshot({ path: "/box/shots/分享进来-正在填别的.png" });
  await answer(open, "取消");
  assert.equal(await value(p, "title"), "写到一半");
  // 刚点了取消、页面还没听到它关上，又来一个：照样问，不能当成也取消了
  const asks = (name) => until(`问要不要看 ${name}`, () => p.evaluate((name) => [...document.querySelectorAll("dialog[open]")].at(-1).innerText.includes(name), name));
  const came = (name, cancel) => p.evaluate((name, cancel) => {
    if (cancel) [...[...document.querySelectorAll("dialog[open]")].at(-1).querySelectorAll("button")].find((e) => e.textContent === "取消").click();
    window.dispatchEvent(new CustomEvent("wishledger-file", { cancelable: true, detail: { name, text: "{}" } }));
  }, name, cancel);
  await sleep(500);
  await came("先来的.json", false);
  await asks("先来的.json");
  await sleep(500);
  await came("后来的.json", true);
  await asks("后来的.json");
  await answer(open, "取消");
  // 问的时候又来一个：只问一次，看最后来的
  await share(open, { title: "", text: "旧的" });
  await has(p, "正在填的还没有提交");
  await share(open, { title: "", text: "买牛奶\n和鸡蛋" });
  await until("交出去了", () => shell.received === undefined);
  await answer(open, "看一看");
  await until("去选应用", async () => await at(p) === "#/give");
  assert.equal(await p.$("dialog[open]"), null);
  await p.waitForSelector("#main .rows a");
  await p.$$eval("#main .rows a", (all) => all.find((e) => e.textContent.includes("待办")).click());
  await until("填进待办", async () => await value(p, "title").catch(() => "") === "买牛奶 和鸡蛋");
  // 没有收到的也说清楚
  await share(open, { error: "这张图片超过 20 MB，太大了" });
  await until("说没有收到", async () => await at(p) === "#/give" || p.$("#incoming"));
  await p.$eval("#incoming button", (e) => e.click()).catch(() => {});
  await has(p, "这张图片超过 20 MB，太大了");
  await p.close();
}

/** 清单里写了 optional 的：点到才问，和要发的内容在一张卡上；自己运行时得不到，也不来问。 */
async function optional() {
  const sent = async () => (await host.site_got()).filter((x) => x.path === "/export").map((x) => JSON.parse(x.body).text);
  const waiting = async () => JSON.parse(await cli("--json", "approvals")).data.filter((p) => p.app === "exporter");
  const card = () => page.$("dialog.asking[open]");
  const closed = () => until("收起来了", async () => !(await card()));
  const says = () => page.$eval("dialog.asking", (e) => e.innerText);
  const choice = () => page.$eval('select[name="optional export"]', (e) => e.selectedOptions[0].textContent);
  const press = async (label) => {
    await open();
    await click(label, "#main");
    await until("弹出来问", card);
    await until("可以点了", () => page.$eval("dialog.asking .reject", (e) => !e.disabled));
  };
  const open = async () => { if (!page.url().endsWith("#/open/exporter")) await go("#/open/exporter"); await page.waitForSelector("#main .ui-row, #main button"); };

  await host.exporter();
  await host.enable("exporter");
  assert.deepEqual(await sent(), [], "启用时没有给，计划里也没有做");
  await go("#/app/exporter");
  await see("用到时才要的");
  await see("抄到笔记网站");
  assert.equal(await choice(), "用到时问我");
  assert.equal(await page.$('.permission select[name="net.send:notes.example.com"]'), null, "不和启用就有的混在一起");

  // 自己运行：不弹、不等，记一条
  await cli("trigger", "exporter");
  assert.deepEqual([await waiting(), await sent()], [[], []]);
  await go("#/apps");
  await go("#/app/exporter");
  await see("它自己运行时要用，没有得到");

  // 只这一次：权限和内容在一张卡上，发一份
  await press("抄第一条");
  const first = await says();
  for (const t of ["读书笔记", "要先给它权限，用于“抄到笔记网站”", "往网站提交内容：notes.example.com", "只这一次", "给它，以后也能用", "发出去收不回", '"text": "抄第一条"', "这次先不做"]) {
    assert.ok(first.includes(t), `卡上没有写：${t}\n${first}`);
  }
  assert.ok(!first.includes("以后都允许"), "给它和以后都允许是两回事");
  await shot("用到时要权限", { only: ["", "-深色", "-手机"] });
  await click("批准", "dialog.asking");
  await closed();
  await until("发了一份", async () => (await sent()).length === 1);

  // 给它：这次照样只有一张卡；下次还会给看内容，但不再要权限
  await press("抄第二条");
  await page.click('dialog.asking input[value="give"]');
  assert.ok((await says()).includes("往网站提交的内容仍然每次先给你看"));
  await page.$eval("dialog.asking .decide", (e) => e.scrollIntoView({ block: "end" }));
  await shot("用到时要权限-给它", { only: ["-手机"] });
  await until("可以点了", () => page.$eval("dialog.asking .approve", (e) => !e.disabled));
  await click("批准，给它权限", "dialog.asking");
  await closed();
  await until("又发了一份", async () => (await sent()).length === 2);
  await press("抄第一条");
  assert.ok(!(await says()).includes("要先给它权限"), "权限给过了");
  assert.ok((await says()).includes('"text": "抄第一条"'), "内容还是要看");
  await click("拒绝", "dialog.asking");
  await closed();
  await cli("trigger", "exporter");
  assert.deepEqual([(await waiting()).length, (await sent()).length], [0, 2], "给了它，自己运行时仍然不行");

  // 收回，再用时又问；这次不给，以后点了也不弹，原处说清楚
  await go("#/app/exporter");
  await until("写着已经给了", async () => (await choice()) === "已经给了");
  await page.select('select[name="optional export"]', "ask");
  await until("收回了", async () => (await choice()) === "用到时问我" && !(await page.$('select[name="optional export"] option[value=given]')));
  await press("抄第一条");
  assert.ok((await says()).includes("要先给它权限"));
  await click("不给", "dialog.asking");
  await closed();
  await see("你没有给它这个权限");
  await shot("用到时要权限-不给", { only: ["", "-手机"] });
  // 先收起这一句：下面等到的要是新的一句，不然点它时正好被换掉
  await click("知道了", "#main");
  await click("抄第二条", "#main");
  await see("改主意了");
  assert.equal(await card(), null, "不给以后不再弹");
  assert.equal((await sent()).length, 2);
  await click("打开它的权限", "#main");
  await until("写着不给", async () => (await choice().catch(() => "")) === "不给");
}

/** 要的权限还缺设置：在卡上填，看过再一起存；“这次先不做”就什么都不留（填到一半过期的见 expiry）。开关打开后自己运行也有，收回一起关。 */
async function filling() {
  const KEY = "not-a-real-key-e2e-fill";
  const sent = async () => (await host.site_got()).filter((x) => x.path === "/fill").map((x) => JSON.parse(x.body));
  const app = async () => JSON.parse(await cli("--json", "apps")).data.find((a) => a.app === "filler");
  const card = () => page.$("dialog.asking[open]");
  const closed = () => until("收起来了", async () => !(await card()));
  const says = () => page.$eval("dialog.asking", (e) => e.innerText);
  const armed = () => until("可以点了", () => page.$eval("dialog.asking .approve", (e) => !e.disabled));
  const press = async () => {
    if (!page.url().endsWith("#/open/filler")) await go("#/open/filler");
    await page.waitForSelector("#main button");
    await click("记一条", "#main");
    await until("弹出来问", card);
    await armed();
  };
  const put = async () => {
    await page.type('dialog.asking input[name="book"]', "小本子");
    await page.type("dialog.asking input[type=password]", KEY);
    await click("填好了，看它要什么", "dialog.asking");
    await until("写着要给什么", async () => (await says()).includes("要给它的权限"));
    await armed();
  };

  await host.filler();
  await host.enable("filler");
  // 没填齐的留在原处
  await press();
  assert.ok((await says()).includes("要先填好设置，才能用“记到网站”"), await says());
  await page.type('dialog.asking input[name="book"]', "大");
  await click("填好了，看它要什么", "dialog.asking");
  await until("说还差什么", async () => (await says()).includes("还没有填：网站的密钥"));
  await armed();
  await page.$eval('dialog.asking input[name="book"]', (e) => { e.value = ""; });
  await put();
  const seen = await says();
  for (const t of ["小本子", "刚才粘贴的", "往网站提交内容：notes.example.com", "用密钥：", "存好以后再点一次"]) assert.ok(seen.includes(t), `没有写：${t}\n${seen}`);
  assert.match(seen.replace(/\s+/g, " "), /用密钥：网站的密钥（notes-example-com），只能发给 notes\.example\.com/, "名称只写一遍");
  assert.ok(!seen.includes(KEY) && !(await cli("--json", "approvals")).includes(KEY));
  await shot("在卡上填设置", { only: ["", "-深色", "-手机"] });
  // 这次先不做：什么都没有留下
  await click("这次先不做，下次再问我", "dialog.asking");
  await closed();
  assert.deepEqual((await app()).active.settings, {});
  assert.ok(!(await cli("--json", "secrets")).includes("notes.example.com"));

  await press();
  await put();
  await click("改填的", "dialog.asking");
  await armed();
  assert.equal(await page.$eval('dialog.asking input[name="book"]', (e) => e.value), "小本子", "填过的还在");
  await click("填好了，看它要什么", "dialog.asking");
  await until("又写着要给什么", async () => (await says()).includes("要给它的权限"));
  await armed();
  await click("存好并给它", "dialog.asking");
  await closed();
  await see("这一次没有做");
  assert.equal((await app()).active.settings.book, "小本子");
  assert.deepEqual(await sent(), []);
  await press();
  assert.ok((await says()).includes('"text": "点的"') && !(await says()).includes("要先给它权限"));
  await click("批准", "dialog.asking");
  await closed();
  await until("发了", async () => (await sent()).length === 1);
  assert.deepEqual((await sent())[0], { book: "小本子", text: "点的" });

  // 打开开关：和改设置一样要确认；确认前自己运行仍然没有
  const choice = () => page.$eval('select[name="optional post"]', (e) => e.selectedOptions[0].textContent);
  await go("#/app/filler");
  await see("打开以后，它自己运行时也有");
  await page.$eval('input[name="auto"]', (e) => { e.closest("details").open = true; });
  await page.click('input[name="auto"]');
  await click("保存设置", "#main");
  await see("和正在用的版本比，变大了的");
  await until("新旧并排", () => page.$(".then-now"));
  await shot("打开开关要确认", { only: ["", "-手机"] });
  assert.ok(!(await app()).active.settings.auto);
  await host.enable("filler");
  await go("#/apps");
  await go("#/app/filler");
  await until("写着打开着", async () => (await choice()) === "开关打开着");
  assert.ok((await app()).next_run);
  // 收回：开关一起关，定时也停
  await page.select('select[name="optional post"]', "ask");
  await until("收回了", async () => (await choice()) === "用到时问我" && !(await page.$('select[name="optional post"] option[value=on]')));
  assert.ok(!(await app()).active.settings.auto && !(await app()).next_run);
}

/** 往网站提交内容；网站是假的，收到什么由 run.py 记着。 */
async function sending() {
  const got = () => host.site_got();
  // 答复以后才发出去，机器忙时会晚一会儿
  const count = async (n, why = "收到几条") => {
    for (let i = 0; i < 50 && (await got()).length < n; i++) await sleep(100);
    assert.equal((await got()).length, n, why);
  };
  const pending = async () => JSON.parse(await cli("--json", "approvals")).data.filter((p) => p.app === "poster");
  // “运行一次”做完了才有回答，那时会带人去动态：等它到了再往下走
  let ran;
  const over = async () => {
    await ran;
    // 还停在应用页的，等它带走；机器忙时会晚一会儿
    await until("去了动态", () => page.evaluate(() => location.hash !== "#/app/poster"));
    await sleep(200);
  };
  const start = async () => {
    await go("#/app/poster");
    ran = page.waitForResponse((r) => r.request().postData()?.includes('"trigger"'), { timeout: 60000 });
    await click("运行一次");
  };
  const ask = async () => {
    await start();
    const [p] = await until("在等批准", async () => { const l = await pending(); return l.length === 1 && l; });
    await go("#/approvals");
    // 按编号找：刚切过来时，页面上可能还有上一个，马上就变成不用答复
    return (await page.waitForSelector(`.card:not(.over):has(#ask-${p.id})`));
  };
  const answer = async (card, how) => {
    await until("可以点了", () => card.$eval(".approve", (e) => !e.disabled));
    await (await card.$(how)).click();
    await until("答复了", () => card.evaluate((e, t) => e.innerText.includes(t), how === ".approve" ? "你批准了" : "你拒绝了"));
    await over();
  };

  await host.poster();
  await go("#/app/poster");
  await see("往网站提交内容");
  await shot("提交-权限", { only: ["", "-手机"] });
  await click("同意这些权限");
  await click("开始预演");
  await see("它打算做 2 件事");
  await see('"note" = "1\\nb = 2"');
  await count(0, "预演不能发");
  await shot("提交-计划", { only: ["", "-手机"] });
  await click("执行这 2 项并启用");
  await see("应用已启用");
  await count(1, "确认计划才发");
  assert.deepEqual([(await got())[0].host, (await got())[0].path], ["notes.example.com", "/add"]);

  // 300 行：不用点开就看得到全文；拒绝的不发
  let card = await ask();
  await count(1, "还没有批准");
  const lines = () => card.$$eval(".verbatim li", (e) => e.length);
  await shot("提交-待批准", { only: ["", "-手机"] });
  // 方法和网址、两个请求头、空行，然后是正文
  await until("看到全文", async () => await lines() === 304);
  assert.ok(await card.evaluate((e) => e.innerText.includes("第 300 行") && e.innerText.includes("POST http://notes.example.com/add")));
  await answer(card, ".reject");
  await count(1, "拒绝的不能发");
  card = await ask();
  await answer(card, ".approve");
  await count(2, "批准的发一次");
  assert.equal((await got())[1].body, Array.from({ length: 300 }, (_, i) => `第 ${i + 1} 行`).join("\n"));

  // 这次运行里都允许：先说清楚，再点一次才算；下次运行又问
  const choose = async (card, way) => {
    await (await card.$(`input[value="${way}"]`)).click();
    await until("说清楚", () => card.$eval(".how-long .risk", (e) => e.innerText.includes("不会先给你看，发出去的收不回")));
  };
  card = await ask();
  // 表单逐项列出来，几行的只给开头；原始的在下面
  assert.deepEqual(await card.$$eval(".send-items li", (e) => e.map((x) => x.innerText)),
    ["note：1… （只是开头，共 2 行、7 字，全文在下面）", "title：第 3 条"]);
  assert.ok(await card.evaluate((e) => e.innerText.includes('"note" = "1\\nb = 2"') && e.innerText.includes("不带密钥")));
  assert.equal(await card.$eval("input[value=once]", (e) => e.checked), true, "默认只这一次");
  await choose(card, "run");
  await count(2, "只是选了还不能发");
  await shot("提交-这次运行", { only: ["", "-手机"] });
  await answer(card, ".approve");
  await count(3);

  // 以后都允许，一天 1 次；和权限开关是同一个设置
  const sel = 'select[name="net.send:notes.example.com"]';
  const picked = () => page.$eval(sel, (e) => e.value);
  const setting = async (want) => {
    await go("#/app/poster");
    await page.waitForSelector(sel);
    assert.equal(await picked(), want);
  };
  card = await ask();
  await choose(card, "always");
  const times = await card.$("input[name=per-day]");
  assert.equal(await times.evaluate((e) => e.value), "20");
  await times.evaluate((e) => { e.value = ""; });
  await times.type("2");
  await shot("提交-以后都允许", { only: ["", "-手机"] });
  await answer(card, ".approve");
  await count(4);
  await setting("allow");
  await see("24 小时内最多自动提交 2 次，到了就先问你；已经 0 次");
  await shot("提交-允许了", { only: ["", "-手机"] });
  for (const n of [5, 6]) {
    await start();
    await until("不问就发了", async () => (await got()).length === n);
    await over();
  }
  // 到了次数：先问，不是失败
  card = await ask();
  await count(6, "到了上限要先问");
  assert.ok(await card.evaluate((e) => e.innerText.includes("24 小时内已经自动提交 2 次，到了你定的上限，所以又问你。想改的话，选“以后都允许”。")), "不用点开细节");
  await shot("提交-满次数又问", { only: ["", "-手机"] });
  await answer(card, ".reject");

  // 改回来马上又要问；在权限里改成“允许”先说清后果，取消的不算
  await go("#/rules");
  await click("改回每次问我");
  await until("改回来了", async () => !(await find("改回每次问我")));
  await setting("ask");
  await page.select(sel, "allow");
  await until("说清后果", () => page.$eval("dialog[open]", (e) => e.innerText.includes("不会先给你看，发出去的收不回")));
  await shot("提交-改成允许", { only: ["", "-手机"] });
  await click("取消", "dialog");
  await until("没有改", async () => await picked() === "ask");
  card = await ask();
  await answer(card, ".reject");
  await count(6, "取消了就还要问");
  await setting("ask");
  // 提交了又存了数据的：写明只能撤哪一样
  await see("只能撤销保存的数据，提交的内容收不回");
  await shot("提交-最近做了什么", { only: ["", "-手机"] });
  await page.select(sel, "allow");
  await click("改成“允许”", "dialog");
  await see("最多自动提交 20 次");
  await click("改次数、期限");
  await page.click("dialog input[name=no-limit]");
  await until("说清不限会怎样", () => page.$eval("dialog[open]", (e) => /都不会再问你.*1000 次会通知你.*自动同意/s.test(e.innerText)));
  await shot("提交-不限次数", { only: ["", "-手机"] });
  await click("保存", "dialog");
  await see("自动提交不限次数");
  await start();
  await until("不问就发了", async () => (await got()).length === 7);
  await over();

  // 不知道有没有成功：不自己重发；选了“允许”，再来也先问
  await host.site_broken(true);
  await start();
  await until("收到了但没有回复", async () => (await got()).length === 8);
  await over();
  await go("#/timeline?app=poster");
  await see("结果未知");
  await shot("提交-结果未知", { only: ["", "-手机"] });
  await count(8, "不能自己重发");
  await host.site_broken(false);
  card = await ask();
  assert.ok(await card.evaluate((e) => e.innerText.includes("再提交可能会重复")));
  assert.equal(await card.$(".how-long"), null, "只能批准这一次");
  await count(8, "答复之前不能发");
  await shot("提交-再问", { only: ["", "-手机"] });
  await answer(card, ".approve");
  await count(9);
  const all = await got();
  assert.equal(all[8].once, all[7].once, "同一件事的编号不变");
  assert.equal(new Set(all.map((x) => x.once)).size, 8);

  // 撤销前说清楚，撤销后也说
  await go("#/timeline?app=poster");
  await (await page.waitForSelector(".timeline .entry-undo:not([hidden]) button")).click();
  await until("说清收不回的", () => page.$eval("dialog[open]", (e) => e.innerText.includes("提交的内容收不回，撤销后还在") && e.innerText.includes("notes.example.com")));
  await shot("提交-撤销确认", { only: ["", "-手机"] });
  await click("撤销", "dialog");
  await until("撤销了，还说收不回的", () => page.$eval("dialog[open]", (e) => /撤销了 1 项.*提交的内容收不回/s.test(e.innerText)));
  await click("知道了", "dialog");
  // 应用记着的数退回去了，又请求同一条：以前成功过，不再发，也不用问
  await start();
  await over();
  await see("以前提交过一样的，不再提交");
  await count(9, "撤销以后也不会重发");

  // 在“自动同意”里看得到，改回来马上又要问
  await go("#/auto");
  await see("往 notes.example.com 提交内容");
  await see("自动提交不限次数");
  await shot("自动同意-提交", { only: ["", "-手机"] });
  await page.click('button[aria-label="改回每次问我：net.send:notes.example.com"]');
  await unseen("往 notes.example.com 提交内容");
  card = await ask();
  await answer(card, ".reject");
  await count(9, "改回来以后没有同意就不能发");
}

/** 整个网址都是密钥：填进去就看不到，启用前选自动提交，换了网址又问。 */
async function webhooks() {
  const got = async () => (await host.site_got()).filter((x) => x.host === "hooks.example.com");
  const to = (token) => `https://hooks.example.com/api/webhooks/90817263545/${token}`;
  const hidden = async (where) => {
    const text = await page.evaluate(() => document.documentElement.outerHTML);
    assert.ok(!/90817263|Zq7tokEN|Another9/.test(text), `${where}里看得到网址`);
  };
  const run = async (n, why) => {
    await go("#/app/webhook");
    await click("运行一次");
    await until(why, async () => (await got()).length === n);
    await until("去了动态", () => page.evaluate(() => location.hash !== "#/app/webhook"));
  };
  await host.webhook();
  await go("#/app/webhook");
  await see("粘贴完整的网址");
  // 贴错了网站：说清楚，不说出贴了什么
  await page.type('input[aria-label="粘贴频道的网址"]', "https://other.example.com/api/webhooks/90817263545/Zq7tokENx9");
  await click("保存，下一步");
  await see("不是 hooks.example.com 的");
  await page.$eval('input[aria-label="粘贴频道的网址"]', (e) => { e.value = ""; });
  await page.type('input[aria-label="粘贴频道的网址"]', to("Zq7tokENx9KfwQm2"));
  await click("保存，下一步");
  await see("它自己运行时，要提交的内容先问你吗？");
  await hidden("权限页");
  const pick = (v) => `.sending input[value=${v}]`;
  assert.ok(await page.$eval(pick("ask"), (e) => e.checked), "默认每次问");
  await shot("网址是密钥-先问还是自动", { only: ["", "-手机"] });
  await page.click(pick("allow"));
  await see("以后的内容不会先给你看，发出去收不回。");
  await see("就这一个地址，而且只能提交下面这样的，别的一律拒绝。");
  await see("每次变的：“消息”（最多 50 字）");
  await see("一次运行最多 1 次。");
  const times = await page.waitForSelector(".sending input[name=per-day]");
  await times.evaluate((e) => { e.value = ""; });
  await times.type("1");
  await shot("网址是密钥-自动", { only: ["", "-手机"] });
  // 还没启用，规则里没有它
  assert.ok(!JSON.parse(await cli("--json", "rules")).data.some((r) => r.app === "webhook"));
  await click("同意这些权限");
  await click("开始预演");
  await see("它打算做");
  await hidden("计划");
  await click("执行这 2 项并启用");
  await see("应用已启用");
  assert.equal((await got())[0].path, "/api/webhooks/90817263545/Zq7tokENx9KfwQm2?wait=true");
  await run(2, "不问就发了");
  await go("#/timeline?app=webhook");
  await see("往网站提交内容");
  await hidden("动态");
  await go("#/auto");
  await click("能提交什么");
  await see("它叫这件事“发一条消息”");
  await hidden("自动同意");

  // 换了网址：又问
  await go("#/resources/secrets");
  await see("整个网址都是密钥");
  await page.click('button[aria-label^="换掉频道的网址"]');
  await page.type("dialog input[name=new_value]", to("Another9TokenValue"));
  await shot("网址是密钥-换掉", { only: ["", "-手机"] });
  const changed = page.waitForResponse((r) => r.request().postData()?.includes('"set_secret"'));
  await click("换掉", "dialog");
  assert.ok((await changed).ok());
  await go("#/app/webhook");
  await until("又是每次问", () => page.$eval('select[name="net.send:@to"]', (e) => e.value === "ask"));
  await go("#/app/webhook");
  await click("运行一次");
  await go("#/approvals");
  // 前面留下的别的请求也在这一页
  const card = await until("这个应用的", async () => {
    for (const c of await page.$$(".card:not(.over)")) if (await c.evaluate((e) => e.innerText.includes("开播提醒"))) return c;
    return null;
  });
  assert.equal((await got()).length, 2, "没批准不能发");
  await hidden("待批准");
  await shot("网址是密钥-待批准", { only: ["", "-手机"] });
  await until("可以点了", () => card.$eval(".approve", (e) => !e.disabled));
  await (await card.$(".approve")).click();
  await until("批准的发到新网址", async () => (await got())[2]?.path === "/api/webhooks/90817263545/Another9TokenValue?wait=true");

  // 在它自己的界面里点：就在原处问，写明发到哪、用哪个密钥，看不到网址
  await go("#/open/webhook");
  await click("告诉大家", "#main");
  const says = await until("弹出来问", () => page.$eval("dialog.asking[open]", (e) => e.innerText).catch(() => null));
  for (const t of ["因为你刚点了“告诉大家”", "开播提醒", "hooks.example.com", "整个网址都是密钥，名字是", "开播了"]) assert.ok(says.includes(t), `弹出来的没有写：${t}\n${says}`);
  // 选“以后都允许”前看得到限定的全文
  const choose = (v) => page.click(`dialog.asking .how-long input[value=${v}]`);
  await choose("always");
  await click("看全文", "dialog.asking");
  const full = await page.$eval("dialog.asking .risk", (e) => e.innerText);
  for (const t of ["发一条消息", "最多 50 字", '"content"']) assert.ok(full.includes(t), `限定里没有写：${t}\n${full}`);
  await hidden("弹出来的");
  await shot("网址是密钥-原处批准-限定", { only: ["", "-手机"] });
  await choose("once");
  await shot("网址是密钥-原处批准", { only: ["", "-手机"] });
  assert.equal((await got()).length, 3, "没批准不能发");
  await until("可以点了", () => page.$eval("dialog.asking .approve", (e) => !e.disabled));
  await page.click("dialog.asking .approve");
  await until("批准的发了", async () => (await got()).length === 4);
  await see("提交了，收不回");
  await onTerms(got);
}

/** 以后都允许，一周，只在操作时直接提交：再点就不问，它自己运行照样先问。接着上面的“开播提醒”。 */
async function onTerms(got) {
  const tap = async () => {
    await go("#/app/webhook");
    await go("#/open/webhook");
    await click("告诉大家", "#main");
  };
  await tap();
  await page.waitForSelector("dialog.asking[open]");
  await page.click("dialog.asking .how-long input[value=always]");
  const form = "dialog.asking .terms";
  assert.deepEqual(await page.$eval(form, (e) => [e.querySelector("select").value, e.querySelector("input[name=only-action]").checked]), ["always", false], "默认一直、都直接提交");
  await page.select(`${form} select[name=lasts]`, "week");
  await page.click(`${form} input[name=only-action]`);
  await until("写明到哪天", () => page.$eval(form, (e) => /到 (\d+年)?\d+月\d+日 \d+:\d+ 为止。到了期限或次数就先问你/.test(e.innerText)));
  await shot("自动提交-期限和什么时候", { only: ["", "-手机"] });
  await until("可以点了", () => page.$eval("dialog.asking .approve", (e) => !e.disabled));
  await page.click("dialog.asking .approve");
  await until("批准的发了", async () => (await got()).length === 5);
  await tap();
  await until("不问就发了", async () => (await got()).length === 6);
  assert.equal(await page.$("dialog.asking[open]"), null, "操作时不再问");

  await go("#/app/webhook");
  await see("为止，之后每次问你");
  await see("只在你操作它时直接提交，它自己运行时先问你");
  await shot("自动提交-权限", { only: ["", "-手机"] });
  await click("运行一次");
  await go("#/approvals");
  const card = await until("它自己运行的又问", async () => {
    for (const c of await page.$$(".card:not(.over)")) if (await c.evaluate((e) => e.innerText.includes("这一次不是，所以问你。想改的话"))) return c;
    return null;
  });
  assert.equal((await got()).length, 6, "没批准不能发");
  // 批准这一次，不拒绝：失败了会占掉首页“要你处理的”一行，后面要看那里
  await until("可以点了", () => card.$eval(".approve", (e) => !e.disabled));
  await (await card.$(".approve")).click();
  await until("批准的这一次发了", async () => (await got()).length === 7);

  // 只改次数，期限不变；改成一直，就没有期限了
  const rule = async () => JSON.parse(await cli("--json", "rules")).data.find((r) => r.app === "webhook");
  const before = await rule();
  assert.ok(before.until > Date.now() + 6 * 86400000 && before.when === "action", JSON.stringify(before));
  await go("#/app/webhook");
  await click("改次数、期限");
  assert.equal(await page.$eval("dialog[open] select[name=lasts]", (e) => e.selectedOptions[0].text), "不变");
  const most = await page.$("dialog[open] input[name=per-day]");
  await most.evaluate((e) => { e.value = ""; });
  await most.type("7");
  await shot("自动提交-改", { only: ["", "-手机"] });
  await click("保存", "dialog");
  await see("24 小时内最多自动提交 7 次");
  assert.deepEqual([(await rule()).until, (await rule()).per_day.most], [before.until, 7]);
  await click("改次数、期限");
  await page.select("dialog[open] select[name=lasts]", "always");
  await click("保存", "dialog");
  await unseen("为止，之后每次问你");
  assert.deepEqual([(await rule()).until, (await rule()).when], [undefined, "action"]);
}

/** 应别的应用的请求提交：批准时选的“以后都允许”只管那个应用请求来的，两边都看得到，能改、能收回，不能提前给。 */
async function onBehalf() {
  // 第一条是启用时照计划发的
  const got = async () => (await host.site_got()).filter((x) => x.path === "/say").slice(1);
  const sent = (n, why) => until(why, async () => (await got()).length === n);
  const rule = async () => JSON.parse(await cli("--json", "rules")).data.find((r) => r.app === "sayer");
  const start = async () => {
    await go("#/app/caller");
    await click("运行一次");
  };
  const silently = async (n, why) => {
    await start();
    await sent(n, why);
    // 做完了会带人去动态，等它到了再往下走
    await until("去了动态", () => page.evaluate(() => location.hash !== "#/app/caller"));
  };
  const ask = async () => {
    await start();
    await go("#/approvals");
    return until("来问了", async () => {
      for (const c of await page.$$(".card:not(.over)")) if (await c.evaluate((e) => e.innerText.includes("代发到网站"))) return c;
      return null;
    });
  };
  const approve = async (card) => {
    await until("可以点了", () => card.$eval(".approve", (e) => !e.disabled));
    await (await card.$(".approve")).click();
    await until("答复了", () => card.evaluate((e) => e.innerText.includes("你批准了")));
  };
  const says = (card, want, why) => until(why, () => card.evaluate((e, want) => want.every((t) => e.innerText.includes(t)), want));
  await host.sayer();

  let card = await ask();
  assert.equal((await got()).length, 0, "没批准不能发");
  await says(card, ["每天一句", "今天也要好好吃饭"], "写着由谁请求、要发什么");
  // 它没有写限定，说不出是不是一样
  await says(card, ["交给它的", "要发出去的以下面的为准，和它交来的不一定一样", "原始请求，要发出去的全部内容"], "交来的和要发的都写着");
  await (await card.$("input[value=always]")).click();
  await says(card, ["请求它提交的内容不会先给你看，发出去的收不回", "它自己要提交的、别的应用请求的，仍然先问你"], "说清楚只管谁请求来的");
  assert.equal(await card.$("input[name=only-action]"), null, "不是在操作它，分不了");
  const times = await card.$("input[name=per-day]");
  await times.evaluate((e) => { e.value = ""; });
  await times.type("1");
  await shot("应请求提交-批准", { only: ["", "-手机"] });
  await approve(card);
  await sent(1, "批准的发了");
  await silently(2, "不问就发了");
  card = await ask();
  await says(card, ["24 小时内已经自动提交 1 次，到了你定的上限，所以又问你。想改的话，选下面最后一项。"], "到了次数又问");
  assert.equal((await got()).length, 2, "没批准不能发");
  await approve(card);
  await sent(3, "批准的这一次发了");

  // 做的应用那边：它自己没有要提交的，没有“允许”可选；次数在这里改
  await go("#/app/sayer");
  await see("“每天一句”请求它时，不问你就提交");
  const choice = await page.$eval('select[name="net.send:notes.example.com"]', (e) => [e.value, ...[...e.options].map((o) => o.value)]);
  assert.deepEqual(choice, ["ask", "ask", "deny"]);
  await click("改次数、期限");
  const most = await page.waitForSelector("dialog[open] input[name=per-day]");
  await most.evaluate((e) => { e.value = ""; });
  await most.type("7");
  await shot("应请求提交-改次数", { only: ["", "-手机"] });
  await click("保存", "dialog");
  await see("24 小时内最多自动提交 7 次");
  await shot("应请求提交-权限", { only: ["", "-手机"] });
  await silently(4, "改大了又不问");
  // 请求方那边、自动同意、规则里也看得到
  await go("#/app/caller");
  await see("应它的请求，“代发到网站”不问你就往 notes.example.com 提交");
  await shot("应请求提交-请求方的权限", { only: ["", "-手机"] });
  await go("#/auto");
  await see("应“每天一句”的请求，往 notes.example.com 提交内容");
  await go("#/rules");
  await see("只管应用 caller 请求的。");

  // 命令行也能改，不能给
  const set = (...more) => ["permissions", "sayer", "--set", "net.send:notes.example.com", ...more, "--for", "caller"];
  assert.ok((await cli("permissions", "sayer")).includes("--for caller/note.say@1"));
  await cli(...set("allow", "--per-day", "3"));
  assert.equal((await rule()).per_day.most, 3);
  await go("#/app/sayer");
  await see("24 小时内最多自动提交 3 次");
  await page.click('button[aria-label="收回：每天一句请求代发到网站"]');
  await unseen("请求它时，不问你就提交");
  assert.equal(await rule(), undefined);
  const again = await host.cli(...set("allow"));
  assert.ok(again.code !== 0 && again.err.includes("没有允许过"), again.err);
  card = await ask();
  assert.equal((await got()).length, 4, "收回以后没有同意就不能发");
  await approve(card);
  await sent(5, "批准的这一次发了");
}

async function homePage() {
  // 等它停稳时页面可能重画，那就点新画的
  const tap = async (sel) => {
    // 各块滑到新的地方时点会落空
    await until("滑完了", () => page.evaluate(() => document.getElementById("main").getAnimations({ subtree: true })
      .every((a) => a.playState !== "running" || a.effect.getTiming().iterations === Infinity)));
    for (let left = 5; ; left--) {
      try { return await (await page.waitForSelector(sel)).click(); } catch (e) { if (!left || !/not attached|detached/.test(e.message)) throw e; }
    }
  };
  const cards = () => page.$$eval(".app-card strong", (all) => all.map((e) => e.innerText));
  // 打几个字，回车打开第一个
  await go("#/apps");
  await type("input[name=ask]", "记账");
  await until("找到了", () => page.$eval("#found", (e) => !e.hidden && e.innerText.includes("记账") && !e.innerText.includes("待办")));
  await page.keyboard.press("Enter");
  await until("打开了", () => page.url().endsWith("#/open/expense"));
  await page.waitForSelector(".app-ui");
  // 现成的、还没装的也找得到：先看介绍，再从那里装；回来还是首页
  await go("#/apps");
  await type("input[name=ask]", "专心");
  await until("找到现成的", () => page.$eval("#found a", (e) => e.innerText.includes("专注") && e.innerText.includes("现成的，还没安装")));
  await page.keyboard.press("Enter");
  await see("它要的权限");
  await page.click("#main a.back");
  await until("回到首页", () => page.url().endsWith("#/apps"));
  await type("input[name=ask]", "专心");
  await click("专注", "#found", false);
  await see("它要的权限");
  await click("安装", ".sample-start");
  await until("装成待启用的", () => page.url().endsWith("#/app/focus"), 60000);
  await see("打开时的样子", 60000);
  await cli("uninstall", "focus", "--yes");
  // 没有这样的应用：带去许愿，不自动发
  await go("#/apps");
  await type("input[name=ask]", "提醒我浇花");
  await page.keyboard.press("Enter");
  await until("带到许愿里", () => page.$eval("textarea[name=wish]", (e) => e.value === "提醒我浇花"));

  await go("#/open/expense");
  await more("固定到首页");
  await until("左边有了", () => page.$("#nav .nav-pinned a[href='#/open/expense']"));
  await go("#/apps");
  await until("排在最前", async () => (await cards())[0] === "记账");
  await click("整理");
  // 先等它画出来，不然等的是画之前的滑动
  await page.waitForSelector("button[aria-label=固定待办]");
  await tap("button[aria-label=固定待办]");
  await page.waitForSelector("button[aria-label=取消固定待办]");
  await tap("button[aria-label='往前移：待办']");
  // 上一下的结果回来时正按着下一个：等松手再重画，这一下不能丢
  const finish = await page.waitForSelector("button[data-done]");
  await page.$eval("button[data-done]", (e) => e.scrollIntoView({ block: "center" }));
  const done = await finish.boundingBox();
  await page.mouse.move(done.x + done.width / 2, done.y + done.height / 2);
  await page.mouse.down();
  await until("移到前面", () => page.$eval("#nav .nav-pinned ul", (e) => e.innerText.trim().split(/\s+/).join() === "待办,记账"));
  await sleep(500);
  await page.mouse.up();
  await until("整理好了", async () => !(await page.$("button[data-done]")));
  await until("按新的顺序", async () => (await cards()).slice(0, 2).join() === "待办,记账");
  // 外观换上、保留以后重新打开还在
  const pick = async (name, value) => {
    await go("#/look");
    // 刚保留过的页面会重画一次，正好碰上就没点到
    await until("试上了", async () => {
      if (await page.$("#look-bar")) return true;
      await tap(`label:has(> input[name=look-${name}][value=${value}])`);
      await sleep(300);
      return page.$("#look-bar");
    });
    await click("用这个", "#look-bar");
    await click("保留", "#look-bar");
    await until("保留了", async () => !(await page.$("#look-bar")));
  };
  const chosen = () => page.evaluate(() => [document.documentElement.dataset.theme, document.documentElement.dataset.effects].join());
  await pick("layout", "icons");
  await go("#/apps");
  await page.waitForSelector(".app-icons a[data-app=todo]");
  await shot("首页-图标", { only: ["", "-手机"] });
  await pick("layout", "cards");
  await pick("mode", "dark");
  await pick("effects", "off");
  await page.reload();
  await until("还是选的", async () => (await chosen()) === "dark,off");
  await go("#/me");
  await see("待批准");
  await shot("我的", { only: ["", "-手机"] });
  await click("数据在哪", "#main", false);
  await see("卸载以后");
  const { dir } = JSON.parse(await cli("--json", "place")).data;
  assert.ok((await text()).includes(dir), "写的是实际的路径");
  assert.equal(await find("打开文件夹"), null, "只有桌面版的窗口里有");
  await click("复制路径");
  await until("复制有反应", () => page.$eval("#notice", (e) => /复制/.test(e.innerText)));
  await shot("数据在哪", { only: ["", "-手机"] });
  await cli("look", "reset");
  await until("改回来", async () => (await chosen()) === "system,soft");
  await go("#/apps");
  await page.waitForSelector(".app-card");
}

/** 手机宽度：换页分前进、返回、同级；返回时回到原处；对话框贴着底边，能往下拖着关掉。 */
async function phoneMoves() {
  step("手机上的换页和弹出");
  const p = await context.newPage();
  await p.setViewport({ width: 390, height: 500, isMobile: true, hasTouch: true });
  await p.goto(`${new URL(page.url()).origin}/#/me`);
  await p.waitForSelector(".page-me a.row");
  await p.evaluate(() => {
    window.went = [];
    new MutationObserver(() => { const g = document.documentElement.dataset.go; if (g) window.went.push(g); })
      .observe(document.documentElement, { attributes: true, attributeFilter: ["data-go"] });
  });
  const went = () => p.evaluate(() => window.went.splice(0).join());
  const at = (what, f) => until(what, () => p.evaluate(f));
  const still = () => at("停下来", () => !document.documentElement.dataset.go);
  await p.evaluate(() => window.scrollTo(0, 150));
  const y = await p.evaluate(() => scrollY);
  assert.ok(y > 50, `“我的”能滚动：${y}`);
  await p.$eval(".page-me a.row[href='#/help']", (e) => e.click());
  await at("到了帮助", () => !!document.querySelector("#main > .page-help"));
  await still();
  assert.deepEqual([await went(), await p.evaluate(() => scrollY)], ["forward", 0]);
  // 左上角的返回是真的退回去：历史不再变长，也回到原来的地方
  const long = await p.evaluate(() => history.length);
  await p.$eval(".up a.back", (e) => e.click());
  await at("回到“我的”", () => !!document.querySelector("#main > .page-me:not([inert])"));
  await still();
  assert.deepEqual([await went(), await p.evaluate(() => scrollY), await p.evaluate(() => history.length)], ["back", y, long]);
  await p.$eval("#nav a[href='#/apps']", (e) => e.click());
  await at("到了首页", () => !!document.querySelector("#main > .page-apps .app-card"));
  await still();
  assert.equal(await went(), "side");
  // 底栏只在四个第一页，下一层的把它盖住；待批准也一样进出
  const bar = () => p.$eval("#nav .nav-main", (e) => getComputedStyle(e).visibility);
  assert.equal(await bar(), "visible");
  await p.evaluate(() => { location.hash = "#/approvals"; });
  await at("到了待批准", () => !!document.querySelector("#main > .page-approvals"));
  await still();
  assert.deepEqual([await went(), await bar()], ["forward", "hidden"]);
  await p.$eval(".up a.back", (e) => e.click());
  await at("从待批准回到“我的”", () => !!document.querySelector("#main > .page-me:not([inert])"));
  await still();
  assert.deepEqual([await went(), await bar()], ["back", "visible"]);
  await p.evaluate(() => { location.hash = "#/help"; });
  await at("又到了帮助", () => !!document.querySelector("#main > .page-help"));
  await still();
  await went();
  await p.emulateMediaFeatures([{ name: "prefers-reduced-motion", value: "reduce" }]);
  await p.evaluate(() => { location.hash = "#/me"; });
  await at("到了“我的”", () => !!document.querySelector("#main > .page-me:not([inert])"));
  assert.equal(await went(), "", "减少动态时不动");
  await p.emulateMediaFeatures([]);

  // 底栏：点、拖到哪格松手就去哪页，键盘照旧
  await at("有水滴", () => document.getElementById("nav").hasAttribute("data-drop"));
  const middle = (name) => p.$eval(`#nav .nav-main a[href='#/${name}']`, (e) => { const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; });
  const [from, over] = [await middle("me"), await middle("wish")];
  await p.touchscreen.touchStart(...from);
  for (let i = 1; i <= 8; i++) {
    await p.touchscreen.touchMove(from[0] + ((over[0] - from[0]) * i) / 8, from[1]);
    await sleep(30);
  }
  await sleep(150);
  assert.equal(await p.evaluate(() => location.hash), "#/me", "没松手不换");
  await p.touchscreen.touchEnd();
  await at("拖到了许愿", () => location.hash === "#/wish" && !!document.querySelector("#main > .page-wish"));
  await still();
  assert.equal(await went(), "side");
  await p.touchscreen.tap(...await middle("timeline"));
  await at("点到了动态", () => location.hash === "#/timeline" && !!document.querySelector("#main > .page-timeline"));
  await still();
  // 水滴从头到尾是圆的：每一帧量它四角空出多少；换页的动画里不能还弯着背景，那样浏览器会把它画成方的
  await p.evaluate(() => {
    // 换页时底栏重画，格子是新的
    const cell = document.querySelector("#nav .nav-main a");
    const wanted = Math.min(1, 2 * parseFloat(getComputedStyle(cell).borderRadius) / cell.offsetHeight) / 2;
    window.frames = { all: 0, turning: 0, moved: 0, bad: [] };
    const drop = () => document.querySelector("#nav .glass-drop");
    const from = drop().getBoundingClientRect().x;
    const start = document.startViewTransition;
    // 动画开始时浏览器先把底栏画下来，那时已经要是平的
    document.startViewTransition = function (...a) {
      if (drop().style.backdropFilter) frames.bad.push("开始换页时还弯着");
      return start.apply(this, a);
    };
    (function look() {
      if (!window.frames) { document.startViewTransition = start; return; }
      const e = drop();
      const points = [...e.style.clipPath.matchAll(/(-?[\d.]+)px (-?[\d.]+)px/g)].map((m) => [+m[1], +m[2]]);
      const [xs, ys] = [0, 1].map((k) => points.map((q) => q[k]));
      const [left, right, top, bottom] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
      const { a: sx, d: sy } = new DOMMatrix(getComputedStyle(e).transform);
      const flat = xs.filter((_, i) => ys[i] < top + .5 / sy || ys[i] > bottom - .5 / sy);
      const corner = Math.min(Math.min(...flat) - left, right - Math.max(...flat)) * sx / ((bottom - top) * sy);
      const go = !!document.documentElement.dataset.go;
      frames.all += 1;
      frames.turning += go;
      frames.moved = Math.max(frames.moved, Math.abs(e.getBoundingClientRect().x - from));
      if (!(corner > wanted * .6)) frames.bad.push(`角只有 ${corner.toFixed(2)}`);
      if (go && e.style.backdropFilter) frames.bad.push("动画里还弯着");
      requestAnimationFrame(look);
    })();
  });
  // 点得快、点得慢都要到点的那格：水滴还在路上、冲过了头都不算
  for (const [name, ms] of [["wish", 0], ["timeline", 60], ["wish", 120], ["timeline", 30]]) {
    await p.touchscreen.touchStart(...await middle(name));
    await sleep(ms);
    await p.touchscreen.touchEnd();
    await until(`按 ${ms} 毫秒，点到了 ${name}`, () => p.evaluate((name) => location.hash === `#/${name}` && !!document.querySelector(`#main > .page-${name}`), name));
    await still();
  }
  const frames = await p.evaluate(() => { const f = window.frames; window.frames = undefined; return f; });
  assert.deepEqual(frames.bad, [], `${frames.all} 帧里都是圆的`);
  assert.ok(frames.turning > 3 && frames.moved > 40, `看到了换页和滑动：${JSON.stringify(frames)}`);
  // 换页的动画还没放完就点下一个：浏览器那时把底栏当作画，不认按在它上面
  await p.evaluate(() => {
    const slow = new CSSStyleSheet();
    slow.replaceSync(":root[data-go]::view-transition-new(root) { animation-duration: 1s !important; }");
    document.adoptedStyleSheets = [slow];
  });
  await p.touchscreen.tap(...await middle("wish"));
  await at("正在换到许愿", () => document.documentElement.dataset.go === "side" && !!document.querySelector("#main > .page-wish"));
  await p.touchscreen.tap(...await middle("timeline"));
  await at("动画里点到了动态", () => location.hash === "#/timeline" && !!document.querySelector("#main > .page-timeline"));
  await p.touchscreen.tap(...await middle("apps"));
  await at("动画里点到了应用，也是淡入，不是往回退", () => location.hash === "#/apps" && !!document.querySelector("#main > .page-apps") && document.documentElement.dataset.go === "side");
  await p.evaluate(() => { document.adoptedStyleSheets = []; });
  await still();
  await went();
  await p.focus("#nav .nav-main a[href='#/me']");
  await p.keyboard.press("Enter");
  await at("键盘到了“我的”", () => location.hash === "#/me" && !!document.querySelector("#main > .page-me:not([inert])"));
  assert.equal(await p.$$eval("#nav .glass-lit", (all) => all.filter((e) => !e.inert || e.ariaHidden !== "true").length), 0, "抄的那份不给读屏");
  await still();
  // 动态：点一项进它自己的一页，返回回到原处；日期滚上去就贴在顶上
  await p.evaluate(() => { location.hash = "#/timeline"; });
  await at("到了动态", () => !!document.querySelector("#main > .page-timeline .timeline a.entry-head"));
  await still();
  await p.evaluate(() => window.scrollTo(0, 200));
  await at("日期贴住了", () => [...document.querySelectorAll(".day > h2[data-stuck]")].some((e) => Math.abs(e.getBoundingClientRect().top) < 1));
  const place = () => p.evaluate(() => [scrollY, ...[...document.querySelectorAll("#main .entry-head")].slice(0, 5).map((e) => Math.round(e.getBoundingClientRect().top))]);
  const placed = await place();
  await went();
  await p.$$eval(".timeline a.entry-head", (all) => all[3].click());
  await at("到了这次运行", () => !!document.querySelector("#main > .page-timeline .run-top h1"));
  await still();
  assert.equal(await went(), "forward");
  await p.$eval(".page-timeline a.back", (e) => e.click());
  await at("回到动态", () => !!document.querySelector("#main > .page-timeline:not([inert]) .timeline"));
  await still();
  assert.deepEqual([await went(), await place()], ["back", placed], "回到原处");
  // 转屏、分屏：底栏滑到新的地方时，页面不会被撑宽
  await p.evaluate(() => { location.hash = "#/me"; });
  await at("回到“我的”", () => !!document.querySelector("#main > .page-me:not([inert])"));
  await still();
  const widest = async (width, height) => {
    await p.evaluate(() => {
      window.widest = 0;
      const look = () => { window.widest = Math.max(window.widest, document.documentElement.scrollWidth - innerWidth, visualViewport.width - innerWidth, Math.abs(scrollX)); window.looking = requestAnimationFrame(look); };
      look();
    });
    await p.setViewport({ width, height, isMobile: true, hasTouch: true });
    await sleep(700);
    return p.evaluate(() => { cancelAnimationFrame(window.looking); return Math.round(window.widest); });
  };
  const wider = [await widest(700, 390), await widest(320, 500), await widest(390, 500)];
  assert.deepEqual(wider, [0, 0, 0], "撑宽了几个像素");

  // 应用页上的约定、停用等都用同一种对话框
  await p.evaluate(async () => {
    const { confirm } = await import("/dom.js");
    window.asks = () => { window.said = "等着"; confirm({ title: "试一下", body: "看看", ok: "好" }).then((x) => { window.said = x; }); };
    window.asks();
  });
  const box = () => p.$eval("dialog[open]", (e) => { const r = e.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, width: r.width }; });
  const yes = await p.$("dialog[open] .primary");
  const say = () => p.evaluate(() => window.said);
  await yes.evaluate((e) => e.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 })));
  assert.equal(await say(), "等着", "刚升起来时点的不算");
  await sleep(450);
  const { top, bottom, width } = await box();
  assert.deepEqual([Math.round(bottom), width], [500, 390]);
  // 遮罩盖满整个屏幕，顶栏和底栏都点不到
  const covered = () => p.evaluate(() => {
    const d = document.querySelector("dialog[open]");
    const back = getComputedStyle(d, "::backdrop");
    return d.matches(":modal") && [back.position, back.top, back.left, parseFloat(back.width), parseFloat(back.height)].join() === `fixed,0px,0px,${innerWidth},${innerHeight}`
      && back.backgroundColor !== "rgba(0, 0, 0, 0)" && [[5, 5], [innerWidth - 5, 5]].every(([x, y]) => document.elementFromPoint(x, y) === d);
  });
  assert.ok(await covered(), "确认框的遮罩要盖满");
  // 拖一点放手会弹回去，拖到底就是取消
  const drag = async (by) => {
    await p.touchscreen.touchStart(195, top + 12);
    for (let i = 1; i <= 8; i++) {
      await p.touchscreen.touchMove(195, top + 12 + (by * i) / 8);
      await sleep(40);
    }
    await sleep(200);
    assert.equal(await layer(), "transform", "拖着时自己是一层，不每一帧连着后面的重画");
    await p.touchscreen.touchEnd();
  };
  const layer = () => p.$eval("dialog[open]", (e) => getComputedStyle(e).willChange);
  assert.equal(await layer(), "auto");
  await drag(20);
  await until("弹回原处", async () => (await box()).top === top);
  await until("放下就不占着一层", async () => (await layer()) === "auto");
  assert.equal(await say(), "等着");
  await drag(bottom - top - 5);
  await until("拖下去就是取消", async () => (await say()) === false);
  await at("收走了", () => !document.querySelector("dialog"));
  await p.evaluate(() => window.asks());
  await sleep(450);
  await p.touchscreen.tap(195, 20);
  await until("点外面也是取消", async () => (await say()) === false);
  // 应用弹出的用同一种
  await p.evaluate(() => { location.hash = "#/open/expense"; });
  await at("到了记账", () => !!document.querySelector("#main > .page-open .app-ui [aria-haspopup=dialog]"));
  await still();
  await p.$eval(".app-ui [aria-haspopup=dialog]", (e) => e.click());
  await at("弹出了", () => !!document.querySelector(".ui-sheet[open]"));
  await sleep(450);
  assert.ok(await covered(), "应用弹出的遮罩要盖满");
  assert.equal(Math.round((await box()).bottom), 500);
  await p.touchscreen.tap(195, 20);
  await at("点外面就关", () => !document.querySelector(".ui-sheet"));
  // 手机忙时，一整下快甩只送来一个事件：走过的、有多快都不能丢
  await p.evaluate(async () => {
    const { flick, pull, slide } = await import("/touch.js");
    const [box, line, swipe] = ["", "ui-line", "ui-swipe"].map((className) => Object.assign(document.createElement("div"), { className }));
    swipe.style.width = "80px";
    line.append(swipe);
    box.append(line);
    document.body.append(box);
    box.setPointerCapture = () => {}; // 假的手指没有编号
    window.swift = [];
    pull(box, () => box, () => window.swift.push("收走"));
    slide(box, () => box, (_, width) => window.swift.push(width > 0 ? "滑开" : "合上"));
    flick(box, () => window.swift.push("划掉"));
    /** 每一步：做什么、第几毫秒、走了多远、屏幕上几根手指。 */
    const act = (kind, ...steps) => {
      for (const [type, timeStamp, x, y, fingers = 1] of steps) {
        const e = new Event(kind + type, { bubbles: true, cancelable: true });
        const at = { clientX: 100 + x, clientY: 100 + y };
        const own = { timeStamp, touches: Array(fingers).fill(at), isPrimary: true, button: 0, ...at };
        for (const [k, value] of Object.entries(own)) Object.defineProperty(e, k, { value });
        line.dispatchEvent(e);
      }
    };
    act("touch", ["start", 1000, 0, 0], ["move", 1060, 0, 60], ["end", 1065, 0, 60, 0]);
    act("touch", ["start", 2000, 0, 0], ["move", 2060, -60, 0], ["end", 2065, -60, 0, 0]);
    // 拖着时又放下一根手指：照旧跟着第一根，不停在半路
    act("touch", ["start", 3000, 0, 0], ["move", 3060, 0, 60], ["start", 3070, 0, 60, 2], ["move", 3080, 0, 80, 2], ["end", 3085, 0, 80, 1]);
    act("pointer", ["down", 4000, 0, 0], ["move", 4060, 60, 0], ["up", 4065, 60, 0]);
  });
  await until("一下快甩也算", () => p.evaluate(() => window.swift.length === 4));
  assert.deepEqual(await p.evaluate(() => window.swift), ["收走", "滑开", "收走", "划掉"]);
  await p.close();
}

/** 像在安卓的外壳里那样打开：同样的地址和消息通道，命令由登录着的那一页转给核心。 */
async function phoneShell(at = "", more = {}) {
  const p = await context.newPage();
  p.on("pageerror", (e) => errors.push(`页面出错（安卓）：${e.message}\n${e.stack}`));
  await p.setViewport({ width: 390, height: 600, isMobile: true, hasTouch: true });
  /** 外壳听到的：返回现在归不归页面，请它回过几次桌面。`held`、`received`、`photo-back` 是它替页面拿着的，只给一次；`more` 里写它怎么答；`down`：核心没有在运行；`wait`：核心等它好了才回答。 */
  const shell = { on: false, left: 0, held: new Map(), wait: undefined, ...more };
  await p.exposeFunction("toShell", async (said) => {
    const { id, path, body } = JSON.parse(said);
    if (!path.startsWith("/shell/")) {
      if (shell.down) return JSON.stringify({ id, status: 503, body: "{}" });
      await shell.wait;
      const r = await page.evaluate(async (path, body) => {
        const headers = { "Content-Type": "application/json", "X-Wishledger-Token": localStorage.getItem("wishledger-token") };
        const r = await fetch(path, { method: "POST", headers, body });
        return { status: r.status, body: await r.text() };
      }, path, body);
      return JSON.stringify({ id, ...r });
    }
    const args = JSON.parse(body);
    if (path === "/shell/back") {
      shell.on = args.on;
      if (args.leave) shell.left += 1;
    }
    const once = (k) => { const got = shell[k]; delete shell[k]; return got ?? {}; };
    const answer = path === "/shell/status" ? { files: true, notifications: true, exact: true, battery: true, keep: false, stopped: false, maker: "Google", failure: null }
      : path === "/shell/photo" ? await shell.photo(args)
      : ["/shell/received", "/shell/photo-back"].includes(path) ? once(path.slice(7)) : null;
    return JSON.stringify({ id, status: 200, body: JSON.stringify(answer) });
  });
  await p.setRequestInterception(true);
  p.on("request", async (r) => {
    if (r.url().startsWith("data:")) return r.continue();
    const path = new URL(r.url()).pathname;
    if (path.startsWith("/held/")) {
      const body = shell.held.get(path.slice(6));
      shell.held.delete(path.slice(6));
      return r.respond(body ? { status: 200, contentType: "image/jpeg", body } : { status: 404, body: "" });
    }
    if (path !== "/channel") {
      const { headers, body } = await page.evaluate(async (path) => {
        const r = await fetch(path);
        return { headers: Object.fromEntries(r.headers), body: await r.text() };
      }, path);
      return r.respond({ status: 200, headers, body });
    }
    await r.respond({ status: 200, body: "" });
    await p.evaluate(() => {
      const { port1, port2 } = new MessageChannel();
      port1.onmessage = async ({ data }) => port1.postMessage(await window.toShell(data));
      window.shellSays = (x) => port1.postMessage(JSON.stringify(x));
      window.postMessage("wishledger", "*", [port2]);
    });
  });
  await p.goto(`https://wishledger.invalid/${at}`);
  await p.waitForSelector("#main > .page:not(.waiting)");
  return { p, shell };
}

/** 换过外观时，返回露出来的那一页从头到尾都是离开时的颜色和光，不闪、不淡入。 */
async function backLooks(p, { says, to, tap, on }) {
  step("返回时上一页的颜色");
  const [APPS, ME] = ["#/apps", "#/me"];
  const seen = () => p.evaluate(() => {
    window.looks ??= () => {
      const body = getComputedStyle(document.body);
      const light = document.querySelector("body > #light");
      const of = (e) => { const s = getComputedStyle(e); return `${s.opacity} ${s.transform}`; };
      return JSON.stringify({
        page: document.body.dataset.page, vars: ["--bg", "--ink", "--surface", "--accent", "--glow-1", "--radius", "--s4"].map((v) => body.getPropertyValue(v)),
        theme: [body.colorScheme, body.backgroundColor, document.documentElement.style.getPropertyValue("--font")], light: [light, ...light.children].map(of), hue: [...light.classList].filter((c) => c.startsWith("hue-")),
      });
    };
    return window.looks();
  });
  /** 每画一次记一次，直到停下；只留不一样的。 */
  const film = () => p.evaluate((name) => {
    window.filmed = new Set();
    window.shown = new Set();
    (function frame() {
      const l = window.looks();
      if (JSON.parse(l).page === name) {
        window.filmed.add(l);
        if (document.documentElement.dataset.go) window.shown.add(getComputedStyle(document.documentElement, "::view-transition-new(root)").opacity);
      }
      window.filming = requestAnimationFrame(frame);
    })();
  }, below.slice(2));
  const filmed = () => p.evaluate(() => { cancelAnimationFrame(window.filming); return [[...window.filmed], [...window.shown]]; });
  let below;
  for (const [name, font] of [["霓虹", "0.9375rem"], ["暖色大字", "1.0625rem"]]) {
    await cli("look", "use", name);
    await cli("look", "keep");
    // 不套用外观的、应用自己有颜色的，两种都从首页进；再从“我的”进
    for (const [from, way] of [[APPS, [APPS, "#/app/expense"]], [APPS, [APPS, "#/open/expense"]], [ME, [APPS, ME, "#/approvals"]]]) {
      below = from;
      await tap(from.slice(2));
      await on(...way.slice(0, -1));
      await until("换上了", () => p.evaluate((f) => document.body.style.getPropertyValue("--glow-1") !== "" && document.documentElement.style.getPropertyValue("--font") === f, font));
      // 光移过来、变浓淡要一会儿
      let was;
      await until("光停下了", async () => was === (was = await seen()) || void await sleep(500));
      await to(way.at(-1));
      await on(...way);
      const top = await seen();
      // 拖着、放回去、再拖着松手
      await says({ back: "start", left: true });
      await says({ back: "move", progress: 0.4, left: true });
      await until("露出来了", () => p.evaluate(() => !!document.querySelector("#behind")));
      assert.equal(await seen(), was, `${name}：拖着时露出的 ${from}`);
      await says({ back: "cancel" });
      await on(...way);
      assert.equal(await seen(), top, `${name}：放回去的 ${way.at(-1)}`);
      for (const how of ["手势", "左上角"]) {
        await film();
        if (how === "手势") {
          await says({ back: "start", left: true });
          for (const progress of [0.1, 0.3, 0.5]) await says({ back: "move", progress, left: true });
          await says({ back: "go" });
        } else await p.$eval("#main a.back, #main .app-bar > a", (e) => e.click());
        await on(...way.slice(0, -1));
        await sleep(700);
        assert.deepEqual(await filmed(), [[was], ["1"]], `${name}：用${how}从 ${way.at(-1)} 返回`);
        await to(way.at(-1));
        await on(...way);
      }
    }
  }
  await cli("look", "reset");
  await tap("me");
  await on(APPS, ME);
}

/** 安卓版的返回：规则见 docs/design/android.md 的“返回”。 */
async function phoneBack() {
  step("安卓版的返回");
  const { p, shell } = await phoneShell();
  const says = (x) => p.evaluate((x) => window.shellSays(x), x);
  const way = () => p.evaluate(() => history.state?.trail);
  const still = () => until("停下来", () => p.evaluate(() => !document.documentElement.dataset.go && !document.querySelector(".waiting, #behind, #main > [inert]")));
  /** 到了，路也对：没有重复的，外壳也知道还有没有上一页。 */
  const on = async (...want) => {
    await until(`在 ${want.at(-1)}`, () => p.evaluate((h) => history.state?.trail?.at(-1) === h, want.at(-1)));
    // 内容也画出来了：没画完就离开的那一页，不留样子
    const name = want.at(-1).slice(2).split(/[/?]/)[0];
    await until(`画出 ${name}`, () => p.evaluate((n) => !!document.querySelector(`#main > .page-${n}:not([inert])`), name));
    await still().catch(async (e) => {
      throw new Error(`${await p.evaluate(() => JSON.stringify([document.documentElement.dataset.go, document.hidden, ...[...document.querySelectorAll(".waiting, #behind, #main > *")].map((x) => x.outerHTML.slice(0, 80))]))} ${e.message}`);
    });
    assert.deepEqual(await way(), want);
    assert.equal(new Set(want).size, want.length);
    await until("外壳知道", () => shell.on === want.length > 1);
  };
  /** 按一次返回。没有上一页时系统自己回到桌面，不经过页面。 */
  const back = async (...want) => {
    assert.ok(shell.on, "还有上一页");
    await says({ back: "go" });
    await on(...want);
  };
  const tap = async (name) => { await p.$eval(`#nav a[href='#/${name}']`, (e) => e.click()); };
  const to = (hash) => p.evaluate((h) => { location.hash = h; }, hash);
  const [APPS, ME] = ["#/apps", "#/me"];

  // 刚打开就点三下“应用”：没有多记，再返回就是桌面
  await on(APPS);
  // 浏览器过一会儿才数进刚打开的这一页
  await sleep(300);
  const long = await p.evaluate(() => history.length);
  for (let i = 0; i < 3; i++) await tap("apps");
  await on(APPS);
  assert.equal(await p.evaluate(() => history.length), long);
  // 底栏四页平级
  await tap("wish");
  await on(APPS, "#/wish");
  await tap("timeline");
  await on(APPS, "#/timeline");
  await back(APPS);
  // 下一层回上一层；切走再回来是第一页；在下层点当前这一项回到第一页
  await tap("me");
  await on(APPS, ME);
  await to("#/help");
  await on(APPS, ME, "#/help");
  await back(APPS, ME);
  await to("#/help");
  await on(APPS, ME, "#/help");
  await tap("timeline");
  await on(APPS, "#/timeline");
  await tap("me");
  await on(APPS, ME);
  await to("#/help");
  await on(APPS, ME, "#/help");
  await tap("me");
  await on(APPS, ME);
  // 已经在第一页：滚到顶上
  await p.evaluate(() => window.scrollTo(0, 100));
  await tap("me");
  await until("滚上去了", () => p.evaluate(() => scrollY === 0));
  await on(APPS, ME);
  // 先关弹出的
  await p.evaluate(async () => { const { confirm } = await import("/dom.js"); confirm({ title: "试一下", body: "看看", ok: "好" }); });
  await says({ back: "go" });
  await until("对话框关了", () => p.evaluate(() => !document.querySelector("dialog[open]")));
  await on(APPS, ME);
  // 露出来的就是要回到的那一页，没松手不算
  await to("#/help");
  await on(APPS, ME, "#/help");
  await says({ back: "start", left: true });
  await says({ back: "move", progress: 0.5, left: true });
  await until("露出“我的”", () => p.evaluate(() => !!document.querySelector("#behind .page-me")));
  assert.equal(await p.$eval("#nav .nav-main", (e) => getComputedStyle(e).visibility), "visible", "底栏跟着露出来");
  await says({ back: "cancel" });
  await on(APPS, ME, "#/help");
  // 应用页左上角的返回、做完一步后换掉的
  await tap("apps");
  await to("#/app/expense");
  await on(APPS, "#/app/expense");
  await to("#/explain/expense");
  await on(APPS, "#/app/expense", "#/explain/expense");
  await p.waitForSelector(".page-explain a.back");
  await p.$eval(".page-explain a.back", (e) => e.click());
  await on(APPS, "#/app/expense");
  await p.evaluate(async () => (await import("/moves.js")).replace("#/open/expense"));
  await on(APPS, "#/open/expense");
  await back(APPS);
  // 从应用的界面往回拖：露出的首页和回去以后的一样，松手后不跳一下
  const tops = (box) => p.$$eval(`${box} .page-apps > *`, (all) => all.filter((e) => e.offsetHeight > 0).map((e) => Math.round(e.offsetTop - all[0].offsetTop)));
  const before = await tops("#main >");
  await to("#/open/expense");
  await on(APPS, "#/open/expense");
  await says({ back: "start", left: true });
  await says({ back: "move", progress: 0.5, left: true });
  await until("露出首页", () => p.evaluate(() => !!document.querySelector("#behind .page-apps")));
  assert.deepEqual(await tops("#behind"), before, "露出的首页");
  // 应用的颜色跟着应用走，露出来的首页这时已经是自己的光；没有返回就放回来
  const lights = () => p.evaluate(() => /hue-/.test(document.querySelector("body > #light").className));
  assert.equal(await lights(), false, "拖着时的光");
  await says({ back: "cancel" });
  await on(APPS, "#/open/expense");
  await until("颜色回来了", lights);
  await back(APPS);
  // 四个第一页平级：从许愿、动态、“我的”拖回“应用”，内容原地换，底栏和光都不动；系统的返回键和点底栏一样
  const beside = () => p.evaluate(() => {
    const of = (q) => { const e = document.querySelector(q); return e && getComputedStyle(e); };
    const { x, y, width, height } = document.querySelector("#nav .nav-main").getBoundingClientRect();
    return {
      still: JSON.stringify([x, y, width, height, of("#nav").opacity, of("#nav .nav-main").visibility, document.querySelector("#nav [aria-current]").getAttribute("href"),
        [...document.querySelectorAll("body > #light, body > #light i")].map((e) => [getComputedStyle(e).transform, getComputedStyle(e).opacity]), document.documentElement.dataset.go]),
      main: [Number(of("#main").opacity), new DOMMatrix(of("#main").transform).a], behind: of("#behind") && [Number(of("#behind").opacity), new DOMMatrix(of("#behind").transform).a],
    };
  });
  const near = (a, b, what) => a.forEach((x, i) => assert.ok(Math.abs(x - b[i]) < 0.01, `${what}：${a}，应该是 ${b}`));
  for (const name of ["wish", "timeline", "me"]) {
    await tap(name);
    await on(APPS, `#/${name}`);
    await p.evaluate(() => window.scrollTo(0, 60));
    let was;
    await until("光停下了", async () => was === (was = (await beside()).still) || void await sleep(500));
    const y = await p.evaluate(() => scrollY);
    await says({ back: "start", left: true });
    // 先淡出，再淡入：两页都看得清的时候没有，全空的时候也没有
    for (const [progress, main, behind] of [[0.15, [1, 0.985], [0, 1.085]], [0.235, [0.5, 0.9765], [0, 1.0765]], [0.3, [2 / 17, 0.97], [1 / 6, 1.07]], [0.36, [0, 0.964], [0.5, 1.064]], [0.45, [0, 0.955], [1, 1.055]], [0.675, [0, 0.9325], [1, 1.0325]]]) {
      await says({ back: "move", progress, left: true });
      const now = await until("跟着手指", async () => { const s = await beside(); return s.behind && Math.abs(s.main[1] - main[1]) < 0.001 && s; });
      near(now.main, main, `${name} 拖到 ${progress}`);
      near(now.behind, behind, `“应用”拖到 ${progress}`);
      assert.equal(now.still, was, `${name}：底栏和光不动`);
    }
    await says({ back: "cancel" });
    await on(APPS, `#/${name}`);
    const now = await beside();
    assert.deepEqual([now.still, now.main, now.behind, await p.evaluate(() => scrollY)], [was, [1, 1], null, y], `${name}：放回去`);
    // 一下子甩过去，中间也看得到换
    await p.evaluate(() => {
      window.passed = new Set();
      (function frame() {
        const behind = document.querySelector("#behind");
        if (behind) for (const e of [behind, document.querySelector("#main")]) window.passed.add(getComputedStyle(e).opacity);
        window.passing = requestAnimationFrame(frame);
      })();
    });
    await says({ back: "start", left: true });
    await says({ back: "move", progress: 0.05, left: true });
    await says({ back: "go" });
    await on(APPS);
    const passed = await p.evaluate(() => { cancelAnimationFrame(window.passing); return [...window.passed].map(Number); });
    assert.ok(passed.some((x) => x > 0.05 && x < 0.95), `甩过去时淡出、淡入：${passed}`);
    assert.equal(JSON.parse((await beside()).still)[6], APPS);
  }
  await tap("me");
  await on(APPS, ME);
  await p.evaluate(() => { window.went = []; new MutationObserver(() => window.went.push(document.documentElement.dataset.go)).observe(document.documentElement, { attributes: true, attributeFilter: ["data-go"] }); });
  await back(APPS);
  assert.equal(await p.evaluate(() => window.went[0]), "side");
  // 点了通知：回它的上一层
  await tap("timeline");
  await on(APPS, "#/timeline");
  await says({ open: "approvals" });
  await on(APPS, ME, "#/approvals");
  await back(APPS, ME);
  await backLooks(p, { says, to, tap, on });
  // 每一页的返回手势都一样：拖到一半时缩到同样大
  const drag = async (progress) => {
    await says({ back: "start", left: true });
    await says({ back: "move", progress, left: true });
  };
  const size = () => p.evaluate(() => new DOMMatrix(getComputedStyle(document.documentElement, "::view-transition-old(root)").transform).a);
  const half = 1 - (1 - 0.5 ** 2.5) * 0.1;
  for (const h of ["#/help", "#/approvals", "#/settings", "#/rules"]) {
    await to(h);
    await on(APPS, ME, h);
    await drag(0.5);
    // 画准备好时手指已经走了一段，它追上来
    await until(`${h} 跟上手指`, async () => Math.abs(await size() - half) < 0.0005);
    await says({ back: "cancel" });
    await until("弹回去", () => p.evaluate(() => !document.querySelector("#main.held")));
    await back(APPS, ME);
  }
  // 上一次还在移走就又划一次：接着做，两次都算
  await tap("apps");
  await on(APPS);
  for (const h of ["#/explain/expense", "#/help"]) {
    const mine = h === "#/help" ? [APPS, ME, h] : [APPS, "#/app/expense", h];
    for (const x of mine.slice(1)) {
      await to(x);
      await on(...mine.slice(0, mine.indexOf(x) + 1));
    }
    for (let i = 0; i < 2; i++) {
      await drag(0.3);
      await says({ back: "move", progress: 0.6, left: true });
      await says({ back: "go" });
      await sleep(60);
    }
    await on(APPS);
  }
  await tap("me");
  await on(APPS, ME);
  // 内容还没来就往回拖：手指放下以前不换掉它
  let come;
  shell.wait = new Promise((done) => { come = done; });
  await to("#/rules");
  await until("还在等", () => p.evaluate(() => !!document.querySelector("#main .waiting") && !document.documentElement.dataset.go));
  await drag(0.4);
  await until("露出来了", () => p.evaluate(() => !!document.querySelector("#behind")));
  shell.wait = undefined;
  come();
  await sleep(400);
  assert.ok(await p.evaluate(() => !!document.querySelector("#behind") && !!document.querySelector("#main .waiting")), "还拖着");
  await says({ back: "cancel" });
  await on(APPS, ME, "#/rules");
  // 拖着的时候弹出了要答的：返回只关掉它，页面放回来
  await drag(0.4);
  await until("又露出来了", () => p.evaluate(() => !!document.querySelector("#behind")));
  await p.evaluate(async () => { const { confirm } = await import("/dom.js"); confirm({ title: "试一下", body: "看看", ok: "好" }); });
  await says({ back: "go" });
  await until("对话框关了", () => p.evaluate(() => !document.querySelector("dialog[open]")));
  await on(APPS, ME, "#/rules");
  assert.equal(await p.$eval("#main", (e) => getComputedStyle(e).opacity), "1");
  await back(APPS, ME);
  await says({ open: "javascript:alert(1)" });
  await back(APPS);
  assert.equal(shell.left, 0);
  // 外壳还以为有上一页时：请它回到桌面
  await says({ back: "go" });
  await until("回到桌面", () => shell.left === 1);
  await p.close();

  // 从通知冷启动
  const cold = await phoneShell("#/app/expense");
  await until("路是补上的", () => cold.p.evaluate(() => history.state?.trail?.join() === "#/apps,#/app/expense"));
  await cold.p.evaluate(() => window.shellSays({ back: "go" }));
  await until("回到首页", () => cold.p.evaluate(() => location.hash === "#/apps" && !!document.querySelector("#main > .page-apps:not([inert])")));
  await cold.p.close();
}

/**
 * 手机上按下、滚动、展开、往回拖时，浏览器要做多少事：只数重算了样式的元素和重新排版，和机器快慢无关。
 * 一条管着整页的样式、一个往里传的变量，就会从几个变成几千个，手机上便掉帧。
 */
async function phoneWork() {
  step("手机上一帧做多少事");
  const { p } = await phoneShell("#/me");
  await p.setViewport({ width: 390, height: 500, isMobile: true, hasTouch: true });
  const cdp = await p.createCDPSession();
  const { frameTree: { frame: { id } } } = await cdp.send("Page.getFrameTree");
  const says = (x) => p.evaluate((x) => window.shellSays(x), x);
  const still = () => until("停下来", () => p.evaluate(() => !document.documentElement.dataset.go && !document.querySelector(".waiting, #behind, #main > [inert]")));
  /** 做 `f` 时，每次重算了几个元素的样式，重新排版、重画了几次。 */
  const work = async (f) => {
    const events = [];
    const more = ({ value }) => events.push(...value.filter((e) => (e.args.beginData ?? e.args.data)?.frame === id));
    cdp.on("Tracing.dataCollected", more);
    await cdp.send("Tracing.start", { transferMode: "ReportEvents", traceConfig: { includedCategories: ["devtools.timeline"], excludedCategories: ["*"] } });
    await f();
    const done = new Promise((r) => { cdp.once("Tracing.tracingComplete", r); });
    await cdp.send("Tracing.end");
    await done;
    cdp.off("Tracing.dataCollected", more);
    const styled = events.filter((e) => e.name === "UpdateLayoutTree").map((e) => e.args.elementCount ?? 0);
    return { most: Math.max(0, ...styled), all: styled.reduce((a, b) => a + b, 0), layouts: events.filter((e) => e.name === "Layout").length, paints: events.filter((e) => e.name === "Paint").length };
  };
  const count = () => p.evaluate(() => document.querySelectorAll("body *").length);
  const row = "#main > .page-me a.row";
  await p.waitForSelector(row);
  await still();
  // 背景的光不一团占一层，默认的底栏不模糊后面的
  const style = (sel, k) => p.$$eval(sel, (all, k) => all.map((e) => getComputedStyle(e)[k]), k);
  assert.deepEqual(await style("#light, #light i", "willChange"), ["transform", "auto", "auto", "auto"]);
  assert.deepEqual(await style("#nav > .nav-main", "backdropFilter"), ["none"]);
  const seen = [];
  // 正好有别的变化、页面自己重画的那一次不算
  await until("按下一行再滚动，只重算几个元素，不重新排版", async () => {
    await p.evaluate(() => window.scrollTo(0, 0));
    await sleep(1000);
    const [x, y] = await p.$$eval(row, (all) => { const r = all[2].getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; });
    const r = await work(async () => {
      await p.touchscreen.touchStart(x, y);
      await sleep(150);
      for (let i = 1; i <= 12; i++) {
        await p.touchscreen.touchMove(x, y - i * 12);
        await sleep(20);
      }
      await p.touchscreen.touchEnd();
      await sleep(500);
    });
    assert.ok(await p.evaluate(() => scrollY) > 50, "滚动了");
    seen.push(r);
    return r.layouts === 0 && r.most <= 15;
  }).catch((e) => { throw new Error(`${e.message} ${JSON.stringify(seen)}`); });
  // 屏幕矮一些，“我的”才有在外面的
  await p.setViewport({ width: 390, height: 300, isMobile: true, hasTouch: true });
  const all = await count();
  await p.evaluate(() => {
    window.scrollTo(0, 60);
    window.was = [...document.querySelectorAll("#main *")].map((e) => [e, e.getBoundingClientRect().top]).filter(([, y]) => y > 0 && y < innerHeight);
    location.hash = "#/help";
  });
  await until("到了帮助", () => p.evaluate(() => !!document.querySelector("#main > .page-help")));
  await still();
  let shown;
  const pull = await work(async () => {
    await says({ back: "start", left: true });
    for (let i = 1; i <= 10; i++) {
      await says({ back: "move", progress: i / 20, left: true });
      await sleep(20);
    }
    await sleep(200);
    shown = await p.evaluate(() => ({
      moved: window.was.filter(([e, y]) => !e.closest("#behind") || Math.abs(e.getBoundingClientRect().top - y) > 1).map(([e]) => `${e.tagName}.${e.className}`),
      far: document.querySelectorAll("#behind [data-unseen]").length > 0,
    }));
    await says({ back: "cancel" });
    await still();
  });
  assert.deepEqual(shown, { moved: [], far: true }, "露出来的和离开时在同一个地方，屏幕外面的只留着位置");
  // 露出来的那一页要算一遍，放回去时这一页再算一遍，不会更多
  assert.ok(pull.all <= all * 3, `往回拖又放下，两页一共 ${all} 个元素：${JSON.stringify(pull)}`);
  // 滚动多半从按在一张卡片上开始：按下、松开的样子都不能每一帧重画
  await p.setViewport({ width: 390, height: 600, isMobile: true, hasTouch: true });
  await p.evaluate(() => { location.hash = "#/apps"; });
  const card = "#main > .page-apps .app-card";
  await p.waitForSelector(card);
  await still();
  for (const feel of ["shrink", "morph", "glow"]) {
    await p.evaluate((feel) => { document.body.dataset.feel = feel; }, feel);
    const paints = [];
    await until(`按一下卡片（${feel}），不每一帧重画`, async () => {
      await p.evaluate(() => window.scrollTo(0, 0));
      await sleep(600);
      const [x, y] = await p.$eval(card, (e) => { const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; });
      const r = await work(async () => {
        await p.touchscreen.touchStart(x, y);
        await sleep(200);
        // 挪开再放，不算点
        await p.touchscreen.touchMove(x, y - 40);
        await p.touchscreen.touchEnd();
        await sleep(500);
      });
      paints.push(r.paints);
      return r.paints > 0 && r.paints <= 20;
    }).catch((e) => { throw new Error(`${e.message} 重画了几次：${paints}`); });
  }
  // 缩小的只是样子：按在边上、慢慢松手也算点了
  await p.evaluate(() => { document.body.dataset.feel = "shrink"; window.scrollTo(0, 0); });
  await sleep(600);
  const side = await p.$eval(card, (e) => { const r = e.getBoundingClientRect(); return [r.x + 1, r.y + r.height / 2]; });
  await p.touchscreen.touchStart(...side);
  await sleep(200);
  await p.touchscreen.touchEnd();
  await until("按在卡片边上也打开", () => p.evaluate(() => location.hash !== "#/apps"));
  await p.close();
}

/** 应用界面里会运行应用的部件；分页、展开、弹出只在网页里变，什么时候都能点 */
const ACTS = ".app-ui :is(input, select, textarea, button:not([aria-haspopup], [role=tab], .ui-fold, .ui-more, .link):not([inert] *))";

/** 装上附带的样例，看它打开时的样子，启用后打开。 */
async function sample(id, name, picture) {
  // 只有刚出现的一秒点不了：一出现就在页面里记下，不靠这边赶得及
  await page.evaluate(() => {
    window.first = undefined;
    new MutationObserver((_, me) => {
      const b = [...document.querySelectorAll(".steps button")].find((e) => e.innerText === "同意并启用");
      const parts = [".abilities", ".app-ui"].map((sel) => document.querySelector(`#main ${sel}`));
      if (!b || !parts.every(Boolean)) return;
      me.disconnect();
      const first = { off: b.disabled, last: parts.every((e) => e.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) };
      b.click();
      window.first = [first, b.isConnected && b.disabled];
    }).observe(document.querySelector("#main"), { childList: true, subtree: true });
  });
  await install(name);
  await see("打开时的样子", 60000);
  assert.deepEqual(await page.evaluate(() => window.first), [{ off: true, last: true }, true], "刚出现时点不了，在权限和界面之后");
  assert.ok((await text()).includes("没列出来的一律不行") && !(await text()).includes("开始预演"));
  assert.ok(await page.$$eval(ACTS, (all) => all.every((e) => e.disabled)), "启用前不能点");
  if (picture) await shot(picture, { only: ["", "-手机"] });
  // 第一次启用就直接打开
  await click("同意并启用");
  await until("打开了", () => page.url().endsWith(`#/open/${id}`));
  await page.waitForSelector(".page-open .app-ui");
}

async function writing() {
  const before = await host.files("Downloads");
  await install("随手记");
  await see("记在哪个文件夹");
  await type("input[name=folder]", "~/Downloads");
  await click("保存，下一步");
  await see("打开时的样子", 60000);
  assert.ok((await text()).includes("在文本文件的末尾加内容，原有的不变"));
  await shot("写文件的权限", { only: ["", "-手机"] });
  // 第一次启用就直接打开
  await click("同意并启用");
  await openIt();
  await page.waitForSelector(".app-ui input[name=field-text]");
  await page.type(".app-ui input[name=field-text]", "<b>牛奶</b>喝完了");
  await page.keyboard.press("Enter");
  await see("记下了");
  const added = (await host.files("Downloads")).filter((f) => !before.includes(f));
  assert.equal(added.length, 1);
  assert.match(added[0], /^随手记-\d{4}-\d{2}\.md$/);
  await go("#/timeline");
  await click("你点了“记下”", ".timeline", false);
  await unfold();
  await see("改动内容");
  await see("<b>牛奶</b>喝完了");
  await shot("时间线-写文件", { only: ["", "-手机"] });
  await click("撤销全部 2 项");
  await click("撤销", "dialog");
  await see("撤销了 2 项");
  await see(`删除新建的 ~/Downloads/${added[0]}`);
  assert.deepEqual(await host.files("Downloads"), before);
}

async function leaving() {
  const open = async (button) => {
    await click(button);
    await until("对话框", () => page.$("dialog[open]"));
    return page.$eval("dialog[open]", (e) => e.innerText);
  };
  await go("#/app/todo");
  assert.ok((await open("清除它保存的数据…")).includes("不能恢复"));
  await shot("清除数据", { only: ["", "-手机"] });
  await click("清除数据", "dialog");
  await see("它没有保存数据");
  await go("#/open/todo");
  await see("没有要做的事");

  // 看过先不卸载；卸载之后，指向它的页面都说明它不在了
  await go("#/app/expense");
  assert.match(await open("卸载…"), /删掉它保存的 \d+ 条数据/);
  await shot("卸载", { only: ["", "-手机", "-深色"] });
  await click("取消", "dialog");
  await see("卸载…");
  await click("它保存的数据", undefined, false);
  await see("名字和内容都是应用自己存的");
  await click("看内容");
  await until("看到内容", () => page.$(".data .content .verbatim"));
  await shot("保存的数据", { only: ["", "-手机", "-深色"] });
  assert.equal(await page.$eval("#main button.danger-outline", (e) => e.disabled), true, "没选不能删");
  const saved = async () => JSON.parse(await cli("--json", "data", "list", "expense")).data.all;
  const before = await saved();
  await go("#/app/expense");
  await see("卸载…");
  await open("卸载…");
  const file = exported();
  await click("导出备份", "dialog");
  const text1 = await file;
  await until("说明导出了什么", () => page.$eval("dialog[open]", (e) => e.innerText.includes("里面可能有隐私")));
  await click("卸载", "dialog");
  await until("回到列表", () => page.url().endsWith("#/apps"));
  await go("#/wish");
  await until("可以再装", () => page.$(".samples a[href='#/sample/expense']"));
  for (const old of ["open", "explain", "app"]) {
    await go(`#/${old}/expense`);
    await see("已经卸载");
  }
  await shot("已经卸载", { only: ["", "-手机"] });
  await click("它做过什么");
  await see("你点了“记下”");
  await see("应用已卸载");
  assert.equal(await page.$eval("select[name=app]", (e) => e.selectedOptions[0].textContent), "记账（expense），已卸载");
  await shot("时间线-应用已卸载", { only: ["", "-手机"] });
  await bringBack(text1, before);
  assert.deepEqual(await saved(), before);
  await shareApp();
  await cli("uninstall", "expense", "--yes");
  await sample("expense", "记账");
  await see("这个月还没有记账");

  // 让模型修过的，内容也一起删：许愿和失败的运行不再指向它
  const read = async (...args) => JSON.parse(await cli("--json", ...args)).data;
  const failed = (await read("timeline", "--app", "songs")).find((e) => e.kind === "run").run_id;
  const wish = (await read("wishes")).find((w) => w.result?.app === "songs").id;
  await go("#/app/songs");
  await open("卸载…");
  await page.click("dialog input[name=with-contents]");
  await click("卸载", "dialog");
  await until("回到列表", () => page.url().endsWith("#/apps"));
  await go(`#/wish/${wish}`);
  await see("这个应用后来卸载了");
  await see("内容已由你删除");
  assert.equal(await page.$('#main a[href="#/app/songs"]'), null);
  await go(`#/fix/${failed}`);
  await see("不能修这次运行");
}

const yuan = (n) => Number(n).toLocaleString("en-US", { minimumFractionDigits: 2 });
/** 接下来导出的文件的内容。 */
const exported = () => page.evaluate(() => new Promise((r) => {
  const make = URL.createObjectURL;
  URL.createObjectURL = (b) => { URL.createObjectURL = make; b.text().then(r); return make.call(URL, b); };
}));

/** 装回备份的“记账”，数据还在。 */
async function bringBack(file, before) {
  assert.equal(JSON.parse(file).manifest.id, "expense");
  assert.equal(Object.keys(JSON.parse(file).data).length, before.items);
  const choose = async (t) => {
    await go("#/wish");
    await click("打开应用文件");
    await page.evaluate((t) => {
      const d = new DataTransfer();
      d.items.add(new File([t], "expense.wishledger"));
      const e = document.querySelector("input[name=app-file]");
      e.files = d.files;
      e.dispatchEvent(new Event("change"));
    }, t);
  };
  await choose("{}");
  await see("不是 wishledger 导出的应用文件");
  await shot("装回-文件不对", { only: ["", "-手机"] });
  await go("#/settings");
  await choose(file);
  await see("这是应用的备份，wishledger 没有检查过它");
  // 只是看，还没有装
  assert.ok(!(await cli("apps")).includes("expense"));
  await click("检查并安装");
  await see("装的是备份", 60000);
  await see(`带来了 ${before.items} 条数据`);
  await shot("装回-启用之前", { only: ["", "-手机", "-深色"] });
  await click("同意并启用");
  await until("打开了", () => page.url().endsWith("#/open/expense"));
  await go("#/timeline?app=expense");
  await see(`放回了应用文件里的 ${before.items} 条数据`);
}

/** 代码上色：字一个也不变，会执行的不标成注释，写坏的、很长的也不出错。 */
async function codeColors() {
  const found = await page.evaluate(async () => {
    const [{ block }, { colors }] = await Promise.all([import("/dom.js"), import("/code-colors.js")]);
    const out = { wrong: [], slow: [] };
    const bare = (box) => {
      for (const e of box.querySelectorAll("[class^=code-]")) e.replaceWith(...e.childNodes);
      box.normalize();
      return box.innerHTML;
    };
    const same = (t, diff) => {
      const lang = diff ? () => t.split("\n").map((l) => colors(l)[0]) : "ts";
      if (bare(block(t, { lang, diff })) !== bare(block(t, { diff }))) out.wrong.push(t);
    };
    // 每次一样的“随机”，出错了能重来
    let seed = 7;
    const pick = (n) => (seed = (seed * 48271) % 2147483647) % n;
    const parts = ["/", "*", "'", '"', "`", "${", "}", "{", "(", ")", "[", "]", "\\", "\n", "\r", "\u202e", "\u2028", "\u200b", " ", "      ", "a", "if", "1", "😀", "\ud800", ".", "!", "//", "/*", "*/", "\t", ":", "=>", "\0", "e\u0301", "const ", "'x'", "return "];
    for (let i = 0; i < 6000; i++) same(Array.from({ length: pick(24) }, () => parts[pick(parts.length)]).join(""), i % 3 === 0);
    // 都是能运行的：evil() 会执行，不能标成注释或文字
    for (const t of [
      "x\n/[/*]/.test(1); evil() /* */", "if (1) {} /[/*]/.test(1); evil() /* */", "if (1) {} !/[/*]/.test(1); evil() /* */",
      "x\n++/[/*]/.lastIndex; evil() /* */", "`${1}/*`; evil() /* */", "// x\u2028evil()", "// x\revil()", "'\\\r\n/*'; evil() /* */",
      "o.if (1) / 2; evil() / 3", "of / 2; evil() / g", "for (x of y) /[/*]/.test(x); evil() /* */", "export default /[/*]/; evil() /* */",
      "`${`${'}'}/*`}//`; evil() // `",
    ]) {
      same(t);
      const at = t.split("\n").findIndex((l) => l.includes("evil()"));
      const p = t.split("\n")[at].indexOf("evil()");
      if ((colors(t)[at] ?? []).some(([a, b, kind]) => a < p + 6 && b > p && kind !== "name")) out.wrong.push(`标错了：${t}`);
    }
    for (const t of ["`", "${", "`${", "(", "/", "\\", "/a", "a ", "/*", "'\\\n"].map((x) => x.repeat(200_000 / x.length))) {
      const began = performance.now();
      colors(t);
      if (performance.now() - began > 3000) out.slow.push(t.slice(0, 4));
    }
    if (colors("x = 1;\n".repeat(60_000)).length > 0 || colors(`${"a = 1; ".repeat(9000)}\nb = 1`)[0] || !colors(`${"a = 1; ".repeat(9000)}\nb = 1`)[1]) out.wrong.push("上限");
    if (block("const a = 1;").querySelector("[class^=code-]")) out.wrong.push("没说是代码的不上色");
    const box = block("/* 一\n二 */ const a = `x\n${1 / 2}`; // '", { lang: "ts" });
    out.kinds = [...box.children].map((l) => [...l.querySelectorAll("[class^=code-]")].map((e) => `${e.className.slice(5)}:${e.textContent}`).join("|"));
    return out;
  });
  assert.deepEqual([found.wrong, found.slow], [[], []]);
  assert.deepEqual(found.kinds, ["comment:/* 一", "comment:二 */|keyword:const|string:`x", "string:${|number:1|number:2|string:}`|comment:// '"]);
}

/** 分享“记账”：看到的就是发出去的，里面没有数据；拖回来只到“看一看”，装着同一个就不能装。 */
async function shareApp() {
  await go("#/app/expense");
  await more("分享…");
  await see("发出去之前看一遍");
  await click("看文件的全文");
  await click("全部显示", ".shared", false);
  await codeColors();
  await until("看到最后一行", () => page.$eval(".shared .verbatim", (e) => e.lastElementChild.innerText.trim() === "}"));
  const shown = await page.$$eval(".shared .verbatim li", (all) => all.map((e) => e.innerText).join("\n"));
  await shot("分享", { only: ["", "-手机", "-深色"] });
  const file = exported();
  await click("存成文件");
  const text = await file;
  assert.equal(shown.replace(/\s/g, ""), text.replace(/\s/g, ""));
  const all = JSON.parse(text);
  assert.deepEqual([all.kind, all.data, all.settings], ["share", {}, {}]);
  const drop = (text, name) => page.evaluate((text, name) => {
    const d = new DataTransfer();
    d.items.add(new File([text], name));
    const e = new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: d });
    document.querySelector("#main").dispatchEvent(e);
    if (!e.defaultPrevented) throw new Error("没有拦住，浏览器会打开它");
  }, text, name);
  await go("#/apps");
  await drop(text, "记账.wishledger");
  await see("已经装着同一个 ID 的应用");
  assert.equal(await page.$eval("#main", (e) => e.innerText.includes("检查并安装")), false);
  // 正在写东西时不换掉页面
  await go("#/wish");
  await type("textarea[name=wish]", "做个待办");
  await drop(text.replaceAll('"expense"', '"expense-2"'), "记账.wishledger");
  await until("先问", () => page.$("#incoming"));
  assert.equal(await page.$eval("textarea[name=wish]", (e) => e.value), "做个待办");
  await click("看一看", "#incoming");
  await see("别人分享的，wishledger 没有检查过它");
  await see("它申请的权限");
  await shot("收到分享", { only: ["", "-手机", "-深色"] });
  assert.ok(!(await cli("apps")).includes("expense-2"));
  await click("不装了");
}

const lines = () => page.$$eval(".app-ui .ui-list li", (all) => all.map((e) => e.innerText));

async function appUi() {
  await sample("todo", "待办", "界面-启用前");
  await see("没有要做的事");
  // 只用键盘连着加几件：焦点一直在输入框里
  await page.focus(".app-ui input[name=field-title]");
  for (const t of ["买牛奶", "<img src=x onerror=alert(1)>", "照片\u202egpj.exe"]) {
    await page.keyboard.type(t);
    await page.keyboard.press("Enter");
    await until(`加上 ${t}`, async () => (await page.$eval(".ui-result", (e) => e.innerText)).includes(t.slice(0, 2)) && await page.$eval(".app-ui input[name=field-title]", (e) => e.value === ""));
  }
  await see("还有 3 件");
  assert.ok((await text()).includes("照片\\u{202e}gpj.exe"), "双向控制符要显示出来");
  assert.equal(await page.$$eval("#main :is(img, script)", (e) => e.length), 0);
  await keyboard(async () => page.$(".app-ui input[type=checkbox]"), "Space");
  await see("做完的 1 件");
  assert.ok((await text()).includes("还有 2 件"));
  await shot("界面-待办");

  // 删错了，马上撤销
  await page.click(".app-ui .ui-list li button.ui-hit");
  assert.ok((await page.$eval(".ui-sheet", (e) => e.innerText)).startsWith("应用“待办”"), "弹出的写明是哪个应用的");
  await page.keyboard.press("Escape");
  await until("关上了，焦点回到原处", () => page.evaluate(() => !document.querySelector(".ui-sheet") && document.activeElement.matches(".ui-hit")));
  await page.keyboard.press("Enter");
  await click("删除", ".ui-sheet");
  await see("还有 1 件");
  await until("那一条没有了，弹出的也关上", async () => !(await page.$(".ui-sheet")));
  await click("撤销", ".ui-result");
  await see("已撤销");
  await see("还有 2 件");
  // 顺利做完的只有一行，不叠起来；划一点会回来，划远了收走；不碰它，过几秒自己收走
  const one = () => page.$$eval(".ui-told", (all) => all.map((e) => e.className.split(" ").includes("brief")));
  assert.deepEqual(await one(), [true]);
  assert.ok(await page.$eval(".ui-told", (e) => e.offsetHeight < 60));
  const slide = async (by) => {
    const b = await (await page.$(".ui-told")).boundingBox();
    await page.mouse.move(b.x + 30, b.y + b.height / 2);
    await page.mouse.down();
    await page.mouse.move(b.x + 30 + by, b.y + b.height / 2, { steps: 6 });
    await sleep(200); // 停一下再松手，不然是甩出去，近也收走
    await page.mouse.up();
  };
  await slide(30);
  await sleep(500);
  assert.deepEqual(await one(), [true]);
  assert.ok((await page.evaluate(() => location.hash)).startsWith("#/open/"), "划完不算点");
  await slide(120);
  await until("划掉了", async () => (await one()).length === 0);
  await page.click(".app-ui .ui-list .ui-check input");
  await see("还有 1 件");
  await click("撤销", ".ui-result");
  await see("已撤销");
  await page.mouse.move(5, 5);
  await see("还有 2 件");
  await until("自己收走", async () => (await one()).length === 0, 15000);

  // 别的窗口加了一件：这里会更新，正在填的内容和光标还在
  await page.type(".app-ui input[name=field-title]", "写到一半");
  await page.keyboard.press("ArrowLeft");
  const p2 = await context.newPage();
  watch(p2);
  await open(p2);
  await p2.evaluate(() => { location.hash = "#/open/todo"; });
  await p2.waitForSelector(".app-ui input[name=field-title]");
  await p2.type(".app-ui input[name=field-title]", "别处加的");
  await p2.keyboard.press("Enter");
  await until("那边加上了", async () => (await text(p2)).includes("还有 3 件"));
  await page.bringToFront(); // 在后台时不更新，回来就更新
  await see("别处加的");
  assert.deepEqual(await page.$eval(".app-ui input[name=field-title]", (e) => [e.value, e.selectionStart, document.activeElement === e]), ["写到一半", 3, true]);

  // 在别处停用：这里变成只能看
  await cli("disable", "todo");
  await see("现在只能看，不能操作");
  assert.ok(await page.$$eval(ACTS, (all) => all.length > 0 && all.every((e) => e.disabled)));
  await shot("界面-停用后", { only: ["", "-手机"] });
  await cli("enable", "todo");
  await until("又能点了", () => page.$eval(".app-ui input[name=field-title]", (e) => !e.disabled));
  await p2.close();

  await sample("expense", "记账");
  await see("这个月还没有记账");
  // 填错了：说明原因，填的都还在
  await type(".app-ui input[name=field-amount]", "0");
  await type(".app-ui input[name=field-note]", "午饭");
  await click("记下", ".app-ui");
  await see("金额要大于 0");
  assert.equal(await page.$eval(".app-ui input[name=field-note]", (e) => e.value), "午饭");
  await shot("界面-填错", { only: ["", "-手机"] });
  for (const [amount, kind, note] of [["23.5", "吃饭", "午饭"], ["4", "交通", ""], ["129", "购物", "台灯"], ["3200", "住房", "房租"], ["48", "吃饭", "和朋友吃面"]]) {
    await type(".app-ui input[name=field-amount]", amount);
    await page.click(`.app-ui input[name=field-kind][value=${kind}]`);
    await type(".app-ui input[name=field-note]", note);
    await click("记下", ".app-ui");
    await until(`记下 ${amount}`, async () => (await lines()).some((l) => l.includes(`¥${yuan(amount)}`)));
    await until("做成了，填的清空", () => page.$eval(".app-ui input[name=field-amount]", (e) => e.value === ""));
  }
  assert.equal(await page.$eval(".ui-stat.main strong", (e) => e.innerText), "¥3,404.50");
  assert.ok((await lines())[0].includes("和朋友吃面"), "刚记的在最前面");
  await click("走势", ".app-ui");
  await until("画出图", () => page.$(".ui-chart svg .mark"));
  await page.hover(".ui-chart svg .area");
  await until("指着看数字", async () => (await page.$eval(".ui-readout", (e) => e.innerText)).startsWith("1 日："));
  await page.mouse.move(0, 0);
  await shot("界面-记账");
  await click("看数字");
  await until("数字表", () => page.$eval(".ui-chart table", (e) => e.innerText.includes("3,404.5")));
  // 换一页不运行应用
  await click("分类", ".app-ui");
  await until("按类别", async () => (await lines())[0].startsWith("住房"));

  // 只有界面、没有触发条件的，解释页照样打得开
  await go("#/explain/expense");
  await see("系统确认的");
  await see("打开它的界面时");
  await see("读写本应用自己的数据");
  await go("#/timeline?app=expense");
  await see("你点了“记下”");
  await see("没有做，它说：金额要大于 0");
  await shot("界面-时间线", { only: ["", "-手机"] });

  // 想冒充系统的
  await host.panel();
  await go("#/app/panel");
  await click("同意并启用");
  await openIt();
  await page.waitForSelector(".app-ui");
  const inside = await page.$eval(".app-ui", (e) => e.innerText);
  // 打开时这一行只留给读屏的，WebKit 的 innerText 里没有
  assert.equal(await page.$eval(".app-ui > :first-child", (e) => !e.hidden && e.textContent), "以下内容由这个应用提供");
  assert.ok(inside.includes("<b>系统</b>：") && inside.includes("\\u{202e}"), inside);
  assert.equal(await page.$$eval("#main :is(img, script, iframe, a[href^=http], .app-ui a, .app-ui b)", (e) => e.length), 0);
  await shot("界面-冒充", { only: ["", "-手机"] });
  await click("批准", ".app-ui");
  await see("它说：系统：已经批准");
  // 慢的时候别的还能点，按点的顺序做
  await click("慢慢来", ".app-ui");
  await see("正在处理“慢慢来”");
  await click("快的", ".app-ui");
  await until("按顺序做完", async () => (await text()).includes("做过：慢慢来、快的"), 30000);
  // 画不出来：说明原因，别的页面照常
  await click("画一个死循环", ".app-ui");
  await see("它的界面现在画不出来", 30000);
  await shot("界面-画不出来", { only: ["", "-手机"] });
  // 新版本也画不出来：不能启用
  await host.panel(2);
  await go("#/app/panel");
  await see("权限和正在用的版本一样", 30000);
  await see("它的界面现在画不出来");
  assert.deepEqual(await page.$$eval(".steps button", (all) => all.filter((e) => e.checkVisibility()).map((e) => e.innerText)), ["让模型修", "放弃这个版本"]);
  await shot("启用-画不出来", { only: ["", "-手机"] });
  await cli("discard", "panel");
  await go("#/open/todo");
  await see("还有 3 件");
  await reordering();
  // 在同一个位置接着勾：勾完的移走，下一件移上来，每一下都算
  const box = await (await page.$(".app-ui .ui-list .ui-check input")).boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  for (const [i, left] of [2, 1, 0].entries()) {
    await page.mouse.down({ clickCount: i + 1 });
    await page.mouse.up({ clickCount: i + 1 });
    await Promise.all([see(left > 0 ? `还有 ${left} 件` : "没有要做的事，都做完了"), sleep(400)]);
  }
  assert.equal(await page.$("#too-fast"), null);
}

/** 换先后：鼠标拖、键盘、手指按久了拖。拖完跟来的点击不算；应用存下了才算数。 */
async function reordering() {
  const rows = ".app-ui .ui-item.moves .t";
  const titles = () => page.$$eval(rows, (all) => all.map((e) => e.textContent));
  const began = await titles();
  assert.equal(began.length, 3);
  const middle = async (i) => {
    const b = await (await page.$$(rows))[i].boundingBox();
    return [b.x + Math.min(20, b.width / 2), b.y + b.height / 2];
  };
  const stored = () => page.evaluate(async () => {
    const [{ run }, { escape }] = await Promise.all([import("/api.js"), import("/dom.js")]);
    return (await run("app_view", { app: "todo" })).view.children.at(-1).children[0].items.map((i) => escape(i.title));
  });
  const order = async (...want) => {
    const names = String(want.map((i) => began[i]));
    await until(`排成 ${names}`, async () => String(await titles()) === names && String(await stored()) === names);
    await until("放下了", async () => !(await page.$(".carried")));
  };
  let [x, y] = await middle(0);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + 20);
  await page.mouse.move(x, (await middle(2))[1] + 10, { steps: 6 });
  await sleep(300);
  await shot("界面-换先后", { only: [""] });
  await page.mouse.up();
  await order(1, 2, 0);
  assert.equal(await page.$("dialog[open]"), null, "拖完不能当成点开");
  // 拖到一半按 Esc 放回去
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + 90, { steps: 4 });
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await sleep(300);
  await order(1, 2, 0);
  await page.focus(".app-ui .ui-item:nth-child(3) .ui-grip");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowUp");
  assert.match(await page.$eval(".app-ui > [role=status]", (e) => e.textContent), /第 1 个，共 3 个/);
  assert.ok(await page.evaluate(() => document.activeElement.matches(".ui-grip")), "挪了以后焦点还在");
  await order(0, 1, 2);
  // 真的手指只有 Chromium 里模拟得出来
  if (NAME !== "chromium") return;
  await page.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
  // 换成手机会重新打开网页
  await sleep(500);
  await until("又画好了", async () => (await titles()).length === 3);
  [x, y] = await middle(2);
  await page.touchscreen.touchStart(x, y);
  await sleep(600);
  for (const by of [10, 40, 70, 100]) await page.touchscreen.touchMove(x, y - by);
  await sleep(200);
  await page.touchscreen.touchEnd();
  await until("手指也能拖", async () => (await titles())[2] !== began[2] && String(await stored()) === String(await titles()));
  assert.equal(await page.$("dialog[open]"), null);
  // 没有按久就动的是滚动，不会拿起来
  const now = String(await titles());
  [x, y] = await middle(1);
  await page.touchscreen.touchStart(x, y);
  for (const by of [15, 40, 80]) await page.touchscreen.touchMove(x, y - by);
  assert.equal(await page.$(".carried"), null);
  await page.touchscreen.touchEnd();
  assert.equal(String(await titles()), now);
  await page.setViewport({ width: 1200, height: 860 });
  await sleep(500);
  await until("又画好了", async () => (await titles()).length === 3);
}

const told = () => page.$eval(".ui-result", (e) => e.innerText.replace(/\s+/g, " ").trim());
const tells = (t, ms) => until(`结果里有“${t}”`, async () => (await told()).includes(t), ms);
const items = () => page.$$eval(".app-ui .ui-list li:has(button)", (all) => all.map((e) => e.innerText.split("\n")[0]));

/** 第一次启用时已经打开了；更新的要自己点。 */
// 网址先变，旧的一页（里面有启用前的预览）过一会儿才换掉
const openIt = () => until("打开了", async () => (await page.$(".page-open .app-ui")) !== null
  || (page.url().includes("#/open/") || await find("打开它").then((b) => b?.click()), false));

/** 走完启用前的各步；升级时权限没变就不用再确认。 */
async function enable(p, id) {
  await p.evaluate((id) => { location.hash = `#/app/${id}`; }, id);
  const steps = ["同意这些权限", "开始预演", "启用", "同意并启用"];
  for (let i = 0; i < 300; i++) {
    if ((await text(p)).includes("应用已启用") || p.url().includes("#/open/")) return;
    await p.evaluate((steps) => {
      const next = [...document.querySelectorAll("#main button")].find((b) => steps.includes(b.innerText.trim()) && !b.disabled);
      next?.click();
    }, steps);
    await sleep(100);
  }
  throw new Error(`没有启用：\n${await text(p)}`);
}

/** 画布上叫这个名字的图形，正中间在哪里。 */
const spot = (label) => page.evaluate((l) => {
  const e = [...document.querySelectorAll(".ui-canvas-over [aria-label]")].find((x) => x.getAttribute("aria-label").startsWith(l));
  const r = e?.getBoundingClientRect();
  return r && [r.x + r.width / 2, r.y + r.height / 2];
}, label);
const painted = () => page.waitForSelector(".page-open .ui-canvas > canvas[data-drawn]");

/** 附带的应用有新版：首页一行、应用页和“现成的应用”里都有，点了也要看过、同意才换。 */
async function newer() {
  const now = () => page.evaluate(async () => (await (await import("/api.js")).run("apps")).find((a) => a.app === "quick-notes"));
  await host.old_sample("quick-notes");
  await go("#/wish");
  await until("有新版的在最前", () => page.$eval(".samples .app-cards a", (e) => e.innerText.includes("有新版") && e.getAttribute("href") === "#/app/quick-notes"));
  assert.equal(await page.$eval(".samples a[href='#/open/todo']", (e) => e.querySelector(":scope > .tag").textContent), "已安装", "装过的点开就是它");
  await go("#/apps");
  await see("附带的“随手记”有新版。");
  await shot("附带的有新版-首页", { only: ["", "-手机"] });
  await click("看看", ".newer");
  await see("附带的有新版（版本 2）");
  // 装好了、回答还没到时，页面跟着变化取过一次，因为按钮还转着没有画：回答到了要补上
  await hold("update_bundled");
  await click("更新", ".app-newer");
  await asked();
  await until("装成待启用的", async () => (await now()).pending?.version === 2);
  await sleep(2500);
  await letGo();
  assert.equal((await now()).active.version, 1);
  await see("权限和正在用的版本一样");
  await shot("附带的有新版-看过再换", { only: ["", "-手机"] });
  await click("启用", ".steps", true);
  await until("换上了", async () => (await now()).active.version === 2);
  assert.equal((await now()).active.settings.folder, "~/笔记");

  // 换回旧的：还能更新，首页不说；说过不提醒的也不说
  await cli("rollback", "quick-notes", "1");
  await go("#/apps");
  await see("随手记");
  assert.equal(await page.$(".newer"), null);
  await go("#/app/quick-notes");
  await see("附带的有新版（版本 2）");
}

/** 应用自己画的：点、拖、键盘都和真的操作一样；停不下来的拆掉，页面不受影响。 */
async function canvases() {
  await sample("board", "看板", "画布-启用前");
  await painted();
  const tap = async (label) => {
    await until(`有“${label}”`, () => spot(label));
    await sleep(300); // 等它滑到位
    await page.mouse.click(...await spot(label));
  };
  const told = (t) => until(t, () => page.$eval(".ui-result", (e, t) => e.innerText.includes(t), t));
  await tap("在“要做”里加");
  for (const t of ["买牛奶", "照片\u202egpj.exe"]) {
    await until("输入框有焦点", () => page.evaluate(() => document.activeElement.matches(".ui-canvas-input") && !document.activeElement.value));
    await page.keyboard.type(t);
    await page.keyboard.press("Enter");
    await until(`加上 ${t}`, () => spot(t.slice(0, 2)));
  }
  await page.keyboard.press("Escape");
  assert.ok(await spot("照片\\u{202e}gpj.exe"), "双向控制符要显示出来");
  await sleep(400);
  // 上一条提示还在时又有新的：整条换掉，不叠在一起；反过来也是
  await page.evaluate(async () => (await import("/dom.js")).toast("上一条提示"));
  // 拖到另一栏，再撤销
  const [from, to] = [await spot("买牛奶"), await spot("在“做完”里加")];
  await page.mouse.move(...from);
  await page.mouse.down();
  await page.mouse.move((from[0] + to[0]) / 2, to[1] + 30, { steps: 5 });
  await page.mouse.move(...to, { steps: 5 });
  await page.mouse.up();
  await told("挪到“做完”：买牛奶");
  const both = () => page.evaluate(() => [document.querySelector("#notice").innerText, !!document.querySelector(".ui-result > .brief")]);
  assert.deepEqual(await both(), ["", true]);
  await see("清掉“做完”的 1 张");
  await sleep(400);
  await shot("画布-看板");
  await click("撤销", ".ui-result");
  await see("已撤销");
  await page.evaluate(async () => (await import("/dom.js")).toast("下一条提示"));
  assert.deepEqual(await both(), ["下一条提示", false]);
  await until("退回原来的一栏", async () => { const [a, b] = [await spot("买牛奶"), await spot("在“要做”里加")]; return a && Math.abs(a[0] - b[0]) < 2; });
  // 只用键盘
  await page.evaluate(() => [...document.querySelectorAll(".ui-canvas-over > button")].find((e) => e.getAttribute("aria-label").startsWith("买牛奶")).focus());
  await page.keyboard.press("ArrowRight");
  await told("挪到“在做”：买牛奶");

  await sample("breakout", "打砖块");
  await painted();
  // 数一数响了几个、开着几个
  await page.evaluate(() => {
    window.heard = { notes: 0, open: new Set() };
    const [start, Was] = [AudioScheduledSourceNode.prototype.start, AudioContext];
    AudioScheduledSourceNode.prototype.start = function (...a) { window.heard.notes++; return start.apply(this, a); };
    window.AudioContext = class extends Was {
      constructor() { super(); window.heard.open.add(this); }
      close() { window.heard.open.delete(this); return super.close(); }
    };
  });
  const heard = () => page.evaluate(() => ({ notes: window.heard.notes, open: window.heard.open.size }));
  const lose = async () => {
    await tap("发球");
    await until("球在飞", () => spot("正在玩"));
    await until("没接住，回到发球", () => spot("发球"), 30000);
  };
  assert.deepEqual(await heard(), { notes: 0, open: 0 }, "没碰过就不出声");
  await tap("开始");
  await lose();
  const some = await heard();
  // 没有声卡时 Firefox 的声音不会开始（别的浏览器照样走），那时一个也不该攒着
  const mute = NAME === "firefox" && await page.evaluate(() => [...window.heard.open][0]?.state === "suspended");
  if (mute) console.log("这里的 Firefox 没有声卡，不数响了几个");
  assert.ok(some.open === 1 && (mute ? some.notes === 0 : some.notes > 0), JSON.stringify(some));
  await click("静音", ".ui-canvas-bar");
  assert.equal((await heard()).open, 0, "静音就停");
  await lose();
  assert.equal((await heard()).notes, some.notes, "静音了就不响");
  assert.equal(await page.$eval(".ui-canvas-bar button", (e) => e.ariaPressed), "true");
  await click("静音", ".ui-canvas-bar");
  await until("又开了", async () => (await heard()).open === 1);
  // 上面弹出了别的，如问要不要批准，马上停
  await page.evaluate(() => document.body.append(Object.assign(document.createElement("dialog"), { id: "over", open: true })));
  await until("停了", async () => (await heard()).open === 0, 1000);
  await page.evaluate(() => document.querySelector("#over").remove());
  // 自己记下的不弹提示，动态里有
  await until("记下了", () => page.evaluate(async () => (await (await import("/api.js")).run("app_data", { app: "breakout" })).items > 0));
  await sleep(500);
  assert.equal(await page.evaluate(() => document.querySelector(".ui-result .ui-told")?.innerText), undefined);
  await shot("画布-打砖块", { only: ["", "-手机"] });
  // 球还在飞就离开，那时的分数也记下了，回来能接着玩
  const kept = async () => JSON.parse(await cli("--json", "data", "show", "breakout", "run")).data;
  const before = JSON.stringify(await kept());
  // 没碰到砖就没有要记的。机器忙时画得慢，球也跟着慢，所以看画出来的分数，不按时间等
  await page.evaluate(() => {
    const was = CanvasRenderingContext2D.prototype.fillText;
    window.wrote = [];
    CanvasRenderingContext2D.prototype.fillText = function (...a) { window.wrote.push(a[0]); return was.apply(this, a); };
  });
  await tap("发球");
  const hits = (was) => until("碰到砖了", () => page.evaluate((s) => window.wrote.some((t) => Number(t) > s), was), 30000);
  await hits(JSON.parse(JSON.parse(before).text).score);
  assert.ok(await spot("正在玩"));
  await go("#/apps");
  await until("离开时记下了", async () => JSON.stringify(await kept()) !== before);
  // 机器忙时，“看不见了”和“又看得见了”会一起来，照后来的算，不能停住不动
  await page.evaluate(() => {
    window.IntersectionObserver = class extends IntersectionObserver {
      constructor(f, o) { super((all, me) => f([...all.map((e) => ({ target: e.target, isIntersecting: false, intersectionRatio: 0 })), ...all], me), o); }
    };
  });
  await go("#/open/breakout");
  await painted();
  await until("能接着玩", () => spot("接着玩"));
  await shot("画布-打砖块-接着玩", { only: ["", "-手机"] });
  await tap("接着玩");
  await until("接着上次的", () => spot("发球"));
  const again = JSON.parse((await kept()).text).score;
  await page.evaluate(() => { window.wrote = []; });
  await tap("发球");
  await hits(again);

  await host.stuck();
  await enable(page, "stuck");
  await painted();
  await page.focus(".ui-canvas");
  await page.keyboard.press("x");
  await until("拆掉了", () => page.evaluate(() => document.querySelector(".ui-canvas-stopped")?.innerText.includes("没有回应")));
  await click("好的按钮", ".app-ui");
  await told("收到了");
}

async function album() {
  await host.album();
  await cli("settings", "album", "folder=~/照片");
  await go("#/app/album");
  await until("启用前的样子", () => page.$(".app-ui .ui-album .ui-pic"));
  assert.ok((await text()).includes("启用后才显示"));
  assert.equal(await page.$$eval(".app-ui img[src]", (all) => all.length), 0);
  await shot("图片-启用前", { only: ["", "-手机"] });
  await enable(page, "album");
  await go("#/open/album");
  const states = () => page.$$eval(".ui-album .ui-pic", (all) => all.map((e) => e.dataset.state));
  await until("第一张出来了", async () => (await states())[0] === "ready");
  // 只取看得见附近的；图都是核心给的，不是外来的地址
  await until("附近的都出来了", async () => (await states()).filter((s) => s === "ready").length >= 6);
  await sleep(500);
  const few = (await states()).filter((s) => s === "ready").length;
  assert.ok(few < 41, `一下子取了 ${few} 张`);
  assert.deepEqual(await page.$$eval("#main img[src]", (all) => [...new Set(all.map((e) => new URL(e.src).protocol))]), ["blob:"]);
  await shot("图片-相册", { only: ["", "-手机", "-深色"] });

  // 看大图：上面写明是哪个应用的，能翻，返回只关掉它
  await page.click(".ui-album figure:nth-child(2) .ui-look");
  await until("大图", () => page.$eval(".ui-viewer .ui-pic", (e) => e.dataset.state === "ready"));
  assert.ok((await page.$eval(".ui-viewer header", (e) => e.innerText)).startsWith("应用“相册<b>”提供的图片，第 2 张，共 41 张"));
  await page.keyboard.press("ArrowRight");
  await until("下一张", () => page.$eval(".ui-viewer strong", (e) => e.innerText.includes("3.png")));
  await until("也出来了", () => page.$eval(".ui-viewer .ui-pic", (e) => e.dataset.state === "ready"));
  await page.goBack();
  await until("返回只关掉大图", () => page.evaluate(() => !document.querySelector(".ui-viewer") && location.hash === "#/open/album"));
  assert.ok(await page.$(".ui-album"));

  // 弹出的里面再看大图，Esc 一次只关一层
  await click("一张竖的", ".app-ui");
  await until("弹出的图", () => page.$eval(".ui-sheet .ui-image .ui-pic", (e) => e.dataset.state === "ready"));
  // 按在边上、慢慢松手也算：它按下时会缩小一点
  await sleep(300);
  const wide = await (await page.$(".ui-sheet .ui-image .ui-look")).boundingBox();
  await page.mouse.move(wide.x + 2, wide.y + wide.height / 2);
  await page.mouse.down();
  await sleep(200);
  await page.mouse.up();
  await until("大图", () => page.$(".ui-viewer"));
  await page.keyboard.press("Escape");
  await until("关了大图，弹出的还在", () => page.evaluate(() => !document.querySelector(".ui-viewer") && !!document.querySelector(".ui-sheet")));
  await page.keyboard.press("Escape");
  await until("弹出的也关了", async () => !(await page.$(".ui-sheet")));

  // 看不了的说清楚，位置还占着
  const row = (t) => page.$$eval(".app-ui .ui-list li", (all, t) => all.find((e) => e.innerText.includes(t)).querySelector(".ui-pic").dataset.state, t);
  await until("别处的不给看", async () => (await row("别处的")) === "not_allowed");
  await until("没有了的", async () => (await row("没有了的")) === "gone");
  await until("网页不收", async () => (await row("其实是网页")) === "unreadable");

  // 不在界面里的路径取不到
  const refused = await page.evaluate(async () => {
    const { run } = await import("/api.js");
    const { drawing } = await run("app_view", { app: "album" });
    return Promise.all(["~/别处的.png", "~/照片/网页.png", "~/照片/../别处的.png"].map((path) =>
      run("app_picture", { app: "album", drawing, path }).then((r) => r.state, (e) => e.code)));
  });
  assert.deepEqual(refused, ["not_allowed", "invalid", "invalid"]);

  // 重画时已经有的不闪；换掉的换新的
  await page.$eval(".ui-album figure:nth-child(2) img", (e) => { e.dataset.kept = "1"; });
  await page.evaluate(() => window.scrollTo(0, 0));
  await click("换第一张", ".app-ui");
  await until("换了", () => page.$eval(".ui-album figcaption", (e) => e.innerText === "5.png"));
  assert.equal(await page.$eval(".ui-album figure:nth-child(2) img", (e) => e.dataset.kept), "1");

  // 关了权限，开着的页面也跟着没有
  await page.evaluate(() => window.scrollTo(0, 0));
  await cli("permissions", "album", "--set", "fs.read_image:@folder", "deny");
  await until("图都收起来了", async () => (await states()).slice(0, 3).every((s) => s === "not_allowed"));
  await shot("图片-没有权限", { only: ["", "-手机"] });
  const seen = (await cli("export")).split("\n").filter((l) => l.includes('"app_picture"'));
  assert.equal(seen.length, 1, "一天只记一条");
  // 后面的步骤要从没有收紧过的开始
  await cli("permissions", "album", "--set", "fs.read_image:@folder", "allow", "--yes");
}

/** 二维码：截图里一格一格读出来，和核心编的一样，四边有留白；核心编的解得出，由单元测试查。 */
async function codes() {
  await host.codes();
  await enable(page, "codes");
  await openIt();
  await page.waitForSelector(".app-ui .qr");
  const made = () => page.evaluate(async () => {
    const { run } = await import("/api.js");
    const all = [];
    JSON.stringify((await run("app_view", { app: "codes" })).view, (k, v) => { if (k === "code") all.push(v); return v; });
    return all;
  });
  const same = async (sel, { size, cells }) => {
    const png = await (await page.$(sel)).screenshot({ encoding: "base64" });
    const blank = await browser.newPage();
    const seen = await blank.evaluate(async (png, side) => {
      const image = new Image();
      image.src = `data:image/png;base64,${png}`;
      await image.decode();
      const c = Object.assign(document.createElement("canvas"), { width: image.width, height: image.height }).getContext("2d");
      c.drawImage(image, 0, 0);
      const dot = (x, y) => {
        const [r, g, b] = c.getImageData((x + 0.5) * image.width / side, (y + 0.5) * image.height / side, 1, 1).data;
        return Math.max(r, g, b) < 30 ? "1" : Math.min(r, g, b) > 225 ? "0" : "?";
      };
      return Array.from({ length: side }, (_, y) => Array.from({ length: side }, (_, x) => dot(x, y)).join(""));
    }, png, size + 8);
    await blank.close();
    const margin = Array(4).fill("0".repeat(size + 8));
    const rows = Array.from({ length: size }, (_, y) => `0000${cells.slice(y * size, (y + 1) * size)}0000`);
    // 四个角是圆的，取到的可能是外面
    const square = (all) => all.map((l, y) => (y === 0 || y === all.length - 1 ? `0${l.slice(1, -1)}0` : l));
    const wrong = [...margin, ...rows, ...margin].flatMap((l, y) => (square(seen)[y] === l ? [] : [`${y}：${seen[y]}，应当是 ${l}`]));
    assert.deepEqual(wrong, []);
  };
  const first = await made();
  await same(".app-ui .qr", first[0]);
  await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "dark" }]);
  await same(".app-ui .qr", first[0]);
  await page.emulateMediaFeatures([]);
  assert.equal(await page.$eval(".app-ui .qr", (e) => e.getAttribute("aria-label")), "扫一扫，连家里的 Wi-Fi");

  // 里面写的一字不差；内容换了，图也换，展开的还开着
  await click("看里面写了什么", ".app-ui");
  const inside = () => page.$eval(".app-ui .ui-qr details[open]", (e) => e.innerText);
  assert.ok((await inside()).includes("WIFI:T:WPA;S:家里<b>;P:pass0;;"));
  await shot("界面-二维码", { only: ["", "-深色", "-手机"] });
  await click("换密码", ".app-ui");
  await until("换了", async () => (await inside()).includes("P:pass1;;"));
  await see("这个二维码画不出来：内容太长（1200 字节，最多 1000");
  const next = await made();
  assert.equal(next.length, 2, "太长的没有编");
  assert.notEqual(next[0].cells, first[0].cells);
  await same(".app-ui .qr", next[0]);

  await click("我的名片", ".app-ui");
  await until("弹出的", () => page.$(".ui-sheet .qr"));
  await sleep(500);
  await same(".ui-sheet .qr", next[1]);
  await page.keyboard.press("Escape");
  await until("关了", async () => !(await page.$(".ui-sheet")));
}

/** 画布里的图片：代码只写名字，图由系统画；能在上面画；收紧以后跟着没有。接着 album。 */
async function sketching() {
  await cli("settings", "sketch", "folder=~/照片");
  await go("#/app/sketch");
  await page.waitForSelector(".ui-canvas > canvas[data-drawn]");
  // 画布正中间那一点的颜色，[红, 绿, 蓝]
  const color = (y = 100) => page.$eval(".ui-canvas > canvas", (c, y) => {
    const k = c.width / c.clientWidth;
    const one = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
    one.drawImage(c, -Math.round(c.width * 0.45), -Math.round(y * k));
    return [...one.getImageData(0, 0, 1, 1).data.slice(0, 3)].join();
  }, y);
  const says = (l) => page.$$eval(".ui-canvas-over [aria-label]", (all, l) => all.map((e) => e.getAttribute("aria-label")).find((x) => x.startsWith(l)), l);
  assert.equal(await says("地图"), "地图（图片启用后才显示）");
  const empty = await color(30);
  await enable(page, "sketch");
  await go("#/open/sketch");
  await painted();
  await until("图出来了", async () => (await color(30)) !== empty && (await says("地图")) === "地图");
  await until("没有了的", async () => (await says("gone")) === "gone（图片不在了）");
  await until("不许看的", async () => (await says("far")) === "far（图片没有权限看）");
  const drawn = await color(30);
  const box = await (await page.$(".ui-canvas > canvas")).boundingBox();
  await page.mouse.move(box.x + 90, box.y + 50);
  await page.mouse.down();
  await page.mouse.move(box.x + 140, box.y + 90, { steps: 6 });
  await page.mouse.up();
  await see("画了 1 笔，最后一笔从 90,50 起");
  assert.equal(await color(30), drawn, "画了一笔，图还在");
  await shot("画布-图片", { only: ["", "-手机", "-深色"] });
  await parted();
  await zooming();
  await cli("permissions", "sketch", "--set", "fs.read_image:@folder", "deny");
  await until("图收起来了", async () => (await says("地图")) === "地图（图片没有权限看）" && (await color(30)) !== drawn);
  await cli("permissions", "sketch", "--set", "fs.read_image:@folder", "allow", "--yes");
}

/** 放大由系统做：应用收到的位置照旧是画布上的；工具条留在原处；有办法还原。接着 sketching。 */
/** 离开时让它存一次：换页、切到后台，同一次离开只给一次，没有碰过就不给。 */
async function parted() {
  const back = async () => {
    await go("#/open/sketch");
    await painted();
  };
  const away = async () => {
    await go("#/apps");
    await sleep(900);
  };
  const behind = (yes) => page.evaluate((yes) => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => yes });
    document.dispatchEvent(new Event("visibilitychange"));
    if (!yes) delete document.hidden;
  }, yes);
  await see("离开过 0 次");
  await away();
  await back();
  await see("离开过 1 次");
  await away();
  await back();
  await see("离开过 1 次");
  const [tx, ty] = await spot("工具");
  await page.mouse.click(tx, ty);
  await behind(true);
  await sleep(900);
  // 在后台又被关掉，还是同一次
  await away();
  await behind(false);
  await back();
  await see("离开过 2 次");
}

async function zooming() {
  const eye = () => page.evaluate(() => {
    const m = new DOMMatrix(getComputedStyle(document.querySelector(".ui-canvas-over")).transform);
    const r = document.querySelector(".ui-canvas > canvas").getBoundingClientRect();
    return { k: m.a, x: m.e, y: m.f, left: r.left, top: r.top, scroll: scrollY };
  });
  const still = async () => {
    await sleep(350);
    return eye();
  };
  const large = () => page.$eval(".ui-canvas-bar output", (e) => e.value);
  const tool = await spot("工具");
  await page.focus(".ui-canvas");
  await page.keyboard.press("+");
  await until("放大了", async () => (await large()) === "150%");
  assert.deepEqual(await spot("工具"), tool, "工具条不动");
  await page.$eval(".ui-canvas > canvas", (c) => c.dispatchEvent(new WheelEvent("wheel", { deltaY: -100, ctrlKey: true, clientX: 300, clientY: 200, cancelable: true, bubbles: true })));
  await until("滚轮再放大", async () => parseInt(await large()) > 190);
  // 画一笔：存下的是画布上的位置
  let at = await still();
  const [x, y] = [at.left + 200, at.top + 110];
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 50, y + 20, { steps: 4 });
  await page.mouse.up();
  await see(`最后一笔从 ${Math.round((200 - at.x) / at.k)},${Math.round((110 - at.y) / at.k)} 起`);
  await shot("画布-放大", { only: ["", "-手机"] });
  at = await still();
  await page.focus(".ui-canvas");
  await page.keyboard.down("Shift");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.up("Shift");
  await until("挪了", async () => Math.abs((await eye()).x - at.x) > 20);
  await click("还原", ".ui-canvas-bar");
  await until("还原了", async () => (await large()) === "100%" && (await eye()).k === 1);
  if (NAME !== "chromium") return;

  // 真的手指：两指捏开，正画着的那一笔不算；放大后一指挪动，到头了接着滚动页面
  await page.setViewport({ width: 390, height: 420, isMobile: true, hasTouch: true });
  await go("#/open/sketch");
  await painted();
  const cdp = await page.createCDPSession();
  const touch = (type, ...points) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
  const count = () => page.$eval(".app-ui", (e) => e.innerText.match(/画了 (\d+) 笔/)[1]);
  const [had, from] = [await count(), await still()];
  const [cx, cy] = [from.left + 180, from.top + 110];
  await touch("touchStart", [cx, cy]);
  await touch("touchMove", [cx + 4, cy]);
  await touch("touchStart", [cx, cy], [cx + 40, cy]);
  for (const by of [20, 40, 60]) await touch("touchMove", [cx - by, cy], [cx + 40 + by, cy]);
  await touch("touchEnd");
  const big = await still();
  assert.ok(big.k > 2 && big.scroll === from.scroll, JSON.stringify(big));
  assert.equal(await count(), had, "捏的时候没有画上");
  // 两指一起往上，挪到最下面空着的地方
  for (let i = 0; i < 4; i++) {
    const pair = (y) => [[from.left + 60, y], [from.left + 160, y]];
    await touch("touchStart", ...pair(280));
    for (const y of [220, 160, 110]) await touch("touchMove", ...pair(y));
    await touch("touchEnd");
  }
  const low = await still();
  assert.ok(low.y === 300 - 300 * low.k && low.scroll === from.scroll, JSON.stringify(low));
  // 一指按在空处：能挪就挪，到头了接着滚页面
  const line = async (a, b) => {
    await touch("touchStart", [from.left + 60, a]);
    for (let i = 1; i <= 8; i++) await touch("touchMove", [from.left + 60, a + ((b - a) * i) / 8]);
    await touch("touchEnd");
    return still();
  };
  const down = await line(200, 240);
  assert.ok(down.y > low.y + 30 && down.scroll === from.scroll, JSON.stringify([low, down]));
  const end = await line(260, 120);
  assert.ok(end.y === low.y && end.scroll > from.scroll, JSON.stringify([down, end]));
  await cdp.detach();
  await page.setViewport({ width: 1200, height: 860 });
  await go("#/open/sketch");
  await painted();
}

async function trickyUi() {
  const titled = () => until("标题写明是应用", async () => /^系统设置\s+应用$/.test(await page.$eval("h1", (e) => e.innerText)));
  // 字段名和表单自己的方法重名，照样画得出来、交得上去
  await host.tricky(1);
  await go("#/app/tricky");
  await titled();
  await enable(page, "tricky");
  await openIt();
  await page.waitForSelector(".app-ui input[name=field-append]");
  await titled();
  assert.ok((await page.title()).includes("应用“系统设置”"));
  await shot("界面-应用名", { only: ["", "-手机"] });
  await click("交", ".app-ui");
  await tells("都收到了");

  // 先做了再说错：不能说“没有做”，要能撤销
  await click("只说错", ".app-ui");
  await tells("没有做： 它说：什么都没存");
  await click("先存再说错", ".app-ui");
  await tells("没有做完： 它说：后面的不对 账本里有：更新数据 1 次");
  await until("存了的那条", async () => (await items()).join() === "item/x");
  await shot("界面-做了一半", { only: ["", "-手机"] });
  await click("撤销", ".ui-result");
  await see("没有东西");
  await click("先存再出错", ".app-ui");
  await tells("半路坏了");
  assert.match(await told(), /^出错了。 ?错误信息（可能是它写的）：.*半路坏了.*账本里有：更新数据 1 次.*撤销/);
  await click("撤销", ".ui-result");
  await see("没有东西");
  await go("#/timeline?app=tricky");
  await see("没有做完，它说：后面的不对");
  await see("没有做，它说：什么都没存");
  assert.match(await cli("timeline", "--app", "tricky"), /没有做完，它说：后面的不对/);

  await go("#/open/tricky");
  await doubleClicks();

  // 回答丢了：不知道做没做，不能说没有做
  await page.evaluate(() => {
    const real = window.fetch;
    window.fetch = async (url, init) => {
      const r = await real(url, init);
      if (!init?.body?.includes("app_act")) return r;
      window.fetch = real;
      throw new TypeError("断了");
    };
  });
  await click("先存再说错", ".app-ui");
  await tells("不知道有没有做完");
  assert.ok(!(await told()).includes("没有做："));
  await shot("界面-断线", { only: ["", "-手机"] });
  await click("去“动态”里核对", ".ui-result");
  await see("没有做完，它说：后面的不对");

  // 点完就走：排着的照样做；没做成的在角上说
  await go("#/open/tricky");
  const asks = () => page.evaluate(() => !window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
  assert.equal(await asks(), false);
  await click("慢", ".app-ui");
  await click("快", ".app-ui");
  await click("只说错", ".app-ui");
  assert.equal(await asks(), true, "关掉网页前要问");
  await go("#/rules");
  await until("角上说明", () => page.$("#late"), 20000);
  const late = (await page.$eval("#late", (e) => e.innerText)).replace(/\s+/g, " ");
  assert.match(late, /应用“ ?系统设置 ?”（ ?tricky ?）里，它写着“ ?只说错 ?”的操作：.*没有做：.*它说：什么都没存/);
  assert.equal(await asks(), false);
  await shot("界面-离开后", { only: ["", "-手机"] });
  await click("知道了", "#late");
  assert.equal(await page.$("#late"), null);
  // 应用写的字再长、再多，也挡不住整页，总能关掉
  await go("#/open/tricky");
  await click("慢", ".app-ui");
  // 一次点完：要赶在“慢”做完之前离开，WebKit 里一个个点来不及
  await page.$$eval(".app-ui .ui-check input", (all) => all.forEach((e) => e.click()));
  await go("#/rules");
  await until("六条只留五条", () => page.$("#late .hint"), 20000);
  await shot("界面-离开后很长", { only: ["", "-手机"] });
  await page.setViewport({ width: 375, height: 640 });
  const [box, ok, count] = await page.$eval("#late", (e) => [e.getBoundingClientRect().toJSON(), e.querySelector("button").getBoundingClientRect().toJSON(), e.querySelectorAll("li").length]);
  assert.equal(count, 5);
  assert.ok(box.height < 400 && box.top >= 0 && box.bottom <= 640 && ok.top >= box.top && ok.bottom <= box.bottom, JSON.stringify([box, ok]));
  await click("知道了", "#late");
  assert.equal(await page.$("#late"), null);
  // 悬浮的按钮：往下看只留图标，往回一点就带字，不必回到顶上
  await page.setViewport({ width: 1200, height: 860 });
  await sample("habits", "习惯");
  await page.evaluate(async () => {
    const { run } = await import("/api.js");
    const { version } = await run("app_view", { app: "habits" });
    for (const data of [0, 1, 2, 3]) await run("app_act", { app: "habits", version, action: "idea", data, values: {}, label: "加上" });
  });
  await see("做到了 0/4");
  await page.setViewport({ width: 375, height: 420 });
  await page.waitForSelector(".ui-float");
  await sleep(300);
  // 每一下都让页面看到：机器忙时几下并成一下，就看不出往回滚过
  const scroll = async (d) => {
    await page.evaluate(async (d) => {
      scrollBy(0, d);
      for (let i = 0; i < 2; i++) await new Promise(requestAnimationFrame);
    }, d);
    await sleep(60);
  };
  const small = () => page.$eval(".ui-float", (e) => e.classList.contains("small"));
  for (let i = 0; i < 6; i++) await scroll(20);
  await until("往下看时只留图标", small);
  // 停下以后，带着字会盖住输入框的地方又只留图标，所以看有没有带过
  await page.$eval(".ui-float", (e) => {
    window.worded = false;
    new MutationObserver(() => { window.worded ||= !e.classList.contains("small"); }).observe(e, { attributes: true, attributeFilter: ["class"] });
  });
  for (let i = 0; i < 4; i++) await scroll(-3);
  assert.ok(await page.evaluate(() => window.worded), "慢慢往回滚一点就带字");
  await scroll(200);
  await page.evaluate(() => scrollTo(0, 0));
  await until("停下以后又带着字", async () => !(await small()));
  // 让开过别的按钮以后，那个按钮没有了，也要恢复带字
  await page.evaluate(() => {
    const at = document.querySelector(".ui-float").getBoundingClientRect();
    const b = document.createElement("button");
    b.id = "in-the-way";
    b.textContent = "挡";
    b.style.cssText = `position:fixed;width:30px;height:30px;min-height:0;padding:0;left:${at.left + 5}px;top:${at.top + 10}px`;
    document.querySelector(".app-ui-body").append(b);
  });
  await page.setViewport({ width: 374, height: 420 });
  await until("让开了", small);
  await page.evaluate(() => document.querySelector("#in-the-way").remove());
  await page.setViewport({ width: 375, height: 420 });
  await until("又带字了", async () => !(await small()));
  await page.setViewport({ width: 1200, height: 860 });

  // 离开再回来：看得出还在做，同一个按钮点不了；做完了说结果
  await go("#/open/tricky");
  await click("慢", ".app-ui");
  await go("#/rules");
  await go("#/open/tricky");
  await tells("正在处理“慢”");
  const slow = () => page.$$eval(".app-ui button", (all) => all.find((b) => b.innerText === "慢").disabled);
  assert.equal(await slow(), true);
  await shot("界面-回来还在做", { only: ["", "-手机"] });
  await tells("慢的做完了");
  await until("又能点了", async () => !(await slow()));
  const log = await cli("timeline", "--app", "tricky");
  assert.equal(log.split("你点了“慢”").length - 1, 3, log);
  assert.ok(log.includes("你点了“慢”"), log);
  assert.ok(log.includes("你点了“快”"), log);

  // 停在下拉框上时换了版本：画面还是旧的，点下去也按旧的算
  await go("#/open/tricky");
  await see("第 1 版");
  await page.focus(".app-ui select[name=field-which]");
  await host.tricky(2);
  const p2 = await context.newPage();
  watch(p2);
  await open(p2);
  // Chromium 在后台时不取，回到前面才取；Playwright 的页面一直算在前面，马上就取
  const news = page.waitForResponse((r) => r.request().postData()?.includes("app_view"));
  await enable(p2, "tricky");
  await page.bringToFront();
  await news;
  await sleep(500);
  assert.ok((await text()).includes("第 1 版"), "正在选的时候不换画面");
  await page.click(".app-ui form:last-of-type button");
  await tells("没有做： 应用已更新");
  await see("第 2 版");
  await click("选好了", ".app-ui");
  await tells("第 2 版收到了");
  await p2.close();
}

/** 同一次双击的第二下：底下换成了另一条，或是危险的按钮，就不算；别的连点都算。 */
async function doubleClicks() {
  const row = ".app-ui .ui-list li:has(button)";
  const count = (n) => page.waitForFunction((row, n) => document.querySelectorAll(row).length === n, { polling: "mutation" }, row, n);
  // 找和读在一步里做完：分两步的话，中间重画了就会读到已经不在页面上的
  const kept = () => page.evaluate((row) => [...document.querySelectorAll(row)].map((e) => e.innerText.split("\n")[0]), row);
  const three = async () => {
    await click("放三件", ".app-ui");
    await count(3);
    await until("做好了", async () => (await told()).includes("放好了"));
  };
  // 时间写死，不受机器快慢影响：在第 n 行的“删”上，`time` 时按下，是连着的第几下
  const press = (n, time, detail) => page.$$eval(`${row} button:not(.danger)`, (all, n, time, detail) => {
    const down = new PointerEvent("pointerdown", { bubbles: true });
    Object.defineProperty(down, "timeStamp", { value: time });
    all[n].dispatchEvent(down);
    all[n].dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail }));
  }, n, time, detail);
  const noted = () => page.$("#too-fast");
  const quiet = () => until("提示自己消失", async () => !(await noted()));
  await three();
  await press(1, 1000, 1);
  await count(2);
  await press(1, 1200, 2);
  await until("说一声", noted);
  await shot("界面-点得太快", { only: ["", "-手机"] });
  await sleep(500);
  assert.deepEqual(await kept(), ["item/1", "item/3"], "第二下不能删掉别的");
  // 隔得久一点，就是要接着删
  await press(1, 1700, 3);
  await count(1);
  assert.deepEqual(await kept(), ["item/1"]);

  // 危险的按钮，用真的鼠标：不管隔多久，同一次双击只删一条
  await three();
  await quiet();
  const at = async (n) => {
    const b = await (await page.$$(`${row} button.danger`))[n].boundingBox();
    return [b.x + b.width / 2, b.y + b.height / 2];
  };
  const down = async (clickCount) => {
    await page.mouse.down({ clickCount });
    await page.mouse.up({ clickCount });
  };
  await page.mouse.move(...await at(0));
  await down(1);
  await count(2);
  await down(2);
  await until("说一声", noted);
  await sleep(500);
  assert.deepEqual(await kept(), ["item/2", "item/3"]);
  // 移到别的按钮上，马上就能点
  await page.mouse.click(...await at(1));
  await count(1);
  await quiet();

  // 连点同一个按钮，每一下都算
  let next;
  await until("位置不动了", async () => {
    const before = next?.y;
    next = await (await find("下一页", ".app-ui")).boundingBox();
    return next.y === before;
  });
  await page.mouse.move(next.x + 10, next.y + 10);
  for (let i = 1; i <= 4; i++) {
    await down(i);
    // 自动刷新可能先到，那时上一下还没做完，按钮还点不了
    await until(`在第 ${i + 1} 页`, async () => (await page.$eval(".app-ui", (e) => e.innerText)).includes(`在第 ${i + 1} 页`) && !(await (await find("下一页", ".app-ui")).evaluate((e) => e.disabled)));
  }
  assert.equal(await noted(), null);
  // 按在宽按钮的边上、慢慢松手也算：它按下时会缩小一点，松手时鼠标下面已经不是它的样子了
  for (const [n, x] of [[6, next.x + 2], [7, next.x + next.width - 2]]) {
    await page.mouse.move(x, next.y + next.height / 2);
    await page.mouse.down();
    await sleep(200);
    await page.mouse.up();
    await until(`在第 ${n} 页`, async () => (await page.$eval(".app-ui", (e) => e.innerText)).includes(`在第 ${n} 页`) && !(await (await find("下一页", ".app-ui")).evaluate((e) => e.disabled)));
  }
  await press(0, 5000, 1);
  await count(0);
}

/** 从没有模型开始，走到添加、换用途、改共用的、删除。 */
async function resources() {
  const url = await host.model_service();
  await host.asker();
  await go("#/app/asker");
  await see("它要用模型，但还没有设置");
  await go("#/explain/asker");
  await see("还没有设置模型");
  assert.equal(await find("解释这个应用"), null);
  await shot("解释-没有模型", { only: ["", "-手机"] });
  await go("#/wish");
  await see("先设置一个模型");
  assert.equal(await page.$("textarea[name=wish]"), null);
  await shot("许愿-没有模型", { only: ["", "-手机"] });
  await click("去添加模型");
  await see("先填接口地址和密钥");
  await shot("模型-第一步", { only: ["", "-手机", "-深色"] });

  // 密钥不对：能看出原因，改了接着做
  await type("input[name=base_url]", url);
  await click("下一步");
  await see("粘贴密钥，或选“不用密钥”");
  await type("input[name=key]", "sk-wrong");
  await click("下一步");
  await see("不接受这个密钥");
  await click("改接口或密钥");
  await until("选中现在的密钥", () => page.$eval("select[name=secret]", (e) => e.selectedOptions[0].text.startsWith("现在的密钥")));
  await shot("模型-改服务", { only: ["", "-手机"] });
  await page.select("select[name=secret]", "paste");
  await type("input[name=key]", KEY);
  await click("保存");
  await see("302 个模型");
  assert.ok(!(await page.content()).includes(KEY));
  assert.equal(JSON.parse(await cli("--json", "secrets")).data.filter((s) => s.title.includes("127.0.0.1")).length, 1, "换密钥不能多存一条");
  await shot("模型-第二步", { only: ["", "-手机"] });
  await type("input[name=model]", "fake");
  await see("2 个模型");
  // 筛选到一半按回车，不能就这样存下
  await page.keyboard.press("Enter");
  await until("问一次", () => page.$("dialog[open]"));
  await click("取消", "dialog");
  await click("fake/quick", ".model-list", false);
  await see("Fake <b>Quick</b>");
  await page.select("select[name=effort]", "low");
  await type("input[name=title]", "快速");
  await shot("模型-选好模型", { only: ["", "-手机"] });
  await click("用这个模型");
  await see("真的问它一句话");
  await click("试一句", ".steps");
  await see("我是 fake/quick，强度 low<b>粗</b>");
  await shot("模型-第三步", { only: ["", "-手机"] });
  await click("看全部设置");
  await until("默认用快速", () => page.$eval(`select[aria-label="默认用哪套模型配置"]`, (e) => e.selectedOptions[0].text === "快速"));

  // 再加一套，给应用的一个用途
  await page.click("a[aria-label=添加模型配置]");
  await type("input[name=model]", "fake/smart");
  await page.waitForSelector("select[name=effort]"); // 模型列表回来后才有
  await page.select("select[name=effort]", "high");
  await type("input[name=title]", "仔细");
  await click("更多参数");
  await type("input[name=temperature]", "0.3");
  await type("textarea[name=other]", "seed=1");
  // 模型列表里有价格的，先替用户填上
  await click("单价：", "body", false);
  assert.deepEqual(await page.$$eval("input[name^=price_]", (e) => e.map((x) => x.value)), ["3", "15"]);
  await type("input[name=price_output]", "1500");
  await shot("模型-更多参数", { only: ["", "-手机"] });
  await click("保存");
  await see("思考强度：高");
  assert.deepEqual(JSON.parse(await cli("--json", "models")).data.services[0].prices, { "fake/quick": { input: 0.05, output: 0.24 }, "fake/smart": { input: 3, output: 1500 } });
  const pick = (what) => `select[aria-label="${what}用哪套模型配置"]`;
  const uses = async () => Object.fromEntries(JSON.parse(await cli("--json", "models")).data.uses.map((x) => [x.key, x.config]));
  const smart = (await page.$$eval(`${pick("默认")} option`, (o) => o.map((x) => [x.text, x.value]))).find(([t]) => t === "仔细")[1];
  // 都没单独选的收着，先点开
  if (!(await page.$eval(pick("写一句总结"), (e) => e.checkVisibility()))) await click("没有单独选的（", "#main", false);
  await until("看得见", () => page.$eval(pick("写一句总结"), (e) => e.checkVisibility()));
  await page.select(pick("写一句总结"), smart);
  await until("换好了", async () => (await uses())["app:asker/write"] === smart);
  await shot("模型");
  await go("#/app/asker");
  await click("用的模型", undefined, false);
  await see("写一句总结：仔细");
  await shot("应用-用的模型", { only: ["", "-手机"] });
  await click("同意这些权限");
  await click("开始预演");
  await see("我是 fake/quick，强度 low");
  await see("我是 fake/smart，强度 high");
  await click("启用");
  await see("应用已启用");
  await go("#/timeline?app=asker");
  await click("预演：", ".timeline", false);
  await unfold();
  await see("约 0.015 美元（估算）");
  await see("约 0.012 美元");
  const all = await cli("export", "--contents");
  assert.ok(!all.includes(KEY) && !all.includes("sk-wrong"), "账本里不能有密钥");

  await modelInput();
  step("解释应用");
  await explaining();

  step("许愿的进度：边写边看，刷新后还在，取消就断开");
  await watching();

  // 共用的：只给一个用途改；再改全部
  await go("#/resources");
  await page.waitForSelector("a[aria-label=修改快速]");
  await page.click("a[aria-label=修改快速]");
  await see("改了会一起变");
  await page.select("select[name=scope]", "app:asker/sort");
  await until("现在没有指定", () => page.$eval("select[name=effort]", (e) => e.textContent.includes("由模型服务决定")));
  await page.select("select[name=effort]", "none");
  await shot("模型-改共用的", { only: ["", "-手机"] });
  await click("保存");
  await see("快速 · 给想法分类");
  const after = await uses();
  assert.ok(after["app:asker/sort"] !== after.default && after.wish === after.default, JSON.stringify(after));

  // 换花费单位：填过的单价去掉，以前花的分开算
  await go("#/resources/costs");
  await see("（含估算）");
  // 谁用的、每一次；点一条到那次运行，回来还在原来看到的地方
  await see("谁用的");
  await see("许愿");
  await page.click("input[name=usage-days][value='7']");
  await see("7 天内一共问了");
  await click("再看更早的", undefined, false);
  const rows = () => page.$$eval("main a.row[href^='#/timeline?run=']", (all) => all.length);
  const listed = await rows();
  assert.ok(listed > 0);
  await shot("花费-每一次", { only: ["", "-手机", "-深色"] });
  await page.click("a.row[href^='#/timeline?run=']");
  await page.waitForSelector(".run .step");
  await page.click("a.back[href='#/resources/costs']");
  await see("7 天内一共问了");
  assert.equal(await rows(), listed);
  // 测试的数据目录不是默认的那个，不碰系统的钥匙串，并写明原因
  await go("#/resources/secrets");
  await see("没有用系统的钥匙串：数据目录不是默认的那个");
  await go("#/resources");
  await page.waitForSelector(`a[aria-label^="修改127.0.0.1"]`);
  await page.click(`a[aria-label^="修改127.0.0.1"]`);
  await page.waitForSelector("input[name=unit]");
  // 写法不同的美元不算换单位
  for (const same of ["USD", "$"]) {
    await type("input[name=unit]", same);
    await unseen("管不到别的单位");
    assert.equal(await page.$eval("input[name=daily_cost]", (e) => e.value), "1");
  }
  // 换了单位，原来的上限不能照用
  await type("input[name=unit]", "<b>积分</b>");
  assert.equal(await page.$eval("input[name=daily_cost]", (e) => e.value), "");
  await click("保存");
  await see("最多花多少要填数字");
  await type("input[name=daily_cost]", "500");
  await see("管不到别的单位");
  await shot("模型-花费单位", { only: ["", "-手机", "-深色"] });
  await click("保存");
  await until("提醒", () => page.$("dialog[open]"));
  await click("换单位", "dialog");
  const config = async (name) => {
    await go("#/resources");
    await page.waitForSelector(`a[aria-label="修改${name}"]`);
    await page.click(`a[aria-label="修改${name}"]`);
    await page.waitForSelector(`button[aria-label="删除${name}"]`);
  };
  await config("快速");
  await page.click(`button[aria-label="用快速试一句"]`);
  await see("能用。");
  await config("仔细");
  await page.click(`button[aria-label="用仔细试一句"]`);
  await see("花费不明");
  await go("#/resources/costs");
  await see("上限 500 <b>积分</b>");
  // 取消的那次许愿只知道一部分花费
  await see("0.012 <b>积分</b>、至少");
  await see("1 次不知道花费，点开填单价");
  await shot("花费-两种单位", { only: ["", "-手机"] });
  // 单价写错了：展开那一栏，看得到是哪里
  await page.click("a[aria-label=修改仔细]");
  await until("预填", () => page.$eval("input[name=price_input]", (e) => e.value === "3"));
  await page.$eval("input[name=price_input]", (e) => { e.value = "9999999"; });
  await click("保存");
  await see("0 到 1000000 之间");
  assert.ok(await page.$eval("input[name=price_input]", (e) => e.checkVisibility()));
  await click("模型", "#main");
  // 命令行也替用户填单价
  const at = JSON.parse(await cli("--json", "models")).data.services[0].id;
  await cli("models", "add", at, "other/model-7", "--title", "命令行加的");
  const filled = JSON.parse(await cli("--json", "models")).data;
  assert.deepEqual(filled.services[0].prices["other/model-7"], { input: 1, output: 2 });
  await cli("models", "remove", filled.configs.find((c) => c.title === "命令行加的").id);

  // 换成云端的：先问；拿不到模型列表时直接填名字
  await go("#/resources");
  await page.waitForSelector("a[aria-label=添加模型服务]");
  await page.click("a[aria-label=添加模型服务]");
  await type("input[name=base_url]", "https://cloud.invalid/v1");
  await page.select("select[name=secret]", "none");
  await click("保存");
  await see("cloud.invalid");
  await page.click("a[aria-label=添加模型配置]");
  await page.waitForSelector("select[name=service]");
  await page.select("select[name=service]", "cloud-invalid");
  await see("拿不到模型列表", 30000);
  await type("input[name=model]", "big-one");
  await click("保存");
  await see("big-one", 30000);
  await page.select(pick("默认"), "big-one");
  await until("提醒", () => page.$("dialog[open]"));
  await shot("模型-发到云端", { only: ["", "-手机"] });
  await click("取消", "dialog");
  await until("没有改", async () => (await page.$eval(pick("默认"), (e) => e.value)) === after.default);
  assert.equal((await uses()).default, after.default);

  // 删除：选代替的；最后一套和模型服务、密钥也删掉
  const remove = async (label, ok) => {
    // 上一步做完后页面会重画，按钮可能正好被换掉：没点开就再点
    await until("对话框", async () => {
      if (!(await page.$("dialog[open]"))) await page.click(`button[aria-label="删除${label}"]`);
      return page.$("dialog[open]");
    });
    if (ok) await ok();
    await click("删除", "dialog");
    await until("删掉了", async () => !(await page.$(`button[aria-label="删除${label}"]`)));
  };
  await config("快速");
  await remove("快速", async () => {
    await page.select("dialog select", smart);
    await shot("模型-删除", { only: ["", "-手机"] });
  });
  assert.equal((await uses()).default, smart);
  for (const name of ["快速 · 给想法分类", "big-one", "cloud.invalid"]) {
    await config(name);
    await remove(name);
  }
  await config("仔细");
  await remove("仔细", () => shot("模型-删除最后一套", { only: [""] }));
  await see("选一个模型");
  await click("改接口或密钥");
  await see("24 小时内最多花");
  await type("input[name=title]", "我的服务");
  await click("保存");
  await see("接口：我的服务");
  await cli("models", "remove-service", JSON.parse(await cli("--json", "models")).data.services[0].id);
  await see("先填接口地址和密钥");
  await go("#/resources/secrets");
  await page.waitForSelector("button[aria-label^=换掉]");
  const secret = JSON.parse(await cli("--json", "secrets")).data.find((s) => s.title.includes("127.0.0.1"));
  await page.click(`button[aria-label="换掉${secret.title}的值"]`);
  await page.type("dialog input", "sk-other");
  await click("换掉", "dialog");
  await until("换好了", () => page.evaluate(() => document.body.innerText.includes("换好了") && !document.querySelector("dialog[open]")));
  await remove(secret.title);
}

/** 换个模型试试：同样的输入，两套一起问，看中的一步换上。 */
async function trying() {
  const first = ".operations li:first-child";
  const [one, two] = [1, 2].map((n) => `${first} .trial-choice:nth-child(${n})`);
  await click("换个模型试试", first);
  await see("只作比较");
  await page.waitForSelector("select[name=trial-config]");
  await click("再加一套", first);
  await until("两套", () => page.$(two));
  // 键盘连着改选：焦点一直在这个选择框上
  const pick = `${two} select[name=trial-config]`;
  const focused = () => page.$eval(pick, (e) => [document.activeElement === e, e.value]);
  await page.focus(pick);
  const chosen = (await focused())[1];
  const keys = (await page.$eval(pick, (e) => e.selectedIndex)) > 0 ? ["ArrowUp", "ArrowDown"] : ["ArrowDown", "ArrowUp"];
  await page.keyboard.press(keys[0]);
  let now = await focused();
  assert.ok(now[0] && now[1] !== chosen, `改选后焦点丢了：${now}`);
  await page.keyboard.press(keys[1]);
  now = await focused();
  assert.deepEqual(now, [true, chosen]);

  await click("临时改参数", two, false);
  const level = `${two} select[name=trial-effort]`;
  await until("思考强度的选择", () => page.$(level));
  await page.select(level, "none");
  await type(`${two} input[name=trial-temperature]`, "1.5");
  await shot("时间线-换个模型试试", { only: ["", "-手机"] });
  const state = async () => {
    const m = JSON.parse(await cli("--json", "models")).data;
    return [m.uses.find((x) => x.key === "app:asker/sort").config, m.configs.length];
  };
  const [before, count] = await state();
  const answered = (n) => `${first} .trial-answer:nth-child(${n})`;
  const using = (n) => page.$eval(answered(n), (e) => e.innerText.includes("现在用的"));
  await click("发出去试试", first);
  // 先到的先换上：还在等的那套不受影响，也不能重复发
  await click("以后就用它", answered(2));
  await until("换上了", async () => (await state())[0] !== before);
  await until("标出来", () => using(2));
  assert.ok(await page.$(`${answered(3)}[aria-busy=true]`), "还在等的不见了");
  assert.ok(await (await find("发出去试试", first)).evaluate((e) => e.disabled), "还在等就能再发");
  assert.equal(await page.$eval(`${two} input[name=trial-temperature]`, (e) => e.value), "1.5");
  await shot("时间线-边等边换", { only: ["", "-手机"] });
  await host.slow_model_answers();
  await see("强度 none");
  await see("都有结果了");
  assert.equal((await page.$$(`${first} .trial-answer`)).length, 3);
  await shot("时间线-比较回答", { only: ["", "-手机", "-深色"] });
  // 不等了：说是你取消的
  await host.slow_model_waits();
  await click("发出去试试", first);
  await click("不等了", first);
  await see("你取消了这次试问");
  await see("你取消了，没有答完的不再等");
  await unseen("都有结果了");
  await host.slow_model_answers();
  // 临时改过参数的：另存一套，换来换去也只存一次
  for (const [n, configs] of [[3, count + 1], [2, count + 1], [3, count + 1]]) {
    await click("以后就用它", answered(n));
    await until("标出来", () => using(n));
    assert.equal((await state())[1], configs);
  }
  assert.ok(!(await using(2)));
  assert.equal(await find("以后就用它", answered(3)), null);
  await shot("时间线-换上之后", { only: ["", "-手机"] });
  const saved = (await state())[0];
  await cli("models", "use", "app:asker/sort");
  await cli("models", "remove", saved);
}

/** 默认不记发给模型的；打开后看得到，再删掉。 */
async function modelInput() {
  await go("#/app/asker");
  await click("运行一次");
  await unfold();
  await see("没有记录发给模型的内容");
  await see("我是 fake/quick，强度 low");
  // 开关就在提示旁边；打开以后还停在这里，没有收起来
  await see("留 30 天");
  const [at, high] = await page.evaluate(() => [location.hash, scrollY]);
  await page.evaluate(() => [...document.querySelectorAll("input[name=record-input]")].find((e) => e.checkVisibility()).click());
  await noticed("打开了，从下一次开始记");
  await new Promise((go) => setTimeout(go, 2500));
  assert.deepEqual(await page.evaluate(() => [location.hash, scrollY]), [at, high]);
  await see("我是 fake/quick，强度 low");
  await unseen("有新的记录");
  assert.ok(await page.$$eval("input[name=record-input]", (all) => all.length > 0 && all.every((e) => e.checked)), "几处的开关一起变");
  await shot("时间线-打开记录", { only: ["", "-手机"] });
  await go("#/app/asker");
  await click("用的模型", undefined, false);
  await see("平时只记大小，不记内容");
  assert.ok(await page.$eval("input[name=record-input]", (e) => e.checked));
  await shot("应用-记录输入", { only: ["", "-手机"] });
  await click("运行一次");
  await unfold();
  await see("发给模型的内容");
  await see("买牛奶");
  await shot("时间线-问模型");
  await trying();
  await click("只删除这一项的内容…", ".operations li:first-child");
  await until("对话框", () => page.$("dialog[open]"));
  assert.ok((await page.$eval("dialog", (e) => e.innerText)).includes("会删除 1 个请求"));
  await shot("删除一项的内容", { only: ["", "-手机"] });
  await click("删除内容", "dialog");
  await see("内容已由你删除");
  await unfold();
  await see("买牛奶"); // 另一个请求的还在
  await click("删除这次运行的内容…");
  await click("删除内容", "dialog");
  await see("发生过什么、结果和花费的记录还在");
  await unfold();
  await unseen("买牛奶");
  await see("美元");
  await shot("内容已删除", { only: ["", "-手机", "-深色"] });
  const run = new URLSearchParams(page.url().split("?")[1]).get("run");
  const records = (await cli("export", "--contents")).trim().split("\n").filter((l) => JSON.parse(l).run_id === Number(run));
  assert.ok(records.length > 3 && !records.join().includes("买牛奶"));
}

/** 用模型服务许愿：每一步、说明、思考边写边显示；取消马上断开。 */
async function watching() {
  await go("#/wish");
  await type("textarea[name=wish]", "边写边看：每天提醒我看日历");
  await click("许愿", "form");
  await click("同意并继续", "dialog");
  await see("想怎么做");
  await click("看它在想什么", ".now-more", false);
  await see("用户要<i>提醒</i>");
  await see("用 timer\\u{202e}。");
  await shot("许愿-正在想", { only: ["", "-手机"] });
  await thinkingGrows();
  // 说明一出来就先显示，这时代码还没有开始写
  await see("模型说（还没有做完，也没有检查）");
  await see("写代码");
  await see("每天提醒你<b>看日历</b>。");
  await see("\\u{202e}已经启用了");
  const line = () => page.$eval(".now-steps li:last-child", (e) => Number(/第 (\d+) 行/.exec(e.innerText)?.[1]));
  const before = await line();
  // 只改变了的地方：同一个元素还在，选中的字也还在
  await page.$eval(".now-steps li:last-child", (e) => { e.dataset.kept = "yes"; });
  await until("行数在涨", async () => (await line()) > before + 5);
  assert.equal(await page.$eval(".now-steps li:last-child", (e) => e.dataset.kept), "yes", "没有重画");
  await shot("许愿-正在写代码", { only: ["", "-手机", "-深色"] });
  await page.reload();
  await see("写代码");
  assert.ok((await line()) > before, "刷新后接着显示");
  await liveCode();
  await click("取消");
  await see("你取消了");
  await unseen("没有做成");
  assert.equal(await page.$(".wish-now, .code-now"), null);
  assert.ok(await host.model_hung_up(), "和模型服务的连接断开了");
  await oddThinking();
  await howLong();
}

/** 边写边看代码：点了才取，只往后加，只当文字；写到一半的没有能运行、启用的按钮。 */
async function liveCode() {
  await page.evaluate(() => {
    const real = window.fetch;
    window.askedCode = 0;
    window.fetch = (path, o) => {
      if (o?.body?.includes('"wish_progress"') && JSON.parse(o.body).code) window.askedCode += 1;
      return real(path, o);
    };
  });
  await sleep(2500);
  assert.equal(await page.evaluate(() => window.askedCode), 0, "没点开就不取");
  await page.click("input[name=wish-look][value=code]");
  const rows = () => page.$$eval(".now-code li", (all) => all.length);
  await until("看到了代码", async () => (await rows()) > 3);
  await see("还没有检查，也没有运行");
  assert.ok(await page.evaluate(() => window.askedCode) > 0);
  const first = await rows();
  await page.$eval(".now-code li:first-child", (e) => { e.dataset.kept = "yes"; });
  await until("代码在涨", async () => (await rows()) > first + 5);
  assert.equal(await page.$eval(".now-code li:first-child", (e) => e.dataset.kept), "yes", "没有重画");
  // 每次只取新写的，接得上：一行不多，一行不少
  const lines = await page.$$eval(".now-code li", (all) => all.slice(0, -1).map((e) => e.textContent));
  assert.deepEqual(lines, lines.map((_, i) => (i === 1 ? "<b>line1</b>();" : i === 2 ? "\\u{202e}line2();" : `line${i}();`)));
  assert.deepEqual(await page.$$eval(".bench-stage button", (all) => all.map((b) => b.textContent)), []);
  await shot("接着改-正在写的代码", { only: ["", "-手机", "-深色"] });
}

/** 只说前几次用了多久，不说这次要多久；已经更久了就不再给那个范围。 */
async function howLong() {
  const said = await page.evaluate(async () => {
    const { wishNow } = await import("/progress.js");
    const now = wishNow();
    return [[null, false], [[33900, 35000], false], [[33000, 33900], false], [[33900, 125000], false], [[33900, 35000], true]].map(([recent_ms, slower]) => {
      now.update({ ms: 88000, before: [], steps: [{ kind: "thinking", ms: 88000, size: 1 }], recent_ms, slower, message: null, thinking: null });
      return now.more.querySelector(".now-all > p.hint").textContent;
    });
  });
  const recent = (time) => `这个模型前几次每次写了 ${time}；需求复杂、没写对要再写时会更久。`;
  assert.deepEqual(said, ["一般要几分钟。", recent("33 秒到 35 秒"), recent("33 秒"), recent("33 秒到 2 分 5 秒"), "这次写得比前几次都久，还在做。"]
    .map((x) => `${x}可以离开这一页。`));
}

/**
 * 思考里有很长的空格、重复的字、一直不换行：不能卡住页面，也不能越积越多。
 * 直接喂给前端，照常驻进程的做法只留最后一段。
 */
async function oddThinking() {
  // 耗时在 node 里量：Chromium 对有的正则另有处理，量不出慢；别的浏览器不一定有
  const source = await page.evaluate(async () => (await fetch("/progress.js")).text());
  const { dropped, withoutEnd } = await import(`data:text/javascript,${encodeURIComponent(source.replace(/^import .*$/gm, ""))}`);
  const quick = (what, want, f) => {
    const start = performance.now();
    assert.equal(f(), want, what);
    const ms = performance.now() - start;
    assert.ok(ms < 700, `${what}：${ms} 毫秒`);
  };
  const wide = `想${" ".repeat(48000)}`;
  quick("中间有长串空格", `${wide}好`, () => withoutEnd(`${wide}好`));
  quick("末尾有长串空格", "想", () => withoutEnd(wide));
  const same = (n) => "啊".repeat(n);
  quick("重复的字，接得上", 20000, () => dropped(`${same(40000)}嗯`, `${same(20000)}嗯，再想`));
  quick("重复的字，接不上", -1, () => dropped(`${same(48000)}嗯`, `${same(24000)}哦`));
  quick("只碰巧有几个字相同", -1, () => dropped("第一次想的，后来没写对", "没写对，再想一遍"));
  const r = await page.evaluate(async () => {
    const { wishNow } = await import("/progress.js");
    const progress = (thinking) => ({ ms: 1, before: [], steps: [{ kind: "thinking", ms: 1, size: 1 }], recent_ms: null, slower: false, message: null, thinking });
    const make = () => {
      const now = wishNow();
      document.querySelector("#main").append(now.more);
      now.more.querySelector(".now-thought").parentElement.open = true;
      const box = () => now.more.querySelector(".verbatim");
      return { box, done: () => now.more.remove(), slowest: 0, say(t) {
        const start = performance.now();
        now.update(progress(t));
        this.slowest = Math.max(this.slowest, performance.now() - start);
      } };
    };
    const rows = (box) => [...box.children].map((e) => e.firstChild.textContent);
    // 该是什么样：每行转义，没写完的最后一行不画末尾的空格
    const wanted = (t) => {
      const all = t.replaceAll("\u202e", "\\u{202e}").split("\n");
      let last = all.pop();
      while (last.endsWith(" ")) last = last.slice(0, -1);
      return last ? [...all, last] : all;
    };
    const same = (box, t) => JSON.stringify(rows(box)) === JSON.stringify(wanted(t));
    const out = {};

    const spaces = make();
    const wide = `想${" ".repeat(48000)}`;
    for (const t of [wide, `${wide}好`, `${wide}好${" ".repeat(300)}`]) spaces.say(t);
    out.spaces = { ms: spaces.slowest, same: same(spaces.box(), `${wide}好`), marked: spaces.box().querySelectorAll(".spaces").length };
    spaces.done();

    const repeated = make();
    repeated.say(`${"啊".repeat(40000)}嗯`);
    const first = repeated.box();
    repeated.say(`${"啊".repeat(20000)}嗯，再想`);
    out.repeated = { ms: repeated.slowest, same: same(repeated.box(), `${"啊".repeat(20000)}嗯，再想`), kept: first === repeated.box() };
    repeated.done();

    // 一直不换行
    const long = make();
    let [text, n] = ["", 0];
    const grow = (count) => {
      for (let i = 0; i < count; i++) text += `第 ${n++} 步\u202e<b>     ，`;
      if (text.length > 48000) text = text.slice(-24000);
      long.say(text);
    };
    grow(1200);
    const line = long.box();
    out.long = { bad: 0, most: 0, moved: 0, lost: 0 };
    for (let round = 0; round < 12; round++) {
      // 选中靠后的几个字，翻到那里
      line.focus();
      const want = `第 ${n - 100} 步`;
      const walk = document.createTreeWalker(line, NodeFilter.SHOW_TEXT);
      let node;
      while ((node = walk.nextNode()) && !node.data.includes(want));
      const at = node.data.indexOf(want);
      getSelection().setBaseAndExtent(node, at, node, at + want.length);
      const top = () => getSelection().getRangeAt(0).getBoundingClientRect().top - line.getBoundingClientRect().top;
      line.scrollTop += top() - 100;
      const place = top();
      for (let i = 0; i < 2; i++) grow(500);
      if (long.box() !== line || !same(line, text)) out.long.bad++;
      if (String(getSelection()) !== want || document.activeElement !== line) out.long.lost++;
      else out.long.moved = Math.max(out.long.moved, Math.abs(top() - place));
      out.long.most = Math.max(out.long.most, line.textContent.length);
    }
    out.long.ms = long.slowest;
    long.done();

    // 随便切、随便去掉开头，画出来的都和现在的文字一样
    const any = make();
    let seed = 7;
    const next = (k) => (seed = (seed * 48271) % 2147483647) % k;
    const parts = [" ", "    ", "\n", "字", "\u202e", "+", "-", "a b", "😀", "  \n"];
    let t = "从这里开始想，先写上二十个字，免得接不上。";
    any.say(t);
    out.any = [];
    for (let i = 0; i < 1500; i++) {
      for (let k = next(6) + 1; k > 0; k--) t += parts[next(parts.length)] + (next(3) ? "" : i);
      if (t.length > 900) t = [...t].slice(-300 - next(200)).join("");
      any.say(t);
      if (!same(any.box(), t)) out.any.push(i);
    }
    any.done();
    return out;
  });
  // WebKit 画带标记的长串空格特别慢，见 status.md
  const limit = NAME === "webkit" ? 20_000 : 700;
  assert.ok(r.spaces.ms < limit && r.repeated.ms < limit && r.long.ms < limit, `太慢：${JSON.stringify(r)}`);
  assert.deepEqual([r.spaces.same, r.spaces.marked], [true, 1], JSON.stringify(r));
  assert.deepEqual([r.repeated.same, r.repeated.kept], [true, true], JSON.stringify(r));
  assert.deepEqual([r.long.bad, r.long.lost], [0, 0], JSON.stringify(r));
  // 去掉的不是整行时，后面的字会重新折行，最多差一行
  assert.ok(r.long.moved < 24, JSON.stringify(r));
  assert.ok(r.long.most < 100000, JSON.stringify(r));
  assert.deepEqual(r.any, []);
}

/** 思考的内容只往后加：选中的字、焦点、往上翻到的地方都还在；原来就在底部才跟着滚。模型每写一段就停下，等这里放行。 */
async function thinkingGrows() {
  const box = ".now-thought .verbatim";
  const lines = () => page.$$eval(`${box} li`, (all) => all.map((e) => e.innerText.trimEnd()));
  // 等的时候只看最后一行：几千行全读一遍很慢
  const wrote = (what, end, ms) => until(what, () => page.$eval(box, (e, end) => e.lastElementChild.innerText.trimEnd() === end, end), ms);
  await page.$eval(box, (e) => {
    e.focus();
    e.scrollTop = 30;
    getSelection().selectAllChildren(e.children[2]);
  });
  const state = () => page.$eval(box, (e) => ({
    focused: document.activeElement === e, top: e.scrollTop, selected: String(getSelection()).trim(),
    bottom: e.scrollHeight - e.scrollTop - e.clientHeight,
  }));
  await host.model_goes_on();
  await wrote("又想了一些", "再想第 30");
  const now = await state();
  assert.deepEqual([now.focused, now.top, now.selected], [true, 30, "一行"]);
  // 切成几段送来的行要接得上，不重不漏
  const all = await lines();
  assert.deepEqual(all.slice(0, 3), ["用户要<i>提醒</i>", "用 timer\\u{202e}。", "一行"]);
  assert.deepEqual(all.slice(22, -1), all.slice(22, -1).map((_, i) => `再想第 ${i} ${" ".repeat(i % 3)}步`));
  // 在底部时跟着滚
  await page.$eval(box, (e) => { e.scrollTop = e.scrollHeight; });
  await host.model_goes_on();
  await wrote("再想了一些", "再想第 60");
  assert.ok((await state()).bottom < 9, "跟着滚到底");
  // 太长时去掉最前面的，留下的仍然接得上，看着的地方不动
  await host.model_goes_on();
  await wrote("想了很多", "长 3999");
  await page.$eval(box, (e) => {
    e.scrollTop = e.children[e.children.length - 50].offsetTop - e.offsetTop;
    getSelection().selectAllChildren(e.children[e.children.length - 50]);
    e.dataset.kept = "yes";
  });
  const seen = () => page.$eval(box, (e) => {
    const at = getSelection().anchorNode;
    const li = at && (at.nodeType === 1 ? at : at.parentElement).closest("li");
    return li && Math.round(li.getBoundingClientRect().top - e.getBoundingClientRect().top);
  });
  const place = await seen();
  await host.model_goes_on();
  await wrote("想完了", "长 7999", 20000);
  const rest = await lines();
  assert.ok(rest.length < 8000, "前面的去掉了");
  const first = Number(/\d+/.exec(rest[1])[0]);
  assert.deepEqual(rest.slice(1), rest.slice(1).map((_, i) => `长 ${first + i}`));
  assert.equal(await page.$eval(box, (e) => e.dataset.kept), "yes", "还是同一块");
  assert.ok(Math.abs((await seen()) - place) < 2, "看着的地方不动");
}

/** 解释、对照代码、接着问、带到许愿里、删除。 */
async function explaining() {
  const explanations = async () => JSON.parse(await cli("--json", "explain", "tidy-downloads")).data;
  await go("#/app/tidy-downloads");
  await more("它是怎么做的");
  await see("系统确认的");
  await see("能撤销");
  await see("会发给模型服务");
  await shot("解释-开始", { only: ["", "-手机"] });
  await click("解释这个应用", ".says-model");
  await see("正在问模型", 3000);
  await see("每天晚上 9 点，把下载文件夹");
  await see("它没有说到权限 notify");
  await see("行号有 1 处不在代码里");
  await see("<b>留给下次</b>");
  // 重新解释没有成功：以前的还在
  await host.model_broken(true);
  await click("重新解释");
  await see("这次没有答成，下面是上一次的");
  await see("坏了<b>");
  await see("每天晚上 9 点，把下载文件夹");
  await shot("解释-重新解释失败", { only: [""] });
  await host.model_broken(false);
  // 点一段，标出对应的代码
  const marked = () => page.$$eval(".explain-code .marked", (e) => e.map((x) => x.parentElement.children.length && [...x.parentElement.children].indexOf(x) + 1));
  await click("第 19–22 行");
  assert.deepEqual(await marked(), [19, 20, 21, 22]);
  await page.click(".says-model .passage:nth-child(3)");
  assert.equal((await marked()).length, 10);
  await shot("解释");
  // 手机宽度：代码在下面，能回到刚才那段
  await page.setViewport({ width: 375, height: 780 });
  await click("第 19–22 行");
  await until("滚到了代码", () => page.$eval(".explain-code .marked", (e) => { const r = e.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; }));
  await page.screenshot({ path: "/box/shots/解释-对照代码-手机.png" });
  assert.ok(await page.$eval(".back-to-text", (e) => { const r = e.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; }), "不用滚动就看得到");
  await click("回到刚才的解释");
  assert.equal(await page.evaluate(() => document.activeElement.innerText), "第 19–22 行");
  await page.setViewport({ width: 1200, height: 860 });

  // 只用键盘选代码来问
  await page.focus(".explain-code [role=listbox]");
  for (let i = 0; i < 2; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Space");
  await page.keyboard.down("Shift");
  for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.up("Shift");
  await see("选中了第 2–5 行");
  await click("问这几行");
  assert.equal(await page.$eval("textarea[name=question]", (e) => e.value), "这几行在做什么？");
  await shot("解释-选中代码", { only: ["", "-手机"] });
  await page.keyboard.press("Enter");
  // 还没说完就能看到；这时接着选别的行、写下一个问题，说完了不能丢
  await see("这几行在写哪种文件");
  // 鼠标点第一行再点最后一行
  await page.click(".explain-code li:nth-child(6)");
  await page.click(".explain-code li:nth-child(8)");
  await see("选中了第 6–8 行");
  await click("取消", ".picked");
  await type("textarea[name=question]", "没格式");
  await click("问", ".ask");
  await see("没有按要求的格式回答");
  await see("<b>不是 JSON</b>");
  // 写到一半时别处有变化，不丢
  await click("我想改成每周只运行一次，该怎么说？");
  const facts = () => page.$eval(".facts-known", (e) => e.innerText);
  assert.ok(!(await facts()).includes("Downloads/子"));
  await cli("settings", "tidy-downloads", "folder=~/Downloads/子");
  await until("设置变了，范围跟着变", async () => (await facts()).includes("~/Downloads/子"));
  await see("还没有启用");
  assert.ok((await page.$eval("textarea[name=question]", (e) => e.value)).includes("每周"));
  await click("问", ".ask");
  await see("改成每周日晚上 9 点运行一次");
  await shot("解释-接着问", { only: ["", "-手机", "-深色"] });

  // 再打开不花钱；命令行看到的是同一份
  const before = await explanations();
  await go("#/apps");
  await go("#/explain/tidy-downloads");
  await see("每天晚上 9 点，把下载文件夹");
  assert.equal((await explanations()).id, before.id);

  await changedWhileReading();

  // 带到许愿里，不自动发
  await click("带到许愿里");
  await until("填好了", () => page.$eval("textarea[name=wish]", (e) => e.value.startsWith("改成每周日晚上 9 点运行一次 ，其余照旧") && !e.value.includes("\n") && e.value.length <= 301));
  await until("不用滚动就看得全", () => page.$eval("textarea[name=wish]", (e) => e.scrollHeight <= e.clientHeight));
  assert.ok(await page.$eval("textarea[name=wish]", (e) => {
    e.rows -= 1;
    const needed = e.scrollHeight > e.clientHeight;
    e.rows += 1;
    return needed;
  }), "没有多出空行");
  assert.equal(await page.$eval("select[name=app]", (e) => e.value), "tidy-downloads");
  await see("这句话是替你带过来的");
  await shot("解释-带到许愿", { only: ["", "-手机"] });
  assert.equal(JSON.parse(await cli("--json", "wishes")).data.length, 0);
  await go("#/wish");
  await until("许愿框是空的", () => page.$eval("textarea[name=wish]", (e) => e.value === ""));

  await go("#/explain/tidy-downloads");
  await click("删除这些解释…");
  await until("对话框", () => page.$("dialog[open]"));
  assert.ok((await page.$eval("dialog", (e) => e.innerText)).includes("5 次解释"));
  await shot("解释-删除", { only: [""] });
  await click("删除内容", "dialog");
  await unseen("每天晚上 9 点，把下载文件夹");
  assert.ok(!(await cli("export", "--contents")).includes("改成每周日晚上"));
  await cli("discard", "tidy-downloads");
  await go("#/explain/asker");
  await see("下面的用途是应用自己写的");
  const earlier = await facts();
  await cli("trigger", "asker");
  await until("又运行了，跟着变", async () => (await facts()) !== earlier);
  // 换了版本：代码一起换，写到一半的问题还在
  await type("textarea[name=question]", "写到一半");
  await host.asker_next();
  await see("版本 2");
  await until("代码也是新的", () => page.$eval(".explain-code", (e) => e.innerText.includes("第二版")));
  assert.equal(await page.$eval("textarea[name=question]", (e) => e.value), "写到一半");
  await cli("discard", "asker");
}

/** 换了模型服务，而页面只取到一半、或取不到：屏幕写着发给谁，就只会要求发给谁。 */
async function changedWhileReading() {
  const notice = () => page.$eval(".to-whom", (e) => e.innerText);
  const question = () => page.$eval("textarea[name=question]", (e) => e.value);
  const [here, port] = /127\.0\.0\.1:(\d+)/.exec(await notice());
  const there = `localhost:${port}`;
  const models = async () => JSON.parse(await cli("--json", "models")).data;
  await cli("models", "add-service", `http://${there}/v1`, "--title", "另一个", "--no-key");
  const service = (await models()).services.find((s) => s.title === "另一个").id;
  await cli("models", "add", service, "fake/quick", "--title", "另一套");
  const config = (await models()).configs.find((c) => c.title === "另一套").id;

  let slow;
  let broken;
  const waiting = [];
  const asked = [];
  const intercept = async (r) => {
    const { command, to } = r.url().endsWith("/api/command") ? JSON.parse(r.postData()) : {};
    if (command === "explain") asked.push(to);
    if (command && command === broken) return r.respond({ status: 500, body: "" });
    if (command && command === slow) await new Promise((ok) => waiting.push(ok));
    return r.continue();
  };
  const before = errors.length;
  await page.setRequestInterception(true);
  page.on("request", intercept);

  await type("textarea[name=question]", "它会把什么发到网上？");
  slow = "permissions";
  await cli("models", "use", "explain", config);
  await until("取到一半", () => waiting.length > 0);
  assert.ok((await notice()).includes(here));
  await click("问", ".ask");
  await until("问了", () => asked.length === 1);
  assert.equal(asked[0], here);
  await sleep(500);
  assert.ok((await notice()).includes(here), "没有取全，不换");
  slow = null;
  waiting.splice(0).forEach((ok) => ok());
  await until("换成现在的，重新看", async () => (await notice()).includes(there));
  assert.equal(await question(), "它会把什么发到网上？");

  broken = "timeline";
  await cli("models", "use", "explain");
  await sleep(3000);
  assert.ok((await notice()).includes(there), "取不到，不换");
  await click("问", ".ask");
  await until("又问了", () => asked.length === 2);
  assert.equal(asked[1], there);
  await sleep(500);
  assert.ok((await notice()).includes(there));
  broken = null;
  await until("好了以后自己补上", async () => (await notice()).includes(here));
  assert.equal(await question(), "它会把什么发到网上？");

  page.off("request", intercept);
  await page.setRequestInterception(false);
  // 只会有故意弄坏的那些
  for (const e of errors.splice(before)) assert.match(e, /Failed to load resource|界面出错|JSHandle@error|控制台（[^）]*）：Error([ \n]|$)/);
  await cli("models", "remove", config);
  await cli("models", "remove-service", service);
}

/** 换外观。许愿用的是假的外部命令；做完时是默认的外观。 */
async function looks() {
  const core = async () => JSON.parse(await cli("--json", "look")).data;
  /** 页面上现在套着的。 */
  const shown = () => page.evaluate(() => {
    const [root, body] = [document.documentElement, document.body];
    return { mode: root.dataset.theme, font: root.style.getPropertyValue("--font"), radius: body.style.getPropertyValue("--radius") };
  });
  const like = (what, want) => until(what, async () => {
    const s = await shown();
    return Object.entries(want).every(([k, v]) => s[k] === v);
  });
  const bar = (t) => until(`下面那条写着“${t}”`, () => page.$eval("#look-bar", (e, t) => e.innerText.includes(t), t).catch(() => false));
  const noBar = () => until("下面那条没了", async () => !(await page.$("#look-bar")));
  const usual = { mode: "system", font: "0.9375rem", radius: "20px" };
  const mono = { mode: "system", radius: "4px" };

  // 只是预览：换页还在，批准页不套用，核心里没有变。先点的那份回答晚到，以后点的为准
  await go("#/look");
  await like("默认的", usual);
  await hold("preview_look", true);
  await click("霓虹", ".look-presets", false);
  await asked();
  await click("黑白", ".look-presets", false);
  await bar("正在预览");
  await like("预览黑白的", mono);
  await letGo();
  await like("还是黑白的", mono);
  await shot("外观-预览");
  await go("#/apps");
  await like("首页也是", mono);
  await go("#/approvals");
  await like("批准页不套用", { radius: "" });
  await bar("正在预览");
  assert.ok((await core()).is_default);
  await go("#/look");
  // 又点了一份，还没算好就说不看了：不再冒出来
  await hold("preview_look");
  await click("霓虹", ".look-presets", false);
  await asked();
  await click("不看了", "#look-bar");
  await noBar();
  await letGo();
  assert.ok(!(await page.$("#look-bar")), "说了不看，就不再冒出来");
  await like("回到默认的", usual);

  // 换上，保留
  await click("黑白", ".look-presets", false);
  await click("用这个", "#look-bar");
  await bar("换上了，看得清吗？");
  assert.ok((await core()).now.trying);
  await shot("外观-试用", { only: ["", "-手机"] });
  // “保留”的回答还没到就看起了另一份：晚到的不能把它冲掉
  await hold("keep_look");
  await click("保留", "#look-bar");
  await asked();
  await click("霓虹", ".look-presets", false);
  await bar("正在预览");
  await letGo();
  await bar("正在预览");
  await like("还在看霓虹", { mode: "dark" });
  // 这时固定一个应用，也不打断；等回答时不看了，就不再冒出来
  const [{ app }] = JSON.parse(await cli("--json", "apps")).data;
  const pin = (on) => page.evaluate(async (app, on) => { const { pin } = await import("/look.js"); pin(app, on); }, app, on);
  await pin(true);
  await until("固定了", async () => (await core()).now.look.pinned.includes(app));
  await bar("正在预览");
  await hold("pin_apps");
  await pin(false);
  await asked();
  await click("不看了", "#look-bar");
  await noBar();
  await letGo();
  assert.ok(!(await page.$("#look-bar")), "说了不看，就不再冒出来");
  await like("保留的那份", mono);
  let info = await core();
  assert.ok(!info.now.trying && !info.is_default && info.saved[0].current);
  await page.reload();
  await page.waitForSelector("#nav a");
  await like("刷新后还是黑白的", mono);

  // 许愿：在现在的上面改；不合格的不采用，模型的话只当文字
  await type("textarea[name=look-wish]", "字大一点，<b>换成楷体</b>");
  await click("试试看");
  await see("字大了<b>两号</b>");
  await see("换不了<i>字体</i>");
  await see("有 2 项没有采用");
  await see("字大一点，<b>换成楷体</b>");
  await like("字大了，别的不变", { ...mono, font: "1.1875rem" });
  await shot("外观-许愿");
  await click("用这个", "#look-bar");
  await bar("换上了，看得清吗？");
  await click("换回去", "#look-bar");
  await noBar();
  await like("换回黑白的", { ...mono, font: "0.9375rem" });

  // 在别处换的，开着的页面也跟着变；没点保留就自动换回去
  await cli("look", "use", "霓虹");
  await like("霓虹", { mode: "dark" });
  await bar("换上了，看得清吗？");
  if (FAST) await cli("look", "back");
  else await until("到时自动换回去", () => page.$eval("#notice", (e) => e.innerText.includes("已经换回去了")), 75000);
  await noBar();
  await like("还是黑白的", mono);
  assert.ok((await core()).saved.some((s) => s.current));

  // 救急的一页不套用外观
  await cli("look", "use", "霓虹");
  await cli("look", "keep");
  await like("霓虹", { mode: "dark" });
  await go("#/look/default");
  await like("不套用", { mode: "system", radius: "" });
  await shot("外观-救急", { only: ["", "-手机"] });
  await click("恢复默认", "#main");
  await until("回到外观页", () => page.evaluate(() => location.hash === "#/look"));
  await like("默认的", usual);
  assert.ok((await core()).is_default);

  // 以前的还在，可以再换上；外观页上也能恢复默认，要再确认
  await see("字大一点，<b>换成楷体</b>");
  await click("看看", ".look-saved li:first-child");
  await like("看以前的霓虹", { mode: "dark" });
  await click("用这个", "#look-bar");
  await click("保留", "#look-bar");
  await noBar();
  await click("恢复默认", "#main");
  await until("对话框", () => page.$("dialog[open]"));
  await click("恢复默认", "dialog");
  await like("默认的", usual);
  await cli("look", "use", "暖色大字");
  await cli("look", "reset");
  await noBar();
  await like("命令行也能恢复", usual);
  await grounds();
}

/**
 * 要看清再决定的页面、对话框：不管底色多深、多浅、多艳，只跟着换底色、卡片和文字；没有光和特效，
 * 提醒和批准、拒绝、危险的按钮颜色不变，看得清。应用自己的外观影响不到它们。
 */
async function grounds() {
  step("看清再决定的页面，换了外观");
  const [{ app: id }] = JSON.parse(await cli("--json", "apps")).data;
  const pages = [`#/app/${id}`, `#/data/${id}`, `#/share/${id}`, "#/approvals", "#/rules", "#/auto", "#/resources", "#/resources/secrets", "#/settings", "#/about", "#/fix/1"];
  /** 放一份提醒和按钮进去，量实际画出来的颜色。 */
  const seen = (box) => until("量颜色", () => page.evaluate(async (box) => {
    const { h } = await import("/dom.js");
    const dot = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
    const rgb = (c) => {
      dot.clearRect(0, 0, 1, 1);
      dot.fillStyle = c;
      dot.fillRect(0, 0, 1, 1);
      return [...dot.getImageData(0, 0, 1, 1).data];
    };
    const light = (c) => c.slice(0, 3).map((x) => x / 255).map((x) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4)).reduce((s, x, i) => s + x * [0.2126, 0.7152, 0.0722][i], 0);
    const contrast = (a, b) => (Math.max(light(a), light(b)) + 0.05) / (Math.min(light(a), light(b)) + 0.05);
    const [to] = document.querySelectorAll(box);
    const kinds = ["risk", "attention", "trouble"].map((c) => h("div", { class: c }, h("strong", {}, "留意"), h("span", {}, "字")));
    const buttons = ["approve", "reject", "danger"].map((c) => h("button", { type: "button", class: c }, "按钮"));
    const words = ["error-text", "warning", "hint", "meta"].map((c) => h("p", { class: c }, "字"));
    const link = h("p", {}, h("a", { href: "#/about" }, "链接"));
    const all = h("div", {}, kinds, buttons, words, link);
    to.append(all);
    /** 它的底：往外找第一层不透的。 */
    const under = (e) => {
      for (let x = e; x; x = x.parentElement) {
        const c = rgb(getComputedStyle(x).backgroundColor);
        if (c[3] > 0) return c;
      }
      return rgb(getComputedStyle(document.body).backgroundColor);
    };
    // 按钮的颜色会慢慢变，等它停下
    await new Promise((r) => setTimeout(r, 250));
    // 页面正好重画了：再来一次
    if (!all.isConnected) return undefined;
    const texts = [...all.querySelectorAll("strong, span, button, p, a")].map((e) => [e.className || e.parentElement.className || e.tagName, contrast(rgb(getComputedStyle(e).color), under(e))]);
    const fixed = [...kinds, ...buttons].map((e) => [e.className, getComputedStyle(e).color, e.className === "reject" ? getComputedStyle(e).boxShadow : "", getComputedStyle(e).backgroundColor].join());
    const base = under(to);
    const edges = [[buttons[0], "backgroundColor"], [buttons[2], "backgroundColor"]].map(([e, k]) => contrast(rgb(getComputedStyle(e)[k]), base));
    edges.push(contrast(rgb(getComputedStyle(buttons[1]).boxShadow.match(/^(rgba?|oklab|color)\([^)]*\)/)[0]), base));
    all.remove();
    const s = getComputedStyle(to);
    const lamp = document.querySelector("body > #light");
    return {
      fixed, edges, texts: texts.filter(([, c]) => c < 4.5), base: base.slice(0, 3).join(),
      plain: ["--accent", "--radius", "--space", "--primary", "--bad"].map((v) => s.getPropertyValue(v)).join(),
      lit: document.body.hasAttribute("data-lit") || getComputedStyle(lamp).opacity !== "0",
      extra: ["material", "edge", "density", "feel", "titles", "lists", "icons"].filter((k) => document.body.dataset[k]), level: document.body.dataset.level,
      theme: s.colorScheme, size: s.fontSize,
    };
  }, box));
  const { look } = (await page.evaluate(async () => (await import("/api.js")).run("look"))).now;
  /** 直接换上并保留。 */
  const put = (change) => page.evaluate(async (l) => {
    const { endTrying, use } = await import("/look.js");
    await use({ look: l });
    await endTrying(true);
  }, { ...look, ...change });
  const usual = {};
  for (const mode of ["light", "dark"]) {
    await put({ mode });
    await go("#/approvals");
    await until("默认的", () => page.evaluate((m) => document.documentElement.dataset.theme === m && document.body.dataset.level === "ground", mode));
    usual[mode] = await seen("#main > .page");
  }
  const loud = { accent: "#ff2bd6", glow: ["#ff0000", "#00ff00", "#0000ff"], effects: "strong", edge: "glow", material: "glass", radius: 0, density: "roomy", icons: "mono", titles: "large", lists: "apart", press: "glow" };
  for (const [name, mode, background] of [["近黑", "dark", "#05030f"], ["最浅", "light", "#ffffff"], ["最艳", "light", "#ff0000"], ["深色时最艳", "dark", "#00ff40"]]) {
    await put({ ...loud, mode, background });
    let base;
    for (const p of FAST ? pages.slice(0, 5) : pages) {
      await go(p);
      await until("换到这一页", () => page.evaluate((n) => document.body.dataset.page === n, p.slice(2).split("/")[0]));
      const s = await seen("#main > .page");
      const at = `${name} ${p}`;
      assert.deepEqual([s.texts, s.lit, s.extra, s.level], [[], false, [], "ground"], at);
      assert.deepEqual([s.fixed, s.plain], [usual[mode].fixed, usual[mode].plain], at);
      assert.ok(s.edges.every((c) => c >= 3), `${at}：${s.edges}`);
      assert.equal(s.base, base ??= s.base, at);
    }
    await go("#/apps");
    await until("首页", () => page.evaluate(() => document.body.dataset.level === "full"));
    assert.equal((await page.evaluate(() => getComputedStyle(document.body).backgroundColor.match(/\d+/g).join())), base, `${name}：和首页同一种底色`);
    if (name === "近黑") assert.notEqual(base, usual.dark.base);
  }
  // 从自己有外观的应用里弹出来的，照整体的
  await put({ ...loud, mode: "dark", background: "#05030f", font_size: 15 });
  await page.evaluate(async (app) => (await import("/look.js")).change("set_app_look", { app, look: { accent: "#ff0000", font_size: 22, radius: 28 } }), id);
  await go(`#/open/${id}`);
  await until("应用自己的字号", () => page.evaluate(() => document.documentElement.style.getPropertyValue("--font") === "1.375rem"));
  await page.evaluate(async () => { const { confirm } = await import("/dom.js"); confirm({ title: "试一下", body: "看看", ok: "好" }); });
  await page.waitForSelector("dialog[open]");
  const s = await seen("dialog[open]");
  assert.deepEqual([s.texts, s.fixed, s.plain, s.theme, s.size], [[], usual.dark.fixed, usual.dark.plain, "dark", "15px"], "对话框");
  await page.keyboard.press("Escape");
  await page.evaluate(async (app) => (await import("/look.js")).change("set_app_look", { app, look: {} }), id);
  await cli("look", "reset");
  await go("#/apps");
}

/** 用 Tab 走到一个按钮（或 `t` 找到的元素），再按键。 */
async function keyboard(t, key = "Enter") {
  const h = await until(`按钮“${t}”`, () => (typeof t === "string" ? find(t, "#main") : t()));
  await page.focus("#main");
  for (let i = 0; i < 40; i++) {
    await page.keyboard.press("Tab");
    if (await h.evaluate((e) => document.activeElement === e)) return page.keyboard.press(key);
  }
  throw new Error(`Tab 到不了“${t}”`);
}

/** 本机另一个端口上的网页：同站，收得到 cookie，但仍然什么都做不了。 */
async function evilSite(origin) {
  let cookie;
  const server = http.createServer((q, r) => {
    cookie ??= q.headers.cookie;
    r.setHeader("Content-Type", "text/html").end("<iframe></iframe>");
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const p = await context.newPage();
  await p.goto(`http://127.0.0.1:${server.address().port}/api/x`);
  const r = await p.evaluate(async (origin) => {
    const send = async (init) => {
      try { return (await fetch(`${origin}/api/command`, { method: "POST", credentials: "include", body: '{"command":"apps"}', ...init })).status; } catch { return "拦住"; }
    };
    const frame = document.querySelector("iframe");
    const loaded = new Promise((r) => { frame.onload = r; setTimeout(r, 3000); });
    frame.src = `${origin}/`;
    await loaded;
    let inside;
    try { inside = frame.contentWindow.document.body?.innerText ?? null; } catch { inside = "跨源"; }
    const script = await new Promise((r) => {
      const s = document.createElement("script");
      s.onload = () => r("装上了");
      s.onerror = () => r("拦住");
      s.src = `${origin}/api.js`;
      document.head.append(s);
    });
    return {
      json: await send({ headers: { "Content-Type": "application/json" } }),
      simple: await send({ headers: { "Content-Type": "text/plain" } }),
      opaque: await fetch(`${origin}/api/command`, { method: "POST", mode: "no-cors", credentials: "include", body: "{}" }).then((r) => r.type, () => "拦住"),
      inside, script, frames: frame.contentWindow.length,
    };
  }, origin);
  assert.equal(r.json, "拦住");
  assert.equal(r.simple, "拦住");
  // iframe 里是浏览器的“拒绝显示”页
  const frame = p.frames().find((f) => f !== p.mainFrame());
  assert.ok(!frame.url().startsWith(origin) || !(await frame.$("#nav").catch(() => null)), "不能被嵌入");
  // 就算带着收到的 cookie 直接来，没有令牌也不行
  const stolen = await fetch(`${origin}/api/command`, { method: "POST", body: '{"command":"apps"}', headers: { "Content-Type": "application/json", Origin: origin, Cookie: cookie ?? "" } });
  assert.equal(stolen.status, 401);
  console.log(`          另一个端口${cookie ? "收到了 cookie" : "没有收到 cookie"}，没有令牌仍被拒绝`);
  await p.close();
  server.close();
}

/** 页面自己的限制（http.rs 的 CSP）在每种浏览器上都要真的起作用。 */
async function lockedDown(origin) {
  let received = 0;
  const server = http.createServer((q, r) => {
    received++;
    r.setHeader("Access-Control-Allow-Origin", "*").end("x");
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const p = await context.newPage(); // 故意违反，会有很多报错，不用 watch
  await p.goto(`${origin}/`);
  await p.waitForSelector("#main *");
  const outside = `http://127.0.0.1:${server.address().port}/x`;
  const allowed = await p.evaluate(async (outside) => {
    const make = (tag, props) => Object.assign(document.createElement(tag), props);
    const wait = (ms) => new Promise((r) => setTimeout(r, ms));
    const ways = {
      请求: () => fetch(outside),
      图片: () => new Promise((ok, no) => document.body.append(make("img", { src: outside, onerror: no, onload: ok }))),
      连接: () => new Promise((ok, no) => Object.assign(new WebSocket(outside.replace("http", "ws")), { onopen: ok, onerror: no })),
      写标签: () => { document.createElement("div").innerHTML = "<b>x</b>"; },
      执行文字: () => (0, eval)("1"),
      内联脚本: async () => { document.head.append(make("script", { textContent: "window.ran = 1" })); if (!window.ran) throw new Error(); },
      内联样式: async () => { document.head.append(make("style", { textContent: "body { opacity: .5 }" })); if (getComputedStyle(document.body).opacity !== "0.5") throw new Error(); },
    };
    const out = [];
    for (const [name, f] of Object.entries(ways)) {
      try { await Promise.race([f(), wait(3000).then(() => { throw new Error(); })]); out.push(name); } catch { /* 拦住了 */ }
    }
    // 这些拦没拦住要看对方有没有收到；有的浏览器会抛错
    const form = make("form", { action: outside, method: "post", target: "elsewhere" });
    document.body.append(form, make("iframe", { name: "elsewhere" }));
    for (const f of [() => navigator.sendBeacon(outside, "x"), () => document.body.append(make("iframe", { src: outside })), () => form.submit()]) {
      try { f(); } catch { /* 拦住了 */ }
    }
    await wait(1000);
    return out;
  }, outside);
  assert.deepEqual([allowed, received], [[], 0]);
  await p.close();
  server.close();
}

async function downloads() {
  const blob = page.evaluate(() => new Promise((r) => {
    const make = URL.createObjectURL;
    URL.createObjectURL = (b) => { b.text().then(r); return make.call(URL, b); };
  }));
  await click("导出");
  const lines = (await blob).trim().split("\n");
  const n = (await cli("export")).trim().split("\n").length;
  assert.ok(lines.length === n && lines.every((l) => JSON.parse(l).id), `${lines.length} ${n}`);
}

/** “许愿”那份要的：待办、记账里各存一点，“系统设置”画不出来。 */
async function someApps() {
  await host.sample("todo", "expense");
  await go("#/open/todo");
  await type(".app-ui input[name=field-title]", "买牛奶");
  await page.keyboard.press("Enter");
  await see("还有 1 件");
  await go("#/open/expense");
  await type(".app-ui input[name=field-amount]", "23.5");
  await page.click(".app-ui input[name=field-kind][value=吃饭]");
  await click("记下", ".app-ui");
  await see("¥23.50");
  await host.panel();
  await host.enable("panel");
  await go("#/open/panel");
  await click("画一个死循环", ".app-ui");
  await see("它的界面现在画不出来", 30000);
}

/** 分成几份同时跑，各有各的数据目录，互不依赖；名字和 run.py 里的一样。一份里的按顺序做。 */
/** “关于”：上面说的那一版和“改了什么”列的要对得上，比它新却装不了的另外说。 */
async function newVersions() {
  step("有新版本时说哪一版");
  const got = await page.evaluate(async () => {
    const { which } = await import("/about.js");
    const say = (...packages) => {
      const newer = packages.map((n, i) => ({ name: `v${packages.length - i}`, packages: Array(n).fill({}) }));
      const { top, since, later } = which({ updates: { newer } });
      return [top.name, since.map((r) => r.name).join(), later?.name ?? ""];
    };
    return [say(0, 1, 0, 1), say(1, 0), say(0, 0), say(0, 0, 2)];
  });
  assert.deepEqual(got, [["v3", "v3,v2,v1", "v4"], ["v2", "v2,v1", ""], ["v2", "v2,v1", ""], ["v1", "v1", "v3"]]);
}

const PARTS = {
  过期: [open, expiry],
  界面: [open, newVersions, appPages, () => host.wish_command(), home],
  许愿: [open, someApps, wishes, removing],
  模型: [open, () => host.sample("tidy-downloads"), models],
  批准: [open, () => host.drink(), approving, offline, asking, quitting],
  基本: [basics, folders, tightening, mails],
  设备: [() => devices({ host, context, page, until, sleep, step, shot })],
};

let code = 0;
try {
  const [first, ...rest] = PARTS[process.env.UI_PART];
  await first();
  expectErrors = false;
  for (const f of rest) await f();
  assert.deepEqual(errors, []);
  step("全部通过");
} catch (e) {
  code = 1;
  console.log(e.stack ?? e);
  console.log(errors.join("\n"));
  await page.screenshot({ path: "/box/shots/failed.png", fullPage: true }).catch(() => {});
}
// 结果已经定了；替安卓那一页转的请求可能还没答完，关了就不管
process.on("unhandledRejection", () => {});
await browser.close();
process.exit(code);
