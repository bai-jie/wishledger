// 打开另一台设备（docs/design/devices.md 的“打开另一台的页面”）：两个真的常驻进程，中间是真的网络进程；
// 还有一台不怀好意的。是 e2e.mjs 的“设备”那一份，工具也用那里的。
import assert from "node:assert/strict";
import http from "node:http";
import { NAME } from "./browsers.mjs";

export async function devices({ host, context, page, until, sleep, step, shot }) {
  const { bad } = await host.devices();
  await page.goto(await host.url());
  await page.waitForSelector("#nav a");
  const { origin } = new URL(page.url());
  const { me, far } = await pairing({ host, page, until, step, shot });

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

  step("另一台上等着批准的，这一台也看得到，点开就是那一张；答复了就收起来");
  await page.goto(`${origin}/#/apps`);
  await page.waitForSelector("#nav a");
  const own = () => page.$eval("#main", (e) => e.innerText);
  const elsewhere = () => page.evaluate(() => import("/api.js").then((m) => m.status()).then((s) => s.elsewhere));
  const trigger = () => { host.far_cli("trigger", "jotter").catch(() => {}); };
  trigger();
  const [wait] = await until("那台有一个在等", async () => { const all = await farData("approvals"); return all.length > 0 && all; });
  await sleep(3000);
  assert.deepEqual(await elsewhere(), [], "只能操作的不告诉");
  await host.far_ask({ command: "set_device_rights", device: me, rights: "approve" });
  await until("首页写着是哪一台", async () => (await own()).includes("“书房电脑”，等你批准"));
  assert.ok(!(await own()).includes("notes.example.com"), "不写请求的内容");
  await shot("别的设备等着批准-首页", { only: ["", "-手机"] });
  await page.evaluate(() => { location.hash = "#/approvals"; });
  await until("待批准那一页也有", async () => (await own()).includes("别的设备上的"));
  await page.click("#main a.row[href^='#/there/']");
  await connected();
  await until("到了那一张卡", () => inside().$(`#ask-${wait.id}`));
  await click("批准", "#main");
  await until("那台发出去了", async () => (await sent()).at(-1) === "自己发的");
  await page.goto(`${origin}/#/apps`);
  await page.waitForSelector("#nav a");
  await until("这一台收起来了", async () => (await elsewhere()).length === 0 && !(await own()).includes("等你批准"));
  trigger();
  await until("又有一个", async () => (await own()).includes("“书房电脑”，等你批准"));
  const [next] = await farData("approvals");
  assert.equal((await host.far_cli("reject", String(next.id), next.digest)).code, 0);
  await until("在那台上答复了，这里也收起来", async () => !(await own()).includes("等你批准"));
  await host.far_ask({ command: "set_device_rights", device: me, rights: "operate" });
  await page.goto(`${origin}/there/${far}`);
  await connected();

  step("另一台的“花费”：只能操作也看得到，点一次到它自己那一页");
  assert.equal((await host.far_cli("models", "add-service", await host.chat_service(), "--title", "陪聊", "--no-key")).code, 0);
  const [service] = (await farData("models")).services;
  assert.equal((await host.far_cli("models", "add", service.id, "fake/quick", "--title", "快的")).code, 0);
  const notice = (await host.far_ask({ command: "wish_notice" })).data;
  await host.far_ask({ command: "accept_wish_notice", to: notice.to });
  await host.far_ask({ command: "wish", text: "每天提醒我浇花" });
  await go("#/resources/costs");
  await says("24 小时内一共问了");
  await until("那次许愿", async () => {
    const a = await inside().$("#main a.row[href^='#/wish/']");
    await a?.click();
    return !!a;
  });
  await says("每天提醒我浇花");
  await click("花费", "#main");
  await says("24 小时内一共问了");
  await shot("另一台设备-花费", { only: ["", "-手机"] });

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

  // 后退离开的，不管从哪一页来，都停在“我的设备”，刚回来时点的不算（return.js）
  await page.goto(`${origin}/#/approvals`);
  await page.goto(`${origin}/there/${far}`);
  await page.goBack();
  await page.waitForSelector("#nav a[href='#/apps']");
  assert.equal(page.url(), `${origin}/#/devices`);
  const early = await page.evaluate(() => {
    document.querySelector("#nav a[href='#/apps']").click();
    return performance.now() < 1000;
  });
  if (early) assert.equal(page.url(), `${origin}/#/devices`, "刚回来时点的不算");
  await sleep(1100);
  await page.click("#nav a[href='#/apps']");
  await until("过一会儿就点得了", () => page.url() === `${origin}/#/apps`);

  await hostile({ context, origin, far, bad, until, sleep, step, bar, inside });
  // 关掉：回到自己的页面，还登录着
  await page.goto(`${origin}/there/${far}`);
  await page.evaluate(() => [...document.querySelectorAll("#there button")].find((b) => b.innerText === "关掉").click());
  await page.waitForSelector("#nav a");

  step("在“我的设备”里移除：问一次，然后不再认得");
  await until("回到了“我的设备”", () => page.evaluate(() => location.hash === "#/devices"));
  await page.evaluate((k) => { location.hash = `#/devices/${k}`; }, bad);
  await until("坏电脑的一页", async () => (await page.$eval("#main", (e) => e.innerText)).includes("马上断开，不再认得它"));
  const press = (root) => page.evaluate((root) => [...document.querySelectorAll(`${root} button`)].find((b) => b.innerText === "移除").click(), root);
  await press("#main");
  await page.waitForSelector("dialog[open]");
  await sleep(500);
  await press("dialog[open]");
  await until("列表里没有了", async () => {
    const { devices: left } = (await host.ask({ command: "devices" })).data;
    return !left.some((d) => d.key === bad) && page.evaluate(() => location.hash === "#/devices" && !document.querySelector("#main").innerText.includes("坏电脑"));
  });
}

/** 在“我的设备”里和书房电脑配对，再打开它。返回两台的设备公钥。 */
async function pairing({ host, page, until, step, shot }) {
  const text = () => page.$eval("#main", (e) => e.innerText);
  const says = (t) => until(`写着“${t}”`, async () => (await text()).includes(t));
  const click = (t, root = "#main") => until(`按钮“${t}”`, () => page.evaluate((t, root) => {
    const b = [...document.querySelectorAll(`${root} :is(button, a, label)`)].find((e) => e.innerText.trim() === t && e.checkVisibility() && !e.disabled);
    b?.click();
    return !!b;
  }, t, root));
  const far = async (command) => (await host.far_ask(command)).data;
  const asking = () => until("那台有人来配对", async () => {
    const p = await far({ command: "pairing" });
    return p.is === "asking" && p.guest;
  });

  step("配对：粘贴另一台的配对码，两边数字一样，那边同意了才成");
  await page.evaluate(() => { location.hash = "#/me"; });
  await until("“我的”里有这一页", async () => (await text()).includes("我的设备"));
  await page.evaluate(() => { location.hash = "#/devices"; });
  await says("坏电脑");
  await click("加一台");
  await page.waitForSelector("textarea[name=code]");
  const paste = async (code) => {
    await page.$eval("textarea[name=code]", (e, code) => { e.value = code; }, code);
    await click("配对");
  };
  await paste((await far({ command: "start_pairing" })).code);
  let guest = await asking();
  assert.equal(guest.said, "笔记本");
  await until("数字一样", async () => (await text()).includes(guest.number));
  await shot("配对-等那边同意", { only: ["", "-手机"] });
  await far({ command: "stop_pairing" });
  await says("没有配对");
  assert.ok(!(await far({ command: "devices" })).devices.length, "没有同意就不记下");

  await paste((await far({ command: "start_pairing" })).code);
  guest = await asking();
  await far({ command: "accept_pairing", device: guest.key, name: "笔记本", mine: true, rights: "approve" });
  await until("配好了，到了那台的一页", () => page.evaluate(() => /^#\/devices\/[0-9a-f]{64}$/.test(location.hash)));
  await says("能操作，也能替它批准");
  const key = await page.evaluate(() => location.hash.split("/").at(-1));

  step("在这一台上显示配对码：对方来了要在这里同意；走开就作废");
  await page.evaluate(() => { location.hash = "#/devices/add"; });
  await click("显示配对码");
  const code = () => page.$eval(".pair-code", (e) => e.innerText);
  await until("配对码", async () => !!(await page.$(".pair-code")));
  await shot("配对-配对码", { only: ["", "-深色", "-手机"] });
  const left = await code();
  await page.evaluate(() => { location.hash = "#/devices"; });
  await until("走开就停了", async () => (await host.ask({ command: "pairing" })).data.is === "idle");
  await assert.rejects(host.far_ask({ command: "join_device", code: left, mine: true }));
  await click("加一台");
  await click("显示配对码");
  await until("新的配对码", async () => !!(await page.$(".pair-code")) && await code() !== left);
  await host.far_join(await code());
  await says("以前配对过，你叫它“书房电脑”");
  const { number } = (await host.ask({ command: "pairing" })).data.guest;
  await says(number);
  await shot("配对-要不要同意", { only: ["", "-深色", "-手机"] });
  await click("同意");
  await until("到了那台的一页", () => page.evaluate((k) => location.hash === `#/devices/${k}`, key));

  step("“我的设备”：在不在线、改名字、打开它");
  await says("在线，直连");
  await page.$eval(".page input[name=name]", (e) => { e.value = "书房"; e.dispatchEvent(new Event("input", { bubbles: true })); });
  await click("保存", "[data-keep=name]");
  await until("改了名字", async () => (await page.$eval("h1", (e) => e.innerText)) === "书房");
  await host.ask({ command: "rename_device", device: key, name: "书房电脑" });
  await shot("我的设备-一台", { only: ["", "-手机"] });
  await page.evaluate(() => { location.hash = "#/devices"; });
  await says("书房电脑");
  await shot("我的设备", { only: ["", "-深色", "-手机"] });

  step("书房电脑介绍来一台：两台上数字一样，在这里同意；它在书房电脑上移除了，这里也跟着移除");
  const pad = await host.pad_joins();
  await says("它说自己叫“平板”");
  assert.ok((await text()).includes("“书房电脑”介绍的"));
  await page.click(`#main a.row[href="#/devices/new-${pad}"]`);
  await says("要认得这台设备吗？");
  const there = await until("平板上也有这一台", async () => (await host.pad_ask({ command: "devices" })).data.introduced?.find((x) => x.key === guest.key));
  assert.match(there.number, /^\d{4}( \d{4}){3}$/);
  assert.equal(await page.$eval(".pair-number", (e) => e.innerText.trim()), there.number);
  await shot("介绍-要不要认得", { only: ["", "-深色", "-手机"] });
  assert.ok(!(await host.ask({ command: "devices" })).data.devices.some((d) => d.key === pad), "没有同意就不认得");
  await click("同意");
  await until("到了平板的一页", () => page.evaluate((k) => location.hash === `#/devices/${k}`, pad));
  await says("等它那边同意");
  await says(there.number);
  const mine = (await host.ask({ command: "devices" })).data.devices.find((d) => d.key === pad);
  assert.deepEqual([mine.rights, mine.mine], ["none", true]);
  await host.pad_ask({ command: "accept_introduced", device: guest.key, name: "笔记本" });
  await says("在线，直连");
  await host.far_ask({ command: "remove_device", device: pad });
  await says("不认得这台设备");
  await page.evaluate(() => { location.hash = "#/devices"; });
  await says("在别的设备上移除的");
  assert.match(await text(), /“平板”\s*“书房电脑”说的/);
  await shot("介绍-别的设备上移除的", { only: ["", "-手机"] });
  await host.pad_leaves();

  step("书房电脑给这一台一条密钥：看过、同意才有，值不出现在页面上");
  const value = "sk-FAKE-ui-0123456789";
  const { id: secret } = (await host.far_ask({ command: "set_secret", title: "试验", send_to: "api.example.com", value })).data;
  await host.far_ask({ command: "give_secrets", device: guest.key, secrets: [secret] });
  await says("要给这一台密钥的");
  await page.click(`#main a.row[href="#/devices/gift-${key}"]`);
  await says("只会发给 api.example.com");
  await shot("给密钥-要不要收", { only: ["", "-深色", "-手机"] });
  assert.ok(!(await host.ask({ command: "secrets" })).data.some((x) => x.title === "试验"), "没有同意就没有");
  await click("同意收下");
  await until("收下了", async () => (await host.ask({ command: "secrets" })).data.some((x) => x.title === "试验"));
  await until("到了密钥那一页", () => page.evaluate(() => location.hash === "#/resources"));
  assert.ok(!(await page.content()).includes(value));
  assert.equal((await host.far_ask({ command: "giving" })).data.given[0].stored, true);
  await page.evaluate((k) => { location.hash = `#/devices/${k}`; }, key);
  await click("打开它的页面");
  // 装完再走，不然 Firefox 会说有文件没取到
  await until("打开了", async () => page.url().endsWith(`/there/${key}`)
    && !!(await page.frames().find((f) => f.url().startsWith("http://localhost:"))?.$("#nav a")));
  return { me: guest.key, far: key };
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
  // 正在换页时问不到，不能一直等
  const ready = async () => !!inside(p) && Promise.race([
    inside(p).evaluate(() => window.ready === true).catch(() => false), sleep(500).then(() => false)]);
  const open = async () => {
    await p.goto(`${origin}/#/me`);
    await p.goto(url);
    // 按钮先画出来，evil.js 要另外取：没有运行就点，什么都不会发生
    await until("坏电脑的页面", ready);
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
    // WebKit、Firefox 里框能让整个窗口后退，拦不住；只能回到这一台自己的“我的设备”（return.js）
    if (NAME !== "chromium" && way === "退回上一页" && p.url() !== url) {
      await until("停在“我的设备”", () => p.url() === `${own}/#/devices`);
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
    const alive = await ready();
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
