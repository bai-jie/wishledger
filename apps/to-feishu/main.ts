type Send = AppCapabilities["message.send@1"];

/** 飞书一次最多收 20 KB，一个字最多占 4 字节。 */
const MOST = 4000;

async function send({ title, text, once }: Send["request"], context: Context): Promise<Send["reply"]> {
  // <at …> 在飞书里是提醒人，换成全角的就只是文字
  const all = (title ? `${title}\n${text}` : text).replace(/<(?=\/?at\b)/gi, "＜");
  const length = [...all].length;
  if (length > MOST) throw new Error(`太长了，没有发：发到飞书一条最多 ${MOST} 字，这一条有 ${length} 字`);
  const r = await net.send({
    secret: context.settings.webhook,
    method: "POST",
    json: { msg_type: "text", content: { text: all } },
    once,
    // 没有收下也回 200
    accepted_if: { code: 0 },
  });
  if (r.result === "preview") return { result: r.result };
  if (r.status === 408 || r.status >= 500) throw new Error(`飞书出错了（${r.status}），不知道发出去没有：先到群里看看`);
  const code = r.status < 200 || r.status > 299 ? r.status : codeOf(r.body);
  if (code !== 0) throw new Error(`没有发：${PROBLEMS[code] ?? `飞书不收这一条（${code}）`}`);
  return { result: r.result };
}

/** 正文清理掉了、看不懂的，照状态码算收下了。 */
function codeOf(body: string): number {
  try {
    return Number(JSON.parse(body).code ?? 0);
  } catch {
    return 0;
  }
}

const PROBLEMS: Record<number, string> = {
  429: "发得太快，飞书让等一会儿",
  11232: "飞书正忙，过一会儿再试",
  19001: "飞书说没有这个机器人，可能被删了。新建一个，把地址填到设置里",
  19021: "这个机器人开了“签名校验”，这里做不到。在飞书里关掉它，改用别的安全设置",
  19022: "这个机器人只收指定 IP 发来的。在飞书里去掉 IP 白名单，或加上你的 IP",
  19024: "这个机器人只收带关键词的，这一条里没有。在飞书里改关键词，或去掉它",
};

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
        note: last ? day(last.at) : "先发一条，群里看得到，再给别的应用用",
      },
      { type: "button", label: "发一条测试消息", icon: "chat", style: "primary", action: { name: "test" } },
      {
        type: "text",
        style: "hint",
        text: "别的应用要发消息时，由它发到你填的那个群。默认每次都先给你看全文，你同意了才发。想换一个群，在设置里换地址。",
      },
    ],
  };
}

export async function act(_: UiAction, context: Context): Promise<string> {
  await send({ text: "测试消息：看得到这一条，就是设置好了" }, context);
  return "发出去了，到群里看看";
}
