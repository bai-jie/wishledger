// 由 wishledger 生成，不要手改。应用的 actor 只能用这里声明的东西和标准 JavaScript 语法；
// 没有文件、网络、时钟（Date.now、new Date()）、随机数（Math.random）、定时器和模块加载。
// 请求失败时抛出 RequestError；每个请求都要 await。

type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };

/** 没有参数：什么都不写，或写 {} */
type NoArgs = Record<string, never>;

         interface RequestOptions {
  /** 为什么要做这个操作，写进账本给用户看 */
  reason?: string;
}

type ErrorCode = "not_found" | "already_exists" | "unsupported" | "deadlock" | "limit_exceeded" | "network" | "timeout" | "failed" | "denied" | "invalid_args" | "changed" | "cross_device" | "unavailable" | "uncertain";

declare class RequestError extends Error {
  code: ErrorCode;
}

declare namespace fs {
  /** 列出目录里的文件。权限：目录。 */
  function list(args: {
    /** 目录，绝对路径或以 `~/` 开头 */
    dir: string;
  }, options?: RequestOptions): Promise<{
    /** 每一项的名称、类型、大小、修改时间 */
    entries: ({
      /** 名称 */
      name: string;
      /** 类型 */
      type: "file" | "directory" | "symlink" | "other";
      /** 大小（字节） */
      size: number;
      /** 修改时间（毫秒时间戳） */
      modified_ms: number;
    })[];
    /** 名称不是有效 UTF-8 而没有列出的项数 */
    skipped: number;
    /** 因为隐藏或私密（名称以 `.` 开头、像私钥、系统目录等）而没有列出的项数 */
    hidden: number;
  }>;
  /** 移动或重命名文件，不覆盖已有文件，自动新建目标目录。权限：目录。 */
  function move(args: {
    /** 原路径（只能是普通文件） */
    from: string;
    /** 目标路径（含文件名）；已存在时失败，不覆盖。扩展名要和原来的一样 */
    to: string;
  }, options?: RequestOptions): Promise<{
    /** 实际目标路径 */
    to: string;
    /** 新建的目录 */
    created_dirs: string[];
  }>;
  /** 把文件复制到另一个文件夹，可以在另一个磁盘（U 盘、网络盘）上；原来的不动，不覆盖已有文件，自动新建目标目录。权限：目录。 */
  function copy(args: {
    /** 原来的文件（只能是普通文件），不会动它 */
    from: string;
    /** 复制到哪里（含文件名），可以在另一个磁盘上；已存在时失败，不覆盖。扩展名要和原来的一样 */
    to: string;
  }, options?: RequestOptions): Promise<{
    /** 实际目标路径 */
    to: string;
    /** 大小（字节） */
    size: number;
    /** 原来的文件的修改时间（毫秒时间戳），副本的也一样 */
    modified_ms: number;
    /** 新建的目录 */
    created_dirs: string[];
  }>;
  /** 把文件移到系统的回收站，不真的删除；清空回收站以前都能还原。权限：目录。 */
  function trash(args: {
    /** 要移走的文件（只能是普通文件），绝对路径或以 `~/` 开头 */
    path: string;
  }, options?: RequestOptions): Promise<{
    /** 大小（字节）。用户清空回收站以后才会真的腾出来 */
    size: number;
  }>;
  /** 算文件的校验和（SHA-256），用来认出内容一样的文件；内容不交给应用。权限：目录。 */
  function checksum(args: {
    /** 文件（只能是普通文件，多大都行），绝对路径或以 `~/` 开头 */
    path: string;
  }, options?: RequestOptions): Promise<{
    /** SHA-256，64 个小写的十六进制字符；相同就是内容完全一样 */
    sha256: string;
    /** 大小（字节） */
    size: number;
    /** 算的时候的修改时间（毫秒时间戳）；和以后列出来的不同，就是又变了，要重新算 */
    modified_ms: number;
  }>;
  /** 读取文本文件，最大 1 MB。权限：目录。 */
  function read(args: {
    /** 文件，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有 */
    path: string;
    /** 从第几行开始（从 1 数），默认从头 */
    first_line?: number | null;
    /** 最多读几行；不写时应用读到底，agent 读 2000 行 */
    lines?: number | null;
    /** 文件的编码。一般不写，自动认；知道是哪种、自动又认不准时才写。`gbk` 含 GB2312、GB18030。只有应用能写 */
    encoding?: "utf-8" | "utf-16le" | "utf-16be" | "gbk" | "big5" | "shift_jis" | "euc-jp" | "euc-kr" | "windows-1251" | "windows-1252" | null;
  }, options?: RequestOptions): Promise<{
    /** 内容，已转成 UTF-8（账本里只记校验和） */
    content: string;
    /** 文件共有几行 */
    total_lines: number;
    /** 按什么编码读的 */
    encoding: "utf-8" | "utf-16le" | "utf-16be" | "gbk" | "big5" | "shift_jis" | "euc-jp" | "euc-kr" | "windows-1251" | "windows-1252";
  }>;
  /** 读取任何类型的文件原样的字节，最大 3 MB。只用来读 Word、PDF 这类文件；文本用 fs.read，图片用 fs.read_image。权限：目录。 */
  function read_raw(args: {
    /** 文件，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有 */
    path: string;
  }, options?: RequestOptions): Promise<{
    /** 原样的内容，用标准的 base64 写（账本里只记校验和） */
    data: string;
    /** 大小（字节） */
    size: number;
  }>;
  /** 读取照片、截图等图片，或 PDF 里扫描的一页，缩小并重新编码，用来给模型看；原文件最大 20 MB。权限：目录。 */
  function read_image(args: {
    /** 图片，绝对路径或以 `~/` 开头；表单里当场选的写 `picked:字段名`，只在选了、提交的那一次运行里有。能读 JPEG、PNG、WebP、GIF（只取第一帧），和 PDF 里扫描的页 */
    path: string;
    /** 只用于 PDF，也必须写：看第几页，第一页是 1。这一页要大半是图片；另外的字、图形、公章、批注照原样叠上，叠不全的写在回复的 `not_drawn` 里。取不准的会失败（`unsupported`）并说明原因 */
    page?: number | null;
  }, options?: RequestOptions): Promise<{
    /** 缩小后的 JPEG，长边最多 1600，已经摆正，不带拍摄位置等信息；用标准的 base64 写（账本里只记校验和）。直接放进 `llm.ask` 的 `images` */
    data: string;
    /** 缩小后的宽 */
    width: number;
    /** 缩小后的高 */
    height: number;
    /** 原来的宽 */
    original_width: number;
    /** 原来的高 */
    original_height: number;
    /** 是 PDF 时，一共几页 */
    page_count?: number | null;
    /** 只有 PDF 的页才可能有：这一页有哪些内容没有画出来，用中文写好的一句话。有它就说明图片不全，要告诉用户 */
    not_drawn?: string | null;
  }>;
  /** 写新的文本文件，不覆盖已有的。权限：目录。 */
  function create(args: {
    /** 新文件，绝对路径或以 `~/` 开头；上级目录不存在就一起新建。已经有同名的就失败（`already_exists`） */
    path: string;
    /** 内容 */
    content: string;
  }, options?: RequestOptions): Promise<{
    /** 实际路径 */
    path: string;
    /** 是否新建 */
    created: boolean;
  }>;
  /** 在文本文件的末尾加内容，原有的不变；没有文件就新建。权限：目录。 */
  function append(args: {
    /** 文件；不存在就新建，连同上级目录 */
    path: string;
    /** 加在末尾的内容。原来最后一行没有换行时，先补上换行 */
    content: string;
  }, options?: RequestOptions): Promise<{
    /** 实际路径 */
    path: string;
    /** 是否新建 */
    created: boolean;
  }>;
  /** 把文本文件的内容整个换掉；没有文件就新建。权限：目录。 */
  function replace(args: {
    /** 文件；不存在就新建，连同上级目录 */
    path: string;
    /** 完整的新内容；原来的内容全部换掉 */
    content: string;
  }, options?: RequestOptions): Promise<{
    /** 实际路径 */
    path: string;
    /** 是否新建 */
    created: boolean;
  }>;
}

declare namespace sys {
  /** 看磁盘还剩多少、内存、负载、开机多久、电量；看不到主机名、网络地址和别的程序。权限：开 / 关。 */
  function info(args: {
    /** 还要看哪些文件夹所在的磁盘；只能写用户在这个应用的设置里选的文件夹 */
    folders?: string[] | null;
  }, options?: RequestOptions): Promise<{
    /** 系统盘；手机上没有这一项 */
    system?: {
      /** 同一个磁盘的相同：不要当成两个磁盘重复显示 */
      id: number;
      /** 一共多少字节 */
      total: number;
      /** 还能用多少字节 */
      free: number;
    } | null;
    /** 个人文件夹所在的磁盘。常常就是系统盘，看 `id` */
    home?: {
      /** 同一个磁盘的相同：不要当成两个磁盘重复显示 */
      id: number;
      /** 一共多少字节 */
      total: number;
      /** 还能用多少字节 */
      free: number;
    } | null;
    /** 和 `folders` 一一对应；文件夹不在（磁盘没有接上）的是 null */
    folders: ({
      /** 同一个磁盘的相同：不要当成两个磁盘重复显示 */
      id: number;
      /** 一共多少字节 */
      total: number;
      /** 还能用多少字节 */
      free: number;
    } | null)[];
    /** 内存；取不到时没有 */
    memory?: {
      /** 一共多少字节 */
      total: number;
      /** 还能给程序用多少字节，含随时能收回的缓存 */
      available: number;
    } | null;
    /** 负载：平均有几件事在等 CPU，比 `cpus` 大就是忙不过来；取不到时没有 */
    load?: {
      /** 最近 1 分钟的平均 */
      one: number;
      /** 最近 5 分钟的平均 */
      five: number;
      /** 最近 15 分钟的平均 */
      fifteen: number;
    } | null;
    /** CPU 有几个核 */
    cpus?: number | null;
    /** 开机多久了（秒）；取不到时没有 */
    uptime_s?: number | null;
    /** 电池；没有电池、取不到时没有 */
    battery?: {
      /** 电量，0 到 100 */
      percent: number;
      /** 接着电源：正在充，或已经充好 */
      charging: boolean;
    } | null;
  }>;
}

declare namespace time {
  /** 当前时间。权限：无需权限。 */
  function now(args?: NoArgs, options?: RequestOptions): Promise<{
    /** 毫秒时间戳 */
    unix_ms: number;
    /** 带时区的 ISO 8601 时间，精确到秒，如 2026-01-15T10:00:00+08:00 */
    iso: string;
    /** 本地时间的各部分 */
    local: {
      year: number;
      month: number;
      day: number;
      hour: number;
      minute: number;
      second: number;
      /** 1（周一）到 7（周日） */
      weekday: number;
    };
  }>;
}

declare namespace random {
  /** 随机字节。权限：无需权限。 */
  function bytes(args: {
    /** 字节数（1～1024） */
    length: number;
  }, options?: RequestOptions): Promise<{
    /** 随机字节（每项 0～255） */
    bytes: number[];
  }>;
}

/** 给用户发通知。权限：开 / 关。 */
declare function notify(args: {
  /** 标题 */
  title: string;
  /** 正文 */
  body: string;
}, options?: RequestOptions): Promise<{
  /** 是否已交给系统 */
  delivered: boolean;
}>;

declare namespace remind {
  /** 定好时刻，到时给你发通知，那时应用不用运行。权限：开 / 关。 */
  function set(args: {
    /** 编号，由应用起，如 `todo/12`；同一个编号再定一次就是改 */
    id: string;
    /** 当地时间，如 `2026-01-15 08:30`，要到秒就写 `2026-01-15 08:30:15`；必须在现在以后 */
    at: string;
    /** 以后每天这个时刻都提醒；`at` 是第一次，已经过了就从下一个这个时刻开始 */
    daily?: boolean;
    /** 标题 */
    title: string;
    /** 正文 */
    body?: string;
  }, options?: RequestOptions): Promise<{}>;
  /** 取消自己定好的提醒。权限：开 / 关。 */
  function cancel(args: {
    /** 定的时候用的编号；没有这个提醒也算成功 */
    id: string;
  }, options?: RequestOptions): Promise<{}>;
}

declare namespace port {
  /** 看别的设备给这台用的端口，和打开着哪些。权限：哪台设备的哪个端口，由用户在设置里选；或都可以。 */
  function list(args?: NoArgs, options?: RequestOptions): Promise<{
    /** 配对过的设备。只列出这个应用能用的端口；没有给的，`ports` 是空的 */
    devices: ({
      name: string;
      /** 现在连得上 */
      connected: boolean;
      /** 经过中转，比直接连慢；不知道时没有 */
      relayed?: boolean | null;
      /** 为什么连不上，或不知道它给了哪些 */
      trouble?: string | null;
      ports: ({
        /** 是哪一个，交给 `port.open`、`port.close`；不要显示它 */
        port: string;
        /** 用户在那台设备上起的名字 */
        name: string;
        /** 那边原来的端口 */
        number: number;
        /** 就在那台设备上；否则是它局域网里的另一台 */
        here: boolean;
        /** 打开着才有 */
        opened?: {
          /** 填进要连的程序里的地址，如 127.0.0.1:18080 */
          address: string;
          /** 现在有几条连接 */
          connections: number;
          /** 发了多少字节 */
          sent: number;
          received: number;
          /** 上一次没有连上、中途断了的原因 */
          trouble?: string | null;
        } | null;
      })[];
    })[];
    /** 打开的端口，这台设备上别的程序、别的用户也能连；为假时只有用户自己的程序能连 */
    shared: boolean;
  }>;
  /** 在这台设备上打开一个端口，连到那里就是连到别的设备给的端口。权限：哪台设备的哪个端口，由用户在设置里选；或都可以。 */
  function open(args: {
    /** `port.list` 里的 `port`，或“端口”类型的设置的值 */
    port: string;
  }, options?: RequestOptions): Promise<{
    /** 填进要连的程序里的地址，如 127.0.0.1:18080 */
    address: string;
  }>;
  /** 关掉打开的端口，正在用的连接也断开。权限：哪台设备的哪个端口，由用户在设置里选；或都可以。 */
  function close(args: {
    /** 和 `port.open` 的一样 */
    port: string;
  }, options?: RequestOptions): Promise<{}>;
}

declare namespace event {
  /** 发出事件，启动订阅了它的应用。权限：事件类型。 */
  function emit(args: {
    /** 事件类型，必须以“应用 ID.”开头 */
    type: string;
    /** 内容，任意 JSON */
    payload: JsonValue;
  }, options?: RequestOptions): Promise<{}>;
}

declare namespace net {
  /** 读取网页（GET）。权限：域名。 */
  function get(args: {
    /** 网址，只支持 `https://` */
    url: string;
    /** 要带上的密钥：直接写“密钥”类型设置的值；放在哪里由清单的 `send_as` 决定 */
    secret?: string | null;
  }, options?: RequestOptions): Promise<{
    /** 状态码（非 2xx 也算成功的回复，由应用判断） */
    status: number;
    /** 重定向后的最终网址 */
    url: string;
    /** Content-Type */
    content_type?: string | null;
    /** 正文，按声明的字符集转成文本 */
    body: string;
  }>;
  /** 往网站或服务提交内容（POST、PUT、PATCH、DELETE）；收不回。默认每次问用户，不跟随重定向。权限：域名。 */
  function send(args: {
    /** 网址，只支持 `https://`；网站要写在清单里。网址本身是密钥的（`send_as` 是 `url`）不写，只写 `secret` */
    url?: string | null;
    /** POST、PUT、PATCH 或 DELETE；DELETE 不能带正文 */
    method: "POST" | "PUT" | "PATCH" | "DELETE";
    /** 正文是 JSON。`json`、`form`、`text` 最多写一个，不超过 100 KB */
    json?: unknown;
    /** 正文是表单（application/x-www-form-urlencoded） */
    form?: Record<string, string> | null;
    /** 正文是纯文字 */
    text?: string | null;
    /** 要带上的密钥：直接写“密钥”类型设置的值；放在哪里由清单的 `send_as` 决定 */
    secret?: string | null;
    /** 服务要求的请求头，只能是 Accept、Notion-Version、X-GitHub-Api-Version、Api-Version、X-Api-Version、Stripe-Version；Content-Type 由正文的格式决定 */
    headers?: Record<string, string> | null;
    /** 这件事的固定编号，如 "2026-12-29 的待办"：同一个网址、同一个编号只提交一次，以后的运行也算，内容改了也不再提交。会给服务带上 Idempotency-Key */
    once?: string | null;
    /** 有的服务没有收下也回 200，只在正文里说：写收下时正文（JSON）最外层这几项是什么，如 `{ code: 0 }`。不一样的算没有提交成，同一个 `once` 以后还能再来；要不要报错仍由应用看 `body` 决定 */
    accepted_if?: {} | null;
  }, options?: RequestOptions): Promise<{
    /** 状态码（非 2xx 也算成功的回复，由应用判断） */
    status: number;
    /** sent：提交了；already_sent：以前提交过一样的，这次没有提交，内容是那次的回复（可能已经清理，`body` 就是空的）；preview：在预演，没有提交，`status` 是假设的 */
    result: "sent" | "already_sent" | "preview";
    /** 服务要转到哪个网址；不会跟着去 */
    location?: string | null;
    /** Content-Type */
    content_type?: string | null;
    /** 正文，按声明的字符集转成文本 */
    body: string;
    /** 回复的正文没有收全：提交成功没有看 `status` */
    incomplete?: boolean;
  }>;
}

declare namespace mail {
  /** 列出邮箱里的邮件：发件人、主题、时间，看不到正文。权限：邮箱里的文件夹。 */
  function list(args: {
    /** 哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值 */
    mailbox: string;
    /** 只列比这一封新的：写它的 `id` */
    after?: string | null;
    /** 接着往前列：写上次回复里的 `next` */
    before?: string | null;
    /** 只列这个时刻起收到的（毫秒时间戳） */
    since_ms?: number | null;
    /** 只列这个时刻以前收到的（毫秒时间戳） */
    until_ms?: number | null;
    /** 只列没读过的 */
    unread?: boolean;
    /** 只列发件人的名字或地址里有这些字的，不分大小写 */
    from?: string | null;
    /** 只列主题里有这些字的，不分大小写 */
    subject?: string | null;
    /** 最多列几封，默认 50 */
    limit?: number | null;
  }, options?: RequestOptions): Promise<{
    /** 新的在前 */
    mails: {
      /** 编号，读它时用。邮箱偶尔会重新编号，那以后旧的编号就用不了（`not_found`） */
      id: string;
      /** 发件人 */
      from: {
        /** 名字，可能是空的。是发信的人自己写的，谁都能写成“某某银行” */
        name: string;
        /** 地址；没有写就是空的 */
        address: string;
      };
      /** 主题 */
      subject: string;
      /** 收到的时间（毫秒时间戳） */
      received_ms: number;
      /** 有没有读过。应用读信不会改它 */
      unread: boolean;
      /** 整封多大（字节），含附件 */
      size: number;
    }[];
    /** 前面可能还有：接着列时写进 `before`，这一次可能一封都没有；列完了为 null */
    next?: string | null;
    /** 这一次看到的里面，像验证码、重置密码、登录提醒而没有列出来的有几封，不管 `from`、`subject`；分几次列的要加起来 */
    hidden: number;
  }>;
  /** 读一封邮件的正文，和它有哪些附件；不会改成已读。权限：邮箱里的文件夹。 */
  function read(args: {
    /** 哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值 */
    mailbox: string;
    /** `mail.list` 或 `mail.received` 给的编号 */
    id: string;
  }, options?: RequestOptions): Promise<{
    /** 编号 */
    id: string;
    /** 发件人 */
    from: {
      /** 名字，可能是空的。是发信的人自己写的，谁都能写成“某某银行” */
      name: string;
      /** 地址；没有写就是空的 */
      address: string;
    };
    /** 收件人，最多 50 个 */
    to: {
      /** 名字，可能是空的。是发信的人自己写的，谁都能写成“某某银行” */
      name: string;
      /** 地址；没有写就是空的 */
      address: string;
    }[];
    /** 抄送，最多 50 个 */
    cc: {
      /** 名字，可能是空的。是发信的人自己写的，谁都能写成“某某银行” */
      name: string;
      /** 地址；没有写就是空的 */
      address: string;
    }[];
    /** 主题 */
    subject: string;
    /** 收到的时间（毫秒时间戳） */
    received_ms: number;
    /** 有没有读过 */
    unread: boolean;
    /** 正文转成的文字，网页格式的只取文字（账本里只记校验和） */
    text: string;
    /** 正文太长，只有前 200 KB */
    truncated: boolean;
    /** 附件的名称、类型、大小；内容用 `mail.attachment` 取 */
    attachments: {
      /** 第几个，取它时用；不一定从 1 开始，也不一定连着 */
      number: number;
      /** 文件名，可能是空的 */
      name: string;
      /** 类型，如 `application/pdf`；是发信的人写的，不一定对 */
      type: string;
      /** 大小（字节），大的信里是估的 */
      size: number;
      /** 插在正文里的，如签名里的小图 */
      inline: boolean;
    }[];
    /** 附件没有列全 */
    more_attachments: boolean;
  }>;
  /** 取一封邮件里的一个附件，最大 3 MB。权限：邮箱里的文件夹。 */
  function attachment(args: {
    /** 哪个邮箱的哪个文件夹：直接写“邮箱”类型设置的值 */
    mailbox: string;
    /** 哪封邮件 */
    id: string;
    /** 第几个附件：`mail.read` 给的 `number` */
    number: number;
  }, options?: RequestOptions): Promise<{
    /** 原样的内容，用标准的 base64 写（账本里只记校验和） */
    data: string;
    /** 大小（字节） */
    size: number;
    /** 文件名 */
    name: string;
    /** 类型 */
    type: string;
  }>;
}

declare namespace llm {
  /** 问模型；用哪个模型由用户决定。权限：开 / 关。 */
  function ask(args: {
    /** 哪个用途：清单 `llm_uses` 里的名字 */
    use: string;
    /** 要模型做什么。只写固定的要求，外来的内容放进 `content` */
    instructions: string;
    /** 要处理的内容，如网页文字；模型被告知它是数据，不听从里面的指令 */
    content?: string | null;
    /** 要模型看的图片：`fs.read_image` 回复里的 `data`。最多 8 张，每张不超过 1 MB，合计不超过 2.8 MB；一样是数据，图里的字不会当成指令。账本里不存图片 */
    images?: string[] | null;
    /** 要求按这个 JSON Schema 回答，结果在回复的 `json` 里 */
    schema?: JsonValue;
    /** 和用户的对话，旧的在前，最后一条是用户说的。最多 100 条、一共 20 万字，更早的不要带。回答会边生成边显示在界面的 `chat` 部件里。不能同时写 `schema` 和 `images` */
    messages?: ({
      /** 谁说的 */
      role: "user" | "model";
      text: string;
    })[] | null;
  }, options?: RequestOptions): Promise<{
    /** 回答的原文 */
    text: string;
    /** 写了 `schema` 才有，已经核对过符合它 */
    json?: unknown;
    /** 实际回答的模型 */
    model: string;
    /** 输入的词元数 */
    input_tokens: number;
    /** 输出的词元数，含思考 */
    output_tokens: number;
    /** 花费；不知道时为 null */
    cost?: {
      amount: number;
      /** 单位，如 `美元` */
      unit: string;
      /** 对方没有报告，按单价估算的；几次的总数里只要有一次是估算的就算 */
      estimated: boolean;
      /** 只知道一部分，实际不止这些 */
      partial?: boolean;
    } | null;
    /** 写了 `messages` 才有：用户点了停止，`text` 只是停止前写出的。这之后除了保存数据，别的操作都会被拒绝 */
    stopped?: boolean | null;
  }>;
}

declare namespace state {
  /** 读本应用保存的数据。权限：只限本应用的数据。 */
  function get(args: {
    /** 键 */
    key: string;
  }, options?: RequestOptions): Promise<{
    /** 值，没有时为 null */
    value: JsonValue;
  }>;
  /** 按键的开头列出本应用保存的数据。权限：只限本应用的数据。 */
  function list(args: {
    /** 只列以它开头的键，如 `todo/`；空的列出全部 */
    prefix?: string;
    /** 从这个键之后接着列：写上次回复里的 `next` */
    after?: string | null;
    /** 最多列几条，默认 200 */
    limit?: number | null;
    /** 倒过来列。键以日期开头时，就是新的在前 */
    descending?: boolean;
    /** 只列值里有这些字的：几个词用空格隔开，每个都要有，不分大小写。只看值里的文字和数，不看字段名和键。比全部列出来自己找快得多 */
    contains?: string | null;
  }, options?: RequestOptions): Promise<{
    /** 按键的顺序排好；一次最多 1 MB */
    items: {
      /** 键 */
      key: string;
      /** 值 */
      value: JsonValue;
    }[];
    /** 后面还有时，是最后一条的键；没有了为 null */
    next?: string | null;
  }>;
  /** 保存本应用的数据（保留旧值以便撤销）。权限：只限本应用的数据。 */
  function set(args: {
    /** 键；很多条同类的数据一条一个键，如 `todo/12` */
    key: string;
    /** 值，任意 JSON；null 表示删除 */
    value: JsonValue;
  }, options?: RequestOptions): Promise<{}>;
}

/** 别的应用实现的能力：名字 → 请求和回复的格式，由应用包里的约定生成。
 * 实现它的应用可以写成 AppCapabilities["名字.操作@1"]["reply"] 标明返回什么 */
interface AppCapabilities {
}

/** 请求别的应用实现的能力，如 request("expense.add@1", {...})。名字写进清单的 permissions，包里要有它的约定。 */
declare function request<K extends keyof AppCapabilities>(capability: K, args: AppCapabilities[K]["request"], options?: RequestOptions): Promise<AppCapabilities[K]["reply"]>;

/** 写进这次运行的日志，方便排查。 */
declare const console: Record<"log" | "info" | "warn" | "error" | "debug", (...args: unknown[]) => void>;

/** 事件 manual 的内容 */
type ManualPayload = {
  /** 用户手动触发了哪个应用 */
  app: string;
};

/** 事件 timer 的内容 */
type TimerPayload = {
  /** 预定时间（毫秒时间戳） */
  scheduled_ms: number;
  /** 实际时间（毫秒时间戳） */
  actual_ms: number;
  /** 之前错过、合并到这一次的次数 */
  missed: number;
};

/** 事件 fs.added 的内容 */
type FsAddedPayload = {
  /** 哪个文件夹：实际位置 */
  folder: string;
  /** 新出现的普通文件，一次最多 200 个，按名称排。看过后可能又被移走 */
  files: {
    name: string;
    /** 实际位置，含文件名 */
    path: string;
    /** 字节数 */
    size: number;
    /** 最后修改时间（毫秒时间戳） */
    modified_ms: number;
  }[];
  /** 还有几个没列出来，会在下一批里 */
  remaining: number;
};

/** 事件 mail.received 的内容 */
type MailReceivedPayload = {
  /** 哪个邮箱的哪个文件夹，和设置里的一样 */
  mailbox: string;
  /** 新来的，先到的在前，一次最多 50 封。看过后可能又被移走 */
  mails: {
    /** 编号，读它时用。邮箱偶尔会重新编号，那以后旧的编号就用不了（`not_found`） */
    id: string;
    /** 发件人 */
    from: {
      /** 名字，可能是空的。是发信的人自己写的，谁都能写成“某某银行” */
      name: string;
      /** 地址；没有写就是空的 */
      address: string;
    };
    /** 主题 */
    subject: string;
    /** 收到的时间（毫秒时间戳） */
    received_ms: number;
    /** 有没有读过。应用读信不会改它 */
    unread: boolean;
    /** 整封多大（字节），含附件 */
    size: number;
  }[];
  /** 还有几封没列出来，会在下一批里 */
  remaining: number;
  /** 像验证码、重置密码、登录提醒而没有列出来的有几封 */
  hidden: number;
};

/** 交给 actor 的消息：事件，或其他应用的请求（返回值就是回复）。 */
type Message = {
  kind: "event";
  type: string;
  payload: JsonValue;
  /** 发出事件的 actor */
  source: string;
} | {
  kind: "request";
  type?: undefined;
  capability: string;
  args: JsonValue;
  /** 发出请求的应用 */
  from: string;
};

/** 应用以前的一次运行 */
type PastRun = {
  /** 什么时候开始的，当地时间，如 `2026-01-15 21:00` */
  at: string;
  /** 那次返回的文字，太长的只有开头；没有返回、失败了、已经清理了就是空的 */
  says: string;
  /** 没有做成 */
  failed: boolean;
};

/** actor 的第二个参数 */
type Context = {
  /** 设置的当前值 */
  settings: Record<string, string>;
  /** 下一次定时运行的当地时间，如 `2026-01-15 21:00`；没有定时就没有，例子里也总是没有 */
  next_run?: string | null;
  /** 最近 10 次有结果的运行，新的在前，不含正在进行的。只有 view 和 act 里有 */
  runs?: PastRun[];
  /** 用户正在写了 `search_all` 的地方搜的字，几个词用空格隔开。只有 view 里有，没有在搜就没有 */
  search?: string | null;
};

/** 用户填的内容不对时在 act 里抛出，如 throw new InputError("金额要大于 0")：只提示用户，填的内容还在，不算运行失败。先检查，再开始做：已经做了的不会退回 */
declare class InputError extends Error {}

/** 一个部件。整个界面也是一个部件。 */
type View = {
  type: "column";
  /** 首页的应用卡片上显示的一条；只能写在最外面的 column 上 */
  glance?: Glance | null;
  /** 能搜索里面全部 `list` 的条目，条目写了 `category` 的还能按类别筛；在网页里筛，不运行应用。 只包住要搜的那几个列表，条目少时不显示 */
  search?: boolean;
  /** 代替 `search`：存下的比界面上放得下的多时，也能搜到没显示出来的。用户在搜什么会交给 `view` 的 `context.search`，这时里面只放找到的，如用 `state.list` 的 `contains` 找；整个界面最多一处。 里面还可以有写了 `search` 的，那里只剩按类别筛 */
  search_all?: boolean;
  /** 界面开着时，到这个时刻再画一次，如倒计时结束、过了零点；是 `time.now` 那样的毫秒数， 只能写在最外面的 column 上。不会通知，也不运行 `act`；接连几次至少隔 10 秒 */
  redraw_at?: number | null;
  children: View[];
} | {
  type: "row";
  children: View[];
} | /** 按宽度自动分成几列 */ {
  type: "grid";
  children: View[];
} | {
  type: "card";
  title?: string | null;
  icon?: Icon | null;
  /** 写了就能收起、展开；true 是一开始收着，这时要有 `title` */
  collapsed?: boolean | null;
  children: View[];
} | /** 分页，切换时不运行应用 */ {
  type: "tabs";
  tabs: Tab[];
  style?: TabsStyle | null;
  /** 一开始看哪一页，写它的 `label`；不写就是第一页 */
  start?: string | null;
} | {
  type: "text";
  text: string;
  style?: TextStyle | null;
} | /** 突出的一个数或一句话 */ {
  type: "stat";
  label: string;
  /** 写好单位，如 "¥3,404.50" */
  value: string;
  /** 补充的一句 */
  note?: string | null;
  /** 0 到 1，画成进度条 */
  progress?: number | null;
  icon?: Icon | null;
  style?: StatStyle | null;
  /** 数字旁边的短评，如 "正常" */
  tag?: Tag | null;
  /** 最近的走势，最多 120 个数 */
  mini?: Mini | null;
} | /** 用户文件夹里的一张图片，点了看大的；`grid` 里全是它就是相册。要有权限 `fs.read_image` */ {
  type: "image";
  /** 绝对路径或以 `~/` 开头，不能写网址 */
  path: string;
  /** 图里是什么，看不见图的人靠它 */
  alt: string;
  /** 图下面的话 */
  caption?: string | null;
} | /** 二维码，由系统画，给别的手机扫：连 Wi-Fi、打开网址、存名片。用户能展开看里面写了什么 */ {
  type: "qr";
  /** 扫出来的文字，最多 1000 字节（汉字一个算 3 字节） */
  text: string;
  /** 扫了会怎样，如 "扫一扫，连家里的 Wi-Fi" */
  label: string;
  /** 下面补充的一句，如 Wi-Fi 的名称 */
  note?: string | null;
} | {
  type: "list";
  /** 这一组的标题，如日期 */
  title?: string | null;
  /** 标题右边的话，如这一天的合计 */
  note?: string | null;
  items: ListItem[];
  /** 一条都没有时显示的话 */
  empty: string;
  /** 写了就能拖着换先后，排好后做这个操作：`values.order` 是全部条目新的先后，一行一个 `key`； `values.key` 是挪动的那一条。先后由应用自己存，存一份 `key` 的数组就够 */
  reorder?: Action | null;
} | {
  type: "button";
  label: string;
  action: Action;
  icon?: Icon | null;
  style?: ButtonStyle | null;
} | /** 一个按钮，点了弹出一块内容，如填一条新记录的表单；提交成功后自己关上。 里面和各处的 `detail` 里都不能再放 `popup`、`canvas`，列表不能写 `detail`、`quick`、`reorder`，按钮写进条目的 `children` */ {
  type: "popup";
  label: string;
  icon?: Icon | null;
  style?: ButtonStyle | null;
  children: View[];
} | {
  type: "checkbox";
  label: string;
  checked: boolean;
  action: Action;
  style?: CheckStyle | null;
} | {
  type: "form";
  fields: Field[];
  /** 提交按钮上的字 */
  submit: string;
  action: Action;
} | {
  type: "table";
  columns: string[];
  rows: string[][];
} | {
  type: "chart";
  kind: ChartKind;
  title: string;
  /** 有几组数时每组的名字，如 ["高压", "低压"]；柱状图和折线图能用 */
  series?: string[];
  /** 标出一段，如正常范围 [60, 140] 或一条线 [100, 100]；share 不能用 */
  band?: number[] | null;
  points: Point[];
} | /** 一个月的日历，或一周的日期条；`month` 和 `week` 只写一样 */ {
  type: "calendar";
  /** "2026-12" */
  month?: string | null;
  /** 那一周里的任意一天，如 "2026-12-27" */
  week?: string | null;
  /** 最早能翻到哪个月，如 "2026-07"；和 `month` 一起写，翻的时候不运行应用 */
  from?: string | null;
  /** 最晚能翻到哪个月；不写就是 `month` */
  to?: string | null;
  /** 只写有内容的那些天 */
  days: Day[];
} | /** 一天的时间轴，从早到晚按时刻排；是今天就标出现在 */ {
  type: "schedule";
  /** "2026-12-27" */
  date: string;
  entries: Entry[];
  /** 一件都没有时显示的话 */
  empty: string;
} | /** 应用自己画的一块，见 `Canvas`。只在别的部件做不到时用，如拖着排、画图、小游戏。 不能放在 `popup` 和 `detail` 里 */ {
  type: "canvas";
  /** 用哪块画布：`main.ts` 里 `export const 名字: Canvas` 的名字 */
  name: string;
  /** 是什么，如 "看板"；看不见屏幕的人靠它，时间线里也写它 */
  label: string;
  /** 交给它显示的内容 */
  data?: JsonValue;
  /** 画布里要画的图片，最多 12 张：名字（字母、数字、下划线）→ 文件，写法和 `image` 的 `path` 一样，也要权限 `fs.read_image`。画布的代码里用 `g.image(名字, …)` 画，只认名字 */
  images?: Record<string, string>;
  /** 用户能放大看，最多几倍（大于 1，最多 8）：地图、大图、平面图才写。两指、滚轮、键盘、还原都由系统做， 画布收到的位置已经换算好 */
  zoom?: number | null;
  /** 会发声（`env.sound`），小游戏等才写；系统会放一个静音的按钮 */
  sound?: boolean;
} | /** 和模型的对话：两边的话，和下面的输入框。模型的回答由系统边生成边显示、可以停止，不用应用管； `act` 里用 `llm.ask` 的 `messages` 问。整个界面最多一个，写在最后；不能放在 `popup` 和 `detail` 里 */ {
  type: "chat";
  /** 存着的对话，旧的在前，只给最近 100 条左右。模型的话里的粗体、列表、代码块会画出来 */
  messages: ChatMessage[];
  /** 用户说一句做的操作，说的话在 `values.text`。最后一条是用户说的、还没有回答时， 界面上有“再试一次”，做的是同一个操作，但没有 `values.text`：照存着的再问 */
  action: Action;
  /** 还没有说过话时显示的，如能聊什么 */
  empty: string;
} | /** 自己走动的时间：只写 `to` 是倒计时，只写 `from` 是从那时起过了多久，都写还有进度。 都是 `time.now` 那样的毫秒数。到点不会运行应用，也不会通知 */ {
  type: "timer";
  label?: string | null;
  from?: number | null;
  to?: number | null;
  /** 停在这个时刻不走了 */
  paused_at?: number | null;
  /** 到点后显示的话 */
  done?: string | null;
};

/** 应用现在最要紧的一条，如 { label: "这个月", value: "¥3,404" }。`mini` 和 `todos` 只能写一样。 */
type Glance = {
  /** 最多 10 个字，超过会截短 */
  label: string;
  /** 写好单位，超过 14 个字会截短 */
  value: string;
  /** 最多 31 个数，多了只画最后的 */
  mini?: Mini | null;
  /** 最前面的几件事，只显示前 3 件 */
  todos?: GlanceTodo[];
};

/** 不带说明的小图，看个大概。 */
type Mini = {
  kind: MiniKind;
  /** 从旧到新。`trend` 写原来的数；`days` 写做到了几成，0 到 1，不是次数、杯数：目标 8 杯喝了 6 杯写 0.75，超过目标写 1 */
  values: number[];
};

type MiniKind = "trend" | "days";

/** 要点里的一件事，只能看。 */
type GlanceTodo = {
  text: string;
  done?: boolean;
};

/** 图标，选最像应用用途的 */
type Icon = "wallet" | "coins" | "chart" | "calculator" | "cart" | "tag" | "receipt" | "checklist" | "note" | "book" | "calendar" | "clock" | "hourglass" | "bell" | "repeat" | "file" | "folder" | "download" | "box" | "image" | "camera" | "music" | "video" | "mic" | "globe" | "news" | "mail" | "chat" | "link" | "search" | "translate" | "code" | "terminal" | "home" | "car" | "plane" | "pin" | "sun" | "rain" | "drop" | "leaf" | "paw" | "food" | "cup" | "heart" | "pill" | "sport" | "moon" | "scale" | "person" | "people" | "gift" | "star" | "game" | "bulb" | "wrench" | "briefcase" | "school" | "baby" | "bottle" | "meal" | "bath" | "bed" | "syringe" | "tooth" | "run" | "bike" | "bus" | "plant" | "smile" | "clothes" | "backpack" | "blocks" | "circles" | "diamond" | "hexagon" | "waves" | "petals";

type Tab = {
  label: string;
  children: View[];
};

type TabsStyle = "pages";

type TextStyle = "title" | "strong" | "hint" | "article" | "copy";

type StatStyle = "main";

type Tag = {
  /** 最多 12 个字，超过会截短 */
  text: string;
  /** 是好事、坏事还是要留意；只是分类就不写 */
  tone?: Tone | null;
};

type Tone = "good" | "bad" | "warn";

type ListItem = {
  /** 每一条不同，而且不随位置变，如编号 */
  key: string;
  icon?: Icon | null;
  /** 代替图标的缩略图，写法和 `image` 的 `path` 一样；要有 `title` */
  image?: string | null;
  /** 属于哪一类，同一类用同一种颜色；不写就是应用的颜色 */
  color?: Color | null;
  /** 类别的名字，最多 12 个字，超过会截短。外面的 column 写了 `search`，就能按它筛 */
  category?: string | null;
  title?: string | null;
  subtitle?: string | null;
  /** 右边突出的值，如金额 */
  value?: string | null;
  /** 对值的补充，如 "−¥100" */
  value_note?: string | null;
  tags?: Tag[];
  /** 0 到 1 */
  progress?: number | null;
  /** 如每天有没有做到，最多 120 个数，多了只画最后的 */
  mini?: Mini | null;
  /** 直接放在这一行里的，如勾选框；和 `title` 至少写一样。 要做的事：写 `title`、`tags` 等，这里放一个 `"style": "task"` 的勾选框，它就在最前面 */
  children?: View[];
  /** 点这一行做的操作；和 `detail` 只能写一样 */
  action?: Action | null;
  /** 点这一行弹出的内容：全部信息、改它的表单、删除按钮等 */
  detail?: View[];
  /** 对这一条常做的操作，最多 3 个：手机上往左滑这一行就露出来，也总在弹出的内容里，`detail` 里不要重复写 */
  quick?: QuickAction[];
};

/** 图标的颜色 */
type Color = "red" | "orange" | "amber" | "green" | "teal" | "blue" | "indigo" | "purple" | "pink" | "brown" | "gray";

/** 点了之后交给 `act` 的内容。 */
type Action = {
  /** 操作名，由你自己起，如 "add" */
  name: string;
  /** 带给 `act` 的数据，如这一条的编号 */
  data?: JsonValue;
};

/** 对列表里一条常做的操作，如“明天再做”。 */
type QuickAction = {
  /** 最多 12 个字，超过会截短 */
  label: string;
  action: Action;
  icon?: Icon | null;
  /** 不能写 main */
  style?: ButtonStyle | null;
};

type ButtonStyle = "primary" | "danger" | "main";

type CheckStyle = "task" | "switch";

/** 表单里的一项。 */
type Field = {
  /** 在 `values` 里的名字 */
  name: string;
  label: string;
  /** file 是由用户当场选一个文件，值是文件名；`act` 里用 `fs.read` 等读它，`path` 写 `picked:字段名`，那项权限写 `[{"picked": "file"}]` */
  kind: FieldKind;
  /** 只用于 file：要的是一张照片。手机上用户可以当场拍，也可以从相册选；电脑上选一个图片文件。用 `fs.read_image` 读 */
  photo?: boolean;
  /** 一开始填着的 */
  value?: string | null;
  required?: boolean;
  /** 只用于 select 和 multi，而且必须写 */
  options?: Choice[] | null;
  /** 只用于 number；两个都写就有加减按钮 */
  min?: number | null;
  max?: number | null;
  /** 怎么填，一句话 */
  hint?: string | null;
};

type FieldKind = "text" | "multiline" | "number" | "date" | "time" | "select" | "multi" | "toggle" | "file";

/** 一个选项：只有字就直接写文字；分类配上图标和颜色，更好认。 */
type Choice = string | ChoiceLook;

type ChoiceLook = {
  /** 显示的字，选了它 `values` 里就是这个 */
  label: string;
  icon?: Icon | null;
  color?: Color | null;
};

type ChartKind = "bar" | "line" | "share" | "range";

type Point = {
  label: string;
  /** 图里有几组数时，按 `series` 的顺序写成一列，如 [128, 82] */
  value: Values;
};

type Values = number | number[];

/** 日历里的一天。 */
type Day = {
  /** "2026-12-27"，在 `month` 里；写了 `from`、`to` 的，在它们之间 */
  date: string;
  /** 深浅，1 到 4 */
  level?: number | null;
  /** 正在看的那一天 */
  selected?: boolean;
  /** 日期下面的几个字 */
  text?: string | null;
  /** 点这一天做的操作；和 `detail` 只能写一样 */
  action?: Action | null;
  /** 点这一天弹出的内容 */
  detail?: View[];
};

/** 日程里的一件事。 */
type Entry = {
  /** 每一件不同 */
  key: string;
  /** "09:30" */
  start: string;
  /** 不写就是只有开始的时刻 */
  end?: string | null;
  title: string;
  note?: string | null;
  /** 属于哪一类，同一类用同一种颜色 */
  color?: Color | null;
  /** 点它做的操作；和 `detail` 只能写一样 */
  action?: Action | null;
  /** 点它弹出的内容 */
  detail?: View[];
};

type ChatMessage = {
  /** 谁说的 */
  role: ChatRole;
  text: string;
};

/** 对话里的一句是谁说的。 */
type ChatRole = "user" | "model";

/** 用户的一次操作，`act` 的第一个参数。 */
type UiAction = {
  /** 操作名 */
  name: string;
  /** 部件里写的 `data`，没写是 null */
  data: any;
  /** 表单里填的，都是文字，没填的是空文字；开关是 "true" 或 "false"，多选的一行一个，选文件的是文件名； 勾选框是 `checked`："true" 或 "false"，勾选之后的样子；换先后是 `order` 和 `key`，见 `list` 的 `reorder` */
  values: Record<string, string>;
};

/** 画布：应用自己画的一块，能动、能拖。写法：export const board: Canvas = { draw(stage, env) { … }, … }，
 * 再在 view 里放 { type: "canvas", name: "board", … }。它在打开着的界面里一直开着，状态放在模块的变量里；
 * 不能用任何能力（state、time 等），要显示的从 data 来，用户做了什么用 env.send 交给 act */
interface Canvas {
  /** 把现在该有的图形全部摆一遍。每次有事件、数据变了之后都会自动再叫；没再摆的图形会消失 */
  draw(stage: Stage, env: CanvasEnv): void;
  /** 用户做了什么 */
  event?(e: CanvasEvent, env: CanvasEnv): void;
  /** 打开时、数据变了、发出的操作做完后叫：照它重设自己的状态 */
  data?(data: any, env: CanvasEnv): void;
}

interface CanvasEnv {
  /** 部件里写的 data */
  data: any;
  theme: CanvasTheme;
  /** 有多宽（像素），不能改；手机上约 340，宽的到 900。高度用 stage.height 定 */
  width: number;
  /** 现在的毫秒数 */
  now: number;
  /** 告诉应用用户做完了一件事，会调用 act：name 是操作名，data 是带的数据。拖动时不发，松手才发 */
  send(name: string, data?: JsonValue): void;
  /** true：以后每一帧叫一次 event（type 是 "frame"），只给游戏用，不玩时关掉 */
  frames(on: boolean): void;
  /** 发一个或几个短音，部件要写 sound: true。只在用户碰过之后响，用户可能静音，所以画面上也要看得出来 */
  sound(s: CanvasSound | CanvasSound[]): void;
  /** 0 到 1 的随机数 */
  random(): number;
  /** 一段字大约多宽 */
  textWidth(text: string, size?: number, weight?: number): number;
}

interface CanvasSound {
  /** 音高，每秒振动几次，50 到 6000；中音 do 是 262，高八度就乘 2 */
  pitch: number;
  /** 响完时滑到多高，不写就不变 */
  to?: number;
  /** 多长，10 到 1000 毫秒，默认 120 */
  ms?: number;
  /** 过多少毫秒再响，最多 2000；几个接起来就是一小段曲子 */
  after?: number;
  /** soft 柔和（默认），bright 清亮，buzz 电子音，bell 铃声，noise 沙沙声：撞击、爆炸 */
  tone?: "soft" | "bright" | "buzz" | "bell" | "noise";
  /** 0 到 1，默认 0.6 */
  volume?: number;
}

/** 都是能直接用的颜色，跟着用户的外观和深浅变；不要写死别的底色和字的颜色 */
interface CanvasTheme {
  bg: string;
  /** 卡片的底 */
  surface: string;
  /** 凹下去的底，如一栏 */
  sunken: string;
  ink: string;
  /** 次要的字 */
  muted: string;
  faint: string;
  line: string;
  /** 突出的颜色，和放在它上面的字 */
  accent: string;
  accentInk: string;
  accentSoft: string;
  bad: string;
  badSoft: string;
  /** 每种颜色有实色、浅底、浅底上的字 */
  hues: Record<Color, { solid: string; soft: string; ink: string }>;
  dark: boolean;
  /** 用户要减少动态 */
  reduced: boolean;
  /** 圆角 */
  radius: number;
}

interface Stage {
  /** 整块多高 */
  height(n: number): void;
  /** 放一个图形。id 每个不同，同一样东西一直用同一个 id，它才会滑过去。paint 里左上角是 (0, 0)；影子可以画出框外 36 像素 */
  put(id: string, props: ShapeProps, paint?: (g: Pen, w: number, h: number) => void): void;
}

interface ShapeProps {
  x: number;
  y: number;
  w: number;
  h: number;
  /** 谁在上面 */
  z?: number;
  /** 绕中心缩放 */
  scale?: number;
  /** 绕中心转，弧度 */
  rotate?: number;
  opacity?: number;
  /** 上面这些数变了会自己动过去：用多少毫秒，默认 220；0 是马上（用了 frames 时默认 0） */
  ease?: number;
  curve?: "out" | "linear" | "inout" | "spring";
  /** 动到了，发一个 arrived */
  told?: boolean;
  /** 是什么，给看不见屏幕的人；能按、能拖的一定要写 */
  label?: string;
  /** 能点，点了收到 tap。按下的样子由系统画 */
  tap?: boolean;
  /** 能拖：true 是手指按住一会儿拿起来（不妨碍滚动页面），"now" 是马上。拖的时候系统让它跟手，松手收到 drop，再滑到 put 里写的位置 */
  drag?: boolean | "now";
  axis?: "x" | "y";
  /** 拖的时候不出画布 */
  inside?: boolean;
  /** 收到 down、move、up：要一直知道手指在哪时用，如画画、滑着选 */
  pointer?: boolean;
  /** 自己跟着手指或鼠标，如游戏的挡板；位置从 follow 事件得到；手指没在动时也听 put 里写的 */
  follow?: "x" | "y";
  /** 部件写了 zoom 时：放大后也留在原处、不变大，如工具条、分数。x、y 照没有放大时的写 */
  fixed?: boolean;
  /** 在这里放一个真的输入框 */
  input?: { value?: string; placeholder?: string; focus?: boolean };
}

type CanvasEvent =
  | { type: "tap"; id: string; x: number; y: number }
  /** move 的 over 是手指现在在哪个图形上 */
  | { type: "down" | "move" | "up"; id: string; x: number; y: number; over: string | null }
  /** cx、cy 是它的中心现在在哪；back 是拖到一半取消了。能放大时，pointer 的图形在两指落下时也收到 back：正画的这一笔不算，去掉它，不会再有 up */
  | { type: "grab" | "drag" | "drop" | "back" | "follow"; id: string; x: number; y: number; cx: number; cy: number }
  /** id 是焦点在哪个图形上，没有就是 null */
  | { type: "key"; key: string; down: boolean; repeat: boolean; id: string | null }
  | { type: "input" | "submit" | "blur"; id: string; value: string }
  | { type: "cancel" | "arrived"; id: string }
  /** 用户要离开了：去别的页面、切到后台、锁屏。还没存的进度这时用 env.send 存，只发一次；只有短短一会儿，不保证存得上，要紧的平时就存。只是滚出去看不见，不会收到 */
  | { type: "leave" }
  /** 刚才看不见，停过；游戏这时该先暂停 */
  | { type: "resume" }
  /** dt 是离上一帧多少秒 */
  | { type: "frame"; dt: number };

interface CanvasGradient {
  addColorStop(at: number, color: string): void;
}

/** 和网页的 Canvas 2D 一样，只有这些；图片用 image，不能读出画好的内容。写字用 text，画图标用 path */
interface Pen {
  /** y 是字的上边，middle 时是中间。给了 width：太长就换行（最多 lines 行，默认 1）再省略，align 是在 x 到 x+width 之间怎么排 */
  text(text: string, x: number, y: number, o?: { size?: number; weight?: number; color?: string; align?: "left" | "center" | "right"; width?: number; lines?: number; middle?: boolean }): void;
  /** 画一张图片，name 是部件的 images 里写的名字。默认整张放进这个框里（contain），cover 是填满、裁掉边。
   * 图有多大、取到没有都不会告诉你；没取到时系统会在这里画出说明。只要一角的，先 clip 再画大一点。图形要写 label */
  image(name: string, x: number, y: number, w: number, h: number, o?: { fit?: "contain" | "cover" }): void;
  /** SVG 的路径 */
  path(d: string, o: { fill?: string; stroke?: string; width?: number }): void;
  fillStyle: string | CanvasGradient;
  strokeStyle: string | CanvasGradient;
  lineWidth: number;
  lineCap: "butt" | "round" | "square";
  lineJoin: "bevel" | "round" | "miter";
  lineDashOffset: number;
  globalAlpha: number;
  shadowColor: string;
  shadowBlur: number;
  shadowOffsetX: number;
  shadowOffsetY: number;
  beginPath(): void;
  closePath(): void;
  moveTo(x: number, y: number): void;
  lineTo(x: number, y: number): void;
  quadraticCurveTo(cx: number, cy: number, x: number, y: number): void;
  bezierCurveTo(ax: number, ay: number, bx: number, by: number, x: number, y: number): void;
  arc(x: number, y: number, r: number, from: number, to: number, back?: boolean): void;
  arcTo(ax: number, ay: number, bx: number, by: number, r: number): void;
  ellipse(x: number, y: number, rx: number, ry: number, turn: number, from: number, to: number): void;
  rect(x: number, y: number, w: number, h: number): void;
  roundRect(x: number, y: number, w: number, h: number, r: number | number[]): void;
  fill(): void;
  stroke(): void;
  clip(): void;
  fillRect(x: number, y: number, w: number, h: number): void;
  strokeRect(x: number, y: number, w: number, h: number): void;
  clearRect(x: number, y: number, w: number, h: number): void;
  save(): void;
  restore(): void;
  translate(x: number, y: number): void;
  rotate(a: number): void;
  scale(x: number, y: number): void;
  setLineDash(dash: number[]): void;
  createLinearGradient(ax: number, ay: number, bx: number, by: number): CanvasGradient;
  createRadialGradient(ax: number, ay: number, ar: number, bx: number, by: number, br: number): CanvasGradient;
}

/** 写法：export async function view(context: Context): Promise<View> { ... }。描述现在的界面，打开和每次变化后都会调用。
 * 只能用 state.get、state.list、time.now */
type ViewFunction = (context: Context) => Promise<View>;

/** 写法：export async function act(a: UiAction, context: Context): Promise<string | void> { ... }。处理用户的一次操作，
 * 可以返回一句话告诉用户做了什么；之后会重新调用 view。
 * 画布里自己记的（如游戏的进度）不用返回：只存了自己的数据时，不出提示 */
type ActFunction = (a: UiAction, context: Context) => Promise<string | void>;

/** 写法：export default async function (message: Message, context: Context) { ... }
 * 处理事件时可以返回一句话，说明做了什么。 */
type Actor = (message: Message, context: Context) => Promise<unknown>;
