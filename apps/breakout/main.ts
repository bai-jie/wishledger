// 打砖块。玩的时候都在画布里算，一局完了才告诉应用一次。
type Game = { at: number; score: number; level: number };
const KEEP = 20;

export async function view(): Promise<View> {
  const { items } = await state.list({ prefix: "game/", limit: KEEP * 2 });
  const games = items.map((i) => i.value as Game);
  const best = (await state.get({ key: "best" })).value as Game | null;
  const count = ((await state.get({ key: "count" })).value as number | null) ?? 0;
  return {
    type: "column",
    glance: { label: "最高分", value: String(best?.score ?? 0) },
    children: [
      { type: "canvas", name: "game", label: "打砖块", sound: true, data: { best: best?.score ?? 0 } },
      ...(count > 0
        ? [
            {
              type: "grid" as const,
              children: [
                { type: "stat" as const, label: "最高分", value: String(best?.score ?? 0) },
                { type: "stat" as const, label: "最远", value: `第 ${best?.level ?? 1} 关` },
                { type: "stat" as const, label: "玩了", value: `${count} 局` },
              ],
            },
            {
              type: "chart" as const,
              kind: "bar" as const,
              title: "最近几局的分数",
              points: games.slice(-KEEP).map((g, i, all) => ({ label: i === all.length - 1 ? "刚才" : `前 ${all.length - 1 - i} 局`, value: g.score })),
            },
          ]
        : []),
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  const score = Number(a.data?.score);
  const level = Number(a.data?.level);
  if (a.name !== "over" || !Number.isSafeInteger(score) || score < 0 || !Number.isSafeInteger(level)) throw new InputError("这一局的分数看不懂");
  const { unix_ms } = await time.now();
  const game: Game = { at: unix_ms, score, level };
  const best = (await state.get({ key: "best" })).value as Game | null;
  const count = ((await state.get({ key: "count" })).value as number | null) ?? 0;
  const { items } = await state.list({ prefix: "game/", limit: KEEP * 2 });
  for (const old of items.slice(0, Math.max(0, items.length - KEEP + 1))) await state.set({ key: old.key, value: null });
  await state.set({ key: `game/${unix_ms}`, value: game });
  await state.set({ key: "count", value: count + 1 });
  const record = score > (best?.score ?? 0);
  // 最远到第几关和最高分分开记
  if (record || level > (best?.level ?? 0)) await state.set({ key: "best", value: { at: unix_ms, score: Math.max(score, best?.score ?? 0), level: Math.max(level, best?.level ?? 1) } });
  return record ? `新的最高分：${score}` : `${score} 分，最高 ${best?.score}`;
}

// ---------- 游戏 ----------

/** 数字是颜色，# 要打两下，. 是空的。打完最后一关从头来，更快。 */
const LEVELS = [
  ["11111111", "22222222", "33333333", "44444444"],
  ["1......1", "22....22", "333..333", "44444444", ".555555."],
  ["..1111..", ".122221.", "12#33#21", ".122221.", "..1111.."],
  ["1.2.3.4.", ".1.2.3.4", "5.1.2.3.", ".5.1.2.3", "########"],
  ["#111111#", "#2....2#", "#2.33.2#", "#2....2#", "#444444#"],
  ["55555555", "5#4444#5", "54333345", "54322345", "5#4444#5"],
];
const HUES: Color[] = ["gray", "pink", "orange", "amber", "teal", "blue"];
const COLS = 8;
const GAP = 5;
const R = 7;
const TOP = 56;
const BRICK = 22;
const PADDLE_H = 13;
const FASTEST = 620;

type Gift = "宽" | "多" | "慢" | "命";
const GIFTS: Record<Gift, Color> = { 宽: "green", 多: "blue", 慢: "teal", 命: "pink" };
type Ball = { id: number; x: number; y: number; vx: number; vy: number };
type Falling = { id: number; what: Gift; x: number; y: number };
type Spark = { id: number; x: number; y: number; tx: number; ty: number; hue: Color; moved: boolean };

let state_: "idle" | "ready" | "play" | "paused" | "over" = "idle";
let level = 1;
let score = 0;
let lives = 3;
let combo = 0;
let record = false;
/** 每块还要打几下 */
let bricks: { hp: number; hue: Color }[] = [];
/** 每摆一次砖换一个，新砖才有出现的动画 */
let round = 0;
let ids = 0;
let balls: Ball[] = [];
let gifts: Falling[] = [];
let sparks: Spark[] = [];
/** 飘起来的分数 */
let floats: { id: number; x: number; y: number; text: string; moved: boolean }[] = [];
let trail: { x: number; y: number }[] = [];
/** 挡板的左边、还宽多少秒 */
let paddle = 0;
let wide = 0;
let slow = 0;
let direction = 0;

/** 宽的屏幕上，场地在正中间。 */
function field(env: CanvasEnv) {
  const w = Math.min(env.width, 520);
  const h = Math.round(Math.max(430, Math.min(560, w * 1.3)));
  return { left: (env.width - w) / 2, w, h, floor: h - 34, brick: (w - GAP * (COLS + 1)) / COLS };
}
const paddleWidth = (env: CanvasEnv) => Math.round(field(env).w * (wide > 0 ? 0.33 : 0.22));
const speed = () => Math.min(FASTEST, 300 + level * 22) * (slow > 0 ? 0.65 : 1);

function setLevel() {
  const plan = LEVELS[(level - 1) % LEVELS.length];
  bricks = [...plan.join("")].map((c) => (c === "." ? { hp: 0, hue: "gray" } : c === "#" ? { hp: 2, hue: "gray" } : { hp: 1, hue: HUES[Number(c)] }));
  round++;
  gifts = [];
}

/** 球停在挡板上，等着发。 */
function hold(env: CanvasEnv) {
  state_ = "ready";
  combo = 0;
  trail = [];
  wide = slow = 0;
  balls = [{ id: ++ids, x: paddle + paddleWidth(env) / 2, y: field(env).floor - R - 1, vx: 0, vy: 0 }];
}

function press(env: CanvasEnv) {
  if (state_ === "idle" || state_ === "over") {
    level = 1;
    score = 0;
    lives = 3;
    record = false;
    paddle = field(env).left + (field(env).w - paddleWidth(env)) / 2;
    setLevel();
    hold(env);
  } else if (state_ === "ready") {
    const a = (env.random() - 0.5) * 0.9;
    for (const b of balls) {
      b.vx = Math.sin(a) * speed();
      b.vy = -Math.cos(a) * speed();
    }
    state_ = "play";
  } else if (state_ === "paused") state_ = "play";
}

function burst(x: number, y: number, hue: Color, env: CanvasEnv) {
  if (env.theme.reduced) return;
  for (let i = 0; i < 5 && sparks.length < 40; i++) {
    const a = env.random() * 6.28;
    const far = 18 + env.random() * 26;
    sparks.push({ id: ++ids, x, y, tx: x + Math.cos(a) * far, ty: y + Math.sin(a) * far + 14, hue, moved: false });
  }
}

const boxOf = (i: number, env: CanvasEnv) => {
  const f = field(env);
  return { x: f.left + GAP + (i % COLS) * (f.brick + GAP), y: TOP + Math.floor(i / COLS) * (BRICK + GAP), w: f.brick, h: BRICK };
};

function hit(i: number, env: CanvasEnv) {
  const b = bricks[i];
  const box = boxOf(i, env);
  const [x, y] = [box.x + box.w / 2, box.y + box.h / 2];
  b.hp--;
  combo++;
  // 连着打中，一个比一个高
  env.sound({ pitch: 392 * 2 ** (Math.min(combo, 12) / 12), ms: 90, tone: b.hp > 0 ? "buzz" : "bright", volume: 0.5 });
  const got = 10 * Math.min(combo, 10);
  score += got;
  if (combo > 2 && floats.length < 6) floats.push({ id: ++ids, x, y, text: `+${got}`, moved: false });
  if (b.hp > 0) return;
  burst(x, y, b.hue, env);
  if (env.random() < 0.16 && gifts.length < 3) {
    const n = env.random();
    gifts.push({ id: ++ids, what: n < 0.34 ? "宽" : n < 0.68 ? "多" : n < 0.92 ? "慢" : "命", x, y });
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
  if (b.y < 44 + R) [b.y, b.vy] = [44 + R, Math.abs(b.vy)];
  for (let i = 0; i < bricks.length; i++) {
    if (bricks[i].hp <= 0) continue;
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
    env.sound({ pitch: 196, ms: 70, volume: 0.5 });
  }
}

function frame(dt: number, env: CanvasEnv) {
  const f = field(env);
  const w = paddleWidth(env);
  if (direction) paddle = Math.max(f.left, Math.min(f.left + f.w - w, paddle + direction * 620 * dt));
  if (state_ === "ready") balls[0].x = paddle + w / 2;
  if (state_ !== "play") return;
  wide = Math.max(0, wide - dt);
  slow = Math.max(0, slow - dt);
  const steps = Math.max(1, Math.ceil((speed() * dt) / 5));
  for (let i = 0; i < steps; i++) for (const b of balls) step(b, dt / steps, env);
  balls = balls.filter((b) => b.y < f.h + 20);
  for (const g of gifts) {
    g.y += 150 * dt;
    if (g.y > f.floor - 12 && g.y < f.floor + 20 && g.x > paddle - 14 && g.x < paddle + w + 14) {
      take(g.what);
      env.sound([523, 659, 784].map((pitch, i) => ({ pitch, ms: 110, after: i * 70, tone: "bell" as const })));
      floats.push({ id: ++ids, x: g.x, y: f.floor - 20, text: { 宽: "挡板变宽", 多: "多几个球", 慢: "慢一点", 命: "多一条命" }[g.what], moved: false });
      g.y = 1e4;
    }
  }
  gifts = gifts.filter((g) => g.y < f.h + 20);
  if (balls[0]) trail = [{ x: balls[0].x, y: balls[0].y }, ...trail].slice(0, 6);
  if (balls.length === 0) {
    lives--;
    gifts = [];
    env.sound({ pitch: 330, to: lives > 0 ? 165 : 82, ms: lives > 0 ? 260 : 700, tone: "buzz", volume: 0.5 });
    if (lives > 0) return hold(env);
    state_ = "over";
    record = score > env.data.best;
    env.send("over", { score, level });
  } else if (bricks.every((b) => b.hp <= 0)) {
    level++;
    env.sound([523, 659, 784, 1047].map((pitch, i) => ({ pitch, ms: 160, after: i * 100, tone: "bell" as const })));
    setLevel();
    hold(env);
  }
}

export const game: Canvas = {
  event(e, env) {
    if (e.type === "tap") press(env);
    else if (e.type === "key" && e.key === " " && e.down && !e.repeat) press(env);
    else if (e.type === "key" && e.key === "ArrowLeft") direction = e.down ? -1 : Math.max(0, direction);
    else if (e.type === "key" && e.key === "ArrowRight") direction = e.down ? 1 : Math.min(0, direction);
    else if (e.type === "follow") {
      const f = field(env);
      paddle = Math.max(f.left, Math.min(f.left + f.w - paddleWidth(env), e.x));
      if (state_ === "ready") balls[0].x = paddle + paddleWidth(env) / 2;
    } else if (e.type === "resume" && state_ === "play") {
      state_ = "paused";
      direction = 0;
    } else if (e.type === "arrived") {
      const id = Number(e.id.split("-")[1]);
      sparks = sparks.filter((s) => s.id !== id);
      floats = floats.filter((s) => s.id !== id);
    } else if (e.type === "frame") frame(e.dt, env);
  },

  draw(stage, env) {
    const t = env.theme;
    const f = field(env);
    if (bricks.length === 0) setLevel();
    stage.height(f.h);
    env.frames(state_ === "play" || (state_ === "ready" && direction !== 0));
    const playing = state_ === "play" || state_ === "ready" || state_ === "paused";

    stage.put("field", { x: f.left, y: 0, w: f.w, h: f.h, z: 0, tap: true, label: { idle: "开始", ready: "发球", play: "正在玩", paused: "接着玩", over: "再来一局" }[state_] }, (g, w, h) => {
      const back = g.createLinearGradient(0, 0, 0, h);
      back.addColorStop(0, t.hues.purple.soft);
      back.addColorStop(1, t.sunken);
      g.fillStyle = back;
      g.beginPath();
      g.roundRect(0, 0, w, h, t.radius);
      g.fill();
    });
    stage.put("score", { x: f.left + 16, y: 8, w: f.w - 32, h: 36, z: 1 }, (g, w, h) => {
      g.text(String(score), 0, h / 2, { size: 24, weight: 700, middle: true });
      g.text(`第 ${level} 关 · 最高 ${Math.max(score, env.data.best)}`, 0, h / 2, { size: 13, color: t.muted, middle: true, align: "center", width: w });
      for (let i = 0; i < lives; i++) {
        g.fillStyle = t.hues.pink.solid;
        g.beginPath();
        g.arc(w - 7 - i * 17, h / 2, 5.5, 0, 7);
        g.fill();
      }
    });

    bricks.forEach((b, i) => {
      const box = boxOf(i, env);
      const gone = b.hp <= 0;
      if (gone && box.w === 0) return;
      const hue = t.hues[b.hue];
      stage.put(`brick-${round}-${i}`, { ...box, z: 1, opacity: gone ? 0 : 1, scale: gone ? 1.3 : 1, ease: 160 }, (g, w, h) => {
        g.fillStyle = b.hp > 1 ? t.muted : hue.solid;
        g.beginPath();
        g.roundRect(0, 0, w, h, 7);
        g.fill();
        g.fillStyle = "rgba(255,255,255,.26)";
        g.beginPath();
        g.roundRect(4, 3, w - 8, 5, 2.5);
        g.fill();
      });
    });

    for (const s of sparks) {
      const at = s.moved ? { x: s.tx, y: s.ty, opacity: 0, scale: 0.3, ease: 420 } : { x: s.x, y: s.y, ease: 0 };
      stage.put(`spark-${s.id}`, { w: 7, h: 7, z: 3, told: true, ...at }, (g, w, h) => {
        g.fillStyle = t.hues[s.hue].solid;
        g.beginPath();
        g.roundRect(0, 0, w, h, 2);
        g.fill();
      });
      s.moved = true;
    }
    for (const s of floats) {
      const x = Math.max(f.left, Math.min(f.left + f.w - 90, s.x - 45));
      stage.put(`float-${s.id}`, { x, y: s.moved ? s.y - 46 : s.y - 10, w: 90, h: 22, z: 6, told: true, opacity: s.moved ? 0 : 1, ease: s.moved ? 800 : 0 }, (g, w, h) => {
        g.text(s.text, 0, h / 2, { size: 14, weight: 700, align: "center", width: w, middle: true });
      });
      s.moved = true;
    }
    for (const g of gifts) {
      stage.put(`gift-${g.id}`, { x: g.x - 15, y: g.y - 12, w: 30, h: 24, z: 3 }, (p, w, h) => {
        p.fillStyle = t.hues[GIFTS[g.what]].solid;
        p.beginPath();
        p.roundRect(0, 0, w, h, 12);
        p.fill();
        p.text(g.what, 0, h / 2, { size: 13, weight: 700, color: "#fff", align: "center", width: w, middle: true });
      });
    }
    if (!playing) return say(stage, env);

    stage.put("paddle", { x: paddle, y: f.floor, w: paddleWidth(env), h: PADDLE_H, z: 2, follow: state_ === "paused" ? undefined : "x" }, (g, w, h) => {
      g.shadowColor = "rgba(20,10,60,.28)";
      g.shadowBlur = 10;
      g.shadowOffsetY = 4;
      g.fillStyle = t.accent;
      g.beginPath();
      g.roundRect(0, 0, w, h, h / 2);
      g.fill();
    });
    if (state_ === "play" && !t.reduced) {
      trail.forEach((p, i) => {
        if (i === 0) return;
        const r = R - i;
        stage.put(`trail-${i}`, { x: p.x - r, y: p.y - r, w: r * 2, h: r * 2, z: 2, opacity: 0.32 - i * 0.05 }, (g, w) => {
          g.fillStyle = t.accent;
          g.beginPath();
          g.arc(w / 2, w / 2, w / 2, 0, 7);
          g.fill();
        });
      });
    }
    for (const b of balls) {
      stage.put(`ball-${b.id}`, { x: b.x - R, y: b.y - R, w: R * 2, h: R * 2, z: 4, ease: 0 }, (g, w) => {
        g.fillStyle = t.ink;
        g.beginPath();
        g.arc(w / 2, w / 2, w / 2, 0, 7);
        g.fill();
      });
    }
    if (state_ !== "play") say(stage, env);
  },
};

function say(stage: Stage, env: CanvasEnv) {
  const t = env.theme;
  const f = field(env);
  const words = {
    idle: ["打砖块", "点一下开始。手指或鼠标移动挡板，也可以用方向键和空格"],
    ready: [level > 1 && combo === 0 && lives === 3 ? `第 ${level} 关` : "准备好了", "点一下发球"],
    play: ["", ""],
    paused: ["停在这里了", "点一下接着玩"],
    over: [record ? `新纪录，${score} 分` : `${score} 分`, "点一下再来一局"],
  }[state_];
  const w = Math.min(f.w - 40, 320);
  stage.put(`say-${state_}`, { x: f.left + (f.w - w) / 2, y: f.h * 0.56, w, h: 96, z: 5, ease: 260, curve: "spring" }, (g, w, h) => {
    g.shadowColor = "rgba(20,10,60,.18)";
    g.shadowBlur = 24;
    g.shadowOffsetY = 8;
    g.fillStyle = t.surface;
    g.beginPath();
    g.roundRect(0, 0, w, h, 18);
    g.fill();
    g.shadowColor = "transparent";
    g.text(words[0], 12, 16, { size: 21, weight: 700, align: "center", width: w - 24 });
    g.text(words[1], 16, 50, { size: 13, color: t.muted, align: "center", width: w - 32, lines: 2 });
  });
}
