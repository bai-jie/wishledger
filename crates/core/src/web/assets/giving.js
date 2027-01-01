// 把密钥、模型服务给自己的另一台（docs/design/devices.md）：给的一台上选、确认、看给到没有；收的一台上看、同意；
// 移除了的设备手里还有哪些要换。
//
// 名称是别的设备上写的，只当文字显示。能不能给、同意算不算数都由核心定，这里只管问和显示；值从来不到页面上。

import { run } from "/api.js";
import { armed } from "/apps.js";
import { keeping, watching } from "/devices.js";
import { action, confirm, field, fill, h, message, refill, toast, u } from "/dom.js";
import { may } from "/guest.js";
import { icon } from "/icons.js";
import { storing } from "/secret.js";
import { time } from "/words.js";

const invalid = (text) => Object.assign(new Error(text), { code: "invalid" });
const ask = () => run("giving");
const back = (text = "看我的设备") => h("div", { class: "buttons" }, h("a", { class: "button", href: "#/devices" }, text));
const joined = (names) => names.map((n, i) => [i > 0 && "、", "“", u(n), "”"]);
const EXPOSED = "它帮忙连接，从外面连得到，被攻破的话密钥会一起丢。";

// ---------- “我的设备”里的几块 ----------

/** 别的设备要给这一台的，等用户看。 */
export function offered(all) {
  return all.length > 0 && h("section", {}, h("h2", {}, "要给这一台密钥的"),
    h("ul", { class: "rows" }, all.map((x) => h("li", {}, h("a", { class: "row need", href: `#/devices/gift-${x.device}` },
      h("span", { class: "tile" }, icon("devices")),
      h("span", { class: "row-main" }, h("strong", {}, "“", u(x.name), "”要给这一台 ", String(x.secrets.length + x.services.length + x.configs.length), " 样"), h("p", {}, time(x.time), "，十分钟内有效")),
      h("span", { class: "button primary", "aria-hidden": "true" }, "看看"))))));
}

/** 移除了的设备手里还有的：去网站上换掉。 */
export function toChange(all, redraw) {
  const lost = all.filter((x) => x.lost);
  return lost.length > 0 && h("section", {}, h("h2", {}, "要换掉的密钥"),
    h("p", {}, "移除设备不能把它手里的密钥删掉，它也可能又给了别的设备。到下面的网站作废旧的、换成新的，再点“换过了”。"),
    h("ul", { class: "rows" }, lost.map((x) => h("li", {}, h("div", { class: "row" },
      h("span", { class: "row-main" }, h("strong", {}, u(x.site)), h("p", {}, x.title && [u(x.title), "，"], history(x), "“", u(x.name), "”")),
      action("换过了", async () => {
        await run("forget_given", { device: x.device, secret: x.secret });
        await redraw(true);
      }))))));
}

const history = (x) => [time(x.time), x.stored ? "，给过" : "，可能给过"];

/** 一台设备那一页上的：去给它，和给过它什么。 */
export function giveIt(g, x) {
  const to = g?.to.find((t) => t.device === x.key);
  if (!to) return undefined;
  const now = g.giving.find((t) => t.device === x.key);
  const had = g.given.filter((t) => t.device === x.key && !t.lost);
  return h("section", {}, h("h2", {}, "给它密钥"),
    to.why_not ? h("p", { class: "hint" }, u(to.why_not), "。")
      : h("ul", { class: "rows" }, h("li", {}, h("a", { class: "row", href: `#/devices/give-${x.key}` },
        h("span", { class: "row-main" }, h("strong", {}, "把密钥、模型服务给它一份"), h("p", {}, now ? brief(now.now) : "选好以后，在它那边同意才给")), icon("next")))),
    had.length > 0 && [h("p", {}, "给过它的："), h("ul", { class: "rows" }, had.map((t) => h("li", {}, h("div", { class: "row" },
      h("span", { class: "row-main" }, h("strong", {}, u(t.title ?? t.site)),
        h("p", {}, t.title && [u(t.site), "，"], history(t), t.changed && "，后来在这一台上换过或删了"))))))]);
}

const brief = (now) => ({ telling: "正在告诉它", waiting: "等它那边同意", sending: "正在给它", given: "给到了", unknown: "可能已经给到", not_stored: "它说没有存下", void: "上一次没有给成" })[now.is];

// ---------- 给的一台 ----------

export async function give(root, key) {
  if (!may("give_secrets")) return away(root);
  let picking;
  const page = watching(root, (g) => {
    const to = g.to.find((t) => t.device === key);
    if (!to || to.why_not) return fill(root, h("h1", {}, "不能给这一台"), h("p", {}, to ? [u(to.why_not), "。"] : "不认得这台设备，可能已经移除。"), back());
    const now = g.giving.find((t) => t.device === key);
    const busy = now && ["telling", "waiting", "sending"].includes(now.now.is);
    if (busy) picking = undefined;
    else picking ??= choosing(g, to, () => page.look(true));
    refill(root, h("h1", {}, "把密钥给“", u(to.name), "”"),
      now && progress(now, () => page.look(true)),
      !busy && picking);
  }, ask);
  await page.look();
  return { title: "给它密钥", stop: page.stop };
}

/** 正在给的那一份到了哪一步。 */
function progress(x, redraw) {
  const names = joined(x.titles);
  const say = {
    telling: ["正在告诉它", "密钥还没有离开这一台。"],
    waiting: ["等它那边同意", ["到“", u(x.name), "”上打开“我的设备”，看过再点同意。十分钟内有效，同意以前密钥不离开这一台。"]],
    sending: ["正在给它", "它同意了，正在等它说存好了。"],
    given: ["给到了", "它说存好了。以后两边各改各的。"],
    unknown: ["可能已经给到", "没有听到它的答复，所以不再发。连上以后会问它存好了没有。"],
    not_stored: ["它说没有存下", "但密钥已经发到过那台，按可能给过记着。要的话再给一次。"],
    void: ["没有给", [u(x.now.why ?? ""), "。密钥没有离开这一台。"]],
  }[x.now.is];
  const bad = ["unknown", "not_stored", "void"].includes(x.now.is);
  return h("div", { class: bad ? "attention" : "resource", role: "status" }, h("div", { class: "app-main" }, h("strong", {}, say[0]), h("p", {}, say[1]), h("p", { class: "hint" }, names)),
    x.now.is === "waiting" && h("div", { class: "buttons" }, action("不给了", async () => {
      await run("stop_giving", { device: x.device });
      await redraw();
    })));
}

function choosing(g, to, redraw) {
  const boxes = new Map();
  /** 勾一样，它要用的一起勾上；去掉一样，用它的一起去掉。 */
  const box = (kind, x, needs, say) => {
    const id = `${kind} ${x.id}`;
    const e = h("input", { type: "checkbox", name: id, onchange: () => follow(id) });
    boxes.set(id, { e, needs, kind, x });
    return h("label", { class: "check" }, e, h("span", {}, h("strong", {}, u(x.title)), say && h("span", { class: "hint" }, "　", say)));
  };
  const follow = (id) => {
    const { e, needs } = boxes.get(id);
    if (e.checked && needs && boxes.has(needs) && !boxes.get(needs).e.checked) {
      boxes.get(needs).e.checked = true;
      follow(needs);
    }
    if (!e.checked) {
      for (const [other, b] of boxes) {
        if (b.needs === id && b.e.checked) {
          b.e.checked = false;
          follow(other);
        }
      }
    }
  };
  const secrets = g.secrets.map((s) => box("secrets", s, undefined, ["只发给 ", u(s.site)]));
  const models = g.services.map((s) => h("div", { class: "terms" },
    box("services", s, s.secret && `secrets ${s.secret}`, s.local ? "在这台电脑或本地网络里，那台多半用不了" : u(s.base_url)),
    g.configs.filter((c) => c.service === s.id).map((c) => box("configs", c, `services ${s.id}`, u(c.model)))));
  if (boxes.size === 0) return h("div", {}, h("p", {}, "这一台还没有能给的密钥、模型服务。整个网址都是密钥的、邮箱的授权码还不能给。"), back());
  const send = async () => {
    const picked = [...boxes.values()].filter((b) => b.e.checked);
    if (picked.length === 0) throw invalid("先选要给什么");
    const of = (kind) => picked.filter((b) => b.kind === kind).map((b) => b.x);
    const yes = await confirm({ title: ["把这些给“", u(to.name), "”？"], ok: "给它", danger: true,
      check: to.exposed && `${EXPOSED}我知道，还是给它`,
      body: [h("ul", {}, of("secrets").map((s) => h("li", {}, "密钥“", u(s.title), "”，用在 ", u(s.site))),
        of("services").map((s) => h("li", {}, "模型服务“", u(s.title), "”，", u(s.base_url))),
        of("configs").map((c) => h("li", {}, "模型配置“", u(c.title), "”，", u(c.model)))),
      h("p", {}, "给出去就收不回来：以后移除那台，也要到网站上把密钥换掉。"),
      h("p", {}, "到那台上同意以后才给。")] });
    if (!yes) return;
    const ids = (kind) => of(kind).map((x) => x.id);
    try {
      await run("give_secrets", { device: to.device, secrets: ids("secrets"), services: ids("services"), configs: ids("configs"), exposed: to.exposed });
      k.form.removeAttribute("data-changed");
    } finally {
      await redraw();
    }
  };
  const k = keeping("give", {},
    h("p", {}, "给它一份，不是同步：以后两边各改各的。应用的权限、规则都不跟着过去。"),
    to.exposed && h("p", { class: "warning" }, EXPOSED),
    secrets.length > 0 && h("fieldset", { class: "terms" }, h("legend", {}, "密钥"), secrets),
    models.length > 0 && h("fieldset", { class: "terms" }, h("legend", {}, "模型服务和配置"), models),
    h("p", { class: "hint" }, "整个网址都是密钥的、邮箱的授权码还不能给，所以没有列出来。"),
    h("div", { class: "buttons" }, action("给它", send, { class: "primary" }, "正在告诉它…")));
  return k.box;
}

// ---------- 收的一台 ----------

export async function take(root, key) {
  if (!may("take_secrets")) return away(root);
  /** 点了同意、没有成的原因：那时这一份可能已经不在了。 */
  let problem;
  /** 我们这边点了同意，等着结果。 */
  let busy = false;
  const page = watching(root, (g) => {
    const x = g.offered.find((o) => o.device === key);
    const why = problem && h("div", { class: "attention", role: "alert" }, h("strong", {}, "没有收下"), h("p", {}, u(problem)));
    if (busy && (!x || x.taking)) return refill(root, h("h1", {}, "正在收"), h("p", { class: "loading", role: "status" }, "正在等那台给过来、存好，最多一分钟…"));
    if (!x) return fill(root, h("h1", {}, "没有在等的了"), why ?? h("p", {}, "过了十分钟、那台取消了，或已经收下。要的话，在那台上重新给一次。"), back());
    if (x.taking) return refill(root, h("h1", {}, "正在收"), h("p", { class: "loading", role: "status" }, "已经同意，正在等那台给过来…"));
    const form = taking(x, async (c) => {
      busy = true;
      problem = undefined;
      try {
        await storing("take_secrets", c, "收下了");
        location.hash = "#/resources";
      } catch (e) {
        problem = message(e);
      } finally {
        busy = false;
        await page.look(true);
      }
    });
    const strange = x.services.filter((s) => !s.usual);
    refill(root, h("h1", {}, "收下“", u(x.name), "”给的吗？"),
      why,
      h("p", {}, time(x.time), "，“", u(x.name), "”上有人点了要给这一台。不是你做的，就不要同意，再去看看那台是不是在你手里。"),
      strange.length > 0 && h("div", { class: "risk" }, h("strong", {}, "以后你的内容会发到这个地址"),
        strange.map((s) => h("p", {}, u(s.base_url), s.local && "（那台自己或它的本地网络，这一台多半用不了）")),
        h("p", {}, "用这个模型服务时，应用和许愿的内容都发到那里。它不是常见的几家，不认得就不要收。")),
      form,
      h("p", { class: "hint" }, "收下的密钥，哪个应用都还不能用；要用时再到那个应用里选。",
        g.store.place === "file" && "这一台把密钥存成明文，只有你的账号能读。"));
  }, ask);
  await page.look();
  return { title: "收下密钥", stop: page.stop };
}

/** 收不收、怎么收一样。`ways`：`[值, 字, 选了才显示的]`；第一种是先选上的。 */
function way(name, title, about, ways) {
  let now = ways[0][0];
  const more = h("div", { class: "more", "aria-live": "polite" });
  const say = () => fill(more, ways.find(([v]) => v === now)[2]);
  const box = h("fieldset", { class: "terms" }, h("legend", {}, title), about,
    ways.map(([v, text], i) => h("label", { class: "check" },
      h("input", { type: "radio", name, value: v, checked: i === 0, onchange: () => { now = v; say(); } }), h("span", {}, text))), more);
  say();
  return { box, value: () => now };
}

function taking(x, done) {
  const input = (name, value, props) => h("input", { name, value, autocomplete: "off", ...props });
  const secrets = x.secrets.map((s, i) => {
    const title = input(`secret-title-${i}`, s.same.some((o) => o.title === s.title) ? `${s.title} 2` : s.title, { maxlength: 100 });
    const fresh = field("叫什么", title);
    const users = (o) => o.apps.length + o.services.length === 0 ? h("p", { class: "hint" }, "现在没有应用在用它。")
      : h("p", { class: "warning" }, "现在在用它的也会改用新的：", joined([...o.apps, ...o.services]), "。");
    const ways = s.same.length > 0
      ? [["skip", "不收"], ...s.same.map((o) => [`old ${o.id}`, ["换掉这一台的“", u(o.title), "”"], users(o)]), ["new", "另起名，两条都留着", fresh]]
      : [["new", "收下", fresh], ["skip", "不收"]];
    const w = way(`secret-${i}`, ["密钥“", u(s.title), "”"],
      [h("p", {}, "只会发给 ", h("strong", {}, u(s.site))), s.same.length > 0 && h("p", { class: "hint" }, "这一台已经有同一个网站的。")], ways);
    return { box: w.box, value: () => {
      const v = w.value();
      if (v === "skip") return [];
      return [v === "new" ? { item: i, replace: null, title: title.value } : { item: i, replace: v.slice(4), title: "" }];
    } };
  });
  const services = x.services.map((s, i) => {
    const title = input(`service-title-${i}`, s.same ? `${s.title} 2` : s.title, { maxlength: 100 });
    const cost = input(`service-cost-${i}`, s.daily_cost, { inputmode: "decimal" });
    const calls = input(`service-calls-${i}`, s.daily_calls, { inputmode: "numeric" });
    const fresh = [field("叫什么", title), field(["每天最多花多少（", u(s.unit), "）"], cost, "由这一台自己定，和那台各算各的。"), field("每天最多请求几次", calls)];
    const w = way(`service-${i}`, ["模型服务“", u(s.title), "”"],
      h("p", {}, "内容会发到 ", h("strong", {}, u(s.base_url)), s.prices > 0 && `，带着 ${s.prices} 个模型的单价`),
      s.same ? [["skip", "不收"], ["old", ["用这一台已经有的“", u(s.same.title), "”，它的上限不变"]], ["new", "另起名，两个都留着", fresh]]
        : [["new", "收下", fresh], ["skip", "不收"]]);
    return { box: w.box, value: () => {
      const v = w.value();
      if (v === "skip") return [];
      const [daily_cost, daily_calls] = [Number(cost.value), Number(calls.value)];
      if (!cost.value.trim() || !Number.isFinite(daily_cost)) throw invalid("每天最多花多少要填一个数");
      if (!Number.isInteger(daily_calls)) throw invalid("每天最多请求几次要填整数");
      return [{ item: i, existing: v === "old" ? s.same.id : null, title: v === "old" ? "" : title.value, daily_cost, daily_calls }];
    } };
  });
  const configs = x.configs.map((c, i) => {
    const box = h("input", { type: "checkbox", name: `config-${i}`, checked: !x.services[c.service].same });
    const params = Object.keys(c.params).length > 0 && [h("br"), h("span", { class: "hint" }, u(JSON.stringify(c.params)))];
    return { box: h("label", { class: "check" }, box, h("span", {}, h("strong", {}, u(c.title)), "，", u(c.model), params)), on: () => box.checked };
  });
  const byDefault = h("input", { type: "checkbox", name: "default", checked: true });
  const which = h("select", { name: "which-default", "aria-label": "默认用哪一套" }, x.configs.map((c, i) => h("option", { value: i }, c.title)));
  const agree = async () => {
    const wanted = configs.flatMap((c, i) => (c.on() ? [i] : []));
    const c = { device: x.device, checksum: x.checksum, secrets: secrets.flatMap((s) => s.value()), services: services.flatMap((s) => s.value()), configs: wanted, default: null };
    if (x.can_be_default && byDefault.checked && wanted.length > 0) c.default = x.configs.length > 1 ? Number(which.value) : wanted[0];
    await done(c);
  };
  const k = keeping(`gift-${x.checksum}`, { class: "gift" }, secrets.map((s) => s.box), services.map((s) => s.box),
    configs.length > 0 && h("fieldset", { class: "terms" }, h("legend", {}, "模型配置"), configs.map((c) => c.box)),
    x.can_be_default && configs.length > 0 && h("label", { class: "check" }, byDefault, h("span", {}, "设成默认模型：这一台还没有别的模型，许愿、解释和应用都会用它")),
    x.can_be_default && configs.length > 1 && which,
    h("div", { class: "buttons" }, armed(action("同意收下", agree, { class: "approve" }, "正在等那台给过来…")),
      action("都不要", async () => {
        await run("decline_secrets", { device: x.device, checksum: x.checksum });
        toast("没有收");
        location.hash = "#/devices";
      }, { class: "reject" })));
  return k.box;
}

function away(root) {
  fill(root, h("h1", {}, "给密钥"), h("p", {}, "密钥只能在那台设备上给、收，不能从别的设备做。"));
  return { title: "给密钥" };
}
