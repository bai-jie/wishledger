// 替用户先放进应用表单里的：拍照的时候界面被系统收回过，回来接着填；别的 app 分享来的（give.js）。
// 只在这个页面里，应用不知道有过；和他自己填的一样，要等他自己交。

let held;
let hearing;

/**
 * `form`：{ name, data } 哪张表单的操作，只知道名字的写 `action`；`values`：字段名 → 文字；`files`：字段名 → File；
 * `problem`：{ field, says } 哪一栏没有放成；`says`：放好以后告诉用户的一句。
 */
export function put(app, got) {
  held = { app, ...got };
  hearing?.();
}

/** 打开着这个应用：拿走给它的，只有一次。 */
export function take(app) {
  if (held?.app !== app) return undefined;
  const got = held;
  held = undefined;
  return got;
}

/** 又有放进来的就叫 `f`；返回不再听的函数。 */
export function hear(f) {
  hearing = f;
  return () => {
    if (hearing === f) hearing = undefined;
  };
}
