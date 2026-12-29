// 一笔一个键：expense/日期/记下的时间-随机数。按月取只要按键的开头列，倒着列就是新的在前。
type Expense = { cents: number; kind: string; note: string };
type Entry = { key: string; date: string; value: Expense };
const KINDS: { [name: string]: { icon: Icon; color: Color } } = {
  吃饭: { icon: "food", color: "orange" },
  交通: { icon: "car", color: "green" },
  购物: { icon: "cart", color: "purple" },
  住房: { icon: "home", color: "blue" },
  娱乐: { icon: "game", color: "pink" },
  其他: { icon: "tag", color: "gray" },
};
const names = Object.keys(KINDS);

const yuan = (cents: number) => `¥${(cents / 100).toFixed(2).replace(/\B(?=(\d{3})+\.)/g, ",")}`;
const pad = (n: number) => String(n).padStart(2, "0");

/** 往前数第几个月，如 "2026-12"。 */
function back(month: string, n: number) {
  const all = Number(month.slice(0, 4)) * 12 + Number(month.slice(5)) - 1 - n;
  return `${Math.floor(all / 12)}-${pad((all % 12) + 1)}`;
}

/** 一个月的全部，新的在前。 */
async function month(prefix: string) {
  const all: Entry[] = [];
  let after: string | undefined;
  do {
    const r = await state.list({ prefix: `expense/${prefix}`, descending: true, limit: 1000, after });
    all.push(...r.items.map((i) => ({ key: i.key, date: i.key.split("/")[1], value: i.value as Expense })));
    after = r.next ?? undefined;
  } while (after);
  return all;
}

const sum = (all: Entry[]) => all.reduce((n, e) => n + e.value.cents, 0);
/** 到这个月的几号为止一共花了多少。 */
const until = (all: Entry[], day: number) => sum(all.filter((e) => Number(e.date.slice(8)) <= day));

/** 记一笔和改一笔用同一张表单。 */
const form = (submit: string, action: Action, e: { amount?: string; kind: string; note?: string; date: string }): View => ({
  type: "form",
  submit,
  action,
  fields: [
    { name: "amount", label: "金额（元）", kind: "number", value: e.amount, required: true },
    { name: "kind", label: "类别", kind: "select", options: names, value: e.kind, required: true },
    { name: "note", label: "备注", kind: "text", value: e.note },
    { name: "date", label: "日期", kind: "date", value: e.date, required: true },
  ],
});

/** 按天分组，一天一个列表。 */
function days(all: Entry[], today: string): View[] {
  const dates = [...new Set(all.map((e) => e.date))];
  return dates.map((date) => {
    const those = all.filter((e) => e.date === date);
    return {
      type: "list",
      title: date === today ? "今天" : `${Number(date.slice(5, 7))} 月 ${Number(date.slice(8))} 日`,
      note: yuan(sum(those)),
      empty: "",
      items: those.map((e) => ({
        key: e.key,
        ...(KINDS[e.value.kind] ?? KINDS["其他"]),
        title: e.value.note || e.value.kind,
        subtitle: e.value.note ? e.value.kind : undefined,
        value: yuan(e.value.cents),
        detail: [
          form("保存", { name: "edit", data: e.key }, { amount: String(e.value.cents / 100), kind: e.value.kind, note: e.value.note, date: e.date }),
          { type: "button", label: "今天又花了一样的", icon: "repeat", action: { name: "again", data: e.key } },
          { type: "button", label: "删除这一笔", style: "danger", action: { name: "remove", data: e.key } },
        ],
      })),
    };
  });
}

/** 各类花了多少，多的在前。 */
function byKind(all: Entry[]): ListItem[] {
  const total = sum(all);
  return names
    .map((name) => ({ name, cents: sum(all.filter((e) => e.value.kind === name)) }))
    .filter((k) => k.cents > 0)
    .sort((a, b) => b.cents - a.cents)
    .map((k) => ({
      key: k.name,
      ...KINDS[k.name],
      title: k.name,
      subtitle: `${Math.round((k.cents / total) * 100)}%`,
      value: yuan(k.cents),
      progress: k.cents / total,
    }));
}

export async function view(): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const day = Number(today.slice(8));
  const months: { name: string; all: Entry[] }[] = [];
  for (let n = 5; n >= 0; n--) {
    const name = back(today.slice(0, 7), n);
    months.push({ name, all: await month(name) });
  }
  const [last, now] = [months[4].all, months[5].all];
  const total = sum(now);
  const plan = (await state.get({ key: "plan" })).value as number | null;
  const less = until(last, day) - total;
  const running = Array.from({ length: day }, (_, i) => until(now, i + 1) / 100);
  const before = months.slice(0, 5).filter((m) => m.all.length > 0).reverse();
  const add: View = { type: "popup", label: "记一笔", style: "main", children: [form("记下", { name: "add" }, { kind: names[0], date: today })] };
  if (now.length + before.length === 0) return { type: "column", children: [{ type: "list", empty: "这个月还没有记账。先记下刚花的一笔", items: [] }, add] };
  const compare = last.length > 0 ? `比上月同期${less >= 0 ? "少" : "多"} ${yuan(Math.abs(less))}` : undefined;
  return {
    type: "column",
    glance: { label: "这个月", value: yuan(total).replace(/\.\d+$/, ""), mini: { kind: "trend", values: running } },
    children: [
      {
        type: "stat",
        style: "main",
        label: `${Number(today.slice(5, 7))} 月支出`,
        value: yuan(total),
        note: plan ? (total <= plan ? `预算 ${yuan(plan)}，还能花 ${yuan(plan - total)}` : `预算 ${yuan(plan)}，超了 ${yuan(total - plan)}`) : compare,
        progress: plan ? Math.min(1, total / plan) : undefined,
      },
      {
        type: "tabs",
        tabs: [
          { label: "明细", children: now.length > 0 ? days(now.slice(0, 300), today) : [{ type: "list", empty: "这个月还没有记账", items: [] }] },
          { label: "分类", children: [{ type: "list", empty: "记了账，这里会按类别加起来", items: byKind(now) }] },
          {
            label: "走势",
            children: [
              ...(now.length > 0
                ? [{
                    type: "chart" as const,
                    kind: "line" as const,
                    title: "一天天加起来（元）",
                    series: last.length > 0 ? ["这个月", "上个月"] : undefined,
                    points: running.map((v, i) => ({ label: `${i + 1} 日`, value: last.length > 0 ? [v, until(last, i + 1) / 100] : v })),
                  }]
                : []),
              ...(plan && compare ? [{ type: "text" as const, style: "hint" as const, text: compare }] : []),
              ...(before.length > 0
                ? [
                    {
                      type: "chart" as const,
                      kind: "bar" as const,
                      title: "半年来每月花了多少（元）",
                      points: months.map((m) => ({ label: `${Number(m.name.slice(5))} 月`, value: sum(m.all) / 100 })),
                    },
                    {
                      type: "list" as const,
                      title: "以前的月份",
                      empty: "",
                      items: before.map((m) => ({
                        key: m.name,
                        icon: "calendar" as const,
                        title: `${Number(m.name.slice(5))} 月`,
                        subtitle: `${m.all.length} 笔`,
                        value: yuan(sum(m.all)),
                        detail: [{ type: "list" as const, empty: "", items: byKind(m.all) }],
                      })),
                    },
                  ]
                : []),
              {
                type: "card",
                title: "每月预算",
                icon: "coins",
                collapsed: true,
                children: [
                  {
                    type: "form",
                    submit: "定下",
                    action: { name: "plan" },
                    fields: [{ name: "amount", label: "一个月打算花多少（元）", kind: "number", value: plan ? String(plan / 100) : undefined, hint: "空着就是不定" }],
                  },
                ],
              },
            ],
          },
        ],
      },
      add,
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  const money = (text: string) => {
    const cents = Math.round(Number(text) * 100);
    if (!(cents > 0 && cents <= 100_000_000)) throw new InputError("金额要大于 0，最多一百万元");
    return cents;
  };
  if (a.name === "plan") {
    const cents = a.values.amount.trim() ? money(a.values.amount) : null;
    await state.set({ key: "plan", value: cents });
    return cents ? `每月预算 ${yuan(cents)}` : "不定预算了";
  }
  const { iso, unix_ms } = await time.now();
  const put = async (date: string, value: Expense) => {
    const { bytes } = await random.bytes({ length: 4 });
    await state.set({ key: `expense/${date}/${unix_ms}-${bytes.join("")}`, value });
  };
  const old = a.name === "add" ? null : ((await state.get({ key: a.data })).value as Expense | null);
  if (a.name !== "add" && !old) throw new InputError("这一笔已经删掉了");
  if (old && a.name === "remove") {
    await state.set({ key: a.data, value: null });
    return `删掉了 ${old.kind} ${yuan(old.cents)}`;
  }
  if (old && a.name === "again") {
    await put(iso.slice(0, 10), old);
    return `又记下一笔 ${old.kind} ${yuan(old.cents)}`;
  }
  const { amount, kind, note, date } = a.values;
  const cents = money(amount);
  if (!names.includes(kind)) throw new InputError("请选一个类别");
  if (note.length > 200) throw new InputError("备注太长了，最多 200 个字");
  const value = { cents, kind, note: note.trim() };
  if (old && a.data.split("/")[1] === date) await state.set({ key: a.data, value });
  else {
    await put(date, value);
    if (old) await state.set({ key: a.data, value: null });
  }
  return `${old ? "改成了" : "记下了"} ${kind} ${yuan(cents)}`;
}
