const MAX_TEXT = 20000;
/** 这样开头的结果不是总结 */
const NOTHING = ["内容没有变"];

/** 网页里看得到的文字，空白合并成一个空格。 */
function visibleText(html: string): string {
  return html
    .replace(/<!--[\s\S]*?-->/g, " ")
    .replace(/<(script|style|noscript|template)\b[\s\S]*?<\/\1\s*>/gi, " ")
    .replace(/<[^>]*>/g, " ")
    .replace(/&nbsp;/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export default async function main(_message: Message, context: Context) {
  return await digest(context);
}

async function digest(context: Context) {
  const { url, focus = "" } = context.settings;
  const page = await net.get({ url });
  if (page.status < 200 || page.status > 299) {
    throw new Error(`网站返回了状态码 ${page.status}`);
  }
  const text = visibleText(page.body).slice(0, MAX_TEXT);
  if (!text) throw new Error("页面里没有文字，可能要登录或靠脚本显示内容");

  // 内容没变就不再问模型，也不重复通知
  const input = { url, focus, text };
  const old = (await state.get({ key: "last" })).value;
  if (JSON.stringify(old) === JSON.stringify(input)) return "内容没有变，没有再总结";

  // 固定的要求写在 instructions，网页内容只放进 content
  const answer = await llm.ask({
    use: "summarize",
    instructions: `用中文把网页内容总结成最多三句话。${focus ? `读者最关心：${focus}。` : ""}`,
    content: text,
    schema: {
      type: "object",
      properties: { sentences: { type: "array", items: { type: "string" }, minItems: 1, maxItems: 3 } },
      required: ["sentences"],
    },
  });
  const { sentences } = answer.json as { sentences: string[] };
  await notify({ title: "网页总结", body: sentences.join("\n") });
  await state.set({ key: "last", value: input });
  // 返回的话留在记录里，界面上的“上次总结”就是它
  return sentences.join("\n");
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
        : { type: "text", style: "title", text: "还没有总结过" },
      ...(now && now !== last ? [{ type: "text" as const, style: "hint" as const, text: `${near(now.at, today)}：${now.failed ? "没有做成，原因在它的动态里" : now.says}` }] : []),
      ...(next_run ? [{ type: "text" as const, style: "hint" as const, text: `下次 ${near(next_run, today)}` }] : []),
      { type: "button", label: "现在总结", icon: "news", style: "primary", action: { name: "run" } },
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

export const act = (_: UiAction, context: Context): Promise<string> => digest(context);
