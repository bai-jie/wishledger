#!/usr/bin/env python3
"""写出编译进程序的第三方代码的许可证清单，各种安装包都带一份。

用法：licenses.py 输出文件 目标平台 Cargo.toml…
  例如 packaging/licenses.py THIRD-PARTY-LICENSES.txt x86_64-unknown-linux-gnu Cargo.toml crates/desktop/Cargo.toml
目标平台是安卓时，再加上 Kotlin 标准库的。要 cargo；依赖的源码不在本机时会下载。

有哪个的许可证不在下面的 ALLOWED 里，或找不到原文，就说出来并失败：先看清楚能不能再分发。
"""

import collections, json, pathlib, re, subprocess, sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
# 都允许编译后再分发，只要附上原文和声明。MPL-2.0 还要说明源码在哪里，清单里有地址
ALLOWED = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0",
    "CDLA-Permissive-2.0", "ISC", "MIT", "MIT-0", "MPL-2.0", "OpenSSL", "Unicode-3.0", "Unicode-DFS-2016", "Unlicense", "Zlib",
}
NAME = re.compile(r"^(un)?(licen[sc]e|copying|notice|copyright)", re.I)
CODE = {".rs", ".py", ".go", ".c", ".h", ".js", ".ts", ".json", ".toml", ".html", ".yml"}
# 不在 crates.io 的包里、但编译进来了的：名字、许可证、哪里来的、packaging/licenses 里的原文
EXTRA = [
    ("Rust 标准库", "MIT OR Apache-2.0", "https://github.com/rust-lang/rust", ["Apache-2.0"]),
    ("wasi-libc（在应用沙箱的 engine.wasm 里）", "MIT", "https://github.com/WebAssembly/wasi-libc", ["wasi-libc"]),
    ("Phosphor Icons", "MIT", "https://github.com/phosphor-icons/core", ["phosphor-icons"]),
    ("Adobe cmap-resources（“PDF 读取”里的中文编码表）", "BSD-3-Clause", "https://github.com/adobe-type-tools/cmap-resources", ["adobe-cmap"]),
]
KOTLIN = ("Kotlin 标准库", "Apache-2.0", "https://github.com/JetBrains/kotlin", ["Apache-2.0"])


def allowed(expression):
    """SPDX 表达式里，有没有一种选法全在 ALLOWED 里。"""
    words = re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))

    def either():
        ok = both()
        while words[:1] == ["OR"]:
            words.pop(0)
            ok = both() or ok
        return ok

    def both():
        ok = one()
        while words[:1] == ["AND"]:
            words.pop(0)
            ok = one() and ok
        return ok

    def one():
        if not words:
            return False
        w = words.pop(0)
        if w == "(":
            ok = either()
            return words[:1] == [")"] and bool(words.pop(0)) and ok
        if words[:1] == ["WITH"]:
            words.pop(0)
            w += " WITH " + (words.pop(0) if words else "")
        return w in ALLOWED

    return either() and not words


def packages(manifest, target):
    """真的会编译进去的包：从程序出发，只跟着普通依赖走，不算构建和测试用的。"""
    command = ["cargo", "metadata", "--locked", "--format-version=1", "--filter-platform", target, "--manifest-path", manifest]
    m = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
    nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
    todo, seen = list(m["workspace_members"]), set()
    while todo:
        if (i := todo.pop()) not in seen:
            seen.add(i)
            todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return [p for p in m["packages"] if p["id"] in seen and p["source"]]


def texts(p):
    """包里全部许可证文件，也包括它带着的 C 代码的。"""
    root = pathlib.Path(p["manifest_path"]).parent
    named = [root / p["license_file"]] if p["license_file"] else []
    found = [f for f in root.rglob("*") if NAME.match(f.name) and f.is_file() and f.suffix.lower() not in CODE]
    return [clean(f.read_text("utf-8", "replace")) for f in sorted({*found, *(f for f in named if f.is_file())})]


def clean(text):
    return "\n".join(l.rstrip() for l in text.replace("\r", "").strip("\n").split("\n"))


def standard(name):
    f = HERE / "licenses" / f"{name}.txt"
    return clean(f.read_text("utf-8")) if f.is_file() else None


def main(out, target, *manifests):
    found = {(p["name"], p["version"]): p for m in manifests for p in packages(m, target)}
    # 引擎编译好了放在仓库里，目标平台不同
    engine = {(p["name"], p["version"]): p for p in packages(str(ROOT / "crates/engine/Cargo.toml"), "wasm32-wasip1")}
    bad, rows, all_texts = [], [], collections.OrderedDict()

    def add(name, license, where, its):
        if not license or not allowed(license):
            bad.append(f"{name}：许可证是 {license or '（没有写）'}")
        rows.append(f"{name}\n    {license}\n    {where}")
        for t in its:
            all_texts.setdefault(t, []).append(name)

    for (name, version), p in sorted({**engine, **found}.items()):
        its, shown = texts(p), f"{name} {version}"
        if not its:
            # 包里漏了的：先找从它的仓库复制来的（有作者的名字），再找通用的；几选一的，有一份就够
            license, repository = p["license"] or "", re.search(r"github\.com/([^/]+)/([^/.]+)", p["repository"] or "")
            ids = ["--".join(repository.groups())] if repository else []
            ids += [license, *re.split(r" OR |/", license)]
            its = [t for i in ids if (t := standard(i))][:1]
        if not its:
            bad.append(f"{shown}：找不到许可证的原文（{p['license']}，{p['repository']}），把它仓库里的放进 packaging/licenses/作者--仓库.txt")
        by = f"\n    作者：{', '.join(re.sub(' *<.*', '', a) for a in p['authors'])}" if p["authors"] else ""
        add(shown, p["license"], (p["repository"] or f"https://crates.io/crates/{name}/{version}") + by, its)
    for name, license, where, files in [*EXTRA, *([KOTLIN] if "android" in target else [])]:
        its = [standard(f) for f in files]
        if None in its:
            bad.append(f"{name}：packaging/licenses 里缺原文")
        add(name, license, where, [t for t in its if t])
    if bad:
        sys.exit("这些要先看清楚能不能放进安装包：\n  " + "\n  ".join(bad))
    line = "\n\n" + "=" * 80 + "\n"
    head = "wishledger 里有下面这些第三方代码，各自的许可证原文在后面。写着几种任选（OR）的，我们选宽松的那种，不选 GPL。\nThird-party software in wishledger, followed by the license texts.\n\n"
    body = "".join(f"{line}{'、'.join(dict.fromkeys(who))}\n\n{text}" for text, who in all_texts.items())
    pathlib.Path(out).write_text(head + "\n".join(rows) + body + "\n", "utf-8")
    print(f"{out}：{len(rows)} 项，{len(all_texts)} 份原文", file=sys.stderr)


if __name__ == "__main__":
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
