// 分享应用：做一个发给别人的应用文件；收到应用文件时，装之前先看里面有什么。

import { importApp, inspectApp, onPhone, run } from "/api.js";
import { armed } from "/apps.js";
import { action, block, button, confirm, download, empty, exact, fill, h, list as ul, message, thenGo, toast, turns, u } from "/dom.js";
import { guest, onlyThere } from "/guest.js";
import { tile } from "/icons.js";
import { replace } from "/moves.js";
import { hand, store } from "/phone.js";
import { MAX_FILE, choosing, fileName, fileText } from "/saved.js";
import { amount, missing } from "/uninstall.js";
import { time } from "/words.js";

const link = (page, app) => `#/${page}/${encodeURIComponent(app)}`;
export const sharePage = (app) => link("share", app);

/** 最多列出几处要看一眼的。 */
const MAX_FOUND = 40;
/** 像网址、邮箱、手机号、文件夹的。只按样子找，不全。 */
const LIKELY = [
  /\bhttps?:\/\/[^\s"'`<>\\，。；、）]+/gi,
  /[\w.+-]+@[\w-]+(?:\.[\w-]+)+/g,
  /\b1[3-9]\d{9}\b/g,
  /(?:^|[^\w.:/~])((?:~|\/(?:home|Users|root|media|mnt|run|Volumes|storage|sdcard|data))\/[^\s"'`<>\\，。；）]+)/g,
  /\b[A-Za-z]:\\+[^\s"'`<>，。；）]+/g,
];

/** 里面所有的文字。说明这种文件的那几句是 wishledger 写的，不算。 */
function* texts(v) {
  if (typeof v === "string") yield v;
  else if (v && typeof v === "object") {
    for (const [k, x] of Object.entries(v)) {
      if (!Array.isArray(v)) yield k;
      yield* texts(x);
    }
  }
}

function likely({ manifest, code, examples, contracts, settings }) {
  // 能访问的网站、文件夹，不管写成什么样
  const found = new Set(Object.values(manifest.permissions ?? {}).flat().filter((x) => typeof x === "string"));
  for (const t of texts([manifest, code, examples, contracts, settings])) {
    for (const r of LIKELY) for (const [x, inner] of t.matchAll(r)) found.add(inner ?? x);
  }
  return [...found];
}

/** 文件的全文，点开才画。 */
const whole = (text) => {
  const box = h("div", {});
  return h("details", {
    ontoggle: async (e) => { if (e.target.open && !box.firstChild) fill(box, block(await text(), { max: 300, lang: "json" })); },
  }, h("summary", {}, "看文件的全文"), box);
};

/** 分享一个应用。页面上看到的就是要发出去的那一份。 */
export async function show(root, { id: app, reload }) {
  if (guest()) {
    fill(root, h("a", { class: "back", href: link("app", app) }, "回到应用"), empty(onlyThere("分享"), h("p", {}, "从别的设备打开时，存不了文件。")));
    return { title: "分享" };
  }
  const find = async () => (await run("apps")).find((a) => a.app === app);
  const info = await find();
  if (!info) {
    await missing(root, app);
    return { title: "分享" };
  }
  const version = (a) => JSON.stringify([a?.active, a?.active ? null : a?.pending]);
  const settings = await run("settings", { app });
  const stays = (s) => ["secret", "folder", "mailbox"].includes(s.spec.type);
  const value = (s) => (info.active ? s.active_value : s.value) ?? "";
  const chosen = new Set();
  const begin = turns();
  const [inside, send, said, news] = [h("div", { class: "shared" }), h("div", { class: "buttons" }), h("p", { class: "hint", role: "status" }), h("div", { role: "status" })];

  const buttons = (f) => {
    const [name, text] = [fileName(f), fileText(f)];
    const save = async () => {
      fill(said);
      if (!onPhone()) download(name, [text], "application/json");
      else if (!(await store(name, text))) return fill(said, "没有存。");
      fill(said, "存好了，可以用聊天软件、邮件发给别人。");
    };
    return onPhone()
      ? [action("分享…", () => hand(name, text), { class: "primary" }), action("存成文件", save)]
      : action("存成文件", save, { class: "primary" });
  };
  const draw = async () => {
    const turn = begin(true);
    // 换好之前不能发：发出去的要和看到的一样
    for (const b of send.querySelectorAll("button")) b.disabled = true;
    const f = await run("share_app", { app, settings: [...chosen] });
    if (turn.late()) return;
    turn.drawn();
    const found = likely(f);
    fill(inside, found.length > 0 && [
      h("p", {}, "里面有这些网址、邮箱、手机号、文件夹："),
      ul([...found.slice(0, MAX_FOUND).map((x) => exact(x)), found.length > MAX_FOUND && `……一共 ${found.length} 处`].filter(Boolean), "plain dots found-in-file"),
    ], h("p", {}, found.length > 0 ? "这只是按样子找出来的，" : "没有看到网址、邮箱、手机号、文件夹。但这只是按样子找的，", "人名、地址这些找不出来，要自己看一遍。"),
    whole(() => fileText(f)));
    fill(send, buttons(f));
  };
  const pick = (s) => {
    const box = h("input", {
      type: "checkbox", name: "with",
      onchange: () => {
        chosen[box.checked ? "add" : "delete"](s.key);
        draw().catch((e) => fill(send, h("p", { class: "error-text" }, message(e))));
      },
    });
    return h("label", { class: "check" }, box, h("span", {}, u(s.spec.title), "：", value(s) ? exact(value(s)) : "（空着）"));
  };
  const [never, free] = [settings.filter(stays), settings.filter((s) => !stays(s))];
  await draw();
  fill(root, h("a", { class: "back", href: link("app", app) }, "回到应用"),
    h("header", { class: "app-head" }, h("div", { class: "app-top" }, tile(info, "big"), h("h1", {}, "分享 ", u(info.name, "name"))),
      h("p", { class: "lead" }, "做成一个文件发给别人。收到的人用 wishledger 打开它，先看权限，同意了才能用。")),
    news,
    h("section", { "aria-labelledby": "what" }, h("h2", { id: "what" }, "文件里有什么"),
      ul(["有：应用的名称、说明、代码、例子", "没有：它保存的数据、你做过的事、同意过的权限、密钥、选过的文件夹"], "plain dots")),
    free.length > 0 && h("section", { "aria-labelledby": "with" }, h("h2", { id: "with" }, "要带上你填的设置吗"),
      h("p", { class: "hint" }, "不勾就不带，收到的人看到的是应用原来的默认值。"),
      h("div", { class: "choices" }, free.map(pick)),
      never.length > 0 && h("p", { class: "hint" }, "这些永远不带：", u(never.map((s) => s.spec.title).join("、")), "。")),
    h("section", { "aria-labelledby": "look-over" }, h("h2", { id: "look-over" }, "发出去之前看一遍"),
      h("p", {}, "名称、说明、代码、例子、默认值里，可能有你许愿时说过的名字、网址、文件夹。有不想给别人看的，先",
        h("a", { href: `#/wish?app=${encodeURIComponent(app)}` }, "让模型改掉"), "。"),
      inside),
    send, said);
  const seen = version(info);
  return {
    title: "分享",
    changed: async () => {
      if (version(await find()) === seen) return;
      fill(news, h("div", { class: "risk" }, "应用变了，这一页还是原来的。", button("重新看", reload, { class: "link" })));
    },
  };
}

/** 收到、还没有装的文件：{name, file} 或 {name, error}。只在这个页面里，刷新就没有了。 */
let held;

/** 这页上打过字、还没有交的输入框。 */
let typed = [];
document.addEventListener("input", (e) => {
  if (e.target.matches?.("textarea, input:not([type=checkbox], [type=radio], [type=file])") && !typed.includes(e.target)) typed.push(e.target);
}, true);
const writing = () => {
  typed = typed.filter((e) => e.isConnected);
  return document.querySelector("form[data-changed]") || typed.some((e) => e.value !== "");
};

/** 先留着，等页面能显示了再看。 */
export const hold = (got) => { held = got; };

function look(got) {
  hold(got);
  if (location.hash === "#/received") window.dispatchEvent(new HashChangeEvent("hashchange"));
  else location.hash = "#/received";
}

/** 弹出来问着的 `{ go, d }`：这时又交来了别的，答应的话看最后来的那个。 */
let asking;

/** 外面交来的，用户正在做别的就先问，不换掉他的页面。`what`：说收到了什么；`go`：去看。 */
export async function offer(what, go) {
  document.getElementById("incoming")?.remove();
  const open = () => [...document.querySelectorAll("dialog[open]")];
  if (open().length > 0) {
    // 开着弹出的面板时，压在它下面的看不清、也点不到，所以也弹出来
    // 点了按钮，过一会儿才听到它关上：这之间来的，点的是“看一看”就换成看它，点的是“取消”就另外再问
    if (asking && (asking.d.open || asking.d.returnValue === "yes")) return void (asking.go = go);
    const answer = confirm({ title: what, body: writing() ? "正在填的还没有提交，现在去看就没有了。" : "现在开着的这个会关上。", ok: "看一看" });
    const mine = asking = { go, d: open().at(-1) };
    const yes = await answer;
    if (asking === mine) asking = undefined;
    if (!yes) return;
    for (const d of open()) d.close();
    return mine.go();
  }
  if (!writing()) return go();
  const box = h("div", { id: "incoming", role: "status" }, h("p", {}, what),
    h("div", { class: "buttons" }, button("看一看", () => { box.remove(); go(); }), button("不看", () => box.remove(), { class: "quiet" })));
  document.body.append(box);
}

/** 外面交来一个文件，只到“看一看”那一页。 */
export const take = (got) => offer(["收到了文件 ", u(got.name)], () => look(got));

/** 把文件拖进窗口。没登录时也要拦住，不然浏览器会离开这一页去打开它。 */
export function dropping(ready) {
  const files = (e) => e.dataTransfer?.types.includes("Files") && !e.target.closest?.("input[type=file]");
  document.addEventListener("dragover", (e) => {
    if (!files(e)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = ready() ? "copy" : "none";
  });
  document.addEventListener("drop", (e) => {
    if (!files(e)) return;
    e.preventDefault();
    if (!ready()) return;
    const [file, more] = e.dataTransfer.files;
    if (more) return toast("一次只能看一个文件");
    if (file) take({ name: file.name, file });
  });
}

const other = () => h("div", { class: "importing", needs: "import_app" }, h("p", {}, "也可以自己选一个应用文件："), choosing(take));

/** 收到的应用文件：装之前看里面有什么。 */
export async function received(root) {
  const title = "收到的应用";
  const got = held;
  if (!got) {
    fill(root, h("h1", {}, title), empty("现在没有要看的文件", h("p", {}, "刷新过页面的话，要重新打开那个文件。")), other());
    return { title };
  }
  let info;
  try {
    const no = got.error ?? (got.file.size > MAX_FILE && "文件太大，不是应用文件");
    if (no) throw Object.assign(new Error(no), { code: "invalid" });
    info = await inspectApp(got.file);
  } catch (e) {
    if (e.code !== "invalid") throw e;
    fill(root, h("h1", {}, title), h("div", { class: "risk" }, h("strong", {}, "打不开这个文件"), h("p", {}, exact(got.name)), h("p", {}, u(message(e)))), other());
    return { title };
  }
  const { data, installed } = info;
  const install = () => thenGo(async () => {
    const r = await importApp(got.file);
    if (held === got) held = undefined;
    return r.installed.review.app;
  }, (app) => link("app", app), replace);
  fill(root, h("header", { class: "app-head" },
    h("div", { class: "app-top" }, tile(info, "big"), h("div", {}, h("h1", {}, u(info.name, "name")),
      h("p", { class: "meta" }, h("span", {}, "应用 ID：", u(info.app, "id"), "，文件：", u(got.name))))),
    info.description && h("p", {}, u(info.description))),
  h("div", { class: "risk" }, h("strong", {}, info.kind === "share" ? "别人分享的，wishledger 没有检查过它" : "这是应用的备份，wishledger 没有检查过它"),
    h("p", {}, "名称和说明都是文件自己写的，也看不出是谁写的、有没有人改过。",
      info.kind === "share" ? "不认识发给你的人，就不要装。" : "不是你自己导出的，就当成陌生的应用看。"),
    h("p", {}, "文件里写着 ", time(info.exported_at), " 导出。")),
  h("section", { "aria-labelledby": "wants" }, h("h2", { id: "wants" }, "它申请的权限"),
    info.permissions.length > 0 ? ul(info.permissions.map((p) => u(p)), "plain dots") : h("p", {}, "没有申请任何权限。"),
    info.triggers.length > 0 && [h("h3", {}, "什么时候运行"), ul(info.triggers.map((t) => u(t)), "plain dots")]),
  (info.settings.length > 0 || data.items > 0) && h("section", { "aria-labelledby": "brings" }, h("h2", { id: "brings" }, "带来了什么"),
    ul([info.settings.length > 0 && ["填好的设置：", u(info.settings.join("、"))],
      data.items > 0 && `${amount(data)}，启用时才放回`].filter(Boolean), "plain dots")),
  whole(() => got.file.text()),
  installed != null
    ? h("div", { class: "risk" }, h("strong", {}, ["已经装着同一个 ID 的应用“", u(installed), "”"]),
      h("p", {}, "两个不能一起装，wishledger 也不会替你换掉它。要换成文件里的这个：先到", h("a", { href: link("app", info.app) }, "它的页面"),
        "导出备份、卸载它，再重新打开这个文件。卸载会删掉它现在的设置和数据。"))
    : [h("p", { class: "hint" }, "点“检查并安装”后还不会运行：先检查代码，再让你看权限和它打算做什么，你同意了才启用。"),
      h("div", { class: "buttons" }, armed(action("检查并安装", install, { class: "primary" }, "正在检查代码、跑例子，要几秒…")),
        button("不装了", () => { held = undefined; location.hash = "#/apps"; }))]);
  return { title };
}
