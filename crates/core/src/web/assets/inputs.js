// 填一项设置的输入框：应用的设置里、要权限的卡上共用。

import { run } from "/api.js";
import { button, chooseFolder, fill, h, handIn, message, u } from "/dom.js";
import { addMail, chooseMailFolder, parts } from "/mail.js";
import { storing } from "/secret.js";

/**
 * `node` 放进页面；`value()` 是要存的（粘贴的密钥这时存进密钥库），`dirty()` 改过没有，
 * `stored(v)` 告诉它存好了。密钥另有 `given()`：选的哪一条，或刚粘贴的值，什么都不存。
 */
export function settingInput(s, changed) {
  if (s.spec.type === "secret") return secretInput(s, changed);
  if (s.spec.type === "port") return portInput(s, changed);
  if (s.spec.type === "mailbox") return mailboxInput(s, changed);
  if (s.spec.type === "switch") {
    const box = h("input", { type: "checkbox", name: s.key, checked: s.value === "on", onchange: changed });
    return { node: box, value: () => (box.checked ? "on" : ""), dirty: () => box.checked !== (s.value === "on"), stored: (v) => { s.value = v; } };
  }
  // 重新选过的，即使是同一个名字也要交：那里可能换了位置。没动过就不交，免得外接盘不在时别的设置也存不了
  let touched = false;
  const props = {
    value: s.value ?? "", name: s.key, autocomplete: "off", spellcheck: "false",
    "aria-required": s.spec.required ? "true" : undefined,
    inputmode: s.spec.type === "url" ? "url" : undefined,
    placeholder: { url: "https://…", folder: "~/…" }[s.spec.type],
    oninput: () => {
      touched = true;
      changed();
    },
  };
  const input = h("input", props);
  // 名称末尾可以有空格，不能去掉
  if (s.spec.type !== "folder") return { node: input, value: () => input.value, dirty: () => input.value !== (s.value ?? ""), stored: (v) => { s.value = v; } };
  const pick = button("选择…", async () => {
    const chosen = await chooseFolder(`选择：${s.spec.title}`, input.value.trimStart(), (folder) => run("folders", { folder }));
    if (chosen === null) return;
    input.value = chosen;
    touched = true;
    changed();
  }, { "aria-label": `选择${s.spec.title}`, needs: "folders" });
  return { node: h("div", { class: "folder" }, input, pick), value: () => input.value.trimStart(), touched: () => touched, dirty: () => touched,
    stored: (v) => {
      s.value = v;
      touched = input.value.trimStart() !== v;
    } };
}

/** 别的设备给这台用的端口，从现在有的里选一个。名字由核心存的时候写上。 */
function portInput(s, changed) {
  const bare = (v) => (v ?? "").split("#")[0];
  const pick = h("select", { "aria-label": s.spec.title, onchange: () => changed() });
  const note = h("p", { class: "hint", role: "status" }, "正在问你的设备…");
  const put = (groups) => {
    const now = pick.value || bare(s.value);
    const known = groups.some(([, all]) => all.some(([v]) => v === now));
    fill(pick, h("option", { value: "" }, "还没有选"),
      now && !known && h("option", { value: now }, `${s.value?.split("#")[1] ?? "以前选的"}（现在看不到）`),
      groups.map(([name, all]) => h("optgroup", { label: name }, all.map(([v, text]) => h("option", { value: v }, text)))));
    pick.value = now;
  };
  put([]);
  run("ports").then(({ devices }) => {
    const all = devices.filter((d) => d.ports.length > 0);
    put(all.map((d) => [d.name, d.ports.map((p) => [`${d.device}/${p.id}`, `${p.name}（端口 ${p.port}）`])]));
    fill(note, all.length === 0 && ["还没有能选的。在要连的那台电脑上，打开“我的设备 → 端口转发”加一条，勾上这台设备。"]);
  }, (e) => fill(note, message(e)));
  return { node: h("div", {}, pick, note), value: () => pick.value, dirty: () => pick.value !== bare(s.value), stored: (v) => { s.value = v; } };
}

/** 哪个邮箱的哪个文件夹，存成“地址/文件夹”。`s.mail`：加过哪些邮箱，和各家的服务器。 */
function mailboxInput(s, changed) {
  const { accounts, servers } = s.mail;
  const node = h("div", { class: "secret" });
  let [address, folder] = parts(s.value ?? "");
  // 只加过一个的，不用再选
  if (!address && accounts.length === 1) [address, folder] = [accounts[0].address, "INBOX"];
  const set = (a, f) => {
    [address, folder] = [a, f];
    draw();
    changed();
  };
  const add = async () => {
    const made = await addMail(servers);
    if (!made) return draw();
    const old = accounts.findIndex((a) => a.address === made.address);
    accounts.splice(old < 0 ? accounts.length : old, old < 0 ? 0 : 1, made);
    set(made.address, "INBOX");
  };
  function draw() {
    const lost = address && !accounts.some((a) => a.address === address);
    if (accounts.length === 0 && !lost) {
      return fill(node, h("div", { class: "folder" }, h("select", { disabled: true, "aria-label": s.spec.title }, h("option", {}, "还没有加过邮箱")),
        button("添加邮箱…", add)));
    }
    const pick = h("select", { name: s.key, "aria-label": s.spec.title, onchange: () => (pick.value === "new" ? add() : set(pick.value, "INBOX")) },
      !address && h("option", { value: "" }, "请选择"),
      lost && h("option", { value: address }, `${address}（已经删了，请换一个）`),
      accounts.map((a) => h("option", { value: a.address }, a.problem ? `${a.address}（现在收不了）` : a.address)),
      h("option", { value: "new" }, "再加一个邮箱…"));
    pick.value = address;
    return fill(node, pick, address && !lost && h("div", { class: "folder" }, h("span", {}, "文件夹：", folder === "INBOX" ? "收件箱" : u(folder)),
      button("换文件夹…", async () => {
        const chosen = await chooseMailFolder(address);
        if (chosen !== null) set(address, chosen);
      })));
  }
  draw();
  const value = () => (address ? `${address}/${folder}` : "");
  return { node, value, dirty: () => value() !== (s.value ?? ""), stored: (v) => { s.value = v; } };
}

/** 这一项的说明；密钥的写明只发给谁。 */
export const label = (s) => [s.spec.description && u(s.spec.description),
  s.spec.type === "mailbox" && " 它只读得到这个文件夹里的邮件，而且只能读：不发信，不删信，也不改成已读。",
  s.spec.type === "secret" && (whole(s) ? [" 粘贴完整的网址。它本身就是密钥：只会往 ", u(s.spec.send_to), " 提交，应用和记录里都看不到。",
    Object.keys(whole(s)).length > 0 && ["发送时另加 ", u(Object.entries(whole(s)).map(([k, v]) => `${k}=${v}`).join("、")), "。"]]
    : [" 只会发给 ", u(s.spec.send_to), "；应用看不到密钥本身。"])];

/** 密钥库里这一项能用的。 */
export const usable = (s, secrets) => secrets.filter((x) => x.send_to === s.spec.send_to && !!x.address === !!whole(s));

/** 整个网址都是密钥的，发送时另加的固定参数；不是这种就没有。 */
const whole = (s) => s.spec.send_as?.url;

/** 密钥：选密钥库里已有的，或粘贴新的（保存时才存进去）。只传名字，不传值给应用。 */
function secretInput(s, changed) {
  const paste = h("input", {
    type: "password", autocomplete: "off", spellcheck: "false", placeholder: whole(s) ? `粘贴 https://${s.spec.send_to}/… 的完整网址` : "粘贴到这里",
    "aria-label": `粘贴${s.spec.title}`, oninput: changed,
  });
  let have = s.value ?? "";
  const save = async () => {
    if (!paste.value.trim()) return have;
    const clear = handIn(paste);
    const made = await storing("set_secret", { title: s.spec.title, send_to: s.spec.send_to, value: paste.value.trim(), address: !!whole(s) });
    // 后面的步骤失败再点一次时，不要又存一条
    clear();
    have = made.id;
    return have;
  };
  const pasted = () => (paste.value.trim() ? { fresh: paste.value.trim() } : null);
  // 选的那条不见了也要列出来，不然看不出填过
  const lost = have && !s.choices.some((c) => c.id === have);
  if (s.choices.length === 0 && !lost) return { node: paste, value: save, given: () => pasted() ?? { id: have }, dirty: () => paste.value !== "", stored: (v) => { s.value = v; } };
  const pick = h("select", {
    "aria-label": s.spec.title,
    onchange: () => {
      changed();
      paste.hidden = pick.value !== "new";
    },
  },
    h("option", { value: "" }, "不用密钥"),
    lost && h("option", { value: have }, `${have}（用不了，请换一条）`),
    s.choices.map((c) => h("option", { value: c.id }, c.title === c.id ? c.id : `${c.title}（${c.id}）`)),
    h("option", { value: "new" }, "粘贴新的…"));
  pick.value = have || (s.spec.required ? "new" : "");
  paste.hidden = pick.value !== "new";
  let first = pick.value;
  const stored = (v) => {
    s.value = v;
    // 存的途中又改选了别的，仍算没存
    first = pick.value === "new" ? "new" : v;
  };
  return { stored, dirty: () => pick.value !== first || paste.value !== "", node: h("div", { class: "secret" }, pick, paste), value: async () => (pick.value === "new" ? save() : pick.value),
    given: () => (pick.value === "new" ? pasted() ?? { id: "" } : { id: pick.value }) };
}
