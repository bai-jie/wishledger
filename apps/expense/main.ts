// 一笔一个键：expense/日期/记下的时间-随机数。按月取只要按键的开头列，倒着列就是新的在前。
type Expense = { cents: number; kind: string; note: string };
const KINDS = ["吃饭", "交通", "购物", "住房", "娱乐", "其他"];

const yuan = (cents: number) => `¥${(cents / 100).toFixed(2)}`;

/** 一个月的全部，新的在前。 */
async function month(prefix: string) {
  const all: { key: string; date: string; value: Expense }[] = [];
  let after: string | undefined;
  do {
    const r = await state.list({ prefix: `expense/${prefix}`, descending: true, limit: 1000, after });
    all.push(...r.items.map((i) => ({ key: i.key, date: i.key.split("/")[1], value: i.value as Expense })));
    after = r.next ?? undefined;
  } while (after);
  return all;
}

const sum = (all: { value: Expense }[]) => all.reduce((n, e) => n + e.value.cents, 0);

export async function view(): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const now = await month(today.slice(0, 7));
  const kinds = KINDS.map((kind) => ({ label: kind, value: sum(now.filter((e) => e.value.kind === kind)) / 100 }));
  return {
    type: "column",
    children: [
      {
        type: "form",
        submit: "记一笔",
        action: { name: "add" },
        fields: [
          { name: "amount", label: "金额（元）", kind: "number", required: true },
          { name: "kind", label: "类别", kind: "select", options: KINDS, value: KINDS[0], required: true },
          { name: "note", label: "备注", kind: "text" },
          { name: "date", label: "日期", kind: "date", value: today, required: true },
        ],
      },
      { type: "text", style: "title", text: `这个月花了 ${yuan(sum(now))}` },
      ...(now.length > 0
        ? [{ type: "chart" as const, kind: "bar" as const, title: "各类花费（元）", points: kinds.filter((k) => k.value > 0) }]
        : []),
      {
        type: "list",
        empty: "这个月还没有记账",
        items: now.slice(0, 500).map((e) => ({
          key: e.key,
          children: [
            { type: "text", text: `${e.value.kind}${e.value.note ? `：${e.value.note}` : ""}` },
            { type: "text", style: "hint", text: e.date.slice(5) },
            { type: "text", style: "strong", text: yuan(e.value.cents) },
            { type: "button", label: "删除", style: "danger", action: { name: "remove", data: e.key } },
          ],
        })),
      },
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  if (a.name === "remove") {
    const old = (await state.get({ key: a.data })).value as Expense | null;
    if (!old) throw new InputError("这一笔已经删掉了");
    await state.set({ key: a.data, value: null });
    return `删掉了 ${old.kind} ${yuan(old.cents)}`;
  }
  const { amount, kind, note, date } = a.values;
  const cents = Math.round(Number(amount) * 100);
  if (!(cents > 0 && cents <= 100_000_000)) throw new InputError("金额要大于 0，最多一百万元");
  if (!KINDS.includes(kind)) throw new InputError("请选一个类别");
  if (note.length > 200) throw new InputError("备注太长了，最多 200 个字");
  const { unix_ms } = await time.now();
  const { bytes } = await random.bytes({ length: 4 });
  await state.set({ key: `expense/${date}/${unix_ms}-${bytes.join("")}`, value: { cents, kind, note: note.trim() } });
  return `记下了 ${kind} ${yuan(cents)}`;
}
