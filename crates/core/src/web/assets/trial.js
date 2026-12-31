// 试问：用账本里记下的同样的输入，换个模型或参数再问，和原来的回答并排比较。

import { ApiError, run } from "/api.js";
import { action, block, button, field, fill, h, inlineOrBlock, message, toast, u } from "/dom.js";
import { may } from "/guest.js";
import { turnOn } from "/contents.js";
import { doing, follow, set } from "/progress.js";
import { askCloud, effort, place } from "/resources.js";
import { exactMoney, tag, time } from "/words.js";

const MAX = 3;
const same = (a, b) => JSON.stringify(params(a)) === JSON.stringify(params(b));

/** 换个写法不算不同：按固定的顺序，没写的去掉。 */
const params = (p) => [p?.effort ?? "", p?.temperature ?? "", p?.top_p ?? "", Object.entries(p?.other ?? {}).sort()];

/** 时间线里一次问模型下面的入口，点了才展开。 */
export function trying(o) {
  if (!may("trial_info")) return null;
  const body = h("div", { class: "trial", hidden: true });
  const open = action(o.trials > 0 ? `换个模型试试（试过 ${o.trials} 次）` : "换个模型试试", async () => {
    if (!body.hidden) {
      body.hidden = true;
      return;
    }
    fill(body, await panel(o.request_id, o.records_input === false));
    body.hidden = false;
  }, {}, "正在读取…");
  return h("div", { class: "trial-open" }, open, body);
}

/** 先取试问的标识，再取要显示的配置：中间改过的话，发出去时会对不上，不会反过来。 */
async function load(request) {
  const info = await run("trial_info", { request });
  return { info, data: await run("models") };
}

/** `above`：上面已经有打开记录的开关。 */
async function panel(request, above) {
  const { info, data } = await load(request);
  const answers = h("div", { class: "trial-answers" });
  const cards = new Map();
  const show = (t) => {
    const node = answer(t, { data, info, use, refresh });
    cards.set(t.id, node);
    return node;
  };
  const use = data.uses.find((x) => x.key === `app:${info.app}/${info.use}`)?.title ?? "这个用途";
  /** 只换已经有回答的；还在等的和上面填的都不动。 */
  const refresh = (fresh, focus) => {
    for (const t of fresh.trials) {
      const old = cards.get(t.id);
      if (old) old.replaceWith(show(t));
    }
    cards.get(focus)?.focus();
  };
  fill(answers, show({ ...info.original, original: true }), info.trials.map(show));
  if (info.problem) {
    return [h("p", {}, info.problem, "。"),
      info.turn_on && !above && turnOn(info.app, "这个应用"),
    info.trials.length > 0 && answers];
  }
  if (data.configs.length === 0) {
    return h("p", {}, "还没有模型配置，", h("a", { href: "#/resources" }, "先添加一套"), "。");
  }
  const form = h("div", {});
  const open = (now, said) => fill(form, chooser(now, answers, show, said, async () => {
    open(await load(request), "模型配置或模型服务刚才改过，已经换成现在的，请看过再发。");
  }));
  open({ info, data });
  return [form, answers];
}

/**
 * 选一到三套，发出去，各自答完各自显示。
 * `said`：先告诉用户的话。`stale`：看过之后配置改了，要换成现在的。
 */
function chooser({ info, data }, answers, show, said, stale) {
  const now = data.uses.find((x) => x.key === `app:${info.app}/${info.use}`)?.config;
  const rows = [];
  const list = h("div", { class: "trial-choices" });
  const where = h("p", {});
  const more = button("再加一套", () => { add(); if (more.hidden) rows.at(-1).focus(); }, { class: "link" });
  const waiting = h("div", { class: "buttons" });
  const notice = h("div", { role: "status" }, said && h("p", { class: "warning" }, said));

  /** 只改说明，不动正在用的控件：重画会丢掉焦点。 */
  const changed = () => {
    for (const r of rows) r.alone(rows.length === 1);
    more.hidden = rows.length >= MAX;
    const used = [...new Set(rows.map((r) => r.config().service))]
      .map((id) => data.services.find((s) => s.id === id)).filter(Boolean);
    fill(where, "点了会把那次的要求和内容", h("strong", {}, `（约 ${info.tokens} 个词元）`), "发给 ",
      used.map((s, i) => [i > 0 && "、", h("strong", {}, place(s)), s.local && "（在本机或本地网络）"]),
      "。花费算进它每天的上限。");
  };
  const add = () => {
    const taken = [now, ...rows.map((r) => r.config().id)];
    const next = data.configs.find((c) => !taken.includes(c.id)) ?? data.configs.find((c) => c.id === now) ?? data.configs[0];
    const row = choice(info, data, next.id, changed, () => {
      rows.splice(rows.indexOf(row), 1);
      row.node.remove();
      changed();
      rows.at(-1).focus();
    });
    rows.push(row);
    list.append(row.node);
    changed();
  };
  add();

  const send = action("发出去试试", async () => {
    const asks = rows.map((r) => ({ config: r.config().id, params: r.params(), digest: r.digest() }));
    fill(notice);
    let cancelled = false;
    const stop = action("不等了", async () => {
      cancelled = true;
      // 刚发出去的可能还没到，取消不到它：停到都有结果为止
      while (answering.size > 0) {
        await run("cancel_trials", { request: info.request });
        await new Promise((done) => { setTimeout(done, 300); });
      }
    }, {}, "正在停下…");
    fill(waiting, stop, h("span", { class: "hint" }, "已经发出去的，对方可能照样收费。"));
    let changedSince = false;
    /** 还在答的：每套的说明写在哪里。 */
    const answering = new Map();
    const unfollow = follow(() => run("trial_progress", { request: info.request }), (all) => {
      const left = [...answering];
      for (const p of all) {
        const i = left.findIndex(([a]) => a.config === p.config && same(a.params, p.params));
        if (i >= 0) set(left.splice(i, 1)[0][1], doing(p.answer));
      }
    });
    try {
      await Promise.all(asks.map(async (a) => {
        const c = data.configs.find((x) => x.id === a.config);
        const said = h("p", { class: "loading" }, "正在等它回答…");
        const box = h("section", { class: "trial-answer", "aria-busy": "true" }, h("h3", {}, u(c.title)), said);
        answering.set(a, said);
        answers.append(box);
        try {
          box.replaceWith(show(await run("run_trial", { request: info.request, ...a })));
        } catch (e) {
          changedSince ||= e.code === "stale";
          box.removeAttribute("aria-busy");
          fill(box, h("h3", {}, u(c.title)), h("p", { class: "error-text" }, message(e)));
        } finally {
          answering.delete(a);
        }
      }));
    } finally {
      unfollow();
      fill(waiting);
    }
    if (changedSince) await stale();
    else fill(notice, h("p", { class: "hint" }, cancelled ? "你取消了，没有答完的不再等。" : "都有结果了。"));
  }, { class: "primary" }, "正在等回答，可以先看先到的…");

  return h("section", { class: "trial-form", "aria-label": "换个模型试试" },
    h("p", {}, "用那次记下的同样的输入再问，只作比较：不会重做应用后面的操作，也不改它的数据。"),
    list, h("div", { class: "buttons" }, more), where, h("div", { class: "buttons" }, send), waiting, notice);
}

/** 一套：选配置，可以临时改两个参数。 */
function choice(info, data, first, changed, remove) {
  const pick = h("select", { name: "trial-config", onchange: () => { reset(); changed(); } },
    data.configs.map((c) => h("option", { value: c.id }, c.title === c.model ? c.title : `${c.title}（${c.model}）`)));
  pick.value = first;
  const config = () => data.configs.find((c) => c.id === pick.value);
  const cost = h("p", { class: "hint" });
  const level = h("div", {});
  const temperature = h("input", { name: "trial-temperature", inputmode: "decimal", autocomplete: "off", placeholder: "由模型服务决定" });
  let chosen = "";
  const typed = () => {
    const i = h("input", { name: "trial-effort", autocomplete: "off", spellcheck: "false", placeholder: "由模型服务决定", value: chosen, oninput: () => { chosen = i.value.trim(); } });
    return field("思考强度", i, "如 none、low、high。");
  };
  const details = h("details", { ontoggle: () => details.open && efforts() }, h("summary", {}, "临时改参数"),
    h("div", { class: "pair" }, level, field("temperature", temperature, "0 到 2：越低越稳定。")));

  /** 展开时才问模型服务支持哪些思考强度；问不到就自己填。 */
  async function efforts() {
    const c = config();
    fill(level, typed());
    const all = await run("list_models", { service: c.service }).catch(() => []);
    const known = all.find((m) => m.id === c.model)?.efforts;
    // 正在填就不换掉它
    if (config() !== c || !known?.length || level.contains(document.activeElement)) return;
    const options = chosen && !known.includes(chosen) ? [chosen, ...known] : known;
    const s = h("select", { name: "trial-effort", onchange: () => { chosen = s.value; } },
      h("option", { value: "" }, "由模型服务决定"), options.map((e) => h("option", { value: e }, effort(e))));
    s.value = chosen;
    fill(level, field("思考强度", s));
  }
  function reset() {
    const c = config();
    chosen = c.params.effort ?? "";
    temperature.value = c.params.temperature ?? "";
    details.open = false;
    const x = info.choices.find((y) => y.config === c.id)?.cost;
    fill(cost, x ? ["这一套", exactMoney(x), x.partial ? "，只算了发出去的" : "，按回答和原来差不多长算；想得多会更贵"]
      : "这一套没有填单价，不知道要花多少");
  }
  reset();
  const drop = button("去掉", () => remove(self), { class: "link" });
  const self = {
    node: h("div", { class: "trial-choice" }, field("模型配置", pick), drop, cost, details),
    config,
    digest: () => info.choices.find((y) => y.config === pick.value)?.digest ?? "",
    focus: () => pick.focus(),
    alone: (yes) => { drop.hidden = yes; },
    /** 和那套配置一样时不带，免得看起来像改过。 */
    params() {
      const p = { ...config().params };
      delete p.effort;
      delete p.temperature;
      if (chosen) p.effort = chosen;
      if (temperature.value.trim()) {
        p.temperature = Number(temperature.value);
        if (!Number.isFinite(p.temperature)) throw new ApiError("invalid", "temperature 要填数字");
      }
      return same(p, config().params) ? null : p;
    },
  };
  return self;
}

const FORMAT = { true: ["符合要求的格式", "on"], false: ["不符合要求的格式", "bad"] };

/** 一个回答。原来的在最前。能不能换用、换了会怎样，由核心给出（`adopt`）。 */
function answer(t, { data, info, use, refresh }) {
  const w = t.with;
  const p = w?.params ?? {};
  const said = [p.effort && ["思考强度 ", u(effort(p.effort))], p.temperature !== undefined && `temperature ${p.temperature}`].filter(Boolean);
  const a = t.adopt;
  const adopt = async () => {
    // 先问：以前只留在本机的，换了会发到云端
    if (a.leaves_local && !(await askCloud([{ key: "/", title: use, app: info.app }], u(a.to)))) return;
    let fresh;
    try {
      fresh = await run("use_trial", { trial: t.id, digest: a.digest });
    } catch (e) {
      if (e.code !== "stale") throw e;
      toast(message(e));
      refresh(await run("trial_info", { request: info.request }), t.id);
      return;
    }
    toast(`“${use}”以后用${a.saves ? "新存的一套" : `“${w.title}”`}`);
    refresh(fresh, t.id);
  };
  return h("section", { class: "trial-answer", tabindex: "-1" },
    h("h3", {}, t.original ? "原来的回答" : w ? u(w.title) : "试过的一套", " ", a?.current && tag(["现在用的", "on"])),
    h("p", { class: "meta" }, h("span", {}, time(t.time)), t.model && h("span", {}, u(t.model, "id")), t.service && h("span", {}, "发给 ", u(t.service)),
      said.map((x) => h("span", {}, x)), t.changed && h("span", {}, "临时改了参数")),
    h("dl", { class: "facts" },
      t.ms > 0 && [h("dt", {}, "用时"), h("dd", {}, `${(t.ms / 1000).toFixed(1)} 秒`)],
      t.input_tokens + t.output_tokens > 0 && [h("dt", {}, "词元"), h("dd", {}, `输入 ${t.input_tokens}、输出 ${t.output_tokens}`)],
      h("dt", {}, "花费"), h("dd", {}, t.cost ? exactMoney(t.cost) : "不知道")),
    t.format !== null && h("p", {}, tag(FORMAT[t.format])),
    t.failed && h("div", { class: "error-text" }, t.error ? inlineOrBlock(t.error) : "没有答成"),
    t.text !== null && block(t.text, { max: 60 }),
    t.missing && h("p", { class: "erased" }, t.missing),
    a && !a.current && action("以后就用它", adopt, { title: `“${use}”以后用这一套` }, "正在换…"),
    w && !data.services.some((s) => s.id === w.service) && h("p", { class: "hint" }, "这个模型服务已经删除。"));
}
