// 习惯：habit/编号；打卡：done/日期/编号，有就是做到了。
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
const RECENT = 54;

/** 日期往前 n 天；只算日期，不涉及时区。 */
const back = (date: string, n: number) => new Date(Date.parse(`${date}T00:00:00Z`) - n * DAY).toISOString().slice(0, 10);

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
          detail: date === today || habits.length === 0 ? undefined : habits.map((h) => check(h.id, h.name, date)),
        })),
      },
      {
        type: "list",
        title: "今天",
        note: habits.length > 0 ? `做到了 ${finished}/${habits.length}` : undefined,
        empty: "先加一个想坚持的习惯，小一点更容易做到",
        items: habits.map((h) => ({
          key: h.id,
          ...(KINDS[h.kind] ?? KINDS["其他"]),
          title: h.name,
          subtitle: streak(h.id) > 0 ? `连续 ${streak(h.id)} 天` : "还没开始连续",
          children: [check(h.id, h.name, today)],
          mini: { kind: "days", values: Array.from({ length: RECENT }, (_, i) => (did(h.id, back(today, RECENT - 1 - i)) ? 1 : 0)) },
          detail: [
            { type: "text", style: "hint", text: "删掉后，它的打卡记录也一起删掉。" },
            { type: "button", label: "删除这个习惯", style: "danger", action: { name: "remove", data: h.id } },
          ],
        })),
      },
      {
        type: "popup",
        label: "加一个习惯",
        style: "main",
        children: [
          {
            type: "form",
            submit: "加上",
            action: { name: "add" },
            fields: [
              { name: "name", label: "每天要做什么", kind: "text", required: true, hint: "如“看书 20 分钟”" },
              { name: "kind", label: "哪一类", kind: "select", options: names, value: names[0], required: true },
            ],
          },
        ],
      },
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  if (a.name === "add") {
    const name = a.values.name.trim();
    if (!name || name.length > 40) throw new InputError("写 1 到 40 个字");
    if (!names.includes(a.values.kind)) throw new InputError("请选一类");
    if ((await list("habit/")).length >= 30) throw new InputError("最多 30 个，先删掉几个不做的");
    const { unix_ms } = await time.now();
    await state.set({ key: `habit/${unix_ms}`, value: { name, kind: a.values.kind } });
    return `加上了：${name}`;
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
  const yes = a.values.checked === "true";
  await state.set({ key: `done/${date}/${id}`, value: yes ? true : null });
  return yes ? `打卡：${habit.name}` : `取消了：${habit.name}`;
}
