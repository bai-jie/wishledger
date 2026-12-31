// 模型页：各用途用哪套、模型配置、模型服务；下面的花费和密钥各有一页。

import { ApiError, run } from "/api.js";
import { action, button, confirm, empty, exact, field, fill, h, handIn, message, named, refill, thenGo, toast, turns, u } from "/dom.js";
import { may } from "/guest.js";
import { icon } from "/icons.js";
import { replace } from "/moves.js";
import { kept, storing } from "/secret.js";
import { money, tag, total } from "/words.js";

const COMMAND = "command";
const page = (path, query) => `#/resources${path ? `/${path}` : ""}${query ? `?${new URLSearchParams(query)}` : ""}`;
const invalid = (text) => new ApiError("invalid", text);
const load = async () => ({ ...(await run("models")), secrets: await run("secrets"), store: await run("secret_store") });

/** 试过的结果，和刚添加的第一套配置；只在这次打开时留着。 */
const tried = new Map();
let fresh;

export function show(root, p) {
  const [kind, id] = (p.id ?? "").split("/");
  if (kind === "service") return servicePage(root, id);
  if (kind === "config") return configPage(root, id);
  if (kind === "secrets") return live(root, "密钥", secrets);
  if (kind === "costs") return live(root, "花费", costs);
  return overview(root);
}

// ---------- 总览 ----------

/** 一直照最新的数据画的一页；正在填、等结果时不动。`content(data, redraw)` 是页名下面的。 */
async function live(root, name, content) {
  let seen;
  let timer;
  let gone = false;
  // 用户可能过一会儿才在系统的窗口里解锁，那不会留下新的记录，要自己来看
  const watch = (store) => {
    clearTimeout(timer);
    if (store.trouble && !gone) timer = setTimeout(() => draw().catch(() => watch(store)), 3000);
  };
  const begin = turns();
  async function draw(force) {
    const turn = begin(force === true);
    const data = await load();
    await turn.free();
    if (gone || turn.late()) return;
    watch(data.store);
    const now = JSON.stringify(data);
    // 正在填或等结果时不重画
    const busy = root.querySelector("button:disabled, form[data-changed]") || root.querySelector("select:focus, input:focus");
    if (!turn.must() && (now === seen || busy)) return;
    turn.drawn();
    seen = now;
    refill(root, content(data, () => draw(true)));
  }
  await draw(true);
  return { changed: () => draw(), title: name, stop: () => {
    gone = true;
    clearTimeout(timer);
    fresh = undefined;
  } };
}

const overview = (root) => live(root, "模型", (data, redraw) => {
  const problems = data.services.filter((s) => s.problem);
  const guiding = data.services.length === 0
    ? guide(0, keep("service", serviceForm({ data, done: redraw })))
    : data.configs.length === 0 ? guide(1, keep("config", firstConfig(data, redraw)))
    : fresh && data.configs.some((c) => c.id === fresh) && guide(2, tryFirst(data, redraw));
  const locked = data.store.trouble || data.store.lost.length > 0;
  return [h("h1", {}, "模型"),
    guiding && data.configs.length === 0 && h("p", { class: "lead" }, "接上一个模型，就能许愿了。密钥只存在这台设备上，应用看不到。"),
    // 密钥打不开，模型就都用不了：在这里也能解锁
    locked && h("section", {}, kept(data.store, redraw)),
    guiding || [
      problems.length > 0 && h("div", { class: "risk" }, h("strong", {}, "有模型服务用不了"),
        problems.map((s) => h("p", {}, u(s.title), "：", u(s.problem), " ", h("a", { href: page(`service/${s.id}`) }, "去改")))),
      uses(data, redraw), configs(data), services(data)]];
});

/** 点了去它自己那一页的一行。 */
const line = ({ name, about, value, bad, href, label }) => h("li", {}, h("a", { class: "row", href, "aria-label": label },
  h("span", { class: "row-main" }, h("strong", {}, name), about && h("p", {}, about)),
  value && h("span", { class: `row-value ${bad ? "warn" : ""}` }, value), icon("next")));
/** 段标题，右边是“添加”。 */
const heading = (id, text, href, needs) => h("div", { class: "heading" }, h("h2", { id }, text),
  h("a", { href, needs, "aria-label": `添加${text}` }, "添加"));

/** 别处引起重画时，填了一半的留下。 */
const keep = (name, form) => h("div", { "data-keep": name }, form);
/** 存好了：不再是填了一半的。 */
const saved = (form) => form.removeAttribute("data-changed");

/** 24 小时内一共用了几次、花了多少；每种单位一项。 */
export function costsOf(services) {
  const calls = services.reduce((n, s) => n + s.usage.calls, 0);
  const costs = [];
  for (const c of services.flatMap((s) => s.usage.costs)) {
    const same = costs.find((x) => x.unit === c.unit);
    if (same) {
      same.amount += c.amount;
      same.estimated ||= c.estimated;
      same.partial ||= c.partial;
    } else costs.push({ ...c });
  }
  return { calls, costs };
}

const of = (data, key) => data.uses.find((x) => x.key === key);
const title = (data, id) => {
  if (id === COMMAND) return "外部命令";
  return data.configs.find((c) => c.id === id)?.title ?? "还没有模型";
};
const host = (url) => {
  try {
    return new URL(url.trim()).host;
  } catch {
    return "";
  }
};

/** `priced`：不知道花费的，点开能填单价。 */
function usage(x, priced) {
  if (x.calls === 0) return "24 小时内没有用过";
  return [`24 小时内 ${x.calls} 次`, x.costs.length > 0 && ["，", total(x.costs)],
    x.unknown_cost > 0 && [`（${x.unknown_cost} 次不知道${x.costs.some((c) => c.partial) ? "全部" : ""}花费`, priced && "，点开填单价", "）"],
    x.failed > 0 && h("span", { class: "error-text" }, `，失败 ${x.failed} 次`)];
}

/** 从零开始的三步。 */
const guide = (at, body) => h("section", { class: "steps", "aria-labelledby": "guide" },
  h("h2", { id: "guide" }, ["先填接口地址和密钥", "选一个模型", "试一句"][at]),
  h("ol", { class: "stepper" }, ["接口和密钥", "选模型", "试一句"].map((t, i) =>
    h("li", { class: i < at ? "done" : i === at ? "now" : undefined, "aria-current": i === at ? "step" : undefined }, t))),
  body);

function firstConfig(data, redraw) {
  return configForm({
    data, first: true,
    done: async (id) => {
      fresh = id;
      await redraw();
    },
  });
}

function tryFirst(data, redraw) {
  const c = data.configs.find((x) => x.id === fresh);
  const finish = async () => {
    fresh = undefined;
    await redraw();
  };
  if (!c) return null;
  const ok = tried.has(c.id);
  return [
    h("p", {}, "真的问它一句话，确认接口、密钥和模型都对。会花一点点钱。"),
    outcome(c.id),
    h("div", { class: "buttons" }, tryButton(c, redraw, ok ? {} : { class: "primary" }),
      ok && h("a", { class: "button primary", href: "#/wish" }, "去许愿"),
      button(ok ? "看全部设置" : "不试了", finish, { class: "link" }))];
}

const tryButton = (c, redraw, props) => action(tried.has(c.id) ? "再试一句" : "试一句", async () => {
  tried.delete(c.id);
  tried.set(c.id, await run("try_model", { config: c.id }));
  await redraw();
}, { "aria-label": `用${c.title}试一句`, title: "真的问一句，会花一点点钱", needs: "try_model", ...props }, "正在等它回答…");

const outcome = (id) => {
  const t = tried.get(id);
  return t && h("div", { class: "says", role: "status" },
    h("p", {}, h("strong", {}, "能用。"), u(t.model), `，${(t.ms / 1000).toFixed(1)} 秒，`,
      t.cost ? money(t.cost) : "花费不明"),
    h("p", {}, "它说：", u(t.answer)));
};

// ---------- 用途 ----------

/** 没有单独选时实际会用哪套。 */
function inherited(data, x) {
  const [app, what] = x.key.split("/");
  if (what) return of(data, app).config;
  return x.app || x.chosen ? of(data, "default").config : x.config;
}

/** 改了这个用途，还有哪些会跟着变；它自己在最前。 */
function following(data, x) {
  const inherits = (y) => {
    if (y.chosen || y.config !== x.config || y.key === x.key) return false;
    const app = y.key.split("/")[0];
    return x.key === "default" ? app === y.key || !of(data, app).chosen : app === x.key;
  };
  return [x, ...data.uses.filter(inherits)];
}

/** 模型服务的名称和网站；没起名字时只写一次。 */
export const place = (s) => (s.title === host(s.base_url) ? u(s.title) : [u(s.title), "（", u(host(s.base_url)), "）"]);

/** 应用要让模型看图片，而模型列表里说现在用的看不了：说一声。列表要等，取不到就不说。 */
export function blind(x, data) {
  const config = x.images && data.configs.find((c) => c.id === x.config);
  if (!config || !may("list_models")) return null;
  const note = h("div", {});
  run("list_models", { service: config.service }).then((all) => {
    if (all.find((m) => m.id === config.model)?.images === false) {
      fill(note, h("p", { class: "warning" }, "“", u(config.title), "”看不了图片，它要看图片时会失败。换一个能看图片的模型。"));
    }
  }, () => {});
  return note;
}

/** 没有单独选的那些展开着；重画时留着。 */
let unfolded = false;
function uses(data, redraw) {
  const row = (x) => {
    const follow = x.key.includes("/") ? "跟着应用" : x.app ? "跟着默认" : x.chosen ? "不单独选" : "没有单独选";
    const system = !x.app && x.key !== "default";
    const pick = h("select", {
      "aria-label": `${x.app && !x.key.includes("/") ? "整个应用：" : ""}${x.title}用哪套模型配置`,
      needs: "set_model_use",
      onchange: async () => {
        const config = pick.value || null;
        try {
          if (await agreeCloud(data, following(data, x), x.config, config ?? inherited(data, x))) {
            await run("set_model_use", { use: x.key, config });
          }
        } catch (e) {
          toast(message(e));
        }
        await redraw();
      },
    },
      x.key !== "default" && h("option", { value: "" }, `${follow}（${title(data, inherited(data, x))}）`),
      data.configs.map((c) => h("option", { value: c.id }, c.title)),
      system && x.key !== "explain" && h("option", { value: COMMAND }, "外部命令"));
    pick.value = x.chosen ?? "";
    return h("li", { class: `use ${x.key.includes("/") ? "part" : ""}` },
      h("span", {}, x.app && !x.key.includes("/") ? named(x.title, x.app) : u(x.title)), pick,
      x.key.includes("/") && blind(x, data));
  };
  const external = data.uses.some((x) => x.config === COMMAND);
  // 单独选过的、有话要说的摆出来；其余都跟着默认，收起来
  const shown = (x) => x.key === "default" || x.chosen || (x.key.includes("/") && blind(x, data));
  const [main, rest] = [data.uses.filter(shown), data.uses.filter((x) => !shown(x))];
  return h("section", { "aria-labelledby": "uses" }, h("h2", { id: "uses" }, "用在哪里"),
    h("ul", { class: "rows" }, main.map(row)),
    rest.length > 0 && h("div", { class: "folds" }, h("details", {
      open: unfolded, ontoggle: (e) => { unfolded = e.target.open; },
    }, h("summary", {}, `没有单独选的（${rest.length}）`), h("ul", { class: "rows" }, rest.map(row)))),
    h("p", { class: "hint" }, "用哪套由你选，应用选不了。换了马上生效。"),
    external && h("p", { class: "hint" }, "“外部命令”是本机的一个程序，在", h("a", { href: "#/settings/command" }, "“我的 → 记录 → 本机的程序”"), "里看。"));
}

/** 以前内容只留在本机，改了会发到云端：先问一次。 */
async function agreeCloud(data, affected, from, to) {
  const service = (id) => data.services.find((s) => s.id === data.configs.find((c) => c.id === id)?.service);
  const next = service(to);
  if (!service(from)?.local || (to !== COMMAND && (!next || next.local))) return true;
  return askCloud(affected, to === COMMAND ? null : place(next));
}

export const askCloud = (affected, where) => confirm({
  title: "内容会从本机发出去",
  body: [
    h("p", {}, "现在用的模型在这台电脑或本地网络里。改了之后，",
      affected.length > 0 && ["“", titles(affected), "”"],
      "要处理的内容会", where ? ["发给 ", where, "。"] : "交给外部命令，它通常会发到云端。"),
    h("p", {}, "可能包括应用读到的网页、文件名、应用的代码和你写的话。")],
  ok: "可以发出去",
});

// ---------- 模型配置 ----------

const efforts = { none: "不思考", minimal: "最少", low: "低", medium: "中", high: "高", xhigh: "很高", max: "最高" };
export const effort = (e) => (efforts[e] ? `${efforts[e]}（${e}）` : e);

/** 一套配置的模型和参数，写成一句。 */
function detail(data, c) {
  const p = c.params;
  return [
    c.title !== c.model && u(c.model, "id"),
    data.services.length > 1 && u(data.services.find((s) => s.id === c.service)?.title ?? c.service),
    p.effort && ["思考强度：", u(efforts[p.effort] ?? p.effort)],
    p.temperature !== undefined && `temperature ${p.temperature}`, p.top_p !== undefined && `top_p ${p.top_p}`,
    ...Object.entries(p.other ?? {}).map(([k, v]) => u(`${k} ${JSON.stringify(v)}`)),
  ].filter(Boolean).map((x, i) => [i > 0 && "，", x]);
}

const configs = (data) => h("section", { "aria-labelledby": "configs" }, heading("configs", "模型配置", page("config"), "set_model_config"),
  h("ul", { class: "rows" }, data.configs.map((c) => line({
    name: u(c.title), about: detail(data, c), href: page(`config/${c.id}`), label: `修改${c.title}`,
    value: data.uses.some((x) => x.config === c.id) ? undefined : "没有用到",
  }))),
  h("p", { class: "hint" }, "一套是一个模型加它的参数，可以给许多用途共用。"));

/** 太多时只说前几个。 */
function titles(list) {
  const name = (x) => (x.key.includes("/") ? `${x.title}（${x.app}）` : x.title);
  return [list.slice(0, 6).map((x, i) => [i > 0 && "、", u(name(x))]), list.length > 6 && `等 ${list.length} 处`];
}

async function removeConfig(data, c, redraw) {
  const others = data.configs.filter((x) => x.id !== c.id);
  const direct = c.used_by.length > 0;
  const to = h("select", { name: "replace" }, others.map((x) => h("option", { value: x.id }, x.title)));
  // 先选默认的那套；删的就是默认的，就选同一个模型服务的
  const near = others.find((x) => x.id === of(data, "default").config) ?? others.find((x) => x.service === c.service);
  if (near) to.value = near.id;
  const used = data.uses.filter((x) => x.config === c.id);
  const yes = await confirm({
    title: `删除“${c.title}”？`,
    body: !direct ? h("p", {}, "没有用途选了它，删除不影响别的。")
      : others.length ? [h("p", {}, "现在用在：", titles(used)), field("以后改用", to)]
        : h("p", {}, "这是最后一套：删了之后，应用不能再问模型，直到你添加新的。"),
    ok: "删除", danger: true,
  });
  if (!yes) return;
  const next = direct && others.length ? to.value : null;
  if (next && !(await agreeCloud(data, used, c.id, next))) return;
  await run("remove_model_config", { id: c.id, replace_with: next });
  tried.delete(c.id);
  await redraw();
}

async function configPage(root, id) {
  const data = await load();
  const back = h("a", { class: "back", href: page() }, "模型");
  const old = data.configs.find((c) => c.id === id);
  if (id && !old) {
    fill(root, back, empty("没有这套模型配置", h("p", {}, "可能已经删除了。")));
    return { title: "模型" };
  }
  if (data.services.length === 0) {
    replace(page());
    return { title: "模型" };
  }
  const done = () => { replace(page()); };
  const used = data.uses.filter((x) => x.config === id);
  fill(root, back, h("h1", {}, old ? ["修改 ", u(old.title)] : "添加模型配置"),
    old && h("p", { class: "hint" }, used.length ? ["用在：", titles(used)] : "没有用到", "。", usage(old.usage), "。"),
    old && trying(old),
    configForm({ data, old, done }),
    old && danger(() => removeConfig(data, old, done), "删除这套配置…", `删除${old.title}`, "remove_model_config"));
  return { title: "模型" };
}

/** 试一句，回答写在按钮下面；不碰正在填的表单。 */
function trying(c) {
  const box = h("div", { class: "try", needs: "try_model" });
  const draw = () => fill(box, h("div", { class: "buttons" }, tryButton(c, draw, {})), outcome(c.id));
  draw();
  return box;
}

/** 放在一页最后的删除。 */
const danger = (run, text, label, needs) => h("div", { class: "folds", needs }, action(text, run, { class: "link bad", "aria-label": label }));

function input(name, props = {}) {
  return h("input", { name, autocomplete: "off", spellcheck: "false", ...props });
}

function configForm({ data, old, first, done }) {
  const service = h("select", { name: "service", onchange: () => fetchModels() },
    data.services.map((s) => h("option", { value: s.id }, `${s.title}${s.local ? "（本机或本地网络）" : ""}`)));
  if (old) service.value = old.service;
  const picker = modelPicker(old?.model ?? "", () => drawParams(), () => data.services.find((s) => s.id === service.value)?.unit ?? "",
    () => shared.filter((x) => x.images && x.key.includes("/")));
  const name = input("title", { value: old && old.title !== old.model ? old.title : "", maxlength: "60", placeholder: "如：快速、仔细" });

  let level = old?.params.effort ?? "";
  const levels = h("div", {});
  const known = h("span", {});
  const number = (key) => input(key, { value: old?.params[key] ?? "", inputmode: "decimal", placeholder: "由模型服务决定" });
  const [temperature, topP] = [number("temperature"), number("top_p")];
  const other = h("textarea", { name: "other", rows: "2", spellcheck: "false", placeholder: "seed=1" });
  other.value = Object.entries(old?.params.other ?? {})
    .map(([k, v]) => `${k}=${typeof v === "string" ? v : JSON.stringify(v)}`).join("\n");

  const prices = priceInputs(() => data.services.find((s) => s.id === service.value), picker);

  function drawParams() {
    const m = picker.found();
    prices.draw();
    const can = !m?.params || m.params.some((x) => x.startsWith("reasoning"));
    fill(levels);
    // 换到不能选思考强度的模型：之前选的也去掉
    if (m && !can && !m.efforts?.length) level = "";
    else if (m?.efforts?.length) {
      if (!m.efforts.includes(level)) level = "";
      const s = h("select", { name: "effort", onchange: () => { level = s.value; } },
        h("option", { value: "" }, "由模型服务决定"), m.efforts.map((e) => h("option", { value: e }, effort(e))));
      s.value = level;
      fill(levels, field("思考强度", s, "想得越多通常越准，也越慢、越贵。"));
    } else if (m || picker.value()) {
      const s = input("effort", { value: level, placeholder: "由模型服务决定", oninput: () => { level = s.value.trim(); } });
      fill(levels, field("思考强度（可以不填）", s, "如 none、low、high；不知道这个模型支持哪些。"));
    }
    fill(known, m?.params ? ["这个模型支持的参数：", u(m.params.join("、"))] : "");
  }

  async function fetchModels() {
    if (!may("list_models")) return picker.only();
    const id = service.value;
    picker.waiting();
    try {
      const list = await run("list_models", { service: id });
      if (service.value === id) picker.list(list);
    } catch (e) {
      if (service.value === id) {
        picker.failed([message(e), "。可以直接填模型的名字，或",
          h("a", { href: page(`service/${id}`) }, "检查接口地址和密钥"), "。"]);
      }
    }
  }

  // 共用的配置：说清谁会一起变，也可以只给其中一个改
  const shared = old ? data.uses.filter((x) => x.config === old.id) : [];
  const scope = h("select", { name: "scope" },
    h("option", { value: "" }, `所有用它的地方（${shared.length} 处）`),
    shared.map((x) => h("option", { value: x.key }, `只给“${x.key.includes("/") ? `${x.title}（${x.app}）` : x.title}”${x.key === "default" ? "和跟着默认的" : ""}`)));

  const save = async () => {
    const model = picker.value();
    if (!model) throw invalid("先选一个模型，或填它的名字");
    // 多半是筛选到一半就按了回车
    if (picker.unknown() && !(await confirm({
      title: `列表里没有“${model.slice(0, 80)}”`,
      body: h("p", {}, "模型服务给出的列表里没有这个名字，写错了的话用不了。"), ok: "仍然用它",
    }))) return;
    const params = {};
    if (level) params.effort = level;
    for (const [key, i] of [["temperature", temperature], ["top_p", topP]]) {
      if (!i.value.trim()) continue;
      params[key] = Number(i.value);
      if (!Number.isFinite(params[key])) throw invalid(`${key} 要填数字`);
    }
    const extra = others(other.value);
    if (Object.keys(extra).length) params.other = extra;
    const price = prices.value();
    const only = old && scope.value;
    let label = name.value.trim();
    // 另存的一套不要和原来的同名
    if (only && (label || model) === old.title) {
      label = `${old.title} · ${shared.find((x) => x.key === only).title}`.slice(0, 60);
    }
    const config = { title: label, service: service.value, model, params };
    const target = data.services.find((s) => s.id === service.value);
    const before = data.services.find((s) => s.id === old?.service);
    const affected = only ? shared.filter((x) => x.key === only) : shared;
    if (affected.length > 0 && before?.local && !target.local
      && !(await askCloud(affected, place(target)))) return;
    if (price !== undefined) await run("set_model_price", { service: service.value, model, price });
    const r = await run("set_model_config", { id: only ? null : old?.id ?? null, config });
    if (only) await run("set_model_use", { use: only, config: r.id });
    tried.delete(r.id);
    toast(r.notice ? `保存了。${r.notice}` : "保存了");
    saved(form);
    await done(r.id);
  };

  fetchModels();
  const form = h("form", { needs: "set_model_config", onsubmit: (e) => e.preventDefault(), oninput: (e) => e.currentTarget.setAttribute("data-changed", "") },
    data.services.length > 1 ? field("模型服务", service)
      : first && h("p", {}, "接口：", u(data.services[0].title), " ",
        h("a", { href: page(`service/${data.services[0].id}`) }, "改接口或密钥")),
    first && h("p", { class: "hint" }, "许愿要写代码，选一个会写代码的。不确定就选标着“我们试过”的；没有的话，选较新、价格不高的。随时能换；一次许愿大约用几万词元。"),
    picker.node, levels,
    field("名称（可以不填）", name, "不填就用模型的名字。"),
    prices.node,
    h("details", {}, h("summary", {}, "更多参数"),
      h("div", { class: "more" },
        h("p", { class: "hint" }, "一般不用改。", known),
        h("div", { class: "pair" }, field("temperature", temperature, "0 到 2：越低越稳定，越高越多变。"), field("top_p", topP, "0 到 1。")),
        field("其他参数", other, "每行一个：名字=值。原样发给模型服务。"))),
    shared.length > 1 && h("div", { class: "changes" },
      h("p", {}, "这套配置现在用在：", titles(shared), "。改了会一起变。"),
      field("这次改给谁用", scope, "只给一个地方改时，会另存一套，原来的不变。")),
    h("div", { class: "buttons" }, action(first ? "用这个模型" : "保存", save, { class: "primary", type: "submit" })));
  return form;
}

/** 模型的单价：填过的、模型列表里给的，或空着。改了哪个模型的，只对那个模型起作用。 */
function priceInputs(service, picker) {
  const box = (name) => input(name, { inputmode: "decimal", oninput: () => { touched = true; say(); } });
  const [from, to] = [box("price_input"), box("price_output")];
  const note = h("span", {});
  const about = h("p", { class: "hint" });
  let shown;
  let touched = false;
  const saved = () => service()?.prices?.[picker.value()];
  const say = () => fill(note, from.value || to.value
    ? [`输入 ${from.value || "？"}，输出 ${to.value || "？"} `, u(service()?.unit ?? ""), !touched && !saved() && "（模型列表里的）"] : "没有填");
  const node = h("details", {}, h("summary", {}, "单价：", note),
    h("div", { class: "more" }, about, h("div", { class: "pair" }, field("输入", from), field("输出（含思考）", to))));
  return {
    node,
    draw() {
      const now = JSON.stringify([service()?.id, picker.value()]);
      // 模型列表到了以后还能补上
      if (now === shown && (touched || from.value || to.value)) return;
      if (now !== shown) touched = false;
      shown = now;
      const mine = saved();
      const p = mine ?? picker.found()?.price;
      // 列表里的是换算出来的，去掉多余的小数
      for (const [i, n] of [[from, p?.input], [to, p?.output]]) i.value = n === undefined ? "" : String(mine ? n : Number(n.toFixed(6)));
      fill(about, "每百万词元多少（", u(service()?.unit ?? ""), "），两项都填或都不填。对方不报告花费时用来估算；报告了就用它报的。同一个模型的配置共用一个单价。");
      say();
    },
    /** 要存的；没有变时是 undefined，去掉是 null。 */
    value() {
      const texts = [from.value.trim(), to.value.trim()];
      const old = saved();
      if (texts.every((t) => !t)) return old ? null : undefined;
      const [a, b] = texts.map(Number);
      if (texts.some((t) => !t) || ![a, b].every((n) => n >= 0 && n <= 1_000_000)) {
        node.open = true;
        throw invalid("单价的输入和输出都要填 0 到 1000000 之间的数字，或都空着");
      }
      return old?.input === a && old?.output === b ? undefined : { input: a, output: b };
    },
  };
}

/** 每行“名字=值”；值能当 JSON 看懂就是 JSON，否则是文字。和命令行的 --param 相同。 */
function others(text) {
  const out = {};
  for (const line of text.split("\n").map((l) => l.trim()).filter(Boolean)) {
    const at = line.indexOf("=");
    if (at < 1) throw invalid(`其他参数里的“${line.slice(0, 40)}”要写成 名字=值`);
    const value = line.slice(at + 1).trim();
    try {
      out[line.slice(0, at).trim()] = JSON.parse(value);
    } catch {
      out[line.slice(0, at).trim()] = value;
    }
  }
  return out;
}

/** 可以筛选的模型列表；拿不到列表时就是一个输入框。`seeing`：用它的地方里，要让模型看图片的。 */
function modelPicker(initial, changed, unit, seeing) {
  const MAX = 60;
  let models = [];
  let note = null;
  const box = input("model", { value: initial, placeholder: "写几个字筛选，如 deepseek", oninput: () => draw() });
  const below = h("div", { class: "models" });
  const found = () => models.find((m) => m.id === box.value.trim());
  const hints = { works: ["我们试过，能写应用", "on"], poor: ["我们试过，写不好", "bad"], small: ["可能写不下", "warn"], expensive: ["比较贵", "warn"] };
  const price = (m) => m.price && h("span", { class: "price" }, `输入 ${Number(m.price.input.toFixed(3))}，输出 ${Number(m.price.output.toFixed(3))}`);
  function draw() {
    changed();
    const m = found();
    if (note) return fill(below, h("p", { class: "hint", role: "status" }, note));
    if (m) {
      return fill(below, h("p", { class: "hint" }, m.name && [u(m.name), "。"],
        m.price && [price(m), " ", u(unit()), "（每百万词元）。"], " ",
        button("换一个模型", () => {
          box.value = "";
          draw();
          box.focus();
        }, { class: "link" })),
      m.hints.map((x) => h("p", { class: "hint" }, tag(hints[x.kind]), " ", x.text, "。")),
      m.images === true && h("p", { class: "hint" }, "能看图片。"),
      m.images === false && (seeing().length > 0
        ? h("p", { class: "warning" }, "它看不了图片，“", titles(seeing()), "”要让它看图片时会失败。")
        : h("p", { class: "hint" }, "看不了图片。")));
    }
    const words = box.value.toLowerCase().split(/\s+/).filter(Boolean);
    const match = models.filter((x) => words.every((w) => `${x.id} ${x.name ?? ""}`.toLowerCase().includes(w)));
    fill(below,
      h("p", { class: "hint", role: "status" }, match.length === 0
        ? "列表里没有。名字确定没错的话，也可以直接用。"
        : [`${match.length} 个模型，价格是每百万词元多少`, u(unit()), "。", match.length > MAX && `只列出前 ${MAX} 个，多写几个字缩小范围。`]),
      match.length > 0 && h("ul", { class: "rows model-list", "aria-label": "模型" }, match.slice(0, MAX).map((x) =>
        h("li", {}, button([h("span", {}, u(x.id), x.hints.map((y) => [" ", tag(hints[y.kind])])), price(x)], () => {
          box.value = x.id;
          draw();
          box.focus();
        })))));
  }
  return {
    node: h("div", { class: "field" }, h("label", { class: "field" }, h("span", { class: "label" }, "模型"), box), below),
    value: () => box.value.trim(),
    found,
    unknown: () => models.length > 0 && !found(),
    waiting() {
      models = [];
      note = "正在取模型列表…";
      draw();
    },
    list(all) {
      // 试过能用的在最前，其余照原来的顺序
      const works = (m) => m.hints.some((x) => x.kind === "works");
      models = [...all.filter(works), ...all.filter((m) => !works(m))];
      note = all.length ? null : "模型服务没有列出任何模型，请直接填名字。";
      draw();
    },
    /** 从别的设备来看、不能取列表的：只看现在用的。 */
    only() {
      note = "现在用的模型。";
      draw();
    },
    failed(why) {
      note = h("span", { class: "warning" }, "拿不到模型列表：", why);
      draw();
    },
  };
}

// ---------- 模型服务 ----------

const services = (data) => h("section", { "aria-labelledby": "services" }, heading("services", "模型服务", page("service"), "set_model_service"),
  h("ul", { class: "rows" }, data.services.map((s) => line({
    name: u(s.title), about: [exact(s.base_url), s.local && "，在本机或本地网络"], href: page(`service/${s.id}`), label: `修改${s.title}`,
    value: s.problem && "用不了", bad: true,
  }))));

async function removeService(data, s) {
  const using = data.configs.filter((c) => c.service === s.id);
  if (using.length > 0) throw invalid(`先删除或改掉用它的模型配置：${using.map((c) => c.title).join("、")}`);
  const yes = await confirm({
    title: `删除模型服务“${s.title}”？`,
    body: h("p", {}, "没有模型配置在用它。", s.secret && "它的密钥会留在密钥库里，不用了可以另外删除。"),
    ok: "删除", danger: true,
  });
  if (!yes) return;
  await run("remove_model_service", { id: s.id });
  replace(page());
}

async function servicePage(root, id) {
  const data = await load();
  const back = h("a", { class: "back", href: page() }, "模型");
  const old = data.services.find((s) => s.id === id);
  if (id && !old) {
    fill(root, back, empty("没有这个模型服务", h("p", {}, "可能已经删除了。")));
  } else {
    fill(root, back, h("h1", {}, old ? ["修改 ", u(old.title)] : "添加模型服务"),
      old && h("p", { class: "hint" }, usage(old.usage), "。上限 ", `${old.daily_cost} `, u(old.unit), `、${old.daily_calls} 次，到了就不再请求。`),
      serviceForm({ data, old, done: () => { replace(page()); } }),
      old && danger(() => removeService(data, old), "删除这个服务…", `删除${old.title}`, "remove_model_service"));
  }
  return { title: "模型" };
}

function serviceForm({ data, old, done }) {
  const url = input("base_url", {
    value: old?.base_url ?? "", inputmode: "url", placeholder: "https://openrouter.ai/api/v1", oninput: () => key.draw(),
  });
  const key = keyInput(old, data.secrets, () => host(url.value));
  const name = input("title", { value: old?.title ?? "", maxlength: "100" });
  const DOLLAR = "美元";
  const other = h("p", { class: "hint", role: "status" });
  const before = { unit: old?.unit ?? DOLLAR, cost: String(old?.daily_cost ?? 1) };
  const unit = input("unit", { value: before.unit, maxlength: "20", list: "units", oninput: () => unitChanged() });
  let refilled = false;
  const cost = input("daily_cost", { value: before.cost, inputmode: "decimal", oninput: () => { refilled = true; } });
  const unitChanged = () => {
    const now = unitName(unit.value);
    // 上限的数字是按原来的单位填的，不能就这样用在新单位上
    if (!refilled) cost.value = now === before.unit ? before.cost : "";
    fill(other, now !== before.unit && "按新的单位重新填一下最多花多少。",
      now !== DOLLAR && "许愿“一次花到 1 美元就停”的限制管不到别的单位：只限制写几次，和这里的上限。");
  };
  unitChanged();
  const calls = input("daily_calls", { value: old?.daily_calls ?? 1000, inputmode: "numeric" });
  const save = async () => {
    if (!url.value.trim()) throw invalid("先填接口地址");
    const [daily_cost, daily_calls] = [Number(cost.value), Number(calls.value)];
    if (!cost.value.trim() || !Number.isFinite(daily_cost)) {
      if (limitsBox) limitsBox.open = true;
      throw invalid("最多花多少要填数字，按现在的花费单位算");
    }
    if (!Number.isInteger(daily_calls)) throw invalid("最多请求几次要填整数");
    const chosen = key.choice();
    if (old?.local && remote(url.value)) {
      const mine = data.configs.filter((c) => c.service === old.id).map((c) => c.id);
      if (!(await askCloud(data.uses.filter((x) => mine.includes(x.config)), u(host(url.value))))) return;
    }
    const priced = Object.keys(old?.prices ?? {}).length;
    const change = !!old && unitName(unit.value) !== old.unit;
    if (priced > 0 && change && !(await confirm({
      title: "换花费单位？",
      body: h("p", {}, `按“${old.unit}”填过的单价（${priced} 个模型）会去掉，要重新填。以前花的仍按原来的单位统计。`), ok: "换单位",
    }))) return;
    // 名称还是原来的网站时，跟着新的地址变
    const same = old && name.value.trim() === host(old.base_url);
    await storing("set_model_service", {
      id: old?.id ?? null, key: chosen.key, change_unit: change,
      service: { title: same ? "" : name.value.trim(), base_url: url.value.trim(), secret: chosen.secret, unit: unit.value.trim(), daily_cost, daily_calls },
    }, "保存了");
    key.clear();
    saved(form);
    await done();
  };
  const limits = h("div", { class: "more" },
    !old && field("名称（可以不填）", name, "不填就用网站。"),
    field("花费单位", unit, "接口只报数字，不报单位，以你填的为准。不同单位分开统计，不换算。"),
    h("datalist", { id: "units" }, [DOLLAR, "人民币", "积分"].map((x) => h("option", { value: x }))), other,
    h("div", { class: "pair" },
      field("24 小时内最多花（按上面的单位）", cost, "对方报告多少算多少；它不报告时按单价估算，没有单价就只有次数管用。"),
      field("24 小时内最多请求（次）", calls)));
  const limitsBox = old ? null : h("details", {}, h("summary", {}, "名称、花费上限（24 小时 1 美元）"), limits);
  const form = h("form", { needs: "set_model_service", onsubmit: (e) => e.preventDefault(), oninput: (e) => e.currentTarget.setAttribute("data-changed", "") },
    field("接口地址", url, "兼容 OpenAI 格式的，在服务商的文档里找。本机的如 http://localhost:11434/v1。"),
    key.node,
    old && field("名称（可以不填）", name, "不填就用网站。"),
    limitsBox ?? limits,
    h("div", { class: "buttons" }, action(old || data.services.length ? "保存" : "下一步", save, { class: "primary", type: "submit" })));
  return form;
}

/** 写法不同的美元当成同一个；和核心的一样（models.rs 的 unit）。 */
function unitName(s) {
  const name = s.trim();
  return ["", "$", "us$", "usd", "美金", "美元"].includes(name.toLowerCase()) ? "美元" : name;
}

/** 不是本机和本地网络的。只用来提醒：能不能用由核心判断（models.rs 的 is_local）。 */
function remote(url) {
  let name;
  try {
    name = new URL(url.trim()).hostname;
  } catch {
    return false;
  }
  return !(/(^|\.)localhost$/.test(name) || /^(127|10|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(name)
    || name === "[::1]" || /^\[f[cd]/.test(name));
}

/** 粘贴新的、用密钥库里同一个网站的，或不用。只在保存时发出去，之后清空。 */
function keyInput(old, all, site) {
  let touched = false;
  const paste = input("key", { type: "password", autocomplete: "new-password", placeholder: "粘贴到这里", "aria-label": "粘贴密钥" });
  const pick = h("select", { name: "secret", "aria-label": "用哪条密钥", onchange: () => { touched = true; draw(); } });
  const told = h("span", { class: "hint" });
  const mine = () => (all.some((s) => s.id === old?.secret && s.send_to === site()) ? old.secret : null);
  function draw() {
    const match = all.filter((s) => s.send_to === site() && !s.address);
    const before = pick.value;
    fill(pick, h("option", { value: "paste" }, mine() ? "换一个新的密钥…" : "粘贴密钥"),
      match.map((s) => h("option", { value: s.id }, s.id === mine() ? `现在的密钥（${s.id}）` : `密钥库里的：${s.title}（${s.id}）`)),
      h("option", { value: "none" }, "不用密钥（本机的模型常常不需要）"));
    const wanted = touched ? before : mine() ?? (old && !old.secret ? "none" : match[0]?.id);
    pick.value = wanted ?? "paste";
    if (!pick.value) pick.value = "paste";
    paste.hidden = pick.value !== "paste";
    told.hidden = pick.value === "none";
    told.textContent = pick.value === "paste" ? "存进这台设备的密钥库，只会发给这个网站；保存后不再显示。" : "已经在这台设备的密钥库里，只会发给这个网站。";
  }
  draw();
  return {
    draw,
    node: h("div", { class: "field" }, h("span", { class: "label" }, "密钥（API key）"), h("div", { class: "secret" }, pick, paste), told),
    clear: () => { paste.value = ""; },
    choice() {
      if (pick.value === "none") return { secret: null, key: null };
      if (pick.value !== "paste") return { secret: pick.value, key: null };
      const value = paste.value.trim();
      if (!value) throw invalid("粘贴密钥，或选“不用密钥”");
      return { secret: mine(), key: value };
    },
  };
}

// ---------- 花费 ----------

function costs(data) {
  const { calls, costs: all } = costsOf(data.services);
  return [h("h1", {}, "花费"),
    h("p", { class: "lead" }, calls === 0 ? "24 小时内没有用过模型。" : [`24 小时内一共问了 ${calls} 次`, all.length > 0 && ["，花了", total(all)], "。"]),
    data.services.length > 0 && h("section", {}, h("h2", {}, "按模型服务"),
      h("ul", { class: "rows" }, data.services.map((s) => line({
        name: u(s.title), about: usage(s.usage), value: [`上限 ${s.daily_cost} `, u(s.unit)], href: page(`service/${s.id}`), label: `修改${s.title}`,
      }))),
      h("p", { class: "hint" }, "到了 24 小时的上限就不再请求；点开能改。")),
    data.configs.length > 0 && h("section", {}, h("h2", {}, "按模型配置"),
      h("ul", { class: "rows" }, data.configs.map((c) => line({
        name: u(c.title), href: page(`config/${c.id}`), label: `修改${c.title}`,
        about: usage(c.usage, !data.services.find((s) => s.id === c.service)?.prices?.[c.model]),
      })))),
    data.services.length === 0 && h("div", { class: "buttons" }, h("a", { class: "button", href: page() }, "去添加模型"))];
}

// ---------- 密钥 ----------

function secrets(data, redraw) {
  const row = (s) => h("div", { class: "resource" },
    h("div", { class: "app-main" },
      h("strong", {}, named(s.title, s.id)), s.missing && [" ", tag(["值不见了，要重新填", "bad"])],
      h("p", {}, s.address ? ["整个网址都是密钥，只会往 ", u(s.send_to), " 提交"] : ["只会发给 ", u(s.send_to)]),
      h("p", { class: "meta" }, s.mail ? h("span", {}, "是邮箱 ", u(s.mail), " 的授权码") : usedBy(s) ?? "没有用到")),
    // 授权码要登录试过才存，删了邮箱才删
    s.mail ? h("div", { class: "buttons" }, h("a", { class: "button", href: `#/mail/${encodeURIComponent(s.mail)}`, "aria-label": `去邮箱页改${s.title}` }, "去改")) : h("div", { class: "buttons" },
      action("换值", async () => {
        const value = input("new_value", { type: "password", autocomplete: "new-password", placeholder: s.address ? "粘贴完整的网址" : "粘贴到这里" });
        const yes = await confirm({
          title: `换掉“${s.title}”的值`,
          body: [h("p", {}, "用它的地方不用改，马上改用新的值。旧的值找不回来。"),
            s.address && h("p", {}, "换了网址就是换了地方：以前同意的不再算，会重新问你。"), field(s.address ? "新的网址" : "新的密钥", value)], ok: "换掉",
        });
        const pasted = value.value.trim();
        value.value = "";
        if (!yes) return;
        if (!pasted) throw invalid("没有填新的值，没有改");
        await storing("set_secret", { id: s.id, title: s.title, send_to: s.send_to, value: pasted }, "换好了");
        await redraw();
      }, { "aria-label": `换掉${s.title}的值`, needs: "set_secret" }),
      action("删除", async () => {
        const by = usedBy(s);
        const yes = await confirm({
          title: `删除密钥“${s.title}”？`,
          body: [by && h("div", { class: "risk" }, h("strong", {}, "正在用"), h("p", {}, by),
            h("p", {}, "删除后它们会失败，直到你重新选一条。")),
          h("p", {}, "删除后找不回来。在服务商那里它仍然有效；怀疑泄露了的话，要去那里作废。")],
          ok: "删除", danger: true,
        });
        if (!yes) return;
        await run("remove_secret", { id: s.id });
        await redraw();
      }, { class: "link bad", "aria-label": `删除${s.title}`, needs: "remove_secret" })));

  const site = input("send_to", { placeholder: "api.example.com" });
  const name = input("secret_title", { maxlength: "100" });
  const value = input("value", { type: "password", autocomplete: "new-password", placeholder: "粘贴到这里" });
  const where = field("只发给哪个网站", site);
  // 网站从粘贴的网址里取
  const whole = h("input", { type: "checkbox", name: "whole_address", onchange: () => {
    where.hidden = whole.checked;
    value.placeholder = whole.checked ? "粘贴完整的网址" : "粘贴到这里";
  } });
  const add = async () => {
    if (!value.value.trim()) throw invalid("还没有粘贴密钥");
    // 常有人贴来整个网址
    const address = whole.checked;
    const to = address ? host(value.value) : host(site.value) || site.value.trim();
    if (!to) throw invalid(address ? "这不是完整的网址，要从 https:// 开始粘贴" : "还没有填只发给哪个网站");
    const clear = handIn(site, name, value);
    await storing("set_secret", { title: name.value.trim() || `${to} 的${address ? "网址" : "密钥"}`, send_to: to, value: value.value.trim(), address });
    if (!clear()) saved(form);
    await redraw();
  };
  const form = h("form", { class: "more", needs: "set_secret", onsubmit: (e) => e.preventDefault(), oninput: (e) => e.currentTarget.setAttribute("data-changed", "") },
    h("p", { class: "hint" }, "模型和应用要用的密钥，在填接口或应用的设置时就会存进来，通常不用先加。"),
    h("label", { class: "check" }, whole, "整个网址都是密钥，如 Discord、Slack 的 webhook"),
    where, field("密钥", value), field("名称（可以不填）", name),
    h("div", { class: "buttons" }, action("添加", add, { type: "submit" })));
  return [h("h1", {}, "密钥"),
    data.secrets.length > 0 ? h("ul", { class: "rows" }, data.secrets.map((s) => h("li", {}, row(s)))) : h("p", { class: "lead" }, "还没有密钥。"),
    h("p", { class: "hint" }, "应用、历史和这个界面都只看得到名字。每条只会发给它登记的那个网站。"),
    h("details", {}, h("summary", {}, "添加密钥"), keep("secret", form)),
    // 还没存过密钥时，还没定下存在哪里
    data.store.place && h("section", {}, h("h2", {}, "存在哪里"), kept(data.store, redraw))];
}

function usedBy(s) {
  const parts = [
    s.services.length > 0 && ["模型服务 ", s.services.map((x, i) => [i > 0 && "、", u(x)])],
    s.used_by.length > 0 && ["应用 ", s.used_by.map((x, i) => [i > 0 && "、", h("a", { href: `#/app/${encodeURIComponent(x)}` }, u(x))])],
  ].filter(Boolean);
  return parts.length ? h("span", {}, "用在：", parts.map((x, i) => [i > 0 && "；", x])) : null;
}
