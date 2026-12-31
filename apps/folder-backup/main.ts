/** 一次运行最多复制几个、多大，看几个文件夹；没做完的马上接着做下一次 */
const MOST_FILES = 1000;
const MOST_BYTES = 40 * 1024 ** 3;
const MOST_FOLDERS = 3000;
/** 再大的系统不复制 */
const TOO_BIG = 10 * 1024 ** 3;
/** 这么多个放不下，就不再试了 */
const MOST_FULL = 20;
/** 没有备份的只列这么多 */
const SHOWN = 30;
const DAY = 86_400_000;
/** 这么久没有备份成，提醒一次；接着没有，每隔这么久再提醒 */
const LONG_AGO = 7 * DAY;
const MORE = "folder-backup.more";

type Entry = Awaited<ReturnType<typeof fs.list>>["entries"][number];
type Missed = { path: string; why: string };
/** 存着的上一次。`done`：全部看完、放得下；`at`：当地时间 */
type Last = {
  at: string; ms: number; copied: number; bytes: number; replaced: number; same: number;
  missed: Missed[]; missed_total: number; hidden: number;
  state: "done" | "more" | "away" | "problem"; says: string;
};

const plain = (e: Entry) => e.name.normalize("NFC");
const size = (n: number) => {
  const units = ["字节", "KB", "MB", "GB", "TB"];
  let i = 0;
  for (; n >= 1024 && i < units.length - 1; i++) n /= 1024;
  return `${i === 0 ? n : n.toFixed(1)} ${units[i]}`;
};
/** 同一个地方的两种写法写成一种，才看得出一个在不在另一个里面。 */
const tidy = (path: string) => path.replace(/^\/(home|Users)\/[^/]+(?=\/|$)/, "~").replace(/\/+$/, "") || "/";
const inside = (a: string, b: string) => `${a}/`.startsWith(b === "/" ? "/" : `${b}/`);
const nameOf = (folder: string) => {
  const name = tidy(folder).split("/").pop();
  return !name || name === "~" ? "个人文件夹" : name;
};

/** 改过没有。U 盘的文件系统时间只准到 2 秒，换夏令时后会差整一小时。 */
function same(from: Entry, copy: Entry) {
  const newer = from.modified_ms - copy.modified_ms;
  return from.size === copy.size && (newer <= 2000 || Math.abs(newer - 3_600_000) <= 2000);
}

async function list(dir: string) {
  try {
    return await fs.list({ dir });
  } catch (e) {
    if (e instanceof RequestError && e.code === "not_found") return undefined;
    throw e;
  }
}

async function backup(context: Context): Promise<string> {
  const { from, to } = context.settings;
  const { iso, unix_ms } = await time.now();
  const at = iso.slice(0, 16).replace("T", " ");
  const last: Last = {
    at, ms: unix_ms, copied: 0, bytes: 0, replaced: 0, same: 0, missed: [], missed_total: 0, hidden: 0, state: "done", says: "",
  };
  const [source, target] = [tidy(from), tidy(to)];
  if (inside(source, target) || inside(target, source)) {
    last.says = "没有备份：两个文件夹一个在另一个里面，到设置里换一个地方";
    last.state = "problem";
  } else if (!(await list(from))) {
    last.says = "没有备份：找不到要备份的文件夹";
    last.state = "problem";
  } else if (!(await list(to))) {
    away(last);
  } else {
    await copyAll(from, `${to.replace(/\/+$/, "")}/${nameOf(from)}`, `${iso.slice(0, 10)} ${iso.slice(11, 16).replace(":", "-")}`, last);
  }
  const good = last.state === "done" || last.state === "more";
  await state.set({ key: "last", value: last });
  if (good) await state.set({ key: "ok", value: unix_ms });
  else await remind(last.says, unix_ms);
  if (last.state === "more") await event.emit({ type: MORE, payload: null });
  return last.says;
}

function away(last: Last) {
  last.state = "away";
  last.says = `${last.copied > 0 ? `复制了 ${last.copied} 个之后停下了` : "没有备份"}：放备份的地方没有接上，接上后再备份`;
}

/** 平时没接上不出声；很久没有备份成才提醒。 */
async function remind(why: string, now: number) {
  const since = async (key: string) => (await state.get({ key })).value as number | null;
  const ok = await since("ok") ?? await since("first");
  if (ok === null) await state.set({ key: "first", value: now });
  else if (now - ok >= LONG_AGO && now - (await since("told") ?? 0) >= LONG_AGO) {
    await notify({ title: "很久没有备份了", body: `${Math.floor((now - ok) / DAY)} 天没有备份成。${why}` });
    await state.set({ key: "told", value: now });
  }
}

async function copyAll(from: string, to: string, stamp: string, last: Last) {
  const old = `${to}（以前的版本）/${stamp}`;
  const miss = (path: string, why: string) => {
    last.missed_total++;
    if (last.missed.length < SHOWN) last.missed.push({ path, why });
  };
  let folders = 0;
  let full = 0;
  /** 一个文件夹：在原来的哪里，备份里有没有它 */
  const todo: { path: string; there: boolean }[] = [{ path: "", there: true }];
  for (let next = todo.pop(); next; next = todo.pop()) {
    if (++folders > MOST_FOLDERS) {
      miss(next.path, `文件夹太多，一次最多看 ${MOST_FOLDERS} 个，剩下的没有看`);
      last.state = "problem";
      break;
    }
    const { path, there } = next;
    const now = await list(from + path);
    // 刚刚删掉了
    if (!now) continue;
    last.hidden += now.hidden + now.skipped;
    const copies = new Map((there ? (await list(to + path))?.entries ?? [] : []).map((e) => [plain(e), e]));
    for (const e of now.entries) {
      const rel = `${path}/${e.name}`;
      const copy = copies.get(plain(e));
      if (e.type === "directory") {
        if (copy && copy.type !== "directory") miss(rel, "备份里同名的不是文件夹");
        else todo.push({ path: rel, there: !!copy });
        continue;
      }
      if (e.type !== "file") {
        miss(rel, e.type === "symlink" ? "是符号链接，不备份" : "不是普通文件");
        continue;
      }
      if (copy && copy.type !== "file") {
        miss(rel, "备份里同名的不是文件");
        continue;
      }
      if (copy && same(e, copy)) {
        last.same++;
        continue;
      }
      if (e.size > TOO_BIG) {
        miss(rel, `有 ${size(e.size)}，超过一个文件最多 ${size(TOO_BIG)}`);
        continue;
      }
      if (last.copied >= MOST_FILES || last.bytes + e.size > MOST_BYTES) {
        last.state = "more";
        last.says = `先复制了 ${last.copied} 个，${size(last.bytes)}；还有的接着复制`;
        return;
      }
      // 以前的样子先移到一边，名字不变
      const aside = copy && { from: to + path + "/" + copy.name, to: `${old}${path}/${copy.name}` };
      try {
        if (aside) await fs.move(aside, { reason: "改过了，留着以前的样子" });
        await fs.copy({ from: from + rel, to: aside?.from ?? to + rel });
        last.copied++;
        last.bytes += e.size;
        if (aside) last.replaced++;
      } catch (error) {
        if (!(error instanceof RequestError)) throw error;
        // 没有复制成的，以前的放回去
        if (aside) await fs.move({ from: aside.to, to: aside.from }).catch(() => {});
        if (error.code === "not_found") {
          const still = (await list(from + path))?.entries.some((x) => x.name === e.name);
          if (!still) continue;
          away(last);
          return;
        }
        miss(rel, error.message);
        if (error.message.startsWith("放不下") && ++full >= MOST_FULL) {
          last.state = "problem";
          last.says = `复制了 ${last.copied} 个，剩下的放不下了：放备份的磁盘快满了`;
          return;
        }
      }
    }
  }
  const did = last.copied > 0
    ? `复制了 ${last.copied} 个，${size(last.bytes)}${last.replaced > 0 ? `，其中 ${last.replaced} 个改过` : ""}`
    : last.same > 0 ? "没有新的，也没有改过的" : "里面没有能备份的文件";
  if (full > 0) last.state = "problem";
  last.says = did + (last.missed_total > 0 ? `；${last.missed_total} 个没有备份` : "");
}

export default async function main(_: Message, context: Context) {
  return await backup(context);
}

export const act = (_: UiAction, context: Context): Promise<string> => backup(context);

/** 当地时间“2026-01-15 21:00”，离今天近的说昨天、今天。 */
function near(at: string, today: string) {
  const n = Math.round((Date.parse(at.slice(0, 10)) - Date.parse(today)) / DAY);
  return `${["昨天", "今天", "明天"][n + 1] ?? `${Number(at.slice(5, 7))} 月 ${Number(at.slice(8, 10))} 日`} ${at.slice(11)}`;
}

/** 以前的运行，连着几次结果一样的只留最近的。 */
const past = (runs: PastRun[], today: string): ListItem[] => runs
  .filter((r, i) => i === 0 || r.says !== runs[i - 1].says || r.failed !== runs[i - 1].failed)
  .map((r, i) => ({
    key: `${r.at}/${i}`, title: r.failed ? "没有做成" : r.says || "做完了", subtitle: near(r.at, today),
    tags: r.failed ? [{ text: "失败", tone: "bad" }] : [],
  }));

const TAGS: Record<Last["state"], Tag> = {
  done: { text: "备份好了", tone: "good" }, more: { text: "还在接着做" },
  away: { text: "没有接上", tone: "warn" }, problem: { text: "没有做完", tone: "bad" },
};

export async function view(context: Context): Promise<View> {
  const { runs = [], next_run, settings } = context;
  const { iso, unix_ms } = await time.now();
  const today = iso.slice(0, 10);
  const last = (await state.get({ key: "last" })).value as Last | null;
  const ok = (await state.get({ key: "ok" })).value as number | null;
  const failed = runs[0]?.failed === true;
  const ago = ok === null ? "还没有" : unix_ms - ok < DAY ? "今天" : `${Math.floor((unix_ms - ok) / DAY)} 天前`;
  const name = nameOf(settings.from);
  return {
    type: "column",
    glance: last ? { label: "上次备份", value: ago } : undefined,
    children: [
      last
        ? {
          type: "stat", style: "main", label: "上次", value: near(last.at, today), note: last.says,
          tag: failed ? { text: "没有做成", tone: "bad" } : last.state === "done" && last.missed_total > 0 ? { text: "有的没备份", tone: "warn" } : TAGS[last.state],
        }
        : { type: "text", style: "title", text: "还没有备份过" },
      ...(last && ok !== null && last.state !== "done" && last.state !== "more" ? [{ type: "text" as const, text: `上一次备份成是${ago}` }] : []),
      { type: "button", label: "现在备份", icon: "box", style: "primary", action: { name: "run" } },
      { type: "text", style: "hint", text: `${settings.from} 里的文件复制到 ${settings.to}/${name}。不会删任何东西：改过的，以前的样子移到旁边的“${name}（以前的版本）”，按日期分开；你删掉的，备份里还在。${last && last.hidden > 0 ? `有 ${last.hidden} 个隐藏的、像密钥的或名称特殊的，应用看不到，没有备份。` : ""}${next_run ? `下次 ${near(next_run, today)}` : ""}` },
      ...(last && last.missed.length > 0 ? [{
        type: "card" as const, title: `没有备份的，${last.missed_total} 个`, collapsed: last.state === "done",
        children: [{
          type: "list" as const, empty: "",
          items: last.missed.map((m, i) => ({ key: String(i), title: m.path.slice(m.path.lastIndexOf("/") + 1) || "/", subtitle: `${m.why}${m.path.lastIndexOf("/") > 0 ? `。在 ${m.path.slice(1, m.path.lastIndexOf("/"))}` : ""}` })),
        }],
      }] : []),
      ...(runs.length > 0 ? [{ type: "list" as const, title: "最近几次", empty: "", items: past(runs, today) }] : []),
    ],
  };
}
