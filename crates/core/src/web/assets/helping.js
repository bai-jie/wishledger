// “帮忙连接”：一台有公网地址的设备让其他设备经它找到对方（docs/design/devices.md）。
// 开关只在电脑上有；手机上只说明要准备什么、现在是谁在帮。

import { onPhone, run } from "/api.js";
import { size } from "/contents.js";
import { action, confirm, field, fill, h, refill, toast, turns, u } from "/dom.js";
import { may } from "/guest.js";
import { status } from "/words.js";

const title = "帮忙连接";
const PORT = 7443;

export async function helping(root) {
  if (!may("helping_now")) {
    fill(root, h("h1", {}, title), h("p", {}, "请到那台设备上看。"));
    return { title };
  }
  const turn = turns();
  let [told, clock, over] = [undefined, undefined, false];
  /** 刚才检查出来的，离开这一页以前一直留着。 */
  let checked = [];
  const draw = async (now = false) => {
    clearTimeout(clock);
    const t = turn(now);
    const d = await run("helping_now");
    await t.free();
    if (over) return;
    if (!t.late()) {
      const same = JSON.stringify([d, checked]);
      if (t.must() || same !== told) paint(d);
      told = same;
      t.drawn();
    }
    clearTimeout(clock);
    clock = setTimeout(() => draw().catch(again), 3000);
  };
  const again = (e) => {
    if (!e.code) console.error(e);
    if (!over) clock = setTimeout(() => draw().catch(again), 3000);
  };

  /** 打开、换地址，或照原来的再检查一次。 */
  const open = async (address, port) => {
    ({ checked = [] } = await run("help_others", { address, port }));
    await draw(true);
  };

  function form(at) {
    const address = h("input", { name: "address", value: at?.address ?? "", autocomplete: "off", spellcheck: "false", autocapitalize: "off", maxlength: 253, placeholder: "home.example.com" });
    const port = h("input", { name: "port", value: at?.port ?? PORT, inputmode: "numeric", autocomplete: "off", maxlength: 5 });
    const f = h("form", { needs: "help_others", onsubmit: (e) => e.preventDefault(), oninput: () => f.setAttribute("data-changed", "") },
      field("公网地址", address, "公网 IP 或域名。VPS 的在服务商的网页上看，家里的看路由器的 WAN 地址；IP 会变就用域名。"),
      field("端口", port, "TCP 和 UDP 都用它。"),
      h("div", { class: "buttons" }, action(at ? "换成这个" : "打开", async () => {
        const n = Number(port.value);
        if (!Number.isInteger(n) || n < 1 || n > 65535) throw Object.assign(new Error("端口要写成 1024 到 65535 之间的数"), { code: "invalid" });
        const sent = [address.value, port.value];
        checked = [];
        const r = await run("help_others", { address: address.value, port: n });
        checked = r.checked ?? [];
        if (address.value === sent[0] && port.value === sent[1]) f.removeAttribute("data-changed");
        toast(at ? "换好了" : "打开了");
        await draw(true);
      }, { type: "submit", class: at ? undefined : "primary" }, "正在打开、检查，可能要半分钟…")));
    return h("div", { "data-keep": `helping-${at?.address}-${at?.port}` }, f);
  }

  const stopping = async () => {
    const yes = await confirm({ title: "关掉帮忙连接？", ok: "关掉", danger: true,
      body: h("p", {}, "经这一台中转的会马上断开，不在同一个 Wi-Fi 下的设备可能再也找不到对方。已经直连着的不受影响。") });
    if (!yes) return;
    await run("stop_helping");
    checked = [];
    toast("关掉了");
    await draw(true);
  };

  function paint(d) {
    const { at } = d;
    refill(root, h("h1", {}, title),
      h("p", { class: "lead" }, "两台设备不在同一个 Wi-Fi 下时，要有一台一直开着、从外面连得到的帮它们找到对方。能直连就直连，不行就经它中转；内容都加密，它看不到。"),
      d.helpers?.length > 0 && h("section", {}, h("h2", {}, "在帮这一台的"),
        h("p", {}, d.helpers.map((n, i) => [i > 0 && "、", "“", u(n), "”"]), "。在外面也能连上其他设备，只要它们也和它配对过。")),
      at && now(d, at),
      !at && !d.helpers?.length && h("section", {}, h("h2", {}, "要准备什么"),
        h("p", {}, "一台一直开着、从外面连得到的设备，比如 VPS，或家里有公网地址的电脑。它睡眠时就帮不上了。"),
        h("ol", {}, h("li", {}, "在那一台上装好 wishledger，让它一直运行。"),
          h("li", {}, "放行 7443 端口，TCP 和 UDP 都要：VPS 在服务商的网页上放行，家里的在路由器上转发到那一台。"),
          h("li", {}, "在那一台的这一页打开，或运行：", h("code", {}, "wishledger relay on --address 它的公网地址")),
          h("li", {}, "让每台设备各和它配对一次，选“我的设备”。没有屏幕的，在它的终端里运行：", h("code", {}, "wishledger devices pair")))),
      onPhone() ? !at && h("p", { class: "hint" }, "手机不能帮忙：它没有固定的公网地址。")
        : at ? h("section", {}, h("h2", {}, "换地址或端口"), form(at))
          : h("section", {}, h("h2", {}, "让这一台帮忙"), h("p", {}, "这一台从外面连得到、一直开着才有用。"), form()),
      at && h("section", { needs: "stop_helping" }, h("h2", {}, "关掉"), h("div", { class: "buttons" }, action("关掉", stopping, { class: "danger" }))));
  }

  function now(d, at) {
    return h("section", {}, h("h2", {}, "这一台在帮忙"),
      h("p", {}, status(d.trouble ? ["现在用不了", "bad"] : d.running ? ["打开了", "on"] : ["正在打开", ""])),
      d.trouble && h("div", { class: "attention", role: "status" }, h("strong", {}, "别的设备现在不能经这一台连接"), h("p", {}, u(d.trouble))),
      h("dl", { class: "facts" },
        h("dt", {}, "地址"), h("dd", {}, u(at.address), `，端口 ${at.port}（TCP 和 UDP）`),
        h("dt", {}, "现在连着"), h("dd", {}, d.connected.length === 0 ? "没有" : d.connected.map((n, i) => [i > 0 && "、", u(n)])),
        h("dt", {}, "中转了"), h("dd", {}, `今天 ${size(d.today)}，最近 30 天 ${size(d.month)}`)),
      checked.length > 0 && h("div", { role: "status" }, h("h3", {}, "检查的结果"), h("ul", {}, checked.map((c) => h("li", {}, u(c))))),
      h("div", { class: "buttons", needs: "help_others" }, action("检查从外面连不连得到", () => open(at.address, at.port), {}, "正在检查，可能要半分钟…")));
  }

  await draw(true);
  return { title, stop: () => { over = true; clearTimeout(clock); } };
}
