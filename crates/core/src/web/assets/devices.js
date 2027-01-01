// “我的设备”：这一台叫什么、要不要和别的设备连接、认得哪些设备、每台能做什么，还有加一台（docs/design/devices.md）。
//
// 对方报的名字不可信，只在引号里写出来，用户自己定的名字才当名字用。能不能连由核心决定，这里只管问和显示。

import { onPhone, openDevice, run, scan } from "/api.js";
import { armed } from "/apps.js";
import { action, button, confirm, copy, field, fill, h, handIn, message, refill, toast, turns, u } from "/dom.js";
import { give, giveIt, offered, take, toChange } from "/giving.js";
import { guest, may } from "/guest.js";
import { helping } from "/helping.js";
import { icon } from "/icons.js";
import { photo, reaching } from "/phone.js";
import { drawQr } from "/qr.js";
import { status, time } from "/words.js";

const kinds = { phone: "手机", computer: "电脑", server: "服务器" };
/** 在哪一台上能做什么：短的和写在选项里的。 */
const rightNames = { none: "没有给", operate: "能操作", approve: "能操作，也能替它批准" };
/** 要用户看清才给的。 */
const operating = "“能操作”包括用你的应用，和你已经同意应用自动做的事，例如往网站提交、整理文件夹；不包括批准新的事。";
const approving = "替这一台批准，就是能同意应用写文件、向外发内容、运行命令，也能改权限和删内容。只给一直在你手里、有锁屏的设备。";

export function show(root, { id }) {
  if (!may("devices")) {
    fill(root, h("h1", {}, "我的设备"), h("p", {}, "请到那台设备上看。"));
    return { title: "我的设备" };
  }
  if (id === "add") return add(root);
  if (/^new-[0-9a-f]{64}$/.test(id ?? "")) return meeting(root, id.slice(4));
  if (/^give-[0-9a-f]{64}$/.test(id ?? "")) return give(root, id.slice(5));
  if (/^gift-[0-9a-f]{64}$/.test(id ?? "")) return take(root, id.slice(5));
  if (id === "help") return helping(root);
  if (id) return one(root, id);
  return overview(root);
}

/** 改到一半的表单，几秒后重画时留着。存好以后调用 `saved`，等的时候又改了的不算。 */
export function keeping(key, props, ...content) {
  let edits = 0;
  const form = h("form", { ...props, onsubmit: (e) => e.preventDefault(), oninput: () => { edits += 1; form.setAttribute("data-changed", ""); } }, content);
  const save = (f, redraw) => async () => {
    const before = edits;
    await f();
    toast("改好了");
    if (edits === before) form.removeAttribute("data-changed");
    await redraw(true);
  };
  return { form, save, box: h("div", { "data-keep": key }, form) };
}

/** 现在连得上吗。 */
function state(d, on) {
  if (!on || !d.state) return status(["互联没有打开", "off"]);
  const { is, relayed } = d.state;
  if (is === "up") return status([relayed === null ? "在线" : relayed ? "在线，经中转" : "在线，直连", "on"]);
  if (is === "connecting") return status(["正在连接", ""]);
  if (is === "refused" && d.through && d.gives === null) return status(["等它那边同意", ""]);
  if (is === "refused") return status(["它不接受这一台", "bad"]);
  return status(["不在线", ""]);
}

/** 连同给密钥的那些一起问；从别的设备看时没有。 */
const both = async () => {
  const [d, giving] = await Promise.all([run("devices"), may("giving") ? run("giving") : undefined]);
  return { ...d, giving };
};

/** 问到的变了才重画，几秒问一次。 */
export function watching(root, draw, ask = both) {
  const turn = turns();
  let told;
  let clock;
  let over = false;
  /** `now`：用户刚改了什么，一定要画。 */
  const look = async (now = false) => {
    clearTimeout(clock);
    const t = turn(now);
    const d = await ask();
    await t.free();
    if (over) return;
    if (!t.late()) {
      // 来回的时间一直在变，不为它重画，还剩几秒也是；最后在线只看到分钟
      const same = JSON.stringify(d, (k, v) => (k === "seen" ? Math.floor(v / 60_000) : ["round_trip", "seconds"].includes(k) ? undefined : v));
      if (t.must() || same !== told) draw(d);
      told = same;
      t.drawn();
    }
    again();
  };
  const again = () => {
    clearTimeout(clock);
    if (over) return;
    clock = setTimeout(() => look().catch((e) => {
      if (!e.code) console.error(e);
      again();
    }), 3000);
  };
  return { look, stop: () => { over = true; clearTimeout(clock); } };
}

async function overview(root) {
  const reach = await reaching();
  const page = watching(root, (d) => {
    refill(root, h("h1", {}, "我的设备"),
      h("p", { class: "lead" }, "在一台设备上看、操作另一台上的 wishledger。内容只在你的设备之间传，都加密。"),
      reach, identity(d.identity, page.look),
      d.on && d.trouble && h("div", { class: "attention", role: "status" }, h("strong", {}, "现在连不上别的设备"), h("p", {}, u(d.trouble))),
      offered(d.giving?.offered ?? []), introduced(d.introduced ?? []), told(d.removed ?? []), toChange(d.giving?.given ?? [], page.look),
      d.untold?.length > 0 && h("p", { class: "warning" }, "你移除过设备，", joined(d.untold), "还不知道。连上就告诉；急的话，到那台上也移除一次。"),
      h("section", {}, h("h2", {}, "其他设备"),
        d.devices.length > 0
          ? h("ul", { class: "rows" }, d.devices.map((x) => h("li", {}, h("a", { class: "row", href: `#/devices/${x.key}` },
            h("span", { class: "row-main" }, h("strong", {}, u(x.name)),
              h("p", {}, kinds[x.kind], !x.mine && "，别人的", x.state?.is !== "up" && ["，最后在线：", time(x.seen)])),
            state(x, d.on), icon("next")))))
          : h("p", { class: "hint" }, "还没有。两台都装好 wishledger，在一台上显示配对码，在另一台上扫或粘贴。"),
        may("start_pairing") ? h("div", { class: "buttons" }, h("a", { class: "button primary", href: "#/devices/add" }, "加一台"))
          : h("p", { class: "hint" }, "要加一台，或改这里的设置，请到那台设备上做。")),
      h("section", {}, h("h2", {}, "端口转发"), h("ul", { class: "rows" }, h("li", {}, h("a", { class: "row", href: "#/ports" },
        h("span", { class: "row-main" }, "在外面也能连到家里的网页服务等"), icon("next"))))),
      h("section", {}, h("h2", {}, "这一台"), naming(d, page.look), linking(d, page.look),
        may("helping_now") && h("ul", { class: "rows" }, h("li", {}, h("a", { class: "row", href: "#/devices/help" },
          h("span", { class: "row-main" }, h("strong", {}, "帮忙连接"), h("p", {}, "不在同一个 Wi-Fi 下时，怎么连得上")), icon("next"))))));
  });
  await page.look();
  return { title: "我的设备", stop: page.stop };
}

const joined = (names) => names.map((n, i) => [i > 0 && "、", "“", u(n), "”"]);

/** 别的自己的设备介绍来的，等用户看。 */
function introduced(all) {
  return all.length > 0 && h("section", {}, h("h2", {}, "等你同意的"),
    h("ul", { class: "rows" }, all.map((x) => h("li", {}, h("a", { class: "row need", href: `#/devices/new-${x.key}` },
      h("span", { class: "tile" }, icon("devices")),
      h("span", { class: "row-main" }, h("strong", {}, "它说自己叫“", u(x.said), "”"), h("p", {}, kinds[x.kind], "，", joined(x.by), "介绍的，", time(x.time))),
      h("span", { class: "button primary", "aria-hidden": "true" }, "看看"))))));
}

/** 别的自己的设备说移除了，这一台也跟着移除了的。 */
function told(all) {
  return all.length > 0 && h("section", {}, h("h2", {}, "在别的设备上移除的"),
    h("p", {}, "这一台也不再认得它们。还要用就重新配对。不是你做的话，说的那台可能在别人手里：先移除它。"),
    h("ul", { class: "rows" }, all.map((x) => {
      const row = [h("span", { class: "row-main" }, h("strong", {}, "“", u(x.name), "”"), h("p", {}, "“", u(x.by), "”说的，", time(x.time)))];
      return h("li", {}, x.by_key ? h("a", { class: "row", href: `#/devices/${x.by_key}` }, row, h("span", { class: "button", "aria-hidden": "true" }, "看说的那台")) : h("div", { class: "row" }, row));
    })));
}

/** 到那台上哪里核对、同意：服务器多半没有屏幕，电脑也可能没有。 */
function there(kind) {
  const line = h("code", {}, "wishledger devices accept");
  return {
    phone: ["拿起那台设备，打开它的“我的设备”"],
    computer: ["到那台设备上，打开它的“我的设备”（没有屏幕的，在它的终端里运行 ", line, "）"],
    server: ["在那台设备的终端里运行 ", line],
  }[kind];
}

/** 介绍来的一台，要不要认得。 */
async function meeting(root, key) {
  const page = watching(root, (d) => {
    const x = (d.introduced ?? []).find((y) => y.key === key);
    if (!x) {
      return fill(root, h("h1", {}, "没有在等的了"), h("p", {}, "可能已经同意过，或介绍它的那台已经移除。"),
        h("div", { class: "buttons" }, h("a", { class: "button", href: "#/devices" }, "看我的设备")));
    }
    const name = h("input", { name: "name", value: x.name, autocomplete: "off", maxlength: 40 });
    const k = keeping("meeting", {}, field("叫它什么", name),
      h("p", { class: "hint" }, "同意以后，它在这一台上什么都不能做；要给它权限，再到它那一页改。那台上也要同意一次“", u(d.name), "”，两台才连得上。"),
      h("div", { class: "buttons" },
        x.number && armed(action("同意", async () => {
          await run("accept_introduced", { device: key, name: name.value });
          toast("认得它了");
          location.hash = `#/devices/${key}`;
        }, { class: "approve" })),
        action("不同意", async () => {
          await run("decline_introduced", { device: key });
          toast("不会再问这一台");
          location.hash = "#/devices";
        }, { class: "reject" })));
    refill(root, h("h1", {}, "要认得这台设备吗？"),
      h("section", { needs: "accept_introduced" },
        h("p", {}, joined(x.by), "介绍了一台", kinds[x.kind], "，说它也是你的设备。", time(x.time), "。"),
        h("p", {}, "它说自己叫“", u(x.said), "”。这个名字是它自己起的，谁都能这样起。"),
        x.same_name && h("p", { class: "warning" }, "已经有一台叫这个名字。要是没有重新装过，这一台可能是冒充的。"),
        x.removed && h("p", { class: "warning" }, x.removed.by ? ["“", u(x.removed.by), "”说移除过它："] : "你移除过它：", time(x.removed.time), "。"),
        x.number ? [h("p", {}, there(x.kind), "：那里也有“", u(d.name), "”，写着同样的数字。没有、不一样，就不要同意。"), number(x.number)]
          : h("p", { class: "warning" }, "互联没有开着，核对不了。先在“我的设备”里打开。"),
        k.box));
  });
  await page.look();
  return { title: "我的设备", stop: page.stop };
}

/** 由介绍认得、还没有连上过的：等那台也同意。 */
function introducedBy(x, own) {
  const t = x.through;
  return t && h("section", {}, h("h2", {}, "怎么认得的"),
    h("p", {}, "“", u(t.by), "”介绍的，你在", time(t.time), "同意。"),
    x.gives === null && [h("p", {}, "还没有连上过。那台上也要同意“", u(own), "”。", there(x.kind), "，那里写着同样的数字。"), t.number && number(t.number)]);
}

function naming(d, redraw) {
  const name = h("input", { name: "own-name", value: d.name, autocomplete: "off", maxlength: 40 });
  const k = keeping("own-name", { class: "inline", needs: "name_this_device" },
    field("名字", name, "配对时，别的设备看到的就是它。"),
    action("保存", () => k.save(() => run("name_this_device", { name: name.value }), redraw)(), { type: "submit" }));
  return k.box;
}

function linking(d, redraw) {
  const box = h("input", { type: "checkbox", role: "switch", name: "linking", checked: d.on, needs: "set_linking" });
  const note = h("span", { class: "hint", role: "status" });
  box.addEventListener("change", async () => {
    box.disabled = true;
    try {
      await run("set_linking", { on: box.checked });
      await redraw(true);
    } catch (e) {
      box.checked = !box.checked;
      fill(note, h("span", { class: "error-text" }, message(e)));
    }
    box.disabled = false;
  });
  return h("div", {}, h("label", { class: "check" }, box, h("strong", {}, "和我的其他设备连接")), note,
    h("p", { class: "hint" }, "关掉以后，别的设备都连不上这一台，这一台也连不上它们。配对过的都还记着。没有配对过设备时，不会用到网络。"));
}

/** 私钥有事：数据是复制来的，或打不开了。 */
function identity(is, redraw) {
  if (is === "fine") return undefined;
  const settle = (fresh) => async () => {
    await run("set_identity", { new: fresh });
    toast(fresh ? "换好了，请重新配对" : "接着用原来的");
    await redraw(true);
  };
  const fresh = async () => {
    const yes = await confirm({ title: "换一个新的身份？", ok: "换新的", danger: true,
      body: h("p", {}, "这一台认得的设备都会移除，它们也不再认得这一台，要一台台重新配对。应用和数据都不变。") });
    if (yes) await settle(true)();
  };
  return is === "copied"
    ? h("div", { class: "attention" }, h("strong", {}, "这份数据像是从另一台机器复制来的"),
      h("p", {}, "两台机器用同一个身份，别的设备会分不清，所以互联先停着。"),
      h("p", {}, "原来那台不再用了，就接着用；两台都要用，就在这一台上换新的。"),
      h("div", { class: "buttons", needs: "set_identity" }, action("原来那台不用了，接着用", settle(false)), action("换新的", fresh)))
    : h("div", { class: "attention" }, h("strong", {}, "打不开这一台的身份"),
      h("p", {}, "密钥库打不开，或里面的私钥不在了，所以连不上别的设备。密钥库锁着的话，先去", h("a", { href: "#/resources" }, "模型"), "页解锁；真的丢了，只能换一个新的。"),
      h("div", { class: "buttons", needs: "set_identity" }, action("换新的", fresh)));
}

/** 选一台设备在这一台上能做什么。 */
function choosing(name, value, changed = () => {}) {
  let now = value;
  const more = h("div", { "aria-live": "polite" });
  const say = () => fill(more, now === "none" ? h("p", { class: "hint" }, "只知道有这一台、它在不在线。") : h("p", { class: "hint" }, operating),
    now === "approve" && h("div", { class: "risk" }, h("p", {}, approving)));
  const box = h("fieldset", { class: "terms" }, h("legend", {}, "它在这一台上"),
    [["none", "什么都不能做"], ["operate", "能操作"], ["approve", "能操作，也能替这一台批准"]].map(([v, text]) =>
      h("label", { class: "check" }, h("input", { type: "radio", name, value: v, checked: v === now,
        onchange: () => { now = v; say(); changed(v); } }), text)), more);
  say();
  return { box, value: () => now, set: (v) => {
    now = v;
    for (const r of box.querySelectorAll("input")) r.checked = r.value === v;
    say();
  } };
}

async function one(root, key) {
  const page = watching(root, (d) => {
    const x = d.devices.find((y) => y.key === key);
    if (!x) return fill(root, h("h1", {}, "不认得这台设备"), h("p", {}, "可能已经移除了。"));
    refill(root, h("h1", {}, u(x.name)),
      h("p", { class: "lead" }, kinds[x.kind], x.mine ? "，我的设备" : "，别人的设备", "。", state(x, d.on)),
      x.state?.is === "refused" && !(x.through && x.gives === null) && h("p", { class: "warning" }, u(x.state.why)),
      x.state?.is === "down" && h("p", { class: "hint" }, "最后在线：", time(x.seen), "。原因：", u(x.state.why), "。会一直再试。"),
      // 从别的设备来看时，不能再从这里去第三台
      !guest() && h("section", {}, h("h2", {}, "操作它"),
        x.gives === "none" ? h("p", {}, "它没有让这一台操作。要在它的“我的设备”里改。")
          : [h("p", {}, "这一台在它上面：", rightNames[x.gives] ?? "还不知道能做什么，连上一次以后才知道", "。"),
            h("div", { class: "buttons" }, button("打开它的页面", () => openDevice(key), { class: "primary", disabled: !d.on || (x.through && x.gives === null) }))]),
      introducedBy(x, d.name),
      x.mine && giveIt(d.giving, x),
      rights(x, page.look),
      renaming(x, page.look),
      h("section", { needs: "remove_device" }, h("h2", {}, "移除"),
        h("p", {}, "马上断开，不再认得它，要用得重新配对。它在这一台上做过的事还留着记录。", x.mine && "你的其他设备也会跟着移除它，不在线的连上以后再说。", "它那边也要移除一次：那里还记着这一台。"),
        h("div", { class: "buttons" }, action("移除", () => removing(x), { class: "danger" }))));
  });
  await page.look();
  return { title: "我的设备", stop: page.stop };
}

async function removing(x) {
  const yes = await confirm({ title: ["移除“", u(x.name), "”？"], ok: "移除", danger: true,
    body: [h("p", {}, "它正开着的页面会马上断开，以后连不上这一台。"), h("p", {}, "它已经看到、存下的内容收不回来。", x.mine ? "你的其他设备连着的马上也移除它，不在线的连上以后才知道。" : "只在这一台上移除。")] });
  if (!yes) return;
  await run("remove_device", { device: x.key });
  toast("移除了");
  location.hash = "#/devices";
}

function rights(x, redraw) {
  const pick = choosing("rights", x.rights);
  const k = keeping("rights", { needs: "set_device_rights" },
    !x.mine && h("p", { class: "warning" }, "这是别人的设备，信得过 TA 才给。"), pick.box,
    h("div", { class: "buttons" }, action("保存", () => k.save(() => run("set_device_rights", { device: x.key, rights: pick.value() }), redraw)(), { type: "submit" })));
  return h("section", {}, h("h2", {}, "它能做什么"), k.box);
}

function renaming(x, redraw) {
  const name = h("input", { name: "name", value: x.name, autocomplete: "off", maxlength: 40 });
  const k = keeping("name", { class: "inline", needs: "rename_device" },
    field("在这一台上叫它", name, x.said !== x.name && ["它自己报的名字：“", u(x.said), "”"]),
    action("保存", () => k.save(() => run("rename_device", { device: x.key, name: name.value }), redraw)(), { type: "submit" }));
  return h("section", {}, h("h2", {}, "名字"), k.box);
}

/** 核对数字：两台上的要一样。 */
const number = (n) => h("p", { class: "pair-number" }, h("strong", {}, u(n)));

/** 开着相机时界面被收回过：拍好的那张，等“加一台”那页来认。 */
let kept;
export const hold = (pairing) => { kept = pairing; };

async function add(root) {
  if (!may("start_pairing")) {
    fill(root, h("h1", {}, "加一台"), h("p", {}, "请到那台设备上加。"));
    return { title: "加一台" };
  }
  let over = false;
  let clock;
  /** 正在画的是什么：一样就不重画，确认卡上填的不会丢。 */
  let told;
  /** 我们这边开始过，还没有完。 */
  let busy = false;
  /** 是粘贴的那一头：成没成由那条命令说，不看进度。 */
  let joining = false;
  /** 确认卡还在时，随时变的那几句。 */
  let live;
  const title = h("h1", {}, "加一台");
  /** 换掉标题下面的。 */
  const reach = await reaching();
  const put = (...content) => fill(root, title, reach, content);
  const code = h("textarea", { name: "code", rows: 3, autocomplete: "off", spellcheck: "false", autocapitalize: "off" });
  const others = h("input", { type: "checkbox", name: "others" });

  const done = (where, say) => {
    busy = false;
    over = true;
    clearTimeout(clock);
    toast(say);
    location.hash = where;
  };
  const start = async () => {
    busy = true;
    joining = false;
    try {
      draw(await run("start_pairing"));
    } catch (e) {
      busy = false;
      throw e;
    }
    poll();
  };
  const halt = async () => {
    busy = false;
    await run("stop_pairing");
    told = undefined;
    choose();
  };
  const join = async () => {
    const [text, mine] = [code.value.trim(), !others.checked];
    if (!text) throw Object.assign(new Error("请先粘贴另一台的配对码"), { code: "invalid" });
    const before = new Set((await run("devices")).devices.map((d) => d.key));
    const sent = handIn(code);
    busy = joining = true;
    told = undefined;
    put(finding(), stopping("取消"));
    poll();
    try {
      const { devices } = await run("join_device", { code: text, mine });
      if (over) return;
      sent();
      const fresh = devices.filter((d) => !before.has(d.key));
      done(fresh.length === 1 ? `#/devices/${fresh[0].key}` : "#/devices", "配对好了");
    } catch (e) {
      if (over || !busy) return;
      busy = false;
      told = undefined;
      choose(message(e));
    }
  };
  const stopping = (text) => h("div", { class: "buttons" }, action(text, halt));

  const finding = () => [h("p", { class: "loading", role: "status" }, "正在找那台设备…"),
    h("p", { class: "hint" }, "多半几秒就好，网络慢时要半分钟。那台要一直显示着配对码。")];

  /** 认出照片里的，填在框里；配不配对还是点了“配对”才开始。 */
  const read = async (file) => {
    if (!file) return;
    code.value = await scan(file);
    toast("认出来了，点“配对”");
    pairing.focus();
  };
  const snap = (from) => async () => read(await photo(from, { pairing: true }));
  const joiner = action("配对", join, { type: "submit", class: onPhone() ? "primary" : undefined });
  const pairing = joiner.querySelector("button");

  /** 还没有开始：两种办法。`why`：上一次为什么没成。 */
  function choose(why) {
    const showing = h("section", {}, h("h2", {}, "在这一台上显示配对码"),
      h("p", {}, onPhone() ? "另一台也是手机，或没有相机、扫不了时才用。再用另一台扫，或在那里粘贴。" : "再用手机扫，或在另一台电脑上粘贴。都在那台的“我的设备 → 加一台”里。"),
      h("div", { class: "buttons" }, action("显示配对码", start, { class: onPhone() ? undefined : "primary" })));
    const pasting = h("section", {}, h("h2", {}, onPhone() ? "扫另一台的配对码" : "粘贴另一台的配对码"),
      onPhone() && h("p", {}, "在电脑上打开“我的设备 → 加一台”，点“显示配对码”，再用这部手机拍下来。"),
      onPhone() && h("div", { class: "buttons" }, action("拍配对码", snap("camera")), action("从相册选", snap("album"))),
      h("form", { onsubmit: (e) => e.preventDefault() }, field(onPhone() ? "也可以粘贴那一串字" : "另一台上显示的那一串字", code, "没有屏幕的设备，在它的终端里运行 wishledger devices pair。"),
        h("label", { class: "check" }, others, "那是别人的设备"),
        h("div", { class: "buttons" }, joiner)));
    put(why && h("div", { class: "attention", role: "alert" }, h("strong", {}, "没有配对"), h("p", {}, u(why))),
      onPhone() ? [pasting, showing] : [showing, pasting]);
  }

  function draw(p) {
    if (p.is === "idle") {
      if (!busy || joining) return;
      busy = false;
      told = undefined;
      return choose(p.why ?? undefined);
    }
    live?.(p);
    const now = JSON.stringify([p.is, p.code, p.guest?.key, p.guest?.number, p.number]);
    if (now === told) return;
    told = now;
    live = undefined;
    if (p.is === "opening") put(h("p", { class: "loading", role: "status" }, "正在打开网络…"), stopping("取消"));
    if (p.is === "joining") put(finding(), stopping("取消"));
    if (p.is === "showing") codeOf(p);
    if (p.is === "asking") card(p);
    if (p.is === "waiting") {
      put(h("section", {}, h("h2", {}, "等另一台同意"), h("p", { role: "status" }, "找到了一台", kinds[p.kind], "，它说自己叫“", u(p.name), "”。那台上应当显示同样的数字："), number(p.number),
        h("p", {}, "一样的话，在那台上点“同意”。不一样就取消：连上的可能不是你要的那台。"), stopping("取消")));
    }
  }

  function codeOf(p) {
    const left = h("p", { class: "hint" });
    const text = h("p", { class: "pair-code" }, u(p.code));
    live = (q) => { if (q.is === "showing") fill(left, `还有 ${Math.max(1, Math.ceil(q.seconds / 60))} 分钟失效，只能用一次。`); };
    live(p);
    put(h("section", {}, h("h2", {}, "用另一台扫，或在那里粘贴"),
      h("p", {}, onPhone() ? "电脑上也显示着配对码的话，这里点“取消”，改用手机拍电脑的。" : "用手机扫这个，两边只要一台显示。手机上也显示着的话，在手机上点“取消”，再点“拍配对码”。"),
      drawQr(p.qr, "配对码"),
      h("div", { class: "buttons" }, button("复制配对码", () => copy(p.code, text)), action("取消", halt)), left, text,
      h("p", { class: "hint" }, "拿到它的人这几分钟里能来请求配对，要你在这里同意才成。只发给自己。")));
  }

  function card({ guest: g, ...rest }) {
    const name = h("input", { name: "name", value: g.known?.name ?? g.name, autocomplete: "off", maxlength: 40 });
    let mine = g.known?.mine ?? true;
    const warn = h("div", { "aria-live": "polite" });
    const tell = () => fill(warn, !mine && h("div", { class: "risk" }, h("strong", {}, "别人的设备，信得过 TA 才给权限"), h("p", {}, operating)));
    const pick = choosing("rights", g.known?.rights ?? "operate");
    const whose = h("fieldset", { class: "terms" }, h("legend", {}, "它是"),
      [[true, "我的设备"], [false, "别人的设备"]].map(([v, text]) => h("label", { class: "check" }, h("input", { type: "radio", name: "whose", value: String(v), checked: v === mine,
        // 换成别人的：重新从什么都不给开始
        onchange: () => { mine = v; pick.set(v ? "operate" : "none"); tell(); } }), text)));
    const news = h("div", { role: "status" });
    live = (q) => q.guest && fill(news,
      q.guest.others && h("p", { class: "warning" }, "另外还有一台设备也拿着这个配对码来过，配对码可能被别人看到了。拿不准就点“不同意”，重新来一次。"),
      !q.guest.here && h("p", { class: "warning" }, "它断开了，可能会再连上。"));
    live({ guest: g, ...rest });
    tell();
    const accept = async () => {
      await run("accept_pairing", { device: g.key, name: name.value, mine, rights: pick.value() });
      done(`#/devices/${g.key}`, "配对好了");
    };
    put(h("section", {}, h("h2", {}, "要和这台设备配对吗？"),
      h("p", {}, "一台", kinds[g.kind], "，它说自己叫“", u(g.said), "”。", g.known && ["以前配对过，你叫它“", u(g.known.name), "”。"]),
      h("p", {}, "那台上应当显示同样的数字，不一样就不要同意："), number(g.number), news,
      h("form", { onsubmit: (e) => e.preventDefault() }, field("叫它什么", name), whose, warn, pick.box,
        h("div", { class: "buttons" }, armed(action("同意", accept, { class: "approve" })), action("不同意", halt, { class: "reject" })))));
  }

  async function poll() {
    clearTimeout(clock);
    if (over || !busy) return;
    try {
      const p = await run("pairing");
      if (over || !busy) return;
      draw(p);
    } catch (e) {
      if (!e.code) console.error(e);
    }
    clearTimeout(clock);
    if (busy && !over) clock = setTimeout(poll, 1000);
  }

  choose();
  const held = kept;
  kept = undefined;
  if (held?.problem) choose(held.problem);
  else if (held?.file) read(held.file).catch((e) => { if (!over && !busy) choose(message(e)); });
  return { title: "加一台", stop: () => {
    const was = busy && !over;
    over = true;
    clearTimeout(clock);
    // 走开就是不配了：配对码不留在外面等人来
    if (was) run("stop_pairing").catch((e) => { if (!e.code) console.error(e); });
  } };
}
