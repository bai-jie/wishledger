// 应用界面里的对话（部件 chat）：两边的话由应用给；正在写的回答、模型名称、停止由系统画，
// 应用拿不到也画不出：它们贴在窗口底边的输入框上，那里没有别的部件能放。
// 回答写到哪里由命令 chat_progress 问，只取新写的；一次提问是一次界面操作（view.js 的 act）。

import { h, u } from "/dom.js";
import { appIcon, icon } from "/icons.js";
import { spent } from "/progress.js";
import { rich } from "/rich.js";
import { blank, calm, el, morphChildren, note, table } from "/widgets.js";

/** 先显示几条，往前翻一次多几条。 */
const FIRST = 60;
/** 多久问一次写到哪里；没在看时更久。 */
const EVERY = 250;
/** 离底边这么近，新写的就跟着往下走。 */
const NEAR = 90;
/** 手机上回车是换行，用按钮发送。 */
const typing = () => !matchMedia("(pointer: coarse)").matches;

/**
 * `progress(request, from)`、`stop(request)`：命令 chat_progress、stop_chat；没有就只画存着的。
 * `refresh()`：回答完了，把应用的界面再取一次。`again()`：重画这一块界面。
 */
export function chats({ api, act, off, busy, again, root, keyOf, place }) {
  let draft = "";
  /** 刚说的、应用还没存下来的；`text` 没有就是再试一次 */
  let sent = null;
  /** 上一次为什么没有回答 */
  let why = null;
  /** 正在写的：{ request, model, stage, …, text } */
  let now = null;
  let halting = false;
  let count = FIRST;
  let timer;
  let watching = false;
  let stopped = false;
  /** 跟着新写的往下走；用户往上翻了就不跟 */
  let follows = true;
  let touched = 0;
  let last = null;
  let mine;

  // 这几个一直是同一个元素，重画时留着
  const live = h("div", { class: "ui-says-live ui-rich", "aria-live": "off" });
  const strip = h("div", { class: "ui-chat-state guard", role: "status" });
  const clock = h("span", { class: "clock", "aria-hidden": "true" });
  const fixed = (cls) => note(h("div", { class: cls }), { key: cls, same: cls });

  const running = () => busy.has(mine) || (now !== null && !now.done);
  const box = () => root.querySelector(".ui-chat");

  // ---------- 正在写的 ----------

  function watch() {
    if (watching || stopped || !api) return;
    watching = true;
    step();
  }
  async function step() {
    clearTimeout(timer);
    if (stopped) return;
    if (document.hidden) {
      timer = setTimeout(step, 4 * EVERY);
      return;
    }
    let wait = EVERY;
    try {
      const p = await api.progress(now?.request, now?.next ?? 0);
      if (stopped) return;
      if (p) take(p);
      else if (now && !now.done) {
        now.done = true;
        // 是这一页发出去的，做完那次操作会重画；不是的（重新打开过网页）自己取一次
        if (!busy.has(mine)) {
          await api.refresh();
          if (stopped) return;
        }
        again();
      }
      if (!p && !busy.has(mine)) {
        watching = false;
        return;
      }
    } catch {
      wait = 8 * EVERY;
    }
    timer = setTimeout(step, wait);
  }

  function take(p) {
    const fresh = now?.request !== p.request;
    const text = p.from > 0 ? now.text + p.text : p.text;
    const was = now;
    now = { ...p, text };
    if (halting && !p.stopping) api.stop(p.request).catch(() => {});
    if (fresh || was.done) again();
    paintLive(fresh || p.text !== "" || was.text.length !== text.length);
  }

  function paintLive(more) {
    if (more || !live.firstChild) {
      const text = now?.text ?? "";
      morphChildren(live, h("div", {}, text.trim() ? rich(text, { live: true, table }) : h("span", { class: "dots", "aria-hidden": "true" }, h("i"), h("i"), h("i"))));
    }
    const a = now?.answer;
    const [says, extra] = halting || now?.stopping ? ["正在停止…"]
      : !now ? ["正在发送…"]
        : now.asking ? ["等你批准，才会发给模型", h("a", { href: "#/approvals" }, "去看看")]
          : [{ queued: "在等别的提问答完", waiting: "已经发出去，在等它开始", thinking: "正在想", writing: "正在写" }[a.stage]];
    const key = JSON.stringify([says, now?.model]);
    if (strip.dataset.key !== key) {
      strip.dataset.key = key;
      strip.replaceChildren(h("i", { class: "pulse", "aria-hidden": "true" }), h("span", {}, says), ...[extra].filter(Boolean),
        now?.model ? h("span", { class: "model" }, u(now.model)) : "", clock);
    }
    const time = a && !now.asking && a.ms >= 1000 ? spent(a.ms) : "";
    if (clock.textContent !== time) clock.textContent = time;
    end();
  }

  // ---------- 跟着往下走 ----------

  const page = document.scrollingElement;
  const near = () => page.scrollHeight - window.innerHeight - window.scrollY < NEAR;
  function end(now_) {
    if (!follows && !now_) return;
    follows = true;
    requestAnimationFrame(() => {
      if (stopped || !box()) return;
      window.scrollTo({ top: page.scrollHeight, behavior: now_ && !calm() ? "smooth" : "instant" });
    });
  }
  function onScroll() {
    // 只认用户自己滚的：内容变长时也会触发
    const is = near();
    if (is === follows || (!is && Date.now() - touched > 1500)) return;
    follows = is;
    box()?.classList.toggle("away", !follows);
  }
  const touch = () => { touched = Date.now(); };
  const moves = ["wheel", "touchmove", "keydown", "pointerdown"];

  /** 手机的浏览器里，键盘盖在页面上，不缩小页面：自己让开。安卓版的外壳已经缩小了。 */
  function room() {
    const v = window.visualViewport;
    const under = v ? Math.max(0, Math.round(window.innerHeight - v.height - v.offsetTop)) : 0;
    root.style.setProperty("--keys", `${under > 60 ? under : 0}px`);
    end();
  }

  // ---------- 说一句 ----------

  function say(v, at, text) {
    if (off(mine) || running()) return;
    sent = { text };
    why = null;
    halting = false;
    now = null;
    live.replaceChildren();
    if (text !== undefined) draft = "";
    act(v.action, text === undefined ? {} : { text }, text === undefined ? "再试一次" : "发送", mine, { from: "chat" });
    follows = true;
    again();
    paintLive(true);
    watch();
    end(true);
  }

  function halt() {
    halting = true;
    if (now) api.stop(now.request).catch(() => { halting = false; again(); });
    again();
    paintLive();
  }

  // ---------- 画 ----------

  const user = (text) => h("div", { class: "words" }, text.split("\n").map((l) => h("p", {}, l)));
  const said = (m) => note(h("li", { class: m.role }, h("span", { class: "vh" }, m.role === "user" ? "你说" : "它说"),
    m.role === "user" ? user(m.text) : h("div", { class: "words ui-rich" }, rich(m.text, { table }))), { key: `${m.role} ${m.text}`, same: `${m.role} ${m.text}` });

  function draw(v, at) {
    mine = `c${keyOf(v.action)}`;
    const all = v.messages;
    const tail = all.at(-1);
    const doing = busy.has(mine);
    // 应用存下来了，或那次操作做完了，就以它给的为准
    if (sent && tail?.role === "user" && tail.text.trim() === sent.text?.trim()) sent = { kept: true };
    if (now?.done && (tail?.role === "model" || !doing)) now = null;
    if (sent && !doing) {
      // 没有存下来，说的话放回输入框
      const kept = all.slice(-3).some((m) => m.role === "user" && m.text.trim() === sent.text?.trim());
      if (sent.text !== undefined && !kept && !draft) draft = sent.text;
      sent = null;
      halting = false;
    }
    if (last !== null && last !== all.length && tail?.role === "model") why = null;
    last = all.length;
    const going = running();
    if (!going) halting = false;
    if (api && (going || tail?.role === "user")) queueMicrotask(watch);
    const from = Math.max(0, all.length - count);
    const waits = sent?.text;
    const open = !going && tail?.role === "user" && waits === undefined;
    const none = all.length === 0 && waits === undefined && !going;
    const dead = off(mine) && !going;
    const send = (e) => {
      e?.preventDefault();
      const text = draft.trim();
      if (text) say(v, at, text);
    };
    const button = going
      ? note(place(el("button", { type: "button", class: "ui-halt", disabled: halting || !api, "aria-label": "停止", title: "停止", onclick: halt }, h("i")), `${at}/halt`, { name: "halt" }, "停止"), { spot: `${mine}halt`, key: "halt" })
      : note(place(el("button", { type: "submit", class: "ui-send", disabled: dead || !draft.trim(), "aria-label": "发送", title: "发送" }, icon("up")), `${at}/send`, v.action, "发送"), { spot: `${mine}send`, key: "send" });
    const field = note(el("textarea", {
      name: "ui-say", rows: "1", autocomplete: "off", maxlength: "20000", "aria-label": "说点什么", placeholder: going ? "它答完就能接着说" : "说点什么", value: draft, disabled: dead,
      oninput: (e) => {
        const had = !!draft.trim();
        draft = e.currentTarget.value;
        grow(e.currentTarget);
        if (had !== !!draft.trim()) {
          const b = e.currentTarget.form?.querySelector(".ui-send");
          if (b) b.disabled = !draft.trim();
        }
      },
      onkeydown: (e) => {
        // 选字时的回车不算；keyCode 是给说不清的旧浏览器的
        if (e.key !== "Enter" || e.shiftKey || e.isComposing || e.keyCode === 229 || !typing()) return;
        e.preventDefault();
        send();
      },
    }), { spot: `${mine}say` });
    return note(h("div", { class: `ui-chat${follows || near() ? "" : " away"}` },
      (from > 0 || v.earlier > 0) && h("div", { class: "ui-chat-more" }, from > 0
        ? note(el("button", { type: "button", class: "link", onclick: older }, "显示更早的"), { spot: `${mine}older` })
        : h("p", {}, `更早的 ${v.earlier} 条没有显示`)),
      none ? note(blank(v.empty, appIcon("chat")), { key: "empty" }) : h("ol", { class: "ui-says", role: "log", "aria-label": "对话" }, all.slice(from).map(said),
        waits !== undefined && said({ role: "user", text: waits })),
      going && fixed("ui-says-live"),
      open && h("div", { class: "ui-chat-again" }, h("div", {}, why ?? "这句还没有回答。"),
        note(place(el("button", { type: "button", class: "ui-press", disabled: dead, onclick: () => say(v, at) }, h("span", {}, "再试一次")), `${at}/again`, v.action, "再试一次"), { spot: `${mine}again` })),
      h("div", { class: "ui-chat-foot" },
        api && note(el("button", { type: "button", class: "ui-chat-end", "aria-label": "到最新", onclick: () => { box()?.classList.remove("away"); end(true); } }, icon("down"), "到最新"), { spot: `${mine}end` }),
        going && fixed("ui-chat-state"),
        el("form", { class: "ui-say", onsubmit: send }, field, button))), { key: "chat" });
  }

  function older() {
    // 上面多出来的不推动正在看的
    const [height, y] = [page.scrollHeight, window.scrollY];
    follows = false;
    count += FIRST;
    again();
    window.scrollTo(0, y + page.scrollHeight - height);
  }

  /** 输入框跟着字变高；认识 field-sizing 的浏览器自己会。 */
  function grow(e) {
    if (CSS.supports("field-sizing", "content")) return;
    e.rows = 1;
    e.rows = Math.min(6, Math.max(1, Math.round((e.scrollHeight - 20) / 22)));
  }

  let settled = false;
  return {
    draw,
    /** 画好了：放回一直留着的那几个，第一次就到最新的一句。 */
    settle() {
      const at = box();
      if (!at) return;
      for (const [cls, mine_] of [["ui-says-live", live], ["ui-chat-state", strip]]) {
        const here = at.querySelector(`.${cls}`);
        if (here && here !== mine_) here.replaceWith(note(mine_, { key: cls, same: cls }));
      }
      if (running()) paintLive(!live.firstChild);
      if (settled) return end();
      settled = true;
      document.addEventListener("scroll", onScroll, { passive: true });
      for (const t of moves) window.addEventListener(t, touch, { passive: true });
      window.visualViewport?.addEventListener("resize", room);
      window.addEventListener("resize", room);
      // 对话在最后，才从最新的看起
      follows = api !== undefined && !at.nextElementSibling;
      end();
    },
    /** 没有回答成：为什么，画在那一句下面。 */
    failed(content) { why = content; },
    stop() {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener("scroll", onScroll);
      for (const t of moves) window.removeEventListener(t, touch);
      window.visualViewport?.removeEventListener("resize", room);
      window.removeEventListener("resize", room);
    },
  };
}
