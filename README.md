# wishledger（暂定名）

用自然语言“许愿”生成应用，并且随时能看清它们**能做什么、做过什么、哪些能撤销**。

- 所有对外操作都经过 broker：送审批、记账，再转交给实现该能力的 actor 执行
- 先做 macOS，之后做 Android
- 现状：命令行（里程碑 1、2，以及询问用户和 LLM）可以试用，只在 Linux 上验证过；没做的见 [docs/status.md](docs/status.md)

## 试用

需要 Rust（在 1.100 上开发）和 C 编译器。运行时不依赖 Node 或 Docker。

```sh
cargo build

# 先在临时目录里试，不碰真实文件：~ 会指向 $WISHLEDGER_HOME
export WISHLEDGER_HOME=$(mktemp -d)
alias wl=$PWD/target/debug/wishledger
mkdir $WISHLEDGER_HOME/Downloads
touch -d '1 hour ago' $WISHLEDGER_HOME/Downloads/{a.jpg,b.dmg,c.txt}

wl install apps/tidy-downloads   # 在终端里会引导你：看权限 → 看计划 → 启用
wl timeline                      # 做过什么
wl run <编号>                    # 展开一次运行
wl undo <编号>                   # 撤销

wl install apps/page-watch
wl settings page-watch url=https://example.com/ "from=Example Domain"
wl next page-watch               # 接着确认、预演、启用
wl trigger page-watch            # 手动触发一次

wl serve                         # 常驻：定时只在它运行时生效；通知打印在这里
```

让某类操作先问你或问 LLM：

```sh
wl rules add ask-user --capability fs.move
wl rules add ask-llm --capability notify --note "只允许和工作有关的"   # 请求内容会发到云端
wl approvals                     # 等你批准的请求
```

- 其他命令见 `wl --help`；加 `--json` 输出 JSON。
- 取消 `WISHLEDGER_HOME` 就是真的个人文件夹。数据默认在 `~/.local/share/wishledger`（Mac：`~/Library/Application Support/wishledger`），可用 `--data-dir` 改。

## 开发

- `crates/core`：全部逻辑，入口 `System::execute(Command)`；`crates/cli`：命令行；`apps/`：样例应用。
- 检查：`cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
- 能力只在 `crates/core/src/capability.rs` 定义。改了之后运行 `UPDATE_GENERATED=1 cargo test -p wishledger-core generated`，更新 `apps/wishledger.d.ts`、`apps/schema.json` 和 `docs/capabilities.md` 的表格。

## 文档

- [docs/decisions.md](docs/decisions.md)：代你做的决定，等你确认
- [docs/status.md](docs/status.md)：还没实现的，和设计不同的

设计见 [docs/design.md](docs/design.md)，用词见 [docs/glossary.md](docs/glossary.md)，具体能力见 [docs/capabilities.md](docs/capabilities.md)。
