// 应用界面。外框（名称、状态、结果、可能发给谁）由系统画；框里的部件照应用的描述画，
// 种类固定，见 crates/core/src/ui/view.rs。应用的话都放在框里，或在前面写明是它说的。

import { appBar } from "/appbar.js";
import { colored } from "/effects.js";
import { opened } from "/look.js";
import { onPhone, run, runWithFiles } from "/api.js";
import { action, button, empty, escape, feel, fill, h, hush, message, turns, u } from "/dom.js";
import { firstReminder, hearing, photo } from "/phone.js";
import * as prefill from "/prefill.js";
import { board } from "/widgets.js";
import { watchTap } from "/asking.js";
import { skipped } from "/apps.js";
import { filing } from "/files.js";
import { cannotDraw, failedRun, place } from "/fix.js";
import { flick, moving } from "/touch.js";
import { appTitle, flags, notDone, tag } from "/words.js";

/** 两次自动重画至少隔多久。 */
const GAP = 2000;
/** 应用说到什么时刻再画一次的，接连几次至少隔多久。 */
const AGAIN = 10_000;
/** 搜的字停多久没变才去找。 */
const TYPED = 350;
/** 离上一下多久之内算同一次双击；连着勾几件事比这慢。 */
const DOUBLE = 350;
/** 夹在系统的话里的应用的字、角上的说明，最多多长、几条。 */
const LABEL = 40;
const SAYS = 100;
const LATE = 5;
/** 顺利做完的那一行停多久；手指、鼠标或键盘停在上面，或没在看这个网页时不收。 */
const BRIEF = 8000;
/** 做成了也没有要撤销的；别的能力撤销不了时都要说出来，新加的也是。 */
const NOTHING_TO_UNDO = ["fs.list", "fs.read", "fs.read_raw", "fs.read_image", "fs.checksum", "sys.info", "mail.list", "mail.read", "mail.attachment", "time.now", "random.bytes", "net.get", "llm.ask", "state.get", "state.list"];
/** 这几种错误是还没开始就拒绝了；其余的（断线、出错、找不到结果）不知道做没做。 */
const REFUSED = ["not_ready", "invalid", "stale"];

/**
 * 每个应用的操作排一队，按点的顺序做。离开这一页后排着的照样做，再回来还看得到、
 * 同一个操作不能重复点。`doing`：部件的名字 → 上面的字，最前面的是正在做的；`page`：正开着的那一页；`tap`：看着正在做的那一下有没有要问用户的。
 */
const queues = new Map();
const queueOf = (id) => {
  if (!queues.has(id)) queues.set(id, { doing: new Map(), tail: Promise.resolve(), page: null, tap: null });
  return queues.get(id);
};
let unsent = 0;
window.addEventListener("beforeunload", (e) => {
  // 关掉或刷新网页，还没发出去的就不会做了，让浏览器问一次
  if (unsent > 0) e.preventDefault();
});

const short = (s, n) => ([...s].length > n ? `${[...s].slice(0, n - 1).join("")}…` : s);
const line = (s, n) => u(short(s.split("\n")[0], n));

/** 用户已经离开那一页时，没做成的在角上说。大小有上限，挡不住整个页面，总能关掉。 */
function tellLater(...content) {
  let box = document.getElementById("late");
  if (!box) {
    box = h("div", { id: "late", role: "alert" }, button("知道了", () => box.remove(), { class: "link" }),
      h("ul", { tabindex: "0", "aria-label": "没有做成的操作" }));
    document.body.append(box);
  }
  const all = box.querySelector("ul");
  all.prepend(h("li", {}, content));
  if (all.children.length <= LATE) return;
  all.lastChild.remove();
  if (!box.querySelector(".hint")) box.append(h("p", { class: "hint" }, "更早的没有列出来，请看“动态”。"));
}

/** 点得太快、没有算的一下，简短说一声。浮在页面上，不推动别的东西。 */
function tooFast() {
  document.getElementById("too-fast")?.remove();
  const box = h("div", { id: "too-fast", role: "status" }, "点得太快，这一下没有算。还要点的话，请再点一次。");
  document.body.append(box);
  setTimeout(() => box.remove(), 4000);
}

/** 只看、不能操作的一份，启用前看。`info`：命令 `app_view` 的结果；`preview`：是不是待启用的那个版本；`marked`：哪些部件要圈出来。 */
export function still(info, preview = true, marked) {
  const b = board({ marked, code: () => run("app_canvas", { app: info.app, version: info.version, preview }) });
  b.draw(info);
  return b.root;
}

/**
 * 双击“删除”时，第一下做完、下面的移上来，第二下会删掉下一条。所以同一次双击的第二下，
 * 底下换成了别的东西就不算；危险的按钮，第二下一律不算。同一个按钮（下一页、加一）连点照常算，
 * 认的是在列表的哪一条里、哪个按钮，不看它带的数据。返回停止的函数。
 */
function guardDoubleClicks(root, placeOf) {
  const end = new AbortController();
  /** 上一次按下：什么时候、按在什么上面 */
  let last = { time: -Infinity, on: null };
  let before = last;
  const under = (e) => {
    const t = e.closest?.("button, a, summary, .ui-check");
    if (!t || !root.contains(t)) return null;
    return placeOf(t) ?? { items: "", name: t.tagName, label: t.textContent, at: "", danger: false };
  };
  const same = (a, b) => a && a.items === b.items && a.name === b.name && (a.label === b.label || (a.at !== "" && a.at === b.at));
  document.addEventListener("pointerdown", (e) => {
    before = last;
    last = { time: e.timeStamp, on: under(e.target) };
  }, { capture: true, signal: end.signal });
  root.addEventListener("click", (e) => {
    // detail 是连着点的第几下；键盘按的是 0
    if (e.detail < 2) return;
    const now = under(e.target);
    if (!now || (!now.danger && (same(before.on, now) || last.time - before.time > DOUBLE))) return;
    e.preventDefault();
    e.stopPropagation();
    tooFast();
  }, true);
  return () => end.abort();
}

export async function show(root, { id, reload, shared }) {
  let info;
  try {
    info = await run("app_view", { app: id });
  } catch (e) {
    if (e.code !== "cannot_draw") throw e;
    const app = `#/app/${encodeURIComponent(id)}`;
    fill(root, h("a", { class: "back", href: "#/apps" }, "应用"),
      h("header", { class: "app-head" }, h("h1", {}, appTitle(id, id)), h("p", { class: "meta" }, h("a", { href: app }, "权限和设置"))),
      cannotDraw(id, message(e), button("再试一次", reload)));
    return { title: `应用“${escape(id)}”` };
  }
  let seen;
  let broken = false;
  let last = 0;
  let timer;
  /** 应用说的时刻，和上一次因此重画是什么时候 */
  let alarm;
  let woke = -Infinity;
  /** 正在搜的字 */
  let words = "";
  let typing;
  let stopped = false;
  let composing = false;
  /** 做过操作，还没看它定没定提醒 */
  let acted = false;
  /** 正显示着的那一份；`info` 可能更新，但还没画出来 */
  let drawn;
  /** 正显示着的是哪一次画的，取图片时要说明 */
  let drawing;
  // 放在最后，贴着窗口底边：出现时不推动别的东西，接着点才不会点歪
  const result = h("div", { class: "ui-result", role: "status", tabindex: "-1" });
  const head = h("div", { class: "app-head-stick" });
  const heard = h("div", {});
  const body = h("div", {});
  const foot = h("div", {});
  const queue = queueOf(id);
  const begin = turns();
  const paint = board({ act, enabled: () => drawn?.enabled, busy: queue.doing, stale: later, look: searchFor, code: () => run("app_canvas", { app: id, version: drawn.version }), picture: (which) => run("app_picture", { app: id, drawing, ...which }),
    photo: onPhone() ? photo : undefined,
    // 面板弹出时，下面的都点不了：没做成的要在面板里说
    chat: {
      progress: (request, from) => run("chat_progress", { app: id, request, from }),
      stop: (request) => run("stop_chat", { app: id, request }),
      refresh: () => refresh(true),
    },
    onsheet: (place) => {
      if (place && result.querySelector(".brief")) say();
      (place ?? root).append(result);
    } });
  // 说结果时，弹出的和悬浮的往上让，不被它盖住
  const lifting = new ResizeObserver(() => requestAnimationFrame(() => paint.root.style.setProperty("--told", `${result.offsetHeight}px`)));
  lifting.observe(result);
  const unguard = guardDoubleClicks(root, paint.placeOf);

  function draw(force) {
    // 每次画的编号都不同，不算变了
    const now = JSON.stringify({ ...info, drawing: null });
    drawing = info.drawing ?? 0;
    if (force || now !== seen) redraw(now);
    paint.renew();
  }

  function top() {
    colored(info);
    fill(head, appBar(info, { again: top, disabled: () => refresh(true) }),
      !info.enabled && h("p", { class: "risk" }, "它没有在启用，现在只能看，不能操作。"));
  }

  /** 定了提醒却没打开通知，由系统说，不靠应用。 */
  async function hear() {
    const box = info.reminds && await hearing();
    if (!stopped) fill(heard, box);
  }

  /** 用户刚做了什么、它因此定了提醒。操作后的那次刷新可能被更晚的取代，所以每次拿到新的都看。 */
  function askOnce() {
    if (!acted || !info.reminds) return;
    acted = false;
    firstReminder().catch((e) => e.code || console.error(e));
  }

  function redraw(now) {
    const before = seen && drawn;
    seen = now;
    drawn = info;
    if (before?.enabled !== info.enabled || before?.name !== info.name) {
      top();
    }
    if (!!before?.reminds !== !!info.reminds) hear().catch((e) => e.code || console.error(e));
    const y = window.scrollY;
    try {
      paint.draw(info);
    } catch (e) {
      return cannot(message(e), true);
    }
    if (body.firstChild !== paint.root) fill(body, paint.root);
    window.scrollTo(0, y);
    fill(foot, info.sends_to.length > 0 && h("p", { class: "hint" },
      `按它的权限，在这里填的内容${info.picks_up_to ? "、选的文件" : ""}可能会发给：`, info.sends_to.map((x, i) => [i > 0 && "、", u(x)]), "。"));
  }

  function searchFor(next, now) {
    words = next;
    clearTimeout(typing);
    typing = setTimeout(() => !stopped && refresh(true), now ? 0 : TYPED);
  }

  /** 到了应用说的时刻再画一次。早就过了的不理；没在看这个网页时不画，回来时本来就会画。 */
  function rouse() {
    clearTimeout(alarm);
    const at = info.view.redraw_at;
    if (stopped || at === undefined || at < Date.now() - AGAIN) return;
    const wait = Math.max(at, woke + AGAIN) - Date.now();
    alarm = setTimeout(() => {
      if (Date.now() < at) return rouse();
      woke = Date.now();
      later();
    }, Math.min(Math.max(wait + 100, 0), 3_600_000));
  }

  /** 正在选日期、下拉框或用输入法时换掉元素会打断用户。 */
  const picking = () => composing || (body.contains(document.activeElement) && document.activeElement.matches("select, input[type=date], input[type=time]"));

  async function refresh(own) {
    clearTimeout(timer);
    last = Date.now();
    const turn = begin(own);
    const search = words;
    try {
      const next = { ...await run("app_view", { app: id, search }), search: search.trim().split(/\s+/).join(" ") };
      await turn.free();
      if (stopped || turn.late()) return;
      info = next;
      rouse();
      const was = broken;
      broken = false;
      // 正问着用户时不换下面的东西，也不会有面板弹到它上面
      if (queue.tap?.open() || (!turn.must() && picking())) return later();
      draw(turn.must() || was);
      turn.drawn();
      askOnce();
    } catch (e) {
      if (stopped || turn.late() || e.code === "offline" || e.code === "logged-out") return;
      cannot(message(e), e.code === "cannot_draw");
    }
  }

  /** `its`：是应用画不出来，不是断线、没有启用等。 */
  function cannot(why, its) {
    // 出错后不自动反复试
    broken = true;
    seen = undefined;
    paint.reset();
    const again = action("再试一次", () => refresh(true));
    fill(body, its ? cannotDraw(id, why, again)
      : empty("它的界面现在画不出来", h("div", { class: "error-text" }, u(why)), again));
  }

  function later() {
    clearTimeout(timer);
    if (stopped || broken || document.hidden) return;
    timer = setTimeout(() => refresh(false), Math.max(50, last + GAP - Date.now()));
  }

  const link = (run_id, text) => h("a", { href: `#/timeline?run=${run_id}` }, text);
  const it = (text) => h("span", {}, "它说：", line(text, SAYS));
  let gone;
  /** 换成新的一条，不叠起来。 */
  const say = (box) => {
    clearTimeout(gone);
    if (box) hush();
    fill(result, box);
  };
  /** 停在那里，等用户说知道了。 */
  const tell = (kind, ...content) => say(h("div", { class: `ui-told ${kind}` }, content,
    button("知道了", () => say(), { class: "link" })));
  /** 一行，过几秒自己收走，也能划掉。`run_id`：点开看哪一次。 */
  function brief(run_id, text, undo) {
    const box = h("div", { class: `ui-told brief${result.firstChild ? "" : " fresh"}` },
      h("a", { href: `#/timeline?run=${run_id}`, title: "看做了什么" }, h("span", { "aria-hidden": "true" }, "✓ "), text), undo);
    const close = () => box.isConnected && say();
    flick(box, close);
    say(box);
    const wait = (ms) => {
      gone = setTimeout(async () => {
        if (document.hidden || box.matches(`${matchMedia("(hover: hover)").matches ? ":hover, " : ""}:active, :has(:focus-visible, [disabled])`)) return wait(1500);
        if (moving()) await box.animate([{}, { opacity: 0 }], { duration: 180 }).finished.catch(() => {});
        close();
      }, ms);
    };
    wait(BRIEF);
  }
  /** 没有正常做完时怎么说。 */
  const failure = (e) => (e.input_error
    ? [h("strong", {}, `${notDone(e)}：`), it(e.input_error)]
    : [h("strong", {}, "出错了。"), h("span", {}, "错误信息（可能是它写的）：", line(e.error, SAYS))]);
  const unknown = (e) => [h("strong", {}, "不知道有没有做完："), h("span", {}, u(message(e)), "。"),
    h("a", { href: `#/timeline?app=${encodeURIComponent(id)}` }, "去“动态”里核对")];

  /** 在对话里说了一句：回答就在上面，没有别的要说就不说。返回还要不要照平常的说。 */
  function chatted(d) {
    const e = d.entry;
    const asked = d.operations.findLast((o) => o.capability === "llm.ask");
    const answered = asked?.status === "succeeded";
    if (e.input_error) return true;
    if (!e.error) return d.operations.some((o) => o.status === "succeeded" && !o.capability.startsWith("state.") && !NOTHING_TO_UNDO.includes(o.capability));
    if (answered) return !asked.reply?.stopped || !!d.failure?.code;
    const f = d.failure;
    paint.unanswered([f && !f.code ? h("p", {}, u(f.reason), f.advice && ` ${escape(f.advice)}`) : h("p", {}, failure(e)),
      h("p", {}, link(e.run_id, "看详情"), " ", f?.code && failedRun(e))]);
    return false;
  }

  /**
   * 画布里自己记的，如游戏的进度：应用没有话说，做的又全是存自己的数据，就不出提示；动态里照样有，能撤销。
   * 应用只能不说话，要不要提示由这里按真的做了什么定：动了别的、出了错、有要留意的，都照常说。
   */
  const onlySaved = (d) => !d.failure && !d.entry.error && !d.entry.input_error && !d.entry.app_says
    && d.entry.flags.every((f) => f === "first_seen") && d.operations.every((o) => o.status === "succeeded" && o.capability.startsWith("state."));

  /** `from`：从对话里说的、画布发来的，和平常点的不一样。 */
  function done(d, from) {
    const e = d.entry;
    if (from === "chat" && !chatted(d) || from === "canvas" && onlySaved(d)) return waited();
    const lost = e.lasting?.length > 0 && `${e.lasting.join("、")}收不回`;
    const undo = action("撤销", async () => {
      const r = await run("undo_run", { run: e.run_id });
      if (r.done.length > 0 && r.skipped.length === 0) brief(r.run_id, lost ? `已撤销，${lost}` : "已撤销");
      else tell(r.done.length > 0 ? "" : "bad", h("strong", {}, r.done.length > 0 ? "已撤销。" : "没有撤销成。"), r.done.length > 0 && lost && `${lost}。`, skipped(r));
      await refresh(true);
    }, { class: "link" }, "正在撤销…");
    // 应用可能接住了，自己不知道为什么：由系统说清楚
    const lacks = d.failure && !d.failure.code && !e.input_error && d.operations.some((o) => o.lacks_optional);
    if (lacks) {
      const f = d.failure;
      return tell("", h("strong", {}, u(f.reason)), f.advice && h("span", {}, u(f.advice)), " ", place(f.go, id), " ",
        e.did && [h("span", {}, "账本里有：", u(e.summary.replace(/^没有变化，/, ""))), " ", e.undoable > 0 && undo],
        // 它多半只是把“没有得到允许”照抄一遍
        e.app_says && !e.app_says.includes("没有得到允许") && [it(e.app_says), " "], link(e.run_id, e.did ? "看做了什么" : "看详情"));
    }
    if (e.input_error || e.error) {
      feel("error");
      return tell("bad", failure(e), " ",
        e.did && [h("span", {}, "账本里有：", u(e.summary.replace(/^没有变化，/, ""))), " ", e.undoable > 0 && undo],
        link(e.run_id, e.did ? "看做了什么" : "看详情"), " ", failedRun(e));
    }
    feel("done");
    const odd = e.flags.filter((f) => f !== "first_seen");
    // 刚看着内容批准过的，不用停下来再说一遍
    const agreed = queue.tap?.approved();
    const lasting = d.operations.filter((o) => o.status === "succeeded" && !o.undoable && !NOTHING_TO_UNDO.includes(o.capability));
    const refused = lasting.some((o) => o.capability === "net.send" && o.reply?.status >= 400);
    const sent = !refused && agreed && lasting.length > 0 && lasting.every((o) => o.capability === "net.send");
    if (odd.length === 0 && (lasting.length === 0 || sent)) {
      return brief(e.run_id, [sent && "提交了，收不回。", e.app_says ? it(e.app_says) : !sent && ["做好了：", u(e.summary)]], e.undoable > 0 && undo);
    }
    tell(refused ? "bad" : "", h("strong", {}, refused ? "发出去了，对方没有收下。" : "✓ 做好了"), " ", e.app_says && [it(e.app_says), " "], odd.map((f) => tag(flags[f])),
      lasting.length > 0 && h("span", {}, "不能撤销：", line(lasting[0].summary, SAYS), lasting.length > 1 && ` 等 ${lasting.length} 项`),
      e.undoable > 0 && undo, link(e.run_id, "看做了什么"));
  }

  /** 不等了：收起“在等你批准”那一行。 */
  const waited = () => result.querySelector("[data-working]") && say();

  /** 正在做哪个，后面还排着几个。 */
  function working(mine = 0, others = 0, quiet = false) {
    // 多半马上就做完，先不说
    if (quiet && mine + others === 0 && !result.querySelector("[data-working]")) return;
    const all = [...queue.doing.values()];
    // 对话自己会说在做什么，这里只说它在等批准
    const [first, ...more] = mine > 0 ? [all[0], ...all.slice(1).filter(Boolean)] : all.filter(Boolean);
    if (first === undefined) return waited();
    files.look();
    const now = `${first} ${more.length} ${mine > 0} ${others > 0}`;
    // 每隔一会儿来说一次，一样的不重画，按钮才点得着
    if (result.querySelector("[data-working]")?.dataset.working === escape(now)) return;
    const behind = more.length > 0 && `，后面还排着 ${more.length} 个`;
    say(h("div", { class: "ui-told", "data-working": now }, mine > 0
      ? [h("p", {}, first ? ["“", line(first, LABEL), "”"] : "你刚说的", "在等你批准，还没有做", behind, "。"), button("看它要做什么", () => queue.tap?.again(), { class: "link" })]
      : h("p", {}, "正在处理“", line(first, LABEL), "”", behind, "…",
        others > 0 && ["它可能在等前面的事：", h("a", { href: "#/approvals" }, "有别的请求等你批准")])));
  }

  /** 正开着的这一页怎么更新；离开后换成再打开的那一页，或没有。 */
  const page = {
    working, done, tell,
    async renew(back) {
      await refresh(true);
      // 按钮禁用时焦点会丢
      if (stopped) return;
      back?.();
      acted = true;
      askOnce();
    },
  };

  /** 一次一个，按点的顺序；等着的时候别的还能点。 */
  function act(a, values, label, key, { from, files = new Map() } = {}) {
    if (queue.doing.has(key)) return;
    const back = paint.remember();
    // 对话自己会说在做什么
    queue.doing.set(key, from === "chat" ? "" : label);
    paint.disable(key);
    const { version, name } = drawn;
    unsent++;
    const late = (...content) => tellLater("应用“", line(name, LABEL), "”（", u(id), "）里，它写着“", line(label, LABEL), "”的操作：", content);
    queue.tail = queue.tail.then(async () => {
      unsent--;
      // 画布里自己记的不打断；真的慢了才说
      const slow = from === "chat" ? undefined : setTimeout(() => queue.page?.working(), from === "canvas" ? 3000 : 700);
      const tap = crypto.randomUUID();
      // 对话、画布发来的，再做一次要由它们自己来
      queue.tap = watchTap({ tap, label, here: () => !!queue.page, home: shared.home_folder, told: (mine, others) => queue.page?.working(mine, others, true), repeat: !from });
      let again = false;
      try {
        const args = { app: id, version, action: a.name, data: a.data ?? null, values, label, tap };
        const d = await (files.size > 0 ? runWithFiles("app_act", args, files) : run("app_act", args));
        clearTimeout(slow);
        // 前面已经做了一些的，不替他再做一遍
        again = await queue.tap.end() && !d.entry.did;
        if (!again && !d.entry.input_error && !d.entry.error) paint.submitted(key, values, files);
        if (again) waited();
        else if (queue.page) queue.page.done(d, from);
        else if (d.entry.input_error || d.entry.error) late(failure(d.entry), " ", link(d.entry.run_id, "看详情"));
      } catch (e) {
        clearTimeout(slow);
        await queue.tap.end();
        const what = REFUSED.includes(e.code) ? [h("strong", {}, "没有做："), u(message(e))] : unknown(e);
        if (queue.page) queue.page.tell("bad", what);
        else late(what);
      } finally {
        queue.doing.delete(key);
        queue.tap = null;
        await queue.page?.renew(queue.page === page ? back : undefined);
      }
      if (again && !stopped) act(a, values, label, key, { from, files });
    });
  }

  root.addEventListener("compositionstart", () => { composing = true; });
  root.addEventListener("compositionend", () => { composing = false; });
  const visible = () => !document.hidden && later();
  document.addEventListener("visibilitychange", visible);
  const files = filing(id);
  fill(root, head, heard, files.node, body, foot, result);
  queue.page = page;
  if (info.enabled) opened(id);
  draw(true);
  rouse();
  if (queue.doing.size > 0) working();
  files.look();
  /** 有替用户先填好的：放进表单，他看过再交。 */
  const bring = () => {
    const ready = prefill.take(id);
    if (!ready) return;
    if (!paint.bring(ready)) tell("bad", h("strong", {}, "没有放进去："), h("span", {}, "它现在的界面上没有那张表单。"));
    else if (ready.says) tell("", h("span", {}, ready.says));
  };
  let deaf = () => {};
  return {
    title: `应用“${escape(info.name)}”`,
    changed: later,
    shown: () => {
      deaf = prefill.hear(bring);
      bring();
    },
    stop: () => {
      stopped = true;
      files.stop();
      deaf();
      if (queue.page === page) queue.page = null;
      queue.tap?.leave();
      paint.stop();
      unguard();
      lifting.disconnect();
      clearTimeout(timer);
      clearTimeout(alarm);
      clearTimeout(typing);
      clearTimeout(gone);
      document.removeEventListener("visibilitychange", visible);
    },
  };
}
