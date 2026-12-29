/** 一次最多总结几份；每份最多交给模型多少字 */
const MAX_FILES = 10;
const MAX_TEXT = 30_000;
/** 自己点的，总结最近几天放进来的 */
const DAYS = 7;
/** 这样开头的结果不是总结 */
const NOTHING = ["没有新"];

/** 总结一份，返回给用户看的一段话。读不了的说明原因 */
async function digest(path: string): Promise<string> {
  let data: string;
  try {
    ({ data } = await fs.read_raw({ path }, { reason: "总结新的 Word 文件" }));
  } catch (e) {
    // 太大，或刚才还在、现在被移走了：说明原因，接着做下一份
    if (e instanceof RequestError && ["limit_exceeded", "not_found"].includes(e.code)) return `读不了：${e.message}`;
    throw e;
  }
  const word = await request("docx.text@1", { file: data });
  if (word.problem !== null) return word.problem;
  const text = [word.text, word.notes].filter((s) => s !== "").join("\n\n");
  if (text === "") return ["里面没有文字", ...word.skipped].join("；");

  // 固定的要求写在 instructions，文件里的文字只放进 content
  const answer = await llm.ask({
    use: "summarize",
    instructions: "这是一份 Word 文件里的文字。用中文总结成最多三句话，有金额、日期和期限的要写出来。",
    content: text.slice(0, MAX_TEXT),
  });
  const notes = [...word.skipped];
  if (text.length > MAX_TEXT) notes.push(`${text.length - MAX_TEXT} 个字（太长，只总结了前面的）`);
  return answer.text.slice(0, 600) + (notes.length > 0 ? `\n没有读的：${notes.join("、")}` : "");
}

export default async function main(message: Message) {
  if (message.kind !== "event" || message.type !== "fs.added") return "没有新文件";
  // “~$”开头的是 Word 打开文件时的临时文件
  const { files } = message.payload as FsAddedPayload;
  return await all(files.filter((f) => isWord(f.name)));
}

const isWord = (name: string) => /\.docx$/i.test(name) && !name.startsWith("~$");

async function all(word: { name: string; path: string }[]) {
  if (word.length === 0) return "没有新的 Word 文件";
  const said: string[] = [];
  for (const f of word.slice(0, MAX_FILES)) {
    const says = await digest(f.path);
    await notify({ title: f.name.slice(0, 100), body: says });
    said.push(`${f.name}\n${says}`);
  }
  const rest = word.length - MAX_FILES;
  // 返回的话留在记录里，界面上的“上次总结”就是它
  return said.join("\n\n") + (rest > 0 ? `\n\n还有 ${rest} 份没有读，一次最多 ${MAX_FILES} 份` : "");
}

/** 当地时间“2026-01-15 21:00”，离今天近的说昨天、今天。 */
function near(at: string, today: string) {
  const n = Math.round((Date.parse(at.slice(0, 10)) - Date.parse(today)) / 86_400_000);
  return `${["昨天", "今天", "明天"][n + 1] ?? `${Number(at.slice(5, 7))} 月 ${Number(at.slice(8, 10))} 日`} ${at.slice(11)}`;
}

export async function view(context: Context): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const { runs = [], next_run } = context;
  // 没有新东西的不占地方
  const all: PastRun[] = runs.filter((r) => !r.failed && r.says && !NOTHING.some((s) => r.says.startsWith(s)));
  const [last, ...older] = all;
  const now = runs[0];
  return {
    type: "column",
    glance: last ? { label: "上次总结", value: near(last.at, today) } : undefined,
    children: [
      last
        ? { type: "card", title: near(last.at, today), icon: "news", children: [{ type: "text", style: "article", text: last.says }] }
        : { type: "text", style: "title", text: "还没有总结过。文件夹里有新的 Word 文件时会总结" },
      ...(now && now !== last ? [{ type: "text" as const, style: "hint" as const, text: `${near(now.at, today)}：${now.failed ? "没有做成，原因在它的动态里" : now.says}` }] : []),
      ...(next_run ? [{ type: "text" as const, style: "hint" as const, text: `下次 ${near(next_run, today)}` }] : []),
      { type: "button", label: "总结最近一周的", icon: "news", style: "primary", action: { name: "run" } },
      ...(older.length > 0
        ? [{
            type: "list" as const,
            title: "以前的",
            empty: "",
            items: older.map((r, i) => ({ key: `${r.at}/${i}`, title: near(r.at, today), subtitle: r.says.slice(0, 60), detail: [{ type: "text" as const, style: "article" as const, text: r.says }] })),
          }]
        : []),
    ],
  };
}

export async function act(_: UiAction, context: Context): Promise<string> {
  const { folder } = context.settings;
  const { unix_ms: now } = await time.now();
  const { entries } = await fs.list({ dir: folder });
  const word = entries.filter((e) => e.type === "file" && isWord(e.name) && now - e.modified_ms < DAYS * 86_400_000);
  if (word.length === 0) return `没有新的 Word 文件：最近 ${DAYS} 天都没有`;
  word.sort((a, b) => b.modified_ms - a.modified_ms);
  return await all(word.map((e) => ({ name: e.name, path: `${folder}/${e.name}` })));
}
