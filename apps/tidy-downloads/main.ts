/** 文件夹名 → 移进去的扩展名 */
const CATEGORIES: Record<string, string[]> = {
  "图片": ["jpg", "jpeg", "png", "gif", "webp", "heic", "bmp", "tiff", "svg"],
  "安装包": ["dmg", "pkg", "exe", "msi", "deb", "rpm", "appimage", "apk"],
};
/** 下载中的临时文件 */
const PARTIAL = [".crdownload", ".part", ".partial", ".download", ".tmp"];
/** 刚改过的文件可能还在写，留给下次 */
const SETTLE_MS = 60_000;

function categoryOf(name: string): string | undefined {
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return undefined;
  const ext = name.slice(dot + 1).toLowerCase();
  return Object.keys(CATEGORIES).find((c) => CATEGORIES[c].includes(ext));
}

export default async function main(message: Message, context: Context) {
  // 因新文件运行的，列出来的都已经写完了
  const event = message.kind === "event" && message.type === "fs.added";
  const written = event ? (message.payload as FsAddedPayload).files.map((f) => f.name) : [];
  return await tidy(context.settings.folder, written, message.kind === "event" && message.type === "manual");
}

/** `written`：知道已经写完的文件，刚改过也可以动。`asked`：用户自己点的，可以过一会儿再点。 */
async function tidy(folder: string, written: string[], asked: boolean) {
  const { entries } = await fs.list({ dir: folder });
  const { unix_ms: now } = await time.now();
  const names = new Set(entries.map((e) => e.name));
  const complete = new Set(written);

  // 目标文件夹里已有的文件，避免同名冲突
  const taken = new Map<string, Set<string>>();
  for (const e of entries) {
    if (e.type === "directory" && e.name in CATEGORIES) {
      const inside = await fs.list({ dir: `${folder}/${e.name}` });
      taken.set(e.name, new Set(inside.entries.map((x) => x.name)));
    }
  }

  let moved = 0;
  let conflicts = 0;
  /** 刚下载好的、正在下载的 */
  const fresh = new Set<string>();
  for (const e of entries) {
    // 隐藏文件应用碰不到，一般也不会列出来
    if (e.type !== "file" || e.name.startsWith(".")) continue;
    const partial = PARTIAL.find((p) => e.name.endsWith(p));
    const name = partial ? e.name.slice(0, -partial.length) : e.name;
    const category = categoryOf(name);
    if (!category) continue;
    if (!complete.has(name) && now - e.modified_ms < SETTLE_MS) {
      fresh.add(name);
      continue;
    }
    // Firefox 会先建好最终文件名，内容写在旁边的 .part 里
    if (partial || PARTIAL.some((p) => names.has(name + p))) continue;
    if (taken.get(category)?.has(name)) {
      conflicts++;
      continue;
    }
    await fs.move(
      { from: `${folder}/${e.name}`, to: `${folder}/${category}/${e.name}` },
      { reason: `这是${category}` },
    );
    moved++;
  }

  if (moved > 0) {
    await notify({ title: "整理下载文件夹", body: `移动了 ${moved} 个文件` });
  }
  const says: string[] = [];
  if (moved > 0) says.push(`移动了 ${moved} 个文件`);
  if (fresh.size > 0) says.push(`${fresh.size} 个文件刚下载，${asked ? "过 1 分钟再整理" : "留到下次整理"}`);
  if (conflicts > 0) says.push(`${conflicts} 个因为已有同名文件没有动`);
  return says.length > 0 ? says.join("；") : "没有要整理的文件";
}

/** 当地时间“2026-01-15 21:00”，离今天近的说昨天、今天。 */
function near(at: string, today: string) {
  const n = Math.round((Date.parse(at.slice(0, 10)) - Date.parse(today)) / 86_400_000);
  return `${["昨天", "今天", "明天"][n + 1] ?? `${Number(at.slice(5, 7))} 月 ${Number(at.slice(8, 10))} 日`} ${at.slice(11)}`;
}

/** 以前的运行，连着几次结果一样的只留最近的。 */
const past = (runs: PastRun[], today: string): ListItem[] => runs
  .filter((r, i) => i === 0 || r.says !== runs[i - 1].says || r.failed !== runs[i - 1].failed)
  .map((r, i) => ({
    key: `${r.at}/${i}`, title: r.failed ? "没有做成" : r.says || "做完了", subtitle: near(r.at, today),
    tags: r.failed ? [{ text: "失败", tone: "bad" }] : [],
  }));

export async function view(context: Context): Promise<View> {
  const today = (await time.now()).iso.slice(0, 10);
  const { runs = [], next_run, settings } = context;
  const last = runs[0];
  return {
    type: "column",
    glance: last && !last.failed ? { label: "上次整理", value: last.says } : undefined,
    children: [
      last
        ? { type: "stat", style: "main", label: "上次整理", value: near(last.at, today), note: last.failed ? "没有做成" : last.says }
        : { type: "text", style: "title", text: "还没有整理过" },
      { type: "text", style: "hint", text: `图片移到“图片”，安装包移到“安装包”。${next_run ? `下次 ${near(next_run, today)}` : ""}${settings.auto === "on" ? "，有新文件时也会整理" : ""}` },
      { type: "button", label: "现在整理", icon: "folder", style: "primary", action: { name: "run" } },
      ...(runs.length > 0 ? [{ type: "list" as const, title: "最近几次", empty: "", items: past(runs, today) }] : []),
    ],
  };
}

export const act = (_: UiAction, context: Context): Promise<string> => tidy(context.settings.folder, [], true);
