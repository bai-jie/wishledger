// 一件事一个键：todo/加入的时间-随机数，列出来就是先后顺序。
type Todo = { title: string; done: boolean };

async function all() {
  const items: { key: string; value: Todo }[] = [];
  let after: string | undefined;
  do {
    const r = await state.list({ prefix: "todo/", limit: 1000, after });
    items.push(...r.items.map((i) => ({ key: i.key, value: i.value as Todo })));
    after = r.next ?? undefined;
  } while (after);
  return items;
}

export async function view(): Promise<View> {
  const items = await all();
  const list = (done: boolean, empty: string): View => ({
    type: "list",
    empty,
    items: items.filter((i) => i.value.done === done).slice(0, 500).map((i) => ({
      key: i.key,
      children: [
        { type: "checkbox", style: "task", label: i.value.title, checked: i.value.done, action: { name: "check", data: i.key } },
      ],
      detail: [
        { type: "text", text: i.value.title },
        { type: "button", label: "删除", style: "danger", action: { name: "remove", data: i.key } },
      ],
    })),
  });
  const finished = items.filter((i) => i.value.done).length;
  const left = items.filter((i) => !i.value.done);
  return {
    type: "column",
    glance: {
      label: "还有",
      value: `${left.length} 件`,
      todos: left.slice(0, 3).map((i) => ({ text: i.value.title })),
    },
    children: [
      {
        type: "form",
        submit: "加上",
        action: { name: "add" },
        fields: [{ name: "title", label: "要做什么", kind: "text", required: true }],
      },
      { type: "text", style: "title", text: `还有 ${left.length} 件` },
      list(false, "没有要做的事"),
      ...(finished > 0
        ? [{
            type: "card" as const,
            title: `做完的 ${finished} 件`,
            collapsed: left.length > 5,
            children: [
              list(true, ""),
              { type: "button" as const, label: "清掉做完的", action: { name: "clear" } },
            ],
          }]
        : []),
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  if (a.name === "add") {
    const title = a.values.title.trim();
    if (!title) throw new InputError("写点什么再加");
    if (title.length > 200) throw new InputError("太长了，最多 200 个字");
    const { unix_ms } = await time.now();
    const { bytes } = await random.bytes({ length: 4 });
    await state.set({ key: `todo/${unix_ms}-${bytes.join("")}`, value: { title, done: false } });
    return `加上了：${title}`;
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
  const done = a.values.checked === "true";
  await state.set({ key: a.data, value: { ...old, done } });
  return done ? `做完了：${old.title}` : `放回去了：${old.title}`;
}
