type Info = Awaited<ReturnType<typeof sys.info>>;
type Disk = { id: number; total: number; free: number };
/** 看到的一次 */
type Seen = { at: string; ms: number; info: Info };
/** 每天最后一次看到的剩余，旧的在前：日期、系统盘（没有就是个人文件夹的）还剩多少 */
type Past = { day: string; free: number }[];

const GB = 1e9;
/** 不改时，剩不到百分之几提醒 */
const USUAL = 10;
const KEPT_DAYS = 60;

const size = (n: number) => (n >= 1000 * GB ? `${(n / 1000 / GB).toFixed(1)} TB` : n >= 100 * GB ? `${Math.round(n / GB)} GB` : `${(n / GB).toFixed(1)} GB`);
const memory = (n: number) => `${(n / 1024 ** 3).toFixed(1)} GB`;
const left = (d: Disk) => (d.total > 0 ? d.free / d.total : 1);
const percent = (x: number) => (x > 0 && x < 0.01 ? "不到 1%" : `${Math.floor(x * 100)}%`);

/** 有哪几个磁盘，同一个只说一次。 */
function disks(info: Info): { name: string; disk: Disk }[] {
  const all: { name: string; disk: Disk }[] = [];
  for (const [name, disk] of [["系统盘", info.system], ["个人文件夹", info.home], ["选的磁盘", info.folders[0]]] as const) {
    if (disk && disk.total > 0 && !all.some((x) => x.disk.id === disk.id)) all.push({ name: name === "系统盘" && disk.id === info.home?.id ? "磁盘" : name, disk });
  }
  return all;
}

const saved = async <T>(key: string) => (await state.get({ key })).value as T | null;
const limit = async () => await saved<number>("percent") ?? USUAL;

async function look(folder: string | undefined): Promise<string> {
  const info = await sys.info(folder ? { folders: [folder] } : {});
  const { iso, unix_ms } = await time.now();
  const day = iso.slice(0, 10);
  await state.set({ key: "seen", value: { at: iso.slice(0, 16).replace("T", " "), ms: unix_ms, info } });
  const all = disks(info);
  if (all.length > 0) {
    const past = (await saved<Past>("past") ?? []).filter((x) => x.day !== day);
    await state.set({ key: "past", value: [...past, { day, free: all[0].disk.free }].slice(-KEPT_DAYS) });
  }
  const most = await limit();
  const low = all.filter((x) => left(x.disk) * 100 < most);
  // 同一个磁盘一天最多说一次
  const told = await saved<Record<string, string>>("told") ?? {};
  const now = low.filter((x) => told[x.name] !== day);
  if (now.length > 0) {
    await notify({ title: "磁盘快满了", body: now.map((x) => `${x.name}只剩 ${size(x.disk.free)}（${percent(left(x.disk))}）`).join("；") });
    await state.set({ key: "told", value: { ...told, ...Object.fromEntries(now.map((x) => [x.name, day])) } });
  }
  if (low.length > 0) return low.map((x) => `${x.name}只剩 ${size(x.disk.free)}`).join("；");
  return all.length > 0 ? all.map((x) => `${x.name}还剩 ${size(x.disk.free)}`).join("；") : "看过了";
}

export default async function main(_: Message, context: Context) {
  return await look(context.settings.folder);
}

export async function act(a: UiAction, context: Context): Promise<string> {
  if (a.name !== "percent") return await look(context.settings.folder);
  const n = Number(a.values.percent);
  if (!Number.isInteger(n) || n < 0 || n > 90) throw new InputError("填 0 到 90 的整数");
  await state.set({ key: "percent", value: n });
  // 改了就重新算今天说过没有
  await state.set({ key: "told", value: {} });
  return n === 0 ? "不提醒了" : `磁盘剩不到 ${n}% 时提醒`;
}

function near(at: string, today: string) {
  const n = Math.round((Date.parse(at.slice(0, 10)) - Date.parse(today)) / 86_400_000);
  return `${["昨天", "今天"][n + 1] ?? `${Number(at.slice(5, 7))} 月 ${Number(at.slice(8, 10))} 日`} ${at.slice(11)}`;
}

function running(seconds: number) {
  const [days, hours] = [Math.floor(seconds / 86400), Math.floor(seconds / 3600)];
  return days > 0 ? `${days} 天` : hours > 0 ? `${hours} 小时` : `${Math.floor(seconds / 60)} 分钟`;
}

export async function view(context: Context): Promise<View> {
  const seen = await saved<Seen>("seen");
  const again: View = { type: "button", label: seen ? "再看一次" : "看一看", icon: "repeat", style: seen ? undefined : "primary", action: { name: "look" } };
  if (!seen) {
    return { type: "column", children: [
      { type: "text", style: "title", text: "还没有看过" },
      { type: "text", text: "看一看磁盘、内存、负载和电量。以后每半小时看一次，磁盘快满时提醒你。" },
      again,
    ] };
  }
  const { info } = seen;
  const today = (await time.now()).iso.slice(0, 10);
  const most = await limit();
  const past = await saved<Past>("past") ?? [];
  const all = disks(info);
  const low = all.filter((x) => left(x.disk) * 100 < most);
  const away = !!context.settings.folder && info.folders.length > 0 && !info.folders[0];
  const [mem, load, cpus, battery] = [info.memory, info.load, info.cpus, info.battery];
  const tight = mem && mem.total > 0 && mem.available / mem.total < 0.08;
  // 一时忙不算，看 15 分钟的
  const busy = load && cpus && load.fifteen > cpus;
  const flat = battery && !battery.charging && battery.percent < 20;
  const wrong = [...low.map((x) => `${x.name}快满了`), tight && "内存不够用", busy && "一直很忙", flat && "快没电了"].filter(Boolean);
  const stats: View[] = all.map(({ name, disk }) => {
    const full = left(disk) * 100 < most;
    return {
      type: "stat", label: name, icon: "box", value: `剩 ${size(disk.free)}`, note: `共 ${size(disk.total)}，剩 ${percent(left(disk))}`,
      progress: Math.min(1, Math.max(0, 1 - left(disk))), tag: full ? { text: "快满了", tone: "bad" } : { text: "够用", tone: "good" },
    };
  });
  if (away) stats.push({ type: "stat", label: "选的磁盘", icon: "box", value: "没有接上", note: context.settings.folder, tag: { text: "看不到", tone: "warn" } });
  if (mem && mem.total > 0) {
    stats.push({
      type: "stat", label: "内存", icon: "blocks", value: `能用 ${memory(mem.available)}`, note: `共 ${memory(mem.total)}`,
      progress: Math.min(1, Math.max(0, 1 - mem.available / mem.total)), tag: tight ? { text: "不够用", tone: "bad" } : { text: "正常", tone: "good" },
    });
  }
  if (load && cpus) {
    const of = load.five / cpus;
    stats.push({
      type: "stat", label: "忙不忙", icon: "chart", value: of > 1 ? "忙不过来" : of > 0.6 ? "有点忙" : "不忙", note: `负载 ${load.five.toFixed(1)}，${cpus} 个核`,
      progress: Math.min(1, of), tag: busy ? { text: "一直很忙", tone: "bad" } : null,
    });
  }
  if (battery) {
    stats.push({
      type: "stat", label: "电量", icon: "bulb", value: `${battery.percent}%`, note: battery.charging ? "接着电源" : "在用电池",
      progress: battery.percent / 100, tag: flat ? { text: "快没电了", tone: "bad" } : null,
    });
  }
  return {
    type: "column",
    glance: low.length > 0
      ? { label: `${low[0].name}快满了`, value: `剩 ${size(low[0].disk.free)}` }
      : all.length > 0 ? { label: all[0].name === "磁盘" ? "磁盘还剩" : `${all[0].name}剩`, value: size(all[0].disk.free) } : undefined,
    children: [
      {
        type: "stat", style: "main", label: "这台机器", value: wrong.length > 0 ? wrong.slice(0, 2).join("，") : "一切正常",
        note: `${near(seen.at, today)} 看的${info.uptime_s ? `，开机 ${running(info.uptime_s)}了` : ""}`,
      },
      { type: "grid", children: stats },
      { type: "row", children: [again, {
        type: "popup", label: most > 0 ? `剩不到 ${most}% 时提醒` : "磁盘快满时不提醒", icon: "bell", children: [
          { type: "form", submit: "存好", action: { name: "percent" }, fields: [{
            name: "percent", label: "磁盘剩不到百分之几时提醒", kind: "number", value: String(most), min: 0, max: 90, required: true, hint: "同一个磁盘一天最多提醒一次；填 0 就不提醒",
          }] },
        ],
      }] },
      ...(past.length > 1 ? [{
        type: "chart" as const, kind: "line" as const, title: `${all[0]?.name ?? "磁盘"}每天还剩多少（GB）`,
        points: past.slice(-30).map((x) => ({ label: `${Number(x.day.slice(5, 7))}/${Number(x.day.slice(8))}`, value: Math.round(x.free / GB) })),
      }] : []),
    ],
  };
}
