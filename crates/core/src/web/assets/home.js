// 首页：要你处理的在最上面；输入框既找应用又能许愿；常用的是卡片，其余是列表。
// 每个区块是一个函数，返回一个元素，有哪些、什么顺序由外观决定。要你处理的不在里面：它总在最上面。

import { onPhone, run } from "/api.js";
import { button, feel, h, fill, toast, turns, u } from "/dom.js";
import { ease } from "/effects.js";
import * as elsewhere from "/elsewhere.js";
import { may } from "/guest.js";
import { icon, tile, hue } from "/icons.js";
import { arrange as setPinned, isPinned, look, pin, sorted, watch } from "/look.js";
import { carry as restyle, choice } from "/looks.js";
import { placeOf } from "/nav.js";
import { mini } from "/widgets.js";
import { samples } from "/samples.js";
import { importing } from "/saved.js";
import { nextStep, saidOrDid, time } from "/words.js";
import { carry } from "/wish.js";

/** 常用的放几张卡片；宽屏多放一行。 */
const CARDS = () => (matchMedia("(min-width: 761px)").matches ? 6 : 4);
/** 应用比这还少时，全部都是卡片，不分两处。 */
const FEW = 5;

const page = (app) => `#/app/${encodeURIComponent(app)}`;
const short = (text, max = 160) => text.split("\n")[0].slice(0, max);

export async function show(root, { shared }) {
  let data;
  let seen;
  const begin = turns();
  let arranging = false;
  /** 重画之后还开着 */
  const file = importing();
  /** 正在输入的，重画时不能丢 */
  const text = h("input", {
    type: "search", name: "ask", maxlength: "2000", autocomplete: "off", enterkeyhint: "go", role: "combobox",
    "aria-label": "找应用，或说说想要什么", placeholder: "找应用，或说说想要什么", "aria-controls": "found", "aria-expanded": "false",
  });
  /** 第一次打开时挑一个样子；重画时不能丢 */
  const first = await choice();
  const found = h("div", { id: "found", class: "found", hidden: true });

  const wish = () => {
    const said = text.value.trim();
    if (said) carry("", said);
    else location.hash = "#/wish";
  };
  /** 名称、说明、ID 里都有这些字的；名称里就有的在前。 */
  function matches(all) {
    const words = text.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (words.length === 0) return [];
    const has = (s) => words.every((w) => s.toLowerCase().includes(w));
    const first = all.filter((a) => has(a.name));
    return [...first, ...all.filter((a) => !first.includes(a) && has(`${a.name} ${a.description} ${a.app ?? a.id}`))];
  }
  const mine = () => matches(sorted(data.apps));
  /** 现成的里还没装的。 */
  const ready = () => matches(shared.samples.filter((s) => !data.apps.some((a) => a.app === s.id)));
  const about = (s) => `#/sample/${encodeURIComponent(s.id)}`;
  function find() {
    const said = text.value.trim();
    found.hidden = !said;
    text.setAttribute("aria-expanded", String(!!said));
    // 一次最多列这么多，免得把整页推走
    fill(found, said && h("ul", { class: "rows" }, mine().slice(0, 6).map((a) => h("li", {}, row(a))),
      ready().slice(0, 3).map((s) => h("li", {}, h("a", { class: "row", href: about(s) }, tile(s),
        h("span", { class: "row-main" }, h("strong", {}, s.name), h("p", {}, h("span", { class: "tag plain" }, "现成的，还没安装"), " ", s.description))))),
      h("li", {}, h("a", { class: "row found-wish", href: "#/wish", onclick: (e) => { e.preventDefault(); wish(); } },
        h("span", { class: "tile" }, icon("wish")),
        h("span", { class: "row-main" }, h("strong", {}, "许愿：做一个这样的应用"), h("p", {}, u(short(said)))))),
      h("li", {}, h("a", { class: "row", href: "#/look", onclick: (e) => { e.preventDefault(); restyle(said); } },
        h("span", { class: "tile" }, icon("look")),
        h("span", { class: "row-main" }, h("strong", {}, "换 wishledger 的样子"), h("p", {}, "颜色、字号、首页怎么排"))))));
  }
  text.addEventListener("input", find);

  const blocks = {
    ask: () => h("form", {
      class: "ask", role: "search",
      onsubmit: (e) => {
        e.preventDefault();
        const [[a], [s]] = [mine(), ready()];
        if (a) location.hash = placeOf(a);
        else if (s) location.hash = about(s);
        else wish();
      },
    }, h("div", { class: "ask-box" }, icon("search"), text, h("button", { type: "submit", class: "primary round", "aria-label": "打开找到的，或许愿" }, icon("up"))), found),

    pinned: () => {
      const { cards } = split();
      return cards.length > 0 && h("section", { "aria-labelledby": "usual" },
        heading("usual", split().rest.length > 0 ? "常用" : "应用", split().rest.length === 0 && tools()),
        h("ul", { class: "app-cards", "data-columns": look().columns || undefined },
          cards.map((a) => h("li", { class: look().large.includes(a.app) && "large" }, cardOf(a)))));
    },

    all: () => {
      const { rest } = split();
      return rest.length > 0 && h("section", { "aria-labelledby": "all" }, heading("all", "全部", tools()),
        look().layout === "icons" && !arranging
          ? h("ul", { class: "app-icons" }, rest.map((a) => h("li", {}, h("a", { href: placeOf(a), "data-app": a.app },
            marked(a, "big"), u(a.name)))))
          : h("ul", { class: "rows app-rows" }, rest.map((a) => h("li", {}, arranging ? arrange(a) : row(a)))));
    },

    recent: () => recent(),
  };

  /** 哪些放卡片，哪些放下面。 */
  function split() {
    const all = sorted(data.apps);
    if (arranging || look().layout !== "cards" || !look().sections.includes("pinned")) return { cards: [], rest: all };
    if (all.length <= FEW) return { cards: all, rest: [] };
    const known = all.filter((a) => isPinned(a.app) || look().used.includes(a.app));
    const cards = known.slice(0, Math.max(CARDS(), Math.min(look().pinned.length, 8)));
    return { cards, rest: all.filter((a) => !cards.includes(a)) };
  }

  const heading = (id, title, more) => h("div", { class: "heading" }, h("h2", { id }, title), more);
  const tools = () => (arranging
    ? button("整理好了", () => { arranging = false; draw(true); }, { class: "quiet", "data-done": "" })
    : h("div", { class: "tools" },
      button("整理", () => { arranging = true; draw(true); }, { class: "quiet" }),
      h("a", { class: "button quiet round", href: "#/look", "aria-label": "换外观" }, icon("look"))));

  /** 整理时的一行：固定，固定了的可以往前往后移。 */
  function arrange(a) {
    const at = look().pinned.indexOf(a.app);
    const change = (f) => async () => {
      try {
        await f();
        await draw(true);
        root.querySelector(`[data-arrange="${CSS.escape(a.app)}"]`)?.focus();
      } catch (e) {
        toast(e.message);
      }
    };
    const move = (by) => change(() => {
      // 画好以后可能又动过别的，按现在的位置算
      const here = look().pinned.indexOf(a.app);
      const pinned = look().pinned.filter((x) => x !== a.app);
      pinned.splice(Math.max(0, here + by), 0, a.app);
      return setPinned(pinned);
    });
    const arrow = (by, sign, name) => button(icon(sign), move(by), {
      class: "quiet round", "aria-label": `${name}：${a.name}`, disabled: at + by < 0 || at + by >= look().pinned.length,
    });
    return h("div", { class: "row" }, tile(a), h("div", { class: "row-main" }, h("strong", {}, u(a.name))),
      at >= 0 && [arrow(-1, "up", "往前移"), arrow(1, "down", "往后移")],
      button(at >= 0 ? "取消固定" : "固定", change(() => pin(a.app, at < 0)), { "data-arrange": a.app, "aria-label": `${at >= 0 ? "取消固定" : "固定"}${a.name}` }));
  }

  // ---------- 一个应用 ----------

  const waiting = (a) => shared.approvals.filter((p) => p.app === a.app).length;
  const troubled = (a) => waiting(a) > 0 || a.status === "paused" || a.failures > 0 || !!a.next_step;
  const marked = (a, size) => h("span", { class: "marked" }, tile(a, size),
    troubled(a) && [h("span", { class: "dot", "aria-hidden": "true" }), h("span", { class: "vh" }, "要你处理：")]);

  /**
   * 不点开就看得到的：`glance` 是应用自己说的最要紧的一条，`small` 是说明。
   * 应用给了要点就用它；没有就用下次什么时候、最近做了什么。
   */
  function brief(a) {
    const last = data.last.get(a.app);
    if (waiting(a) > 0) return { small: "等你批准" };
    if (a.next_step) return { small: a.active ? "有新版本" : `还没启用，下一步：${nextStep[a.next_step]}` };
    if (a.status === "paused") return { small: "停下来了，等你看看" };
    if (a.status === "disabled") return { small: "停用了" };
    if (a.failures > 0) return { small: `连续失败 ${a.failures} 次` };
    const did = last && !last.erased && saidOrDid(last);
    return { glance: a.glance, did, when: last && time(last.time), next: a.next_run && time(a.next_run), small: did ? "" : short(a.description) };
  }

  /** 应用给的要点，只能看。写在它的名称下面；像系统提示的，核心已经去掉。 */
  const figure = (g) => h("span", { class: "app-card-main glance" }, h("span", { class: "glance-label" }, u(g.label)), h("span", { class: "glance-value" }, u(g.value)),
    g.todos?.length > 0 && h("span", { class: "glance-todos" }, g.todos.map((t) => h("span", { class: t.done ? "done" : "" }, u(t.text)))),
    g.mini?.values.length > 1 && mini(g.mini));

  function row(a) {
    const b = brief(a);
    return h("a", { class: "row", href: placeOf(a), "data-app": a.app }, marked(a),
      h("span", { class: "row-main" }, h("strong", {}, u(a.name)),
        h("p", {}, b.next ? ["下次 ", b.next] : b.did ? b.did : b.small ? u(b.small) : "")),
      b.glance && h("span", { class: "row-value" }, u(b.glance.value)));
  }

  function cardOf(a) {
    const b = brief(a);
    return h("a", { class: `app-card ${hue(a.color)}`, href: placeOf(a), "data-app": a.app },
      h("span", { class: "app-card-head" }, marked(a, "small"), h("strong", {}, u(a.name))),
      b.glance ? figure(b.glance) : h("span", { class: "app-card-main" }, b.did ? b.did : b.small && h("span", { class: "hint" }, u(b.small))),
      !b.glance && (b.next || b.when) && h("span", { class: "app-card-foot" }, b.next ? ["下次 ", b.next] : b.when));
  }

  // ---------- 要你处理的 ----------

  /** 一件事一条，要紧的在前：等批准的有时限；用不了的、出错的、核对不出的、没等到答复的（核心排好了）；再是等回答的许愿和待启用的。 */
  function needs() {
    const { apps, problems, wishes } = data;
    const named = new Map(apps.map((a) => [a.app, a]));
    const out = [];
    for (const p of shared.approvals) {
      const a = named.get(p.app);
      const same = out.find((x) => x.ask && x.app === p.app);
      if (same) same.count += 1;
      else out.push({ ask: true, app: p.app, look: a, name: a?.name ?? p.app, count: 1, text: p.contract ? p.contract.ours ? p.contract.title : `它自己说是：${short(p.contract.title ?? "")}` : short(p.summary), href: "#/approvals", go: "去看看" });
    }
    out.push(...elsewhere.needs(shared.elsewhere));
    if (shared.introduced > 0) out.push({ sign: "devices", name: "我的设备", title: shared.introduced > 1 ? `，有 ${shared.introduced} 台等你同意` : "，有一台等你同意", text: "别的设备介绍来的，核对数字以后再同意", href: "#/devices", go: "看看" });
    if (shared.giving?.waiting > 0) out.push({ sign: "devices", name: "我的设备", title: "，要给这一台密钥", text: "看过再同意，十分钟内有效", href: "#/devices", go: "看看" });
    if (shared.giving?.lost > 0) out.push({ bad: true, name: "我的设备", title: `，有 ${shared.giving.lost} 条密钥要换掉`, text: "移除了的设备手里还有，到网站上换成新的", href: "#/devices", go: "看看" });
    for (const p of problems) {
      if (!p.app) {
        out.push({ bad: true, name: "帮忙连接", text: short(p.text), href: "#/devices/help", go: "看看" });
        continue;
      }
      const a = named.get(p.app);
      if (p.kind === "unanswered") {
        out.push({ look: a, name: a?.name ?? p.app, title: "，没等到你答复", text: "那时没有做。看一眼，可以批准并重新运行", href: "#/approvals", go: "看看" });
        continue;
      }
      // 核对不出的那次运行，应用可能已经卸载
      out.push({ bad: true, look: a, name: a?.name ?? p.app, text: short(p.text), href: p.run_id && !p.failure ? `#/timeline?run=${p.run_id}` : a ? page(p.app) : "#/timeline", go: "看看" });
    }
    for (const w of wishes) {
      out.push({ sign: "wish", name: "许愿", title: "，等你回答", text: short(w.messages.findLast((m) => m.by !== "user")?.text ?? w.messages[0]?.text ?? ""), href: `#/wish/${w.id}`, go: "回答" });
    }
    for (const a of apps.filter((x) => x.next_step)) {
      out.push({ look: a, name: a.name, title: a.active ? "，有新版本" : "，还没启用", text: `下一步：${nextStep[a.next_step]}`, href: page(a.app), go: a.active ? "看看" : "继续" });
    }
    return out;
  }

  const need = (x) => h("a", { class: `row need ${x.bad ? "bad" : ""}`, href: x.href },
    x.look ? tile(x.look) : h("span", { class: "tile" }, icon(x.sign ?? (x.bad ? "warn" : "approve"))),
    h("span", { class: "row-main" }, h("strong", {}, u(x.name), x.ask ? `，等你批准${x.count > 1 ? ` ${x.count} 件` : ""}` : x.title), h("p", {}, typeof x.text === "string" ? u(x.text) : x.text)),
    h("span", { class: `button ${x.ask ? "primary" : ""}`, "aria-hidden": "true" }, x.go));

  function attention() {
    const all = needs();
    const list = (items) => h("ul", { class: "rows" }, items.map((x) => h("li", {}, need(x))));
    // 太多会把应用推到看不见的地方；等批准的有时限，不收起来
    const first = Math.max(3, all.filter((x) => x.ask).length);
    return all.length > 0 && h("section", { class: "needs", "aria-labelledby": "needs" },
      h("h2", { id: "needs", class: "vh" }, "要你处理的"), list(all.slice(0, first)),
      all.length > first && h("details", {}, h("summary", {}, `还有 ${all.length - first} 件`), list(all.slice(first))));
  }

  /** 附带的有新版：只有一行，不算要你处理的。 */
  function newer() {
    const all = data.apps.filter((a) => a.bundled_update?.remind);
    if (all.length === 0 || !may("mute_bundled")) return null;
    const [one] = all;
    const quiet = async () => {
      try {
        for (const a of all) await run("mute_bundled", { app: a.app });
        await draw(true);
        toast("这一版不再提醒了。想更新时，到应用自己的页面，或“许愿”下面的“现成的应用”");
      } catch (e) {
        toast(e.message);
      }
    };
    return h("p", { class: "hint newer" }, all.length === 1 ? ["附带的“", u(one.name), "”有新版。"] : `附带的应用里，${all.length} 个有新版。`,
      h("a", { href: all.length === 1 ? page(one.app) : "#/wish" }, "看看"), "，或", button("不再提醒这一版", quiet, { class: "link" }));
  }

  /** 宽屏右边：刚发生的。手机上看“动态”。 */
  const recent = () => data.recent.length > 0 && h("section", { class: "just-now", "aria-labelledby": "just-now" },
    h("div", { class: "heading" }, h("h2", { id: "just-now" }, "刚刚"), h("a", { href: "#/timeline" }, "全部动态")),
    h("ul", { class: "rows" }, data.recent.slice(0, 7).map((e) => h("li", {},
      h("a", { class: "row", href: e.run_id ? `#/timeline?run=${e.run_id}` : "#/timeline" },
        tile(data.apps.find((a) => a.app === e.app_id) ?? { icon: "terminal" }),
        h("span", { class: "row-main" }, h("strong", {}, saidOrDid(e, 80)),
          h("p", {}, u(e.app_name), "，", time(e.time))))))));

  /** 第一次用：两条路，装一个现成的马上能用，或接上模型说一句做一个。挑样子不急，放在最后。 */
  function welcome() {
    const noModel = data.notice.no_model;
    return h("div", { class: "welcome" },
      h("header", { class: "hello" }, h("div", { class: "orb", "aria-hidden": "true" }, h("i")),
        h("h1", {}, "说一句，就有一个应用"),
        h("p", { class: "lead" }, "能做什么由你决定，做过的大多能撤销。")),
      noModel ? h("ul", { class: "rows" }, h("li", {}, h("a", { class: "row", href: "#/resources" },
        h("span", { class: "tile store" }, icon("wish")),
        h("span", { class: "row-main" }, h("strong", {}, "用自己的话做一个"), h("p", {}, "先接上一个模型：要它的接口地址和密钥")), icon("next"))))
        : h("div", { class: "result" }, h("h2", {}, "比如"),
          h("ul", { class: "ideas" }, ["记下每天的血压，高了提醒我", "这个网页降价了告诉我", "下载文件夹每晚自动整理"].map((x) => h("li", {}, button(x, () => carry("", x))))),
          h("div", { class: "buttons" }, h("a", { class: "button primary", href: "#/wish" }, "去许愿"))),
      samples(shared.samples, [], "先装一个试试"), first, file);
  }

  async function draw(force) {
    const turn = begin(force === true);
    const [apps, problems, entries, wishes] = await Promise.all([
      run("apps"), run("problems"), run("timeline", { app: null, limit: 40, attention_first: false }), run("wishes", { limit: 10 })]);
    const last = new Map();
    for (const e of entries) if (!last.has(e.app_id) && !e.uninstalled) last.set(e.app_id, e);
    const next = { apps, problems, recent: entries, last, wishes: wishes.filter((w) => w.status === "question" && !w.uninstalled && !w.stuck),
      notice: apps.length === 0 ? await run("wish_notice") : null };
    await turn.free();
    // 正在整理时不挪动
    if (turn.late() || !turn.must() && arranging) return;
    const now = JSON.stringify([next, [...last], shared.approvals.map((p) => p.digest), shared.elsewhere, shared.introduced, shared.giving]);
    if (!turn.must() && now === seen) return;
    turn.drawn();
    seen = now;
    data = next;
    shared.apps = apps;
    const typing = document.activeElement === text && [text.selectionStart, text.selectionEnd];
    ease(root, root, () => {
      if (apps.length === 0) {
        fill(root, attention(), welcome());
      } else {
        fill(root, h("header", { class: "home-head" }, h("h1", {}, "应用"),
          h("a", { class: "button round", href: "#/wish", "aria-label": "添加应用" }, icon("plus"))),
        h("div", { class: "home-side" }, attention(), !look().sections.includes("recent") && recent()),
        h("div", { class: "home-main" }, look().sections.map((name) => blocks[name]()), newer(), first));
        find();
      }
    });
    if (typing) {
      text.focus({ preventScroll: true });
      text.setSelectionRange(...typing);
    }
  }
  let stopped = false;
  let renewing = false;
  /** 这一次打开首页时没算出来的，不再反复试 */
  const failed = new Set();
  /** 要点旧了的，一个个重算；先显示着旧的。 */
  async function renew() {
    if (renewing) return;
    renewing = true;
    try {
      for (let a; !stopped && !document.hidden && (a = sorted(data.apps).find((x) => x.glance_stale && !failed.has(x.app)));) {
        try {
          const glance = await run("glance", { app: a.app });
          // 途中可能已经重新读过一遍
          const same = data.apps.find((x) => x.app === a.app);
          if (same) Object.assign(same, { glance, glance_stale: false });
        } catch (e) {
          failed.add(a.app);
          if (["offline", "logged-out"].includes(e.code)) return;
          continue;
        }
        const card = root.querySelector(`a.app-card[data-app="${CSS.escape(a.app)}"], a.row[data-app="${CSS.escape(a.app)}"]`);
        const now = data.apps.find((x) => x.app === a.app);
        if (!card || !now || arranging) continue;
        const fresh = card.matches(".app-card") ? cardOf(now) : row(now);
        const focused = document.activeElement === card;
        card.replaceWith(fresh);
        if (focused) fresh.focus({ preventScroll: true });
      }
    } finally {
      renewing = false;
    }
  }
  // 手机上长按一个应用就开始整理，和手机桌面一样
  root.addEventListener("contextmenu", (e) => {
    if (!onPhone() || arranging || !e.target.closest("[data-app]")) return;
    e.preventDefault();
    arranging = true;
    feel("hold");
    draw(true).catch((e) => e.code || console.error(e));
  });
  const visible = () => !document.hidden && renew();
  document.addEventListener("visibilitychange", visible);
  await draw(true);
  const unwatch = watch(() => !arranging && draw(true).catch((e) => e.code || console.error(e)));
  renew();
  return {
    title: "应用",
    changed: async () => {
      await draw();
      renew();
    },
    stop: () => {
      stopped = true;
      unwatch();
      document.removeEventListener("visibilitychange", visible);
    },
  };
}
