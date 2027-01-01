#!/usr/bin/env python3
"""展示页：不启动常驻进程，用示意数据看每个界面的各种状态。

用法：
  python3 tests/ui/showcase.py [--port 8790]        打开网址看；改了前端或数据，刷新就行
  python3 tests/ui/showcase.py --shots 输出目录 [状态或组的编号…]
      给每个状态截图（桌面、手机宽度），各拼成一张 contact-*.png，
      编号里加 dark 截深色的，加 simple 截不要动、不要透明的，加 large 截大字的，加 scroll 截往下滚了一点的，加 wear=glass 全都换上 look.glass 那套外观（tonal 等同理）；
      并列出脚本错误、横向溢出、不合布局约定的（docs/design/interaction.md）、没有准备的回复；要 Docker，镜像和 UI_BROWSER 都和 run.py 的一样
  python3 tests/ui/showcase.py --shots 输出目录 --frames [状态…]
      不截图，量不用显卡时滚动、换页每帧要多久（不写状态就量首页，约一分钟；加 slow=4 把处理器放慢到四分之一，更像手机）
  python3 tests/ui/showcase.py --shots 输出目录 --cost [动作、外观或次数…]
      不截图，量手机上滚动、换页、拖面板这些动作，每一帧主线程、样式、排版、绘制、合成各花多久（一次约一分钟）；
      数字存在 cost.json，输出目录里有 before.json（改之前的那一份）就并排比较。机器空着时才准

用的就是真正的前端（crates/core/src/web/assets/），只把 api.js 换成 showcase/api.js。
示意数据在 showcase/states/，写法见那里的 README.md；和 Rust 的类型由
`cargo test -p wishledger-core showcase` 核对。
"""

import argparse, http.server, json, os, pathlib, re, subprocess, sys, threading

HERE = pathlib.Path(__file__).resolve().parent
PAGES = HERE / "showcase"
ASSETS = HERE.parents[1] / "crates/core/src/web/assets"
SANDBOX = HERE.parents[1] / "crates/core/src/sandbox"
BROWSER = os.environ.get("UI_BROWSER") or "chromium"
IMAGE = os.environ.get("UI_IMAGE") or ("filestore-ui-check:latest" if BROWSER == "chromium" else "wishledger-ui-browsers:latest")
TYPES = {".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json", ".wasm": "application/wasm"}
# 和 http.rs 的相同，只多允许展示页自己把界面嵌进来
CSP = ("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; connect-src 'self'; worker-src 'self'; "
       "base-uri 'none'; form-action 'none'; frame-src 'self'; frame-ancestors 'self'; "
       "require-trusted-types-for 'script'; trusted-types canvas")
WORKER = "/canvas-worker.js"
WORKER_CSP = "default-src 'none'; script-src 'wasm-unsafe-eval'"


def states():
    """全部示意数据，一组一个文件，按文件名排。"""
    out = []
    for p in sorted((PAGES / "states").glob("*.json")):
        try:
            out.append({"id": p.stem.split("-", 1)[1], **json.loads(p.read_text())})
        except (ValueError, IndexError) as e:
            raise ValueError(f"{p.name}：{e}")
    return json.dumps(out).encode()


def page(path):
    """返回内容和类型；没有就是 None。"""
    if path == "/showcase/states.json":
        return states(), "application/json"
    if path in ("/", "/there/"):
        name, script = ("index.html", "main.js") if path == "/" else ("there.html", "there.js")
        html = (ASSETS / name).read_text()
        before = f'<script type="module" src="/{script}">'
        assert before in html, f"{name} 变了，不知道把 page.js 放在哪里"
        return html.replace(before, '<script src="/showcase/page.js"></script>\n' + before).encode(), "text/html"
    if path == "/showcase/":
        path = "/showcase/index.html"
    if path == "/engine.wasm":
        return (SANDBOX / "engine.wasm").read_bytes(), TYPES[".wasm"]
    if path == "/canvas-prelude.js":
        # 和 ui/canvas.rs 的 prelude() 一样，只是不列能力的名字
        base = re.search(r'const PRELUDE: &str = r#"(.*?)"#;', (SANDBOX / "engine.rs").read_text(), re.S)[1]
        return (base + "\n" + (SANDBOX.parent / "ui/canvas_js/prelude.js").read_text()).encode(), TYPES[".js"]
    folder, name = (PAGES, path[len("/showcase/"):]) if path.startswith("/showcase/") else (ASSETS, path[1:])
    if path in ("/api.js", "/characters.js", "/capabilities.js"):
        folder = PAGES
    file = folder / name
    if "/" in name or not file.is_file() or file.suffix not in TYPES:
        return None
    return file.read_bytes(), TYPES[file.suffix]


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.split("?")[0]
        try:
            got = page(path)
        except Exception as e:
            got, code = (f"展示页出错：{e}".encode(), "text/plain"), 500
        else:
            code = 200 if got else 404
        body, kind = got or ("没有这个文件".encode(), "text/plain")
        self.send_response(code)
        self.send_header("Content-Type", f"{kind}; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Security-Policy", WORKER_CSP if path == WORKER else CSP)
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


def shots(url, out, only, script="shots.mjs"):
    out.mkdir(parents=True, exist_ok=True)
    name = f"wishledger-showcase-{os.getpid()}"
    try:
        return subprocess.run(
            ["docker", "run", "--rm", "--init", "--name", name, "--network", "host", "-u", f"{os.getuid()}:{os.getgid()}",
             "-e", "HOME=/tmp", "-e", "TZ=Asia/Shanghai", "-e", f"UI_BROWSER={BROWSER}", "-v", f"{HERE}:/ui:ro", "-v", f"{out}:/out", "-w", "/out",
             # 量帧时间时只给四个核，更像平常的电脑；cost.mjs 同时开三个浏览器，每个也是四个
             *{"frames.mjs": ["--cpus", "4"], "cost.mjs": ["--cpus", "12", *(["-e", f"TRACE={os.environ['TRACE']}"] if os.environ.get("TRACE") else [])]}.get(script, []), IMAGE, "node", f"/ui/showcase/{script}", url, *only]).returncode
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--port", type=int)
    p.add_argument("--shots", type=pathlib.Path, metavar="输出目录")
    p.add_argument("--frames", action="store_true", help="和 --shots 一起用：不截图，量滚动、换页时每帧的时间")
    p.add_argument("--cost", action="store_true", help="和 --shots 一起用：不截图，量各种动作每一帧做了多少事")
    p.add_argument("only", nargs="*", help="只截这些状态或组")
    a = p.parse_args()
    port = a.port if a.port is not None else 0 if a.shots else 8790
    try:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    except OSError as e:
        sys.exit(f"用不了端口 {port}：{e.strerror}。用 --port 换一个")
    url = f"http://127.0.0.1:{server.server_port}"
    if a.shots:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        sys.exit(shots(url, a.shots.resolve(), a.only, "frames.mjs" if a.frames else "cost.mjs" if a.cost else "shots.mjs"))
    print(f"展示页：{url}/showcase/  （Ctrl-C 结束）", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


main()
