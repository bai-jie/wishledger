// 一张卡片一个键：card/加入的时间-随机数。同一栏里按 rank 从小到大排，所以挪一张只改它自己。
type Card = { title: string; column: string; rank: number; color: Color };
type Column = { id: string; title: string; color: Color };
type Shown = Card & { id: string };

const COLORS: Color[] = ["gray", "red", "orange", "green", "blue", "purple"];
const COLUMN_COLORS: Color[] = ["orange", "blue", "green", "purple", "pink"];
const IDS = ["c1", "c2", "c3", "c4", "c5"];
const MOST = 200;

async function columns(): Promise<Column[]> {
  const names = ((await state.get({ key: "columns" })).value as Record<string, string> | null) ?? { c1: "要做", c2: "在做", c3: "做完" };
  return IDS.flatMap((id, i) => (names[id] ? [{ id, title: names[id], color: COLUMN_COLORS[i] }] : []));
}

async function cards(): Promise<Shown[]> {
  const { items } = await state.list({ prefix: "card/", limit: 1000 });
  return items.map((i) => ({ id: i.key, ...(i.value as Card) })).sort((a, b) => a.rank - b.rank);
}

export async function view(): Promise<View> {
  const [all, list] = [await columns(), await cards()];
  const last = all[all.length - 1];
  const left = list.filter((c) => c.column !== last.id);
  const finished = list.length - left.length;
  const clear: View[] = finished > 0 ? [{ type: "button", label: `清掉“${last.title}”的 ${finished} 张`, action: { name: "clear" } }] : [];
  return {
    type: "column",
    glance: { label: "还有", value: `${left.length} 件`, todos: left.slice(0, 3).map((c) => ({ text: c.title })) },
    children: [
      { type: "canvas", name: "board", label: "看板", data: { columns: all, cards: list } },
      {
        type: "row",
        children: [
          {
            type: "popup",
            label: "改栏目",
            children: [{
              type: "form",
              submit: "保存",
              action: { name: "columns" },
              fields: IDS.map((id, i) => ({ name: id, label: `第 ${i + 1} 栏`, kind: "text" as const, value: all.find((c) => c.id === id)?.title ?? "" })),
            }, { type: "text", style: "hint", text: "留空就是不要这一栏。最后一栏算做完的。" }],
          },
          ...clear,
        ],
      },
    ],
  };
}

function checked(title: unknown): string {
  const t = String(title ?? "").trim();
  if (!t) throw new InputError("写点什么再加");
  if (t.length > 200) throw new InputError("太长了，最多 200 个字");
  return t;
}

/** 放在 `before` 前面，没有就放最后。 */
function rankAt(all: Shown[], column: string, before: string | null, self?: string): number {
  const there = all.filter((c) => c.column === column && c.id !== self);
  const i = there.findIndex((c) => c.id === before);
  if (i < 0) return there.length > 0 ? there[there.length - 1].rank + 1 : 0;
  return i === 0 ? there[0].rank - 1 : (there[i - 1].rank + there[i].rank) / 2;
}

export async function act(a: UiAction): Promise<string> {
  const all = await columns();
  const list = await cards();
  if (a.name === "columns") {
    const names: Record<string, string> = {};
    for (const id of IDS) {
      const name = a.values[id].trim();
      if (name.length > 12) throw new InputError("栏目的名字最多 12 个字");
      if (name) names[id] = name;
      else if (list.some((c) => c.column === id)) throw new InputError(`“${all.find((c) => c.id === id)?.title}”里还有卡片，先挪走再去掉`);
    }
    if (Object.keys(names).length < 2) throw new InputError("至少要两栏");
    await state.set({ key: "columns", value: names });
    return "栏目改好了";
  }
  if (a.name === "clear") {
    const done = list.filter((c) => c.column === all[all.length - 1].id).slice(0, MOST);
    for (const c of done) await state.set({ key: c.id, value: null });
    return `清掉了 ${done.length} 张`;
  }
  const column = all.find((c) => c.id === a.data.column);
  if (a.name === "add") {
    const title = checked(a.data.title);
    if (!column) throw new InputError("这一栏已经没有了");
    if (list.length >= MOST) throw new InputError(`最多 ${MOST} 张，先清掉一些`);
    const { unix_ms } = await time.now();
    const { bytes } = await random.bytes({ length: 4 });
    const card: Card = { title, column: column.id, rank: rankAt(list, column.id, null), color: "gray" };
    await state.set({ key: `card/${unix_ms}-${bytes.join("")}`, value: card });
    return `加到“${column.title}”：${title}`;
  }
  const old = list.find((c) => c.id === a.data.card);
  if (!old) throw new InputError("这张卡片已经删掉了");
  const { id, ...card } = old;
  if (a.name === "remove") {
    await state.set({ key: id, value: null });
    return `删掉了：${card.title}`;
  }
  if (a.name === "move") {
    if (!column) throw new InputError("这一栏已经没有了");
    await state.set({ key: id, value: { ...card, column: column.id, rank: rankAt(list, column.id, a.data.before, id) } });
    return column.id === card.column ? `换了位置：${card.title}` : `挪到“${column.title}”：${card.title}`;
  }
  const color = COLORS.find((c) => c === a.data.color) ?? card.color;
  await state.set({ key: id, value: { ...card, title: checked(a.data.title), color } });
  return "改好了";
}

// ---------- 看板怎么画、怎么拖 ----------

const GAP = 10;
const HEAD = 46;
const PAD = 10;
const ADD = 44;
/** 打开着的卡片比平常高多少 */
const MORE = 148;

let shown: Shown[] = [];
let lanes: Column[] = [];
/** 正拖着的，和它会放到哪里 */
let held: string | null = null;
let slot: { column: string; index: number } | null = null;
/** 正在哪一栏里加；每加一张换一个编号，输入框就是新的 */
let adding: string | null = null;
let count = 0;
/** 点开的卡片，和正在改的字 */
let open: string | null = null;
let draft = "";

type Box = { x: number; y: number; w: number; h: number };

const inLane = (id: string) => shown.filter((c) => c.column === id && c.id !== held);
const laneWidth = (env: CanvasEnv) => (env.width < 560 ? env.width : (env.width - GAP * (lanes.length - 1)) / lanes.length);
const high = (c: Shown, env: CanvasEnv) =>
  (env.textWidth(c.title, 15, 500) > laneWidth(env) - PAD * 2 - 34 ? 72 : 52) + (open === c.id ? MORE : 0);

function layout(env: CanvasEnv): { at: Record<string, Box>; height: number } {
  const narrow = env.width < 560;
  const w = laneWidth(env);
  const at: Record<string, Box> = {};
  const lifted = shown.find((c) => c.id === held);
  let y = 0;
  lanes.forEach((c, i) => {
    let h = HEAD + ADD + 6;
    for (const card of inLane(c.id)) h += high(card, env) + GAP;
    if (lifted && slot?.column === c.id) h += high(lifted, env) + GAP;
    at[c.id] = { x: narrow ? 0 : i * (w + GAP), y: narrow ? y : 0, w, h };
    y += h + GAP;
  });
  if (narrow) return { at, height: y - GAP };
  const h = Math.max(300, ...Object.values(at).map((b) => b.h));
  for (const b of Object.values(at)) b.h = h;
  return { at, height: h };
}

/** 中心在 (cx, cy) 时，会落在哪一栏的第几个。 */
function slotAt(cx: number, cy: number, env: CanvasEnv) {
  const { at } = layout(env);
  const away = (b: Box) => Math.max(b.x - cx, cx - b.x - b.w, 0) + Math.max(b.y - cy, cy - b.y - b.h, 0);
  const lane = [...lanes].sort((a, b) => away(at[a.id]) - away(at[b.id]))[0];
  let y = at[lane.id].y + HEAD;
  let index = 0;
  for (const c of inLane(lane.id)) {
    const h = high(c, env);
    if (cy < y + h / 2) break;
    y += h + GAP;
    index++;
  }
  return { column: lane.id, index };
}

/** 放到那里：这边先挪好，再告诉应用。 */
function place(id: string, column: string, index: number, env: CanvasEnv) {
  const card = shown.find((c) => c.id === id);
  if (!card) return;
  const order = () => shown.map((c) => c.id + c.column).join();
  const before = order();
  const rest = shown.filter((c) => c.id !== id);
  const next = rest.filter((c) => c.column === column)[index];
  rest.splice(next ? rest.indexOf(next) : rest.length, 0, { ...card, column });
  shown = rest;
  // 同一栏里的先后才算；别的栏怎么夹在中间不管
  const mine = (s: string) => s.split(",").filter((x) => x.endsWith(column)).join();
  if (card.column !== column || mine(before) !== mine(order())) env.send("move", { card: id, column, before: next?.id ?? null });
}

/** 收起点开的卡片；字改过就存。 */
function close(env: CanvasEnv) {
  const card = shown.find((c) => c.id === open);
  open = null;
  if (!card || !draft.trim() || draft.trim() === card.title) return;
  card.title = draft.trim();
  env.send("edit", { card: card.id, title: card.title });
}

export const board: Canvas = {
  data(d: { cards: Shown[]; columns: Column[] }) {
    shown = d.cards.map((c) => ({ ...c }));
    lanes = d.columns;
    if (!shown.some((c) => c.id === open)) open = null;
  },

  event(e, env) {
    if (e.type === "grab") {
      if (open) close(env);
      const c = shown.find((x) => x.id === e.id);
      if (!c) return;
      slot = { column: c.column, index: shown.filter((x) => x.column === c.column).indexOf(c) };
      held = e.id;
    } else if (e.type === "drag" && held) {
      slot = slotAt(e.cx, e.cy, env);
    } else if (e.type === "back") {
      held = slot = null;
    } else if (e.type === "drop" && held && slot) {
      const to = slot;
      const id = held;
      held = slot = null;
      place(id, to.column, to.index, env);
    } else if (e.type === "tap") {
      const [what, x] = e.id.split(":");
      const card = shown.find((c) => c.id === open);
      if (what === "add") {
        if (open) close(env);
        adding = x;
        count++;
      } else if (what === "color" && card) {
        card.color = x as Color;
        env.send("edit", { card: card.id, title: draft.trim() || card.title, color: x });
      } else if (what === "to" && card) {
        close(env);
        place(card.id, x, inLane(x).length, env);
      } else if (what === "remove" && card) {
        open = null;
        shown = shown.filter((c) => c !== card);
        env.send("remove", { card: card.id });
      } else if (what === "close") {
        close(env);
      } else if (shown.some((c) => c.id === e.id)) {
        const same = open === e.id;
        close(env);
        if (!same) {
          open = e.id;
          draft = shown.find((c) => c.id === e.id)?.title ?? "";
        }
      }
    } else if (e.type === "input" && e.id === "title") {
      draft = e.value;
    } else if (e.type === "submit") {
      if (e.id === "title") close(env);
      else if (e.id === `new:${count}` && adding) {
        // 加完接着加下一张
        if (e.value.trim()) env.send("add", { column: adding, title: e.value.trim() });
        else adding = null;
        count++;
      }
    } else if (e.type === "blur" && e.id === `new:${count}` && adding) {
      if (e.value.trim()) env.send("add", { column: adding, title: e.value.trim() });
      adding = null;
    } else if (e.type === "cancel") {
      adding = null;
      open = null;
    } else if (e.type === "key" && e.down && e.id) {
      // 不用鼠标：选中卡片，按方向键挪
      const card = shown.find((c) => c.id === e.id);
      if (!card) return;
      const i = shown.filter((c) => c.column === card.column).indexOf(card);
      const lane = lanes.findIndex((c) => c.id === card.column);
      if (e.key === "ArrowUp" && i > 0) place(card.id, card.column, i - 1, env);
      if (e.key === "ArrowDown") place(card.id, card.column, i + 1, env);
      const side = lanes[lane + (e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : NaN)];
      if (side) place(card.id, side.id, inLane(side.id).length, env);
    }
  },

  draw(stage, env) {
    const t = env.theme;
    const { at, height } = layout(env);
    stage.height(height);
    for (const lane of lanes) {
      const b = at[lane.id];
      const over = slot?.column === lane.id;
      const hue = t.hues[lane.color];
      const n = shown.filter((c) => c.column === lane.id).length;
      stage.put(`lane:${lane.id}`, { ...b, z: 0 }, (g, w, h) => {
        g.fillStyle = over ? hue.soft : t.sunken;
        g.beginPath();
        g.roundRect(0, 0, w, h, t.radius);
        g.fill();
        g.fillStyle = hue.solid;
        g.beginPath();
        g.arc(20, 24, 4.5, 0, 7);
        g.fill();
        g.text(lane.title, 33, 24, { size: 15, weight: 650, middle: true, width: w - 80 });
        g.text(String(n), w - 38, 24, { size: 13, color: t.muted, align: "right", middle: true, width: 22 });
      });
      const x = b.x + PAD;
      const w = b.w - PAD * 2;
      let y = b.y + HEAD;
      const row: (Shown | null)[] = inLane(lane.id);
      const lifted = shown.find((c) => c.id === held);
      if (over && slot) row.splice(slot.index, 0, null);
      for (const card of row) {
        const c = card ?? lifted;
        if (!c) continue;
        const h = high(c, env);
        if (!card) {
          stage.put("slot", { x, y, w, h, z: 1, ease: 120 }, (g, w, h) => {
            g.strokeStyle = hue.solid;
            g.globalAlpha = 0.55;
            g.lineWidth = 1.5;
            g.setLineDash([6, 5]);
            g.beginPath();
            g.roundRect(1, 1, w - 2, h - 2, 14);
            g.stroke();
          });
        }
        face(stage, env, c, { x, y, w, h });
        if (open === c.id && card) details(stage, env, c, { x, y, w, h });
        y += h + GAP;
      }
      if (adding === lane.id) {
        stage.put(`new:${count}`, { x, y, w, h: 42, z: 3, label: `在“${lane.title}”里加一张`, input: { placeholder: "写一件事，回车加上", focus: true } });
      } else {
        stage.put(`add:${lane.id}`, { x, y, w, h: ADD, z: 1, tap: true, label: `在“${lane.title}”里加一张` }, (g, w, h) => {
          g.text("＋ 加一张", 12, h / 2, { size: 14, color: t.muted, middle: true });
        });
      }
    }
  },
};

function face(stage: Stage, env: CanvasEnv, c: Shown, b: Box) {
  const t = env.theme;
  const up = c.id === held;
  const opened = open === c.id;
  const finished = c.column === lanes[lanes.length - 1].id;
  stage.put(c.id, { ...b, z: 2, drag: true, tap: true, label: `${c.title}。点开可以改，方向键可以挪` }, (g, w, h) => {
    g.shadowColor = up ? "rgba(20,30,50,.28)" : "rgba(20,30,50,.10)";
    g.shadowBlur = up ? 28 : 8;
    g.shadowOffsetY = up ? 14 : 2;
    g.fillStyle = t.surface;
    g.beginPath();
    g.roundRect(0, 0, w, h, 14);
    g.fill();
    g.shadowColor = "transparent";
    if (c.color !== "gray") {
      g.fillStyle = t.hues[c.color].solid;
      g.beginPath();
      g.roundRect(7, 12, 4, Math.min(h, h - (opened ? MORE : 0)) - 24, 2);
      g.fill();
    }
    if (opened) return;
    const two = h > 60;
    g.text(c.title, 18, two ? 15 : h / 2, { size: 15, weight: 500, color: finished ? t.muted : t.ink, width: w - 34, lines: 2, middle: !two });
  });
}

/** 点开以后：改字、换颜色、换栏目、删掉。 */
function details(stage: Stage, env: CanvasEnv, c: Shown, b: Box) {
  const t = env.theme;
  const top = b.y + b.h - MORE;
  stage.put("title", { x: b.x + 8, y: b.y + 8, w: b.w - 16, h: 40, z: 3, label: "卡片上的字", input: { value: c.title } });
  const step = Math.min(44, (b.w - 20) / COLORS.length);
  COLORS.forEach((color, i) => {
    const name = { gray: "不标颜色", red: "红", orange: "橙", green: "绿", blue: "蓝", purple: "紫" }[color as string] ?? "";
    stage.put(`color:${color}`, { x: b.x + 10 + i * step, y: top, w: step, h: 40, z: 3, tap: true, label: `颜色：${name}` }, (g, w, h) => {
      g.fillStyle = color === "gray" ? t.line : t.hues[color].solid;
      g.beginPath();
      g.arc(w / 2, h / 2, 9, 0, 7);
      g.fill();
      if (color !== c.color) return;
      g.strokeStyle = t.ink;
      g.lineWidth = 2;
      g.beginPath();
      g.arc(w / 2, h / 2, 13, 0, 7);
      g.stroke();
    });
  });
  const button = (id: string, text: string, x: number, y: number, w: number, label: string, color: string, back: string) =>
    stage.put(id, { x, y, w, h: 40, z: 3, tap: true, label }, (g, w, h) => {
      g.fillStyle = back;
      g.beginPath();
      g.roundRect(0, 2, w, h - 4, 12);
      g.fill();
      g.text(text, 6, h / 2, { size: 13, weight: 600, color, middle: true, align: "center", width: w - 12 });
    });
  const others = lanes.filter((l) => l.id !== c.column);
  const w = (b.w - 20 - 6 * (others.length - 1)) / others.length;
  others.forEach((l, i) => button(`to:${l.id}`, `→ ${l.title}`, b.x + 10 + i * (w + 6), top + 46, w, `挪到“${l.title}”`, t.hues[l.color].ink, t.hues[l.color].soft));
  const half = (b.w - 26) / 2;
  button("remove", "删除", b.x + 10, top + 94, half, "删除这张卡片", t.bad, t.badSoft);
  button("close", "好了", b.x + 16 + half, top + 94, half, "改好了，收起来", t.ink, t.sunken);
}
