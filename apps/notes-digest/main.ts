const DAY = 86_400_000;
const MAX_FOLDERS = 200;
const MAX_NOTES = 30;
/** 每篇、总共最多交给模型多少字 */
const MAX_NOTE = 8000;
const MAX_TEXT = 60_000;

export default async function main(_message: Message, context: Context) {
  const { folder } = context.settings;
  const days = Number(context.settings.days);
  if (!(days > 0)) throw new Error("“总结最近几天改过的”要填大于 0 的数字");
  const { unix_ms: now } = await time.now();

  // 隐藏文件应用碰不到，一般也不会列出来
  const notes: { path: string; modified: number }[] = [];
  const folders = [folder];
  for (let i = 0; i < folders.length && i < MAX_FOLDERS; i++) {
    const { entries } = await fs.list({ dir: folders[i] });
    for (const e of entries) {
      if (e.name.startsWith(".")) continue;
      const path = `${folders[i]}/${e.name}`;
      if (e.type === "directory") folders.push(path);
      const isNote = e.type === "file" && /\.(md|txt)$/i.test(e.name);
      if (isNote && now - e.modified_ms < days * DAY) notes.push({ path, modified: e.modified_ms });
    }
  }
  if (notes.length === 0) return `最近 ${days} 天没有改过的笔记`;
  notes.sort((a, b) => b.modified - a.modified);
  const recent = notes.slice(0, MAX_NOTES);

  // 笔记没变就不再读，也不再问模型
  const old = (await state.get({ key: "last" })).value;
  if (JSON.stringify(old) === JSON.stringify(recent)) return "笔记没有变，没有再总结";

  let text = "";
  let used = 0;
  let unreadable = 0;
  for (const n of recent) {
    try {
      const { content } = await fs.read({ path: n.path }, { reason: "总结最近改过的笔记" });
      const part = `# ${n.path.slice(folder.length + 1)}\n${content.slice(0, MAX_NOTE)}\n\n`;
      if (text.length + part.length > MAX_TEXT) break;
      text += part;
      used++;
    } catch (e) {
      // 不是文本、认不准编码，或太大：跳过这一篇
      if (!(e instanceof RequestError && ["unsupported", "limit_exceeded"].includes(e.code))) throw e;
      unreadable++;
    }
  }
  if (used === 0) throw new Error(`${unreadable} 篇笔记都读不了：要是 1 MB 以内的文本，认不准编码的先另存为 UTF-8`);

  // 固定的要求写在 instructions，笔记只放进 content
  const answer = await llm.ask({
    use: "summarize",
    instructions: "这是我最近改过的笔记，每篇以文件名开头。用中文总结成最多五句话：做了什么、定了什么、还有什么没做完。",
    content: text,
  });
  await notify({ title: "笔记总结", body: answer.text.slice(0, 2000) });
  await state.set({ key: "last", value: recent });
  const rest = notes.length - used - unreadable;
  return `总结了 ${used} 篇笔记，已通知`
    + (unreadable > 0 ? `；${unreadable} 篇读不了` : "")
    + (rest > 0 ? `；还有 ${rest} 篇较早的没有读` : "");
}
