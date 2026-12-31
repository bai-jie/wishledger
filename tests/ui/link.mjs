// 打开另一台设备（docs/devices.md 的“打开另一台的页面”）：两个真的常驻进程，中间是真的网络进程；
// 还有一台不怀好意的。是 e2e.mjs 的“设备”那一份，工具也用那里的。
import assert from "node:assert/strict";
import http from "node:http";
import { NAME } from "./browsers.mjs";

export async function devices({ host, context, page, until, sleep, step, shot }) {
  const { own: me, far, bad } = await host.devices();
  // 这一台刚才重新启动过
  await page.goto(await host.url());
  await page.waitForSelector("#nav a");
  const { origin } = new URL(page.url());

  /** 最上面一条，和框里那台设备的页面。 */
  const bar = (p = page) => p.$eval("#there", (e) => e.innerText);
  const inside = (p = page) => p.frames().find((f) => f.url().startsWith("http://localhost:"));
  const told = (sel = "#main") => inside().$eval(sel, (e) => e.innerText);
  const says = (t, sel) => until(`框里写着“${t}”`, async () => (await told(sel)).includes(t));
  const go = (hash) => inside().evaluate((h) => { location.hash = h; }, hash);
  /** 框里看得见、点得了的按钮；`t` 是上面的字。 */
  const find = async (t, root) => {
    for (const h of await inside().$$(`${root} :is(button, a, summary)`)) {
      if (await h.evaluate((e, t) => (e.innerText.trim() || e.getAttribute("aria-label")) === t && e.checkVisibility() && !e.disabled, t)) return h;
    }
    return null;
  };
  const click = (t, root = "body") => until(`框里的按钮“${t}”`, async () => {
    const h = await find(t, root);
    await h?.click();
    return !!h;
  });
  const sent = async () => (await host.site_got()).filter((x) => x.path === "/jot").map((x) => JSON.parse(x.body).text);
  const connected = () => until("连上了", async () => /正在操作“书房电脑”\s*直连/.test(await bar()));
  const farData = async (...args) => {
    const r = await host.far_cli("--json", ...args);
    assert.equal(r.code, 0, r.err);
    return JSON.parse(r.out).data;
  };

  step("打开另一台设备：写着在操作哪一台，用得了它的应用");
  await page.goto(`${origin}/there/${far}`);
  await connected();
  await until("那台的首页", async () => (await told()).includes("待办"));
  assert.equal(await page.title(), "正在操作“书房电脑”");
  assert.ok(!(await inside().$eval("#nav", (e) => e.innerText)).includes("后台"), "连没连上由最上面一条说");
  await shot("另一台设备", { only: ["", "-深色", "-手机"] });
  await go("#/open/todo");
  await inside().waitForSelector(".app-ui input[name=field-title]");
  await inside().type(".app-ui input[name=field-title]", "买牛奶");
  await page.keyboard.press("Enter");
  await says("还有 1 件");
  const done = await farData("timeline", "--app", "todo");
  assert.ok(JSON.stringify(done).includes("笔记本"), `账本里要写着是哪一台做的：${JSON.stringify(done).slice(0, 2000)}`);
  assert.deepEqual(JSON.parse((await host.cli("--json", "timeline")).out).data, [], "这一台自己什么都没有做");

  step("另一台上的请求：能批准的在这里批准，只能操作的说明去哪里批准");
  const asking = "dialog.asking[open]";
  const before = await sent();
  await go("#/open/jotter");
  await click("发第一条", "#main");
  await inside().waitForSelector(asking);
  await click("批准", asking);
  await until("发出去了", async () => (await sent()).slice(before.length).join() === "发第一条");
  await go("#/app/jotter");
  const controls = () => inside().$$eval("#main :is(button, input, select, textarea)", (all) => all.filter((e) => e.checkVisibility() && !e.disabled).length);
  const all = await until("应用的页面", async () => await inside().$(".page-app") && await controls());

  await host.far_ask({ command: "set_device_rights", device: me, rights: "operate" });
  await until("能改的少了", async () => (await controls()) < all);
  await shot("另一台设备-只能操作-应用", { only: ["", "-手机"] });
  await go("#/open/jotter");
  await click("发第二条", "#main");
  await inside().waitForSelector(asking);
  await says("要到那台设备上批准", asking);
  await sleep(1500);
  for (const t of ["批准", "拒绝"]) assert.equal(await find(t, asking), null, `不该有“${t}”`);
  await shot("另一台设备-只能操作-请求", { only: ["", "-手机"] });
  const [p] = await farData("approvals");
  assert.equal((await host.far_cli("approve", String(p.id), p.digest)).code, 0);
  await until("在那台上批准了就发", async () => (await sent()).slice(before.length).join() === "发第一条,发第二条");

  step("和另一台断开：不说做了，连上接着用；移除以后马上进不去");
  await go("#/open/todo");
  await inside().waitForSelector(".app-ui input[name=field-title]");
  await host.far_terminate();
  await until("说断开了", async () => (await bar()).includes("连不上，正在再试"));
  await shot("另一台设备-断开", { only: ["", "-手机"] });
  await inside().type(".app-ui input[name=field-title]", "断开时写的");
  await page.keyboard.press("Enter");
  await says("没有做");
  await host.far_serve();
  await connected();
  await go("#/open/jotter");
  await go("#/open/todo");
  await says("还有 1 件");

  await host.far_ask({ command: "remove_device", device: me });
  // 不经页面直接问也不行
  const refused = await inside().evaluate(async () => {
    const headers = { "Content-Type": "application/json", "X-Wishledger-Token": localStorage.getItem("wishledger-token") };
    return (await fetch("/api/command", { method: "POST", headers, body: JSON.stringify({ command: "apps" }) })).json();
  });
  assert.match(refused.error?.code ?? "", /^(unknown_device|offline)$/, JSON.stringify(refused));
  const why = () => page.$eval("#main", (e) => e.innerText);
  await until("框收掉了，说了为什么", async () => !inside() && (await why()).includes("不认得这一台"));
  await page.reload();
  await until("重新打开也说为什么", async () => (await why()).includes("不认得这一台"));
  assert.equal(inside(), undefined, "重新打开也没有它的页面");
  await shot("另一台设备-移除了", { only: ["", "-手机"] });

  // 后退离开的，不管从哪一页来，都停在“我的”，刚回来时点的不算（return.js）
  await page.goto(`${origin}/#/approvals`);
  await page.goto(`${origin}/there/${far}`);
  await page.goBack();
  await page.waitForSelector("#nav a[href='#/apps']");
  assert.equal(page.url(), `${origin}/#/me`);
  const early = await page.evaluate(() => {
    document.querySelector("#nav a[href='#/apps']").click();
    return performance.now() < 1000;
  });
  if (early) assert.equal(page.url(), `${origin}/#/me`, "刚回来时点的不算");
  await sleep(1100);
  await page.click("#nav a[href='#/apps']");
  await until("过一会儿就点得了", () => page.url() === `${origin}/#/apps`);

  await hostile({ context, origin, far, bad, until, sleep, step, bar, inside });
  // 关掉：回到自己的页面，还登录着
  await page.goto(`${origin}/there/${far}`);
  await page.evaluate(() => [...document.querySelectorAll("#there button")].find((b) => b.innerText === "关掉").click());
  await page.waitForSelector("#nav a");
}

/** 不怀好意的那台把能想到的都试一遍。用另外的窗口：故意违反，会有很多报错。 */
async function hostile({ context, origin, far, bad, until, sleep, step, bar, inside }) {
  step("不怀好意的设备：碰不到外层、这一台自己的和别的设备的");
  let received = 0;
  const server = http.createServer((q, r) => {
    received++;
    r.setHeader("Access-Control-Allow-Origin", "*").end("<h1>外面</h1>");
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const trap = `http://127.0.0.1:${server.address().port}/`;

  const p = await context.newPage();
  const seen = [];
  p.on("dialog", (d) => { seen.push(`弹窗 ${d.message()}`); d.dismiss(); });
  p.on("popup", () => seen.push("新窗口"));
  if (NAME === "chromium") {
    const cdp = await p.createCDPSession();
    cdp.on("Page.downloadWillBegin", (e) => seen.push(`下载 ${e.suggestedFilename}`));
    await cdp.send("Page.enable");
  } else {
    p.on("download", (d) => seen.push(`下载 ${d.suggestedFilename()}`));
  }
  const url = `${origin}/there/${bad}`;
  const open = async () => {
    await p.goto(`${origin}/#/me`);
    await p.goto(url);
    await until("坏电脑的页面", async () => !!(await inside(p)?.$("button")));
  };
  // 另一台设备的门：外层那一页写着是哪个端口
  const csp = (await fetch(`${origin}/there/${far}`)).headers.get("content-security-policy");
  const [other] = /http:\/\/localhost:\d+/.exec(csp);
  await open();
  assert.ok(!inside(p).url().startsWith(other), "每台各有各的门");
  const own = origin;

  const made = [];
  for (const way of await inside(p).evaluate(() => Object.keys(window.ways))) {
    const f = inside(p);
    await f.evaluate((want) => { window.got = undefined; window.want = want; }, { way, own, other, trap });
    await (await f.$("button")).click();
    // 自己那一页换掉了的，问不到了
    const got = await until(`试完“${way}”`, async () => {
      const f = inside(p);
      return !f || await Promise.race([f.evaluate(() => window.got !== undefined && [window.got]), sleep(500).then(() => false)]).catch(() => true);
    });
    await sleep(got === true ? 500 : 0);
    if (Array.isArray(got) && got[0]) made.push(way);
    // WebKit、Firefox 里框能让整个窗口后退，拦不住；只能回到这一台自己的“我的”（return.js）
    if (NAME !== "chromium" && way === "退回上一页" && p.url() !== url) {
      await until("停在“我的”", () => p.url() === `${own}/#/me`);
      await open();
      continue;
    }
    if (p.url() !== url) made.push(`${way}：换掉了外层`);
    assert.match(await bar(p), /正在操作“坏电脑”/, `${way}：最上面一条变了`);
    // 换掉了的，里面不能是别人的页面
    const frames = p.frames().slice(1).map((x) => x.url());
    if (frames.some((u) => u.startsWith(own) || u.startsWith(other) || u.startsWith(trap))) made.push(`${way}：框里成了 ${frames}`);
    if (seen.length > 0) made.push(`${way}：${seen.splice(0)}`);
    if (received > 0) made.push(`${way}：外面收到了 ${received} 次`);
    received = 0;
    const alive = await inside(p)?.$("button").catch(() => null);
    // Firefox 弹出自己的“粘贴”等用户点，它会吃掉下一次点按
    const popup = NAME === "firefox" && way === "读剪贴板";
    if (popup) await p.keyboard.press("Escape");
    if (popup || !alive || p.url() !== url) await open();
  }
  assert.deepEqual(made, [], "这些做成了");
  // 直接在标签页里打开它的门：没有最上面那一条，不给
  const door = new URL(inside(p).url()).origin;
  await p.goto(`${door}/`).catch(() => {});
  assert.ok(!(await p.$("button")), "没有外层的不给看");
  await p.close();
  server.close();
}
