# 能力文档

列出具体有哪些 actor、它们实现哪些能力、会发出哪些事件。概念的含义见 [glossary.md](../glossary.md)。

两张表由 `crates/core/src/capability.rs` 生成，不要手改（更新方法见 README）。完整的类型声明见 `apps/wishledger.d.ts`。

## 约定

- 同一种资源的能力都由同一个 actor 实现，如 `fs.*` 都由 `fs/main` 实现。
- 会改变外部状态的能力必须支持预演；标为可撤销的必须支持撤销。
- 清单里 `permissions` 的键就是能力名；`state.get` 和 `state.set` 共用一个 `state`，`port.*` 共用 `port`。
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
| `fs.list` | `fs/main` | `dir`：目录，绝对路径或以 `~/` 开头 | `entries`：每一项的名称、类型、大小、修改时间<br>`skipped`：名称不是有效 UTF-8 而没有列出的项数<br>`hidden`：因为隐藏或私密（名称以 `.` 开头、像私钥、系统目录等）而没有列出的项数 | 目录 | 无需（只读） | 1 |
| `fs.move` | `fs/main` | `from`：原路径（只能是普通文件）<br>`to`：目标路径（含文件名）；已存在时失败，不覆盖。扩展名要和原来的一样 | `to`：实际目标路径<br>`created_dirs`：新建的目录 | 目录 | 是 | 1 |
| `fs.copy` | `fs/main` | `from`：原来的文件（只能是普通文件），不会动它<br>`to`：复制到哪里（含文件名），可以在另一个磁盘上；已存在时失败，不覆盖。扩展名要和原来的一样 | `to`：实际目标路径<br>`size`：大小（字节）<br>`modified_ms`：原来的文件的修改时间（毫秒时间戳），副本的也一样<br>`created_dirs`：新建的目录 | 目录 | 是 | — |
| `fs.trash` | `fs/main` | `path`：要移走的文件（只能是普通文件），绝对路径或以 `~/` 开头 | `size`：大小（字节）。用户清空回收站以后才会真的腾出来 | 目录 | 是 | — |
| `fs.checksum` | `fs/main` | `path`：文件（只能是普通文件，多大都行），绝对路径或以 `~/` 开头 | `sha256`：SHA-256，64 个小写的十六进制字符；相同就是内容完全一样<br>`size`：大小（字节）<br>`modified_ms`：算的时候的修改时间（毫秒时间戳）；和以后列出来的不同，就是又变了，要重新算 | 目录 | 无需（只读） | — |
| `fs.read` | `fs/main` | `path`：文件，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有<br>`first_line`：从第几行开始（从 1 数），默认从头<br>`lines`：最多读几行；不写时应用读到底，agent 读 2000 行<br>`encoding`：文件的编码。一般不写，自动认；知道是哪种、自动又认不准时才写。`gbk` 含 GB2312、GB18030。只有应用能写 | `content`：内容，已转成 UTF-8（账本里只记校验和）<br>`total_lines`：文件共有几行<br>`encoding`：按什么编码读的 | 目录 | 无需（只读） | 5 |
| `fs.read_raw` | `fs/main` | `path`：文件，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有 | `data`：原样的内容，用标准的 base64 写（账本里只记校验和）<br>`size`：大小（字节） | 目录 | 无需（只读） | — |
| `fs.read_image` | `fs/main` | `path`：图片，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有。能读 JPEG、PNG、WebP、GIF（只取第一帧），和 PDF 里扫描的页<br>`page`：只用于 PDF，也必须写：看第几页，第一页是 1。这一页要大半是图片；另外的字、图形、公章、批注照原样叠上，叠不全的写在回复的 `not_drawn` 里。取不准的会失败（`unsupported`）并说明原因 | `data`：缩小后的 JPEG，长边最多 1600，已经摆正，不带拍摄位置等信息；用标准的 base64 写（账本里只记校验和）。直接放进 `llm.ask` 的 `images`<br>`width`：缩小后的宽<br>`height`：缩小后的高<br>`original_width`：原来的宽<br>`original_height`：原来的高<br>`page_count`：是 PDF 时，一共几页<br>`not_drawn`：只有 PDF 的页才可能有：这一页有哪些内容没有画出来，用中文写好的一句话。有它就说明图片不全，要告诉用户 | 目录 | 无需（只读） | — |
| `fs.create` | `fs/main` | `path`：新文件，绝对路径或以 `~/` 开头；上级目录不存在就一起新建。已经有同名的就失败（`already_exists`）<br>`content`：内容 | `path`：实际路径<br>`created`：是否新建 | 目录 | 是 | 6 |
| `fs.append` | `fs/main` | `path`：文件；不存在就新建，连同上级目录<br>`content`：加在末尾的内容。原来最后一行没有换行时，先补上换行 | `path`：实际路径<br>`created`：是否新建 | 目录 | 是 | 6 |
| `fs.replace` | `fs/main` | `path`：文件；不存在就新建，连同上级目录<br>`content`：完整的新内容；原来的内容全部换掉 | `path`：实际路径<br>`created`：是否新建 | 目录 | 是 | 6 |
| `fs.write` | `fs/main` | `path`：文件；不存在就新建，连同上级目录<br>`content`：完整的新内容 | `path`：实际路径<br>`created`：是否新建<br>`diff`：文本改动 | 工作目录；只有 agent 能请求 | 是 | 5 |
| `fs.edit` | `fs/main` | `path`：文件<br>`old_text`：要换掉的原文，必须和文件里的完全一致，而且只出现一次<br>`new_text`：换成什么<br>`replace_all`：换掉每一处 | `path`：实际路径<br>`created`：是否新建<br>`diff`：文本改动 | 工作目录；只有 agent 能请求 | 是 | 5 |
| `cmd.run` | `cmd/main` | `command`：交给 `/bin/sh -c` 的命令<br>`dir`：在哪个目录执行，默认是工作目录<br>`timeout_seconds`：超时秒数，默认 120，最多 1800 | `exit_code`：退出码；被中止时没有<br>`stopped`：被中止的原因：超时、内存等<br>`stdout`：标准输出，最多 256 KB<br>`stderr`：标准错误，最多 256 KB<br>`truncated`：输出太长，丢掉了后面的<br>`changes_total`：实际改了几处<br>`changes`：实际改动，最多列 200 处<br>`not_undoable_total`：几处不能撤销<br>`not_undoable`：旧内容太大没有保存、不能撤销的，最多列 200 处<br>`blocked_total`：几处改动没有写回<br>`blocked`：没有写回的改动和原因，最多列 200 处<br>`diff`：文本改动 | 工作目录；只有 agent 能请求 | 是 | 5 |
| `sys.info` | `sys/main` | `folders`：还要看哪些文件夹所在的磁盘；只能写用户在这个应用的设置里选的文件夹 | `system`：系统盘；手机上没有这一项<br>`home`：个人文件夹所在的磁盘。常常就是系统盘，看 `id`<br>`folders`：和 `folders` 一一对应；文件夹不在（磁盘没有接上）的是 null<br>`memory`：内存；取不到时没有<br>`load`：负载：平均有几件事在等 CPU，比 `cpus` 大就是忙不过来；取不到时没有<br>`cpus`：CPU 有几个核<br>`uptime_s`：开机多久了（秒）；取不到时没有<br>`battery`：电池；没有电池、取不到时没有 | 开 / 关 | 无需（只读） | — |
| `time.now` | `time/main` | 无 | `unix_ms`：毫秒时间戳<br>`iso`：带时区的 ISO 8601 时间，精确到秒，如 2026-01-15T10:00:00+08:00<br>`local`：本地时间的各部分 | 无需权限 | 无需（只读） | 1 |
| `random.bytes` | `random/main` | `length`：字节数（1～1024） | `bytes`：随机字节（每项 0～255） | 无需权限 | 无需（只读） | 1 |
| `notify` | `notify/main` | `title`：标题<br>`body`：正文 | `delivered`：是否已交给系统 | 开 / 关 | 否 | 1 |
| `remind.set` | `remind/main` | `id`：编号，由应用起，如 `todo/12`；同一个编号再定一次就是改<br>`at`：当地时间，如 `2026-01-15 08:30`，要到秒就写 `2026-01-15 08:30:15`；必须在现在以后<br>`daily`：以后每天这个时刻都提醒；`at` 是第一次，已经过了就从下一个这个时刻开始<br>`title`：标题<br>`body`：正文 | 无 | 开 / 关 | 是 | 7 之后 |
| `remind.cancel` | `remind/main` | `id`：定的时候用的编号；没有这个提醒也算成功 | 无 | 开 / 关 | 是 | 7 之后 |
| `port.list` | `port/main` | 无 | `devices`：配对过的设备。只列出这个应用能用的端口；没有给的，`ports` 是空的<br>`shared`：打开的端口，这台设备上别的程序、别的用户也能连；为假时只有用户自己的程序能连 | 哪台设备的哪个端口，由用户在设置里选；或都可以 | 无需（只读） | 7 之后 |
| `port.open` | `port/main` | `port`：`port.list` 里的 `port`，或“端口”类型的设置的值 | `address`：填进要连的程序里的地址，如 127.0.0.1:18080 | 哪台设备的哪个端口，由用户在设置里选；或都可以 | 否 | 7 之后 |
| `port.close` | `port/main` | `port`：和 `port.open` 的一样 | 无 | 哪台设备的哪个端口，由用户在设置里选；或都可以 | 否 | 7 之后 |
| `event.emit` | `event/main` | `type`：事件类型，必须以“应用 ID.”开头<br>`payload`：内容，任意 JSON | 无 | 事件类型 | 否 | 2 |
| `net.get` | `net/main` | `url`：网址，只支持 `https://`<br>`secret`：要带上的密钥：直接写“密钥”类型设置的值；放在哪里由清单的 `send_as` 决定 | `status`：状态码（非 2xx 也算成功的回复，由应用判断）<br>`url`：重定向后的最终网址<br>`content_type`：Content-Type<br>`body`：正文，按声明的字符集转成文本 | 域名 | 否 | 2 |
| `net.send` | `net/main` | `url`：网址，只支持 `https://`；网站要写在清单里。网址本身是密钥的（`send_as` 是 `url`）不写，只写 `secret`<br>`method`：POST、PUT、PATCH 或 DELETE；DELETE 不能带正文<br>`json`：正文是 JSON。`json`、`form`、`text` 最多写一个，不超过 100 KB<br>`form`：正文是表单（application/x-www-form-urlencoded）<br>`text`：正文是纯文字<br>`secret`：要带上的密钥：直接写“密钥”类型设置的值；放在哪里由清单的 `send_as` 决定<br>`headers`：服务要求的请求头，只能是 Accept、Notion-Version、X-GitHub-Api-Version、Api-Version、X-Api-Version、Stripe-Version；Content-Type 由正文的格式决定<br>`once`：这件事的固定编号，如 "2026-12-29 的待办"：同一个网址、同一个编号只提交一次，以后的运行也算，内容改了也不再提交。会给服务带上 Idempotency-Key<br>`accepted_if`：有的服务没有收下也回 200，只在正文里说：写收下时正文（JSON）最外层这几项是什么，如 `{ code: 0 }`。不一样的算没有提交成，同一个 `once` 以后还能再来；要不要报错仍由应用看 `body` 决定 | `status`：状态码（非 2xx 也算成功的回复，由应用判断）<br>`result`：sent：提交了；already_sent：以前提交过一样的，这次没有提交，内容是那次的回复（可能已经清理，`body` 就是空的）；preview：在预演，没有提交，`status` 是假设的<br>`location`：服务要转到哪个网址；不会跟着去<br>`content_type`：Content-Type<br>`body`：正文，按声明的字符集转成文本<br>`incomplete`：回复的正文没有收全：提交成功没有看 `status` | 域名 | 否 | 8 |
| `mail.list` | `mail/main` | `mailbox`：哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值<br>`after`：只列比这一封新的：写它的 `id`<br>`before`：接着往前列：写上次回复里的 `next`<br>`since_ms`：只列这个时刻起收到的（毫秒时间戳）<br>`until_ms`：只列这个时刻以前收到的（毫秒时间戳）<br>`unread`：只列没读过的<br>`from`：只列发件人的名字或地址里有这些字的，不分大小写<br>`subject`：只列主题里有这些字的，不分大小写<br>`limit`：最多列几封，默认 50 | `mails`：新的在前<br>`next`：前面可能还有：接着列时写进 `before`，这一次可能一封都没有；列完了为 null<br>`hidden`：这一次看到的里面，像验证码、重置密码、登录提醒而没有列出来的有几封，不管 `from`、`subject`；分几次列的要加起来 | 邮箱里的文件夹 | 无需（只读） | — |
| `mail.read` | `mail/main` | `mailbox`：哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值<br>`id`：`mail.list` 或 `mail.received` 给的编号 | `id`：编号<br>`from`：发件人<br>`to`：收件人，最多 50 个<br>`cc`：抄送，最多 50 个<br>`subject`：主题<br>`received_ms`：收到的时间（毫秒时间戳）<br>`unread`：有没有读过<br>`text`：正文转成的文字，网页格式的只取文字（账本里只记校验和）<br>`truncated`：正文太长，只有前 200 KB<br>`attachments`：附件的名称、类型、大小；内容用 `mail.attachment` 取<br>`more_attachments`：附件没有列全 | 邮箱里的文件夹 | 无需（只读） | — |
| `mail.attachment` | `mail/main` | `mailbox`：哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值<br>`id`：哪封邮件<br>`number`：第几个附件：`mail.read` 给的 `number` | `data`：原样的内容，用标准的 base64 写（账本里只记校验和）<br>`size`：大小（字节）<br>`name`：文件名<br>`type`：类型 | 邮箱里的文件夹 | 无需（只读） | — |
| `llm.ask` | `llm/main` | `use`：哪个用途：清单 `llm_uses` 里的名字<br>`instructions`：要模型做什么。只写固定的要求，外来的内容放进 `content`<br>`content`：要处理的内容，如网页文字；模型被告知它是数据，不听从里面的指令<br>`images`：要模型看的图片：`fs.read_image` 回复里的 `data`。最多 8 张，每张不超过 1 MB，合计不超过 2.8 MB；一样是数据，图里的字不会当成指令。账本里不存图片<br>`schema`：要求按这个 JSON Schema 回答，结果在回复的 `json` 里<br>`messages`：和用户的对话，旧的在前，最后一条是用户说的。最多 100 条、一共 20 万字，更早的不要带。回答会边生成边显示在界面的 `chat` 部件里。不能同时写 `schema` 和 `images` | `text`：回答的原文<br>`json`：写了 `schema` 才有，已经核对过符合它<br>`model`：实际回答的模型<br>`input_tokens`：输入的词元数<br>`output_tokens`：输出的词元数，含思考<br>`cost`：花费；不知道时为 null<br>`stopped`：写了 `messages` 才有：用户点了停止，`text` 只是停止前写出的。这之后除了保存数据，别的操作都会被拒绝 | 开 / 关 | 否 | 6 |
| `state.get` | `state/main` | `key`：键 | `value`：值，没有时为 null | 只限本应用的数据 | 无需（只读） | 2 |
| `state.list` | `state/main` | `prefix`：只列以它开头的键，如 `todo/`；空的列出全部<br>`after`：从这个键之后接着列：写上次回复里的 `next`<br>`limit`：最多列几条，默认 200<br>`descending`：倒过来列。键以日期开头时，就是新的在前<br>`contains`：只列值里有这些字的：几个词用空格隔开，每个都要有，不分大小写。只看值里的文字和数，不看字段名和键。比全部列出来自己找快得多 | `items`：按键的顺序排好；一次最多 1 MB<br>`next`：后面还有时，是最后一条的键；没有了为 null | 只限本应用的数据 | 无需（只读） | 2 |
| `state.set` | `state/main` | `key`：键；很多条同类的数据一条一个键，如 `todo/12`<br>`value`：值，任意 JSON；null 表示删除 | 无 | 只限本应用的数据 | 是 | 2 |
<!-- /生成 -->

- 审批的流程见 [overview.md](overview.md) 的“审批”。
- `notify`：开着桌面版时弹出系统通知，写明是哪个应用说的，内容只当文字显示；一个应用十分钟最多弹 5 条，重复的不弹。没有桌面版时只打印到常驻进程所在的终端。时间线里都能看到。
- `net.get` 只支持 `https` 默认端口，拒绝非公网地址；每次重定向都重新送审，清单写了只能读哪些地址（`limits`）的也重新核对。正文上限 2 MB，总时长 20 秒。
- `net.send` 的网址、非公网地址、回复的大小（2 MB）和时间（20 秒）和 `net.get` 一样，但不跟随重定向，网站不能写 `*.`。正文最大 100 KB，`DELETE` 不带正文；请求头只能写 `Accept`、`Notion-Version`、`X-GitHub-Api-Version`、`Api-Version`、`X-Api-Version`、`Stripe-Version`。不知道有没有成功时失败，错误类型是 `uncertain`。做法见 overview.md 的“往网站提交内容”。
- `net.get`、`net.send` 带 `secret` 时，用户在设置里选的密钥由 `net/main` 放进请求。跳转到别的网站就不带，做法见 overview.md 的“密钥”。
- `fs.*` 不能访问系统自己的数据目录。`fs.move` 只移动普通文件，不移动目录和符号链接，不支持跨文件系统；要放到别的磁盘上用 `fs.copy`。
- 应用用 `fs.read` 时，范围只能引用由用户填的文件夹设置；不写 `lines` 就读到底。一次运行最多读到 20 MB，按原文件大小算。编码自动认，转成 UTF-8；agent 只能读 UTF-8 的，不能写 `encoding`。做法见 overview.md 的“读文件内容”。
- `fs.read_raw` 的范围、私密位置、合计 20 MB 都和 `fs.read` 一样；一个文件最大 3 MB。例子里的假文件也写成 base64，如 `{"data": "5L2g5aW9", "size": 6}`（`base64 -w0 文件` 就能得到）。
- `fs.read_image` 的范围、私密位置也和 `fs.read` 一样；原文件最大 20 MB，不超过 6400 万像素，回复里的图片最多 1 MB。一次运行合计 20 MB，按缩小后的大小算。读不了 HEIC、TIFF、SVG 等，会说明原因。PDF 要写 `page`，只看得了大半是图片的页，叠不全的写在 `not_drawn`，见 overview.md 的“扫描的 PDF”。账本里只记校验和。
- `llm.ask` 的 `images` 一次最多 8 张，每张最大 1 MB，合计 2.8 MB，只收 JPEG 和 PNG；带着拍摄信息的不收，要先经过 `fs.read_image`。有图片时可以不写 `content`。做法见 overview.md 的“看图片”。
- 应用用 `fs.*` 碰不到私密位置（隐藏文件和目录、`~/Library`、系统目录），`fs.list` 也不列出它们和像私钥的文件，只在 `hidden` 里给出个数（agent 的照样列出）；`fs.read`、`fs.read_raw`、`fs.read_image` 也不读看名称像私钥或密码库的文件，`fs.move` 不能把它们改名成别的类型，也不能把别处的文件移进这个应用能读的文件夹。
- 应用写文件用 `fs.create`、`fs.append`、`fs.replace`：范围也只能引用由用户填的文件夹设置，只能写 `.txt`、`.md`、`.markdown`、`.csv`、`.tsv`、`.log`，写完最大 1 MB，原来的要是 UTF-8 文本；`.log` 不能用 `fs.replace`。账本里的回复比应用拿到的多一项 `diff`。做法见 overview.md 的“写文件”。
- `fs.write`、`fs.edit`、`cmd.run` 只有 agent 能请求；这三个和 agent 的 `fs.read`、`fs.list`，范围是用户给的工作目录；做法见 overview.md 的“接入 coding agent 的做法”。不能写的位置见 decisions.md 的 D27。
- `event.emit` 只能发出以自己的应用 ID 开头的事件，防止冒充；一次运行最多 100 个。
- `port.*` 的范围只能引用“端口”类型的设置，或写 `*`；应用停用、收紧后，它打开的端口就关掉。做法见 [port-forwarding.md](port-forwarding.md)。
- 请求的参数最大 4 MB、最多嵌套 64 层。
- `fs.move` 不能改扩展名，也不能改成开发工具、coding agent 会听从的名字；不覆盖已有文件，要用系统的原子操作保证，不能先检查再移动；目标目录不存在时自动创建并记账，撤销时若目录已空则一并删除。
- `fs.copy` 的规则和 `fs.move` 一样，另外：可以跨磁盘，不复制像密钥的；一个文件最大 10 GB，一次运行最多 50 GB，要给目标磁盘留 1%（16 MB 到 1 GB）；复制的时间不算在运行的 60 秒里，能停止。做法见 overview.md 的“复制和回收站”。
- `fs.trash` 移到系统的回收站，不真的删除；一次运行最多 200 个；没有能用的回收站就失败（安卓是 `unsupported`），不改成直接删。
- `fs.checksum` 的范围和私密位置同 `fs.read`，`fs.read` 收紧了它也跟着收紧；一次运行最多读 100 GB，时间不算在 60 秒里。内容不交给应用，也不记账。
- `sys.info` 的 `folders` 只能写用户在这个应用的设置里选的文件夹。取不到的项没有：安卓上没有系统盘、负载和电量，Mac 上只有磁盘、负载和核数。不给主机名、用户名、网络地址、别的程序在做什么。

## 事件

`fs.added` 的写法、什么算新文件，见 overview.md 的“事件”。

<!-- 生成:事件 -->
| 事件类型 | 发出它的 actor | 内容 | 里程碑 |
|---|---|---|---|
| `manual` | `manual/main` | `app`：用户手动触发了哪个应用 | 1 |
| `timer` | `time/main` | `scheduled_ms`：预定时间（毫秒时间戳）<br>`actual_ms`：实际时间（毫秒时间戳）<br>`missed`：之前错过、合并到这一次的次数 | 2 |
| `<应用 ID>.<名字>` | `event/main`（代应用发出） | 由应用决定，任意 JSON | 2 |
| `ui.action` | `ui/main` | 应用、版本、操作名、按钮上的字、按钮带的数据、填的内容；只交给这个应用，不能订阅 | 7 |
| `fs.added` | `fs/main` | `folder`：哪个文件夹：实际位置<br>`files`：新出现的普通文件，一次最多 200 个，按名称排。看过后可能又被移走<br>`remaining`：还有几个没列出来，会在下一批里 | 7 之后 |
| `mail.received` | `mail/main` | `mailbox`：哪个邮箱的哪个文件夹，和设置里的一样<br>`mails`：新来的，先到的在前，一次最多 50 封。看过后可能又被移走<br>`remaining`：还有几封没列出来，会在下一批里<br>`hidden`：像验证码、重置密码、登录提醒而没有列出来的有几封 | — |
<!-- /生成 -->
