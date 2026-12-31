// 复制大文件、算校验和做到哪里了，能停。放在应用界面和计划下面；没有在做就什么也不显示。
// 路径是应用请求里的，照样转义。

import { run } from "/api.js";
import { action, exact, fill, h } from "/dom.js";
import { size } from "/contents.js";
import { follow, set, spent } from "/progress.js";

/** 每个文件做完得比这快就不显示，免得闪一下。 */
const SLOW = 700;
/** 接连几次都没有在做，就不再问。 */
const IDLE = 5;
/** 用了这么久才估得出还要多久。 */
const KNOWN = 5000;

/** 还要多久：按这个文件到现在的速度。 */
function left(p) {
  if (p.ms < KNOWN || p.done === 0 || p.done >= p.size) return "";
  const s = Math.ceil((p.ms / 1000) * (p.size - p.done) / p.done);
  return `，大约还要 ${s < 60 ? `${s} 秒` : s < 3600 ? `${Math.ceil(s / 60)} 分钟` : `${(s / 3600).toFixed(1)} 小时`}`;
}

/** 一次运行的一行；`draw` 只改变了的地方，按钮才点得着。 */
function row() {
  const [what, path, bar, told, before] = [h("span", {}), h("span", {}), h("i", {}), h("p", { class: "hint" }), h("p", { class: "hint" })];
  const meter = h("div", { class: "ui-progress", role: "progressbar", "aria-valuemin": "0", "aria-valuemax": "100", "aria-label": "做到哪里了" }, bar);
  let now;
  let shown;
  const stop = action("停止", () => run("stop_files", { run: now.run }), { class: "link", "aria-label": "停止复制文件、算校验和" });
  const node = h("div", { class: "filing" }, h("p", { class: "filing-name" }, what, path), meter, told, before, stop);
  return {
    node,
    draw(p) {
      now = p;
      const part = p.size > 0 ? Math.min(1, p.done / p.size) : 1;
      set(what, p.active ? (p.capability === "fs.copy" ? "正在复制 " : "正在算校验和 ") : "刚做完 ");
      if (shown !== p.path) fill(path, exact(shown = p.path));
      bar.style.transform = `scaleX(${part})`;
      meter.setAttribute("aria-valuenow", String(Math.round(part * 100)));
      set(told, `${size(p.done)} / ${size(p.size)}，用了 ${spent(p.ms)}${p.active ? left(p) : ""}`);
      set(before, p.copies > 0 ? `已经复制好 ${p.copies} 个，共 ${size(p.copied)}` : "");
      before.hidden = p.copies === 0;
      stop.hidden = p.stopping;
      if (p.stopping) set(told, "正在停下：做到一半的不留下，已经做完的不动");
    },
  };
}

/** `look` 开始看着，已经在看就不变；`stop` 不看了。 */
export function filing(app) {
  const node = h("div", { class: "filings", role: "group", "aria-label": "正在处理的文件", hidden: true });
  const rows = new Map();
  let unfollow;
  let idle = 0;
  const stop = () => {
    unfollow?.();
    unfollow = undefined;
    rows.clear();
    fill(node);
    node.hidden = true;
  };
  function draw(all) {
    // 做完一个、还没做下一个的，已经显示的接着显示
    const seen = all.filter((p) => rows.has(p.run) || p.stopping || p.copies > 0 || (p.active && p.ms > SLOW));
    idle = all.length > 0 ? 0 : idle + 1;
    if (idle >= IDLE) {
      stop();
      return false;
    }
    for (const run of rows.keys()) if (!seen.some((p) => p.run === run)) {
      rows.get(run).node.remove();
      rows.delete(run);
    }
    for (const p of seen) {
      if (!rows.has(p.run)) {
        rows.set(p.run, row());
        node.append(rows.get(p.run).node);
      }
      rows.get(p.run).draw(p);
    }
    node.hidden = seen.length === 0;
  }
  return {
    node, stop,
    look() {
      idle = 0;
      unfollow ??= follow(() => run("file_progress", { app }), draw);
    },
  };
}
