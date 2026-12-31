// 邮箱：加过的几个、加一个、改一个，和里面有哪些文件夹。哪个应用读哪个文件夹，在它的设置里选（inputs.js）。
// 授权码只在保存时发出去，之后清空。

import { ApiError, run } from "/api.js";
import { action, button, confirm, empty, field, fill, h, handIn, message, named, raise, refill, thenGo, toast, turns, u } from "/dom.js";
import { may, onlyThere } from "/guest.js";
import { icon } from "/icons.js";
import { replace } from "/moves.js";
import { storing } from "/secret.js";

const PORT = 993;
const page = (path) => `#/mail${path ? `/${encodeURIComponent(path)}` : ""}`;
const invalid = (text) => new ApiError("invalid", text);
const back = () => h("a", { class: "back", href: page() }, "邮箱");

export function show(root, { id }) {
  if (id === "add") return adding(root);
  if (id) return live(root, id, (data, redraw) => one(data, id, redraw));
  return live(root, "邮箱", all);
}

/** 照最新的数据画的一页；正在填、等结果时不动。 */
async function live(root, title, content) {
  let seen;
  const begin = turns();
  async function draw(force) {
    const turn = begin(force === true);
    const [mail, apps] = await Promise.all([run("mail_accounts"), run("apps")]);
    await turn.free();
    if (turn.late()) return;
    const data = { ...mail, name: (id) => apps.find((a) => a.app === id)?.name };
    const now = JSON.stringify([mail, apps.map((a) => [a.app, a.name])]);
    if (!turn.must() && (now === seen || root.querySelector("button:disabled, form[data-changed]"))) return;
    turn.drawn();
    seen = now;
    refill(root, content(data, () => draw(true)));
  }
  await draw(true);
  return { title, changed: () => draw() };
}

// ---------- 加过的 ----------

function all({ accounts, name }) {
  const row = (a) => h("li", {}, h("a", { class: "row", href: page(a.address) },
    h("span", { class: "row-main" }, h("strong", {}, u(a.address)),
      h("p", {}, a.used_by.length > 0 ? ["用在：", a.used_by.map((id, i) => [i > 0 && "、", u(name(id) ?? id)])] : "还没有应用用它")),
    a.problem && h("span", { class: "row-value warn" }, "收不了"), icon("next")));
  return [h("h1", {}, "邮箱"),
    accounts.length === 0
      ? empty("还没有加过邮箱", h("p", {}, "加了以后，可以让应用读里面的邮件，比如收到电子发票就把金额记下来。"),
        h("a", { class: "button primary", href: page("add"), needs: "set_mail_account" }, "添加邮箱"))
      : h("section", { "aria-labelledby": "mails" },
        h("div", { class: "heading" }, h("h2", { id: "mails" }, "加过的"), h("a", { href: page("add"), "aria-label": "添加邮箱", needs: "set_mail_account" }, "添加")),
        h("ul", { class: "rows" }, accounts.map(row))),
    h("p", { class: "hint" }, "应用只读得到你给它选的那个文件夹，而且只能读：不发信，不删信，也不改成已读。"),
    h("p", { class: "hint" }, "像验证码、重置密码的邮件，默认不给应用看；是按字眼认的，认不全。")];
}

function one({ accounts, servers, name }, address, redraw) {
  const a = accounts.find((x) => x.address === address);
  if (!a) return [back(), empty("没有这个邮箱", h("p", {}, "可能已经删了。"), h("a", { class: "button", href: page() }, "看加过的邮箱"))];
  const test = (text) => action(text, async () => {
    await run("try_mail_account", { address });
    toast("能登录，收件箱也打得开");
    await redraw();
  }, { needs: "try_mail_account" }, "正在登录…");
  const by = a.used_by.map((id) => h("li", {}, h("a", { class: "row", href: `#/app/${encodeURIComponent(id)}` },
    h("span", { class: "row-main" }, named(name(id), id)), icon("next"))));
  const remove = async () => {
    const yes = await confirm({
      title: `删除邮箱“${address}”？`,
      body: [a.used_by.length > 0 && h("div", { class: "risk" }, h("strong", {}, "正在用"),
        h("p", {}, a.used_by.map((id, i) => [i > 0 && "、", named(name(id), id)])),
        h("p", {}, "删除后它们读不了邮件，也不会因新邮件运行，直到你在它们的设置里换一个。")),
      h("p", {}, "它的授权码会从这台设备删掉，邮箱里的邮件不受影响。"),
      h("p", {}, "授权码在邮箱那边仍然有效；怀疑泄露了的话，要去那里作废。")],
      ok: "删除", danger: true,
    });
    if (yes) await thenGo(() => run("remove_mail_account", { address }), () => page(), replace);
  };
  return [back(), h("h1", {}, u(address)),
    h("p", { class: "lead" }, at(servers, address) && [at(servers, address).name, "，"], "服务器 ", u(a.port === PORT ? a.host : `${a.host}:${a.port}`)),
    a.problem ? h("div", { class: "risk" }, h("strong", {}, "现在收不了邮件"), h("p", {}, u(a.problem)), test("再试一次"))
      : h("div", { class: "buttons" }, test("试一下能不能收信")),
    h("section", { "aria-labelledby": "users" }, h("h2", { id: "users" }, "用它的应用"),
      by.length > 0 ? h("ul", { class: "rows" }, by) : h("p", { class: "hint" }, "还没有。要读邮件的应用，在它的设置里选这个邮箱和一个文件夹。")),
    may("set_mail_account") ? h("section", { "aria-labelledby": "change" }, h("h2", { id: "change" }, "换授权码"),
      h("div", { "data-keep": `mail ${address}` }, changing(a, redraw))) : h("p", { class: "hint" }, `${onlyThere("换授权码、删除")}。`),
    h("div", { class: "folds", needs: "remove_mail_account" }, action("删除这个邮箱", remove, { class: "danger-outline" }))];
}

// ---------- 填一个 ----------

/** 地址是哪一家的，和它的服务器；不认得就没有。 */
function at(servers, address) {
  const domain = address.trim().toLowerCase().split("@")[1];
  for (const s of servers) {
    const found = s.domains.find(([d]) => d === domain);
    if (found) return { ...s, host: found[1] };
  }
  return undefined;
}

const input = (name, props) => h("input", { name, autocomplete: "off", spellcheck: "false", autocapitalize: "off", ...props });
const codeInput = (placeholder) => input("code", { type: "password", autocomplete: "new-password", placeholder });
const KEPT = "存进这台设备的密钥库，应用看不到，保存后也不再显示。只会发给";
const form = (...inside) => h("form", { class: "more", novalidate: true, needs: "set_mail_account", onsubmit: (e) => e.preventDefault(), oninput: (e) => e.currentTarget.setAttribute("data-changed", "") }, inside);
const portOf = (text) => {
  const n = Number(text);
  if (!Number.isInteger(n) || n < 1 || n > 65535) throw invalid("端口要填数字，一般是 993");
  return n;
};
/** 真的登录一次，成了才存。 */
const save = ({ address, host, port = PORT, user }, code, done) => storing("set_mail_account",
  { account: { address, host, port: portOf(port), user: user || null }, code: code.value.trim() || null }, done);

/** 换授权码，也能换服务器。 */
function changing(a, redraw) {
  const code = codeInput("粘贴新的授权码");
  const to = h("span", {}, u(a.host));
  const host = input("host", { value: a.host, oninput: () => fill(to, u(host.value.trim() || a.host)) });
  const port = input("port", { value: a.port, inputmode: "numeric" });
  const user = input("user", { value: a.user === a.address ? "" : a.user, placeholder: a.address });
  const all = form(
    field("授权码（不是登录密码）", code, [KEPT, " ", to, "。"]),
    h("details", {}, h("summary", {}, "服务器和登录名"), h("div", { class: "more" },
      field("IMAP 服务器", host, "换了服务器或端口，要连授权码一起重新填。"), field("端口", port), field("登录名", user, "和邮箱地址不一样时才填。"))),
    h("div", { class: "buttons" }, action("登录并保存", async () => {
      const clear = handIn(code);
      await save({ address: a.address, host: host.value.trim(), port: port.value, user: user.value.trim() }, code, "登录成功，存好了");
      if (!clear()) all.removeAttribute("data-changed");
      await redraw();
    }, { class: "primary", type: "submit" }, "正在登录…")));
  return all;
}

/** 加一个：填了地址，认得的直接说怎么拿授权码；不认得的问是哪一家。`also` 放在按钮旁边。 */
function newForm(servers, done, also) {
  const companies = servers.filter((s) => s.host);
  const address = input("address", { type: "email", placeholder: "例如 me@qq.com", oninput: () => draw(), onchange: () => draw(true) });
  const which = h("select", { name: "which", onchange: () => draw() }, h("option", { value: "" }, "请选择"),
    companies.map((s, i) => h("option", { value: i }, s.name)), h("option", { value: "own" }, "别的，自己填服务器"));
  const host = input("host", { placeholder: "imap.example.com", inputmode: "url", oninput: () => draw() });
  const port = input("port", { value: PORT, inputmode: "numeric" });
  const user = input("user", { placeholder: "不填就用邮箱地址" });
  const code = codeInput("粘贴到这里");
  const [about, to] = [h("p", { class: "hint", role: "status" }), h("span", {})];
  const asking = field("是哪一家的邮箱", which);
  const own = h("div", { class: "more" }, field("IMAP 服务器", host),
    h("details", {}, h("summary", {}, "端口和登录名"),
      h("div", { class: "more" }, field("端口", port), field("登录名", user, "和邮箱地址不一样时才填。"))));
  /** 问过是哪一家了：接着改地址时不藏起来，免得一闪一闪。 */
  let asked = false;
  const server = () => at(servers, address.value) ?? (which.value === "own" ? { host: host.value.trim() } : companies[which.value]);
  function draw(left) {
    const known = at(servers, address.value);
    // 还没填完的（me@qq.c）不急着问
    asked = !known && (asked || !!left && /@.+\../.test(address.value));
    asking.hidden = !asked;
    own.hidden = !asked || which.value !== "own";
    const s = server();
    about.className = s?.blocked ? "risk" : "hint";
    fill(about, s?.blocked ?? (s?.help && [h("strong", {}, s.name), "：", s.help]));
    about.hidden = !about.firstChild;
    fill(to, s?.host ? u(s.host) : "这个邮箱的服务器");
    asks.hidden = go.hidden = !!s?.blocked;
  }
  const add = async () => {
    const s = server();
    if (!address.value.trim()) throw invalid("还没有填邮箱地址");
    if (!s?.host) {
      draw(true);
      throw invalid(asked ? "还没有选是哪一家的，或没有填服务器" : "邮箱地址没有填完整");
    }
    if (!code.value.trim()) throw invalid("还没有填授权码");
    const clear = handIn(code);
    const typed = own.hidden ? {} : { port: port.value, user: user.value.trim() };
    const made = await save({ address: address.value.trim(), host: s.host, ...typed }, code, "加好了，能收信");
    clear();
    await done(made);
  };
  const asks = field("授权码（不是登录密码）", code, [KEPT, " ", to, "。"]);
  const go = h("div", { class: "buttons" }, also, action("登录并保存", add, { class: "primary", type: "submit" }, "正在登录…"));
  const all = form(field("邮箱地址", address), asking, about, own, asks, go);
  draw();
  return all;
}

async function adding(root) {
  if (!may("set_mail_account")) {
    fill(root, back(), empty(onlyThere("添加邮箱")));
    return { title: "添加邮箱" };
  }
  const { servers } = await run("mail_accounts");
  const gone = () => thenGo(async () => {}, () => page(), replace);
  fill(root, back(), h("h1", {}, "添加邮箱"),
    newForm(servers, gone),
    h("p", { class: "hint" }, "加好以后，哪个应用能读哪个文件夹，由你在它的设置里选。只能读：不发信，不删信，也不改成已读。"));
  return { title: "添加邮箱" };
}

/** 填应用的设置时当场加一个：返回加好的；没有加就是 null。 */
export function addMail(servers) {
  return new Promise((resolve) => {
    let made = null;
    const d = h("dialog", { "aria-labelledby": "add-mail" }, h("h2", { id: "add-mail" }, "添加邮箱"),
      newForm(servers, (info) => {
        made = info;
        d.close();
      }, button("取消", () => d.close())));
    raise(d, () => resolve(made));
  });
}

/** 选邮箱里的一个文件夹；没有选就是 null。 */
export function chooseMailFolder(address) {
  return new Promise((resolve) => {
    let picked = null;
    const rows = h("ul", { class: "folders" }, h("li", { class: "hint", role: "status" }, "正在读取…"));
    const d = h("dialog", { "aria-labelledby": "mail-folder" }, h("h2", { id: "mail-folder" }, "应用能读哪个文件夹"),
      h("p", { class: "folder-here" }, u(address)), rows,
      h("div", { class: "buttons" }, button("取消", () => d.close())));
    const row = (name) => h("li", {}, button(folderName(name), () => {
      picked = name;
      d.close();
    }, { class: "link" }));
    raise(d, () => resolve(picked));
    run("mail_folders", { address }).then((names) => fill(rows, names.map(row)),
      (e) => fill(rows, h("li", { class: "error-text" }, message(e))));
  });
}

const folderName = (name) => (name === "INBOX" ? "收件箱" : u(name));

/** 设置里存的“地址/文件夹”分成两半；和核心的 `Place` 一样，地址里没有 `/`。 */
export const parts = (value) => {
  const i = value.indexOf("/");
  return i < 0 ? ["", ""] : [value.slice(0, i), value.slice(i + 1)];
};
