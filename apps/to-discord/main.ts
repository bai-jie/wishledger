type Send = AppCapabilities["message.send@1"];

/** Discord 一条消息最多这么多字。 */
const MOST = 2000;

async function send({ title, text, once }: Send["request"], context: Context): Promise<Send["reply"]> {
  const content = title ? `${title}\n${text}` : text;
  const length = [...content].length;
  if (length > MOST) throw new Error(`太长了，没有发：Discord 一条最多 ${MOST} 字，这一条有 ${length} 字`);
  const r = await net.send({
    secret: context.settings.webhook,
    method: "POST",
    // parse 是空的：内容里写了 @ 也不会提醒谁
    json: { content, allowed_mentions: { parse: [] } },
    once,
  });
  if (r.result !== "preview" && (r.status < 200 || r.status > 299)) throw new Error(problem(r.status));
  return { result: r.result };
}

function problem(status: number): string {
  if (status === 401 || status === 404) return "没有发：Discord 说没有这个 webhook，可能被删了。新建一个，把网址填到设置里";
  if (status === 429) return "没有发：发得太快，Discord 让等一会儿";
  if (status === 408 || status >= 500) return `Discord 出错了（${status}），不知道发出去没有：先到频道里看看`;
  return `没有发：Discord 不收这一条（${status}）`;
}

export default async function main(message: Message, context: Context): Promise<Send["reply"] | undefined> {
  if (message.kind !== "request") return undefined;
  return await send(message.args as Send["request"], context);
}

/** “2026-01-15 09:30”写成“1 月 15 日 09:30”。 */
const day = (at: string) => `${Number(at.slice(5, 7))} 月 ${Number(at.slice(8, 10))} 日 ${at.slice(11)}`;

export async function view(context: Context): Promise<View> {
  const last = context.runs?.[0];
  return {
    type: "column",
    children: [
      {
        type: "stat",
        style: "main",
        label: "上次测试",
        value: !last ? "还没有试过" : last.failed ? "没有发成" : "发出去了",
        note: last ? day(last.at) : "先发一条，频道里看得到，再给别的应用用",
      },
      { type: "button", label: "发一条测试消息", icon: "chat", style: "primary", action: { name: "test" } },
      {
        type: "text",
        style: "hint",
        text: "别的应用要发消息时，由它发到你填的那个频道。默认每次都先给你看全文，你同意了才发。想换一个频道，在设置里换网址。",
      },
    ],
  };
}

export async function act(_: UiAction, context: Context): Promise<string> {
  await send({ text: "测试消息：看得到这一条，就是设置好了" }, context);
  return "发出去了，到频道里看看";
}
