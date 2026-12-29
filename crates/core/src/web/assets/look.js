// 样子：浅色还是深色、特效多强、首页怎么摆、固定了哪些应用。只在这里套用、只从这里保存。

import { run } from "/api.js";

let now = { pinned: [], used: [], theme: "system", effects: "light", layout: "cards" };
let told;
let watcher = () => {};

/** 固定的应用变了（这里点的，或别的窗口改的）就叫一声，左边的导航要跟着变。 */
export const watchPinned = (f) => { watcher = f; };

/** 现在的样子。 */
export const look = () => now;

export function apply(home) {
  if (!home) return;
  const moved = home.pinned.join() !== now.pinned.join();
  now = home;
  if (moved) watcher();
  document.documentElement.dataset.theme = home.theme;
  document.documentElement.dataset.effects = home.effects;
}

/** 每次状态里带来的。和上次一样就不管：刚保存的不会被晚到的旧状态改回去。 */
export function hear(home) {
  const text = JSON.stringify(home);
  if (text === told) return;
  told = text;
  apply(home);
}

/** 改其中几项，立即生效。 */
export async function save(change) {
  apply(await run("set_home", { change }));
}

export const isPinned = (app) => now.pinned.includes(app);
export const pin = (app, on) => save({ pinned: [...now.pinned.filter((a) => a !== app), ...(on ? [app] : [])] });

/** 打开了一次：常用的排在前面。没记上也不要紧。 */
export const opened = (app) => run("opened", { app }).then(apply, () => {});

/** 固定的在前，按用户排的；然后是常用的；没打开过的在最后。 */
export function sorted(apps) {
  const order = new Map([...new Set([...now.pinned, ...now.used])].map((id, i) => [id, i]));
  return apps.map((a, i) => [a, order.get(a.app) ?? order.size + i]).sort((x, y) => x[1] - y[1]).map(([a]) => a);
}
