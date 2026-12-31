// 只管打开、关掉和显示。能连到哪里由那台设备上的单子说了算，这里改不了。
type PortDevice = Awaited<ReturnType<typeof port.list>>["devices"][number];
type PortItem = PortDevice["ports"][number];

const size = (n: number) => (n < 1000 ? `${n} 字节` : n < 1e6 ? `${(n / 1e3).toFixed(1)} KB` : n < 1e9 ? `${(n / 1e6).toFixed(1)} MB` : `${(n / 1e9).toFixed(1)} GB`);

function one(p: PortItem): View[] {
  const what = `${p.here ? "" : "它局域网里的另一台，"}端口 ${p.number}`;
  const toggle: View = { type: "checkbox", style: "switch", label: p.name, checked: !!p.opened, action: { name: p.opened ? "close" : "open", data: { port: p.port, name: p.name } } };
  const o = p.opened;
  if (!o) return [toggle, { type: "text", style: "hint", text: what }];
  const busy = o.connections > 0 ? `现在有 ${o.connections} 条连接` : "现在没有连接";
  return [
    toggle,
    { type: "text", style: "copy", text: o.address },
    { type: "text", text: "把要连的程序的地址和端口填成它。" },
    ...(o.trouble ? [{ type: "text" as const, style: "strong" as const, text: `上一次出的问题：${o.trouble}` }] : []),
    { type: "text", style: "hint", text: `${what}。${busy}，发了 ${size(o.sent)}，收了 ${size(o.received)}` },
  ];
}

function device(d: PortDevice): View {
  const where = !d.connected ? `现在连不上：${d.trouble ?? "不在线"}` : d.relayed == null ? "在线" : d.relayed ? "在线，经中转，会慢一些" : "在线，直接连着";
  const none = d.connected
    ? d.trouble ?? `它还没有给这台设备用的端口。到“${d.name}”上打开 wishledger，在“我的设备 → 端口转发”里加一条，勾上这台设备。`
    : "它开着机、连着网，打开着 wishledger 时才连得上。";
  return {
    type: "card",
    title: d.name,
    children: [
      { type: "text", style: "hint", text: where },
      ...(d.ports.length > 0 ? d.ports.flatMap(one) : [{ type: "text" as const, text: none }]),
    ],
  };
}

export async function view(): Promise<View> {
  const [{ devices, shared }, { unix_ms: now }] = [await port.list({}), await time.now()];
  const open = devices.flatMap((d) => d.ports).filter((p) => p.opened);
  // 有东西的在前
  const sorted = [...devices].sort((a, b) => Number(b.ports.length > 0) - Number(a.ports.length > 0));
  return {
    type: "column",
    glance: open.length > 0 ? { label: "打开着", value: open.length === 1 ? open[0].name : `${open.length} 个端口` } : undefined,
    // 连接和流量一直在变
    redraw_at: now + (open.length > 0 ? 10_000 : 30_000),
    children: [
      ...(devices.length > 0
        ? [{ type: "grid" as const, children: sorted.map(device) }]
        : [
            { type: "text" as const, style: "title" as const, text: "还没有别的设备" },
            { type: "text" as const, text: "先在“我的设备”里和家里的电脑配对，再在那台电脑上写明这台设备能连到哪里。" },
          ]),
      {
        type: "card",
        title: "第一次怎么用",
        collapsed: devices.some((d) => d.ports.length > 0),
        children: [
          { type: "text", text: "1. 在家里的电脑上打开要用的服务，记下它的端口，如网页服务的 8080。\n2. 在那台电脑的 wishledger 里，“我的设备 → 端口转发”，加一条，勾上这台设备。\n3. 回到这里打开它，把要连的程序的地址和端口填成显示的那个。" },
          { type: "text", style: "hint", text: "不用在路由器上开端口。那台电脑上随时能收回，正在用的也马上断开。8 小时没有用就自己关掉。" },
        ],
      },
      ...(shared && open.length > 0 ? [{ type: "text" as const, style: "hint" as const, text: "打开着的时候，这台设备上别的程序也能连到这个地址；那台电脑该有的密码照样要输。" }] : []),
    ],
  };
}

export async function act(a: UiAction): Promise<string> {
  const { port: which, name } = a.data as { port: string; name: string };
  if (a.name === "close") {
    await port.close({ port: which });
    return `关掉了：${name}`;
  }
  const { address } = await port.open({ port: which });
  return `打开了，${name}的地址是 ${address}`;
}
