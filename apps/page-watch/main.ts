interface Snapshot {
  url: string;
  from: string;
  to: string;
  text: string;
}

const ENTITIES: Record<string, string> = {
  amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " ",
};

/** 网页里看得到的文字，空白合并成一个空格。 */
function visibleText(html: string): string {
  return html
    .replace(/<!--[\s\S]*?-->/g, " ")
    .replace(/<(script|style|noscript|template)\b[\s\S]*?<\/\1\s*>/gi, " ")
    .replace(/<[^>]*>/g, " ")
    .replace(/&(#x?[0-9a-f]+|[a-z]+);/gi, (all: string, name: string) => {
      if (name[0] !== "#") return ENTITIES[name.toLowerCase()] ?? all;
      const hex = name[1] === "x" || name[1] === "X";
      const code = parseInt(name.slice(hex ? 2 : 1), hex ? 16 : 10);
      return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : all;
    })
    .replace(/\s+/g, " ")
    .trim();
}

/** 取出关心的部分。找不到就报错，不能当作“没更新”。 */
function pick(text: string, from: string, to: string): string {
  let start = 0;
  if (from) {
    start = text.indexOf(from);
    if (start < 0) throw new Error(`页面里找不到“${from}”，可能改版了`);
  }
  let end = text.length;
  if (to) {
    end = text.indexOf(to, start + from.length);
    if (end < 0) throw new Error(`页面里找不到“${to}”，可能改版了`);
  }
  const part = text.slice(start, end).trim();
  if (!part) throw new Error("页面里没有文字，可能要登录或靠脚本显示内容");
  return part;
}

/** 新内容里第一处不同的附近。 */
function firstChange(before: string, after: string): string {
  let i = 0;
  while (i < after.length && before[i] === after[i]) i++;
  const start = Math.max(0, i - 20);
  return (start > 0 ? "…" : "") + after.slice(start, start + 200);
}

export default async function main(_message: Message, context: Context) {
  const { url, from = "", to = "" } = context.settings;
  const page = await net.get({ url });
  if (page.status < 200 || page.status > 299) {
    throw new Error(`网站返回了状态码 ${page.status}`);
  }
  const clean = (s: string) => s.replace(/\s+/g, " ").trim();
  const text = pick(visibleText(page.body), clean(from), clean(to));

  const old = (await state.get({ key: "snapshot" })).value as Snapshot | null;
  const comparable = old && old.url === url && old.from === from && old.to === to;
  if (comparable && old.text === text) return "没有更新";
  if (comparable) {
    await notify({ title: "网页有更新", body: `${url}\n${firstChange(old.text, text)}` });
  }
  await state.set({ key: "snapshot", value: { url, from, to, text } });
  return comparable ? "有更新，已通知" : "记下了当前内容，以后和它比较";
}
