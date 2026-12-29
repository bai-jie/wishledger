type Snapshot = {
  url: string;
  from: string;
  to: string;
  text: string;
};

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

type Change = { at: string; text: string };

export default async function main(_message: Message, context: Context) {
  return await check(context);
}

async function check(context: Context) {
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
    const change = firstChange(old.text, text);
    await notify({ title: "网页有更新", body: `${url}\n${change}` });
    const changes = ((await state.get({ key: "changes" })).value ?? []) as Change[];
    const at = (await time.now()).iso.slice(0, 16).replace("T", " ");
    await state.set({ key: "changes", value: [{ at, text: change }, ...changes].slice(0, 10) });
  }
  await state.set({ key: "snapshot", value: { url, from, to, text } });
  return comparable ? "有更新，已通知" : "记下了当前内容，以后和它比较";
}

/** 当地时间“2026-01-15 21:00”，离今天近的说昨天、今天。 */
function near(at: string, today: string) {
  const n = Math.round((Date.parse(at.slice(0, 10)) - Date.parse(today)) / 86_400_000);
  return `${["昨天", "今天", "明天"][n + 1] ?? `${Number(at.slice(5, 7))} 月 ${Number(at.slice(8, 10))} 日`} ${at.slice(11)}`;
}

export async function view(context: Context): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const { runs = [], next_run, settings } = context;
  const changes = ((await state.get({ key: "changes" })).value ?? []) as Change[];
  const last = runs[0];
  return {
    type: "column",
    glance: last ? { label: "上次有更新", value: changes[0] ? near(changes[0].at, today) : "还没有过" } : undefined,
    children: [
      { type: "stat", style: "main", label: "上次有更新", value: changes[0] ? near(changes[0].at, today) : "还没有过", note: settings.url },
      {
        type: "text",
        style: "hint",
        text: [
          last ? `${near(last.at, today)} 看过：${last.failed ? "没有做成" : last.says}` : "还没有看过",
          next_run && `下次 ${near(next_run, today)}`,
        ].filter(Boolean).join("。"),
      },
      { type: "button", label: "现在看一次", icon: "globe", style: "primary", action: { name: "run" } },
      {
        type: "list",
        title: "有过的更新",
        empty: "有更新时会通知你，也记在这里",
        items: changes.map((c, i) => ({ key: `${c.at}/${i}`, title: c.text, subtitle: near(c.at, today) })),
      },
    ],
  };
}

export const act = (_: UiAction, context: Context): Promise<string> => check(context);
