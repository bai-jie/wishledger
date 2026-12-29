// 展示页里的图片：都是现画的。名字里有“收据”的画成收据，其余画成风景；名字不同，颜色和形状也不同。

const SKIES = [["#fbc58b", "#e8776f", "#6c4a7e"], ["#a9d7f5", "#5fa3dc", "#2f6d8f"], ["#fde7b0", "#f3a35c", "#a3483c"], ["#c8e6d0", "#6db39a", "#2b5f5a"], ["#d9cdf3", "#8f7fd0", "#3f3a78"], ["#f7d3dc", "#d98aa6", "#7a3f63"]];

function scene(c, w, h, seed) {
  const [light, mid, dark] = SKIES[seed % SKIES.length];
  const sky = c.createLinearGradient(0, 0, 0, h);
  sky.addColorStop(0, mid);
  sky.addColorStop(0.65, light);
  c.fillStyle = sky;
  c.fillRect(0, 0, w, h);
  c.fillStyle = "#ffffffd0";
  c.beginPath();
  c.arc(w * (0.2 + ((seed * 7) % 6) / 10), h * 0.3, h * 0.07, 0, 7);
  c.fill();
  for (let layer = 0; layer < 3; layer++) {
    c.globalAlpha = 0.45 + layer * 0.27;
    c.fillStyle = dark;
    c.beginPath();
    c.moveTo(0, h);
    for (let x = 0; x <= w; x += w / 60) {
      const t = x / w;
      c.lineTo(x, h * (0.52 + layer * 0.14 - 0.1 * Math.sin(t * (4 + layer) + seed * 1.7 + layer * 2) - 0.035 * Math.sin(t * 17 + seed)));
    }
    c.lineTo(w, h);
    c.fill();
  }
  c.globalAlpha = 1;
}

function receipt(c, w, h, seed) {
  c.fillStyle = "#8c7a68";
  c.fillRect(0, 0, w, h);
  c.fillStyle = "#fdfcf8";
  c.shadowColor = "#0006";
  c.shadowBlur = w * 0.04;
  c.fillRect(w * 0.1, h * 0.05, w * 0.8, h * 0.9);
  c.shadowColor = "transparent";
  c.fillStyle = "#26231f";
  const size = w * 0.045;
  const line = (left, right, y, bold) => {
    c.font = `${bold ? 700 : 400} ${bold ? size * 1.25 : size}px sans-serif`;
    c.textAlign = "left";
    c.fillText(left, w * 0.16, y);
    c.textAlign = "right";
    c.fillText(right, w * 0.84, y);
  };
  const dishes = [["番茄牛腩面", 32], ["凉拌黄瓜", 12], ["酸梅汤", 8], ["红烧排骨", 46], ["米饭", 4], ["小笼包", 22]];
  const mine = dishes.slice(seed % 3, (seed % 3) + 3);
  line("巷口小馆", "", h * 0.13, true);
  line("2026-12-26 12:31", `桌 ${(seed % 9) + 1}`, h * 0.18);
  mine.forEach(([name, price], i) => line(name, `¥${price}.00`, h * (0.29 + i * 0.06)));
  c.fillRect(w * 0.16, h * 0.5, w * 0.68, 2);
  line("合计", `¥${mine.reduce((n, [, p]) => n + p, 0)}.00`, h * 0.57, true);
  line("微信支付", "谢谢光临", h * 0.65);
  for (let i = 0; i < 40; i++) if ((i * 7 + seed) % 3) c.fillRect(w * (0.2 + i * 0.015), h * 0.74, w * 0.008, h * 0.11);
}

export async function photo(path, large) {
  const seed = [...path].reduce((n, x) => (n * 31 + x.codePointAt(0)) % 9973, 7);
  const isReceipt = path.includes("收据");
  const [w, h] = (isReceipt ? [3, 4] : seed % 4 === 0 ? [3, 4] : [4, 3]).map((n) => n * (large ? 400 : 120));
  const canvas = Object.assign(document.createElement("canvas"), { width: w, height: h });
  (isReceipt ? receipt : scene)(canvas.getContext("2d"), w, h, seed);
  return { data: canvas.toDataURL("image/jpeg", 0.85).split(",")[1], width: w, height: h, mark: `${path} ${large}` };
}
