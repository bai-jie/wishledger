// 把核心给的代号换成给人看的说法，以及时间的写法。

import { capabilities } from "/capabilities.js";
import { exact, h, named, u } from "/dom.js";

export { capabilities };

const pad = (n) => String(n).padStart(2, "0");

/** 昨天、今天、明天直接这样写，其他写日期；完整时间放在提示里。 */
export function time(ms) {
  const d = new Date(ms);
  const now = new Date();
  const clock = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const day = `${d.getMonth() + 1}月${d.getDate()}日`;
  const near = (days) => d.toDateString() === new Date(now.getFullYear(), now.getMonth(), now.getDate() + days).toDateString();
  const word = near(0) ? "今天" : near(-1) ? "昨天" : near(1) ? "明天" : "";
  const year = d.getFullYear() === now.getFullYear() ? "" : `${d.getFullYear()}年`;
  return h("time", { datetime: d.toISOString(), title: d.toLocaleString("zh-CN") },
    word ? `${word} ${clock}` : `${year}${day} ${clock}`);
}

/** 花费，带单位；便宜的模型一次常常不到 0.001 美元，不要显示成 0。 */
export const money = (c, mark = "估算") => [
  // 只知道一部分：实际不止这些
  c.partial ? `至少 ${Number(c.amount.toPrecision(2))} ` : c.amount > 0 && c.amount < 0.001 ? "不到 0.001 " : `约 ${Number(c.amount.toFixed(3))} `,
  u(c.unit), c.estimated && `（${mark}）`];
/** 用来比较的花费：留两位有效数字，便宜的模型也比得出差别。 */
export const exactMoney = (c) => {
  const digits = c.amount > 0 ? Math.min(Math.max(1 - Math.floor(Math.log10(c.amount)), 0), 12) : 0;
  return [c.partial ? "至少 " : c.amount > 0 && "约 ", c.amount.toFixed(digits), " ", u(c.unit), c.estimated && "（估算）"];
};
/** 几次的总数，每种单位一项：不同单位不能相加。 */
export const total = (costs) => costs.map((c, i) => [i > 0 && "、", money(c, "含估算")]);

export const capability = (c) => capabilities[c] ?? c;

const encodings = {
  "utf-8": "UTF-8", "utf-16le": "UTF-16LE", "utf-16be": "UTF-16BE", "gbk": "GBK", "big5": "Big5", "shift_jis": "Shift_JIS",
  "euc-jp": "EUC-JP", "euc-kr": "EUC-KR", "windows-1251": "Windows-1251", "windows-1252": "Windows-1252",
};
export const encoding = (e) => encodings[e] ?? u(e);

export const flags = {
  failed: ["失败", "bad"],
  denied: ["被拒绝", "bad"],
  request_failed: ["有操作失败", "bad"],
  unknown: ["结果未知", "bad"],
  paused: ["已暂停", "bad"],
  first_seen: ["首次", "new"],
};

export const appStatus = {
  enabled: ["启用中", "on"],
  disabled: ["已停用", "off"],
  paused: ["已被系统暂停", "bad"],
  not_enabled_yet: ["还没启用", "off"],
};

export const nextStep = {
  fill_settings: "填设置",
  choose_provider: "选由谁来做",
  confirm_permissions: "看权限",
  preview: "预演",
  add_model: "添加模型",
  agree_and_enable: "看一眼并启用",
  confirm_plan: "看计划",
};

export const operationStatus = {
  succeeded: ["完成", "on"],
  previewed: ["只预演", "off"],
  denied: ["被拒绝", "bad"],
  failed: ["失败", "bad"],
  not_executed: ["没有执行", "off"],
  unknown: ["结果未知", "bad"],
  in_progress: ["进行中", "new"],
};

/** 一条权限的三档。 */
export const choices = { allow: ["允许", "on"], ask: ["每次问我", "warn"], deny: ["不允许", "bad"] };

/** 往哪个网站：资源里的一条。整个网址都是密钥的写成“密钥的名字@网站?参数#编号”，只取网站，和核心的 `site_in` 一样。 */
export const siteIn = (scope) => scope.split("@").at(scope.includes("@") ? 1 : 0).split(/[?#]/)[0];
export const sendsTo = (p) => p.resources.find((r) => r.kind === "domain" || r.kind === "address");

/** 没有选过时是哪一档；和核心的 `Choice::unset` 一样。 */
export const unset = (permission) => (permission === "net.send" ? "ask" : "allow");

/** 清单 `permissions` 里的名字；和能力不完全一样。 */
export const permissionTitle = (key) => ({ secret: "用密钥", state: "保存自己的数据", port: "连到别的设备的端口" })[key] ?? capability(key);

/** 请求的参数，常见的换成好懂的名字。 */
const argument = {
  from: "原来的位置", to: "放到", dir: "文件夹", path: "文件", url: "网址", title: "标题", body: "内容",
  first_line: "从第几行开始", lines: "最多几行", content: "完整的新内容", secret: "带上密钥", type: "事件类型", payload: "事件内容", key: "名字", value: "值",
  use: "用途", instructions: "要求", schema: "回答的格式", messages: "对话",
};

/** 设置里存的“地址/文件夹”写成“me@qq.com 的收件箱”，和核心的 `Place::shown` 一样。 */
export const mailbox = (value) => value.replace(/^([^/]*)\/([^]*)$/, (_, address, folder) => `${address} 的${folder === "INBOX" ? "收件箱" : `“${folder}”`}`);

/** 读邮件的参数：有几个名字和别处一样，意思不同。 */
const ofMail = {
  mailbox: "邮箱", id: "哪一封（编号）", number: "第几个附件", from: "只看发件人里有", subject: "只看主题里有", unread: "只看没读过的",
  after: "只看比这一封新的", before: "从这一封往前看", since_ms: "从什么时候起", until_ms: "到什么时候为止", limit: "最多几封",
};
export const argumentName = (capability, name) => (capability.startsWith("mail.") ? ofMail : argument)[name];
/** 原样写着看不懂的值换个写法；别的没有。 */
export function argumentValue(capability, name, v) {
  if (!capability.startsWith("mail.")) return undefined;
  if (name === "mailbox" && typeof v === "string") return exact(mailbox(v));
  if (name.endsWith("_ms") && Math.abs(v) < 8.64e15) return time(v);
  return typeof v === "boolean" ? (v ? "是" : "否") : undefined;
}

export const answers = { allow: "允许", deny: "拒绝", unsure: "拿不准", no_answer: "没有答复" };

export const tag = ([text, kind]) => h("span", { class: `tag ${kind}` }, text);
/** 应用名由应用自己起，可以叫“系统设置”；当标题时前面由系统标明这是个应用。 */
export const appTitle = (name, id) => [tag(["应用", "plain"]), " ", named(name, id)];
/** 去掉大小写、全角、空格、标点，和看着一样的字母、数字，只比看得出的差别。 */
const looksLike = (name) => name.normalize("NFKC").toLowerCase().replace(/[\s\p{P}\p{S}\p{C}\p{M}]/gu, "").replace(/[1i|]/g, "l").replace(/0/g, "o");
/** 平常的名称里用得到的字；别的文字可能长得和它们一样。 */
const PLAIN = /^[\p{sc=Han}\p{sc=Hira}\p{sc=Kana}\p{sc=Hang}\p{Emoji}\x20-\x7e，。、！？：；（）“”‘’《》「」·—…～ー\u{fe0f}]*$/u;

/** 名称会不会让人认错是哪个应用：像系统、像别的应用，或夹着少见的文字。返回原因，不会就是空的。 */
export function mistakable(name, id, apps) {
  const seen = looksLike(name);
  const twin = [...apps.values()].find((a) => a.app !== id && looksLike(a.name) === seen);
  if (twin) return ["还有一个应用的名称和它几乎一样：", named(twin.name, twin.app)];
  if (/系统|批准|wlshledger|agent/.test(seen)) return "名称是应用自己起的，它不是系统";
  return seen === "" || !PLAIN.test(name) ? "名称里有容易认错的字" : null;
}
/** 批准时说到一个应用：名称是它自己起的，加引号；会认错的再写上编号。 */
export const called = (id, apps) => {
  const name = apps.get(id)?.name;
  return ["“", u(name ?? id, "name"), "”", name && mistakable(name, id, apps) && [" ", u(id, "id"), " "]];
};

/** 请求想做什么：系统按能力写的，不用应用的话。 */
const wants = {
  "fs.list": "看一个文件夹里有哪些文件", "fs.move": "移动一个文件", "fs.copy": "复制一个文件", "fs.trash": "把一个文件移到回收站", "fs.checksum": "算一个文件的校验和", "sys.info": "看这台机器的状态", "fs.read": "读一个文件", "fs.read_raw": "读一个文件的原样内容", "fs.read_image": "看一张图片",
  "fs.create": "写一个新文件", "fs.append": "在一个文件末尾加内容", "fs.replace": "把一个文件整个换成新的内容",
  "fs.write": "写一个文件", "fs.edit": "改一个文件", "time.now": "看时间", "random.bytes": "取随机数",
  "mail.list": "看一个邮箱里有哪些邮件", "mail.read": "读一封邮件", "mail.attachment": "取一封邮件的附件",
  "notify": "给你发一条通知", "remind.set": "定一个提醒，到时给你发通知", "remind.cancel": "取消它定的提醒", "event.emit": "发出一个事件", "net.get": "读取一个网页", "llm.ask": "问模型",
  "state.get": "读它自己保存的数据", "state.list": "列出它自己保存的数据", "state.set": "改它自己保存的数据",
};
export const want = (p) => {
  if (p.command) return p.command.lines.length === 1 ? "在你的电脑上执行这条命令" : `在你的电脑上执行这 ${p.command.lines.length} 行命令`;
  if (p.capability === "net.get" && p.resources.some((r) => r.kind === "secret")) return "带上你的密钥读取一个网页";
  if (p.capability === "net.send") {
    const to = sendsTo(p);
    return [to?.kind === "domain" && p.resources.some((r) => r.kind === "secret") && "带上你的密钥", "往 ", u(to ? siteIn(to.value) : "?"), " 提交内容"];
  }
  return wants[p.capability] ?? capability(p.capability);
};

/** 应用说填得不对时，它可能已经做了一部分。`e` 是时间线的一行。 */
export const notDone = (e) => (e.did ? "没有做完" : "没有做");
export const status = ([text, kind]) => h("span", { class: `status ${kind}` }, text);

/** 核心给的权限写成“代号（说明）：范围”，代号放到后面。 */
const LINE = /^(新增 |去掉 )?([a-z0-9._-]+(?:@\d+)?)（([^（）]*(?:（[^（）]*）[^（）]*)*)）(?:：(.*))?$/su;
/** 同一行拆成做什么和在哪里，分两处显示时用。 */
export function permissionParts(line) {
  const m = LINE.exec(line);
  return m ? { what: m[3], scope: m[4] } : { what: line };
}
export function permission(line) {
  const m = LINE.exec(line);
  if (!m) {
    const [, change, rest] = /^(新增 |去掉 )?(.*)$/su.exec(line);
    return [change && h("strong", {}, change), u(rest)];
  }
  const [, change, id, what, scope] = m;
  return [
    change && h("strong", {}, change), what, scope && ["：", exact(scope)], " ", u(id, "id"),
  ];
}

/** 走到第几步：几条横线，和一句写明这是什么、后面还有什么的话。`names` 按次序。 */
export const stepLine = (names, at) => names.length > 1 && h("div", { class: "step-line" },
  h("div", { class: "bars", "aria-hidden": "true" }, names.map((_, i) => h("i", { class: i < at ? "done" : i === at ? "now" : undefined }))),
  h("p", { class: "hint" }, `第 ${at + 1} 步，共 ${names.length} 步：`, h("strong", {}, names[at]), "。",
    at + 1 < names.length ? `接下来是${names.slice(at + 1).join("、")}。` : "这是最后一步。"));

/** 一行说完一次运行：应用自己说了什么就引它的话（加引号，不当成事实），没说就写记录里的事实。 */
/** 撤销不了全部时：能撤什么，什么收不回。都能撤、都不能撤的不用说。 */
export const undoLimits = (e) => {
  const lost = e.lasting?.length > 0 && `${e.lasting.join("、")}收不回`;
  return !lost ? "" : e.undoable > 0 ? `只能撤销${e.undo_kinds.join("、")}，${lost}` : e.undone > 0 ? lost : "";
};

export const saidOrDid = (e, max = 120) => (e.app_says && !e.error && !e.input_error
  ? ["“", u(e.app_says.split("\n")[0].slice(0, max)), "”"] : u(e.summary.split("\n")[0].slice(0, max)));

/** 决定的依据。清单的权限是用户同意过的，照这样说。 */
export function basis(text) {
  const [, rule, rest] = /^规则 (\d+) ?(.*)$/s.exec(text) ?? [];
  if (rule) return ["你加的", h("a", { href: "#/rules" }, `规则 ${rule}`), rest && [rest.startsWith("（") ? "" : "：", u(rest)]];
  const name = /^清单的 (\S+) 权限$/.exec(text)?.[1];
  if (name === "state") return "你同意过它读写自己的数据";
  return name && capabilities[name] ? `你同意过它${capabilities[name]}` : u(text);
}

/** 询问过谁和答复。模型的话要标明是解读。 */
export function asked(a, on) {
  const why = a.reason ? ["：", u(a.reason)] : [];
  return a.capability === "approval.ask_llm"
    ? ["问过模型（", u(a.model ?? "未知模型"), "；只是它的看法，可能有误）：", answers[a.answer], why]
    : ["问过你：", answers[a.answer], why, on && ["（", onDevice(on), "答复的）"]];
}

/** 在哪台别的设备上做的，见 devices.rs。 */
export const onDevice = (d) => ["在“", u(d.name, "name"), "”", d.removed && "（已移除）", "上"];
