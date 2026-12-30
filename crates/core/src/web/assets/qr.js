// 二维码：把核心编好的格子（qr.rs）画成 SVG。总是白底黑格，四边留白，深色里也一样：
// 反过来的、没有留白的，有的手机扫不出。样子在 app.css 的 .qr。

import { escape } from "/dom.js";
import { SVG } from "/icons.js";

/** 四边留几格白，规范要求的。 */
const QUIET = 4;

/** `code`：{ size, cells }，见核心的 `Qr`；`label`：扫了会怎样，看不见的人靠它。 */
export function drawQr({ size, cells }, label) {
  const lines = [];
  for (let y = 0; y < size; y++) {
    // 一行里连着的画成一条，中间没有缝
    for (const { 0: run, index } of cells.slice(y * size, (y + 1) * size).matchAll(/1+/g)) {
      lines.push(`M${index + QUIET} ${y + QUIET}h${run.length}v1h-${run.length}z`);
    }
  }
  const svg = document.createElementNS(SVG, "svg");
  const side = size + 2 * QUIET;
  for (const [k, v] of Object.entries({ viewBox: `0 0 ${side} ${side}`, class: "qr", role: "img", "aria-label": escape(label) })) svg.setAttribute(k, v);
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", lines.join(""));
  svg.append(path);
  return svg;
}
