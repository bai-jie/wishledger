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

/** 清单 `permissions` 里的名字；和能力不完全一样。 */
export const permissionTitle = (key) => ({ secret: "用密钥", state: "保存自己的数据" })[key] ?? capability(key);

/** 请求的参数，常见的换成好懂的名字。 */
export const argument = {
  from: "原来的位置", to: "移到", dir: "文件夹", path: "文件", url: "网址", title: "标题", body: "内容",
  first_line: "从第几行开始", lines: "最多几行", content: "完整的新内容", secret: "带上密钥", type: "事件类型", payload: "事件内容", key: "名字", value: "值",
  use: "用途", instructions: "要求", schema: "回答的格式",
};

export const answers = { allow: "允许", deny: "拒绝", unsure: "拿不准", no_answer: "没有答复" };

export const tag = ([text, kind]) => h("span", { class: `tag ${kind}` }, text);
/** 应用名由应用自己起，可以叫“系统设置”；当标题时前面由系统标明这是个应用。 */
export const appTitle = (name, id) => [tag(["应用", "plain"]), " ", named(name, id)];
/** 应用说填得不对时，它可能已经做了一部分。`e` 是时间线的一行。 */
export const notDone = (e) => (e.did ? "没有做完" : "没有做");
export const status = ([text, kind]) => h("span", { class: `status ${kind}` }, text);

/** 核心给的权限写成“代号（说明）：范围”，代号放到后面。 */
export function permission(line) {
  const m = /^(新增 |去掉 )?([a-z0-9.-]+)（([^（）]*(?:（[^（）]*）[^（）]*)*)）(?:：(.*))?$/su.exec(line);
  if (!m) {
    const [, change, rest] = /^(新增 |去掉 )?(.*)$/su.exec(line);
    return [change && h("strong", {}, change), u(rest)];
  }
  const [, change, id, what, scope] = m;
  return [
    change && h("strong", {}, change), what, scope && ["：", exact(scope)], " ", u(id, "id"),
  ];
}

/** 一行说完一次运行：应用自己说了什么就引它的话（加引号，不当成事实），没说就写记录里的事实。 */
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
export function asked(a) {
  const why = a.reason ? ["：", u(a.reason)] : [];
  return a.capability === "approval.ask_llm"
    ? ["问过模型（", u(a.model ?? "未知模型"), "；只是它的看法，可能有误）：", answers[a.answer], why]
    : ["问过你：", answers[a.answer], why];
}
