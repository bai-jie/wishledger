// 一句一个键：say/哪次对话/编号。聊得再久，一个键也不会变大；问的时候只带最近的。
const SHOWN = 100;
const ASKED = 40;
const ASKED_CHARS = 30_000;

type Say = ChatMessage;
type Talk = { title: string; day: string };

/** 现在这次对话；还没有说过话时没有。 */
const current = async () => (await state.get({ key: "now" })).value as string | null;

/** 一次对话最近的几句，旧的在前。 */
async function recent(talk: string | null, limit: number): Promise<{ says: Say[]; more: boolean }> {
  if (!talk) return { says: [], more: false };
  const { items, next } = await state.list({ prefix: `say/${talk}/`, descending: true, limit });
  return { says: items.map((i) => i.value as Say).reverse(), more: !!next };
}

export async function view(): Promise<View> {
  const now = await current();
  const { says, more } = await recent(now, SHOWN);
  const { items } = await state.list({ prefix: "talk/", descending: true, limit: 100 });
  const others = items.filter((i) => i.key !== `talk/${now}`);
  const top: View[] = [];
  if (says.length > 0) top.push({ type: "button", label: "新对话", icon: "chat", action: { name: "new" } });
  if (others.length > 0) {
    top.push({
      type: "popup",
      label: "以前的",
      children: [{
        type: "list",
        empty: "",
        items: others.map((i) => {
          const { title, day } = i.value as Talk;
          const talk = i.key.slice("talk/".length);
          return {
            key: talk,
            title,
            subtitle: `${Number(day.slice(5, 7))} 月 ${Number(day.slice(8))} 日`,
            action: { name: "open", data: talk },
            children: [{ type: "button", label: "删除", style: "danger", action: { name: "remove", data: talk } }],
          };
        }),
      }],
    });
  }
  return {
    type: "column",
    children: [
      ...(top.length > 0 ? [{ type: "row" as const, children: top }] : []),
      ...(more ? [{ type: "text" as const, style: "hint" as const, text: `这次聊得很长，这里只显示最近 ${SHOWN} 句；它回答时看最近 ${ASKED} 句` }] : []),
      { type: "chat", messages: says, action: { name: "say" }, empty: "想聊什么都行，比如“周末去哪玩”" },
    ],
  };
}

export async function act(a: UiAction, context: Context): Promise<string> {
  if (a.name === "new") {
    await state.set({ key: "now", value: null });
    return "开始新的对话，原来的在“以前的”里";
  }
  if (a.name === "open") {
    await state.set({ key: "now", value: a.data });
    return "接着聊";
  }
  if (a.name === "remove") {
    for (;;) {
      const { items } = await state.list({ prefix: `say/${a.data}/`, limit: 200 });
      if (items.length === 0) break;
      for (const { key } of items) await state.set({ key, value: null });
    }
    await state.set({ key: `talk/${a.data}`, value: null });
    return "删掉了这次对话";
  }

  const { unix_ms: at, iso } = await time.now();
  let talk = await current();
  // 先存下用户说的，没有回答成也还在；没有 text 是“再试一次”，照存着的再问
  const text = a.values.text?.trim();
  if (text) {
    if (!talk) {
      talk = String(at);
      await state.set({ key: `talk/${talk}`, value: { title: text.replace(/\s+/g, " ").slice(0, 30), day: iso.slice(0, 10) } });
      await state.set({ key: "now", value: talk });
    }
    await state.set({ key: `say/${talk}/${at}`, value: { role: "user", text } });
  }
  const { says } = await recent(talk, ASKED);
  if (says.at(-1)?.role !== "user") throw new InputError("先说点什么");
  // 从最近的往前带，太长就不带更早的；这一句总要带
  const messages: Say[] = [];
  let chars = 0;
  for (const s of says.reverse()) {
    chars += s.text.length;
    if (messages.length > 0 && chars > ASKED_CHARS) break;
    messages.unshift(s);
  }
  const manner = context.settings.manner;
  const r = await llm.ask({
    use: "chat",
    instructions: `陪用户聊天，用用户的语言回答，不确定的就说不确定。今天是 ${iso.slice(0, 10)}。${manner ? `用户希望你这样答：${manner}` : ""}`,
    messages,
  });
  await state.set({ key: `say/${talk}/${(await time.now()).unix_ms}-a`, value: { role: "model", text: r.text } });
  return r.stopped ? "停下了，已经写出的留着" : "答好了";
}
