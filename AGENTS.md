# 给 agent 会话

开工前读：
1. `README.md`
2. `docs/background.md`：想法来源、用户说过什么、讨论中的判断
3. `docs/glossary.md`：术语表
4. `docs/design.md`：第一版设计草稿（用户尚未逐条确认）
5. `docs/capabilities.md`：具体的 actor、能力和事件类型
6. `docs/status.md`：还没实现的部分；`docs/decisions.md`：代用户做的决定
7. 做能力的约定、按需装的应用、权限开关时：`docs/capability-contracts.md`（第 1～5 步已实现；用户同意先按它试试）
8. 改权限的范围、启用时或用到时怎么给权限时：`docs/grants.md`（限定、可选权限已实现，其余是设计）
9. 改界面时：`docs/interaction.md`（怎么动、怎么分层、什么放卡片）
10. 做 Android 相关的，或写 `cfg(target_os = "linux")` 时：`docs/android.md`

## 现状（2026-12-29）

- 里程碑 1、2、3、5、6、7 已实现。4：网页界面、Linux 桌面版能用；Mac 桌面版在 GitHub 的 Mac 上编译、测试通过，没有真的打开过。安卓版在模拟器上试过，真手机上用户随手试过几版。构建、测试、代码结构见 `README.md`。
- 下一步：在真的 Mac、安卓手机上试并改好，再签名。还差什么见 `docs/status.md`。
- 待用户决定的问题见 `docs/design.md` 第 11 节。

## 改代码时别忘

- 界面显示任何字段都要转义，约定见 `command.rs` 开头；网页里只用 `dom.js` 的 `h`、`u`、`exact`、`block` 放文字，不用 `innerHTML`、内联脚本和样式。
- 会自己重画的页面用 `turns` 只认最后一次回答，用 `refill` 留下没保存的表单；保存后要清空的输入框用 `handIn`，等结果时又填的不能丢。
- 改了 `apps/` 里附带的应用：清单里的 `version` 加 1，在 `bundled_versions.txt` 末尾加一行（`cargo test` 会写出是哪一行），装着旧版的人才知道有新版。
- 新增 `Command` 要在 `web/mod.rs` 的白名单里表态。
- 换页、弹出、展开、列表、字号和间隔照 `docs/interaction.md`，不另做一种。
- 改界面后跑 `tests/ui/run.py` 并看截图。
- 界面多了一种状态，或 `Response` 里的类型变了，要在展示页（`tests/ui/showcase/states/`，写法见那里的 `README.md`）里加上，再用 `tests/ui/showcase.py --shots` 看一遍。
- 数据的上限在 `core.rs` 的 `Limits` 和 `bounds.rs`。
- 改了存下来的格式（账本、设置、应用包、许愿等）要加 `ledger.rs` 的 `FORMAT_VERSION`（只多一张表不用），并写一步迁移，见下面的约定。
- 给记录加字段时，想在用户删除内容后留下的，要写进 `contents.rs` 的 `KEEP`；没写的一律会删。
- 新加会存内容的地方，在 `tests/erasure.rs` 里也放一处。
- 在沙箱外启动程序要经过 `llm.rs` 的 `find_program`，不执行 agent 用过的工作目录里的。

## 代码在哪：核心

- 加用户操作：`crates/core/src/command.rs` 和 `system.rs`。
- 加能力：`capability.rs` 和 `builtin/`（应用写文件在 `builtin/save.rs`，能写的类型也在那里）。
- 往网站提交：`builtin/net/send.rs`，同一件事不提交两次在 `sends.rs`，谁能同意在 `approver.rs` 的 `check_send`，批准时逐项列出内容在 `send_items.rs`，清单写的“只能提交什么”在 `limits.rs`（格式、核对、给用户看的话，见 `docs/grants.md`）。
- 到时刻提醒：`builtin/remind.rs`（定、改、撤销和到时发出都在这里，由 `scheduler.rs` 的 `tick` 调用）。
- 有新文件时运行：`watching.rs`（应用往文件夹里放文件的能力，都要像 `fs.move` 那样先调用 `note_placed`，不然会循环）。
- 导出备份、分享、看和装应用文件：`app_file.rs`，看和删它保存的数据：`uninstall.rs`，网页在 `saved.js`、`share.js`（分享、收到的）。外面来的文件只能到“看一看”那一页，不能直接装。
- 内容的记录开关、保留时间、删除：`contents.rs`。
- 升级旧格式的数据：`migrate/`（怎么加一步写在 `mod.rs` 开头，升级前的备份在 `backup.rs`，核对在 `check.rs`；新加存 JSON 的表或设置，在 `check.rs` 的 `readable` 里也加一行），测试数据在 `tests/migrate/`。
- 数据在哪、占多大：`data_place.rs`，网页在 `place.js`；在数据目录以外新留下东西时，要在这里列出来。
- 附带的应用有新版：`bundled_updates.rs`（怎么认、装哪一版），网页在 `samples.js` 的 `update`、`apps.js` 的 `newer`、首页的一行。
- 关于、检查更新：`updates.rs`（对方的回答不可信；下载页的网址只由 `version.rs` 的 `release_page` 拼），网页在 `about.js`。第三方许可证的清单在安装包里，网页从 `/licenses.txt` 取，安卓由 `Page.kt` 给。
- 卸载、清除应用保存的数据：`uninstall.rs`（新加按应用存的东西，在它的 `remove` 里也要删；按应用 ID 找以前的运行、许愿时，用 `is_gone` 排除已经卸载的）。
- 系统时间不对时怎么办：`clock.rs`，按时间删除东西、算“最近多久”用 `steady_now`，不用 `now`。
- 常用的查询不能扫全部历史，`tests/history.rs` 用查询计划检查。
- 进度：`progress.rs`，只在内存里，网页在 `progress.js`。

## 代码在哪：权限、审批、约定、密钥

- 权限开关：`switches.rs`。更新时哪些变大了也在那里（`Look::grown`）。
- 可选权限（清单的 `optional`）：`optional.rs`（格式、存下来的、更新时），能不能用在 `approver.rs` 的 `closed`，问在 `broker.rs` 的 `ask_optional` 和 `asking.rs`。只有 broker 查过是用户刚点的，才把 `tapped` 填成真；别处编请求一律填假（“自动同意”那一页除外，它只看不做）。它自己运行时有没有，看开关（`ItemNow::later`，运行中以正在用的设置为准），关掉走 `switch_off`；在卡上填设置在 `filling.rs`，网页里填设置的输入框共用 `inputs.js`。
- 审批：`approver.rs`（查规则）、`asking.rs`（询问和待批准）、`unanswered.rs`（没等到答复的，重新运行）、`llm.rs`（含外部命令）。
- 自动同意：`auto_allowed.rs`，网页在 `auto.js`。新加一种不问用户就会做的办法，要在这里列出来，并在 `tests/auto_allowed.rs` 里加上。
- 看约定：`contract.rs`，由 `capability.rs` 的定义拼出来。两样的网页都在 `permissions.js`。
- 能力的约定：`contract_file.rs`（格式、校验和、`crates/core/catalog/` 里附带的），`contract.rs`（看约定、比不同），`contract_value.rs`（不记账的字段、待批准里逐项显示），由谁来做在 `providers.rs`（只能经 `Core::provider` 找，不自动换），和附带的应用一起启用在 `together.rs`（附带哪些在 `bundled.rs`；全在一个事务里）。
- 密钥库：`secrets.rs`，值只能经 `Core::credential`（整个网址都是密钥的经 `Core::address`）取，不能进回复、错误信息、账本；系统的钥匙串在 `keyring/`，测试只用假的（`keyring.rs` 里的 `Fake`），绝不碰真的；网页里存密钥都经过 `secret.js` 的 `storing`。

## 代码在哪：沙箱和 agent

- 沙箱：`sandbox/`（`mod.rs` 可信的一侧，`child.rs` 子进程里，`engine.rs` 运行 WASM）；WASM 里的 JS 引擎在 `crates/engine`，改了要运行那里的 `build.sh`。
- 帮手程序：`helper.rs`。
- 看图片：`picture/`（`mod.rs` 可信的一侧和发给模型前的核对，`child.rs` 子进程里解码，`pdf.rs` 子进程里取出扫描的一页、找出画不准的，`overlay.rs` 把另加的字和公章叠上去，`heic.rs` 要开编译开关 `heic` 才有），读在 `builtin/edit.rs`；图片不能进账本、出错信息。
- 类型检查：`checker/`（`mod.rs` 可信的一侧，`child.rs` 子进程里，用 tsrs；不要用系统接口和线程，以后可能编译成 WASM）。
- agent：`agent.rs`、`mcp.rs`、`os_sandbox/`、`builtin/cmd.rs`、`builtin/changes.rs`（比较和写回）、`builtin/snapshot.rs`、`builtin/repository.rs`（识别 git 仓库），启动 claude 在 `crates/cli/src/agent.rs`。

## 代码在哪：模型和许愿

- 模型：`models.rs`（模型服务、模型配置、用途）、`model_call.rs`（发请求），`model_stream.rs`（边出边收），`model_hints.rs`（选模型时的提示，试过新的就加进去），能力 `llm.ask` 在 `builtin/llm.rs`，试问在 `trial.rs`。
- 许愿：`wish/mod.rs`，提示词在 `wish/prompt.rs`（改了要用真实模型重跑一批许愿，看一次写对的比例）。
- 让模型修：`failure.rs`（推测是不是代码的错）、`wish/fix.rs`（材料、核对、证明），网页在 `fix.js`。
- 解释应用：`explain/`（提示词在 `explain/prompt.rs`，改了要用真实模型试几个应用）。

## 代码在哪：界面

- 网页界面：`web/`（`http.rs` 收发，`mod.rs` 登录和白名单，`assets/` 前端；首页 `home.js`，导航 `nav.js`，来回换页和返回手势 `moves.js`，手机上的拖动 `touch.js`，手机底栏 `bar.js`、玻璃 `glass.js`，弹性的参数只在 `motion.js`，“我的” `me.js`，图标 `icons.js`）。
- 代码的颜色：`code-colors.js` 只算哪几个字是哪一类，`dom.js` 的 `block` 写 `lang` 才用；待批准的、要用户确认的内容不用。颜色在 `app.css` 的 `--code-*`，对比度由 `looks/paint.rs` 的测试保证。
- 应用界面：`ui/`（`mod.rs` 画界面和界面操作，`view.rs` 部件的格式和检查，`fit.rs` 太长、太多时怎么办（新加会显示或会交回应用的字段，在那里也要加），`walk.rs` 界面的例子，`glance.rs` 首页的要点，`picture.rs` 查权限、取图片），前端在 `web/assets/`（`view.js` 外框和操作，`widgets.js` 部件，`pictures.js` 取图片和看大图，`view.css` 样子）；加部件要一起改 `view.rs`、`widgets.js`、展示页和提示词。部件的字段只说意思，不写外观。
- 对话：`llm.ask` 的 `messages`（`model_call.rs` 的 `chat_body`），写到哪里、停止在 `progress.rs` 和 `broker.rs`（停止后哪些不做），网页在 `chat.js`，回答的排版在 `rich.js`（不出链接和图片）。
- 画布：`ui/canvas.rs`（把代码交给网页、启用前试一遍），`ui/canvas_js/`（引擎里先执行的 `prelude.js`、没有浏览器时检查的 `check.js`、给应用看的声明），网页里 `canvas.js` 核对单子并画、`canvas-worker.js` 开引擎，`sound.js` 合成声音；单子不可信，加一种画法要三处一起改；上限在 `canvas.rs`，和网页里 `canvas.js`、`sound.js` 的一致，有测试核对；画布的图片只经 `pictures.js` 取。
- 首页的常用：`home.rs`。
- 外观和固定的应用：`looks/`（可选项在 `mod.rs`，算颜色在 `paint.rs`，现成的在 `presets.rs`，提示词在 `looks/prompt.rs`，改了要用真实模型试几句），网页只经 `look.js` 套用和保存（分三档，新加的页面要在那里表态），外观页在 `looks.js`；图标和颜色的名字在 `ui/look.rs`，改了要一起改 `icons.js` 和 `app.css`。
- 特效只写在 `effects.css`、`effects.js`，批准、权限、卸载、密钥这些页面不加。

## 代码在哪：桌面版、安卓版

- 桌面版：`crates/desktop/src/`（`shell.rs` 总管，`server.rs` 启动 `wishledger`，`pages.rs` 窗口能去哪里，`notices.rs` 弹哪些通知，`linux.rs` 和 `mac.rs` 各管一个系统的托盘、通知、退出等，函数要一样；`once.rs` 只开一个（Mac 用），`received.rs` 读用户打开的应用文件，`autostart.rs` 登录后自动启动（和命令行共用核心的 `autostart.rs`），`packaging/`、`mac/` 打包），它要的消息从核心的 `news.rs` 来；不要给网页 Tauri 的权限。
- 图标：只改 `packaging/icon.py`，再运行它，各处的图标都由它生成。
- 安卓版：外壳 `android/`，核心那一头 `crates/cli/src/android.rs`，网页里只有手机才有的在 `phone.js`；分享出去和别的 app 交来的文件在 `Files.kt`；通知弹哪些和桌面版共用 `crates/desktop/src/notices.rs`。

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
