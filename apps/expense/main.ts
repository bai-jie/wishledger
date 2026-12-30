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
/** 往前能翻到多久以前。 */
const MONTHS = 12;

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

/** 一共记过的里面找，新的在前。存的是分，搜的是数时也按元找一遍。 */
async function find(words: string) {
  const most = 200;
  const cents = words.split(" ").map((w) => (/^\d+(\.\d{1,2})?$/.test(w) ? String(Math.round(Number(w) * 100)) : w)).join(" ");
  const found = new Map<string, Entry>();
  let more = false;
  for (const contains of new Set([words, cents])) {
    const r = await state.list({ prefix: "expense/", descending: true, limit: most, contains });
    for (const i of r.items) found.set(i.key, { key: i.key, date: i.key.split("/")[1], value: i.value as Expense });
    more ||= r.next !== null;
  }
  const all = [...found.values()].sort((a, b) => (a.key < b.key ? 1 : -1));
  return { all: all.slice(0, most), more: more || all.length > most };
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
    { name: "kind", label: "类别", kind: "select", options: names.map((label) => ({ label, ...KINDS[label] })), value: e.kind, required: true },
    { name: "note", label: "备注", kind: "text", value: e.note },
    { name: "date", label: "日期", kind: "date", value: e.date, required: true },
  ],
});

/** 按天分组，一天一个列表。`far`：可能是很久以前的，写上哪一年。 */
function days(all: Entry[], today: string, far = false): View[] {
  const dates = [...new Set(all.map((e) => e.date))];
  return dates.map((date) => {
    const those = all.filter((e) => e.date === date);
    return {
      type: "list",
      title: date === today ? "今天" : `${far && date.slice(0, 4) !== today.slice(0, 4) ? `${date.slice(0, 4)} 年 ` : ""}${Number(date.slice(5, 7))} 月 ${Number(date.slice(8))} 日`,
      note: yuan(sum(those)),
      empty: "",
      items: those.map((e) => ({
        key: e.key,
        ...(KINDS[e.value.kind] ?? KINDS["其他"]),
        title: e.value.note || e.value.kind,
        subtitle: e.value.note ? e.value.kind : undefined,
        value: yuan(e.value.cents),
        category: KINDS[e.value.kind] ? e.value.kind : "其他",
        detail: [
          form("保存", { name: "edit", data: e.key }, { amount: String(e.value.cents / 100), kind: e.value.kind, note: e.value.note, date: e.date }),
        ],
        quick: [
          { label: "今天又花", icon: "repeat", action: { name: "again", data: e.key } },
          { label: "删除", style: "danger", action: { name: "remove", data: e.key } },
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

/** 一天天加起来，有前一个月的就一起比。 */
function pace(all: Entry[], last: Entry[], days: number): View {
  const both = last.length > 0;
  return {
    type: "chart",
    kind: "line",
    title: "一天天加起来（元）",
    series: both ? ["这个月", "前一个月"] : undefined,
    points: Array.from({ length: days }, (_, i) => ({ label: `${i + 1} 日`, value: both ? [until(all, i + 1) / 100, until(last, i + 1) / 100] : until(all, i + 1) / 100 })),
  };
}

export async function view(context: Context): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const day = Number(today.slice(8));
  if (context.search) {
    const { all, more } = await find(context.search);
    return {
      type: "column",
      children: [
        form("记下", { name: "add" }, { kind: names[0], date: today }),
        { type: "column", search_all: true, children: [...days(all, today, true), ...(more ? [{ type: "text" as const, style: "hint" as const, text: `只列了最近的 ${all.length} 笔，多写几个字能找得更准` }] : [])] },
      ],
    };
  }
  let months: { name: string; all: Entry[] }[] = [];
  for (let n = MONTHS - 1; n >= 0; n--) {
    const name = back(today.slice(0, 7), n);
    months.push({ name, all: await month(name) });
  }
  // 从第一个记过账的月开始
  const begin = months.findIndex((m) => m.all.length > 0);
  months = months.slice(begin < 0 ? -1 : begin);
  const now = months[months.length - 1].all;
  const add = form("记下", { name: "add" }, { kind: names[0], date: today });
  if (begin < 0) return { type: "column", children: [add, { type: "list", empty: "这个月还没有记账。先记下刚花的一笔", items: [] }] };
  const total = sum(now);
  const plan = (await state.get({ key: "plan" })).value as number | null;
  const says = (m: Entry[], last: Entry[], current: boolean) => {
    if (last.length === 0) return undefined;
    const less = (current ? until(last, day) : sum(last)) - sum(m);
    return `比${current ? "上月同期" : "前一个月"}${less >= 0 ? "少" : "多"} ${yuan(Math.abs(less))}`;
  };
  // 整个界面有上限，从新的往旧的放，太早的只看合计
  let room = 400;
  const pages = months.map((m, i) => {
    const current = i === months.length - 1;
    const last = months[i - 1]?.all ?? [];
    const spent = sum(m.all);
    const compare = says(m.all, last, current);
    return { ...m, current, last, spent, compare };
  });
  const shown = new Map<string, Entry[]>();
  for (const p of [...pages].reverse()) {
    shown.set(p.name, p.all.slice(0, room));
    room -= Math.min(room, p.all.length);
  }
  const label = (name: string) => `${Number(name.slice(5))} 月`;
  const recent = months.slice(-6);
  return {
    type: "column",
    glance: { label: "这个月", value: yuan(total).replace(/\.\d+$/, ""), mini: { kind: "trend", values: Array.from({ length: day }, (_, i) => until(now, i + 1) / 100) } },
    children: [
      add,
      { type: "column", search_all: true, children: [{
        type: "tabs",
        style: "pages",
        start: label(today.slice(0, 7)),
        tabs: pages.map(({ name, all, current, last, spent, compare }) => ({
          label: label(name),
          children: [
            {
              type: "stat",
              style: "main",
              label: "支出",
              value: yuan(spent),
              note: current && plan ? (spent <= plan ? `预算 ${yuan(plan)}，还能花 ${yuan(plan - spent)}` : `预算 ${yuan(plan)}，超了 ${yuan(spent - plan)}`) : compare,
              progress: current && plan ? Math.min(1, spent / plan) : undefined,
            },
            {
              type: "tabs",
              tabs: [
                {
                  label: "明细",
                  children: [
                    all.length > 0 ? { type: "column", search: true, children: days(shown.get(name) ?? [], today) } : { type: "list", empty: "这个月没有记账", items: [] },
                    ...((shown.get(name) ?? []).length < all.length ? [{ type: "text" as const, style: "hint" as const, text: `这个月有 ${all.length} 笔，太多了，这里没有列全，可以搜` }] : []),
                  ],
                },
                { label: "分类", children: [{ type: "list", empty: "记了账，这里会按类别加起来", items: byKind(all) }] },
                {
                  label: "走势",
                  children: [
                    ...(all.length > 0 ? [pace(all, last, current ? day : 31)] : []),
                    ...(current && plan && compare ? [{ type: "text" as const, style: "hint" as const, text: compare }] : []),
                    ...(current && recent.length > 1
                      ? [{ type: "chart" as const, kind: "bar" as const, title: "每月花了多少（元）", points: recent.map((m) => ({ label: label(m.name), value: sum(m.all) / 100 })) }]
                      : []),
                    ...(current
                      ? [{
                          type: "card" as const,
                          title: "每月预算",
                          icon: "coins" as const,
                          collapsed: true,
                          children: [
                            {
                              type: "form" as const,
                              submit: "定下",
                              action: { name: "plan" },
                              fields: [{ name: "amount", label: "一个月打算花多少（元）", kind: "number" as const, value: plan ? String(plan / 100) : undefined, hint: "空着就是不定" }],
                            },
                          ],
                        }]
                      : []),
                  ],
                },
              ],
            },
          ],
        })),
      }] },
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
