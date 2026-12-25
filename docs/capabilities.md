# 能力文档

列出具体有哪些 actor、它们实现哪些能力、会发出哪些事件。概念的含义见 [glossary.md](glossary.md)。

两张表由 `crates/core/src/capability.rs` 生成，不要手改（更新方法见 README）。完整的类型声明见 `apps/wishledger.d.ts`。

## 约定

- 同一种资源的能力都由同一个 actor 实现，如 `fs.*` 都由 `fs/main` 实现。
- 会改变外部状态的能力必须支持预演；标为可撤销的必须支持撤销。
- 清单里 `permissions` 的键就是能力名；`state.get` 和 `state.set` 共用一个 `state`。
- 预演时，只读的和 `net.get` 真的执行，其余只返回预计结果。
- 回复统一分为成功（带下表的内容）和失败（带错误类型和说明）。

## 能力

以下都由内置 actor 实现。

<!-- 生成:能力 -->
| 能力 | 实现它的 actor | 请求 | 回复 | 权限范围 | 可撤销 | 里程碑 |
|---|---|---|---|---|---|---|
| `approval.decide` | `approval/main` | 待审批的请求及其预演结果 | 允许 / 拒绝，依据 | 只有 broker 能请求 | 无需 | 1 |
| `approval.ask_llm` | `approval/llm` | 同上 | 允许 / 拒绝 / 拿不准，理由、模型 | 只有 `approval/main` 能请求 | 无需 | 5 |
| `approval.ask_user` | `approval/user` | 同上 | 允许 / 拒绝 / 没有答复，说明 | 只有 `approval/main` 能请求 | 无需 | 5 |
| `fs.list` | `fs/main` | `dir`：目录，绝对路径或以 `~/` 开头 | `entries`：每一项的名称、类型、大小、修改时间<br>`skipped`：名称不是有效 UTF-8 而没有列出的项数 | 目录 | 无需（只读） | 1 |
| `fs.move` | `fs/main` | `from`：原路径（只能是普通文件）<br>`to`：目标路径（含文件名）；已存在时失败，不覆盖 | `to`：实际目标路径<br>`created_dirs`：新建的目录 | 目录 | 是 | 1 |
| `time.now` | `time/main` | 无 | `unix_ms`：毫秒时间戳<br>`iso`：带时区的 ISO 8601 时间<br>`local`：本地时间的各部分 | 无需权限 | 无需（只读） | 1 |
| `random.bytes` | `random/main` | `length`：字节数（1～1024） | `bytes`：随机字节（每项 0～255） | 无需权限 | 无需（只读） | 1 |
| `notify` | `notify/main` | `title`：标题<br>`body`：正文 | `delivered`：是否已交给系统 | 开 / 关 | 否 | 1 |
| `event.emit` | `event/main` | `type`：事件类型，必须以“应用 ID.”开头<br>`payload`：内容，任意 JSON | 无 | 事件类型 | 否 | 2 |
| `net.get` | `net/main` | `url`：网址，只支持 `https://` | `status`：状态码（非 2xx 也算成功的回复，由应用判断）<br>`url`：重定向后的最终网址<br>`content_type`：Content-Type<br>`body`：正文，按声明的字符集转成文本 | 域名 | 否 | 2 |
| `state.get` | `state/main` | `key`：键 | `value`：值，没有时为 null | 只限本应用的数据 | 无需（只读） | 2 |
| `state.set` | `state/main` | `key`：键<br>`value`：值，任意 JSON；null 表示删除 | 无 | 只限本应用的数据 | 是 | 2 |
<!-- /生成 -->

- 审批的流程见 [design.md](design.md) 的“审批”。
- `notify` 目前只打印到命令行，做 Mac 界面时再接系统通知。
- `net.get` 只支持 `https` 默认端口，拒绝非公网地址；每次重定向都重新送审。正文上限 2 MB，总时长 20 秒。
- `fs.*` 不能访问系统自己的数据目录。`fs.move` 只移动普通文件，不移动目录和符号链接，不支持跨文件系统。
- `event.emit` 只能发出以自己的应用 ID 开头的事件，防止冒充；一次运行最多 100 个。
- 请求的参数最大 4 MB、最多嵌套 64 层。
- `fs.move` 不覆盖已有文件，要用系统的原子操作保证，不能先检查再移动；目标目录不存在时自动创建并记账，撤销时若目录已空则一并删除。

## 事件

<!-- 生成:事件 -->
| 事件类型 | 发出它的 actor | 内容 | 里程碑 |
|---|---|---|---|
| `manual` | `manual/main` | `app`：用户手动触发了哪个应用 | 1 |
| `timer` | `time/main` | `scheduled_ms`：预定时间（毫秒时间戳）<br>`actual_ms`：实际时间（毫秒时间戳）<br>`missed`：之前错过、合并到这一次的次数 | 2 |
| `<应用 ID>.<名字>` | `event/main`（代应用发出） | 由应用决定，任意 JSON | 2 |
| `fs.added` | `fs/main` | 新文件的路径 | 以后（未实现） |
<!-- /生成 -->
