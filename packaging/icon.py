#!/usr/bin/env python3
"""从下面这一份图形生成各处的图标。换图标只改“图形”一节，再运行一次：
  python3 packaging/icon.py          写出全部文件（要 Pillow）
  python3 packaging/icon.py --check  只看写成文字的那几个是不是最新的
"""
import math
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# ---- 图形：安卓自适应图标的画布，108×108，桌面只露出中间的 72×72 ----

# 底：从哪里渐变到哪里，[位置, 颜色]
BACK = ((30, 18), (78, 90), [(0, "#3a35b8"), (0.6, "#7a4fd6"), (1, "#f0809a")])
# 星：中心、外圈和内圈的半径、转多少度、角磨圆多少
STAR = {"at": (62.82, 44.76), "far": 12.18, "near": 6.3336, "turn": 14, "round": 5.04}
STAR_COLORS = ["#fff0b8", "#ffc247"]
# 三道拖尾：从尾到头；从透明渐变到白
TAILS = [(33.42, 55.26, 45.18, 43.5), (32.58, 74.58, 48.54, 58.62), (53.58, 76.68, 64.5, 65.76)]
TAIL_WIDTH = 7.14
TAIL_COLOR, FAINT = "#ffffff", 0.08
# 只有一种颜色时（主题图标）拖尾是实心的，短一些
PLAIN_TAILS = [(35.1, 53.58, 43.5, 45.18), (33.42, 73.74, 46.02, 61.14), (56.1, 74.16, 63.66, 66.6)]
PLAIN_WIDTH = 6.72
# 通知、菜单栏里很小：离星再远一点，免得糊在一起。画布是这一块正方形
SMALL_TAILS = [(32.4, 56.3, 40.2, 48.5), (31, 76.2, 45.2, 62), (54.4, 77.8, 63, 69.2)]
SMALL_WIDTH = 6.6
SMALL_BOX = (26.2, 28.2, 53.6)

VISIBLE = (18, 18, 72)
# ---- 图形到此为止 ----


def star(s=STAR):
    """五角星的十个点；边再加一圈 `round` 宽的圆头线，角就圆了。"""
    out = []
    for i in range(10):
        a = math.radians(s["turn"] - 90 + 36 * i)
        r = s["near"] if i % 2 else s["far"]
        out.append((s["at"][0] + r * math.cos(a), s["at"][1] + r * math.sin(a)))
    return out


def star_line():
    (x, y), r = STAR["at"], STAR["far"] + STAR["round"] / 4
    return (x - r, y - r), (x + r, y + r), list(zip((0, 1), STAR_COLORS))


def tail_line(t):
    x1, y1, x2, y2 = t
    by = TAIL_WIDTH * 0.47
    return (x1 - by, y1 + by), (x2, y2), [(0, TAIL_COLOR, FAINT), (1, TAIL_COLOR, 1)]


n = lambda x: f"{x:.2f}".rstrip("0").rstrip(".")
path = lambda points: "M" + "L".join(f"{n(x)} {n(y)}" for x, y in points)
star_path = lambda: path(star()) + "Z"
tail_path = lambda t: path([t[:2], t[2:]])

# ---- 网页 ----


def svg():
    defs = []

    def paint(name, line):
        (x1, y1), (x2, y2), stops = line
        defs.append(
            f'<linearGradient id="{name}" gradientUnits="userSpaceOnUse" x1="{n(x1)}" y1="{n(y1)}" x2="{n(x2)}" y2="{n(y2)}">'
            + "".join(f'<stop offset="{s[0]}" stop-color="{s[1]}"' + (f' stop-opacity="{s[2]}"' if s[2:] else "") + "/>" for s in stops)
            + "</linearGradient>"
        )
        return f"url(#{name})"

    x, y, size = VISIBLE
    body = f'<rect x="{x}" y="{y}" width="{size}" height="{size}" rx="{n(size * 0.225)}" fill="{paint("back", BACK)}"/>\n'
    for i, t in enumerate(TAILS):
        body += f'<path d="{tail_path(t)}" stroke="{paint(f"tail{i}", tail_line(t))}" stroke-width="{TAIL_WIDTH}" stroke-linecap="round"/>\n'
    gold = paint("star", star_line())
    body += f'<path d="{star_path()}" fill="{gold}" stroke="{gold}" stroke-width="{STAR["round"]}" stroke-linejoin="round"/>\n'
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{x} {y} {size} {size}">\n'
        f"<!-- 由 packaging/icon.py 生成，不要直接改 -->\n<defs>{''.join(defs)}</defs>\n{body}</svg>\n"
    )


# ---- 安卓 ----

HEAD = '<?xml version="1.0" encoding="utf-8"?>\n<!-- 由 packaging/icon.py 生成，不要直接改 -->\n'
SPACES = 'xmlns:android="http://schemas.android.com/apk/res/android" xmlns:aapt="http://schemas.android.com/aapt"'


def argb(color, alpha=1):
    return f"#{round(alpha * 255):02x}{color[1:]}"


def gradient(where, line):
    (x1, y1), (x2, y2), stops = line
    items = "".join(f'<item android:offset="{s[0]}" android:color="{argb(*s[1:])}"/>' for s in stops)
    return (
        f'    <aapt:attr name="android:{where}"><gradient android:type="linear" android:startX="{n(x1)}" android:startY="{n(y1)}"'
        f' android:endX="{n(x2)}" android:endY="{n(y2)}">{items}</gradient></aapt:attr>\n'
    )


def vector(body, dp=108, view=108):
    return (
        f'{HEAD}<vector {SPACES} android:width="{dp}dp" android:height="{dp}dp"'
        f' android:viewportWidth="{n(view)}" android:viewportHeight="{n(view)}">\n{body}</vector>\n'
    )


def android_back():
    return vector('  <path android:pathData="M0 0h108v108h-108z">\n' + gradient("fillColor", BACK) + "  </path>\n")


def android_front():
    out = ""
    for t in TAILS:
        out += f'  <path android:pathData="{tail_path(t)}" android:strokeWidth="{TAIL_WIDTH}" android:strokeLineCap="round">\n'
        out += gradient("strokeColor", tail_line(t)) + "  </path>\n"
    out += f'  <path android:pathData="{star_path()}" android:strokeWidth="{STAR["round"]}" android:strokeLineJoin="round">\n'
    return vector(out + gradient("fillColor", star_line()) + gradient("strokeColor", star_line()) + "  </path>\n")


def android_plain(tails, width, indent="  "):
    white = 'android:strokeColor="#fff"'
    return (
        f'{indent}<path android:pathData="{"".join(map(tail_path, tails))}" {white} android:strokeWidth="{width}" android:strokeLineCap="round"/>\n'
        f'{indent}<path android:pathData="{star_path()}" android:fillColor="#fff" {white} android:strokeWidth="{STAR["round"]}" android:strokeLineJoin="round"/>\n'
    )


def android_small():
    x, y, size = SMALL_BOX
    # 四周各留 1dp
    pad = size / 22
    body = f'  <group android:translateX="{n(pad - x)}" android:translateY="{n(pad - y)}">\n'
    return vector(body + android_plain(SMALL_TAILS, SMALL_WIDTH, "    ") + "  </group>\n", 24, size + 2 * pad)


# ---- 图片 ----


def mask(size, box, draw_on):
    """画成黑白的，放大几倍再缩小，边才顺。`box`：画布上的哪一块。"""
    from PIL import Image, ImageDraw

    big = size * (4 if size > 512 else 8)
    im = Image.new("L", (big, big))
    k = big / box[2]
    draw_on(ImageDraw.Draw(im), lambda x, y: ((x - box[0]) * k, (y - box[1]) * k), k)
    return im.resize((size, size), Image.LANCZOS)


def stroke(points, width):
    def on(d, to, k):
        r = width * k / 2
        at = [to(*p) for p in points]
        d.line(at, fill=255, width=round(2 * r))
        for x, y in at:
            d.ellipse((x - r, y - r, x + r, y + r), fill=255)

    return on


def star_shape(d, to, k):
    points = star()
    d.polygon([to(*p) for p in points], fill=255)
    stroke([*points, points[0]], STAR["round"])(d, to, k)


def shade(size, box, line):
    from PIL import Image

    (x1, y1), (x2, y2), stops = line
    stops = [(s[0], [int(s[1][i : i + 2], 16) for i in (1, 3, 5)] + [255 * (s[2] if s[2:] else 1)]) for s in stops]
    dx, dy = x2 - x1, y2 - y1
    out = []
    for j in range(size):
        for i in range(size):
            x, y = box[0] + (i + 0.5) * box[2] / size, box[1] + (j + 0.5) * box[2] / size
            t = min(1, max(0, ((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy)))
            a, b = next((a, b) for a, b in zip(stops, stops[1:]) if t <= b[0])
            f = (t - a[0]) / (b[0] - a[0])
            out.append(tuple(round(p + (q - p) * f) for p, q in zip(a[1], b[1])))
    im = Image.new("RGBA", (size, size))
    im.putdata(out)
    return im


def picture(size, margin, corner):
    """圆角方形，四周留 `margin`（占整张的几分之几）；`corner`：圆角占方形的几分之几。"""
    from PIL import Image, ImageChops

    inner = VISIBLE[2]
    whole = inner / (1 - 2 * margin)
    box = (VISIBLE[0] - margin * whole, VISIBLE[1] - margin * whole, whole)
    im = Image.new("RGBA", (size, size))

    def put(line, shape):
        top = shade(size, box, line)
        top.putalpha(ImageChops.multiply(top.getchannel("A"), mask(size, box, shape)))
        im.alpha_composite(top)

    def square(d, to, k):
        a, b = to(*VISIBLE[:2]), to(VISIBLE[0] + inner, VISIBLE[1] + inner)
        d.rounded_rectangle((*a, *b), corner * inner * k, fill=255)

    put(BACK, square)
    for t in TAILS:
        put(tail_line(t), stroke([t[:2], t[2:]], TAIL_WIDTH))
    put(star_line(), star_shape)
    return im


def menu(size):
    """Mac 菜单栏：只用透明度，颜色由系统填。"""
    from PIL import Image, ImageChops

    x, y, inner = SMALL_BOX
    pad = inner / 20
    box = (x - pad, y - pad, inner + 2 * pad)
    alpha = mask(size, box, star_shape)
    for t in SMALL_TAILS:
        alpha = ImageChops.lighter(alpha, mask(size, box, stroke([t[:2], t[2:]], SMALL_WIDTH)))
    im = Image.new("RGBA", (size, size))
    im.putalpha(alpha)
    return im


RES = "android/res/drawable"
TEXTS = {
    "crates/core/src/web/assets/icon.svg": svg,
    f"{RES}/icon_back.xml": android_back,
    f"{RES}/icon_front.xml": android_front,
    f"{RES}/icon_plain.xml": lambda: vector(android_plain(PLAIN_TAILS, PLAIN_WIDTH)),
    f"{RES}/icon_small.xml": android_small,
}
PICTURES = {
    # Linux 的程序列表、窗口和托盘
    "crates/desktop/icons/icon.png": lambda: picture(256, 0.03, 0.225),
    # Mac 的图标自己带圆角，四周留空，和别的程序一样大（1024 里占 824）
    "crates/desktop/icons/mac.png": lambda: picture(1024, 100 / 1024, 0.225),
    "crates/desktop/icons/menu.png": lambda: menu(44),
}


def stale():
    return [f for f, make in TEXTS.items() if (ROOT / f).read_text(encoding="utf-8") != make()]


if __name__ == "__main__":
    if sys.argv[1:] == ["--check"]:
        old = stale()
        sys.exit(f"不是最新的，运行 python3 packaging/icon.py：{'、'.join(old)}" if old else 0)
    for f, make in TEXTS.items():
        (ROOT / f).write_text(make(), encoding="utf-8")
    for f, make in PICTURES.items():
        make().save(ROOT / f, optimize=True)
