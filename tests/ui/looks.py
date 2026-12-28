#!/usr/bin/env python3
"""比较两个版本许愿做出来的界面好不好看：同样几句愿望各做一遍，操作几下，截图并排放。
会调用真实的模型，要花钱（每句每边一到几次）。用在改了许愿的提示词、部件之后。

用法：python3 tests/ui/looks.py 设好模型的数据目录 旧的程序 新的程序 输出目录 [愿望.txt]
- 数据目录用 `wishledger --data-dir 目录 models …` 设好，两个程序都要打得开；它里面有密钥，只复制到临时目录，用完删掉。
- 愿望一行一句，不写就用下面的 WISHES。
- 输出目录要是空的或不存在。结果是里面的 looks.png（每行一句，旧的在左）、各张截图和 result.json（各写了几次、花了多少）。
- 做出来的是空的应用，所以照它自己的例子，把每一步操作做一遍，再截图。
看的时候：最想知道的是不是一眼看到；是不是按内容选的部件，还是都成了表格和表单；几个应用是不是各有各的样子。
浏览器和镜像的要求与 run.py 相同。
"""

import json, os, pathlib, shutil, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

HERE = pathlib.Path(__file__).resolve().parent
BROWSER = os.environ.get("UI_BROWSER") or "chromium"
IMAGE = os.environ.get("UI_IMAGE") or ("filestore-ui-check:latest" if BROWSER == "chromium" else "wishledger-ui-browsers:latest")
WISHES = [
    "帮我记每天喝了几杯水，目标八杯",
    "记录血压，早晚各一次，想看有没有变好",
    "番茄钟，每段 25 分钟，记下我在做什么",
    "管理家里的东西什么时候过期，快到期的让我一眼看到",
    "帮我存钱去旅行，每次存一点，看离目标还有多远",
    "记宝宝喂奶、睡觉和换尿布的时间",
    "写日记，每天几句话，能翻以前的",
    "安排一天的事，几点做什么",
]


class Side:
    """一个程序，用自己的一份数据。"""

    def __init__(self, name, program, setup, temp):
        self.name, self.program = name, pathlib.Path(program).resolve()
        self.home, self.data = temp / name / "home", temp / name / "data"
        self.home.mkdir(parents=True)
        shutil.copytree(setup, self.data, ignore=shutil.ignore_patterns("socket", "*.lock"))
        self.server = None

    def run(self, *args, timeout=1800):
        return subprocess.run([str(self.program), "--home", str(self.home), "--data-dir", str(self.data), *args],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)

    def ask(self, *args):
        r = self.run("--json", *args)
        if r.returncode != 0:
            raise RuntimeError(r.stderr.strip() or r.stdout.strip())
        return json.loads(r.stdout)["data"]

    def serve(self):
        self.server = subprocess.Popen([str(self.program), "--home", str(self.home), "--data-dir", str(self.data), "serve"],
                                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            if (self.data / "socket").exists() and self.run("apps").returncode == 0:
                return
            time.sleep(0.1)
        raise RuntimeError(f"{self.name}：常驻进程没有启动")

    def make(self, wishes):
        """一句一句做；做不出来的也留着，它也是结果。"""
        made = []
        for text in wishes:
            before = {w["id"] for w in self.ask("wishes")}
            r = self.run("wish", text, "--agree")
            new = [w for w in self.ask("wishes") if w["id"] not in before]
            w = max(new, key=lambda w: w["id"]) if new else {}
            app = (w.get("result") or {}).get("app")
            steps = []
            if app:
                package = self.ask("source", app)
                steps = [s for e in package.get("examples", []) for s in e.get("steps", []) if s.get("act")]
            made.append({"wish": text, "app": app, "calls": len(w.get("calls", [])), "costs": w.get("costs", []),
                         "error": None if app else (w.get("error") or r.stderr.strip())[-500:], "steps": steps})
            print(f"{self.name}：{text} → {app or '没做出来'}", flush=True)
        return made

    def url(self):
        r = self.run("ui", "--no-open")
        if r.returncode != 0:
            raise RuntimeError(r.stderr)
        return r.stdout.strip()

    def stop(self):
        if self.server and self.server.poll() is None:
            self.server.terminate()
            try:
                self.server.wait(20)
            except subprocess.TimeoutExpired:
                self.server.kill()


def main():
    if len(sys.argv) not in (5, 6):
        sys.exit(__doc__)
    setup, old, new, out = sys.argv[1:5]
    out = pathlib.Path(out).resolve()
    if out.exists() and any(out.iterdir()):
        sys.exit(f"{out} 不是空的")
    out.mkdir(parents=True, exist_ok=True)
    wishes = WISHES
    if len(sys.argv) == 6:
        wishes = [x.strip() for x in pathlib.Path(sys.argv[5]).read_text().splitlines() if x.strip()]
    name = f"wishledger-looks-{os.getpid()}"
    # mkdtemp 只有自己能读
    temp = pathlib.Path(tempfile.mkdtemp(prefix="wishledger-looks-"))
    sides = []
    try:
        for side, program in [("old", old), ("new", new)]:
            sides.append(Side(side, program, setup, temp))
            sides[-1].serve()
        with ThreadPoolExecutor(2) as pool:
            made = list(pool.map(lambda s: s.make(wishes), sides))
        job = [{"name": s.name, "url": s.url(), "made": m} for s, m in zip(sides, made)]
        (out / "result.json").write_text(json.dumps({s.name: m for s, m in zip(sides, made)}, ensure_ascii=False, indent=2))
        code = subprocess.run(
            ["docker", "run", "--rm", "-i", "--init", "--name", name, "--network", "host", "-u", f"{os.getuid()}:{os.getgid()}",
             "-e", "HOME=/tmp", "-e", "TZ=Asia/Shanghai", "-e", f"UI_BROWSER={BROWSER}", "-v", f"{HERE}:/ui:ro", "-v", f"{out}:/out", "-w", "/out",
             IMAGE, "node", "/ui/looks.mjs"], input=json.dumps(job), text=True).returncode
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)
        for s in sides:
            s.stop()
        shutil.rmtree(temp)
    print(f"并排的图是 {out / 'looks.png'}")
    sys.exit(code)


main()
