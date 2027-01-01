# 代码在哪

要找某一块时看。更细的写在每个文件的开头；改的时候要守的规矩在 [AGENTS.md](../AGENTS.md)。没写目录的 `.rs` 在 `crates/core/src/`，`.js`、`.css` 在 `crates/core/src/web/assets/`。

## 核心

- 加用户操作：`crates/core/src/command.rs` 和 `system.rs`。
- 加能力：`capability.rs` 和 `builtin/`（应用写文件在 `builtin/save.rs`，能写的类型也在那里）。
- 复制文件：`builtin/copy.rs`（写临时名字、撤销、崩溃后收拾），认磁盘、看剩多少在 `builtin/disk.rs`；移到回收站：`builtin/trash.rs`；校验和：`builtin/checksum.rs`；这台机器的状态：`builtin/sys.rs`。做到哪里、停止在 `progress.rs` 的 `FileWork`，网页在 `files.js`。
- 往网站提交：`builtin/net/send.rs`，同一件事不提交两次在 `sends.rs`，谁能同意在 `approver.rs` 的 `check_send`，批准时逐项列出内容在 `send_items.rs`，清单写的“只能提交什么”在 `limits.rs`（格式、核对、给用户看的话，见 [grants.md](design/grants.md)），“只能读哪些地址”在 `limits/get.rs`（重定向的每一跳在 `builtin/net.rs` 核对），用户选的自动提交几次、多久、什么时候在 `sends.rs` 的 `Terms`。应别的应用的请求提交的：允许了谁在 `approver.rs` 的 `Requester`、`Rule::covers`，收回、改次数在 `switches.rs` 的 `set_through`，编号是谁给的在 `sends.rs` 的 `numbered_by`，卡上“交给它的”在 `handed.rs`。
- 到时刻提醒：`builtin/remind.rs`（定、改、撤销和到时发出都在这里，由 `scheduler.rs` 的 `tick` 调用）。
- 有新文件时运行：`watching.rs`。
- 读邮件、有新邮件时运行：`mail/`（`accounts.rs` 加邮箱、什么时候再试登录，`servers.rs` 各家的服务器，`conn.rs` 连接，`imap.rs` 协议，`letter.rs` 可信的一侧、`child.rs` 子进程里拆信，`private.rs` 认验证码那类，`watch.rs` 看新邮件），能力在 `builtin/mail.rs`，网页在 `mail.js`。假的邮箱：`mail/fake.rs`，界面测试用 `tests/ui/fake_mail.py`。
- 导出备份、分享、看和装应用文件：`app_file.rs`，看和删它保存的数据：`uninstall.rs`，网页在 `saved.js`、`share.js`（分享、收到的）。
- 内容的记录开关、保留时间、删除：`contents.rs`。
- 升级旧格式的数据：`migrate/`（怎么加一步写在 `mod.rs` 开头，到哪一步了由 `told.rs` 告诉外壳，升级前的备份在 `backup.rs`，核对在 `check.rs`），测试数据在 `tests/migrate/`。
- 数据在哪、占多大：`data_place.rs`，网页在 `place.js`。
- 现成的应用：`bundled.rs`（分成哪几类、谁在前、装之前的介绍），小样由 `tests/sample_looks.rs` 照 `apps/<应用>/look.json` 画进 `sample-looks.json`，网页在 `samples.js`；首页搜索在 `home.js`。
- 附带的应用有新版：`bundled_updates.rs`（怎么认、装哪一版），网页在 `samples.js` 的 `update`、`apps.js` 的 `newer`、首页的一行。
- 关于、检查更新：`updates.rs`，网页在 `about.js`，下载在 `download.js`，安卓上在 `phone-update.js` 和外壳的 `Update.kt`；安装包的文件名和网址只在 `version.rs` 里拼。第三方许可证的清单在安装包里，网页从 `/licenses.txt` 取，安卓由 `Page.kt` 给。
- 卸载、清除应用保存的数据：`uninstall.rs`。
- 系统时间不对时怎么办：`clock.rs`。
- 能同时打开多少文件：`open_files.rs`。
- 进度：`progress.rs`，只在内存里，网页在 `progress.js`；写到一半的代码也在这里（`code_progress`、`codeNow`）。

## 权限、审批、约定、密钥

- 权限开关：`switches.rs`。更新时哪些变大了也在那里（`Look::grown`）。
- 可选权限（清单的 `optional`）：`optional.rs`（格式、存下来的、更新时），能不能用在 `approver.rs` 的 `closed`，问在 `broker.rs` 的 `ask_optional` 和 `asking.rs`。它自己运行时有没有，看开关（`ItemNow::later`，运行中以正在用的设置为准），关掉走 `switch_off`；在卡上填设置在 `filling.rs`，网页里填设置的输入框共用 `inputs.js`。
- 审批：`approver.rs`（查规则）、`asking.rs`（询问和待批准）、`unanswered.rs`（没等到答复的，重新运行）、`llm.rs`（含外部命令）。
- 自动同意：`auto_allowed.rs`，网页在 `auto.js`。
- 别的设备：`devices.rs`（认得哪些、每个用户命令要它有什么权限、账本里记是哪一台），它们的请求从 `web/mod.rs` 的 `Web::call_from` 进来，归类的表在 `tests/devices.rs`。
- 看约定：`contract.rs`，由 `capability.rs` 的定义拼出来。两样的网页都在 `permissions.js`。
- 能力的约定（做法见 [capability-contracts.md](design/capability-contracts.md)）：`contract_file.rs`（格式、校验和、`crates/core/catalog/` 里附带的），`contract.rs`（看约定、比不同），`contract_value.rs`（不记账的字段、待批准里逐项显示），由谁来做在 `providers.rs`，和附带的应用一起启用在 `together.rs`（附带哪些在 `bundled.rs`；全在一个事务里）。
- 密钥库：`secrets.rs`；系统的钥匙串在 `keyring/`；网页在 `secret.js`。

## 沙箱和 agent

- 沙箱：`sandbox/`（`mod.rs` 可信的一侧，`child.rs` 子进程里，`engine.rs` 运行 WASM）；WASM 里的 JS 引擎在 `crates/engine`。
- 帮手程序：`helper.rs`。
- 看图片：`picture/`（`mod.rs` 可信的一侧和发给模型前的核对，`child.rs` 子进程里解码，`pdf.rs` 子进程里取出扫描的一页、找出画不准的，`overlay.rs` 把另加的字和公章叠上去，`heic.rs` 要开编译开关 `heic` 才有），读在 `builtin/edit.rs`。
- 类型检查：`checker/`（`mod.rs` 可信的一侧，`child.rs` 子进程里，用 tsrs）。
- agent：`agent.rs`、`mcp.rs`、`os_sandbox/`、`builtin/cmd.rs`、`builtin/changes.rs`（比较和写回）、`builtin/snapshot.rs`、`builtin/repository.rs`（识别 git 仓库），启动 claude 在 `crates/cli/src/agent.rs`。

## 模型和许愿

- 模型：`models.rs`（模型服务、模型配置、用途）、`model_call.rs`（发请求），`model_stream.rs`（边出边收），`model_hints.rs`（选模型时的提示），能力 `llm.ask` 在 `builtin/llm.rs`，试问在 `trial.rs`。使用记录在 `model_usage.rs`（合计、每一次、是哪条记录问的），网页在 `costs.js`。
- 许愿：`wish/mod.rs`，提示词在 `wish/prompt.rs`。接着改（一串、排着的话、旁边能不能直接启用）在 `wish/talk.rs`，比两个版本的界面在 `ui/diff.rs`，换回在 `system.rs` 的 `rollback_to`；网页是 `workbench.js`、`bench.css`。
- 许愿的循环：工具、上限、停下后留着草稿在 `wish/agent.rs`，草稿和按原文换一段在 `wish/draft.rs`，说明书的目录在 `wish/guide.rs`，提示词在 `wish/prompt.rs`；整份写的退路在 `wish/mod.rs` 的 `write`。收发工具调用在 `model_call.rs` 的 `Dialog`、`model_stream.rs`。测试在 `tests/wish/agent.rs`
- 让模型修：`failure.rs`（推测是不是代码的错）、`wish/fix.rs`（材料、核对、证明），网页在 `fix.js`。
- 解释应用：`explain/`（提示词在 `explain/prompt.rs`）。

## 界面

- 网页界面：`web/`（`http.rs` 收发，`mod.rs` 登录和白名单，`assets/` 前端；首页 `home.js`，导航 `nav.js`，来回换页和返回手势 `moves.js`，手机上的拖动 `touch.js`，手机底栏 `bar.js`、玻璃 `glass.js`，弹性的参数只在 `motion.js`，“我的” `me.js`，图标 `icons.js`）。
- 代码的颜色：`code-colors.js` 只算哪几个字是哪一类，`dom.js` 的 `block` 写 `lang` 才用。颜色在 `app.css` 的 `--code-*`，对比度由 `looks/paint.rs` 的测试保证。
- 应用界面：`ui/`（`mod.rs` 画界面和界面操作，`view.rs` 部件的格式和检查，`fit.rs` 太长、太多时怎么办，`walk.rs` 界面的例子，`glance.rs` 首页的要点，`picture.rs` 查权限、取图片），前端在 `web/assets/`（`view.js` 外框和操作，`widgets.js` 部件，`pictures.js` 取图片和看大图，`view.css` 样子）。
- 对话：`llm.ask` 的 `messages`（`model_call.rs` 的 `chat_body`），写到哪里、停止在 `progress.rs` 和 `broker.rs`（停止后哪些不做），网页在 `chat.js`，回答的排版在 `rich.js`。
- 画布：`ui/canvas.rs`（把代码交给网页、启用前试一遍），`ui/canvas_js/`（引擎里先执行的 `prelude.js`、没有浏览器时检查的 `check.js`、给应用看的声明），网页里 `canvas.js` 核对单子并画、`canvas-worker.js` 开引擎，`sound.js` 合成声音；上限在 `canvas.rs`，和网页里 `canvas.js`、`sound.js` 的一致，有测试核对。
- 二维码：`qr.rs`（编成格子、终端里的画法），网页在 `qr.js`。
- 拍照、选照片：表单的字段写 `photo` 的，网页在 `widgets.js`，手机那一头是 `Photos.kt`。
- 从别的 app 分享进来：清单的 `ui.receives` 在 `manifest.rs`（`Receive`），和界面对不对得上在 `ui/walk.rs`；网页在 `give.js`（认出标题和网址、选应用），手机那一头是 `Files.kt` 的 `Received`。
- 替用户放进表单的（分享来的、开着相机时页面被系统收回过的）：`prefill.js`。
- 首页的常用：`home.rs`。
- 外观和固定的应用：`looks/`（可选项在 `mod.rs`，算颜色在 `paint.rs`，现成的在 `presets.rs`，提示词在 `looks/prompt.rs`），网页在 `look.js`，外观页在 `looks.js`；图标和颜色的名字在 `ui/look.rs`。
- 特效：`effects.css`、`effects.js`。

## 设备互联

- 核心一侧：`link/`，各文件管什么写在 `link/mod.rs` 开头，连着哪些设备在 `link/links.rs`；关住网络进程用的过滤器在 `os_sandbox/seccomp.rs`。做法见 [devices.md](design/devices.md)。
- 配对、什么时候开着网络、这一台的名字和私钥：`linking/`；“我的设备”页是 `devices.js`，从照片里认配对码是 `picture/child.rs` 的 `read_codes`（网页经 `/api/scan` 交照片），命令行是 `crates/cli/src/devices.rs`；两个真的常驻进程配对的测试在 `crates/cli/tests/devices.rs`。
- 自己的设备之间签了名的话：签名、核对在 `link/word.rs`，什么时候说、听了算不算数在 `linking/words.rs`；介绍新的一台在 `linking/introduce.rs`，移除了一台告诉别的在 `linking/removal.rs`。
- 把密钥给自己的另一台：`linking/giving.rs`（单子、同意、发值、给过的记录），存进密钥库是 `secrets.rs` 的 `save_given`；网页是 `giving.js`。
- 各台一起知道有什么等着批准：`linking/waiting.rs`，网页是 `elsewhere.js`；弹哪些通知在 `crates/desktop/src/notices.rs`。
- 端口转发：`ports/`（每个文件管什么写在 `ports/mod.rs` 开头，能不能连只在 `ports/list.rs` 的 `given` 和 `ports/place.rs` 里判断），应用的能力是 `builtin/port.rs`；网页是 `ports.js`，命令行是 `crates/cli/src/ports.rs`，附带的应用是 `apps/port-forward/`。做法见 [port-forwarding.md](design/port-forwarding.md)。
- 网络进程、中转的进程：`crates/link/`，各文件管什么写在 `lib.rs` 开头。启动、看着、重启它们的是 `link/keeper.rs`。
- 帮忙连接：开关、名单、流量在 `linking/helping.rs`，网页是 `helping.js`；中转的一侧是 `crates/link/src/server.rs`，挡住猛连的是 `gate.rs`。
- 打开另一台的页面：`web/there.rs`（从那台取、转交、每台一扇门），门怎样把关在 `web/gate.rs`（自己的界面也用它），页面包在 `web/pack.rs`，管安全的头在 `web/http.rs` 的 `Policy`；外层的网页是 `there.js`、`there.css`，从它后退回来由 `return.js` 管。被打开的一侧在 `web/guest.rs`，页面收起做不了的在 `guest.js`。桌面版的放行规则在 `crates/desktop/src/pages.rs`。
- 试验命令：`crates/cli/src/link_try.rs`，模拟的几种网络在 `tests/link/`；浏览器里的测试是 `tests/ui/link.mjs`，不怀好意的页面在 `tests/ui/hostile/`。

## 桌面版、安卓版

- 桌面版：`crates/desktop/src/`（`shell.rs` 总管，`server.rs` 启动 `wishledger`，`pages.rs` 窗口能去哪里，和界面不在时的说明页，样子在 `own.css`，`notices.rs` 弹哪些通知，`linux.rs` 和 `mac.rs` 各管一个系统的托盘、通知、退出等，函数要一样；`once.rs` 只开一个（Mac 用），`received.rs` 读用户打开的应用文件，`autostart.rs` 登录后自动启动（和命令行共用核心的 `autostart.rs`），`packaging/`、`mac/` 打包），它要的消息从核心的 `news.rs` 来。
- 图标：`packaging/icon.py`。
- 安卓版：外壳 `android/`，核心那一头 `crates/cli/src/android.rs`，网页里只有手机才有的在 `phone.js`；网页还用不了时盖着的说明是 `Cover.kt`，打开着另一台设备的窗口是 `Far.kt`，核心给它的在 `web/there.rs` 的 `Windows`；分享出去和别的 app 交来的在 `Files.kt`，拍照和相册在 `Photos.kt`，等页面来取的图片由 `Page.kt` 给；通知弹哪些和桌面版共用 `crates/desktop/src/notices.rs`。
