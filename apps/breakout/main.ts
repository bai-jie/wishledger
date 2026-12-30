// 打砖块。玩的时候都在画布里算；过一关、掉一条命、暂停、离开时交给应用存一次。
/** 没玩完的一局。id 是开始的时刻，bricks 是每块砖还要打几下 */
type Run = { id: number; score: number; level: number; lives: number; bricks: string };
type Game = { at: number; score: number; level: number };
/** 交给画布的 */
type Data = { best: number; run: Run | null };
const KEEP = 20;

export async function view(): Promise<View> {
  const { items } = await state.list({ prefix: "game/", limit: KEEP * 2 });
  const games = items.map((i) => i.value as Game).slice(-KEEP);
  const best = (await state.get({ key: "best" })).value as Game | null;
  const count = ((await state.get({ key: "count" })).value as number | null) ?? 0;
  const run = (await state.get({ key: "run" })).value as Run | null;
  const data: Data = { best: best?.score ?? 0, run };
  return {
    type: "column",
    glance: run ? { label: "接着玩", value: `第 ${run.level} 关` } : { label: "最高分", value: String(best?.score ?? 0) },
    children: [
      { type: "canvas", name: "game", label: "打砖块", sound: true, data },
      ...(best
        ? [
            {
              type: "grid" as const,
              children: [
                { type: "stat" as const, label: "最高分", value: String(best.score), note: `玩完了 ${count} 局` },
                { type: "stat" as const, label: "最远", value: `第 ${best.level} 关`, note: "每过一关就记下" },
              ],
            },
          ]
        : []),
      // 一两局看不出什么
      ...(games.length > 2
        ? [
            {
              type: "chart" as const,
              kind: "bar" as const,
              title: "最近几局",
              points: games.map((g, i, all) => ({ label: i === all.length - 1 ? "刚才" : `前 ${all.length - 1 - i} 局`, value: g.score })),
            },
          ]
        : []),
    ],
  };
}

const whole = (v: unknown, low: number, high: number) => typeof v === "number" && Number.isSafeInteger(v) && v >= low && v <= high;

// 都是游戏自己记的，不返回话，免得玩的时候弹提示
export async function act(a: UiAction): Promise<void> {
  const { id, score, level, lives, bricks } = (a.data ?? {}) as Run;
  if (!whole(id, 1, 1e15) || !whole(score, 0, 1e12) || !whole(level, 1, 1e6)) throw new InputError("这一局看不懂");
  if (a.name === "save") {
    if (!whole(lives, 1, 5) || typeof bricks !== "string" || !/^[012]{1,80}$/.test(bricks)) throw new InputError("这一局看不懂");
    await state.set({ key: "run", value: { id, score, level, lives, bricks } });
    return keepBest(id, score, level);
  }
  if (a.name !== "over") throw new InputError("不认识这个操作");
  const key = `game/${id}`;
  // 同一局只算一次
  if (!(await state.get({ key })).value) {
    const { items } = await state.list({ prefix: "game/", limit: KEEP * 2 });
    for (const old of items.slice(0, Math.max(0, items.length - KEEP + 1))) await state.set({ key: old.key, value: null });
    const count = ((await state.get({ key: "count" })).value as number | null) ?? 0;
    await state.set({ key, value: { at: id, score, level } });
    await state.set({ key: "count", value: count + 1 });
  }
  await state.set({ key: "run", value: null });
  await keepBest(id, score, level);
}

/** 最高分和最远到第几关分开记。 */
async function keepBest(at: number, score: number, level: number) {
  const best = (await state.get({ key: "best" })).value as Game | null;
  if (score > (best?.score ?? 0) || level > (best?.level ?? 0)) await state.set({ key: "best", value: { at, score: Math.max(score, best?.score ?? 0), level: Math.max(level, best?.level ?? 1) } });
}

// ---------- 游戏 ----------

/** o 是砖，# 要打两下，. 是空的。打完最后一关从头来，更快。 */
const LEVELS = [
  ["oooooooo", "oooooooo", "oooooooo", "oooooooo"],
  ["o......o", "oo....oo", "ooo..ooo", "oooooooo", ".oooooo."],
  ["..oooo..", ".oooooo.", "oo#oo#oo", ".oooooo.", "..oooo.."],
  ["o.o.o.o.", ".o.o.o.o", "o.o.o.o.", ".o.o.o.o", "########"],
  ["#oooooo#", "#o....o#", "#o.oo.o#", "#o....o#", "#oooooo#"],
  ["oooooooo", "o#oooo#o", "oooooooo", "oooooooo", "o#oooo#o"],
];
/** 每一关一套渐变，从左上到右下 */
const TONES: [Color, Color, Color][] = [
  ["indigo", "purple", "pink"],
  ["blue", "teal", "green"],
  ["purple", "pink", "orange"],
  ["teal", "blue", "indigo"],
  ["pink", "orange", "amber"],
  ["green", "teal", "blue"],
];
const COLS = 8;
const GAP = 5;
const R = 7;
/** 上面放分数的一条，下面才是场地 */
const HUD = 56;
const TOP = HUD + 28;
const BRICK = 22;
const PADDLE_H = 14;
const FASTEST = 620;

type Gift = "宽" | "多" | "慢" | "命";
const GIFTS: Record<Gift, { color: Color; says: string }> = {
  宽: { color: "green", says: "挡板变宽" },
  多: { color: "blue", says: "多几个球" },
  慢: { color: "teal", says: "慢一点" },
  命: { color: "pink", says: "多一条命" },
};
type Ball = { id: number; x: number; y: number; vx: number; vy: number };
type Falling = { id: number; what: Gift; x: number; y: number };
type Paint = (g: Pen, w: number, h: number) => void;
/** 一闪而过的：碎开的砖、飘起来的字。先放在 from，下一次画时挪到 to，到时间就去掉 */
type Flash = { id: number; w: number; h: number; from: Spot; to: Spot; ms: number; until: number; moved: boolean; paint: Paint };
type Spot = { x: number; y: number; opacity?: number; scale?: number; rotate?: number };

let mode: "idle" | "ready" | "play" | "paused" | "over" = "idle";
let id = 0;
let level = 1;
let score = 0;
let lives = 3;
let combo = 0;
let longest = 0;
/** 开局时的最高分，和有没有超过它 */
let goal = 0;
let record = false;
/** 刚过了一关 */
let cleared = false;
/** 每块还要打几下 */
let bricks: number[] = [];
/** 每摆一次砖换一个，新砖才有出现的动画 */
let round = 0;
let ids = 0;
let balls: Ball[] = [];
let gifts: Falling[] = [];
let flashes: Flash[] = [];
let trail: { x: number; y: number }[] = [];
/** 挡板的左边、还宽多少秒、被球压下去多少 */
let paddle = 0;
let wide = 0;
let slow = 0;
let dip = 0;
let direction = 0;
/** 玩了多少毫秒 */
let clock = 0;

/** 宽的屏幕上，场地在正中间。挡板下面留一条，手指放在那里不挡球。 */
function field(env: CanvasEnv) {
  const w = Math.min(env.width, 520);
  const h = Math.round(Math.max(490, Math.min(610, w * 1.5)));
  return { left: (env.width - w) / 2, w, h, floor: h - 66, brick: (w - 16 - GAP * (COLS - 1)) / COLS };
}
const paddleWidth = (env: CanvasEnv) => Math.round(field(env).w * (wide > 0 ? 0.33 : 0.22));
const speed = () => Math.min(FASTEST, 300 + level * 22) * (slow > 0 ? 0.65 : 1);
const plan = () => LEVELS[(level - 1) % LEVELS.length].join("");

/** 摆砖；接着玩时，打掉的还是空的。 */
function build(left?: string) {
  const all = plan();
  bricks = [...(left?.length === all.length ? left : all)].map((c) => (c === "." ? 0 : c === "o" ? 1 : c === "#" ? 2 : Number(c)));
  round++;
  gifts = [];
}

function save(env: CanvasEnv) {
  if (!saved(env)) env.send("save", { id, score, level, lives, bricks: bricks.join("") });
}
/** 应用真的存好了：数据回来才算。 */
function saved(env: CanvasEnv) {
  const { run, best } = env.data as Data;
  return mode === "over" ? run === null && best >= score : run?.bricks === bricks.join("") && run.score === score && run.level === level && run.lives === lives;
}

/** 球停在挡板上，等着发。 */
function hold(env: CanvasEnv) {
  mode = "ready";
  combo = 0;
  trail = [];
  wide = slow = 0;
  balls = [{ id: ++ids, x: paddle + paddleWidth(env) / 2, y: field(env).floor - R - 1, vx: 0, vy: 0 }];
}

function begin(env: CanvasEnv, run: Run | null) {
  const { best } = env.data as Data;
  id = run?.id ?? env.now;
  level = run?.level ?? 1;
  score = run?.score ?? 0;
  lives = run?.lives ?? 3;
  longest = 0;
  goal = best;
  record = score > 0 && score >= best;
  cleared = false;
  build(run?.bricks);
  paddle = field(env).left + (field(env).w - paddleWidth(env)) / 2;
  hold(env);
}

/** 点大按钮、点场地、按空格：现在最该做的那一件。 */
function next(env: CanvasEnv) {
  if (mode === "idle") begin(env, (env.data as Data).run);
  else if (mode === "over") begin(env, null);
  else if (mode === "ready") {
    const a = (env.random() - 0.5) * 0.9;
    for (const b of balls) [b.vx, b.vy] = [Math.sin(a) * speed(), -Math.cos(a) * speed()];
    mode = "play";
  } else if (mode === "paused") mode = "play";
}

function flash(env: CanvasEnv, w: number, h: number, from: Spot, to: Spot, ms: number, paint: Paint) {
  if (flashes.length > 50) return;
  flashes.push({ id: ++ids, w, h, from, to: env.theme.reduced ? { ...from } : to, ms, until: clock + ms, moved: false, paint });
}
/** 飘起来的字；big：要紧的，有底色。 */
function say(env: CanvasEnv, text: string, x: number, y: number, big = false) {
  const { accent, accentInk, ink } = env.theme;
  const [w, size] = big ? [150, 17] : [96, 14 + Math.min(combo, 8)];
  const f = field(env);
  const left = Math.max(f.left, Math.min(f.left + f.w - w, x - w / 2));
  flash(env, w, 34, { x: left, y: y - 17 }, { x: left, y: y - 60, opacity: 0 }, big ? 1300 : 750, (g, w, h) => {
    if (big) box(g, 0, 0, w, h, h / 2, accent);
    g.text(text, 0, h / 2, { size, weight: 800, color: big ? accentInk : ink, align: "center", width: w, middle: true });
  });
}
/** 碎片往四面飞。 */
function burst(env: CanvasEnv, x: number, y: number, color: string, n: number, far: number) {
  if (env.theme.reduced) return;
  for (let i = 0; i < n; i++) {
    const a = env.random() * 6.28;
    const d = far * (0.4 + env.random());
    flash(env, 7, 7, { x, y }, { x: x + Math.cos(a) * d, y: y + Math.sin(a) * d + 24, opacity: 0, scale: 0.4, rotate: a }, 520, (g, w, h) => box(g, 0, 0, w, h, 2, color));
  }
}

const boxOf = (i: number, env: CanvasEnv) => {
  const f = field(env);
  return { x: f.left + 8 + (i % COLS) * (f.brick + GAP), y: TOP + Math.floor(i / COLS) * (BRICK + GAP), w: f.brick, h: BRICK };
};

function hit(i: number, env: CanvasEnv) {
  const { x, y, w, h } = boxOf(i, env);
  const [cx, cy] = [x + w / 2, y + h / 2];
  const color = env.theme.hues[TONES[(level - 1) % TONES.length][Math.floor((i % COLS) / 3)]].solid;
  bricks[i]--;
  combo++;
  longest = Math.max(longest, combo);
  // 连着打中，一个比一个高
  env.sound({ pitch: 392 * 2 ** (Math.min(combo, 12) / 12), ms: 90, tone: bricks[i] > 0 ? "buzz" : "bright", volume: 0.5 });
  const got = 10 * Math.min(combo, 10);
  score += got;
  if (combo % 5 === 0) say(env, `连击 ×${combo}`, cx, cy + 40, true);
  else if (combo > 2) say(env, `+${got}`, cx, cy);
  if (!record && goal > 0 && score > goal) {
    record = true;
    say(env, "新纪录！", field(env).left + field(env).w / 2, field(env).h * 0.55, true);
  }
  if (bricks[i] > 0) return;
  flash(env, w, h, { x, y, opacity: 0.9 }, { x, y, opacity: 0, scale: 1.35 }, 200, (g, w, h) => box(g, 0, 0, w, h, 7, color));
  burst(env, cx, cy, color, combo > 4 ? 6 : 4, 34);
  if (env.random() < 0.16 && gifts.length < 3) {
    const n = env.random();
    gifts.push({ id: ++ids, what: n < 0.34 ? "宽" : n < 0.68 ? "多" : n < 0.92 ? "慢" : "命", x: cx, y: cy });
  }
}

function take(what: Gift) {
  if (what === "宽") wide = 12;
  if (what === "慢") slow = 8;
  if (what === "命") lives = Math.min(5, lives + 1);
  if (what !== "多") return;
  for (const b of balls.slice(0, 3)) {
    for (const turn of [-0.45, 0.45]) {
      const [c, s] = [Math.cos(turn), Math.sin(turn)];
      balls.push({ id: ++ids, x: b.x, y: b.y, vx: b.vx * c - b.vy * s, vy: b.vx * s + b.vy * c });
    }
  }
}

/** 走一小步：碰墙、碰砖、碰挡板。 */
function step(b: Ball, dt: number, env: CanvasEnv) {
  const f = field(env);
  // 每一步都调到该有的速度，也不让它几乎横着飞
  const v = speed();
  const now = Math.hypot(b.vx, b.vy) || 1;
  b.vx *= v / now;
  b.vy *= v / now;
  if (Math.abs(b.vy) < v * 0.22) {
    b.vy = Math.sign(b.vy || -1) * v * 0.22;
    b.vx = Math.sign(b.vx) * v * 0.975;
  }
  b.x += b.vx * dt;
  b.y += b.vy * dt;
  if (b.x < f.left + R) [b.x, b.vx] = [f.left + R, Math.abs(b.vx)];
  if (b.x > f.left + f.w - R) [b.x, b.vx] = [f.left + f.w - R, -Math.abs(b.vx)];
  if (b.y < HUD + R) [b.y, b.vy] = [HUD + R, Math.abs(b.vy)];
  for (let i = 0; i < bricks.length; i++) {
    if (bricks[i] <= 0) continue;
    const box = boxOf(i, env);
    const dx = b.x - Math.max(box.x, Math.min(b.x, box.x + box.w));
    const dy = b.y - Math.max(box.y, Math.min(b.y, box.y + box.h));
    if (dx * dx + dy * dy > R * R) continue;
    if (Math.abs(dx) > Math.abs(dy)) b.vx = Math.sign(dx) * Math.abs(b.vx);
    else b.vy = (Math.sign(dy) || -Math.sign(b.vy)) * Math.abs(b.vy);
    hit(i, env);
    break;
  }
  const w = paddleWidth(env);
  if (b.vy > 0 && b.y + R >= f.floor && b.y < f.floor + PADDLE_H && b.x > paddle - R && b.x < paddle + w + R) {
    // 碰到挡板的哪里，决定往哪边飞
    const off = Math.max(-1, Math.min(1, (b.x - paddle - w / 2) / (w / 2)));
    b.vx = Math.sin(off * 1.05) * v;
    b.vy = -Math.cos(off * 1.05) * v;
    b.y = f.floor - R;
    combo = 0;
    dip = 1;
    env.sound({ pitch: 196, ms: 70, volume: 0.5 });
  }
}

function frame(dt: number, env: CanvasEnv) {
  const f = field(env);
  clock += dt * 1000;
  flashes = flashes.filter((x) => x.until > clock);
  const w = paddleWidth(env);
  if (direction) paddle = Math.max(f.left, Math.min(f.left + f.w - w, paddle + direction * 620 * dt));
  if (mode === "ready") balls[0].x = paddle + w / 2;
  if (mode !== "play") return;
  wide = Math.max(0, wide - dt);
  slow = Math.max(0, slow - dt);
  dip = Math.max(0, dip - dt * 7);
  const steps = Math.max(1, Math.ceil((speed() * dt) / 5));
  for (let i = 0; i < steps; i++) for (const b of balls) step(b, dt / steps, env);
  balls = balls.filter((b) => b.y < f.h + 20);
  for (const g of gifts) {
    g.y += 150 * dt;
    if (g.y > f.floor - 12 && g.y < f.floor + 20 && g.x > paddle - 14 && g.x < paddle + w + 14) {
      take(g.what);
      env.sound([523, 659, 784].map((pitch, i) => ({ pitch, ms: 110, after: i * 70, tone: "bell" as const })));
      say(env, GIFTS[g.what].says, g.x, f.floor - 24, true);
      g.y = 1e4;
    }
  }
  gifts = gifts.filter((g) => g.y < f.h + 20);
  if (balls[0]) trail = [{ x: balls[0].x, y: balls[0].y }, ...trail].slice(0, 6);
  if (bricks.every((n) => n <= 0)) {
    level++;
    env.sound([523, 659, 784, 1047].map((pitch, i) => ({ pitch, ms: 160, after: i * 100, tone: "bell" as const })));
    build();
    for (const at of [0.25, 0.5, 0.75]) burst(env, f.left + f.w * at, f.h * 0.4, env.theme.hues[TONES[level % TONES.length][Math.floor(at * 3)]].solid, 9, 90);
    hold(env);
    cleared = true;
    save(env);
  } else if (balls.length === 0) {
    lives--;
    env.sound({ pitch: 330, to: lives > 0 ? 165 : 82, ms: lives > 0 ? 260 : 700, tone: "buzz", volume: 0.5 });
    gifts = [];
    cleared = false;
    if (lives > 0) {
      hold(env);
      return save(env);
    }
    mode = "over";
    env.send("over", { id, score, level });
  }
}

export const game: Canvas = {
  data(d: Data) {
    // 还没开始：后面摆的是上次剩下的砖
    if (mode !== "idle") return;
    level = d.run?.level ?? 1;
    build(d.run?.bricks);
  },

  event(e, env) {
    if (e.type === "frame") frame(e.dt, env);
    else if (e.type === "follow") {
      const f = field(env);
      paddle = Math.max(f.left, Math.min(f.left + f.w - paddleWidth(env), e.x));
      if (mode === "ready") balls[0].x = paddle + paddleWidth(env) / 2;
    } else if (e.type === "tap" && e.id === "again") begin(env, null);
    else if (e.type === "tap" && e.id === "pause") pause(env);
    else if (e.type === "tap") next(env);
    else if (e.type === "key" && e.key === " " && e.down && !e.repeat) next(env);
    else if (e.type === "key" && e.key === "p" && e.down) pause(env);
    else if (e.type === "key" && e.key === "ArrowLeft") direction = e.down ? -1 : Math.max(0, direction);
    else if (e.type === "key" && e.key === "ArrowRight") direction = e.down ? 1 : Math.min(0, direction);
    else if (e.type === "leave" || e.type === "resume") pause(env);
  },

  draw(stage, env) {
    const t = env.theme;
    const f = field(env);
    stage.height(f.h);
    env.frames(mode === "play" || flashes.length > 0 || (mode === "ready" && direction !== 0));
    drawField(stage, env);
    drawBricks(stage, env);
    if (mode !== "idle") drawHud(stage, env);
    for (const s of flashes) {
      stage.put(`flash-${s.id}`, { w: s.w, h: s.h, z: 6, ...(s.moved ? { ...s.to, ease: s.ms } : { ...s.from, ease: 0 }) }, s.paint);
      s.moved = true;
    }
    if (mode === "idle" || mode === "over" || mode === "paused") return drawPanel(stage, env);

    for (const g of gifts) {
      const hue = t.hues[GIFTS[g.what].color];
      stage.put(`gift-${g.id}`, { x: g.x - 17, y: g.y - 13, w: 34, h: 26, z: 3, ease: 0 }, (p, w, h) => {
        box(p, 0, 0, w, h, h / 2, hue.solid);
        box(p, 2, 2, w - 4, h - 4, h / 2, hue.soft);
        p.text(g.what, 0, h / 2, { size: 13, weight: 800, color: hue.ink, align: "center", width: w, middle: true });
      });
    }
    stage.put("paddle", { x: paddle, y: f.floor + dip * 4, w: paddleWidth(env), h: PADDLE_H, z: 2, follow: "x" }, (g, w, h) => {
      // 上面微微拱起
      g.shadowColor = t.accent;
      g.shadowBlur = 14;
      g.fillStyle = t.accent;
      g.beginPath();
      g.moveTo(7, h);
      g.quadraticCurveTo(0, h, 0, h - 5);
      g.quadraticCurveTo(0, 4, 10, 3);
      g.quadraticCurveTo(w / 2, -3, w - 10, 3);
      g.quadraticCurveTo(w, 4, w, h - 5);
      g.quadraticCurveTo(w, h, w - 7, h);
      g.closePath();
      g.fill();
      g.shadowBlur = 0;
      box(g, 12, 4, w - 24, 2.5, 1.2, "rgba(255,255,255,.4)");
    });
    if (mode === "play" && !t.reduced) {
      trail.forEach((p, i) => {
        const r = R * (1 - i / 8);
        stage.put(`trail-${i}`, { x: p.x - r, y: p.y - r, w: r * 2, h: r * 2, z: 2, opacity: 0.4 * (1 - i / 6), ease: 0 }, (g, w, h) => box(g, 0, 0, w, h, w / 2, t.accent));
      });
    }
    for (const b of balls) {
      stage.put(`ball-${b.id}`, { x: b.x - R, y: b.y - R, w: R * 2, h: R * 2, z: 4, ease: 0 }, (g, w, h) => {
        g.shadowColor = t.accent;
        g.shadowBlur = 18;
        box(g, 0, 0, w, h, w / 2, t.ink);
      });
    }
    if (mode === "ready") {
      const words = cleared ? `第 ${level} 关` : lives < 3 ? `还有 ${lives} 条命` : `第 ${level} 关`;
      const hint = saved(env) ? `${cleared ? "过关了，" : ""}已记下，点一下发球` : "点一下发球";
      stage.put(`ready-${round}-${lives}`, { x: f.left, y: f.h * 0.52, w: f.w, h: 70, z: 5, ease: 320, curve: "spring" }, (g, w) => {
        g.text(words, 0, 0, { size: 28, weight: 800, align: "center", width: w });
        g.text(hint, 0, 42, { size: 14, color: t.muted, align: "center", width: w });
      });
    }
  },
};

/** 停下来，顺便存一次。 */
function pause(env: CanvasEnv) {
  if (mode !== "play") return;
  mode = "paused";
  direction = 0;
  save(env);
}

// ---------- 画 ----------

function box(g: Pen, x: number, y: number, w: number, h: number, r: number, fill: string | CanvasGradient) {
  g.fillStyle = fill;
  g.beginPath();
  g.roundRect(x, y, w, h, r);
  g.fill();
}

function drawField(stage: Stage, env: CanvasEnv) {
  const t = env.theme;
  const f = field(env);
  const on = mode === "ready" || mode === "play";
  const top = mode === "idle" ? 0 : HUD;
  stage.put("field", { x: f.left, y: top, w: f.w, h: f.h - top, z: 0, ease: 0, ...(on ? { tap: mode === "ready", label: mode === "ready" ? "发球" : "正在玩" } : {}) }, (g, w, h) => {
    const deep = g.createLinearGradient(0, 0, 0, h);
    deep.addColorStop(0, t.accentSoft);
    deep.addColorStop(1, t.surface);
    // 有影子的图形只画一次、留着用，这么大一块不用每帧重画
    g.shadowColor = "rgba(20,10,60,.16)";
    g.shadowBlur = 12;
    box(g, 0, 0, w, h, t.radius, deep);
    g.shadowBlur = 0;
    // 顶上照下来的光
    const light = g.createRadialGradient(w / 2, 0, 0, w / 2, 0, w * 0.8);
    light.addColorStop(0, t.accent);
    light.addColorStop(1, "transparent");
    g.globalAlpha = 0.16;
    box(g, 0, 0, w, h, t.radius, light);
  });
}

/** 一排一张图：打到哪排才重画哪排。 */
function drawBricks(stage: Stage, env: CanvasEnv) {
  const f = field(env);
  const tones = TONES[(level - 1) % TONES.length].map((c) => env.theme.hues[c].solid);
  const all = plan();
  for (let row = 0; row * COLS < bricks.length; row++) {
    const y = row * (BRICK + GAP);
    const here = bricks.map((n, i) => ({ n, i, x: (i % COLS) * (f.brick + GAP) })).filter((b) => Math.floor(b.i / COLS) === row && b.n > 0);
    if (here.length === 0) continue;
    stage.put(`row-${round}-${row}`, { x: f.left + 8, y: TOP + y, w: f.w - 16, h: BRICK, z: 1, ease: 260 + row * 90, curve: "spring" }, (g, w, h) => {
      const color = g.createLinearGradient(-y, 0, w + 120 - y, h);
      tones.forEach((c, i) => color.addColorStop(i / 2, c));
      const shine = g.createLinearGradient(0, 0, 0, h);
      shine.addColorStop(0, "rgba(255,255,255,.42)");
      shine.addColorStop(0.5, "rgba(255,255,255,.06)");
      shine.addColorStop(1, "rgba(0,0,0,.14)");
      g.shadowColor = env.theme.dark ? tones[1] : "rgba(20,10,60,.25)";
      g.shadowBlur = 8;
      g.shadowOffsetY = 3;
      g.fillStyle = color;
      g.beginPath();
      for (const b of here) g.roundRect(b.x, 0, f.brick, h, 7);
      g.fill();
      g.shadowColor = "transparent";
      g.fillStyle = shine;
      g.fill();
      for (const { n, i, x } of here) {
        if (all[i] !== "#") continue;
        g.strokeStyle = "#fff";
        g.lineWidth = 2;
        g.beginPath();
        // 要打两下的有一圈边，打过一下就裂了
        if (n > 1) g.roundRect(x + 3, 3, f.brick - 6, h - 6, 4.5);
        else crack(g, x + f.brick * 0.5, h);
        g.stroke();
      }
    });
  }
}
function crack(g: Pen, x: number, h: number) {
  g.moveTo(x - 3, 0);
  g.lineTo(x + 3, h * 0.35);
  g.lineTo(x - 4, h * 0.6);
  g.lineTo(x + 2, h);
  g.moveTo(x + 3, h * 0.35);
  g.lineTo(x + 13, h * 0.55);
  g.moveTo(x - 4, h * 0.6);
  g.lineTo(x - 13, h * 0.45);
}

const HEART = "M9 16C2 11 0 8 0 5a4.6 4.6 0 0 1 9-1.6A4.6 4.6 0 0 1 18 5c0 3-2 6-9 11z";

function drawHud(stage: Stage, env: CanvasEnv) {
  const t = env.theme;
  const f = field(env);
  stage.put("score", { x: f.left, y: 0, w: 130, h: HUD - 8, z: 1 }, (g, w) => {
    g.text(String(score), 6, 0, { size: 26, weight: 800, width: w - 6 });
    g.text(record ? "新纪录" : goal > 0 ? `最高 ${goal}` : "分", 6, 32, { size: 12, weight: record ? 700 : 400, color: record ? t.accent : t.muted, width: w - 6 });
  });
  const total = [...plan()].filter((c) => c !== ".").length;
  const left = bricks.filter((n) => n > 0).length;
  stage.put("level", { x: f.left + f.w / 2 - 35, y: 4, w: 70, h: 36, z: 1 }, (g, w) => {
    g.text(`第 ${level} 关`, 0, 0, { size: 14, weight: 700, align: "center", width: w });
    box(g, 0, 26, w, 5, 2.5, t.accentSoft);
    if (left < total) box(g, 0, 26, Math.max(5, w * (1 - left / total)), 5, 2.5, t.accent);
  });
  stage.put("lives", { x: f.left + f.w - 79, y: 14, w: 75, h: 12, z: 1 }, (g, w) => {
    for (let i = 0; i < lives; i++) {
      g.save();
      g.translate(w - (i + 1) * 15, 0);
      g.scale(0.7, 0.7);
      g.path(HEART, { fill: t.hues.pink.solid });
      g.restore();
    }
  });
  if (mode !== "play") return;
  stage.put("pause", { x: f.left + f.w - 52 - lives * 15, y: 0, w: 44, h: 44, z: 1, tap: true, label: "暂停" }, (g) => {
    box(g, 6, 4, 32, 32, 16, t.accentSoft);
    box(g, 16.5, 13, 4, 14, 1.5, t.ink);
    box(g, 23.5, 13, 4, 14, 1.5, t.ink);
  });
}

/** 开始、暂停、结束：一张卡片，最多两个按钮。 */
function drawPanel(stage: Stage, env: CanvasEnv) {
  const t = env.theme;
  const f = field(env);
  const { run, best } = env.data as Data;
  const kept = saved(env) ? "已记下" : "正在记…";
  const p = {
    idle: run
      ? { small: "接着上次", big: `第 ${run.level} 关`, more: `${run.score} 分，还有 ${run.lives} 条命`, go: "接着玩" }
      : { small: best > 0 ? `最高 ${best} 分` : "手指或鼠标移动挡板", big: "打砖块", more: "过关、掉命、离开时自动记下", go: "开始" },
    paused: { small: `第 ${level} 关`, big: "停一会儿", more: saved(env) ? `已记下，${score} 分` : `${score} 分`, go: "接着玩" },
    over: { small: record ? "新纪录" : goal > 0 ? `最高 ${goal} 分` : "这一局", big: `${score}`, more: `到第 ${level} 关，最长连击 ${longest}，${kept}`, go: "再来一局" },
  }[mode as "idle" | "paused" | "over"];
  const again = mode === "paused" || (mode === "idle" && run !== null);
  const w = Math.min(f.w - 32, 300);
  const h = again ? 252 : 204;
  const x = f.left + (f.w - w) / 2;
  const y = Math.max(TOP + 5 * (BRICK + GAP) + 6, (f.h - h) * 0.72);
  stage.put(`panel-${mode}`, { x, y, w, h, z: 7, ease: 320, curve: "spring" }, (g, w, h) => {
    g.shadowColor = "rgba(20,10,60,.3)";
    g.shadowBlur = 30;
    g.shadowOffsetY = 10;
    box(g, 0, 0, w, h, 24, t.surface);
    g.shadowColor = "transparent";
    g.text(p.small, 16, 22, { size: 13, weight: 700, color: t.accent, align: "center", width: w - 32 });
    g.text(p.big, 16, 44, { size: 36, weight: 800, align: "center", width: w - 32 });
    g.text(p.more, 16, 98, { size: 13, color: t.muted, align: "center", width: w - 32 });
  });
  stage.put("go", { x: x + 20, y: y + 132, w: w - 40, h: 50, z: 8, tap: true, label: p.go, ease: 320, curve: "spring" }, (g, w, h) => {
    box(g, 0, 0, w, h, h / 2, t.accent);
    g.text(p.go, 0, h / 2, { size: 17, weight: 700, color: t.accentInk, align: "center", width: w, middle: true });
  });
  if (!again) return;
  stage.put("again", { x: x + 20, y: y + 190, w: w - 40, h: 46, z: 8, tap: true, label: "重新开始", ease: 320, curve: "spring" }, (g, w, h) => {
    g.text("重新开始", 0, h / 2, { size: 15, weight: 600, color: t.muted, align: "center", width: w, middle: true });
  });
}
