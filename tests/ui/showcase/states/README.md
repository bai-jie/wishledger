# 展示页的状态

一组一个文件，按文件名排。加一个状态，就是在 `states` 里加一项：

```json
{ "id": "apps-empty", "title": "还没有应用", "page": "#/apps", "answers": { "apps": [] } }
```

- `like`：另一个状态的编号，先用它的 `answers` 和 `steps`，再换掉写了的。
- `outer`：写 `true`，是打开别的设备时外面的那一页（`there.html`），`there_look` 是它最上面一条写的，`there_open` 是框里放哪个状态。
- `answers`：命令 → 回复的内容。没写的先用本组的 `answers`，再用 `00-common.json` 的，所以只写不同的。
  - 只回答某个参数：`"run 101"`、`"settings page-digest"`。
  - 出错：`{ "$error": "internal", "message": "…" }`；一直不回答：`"$pending"`。
  - 待批准的写 `"tap": "$tap"`，就是刚在应用界面里点的那一下引起的，会在原处弹出来。
  - `guest`：从别的设备打开的，能做什么写在 `rights`。
  - `elsewhere`：别的自己的设备上等着批准的；没写就是没有。
  - 没有内容的命令写 `null`。新的命令要在 `crates/core/src/web/showcase.rs` 的 `result_of` 里写明回复是哪一种。
- `steps`：页面打开后依次做的，每步可以有几样：`click`（按钮、链接上的字，`in` 限定在哪个元素里）、`fill` 和 `text`（按 `name` 找输入框；应用界面里的字段前面有 `field-`）、`pick`、`name` 和 `size`（按 `name` 找选文件的框，选一个这么大的空文件；不写 `size` 就是现画的一张照片）、`slide`（往左滑列表里含有这些字的一条）、`carry`（按住含有这些字的一条往下拖，不松手）、`answers`（从这一步起换掉的回复）、`wide`（写 `true`：手机宽度时跳过这一步）、`wait`（先等多少毫秒）、`go`（换到哪个网址）、`gesture`（在安卓版里从屏幕边上划：`go` 松手返回，`cancel` 放回去）、`receive`（外面交来一个文件：`{ "name": …, "text": … }` 或 `{ "name": …, "error": … }`）。
- `{ "$like": "模板名", … }`：照模板，再换掉写出来的字段。模板写在任何一个文件的 `templates` 里，名字不能重复。
- `"@-5m"`、`"@2h"`：比展示页的“现在”早 5 分钟、晚 2 小时；单位有 s、m、h、d。

改完运行 `cargo test -p wishledger-core showcase` 核对类型，`python3 tests/ui/showcase.py --shots 输出目录 状态编号` 看样子。

`90-moves.json` 是会动的：换页、返回、底栏、弹出、提示。选手机宽度看，点“重来”再放一遍，“动作”选“慢”看细节；应该怎样见 `docs/design/interaction.md`。
