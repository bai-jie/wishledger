/** 一次最多总结几份；每份最多交给模型多少字 */
const MAX_FILES = 10;
const MAX_TEXT = 30_000;

/** 总结一份，返回给用户看的一段话。读不了的说明原因 */
async function digest(path: string): Promise<{ says: string; ok: boolean }> {
  let data: string;
  try {
    ({ data } = await fs.read_raw({ path }, { reason: "总结新的 Word 文件" }));
  } catch (e) {
    // 太大，或刚才还在、现在被移走了：说明原因，接着做下一份
    if (e instanceof RequestError && ["limit_exceeded", "not_found"].includes(e.code)) return { says: `读不了：${e.message}`, ok: false };
    throw e;
  }
  const word = await request("docx.text@1", { file: data });
  if (word.problem !== null) return { says: word.problem, ok: false };
  const text = [word.text, word.notes].filter((s) => s !== "").join("\n\n");
  if (text === "") return { says: ["里面没有文字", ...word.skipped].join("；"), ok: false };

  // 固定的要求写在 instructions，文件里的文字只放进 content
  const answer = await llm.ask({
    use: "summarize",
    instructions: "这是一份 Word 文件里的文字。用中文总结成最多三句话，有金额、日期和期限的要写出来。",
    content: text.slice(0, MAX_TEXT),
  });
  const notes = [...word.skipped];
  if (text.length > MAX_TEXT) notes.push(`${text.length - MAX_TEXT} 个字（太长，只总结了前面的）`);
  return { says: answer.text.slice(0, 600) + (notes.length > 0 ? `\n没有读的：${notes.join("、")}` : ""), ok: true };
}

export default async function main(message: Message) {
  if (message.kind !== "event" || message.type !== "fs.added") return "没有新文件";
  // “~$”开头的是 Word 打开文件时的临时文件
  const { files } = message.payload as FsAddedPayload;
  const word = files.filter((f) => /\.docx$/i.test(f.name) && !f.name.startsWith("~$"));
  if (word.length === 0) return "没有新的 Word 文件";

  let done = 0;
  for (const f of word.slice(0, MAX_FILES)) {
    const { says, ok } = await digest(f.path);
    await notify({ title: f.name.slice(0, 100), body: says });
    if (ok) done++;
  }
  const rest = word.length - MAX_FILES;
  return `总结了 ${done} 份 Word 文件` + (rest > 0 ? `；还有 ${rest} 份没有读，一次最多 ${MAX_FILES} 份` : "");
}
