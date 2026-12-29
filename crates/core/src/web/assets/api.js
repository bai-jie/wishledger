// 和常驻进程通信，浏览器里和桌面版里一样。

const KEY = "wishledger-token";

/** 命令失败：code 是核心给的错误类型；offline 是连不上，logged-out 是登录失效。 */
export class ApiError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

async function post(path, body, timeout = 60_000) {
  let r;
  try {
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

/** 装应用文件：内容原样交给核心，由它检查。 */
export async function importApp(file) {
  return (await finish(await post("/api/import", file, 120_000))).data;
}

export async function installSample(sample) {
  return (await finish(await post("/api/sample", { sample }))).data;
}
