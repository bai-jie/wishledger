// “端口转发”（docs/design/port-forwarding.md）：上面是别的设备能连到这里的单子，下面是这一台能连到别处的。
//
// 单子上的一条就是放一台设备进这里的局域网，所以写清给谁、连到哪里；收回马上断。别的设备起的名字不可信，照文字放。

import { run } from "/api.js";
import { action, button, confirm, copy, field, fill, h, refill, toast, turns, u } from "/dom.js";
import { may } from "/guest.js";
import { icon } from "/icons.js";
import { status } from "/words.js";

export function show(root, { id }) {
  if (!may("ports")) {
    fill(root, h("h1", {}, "端口转发"), h("p", {}, "请到那台设备上看。"));
    return { title: "端口转发" };
  }
  return id ? edit(root, id) : overview(root);
}

const names = (i, keys) => i.devices.filter((d) => keys.includes(d.device)).map((d, n) => [n > 0 && "、", u(d.name)]);
const place = (e) => (e.host ? [u(e.host), " 的端口 ", String(e.port)] : `这台电脑的端口 ${e.port}`);

async function overview(root) {
  const turn = turns();
  let over = false;
  let clock;
  let told;
  async function look(now = false) {
    clearTimeout(clock);
    const t = turn(now);
    const i = await run("ports");
    await t.free();
    if (over) return;
    const same = JSON.stringify(i, (k, v) => (k === "round_trip" ? undefined : v));
    if (!t.late()) {
      if (t.must() || same !== told) draw(i);
      told = same;
      t.drawn();
    }
    again();
  }
  const again = () => {
    clearTimeout(clock);
    if (!over) clock = setTimeout(() => look().catch((e) => { if (!e.code) console.error(e); again(); }), 5000);
  };
  function draw(i) {
    refill(root, h("h1", {}, "端口转发"),
      h("p", { class: "lead" }, "在外面也能连到家里的服务，不用在路由器上开端口。"),
      h("section", {}, h("h2", {}, "别的设备能连到这里的"),
        i.entries.length > 0
          ? h("ul", { class: "rows" }, i.entries.map((e) => h("li", {}, h("a", { class: "row", href: `#/ports/${e.id}` },
            h("span", { class: "row-main" }, h("strong", {}, u(e.name)),
              h("p", {}, place(e), "，", e.devices.length > 0 ? ["给 ", names(i, e.devices), " 用"] : "没有给哪台设备用")),
            e.connections > 0 && status([`${e.connections} 条连接`, "on"]), icon("next")))))
          : h("p", { class: "hint" }, "没有。没有写在这里的，别的设备都连不到。"),
        i.devices.length > 0 ? h("div", { class: "buttons" }, h("a", { class: "button", href: "#/ports/add" }, "加一条"))
          : h("p", { class: "hint" }, "先在", h("a", { href: "#/devices" }, "我的设备"), "里和要用它的那台设备配对。")),
      i.devices.length > 0 && h("section", {}, h("h2", {}, "这一台能连到的"),
        i.devices.map((d) => there(d, look)),
        i.devices.some((d) => d.ports.length > 0) && h("p", { class: "hint" }, "地址只在这台设备上有用。8 小时没有连接就自己关掉。",
          !i.checks_user && "打开着的时候，这台设备上别的程序也能连；对方该有的密码照样要输。")));
  }
  await look();
  return { title: "端口转发", stop: () => { over = true; clearTimeout(clock); } };
}

/** 一台设备给了这一台哪些。 */
function there(d, look) {
  const is = d.state?.is;
  const why = is === "up" ? d.trouble : d.state?.why ?? d.trouble;
  return h("div", { class: "port-device" }, h("h3", {}, u(d.name), " ",
    status(is === "up" ? [d.state.relayed ? "在线，经中转" : "在线", "on"] : is === "connecting" ? ["正在连接", ""] : ["连不上", ""])),
  why && h("p", { class: "hint" }, u(why)),
  d.ports.length === 0 ? is === "up" && !why && h("p", { class: "hint" }, "它没有给这一台用的。要在那台设备的“端口转发”里加。")
    : h("ul", { class: "rows" }, d.ports.map((p) => h("li", {}, h("div", { class: "row" }, h("span", { class: "row-main" }, h("strong", {}, u(p.name)),
      p.open ? opened(p.open) : h("p", {}, p.here ? "" : "它局域网里的另一台，", `端口 ${p.port}`)),
    action(p.open ? "关掉" : "打开", async () => {
      await run(p.open ? "close_port" : "open_port", { device: d.device, id: p.id });
      await look(true);
    }, { "aria-label": `${p.open ? "关掉" : "打开"}：${p.name}`, needs: "open_port" }))))));
}

function opened(o) {
  const at = h("strong", { class: "exact" }, u(o.address));
  return [h("p", {}, "填 ", at, " ", button("复制", () => copy(o.address, at), { class: "link" })),
    h("p", {}, o.connections > 0 ? `现在有 ${o.connections} 条连接` : "现在没有连接"),
    o.trouble && h("p", { class: "warning" }, "上一次出的问题：", u(o.trouble))];
}

async function edit(root, id) {
  const i = await run("ports");
  const old = i.entries.find((e) => e.id === id);
  const title = id === "add" ? "加一条" : "端口转发";
  if (!old && id !== "add") {
    fill(root, h("h1", {}, "没有这一条"), h("p", {}, "可能已经删掉了。"));
    return { title };
  }
  let far = !!old?.host;
  const name = h("input", { name: "name", value: old?.name ?? "", placeholder: "家里的网页服务", autocomplete: "off", maxlength: 40 });
  const port = h("input", { name: "port", value: String(old?.port ?? ""), placeholder: "8080", inputmode: "numeric", autocomplete: "off", maxlength: 5 });
  const host = h("input", { name: "host", value: old?.host ?? "", autocomplete: "off", spellcheck: "false", autocapitalize: "off", placeholder: "192.168.1.20", maxlength: 253 });
  const hostField = field("它的地址或主机名", host, "只能是局域网里的，不能是网上的地址。");
  const say = () => { hostField.hidden = !far; };
  const radio = (group, value, now, text, changed) => h("label", { class: "check" }, h("input", { type: "radio", name: group, value, checked: now, onchange: changed }), text);
  const boxes = i.devices.map((d) => [d.device, h("input", { type: "checkbox", name: "device", value: d.device, checked: old?.devices.includes(d.device) ?? false }), d.name]);
  const save = async () => {
    const n = Number(port.value.trim());
    if (!Number.isInteger(n) || n < 1 || n > 65535) throw Object.assign(new Error("端口是 1 到 65535 的一个数"), { code: "invalid" });
    const spec = { name: name.value, host: far ? host.value.trim() : null, port: n, devices: boxes.filter(([, b]) => b.checked).map(([k]) => k) };
    if (far && !spec.host) throw Object.assign(new Error("请填那台机器的地址"), { code: "invalid" });
    await (old ? run("change_port", { id, port: spec }) : run("add_port", { port: spec }));
    toast(old ? "改好了" : "加好了");
    location.hash = "#/ports";
  };
  const remove = async () => {
    const yes = await confirm({ title: ["删掉“", u(old.name), "”？"], ok: "删掉", danger: true, body: h("p", {}, "正连着的马上断开，以后也连不到。") });
    if (!yes) return;
    await run("remove_port", { id });
    toast("删掉了");
    location.hash = "#/ports";
  };
  const form = h("form", { onsubmit: (e) => e.preventDefault() },
    field("名字", name),
    h("fieldset", { class: "terms" }, h("legend", {}, "连到哪里"),
      radio("where", "here", !far, "这台电脑", () => { far = false; say(); }), radio("where", "far", far, "局域网里的另一台", () => { far = true; say(); })), hostField,
    field("端口", port, "要连的服务听的 TCP 端口。"),
    h("fieldset", { class: "terms" }, h("legend", {}, "给哪几台设备用"),
      boxes.length > 0 ? boxes.map(([, b, called]) => h("label", { class: "check" }, b, u(called)))
        : h("p", { class: "hint" }, "还没有别的设备，先在", h("a", { href: "#/devices" }, "我的设备"), "里配对。")),
    h("div", { class: "risk" }, h("p", {}, "勾上的设备随时能连到这里，不会再问你；连上以后做什么，wishledger 看不到，也不记。只给自己的设备，那边的密码要设好。")),
    h("div", { class: "buttons" }, old ? action("保存", save, { type: "submit", class: "primary", needs: "change_port" }) : action("加上", save, { type: "submit", class: "primary", needs: "add_port" }),
      old && action("删掉", remove, { class: "danger", needs: "remove_port" })));
  say();
  fill(root, h("h1", {}, old ? u(old.name) : title), old?.connections > 0 && h("p", { class: "lead" }, `现在有 ${old.connections} 条连接正经过它。`), form);
  return { title };
}
