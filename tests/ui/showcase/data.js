// 示意数据的读法。写法见 states/README.md；web/showcase.rs 里有同样的一份，用来和 Rust 的类型核对。

const UNITS = { s: 1e3, m: 6e4, h: 36e5, d: 864e5 };

export async function load() {
  const r = await fetch("/showcase/states.json");
  if (!r.ok) throw new Error(await r.text());
  return r.json();
}

/** 换掉 `$like` 和 `@时间`。 */
export function resolve(v, templates, now) {
  if (Array.isArray(v)) return v.map((x) => resolve(x, templates, now));
  if (typeof v === "string") {
    const m = /^@(-?\d+)([smhd])$/.exec(v);
    return m ? now + Number(m[1]) * UNITS[m[2]] : v;
  }
  if (v === null || typeof v !== "object") return v;
  const { $like: like, ...own } = v;
  if (like !== undefined && !(like in templates)) throw new Error(`没有模板 ${like}`);
  const base = like === undefined ? {} : resolve(templates[like], templates, now);
  return { ...base, ...Object.fromEntries(Object.entries(own).map(([k, x]) => [k, resolve(x, templates, now)])) };
}

/** 状态的网址。`outer`：打开别的设备时外面的那一页。 */
export const address = (s, more = "") => `${s.outer ? "/there/" : "/"}?state=${encodeURIComponent(s.id)}${more}${s.page}`;

/** 一个状态要用的：全部模板，和合在一起的回复。 */
export function find(groups, id) {
  const group = groups.find((g) => g.states.some((s) => s.id === id));
  if (!group) return null;
  const common = groups.find((g) => g.id === "common");
  const state = group.states.find((s) => s.id === id);
  const like = state.like && find(groups, state.like);
  return {
    state: { ...like?.state, ...state },
    templates: Object.assign({}, ...groups.map((g) => g.templates)),
    answers: { ...common.answers, ...like?.answers, ...group.answers, ...state.answers },
  };
}
