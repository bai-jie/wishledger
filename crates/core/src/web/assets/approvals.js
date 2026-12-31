// 待批准。这里点错的后果最重：
// - 先一句话说清哪个应用想做什么，这句话由系统写。真正会发生的事、交出去的内容、看不出里面是什么、
//   名称会认错，都在按钮上方，不收起来。命令、往网站提交的总是全部显示；别的内容太长时先放开头，写明还有多少。
//   为什么问、模型的看法、约定、校验和在按钮下面的“细节”里。核心标为不完整的没有批准按钮。
// - 每张卡片固定对应一份请求，答复带着它的标识。新来的加在最后；处理完、过期的留在原位，
//   下面的不会移上来。卡片出现、列表变化、切回这个标签页之后，按钮有一小段时间点不了。
// 下面另有一栏是没等到答复的：那次运行已经结束，批准就是让应用从头再运行一次。

import { run, status } from "/api.js";
import { button, clipped, empty, exact, exactLines, field, fill, h, inlineOrBlock, list, message, named, turns, u, verbatim, withSpaces } from "/dom.js";
import { rested } from "/effects.js";
import { mark, section } from "/elsewhere.js";
import { may, onlyThere } from "/guest.js";
import { tile } from "/icons.js";
import { label, settingInput, usable } from "/inputs.js";
import { contract, optionalItems, terms, whole } from "/permissions.js";
import { storing } from "/secret.js";
import { argumentName, argumentValue, asked, basis, called, capabilities, mistakable, sendsTo, siteIn, tag, time, want } from "/words.js";

/** 要用户同意的按钮，出现后多久才点得了。 */
const ARM_MS = 1000;
/** 过 `ARM_MS` 后调用 `f`；换页动画放完才算看得见，从那时数起。返回取消的函数。 */
export function afterSeen(f) {
  let timer;
  const wait = (ms) => {
    timer = setTimeout(() => {
      const more = ARM_MS - rested();
      if (more > 0) wait(more);
      else f();
    }, ms);
  };
  wait(ARM_MS);
  return () => clearTimeout(timer);
}

/** `id`：系统通知点开的那一个，直接移到它那里。 */
export async function show(root, { id, shared }) {
  const here = (p) => String(p.id) === id;
  // 通知弹出后马上点开时，手里的列表还是旧的
  if (id !== undefined && !shared.approvals.some(here)) {
    const now = await status().catch(() => null);
    if (now) [shared.approvals, shared.elsewhere] = [now.approvals, now.elsewhere ?? []];
  }
  const apps = new Map((await run("apps")).map((a) => [a.app, a]));
  let late = await run("unanswered");
  const begin = turns();
  const cards = new Map();
  const lateCards = new Map();
  const box = h("div", { class: "cards" });
  const lateBox = h("div", { class: "cards" });
  const lateSection = h("section", { hidden: true, "aria-labelledby": "unanswered" }, h("h2", { id: "unanswered" }, "没等到你答复的"),
    h("p", { class: "hint" }, "当时没有做，那次运行也已经结束。批准就让应用从头再运行一次；内容、版本或规则变了，会重新问你。"),
    lateBox);
  const none = h("div", {});
  /** 放在最后：来了、没有了，上面的卡片都不动 */
  const far = h("section", { "aria-labelledby": "elsewhere" });
  let farSeen;
  const found = () => shared.approvals.some(here) || late.some((x) => here(x.request));
  let lost = id !== undefined && !found();
  const warning = h("div", { role: "status" },
    lost && h("p", { class: "warning" }, "你要看的那个请求已经答复过、过期或作废了。"));
  let disarm = () => {};
  let online = shared.online;

  /** 先锁住所有按钮，过一会儿再放开。 */
  function rearm() {
    disarm();
    const all = [...cards.values(), ...lateCards.values()];
    for (const c of all) c.lock(true);
    disarm = afterSeen(() => {
      if (document.hidden || !shared.online) return;
      for (const c of all) c.lock(false);
    });
  }

  async function changed() {
    // 先放好正在等的，它们有时间限制
    draw();
    if (!shared.online) return;
    const turn = begin();
    const now = await run("unanswered");
    if (turn.late()) return;
    late = now;
    draw();
  }

  function draw() {
    const now = new Set(shared.approvals.map(key));
    let moved = false;
    for (const [k, c] of cards) {
      if (!now.has(k) && !shared.approvals.some(c.is) && shared.online && c.end()) moved = true;
    }
    for (const p of shared.approvals) {
      if ([...cards.values()].some((c) => c.is(p))) continue;
      const c = card(p, apps, shared.home_folder, rearm);
      cards.set(key(p), c);
      box.append(c.element);
      moved = true;
    }
    const still = new Set(late.map((x) => key(x.request)));
    for (const [k, c] of lateCards) {
      if (!still.has(k) && shared.online && c.end()) moved = true;
    }
    for (const x of late) {
      const old = lateCards.get(key(x.request));
      if (old?.same(x)) continue;
      const c = lateCard(x, apps, shared.home_folder, rearm);
      if (old) old.element.replaceWith(c.element);
      else lateBox.append(c.element);
      lateCards.set(key(x.request), c);
      moved = true;
    }
    lateSection.hidden = lateCards.size === 0;
    const there = mark(shared.elsewhere);
    if (there !== farSeen) fill(far, section(shared.elsewhere));
    farSeen = there;
    far.hidden = shared.elsewhere.length === 0;
    fill(none, cards.size === 0 && empty(far.hidden ? "没有等你批准的请求" : "这一台没有等你批准的请求",
      h("p", {}, "规则里写了“先问我”的操作，会停在这里等你。"),
      h("a", { href: "#/rules" }, "看规则")));
    if (moved || online !== shared.online) rearm();
    online = shared.online;
    // 说过没有了，后来又出现：移过去
    if (lost && found()) {
      lost = false;
      fill(warning);
      focus();
    }
  }

  function focus() {
    const e = document.getElementById(`ask-${id}`)?.closest(".card");
    e?.scrollIntoView();
    e?.focus({ preventScroll: true });
    return !!e;
  }

  const visible = () => rearm();
  document.addEventListener("visibilitychange", visible);
  window.addEventListener("focus", visible);
  const clock = setInterval(() => cards.forEach((c) => c.tick()), 1000);
  fill(root, h("h1", {}, "待批准"),
    h("p", { class: "hint" }, "到时间没答复就算拒绝。"),
    warning, none, box, lateSection, far);
  draw();
  return {
    title: "待批准",
    changed,
    focus,
    stop: () => {
      clearInterval(clock);
      disarm();
      document.removeEventListener("visibilitychange", visible);
      window.removeEventListener("focus", visible);
    },
  };
}

const key = (p) => `${p.id} ${p.digest}`;
const remaining = (p) => {
  const s = Math.max(0, Math.round((p.expires - Date.now()) / 1000));
  return `还剩 ${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};

/** 从别的设备来看、不能替它批准的：看得到要做什么，按钮换成这句话。 */
const notHere = () => h("p", { class: "warning" }, `${onlyThere("批准")}，也可以在那里拒绝。`);

const hidden = (special) => special && h("p", { class: "warning" }, "里面有看不见的字符，已写成 \\u{…} 的样子；原有的 \\ 写成两个。");

/**
 * `apps`：各应用的名称、图标和颜色。`answered(批准没有)`：答复成了。asking.js 弹出来问时也用它，那时有 `popped`：
 * `close()` 收起来；填设置的卡过期了，`again()` 把刚才那一下再做一次（不能替用户再做的没有它）。
 * 返回的 `is(p)`：列表里的这一份是不是这张卡上的；填设置的卡，填一次就换一份，还是同一张。
 */
export function card(p, apps, home, rearm, answered, popped) {
  if (p.optional?.fill?.length > 0) return fillingCard(p, apps, rearm, answered, popped);
  const from = causedBy(p, apps);
  let over = false;
  let locked = true;
  let sending = false;
  const left = h("span", { class: "left" });
  const outcome = h("p", { class: "outcome", role: "status" });
  const note = h("input", { name: "note", autocomplete: "off", maxlength: "1000" });
  const title = `ask-${p.id}`;

  const changed = () => { approve.textContent = ways.label(); rearm(); };
  const ways = !p.truncated && (p.optional ? giving(p, changed) : p.send && howLong(p, from, changed));
  const answer = (allow, { always, whole_run = false, optional } = {}) => async (event) => {
    // 连按、按住回车都不算
    if (locked || over || sending || event.detail > 1) return;
    const way = allow && ways ? ways.value() : {};
    if (!way) return;
    whole_run ||= way.whole_run ?? false;
    optional ??= way.optional;
    sending = true;
    update();
    fill(outcome, "正在答复…");
    try {
      await run("answer", { id: p.id, digest: p.digest, allow, note: allow ? "" : note.value, whole_run, ...(way.always ? { always: way.always } : {}), ...(optional ? { optional } : {}) });
      let more = "";
      if (always) {
        // 已经批准了：规则加不上也不能说成没有答复
        more = await run("add_rule", { rule: {
          outcome: "allow", app: p.app, capability: "cmd.run",
          folders: [p.command.dir], commands: [p.command.text], note: "批准时选了以后都允许",
        } }).then(() => "，并加了一条规则", (e) => `，但规则没有加上，下次还会问你：${message(e)}`);
      }
      if (whole_run) more = from ? "，这次运行引起的这一条都允许" : "，这次运行里这一条都允许";
      if (way.always) more = from ? "，以后这样请求来的都允许；可以在它的权限里收回" : "，以后都允许；可以在它的权限里改回";
      if (optional === "give") more = "，以后你操作时它都有这个权限；可以在它的权限里收回";
      finish(allow ? `你批准了${more}` : optional === "refuse" ? "你没有给它，以后不会再问；可以在它的权限里改" : "你拒绝了");
      answered?.(allow);
    } catch (e) {
      sending = false;
      if (["stale", "not_found"].includes(e.code)) finish(message(e));
      else fill(outcome, h("span", { class: "error-text" }, message(e)));
    }
    rearm();
  };

  const approve = button("批准", answer(true), { class: "approve" });
  // 要权限的：“不给”是记住的选择；只是这一次不想做的另有一个
  const reject = ways && p.optional ? button("不给", answer(false, { optional: "refuse" }), { class: "reject" }) : button("拒绝", answer(false), { class: "reject" });
  const notNow = button("这次先不做，下次再问我", answer(false), { class: "link" });
  const always = button("批准，以后在这个目录都允许完全相同的命令", answer(true, { always: true }), { class: "link" });
  const whole = button(h("span", {}, from
    ? ["批准，", from(), "这次运行引起的，", called(p.app, apps), "的这一条都允许：", u(p.whole_run)]
    : ["批准，这次运行里都允许：", u(p.whole_run)]), answer(true, { whole_run: true }), { class: "link" });
  const buttons = [reject, ...(p.truncated ? [] : [approve]), ...(p.command && !p.truncated ? [always] : []),
    ...(p.whole_run && !p.send && !p.truncated ? [whole] : []), ...(ways && p.optional ? [notNow] : [])];
  const update = () => buttons.forEach((b) => { b.disabled = locked || over || sending; });

  const body = contents(p, apps, from, home);
  const foot = h("div", { class: "card-foot" },
    may("answer") ? [
      p.truncated && h("p", { class: "warning" }, "内容太长，上面显示的不完整，所以不能批准，只能拒绝。"),
      ways?.element,
      h("div", { class: "buttons decide" }, buttons),
      !p.optional && h("details", {}, h("summary", {}, "附上拒绝的理由"), field("会告诉对方；可以不填", note)),
    ] : notHere(),
    details(p, apps));
  const element = h("article", { class: "card", tabindex: "-1", "aria-labelledby": title },
    heading(p, apps, h("span", { class: "meta" }, time(p.since), left)), body, foot, outcome);

  function finish(text) {
    over = true;
    update();
    // 高度不变，下面的卡片就不会移上来
    element.style.minHeight = `${element.getBoundingClientRect().height}px`;
    element.classList.add("over");
    left.textContent = "";
    foot.hidden = true;
    fill(outcome, text);
  }
  const tick = () => {
    if (over) return;
    left.textContent = remaining(p);
  };
  tick();
  update();
  return {
    element, tick,
    is: (x) => key(x) === key(p),
    lock: (yes) => { locked = yes; update(); },
    end: () => {
      if (over || sending) return false;
      finish(ENDED);
      return true;
    },
  };
}
const ENDED = "这个请求不用答复了：已经过期、作废、在别处答复过了，或者你改成了“不允许”";

/** 没填完的：应用和哪一组 → 填过的几项。只在这个网页的内存里，再问同一组时接着填；密钥不留。 */
const unfinished = new Map();

/**
 * 要的权限还缺设置：先在这里填，再照填好的看要给什么，“存好并给它”一次存下。应用刚才那个请求是照没填时写的，
 * 不会做，所以不显示它的内容。没答复就什么都不存，关掉、过期时填过的先记着。
 */
function fillingCard(p, apps, rearm, answered, popped) {
  const which = JSON.stringify([p.app, p.optional.name]);
  let before = unfinished.get(which) ?? new Map();
  let over = false;
  let locked = true;
  let sending = false;
  let editing = true;
  let secrets = [];
  let inputs = [];
  const left = h("span", { class: "left" });
  const outcome = h("p", { class: "outcome", role: "status" });
  const inside = h("div", { class: "filling" });
  const buttons = h("div", { class: "buttons decide" });
  const o = () => p.optional;

  const act = (what, busy) => async (event) => {
    if (locked || over || sending || event.detail > 1) return;
    sending = true;
    update();
    fill(outcome, busy);
    try {
      await what();
    } catch (e) {
      if (["stale", "not_found"].includes(e.code)) ended(message(e));
      else fill(outcome, h("span", { class: "error-text" }, message(e)));
    }
    sending = false;
    update();
    rearm();
  };
  const say = (allow, text, optional) => act(async () => {
    const args = { id: p.id, digest: p.digest, allow, note: "", whole_run: false, ...(optional ? { optional } : {}) };
    // 新填的密钥这时才存：钥匙串锁着时由用户选
    await (allow ? storing("answer", args) : run("answer", args));
    unfinished.delete(which);
    finish(text);
    answered?.(allow);
  }, allow ? "正在存…" : "正在答复…");
  const ready = act(async () => {
    const values = {};
    const fresh = {};
    for (const [s, input, had] of inputs) {
      const given = input.given?.() ?? { id: await input.value() };
      if (given.fresh) fresh[s.key] = given.fresh;
      else if (given.id !== had || input.touched?.()) values[s.key] = given.id;
    }
    [p] = await run("fill_optional", { id: p.id, digest: p.digest, values, secrets: fresh });
    before = new Map();
    const empty = o().fill.filter((f) => !f.value);
    editing = empty.length > 0;
    draw();
    fill(outcome, editing && h("span", { class: "error-text" }, "还没有填：", u(empty.map((f) => f.spec.title).join("、"))));
    if (!editing) element.focus();
  }, "正在看…");

  const no = [button("不给", say(false, "你没有给它，以后不会再问；可以在它的权限里改", "refuse"), { class: "reject" })];
  const later = button("这次先不做，下次再问我", say(false, "这次没有做，填的没有留下"), { class: "link" });
  const update = () => over || buttons.querySelectorAll("button").forEach((b) => { b.disabled = locked || sending; });

  function draw() {
    if (!may("fill_optional")) return fill(inside, h("p", {}, "填好以后，还要看它要什么权限，再决定给不给。"));
    const sends = o().items.some((e) => e.of.permission === "net.send");
    if (editing) {
      inputs = o().fill.map((f) => {
        const s = { ...f };
        if (f.spec.type === "secret") {
          s.choices = usable(s, secrets);
          if (f.new_secret) s.choices = [{ id: f.value, title: "刚才粘贴的，还没有存" }, ...s.choices];
        } else if (before.has(f.key)) s.value = before.get(f.key);
        return [s, settingInput(s, () => {}), f.value ?? ""];
      });
      fill(inside, h("p", {}, before.size > 0 && "上次填的还在，接着填。", "填好以后，先给你看它要什么权限，再决定给不给。"),
        inputs.map(([s, input]) => field(u(s.spec.title), input.node, label(s))));
      fill(buttons, no, button("填好了，看它要什么", ready, { class: "approve" }), later);
    } else {
      fill(inside,
        o().fill.map((f) => h("div", { class: "argument" }, h("span", { class: "label" }, u(f.spec.title)),
          h("p", {}, f.new_secret ? "刚才粘贴的，批准后存进密钥库" : f.spec.type === "folder" || f.spec.type === "url" ? exact(f.value) : words(f.value)))),
        h("h3", {}, "要给它的权限，用于“", u(o().title), "”"),
        optionalItems(o().items, true),
        h("div", { class: "risk" },
          h("p", {}, "以后你在它的界面里操作时，它能直接用上面这些", sends && "；往网站提交的内容仍然每次先给你看", "。它自己运行时用不了。"),
          h("p", {}, "随时能在它的权限里收回。你刚点的这一下不会做，存好以后再点一次。")));
      fill(buttons, no, button("存好并给它", say(true, "存好了，也给了它。回到它的界面，再点一次就会做", "give"), { class: "approve" }),
        button("改填的", () => { editing = true; draw(); fill(outcome); rearm(); }, { class: "link" }), later);
    }
    update();
  }

  const title = `ask-${p.id}`;
  const app = apps.get(p.app);
  const element = h("article", { class: "card", tabindex: "-1", "aria-labelledby": title },
    h("header", {}, tile(app), h("div", {},
      h("h2", { id: title }, tag(["应用", "plain"]), " ", called(p.app, apps), "要先填好设置，才能用“", u(o().title), "”"),
      h("span", { class: "meta" }, time(p.since), left), app && warnOf(app.name, p.app, apps))),
    h("form", { class: "card-body", onsubmit: (e) => e.preventDefault() }, inside),
    h("div", { class: "card-foot" }, may("fill_optional") ? buttons : notHere()), outcome);

  function finish(text, more) {
    over = true;
    if (!more) element.style.minHeight = `${element.getBoundingClientRect().height}px`;
    if (inside.contains(document.activeElement)) element.focus({ preventScroll: true });
    element.classList.add("over");
    left.textContent = "";
    inside.parentElement.hidden = true;
    buttons.parentElement.hidden = !more;
    fill(buttons, more);
    fill(outcome, text);
  }
  /** 记下填到现在的，密钥除外；返回有没有。 */
  function keep() {
    const all = new Map(o().fill.map((f) => [f.key, f.value ?? ""]));
    if (editing) for (const [s, input] of inputs) if (s.spec.type !== "secret") all.set(s.key, input.value());
    for (const f of o().fill) if (f.spec.type === "secret" || !all.get(f.key).trim()) all.delete(f.key);
    if (all.size > 0) unfinished.set(which, all);
    else unfinished.delete(which);
    return all.size > 0;
  }
  const expired = () => Date.now() > p.expires - 1000;
  /** 没答复就结束了。填到一半过期的，能接着填；别的只说 `why`。 */
  function ended(why) {
    if (!keep() || !expired()) return finish(why);
    finish(`等了 ${Math.round((p.expires - p.since) / 60000)} 分钟，这次没有做成。`, [
      h("p", {}, "你填的还在", o().fill.some((f) => f.spec.type === "secret") && "，密钥要重新粘贴", "。", !popped?.again && "在它的界面里再来一次，就能接着填。"),
      popped?.again ? button("接着填", popped.again, { class: "primary" })
        : popped ? button("知道了", popped.close)
        : h("a", { class: "button", href: `#/open/${encodeURIComponent(p.app)}` }, "回到它的界面")]);
  }
  const tick = () => {
    if (!over) left.textContent = remaining(p);
  };
  // 在别处填过一半的，接着看
  editing = o().fill.some((f) => !f.value);
  draw();
  tick();
  if (may("fill_optional") && o().fill.some((f) => f.spec.type === "secret")) {
    run("secrets").then((all) => {
      secrets = all;
      // 已经在填的不动它
      if (editing && !over && inputs.every(([, i]) => !i.dirty())) draw();
    }, () => {});
  }
  return {
    element, tick,
    is: (x) => x.id === p.id && (sending || x.digest === p.digest),
    lock: (yes) => { locked = yes; update(); },
    end: () => {
      if (over || sending) return false;
      ended(ENDED);
      return true;
    },
    /** 收起来以前记下填到哪里。 */
    leave: () => over || keep(),
    /** 填到一半过期了，等用户接着填。 */
    unfinished: () => expired() && (over ? unfinished.has(which) : keep()),
  };
}

/** 往网站提交：批准这一次、这次运行，还是以后。后两种说清楚再点“批准”，不会一点就成。
 * 别的应用请求它提交的，“以后都允许”只管这样请求来的。 */
function howLong(p, from, changed) {
  const s = p.send;
  const form = terms(s.auto);
  // 上面已经说了的不重复
  const notes = s.notes.filter((x) => !/^以后.*往这里提交/s.test(x));
  const only = ["只管这个应用往 ", u(s.site), " 提交", from && ["，并且是", from(), "引起的"], "。"];
  const more = {
    run: () => h("div", { class: "risk" }, h("p", {}, "这次运行里，它后面要提交的内容不会先给你看，发出去的收不回。"),
      h("p", {}, only, `最多再自动提交 ${s.batch} 次，到了再问你。`)),
    always: () => h("div", { class: "risk" }, h("p", {}, "以后", from ? [from(), "请求它提交的"] : "它要提交的", "内容不会先给你看，发出去的收不回。"),
      h("p", {}, "只管这个应用往 ", u(s.site), " 提交；换了网站、换了那个密钥里的网址，或能提交的内容变了，会重新问。随时能在它的权限里",
        from ? "收回。" : "改回“每次问我”。"),
      notes.length > 0 && list(notes.map((x) => u(x))), whole(s.full), form.element),
  };
  const labels = { once: "批准", run: "批准，这次运行里都允许", always: from ? "批准，以后这样请求的都允许" : "批准，以后都允许" };
  const words = { once: "只这一次", run: "这次运行里都允许", always: from ? ["以后", from(), "请求它的都允许"] : "以后都允许" };
  let way = "once";
  const box = h("div", { "aria-live": "polite" });
  const pick = (w) => h("label", { class: "check" }, h("input", {
    type: "radio", name: `how-long-${p.id}`, value: w, checked: w === way,
    onchange: () => { way = w; fill(box, more[w]?.()); changed(); },
  }), h("span", {}, words[w]));
  return {
    element: h("fieldset", { class: "how-long" }, h("legend", {}, "批准的话"),
      s.again && h("p", { class: "warning" }, u(s.again), "。", s.always && `想改的话，选${from ? "下面最后一项" : "“以后都允许”"}。`), pick("once"), pick("run"), s.always && pick("always"), box),
    label: () => labels[way],
    value: () => {
      if (way === "run") return { whole_run: true };
      if (way !== "always") return {};
      const always = form.value();
      return always && { always };
    },
  };
}

/** 用到时才要的权限：整组都有什么，和给一次还是以后都给。给了以后往网站提交的仍然每次问。 */
function giving(p, changed) {
  const o = p.optional;
  const sends = o.items.some((e) => e.of.permission === "net.send");
  const words = { once: "只这一次", give: "给它，以后也能用" };
  const more = {
    once: () => h("p", { class: "hint" }, "只管你刚点的这一下，下次用到再问你。"),
    give: () => h("div", { class: "risk" },
      h("p", {}, "以后你在它的界面里操作时，它能直接用上面这些", sends && "；往网站提交的内容仍然每次先给你看", "。它自己运行时用不了。"),
      h("p", {}, "随时能在它的权限里收回", sends && "，已经发出去的收不回", "。")),
  };
  let way = "once";
  const box = h("div", { "aria-live": "polite" }, more.once());
  const pick = (w) => h("label", { class: "check" }, h("input", {
    type: "radio", name: `giving-${p.id}`, value: w, checked: w === way,
    onchange: () => { way = w; fill(box, more[w]()); changed(); },
  }), words[w]);
  return {
    element: h("div", { class: "giving" },
      h("h3", {}, "要先给它权限，用于“", u(o.title), "”"),
      optionalItems(o.items, true),
      h("fieldset", { class: "how-long" }, h("legend", {}, "批准的话"), pick("once"), pick("give"), box)),
    label: () => (way === "give" ? "批准，给它权限" : "批准"),
    value: () => (way === "give" ? { optional: "give" } : {}),
  };
}

/** 别的应用请求它做的：第一个是引起的，后面是经过的。每次调用都新画一份。 */
function causedBy(p, apps) {
  const [by, ...through] = p.askers ?? [];
  return by && (() => [called(by, apps), through.length > 0 && ["（经过 ", through.map((a, i) => [i > 0 && "、", called(a, apps)]), "）"]]);
}

/** 一句话：谁想做什么。应用自己定的约定，标题是它自己说的，不放进这句话。 */
function heading(p, apps, meta) {
  const app = p.app !== "agent" && apps.get(p.app);
  const c = p.contract;
  const by = c?.by_app && called(c.by_app, apps);
  return h("header", {}, tile(p.app === "agent" ? { icon: "terminal" } : app),
    h("div", {}, h("h2", { id: `ask-${p.id}` },
      p.app === "agent" ? "agent" : [tag(["应用", "plain"]), " ", called(p.app, apps)], p.app === "agent" ? " 想" : "想",
      c ? ["请", by ?? "别的应用", c.ours ? ["做：", u(c.title ?? "")] : "做一件事"] : want(p)), meta,
    app && warnOf(app.name, p.app, apps)));
}
const warnOf = (name, id, apps) => {
  const why = mistakable(name, id, apps);
  return why && h("p", { class: "warning" }, why, "。看清编号：", u(id, "id"));
};

/** 参数原样写出来时，核心给的那句话是什么样。一样就不重复；不一样（如重定向）要显示。 */
const plainly = {
  "fs.list": (a) => `列出 ${a.dir}`, "fs.move": (a) => `把 ${a.from} 移动到 ${a.to}`,
  "fs.copy": (a) => `把 ${a.from} 复制到 ${a.to}`, "fs.trash": (a) => `把 ${a.path} 移到回收站`, "fs.checksum": (a) => `算 ${a.path} 的校验和`,
  "fs.read": (a) => `读取 ${a.path}`, "fs.read_raw": (a) => `原样读取 ${a.path}`, "fs.read_image": (a) => `看图片 ${a.path}${a.page ? ` 第 ${a.page} 页` : ""}`,
  "fs.create": (a) => `新建 ${a.path}`, "fs.append": (a) => `在 ${a.path} 末尾加内容`, "fs.replace": (a) => `把 ${a.path} 整个换成新的内容`,
  "fs.write": (a) => `写入 ${a.path}`, "fs.edit": (a) => `修改 ${a.path}`,
  "net.get": (a) => `读取 ${a.url}${a.secret ? `，带上密钥 ${a.secret}` : ""}`,
  "net.send": (a) => URL.canParse(a.url) && `向 ${new URL(a.url).hostname} 提交内容：${a.method} ${a.url}，${a.secret ? `带上密钥 ${a.secret}` : "不带密钥"}`,
  "notify": (a) => `通知“${a.title}”：${a.body}`,
};
function told(p, apps) {
  const c = p.contract;
  const to = sendsTo(p);
  const same = c ? `请求 ${apps.get(c.by_app)?.name} ${p.capability}：${c.title}`
    // 整个网址是密钥的，“发到”那里写了
    : p.capability === "net.send" && to?.kind === "address" ? `向 ${siteIn(to.value)} 提交内容：${p.detail.split("\n")[0]}`
    : plainly[p.capability]?.(p.args ?? {});
  return p.summary !== same && h("p", {}, exact(p.summary));
}

const picked = (p) => p.resources.some((r) => r.kind === "picked");

/** 实际涉及的位置里，从参数看不出来的：路径经过符号链接、相对路径、别的网站。 */
function elsewhere(p, home) {
  const a = p.args ?? {};
  const written = (["fs.move", "fs.copy"].includes(p.capability) ? [a.from, a.to] : [a.path ?? a.dir])
    .map((x) => (typeof x === "string" && home ? x.replace(/^~(?=\/|$)/, home) : x));
  let n = 0;
  return p.resources.filter((r) => {
    if (r.kind === "path") return r.value !== written[n++];
    if (r.kind === "secret") return r.value !== a.secret;
    if (r.kind === "event") return r.value !== a.type;
    if (r.kind === "mailbox") return r.value !== a.mailbox;
    // “发到”那里、说明里写了
    if (["address", "picked", "port"].includes(r.kind)) return false;
    return !(["net.get", "net.send"].includes(p.capability) ? URL.canParse(a.url) && new URL(a.url).hostname === r.value : p.summary.includes(`（${r.value}）`));
  });
}
const places = { path: "实际位置", domain: "网站", event: "事件类型", secret: "带上密钥", mailbox: "邮箱" };

/** 批准前一定要看到的：对象、交出去的全部内容、交给谁。`home`：`~` 是哪里。 */
function contents(p, apps, from, home) {
  const c = p.command;
  const k = p.contract;
  const to = sendsTo(p);
  const items = !p.handed?.same && p.items;
  return h("div", { class: "card-body" },
    p.optional && h("p", {}, "这要用到“", u(p.optional.title), "”的权限，你还没有给它。先看这次要做什么，最后是它要的权限。"),
    from && h("p", {}, "由应用", from(), "引起，不是它自己要做的。"),
    c ? [
      hidden(c.special), verbatim(c.lines),
      object("在这个文件夹里执行", exact(c.dir)), c.dir !== c.workdir && object("能改的范围", exact(c.workdir)),
    ] : [
      told(p, apps),
      k && [
        !k.ours && h("p", {}, "这件事是应用自己定的，不是 wishledger 定的。它自己说是：“", u(k.title ?? ""), "”"),
        k.by_app ? object("交给", handler(k, apps)) : h("p", { class: "warning" }, "现在没有应用来做它。"),
      ],
      p.capability === "net.send" ? [
        to?.kind === "address" ? object("发到", exact(siteIn(to.value)), h("span", { class: "hint" }, "（整个网址都是密钥，名字是 ", exact(p.args?.secret ?? "?"), "）"))
          : [object("发到", exact(to ? siteIn(to.value) : "?")), object("密钥", p.args?.secret ? exact(p.args.secret) : "不带密钥")],
        p.handed && handedOver(p.handed, apps),
        items && [h("h3", {}, "内容"), sendItems(items)],
        h("h3", {}, items || p.handed ? "原始请求，要发出去的全部内容" : "要发出去的全部内容"), inFull(p.detail.replace(/\n+$/, "")),
        h("p", { class: "hint" }, "批准以后发出的就是这一份，发出去收不回。"),
      ]
        : p.detail ? [given("path", p.args?.path), h("h3", {}, "改动（+ 加上，- 去掉）"), diff(p.detail, !!p.args?.path)]
        : p.fields?.length > 0 ? p.fields.map(handed)
        // 端口的编号人看不懂，哪台设备的哪一条在说明里（不是应用写的）
        : p.capability.startsWith("port.") ? null
        // 当场选的只有编号，文件名在说明里
        : Object.entries(p.args ?? {}).filter(([, v]) => !(picked(p) && String(v).startsWith("picked:"))).map(([name, v]) => given(name, v, p.capability)),
      elsewhere(p, home).map((r) => object(places[r.kind], exact(r.value))),
    ],
    p.reason && h("p", { class: "hint" }, "它说的原因：“", u(p.reason), "”"));
}

const object = (label, ...value) => h("div", { class: "argument" }, h("span", { class: "label" }, label), h("p", {}, value));

/** 交给哪个应用做，和它能把内容带去哪里。 */
function handler(k, apps) {
  const name = apps.get(k.by_app)?.name;
  const powers = name && k.handled_by?.startsWith(`${name}：`) ? k.handled_by.slice(name.length + 1) : k.handled_by;
  return [tag(["应用", "plain"]), " ", called(k.by_app, apps), h("span", { class: "hint" }, " ", u(powers ?? "")), name && warnOf(name, k.by_app, apps)];
}

/** 一个参数：短的一行，长的一块。 */
function given(name, v, capability = "") {
  if (v === undefined) return null;
  const plain = argumentValue(capability, name, v);
  return h("div", { class: "argument" }, h("span", { class: "label" }, argumentName(capability, name) ?? u(name)),
    v === null ? h("p", { class: "hint" }, "没有写") : plain ? h("p", {}, plain) : words(typeof v === "string" ? v : JSON.stringify(v)));
}

/** 核心从真正要发的正文里逐项列出来的，一项占一行；列不出来就说明，看下面原始的。 */
function sendItems({ items, why }) {
  if (why) return h("p", { class: "warning" }, "没有逐项列出：", u(why), "。请看下面的原始请求。");
  if (items.length === 0) return h("p", { class: "hint" }, "里面没有内容。");
  const value = (v) => (v.kind === "text" ? exact(v.text)
    : v.kind === "long" ? [v.start && [exact(v.start), "… "], h("span", { class: "hint" }, `（只是开头，共 ${v.lines > 1 ? `${v.lines} 行、` : ""}${v.chars} 字，全文在下面）`)]
    : h("span", { class: "hint" }, v.kind === "group" ? (v.count > 0 ? `（${v.count} 项）` : "（没有内容）") : v.kind === "empty" ? "（空的）" : "（没有值）"));
  return h("ul", { class: "send-items" }, items.map((i) => h("li", { class: `depth-${i.depth}` },
    h("span", { class: "label" }, i.name.nth ? `第 ${i.name.nth} 个` : exact(i.name.name), "："), value(i.value))));
}

/** 应别的应用的请求提交的：那个应用交来了什么，要发的是不是就是这些。是不是，原始请求都在下面。 */
function handedOver(x, apps) {
  return [
    h("h3", {}, called(x.from, apps), "交给它的"),
    !x.ours && h("p", { class: "hint" }, "各项叫什么，是应用自己定的。"),
    x.too_long ? h("p", {}, `太长，没有列出来，一共 ${size(x.too_long)}。`)
      : x.fields?.length > 0 ? x.fields.map(handed) : h("p", { class: "hint" }, "没有交来内容。"),
    h("p", {}, x.same ? "要发出去的文字就是这些，一字不差。" : "要发出去的以下面的为准，和它交来的不一定一样。"),
  ];
}

/** 全部显示，不收起来。 */
function inFull(text) {
  const { lines, special } = exactLines(text);
  return [hidden(special), verbatim(lines)];
}

function words(text) {
  const { lines, special } = exactLines(text);
  return [hidden(special), lines.length === 1 && text.length <= 300 ? h("p", {}, h("bdi", { class: "exact" }, withSpaces(lines[0]))) : clipped(lines)];
}

/** 照约定列出的一项：这一次实际交出的内容。 */
function handed(f) {
  const b = f.binary;
  return h("div", { class: "argument" },
    h("span", { class: "label" }, f.title ? u(f.title) : [u(f.name, "id"), "（约定里没有写这一项）"]),
    b ? h("p", {}, u(b.what), `。大小 ${size(b.bytes)}。`)
      : [f.decoded && h("p", { class: "hint" }, "它交出的是二进制的写法，解开后是下面的文字。"), words(f.text)]);
}
const size = (n) => (n < 1024 ? `${n} 字节` : n < 1024 ** 2 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1024 ** 2).toFixed(1)} MB`);

function diff(text, named) {
  const { lines, special } = exactLines(text.replace(/\n+$/, ""));
  // 开头两行是文件名，上面有了
  const head = named && lines[0].startsWith("--- ") && lines[1]?.startsWith("+++ ");
  return [hidden(special), clipped(head ? lines.slice(2) : lines, true)];
}

/** 不看也能决定的：为什么问、模型的看法、约定、编号、校验和。 */
function details(p, apps, ...more) {
  const k = p.contract;
  const agent = p.app === "agent";
  return h("details", { class: "ask-details" }, h("summary", {}, "细节"),
    facts([
      ["为什么问你", basis(p.basis)],
      ...p.asked.map((a) => ["询问", asked(a)]),
      p.task && ["你交给它的任务", inlineOrBlock(p.task)],
      p.command && ["最长", `${p.command.timeout_seconds} 秒`],
      !agent && ["应用", named(apps.get(p.app)?.name ?? p.app, p.app)],
      k?.by_app && ["由谁来做", [named(apps.get(k.by_app)?.name ?? k.by_app, k.by_app), ` 版本 ${k.by_version}`]],
      k && ["约定", [k.ours ? "wishledger 定的 " : "应用自己定的 ", u(p.capability, "id")]],
      ...(p.fields ?? []).flatMap((f) => [
        f.title && f.meaning && [["“", u(f.title), "”在约定里的意思"], u(f.meaning)],
        f.binary && [["“", u(f.title ?? f.name), "”的校验和"], [`${f.binary.bytes.toLocaleString("zh-CN")} 字节，`, u(f.binary.sha256, "id")]],
      ]),
      ...p.resources.filter((r) => r.kind === "path").map((r) => ["实际位置", exact(r.value)]),
      ...more,
    ]),
    (k || p.capability in capabilities) && h("p", {}, button("看约定", () => contract([p.capability], agent ? null : p.app), { class: "link" })));
}

/** 没等到答复的一个：批准就重新运行一次。 */
function lateCard(x, apps, home, rearm) {
  const p = x.request;
  let over = false;
  let locked = true;
  let sending = false;
  const outcome = h("p", { class: "outcome", role: "status" });
  const what = JSON.stringify(x);

  const act = (text, f) => async (event) => {
    if (locked || over || sending || event.detail > 1) return;
    sending = true;
    update();
    fill(outcome, text);
    try {
      finish(await f());
    } catch (e) {
      sending = false;
      if (["stale", "not_found"].includes(e.code)) finish(message(e));
      else fill(outcome, h("span", { class: "error-text" }, message(e)));
    }
    rearm();
  };
  const again = (allow) => act("正在重新运行；它可能还会问你别的…", async () => {
    const d = await run("rerun", { request: p.id, digest: p.digest, allow });
    return [d.entry.error ? "重新运行了，但没有做完。" : "重新运行了：", !d.entry.error && u(d.entry.summary), " ",
      h("a", { href: `#/timeline?run=${d.entry.run_id}` }, "看这次运行")];
  });
  const dismiss = button("不允许", act("正在答复…", async () => {
    await run("dismiss", { request: p.id });
    return "你没有允许，不再重新运行";
  }), { class: "reject" });
  const ask = button("重新运行，到时再问我", again(false));
  const approve = button("批准，重新运行一次", again(true), { class: "approve" });
  const buttons = [dismiss, ...(x.blocked ? [] : [ask, ...(x.ask_again ? [] : [approve])])];
  const update = () => buttons.forEach((b) => { b.disabled = locked || over || sending; });

  const foot = h("div", { class: "card-foot" },
    h("p", { class: "hint" }, "没等到的原因：", u(x.why), "。", x.run_id && h("a", { href: `#/timeline?run=${x.run_id}` }, "看那次运行")),
    x.done_total > 0 && h("div", { class: "warning" },
      `那次运行已经做了 ${x.done_total} 件事，重新运行会从头再来，可能再做一遍：`,
      list([...x.done.map((t) => u(t)), ...(x.done_total > x.done.length ? ["…"] : [])], "plain")),
    may("rerun") ? [
      x.blocked ? h("p", { class: "warning" }, "现在不能重新运行：", u(x.blocked), "。")
        : x.ask_again && h("p", { class: "warning" }, "不能直接批准：", u(x.ask_again), "。可以重新运行，到时再问你。"),
      h("div", { class: "buttons decide" }, buttons),
    ] : notHere(),
    details(p, apps, x.run_id && ["那次运行", [x.app !== p.app && ["应用", called(x.app, apps), "，"], u(x.cause)]]));
  const element = h("article", { class: "card", tabindex: "-1", "aria-labelledby": `ask-${p.id}` },
    heading(p, apps, h("span", { class: "meta" }, time(p.since), h("span", {}, "留到 ", time(x.until)))),
    contents(p, apps, causedBy(p, apps), home), foot, outcome);

  function finish(text) {
    over = true;
    update();
    element.style.minHeight = `${element.getBoundingClientRect().height}px`;
    element.classList.add("over");
    foot.hidden = true;
    fill(outcome, text);
  }
  update();
  return {
    element,
    lock: (yes) => { locked = yes; update(); },
    same: (y) => over || sending || JSON.stringify(y) === what,
    end: () => {
      if (over || sending) return false;
      finish("这个请求已经答复过、过期了，或又问过一次");
      return true;
    },
  };
}

const facts = (items) => h("dl", { class: "facts" }, items.filter(Boolean).map(([k, v]) => [h("dt", {}, k), h("dd", {}, v)]));
