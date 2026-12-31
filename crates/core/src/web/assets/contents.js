// 内容：记不记发给模型的、删除内容（几个页面共用），和设置页里的保留时间。

import { run } from "/api.js";
import { action, confirm, field, fill, h, list as ul, message, toast, u } from "/dom.js";
import { may, onlyThere } from "/guest.js";
import { goneOptions } from "/uninstall.js";
import { time } from "/words.js";

/** 字节数。 */
export const size = (n) => n < 1024 ? `${n} 字节`
  : n < 1 << 20 ? `${(n / 1024).toFixed(1)} KB` : n < 1 << 30 ? `${(n / (1 << 20)).toFixed(1)} MB` : `${(n / 2 ** 30).toFixed(1)} GB`;

export const ERASED = "内容已由你删除";

/** “记录发给模型的完整内容”的开关。`app` 不写是许愿的。同一个应用的可能同时有几处，一起变。 */
export function recordInput(app, on, hint) {
  const box = h("input", { type: "checkbox", name: "record-input", checked: on, needs: "set_record_input", "data-records": app ?? "" });
  const note = h("span", { class: "hint", role: "status" });
  box.addEventListener("change", async () => {
    box.disabled = true;
    try {
      await run("set_record_input", { app, on: box.checked });
      // 页面随后会重画，写在旁边会被冲掉
      fill(note);
      for (const x of document.querySelectorAll("[data-records]")) if (x.dataset.records === (app ?? "")) x.checked = box.checked;
      toast(box.checked ? "打开了，从下一次开始记" : "关掉了，以前记的还在");
    } catch (e) {
      box.checked = !box.checked;
      fill(note, h("span", { class: "error-text" }, message(e)));
    }
    box.disabled = false;
  });
  return h("div", {}, h("label", { class: "check" }, box, "记录发给模型的完整内容"), " ", note,
    h("p", { class: "hint" }, hint));
}

/** 大块内容留多久；一页里可能有很多处要写，只问一次。 */
let asking;
const keeps = () => {
  asking ??= run("storage").finally(() => setTimeout(() => { asking = undefined; }, 5000));
  return asking;
};

/** 直接放开关，不叫人去别处找。`app` 不写是许愿和解释应用的，`who` 写明管着谁。 */
export function turnOn(app, who) {
  if (!may("set_record_input")) return h("p", { class: "hint" }, `想看以后的，${onlyThere("打开“记录发给模型的完整内容”")}。`);
  const days = h("span", {}, "留到选定的时间");
  keeps().then((s) => fill(days, s.days === null ? "会一直留着" : `留 ${s.days} 天`)).catch(() => {});
  return recordInput(app, false, ["只管", who, "，从下一次开始记。可能有私人内容，", days, "；在", h("a", { href: "#/settings" }, "“记录”"), "里改时间、删除。"]);
}

/** 那一次没有记录发给模型的内容：还没打开的放开关，`on` 是现在已经打开了。 */
export const unrecorded = (app, who, on) => (on
  ? h("p", { class: "hint" }, "没有记录发给模型的内容，那时还没有打开。现在已经打开，从下一次开始就有。")
  : [h("p", { class: "hint" }, "没有记录发给模型的内容。"), turnOn(app, who)]);

const counts = (r) => [[r.runs, "次运行"], [r.requests, "个请求"], [r.wishes, "次许愿"], [r.explanations, "次解释"], [r.looks, "次换外观"]]
  .filter(([n]) => n > 0).map(([n, what]) => `${n} ${what}`).join("、");

function skipped(r) {
  return r.skipped_total > 0 && [h("p", {}, `有 ${r.skipped_total} 处现在不能删除，会留着：`),
    ul([...r.skipped.map((s) => [u(s.summary), "：", u(s.reason)]),
      r.skipped_total > r.skipped.length && "……"].filter(Boolean), "plain")];
}

/** 先看会删掉什么，用户确认后再删。删了返回结果，没删返回 null。`also`：另外要说明的。 */
export async function deleteContents(what, title, also) {
  const r = await run("check_delete_contents", { what });
  if (r.records === 0) {
    await confirm({ title: "没有可以删除的内容", body: [skipped(r) || h("p", {}, "范围里的内容都已经删除了。")], ok: "知道了", told: true });
    return null;
  }
  const yes = await confirm({
    title,
    body: [
      h("p", {}, `会删除 ${counts(r) || "你的操作里"}的内容，约 ${size(r.bytes)}：参数、回复、日志、说过的话等。不能恢复。`),
      h("p", {}, "仍然留着：什么时候、哪个应用、做了哪种事、结果、依据、模型和花费；应用自己存着的（如聊过的话）也在，要到它的界面里删。"),
      r.undoable > 0 && h("div", { class: "risk" }, h("strong", {}, `其中 ${r.undoable} 项操作现在还能撤销，删除后就不能了。`)),
      r.event_runs > 0 && h("p", {}, `它发出的事件还引起了 ${r.event_runs} 次别的运行，里面可能有同样的内容，没有包括在内。`),
      r.requested > 0 && h("p", {}, `其中 ${r.requested} 次运行是应别的应用的请求做的：对方的记录里还留着请求的参数和给它的回复，没有包括在内。`),
      also && h("p", {}, also),
      skipped(r),
    ],
    check: r.undoable > 0 ? "我知道这些操作不能再撤销了" : undefined,
    ok: "删除内容", danger: true,
  });
  return yes ? await run("delete_contents", { what }) : null;
}

const DAYS = [[7, "7 天"], [30, "30 天"], [90, "90 天"], [365, "一年"], ["", "永不按时间清理"]];
const SIZES = [[200, "200 MB"], [1024, "1 GB"], [5120, "5 GB"], [20480, "20 GB"], ["", "不限"]];

const pick = (name, all, now, other) => h("select", { name, needs: "set_content_retention" },
  [...all, ...(all.some(([v]) => v === (now ?? "")) ? [] : [[now, other(now)]])]
    .map(([v, t]) => h("option", { value: v, selected: v === (now ?? "") }, t)));

/** 设置页：大块内容保留多久。 */
export async function keeping() {
  const box = h("div", { class: "keeping" });
  async function draw() {
    const s = await run("storage");
    const days = pick("content-days", DAYS, s.days, (n) => `${n} 天`);
    const most = pick("content-max", SIZES, s.max_mb, (n) => `${n} MB`);
    const note = h("p", { class: "hint", role: "status" });
    const number = (e) => (e.value === "" ? null : Number(e.value));
    const explain = () => {
      const [d, m] = [days.selectedOptions[0].textContent, most.selectedOptions[0].textContent];
      fill(note, number(days) === null
        ? number(most) === null ? "会一直留着，直到你自己删除。" : `不按时间清理，但总量超过 ${m} 时，仍会从最旧的开始清理。`
        : number(most) === null ? `${d}没有用到的会清理。` : `${d}没有用到的会清理；总量超过 ${m} 时，更早就会从最旧的开始清理。`);
    };
    days.addEventListener("change", explain);
    most.addEventListener("change", explain);
    explain();
    const less = (now, old) => now !== null && (old === null || now < old);
    const save = async () => {
      const next = { days: number(days), max_mb: number(most) };
      if (less(next.days, s.days) || less(next.max_mb, s.max_mb)) {
        const yes = await confirm({
          title: "留得更少？",
          body: [h("p", {}, "超出的内容会马上清理，不能恢复；用到它们的操作（如把文件改回旧内容）不能再撤销。"),
            h("p", {}, "做过什么的记录仍然留着。")],
          ok: "保存并清理", danger: true,
        });
        if (!yes) return;
      }
      const r = await run("set_content_retention", next);
      toast(r.purged > 0 ? `保存了，清理了 ${r.purged} 份内容` : "保存了");
      // 等的时候又改了：留着接着改
      if (number(days) === next.days && number(most) === next.max_mb) await draw();
      else Object.assign(s, next);
    };
    fill(box,
      h("p", {}, `网页正文、命令输出、文件的旧内容等大块内容单独存放，现在有 ${s.contents} 份，占 ${size(s.bytes)}。整个账本文件 ${size(s.file_bytes)}。`),
      h("p", { class: "hint" }, "清理之后，用到它们的操作不能再撤销；做过什么的记录和小段的内容一直留着。"),
      field("多久以后自动清理", days), field("一共最多占", most), note,
      s.waits_until && s.days !== null && h("p", { class: "hint" },
        "离上次运行隔了很久，也可能是系统时间不对。过期的内容先不清理，等到 ", time(s.waits_until), " 时间还是没有改回去，再照常清理。"),
      h("div", { class: "buttons" }, action("保存", save, { needs: "set_content_retention" })));
  }
  await draw();
  return box;
}

/** 设置页：批量删除内容。 */
export async function deleting(ages) {
  const [apps, gone] = [await run("apps"), await run("uninstalled_apps")];
  const app = h("select", { name: "erase-app" }, h("option", { value: "" }, "全部应用、许愿和 agent"),
    apps.map((a) => h("option", { value: a.app }, a.name === a.app ? a.app : `${a.name}（${a.app}）`)),
    goneOptions(gone),
    h("option", { value: "agent" }, "agent 会话"));
  const days = h("select", { name: "erase-days" }, ages.map(([d, t]) => h("option", { value: d }, t)));
  const outcome = h("div", { role: "status" });
  const remove = async () => {
    fill(outcome);
    const what = { many: { app: app.value || null, before: Date.now() - Number(days.value) * 86_400_000 } };
    const r = await deleteContents(what, "删除这些内容？");
    if (r) fill(outcome, h("p", {}, `删除了 ${counts(r)}的内容，约 ${size(r.bytes)}。`), skipped(r));
  };
  return [field("谁的", app), field("多久以前的", days),
    h("div", { class: "buttons" }, action("删除内容…", remove, { class: "danger-outline", needs: "delete_contents" })), outcome];
}
