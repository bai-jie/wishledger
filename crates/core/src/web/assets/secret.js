// 存密钥，和说明密钥存在哪里。

import { run } from "/api.js";
import { action, confirm, h, toast, u } from "/dom.js";
import { may } from "/guest.js";

/**
 * 做一条会存密钥的命令。钥匙串锁着或没有回应时不自动存明文，由用户选；
 * 没有钥匙串、已经存成了明文的，当场说出来。`done` 是成功后提示的话。
 */
export async function storing(command, args, done) {
  let r;
  try {
    r = await run(command, args);
  } catch (e) {
    if (e.code !== "keyring_unavailable" || !may("move_secrets") || !(await askPlain(e.message))) throw e;
    await run("move_secrets", { to: "file", leave_locked: true });
    r = await run(command, args);
  }
  if (done || r.notice) toast(r.notice ? [done && `${done}。`, u(r.notice)] : done);
  return r;
}

const askPlain = (why) => confirm({
  title: "以明文保存密钥？",
  body: [h("p", {}, u(why)),
    h("p", {}, "可以先取消，解锁系统的钥匙串后再点一次，密钥会加密存放。"),
    h("p", {}, "以明文保存的话，密钥库里现在打得开的和以后存的都是明文，拿到这台电脑的硬盘或备份的人就能看到。之后可以在“密钥”页改回来。")],
  ok: "以明文保存", danger: true,
});

const ids = (all) => all.map((id, i) => [i > 0 && "、", u(id)]);

/** 密钥的值现在存在哪里，有没有打不开的，和怎么换。 */
export function kept(store, redraw) {
  if (!store.place) return null;
  const move = async (to, done, leave_locked = false) => {
    const now = await run("move_secrets", { to, leave_locked });
    const left = now.lost.length + now.sealed.length;
    toast(left > 0 ? `${done}。还有 ${left} 条打不开，没有换` : done);
    await redraw();
  };
  const toFile = async (leave_locked) => move("file", "换好了，现在是明文", leave_locked);
  const again = (text) => action(text, async () => {
    const now = await run("unlock_secrets");
    if (!now.trouble && now.lost.length === 0) toast("打开了");
    await redraw();
  }, { needs: "unlock_secrets" }, "正在等钥匙串，可能要你解锁…");
  const file = store.place === "file";
  return [
    store.trouble && h("div", { class: "risk" }, h("strong", {}, "密钥现在打不开"), h("p", {}, u(store.trouble)),
      h("p", {}, file ? "还加密着的那几条，用到它们时会失败，直到你解锁。" : "要用密钥的应用和模型会失败，直到你解锁。"),
      again("解锁")),
    store.lost.length > 0 && h("div", { class: "risk" }, h("strong", {}, "有密钥打不开了"),
      h("p", {}, ids(store.lost), "：钥匙串里没有它们的主密钥，或内容对不上。"),
      h("p", {}, "在“我的 → 密钥”里点“换值”重新填；找回了钥匙串的话，再找一次。"),
      again("再找一次")),
    file ? h("div", { class: "resource" },
      h("div", { class: "app-main" },
        h("p", {}, "明文存在数据目录里，只有你的账号能读。"),
        store.why && h("p", { class: "meta" }, h("span", {}, "没有用系统的钥匙串：", u(store.why))),
        store.sealed.length > 0 && h("p", { class: "meta" }, h("span", {}, "还加密着，没有换成明文：", ids(store.sealed)))),
      h("div", { class: "buttons" },
        store.sealed.length > 0 && action("都换成明文", () => toFile(false), { needs: "move_secrets" }, "正在换，可能要你解锁…"),
        action("改用钥匙串", () => move("keyring", "换好了，主密钥在系统的钥匙串里"), { needs: "move_secrets" }, "正在换，可能要你解锁…")))
      : h("div", { class: "resource" },
        h("div", { class: "app-main" }, h("p", {}, "加密后存在数据目录里，打开它们的主密钥在系统的钥匙串里。")),
        h("div", { class: "buttons" },
          action("改成存明文", async () => {
            const yes = await confirm({
              title: "把密钥改成明文存放？",
              body: [h("p", {}, "改了之后，拿到这台电脑的硬盘或备份的人就能看到密钥。"),
                h("p", {}, "只有这台机器没有桌面、弹不出解锁的窗口时才需要这样。")],
              ok: "改成存明文", danger: true,
            });
            if (!yes) return;
            try {
              await toFile(false);
            } catch (e) {
              if (e.code !== "keyring_unavailable" || !(await confirm({
                title: "先不管打不开的？",
                body: [h("p", {}, u(e.message)),
                  h("p", {}, "打不开的先加密着留下，以后解锁了再换，或重新填；新存的都是明文。")],
                ok: "继续改", danger: true,
              }))) throw e;
              await toFile(true);
            }
          }, { class: "link", needs: "move_secrets" }))),
  ];
}
