// 一段一个键：focus/日期/开始的时间。开始时就写下，中途停下就删掉，所以到点后不用再做什么。
type Session = { what: string; from: number; to: number };
const DAY = 86_400_000;
const MINUTES = ["15", "25", "45", "60"];

const long = (minutes: number) => (minutes < 60 ? `${minutes} 分钟` : `${Math.floor(minutes / 60)} 小时${minutes % 60 ? ` ${minutes % 60} 分` : ""}`);
const back = (date: string, n: number) => new Date(Date.parse(`${date}T00:00:00Z`) - n * DAY).toISOString().slice(0, 10);

async function on(date: string) {
  const { items } = await state.list({ prefix: `focus/${date}/`, descending: true, limit: 200 });
  return items.map((i) => ({ key: i.key, ...(i.value as Session) }));
}

/** 正在进行的那一段；半夜前开始的在昨天下面。 */
async function running(today: string, now: number) {
  return [...(await on(today)), ...(await on(back(today, 1)))].find((s) => s.to > now);
}

const total = (all: Session[], now: number) => all.filter((s) => s.to <= now).reduce((n, s) => n + Math.round((s.to - s.from) / 60_000), 0);

export async function view(): Promise<View> {
  const { iso, unix_ms: now } = await time.now();
  const today = iso.slice(0, 10);
  const days: { date: string; all: (Session & { key: string })[] }[] = [];
  for (let n = 6; n >= 0; n--) days.push({ date: back(today, n), all: await on(back(today, n)) });
  const current = [...days[6].all, ...days[5].all].find((s) => s.to > now);
  const finished = days[6].all.filter((s) => s.to <= now);
  const minutes = total(finished, now);
  const week = days.reduce((n, d) => n + total(d.all, now), 0);
  // 最近做过的几件，点一下照样再来一段；从来没有过就给几种长短
  const seen = new Map<string, string>();
  for (const s of days.flatMap((d) => d.all).sort((a, b) => b.from - a.from)) {
    if (s.to <= now && !seen.has(s.what)) seen.set(s.what, String(Math.round((s.to - s.from) / 60_000)));
  }
  const ready = [...seen].filter(([, m]) => MINUTES.includes(m)).slice(0, 3);
  const quick = (what: string, m: string, subtitle?: string): ListItem => ({
    key: `${what}/${m}`, icon: "hourglass", title: what, subtitle, value: `${m} 分钟`, action: { name: "again", data: { what, minutes: m } },
  });
  return {
    type: "column",
    glance: week > 0 || current
      ? { label: current ? "正在专注" : "今天", value: current ? current.what : long(minutes), mini: { kind: "trend", values: days.map((d) => total(d.all, now)) } }
      : undefined,
    // 到点就换成做完的样子
    redraw_at: current?.to,
    children: current
      ? [
          // 正在做的时候只留要紧的，免得分心
          { type: "timer", from: current.from, to: current.to, label: current.what, done: "做完了，歇一会儿" },
          {
            type: "row",
            children: [
              { type: "button", label: "提前做完", icon: "checklist", action: { name: "finish", data: current.key } },
              { type: "button", label: "不算了", action: { name: "stop", data: current.key } },
            ],
          },
          { type: "text", style: "hint", text: minutes > 0 ? `今天已经专注了 ${long(minutes)}` : "今天的第一段" },
        ]
      : [
          ...(week > 0
            ? [{ type: "stat" as const, style: "main" as const, label: "今天专注了", value: long(minutes), note: finished.length > 0 ? `${finished.length} 段` : "还没有开始" }]
            : [{ type: "text" as const, style: "title" as const, text: "放下手机，专心做一件事" }]),
          ready.length > 0
            ? { type: "list", title: "再来一段", empty: "", items: ready.map(([what, m]) => quick(what, m)) }
            : {
                type: "list",
                title: "点一个就开始",
                empty: "",
                items: [quick("先开个头", "15", "不想动的时候"), quick("专心做一件事", "25", "做完歇 5 分钟"), quick("做件大的", "45", "中间不看手机")],
              },
          ...(week > 0
            ? [{
                type: "chart" as const,
                kind: "bar" as const,
                title: "最近七天（分钟）",
                points: days.map((d) => ({ label: `${Number(d.date.slice(8))} 日`, value: total(d.all, now) })),
              }]
            : []),
          ...(finished.length > 0
            ? [{
                type: "list" as const,
                title: "今天做完的",
                empty: "",
                items: finished.map((s) => ({
                  key: s.key, icon: "checklist" as const, title: s.what, value: long(Math.round((s.to - s.from) / 60_000)),
                  detail: [{ type: "button" as const, label: "删除这一段", style: "danger" as const, action: { name: "remove", data: s.key } }],
                })),
              }]
            : []),
          {
            type: "popup",
            label: "开始一段",
            icon: "hourglass",
            style: "main",
            children: [
              {
                type: "form",
                submit: "开始",
                action: { name: "start" },
                fields: [
                  { name: "what", label: "专心做什么", kind: "text" },
                  { name: "minutes", label: "多少分钟", kind: "select", options: MINUTES, value: "25", required: true },
                ],
              },
            ],
          },
        ],
  };
}

/** 到点提醒一次。关了这项权限的，照样能计时。 */
async function ring(iso: string, now: number, to: number, what: string) {
  // 当地时间当成 UTC 算，时差就跟着走
  const local = new Date(Date.parse(`${iso.slice(0, 19)}Z`) + to - now).toISOString().slice(0, 19).replace("T", " ");
  try {
    await remind.set({ id: "focus", at: local, title: "做完了，歇一会儿", body: what });
    return true;
  } catch {
    return false;
  }
}

export async function act(a: UiAction): Promise<string> {
  const { iso, unix_ms: now } = await time.now();
  const today = iso.slice(0, 10);
  if (a.name === "stop" || a.name === "finish" || a.name === "remove") {
    const s = (await state.get({ key: a.data })).value as Session | null;
    if (!s) throw new InputError("这一段已经删掉了");
    if (a.name !== "remove" && s.to <= now) throw new InputError("这一段已经结束了");
    const minutes = Math.floor((now - s.from) / 60_000);
    if (a.name === "finish" && minutes < 1) throw new InputError("还不到一分钟");
    await state.set({ key: a.data, value: a.name === "finish" ? { ...s, to: s.from + minutes * 60_000 } : null });
    if (a.name !== "remove" || s.to > now) await remind.cancel({ id: "focus" }).catch(() => {});
    return a.name === "finish" ? `做完了：${s.what}，${long(minutes)}` : a.name === "stop" ? "停下了，这一段不算" : `删掉了：${s.what}`;
  }
  if (await running(today, now)) throw new InputError("已经在专注了，先做完或停下");
  const wanted = a.name === "again" ? a.data : a.values;
  if (!MINUTES.includes(wanted.minutes)) throw new InputError("请选多少分钟");
  const minutes = Number(wanted.minutes);
  const what = wanted.what.trim().slice(0, 40) || "专注";
  const to = now + minutes * 60_000;
  await state.set({ key: `focus/${today}/${now}`, value: { what, from: now, to } });
  return `开始：${what}，${minutes} 分钟${(await ring(iso, now, to, what)) ? "，到点提醒你" : ""}`;
}
