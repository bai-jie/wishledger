// 每次在文件末尾加一行。画界面时不能读文件，所以最近几条另存一份给自己看。
const RECENT = 10;

type Line = { at: number; text: string };

const recent = async () => ((await state.get({ key: "recent" })).value ?? []) as Line[];

export async function view(context: Context): Promise<View> {
  const lines = await recent();
  return {
    type: "column",
    children: [
      {
        type: "form",
        submit: "记下",
        action: { name: "add" },
        fields: [{ name: "text", label: "写一句", kind: "text", required: true }],
      },
      { type: "text", style: "hint", text: `记在 ${context.settings.folder} 里，一个月一个文件` },
      {
        type: "list",
        empty: "还没有记过",
        items: lines.map((l) => ({ key: String(l.at), children: [{ type: "text", text: l.text }] })),
      },
    ],
  };
}

export async function act(a: UiAction, context: Context): Promise<string> {
  const text = a.values.text.trim().replace(/\s+/g, " ");
  if (!text) throw new InputError("写点什么");
  const { iso, unix_ms: at } = await time.now();
  const line = `${iso.slice(0, 10)} ${iso.slice(11, 16)} ${text}`;
  const path = `${context.settings.folder}/随手记-${iso.slice(0, 7)}.md`;
  const { created } = await fs.append({ path, content: `- ${line}\n` }, { reason: "记下你写的这一句" });
  await state.set({ key: "recent", value: [{ at, text: line }, ...(await recent())].slice(0, RECENT) });
  return created ? `新建了 ${path}，记下了` : "记下了";
}
