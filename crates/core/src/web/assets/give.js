// 手机上，别的 app 分享来的文字、网址、图片：选交给哪个应用，打开它的界面，替用户填进表单，由他自己提交。
// 没提交前应用拿不到，也看不出有人分享过；内容只在这个页面里，刷新就没有了。
// 哪张表单收什么，是应用在清单里写的（manifest.rs 的 Receive）。分享来的都是外来的：只当文字放，看不见的控制字符去掉，太长的截掉。

import { run } from "/api.js";
import { empty, fill, h, plain, u } from "/dom.js";
import { tile } from "/icons.js";
import * as prefill from "/prefill.js";
import { offer } from "/share.js";
import { size } from "/contents.js";
import { carry } from "/wish.js";

/** 最多放这么多字，和应用界面里一段文字的上限相同（view.rs 的 MAX_TEXT）：再长的，应用存得下也显示不全、改不了。 */
const MOST = 20_000;
const LINK = /https?:\/\/[^\s<>"'`“”‘’《》【】「」（），。；！？、]+/i;
/** 没有另给标题的，很多 app 把它写在网址旁边：“【标题】网址”“【店名】网址「标题」”。 */
const NAMED = /^【([^】\n]{5,200})】|「([^」\n]{2,200})」/;
/** 先看一眼时最多几行、一共多少字：再多就把下面的应用挤到屏幕外面了。 */
const LINES = 6;
const GLANCE = 200;

/** 没有应用收得下时，替用户写好的一句。 */
const WISHES = {
  link: "做一个收藏夹：从别的 app 分享网址过来就能存，带上标题，能搜，看过的能勾掉",
  image: "做一个图片摘记：从相册分享一张图片过来，认出里面的字，存下来能搜",
  text: "做一个摘抄本：从别的 app 分享文字过来就能存，能写备注，能搜",
};

/** 还没有交给应用的，只留最后一份。 */
let held;

/** 从 `s` 里去掉 `part`，两边接起来。 */
const without = (s, part) => (part && s.includes(part) ? s.split(part).map((x) => x.trim()).filter(Boolean).join(" ") : s);

/**
 * 外壳给的 { text, title, file, error }，分成几样：`text` 全部的字，`link` 网址，`given` 对方写明的标题，`title` 标题（没写明就从字里找），
 * `bare` 去掉网址的字，`rest` 再去掉标题的字。
 */
export function read({ text = "", title = "", file, error }) {
  const given = plain(title).replace(/\s+/g, " ").trim().slice(0, 500);
  const all = [...(plain(text).trim() || (file ? "" : given))];
  const words = all.slice(0, MOST).join("");
  const link = words.match(LINK)?.[0].replace(/[.,;:!?]+$/, "");
  const [, first, second] = (link && words.match(NAMED)) || [];
  const bare = without(words, link);
  let name = given || first || second || "";
  const rest = without(without(bare, name && `【${name}】`), name && `「${name}」`);
  // “标题 网址”，没有别的
  if (link && !name && rest.length <= 200 && !rest.includes("\n")) name = rest;
  return { given, title: name, text: words, link, bare, rest: rest === name ? "" : rest, cut: all.length > MOST, file, error };
}

/** 应用 `a` 收得下的那一项；收不下就是 undefined。有网址的先给收网址的，没有的先给只收文字的。 */
export function way(a, { file, link, text }) {
  const all = a.receives ?? [];
  if (file) return all.find((r) => r.image);
  if (!text) return undefined;
  return (link && all.find((r) => r.link)) || all.find((r) => r.text && !r.link) || all.find((r) => r.text);
}

/** 照应用写的那一项，哪个字段填什么。 */
export function filled(r, { given, title, text, link, bare, rest, file }) {
  let words = !(r.link && link) ? text : r.title ? rest : bare;
  // 标题没有地方放的，写在文字前面；反过来，文字没有地方放的，当标题；只有一句的不写两遍
  if (r.text && !r.title && given && !words.includes(given)) words = `${given}\n${words}`.trim();
  const name = !r.text ? title || words : title === words ? "" : title;
  const values = Object.fromEntries([[r.text, words], [r.link, link], [r.title, name]].filter(([field, value]) => field && value));
  return { values, files: new Map(file && r.image ? [[r.image, file]] : []) };
}

const put = (a, r, got) => prefill.put(a.app, {
  action: r.action, ...filled(r, got),
  says: `分享来的替你填好了，看一遍再提交。${got.cut ? `文字太长，只放了前 ${MOST / 10_000} 万个字。` : ""}`,
});
const at = (a) => `#/open/${encodeURIComponent(a.app)}`;

/** 收得下的应用和是哪一项。 */
const able = async (got) => (await run("apps")).filter((a) => a.status === "enabled").flatMap((a) => {
  const r = got.error === undefined && way(a, got);
  return r ? [[a, r]] : [];
});

/** 收下，返回该去哪一页：只有一个应用收得下就直接去它那里。 */
export async function hold(given) {
  const got = held = read(given);
  // 核心正忙、连不上：到选应用的那一页，它会说明，能再试
  const all = await able(got).catch(() => []);
  if (all.length !== 1) return "#/give";
  const [[a, r]] = all;
  put(a, r, got);
  return at(a);
}

/** 外面交来的；用户正在做别的就先问。 */
export const take = (given) => offer("收到了别的 app 分享来的内容", async () => {
  const to = await hold(given);
  if (location.hash !== to) location.hash = to;
  // 开着的应用界面自己会接着填；这一页要重画
  else if (to === "#/give") window.dispatchEvent(new HashChangeEvent("hashchange"));
});

/** 分享来的是什么，交出去以前先看一眼。 */
function gift({ given, text, file, cut }, picture) {
  const lines = text.split("\n").filter((l) => l.trim());
  const some = [];
  let left = GLANCE;
  for (const l of lines.slice(0, LINES)) {
    const all = [...l];
    if (left > 0) some.push(all.length > left ? `${all.slice(0, left).join("")}…` : l);
    left -= all.length;
  }
  return h("section", { class: "gift", "aria-label": "分享来的内容" },
    picture && h("img", { src: picture, alt: "分享来的图片" }),
    file && h("p", { class: "hint" }, u(file.name), "，", size(file.size)),
    given && !text.includes(given) && h("strong", {}, u(given)),
    some.map((l) => h("p", {}, u(l))),
    lines.length > some.length && h("p", { class: "hint" }, `一共 ${lines.length} 行，这里只放了前 ${some.length} 行。`),
    cut && h("p", { class: "hint" }, `文字太长，只会放进前 ${MOST / 10_000} 万个字。`));
}

export async function show(root) {
  const title = "交给哪个应用";
  const got = held;
  if (!got) {
    fill(root, h("h1", {}, title), empty("现在没有分享来的内容", h("p", {}, "在别的 app 里点“分享”，再选 wishledger。")));
    return { title };
  }
  if (got.error !== undefined) {
    fill(root, h("h1", {}, title), h("div", { class: "risk" }, h("strong", {}, "分享来的没有收到"), h("p", {}, u(got.error))));
    return { title };
  }
  const all = await able(got);
  const picture = got.file && URL.createObjectURL(got.file);
  const kind = got.file ? "image" : got.link ? "link" : "text";
  fill(root, h("h1", {}, all.length > 0 ? title : "还没有应用收得下"), gift(got, picture),
    all.length > 0
      ? [h("ul", { class: "rows" }, all.map(([a, r]) => h("li", {}, h("a", { class: "row", href: at(a), onclick: () => put(a, r, got) },
        tile(a), h("span", { class: "row-main" }, h("strong", {}, u(a.name)), a.description && h("p", {}, u(a.description))))))),
      h("p", { class: "hint" }, "选了以后打开它，替你填好。你点了提交，它才拿得到。")]
      : [h("p", {}, "许愿做一个，或让已有的应用学会收。做好、启用以后，再分享一次。"),
        h("div", { class: "buttons" }, h("a", { class: "button primary", href: "#/wish", onclick: (e) => { e.preventDefault(); carry("", WISHES[kind]); } }, "许愿做一个"))]);
  return { title, stop: () => picture && URL.revokeObjectURL(picture) };
}
