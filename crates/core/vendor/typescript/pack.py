#!/usr/bin/env python3
"""从 npm 的 typescript 包取出需要的文件，原样打包成 bundle.json.zz（zlib 压缩的 {文件名: 内容}）。
用法：python3 -I pack.py typescript-6.0.3.tgz   （先核对 README.md 里的校验和）"""
import json, pathlib, sys, tarfile, zlib

# 去掉了沙箱里没有的部分：Intl、SharedArrayBuffer、WeakRef、DOM
LIBS = """es5 es2015.core es2015.collection es2015.generator es2015.iterable es2015.promise
es2015.proxy es2015.reflect es2015.symbol es2015.symbol.wellknown es2016.array.include
es2017.object es2017.string es2017.date es2018.asyncgenerator es2018.asynciterable
es2018.promise es2018.regexp es2019.array es2019.object es2019.string es2019.symbol
es2020.string es2020.promise es2020.symbol.wellknown es2020.number es2021.promise
es2021.string es2022.array es2022.error es2022.object es2022.string es2022.regexp
es2023.array es2023.collection""".split()

here = pathlib.Path(__file__).parent
with tarfile.open(sys.argv[1]) as tar:
    read = lambda name: tar.extractfile("package/" + name).read()
    names = ["typescript.js"] + [f"lib.{l}.d.ts" for l in LIBS]
    files = {n: read("lib/" + n).decode() for n in names}
    for n in ["LICENSE.txt", "ThirdPartyNoticeText.txt"]:
        (here / n).write_bytes(read(n))
text = json.dumps(files, ensure_ascii=False, separators=(",", ":")).encode()
(here / "bundle.json.zz").write_bytes(zlib.compress(text, 9))
