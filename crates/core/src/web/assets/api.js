// 和常驻进程通信，浏览器里和桌面版里一样；安卓版不开端口，经 app 给的消息通道。

const KEY = "wishledger-token";

/** 命令失败：code 是核心给的错误类型；offline 是连不上，logged-out 是登录失效。 */
export class ApiError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

/** 在安卓版里。这个地址不存在，只有 app 自己的 WebView 打得开（android/ 里的 Page.kt）。 */
export const onPhone = () => location.hostname === "wishledger.invalid";

/** 在桌面版的窗口里：打开窗口时它先写好的（那边的 `main.rs`）。 */
export const onDesktop = () => globalThis.wishledgerDesktop === true;

let port;
/** 外壳自己说的：返回手势到哪里了，或点了通知要打开哪一页。 */
let hearing = () => {};
export const hears = (f) => { hearing = f; };
const asked = new Map();
/** 在等了才向 app 要通道，免得给早了收不到。 */
const connected = new Promise((done) => {
  if (!onPhone()) return;
  window.addEventListener("message", (e) => {
    // 只有 app 会发：没有别的网页拿得到这个窗口
    if (e.data !== "wishledger" || e.ports.length !== 1) return;
    [port] = e.ports;
    port.onmessage = ({ data }) => {
      const answer = JSON.parse(data);
      if (answer.back || answer.open) return hearing(answer);
      // 外壳说：别的 app 交来了文件
      if (answer.received) return void window.dispatchEvent(new CustomEvent("wishledger-received"));
      asked.get(answer.id)?.(answer);
      asked.delete(answer.id);
    };
    done();
  });
  fetch("/channel", { cache: "no-store" }).catch(() => {});
});
let last = 0;

/** 经通道问一句。回答里 `status` 和 HTTP 的一样，`body` 是 JSON 文字。 */
async function ask(path, body, timeout) {
  last += 1;
  const id = last;
  const text = body instanceof Blob ? await body.text() : JSON.stringify(body);
  let timer;
  const late = new Promise((_, no) => { timer = setTimeout(() => no(new Error("没有回答")), timeout); });
  const answer = connected.then(() => new Promise((done) => {
    asked.set(id, done);
    port.postMessage(JSON.stringify({ id, path, body: text }));
  }));
  try {
    const r = await Promise.race([answer, late]);
    // 外壳说核心没有在运行
    if (r.status === 503) throw new Error("没有在运行");
    return { ok: r.status === 200, status: r.status, json: () => JSON.parse(r.body) };
  } finally {
    clearTimeout(timer);
    asked.delete(id);
  }
}

async function post(path, body, timeout = 60_000) {
  let r;
  try {
    if (onPhone()) {
      r = await ask(path, body, timeout);
      if (r.ok) return r.json();
    } else {
      r = await fetch(path, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Wishledger-Token": localStorage.getItem(KEY) ?? "",
        },
        body: body instanceof Blob ? body : JSON.stringify(body),
        cache: "no-store",
        redirect: "error",
        signal: AbortSignal.timeout(timeout),
      });
      if (r.ok) return await r.json();
    }
  } catch {
    throw new ApiError("offline", "连不上后台，不知道操作有没有完成。恢复后先看“动态”");
  }
  if (r.status === 401) throw new ApiError("logged-out", "登录已失效");
  throw new ApiError("internal", `界面出错（${r.status}）`);
}

/** 用网址里的一次性口令登录。口令马上从地址栏和历史里去掉。后面可以接着写登录后去哪一页（桌面版用）。 */
export async function login() {
  const [, code, page] = /^#code=([0-9a-f]+)(\/.*)?$/.exec(location.hash) ?? [];
  if (!code) return;
  history.replaceState(null, "", `/#${page ?? "/apps"}`);
  const { token } = await post("/api/login", { code });
  localStorage.setItem(KEY, token);
}

async function finish(answer) {
  while (answer.running !== undefined) {
    const job = answer.running;
    await new Promise((r) => setTimeout(r, 500));
    try {
      answer = await post("/api/job", { job });
    } catch (e) {
      // 断开一会儿再连上，命令可能还在做
      if (e.code !== "offline" || (await gone())) throw e;
    }
  }
  if (answer.error) throw new ApiError(answer.error.code, answer.error.message);
  return answer.ok;
}

async function gone() {
  for (let i = 0; i < 5; i++) {
    await new Promise((r) => setTimeout(r, 1000));
    try {
      await status();
      return false;
    } catch (e) {
      if (e.code !== "offline") return true;
    }
  }
  return true;
}

/** 待批准的请求、最后一条记录的编号、随程序附带的样例。 */
export async function status() {
  const answer = await post("/api/status", {}, 8000);
  if (answer.error) throw new ApiError(answer.error.code, answer.error.message);
  return answer;
}

/** 执行一条用户命令，等到做完，返回结果的内容。 */
export async function run(command, args = {}) {
  const r = await finish(await post("/api/command", { command, ...args }));
  return r.data;
}

/** 带着当场选的文件的界面操作：`files` 是字段名 → 文件，这时才读出来，和那一下一起交给核心。 */
export async function runWithFiles(command, args, files) {
  const picked = {};
  for (const [name, file] of files) picked[name] = { name: file.name, data: await base64(file) };
  return (await finish(await post("/api/act", { command, ...args, picked }, 120_000))).data;
}

const base64 = (file) => new Promise((done, failed) => {
  const r = new FileReader();
  r.onload = () => done(r.result.slice(r.result.indexOf(",") + 1));
  // 选了以后改过、删了，浏览器就不给读了
  r.onerror = () => failed(new ApiError("invalid", "选的文件读不出来，可能改过或不在了，请重新选"));
  r.readAsDataURL(file);
});

/**
 * 问安卓版的外壳：`status` 手机上打开了哪些、`ask` 去系统里打开、`keep` 保持运行、
 * `photo` 拍一张或选一张照片，`photo-back` 界面被系统收回过、回来以后还有没有放回去的；
 * `restart` 重新启动核心、`bars` 底色、`back` 返回由谁做、`feel` 轻轻震一下、`ready` 第一屏画好了；
 * `save` 选一个文件，再用 `write` 一段段写，最后 `end`；
 * `share` 打开系统的分享面板；`browse` 用浏览器打开一版的下载页；
 * `update` 下载并安装一版，`do` 是 look、start、allow、install、stop，回答到哪一步了；`received` 取别的 app 交来的文件。
 */
export const shell = (what, args = {}, timeout = 600_000) => post(`/shell/${what}`, args, timeout);

/** 外壳替页面拿着的一份内容，只给一次。不经消息通道：照片有好几 MB。 */
export async function held({ id, name }) {
  const r = await fetch(`/held/${id}`, { cache: "no-store" }).catch(() => undefined);
  const body = r?.ok && await r.blob().catch(() => undefined);
  if (!body) throw new ApiError("invalid", "没有拿到内容，请再来一次");
  return new File([body], name, { type: body.type });
}

/** 安装包里的第三方许可证清单，几百 KB 的文字；自己编译的没有。不经过命令：安卓上由外壳直接给。 */
export async function thirdParty() {
  let r;
  try {
    r = await fetch("/licenses.txt");
    if (r.ok) return await r.text();
  } catch {
    throw new ApiError("offline", "连不上后台，清单没有读出来");
  }
  if (r.status === 404) return undefined;
  throw new ApiError("internal", `清单没有读出来（${r.status}）`);
}

/** 现成的应用的小样：应用 ID → 它画的界面。 */
export async function sampleLooks() {
  try {
    return await (await fetch("/sample-looks.json")).json();
  } catch {
    throw new ApiError("offline", "小样没有读出来");
  }
}

/** 应用文件里有什么：什么也不改，不运行里面的代码。 */
export async function inspectApp(file) {
  return (await finish(await post("/api/inspect", file, 120_000))).data;
}

/** 装应用文件：内容原样交给核心，由它检查。 */
export async function importApp(file) {
  return (await finish(await post("/api/import", file, 120_000))).data;
}

export async function installSample(sample) {
  return (await finish(await post("/api/sample", { sample }))).data;
}
