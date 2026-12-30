# 给 agent 会话

开工前读：
1. `README.md`
2. `docs/background.md`：想法来源、用户说过什么、讨论中的判断
3. `docs/glossary.md`：术语表
4. `docs/design.md`：第一版设计草稿（用户尚未逐条确认）
5. `docs/capabilities.md`：具体的 actor、能力和事件类型
6. `docs/status.md`：还没实现的部分；`docs/decisions.md`：代用户做的决定

改某一块之前，先看 `docs/` 里有没有讲它的文档。写 `cfg(target_os = "linux")` 时也要看 `docs/android.md`。找代码在哪看 `docs/code-map.md`。

## 现状（2026-12-29）

- 里程碑 1、2、3、5、6、7 已实现。4：网页界面、Linux 桌面版能用；Mac 桌面版在 GitHub 的 Mac 上编译、测试通过，没有真的打开过。安卓版在模拟器上试过，真手机上用户随手试过几版。构建、测试、代码结构见 `README.md`。
- 下一步：在真的 Mac、安卓手机上试并改好，再签名。还差什么见 `docs/status.md`。
- 待用户决定的问题见 `docs/design.md` 第 11 节。

## 改代码时别忘

这里只放不知道就会做错、自己又不容易发现的。某个文件做什么，写在它开头，或 `docs/code-map.md`。

界面：
- 界面显示任何字段都要转义，约定见 `command.rs` 开头；网页里只用 `dom.js` 的 `h`、`u`、`exact`、`block` 放文字，不用 `innerHTML`、内联脚本和样式。
- 会自己重画的页面用 `turns` 只认最后一次回答，用 `refill` 留下没保存的表单；保存后要清空的输入框用 `handIn`，等结果时又填的不能丢。
- 换页、弹出、展开、列表、字号和间隔照 `docs/interaction.md`，不另做一种。弹性的参数只在 `motion.js`。
- 特效只写在 `effects.css`、`effects.js`。批准、权限、卸载、密钥这些页面不加特效，待批准的、要用户确认的内容不用代码的颜色。
- 模型的回答里不出链接和图片（`rich.js`）。
- 网页只经 `look.js` 套用和保存外观，分三档，新加的页面要在那里表态。图标和颜色的名字在 `ui/look.rs`，改了要一起改 `icons.js` 和 `app.css`。
- 应用界面加部件，要一起改 `ui/view.rs`、`widgets.js`、展示页和提示词；部件的字段只说意思，不写外观。新加会显示或会交回应用的字段，在 `ui/fit.rs` 也要加。
- 画布交出的单子不可信；加一种画法，`ui/canvas_js/` 里的三个文件和网页的 `canvas.js` 要一起改；图片只经 `pictures.js` 取。
- 改界面后跑 `tests/ui/run.py` 并看截图。
- 界面多了一种状态，或 `Response` 里的类型变了，要在展示页（`tests/ui/showcase/states/`，写法见那里的 `README.md`）里加上，再用 `tests/ui/showcase.py --shots` 看一遍。
- 各处的图标都由 `packaging/icon.py` 生成：只改它，再运行。

权限和密钥：
- 新增 `Command` 要在 `web/mod.rs` 的白名单里表态。
- 只有 broker 查过是用户刚点的，才把 `tapped` 填成真；别处编请求一律填假（“自动同意”那一页除外，它只看不做）。
- 新加一种不问用户就会做的办法，要在 `auto_allowed.rs` 里列出来，并在 `tests/auto_allowed.rs` 里加上。
- 一种能力由谁来做，只能经 `Core::provider` 找，不自动换。
- 密钥的值只能经 `Core::credential`（整个网址都是密钥的经 `Core::address`）取，不能进回复、错误信息、账本；网页里存密钥都经过 `secret.js` 的 `storing`。测试只用假的钥匙串（`keyring.rs` 里的 `Fake`），绝不碰真的。
- 外面来的应用文件只能到“看一看”那一页，不能直接装。检查更新时对方的回答不可信，下载页的网址只由 `version.rs` 的 `release_page` 拼。
- 在沙箱外启动程序要经过 `llm.rs` 的 `find_program`，不执行 agent 用过的工作目录里的。
- 不要给网页 Tauri 的权限。

数据：
- 数据的上限在 `core.rs` 的 `Limits` 和 `bounds.rs`。
- 改了存下来的格式（账本、设置、应用包、许愿等）要加 `ledger.rs` 的 `FORMAT_VERSION`（只多一张表不用），并写一步迁移，见下面的约定。新加存 JSON 的表或设置，在 `migrate/check.rs` 的 `readable` 里也加一行。
- 给记录加字段时，想在用户删除内容后留下的，要写进 `contents.rs` 的 `KEEP`；没写的一律会删。
- 新加会存内容的地方，在 `tests/erasure.rs` 里也放一处。图片不能进账本、出错信息。
- 新加按应用存的东西，在 `uninstall.rs` 的 `remove` 里也要删；按应用 ID 找以前的运行、许愿时，用 `is_gone` 排除已经卸载的。
- 在数据目录以外新留下东西时，要在 `data_place.rs` 里列出来。
- 按时间删除东西、算“最近多久”用 `steady_now`，不用 `now`：系统时间可能不对。
- 常用的查询不能扫全部历史，`tests/history.rs` 用查询计划检查。
- 应用往文件夹里放文件的能力，都要像 `fs.move` 那样先调用 `note_placed`，不然“有新文件时运行”会循环。

提示词和附带的东西：
- 改了提示词要用真实模型试：`wish/prompt.rs` 重跑一批许愿，看一次写对的比例；`explain/prompt.rs` 试几个应用；`looks/prompt.rs` 试几句。试过新的模型，加进 `model_hints.rs`。
- 改了 `apps/` 里附带的应用：清单里的 `version` 加 1，在 `bundled_versions.txt` 末尾加一行（`cargo test` 会写出是哪一行），装着旧版的人才知道有新版。
- 改了 `crates/engine`（WASM 里的 JS 引擎），要运行那里的 `build.sh`。
- `checker/` 不要用系统接口和线程，以后可能编译成 WASM。

## 约定

- 用户用中文交流，文档用中文。
- 文档和代码只用术语表里的词，同一件事不用两种说法；新增概念先加到术语表。
- 数据迁移（试验中，从格式 24→25 开始）：每改一次格式写一小步，全放在单独的目录里，用旧版真实生成的数据测试；**别处只认最新的格式**，不写“如果是旧的就……”，也不同时支持新旧两套应用接口。迁移只能让权限变严。哪次不值得迁移，先问用户。正式发布前的清理见 `README.md` 开头的 TODO。
- 开发机是 Linux；Mac 应用的构建和签名要在 Mac 上做。
- 文件操作类代码只在测试目录上跑，不要拿真实的下载文件夹试。
- 有新的决定就更新对应文档。代用户做的决定记进 `docs/decisions.md` 的“待确认”，只有用户能移到后两节；没实现或与设计不同的记进 `docs/status.md`。用户很可能只看文档，不看代码。
- 开发机硬盘和内存有限：构建用 `-j2`，不做 release 构建。需要 Node 时用 Docker 的 `node:lts`。
- 每个特性一条分支，边做边按完整的改动提交，再用 `git merge --no-ff` 合入 `main`，让 `git log --first-parent` 每行是一个特性；只有一个提交的改动直接提交到 `main`，不开分支。合并点要通过全部检查。没有用户的话不推送。
- 文档保持精简，只放和本项目有关、对后续工作有用的内容。
