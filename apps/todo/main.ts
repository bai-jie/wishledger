// 一件事一个键：todo/加入的时间-随机数，列出来就是先后顺序。due 是哪天要做，at 是什么时候做完的。
type Todo = { title: string; done: boolean; due?: string; at?: number };
type Item = { key: string; value: Todo };
const DAY = 86_400_000;

/** 日期往后 n 天；只算日期，不涉及时区。 */
const later = (date: string, n: number) => new Date(Date.parse(`${date}T00:00:00Z`) + n * DAY).toISOString().slice(0, 10);
const weekday = (date: string) => (new Date(`${date}T00:00:00Z`).getUTCDay() + 6) % 7;

async function all() {
  const items: Item[] = [];
  let after: string | undefined;
  do {
    const r = await state.list({ prefix: "todo/", limit: 1000, after });
    items.push(...r.items.map((i) => ({ key: i.key, value: i.value as Todo })));
    after = r.next ?? undefined;
  } while (after);
  return items;
}

/** “明天 交电费”：开头是日子、后面空一格的，算那天要做。 */
function split(text: string, today: string): { title: string; due?: string } {
  const [, word, title] = /^(今天|明天|后天|下?周[一二三四五六日天])\s+(.+)$/.exec(text) ?? [];
  if (!word || !title) return { title: text };
  const near = ["今天", "明天", "后天"].indexOf(word);
  if (near >= 0) return { title, due: later(today, near) };
  const day = Math.min("一二三四五六日天".indexOf(word.slice(-1)), 6), now = weekday(today);
  return { title, due: later(today, word.startsWith("下") ? 7 - now + day : (day - now + 7) % 7) };
}

/** 那天怎么说。 */
function says(date: string, today: string) {
  const near = ["昨天", "今天", "明天", "后天"][Math.round((Date.parse(date) - Date.parse(today)) / DAY) + 1];
  return near ?? `${Number(date.slice(5, 7))} 月 ${Number(date.slice(8))} 日 周${"一二三四五六日"[weekday(date)]}`;
}

export async function view(): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const items = await all();
  const left = items.filter((i) => !i.value.done);
  const finished = items.filter((i) => i.value.done).sort((a, b) => (b.value.at ?? 0) - (a.value.at ?? 0));
  const due = (i: Item) => i.value.due ?? "";
  const dated = left.filter(due).sort((a, b) => due(a).localeCompare(due(b)));
  const late = dated.filter((i) => due(i) < today);
  const now = dated.filter((i) => due(i) === today);
  const groups: [string, Item[], boolean][] = [
    ["过期的", late, true],
    ["今天", now, false],
    ["接下来", dated.filter((i) => due(i) > today), true],
    [dated.length > 0 ? "没定日子" : "", left.filter((i) => !i.value.due), false],
  ];
  const row = (i: Item, date: boolean): ListItem => ({
    key: i.key,
    title: i.value.title,
    tags: date ? [{ text: says(due(i), today), tone: due(i) < today ? "bad" : undefined }] : [],
    children: [{ type: "checkbox", style: "task", label: i.value.title, checked: i.value.done, action: { name: "check", data: i.key } }],
    detail: i.value.done
      ? []
      : [
          {
            type: "form",
            submit: "保存",
            action: { name: "edit", data: i.key },
            fields: [
              { name: "title", label: "要做什么", kind: "text", value: i.value.title, required: true },
              { name: "due", label: "哪天做", kind: "date", value: i.value.due },
            ],
          },
        ],
    quick: [
      ...(i.value.done || i.value.due === later(today, 1) ? [] : [{ label: "明天再做", icon: "sun" as const, action: { name: "tomorrow", data: i.key } }]),
      { label: "删除", style: "danger", action: { name: "remove", data: i.key } },
    ],
  });
  const first = [...late, ...now, ...left.filter((i) => !late.includes(i) && !now.includes(i))];
  // 整个界面有上限，太多时只放前面的
  let room = 400;
  return {
    type: "column",
    glance: {
      label: late.length + now.length > 0 ? "今天要做" : "还有",
      value: `${late.length + now.length || left.length} 件`,
      todos: first.slice(0, 3).map((i) => ({ text: i.value.title })),
    },
    children: [
      {
        type: "form",
        submit: "加上",
        action: { name: "add" },
        fields: [
          { name: "title", label: "要做什么，如：明天 交电费", kind: "text", required: true },
          { name: "due", label: "哪天做", kind: "date" },
        ],
      },
      ...(left.length > 0 ? [{ type: "text" as const, style: "title" as const, text: `还有 ${left.length} 件` }] : []),
      ...(left.length > 0
        ? []
        : [{ type: "list" as const, items: [], empty: finished.length > 0 ? "没有要做的事，都做完了" : "没有要做的事。在上面写一件，前面加上“明天”“周五”就会排到那天" }]),
      {
        type: "column",
        search: true,
        children: [
          ...groups.flatMap(([title, those, date]): View[] => {
            const shown = those.slice(0, room);
            room -= shown.length;
            return shown.length > 0 ? [{ type: "list", title: title || undefined, empty: "", items: shown.map((i) => row(i, date)) }] : [];
          }),
          ...(finished.length > 0
            ? [{
                type: "card" as const,
                title: `做完的 ${finished.length} 件`,
                collapsed: left.length > 0,
                children: [
                  { type: "list" as const, empty: "", items: finished.slice(0, 100).map((i) => row(i, false)) },
                  { type: "button" as const, label: "清掉做完的", action: { name: "clear" } },
                ],
              }]
            : []),
        ],
      },
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  const { iso, unix_ms } = await time.now();
  const today = iso.slice(0, 10);
  const named = (text: string) => {
    const title = text.trim();
    if (!title) throw new InputError("写点什么再加");
    if (title.length > 200) throw new InputError("太长了，最多 200 个字");
    return title;
  };
  if (a.name === "add") {
    const said = split(named(a.values.title), today);
    const { title, due } = { title: said.title, due: a.values.due || said.due };
    const { bytes } = await random.bytes({ length: 4 });
    await state.set({ key: `todo/${unix_ms}-${bytes.join("")}`, value: { title, done: false, ...(due ? { due } : {}) } });
    return `加上了：${title}${due ? `，${says(due, today)}做` : ""}`;
  }
  if (a.name === "clear") {
    // 一次最多清 200 件，再多就再点一次
    const done = (await all()).filter((i) => i.value.done).slice(0, 200);
    for (const i of done) await state.set({ key: i.key, value: null });
    return `清掉了 ${done.length} 件`;
  }
  const old = (await state.get({ key: a.data })).value as Todo | null;
  if (!old) throw new InputError("这件事已经删掉了");
  if (a.name === "remove") {
    await state.set({ key: a.data, value: null });
    return `删掉了：${old.title}`;
  }
  if (a.name === "edit") {
    const title = named(a.values.title);
    await state.set({ key: a.data, value: { title, done: old.done, ...(a.values.due ? { due: a.values.due } : {}) } });
    return `改好了：${title}`;
  }
  if (a.name === "tomorrow") {
    await state.set({ key: a.data, value: { ...old, due: later(today, 1) } });
    return `挪到明天：${old.title}`;
  }
  const done = a.values.checked === "true";
  await state.set({ key: a.data, value: { title: old.title, done, ...(old.due ? { due: old.due } : {}), ...(done ? { at: unix_ms } : {}) } });
  return done ? `做完了：${old.title}` : `放回去了：${old.title}`;
}
