// 跑例子时接在 prelude.js 后面：没有浏览器，照着画布的规矩摆图形、点和拖，看它发什么、有没有写错。
(() => {
  const open = globalThis.__canvas;
  const { parse, stringify } = JSON;
  const hues = ["red", "orange", "amber", "green", "teal", "blue", "indigo", "purple", "pink", "brown", "gray"];
  const theme = {
    bg: "#f5f6f7", surface: "#ffffff", sunken: "#eef0f2", ink: "#131416", muted: "#5f636b", faint: "#9a9ea6", line: "#0000000f",
    accent: "#4f3fc4", accentInk: "#ffffff", accentSoft: "#ebe8fc", bad: "#b0271d", badSoft: "#fbe9e7",
    hues: Object.fromEntries(hues.map((k) => [k, { solid: "#2f6ad9", ink: "#2353b0", soft: "#e6edfb" }])),
    dark: false, reduced: false, radius: 20,
  };
  const TONES = ["soft", "bright", "buzz", "bell", "noise"];
  const name = (id) => `“${id}”`;
  const some = (ids) => [...ids].slice(0, 20).join("、") || "（一个都没有）";

  function look(widget, { past = [], data: last, now, width, limits, images = [], sound }) {
    let data = past[0]?.data ?? last;
    const handle = open(widget);
    const nodes = new Map();
    const problems = new Set();
    const sends = [];
    let height = 360;
    let frames = false;
    let clock = now;
    const env = (again) => ["env", { data, theme, width, height, now: clock, seed: 7 }, again];
    const tell = (...events) => {
      const text = handle(stringify(events));
      if (text.length > limits.batch) throw new Error(`一次要画的超过 ${limits.batch >> 10} KB`);
      const b = parse(text);
      if (b.height !== undefined) {
        if (!(b.height >= 1 && b.height <= limits.height)) problems.add(`stage.height(${b.height})：要在 1 到 ${limits.height} 之间`);
        else height = b.height;
      }
      if (b.frames !== undefined) frames = b.frames;
      for (const id of b.remove) nodes.delete(id);
      for (const [id, props, pen] of b.put) {
        const n = nodes.get(id) ?? {};
        nodes.set(id, { props: props ?? n.props, pen: pen ?? n.pen });
        if (props) check(id, props);
      }
      if (nodes.size > limits.nodes) throw new Error(`图形超过 ${limits.nodes} 个`);
      let [total, pictures] = [0, 0];
      for (const [id, { props, pen }] of nodes) {
        total += pen.length;
        const drawn = pen.filter((c) => c[0] === "image");
        pictures += drawn.length;
        if (drawn.length > 0 && !props.label) problems.add(`${name(id)} 里画了图片，要写 label 说明是什么，看不见的人靠它`);
        for (const [, picture, ...at] of drawn) {
          if (!images.includes(picture)) problems.add(`没有叫${name(picture)}的图片；部件的 images 里写的有：${some(images)}`);
          if (!at.slice(0, 4).every(Number.isFinite)) problems.add(`${name(id)} 里图片${name(picture)}的位置和大小不是数`);
        }
      }
      if (pictures > limits.images) throw new Error(`一共画了 ${pictures} 处图片，最多 ${limits.images} 处`);
      if (total > limits.commands) throw new Error(`画图的指令超过 ${limits.commands} 条`);
      if (b.sound) hear(b.sound);
      sends.push(...b.send);
      if (b.send.length > 0 && !touched) problems.add("没有人碰它就发了操作；只在用户做完一件事时发");
    };
    function hear(all) {
      if (!sound) problems.add("用了 env.sound，部件里要写 sound: true");
      if (!touched) problems.add("没有人碰它就发声了；只在用户做了什么、游戏里发生了什么时发");
      if (all.length > limits.sounds) problems.add(`一次发了 ${all.length} 个声音，最多 ${limits.sounds} 个`);
      for (const s of all) {
        for (const [k, low, high] of [["pitch", 50, 6000], ["to", 50, 6000], ["ms", 10, 1000], ["after", 0, 2000], ["volume", 0, 1]]) {
          if (s?.[k] === undefined && k !== "pitch") continue;
          if (!(s?.[k] >= low && s[k] <= high)) problems.add(`声音的 ${k} 要在 ${low} 到 ${high} 之间，得到的是 ${s?.[k]}`);
        }
        if (s?.tone !== undefined && !TONES.includes(s.tone)) problems.add(`没有音色 ${s.tone}；有 ${TONES.join("、")}`);
      }
    }
    function check(id, p) {
      for (const k of ["x", "y", "w", "h"]) if (typeof p[k] !== "number" || !Number.isFinite(p[k])) problems.add(`${name(id)} 的 ${k} 不是数：${p[k]}`);
      for (const k of ["z", "scale", "rotate", "opacity", "ease"]) if (p[k] != null && !Number.isFinite(p[k])) problems.add(`${name(id)} 的 ${k} 不是数`);
      if ((p.tap || p.drag) && !p.label) problems.add(`${name(id)} 能按或能拖，要写 label，看不见的人靠它`);
      if (p.tap && Math.min(p.w, p.h) < 24) problems.add(`${name(id)} 太小，手指点不准：至少 24 × 24，最好 44 × 44`);
      if ((p.tap || p.drag) && (p.x + p.w <= 0 || p.x >= width)) problems.add(`${name(id)} 在画布外面，按不到（宽 ${width}）`);
    }
    let touched = false;
    let away = false;
    tell(env());
    const has = (id, what) => nodes.get(id) ?? (() => { throw new Error(`画布上没有图形${name(id)}，不能${what}；有的是：${some(nodes.keys())}`); })();
    const middle = ({ props: p }) => ({ x: p.x, y: p.y, cx: p.x + p.w / 2, cy: p.y + p.h / 2 });
    const pass = (ms) => {
      for (let left = Math.min(ms, 20000); left > 0; left -= 50) {
        clock += 50;
        if (frames) tell(["event", { type: "frame", dt: 0.05 }]);
        else if (left % 1000 === 0) tell(env());
      }
    };
    const touch = (t) => {
      touched = true;
      if (away) tell(["event", { type: "resume" }]);
      away = false;
      if (t.leave) {
        const before = sends.length;
        tell(["event", { type: "leave" }]);
        if (sends.length - before > 1) throw new Error(`收到 leave 时发了 ${sends.length - before} 个操作，只能发 1 个：要存的放在一起`);
        away = true;
      } else if (t.tap !== undefined) {
        const n = has(t.tap, "点");
        const p = n.props;
        if (!p.tap && !p.pointer) throw new Error(`${name(t.tap)} 没有写 tap 或 pointer，点不动`);
        const at = { id: t.tap, x: p.x + p.w / 2, y: p.y + p.h / 2, over: t.tap };
        if (p.pointer) tell(["event", { type: "down", ...at }]);
        if (p.pointer) tell(["event", { type: "up", ...at }]);
        if (p.tap) tell(["event", { type: "tap", ...at }]);
      } else if (t.half !== undefined) {
        // 画到一半，第二根手指落下来放大：这一笔不算
        const at = { id: t.half, ...middle(has(t.half, "画")) };
        for (const type of ["down", "move"]) tell(["event", { type, id: t.half, x: at.cx, y: at.cy, over: t.half }]);
        tell(["event", { type: "back", ...at }]);
        if (sends.length > 0) problems.add(`${name(t.half)} 上画到一半变成两指放大（收到 back）时，不能发操作：这一笔不算`);
      } else if (t.drag !== undefined) {
        const n = has(t.drag, "拖");
        if (!n.props.drag) throw new Error(`${name(t.drag)} 没有写 drag，拖不动`);
        const from = middle(n);
        const to = middle(has(t.to, "拖过去"));
        tell(["event", { type: "grab", id: t.drag, ...from }]);
        const at = (k) => {
          const [cx, cy] = [from.cx + (to.cx - from.cx) * k, from.cy + (to.cy - from.cy) * k];
          return { cx, cy, x: cx - n.props.w / 2, y: cy - n.props.h / 2 };
        };
        for (const k of [0.3, 0.7, 1]) tell(["event", { type: "drag", id: t.drag, ...at(k) }]);
        tell(["event", { type: "drop", id: t.drag, ...at(1) }]);
      } else if (t.key !== undefined) {
        for (const down of [true, false]) tell(["event", { type: "key", key: t.key, down, repeat: false, id: t.on ?? null }]);
      } else if (t.input !== undefined) {
        const id = t.on ?? [...nodes].find(([, n]) => n.props.input)?.[0];
        if (!has(id ?? "", "填").props.input) throw new Error(`${name(id)} 不是输入框`);
        tell(["event", { type: "input", id, value: t.input }]);
        tell(["event", { type: "submit", id, value: t.input }]);
      } else pass(t.wait ?? 0);
    };
    // 界面开着时画布一直开着：前几步做过的照做一遍。数据变了、发出的做完了，和网页里一样告诉它
    const show = (next) => {
      if (sends.length === 0 && stringify(next) === stringify(data)) return;
      data = next;
      sends.length = 0;
      tell(env(true));
    };
    for (const p of past) {
      show(p.data);
      p.touches.forEach(touch);
    }
    show(last);
    return { nodes, problems, sends, touch };
  }

  globalThis.__canvas = (widget) => (job) => {
    const problems = new Set();
    // 窄的、宽的都画一遍
    for (const width of job.widths.slice(1)) for (const p of look(widget, { ...job, past: [], width }).problems) problems.add(`宽 ${width} 时，${p}`);
    if (job.zoom) {
      const half = look(widget, { ...job, width: job.widths[0] });
      const id = [...half.nodes].find(([, n]) => n.props.pointer)?.[0];
      if (id !== undefined) half.touch({ half: id });
      for (const p of half.problems) problems.add(p);
    }
    const l = look(widget, { ...job, width: job.widths[0] });
    for (const t of job.touches) l.touch(t);
    for (const p of l.problems) problems.add(p);
    const texts = [];
    const [taps, drags] = [[], []];
    for (const [id, { props, pen }] of l.nodes) {
      for (const [what, text] of pen) if (what === "text") texts.push(text);
      if (props.label) texts.push(String(props.label));
      if (props.tap) taps.push(id);
      if (props.drag) drags.push(id);
    }
    // 自动试着拖时：第一个能拖的，拖到最远的地方
    const far = [];
    if (drags.length > 0) {
      const middle = (id) => { const { props: p } = l.nodes.get(id); return [p.x + p.w / 2, p.y + p.h / 2]; };
      const [x, y] = middle(drags[0]);
      const away = (id) => { const [a, b] = middle(id); return Math.hypot(a - x, b - y); };
      far.push(drags[0], [...l.nodes.keys()].reduce((a, b) => (away(b) > away(a) ? b : a)));
    }
    return { problems: [...problems].slice(0, 8), sends: l.sends.slice(0, 20), texts, taps, far };
  };
})();
