// 每次在文件末尾加一行。画界面时不能读文件，所以最近的另存一份给自己看。
const RECENT = 100;

type Line = { at: number; day: string; time: string; text: string };

const recent = async () => ((await state.get({ key: "recent" })).value ?? []) as Line[];

export async function view(context: Context): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const lines = await recent();
  const days = [...new Set(lines.map((l) => l.day))];
  const says = (day: string) => {
    const ago = Math.round((Date.parse(today) - Date.parse(day)) / 86_400_000);
    return ago === 0 ? "今天" : ago === 1 ? "昨天" : `${Number(day.slice(5, 7))} 月 ${Number(day.slice(8))} 日`;
  };
  return {
    type: "column",
    glance: lines.length > 0 ? { label: "刚记的", value: lines[0].text } : undefined,
    children: [
      {
        type: "form",
        submit: "记下",
        action: { name: "add" },
        fields: [{ name: "text", label: "想到什么，写一句", kind: "text", required: true }],
      },
      ...days.map((day): View => ({
        type: "list",
        title: says(day),
        empty: "",
        items: lines.filter((l) => l.day === day).map((l) => ({
          key: String(l.at),
          title: l.text,
          subtitle: l.time,
          detail: [
            // 长的在列表里显示不全
            ...(l.text.length > 40 ? [{ type: "text" as const, style: "article" as const, text: l.text }] : []),
            { type: "text", style: "hint", text: "从这里拿掉后，文件里的那一行还在。" },
            { type: "button", label: "从这里拿掉", action: { name: "hide", data: l.at } },
          ],
        })),
      })),
      ...(lines.length === 0 ? [{ type: "list" as const, items: [], empty: "还没有记过。写一句试试，用别的编辑器也能打开看" }] : []),
      { type: "text", style: "hint", text: `都记在 ${context.settings.folder} 里，一个月一个文件${lines.length === RECENT ? `；这里只放最近 ${RECENT} 句` : ""}` },
    ],
  };
}

export async function act(a: UiAction, context: Context): Promise<string> {
  if (a.name === "hide") {
    await state.set({ key: "recent", value: (await recent()).filter((l) => l.at !== a.data) });
    return "拿掉了，文件里的还在";
  }
  const text = a.values.text.trim().replace(/\s+/g, " ");
  if (!text) throw new InputError("写点什么");
  if (text.length > 500) throw new InputError("太长了，最多 500 个字");
  const { iso, unix_ms: at } = await time.now();
  const [day, clock] = [iso.slice(0, 10), iso.slice(11, 16)];
  const path = `${context.settings.folder}/随手记-${iso.slice(0, 7)}.md`;
  const { created } = await fs.append({ path, content: `- ${day} ${clock} ${text}\n` }, { reason: "记下你写的这一句" });
  await state.set({ key: "recent", value: [{ at, day, time: clock, text }, ...(await recent())].slice(0, RECENT) });
  return created ? `新建了 ${path}，记下了` : "记下了";
}
