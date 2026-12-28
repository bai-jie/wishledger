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
  return {
    type: "column",
    glance: { label: current ? "正在专注" : "今天", value: current ? current.what : long(minutes), mini: { kind: "trend", values: days.map((d) => total(d.all, now)) } },
    children: [
      ...(current
        ? [
            { type: "timer" as const, from: current.from, to: current.to, label: current.what, done: "做完了，歇一会儿" },
            { type: "button" as const, label: "停下，这一段不算", icon: "clock" as const, action: { name: "stop", data: current.key } },
          ]
        : [{ type: "stat" as const, style: "main" as const, label: "今天专注了", value: long(minutes), note: finished.length > 0 ? `${finished.length} 段` : "还没有开始" }]),
      {
        type: "chart",
        kind: "bar",
        title: "最近七天（分钟）",
        points: days.map((d) => ({ label: `${Number(d.date.slice(8))} 日`, value: total(d.all, now) })),
      },
      {
        type: "list",
        title: "今天做完的",
        empty: "做完一段会记在这里",
        items: finished.map((s) => ({ key: s.key, icon: "hourglass", title: s.what, value: long(Math.round((s.to - s.from) / 60_000)) })),
      },
      ...(current
        ? []
        : [
            {
              type: "popup" as const,
              label: "开始一段",
              icon: "hourglass" as const,
              style: "main" as const,
              children: [
                {
                  type: "form" as const,
                  submit: "开始",
                  action: { name: "start" },
                  fields: [
                    { name: "what", label: "专心做什么", kind: "text" as const },
                    { name: "minutes", label: "多少分钟", kind: "select" as const, options: MINUTES, value: "25", required: true },
                  ],
                },
              ],
            },
          ]),
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  const { iso, unix_ms: now } = await time.now();
  const today = iso.slice(0, 10);
  if (a.name === "stop") {
    const s = (await state.get({ key: a.data })).value as Session | null;
    if (!s || s.to <= now) throw new InputError("这一段已经结束了");
    await state.set({ key: a.data, value: null });
    return "停下了，这一段不算";
  }
  if (await running(today, now)) throw new InputError("已经在专注了，先做完或停下");
  const minutes = Number(a.values.minutes);
  if (!MINUTES.includes(a.values.minutes)) throw new InputError("请选多少分钟");
  const what = a.values.what.trim().slice(0, 40) || "专注";
  await state.set({ key: `focus/${today}/${now}`, value: { what, from: now, to: now + minutes * 60_000 } });
  return `开始：${what}，${minutes} 分钟`;
}
