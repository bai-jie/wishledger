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

type ErrorCode = "not_found" | "already_exists" | "unsupported" | "deadlock" | "limit_exceeded" | "network" | "timeout" | "failed" | "denied" | "invalid_args" | "changed" | "cross_device" | "unavailable";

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
  /** 读取文本文件，最大 1 MB。权限：目录。 */
  function read(args: {
    /** 文件，绝对路径或以 `~/` 开头 */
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
  /** 读取任何类型的文件原样的字节，最大 3 MB。只用来读 Word、图片这类不是文本的文件，文本用 fs.read。权限：目录。 */
  function read_raw(args: {
    /** 文件，绝对路径或以 `~/` 开头 */
    path: string;
  }, options?: RequestOptions): Promise<{
    /** 原样的内容，用标准的 base64 写（账本里只记校验和） */
    data: string;
    /** 大小（字节） */
    size: number;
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
    /** 要求按这个 JSON Schema 回答，结果在回复的 `json` 里 */
    schema?: JsonValue;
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

/** 交给 actor 的消息：事件，或其他应用的请求（返回值就是回复）。 */
type Message = {
  kind: "event";
  type: string;
  payload: JsonValue;
  /** 发出事件的 actor */
  source: string;
} | {
  kind: "request";
  capability: string;
  args: JsonValue;
  /** 发出请求的应用 */
  from: string;
};

/** actor 的第二个参数 */
type Context = {
  /** 设置的当前值 */
  settings: Record<string, string>;
};

/** 用户填的内容不对时在 act 里抛出，如 throw new InputError("金额要大于 0")：只提示用户，填的内容还在，不算运行失败。先检查，再开始做：已经做了的不会退回 */
declare class InputError extends Error {}

/** 一个部件。整个界面也是一个部件。 */
type View = {
  type: "column";
  children: View[];
} | {
  type: "row";
  children: View[];
} | {
  type: "card";
  title?: string | null;
  children: View[];
} | {
  type: "text";
  text: string;
  style?: TextStyle | null;
} | {
  type: "list";
  items: ListItem[];
  /** 一条都没有时显示的话 */
  empty: string;
} | {
  type: "button";
  label: string;
  action: Action;
  style?: ButtonStyle | null;
} | {
  type: "checkbox";
  label: string;
  checked: boolean;
  action: Action;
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
  points: Point[];
};

type TextStyle = "title" | "strong" | "hint";

type ListItem = {
  /** 每一条不同，而且不随位置变，如编号 */
  key: string;
  /** 排成一行 */
  children: View[];
};

/** 点了之后交给 `act` 的内容。 */
type Action = {
  /** 操作名，由你自己起，如 "add" */
  name: string;
  /** 带给 `act` 的数据，如这一条的编号 */
  data?: JsonValue;
};

type ButtonStyle = "primary" | "danger";

/** 表单里的一项。 */
type Field = {
  /** 在 `values` 里的名字 */
  name: string;
  label: string;
  kind: FieldKind;
  /** 一开始填着的 */
  value?: string | null;
  required?: boolean;
  /** 只用于 select，而且必须写 */
  options?: string[] | null;
};

type FieldKind = "text" | "multiline" | "number" | "date" | "select";

type ChartKind = "bar" | "line";

type Point = {
  label: string;
  value: number;
};

/** 用户的一次操作，`act` 的第一个参数。 */
type UiAction = {
  /** 操作名 */
  name: string;
  /** 部件里写的 `data`，没写是 null */
  data: any;
  /** 表单里填的，都是文字，没填的是空文字；勾选框是 `checked`："true" 或 "false"，勾选之后的样子 */
  values: Record<string, string>;
};

/** 写法：export async function view(context: Context): Promise<View> { ... }。描述现在的界面，打开和每次变化后都会调用。
 * 只能用 state.get、state.list、time.now */
type ViewFunction = (context: Context) => Promise<View>;

/** 写法：export async function act(a: UiAction, context: Context): Promise<string | void> { ... }。处理用户的一次操作，
 * 可以返回一句话告诉用户做了什么；之后会重新调用 view */
type ActFunction = (a: UiAction, context: Context) => Promise<string | void>;

/** 写法：export default async function (message: Message, context: Context) { ... }
 * 处理事件时可以返回一句话，说明做了什么。 */
type Actor = (message: Message, context: Context) => Promise<unknown>;
