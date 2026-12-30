// 在容器里运行，由 showcase.py --cost 启动：滚动、换页、拖面板时，浏览器为每一帧做了多少事。
// 时间是处理器真正花在它上面的，被别的程序抢走的不算；但机器忙时，同一个动作两次仍能差两三倍：要在同一台、空着的机器上，改前改后交替着各量三遍。不算进测试过没过。
// 放慢的只有页面的主线程（脚本、样式、排版、绘制、提交）；合成、栅格、上屏在别的线程，没有显卡时由处理器做，手机上由显卡做。
import fs from "node:fs";
import { launch } from "/ui/browsers.mjs";

const [base, ...words] = process.argv.slice(2);
const LOOKS = { 默认: "", 清透: "glass", 柔彩: "tonal" };
const RATES = [4, 6];
/** 60 帧时一帧有多久。 */
const FRAME = 1000 / 60;
const times = Number(words.find((w) => /^\d+$/.test(w)) ?? 1);
const chosen = (names) => names.filter((n) => words.includes(n));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const mid = (all) => [...all].sort((a, b) => a - b)[Math.floor(all.length / 2)];

// ---------- 示意数据：用现成的状态拼，内容够长 ----------

const groups = await (await fetch(`${base}/showcase/states.json`)).json();
const states = groups.flatMap((g) => g.states);
const answers = (id) => states.find((s) => s.id === id).answers;
const repeat = (n, from, f) => Array.from({ length: n }, (_, i) => f(from[i % from.length], i));
const phone = groups.find((g) => g.id === "moves").answers;
const TALK = answers("chat-rich")["app_view w"].view.children[0].messages;
const STORY = TALK[1].text;
const long = {
  id: "cost", title: "很长", page: "#/apps", answers: {
    ...phone,
    apps: repeat(40, phone.apps, (a, i) => (i < phone.apps.length ? a : { ...a, app: `more-${i}`, name: `第 ${i} 个应用` })),
    timeline: repeat(90, groups.find((g) => g.id === "timeline").answers.timeline, (e, i) => ({ ...e, run_id: e.run_id === null ? null : 2000 + i, time: `@-${i * 40}m` })),
    approvals: ["approvals", "approvals-edit", "approvals-send", "approvals-send-items", "approvals-long", "approvals-elsewhere"]
      .flatMap((id) => answers(id).approvals).map((p, i) => ({ ...p, id: 700 + i, digest: `d${i}` })),
    "run 2001": { $like: "run", entry: { $like: "entry.files", run_id: 2001 }, operations: repeat(80, [{ $like: "op.move" }, { $like: "op.move2" }], (o, i) => ({ ...o, request_id: 3000 + i })) },
    "app_view longs": { ...answers("open-long-first")["app_view longs"], view: { type: "column", children: [{ type: "list", title: "记下的", empty: "", items: repeat(150, [["food", "orange"], ["car", "green"], ["cart", "purple"]], ([icon, color], i) => (
      { key: `k${i}`, icon, color, title: `第 ${i} 笔`, subtitle: "和朋友一起", value: `¥${i * 7}.00`, detail: [{ type: "text", text: STORY.slice(0, 200) }, { type: "button", label: "删除这一笔", style: "danger", action: { name: "remove", data: `k${i}` } }] })) }] } },
    "app_view w": { ...answers("chat-rich")["app_view w"], view: { type: "column", children: [{ type: "chat", empty: "", action: { name: "say" }, messages: [...repeat(20, TALK, (m) => m), { role: "user", text: "再说说" }] }] } },
    chat_progress: null,
  },
};
const data = JSON.stringify([...groups, { id: "cost", title: "很长", templates: {}, answers: {}, states: [long] }]);

// ---------- 动作 ----------

const nav = (i) => `document.querySelectorAll("#nav > .nav-main a")[${i}]`;
const at = () => scrollY;
/** 每个动作：先到哪一页（`then`：再从那里进哪一页），做什么，最后核对真的做成了。滚动的三下：往下甩两次，往上划半屏。 */
const scroll = (page) => ({ page, done: [at, (y) => y > 30], act: async ({ finger }) => {
  for (const [from, to] of [[690, 250], [690, 250], [250, 500]]) {
    await finger([[0, 195, from], [200, 195, to]]);
    await sleep(400);
  }
} });
const hash = () => location.hash;
const ACTIONS = {
  首页滚动: scroll("#/apps"),
  应用页滚动: scroll("#/app/page-digest"),
  待批准滚动: scroll("#/approvals"),
  动态滚动: { ...scroll("#/timeline"), before: () => [...document.querySelectorAll("#main button")].find((b) => b.textContent === "显示更早的").click() },
  打开的应用滚动: scroll("#/open/longs"),
  底栏换页: { page: "#/apps", done: [hash, (h) => h === "#/apps"], act: async ({ tap }) => {
    for (const i of [2, 3, 0]) {
      await tap(nav(i));
      await sleep(600);
    }
  } },
  划回上一层: { page: "#/apps", then: "#/open/longs", done: [hash, (h) => h === "#/apps"], act: async ({ back }) => back() },
  划回应用: { page: "#/apps", then: "#/me", done: [hash, (h) => h === "#/apps"], act: async ({ back }) => back() },
  点开一条和拖面板: { page: "#/open/longs", done: [() => [document.querySelectorAll("dialog[open]").length, window.showcase.opened], ([n, was]) => n === 0 && was], act: async ({ tap, finger, page }) => {
    await tap(`document.querySelectorAll(".ui-list .ui-hit")[4]`);
    await sleep(600);
    const top = await page.evaluate(async () => {
      const d = document.querySelector("dialog[open]");
      window.showcase.opened = !!d;
      // 还在升起来时，量到的不是它停下的地方
      await Promise.allSettled((d ?? document.body).getAnimations().map((a) => a.finished));
      return (d ?? document.body).getBoundingClientRect().top + 30;
    });
    await finger([[0, 195, top], [250, 195, top + 150], [500, 195, top + 10], [700, 195, top + 290]]);
    await sleep(450);
  } },
  展开一条: { page: "#/timeline?run=2001", done: [() => document.querySelectorAll(".step[open]").length, (n) => n === 2], act: async ({ tap }) => {
    // 后点上面的：先点的展开以后，下面的就看不到了
    for (const i of [2, 1]) {
      await tap(`document.querySelectorAll(".step > summary")[${i}]`);
      await sleep(350);
    }
  } },
  边生成边显示: { page: "#/open/w", writes: true, done: [() => document.querySelector(".ui-says-live")?.textContent.length, (n) => n > 900], act: async () => sleep(2200) },
};

// ---------- 从记录里数出每一帧做了什么 ----------

/** 浏览器记的名字算哪一类；没写的算在外面那一层里。 */
const KINDS = Object.fromEntries(Object.entries({
  脚本: ["FunctionCall", "EvaluateScript", "TimerFire", "FireAnimationFrame", "EventDispatch", "RunMicrotasks", "v8.compile", "V8.GCFinalizeMC"],
  清内存: ["MinorGC", "MajorGC", "V8.GCScavenger", "BlinkGC.AtomicPhase"],
  样式: ["UpdateLayoutTree"],
  排版: ["Layout"],
  找按到谁: ["HitTest"],
  绘制: ["PrePaint", "Paint", "Layerize", "UpdateLayer", "CompositeLayers"],
  提交: ["Commit"],
}).flatMap(([kind, names]) => names.map((n) => [n, kind])));

function read(events) {
  const names = new Map(events.filter((e) => e.ph === "M" && e.name === "thread_name").map((e) => [`${e.pid}.${e.tid}`, e.args.name]));
  const thread = (e) => names.get(`${e.pid}.${e.tid}`);
  const calls = events.filter((e) => e.name === "FunctionCall" && thread(e) === "CrRendererMain");
  const pid = mid(calls.map((e) => e.pid));
  const here = events.filter((e) => e.pid === pid);
  // 从这里起，主线程上的时刻和长短都是这个线程自己的钟：没有轮到它时不走
  const main = here.filter((e) => e.ph === "X" && e.tts !== undefined && thread(e) === "CrRendererMain").map((e) => ({ ...e, ts: e.tts, dur: e.tdur ?? 0 }))
    .sort((a, b) => a.ts - b.ts || b.dur - a.dur);
  /** 每一帧到哪里为止：从上一帧做完，到这一帧提交完。 */
  const ends = main.filter((e) => e.name === "ProxyMain::BeginMainFrame").map((e) => e.ts + e.dur);
  const frames = ends.map(() => 0);
  const frameOf = (ts) => {
    let [lo, hi] = [0, ends.length];
    while (lo < hi) {
      const m = (lo + hi) >> 1;
      if (ends[m] < ts) lo = m + 1;
      else hi = m;
    }
    return lo;
  };
  const kinds = {};
  const scripts = {};
  let [styled, styles, layouts, forced, paints] = [0, 0, 0, 0, 0];
  const open = [];
  const close = (upTo) => {
    while (open.length > 0 && open.at(-1).end <= upTo) {
      const x = open.pop();
      kinds[x.kind] = (kinds[x.kind] ?? 0) + x.own / 1000;
    }
  };
  for (const e of main) {
    close(e.ts);
    const over = open.at(-1);
    if (over) over.own -= e.dur;
    else if (e.name === "RunTask" && frameOf(e.ts) < frames.length) {
      // 一件事跨过一帧的末尾时，分在两边
      const n = frameOf(e.ts);
      const first = Math.min(e.dur, ends[n] - e.ts);
      frames[n] += first / 1000;
      if (n + 1 < frames.length) frames[n + 1] += (e.dur - first) / 1000;
    }
    const inScript = open.some((x) => x.kind === "脚本");
    if (e.name === "UpdateLayoutTree") [styles, styled, forced] = [styles + 1, styled + (e.args.elementCount ?? 0), forced + (inScript ? 1 : 0)];
    if (e.name === "Layout") [layouts, forced] = [layouts + 1, forced + (inScript ? 1 : 0)];
    if (e.name === "Paint") paints += 1;
    if (e.name === "FunctionCall" && !open.some((x) => x.name === "FunctionCall")) {
      const { url = "", functionName, lineNumber } = e.args.data ?? {};
      const who = `${url.split("/").at(-1) || "浏览器"} ${functionName || `第 ${lineNumber + 1} 行`}`;
      scripts[who] = (scripts[who] ?? 0) + e.dur / 1000;
    }
    open.push({ name: e.name, kind: KINDS[e.name] ?? over?.kind ?? "别的", end: e.ts + e.dur, own: e.dur });
  }
  close(Infinity);

  const sum = (all) => all.reduce((n, e) => n + (e.tdur ?? 0) / 1000, 0);
  const named = (name, from = here) => from.filter((e) => e.name === name && e.ph === "X");
  const tiles = named("RasterTask");
  const draws = named("Display::DrawAndSwap", events);
  const passes = named("DirectRenderer::DrawRenderPass", events);
  const other = {
    合成: sum(here.filter((e) => e.ph === "X" && e.name === "RunTask" && thread(e) === "Compositor")),
    栅格: sum(tiles), 上屏: sum(draws),
  };

  // 合成器自己记的：每一次刷新屏幕，想更新的有没有赶上；一直开着、一下一下跳的小动画（正在写的点）也算想更新，所以只看滚动和换页的
  const tree = mid(here.filter((e) => e.name === "DrawFrame").map((e) => e.args.layerTreeId));
  const reports = new Map();
  let [wanted, missed] = [0, 0];
  for (const e of events) {
    if (e.name !== "PipelineReporter") continue;
    const id = `${e.pid}.${e.id2?.local ?? e.id2?.global ?? e.id}`;
    if (e.ph === "b") reports.set(id, e.args.frame_reporter ?? e.args.chrome_frame_reporter);
    if (e.ph !== "e") continue;
    const r = reports.get(id);
    reports.delete(id);
    if (!r || r.layer_tree_host_id !== tree || r.state === "STATE_NO_UPDATE_DESIRED") continue;
    wanted += 1;
    if (r.state !== "STATE_PRESENTED_ALL" && r.affects_smoothness) missed += 1;
  }
  const top = (all, n) => Object.entries(all).sort((a, b) => b[1] - a[1]).slice(0, n);
  return {
    frames: frames.length, over: frames.filter((f) => f > FRAME).length, worst: Math.max(0, ...frames), wanted, missed,
    kinds: { ...kinds, ...other }, scripts: Object.fromEntries(top(scripts, 12)),
    styles, styled, layouts, forced, paints, tiles: tiles.length, draws: draws.length, passes: passes.length,
    quads: passes.reduce((n, e) => n + (e.args.NumberOfQuads ?? 0), 0),
  };
}

// ---------- 量 ----------

const CATEGORIES = ["devtools.timeline", "disabled-by-default-devtools.timeline", "disabled-by-default-devtools.timeline.frame", "cc", "benchmark", "viz", "v8"];
if (process.env.TRACE === "why") CATEGORIES.push("disabled-by-default-devtools.timeline.invalidationTracking");

async function measure(look, results) {
  const browser = await launch();
  const page = await (await browser.createBrowserContext()).newPage();
  const cdp = await page.createCDPSession();
  await page.setViewport({ width: 390, height: 844, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await cdp.send("Fetch.enable", { patterns: [{ urlPattern: "*/showcase/states.json" }] });
  cdp.on("Fetch.requestPaused", ({ requestId }) => cdp.send("Fetch.fulfillRequest", { requestId, responseCode: 200, responseHeaders: [{ name: "Content-Type", value: "application/json" }], body: Buffer.from(data).toString("base64") }));
  await page.goto(`${base}/?state=cost&wear=${LOOKS[look]}#/apps`, { waitUntil: "domcontentloaded" });
  await page.waitForFunction(() => window.showcase?.done, { polling: 30, timeout: 20_000 });

  const send = (type, x, y) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: x === undefined ? [] : [{ x, y }] }).catch(() => {});
  const evaluate = (expression) => cdp.send("Runtime.evaluate", { expression });
  const hands = {
    page,
    /** 手指照时间走，不等页面。`way`：[第几毫秒, x, y]。 */
    async finger(way) {
      const start = performance.now();
      const last = way.at(-1);
      send("touchStart", way[0][1], way[0][2]);
      await new Promise((done) => {
        const timer = setInterval(() => {
          const now = performance.now() - start;
          const i = way.findIndex(([at]) => at > now);
          if (i < 0) {
            clearInterval(timer);
            return done();
          }
          const [[a, x, y], [b, u, v]] = [way[i - 1], way[i]];
          const k = (now - a) / (b - a);
          send("touchMove", x + (u - x) * k, y + (v - y) * k);
        }, 8);
      });
      send("touchMove", last[1], last[2]);
      send("touchEnd");
    },
    async tap(what) {
      const { x, y } = await page.evaluate((w) => { const r = (0, eval)(w).getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; }, what);
      send("touchStart", x, y);
      await sleep(60);
      send("touchEnd");
    },
    /** 从屏幕左边划过来，停一下再松手。 */
    async back() {
      const say = (e) => evaluate(`window.showcase.hear(${JSON.stringify(e)})`);
      say({ back: "start", left: true });
      const start = performance.now();
      for (let p = 0; p < 1;) {
        await sleep(16);
        p = Math.min(1, (performance.now() - start) / 450);
        say({ back: "move", left: true, progress: p * 0.6 });
      }
      await sleep(80);
      say({ back: "go" });
      await sleep(600);
    },
  };
  await page.evaluate((story) => {
    window.showcase.answer = (command, args) => {
      // 和核心一样，只给这么多条
      if (command === "timeline" && args.limit) return window.showcase.many?.slice(0, args.limit);
      // 模型一边写：每秒五十个字，前面已经有一段长的
      if (command !== "chat_progress" || window.showcase.writing === undefined) return undefined;
      const text = story.repeat(9).slice(0, 1200 + Math.floor((performance.now() - window.showcase.writing) / 20));
      const from = args.request === 41 ? args.from : 0;
      return { request: 41, model: "日常", asking: false, stopping: false, answer: { stage: "writing", ms: 6200, thinking_chars: 0, chars: text.length, again: false }, from, text: text.slice(from), next: text.length };
    };
  }, STORY);
  await page.evaluate(async () => {
    const { run } = await import("/api.js");
    window.showcase.many = await run("timeline");
  });

  const go = async (to) => {
    await page.evaluate((h) => { location.hash = h; }, to);
    await sleep(450);
  };
  const some = chosen(Object.keys(ACTIONS));
  for (const [name, { page: first, then, before, writes, act, done: [look_, right] }] of Object.entries(ACTIONS).filter(([n]) => some.length === 0 || some.includes(n))) {
    for (const rate of RATES) {
      // 画不过来时页面会自己关掉光和模糊（effects.js），那样慢的一边反而画得少，没法比：每次都重新打开
      await page.evaluate(async () => (await import("/effects.js")).dim(false));
      // 先去别处再来，每次都从头开始
      await go("#/help");
      await page.evaluate((on) => { window.showcase.writing = on ? performance.now() : undefined; }, !!writes);
      await go(first);
      if (then) await go(then);
      if (before) await page.evaluate(before);
      await page.evaluate((stay) => { if (!stay) window.scrollTo(0, 0); }, !!writes);
      await sleep(150);
      await cdp.send("Emulation.setCPUThrottlingRate", { rate });
      const events = [];
      const more = ({ value }) => { for (const e of value) events.push(e); };
      cdp.on("Tracing.dataCollected", more);
      await cdp.send("Tracing.start", { transferMode: "ReportEvents", traceConfig: { recordMode: "recordAsMuchAsPossible", includedCategories: CATEGORIES, excludedCategories: ["*"] } });
      await act(hands);
      const done = new Promise((r) => { cdp.once("Tracing.tracingComplete", r); });
      await cdp.send("Tracing.end");
      await done;
      cdp.off("Tracing.dataCollected", more);
      await cdp.send("Emulation.setCPUThrottlingRate", { rate: 1 });
      const got = await page.evaluate(look_);
      if (await page.evaluate(() => document.documentElement.hasAttribute("data-tired"))) console.log(`${look}，${name}，放慢 ${rate} 倍：途中画不过来，页面自己关掉了光和模糊`);
      if (!right(got)) console.log(`${look}，${name}，放慢 ${rate} 倍：没有做成（${JSON.stringify(got)}），数字不算数`);
      if (process.env.TRACE) fs.writeFileSync(`/out/${name}-${look}-${rate}.json`, JSON.stringify(events));
      ((results[look] ??= {})[name] ??= {})[rate] = [...(results[look][name][rate] ?? []), read(events)];
    }
  }
  const problems = await page.evaluate(() => window.showcase.problems);
  if (problems.length > 0) console.log(`${look}：页面里有 ${problems.length} 个问题，数字不算数：${problems.slice(0, 3).join("；")}`);
  await browser.close();
}

// ---------- 说出来 ----------

const n1 = (x) => x.toFixed(1);
/** 几次里取中间的。 */
const middle = (all, f) => mid(all.map(f));
const share = (a, b) => (b > 0 ? Math.round((100 * a) / b) : 0);
function row(all) {
  const kinds = [...new Set(all.flatMap((r) => Object.keys(r.kinds)))].map((k) => [k, middle(all, (r) => r.kinds[k] ?? 0)]).sort((a, b) => b[1] - a[1]);
  const [who, ms] = Object.entries(all[Math.floor(all.length / 2)].scripts)[0] ?? [];
  const per = (k) => n1(middle(all, (r) => (r.kinds[k] ?? 0) / Math.max(1, r.frames)));
  const drawn = (k) => n1(middle(all, (r) => r[k] / Math.max(1, r.draws)));
  return {
    超过: `${middle(all, (r) => share(r.over, r.frames))}%`, 最长: Math.round(middle(all, (r) => r.worst)), 掉帧: `${middle(all, (r) => share(r.missed, r.wanted))}%`,
    每帧: n1(middle(all, (r) => Object.entries(r.kinds).reduce((s, [k, v]) => s + (["合成", "栅格", "上屏"].includes(k) ? 0 : v), 0) / Math.max(1, r.frames))),
    "脚本/样式/排版/绘制/提交": ["脚本", "样式", "排版", "绘制", "提交"].map(per).join("/"),
    合成: per("合成"), 上屏: n1(middle(all, (r) => r.kinds.上屏 / Math.max(1, r.draws))), 遍数: drawn("passes"), 块数: drawn("quads"),
    重画的片: middle(all, (r) => r.tiles), 算样式的元素: middle(all, (r) => r.styled), 强制排版: middle(all, (r) => r.forced),
    最费: `${kinds.slice(0, 3).map(([k, v]) => `${k} ${Math.round(v)}`).join("，")}${who ? `；${who} ${Math.round(ms)}` : ""}`,
  };
}
const wide = (s) => [...String(s)].reduce((n, c) => n + (c.codePointAt(0) > 0x2e7f ? 2 : 1), 0);
const pad = (s, n) => String(s) + " ".repeat(Math.max(0, n - wide(s)));
function table(rows) {
  const heads = ["动作", ...Object.keys(rows[0][1])];
  const lines = [heads, ...rows.map(([name, r]) => [name, ...Object.values(r)])];
  const size = heads.map((_, i) => Math.max(...lines.map((l) => wide(l[i]))));
  return lines.map((l) => l.map((c, i) => pad(c, size[i])).join("  ").trimEnd()).join("\n");
}

const results = {};
const looks = chosen(Object.keys(LOOKS));
for (let i = 0; i < times; i++) {
  // 三套外观各开一个浏览器同时量，不然要三分钟
  await Promise.all((looks.length > 0 ? looks : Object.keys(LOOKS)).map((look) => measure(look, results)));
}
fs.writeFileSync("/out/cost.json", JSON.stringify(results));
const before = fs.existsSync("/out/before.json") ? JSON.parse(fs.readFileSync("/out/before.json", "utf8")) : {};
console.log(`时间是毫秒，${times} 次里取中间的。超过、最长：主线程为一帧做的事超过 ${n1(FRAME)} 毫秒的占多少、最多多久；掉帧：想更新屏幕却没赶上的占多少`);
for (const [look, actions] of Object.entries(results)) {
  for (const rate of RATES) {
    const rows = Object.entries(actions).flatMap(([name, r]) => {
      const was = before[look]?.[name]?.[rate];
      return [...(was ? [[`${name}（之前）`, row(was)]] : []), [name, row(r[rate])]];
    });
    console.log(`\n${look}，放慢 ${rate} 倍\n${table(rows)}`);
  }
}
