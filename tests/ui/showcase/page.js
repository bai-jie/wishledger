// 在真正的前端之前运行：把时间固定住（截图每次一样），记下脚本错误。
"use strict";

window.showcase = { done: false, problems: [] };
{
  const problem = (text) => window.showcase.problems.push(text);
  // 2026-12-27 14:30（北京时间）；示意数据里的 "@-5m" 是比它早 5 分钟
  const now = Date.UTC(2026, 11, 27, 6, 30);
  window.showcase.now = now;
  window.Date = class extends Date {
    constructor(...args) {
      super(...(args.length ? args : [now]));
    }

    static now() {
      return now;
    }
  };
  window.addEventListener("error", (e) => problem(`脚本错误：${e.message}`));
  window.addEventListener("unhandledrejection", (e) => problem(`没有处理的错误：${e.reason?.message ?? e.reason}`));
  window.addEventListener("securitypolicyviolation", (e) => problem(`违反内容安全策略：${e.violatedDirective}`));
  const log = console.error;
  console.error = (...args) => {
    problem(`控制台：${args.map((a) => a?.message ?? a).join(" ")}`);
    log(...args);
  };
}
