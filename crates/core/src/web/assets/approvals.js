// 待批准。这里点错的后果最重：
// - 请求的全部内容都在按钮上方，逐字显示，不截断；核心标为不完整的没有批准按钮。
// - 每张卡片固定对应一份请求，答复带着它的标识。新来的加在最后；处理完、过期的留在原位，
//   下面的不会移上来。卡片出现、列表变化、切回这个标签页之后，按钮有一小段时间点不了。

import { run, status } from "/api.js";
import { button, empty, exact, exactLines, field, fill, h, inlineOrBlock, message, named, u, verbatim } from "/dom.js";
import { contract } from "/permissions.js";
import { appTitle, argument, asked, basis, capabilities, capability, time } from "/words.js";

/** 要用户同意的按钮，出现后多久才点得了。 */
export const ARM_MS = 1000;

/** `id`：系统通知点开的那一个，直接移到它那里。 */
export async function show(root, { id, shared }) {
  const here = (p) => String(p.id) === id;
  // 通知弹出后马上点开时，手里的列表还是旧的
  if (id !== undefined && !shared.approvals.some(here)) {
    const now = await status().catch(() => null);
    if (now) shared.approvals = now.approvals;
  }
  const names = new Map((await run("apps")).map((a) => [a.app, a.name]));
  const cards = new Map();
  const box = h("div", { class: "cards" });
  const none = h("div", {});
  let lost = id !== undefined && !shared.approvals.some(here);
  const warning = h("div", { role: "status" },
    lost && h("p", { class: "warning" }, "你要看的那个请求已经答复过、过期或作废了。"));
  let armed;
  let online = shared.online;

  /** 先锁住所有按钮，过一会儿再放开。 */
  function rearm() {
    clearTimeout(armed);
    for (const c of cards.values()) c.lock(true);
    armed = setTimeout(() => {
      if (document.hidden || !shared.online) return;
      for (const c of cards.values()) c.lock(false);
    }, ARM_MS);
  }

  function changed() {
    const now = new Set(shared.approvals.map(key));
    let moved = false;
    for (const [k, c] of cards) {
      if (!now.has(k) && shared.online && c.end()) moved = true;
    }
    for (const p of shared.approvals) {
      if (cards.has(key(p))) continue;
      const c = card(p, names.get(p.app) ?? p.app, rearm);
      cards.set(key(p), c);
      box.append(c.element);
      moved = true;
    }
    fill(none, cards.size === 0 && empty("没有等你批准的请求",
      h("p", {}, "规则里写了“先问我”的操作，会停在这里等你。"),
      h("a", { href: "#/rules" }, "看规则")));
    if (moved || online !== shared.online) rearm();
    online = shared.online;
    // 说过没有了，后来又出现：移过去
    if (lost && shared.approvals.some(here)) {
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
    h("p", { class: "hint" }, "看清楚再决定。没有答复的到时间就算拒绝。"),
    warning, none, box);
  changed();
  return {
    title: "待批准",
    changed,
    focus,
    stop: () => {
      clearInterval(clock);
      clearTimeout(armed);
      document.removeEventListener("visibilitychange", visible);
      window.removeEventListener("focus", visible);
    },
  };
}

const key = (p) => `${p.id} ${p.digest}`;

const shown = ({ lines, special }) => [
  special && h("p", { class: "warning" }, "里面有看不见的字符，已写成 \\u{…} 的样子；原有的 \\ 写成两个。"),
  verbatim(lines),
];

function card(p, name, rearm) {
  let over = false;
  let locked = true;
  let sending = false;
  const left = h("span", { class: "left" });
  const outcome = h("p", { class: "outcome", role: "status" });
  const note = h("input", { name: "note", autocomplete: "off", maxlength: "1000" });
  const title = `ask-${p.id}`;

  const answer = (allow, { always, whole_run = false } = {}) => async (event) => {
    // 连按、按住回车都不算
    if (locked || over || sending || event.detail > 1) return;
    sending = true;
    update();
    fill(outcome, "正在答复…");
    try {
      await run("answer", { id: p.id, digest: p.digest, allow, note: allow ? "" : note.value, whole_run });
      let more = "";
      if (always) {
        await run("add_rule", { rule: {
          outcome: "allow", app: p.app, capability: "cmd.run",
          folders: [p.command.dir], commands: [p.command.text], note: "批准时选了以后都允许",
        } });
        more = "，并加了一条规则";
      }
      if (whole_run) more = "，这次运行里这一条都允许";
      finish(allow ? `你批准了${more}` : "你拒绝了");
    } catch (e) {
      sending = false;
      if (["stale", "not_found"].includes(e.code)) finish(message(e));
      else fill(outcome, h("span", { class: "error-text" }, message(e)));
    }
    rearm();
  };

  const approve = button("批准", answer(true), { class: "approve" });
  const reject = button("拒绝", answer(false), { class: "reject" });
  const always = button("批准，以后在这个目录都允许完全相同的命令", answer(true, { always: true }), { class: "link" });
  const whole = button(["批准，这次运行里都允许：", u(p.whole_run)], answer(true, { whole_run: true }), { class: "link" });
  const buttons = [reject, ...(p.truncated ? [] : [approve]), ...(p.command && !p.truncated ? [always] : []),
    ...(p.whole_run && !p.truncated ? [whole] : [])];
  const update = () => buttons.forEach((b) => { b.disabled = locked || over || sending; });

  const c = p.command;
  const body = h("div", { class: "card-body" },
    c ? [
      h("h3", {}, `命令，共 ${c.lines.length} 行`), shown(c),
      facts([["执行目录", exact(c.dir)], c.dir !== c.workdir && ["能改的范围", exact(c.workdir)],
        ["最长", `${c.timeout_seconds} 秒`]]),
    ] : [
      h("p", { class: "ask-summary" }, exact(p.summary)),
      facts(p.resources.map((r) => [r.kind === "secret" ? "带上密钥" : "实际位置", exact(r.value)])),
      p.detail ? [h("h3", {}, "改动"), diff(p.detail)]
        : p.fields?.length > 0 ? [h("h3", {}, "交出去的全部内容"), p.fields.map(handed)]
        : [h("h3", {}, "请求的全部内容"), Object.entries(p.args ?? {}).map(([k, v]) =>
          h("div", { class: "argument" }, h("span", { class: "label" }, argument[k] ?? u(k)), shown(exactLines(typeof v === "string" ? v : JSON.stringify(v)))))],
    ],
    facts([
      ["为什么问你", basis(p.basis)],
      p.task && ["你交给它的任务", inlineOrBlock(p.task)],
      p.reason && ["它说的原因", u(p.reason)],
      ...p.asked.map((a) => ["询问", asked(a)]),
    ]),
    p.contract && facts([["约定", [p.contract.ours ? "wishledger 定的：" : "应用自己定的，它自己说是：", u(p.contract.title ?? "")]], ["交给", u(p.contract.handled_by ?? "现在没有应用实现它")]]),
    (p.contract || p.capability in capabilities) && h("p", {}, button("看约定", () => contract([p.capability], p.app === "agent" ? null : p.app), { class: "link" })));
  const foot = h("div", { class: "card-foot" },
    p.truncated && h("p", { class: "warning" }, "内容太长，上面显示的不完整，所以不能批准，只能拒绝。"),
    field("拒绝的理由（可以不填，会告诉对方）", note),
    h("div", { class: "buttons decide" }, buttons));
  const element = h("article", { class: "card", tabindex: "-1", "aria-labelledby": title },
    h("header", {}, h("h2", { id: title }, p.app === "agent" ? named(name, p.app) : appTitle(name, p.app), " 想要", u(p.contract?.ours ? p.contract.title : capability(p.capability))),
      h("span", { class: "meta" }, time(p.since), left)),
    body, foot, outcome);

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
    const s = Math.max(0, Math.round((p.expires - Date.now()) / 1000));
    left.textContent = `还剩 ${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  };
  tick();
  update();
  return {
    element, tick,
    lock: (yes) => { locked = yes; update(); },
    end: () => {
      if (over || sending) return false;
      finish("这个请求不用答复了：已经过期、作废、在别处答复过了，或者你改成了“不允许”");
      return true;
    },
  };
}

/** 照约定列出的一项：它的意思，和这一次实际交出的内容。 */
function handed(f) {
  const b = f.binary;
  return h("div", { class: "argument" },
    h("span", { class: "label" }, f.title ? [u(f.title), " "] : null, u(f.name, "id")),
    b ? h("p", {}, `${b.bytes.toLocaleString("zh-CN")} 字节的二进制内容，校验和 `, u(b.sha256, "id"), "。", u(b.what), "。")
      : [f.decoded && h("p", { class: "hint" }, "它交出的是二进制的写法，解开后是下面的文字。"), shown(exactLines(f.text))],
    h("p", { class: "hint" }, f.title ? ["约定里的意思：", u(f.meaning)] : "约定里没有写这一项。"));
}

function diff(text) {
  const { lines, special } = exactLines(text.replace(/\n+$/, ""));
  return [special && h("p", { class: "warning" }, "里面有看不见的字符，已写成 \\u{…} 的样子；原有的 \\ 写成两个。"),
    verbatim(lines, true)];
}

const facts = (items) => h("dl", { class: "facts" }, items.filter(Boolean).map(([k, v]) => [h("dt", {}, k), h("dd", {}, v)]));
