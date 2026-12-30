// 画布里的短音（crates/core/src/ui/canvas.rs）。应用只说音高、多长、音色，由这里现做；没有声音文件，不联网。
//
// 单子不可信：只认列出来的，个数、长短、音量都有上限。用户碰过这块画布才响；`may` 说不行时
// （在后台、滚出去了、上面弹出了别的，如批准）马上停，之后要再碰一下才会响。

/** 一次交来几个、一秒几个、同时几个。 */
export const SOUNDS = 16;
const A_SECOND = 20;
const VOICES = 12;
/** 全部加起来的音量，和其中一个最响多少。 */
const LOUD = 0.5;
const ONE = 0.35;
const KEY = "wishledger-quiet";

let quiet = false;
try {
  quiet = localStorage.getItem(KEY) === "1";
} catch {
  // 浏览器不让存，就只管这一次
}
const listening = new Set();
/** 静音对所有应用都算，记在这个浏览器里。 */
export const muted = () => quiet;
export function mute(yes) {
  quiet = yes;
  try {
    if (yes) localStorage.setItem(KEY, "1");
    else localStorage.removeItem(KEY);
  } catch {
    // 同上
  }
  listening.forEach((f) => f());
}

const between = (v, or, low, high) => (typeof v === "number" && Number.isFinite(v) ? Math.max(low, Math.min(high, v)) : or);

/** 音色：[波形, 滤掉多高以上的, 多响]。 */
const WAVES = { soft: ["sine", 0, 1], bright: ["triangle", 0, 1], buzz: ["square", 1800, 0.4], bell: ["sine", 0, 0.8] };

/** 一块画布的声音。`may()`：现在能不能响；`changed()`：静音开关变了。 */
export function voice(may, changed) {
  let ctx = null;
  let out;
  let noise;
  let touched = false;
  let opened = 0;
  let recent = [];
  let playing = 0;

  /** 马上停。 */
  const hush = () => {
    touched = false;
    ctx?.close().catch(() => {});
    ctx = null;
    playing = 0;
  };
  const heard = () => {
    if (quiet) hush();
    changed();
  };
  listening.add(heard);

  function open() {
    if (!ctx) {
      ctx = new AudioContext();
      opened = performance.now();
      // 几个一起响也不会太响
      const limit = ctx.createDynamicsCompressor();
      limit.threshold.value = -12;
      limit.ratio.value = 20;
      limit.attack.value = 0.002;
      out = ctx.createGain();
      out.gain.value = LOUD;
      out.connect(limit).connect(ctx.destination);
      noise = null;
    }
    if (ctx.state === "suspended") ctx.resume().catch(() => {});
  }

  function hiss() {
    noise ??= ctx.createBuffer(1, ctx.sampleRate, ctx.sampleRate);
    const data = noise.getChannelData(0);
    if (!data[1]) for (let i = 0; i < data.length; i++) data[i] = Math.random() * 2 - 1;
    const source = ctx.createBufferSource();
    source.buffer = noise;
    source.loop = true;
    return source;
  }

  function one({ pitch, to, ms, after, volume, tone }) {
    const start = ctx.currentTime + between(after, 0, 0, 2000) / 1000;
    const long = between(ms, 120, 10, 1000) / 1000;
    const end = start + long;
    const from = between(pitch, 440, 50, 6000);
    const last = between(to, from, 50, 6000);
    const kind = tone === "noise" || Object.hasOwn(WAVES, tone) ? tone : "soft";
    const [wave, cut, loud] = WAVES[kind] ?? [null, 0, 1];
    const gain = ctx.createGain();
    // 头尾都不是突然的，不会有“啪”的一声
    const top = Math.max(0.0001, between(volume, 0.6, 0, 1) * ONE * loud);
    const ring = kind === "bell" || kind === "noise";
    gain.gain.setValueAtTime(0.0001, start);
    gain.gain.exponentialRampToValueAtTime(top, start + Math.min(0.006, long / 3));
    if (!ring) gain.gain.setValueAtTime(top, start + long * 0.5);
    gain.gain.exponentialRampToValueAtTime(0.0001, end);
    gain.connect(out);
    const sources = kind === "noise" ? [hiss()] : (kind === "bell" ? [1, 2.76] : [1]).map((times) => {
      const o = ctx.createOscillator();
      o.type = wave;
      o.frequency.setValueAtTime(from * times, start);
      o.frequency.exponentialRampToValueAtTime(last * times, end);
      return o;
    });
    let into = gain;
    if (cut || kind === "noise") {
      into = ctx.createBiquadFilter();
      into.type = cut ? "lowpass" : "bandpass";
      into.frequency.setValueAtTime(cut || from, start);
      if (!cut) into.frequency.exponentialRampToValueAtTime(last, end);
      into.connect(gain);
    }
    const mine = ctx;
    playing++;
    for (const s of sources) {
      s.connect(into);
      s.start(start);
      s.stop(end + 0.02);
    }
    sources[0].onended = () => { if (mine === ctx) playing--; };
  }

  return {
    /** 用户碰了画布：浏览器只在这时让发声。 */
    touched() {
      if (quiet || !may()) return;
      touched = true;
      open();
    },
    play(list) {
      if (!Array.isArray(list) || list.length === 0) return;
      if (!touched || quiet || !may() || !ctx) return;
      const now = performance.now();
      // 浏览器一直不让响：别攒着，不然会突然一起响
      if (ctx.state !== "running" && now - opened > 500) return;
      recent = recent.filter((t) => now - t < 1000);
      for (const s of list.slice(0, SOUNDS)) {
        if (recent.length >= A_SECOND || playing >= VOICES) return;
        if (s === null || typeof s !== "object") continue;
        recent.push(now);
        one(s);
      }
    },
    /** 隔一会儿看一次：不该响了就停。 */
    check() {
      if (ctx && !may()) hush();
    },
    stop() {
      hush();
      listening.delete(heard);
    },
  };
}
