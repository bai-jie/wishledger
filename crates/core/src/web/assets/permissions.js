// 应用的权限：每一条可以单独收紧，和看约定。启用前的各步、应用页、规则页共用。
// 收紧马上生效，不再问一次；放回“允许”先说清楚会放开什么。

import { run } from "/api.js";
import { action, block, button, confirm, exact, fill, h, list as ul, message, raise, toast, u } from "/dom.js";
import { may, onlyThere } from "/guest.js";
import { choices, permission, tag, time, unset } from "/words.js";

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** “读取网页：example.com”。 */
const named = (e) => [u(e.title), e.scope ? ["：", exact(e.scope)] : e.unset ? h("span", { class: "hint" }, "（设置还没有填）") : null];

/** 往网站提交的能提交什么，读取网页的只能读哪些。写死的内容很长，全文收起来。 */
export const whole = (text) => text && h("details", { class: "inner" }, h("summary", {}, "看全文"), block(text, { max: 200 }));
const allows = (e) => (e.allows ?? []).map((x) => h("p", { class: "hint" }, u(x)));

const other = (e) => e.other_scope && h("p", { class: "hint" }, "正在用的和待启用的版本里，这一条管的地方不一样，另一处是：", exact(e.other_scope));

/** 一组用到时才要的权限里都有什么；给之前看的，把后果也写上。 */
export const optionalItems = (items, all) => h("ul", { class: "plain dots optional-items" }, items.map((e) => {
  // “以后不会先给你看”说的是选“允许”；这里给了它，提交的仍然每次问。上面写过的不重复
  const opens = (e.opens ?? []).filter((x) => !x.startsWith("以后它往这里提交") && !e.allows?.includes(x));
  return h("li", {}, h("p", {}, named(e)), allows(e), whole(e.allows_full),
    all && opens.length > 0 && [h("p", { class: "hint" }, "注意："), ul(opens.map((x) => u(x)), "hint")]);
}));

const DAY = 86400000;
const spans = { always: "一直", day: "一天", week: "一周", month: "一个月" };
const days = { day: 1, week: 7, month: 30 };

/** 不逐条问时，自动提交到什么程度：几次、多久、什么时候。`auto` 是现在的；`value()` 是填好的，填得不对就说明并返回 null。
 * `when`：在这里选是不是只在操作时。 */
export function terms(auto, when = auto.can_limit) {
  const kept = !auto.expired && auto.until;
  const about = h("div", { "aria-live": "polite" });
  const explain = () => {
    const until = lasts.value === "" ? kept : days[lasts.value] && Date.now() + days[lasts.value] * DAY;
    const ends = [until && "期限", !none.checked && "次数"].filter(Boolean).join("或");
    fill(about,
      none.checked && h("div", { class: "risk" },
        h("p", {}, `不限的话，${until ? "到期以前" : ""}提交多少次都不会再问你，发出去的收不回。`),
        h("p", {}, `24 小时内到了 ${auto.notice} 次会通知你一声（一天最多一次），但不会停下来。`),
        h("p", {}, "在“我的”里的“自动同意”，能看到提交了几次，也能改回“每次问我”。")),
      ends && h("p", { class: "hint" }, until && ["到 ", time(until), " 为止。"], `到了${ends}就先问你，不会出错。`));
  };
  const most = h("input", { type: "number", name: "per-day", min: 1, max: 1000000, step: 1, value: auto.per_day.most ?? 20, disabled: auto.per_day.most === null });
  const none = h("input", { type: "checkbox", name: "no-limit", checked: auto.per_day.most === null, onchange: () => { most.disabled = none.checked; explain(); } });
  const lasts = h("select", { name: "lasts", onchange: explain },
    kept && h("option", { value: "" }, "不变"), Object.entries(spans).map(([k, t]) => h("option", { value: k }, t)));
  const only = when && h("input", { type: "checkbox", name: "only-action", checked: Boolean(auto.when) });
  explain();
  const element = h("div", { class: "terms" },
    h("label", { class: "term" }, "24 小时内最多", h("span", { class: "check" }, most, "次")),
    h("label", { class: "check" }, none, "不限次数"),
    h("label", { class: "term" }, "允许多久", lasts),
    only && h("label", { class: "check" }, only, "只在我操作它时直接提交，它自己运行时先问我"),
    auto.used > 0 && h("p", { class: "hint" }, `24 小时内已经自动提交 ${auto.used} 次。`),
    about);
  return {
    element,
    value: () => (none.checked || most.reportValidity() && most.value !== "" ? {
      most: none.checked ? null : Number(most.value),
      ...(lasts.value ? { lasts: lasts.value } : {}), ...(only ? { only_action: only.checked } : {}),
    } : null),
  };
}
const chosen = ({ most, ...rest }) => ({ per_day: { most }, ...rest });

/** 自动提交到什么程度，一样一句；到期了的只有一句。 */
export const told = (auto) => (auto.expired
  ? [["你允许过它自动提交，到 ", time(auto.until), " 为止。已到期，现在每次问你"]]
  : [auto.per_day.most === null ? "自动提交不限次数" : `24 小时内最多自动提交 ${auto.per_day.most} 次，到了就先问你`,
    auto.until && ["到 ", time(auto.until), " 为止，之后每次问你"],
    auto.when && "只在你操作它时直接提交，它自己运行时先问你"].filter(Boolean));

/** 由谁请求出来的，从最先引起的排起。 */
export const requestedBy = ([first, ...via]) => ["“", u(first), "”", via.length > 0 && ["（经过", via.map((x, i) => [i > 0 && "、", "“", u(x), "”"]), "）"]];
/** 批准时为别的应用选的“以后都允许”：改次数、期限；不写 `to` 是收回。 */
export const setThrough = ({ app, of, by }, to) => run("set_through", { app, of, by, ...(to && { to }) });

/** 这一条权限下面，为别的应用选过的“以后都允许”，一条一块。`id`：看的是哪个应用；`done`：改过以后。 */
const forOthers = (e, id, done) => (e.through ?? []).map((t) => {
  const what = () => (t.app === id ? [requestedBy(t.who), "请求它时，不问你就提交"]
    : ["应", t.by.length === 1 ? "它" : requestedBy(t.who), "的请求，“", u(t.name), "”不问你就往 ", exact(t.sites.join("、")), " 提交"]);
  const change = async () => {
    const form = terms(t, false);
    let to;
    const yes = await confirm({
      title: "自动提交到什么程度？", body: [h("p", {}, what(), "。"), form.element],
      ok: "保存", ready: () => (to = form.value()) !== null,
    });
    if (!yes) return;
    await setThrough(t, to);
    await done();
  };
  const which = `${t.who.join("、")}请求${t.name}`;
  const words = t.ended ? [["现在不算数了：", u(t.ended)]] : told(t);
  return h("div", { class: "auto through" },
    h("div", {}, h("p", {}, t.ended && "以前允许过：", what(), "。"), words.map((x, i) => h("p", { class: "hint" }, x,
      !t.ended && i === 0 && `；已经 ${t.used} 次`, "。",
      !t.ended && i === words.length - 1 && action("改次数、期限", change, { class: "link", needs: "set_through", "aria-label": `改次数、期限：${which}` })))),
    action(t.ended ? "删除" : "收回", async () => {
      await setThrough(t);
      await done();
      toast(t.ended ? "删掉了" : "收回了，以后每次问你");
    }, { class: "link", needs: "set_through", "aria-label": `${t.ended ? "删除" : "收回"}：${which}` }));
});

/** 改一条；返回新的权限，没有改就是 null。`e` 是看着的那一条，没有时由核心核对。 */
async function set(app, of, choice, e, active = false) {
  let how;
  if (choice === "allow" && e && (e.choice !== "allow" || e.auto)) {
    // 本来就不是“允许”的，谈不上放回
    const back = unset(of.permission) === "allow" ? "放回" : "改成";
    const form = e.auto && terms(e.auto);
    const now = e.choice === "allow";
    const yes = await confirm({
      title: now ? "自动提交到什么程度？" : `${back}“允许”？`,
      body: [
        h("p", {}, named(e), now ? "。" : ["，现在是“", choices[e.choice][0], `”。${back}以后，它能直接做，不再问你。`]),
        form?.element,
        other(e),
        e.opens?.length > 0 && h("div", { class: "risk" }, h("strong", {}, back === "放回" ? "注意，放回以后可能会" : "注意"), ul(e.opens.map((x) => u(x))), whole(e.allows_full)),
      ],
      ok: now ? "保存" : `${back}“允许”`,
      danger: !now && back === "改成",
      ready: form && (() => (how = form.value()) !== null),
    });
    if (!yes) return null;
  }
  return run("set_permission", { app, of, choice, active, ...(e?.seen ? { seen: e.seen } : {}), ...(how ? chosen(how) : {}) });
}

/** 规则页的“改回允许”：先找到它现在是哪一条，好说清楚会放开什么。 */
export async function openAgain(app, of) {
  for (const active of [false, true]) {
    const r = await run("permissions", { app, active }).catch(() => null);
    const e = r?.items.find((x) => same(x.of, of));
    if (e) return set(app, of, "allow", e, active);
  }
  return set(app, of, "allow");
}

/** 每一条权限和它的三档。`changed` 收到改过以后的权限；`active`：看的是正在用的版本。 */
function entries(r, changed, active = false, items = r.items.filter((e) => !e.optional), then) {
  if (then) return rows(r, changed, active, items, then);
  if (items.length === 0 && r.items.length > 0) return h("p", {}, "启用时没有要任何权限。");
  if (items.length === 0) return h("p", {}, r.pure ? "没有任何权限：拿不到你的文件，不能联网，也留不下内容。" : "没有申请任何权限。");
  return rows(r, changed, active, items);
}

/** `then`：变大了的，每一条原来是什么样，和现在的并排。 */
function rows(r, changed, active, items, then) {
  let before;
  return h("ul", { class: "rows permissions" }, items.map((e) => {
    const first = before !== e.of.permission;
    before = e.of.permission;
    const problem = h("p", { class: "error-text", role: "alert" });
    const later = e.optional && r.optional.find((g) => g.name === e.optional);
    const old = then?.get(e.key);
    const pick = !later && e.choices.length > 0 && h("select", {
      "aria-label": `${e.title}${e.scope ? `：${e.scope}` : ""}`, name: e.key, class: e.choice, needs: "set_permission",
      onchange: async () => {
        pick.disabled = true;
        fill(problem);
        try {
          const now = await set(r.app, e.of, pick.value, e, active);
          if (now) return await changed(now, e.key);
          pick.value = e.choice;
        } catch (x) {
          // 看的时候变了：换成新的，再选一次
          if (x.code === "stale") {
            toast(message(x));
            return await changed(null, e.key);
          }
          pick.value = e.choice;
          fill(problem, message(x));
        } finally {
          pick.disabled = false;
        }
        pick.focus();
      },
    }, e.choices.map((c) => h("option", { value: c, selected: c === e.choice }, choices[c][0])));
    const notes = { ask: e.if_ask, deny: e.if_deny }[e.choice] ?? [];
    const about = e.contracts?.length > 0
      && h("button", { type: "button", class: "about", "aria-label": `看约定：${e.title}`, onclick: () => contract(e.contracts, r.app, e.fixed) }, u(e.title));
    return h("li", { class: "permission" },
      // 名称很短，点它下面的说明也行；说明里的链接照旧，选中文字不算点
      h("div", about ? { class: "opens", onclick: (x) => x.target.closest("a, button, summary, .verbatim") || !getSelection().isCollapsed || about.click() } : {},
        h("p", {}, about || h("strong", {}, u(e.title)), " ", e.added && tag(["新版本多要的", "new"])),
        later && h("p", { class: "hint" }, "用于“", u(later.title), "”，", later.switch?.on ? ["设置“", u(later.switch.title), "”打开着，它自己运行时也有。"] : "用到时才要。"),
        old ? null : e.scope ? h("p", { class: "hint" }, exact(e.scope)) : e.unset && h("p", { class: "hint" }, "（设置还没有填）"),
        first && h("p", { class: "hint" }, u(e.about)),
        !old && !e.below && (e.allows_full || e.choice === "allow") && allows(e), !e.below && whole(e.allows_full),
        !(e.contracts?.length > 0) && e.fixed && h("p", { class: "hint" }, "不能单独关：", u(e.fixed)),
        other(e),
        e.auto && !e.below && (e.auto.expired || e.choice === "allow") && told(e.auto).map((x, i, all) => h("p", { class: "hint" }, x,
          i === 0 && !e.auto.expired && `；已经 ${e.auto.used} 次`, "。",
          !e.auto.expired && i === all.length - 1 && action("改次数、期限", async () => {
            const now = await set(r.app, e.of, "allow", e, active);
            if (now) await changed(now, e.key);
          }, { class: "link", needs: "set_permission", "aria-label": `改次数、期限：${e.title}${e.scope ? `：${e.scope}` : ""}` }))),
        (e.stricter ?? []).map((s) => h("p", { class: "hint" }, s.rule ? h("a", { href: "#/rules" }, u(s.text)) : u(s.text))),
        notes.map((n) => h("p", { class: "hint" }, u(n))),
        problem),
      pick || (later ? null : tag(choices.allow)),
      forOthers(e, r.app, async () => changed(await run("permissions", { app: r.app, active }), e.key)),
      old && compared(old, [e.scope ? exact(e.scope) : e.unset ? "设置还没有填" : "有这一条", ...(e.allows ?? []).map((x) => u(x))]));
  }));
}

const side = (title, all) => h("div", {}, h("p", { class: "hint" }, title), all.map((x) => h("p", {}, x)));
/** 新旧并排。 */
const compared = (old, now) => h("div", { class: "then-now" },
  side("原来", old.length > 0 ? old.map((x) => u(x)) : ["没有"]), side("现在", now));

/** 用到时才要的，一个功能一行。这里只能收回、改成不给，不能提前给：要在用到时看着内容给，或打开它的开关、看过再确认。 */
function optional(r, changed) {
  if (!r.optional?.length) return null;
  return [h("h3", {}, "用到时才要的"),
    h("p", { class: "hint" }, "现在不用决定。在它的界面里第一次用到时会问你；它自己运行时用不了，除非写着开关打开了。"),
    h("ul", { class: "rows permissions" }, r.optional.map((g) => {
      const problem = h("p", { class: "error-text", role: "alert" });
      const on = g.switch?.on;
      const now = on ? "on" : g.choice ?? "ask";
      const words = { ...(on ? { on: "开关打开着" } : now === "given" ? { given: "已经给了" } : {}), ask: "用到时问我", refused: "不给" };
      const pick = h("select", {
        name: `optional ${g.name}`, "aria-label": `用到时才要：${g.title}`, class: now === "refused" ? "deny" : "allow", needs: "set_optional",
        onchange: async () => {
          pick.disabled = true;
          fill(problem);
          try {
            await changed(await run("set_optional", { app: r.app, name: g.name, refuse: pick.value === "refused" }), pick.name);
            if (on) toast("收回了，开关也关了，马上生效");
          } catch (x) {
            pick.value = now;
            fill(problem, message(x));
          } finally {
            pick.disabled = false;
          }
        },
      }, Object.entries(words).map(([k, t]) => h("option", { value: k, selected: k === now }, t)));
      return h("li", { class: "permission" }, h("div", {},
        h("p", {}, h("strong", {}, "“", u(g.title), "”")),
        g.switch && h("p", { class: "hint" }, "设置“", u(g.switch.title), on ? "”打开着：它自己运行时也有。在这里收回，会把它一起关掉。" : "”打开以后，它自己运行时也有。"),
        g.unset?.length > 0 && h("p", { class: "hint" }, "用之前要先填好设置：", u(g.unset.join("、")), "。"),
        g.missed && !on && h("p", { class: "hint" }, "它自己运行时要用，没有得到（", time(g.missed), "）。"),
        h("details", { class: "inner" }, h("summary", {}, "要哪几条"), optionalItems(r.items.filter((e) => g.items.includes(e.key)))),
        problem), pick);
    }))];
}

/** 读邮件的应用：像验证码的默认不给它看。这里打开，打开之前先说清楚。 */
function codes(r, changed) {
  if (r.sensitive_mail === undefined) return null;
  const problem = h("p", { class: "error-text", role: "alert" });
  const box = h("input", { type: "checkbox", name: "mail-sensitive", needs: "set_mail_sensitive", checked: r.sensitive_mail, onchange: async () => {
    const on = box.checked;
    box.disabled = true;
    fill(problem);
    try {
      if (on && !(await confirm({
        title: "也给它看验证码这类邮件？",
        body: h("div", { class: "risk" }, h("p", {}, "验证码、重置密码、登录提醒这类邮件，拿到的人可能就能登录你的账号、改你的密码。"),
          h("p", {}, "只有这个应用就是用来看它们的，才需要打开。")),
        ok: "给它看", danger: true,
      }))) return void (box.checked = false);
      await changed(await run("set_mail_sensitive", { app: r.app, on }));
      toast(on ? "以后也给它看了" : "以后不给它看了");
    } catch (x) {
      box.checked = !on;
      fill(problem, message(x));
    } finally {
      box.disabled = false;
    }
  } });
  return h("div", { class: "mail-codes" }, h("label", { class: "check" }, box, "验证码、重置密码、登录提醒也给它看"),
    h("p", { class: "hint" }, "默认不给，只告诉它有几封。是按字眼认的，认不全。"), problem);
}

/**
 * 启用前：会自己运行的应用往网站提交时，先问还是自动。和权限里的开关是同一个，只为待启用的版本选，启用了才生效。
 * `ready()`：填的几样存好了没有，没填好时返回 false。
 */
export function sending(r, changed) {
  const all = r.runs_alone ? r.items.filter((e) => e.auto?.alone && !e.optional && e.scope && e.choice !== "deny") : [];
  let saving = Promise.resolve(true);
  const ready = () => saving;
  if (all.length === 0) return { element: null, ready };
  // 能提交什么、几次、多久写在这里，上面那一条不再写
  for (const e of all) e.below = true;
  const one = (e) => {
    const auto = e.choice === "allow";
    const way = !auto ? "ask" : e.auto.can_limit && e.auto.when ? "action" : "allow";
    const problem = h("p", { class: "error-text", role: "alert" });
    const save = (choice, more) => {
      const before = saving;
      saving = before.then(async () => {
        fill(problem);
        try {
          // 只改这几样的先不重画：正要点“同意”的按钮不能换掉
          const now = await run("set_permission", { app: r.app, of: e.of, choice, ...(e.seen ? { seen: e.seen } : {}), ...more });
          if (choice !== e.choice) await changed(now, e.key);
          return true;
        } catch (x) {
          if (x.code === "stale") {
            toast(message(x));
            await changed(null, e.key);
          } else fill(problem, message(x));
          return false;
        }
      });
    };
    const form = terms(e.auto, false);
    form.element.addEventListener("change", () => {
      const how = form.value();
      if (how) save("allow", chosen(how));
      else saving = Promise.resolve(false);
    });
    const pick = (value, text) => h("label", { class: "check" }, h("input", {
      type: "radio", name: `sending ${e.key}`, value, checked: value === way,
      onchange: () => (value === "ask" ? save("ask") : save("allow", e.auto.can_limit ? { only_action: value === "action" } : {})),
    }), h("span", {}, text));
    return h("fieldset", { class: "how-long sending" }, h("legend", {}, "往 ", exact(e.scope.split("（")[0]), " 提交内容"),
      e.allows.map((x) => h("p", {}, u(x))), whole(e.allows_full),
      pick("ask", "每次问我（你不在时会等着，不会发）"),
      e.auto.can_limit && pick("action", "我操作它时直接提交，它自己运行时先问我"),
      pick("allow", e.auto.can_limit ? "都自动提交，不问我" : "自动提交，不问我"),
      auto && h("div", { class: "risk" }, h("p", {}, "以后的内容不会先给你看，发出去收不回。"), form.element),
      problem);
  };
  return { element: h("section", { class: "sendings" }, h("h2", {}, "它自己运行时，要提交的内容先问你吗？"), all.map(one),
    h("p", { class: "hint" }, "启用以后才生效，随时能在它的权限里改。")), ready };
}

/** “注意”：按清单算；因为收紧了，现在走不通的写明。 */
export const risks = (r) => [
  r.risks.length > 0 && h("div", { class: "risk", role: "note" }, h("strong", {}, "注意"),
    ul(r.risks.map((x) => {
      const c = r.closed?.find((c) => c.risk === x) ?? r.later?.find((c) => c.risk === x);
      return [u(x), c && h("strong", {}, "（", u(c.why), "）")];
    })),
    r.left?.length > 0 && [h("p", {}, "收紧以后还会："), ul(r.left.map((x) => u(x)))]),
];

/** 改由另一个应用来做：先说清楚会影响谁、多出什么“注意”。返回换了没有。 */
async function choose(n, by) {
  const c = await run("check_provider", { sha256: n.sha256, app: by.app });
  const yes = await confirm({
    title: `由“${c.to.name}”来做？`,
    body: [
      h("p", {}, u(c.title), " ", u(c.capability, "id")),
      h("p", {}, "交给它的内容它都看得到。", u(c.to.powers), "。", c.from && ["现在是“", u(c.from), "”。"]),
      c.affected.length > 0 && [h("p", {}, "这些应用以后都交给它："), ul(c.affected.map((x) => u(x)), "plain dots")],
      c.risks.length > 0 && h("div", { class: "risk" }, h("strong", {}, "注意，会新增"), ul(c.risks.map((x) => u(x)))),
    ],
    ok: "选用它",
  });
  if (yes) await run("choose_provider", { sha256: n.sha256, app: by.app, seen: c.seen });
  return yes;
}

/** 它要请求的能力，各由哪个应用来做；缺的写明差什么。 */
function providers(r, redraw) {
  if (!r.needs?.length) return null;
  const link = (x) => h("a", { href: `#/app/${encodeURIComponent(x.app)}` }, u(x.name));
  return [h("h3", {}, "由别的应用来做的"),
    h("ul", { class: "rows providers" }, r.needs.map((n) => {
      const others = n.candidates.filter((x) => (x.app !== n.by?.app || n.state !== "ready") && x.app !== n.offer?.app);
      return h("li", {},
        h("p", {}, u(n.title), " ", u(n.capability, "id"), n.by && ["：由“", link(n.by), "”来做"],
          n.will_choose && h("span", { class: "hint" }, "（你同意以后就选用它）"),
          n.offer && ["：可以由“", u(n.offer.name), "”来做"]),
        n.by && h("p", { class: "hint" }, u(n.by.powers)),
        n.denied ? h("p", { class: "hint" }, "你不允许它请求，所以不需要。") : n.offer ? h("p", { class: "hint" }, r.together ? "wishledger 附带的，和它一起启用。" : "wishledger 附带的。先解决另外差的，再和它一起启用。", others.length > 0 && "也可以改用你装的：")
          : n.makers?.length > 0 ? h("p", {}, "还没有装能做它的应用。wishledger 附带的这", n.makers.length > 1 ? "几" : "一", "个能做：先装好一个、启用，再回到这里选用它。")
          : n.problem && h("p", { class: "error-text" }, u(n.problem)),
        n.makers?.length > 0 && h("ul", { class: "plain candidates" }, n.makers.map((x) => h("li", {},
          h("div", {}, u(x.name), h("p", { class: "hint" }, u(x.description))),
          h("a", { class: "button", href: `#/sample/${encodeURIComponent(x.app)}`, "aria-label": `去看看${x.name}` }, "去看看")))),
        others.length > 0 && h("ul", { class: "plain candidates" }, others.map((x) => h("li", {},
          h("div", {}, link(x), h("p", { class: "hint" }, u(x.powers), x.waiting && ["；现在用不了：", u(x.waiting)])),
          x.waiting ? h("a", { class: "button", href: `#/app/${encodeURIComponent(x.app)}` }, "去看看")
            : action(n.by ? "换成它" : "选用它", async () => { if (await choose(n, x)) await redraw(); }, { "aria-label": `选用${x.name}`, needs: "choose_provider" })))));
    }))];
}

/** 可以一起启用的附带应用，各一次。 */
export const offered = (r) => (r.together ? r.needs.map((n) => n.offer).filter((o, i, all) => o && all.findIndex((x) => x?.app === o.app) === i) : []);
/** “Word 读取”。都是附带的应用，名称可以直接放进按钮。 */
export const names = (all) => all.map((o) => `“${o.name}”`).join("、");

/** 一起启用的附带应用各能做什么，和它自己的权限分开列。 */
export const helpers = (r) => offered(r).map((o) => h("section", { class: "helper" },
  h("h2", {}, "一起启用的“", u(o.name), "” ", tag(["wishledger 附带的", "plain"])),
  h("p", {}, u(o.powers)),
  h("p", { class: "hint" }, u(o.description)),
  o.affected?.length > 0 && h("p", {}, "这些应用以后也交给它：", u(o.affected.join("、"))),
  h("p", { class: "hint" }, `版本 ${o.version}，`, o.installed ? "装着，没有启用" : "还没有装", "。以后可以单独停用或卸载它。")));

/** 收紧了哪些，一行一条。 */
export const tightened = (r) => r.items.filter((e) => !e.optional && e.choice !== "allow" && e.choice !== unset(e.of.permission)).map((e) => [named(e), " ", tag(choices[e.choice])]);

/** 展开着“正在用的版本”的应用：改过以后重画时照样展开。 */
const opened = new Set();

/** 它能做什么，每一条都能收紧。`redraw` 重画整页；`when`：什么时候运行也写在这里。 */
export function abilities(r, info, redraw, when = true) {
  const both = info.active && info.pending;
  const changed = async (now, at) => {
    // 设置改了还没保存：只换这一块，不丢掉填的
    if (document.querySelector("form[data-changed]")) {
      section.replaceWith(abilities(now ?? await run("permissions", { app: info.app }), info, redraw, when));
    } else await redraw();
    if (at) [...document.querySelectorAll("li.permission select")].find((x) => x.name === at)?.focus();
  };
  const using = h("div", {});
  const section = h("section", { class: "abilities" },
    h("h2", {}, "它能做什么"),
    risks(r),
    providers(r, redraw),
    r.unmatched?.length > 0 && h("div", { class: "risk" },
      h("strong", {}, "你收紧过的，和现在对不上，请看一下"), ul(r.unmatched.map((x) => u(x)))),
    r.grown ? updated(r, changed) : [
      r.changes.length > 0 && h("div", { class: "changes" },
        h("strong", {}, "和正在用的版本相比"), ul(r.changes.map(permission))),
      r.needs?.length > 0 && h("h3", {}, "允许它做的"),
      entries(r, changed),
      optional(r, changed)],
    codes(r, changed),
    h("p", { class: "hint" }, "没列出来的一律不行。", r.items.some((e) => e.choices.length > 0) && (may("set_permission") ? ["可以单独收紧，马上生效",
      both && `，正在用的版本 ${info.active.version} 里有同一条的也一样`, "。"] : `${onlyThere("改")}。`), r.items.some((e) => e.contracts?.length > 0) && "点一条看它的约定。",
      info.status === "enabled" && h("a", { href: `#/auto/${encodeURIComponent(info.app)}` }, "哪些不问你就会做、用过几次")),
    both && h("details", {
      open: opened.has(info.app),
      ontoggle: async (event) => {
        if (!event.target.open) return opened.delete(info.app);
        opened.add(info.app);
        try {
          const now = await run("permissions", { app: info.app, active: true });
          const again = (_, at) => changed(null, at);
          fill(using, entries(now, again, true), optional(now, again));
        } catch (e) {
          fill(using, h("p", { class: "error-text" }, message(e)));
        }
      },
    }, h("summary", {}, `正在用的版本 ${info.active.version} 的权限`), using),
    when && !r.grown && part("什么时候运行", r.triggers.map((x) => u(x)), "自己不会运行。"),
    !r.grown && part("供其他应用请求的", r.provides.map((x) => u(x))));
  return section;
}

const part = (title, items, empty) => (items.length > 0 || empty) && [
  h("h3", {}, title), items.length ? ul(items, "rows lines-list") : h("p", { class: "hint" }, empty)];

/** 更新：先列变大的、说不准的，新旧并排；没有变大的收起来。 */
function updated(r, changed) {
  const { items = [], triggers = [], triggers_before = [], provides = [] } = r.grown;
  const then = new Map(items.map((i) => [i.key, i.before ?? []]));
  const same = r.items.filter((e) => !e.optional && !then.has(e.key));
  const rest = same.length + r.triggers.length - triggers.length + r.provides.length - provides.length;
  // 新增的上面都有
  const smaller = r.changes.filter((x) => !x.startsWith("新增 "));
  return [
    h("h3", {}, "和正在用的版本比，变大了的"),
    then.size + triggers.length + provides.length === 0
      ? h("p", {}, "没有。它能做的不比现在多。")
      : h("p", { class: "hint" }, "多出来的、范围大了的，和说不准大小的，都在这里。"),
    then.size > 0 && entries(r, changed, false, r.items.filter((e) => then.has(e.key)), then),
    triggers.length > 0 && h("div", { class: "grown" }, h("strong", {}, "什么时候运行"),
      compared(triggers_before, triggers.map((x) => u(x)))),
    provides.length > 0 && h("div", { class: "grown" }, h("strong", {}, "供其他应用请求的"), compared([], provides.map((x) => u(x)))),
    optional(r, changed),
    h("details", { class: "unchanged" }, h("summary", {}, `没有变大的${rest > 0 ? `，${rest} 条` : ""}`),
      smaller.length > 0 && [h("h3", {}, "少了的，和别的变化"), ul(smaller.map(permission), "plain dots")],
      same.length > 0 ? entries(r, changed, false, same) : h("p", { class: "hint" }, "没有别的权限。"),
      part("什么时候运行", r.triggers.filter((x) => !triggers.includes(x)).map((x) => u(x)), triggers.length > 0 ? "" : "自己不会运行。"),
      part("供其他应用请求的", r.provides.filter((x) => !provides.includes(x)).map((x) => u(x)))),
  ];
}

const fields = (all) => (all.length === 0 ? h("p", {}, "没有。")
  : h("ul", { class: "plain contract-fields" }, all.map((f) => h("li", {},
    f.title && [u(f.title), " "], u(f.name, "id"), "（", u(f.kind), f.optional && "，可以没有", "）", u(f.description),
    f.unrecorded && h("p", { class: "hint" }, u(f.unrecorded)),
    f.fields?.length > 0 && fields(f.fields)))));

/** 例子可能带着整个文件，只看开头。 */
const start = (v) => {
  const s = JSON.stringify(v, null, 2);
  return s.length > 2000 ? `${s.slice(0, 2000)}\n……（后面还有 ${s.length - 2000} 个字）` : s;
};

/** 看约定。内置的来自系统的定义；应用自己定的放在带竖线的框里，写明是它自己说的。
 * `app`：问模型时记不记内容，每个应用可以不同；别的应用实现的能力，看它带的那一份。`fixed`：为什么不能单独关。 */
export async function contract(names, app, fixed) {
  const body = h("div", { class: "dialog-body" }, h("p", { class: "loading" }, "正在读取…"));
  const d = h("dialog", { "aria-labelledby": "contract-title" },
    h("h2", { id: "contract-title" }, "约定"), body,
    h("div", { class: "buttons" }, button("关闭", () => d.close(), { autofocus: true })));
  raise(d);
  try {
    const all = [];
    for (const capability of names) all.push(await run("contract", { capability, ...(app ? { app } : {}) }));
    const said = (c) => [
      c.description && h("p", {}, u(c.description)),
      h("h4", {}, "交出去的"), fields(c.request),
      h("h4", {}, "拿回来的"), fields(c.reply),
      c.notes.length > 0 && (c.own || c.sha256) ? [h("h4", {}, "说明"), ul(c.notes.map((n) => u(n)))] : c.notes.map((n) => h("p", {}, u(n)))];
    fill(body, fixed && h("p", {}, "不能单独关：", u(fixed)), all.map((c) => h("section", {},
      h("h3", {}, c.own ? ["它自己说是：", u(c.title)] : u(c.title), " ", u(c.capability, "id")),
      h("dl", { class: "facts" }, h("dt", {}, "谁定的"), h("dd", {}, u(c.set_by)), h("dt", {}, "交给谁"), h("dd", {}, u(c.handled_by))),
      c.own ? h("div", { class: "says" }, said(c)) : said(c),
      (c.remarks ?? []).map((n) => h("p", { class: "hint" }, u(n))),
      c.examples?.length > 0 && h("details", {}, h("summary", {}, `例子，共 ${c.examples.length} 个`),
        c.examples.map((e) => [h("h4", {}, u(e.name)), h("p", {}, "请求"), block(start(e.request)), h("p", {}, "回复"), block(start(e.reply))])),
      h("details", {}, h("summary", {}, "原始格式（JSON Schema）"),
        h("p", {}, "请求"), block(JSON.stringify(c.request_schema, null, 2)),
        h("p", {}, "回复"), block(JSON.stringify(c.reply_schema, null, 2))))));
  } catch (e) {
    fill(body, h("p", { class: "error-text" }, message(e)));
  }
}
