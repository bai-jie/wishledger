const MAX_TEXT = 20000;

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
  return `总结成 ${sentences.length} 句，已通知`;
}
