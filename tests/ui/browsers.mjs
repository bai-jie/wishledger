// 测试用哪个浏览器：UI_BROWSER 是 chromium（默认）、webkit 或 firefox。
// Chromium 用 puppeteer；它不支持 WebKit，所以另外两个用 Playwright，在这里包成 puppeteer 的样子，
// 测试只写一份。只包了测试用到的方法，参数相同的直接转过去。
import { createRequire } from "node:module";

const tools = createRequire("/tools/");
export const NAME = process.env.UI_BROWSER || "chromium";

/** 等这么久还点不了就报错；测试自己会重试。 */
const LIMIT = 10_000;
/** puppeteer 能给页面里的函数传几个参数，Playwright 只能传一个。 */
const spread = (f) => code(`(args) => (${f})(...args)`);
const spreadOn = (f) => code(`(e, args) => (${f})(e, ...args)`);
/** 函数只把源码交给页面；直接给文字的话，Playwright 不当函数调用。 */
const code = (source) => Object.assign(() => {}, { toString: () => source });

/** 没有写在 `own` 里的，用原来的。 */
const over = (target, own) => new Proxy(target, {
  get(t, k) {
    if (Object.hasOwn(own, k)) return own[k];
    const v = t[k];
    return typeof v === "function" ? v.bind(t) : v;
  },
});

const queries = (x) => ({
  $: async (s) => handle(await x.$(s)),
  $$: async (s) => (await x.$$(s)).map(handle),
  $eval: (s, f, ...args) => x.$eval(s, spreadOn(f), args),
  $$eval: (s, f, ...args) => x.$$eval(s, spreadOn(f), args),
});
const handle = (h) => h && over(h, {
  ...queries(h),
  evaluate: (f, ...args) => h.evaluate(spreadOn(f), args),
  click: () => h.click({ timeout: LIMIT }),
  screenshot: async ({ encoding, ...o } = {}) => {
    const png = await h.screenshot({ caret: "initial", ...o });
    return encoding === "base64" ? png.toString("base64") : png;
  },
});
const frame = (f) => over(f, queries(f));

function wrapPage(p) {
  let intercepting = false;
  const events = {
    console: (f) => (m) => f(over(m, { type: () => (m.type() === "warning" ? "warn" : m.type()) })),
  };
  return over(p, {
    ...queries(p),
    evaluate: (f, ...args) => p.evaluate(spread(f), args),
    // 没有“页面有变化时”这种查法，每一帧查一次
    waitForFunction: (f, { polling, timeout } = {}, ...args) =>
      p.waitForFunction(spread(f), args, { polling: polling === "mutation" ? "raf" : polling, timeout }),
    waitForSelector: async (s, o) => handle(await p.waitForSelector(s, { state: "attached", ...o })),
    click: (s) => p.click(s, { timeout: LIMIT }),
    select: (s, value) => p.selectOption(s, { value }, { timeout: LIMIT }),
    // 没有窗口的 WebKit 换了大小也不画下一帧，页面就不知道变了：催它画两帧
    setViewport: async ({ width, height }) => {
      await p.setViewportSize({ width, height });
      await p.evaluate(() => Promise.race([new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok))), new Promise((ok) => setTimeout(ok, 1000))]));
    },
    emulateMediaFeatures: ([scheme]) => p.emulateMedia({ colorScheme: scheme?.value ?? null }),
    frames: () => p.frames().map(frame),
    // 默认会加一段样式把光标藏起来，被页面的 CSP 拦下，留一条报错
    screenshot: (o) => p.screenshot({ caret: "initial", ...o }),
    // 开着拦截时加的，每个请求都要由它决定怎么办
    setRequestInterception: async (on) => { intercepting = on; },
    on: (name, f) => {
      if (name === "request" && intercepting) {
        return p.route("**/*", (route, r) => f(over(r, { respond: (a) => route.fulfill(a), continue: () => route.continue() })));
      }
      return p.on(name, events[name]?.(f) ?? f);
    },
    off: () => p.unroute("**/*"),
  });
}
const wrapContext = (c) => over(c, { newPage: async () => wrapPage(await c.newPage()) });

export async function launch() {
  if (NAME === "chromium") {
    return tools("puppeteer-core").launch({ executablePath: "/usr/bin/chromium", timeout: 120_000, args: ["--no-sandbox", "--disable-gpu"] });
  }
  const b = await tools("playwright-core")[NAME].launch();
  return over(b, {
    createBrowserContext: async () => wrapContext(await b.newContext()),
    newPage: async () => wrapPage(await b.newPage()),
  });
}
