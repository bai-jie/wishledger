// 画布的 prelude：在引擎里、应用的代码之前执行，接在沙箱的 prelude 后面。
// 把组件摆的图形、画图的指令攒成一批发给外面（web/assets/canvas.js）；外面逐项检查，不靠这里守规矩。
(() => {
  const METHODS = ["beginPath", "closePath", "moveTo", "lineTo", "quadraticCurveTo", "bezierCurveTo", "arc", "arcTo", "ellipse", "rect",
    "roundRect", "fill", "stroke", "clip", "fillRect", "strokeRect", "clearRect", "save", "restore", "translate", "rotate", "scale", "setLineDash"];
  const PROPS = ["fillStyle", "strokeStyle", "lineWidth", "lineCap", "lineJoin", "globalAlpha", "shadowColor", "shadowBlur", "shadowOffsetX", "shadowOffsetY", "lineDashOffset"];
  const { parse, stringify } = JSON;
  const same = (a, b) => a === b || stringify(a) === stringify(b);
  const widthOf = (text, size = 15, weight = 400) => {
    let n = 0;
    for (const c of String(text)) n += c > "\u2e7f" ? 1 : "iljtfr.,:;'| !".includes(c) ? 0.32 : (c >= "A" && c <= "Z") || "mw".includes(c) ? 0.72 : 0.56;
    return n * size * (weight >= 600 ? 1.04 : 1);
  };
  const gradient = (kind, at) => {
    const g = { [kind]: at, stops: [] };
    g.addColorStop = (p, c) => { g.stops.push([p, c]); };
    return g;
  };
  class Pen {
    #out;
    constructor(out) { this.#out = out; }
    text(text, x, y, o = {}) { this.#out.push(["text", String(text), x, y, o]); }
    image(name, x, y, w, h, o = {}) { this.#out.push(["image", String(name), x, y, w, h, o]); }
    path(d, o = {}) { this.#out.push(["path", String(d), o]); }
    createLinearGradient(...a) { return gradient("linear", a); }
    createRadialGradient(...a) { return gradient("radial", a); }
    static {
      for (const m of METHODS) this.prototype[m] = function (...a) { this.#out.push([m, ...a]); };
      for (const p of PROPS) {
        Object.defineProperty(this.prototype, p, { set(v) { this.#out.push([`${p}=`, v]); }, get() { throw new Error(`${p} 只能写，不能读`); } });
      }
    }
  }

  /** `widget`：应用导出的画布。返回：收一批事（JSON 文字），给出一批要做的。 */
  globalThis.__canvas = (widget) => {
    if (typeof widget.draw !== "function") throw new Error("画布要有 draw(stage, env)");
    const sent = new Map();
    let batch;
    let env = null;
    let tall = null;
    let seed = 1;
    const random = () => {
      seed = (seed + 0x6d2b79f5) | 0;
      let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
    const tools = {
      random,
      textWidth: widthOf,
      send: (name, data = null) => { batch.send.push([String(name), data]); },
      sound: (s) => { (batch.sound ??= []).push(...[s].flat()); },
      frames: (on) => { batch.frames = !!on; },
    };
    const redraw = () => {
      const seen = new Set();
      widget.draw({
        height(n) { if (n !== tall) batch.height = tall = n; },
        put(id, props, paint) {
          if (typeof id !== "string" || id === "") throw new Error("stage.put 的第一个参数要是文字，不能是空的");
          if (seen.has(id)) throw new Error(`一次 draw 里放了两个“${id}”`);
          seen.add(id);
          const pen = [];
          paint?.(new Pen(pen), props.w, props.h);
          const [now, painted] = [stringify(props), stringify(pen)];
          const old = sent.get(id);
          if (old?.props === now && old.painted === painted) return;
          batch.put.push([id, old?.props === now ? null : props, old?.painted === painted ? null : pen]);
          sent.set(id, { props: now, painted });
        },
      }, env);
      for (const id of sent.keys()) {
        if (seen.has(id)) continue;
        sent.delete(id);
        batch.remove.push(id);
      }
    };
    return (line) => {
      batch = { put: [], remove: [], send: [] };
      for (const [what, x, again] of parse(line)) {
        if (what === "env") {
          if (x.seed !== undefined) seed = x.seed | 0;
          const fresh = !env || again || !same(env.data, x.data);
          env = { ...x, ...tools };
          if (fresh) widget.data?.(env.data, env);
        } else widget.event?.(x, env);
      }
      redraw();
      return stringify(batch);
    };
  };
})();
