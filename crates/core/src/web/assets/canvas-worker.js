// 画布的引擎：在 Worker 里开和沙箱同一份 WASM（crates/engine），把一批事交给应用的代码，把它要画的交回去。
// 应用的代码只在 WASM 里跑，碰不到这里；这个 Worker 自己也不能联网（见 http.rs 的 WORKER_SECURITY）。
let wasm;
let out = "";
let line;
const waiting = [];
const [enc, dec] = [new TextEncoder(), new TextDecoder()];
const bytes = () => new Uint8Array(wasm.exports.memory.buffer);
const whole = () => new DataView(wasm.exports.memory.buffer);
const NOT_ALLOWED = JSON.stringify({ error: { code: "denied", message: "画布里不能用能力；要显示的从 data 来，要做的用 env.send 交给 act" } });

const host = {
  send(at, length) {
    const text = dec.decode(bytes().subarray(at, at + length));
    // 日志不要；请求一律拒绝
    if (text.startsWith('{"log"')) return;
    if (text.startsWith('{"request"')) waiting.push(NOT_ALLOWED);
    else out = text;
  },
  receive() {
    line = enc.encode(waiting.shift());
    return line.length;
  },
  take(at) { bytes().set(line, at); },
};
// 标准库要的几样：没有环境变量、文件，时间停在 0，随机数全是 0。和 sandbox/engine.rs 一样
const BADF = 8;
const wasi = {
  environ_sizes_get(a, b) {
    whole().setUint32(a, 0, true);
    whole().setUint32(b, 0, true);
    return 0;
  },
  environ_get: () => 0,
  clock_time_get(_id, _precision, at) {
    whole().setBigUint64(at, 0n, true);
    return 0;
  },
  random_get(at, length) {
    bytes().fill(0, at, at + length);
    return 0;
  },
  proc_exit() { throw new Error("引擎自己退出"); },
};

function call(name, given) {
  waiting.push(given);
  out = "";
  wasm.exports[name]();
  return out;
}

onmessage = async ({ data: { seq, open, events } }) => {
  try {
    if (!open) return postMessage({ seq, out: call("canvas_event", events) });
    const module = await WebAssembly.compile(open.wasm);
    const needs = WebAssembly.Module.imports(module).filter((i) => i.module !== "host");
    wasm = await WebAssembly.instantiate(module, { host, wasi_snapshot_preview1: Object.fromEntries(needs.map(({ name }) => [name, wasi[name] ?? (() => BADF)])) });
    wasm.exports._initialize();
    return postMessage({ seq, out: call("canvas_open", open.job) });
  } catch (e) {
    return postMessage({ seq, out: JSON.stringify({ failed: `引擎崩溃，多半是超过内存上限：${e.message}` }) });
  }
};
