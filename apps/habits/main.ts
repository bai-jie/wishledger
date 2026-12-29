// 习惯：habit/编号；打卡：done/日期/编号，有就是做到了；remind：每天几点提醒，今天都做到了就从明天起。
type Habit = { name: string; kind: string };
const KINDS: { [name: string]: { icon: Icon; color: Color } } = {
  运动: { icon: "sport", color: "purple" },
  学习: { icon: "book", color: "blue" },
  健康: { icon: "heart", color: "teal" },
  作息: { icon: "moon", color: "indigo" },
  其他: { icon: "star", color: "amber" },
};
const names = Object.keys(KINDS);
const DAY = 86_400_000;
/** 每个习惯画最近多少天。 */
const RECENT = 36;
/** 还没有习惯时，点一下就能加的。 */
const IDEAS: Habit[] = [
  { name: "喝够 6 杯水", kind: "健康" },
  { name: "出门走 20 分钟", kind: "运动" },
  { name: "看 10 页书", kind: "学习" },
  { name: "12 点前睡", kind: "作息" },
];

/** 日期往前 n 天；只算日期，不涉及时区。 */
const back = (date: string, n: number) => new Date(Date.parse(`${date}T00:00:00Z`) - n * DAY).toISOString().slice(0, 10);

const form = (submit: string, action: Action, h: Habit): View => ({
  type: "form",
  submit,
  action,
  fields: [
    { name: "name", label: "每天要做什么", kind: "text", value: h.name || undefined, required: true, hint: "小一点更容易做到，如“看书 20 分钟”" },
    { name: "kind", label: "哪一类", kind: "select", options: names.map((label) => ({ label, ...KINDS[label] })), value: h.kind, required: true },
  ],
});

async function list(prefix: string) {
  const all: { key: string; value: JsonValue }[] = [];
  let after: string | undefined;
  do {
    const r = await state.list({ prefix, limit: 1000, after });
    all.push(...r.items);
    after = r.next ?? undefined;
  } while (after);
  return all;
}

type Clock = { time: string; skip?: string };

/** 定好的提醒跟上现在的情况：今天都做到了，今天就不提醒。`time` 是新选的，空的是不再提醒。返回定没定上。 */
async function aim(chosen?: string): Promise<boolean> {
  const old = (await state.get({ key: "remind" })).value as Clock | null;
  const at = chosen ?? old?.time;
  if (!at) {
    if (!old) return true;
    await state.set({ key: "remind", value: null });
    return remind.cancel({ id: "daily" }).then(() => true, () => false);
  }
  const today = (await time.now()).iso.slice(0, 10);
  const habits = await list("habit/");
  const did = new Set((await list(`done/${today}/`)).map((i) => i.key.slice(`done/${today}/`.length)));
  const all = habits.length > 0 && habits.every((h) => did.has(h.key.slice("habit/".length)));
  if (chosen === undefined && all === (old?.skip === today)) return true;
  try {
    // 今天的过了，系统会从明天起
    await remind.set({ id: "daily", at: `${all ? back(today, -1) : today} ${at}`, daily: true, title: "今天的习惯还没做完", body: "打开看看还差哪几件" });
  } catch {
    return false;
  }
  await state.set({ key: "remind", value: { time: at, ...(all ? { skip: today } : {}) } });
  return true;
}

export async function view(): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const habits = (await list("habit/")).map((i) => ({ id: i.key.slice("habit/".length), ...(i.value as Habit) }));
  const done = new Set((await list("done/")).map((i) => i.key.slice("done/".length)));
  const did = (id: string, date: string) => done.has(`${date}/${id}`);
  const streak = (id: string) => {
    // 今天还没做不算断
    let n = did(id, today) ? 0 : 1;
    const from = n;
    while (did(id, back(today, n))) n++;
    return n - from;
  };
  /** 最长连着做到过几天。 */
  const best = (id: string) => {
    let most = 0, n = 0, last = "";
    for (const d of [...done].filter((k) => k.endsWith(`/${id}`)).map((k) => k.slice(0, 10)).sort()) {
      n = last && back(d, 1) === last ? n + 1 : 1;
      last = d;
      most = Math.max(most, n);
    }
    return most;
  };
  const says = (id: string) => {
    const [now, most] = [streak(id), best(id)];
    if (now === 0) return most > 0 ? `最长连续 ${most} 天，从今天重新开始` : "还没开始连续";
    return most > now ? `连续 ${now} 天，最长 ${most} 天` : `连续 ${now} 天${now > 2 ? "，最长的一次" : ""}`;
  };
  const clock = ((await state.get({ key: "remind" })).value as Clock | null)?.time;
  const month = today.slice(0, 7);
  // 日历能翻到第一次打卡的那个月；最近半年，习惯多时少翻几个月，不然内容太多
  const first = [...done].map((k) => k.slice(0, 7)).sort()[0] ?? month;
  const before = (n: number) => back(`${month}-15`, n * 30).slice(0, 7);
  const oldest = before(habits.length > 10 ? 1 : 5);
  // 上个月总能翻到，月初也能补昨天的
  const from = [oldest, [first, before(1)].sort()[0]].sort()[1];
  const past = Array.from({ length: Math.round((Date.parse(today) - Date.parse(`${from}-01`)) / DAY) + 1 }, (_, i) => back(today, i)).reverse();
  const check = (id: string, name: string, date: string): View => ({
    type: "checkbox",
    label: name,
    checked: did(id, date),
    action: { name: "check", data: `${date}/${id}` },
  });
  const finished = habits.filter((h) => did(h.id, today)).length;
  // 这一周从周一开始
  const weekday = (new Date(`${today}T00:00:00Z`).getUTCDay() + 6) % 7;
  const week = Array.from({ length: weekday + 1 }, (_, i) => back(today, weekday - i));
  const part = (date: string) => habits.filter((h) => did(h.id, date)).length / (habits.length || 1);
  const add: View = {
    type: "popup",
    label: "加一个习惯",
    style: "main",
    children: [form("加上", { name: "add" }, { name: "", kind: names[0] })],
  };
  if (habits.length === 0) {
    return {
      type: "column",
      children: [
        { type: "text", style: "title", text: "先从一件小事开始" },
        {
          type: "list",
          title: "点一个就加上",
          empty: "",
          items: IDEAS.map((h, i) => ({ key: String(i), ...KINDS[h.kind], title: h.name, action: { name: "idea", data: i } })),
        },
        add,
      ],
    };
  }
  return {
    type: "column",
    glance: {
      label: "今天",
      value: `${finished}/${habits.length}`,
      mini: { kind: "days", values: Array.from({ length: 7 }, (_, i) => part(back(today, 6 - i))) },
    },
    children: [
      {
        type: "calendar",
        week: today,
        days: week.map((date) => ({
          date,
          selected: date === today,
          level: part(date) > 0 ? Math.ceil(part(date) * 4) : undefined,
          detail: date === today ? undefined : habits.map((h) => check(h.id, h.name, date)),
        })),
      },
      {
        type: "list",
        title: "今天",
        note: finished === habits.length ? "都做到了" : `做到了 ${finished}/${habits.length}`,
        empty: "",
        items: habits.map((h) => ({
          key: h.id,
          ...(KINDS[h.kind] ?? KINDS["其他"]),
          title: h.name,
          subtitle: says(h.id),
          children: [check(h.id, h.name, today)],
          mini: { kind: "days", values: Array.from({ length: RECENT }, (_, i) => (did(h.id, back(today, RECENT - 1 - i)) ? 1 : 0)) },
          detail: [
            {
              type: "calendar",
              month,
              from,
              days: past.map((date) => ({
                date,
                level: did(h.id, date) ? 4 : undefined,
                action: { name: "day", data: `${date}/${h.id}` },
              })),
            },
            { type: "text", style: "hint", text: "点一天，补上或取消那天的打卡。" },
            {
              type: "card",
              title: "改名或删除",
              collapsed: true,
              children: [
                form("保存", { name: "edit", data: h.id }, h),
                { type: "text", style: "hint", text: "删掉后，它的打卡记录也一起删掉。" },
                { type: "button", label: "删除这个习惯", style: "danger", action: { name: "remove", data: h.id } },
              ],
            },
          ],
        })),
      },
      {
        type: "card",
        title: clock ? `每天 ${clock} 提醒` : "每天提醒我",
        collapsed: true,
        children: [
          {
            type: "form",
            submit: "保存",
            action: { name: "remind" },
            fields: [{ name: "time", label: "几点", kind: "time", value: clock, hint: "都做到了的那天不提醒；不填就不提醒" }],
          },
        ],
      },
      add,
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  if (a.name === "remind") {
    if (!(await aim(a.values.time ?? ""))) throw new InputError("没有定上提醒，看看它的权限是不是关了");
    return a.values.time ? `每天 ${a.values.time} 提醒你` : "不再提醒了";
  }
  const said = await change(a);
  await aim();
  return said;
}

async function change(a: UiAction): Promise<string> {
  if (a.name === "add" || a.name === "edit") {
    const name = a.values.name.trim();
    if (!name || name.length > 40) throw new InputError("写 1 到 40 个字");
    if (!names.includes(a.values.kind)) throw new InputError("请选一类");
    if (a.name === "edit") {
      if (!(await state.get({ key: `habit/${a.data}` })).value) throw new InputError("这个习惯已经删掉了");
      await state.set({ key: `habit/${a.data}`, value: { name, kind: a.values.kind } });
      return `改好了：${name}`;
    }
    if ((await list("habit/")).length >= 30) throw new InputError("最多 30 个，先删掉几个不做的");
    const { unix_ms } = await time.now();
    await state.set({ key: `habit/${unix_ms}`, value: { name, kind: a.values.kind } });
    return `加上了：${name}`;
  }
  if (a.name === "idea") {
    const { unix_ms } = await time.now();
    await state.set({ key: `habit/${unix_ms}`, value: IDEAS[a.data] });
    return `加上了：${IDEAS[a.data].name}`;
  }
  if (a.name === "remove") {
    await state.set({ key: `habit/${a.data}`, value: null });
    // 一次最多清这么多，请求数有上限；剩下的没有习惯对应，不会显示
    const old = (await list("done/")).filter((i) => i.key.endsWith(`/${a.data}`)).slice(-300);
    for (const i of old) await state.set({ key: i.key, value: null });
    return "删掉了";
  }
  const [date, id] = String(a.data).split("/");
  const habit = (await state.get({ key: `habit/${id}` })).value as Habit | null;
  if (!habit) throw new InputError("这个习惯已经删掉了");
  const key = `done/${date}/${id}`;
  const yes = a.name === "day" ? (await state.get({ key })).value !== true : a.values.checked === "true";
  await state.set({ key, value: yes ? true : null });
  return yes ? `打卡：${habit.name}` : `取消了：${habit.name}`;
}
