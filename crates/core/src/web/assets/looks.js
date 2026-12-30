// 换外观的页面、预览和试用时的那一条、第一次打开时的选择、只调一个应用。现在的外观在 look.js。
// 预览只在这个窗口里；换上以后先试用，到时没点“保留”就换回去，由核心计时。

import { onPhone, run } from "/api.js";
import { action, button, confirm, escape, exact, field, fill, h, handIn, list as ul, message, toast, u } from "/dom.js";
import { deleteContents, ERASED } from "/contents.js";
import { dim, tired } from "/effects.js";
import { change, dress, endTrying, inUse, look, preview, previewing, reset, secondsLeft, use, watch } from "/look.js";
import { replace } from "/moves.js";
import { wallpaper } from "/phone.js";
import { money, tag, time } from "/words.js";

/** 选项和说法，同 looks/mod.rs（有测试）。 */
export const words = {
  mode: [["system", "跟随系统"], ["light", "浅色"], ["dark", "深色"]],
  effects: [["off", "关"], ["soft", "淡"], ["strong", "强"]],
  edge: [["plain", "普通"], ["glow", "发光"]],
  material: [["soft", "白卡片"], ["tonal", "色块"], ["glass", "玻璃"]],
  titles: [["normal", "标准"], ["large", "大而粗"]],
  lists: [["joined", "连成一片"], ["apart", "一行一块"]],
  press: [["shrink", "缩小"], ["morph", "变方"], ["glow", "亮起"]],
  motion: [["calm", "平稳"], ["normal", "标准"], ["lively", "活泼"]],
  bar: [["float", "浮着"], ["dock", "贴着底边"]],
  selected: [["fill", "灰底"], ["tint", "主题色的字"], ["pill", "图标垫底"]],
  density: [["compact", "紧凑"], ["normal", "标准"], ["roomy", "宽松"]],
  icons: [["color", "彩色"], ["mono", "单色"]],
  layout: [["cards", "卡片"], ["rows", "一行一个"], ["icons", "图标"]],
  sections: [["ask", "输入框"], ["pinned", "常用"], ["all", "全部应用"], ["recent", "最近的动态"]],
  nav: [["apps", "应用"], ["wish", "许愿"], ["timeline", "动态"], ["me", "我的"]],
};

/** 点过几下换外观的：看一份的回答晚到时，以后点的为准。 */
let last = 0;

let ticking;
/** 预览或试用时，每一页都有的一条；它自己只用底色。 */
export function bar() {
  const old = document.getElementById("look-bar");
  const [draft, { trying }] = [previewing(), inUse()];
  const what = draft ? "draft" : trying && `try-${trying.id}`;
  if (!what) {
    clearInterval(ticking);
    return old?.remove();
  }
  if (old?.dataset.what === what) return;
  clearInterval(ticking);
  const left = h("b", { class: "look-left" });
  const tick = () => fill(left, `${secondsLeft()} 秒`);
  if (!draft) {
    tick();
    ticking = setInterval(tick, 500);
  }
  const e = h("section", { id: "look-bar", class: "guard", "aria-label": "换外观", "data-what": what },
    h("p", { role: "status" }, draft ? [h("strong", {}, "正在预览。"), "只有这个窗口里是这样，还没有换上。"]
      : [h("strong", {}, "换上了，看得清吗？"), "没有点“保留”的话，", left, "后换回去。"]),
    h("div", { class: "buttons", onclick: () => { last += 1; } }, draft
      ? [action("用这个", () => use(previewing()), { class: "primary" }), button("不看了", () => preview(undefined))]
      : [action("保留", () => endTrying(true), { class: "primary" }), action("换回去", () => endTrying(false))]));
  if (old) old.replaceWith(e);
  else document.body.append(e);
}

/** 缩小的首页，看得出颜色、圆角和排法。`names`：几个应用的名称。 */
function sketch(look, paint, size = "") {
  const rows = look.layout === "rows";
  const icons = look.layout === "icons";
  const dot = (i) => h("i", { class: `sk-icon c${i % 5}` });
  const app = (i) => h("div", { class: `sk-app ${i < look.large.length && !rows ? "large" : ""}` }, dot(i), h("span", {}, h("b", {}), h("s", {})));
  const parts = {
    ask: () => h("div", { class: "sk-ask" }, h("em", {})),
    pinned: () => h("div", { class: "sk-pinned" }, [0, 1, 2, 3].map(dot)),
    all: () => icons ? h("div", { class: "sk-cards n4" }, [0, 1, 2, 3, 4, 0, 1, 2].map(dot)) : h("div", { class: rows ? "sk-rows" : `sk-cards n${look.columns || 2}` }, [0, 1, 2, 3].map(app)),
    recent: () => h("div", { class: "sk-recent" }, h("s", {}), h("s", {})),
  };
  const e = h("div", { class: `sketch ${size}`, "aria-hidden": "true" },
    h("div", { class: "sk-page" }, look.sections.map((s) => parts[s]())),
    h("div", { class: "sk-nav" }, look.nav.map((n) => h("i", { class: n === "apps" ? "on" : "" }))));
  dress(e, { look, paint });
  e.dataset.theme = look.mode;
  e.dataset.effects = look.effects;
  e.style.setProperty("--sk", look.font_size / 15);
  return e;
}

let choosing = false;
/** 首页第一次打开时的一块：现成的几套，点一个就换上，也可以跳过。不用显示时是 undefined。 */
export async function choice() {
  choosing ||= inUse().choose;
  if (!choosing) return undefined;
  const { presets } = await run("look");
  const box = h("section", { class: "look-choice", "aria-labelledby": "look-choice" });
  const finish = (f) => async () => {
    await f?.();
    choosing = false;
    box.remove();
  };
  const draw = () => fill(box, h("h2", { id: "look-choice" }, "先挑个样子？"),
    h("p", { class: "hint" }, "点一个就换上。以后在“我的 → 外观”里随时能换。"),
    choices(presets, async (p) => {
      await use(p);
      draw();
    }),
    h("div", { class: "buttons" }, inUse().choose ? action("就用现在这样", finish(reset))
      : action("选好了", finish(() => inUse().trying && endTrying(true)), { class: "primary" })));
  draw();
  return box;
}

const choices = (presets, pick) => h("ul", { class: "look-presets" }, presets.map((p) => h("li", {},
  h("button", {
    type: "button", class: "look-preset",
    onclick: async () => {
      try {
        await pick(p);
      } catch (e) {
        toast(message(e));
      }
    },
  }, sketch(p.look, p.paint), h("strong", {}, p.title), h("span", { class: "hint" }, p.description)))));

async function restore() {
  await reset();
  toast("恢复成默认的了");
}

/** 首页或许愿页带过来的话。 */
let carried;
export function carry(text) {
  carried = text;
  location.hash = "#/look";
}

export function show(root, page) {
  if (page.id === "default") return rescue(root);
  if (page.id?.startsWith("app/")) return one(root, page.id.slice(4));
  return main(root);
}

/** 救急：不套用外观，存着的坏了也打得开。 */
function rescue(root) {
  fill(root, h("h1", {}, "恢复默认的外观"),
    h("p", {}, "这一页不受你换过的外观影响。看不清、点不到时，从这里回来。以前的样子还存着，可以再换上。"),
    h("div", { class: "buttons" }, action("恢复默认", async () => {
      await restore();
      replace("#/look");
    }, { class: "primary" }), h("a", { class: "button", href: "#/look" }, "回到外观")),
    h("p", { class: "hint" }, "也可以在终端里运行 ", exact("wishledger look reset"), "。"));
  return { title: "恢复默认的外观" };
}

async function main(root) {
  let info = await run("look");
  let apps = await run("apps");
  let stopped = false;
  const text = h("textarea", { rows: "2", maxlength: "1000", name: "look-wish", placeholder: "换成暖色、字大一点、待办放最上面" });
  if (carried) text.value = carried;
  carried = undefined;
  const [asking, answer, compare, presets, form, saved] = Array.from({ length: 6 }, () => h("div", {}));

  /** 现在改的是哪一份。 */
  const base = () => previewing()?.look ?? info.now.look;

  function drawAsk() {
    const { to, text: notice } = info.wish;
    fill(asking, to ? h("form", { class: "look-ask", onsubmit: (e) => e.preventDefault() },
      field(previewing() ? "在正在预览的这份上，还想怎么改？" : "想换成什么样？", text),
      h("div", { class: "buttons" }, action("试试看", wish, { class: "primary", type: "submit" },
        h("span", {}, "模型正在想，一般要十几秒…", button("取消", () => run("cancel_look_wish"), { class: "link" })))),
      h("details", {}, h("summary", {}, "这句话会发给 ", u(to), "，可能产生费用"), h("p", { class: "hint" }, u(notice))))
      : h("p", { class: "hint" }, u(notice), "。", h("a", { href: "#/resources" }, "去添加模型")));
  }

  async function wish() {
    if (!text.value.trim()) {
      text.focus();
      return toast("先写下想换成什么样");
    }
    const from = previewing()?.look ?? null;
    const clear = handIn(text);
    const w = await run("wish_look", { text: text.value, to: info.wish.to, from });
    if (stopped) return;
    fill(answer, h("div", { class: "look-answer", tabindex: "-1" },
      w.error && h("p", { class: "error-text" }, "没有改成：", u(w.error)),
      w.said && h("p", {}, h("span", { class: "hint" }, "模型说："), u(w.said)),
      w.cannot && h("p", {}, h("strong", {}, "做不到的："), u(w.cannot)),
      !w.error && !w.look && h("p", {}, "什么都没有改。"),
      w.ignored.length > 0 && h("details", {}, h("summary", {}, `有 ${w.ignored.length} 项没有采用`), ul(w.ignored)),
      w.look && h("p", {}, `改好了 ${w.changes.length} 处，这个窗口里已经是新样子。不对的话接着说。`),
      w.cost && h("p", { class: "hint" }, "这次花了", money(w.cost))));
    if (w.look) {
      clear();
      // 对比的是现在用的，不是上一次预览的
      const { changes } = await run("preview_look", { look: w.look });
      preview({ look: w.look, paint: w.paint, changes, saved: w.id });
    }
    answer.firstChild.focus({ preventScroll: true });
    await reload();
  }

  function drawCompare() {
    const draft = previewing();
    const notes = (draft ?? info.now).paint.adjusted;
    fill(compare, draft && h("section", { class: "look-compare", "aria-label": "新旧对比" },
      h("figure", {}, sketch(info.now.look, info.now.paint, "big"), h("figcaption", {}, "现在")),
      h("figure", {}, sketch(draft.look, draft.paint, "big"), h("figcaption", {}, "换成")),
      h("div", {}, h("h2", {}, draft.changes.length ? `改了 ${draft.changes.length} 处` : "和现在一样"), ul(draft.changes.map((c) => u(c)), "plain dots"),
        h("p", { class: "hint" }, "可以先", h("a", { href: "#/apps" }, "去首页看看"), "，下面那条会一直在。"))),
    notes.length > 0 && h("div", { class: "look-notes" }, h("strong", {}, "为了看得清，颜色调过："), ul(notes)));
  }

  function drawPresets() {
    fill(presets, h("h2", {}, "现成的"), choices(info.presets, async (p) => {
      const n = ++last;
      const { look, paint, changes } = await run("preview_look", { look: p.look });
      if (n === last) preview({ look, paint, changes });
    }));
  }

  const drawForm = () => fill(form, h("h2", {}, "自己调"), controls(base(), apps, tweak));

  /** 手动改一项：由核心检查、算颜色，画在这个窗口里。 */
  async function tweak(look) {
    const n = ++last;
    try {
      const d = await run("preview_look", { look });
      if (n === last && !stopped) {
        own = true;
        preview({ look: d.look, paint: d.paint, changes: d.changes });
      }
    } catch (e) {
      if (n !== last || stopped) return;
      toast(message(e));
      drawForm();
    }
  }
  /** 这次变化来自表单自己，不用重画它，免得打断。 */
  let own = false;

  function drawSaved() {
    const from = (s) => (s.from === "wish" ? "许愿" : s.from === "own" ? "自己调的" : `现成的“${s.from.preset}”`);
    fill(saved, h("div", { class: "look-head" }, h("h2", {}, "以前的"),
      action("恢复默认", async () => {
        if (await confirm({ title: "恢复默认的外观？", body: h("p", {}, "马上换成默认的。现在这份还存着，可以再换上。单独调过的应用不变。"), ok: "恢复默认" })) await restore();
      }, { class: "link" })),
    info.saved.length === 0 ? h("p", { class: "hint" }, "换过以后，每一份都会留在这里，最多 30 份，随时能换回来。")
      : h("ul", { class: "rows look-saved" }, info.saved.map((s) => h("li", {},
        sketch(s.look, s.paint, "small"),
        h("div", { class: "app-main" },
          h("p", {}, s.text ? ["“", u(s.text), "”"] : s.erased ? h("span", { class: "erased" }, ERASED) : from(s)),
          h("p", { class: "hint" }, s.changes.length ? s.changes.map((c, i) => [i > 0 && "；", u(c)]) : "没有改动"),
          h("p", { class: "meta" }, time(s.used ?? s.time), (s.text || s.erased) && h("span", {}, "许愿"),
            s.current ? tag(["正在用", "on"]) : !s.used && tag(["没有用过", "off"]),
            (s.text || s.said) && action("删除这句话…", async () => {
              if (await deleteContents({ look: s.id }, "删除这句话？", "外观还在，仍然可以换上。")) await reload();
            }, { class: "link bad" }))),
        !s.current && action("看看", async () => {
          const n = ++last;
          const d = await run("preview_look", { look: s.look });
          if (n !== last) return;
          preview({ look: d.look, paint: d.paint, changes: d.changes, saved: s.id });
          window.scrollTo(0, 0);
        }, { "aria-label": `看看 ${escape(s.text ?? from(s))}` })))),
    h("p", { class: "hint" }, "看不清、点不到时，打开 ", exact("#/look/default"), " 或在终端里运行 ", exact("wishledger look reset"), "，都能回到默认的。"));
  }

  async function reload() {
    const next = await run("look");
    if (stopped) return;
    info = next;
    drawAll();
  }

  let seen;
  function drawAll() {
    const same = JSON.stringify(info);
    if (same !== seen) {
      drawPresets();
      drawSaved();
    }
    seen = same;
    if (!asking.querySelector("button:disabled")) drawAsk();
    drawCompare();
    if (!own) drawForm();
    own = false;
  }

  drawAll();
  let known = inUse();
  const unwatch = watch(() => {
    if (inUse() === known) return drawAll();
    // 换上了、换回去了：保存的那些也变了
    known = inUse();
    reload().catch((e) => e.code || console.error(e));
  });
  fill(root, h("h1", {}, "外观"),
    h("p", { class: "hint" }, "换的是 wishledger 自己的界面。批准、权限、卸载、密钥这些要看清再决定的页面，只跟着换深浅、字号和底色。"),
    asking, answer, compare, presets, form, saved);
  return {
    title: "外观",
    changed: async () => {
      apps = await run("apps");
      await reload();
    },
    stop: () => {
      stopped = true;
      unwatch();
    },
    focus: () => text.value && (text.focus(), true),
  };
}

const choose = (kind, value, set) => {
  const name = `look-${kind}`;
  return h("div", { class: "segments", role: "radiogroup" }, words[kind].map(([v, t]) => h("label", {},
    h("input", { type: "radio", name, value: v, checked: v === value, onchange: () => set(v) }), h("span", {}, t))));
};
const line = (label, ...control) => h("div", { class: "look-line", role: "group", "aria-label": label }, h("span", { class: "label" }, label), h("div", {}, control));

const range = (label, value, [min, max], unit, set) => {
  const out = h("output", {}, `${value} ${unit}`);
  return line(label, h("input", {
    type: "range", min, max, value, "aria-label": label,
    oninput: (e) => fill(out, `${e.target.value} ${unit}`),
    onchange: (e) => set(Number(e.target.value)),
  }), out);
};

/** 一种颜色，没有就是默认的。 */
const color = (name, label, value, usual, set) => line(label,
  h("input", { type: "color", name: `look-${name}`, value: value ?? usual, "aria-label": label, onchange: (e) => set(e.target.value) }),
  value ? [h("span", {}, value), button("用默认的", () => set(null), { class: "link" })] : h("span", { class: "hint" }, "默认"));

/** 背景光：最多三种；一种都没有是不要。 */
const glows = (value, set) => line("背景光",
  (value ?? []).map((c, i) => h("span", { class: "look-glow" },
    h("input", { type: "color", value: c, "aria-label": `第 ${i + 1} 种光`, onchange: (e) => set(value.with(i, e.target.value)) }),
    button("×", () => set(value.filter((_, j) => j !== i)), { class: "link", "aria-label": `去掉第 ${i + 1} 种光` }))),
  !value && h("span", { class: "hint" }, "默认"), value?.length === 0 && h("span", { class: "hint" }, "没有"),
  (value ?? []).length < 3 && button("加一种", () => set([...(value ?? []), "#9fd4ff"]), { class: "link" }),
  value?.length !== 0 && button("不要光", () => set([]), { class: "link" }),
  value && button("用默认的", () => set(null), { class: "link" }));

/** 选哪几个、排成什么顺序。`must`：不能去掉的。 */
function ordered(label, all, chosen, set, must = []) {
  const name = (v) => all.find(([x]) => x === v)?.[1] ?? v;
  const move = (i, by) => {
    const next = [...chosen];
    [next[i], next[i + by]] = [next[i + by], next[i]];
    set(next);
  };
  const rest = all.filter(([v]) => !chosen.includes(v));
  return line(label, chosen.length > 0 && h("ol", { class: "look-order" }, chosen.map((v, i) => h("li", {}, u(name(v)),
    h("span", {},
      button("↑", () => move(i, -1), { disabled: i === 0, "aria-label": `${escape(name(v))} 往前` }),
      button("↓", () => move(i, 1), { disabled: i === chosen.length - 1, "aria-label": `${escape(name(v))} 往后` }),
      !must.includes(v) && button("去掉", () => set(chosen.filter((x) => x !== v)), { class: "link", "aria-label": `去掉 ${escape(name(v))}` }))))),
  rest.length > 0 && h("select", { "aria-label": `${label}：加上`, onchange: (e) => e.target.value && set([...chosen, e.target.value]) },
    h("option", { value: "" }, "加上…"), rest.map(([v, t]) => h("option", { value: v }, t))));
}

/** 手动调的表单。`set`：给出改好的整份。 */
function controls(look, apps, tweak) {
  const box = h("div", { class: "look-controls" });
  let mine = look;
  const names = apps.map((a) => [a.app, a.name]);
  const put = (k, again) => (v) => {
    mine = { ...mine, [k]: v };
    if (again) draw();
    tweak(mine);
  };
  /** 只取这一次；取不到就还用现在的。 */
  async function fromWallpaper() {
    const found = await wallpaper().catch((e) => { console.error(e); });
    if (found) put("accent", true)(found);
    else toast("这台手机没有给出壁纸的颜色，主题色没有变");
  }
  function draw() {
    const at = [...box.querySelectorAll("button, input, select")].indexOf(document.activeElement);
    const open = [...box.querySelectorAll("details")].map((d) => d.open);
    fill(box,
      line("深浅", choose("mode", mine.mode, put("mode"))),
      color("accent", "主题色", mine.accent, "#4f3fc4", put("accent", true)),
      onPhone() && mine.material === "tonal" && line("手机壁纸", button("用壁纸的颜色", fromWallpaper)),
      range("字号", mine.font_size, [13, 22], "像素", put("font_size")),
      line("特效", choose("effects", mine.effects, put("effects"))),
      tired() && h("p", { class: "hint" }, "这台设备滚动时画不过来，所以现在不画背后的光。", button("再试一次", () => { dim(false); draw(); }, { class: "link" })),
      line("材质", choose("material", mine.material, put("material", true))),
      range("透明程度", mine.clear, [0, 100], "%", put("clear")),
      mine.material === "glass" && h("p", { class: "hint" }, "0 不透，50 和苹果的差不多，100 更透。后面不管是什么，字都看得清。"),
      line("首页的应用", choose("layout", mine.layout, put("layout"))),
      h("details", {}, h("summary", {}, "更多"), h("div", { class: "look-controls" },
        color("background", "底色", mine.background, "#f6f8f7", put("background", true)),
        glows(mine.glow, put("glow", true)),
        range("圆角", mine.radius, [0, 28], "像素", put("radius")),
        line("疏密", choose("density", mine.density, put("density"))),
        line("标题", choose("titles", mine.titles, put("titles"))),
        line("列表", choose("lists", mine.lists, put("lists"))),
        line("按下时", choose("press", mine.press, put("press"))),
        line("动作", choose("motion", mine.motion, put("motion"))),
        line("图标", choose("icons", mine.icons, put("icons"))),
        line("卡片的边", choose("edge", mine.edge, put("edge"))),
        line("首页分几列", h("select", { "aria-label": "首页分几列", onchange: (e) => put("columns")(Number(e.target.value)) },
          ["自动", "1 列", "2 列", "3 列", "4 列"].map((t, i) => h("option", { value: i, selected: i === mine.columns }, t)))),
        ordered("首页的区块", words.sections, mine.sections, put("sections", true), ["all"]),
        ordered("固定在“常用”里的应用", names, mine.pinned, put("pinned", true)),
        ordered("卡片放大的应用", names, mine.large, put("large", true)),
        ordered("底栏", words.nav, mine.nav, put("nav", true), mine.nav),
        line("底栏的样子", choose("bar", mine.bar, put("bar"))),
        line("选中的", choose("selected", mine.selected, put("selected"))))));
    box.querySelectorAll("details").forEach((d, i) => { d.open = open[i] ?? false; });
    if (at >= 0) box.querySelectorAll("button, input, select")[at]?.focus({ preventScroll: true });
  }
  draw();
  return box;
}

/** 给一个应用单独调，立即生效。 */
async function one(root, id) {
  const app = (await run("apps")).find((a) => a.app === id);
  const box = h("div", { class: "look-controls" });
  const picture = h("div", {});
  const back = `#/open/${encodeURIComponent(id)}`;
  let busy = Promise.resolve();
  const own = () => inUse().apps[id]?.own ?? {};
  const put = (k) => (v) => {
    busy = busy.then(async () => {
      const { [k]: _, ...rest } = own();
      try {
        await change("set_app_look", { app: id, look: v === null ? rest : { ...rest, [k]: v } });
      } catch (e) {
        toast(message(e));
      }
      draw();
    });
  };
  const follow = (k, text) => (own()[k] === undefined ? h("span", { class: "hint" }, "跟随整体") : button("跟随整体", () => put(k)(null), { class: "link", "aria-label": `${text}跟随整体` }));
  function draw() {
    const now = inUse();
    const mine = now.apps[id] ?? now;
    const o = own();
    const { look } = mine;
    const row = (k, text, control) => h("div", { class: "look-own" }, control, follow(k, text));
    fill(picture, sketch(look, mine.paint, "big"));
    fill(box,
      row("accent", "主题色", line("主题色", h("input", { type: "color", value: o.accent ?? look.accent ?? "#4f3fc4", "aria-label": "主题色", onchange: (e) => put("accent")(e.target.value) }))),
      row("effects", "特效", line("特效", choose("effects", look.effects, put("effects")))),
      row("font_size", "字号", range("字号", look.font_size, [13, 22], "像素", put("font_size"))),
      row("density", "疏密", line("疏密", choose("density", look.density, put("density")))),
      row("radius", "圆角", range("圆角", look.radius, [0, 28], "像素", put("radius"))),
      row("glow", "背景光", glows(o.glow, put("glow"))),
      Object.keys(o).length > 0 && action("全部跟随整体", async () => {
        await change("set_app_look", { app: id, look: {} });
        draw();
      }));
  }
  draw();
  fill(root, h("a", { class: "back", href: back }, app ? u(app.name) : u(id)),
    h("h1", {}, "只调这一个应用的样子"),
    h("p", { class: "hint" }, "改了马上生效，只影响它的界面；没有调的跟随", h("a", { href: "#/look" }, "整体的外观"), "。应用看不到这些设置，更新以后还在。"),
    app?.ui ? [picture, box, h("p", {}, h("a", { class: "button primary", href: back }, "去看看"))] : h("p", {}, "这个应用没有自己的界面。"));
  return { title: "应用的外观" };
}
