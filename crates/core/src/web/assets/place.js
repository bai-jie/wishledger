// 数据在哪：存在哪个文件夹、占多大，卸载程序后会留下什么。

import { onDesktop, onPhone, run } from "/api.js";
import { size } from "/contents.js";
import { action, button, confirm, exact, fill, h, toast } from "/dom.js";
import { time } from "/words.js";

/** 一共占多大。 */
export const taken = (p) => `${p.partial ? "至少 " : ""}${size(p.ledger + p.secrets + p.other + (p.upgrade_backup?.bytes ?? 0))}`;

/** 只在桌面版里有用（那边的 `pages.rs`）：由它打开自己知道的那个数据目录，这里不说是哪个。 */
const OPEN = "desktop://localhost/open-data";

/** 复制一段文字；复制不了就选中 `shown`。 */
export async function copy(text, shown) {
  try {
    await navigator.clipboard.writeText(text);
    toast("复制了");
  } catch {
    getSelection().selectAllChildren(shown);
    toast("没能复制。已经选中了，请自己按复制的快捷键");
  }
}

/** 升级数据之前的备份。`again`：删了以后重新画。 */
function backup(b, again) {
  const drop = async () => {
    const yes = await confirm({
      title: "删掉升级前的备份？",
      body: [h("p", {}, "现在的数据不受影响。但以后发现升级有问题时，不能再换回升级前。")],
      ok: "删掉", danger: true,
    });
    if (!yes) return;
    await run("delete_upgrade_backup");
    toast("删掉了");
    await again();
  };
  return h("li", {}, h("div", { class: "place-size" }, h("span", {}, "升级前的备份"), h("span", {}, size(b.bytes))),
    h("p", { class: "hint" }, "更新前的整份数据，到期清理的内容也还在里面。",
      b.until ? [time(b.until), " 自动删"] : "几天后自动删", "，你删除内容时一起删。"),
    h("div", { class: "buttons" }, action("现在就删", drop)));
}

function sizes(p, again) {
  const row = (title, n, hint) => h("li", {}, h("div", { class: "place-size" }, h("span", {}, title), h("span", {}, size(n))),
    hint && h("p", { class: "hint" }, hint));
  return h("ul", { class: "rows place-rows" },
    row("账本", p.ledger, ["应用、设置和做过的事。其中网页正文、命令输出、文件的旧内容等有 ", size(p.contents), "，",
      h("a", { href: "#/settings" }, "可以设多久后清理"), "。"]),
    row("密钥", p.secrets),
    row("其余", p.other),
    p.upgrade_backup && backup(p.upgrade_backup, again));
}

function kept(e, mac) {
  if (e.kind === "master_key") {
    return h("li", {}, h("strong", {}, "钥匙串里的主密钥"),
      h("p", {}, "叫 ", exact(mac ? "wishledger" : "wishledger 的主密钥"), "，编号 ", exact(e.name)),
      h("p", { class: "hint" }, mac ? "在“钥匙串访问”里搜 wishledger 能找到。" : "在 KWalletManager 或“密码和密钥”里搜 wishledger 能找到。",
        "只用来解开这里存的密钥。"));
  }
  if (e.kind === "autostart") {
    return h("li", {}, h("strong", {}, "登录后自动启动的设置"), h("p", {}, exact(e.file)),
      h("p", { class: "hint" }, e.file.endsWith(".service") ? "在终端里运行 wishledger autostart off 就会删掉。" : `在${mac ? "菜单栏" : "托盘"}图标的菜单里关掉，就会删掉。`));
  }
  return h("li", {}, h("strong", {}, "桌面版的小文件夹"), h("p", {}, exact(e.dir)),
    h("p", { class: "hint" }, "只用来保证同时只开一个，里面没有你的数据。"));
}

function leaving(p) {
  const has = (kind) => p.elsewhere.some((e) => e.kind === kind);
  return h("section", {}, h("h2", {}, "卸载以后"),
    h("p", {}, "卸载程序不会删这些，重新装上还能接着用。想清干净，按这个顺序："),
    h("ol", {},
      has("autostart") && h("li", {}, "关掉登录后自动启动"),
      h("li", {}, "退出 wishledger，再卸载程序"),
      h("li", {}, "删掉上面的数据目录", has("desktop") && "和桌面版的小文件夹"),
      has("master_key") && h("li", {}, "删掉钥匙串里的主密钥。数据目录有备份、以后还要用的，就别删")),
    h("p", { class: "hint" }, "应用整理过、新建过的文件是你自己的，不受影响；但数据删掉以后，做过的事不能再撤销。"));
}

export async function show(root) {
  const p = await run("data_place");
  const again = () => show(root);
  const total = h("p", { class: "place-total" }, h("strong", {}, taken(p)));
  if (onPhone()) {
    fill(root, h("h1", {}, "占用空间"), total, sizes(p, again),
      h("section", {}, h("h2", {}, "卸载以后"),
        h("p", {}, "卸载时系统会一起删掉，想留的应用先导出：在应用的页面里点“导出备份”。"),
        h("p", { class: "hint" }, "应用整理过、新建过的文件是你自己的，不受影响。")));
    return { title: "占用空间" };
  }
  const dir = exact(p.dir);
  fill(root, h("h1", {}, "数据在哪"),
    h("section", {}, h("h2", {}, "数据目录"), h("p", { class: "place-dir" }, dir),
      h("div", { class: "buttons" }, onDesktop() && h("a", { class: "button", href: OPEN }, "打开文件夹"),
        button("复制路径", () => copy(p.dir, dir))),
      h("p", { class: "hint" }, "里面的文件不要自己改或删，不然 wishledger 可能打不开。")),
    h("section", {}, h("h2", {}, "占多大"), total, sizes(p, again)),
    p.elsewhere.length > 0 && h("section", {}, h("h2", {}, "不在这个文件夹里的"),
      h("ul", { class: "rows place-rows" }, p.elsewhere.map((e) => kept(e, p.mac)))),
    leaving(p));
  return { title: "数据在哪" };
}
