// 展示页的外框：左边列出状态，右边是真正的界面。网址 #状态编号 直接指到一个状态。

import { load } from "/showcase/data.js";

const $ = (id) => document.getElementById(id);
const el = (tag, props, ...children) => {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
};

const groups = (await load()).filter((g) => g.states.length > 0);
const all = groups.flatMap((g) => g.states.map((s) => ({ ...s, group: g.title })));
$("list").append(...groups.flatMap((g) => [
  el("h2", {}, g.title),
  el("ul", {}, ...g.states.map((s) => el("li", {}, el("a", { href: `#${s.id}`, title: s.id }, s.title)))),
]));

for (const k of ["width", "scheme", "speed"]) {
  $(k).value = localStorage.getItem(`showcase-${k}`) ?? $(k).value;
  $(k).addEventListener("change", () => {
    localStorage.setItem(`showcase-${k}`, $(k).value);
    show();
  });
}
$("again").addEventListener("click", show);
window.addEventListener("hashchange", show);

function show() {
  const s = all.find((x) => x.id === decodeURIComponent(location.hash.slice(1))) ?? all[0];
  const url = `/?state=${encodeURIComponent(s.id)}${s.page}`;
  document.title = `${s.title} · wishledger 展示页`;
  $("title").textContent = `${s.group} / ${s.title}`;
  $("alone").href = url;
  $("note").textContent = "";
  for (const a of $("list").querySelectorAll("a")) {
    const here = a.getAttribute("href") === `#${s.id}`;
    here ? a.setAttribute("aria-current", "page") : a.removeAttribute("aria-current");
    if (here) a.scrollIntoView({ block: "nearest" });
  }
  // 只有 # 后面变了不会重新加载，所以每次换一个新的
  const frame = el("iframe", { id: "frame", title: "界面", src: url });
  frame.className = `${$("width").value && `w${$("width").value}`} ${$("scheme").value}`;
  $("frame").replaceWith(frame);
}

/** 放慢页面里的动作；弹簧算出来的那几样（底栏的水滴）不变。 */
(function slow() {
  if ($("speed").value !== "1") for (const a of $("frame").contentDocument?.getAnimations?.() ?? []) a.playbackRate = Number($("speed").value);
  requestAnimationFrame(slow);
})();

setInterval(() => {
  const p = $("frame").contentWindow?.showcase?.problems ?? [];
  const text = p.length ? `有 ${p.length} 个问题：${p.slice(0, 3).join("；")}` : "";
  if ($("note").textContent !== text) $("note").textContent = text;
}, 500);

show();
