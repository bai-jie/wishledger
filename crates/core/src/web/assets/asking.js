// 应用界面里点了一下，它因此要做的事得先问用户：就在这一页弹出来问。
//
// - 和“待批准”那一页是同一张卡、同一个命令，要看的一样不少。
// - 只弹用户刚才这一下引起的：核心把那一下的名字（`tap`）原样带在请求上。定时、后台来的只加数字。
// - 看得出是系统在问：对话框盖住整页，用系统的颜色，顶上一条写着是谁在问；应用画不到那里。
//   开着时应用的界面不重画（view.js），不会有别的东西弹到它上面。
// - 刚弹出时点不了；用户还在点，就一直等到他停下来。
// - 关掉不是答复：请求还等着，数字还在，那一行提示里能再打开。

import { run } from "/api.js";
import { button, h, raise, u } from "/dom.js";
import { afterSeen, card } from "/approvals.js";
import { icon } from "/icons.js";

/** 等着的时候多久看一次。 */
const EVERY = 700;
/** 用户点的按钮上的字，最多写几个。 */
const LABEL = 40;

/**
 * 从用户点下去开始看着；`tap` 是这一下的名字，`label` 是按钮上的字。`here()`：还在这一页。
 * `home`：`~` 是哪里。
 * `told(mine, others)`：它引起的、别的，各有几个在等。
 */
export function watchTap({ tap, label, here, told, home }) {
  /** 弹过的不自己再弹 */
  const shown = new Set();
  let open;
  let mine = [];
  let ended = false;
  let approved = false;
  let timer;

  function pop(p, apps) {
    shown.add(p.id);
    let locked = true;
    let disarm = () => {};
    const lock = (yes) => {
      locked = yes;
      c.lock(yes);
      d.toggleAttribute("data-locked", yes);
    };
    const rearm = () => {
      disarm();
      lock(true);
      disarm = afterSeen(() => !document.hidden && lock(false));
    };
    const c = card(p, apps, home, rearm, (allow) => {
      approved ||= allow;
      d.close();
      look();
    });
    const d = h("dialog", { class: "asking", "aria-labelledby": `ask-${p.id}`, "aria-describedby": "asking-who" },
      h("header", { class: "asking-who" }, icon("shield"),
        h("p", { id: "asking-who" }, h("strong", {}, "wishledger 在问你"), h("span", {}, "因为你刚点了“", u([...label.split("\n")[0]].slice(0, LABEL).join("")), "”")),
        button(icon("close"), () => d.close(), { "aria-label": "先不决定" })),
      c.element,
      h("p", { class: "hint asking-later" }, "关掉不算答复，它会接着等；到时间没答复就算拒绝。"));
    // 还在连着点、连着按回车：等停下来再放开。点到外面也不关
    const still = (e) => {
      if (!locked) return;
      if (e.type === "click") {
        if (e.target === d && e.detail > 0) e.stopImmediatePropagation();
      } else if (e.type === "pointerdown" || ["Enter", " "].includes(e.key)) rearm();
    };
    for (const type of ["pointerdown", "keydown", "click"]) d.addEventListener(type, still, true);
    const back = () => rearm();
    document.addEventListener("visibilitychange", back);
    window.addEventListener("focus", back);
    const clock = setInterval(c.tick, 1000);
    raise(d, () => {
      clearInterval(clock);
      disarm();
      document.removeEventListener("visibilitychange", back);
      window.removeEventListener("focus", back);
      if (open?.d === d) open = undefined;
    });
    // 不停在按钮上：正按着回车、空格的，不会按到它
    c.element.focus({ preventScroll: true });
    open = { d, c, p };
    rearm();
  }

  async function look() {
    clearTimeout(timer);
    if (ended) return;
    try {
      const all = await run("approvals");
      if (ended) return;
      mine = all.filter((p) => p.tap === tap);
      if (open && !mine.some((p) => p.id === open.p.id && p.digest === open.p.digest)) open.c.end();
      if (here()) told(mine.length, all.length - mine.length);
      const next = mine.find((p) => !shown.has(p.id));
      if (next && !open && here() && !document.hidden) await show(next);
    } catch (e) {
      // 断线、退出时，`app_act` 自己会说
      if (!e.code) console.error(e);
    }
    clearTimeout(timer);
    if (!ended) timer = setTimeout(look, EVERY);
  }

  async function show(p) {
    const apps = new Map((await run("apps")).map((a) => [a.app, a]));
    if (!ended && !open && here()) pop(p, apps);
  }

  timer = setTimeout(look, EVERY / 2);
  return {
    /** 用户要再看一眼。 */
    again: () => mine[0] && show(mine[0]),
    /** 正问着：应用的界面先不重画。 */
    open: () => !!open,
    approved: () => approved,
    /** 离开这一页：收起来，不算答复。 */
    leave: () => open?.d.close(),
    /** 那一下做完了。 */
    end() {
      ended = true;
      clearTimeout(timer);
      open?.d.close();
    },
  };
}
