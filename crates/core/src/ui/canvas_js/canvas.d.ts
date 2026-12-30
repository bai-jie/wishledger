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

