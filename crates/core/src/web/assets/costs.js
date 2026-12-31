// “花费”页：一段时间里谁用了模型、每一次，点一条到它自己那一页；下面是每个模型服务 24 小时的上限。
// 只有时间、模型、词元和花费，没有发出去的内容和回答（model_usage.rs）。

import { run } from "/api.js";
import { action, button, h, refill, turns, u } from "/dom.js";
import { icon } from "/icons.js";
import { before } from "/moves.js";
import { line, page, usage } from "/resources.js";
import { dayOf } from "/timeline.js";
import { money, tag, total } from "/words.js";

const RANGES = [[1, "24 小时"], [7, "7 天"], [30, "30 天"]];
const KINDS = { app: "应用", wish: "许愿", look: "换外观", explain: "解释应用", approval: "审批", trial: "换个模型试试", try: "试一句" };
/** 下面还有别的，先放几条。 */
const FEW = 8;

/** 从这里点进一次再回来时，接着原来看到的地方；只用一次。 */
let kept;
/** 从这一页点进来的那几页，左上角回到这里。 */
export const fromCosts = () => before("#/resources/costs") && h("a", { class: "back", href: "#/resources/costs" }, "花费");

const count = (n) => (n < 10_000 ? String(n) : `${Number((n / 10_000).toFixed(1))} 万`);
const tokens = (x) => x.input_tokens + x.output_tokens > 0 && `输入 ${count(x.input_tokens)}、输出 ${count(x.output_tokens)} 词元`;
/** 每种单位一行，不相加。 */
const spent = (costs) => costs.map((c) => h("span", {}, money(c, "含估算")));
const unknown = (x) => x.unknown_cost > 0 && `${x.unknown_cost} 次不知道${x.costs.some((c) => c.partial) ? "全部" : ""}花费`;

/** 一行；没有地方可去的不能点。 */
const row = (href, name, about, value) => h("li", {}, h(href ? "a" : "div", { class: "row", href },
  h("span", { class: "row-main" }, h("strong", {}, name), about.filter(Boolean).map((x) => h("p", {}, x))),
  h("span", { class: "row-value spent" }, value), href && icon("next")));

function source(x) {
  return row(null, x.kind === "app" ? [u(x.name, "name"), x.uninstalled && [" ", tag(["已卸载", "off"])]] : KINDS[x.kind],
    [[`${x.calls} 次`, x.failed > 0 && h("span", { class: "error-text" }, `，失败 ${x.failed} 次`), x.stopped > 0 && `，停止 ${x.stopped} 次`],
      tokens(x), x.costs.length > 0 && unknown(x)],
    x.costs.length > 0 ? spent(x.costs) : x.unknown_cost > 0 ? "不知道花费" : "");
}

function who(c) {
  const name = c.name && u(c.name, "name");
  if (!name) return KINDS[c.kind];
  return { app: name, approval: ["审批：", name, "的请求"], trial: ["换个模型试试：", name], explain: ["解释：", name] }[c.kind] ?? KINDS[c.kind];
}
function where(c) {
  const [kind, id] = Object.entries(typeof c.place === "string" ? { [c.place]: "" } : c.place ?? {})[0] ?? [];
  if (kind === "run") return `#/timeline?run=${id}`;
  if (kind === "wish") return `#/wish/${id}`;
  if (kind === "explain") return `#/explain/${encodeURIComponent(id)}`;
  if (kind === "look") return "#/look";
  // 以前的没有记下是哪一次，只到得了那个应用的动态
  return c.unlinked && c.app ? `#/timeline?app=${encodeURIComponent(c.app)}` : null;
}
const states = { running: ["正在问", "new"], failed: ["失败", "bad"], stopped: ["停止了", "off"] };
function call(c) {
  const d = new Date(c.time);
  const clock = h("time", { datetime: d.toISOString(), title: d.toLocaleString("zh-CN") },
    [d.getHours(), d.getMinutes()].map((n) => String(n).padStart(2, "0")).join(":"));
  const tags = [states[c.status] && tag(states[c.status]), c.uninstalled && tag(["应用已卸载", "off"]),
    c.erased && tag(["内容已删除", "off"]), c.deleted && tag(["那次的记录已删除", "off"])].filter(Boolean);
  return row(where(c), [who(c), tags.map((t) => [" ", t])],
    [[clock, "，", c.model ? u(c.model) : c.by_command ? "外部命令" : "未知模型", c.model && c.by_command && "（外部命令）"], tokens(c)],
    c.cost ? money(c.cost) : c.status === "running" ? "" : "不知道花费");
}

/** 按哪一天分开。 */
function byDay(calls) {
  const out = [];
  for (const c of calls) {
    const day = dayOf(c.time);
    if (out.at(-1)?.[0] !== day) out.push([day, []]);
    out.at(-1)[1].push(c);
  }
  return out.map(([day, all]) => [h("h3", {}, day), h("ul", { class: "rows" }, all.map(call))]);
}

/** 新取的一段放到前面，已经往下看过的留着；中间接不上就重新来。 */
function join(old, first) {
  const last = old.calls.findLastIndex((c) => c.id === first.calls.at(-1)?.id);
  if (last < 0) return first;
  const ids = new Set(first.calls.map((c) => c.id));
  return { calls: [...first.calls, ...old.calls.slice(last + 1).filter((c) => !ids.has(c.id))], next: old.calls.length > last + 1 ? old.next : first.next };
}

export async function costs(root) {
  let { days, list, few } = kept ?? { days: 1, list: { calls: [], next: null }, few: true };
  kept = undefined;
  let data;
  let seen;
  let gone = false;
  const begin = turns();

  async function draw(force) {
    const turn = begin(force === true);
    const asked = days;
    const [models, sum, first] = await Promise.all([run("models"), run("model_usage", { days }), run("model_calls", { days })]);
    await turn.free();
    if (gone || turn.late() || asked !== days) return;
    const now = JSON.stringify([models, sum, first]);
    // 正在往下取时不重画
    if (!turn.must() && (now === seen || root.querySelector("button:disabled"))) return;
    turn.drawn();
    seen = now;
    data = { models, sum };
    list = join(list, first);
    paint();
  }
  async function choose(to) {
    [days, few, list] = [to, true, { calls: [], next: null }];
    await draw(true);
  }
  async function older() {
    const asked = days;
    const more = await run("model_calls", { days, before: list.next });
    if (gone || asked !== days) return;
    const ids = new Set(list.calls.map((c) => c.id));
    list = { calls: [...list.calls, ...more.calls.filter((c) => !ids.has(c.id))], next: more.next };
    paint();
  }

  function paint() {
    const { models, sum } = data;
    const all = sum.total;
    const span = RANGES.find(([d]) => d === days)[1];
    const shown = few ? list.calls.slice(0, FEW) : list.calls;
    const rest = all.calls - shown.length;
    refill(root, h("h1", {}, "花费"),
      h("div", { class: "segments", role: "radiogroup", "aria-label": "多长时间" }, RANGES.map(([d, t]) => h("label", {},
        h("input", { type: "radio", name: "usage-days", value: d, checked: d === days, onchange: () => choose(d) }), h("span", {}, t)))),
      h("p", { class: "lead" }, all.calls === 0 ? `${span}内没有用过模型。`
        : [`${span}内一共问了 ${all.calls} 次`, all.costs.length > 0 && ["，花了", total(all.costs)], unknown(all) && `，${unknown(all)}`, "。"]),
      sum.used_by.length > 0 && h("section", {}, h("h2", {}, "谁用的"), h("ul", { class: "rows" }, sum.used_by.map(source))),
      shown.length > 0 && h("section", { onclick: (e) => { if (e.target.closest("a")) kept = { days, list, few }; } }, h("h2", {}, "每一次"),
        byDay(shown),
        shown.some((c) => c.unlinked) && h("p", { class: "hint" }, "更新以前的没有记下是哪一次，应用的点开是它的动态。"),
        few && list.calls.length > FEW ? h("p", { class: "buttons" }, button(`再看更早的，还有 ${rest} 次`, () => { few = false; paint(); }))
          : list.next && h("p", { class: "buttons" }, action(rest > 0 ? `再看更早的，还有 ${rest} 次` : "再看更早的", older, {}, "正在读取…"))),
      models.services.length > 0 && h("section", {}, h("h2", {}, "24 小时的上限"),
        h("ul", { class: "rows" }, models.services.map((s) => line({
          name: u(s.title), about: usage(s.usage), value: [`上限 ${s.daily_cost} `, u(s.unit)], href: page(`service/${s.id}`), label: `修改${s.title}`,
        }))),
        h("p", { class: "hint" }, "每个模型服务各算各的，到了就不再请求；点开能改。",
          days === 1 && sum.by_command > 0 && `外部命令问的 ${sum.by_command} 次不算在这里。`,
          days === 1 && sum.by_removed > 0 && `有 ${sum.by_removed} 次的模型服务已经删掉了。`)),
      models.configs.length > 0 && h("section", {}, h("h2", {}, "按模型配置，24 小时内"),
        h("ul", { class: "rows" }, models.configs.map((c) => line({
          name: u(c.title), href: page(`config/${c.id}`), label: `修改${c.title}`,
          about: usage(c.usage, !models.services.find((s) => s.id === c.service)?.prices?.[c.model]),
        })))),
      models.services.length === 0 && h("div", { class: "buttons" }, h("a", { class: "button", href: page() }, "去添加模型")));
  }

  await draw(true);
  return { changed: () => draw(), title: "花费", stop: () => { gone = true; } };
}
