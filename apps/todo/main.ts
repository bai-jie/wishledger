// 一件事一个键：todo/加入的时间-随机数，列出来就是先后顺序。due 是哪天要做，clock 是那天几点提醒，at 是什么时候做完的。
// 拖着排过的，先后记在 order 里：键的数组。
type Todo = { title: string; done: boolean; due?: string; clock?: string; at?: number };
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

const arranged = async () => ((await state.get({ key: "order" })).value ?? []) as string[];

/** “15:30”“下午3点”“晚上 8 点半”；说不通的不算。 */
function clockOf(text: string): string | undefined {
  const [, part, h, colon, half] = /^(早上|上午|中午|下午|晚上)?\s*(\d{1,2})\s*(?:[:：](\d{2})|点(半|\d{1,2}分?)?)$/.exec(text) ?? [];
  if (!h) return undefined;
  const late = part === "下午" || part === "晚上" || (part === "中午" && Number(h) < 3);
  const hour = Number(h) + (late && Number(h) < 12 ? 12 : 0);
  const minute = half === "半" ? 30 : parseInt(colon ?? half ?? "0");
  return hour < 24 && minute < 60 ? `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}` : undefined;
}

/** “明天 交电费”“周五 15:00 开会”：开头是日子、几点，后面空一格的，算那时要做。 */
function split(text: string, today: string): { title: string; due?: string; clock?: string } {
  const [, before, rest] = /^(.*?(?:\d[:：]\d{2}|点(?:半|\d{1,2}分?)?))\s+(.+)$/.exec(text) ?? [];
  const [, date = "", hour] = /^(今天|明天|后天|下?周[一二三四五六日天])?\s*(.+)$/.exec(before ?? "") ?? [];
  const clock = clockOf(hour ?? "");
  if (clock && rest) return { ...split(`${date || "今天"} ${rest}`, today), clock };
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

/** 什么时候提醒；做完了、没定几点的不提醒。 */
const when = (t: Todo | null) => (t && !t.done && t.due && t.clock ? `${t.due} ${t.clock}` : undefined);

/** 存下改过的，提醒跟着改。返回要补充说的话。`now` 是当地时间，写法和 `when` 一样。 */
async function put(key: string, old: Todo | null, todo: Todo | null, now: string): Promise<string> {
  await state.set({ key, value: todo });
  const [before, at] = [when(old), when(todo)];
  if (at === before && todo?.title === old?.title) return "";
  try {
    if (todo && at && at > now) {
      await remind.set({ id: key, at, title: todo.title.slice(0, 100) });
      return `，${says(todo.due!, now.slice(0, 10))} ${todo.clock} 提醒`;
    }
    if (before && before > now) await remind.cancel({ id: key });
  } catch {
    // 原来定的已经不对了，不能留着
    if (before) await remind.cancel({ id: key }).catch(() => {});
    return at ? "。没有定上提醒，看看它的权限是不是关了" : "";
  }
  return at ? "。那个时刻已经过了，不会提醒" : "";
}

export async function view(): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const items = await all();
  const left = items.filter((i) => !i.value.done);
  // 排过的在前，没排过的照加入的先后
  const order = new Map((await arranged()).map((key, i) => [key, i]));
  const rank = (i: Item) => order.get(i.key) ?? order.size;
  left.sort((a, b) => rank(a) - rank(b));
  const finished = items.filter((i) => i.value.done).sort((a, b) => (b.value.at ?? 0) - (a.value.at ?? 0));
  const due = (i: Item) => i.value.due ?? "";
  // 同一天的仍照排好的先后
  const dated = left.filter(due).sort((a, b) => due(a).localeCompare(due(b)));
  const late = dated.filter((i) => due(i) < today);
  const now = dated.filter((i) => due(i) === today);
  // 按日子排的几组，先后由日子定，不能拖
  const groups: [string, Item[], boolean][] = [
    ["过期的", late, true],
    ["今天", now, false],
    ["接下来", dated.filter((i) => due(i) > today), true],
    [dated.length > 0 ? "没定日子" : "", left.filter((i) => !i.value.due), false],
  ];
  const row = (i: Item, date: boolean): ListItem => ({
    key: i.key,
    title: i.value.title,
    tags: [
      ...(date ? [{ text: says(due(i), today), tone: due(i) < today ? "bad" as const : undefined }] : []),
      ...(i.value.clock && !i.value.done ? [{ text: i.value.clock }] : []),
    ],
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
              { name: "clock", label: "几点提醒", kind: "time", value: i.value.clock, hint: "不填就不提醒" },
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
          { name: "title", label: "要做什么，如：明天 15:00 交电费", kind: "text", required: true },
          { name: "due", label: "哪天做", kind: "date" },
          { name: "clock", label: "几点提醒", kind: "time" },
        ],
      },
      ...(left.length > 0 ? [{ type: "text" as const, style: "title" as const, text: `还有 ${left.length} 件` }] : []),
      ...(left.length > 0
        ? []
        : [{ type: "list" as const, items: [], empty: finished.length > 0 ? "没有要做的事，都做完了" : "没有要做的事。在上面写一件，前面加上“明天”“周五 9:00”就会排到那时" }]),
      {
        type: "column",
        search: true,
        children: [
          ...groups.flatMap(([title, those, date]): View[] => {
            const shown = those.slice(0, room);
            room -= shown.length;
            return shown.length > 0 ? [{ type: "list", title: title || undefined, empty: "", items: shown.map((i) => row(i, date)), reorder: date || shown.length < those.length ? undefined : { name: "move" } }] : [];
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
  const today = iso.slice(0, 10), now = iso.slice(0, 16).replace("T", " ");
  const named = (text: string) => {
    const title = text.trim();
    if (!title) throw new InputError("写点什么再加");
    if (title.length > 200) throw new InputError("太长了，最多 200 个字");
    return title;
  };
  if (a.name === "add") {
    const said = split(named(a.values.title), today);
    const title = said.title, clock = a.values.clock || said.clock;
    const due = a.values.due || said.due || (clock ? today : undefined);
    const { bytes } = await random.bytes({ length: 4 });
    const more = await put(`todo/${unix_ms}-${bytes.join("")}`, null, { title, done: false, ...(due ? { due } : {}), ...(clock ? { clock } : {}) }, now);
    return `加上了：${title}${due && !clock ? `，${says(due, today)}做` : ""}${more}`;
  }
  if (a.name === "clear") {
    // 一次最多清 200 件，再多就再点一次
    const done = (await all()).filter((i) => i.value.done).slice(0, 200);
    for (const i of done) await state.set({ key: i.key, value: null });
    return `清掉了 ${done.length} 件`;
  }
  if (a.name === "move") {
    const now = a.values.order.split("\n");
    // 删掉的不再记着
    const known = new Set((await all()).map((i) => i.key));
    const others = (await arranged()).filter((key) => known.has(key) && !now.includes(key));
    await state.set({ key: "order", value: [...others, ...now.filter((key) => known.has(key))] });
    return "排好了";
  }
  const old = (await state.get({ key: a.data })).value as Todo | null;
  if (!old) throw new InputError("这件事已经删掉了");
  if (a.name === "remove") {
    await put(a.data, old, null, now);
    return `删掉了：${old.title}`;
  }
  if (a.name === "edit") {
    const title = named(a.values.title);
    // 只填了几点的，算今天
    const clock = a.values.clock, due = a.values.due || (clock ? today : "");
    return `改好了：${title}${await put(a.data, old, { title, done: old.done, ...(due ? { due } : {}), ...(clock ? { clock } : {}) }, now)}`;
  }
  if (a.name === "tomorrow") {
    return `挪到明天：${old.title}${await put(a.data, old, { ...old, due: later(today, 1) }, now)}`;
  }
  const done = a.values.checked === "true";
  const { at: _, ...rest } = old;
  const more = await put(a.data, old, { ...rest, done, ...(done ? { at: unix_ms } : {}) }, now);
  return done ? `做完了：${old.title}` : `放回去了：${old.title}${more}`;
}
