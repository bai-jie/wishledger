# wishledger（暂定名）

用自然语言“许愿”生成应用，并且随时能看清它们**能做什么、做过什么、哪些能撤销**。

- 所有对外操作都经过 broker：送审批、记账，再转交给实现该能力的 actor 执行
- 先在 Linux 上做，再搬到 macOS，之后做 Android
- 现状：命令行和网页界面（里程碑 1、2、3、5、6、7，以及 4 的网页界面和 Linux 桌面版）可以试用，只在 Linux 上验证过；没做的见 [docs/status.md](docs/status.md)

> **TODO（正式发布前的清理，“定基线”）**
>
> 开发阶段的数据用迁移升上来（从格式 24 开始，试验中），应用接口不兼容旧的。准备更公开的版本时，要让它不带开发时的遗留：
> 1. 发一个最后的开发版，把数据升到基线格式；说明里写清楚：更旧的数据要先用这一版打开一次；
> 2. 删掉 `crates/core/src/migrate/`、`tests/migrate.rs` 和它的测试数据，再照编译错误删掉只为它写的代码（`upgrading`、`upgrade_backup` 等，外壳里也有），更旧的格式拒绝打开；
> 3. 把应用接口整理一遍再定为第 1 版：清单、能力和它们的参数、应用界面的部件、`crates/core/catalog/` 里的约定，不好的名字改掉，没用的删掉；
> 4. 查一遍文档和代码里只为开发阶段写的话（`grep` “试用版”“开发阶段”“试验中”）；
> 5. 正式发布的安装包从头编译，去掉 `package.yml`、`mac.yml` 里的缓存；
> 6. 从这一版起才承诺兼容，把 [AGENTS.md](AGENTS.md) 里“数据迁移”那条约定改成正式的做法。

## 试用版下载

main 有更新、检查通过后，会自动在 [Releases](../../releases) 发一个试用版（预发布，只留最近 10 个），有 Linux、安卓和 Mac（Apple 芯片）的，Mac 的常常晚一些补上，怎么装写在每版的说明里。先知道：

- 数据格式随时会变。从格式 24（2026-12-29 起的版本）开始，更新后第一次打开会自动升级数据，之前先备份；更旧的打不开，要删掉数据目录，或换一个。升级后不能再用回旧版本，除非换回备份，见 [docs/design.md](docs/design.md) 的“升级数据”。
- 应用会真的移动、改写文件，重要的先备份。

名字如 `dev-2026-12-29-071205-60f1008`，是提交时间（UTC）和提交号，`wishledger --version` 里也有；自己编译的写“自己编译的”。有没有新的，在“我的 → 关于”里点“检查更新”；默认不会自己去看。

## 试用

需要 Rust（在 1.101 上开发）和 C 编译器。运行时不依赖 Node 或 Docker。

```sh
cargo build

# 先在临时目录里试，不碰真实文件：~ 会指向 $WISHLEDGER_HOME
export WISHLEDGER_HOME=$(mktemp -d)
# 用复制出来的一份：直接用 target/ 里的，agent 在本项目里干活时能换掉它
cp target/debug/wishledger $WISHLEDGER_HOME/
alias wl=$WISHLEDGER_HOME/wishledger
mkdir $WISHLEDGER_HOME/Downloads
touch -d '1 hour ago' $WISHLEDGER_HOME/Downloads/{a.jpg,b.dmg,c.txt}

wl ui                            # 在浏览器里打开界面，下面的事都能在里面做；这个窗口要开着
```

也可以用桌面版（下面是 Linux 的，Mac 见“安装（Mac）”）：有自己的窗口，关掉后留在托盘里接着定时运行，有请求等批准时弹出系统通知。

```sh
# 只为了有 WebKitGTK 4.1 的开发包；不用 nix 就自己装（Ubuntu：libwebkit2gtk-4.1-dev）
d=$(mktemp -d); git archive HEAD | tar -x -C $d; nix develop "path:$d#desktop"
cargo build
cargo build --manifest-path crates/desktop/Cargo.toml --target-dir target
cp target/debug/wishledger{,-desktop} $WISHLEDGER_HOME/     # 两个程序要放在一起
$WISHLEDGER_HOME/wishledger-desktop
```

长期用就装安装包，见下面的“安装”。

或者全用命令行（`wl ui` 开着时也可以另开一个终端用）：

```sh
wl install apps/tidy-downloads   # 在终端里会引导你：看权限 → 看计划 → 启用
wl timeline                      # 做过什么
wl run <编号>                    # 展开一次运行
wl undo <编号>                   # 撤销

wl install apps/page-watch
wl settings page-watch url=https://example.com/ "from=Example Domain"
wl next page-watch               # 接着确认、预演、启用
wl trigger page-watch            # 手动触发一次

wl install apps/todo             # 只有界面的应用：看过权限和界面，一步启用；之后在网页界面里打开
wl view todo                     # 命令行里只能看界面的内容（JSON）

wl serve                         # 常驻：定时、看新文件只在它运行时生效；通知打印在这里
```

在界面的“模型”页填一个模型的接口地址和密钥，就能许愿，应用也能用模型。

应用能读文件内容，但只能读你给它选的文件夹。总结笔记的样例（要先设置模型）：

```sh
mkdir $WISHLEDGER_HOME/笔记 && echo "周五前交报告" > $WISHLEDGER_HOME/笔记/周会.md
wl install apps/notes-digest
wl settings notes-digest "folder=~/笔记"   # 引号不能省； 在界面里可以点着选
wl next notes-digest
```

样例“Word 总结”在文件夹里有新的 Word 文件时总结成几句话。读 Word 由附带的“Word 读取”来做，还没装的话会问你要不要一起启用：

```sh
wl install apps/word-digest && wl settings word-digest "folder=~/笔记" && wl next word-digest
```

Excel 和 PDF 也有附带的“Excel 读取”“PDF 读取”，许愿时直接说要读什么就行。扫描成图片的 PDF 没有字可读，但大半是图片的页（另加了页码、公章也行），可以和照片、截图一样交给模型看（如“把收据照片整理成一张账单表”），要选一个能看图片的模型；苹果手机的 HEIC 要先转成 JPEG。

想和模型聊天，用附带的“聊天”（`apps/chat`）；许愿时也可以要“陪我练英语”这样能一句接一句说的应用。

写文件也一样要你选文件夹，只能写几种纯文本，每次写了什么都能看到、能撤销。样例 `apps/quick-notes`（随手记）在文件末尾一行行地加。

界面只在本机、只对打开它的浏览器有效；常驻进程重启后要再运行一次 `wl ui`。浏览器没有自动打开时用 `wl ui --no-open` 得到网址（只能用一次，不要给别人）。

需要密钥（如 API key）的应用，密钥存在密钥库里，应用和账本都看不到它本身：

```sh
wl secrets add api.example.com   # 提示后粘贴；只会发给这个网站
wl settings <应用> key=api-example-com
wl secrets add --address discord.com   # 整个网址都是密钥的（如 webhook）：粘贴完整的网址
wl secrets where                 # 值现在存在哪里
```

有系统的钥匙串（KDE、GNOME、Mac）时，密钥加密存放，主密钥在钥匙串里；没有时存明文，只有你的账号能读，存的时候和界面上都会写明。数据目录不是默认的那个时（像上面这样试用）先存明文，可以用 `wl secrets move keyring` 换过去。没有桌面的机器上，钥匙串弹不出解锁的窗口，用 `wl secrets move file --leave-locked`：以后存明文，已经打开的也变成明文，还没解锁的先加密着留下。

模型：填一个兼容 OpenAI 格式的接口（云端的或本机的），许愿、审批和应用都能用。第一套模型配置就是默认的：

```sh
wl models add-service https://openrouter.ai/api/v1   # 提示后粘贴密钥；默认 24 小时内最多花 1 美元
wl models list openrouter-ai deepseek                # 有哪些模型和价格
wl models add openrouter-ai deepseek/deepseek-v4.1-flash --title 快速 --effort low
wl models limit <模型服务> --unit 人民币 --daily-cost 10   # 花费单位不是美元时；接口只报数字，不报单位
wl models price <模型服务> <模型> 1 2                 # 对方不报告花费时，用单价（每百万词元：输入、输出）估算
wl models try <模型配置>                              # 真的问一句
wl models use app:page-watch <模型配置>               # 给某个应用、用途、许愿（wish）、审批（approval）或解释应用（explain）单独选
wl models compare <请求编号> <模型配置…>             # 换个模型试试：用同样的输入再问，和原来的回答比较
wl models adopt <请求编号> <试问编号>                # 以后就用试过的这一套
wl models                                            # 看用在哪里、花了多少
```

许愿：用一句话让模型写应用（没有设置模型时用本机已登录的 `claude`；用 DeepSeek 的便宜模型试过，每次不到 1 美分）：

```sh
wl wish "每天早上 9 点提醒我看日历"        # 需求会发给模型；做好后引导你确认，不会自己启用
wl wish --app tidy-downloads "把 PDF 也移到“文档”"
wl fix <运行>                              # 让模型修一次失败的运行：先说原因和会发什么；结果不对的后面写明哪里不对
wl changes <应用> 1 2                        # 两个版本的代码和清单差在哪里
wl wish --app tidy-downloads               # 不写需求会问你，也可以从标准输入给
wl wishes                                  # 进度和历史；wl wish --cancel <编号> 取消
wl source tidy-downloads                   # 看清单、源码和例子
```

解释：看不懂应用的代码时，让模型用日常的话说明（界面里在应用页点“解释它”，能和代码对照着看）：

```sh
wl explain tidy-downloads                          # 清单和代码会发给模型；解释过的再看不花钱
wl explain tidy-downloads "它会删除文件吗？"
wl explain tidy-downloads "这里在做什么？" --lines 35-51
```

账本里的内容（界面里在“动态”、许愿的页面和“我的 → 记录”）：

```sh
wl contents                                      # 保留多久、占了多少
wl contents keep --days never --max-mb 1024      # 不按时间清理，总量最多 1 GB
wl contents record on --app page-digest          # 记录这个应用发给模型的完整内容；许愿和解释应用的用 --wish
wl contents wish <编号>                          # 看一次许愿每次发出去的和模型写的
wl contents delete --run <编号>                  # 删除内容，留下记录；也可以 --request、--wish、--explanations，或 --app、--days、--all
```

卸载和清除数据（界面里在应用页最下面；先说明会怎样再确认，都不能恢复）：

```sh
wl uninstall tidy-downloads              # 做过的事还在“动态”里，也还能撤销；--contents 把记录里的内容也一起删
wl clear-data page-watch                 # 只清除应用保存的数据
wl data list page-watch                  # 它保存了哪些；data show 看内容，data remove 只删几条
wl export-app page-watch 网页.wishledger  # 备份代码、设置和数据（不含密钥和选过的文件夹）；以后 wl install 网页.wishledger 装回来
wl apps --uninstalled                    # 卸载过的
```

把应用发给别人（界面里在应用页的“⋯”里）。文件里没有保存的数据和设置，发出去之前自己看一遍：

```sh
wl share page-watch                      # 做成一个文件；--with url 带上这项设置现在的值
wl check 收到的.wishledger               # 只看里面有什么，不装、不运行；要装用 wl install
```

让某类操作先问你或问模型：

```sh
wl permissions tidy-downloads --set fs.move:@folder ask   # 收紧它的一条权限：每次问我；deny 不允许，allow 放回
wl permissions 某个应用 --optional 哪一组 ask              # 收回用到时给过的权限；deny 是不给、也不再问
wl auto                      # 现在哪些情况不问你就会做，什么时候同意的、怎样收回
wl contracts show fs.move                                 # 看约定：交出去什么、拿回来什么、哪些不记账
wl contracts add <应用目录> docx.text@1                    # 写应用时：放一份约定和它的类型声明，要请求或实现它
wl providers                                              # 别的应用实现的能力由谁来做；choose 换一个
wl rules add ask-user --capability fs.move
wl rules add ask-model --capability notify --note "只允许和工作有关的"   # 请求内容会发到云端
wl approvals                     # 等你批准的请求
wl unanswered                    # 没等到你答复的；可以批准并重新运行一次
```

让 claude 在一个目录里干活（界面里能批准和查看，但要在终端里启动；只支持 Linux；先看 [status.md](docs/status.md) 里的不足）：

```sh
wl agent ~/proj -- 把测试补全     # 执行命令会逐条问你
wl undo <编号>                    # 撤销它的全部改动
wl mcp ~/proj                     # 给别的 agent 用的 MCP server；要先运行 wl serve 才能批准命令
```

- 其他命令见 `wl --help`；加 `--json` 输出 JSON。
- wishledger 自己的程序不能在 agent 的工作目录里，否则会拒绝启动。长期用就复制到固定的地方，如 `~/.local/bin/`；更新后要重新复制，并重启常驻进程。
- 取消 `WISHLEDGER_HOME` 就是真的个人文件夹。数据默认在 `~/.local/share/wishledger`（Mac：`~/Library/Application Support/wishledger`），可用 `--data-dir` 改。

### 安装（Linux）

桌面版（`wishledger-desktop`）启动同一个目录里的 `wishledger`，两个要一起装；要系统里有 WebKitGTK 4.1，其他都不用另装。下载试用版，或自己打包：

```sh
# Ubuntu 22.04、Debian 12 或更新的；包只能装到和打包的系统一样新或更新的系统上
sudo apt install libwebkit2gtk-4.1-dev dpkg-dev
cargo build --release -p wishledger
cargo build --release --manifest-path crates/desktop/Cargo.toml --target-dir target
crates/desktop/packaging/linux.sh target/release dist     # 得到 deb 和 tar.gz
sudo apt install ./dist/wishledger_*.deb

# 别的发行版：解开到 ~/.local（它的 bin 要在 PATH 里）
tar -xzf dist/wishledger-*.tar.gz -C ~/.local --strip-components=1
update-mime-database ~/.local/share/mime; update-desktop-database ~/.local/share/applications   # 双击 .wishledger 文件就用它打开
```

登录后自动启动只认固定的地方：谁都能写的目录（如 `/tmp`）和 agent 用过的工作目录里的程序不行，所以上面“试用”里的那份设不了。

登录后自动启动，默认都不开，两种选一种：

- 用桌面版：托盘菜单里点“登录后自动启动”，以后登录时只出现托盘图标，不打开窗口。没有托盘的桌面上，在关窗口时的询问框里勾，登录后窗口是最小化的。命令行里是 `wishledger-desktop --autostart on`（或 `off`）。
- 只用命令行：`wishledger autostart on`（或 `off`），由 systemd 在登录后启动常驻进程。它用的是运行这个命令时的 `PATH`，之后装了 `claude` 等找不到时再运行一次 `on`。

卸载安装包不会删你的数据。数据在哪、占多大、还有什么会留下，在“我的 → 数据在哪”里看，或运行 `wishledger place`。要全部删掉：先用上面的命令关掉自动启动，退出桌面版，再卸载，最后删 `~/.local/share/wishledger`。已经先卸载了的，自己删 `~/.config/autostart/wishledger-desktop*.desktop` 和 `~/.config/systemd/user/wishledger*.service`；留着也不会启动什么。应用动过的文件不受影响，但以后不能再撤销。

密钥用钥匙串加密时，钥匙串里还有一条主密钥，不会自动删：在 KWalletManager 或“密码和密钥”里搜 `wishledger` 删掉。它只能解开 wishledger 自己存的密钥；数据目录还要用（或有备份）就别删。

### 在 VPS 上帮其他设备互相连接

设备不在同一个 Wi-Fi 下时，要有一台有公网地址的帮忙（[docs/devices.md](docs/devices.md)）。只用到 `wishledger` 这一个程序，不用管理员：

```sh
wishledger autostart on            # 常驻进程由 systemd 启动
loginctl enable-linger             # 退出登录以后也接着运行
wishledger relay on --address <公网 IP 或域名>
# 在云服务商的网页上（安全组、防火墙规则）放行 7443 端口，TCP 和 UDP 都要
wishledger devices pair            # 每台设备配对一次，都选“我的设备”
wishledger relay status            # 连着几台、转了多少
```

### 安装（Mac）

要 macOS 14 或更新。**还没有在 Mac 上试过。** 装好 Rust 和 Xcode 命令行工具（`xcode-select --install`），在 Mac 上编译、打包；或下载试用版（只有 Apple 芯片的，Intel 的要自己编译）：

```sh
cargo build --release -p wishledger
cargo build --release --manifest-path crates/desktop/Cargo.toml --target-dir target
crates/desktop/mac/bundle.sh target/release dist     # 得到 dist/wishledger.app
```

把 `wishledger.app` 移到“应用程序”再打开。命令行程序也在里面：`/Applications/wishledger.app/Contents/MacOS/wishledger`。

没有正式签名。自己编译的能直接打开；下载的第一次打开会被系统拦下，到“系统设置 → 隐私与安全性”，在下面点“仍要打开”。或者在终端里去掉下载标记：`xattr -dr com.apple.quarantine /Applications/wishledger.app`。只对你信得过的来源这样做。

关掉窗口后它还在 Dock 和菜单栏里，应用接着定时运行；Cmd+Q 才是退出。登录后自动启动在菜单栏图标的菜单里打开，默认不开。

把应用移到废纸篓不会删数据。会留下什么也在“我的 → 数据在哪”里。要全部删掉：先在菜单里关掉自动启动，Cmd+Q 退出，再删应用、`~/Library/Application Support/` 里的 `wishledger` 和 `wishledger-desktop`，和“钥匙串访问”里名为 `wishledger` 的那条。忘了关自动启动的，再删 `~/Library/LaunchAgents/io.github.wishledger.wishledger*.plist`。

要发给别人直接能打开，还需要（都没做）：

- Apple 开发者账号和 Developer ID Application 证书；用它先签 `Contents/MacOS/wishledger`，再签整个 `.app`，带上 `--options runtime --timestamp`。
- `wishledger` 的 entitlement 里允许 `com.apple.security.cs.allow-unsigned-executable-memory`：应用沙箱里的 WASM 是运行时编译的，见 [status.md](docs/status.md)。
- 用 `xcrun notarytool submit --wait` 公证，再 `xcrun stapler staple`，然后打包。

### NixOS 或装了 nix 的系统

```sh
src=https://github.com/<所有者>/<仓库>/archive/main.tar.gz      # 照这个仓库的网址填
nix run $src -- ui          # 不安装，直接试；先按上面设好 WISHLEDGER_HOME
nix profile install $src    # 装到自己的 profile
nix profile install $src#desktop    # 桌面版，带着命令行程序，不用再装上面那个
nix develop $src            # 带好 Rust 等工具的开发环境
```

不能写 `github:<所有者>/<仓库>`，在仓库里也不能直接 `nix build`：这个仓库是 git 的 SHA-256 格式，nix 要到 2.37（还没发布）才读得了。要用自己改过的代码，先提交，再导出一份：`d=$(mktemp -d); git archive HEAD | tar -x -C $d`，然后 `nix build path:$d`、`nix develop "path:$d#desktop"`。不要在编译过的目录里写 `path:.`，会把几 GB 的 `target` 也复制进 `/nix/store`。用 flake 管理系统时，把上面的网址加进 inputs，再把 `inputs.wishledger.packages.${pkgs.stdenv.hostPlatform.system}.default`（桌面版是 `.desktop`）加进 `environment.systemPackages`。CI 产物里的 Linux 程序在 NixOS 上不能直接运行。

## 开发

- `crates/core`：全部逻辑，入口 `System::execute(Command)`；`crates/cli`：命令行；`crates/desktop`：桌面版，单独一个工作区；`android/`：安卓版的外壳；`crates/engine`：应用沙箱里的 JS 引擎，单独编译成 WASM；`crates/link`：设备互联的网络进程，里面是 iroh，怎么试见 `tests/link/README.md`；`apps/`：样例应用。
- 检查：`cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
- 测试联网的应用：调试版（不含发布的程序）认 `WISHLEDGER_TEST_SITE=127.0.0.1:端口`，应用要去的网站全都换成本机这个假的，`tests/ui/run.py` 用它。
- 试“过了几天会怎样”：调试版认 `WISHLEDGER_TEST_DAYS_AHEAD=天数`，程序的时间快这么多天，系统时间不动。
- 崩溃时默认不留核心转储，里面可能有密钥和用户的内容。要查崩溃就用 `WISHLEDGER_CORE_DUMPS=1` 启动，用完删掉转储；沙箱里仍然不留。
- 推送到 `main` 或开 PR 时，GitHub Actions 在 Linux（`ci.yml`）和 macOS（`mac.yml`，机器常常要等，所以分开）上跑同样的检查；PR 的还会构建 release 版（Linux x64、macOS arm64，未签名），在那次运行页面的 Artifacts 里下载，保留 14 天。`main` 的打包成试用版，见下面。界面的端到端测试不在里面。`nix.yml` 只在相关文件变动时构建 flake，并在 NixOS 虚拟机里试一遍（`tests/nix/smoke.sh`）。
- 界面：服务在 `crates/core/src/web/`，前端在它的 `assets/`（原生 ES 模块，没有构建步骤，编译时内嵌）。改了要重新 `cargo build`。`home.js` 首页，`nav.js` 导航，`me.js`“我的”，`place.js`“数据在哪”，`appbar.js` 打开应用时顶上的一条，`widgets.js` 应用界面的部件，`canvas.js` 其中的画布；样子在 `app.css`（颜色、字号等变量）、`shell.css`、`view.css` 和 `effects.css`（特效，可以整个关掉）。
- 桌面版：检查和测试要在 nix 的 `desktop` 开发环境里（见“试用”），命令加上 `--manifest-path crates/desktop/Cargo.toml --target-dir target`；CI 是 `desktop.yml`（Linux 和 Mac）；打包是 `crates/desktop/packaging/linux.sh` 和 `flake.nix` 的 `desktop`，Mac 是 `crates/desktop/mac/bundle.sh`，由 `package.yml`、`mac.yml` 试一遍（发试用版时，或手动运行 `package.yml`）。它和 `wishledger` 之间传什么在 `crates/cli/src/desktop.rs`。窗口、任务栏和通知的图标来自 `wishledger-desktop.desktop`，要看就把它和 `icons/icon.png`（改名 `wishledger-desktop.png`）放进 `~/.local/share` 的 `applications/`、`icons/hicolor/256x256/apps/`。
- 安卓版：外壳在 `android/`（Kotlin，不用 Gradle），和核心之间传什么写在 `crates/cli/src/android.rs`，做法见 [docs/android.md](docs/android.md)。先用 NDK（API 33）编译 `cargo build -p wishledger --target aarch64-linux-android`，再用 `android/build.sh arm64-v8a=…` 打安装包，要的工具见脚本开头。平时编译别的部分不需要这些。
- 去哪里检查更新：编译时的环境变量 `WISHLEDGER_REPO`（`package.yml` 和 `.github/actions/package-macos` 给的），和发布的名字 `WISHLEDGER_BUILD` 都有才会检查。
- 试用版：`release.yml` 在 `main` 的 CI 结束后运行，用 `package.yml` 打包 Linux 和安卓的；Mac 的由 `mac.yml` 检查通过后在同一台机器上打好，它结束后 `release.yml` 再运行一次，取来补上，两边先后都行；该不该发、说明怎么写、清理哪些旧的都在 `packaging/dev_release.py`。只改了文档的不发。某一版缺 Mac 的包时，在 GitHub 上重跑那个提交的 Mac 检查，成功后会自动补进那一版并改好说明；只能补还留着的版本，要在 30 天内重跑。
- 换图标：改 `packaging/icon.py` 开头的“图形”，再运行 `python3 packaging/icon.py`（要 Pillow），网页、安卓、桌面版的图标一起换；不要直接改生成的文件，测试会核对。
- 许可证：各安装包里的 `THIRD-PARTY-LICENSES.txt` 由 `packaging/licenses.py` 在打包时生成；新的依赖许可证不认识或缺原文时会失败，照它说的补。
- 展示页：`python3 tests/ui/showcase.py`，打开它给的网址，不用编译、不启动常驻进程，就能看每个界面的各种状态（换宽度、深浅色；网址 `#状态编号` 直接指到一个状态），改了前端刷新就行。`--shots 输出目录` 给全部状态截图、拼成一张，并列出脚本错误、横向溢出和不合布局约定的地方（见 `docs/interaction.md` 的“布局”），约一分钟，要 Docker；再加 `--frames` 就不截图，改量滚动、换页每帧要多久；加 `--cost` 是量手机宽度、处理器放慢时，滚动、换页、拖动的每一帧做了多少事，用来和改之前比。示意数据在 `tests/ui/showcase/states/`，由 `cargo test` 核对没有过时。
- 改了许愿的提示词或部件，想知道做出来的界面好不好看：`tests/ui/looks.py`，同样几句愿望用新旧两个程序各做一遍，截图并排放，会花模型的钱。
- 界面的端到端测试要 Docker 和带 chromium、puppeteer-core 的镜像，不在 `cargo test` 里：`cargo build && python3 tests/ui/run.py [输出目录]`，分成几份同时跑，约 5 分钟，都花在真的等批准过期上（`UI_FAST=1` 跳过）；内存不够时一份接一份，约 14 分钟。`UI_PART=许愿` 只跑一份。加了一步，要放进 `e2e.mjs` 末尾 `PARTS` 的某一份里，没跑到的会报失败。说明见脚本开头。`UI_BROWSER=webkit`（或 `firefox`）用别的浏览器走同一遍，`showcase.py --shots` 也认；要先按 `tests/ui/browsers.Containerfile` 开头的命令做一个镜像。改了样式、焦点、滚动或很长的内容，三种都跑一遍。
- 改了 `crates/engine` 要运行 `crates/engine/build.sh`，把新的 `engine.wasm` 一起提交（要 rustup，会下载约 100 MB 的 wasi-sdk）；平时构建不需要。`engine.yml` 会重新编译一遍，核对提交的文件逐字节相同。
- 类型检查用 tsrs（TypeScript 7 的 Rust 移植）。升级时各个 `tsrs_*` 一起改，并从 `tsrs_core` 的包里重新复制 `crates/core/licenses/tsrs/`。
- “PDF 读取”里的中文编码表：Adobe-GB1 的编号整理自 Adobe 的 [cmap-resources](https://github.com/adobe-type-tools/cmap-resources)（`UniGB-UTF16-H`、`GBK-EUC-H`，BSD-3-Clause，许可证在 `crates/core/licenses/adobe-cmap/`），GB 2312 和 GBK 的字是照国家标准排的。不要用 poppler-data 的 `cidToUnicode`，那是 GPL 的。
- 能力只在 `crates/core/src/capability.rs` 定义。改了之后运行 `UPDATE_GENERATED=1 cargo test -p wishledger-core generated`，更新 `apps/wishledger.d.ts`、`apps/schema.json` 和 `docs/capabilities.md` 的表格。
- “现成的应用”里的小样：编的数据在 `apps/<应用>/look.json`，用上面那条命令画进 `crates/core/src/web/assets/sample-looks.json`；附带的应用改了界面也要重画，测试会核对。用画布的没有 `look.json`，照样子画在 `samples.js`。新加附带的应用，要在 `bundled.rs` 的 `SHELVES` 里放进一类。

## 文档

- [docs/decisions.md](docs/decisions.md)：代你做的决定，等你确认
- [docs/status.md](docs/status.md)：还没实现的，和设计不同的

设计见 [docs/design.md](docs/design.md)，用词见 [docs/glossary.md](docs/glossary.md)，具体能力见 [docs/capabilities.md](docs/capabilities.md)。
