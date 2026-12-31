/** 一次最多看几个文件夹、算几个文件多大；没看完的从小一些的接着找 */
const MOST_FOLDERS = 1500;
const MOST_SUMS = 2500;
const MOST_BYTES = 80 * 1024 ** 3;
/** 一次最多列几组、一组几个、一次移走几个 */
const MOST_GROUPS = 150;
const MOST_IN_GROUP = 50;
const MOST_TRASHED = 200;

/** `path`：在选的文件夹里的位置，前面没有 `/` */
type Same = { path: string; ms: number };
/** 内容一样的一组，要留的在最前面 */
type Group = { sha: string; size: number; files: Same[] };
/** 找的结果。`below`：还没看的都比它小；没有就是全看完了 */
type Found = {
  folder: string; at: string; groups: Group[]; seen: number; hidden: number; unread: number;
  below: number | null; folders_left: boolean; freed: number;
};

const size = (n: number) => {
  const units = ["字节", "KB", "MB", "GB", "TB"];
  let i = 0;
  for (; n >= 1024 && i < units.length - 1; i++) n /= 1024;
  return `${i === 0 ? n : n.toFixed(1)} ${units[i]}`;
};
const extra = (groups: Group[]) => groups.reduce((n, g) => n + g.size * (g.files.length - 1), 0);
const count = (groups: Group[]) => groups.reduce((n, g) => n + g.files.length - 1, 0);
/** 最早的在前；一样早的，名字短的多半是原来的那个。 */
const older = (a: Same, b: Same) => a.ms - b.ms || a.path.length - b.path.length || (a.path < b.path ? -1 : 1);
const split = (path: string) => [path.slice(0, Math.max(0, path.lastIndexOf("/"))), path.slice(path.lastIndexOf("/") + 1)];

/** 从大到小找。`more`：上一次没看完，接着找小一些的。 */
async function search(folder: string, more: Found | null): Promise<string> {
  const sizes = new Map<number, Same[]>();
  const todo = [""];
  let [folders, seen, hidden] = [0, 0, 0];
  for (let dir = todo.pop(); dir !== undefined && folders < MOST_FOLDERS; dir = todo.pop()) {
    folders++;
    const { entries, hidden: h, skipped } = await fs.list({ dir: dir ? `${folder}/${dir}` : folder });
    hidden += h + skipped;
    for (const e of entries) {
      const path = dir ? `${dir}/${e.name}` : e.name;
      if (e.type === "directory") todo.push(path);
      // 空的文件没有内容可比
      if (e.type !== "file" || e.size === 0) continue;
      seen++;
      const one = { path, ms: e.modified_ms };
      const others = sizes.get(e.size);
      if (others) others.push(one);
      else sizes.set(e.size, [one]);
    }
  }
  const { iso } = await time.now();
  const found: Found = {
    folder, at: iso.slice(0, 16).replace("T", " "), groups: more?.groups ?? [], seen, hidden,
    unread: more?.unread ?? 0, below: null, folders_left: todo.length > 0, freed: more?.freed ?? 0,
  };
  let [sums, bytes, fresh] = [0, 0, 0];
  const same = [...sizes].filter(([n, files]) => files.length > 1 && (!more?.below || n < more.below)).sort(([a], [b]) => b - a);
  for (const [i, [n, files]] of same.entries()) {
    const some = files.sort(older).slice(0, 500);
    if (i > 0 && (sums + some.length > MOST_SUMS || bytes + n * some.length > MOST_BYTES || found.groups.length >= MOST_GROUPS)) {
      found.below = same[i - 1][0];
      break;
    }
    const by = new Map<string, Same[]>();
    for (const f of some) {
      try {
        const r = await fs.checksum({ path: `${folder}/${f.path}` });
        sums++;
        bytes += r.size;
        // 刚刚又变了的不算
        if (r.size === n && r.modified_ms === f.ms) by.set(r.sha256, [...by.get(r.sha256) ?? [], f]);
      } catch (e) {
        if (!(e instanceof RequestError)) throw e;
        if (e.code === "limit_exceeded") {
          found.below = n + 1;
          break;
        }
        // 刚刚删掉了、像密钥、没有权限读的
        found.unread++;
      }
    }
    for (const [sha, all] of by) {
      if (all.length < 2) continue;
      found.groups.push({ sha, size: n, files: all.slice(0, MOST_IN_GROUP) });
      fresh++;
    }
    if (found.below !== null) break;
  }
  await state.set({ key: "found", value: found });
  if (fresh === 0) return found.below ? "这些里面没有重复的，可以接着找小一些的" : more ? "没有别的重复文件了" : "没有重复的文件";
  return `找到 ${fresh} 组重复的，多出来 ${size(extra(found.groups))}`;
}

/** 还和找的时候一样的文件。一个文件夹只看一次。 */
async function still(folder: string, files: Same[], sizeOf: (f: Same) => number): Promise<Set<string>> {
  const there = new Set<string>();
  for (const dir of new Set(files.map((f) => split(f.path)[0]))) {
    const entries = await fs.list({ dir: dir ? `${folder}/${dir}` : folder }).then((r) => r.entries, (e) => {
      if (e instanceof RequestError && e.code === "not_found") return [];
      throw e;
    });
    const by = new Map(entries.map((e) => [e.name, e]));
    for (const f of files) {
      const [at, name] = split(f.path);
      const e = at === dir ? by.get(name) : undefined;
      if (e?.type === "file" && e.size === sizeOf(f) && e.modified_ms === f.ms) there.add(f.path);
    }
  }
  return there;
}

/** `chosen`：每一组里要移走的。每组至少留下一个还在、没有变过的。 */
async function trash(found: Found, chosen: Map<string, Same[]>): Promise<string> {
  const groups = found.groups.filter((g) => chosen.has(g.sha));
  const all = groups.flatMap((g) => g.files.map((f) => ({ ...f, size: g.size })));
  const sizes = new Map(all.map((f) => [f.path, f.size]));
  const there = await still(found.folder, all, (f) => sizes.get(f.path) ?? -1);
  const gone = new Set<string>();
  let [moved, bytes, left] = [0, 0, 0];
  let why = "";
  for (const g of groups) {
    const go = chosen.get(g.sha) ?? [];
    if (!g.files.some((f) => !go.includes(f) && there.has(f.path))) {
      left += go.length;
      why = "要留下的那个已经变了或不在了，再找一遍";
      continue;
    }
    for (const f of go) {
      if (!there.has(f.path)) {
        gone.add(f.path);
        continue;
      }
      try {
        await fs.trash({ path: `${found.folder}/${f.path}` }, { reason: "和留下的那个内容一样" });
        gone.add(f.path);
        moved++;
        bytes += g.size;
      } catch (e) {
        if (!(e instanceof RequestError)) throw e;
        left++;
        why = e.message;
      }
    }
  }
  if (moved === 0 && left > 0) throw new InputError(`没有移走：${why}`);
  const kept = found.groups.map((g) => ({ ...g, files: g.files.filter((f) => !gone.has(f.path)) }));
  await state.set({ key: "found", value: { ...found, groups: kept.filter((g) => g.files.length > 1), freed: found.freed + bytes } });
  return `把 ${moved} 个文件移到了回收站，共 ${size(bytes)}${left > 0 ? `；${left} 个没有动：${why}` : ""}`;
}

const saved = async (folder: string) => {
  const found = (await state.get({ key: "found" })).value as Found | null;
  return found?.folder === folder ? found : null;
};

export async function act(a: UiAction, context: Context): Promise<string> {
  const { folder } = context.settings;
  const found = await saved(folder);
  if (a.name === "search") return await search(folder, null);
  if (!found) throw new InputError("换了文件夹，先找一遍");
  if (a.name === "more") return await search(folder, found);
  if (a.name === "all") {
    const some = first(found.groups);
    return await trash(found, new Map(some.map((g) => [g.sha, g.files.slice(1)])));
  }
  const group = found.groups.find((g) => g.sha === a.data);
  if (!group) throw new InputError("这一组已经不在了，再找一遍");
  const picked = new Set((a.values.files ?? "").split("\n").filter(Boolean).map((x) => parseInt(x, 10) - 1));
  const files = group.files.filter((_, i) => picked.has(i));
  if (files.length === 0) throw new InputError("先勾上要移走的");
  if (files.length === group.files.length) throw new InputError("至少留下一个，不能全移走");
  return await trash(found, new Map([[group.sha, files]]));
}

/** 一次能移走的几组。 */
function first(groups: Group[]) {
  let n = 0;
  return groups.filter((g) => (n += g.files.length - 1) <= MOST_TRASHED);
}

export async function view(context: Context): Promise<View> {
  const { folder } = context.settings;
  const found = await saved(folder);
  const { iso } = await time.now();
  const offset = /([+-])(\d\d):(\d\d)$/.exec(iso);
  const shift = offset ? (offset[1] === "-" ? -1 : 1) * (Number(offset[2]) * 60 + Number(offset[3])) * 60_000 : 0;
  const day = (ms: number) => new Date(ms + shift).toISOString().slice(0, 10);
  if (!found) {
    return { type: "column", children: [
      { type: "text", style: "title", text: "找出内容完全一样的文件" },
      { type: "text", text: `在 ${folder} 和里面的文件夹里找。只比较，不会自己移走什么。` },
      { type: "button", label: "开始找", icon: "search", style: "primary", action: { name: "search" } },
      { type: "text", style: "hint", text: "先比大小，一样大的再读一遍内容。照片、视频很多时要几分钟，能随时停下。" },
    ] };
  }
  const { groups } = found;
  const some = first(groups);
  /** 勾选里的一行：第几个、什么时候的、在哪里 */
  const line = (f: Same, i: number) => `${i + 1}. ${day(f.ms)}　${f.path.replace(/\s+/g, " ")}`;
  const notes = [
    `看了 ${found.seen} 个文件`,
    found.hidden > 0 && `${found.hidden} 个隐藏的、像密钥的应用看不到`,
    found.unread > 0 && `${found.unread} 个读不了`,
    found.folders_left && `文件夹太多，只看了 ${MOST_FOLDERS} 个`,
  ].filter(Boolean).join("，");
  return {
    type: "column",
    glance: { label: "重复的文件", value: groups.length > 0 ? `多出 ${size(extra(groups))}` : "没有" },
    children: [
      groups.length > 0
        ? { type: "stat", style: "main", label: "重复的多占了", value: size(extra(groups)), note: `${groups.length} 组，多出来 ${count(groups)} 个文件` }
        : { type: "text", style: "title", text: found.below ? "大的文件里没有重复的" : "没有重复的文件" },
      ...(found.freed > 0 ? [{ type: "text" as const, text: `已经把 ${size(found.freed)} 移到了回收站，清空回收站后空间才会空出来。` }] : []),
      { type: "row", children: [
        ...(found.below ? [{ type: "button" as const, label: "接着找小一些的", icon: "search" as const, style: "primary" as const, action: { name: "more" } }] : []),
        { type: "button", label: "重新找", icon: "repeat", action: { name: "search" } },
        ...(some.length > 1 ? [{
          type: "popup" as const, label: "每组只留最早的", children: [
            { type: "text" as const, text: `${some.length < groups.length ? `先处理前 ${some.length} 组：` : ""}每组留下最早的一个，其余 ${count(some)} 个移到回收站，共 ${size(extra(some))}。` },
            { type: "text" as const, style: "hint" as const, text: "想自己挑的，关掉这里，点开那一组。移走以后还能撤销，也能从回收站还原。" },
            { type: "button" as const, label: `移走这 ${count(some)} 个`, style: "primary" as const, action: { name: "all" } },
          ],
        }] : []),
      ] },
      ...(groups.length > 0 ? [{
        type: "list" as const, title: "从大到小", empty: "",
        items: groups.map((g): ListItem => {
          const [dir, name] = split(g.files[0].path);
          return {
            key: g.sha, title: name, subtitle: `${g.files.length} 个一样的${dir ? `，最早的在 ${dir}` : ""}`,
            value: size(g.size * (g.files.length - 1)), value_note: `每个 ${size(g.size)}`,
            detail: [
              { type: "text", text: `这 ${g.files.length} 个文件内容完全一样，每个 ${size(g.size)}。勾上的移到回收站，至少留下一个。` },
              { type: "form", submit: "把勾上的移到回收站", action: { name: "trash", data: g.sha }, fields: [{
                name: "files", label: "要移走的", kind: "multi",
                options: g.files.map(line), value: g.files.map(line).slice(1).join("\n"), hint: "前面是修改的日期。没勾的是最早的一个",
              }] },
            ],
          };
        }),
      }] : []),
      { type: "text", style: "hint", text: `在 ${folder} 里找的，${found.at}。${notes}。` },
    ],
  };
}
